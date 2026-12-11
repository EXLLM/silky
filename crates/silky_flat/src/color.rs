//! 颜色：HSLA（界面里多数颜色的表示）与 RGBA（渲染器用的形式，gamma 编码、非预乘）

use std::hash::{Hash, Hasher};

use crate::pane::fast_floor;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Srgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

/// 0xRRGGBB
pub fn hex_rgb(hex: u32) -> Srgba {
    let [_, r, g, b] = hex.to_be_bytes();
    Srgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
}

impl Srgba {
    pub fn to_array(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Hsl {
    /// 色相 0..1
    pub h: f32,
    pub s: f32,
    pub l: f32,
    pub a: f32,
}

pub fn hsl(h: f32, s: f32, l: f32, a: f32) -> Hsl {
    Hsl { h: h.rem_euclid(1.0), s: s.clamp(0.0, 1.0), l: l.clamp(0.0, 1.0), a: a.clamp(0.0, 1.0) }
}

impl Hsl {
    pub const BLACK: Hsl = Hsl { h: 0.0, s: 0.0, l: 0.0, a: 1.0 };
    /// 全透明（黑）
    pub const CLEAR: Hsl = Hsl { h: 0.0, s: 0.0, l: 0.0, a: 0.0 };
}

impl Eq for Hsl {}
impl Hash for Hsl {
    fn hash<H: Hasher>(&self, state: &mut H) {
        [self.h, self.s, self.l, self.a].map(f32::to_bits).hash(state);
    }
}

impl Hsl {
    /// 不透明度乘以 factor
    pub fn mul_alpha(self, factor: f32) -> Self {
        Self { a: self.a * factor.clamp(0.0, 1.0), ..self }
    }
    /// 不透明度换成 a
    pub fn alpha(self, a: f32) -> Self {
        Self { a: a.clamp(0.0, 1.0), ..self }
    }
    pub fn is_transparent(&self) -> bool {
        self.a <= 0.0
    }
    pub fn is_opaque(&self) -> bool {
        self.a >= 1.0
    }
}

impl From<Hsl> for Srgba {
    fn from(c: Hsl) -> Srgba {
        // 取余用 floor 算：f32 的 % 是一次 fmodf 调用，每个字形都要转一次颜色
        let (h, s, l) = ((c.h - fast_floor(c.h)) * 6.0, c.s, c.l);
        let chroma = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let x = chroma * (1.0 - (h - 2.0 * fast_floor(h * 0.5) - 1.0).abs());
        let m = l - chroma / 2.0;
        let (r, g, b) = match h as u32 {
            0 => (chroma, x, 0.0),
            1 => (x, chroma, 0.0),
            2 => (0.0, chroma, x),
            3 => (0.0, x, chroma),
            4 => (x, 0.0, chroma),
            _ => (chroma, 0.0, x),
        };
        Srgba { r: r + m, g: g + m, b: b + m, a: c.a }
    }
}

impl From<Srgba> for Hsl {
    fn from(c: Srgba) -> Hsl {
        let (r, g, b) = (c.r, c.g, c.b);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) / 2.0;
        let d = max - min;
        if d <= f32::EPSILON {
            return Hsl { h: 0.0, s: 0.0, l, a: c.a };
        }
        let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
        let h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        Hsl { h: h / 6.0, s, l, a: c.a }
    }
}

/// OKLab（感知均匀）：在里面走直线，亮度均匀地变，中途不发灰、不发暗。sRGB 里插值红到绿要过一段土褐色
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Oklab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
    pub alpha: f32,
}

fn decode(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn encode(l: f32) -> f32 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

impl From<Srgba> for Oklab {
    fn from(c: Srgba) -> Oklab {
        let (r, g, b) = (decode(c.r), decode(c.g), decode(c.b));
        let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        Oklab {
            l: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
            alpha: c.a,
        }
    }
}

impl From<Oklab> for Srgba {
    /// 色域外的按通道夹回去
    fn from(c: Oklab) -> Srgba {
        let l = (c.l + 0.396_337_78 * c.a + 0.215_803_76 * c.b).powi(3);
        let m = (c.l - 0.105_561_346 * c.a - 0.063_854_17 * c.b).powi(3);
        let s = (c.l - 0.089_484_18 * c.a - 1.291_485_5 * c.b).powi(3);
        Srgba {
            r: encode(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
            g: encode(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s),
            b: encode(-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s),
            a: c.alpha.clamp(0.0, 1.0),
        }
    }
}

/// 在 OKLab 里从 a 走到 b（k 为 0..1），透明度按预乘算（同 fx::mix_color）
pub fn mix_oklab(a: Hsl, b: Hsl, k: f32) -> Hsl {
    let split = |c: Hsl| {
        let o = Oklab::from(Srgba::from(c));
        ([o.l, o.a, o.b], o.alpha)
    };
    mix_premul(a, b, k, split, |[l, a, b], alpha| Srgba::from(Oklab { l, a, b, alpha }).into())
}

/// 预乘 alpha 插值，三个通道在 split 给的颜色空间里走：透明一端不会混进它那份（往往是黑色的）颜色，淡入时不发灰
#[inline]
pub(crate) fn mix_premul(a: Hsl, b: Hsl, k: f32, split: impl Fn(Hsl) -> ([f32; 3], f32), join: impl Fn([f32; 3], f32) -> Hsl) -> Hsl {
    if k <= 0.0 {
        return a;
    }
    if k >= 1.0 {
        return b;
    }
    let ((x, xa), (y, ya)) = (split(a), split(b));
    let alpha = xa + (ya - xa) * k;
    if alpha <= 1e-6 {
        return Hsl { a: 0.0, ..b };
    }
    let ch = |i: usize| (x[i] * xa + (y[i] * ya - x[i] * xa) * k) / alpha;
    join([ch(0), ch(1), ch(2)], alpha)
}

/// 填充：纯色或两色线性渐变
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fill {
    Solid(Hsl),
    /// 角度（度，CSS 的方向：0 朝上、90 朝右）与两个色标：颜色、在渐变线上的位置（0..1）
    Linear { angle: f32, stops: [(Hsl, f32); 2] },
}

impl Fill {
    pub fn solid(color: impl Into<Hsl>) -> Self {
        Fill::Solid(color.into())
    }
    pub fn linear(angle: f32, stops: [(Hsl, f32); 2]) -> Self {
        Fill::Linear { angle, stops }
    }
    pub fn is_transparent(&self) -> bool {
        match *self {
            Fill::Solid(c) => c.a <= 0.0,
            Fill::Linear { stops, .. } => stops.iter().all(|(c, _)| c.a <= 0.0),
        }
    }
    /// 纯色时的颜色
    pub fn color(&self) -> Option<Hsl> {
        match *self {
            Fill::Solid(c) => Some(c),
            Fill::Linear { .. } => None,
        }
    }
}

impl Default for Fill {
    fn default() -> Self {
        Fill::Solid(Hsl::CLEAR)
    }
}

impl From<Hsl> for Fill {
    fn from(c: Hsl) -> Self {
        Fill::Solid(c)
    }
}
impl From<Srgba> for Fill {
    fn from(c: Srgba) -> Self {
        Fill::Solid(c.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsl_rgb_round_trip() {
        for hex in [0x2563eb, 0xdc2626, 0x94a3b8, 0x0f172a, 0xffffff, 0x000000] {
            let c = hex_rgb(hex);
            let back: Srgba = Hsl::from(c).into();
            assert!((c.r - back.r).abs() < 1e-4 && (c.g - back.g).abs() < 1e-4 && (c.b - back.b).abs() < 1e-4, "{hex:06x}");
        }
    }

    #[test]
    fn oklab_round_trip_and_white() {
        let w = Oklab::from(hex_rgb(0xffffff));
        assert!((w.l - 1.0).abs() < 1e-3 && w.a.abs() < 1e-3 && w.b.abs() < 1e-3, "{w:?}");
        for hex in [0x2563eb, 0xdc2626, 0x94a3b8, 0x0f172a, 0x16a34a] {
            let c = hex_rgb(hex);
            let back = Srgba::from(Oklab::from(c));
            assert!((c.r - back.r).abs() < 1e-3 && (c.g - back.g).abs() < 1e-3 && (c.b - back.b).abs() < 1e-3, "{hex:06x}");
        }
    }

    /// 红到绿的半路：sRGB 里是发暗的土褐色，OKLab 里亮度在两端之间
    #[test]
    fn oklab_midpoint_keeps_lightness() {
        let (r, g) = (Hsl::from(hex_rgb(0xdc2626)), Hsl::from(hex_rgb(0x16a34a)));
        let mid = Oklab::from(Srgba::from(mix_oklab(r, g, 0.5))).l;
        let (lr, lg) = (Oklab::from(Srgba::from(r)).l, Oklab::from(Srgba::from(g)).l);
        assert!(mid > lr.min(lg) - 1e-3, "{mid} vs {lr} {lg}");
    }
}
