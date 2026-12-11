//! 回复里代码块的下载与预览：每个代码块右上角都有“下载”，网页、SVG、PDF、图片还多一个“预览”（见 md_render.rs 的 code_head）。
//! 文件名按信息串取：`file:名字`（`file:名字 base64` 的内容是 base64）、语言后面跟着的文件名（```python main.py）、
//! 本身就是文件名的信息串（```index.html），都没有时按语言取（“代码.rs”）。
//! 文件名是模型写的、不可信：只留最后一段，去掉控制字符与路径符号，保存时绝不覆盖已有文件。
//! 预览：图片在应用里直接画出来；网页、SVG、PDF 另存一份临时拷贝交给系统的浏览器打开（见 write_preview）

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::data::attach::unbase64;
use crate::i18n::{tr, trf};
use crate::util::sanitize_text;

const MAX_NAME_CHARS: usize = 120;

/// 文件名只留最后一段。全是不能用的字符时为 None
pub(crate) fn safe_name(raw: &str) -> Option<String> {
    let clean = sanitize_text(raw.trim(), true);
    let last = clean.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = last
        .chars()
        .filter(|c| !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    // Windows 把结尾的点和空格悄悄去掉：存成的文件跟报出去的名字对不上
    let name = name.trim().trim_start_matches('.').trim_end_matches(['.', ' ']).trim().to_owned();
    if name.is_empty() {
        return None;
    }
    Some(if windows_device(&name) { format!("_{name}") } else { name })
}

/// Windows 的设备名（CON、NUL、COM1……，带不带扩展名都算）：`nul.txt` 写进去的东西直接没了、还报保存成功，
/// `con.rs` 打不开。所有平台都避开，存下的文件拷到 Windows 上也能用
fn windows_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let digit = upper.strip_prefix("COM").or_else(|| upper.strip_prefix("LPT"));
            // COM¹ 这样的上标数字 Windows 也当设备
            digit.is_some_and(|d| matches!(d, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
        }
    }
}

/// 代码块要下载、预览的内容：base64 的先解开
pub(crate) fn code_bytes(code: &str, base64: bool) -> Result<Vec<u8>, String> {
    if base64 {
        unbase64(code).ok_or_else(|| tr("base64 内容有误").to_owned())
    } else {
        Ok(code.as_bytes().to_vec())
    }
}

/// 写进 dir，同名时另起名字，绝不覆盖。返回实际的路径
pub(crate) fn save_to(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let (mut f, path) = create_in(dir, name)?;
    f.write_all(bytes).map_err(|e| trf("写入失败：{}", &[&e]))?;
    Ok(path)
}

/// 在 dir 里新建一个文件，同名时另起名字，绝不覆盖。大文件（备份）边写边存用它
pub(crate) fn create_in(dir: &Path, name: &str) -> Result<(std::fs::File, PathBuf), String> {
    crate::data::store::create_private_dir(dir).map_err(|e| trf("建不了目录：{}", &[&e]))?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for i in 0..1000 {
        let path = dir.join(if i == 0 { name.to_owned() } else { format!("{stem} ({i}){ext}") });
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(trf("写入失败：{}", &[&e])),
        }
    }
    Err(tr("同名文件太多").to_owned())
}

/// 可以交给系统打开来预览的类型：只给看，不会被当成程序运行。内容是模型写的，别的类型一律不交出去
/// （.desktop、脚本、可执行文件交给系统打开就是直接运行）
const WEB_PREVIEW: &[&str] = &["html", "htm", "xhtml", "svg", "pdf"];
/// 在应用里直接画出来的图片
const IMAGE_PREVIEW: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
/// 预览的临时拷贝留这么久，之后打开新的预览时顺手删掉
const PREVIEW_KEEP: std::time::Duration = std::time::Duration::from_secs(3600);

/// 扩展名（小写，不带点）
fn ext(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// 能在浏览器里预览（网页、SVG、PDF）
pub(crate) fn web_viewable(name: &str) -> bool {
    WEB_PREVIEW.contains(&ext(name).as_str())
}

/// 是应用里能直接画出来的图片
pub(crate) fn is_image(name: &str) -> bool {
    IMAGE_PREVIEW.contains(&ext(name).as_str())
}

/// 预览用的临时拷贝：dir 下每次一个新的子目录，网页里的相对路径碰不到别的文件；一小时以前的拷贝顺手删掉。
/// 只给可以预览的类型写（见 web_viewable），名字再过一遍 safe_name。返回文件的路径
pub(crate) fn write_preview(dir: &Path, name: &str, bytes: &[u8], stamp: u64) -> Result<PathBuf, String> {
    let name = safe_name(name).filter(|n| web_viewable(n)).ok_or(tr("这种文件不能交给浏览器预览"))?;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > PREVIEW_KEEP);
            // 只删自己建的子目录（名字全是数字）
            if old && e.file_name().to_str().is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let sub = dir.join(stamp.to_string());
    crate::data::store::create_private_dir(&sub).map_err(|e| trf("建不了目录：{}", &[&e]))?;
    save_to(&sub, &name, bytes)
}

/// 文件保存到哪里：下载目录下的 Silky，没有下载目录时放数据目录。
/// iOS 放进应用的“文稿”目录（Info.plist 打开了文件共享，“文件”应用里看得到）；
/// Android 先写进应用自己的目录，再由 save_and_export 交给系统的“下载”
pub(crate) fn save_dir() -> Option<PathBuf> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Some(d) = dirs::download_dir() {
        return Some(d.join("Silky"));
    }
    #[cfg(target_os = "ios")]
    if let Some(home) = std::env::var_os("HOME") {
        return Some(PathBuf::from(home).join("Documents"));
    }
    crate::data::store::outputs_dir()
}

/// 手机的“下载”里放这个子目录（与桌面端下载目录下的 Silky 一致）
const EXPORT_SUBDIR: &str = "Silky";

/// 存进保存目录（不覆盖已有的），手机上再交到用户看得到的地方（Android 的“下载/Silky”）。
/// 结果是给用户看的一句话：存到哪了，或者为什么没存成
pub(crate) async fn save_and_export(post: &silky_flat::Post<crate::view::World>, name: String, bytes: Result<Vec<u8>, String>) -> String {
    let Some(dir) = save_dir() else { return tr("保存失败：这台设备上没有可用的保存目录").to_owned();
    };
    let path = match post.bg(async move { save_to(&dir, &name, &bytes?) }).await {
        Ok(p) => p,
        Err(e) => return trf("保存失败：{}", &[&e]),
    };
    export_saved(post, path).await
}

/// 已经存进保存目录的文件：手机上再交到用户看得到的地方。结果同 save_and_export
pub(crate) async fn export_saved(post: &silky_flat::Post<crate::view::World>, path: PathBuf) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (to, shown) = (path.clone(), name.clone());
    let Ok(rx) = post.ask(move |_, fx| fx.export_file(&to, &shown, EXPORT_SUBDIR)).await else { return trf("已保存到 {}", &[&path.display()]);
    };
    match rx.await {
        Ok(Some(shown)) => {
            // 已经在“下载”里了，应用自己目录里的那份不用留
            let _ = std::fs::remove_file(&path);
            trf("已保存到 {}", &[&shown])
        }
        Ok(None) => trf("已保存到 {}", &[&path.display()]),
        Err(e) => trf("已保存到 {}（没能放进“下载”：{}）", &[&path.display(), &e]),
    }
}

/// 代码块的语言标记对应的扩展名（不带点）。认不出的语言、没写语言的都按纯文本
fn code_ext(lang: &str) -> &'static str {
    match lang.to_ascii_lowercase().as_str() {
        "rust" | "rs" => "rs",
        "python" | "py" | "python3" => "py",
        "javascript" | "js" | "node" => "js",
        "typescript" | "ts" => "ts",
        "tsx" => "tsx",
        "jsx" => "jsx",
        "html" | "htm" | "xhtml" => "html",
        "css" => "css",
        "scss" => "scss",
        "json" | "jsonc" => "json",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" => "xml",
        "svg" => "svg",
        "markdown" | "md" => "md",
        "bash" | "sh" | "shell" | "zsh" | "console" => "sh",
        "fish" => "fish",
        "powershell" | "ps1" | "pwsh" => "ps1",
        "bat" | "cmd" | "batch" => "bat",
        "c" | "h" => "c",
        "cpp" | "c++" | "cc" | "cxx" | "hpp" => "cpp",
        "csharp" | "cs" | "c#" => "cs",
        "java" => "java",
        "kotlin" | "kt" => "kt",
        "swift" => "swift",
        "go" | "golang" => "go",
        "ruby" | "rb" => "rb",
        "php" => "php",
        "lua" => "lua",
        "sql" => "sql",
        "r" => "r",
        "dart" => "dart",
        "scala" => "scala",
        "haskell" | "hs" => "hs",
        "vue" => "vue",
        "wgsl" => "wgsl",
        "glsl" => "glsl",
        "tex" | "latex" => "tex",
        "ini" | "conf" => "ini",
        "csv" => "csv",
        "diff" | "patch" => "diff",
        _ => "txt",
    }
}

/// 没写文件名的代码块下载时的名字，按语言取，同名的由 save_to 另起（“代码 (1).rs”）
fn default_name(lang: &str) -> String {
    match lang.to_ascii_lowercase().as_str() {
        "dockerfile" | "docker" => "Dockerfile".to_owned(),
        "makefile" | "make" => "Makefile".to_owned(),
        _ => trf("代码.{}", &[&code_ext(lang)]),
    }
}

/// 代码块信息串里认出来的东西（见模块说明）
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeFile {
    /// 标题行左边显示的：文件名；没有文件名时是语言（没写语言时为空）
    pub(crate) label: String,
    /// 下载、预览时用的文件名
    pub(crate) name: String,
    /// 内容是 base64：下载、预览时先解开
    pub(crate) base64: bool,
}

/// 代码块怎样预览
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Preview {
    /// 存一份临时拷贝交给系统的浏览器（网页、SVG、PDF）
    Web,
    /// 在应用里画出来（base64 的图片）
    Image,
}

/// 像文件名的一段：有扩展名（点后面 1～8 个字母数字，至少一个字母：“3.11”不算），过得了 safe_name。两边的引号、括号去掉
fn file_like(s: &str) -> Option<String> {
    let s = s.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '{' | '}' | '(' | ')' | '[' | ']' | ','));
    let (stem, ext) = s.rsplit_once('.')?;
    let ext_ok = !ext.is_empty() && ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric()) && ext.chars().any(|c| c.is_ascii_alphabetic());
    if stem.is_empty() || !ext_ok {
        return None;
    }
    safe_name(s)
}

/// 代码块的信息串（开头那行三个反引号后面的全部）→ 显示什么、存成什么名字、内容是不是 base64
pub(crate) fn code_file(info: &str) -> CodeFile {
    let info = info.trim();
    if let Some(rest) = info.strip_prefix("file:") {
        let rest = rest.trim();
        let (raw, base64) = match rest.rsplit_once(char::is_whitespace) {
            Some((n, flag)) if flag.eq_ignore_ascii_case("base64") => (n.trim(), true),
            _ => (rest, false),
        };
        let name = safe_name(raw).unwrap_or_else(|| default_name(""));
        return CodeFile { label: name.clone(), name, base64 };
    }
    let mut words = info.split_whitespace();
    let lang = words.next().unwrap_or_default();
    // ```python main.py、```js title="app.js"、```index.html
    let named = words
        .find_map(|w| file_like(w.rsplit_once('=').map_or(w, |(_, v)| v)))
        .or_else(|| file_like(lang));
    match named {
        Some(name) => CodeFile { label: name.clone(), name, base64: false },
        None => CodeFile { label: lang.to_owned(), name: default_name(lang), base64: false },
    }
}

/// 这个代码块能不能预览、怎样预览。网页、SVG、PDF 交给浏览器（只给看、不会被当成程序运行，见 web_viewable）；
/// 图片只有 base64 的才是真的图
pub(crate) fn preview_of(f: &CodeFile) -> Option<Preview> {
    if web_viewable(&f.name) {
        Some(Preview::Web)
    } else if f.base64 && is_image(&f.name) {
        Some(Preview::Image)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_blocks_get_names_by_language() {
        let name = |info: &str| code_file(info).name;
        assert_eq!(name("rust"), "代码.rs");
        assert_eq!(name("Python"), "代码.py");
        assert_eq!(name(""), "代码.txt");
        assert_eq!(name("不认识的语言"), "代码.txt");
        assert_eq!(name("dockerfile"), "Dockerfile");
        assert_eq!(name("svg"), "代码.svg", "SVG 要能交给浏览器预览");
        assert_eq!(code_file("rust").label, "rust");
        assert_eq!(code_file("").label, "");
        for lang in ["c++", "c#", "../x", "a/b"] {
            let n = name(lang);
            assert_eq!(safe_name(&n).as_deref(), Some(n.as_str()), "{lang}: 名字里没有路径符号");
        }
    }

    #[test]
    fn code_blocks_take_file_names_from_the_info_string() {
        let f = code_file("file:report.md");
        assert_eq!((f.label.as_str(), f.name.as_str(), f.base64), ("report.md", "report.md", false));
        let f = code_file("file:logo.png base64");
        assert_eq!((f.name.as_str(), f.base64), ("logo.png", true));
        assert_eq!(code_file("file:../../etc/passwd").name, "passwd", "只留最后一段");
        assert_eq!(code_file("file:").name, "代码.txt");
        assert_eq!(code_file("python main.py").name, "main.py");
        assert_eq!(code_file("python main.py").label, "main.py");
        assert_eq!(code_file("js title=\"app.js\"").name, "app.js");
        assert_eq!(code_file("index.html").name, "index.html");
        assert_eq!(code_file("python 3.11").name, "代码.py", "版本号不是文件名");
        assert_eq!(code_file("c++").name, "代码.cpp");
    }

    #[test]
    fn only_web_types_and_base64_images_preview() {
        assert_eq!(preview_of(&code_file("html")), Some(Preview::Web));
        assert_eq!(preview_of(&code_file("svg")), Some(Preview::Web));
        assert_eq!(preview_of(&code_file("file:a.pdf base64")), Some(Preview::Web));
        assert_eq!(preview_of(&code_file("file:a.png base64")), Some(Preview::Image));
        assert_eq!(preview_of(&code_file("file:a.png")), None, "不是 base64 的“图片”只是文字");
        assert_eq!(preview_of(&code_file("python")), None);
        assert_eq!(preview_of(&code_file("bash run.sh")), None);
        assert_eq!(code_bytes("aGk=", true).unwrap(), b"hi");
        assert!(code_bytes("不是 base64", true).is_err());
        assert_eq!(code_bytes("x", false).unwrap(), b"x");
    }

    #[test]
    fn only_view_only_types_go_to_the_browser() {
        for n in ["index.html", "a.HTM", "logo.svg", "doc.pdf"] {
            assert!(web_viewable(n), "{n}");
        }
        for n in ["run.sh", "x.desktop", "a.exe", "page.html.desktop", "html", "a.js", "b.png"] {
            assert!(!web_viewable(n), "{n}");
        }
        assert!(is_image("a.PNG") && is_image("b.jpeg") && !is_image("c.svg"));
    }

    #[test]
    fn previews_land_in_their_own_folder_and_refuse_other_types() {
        let dir = std::env::temp_dir().join(format!("silky-preview-test-{}", std::process::id()));
        let p = write_preview(&dir, "../../index.html", b"<p>hi</p>", 7).expect("写得进去");
        assert_eq!(p, dir.join("7").join("index.html"), "名字只留最后一段，放进这次的子目录");
        assert_eq!(std::fs::read(&p).unwrap(), b"<p>hi</p>");
        assert!(write_preview(&dir, "x.desktop", b"[Desktop Entry]", 8).is_err());
        assert!(!dir.join("8").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_cannot_escape_the_folder() {
        assert_eq!(safe_name("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(safe_name("a\\b\\c.txt").as_deref(), Some("c.txt"));
        assert_eq!(safe_name("..").as_deref(), None);
        assert_eq!(safe_name(".bashrc").as_deref(), Some("bashrc"));
        assert_eq!(safe_name("evil\u{202E}txt.exe").as_deref(), Some("eviltxt.exe"));
        assert_eq!(safe_name("  ").as_deref(), None);
        assert_eq!(safe_name(&"长".repeat(500)).map(|n| n.chars().count()), Some(MAX_NAME_CHARS));
    }

    /// Windows 的设备名、结尾的点：换个能真正存下的名字
    #[test]
    fn windows_device_names_are_renamed() {
        for (from, to) in [("nul.txt", "_nul.txt"), ("CON", "_CON"), ("aux.rs", "_aux.rs"), ("com1.log", "_com1.log"), ("LPT9", "_LPT9"), ("con .txt", "_con .txt")] {
            assert_eq!(safe_name(from).as_deref(), Some(to), "{from}");
        }
        for name in ["console.txt", "com10.txt", "nuls.rs", "lpt.txt", "auxiliary.c", "a.nul"] {
            assert_eq!(safe_name(name).as_deref(), Some(name), "{name}");
        }
        assert_eq!(safe_name("report.").as_deref(), Some("report"));
        assert_eq!(safe_name("a. . ").as_deref(), Some("a"));
    }

    #[test]
    fn saving_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("silky-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = save_to(&dir, "a.txt", b"1").unwrap();
        let b = save_to(&dir, "a.txt", b"2").unwrap();
        assert_ne!(a, b);
        assert_eq!(b.file_name().unwrap(), "a (1).txt");
        assert_eq!(std::fs::read(&a).unwrap(), b"1");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
