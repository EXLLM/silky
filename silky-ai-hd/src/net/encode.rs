//! 百分号编码、Base64，以及大小写不敏感的前缀匹配。

use anyhow::bail;

/// 按 RFC 3986 百分号编码查询参数（只保留非保留字符），多字节字符逐字节编码
pub fn url_encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len() * 3);
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
    out
}

pub(super) fn percent_decode(s: &str) -> anyhow::Result<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            // 逐位校验十六进制：`u8::from_str_radix` 会接受 `%+5` 这样的带符号写法
            let nibble = |k: usize| b.get(k).and_then(|&c| char::from(c).to_digit(16));
            let (Some(hi), Some(lo)) = (nibble(i + 1), nibble(i + 2)) else {
                bail!("代理凭据的百分号编码无效");
            };
            out.push((hi << 4 | lo) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Ok(out)
}

pub(super) fn base64_encode(src: &[u8], out: &mut Vec<u8>) {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for c in src.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63]);
        out.push(T[(n >> 12) as usize & 63]);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] } else { b'=' });
        out.push(if c.len() > 2 { T[n as usize & 63] } else { b'=' });
    }
}

/// 原实现直接切 `s[..prefix.len()]`：该位置落在多字节字符中间（如 `http中文.com`）时 panic，
/// 一个填错的 `PIPE_API_URL` / `https_proxy` 就让进程崩溃。`get` 越过字符边界时返回 None
pub(crate) fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}
