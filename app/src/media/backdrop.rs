//! 视觉小说的背景图：导入、读取，以及按显示框裁剪缩放。
//!
//! - 导入：先解码校验（不是图片、解不开的直接拒绝），长边超过 MAX_EDGE 的缩小后重新编码（不透明的存 JPEG，
//!   带透明的存 PNG），否则原样复制。文件放进数据目录 `silky/vn/`：原图之后被挪走、删掉也不受影响；
//! - 显示：整张图在后台转成一份预乘、带 mipmap 的贴图（见 display、Bitmap::mipmapped），按 cover（铺满、居中裁掉多出的部分）贴出来，
//!   缩放在显卡上做：按此刻的缩放挑一级 mipmap 再滤波，大图缩小不起锯齿，拖着窗口改大小也不用在 CPU 上为每种尺寸重缩一份
//!   （4K 的图缩一次要一两百毫秒）。同一个文件用在好几处时共用一份（见 load_display）。
//!   透明部分预先合成到黑底上：背景本来就是纯黑

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::i18n::{tr, trf};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader};
use silky_flat::Bitmap;

/// 存下来的图长边上限：4K 屏全屏也够用。更大的图解码后的内存与缩放耗时都没有意义
pub(crate) const MAX_EDGE: u32 = 4096;
/// 待导入文件的大小上限
const MAX_FILE_BYTES: u64 = 64 << 20;
/// 解码时允许的图片尺寸与内存上限。压缩比极高的图（几十字节的 PNG 就能声称上万像素见方）解码时按声称的尺寸分配内存：
/// 先按图头里的长边拒绝（存下来也只保留 MAX_EDGE，更大的图只是白白占内存、拖慢缩放），解码的总分配也明确封顶
const MAX_DECODE_EDGE: u32 = 16_384;
const MAX_DECODE_ALLOC: u64 = 512 << 20;
/// 缩小后重新编码为 JPEG 时的质量
const JPEG_QUALITY: u8 = 92;

pub(crate) struct Imported {
    /// 复制进数据目录后的路径，写进设置
    pub(crate) path: PathBuf,
    /// 解码结果（已按 MAX_EDGE 限制尺寸），随后直接用于显示，不必再读一遍
    pub(crate) image: Arc<DynamicImage>,
}

/// 大小以实际读到的为准（见 silky_rig::read_limited）：/proc 底下的文件报告大小为 0，读起来却可以没完没了
fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    silky_rig::read_limited(path, MAX_FILE_BYTES, tr("图片"))
}

pub(crate) fn decode(bytes: &[u8]) -> Result<(DynamicImage, ImageFormat), String> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let format = reader.format().ok_or(tr("不是可识别的图片格式（支持 PNG、JPEG、WebP、GIF、BMP）"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let image = reader.decode().map_err(|e| match e {
        image::ImageError::Limits(_) => trf("图片尺寸太大（长边超过 {} 像素）", &[&MAX_DECODE_EDGE]),
        e => trf("图片无法解码：{}", &[&e]),
    })?;
    if image.width() == 0 || image.height() == 0 {
        return Err(tr("图片是空的").into());
    }
    Ok((image, format))
}

/// 长边超过 MAX_EDGE 时等比缩小，返回是否缩小过
pub(crate) fn limit(image: DynamicImage) -> (DynamicImage, bool) {
    if image.width().max(image.height()) <= MAX_EDGE {
        return (image, false);
    }
    (image.resize(MAX_EDGE, MAX_EDGE, FilterType::CatmullRom), true)
}

/// 重新编码：不透明的存 JPEG（体积小、编码快），带透明的存 PNG
fn encode(image: &DynamicImage) -> Result<(&'static str, Vec<u8>), String> {
    let mut out = Vec::new();
    if image.color().has_alpha() {
        image.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).map_err(|e| trf("编码失败：{}", &[&e]))?;
        Ok(("png", out))
    } else {
        DynamicImage::ImageRgb8(image.to_rgb8())
            .write_with_encoder(JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY))
            .map_err(|e| trf("编码失败：{}", &[&e]))?;
        Ok(("jpg", out))
    }
}

/// 导入一张图：解码校验后存成 dir 里的 `<stem>.<扩展名>`。stem 每次都不同（带上时间）：界面不会拿到同名旧文件的缓存，
/// 写到一半失败也不会损坏正在使用的那一张。人物立绘也走这一套（见 cast_import.rs）
pub(crate) fn import_as(src: &Path, dir: &Path, stem: &str) -> Result<Imported, String> {
    let bytes = read_limited(src)?;
    let (image, format) = decode(&bytes)?;
    let (image, resized) = limit(image);
    // 本程序自己能解的格式原样保存；其余（以及缩小过的）重新编码
    let as_is = !resized && matches!(format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif | ImageFormat::Bmp);
    let (ext, data) = if as_is { (format.extensions_str()[0], bytes) } else { encode(&image)? };
    let path = dir.join(format!("{stem}.{ext}"));
    crate::data::store::write_atomic(&path, &data).map_err(|e| trf("保存失败：{}", &[&e]))?;
    Ok(Imported { path, image: Arc::new(image) })
}

/// 导入一张图或一段视频（按扩展名分，视频见 video.rs）：返回的图是图本身或视频的封面
pub(crate) fn import_media(src: &Path, dir: &Path, stem: &str) -> Result<Imported, String> {
    if crate::media::video::is_video(src) {
        crate::media::video::import_as(src, dir, stem)
    } else {
        import_as(src, dir, stem)
    }
}

/// 读入设置里的背景图。解码出来的原图很占内存（4K 的图 30～50 MB）：
/// - 同一张图用在好几个页面时共用一份；
/// - 一次只解一张，免得启动时几张图的解码峰值叠在一起。
pub(crate) fn load(path: &Path) -> Result<Arc<DynamicImage>, String> {
    static DECODED: Mutex<Vec<(PathBuf, Weak<DynamicImage>)>> = Mutex::new(Vec::new());
    let mut decoded = DECODED.lock().unwrap_or_else(PoisonError::into_inner);
    decoded.retain(|(_, w)| w.strong_count() > 0);
    if let Some(image) = decoded.iter().find(|(p, _)| p == path).and_then(|(_, w)| w.upgrade()) {
        return Ok(image);
    }
    // 视频读它的封面（见 video.rs）
    let image = Arc::new(if crate::media::video::is_video(path) { crate::media::video::load_poster(path)? } else { limit(decode_file(path)?).0 });
    decoded.push((path.to_owned(), Arc::downgrade(&image)));
    Ok(image)
}

/// 显示用的贴图：整张图（长边已按 MAX_EDGE 限制），透明部分合成到黑底上，不透明，所以也就是预乘的；
/// 渲染器上传时做 mipmap，各种显示尺寸都用这一份
pub(crate) fn display(image: &DynamicImage) -> Bitmap {
    let mut buf = image.to_rgba8();
    over_black(&mut buf);
    Bitmap::new(buf).opaque().mipmapped()
}

/// 显示用的贴图按文件留着的弱引用：同一张图用在几个页面、设置里的预览时共用一份（内存里一份，显卡上一张贴图）
static DISPLAYED: Mutex<Vec<(PathBuf, Weak<Bitmap>)>> = Mutex::new(Vec::new());

fn displayed(path: &Path) -> Option<Arc<Bitmap>> {
    let mut shown = DISPLAYED.lock().unwrap_or_else(PoisonError::into_inner);
    shown.retain(|(_, w)| w.strong_count() > 0);
    shown.iter().find(|(p, _)| p == path).and_then(|(_, w)| w.upgrade())
}

fn remember(path: &Path, image: Bitmap) -> Arc<Bitmap> {
    let image = Arc::new(image);
    let mut shown = DISPLAYED.lock().unwrap_or_else(PoisonError::into_inner);
    shown.retain(|(p, w)| w.strong_count() > 0 && p != path);
    shown.push((path.to_owned(), Arc::downgrade(&image)));
    image
}

/// 读入 path 显示用的贴图（见 display）。别处正用着同一个文件时直接用那一份
pub(crate) fn load_display(path: &Path) -> Result<Arc<Bitmap>, String> {
    if let Some(image) = displayed(path) {
        return Ok(image);
    }
    let image = display(&*load(path)?);
    Ok(remember(path, image))
}

/// 刚导入、已经解码好的图做成显示用的贴图，登记下来：别处再读这个文件时直接用
pub(crate) fn display_decoded(path: &Path, image: &DynamicImage) -> Arc<Bitmap> {
    remember(path, display(image))
}

/// 透明处原地合成到黑底上
fn over_black(buf: &mut image::RgbaImage) {
    for p in buf.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        let k = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
        *p = [k(p[0]), k(p[1]), k(p[2]), 255];
    }
}

/// 内存里的一张图解码成刚好放进 max_w×max_h 设备像素的贴图（等比，不放大），预览 AI 输出的图片用。
/// 尺寸与解码内存的上限同导入
pub(crate) fn fit_bytes(bytes: &[u8], max_w: u32, max_h: u32) -> Result<Bitmap, String> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(tr("图片太大").into());
    }
    let (image, _) = decode(bytes)?;
    Ok(fit_image(&image, max_w, max_h))
}

/// 解码好的图缩成刚好放进 max_w×max_h 设备像素的贴图（等比，不放大）。附件的缩略图、视频的首帧用
pub(crate) fn fit_image(image: &DynamicImage, max_w: u32, max_h: u32) -> Bitmap {
    let (iw, ih) = (image.width() as f32, image.height() as f32);
    let k = (max_w.max(1) as f32 / iw).min(max_h.max(1) as f32 / ih).min(1.0);
    cover(image, ((iw * k).round() as u32).max(1), ((ih * k).round() as u32).max(1))
}

/// 读入并解码一张图（大小、尺寸按导入时同样的上限校验），不缩放。头像导入也用它（见 avatar.rs）
pub(crate) fn decode_file(path: &Path) -> Result<DynamicImage, String> {
    let bytes = read_limited(path)?;
    Ok(decode(&bytes)?.0)
}

/// 这张图是本程序导入时存下的（在数据目录的 vn 里）：换图或恢复纯黑时可以删掉。别处的文件一律不动
pub(crate) fn owned(path: &Path, dir: &Path) -> bool {
    path.parent() == Some(dir) && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("bg-"))
}

/// cover：源图里与目标同宽高比、尽量大的居中区域 (x, y, w, h)
pub(crate) fn cover_crop(sw: u32, sh: u32, w: u32, h: u32) -> (u32, u32, u32, u32) {
    let (sw_f, sh_f, w_f, h_f) = (f64::from(sw), f64::from(sh), f64::from(w.max(1)), f64::from(h.max(1)));
    if sw_f * h_f > sh_f * w_f {
        let cw = ((sh_f * w_f / h_f).round() as u32).clamp(1, sw);
        ((sw - cw) / 2, 0, cw, sh)
    } else {
        let ch = ((sw_f * h_f / w_f).round() as u32).clamp(1, sh);
        (0, (sh - ch) / 2, sw, ch)
    }
}

/// 把图按 cover 裁剪缩放成 w×h 设备像素，透明处合成到黑底上。只剩一次性的小缩略图用（fit_bytes），
/// 背景图显示用 display
fn cover(image: &DynamicImage, w: u32, h: u32) -> Bitmap {
    let (w, h) = (w.max(1), h.max(1));
    let (x, y, cw, ch) = cover_crop(image.width(), image.height(), w, h);
    // 常见的格式直接在原图上缩放：先裁出一份整图大小的拷贝再缩放的话，内存峰值要多出一张原图
    let scaled = if (cw, ch) == (w, h) {
        image.crop_imm(x, y, cw, ch)
    } else {
        match image {
            DynamicImage::ImageRgb8(b) => DynamicImage::ImageRgb8(imageops::resize(&*b.view(x, y, cw, ch), w, h, FilterType::CatmullRom)),
            DynamicImage::ImageRgba8(b) => DynamicImage::ImageRgba8(imageops::resize(&*b.view(x, y, cw, ch), w, h, FilterType::CatmullRom)),
            other => other.crop_imm(x, y, cw, ch).resize_exact(w, h, FilterType::CatmullRom),
        }
    };
    let mut buf = scaled.into_rgba8();
    over_black(&mut buf);
    Bitmap::new(buf).opaque()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn temp_dir(tag: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("silky-vn-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 同一张图用在好几个页面时解码出来的是同一份；都放掉之后再读才重新解码
    #[test]
    fn loading_the_same_file_shares_the_decoded_image() {
        let dir = temp_dir("share");
        let p = dir.join("a.png");
        RgbImage::from_pixel(4, 2, Rgb([1, 2, 3])).save(&p).unwrap();
        let (a, b) = (load(&p).unwrap(), load(&p).unwrap());
        assert!(Arc::ptr_eq(&a, &b));
        let other = dir.join("b.png");
        RgbImage::from_pixel(4, 2, Rgb([9, 9, 9])).save(&other).unwrap();
        assert!(!Arc::ptr_eq(&a, &load(&other).unwrap()));
        drop((a, b));
        assert_eq!(load(&p).unwrap().width(), 4, "放掉之后还能读");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 在原图上直接缩放（不先拷一份裁切区）与先裁再缩放的结果相同
    #[test]
    fn scaling_in_place_matches_crop_then_resize() {
        let mut src = RgbImage::new(64, 48);
        for (x, y, p) in src.enumerate_pixels_mut() {
            *p = Rgb([(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8]);
        }
        let src = DynamicImage::ImageRgb8(src);
        let (w, h) = (20, 20);
        let (x, y, cw, ch) = cover_crop(src.width(), src.height(), w, h);
        let expect = src.crop_imm(x, y, cw, ch).resize_exact(w, h, FilterType::CatmullRom).into_rgba8();
        let got = cover(&src, w, h);
        let bytes = got.pixels();
        for (a, b) in expect.as_raw().as_chunks::<4>().0.iter().zip(bytes.as_chunks::<4>().0) {
            assert_eq!([a[0], a[1], a[2]], [b[0], b[1], b[2]]);
        }
    }

    /// 显示用的贴图：整张图、合成到黑底上（所以不透明，也就是预乘的）、带 mipmap；同一个文件几处共用一份
    #[test]
    fn display_images_are_whole_shared_and_composited_on_black() {
        let dir = temp_dir("display");
        let p = dir.join("a.png");
        let mut src = RgbaImage::new(3, 2);
        src.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        src.put_pixel(1, 0, Rgba([0, 0, 255, 128]));
        src.save(&p).unwrap();
        let a = load_display(&p).unwrap();
        assert!(Arc::ptr_eq(&a, &load_display(&p).unwrap()), "共用一份");
        assert!(a.is_mipmapped() && a.is_opaque());
        assert_eq!((a.size().width, a.size().height), (3, 2), "不缩放");
        assert_eq!(&a.pixels()[..8], &[255, 0, 0, 255, 0, 0, 128, 255]);
        let imported = display_decoded(&p, &DynamicImage::ImageRgb8(RgbImage::from_pixel(5, 5, Rgb([9, 9, 9]))));
        assert!(Arc::ptr_eq(&imported, &load_display(&p).unwrap()), "刚导入的那份顶替旧的");
        drop((a, imported));
        assert_eq!(load_display(&p).unwrap().size().width, 3, "都放掉之后重新读");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cover_crop_keeps_the_centre_at_target_aspect() {
        assert_eq!(cover_crop(400, 100, 100, 100), (150, 0, 100, 100), "宽图裁两侧");
        assert_eq!(cover_crop(100, 400, 200, 100), (0, 175, 100, 50), "高图裁上下");
        assert_eq!(cover_crop(1920, 1080, 960, 540), (0, 0, 1920, 1080), "同比例不裁");
        let (_, _, w, h) = cover_crop(3, 3, 10_000, 1);
        assert!(w >= 1 && h >= 1);
    }

    #[test]
    fn cover_outputs_composited_on_black() {
        let mut src = RgbaImage::new(2, 1);
        src.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        src.put_pixel(1, 0, Rgba([0, 0, 255, 128]));
        let out = cover(&DynamicImage::ImageRgba8(src), 2, 1);
        assert_eq!(out.size().width, 2);
        assert_eq!(out.pixels(), &[255, 0, 0, 255, 0, 0, 128, 255], "半透明的蓝合成到黑底上");
        let big = cover(&DynamicImage::ImageRgb8(RgbImage::new(64, 16)), 10, 10);
        assert_eq!((big.size().width, big.size().height), (10, 10));
    }

    #[test]
    fn import_copies_valid_images_and_rejects_others() {
        let dir = temp_dir("import");
        let src = dir.join("in.png");
        RgbImage::from_pixel(8, 4, Rgb([10, 20, 30])).save(&src).unwrap();
        let out = dir.join("vn");
        let imp = import_as(&src, &out, "bg-7").unwrap();
        assert_eq!(imp.path, out.join("bg-7.png"));
        assert_eq!(std::fs::read(&imp.path).unwrap(), std::fs::read(&src).unwrap(), "尺寸合适的原样复制");
        assert_eq!((imp.image.width(), imp.image.height()), (8, 4));
        assert!(owned(&imp.path, &out));
        assert!(!owned(&src, &out), "别处的文件不归本程序删");
        assert_eq!(load(&imp.path).unwrap().width(), 8);

        let txt = dir.join("note.png");
        std::fs::write(&txt, b"not an image").unwrap();
        assert!(import_as(&txt, &out, "bg-8").is_err());
        assert!(import_as(&dir.join("missing.png"), &out, "bg-9").is_err());
        assert!(import_as(&dir, &out, "bg-10").is_err(), "目录不是图片");
        assert!(!out.join("bg-8.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 大小声称 0、读起来没完的文件（/proc 底下有这样的）：以实际读到的为准，不把内存读满
    #[cfg(target_os = "linux")]
    #[test]
    fn files_that_report_no_size_are_still_limited() {
        let p = Path::new("/proc/self/pagemap");
        if std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == 0) {
            let _ = read_limited(p).map(|b| assert!(b.len() as u64 <= MAX_FILE_BYTES));
        }
    }

    #[test]
    fn decompression_bombs_are_rejected_before_allocating() {
        // 图头声称 20000×4000 的 PNG：文件几十字节，按声称的尺寸解码要 240 MB（在 image 默认的 512 MB 分配上限以内），
        // 只看图头就按长边拒绝，不去分配
        fn crc32(bytes: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in bytes {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(ty);
            out.extend_from_slice(data);
            let crc = crc32(&out[start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&20_000u32.to_be_bytes());
        ihdr.extend_from_slice(&4_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &[]);
        chunk(&mut png, b"IEND", &[]);
        let dir = temp_dir("bomb");
        let src = dir.join("bomb.png");
        std::fs::write(&src, &png).unwrap();
        let e = import_as(&src, &dir.join("vn"), "bg-1").err().unwrap();
        assert!(e.contains("太大"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_images_are_shrunk_and_reencoded() {
        let dir = temp_dir("big");
        let src = dir.join("wide.png");
        RgbImage::new(MAX_EDGE + 100, 8).save(&src).unwrap();
        let imp = import_as(&src, &dir, "bg-1").unwrap();
        assert_eq!(imp.image.width(), MAX_EDGE);
        assert_eq!(imp.path.extension().unwrap(), "jpg", "不透明的缩小后存 JPEG");
        assert_eq!(load(&imp.path).unwrap().width(), MAX_EDGE);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
