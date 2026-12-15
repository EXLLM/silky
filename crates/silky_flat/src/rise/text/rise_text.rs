//! RiseText 本体：量好的尺寸、构造与各项设置，推进动画、跟踪退场。

use crate::{Deco, RuleAt, Typeface, Hsl, Px, Str, Size, RunStyle, Pane, TextBlock, Fold};
use smallvec::SmallVec;
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

use crate::rise::config::CharRiseConfig;
use crate::rise::constants::{FINISH_EPS, WRAP_EPS};
use crate::rise::layout::{ordinals_before, ordinals_in, takes_ordinal, unit_of, wrap_for, GlyphInst, Layout, LayoutKey, Schedule, Slot, Style, StyleKey, Tints, Unit};
use crate::rise::paint::{clip_fronts, motion_margin};
use crate::rise::select::SelectTint;
use crate::rise::mix;

use super::*;

pub(crate) struct Arranged {
    pub layout: Rc<Layout>,
    pub style: Rc<Style>,
    pub elapsed: f64,
    pub font_size: Px,
    pub line_height: Px,
    pub color: Hsl,
    /// clip_behind 时每个字槽左侧的裁切线（相对元素原点），否则为空
    pub clips: Vec<Option<Px>>,
    /// 删除时留下、正在退场的字
    pub ghosts: Vec<Ghost>,
    /// 还在等待开始（hold 只拦没开始的字，已经开始的照常画）：什么都不画，也不请求后续帧
    pub(crate) held: bool,
    /// 整段退场开始的时刻（与 elapsed 同一时间轴），见 RiseText::leave
    pub leave: Option<f64>,
    /// 选中渐变（见 select.rs）
    pub tint: Option<SelectTint>,
    /// 这一帧登记进加载波的各行，绘制时兑现
    pub(super) tickets: Vec<(Ticket, Range<usize>)>,
    /// 一行中间删掉了字：这一行删除处后面的字此刻往右偏多少，贴着退场的字的右缘滑回来（见 paint_with_tail）
    pub(super) tail: Option<(Px, Px, Px)>,
    /// 入场中的字后，同一视觉行上的后缀位移：(行顶, 起始序号, 水平位移)
    pub(super) insertion_tail: Option<(Px, u32, Px)>,
    /// 输入使已有文字换行时的位移。
    pub(crate) reflow: Option<glide::Reflow>,
    /// 页面缩放重新分行：新的折法（带着各字形从哪滑过来）、按多宽排的、此刻还差几成（见 Glide）
    pub(crate) glide: Option<(Rc<crate::text::Laid>, f32, f32)>,
}

impl Arranged {
    pub(crate) fn insertion_shift(&self, slot: &Slot) -> Px {
        match self.insertion_tail {
            Some((row, from, dx)) if slot.row_top == row && slot.ordinal >= from => dx,
            _ => Px(0.0),
        }
    }

    /// 都落定了：可以当普通的字画
    pub(crate) fn done(&self) -> bool {
        !self.held && self.tickets.is_empty() && self.ghosts.is_empty() && self.leave.is_none() && self.tint.is_none() && self.tail.is_none() && self.glide.is_none() && self.reflow.is_none() && self.layout.settled_at(self.elapsed)
    }

    /// 位移、模糊伸出行框最远的距离
    pub fn margin(&self) -> Px {
        motion_margin(&self.style.cfg, self.font_size.as_f32())
    }
}

// 输入框复用定位用的段落，只有真正重建 Layout 时才复制行。
pub(super) enum MeasuredLines {
    Owned(Vec<TextBlock>),
    Shared(Rc<crate::lines::Para>),
}

impl MeasuredLines {
    pub(super) fn as_slice(&self) -> &[TextBlock] {
        match self {
            Self::Owned(lines) => lines,
            Self::Shared(para) => &para.lines,
        }
    }

    pub(super) fn into_lines(self) -> Vec<TextBlock> {
        match self {
            Self::Owned(lines) => lines,
            Self::Shared(para) => para.lines.clone(),
        }
    }
}

pub struct Measured {
    pub wrap_width: Option<Px>,
    pub size: Size<Px>,
    pub soft_wrapped: bool,
    pub(super) lines: MeasuredLines,
}

impl Measured {
    pub fn reusable(&self, w: Px) -> bool {
        match self.wrap_width {
            Some(ww) if (ww.as_f32() - w.as_f32()).abs() <= WRAP_EPS => true,
            _ if !self.soft_wrapped => w.as_f32() + WRAP_EPS >= self.size.width.as_f32(),
            _ => false,
        }
    }
}

/// 本帧各折行宽度的测量结果。布局引擎在单次排版过程中会以多种约束宽度探测同一节点
/// （MaxContent / MinContent / Definite，嵌套 flex 下单条消息每帧探测 10~15 次），
/// 同宽度直接复用，摆放时再从中挑可用于最终宽度的一份
#[derive(Default)]
pub struct Gauge {
    pub(super) wide: SmallVec<[Measured; 2]>,
    pub(super) least: Option<Size<Px>>,
}

impl Gauge {
    pub(crate) fn with_lines(wrap_width: Option<Px>, size: Size<Px>, soft_wrapped: bool, para: Rc<crate::lines::Para>) -> Self {
        Self { wide: smallvec::smallvec![Measured { wrap_width, size, soft_wrapped, lines: MeasuredLines::Shared(para) }], least: None }
    }

    /// 按宽度 w 折行的那一份，取走
    pub(super) fn take(&mut self, w: Px) -> Option<MeasuredLines> {
        std::mem::take(&mut self.wide).into_iter().find(|m| m.reusable(w)).map(|m| m.lines)
    }
}

#[derive(Clone)]
pub struct RiseText {
    pub text: Str,
    pub font: Typeface,
    pub font_size: Px,
    pub line_height: Px,
    pub color: Hsl,
    pub config: CharRiseConfig,
    pub(super) time: Option<f64>,
    pub(super) cache: Option<RiseCache>,
    pub(super) frozen: bool,
    pub(super) compose: bool,
    pub(super) nowrap: bool,
    pub(super) hold: bool,
    pub(super) delay: f64,
    /// 按行放行的加载动画（见 feed）
    pub(super) feed: Option<Rc<dyn LoadFeed>>,
    /// 富文本：各段的字体（粗细、斜体、等宽）、颜色、底色，与签名
    pub(super) rich: Option<(Rc<[RunStyle]>, u64)>,
    /// 接力入场：读出新字最早的出场时刻（绝对时间），排完自己的字后写回下一片叶子可用的时刻
    pub(super) chain: Option<Rc<Cell<f64>>>,
    /// 整段退场开始的时刻（at_time 的时间轴）
    pub(super) leave: Option<f64>,
    pub(super) reveal: Option<Rc<Reveal>>,
    pub(super) tint: Option<SelectTint>,
    /// 输入框里光标此刻的字节位置：编辑定位用（见 edit_span）
    pub(super) caret: Option<usize>,
    /// 逐字折起、展开（见 fold）
    pub(super) fold: Option<(CharRiseConfig, Folder)>,
}

/// 逐字折起、展开（见 RiseText::fold）：给字槽的序号与它落定时的框（窗口坐标），回此刻的进度（1 = 原样、0 = 折尽）
pub type Folder = Rc<dyn Fn(usize, crate::Rect<Px>) -> f32>;

impl RiseText {
    #[must_use]
    pub fn new(
        text: impl Into<Str>,
        font: Typeface,
        font_size: Px,
        line_height: Px,
        color: Hsl,
    ) -> Self {
        Self {
            text: text.into(),
            font,
            font_size,
            line_height,
            color,
            config: CharRiseConfig::default(),
            time: None,
            cache: None,
            frozen: false,
            compose: false,
            nowrap: false,
            hold: false,
            delay: 0.0,
            feed: None,
            rich: None,
            chain: None,
            leave: None,
            reveal: None,
            tint: None,
            caret: None,
            fold: None,
        }
    }

    /// 输入框里光标此刻的字节位置
    #[must_use]
    pub fn caret(mut self, caret: usize) -> Self {
        self.caret = Some(caret);
        self
    }

    /// 选中渐变：各字按选中程度向选中色混合（见 select.rs）
    #[must_use]
    pub fn select_tint(mut self, tint: Option<SelectTint>) -> Self {
        self.tint = tint;
        self
    }

    /// 绘制时把已开始入场的字的范围汇总进来（见 Reveal）
    #[must_use]
    pub fn reveal(mut self, reveal: Option<Rc<Reveal>>) -> Self {
        self.reveal = reveal;
        self
    }

    /// 富文本：runs 的长度之和须等于文本长度；sig 为样式签名（样式变了即使文字没变也重新整形）
    #[must_use]
    pub fn rich(mut self, runs: Rc<[RunStyle]>, sig: u64) -> Self {
        if runs.iter().map(|r| r.len).sum::<usize>() == self.text.len() {
            self.rich = Some((runs, sig));
        }
        self
    }

    /// 与前后几段文字接力入场（见 Schedule::sync_after）。同一条消息的各片叶子共用同一个 Cell，按绘制顺序依次读写
    #[must_use]
    pub fn chain(mut self, chain: Rc<Cell<f64>>) -> Self {
        self.chain = Some(chain);
        self
    }

    /// 整段退场：从时刻 at（at_time 的时间轴）起，每个字自左向右依次倒放入场动画（按本身的配置），
    /// 原样显示的字一个个按入场的反方向离开、变糊、淡出。不再有入场：文字一出现就是落定的样子。
    /// 发送出去的输入文字用它（见 InputView 的 sent），配置取向上飘走的一套（rise_em 为负）
    #[must_use]
    pub fn leave(mut self, at: f64) -> Self {
        self.leave = at.is_finite().then_some(at);
        self
    }

    /// 逐字折起、展开：每个字按 by 给的进度放 style 的入场，不看自己的入场时刻——1 往 0 走就是倒放，与输入框里删掉的字
    /// 同一套（clip_behind 的退回自己左缘身后），0 往 1 走就是打进来的样子。
    /// 自己的入场还没放完的字两样一起：形态按折的，不透明度再乘上入场的
    #[must_use]
    pub fn fold(mut self, style: CharRiseConfig, by: Folder) -> Self {
        self.fold = Some((style, by));
        self
    }

    /// 暂不开始：动画时间轴停在起点，什么都不画（例如内容此刻被虚化盖住，看不见）。
    /// 解除后从头播放
    #[must_use]
    pub fn hold(mut self, hold: bool) -> Self {
        self.hold = hold;
        self
    }

    /// 首次绘制（或 hold 解除）后再等这么久才开始入场
    #[must_use]
    pub fn start_delay(mut self, seconds: f64) -> Self {
        self.delay = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
        self
    }

    /// 按行放行的加载动画（见 LoadFeed）：每一行露出来了才开始，同一帧露出来的行由 feed 排序。
    /// 一大段只露出上面几行时，下面的行等滚到了再加载，不在看不见的地方放完。
    /// start_delay、max_total_delay、reverse 都不再管用；hold 仍拦着不放。要配合 with_cache：号牌兑现到缓存的调度表上
    #[must_use]
    pub fn feed(mut self, feed: Rc<dyn LoadFeed>) -> Self {
        self.feed = Some(feed);
        self
    }

    /// 单行显示：测量与排版都不按宽度折行（设置抽屉里的单行输入框，超出部分由外层裁剪、水平滚动）
    #[must_use]
    pub fn nowrap(mut self) -> Self {
        self.nowrap = true;
        self
    }

    /// 本帧文本变化来自输入法预编辑（组字中）：新旧片段按字素对齐，已经出现过的字保留入场时刻，
    /// 只有真正新增的字入场。普通编辑不要置位：删掉一个词马上重打同样的字母时，新字应当照常入场
    #[must_use]
    pub fn compose(mut self, compose: bool) -> Self {
        self.compose = compose;
        self
    }

    #[must_use]
    pub fn with_config(mut self, config: CharRiseConfig) -> Self {
        self.config = config;
        self
    }

    /// 指定动画时间轴（秒）。传入视图的锁相逻辑时钟后，逐字动画与弹簧、滚动同相推进，
    /// 不受摆放时刻抖动影响，长时间空闲后恢复也不会突跳
    #[must_use]
    pub fn at_time(mut self, seconds: f64) -> Self {
        self.time = seconds.is_finite().then_some(seconds);
        self
    }

    /// 使用调用方持有的动画状态，离开视口也可保留
    #[must_use]
    pub fn with_cache(mut self, cache: RiseCache) -> Self {
        self.cache = Some(cache);
        self
    }

    /// 声明文本已定稿、不会再变。配合 with_cache，测量阶段在宽度与字体不变时直接复用缓存排版的尺寸，
    /// 不再每帧对全文 paragraphs（逐行分配字符串、哈希查缓存）。
    /// 流式文本与上次共用同一段字符串且样式不变时也复用。
    #[must_use]
    pub fn frozen(mut self, frozen: bool) -> Self {
        self.frozen = frozen;
        self
    }

    pub(super) fn runs(&self) -> SmallVec<[RunStyle; 1]> {
        match &self.rich {
            // 底色、删除线自己跟着字的入场画（见 paint.rs），整形的字里不再带着，不然落定后又画一遍
            Some((runs, _)) => runs.iter().map(|r| RunStyle { deco: Deco { back: None, rule: r.deco.rule.filter(|l| l.at == RuleAt::Below) }, ..r.clone() }).collect(),
            None => smallvec::smallvec![RunStyle {
                len: self.text.len(),
                font: self.font.clone(),
                color: self.color,
                deco: Default::default(),
            }],
        }
    }

    pub(super) fn runs_sig(&self) -> u64 {
        self.rich.as_ref().map_or(0, |r| r.1)
    }

    pub(super) fn shape_lines(&self, pane: &mut Pane, width: Px) -> Vec<TextBlock> {
        pane
            .typesetter()
            .paragraphs(self.text.clone(), self.font_size, &self.runs(), Fold::width(wrap_for(width).filter(|_| !self.nowrap)))
    }

    pub(super) fn arranged(&self, layout: Rc<Layout>, style: Rc<Style>, elapsed: f64) -> Arranged {
        Arranged {
            layout,
            style,
            elapsed,
            font_size: self.font_size,
            line_height: self.line_height,
            color: self.color,
            clips: Vec::new(),
            ghosts: Vec::new(),
            held: false,
            leave: None,
            tint: self.tint.clone(),
            tickets: Vec::new(),
            tail: None,
            insertion_tail: None,
            glide: None,
            reflow: None,
        }
    }

    /// 动画进行中时补齐依赖布局位置的绘制数据：裁切线
    pub(super) fn prepare_motion(&self, pre: &mut Arranged) {
        let layout = pre.layout.clone();
        if pre.leave.is_some() || layout.settled_at(pre.elapsed) {
            return;
        }
        if pre.style.cfg.clip_behind {
            pre.clips = clip_fronts(&layout, pre);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn advance(
        &self,
        state: Option<RiseState>,
        measured: Option<MeasuredLines>,
        key: LayoutKey,
        config: CharRiseConfig,
        now: f64,
        scale_factor: f32,
        width: Px,
        pane: &mut Pane,
    ) -> (Arranged, RiseState) {
        let animate = !config.reduced_motion && config.duration > FINISH_EPS;
        let fs = self.font_size.as_f32();
        let sk: StyleKey = (fs.to_bits(), scale_factor.to_bits(), config);
        let delay = self.delay;
        let gated = self.feed.is_some() && self.cache.is_some() && animate;
        let mut state = match state {
            Some(s) => s,
            None => RiseState {
                start: if gated { now } else { now + delay },
                schedule: Schedule { times: Vec::new(), gated },
                direction: self.feed.as_ref().map_or(0, |feed| feed.direction_revision()),
                text: self.text.clone(),
                style: Style::shared(config, fs, scale_factor),
                style_key: Some(sk),
                key: None,
                layout: None,
                recent: None,
                composing: self.compose,
                exits: Vec::new(),
                exit_before: None,
                insertion_end: None,
                waiting: false,
                glide: None,
                reflow: None,
            },
        };
        // 上一次按多宽排的：页面缩放时比例每帧在变，风格跟着换、排版的键被清掉，要先记下来（见下面重新分行时滑过去）
        let laid_w = state.key.as_ref().map(|k| k.width);
        if state.style_key.as_ref() != Some(&sk) {
            state.style = Style::shared(config, fs, scale_factor);
            state.style_key = Some(sk);
            state.key = None;
        }
        if state.schedule.gated != gated {
            if !gated {
                // 关掉按行放行时，已等待的字现在开始
                let el = now - state.start;
                state.schedule.times.iter_mut().filter(|t| t.is_infinite()).for_each(|t| *t = el);
            }
            // 流式回复完成后加入加载波时，保留已经播放的时刻，滚出视口的行再复位
            state.schedule.gated = gated;
            state.key = None;
        }
        // 按行放行的起点在创建时就定了，各行轮到时才排上时刻；hold 只拦着不登记（见 request_rows）
        if !state.schedule.gated {
            (state.start, state.waiting) = gate_start(state.start, state.waiting, self.hold, now, delay);
        }
        let elapsed = (now - state.start).max(0.0);

        let mut changed = None;
        // 文本未变（指针相等）时跳过前缀比较，长消息每帧省一次全文 memcmp
        if !shared_str_eq(&state.text, &self.text) {
            let (old, new) = (state.text.clone(), self.text.clone());
            // 组字时只在同一行前插才用光标消除重复字母的歧义。
            let caret = self.caret.filter(|&at| {
                (!self.compose && !state.composing)
                    || (self.compose && new.len() > old.len() && new.as_bytes().get(at).is_some_and(|&b| b != b'\n'))
            });
            let old_count = state.schedule.times.len();
            let edit = track_edit(
                &mut state.schedule, &mut state.recent, state.composing, self.compose,
                old.as_ref(), new.as_ref(), caret, elapsed, &config,
            );
            let end = edit.pl + edit.new_len;
            if animate && !self.nowrap && self.caret.is_some() && !config.instant_enter {
                let mode = config.stagger_mode;
                let start = ordinals_before(&old, edit.pl, old_count, mode);
                changed = Some((old_count, start..start + ordinals_in(&new[edit.pl..end], mode)));
            }
            state.insertion_end = (animate && self.caret.is_some() && edit.new_len > 0
                && new.as_bytes().get(end).is_some_and(|&b| b != b'\n')).then_some(end);
            self.track_exits(&mut state, edit, old.as_ref(), elapsed, animate);
        }
        state.composing = self.compose;

        let stale = state.layout.is_none() || state.key.as_ref() != Some(&key) || !shared_str_eq(&state.text, &self.text);
        if stale {
            let prev = state.layout.take();
            // 页面缩放途中同一段字按新的宽度重新分行：字从原来的地方滑过去，不一下子跳到新的一行
            let width_only = laid_w.is_some_and(|w| w != key.width) && shared_str_eq(&state.text, &self.text);

            let before = prev.clone().filter(|_| width_only && animate && pane.holds_rewinds());
            let lines = measured.map(MeasuredLines::into_lines).unwrap_or_else(|| self.shape_lines(pane, width));
            // 末尾继续打字且行高未变时，保留原来的字槽缓冲复用。
            let reflow = changed.and_then(|(count, range)| {
                let old = prev.as_ref()?;
                if state.reflow.is_none() && lines.len() == old.lines.len() {
                    let height = old.info.last()?.height;
                    let single_row = lines.len() == 1 && height == self.line_height;
                    if (single_row || range.start == count) && lines.last()?.size(self.line_height).height == height {
                        return None;
                    }
                }
                Some((old.clone(), count, range))
            });
            let tints = match &self.rich {
                Some((runs, _)) => Tints::from_runs(runs, self.color),
                None => Tints::from_runs(&[], self.color),
            };
            let floor_at = self.chain.as_ref().map_or(f64::NEG_INFINITY, |c| c.get() - state.start);
            let layout =
                Layout::build(lines, &key, &state.style, &mut state.schedule, elapsed, animate, prev, &tints, floor_at);
            if let Some((before, anchor)) = state.exit_before.take() {
                rebase_exits(&mut state.exits, &before, &layout, anchor, self.line_height);
            }
            let face = glide::face(self.font_size, self.line_height);
            let old_w = laid_w.map_or(0.0, Px::as_f32);
            state.glide = before.and_then(|b| Glide::between(&b, old_w, state.glide.as_ref(), &layout, key.width.as_f32(), face, now));
            state.reflow = reflow.and_then(|(old, count, range)| {
                glide::Reflow::between(&old, &layout, state.reflow.as_ref(), count, range, self.line_height, &config, elapsed)
            });
            state.layout = Some(Rc::new(layout));
            state.text = self.text.clone();
            state.key = Some(key);
        }
        if let Some(c) = &self.chain {
            // 下一片叶子的新字排在本片最后一个字之后
            if let Some(&last) = state.schedule.times.last() {
                c.set(c.get().max(state.start + last + f64::from(config.stagger)));
            }
        }
        let layout = state.layout.clone().expect("layout built above");
        if state.schedule.gated {
            let times = &state.schedule.times;
            state.waiting = !times.is_empty() && times.iter().all(|t| t.is_infinite());
        }
        let mut pre = self.arranged(layout, state.style.clone(), elapsed);
        pre.held = state.waiting;
        pre.leave = self.leave.map(|t| t - state.start);
        pre.ghosts = ghosts_at(&mut state.exits, &pre, elapsed);
        pre.tail = self.tail_of(&state, elapsed);
        pre.insertion_tail = self.insertion_tail(&state, elapsed);
        if pre.layout.settled_at(elapsed) {
            state.insertion_end = None;
        }
        if state.glide.as_ref().is_some_and(|g| g.left(now) <= 0.0) {
            state.glide = None;
        }
        if state.reflow.as_ref().is_some_and(|r| !r.active(elapsed)) {
            state.reflow = None;
        }
        pre.reflow = state.reflow.clone();
        pre.glide = state.glide.as_ref().map(|g| (g.laid.clone(), g.width, g.left(now)));
        (pre, state)
    }

    pub(super) fn insertion_tail(&self, state: &RiseState, elapsed: f64) -> Option<(Px, u32, Px)> {
        let end = state.insertion_end?;
        let layout = state.layout.as_ref()?;
        let (front, right) = follow_position(state, end, elapsed, self.font_size)?;
        if layout.bidi_at(end) {
            return None;
        }
        let (x, row) = layout.position_of(end, self.line_height)?;
        // 折到别行的字保留该行的排版位置，不能拿上一行的 x 来平移。
        if Px(front.y) != row {
            return None;
        }
        let dx = Px(right.clamp(0.0, front.x.max(0.0))) - x;
        let ordinal = ordinals_before(&state.text, end, state.schedule.times.len(), state.style.cfg.stagger_mode);
        (dx < Px(0.0)).then_some((row, ordinal as u32, dx))
    }

    /// 最近一次删除处后面同一行还有字时：(行顶, 删除处的 x, 此刻往右偏多少)，见 paint_with_tail。
    /// 有字正在入场（删除途中又打了字）时不挪：新打的字就在删除处，它要自己入场
    pub(super) fn tail_of(&self, state: &RiseState, elapsed: f64) -> Option<(Px, Px, Px)> {
        let anchor = state.exits.last()?.anchor;
        let layout = state.layout.as_ref()?;
        let rest = state.text.get(anchor..)?.split('\n').next()?;
        if !layout.settled_at(elapsed) || layout.bidi_at(anchor) || rest.graphemes(true).all(|g| unit_of(g) != Unit::Ink) {
            return None;
        }
        let (ax, row) = layout.position_of(anchor, self.line_height)?;
        let dx = soft_edge(exit_edge(state, anchor, elapsed, self.font_size)?);
        (dx > Px(0.05)).then_some((row, ax, dx))
    }

    /// 维护退场的字：之后的编辑让删除处随之平移；纯删除时，被删的字按删除前的位置留下副本，从它此刻的入场进度开始倒放。
    /// 删除处之后本行还有字时，后面的字贴着退场的字的右缘滑回来补位（见 paint_with_tail），不与副本叠在一起。
    /// 输入法组字中退格删掉拼音字母、或整段放弃预编辑也是纯删除，与普通打字同一套退场；
    /// 预编辑被替换（继续打字、重新切分、选词上屏）不算，上屏的字照常入场。
    /// 一次删掉多个字时自右向左依次退场，与粘贴时自左向右的入场波浪相反
    pub(super) fn track_exits(&self, state: &mut RiseState, edit: Edit, old: &str, el: f64, animate: bool) {
        let Edit { pl, old_len, new_len, recalled } = edit;
        // 程序写入（载入设置、整段替换）不播放动画：之前留下的退场副本也一并清掉，不叠在新文本上
        if !animate {
            state.exits.clear();
            return;
        }
        // 有的平台换预编辑时先清空、下一帧再整段写回：写回的字找回了入场时刻、原样显示，清空时留下的副本撤掉
        if recalled {
            state.exits.retain(|x| !(x.anchor == pl && el - x.born <= RECALL_SEC));
        }
        for x in &mut state.exits {
            if x.anchor >= pl + old_len {
                x.anchor = x.anchor + new_len - old_len;
            } else if x.anchor > pl {
                x.anchor = pl;
            }
        }
        let st = state.style.clone();
        // 又有新的编辑（接着删、或在删除处打字）：之前还在退场的字加速退完，不在删除处拖出一长串、也不与新打的字叠在一起
        for x in &mut state.exits {
            x.rush(el, &st);
        }
        let cfg = st.cfg;
        let pure_delete = old_len > 0 && new_len == 0;
        // 删除处后面同一行还有字时也倒放：后面的字贴着退场的字的右缘滑回来补位（见 paint_with_tail），不叠在一起
        if !(cfg.exit_anim && pure_delete) {
            return;
        }
        let Some(layout) = state.layout.clone() else { return };
        let mode = cfg.stagger_mode;
        let (a, b) = (pl, pl + old_len);
        if ordinals_in(&old[a..b], mode) > EXIT_MAX {
            return;
        }
        let lh = self.line_height;
        let caps = layout.capture(a, b, lh, mode);
        // 被删的字删除前的入场进度：按可见字序号取它的入场时刻与风格（track_edit 刚把它们从调度表里移进 recent）
        let times = match state.recent.as_ref().filter(|r| r.pos == pl && r.text.len() == old_len) {
            Some(r) => r.times.clone(),
            None => Vec::new(),
        };
        let mut ord = 0usize;
        let mut fresh: Vec<Exit> = Vec::with_capacity(caps.len());
        // 删掉的字如果选中着，带着此刻的颜色退场
        let tinted = self.tint.as_ref().and_then(|t| Some((t.removed.clone()?, t.color, ordinals_in(&old[..a], mode))));
        let seg = &old[a..b];
        let mut gi = seg.grapheme_indices(true).peekable();
        for c in caps {
            // 对齐 capture 返回的字素与可见字序号
            while let Some(&(off, g)) = gi.peek() {
                if off >= c.off {
                    break;
                }
                if takes_ordinal(g, mode) {
                    ord += 1;
                }
                gi.next();
            }
            // 删除前的入场进度，就是倒放的起点；还没出现的字没有可退的
            let p0 = times
                .get(ord)
                .filter(|_| !cfg.instant_enter)
                .map_or(st.cutoff, |&t0| ((el - t0) as f32 / cfg.duration.max(FINISH_EPS)).min(st.cutoff));
            if !(p0 > 0.0) {
                continue;
            }
            let glyphs = c.glyphs.iter().map(|g| GlyphInst { x: c.slot.x + g.x, ..*g }).collect();
            let ink = tinted.as_ref().map(|(amounts, color, base)| mix(self.color, *color, amounts.get(base + ord).copied().unwrap_or(0.0)));
            fresh.push(Exit { anchor: pl, slot: c.slot, glyphs, t: el, p0, rate: cfg.exit_speed, ch: c.ch, born: el, ink });
        }
        // 自右向左依次退场：最右边的字先走
        let n = fresh.len();
        if n > 1 {
            let step = (f64::from(cfg.exit_max_delay.unwrap_or(cfg.max_total_delay)) / n as f64).min(f64::from(cfg.exit_stagger));
            for (j, x) in fresh.iter_mut().rev().enumerate() {
                x.t = el + step * j as f64;
            }
        }
        if !fresh.is_empty() {
            state.exit_before = Some((layout, pl));
        }
        state.exits.extend(fresh);
    }
}
