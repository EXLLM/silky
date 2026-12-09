//! 聊天文字的加载：行露出视口时登记，排版结束后按屏幕位置统一排期。
//! 打开对话及往下翻时自上而下，往上翻时自下而上；每行内部按文本顺序逐字入场。
//! 新露出的行接在已经排期的字后面。字多时压缩间隔，排队跨度最长为 VIEW_SEC。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::consts::{CHAT_BLEED, TOP_BAR_H};
use crate::view::widgets::scroll_reveal::reveals;
use silky_flat::rise::{CharRiseConfig, LoadFeed, Ticket};
use silky_flat::{Spot, Ui};

/// 波扫过满满一个视口高度的字的时长（秒）
const VIEW_SEC: f32 = 0.8;
/// 一道波至少这么久：只露出来一行时也是从左到右扫过去，不是一下子全出来。
/// 字少的按加载动画自己的逐字间隔走，用不满这么久（只压缩、不拉长）
const MIN_SWEEP: f32 = 0.22;
/// 还未取得正文排期时，用位置估计头像行的开始时间
const LEAD_SEC: f32 = 0.22;
/// 字比登记的那一帧晚这么久才开始：气泡、对话框这层底先出来（见 render 的 Surf），字不会抢在框前面露出来
pub(in crate::view) const SURFACE_LEAD: f64 = 0.12;

#[derive(Clone, Copy)]
struct Frame {
    now: f64,
    /// 走一像素的时长（秒）
    per_px: f32,
    /// 视口高（像素）
    vh: f32,
    /// 视口的上下缘（正文坐标），头像行的估计用
    view: (f32, f32),
    /// 消息区露出来的上下缘（窗口坐标），按行放行用
    clip: (f32, f32),
    /// 往上翻时从先露出来的下方行开始
    reverse: bool,
}

#[derive(Clone, Copy)]
struct Row {
    n: usize,
    top: f32,
    bottom: f32,
}

/// 由 ChatView 持有，同一视口内的消息共用
pub(crate) struct LoadFront {
    frame: Cell<Frame>,
    /// 第几帧：号牌只在发出的那一帧有效
    serial: Cell<u64>,
    /// 滚动的位置、露出来的范围变过几次（见 LoadFeed::moves）
    moves: Cell<u64>,
    direction_revision: Cell<u64>,
    rows: RefCell<Vec<Row>>,
    /// 按登记编号保存各行的开始时刻与字间隔
    beats: RefCell<Option<Vec<(f64, f64)>>>,
    /// 下一行最早出发的时刻、当前一批文字的字间隔
    cursor: Cell<(f64, f64)>,
    /// 这一帧新露出来的消息的上下缘（正文坐标），头像行的估计用
    seen: Cell<Option<(f32, f32)>>,
    /// 页面缩放途中（见 set_zooming）
    zooming: Cell<bool>,
}

impl Default for LoadFront {
    fn default() -> Self {
        let frame = Frame { now: 0.0, per_px: 0.0, vh: 0.0, view: (0.0, 0.0), clip: (0.0, 0.0), reverse: false };
        Self {
            frame: Cell::new(frame),
            serial: Cell::new(0),
            moves: Cell::new(0),
            direction_revision: Cell::new(0),
            rows: RefCell::default(),
            beats: RefCell::new(None),
            cursor: Cell::new((f64::NEG_INFINITY, 0.0)),
            seen: Cell::new(None),
            zooming: Cell::new(false),
        }
    }
}

impl LoadFront {
    /// 每帧开始时调用：offset、vh 为滚动位置与视口高（正文坐标），clip 为消息区露出来的上下缘（窗口坐标）
    pub(crate) fn begin(&self, now: f64, offset: f32, vh: f32, clip: (f32, f32), reverse: bool) {
        let per_px = if vh > 0.0 { VIEW_SEC / vh } else { 0.0 };
        let frame = Frame { now, per_px, vh, view: (offset, offset + vh), clip, reverse };
        let old = self.frame.replace(frame);
        if old.reverse != reverse {
            self.direction_revision.set(self.direction_revision.get().wrapping_add(1));
            self.cursor.set((f64::NEG_INFINITY, 0.0));
        }
        if (old.view, old.clip) != (frame.view, frame.clip) {
            self.moves.set(self.moves.get().wrapping_add(1));
        }
        self.serial.set(self.serial.get().wrapping_add(1));
        self.rows.borrow_mut().clear();
        self.beats.replace(None);
        self.seen.set(None);
    }

    /// 页面缩放途中：每帧都露出新的一条，排在前面几帧露出来的后面的话越排越晚，缩放完了还有大半屏空着；
    /// 重新分行又把一行拆成先后排的几截。缩放途中露出来的行当帧就开始，不接在队尾
    pub(crate) fn set_zooming(&self, on: bool) {
        self.zooming.set(on);
    }

    /// 位置在 at（从这一帧最靠上的那条量起，像素）的消息比最靠上的那条晚多久开始
    fn lead(&self, at: f32) -> f64 {
        let f = self.frame.get();
        if f.vh <= 0.0 {
            return 0.0;
        }
        f64::from((at.max(0.0) / f.vh).min(1.0) * LEAD_SEC)
    }

    /// 这一帧要开始加载的消息（上下缘，正文坐标），头像行的估计用。视口之外的部分看不见，不算
    pub(crate) fn note(&self, top: f32, bottom: f32) {
        let f = self.frame.get();
        let (lo, hi) = (top.max(f.view.0), bottom.min(f.view.1));
        if lo > hi {
            return;
        }
        let seen = self.seen.get().map_or((lo, hi), |s| (s.0.min(lo), s.1.max(hi)));
        self.seen.set(Some(seen));
    }

    /// 上缘在 top（正文坐标）的消息大概多久之后开始加载（头像行）：与它的正文取同样的领先量
    pub(crate) fn delay(&self, top: f32) -> f64 {
        let f = self.frame.get();
        let Some((lo, _)) = self.seen.get() else { return 0.0;
        };
        self.lead(top.max(f.view.0) - lo)
    }

    /// 用实际行位置排序。同一高度的行保持登记顺序（例如表格从左到右）
    fn schedule(&self) -> Vec<(f64, f64)> {
        let f = self.frame.get();
        let rows = self.rows.borrow();
        let mut order: Vec<_> = (0..rows.len()).collect();
        order.sort_by(|&a, &b| {
            let (a, b) = (rows[a].top, rows[b].top);
            if f.reverse {
                b.total_cmp(&a)
            } else {
                a.total_cmp(&b)
            }
        });
        let (lo, hi, n) = rows
            .iter().fold((f32::INFINITY, f32::NEG_INFINITY, 0usize), |(lo, hi, n), row| (lo.min(row.top), hi.max(row.bottom), n + row.n));
        let stagger = f64::from(CharRiseConfig::loading().stagger);
        let (queued, pace) = if self.zooming.get() { (f64::NEG_INFINITY, 0.0) } else { self.cursor.get() };
        let now = f.now + SURFACE_LEAD;
        let start = now.max(queued);
        let preferred = if queued > now {
            pace
        } else {
            let span = (hi - lo).max(0.0) * f.per_px;
            (f64::from(span.max(MIN_SWEEP)) / n as f64).min(stagger)
        };
        let horizon = now + f64::from(VIEW_SEC);
        let step = preferred.min((horizon - start).max(0.0) / n as f64);
        let mut beats = vec![(0.0, 0.0); rows.len()];
        let mut at = 0;
        for i in order {
            beats[i] = (start + step * at as f64, step);
            at += rows[i].n;
        }
        self.cursor.set(((start + step * n as f64).min(horizon), preferred));
        beats
    }
}

impl LoadFeed for LoadFront {
    fn moves(&self) -> Option<u64> {
        Some(self.moves.get())
    }

    fn direction_revision(&self) -> u64 {
        self.direction_revision.get()
    }

    fn request(&self, n: usize, (top, bottom): (f32, f32)) -> Ticket {
        let mut rows = self.rows.borrow_mut();
        let at = rows.len();
        rows.push(Row { n, top, bottom });
        Ticket { frame: self.serial.get(), at }
    }

    fn resolve(&self, ticket: Ticket) -> Option<(f64, f64)> {
        if ticket.frame != self.serial.get() || ticket.at >= self.rows.borrow().len() {
            return None;
        }
        self.beats.borrow_mut().get_or_insert_with(|| self.schedule()).get(ticket.at).copied()
    }

    fn visible(&self, top: f32, bottom: f32) -> bool {
        let (c0, c1) = self.frame.get().clip;
        bottom.min(c1) > top.max(c0)
    }

    /// 消息区连同顶栏底下、输入框底下渐隐的那两截都算上，整行都在外面才算看不见：渐隐处还隐约看得见的行不清掉
    fn gone(&self, top: f32, bottom: f32) -> bool {
        let f = self.frame.get();
        let (c0, c1) = f.clip;
        c1 > c0 && (bottom <= c0 - TOP_BAR_H || top >= c1 + CHAT_BLEED)
    }
}

/// 当前节点排进加载的波：露出来了就登记，当作 chars 个字，轮到的时刻写进 at（还没轮到是 NaN）。
/// h 为露出的判定只看顶上这么高
pub(in crate::view) fn cue<A: 'static>(ui: &mut Ui<A>, front: &Rc<LoadFront>, at: &Rc<Cell<f64>>, chars: usize, h: Option<f32>) {
    let ticket: Rc<Cell<Option<Ticket>>> = Rc::default();
    let (f, cell, t) = (front.clone(), at.clone(), ticket.clone());
    let ask = move |s: &Spot| {
        let top = f32::from(s.at.top());
        let bottom = h.map_or(f32::from(s.at.bottom()), |h| top + h);
        let (c0, c1) = f.frame.get().clip;
        if !cell.get().is_nan() || c1 <= c0 || !reveals(top - c0, bottom - top, c1 - c0) {
            return false;
        }
        t.set(Some(f.request(chars, (top, bottom))));
        true
    };
    let (f, cell) = (front.clone(), at.clone());
    ui.cue(ask, move || {
        let Some((t0, _)) = ticket.take().filter(|_| cell.get().is_nan()).and_then(|t| f.resolve(t)) else { return false;
        };
        cell.set(t0);
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIP: (f32, f32) = (40.0, 740.0);

    fn assert_near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} ≠ {b}");
    }

    #[test]
    fn rows_follow_screen_position_in_either_direction() {
        for reverse in [false, true] {
        let f = LoadFront::default();
            f.begin(1.0, 100.0, 700.0, CLIP, reverse);
            // Two multiline cells can be registered column by column, out of screen order.
            let top = f.request(30, (40.0, 64.0));
            let bottom = f.request(8, (98.0, 122.0));
            let middle = f.request(4, (64.0, 88.0));
            let same_y = f.request(6, (64.0, 88.0));
            let (first, last, first_n) = if reverse { (bottom, top, 8) } else { (top, bottom, 30) };
            // Resolving tickets in any order must produce the same schedule.
            let (last, _) = f.resolve(last).unwrap();
            let (first, step) = f.resolve(first).unwrap();
            assert_near(first, 1.0 + SURFACE_LEAD);
            assert_near(f.resolve(middle).unwrap().0, first + first_n as f64 * step);
            assert_near(f.resolve(same_y).unwrap().0, first + (first_n + 4) as f64 * step);
            assert_near(last, first + (first_n + 10) as f64 * step);
            assert!(step > 0.0);
        }
    }

    #[test]
    fn pace_follows_the_covered_height() {
        let f = LoadFront::default();
        f.begin(1.0, 0.0, 700.0, CLIP, false);
        let first = f.request(500, (40.0, 64.0));
        let last = f.request(500, (716.0, 740.0));
        let (start, step) = f.resolve(first).unwrap();
        assert_near(step * 1000.0, f64::from(VIEW_SEC));
        assert_near(f.resolve(last).unwrap().0, start + 500.0 * step);
        f.begin(5.0, 0.0, 700.0, CLIP, false);
        let t = f.request(40, (300.0, 324.0));
        let (_, step) = f.resolve(t).unwrap();
        assert_near(step * 40.0, f64::from(MIN_SWEEP));
        f.begin(9.0, 0.0, 700.0, CLIP, false);
        let t = f.request(5, (300.0, 324.0));
        let (_, step) = f.resolve(t).unwrap();
        assert_near(step, f64::from(CharRiseConfig::loading().stagger));
    }

    #[test]
    fn new_rows_queue_behind_the_previous_frame_with_bounded_delay() {
        let f = LoadFront::default();
        f.begin(1.0, 100.0, 700.0, CLIP, true);
        let (first, step) = f.resolve(f.request(10, (324.0, 348.0))).unwrap();
        f.begin(1.016, 90.0, 700.0, CLIP, true);
        let (second, next_step) = f.resolve(f.request(40, (300.0, 324.0))).unwrap();
        assert_near(second, first + 10.0 * step);
        assert_near(next_step, step);

        let mut end = second + 40.0 * next_step;
        for i in 2..200 {
            let now = 1.0 + 0.016 * f64::from(i);
            f.begin(now, 90.0 - i as f32, 700.0, CLIP, true);
            let (at, step) = f.resolve(f.request(40, (700.0, 724.0))).unwrap();
            assert_near(at, end.max(now + SURFACE_LEAD));
            end = at + 40.0 * step;
            assert!(end <= now + SURFACE_LEAD + f64::from(VIEW_SEC) + 1e-9);
        }
        f.begin(20.0, 0.0, 700.0, CLIP, false);
        assert_near(f.resolve(f.request(10, (300.0, 324.0))).unwrap().0, 20.0 + SURFACE_LEAD);
    }

    /// 页面缩放途中每帧露出来的行当帧开始，不接在前几帧露出来的后面
    #[test]
    fn rows_shown_while_zooming_start_at_once() {
        let f = LoadFront::default();
        f.set_zooming(true);
        f.begin(1.0, 0.0, 700.0, CLIP, false);
        f.resolve(f.request(200, (300.0, 324.0))).unwrap();
        f.begin(1.016, 0.0, 700.0, CLIP, false);
        assert_near(f.resolve(f.request(40, (324.0, 348.0))).unwrap().0, 1.016 + SURFACE_LEAD);
        f.set_zooming(false);
        f.begin(1.032, 0.0, 700.0, CLIP, false);
        assert!(f.resolve(f.request(40, (348.0, 372.0))).unwrap().0 > 1.032 + SURFACE_LEAD, "停下之后照常排在后面");
    }

    #[test]
    fn tickets_expire_and_rows_need_to_show() {
        let f = LoadFront::default();
        f.begin(1.0, 0.0, 700.0, CLIP, false);
        let t = f.request(3, (100.0, 124.0));
        f.begin(1.016, 0.0, 700.0, CLIP, false);
        assert!(f.resolve(t).is_none());
        assert!(f.visible(100.0, 124.0));
        assert!(f.visible(735.0, 759.0), "只露出 5px 也应加载");
        assert!(!f.visible(10.0, 34.0), "在顶栏底下");
        assert!(f.visible(720.0, 744.0));
    }

    #[test]
    fn reversing_starts_a_new_queue_instead_of_waiting_for_the_old_one() {
        let f = LoadFront::default();
        f.begin(1.0, 0.0, 700.0, CLIP, false);
        f.resolve(f.request(100, (40.0, 64.0))).unwrap();
        let direction = f.direction_revision();

        f.begin(1.016, 0.0, 700.0, CLIP, true);
        let top = f.request(20, (40.0, 64.0));
        let bottom = f.request(20, (64.0, 88.0));
        assert_ne!(direction, f.direction_revision());
        assert_near(f.resolve(bottom).unwrap().0, 1.016 + SURFACE_LEAD);
        assert!(f.resolve(top).unwrap().0 > 1.016 + SURFACE_LEAD);
    }

    #[test]
    fn heads_follow_the_position() {
        let f = LoadFront::default();
        f.begin(1.0, 100.0, 700.0, CLIP, false);
        f.note(300.0, 400.0);
        f.note(100.0, 200.0);
        assert_near(f.delay(100.0), 0.0);
        assert_near(f.delay(300.0), f64::from(200.0 / 700.0 * LEAD_SEC));
    }
}
