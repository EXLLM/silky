//! 发给 AI 的 system 提示词怎样拼出来，一处写清，发请求和提示词页面的显示都走这里。
//! 从前到后：全局提示词、用户信息、全局记忆（全局）；项目提示词、角色卡、世界树、项目里其他对话的总结、这个对话早先的总结（局部）；
//! 工具说明、生成图片与视频、MCP 工具、人物形象（内置）。
//! `{{user}}`、`{{char}}` 换成用户与角色的名字。
//! 这里只有纯函数，读文件、发请求都不在这里

use std::collections::{HashMap, HashSet};

use crate::ai::tools;
use crate::data::store::{CharacterCard, MemoryItem, PresetRole, Project, Settings, WorldEntry};
use crate::text::message::Role;
use crate::util::sanitize_text;

/// 世界树一次最多注入多少字节：触发的条目太多时，靠后的不再放进去
const MAX_WORLD_BYTES: usize = 24 * 1024;
/// 项目里其他对话的总结一次最多放多少字节
const MAX_BRIEF_BYTES: usize = 16 * 1024;
/// 全局记忆一次最多放多少字节（新记的优先）
const MAX_MEMORY_BYTES: usize = 8 * 1024;
/// 世界树的层数上限：手改过的配置可能成环
pub(crate) const MAX_WORLD_DEPTH: usize = 32;
/// 总结时往回看的上下文上限（字节）
const MAX_SUMMARY_INPUT: usize = 192 * 1024;
/// 自动记忆一次最多记几条
const MAX_NEW_MEMORIES: usize = 8;
/// 全局记忆的条数上限：再多就挤掉最旧的
pub(crate) const MAX_MEMORIES: usize = 200;

pub(crate) const SUMMARY_SYSTEM: &str =
    "你负责给一段对话写总结，这份总结之后会代替原文作为上下文。\n\
    保留：人物与关系、重要事实、做出的决定、未完成的事、对方的偏好与要求、进行到哪一步。\n\
    略去寒暄与重复的内容。用对话所用的语言，写成简洁的要点，不要评论，不要加标题以外的多余说明。";

const SUMMARY_MEMORY: &str = "\n总结写完后，另起一行，把值得在以后所有对话里都记住的、关于对方的长期事实各写成一行 <memory>事实</memory>。\
    只记长期有效、确实重要的事，已经记过的不要重复，没有就不写。";

pub(crate) const VISION_PROMPT: &str =
    "详细描述这张图片的内容：场景、人物、动作、文字（原样转录）、图表里的数据。只写看到的内容。";
pub(crate) const VIDEO_PROMPT: &str = "详细描述这段视频的内容：场景、人物、发生的事件与先后顺序、出现的文字与声音。只写看到和听到的内容。";
pub(crate) const AUDIO_PROMPT: &str =
    "把这段音频完整转写成文字；有多个说话人时分开标注。如果不是说话，描述听到的声音。";

/// 这块提示词属于哪一类
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tier {
    Global,
    Local,
    Builtin,
}

/// 内置提示词的种类。改过的文字存在哪里，见 custom_text
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuiltinKey {
    Tools,
    /// 生成图片与视频的说明（见 tools::Syntax::gen_prompt）
    Gen,
    Stage,
    /// 群聊模式、多人物模式里每个成员的群聊说明（见 ai/group.rs）
    GroupChat,
    GroupScene,
    /// 群聊的感知裁判（见 ai/judge.rs）
    Judge,
    Summary,
    /// 继续、代写时补在对话末尾的那句要求（见 view/chat_view/reply.rs）
    Continue,
    Impersonate,
    Image,
    Video,
    Audio,
}

impl BuiltinKey {
    /// 存进 Settings.builtin_text 的键；识别图片、视频、音频存在 media 里，没有这个键
    fn store_key(self) -> Option<&'static str> {
        match self {
            Self::Tools => Some("tools"),
            Self::Gen => Some("media_gen"),
            Self::Stage => Some("stage"),
            Self::GroupChat => Some("group_chat"),
            Self::GroupScene => Some("group_scene"),
            Self::Judge => Some("judge"),
            Self::Summary => Some("summary"),
            Self::Continue => Some("continue"),
            Self::Impersonate => Some("impersonate"),
            Self::Image | Self::Video | Self::Audio => None,
        }
    }
}

/// 改过的内置提示词文字；留空的不算改过
fn custom_text(s: &Settings, key: BuiltinKey) -> Option<&str> {
    let own = match key {
        BuiltinKey::Image => s.media.image.prompt.as_str(),
        BuiltinKey::Video => s.media.video.prompt.as_str(),
        BuiltinKey::Audio => s.media.audio.prompt.as_str(),
        _ => s
            .builtin_text
            .get(key.store_key()?)
            .map_or("", String::as_str),
    };
    (!own.trim().is_empty()).then_some(own)
}

/// 内置提示词是不是改过了（留空算没改）
pub(crate) fn is_custom(s: &Settings, key: BuiltinKey) -> bool {
    custom_text(s, key).is_some()
}

/// 内置提示词现在发给 AI 的文字：改过的用改过的，没改过的用程序自带的 default
pub(crate) fn custom_or(s: &Settings, key: BuiltinKey, default: String) -> String {
    custom_text(s, key).map_or(default, str::to_owned)
}

/// 改内置提示词的文字；留空就是恢复默认
pub(crate) fn set_custom(s: &mut Settings, key: BuiltinKey, text: String) {
    match key {
        BuiltinKey::Image => s.media.image.prompt = text,
        BuiltinKey::Video => s.media.video.prompt = text,
        BuiltinKey::Audio => s.media.audio.prompt = text,
        _ => {
            if let Some(k) = key.store_key() {
                if text.trim().is_empty() {
                    s.builtin_text.remove(k);
                } else {
                    s.builtin_text.insert(k.to_owned(), text);
                }
            }
        }
    }
}

/// “提示词”页面里显示的一条内置提示词
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Builtin {
    pub(crate) key: BuiltinKey,
    pub(crate) name: &'static str,
    /// 此刻的全文：改过的是改过的文字
    pub(crate) text: String,
    /// 此刻是否生效
    pub(crate) on: bool,
    pub(crate) custom: bool,
}

/// 一段提示词来自哪里：能在提示词页改的，记下它的主人；其余的（用户信息、记忆、世界树…）只显示
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Global(u64),
    Project(u64),
    Character(u64),
    Builtin(BuiltinKey),
    Fixed,
}

/// 这块提示词是哪一种内容：用了对话预设时，预设里的占位条目（角色卡、用户信息、世界树）按它找到对应的块（见 preset.rs）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Global,
    UserInfo,
    Memory,
    Skills,
    Project,
    Character,
    World,
    Briefs,
    Summary,
    Tools,
    Gen,
    Mcp,
    Agent,
    Stage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) tier: Tier,
    pub(crate) slot: Slot,
    pub(crate) source: Source,
    pub(crate) title: String,
    pub(crate) text: String,
    /// 插进对话记录：(后面还有几条消息, 口吻)。None 的在对话记录前面（见 preset.rs 的 arrange）
    pub(crate) inject: Option<(u32, PresetRole)>,
}

pub(crate) struct Inputs<'a> {
    pub(crate) settings: &'a Settings,
    pub(crate) project: Option<&'a Project>,
    pub(crate) character: Option<&'a CharacterCard>,
    /// 同项目其他对话的 (标题, 总结)
    pub(crate) briefs: &'a [(String, String)],
    /// 这个对话早先的总结
    pub(crate) summary: Option<&'a str>,
    /// 世界树按这段文字匹配关键词
    pub(crate) scan: &'a str,
    pub(crate) tools: Option<String>,
    pub(crate) gen: Option<String>,
    /// 连上了的 MCP 服务器的工具（见 tools.rs 的 mcp_prompt）
    pub(crate) mcp: Option<String>,
    /// 本地 agent 的工具（见 agent.rs 的 prompt）
    pub(crate) agent: Option<String>,
    pub(crate) stage: Option<String>,
    /// 群聊里这个成员的群聊说明（见 ai/group.rs）：接在角色提示词后面
    pub(crate) group: Option<String>,
    /// 这次要插的作者注释（这个对话的，按 every 算过该插）
    pub(crate) note: Option<&'a crate::data::store::AuthorNote>,
    /// 世界树：最近的消息（新的在前；空的话用 scan）、对话里有几条消息、有定时效果的节点上次触发在哪
    pub(crate) recent: &'a [&'a str],
    pub(crate) len: usize,
    pub(crate) timed: Option<&'a std::collections::BTreeMap<u64, u32>>,
    /// 这次新触发、带定时效果的世界树节点写到这里（真发出请求时记进对话）
    pub(crate) fired: Option<&'a std::cell::RefCell<Vec<u64>>>,
    /// 宏展开时看得到的（最近的消息、对话变量……）；None 时只认名字（见 ai/macros.rs）
    pub(crate) env: Option<&'a crate::ai::macros::Env<'a>>,
}

/// 继续：补在对话末尾的要求（SillyTavern 默认的 continue nudge）
pub(crate) const CONTINUE_NUDGE: &str = "[Continue your last message without repeating its original content.]";
/// 代写：让 AI 以对方的口吻写下一句（SillyTavern 默认的 impersonation prompt）
pub(crate) const IMPERSONATE: &str = "[Write your next reply from the point of view of {{user}}, using the chat history so far as a guideline for the writing style of {{user}}. Don't write as {{char}} or system. Don't describe actions of {{char}}.]";

fn user_name(s: &Settings) -> &str {
    match s.profile.user_name.trim() {
        "" => "用户",
        n => n,
    }
}

/// {{user}}、{{char}} 换成的名字：(用户, 角色)
pub(crate) fn names<'a>(s: &'a Settings, character: Option<&'a CharacterCard>) -> (&'a str, &'a str) {
    let char_name = character.map_or_else(
        || match s.profile.bot_name.trim() {
            "" => "AI",
            n => n,
        },
        |c| c.name.as_str(),
    );
    (user_name(s), char_name)
}

fn fill(text: &str, env: &crate::ai::macros::Env) -> String {
    crate::ai::macros::expand(text, env)
}

/// 拼出这次请求的提示词。空的项不产生
pub(crate) fn assemble(i: &Inputs) -> Vec<Block> {
    let s = i.settings;
    // 提示词的总开关关着：AI 什么提示词都不带
    if !s.prompts_on {
        return Vec::new();
    }
    let (user, char_name) = names(s, i.character);
    let basic = crate::ai::macros::Env::basic(user, char_name);
    let env = i.env.unwrap_or(&basic);
    let mut out = Vec::new();
    let mut put = |tier: Tier, slot: Slot, source: Source, title: String, text: String, inject: Option<(u32, PresetRole)>| {
        let text = fill(&text, env);
        if !text.trim().is_empty() {
            out.push(Block {
                tier, slot, source,
                title,
                text,
                inject,
            });
        }
    };
    let mut push = |tier: Tier, slot: Slot, source: Source, title: String, text: String| put(tier, slot, source, title, text, None);
    for p in s.prompts.iter().filter(|p| !p.off) {
        let name = if p.name.trim().is_empty() {
            "全局提示词"
        } else {
            p.name.trim()
        };
        push(
            Tier::Global, Slot::Global, Source::Global(p.id),
            format!("全局 · {name}"),
            p.text.clone(),
        );
    }
    if !s.user_info.trim().is_empty() {
        push(
            Tier::Global,
            Slot::UserInfo,
            Source::Fixed,
            "用户信息".into(),
            format!(
                "【对方的信息】\n这是对方（{user}）自己填写的信息：\n{}",
                s.user_info.trim()
            ),
        );
    }
    if s.memory.enabled {
        if let Some(m) = memory_block(&s.memory.items) {
            push(Tier::Global, Slot::Memory, Source::Fixed, "AI 全局记忆".into(), m);
        }
    }
    let skills = crate::ai::preset::skills(&s.skills, i.scan, i.agent.is_some());
    if let Some(list) = skills.list {
        push(Tier::Global, Slot::Skills, Source::Fixed, "技能列表".into(), list);
    }
    for (name, text) in skills.active {
        push(Tier::Global, Slot::Skills, Source::Fixed, format!("技能 · {name}"), text);
    }
    if let Some(p) = i.project {
        let name = if p.name.trim().is_empty() {
            "项目"
        } else {
            p.name.trim()
        };
        push(
            Tier::Local, Slot::Project, Source::Project(p.id),
            format!("项目 · {name}"),
            p.prompt.clone(),
        );
    }
    if let Some(c) = i.character {
        let name = c.name.trim();
        let head = if name.is_empty() {
            String::new()
        } else {
            format!("【角色】\n你扮演「{name}」。\n")
        };
        push(
            Tier::Local,
            Slot::Character,
            Source::Character(c.id),
            format!("角色 · {name}"),
            format!("{head}{}", c.prompt.trim()).trim().to_owned(),
        );
    }
    if let Some(t) = &i.group {
        push(Tier::Builtin, Slot::Character, Source::Fixed, "群聊".into(), t.clone());
    }
    let none = std::collections::BTreeMap::new();
    let scan = crate::ai::world::Scan { recent: i.recent, fallback: i.scan, character: i.character.map_or(0, |c| c.id), len: i.len, timed: i.timed.unwrap_or(&none), opts: &s.world_opts };
    let crate::ai::world::Hits { entries: hits, fired } = crate::ai::world::activate(&s.world, &scan);
    if let Some(out) = i.fired {
        *out.borrow_mut() = fired;
    }
    let (deep, flat): (Vec<&WorldEntry>, Vec<&WorldEntry>) = hits.into_iter().partition(|e| e.depth.is_some());
    if !flat.is_empty() {
        push(
            Tier::Local, Slot::World, Source::Fixed,
            format!("世界树 · {} 条", flat.len()),
            world_block(&flat),
        );
    }
    if let Some(b) = briefs_block(i.briefs) {
        push(
            Tier::Local, Slot::Briefs, Source::Fixed,
            "项目 · 其他对话的总结".into(),
            b,
        );
    }
    if let Some(t) = i.summary.filter(|t| !t.trim().is_empty()) {
        push(
            Tier::Local,
            Slot::Summary,
            Source::Fixed,
            "这个对话早先的总结".into(),
            format!(
                "【对话总结】\n这个对话前面的内容已经总结如下，原文不再提供：\n{}",
                t.trim()
            ),
        );
    }
    if let Some(t) = &i.tools {
        push(
            Tier::Builtin, Slot::Tools, Source::Builtin(BuiltinKey::Tools),
            "行动工具".into(),
            t.clone(),
        );
    }
    if let Some(t) = &i.gen {
        push(
            Tier::Builtin, Slot::Gen,
            Source::Builtin(BuiltinKey::Gen),
            "生成图片与视频".into(),
            t.clone(),
        );
    }
    if let Some(t) = &i.mcp {
        push(Tier::Builtin, Slot::Mcp, Source::Fixed, "MCP 工具".into(), t.clone());
    }
    if let Some(t) = &i.agent {
        push(Tier::Builtin, Slot::Agent, Source::Fixed, "本地 Agent".into(), t.clone());
    }
    if let Some(t) = &i.stage {
        push(
            Tier::Builtin, Slot::Stage, Source::Builtin(BuiltinKey::Stage),
            "视觉小说人物".into(),
            t.clone(),
        );
    }
    // 插进对话记录的：角色备注、指定了深度的世界树节点
    if let Some(c) = i.character.filter(|c| !c.note.trim().is_empty()) {
        put(Tier::Local, Slot::Character, Source::Character(c.id), format!("角色备注 · 深度 {}", c.note_depth()), c.note.trim().to_owned(), Some((c.note_depth(), c.note_role)));
    }
    if let Some(n) = i.note {
        put(Tier::Local, Slot::Character, Source::Fixed, format!("作者注释 · 深度 {}", n.depth), n.text.trim().to_owned(), Some((n.depth, n.role)));
    }
    for e in deep {
        let depth = e.depth.unwrap_or(0);
        put(Tier::Local, Slot::World, Source::Fixed, format!("世界树 · {} · 深度 {depth}", e.name.trim()), world_block(&[e]), Some((depth, e.role)));
    }
    out
}

fn memory_block(items: &[MemoryItem]) -> Option<String> {
    let mut left = MAX_MEMORY_BYTES;
    let mut lines: Vec<String> = Vec::new();
    for m in items.iter().rev() {
        let t = m.text.trim();
        if t.is_empty() {
            continue;
        }
        if t.len() + 3 > left {
            break;
        }
        left -= t.len() + 3;
        lines.push(format!("- {t}"));
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(format!(
        "【长期记忆】\n你记得这些事，自然地运用，不必提起“记忆”本身：\n{}",
        lines.join("\n")
    ))
}

fn briefs_block(briefs: &[(String, String)]) -> Option<String> {
    let mut left = MAX_BRIEF_BYTES;
    let mut parts = Vec::new();
    for (title, text) in briefs {
        let part = format!("《{}》\n{}", title.trim(), text.trim());
        if part.len() > left {
            break;
        }
        left -= part.len();
        parts.push(part);
    }
    (!parts.is_empty()).then(|| format!(
            "【同一项目里其他对话的总结】\n这些对话和当前对话属于同一个项目，可以参考：\n\n{}",
            parts.join("\n\n")
        ))
}

/// 世界树按树的顺序铺开：(层数, 条目)。父节点找不到的算作根
pub(crate) fn world_rows(entries: &[WorldEntry]) -> Vec<(usize, &WorldEntry)> {
    let ids: HashSet<u64> = entries.iter().map(|e| e.id).collect();
    let mut kids: HashMap<u64, Vec<&WorldEntry>> = HashMap::new();
    for e in entries {
        let parent = if ids.contains(&e.parent) && e.parent != e.id {
            e.parent
        } else {
            0
        };
        kids.entry(parent).or_default().push(e);
    }
    fn walk<'a>(
        id: u64,
        depth: usize,
        kids: &HashMap<u64, Vec<&'a WorldEntry>>,
        seen: &mut HashSet<u64>,
        out: &mut Vec<(usize, &'a WorldEntry)>,
    ) {
        if depth > MAX_WORLD_DEPTH {
            return;
        }
        for e in kids.get(&id).into_iter().flatten() {
            if seen.insert(e.id) {
                out.push((depth, e));
                walk(e.id, depth + 1, kids, seen, out);
            }
        }
    }
    let mut out = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    walk(0, 0, &kids, &mut seen, &mut out);
    out
}

/// 只给这个角色用的节点，连同它们的子树，按树的顺序（导出角色卡、复制、删除角色都按它算）。
/// 绑到别的角色上的节点不算：删除、复制时它们照旧留在设置里（父节点没了就升到根）
pub(crate) fn character_world<'a>(entries: &'a [WorldEntry], id: u64) -> Vec<&'a WorldEntry> {
    let mut inside: HashSet<u64> = HashSet::new();
    world_rows(entries)
        .into_iter()
        .map(|(_, e)| e)
        .filter(|e| {
            let yes = e.character == id || (e.character == 0 && inside.contains(&e.parent));
            if yes {
                inside.insert(e.id);
            }
            yes
        })
        .collect()
}

pub(crate) fn split_keys(keys: &str) -> impl Iterator<Item = &str> {
    keys.split([',', '，', '、', ';', '；', '\n'])
        .map(str::trim)
        .filter(|k| !k.is_empty())
}

fn world_block(hits: &[&WorldEntry]) -> String {
    let mut left = MAX_WORLD_BYTES;
    let mut parts = Vec::new();
    for e in hits {
        let text = e.text.trim();
        if text.is_empty() {
            continue;
        }
        let part = if e.name.trim().is_empty() {
            text.to_owned()
        } else {
            format!("「{}」{text}", e.name.trim())
        };
        // 第一条本身就放不下也放（单独一条的世界设定不该被整个吞掉），之后放不下的连同后面的都不放
        if !parts.is_empty() && part.len() > left {
            break;
        }
        left = left.saturating_sub(part.len());
        parts.push(part);
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("【世界设定】\n{}", parts.join("\n"))
    }
}

/// 总结的请求：(system, user, 这次总结了前几条)。previous 是上一次的总结，这次在它的基础上接着写。
/// 从最早的往后取，放不下的留给下一次总结。原实现从最新的往前取、丢掉最旧的，丢掉的那几条却照样算总结过了：
/// 既不在总结里，原文也不再发，对话中间的一段就此没了。第一条本身就放不下时截短了放进去，不然总结永远推不动
pub(crate) fn summary_request(
    previous: Option<&str>,
    msgs: &[(Role, String)],
    memory: bool,
    base: String,
) -> (String, String, usize) {
    let mut system = base;
    if memory {
        system.push_str(SUMMARY_MEMORY);
    }
    let mut body = String::new();
    if let Some(p) = previous.filter(|p| !p.trim().is_empty()) {
        body.push_str("已有的总结：\n");
        body.push_str(p.trim());
        body.push_str("\n\n接下来的对话：\n");
    }
    let mut left = MAX_SUMMARY_INPUT;
    let mut lines: Vec<String> = Vec::new();
    for (role, text) in msgs {
        let who = if *role == Role::User { "对方" } else { "你" };
        let mut line = format!("{who}：{}", text.trim());
        if line.len() > left {
            if !lines.is_empty() {
                break;
            }
            line.truncate(crate::util::grapheme_prefix(&line, left).len());
        }
        left -= line.len();
        lines.push(line);
    }
    body.push_str(&lines.join("\n"));
    let taken = lines.len();
    (system, body, taken)
}

/// 拆开总结模型的回复：(总结, 要记住的事)
pub(crate) fn parse_summary(reply: &str) -> (String, Vec<String>) {
    let mut summary = String::new();
    let mut facts = Vec::new();
    for line in reply.lines() {
        let t = line.trim();
        match t
            .strip_prefix("<memory>")
            .and_then(|r| r.strip_suffix("</memory>"))
        {
            Some(fact) if facts.len() < MAX_NEW_MEMORIES => {
                let fact = sanitize_text(fact.trim(), true).into_owned();
                if !fact.is_empty() {
                    facts.push(fact);
                }
            }
            Some(_) => {}
            None => {
                summary.push_str(line);
                summary.push('\n');
            }
        }
    }
    (summary.trim().to_owned(), facts)
}

/// 新记下一件事。重复的不记，超过上限时挤掉最旧的
pub(crate) fn remember(items: &mut Vec<MemoryItem>, text: &str, id: u64, at: u64) -> bool {
    let text = text.trim();
    if text.is_empty() || items.iter().any(|m| m.text.trim() == text) {
        return false;
    }
    items.push(MemoryItem {
        id,
        text: text.to_owned(),
        at,
    });
    let over = items.len().saturating_sub(MAX_MEMORIES);
    items.drain(..over);
    true
}

/// “提示词”页面里显示的内置提示词。文字是发给 AI 的那一份（改过的显示改过的）。
/// 上下文总结只列基础说明；“记住长期事实”那段是按设置另外接上的，不让人改
pub(crate) fn builtins(s: &Settings) -> Vec<Builtin> {
    let syntax = tools::Syntax::new(&s.tool_format);
    let chars = &s.vn.characters;
    let mut out = Vec::new();
    let mut add = |key: BuiltinKey, name: &'static str, default: String, on: bool| {
        let custom = custom_text(s, key).is_some();
        out.push(Builtin {
            key,
            name,
            text: custom_or(s, key, default),
            on,
            custom,
        });
    };
    if let Some(t) = syntax.prompt(Some(chars), s.vn.focus == crate::data::store::VnFocus::Ai) {
        add(BuiltinKey::Tools, "行动工具", t, s.tool_calls);
    }
    // 都关着时也列出来（两种都写上），能先看、先改
    let mut shown = s.media_gen.clone();
    if !shown.any() {
        (shown.image.enabled, shown.video.enabled) = (true, true);
    }
    if let Some(t) = syntax.gen_prompt(&shown) {
        add(BuiltinKey::Gen, "生成图片与视频", t, s.media_gen.any());
    }
    if let Some(t) = crate::ai::stage::prompt(chars) {
        add(BuiltinKey::Stage, "视觉小说人物", t, true);
    }
    add(
        BuiltinKey::GroupChat, "群聊说明", crate::ai::group::CHAT_PROMPT.to_owned(), !s.groups.is_empty());
    add(BuiltinKey::GroupScene, "多人物说明", crate::ai::group::SCENE_PROMPT.to_owned(), !s.groups.is_empty());
    add(
        BuiltinKey::Judge,
        "感知裁判",
        crate::ai::judge::SYSTEM.to_owned(),
        s.groups.iter().any(|g| g.sight == crate::data::store::GroupSight::Judge),
    );
    add(BuiltinKey::Summary,
        "上下文总结",
        SUMMARY_SYSTEM.to_owned(),
        s.summary.enabled,
    );
    add(BuiltinKey::Continue, "继续", CONTINUE_NUDGE.to_owned(), true);
    add(BuiltinKey::Impersonate, "代写", IMPERSONATE.to_owned(), true);
    add(
        BuiltinKey::Image,
        "识别图片",
        VISION_PROMPT.to_owned(),
        s.media.image.enabled,
    );
    add(
        BuiltinKey::Video,
        "识别视频",
        VIDEO_PROMPT.to_owned(),
        s.media.video.enabled,
    );
    add(
        BuiltinKey::Audio,
        "识别音频",
        AUDIO_PROMPT.to_owned(),
        s.media.audio.enabled,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::world::world_hits;
    use crate::data::store::{GlobalPrompt, KeyLogic, Settings};

    fn entry(id: u64, parent: u64, keys: &str, text: &str) -> WorldEntry {
        WorldEntry {
            id,
            parent,
            keys: split_keys(keys).map(str::to_owned).collect(),
            text: text.into(),
            name: format!("e{id}"),
            ..WorldEntry::default()
        }
    }

    fn inputs<'a>(
        s: &'a Settings,
        project: Option<&'a Project>,
        character: Option<&'a CharacterCard>,
        scan: &'a str,
    ) -> Inputs<'a> {
        Inputs {
            settings: s,
            project,
            character,
            briefs: &[],
            summary: None,
            scan,
            tools: None,
            gen: None,
            mcp: None,
            agent: None,
            stage: None,
            group: None,
            note: None,
            recent: &[],
            len: 0,
            timed: None,
            fired: None,
            env: None,
        }
    }

    #[test]
    fn blocks_go_global_then_local_then_builtin() {
        let mut s = Settings {
            prompts_on: true,
            ..Settings::default()
        };
        s.prompts.push(GlobalPrompt {
            id: 1,
            name: "风格".into(),
            text: "简洁，称呼 {{user}}".into(),
            off: false,
        });
        s.prompts.push(GlobalPrompt {
            id: 2,
            text: "关掉的".into(),
            off: true,
            ..GlobalPrompt::default()
        });
        s.profile.user_name = "小明".into();
        s.user_info = "在北京".into();
        s.memory.items.push(MemoryItem {
            id: 1,
            text: "喜欢猫".into(),
            at: 0,
        });
        let p = Project {
            id: 1,
            name: "论文".into(),
            prompt: "写论文".into(),
            ..Project::default()
        };
        let c = CharacterCard {
            id: 1,
            name: "林".into(),
            prompt: "冷淡，你是 {{char}}".into(),
            ..CharacterCard::default()
        };
        let briefs = [("旧对话".to_owned(), "定了题目".to_owned())];
        let b = assemble(&Inputs {
            briefs: &briefs,
            summary: Some("聊到第三章"),
            stage: Some("人物".into()),
            ..inputs(&s, Some(&p), Some(&c), "")
        });
        let titles: Vec<&str> = b.iter().map(|x| x.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "全局 · 风格",
                "用户信息",
                "AI 全局记忆",
                "项目 · 论文",
                "角色 · 林",
                "项目 · 其他对话的总结",
                "这个对话早先的总结",
                "视觉小说人物"
            ]
        );
        assert!(
            b[0].text.contains("称呼 小明") && b[4].text.contains("你是 林"),
            "{b:?}"
        );
        assert_eq!(b[0].tier, Tier::Global);
        assert_eq!(b[3].tier, Tier::Local);
        assert_eq!(b.last().unwrap().tier, Tier::Builtin);
        s.memory.enabled = false;
        let b = assemble(&inputs(&s, None, None, ""));
        assert_eq!(
            b.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(),
            ["全局 · 风格", "用户信息"]
        );
    }

    #[test]
    fn world_tree_pulls_ancestors_and_respects_off() {
        let mut w = vec![
            entry(1, 0, "", "世界"),
            entry(2, 1, "", "大陆"),
            entry(3, 2, "王城, 都城", "城市"),
            entry(4, 0, "Dragon", "龙"),
        ];
        let ids =
            |w: &[WorldEntry], t: &str| world_hits(w, t, 0).iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(
            ids(&w, "去王城"),
            [1, 2, 3],
            "子节点触发时祖先一起注入，按树的顺序"
        );
        assert_eq!(ids(&w, "a dragon!"), [4], "不分大小写");
        assert!(ids(&w, "无关").is_empty());
        w[3].constant = true;
        assert_eq!(ids(&w, "无关"), [4]);
        w[1].off = true;
        assert_eq!(ids(&w, "去王城"), [4], "关掉的节点子树都不算");
        // 手改的配置成环、父节点不存在都不能卡死
        let looped = vec![
            entry(1, 2, "x", "a"),
            entry(2, 1, "", "b"),
            entry(3, 99, "x", "c"),
        ];
        assert_eq!(ids(&looped, "x"), [3]);
        assert_eq!(world_rows(&looped).len(), 1);
    }

    /// 旧设置里逗号隔开的字符串也照常认（新存的照原样一条一条）
    #[test]
    fn keys_from_old_comma_string_load_the_same() {
        let old = serde_json::from_str::<WorldEntry>(r#"{"id":1,"keys":"王城, 都城","keys2":"火，冰"}"#).unwrap();
        assert_eq!(old.keys, ["王城", "都城"]);
        assert_eq!(old.keys2, ["火", "冰"]);
        let new = serde_json::from_str::<WorldEntry>(r#"{"id":1,"keys":["Smith, J."],"keys2":[]}"#).unwrap();
        assert_eq!(new.keys, ["Smith, J."], "数组里带逗号的不再被拆散");
        assert!(new.keys2.is_empty());
    }

    /// 单条本身就放不下的也照放进去：不再被整个吞掉
    #[test]
    fn oversized_world_entry_is_included_anyway() {
        let long = WorldEntry { text: "长".repeat(MAX_WORLD_BYTES * 2), ..entry(1, 0, "龙", "") };
        assert_eq!(world_hits(&[long.clone()], "龙", 0).len(), 1, "照常触发");
        let mut s = Settings { prompts_on: true, ..Settings::default() };
        s.world = vec![long.clone(), WorldEntry { id: 2, ..entry(1, 0, "龙", "短") }];
        let b = assemble(&inputs(&s, None, None, "龙"));
        let world = b.iter().find(|x| x.slot == Slot::World).expect("有世界设定这一块");
        assert!(world.text.len() > MAX_WORLD_BYTES, "单条超上限的也整个放进去");
        assert_eq!(world.text.matches('「').count(), 1, "预算空了之后，别的照旧放不下");
    }

    #[test]
    fn world_scope_secondary_keys_and_matching_options() {
        let ids = |w: &[WorldEntry], t: &str, c: u64| world_hits(w, t, c).iter().map(|e| e.id).collect::<Vec<_>>();
        // 只给角色 7 用的节点：别的对话里连同子节点都不算
        let mut w = vec![WorldEntry { character: 7, ..entry(1, 0, "", "书") }, entry(2, 1, "龙", "龙")];
        assert_eq!(ids(&w, "龙", 7), [1, 2]);
        assert!(ids(&w, "龙", 8).is_empty() && ids(&w, "龙", 0).is_empty());
        w[0].character = 0;
        // 次要关键词
        let e = |logic| WorldEntry { keys2: split_keys("火, 冰").map(str::to_owned).collect(), logic, ..entry(3, 0, "龙", "x") };
        let hit = |logic, t: &str| !world_hits(&[e(logic)], t, 0).is_empty();
        assert!(hit(KeyLogic::AndAny, "龙 火") && !hit(KeyLogic::AndAny, "龙"));
        assert!(hit(KeyLogic::AndAll, "龙 火 冰") && !hit(KeyLogic::AndAll, "龙 火"));
        assert!(hit(KeyLogic::NotAny, "龙") && !hit(KeyLogic::NotAny, "龙 冰"));
        assert!(hit(KeyLogic::NotAll, "龙 火") && !hit(KeyLogic::NotAll, "龙 火 冰"));
        assert!(!hit(KeyLogic::AndAny, "火 冰"), "关键词本身没提到");
        // 大小写、全词
        let cased = WorldEntry { case_sensitive: true, ..entry(4, 0, "Rin", "x") };
        assert!(ids(&[cased.clone()], "rin", 0).is_empty() && ids(&[cased], "Rin", 0) == [4]);
        let word = WorldEntry { whole_word: true, ..entry(5, 0, "cat", "x") };
        assert!(ids(&[word.clone()], "a category", 0).is_empty());
        assert_eq!(ids(&[word.clone()], "the cat, ok", 0), [5]);
        assert_eq!(ids(&[WorldEntry { whole_word: true, ..entry(6, 0, "猫", "x") }], "小猫咪", 0), [6], "中文关键词两头不是字母数字，照常匹配");
        // 概率：0 从不触发，同样的上下文结果一样
        assert!(ids(&[WorldEntry { chance: Some(0), ..entry(7, 0, "龙", "x") }], "龙", 0).is_empty());
        let half = [WorldEntry { chance: Some(50), ..entry(8, 0, "龙", "x") }];
        assert_eq!(ids(&half, "龙龙", 0), ids(&half, "龙龙", 0));
    }

    #[test]
    fn note_and_deep_world_entries_become_injections() {
        let mut s = Settings { prompts_on: true, ..Settings::default() };
        s.world.push(WorldEntry { depth: Some(2), role: PresetRole::User, ..entry(1, 0, "龙", "龙在山里") });
        s.world.push(entry(2, 0, "龙", "龙会飞"));
        let c = CharacterCard { id: 9, name: "林".into(), note: "记得 {{user}}".into(), note_depth: Some(3), note_role: PresetRole::Assistant, ..CharacterCard::default() };
        let b = assemble(&inputs(&s, None, Some(&c), "龙"));
        let inject: Vec<_> = b.iter().filter_map(|x| x.inject.map(|i| (i, x.text.as_str()))).collect();
        assert_eq!(inject, [((3, PresetRole::Assistant), "记得 用户"), ((2, PresetRole::User), "【世界设定】\n「e1」龙在山里")]);
        let world = b.iter().find(|x| x.slot == Slot::World && x.inject.is_none()).unwrap();
        assert!(world.text.contains("龙会飞") && !world.text.contains("龙在山里"), "插进对话的不再放进世界设定那一块");
        // 没用预设时这些也插进对话记录
        let (system, layout) = crate::ai::preset::arrange(&inputs(&s, None, Some(&c), "龙"));
        assert!(system.iter().all(|t| !t.contains("记得")));
        assert_eq!(layout.inject.iter().map(|(d, _, m)| (*d, m.role)).collect::<Vec<_>>(), [(3, PresetRole::Assistant), (2, PresetRole::User)]);
    }

    #[test]
    fn author_note_is_injected_every_n_messages() {
        use crate::data::store::AuthorNote;
        let s = Settings { prompts_on: true, ..Settings::default() };
        let n = AuthorNote { text: "下雨了，{{user}}".into(), depth: 1, role: PresetRole::User, every: 3 };
        assert!(n.due(0) && !n.due(2) && n.due(6), "按对话长度对 every 取余");
        assert!(!AuthorNote { every: 0, ..n.clone() }.due(0), "0 为不插");
        assert!(!AuthorNote { text: " ".into(), ..n.clone() }.due(3));
        let b = assemble(&Inputs { note: Some(&n), ..inputs(&s, None, None, "") });
        let inject: Vec<_> = b.iter().filter_map(|x| x.inject.map(|i| (i, x.text.as_str()))).collect();
        assert_eq!(inject, [((1, PresetRole::User), "下雨了，用户")]);
    }

    #[test]
    fn random_greeting_picks_among_nonempty() {
        let mut c = CharacterCard { greeting: "a".into(), greetings: vec!["b".into(), " ".into()], ..CharacterCard::default() };
        assert_eq!(c.pick_greeting(1), "a", "关着随机时总用第一条");
        c.random_greeting = true;
        assert_eq!((c.pick_greeting(0), c.pick_greeting(1), c.pick_greeting(2)), ("a", "b", "a"));
    }

    #[test]
    fn summary_reply_splits_memories() {
        let (s, f) = parse_summary(
            "- 定了题目\n<memory>喜欢猫</memory>\n- 下一步写大纲\n  <memory> </memory>",
        );
        assert_eq!(s, "- 定了题目\n- 下一步写大纲");
        assert_eq!(f, ["喜欢猫"]);
        let mut items = Vec::new();
        assert!(remember(&mut items, " 喜欢猫 ", 1, 0));
        assert!(!remember(&mut items, "喜欢猫", 2, 0), "重复的不记");
        for i in 0..MAX_MEMORIES as u64 + 5 {
            remember(&mut items, &format!("事{i}"), i + 10, 0);
        }
        assert_eq!(items.len(), MAX_MEMORIES);
        assert_eq!(items[0].text, "事5", "挤掉最旧的");
    }

    #[test]
    fn summary_input_takes_oldest_first_and_leaves_the_rest() {
        // 放不下的是后面的：只总结前面的几条，后面的原文留着、下一次再总结
        let msgs = vec![
            (Role::User, "旧".repeat(MAX_SUMMARY_INPUT / 3 - 4)),
            (Role::Assistant, "新".repeat(MAX_SUMMARY_INPUT / 3)),
            (Role::User, "末".to_owned()),
        ];
        let (_, body, taken) =
            summary_request(Some("前情"), &msgs, false, SUMMARY_SYSTEM.to_owned());
        assert_eq!(taken, 1);
        assert!(
            body.contains("前情")
                && body.contains("对方：旧")
                && !body.contains("新")
                && !body.contains("末")
        );
        // 第一条本身就超长：截短放进去，总结照样往前推
        let huge = vec![
            (Role::User, "长".repeat(MAX_SUMMARY_INPUT)),
            (Role::Assistant, "新".to_owned()),
        ];
        let (_, body, taken) = summary_request(None, &huge, false, SUMMARY_SYSTEM.to_owned());
        assert_eq!(taken, 1);
        assert!(
            body.len() <= MAX_SUMMARY_INPUT && body.starts_with("对方：长") && !body.contains("新")
        );
        let small = vec![
            (Role::User, "问".to_owned()),
            (Role::Assistant, "答".to_owned()),
        ];
        assert_eq!(
            summary_request(None, &small, false, SUMMARY_SYSTEM.to_owned()).2,
            2
        );
        assert!(
            summary_request(None, &msgs, true, SUMMARY_SYSTEM.to_owned())
                .0
                .contains("<memory>")
        );
    }

    #[test]
    fn builtin_edits_replace_and_restore_default() {
        let mut s = Settings::default();
        let default = builtins(&s)
            .into_iter()
            .find(|b| b.key == BuiltinKey::Summary)
            .unwrap();
        assert!(!default.custom && default.text == SUMMARY_SYSTEM);
        set_custom(&mut s, BuiltinKey::Summary, "只写三句话".into());
        let edited = builtins(&s)
            .into_iter()
            .find(|b| b.key == BuiltinKey::Summary)
            .unwrap();
        assert!(edited.custom && edited.text == "只写三句话");
        // 留空就是恢复默认
        set_custom(&mut s, BuiltinKey::Summary, "  ".into());
        assert!(!s.builtin_text.contains_key("summary"));
        assert_eq!(
            custom_or(&s, BuiltinKey::Summary, SUMMARY_SYSTEM.to_owned()),
            SUMMARY_SYSTEM
        );
        // 识别的提示词存在媒体设置里，和“媒体”页面是同一份
        set_custom(&mut s, BuiltinKey::Image, "只写文字".into());
        assert_eq!(s.media.image.prompt, "只写文字");
        let image = builtins(&s)
            .into_iter()
            .find(|b| b.key == BuiltinKey::Image)
            .unwrap();
        assert!(image.custom && image.text == "只写文字");
        set_custom(&mut s, BuiltinKey::Image, String::new());
        assert!(s.media.image.prompt.is_empty());
    }

    #[test]
    fn switch_off_sends_no_prompts() {
        let mut s = Settings {
            prompts_on: true,
            ..Settings::default()
        };
        s.prompts.push(GlobalPrompt {
            id: 1,
            name: "风格".into(),
            text: "简洁".into(),
            off: false,
        });
        s.user_info = "在北京".into();
        assert!(!assemble(&inputs(&s, None, None, "")).is_empty());
        s.prompts_on = false;
        assert!(assemble(&inputs(&s, None, None, "")).is_empty());
    }
}
