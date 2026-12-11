//! 路径与文件：工作目录、路径解析，read、write、edit 三个工具。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use crate::data::store::AgentSettings;

use super::*;

/// read 一次最多（也是默认）返回多少行
pub(super) const READ_LIMIT: usize = 2000;
/// read 返回的一行最多多少个字，多的截掉
pub(super) const READ_MAX_LINE_LENGTH: usize = 2000;
/// read 一次返回的行加起来最多多少字节
pub(super) const READ_MAX_BYTES: usize = 50 * 1024;

/// 结果里的图片记号：`[[image:/绝对路径]]`。只认程序写的通知里的（见 backend.rs 的 attach_images）
pub(crate) const IMAGE_MARK: (&str, &str) = ("[[image:", "]]");

/// 主目录，也是 `~`。手机上没有：有“所有文件访问”时是手机存储，没有时是应用自己的目录（只有它写得进去）
pub(super) fn home() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        use silky_flat::platform::android as droid;
        if let Some(p) = droid::shared_storage() {
            return p;
        }
        if let Some(d) = droid::files_dir() {
            let d = d.join("agent");
            let _ = fs::create_dir_all(&d);
            return d;
        }
    }
    dirs::home_dir().or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| PathBuf::from("/"))
}

/// 存长输出、给命令当 TMPDIR 的目录。Android 上 std::env::temp_dir 是 /data/local/tmp，应用写不进去
pub(crate) fn tmp_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    if let Some(d) = silky_flat::platform::android::files_dir() {
        return d.join("tmp");
    }
    std::env::temp_dir()
}

/// 工作目录：设置里写的（可以用 ~），留空为主目录
pub(crate) fn workdir(s: &AgentSettings) -> PathBuf {
    let home = home();
    match s.workdir.trim() {
        "" => home,
        dir => resolve(&home, dir),
    }
}

/// 相对路径按 cwd 算，`~` 是主目录；`.`、`..` 按字面消掉（不跟着符号链接走）
pub(super) fn resolve(cwd: &Path, p: &str) -> PathBuf {
    let p = p.trim();
    let home = p.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])).map(|rest| home().join(rest.trim_start_matches(['/', '\\'])));
    let path = home.unwrap_or_else(|| PathBuf::from(p));
    let full = if path.is_absolute() { path } else { cwd.join(path) };
    let mut out = PathBuf::new();
    for c in full.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

pub(super) fn io_error(path: &Path, e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("{} does not exist", path.display()),
        #[cfg(target_os = "android")]
        std::io::ErrorKind::PermissionDenied if silky_flat::platform::android::shared_storage().is_none() && (path.starts_with("/storage") || path.starts_with("/sdcard")) => {
            format!("permission denied: {} (the user has not granted \"All files access\"; ask them to turn it on in Silky's settings under Local agent)", path.display())
        }
        std::io::ErrorKind::PermissionDenied => format!("permission denied: {}", path.display()),
        _ => format!("{}: {e}", path.display()),
    }
}

/// 每个文件最后一次经 read、write、edit 时的修改时间：write 覆盖已有的文件前要对得上
pub(super) static SEEN: Mutex<BTreeMap<PathBuf, SystemTime>> = Mutex::new(BTreeMap::new());
/// write、edit 一个接一个执行：一次回复里并行改同一个文件时，后写的会把先写的盖掉
/// （两个都读到旧内容、各改一处、各自写回，实测几乎每次都丢一处）
pub(super) static WRITER: Mutex<()> = Mutex::new(());

pub(super) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn one_writer() -> std::sync::MutexGuard<'static, ()> {
    lock(&WRITER)
}

pub(super) fn seen_at(path: &Path) -> Option<SystemTime> {
    lock(&SEEN).get(path).copied()
}

/// 整个换掉一个文件：先写到同目录的临时文件再改名，写到一半被打断时原文件还是完整的。
/// 符号链接写到它指向的文件；保留原来的权限位，只读的文件不写
pub(super) fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let old = fs::metadata(&target).ok();
    if old.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = target.with_file_name(format!(".{name}.silky-{}", std::process::id()));
    let staged = fs::write(&tmp, bytes).and_then(|()| match &old {
        Some(m) => fs::set_permissions(&tmp, m.permissions()),
        None => Ok(()),
    });
    // 改名不成（如 Windows 上文件被别的程序占着）就退回直接写
    let done = staged.and_then(|()| fs::rename(&tmp, &target).or_else(|_| fs::write(&target, bytes)));
    let _ = fs::remove_file(&tmp);
    done?;
    if let Ok(t) = fs::metadata(&target).and_then(|m| m.modified()) {
        lock(&SEEN).insert(path.to_owned(), t);
    }
    Ok(())
}

/// 按字节截断并退到字的边界
pub(super) fn cut_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(super) fn count(v: Option<f64>, default: usize) -> usize {
    v.filter(|v| v.is_finite() && *v >= 1.0).map_or(default, |v| v as usize)
}

pub(super) fn read(a: ReadArgs, cwd: &Path) -> Result<String, String> {
    let path = resolve(cwd, &a.file_path);
    let meta = fs::metadata(&path).map_err(|e| io_error(&path, &e))?;
    if meta.is_dir() {
        return read_dir(&path);
    }
    if let Ok(t) = meta.modified() {
        lock(&SEEN).insert(path.clone(), t);
    }
    if let Some(format) = image_format(&path) {
        return Ok(image_result(&path, format, meta.len()));
    }
    let offset = count(a.offset, 1);
    let limit = count(a.limit, READ_LIMIT).min(READ_LIMIT);
    let mut r = BufReader::new(File::open(&path).map_err(|e| io_error(&path, &e))?);
    let (mut buf, mut lines) = (Vec::new(), Vec::new());
    let (mut total, mut bytes, mut capped) = (0usize, 0usize, false);
    loop {
        buf.clear();
        if r.read_until(b'\n', &mut buf).map_err(|e| io_error(&path, &e))? == 0 {
            break;
        }
        // 窗口之外的行只数一数：总行数要准
        total += 1;
        if total < offset || lines.len() >= limit || capped {
            continue;
        }
        let raw = buf.strip_suffix(b"\n").unwrap_or(&buf);
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        let text = std::str::from_utf8(raw).ok().filter(|t| !t.contains('\0')).ok_or_else(|| format!("{} is not a UTF-8 text file", path.display()))?;
        let text = match text.char_indices().nth(READ_MAX_LINE_LENGTH) {
            Some((i, _)) => format!("{}... (line truncated to {READ_MAX_LINE_LENGTH} chars)", &text[..i]),
            None => text.to_owned(),
        };
        let line = format!("{total}: {text}");
        if bytes + line.len() + 1 > READ_MAX_BYTES && !lines.is_empty() {
            capped = true;
            continue;
        }
        bytes += line.len() + 1;
        lines.push(line);
    }
    if !capped && offset > total && !(total == 0 && offset == 1) {
        return Err(format!("offset {offset} is out of range for \"{}\" ({total} lines)", path.display()));
    }
    let end = if lines.is_empty() { offset - 1 } else { offset + lines.len() - 1 };
    let footer = if capped {
        format!("(Output capped. Showing lines {offset}-{end}. Use offset={} to continue.)", end + 1)
    } else if end < total {
        format!("(Showing lines {offset}-{end} of {total}. Use offset={} to continue.)", end + 1)
    } else {
        format!("(End of file - total {total} lines)")
    };
    let body = if lines.is_empty() { footer } else { format!("{}\n\n{footer}", lines.join("\n")) };
    Ok(format!("<path>{}</path>\n<type>file</type>\n<content>\n{body}\n</content>", path.display()))
}

/// 认得出、能交给模型看的图片：按文件开头的字节认，不看扩展名
pub(super) fn image_format(path: &Path) -> Option<image::ImageFormat> {
    let mut head = [0u8; 32];
    let n = File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
    let format = image::guess_format(&head[..n]).ok()?;
    use image::ImageFormat as F;
    matches!(format, F::Png | F::Jpeg | F::Gif | F::WebP | F::Bmp).then_some(format)
}

/// read 读到图片：尺寸、大小，加一个记号，发请求时换成图片本身（见 backend.rs 的 attach_images）
pub(crate) fn image_result(path: &Path, format: image::ImageFormat, size: u64) -> String {
    let dims = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()?.into_dimensions().ok());
    let kind = format.extensions_str().first().map_or("image".to_owned(), |e| e.to_ascii_uppercase());
    let dims = dims.map_or(String::new(), |(w, h)| format!(", {w}x{h}"));
    let (open, close) = IMAGE_MARK;
    format!("<path>{}</path>\n<type>image</type>\n<content>\n{kind} image{dims}, {} KB\n{open}{}{close}\n</content>", path.display(), size.div_ceil(1024), path.display())
}

/// read 读到目录：列出里面的东西，子目录带 `/`
pub(super) fn read_dir(path: &Path) -> Result<String, String> {
    let mut names: Vec<String> = fs::read_dir(path)
        .map_err(|e| io_error(path, &e))?
        .filter_map(Result::ok)
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir()) { format!("{name}/") } else { name }
        })
        .collect();
    names.sort();
    let n = names.len();
    names.truncate(READ_LIMIT);
    let more = if n > READ_LIMIT { format!(", showing the first {READ_LIMIT}") } else { String::new() };
    let list = if names.is_empty() { String::new() } else { format!("{}\n\n", names.join("\n")) };
    Ok(format!("<path>{}</path>\n<type>directory</type>\n<content>\n{list}({n} entries{more})\n</content>", path.display()))
}

pub(super) fn write(a: WriteArgs, cwd: &Path) -> Result<Ran, String> {
    let path = resolve(cwd, &a.file_path);
    if path.is_dir() {
        return Err(format!("{} is a directory", path.display()));
    }
    let _one = one_writer();
    let existed = path.exists();
    if existed {
        // 覆盖前对一下修改时间：没读过、或读过以后被对方或别的程序改了，先读再写
        let now = fs::metadata(&path).and_then(|m| m.modified()).ok();
        match (seen_at(&path), now) {
            (_, None) => {}
            (Some(t), Some(now)) if t == now => {}
            (Some(_), Some(_)) => return Err(format!("{} has been modified since it was last read, either by the user or by another program; read it again before writing it", path.display())),
            (None, Some(_)) => return Err(format!("{} already exists and has not been read yet; read it first before overwriting it", path.display())),
        }
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| io_error(dir, &e))?;
    }
    // 改之前的样子：对照用。不是文字的文件不比
    let before = if existed { fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) } else { Some(String::new()) };
    save(&path, a.content.as_bytes()).map_err(|e| io_error(&path, &e))?;
    let verb = if existed { "Updated" } else { "Created" };
    let text = format!("<path>{}</path>\n<type>file</type>\n<content>\n{verb} file\n</content>", path.display());
    Ok(Ran { text, diff: before.map(|b| crate::ai::diff::diff(&b, &a.content)) })
}

pub(super) fn edit(a: EditArgs, cwd: &Path) -> Result<Ran, String> {
    let path = resolve(cwd, &a.file_path);
    let many = a.edits.len() > 1;
    // 第几处出的错（只有一处时不说）
    let at = |i: usize, e: String| {
        if many { format!("edit {} of {}: {e}", i + 1, a.edits.len()) } else { e
        }
    };
    for (i, c) in a.edits.iter().enumerate() {
        if c.old_string.is_empty() {
            return Err(at(i, "old_string must not be empty; use write to create or replace a whole file".to_owned()));
        }
        if c.old_string == c.new_string {
            return Err(at(i, "old_string and new_string are identical; nothing to change".to_owned()));
        }
    }
    let _one = one_writer();
    let bytes = fs::read(&path).map_err(|e| io_error(&path, &e))?;
    let before = String::from_utf8(bytes).map_err(|_| format!("{} is not a UTF-8 text file", path.display()))?;
    let mut text = before.clone();
    // 一处接一处改在内存里：有一处对不上就整个不写，文件保持原样
    for (i, c) in a.edits.iter().enumerate() {
        let n = text.matches(&c.old_string).count();
        if n == 0 {
            return Err(at(i, format!("old_string was not found in {}", path.display())) + if many { "; no change was made" } else { "" });
        }
        if n > 1 && !c.replace_all {
            let e = format!("old_string appears {n} times in {}; include more surrounding context to make it unique, or set replace_all to true", path.display());
            return Err(at(i, e) + if many { "; no change was made" } else { "" });
        }
        text = if c.replace_all { text.replace(&c.old_string, &c.new_string) } else { text.replacen(&c.old_string, &c.new_string, 1) };
    }
    save(&path, text.as_bytes()).map_err(|e| io_error(&path, &e))?;
    let note = if many {
        format!("The file {} has been updated with {} edits.", path.display(), a.edits.len())
    } else if a.edits.first().is_some_and(|c| c.replace_all) {
        format!("The file {} has been updated. All occurrences were successfully replaced.", path.display())
    } else {
        format!("The file {} has been updated successfully.", path.display())
    };
    Ok(Ran { diff: Some(crate::ai::diff::diff(&before, &text)), text: note,
    })
}
