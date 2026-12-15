//! Android 的字体：fontdb 不认识 Android 的字体目录，这里自己找出系统字体文件，
//! 逐个内存映射后交给文字系统（不复制，只有整形、栅格化真正读到的页才驻留内存）。
//!
//! 文件清单先问系统（ASystemFontIterator，按系统现行的字体配置）：Android 12 起 emoji 等字体会随系统组件更新，
//! 新版放在 /data/fonts 下，只扫 /system/fonts 拿到的是出厂的旧版，新 emoji 成了缺字方框；厂商字体也可能在别的目录。
//! 再扫一遍字体目录补上清单里没有的文件（文件名相同的不要：那是被更新替换掉的旧版）。
//!
//! Android 13 起系统 emoji 字体是只有 COLRv1 矢量字形的 NotoColorEmoji：自己只画彩色位图与 COLRv0（glyph_color.rs），
//! 这种字形由 Java 端的系统画布画（见 EmojiRasterizer）

use std::collections::HashSet;
use std::ffi::{CStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use super::ndk;
use crate::typeset::{FontSources, RasterizedGlyph};

const FONT_DIRS: &[&str] = &["/system/fonts", "/product/fonts"];

/// system-ui 解析成的字体族
pub(crate) const SYSTEM_UI_FAMILY: &str = "Roboto";

fn is_font_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc"))
}

/// 系统字体配置里的字体文件（去重，按清单的顺序）
fn system_font_files() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    // SAFETY: API 29 起都有（最低支持的版本）；每个 AFont 用完即关，迭代器最后关掉。路径在 AFont 关掉之前复制出来
    unsafe {
        let it = ndk::ASystemFontIterator_open();
        if it.is_null() {
            return out;
        }
        loop {
            let font = ndk::ASystemFontIterator_next(it);
            if font.is_null() {
                break;
            }
            let raw = ndk::AFont_getFontFilePath(font);
            if !raw.is_null() {
                let path = PathBuf::from(CStr::from_ptr(raw).to_string_lossy().into_owned());
                if seen.insert(path.clone()) {
                    out.push(path);
                }
            }
            ndk::AFont_close(font);
        }
        ndk::ASystemFontIterator_close(it);
    }
    out
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or_default()
}

pub(crate) fn sources(locale: &str) -> FontSources {
    let started = Instant::now();
    let listed = system_font_files();
    let names: HashSet<OsString> = listed.iter().filter_map(|p| p.file_name().map(ToOwned::to_owned)).collect();
    let mut files: Vec<(bool, PathBuf)> = listed.into_iter().map(|p| (true, p)).collect();
    for dir in FONT_DIRS {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_font_file(&path) && path.file_name().is_some_and(|n| !names.contains(n)) {
                files.push((false, path));
            }
        }
    }
    // 回退时排在前面的字体优先：主力字体族先登记；同一族名的新旧两份，系统清单里的（更新过的）在前
    files.sort_by_cached_key(|(listed, path)| {
        let name = file_name(path);
        let rank = if name.starts_with("Roboto") {
            0
        } else if name.starts_with("NotoSansCJK") {
            1
        } else if name.contains("Emoji") {
            2
        } else {
            3
        };
        (rank, !listed, name.to_owned())
    });
    let mapped: Vec<(&Path, &'static [u8])> = files.iter().filter_map(|(_, p)| map_file(p).map(|d| (p.as_path(), d))).collect();
    // 只有 COLRv1 的字体：按映射的起始地址认（整形、栅格化拿到的字体数据就是这份映射）
    let colr: Vec<(usize, String)> = mapped.iter().filter(|(_, d)| is_colr_only(d)).map(|(p, d)| (d.as_ptr() as usize, p.to_string_lossy().into_owned())).collect();
    let emoji_colr = colr.iter().any(|(_, p)| file_name(Path::new(p)).starts_with("NotoColorEmoji"));
    let data: Vec<Arc<dyn AsRef<[u8]> + Send + Sync>> = mapped
        .iter()
        // 旧的位图版与它同一个族名：两份都登记的话，整形可能从任一份取字形号，而平台总是按 COLRv1 那份画
        .filter(|(p, _)| !emoji_colr || !file_name(p).starts_with("NotoColorEmojiLegacy"))
        .map(|(_, d)| Arc::new(*d) as Arc<dyn AsRef<[u8]> + Send + Sync>)
        .collect();
    log::info!("{} 个系统字体文件，用时 {:?}", data.len(), started.elapsed());
    let emoji_rasterizer = (!colr.is_empty()).then(|| {
        for (_, path) in &colr {
            log::info!("字体 {path} 只有 COLRv1：交给系统画");
        }
        Arc::new(move |font: &[u8], glyph: u32, size_px: f32| -> Option<RasterizedGlyph> {
            let (_, path) = colr.iter().find(|(at, _)| *at == font.as_ptr() as usize)?;
            let (left, top, w, h, argb) = super::platform::java()?.rasterize_emoji(path, glyph, size_px)?;
            // Java 的 ARGB（非预乘）→ RGBA；前 4 个元素为包围盒，之后为像素
            let pixels = &argb[4..];
            let mut data = Vec::with_capacity(pixels.len() * 4);
            for &c in pixels {
                let c = c as u32;
                data.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8]);
            }
            Some(RasterizedGlyph { left, top: -top, width: w as u32, height: h as u32, data, color: true })
        }) as crate::typeset::EmojiRasterizer
    });
    FontSources {
        dirs: Vec::new(),
        data,
        emoji_rasterizer,
        cjk_candidates: cjk_candidates(locale),
        ui_candidates: vec![SYSTEM_UI_FAMILY.to_owned()],
        ui_fallback: None,
        locale: Some(locale.replace('_', "-")).filter(|l| !l.is_empty()),
    }
}

/// 汉字用的字体族，系统语言对应的那个排最前（同一个汉字在中日韩的写法不同）。
/// 区域标签来自 Java，形如 zh-Hans-CN，也可能是 zh_TW
fn cjk_candidates(locale: &str) -> Vec<String> {
    let tag = locale.replace('_', "-").to_ascii_lowercase();
    let first = if tag.starts_with("ja") {
        "JP"
    } else if tag.starts_with("ko") {
        "KR"
    } else if tag.starts_with("zh") && (tag.contains("-hk") || tag.contains("-mo")) {
        "HK"
    } else if tag.starts_with("zh") && (tag.contains("-tw") || tag.contains("-hant")) {
        "TC"
    } else {
        "SC"
    };
    std::iter::once(first).chain(["SC", "TC", "HK", "JP", "KR"]).map(|r| format!("Noto Sans CJK {r}")).collect()
}

/// 字体有 COLR v1 彩色字形、没有位图彩色表
fn is_colr_only(data: &[u8]) -> bool {
    // 字体集（.ttc）开头是集合头，不是表目录；系统的 emoji 字体都是单个字体
    if data.starts_with(b"ttcf") {
        return false;
    }
    let u16_at = |at: usize| data.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let u32_at = |at: usize| data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let Some(count) = u16_at(4) else { return false };
    let mut colr_v1 = false;
    for i in 0..count as usize {
        let rec = 12 + 16 * i;
        let Some(tag) = data.get(rec..rec + 4) else { return false };
        match tag {
            b"CBDT" | b"sbix" => return false,
            b"COLR" => colr_v1 = u32_at(rec + 8).and_then(|off| u16_at(off as usize)).is_some_and(|v| v >= 1),
            _ => {}
        }
    }
    colr_v1
}

/// 只读映射一个文件，进程存活期间不解除映射
fn map_file(path: &Path) -> Option<&'static [u8]> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len() as usize;
    if len == 0 {
        return None;
    }
    // SAFETY: 映射一个刚打开的普通文件。系统字体文件只读、设备运行期间不会被截断，映射一直有效；
    // 永不解除映射，所以切片是 'static
    unsafe {
        let ptr = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0);
        if ptr == libc::MAP_FAILED {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr.cast::<u8>(), len))
    }
}
