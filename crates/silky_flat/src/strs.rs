//! 文本的小工具：字符与字素边界、UTF-16 偏移、清洗

use std::borrow::Cow;
use std::ops::Range;

use unicode_segmentation::GraphemeCursor;

/// 拼音输入法（Rime 等）在预编辑的音节之间插入普通空格作分隔（"ni hao shi"）：拼音因此比同样的英文字母松散得多，
/// 输入法每次重新切分音节时空格还会挪位（"s h" → "shi"），已经入场的字母跟着左右跳。
/// 去掉这些分隔空格，预编辑与直接打英文一样紧凑；输入法给出的选区（预编辑内的 UTF-16 偏移）随之左移。
/// 全是空格的预编辑原样保留（清空预编辑等于结束组字）
pub fn squeeze_preedit(s: &str, sel: Option<Range<usize>>) -> (Cow<'_, str>, Option<Range<usize>>) {
    if !s.contains(' ') || s.bytes().all(|b| b == b' ') {
        return (Cow::Borrowed(s), sel);
    }
    let shift = |p: usize| {
        let mut u16c = 0;
        let mut removed = 0;
        for ch in s.chars() {
            if u16c >= p {
                break;
            }
            if ch == ' ' {
                removed += 1;
            }
            u16c += ch.len_utf16();
        }
        p - removed
    };
    let sel = sel.map(|r| shift(r.start)..shift(r.end));
    (Cow::Owned(s.replace(' ', "")), sel)
}

/// UTF-16 偏移转 UTF-8 字节偏移。遇到代理对中点时统一向下吸附（Floor）到字符起点
#[inline]
pub fn utf16_to_utf8_in_str(s: &str, t16: usize) -> usize {
    let b = s.as_bytes();
    let limit = t16.min(b.len());
    let ascii = b[..limit]
        .iter()
        .position(|c| !c.is_ascii())
        .unwrap_or(limit);
    if ascii == limit {
        return limit;
    }
    let mut u16c = ascii;
    for (i, ch) in s[ascii..].char_indices() {
        let w = ch.len_utf16();
        if u16c + w > t16 {
            return ascii + i;
        }
        u16c += w;
    }
    s.len()
}

#[inline]
fn is_stripped(c: char, strip_bidi: bool) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || c == '\u{FEFF}'
        || (strip_bidi
            && matches!( c,
'\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' |
'\u{061C}' ))
}

#[inline(always)]
fn is_safe_ascii(b: u8) -> bool {
    b.wrapping_sub(0x20) < 0x5F || b == b'\n' || b == b'\t'
}

pub fn sanitize_text(s: &str, strip_bidi: bool) -> Cow<'_, str> {
    let Some(start) = s.bytes().position(|b| !is_safe_ascii(b)) else {
        return Cow::Borrowed(s);
    };

    let mut out: Option<String> = None;
    let mut run = 0usize;
    let mut after_cr = false;

    for (i, c) in s[start..].char_indices() {
        let i = start + i;
        if std::mem::take(&mut after_cr) && c == '\n' {
            run = i + 1;
            continue;
        }
        let repl = match c {
            '\r' => {
                after_cr = true;
                Some('\n')
            }
            '\u{0085}' | '\u{2028}' | '\u{2029}' => Some('\n'),
            _ if is_stripped(c, strip_bidi) => None,
            _ => continue,
        };
        let o = out.get_or_insert_with(|| String::with_capacity(s.len()));
        o.push_str(&s[run..i]);
        if let Some(r) = repl {
            o.push(r);
        }
        run = i + c.len_utf8();
    }

    match out {
        None => Cow::Borrowed(s),
        Some(mut o) => {
            o.push_str(&s[run..]);
            Cow::Owned(o)
        }
    }
}

pub fn grapheme_prefix(s: &str, budget: usize) -> &str {
    if s.is_empty() || budget == 0 {
        return "";
    }
    if s.len() <= budget {
        return s;
    }
    let at = s.floor_char_boundary(budget);
    let mut cur = GraphemeCursor::new(at, s.len(), true);
    let end = if matches!(cur.is_boundary(s, 0), Ok(true)) {
        at
    } else {
        cur.prev_boundary(s, 0).ok().flatten().unwrap_or(0)
    };
    &s[..end]
}

#[inline]
pub fn precut(s: &str, budget: usize) -> (&str, bool) {
    let cap = budget.saturating_mul(3).saturating_add(8);
    if s.len() > cap {
        (grapheme_prefix(s, cap), true)
    } else {
        (s, false)
    }
}
