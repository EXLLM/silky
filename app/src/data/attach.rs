//! 附件：选中的文件复制进附件目录（`import`），发送前编码：图片按设置缩小，读出的字节编成 base64（见 backend.rs）。
//! 这里的函数都读写文件，在后台线程调用

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::data::store::{attach_dir, now_ms, AttachKind, Attachment, NativeMedia};
use crate::i18n::{tr, trf};

/// 一个附件最大多少字节：再大的文件复制进来也发不出去（编码时还有设置里的上限）
const MAX_IMPORT_BYTES: u64 = 512 << 20;
/// 文本附件的内容最多带多少字节：每次请求都会带上它
const MAX_TEXT_NOTE: usize = 256 << 10;
/// 认不出扩展名时读开头这么多字节看是不是文本
const SNIFF_BYTES: usize = 8 << 10;

/// 按扩展名认种类与 MIME。认不出的为 None（再看内容是不是文本）
fn kind_of(ext: &str) -> Option<(AttachKind, &'static str)> {
    use AttachKind::*;
    Some(match ext {
        "png" => (Image, "image/png"),
        "jpg" | "jpeg" => (Image, "image/jpeg"),
        "gif" => (Image, "image/gif"),
        "webp" => (Image, "image/webp"),
        "bmp" => (Image, "image/bmp"),
        "mp4" | "m4v" => (Video, "video/mp4"),
        "webm" => (Video, "video/webm"),
        "mov" => (Video, "video/quicktime"),
        "mkv" => (Video, "video/x-matroska"),
        "avi" => (Video, "video/x-msvideo"),
        "mp3" => (Audio, "audio/mpeg"),
        "wav" => (Audio, "audio/wav"),
        "ogg" | "oga" | "opus" => (Audio, "audio/ogg"),
        "flac" => (Audio, "audio/flac"),
        "m4a" => (Audio, "audio/mp4"),
        "aac" => (Audio, "audio/aac"),
        "md" | "markdown" => (Text, "text/markdown"),
        "json" | "jsonl" => (Text, "application/json"),
        "csv" => (Text, "text/csv"),
        "html" | "htm" => (Text, "text/html"),
        "svg" | "xml" => (Text, "text/xml"),
        "txt" | "log" | "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "css" | "toml" | "yaml" | "yml" | "ini" | "c" | "h" | "cpp" | "hpp" | "cc"
        | "java" | "kt" | "go" | "rb" | "php" | "sh" | "fish" | "lua" | "sql" | "swift" | "dart" | "vue" | "tex" => {
            (Text, "text/plain")
        }
        "pdf" => (File, "application/pdf"),
        "zip" => (File, "application/zip"),
        _ => return None,
    })
}

/// 读出来是 UTF-8 文本（截断处可以落在半个字上）且没有 NUL
fn looks_like_text(head: &[u8]) -> bool {
    !head.contains(&0)
        && match std::str::from_utf8(head) {
            Ok(_) => true,
            Err(e) => e.error_len().is_none(),
        }
}

/// 文本附件的内容：head 是文件开头（最多 MAX_TEXT_NOTE + 3 字节），total 是整个文件多大。
/// 太长时截在 MAX_TEXT_NOTE 之前的字边界上，末尾注明还有多少没带上
fn text_note(head: &[u8], total: u64) -> String {
    if total <= MAX_TEXT_NOTE as u64 && head.len() as u64 >= total {
        return String::from_utf8_lossy(head).into_owned();
    }
    let mut cut = MAX_TEXT_NOTE.min(head.len());
    // 退到字的开头（最多退三个字节）：截在 UTF-8 的续字节上会多出一个替换符
    for _ in 0..3 {
        if cut == 0 || cut >= head.len() || head[cut] & 0xC0 != 0x80 {
            break;
        }
        cut -= 1;
    }
    format!("{}\n…（后面还有 {} 字节没有带上）", String::from_utf8_lossy(&head[..cut]), total.saturating_sub(cut as u64))
}

/// 读文件开头最多 limit 字节。文本附件只带开头一段：几百兆的日志不必整个读进内存
fn read_head(src: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut head = Vec::with_capacity(limit.min(1 << 20));
    std::fs::File::open(src)?.take(limit as u64).read_to_end(&mut head)?;
    Ok(head)
}

/// 选中的文件复制进附件目录，成为一个附件：按扩展名（认不出时看内容）定种类，文本的内容记在 note 上直接发给模型
pub(crate) fn import(src: &Path) -> Result<Attachment, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| tr("附件").to_owned());
    let meta = std::fs::metadata(src).map_err(|e| trf("{}：读取失败（{}）", &[&name, &e]))?;
    if !meta.is_file() {
        return Err(trf("{}：不是文件", &[&name]));
    }
    if meta.len() > MAX_IMPORT_BYTES {
        return Err(trf("{}：超过 {} MB", &[&name, &(MAX_IMPORT_BYTES >> 20)]));
    }
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let read_note = || read_head(src, MAX_TEXT_NOTE + 3).map(|head| text_note(&head, meta.len())).map_err(|e| trf("{}：读取失败（{}）", &[&name, &e]));
    let (kind, mime, note) = match kind_of(&ext) {
        Some((AttachKind::Text, mime)) => (AttachKind::Text, mime.to_owned(), read_note()?),
        Some((kind, mime)) => (kind, mime.to_owned(), String::new()),
        None => {
            let head = read_head(src, SNIFF_BYTES).map_err(|e| trf("{}：读取失败（{}）", &[&name, &e]))?;
            if looks_like_text(&head) && meta.len() > 0 {
                (AttachKind::Text, "text/plain".to_owned(), read_note()?)
            } else {
                (AttachKind::File, "application/octet-stream".to_owned(), String::new())
            }
        }
    };
    let dir = attach_dir().ok_or_else(|| tr("这台设备上没有可写的数据目录，无法添加附件").to_owned())?;
    std::fs::create_dir_all(&dir).map_err(|e| trf("{}：无法创建附件目录（{}）", &[&name, &e]))?;
    // 文件名只留扩展名：原名可能很长、带路径分隔符以外的怪字符，显示用的名字另记在 name 上
    let stem = format!("{}-{}", now_ms(), NEXT.fetch_add(1, Ordering::Relaxed));
    let dest = dir.join(if ext.is_empty() { stem } else { format!("{stem}.{ext}") });
    std::fs::copy(src, &dest).map_err(|e| trf("{}：复制失败（{}）", &[&name, &e]))?;
    Ok(Attachment { name, path: dest.to_string_lossy().into_owned(), mime, kind, size: meta.len(), note, ..Attachment::default() })
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = u32::from(chunk[0]) << 16 | u32::from(*chunk.get(1).unwrap_or(&0)) << 8 | u32::from(*chunk.get(2).unwrap_or(&0));
        let c = |shift: u32| char::from(B64[(n >> shift & 63) as usize]);
        out.push(c(18));
        out.push(c(12));
        out.push(if chunk.len() > 1 { c(6) } else { '=' });
        out.push(if chunk.len() > 2 { c(0) } else { '=' });
    }
    out
}

/// 空白与换行不算内容（模型写的 base64 常常折行）。有别的字符时为 None
pub(crate) fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in text.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// 编好的媒体：(mime, base64)
pub(crate) struct Encoded {
    pub(crate) mime: String,
    pub(crate) data: String,
}

/// 要缩小的图片最大读多大的文件：比发送上限大的原图缩小后多半放得下，再大就不像是一张图了
const MAX_SHRINK_SOURCE: u64 = 64 << 20;
/// 缩小过的图片编好的结果留几份、最多占多少字节：上下文里的图每次请求都要再发一遍，
/// 不留的话每发一条消息都要把几张大图重新解码、缩小、压一遍（一张手机照片一两百毫秒）
const SHRUNK_KEEP: usize = 8;
const SHRUNK_KEEP_BYTES: usize = 24 << 20;

/// 缩小结果的来历：同一个文件（大小、修改时间都没变）按同样的设置缩出来的是同一份
#[derive(Clone, PartialEq)]
struct ShrunkKey {
    path: String,
    len: u64,
    modified: Option<std::time::SystemTime>,
    max_edge: u32,
}

static SHRUNK: std::sync::Mutex<Vec<(ShrunkKey, std::sync::Arc<Encoded>)>> = std::sync::Mutex::new(Vec::new());

/// 读出附件编成 base64。图片按设置缩小
pub(crate) fn encode(a: &Attachment, n: &NativeMedia) -> Result<std::sync::Arc<Encoded>, String> {
    let limit = u64::from(n.max_mb.max(1)) << 20;
    let too_big = || trf("{}：超过 {} MB", &[&a.name, &(n.max_mb.max(1))]);
    let meta = std::fs::metadata(&a.path).map_err(|e| trf("{}：读取失败（{}）", &[&a.name, &e]))?;
    // 先看文件多大再读：几百兆的视频不必整个读进内存才发现发不出去（上下文里的附件每次请求都要再读一遍）
    let shrinkable = a.kind == AttachKind::Image && n.max_edge > 0;
    let cap = if shrinkable { limit.max(MAX_SHRINK_SOURCE) } else { limit };
    if meta.len() > cap {
        return Err(too_big());
    }
    let key = ShrunkKey { path: a.path.clone(), len: meta.len(), modified: meta.modified().ok(), max_edge: n.max_edge };
    let hit = shrinkable.then(|| SHRUNK.lock().ok()?.iter().find(|(k, _)| *k == key).map(|(_, e)| e.clone())).flatten();
    if let Some(hit) = hit {
        return if hit.data.len() as u64 / 4 * 3 > limit { Err(too_big()) } else { Ok(hit) };
    }
    let bytes = silky_rig::read_limited(Path::new(&a.path), cap, tr("附件")).map_err(|e| format!("{}：{e}", a.name))?;
    let (bytes, mime, shrunk) = match shrink(&bytes, a, n.max_edge) {
        Some(jpeg) => (jpeg, "image/jpeg".to_owned(), true),
        None => (bytes, a.mime.clone(), false),
    };
    if bytes.len() as u64 > limit {
        return Err(too_big());
    }
    let out = std::sync::Arc::new(Encoded { mime, data: base64(&bytes) });
    if let Some(mut cache) = shrunk.then(|| SHRUNK.lock().ok()).flatten() {
        cache.retain(|(k, _)| k.path != key.path);
        cache.push((key, out.clone()));
        while cache.len() > SHRUNK_KEEP || cache.iter().map(|(_, e)| e.data.len()).sum::<usize>() > SHRUNK_KEEP_BYTES {
            cache.remove(0);
        }
    }
    Ok(out)
}

/// 图片比长边上限大时缩小并转成 JPEG；不用缩、或解不开时为 None（照原样发）。
/// 先只读文件头里的尺寸：不用缩的图（大多数）不必整张解码
fn shrink(bytes: &[u8], a: &Attachment, max_edge: u32) -> Option<Vec<u8>> {
    if a.kind != AttachKind::Image || max_edge == 0 {
        return None;
    }
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    if w.max(h) <= max_edge {
        return None;
    }
    let img = image::load_from_memory(bytes).ok()?;
    let small = img.resize(max_edge, max_edge, image::imageops::FilterType::Triangle);
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(small.to_rgb8()).write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for (raw, b64) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg==")] {
            assert_eq!(base64(raw.as_bytes()), b64);
            assert_eq!(unbase64(b64).unwrap(), raw.as_bytes());
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(unbase64(&base64(&all)).unwrap(), all);
        assert_eq!(unbase64("Zm\n9v ").unwrap(), b"foo", "模型折行的 base64 也认");
        assert!(unbase64("不是").is_none());
    }

    #[test]
    fn kinds_come_from_the_extension_or_the_content() {
        assert_eq!(kind_of("png").map(|k| k.0), Some(AttachKind::Image));
        assert_eq!(kind_of("mov").map(|k| k.0), Some(AttachKind::Video));
        assert_eq!(kind_of("flac").map(|k| k.0), Some(AttachKind::Audio));
        assert_eq!(kind_of("rs").map(|k| k.0), Some(AttachKind::Text));
        assert!(kind_of("weird").is_none());
        assert!(looks_like_text("你好".as_bytes()));
        assert!(looks_like_text(&"你好".as_bytes()[..4]), "截在半个字上也算");
        assert!(!looks_like_text(b"PK\x03\x04\x00"), "有 NUL 的是二进制");
        assert!(!looks_like_text(&[0xff, 0xfe, 0x41]));
    }

    #[test]
    fn long_text_notes_are_cut_on_a_char_boundary() {
        let long = "字".repeat(MAX_TEXT_NOTE);
        let head = &long.as_bytes()[..MAX_TEXT_NOTE + 3];
        let note = text_note(head, long.len() as u64);
        assert!(note.len() < long.len() && !note.contains('\u{FFFD}'), "截在字的开头，没有替换符");
        let kept = note.split('\n').next().unwrap().len();
        assert!(note.contains(&format!("后面还有 {} 字节", long.len() - kept)), "剩下的按整个文件算");
        assert_eq!(text_note(b"short", 5), "short");
    }

    /// 测试用的临时目录（进程号区分，用完删掉）
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("silky-attach-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn big_text_files_are_not_read_whole() {
        let dir = scratch("text");
        let src = dir.join("huge.log");
        // 稀疏文件：几十兆的“日志”不占磁盘，整个读进来却要几十兆内存
        let f = std::fs::File::create(&src).unwrap();
        std::io::Write::write_all(&mut &f, "开头".as_bytes()).unwrap();
        f.set_len(48 << 20).unwrap();
        let head = read_head(&src, MAX_TEXT_NOTE + 3).unwrap();
        assert_eq!(head.len(), MAX_TEXT_NOTE + 3);
        let note = text_note(&head, 48 << 20);
        assert!(note.starts_with("开头") && note.contains("后面还有"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn oversized_media_is_refused_before_reading() {
        let dir = scratch("media");
        let path = dir.join("v.mp4");
        std::fs::File::create(&path).unwrap().set_len((21 << 20) as u64).unwrap();
        let a = Attachment { kind: AttachKind::Video, mime: "video/mp4".into(), path: path.to_string_lossy().into_owned(), name: "v.mp4".into(), ..Attachment::default() };
        let n = NativeMedia { max_mb: 20, ..NativeMedia::default() };
        assert!(encode(&a, &n).err().is_some_and(|e| e.contains("超过 20 MB")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shrunk_images_are_encoded_once() {
        let dir = scratch("shrink");
        let path = dir.join("big.png");
        image::RgbImage::new(300, 200).save(&path).unwrap();
        let a = Attachment { kind: AttachKind::Image, mime: "image/png".into(), path: path.to_string_lossy().into_owned(), ..Attachment::default() };
        let n = NativeMedia { max_edge: 100, ..NativeMedia::default() };
        let first = encode(&a, &n).unwrap();
        assert_eq!(first.mime, "image/jpeg");
        assert!(std::sync::Arc::ptr_eq(&first, &encode(&a, &n).unwrap()), "第二次直接用缩好的");
        let other = NativeMedia { max_edge: 150, ..NativeMedia::default() };
        assert!(!std::sync::Arc::ptr_eq(&first, &encode(&a, &other).unwrap()), "设置变了重新缩");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn large_images_are_shrunk() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(100, 50).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let a = Attachment { kind: AttachKind::Image, mime: "image/png".into(), ..Attachment::default() };
        let small = shrink(png.get_ref(), &a, 40).unwrap();
        assert_eq!(image::load_from_memory(&small).unwrap().width(), 40);
        assert!(shrink(png.get_ref(), &a, 100).is_none(), "够小就不动");
        assert!(shrink(png.get_ref(), &a, 0).is_none());
    }
}
