//! 头像：导入、读取，以及按显示尺寸画好的贴图。
//!
//! - 导入：解码校验后裁成居中的正方形、缩到 STORE_EDGE 以内存成 PNG，放进数据目录 `silky/avatars/`；
//! - 显示：按头像此刻的设备像素尺寸裁剪缩放，再按形状（圆形 / 圆角方形）抠出抗锯齿的边缘。
//!   没有导入图片时画内置的默认头像：渐变底色上一个白色图案（助手是四角星，用户是半身像）；
//! - 入场的光圈与缩放直接拿清晰的一份画（见 view/chat/profile.rs 的 paint_iris），不用预先画别的版本

use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, Rgba32FImage, RgbaImage};

use crate::data::store::AvatarShape;
use crate::i18n::trf;
use crate::media::backdrop;
use crate::text::message::Role;

/// 存下来的头像边长上限
const STORE_EDGE: u32 = 512;
/// 圆角方形的圆角半径占边长的比例
pub(crate) const ROUNDED: f32 = 0.26;
/// 抗锯齿：每个像素按 SS×SS 个采样点估算覆盖率
const SS: u32 = 4;

/// 按角色取下标：0 = 用户，1 = 助手
pub(crate) fn slot(role: Role) -> usize {
    match role {
        Role::User => 0,
        Role::Assistant => 1,
    }
}

/// 存成的文件名前缀（slot 的顺序）
const PREFIX: [&str; 2] = ["user-", "bot-"];

/// 导入一张头像：解码校验，裁成居中的正方形、缩到 STORE_EDGE 以内，存成 dir 里的 `<user|bot>-<stamp>.png`
/// （每次导入都是新文件名：界面不会拿到同名旧文件的缓存，写到一半失败也不会损坏正在使用的那一张）
pub(crate) fn import(src: &Path, dir: &Path, role: Role, stamp: u64) -> Result<(PathBuf, Arc<DynamicImage>), String> {
    let image = backdrop::decode_file(src)?;
    let (x, y, w, h) = backdrop::cover_crop(image.width(), image.height(), 1, 1);
    let mut square = image.crop_imm(x, y, w, h);
    if square.width() > STORE_EDGE {
        square = square.resize_exact(STORE_EDGE, STORE_EDGE, FilterType::Lanczos3);
    }
    let square = DynamicImage::ImageRgba8(square.into_rgba8());
    let mut data = Vec::new();
    square.write_to(&mut std::io::Cursor::new(&mut data), ImageFormat::Png).map_err(|e| trf("编码失败：{}", &[&e]))?;
    let path = dir.join(format!("{}{stamp}.png", PREFIX[slot(role)]));
    crate::data::store::write_atomic(&path, &data).map_err(|e| trf("保存失败：{}", &[&e]))?;
    Ok((path, Arc::new(square)))
}

/// 启动时读入设置里的头像
pub(crate) fn load(path: &Path) -> Result<Arc<DynamicImage>, String> {
    backdrop::decode_file(path).map(Arc::new)
}

/// 这张图是本程序导入时存下的（在数据目录的 avatars 里）：换头像或恢复默认时可以删掉。别处的文件一律不动
pub(crate) fn owned(path: &Path, dir: &Path) -> bool {
    path.parent() == Some(dir)
        && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| PREFIX.iter().any(|p| n.starts_with(p)))
}

pub(crate) struct Art {
    /// 清晰的一份，(edge + 2·留边)² 设备像素（RGBA，不预乘）。四周的透明留边让图片四边形的边缘落在透明处：
    /// 亚像素位置上线性采样、入场的光圈遮罩都不会切出一道硬边
    pub(crate) sharp: RgbaImage,
}

/// 画好 edge×edge 设备像素的头像。src 为 None 时画默认头像；sf 为窗口缩放比
pub(crate) fn render(src: Option<&DynamicImage>, role: Role, shape: AvatarShape, edge: u32, sf: f32) -> Art {
    let edge = edge.max(1);
    let base = match src {
        Some(image) => from_image(image, shape, edge),
        None => default_art(role, shape, edge),
    };
    let pad = SHARP_PAD_DEV.max((sf * SHARP_PAD_DEV as f32).ceil() as u32);
    Art { sharp: to_straight(&padded(&base, pad)) }
}

/// 清晰的一份四周留出的透明边（设备像素，按缩放比放大）：头像缩放入场时贴图按双线性取样，
/// 贴图紧贴图集里的格子边缘时会取到相邻格子的像素，外圈闪出细线
const SHARP_PAD_DEV: u32 = 2;

fn padded(base: &Rgba32FImage, pad: u32) -> Rgba32FImage {
    let n = base.width() + 2 * pad;
    let mut canvas = Rgba32FImage::new(n, base.height() + 2 * pad);
    image::imageops::replace(&mut canvas, base, i64::from(pad), i64::from(pad));
    canvas
}

/// 形状在 [-1, 1]² 里的点 (u, v) 处是否在内
fn inside(shape: AvatarShape, u: f32, v: f32) -> bool {
    match shape {
        AvatarShape::Circle => u * u + v * v <= 1.0,
        AvatarShape::Rounded => {
            let r = ROUNDED * 2.0;
            let (qx, qy) = ((u.abs() - (1.0 - r)).max(0.0), (v.abs() - (1.0 - r)).max(0.0));
            u.abs() <= 1.0 && v.abs() <= 1.0 && qx * qx + qy * qy <= r * r
        }
    }
}

/// 第 (x, y) 个像素里各采样点的 [-1, 1]² 坐标
fn samples(x: u32, y: u32, edge: u32) -> impl Iterator<Item = (f32, f32)> {
    let n = edge as f32;
    (0..SS * SS).map(move |k| {
        let (sx, sy) = ((k % SS) as f32 + 0.5, (k / SS) as f32 + 0.5);
        let u = (x as f32 + sx / SS as f32) / n * 2.0 - 1.0;
        let v = (y as f32 + sy / SS as f32) / n * 2.0 - 1.0;
        (u, v)
    })
}

/// 形状在这个像素里的覆盖率
fn coverage(shape: AvatarShape, x: u32, y: u32, edge: u32) -> f32 {
    samples(x, y, edge).filter(|&(u, v)| inside(shape, u, v)).count() as f32 / (SS * SS) as f32
}

/// 导入的图片：裁成居中的正方形，预乘 alpha 后缩放（透明像素的颜色不渗进边缘），再按形状抠出边缘
fn from_image(image: &DynamicImage, shape: AvatarShape, edge: u32) -> Rgba32FImage {
    let (x, y, w, h) = backdrop::cover_crop(image.width(), image.height(), 1, 1);
    let mut buf = image.crop_imm(x, y, w, h).into_rgba32f();
    for p in buf.pixels_mut() {
        let a = p[3];
        p[0] *= a;
        p[1] *= a;
        p[2] *= a;
    }
    let filter = if edge < buf.width() / 2 { FilterType::Triangle } else { FilterType::CatmullRom };
    let mut out = if buf.width() == edge { buf } else { image::imageops::resize(&buf, edge, edge, filter) };
    for (x, y, p) in out.enumerate_pixels_mut() {
        let a = p[3].clamp(0.0, 1.0);
        let k = coverage(shape, x, y, edge);
        for c in 0..3 {
            p[c] = p[c].clamp(0.0, a) * k;
        }
        p[3] = a * k;
    }
    out
}

/// 默认头像的图案在 (u, v) 处是否有墨
fn glyph(role: Role, u: f32, v: f32) -> bool {
    match role {
        // 四角星：|x|^p + |y|^p ≤ r^p，p < 1 时四条边向内凹，四个角拉成尖
        Role::Assistant => {
            let star = |cx: f32, cy: f32, r: f32| {
                const P: f32 = 0.72;
                ((u - cx).abs() / r).powf(P) + ((v - cy).abs() / r).powf(P) <= 1.0
            };
            star(-0.06, 0.06, 0.58) || star(0.46, -0.44, 0.2)
        }
        // 半身像：圆脑袋 + 被形状裁掉下半截的椭圆肩膀
        Role::User => {
            let head = u * u + (v + 0.2) * (v + 0.2) <= 0.25 * 0.25;
            let body = (u / 0.58).powi(2) + ((v - 0.76) / 0.46).powi(2) <= 1.0;
            head || body
        }
    }
}

/// 默认头像的渐变底色：左上角到右下角
fn gradient(role: Role) -> ([f32; 3], [f32; 3]) {
    let c = |hex: u32| [((hex >> 16) & 0xff) as f32 / 255.0, ((hex >> 8) & 0xff) as f32 / 255.0, (hex & 0xff) as f32 / 255.0];
    match role {
        Role::Assistant => (c(0x818cf8), c(0x2563eb)),
        Role::User => (c(0x5eead4), c(0x0d9488)),
    }
}

fn default_art(role: Role, shape: AvatarShape, edge: u32) -> Rgba32FImage {
    let (from, to) = gradient(role);
    Rgba32FImage::from_fn(edge, edge, |x, y| {
        let (mut fill, mut ink) = (0u32, 0u32);
        for (u, v) in samples(x, y, edge) {
            if inside(shape, u, v) {
                fill += 1;
                ink += u32::from(glyph(role, u, v));
            }
        }
        let n = (SS * SS) as f32;
        let (a, g) = (fill as f32 / n, ink as f32 / n);
        let t = ((x as f32 + y as f32) / (2.0 * edge as f32)).clamp(0.0, 1.0);
        // 预乘：底色按覆盖率，白色图案按自身覆盖率盖在上面
        let base = |c: usize| (from[c] + (to[c] - from[c]) * t) * (a - g) + 0.96 * g;
        image::Rgba([base(0), base(1), base(2), a])
    })
}

/// 透明像素的颜色向外延伸这么多圈：贴图缩放、落在半像素上时按双线性取样，取到的透明邻居要和边缘同色
const BLEED_PASSES: usize = 3;

/// 预乘的浮点 RGBA 转成界面贴图（Bitmap）用的 8 位 RGBA（不预乘）。
/// 贴图不预乘，取样时颜色与 alpha 分开插值：透明像素若是黑色，边缘会混进黑色，头像缩放、移动时外圈闪出一道黑线。
/// 这里把边缘的颜色向外延伸到透明像素里（alpha 仍为 0）
fn to_straight(buf: &Rgba32FImage) -> RgbaImage {
    let mut out = RgbaImage::from_fn(buf.width(), buf.height(), |x, y| {
        let p = buf.get_pixel(x, y);
        let a = p[3].clamp(0.0, 1.0);
        if a <= 0.5 / 255.0 {
            return image::Rgba([0, 0, 0, 0]);
        }
        let un = |c: f32| ((c / a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        image::Rgba([un(p[0]), un(p[1]), un(p[2]), (a * 255.0 + 0.5) as u8])
    });
    bleed(&mut out);
    out
}

fn bleed(img: &mut RgbaImage) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let mut filled: Vec<bool> = img.pixels().map(|p| p[3] > 0).collect();
    for _ in 0..BLEED_PASSES {
        let mut next = filled.clone();
        let mut changed = Vec::new();
        for y in 0..h {
            for x in 0..w {
                if filled[(y * w + x) as usize] {
                    continue;
                }
                let (mut acc, mut n) = ([0u32; 3], 0u32);
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                    let (sx, sy) = (x + dx, y + dy);
                    if sx < 0 || sy < 0 || sx >= w || sy >= h || !filled[(sy * w + sx) as usize] {
                        continue;
                    }
                    let q = img.get_pixel(sx as u32, sy as u32);
                    for c in 0..3 {
                        acc[c] += u32::from(q[c]);
                    }
                    n += 1;
                }
                if n > 0 {
                    changed.push((x as u32, y as u32, acc.map(|v| (v / n) as u8)));
                    next[(y * w + x) as usize] = true;
                }
            }
        }
        if changed.is_empty() {
            break;
        }
        for (x, y, [r, g, b]) in changed {
            img.put_pixel(x, y, image::Rgba([r, g, b, 0]));
        }
        filled = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 圆形头像的四角透明、中心不透明；清晰的一份四周留出透明边
    #[test]
    fn default_art_is_masked() {
        let art = render(None, Role::Assistant, AvatarShape::Circle, 32, 1.0);
        let pad = SHARP_PAD_DEV;
        assert_eq!(art.sharp.dimensions(), (32 + 2 * pad, 32 + 2 * pad));
        assert_eq!(art.sharp.get_pixel(0, 0)[3], 0);
        assert_eq!(art.sharp.get_pixel(pad, pad)[3], 0, "圆形的角是透明的");
        assert_eq!(art.sharp.get_pixel(16 + pad, 16 + pad)[3], 255);
        // 圆角方形的角比圆形实
        let rounded = render(None, Role::User, AvatarShape::Rounded, 32, 1.0);
        assert!(rounded.sharp.get_pixel(3 + pad, 3 + pad)[3] > art.sharp.get_pixel(3 + pad, 3 + pad)[3]);
    }

    /// 带透明的图缩放后边缘不发黑：完全透明的像素颜色不渗进来
    #[test]
    fn imported_images_keep_clean_edges() {
        let mut src = RgbaImage::from_pixel(64, 40, image::Rgba([255, 255, 255, 255]));
        for x in 0..32 {
            for y in 0..40 {
                src.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
            }
        }
        let art = render(Some(&DynamicImage::ImageRgba8(src)), Role::User, AvatarShape::Rounded, 20, 1.0);
        for p in art.sharp.pixels().filter(|p| p[3] > 0) {
            assert!(p[0] > 200 && p[1] > 200 && p[2] > 200, "{p:?}");
        }
    }

    /// 导入的图裁成居中的正方形、超出上限的缩小，存成本程序认得的文件名；不是图片的文件被拒绝
    #[test]
    fn import_crops_to_a_square() {
        let dir = std::env::temp_dir().join(format!("silky-avatar-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("wide.png");
        RgbaImage::from_pixel(900, 600, image::Rgba([10, 20, 30, 255])).save(&src).unwrap();
        let (path, image) = import(&src, &dir, Role::Assistant, 7).unwrap();
        assert_eq!((image.width(), image.height()), (STORE_EDGE, STORE_EDGE));
        assert!(owned(&path, &dir) && path.exists());
        assert_eq!(load(&path).unwrap().width(), STORE_EDGE);
        let junk = dir.join("junk.png");
        std::fs::write(&junk, b"not an image").unwrap();
        assert!(import(&junk, &dir, Role::User, 8).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn owned_only_matches_imported_avatars() {
        let dir = Path::new("/tmp/avatars");
        assert!(owned(&dir.join("bot-12.png"), dir));
        assert!(owned(&dir.join("user-12.png"), dir));
        assert!(!owned(&dir.join("photo.png"), dir));
        assert!(!owned(Path::new("/home/me/bot-1.png"), dir));
    }
}
