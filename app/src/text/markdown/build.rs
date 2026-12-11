//! 把 pulldown-cmark 的事件拼成块：Builder 逐个事件推进，叶子与框架的入栈、出栈。

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Tag, TagEnd};
use silky_flat::Str;

use super::*;

pub(super) enum Frame {
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<Item> },
    Item { task: Option<bool>, blocks: Vec<Block> },
    Table { aligns: Vec<Align>, rows: Vec<Vec<Leaf>>, row: Vec<Leaf> },
}

pub(super) enum LeafKind {
    Para,
    Heading(u8),
    Code(Str),
    Cell,
}

#[derive(Default)]
pub(super) struct Builder {
    pub(super) root: Vec<Block>,
    pub(super) stack: Vec<Frame>,
    /// 超过 MAX_NEST 层、没有压栈的引用 / 列表 / 列表项：对应的结束事件到来时只计数，不出栈
    pub(super) flattened: usize,
    /// 已经拆出多少块（见 MAX_PIECES）
    pub(super) pieces: usize,
    pub(super) leaf: Option<(LeafKind, String, Vec<Span>)>,
    /// 刚放下一行独立的公式：后面再有字就先换行
    pub(super) break_after: bool,
    pub(super) bold: u16,
    pub(super) italic: u16,
    pub(super) strike: u16,
    pub(super) link: u16,
}

pub(super) fn heading_level(l: HeadingLevel) -> u8 {
    match l {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

impl Builder {
    pub(super) fn style(&self) -> u8 {
        let mut s = 0;
        if self.bold > 0 {
            s |= style::BOLD;
        }
        if self.italic > 0 {
            s |= style::ITALIC;
        }
        if self.strike > 0 {
            s |= style::STRIKE;
        }
        if self.link > 0 {
            s |= style::LINK;
        }
        s
    }

    pub(super) fn open_leaf(&mut self, kind: LeafKind) {
        self.flush_leaf();
        self.leaf = Some((kind, String::new(), Vec::new()));
    }

    /// 行内文字：紧凑列表项里的文字不在 Paragraph 里，没有打开的叶子时隐式开一段
    pub(super) fn push_text(&mut self, t: &str, extra: u8) {
        if t.is_empty() {
            return;
        }
        if std::mem::take(&mut self.break_after) && !t.starts_with('\n') && self.leaf.is_some() {
            self.push_text("\n", 0);
        }
        let st = self.style() | extra;
        let (_, text, spans) = self.leaf.get_or_insert_with(|| (LeafKind::Para, String::new(), Vec::new()));
        let start = text.len() as u32;
        text.push_str(t);
        let end = text.len() as u32;
        if st != 0 {
            match spans.last_mut() {
                Some(s) if s.end == start && s.style == st => s.end = end,
                _ => spans.push(Span { start, end, style: st }),
            }
        }
    }

    pub(super) fn flush_leaf(&mut self) {
        self.break_after = false;
        let Some((kind, mut text, mut spans)) = self.leaf.take() else { return;
        };
        self.pieces += 1;
        let keep = text.trim_end().len();
        text.truncate(keep);
        spans.retain_mut(|s| {
            s.end = s.end.min(keep as u32);
            s.start < s.end
        });
        let leaf = Leaf { text: text.into(), spans };
        match kind {
            LeafKind::Para if leaf.text.trim().is_empty() => {}
            LeafKind::Para => self.push_block(Block::Para(leaf)),
            LeafKind::Heading(l) => self.push_block(Block::Heading(l, leaf)),
            LeafKind::Code(lang) => self.push_block(Block::Code { lang, leaf }),
            LeafKind::Cell => {
                if let Some(Frame::Table { row, .. }) = self.stack.last_mut() {
                    row.push(leaf);
                }
            }
        }
    }

    pub(super) fn push_block(&mut self, b: Block) {
        match self.stack.last_mut() {
            Some(Frame::Quote(v) | Frame::Item { blocks: v, .. }) => v.push(b),
            // 列表里直接出现的块（不该发生）：包进一个列表项
            Some(Frame::List { items, .. }) => items.push(Item { task: None, blocks: vec![b] }),
            Some(Frame::Table { .. }) => {}
            None => self.root.push(b),
        }
    }

    /// 开始一层引用 / 列表 / 列表项；已经嵌套到 MAX_NEST 层时不再加深，内容并进当前这一层
    pub(super) fn push_frame(&mut self, f: Frame) {
        self.flush_leaf();
        if self.stack.len() >= MAX_NEST {
            self.flattened += 1;
        } else {
            self.stack.push(f);
        }
    }

    pub(super) fn pop_frame(&mut self) {
        self.flush_leaf();
        match self.stack.pop() {
            Some(Frame::Quote(v)) => self.push_block(Block::Quote(v)),
            Some(Frame::List { start, items }) => self.push_block(Block::List { start, items }),
            Some(Frame::Item { task, blocks }) => match self.stack.last_mut() {
                Some(Frame::List { items, .. }) => items.push(Item { task, blocks }),
                _ => blocks.into_iter().for_each(|b| self.push_block(b)),
            },
            Some(Frame::Table { aligns, rows, .. }) if !rows.is_empty() => self.push_block(Block::Table { aligns, rows }),
            Some(Frame::Table { .. }) | None => {}
        }
    }

    pub(super) fn event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => {
                if matches!(self.leaf, Some((LeafKind::Code(_), ..))) {
                    if let Some((_, text, _)) = self.leaf.as_mut() {
                        text.push_str(&t);
                    }
                } else {
                    self.push_text(&t, 0);
                }
            }
            Event::Code(t) => self.push_text(&t, style::CODE),
            Event::InlineMath(t) => self.push_text(&crate::text::math::to_unicode(&t), style::MATH),
            // 独占一行的公式：前后换行，自成一行
            Event::DisplayMath(t) => {
                let at_line_start = self.leaf.as_ref().is_none_or(|(_, text, _)| text.is_empty() || text.ends_with('\n'));
                if !at_line_start {
                    self.push_text("\n", 0);
                }
                self.push_text(&crate::text::math::to_unicode(t.trim()), style::MATH);
                self.break_after = true;
            }
            Event::Html(t) | Event::InlineHtml(t) => self.push_text(&t, 0),
            Event::FootnoteReference(t) => self.push_text(&format!("[{t}]"), 0),
            // 聊天回复里单个换行几乎都是想换行：按硬换行处理
            Event::SoftBreak | Event::HardBreak => self.push_text("\n", 0),
            Event::Rule => {
                self.flush_leaf();
                self.pieces += 1;
                self.push_block(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                if let Some(Frame::Item { task, .. }) = self.stack.last_mut() {
                    *task = Some(done);
                }
            }
        }
    }

    pub(super) fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => self.open_leaf(LeafKind::Para),
            Tag::Heading { level, .. } => self.open_leaf(LeafKind::Heading(heading_level(level))),
            Tag::CodeBlock(kind) => {
                let lang = match kind {
                    // 信息串整个留着：语言后面还可能写着文件名、`file:名字 base64`（见 outfile::code_file）
                    CodeBlockKind::Fenced(info) => info.trim().to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.open_leaf(LeafKind::Code(lang.into()));
            }
            Tag::BlockQuote(_) => self.push_frame(Frame::Quote(Vec::new())),
            Tag::List(start) => self.push_frame(Frame::List { start, items: Vec::new() }),
            Tag::Item => self.push_frame(Frame::Item { task: None, blocks: Vec::new() }),
            Tag::Table(aligns) => {
                self.flush_leaf();
                let aligns = aligns
                    .into_iter()
                    .map(|a| match a {
                        Alignment::Center => Align::Center,
                        Alignment::Right => Align::Right,
                        Alignment::Left | Alignment::None => Align::Left,
                    })
                    .collect();
                self.stack.push(Frame::Table { aligns, rows: Vec::new(), row: Vec::new() });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(Frame::Table { row, .. }) = self.stack.last_mut() {
                    row.clear();
                }
            }
            Tag::TableCell => self.open_leaf(LeafKind::Cell),
            Tag::Emphasis => self.italic = self.italic.saturating_add(1),
            Tag::Strong => self.bold = self.bold.saturating_add(1),
            Tag::Strikethrough => self.strike = self.strike.saturating_add(1),
            Tag::Link { .. } => self.link = self.link.saturating_add(1),
            // 图片显示替代文字
            Tag::Image { .. } => self.italic = self.italic.saturating_add(1),
            Tag::FootnoteDefinition(_)
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::MetadataBlock(_) => self.flush_leaf(),
            Tag::Superscript | Tag::Subscript => {}
        }
    }

    pub(super) fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock => {
                if let Some((LeafKind::Code(_), text, _)) = self.leaf.as_mut() {
                    // 代码块末尾的换行不是内容
                    while text.ends_with('\n') {
                        text.pop();
                    }
                }
                self.flush_leaf();
            }
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item if self.flattened > 0 => {
                self.flush_leaf();
                self.flattened -= 1;
            }
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item | TagEnd::Table => self.pop_frame(),
            TagEnd::TableHead | TagEnd::TableRow => {
                self.flush_leaf();
                if let Some(Frame::Table { rows, row, .. }) = self.stack.last_mut() {
                    rows.push(std::mem::take(row));
                }
            }
            TagEnd::TableCell => self.flush_leaf(),
            TagEnd::Emphasis | TagEnd::Image => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => self.link = self.link.saturating_sub(1),
            TagEnd::FootnoteDefinition
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::MetadataBlock(_) => self.flush_leaf(),
            TagEnd::Superscript | TagEnd::Subscript => {}
        }
    }

    pub(super) fn finish(mut self) -> Doc {
        self.flush_leaf();
        while !self.stack.is_empty() {
            self.pop_frame();
        }
        Doc { blocks: self.root }
    }
}
