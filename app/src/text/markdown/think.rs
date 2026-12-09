//! 思维链：从原文切出 <think> / <thinking> 段，以及围栏代码块里的标签不算数的扫描。

use std::borrow::Cow;
use std::ops::Range;

use super::*;

/// 发给模型的上下文不带思维链：省篇幅，模型也不需要看自己之前的思考
pub(crate) fn strip_think(src: &str) -> Cow<'_, str> {
    let parts = split_think(src);
    if !parts.iter().any(|p| matches!(p, Part::Think(..))) {
        return Cow::Borrowed(src);
    }
    let body: String = parts.iter().filter_map(|p| if let Part::Body(t) = p { Some(*t) } else { None }).collect();
    Cow::Owned(body.trim().to_owned())
}

pub(super) const THINK_NAMES: [&str; 2] = ["think", "thinking"];
/// 自定的标签名最长几个字
pub(crate) const MAX_TAG: usize = 24;

static CUSTOM: std::sync::RwLock<Option<&'static str>> = std::sync::RwLock::new(None);

/// 另外认一个思考标签（设置里写的，见 Settings::think_tag）：只要字母、数字、横线、下划线，think、thinking 不用写
pub(crate) fn set_think_tag(tag: &str) {
    let tag = tag.trim().trim_start_matches('<').trim_end_matches('>').to_ascii_lowercase();
    let ok = !tag.is_empty() && tag.len() <= MAX_TAG && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && !THINK_NAMES.contains(&tag.as_str());
    let Ok(mut w) = CUSTOM.write() else { return };
    if w.is_some_and(|t| t == tag) {
        return;
    }
    // 设置里改一次才漏一个小字符串：标签名要活得和解析出来的段落一样久
    *w = ok.then(|| &*Box::leak(tag.into_boxed_str()));
}

/// 认得的思考标签名
pub(super) fn think_names() -> impl Iterator<Item = &'static str> {
    THINK_NAMES.into_iter().chain(CUSTOM.read().ok().and_then(|r| *r))
}

/// 回复切成的一段
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Part<'a> {
    Body(&'a str),
    /// 思维链的内容，以及结束标记是否到了
    Think(&'a str, bool),
}

/// 忽略大小写地以 prefix 开头（prefix 是 ASCII，切点一定在字符边界上）
pub(super) fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes().get(..prefix.len()).is_some_and(|h| h.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// 标签在 at 处：(标签名, 标记之后的字节位置)
pub(super) fn tag_at(s: &str, at: usize) -> Option<(&'static str, usize)> {
    let rest = &s[at..];
    think_names().find_map(|name| {
        let closes = rest.as_bytes().get(name.len() + 1) == Some(&b'>');
        (rest.starts_with('<') && starts_with_ci(&rest[1..], name) && closes).then_some((name, at + name.len() + 2))
    })
}

/// 行里的开始标记：(标签名, 标记的开头, 标记之后的字节位置)。
/// 行首的标记照常算（最多三个空格，再多就是缩进代码块了）；句中的只认作为这一行最后的内容的标记，
/// 例如 `答案<thinking>`，思考从下一行开始。后面还有字的 `<think>` 是在提到标签（`这里用 <think> 标签`），不算
pub(super) fn open_tag(line: &str) -> Option<(&'static str, usize, usize)> {
    open_tag_from(line, 0).0
}

/// 一个 `<` 是不是开始标记，最多要看它后面这么多字节：最长的标记（`<thinking>`）再加紧跟着的一个字
pub(super) const TAG_REACH: usize = MAX_TAG + 2 + 4;

/// 同 open_tag，但 from 之前的 `<` 已经确定不是开始标记，不再看。另外返回下一次从哪里看起：
/// line 只会在后面接上字（流式输出的同一行），离行尾超过 TAG_REACH 的 `<` 结论不会再变
pub(super) fn open_tag_from(line: &str, from: usize) -> (Option<(&'static str, usize, usize)>, usize) {
    let b = line.as_bytes();
    // 前导空格最多数到 4 个：再多就是缩进代码块，不必数完
    let pad = b.iter().take(4).take_while(|&&c| c == b' ').count();
    if from <= pad && pad <= 3 {
        if let Some((name, inner)) = tag_at(line, pad) {
            return (Some((name, pad, inner)), from);
        }
    }
    let mut i = from;
    while let Some(off) = b.get(i..).and_then(|rest| rest.iter().position(|&c| c == b'<')) {
        let at = i + off;
        i = at + 1;
        let before = &line[..at];
        if before.trim_end().is_empty() || before.ends_with('`') {
            continue;
        }
        let Some((name, inner)) = tag_at(line, at) else { continue;
        };
        // 标签后面紧跟空白的是在提到它（“用 <think> 标签”），紧跟内容或行尾的才是开始
        let next = line[inner..].chars().next();
        if next.is_none_or(|c| !c.is_whitespace()) {
            return (Some((name, at, inner)), from);
        }
    }
    (None, from.max(line.len().saturating_sub(TAG_REACH)))
}

/// fence(line) 不会再因为后面接上的字而变了：开头的空格与围栏标记已经数完（信息串里后来出现反引号的除外，见 BodyScan::fence_of）
pub(super) fn fence_settled(line: &str) -> bool {
    let t = line.trim_start_matches(' ');
    match t.as_bytes().first() {
        None => line.len() > 3,
        Some(&c) => line.len() - t.len() > 3 || (c != b'`' && c != b'~') || t.bytes().any(|x| x != c),
    }
}

/// 第一个匹配的结束标记：(标记开始, 标记之后)。思考内容里提到另一种标签不算。
/// 模型有时把结束标记写成开始标记（`<thinking>…<thinking>`），同名的开始标记也算结束
pub(super) fn close_tag(s: &str, name: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(i) = s[from..].find('<') {
        let at = from + i;
        let rest = &s[at + 1..];
        let body = rest.strip_prefix('/').unwrap_or(rest);
        if starts_with_ci(body, name) && body.as_bytes().get(name.len()) == Some(&b'>') {
            let after = at + 1 + (rest.len() - body.len()) + name.len() + 1;
            return Some((at, after));
        }
        from = at + 1;
    }
    None
}

/// 过了这一行之后还开着的围栏代码块
pub(super) fn next_fence(open: Option<(u8, usize)>, line: &str) -> Option<(u8, usize)> {
    next_fence_with(open, line, fence(line))
}

/// 同 next_fence，fence(line) 已经算好
pub(super) fn next_fence_with(open: Option<(u8, usize)>, line: &str, fenced: Option<(u8, usize)>) -> Option<(u8, usize)> {
    match (open, fenced) {
        (None, Some(f)) => Some(f),
        (Some((c, n)), Some((c2, n2))) if c == c2 && n2 >= n && line.trim().bytes().all(|x| x == c) => None,
        _ => open,
    }
}

/// 流式输出时判断某个位置是不是正文（不在思维链、围栏代码块、行内代码里）。思维链与围栏的判断与 split_think 一致。
/// 记着走到了哪里，整段回复的扫描是线性的
#[derive(Default)]
pub(crate) struct BodyScan {
    /// 当前行（或还开着的思维链内容）的开头
    pub(super) at: usize,
    pub(super) fence: Option<(u8, usize)>,
    pub(super) think: Option<&'static str>,
    /// 当前行的结尾找到了哪里，nl 为已经找到换行符
    pub(super) end: usize,
    pub(super) nl: bool,
    /// 当前行的行首判断过了，以及判断的结果：这一行在围栏里
    pub(super) head: Option<bool>,
    /// 这之前的文字看过了：当前行的反引号、思维链的结束标记
    pub(super) seen: usize,
    /// 落在行内代码里
    pub(super) code: bool,
    /// 当前行里这之前的 `<` 都确定不是开始标记（见 open_tag_from）。同一行里的每个工具标记都要问一遍句中的开始标记，
    /// 每次都从行首找起的话，一行里写满标记就是平方的
    pub(super) lt: usize,
    /// 当前行判断围栏时行有多长、判断的结果（见 fence_of）
    pub(super) fence_memo: Option<(usize, Option<(u8, usize)>)>,
}

impl BodyScan {
    /// 移到 at 处开始新的一行
    pub(super) fn line_at(&mut self, at: usize) {
        *self = Self { at, fence: self.fence, think: self.think, end: at, seen: at, lt: at, ..Self::default() };
    }

    /// 当前行（到目前为止的 line）的 fence(line)。行只在后面接上字：开头数完之后，结果只可能因为信息串里出现反引号而变，
    /// 只看新接上的那段
    pub(super) fn fence_of(&mut self, line: &str) -> Option<(u8, usize)> {
        let fenced = match self.fence_memo {
            Some((len, was)) => was.filter(|&(c, _)| c == b'~' || !line.as_bytes().get(len..).unwrap_or_default().contains(&b'`')),
            None if !fence_settled(line) => return fence(line),
            None => fence(line),
        };
        self.fence_memo = Some((line.len(), fenced));
        fenced
    }

    /// src 只在末尾追加，pos 只增不减，pos..upto 这段（标记本身）已经到了。
    /// 这一行的开头算不算围栏，只看到 upto 为止：再往后的字流式输出时还没到，整段读时也不看，切法不同结果才一样
    pub(crate) fn is_body(&mut self, src: &str, pos: usize, upto: usize) -> bool {
        loop {
            if let Some(name) = self.think {
                let from = self.seen;
                // 落在开始标记中间：标记的写法可以自定义，可能正好是 `<think>` 的一部分。这不是正文，也不能倒着切
                if pos < from {
                    return false;
                }
                let Some((_, after)) = close_tag(&src[from..pos], name) else {
                    self.seen = pos;
                    return false;
                };
                self.think = None;
                self.line_at(from + after);
                continue;
            }
            if !self.nl {
                match src[self.end..].find('\n') {
                    Some(i) => {
                        self.end += i + 1;
                        self.nl = true;
                    }
                    None => self.end = src.len(),
                }
            }
            let text = |to: usize| src[self.at..to].trim_end_matches(['\n', '\r']);
            let opens = |line: &str, open: Option<(u8, usize)>| open_tag(line).filter(|_| open.is_none()).map(|(name, _, inner)| (name, inner));
            if self.end <= pos {
                // 整行都在 pos 之前
                let line = text(self.end);
                let open = next_fence(self.fence, line);
                match opens(line, open) {
                    Some((name, inner)) => {
                        self.think = Some(name);
                        self.line_at(self.at + inner);
                    }
                    None => {
                        self.fence = open;
                        self.line_at(self.end);
                    }
                }
                continue;
            }
            // 句中的开始标记要每次都看：标记可能是在两个工具标记之间才写到的。看过的 `<` 不再看（见 lt）
            let line = text(self.end.min(upto));
            let fenced = self.fence_of(line);
            let open = next_fence_with(self.fence, line, fenced);
            if open.is_none() {
                let (found, next) = open_tag_from(line, self.lt - self.at);
                self.lt = self.at + next;
                if let Some((name, _, inner)) = found {
                    self.think = Some(name);
                    self.line_at(self.at + inner);
                    continue;
                }
            }
            if self.head.is_none() {
                self.head = Some(open.is_some());
            }
            if self.head == Some(true) {
                return false;
            }
            self.code ^= src[self.seen..pos].bytes().filter(|&c| c == b'`').count() % 2 == 1;
            self.seen = pos;
            return !self.code;
        }
    }
}

/// 把回复切成正文与思维链。开始标记只认行首、围栏代码块之外：讲解这两个标签的回复里，代码块与句中的 `<think>` 都是普通文字
pub(super) fn split_think(src: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let (mut body_from, mut at) = (0usize, 0usize);
    let mut open: Option<(u8, usize)> = None;
    while at < src.len() {
        let end = src[at..].find('\n').map_or(src.len(), |i| at + i + 1);
        let line = src[at..end].trim_end_matches(['\n', '\r']);
        open = next_fence(open, line);
        let Some((name, tag, inner)) = open_tag(line).filter(|_| open.is_none()) else {
            at = end;
            continue;
        };
        let start = at + tag;
        if start > body_from {
            parts.push(Part::Body(&src[body_from..start]));
        }
        let inner = at + inner;
        match close_tag(&src[inner..], name) {
            Some((close, after)) => {
                parts.push(Part::Think(&src[inner..inner + close], true));
                body_from = inner + after;
                at = body_from;
            }
            None => {
                parts.push(Part::Think(&src[inner..], false));
                return parts;
            }
        }
    }
    if body_from < src.len() {
        parts.push(Part::Body(&src[body_from..]));
    }
    parts
}

/// 切思维链的进度（见 split_think_with）：走到哪了、正文从哪开始、开着的围栏、切好的段（None 为正文，Some 为思维链与结束标记到了没有），
/// 开着的思维链（标签名、内容的开头、找结束标记找到了哪）
#[derive(Clone, Default)]
pub(super) struct SplitState {
    pub(super) at: usize,
    pub(super) body_from: usize,
    pub(super) open: Option<(u8, usize)>,
    pub(super) parts: Vec<(Range<usize>, Option<bool>)>,
    pub(super) think: Option<(&'static str, usize, usize)>,
}

/// 流式输出时切思维链：上一次扫过、这次没变的原文（seen）不再扫，从记下的进度接着走。
/// 只记整行扫完时的进度（没写完的行还会变），以及开着的思维链里结束标记找到了哪
#[derive(Default)]
pub(super) struct SplitScan {
    pub(super) seen: String,
    pub(super) state: SplitState,
}

/// 同 split_think，前面没变的部分从 scan 接着扫
pub(super) fn split_think_with<'a>(src: &'a str, scan: &mut SplitScan) -> Vec<Part<'a>> {
    if !src.starts_with(scan.seen.as_str()) {
        *scan = SplitScan::default();
    }
    let mut st = scan.state.clone();
    // 记下的进度与它依赖的原文长度；扫到没写完的行之后不再记
    let (mut keep, mut valid, mut settled) = (st.clone(), scan.seen.len(), true);
    loop {
        if let Some((name, inner, searched)) = st.think {
            // 结束标记可能跨在上次找到的位置上：往回退一个标记的长度接着找
            let mut from = searched.saturating_sub(name.len() + 3).max(inner);
            while !src.is_char_boundary(from) {
                from -= 1;
            }
            match close_tag(&src[from..], name) {
                Some((close, after)) => {
                    st.parts.push((inner..from + close, Some(true)));
                    st.body_from = from + after;
                    st.at = st.body_from;
                    st.think = None;
                }
                None => {
                    st.think = Some((name, inner, src.len()));
                    if settled {
                        (keep, valid) = (st.clone(), src.len());
                    }
                    break;
                }
            }
        }
        if st.at >= src.len() {
            break;
        }
        let nl = src[st.at..].find('\n');
        let end = nl.map_or(src.len(), |i| st.at + i + 1);
        let line = src[st.at..end].trim_end_matches(['\n', '\r']);
        st.open = next_fence(st.open, line);
        settled &= nl.is_some();
        match open_tag(line).filter(|_| st.open.is_none()) {
            Some((name, tag, inner)) => {
                let start = st.at + tag;
                if start > st.body_from {
                    st.parts.push((st.body_from..start, None));
                }
                st.think = Some((name, st.at + inner, st.at + inner));
            }
            None => {
                st.at = end;
                if settled {
                    (keep, valid) = (st.clone(), st.at);
                }
            }
        }
    }
    scan.seen.push_str(&src[scan.seen.len()..valid.max(scan.seen.len())]);
    scan.state = keep;
    let mut parts: Vec<Part<'a>> = st.parts.iter().map(|(r, think)| match think {
        None => Part::Body(&src[r.clone()]),
        Some(closed) => Part::Think(&src[r.clone()], *closed),
    }).collect();
    match st.think {
        Some((_, inner, _)) => parts.push(Part::Think(&src[inner..], false)),
        None if st.body_from < src.len() => parts.push(Part::Body(&src[st.body_from..])),
        None => {}
    }
    parts
}

/// 末尾这串字符是不是 tag 的开头（还没写完）
pub(super) fn ends_with_partial(s: &str, tag: &str) -> Option<usize> {
    (1..tag.len()).rev().find(|&n| s.len() >= n && s.is_char_boundary(s.len() - n) && s[s.len() - n..].eq_ignore_ascii_case(&tag[..n])).map(|n| s.len() - n)
}

/// 末尾是还没写完的开始标记（行首或句中）：先不显示
pub(super) fn hold_partial_open(body: &str) -> &str {
    let cut = think_names().filter_map(|name| ends_with_partial(body, &format!("<{name}>"))).min();
    cut.map_or(body, |c| &body[..c])
}

/// 思考内容的末尾是还没写完的结束标记：先不显示
pub(super) fn hold_partial_close(think: &str) -> &str {
    let cut = think_names().flat_map(|name| [format!("</{name}>"), format!("<{name}>")]).filter_map(|tag| ends_with_partial(think, &tag)).min();
    cut.map_or(think, |c| &think[..c])
}
