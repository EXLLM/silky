//! 把原文解析成块结构：整段的 parse 与流式的增量解析 parse_live（缓存扫过的部分）。

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};

use super::*;

/// left：这条回复还能拆出多少块（见 MAX_PIECES）
pub(super) fn parse_body(src: &str, left: &mut usize) -> Vec<Block> {
    parse_norm(&crate::text::math::normalize_delims(src), left, None)
}

/// 顶层块在解析的文字里的位置：(后面隔着空行再写什么都续不到它身上, 开头, 结尾)。见 LiveCache::cut
pub(super) type Marks = Vec<(bool, usize, usize)>;

/// parse_body 去掉公式定界符的预处理（src 已经处理过）。marks 不为 None 时记下各顶层块的位置
pub(super) fn parse_norm(src: &str, left: &mut usize, mut marks: Option<&mut Marks>) -> Vec<Block> {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_MATH;
    let mut b = Builder::default();
    let mut rest = None;
    let (mut depth, mut open) = (0usize, None);
    for (ev, range) in Parser::new_ext(src, opts).into_offset_iter() {
        // 只在块的开头切：结束事件的区间是整个块，从那里切的话前面的内容会再出现一遍
        if b.pieces >= *left && b.leaf.is_none() && matches!(ev, Event::Start(_) | Event::Rule) {
            rest = src.get(range.start..);
            break;
        }
        if let Some(m) = marks.as_deref_mut() {
            match &ev {
                Event::Start(tag) => {
                    if depth == 0 {
                        // 段落、标题、围栏代码块、表格、引用隔着空行就结束了；列表、缩进代码块、HTML 块隔着空行还能续上
                        let closed = matches!(tag, Tag::Paragraph | Tag::Heading { .. } | Tag::CodeBlock(CodeBlockKind::Fenced(_)) | Tag::Table(_) | Tag::BlockQuote(_));
                        open = Some((closed, range.start));
                    }
                    depth += 1;
                }
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    if let Some((closed, start)) = open.take_if(|_| depth == 0) {
                        m.push((closed, start, range.end));
                    }
                }
                Event::Rule if depth == 0 => m.push((true, range.start, range.end)),
                _ => {}
            }
        }
        b.event(ev);
    }
    *left = left.saturating_sub(b.pieces);
    let mut blocks = b.finish().blocks;
    if let Some(rest) = rest.map(str::trim_end).filter(|r| !r.is_empty()) {
        blocks.push(Block::Para(Leaf { text: rest.to_owned().into(), spans: Vec::new() }));
    }
    blocks
}

/// 定稿的回复：思维链切出来，其余按 Markdown 解析
pub(crate) fn parse(src: &str) -> Doc {
    let mut blocks = Vec::new();
    let mut left = MAX_PIECES;
    for part in split_think(src) {
        match part {
            Part::Body(t) => blocks.extend(parse_body(t, &mut left)),
            // 输出到一半被截断、结束标记再也不会来：后面的全是思考内容，但已经不在思考了
            Part::Think(t, _) => blocks.push(Block::Think { blocks: parse_body(t, &mut left), open: false }),
        }
    }
    in_order(blocks)
}

/// 流式输出时的解析缓存（见 parse_live_with）。每到一段字都从头解析整条回复的话，回复越长每帧越慢
/// （带表格、列表、代码的 4 万字节要近 2 毫秒），一条回复写下来是平方级的。已经定型的段落解析一次留着，
/// 之后每帧只解析末尾还在长的那一截，与整条重新解析的结果逐块相同
#[derive(Default)]
pub(crate) struct LiveCache {
    /// 末段之前那些已经完整的段（写完的思维链、它前面的正文）：(原文, 开始时还能拆几块, 块, 之后还能拆几块)
    pub(super) parts: Vec<(String, usize, Vec<Block>, usize)>,
    /// 末段（补齐、去掉公式定界符之后的文字）开头已经定型的一截与它解析出的块
    pub(super) head: String,
    pub(super) head_blocks: Vec<Block>,
    /// 解析这一截之前、之后还能拆几块
    pub(super) head_left: (usize, usize),
    /// 切思维链、补齐末段时扫过的进度
    pub(super) split: SplitScan,
    pub(super) fences: FenceScan,
}

impl LiveCache {
    /// 末段：src 已按流式补齐（见 stabilize）
    pub(super) fn tail(&mut self, src: &str, left: &mut usize) -> Vec<Block> {
        let text = crate::text::math::normalize_delims(src);
        let text = text.as_ref();
        // 链接的引用定义（`[x]: 网址`）在全文里都起作用，前后分开解析就对不上：有疑似的就整段解析
        let refs = text.contains("]:");
        // 预处理只改末尾（补齐半截标记、扣下没写完的行）和成对的定界符：前面定型的那截一个字都没变才能接着用，
        // 变了（后面来的定界符与前面的配上了对）就整段重来
        let reuse = !refs && !self.head.is_empty() && self.head_left.0 == *left && text.starts_with(self.head.as_str());
        if !reuse {
            self.head.clear();
            self.head_blocks.clear();
            self.head_left = (*left, *left);
        }
        let rest = &text[self.head.len()..];
        let mut l = self.head_left.1;
        let mut marks = Marks::new();
        let tail = parse_norm(rest, &mut l, (!refs).then_some(&mut marks));
        let mut out = Vec::with_capacity(self.head_blocks.len() + tail.len());
        out.extend_from_slice(&self.head_blocks);
        // 定型的那截往后挪：最后一处切点之前的块下一帧不用再解析。单独解析一遍核对，不一样（没想到的上下文）就不挪
        if let Some(cut) = Self::cut(rest, &marks) {
            let mut lp = self.head_left.1;
            let done = parse_norm(&rest[..cut], &mut lp, None);
            if lp > 0 && tail.starts_with(&done) {
                self.head.push_str(&rest[..cut]);
                self.head_blocks.extend(done);
                self.head_left.1 = lp;
            }
        }
        out.extend(tail);
        *left = l;
        out
    }

    /// 最后一处能切开的地方：一个隔着空行就结束了的顶层块（见 parse_norm），中间只有空白、至少一个空行，
    /// 下一块从这一行开头起。切点前后分开解析与整段解析一样：后面再来什么都续不到前面的块上
    pub(super) fn cut(text: &str, marks: &Marks) -> Option<usize> {
        marks.windows(2).rev().find_map(|w| {
            let ((closed, _, end), (_, start, _)) = (w[0], w[1]);
            let line = text.get(..start)?.rfind('\n').map_or(0, |i| i + 1);
            let blank_from = text[..line.checked_sub(1)?].rfind('\n').map_or(0, |i| i + 1);
            let ok = closed && end <= blank_from && text[end..line].chars().all(char::is_whitespace) && text[blank_from..line].trim().is_empty();
            ok.then_some(line)
        })
    }
}

/// 同 parse_live，已经定型的段落从 cache 里接着用（见 LiveCache）
pub(crate) fn parse_live_with(src: &str, cache: &mut LiveCache) -> Doc {
    let parts = split_think_with(src, &mut cache.split);
    let last = parts.len().saturating_sub(1);
    let mut blocks = Vec::new();
    let mut left = MAX_PIECES;
    // 流式追加时完整段的顺序不变。按位置核对原文和预算，命中时保留缓存本身，只复制输出需要的块。
    let mut complete = 0;
    let mut whole = |t: &str, left: &mut usize| -> Vec<Block> {
        let i = complete;
        complete += 1;
        if let Some((text, before, bs, after)) = cache.parts.get(i) {
            if *before == *left && text == t {
                *left = *after;
                return bs.clone();
            }
        }
        cache.parts.truncate(i);
        let before = *left;
        let bs = parse_body(t, left);
        cache.parts.push((t.to_owned(), before, bs.clone(), *left));
        bs
    };
    let mut tail = None;
    for (i, part) in parts.into_iter().enumerate() {
        match part {
            Part::Body(t) if i == last => tail = Some((stabilize_with(hold_partial_open(t), Some(&mut cache.fences)), false)),
            Part::Think(t, closed) if i == last && !closed => {
                tail = Some((stabilize_with(hold_partial_close(t), Some(&mut cache.fences)), true))
            }
            Part::Body(t) => blocks.extend(whole(t, &mut left)),
            Part::Think(t, _) => blocks.push(Block::Think { blocks: whole(t, &mut left), open: false }),
        }
    }
    cache.parts.truncate(complete);
    if let Some((t, think)) = tail {
        let bs = cache.tail(&t, &mut left);
        if think {
            blocks.push(Block::Think { blocks: bs, open: true });
        } else {
            blocks.extend(bs);
        }
    }
    in_order(blocks)
}

/// 流式输出途中的回复：前面的段已经成形，只有最后一段停在半截上。
/// 半截的标签（`<thi`、`</thin`）先扣下：显示出来过一会儿又要消失。
/// 应用里用的是带缓存的 parse_live_with；这里每次整条解析，测试拿它作对照
#[cfg(test)]
pub(crate) fn parse_live(src: &str) -> Doc {
    let parts = split_think(src);
    let last = parts.len().saturating_sub(1);
    let mut blocks = Vec::new();
    let mut left = MAX_PIECES;
    for (i, part) in parts.into_iter().enumerate() {
        match part {
            Part::Body(t) if i == last => blocks.extend(parse_body(&stabilize(hold_partial_open(t)), &mut left)),
            Part::Body(t) => blocks.extend(parse_body(t, &mut left)),
            Part::Think(t, closed) if i == last && !closed => {
                blocks.push(Block::Think { blocks: parse_body(&stabilize(hold_partial_close(t)), &mut left), open: true });
            }
            Part::Think(t, _) => blocks.push(Block::Think { blocks: parse_body(t, &mut left), open: false }),
        }
    }
    in_order(blocks)
}
