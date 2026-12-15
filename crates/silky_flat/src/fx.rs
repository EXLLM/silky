//! 交互的过渡：悬停、按下样式与文字替换（SwapText）共用的按时间求值的进度。
//!
//! 进度只取决于此刻距起点的时间，帧来得早晚只影响采样；中途反向时从当前值出发，时长按剩余距离缩短
//! （与 CSS transition 的 reversing shortening 一致），来回快速划过不会先等满一整段再动；速度也接得上（见 ease.rs）

use std::time::Instant;

use crate::color::{Hsl, Srgba};
use crate::ease::{secs, Curve, Track};

/// 缓出：快起、慢慢落定（三次方）
pub fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// 缓入缓出：两头慢、中间快（平滑过渡）
pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 点选时先缩进去，再弹回。尾段把剩下的振幅平滑减到零，宽的亮条也不会在最后一帧跳回原宽。
pub fn press_bounce(t: f32) -> Option<f32> {
    const IN: f32 = 0.1;
    const DEPTH: f32 = 0.08;
    const END: f32 = 0.59;
    const TAIL: f32 = 0.12;

    if !t.is_finite() || t >= END {
        return None;
    }
    if t < IN {
        return Some(1.0 - DEPTH * crate::rise::smootherstep(t / IN));
    }
    let (offset, _) = crate::spring::respond(-DEPTH, 0.0, 20.0, 0.4, t - IN);
    Some(1.0 + offset * crate::rise::smootherstep((END - t) / TAIL))
}

/// 0..1 的进度：retarget 指向 0 或 1，value 按时间求值。中途反向时速度连续（见 ease.rs 的 Track）：
/// 按下又马上松开时按下的样式先顺着走到头再退回去，不是在半路硬折回来
#[derive(Clone, Copy, Debug)]
pub struct Fade {
    track: Track,
}

impl Fade {
    pub const fn rest(v: f32) -> Self {
        Self { track: Track::rest(v) }
    }

    pub fn value(&self, now: Instant) -> f32 {
        self.track.value(secs(now)).clamp(0.0, 1.0)
    }

    pub fn target(&self) -> f32 {
        self.track.target()
    }

    pub fn done(&self, now: Instant) -> bool {
        self.track.done(secs(now))
    }

    /// 离走到目标还有多久（秒），已经到了为 0
    pub fn remaining(&self, now: Instant) -> f32 {
        self.track.remaining(secs(now))
    }

    /// 指向 to：从当前值出发，时长按剩余距离（满程为 1）缩短。走向 1 时用缓出，走回 0 时用缓入缓出（离开比到来柔和）
    pub fn retarget(&mut self, to: f32, now: Instant, dur: f32) {
        if self.track.target() == to {
            return;
        }
        let t = secs(now);
        let curve = if to > self.track.value(t) { Curve::EASE_OUT } else { Curve::EASE_IN_OUT };
        self.track.retarget(to, t, dur, 0.0, curve);
    }

    /// 直接停在 v
    pub fn snap(&mut self, v: f32) {
        *self = Self::rest(v);
    }
}

/// 悬停样式淡入、淡出的时长
pub const HOVER_IN: f32 = 0.14;
pub const HOVER_OUT: f32 = 0.3;
/// 按下样式：按下几乎立刻到位，松开慢慢回去
pub const PRESS_IN: f32 = 0.06;
pub const PRESS_OUT: f32 = 0.34;

/// transition：外观变化过渡的时长
pub const TRANSITION: f32 = 0.28;
/// appear：出现的时长、升起的距离（逻辑像素）与最糊时的 σ
pub const APPEAR: f32 = 0.42;
pub const APPEAR_RISE: f32 = 8.0;
pub const APPEAR_BLUR: f32 = 2.2;
/// smooth_height：高度跟过去的时长
pub const GROW: f32 = 0.36;
/// glide：滑到新位置的时长
pub const GLIDE: f32 = 0.42;

/// 预乘 alpha 插值：透明一端不会混进它那份（往往是黑色的）RGB，淡入时不发灰
pub fn mix_color(a: Hsl, b: Hsl, k: f32) -> Hsl {
    let split = |c: Hsl| {
        let s = Srgba::from(c);
        ([s.r, s.g, s.b], s.a)
    };
    crate::color::mix_premul(a, b, k, split, |[r, g, b], a| Srgba { r, g, b, a }.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::hsl;

    #[test]
    fn press_bounce_dips_overshoots_and_lands_smoothly() {
        assert_eq!(press_bounce(0.0), Some(1.0));
        assert!(press_bounce(0.1).unwrap() < 0.93);
        let peak = (0..60).filter_map(|i| press_bounce(0.1 + i as f32 / 120.0)).fold(0.0_f32, f32::max);
        assert!((1.0..1.04).contains(&peak));
        assert!((press_bounce(0.585).unwrap() - 1.0).abs() < 1e-5);
        assert_eq!(press_bounce(0.59), None);
        assert_eq!(press_bounce(f32::NAN), None);
    }

    #[test]
    fn fade_reverses_from_current_value() {
        let t0 = Instant::now();
        let mut f = Fade::rest(0.0);
        f.retarget(1.0, t0, 1.0);
        let mid = t0 + std::time::Duration::from_millis(300);
        let v = f.value(mid);
        assert!(v > 0.3 && v < 1.0);
        f.retarget(0.0, mid, 1.0);
        assert!((f.value(mid) - v).abs() < 1e-4, "反向不跳变");
        assert!(f.done(mid + std::time::Duration::from_secs_f32(v + 0.01)), "按剩余距离缩短");
        assert_eq!(f.value(mid + std::time::Duration::from_secs(2)), 0.0);
    }

    #[test]
    fn mixing_from_transparent_keeps_hue() {
        let blue = hsl(0.6, 0.8, 0.5, 1.0);
        let m = mix_color(hsl(0.0, 0.0, 0.0, 0.0), blue, 0.5);
        assert!((m.a - 0.5).abs() < 1e-4);
        let (x, y) = (Srgba::from(m), Srgba::from(blue));
        assert!((x.r - y.r).abs() < 1e-3 && (x.b - y.b).abs() < 1e-3, "透明一端的黑色不混进来");
    }
}
