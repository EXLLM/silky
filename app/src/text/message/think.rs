//! 思考块的卡片：各帧的样子、展开与收起的动画，以及它的状态。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use crate::motion::spring::{smooth_or_critical, Spring};
use crate::view::widgets::tween::Tween;
use silky_flat::rise::easing::Bezier;
use silky_flat::rise::Reveal;

/// 思考过程出现时淡入的时长与缓动
pub(super) const THINK_APPEAR_SEC: f32 = 0.25;
/// 收起（以及收到一半又原路展开）的时长与曲线：起步柔、收尾稳，没有回弹。标题行的箭头也按它转
pub(super) const FOLD_SEC: f32 = 0.4;
pub(super) const FOLD_EASE: Bezier = Bezier { x1: 0.4, y1: 0.0, x2: 0.2, y2: 1.0 };
/// 收到一半又展开：还露着这么多（展开程度）以上时原路展开回去，不从头重放
pub(super) const REOPEN_K: f32 = 0.35;
/// 还在思考时内容只露出最后这么高，新字把旧字往上推，回复不会被顶得老远（逻辑像素）
pub(super) const THINK_WINDOW: f32 = 168.0;
/// 思考过程内容的高度与位移追目标的弹簧：约 0.2s 到位（二阶的 ω；三阶时乘 SMOOTH_RATIO，停稳的时间一样）
pub(super) const THINK_OMEGA: f32 = 26.0;
/// 笔尖那点光亮起、熄灭的时长（只管底边淡入的强度）
pub(super) const THINK_LIVE_SEC: f32 = 0.45;

/// 思考过程这一帧的样子
#[derive(Clone, Copy)]
pub(crate) struct ThinkFrame {
    /// 展开程度（标题行箭头的角度）：1 为展开
    pub(crate) k: f32,
    /// 淡入进度
    pub(crate) appear: f32,
    /// 内容露出的高度
    pub(crate) body: f32,
    /// 内容相对露出区域顶边的位移
    pub(crate) offset: f32,
    /// 收起的程度：0 为展开着，1 为收好了。收起途中字由实到虚、淡出、往上收
    pub(crate) fold: f32,
    /// 展开后字正重新入场（与加载同一道波，见 load_front.rs）
    pub(crate) waving: bool,
    /// 字是按展开的那道波入场的：之后一直用那份入场配置，波停了也不换回加载的（换了的话放完的字会按新时长倒回去再虚一次）
    pub(crate) unfolded: bool,
    /// 要排版思考内容。收好了又不在写的时候不排：里面的字不在看不见的地方空放入场，展开时从头来
    pub(crate) rows: bool,
    /// 新字在底边淡入的强度：思考着为 1，写完熄灭
    pub(crate) live: f32,
    /// 标题行的状态换成“已思考”的时刻（动画时间）：那几个字由虚到实地换上
    pub(crate) label_at: f64,
    /// 思考了多久（秒）；从对话记录恢复的回复不知道
    pub(crate) secs: Option<f32>,
    /// 还有东西在动：本帧之后还要再画
    pub(crate) moving: bool,
}

/// 一条回复的思考过程的状态，不保存：流式输出时展开着，思考结束、字都出来后自动收起（除非思考途中手动展开过），
/// 从对话记录恢复的收着。点标题行展开或收起
pub(crate) struct ThinkCard {
    pub(super) st: RefCell<ThinkState>,
    /// 思考内容里已开始入场的字的范围（见 Reveal）
    pub(crate) reveal: Rc<Reveal>,
    /// 内容顶边（窗口坐标）与排版高度，摆放时回写
    pub(crate) content: Rc<Cell<(f32, f32)>>,
    /// 整段上一帧占的高度、此后累计让出的高度（见 note_height）
    pub(super) last_h: Cell<f32>,
    pub(super) shrunk: Cell<f32>,
    /// 标题行随打开对话的加载波入场的时刻（动画时间）：NaN 为还没轮到，流式输出的回复一开始就在
    pub(crate) head_at: Rc<Cell<f64>>,
}

pub(super) struct ThinkState {
    pub(super) open: Tween,
    pub(super) appear: Tween,
    pub(super) live: Tween,
    pub(super) height: Spring,
    pub(super) offset: Spring,
    /// 展开后字正按那道波重新入场：露出的高度跟着字走，不按 open 收放
    pub(super) wave: bool,
    /// 字最近一次是按展开的那道波入场的（见 ThinkFrame::unfolded）；字复位重播加载动画时清掉
    pub(super) unfolded: bool,
    /// 思考着、或思考内容的字还没出完
    pub(super) tailing: bool,
    /// 用户思考途中手动展开过：结束时不自动收起
    pub(super) pinned: bool,
    pub(super) was_thinking: bool,
    pub(super) label_at: f64,
    pub(super) started: Option<Instant>,
    pub(super) secs: Option<f32>,
    pub(super) last: f64,
}

impl ThinkCard {
    pub(super) fn new(expanded: bool) -> Self {
        // 三阶：想的时候一行行流出来，高度与位移每长一行就换一次目标，与回复框长高一样；二阶每换一次加速度跳一下，一顿一顿的。
        // 点开、收起走的是 open，不是这两个弹簧，三阶起步慢的那点手不会碰到（见 silky_flat::spring::smooth_or_critical）
        let (damping, w) = smooth_or_critical(THINK_OMEGA);
        let spring = || Spring::rest(0.0, w, damping, 0.25);
        Self {
            st: RefCell::new(ThinkState {
                open: Tween::rest(if expanded { 1.0 } else { 0.0 }, FOLD_EASE),
                appear: Tween::rest(if expanded { 0.0 } else { 1.0 }, FOLD_EASE),
                live: Tween::rest(0.0, FOLD_EASE),
                height: spring(),
                offset: spring(),
                wave: false,
                unfolded: false,
                tailing: false,
                pinned: false,
                was_thinking: false,
                label_at: f64::NEG_INFINITY,
                started: None,
                secs: None,
                last: f64::NEG_INFINITY,
            }),
            reveal: Rc::default(),
            content: Rc::default(),
            last_h: Cell::new(0.0),
            shrunk: Cell::new(0.0),
            head_at: Rc::new(Cell::new(if expanded { f64::NEG_INFINITY } else { f64::NAN })),
        }
    }

    /// 绘制时记下整段此刻占的高度。比上一帧矮了就累计起来，交给回复框退回去（见 BoxAnim::give_back）
    pub(crate) fn note_height(&self, h: f32) {
        let last = self.last_h.replace(h);
        if h < last {
            self.shrunk.set(self.shrunk.get() + last - h);
        }
    }

    pub(super) fn take_shrunk(&self) -> f32 {
        self.shrunk.replace(0.0)
    }

    /// 展开或收起。返回 true 时要把思考内容的字复位（RiseCache::rewind）：它们按展开的那道波从头入场
    pub(crate) fn toggle(&self, now: f64) -> bool {
        let mut s = self.st.borrow_mut();
        let k = s.open.value(now).clamp(0.0, 1.0);
        let opening = s.open.target() < 0.5;
        s.pinned = opening;
        if !opening && s.wave {
            // 字还在入场时收起：从此刻露出的高度收下去（收起时露出的是 height·k），不先跳到全高
            let body = s.height.value(now);
            s.height.snap(body / k.max(0.05));
            s.wave = false;
        }
        s.open.retarget(if opening { 1.0 } else { 0.0 }, now, FOLD_SEC, 0.0);
        let replay = opening && !s.tailing && k < REOPEN_K;
        if replay {
            s.wave = true;
            s.unfolded = true;
            s.height.snap(0.0);
            s.offset.snap(0.0);
        }
        replay
    }

    /// 每帧绘制时调用一次，pad 为内容底部的留白。读走上一帧汇总的字的范围，推进动画
    pub(crate) fn frame(&self, thinking: bool, pad: f32, now: f64) -> ThinkFrame {
        let mut s = self.st.borrow_mut();
        // 露出的高度跟着上一帧量出来的走：目标从上一帧的时刻起换
        let from = crate::motion::spring::since(s.last, now);
        if s.last == f64::NEG_INFINITY && s.appear.target() < 1.0 {
            s.appear.retarget(1.0, now, THINK_APPEAR_SEC, 0.0);
        }
        s.last = now;
        let seen = self.reveal.seen();
        let extent = self.reveal.take_extent();
        self.reveal.reset();
        let (top, full) = self.content.get();
        let shown = extent.map_or(full, |(_, bottom)| (bottom - top + pad).min(full).max(0.0));
        if s.was_thinking && !thinking {
            // 想完了：用时就停在这里（字可能还在排队出来），标题行直接换成“已思考 N 秒”
            s.label_at = now;
            s.secs = s.started.map(|t| t.elapsed().as_secs_f32());
        }
        s.was_thinking = thinking;
        if thinking {
            s.tailing = true;
            s.started.get_or_insert_with(Instant::now);
            if s.live.target() < 0.5 {
                s.live.retarget(1.0, now, THINK_LIVE_SEC, 0.0);
            }
        } else if s.tailing && extent.is_none() {
            if s.secs.is_none() {
                s.secs = s.started.map(|t| t.elapsed().as_secs_f32());
            }
            // 思考内容的字都开始入场了才停下：结束标记到的时候字可能还在排队
            s.tailing = false;
            s.live.retarget(0.0, now, THINK_LIVE_SEC, 0.0);
            if !s.pinned {
                s.open.retarget(0.0, now, FOLD_SEC, 0.0);
            }
        }
        let k = s.open.value(now).clamp(0.0, 1.0);
        // 收起途中高度不变（露出的是 height·k），不然内容先弹到全高再收
        if s.open.target() > 0.5 {
            if s.tailing {
                s.height.aim(shown.min(THINK_WINDOW), from);
                s.offset.aim((THINK_WINDOW - shown).min(0.0), from);
            } else if s.wave {
                // 露出的高度跟着已开始入场的字走，字都出发了就是全高。头一帧一片字都还没画过，先停在 0
                if seen {
                    s.height.aim(shown, from);
                }
                s.offset.aim(0.0, from);
                if seen && extent.is_none() && s.open.done(now) && s.height.settled(now) {
                    s.wave = false;
                }
            } else {
                s.height.aim(full, from);
                s.offset.aim(0.0, from);
            }
        }
        let secs = if thinking { s.started.map(|t| t.elapsed().as_secs_f32()) } else { s.secs };
        let moving = thinking
            || s.tailing
            || s.wave
            || !s.open.done(now)
            || !s.appear.done(now)
            || !s.live.done(now)
            || !s.height.settled(now)
            || !s.offset.settled(now);
        ThinkFrame {
            k,
            appear: s.appear.value(now).clamp(0.0, 1.0),
            body: if s.wave { s.height.value(now) } else { s.height.value(now) * k },
            offset: s.offset.value(now),
            fold: if s.wave { 0.0 } else { 1.0 - k },
            waving: s.wave,
            unfolded: s.unfolded,
            rows: s.tailing || s.open.target() > 0.5 || !s.open.done(now),
            live: s.live.value(now).clamp(0.0, 1.0),
            label_at: s.label_at,
            secs,
            moving,
        }
    }
}
