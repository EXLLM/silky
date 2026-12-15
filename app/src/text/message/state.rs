//! 消息的数据：角色、正文与排版缓存、流式状态、附加的调用与耗时、隐藏消息的结构。

use std::cell::Cell;
#[cfg(test)]
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

#[cfg(test)]
use silky_flat::Hsl;
use silky_flat::Str;
#[cfg(test)]
use smallvec::SmallVec;

use crate::ai::stage::{StageTag, TagFilter};
use crate::data::store::{Attachment, AvatarShape, StoredTimer};
use silky_flat::rise::{Reveal, RiseCache};

use super::*;

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub(crate) enum Role { User, Assistant }

#[cfg(test)]
/// 流式回复末尾各段字此刻的颜色（渐显）
pub(crate) type InkList = SmallVec<[(Range<usize>, Hsl); 16]>;

/// 只带附件、没写字的提问存的文字：消息总要有文字才算内容（发给 AI 的上下文里也是它），界面上不画成气泡
pub(crate) const ONLY_ATTACHMENTS: &str = "（附件）";

pub(crate) struct Message {
    pub(crate) id: u64,
    pub(crate) role: Role,
    pub(crate) text: String,
    /// 这条消息正文与舞台原文的字节上限，由聊天设置传入
    pub(crate) max_bytes: usize,
    pub(crate) off: Vec<usize>,
    pub(crate) done: bool,
    pub(crate) finalized: bool,
    pub(crate) shown: f32,
    pub(crate) speed: f32,
    pub(crate) rate: Option<f32>,
    pub(crate) last_arrival: Option<Instant>,
    pub(crate) solid: usize,
    /// 入场的位移与淡入
    pub(crate) entry: Entry,
    /// 上一次推进（advance）的动画时间
    pub(super) stepped: f64,
    pub(crate) measured: Rc<Cell<(u64, f32)>>,
    /// 逐字入场动画状态：随消息存活，不随虚拟列表裁剪丢失
    pub(crate) rise: RiseCache,
    /// 请求失败的提示：以警示色显示，不写入对话记录、不作为上下文发给服务端
    pub(crate) error: bool,
    /// 按加载动画显示的消息：从对话记录恢复的，以及流式输出放完的。滚出视口后复位，滚回来时重播（见 render.rs）
    pub(crate) restored: bool,
    /// 气泡、对话框这层底也跟着字入场：打开对话时、滚回视口时。原位改完的消息、刚放完入场的回复框一直在，不用重来
    pub(crate) surface_enters: bool,
    /// 正在收起、收完即移除；收起中的消息不再保存，也不作为上下文发给服务端
    pub(crate) collapse: Option<Collapse>,
    /// 工具栏开着时随加载动画入场的时刻（与 at_time 同一时间轴）：NaN 为等着排进加载的波（滚出视口复位后），
    /// −∞ 为不播（平常拉出工具栏走它自己的滑出动画）。
    pub(crate) toolbar_at: Rc<Cell<f64>>,
    /// 工具栏这一帧摆在哪：消息框按它把分裂出来的水滴一起画上（见 view/chat/render/goo.rs）
    pub(crate) bar_spot: Rc<BarSpot>,
    /// 回复正文的 Markdown 解析结果与各片叶子的入场动画状态（见 markdown.rs）
    pub(super) md: Option<MdView>,
    /// 回复上方的一行说明（联网搜索的进展与结果），不保存
    pub(crate) note: Option<Str>,
    /// 最近显示过的那句说明，与它被拿掉的时刻：说明没了以后这一块还要收一会儿，字在收起途中淡掉（见 render.rs）
    pub(crate) note_last: Option<(Str, Option<Instant>)>,
    /// 联网搜索找到的网页：点开那行说明时列出来（见 view/chat/sources.rs）
    pub(crate) sources: Rc<[crate::data::store::WebSource]>,
    /// 这条回复调用过的本地工具：回复底下一行一行列出来（见 view/chat/calls.rs）
    pub(crate) calls: Rc<[crate::data::store::CallLog]>,
    /// 正在执行、还没有结果的调用（不保存）：接在调用记录后面，用时一秒一秒往上数
    pub(crate) live: Vec<LiveCall>,
    /// 那几行的入场、展开状态，不保存
    pub(crate) strip: crate::view::CallStrip,
    pub(crate) sources_card: crate::view::SourcesCard,
    /// 开始等这条回复的时刻：回复写完时算出用了多久。从对话记录恢复的没有
    pub(crate) began: Option<Instant>,
    /// 从发出请求到写完用了多久（毫秒）；还在写、或者不知道的为 None
    pub(crate) reply_ms: Option<u64>,
    /// 从对话记录恢复的各段思考用时（秒）：解析出思考过程时交给它们（见 markdown）
    pub(super) think_secs: Vec<f32>,
    /// 回复里的视觉小说标记与原文；None 为没有（用户的消息、没有标记的回复）
    pub(crate) stage: Option<Box<StageText>>,
    /// 紧跟在这条消息后面、不显示的上下文（见 view/chat/turn.rs）
    pub(crate) hidden: Vec<Hidden>,
    /// hidden 里的视觉小说标记：人物沉默时表情也可以变，按出现顺序
    pub(crate) hidden_tags: Vec<StageTag>,
    /// AI 给自己定的、还没响的提醒（见 view/chat/turn.rs）
    pub(crate) timers: Vec<StoredTimer>,
    /// 这条消息带的附件（回复上的是 AI 生成的图片、视频，见 view/chat/media_gen.rs）
    pub(crate) attachments: Vec<Attachment>,
    /// 还在生成（或生成失败）的图片、视频，不保存
    pub(crate) gens: Vec<crate::view::GenSlot>,
    /// 这条回复不显示名字（`<no_name>`）
    pub(crate) nameless: bool,
    /// 隐藏：照常显示（淡一些），但不发给 AI（见 StoredMsg::ghost）
    pub(crate) ghost: bool,
    /// 群聊里说这句话的角色卡；0 为用户，或单人对话里的 AI
    pub(crate) speaker: u64,
    /// 裁判开着的群聊里，成员们对这条消息感知到多少；None 为还没判
    pub(crate) heard: Option<crate::data::store::Perception>,
    /// 群聊成员在视觉小说里的名字：(名牌上的名字, 演 TA 的人物)。TA 的形象标记只认这个人物（见 view/vn/mod.rs 的 tags_newest）
    pub(crate) stage_name: Option<(String, Option<String>)>,
    /// 裁判对各成员的判定，点开说明那一行时列出来：(谁 · 感知到多少, 理由与感知到的内容)。见 view/chat/group.rs
    pub(crate) perceived: Rc<[(String, String)]>,
    pub(crate) head: Head,
    /// 刚发出的提问带的附件开始入场的时刻（视图时钟）：附件先出来，头像跟着，文字隔一会儿再来（见 render.rs 的 ATTACH_LEAD）。
    /// NaN 为图片的缩略图还没解好、先不出来（不画占位的空框）；None 为不播（打开对话时恢复的、没有附件的）
    pub(crate) attach_in: Option<f64>,
    /// 复制后的变色（见 text/flash.rs），单位是被复制那一段（正文或思考过程）叶子的字节
    pub(crate) flash: Option<crate::text::flash::CopyFlash>,
    /// 变色的是思考过程（只有思考过程的回复被复制）
    pub(crate) flash_think: bool,
    /// 回复对话框的尺寸动画；None 时框直接跟着排版走
    pub(crate) box_anim: Option<BoxAnim>,
    /// 回复对话框里的内容排版量出的尺寸（含内边距），摆放时回写
    pub(crate) box_natural: Rc<Cell<(f32, f32)>>,
    /// 对话框内容区的左上角（窗口坐标），摆放时回写
    pub(crate) box_origin: Rc<Cell<(f32, f32)>>,
    /// 回复里已开始入场的字的范围，上一帧绘制时汇总
    pub(crate) box_reveal: Rc<Reveal>,
    pub(super) last_cr: bool,
    pub(super) cache: Option<Str>,
}

/// 正在执行的一次本地工具调用（不保存）：回复底下先列出这一行，计着时（见 view/chat/turn.rs 的 live_call）
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LiveCall {
    /// 这次调用（或子代理）的编号
    pub(crate) id: u64,
    pub(crate) tool: String,
    pub(crate) what: String,
    pub(crate) since: Instant,
}

/// 消息上方头像与名字的动画状态（见 view/chat/profile.rs），随消息存活
#[derive(Default)]
pub(crate) struct Head {
    /// 头像入场开始的时刻（视图时钟）；None 为还没开始
    pub(crate) at: Option<f64>,
    /// 入场时头像的外观（图片版本、形状）：换了头像就重播一次
    pub(crate) look: Option<(u64, AvatarShape)>,
    /// 这一行展开的程度：同一个角色接连发的消息只有第一条带头像与名字，后面的收起。None 为还没排过
    pub(crate) solo: Option<crate::view::widgets::tween::Tween>,
    /// 收起时头像、名字开始飘走的时刻（视图时钟）；没在飘走为 None
    pub(crate) gone: Option<f64>,
}

/// 回复里的视觉小说标记（见 stage.rs）：显示的正文里滤掉，原文另存一份，保存与作为上下文时用原文
#[derive(Default)]
pub(crate) struct StageText {
    pub(super) filter: TagFilter,
    pub(super) raw: String,
    /// 原文超过上限后不再完整：这时退回用正文
    pub(super) overflow: bool,
    /// 原文里有工具标记（见 tools.rs）
    pub(super) tooled: bool,
    pub(crate) tags: Vec<StageTag>,
}

/// 回复各段（顶层块；顶层列表按项）上次排版量出的高度，以及正文在消息区视口里的位置（上一帧）：
/// 视口外的段换成等高的空白，不进排版
#[derive(Default)]
pub(crate) struct MdSizes {
    /// 对不上时高度全部作废重量
    pub(crate) key: SizesKey,
    /// 按段的顺序，NaN 为还没量过
    pub(crate) heights: Vec<f32>,
    /// 按段的顺序：量高度时的宽度。视口外的段换成同样宽的空白，收缩到内容宽度的对话框不会随滚动变窄
    pub(crate) widths: Vec<f32>,
    /// 量高度时各段的字节数：流式输出时前面的段不再变化，留着接着用；变了的段重新量
    pub(crate) bytes: Vec<usize>,
    /// 定稿之后核对过 bytes，之后不用再算
    pub(crate) settled: bool,
    /// (正文顶边相对视口顶边的位置, 视口高度, 当时消息列表的滚动位置)
    pub(crate) view: Option<(f32, f32, f32)>,
}

/// MdSizes 的版本键：(排版版本, 消息列表宽度的位)
pub(crate) type SizesKey = (u64, u32);

/// 工具栏这一帧摆在哪：摆好之后记下（Ui::spot），画消息框时把水滴连同一排按钮的底一起画上（见 view/chat/render/goo.rs）。
/// bar 是整排按钮不含竖直滑动的框，pressed 是点下的那个按钮此刻的框，under 是同一次摆放时消息框的左上角：
/// 滚动时画面可能不重新摆放、整块平移着画，画的时候按框此刻与 under 的差把前两个挪过去
#[derive(Default)]
pub(crate) struct BarSpot {
    pub(crate) under: Cell<Option<silky_flat::Point<silky_flat::Px>>>,
    pub(crate) bar: Cell<Option<silky_flat::Rect<silky_flat::Px>>>,
    pub(crate) pressed: Cell<Option<silky_flat::Rect<silky_flat::Px>>>,
    /// 工具栏太宽时，从靠消息的一端横向滚过的距离。
    pub(crate) scroll: Cell<f32>,
}
