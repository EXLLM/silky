pub(crate) use silky_flat::rise::{mix, smootherstep};
#[cfg(test)]
pub(crate) use silky_flat::strs::{squeeze_preedit, utf16_to_utf8_in_str};
pub(crate) use silky_flat::strs::{grapheme_prefix, precut, sanitize_text};
use silky_flat::Hsl;

use crate::consts::RUBBER_GAIN;

#[inline(always)]
fn finite_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
#[inline(always)]
pub(crate) fn alpha_eased(mut c: Hsl, a: f32) -> Hsl {
    let a = finite_unit(a);
    c.a = a * a * (3.0 - 2.0 * a);
    c
}

#[inline(always)]
pub(crate) fn alpha_linear(mut c: Hsl, a: f32) -> Hsl {
    c.a = finite_unit(a);
    c
}

#[inline(always)]
pub(crate) fn snap_px(v: f32, scale: f32) -> f32 {
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    (v * s).round() / s
}

/// 返回 1 - exp(-dt/tau)，防御非法 dt，保证落在 [0, 1]
#[inline]
pub(crate) fn exp_blend(tau: f32, dt: f32) -> f32 {
    if !(dt > 0.0) {
        return 0.0;
    }
    let b = -(-dt / tau.max(1e-5)).exp_m1();
    if b.is_finite() {
        b.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// 越界视觉映射：原点斜率恒为 1、渐近线为 cap。
/// 旧实现 0.55·x·d/(d+0.55|x|) 在原点斜率只有 0.55，惯性内容冲过边界的那一帧
/// 屏幕速度瞬间打 55 折，表现为“撞墙”；斜率为 1 后越界前后屏幕速度连续（C¹）。
/// 拖拽时的 0.55 初始阻力改由 edge_resist 在输入侧提供，手感不变
#[inline(always)]
pub(crate) fn rubber(x: f32, cap: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let c = if cap.is_finite() { cap.max(1e-3) } else { 1e-3 };
    let (xf, cf) = (x as f64, c as f64);
    ((xf * cf) / (cf + xf.abs())) as f32
}

/// 越界输入阻尼的闭式积分。旧实现逐事件用 d/(1+2.2|o|/D) 做显式欧拉：
/// 1) 阻力只取事件起点的越界量，往外拉再推回同样距离会残留数像素（滞回）；
/// 2) 单个大事件从界内跨越边界时整段不受阻力，一帧直接冲到 OVER_MAX。
///
/// 这里把 GAIN·dr = (1 + 2.2|o|/D)·do 精确积分为 r ↔ o 的一一映射：
/// GAIN·|r| = |o| + 1.1·o²/D，o = 2s / (1 + √(1 + 4.4s/D))，s = GAIN·|r|（有理化形式，小量无相消误差）
#[inline]
pub(crate) fn edge_resist(r: f32, depth: f32) -> f32 {
    if !r.is_finite() {
        return 0.0;
    }
    let d = f64::from(depth.max(1e-3));
    let s = f64::from(RUBBER_GAIN) * f64::from(r.abs());
    let o = 2.0 * s / (1.0 + (1.0 + 4.4 * s / d).sqrt());
    (o as f32).copysign(r)
}

/// edge_resist 的反函数：越界量 → 等效手指位移
#[inline]
pub(crate) fn edge_resist_inv(o: f32, depth: f32) -> f32 {
    if !o.is_finite() {
        return 0.0;
    }
    let d = depth.max(1e-3);
    (o + 1.1 * o * o.abs() / d) / RUBBER_GAIN
}

#[inline(always)]
pub(crate) fn overshoot(pos: f32, max: f32) -> f32 {
    if pos < 0.0 {
        pos
    } else if pos > max {
        pos - max
    } else {
        0.0
    }
}

#[inline]
pub(crate) fn lower_bound(n: usize, mut pred: impl FnMut(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if pred(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}
