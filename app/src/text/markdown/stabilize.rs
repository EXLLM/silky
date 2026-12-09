//! 流式输出途中的半截结构补齐或扣下，让已显示的文字只增不改。

use std::borrow::Cow;

use super::*;

/// 围栏代码块的起止行：(围栏字符, 长度)
pub(super) fn fence(line: &str) -> Option<(u8, usize)> {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 {
        return None;
    }
    let c = *t.as_bytes().first()?;
    if c != b'`' && c != b'~' {
        return None;
    }
    let n = t.bytes().take_while(|&x| x == c).count();
    // 反引号围栏的信息串里不能再有反引号
    (n >= 3 && (c == b'~' || !t[n..].contains('`'))).then_some((c, n))
}

/// 表格的分隔行：只由 | : - 与空白组成，且有 -
pub(super) fn is_table_delim(line: &str) -> bool {
    let t = line.trim();
    t.contains('-') && t.bytes().all(|b| matches!(b, b'|' | b':' | b'-' | b' ' | b'\t'))
}

/// 还在输入中、此刻显示出来过一会儿又会消失或变样的块标记行
pub(super) fn partial_block_line(last: &str) -> bool {
    let t = last.trim_start();
    if t.is_empty() {
        return false;
    }
    let b = t.as_bytes();
    let all = |c: u8| b.iter().all(|&x| x == c);
    (all(b'#') && b.len() <= 6)
        || matches!(t, "-" | "*" | "+" | ">")
        || (b.len() <= 10 && b[..b.len() - 1].iter().all(u8::is_ascii_digit) && matches!(b[b.len() - 1], b'.' | b')'))
        // 行首只有数字：再来一个 . 或 ) 就是有序列表的编号（先显示的数字到时又消失、编号换成列表符号）
        || (b.len() <= 9 && b.iter().all(u8::is_ascii_digit))
        // 列表项开头的任务框打到一半：- [、- [ ]（还没有后面的空格）成形后方框整个消失、换成勾选框
        || partial_task(t)
        || all(b'`')
        || all(b'~')
        || b.iter().all(|&x| matches!(x, b'-' | b'=' | b'*' | b'_' | b' '))
}

/// 列表符号后面的任务框还没打完（`- [`、`* [x`、`1. [ ]`，后面还没有空格）
pub(super) fn partial_task(t: &str) -> bool {
    let rest = if let Some(r) = t.strip_prefix(['-', '*', '+']) {
        r
    } else {
        let d = t.bytes().take_while(u8::is_ascii_digit).count();
        match t.as_bytes().get(d) {
            Some(b'.' | b')') if d > 0 && d <= 9 => &t[d + 1..],
            _ => return false,
        }
    };
    let Some(r) = rest.strip_prefix(' ') else { return false;
    };
    let r = r.trim_start_matches(' ');
    matches!(r, "[" | "[ " | "[x" | "[X" | "[ ]" | "[x]" | "[X]")
}

/// 流式输出途中的原文 → 适合此刻解析的文本（见模块说明）。只看末尾：前面已经成形的部分原样保留
#[cfg(test)]
pub(crate) fn stabilize(text: &str) -> Cow<'_, str> {
    stabilize_with(text, None)
}

/// 补齐时已经扫过的整行（原文）与扫到那里还开着的围栏代码块：流式输出时下一次从那里接着扫（见 LiveCache）
#[derive(Default)]
pub(super) struct FenceScan {
    pub(super) seen: String,
    pub(super) open: Option<(u8, usize)>,
}

/// 同 stabilize；scan 不为 None 时，前面扫过、没有变的整行不再扫一遍
pub(super) fn stabilize_with<'a>(text: &'a str, scan: Option<&mut FenceScan>) -> Cow<'a, str> {
    let (head, last) = match text.rfind('\n') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        None => ("", text),
    };
    // 末尾是否在没闭合的围栏代码块里
    let mut fresh = FenceScan::default();
    let scan = scan.unwrap_or(&mut fresh);
    if !head.starts_with(scan.seen.as_str()) {
        *scan = FenceScan::default();
    }
    let mut open = scan.open;
    for line in head[scan.seen.len()..].split_terminator('\n') {
        match (open, fence(line)) {
            (None, Some(f)) => open = Some(f),
            (Some((c, n)), Some((c2, n2))) if c == c2 && n2 >= n && line.trim().bytes().all(|x| x == c) => open = None,
            _ => {}
        }
    }
    scan.seen.push_str(&head[scan.seen.len()..]);
    scan.open = open;
    if let Some((c, _)) = open {
        // 代码块里：正在输入的收尾围栏（` 或 ``）先不显示，其余照常
        let t = last.trim_start();
        return if !t.is_empty() && t.bytes().all(|x| x == c) { Cow::Borrowed(head) } else { Cow::Borrowed(text) };
    }

    let mut end = if partial_block_line(last) { head.len() } else { text.len() };

    // 末尾一串以 | 开头的行还没有完整的分隔行：表格没成形，先不显示（成形后整张表以表格出现）。
    // 从末尾往前只看这一串行：原实现每到一段回复都把全文切成行、收集进一个 Vec，只为看最后几行
    let body = &text[..end];
    let (mut first, mut second): (Option<(usize, &str)>, Option<&str>) = (None, None);
    let mut at = body.len();
    for l in body.split_inclusive('\n').rev() {
        if !l.trim_start().starts_with('|') {
            break;
        }
        at -= l.len();
        // 倒着走：最后记下的是这串行的第一行，它之前记下的是第二行（应是分隔行）
        second = first.map(|(_, l)| l);
        first = Some((at, l));
    }
    if let Some((start, _)) = first {
        let formed = second.is_some_and(|l| l.ends_with('\n') && is_table_delim(l));
        if !formed {
            end = start;
        } else {
            // 表格成形了，新的一行只打出了开头的 |：解析成一格写着 | 的单元格，下一个字到了又换成内容
            let line = body.rfind('\n').map_or(0, |i| i + 1);
            if body[line..].trim() == "|" {
                end = line;
            }
        }
    }

    let body = &text[..end];
    match close_inline(body) {
        Some(fixed) => Cow::Owned(fixed),
        None => Cow::Borrowed(body),
    }
}

/// 末段里没收尾的行内标记：有内容的补上收尾（插在末尾空白之前），刚开了个头、后面还没有内容的先截掉。
/// 不需要改动时返回 None
pub(super) fn close_inline(body: &str) -> Option<String> {
    // 末段：最后一个空行之后
    let para = body.rfind("\n\n").map_or(0, |i| i + 2);
    let seg = &body[para..];
    let b = seg.as_bytes();
    #[derive(Clone, Copy, PartialEq)]
    enum M {
        Code(usize),
        Bold,
        Italic,
        Strike,
        Url,
    }
    let mut open: Vec<(M, usize)> = Vec::new();
    // 末尾先不显示的一截（段内字节位置）：收尾标记、转义只打出了一半
    let mut hold: Option<usize> = None;
    let ws = |i: usize| b.get(i).is_none_or(|c| c.is_ascii_whitespace());
    // 当前行从行首到 blank_to 是否全是空白：随扫描推进增量维护，不必每遇到一个星号都回头找行首（长行里成串的星号会变成平方级）
    let (mut blank, mut blank_to) = (true, 0usize);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        // 反斜杠每次只跳过两个字节、用不上 run：成串的反斜杠若每一步都把余下的整串再数一遍，会退化成平方级
        // （6 万个约 1 秒，流式输出时每到一段都要卡一次）。代码片段里的反斜杠逐个跳过，结果相同
        let run = if c == b'\\' { 1 } else { b[i..].iter().take_while(|&&x| x == c).count() };
        if c == b'\n' {
            (blank, blank_to) = (true, i + run);
        }
        if let Some(&(M::Code(k), _)) = open.last() {
            if c == b'`' && run == k {
                open.pop();
            } else if c == b'`' && run < k && i + run == b.len() {
                // 停在末尾、比开头短的一串反引号：收尾正打到一半（``x` 再来一个 ` 才收尾）。照常补上收尾的话
                // 两串连成更长的一串、对不上开头，整段一下子变回带反引号的原文，下一个字又变回代码，这段字重播两遍入场
                hold = Some(i);
            }
            i += run;
            continue;
        }
        let room = open.len() < MAX_OPEN_MARKS;
        match c {
            b'\\' => {
                if b.get(i + 1) == Some(&b'\n') {
                    (blank, blank_to) = (true, i + 2);
                }
                // 末尾的反斜杠：下一个字到了才知道是转义（\* 显示成 *）还是它自己，先不显示
                if i + 1 == b.len() {
                    hold = Some(i);
                }
                i += 2;
                continue;
            }
            b'`' if room => open.push((M::Code(run), i)),
            b'*' => {
                if blank && blank_to < i {
                    blank = seg[blank_to..i].chars().all(char::is_whitespace);
                    blank_to = i;
                }
                let line_start = blank;
                // 行首的 `* ` 是列表符号
                if !(line_start && run == 1 && ws(i + 1)) {
                    let closing = i > 0 && !ws(i - 1);
                    // 停在文本末尾的一串星号：可能是刚打出的开头，先按开头记下（后面没有内容，会被截掉）
                    let opening = !ws(i + run) || i + run == b.len();
                    let mut toggle = |m: M| {
                        if let Some(k) = open.iter().rposition(|o| o.0 == m).filter(|_| closing) {
                            open.truncate(k);
                        } else if opening && open.len() < MAX_OPEN_MARKS {
                            open.push((m, i));
                        }
                    };
                    match run {
                        1 => toggle(M::Italic),
                        2 => toggle(M::Bold),
                        3 => {
                            toggle(M::Bold);
                            toggle(M::Italic);
                        }
                        _ => {}
                    }
                }
            }
            // 末尾单独一个 ~：可能是 ~~ 的前一半（开头或收尾），照常显示的话收尾时 ~~x~ 补成 ~~x~~~ 对不上，整段变回原文
            b'~' if run == 1 && i + 1 == b.len() => hold = Some(i),
            b'~' if run == 2 => {
                if let Some(k) = open.iter().rposition(|o| o.0 == M::Strike).filter(|_| i > 0 && !ws(i - 1)) {
                    open.truncate(k);
                } else if room && (!ws(i + 2) || i + 2 == b.len()) {
                    open.push((M::Strike, i));
                }
            }
            b']' if b.get(i + 1) == Some(&b'(') => {
                if room {
                    open.push((M::Url, i + 1));
                }
                i += 2;
                continue;
            }
            b')' => {
                if let Some(k) = open.iter().rposition(|o| o.0 == M::Url) {
                    open.truncate(k);
                }
            }
            _ => {}
        }
        i += run;
    }
    if open.is_empty() && hold.is_none() {
        return None;
    }
    let mut out = body.to_owned();
    // 先扣下末尾那一截，再按扣下之后的文本补收尾（扣下的都在最里层的标记之后）
    if let Some(h) = hold {
        out.truncate(para + h);
        open.retain(|&(_, pos)| pos < h);
    }
    while let Some((m, pos)) = open.pop() {
        let at = para + pos;
        let len = match m {
            M::Code(k) => k,
            M::Bold | M::Strike => 2,
            M::Italic | M::Url => 1,
        };
        if m != M::Url && out.get(at + len..).is_none_or(|rest| rest.trim().is_empty()) {
            // 刚打开、后面还没有内容：先不显示这个标记
            out.truncate(at);
            continue;
        }
        let closer = match m {
            M::Code(k) => "`".repeat(k),
            M::Bold => "**".into(),
            M::Italic => "*".into(),
            M::Strike => "~~".into(),
            M::Url => ")".into(),
        };
        let trimmed = out.trim_end().len();
        out.insert_str(trimmed, &closer);
    }
    Some(out)
}
