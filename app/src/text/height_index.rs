use std::time::Duration;

use smallvec::SmallVec;

use crate::consts::{EST_MSG_H, GAP_PX, LINE_HEIGHT, PAD_PX};
use crate::text::message::Message;
use crate::util::lower_bound;

/// 离屏候测量测上限：每帧最多回补这么多条未知高度的消息，避免长列表拖动时的排版风暴
const MAX_OFFSCREEN_MEASURE: usize = 8;
/// 一帧里每毫秒量得完多少字节：整形加排版实测约 1 µs / 字节
const MEASURE_BYTES_PER_MS: f32 = 1024.0;
/// 一帧里留给别的事（布局、绘制、提交）的毫秒数
const FRAME_RESERVE_MS: f32 = 4.0;
/// 一条消息除文字外的开销（平表节点、Markdown 块），折算成字节
const MEASURE_BASE: usize = 256;
/// 算不出刷新间隔时按 60Hz
const FALLBACK_FRAME_MS: f32 = 16.7;

/// 这一帧能补测多少字节的消息。按条数封顶时，8 条长回复就是二十几 KB、十几毫秒，打开长对话后连着十几帧都赶不上刷新。
/// 量得慢一点没关系：量好之前高度用的是估计值，视口里的消息本来就当帧排版
pub(crate) fn measure_budget(refresh: Option<Duration>) -> usize {
    let frame = refresh.map_or(FALLBACK_FRAME_MS, |r| r.as_secs_f32() * 1000.0);
    ((frame - FRAME_RESERVE_MS).max(1.0) * MEASURE_BYTES_PER_MS) as usize
}

/// 一行平均放得下多少字节的宽度（逻辑像素）：汉字 15px 占 3 字节、英文约 7px 占 1 字节，都差不多是这个数
const PX_PER_BYTE: f32 = 6.0;
/// 回复的正文宽度约占列表宽度的比例
const TEXT_SHARE: f32 = 0.85;

/// 还没量过的消息的高度：按文字量估。一律当成两行的话，打开长对话的第一帧以为视口里放得下十几条，全部排版一遍，
/// 真实高度回来之后又整页挪动。width 为列表宽度，不知道时（还没排过版）为 0
fn estimated_height(text: &str, width: f32) -> f32 {
    if width <= 0.0 {
        return EST_MSG_H;
    }
    let rows = text.len() as f32 * PX_PER_BYTE / (width * TEXT_SHARE) + text.bytes().filter(|b| *b == b'\n').count() as f32;
    EST_MSG_H.max(EST_MSG_H + rows.ceil() * LINE_HEIGHT - LINE_HEIGHT)
}

const GAP: f64 = GAP_PX as f64;
const PAD: f64 = PAD_PX as f64;

#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum Seg {
    Show(usize),
    /// 一段不绘制的消息所占的高度（不含它前后的间隔）。只跳过一条收尾中的收起消息时可以为负（最多 −GAP_PX）：
    /// 那条消息已经连同间隔一起往回收，绘制时缩小这段占位的上边距（见 render.rs）
    Skip(f32),
    /// 只量高度：不在流里占位（排在视口外，也不画出来）。在流里排的话，这一帧后面的内容已经按真实高度排了，
    /// 滚动偏移的补偿要下一帧才跟上，看得见的内容先跳开、再跳回来
    Measure(usize),
}

#[inline]
fn skip_len(g: f64) -> f32 {
    (g as f32).max(-GAP_PX)
}

pub(crate) struct HeightIndex {
    pub(crate) h: Vec<f32>,
    known: Vec<bool>,
    pub(crate) top: Vec<f64>,
    dirty_from: usize,
    unknown: Vec<usize>,
    /// 这一帧补测的字节预算（见 measure_budget）
    measure_bytes: usize,
    /// 列表宽度（见 estimated_height）
    width: f32,
}

impl Default for HeightIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl HeightIndex {
    pub(crate) fn new() -> Self {
        Self {
            h: Vec::new(),
            known: Vec::new(),
            top: Vec::new(),
            dirty_from: usize::MAX,
            unknown: Vec::new(),
            measure_bytes: usize::MAX,
            width: 0.0,
        }
    }

    /// 每帧 sync 之前调用：补测的字节预算与列表宽度
    pub(crate) fn set_frame_limits(&mut self, measure_bytes: usize, width: f32) {
        self.measure_bytes = measure_bytes;
        self.width = width;
    }

    #[inline]
    fn bottom(&self, i: usize) -> f64 {
        self.top[i] + self.h[i] as f64
    }

    #[inline]
    pub(crate) fn top_at(&self, i: usize) -> f32 {
        self.offset_of(i)
    }

    #[inline]
    pub(crate) fn offset_of(&self, k: usize) -> f32 {
        debug_assert_eq!(self.dirty_from, usize::MAX, "读取 top 前必须已完成 reflow");
        let n = self.h.len();
        if k < n {
            self.top[k] as f32
        } else if n > 0 {
            (self.bottom(n - 1) + GAP) as f32
        } else {
            PAD_PX
        }
    }

    fn reflow(&mut self) {
        let n = self.h.len();
        let d = std::mem::replace(&mut self.dirty_from, usize::MAX);
        if d >= n {
            return;
        }
        let mut y = if d == 0 {
            PAD
        } else {
            self.bottom(d - 1) + GAP
        };
        for (top, &h) in self.top[d..].iter_mut().zip(&self.h[d..]) {
            *top = y;
            y += h as f64 + GAP;
        }
    }

    pub(crate) fn remove_sorted(&mut self, removed: &[usize]) {
        debug_assert!(
            removed.windows(2).all(|w| w[0] <= w[1]),
            "removed 必须按升序排列"
        );
        let n = self.h.len();
        let Some(&first) = removed.first().filter(|&&f| f < n) else {
            return;
        };

        let mut k = 0usize;
        let mut w = first;
        for r in first..n {
            while k < removed.len() && removed[k] < r {
                k += 1;
            }
            if k < removed.len() && removed[k] == r {
                k += 1;
                continue;
            }
            self.h[w] = self.h[r];
            self.known[w] = self.known[r];
            w += 1;
        }

        self.h.truncate(w);
        self.known.truncate(w);
        self.top.truncate(w);
        self.unknown.clear();
        self.dirty_from = self.dirty_from.min(first);
        self.reflow();
    }

    pub(crate) fn remove_front(&mut self, k: usize) {
        let n = self.h.len();
        let k = k.min(n);
        if k == 0 {
            return;
        }
        self.h.drain(..k);
        self.known.drain(..k);
        self.top.truncate(self.h.len());
        self.unknown.clear();
        self.dirty_from = 0;
        self.reflow();
    }

    /// 各消息的高度按 k 估计、都改成没量过。anchor_y 为列表里的一点（通常是滚动位置）：返回它跟着所在的那条消息挪了多少，
    /// 滚动位置补上这么多，看着的那条留在原处。不补的话上面几十条按比例长高了几千像素，滚动位置却没动，
    /// 这一帧视口落在上面别的消息上，看着的那条被当成滚出去了、复位，下一帧再回来时文字从头重播入场
    pub(crate) fn rescale(&mut self, k: f32, anchor_y: f32) -> f32 {
        let scale = if k.is_finite() && k > 0.0 { k } else { 1.0 };
        let n = self.h.len();
        let at = (n > 0).then(|| {
            let i = lower_bound(n, |i| self.bottom(i) < f64::from(anchor_y)).min(n - 1);
            let h = f64::from(self.h[i]).max(1.0);
            (i, (f64::from(anchor_y) - self.top[i]) / h, f64::from(anchor_y))
        });
        for (h, known) in self.h.iter_mut().zip(self.known.iter_mut()) {
            if *h > LINE_HEIGHT * 2.0 {
                *h = (*h * scale).max(LINE_HEIGHT);
            }
            *known = false;
        }
        self.unknown.clear();
        self.dirty_from = 0;
        self.reflow();
        at.map_or(0.0, |(i, f, y)| (self.top[i] + f * f64::from(self.h[i]) - y) as f32)
    }

    /// 还有已定稿的消息没量过高度（刚打开对话时）
    #[inline]
    pub(crate) fn measuring(&self, msgs: &[Message]) -> bool {
        self.unknown.iter().any(|&u| msgs.get(u).is_some_and(|m| m.finalized))
    }

    #[inline]
    pub(crate) fn total_height(&self) -> f32 {
        match self.h.len() {
            0 => 0.0,
            n => self.bottom(n - 1) as f32 + PAD_PX,
        }
    }

    #[inline]
    fn absorb(&mut self, i: usize, m: &Message, generation: u64) {
        // 收起中的消息可以报告非正的高度（连同间隔一起收掉，见 message.rs 的 Collapse）
        let p = m
            .measured_height(generation)
            .filter(|&h| h.is_finite() && (h > 0.0 || m.collapse.is_some()));
        if let Some(hv) = p {
            let eps = if m.finalized { 0.05 } else { 0.5 };
            if (self.h[i] - hv).abs() > eps {
                self.h[i] = hv;
                self.dirty_from = self.dirty_from.min(i);
            }
        }
        self.known[i] = m.finalized && p.is_some();
    }

    /// 量出的高度并进来，返回 anchor_y 那一点该挪多少：平时按它所在那条消息的上缘挪（上缘不动）。
    /// within 时按它在那条消息里的几成挪：页面缩放途中整条消息都在长高，对准的是缩放中心底下那一段，不是那条消息的开头
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync(
        &mut self,
        msgs: &[Message],
        active_from: usize,
        prev_plan: &[Seg],
        generation: u64,
        anchor_y: f32,
        within: bool,
    ) -> f32 {
        let n = msgs.len();
        let old = self.h.len();
        let valid = old.min(n);

        let anchor_i = if valid > 0 {
            lower_bound(valid, |i| self.bottom(i) < anchor_y as f64).min(valid - 1)
        } else {
            0
        };
        let old_top = self.top.get(anchor_i).copied().unwrap_or(0.0);
        let old_h = f64::from(self.h.get(anchor_i).copied().unwrap_or(0.0));
        let frac = if within && old_h > 1.0 { ((f64::from(anchor_y) - old_top) / old_h).clamp(0.0, 1.0) } else { 0.0 };

        if n != old {
            self.h.truncate(n);
            let width = self.width;
            self.h.extend(msgs[valid..].iter().map(|m| estimated_height(&m.text, width)));
            self.known.resize(n, false);
            self.top.resize(n, 0.0);
            self.dirty_from = self.dirty_from.min(valid);
        }

        self.unknown.clear();
        if n == 0 {
            self.reflow();
            return 0.0;
        }

        let lo = active_from.min(n);
        for i in prev_plan.iter().filter_map(|s| match *s {
            Seg::Show(i) | Seg::Measure(i) if i < lo => Some(i),
            _ => None,
        }) {
            self.absorb(i, &msgs[i], generation);
        }

        let mut budget = self.measure_bytes;
        self.unknown.extend(
            (0..lo)
                .rev()
                .filter(|&i| !self.known[i])
                .take(MAX_OFFSCREEN_MEASURE)
                .take_while(|&i| {
                    let more = budget > 0;
                    budget = budget.saturating_sub(msgs[i].text.len() + MEASURE_BASE);
                    more
                }),
        );
        self.unknown.reverse();

        for (i, msg) in (lo..n).zip(&msgs[lo..n]) {
            self.absorb(i, msg, generation);
            if !self.known[i] {
                self.unknown.push(i);
            }
        }

        debug_assert!(
            self.unknown.windows(2).all(|w| w[0] < w[1]),
            "unknown 必须保持升序"
        );

        self.reflow();

        if valid > 0 {
            (self.top[anchor_i] + frac * f64::from(self.h[anchor_i]) - old_top - frac * old_h) as f32
        } else {
            0.0
        }
    }

    #[inline]
    fn emit(&self, i: usize, last: &mut Option<usize>, out: &mut Vec<Seg>) {
        if last.is_some_and(|p| i <= p) {
            return;
        }

        let gap = match *last {
            None if i > 0 => Some(self.top[i] - PAD - GAP),
            Some(p) if i > p + 1 => Some(self.top[i] - self.bottom(p) - 2.0 * GAP),
            _ => None,
        };
        if let Some(g) = gap {
            out.push(Seg::Skip(skip_len(g)));
        }
        out.push(Seg::Show(i));
        *last = Some(i);
    }

    pub(crate) fn plan_keep(
        &self,
        lo: f32,
        hi: f32,
        keep_lo: f32,
        keep_hi: f32,
        prev: &[Seg],
        out: &mut Vec<Seg>,
    ) {
        debug_assert_eq!(
            self.dirty_from,
            usize::MAX,
            "plan_keep 前必须已 reflow，否则 top 数组为脏数据"
        );
        out.clear();
        let n = self.h.len();
        if n == 0 {
            return;
        }

        let (lo_f, hi_f) = (lo as f64, hi as f64);
        let (klo, khi) = (keep_lo as f64, keep_hi as f64);
        let a = lower_bound(n, |i| self.bottom(i) < lo_f);
        let b = self.top.partition_point(|&t| t <= hi_f).max(a);
        let in_view = |i: usize| i >= a && i < b;

        let mut extra: SmallVec<[usize; 32]> = SmallVec::new();
        let pv = prev
            .iter()
            .filter_map(|s| match *s {
                Seg::Show(i)
                    if i < n && !in_view(i) && self.bottom(i) >= klo && self.top[i] <= khi => Some(i),
            _ => None,
            });
        extra.extend(pv);
        debug_assert!(
            extra.windows(2).all(|w| w[0] < w[1]),
            "保留的消息必须严格升序"
        );

        let mut last: Option<usize> = None;
        let mut r = a;
        let mut ex = extra.iter().copied().peekable();
        loop {
            let next_extra = ex.peek().copied();
            let i = match (r < b, next_extra) {
                (true, Some(e)) if e < r => {
                    ex.next();
                    e
                }
                (true, _) => {
                    r += 1;
                    r - 1
                }
                (false, Some(e)) => {
                    ex.next();
                    e
                }
                (false, None) => break,
            };
            self.emit(i, &mut last, out);
        }

        match last {
            None => {
                out.push(Seg::Skip(skip_len(self.bottom(n - 1) - PAD)));
            }
            Some(p) if p + 1 < n => {
                out.push(Seg::Skip(skip_len(self.bottom(n - 1) - self.bottom(p) - GAP)));
            }
            _ => {}
        }

        // 高度未知、又不在流里的：单独量。流里的（视口里、保留区里的）本来就量得到
        let shown = |i: usize| in_view(i) || extra.binary_search(&i).is_ok();
        out.extend(self.unknown.iter().copied().filter(|&u| u < n && !shown(u)).map(Seg::Measure));
    }
}

#[cfg(test)]
impl HeightIndex {
    pub(crate) fn set_all_known_for_test(&mut self, n: usize) {
        self.known = vec![true; n];
    }

    pub(crate) fn reflow_for_test(&mut self) {
        self.dirty_from = 0;
        self.reflow();
    }
}
