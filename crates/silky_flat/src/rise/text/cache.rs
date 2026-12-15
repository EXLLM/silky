//! RiseCache：各片文字共享的入场时刻、接力与退场标记；比较字符串的小工具。

use crate::{Point, Typeface, Px, Str};
use smallvec::SmallVec;
use std::cell::RefCell;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

use crate::rise::config::CharRiseConfig;
use crate::rise::constants::FINISH_EPS;
use crate::rise::layout::{ordinals_before, stagger_of, takes_ordinal, Layout, Style};
use crate::rise::paint::{exit_motion, motion_at, visual_right};

use super::*;

/// 由数据层持有的跨帧动画状态。消息被虚拟列表裁剪后仍保留入场进度，
/// 滚回视口时可以继续使用原来的动画状态。
#[derive(Clone, Default)]
pub struct RiseCache(pub(super) Rc<RefCell<Option<RiseState>>>);

/// 退场中的一个字此刻的形态，供 API Key 的虚化层画出对应的色块
pub struct ExitMark {
    /// 字槽左缘（排版坐标，已含此刻的水平位移）与字宽
    pub x: f32,
    pub w: f32,
    pub opacity: f32,
    pub ch: char,
}

impl RiseCache {
    /// 还没有绘制过（没有任何动画状态）
    pub fn is_fresh(&self) -> bool {
        self.0.try_borrow().is_ok_and(|s| s.is_none())
    }

    /// 绘制过，但入场还没开始（被 hold 住，或还在起始延迟里）
    pub fn waiting(&self) -> bool {
        self.0.try_borrow().is_ok_and(|s| s.as_ref().is_some_and(|s| s.waiting))
    }

    /// 第一个字与最后一个字开始入场的时刻（与 at_time 同一时间轴）。Markdown 的块级装饰（代码块底板、引用竖线、
    /// 列表符号、表格网格、分隔线）据此与文字同步入场。还没绘制过、仍被 hold 住、或还没有字时为 None。
    /// 排版被 release_if_idle 释放后调度表仍在，滚回视口时照样按“早已开始”算，装饰不会重播
    pub fn span(&self) -> Option<(f64, f64)> {
        let guard = self.0.try_borrow().ok()?;
        let s = guard.as_ref().filter(|s| !s.waiting)?;
        if s.schedule.gated {
            // 按行放行的时刻表不单调，还夹着没轮到的（+∞）
            let (lo, hi) = s.schedule.times.iter().filter(|t| t.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &t| (a.min(t), b.max(t)));
            return lo.is_finite().then(|| (s.start + lo, s.start + hi));
        }
        Some((s.start + s.schedule.times.first()?, s.start + s.schedule.times.last()?))
    }

    /// 文本与字体参数都与缓存一致时，返回可供测量复用的排版
    pub(super) fn layout_for(
        &self,
        text: &Str,
        frozen: bool,
        font: &Typeface,
        font_size: Px,
        line_height: Px,
        runs_sig: u64,
    ) -> Option<Rc<Layout>> {
        let guard = self.0.try_borrow().ok()?;
        let s = guard.as_ref()?;
        let k = s.key.as_ref()?;
        // 流式文本只比共享切片，避免每次探测宽度都比较整段正文。
        let same = (std::ptr::eq(s.text.as_str(), text.as_str()) || frozen && shared_str_eq(&s.text, text))
            && k.font_size == font_size
            && k.line_height == line_height
            && k.font == *font
            && k.runs_sig == runs_sig;
        if same { s.layout.clone() } else { None }
    }

    /// 光标的视觉位置：在本帧 RiseText 摆好后，取与入场文字同一套跟随位置。
    pub(crate) fn caret_follow(&self, cursor: usize, now: f64, font_size: Px) -> Option<(Point<f32>, f32)> {
        let guard = self.0.try_borrow().ok()?;
        let s = guard.as_ref()?;
        follow_position(s, cursor, now - s.start, font_size)
    }

    /// 各可见字素（按序号）此刻的入场形态：(水平位移 px, 不透明度)，与 RiseText 绘制时同一套曲线。
    /// 没有进行中的入场时返回 None（全部已落定）。只在本帧 RiseText 摆好之后调用
    pub fn entrance(&self, now: f64, font_size: Px) -> Option<Vec<(f32, f32)>> {
        let guard = self.0.try_borrow().ok()?;
        let s = guard.as_ref()?;
        let layout = s.layout.as_ref()?;
        let elapsed = now - s.start;
        if layout.settled_at(elapsed) {
            return None;
        }
        let st = &*s.style;
        let cfg = &st.cfg;
        if cfg.reduced_motion || cfg.instant_enter || cfg.duration <= FINISH_EPS {
            return None;
        }
        let shift = cfg.shift_em * font_size.as_f32();
        let stop = cfg.opacity_stop.max(FINISH_EPS);
        Some(
            s.schedule
                .times
                .iter()
                .map(|&t0| {
                    let p = ((elapsed - t0) as f32 / cfg.duration).max(0.0);
                    if p >= st.cutoff {
                        (0.0, 1.0)
                    } else {
                        (shift * (1.0 - st.lut.eval(p)), cfg.opacity_at(st.lut.eval((p / stop).min(1.0))))
                    }
                })
                .collect(),
        )
    }

    /// 退场中的字此刻的位置与不透明度（排版坐标）。空格没有墨迹，不在其列。只在本帧摆好之后调用
    pub fn exit_marks(&self, now: f64, font_size: Px) -> Vec<ExitMark> {
        let Ok(guard) = self.0.try_borrow() else { return Vec::new() };
        let Some(s) = guard.as_ref() else { return Vec::new() };
        let el = now - s.start;
        s.exits
            .iter()
            .filter(|x| !x.slot.space)
            .filter_map(|x| {
                let m = exit_motion(&s.style, x.progress(el, &s.style), font_size)?;
                Some(ExitMark { x: (x.slot.x + m.shift).as_f32(), w: x.slot.advance.as_f32(), opacity: m.opacity, ch: x.ch })
            })
            .collect()
    }

    /// 退格删除时光标此刻相对删除处 anchor（字节位置）往右偏多少（px，不小于 0）：跟着退回该处、与它同一视觉行的字的右缘，
    /// 与绘制时同一套曲线，最后约 1px 软夹紧（见 soft_edge）。只给相对量：调用方把它加到自己排版里
    /// 删除处的位置上，不必与 RiseText 的原点对齐（聊天输入框的绘制区与文字行并不同一个原点，按绝对坐标比行会对不上）。
    /// 对着截图逐帧量过：退场途中模糊晕与羽化裁切相互抵消，看得见的墨迹右缘与字形的几何右缘相差不到 1px。
    /// 光标不先一步跳到删除处、把还没退回去的字留在右边；一次删掉多个字时随自右向左的退场波浪依次收回。
    /// 没有退回该处、仍看得见的字，跟随也落定了时返回 None。只在本帧摆好之后调用
    pub fn exit_front(&self, anchor: usize, now: f64, font_size: Px) -> Option<Px> {
        let guard = self.0.try_borrow().ok()?;
        let s = guard.as_ref()?;
        Some(soft_edge(exit_edge(s, anchor, now - s.start, font_size)?))
    }

    /// 退格删除时光标此刻相对删除处的位移 (dx, dy)：跟着还看得见的字里最靠下的一行、这一行上最靠右的右缘。
    /// 一次删掉跨行的一段时退场自下而上、自右向左，聊天输入框的光标跟着前沿走，一行退完再回到上一行，
    /// 不先一步跳到删除处所在的行、把正在退场的几行丢在身后。回到删除处所在的行后与 exit_front 相同；
    /// 别的行上贴着行首软夹紧（见 soft_edge）。没有还看得见的字时返回 None。只在本帧摆好之后调用
    pub fn exit_tip(&self, anchor: usize, now: f64, font_size: Px) -> Option<(Px, Px)> {
        let guard = self.0.try_borrow().ok()?;
        let s = guard.as_ref()?;
        let (ax, ay) = s.layout.as_ref()?.position_of(anchor, s.key.as_ref()?.line_height).unwrap_or((Px(0.0), Px(0.0)));
        let (el, st) = (now - s.start, &*s.style);
        let mut tip: Option<(Px, Px)> = None;
        for x in s.exits.iter().filter(|x| x.anchor == anchor) {
            let Some(right) = visual_right(&x.slot, motion_at(st, x.progress(el, st), font_size)) else { continue };
            let row = x.slot.row_top;
            tip = match tip {
                Some((r, v)) if r > row || (r == row && v >= right) => Some((r, v)),
                _ => Some((row, right)),
            };
        }
        match tip {
            Some((row, right)) if row != ay => Some((soft_edge(right) - ax, row - ay)),
            Some((_, right)) => Some((soft_edge(right - ax), Px(0.0))),
            None => None,
        }
    }

    /// 还有退场的字没画完
    pub fn exiting(&self) -> bool {
        self.0.try_borrow().is_ok_and(|s| s.as_ref().is_some_and(|s| !s.exits.is_empty()))
    }

    /// 退场中的字最靠下的那一行的下缘（相对文字顶边）。全选删除时输入框要等它们退完才收回去，不把还看得见的字切掉
    pub fn exit_bottom(&self, line_height: Px) -> Option<Px> {
        let guard = self.0.try_borrow().ok()?;
        guard.as_ref()?.exits.iter().map(|x| x.slot.row_top + line_height).max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
    }

    /// 接力入场的各片叶子（文档顺序）里还没开始的字，在整条回复上重新等距排开。
    ///
    /// 每片叶子按自己的调度表压缩积压：新字接在前一片最后一个字之后（chain），只能挤进前一片剩下的那点时间里
    /// （now + max_total_delay 之前），挤不下就压到 min_stagger。流式输出里一下子到了好几个块（标题、几条列表项）时，
    /// 前面的段落还按 28ms 一个字慢慢出，后面整个标题、整条列表项却几乎同时冒出来，与纯文本的逐字波浪对不上。
    /// 这里在本帧各片叶子都排好新字之后（摆好之后）把所有待开始的字合起来：起点与终点不变（终点不晚于 horizon），
    /// 中间按文档顺序等距，间隔不超过 stagger——与单独一段纯文本的追赶（Schedule::catch_up）同一口径。
    /// 压缩了的话换段处多停一下（见 segment_pause），停顿从这段时长里扣，终点照旧。
    /// 改动了时刻的叶子作废排版，下一帧按新的时刻重建（这些字此刻都还没开始，本帧照旧画不出来）
    pub fn even_out(caches: &[RiseCache], now: f64, cfg: &CharRiseConfig) {
        let mut guards: SmallVec<[std::cell::RefMut<'_, Option<RiseState>>; 16]> =
            caches.iter().filter_map(|c| c.0.try_borrow_mut().ok()).collect();
        // 时刻表是升序的：还没开始的字在末尾一段，二分找出来。逐字筛的话每帧要把整条回复的字走两遍，回复越长越慢
        let pending_from = |s: &RiseState| s.schedule.times.partition_point(|&t| s.start + t <= now);
        let (mut n, mut first, mut last) = (0usize, f64::INFINITY, f64::NEG_INFINITY);
        // 有待开始的字的叶子几片；第一片这样的叶子一个字都还没开始时，它前面那片叶子最后一个字开始的时刻（那里也是换段）
        let (mut runs, mut before, mut lead) = (0usize, None::<f64>, None::<f64>);
        for s in guards.iter().filter_map(|g| g.as_ref()).filter(|s| !s.waiting && !s.schedule.gated) {
            let from = pending_from(s);
            let pending = &s.schedule.times[from..];
            if let (Some(&a), Some(&b)) = (pending.first(), pending.last()) {
                if runs == 0 && from == 0 {
                    lead = before;
                }
                runs += 1;
                n += pending.len();
                first = first.min(s.start + a);
                last = last.max(s.start + b);
            } else if runs == 0 {
                before = s.schedule.times.last().map(|t| s.start + t).or(before);
            }
        }
        if n < 2 {
            return;
        }
        let (stagger, floor) = stagger_of(cfg);
        let horizon = now + f64::from(cfg.max_total_delay).max(0.0);
        let end = last.min(horizon.max(first + floor * (n - 1) as f64));
        let (m, inner) = (n - 1, runs - 1);
        let duration = f64::from(cfg.duration);
        // 换段处的停顿与字的间隔：m 个间隔、gaps 处停顿合起来铺满 span，见 segment_pause
        let fit = |m: usize, span: f64, gaps: usize| {
            let pause = segment_pause(m, span, gaps, stagger, floor, duration);
            (pause, ((span - pause * gaps as f64) / m as f64).clamp(floor, stagger))
        };
        // 第一片待开始的叶子与它前面那片之间也是换段：那片的字都已开始时从它最后一个字算起（多一个间隔、多一处停顿）。
        // 之前的帧已经这样排好的话与从 first 算起结果相同；刚到的一段被压缩、还紧贴着前一段时，第一个字往后挪
        let (from_t, pause, step) = match lead.map(|p| (p, fit(m + 1, end - p, inner + 1))) {
            Some((p, (pause, step))) if p + step + pause > first => (p + step + pause, pause, step),
            _ => {
                let (pause, step) = fit(m, end - first, inner);
                (first, pause, step)
            }
        };
        let (mut k, mut seg) = (0usize, 0usize);
        for s in guards.iter_mut().filter_map(|g| g.as_mut()).filter(|s| !s.waiting && !s.schedule.gated) {
            let from = pending_from(s);
            if from == s.schedule.times.len() {
                continue;
            }
            if k > 0 {
                seg += 1;
            }
            let mut changed = false;
            let start = s.start;
            for t in &mut s.schedule.times[from..] {
                let v = from_t + step * k as f64 + pause * seg as f64 - start;
                changed |= (v - *t).abs() > 1e-6;
                *t = v;
                k += 1;
            }
            if changed {
                if let Some(layout) = s.layout.as_mut().and_then(Rc::get_mut).filter(|l| l.animated) {
                    layout.retime(&s.schedule, &s.style, now - start);
                } else {
                    // 还有旧帧在用这份布局时，不改它的时间表。
                    s.key = None;
                }
            }
        }
    }

    /// 回到没绘制过的状态：再出现时重播一遍入场。滚出视口的文字用它（见 scroll_reveal.rs），排版连同调度表一起释放
    pub fn rewind(&self) {
        if let Ok(mut guard) = self.0.try_borrow_mut() {
            *guard = None;
        }
    }

    /// 入场早已放完（或还没绘制过）：换一套入场配置、重播都不会打断正在播的字
    pub fn settled(&self, now: f64) -> bool {
        let Ok(guard) = self.0.try_borrow() else { return false };
        guard.as_ref().is_none_or(|s| {
            let times = &s.schedule.times;
            let last = if s.schedule.gated { times.iter().copied().fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t)))) } else { times.last().copied() };
            let end = last.unwrap_or(0.0) + f64::from(s.style.cfg.duration);
            !s.waiting && s.exits.is_empty() && now - s.start >= end
        })
    }

    /// 组字前插时，末尾旧字的时刻不能代表光标前的拼音已经落定。
    pub(crate) fn composing_before_text(&self, now: f64) -> bool {
        let Ok(guard) = self.0.try_borrow() else { return false };
        guard.as_ref().is_some_and(|s| {
            s.composing && s.insertion_end.is_some() && s.layout.as_ref().is_some_and(|l| !l.settled_at(now - s.start))
        })
    }

    /// 入场动画已全部结束时丢弃排版（整形结果、字形、槽位），只保留起始时刻与调度表。
    /// 再次绘制时按调度表重建，所有行都判定为已完成，不会重播动画
    pub fn release_if_idle(&self, now: f64) {
        let Ok(mut guard) = self.0.try_borrow_mut() else { return };
        let Some(s) = guard.as_mut() else { return };
        let elapsed = now - s.start;
        if s.exits.is_empty() && s.layout.as_ref().is_some_and(|l| l.settled_at(elapsed)) {
            s.layout = None;
            s.key = None;
        }
    }
}

/// 取同一视觉行上已出发文字的最右缘。快速连打时，新字的起点可能落在上一个字后面。
pub(super) fn follow_position(s: &RiseState, anchor: usize, elapsed: f64, font_size: Px) -> Option<(Point<f32>, f32)> {
    let layout = s.layout.as_ref()?;
    let st = &*s.style;
    if layout.settled_at(elapsed) || st.cfg.instant_enter {
        return None;
    }
    let chain = follow_chain(s.text.as_ref(), anchor, &s.schedule.times, elapsed, st)?;
    let lh = s.key.as_ref()?.line_height;
    let &(first, _) = chain.first()?;
    let (x0, row) = layout.position_of(first, lh)?;
    let shift = st.cfg.shift_em * font_size.as_f32();
    let mut right = f32::NEG_INFINITY;
    for (at, p) in chain {
        let (x, y) = layout.position_of(at, lh)?;
        if y != row {
            break;
        }
        let left = if p >= st.cutoff { 0.0 } else { 1.0 - st.lut.eval(p) };
        right = right.max(x.0 + shift * left);
    }
    Some((Point::new(x0.0, row.0), right))
}

#[inline]
pub fn shared_str_eq(a: &Str, b: &Str) -> bool {
    let (x, y) = (a.as_ref(), b.as_ref());
    x.len() == y.len() && (std::ptr::eq(x.as_ptr(), y.as_ptr()) || x == y)
}

#[inline]
pub fn common_prefix_len(a: &str, b: &str) -> usize {
    if b.starts_with(a) {
        return a.len();
    }
    let mut n = a.as_bytes().iter().zip(b.as_bytes()).take_while(|(x, y)| x == y).count();
    while n > 0 && !(a.is_char_boundary(n) && b.is_char_boundary(n)) {
        n -= 1;
    }
    n
}

/// 光标跟随链：自光标向前，列出“已出发”的可见字，每项为 (该字右侧延伸到的字节位置, 该字的线性进度)。
/// 首项是光标贴靠点：光标前没有待出发的字时就是光标本身，否则是最后一个已出发字的末尾（粘贴时随入场波浪前进）。
/// 其后每项延伸到下一个已出发字的起点，字后面的空白随该字一起移动。
/// 进度到达 cutoff 视为已落定，链在第一个已落定的字处结束（再往前的字不会比它更靠右）；遇到换行也结束。
/// 光标前的字全部落定、或光标与最后一个字之间隔着换行时返回 None，光标按逻辑位置绘制
pub fn follow_chain(text: &str, cursor: usize, times: &[f64], elapsed: f64, style: &Style) -> Option<FollowChain> {
    let (mode, duration, cutoff) = (style.cfg.stagger_mode, style.cfg.duration, style.cutoff);
    if cursor > text.len() || !text.is_char_boundary(cursor) || duration <= FINISH_EPS {
        return None;
    }
    let head = &text[..cursor];
    // 调度表与 text 同步（times 的长度就是整段的序号数）：光标在末尾附近时从尾部数，逐帧调用也不切分整段
    let mut ord = ordinals_before(text, cursor, times.len(), mode);
    let mut out = FollowChain::new();
    let (mut pending, mut newline, mut edge) = (false, false, cursor);
    for (i, g) in head.grapheme_indices(true).rev() {
        if g.contains('\n') {
            if !out.is_empty() {
                break;
            }
            newline = true;
            continue;
        }
        // 零宽字符（以及 EachVisible 下的空白）不占序号，光标不为它们单独前进
        if !takes_ordinal(g, mode) {
            continue;
        }
        ord = ord.checked_sub(1)?;
        let local = elapsed - *times.get(ord)?;
        // 本帧刚输入的字起始时刻恰为 now：算作已出发（进度 0），否则光标会先退到上一个字后面一帧
        if local < 0.0 {
            pending = true;
            continue;
        }
        let p = local as f32 / duration;
        if out.is_empty() {
            if !pending && (newline || p >= cutoff) {
                return None;
            }
            out.push((if pending { i + g.len() } else { cursor }, p.min(cutoff)));
        } else {
            out.push((edge, p.min(cutoff)));
        }
        edge = i;
        if p >= cutoff || out.len() == out.inline_size() {
            break;
        }
    }
    if out.is_empty() && pending {
        out.push((0, cutoff));
    }
    (!out.is_empty()).then_some(out)
}

pub type FollowChain = SmallVec<[(usize, f32); 16]>;

/// 公共后缀字节数，两侧切点都落在字符边界上
#[inline]
pub fn common_suffix_len(a: &str, b: &str) -> usize {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    let mut n = x.iter().rev().zip(y.iter().rev()).take_while(|(p, q)| p == q).count();
    while n > 0 && !(a.is_char_boundary(a.len() - n) && b.is_char_boundary(b.len() - n)) {
        n -= 1;
    }
    n
}
