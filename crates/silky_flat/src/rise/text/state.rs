//! 逐字动画的状态：载入的回调、票据、每行的状态、揭开（Reveal）与分段停顿。

use crate::{Rect, Px, Str};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use crate::rise::constants::FINISH_EPS;
use crate::rise::layout::{Layout, LayoutKey, Schedule, Style, StyleKey};

use super::*;

/// 未接入外部时间轴时的回退时钟（进程内单调秒）。
/// 旧实现 4ms 内复用同一时间戳，240Hz 附近相邻帧可能取到同一时刻，360Hz 下隔帧停顿
pub(super) fn wall_seconds() -> f64 {
    thread_local! {
        static EPOCH: Instant = Instant::now();
    }
    EPOCH.with(|e| e.elapsed().as_secs_f64())
}

/// 按行放行的加载动画（打开对话、滚回来时的加载）：文字的每一行露出来了才开始，
/// 同一帧露出来的行按其位置和滚动方向排进同一道波（见 view/chat/load_front.rs）。
/// 一帧里登记的全部字合起来才定得下节奏（满屏的字扫得密一些），所以分两步：摆放时登记、拿号牌，
/// 绘制时（整棵树都摆完了）凭号牌换开始时刻，下一帧按新时刻排版
pub trait LoadFeed {
    /// 窗口坐标里上下缘为 (top, bottom) 的一行此刻露出来了
    fn visible(&self, top: f32, bottom: f32) -> bool;
    /// 这一行此刻整个看不见（连渐隐的边上也没有它）：放完的行滚到这里就回到“没轮到”，滚回来时重新加载（见 RiseText::rewind_rows）
    fn gone(&self, _top: f32, _bottom: f32) -> bool {
        false
    }
    /// visible、gone 的回答可能变过几次：没变就不必再问。说不准时为 None
    fn moves(&self) -> Option<u64> {
        None
    }
    /// 滚动换向后递增，已排期但尚未播放的行要重新登记
    fn direction_revision(&self) -> u64 {
        0
    }
    /// 这一帧登记一行的 n 个字，行的上下缘为 span（窗口坐标）
    fn request(&self, n: usize, span: (f32, f32)) -> Ticket;
    /// 号牌上第一个字开始入场的时刻（at_time 的时间轴）与字间隔；不是这一帧的号牌为 None
    fn resolve(&self, ticket: Ticket) -> Option<(f64, f64)>;
}

/// LoadFeed::request 发的号牌：第几帧、该行的登记编号
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub frame: u64,
    pub at: usize,
}

pub struct RiseState {
    /// 状态创建时刻，与 RiseText 时间轴同源（秒）
    pub start: f64,
    pub schedule: Schedule,
    pub(super) direction: u64,
    pub text: Str,
    pub style: Rc<Style>,
    pub(super) style_key: Option<StyleKey>,
    pub key: Option<LayoutKey>,
    pub layout: Option<Rc<Layout>>,
    /// 最近一次被删除 / 替换掉的片段，供输入法预编辑“先清空再重写”时找回已出现过的字的入场时刻
    pub(super) recent: Option<Removed>,
    /// 上一次排版时文本是否处于输入法组字中
    pub(super) composing: bool,
    /// 删除时留下、正在倒放退场的字
    pub(super) exits: Vec<Exit>,
    /// 这次删除之前的排版与删除处：新排版出来后看折行有没有把删除处拉回上面的行（见 rebase_exits）
    pub(super) exit_before: Option<(Rc<Layout>, usize)>,
    /// 编辑后不变的后缀从哪里开始。光标移开后，后缀仍贴着刚输入的字。
    pub(super) insertion_end: Option<usize>,
    /// 最近一帧仍在等待开始（hold 中；按行放行的：一行都还没轮到）
    pub(super) waiting: bool,
    /// 页面缩放时同一段字换了折法：各字正从原来的地方滑过来（见 Glide）
    pub(super) glide: Option<Glide>,
    pub(super) reflow: Option<glide::Reflow>,
}

/// 回复里已经开始入场的字最远到哪（窗口坐标）：各片叶子绘制时汇总。对话框跟着它拉伸，而不是跟着已到达的全部文字：
/// 流式输出快时字在排队，按排版尺寸撑开的话框里会空出一大片，字才慢慢填进来
#[derive(Default)]
pub struct Reveal {
    pub(super) right: Cell<f32>,
    pub(super) bottom: Cell<f32>,
    /// 还有字没开始入场
    pub(super) pending: Cell<bool>,
    /// 正在升起的字此刻最低到哪：字从落点下方升上来，对话框要多留一点，不让字沉到框外
    pub(super) ink: Cell<f32>,
}

/// 字升起时对话框要照顾到的位移比例：起步时的字还很淡，不必整段都留出来
pub(super) const INK_ROOM: f32 = 0.35;
/// 对话框提前这么久（秒）为快要出发的字让位：框要追一小段时间，等字出发才动就晚了，行尾、新的一行都会从框外进来
pub(super) const BOX_LEAD: f64 = 0.12;

impl Reveal {
    pub fn reset(&self) {
        self.right.set(f32::NEG_INFINITY);
        self.bottom.set(f32::NEG_INFINITY);
        self.pending.set(false);
        self.ink.set(f32::NEG_INFINITY);
    }

    pub fn mark_pending(&self) {
        self.pending.set(true);
    }

    pub fn note_ink(&self, bottom: f32) {
        self.ink.set(self.ink.get().max(bottom));
    }

    pub fn note(&self, right: f32, bottom: f32) {
        self.right.set(self.right.get().max(right));
        self.bottom.set(self.bottom.get().max(bottom));
    }

    /// 上一帧有文字汇总进来（take_extent 之前问）：一片都还没画（刚展开的头一帧）与“字都开始入场了”都让 take_extent 为 None，靠它分开
    pub fn seen(&self) -> bool {
        self.pending.get() || self.bottom.get().is_finite()
    }

    /// 上一帧正在升起的字最低到哪；没有在升起的字时为 None。读过就清掉，理由同 take_extent
    pub fn take_ink(&self) -> Option<f32> {
        Some(self.ink.replace(f32::NEG_INFINITY)).filter(|v| v.is_finite())
    }

    /// 上一帧汇总的 (最右, 最下)；所有字都开始入场了为 None：框直接按排版尺寸。
    /// 读过就清掉：滚出视口的消息不再绘制、不再汇总，框不能一直等着
    pub fn take_extent(&self) -> Option<(f32, f32)> {
        self.pending.replace(false).then(|| (self.right.get(), self.bottom.get()))
    }

    pub(super) fn observe(&self, layout: &Layout, pre: &Arranged, bounds: Rect<Px>) {
        let (x0, y0) = (bounds.x, bounds.y);
        let full = x0 + layout.content_width();
        let t = pre.elapsed;
        if layout.settled_at(t) {
            if !layout.lines.is_empty() {
                self.note(full.as_f32(), (y0 + bounds.height).as_f32());
            }
            return;
        }
        // 前面的行都开始入场了：空行（代码里的空行）没有字，只能看前面。不然一段还没轮到的代码，
        // 框一下子就为它的空行让到了底下，视口跟过去，字还在后面老远的地方
        let mut reached = true;
        for info in &layout.info {
            let settled = if info.slots.is_empty() { reached } else { t >= info.t_end };
            if settled {
                self.note(full.as_f32(), (y0 + info.top + info.height).as_f32());
                continue;
            }
            let cfg = &pre.style.cfg;
            let rise = cfg.rise_em.max(0.0) * pre.font_size.as_f32() * INK_ROOM;
            for slot in &layout.slots[info.slots.clone()] {
                let bottom = (y0 + slot.row_top + pre.line_height).as_f32();
                // 本帧刚排上的字起始时刻恰为此刻，排好全部叶子后可能又被往后挪（RiseCache::even_out）：还不算开始
                if slot.t0 < t {
                    self.note((x0 + slot.x + slot.advance).as_f32(), bottom);
                    let p = ((t - slot.t0) as f32 / cfg.duration.max(FINISH_EPS)).min(1.0);
                    self.ink.set(self.ink.get().max(bottom + rise * (1.0 - pre.style.lut.eval(p))));
                } else {
                    reached = false;
                    self.pending.set(true);
                    if slot.t0 < t + BOX_LEAD {
                        self.note((x0 + slot.x + slot.advance).as_f32(), bottom);
                    }
                }
            }
        }
    }
}

/// 积压压缩时换段处停顿最长是入场时长的这一比例（压得越狠越接近它，见 segment_pause）。
/// 默认 0.8 秒的入场停 0.2 秒：前一段最后一个字的模糊退到两个多像素，下一段才出来
pub(super) const SEGMENT_PAUSE: f64 = 0.25;
/// 一处停顿最多是这几段按原速出完平均用时的这一比例：表格单元格这类只有几个字的段，停顿跟着短，字也不被挤成一团
pub(super) const SEGMENT_PAUSE_SHARE: f64 = 0.5;

/// 积压压缩时换段处的停顿（秒）。m 为待开始的字之间的间隔数（字数 − 1），span 为它们占的时长，gaps 为其间换段几次，
/// stagger、floor 为原速的错峰间隔与压缩下限，duration 为一个字入场的时长。
///
/// 积压的字均匀压缩之后，前一段最后几个字还模糊时下一段就紧接着出来，看起来像几段同时在出。停顿按压缩的程度给：
/// 字的间隔压到 step 时停 SEGMENT_PAUSE·duration·(1 − step/stagger)。不压缩时为 0，仍是原速那道连贯的逐字波浪；
/// 压得越狠，换段那一刻前一段还模糊着的字越多，停得越久。停顿从积压的时长里扣（step 跟着变小），
/// 与 step = (span − gaps·pause)/m 联立解出定值：排好的时刻表在之后的帧里随着字陆续开始重算，得到的还是同一个 step 与停顿，
/// 不会离换段越近停得越短。字的间隔不低于压缩下限，扣不出来就少停
pub(super) fn segment_pause(m: usize, span: f64, gaps: usize, stagger: f64, floor: f64, duration: f64) -> f64 {
    if gaps == 0 || m == 0 || stagger <= 0.0 || duration <= 0.0 {
        return 0.0;
    }
    let (m, g) = (m as f64, gaps as f64);
    let full = m * stagger;
    let most = (SEGMENT_PAUSE * duration).min(SEGMENT_PAUSE_SHARE * full / g);
    // pause = most·(1 − step/stagger) 代入 step 的式子；分母不小于 full·(1 − SEGMENT_PAUSE_SHARE)
    let pause = most * (full - span).max(0.0) / (full - most * g);
    pause.min(most).min(((span - floor * m) / g).max(0.0))
}
