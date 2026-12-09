//! 数值求解：滑行与回弹何时撞到边界、屏幕与原始位置之间的换算。

use crate::consts::*;
use crate::motion::spring::{peak_time, respond, Spring};
use crate::util::{edge_resist, edge_resist_inv, rubber};

use super::*;

/// 在条件由假变真的区间内找交接时刻，精度不依赖采样帧长。
pub(super) fn first_true(mut lo: f64, mut hi: f64, pred: impl Fn(f64) -> bool) -> Option<f64> {
    if pred(lo) {
        return Some(lo);
    }
    if !pred(hi) {
        return None;
    }
    for _ in 0..48 {
        if hi - lo <= 1e-7 {
            break;
        }
        let mid = (lo + hi) * 0.5;
        if pred(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(hi)
}

/// 越界弹簧是临界阻尼。速度、加速度各是一次多项式乘同一个正指数，
/// 所以能先定位外向减速的时间窗，再求进入越界区与低速条件的最早时刻。
pub(super) fn glide_handoff(spring: &Spring, from: f64, edge: f32) -> f64 {
    let goal = spring.goal();
    let dir = (goal - edge).signum();
    let until = spring.settle().max(from);
    let (pos, vel) = spring.at(from);
    let side = (pos - goal).signum();
    let near = first_true(from, until, |t| (spring.value(t) - goal) * side <= 2.5).unwrap_or(until);

    let w = f64::from(spring.omega());
    let v = f64::from(vel * dir);
    let d = f64::from((pos - goal) * dir);
    let c = v + w * d;
    let a = -w * (v + c);
    let slope = w * w * c;
    let (mut lo, mut hi) = (0.0_f64, near - from);
    if slope < 0.0 {
        lo = lo.max(-a / slope);
    } else if slope > 0.0 {
        hi = hi.min(-a / slope);
    } else if a > 0.0 {
        return near;
    }
    // v(t) 与 v − ωct 同号，只取向外走的部分。
    if c < 0.0 {
        lo = lo.max(v / (w * c));
    } else if c > 0.0 {
        hi = hi.min(v / (w * c));
    } else if v < 0.0 {
        return near;
    }
    if lo > hi {
        return near;
    }
    first_true(from + lo, from + hi, |t| {
        let (x, v) = spring.at(t);
        (x - edge) * dir > 0.0 && v * dir <= GLIDE_HANDOFF_VEL
    }).unwrap_or(near)
}

/// 在每段单调速度内检查相对位置的峰值，包括帧末之前已经退出边界的短暂接触。
pub(super) fn glide_hits_bottom(spring: &Spring, edge: Edge, from: f64, to: f64) -> Option<f64> {
    let outward = |t| spring.sample(t).0 > edge.at(t);
    let approaching = |t| spring.sample(t).1 > edge.speed;
    if outward(from) && !approaching(from) {
        return None;
    }
    let mut lo = from;
    for hi in spring.velocity_intervals(from, to) {
        let peak = if approaching(lo) && !approaching(hi) { first_true(lo, hi, |t| !approaching(t)).unwrap_or(hi) } else { hi };
        if let Some(hit) = first_true(lo, peak, outward) {
            return Some(hit);
        }
        lo = hi;
    }
    None
}

/// 黏性外冲不足以守住峰值上限时，提高临界阻尼的角频率。
pub(super) fn outward_params(x: f32, v: f32) -> (f32, f32) {
    let room = (BOUNCE_REACH - x).max(1.0);
    if v * outward_gain() > room {
        ((v / (std::f32::consts::E * room)).min(BOUNCE_CATCH_OMEGA_MAX), 1.0)
    } else {
        (BOUNCE_OUT_OMEGA, BOUNCE_OUT_ZETA)
    }
}

/// 外冲段单位入射速度的最大外冲量 g = max_t (e^{r1 t} − e^{r2 t}) / (r1 − r2)：从界上以速度 1 出发、到峰值时走出的距离。
/// 当前参数下 g ≈ 0.033s
#[inline]
pub(super) fn outward_gain() -> f32 {
    let (w, z) = (BOUNCE_OUT_OMEGA, BOUNCE_OUT_ZETA);
    peak_time(0.0, 1.0, w, z).map_or(0.0, |t| respond(0.0, 1.0, w, z, t).0)
}

/// 逻辑越界 → 屏幕越界，返回 (屏幕越界, d屏幕/d逻辑)。只在越界一侧做 rubber 压缩，
/// 界内恒等；rubber 原点斜率为 1，两侧在 0 处一阶连续
#[inline]
pub(super) fn to_screen(over: f32, dir: f32) -> (f32, f32) {
    if over * dir > 0.0 {
        let k = RUBBER_CAP / (RUBBER_CAP + over.abs());
        (rubber(over, RUBBER_CAP), k * k)
    } else {
        (over, 1.0)
    }
}

/// 屏幕越界 → 逻辑越界（rubber 的反函数 x = c·y / (c − |y|)），返回 (逻辑越界, d屏幕/d逻辑)
#[inline]
pub(super) fn from_screen(vis: f32, dir: f32) -> (f32, f32) {
    if vis * dir > 0.0 {
        let y = vis.abs().min(RUBBER_CAP * 0.999);
        let over = RUBBER_CAP * y / (RUBBER_CAP - y);
        let k = RUBBER_CAP / (RUBBER_CAP + over);
        (over.copysign(vis), k * k)
    } else {
        (vis, 1.0)
    }
}

/// 内容坐标 → 手指坐标：界内恒等，越界部分取 edge_resist 的反函数
#[inline]
pub(super) fn to_raw(pos: f32, max: f32) -> f32 {
    let c = pos.clamp(0.0, max);
    c + edge_resist_inv(pos - c, RUBBER_DEPTH)
}

/// 手指坐标 → 内容坐标
#[inline]
pub(super) fn from_raw(raw: f32, max: f32) -> f32 {
    let c = raw.clamp(0.0, max);
    c + edge_resist(raw - c, RUBBER_DEPTH)
}
