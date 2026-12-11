//! 终端输出：不可信文本消毒，以及不会因 stderr 关闭而 panic 的诊断输出。

use std::io::{self, Write};

/// 写诊断信息到 stderr。`eprintln!`/`println!` 在流被关闭时会 panic（例如 `| head` 之后）；
/// 诊断输出失败不应让进程崩溃，这里直接忽略写错误。
#[macro_export]
macro_rules! diag {
    ($($t:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr().lock(), $($t)*);
    }};
}

/// 把不可信文本（模型输出、上游错误）写到终端前剔除控制字符，
/// 防止 ANSI/OSC 转义序列注入（改标题、伪造输出、写剪贴板、触发终端漏洞等）。
/// 保留 `\n` 与 `\t`；丢弃其余 C0、DEL、C1（U+0080..U+009F，UTF-8 编码为 C2 80..C2 9F），
/// 以及可重排显示顺序、用于伪造输出的双向文本控制符
/// U+202A..U+202E（E2 80 AA..AE）与 U+2066..U+2069（E2 81 A6..A9）。
pub fn write_sanitized(out: &mut impl Write, s: &str) -> io::Result<()> {
    let b = s.as_bytes();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        let skip = match b[i] {
            b'\n' | b'\t' => 0,
            0x00..=0x1F | 0x7F => 1,
            0xC2 if matches!(b.get(i + 1), Some(0x80..=0x9F)) => 2,
            0xE2 if matches!(
                (b.get(i + 1), b.get(i + 2)),
                (Some(0x80), Some(0xAA..=0xAE)) | (Some(0x81), Some(0xA6..=0xA9))
            ) =>
            {
                3
            }
            _ => 0,
        };
        if skip == 0 {
            i += 1;
            continue;
        }
        out.write_all(&b[start..i])?;
        i += skip;
        start = i;
    }
    out.write_all(&b[start..])
}

/// 把错误写到 stderr（经消毒）。
pub fn print_error(msg: &str) {
    let mut err = io::stderr().lock();
    let _ = err.write_all("\n[错误] ".as_bytes());
    let _ = write_sanitized(&mut err, msg);
    let _ = err.write_all(b"\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(s: &str) -> String {
        let mut v = Vec::new();
        write_sanitized(&mut v, s).unwrap();
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn sanitize_strips_terminal_escapes() {
        assert_eq!(
            clean("a\x1b]0;pwn\x07b\r\n\tc\u{9b}31m中\x7f"),
            "a]0;pwnb\n\tc31m中"
        );
    }

    #[test]
    fn sanitize_strips_bidi_overrides() {
        assert_eq!(
            clean("x\u{202E}cod.exe\u{2066}y\u{2069}\u{2028}é—"),
            "xcod.exey\u{2028}é—"
        );
    }

    #[test]
    fn sanitize_output_is_valid_utf8_for_all_codepoints() {
        // 逐个码点验证：剔除只发生在完整字符边界上，不会产出非法 UTF-8。
        let all: String = (0..0x3000u32).filter_map(char::from_u32).collect();
        let out = clean(&all);
        assert!(
            !out.chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        );
    }
}
