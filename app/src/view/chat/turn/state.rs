//! 一轮回复的状态：队列、等待、MCP 与 agent 的调用计数、子代理、提问，以及各种上限。

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use silky_flat::Str;

use silky_flat::Task;

use crate::ai::agent::{self, Ask, Mark};
use crate::ai::native;
use crate::ai::stage::{self, StageTag};
use crate::ai::tools::{Piece, Syntax, Tool, ToolFilter};
use crate::text::message::Message;

/// AI 最多连续自己行动几次，之后要等对方说话：
/// 模型每次都写等待、都提醒自己时不能一直自动请求下去
pub(super) const MAX_WAKES: u32 = 8;
/// 一轮回复最多拆成几条消息，再写发送工具就接在最后一条后面：每拆一条都要把整个对话存一遍，
/// 模型陷进重复（一直写发送）时几 KB 的回复就能把界面拖死
pub(super) const MAX_BUBBLES: u32 = 64;
/// 一轮回复里最多记几条提醒自己：每条都是一段进上下文的通知
pub(super) const MAX_REMINDS: usize = 8;
/// 一个对话里最多同时挂多少个定时提醒
pub(super) const MAX_TIMERS: usize = 64;
/// 一轮回复里最多生成几次图片、视频（合计）：每一次都是按次计费的请求，模型陷进重复、
/// 或被网页内容诱导着写满一屏标记时，不能一下子发出几十个
pub(super) const MAX_GENS: u32 = 4;
/// 一轮回复里最多调用几次 MCP 工具：模型陷进重复、或被工具结果诱导着写满一屏标记时，不能一下子发出几十个调用
pub(super) const MAX_MCP_CALLS: u32 = 8;
/// 一轮回复里最多调用几次本地工具（理由同上）
pub(super) const MAX_AGENT_CALLS: u32 = 16;
/// 本地工具的结果交回去以后，AI 最多连续自己行动几次：做一件事要读、改、跑好几轮，MAX_WAKES 不够；
/// 也不能没有上限，模型原地打转时每一轮都是一次请求
pub(super) const MAX_AGENT_WAKES: u32 = 50;

/// 审核 AI 最多等多久，过了转成问对方
pub(super) const REVIEW_TIMEOUT: Duration = Duration::from_secs(90);
/// 交给审核 AI 的对方的话：最近几条
pub(super) const REVIEW_WORDS: usize = 3;

/// 一次调用的结果（在线程上跑的、经后端上网的都是它）
pub(super) type Outcome<T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>>>>;

/// 本地工具调用的结果交给谁
pub(super) enum Owner {
    /// 主 AI：作为这一批的通知交回去。带着原生调用的 id（标记写的调用没有）
    Main(Option<String>),
    /// 子代理：交给驱动它的任务（见 start_task）
    Sub { sub: u64, tx: tokio::sync::oneshot::Sender<String> },
}

/// 等着放行（对方确认或审核 AI）的本地工具调用
pub(super) struct Pending {
    pub(super) id: u64,
    pub(super) call: agent::Call,
    pub(super) owner: Owner,
    /// 调用记录挂在哪条消息上
    pub(super) msg: u64,
    /// 子代理的任务说明；主 AI 自己调用的为空
    pub(super) by: String,
    /// 确认条展开后显示的内容
    pub(super) detail: Rc<[(Mark, String)]>,
    /// 点“总是允许”时放行的范围；None 为这次调用不给这个按钮
    pub(super) rule: Option<agent::Rule>,
    /// 审核 AI 拿不准时的理由
    pub(super) unsure: Option<String>,
}

/// 一个子代理的进度
pub(super) struct Sub {
    pub(super) id: u64,
    pub(super) desc: String,
    /// 派它的那条回复：它的调用也记在上面
    pub(super) msg: u64,
    pub(super) step: u32,
    /// 正在执行的调用；空为在等模型回答
    pub(super) doing: String,
    /// 派它的 task 是哪次原生调用
    pub(super) native: Option<String>,
    /// 什么时候派出去的：记进调用记录的用时
    pub(super) since: Instant,
}

/// 原生调用的结果：通知前面带上调用的 id（NUL 夹着），记进上下文时取下来（见 note_hidden）。
/// 这样通知照旧是一段文字，经过 McpCalls 的各条路都不用改
pub(super) fn tagged(note: String, call: Option<&str>) -> String {
    match call {
        Some(id) => format!("\0{id}\0{note}"),
        None => note,
    }
}

/// 一段文字里的图片记号（整段，含两头），按出现的先后。子代理的工具结果里有图片时，照它另起一条 user 消息带上
pub(super) fn image_marks(text: &str) -> Vec<&str> {
    let (open, close) = agent::IMAGE_MARK;
    let (mut out, mut rest) = (Vec::new(), text);
    while let Some(i) = rest.find(open) {
        let Some(j) = rest[i + open.len()..].find(close) else { break;
        };
        let end = i + open.len() + j + close.len();
        out.push(&rest[i..end]);
        rest = &rest[end..];
    }
    out
}

/// tagged 的反面：(调用的 id, 通知)
pub(super) fn untag(note: String) -> (Option<String>, String) {
    match note.strip_prefix('\0').and_then(|rest| rest.split_once('\0')) {
        Some((id, text)) => (Some(id.to_owned()), text.to_owned()),
        None => (None, note),
    }
}

/// 这一轮请求里的原生调用（见 ai/native.rs）
#[derive(Default)]
pub(in crate::view) struct NativeCalls {
    /// 函数名对应哪个工具
    pub(in crate::view) targets: std::collections::BTreeMap<String, native::Target>,
    /// 换成了标记、还没开始执行的调用：(id, 标记里夹着的内容)
    pub(super) queue: VecDeque<(String, String)>,
    /// 流结束前交来的原生记录
    pub(super) record: Option<serde_json::Value>,
}

/// 对话此刻的样子（见 ChatView::todo 的缓存）：消息条数、最后一条的编号与长度、还没进列表的回复多长
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::view) struct TodoKey {
    pub(super) count: usize,
    pub(super) last: u64,
    pub(super) len: usize,
    pub(super) pending: usize,
}

/// ChatView::todo 的缓存：整段对话的结果，以及最后一条之前那些消息的结果。
/// 流式输出时只有最后一条（和还没进列表的回复）在变，前面的不用每来一段都从头扫一遍
#[derive(Default)]
pub(in crate::view) struct TodoCache {
    pub(super) key: TodoKey,
    pub(super) todo: Option<Rc<[agent::TodoItem]>>,
    /// 最后一条之前的消息：条数与其中最后一条的编号
    pub(super) older_key: (usize, u64),
    pub(super) older: Option<Rc<[agent::TodoItem]>>,
}

/// 清单里的事都做完了（没有清单也算）：不再显示，也不再带给 AI
pub(in crate::view) fn todo_done(items: &[agent::TodoItem]) -> bool {
    items.iter().all(|t| t.status == agent::TodoStatus::Completed)
}

/// 等对方选的一个 ask（输入框上方的表格）
pub(super) struct Question {
    pub(super) id: u64,
    pub(super) call: agent::Call,
    pub(super) msg: u64,
    /// 原生调用的 id
    pub(super) native: Option<String>,
}

/// 输入框上方的表格（见 input_view.rs 的 question_card）
#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct QuestionCard {
    pub(in crate::view) id: u64,
    pub(in crate::view) question: Str,
    pub(in crate::view) columns: Rc<[Str]>,
    pub(in crate::view) rows: Rc<[Rc<[Str]>]>,
    /// 后面还排着几个问题
    pub(in crate::view) more: usize,
}

/// 对方怎么回答的 ask
#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) enum Choice {
    /// 选了第几行
    Row(usize),
    /// 在输入框里写了别的方案
    Other(String),
}

/// 输入框上方那一条在做什么
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum Phase {
    /// 等对方确认
    Ask(Ask),
    /// 审核 AI 在看
    Review,
    Run,
    /// 子代理在做
    Sub,
}

/// 对方在确认条上点了哪个
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum Answer {
    Allow,
    /// 这个对话里同一类的都允许
    Always,
    Deny,
}

/// 输入框上方那一条（见 input_view.rs 的 agent_chip）
#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct AgentChip {
    /// 这次调用（或子代理）的编号：换了一个时展开的详情收起
    pub(in crate::view) id: u64,
    pub(in crate::view) phase: Phase,
    /// 命令、路径，或者正在做什么
    pub(in crate::view) text: Str,
    /// 后面还排着几个
    pub(in crate::view) more: usize,
    /// 展开后的内容：完整的命令、要写的内容、修改的前后对照
    pub(in crate::view) detail: Rc<[(Mark, String)]>,
    /// 有“总是允许”按钮：放行的程序名，空为工作目录里的文件
    pub(in crate::view) rule: Option<Str>,
    /// 审核 AI 拿不准的理由
    pub(in crate::view) unsure: Option<Str>,
    /// 子代理的任务说明（是子代理的调用时）
    pub(in crate::view) by: Str,
}

/// 发出去的 MCP 调用与本地工具调用（见 ChatView::start_mcp、start_agent）：都回来了，结果才作为通知交给 AI
#[derive(Default)]
pub(in crate::view) struct McpCalls {
    /// 这一批的编号（0 为还没有）：调用回来时对不上的（已作废、切换过对话）不算数
    pub(super) batch: u64,
    /// 还没回来的调用，包括等对方确认的
    pub(super) inflight: u32,
    pub(super) notes: Vec<String>,
    /// 回复已经结束：最后一个调用回来时，连同这些通知一起交给 AI
    pub(super) waiting: Option<Vec<String>>,
    /// 这一批里有本地工具：结果交回去时 AI 连续行动的次数按 MAX_AGENT_WAKES 算
    pub(super) agent: bool,
    /// 等对方确认的本地工具调用，按写下的顺序
    pub(super) asks: VecDeque<Pending>,
    /// 正在执行的本地工具调用（主 AI 自己的）：(编号, 在做什么)
    pub(super) running: Vec<(u64, String)>,
    /// 交给审核 AI、等它结论的调用
    pub(super) reviewing: Vec<Pending>,
    /// 派出去的子代理
    pub(super) subs: Vec<Sub>,
    /// 驱动子代理、等审核结论的任务：这一批作废时丢掉，跟着停
    pub(super) tasks: Vec<Task<()>>,
    /// 这一批作废（整个换掉）时拨下，正在跑的命令停下
    pub(super) stops: agent::Stops,
    /// 等对方选的 ask，按写下的顺序
    pub(super) questions: VecDeque<Question>,
}

impl McpCalls {
    /// 有调用在途（包括等对方确认的）
    pub(in crate::view) fn busy(&self) -> bool {
        self.inflight > 0
    }
}

/// 正在进行的一次等待
pub(super) struct Waiting {
    pub(super) ms: u64,
    pub(super) since: Instant,
    /// 丢掉即取消
    pub(super) _timer: Task<()>,
}

/// 一轮回复
pub(in crate::view) struct Turn {
    /// 这一轮请求的 id（网络线程按它送内容）
    pub(super) id: u64,
    /// 当前这条消息的 id：发送工具把一轮回复拆成几条
    pub(super) cur: u64,
    /// 还没有正文、没进消息列表的消息
    pub(super) pending: Option<Message>,
    pub(super) filter: ToolFilter,
    pub(super) queue: VecDeque<Piece>,
    pub(super) waiting: Option<Waiting>,
    /// 最近一次等待的时长
    pub(super) last_wait: Option<u64>,
    /// 最近一次等待之后写的文字：没有正文就是这次等待后面没有安排行动
    pub(super) after_wait: String,
    /// 流结束了，以及失败的原因
    pub(super) ended: Option<Option<String>>,
    /// 这条回复已经收尾（后面只剩等待）
    pub(super) settled: bool,
    /// 写了不回消息
    pub(super) silent: bool,
    /// 执行过工具
    pub(super) acted: bool,
    /// 开头的空白不要：两条消息之间的换行不是内容
    pub(super) trim: bool,
    /// 对这一轮的每条消息都有效的工具（不显示名字、不入场说话），每种只留最新的一个
    pub(super) sticky: Vec<Tool>,
    /// 回复结束后要交给 AI 的提醒
    pub(super) reminds: Vec<String>,
    /// 这一轮已经多拆出来几条消息
    pub(super) bubbles: u32,
    /// 这一轮写过生成图片、生成视频（设置要求每条回复都配上、AI 却漏写时由程序补，见 close_turn）
    pub(super) drew: [bool; 2],
    /// 这一轮已经发起了几次生成（见 MAX_GENS）
    pub(super) gens: u32,
    /// 这一轮已经调用了几次 MCP 工具（见 MAX_MCP_CALLS）
    pub(super) mcp_calls: u32,
    /// 这一轮已经调用了几次本地工具（见 MAX_AGENT_CALLS）
    pub(super) agent_calls: u32,
    /// 原生调用
    pub(in crate::view) native: NativeCalls,
}

impl Turn {
    pub(in crate::view) fn new(reply: Message, syntax: Syntax) -> Self {
        Self {
            id: reply.id,
            cur: reply.id,
            pending: Some(reply),
            filter: ToolFilter::new(syntax),
            queue: VecDeque::new(),
            waiting: None,
            last_wait: None,
            after_wait: String::new(),
            ended: None,
            settled: false,
            silent: false,
            acted: false,
            trim: false,
            sticky: Vec::new(),
            reminds: Vec::new(),
            bubbles: 0,
            drew: [false; 2],
            gens: 0,
            mcp_calls: 0,
            agent_calls: 0,
            native: NativeCalls::default(),
        }
    }

    /// 记下对之后每条消息都有效的工具。连写很多次也只算一个：每拆一条消息都要把它们再写一遍，
    /// 写上几万次再不停地拆消息是平方复杂度（界面卡死，标记占满内存）
    pub(super) fn keep_sticky(&mut self, tool: Tool) {
        self.sticky.retain(|t| std::mem::discriminant(t) != std::mem::discriminant(&tool));
        self.sticky.push(tool);
    }

    /// 还能再拆出一条消息吗。能的话记上一条
    pub(super) fn take_bubble(&mut self) -> bool {
        let room = self.bubbles < MAX_BUBBLES;
        self.bubbles += u32::from(room);
        room
    }

    pub(super) fn keep_remind(&mut self, text: &str) {
        if self.reminds.len() < MAX_REMINDS {
            self.reminds.push(text.to_owned());
        }
    }

    pub(in crate::view) fn is_for(&self, id: u64) -> bool {
        self.id == id
    }

    /// 还没进消息列表的回复里写的视觉小说标记：人物沉默着，表情也可以先变
    pub(in crate::view) fn pending_tags(&self) -> &[StageTag] {
        self.pending.as_ref().map_or(&[], Message::stage_tags)
    }

    /// 执行过工具
    pub(super) fn used(&self) -> bool {
        self.acted
    }

    /// 队列里排着的文字
    pub(super) fn queued_text(&self) -> String {
        self.queue.iter().filter_map(|p| if let Piece::Text(s) = p { Some(s.as_str()) } else { None }).collect()
    }

    /// 队列里还没轮到的内容：工具写原文，通知里告诉 AI 它们没执行
    pub(super) fn queued_raw(&self) -> String {
        self.queue
            .iter()
            .map(|p| match p {
                Piece::Text(s) => s.clone(),
                Piece::Tool(Tool::WaitEnd) => String::new(),
                Piece::Tool(t) => t.raw(),
            })
            .collect()
    }

    /// 队列里只剩文字，并且去掉人物标记后是空白
    pub(super) fn only_blank_queued(&self) -> bool {
        self.queue.iter().all(|p| matches!(p, Piece::Text(_) | Piece::Tool(Tool::WaitEnd))) && stage::strip(&self.queued_text()).0.trim().is_empty()
    }
}

/// 当前这条消息
pub(super) fn current<'a>(t: &'a mut Turn, messages: &'a mut [Message]) -> Option<&'a mut Message> {
    let cur = t.cur;
    // 正在写的多半是最后一条：从后往前找，长对话里不必每段文字都把列表走一遍
    t.pending.as_mut().or_else(|| messages.iter_mut().rev().find(|m| m.id == cur))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::message::Role;

    pub(super) fn turn() -> Turn {
        Turn::new(Message::streaming(1, Role::Assistant), Syntax::default())
    }

    /// 连写很多次不显示名字：只留一个，每条新消息不必把它们都写一遍。不入场说话以最新的名字为准
    #[test]
    pub(super) fn sticky_tools_keep_only_the_latest_of_each_kind() {
        let mut t = turn();
        for _ in 0..10_000 {
            t.keep_sticky(Tool::NoName);
        }
        t.keep_sticky(Tool::Offstage("甲".into()));
        t.keep_sticky(Tool::Offstage("乙".into()));
        assert_eq!(t.sticky, [Tool::NoName, Tool::Offstage("乙".into())]);
    }

    #[test]
    pub(super) fn a_turn_splits_into_a_limited_number_of_bubbles() {
        let mut t = turn();
        assert_eq!((0..MAX_BUBBLES * 2).filter(|_| t.take_bubble()).count(), MAX_BUBBLES as usize);
        assert!(!t.take_bubble());
    }

    #[test]
    pub(super) fn reminders_per_turn_are_limited() {
        let mut t = turn();
        for _ in 0..MAX_REMINDS * 2 {
            t.keep_remind("喝水");
        }
        assert_eq!(t.reminds.len(), MAX_REMINDS);
    }
}
