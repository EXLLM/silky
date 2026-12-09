//! 本地 agent 的 fetch 与 web_search（工具说明见 agent.rs）：网络请求经后端的连接池（backend.rs），
//! 拿回来的东西在这里整理成交给 AI 的文字。
//! - fetch：自己跟着跳转走（连接池只发一次请求），网页转成纯文字（链接留成 [文字](地址)），JSON 等文本原样，
//!   图片存进临时文件、留图片记号让 AI 看到（见 agent.rs 的 IMAGE_MARK），别的二进制存成文件、只报路径。
//!   字符集按响应头、网页里的 meta 认（GBK 之类的中文老网站不少）；正文太长时存进文件，AI 用 read 接着读；
//! - web_search：用设置里配好的搜索服务，结果排成一条一条的标题、地址、摘要。
//!
//! 网页转文字是自己写的一小段：只要正文和链接，不要排版，用不着完整的 HTML 解析器。
//!
//! 靠脚本才出内容的网页（单页应用）：直接拿到的 HTML 几乎没有正文、却带着脚本时，或者 AI 要求 render 时，
//! 交给浏览器跑一遍再取 DOM。不往项目里带浏览器：桌面上用系统里已经装着的 Chrome、Edge、Chromium、Brave（无头模式），
//! Android 上用系统的 WebView（见 silky_flat 的 platform/android/render.rs）。找不到浏览器时照常给原来的结果，注明原因

use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use stream_pipe::search::SearchHit;

use crate::ai::agent::{image_result, tmp_dir};
use crate::ai::backend::{wire_for, Backend};
use crate::data::store::Protocol;

/// 交给 AI 的正文最多多少字节：多的存进文件，用 read 往下读
pub(crate) const FETCH_MAX_TEXT: usize = 40 * 1024;
/// 响应体最多读多少、一次请求最长多久、最多跟着跳转几次
const FETCH_MAX_BODY: usize = 8 << 20;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const FETCH_MAX_REDIRECTS: usize = 5;
const MAX_URL: usize = 4096;
/// 出错时带上响应体的开头多少字节（服务端常在里面写原因）
const ERROR_SNIPPET: usize = 300;
/// 网页的正文比这短、又带着脚本：多半要跑了脚本才有内容
const SCRIPTED_TEXT: usize = 600;
/// 无头浏览器：最长等多久、让页面的脚本跑多久（虚拟时间，见 --virtual-time-budget）、DOM 最多收多少
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const BROWSER_TIMEOUT: Duration = Duration::from_secs(45);
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const BROWSER_SCRIPT_MS: u32 = 8000;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const BROWSER_MAX_DOM: u64 = 16 << 20;

/// 内容整个跳过的元素（脚本、样式、图形）
const SKIP: [&str; 8] = ["script", "style", "noscript", "svg", "template", "iframe", "object", "canvas"];
/// 前后空一行的块
const PARAGRAPH: [&str; 16] = ["p", "section", "article", "blockquote", "table", "ul", "ol", "dl", "header", "footer", "main", "aside", "nav", "figure", "form", "hr"];
/// 前后换行的块
const LINE: [&str; 9] = ["div", "tr", "dt", "dd", "caption", "summary", "details", "address", "figcaption"];

/// 地址里的主机（小写，带端口），“总是允许”按它放行；不是 http(s) 地址的为 None
pub(crate) fn host_of(url: &str) -> Option<String> {
    let rest = scheme_rest(url.trim())?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// (协议, `://` 之后的部分)：只认 http、https
fn scheme_rest(url: &str) -> Option<(&'static str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    match scheme.to_ascii_lowercase().as_str() {
        "http" => Some(("http", rest)),
        "https" => Some(("https", rest)),
        _ => None,
    }
}

fn check_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    if url.len() > MAX_URL || url.contains(char::is_whitespace) {
        return Err("invalid url".to_owned());
    }
    if host_of(url).is_none() {
        return Err(format!("only absolute http:// and https:// URLs can be fetched, got {url}"));
    }
    Ok(url.to_owned())
}

/// 相对地址按 base 算成绝对地址（跳转的 Location、网页里的链接）
fn join(base: &str, href: &str) -> String {
    let href = href.trim();
    if scheme_rest(href).is_some() {
        return href.to_owned();
    }
    let Some((scheme, rest)) = scheme_rest(base) else { return href.to_owned();
    };
    if let Some(net) = href.strip_prefix("//") {
        return format!("{scheme}://{net}");
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let origin = format!("{scheme}://{authority}");
    let path = path.split('#').next().unwrap_or_default();
    if href.starts_with('#') {
        return format!("{origin}{path}{href}");
    }
    let dir_path = path.split('?').next().unwrap_or_default();
    if href.starts_with('?') {
        return format!("{origin}{dir_path}{href}");
    }
    let joined = if href.starts_with('/') { href.to_owned() } else { format!("/{}{href}", dir_path[..dir_path.rfind('/').map_or(0, |i| i + 1)].trim_start_matches('/')) };
    // 消掉 . 与 ..（查询串之前的部分）
    let (p, tail) = joined.find(['?', '#']).map_or((joined.as_str(), ""), |i| joined.split_at(i));
    let mut segs: Vec<&str> = Vec::new();
    for s in p.split('/').skip(1) {
        match s {
            "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    let ends_dir = p.ends_with("/.") || p.ends_with("/..");
    format!("{origin}/{}{}{tail}", segs.join("/"), if ends_dir && !segs.is_empty() { "/" } else { "" })
}

/// 在单独的线程上做（网页转文字、写文件），不占着界面线程
fn on_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = Result<T, String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let started = std::thread::Builder::new().name("silky-web".into()).spawn(move || {
        let _ = tx.send(f());
    });
    async move {
        started.map_err(|e| format!("cannot start a thread: {e}"))?;
        rx.await.map_err(|_| "the worker thread exited".to_owned())
    }
}

/// 读一个网页，整理成交给 AI 的文字。render：先让浏览器跑一遍脚本（AI 要求的；没要求时看情况自己决定）
pub(crate) async fn fetch(backend: Rc<Backend>, url: String, protocol: Protocol, render: bool) -> Result<String, String> {
    {
        let mut url = check_url(&url)?;
        let mut hops = 0;
        let reply = loop {
            let wire = wire_for(protocol, url.to_ascii_lowercase().starts_with("https://"));
            let job = stream_pipe::media::download_job(&url, FETCH_MAX_BODY, wire).map(|mut j| {
                j.timeout = FETCH_TIMEOUT;
                j
            });
            let r = backend.http(job).await?;
            let location = r.headers.get("location").and_then(|v| v.to_str().ok());
            match location.filter(|_| r.status.is_redirection()) {
                Some(loc) if hops < FETCH_MAX_REDIRECTS => {
                    hops += 1;
                    url = check_url(&join(&url, loc))?;
                }
                Some(_) => return Err(format!("too many redirects (more than {FETCH_MAX_REDIRECTS}), last one to {url}")),
                None => break r,
            }
        };
        if !reply.status.is_success() {
            let body = String::from_utf8_lossy(&reply.body[..reply.body.len().min(ERROR_SNIPPET)]).into_owned();
            let body = crate::ai::agent::one_line(&body, ERROR_SNIPPET);
            return Err(format!("HTTP {} from {url}{}", reply.status, if body.is_empty() { String::new() } else { format!(": {body}") }));
        }
        let ctype = reply.headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        let page = url.clone();
        let (plain, scripted) = on_thread(move || shape(&page, &ctype, &reply.body)).await??;
        if !(scripted || render && plain.html) {
            return Ok(plain.text);
        }
        let why = if render { "" } else { "The page had almost no text without running its scripts, so it" };
        match rendered(&url).await {
            Ok(dom) => {
                let page = url.clone();
                let (done, _) = on_thread(move || shape(&page, "text/html; charset=utf-8", dom.as_bytes())).await??;
                let how = if why.is_empty() { "The page" } else { why };
                Ok(format!("{}\n({how} was rendered in a browser, with its scripts run.)", done.text))
            }
            Err(e) if render => Ok(format!("{}\n(The page could not be rendered in a browser: {e}. This is the HTML as the server sent it.)", plain.text)),
            Err(e) => Ok(format!("{}\n(The page seems to need JavaScript, but it could not be rendered in a browser: {e}.)", plain.text)),
        }
    }
}

/// 整理好的结果：交给 AI 的文字，是不是网页
struct Shaped {
    text: String,
    html: bool,
}

/// 整理成交给 AI 的样子；第二项：正文几乎是空的、却带着脚本（要跑了脚本才有内容）
fn shape(url: &str, ctype: &str, body: &[u8]) -> Result<(Shaped, bool), String> {
    let (text, body_len, html) = render(url, ctype, body)?;
    let scripted = html && body_len < SCRIPTED_TEXT && String::from_utf8_lossy(body).to_ascii_lowercase().contains("<script");
    Ok((Shaped { text, html }, scripted))
}

/// 拿回来的内容交给 AI 的样子，正文多长，是不是网页
fn render(url: &str, ctype: &str, body: &[u8]) -> Result<(String, usize, bool), String> {
    let mime = ctype.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let head = &body[..body.len().min(1024)];
    let sniff = String::from_utf8_lossy(head).to_ascii_lowercase();
    let html = mime.contains("html") || (mime.is_empty() && (sniff.contains("<html") || sniff.contains("<!doctype html")));
    if !html {
        if let Some(format) = image::guess_format(head).ok().filter(|_| mime.is_empty() || mime.starts_with("image/")).filter(|f| {
            use image::ImageFormat as F;
            matches!(f, F::Png | F::Jpeg | F::Gif | F::WebP | F::Bmp)
        }) {
            let path = save("fetch", format.extensions_str().first().copied().unwrap_or("img"), body)?;
            return Ok((format!("<url>{url}</url>\n{}", image_result(&path, format, body.len() as u64)), body.len(), false));
        }
    }
    let texty = html
        || mime.starts_with("text/")
        || ["json", "xml", "javascript", "yaml", "toml", "csv", "x-sh"].iter().any(|t| mime.contains(t))
        || (mime.is_empty() && std::str::from_utf8(body).is_ok());
    if !texty {
        let path = save("fetch", "bin", body)?;
        let text = format!("<url>{url}</url>\nBinary content ({}, {} KB) saved to {}", if mime.is_empty() { "unknown type" } else { &mime }, body.len().div_ceil(1024), path.display());
        return Ok((text, body.len(), false));
    }
    let text = decode(body, ctype, html);
    let (title, text) = if html { html_to_text(&text, url) } else { (String::new(), text) };
    let title = if title.trim().is_empty() { String::new() } else { format!("<title>{}</title>\n", crate::ai::agent::one_line(&title, 300)) };
    let (shown, note) = if text.len() > FETCH_MAX_TEXT {
        let path = save("fetch", "txt", text.as_bytes())?;
        let mut end = FETCH_MAX_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let lines = text[..end].lines().count();
        (&text[..end], format!("\n(Showing the first {} of {} KB. The full text is saved to {}; read it with offset={} to continue.)", end / 1024, text.len() / 1024, path.display(), lines + 1))
    } else {
        (text.as_str(), String::new())
    };
    let len = text.trim().len();
    Ok((format!("<url>{url}</url>\n{title}<content>\n{}\n</content>{note}", shown.trim()), len, html))
}

/// 浏览器跑完脚本以后的 HTML
#[cfg(target_os = "android")]
async fn rendered(url: &str) -> Result<String, String> {
    let json = silky_flat::platform::android::render_page(url).await.map_err(|_| "the app is closing".to_owned())?.map_err(|e| format!("{e:#}"))?;
    serde_json::from_str::<String>(&json).map_err(|e| format!("unexpected page content: {e}"))
}

#[cfg(target_os = "ios")]
async fn rendered(_: &str) -> Result<String, String> {
    Err("no browser engine is available on this device".to_owned())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn rendered(url: &str) -> Result<String, String> {
    let url = url.to_owned();
    on_thread(move || dump_dom(&url)).await?
}

/// 系统里装着的 Chromium 一类浏览器（都支持 --headless --dump-dom）：常见的安装位置与命令名
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn browser() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let roots = ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
        let apps = [r"Google\Chrome\Application\chrome.exe", r"Microsoft\Edge\Application\msedge.exe", r"BraveSoftware\Brave-Browser\Application\brave.exe", r"Chromium\Application\chrome.exe"];
        roots.flat_map(|r| apps.map(|a| r.join(a))).find(|p| p.is_file())
    }
    #[cfg(target_os = "macos")]
    {
        let apps = ["Google Chrome.app/Contents/MacOS/Google Chrome", "Chromium.app/Contents/MacOS/Chromium", "Microsoft Edge.app/Contents/MacOS/Microsoft Edge", "Brave Browser.app/Contents/MacOS/Brave Browser"];
        let home = dirs::home_dir().map(|h| h.join("Applications"));
        [Some(PathBuf::from("/Applications")), home].into_iter().flatten().flat_map(|r| apps.map(|a| r.join(a))).find(|p| p.is_file())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "microsoft-edge-stable", "brave-browser", "brave"];
        // 从桌面启动时 PATH 可能很短：常见的目录也看一遍
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::env::split_paths(&path).chain(["/usr/bin", "/usr/local/bin", "/snap/bin", "/var/lib/flatpak/exports/bin"].map(PathBuf::from));
        dirs.flat_map(|d| names.map(|n| d.join(n))).find(|p| p.is_file())
    }
}

/// 让浏览器以无头模式打开网页、跑一会儿脚本，交出那时的 DOM。用一个临时的配置目录：不碰对方自己的浏览器资料，
/// 对方的浏览器开着时也不冲突
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn dump_dom(url: &str) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let exe = browser().ok_or("no Chrome, Edge, Chromium or Brave is installed")?;
    let profile = tmp_dir().join(format!("silky-browser-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())));
    let mut cmd = Command::new(&exe);
    cmd.args(["--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--mute-audio", "--hide-scrollbars"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--virtual-time-budget={BROWSER_SCRIPT_MS}"))
        .arg("--dump-dom")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 以 root 运行时 Chromium 不肯开沙箱
        // SAFETY: geteuid 不碰内存
        if unsafe { libc::geteuid() } == 0 {
            cmd.arg("--no-sandbox");
        }
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(out) = out {
            let _ = out.take(BROWSER_MAX_DOM).read_to_end(&mut buf);
        }
        buf
    });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if started.elapsed() < BROWSER_TIMEOUT => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                crate::ai::agent::kill_tree(&mut child);
                let _ = child.wait();
                break None;
            }
        }
    };
    let dom = reader.join().unwrap_or_default();
    let _ = std::fs::remove_dir_all(&profile);
    let dom = String::from_utf8_lossy(&dom).into_owned();
    match status {
        None => Err(format!("the browser did not finish within {} seconds", BROWSER_TIMEOUT.as_secs())),
        Some(_) if dom.trim().is_empty() => Err(format!("{} returned no page", exe.display())),
        Some(_) => Ok(dom),
    }
}

/// 存进临时文件，返回路径
fn save(prefix: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = tmp_dir().join("silky-agent");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let path = dir.join(format!("{prefix}-{}-{nanos}.{ext}", std::process::id()));
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, bytes)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// 按字符集解码：响应头里的 charset，网页再看开头的 meta；都没有按 UTF-8（开头的 BOM 优先）
fn decode(body: &[u8], ctype: &str, html: bool) -> String {
    let lower = ctype.to_ascii_lowercase();
    let from_header = lower.split(';').find_map(|p| p.trim().strip_prefix("charset=").map(|c| c.trim_matches(['"', '\'']).to_owned()));
    let from_meta = || {
        let head = String::from_utf8_lossy(&body[..body.len().min(4096)]).to_ascii_lowercase();
        let at = head.find("charset=")? + "charset=".len();
        let label: String = head[at..].trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
        (!label.is_empty()).then_some(label)
    };
    let label = from_header.or_else(|| html.then(from_meta).flatten());
    let enc = label.and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())).unwrap_or(encoding_rs::UTF_8);
    enc.decode(body).0.into_owned()
}

/// 一个标签
struct Tag {
    name: String,
    close: bool,
    self_closing: bool,
    attrs: String,
    /// 整个标签占多少字节
    len: usize,
}

impl Tag {
    /// 从 `<` 开始读一个标签；不像标签（`a < b`、没写完）的为 None
    fn parse(s: &str) -> Option<Tag> {
        let b = s.as_bytes();
        let close = b.get(1) == Some(&b'/');
        let start = if close { 2 } else { 1 };
        let mut k = start;
        while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'-') {
            k += 1;
        }
        if k == start || !b[start].is_ascii_alphabetic() {
            return None;
        }
        let (mut quote, mut j) = (0u8, k);
        while j < b.len() {
            let c = b[j];
            if quote != 0 {
                if c == quote {
                    quote = 0;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
            } else if c == b'>' {
                break;
            }
            j += 1;
        }
        if j >= b.len() {
            return None;
        }
        let attrs = s[k..j].to_owned();
        let self_closing = attrs.trim_end().ends_with('/');
        Some(Tag { name: s[start..k].to_ascii_lowercase(), close, self_closing, attrs, len: j + 1 })
    }

    /// 一个属性的值（引号可有可无）
    fn attr(&self, key: &str) -> Option<String> {
        let lower = self.attrs.to_ascii_lowercase();
        let mut from = 0;
        while let Some(i) = lower[from..].find(key).map(|i| from + i) {
            from = i + key.len();
            let before_ok = i == 0 || lower.as_bytes()[i - 1].is_ascii_whitespace();
            let rest = lower[from..].trim_start();
            if !before_ok || !rest.starts_with('=') {
                continue;
            }
            let value_at = self.attrs.len() - rest.len() + 1;
            let v = self.attrs[value_at..].trim_start();
            let value = match v.chars().next() {
                Some(q @ ('"' | '\'')) => v[1..].split(q).next().unwrap_or_default(),
                _ => v.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or_default(),
            };
            return Some(entities(value));
        }
        None
    }
}

/// `&amp;`、`&#20013;` 之类换成字；认不得的照原样
fn entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '#')).map(|j| j + 1);
        let named = end.filter(|&j| j > 1 && rest[j..].starts_with(';')).and_then(|j| {
            let name = &rest[1..j];
            let c = if let Some(num) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                u32::from_str_radix(num, 16).ok().and_then(char::from_u32)
            } else if let Some(num) = name.strip_prefix('#') {
                num.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                Some(match name {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    "nbsp" => ' ',
                    "mdash" => '—',
                    "ndash" => '–',
                    "hellip" => '…',
                    "middot" => '·',
                    "bull" => '•',
                    "copy" => '©',
                    "reg" => '®',
                    "trade" => '™',
                    "times" => '×',
                    "laquo" => '«',
                    "raquo" => '»',
                    "lsquo" => '‘',
                    "rsquo" => '’',
                    "ldquo" => '“',
                    "rdquo" => '”',
                    "yen" => '¥',
                    "euro" => '€',
                    _ => return None,
                })
            }?;
            Some((c, j + 1))
        });
        match named {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 正文末尾留够 n 个换行（先去掉行尾的空格）
fn newline(out: &mut String, n: usize) {
    let kept = out.trim_end_matches([' ', '\t']).len();
    out.truncate(kept);
    if out.is_empty() {
        return;
    }
    let have = out.len() - out.trim_end_matches('\n').len();
    for _ in have..n {
        out.push('\n');
    }
}

/// 接上一段文字：pre 之外连续的空白并成一个空格，行首不留空白
fn push_text(out: &mut String, text: &str, pre: bool) {
    if pre {
        out.push_str(text);
        return;
    }
    for c in text.chars() {
        if c.is_whitespace() {
            if !out.is_empty() && !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
}

/// 网页转成纯文字：(标题, 正文)。base：网页的地址，相对链接按它算
pub(crate) fn html_to_text(html: &str, base: &str) -> (String, String) {
    let lower = html.to_ascii_lowercase();
    let (mut out, mut title) = (String::new(), String::new());
    // 还没关上的链接：(链接文字在 out 里从哪开始, 地址)
    let mut links: Vec<(usize, String)> = Vec::new();
    let (mut pre, mut in_title, mut i) = (0usize, false, 0usize);
    while i < html.len() {
        if !html[i..].starts_with('<') {
            let j = html[i..].find('<').map_or(html.len(), |j| i + j);
            let text = entities(&html[i..j]);
            if in_title {
                title.push_str(&text);
            } else {
                push_text(&mut out, &text, pre > 0);
            }
            i = j;
            continue;
        }
        if lower[i..].starts_with("<!--") {
            i = lower[i + 4..].find("-->").map_or(html.len(), |j| i + 4 + j + 3);
            continue;
        }
        if lower[i..].starts_with("<!") || lower[i..].starts_with("<?") {
            i = lower[i..].find('>').map_or(html.len(), |j| i + j + 1);
            continue;
        }
        let Some(tag) = Tag::parse(&html[i..]) else {
            push_text(&mut out, "<", pre > 0);
            i += 1;
            continue;
        };
        i += tag.len;
        let name = tag.name.as_str();
        if !tag.close && !tag.self_closing && SKIP.contains(&name) {
            let close = format!("</{name}");
            i = lower[i..].find(&close).map_or(html.len(), |j| lower[i + j..].find('>').map_or(html.len(), |k| i + j + k + 1));
            continue;
        }
        match name {
            "title" => in_title = !tag.close,
            "br" => newline(&mut out, 1),
            "pre" => {
                pre = if tag.close { pre.saturating_sub(1) } else { pre + 1 };
                newline(&mut out, 1);
            }
            "li" if !tag.close => {
                newline(&mut out, 1);
                out.push_str("- ");
            }
            "li" => newline(&mut out, 1),
            "td" | "th" if !tag.close => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push_str(" | ");
                }
            }
            "a" if !tag.close => links.push((out.len(), tag.attr("href").unwrap_or_default())),
            "a" => {
                if let Some((at, href)) = links.pop() {
                    let text = out.get(at..).unwrap_or_default().trim().to_owned();
                    let skip = href.is_empty() || href.starts_with('#') || href.to_ascii_lowercase().starts_with("javascript:") || href.to_ascii_lowercase().starts_with("mailto:");
                    if !text.is_empty() && !skip {
                        let url = join(base, &href);
                        if url != text {
                            out.truncate(at);
                            if !out.is_empty() && !out.ends_with([' ', '\n']) {
                                out.push(' ');
                            }
                            out.push_str(&format!("[{text}]({url})"));
                        }
                    }
                }
            }
            "img" => {
                if let Some(alt) = tag.attr("alt").filter(|a| !a.trim().is_empty()) {
                    push_text(&mut out, &format!(" [image: {}] ", alt.trim()), false);
                }
            }
            _ if name.len() == 2 && name.starts_with('h') && name.as_bytes()[1].is_ascii_digit() => {
                newline(&mut out, 2);
                if !tag.close {
                    out.push_str(&"#".repeat(usize::from(name.as_bytes()[1] - b'0').clamp(1, 6)));
                    out.push(' ');
                }
            }
            _ if PARAGRAPH.contains(&name) => newline(&mut out, 2),
            _ if LINE.contains(&name) => newline(&mut out, 1),
            _ => {}
        }
    }
    // 行尾的空格去掉，空行最多留一行
    let mut text = String::with_capacity(out.len());
    let mut blank = false;
    for line in out.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank = !text.is_empty();
            continue;
        }
        if blank {
            text.push('\n');
            blank = false;
        }
        text.push_str(line);
        text.push('\n');
    }
    (entities(title.trim()).split_whitespace().collect::<Vec<_>>().join(" "), text)
}

/// 搜索结果交给 AI 的样子
pub(crate) fn search_text(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("No results for \"{query}\".");
    }
    let mut out = format!("Results for \"{query}\":");
    for (i, h) in hits.iter().enumerate() {
        out.push_str(&format!("\n\n{}. {}\n{}", i + 1, crate::ai::agent::one_line(&h.title, 200), h.url));
        let snippet = crate::ai::agent::one_line(&h.snippet, 600);
        if !snippet.is_empty() {
            out.push('\n');
            out.push_str(&snippet);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_text(url: &str, ctype: &str, body: &[u8]) -> Result<String, String> {
        render(url, ctype, body).map(|r| r.0)
    }

    #[test]
    fn script_only_pages_are_spotted() {
        let spa = br#"<html><head><title>App</title></head><body><div id="root"></div><script src="/app.js"></script></body></html>"#;
        assert!(shape("https://a.example/", "text/html", spa).unwrap().1);
        let article = format!("<html><body><p>{}</p><script>track()</script></body></html>", "real text ".repeat(100));
        assert!(!shape("https://a.example/", "text/html", article.as_bytes()).unwrap().1, "有正文的不算");
        assert!(!shape("https://a.example/", "application/json", br#"{"script": "<script>"}"#).unwrap().1, "不是网页的不算");
    }

    /// 本机装着 Chromium 一类浏览器时：脚本写出来的内容拿得到
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn a_headless_browser_runs_the_scripts() {
        if browser().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("silky-web-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("spa.html");
        std::fs::write(&page, r#"<html><body><div id="root"></div><script>setTimeout(() => { document.getElementById('root').textContent = 'made by script'; }, 200);</script></body></html>"#).unwrap();
        let dom = dump_dom(&format!("file://{}", page.display())).unwrap();
        assert!(dom.contains("made by script"), "{dom}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn urls_are_checked_and_joined() {
        assert_eq!(host_of("https://User@Example.com:8443/a?b"), Some("example.com:8443".into()));
        assert_eq!(host_of("ftp://x.org/"), None);
        assert!(check_url("file:///etc/passwd").is_err());
        assert!(check_url("https://a b").is_err());
        let base = "https://ex.com/docs/guide/page.html?q=1#top";
        assert_eq!(join(base, "other.html"), "https://ex.com/docs/guide/other.html");
        assert_eq!(join(base, "../api/"), "https://ex.com/docs/api/");
        assert_eq!(join(base, "/root"), "https://ex.com/root");
        assert_eq!(join(base, "//cdn.ex.com/x"), "https://cdn.ex.com/x");
        assert_eq!(join(base, "?p=2"), "https://ex.com/docs/guide/page.html?p=2");
        assert_eq!(join(base, "#s"), "https://ex.com/docs/guide/page.html?q=1#s");
        assert_eq!(join(base, "http://b.org"), "http://b.org");
        assert_eq!(join("https://ex.com", "a"), "https://ex.com/a");
    }

    #[test]
    fn html_becomes_readable_text() {
        let html = r#"<!doctype html><html><head><title>Hello &amp; welcome</title><style>p{color:red}</style>
            <script>var x = "<p>not text</p>";</script></head>
            <body><!-- a comment --><nav><a href="/home">Home</a></nav>
            <h1>Main   title</h1><p>First   para with <a href="b.html">a link</a> and <b>bold</b>.</p>
            <ul><li>one</li><li>two &lt;3</li></ul>
            <table><tr><th>k</th><th>v</th></tr><tr><td>a</td><td>1</td></tr></table>
            <pre>  keep
    spaces</pre><img src="x.png" alt="a cat"><p>3 < 5 &#x4e2d;&#25991;</p></body></html>"#;
        let (title, text) = html_to_text(html, "https://ex.com/dir/page");
        assert_eq!(title, "Hello & welcome");
        assert!(!text.contains("color") && !text.contains("not text") && !text.contains("comment"), "{text}");
        assert!(text.contains("[Home](https://ex.com/home)"), "{text}");
        assert!(text.contains("# Main title\n"), "{text}");
        assert!(text.contains("First para with [a link](https://ex.com/dir/b.html) and bold."), "{text}");
        assert!(text.contains("- one\n- two <3"), "{text}");
        assert!(text.contains("k | v\na | 1"), "{text}");
        assert!(text.contains("  keep\n    spaces"), "pre 保留空白：{text}");
        assert!(text.contains("[image: a cat]"), "{text}");
        assert!(text.contains("3 < 5 中文"), "{text}");
        assert!(!text.contains("\n\n\n"), "{text}");
    }

    #[test]
    fn bodies_decode_by_charset_and_kind() {
        let (gbk, _, _) = encoding_rs::GBK.encode("<html><head><meta charset=\"gbk\"></head><body><p>中文网页</p></body></html>");
        let r = render_text("https://cn.example/", "text/html", &gbk).unwrap();
        assert!(r.contains("中文网页"), "{r}");
        let r = render_text("https://api.example/x", "application/json; charset=utf-8", br#"{"a": 1}"#).unwrap();
        assert!(r.contains("<content>\n{\"a\": 1}\n</content>"), "{r}");
        let mut png = Vec::new();
        image::RgbImage::new(3, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let r = render_text("https://img.example/a.png", "image/png", &png).unwrap();
        assert!(r.contains("PNG image, 3x2") && r.contains(crate::ai::agent::IMAGE_MARK.0), "{r}");
        let r = render_text("https://x.example/f.zip", "application/zip", &[0x50, 0x4b, 3, 4, 0, 0]).unwrap();
        assert!(r.contains("Binary content (application/zip"), "{r}");
        let long = format!("<p>{}</p>", "word ".repeat(20_000));
        let r = render_text("https://x.example/", "text/html", long.as_bytes()).unwrap();
        assert!(r.len() < FETCH_MAX_TEXT + 1024 && r.contains("full text is saved to"), "{}", &r[r.len() - 300..]);
    }

    #[test]
    fn search_results_list_title_url_and_snippet() {
        let hits = vec![SearchHit { title: "Rust".into(), url: "https://rust-lang.org".into(), snippet: "A  language\nempowering".into() }];
        assert_eq!(search_text("rust", &hits), "Results for \"rust\":\n\n1. Rust\nhttps://rust-lang.org\nA language empowering");
        assert_eq!(search_text("zz", &[]), "No results for \"zz\".");
    }
}
