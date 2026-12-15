//! 彩色字形：位图 emoji（CBDT / sbix 里的 PNG、BGRA）与 COLR 的分层轮廓，自己解码、缩放、合成。
//!
//! 位图要从字体里的尺寸（Noto Color Emoji 只有 109 ppem 一档）缩到界面字号，缩小五六倍。
//! 这里把源图看成逐像素的小方块，每个目标像素取它的覆盖范围里的平均（盒式重建 + 按面积积分，放大时换成三角形重建），
//! 在线性光、预乘 alpha 里算，结果按位置精确对齐（位图左上角落在小数位置也一样）。
//! swash 用 Mitchell 核在 sRGB 编码值上算，两遍之间截成 8 位且向下取整（整体偏暗约 1/255），尺寸与位置也是截断取整。

use cosmic_text::skrifa::bitmap::{BitmapData, BitmapFormat, BitmapStrikes, Origin};
use cosmic_text::skrifa::color::{Brush, ColorPainter, CompositeMode, Transform};
use cosmic_text::skrifa::instance::{LocationRef, Size};
use cosmic_text::skrifa::outline::DrawSettings;
use cosmic_text::skrifa::raw::types::BoundingBox;
use cosmic_text::skrifa::raw::TableProvider;
use cosmic_text::skrifa::{FontRef, GlyphId, MetadataProvider};
use std::sync::OnceLock;

use crate::glyph_raster::{Mask, OutlineBuilder};
use crate::typeset::RasterizedGlyph;

/// 解码的位图边长上限（字体里的 emoji 一百来像素，再大就是坏数据）
const MAX_SOURCE: u32 = 1024;

/// sRGB 编码值（0..255）→ 线性光
fn to_linear() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let c = i as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        })
    })
}

fn to_srgb8(l: f32) -> u8 {
    let l = l.clamp(0.0, 1.0);
    let c = if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    (c * 255.0 + 0.5) as u8
}

/// 字体里的彩色位图（CBDT、sbix）缩放到 ppem
pub(crate) fn bitmap_glyph(font: &FontRef, gid: u32, ppem: f32) -> Option<RasterizedGlyph> {
    let strikes = BitmapStrikes::new(font);
    if !matches!(strikes.format(), Some(BitmapFormat::Cbdt | BitmapFormat::Sbix)) {
        return None;
    }
    let g = strikes.glyph_for_size(Size::new(ppem), GlyphId::new(gid))?;
    if g.width == 0 || g.height == 0 || g.width > MAX_SOURCE || g.height > MAX_SOURCE || g.ppem_x <= 0.0 || g.ppem_y <= 0.0 {
        return None;
    }
    let lin = to_linear();
    // 预乘、线性光
    let src: Vec<[f32; 4]> = match g.data {
        BitmapData::Png(bytes) => {
            let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_SOURCE);
            limits.max_image_height = Some(MAX_SOURCE);
            reader.limits(limits);
            let img = reader.decode().ok()?.to_rgba8();
            if img.width() != g.width || img.height() != g.height {
                return None;
            }
            img.pixels()
                .map(|p| {
                    let a = f32::from(p[3]) / 255.0;
                    [lin[p[0] as usize] * a, lin[p[1] as usize] * a, lin[p[2] as usize] * a, a]
                })
                .collect()
        }
        // 已预乘的 sRGB：先除回去再转线性
        BitmapData::Bgra(bytes) => {
            let n = (g.width * g.height) as usize;
            let px = bytes.get(..n * 4)?;
            px.as_chunks::<4>()
                .0
                .iter()
                .map(|p| {
                    let a = f32::from(p[3]) / 255.0;
                    let un = |c: u8| if p[3] == 0 { 0 } else { ((u32::from(c) * 255 + u32::from(p[3]) / 2) / u32::from(p[3])).min(255) as usize };
                    [lin[un(p[2])] * a, lin[un(p[1])] * a, lin[un(p[0])] * a, a]
                })
                .collect()
        }
        BitmapData::Mask(_) => return None,
    };
    let upem = f32::from(font.head().ok()?.units_per_em().max(1));
    let (sx, sy) = (ppem / g.ppem_x, ppem / g.ppem_y);
    let font_scale = ppem / upem;
    // 位图左缘、上缘相对字形原点的位置（设备像素，y 朝下）
    let left = f64::from(g.bearing_x * font_scale + g.inner_bearing_x * sx);
    let top = match g.placement_origin {
        Origin::TopLeft => -f64::from(g.bearing_y * font_scale + g.inner_bearing_y * sy),
        Origin::BottomLeft => -f64::from(g.bearing_y * font_scale + g.inner_bearing_y * sy + g.height as f32 * sy),
    };
    let (x0, y0, w, h, out) = resample(&src, g.width as usize, g.height as usize, f64::from(sx), f64::from(sy), left, top)?;
    let mut data = Vec::with_capacity(w * h * 4);
    for p in &out {
        let a = p[3].clamp(0.0, 1.0);
        if a <= 0.0 {
            data.extend_from_slice(&[0; 4]);
        } else {
            data.extend_from_slice(&[to_srgb8(p[0] / a), to_srgb8(p[1] / a), to_srgb8(p[2] / a), (a * 255.0 + 0.5) as u8]);
        }
    }
    Some(RasterizedGlyph { left: x0, top: -y0, width: w as u32, height: h as u32, data, color: true })
}

/// 一个方向上的重采样权重：目标第 o 格覆盖源坐标 [(o + start − origin)/s, (o + 1 + start − origin)/s]，
/// 源图第 k 格的权重 = 重建核（缩小用盒，放大用三角形）在覆盖范围里的积分 / 范围长度。源图外当作透明
fn weights(n: usize, origin: f64, s: f64, start: i32, count: usize) -> Vec<(usize, SmallW)> {
    // 三角形核 max(0, 1 − |u|) 从 −∞ 到 x 的积分
    let tent_cdf = |x: f64| {
        let x = x.clamp(-1.0, 1.0);
        if x < 0.0 { 0.5 * (1.0 + x) * (1.0 + x) } else { 1.0 - 0.5 * (1.0 - x) * (1.0 - x) }
    };
    (0..count)
        .map(|o| {
            let u0 = (f64::from(start) + o as f64 - origin) / s;
            let u1 = u0 + 1.0 / s;
            let len = u1 - u0;
            let (k0, k1) = if s <= 1.0 { (u0.floor(), u1.ceil()) } else { ((u0 - 0.5).floor(), (u1 + 0.5).ceil()) };
            let (k0, k1) = ((k0.max(0.0)) as usize, (k1.max(0.0) as usize).min(n));
            let mut w = SmallW::new();
            for k in k0..k1 {
                let c = k as f64 + 0.5;
                let v = if s <= 1.0 { (u1.min(c + 0.5) - u0.max(c - 0.5)).max(0.0) } else { tent_cdf(u1 - c) - tent_cdf(u0 - c) };
                w.push((v / len) as f32);
            }
            (k0, w)
        })
        .collect()
}

type SmallW = smallvec::SmallVec<[f32; 16]>;

/// 重采样的结果：(左缘列, 上缘行, 宽, 高, 预乘的线性光像素)
type Resampled = (i32, i32, usize, usize, Vec<[f32; 4]>);

/// 预乘的源图（w × h）铺在设备像素 [left, left + w·sx] × [top, top + h·sy] 上，重采样到整数像素格。
fn resample(src: &[[f32; 4]], w: usize, h: usize, sx: f64, sy: f64, left: f64, top: f64) -> Option<Resampled> {
    let (x0, y0) = (left.floor(), top.floor());
    let (x1, y1) = ((left + w as f64 * sx).ceil(), (top + h as f64 * sy).ceil());
    let (ow, oh) = ((x1 - x0) as usize, (y1 - y0) as usize);
    // 结果每像素 16 字节：封顶 1M 像素（1024² 的 emoji 早就用不上了）
    if ow == 0 || oh == 0 || ow >= 4096 || oh >= 4096 || ow * oh > 1 << 20 {
        return None;
    }
    let wx = weights(w, left, sx, x0 as i32, ow);
    let wy = weights(h, top, sy, y0 as i32, oh);
    // 先横后竖
    let mut tmp = vec![[0f32; 4]; ow * h];
    for r in 0..h {
        let row = &src[r * w..(r + 1) * w];
        for (o, (k0, ws)) in wx.iter().enumerate() {
            let mut acc = [0f32; 4];
            for (i, &wt) in ws.iter().enumerate() {
                let p = row[k0 + i];
                for c in 0..4 {
                    acc[c] += p[c] * wt;
                }
            }
            tmp[r * ow + o] = acc;
        }
    }
    let mut out = vec![[0f32; 4]; ow * oh];
    for (o, (k0, ws)) in wy.iter().enumerate() {
        for x in 0..ow {
            let mut acc = [0f32; 4];
            for (i, &wt) in ws.iter().enumerate() {
                let p = tmp[(k0 + i) * ow + x];
                for c in 0..4 {
                    acc[c] += p[c] * wt;
                }
            }
            out[o * ow + x] = acc;
        }
    }
    Some((x0 as i32, y0 as i32, ow, oh, out))
}

/// COLR 的彩色字形。只画由“轮廓 + 纯色”叠成的（COLRv0 全是这样）；用到渐变、变换、混合模式的 COLRv1 返回 None，
/// 交给平台（见 EmojiRasterizer）或退回普通轮廓
pub(crate) fn colr_glyph(font: &FontRef, gid: u32, ppem: f32, location: LocationRef, overlaps: bool) -> Option<RasterizedGlyph> {
    let glyph = font.color_glyphs().get(GlyphId::new(gid))?;
    let mut rec = Recorder { layers: Vec::new(), clip: None, ok: true };
    glyph.paint(location, &mut rec).ok()?;
    if !rec.ok || rec.layers.is_empty() {
        return None;
    }
    let palettes = font.color_palettes();
    let palette = palettes.get(0);
    let outlines = font.outline_glyphs();
    let settings = || DrawSettings::unhinted(Size::new(ppem), location);
    let masks: Vec<(Mask, [f32; 4])> = rec
        .layers
        .iter()
        .filter_map(|&(g, index, alpha)| {
            let mut b = OutlineBuilder::new(0.0, 0.0);
            outlines.get(g)?.draw(settings(), &mut b).ok()?;
            let m = b.rasterize(overlaps)?;
            // 0xFFFF 是“文字颜色”：缓存的位图与颜色无关，按黑色画
            let c = palette.as_ref().and_then(|p| p.colors().get(usize::from(index)).copied());
            let rgba = c.map_or([0.0, 0.0, 0.0, alpha], |c| {
                [f32::from(c.red) / 255.0, f32::from(c.green) / 255.0, f32::from(c.blue) / 255.0, f32::from(c.alpha) / 255.0 * alpha]
            });
            Some((m, rgba))
        })
        .collect();
    let (l, t, r, b) = masks.iter().fold((i32::MAX, i32::MAX, i32::MIN, i32::MIN), |(l, t, r, b), (m, _)| {
        (l.min(m.left), t.min(-m.top), r.max(m.left + m.width as i32), b.max(-m.top + m.height as i32))
    });
    if r <= l || b <= t || (r - l) >= 4096 || (b - t) >= 4096 || i64::from(r - l) * i64::from(b - t) > 1 << 20 {
        return None;
    }
    let (w, h) = ((r - l) as usize, (b - t) as usize);
    // 按 sRGB 编码值做预乘的“盖在上面”合成（与浏览器画 COLR 的做法一致）
    let mut canvas = vec![[0f32; 4]; w * h];
    for (m, c) in &masks {
        let (ox, oy) = ((m.left - l) as usize, (-m.top - t) as usize);
        for y in 0..m.height as usize {
            for x in 0..m.width as usize {
                let a = f32::from(m.data[y * m.width as usize + x]) / 255.0 * c[3];
                if a > 0.0 {
                    let p = &mut canvas[(oy + y) * w + ox + x];
                    for k in 0..3 {
                        p[k] = c[k] * a + p[k] * (1.0 - a);
                    }
                    p[3] = a + p[3] * (1.0 - a);
                }
            }
        }
    }
    let mut data = Vec::with_capacity(w * h * 4);
    for p in &canvas {
        if p[3] <= 0.0 {
            data.extend_from_slice(&[0; 4]);
        } else {
            let u = |v: f32| ((v / p[3]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            data.extend_from_slice(&[u(p[0]), u(p[1]), u(p[2]), (p[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8]);
        }
    }
    Some(RasterizedGlyph { left: l, top: -t, width: w as u32, height: h as u32, data, color: true })
}

/// 记下每一层（轮廓, 调色板序号, alpha）；碰到不支持的操作就作废
struct Recorder {
    layers: Vec<(GlyphId, u16, f32)>,
    clip: Option<GlyphId>,
    ok: bool,
}

impl ColorPainter for Recorder {
    fn push_transform(&mut self, _: Transform) {
        self.ok = false;
    }

    fn pop_transform(&mut self) {}

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        if self.clip.replace(glyph_id).is_some() {
            self.ok = false;
        }
    }

    fn push_clip_box(&mut self, _: BoundingBox<f32>) {
        // COLRv1 的剪裁框只是包围盒，纯色叠层的字形不受它影响
    }

    fn pop_clip(&mut self) {
        self.clip = None;
    }

    fn fill(&mut self, brush: Brush<'_>) {
        match (brush, self.clip) {
            (Brush::Solid { palette_index, alpha }, Some(g)) => self.layers.push((g, palette_index, alpha)),
            _ => self.ok = false,
        }
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        if mode != CompositeMode::SrcOver {
            self.ok = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_preserves_energy_and_position() {
        // 4×4 的不透明白块缩小一半、放在 (0.5, 0.25)：总量 = 面积 × 缩放²，权重和为 1 的地方是满的
        let src = vec![[1.0f32; 4]; 16];
        let (x0, y0, w, h, out) = resample(&src, 4, 4, 0.5, 0.5, 0.5, 0.25).unwrap();
        assert_eq!((x0, y0, w, h), (0, 0, 3, 3));
        let total: f32 = out.iter().map(|p| p[3]).sum();
        assert!((total - 4.0).abs() < 1e-5, "{total}");
        assert!((out[4][3] - 1.0).abs() < 1e-6, "完全落在图里的像素是满的");
        assert!((out[0][3] - 0.5 * 0.75).abs() < 1e-6, "左上角只盖到一半宽、四分之三高");
    }

    #[test]
    fn upscaling_interpolates_without_ringing() {
        let src = vec![[0.0, 0.0, 0.0, 0.0], [1.0, 1.0, 1.0, 1.0]];
        let (_, _, w, _, out) = resample(&src, 2, 1, 4.0, 1.0, 0.0, 0.0).unwrap();
        assert_eq!(w, 8);
        // 到最后一个源像素的中心（第 6 格）为止单调上升；再往右是图外（透明）的那半格，淡出去
        let a: Vec<f32> = out.iter().map(|p| p[3]).collect();
        assert!(a[..6].windows(2).all(|p| p[1] >= p[0] - 1e-6), "单调：{a:?}");
        assert!(a.iter().all(|&v| (0.0..=1.0 + 1e-6).contains(&v)), "不过冲：{a:?}");
        assert!((a[5] - 0.875).abs() < 1e-6 && a[7] < a[6]);
    }

    #[test]
    fn srgb_round_trips() {
        let lin = to_linear();
        for v in 0..=255u8 {
            assert_eq!(to_srgb8(lin[v as usize]), v);
        }
    }
}
