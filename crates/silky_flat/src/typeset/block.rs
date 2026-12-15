//! TextBlock：一段排好的文字（若干行），取行、量宽、找位置。

use std::sync::Arc;

use smallvec::SmallVec;

use crate::geometry::*;
use crate::Str;

use super::*;

/// paragraphs 的一个段落（按换行符分开），可能折成几行
#[derive(Clone, Debug, Default)]
pub struct TextBlock {
    pub shape: Arc<LineShape>,
    /// 折成的各行从哪开始（至少一行）
    pub rows: SmallVec<[RowStart; 1]>,
    pub width: Option<Px>,
    pub text: Str,
    pub inks: InkRuns,
    /// 只有含从右到左文字的段落才有
    pub(super) visual: Option<Arc<VisualLines>>,
    /// 从右到左的段落在所在块里靠右时整体右移多少（见 set_block_width）
    pub(super) block_offset: Px,
}

impl TextBlock {
    /// 同 new，折行与双向重排的结果优先取上次算好的
    pub(super) fn wrapped(layout: Arc<LineShape>, wrap_width: Option<Px>, text: Str, inks: InkRuns) -> Self {
        let width = wrap_width.filter(|w| layout.width > *w);
        if width.is_none() && layout.clusters.is_empty() && !text.contains('\n') {
            return Self {
                shape: layout,
                rows: smallvec::smallvec![RowStart::default()],
                width: wrap_width,
                text,
                inks,
                visual: None,
                block_offset: Px(0.0),
            };
        }
        let bits = width.map_or(u32::MAX, |w| (w.0 * 1000.0).round().to_bits());
        let hit = {
            let mut memo = layout.wraps.0.lock();
            memo.iter().position(|w| w.width == bits).map(|i| {
                memo[i..].rotate_left(1);
                memo.last().unwrap().clone()
            })
        };
        let w = hit.unwrap_or_else(|| {
            let rows = width.map_or_else(|| smallvec::smallvec![RowStart::default()], |w| wrap(&layout, &text, w));
            let visual = VisualLines::new(&layout, &rows, &text);
            let w = Wrapped { width: bits, rows, visual };
            let mut memo = layout.wraps.0.lock();
            if memo.len() == 4 {
                memo.remove(0);
            }
            memo.push(w.clone());
            w
        });
        Self { shape: layout, rows: w.rows, width: wrap_width, text, inks, visual: w.visual, block_offset: Px(0.0) }
    }

    /// 最小内容宽度：在所有允许断行处都断开后最宽的那一段（段尾的空白挂在行外，不算）。
    /// 收缩的格子（表格单元格）最窄到这里，再窄字就要从词中间断开了
    pub fn min_content_width(&self) -> Px {
        let l = &self.shape;
        let text = self.text.as_ref();
        let mut lb = unicode_linebreak::linebreaks(text);
        let mut next_break = lb.next().map(|(p, _)| p);
        let flat = &l.stamps;
        let (mut widest, mut start, mut ink_end) = (Px(0.0), None::<Px>, Px(0.0));
        for (k, g) in flat.iter().enumerate() {
            while next_break.is_some_and(|b| b < g.byte) {
                next_break = lb.next().map(|(p, _)| p);
            }
            if k > 0 && next_break == Some(g.byte)
                && let Some(s) = start.take()
            {
                widest = widest.max(ink_end - s);
            }
            if !text.get(g.byte..).and_then(|t| t.chars().next()).is_some_and(char::is_whitespace) {
                start.get_or_insert(g.at.x);
                ink_end = flat.get(k + 1).map_or(l.width, |n| n.at.x);
            }
        }
        if let Some(s) = start {
            widest = widest.max(ink_end - s);
        }
        widest
    }

    /// 段落含从右到左的文字：字形要按 visual_x 画，不能直接拿逻辑坐标
    pub fn is_bidi(&self) -> bool {
        self.visual.is_some()
    }

    /// 第 flat 个字形（stamps 的下标）在所在行里的 x。只有含从右到左文字的段落才有，其余的段落就是逻辑 x 减去行首。
    /// 字形的 `position.x` 是逻辑顺序里的位置，双向文字里不是画出来的位置：画字、摆光标都要用这里的
    pub fn visual_x(&self, flat: usize) -> Option<Px> {
        let x = *self.visual.as_ref()?.glyph_x.get(flat)?;
        Some(x + self.block_offset)
    }

    /// 告诉段落它所在块的宽度：从右到左的段落靠右。之后本段落给出的坐标（字形、命中测试、光标）都相对块的左缘
    pub fn set_block_width(&mut self, width: Px) {
        self.block_offset = match &self.visual {
            Some(v) if v.rtl => (width - v.width).max(Px(0.0)),
            _ => Px(0.0),
        };
    }

    /// 第 row 行实际的左右缘（含 block_offset）。只有含从右到左文字的段落才有
    pub fn row_extent(&self, row: usize) -> Option<(Px, Px)> {
        let r = self.visual.as_ref()?.rows.get(row)?;
        Some((r.left + self.block_offset, r.right + self.block_offset))
    }

    /// 字节位置处的文字是否从右到左（行尾取最后一个字）
    pub fn is_rtl_at(&self, index: usize) -> bool {
        let Some(v) = &self.visual else { return false };
        let mut segs = v.rows.iter().flat_map(|r| r.segments.iter());
        let hit = segs.clone().find(|s| s.start <= index && index < s.end).or_else(|| segs.find(|s| s.end == index));
        hit.map_or(v.rtl, |s| s.rtl)
    }

    /// 字节区间 [a, b) 占的矩形：（行号，左，右）。同一行里方向不同的文字可能分成不连续的几块
    pub fn range_rects(&self, a: usize, b: usize) -> SmallVec<[(usize, Px, Px); 2]> {
        let l = &self.shape;
        let mut out: SmallVec<[(usize, Px, Px); 2]> = SmallVec::new();
        for (i, &(sx, _, si, ei)) in self.spans().iter().enumerate() {
            let (ra, rb) = (a.max(si), b.min(ei));
            if rb <= ra {
                continue;
            }
            let Some(v) = &self.visual else {
                out.push((i, l.x_at(ra) - sx, l.x_at(rb) - sx));
                continue;
            };
            for s in &v.rows[i].segments {
                let (sa, sb) = (ra.max(s.start), rb.min(s.end));
                if sb <= sa {
                    continue;
                }
                let (e0, e1) = (s.edge(l, sa), s.edge(l, sb));
                let (x0, x1) = (e0.min(e1) + self.block_offset, e0.max(e1) + self.block_offset);
                match out.last_mut() {
                    Some(last) if last.0 == i && (last.2 - x0).abs() < Px(0.01) => last.2 = x1,
                    _ => out.push((i, x0, x1)),
                }
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.shape.len
    }
    pub fn is_empty(&self) -> bool {
        self.shape.len == 0
    }

    /// 折行后各行的宽度与总高度
    pub fn size(&self, line_height: Px) -> Size<Px> {
        let height = line_height * self.rows.len() as f32;
        if let Some(v) = &self.visual {
            return Size::new(v.width, height);
        }
        let l = &self.shape;
        let mut w = Px(0.0);
        for (i, r) in self.rows.iter().enumerate() {
            let next = self.rows.get(i + 1).map(|n| n.x).unwrap_or(l.width);
            w = w.max(next - r.x);
        }
        Size::new(w, height)
    }

    /// 每一折行的（逻辑起始 x，逻辑结束 x，起始字节，结束字节）
    pub fn spans(&self) -> SmallVec<[(Px, Px, usize, usize); 4]> {
        logical_rows(&self.shape, &self.rows)
    }

    /// 字节位置在折行后的位置（相对段落左上角，y 为该行的顶）
    pub fn point_at(&self, index: usize, line_height: Px) -> Option<Point<Px>> {
        if index > self.len() {
            return None;
        }
        let l = &self.shape;
        let i = self.row_of_index(index);
        let x = match &self.visual {
            Some(v) => {
                let row = &v.rows[i];
                // 落在某一段上取它的前缘；行尾取最后一个字的后缘
                let seg = row.segments.iter().find(|s| s.start <= index && index < s.end).or_else(|| row.segments.iter().find(|s| s.end == index));
                seg.map_or(row.left, |s| s.edge(l, index)) + self.block_offset
            }
            None => l.x_at(index) - self.rows[i].x,
        };
        Some(Point::new(x, line_height * i as f32))
    }

    /// 字节位置落在第几折行：折行处的位置算下一行的开头（空的折行除外），段落末尾算最后一行。
    /// 折行位置是单调的，二分：一段几万字的文字折成上千行时，逐字问位置不能每次都把各行走一遍
    pub(super) fn row_of_index(&self, index: usize) -> usize {
        let last = self.rows.len() - 1;
        let end_of = |row: usize| self.rows.get(row + 1).map_or(self.shape.len, |r| r.byte);
        let start_of = |row: usize| self.rows[row].byte;
        // 第一个结束位置不小于 index 的折行
        let (mut lo, mut hi) = (0, last);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if end_of(mid) < index {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        // 正好停在它的末尾：是下一行的开头，除非它本来就是空的
        if lo < last && end_of(lo) == index && start_of(lo) != index {
            lo + 1
        } else {
            lo
        }
    }

    /// 相对段落左上角的点落在哪个字节位置上，以及是不是确实落在文字上（不是的话是离它最近的位置）
    pub fn hit(&self, p: Point<Px>, line_height: Px) -> TextHit {
        let rows = self.spans();
        let row = if p.y < Px(0.0) { 0 } else { ((p.y / line_height) as usize).min(rows.len() - 1) };
        let inside_y = p.y >= Px(0.0) && p.y < line_height * rows.len() as f32;
        let (sx, ex, si, ei) = rows[row];
        let l = &self.shape;
        if let Some(v) = &self.visual {
            let idx = v.index_at(l, row, p.x - self.block_offset, row + 1 == rows.len(), si, ei);
            let r = &v.rows[row];
            let x = p.x - self.block_offset;
            return TextHit { byte: idx, on_text: inside_y && x >= r.left && x <= r.right };
        }
        let x = p.x + sx;
        let mut idx = l.nearest_byte(x).clamp(si, ei);
        // 折行处的空格留在上一行末尾：落在下一行开头之前的取下一行开头
        if row + 1 < rows.len() && idx >= ei {
            idx = ei.saturating_sub(1).max(si);
            while idx > si && !self.text.is_char_boundary(idx) {
                idx -= 1;
            }
        }
        TextHit { byte: idx, on_text: inside_y && x >= sx && x <= ex }
    }
}

/// TextBlock::hit 的结果
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TextHit {
    pub byte: usize,
    /// 点确实落在文字上
    pub on_text: bool,
}
