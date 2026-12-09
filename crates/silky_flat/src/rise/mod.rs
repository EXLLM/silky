//! 逐字由虚到实浮现的字：入场、退场的时刻表（layout.rs），每一帧的推进（text.rs），绘制（paint.rs），选中的颜色渐变（select.rs）。

pub mod config;
pub mod constants;
pub mod easing;
pub mod select;

mod text;
mod layout;
mod paint;

pub use config::CharRiseConfig;
pub(crate) use text::{Gauge, Arranged};
pub use text::{LoadFeed, Reveal, RiseCache, RiseText, Ticket};
pub(crate) use layout::Layout;
pub use layout::{completion_cutoff, ordinals_before, ordinals_in, takes_ordinal, unit_of, Unit};

use crate::Hsl;

pub(crate) fn finite_unit(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// 在 sRGB 空间按 t 线性插值两种颜色（含 alpha）。Hsl 直接插值色相会绕色环，灰色（色相无意义）到蓝色会途经杂色
pub fn mix(a: Hsl, b: Hsl, t: f32) -> Hsl {
    let t = finite_unit(t);
    if t == 0.0 {
        return a;
    }
    if t == 1.0 {
        return b;
    }
    let (x, y) = (crate::Srgba::from(a), crate::Srgba::from(b));
    let l = |p: f32, q: f32| p + (q - p) * t;
    Hsl::from(crate::Srgba { r: l(x.r, y.r), g: l(x.g, y.g), b: l(x.b, y.b), a: l(x.a, y.a) })
}

#[inline]
pub fn smootherstep(t: f32) -> f32 {
    let t = finite_unit(t);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}
