//! 回复里的工具标记：让 AI 能模拟角色的迟钝、反应、沉默与被打断，也能分几条发消息、在视觉小说里调度人物、给自己定时、
//! 调用设置里连上的 MCP 服务器的工具（怎样执行见 view/chat/turn.rs）。
//! - 带开头和结尾的工具：`<send_start>你好<send_end>`，夹在中间的内容交给工具；
//! - 一次性的工具：`<no_action>`、`<no_name>`，写一次生效一次；
//! - 工具可以连起来用：等待按顺序执行，包在里面的工具等够了才执行；`<waiting_time_start>毫秒<Remind_yourself_start>话<Remind_yourself_end><waiting_time_end>`
//!   是定时提醒，单独计时，不挡后面的话，也不怕被打断。
//!
//! 标记的写法可以在设置里改（Syntax）。显示的正文里滤掉标记，原文另存，作为上下文发回去：AI 记得自己做过什么。
//! 保存的原文一律用默认写法（Tool::raw），发给 AI 时再换成设置里的写法（Syntax::localize）：改了写法，旧对话也还认得。
//! 思维链与代码里的标记是普通文字（AI 想事情、讲解格式时提到它们，不算调用）
//!
//! 扮演用的工具只走标记，不用接口的 function calling：
//! - 位置有意义：等待、分条发送、换形象要插在正文的某一处，还能嵌套；接口的工具调用是正文之外的一块，表达不了“说到这里停三秒”；
//! - 什么模型都能用：只要求模型会写字；
//! - 一个解析器：边流式边滤掉，正文不用等调用写完就能显示。
//!
//! 本地 agent 与 MCP 的工具两种都行（设置里的“工具调用”，见 ai/native.rs）：
//! - 原生：认得出的服务商（OpenAI、Claude、Gemini、DeepSeek、Kimi、智谱、通义、Mistral、OpenRouter）按接口的 function calling 调用，参数有接口约束，
//!   思考签名、reasoning_content 这些按各家要求原样传回。网络层把调用解成帧，view/chat/turn.rs 换成这里的工具，
//!   执行、确认、审核与标记写的调用走同一条路；原文里记成标记，结果是带着调用 id 的通知，发请求时再配成原生的调用与结果；
//! - 标记：中转、本机模型等未必支持工具调用（或者流式时支持得不完整），照旧写标记。参数的 JSON 可能写错，
//!   解析不了的原因作为通知交回给 AI，让它重写（见 agent.rs 的 parse）；结果也作为通知交回，不是 tool 角色的消息。
//!   上下文里只有文字，对话中途换模型、换服务商也接得上

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::{Map, Value};
use stream_pipe::mcp::McpTool;

use crate::ai::stage::{self, StageTag, TagFilter, TagKind};
use crate::data::store::{ToolTags, VnCharacter};
use crate::text::markdown::BodyScan;

/// 本地 agent 调用的默认写法：保存的原文都用它（见 Tool::raw），从记录里找调用时按它找（见 agent.rs 的 latest_todo）
pub(crate) const AGENT_TAGS: (&str, &str) = ("<agent_start>", "<agent_end>");
/// 早期的写法 `<waiting_time>5000`：旧对话的记录里还有，模型照着写也算数
const LEGACY_WAIT: &str = "<waiting_time>";
const LEGACY_WAIT_CLOSE: &str = "</waiting_time>";
/// 数字最多多少位：再长就不当作标记（防止一长串数字把后文全部扣住）
const MAX_DIGITS: usize = 32;
/// 一次最多等多久：数字写得再大也按这个算
const MAX_WAIT_MS: u64 = 60 * 60 * 1000;
/// 定时提醒最长多久
const MAX_TIMER_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// 没写完的 `<no_action  />` 最长多少字节
const MAX_SINGLE: usize = 32;
/// 工具夹着的内容最长多少字节：超过的不当作标记（防止一个落单的开头把后文全部扣住）
const MAX_BODY: usize = 4096;
/// 本地 agent 的调用夹着的内容最长多少字节：write 要带上整个文件。没到齐时每来一段都从头再找一遍结尾，
/// 这么长的内容平均每段要扫 64 KB（几十微秒）
const MAX_AGENT_BODY: usize = 128 * 1024;
/// 通知里最多复述多少个字没说出去的话
const MAX_UNSAID: usize = 1000;
/// MCP 工具的说明最多多少字节：服务器一多、工具一多，每次请求都要带着这一大段
const MAX_MCP_PROMPT: usize = 12 * 1024;
/// 每个 MCP 工具的描述最多多少个字
const MAX_MCP_DESC: usize = 160;
/// MCP 工具的结果交给 AI 时最多多少个字：读一个大文件、列一个大目录的结果整段塞进上下文，之后每次请求都带着
const MAX_MCP_RESULT: usize = 16 * 1024;
/// 系统通知的开头：AI 靠它分清通知与对方说的话。通知以 user 角色发：上下文以 assistant 结尾的话，
/// 有的接口把它当成要续写的开头（prefill），有的直接拒绝请求
pub(crate) const NOTE_HEAD: &str = "[系统通知]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Wait,
    NoAction,
    NoName,
    Silent,
    Enter,
    Exit,
    Offstage,
    Focus,
    Send,
    Remind,
    Remember,
    Image,
    Video,
    Mcp,
    Agent,
}


/// 一种工具：默认写法与设置页里的说明
pub(crate) struct Spec {
    pub(crate) kind: Kind,
    /// 设置里按它记用户改过的写法
    pub(crate) key: &'static str,
    pub(crate) start: &'static str,
    /// 空的是一次性工具，没有结尾
    pub(crate) end: &'static str,
    pub(crate) title: &'static str,
    pub(crate) hint: &'static str,
}

pub(crate) const SPECS: [Spec; 15] = [
    Spec { kind: Kind::Wait, key: "waiting_time", start: "<waiting_time_start>", end: "<waiting_time_end>", title: "等待", hint: "开头和结尾之间写毫秒数，接下来的行动等这么久。一次回复里可以用很多次，可以被新消息打断" },
    Spec { kind: Kind::NoAction, key: "no_action", start: "<no_action>", end: "", title: "不回消息", hint: "这一轮到此结束，保持沉默" },
    Spec { kind: Kind::NoName, key: "no_name", start: "<no_name>", end: "", title: "不显示名字", hint: "一次性：这次回复不显示名字。配合“不入场说话”，就是看不见的未知角色在喊话" },
    Spec { kind: Kind::Send, key: "send", start: "<send_start>", end: "<send_end>", title: "发送多条消息", hint: "夹在中间的文字单独发成一条消息" },
    Spec { kind: Kind::Remind, key: "Remind_yourself", start: "<Remind_yourself_start>", end: "<Remind_yourself_end>", title: "提醒自己", hint: "AI 调用自己：回复结束后拿着这段话再行动一次。用等待包住就是定时提醒，到点才响，不怕被新消息打断" },
    Spec { kind: Kind::Remember, key: "remember", start: "<remember_start>", end: "<remember_end>", title: "记住", hint: "写进 AI 全局记忆，以后所有对话都看得到" },
    Spec { kind: Kind::Silent, key: "switch_state_silently", start: "<switch_state_silently_start>", end: "<switch_state_silently_end>", title: "静默换状态", hint: "视觉小说：夹着“人物=状态”，形象直接换掉，没有动画，也不用回答" },
    Spec { kind: Kind::Enter, key: "enter_stage", start: "<enter_stage_start>", end: "<enter_stage_end>", title: "人物入场", hint: "视觉小说：夹着人物名（也可以“人物=状态”），人物走进画面" },
    Spec { kind: Kind::Exit, key: "exit_stage", start: "<exit_stage_start>", end: "<exit_stage_end>", title: "人物退场", hint: "视觉小说：夹着人物名，人物走出画面" },
    Spec { kind: Kind::Offstage, key: "speak_offstage", start: "<speak_offstage_start>", end: "<speak_offstage_end>", title: "不入场说话", hint: "视觉小说：夹着名字，这次回复由这个名字说，人物不进画面" },
    Spec { kind: Kind::Image, key: "image", start: "<image_start>", end: "<image_end>", title: "生成图片", hint: "夹着画面的描述，程序交给设置里的图片模型画出来，显示在回复下方。设置 → 能力 → 生成图片与视频里打开后才告诉 AI" },
    Spec { kind: Kind::Video, key: "video", start: "<video_start>", end: "<video_end>", title: "生成视频", hint: "夹着视频的描述，程序交给设置里的视频模型生成，显示在回复下方。同样要先在生成图片与视频里打开" },
    Spec { kind: Kind::Mcp, key: "mcp", start: "<mcp_start>", end: "<mcp_end>", title: "调用 MCP 工具", hint: "夹着“服务器/工具名”和 JSON 参数，程序调用设置里连上的 MCP 服务器的工具，结果作为通知交回给 AI，AI 接着回答。设置 → 服务里连上了服务器才告诉 AI" },
    Spec { kind: Kind::Agent, key: "agent", start: AGENT_TAGS.0, end: AGENT_TAGS.1, title: "本地 Agent", hint: "夹着工具名（bash、read、write、edit、glob、grep、fetch、task……）和 JSON 参数，程序在这台电脑上执行，结果作为通知交回给 AI，AI 接着做。设置 → 能力 → 本地 Agent 里打开后才告诉 AI" },
    Spec { kind: Kind::Focus, key: "focus", start: "<focus_start>", end: "<focus_end>", title: "焦点", hint: "视觉小说：夹着焦点人物的名字，几个人用顿号隔开；写“无”就是无焦点，用户、没有出场的人物也算无焦点。焦点之外的人物变暗，无焦点时全部变暗。视觉小说设置里选“AI 决定”时才告诉 AI" },
];

/// 一次工具调用
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    /// 等待的毫秒数；closed：结尾紧跟在数字后面（否则后面的内容是夹着的）
    Wait(u64, bool),
    WaitEnd,
    NoAction,
    NoName,
    /// 夹着的内容：人物与状态
    Silent(String),
    Enter(String),
    Exit(String),
    Offstage(String),
    /// 夹着的内容：焦点的名字（见 stage::parse_focus）
    Focus(String),
    SendStart,
    SendEnd,
    Remind(String),
    /// 记进全局记忆
    Remember(String),
    /// 用等待包住的提醒：单独计时
    Timer(u64, String),
    /// 夹着的内容：要画的画面
    Image(String),
    Video(String),
    /// 夹着的内容：“服务器/工具名”与 JSON 参数（见 parse_mcp）
    Mcp(String),
    /// 夹着的内容：本地工具名与 JSON 参数（见 agent.rs 的 parse）
    Agent(String),
}

impl Tool {
    /// 保存用的原文：默认写法
    pub(crate) fn raw(&self) -> String {
        let spec = |k: Kind| SPECS.iter().find(|s| s.kind == k).expect("每种工具都在表里");
        let wrap = |k: Kind, body: &str| format!("{}{body}{}", spec(k).start, spec(k).end);
        match self {
            Tool::Wait(ms, true) => wrap(Kind::Wait, &ms.to_string()),
            Tool::Wait(ms, false) => format!("{}{ms}", spec(Kind::Wait).start),
            Tool::WaitEnd => spec(Kind::Wait).end.to_owned(),
            Tool::NoAction => spec(Kind::NoAction).start.to_owned(),
            Tool::NoName => spec(Kind::NoName).start.to_owned(),
            Tool::Silent(b) => wrap(Kind::Silent, b),
            Tool::Enter(b) => wrap(Kind::Enter, b),
            Tool::Exit(b) => wrap(Kind::Exit, b),
            Tool::Offstage(b) => wrap(Kind::Offstage, b),
            Tool::Focus(b) => wrap(Kind::Focus, b),
            Tool::SendStart => spec(Kind::Send).start.to_owned(),
            Tool::SendEnd => spec(Kind::Send).end.to_owned(),
            Tool::Remind(b) => wrap(Kind::Remind, b),
            Tool::Remember(b) => wrap(Kind::Remember, b),
            Tool::Timer(ms, b) => wrap(Kind::Wait, &format!("{ms}{}", wrap(Kind::Remind, b))),
            Tool::Image(b) => wrap(Kind::Image, b),
            Tool::Video(b) => wrap(Kind::Video, b),
            Tool::Mcp(b) => wrap(Kind::Mcp, b),
            Tool::Agent(b) => wrap(Kind::Agent, b),
        }
    }

    /// 这次调用在舞台上留下的标记（与 `<state>` 一起按出现顺序排）
    pub(crate) fn stage_tag(&self) -> Option<StageTag> {
        let tag = |char: String, show: String, kind: TagKind| Some(StageTag { char, show, inner: String::new(), kind });
        match self {
            Tool::Silent(b) => {
                let (char, show) = stage::parse_pick(b, false);
                tag(char, show, TagKind::Quiet)
            }
            Tool::Enter(b) => {
                let (char, show) = stage::parse_pick(b, true);
                tag(char, show, TagKind::Enter)
            }
            Tool::Exit(b) => tag(b.clone(), String::new(), TagKind::Exit),
            Tool::Offstage(b) => tag(b.clone(), String::new(), TagKind::Offstage),
            Tool::Focus(b) => tag(b.clone(), String::new(), TagKind::Focus),
            _ => None,
        }
    }
}

/// 回复切成的一段
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Piece {
    Text(String),
    Tool(Tool),
}

struct Tag {
    kind: Kind,
    start: String,
    end: String,
}

/// 此刻生效的写法：只有开着的工具
pub(crate) struct Syntax {
    tags: Vec<Tag>,
    /// 标记的第一个字：扫描时只看它们
    firsts: Vec<char>,
    /// 每个工具的 (默认写法, 设置里的写法)，有改动的才在里面
    renamed: Vec<(&'static str, String)>,
}

impl Default for Syntax {
    fn default() -> Self {
        Self::new(&BTreeMap::new())
    }
}

enum Class {
    /// 还看不出来，等后文
    Need,
    /// 工具（长度）
    Tool(usize, Tool),
    Literal,
}

fn starts_ci(s: &[u8], prefix: &str) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// s 是 tag 的开头（还没到齐）
fn partial_of(s: &[u8], tag: &str) -> bool {
    s.len() < tag.len() && s.eq_ignore_ascii_case(&tag.as_bytes()[..s.len()])
}

/// 不分大小写地找 needle，只看前 cap 字节
fn find_ci(hay: &[u8], needle: &str, cap: usize) -> Option<usize> {
    let n = needle.as_bytes();
    let first = *n.first()?;
    let last = hay.len().min(cap.saturating_add(n.len())).checked_sub(n.len())?;
    (0..=last).find(|&i| hay[i].eq_ignore_ascii_case(&first) && hay[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn skip_space(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

impl Syntax {
    /// custom：设置里改过的工具（见 store.rs 的 ToolTags）。写法留空的回到默认
    pub(crate) fn new(custom: &BTreeMap<String, ToolTags>) -> Self {
        Self::with(custom, |_| true)
    }

    /// 这次回复认哪些工具：行动工具看总开关，生成图片、视频看各自的设置（见 store.rs 的 GenSettings），
    /// MCP 看有没有开着的服务器，本地 agent 看它自己的开关（手机上没有）
    pub(crate) fn for_reply(s: &crate::data::store::Settings) -> Self {
        let g = &s.media_gen;
        Self::with(&s.tool_format, |k| match k {
            Kind::Image => g.image.enabled,
            Kind::Video => g.video.enabled,
            Kind::Mcp => s.mcp.iter().any(|m| m.enabled),
            // iOS 不能运行别的程序；Android 用系统自带的 sh
            Kind::Agent => s.agent.enabled && !cfg!(target_os = "ios"),
            _ => s.tool_calls,
        })
    }

    /// 群聊里成员的回复认哪些工具：沉默一定认（成员靠它决定不说话），分条发送、记住也认；
    /// 等待、提醒、不入场说话、MCP、本地 agent 都不认：它们会让一个成员一直占着话筒，或者每人每轮都去调用一遍。
    /// 视觉小说的工具看总开关，生成图片、视频看各自的设置
    pub(crate) fn for_group(s: &crate::data::store::Settings) -> Self {
        let g = &s.media_gen;
        let mut custom = s.tool_format.clone();
        if let Some(c) = custom.get_mut("no_action") {
            c.off = false;
        }
        Self::with(&custom, |k| match k {
            Kind::NoAction | Kind::Send | Kind::Remember => true,
            Kind::Silent | Kind::Enter | Kind::Exit | Kind::Focus => s.tool_calls,
            Kind::Image => g.image.enabled,
            Kind::Video => g.video.enabled,
            _ => false,
        })
    }

    /// 沉默标记此刻的写法
    pub(crate) fn silent_tag(&self) -> &str {
        self.tag(Kind::NoAction).map_or("<no_action>", |t| t.start.as_str())
    }

    /// 只留下 keep 为真的工具
    fn with(custom: &BTreeMap<String, ToolTags>, keep: impl Fn(Kind) -> bool) -> Self {
        let mut tags = Vec::new();
        let mut renamed = Vec::new();
        for spec in &SPECS {
            let c = custom.get(spec.key);
            if !keep(spec.kind) || c.is_some_and(|c| c.off) {
                continue;
            }
            let pick = |own: Option<&str>, fallback: &'static str| {
                let own = own.map_or("", str::trim);
                if own.is_empty() { fallback.to_owned() } else { own.to_owned() }
            };
            let start = pick(c.map(|c| c.start.as_str()), spec.start);
            let end = if spec.end.is_empty() { String::new() } else { pick(c.map(|c| c.end.as_str()), spec.end) };
            if start != spec.start {
                renamed.push((spec.start, start.clone()));
            }
            if end != spec.end {
                renamed.push((spec.end, end.clone()));
            }
            tags.push(Tag { kind: spec.kind, start, end });
        }
        let mut firsts: Vec<char> = tags.iter().flat_map(|t| [&t.start, &t.end]).filter_map(|s| s.chars().next()).collect();
        firsts.push('<');
        firsts.sort_unstable();
        firsts.dedup();
        Self { tags, firsts, renamed }
    }

    fn tag(&self, kind: Kind) -> Option<&Tag> {
        self.tags.iter().find(|t| t.kind == kind)
    }

    /// 有认得的工具：回复要过一遍工具过滤（见 view/chat/turn.rs）
    pub(crate) fn any(&self) -> bool {
        !self.tags.is_empty()
    }

    /// 生成图片、视频的说明（与行动工具的说明分开：不归它的总开关管）。gen 里没打开的不提；
    /// 关掉“由 AI 决定”的，要求每条回复都写一次
    pub(crate) fn gen_prompt(&self, gen: &crate::data::store::GenSettings) -> Option<String> {
        let mut parts = Vec::new();
        for (kind, m, what, unit) in [(Kind::Image, &gen.image, "图片", "一张图"), (Kind::Video, &gen.video, "视频", "一段视频")] {
            let Some(t) = self.tag(kind).filter(|_| m.enabled) else { continue;
            };
            let (s, e) = (&t.start, &t.end);
            let when = if m.ai_decides {
                "- 需要时才用：对方想看、或画面比文字更能表达的时候。一次回复最多写一两次。".to_owned()
            } else {
                format!("- 每一条回复都必须写一次，配上与这条回复内容相符的{unit}。")
            };
            parts.push(format!(
                "{s}{what}的描述{e}\n\
                 - 程序把夹着的描述交给{what}模型生成{unit}，显示在你这条回复的下方，标记本身对方看不到；\n\
                 - 描述写具体：主体、动作、场景、光线、构图、风格，用一段完整的话；不要在描述里写对白或标记；\n\
                 {when}\n\
                 - 生成好的{what}会以 {NOTE_HEAD} 的形式附给你，你能看到自己生成了什么；生成需要一些时间，不必等它，也不要在正文里描述“正在生成”。"
            ));
        }
        (!parts.is_empty())
            .then(|| format!("【生成图片与视频】\n你可以在回复里写下面的标记，让程序为你生成图片或视频：\n\n{}", parts.join("\n\n")))
    }

    /// 本地 agent 的说明（见 agent.rs 的 prompt），没开着时为 None。native：工具走原生调用
    pub(crate) fn agent_prompt(&self, s: &crate::data::store::Settings, native: bool) -> Option<String> {
        let t = self.tag(Kind::Agent)?;
        Some(crate::ai::agent::prompt(&t.start, &t.end, &crate::ai::agent::workdir(&s.agent), s.agent.mode, false, s.search.configured(), native))
    }

    /// 本地 agent 开着
    pub(crate) fn has_agent(&self) -> bool {
        self.tag(Kind::Agent).is_some()
    }

    /// MCP 工具开着
    pub(crate) fn has_mcp(&self) -> bool {
        self.tag(Kind::Mcp).is_some()
    }

    /// 本地 agent 与 MCP 标记此刻的写法 (开头, 结尾)：原生调用换成的标记从正文里去掉时用
    pub(crate) fn call_tags(&self) -> Vec<(String, String)> {
        self.tags.iter().filter(|t| matches!(t.kind, Kind::Agent | Kind::Mcp)).map(|t| (t.start.clone(), t.end.clone())).collect()
    }

    /// 子代理的标记写法与说明（见 agent.rs 的 prompt）：(开始, 结束, 提示词)。本地 agent 没开着时为 None。
    /// native：子代理的工具走原生调用，提示词不讲标记（写法仍返回，走标记时用）
    pub(crate) fn sub_agent(&self, s: &crate::data::store::Settings, native: bool) -> Option<(String, String, String)> {
        let t = self.tag(Kind::Agent)?;
        let prompt = crate::ai::agent::prompt(&t.start, &t.end, &crate::ai::agent::workdir(&s.agent), s.agent.mode, true, s.search.configured(), native);
        Some((t.start.clone(), t.end.clone(), prompt))
    }

    /// MCP 工具的说明（与行动工具分开：不归它的总开关管）。servers：连上了的服务器与各自的工具；一个工具都没有时为 None。
    /// native：工具走原生调用，说明随请求另外发，这里只交代几句
    pub(crate) fn mcp_prompt(&self, servers: &[(String, Vec<McpTool>)], native: bool) -> Option<String> {
        let t = self.tag(Kind::Mcp)?;
        if native {
            return servers.iter().any(|(_, tools)| !tools.is_empty()).then(|| {
                "【MCP 工具】\n\
                 名字以 mcp__ 开头的函数是对方连上的 MCP 服务器提供的外部工具（mcp__服务器__工具）。\n\
                 - 只在确实需要外部信息或操作时调用；程序调用后把结果交给你，你再接着回答；\n\
                 - 不要在正文里用文字写工具调用。"
                    .to_owned()
            });
        }
        let (s, e) = (&t.start, &t.end);
        let mut list = String::new();
        let mut left = MAX_MCP_PROMPT;
        for (server, tools) in servers {
            for tool in tools {
                let desc = one_line(&tool.description, MAX_MCP_DESC);
                let args = mcp_args_brief(&tool.schema);
                let line = format!("- {server}/{}{args}{}{desc}\n", tool.name, if desc.is_empty() { "" } else { "：" });
                if line.len() > left {
                    list.push_str("- ……（工具太多，后面的没有列出）\n");
                    break;
                }
                left -= line.len();
                list.push_str(&line);
            }
        }
        if list.is_empty() {
            return None;
        }
        Some(format!(
            "【MCP 工具】\n\
             你可以调用下面这些外部工具（来自对方连上的 MCP 服务器）。写法：{s}服务器/工具名 {{JSON 参数}}{e}，\
             例如 {s}fs/read_file {{\"path\": \"notes.txt\"}}{e}；没有参数时只写名字。\n\
             - 程序调用工具后，结果会以 {NOTE_HEAD} 的形式交给你，你再接着回答；需要的话可以根据结果再调用；\n\
             - 一次回复里可以调用几个工具，它们同时执行；标记本身对方看不到，不要在正文里复述标记；\n\
             - 只在确实需要外部信息或操作时调用，参数按工具要求的格式写成一个 JSON 对象。\n\
             \n\
             可用的工具（括号里是参数，带 * 的必填）：\n{list}"
        ))
    }

    /// 保存的原文（默认写法）换成设置里的写法，发给 AI
    pub(crate) fn localize<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        for (from, to) in &self.renamed {
            if out.contains(from) {
                out = Cow::Owned(out.replace(from, to));
            }
        }
        out
    }

    /// 对一段可能是标记的文字下判断。at_end：后面不会再有文字了
    fn classify(&self, rest: &str, at_end: bool) -> Class {
        let b = rest.as_bytes();
        let mut need = false;
        for t in &self.tags {
            // 等待、发送的结尾单独出现也是工具，先于开头认
            let ends = !t.end.is_empty() && matches!(t.kind, Kind::Wait | Kind::Send);
            let class = if ends && starts_ci(b, &t.end) {
                Class::Tool(t.end.len(), if t.kind == Kind::Wait { Tool::WaitEnd } else { Tool::SendEnd })
            } else {
                need |= ends && partial_of(b, &t.end);
                match t.kind {
                    Kind::NoAction => self.classify_single(b, t, Tool::NoAction, at_end),
                    Kind::NoName => self.classify_single(b, t, Tool::NoName, at_end),
                    _ if !starts_ci(b, &t.start) => Class::Literal,
                    Kind::Wait => self.classify_wait(rest, t, at_end),
                    Kind::Send => Class::Tool(t.start.len(), Tool::SendStart),
                    _ => Self::classify_body(rest, t, at_end),
                }
            };
            match class {
                Class::Literal => need |= partial_of(b, &t.start) || partial_of(b, &t.end),
                // 排在前面的标记还没到齐、而这个已经对上了：设置里的写法可以互为前缀（发送的开头 `<s`、等待的结尾 `<s>`）。
                // 现在就认这个，结果要看网络在哪里切开；等前面那个见分晓，与一次到齐时按同样的先后来认
                Class::Tool(..) if need && !at_end => return Class::Need,
                c => return c,
            }
        }
        if self.tag(Kind::Wait).is_some() {
            if starts_ci(b, LEGACY_WAIT) {
                return Self::classify_legacy_wait(&b[LEGACY_WAIT.len()..], at_end);
            }
            need |= partial_of(b, LEGACY_WAIT);
        }
        if need && !at_end { Class::Need } else { Class::Literal }
    }

    /// 一次性工具。尖括号写法也认 `<no_action/>`、`<no_action></no_action>`
    fn classify_single(&self, b: &[u8], t: &Tag, tool: Tool, at_end: bool) -> Class {
        let Some(base) = t.start.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
            return if starts_ci(b, &t.start) { Class::Tool(t.start.len(), tool) } else { Class::Literal };
        };
        let head = t.start.len() - 1;
        if !starts_ci(b, &t.start[..head]) {
            return Class::Literal;
        }
        let mut i = skip_space(b, head);
        if b.get(i) == Some(&b'/') {
            i += 1;
        }
        match b.get(i) {
            Some(b'>') => {}
            None if !at_end && i < MAX_SINGLE => return Class::Need,
            _ => return Class::Literal,
        }
        i += 1;
        let close = format!("</{base}>");
        if starts_ci(&b[i..], &close) {
            i += close.len();
        } else if !at_end && partial_of(&b[i..], &close) {
            // 配对的结尾可能还在路上：现在就算完的话，它到了只能当成正文显示出来
            return Class::Need;
        }
        Class::Tool(i, tool)
    }

    /// 开头 + 毫秒数之后：结尾紧跟着是一次普通的等待；包着一个提醒是定时提醒；别的内容是夹着的，按顺序接在等待后面
    fn classify_wait(&self, rest: &str, t: &Tag, at_end: bool) -> Class {
        let b = rest.as_bytes();
        let from = skip_space(b, t.start.len());
        let n = b[from..].iter().take(MAX_DIGITS + 1).take_while(|c| c.is_ascii_digit()).count();
        if n > MAX_DIGITS {
            return Class::Literal;
        }
        let digits_end = from + n;
        if digits_end == b.len() && !at_end {
            return Class::Need;
        }
        // 不是纯数字（`5000ms`、`1.5`）：格式不对，不执行
        if n == 0 || b.get(digits_end).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'.') {
            return Class::Literal;
        }
        let ms = rest[from..digits_end].parse::<u64>().unwrap_or(u64::MAX);
        let open = Class::Tool(digits_end, Tool::Wait(ms.min(MAX_WAIT_MS), false));
        let k = skip_space(b, digits_end);
        let tail = &b[k..];
        if tail.is_empty() {
            return if at_end { open } else { Class::Need };
        }
        if starts_ci(tail, &t.end) {
            return Class::Tool(k + t.end.len(), Tool::Wait(ms.min(MAX_WAIT_MS), true));
        }
        if !at_end && partial_of(tail, &t.end) {
            return Class::Need;
        }
        let Some(r) = self.tag(Kind::Remind) else { return open;
        };
        if !starts_ci(tail, &r.start) {
            return if !at_end && partial_of(tail, &r.start) { Class::Need } else { open };
        }
        let body_at = k + r.start.len();
        let Some(p) = find_ci(&b[body_at..], &r.end, MAX_BODY) else {
            return if !at_end && b.len() - body_at < MAX_BODY { Class::Need } else { open };
        };
        let e = skip_space(b, body_at + p + r.end.len());
        if starts_ci(&b[e..], &t.end) {
            let text = rest[body_at..body_at + p].trim().to_owned();
            return Class::Tool(e + t.end.len(), Tool::Timer(ms.min(MAX_TIMER_MS), text));
        }
        if !at_end && partial_of(&b[e..], &t.end) { Class::Need } else { open }
    }

    /// 开头、内容、结尾一起到齐才算
    fn classify_body(rest: &str, t: &Tag, at_end: bool) -> Class {
        let at = t.start.len();
        let cap = if t.kind == Kind::Agent { MAX_AGENT_BODY } else { MAX_BODY };
        let Some(p) = find_ci(&rest.as_bytes()[at..], &t.end, cap) else {
            return if !at_end && rest.len() - at < cap { Class::Need } else { Class::Literal };
        };
        let body = rest[at..at + p].trim().to_owned();
        let tool = match t.kind {
            Kind::Silent => Tool::Silent(body),
            Kind::Enter => Tool::Enter(body),
            Kind::Exit => Tool::Exit(body),
            Kind::Offstage => Tool::Offstage(body),
            Kind::Focus => Tool::Focus(body),
            Kind::Remember => Tool::Remember(body),
            Kind::Image => Tool::Image(body),
            Kind::Video => Tool::Video(body),
            Kind::Mcp => Tool::Mcp(body),
            Kind::Agent => Tool::Agent(body),
            _ => Tool::Remind(body),
        };
        Class::Tool(at + p + t.end.len(), tool)
    }

    /// 早期的 `<waiting_time>5000`：数字一直到非数字才算完
    fn classify_legacy_wait(after: &[u8], at_end: bool) -> Class {
        let n = after.iter().take(MAX_DIGITS + 1).take_while(|c| c.is_ascii_digit()).count();
        if n > MAX_DIGITS {
            return Class::Literal;
        }
        let tail = &after[n..];
        if tail.is_empty() && !at_end {
            return Class::Need;
        }
        if n == 0 || tail.first().is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'.') {
            return Class::Literal;
        }
        let close = if starts_ci(tail, LEGACY_WAIT_CLOSE) {
            LEGACY_WAIT_CLOSE.len()
        } else if partial_of(tail, LEGACY_WAIT_CLOSE) && !at_end {
            return Class::Need;
        } else {
            0
        };
        let digits = std::str::from_utf8(&after[..n]).unwrap_or_default();
        let ms = digits.parse::<u64>().unwrap_or(u64::MAX).min(MAX_WAIT_MS);
        Class::Tool(LEGACY_WAIT.len() + n + close, Tool::Wait(ms, true))
    }

    /// 发给 AI 的说明，作为第一条 system 消息。vn：视觉小说页面开着时，此刻的人物名单（在不在场已按对话算好）；
    /// focus：焦点由 AI 决定（见 VnFocus）。工具全关了时为 None
    pub(crate) fn prompt(&self, vn: Option<&[VnCharacter]>, focus: bool) -> Option<String> {
        let on_vn = vn.is_some_and(|c| !c.is_empty());
        let mut parts = Vec::new();
        for t in &self.tags {
            let (s, e) = (&t.start, &t.end);
            let timer = self.tag(Kind::Wait).map(|w| format!("{}3600000{s}提醒对方喝水{e}{}", w.start, w.end));
            let part = match t.kind {
                Kind::Wait => format!(
                    "{s}毫秒数{e}\n\
                     - 接下来的行动等这么久才发生，例如 {s}5000{e} 是等 5 秒。一次回复里可以用很多次，写完一个 {e} 再写下一个 {s}；\n\
                     - 后面还有文字时，这些文字等够时间才说出来；后面没有文字时，时间到了你会收到通知，再决定做什么；\n\
                     - 开头和结尾之间也可以夹内容，等够时间才执行，例如 {s}2000好吧{e} 是等 2 秒再说“好吧”；\n\
                     - 等待可能被打断：期间对方发来新消息，等待立刻结束，还没说出口的话不再说出去，你会收到通知，写明等了多久、还差多久。\
                     这时由你决定：重新等（时间可以改），或者直接回答。"
                ),
                Kind::NoAction => format!("{s}\n- 这一轮不回消息，保持沉默，只写这一个标记即可。写了之后这一轮到此结束，下次对方发消息时你才会再次行动。"),
                Kind::NoName => format!("{s}\n- 这次回复不显示说话人的名字，只对这一次回复有效。"),
                Kind::Send => format!(
                    "{s}一条消息{e}\n\
                     - 一次回复发出多条消息：夹在中间的文字各是一条，例如 {s}你好{e}{s}很高兴见到你{e}，对方看到的是两条消息。可以在两条之间等待。"
                ),
                Kind::Remind => {
                    let timer = timer.map_or(String::new(), |x| format!("\n- 用等待包住就是定时提醒，例如 {x}：到点才响，最长 30 天。它单独计时，不挡后面的话，对方发消息也不会取消它，到点时你可以主动开口。"));
                    format!("{s}写给自己的话{e}\n- 调用你自己：这次回复结束后，你会收到这段话并马上再行动一次。{timer}")
                }
                Kind::Remember => format!("{s}一件事{e}\n- 记进长期记忆：以后所有对话里你都记得。只记长期有效、确实重要的事，比如对方的偏好和重要的经历。对方看不到这个标记。"),
                Kind::Silent if on_vn => format!(
                    "{s}人物名=状态{e}\n\
                     - 视觉小说里悄悄换人物的形象：没有动画，也不必回答。只想换形象时只写这一个标记，对方不会看到任何回复。可以放进等待里，过一会再换。"
                ),
                Kind::Enter if on_vn => format!("{s}人物名{e}\n- 让不在画面上的人物走进画面，也可以写 {s}人物名=状态{e}。"),
                Kind::Exit if on_vn => format!("{s}人物名{e}\n- 让人物走出画面。"),
                Kind::Offstage if on_vn => {
                    let nameless = self.tag(Kind::NoName).map_or(String::new(), |n| format!("再写 {} 就是看不见的未知角色在喊话。", n.start));
                    format!("{s}说话人的名字{e}\n- 这次回复由这个名字说，人物不进画面，可以是不在场的人物或任何名字。{nameless}")
                }
                Kind::Focus if on_vn && focus => format!(
                    "{s}名字{e}\n\
                     - 视觉小说画面的焦点：此刻该被注视的人物保持原样，画面上其余人物变暗。写一次一直有效，焦点变了再写。\
                     几个人同时是焦点时用顿号隔开，例如 {s}甲、乙{e}；\
                     画面上谁都不是焦点时（此刻该注视的是对方，或是不在画面上的人物）写 {s}无{e}，所有人都变暗。"
                ),
                _ => continue,
            };
            parts.push(part);
        }
        if parts.is_empty() {
            return None;
        }
        let roster = vn.filter(|_| on_vn).map_or(String::new(), |chars| {
            let list = |on: bool| chars.iter().filter(|c| c.on_stage == on).map(stage::display_name).collect::<Vec<_>>().join("、");
            let (here, away) = (list(true), list(false));
            format!("\n\n此刻在画面上的人物：{}；不在画面上的人物：{}。", if here.is_empty() { "无" } else { &here }, if away.is_empty() { "无" } else { &away })
        });
        Some(format!(
            "【行动工具】\n\
             你可以在回复里写下面这些标记，程序看到就会执行，标记本身不会显示给对方。它们用来表现你扮演的角色的迟钝、反应、沉默与被打断。\
             都是写一次生效一次；带开头和结尾的工具，夹在中间的内容交给工具处理。工具可以配合使用。需要时才用，大多数时候正常回复即可。\n\
             \n\
             {}{roster}\n\
             \n\
             以 {NOTE_HEAD} 开头的内容来自程序，不是对方说的话，不要回复通知本身，也不要在正文里提起标记。",
            parts.join("\n\n"),
        ))
    }
}

/// 流式过滤：把回复切成文字与工具，被切成几段到达的半截标记先扣住，等凑齐再判断
#[derive(Default)]
pub(crate) struct ToolFilter {
    syntax: Syntax,
    /// 回复到目前为止的原文
    src: String,
    /// src 里这之前的部分已经交出去了
    at: usize,
    scan: BodyScan,
}

impl ToolFilter {
    pub(crate) fn new(syntax: Syntax) -> Self {
        Self { syntax, ..Self::default() }
    }

    /// 新到的一段：返回切好的片段，按顺序
    pub(crate) fn feed(&mut self, chunk: &str) -> Vec<Piece> {
        self.src.push_str(chunk);
        self.run(false)
    }

    /// 输出结束：扣着的文字放出来
    pub(crate) fn finish(&mut self) -> Vec<Piece> {
        self.run(true)
    }

    fn run(&mut self, at_end: bool) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut from = self.at;
        let mut i = self.at;
        let firsts = &self.syntax.firsts;
        while let Some(off) = self.src[i..].find(|c| firsts.contains(&c)) {
            let at = i + off;
            match self.syntax.classify(&self.src[at..], at_end) {
                Class::Need => {
                    if at > from {
                        out.push(Piece::Text(self.src[from..at].to_owned()));
                    }
                    self.at = at;
                    return out;
                }
                Class::Tool(len, tool) if self.scan.is_body(&self.src, at, at + len) => {
                    if at > from {
                        out.push(Piece::Text(self.src[from..at].to_owned()));
                    }
                    out.push(Piece::Tool(tool));
                    i = at + len;
                    from = i;
                }
                Class::Tool(len, _) => i = at + len,
                // 标记可能以任何字开头，往后走一个完整的字
                Class::Literal => i = at + self.src[at..].chars().next().map_or(1, char::len_utf8),
            }
        }
        if from < self.src.len() {
            out.push(Piece::Text(self.src[from..].to_owned()));
        }
        self.at = self.src.len();
        out
    }
}

/// 读出来的一条回复（从记录里恢复的原文、隐藏的上下文）
#[derive(Default)]
pub(crate) struct Parsed {
    /// 去掉所有标记的正文
    pub(crate) shown: String,
    /// 视觉小说标记与舞台上的工具，按出现顺序
    pub(crate) tags: Vec<StageTag>,
    pub(crate) tooled: bool,
    pub(crate) nameless: bool,
}

/// 原文一律是默认写法（Tool::raw），所以这里不看设置
pub(crate) fn parse_reply(text: &str) -> Parsed {
    let mut p = Parsed::default();
    let mut filter = ToolFilter::default();
    let mut tags = TagFilter::default();
    let mut pieces = filter.feed(text);
    pieces.extend(filter.finish());
    for piece in pieces {
        match piece {
            Piece::Text(s) => p.shown.push_str(&tags.feed(&s, &mut p.tags)),
            Piece::Tool(tool) => {
                p.tooled = true;
                p.nameless |= tool == Tool::NoName;
                p.tags.extend(tool.stage_tag());
            }
        }
    }
    p.shown.push_str(&tags.finish());
    p
}

/// 系统通知的开头
pub(crate) fn note_head() -> &'static str {
    NOTE_HEAD
}

/// 这段文字是程序发给 AI 的通知（不是对方说的话）
pub(crate) fn is_note(text: &str) -> bool {
    text.starts_with(NOTE_HEAD)
}

/// 通知：等待没被打断，等满了
/// 对话以回复开头时放在最前面：有的接口要求第一条是用户的消息
pub(crate) fn opening_note() -> String {
    format!("{NOTE_HEAD} 对话开始")
}

/// 新对话开始，请 AI 说开场白
pub(crate) fn greeting_note() -> String {
    format!("{NOTE_HEAD} 新对话开始了，对方还没有说话。请以你的身份主动说一段开场白，不要提起这条通知。")
}

/// 群聊开始了：成员自己决定要不要先开口（见 view/chat/group.rs）
pub(crate) fn group_opening_note() -> String {
    format!("{NOTE_HEAD} 群聊刚开始，还没有人说过话（或者只有几句开场白）。想先开口就以你的身份说一句开场，不想就保持沉默；不要提起这条通知。")
}

/// 对方要群聊里的这个成员把刚才那句重说一遍
pub(crate) fn redo_note() -> String {
    format!("{NOTE_HEAD} 对方想让你把刚才这一句重新说一遍：换一种说法，这次要开口，不要沉默；不要提起这条通知。")
}

pub(crate) fn finished_note(ms: u64) -> String {
    let wait = Tool::Wait(ms, true).raw();
    format!("{NOTE_HEAD} 你的 {wait} 等满了，这段时间对方没有发来新消息。现在轮到你行动：可以说话，也可以再等待或不回消息。")
}

/// 通知：写给自己的提醒到了
pub(crate) fn reminder_note(text: &str) -> String {
    format!("{NOTE_HEAD} 你之前写给自己的提醒到了：「{text}」。现在轮到你行动：可以说话，也可以不回消息。")
}

/// 通知：等待被打断了。by_message：被新消息打断（否则是用户直接中止）；unsaid：还没说出口的话与没执行的工具
pub(crate) fn interrupted_note(ms: u64, waited: u64, unsaid: &str, by_message: bool) -> String {
    let wait = Tool::Wait(ms, true).raw();
    let waited = waited.min(ms);
    let unsaid = unsaid.trim();
    let unsaid = if unsaid.is_empty() {
        String::new()
    } else {
        format!("你原本打算接着说的话没有说出去：「{}」。", unsaid.chars().take(MAX_UNSAID).collect::<String>())
    };
    if by_message {
        format!(
            "{NOTE_HEAD} 你的 {wait} 被打断了：等了 {waited} 毫秒，还差 {} 毫秒时对方发来了新消息（下一条）。{unsaid}由你决定：重新等待（时间可以改），直接回答，或者不回消息。",
            ms - waited
        )
    } else {
        format!("{NOTE_HEAD} 你的 {wait} 被对方中止了：等了 {waited} 毫秒，还差 {} 毫秒。{unsaid}这之后你没有再行动。", ms - waited)
    }
}

/// 一次 MCP 调用：哪台服务器、哪个工具、参数
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct McpCall {
    pub(crate) server: String,
    pub(crate) tool: String,
    pub(crate) args: Value,
}

impl McpCall {
    /// 通知里怎么称呼这次调用
    pub(crate) fn label(&self) -> String {
        format!("{}/{}", self.server, self.tool)
    }
}

/// 把 MCP 标记夹着的内容解析成一次调用：“服务器/工具名”后面跟着 JSON 参数（没有参数可以不写）。
/// 服务器名按连上的服务器认（名字里可以有斜杠，取能对上的最长的那个）；只写工具名时，要恰好有一台服务器有这个工具。
/// 解析不了的返回给 AI 看的原因
pub(crate) fn parse_mcp(body: &str, servers: &[(String, Vec<McpTool>)]) -> Result<McpCall, String> {
    let body = body.trim();
    let (head, json) = match body.find('{') {
        Some(i) => (body[..i].trim(), body[i..].trim()),
        None => (body, ""),
    };
    let head = head.trim_end_matches(':').trim();
    if head.is_empty() {
        return Err("没有写工具名".to_owned());
    }
    let args = if json.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_str::<Value>(json) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => return Err("参数要写成一个 JSON 对象".to_owned()),
            Err(e) => return Err(format!("参数不是合法的 JSON：{e}")),
        }
    };
    let has = |tools: &[McpTool], name: &str| tools.iter().any(|t| t.name == name);
    let prefixed = servers
        .iter()
        .filter_map(|(name, tools)| {
            head.strip_prefix(name.as_str()).and_then(|r| r.strip_prefix('/')).map(|tool| (name, tools, tool.trim()))
        })
        .max_by_key(|(name, ..)| name.len());
    let (server, tool) = match prefixed {
        Some((name, tools, tool)) if has(tools, tool) => (name.clone(), tool.to_owned()),
        Some((name, _, tool)) => return Err(format!("服务器 {name} 上没有工具 {tool}")),
        None => {
            let owners: Vec<&String> = servers.iter().filter(|(_, tools)| has(tools, head)).map(|(name, _)| name).collect();
            match owners.as_slice() {
                [one] => ((*one).clone(), head.to_owned()),
                [] => return Err(format!("没有叫 {head} 的工具（写法是“服务器/工具名”）")),
                _ => return Err(format!("有几台服务器都有工具 {head}，要写成“服务器/工具名”")),
            }
        }
    };
    Ok(McpCall { server, tool, args })
}

/// 通知：MCP 工具调用的结果（或失败的原因）。结果太长时截断
pub(crate) fn mcp_note(label: &str, result: Result<&str, &str>) -> String {
    let clip = |t: &str| {
        let t = t.trim();
        match t.char_indices().nth(MAX_MCP_RESULT) {
            Some((i, _)) => format!("{}\n……（结果太长，后面的 {} 个字没有给你）", &t[..i], t[i..].chars().count()),
            None => t.to_owned(),
        }
    };
    match result {
        Ok(text) if text.trim().is_empty() => {
            format!("{NOTE_HEAD} MCP 工具 {label} 调用完成，没有返回文字。现在轮到你接着回答。")
        }
        Ok(text) => format!("{NOTE_HEAD} MCP 工具 {label} 的结果：\n{}\n\n现在轮到你接着回答。", clip(text)),
        Err(e) => format!("{NOTE_HEAD} MCP 工具 {label} 调用失败：{}。可以改正后再调用，或者直接回答。", clip(e)),
    }
}

/// 一行、最多 max 个字（工具描述常是好几段）
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &flat[..i]),
        None => flat,
    }
}

/// 工具参数的简写：(path*, recursive)，必填的带 *
fn mcp_args_brief(schema: &Value) -> String {
    let Some(props) = schema.get("properties").and_then(Value::as_object).filter(|p| !p.is_empty()) else { return String::new();
    };
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let names: Vec<String> = props.keys().map(|k| if required.contains(&k.as_str()) { format!("{k}*") } else { k.clone() }).collect();
    format!("({})", names.join(", "))
}

#[cfg(test)]
#[path = "tools_test.rs"]
mod tests;
