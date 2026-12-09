//! AI 回复通知：回复写完时发一条系统通知。桌面端交给系统自带的命令发（Linux 的 notify-send、macOS 的 osascript、
//! Windows 的 Windows PowerShell 调 WinRT 的 toast），
//! 不为一条通知引入一整套 D-Bus 依赖；命令不存在时什么都不发。移动端由 silky_flat 的平台层直接调系统接口（要用户同意，见
//! `silky_flat::platform::request_notification_permission`）。
//! 回复内容经 argv 传给命令，不经 shell，内容里的引号、反引号都只是文字

use std::process::{Command, Stdio};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
const APP_NAME: &str = "Silky";
/// 预览最多多少个字
const PREVIEW_CHARS: usize = 120;

/// 通知的正文：压成一行、去掉控制符、截断
pub(crate) fn preview(text: &str) -> String {
    let clean = crate::util::sanitize_text(text, true);
    let flat = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(PREVIEW_CHARS) {
        Some((at, _)) => format!("{}…", &flat[..at]),
        None => flat,
    }
}

/// 通知正文按规范是标记文本（GNOME、KDE、dunst、mako 都解析 `<b>`、`<a href>`、`&amp;`）：
/// 回复里的 `a < b`、`A & B` 会让解析失败、整段不显示，AI 写的 `<a href>` 也成了可点的链接。转义成普通文字
#[cfg(any(test, all(unix, not(any(target_os = "macos", target_os = "android", target_os = "ios")))))]
fn escape_markup(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains(['&', '<', '>']) {
        return std::borrow::Cow::Borrowed(s);
    }
    std::borrow::Cow::Owned(s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android", target_os = "ios"))))]
fn command(title: &str, body: &str) -> Option<Command> {
    let mut c = Command::new("notify-send");
    // `--` 之后的都是内容：回复开头的 - 不会被当成选项。标题按规范是纯文字，不转义
    c.args(["--app-name", APP_NAME, "--", title, &escape_markup(body)]);
    Some(c)
}

#[cfg(target_os = "macos")]
fn command(title: &str, body: &str) -> Option<Command> {
    let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut c = Command::new("osascript");
    c.arg("-e").arg(format!("display notification \"{}\" with title \"{}\" subtitle \"{APP_NAME}\"", quote(body), quote(title)));
    Some(c)
}

/// Windows：系统自带的 Windows PowerShell 5.1（pwsh 7 没有 WinRT 投影）弹一条 toast。没有注册自己的 AppUserModelID，
/// 借用 PowerShell 的，通知上的来源显示为 Windows PowerShell。标题、正文放在环境变量里交过去，不拼进脚本；
/// CreateTextNode 自己转义，内容里的尖括号、引号都只是文字
#[cfg(windows)]
fn command(title: &str, body: &str) -> Option<Command> {
    use std::os::windows::process::CommandExt;
    const SCRIPT: &str = "$ErrorActionPreference='Stop';\
        [Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]>$null;\
        $x=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02);\
        $t=$x.GetElementsByTagName('text');\
        $null=$t.Item(0).AppendChild($x.CreateTextNode($env:SILKY_NOTIFY_TITLE));\
        $null=$t.Item(1).AppendChild($x.CreateTextNode($env:SILKY_NOTIFY_BODY));\
        [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($x))";
    // CREATE_NO_WINDOW：不闪一下控制台窗口
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("SILKY_NOTIFY_TITLE", format!("{APP_NAME} · {title}"))
        .env("SILKY_NOTIFY_BODY", body)
        .creation_flags(CREATE_NO_WINDOW);
    Some(c)
}

#[cfg(not(any(all(unix, not(any(target_os = "macos", target_os = "android", target_os = "ios"))), target_os = "macos", windows)))]
fn command(_: &str, _: &str) -> Option<Command> {
    None
}

/// 发一条通知。不等命令结束，后台回收子进程
pub(crate) fn send(title: &str, body: &str) {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        silky_flat::platform::post_notification(title, body);
        return;
    }
    let Some(mut c) = command(title, body) else { return;
    };
    let spawned = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut child) = spawned {
        let _ = std::thread::Builder::new().name("silky_notify".into()).spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_one_short_line() {
        assert_eq!(preview("  第一行\n\n第二行\u{202E} "), "第一行 第二行");
        let long = preview(&"字".repeat(PREVIEW_CHARS + 5));
        assert_eq!(long.chars().count(), PREVIEW_CHARS + 1);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn markup_in_the_body_is_escaped() {
        assert_eq!(escape_markup("if a < b && c > d"), "if a &lt; b &amp;&amp; c &gt; d");
        assert_eq!(escape_markup("<a href=\"x\">点</a>"), "&lt;a href=\"x\"&gt;点&lt;/a&gt;");
        assert!(matches!(escape_markup("普通的话"), std::borrow::Cow::Borrowed(_)));
    }
}
