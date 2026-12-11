//! ChatView：对话页的状态与构造，几个共用的常量和小函数，以及读取、设置人设、朗读这些零碎的接口。

use crate::view::chat::{load_front, media_gen, profile, render, turn};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use silky_flat::*;
use smallvec::SmallVec;

use crate::ai::backend::Backend;
use crate::ai::prompt;
use crate::data::store::{Attachment, ConvMeta, ConvSummary, Settings, Store, StoredMsg, StoredRole};
use crate::motion::scroll::Scroll;
use crate::shared::ViewSharedState;
use crate::text::height_index::{HeightIndex, Seg};
use crate::text::message::{Message, Role};
use silky_flat::rise::easing::Bezier;

use crate::view::chat::avatars::Avatars;
use crate::view::chat::msg_actions::{MsgAction, MsgActions};
use crate::view::widgets::tween::Tween;

use crate::view::*;

/// 取消编辑后输入框收回去要多久：提示条 0.32s，框的弹簧约 0.4s
/// 启动后过这么久把设置面板预热一遍（见 ChatRoot::warm_settings）：等头几帧的入场与首屏加载过去
/// 复制变色按字节计时：一个字大约几个字节（中文 3、西文 1）
pub(in crate::view) const FLASH_BYTES_PER_CHAR: f32 = 2.5;
pub(in crate::view) const WARM_SETTINGS_AFTER: std::time::Duration = std::time::Duration::from_millis(600);
/// 再过这么久预热对话抽屉：两样挤在同一帧里要卡上近百毫秒，错开之后各自只是一帧
pub(in crate::view) const WARM_HISTORY_AFTER: std::time::Duration = std::time::Duration::from_millis(300);
pub(in crate::view) const CANCEL_BOUNCE_WINDOW: std::time::Duration = std::time::Duration::from_millis(600);
/// 视口宽度变化后这段时间里贴底的滚动当帧落定（见 ChatView::tick）：屏外的消息还在按新宽度陆续重量
/// 页面缩放落定后消息的高度还用弹簧跟这么久：落定时按此刻的宽度重新分行（缩小），那一行要平滑地收回去
pub(in crate::view) const REWRAP_HOLD: std::time::Duration = std::time::Duration::from_millis(600);
pub(in crate::view) const REFLOW_HOLD: std::time::Duration = std::time::Duration::from_millis(400);
/// 保存按钮存好后“已保存”留多久再换回原来的字
pub(in crate::view) const SAVE_SHOWN: std::time::Duration = std::time::Duration::from_millis(1800);
/// 编辑提醒辉光亮起展开的时长与曲线：慢慢起步、柔和收尾，看得清它展开的过程
pub(in crate::view) const EDIT_GLOW_DUR: f32 = 0.7;
pub(in crate::view) const EDIT_GLOW_EASE: Bezier = Bezier { x1: 0.3, y1: 0.0, x2: 0.2, y2: 1.0 };

pub(crate) struct ChatView {
    /// 这一页的编号：主页与滑出去的旧页各一个，表与事件处理按它找到这一页（见 ChatRoot::chat_by_id）
    pub(crate) id: u64,
    pub(in crate::view) ui_family: Str,
    /// 代码（行内代码、代码块）用的等宽字体族
    pub(in crate::view) mono_family: Str,
    /// 粗体与标题用的字体族（界面字体没有真正的粗体字形时换一个有的）
    pub(in crate::view) bold_family: Str,
    pub(in crate::view) messages: Vec<Message>,
    pub(in crate::view) active_from: usize,
    /// 消息列表的滚动。排好版之后才走（见 ListSeat::step），所以与列表的座位共用
    pub(in crate::view) scroll: Rc<RefCell<Scroll>>,
    pub(in crate::view) shared: Rc<ViewSharedState>,
    pub(in crate::view) layout_gen: u64,
    pub(in crate::view) layout_w: f32,
    /// 排版宽度取整到设备像素之前（页面缩放时按它估高度，见 update_layout_gen）
    pub(in crate::view) layout_raw: f32,
    pub(in crate::view) pending_w: f32,
    pub(in crate::view) layout_sf: f32,
    /// 页面缩放的中心（窗口里的设备像素的 y，见 zoom.rs）：缩放途中消息列表对准它，没在缩放时为 None（对准视口上缘）
    pub(in crate::view) zoom_focal: Option<f32>,
    /// 缩放中心底下那一点：哪条消息（编号）、在它的几成高处。缩放开始时定下，之后每遍都把它摆回中心底下（见 hold_zoom_anchor）
    pub(in crate::view) zoom_anchor: Option<(u64, f32)>,
    /// 页面缩放途中（字还在梯子上、没落定）：露出来的行当帧开始加载（见 LoadFront::set_zooming）
    pub(in crate::view) zooming: bool,
    /// 页面缩放途中消息按此刻逻辑宽度的几成分行（见 ZoomFrame::wrap），停着时为 None
    pub(in crate::view) zoom_wrap: Option<f32>,
    /// 这一帧实际按几成分行：消息的高度上一帧起已经用弹簧跟着内容（smooth_rows）才按 zoom_wrap，
    /// 不然重新分行的那一帧行还没有弹簧可用，多出、少掉的一行直接跳
    pub(in crate::view) wrap: f32,
    /// 消息一行行的高度用弹簧跟着内容（见 MESSAGE_ROW_SMOOTH）：缩放途中及落定后 REWRAP_HOLD 之内
    pub(in crate::view) smooth_rows: bool,
    pub(in crate::view) smooth_until: Option<std::time::Instant>,
    pub(in crate::view) plan: Vec<Seg>,
    pub(in crate::view) plan_scratch: Vec<Seg>,
    pub(in crate::view) hidx: HeightIndex,
    /// 代码块、生成的图片上各保存（预览）按钮的状态
    pub(in crate::view) saves: crate::view::widgets::motion::Saves,
    /// 上一次整个推进（重画）的时刻：消息从这里走到这一帧（中间只滚动、没重画的帧也算在内）
    pub(in crate::view) last_full: Instant,
    /// 此刻的滚动位置（没有对齐），列表的滚动每帧从这里读
    pub(in crate::view) pos: Rc<Cell<f32>>,
    /// 最近一次内容往哪边滚（正为往下）：滚动途中多排的那一截排在前头（见 chat/render.rs）
    pub(in crate::view) heading: f32,
    /// 内容的高度（排版之前的估计：上一帧量出的与高度索引里的取大的）
    pub(in crate::view) seen_h: f32,
    /// 动的只有滚动：之后的帧只推进物理，表不重写，直到滚出 ride_range（见 chat/render.rs 的 pace）
    pub(in crate::view) riding: bool,
    pub(in crate::view) ride_range: render::Riding,
    /// 下一帧要整个推进一遍：消息、弹簧还在动
    pub(in crate::view) stale: bool,
    /// 量出来的尺寸、起点变了：要整个推进一遍。摆好之后由表写入
    pub(in crate::view) resync: Rc<Cell<bool>>,
    /// 这一帧整列的样子，与写它的表
    pub(in crate::view) sheet: render::Sheet,
    pub(in crate::view) flat: Option<silky_flat::Flat<World>>,
    /// 列表的滚动
    pub(in crate::view) seat: Rc<render::ListSeat>,
    /// 动画时间轴上的此刻，入场中的字逐帧从这里取
    pub(in crate::view) time: Rc<Cell<f64>>,
    /// 光标停在哪一行说明、哪一张思考过程的标题上
    pub(in crate::view) hot: Option<render::Hot>,
    pub(in crate::view) last_busy: bool,
    /// 上一帧的视口宽度，与宽度变化后贴底改为当帧落定的截止时刻（见 tick）
    pub(in crate::view) last_vw: f32,
    pub(in crate::view) reflow_until: Instant,
    /// 轮询释放排版缓存的游标，见 sweep_release
    pub(in crate::view) release_cursor: usize,
    pub(in crate::view) backend: Rc<Backend>,
    pub(in crate::view) stream_task: Option<Task<()>>,
    /// 当前对话在记录中的 id；新对话在第一次保存时才分配
    pub(crate) conv_id: Option<u64>,
    /// 当前对话里超出消息限制、已不在消息列表中的较早消息。保存时接在最前面原样写回：
    /// 列表只为显示与排版限长，不能因此把记录里的旧消息也一并删掉
    pub(in crate::view) archived: Vec<StoredMsg>,
    /// 抽屉打开时内容虚化的程度（0..1），见 depth.rs
    pub(in crate::view) blur: f32,
    /// 切换对话时消息区的水平位置（以页宽为单位，0 为原位），见 page_slide.rs
    pub(in crate::view) slide: f32,
    /// 加载动画的波前
    pub(in crate::view) load_front: Rc<load_front::LoadFront>,
    /// 是否绘制顶栏（HUD 与分隔线）。被顶出窗口的旧页不画：顶栏不随页面滑动
    pub(in crate::view) chrome: bool,
    /// 打开对话后还剩几帧算作“刚打开”：这几帧里出现的一屏消息自上而下错开开始加载（见 render.rs 的 load_gate）。
    /// 抽屉的虚化盖着时不倒数，收起抽屉、内容露出来时才开始
    pub(in crate::view) load_wave: u8,
    /// 刚打开对话，高度量完之前贴在底部（见 Scroll::pin_bottom）
    pub(in crate::view) open_pin: bool,
    /// 消息的多功能栏（编辑 / 删除 / 重试回答 / 开对话分支），见 msg_actions.rs
    pub(in crate::view) actions: MsgActions,
    /// 光标停在工具栏的哪个按钮上（按钮的图标随之变色）
    pub(in crate::view) action_hover: Option<(u64, MsgAction)>,
    /// 正在输入框里编辑的消息
    pub(in crate::view) editing: Option<u64>,
    /// 正在编辑的消息刚刚没了，下一次能发事件时通知输入框退出编辑
    pub(in crate::view) edit_gone: bool,
    /// 取消编辑后到这个时刻之前，输入框收回去带来的视口变化会让消息黏滞地弹一下（见 Scroll::viewport_changed）
    pub(in crate::view) cancel_bounce_until: Instant,
    /// 编辑提醒辉光的进度：正在编辑的那条亮起展开，退出编辑或换了一条时原路收回，收完移除
    pub(in crate::view) edit_glows: SmallVec<[(u64, Tween); 2]>,
    /// 有消息正在收起（见 message.rs 的 Collapse）
    pub(in crate::view) collapsing: bool,
    /// 正在朗读的消息：它工具栏上的“朗读”换成“停止”
    pub(in crate::view) speaking: Option<u64>,
    /// 朗读停在半路的消息（再点“朗读”从停下的地方接着读，见 ChatRoot::toggle_speak）
    pub(in crate::view) read_paused: Option<u64>,
    /// 视觉小说页面开着：发出的请求带上人物形象的提示词（见 stage.rs）
    pub(in crate::view) vn_stage: bool,
    /// 消息上方的头像与名字：显示开关与头像行的高度（见 profile.rs）
    pub(in crate::view) heads: profile::Heads,
    /// 本帧还有头像行的动画在走
    pub(in crate::view) head_pending: bool,
    /// 正在执行工具标记的这一轮回复（见 turn.rs）
    pub(in crate::view) turn: Option<turn::Turn>,
    /// 在途的 MCP 调用（见 turn.rs）：回复写完了它们可能还没回来
    pub(in crate::view) mcp: turn::McpCalls,
    /// 写出来的各条消息上一帧在窗口里的位置：设置按钮丢上去中断回复时找落点（见 interrupt.rs）
    pub(in crate::view) msg_at: chat::interrupt::MsgFrames,
    /// 中断回复时扫过字的波（见 interrupt.rs）
    pub(in crate::view) stop_wave: Option<chat::interrupt::StopWave>,
    /// 对方在确认条上点过“总是允许”的本地工具调用（这个对话里有效，不保存）
    pub(in crate::view) allow: Vec<crate::ai::agent::Rule>,
    /// 只有标记、没进列表的回复调用过的本地工具：记到下一条进列表的回复上（见 turn.rs 的 log_call）
    pub(in crate::view) orphan_calls: Vec<crate::data::store::CallLog>,
    /// 有本地工具调用正在执行时，每过一秒重写一次（见 turn.rs 的 live_call）
    pub(in crate::view) live_tick: Option<Task<()>>,
    /// 上一次请求的 system 与工具的指纹，以及这一轮工具循环（对方说话以后 AI 连续行动的这些请求）里它一直没变：
    /// Anthropic 的思考块只在没变时传回（签名按生成它时的前缀校验，见 ai/native.rs）
    pub(in crate::view) last_prefix: u64,
    pub(in crate::view) prefix_stable: bool,
    /// 最近一次写下的任务清单（见 turn.rs 的 todo）：按消息条数、最后一条的长度认出对话变了没有
    pub(in crate::view) todo_cache: std::cell::RefCell<turn::TodoCache>,
    /// 等待结束后 AI 自己接着行动了几次（对方一发消息就清零）
    pub(in crate::view) wakes: u32,
    /// 下一个定时提醒的闹钟（见 turn.rs），丢掉即取消
    pub(in crate::view) alarm: Option<Task<()>>,
    /// 这个对话属于哪个项目、哪张角色卡、哪个群；0 为没有
    pub(in crate::view) project: u64,
    pub(in crate::view) character: u64,
    pub(in crate::view) group: u64,
    /// 群聊的调度：这一轮问到谁、并行的各个通道（见 chat/group.rs）
    pub(in crate::view) crew: chat::group::Crew,
    /// 这个对话前面部分的总结
    pub(in crate::view) summary: Option<ConvSummary>,
    /// 裁判开着的群聊里各成员自己的总结（见 chat/group.rs 的 summarize_members）
    pub(in crate::view) views: Vec<crate::data::store::MemberView>,
    /// 正在进行的总结（丢掉即取消），以及它总结到第几条（从整个对话的开头数）
    pub(in crate::view) summary_task: Option<(Task<()>, usize)>,
    /// 删掉的消息带的附件：下次保存之后，别的地方不用了就删掉文件
    pub(in crate::view) orphans: Vec<Attachment>,
    /// 生成的图片的缩略图（见 media_gen.rs）
    pub(in crate::view) media: media_gen::MediaCache,
    /// 这个对话的作者注释与对话变量（存在对话记录里，见 ConvMeta）
    pub(crate) author_note: crate::data::store::AuthorNote,
    /// 对话变量：宏在拼提示词时也能改（见 system_prompts_for），所以用 RefCell
    pub(crate) vars: RefCell<std::collections::BTreeMap<String, String>>,
    /// 宏改过的全局变量，等下次能写设置时写进去（见 reply.rs 的 commit_globals）
    pub(in crate::view) globals: RefCell<Option<std::collections::BTreeMap<String, String>>>,
    /// 世界树节点的定时效果：发出请求时记下（见 system_prompts_for），所以用 RefCell
    pub(in crate::view) timed: RefCell<std::collections::BTreeMap<u64, u32>>,
    /// 正在进行的继续、代写：这次回复写完后并进原来那条回复、放进输入框（见 reply.rs 的 end_special）
    pub(in crate::view) special: Option<Special>,
}

/// 不是普通回复的一次请求
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum Special {
    /// 接着 target 这条回复往下写：重新打开它，字直接接在后面（from 为开始时正文有多长）
    Continue { target: u64, from: usize },
    /// 以用户的口吻写下一句：写进 temp 这条临时的回复，写完放进输入框
    Impersonate { temp: u64 },
}

impl Special {
    /// 这次回复写进哪一条
    pub(in crate::view) fn stream(self) -> u64 {
        match self {
            Self::Continue { target, .. } => target,
            Self::Impersonate { temp } => temp,
        }
    }
}

/// 上下文里附件内容的开头：用户自己写的话到这里为止（联网搜索只搜用户的话）
pub(crate) const ATTACH_MARK: &str = "\n\n[附件 ";
/// 一次请求最多识别几个附件：新开识别模型时不把整个对话的附件都送一遍
pub(in crate::view) const MAX_RECOGNIZE: usize = 8;

/// 附件的内容接在消息文字后面的样子
pub(crate) fn attachment_note(a: &Attachment, note: &str) -> String {
    format!("{ATTACH_MARK}{}（{}）]\n{}", a.name, a.kind.label(), note.trim())
}

/// 新聊天页的编号，全进程唯一：主页与翻页时滑出去的旧页各一个（见 ChatRoot::chat_by_id）
pub(in crate::view) fn fresh_chat() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// 新消息的 id，全进程唯一。切换对话时旧页与新页同时存在，根视图又按 id 记着正在朗读的消息：
/// 各页从 1 计数的话，新对话里同 id 的另一条消息会被当成正在朗读（点“朗读”反而是停止），旧朗读的失败提示也会挂到它上面
pub(in crate::view) fn fresh_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// 弹出系统的文件选择框选一张图。Android、iOS 上是系统的文档选择器：只列出图片，选中的图先复制进应用缓存（临时目录），再按路径导入
pub(in crate::view) fn pick_image(prompt: &str, fx: &Fx<World>) -> PathPick {
    #[cfg(target_os = "android")]
    {
        let _ = (prompt, fx);
        silky_flat::platform::android::pick_files(&["image/*"], false)
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (prompt, fx);
        silky_flat::platform::ios::pick_files(&["public.image"], false)
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fx.pick(Pick::File, prompt.to_owned())
}

/// 算作对话内容的消息：错误提示、空消息、正在收起的不算
pub(in crate::view) fn usable(m: &Message) -> bool {
    !m.error && (!m.text.is_empty() || m.has_media()) && m.collapse.is_none()
}

/// 发给 AI 的消息：算作对话内容、又没有隐藏的
pub(in crate::view) fn sent(m: &Message) -> bool {
    usable(m) && !m.ghost
}

/// 没有内容可看的空消息（停止回复、发新消息打断时从列表里清掉，见 cancel_stream / send 的 prune_empty）。
/// 生成的图片、视频也算内容（见 usable）：只写了图、没有正文的回复停止、被打断时照样保留，
/// 自然结束的 end_reply 也保留这种消息，不能当空消息清掉
pub(in crate::view) fn empty_shell(m: &Message) -> bool {
    m.text.is_empty() && !m.has_media()
}

/// 发给 AI 的工具说明：(行动工具（总开关开着时）, 生成图片与视频（打开了的）)，改写过的用改写过的
/// 行动工具、生成图片与视频、MCP 工具、本地 agent 的说明（各自没开着的为 None）。mcp：连上了的服务器与它们的工具
pub(in crate::view) fn tool_prompt(
    syntax: &crate::ai::tools::Syntax,
    settings: &Settings,
    cast: Option<&[crate::data::store::VnCharacter]>,
    mcp: &[(String, Vec<stream_pipe::mcp::McpTool>)],
    project: u64,
    native: bool,
) -> ToolPrompts {
    let acts = if settings.tool_calls { syntax.prompt(cast, settings.vn_focus(project) == crate::data::store::VnFocus::Ai).map(|d| prompt::custom_or(settings, prompt::BuiltinKey::Tools, d)) } else { None };
    let gen = syntax.gen_prompt(&settings.media_gen).map(|d| prompt::custom_or(settings, prompt::BuiltinKey::Gen, d));
    ToolPrompts { acts, gen, mcp: syntax.mcp_prompt(mcp, native), agent: syntax.agent_prompt(settings, native) }
}

pub(in crate::view) struct ToolPrompts {
    pub(in crate::view) acts: Option<String>,
    pub(in crate::view) gen: Option<String>,
    pub(in crate::view) mcp: Option<String>,
    pub(in crate::view) agent: Option<String>,
}

/// 写入记录的形式；错误提示与空消息不保存。回复里的视觉小说标记随原文一起保存。
/// prev 为上次存下的同一位置的消息：原文没变就共用它那一份，不再复制，记录里比较时也只比指针
pub(in crate::view) fn stored(m: &Message, prev: Option<&StoredMsg>) -> Option<StoredMsg> {
    let text = m.history_text();
    usable(m).then(|| StoredMsg {
        role: if m.role == Role::User { StoredRole::User } else { StoredRole::Assistant },
        text: prev.filter(|p| &*p.text == text).map_or_else(|| text.into(), |p| p.text.clone()),
        speaker: m.speaker,
        heard: m.heard.clone(),
        hidden: m.stored_hidden(),
        timers: m.timers.clone(),
        attachments: m.attachments.clone(),
        sources: m.sources.to_vec(),
        calls: m.calls.to_vec(),
        took: m.took(),
        ghost: m.ghost,
    })
}

impl ChatView {
    /// 消息区的表
    pub(crate) fn table(&mut self, fx: &Fx<World>) -> silky_flat::Flat<World> {
        if self.flat.is_none() {
            self.flat = Some(render::flat(self, fx.typesetter()));
        }
        self.flat.clone().expect("刚建好")
    }

    /// 要根视图做的事（编辑、朗读、切换对话……）：这一段结束后拿着整个世界做。被顶出窗口的旧页不再说话
    pub(in crate::view) fn to_root(&self, fx: &mut Fx<World>, f: impl FnOnce(&mut World, &mut Fx<World>) + 'static) {
        if self.chrome {
            fx.later(f);
        }
    }
}

impl ChatView {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::view) fn new(id: u64, ui_family: Str, mono_family: Str, bold_family: Str, backend: Rc<Backend>, heads: profile::Heads,
    ) -> Self {
        let now = silky_flat::now();
        let (shared, pos) = (Rc::new(ViewSharedState::default()), Rc::<Cell<f32>>::default());
        let scroll = Rc::new(RefCell::new(Scroll::new()));
        Self {
            id,
            ui_family,
            mono_family,
            bold_family,
            messages: Vec::new(),
            active_from: 0,
            scroll: scroll.clone(),
            shared: shared.clone(),
            layout_gen: 1,
            layout_w: -1.0,
            layout_raw: -1.0,
            pending_w: -1.0,
            layout_sf: 0.0,
            zoom_focal: None,
            zoom_anchor: None,
            zooming: false,
            zoom_wrap: None,
            wrap: 1.0,
            smooth_rows: false,
            smooth_until: None,
            plan: Vec::new(),
            plan_scratch: Vec::new(),
            hidx: HeightIndex::new(),
            saves: Default::default(),
            last_full: now,
            pos: pos.clone(),
            heading: 0.0,
            seen_h: 0.0,
            riding: false,
            ride_range: Default::default(),
            stale: false,
            resync: Rc::default(),
            sheet: Default::default(),
            flat: None,
            seat: Rc::new(render::ListSeat::new(shared.clone(), pos, scroll)),
            time: Rc::default(),
            hot: None,
            last_busy: false,
            last_vw: 0.0,
            reflow_until: now,
            release_cursor: 0,
            backend,
            stream_task: None,
            conv_id: None,
            archived: Vec::new(),
            blur: 0.0,
            slide: 0.0,
            load_front: Rc::default(),
            chrome: true,
            load_wave: 0,
            open_pin: false,
            actions: MsgActions::new(),
            action_hover: None,
            editing: None,
            edit_gone: false,
            cancel_bounce_until: silky_flat::now(),
            edit_glows: SmallVec::new(),
            collapsing: false,
            speaking: None,
            read_paused: None,
            vn_stage: false,
            heads,
            head_pending: false,
            turn: None,
            mcp: turn::McpCalls::default(),
            msg_at: Rc::default(),
            stop_wave: None,
            allow: Vec::new(),
            orphan_calls: Vec::new(),
            live_tick: None,
            last_prefix: 0,
            prefix_stable: false,
            todo_cache: Default::default(),
            wakes: 0,
            alarm: None,
            project: 0,
            character: 0,
            group: 0,
            crew: chat::group::Crew::default(),
            summary: None,
            views: Vec::new(),
            summary_task: None,
            orphans: Vec::new(),
            media: media_gen::MediaCache::default(),
            author_note: Default::default(),
            vars: Default::default(),
            globals: Default::default(),
            timed: Default::default(),
            special: None,
        }
    }

    /// 还没有内容的新对话跟着对话抽屉里选中的项目与角色走
    pub(in crate::view) fn enter_fresh(&mut self, store: &Store, avatars: &mut Avatars, fx: &mut Fx<World>) {
        let s = &store.settings;
        self.project = s.project(s.current_project).map_or(0, |p| p.id);
        self.group = s.group(s.current_group).map_or(0, |g| g.id);
        self.character = if self.group != 0 { 0 } else { s.character(s.current_character).map_or(0, |c| c.id) };
        self.sync_persona(store, avatars, fx);
    }

    /// 消息上方的名字与头像换成这个对话的角色；没有角色时用设置里的
    pub(in crate::view) fn sync_persona(&mut self, store: &Store, avatars: &mut Avatars, fx: &mut Fx<World>) {
        let s = &store.settings;
        let card = s.character(self.character);
        self.heads.set_bot_name(card.map(|c| Str::from(c.name.clone())).filter(|n| !n.trim().is_empty()));
        let path = card.map(|c| c.avatar.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| s.profile.bot_avatar.clone());
        avatars.show(Role::Assistant, path, fx);
        // 这个角色锁定了用户身份：换过去
        let bound = card.map_or(0, |c| c.persona);
        if bound != 0 && bound != s.active_persona && s.personas.iter().any(|p| p.id == bound) {
            self.to_root(fx, move |w, fx| w.use_persona(bound, fx));
        }
    }

    /// 角色卡改过（名字、头像）：当前对话跟上
    pub(crate) fn refresh_persona(&mut self, store: &Store, avatars: &mut Avatars, fx: &mut Fx<World>) {
        if self.messages.is_empty() && self.conv_id.is_none() {
            self.enter_fresh(store, avatars, fx);
        } else {
            // 所属的项目被删掉了：记录里已经改成不属于任何项目（Store::drop_project），这里还记着的话下次保存又写回去
            if store.settings.project(self.project).is_none() {
                self.project = 0;
            }
            self.sync_persona(store, avatars, fx);
        }
    }

    pub(crate) fn scope(&self) -> (u64, u64, Option<&ConvSummary>) {
        (self.project, self.character, self.summary.as_ref())
    }

    pub(in crate::view) fn meta(&self) -> ConvMeta {
        ConvMeta {
            project: self.project,
            character: self.character,
            group: self.group,
            summary: self.summary.clone(),
            views: self.views.clone(),
            note: self.author_note.clone(),
            vars: self.vars.borrow().clone(),
            timed: self.timed.borrow().clone(),
        }
    }

    pub(crate) fn set_vn_stage(&mut self, on: bool) {
        self.vn_stage = on;
    }

    pub(crate) fn set_speaking(&mut self, id: Option<u64>) {
        if self.speaking != id {
            if let Some(old) = self.speaking {
                self.finish_reading(old);
            }
            self.speaking = id;
        }
    }

    pub(crate) fn set_read_paused(&mut self, id: Option<u64>) {
        self.read_paused = id;
    }

    /// 正在朗读的这条消息读到了全文的几成（按音频播了多久折算，见 ReadFront）
    pub(crate) fn read_fraction(&self, id: u64) -> Option<f32> {
        let m = self.messages.iter().find(|m| m.id == id)?;
        Some(m.flash.as_ref()?.front()?.fraction())
    }

    /// 朗读这条消息：被朗读的字跟着读到的位置换上复制色入场（见 text/flash.rs 的 ReadFront），读完停一会儿再变回去。
    /// base 为接着上次停下的地方读时已经读过的比例：读过的那一段先快速按加载的节奏变色到那里，再跟着朗读往后走
    pub(crate) fn read_along(&mut self, id: u64, progress: std::sync::Arc<crate::media::audio::Progress>, base: f32, rest: &str) {
        let now = crate::motion::spring::now();
        let Some(m) = self.messages.iter_mut().find(|m| m.id == id) else { return;
        };
        let (_, think, len) = m.copy_text();
        let est = crate::media::audio::estimate_secs(rest);
        let front = Rc::new(crate::text::flash::ReadFront::resumed(progress, est, base, now, len as f32));
        m.flash = Some(crate::text::flash::CopyFlash::reading(now, len, FLASH_BYTES_PER_CHAR, front));
        m.flash_think = think;
    }

    /// 朗读结束（读完或停下）：读到的字停一会儿再依次变回去，没读到的不变
    pub(in crate::view) fn finish_reading(&mut self, id: u64) {
        let now = crate::motion::spring::now();
        if let Some(f) = self.messages.iter().find(|m| m.id == id).and_then(|m| m.flash.as_ref()) {
            if let Some(front) = f.front() {
                front.finish(now, f.span());
            }
        }
    }

    #[inline]
    pub(crate) fn message_mut_at(&mut self, index: usize, id: u64) -> Option<&mut Message> {
        if self.messages.get(index).is_some_and(|m| m.id == id) {
            return self.messages.get_mut(index);
        }
        self.messages.iter_mut().find(|m| m.id == id)
    }
}
