//! 页面缩放（无极）：Ctrl（macOS 上 ⌘）+ 滚轮、触控板与两根手指的捏合、Ctrl + = / − / 0 改倍数。
//! 整个窗口按它放大（Pane::set_zoom：并进设备像素比，界面在更窄的逻辑视口里重新排版，字按放大后的字号重新栅格化，是清楚的），
//! 消息列表对准缩放的中心（ChatView::zoom_focal）。倍数存在设置里（PageSettings::zoom），下次打开一样大。
//!
//! 滚轮、按键改的是目标，倍数在对数上按临界阻尼的弹簧走过去；捏合时倍数直接跟着手指，松手就停在那里。
//! 缩放途中字形取梯子上的档（GlyphZoom::Ladder，理由见 silky_flat 的 atlas.rs 开头）：目标已知时梯子以目标为准，
//! 走到终点那一帧画的就是静止时那张位图，不跳；捏合时以起手的倍数为准，手指停下 0.1 秒就换成此刻的倍数（停着时字是精确的）。
//! 档距看 ZoomMode：平衡 2^(1/4)（换档少，省电），激进 2^(1/24)（离此刻的字号不到 3%，换档时一屏的字分给几个线程栅格化）。
//! 精确不走梯子（GlyphZoom::Fine）：每帧按此刻的字号、此刻不取整的位置栅格化，缩放中的字与停在那个倍数上的一样；
//! 两帧之间接连超过帧预算的 MISS_RATIO 倍（来不及），这一次缩放剩下的部分退回激进，停下再回到精确
//!
//! 对齐到设备像素：缩放途中不对齐（Pane::snap 为 FREE，滚动 free），位置连续地跟着比例走（字本来就按小数位置重新取样着画）；
//! 落定那一帧整个对齐到终点的网格，停着时各条边都在整像素上。代价只有落定那一帧不到半像素的一挪（按截图量：途中离理想的轨迹
//! 不超过 0.23 像素，落定 0.44，停下后的边离整像素不到 0.05，见 root_test 的 page_zoom_snap_stats）。为什么不再往前做：
//! - 交接（HANDOFF、ZoomFrame::snap、silky_flat 的 Snap::handoff）：途中也对齐、落定不挪。引擎里量着最好，聊天列表里反而抖：
//!   见 HANDOFF。
//! - 按视口的坐标对齐（silky_flat 的 nodes() 里、滚动的偏移算完之后再取整，交接在列表里才站得住）：约 250 行，
//!   缩放途中每帧还要重摆滚动区域里的每个节点；换来的只是落定那一帧不到半像素，不值。
//! - 落定后 0.1 秒左右渐入对齐，不一帧挪过去：挪的本来就不到半像素、只一次，渐入那段边还是虚的，看不出好处。
//! 落定那一帧之所以只挪这么点，靠的是途中不攒零头：估高度按取整之前的宽度比（ChatView::update_layout_gen）、头像行停着时不补零头
//! （profile.rs 的 HeadPose::rem）、停着与落定后对准中心时画的滚动偏移对齐到设备像素（Scroll::drawn）。这几处任何一处回去，
//! 列表在途中或停下后就又跳、又发虚。
//! 没量过的：捏合、贴着底部缩放、会重新分行的长消息、离缩放中心远的消息（落定时上面各条凑整的零头攒起来，中心底下那条不动，
//! 远处的可能挪不止半像素）、不从 1 倍起的缩放。觉得哪里跳先把 page_zoom_snap_stats 扩到那种情形再看

use std::time::{Duration, Instant};

use silky_flat::*;

use crate::data::store::ZoomMode;

/// 倍数的范围
pub(in crate::view) const MIN: f32 = 0.5;
pub(in crate::view) const MAX: f32 = 3.0;
/// 滚轮一格、按一下 Ctrl + = 放大多少
const STEP: f32 = 1.1;
/// 触控板（按像素报的滚轮）每逻辑像素放大多少（对数）
const PER_PX: f32 = 0.004;
/// 弹簧的角频率（临界阻尼）：一格 10% 约 0.2 秒走完
const OMEGA: f32 = 26.0;
/// 手指停下这么久，梯子换到此刻的倍数（停着时字是精确的）
const STILL: Duration = Duration::from_millis(100);
/// 档距：平衡 2^(1/4)，激进 2^(1/24)
const STEPS_BALANCED: u8 = 4;
const STEPS_AGGRESSIVE: u8 = 24;
/// 精确档两帧之间超过帧预算的这么多倍算掉了帧，接连 MISSES 次就退回激进（只管这一次缩放）
const MISS_RATIO: f32 = 1.5;
const MISSES: u8 = 2;
/// 落定后再对准缩放中心这么久：随后几帧还在把上面的消息量出真高度，锚点换回视口上缘的话看着的那段会挪
const HOLD_FOCAL: Duration = Duration::from_millis(600);
/// 捏合时分行的宽度按这么大的档（ln 倍数，2^(1/8)）往窄里取：手指每放大一点就重新分一次行的话，消息一直一行行地跳
const WRAP_STEP: f32 = std::f32::consts::LN_2 / 8.0;
/// 缩放途中按 ZoomFrame::snap 对齐（交接：起点、终点两张网格按走了几成混着对齐；捏合没有终点，动起来的头一像素里放掉起步时的对齐，
/// 手指停下或松手后 SETTLE 里渐入此刻的）。关着时照旧：缩放途中不对齐，落定那一帧整个对齐（见开头）。
/// 关着，因为在聊天列表里按截图量过不如不交接：途中离理想的轨迹差 1.0–1.5 像素（不交接 0.23），慢的那几帧来回跳。
/// 交接是按内容的坐标对齐的，而列表里内容的位置并不平稳：交接时高度每帧都在挪，屏幕外的消息几帧才量到一条，
/// 量出的高度一跳一跳地补进来，再由滚动的平移抵掉；先取整再抵，零头一过半像素就翻一格。引擎里没有这层（silky_flat 的
/// check/zoom_snap.rs 量着不跳不抖），要在列表里站得住得按视口的坐标对齐（见开头，不做）。
/// 代码留着（关着时与没有它一样）：引擎里的 Snap 有自己的测试，哪天列表的高度不再一跳一跳（比如屏幕外的高度能当帧算出）可以再量
pub(in crate::view) const HANDOFF: bool = false;
/// 捏合停下（或松手）后对齐渐入用多久
const SETTLE: f32 = 0.1;
/// 捏合动起来时按离中心多远的点挪了多少放掉起步时的对齐（设备像素）
const REACH: f32 = 1000.0;

pub(in crate::view) struct PageZoom {
    /// ln 倍数：此刻、目标；此刻的速度（每秒）
    x: f32,
    goal: f32,
    v: f32,
    pinch: Option<Pinch>,
    /// 缩放的中心（窗口里的设备像素：不随倍数变）；按键缩放没有中心（对准视口上缘）
    focal: Option<Point<f32>>,
    last: Option<Instant>,
    /// 停下的时刻
    rested: Option<Instant>,
    /// 精确档接连掉帧的次数；到了 MISSES 这一次缩放退回激进（fallback），停下时都清掉
    misses: u8,
    fallback: bool,
    /// 这一次缩放走到过的最大倍数（ln，连同目标）：分行按它的宽度（见 ZoomFrame::wrap）。停着时就是此刻的
    peak: f32,
    /// 上一帧怎么对齐的（停着时对齐到那时的比例）：新的一段从它接着交接
    drawn: Snap,
    /// 有终点的这一段：起步时的比例、那时的对齐、终点（设备像素比）
    hand: Option<(f32, Snap, f32)>,
    /// 捏合（连同松手后渐入的那一会儿）的这一段
    pin: Option<Pin>,
}

/// 捏合的一段：起步（或停下）时的比例与对齐，停下的时刻（动着时为 None）
#[derive(Clone, Copy)]
struct Pin {
    s0: f32,
    from: Snap,
    still: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Pinch {
    /// 梯子以它为准（ln 倍数）：起手时的倍数，手指停过之后换成停下时的
    anchor: f32,
    moved: Instant,
}

/// 这一帧窗口该多大、字怎么取
pub(in crate::view) struct ZoomFrame {
    pub(in crate::view) zoom: f32,
    pub(in crate::view) glyphs: GlyphZoom,
    /// 消息列表对准的中心（窗口里的设备像素，见 ChatView::zoom_focal）
    pub(in crate::view) focal: Option<Point<f32>>,
    /// 还在动（或手指停着、等着换梯子）：要下一帧
    pub(in crate::view) moving: bool,
    /// 这一帧刚停下：倍数该存了
    pub(in crate::view) landed: bool,
    /// 缩放途中消息按多宽分行：此刻逻辑宽度的几成（不超过 1）。按这一次缩放里最窄的那个宽度（走到过的、要去的最大倍数）分，
    /// 放大时一开始就按终点分好、之后不再变，缩小时一路按起点的分、落定再分一次：途中不随每一帧的宽度一行行地跳，也不伸出窗口。
    /// 停着时为 None（按此刻的宽度）
    pub(in crate::view) wrap: Option<f32>,
    /// 怎么对齐到设备像素（见 Pane::set_snap）：停着时为 None（对齐到此刻的比例）
    pub(in crate::view) snap: Option<Snap>,
}

impl PageZoom {
    pub(in crate::view) fn new(zoom: f32) -> Self {
        let x = clamp(zoom.ln());
        Self { x, goal: x, v: 0.0, pinch: None, focal: None, last: None, rested: None, misses: 0, fallback: false, peak: x, drawn: Snap::grid(1.0), hand: None, pin: None }
    }

    /// Ctrl + 滚轮：往上滚放大，滚轮一格 STEP 倍，触控板按像素。device 为光标（窗口里的设备像素）
    pub(in crate::view) fn wheel(&mut self, delta: WheelDelta, device: Point<f32>) {
        let d = match delta {
            WheelDelta::Lines(l) => l.y * STEP.ln(),
            WheelDelta::Px(p) => f32::from(p.y) * PER_PX,
        };
        self.aim(self.goal + d, Some(device));
    }

    /// Ctrl + = / −（step 为 1、−1）、Ctrl + 0（step 为 0，回到原大）
    pub(in crate::view) fn key(&mut self, step: i32) {
        let goal = if step == 0 { 0.0 } else { self.goal + step as f32 * STEP.ln() };
        self.aim(goal, None);
    }

    /// 设置里的缩放比例：走到 zoom 倍（对准视口上缘）
    pub(in crate::view) fn set(&mut self, zoom: f32) {
        self.aim(zoom.ln(), None);
    }

    /// 要去的倍数（停着时就是此刻的）：设置里的滑块显示它，滚轮一格格改时跟着走
    pub(in crate::view) fn goal(&self) -> f32 {
        self.goal.exp()
    }

    fn aim(&mut self, goal: f32, focal: Option<Point<f32>>) {
        if self.pinch.is_some() {
            return;
        }
        self.goal = clamp(goal);
        self.focal = focal;
        self.rested = None;
    }

    /// 捏合：倍数直接跟着手指，中心是两指的中点（触控板为光标）
    pub(in crate::view) fn pinch(&mut self, scale: f32, phase: TouchPhase, device: Point<f32>, now: Instant) {
        match phase {
            TouchPhase::Started => {
                self.pinch = Some(Pinch { anchor: self.x, moved: now });
                (self.goal, self.v) = (self.x, 0.0);
            }
            TouchPhase::Moved => {
                if scale.is_finite() && scale > 0.0 {
                    self.x = clamp(self.x + scale.ln());
                }
                (self.goal, self.v) = (self.x, 0.0);
                let p = self.pinch.get_or_insert(Pinch { anchor: self.x, moved: now });
                p.moved = now;
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.pinch = None;
                (self.goal, self.v) = (self.x, 0.0);
            }
        }
        self.focal = Some(device);
        self.rested = None;
    }

    /// 走到 now。dpi 为平台的设备像素比（不含缩放）；mode 为此刻按哪一种走（ZoomMode::resolve 过的），
    /// budget 为一帧该花多久（不知道时不退回）
    pub(in crate::view) fn tick(&mut self, now: Instant, dpi: f32, mode: ZoomMode, budget: Option<Duration>) -> ZoomFrame {
        // 停着时没有帧，上一次走是很久以前：起步那一帧按一帧的工夫走，不然弹簧一下子走掉 1/15 秒，第一帧就跳一大截
        let frame = budget.map_or(1.0 / 60.0, |b| b.as_secs_f32());
        let gap = self.last.map_or(frame, |l| now.saturating_duration_since(l).as_secs_f32());
        let dt = gap.min(1.0 / 15.0);
        self.last = Some(now);
        let was = self.moving();
        let before = dpi * self.x.exp();
        if let (true, Some(b)) = (was && mode == ZoomMode::Exact && !self.fallback, budget) {
            self.misses = if gap > b.as_secs_f32() * MISS_RATIO { self.misses + 1 } else { 0 };
            self.fallback = self.misses >= MISSES;
        }
        if self.pinch.is_none() && self.x != self.goal {
            let (d, v) = crate::motion::spring::respond(self.x - self.goal, self.v, OMEGA, 1.0, dt);
            (self.x, self.v) = if d.abs() < 1e-4 && v.abs() < 1e-3 { (self.goal, 0.0) } else { (self.goal + d, v) };
        }
        let moving = self.moving();
        let landed = was && !moving;
        self.peak = if moving { self.peak.max(self.x).max(self.goal) } else { self.x };
        // 捏合没有终点：按档往窄里取，放大时每过一档才重新分一次行
        let peak = if self.pinch.is_some() { ((self.peak / WRAP_STEP).ceil() * WRAP_STEP).min(MAX.ln()).max(self.peak) } else { self.peak };
        let wrap = moving.then(|| (self.x - peak).exp().min(1.0));
        if !moving {
            (self.misses, self.fallback, self.last) = (0, false, None);
        }
        if landed {
            self.rested = Some(now);
        }
        let target = match self.pinch.as_mut() {
            Some(p) => {
                if now.saturating_duration_since(p.moved) >= STILL {
                    p.anchor = self.x;
                }
                Some(dpi * p.anchor.exp())
            }
            None if moving => Some(dpi * self.goal.exp()),
            None => None,
        };
        let glyphs = match (target, mode) {
            (None, _) => GlyphZoom::Exact,
            (Some(target), ZoomMode::Exact) if !self.fallback => GlyphZoom::Fine { target },
            (Some(target), ZoomMode::Balanced) => GlyphZoom::Ladder { target, steps: STEPS_BALANCED },
            (Some(target), _) => GlyphZoom::Ladder { target, steps: STEPS_AGGRESSIVE },
        };
        // 手指按着、停下还不到 STILL 时也要帧：到点换梯子
        let waiting = self.pinch.is_some_and(|p| p.anchor != self.x);
        let holding = self.rested.is_some_and(|t| now.saturating_duration_since(t) < HOLD_FOCAL);
        if !moving && !holding {
            self.focal = None;
        }
        let snap = if HANDOFF { self.snap(now, before, dpi, moving) } else { None };
        // 停下之后不为对准中心要帧：只是这段时间里有帧（量出上面消息的高度）时照样对准
        ZoomFrame { zoom: self.x.exp(), glyphs, focal: if moving || holding { self.focal } else { None }, moving: moving || waiting || self.pin.is_some(), landed, wrap, snap }
    }

    /// 这一帧怎么对齐（见 ZoomFrame::snap）：before 为上一帧的比例
    fn snap(&mut self, now: Instant, before: f32, dpi: f32, moving: bool) -> Option<Snap> {
        let s = dpi * self.x.exp();
        let smooth = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        // 松手后渐入途中又用滚轮缩放：从此刻画的接着交接
        if self.pinch.is_none() && moving {
            self.pin = None;
        }
        let snap = if self.pinch.is_some() || self.pin.is_some() {
            self.hand = None;
            let pin = self.pin.get_or_insert(Pin { s0: before, from: self.drawn, still: None });
            if (s - before).abs() > 1e-6 {
                // 停过又动起来：从停着时画的接着放
                if pin.still.is_some() {
                    *pin = Pin { s0: before, from: self.drawn, still: None };
                }
                let keep = smooth(1.0 - (s / pin.s0 - 1.0).abs() * REACH);
                Some(Snap::mix(&pin.from.terms().map(|(w, g)| (w * keep, g)).collect::<Vec<_>>()).ahead())
            } else {
                if pin.still.is_none() {
                    *pin = Pin { s0: s, from: self.drawn, still: Some(now) };
                }
                let w = smooth(pin.still.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32()) / SETTLE);
                if w >= 1.0 && self.pinch.is_none() {
                    self.pin = None;
                    None
                } else {
                    let mut terms: Vec<(f32, f32)> = pin.from.terms().map(|(x, g)| (x * (1.0 - w), g)).collect();
                    terms.push((w, s));
                    Some(Snap::mix(&terms))
                }
            }
        } else if moving {
            let t = dpi * self.goal.exp();
            let (s0, from, _) = *self.hand.get_or_insert((before, self.drawn, t));
            let (s0, from) = if self.hand.is_some_and(|h| h.2 != t) { (before, self.drawn) } else { (s0, from) };
            self.hand = Some((s0, from, t));
            Some(Snap::handoff(s0, from, s, t))
        } else {
            self.hand = None;
            None
        };
        self.drawn = snap.unwrap_or(Snap::grid(s));
        snap
    }

    fn moving(&self) -> bool {
        self.pinch.is_some() || self.x != self.goal
    }
}

fn clamp(x: f32) -> f32 {
    if x.is_finite() { x.clamp(MIN.ln(), MAX.ln()) } else { 0.0 }
}
