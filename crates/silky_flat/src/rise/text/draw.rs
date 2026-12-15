//! 画：入场的起点、留在原处的残影，摆放、量尺寸与画进场景。

use crate::{Rect, Hsl, Px, Size, Pane, TextBlock, Fold};
use smallvec::SmallVec;
use std::cell::Cell;

use crate::layout_types::*;
use crate::rise::layout::wrap_for;
use crate::rise::layout::Style;
use crate::rise::paint::{motion_at, paint_animating, paint_backgrounds, paint_gliding, paint_finished, paint_folding, paint_ghosts, paint_strikes, paint_leaving, paint_with_tail, visual_right};

use super::*;

/// hold 之下的时间轴起点，返回 (起点, 是否仍在等)。还没开始播放时起点一直跟着此刻走（加上起始延迟），
/// 调度表的相对时刻保持不变；已经开始的不受 hold 影响，不会因此重播。
/// 上一次绘制时还在等、这次放行：从此刻起播——等待中的消息可能被虚拟列表裁掉好几秒，沿用旧起点会一出现就是播完的样子
pub(super) fn gate_start(start: f64, waiting: bool, hold: bool, now: f64, delay: f64) -> (f64, bool) {
    // 刚创建（起点还在前面）或上一帧还在等
    let pending = waiting || start >= now;
    let start = if pending && (hold || waiting) { now + delay } else { start };
    (start, hold && start >= now)
}

/// 推进退场的字：倒放到头的移除，其余求出此刻的绘制数据。
/// 裁切线取删除处此刻的位置，再与同一行里排在它左边、仍在退场的字此刻的右缘取最大者——
/// 连续删除时每个字退回到前一个字身后，与入场时从前一个字身后钻出对称
pub(super) fn ghosts_at(exits: &mut Vec<Exit>, pre: &Arranged, el: f64) -> Vec<Ghost> {
    let st = &*pre.style;
    exits.retain(|x| x.progress(el, st) > 0.0);
    if exits.is_empty() {
        return Vec::new();
    }
    let lh = pre.line_height;
    let mut out: Vec<Ghost> = exits
        .iter()
        .map(|x| {
            let clip = pre.layout.position_of(x.anchor, lh).filter(|p| p.1 == x.slot.row_top).map_or(Px(0.0), |p| p.0);
            Ghost { slot: x.slot, glyphs: x.glyphs.clone(), p: x.progress(el, st), clip, ink: x.ink }
        })
        .collect();
    // 按行、自左向右扫一遍，带着左边各字此刻右缘的最大值；x 相同的一组字互不算作“左边”。
    // 空格不算（与入场时 clip_fronts 一致）：右边的字退回前一个字身后，而不是退到空格身后
    let rights: Vec<Option<Px>> = out
        .iter()
        .map(|g| if g.slot.space { None } else { visual_right(&g.slot, motion_at(st, g.p, pre.font_size)) })
        .collect();
    let keys: Vec<(Px, Px)> = out.iter().map(|g| (g.slot.row_top, g.slot.x)).collect();
    let key = |i: usize| keys[i];
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap_or(std::cmp::Ordering::Equal));
    let mut k = 0;
    let mut front: Option<(Px, Px)> = None; // (行顶, 左边各字右缘的最大值)
    while k < order.len() {
        let (row, x) = key(order[k]);
        let end = k + order[k..].iter().take_while(|&&i| key(i) == (row, x)).count();
        let f = front.filter(|f| f.0 == row).map(|f| f.1);
        let mut group = f;
        for &i in &order[k..end] {
            if let Some(f) = f {
                out[i].clip = out[i].clip.max(f);
            }
            group = match (group, rights[i]) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
        front = group.map(|g| (row, g)).or(front.filter(|f| f.0 == row));
        k = end;
    }
    out
}

impl RiseText {
    /// 排好这一帧的字，按当前动画时间画到场景上。
    pub fn paint(&mut self, bounds: Rect<Px>, pane: &mut Pane) {
        let mut placed = self.place(bounds, pane);
        self.redeem(&mut placed, pane);
        self.draw(bounds, &mut placed, pane);
    }

    pub(crate) fn place(&mut self, bounds: Rect<Px>, pane: &mut Pane) -> Arranged {
        self.place_gauged(bounds, None, &mut Gauge::default(), pane)
    }

    /// 摆好这一帧的字，量的时候折好的分行接着用
    pub(crate) fn place_gauged(&mut self, bounds: Rect<Px>, clip: Option<Rect<Px>>, gauge: &mut Gauge, pane: &mut Pane) -> Arranged {
        let mut pre = self.arrange(bounds, clip, gauge, pane);
        self.prepare_motion(&mut pre);
        pre
    }

    /// 动画时间轴上的此刻
    pub(crate) fn set_time(&mut self, now: f64) {
        self.time = Some(now);
    }

    pub(crate) fn cache(&self) -> Option<&RiseCache> {
        self.cache.as_ref()
    }

    /// 字、字样的散列：变了要重新排
    pub(crate) fn shape_hash(&self) -> u64 {
        use std::hash::BuildHasher;
        let f = foldhash::fast::FixedState::with_seed(11);
        let font = f.hash_one((&self.font.family, self.font.weight.0.to_bits(), self.font.style == crate::Slant::Italic));
        let face = u64::from(self.font_size.as_f32().to_bits()) << 32 | u64::from(self.line_height.as_f32().to_bits());
        crate::mix(crate::mix(f.hash_one(self.text.as_bytes()), font), crate::mix(face, self.runs_sig() ^ u64::from(self.nowrap)))
    }

    /// 颜色的散列：变了只重画
    pub(crate) fn ink_hash(&self) -> u32 {
        let bits = |c: Hsl| [c.h, c.s, c.l, c.a].iter().fold(0u64, |h, v| crate::mix(h, u64::from(v.to_bits())));
        let runs = self.rich.as_ref().map_or(0, |r| r.0.iter().fold(0, |h, r| crate::mix(h, bits(r.color) ^ bits(r.deco.back.unwrap_or_default()))));
        crate::mix(bits(self.color), runs) as u32
    }

    /// 各段多长、什么颜色
    pub(crate) fn inks(&self) -> SmallVec<[(u32, Hsl); 1]> {
        match &self.rich {
            Some((runs, _)) => runs.iter().map(|r| (r.len as u32, r.color)).collect(),
            None => smallvec::smallvec![(self.text.len() as u32, self.color)],
        }
    }

    /// 只要入场都放完了就可以当普通的字：不在变色、退场，外面也不等着知道它走到哪
    pub(crate) fn plain(&self) -> bool {
        self.tint.is_none() && self.leave.is_none() && self.reveal.is_none() && self.fold.is_none()
    }

    /// 这一片上下缘有没有滚到看不见的地方；整片都看不见了
    pub(crate) fn out_of_sight(&self, b: Rect<Px>) -> (bool, bool) {
        let Some(f) = &self.feed else { return (false, false) };
        let (top, bottom) = (b.top().as_f32(), b.bottom().as_f32());
        (f.gone(top, top + 1.0) || f.gone(bottom - 1.0, bottom), f.gone(top, bottom))
    }

    pub(crate) fn moves(&self) -> Option<u64> {
        self.feed.as_ref().and_then(|f| f.moves())
    }

    /// 内容多大（布局求解时问）
    pub(crate) fn measure(&self, known: Size<Option<Px>>, available: Size<Room>, gauge: &mut Gauge, ts: &crate::Typesetter) -> Size<Px> {
        let (line_height, nowrap) = (self.line_height, self.nowrap);
        // 问最小内容宽度（收缩的格子最窄能到多少）：最长的那个词。按不折行的宽度回答的话，
        // 窄格子里放不下的字（表格单元格）就不肯收，一整行横穿到隔壁的格子上
        if known.width.is_none() && matches!(available.width, Room::Min) && !nowrap {
            if let Some(least) = gauge.least {
                return least;
            }
            let lines = if let Some(m) = gauge.wide.iter().find(|m| m.wrap_width.is_none()) {
                let w = m.lines.as_slice().iter().map(TextBlock::min_content_width).fold(Px(0.0), Px::max);
                let s = Size::new(w, line_height * m.lines.as_slice().len().max(1) as f32);
                gauge.least = Some(s);
                return s;
            } else {
                ts.paragraphs(self.text.clone(), self.font_size, &self.runs(), Fold::NONE)
            };
            let w = lines.iter().map(TextBlock::min_content_width).fold(Px(0.0), Px::max);
            let least = Size::new(w, line_height * lines.len().max(1) as f32);
            let mut acc = Size::new(Px(0.0), Px(0.0));
            for l in &lines {
                let s = l.size(line_height);
                acc.width = acc.width.max(s.width);
                acc.height += s.height;
            }
            gauge.wide.push(Measured { wrap_width: None, size: acc, soft_wrapped: false, lines: MeasuredLines::Owned(lines) });
            gauge.least = Some(least);
            return least;
        }
        let width = known
            .width
            .or(match available.width {
                Room::Exact(w) => Some(w),
                _ => None,
            })
            .and_then(wrap_for)
            .filter(|_| !nowrap);
        if let Some(m) = gauge.wide.iter().find(|m| width.map_or(m.wrap_width.is_none(), |w| m.reusable(w))) {
            return m.size;
        }
        // 文本与样式匹配时，同一宽度会得到同样的分行：直接报告缓存尺寸。
        // 不记录测量结果，摆放时判定排版未过期，沿用缓存布局
        let cached = self.cache.as_ref().and_then(|c| c.layout_for(&self.text, self.frozen, &self.font, self.font_size, line_height, self.runs_sig()));
        if let Some(hit) = cached.and_then(|l| l.measure_hit(width)) {
            return hit;
        }
        let shaped: Vec<TextBlock> = ts.paragraphs(self.text.clone(), self.font_size, &self.runs(), Fold::width(width));
        let mut acc = Size::new(Px(0.0), Px(0.0));
        let mut soft_wrapped = false;
        for l in &shaped {
            let s = l.size(line_height);
            acc.width = acc.width.max(s.width);
            acc.height += s.height;
            soft_wrapped |= l.rows.len() > 1;
        }
        gauge.wide.push(Measured { wrap_width: width, size: acc, soft_wrapped, lines: MeasuredLines::Owned(shaped) });
        acc
    }

    pub(crate) fn draw(&mut self, bounds: Rect<Px>, pre: &mut Arranged, pane: &mut Pane) {
        if pre.held {
            if let Some(r) = &self.reveal {
                r.pending.set(true);
            }
            return;
        }
        // 空的叶子（代码块刚开了个头）没有字可算，它的位置却在全文末尾
        if let Some(r) = self.reveal.as_ref().filter(|_| !self.text.is_empty()) {
            r.observe(&pre.layout, pre, bounds);
        }
        // 删光了的文本宽度为 0，退场的字仍要画完
        if (bounds.width <= Px(0.0) || bounds.height <= Px(0.0)) && pre.ghosts.is_empty() {
            return;
        }
        let layout = pre.layout.clone();
        if let Some(start) = pre.leave {
            if paint_leaving(&layout, pre, start, bounds, pane) {
                pane.request_frame();
            }
            return;
        }
        paint_backgrounds(&layout, pre, bounds, pane);
        let more = Cell::new(false);
        let fold = self.fold.as_ref().map(|(cfg, by)| (Style::shared(*cfg, pre.font_size.as_f32(), pane.scale_factor()), by.clone()));
        let body = |pane: &mut Pane| {
            if let Some((st, by)) = &fold {
                more.set(paint_folding(&layout, pre, st, &**by, bounds, pane) | more.get());
            } else if pre.glide.is_some() {
                paint_gliding(pre, bounds, pane);
                more.set(true);
            } else if layout.settled_at(pre.elapsed) {
                paint_finished(&layout, pre, bounds, pane);
            } else {
                more.set(paint_animating(&layout, pre, bounds, pane) | more.get());
            }
        };
        match pre.tail {
            Some(tail) => paint_with_tail(&layout, pre, bounds, tail, pane, body),
            None => body(pane),
        }
        let more = more.get();
        paint_strikes(&layout, pre, bounds, pane);
        paint_ghosts(pre, bounds, pane);
        if more || pre.reflow.is_some() || !pre.ghosts.is_empty() {
            pane.request_frame();
        }
    }
}
