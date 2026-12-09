//! Md 本体：常量、标题字号、块结构的遍历与入场接力。

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use silky_flat::rise::{CharRiseConfig, RiseCache};
use silky_flat::*;
use silky_flat::{block, Watch, ROUND};

use crate::consts::LINE_HEIGHT;
use crate::text::markdown::{for_each_leaf_in, Block, Doc};
use crate::text::message::{MdSizes, SizesKey};
use crate::util::{alpha_linear, mix};
use crate::view::chat::md_motion::*;
use silky_flat::rise::select::{SelectTint, Wave};

use super::*;

/// 正文
pub(in crate::view) const BODY: (f32, f32) = (15.0, LINE_HEIGHT);
/// 代码块（等宽）
pub(in crate::view) const CODE: (f32, f32) = (13.0, 20.0);
/// 代码块头一行（语言、下载）的高度；下载按钮的点按区往上下各伸出 CODE_SAVE_RISE（代码块的上内边距是 10），左右留 CODE_SAVE_PAD
pub(super) const CODE_HEAD_H: f32 = 14.0;
pub(super) const CODE_SAVE_RISE: f32 = 8.0;
pub(super) const CODE_SAVE_PAD: f32 = 8.0;
/// 表格单元格
pub(super) const CELL: (f32, f32) = (14.0, 21.0);
/// 块与块之间
pub(super) const BLOCK_GAP: f32 = 10.0;
/// 列表项之间
pub(super) const ITEM_GAP: f32 = 4.0;
/// 视口上下各留出这么多像素：这个范围之外的段换成等高的空白。位置按上一次摆好的、扣除这一帧的滚动量估计，
/// 留的这点余量只需盖住消息自身的位移（入场弹簧、收起）
pub(in crate::view) const CULL_MARGIN: f32 = 120.0;
/// 正在滚的时候往滚动的方向多排这么多：这一截滚完之前表不用重写（见 render.rs 的 ChatView::pace）
pub(in crate::view) const RIDE_MARGIN: f32 = 420.0;
/// 思考过程：正文的字号与行高、内容下方的留白
pub(in crate::view) const THINK_BODY: (f32, f32) = (13.5, 21.0);
pub(in crate::view) const THINK_PAD_B: f32 = 12.0;
/// 思考途中内容的上缘淡出的高度：旧字化进框里，不是被一条边切开
pub(super) const THINK_FADE: f32 = 72.0;
/// 刚冒出来的字在下缘淡入的高度
pub(super) const THINK_FADE_B: f32 = 10.0;
/// 与下面的正文之间的距离；展开着时再多空出这么多，想的和答的分得开
pub(super) const THINK_GAP: f32 = 8.0;
pub(super) const THINK_OPEN_GAP: f32 = 6.0;
/// 标题行：星的大小、与正文之间的距离，“正在思考”的光波扫过一遍的时长、比字多走的格数
pub(super) const THINK_STAR: f32 = 14.0;
pub(super) const THINK_HEAD_GAP: f32 = 6.0;
pub(super) const THINK_HEAD_H: f32 = 16.0;
pub(super) const SHIMMER_SEC: f64 = 1.5;
pub(super) const SHIMMER_PAD: f64 = 4.0;
/// 思考内容缩进到标题文字的起点（星 + 间距），左边留给从星下垂下来的那条细线
pub(in crate::view) const THINK_INDENT: f32 = THINK_STAR + 6.0;
/// 细线：浓度（字的颜色叠一层薄纱）、顶端离内容顶边、末端渐隐的长度
pub(super) const RAIL_INK: f32 = 0.26;
pub(super) const RAIL_TOP: f32 = 1.0;
pub(super) const RAIL_TAIL: f32 = 22.0;
/// 笔尖：思考途中细线末端那一截强调色的长度、辉光
pub(super) const TIP_LEN: f32 = 30.0;
pub(super) const TIP_GLOW: f32 = 4.0;
/// 收起途中：字最模糊到这个 σ、整段往上收这么远，下缘化开的高度；不透明度按 (1 − 收起程度)^FOLD_FADE 褪
pub(in crate::view) const FOLD_BLUR: f32 = 3.2;
pub(in crate::view) const FOLD_LIFT: f32 = 10.0;
pub(in crate::view) const FOLD_FEATHER: f32 = 28.0;
pub(in crate::view) const FOLD_FADE: f32 = 1.4;
/// 标题文字入场时最模糊到这个 σ
pub(super) const HEAD_BLUR: f32 = 3.0;
/// 标题行在加载的波里占几个字（“思考过程”）
pub(super) const HEAD_CHARS: usize = 4;
/// 带颜色的部分都从正文颜色调出来：底板是正文颜色叠在背景上的一层薄纱（与表格同一个办法，见 md_motion.rs），什么背景上都贴合；
/// 行内代码、链接是正文颜色往强调色偏一点。这几个数是：代码块底板、行内代码底色的浓度，引用竖线的浓度，
/// 行内代码、链接偏向强调色的比例
pub(super) const CODE_FILL: f32 = 0.055;
pub(super) const CODE_CHIP: f32 = 0.085;
pub(super) const QUOTE_BAR: f32 = 0.22;
pub(super) const CODE_INK: f32 = 0.35;
/// 公式的字往强调色偏一点，看得出哪一段是公式（不铺底色：公式常常夹在句子里，一块块底色太碎）
pub(super) const MATH_INK: f32 = 0.2;
pub(super) const LINK_INK: f32 = 0.8;

pub(super) fn heading_metrics(level: u8) -> (f32, f32, Weight) {
    match level {
        1 => (21.0, 30.0, Weight::BOLD),
        2 => (18.5, 27.0, Weight::BOLD),
        3 => (16.5, 25.0, Weight::SEMIBOLD),
        _ => (15.0, LINE_HEIGHT, Weight::SEMIBOLD),
    }
}

/// 叶子所在的块：各自的逐字入场略有不同
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// 段落、列表项、引用里的正文
    Body,
    Heading,
    Code,
    Cell,
}

/// 表格单元格的上浮相对正文的比例（默认的 1.5em 对应 0.8em）
pub(super) const CELL_RISE: f32 = 0.8 / 1.5;

/// 按块的种类调整逐字入场（base 为流式的默认入场或加载动画，见 CharRiseConfig）。
/// 流式输出时各块与正文同一时长、同一条逐字波浪（见 RiseCache::even_out），只在排版放不下正文的动作时收敛幅度：
/// - 标题：与正文完全相同。原先不横移、更慢更糊地笔直浮起，夹在正文中间时像换了一种动画；
/// - 代码：不浮起、不缩放，只从左边短短滑进来，模糊顺着滑动方向拖开（等宽字对齐成列，大幅滑动会乱成一团）；
/// - 表格单元格：不横移，原地浮起（格子窄，横移的字会挤到格线上）
pub(super) fn tuned(base: CharRiseConfig, kind: Kind, loading: bool) -> CharRiseConfig {
    match (kind, loading) {
        (Kind::Body | Kind::Heading, false) | (Kind::Body | Kind::Cell, true) => base,
        (Kind::Heading, true) => CharRiseConfig { rise_em: base.rise_em * 1.5, blur_from: base.blur_from * 1.3, ..base },
        (Kind::Code, false) => CharRiseConfig {
            shift_em: base.shift_em / 3.0,
            rise_em: 0.0,
            scale_from: 1.0,
            blur_from: base.blur_from * 0.7,
            blur_aspect: 0.3,
            ..base
        },
        (Kind::Code, true) => CharRiseConfig { rise_em: 0.0, blur_aspect: 0.5, ..base },
        (Kind::Cell, false) => CharRiseConfig { shift_em: 0.0, rise_em: base.rise_em * CELL_RISE, scale_from: 1.0, ..base },
    }
}

/// 在原有的变色（复制、朗读）之上叠一道中断的波；没有的话只有波
pub(in crate::view) fn with_wave(under: Option<SelectTint>, w: Wave) -> SelectTint {
    match under {
        Some(t) => SelectTint { wave: Some(w), ..t },
        None => SelectTint { amounts: Rc::from([]), color: w.color, removed: None, rise: None, back: None, wave: Some(w) },
    }
}

/// 展开思考过程时字重新入场的样子：与打开对话时的加载同一类（原地由虚到实、轻轻上浮），浮起的距离长一点，
/// 一行行显出来时看得出是在往下展开
pub(in crate::view) fn unfold_rise() -> CharRiseConfig {
    CharRiseConfig { duration: 0.55, rise_em: 0.45, blur_from: 6.0, ..CharRiseConfig::loading() }
}

/// 连着的几段视口外的段，并成的一块空白（见 Md::culled）：各段的高度之和、最宽的那段的宽度、几段
#[derive(Default)]
pub(super) struct Gap {
    pub(super) h: f32,
    pub(super) w: f32,
    pub(super) n: usize,
}

impl Gap {
    pub(super) fn add(&mut self, h: f32, w: f32) {
        self.h += h.max(0.0);
        self.w = self.w.max(w);
        self.n += 1;
    }

    /// 连同段与段之间的间距 gap 一共多高
    pub(super) fn span(&self, gap: f32) -> f32 {
        self.h + gap * self.n.saturating_sub(1) as f32
    }

    /// 攒下的段换成一块空白
    pub(super) fn flush(&mut self, gap: f32, key: u64, ui: &mut Pen) {
        if self.n > 0 {
            let s = block().fixed().h(self.span(gap));
            let s = ui.styled(if self.w > 0.0 { s.w(self.w) } else { s });
            ui.leaf(s, key);
        }
        *self = Self::default();
    }
}

pub(super) fn count_leaves(blocks: &[Block]) -> usize {
    let mut n = 0;
    for_each_leaf_in(blocks, |_| n += 1);
    n
}

/// 见 Md::enter_over：第一个字开始入场的时刻，与入场要拉长多少
pub(super) fn over_in(caches: &[RiseCache], leaves: Range<usize>, frozen: bool, loading: bool) -> Option<(f64, f32)> {
    let t0 = began_in(caches, leaves.clone(), frozen)?;
    let last = leaves.filter_map(|i| caches.get(i)?.span()).map(|s| s.1).max_by(f64::total_cmp);
    Some((t0, last.filter(|_| loading && t0.is_finite()).map_or(0.0, |t1| (t1 - t0).max(0.0) as f32)))
}

/// 叶子区间 leaves 里第一个字开始入场的时刻（块级装饰的起点）。
/// 区间里没有文字的块（分隔线、空列表项）接在前一片叶子最后一个字之后；文档开头的接在后一片叶子之前。
/// 都还不知道（没画过、被 hold 住、字还没到）时为 None：装饰先不画，等文字一起入场
pub(super) fn began_in(caches: &[RiseCache], leaves: Range<usize>, frozen: bool) -> Option<f64> {
    let first = |i: usize| caches.get(i).and_then(RiseCache::span).map(|s| s.0);
    let known = if leaves.is_empty() {
        let prev = leaves.start.checked_sub(1).and_then(|i| caches.get(i)?.span()).map(|s| s.1);
        prev.or_else(|| first(leaves.start))
    } else {
        leaves.clone().filter_map(first).min_by(f64::total_cmp)
    };
    // 定稿后整块都没有字（空代码块、整行空单元格）：直接按落定画，不然它永远等不到起点
    known.or_else(|| {
        let settled = |i: usize| caches.get(i).is_some_and(|c| !c.is_fresh() && !c.waiting());
        (frozen && leaves.clone().all(settled)).then_some(f64::NEG_INFINITY)
    })
}

impl Md<'_> {
    /// 回复的正文。各段思考过程排在原文里它们出现的位置（见 think）。
    /// sizes 为各段的高度记录与排版版本，视口外的段不进排版（见 culled）
    pub(in crate::view) fn doc(&mut self, ui: &mut Pen, doc: &Doc, sizes: &Rc<RefCell<MdSizes>>, key: SizesKey) {
        ui.node(&DOC, 0, |ui| self.culled(ui, &doc.blocks, sizes, key));
        if !self.loading && !self.frozen {
            // 流式输出：各片叶子都排好本帧的新字之后，把待开始的字在整条回复上等距排开，
            // 跨块也是一道连贯的逐字波浪（见 RiseCache::even_out）
            let (caches, time, cfg) = (self.caches.to_vec(), self.time.clone(), self.cfg);
            ui.after_prose(move || RiseCache::even_out(&caches, time.get(), &cfg));
        }
    }

    /// 回复的顶层：与 blocks 排出同样的版面，但视口外的段（顶层块；顶层列表按项，长回复多是一整个大列表）
    /// 换成上次量出的等高空白，叶子序号照样往后数。一条上百片叶子的长回复整个排一遍就要好几毫秒，
    /// 流式输出时还随字数线性变慢，写到后面跟不上刷新；只排视口附近的几段就快了。
    /// 第一次画、宽度变了时还没有高度，全部照常排版并量出各段高度。流式输出途中只有变了的段（通常是最后一段）要重新量
    pub(super) fn culled(&mut self, ui: &mut Pen, blocks: &[Block], sizes: &Rc<RefCell<MdSizes>>, key: SizesKey) {
        let view = {
            let mut s = sizes.borrow_mut();
            if s.key != key {
                let view = s.view;
                *s = MdSizes { key, view, ..MdSizes::default() };
            }
            // 定稿后文字不再变：各段的字节数只需再核对一次，不用每帧把整条回复走一遍
            if !(self.frozen && s.settled) {
                let leaf_bytes = |bs: &[Block]| {
                    let mut n = 0usize;
                    for_each_leaf_in(bs, |l| n += l.text.len() + 1);
                    n
                };
                let mut bytes: Vec<usize> = Vec::with_capacity(blocks.len());
                for b in blocks {
                    if let Block::List { items, .. } = b {
                        bytes.extend(items.iter().map(|it| leaf_bytes(&it.blocks)));
                    } else {
                        bytes.push(leaf_bytes(std::slice::from_ref(b)));
                    }
                }
                let units = bytes.len();
                s.heights.resize(units, f32::NAN);
                s.widths.resize(units, 0.0);
                let same = s.bytes.iter().zip(&bytes).take_while(|(a, b)| a == b).count();
                s.heights[same.min(units)..].fill(f32::NAN);
                s.bytes = bytes;
                s.settled = self.frozen;
            }
            s.view
        };
        let (scroll, cull, streams) = (self.scroll, self.cull, !self.frozen || self.reveal.is_some());
        // 段的上下边（正文坐标）是否落在视口附近；还没量过高度的段总要排版
        let shows = |y: f32, h: f32| match view {
            Some((top, vh, at)) if h.is_finite() => {
                let top = top - (scroll - at);
                // 流式输出途中视口下方的段不裁：它们的字还在排队，后到的字要接在它们后面（RiseText::chain）。
                // 回复写完、字还在排队时（对话框还跟着字走，self.reveal）也不裁：框要靠这些段知道还有字没开始，
                // 少了它们框一下子撑到全长，视口跟到底部，中间的段没人看见就放完了，底下一片空白
                top + y + h >= -cull.0 && (top + y <= vh + cull.1 || streams)
            }
            _ => true,
        };
        // 裁掉、不再排版的段整段复位。仍在排版的段用实际行位置判断是否复位
        let replay = self.replay;
        let caches = self.caches;
        let rewind = |r: Range<usize>| {
            if replay {
                caches.get(r).into_iter().flatten().for_each(RiseCache::rewind);
            }
        };
        let size = |unit: usize| {
            let s = sizes.borrow();
            (s.heights[unit], s.widths[unit])
        };
        let probe = |unit: usize, ui: &mut Pen| {
            let sizes = sizes.clone();
            ui.spot(move |s| {
                let mut m = sizes.borrow_mut();
                if m.key == key {
                    if let Some(h) = m.heights.get_mut(unit) {
                        *h = f32::from(s.rest.height);
                    }
                    if let Some(w) = m.widths.get_mut(unit) {
                        *w = f32::from(s.rest.width);
                    }
                }
                false
            });
        };
        let fg = self.fg;
        // 连着的几段都在视口外：并成一块等高（连同它们之间的间距）的空白。每段一块的话长回复有几百块，排版仍随字数变慢
        let (mut unit, mut y) = (0usize, 0.0f32);
        let mut run = Gap::default();
        for (i, b) in blocks.iter().enumerate() {
            let at = (i as u64) << 1;
            if let Block::List { start, items } = b {
                // 整个列表都在视口外：它就是一段
                let from = unit;
                let mut yy = y;
                let any = items.iter().enumerate().any(|(k, _)| {
                    let h = size(from + k).0;
                    let on = shows(yy, h);
                    yy += h.max(0.0) + ITEM_GAP;
                    on
                });
                let mut inner = Gap::default();
                let mut each = |me: &mut Self, ui: Option<&mut Pen>| {
                    let mut ui = ui;
                    for (k, it) in items.iter().enumerate() {
                        let (h, w) = size(unit);
                        let first = me.next_leaf;
                        match &mut ui {
                            Some(ui) if shows(y, h) => {
                                inner.flush(ITEM_GAP, (k as u64) << 1 | 1, ui);
                                me.item(ui, (k as u64) << 1, it, start.map(|n| n + k as u64), fg, 0, true, |ui| probe(unit, ui));
                            }
                            _ => {
                                me.skip(&it.blocks);
                                rewind(first..me.next_leaf);
                                inner.add(h, w);
                            }
                        }
                        y += h.max(0.0) + ITEM_GAP;
                        unit += 1;
                    }
                    if let Some(ui) = ui {
                        inner.flush(ITEM_GAP, u64::MAX, ui);
                    }
                };
                if any || items.is_empty() {
                    run.flush(BLOCK_GAP, at | 1, ui);
                    ui.node(&LIST, at, |ui| each(self, Some(ui)));
                } else {
                    each(self, None);
                    run.add(inner.span(ITEM_GAP), inner.w);
                }
                y += if items.is_empty() { BLOCK_GAP } else { BLOCK_GAP - ITEM_GAP };
                continue;
            }
            let (h, w) = size(unit);
            let first = self.next_leaf;
            if shows(y, h) {
                run.flush(BLOCK_GAP, at | 1, ui);
                // 高度取整到设备像素：这一段滚出去换成等高的空白时（量出的高度就是排版的），后面的段分毫不动
                ui.node(if self.glide { &UNIT_GLIDE } else { &UNIT }, at, |ui| {
                    probe(unit, ui);
                    self.block(ui, 0, b, fg, 0, i == 0);
                    // 代码块、引用的底板与线条在第一个字出现时就是完整大小：对话框要一次让出整块的位置。
                    // 表格不在其列：它随各行一行行展开，对话框跟着它走（见 TableDeco）
                    let whole = !matches!(b, Block::Para(_) | Block::Heading(..) | Block::Table { .. } | Block::Think { .. });
                    if let Some(r) = self.reveal.clone().filter(|_| whole && began_in(caches, first..self.next_leaf, self.frozen).is_some_and(|t| t < self.now)) {
                        ui.draw(&COVER, 1, move |d, _| r.note(f32::from(d.bounds.right()), f32::from(d.bounds.bottom())));
                    }
                });
            } else {
                self.skip(std::slice::from_ref(b));
                rewind(first..self.next_leaf);
                run.add(h, w);
            }
            y += h.max(0.0) + BLOCK_GAP;
            unit += 1;
        }
        run.flush(BLOCK_GAP, u64::MAX, ui);
        // 正文此刻在视口里的位置，下一次写的时候据此挑出要排版的段。滚动位置记成相对这条消息上缘的（见 Md::scroll）：
        // 写的这一刻 area.pos() 就是 self.scroll 所减的那个滚动位置，相减得这条消息的上缘
        if !self.measuring {
            let (sizes, area, base) = (sizes.clone(), self.area.clone(), self.area.pos() - self.scroll);
            ui.spot(move |s| {
                let (top, h) = area.clip();
                sizes.borrow_mut().view = Some((f32::from(s.at.top()) - top, h, area.pos() - base));
                false
            });
        }
    }

    /// 没有排版的段：叶子序号与字节偏移照样往后数，后面的叶子仍对应各自的动画状态。
    /// 思维链的字节另记一份（思考过程与正文的复制变色各从 0 数起）
    pub(super) fn skip(&mut self, blocks: &[Block]) {
        for b in blocks {
            let (mut n, mut bytes) = (0, 0);
            for_each_leaf_in(std::slice::from_ref(b), |l| {
                n += 1;
                bytes += l.text.len();
            });
            self.next_leaf += n;
            if matches!(b, Block::Think { .. }) {
                self.next_think += 1;
                self.think_bytes += bytes;
            } else {
                self.bytes_before += bytes;
            }
        }
    }

    pub(super) fn blocks(&mut self, ui: &mut Pen, blocks: &[Block], fg: Hsl, depth: usize) {
        for (i, b) in blocks.iter().enumerate() {
            self.block(ui, i as u64, b, fg, depth, i == 0);
        }
    }

    /// 跟着 leaves 的第一个字、再等 delay 秒入场的装饰此刻的进度；还没走完的下一帧再写一遍
    pub(super) fn enter(&self, ui: &mut Pen, leaves: Range<usize>, delay: f32) -> Enter {
        match began_in(self.caches, leaves.clone(), self.frozen) {
            Some(t0) => {
                let en = Enter::at((self.now - t0) as f32 - delay, &self.cfg);
                if !en.done() {
                    ui.again();
                }
                en
            }
            None => {
                self.await_start(ui, leaves);
                Enter::HIDDEN
            }
        }
    }

    /// 还没有起点：有了就重写
    pub(super) fn await_start(&self, ui: &mut Pen, leaves: Range<usize>) {
        let from = leaves.start.saturating_sub(1);
        let to = leaves.end.max(leaves.start + 1).min(self.caches.len());
        let caches = self.caches.get(from..to).map(<[_]>::to_vec).unwrap_or_default();
        let (r, frozen) = (leaves.start - from..leaves.end - from, self.frozen);
        ui.watch(move |_| if began_in(&caches, r.clone(), frozen).is_some() { Watch::Rewrite } else { Watch::Still });
    }

    /// 同 enter，但入场拉长到盖住整段文字：从第一个字开始，到最后一个字落定时才完成。
    /// 加载动画里一行表格的字按位置错开得很开，装饰只按一个字的时长走的话，外框、横线早早画完，字还糊成一片
    pub(super) fn enter_over(&self, ui: &mut Pen, leaves: Range<usize>) -> Enter {
        let Some((t0, stretch)) = over_in(self.caches, leaves.clone(), self.frozen, self.loading) else {
            self.await_start(ui, leaves);
            return Enter::HIDDEN;
        };
        let en = Enter::at((self.now - t0) as f32, &CharRiseConfig { duration: self.cfg.duration + stretch, ..self.cfg });
        if !en.done() {
            ui.again();
        }
        en
    }

    pub(super) fn block(&mut self, ui: &mut Pen, key: u64, b: &Block, fg: Hsl, depth: usize, first: bool) {
        let theme = self.theme;
        let from = self.next_leaf;
        match b {
            Block::Para(l) => self.leaf(ui, key, l, self.body, Weight::NORMAL, fg, Kind::Body),
            Block::Heading(level, l) => {
                let (size, lh, weight) = heading_metrics(*level);
                ui.node(&HEADING[if first { 0 } else { 1 + usize::from(*level <= 2) }], key, |ui| {
                    self.leaf(ui, 0, l, (size, lh), weight, theme.text, Kind::Heading)
                });
            }
            Block::Code { lang, leaf } => ui.node(&CODE_BOX, key, |ui| {
                // 底板从一团灰雾里凝实，四边略向外舒展到位
                let en = self.enter(ui, from..from + 1, 0.0);
                let plate = alpha_linear(fg, fg.a * CODE_FILL);
                if en.done() {
                    let ink = ui.ink(plate);
                    let s = ui.styled(COVER.round(8.0).fill(ink));
                    ui.leaf(s, 0);
                } else if en.visible() {
                    ui.draw(&COVER, 1, move |d, w| {
                        let spread = (CODE_SPREAD.0 * (1.0 - en.e), CODE_SPREAD.1 * (1.0 - en.e));
                        paint_haze(w, inset(d.bounds, spread), plate, 8.0, CODE_SIGMA, en);
                    });
                }
                self.code_head(ui, lang, from);
                self.leaf(ui, 3, leaf, CODE, Weight::NORMAL, theme.text, Kind::Code);
            }),
            // 竖线绝对定位在左侧留白里（理由同列表项，见 item）
            Block::Quote(inner) => ui.node(&QUOTE, key, |ui| {
                // 竖线自上而下长出来，生长时是强调色、带辉光，长成后褪成淡淡的正文颜色
                let en = self.enter(ui, from..from + count_leaves(inner), 0.0);
                let accent = theme.accent;
                if en.done() {
                    let ink = ui.ink(alpha_linear(fg, fg.a * QUOTE_BAR));
                    let s = ui.styled(QUOTE_LINE.round(ROUND).fill(ink));
                    ui.leaf(s, 0);
                } else if en.visible() {
                    ui.draw(&QUOTE_LINE, 1, move |d, w| {
                        let b = Rect::new(d.bounds.at(), Size::new(d.bounds.width, d.bounds.height * en.e));
                        let round = Radii::all(Px(1.5));
                        w.draw_shades(b, round, &en.glow(accent, 0.55, QUOTE_GLOW));
                        w.draw_slab(Slab::new(b).fill(alpha_linear(mix(accent, fg, en.e), (0.5 + (fg.a * QUOTE_BAR - 0.5) * en.e) * en.o)).radii(round));
                    });
                }
                ui.node(&BLOCKS, 2, |ui| self.blocks(ui, inner, mix(fg, theme.muted, 0.45), depth));
            }),
            Block::List { start, items } => ui.node(&LIST, key, |ui| {
                for (k, it) in items.iter().enumerate() {
                    self.item(ui, k as u64, it, start.map(|n| n + k as u64), fg, depth, false, |_| {});
                }
            }),
            Block::Rule => ui.node(&RULE, key, |ui| {
                // 自左向右划出，线头带一点辉光。线条跟随正文颜色（fg），不用边框色
                let en = self.enter(ui, from..from, 0.0);
                let accent = theme.accent;
                if en.done() {
                    let ink = ui.ink(fg);
                    let s = ui.styled(COVER.fill(ink));
                    ui.leaf(s, 0);
                } else if en.visible() {
                    ui.draw(&COVER, 1, move |d, w| {
                        let b = Rect::new(d.bounds.at(), Size::new(d.bounds.width * en.e, d.bounds.height));
                        w.draw_shades(b, Radii::all(Px(0.0)), &en.glow(accent, 0.35, RULE_GLOW));
                        w.draw_slab(Slab::new(b).fill(alpha_linear(fg, fg.a * en.o)));
                    });
                }
            }),
            Block::Table { aligns, rows } => self.table(ui, key, aligns, rows, fg),
            // 思维链只出现在顶层（见 think）
            Block::Think { blocks, open } => match self.thinks.filter(|t| self.next_think < t.cards.len()) {
                Some(t) => self.think(ui, key, t, blocks, *open),
                None => self.skip(std::slice::from_ref(b)),
            },
        }
    }
}
