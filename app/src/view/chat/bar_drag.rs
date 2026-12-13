//! 把顶栏的设置按钮拖进输入框：添加附件。
//!
//! - 按住设置按钮不动：只有图标慢慢变蓝（强调色，`HOLD_HINT` 之后才开始变，普通的点击不闪），按钮的框和底色都不变；
//!   按满 `HOLD_SEC` 时全蓝，按钮带着一点回弹浮起来（还是顶栏上那个按钮的样子：玻璃、底色照旧，图标蓝着），
//!   投影由顶栏玻璃按钮的投影接过来、慢慢升高，之后跟着光标走；
//!   按住期间光标在按钮里随便动都算长按，挪出按钮（四边放宽 `HOLD_SLACK`）才不算；没按满就松手、或挪出了按钮还是普通的点击，图标的蓝退回去；
//! - 拿起来的那一块由弹簧追着光标（`HAND_OMEGA`），投影随速度往后拖一点；
//! - 拖到输入框上方时输入框的辉光亮起来（`InputView::set_drop`），那一块也微微鼓起，表示松手就收下；
//! - 在输入框上松手：那一块先沉进输入框（挪进框里、缩一点、投影贴下去，`ABSORB_SEC`），
//!   同时从落点化开成一团同色的墨，顺着输入框往两头漫开、越漫越淡、边缘越来越软，只留在输入框的轮廓里（`MERGE_SEC`），
//!   整个化完之后才弹出选文件的对话框（`PICK_AFTER`）；开始融合的同时，顶栏原处从窗口右边缘外滑出一个新的设置按钮，
//!   曲线与设置抽屉相同（`PANEL_DUR`、`DRAWER_EASE`）；
//! - 回复还在写（或回复里的命令还在跑）时拖到这一轮的回复上：那一块也微微鼓起；松手就中断这一轮回复，
//!   那一块沉进回复、在落点处化掉（`STOP_SEC`，不化墨），回复里的字从落点往上下两头泛开一道糊开、变色的波（见 interrupt.rs），
//!   新的设置按钮照样从右边滑进顶栏；
//! - 在别处松手：沿原路飞回顶栏（`RETURN_SEC`），一路带着投影，快落定时与顶栏上的玻璃按钮交叉淡化，不打开设置。
//!
//! 松手时那一块正带着速度（追着光标的弹簧）：飞回、沉进输入框都从这个速度接着走（`Throw`），不从静止重新起步。
//! 以前松手那一帧速度直接换成曲线的起步速度：往外甩着松手，那一块一帧之间掉头往回冲

use std::time::Instant;

use silky_flat::ease::secs as track_secs;
use silky_flat::fx::{ease_in_out, ease_out, Fade};
use silky_flat::*;
use silky_flat::{block, cover, row, ty, Skin, Type, Ui};

use crate::consts::HAND_OMEGA;
use crate::gpu::{paint_glass_over, GlassLook, GlassShape};
use crate::i18n::tr;
use crate::motion::spring::{Damping, Spring};
use crate::theme::{input_deep, look, Theme};
use crate::util::{alpha_linear, mix, smootherstep};
use crate::view::widgets::{ink::HEAD, kit::PLAIN};
use crate::view::widgets::drawer::{DRAWER_EASE, PANEL_DUR};
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::ChatRoot;

/// 按住这么久才拿得起来
pub(in crate::view) const HOLD_SEC: f32 = 0.8;
/// 按住这么久之后才开始漫起颜色：普通的点击不闪一下
const HOLD_HINT: f32 = 0.12;
/// 按住期间光标挪出按钮（四边各放宽这么多，逻辑像素）就不算长按，交还给普通的点击；在按钮里面怎么动都照样算
const HOLD_SLACK: f32 = 4.0;
/// 没按满就松手：图标的蓝退回去的时长
const DRAIN_SEC: f32 = 0.24;
/// 拿起来时的回弹（缩放的增量与时长）
const POP_SEC: f32 = 0.36;
const LIFT_SCALE: f32 = 0.06;
/// 投影随速度往后拖的比例与上限（逻辑像素）
const TRAIL_K: f32 = 0.004;
const TRAIL_MAX: f32 = 4.0;
/// 悬在输入框上时鼓起的比例、亮起与熄灭的时长
const OVER_SCALE: f32 = 0.08;
const OVER_IN: f32 = 0.18;
const OVER_OUT: f32 = 0.28;
/// 融进输入框：沉进去的时长、墨化开的总时长、墨从这一刻开始化开
const ABSORB_SEC: f32 = 0.2;
const MERGE_SEC: f32 = 1.0;
/// 沉进回复中断它：那一块化完就收工（字上的波由对话页自己走）
const STOP_SEC: f32 = ABSORB_SEC * 1.6;
const DIFFUSE_FROM: f32 = 0.05;
/// 墨化开时边缘的模糊（σ）：起始与增量
const DIFFUSE_EDGE: f32 = 3.0;
const DIFFUSE_BLUR: f32 = 12.0;
/// 松手之后过这么久弹出选文件的对话框：墨整个化完（新按钮早已滑进顶栏）、最后一帧也呈现了之后。
/// 不能在化开途中弹：Windows 的对话框一弹出就盖在窗口上、抢走焦点；安卓的选择器是另一个 Activity，
/// 一盖上来应用就进后台、不再出帧，回来时动画早已走完——两边看到的都是融合到一半就跳去了文件管理器
pub(in crate::view) const PICK_AFTER: f32 = MERGE_SEC + 0.05;
/// 飞回顶栏的时长；从这个进度起与顶栏上的按钮交叉淡化
const RETURN_SEC: f32 = 0.5;
const LAND_FROM: f32 = 0.55;
/// 顶栏按钮的圆角（rounded_lg）与输入框外框的圆角（rounded_2xl）
const BUTTON_RADIUS: f32 = 8.0;
const BOX_RADIUS: f32 = 16.0;
/// 判断松手在不在输入框上时四边放宽一点：落在边框上也算
const DROP_SLACK: f32 = 8.0;
/// 松手时横着（垂直于去向）的速度甩出去再收回来最多用这么久（秒）
const SIDE_SEC: f32 = 0.3;

/// 松手之后那一块的中心从 from 去 to 的一段，接住松手时的速度 vel（px/s）：
/// - 沿着去向的那部分速度交给设计的曲线，起步斜率就是这个速度（Curve::starting_at）：往回甩着松手先顺着惯性再出去一点、
///   平滑地折回，朝着去向甩就顺势加快，停着松手从静止加速起步，尾段照旧是设计的样子；
/// - 垂直于去向的那部分没有设计的样子可接，按 l(t) = v⊥·t·(1 − t/T)² 甩出去再收回来：起步的速度就是 v⊥，
///   T 秒时恰好回到线上、速度为 0（不是指数衰减，不留一截尾巴给交还顶栏按钮的那一刻）。
/// 只按各轴分别接速度不行：某一轴离终点只剩一两像素时，那一轴的速度换算成曲线的起步斜率是个天文数字，被夹住就丢了
#[derive(Clone, Copy)]
struct Throw {
    from: (f32, f32),
    to: (f32, f32),
    along: Track,
    side: (f32, f32),
    side_t: f32,
    t0: f64,
}

impl Throw {
    fn new(from: Point<Px>, vel: (f32, f32), to: Point<Px>, now: Instant, dur: f32, curve: Curve) -> Self {
        let (from, to) = ((f32::from(from.x), f32::from(from.y)), (f32::from(to.x), f32::from(to.y)));
        let vel = if vel.0.is_finite() && vel.1.is_finite() { vel } else { (0.0, 0.0) };
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let len = dx.hypot(dy);
        let t0 = track_secs(now);
        // 离终点不到一像素：没有去向可言，速度全按横向甩出去再收回
        let (along_v, side) = if len > 1.0 {
            let (ux, uy) = (dx / len, dy / len);
            let a = vel.0 * ux + vel.1 * uy;
            // 曲线的起步斜率有上限（Curve::starting_at 把控制点夹在 max(1, y1) 以内）：离终点只有几像素又走得快的
            // （紧跟着光标的一块丢在输入框边上），沿线超出的那部分速度也按横向的办法甩出去再收回来，松手那一刻速度不丢
            let cap = if curve.x1 > 0.0 { 1.0_f32.max(curve.y1) / curve.x1 / dur * len } else { f32::INFINITY };
            let a_curve = a.min(cap);
            let excess = a - a_curve;
            (a_curve / len, (vel.0 - a * ux + excess * ux, vel.1 - a * uy + excess * uy))
        } else {
            (0.0, vel)
        };
        // 沿线的进度从 0 走到 1，起步斜率（进度 / 时间进度）就是此刻沿线的速度：一点不差地接上（Curve::starting_at）
        let along = Track::launch(0.0, 0.0, 1.0, t0, dur, 0.0, curve.starting_at(along_v * dur));
        Self { from, to, along, side, side_t: dur.min(SIDE_SEC), t0 }
    }

    fn at(&self, now: Instant) -> Point<Px> {
        let t = track_secs(now);
        let k = self.along.value(t);
        let e = ((t - self.t0) as f32).clamp(0.0, self.side_t);
        let u = 1.0 - e / self.side_t;
        let l = e * u * u;
        Point::new(
            Px(self.from.0 + (self.to.0 - self.from.0) * k + self.side.0 * l),
            Px(self.from.1 + (self.to.1 - self.from.1) * k + self.side.1 * l),
        )
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Idle,
    /// 按住了，还没到 HOLD_SEC：at 是光标此刻的位置
    Holding { at: Point<Px>, home: Rect<Px>, t0: Instant },
    /// 拿起来了：grab 是按下处在按钮里的位置，x、y 是那一块左上角追着光标的弹簧，t0 是拿起的时刻
    Dragging { grab: Point<Px>, at: Point<Px>, home: Rect<Px>, t0: Instant, x: Spring, y: Spring },
    /// 融进输入框：from 是松手时那一块的样子（lift 为那时投影的高度），into 是输入框，path 是中心沉进去的那一段。
    /// stop 为沉进的是正在写的回复（中断它）：不化墨、输入框不亮
    Merging { from: Rect<Px>, lift: f32, into: Rect<Px>, t0: Instant, path: Throw, stop: bool },
    /// 飞回顶栏：path 是中心飞回去的那一段
    Returning { from: Rect<Px>, home: Rect<Px>, t0: Instant, path: Throw },
}

/// 松手的结果
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::view) enum Release {
    /// 没拿起来：照常交给按钮的点击
    None,
    /// 落在输入框上，开始融合：之后弹出选文件的对话框
    Merge,
    /// 落在正在写的回复上：中断它，字上的波从这一点（那一块沉进去的地方）泛开
    Stop(Point<Px>),
    /// 落在别处，飞回顶栏
    Return,
}

pub(in crate::view) struct BarDrag {
    phase: Phase,
    #[cfg(feature = "elastic-lift")]
    lifted: Option<Instant>,
    #[cfg(feature = "elastic-lift")]
    release_rate: f32,
    #[cfg(feature = "elastic-lift")]
    stretch: Spring,
    #[cfg(feature = "elastic-lift")]
    previous_velocity: (f32, f32),
    /// 新的设置按钮从右边滑进顶栏：(出发的时刻, 出发时在窗口外多远)
    refill: Option<(Instant, f32)>,
    /// 没按满就松手：(松手的时刻, 那时图标蓝到几分)
    drain: Option<(Instant, f32)>,
    /// 悬在输入框上的程度
    over: Fade,
    /// 悬在正在写的回复上的程度
    over_stop: Fade,
    /// 这次是拿起来之后在按钮上松的手：随后的点击不算（不打开设置）
    swallow: bool,
    /// 上一次推进弹簧的时刻
    last: Option<Instant>,
    /// 拖动中光标的轨迹（x、y）：弹簧每帧追的是光标在这一帧时刻的位置（见 VelocityTracker::resample）
    trail: [VelocityTracker; 2],
    /// 墨已经为哪一次融合落下了（融合开始的时刻）：每次融合只落一次
    ink_for: std::cell::Cell<Option<Instant>>,
}

/// 飞回顶栏的曲线：与设置抽屉同一条
fn return_curve() -> Curve {
    Curve::new(DRAWER_EASE.x1, DRAWER_EASE.y1, DRAWER_EASE.x2, DRAWER_EASE.y2)
}

/// 两个矩形之间按 (横向, 纵向) 两个进度插值
fn lerp_rect(a: Rect<Px>, b: Rect<Px>, kx: f32, ky: f32) -> Rect<Px> {
    let l = |p: Px, q: Px, k: f32| Px(f32::from(p) + (f32::from(q) - f32::from(p)) * k);
    Rect::spanning(Point::new(l(a.left(), b.left(), kx), l(a.top(), b.top(), ky)), Point::new(l(a.right(), b.right(), kx), l(a.bottom(), b.bottom(), ky)))
}

/// 以中心为准放大 k 倍
fn scale_rect(r: Rect<Px>, k: f32) -> Rect<Px> {
    let (w, h) = (f32::from(r.width) * k, f32::from(r.height) * k);
    Rect::around(r.center(), Size::new(Px(w), Px(h)))
}

fn inflate(r: Rect<Px>, d: f32) -> Rect<Px> {
    Rect::spanning(Point::new(r.left() - Px(d), r.top() - Px(d)), Point::new(r.right() + Px(d), r.bottom() + Px(d)))
}

fn secs(now: Instant, t0: Instant) -> f32 {
    now.saturating_duration_since(t0).as_secs_f32()
}

/// 缓出带一点回弹（越过 1 约 10% 再落回）
fn back_out(t: f32) -> f32 {
    const C1: f32 = 1.70158;
    let u = t.clamp(0.0, 1.0) - 1.0;
    1.0 + (C1 + 1.0) * u * u * u + C1 * u * u
}

/// 按住了多久时图标蓝到几分（0..1）
fn charge_at(held: f32) -> f32 {
    ease_in_out((held - HOLD_HINT) / (HOLD_SEC - HOLD_HINT))
}

/// 投影：h = 0 时与顶栏上玻璃按钮的投影相当，1 时是拿起来浮高的样子；trail 是随速度往后拖的位移，a 是整体的浓淡
fn lift_shadow(h: f32, trail: Point<Px>, a: f32) -> Shade {
    Shade {
        color: hsl(0.0, 0.0, 0.0, (0.1 + 0.12 * h) * a),
        dx: trail.x,
        dy: Px(3.0 + 6.0 * h) + trail.y,
        blur: Px(7.0 + 9.0 * h),
        spread: Px(0.0),
    }
}

/// 落在 b 里（四边各留 m）离 p 最近的点
fn clamp_into(p: Point<Px>, b: Rect<Px>, m: Size<Px>) -> Point<Px> {
    let c = |v: Px, lo: Px, hi: Px| {
        if lo > hi { (lo + hi) * 0.5 } else { v.max(lo).min(hi)
        }
    };
    Point::new(c(p.x, b.left() + m.width, b.right() - m.width), c(p.y, b.top() + m.height, b.bottom() - m.height))
}

impl BarDrag {
    pub(in crate::view) fn new() -> Self {
        Self {
            #[cfg(feature = "elastic-lift")]
            lifted: None,
            #[cfg(feature = "elastic-lift")]
            release_rate: 0.0,
            #[cfg(feature = "elastic-lift")]
            stretch: Spring::rest(0., 52., Damping::Critical, 1e-6),
            #[cfg(feature = "elastic-lift")]
            previous_velocity: (0., 0.),
            phase: Phase::Idle, refill: None, drain: None, over: Fade::rest(0.0), over_stop: Fade::rest(0.0), swallow: false, last: None, trail: [VelocityTracker::new(), VelocityTracker::new()], ink_for: std::cell::Cell::new(None) }
    }

    /// 设置按钮被按下：home 是它此刻在顶栏上的位置。正在融合、飞回时不接
    pub(in crate::view) fn press(&mut self, at: Point<Px>, home: Rect<Px>, now: Instant) {
        if matches!(self.phase, Phase::Idle) {
            self.phase = Phase::Holding { at, home, t0: now };
            self.swallow = false;
            self.drain = None;
        }
    }

    /// 按住或拖动中：要跟踪整个窗口的鼠标（拖出按钮、划过输入框都不丢）
    pub(in crate::view) fn tracking(&self) -> bool {
        matches!(self.phase, Phase::Holding { .. } | Phase::Dragging { .. })
    }

    /// 没按满就放弃了：图标的蓝从此刻退回去
    fn cancel_hold(&mut self, now: Instant) {
        if let Phase::Holding { t0, .. } = self.phase {
            let c = charge_at(secs(now, t0));
            self.drain = (c > 0.0).then_some((now, c));
            self.phase = Phase::Idle;
        }
    }

    /// 光标移到 at；input 是输入框此刻的位置，stop 是能丢上去中断的回复（没有在写的回复时为 None）。返回是否要重画
    pub(in crate::view) fn move_to(&mut self, at: Point<Px>, input: Option<Rect<Px>>, stop: Option<Rect<Px>>, now: Instant) -> bool {
        match &mut self.phase {
            Phase::Holding { at: cur, home, .. } => {
                *cur = at;
                if !inflate(*home, HOLD_SLACK).contains(&at) {
                    self.cancel_hold(now);
                    return true;
                }
                return false;
            }
            Phase::Dragging { at: cur, .. } => *cur = at,
            _ => return false,
        }
        self.note(at, now);
        let over = input.is_some_and(|b| inflate(b, DROP_SLACK).contains(&at));
        let on_stop = !over && stop.is_some_and(|b| b.contains(&at));
        self.over.retarget(if over { 1.0 } else { 0.0 }, now, if over { OVER_IN } else { OVER_OUT });
        self.over_stop.retarget(if on_stop { 1.0 } else { 0.0 }, now, if on_stop { OVER_IN } else { OVER_OUT });
        true
    }

    /// 松手在 at；viewport_w 是窗口宽度：新按钮从窗口右边缘外滑进来。input、stop 同 move_to
    pub(in crate::view) fn release(&mut self, at: Point<Px>, input: Option<Rect<Px>>, stop: Option<Rect<Px>>, viewport_w: f32, now: Instant) -> Release {
        // 弹簧上一次推进是在上一帧：先推进到松手的这一刻再取位置与速度。不然飞回从上一帧的位置起步，
        // 松手后的头一帧那一块几乎原地不动（少走了上一帧到松手之间的那一截），下一帧再猛地追上去
        if let Phase::Dragging { at: cur, .. } = &mut self.phase {
            *cur = at;
            self.note(at, now);
        }
        self.advance_drag(now);
        let Phase::Dragging { home, t0, x, y, .. } = self.phase else {
            self.cancel_hold(now);
            return Release::None;
        };
        let t = track_secs(now);
        let block = self.block(home, x.value(t), y.value(t), t0, now);
        #[cfg(feature = "elastic-lift")]
        {
            // 改变目标而保持应变和应变速度，松手不再施加外力。
            self.stretch.aim(0., t);
            // 采样同一解析轨迹的前 1 ms，包含悬停鼓起，不依赖上一帧的时间。
            let prev = now.checked_sub(std::time::Duration::from_millis(1)).unwrap_or(now).max(t0);
            let dt = secs(now, prev);
            let old = self.block(home, 0., 0., t0, prev);
            self.release_rate = if dt > 0. && block.width.0 > 0. {
                (block.width.0 - old.width.0) / (dt * block.width.0)
            } else { 0. };
        }
        // 那一块此刻的速度：绕中心缩放，中心的速度就是追着光标的弹簧的速度
        let vel = (x.velocity(t), y.velocity(t));
        let lift = ease_out(secs(now, t0) / POP_SEC);
        // 拿起来之后又在按钮上松手：按钮会收到一次点击，不该打开设置
        self.swallow = home.contains(&at);
        self.over.retarget(0.0, now, OVER_OUT);
        self.over_stop.retarget(0.0, now, OVER_OUT);
        let into = match input.filter(|b| inflate(*b, DROP_SLACK).contains(&at)) {
            Some(b) => Some((b, false)),
            None => stop.filter(|b| b.contains(&at)).map(|b| (b, true)),
        };
        match into {
            Some((into, stop)) => {
                let target = Self::sink_point(block, into);
                let path = Throw::new(block.center(), vel, target, now, ABSORB_SEC, Curve::EASE_OUT);
                self.phase = Phase::Merging { from: block, lift, into, t0: now, path, stop };
                // 刚好整个藏在窗口外
                self.refill = Some((now, (viewport_w - f32::from(home.left())).max(f32::from(home.width))));
                if stop { Release::Stop(target) } else { Release::Merge }
            }
            None => {
                let path = Throw::new(block.center(), vel, home.center(), now, RETURN_SEC, return_curve());
                self.phase = Phase::Returning { from: block, home, t0: now, path };
                Release::Return
            }
        }
    }

    /// 拿着时追着光标的弹簧：目标每帧换到光标在 now 时刻的轨迹上（上一次换在 self.last）
    fn advance_drag(&mut self, now: Instant) {
        if self.last.is_some_and(|last| now <= last) {
            return;
        }
        // 光标是上一帧之后挪过去的：目标从上一帧起换
        let prev = self.last.replace(now).map_or(f64::NEG_INFINITY, track_secs);
        let (rx, ry) = (self.trail[0].resample(now), self.trail[1].resample(now));
        if let Phase::Dragging { grab, at, x, y, .. } = &mut self.phase {
            let t = crate::motion::spring::since(prev, track_secs(now));
            x.aim(rx.unwrap_or(f32::from(at.x)) - f32::from(grab.x), t);
            y.aim(ry.unwrap_or(f32::from(at.y)) - f32::from(grab.y), t);
            #[cfg(feature = "elastic-lift")]
            {
                // 用追踪弹簧的速度差估计平均加速度，避免直接二阶差分触点噪声。
                let end = track_secs(now);
                let dt = (end - prev) as f32;
                let (vx, vy) = (x.velocity(end), y.velocity(end));
                let (px, py) = self.previous_velocity;
                self.previous_velocity = (vx, vy);
                let target = if (0.0005..=0.05).contains(&dt) {
                    let a = ((vx - px).abs() - (vy - py).abs()) / dt;
                    0.024 * a / (24000. + a.abs())
                } else { 0. };
                self.stretch.aim(target, end);
            }
        }
    }

    /// 光标在 t 时刻到了 at
    fn note(&mut self, at: Point<Px>, t: Instant) {
        self.trail[0].add(t, f32::from(at.x));
        self.trail[1].add(t, f32::from(at.y));
    }

    /// 按钮的点击要不要吞掉（刚拿起来过）
    pub(in crate::view) fn take_click(&mut self) -> bool {
        std::mem::take(&mut self.swallow)
    }

    /// 推进到 now，返回是否还在动
    pub(in crate::view) fn step(&mut self, now: Instant) -> bool {
        let last = self.last;
        self.last = Some(now);
        match &mut self.phase {
            Phase::Holding { at, home, t0, .. } if secs(now, *t0) >= HOLD_SEC => {
                // 按满了：拿起来，弹簧从按钮原处出发去追光标。按住期间光标在按钮里挪过的，按此刻光标在按钮里的位置拿，那一块不跳
                let grab = Point::new(at.x.max(home.left()).min(home.right()) - home.x, at.y.max(home.top()).min(home.bottom()) - home.y);
                let (sx, sy) = (f32::from(home.x), f32::from(home.y));
                let (mut x, mut y) = (Spring::rest(sx, HAND_OMEGA, Damping::Critical, 0.05), Spring::rest(sy, HAND_OMEGA, Damping::Critical, 0.05));
                x.aim(f32::from(at.x - grab.x), track_secs(now));
                y.aim(f32::from(at.y - grab.y), track_secs(now));
                let at = *at;
                #[cfg(feature = "elastic-lift")]
                {
                    self.lifted = Some(now);
                    self.stretch = Spring::rest(0., 52., Damping::Critical, 1e-6);
                    self.previous_velocity = (0., 0.);
                }
                self.phase = Phase::Dragging { grab, at, home: *home, t0: now, x, y };
                self.trail.iter_mut().for_each(VelocityTracker::reset);
                self.note(at, now);
            }
            Phase::Dragging { .. } => {
                self.last = last;
                self.advance_drag(now);
            }
            Phase::Merging { t0, stop, .. } if secs(now, *t0) >= if *stop { STOP_SEC } else { MERGE_SEC } => self.phase = Phase::Idle,
            Phase::Returning { t0, .. } if secs(now, *t0) >= RETURN_SEC => self.phase = Phase::Idle,
            _ => {}
        }
        if self.refill.is_some_and(|(t0, _)| secs(now, t0) >= PANEL_DUR) {
            self.refill = None;
        }
        if self.drain.is_some_and(|(t0, _)| secs(now, t0) >= DRAIN_SEC) {
            self.drain = None;
        }
        let dragging = match self.phase {
            Phase::Idle => false,
            Phase::Dragging { t0, x, y, .. } => !x.settled(track_secs(now)) || !y.settled(track_secs(now)) || secs(now, t0) < POP_SEC,
            _ => true,
        };
        dragging || self.refill.is_some() || self.drain.is_some() || !self.over.done(now) || !self.over_stop.done(now)
    }

    /// 输入框的辉光此刻要亮多少（0..1）：悬在上面时亮起，融合途中随墨化开慢慢熄掉
    pub(in crate::view) fn drop_hint(&self, now: Instant) -> f32 {
        let over = self.over.value(now);
        match self.phase {
            Phase::Merging { t0, stop: false, .. } => over.max(1.0 - smootherstep(secs(now, t0) / MERGE_SEC)),
            _ => over,
        }
    }

    /// 顶栏上的设置按钮此刻的样子：(水平位移, 不透明度)。拿起来时在那一块底下淡出（投影交给那一块），
    /// 飞回快落定时淡入接回来；融合时新按钮从窗口右边缘外滑进来
    pub(in crate::view) fn slot(&self, now: Instant) -> (f32, f32) {
        match (self.phase, self.refill) {
            (Phase::Dragging { t0, .. }, _) => (0.0, 1.0 - smootherstep(secs(now, t0) / POP_SEC)),
            (Phase::Returning { t0, .. }, _) => (0.0, Self::landing(now, t0)),
            (_, Some((t0, room))) => (room * (1.0 - DRAWER_EASE.eval(secs(now, t0) / PANEL_DUR)), 1.0),
            _ => (0.0, 1.0),
        }
    }

    /// 顶栏上的设置按钮的图标此刻蓝到几分（0..1）：按住时慢慢变蓝，没按满松手时退回去；
    /// 飞回快落定时与拿着的那一块一起褪回本来的颜色
    pub(in crate::view) fn icon_blue(&self, now: Instant) -> f32 {
        match (self.phase, self.drain) {
            (Phase::Holding { t0, .. }, _) => charge_at(secs(now, t0)),
            (Phase::Dragging { .. }, _) => 1.0,
            (Phase::Returning { t0, .. }, _) => 1.0 - Self::landing(now, t0),
            (_, Some((t0, c))) => c * (1.0 - ease_out(secs(now, t0) / DRAIN_SEC)),
            _ => 0.0,
        }
    }

    /// 那一块（松手时是 block）沉进输入框 into 时中心落到的地方：输入框里离它最近、能整个放下半块的位置
    fn sink_point(block: Rect<Px>, into: Rect<Px>) -> Point<Px> {
        clamp_into(block.center(), into, Size::new(block.width * 0.5, block.height * 0.5))
    }

    /// 飞回途中与顶栏按钮交叉淡化的进度（0..1）
    fn landing(now: Instant, t0: Instant) -> f32 {
        smootherstep((DRAWER_EASE.eval(secs(now, t0) / RETURN_SEC) - LAND_FROM) / (1.0 - LAND_FROM))
    }

    /// 拿着、飞回、沉进去的那一块此刻的中心
    #[cfg(test)]
    fn center(&self, now: Instant) -> Option<Point<Px>> {
        match self.phase {
            Phase::Dragging { home, t0, x, y, .. } => {
                Some(self.block(home, x.value(track_secs(now)), y.value(track_secs(now)), t0, now).center())
            }
            Phase::Returning { path, .. } | Phase::Merging { path, .. } => Some(path.at(now)),
            _ => None,
        }
    }

    /// 有东西要画
    #[cfg(test)]
    fn drawn(&self, now: Instant) -> bool {
        match self.phase {
            Phase::Idle | Phase::Holding { .. } => false,
            Phase::Merging { t0, stop, .. } => secs(now, t0) < if stop { STOP_SEC } else { MERGE_SEC },
            _ => true,
        }
    }

    /// 拿起来的那一块此刻的矩形：左上角在 (x, y)，拿起时带着回弹放大，悬在输入框上时再鼓起一点
    fn block(&self, home: Rect<Px>, x: f32, y: f32, t0: Instant, now: Instant) -> Rect<Px> {
        let r = Rect::new(Point::new(Px(x), Px(y)), home.size());
        let over = self.over.value(now).max(self.over_stop.value(now));
        scale_rect(r, 1.0 + LIFT_SCALE * back_out(secs(now, t0) / POP_SEC) + OVER_SCALE * over)
    }

    /// 只改变绘制副本，命中、投掷和墨水仍用原矩形。
    #[cfg(feature = "elastic-lift")]
    fn painted_rect(&self, mut r: Rect<Px>, now: Instant, glass: bool) -> Rect<Px> {
        let Some(start) = self.lifted else { return r };
        let k = match self.phase {
            Phase::Dragging { .. } => 1.0,
            Phase::Returning { t0, from, .. } | Phase::Merging { t0, from, .. } => {
                let t = secs(now, t0);
                // 头 48 ms 从松手的尺寸切线平滑接回原曲线；中心仍由 Throw 控制。
                if t < 0.048 {
                    let blend = smootherstep(t / 0.048);
                    let size = |a: Px, b: Px| a * ((1.0 + self.release_rate * t) * (1.0 - blend)) + b * blend;
                    r = Rect::around(r.center(), Size::new(size(from.width, r.width), size(from.height, r.height)));
                }
                let duration = if matches!(self.phase, Phase::Returning { .. }) { RETURN_SEC } else { ABSORB_SEC };
                1.0 - smootherstep(t / duration)
            }
            _ => return r,
        };
        let (u, v) = crate::motion::deform::driven(secs(now, start), POP_SEC, k, glass, self.stretch.value(track_secs(now)));
        if (u, v) == (0.0, 0.0) { return r; }
        Rect::around(r.center(), Size::new(r.width * (1.0 + u), r.height * (1.0 + v)))
    }

    /// 拖动、融合、飞回中要画的东西，盖在整个窗口上。theme 是顶栏的配色，glass 是顶栏按钮的玻璃：
    /// 拿着的那一块与顶栏上的按钮一个样子（框和底色不变），只有图标是蓝的
    pub(in crate::view) fn write(&self, theme: &Theme, glass: Option<GlassLook>, now: Instant, ui: &mut Ui<ChatRoot>) {
        let deep = input_deep(theme);
        let pieces = match self.phase {
            Phase::Idle | Phase::Holding { .. } => return,
            Phase::Dragging { home, t0, x, y, .. } => {
                let h = ease_out(secs(now, t0) / POP_SEC);
                // 投影往运动的反方向拖一点：越快拖得越远
                let trail = |v: f32| Px((-v * TRAIL_K).clamp(-TRAIL_MAX, TRAIL_MAX));
                let t = track_secs(now);
                (None, Some((self.block(home, x.value(t), y.value(t), t0, now), h, Point::new(trail(x.velocity(t)), trail(y.velocity(t))), 1.0, 1.0, 1.0)))
            }
            Phase::Returning { from, home, t0, path } => {
                let k = DRAWER_EASE.eval(secs(now, t0) / RETURN_SEC);
                let r = Rect::around(path.at(now), lerp_rect(from, home, k, k).size());
                // 一路带着投影，落下时降回玻璃按钮投影的高度；快落定时整块淡出、图标褪回本来的颜色，顶栏的按钮同时淡入接上
                let land = Self::landing(now, t0);
                let fade = 1.0 - land;
                (None, Some((r, 1.0 - smootherstep(k), Point::new(Px(0.0), Px(0.0)), fade, fade, fade)))
            }
            Phase::Merging { from, lift, into, t0, path, stop } => {
                let t = secs(now, t0);
                let a = ease_out(t / ABSORB_SEC);
                // 沉进去：中心挪进输入框里（接着松手时的速度，见 Throw），缩一点，投影贴下去，图标先淡掉
                let target = Self::sink_point(from, into);
                let r = Rect::around(path.at(now), Size::new(from.width * (1.0 - 0.12 * a), from.height * (1.0 - 0.12 * a)));
                let body = 1.0 - smootherstep(t / (ABSORB_SEC * 1.6));
                let ink = 1.0 - smootherstep(t / 0.22);
                // 沉进回复的不化墨：字上的波接着它（见 interrupt.rs）
                let blob = if stop {
                    None
                } else if crate::gpu::ink::supported() {
                    self.ink(target, from.size(), into, t0, t, deep)
                } else {
                    Self::diffusion(target, from.size(), into, t, deep)
                };
                (blob, (body > 0.004 || ink > 0.004).then_some((r, lift * (1.0 - a), Point::new(Px(0.0), Px(0.0)), body, ink, 1.0)))
            }
        };
        let (blob, block) = pieces;
        if let Some(blob) = blob {
            ui.draw(&COVER, 0, move |_, w| blob(w));
        }
        if let Some((r, lift, trail, fill, ink, blue)) = block {
            #[cfg(feature = "elastic-lift")]
            let r = self.painted_rect(r, now, glass.is_some());
            Self::write_block(r, lift, trail, fill, ink, blue, theme, glass, ui);
        }
    }

    /// 那一块：与顶栏按钮同样的玻璃与底色（按住时的底色），按 fill 浓淡；投影浮高 lift、随速度拖 trail；
    /// 图标按 ink 浓淡、蓝到 blue 分
    #[allow(clippy::too_many_arguments)]
    fn write_block(r: Rect<Px>, lift: f32, trail: Point<Px>, fill: f32, ink: f32, blue: f32, theme: &Theme, glass: Option<GlassLook>, ui: &mut Ui<ChatRoot>) {
        let (w, h) = (f32::from(r.width), f32::from(r.height));
        if w <= 0.5 || h <= 0.5 || fill + ink <= 0.004 {
            return;
        }
        // 顶栏按钮按下时的底色（亮条开关打开且没有玻璃时才有）；没有玻璃也没有底色时，给一块输入框的深色托着投影
        let under = if look().bright_bar { theme.line } else { input_deep(theme) };
        let icon = mix(theme.head, theme.accent, blue);
        let at = ui.styled(row().abs(r.x.0, r.y.0).size(w, h).center().middle());
        ui.node(at, 1, |ui| {
            if fill > 0.004 {
                ui.draw(&COVER, 0, move |d, w| match glass {
                    // 玻璃自带投影：浮得越高投影越重
                    Some(g) => w.with_opacity(fill, |w| {
                        paint_glass_over(w, g.shadow(0.5 + 1.5 * lift), d.bounds, |b| vec![GlassShape::new(b, BUTTON_RADIUS).legible(0.6)])
                    }),
                    None => {
                        let corners = Radii::all(Px(BUTTON_RADIUS)).clamped_to(d.bounds.size());
                        w.draw_shades(d.bounds, corners, &[lift_shadow(lift, trail, fill)]);
                        w.draw_slab(silky_flat::Slab::new(d.bounds).fill(alpha_linear(under, under.a * fill)).radii(corners));
                    }
                });
            }
            if ink > 0.004 {
                let icon = ui.ink(icon);
                ui.node(&PLAIN, 1, |ui| {
                    ui.opacity(ink);
                    if icon_shown(Icon::Sliders) {
                        ui.icon(&ICON, Icon::Sliders as u32, icon);
                    } else {
                        ui.text_ink(&PLAIN, &LABEL, tr("设置"), icon);
                    }
                });
            }
        });
    }

    /// 融合时化开的墨，真的在流体里化开（见 gpu/ink.rs）：落点往外喷出几股水流，墨顺着流场卷成一缕一缕，
    /// 碰到框的上下边就顺着框往两头走。这里只管浓淡：落下时从那一块的浓度接上，之后随时间褪去
    fn ink(&self, c: Point<Px>, seed: Size<Px>, into: Rect<Px>, t0: Instant, t: f32, deep: Hsl) -> Option<Blob> {
        let u = ((t - DIFFUSE_FROM) / (MERGE_SEC - DIFFUSE_FROM)).clamp(0.0, 1.0);
        if t < DIFFUSE_FROM || u >= 1.0 {
            return None;
        }
        if self.ink_for.get() != Some(t0) {
            self.ink_for.set(Some(t0));
            crate::gpu::ink::begin(c, f32::from(seed.width.max(seed.height)), into, BOX_RADIUS, deep);
        }
        let a = smootherstep((t - DIFFUSE_FROM) / ABSORB_SEC) * (1.0 - smootherstep(u));
        if a <= 0.003 {
            return None;
        }
        Some(Box::new(move |pane| crate::gpu::ink::paint(pane, into, a)))
    }

    /// 融合时化开的墨（画不了流体的设备）：从落点 c（起初是那一块的大小 seed）往四周漫开、只留在输入框的轮廓里。
    /// 竖着很快就碰到框的上下边，之后顺着框往两头漫，越漫越淡、边缘越软
    fn diffusion(c: Point<Px>, seed: Size<Px>, into: Rect<Px>, t: f32, deep: Hsl) -> Option<Blob> {
        let u = ((t - DIFFUSE_FROM) / (MERGE_SEC - DIFFUSE_FROM)).clamp(0.0, 1.0);
        if t < DIFFUSE_FROM || u >= 1.0 {
            return None;
        }
        let e = ease_out(u.powf(0.8));
        let sigma = DIFFUSE_EDGE + DIFFUSE_BLUR * e;
        let (w0, h0) = (f32::from(seed.width), f32::from(seed.height));
        // 漫到这么远时整个输入框（连同软边）都盖住了
        let reach_x = f32::from((c.x - into.left()).max(into.right() - c.x)) - 0.5 * w0;
        let reach_y = f32::from((c.y - into.top()).max(into.bottom() - c.y)) - 0.5 * h0;
        let d = (reach_x.max(reach_y) + 2.0 * sigma) * e;
        // 刚化开时从那一块的浓度淡入接上；越漫越淡：一部分按铺开的面积稀释，一部分随时间褪去
        let born = smootherstep((t - DIFFUSE_FROM) / ABSORB_SEC);
        let thin = 0.6 + 0.4 * w0 / (w0 + 2.0 * d);
        let a = born * thin * (1.0 - smootherstep(u));
        if a <= 0.003 {
            return None;
        }
        let color = alpha_linear(deep, deep.a * a);
        let r = Rect::around(c, Size::new(Px(w0 + 2.0 * d), Px(h0 + 2.0 * d)));
        let radius = Px(BUTTON_RADIUS + d);
        Some(Box::new(move |pane| pane.draw_blur_within(r, Radii::all(radius), Px(sigma), color, into, Px(BOX_RADIUS))))
    }
}

/// 化开的墨怎么画
type Blob = Box<dyn Fn(&mut Pane)>;

static COVER: Skin = cover();
pub(in crate::view) static ICON: Skin = block().size(18.0, 18.0).fixed();
pub(in crate::view) static LABEL: Type = ty(12.0, HEAD).line(16.0).single();

#[cfg(test)]
mod tests {
    use super::{BarDrag, Release, ABSORB_SEC, HOLD_SEC, RETURN_SEC, STOP_SEC};
    use silky_flat::*;
    use std::time::{Duration, Instant};

    fn home() -> Rect<Px> {
        Rect::new(Point::new(Px(960.0), Px(8.0)), Size::new(Px(32.0), Px(32.0)))
    }

    fn input() -> Rect<Px> {
        Rect::new(Point::new(Px(20.0), Px(700.0)), Size::new(Px(960.0), Px(56.0)))
    }

    fn after(t0: Instant, s: f32) -> Instant {
        t0 + Duration::from_secs_f32(s)
    }

    /// 按住满 HOLD_SEC 拿起来
    fn hold(d: &mut BarDrag, t0: Instant) -> Instant {
        d.press(Point::new(Px(970.0), Px(20.0)), home(), t0);
        assert!(d.step(after(t0, 0.3)), "按住期间一直在动（漫起颜色）");
        let t1 = after(t0, HOLD_SEC + 0.01);
        d.step(t1);
        assert_eq!(d.slot(t1).1, 1.0, "刚拿起来时顶栏的按钮还在，随后淡出");
        t1
    }

    #[cfg(feature = "elastic-lift")]
    #[test]
    fn acceleration_and_release_keep_size_velocity() {
        for hz in [60., 120., 240.] {
            for horizontal in [true, false] {
                let mut d = BarDrag::new();
                let start = hold(&mut d, Instant::now());
                let base = after(start, 0.5);
                d.step(base);
                let r = d.block(home(), 0., 0., start, base);
                let mut at = home().center();
                let mut t = base;
                let eps = 0.0002;
                let mut prev = r;
                for i in 1..=(hz / 20.) as usize {
                    t = after(base, i as f32 / hz);
                    let offset = Px(2000. * i as f32 / hz);
                    at = home().center();
                    if horizontal { at.x -= offset; } else { at.y += offset; }
                    d.move_to(at, None, None, t);
                    // 换目标后弹簧只保存新段，先采样上一段的末尾。
                    prev = d.painted_rect(r, t - Duration::from_secs_f32(eps), true);
                    d.step(t);
                }
                let now = d.painted_rect(r, t, true);
                let strain = now.width.0 / r.width.0 - 1.;
                println!("{hz} Hz horizontal={horizontal} strain={strain}");
                assert!((0.001..0.025).contains(&strain.abs()));
                assert_eq!(strain > 0., horizontal);
                assert!((now.width.0 * now.height.0 / (r.width.0 * r.height.0) - 1.).abs() < 1e-6);
                assert_eq!(d.release(at, None, None, 1000., t), Release::Return);
                let next = d.painted_rect(r, after(t, eps), true);
                for (a, b, c) in [(prev.width, now.width, next.width), (prev.height, now.height, next.height)] {
                    let jump = ((c.0 - b.0) - (b.0 - a.0)).abs() / eps;
                    assert!(jump < 1., "jump={jump} px/s");
                }
                assert_eq!(d.painted_rect(r, after(t, RETURN_SEC), true), r);
            }
        }
    }

    #[cfg(feature = "elastic-lift")]
    #[test]
    fn lift_survives_release_without_moving_center() {
        let mut d = BarDrag::new();
        let start = hold(&mut d, Instant::now());
        let t = after(start, 0.03);
        let r = d.block(home(), 960., 8., start, t);
        let before = d.painted_rect(r, t, false);
        assert!(before.height < r.height && before.width > r.width);
        assert!((before.center().x.0 - r.center().x.0).abs() < 0.001);
        assert!((before.center().y.0 - r.center().y.0).abs() < 0.001);
        assert!(matches!(d.release(r.center(), None, None, 1000.0, t), Release::Return));
        assert_eq!(d.painted_rect(r, t, false), before);
        assert_eq!(d.painted_rect(r, after(start, super::POP_SEC), false), r);
    }

    /// 没按满就松手是普通点击：不吞掉点击、不拿起来，漫起的颜色退下去
    #[test]
    fn a_short_press_stays_a_click() {
        let t0 = silky_flat::now();
        let mut d = BarDrag::new();
        d.press(Point::new(Px(970.0), Px(20.0)), home(), t0);
        let t1 = after(t0, 0.4);
        assert!(d.step(t1));
        assert!(d.icon_blue(t1) > 0.0, "按住一会儿图标就开始变蓝");
        assert_eq!(d.release(Point::new(Px(970.0), Px(20.0)), Some(input()), None, 1000.0, t1), Release::None);
        assert!(!d.take_click());
        assert!(d.step(after(t1, 0.1)), "蓝在退");
        let end = after(t1, 1.0);
        assert!(!d.step(end));
        assert_eq!(d.icon_blue(end), 0.0);
    }

    /// 按住时在按钮里挪来挪去照样算长按，拿起来时那一块就在原处、不跳
    #[test]
    fn moving_inside_the_button_still_lifts() {
        let t0 = silky_flat::now();
        let mut d = BarDrag::new();
        d.press(Point::new(Px(962.0), Px(10.0)), home(), t0);
        assert!(!d.move_to(Point::new(Px(988.0), Px(36.0)), Some(input()), None, after(t0, 0.3)));
        assert!(!d.move_to(Point::new(Px(990.0), Px(38.0)), Some(input()), None, after(t0, 0.5)), "还在按钮里");
        assert!(d.tracking());
        let t1 = after(t0, HOLD_SEC + 0.01);
        d.step(t1);
        assert!(matches!(d.phase, super::Phase::Dragging { .. }), "按满就拿起来");
        let super::Phase::Dragging { x, y, .. } = d.phase else { unreachable!() };
        let t = silky_flat::ease::secs(t1);
        assert_eq!((x.value(t), y.value(t)), (960.0, 8.0), "从按钮原处出发");
        assert_eq!((x.goal(), y.goal()), (960.0, 8.0), "按光标此刻在按钮里的位置拿，不往按下的地方跳");
    }

    /// 按住时挪出了按钮：不再是长按，拿不起来
    #[test]
    fn moving_while_holding_cancels() {
        let t0 = silky_flat::now();
        let mut d = BarDrag::new();
        d.press(Point::new(Px(970.0), Px(20.0)), home(), t0);
        assert!(d.move_to(Point::new(Px(940.0), Px(60.0)), Some(input()), None, after(t0, 0.2)));
        assert!(!d.tracking());
        d.step(after(t0, HOLD_SEC + 0.1));
        assert_eq!(d.release(Point::new(Px(500.0), Px(720.0)), Some(input()), None, 1000.0, after(t0, 1.0)), Release::None);
    }

    /// 拿起来拖到输入框上松手：开始融合、新按钮从右边滑进来，融完回到空闲
    #[test]
    fn dropping_on_the_input_merges_and_refills_the_slot() {
        let t0 = silky_flat::now();
        let mut d = BarDrag::new();
        let t1 = hold(&mut d, t0);
        assert!(d.move_to(Point::new(Px(600.0), Px(400.0)), Some(input()), None, t1));
        let t2 = after(t1, 0.5);
        d.step(t2);
        assert_eq!(d.slot(t2), (0.0, 0.0), "拿走后顶栏上空着");
        d.move_to(Point::new(Px(500.0), Px(720.0)), Some(input()), None, t2);
        d.step(after(t2, 0.3));
        let t3 = after(t2, 0.3);
        assert_eq!(d.release(Point::new(Px(500.0), Px(720.0)), Some(input()), None, 1000.0, t3), Release::Merge);
        let (dx, a) = d.slot(t3);
        assert!(dx > 39.0 && a == 1.0, "新按钮从窗口外出发：{dx}");
        assert!(d.step(after(t3, 0.1)));
        assert!(d.drop_hint(after(t3, 0.05)) > 0.5, "融合途中输入框还亮着");
        assert!(d.drawn(after(t3, 0.4)), "墨还在化开");
        let end = after(t3, 2.0);
        assert!(!d.step(end), "融完、滑完");
        assert_eq!(d.slot(end), (0.0, 1.0));
        assert!(!d.drawn(end));
    }

    /// 在别处松手飞回顶栏，快落定时顶栏的按钮淡入接回来；在按钮上松手时随后的点击被吞掉
    #[test]
    fn dropping_elsewhere_flies_back_without_opening_settings() {
        let t0 = silky_flat::now();
        let mut d = BarDrag::new();
        let t1 = hold(&mut d, t0);
        d.move_to(Point::new(Px(400.0), Px(300.0)), Some(input()), None, t1);
        d.move_to(Point::new(Px(975.0), Px(24.0)), Some(input()), None, t1);
        assert_eq!(d.release(Point::new(Px(975.0), Px(24.0)), Some(input()), None, 1000.0, t1), Release::Return);
        assert!(d.take_click(), "拿起来之后的点击不打开设置");
        assert!(!d.take_click(), "只吞一次");
        assert!(d.step(after(t1, 0.1)));
        assert!(d.slot(after(t1, 0.05)).1 < 0.01, "飞回途中顶栏上还空着");
        assert!(d.slot(after(t1, RETURN_SEC - 0.02)).1 > 0.9, "快落定时接回来");
        assert!(!d.step(after(t1, RETURN_SEC + 0.5)));
    }

    /// 拖着那一块往外甩、松手：飞回顶栏接着松手时的速度走（先顺着往外再折回来），不在松手那一帧掉头；
    /// 一路连续，RETURN_SEC 时恰好落在顶栏按钮上。扔进输入框也一样：沉进去那一段接着松手时的速度
    #[test]
    fn releasing_a_moving_block_keeps_its_velocity() {
        for (drop, to_input) in [(Point::new(Px(300.0), Px(500.0)), false), (Point::new(Px(500.0), Px(720.0)), true)] {
            let t0 = silky_flat::now();
            let mut d = BarDrag::new();
            let mut t = hold(&mut d, t0);
            // 光标一路往左下拖，弹簧追着它，松手时那一块还在往左下走
            let frame = 1.0 / 144.0;
            let start = Point::new(Px(970.0), Px(20.0));
            let c = |d: &BarDrag, at: Instant| d.center(at).map(|p| (f32::from(p.x), f32::from(p.y))).unwrap();
            let (mut before, mut at_release) = ((0.0, 0.0), c(&d, t));
            for k in 1..=40 {
                t = after(t, frame);
                let u = k as f32 / 40.0;
                let at = Point::new(start.x + (drop.x - start.x) * u, start.y + (drop.y - start.y) * u);
                d.move_to(at, Some(input()), None, t);
                d.step(t);
                (before, at_release) = (at_release, c(&d, t));
            }
            let vi = ((at_release.0 - before.0) / frame, (at_release.1 - before.1) / frame);
            let want = if to_input { Release::Merge } else { Release::Return };
            // 松手在两帧之间：下一帧那一块照松手前的速度走满一整帧，不是只走松手之后的那一截
            let up = after(t, 0.6 * frame);
            assert_eq!(d.release(drop, Some(input()), None, 1000.0, up), want);
            let c1 = c(&d, after(t, frame));
            let vo = ((c1.0 - at_release.0) / frame, (c1.1 - at_release.1) / frame);
            let c0 = c(&d, up);
            let speed = vi.0.hypot(vi.1);
            assert!(speed > 300.0, "松手时在动：{vi:?}");
            let moved = (c0.0 - at_release.0).hypot(c0.1 - at_release.1);
            assert!((moved - 0.6 * frame * speed).abs() < 0.2 * 0.6 * frame * speed, "松手那一刻在上一帧之后接着走了 {moved}px");
            // 松手前后一帧的速度差在两成以内（以前直接换成曲线的起步速度：往回飞，方向都反了）
            assert!((vo.0 - vi.0).hypot(vo.1 - vi.1) < 0.2 * speed, "{}：松手前 {vi:?}，松手后 {vo:?}", if to_input { "融合" } else { "飞回" });
            let dur = if to_input { ABSORB_SEC } else { RETURN_SEC };
            let end = d.center(after(up, dur)).unwrap();
            if to_input {
                assert!(input().contains(&end), "沉进输入框里：{end:?}");
            } else {
                let g = home().center();
                assert!(f32::from((end.x - g.x).abs()) < 0.01 && f32::from((end.y - g.y).abs()) < 0.01, "落回顶栏：{end:?}");
            }
        }
    }

    fn reply() -> Rect<Px> {
        Rect::new(Point::new(Px(20.0), Px(200.0)), Size::new(Px(700.0), Px(300.0)))
    }

    /// 回复还在写时拖到它上面松手：沉进回复里化掉、交出沉进去的那一点，不化墨、输入框不亮；新按钮照样滑进顶栏
    #[test]
    fn dropping_on_a_live_reply_stops_it() {
        let t0 = silky_flat::now();
        let mut d = BarDrag::new();
        let t1 = hold(&mut d, t0);
        let at = Point::new(Px(300.0), Px(350.0));
        assert!(d.move_to(at, Some(input()), Some(reply()), t1));
        let t2 = after(t1, 0.4);
        d.step(t2);
        assert!(d.over_stop.value(t2) > 0.9 && d.over.value(t2) == 0.0, "悬在回复上：那一块鼓起，输入框不亮");
        let Release::Stop(p) = d.release(at, Some(input()), Some(reply()), 1000.0, t2) else { panic!("该中断") };
        assert!(reply().contains(&p), "沉进回复里：{p:?}");
        assert_eq!(d.drop_hint(after(t2, 0.05)), 0.0, "输入框不亮");
        assert!(d.slot(t2).0 > 39.0, "新按钮从窗口外出发");
        assert!(d.drawn(after(t2, 0.1)));
        let end = after(t2, STOP_SEC + 0.01);
        d.step(end);
        assert!(!d.drawn(end), "化完就收工");
        assert!(!d.step(after(t2, 2.0)));
    }

    /// 没有在写的回复（stop 为 None）时丢在消息上照常飞回；输入框与回复都在时输入框优先
    #[test]
    fn without_a_live_reply_it_flies_back() {
        let t0 = silky_flat::now();
        let mut d = BarDrag::new();
        let t1 = hold(&mut d, t0);
        let at = Point::new(Px(300.0), Px(350.0));
        d.move_to(at, Some(input()), None, t1);
        assert_eq!(d.release(at, Some(input()), None, 1000.0, after(t1, 0.2)), Release::Return);
        let t0 = after(t1, 2.0);
        let mut d = BarDrag::new();
        let t1 = hold(&mut d, t0);
        let both = Rect::new(Point::new(Px(20.0), Px(600.0)), Size::new(Px(700.0), Px(200.0)));
        let at = Point::new(Px(300.0), Px(720.0));
        d.move_to(at, Some(input()), Some(both), t1);
        assert_eq!(d.release(at, Some(input()), Some(both), 1000.0, after(t1, 0.2)), Release::Merge);
    }
}
