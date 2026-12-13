//! 对话抽屉的“上拉搜索”（页面自定义里的开关，见 PageSettings::history_pull_search）：搜索框平时收在“新建对话”里。
//!
//! - 按住“新建对话”：按钮微微陷下去，一道浅色从左往右铺开；半秒铺满时按钮弹起来——变大一圈、投影加深、
//!   字换成提示、左边冒出一个一下一下跳着的上箭头——从这时起它跟着光标（手指）上下走；
//! - 往上拖到抽屉顶上撞一下：按钮被轻轻压扁再弹回，带着撞上去的速度的一部分落回原位，
//!   略过一点再停稳。落回的途中搜索框从按钮正中间展开：先是窄窄的一截，边变宽边往下滑到按钮下面它自己的位置，
//!   下面的列表跟着让开，焦点同时交给它；
//! - 往下拉像拉弹弓：有阻力，越拉越拉不动，松手后往上弹，拉得越深弹得越高。拉过 SLING_REACH 才弹得到顶
//!   （字换成“松手展开搜索”），撞顶与往上拖到顶一样；不够的升到半路慢下来再落回去。不管够不够最后都落回原位；
//! - 没铺满就松手是点了一下（新建对话）；弹起来往上拖了没撞顶就松手，按钮落回原位；
//! - 搜索框空着时焦点离开它，搜索框沿原路缩回按钮里；关掉开关时搜索框一直在按钮下面（history_panel.rs 原来的写法），
//!   开着时打开开关，没在搜的搜索框当场缩回去。
//!
//! 弹簧按时间求值（见 silky_flat 的 spring.rs），每帧按这一帧的时刻取值；动着的时候逐帧重写抽屉的表

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use silky_flat::spring::{Damping, Spring};
use silky_flat::*;
use silky_flat::{block, row, DragPhase, Shadow, Skin, Type, Ui, VelocityTracker};

use super::history_panel::HistoryPanel;
use crate::data::store::PageSettings;
use crate::gpu::{paint_glass_fill, GlassLook};
use crate::i18n::tr;
use crate::util::smootherstep;
use crate::view::widgets::field::FIELD_H;
use crate::view::widgets::{
    ink::*,
    kit::{Kit, FILL},
};
use crate::view::settings::settings_panel::PANEL_PAD;
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::World;

/// 按钮的高、圆角（与 history_panel 的“新建对话”一样）
const BOX_H: f32 = 40.0;
const RADIUS: f32 = 8.0;
/// 抽屉标题区里条目之间的间距（history_panel 的 HEAD_COL）
const HEAD_GAP: f32 = 18.0;

/// 按住多久变成可以拖动；这之前挪开超过 SLOP 就不算长按
const HOLD: f64 = 0.5;
const SLOP: f32 = 8.0;
/// 按下后这么久浅色才开始铺：平常点一下看不到它闪
const CHARGE_LAG: f64 = 0.1;
/// 弹起、松手后那道浅色淡掉要多久
const CHARGE_FADE: f64 = 0.22;
/// 按下时陷下去多少（px，每边）；弹起时大出来多少（左右各 LIFT_PX，上下各一半）
const SINK_PX: f32 = 1.5;
const LIFT_PX: f32 = 3.0;
/// 弹起：欠阻尼，先鼓过头再收回来，一眼看得出“活了”
const LIFT_OMEGA: f32 = 18.0;
const LIFT_ZETA: f32 = 0.55;
const SINK_OMEGA: f32 = 30.0;
/// 往下拉最多走多远（橡皮筋），拉到这一段的多少才弹得到顶
const DOWN_REACH: f32 = 60.0;
const SLING_REACH: f32 = 0.6;
/// 往下拉过这么多（px）松手才算拉了弹弓，再少的只是落回原位
const SLING_MIN: f32 = 3.0;
/// 弹上去的那一段：欠阻尼但不怎么来回，升到最高处慢下来，落回原位时只略过一点点
const FLIGHT_OMEGA: f32 = 10.0;
const FLIGHT_ZETA: f32 = 0.7;
/// 撞顶的地方在标题上面多高（抽屉顶上的内边距里）
const CEIL_ABOVE: f32 = PANEL_PAD * 0.5;
/// 落回原位：欠阻尼，过一点再停
const RETURN_OMEGA: f32 = 12.0;
const RETURN_ZETA: f32 = 0.72;
/// 撞上去的速度有多少反弹回来；慢慢推上去的也至少弹这么快（px/s）
const BOUNCE: f32 = 0.22;
const BOUNCE_MIN: f32 = 180.0;
/// 撞上去的速度到这么快算撞满（px/s）；再慢也至少按 IMPACT_MIN 压扁
const IMPACT_FULL: f32 = 2200.0;
const IMPACT_MIN: f32 = 0.35;
/// 压扁：撞满时高度压掉多少、左右各鼓出多少（px），一来一回衰减的时间常数与周期
const SQUASH: f32 = 0.1;
const SQUASH_W: f32 = 4.0;
const SQUASH_TAU: f64 = 0.09;
const SQUASH_PERIOD: f64 = 0.28;
const SQUASH_SECS: f64 = 0.5;
/// 撞顶后多久搜索框开始展开；展开（略过一点）与缩回（不过冲）的弹簧
const OPEN_DELAY: f64 = 0.12;
const OPEN_OMEGA: f32 = 11.5;
const OPEN_ZETA: f32 = 0.78;
const CLOSE_OMEGA: f32 = 17.0;
/// 搜索框刚冒出来时左右各缩进宽度的多少
const FIELD_INSET: f32 = 0.34;
/// 弹起后上箭头上下跳的幅度（px）与周期
const BOB: f32 = 2.0;
const BOB_PERIOD: f64 = 0.9;
/// 按钮盖到标题上时标题最多淡掉多少
const TITLE_DIM: f32 = 0.85;
/// 玻璃的按钮弹起时自己的投影加深多少（倍数）：不另垫 LIFTED，那层投影会被玻璃折射、模糊进按钮里，
/// 四角发黑，下面的对话行也跟着压暗一大片
const LIFT_GLASS_SHADOW: f32 = 0.8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    /// 按着，还没满半秒
    Holding,
    /// 弹起了，跟着光标走
    Armed,
    /// 撞过顶，在落回原位；松手前不再跟手
    Hit,
}

/// 写表时记下的位置（窗口坐标）：按钮静止时的上缘与宽、标题区的上缘
#[derive(Clone, Copy, Default)]
pub(super) struct Geo {
    home: f32,
    width: f32,
    head: f32,
}

impl Geo {
    /// 按钮能往上走多远
    fn travel(&self) -> f32 {
        let t = self.home - (self.head - CEIL_ABOVE);
        if t > 1.0 { t } else { 60.0 }
    }
}

pub(crate) struct Pull {
    phase: Phase,
    /// 按下的时刻（秒）、按下时光标的 y；弹起时换成那一刻光标的 y，不跳一下
    press_t: f64,
    press_y: f32,
    last_y: f32,
    /// 弹起的时刻
    armed_t: f64,
    /// 撞顶的时刻与力度（0..1）
    hit_t: f64,
    impact: f32,
    /// 那道浅色从这一刻起、从这个进度淡掉（弹起、没满就松手）
    charge_fade: Option<(f64, f32)>,
    /// 竖直位移（负为往上）、弹起的程度（0..1，会鼓过头）、陷下去的程度（0..1）
    dy: Spring,
    lift: Spring,
    sink: Spring,
    /// 搜索框展开的程度（0..1，会略过）与要不要开着
    open: Spring,
    opened: bool,
    /// 搜索框排好了在这一刻开始展开（撞顶后等一下）：弹簧不能往后约，到了这一刻再从那一刻起展开
    open_due: Option<f64>,
    /// 弹弓弹上去会撞顶：撞上的时刻（step 到了这一刻按那时的速度撞）
    sling: Option<f64>,
    /// 光标竖直方向的速度：撞得多重
    track: VelocityTracker,
    /// 这次按压弹起过：松手时不算点了一下
    moved: bool,
    pub(super) geo: Rc<Cell<Geo>>,
    /// 上一帧开关开着
    on: bool,
    /// 动画时间：只往前走
    at: f64,
}

fn secs(t: Instant) -> f64 {
    silky_flat::ease::secs(t)
}

/// 弹弓：从往下拉了 x 的地方松手，要多快（px/s，负为往上）才正好升到离原位 peak 高的地方（弹上去那根弹簧的最低处）
fn launch_for(x: f32, peak: f32) -> f32 {
    let lowest = |v: f32| (0..=1500).map(|i| silky_flat::spring::respond(x, v, FLIGHT_OMEGA, FLIGHT_ZETA, i as f32 * 0.001).0).fold(x, f32::min);
    let (mut fast, mut slow) = (-20_000.0_f32, 0.0_f32);
    for _ in 0..32 {
        let m = 0.5 * (fast + slow);
        if lowest(m) < -peak { fast = m } else { slow = m }
    }
    0.5 * (fast + slow)
}

impl Pull {
    pub(crate) fn new() -> Self {
        Self {
            phase: Phase::Idle,
            press_t: f64::NEG_INFINITY,
            press_y: 0.0,
            last_y: 0.0,
            armed_t: f64::NEG_INFINITY,
            hit_t: f64::NEG_INFINITY,
            impact: 0.0,
            charge_fade: None,
            dy: Spring::rest(0.0, RETURN_OMEGA, Damping::Fixed(RETURN_ZETA), 0.05),
            lift: Spring::rest(0.0, LIFT_OMEGA, Damping::Fixed(LIFT_ZETA), 0.002),
            sink: Spring::rest(0.0, SINK_OMEGA, Damping::Critical, 0.002),
            open: Spring::rest(0.0, OPEN_OMEGA, Damping::Fixed(OPEN_ZETA), 0.001),
            opened: false,
            open_due: None,
            sling: None,
            track: VelocityTracker::new(),
            moved: false,
            geo: Rc::new(Cell::new(Geo::default())),
            on: false,
            at: f64::NEG_INFINITY,
        }
    }

    /// 打开抽屉：按钮落在原位，搜索框在搜着的时候开着、否则收着，都不动画（开关早就开着的，也不当成刚打开）
    pub(crate) fn reset(&mut self, searching: bool) {
        let geo = self.geo.clone();
        *self = Self { geo, on: look_on(), ..Self::new() };
        self.opened = searching;
        self.open.snap(if searching { 1.0 } else { 0.0 });
    }

    /// 搜索框沿原路缩回按钮里
    pub(crate) fn close_search(&mut self, t: f64) {
        if self.opened {
            self.opened = false;
            self.open_due = None;
            self.open.tune(CLOSE_OMEGA, Damping::Critical, t);
            self.open.aim(0.0, t);
        }
    }

    fn charge(&self, now: f64) -> f32 {
        let k = ((now - self.press_t - CHARGE_LAG) / (HOLD - CHARGE_LAG)).clamp(0.0, 1.0) as f32;
        // 两头缓、中间快：一开始看得出在铺，铺满的那一下与弹起接上
        0.5 - 0.5 * (k * std::f32::consts::PI).cos()
    }

    // —— 按下、拖动、松开（引擎的拖动驱动，见 HistoryPanel::pull_drag） ——

    pub(crate) fn press(&mut self, y: f32, at: Instant) {
        let t = secs(at);
        self.phase = Phase::Holding;
        (self.press_t, self.press_y, self.last_y) = (t, y, y);
        self.moved = false;
        self.charge_fade = None;
        self.track.reset();
        self.track.add(at, y);
        self.sink.aim(1.0, t);
    }

    /// 拖到 y。撞了顶返回 true（焦点交给搜索框）
    pub(crate) fn drag_to(&mut self, y: f32, at: Instant) -> bool {
        let t = secs(at);
        self.track.add(at, y);
        self.last_y = y;
        match self.phase {
            Phase::Holding if (y - self.press_y).abs() > SLOP => {
                self.phase = Phase::Idle;
                self.let_go(t);
                false
            }
            Phase::Armed => {
                let travel = self.geo.get().travel();
                let raw = y - self.press_y;
                if raw <= -travel {
                    let v = self.track.velocity().abs();
                    self.hit(t, travel, v);
                    return true;
                }
                let at = if raw >= 0.0 { DOWN_REACH * (1.0 - (-raw / (DOWN_REACH * 1.5)).exp()) } else { raw };
                self.dy.snap(at);
                false
            }
            _ => false,
        }
    }

    /// 松手。往下拉着松手的弹上去；会撞到顶的返回 true（焦点交给搜索框）
    pub(crate) fn release(&mut self, at: Instant) -> bool {
        let t = secs(at);
        let mut reach = false;
        match self.phase {
            Phase::Holding => self.let_go(t),
            Phase::Armed => {
                let x = self.dy.value(t);
                if x > SLING_MIN {
                    reach = self.sling(x, t);
                } else {
                    // 往上拖了没撞顶：带着松手时的速度落回原位
                    let v = self.track.velocity();
                    self.dy = Spring::rest(x, RETURN_OMEGA, Damping::Fixed(RETURN_ZETA), 0.05);
                    self.dy.aim(0.0, t);
                    self.dy.launch(x, v, 0.0, t);
                }
                self.lift.aim(0.0, t);
            }
            Phase::Hit | Phase::Idle => {}
        }
        self.phase = Phase::Idle;
        reach
    }

    /// 从往下拉了 x 的地方弹上去：拉得越深升得越高（最高处离原位 travel·x/(DOWN_REACH·SLING_REACH)），
    /// 用同一根弹簧升上去、慢下来、落回原位。最高处够得着顶的，算好撞上的时刻，搜索框跟着预先排好。返回会不会撞顶
    fn sling(&mut self, x: f32, t: f64) -> bool {
        let travel = self.geo.get().travel();
        let peak = travel * (x / DOWN_REACH) / SLING_REACH;
        let v = launch_for(x, peak);
        self.dy = Spring::rest(x, FLIGHT_OMEGA, Damping::Fixed(FLIGHT_ZETA), 0.05);
        self.dy.aim(0.0, t);
        self.dy.launch(x, v, 0.0, t);
        if peak < travel {
            return false;
        }
        // 第一次升到顶的时刻（毫秒一格往后找，再在那一格里二分）
        let (mut a, mut b) = (t, t);
        while self.dy.value(b) > -travel && b < t + 2.0 {
            a = b;
            b += 0.001;
        }
        for _ in 0..20 {
            let m = 0.5 * (a + b);
            if self.dy.value(m) > -travel { a = m } else { b = m }
        }
        self.sling = Some(b);
        if !self.opened {
            self.opened = true;
            self.open.tune(OPEN_OMEGA, Damping::Fixed(OPEN_ZETA), b);
            self.open_due = Some(b + OPEN_DELAY);
        }
        true
    }

    /// 点了一下：这次按压弹起过的不算
    pub(crate) fn take_click(&mut self) -> bool {
        !std::mem::take(&mut self.moved)
    }

    /// 没满半秒就松手、挪开了：陷下去的弹回来，浅色从此刻的进度淡掉
    fn let_go(&mut self, t: f64) {
        self.sink.aim(0.0, t);
        let k = self.charge(t);
        if k > 0.0 {
            self.charge_fade = Some((t, k));
        }
    }

    fn arm(&mut self, t: f64) {
        self.phase = Phase::Armed;
        self.armed_t = t;
        self.moved = true;
        self.press_y = self.last_y;
        self.charge_fade = Some((t, 1.0));
        self.sink.aim(0.0, t);
        self.lift.aim(1.0, t);
    }

    /// 以 v（px/s）撞上顶
    fn hit(&mut self, t: f64, travel: f32, v: f32) {
        self.phase = Phase::Hit;
        self.hit_t = t;
        self.sling = None;
        self.impact = (v / IMPACT_FULL).clamp(IMPACT_MIN, 1.0);
        // 停在顶上，带着反弹的速度往回落，目标是原位
        self.dy = Spring::rest(-travel, RETURN_OMEGA, Damping::Fixed(RETURN_ZETA), 0.05);
        self.dy.aim(0.0, t);
        self.dy.launch(-travel, (v * BOUNCE).max(BOUNCE_MIN), 0.0, t);
        self.lift.aim(0.0, t);
        if !self.opened {
            self.opened = true;
            self.open.tune(OPEN_OMEGA, Damping::Fixed(OPEN_ZETA), t);
            self.open_due = Some(t + OPEN_DELAY);
        }
    }

    // —— 每帧 ——

    /// 推进到 now：按满半秒就弹起；开关刚打开、没在搜的搜索框缩回去。返回还在动（要下一帧）
    pub(super) fn step(&mut self, now: f64, on: bool, searching: bool) -> bool {
        self.at = self.at.max(now);
        let now = self.at;
        if !on {
            self.on = false;
            return false;
        }
        if !self.on {
            self.on = true;
            self.opened = true;
            self.open.snap(1.0);
            if !searching {
                self.close_search(now);
            }
        }
        if self.phase == Phase::Holding && now - self.press_t >= HOLD {
            self.arm(self.press_t + HOLD);
        }
        if let Some(t) = self.sling.filter(|t| now >= *t) {
            // 弹弓弹到了顶：按那一刻的速度撞，之后与往上拖到顶一样落回去（手早就松了）
            let v = self.dy.velocity(t).abs();
            self.hit(t, self.geo.get().travel(), v);
            self.phase = Phase::Idle;
        }
        if let Some(t) = self.open_due.filter(|t| now >= *t) {
            self.open_due = None;
            self.open.aim(1.0, t);
        }
        let fading = self.charge_fade.is_some_and(|(t, _)| now < t + CHARGE_FADE);
        matches!(self.phase, Phase::Holding | Phase::Armed)
            || self.sling.is_some()
            || self.open_due.is_some()
            || fading
            || now < self.hit_t + SQUASH_SECS
            || [&self.dy, &self.lift, &self.sink, &self.open].iter().any(|s| !s.settled(now))
    }

    /// 此刻搜索框展开的程度：排好了还没 step 到的，照那一刻起展开算
    fn open_at(&self, now: f64) -> f32 {
        match self.open_due.filter(|t| now >= *t) {
            Some(t) => {
                let mut s = self.open;
                s.aim(1.0, t);
                s.value(now)
            }
            None => self.open.value(now),
        }
    }

    /// 撞顶后的压扁：正为压扁（变矮变宽），负为拉长
    fn squash(&self, now: f64) -> f32 {
        let t = now - self.hit_t;
        if !(0.0..SQUASH_SECS).contains(&t) {
            return 0.0;
        }
        self.impact * ((-t / SQUASH_TAU).exp() * (t / SQUASH_PERIOD * std::f64::consts::TAU).cos()) as f32
    }

    /// 此刻的样子
    pub(super) fn pose(&self, now: f64) -> Pose {
        let now = self.at.max(now);
        let travel = self.geo.get().travel();
        let dy = self.dy.value(now).max(-travel);
        let lift = self.lift.value(now);
        let sink = self.sink.value(now).max(0.0);
        let sq = self.squash(now);
        let gx = LIFT_PX * lift - SINK_PX * sink + SQUASH_W * sq;
        let gy = LIFT_PX * 0.5 * lift - SINK_PX * sink;
        let hy = BOX_H * SQUASH * sq;
        let charge = match (self.phase, self.charge_fade) {
            (Phase::Holding, _) => Some((self.charge(now), 1.0)),
            (_, Some((t, k))) if now < t + CHARGE_FADE => Some((k, 1.0 - ((now - t) / CHARGE_FADE) as f32)),
            _ => None,
        };
        let armed = self.phase == Phase::Armed;
        // 往下拉够了深度：松手就弹得到顶
        let loaded = armed && dy >= DOWN_REACH * SLING_REACH;
        Pose {
            pin: [-gy + 0.15 * hy, -gx, -gy + 0.85 * hy, -gx],
            dy,
            lift: lift.clamp(0.0, 1.0),
            charge: charge.filter(|c| c.0 > 0.0 && c.1 > 0.0),
            armed,
            loaded,
            bob: if armed { -BOB * ((now - self.armed_t) / BOB_PERIOD * std::f64::consts::TAU).sin().abs() as f32 } else { 0.0 },
            title: 1.0 - TITLE_DIM * (-dy / travel).clamp(0.0, 1.0),
            open: self.open_at(now),
            opened: self.opened,
        }
    }
}

impl Pose {
    /// 按钮往下拉出原位多少（往上走时为 0）：列表让位开着时下面的东西跟着让开这么多
    pub(super) fn below(&self) -> f32 {
        self.dy.max(0.0)
    }
}

/// 这一帧按钮与搜索框的样子
#[derive(Clone, Copy)]
pub(super) struct Pose {
    /// 按钮相对它的位置伸缩多少：上、右、下、左（负为伸出去）
    pin: [f32; 4],
    /// 竖直位移（负为往上）
    dy: f32,
    /// 浮起的投影浓度
    lift: f32,
    /// 那道浅色铺到哪（占宽度的比例）、多不透明
    charge: Option<(f32, f32)>,
    /// 弹起了：字换成提示，冒出上箭头
    armed: bool,
    /// 往下拉够了深度：字换成“松手展开搜索”
    loaded: bool,
    bob: f32,
    /// 标题的不透明度：按钮盖上去时淡掉
    pub(super) title: f32,
    /// 搜索框展开的程度
    pub(super) open: f32,
    /// 搜索框要开着：还没开始展开（撞顶后等那一下）时也写上，焦点先落在它上面
    pub(super) opened: bool,
}

impl HistoryPanel {
    /// “新建对话”上的按下、拖动、松开
    fn pull_drag(w: &mut World, fx: &mut Fx<World>, phase: DragPhase) {
        let (y, at) = (f32::from(fx.pane().pointer().y), silky_flat::input_time());
        let pull = w.history.pull.get_mut();
        match phase {
            DragPhase::Start => pull.press(y, at),
            DragPhase::Move => {
                if pull.drag_to(y, at) {
                    // 撞了顶：焦点交给搜索框（处理拖动时抽屉的表正借着，放到之后）
                    fx.later(|w, fx| {
                        let (flat, id) = (w.history.flat.clone(), w.history.search.id());
                        flat.focus_edit(id, w, fx);
                    });
                }
            }
            DragPhase::End => {
                if pull.release(at) {
                    // 弹弓会弹到顶：焦点先交给搜索框（它跟着撞顶排好了展开）
                    fx.later(|w, fx| {
                        let (flat, id) = (w.history.flat.clone(), w.history.search.id());
                        flat.focus_edit(id, w, fx);
                    });
                }
            }
        }
    }

    /// 上拉搜索开着时，空着的搜索框失去焦点：缩回按钮里
    pub(super) fn search_blurred(w: &mut World, _: &mut Fx<World>) {
        if look_on() && w.history.search.text.is_empty() {
            w.history.pull.get_mut().close_search(secs(silky_flat::now()));
        }
    }
}

fn look_on() -> bool {
    crate::theme::look().history_pull_search
}

/// 在标题区那一层上调用：记下它的上缘，按钮撞顶的地方由它定
pub(super) fn spot_head(geo: &Rc<Cell<Geo>>, ui: &mut Ui<World>) {
    let g = geo.clone();
    ui.spot(move |s| {
        g.set(Geo { head: f32::from(s.rest.y), ..g.get() });
        false
    });
}

/// 上拉搜索开着时的“新建对话”：按钮占着原来的位置，自己按 pose 伸缩、上下走
pub(super) fn new_chat(geo: &Rc<Cell<Geo>>, p: &Pose, glass: Option<GlassLook>, page: &PageSettings, ui: &mut Ui<World>) {
    ui.node(&SLOT, 0, |ui| {
        let g = geo.clone();
        ui.spot(move |s| {
            g.set(Geo { home: f32::from(s.rest.y), width: f32::from(s.rest.width), ..g.get() });
            false
        });
        let [t, r, b, l] = p.pin;
        let shade = smootherstep(p.lift);
        if shade > 0.0 && glass.is_none() {
            let shadow = ui.styled(LIFTED.pin(t, r, b, l));
            ui.node(shadow, 1, |ui| {
                ui.shift(0.0, p.dy);
                ui.opacity(shade);
            });
        }
        let skin = ui.styled(BOX[if glass.is_some() { 0 } else { 1 + usize::from(page.bright_bar) }].pin(t, r, b, l));
        ui.node(skin, 2, |ui| {
            ui.shift(0.0, p.dy);
            ui.holds();
            ui.on_drag(|w, fx, d| HistoryPanel::pull_drag(w, fx, d.phase));
            ui.on_press(|w, fx| {
                if w.history.pull.get_mut().take_click() {
                    fx.later(|w, fx| w.new_chat(fx));
                }
            });
            if let Some(g) = glass {
                let g = g.shadow(1.0 + LIFT_GLASS_SHADOW * shade);
                ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, RADIUS));
            }
            if let Some((part, alpha)) = p.charge {
                let c = ui.styled(CHARGE.w_part(part));
                ui.node(c, 1, |ui| ui.opacity(alpha));
            }
            let blue = page.bright_bar && page.blue_ink;
            if p.armed && icon_shown(Icon::ChevronRight) {
                ui.node(&HINT, 3, |ui| {
                    ui.shift(0.0, p.bob);
                    ui.icon_turned(&ICON, Icon::ChevronRight as u32, if blue { ACCENT } else { TEXT }, 0.75);
                });
            }
            let label = match (p.armed, p.loaded) {
                (true, true) => tr("松手展开搜索"),
                (true, false) => tr("向上拖到顶，展开搜索"),
                _ => tr("新建对话"),
            };
            ui.swap(&LABEL, &TEXT_TYPE[usize::from(blue)], label, false);
        });
    });
}

/// 上拉搜索开着时的搜索框：从按钮正中间冒出来，边变宽边滑到按钮下面。它那一条（标题区的第 3 个条目）的高度跟着展开，
/// 往上挪回一份标题区的间距，下面的列表跟着让开（没展开时整条不写，不占地方）。room：列表让位开着时按钮往下拉出的距离，展开了的搜索框跟着让开
pub(super) fn search(h: &HistoryPanel, geo: &Rc<Cell<Geo>>, p: &Pose, room: f32, kit: &Kit, ui: &mut Ui<World>) {
    let e = p.open;
    let k = e.clamp(0.0, 1.0);
    let slot = ui.styled(super::history_panel::SLIDE_IN.margin_t(-HEAD_GAP * (1.0 - k)).h(FIELD_H * e.max(0.0)));
    h.item_in(ui, 2, slot, |ui| {
        let inset = (1.0 - e).max(0.0) * FIELD_INSET * geo.get().width;
        let wrap = ui.styled(WRAP.pad_xy(inset, 0.0));
        ui.node(wrap, 0, |ui| {
            // 搜索框的上缘（从按钮下缘量起）：e = 0 时与按钮居中（跟着按钮此刻的位移），e = 1 时在按钮下面隔一份间距；
            // 槽位的上缘此刻在 HEAD_GAP·k，差多少挪多少
            let center = -(BOX_H + FIELD_H) * 0.5 + p.dy;
            // 没展开时已经跟着按钮走（center 里有 dy），展开了的部分按 room 让开
            ui.shift(0.0, (1.0 - e) * center + HEAD_GAP * (e - k) + k * room);
            ui.opacity(smootherstep((e / 0.45).clamp(0.0, 1.0)));
            ui.node(&FILL, 0, |ui| {
                kit.field(
                    ui,
                    0,
                    &h.search,
                    tr("搜索标题和内容"),
                    |w: &mut World| Some(&mut w.history.search),
                    |ui| {
                        ui.on_change(HistoryPanel::searched);
                        ui.on_blur(HistoryPanel::search_blurred);
                    },
                );
            });
        });
    });
}

static COVER: Skin = silky_flat::cover();
static SLOT: Skin = block().h(BOX_H);
static BOX: [Skin; 3] = {
    const B: Skin = row().round(RADIUS).center().middle().gap(8.0).pointer();
    [B, B.fill(NEW_CHAT), B.fill(NEW_CHAT).shadows(&[Shadow { ink: BAR_SHADOW, dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false }])]
};
/// 弹起时垫在实色按钮底下的投影（玻璃的加深自己的，见 LIFT_GLASS_SHADOW）
static LIFTED: Skin = block().round(RADIUS).shadows(&[Shadow { ink: CARD_FAR, dx: 0.0, dy: 10.0, blur: 18.0, spread: 0.0, outer: true }, Shadow { ink: BAR_SHADOW, dx: 0.0, dy: 3.0, blur: 6.0, spread: 0.0, outer: true }]);
const CHARGE: Skin = block().abs(0.0, 0.0).h_full().round(RADIUS).fill(PRESSED);
static HINT: Skin = block().fixed().appear().exit(0.2);
static ICON: Skin = block().size(14.0, 14.0).fixed();
static LABEL: Skin = block();
static TEXT_TYPE: [Type; 2] = [silky_flat::ty(13.5, TEXT).medium(), silky_flat::ty(13.5, ACCENT).medium()];
const WRAP: Skin = row().center();

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn ready() -> (Pull, Instant) {
        // 开关早就开着（不走刚打开时缩回搜索框的那一下）
        let p = Pull { on: true, ..Pull::new() };
        p.geo.set(Geo { home: 200.0, width: 280.0, head: 100.0 });
        (p, Instant::now())
    }

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    /// 点一下：不弹起，松手算点了
    #[test]
    fn short_press_is_a_click() {
        let (mut p, t0) = ready();
        p.press(220.0, t0);
        assert!(p.step(secs(ms(t0, 100)), true, false));
        p.release(ms(t0, 120));
        assert!(p.take_click());
        assert_eq!(p.phase, Phase::Idle);
    }

    /// 按满半秒弹起：之后松手不算点了，按钮落回原位
    #[test]
    fn holding_half_a_second_arms() {
        let (mut p, t0) = ready();
        p.press(220.0, t0);
        p.step(secs(ms(t0, 499)), true, false);
        assert_eq!(p.phase, Phase::Holding);
        p.step(secs(ms(t0, 501)), true, false);
        assert_eq!(p.phase, Phase::Armed);
        assert!(p.pose(secs(ms(t0, 501))).armed);
        p.drag_to(190.0, ms(t0, 600));
        assert!((p.pose(secs(ms(t0, 600))).dy + 30.0).abs() < 1e-3, "跟着光标走");
        p.release(ms(t0, 620));
        assert!(!p.take_click());
        assert!(!p.step(secs(ms(t0, 3000)), true, false), "停稳了");
        assert!(p.pose(secs(ms(t0, 3000))).dy.abs() < 0.1);
    }

    /// 按着挪开了就不算长按
    #[test]
    fn moving_while_holding_cancels() {
        let (mut p, t0) = ready();
        p.press(220.0, t0);
        p.drag_to(232.0, ms(t0, 200));
        p.step(secs(ms(t0, 700)), true, false);
        assert_eq!(p.phase, Phase::Idle);
    }

    /// 往下拖有阻力，不超过 DOWN_REACH
    #[test]
    fn dragging_down_is_rubbery() {
        let (mut p, t0) = ready();
        p.press(220.0, t0);
        p.step(secs(ms(t0, 510)), true, false);
        p.drag_to(620.0, ms(t0, 600));
        let dy = p.pose(secs(ms(t0, 600))).dy;
        assert!(dy > 0.0 && dy < DOWN_REACH, "{dy}");
    }

    /// 拖到顶撞一下：弹回原位，搜索框展开（略过一点再停在 1）；空着失焦时缩回去
    #[test]
    fn hitting_the_top_opens_search() {
        let (mut p, t0) = ready();
        p.press(220.0, t0);
        p.step(secs(ms(t0, 510)), true, false);
        assert!(!p.drag_to(160.0, ms(t0, 560)));
        assert!(p.drag_to(220.0 - 112.0, ms(t0, 600)), "移过 travel 就撞顶");
        assert_eq!(p.phase, Phase::Hit);
        assert!(p.opened);
        let hit = secs(ms(t0, 600));
        assert!(p.pose(hit).dy <= -111.0);
        assert!(p.pose(hit + 0.05).dy > p.pose(hit).dy, "往回落");
        assert_eq!(p.pose(hit + OPEN_DELAY * 0.5).open, 0.0, "落回途中才展开");
        let peak = (1..100).map(|i| p.pose(hit + f64::from(i) * 0.01).open).fold(0.0, f32::max);
        assert!(peak > 1.0 && peak < 1.1, "{peak}");
        p.release(ms(t0, 700));
        assert!(!p.take_click());
        let end = hit + 3.0;
        assert!(!p.step(end, true, false));
        assert!((p.pose(end).open - 1.0).abs() < 1e-3 && p.pose(end).dy.abs() < 0.1);
        p.close_search(end);
        assert!(p.step(end + 0.1, true, false));
        assert!(!p.step(end + 2.0, true, false));
        assert_eq!(p.pose(end + 2.0).open, 0.0);
    }

    /// 弹起后往下拉 raw 再松手：返回松手后的 Pull、松手的时刻、会不会撞顶
    fn sling(raw: f32) -> (Pull, f64, bool) {
        let (mut p, t0) = ready();
        p.press(220.0, t0);
        p.step(secs(ms(t0, 510)), true, false);
        p.drag_to(220.0 + raw, ms(t0, 600));
        let reach = p.release(ms(t0, 650));
        (p, secs(ms(t0, 650)), reach)
    }

    /// 浅浅地拉：弹上去半路慢下来再落回原位，不撞顶、不开搜索框；拉得越深升得越高
    #[test]
    fn shallow_sling_falls_back() {
        let (mut p, t, reach) = sling(30.0);
        assert!(!reach && !p.opened && p.sling.is_none());
        let top = |p: &Pull| (0..200).map(|i| p.pose(t + f64::from(i) * 0.01).dy).fold(0.0, f32::min);
        let high = top(&p);
        assert!(high < -5.0 && high > -112.0, "{high}");
        let (q, ..) = sling(60.0);
        assert!(top(&q) < high, "拉得深的升得高");
        assert!(!p.step(t + 3.0, true, false));
        assert!(p.pose(t + 3.0).dy.abs() < 0.1, "落回原位");
        assert!(!p.take_click());
    }

    /// 拉够深：字先换成“松手展开搜索”，松手弹到顶撞一下（按撞上时的速度），搜索框展开，按钮最后回到原位
    #[test]
    fn deep_sling_hits_the_top() {
        let (mut p, t0) = ready();
        p.press(220.0, t0);
        p.step(secs(ms(t0, 510)), true, false);
        p.drag_to(400.0, ms(t0, 600));
        assert!(p.pose(secs(ms(t0, 600))).loaded);
        assert!(p.release(ms(t0, 650)));
        let t = secs(ms(t0, 650));
        let tc = p.sling.expect("排好了撞顶");
        assert!(tc > t && tc < t + 0.6, "{}", tc - t);
        assert!((p.dy.value(tc) + 112.0).abs() < 0.05);
        assert!(p.opened);
        p.step(tc + 0.004, true, false);
        assert!(p.sling.is_none() && p.hit_t == tc && p.impact >= IMPACT_MIN);
        assert!(p.pose(tc + 0.05).dy > -112.0, "撞了往回落");
        let end = tc + 3.0;
        assert!(!p.step(end, true, false));
        assert!(p.pose(end).dy.abs() < 0.1 && (p.pose(end).open - 1.0).abs() < 1e-3);
    }

    /// 打开开关：没在搜的搜索框从开着缩回去；在搜的留着
    #[test]
    fn turning_on_tucks_search_away() {
        let (mut p, _) = ready();
        p.on = false;
        assert!(p.step(5.0, true, false));
        assert!((p.pose(5.0).open - 1.0).abs() < 1e-3);
        assert!(!p.step(8.0, true, false));
        assert_eq!(p.pose(8.0).open, 0.0);
        let (mut q, _) = ready();
        q.on = false;
        assert!(!q.step(5.0, true, true));
        assert!(q.opened);
    }
}
