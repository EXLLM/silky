//! 求解：flex 与块级布局。增量求解与从头求解逐位对照，见 check.rs。
//!
//! 树 = 先序的行加子树长度；跨帧留着的（量过的、摆过的）按槽存。约束没变、没标脏的子树直接沿用上一次的结果
#![allow(clippy::too_many_arguments)]

use crate::*;
use smallvec::SmallVec;

use crate::layout_types::*;
use crate::frame::Row;
use crate::slots::Slots;

/// 行号
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RowIx(pub u32);

/// 随槽复用。写表时仅布局脏的行自底向上重编，视口、动画高度不在计划里。
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) struct Plan {
    kind: Kind,
    measured: bool,
    positioned: bool,
    percent: bool,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Kind {
    #[default]
    General,
    FixedRow,
    EqualRow,
    MixedRow,
    Column,
    Stack,
}

impl Plan {
    pub(crate) fn compile(rows: &[Row], slots: &[u32], plans: &[Self], i: usize) -> Self {
        let r = &rows[i];
        let mut plan = Self { measured: r.text != 0, percent: has_any_percent(&r.style().l), ..Self::default() };
        if r.len == 1 {
            return plan;
        }
        let l = &r.style().l;
        let first = &rows[i + 1];
        let simple = l.display == Display::Flex
            && l.wrap == FlexWrap::NoWrap && l.align_items.unwrap_or(AlignItems::Stretch) == AlignItems::Stretch
            && l.justify.unwrap_or(JustifyContent::Start) == JustifyContent::Start;
        let row = simple && l.direction == FlexDirection::Row;
        let mut uniform = row;
        let mut column = simple && l.direction == FlexDirection::Column && l.gap.height >= 0.0 && l.gap.height.is_finite();
        let mut last_style = None;
        let mut stack = column && i == 0 && l.size.height == AUTO
            && *l == (Layout { display: Display::Flex, direction: FlexDirection::Column, size: l.size, gap: l.gap, ..Layout::BASE });
        let mut j = i + 1;
        while j < i + r.len as usize {
            let child = &rows[j];
            let cs = &child.style().l;
            let cplan = &plans[slots[j] as usize];
            plan.measured |= cplan.measured;
            plan.percent |= cplan.percent;
            plan.positioned |= cs.position == Position::Absolute || cs.inset != Layout::BASE.inset;
            uniform &= child.len == 1 && child.style == first.style;
            if column && last_style != Some(child.style) {
                let block = cs.size.width == AUTO && *cs == (Layout { size: cs.size, ..Layout::BASE });
                stack &= block;
                column = block || (cs.size.width == AUTO && *cs == (Layout {
                    size: cs.size, display: cs.display, direction: cs.direction, ..Layout::BASE
                }));
                last_style = Some(child.style);
            }
            j += child.len as usize;
        }
        if column {
            plan.kind = if stack && !plan.measured { Kind::Stack } else { Kind::Column };
        } else if row {
            if uniform && !plan.measured {
                plan.kind = Self::row_kind(&first.style().l);
            } else if rows[i + 1..i + r.len as usize].iter().all(|child| {
                child.len == 1 && Self::row_kind(&child.style().l) != Kind::General
            }) {
                plan.kind = Kind::MixedRow;
            }
        }
        plan
    }

    fn row_kind(child: &Layout) -> Kind {
        if let Extent::Px(Px(w)) = child.size.width {
            if w.is_finite() && w >= 0.0 && child.size.height == AUTO
                && *child == (Layout { size: child.size, shrink: 0.0, ..Layout::BASE }) {
                return Kind::FixedRow;
            }
        }
        let flexible = match child.basis {
            Extent::Px(Px(b)) => b.is_finite() && b >= 0.0,
            Extent::Ratio(f) => f == 0.0,
            Extent::Auto => false,
        };
        if flexible && *child == (Layout {
            basis: child.basis, grow: 1.0, min_size: Size::new(ZERO, AUTO), ..Layout::BASE
        }) {
            Kind::EqualRow
        } else {
            Kind::General
        }
    }

    pub(crate) fn stack(self) -> bool {
        self.kind == Kind::Stack
    }
}

/// 排版要用的那部分样式
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Layout {
    pub display: Display,
    pub position: Position,
    pub inset: Insets<Extent>,
    pub size: Size<Extent>,
    pub min_size: Size<Extent>,
    pub max_size: Size<Extent>,
    pub aspect_ratio: Option<f32>,
    pub margin: Insets<Extent>,
    pub padding: Insets<f32>,
    pub border: Insets<f32>,
    pub gap: Size<f32>,
    pub direction: FlexDirection,
    pub wrap: FlexWrap,
    pub align_items: Option<AlignItems>,
    pub justify: Option<JustifyContent>,
    pub grow: f32,
    pub shrink: f32,
    /// 高度向上取整到设备像素
    pub whole_height: bool,
    pub basis: Extent,
    pub overflow: Point<Overflow>,
}

const ZERO: Extent = Extent::Px(Px(0.0));
const AUTO: Extent = Extent::Auto;

impl Layout {
    pub const BASE: Layout = Layout {
        display: Display::Block,
        position: Position::Relative,
        inset: Insets { top: AUTO, right: AUTO, bottom: AUTO, left: AUTO },
        size: Size { width: AUTO, height: AUTO },
        min_size: Size { width: AUTO, height: AUTO },
        max_size: Size { width: AUTO, height: AUTO },
        aspect_ratio: None,
        margin: Insets { top: ZERO, right: ZERO, bottom: ZERO, left: ZERO },
        padding: Insets { top: 0.0, right: 0.0, bottom: 0.0, left: 0.0 },
        border: Insets { top: 0.0, right: 0.0, bottom: 0.0, left: 0.0 },
        gap: Size { width: 0.0, height: 0.0 },
        direction: FlexDirection::Row,
        wrap: FlexWrap::NoWrap,
        align_items: None,
        justify: None,
        grow: 0.0,
        shrink: 1.0,
        whole_height: false,
        basis: AUTO,
        overflow: Point { x: Overflow::Visible, y: Overflow::Visible },
    };
}

/// 一个节点的尺寸只取决于这些。可用空间能不进键就不进（反复量同一个节点时才命中得了）：
/// - 某个方向的尺寸已定时，那个方向的可用空间用不上；
/// - 可用高度不影响任何结果（测量函数都只看宽度，竖排只有换行时才看可用高度，见 column_wrap）；
/// - 父节点内容区只用来解析百分比，只有写了百分比最小 / 最大尺寸的节点才进键
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct CacheKey {
    pub(crate) known: [Option<u32>; 2],
    pub(crate) avail: [AvailKey; 2],
    pub(crate) parent: [Option<u32>; 2],
    pub(crate) basis_of: Option<bool>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum AvailKey {
    Definite(u32),
    Min,
    Max,
}

pub(crate) fn avail_key(a: Room) -> AvailKey {
    match a {
        Room::Exact(p) => AvailKey::Definite(p.0.to_bits()),
        Room::Min => AvailKey::Min,
        Room::Max => AvailKey::Max,
    }
}

/// 上一次摆放子孙（perform）时的输入，按位比
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Performed {
    pub(crate) known: [Option<u32>; 2],
    pub(crate) avail: [AvailKey; 2],
    pub(crate) parent: [Option<u32>; 2],
}

impl Performed {
    pub(crate) fn of(i: &Inputs) -> Self {
        let bits = |s: Size<Option<f32>>| [s.width.map(f32::to_bits), s.height.map(f32::to_bits)];
        Self { known: bits(i.known), avail: [avail_key(i.avail.width), avail_key(i.avail.height)], parent: bits(i.parent) }
    }
}

pub(crate) fn has_percent(s: &Layout) -> bool {
    let frac = |l: Extent| matches!(l, Extent::Ratio(_));
    frac(s.min_size.width) || frac(s.min_size.height) || frac(s.max_size.width) || frac(s.max_size.height)
}

fn has_any_percent(s: &Layout) -> bool {
    let frac = |l: Extent| matches!(l, Extent::Ratio(_));
    has_percent(s)
        || frac(s.size.width)
        || frac(s.size.height)
        || frac(s.basis)
        || frac(s.margin.left)
        || frac(s.margin.right)
        || frac(s.margin.top)
        || frac(s.margin.bottom)
}

/// 子节点布局时的输入
#[derive(Clone, Copy)]
pub(crate) struct Inputs {
    /// 父节点定下的 border-box 尺寸
    pub(crate) known: Size<Option<f32>>,
    /// 父节点内容区（解析百分比用）
    pub(crate) parent: Size<Option<f32>>,
    pub(crate) avail: Size<Room>,
    /// true：摆好所有子孙；false：只求尺寸
    pub(crate) perform: bool,
    /// 在量 flex 基准尺寸（Some(true) 主轴横向，Some(false) 竖向）：这个方向上不夹到自己的最小 / 最大尺寸（CSS 9.2 第 3 步），
    /// 由父节点算假设尺寸时再夹。否则写了 min_w 的项基准就是 min_w，和不写的兄弟一起放大时多分到空间
    pub(crate) basis_of: Option<bool>,
}

#[inline]
pub(crate) fn res(l: Extent, base: Option<f32>) -> Option<f32> {
    match l {
        Extent::Auto => None,
        Extent::Px(p) => Some(p.0),
        Extent::Ratio(f) => base.map(|b| b * f),
    }
}

#[inline]
pub(crate) fn clamp_opt(v: f32, min: Option<f32>, max: Option<f32>) -> f32 {
    let v = match max {
        Some(m) => v.min(m),
        None => v,
    };
    match min {
        Some(m) => v.max(m),
        None => v,
    }
}

pub(crate) fn avail_sub(a: Room, d: f32) -> Room {
    match a {
        Room::Exact(p) => Room::Exact(Px((p.0 - d).max(0.0))),
        o => o,
    }
}

/// 主轴 / 交叉轴的取值
#[derive(Clone, Copy)]
pub(crate) struct Axes {
    pub(crate) row: bool,
}

impl Axes {
    #[inline]
    pub(crate) fn main<T: Copy>(&self, s: Size<T>) -> T {
        if self.row {
            s.width
        } else {
            s.height
        }
    }
    #[inline]
    pub(crate) fn cross<T: Copy>(&self, s: Size<T>) -> T {
        if self.row {
            s.height
        } else {
            s.width
        }
    }
    #[inline]
    pub(crate) fn size<T>(&self, main: T, cross: T) -> Size<T> {
        if self.row {
            Size::new(main, cross)
        } else {
            Size::new(cross, main)
        }
    }
    /// 主轴起点、终点两条边
    #[inline]
    pub(crate) fn main_edges(&self, e: Insets<f32>) -> (f32, f32) {
        if self.row {
            (e.left, e.right)
        } else {
            (e.top, e.bottom)
        }
    }
    #[inline]
    pub(crate) fn cross_edges(&self, e: Insets<f32>) -> (f32, f32) {
        if self.row {
            (e.top, e.bottom)
        } else {
            (e.left, e.right)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum FlexState {
    Active,
    Frozen,
    HitMin,
    HitMax,
}

pub(crate) struct Item {
    pub(crate) id: RowIx,
    pub(crate) margin: Insets<f32>,
    /// margin 里哪几边是 auto
    pub(crate) auto_margin: Insets<bool>,
    pub(crate) basis: f32,
    /// 主轴方向的内边距 + 边框：border-box 不小于它，收缩按扣掉它的内容区基准尺寸分摊
    pub(crate) inset_main: f32,
    /// 交叉轴方向的内边距 + 边框
    pub(crate) inset_cross: f32,
    pub(crate) hypo: f32,
    pub(crate) min_main: Option<f32>,
    pub(crate) max_main: Option<f32>,
    /// 自动最小尺寸是否还没求（只在需要收缩时求）
    pub(crate) min_auto: bool,
    pub(crate) target: f32,
    state: FlexState,
    pub(crate) cross: f32,
    pub(crate) min_cross: Option<f32>,
    pub(crate) max_cross: Option<f32>,
    pub(crate) stretch: bool,
    /// 第 1 步量内容时用的就是拉伸后的交叉轴尺寸
    pub(crate) cross_measured: bool,
    /// 第 1 步量内容时带上的交叉轴尺寸（写了的，或拉伸后的）
    pub(crate) cross_hint: Option<f32>,
    pub(crate) align: AlignItems,
    pub(crate) grow: f32,
    pub(crate) shrink: f32,
    measured: Option<Size<f32>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Container {
    pub(crate) st: FlexStyle,
    pub(crate) content_known: Size<Option<f32>>,
    pub(crate) content_avail: Size<Room>,
    /// 自己的最小 / 最大尺寸（内容区）
    pub(crate) content_min: Size<Option<f32>>,
    pub(crate) content_max: Size<Option<f32>>,
    /// 内容区相对 border box 的位置
    pub(crate) origin: Point<f32>,
    pub(crate) perform: bool,
}

/// 容器自身样式里 flex 要用的部分（放在栈上传来传去的，不带整份样式）
#[derive(Clone, Copy)]
pub(crate) struct FlexStyle {
    pub(crate) direction: FlexDirection,
    pub(crate) wrap: FlexWrap,
    pub(crate) gap: Size<f32>,
    pub(crate) align_items: Option<AlignItems>,
    pub(crate) justify: Option<JustifyContent>,
}

/// justify-content：返回（起点偏移，各项之间额外的间隔）
pub(crate) fn distribute(j: JustifyContent, free: f32, n: usize) -> (f32, f32) {
    if n == 0 {
        return (0.0, 0.0);
    }
    match j {
        JustifyContent::Start => (0.0, 0.0),
        JustifyContent::End => (free, 0.0),
        JustifyContent::Center => (free / 2.0, 0.0),
        JustifyContent::SpaceBetween => {
            if n > 1 && free > 0.0 {
                (0.0, free / (n - 1) as f32)
            } else {
                (0.0, 0.0)
            }
        }
    }
}

/// 求解器：rows 是这一帧的行，RowIx 就是行号
pub(crate) struct Solver<'a> {
    pub rows: &'a [Row],
    pub slot: &'a [u32],
    pub s: &'a mut Slots,
    pub measure: &'a mut dyn FnMut(u32, Size<Option<f32>>, Size<Room>) -> Size<f32>,
    /// 怎么把整块（whole）的高度凑成整设备像素（见 Engine::pass）
    pub snap: Snap,
    pub column_wrap: bool,
    pub item_pool: &'a mut Vec<Vec<Item>>,
    pub computed: &'a mut u64,
    pub original: Option<OriginalRects<'a>>,
}

/// 只在第二遍排版时记录位置和高度。一个槽可能写多次，只留第一次写之前的值。
pub(crate) struct OriginalRects<'a> {
    pub recorded: &'a mut [bool],
    pub entries: &'a mut Vec<(u32, [f32; 3])>,
}

fn is_row(d: FlexDirection) -> bool {
    matches!(d, FlexDirection::Row | FlexDirection::RowReverse)
}

/// 一行的直接子行
#[derive(Clone, Copy)]
pub(crate) struct Kids<'a> {
    rows: &'a [Row],
    at: u32,
    end: u32,
}

impl Iterator for Kids<'_> {
    type Item = RowIx;
    #[inline]
    fn next(&mut self) -> Option<RowIx> {
        (self.at < self.end).then(|| {
            let i = self.at;
            self.at += self.rows[i as usize].len;
            RowIx(i)
        })
    }
}

impl<'a> Solver<'a> {
    #[inline]
    fn at(&self, id: RowIx) -> usize {
        self.slot[id.0 as usize] as usize
    }
    #[inline]
    fn style(&self, id: RowIx) -> &'a Layout {
        &self.rows[id.0 as usize].style().l
    }
    #[inline]
    fn children(&self, id: RowIx) -> Kids<'a> {
        Kids { rows: self.rows, at: id.0 + 1, end: id.0 + self.rows[id.0 as usize].len }
    }

    /// 高度正在平滑伸缩的（见 Slots::height）此刻定下的高度：(就是这么高, 至少这么高)
    #[inline]
    fn held(&self, id: RowIx) -> (Option<f32>, Option<f32>) {
        let h = self.s.height[self.at(id)];
        match h.is_nan() {
            true => (None, None),
            false if self.rows[id.0 as usize].style().moves.down_only => (None, Some(h)),
            false => (Some(h), None),
        }
    }
    /// 写的尺寸
    #[inline]
    fn sizes(&self, id: RowIx) -> Size<Extent> {
        let s = self.style(id).size;
        self.held(id).0.map_or(s, |h| Size::new(s.width, Px(h).into()))
    }
    #[inline]
    fn mins(&self, id: RowIx) -> Size<Extent> {
        let s = self.style(id).min_size;
        self.held(id).1.map_or(s, |h| Size::new(s.width, Px(h).into()))
    }
    /// 定下的高度比内容矮时不被内容撑开
    #[inline]
    fn overflow(&self, id: RowIx) -> Point<Overflow> {
        let o = self.style(id).overflow;
        if self.held(id).0.is_none() || o.y != Overflow::Visible { o } else { Point::new(o.x, Overflow::Hidden) }
    }

    pub(crate) fn root(&mut self, id: RowIx, avail: Size<Room>) -> Size<f32> {
        let st = self.style(id);
        let parent = Size::new(avail.width.exact().map(|p| p.0), avail.height.exact().map(|p| p.0));
        let sz = self.sizes(id);
        let mut known = Size::new(res(sz.width, parent.width), res(sz.height, parent.height));
        known.width = known.width.or(parent.width.filter(|_| st.size.width == Extent::Auto && st.display == Display::Block));
        let s = self.compute(id, Inputs { known, parent, avail, perform: true, basis_of: None });
        self.set_rel(id, Point::new(0.0, 0.0), s);
        s
    }

    fn set_rel(&mut self, id: RowIx, origin: Point<f32>, s: Size<f32>) {
        let at = self.at(id);
        self.record_original(at);
        // Flex 叶子直接写尺寸，切回块布局时也可能命中更早的 perform 缓存。
        // 无论走哪条路径，尺寸变化都要让 settle 更新，即使原点没动。
        if self.s.rel[at].size() != s {
            self.s.touched[at] = true;
        }
        self.s.rel[at] = Rect::new(origin, s);
    }

    #[inline]
    fn record_original(&mut self, at: usize) {
        if let Some(log) = &mut self.original {
            if !log.recorded[at] {
                log.recorded[at] = true;
                let r = self.s.rel[at];
                log.entries.push((at as u32, [r.x, r.y, r.height]));
            }
        }
    }

    fn compute(&mut self, id: RowIx, inp: Inputs) -> Size<f32> {
        let at = self.at(id);
        if inp.perform {
            if let Some((_, s)) = self.s.perf[at].as_ref().filter(|(was, _)| Performed::of(was) == Performed::of(&inp) && was.basis_of == inp.basis_of) {
                return *s;
            }
        }
        let style = self.style(id);
        let parent = if has_percent(style) { [inp.parent.width.map(f32::to_bits), inp.parent.height.map(f32::to_bits)] } else { [None; 2] };
        let key = CacheKey {
            known: [inp.known.width.map(f32::to_bits), inp.known.height.map(f32::to_bits)],
            avail: [
                if inp.known.width.is_some() { AvailKey::Max } else { avail_key(inp.avail.width) },
                if inp.known.height.is_some() || !self.column_wrap { AvailKey::Max } else { avail_key(inp.avail.height) },
            ],
            parent,
            basis_of: inp.basis_of.filter(|&row| {
                let min = self.mins(id);
                let (lo, hi) = if row { (min.width, style.max_size.width) } else { (min.height, style.max_size.height) };
                lo != Extent::Auto || hi != Extent::Auto
            }),
        };
        if !inp.perform && let Some((_, s)) = self.s.cache[at].iter().find(|(k, _)| *k == key) {
            return *s;
        }
        *self.computed += 1;
        let s = self.compute_uncached(id, inp);
        if inp.perform {
            self.s.perf[at] = Some((inp, s));
            self.s.touched[at] = true;
        }
        let cache = &mut self.s.cache[at];
        if let Some(e) = cache.iter_mut().find(|(k, _)| *k == key) {
            e.1 = s;
        } else {
            if cache.len() == cache.inline_size() {
                cache.remove(0);
            }
            cache.push((key, s));
        }
        s
    }

    fn compute_uncached(&mut self, id: RowIx, inp: Inputs) -> Size<f32> {
        let display = self.style(id).display;
        let st = self.style(id);
        let st_whole = st.whole_height;
        let flex_style = FlexStyle { direction: st.direction, wrap: st.wrap, gap: st.gap, align_items: st.align_items, justify: st.justify };
        let padding = st.padding;
        let border = st.border;
        let inset_w = padding.left + padding.right + border.left + border.right;
        let inset_h = padding.top + padding.bottom + border.top + border.bottom;

        let mins = self.mins(id);
        let mut min = Size::new(res(mins.width, inp.parent.width), res(mins.height, inp.parent.height));
        let mut max = Size::new(res(st.max_size.width, inp.parent.width), res(st.max_size.height, inp.parent.height));
        match inp.basis_of {
            Some(true) => (min.width, max.width) = (None, None),
            Some(false) => (min.height, max.height) = (None, None),
            None => {}
        }
        let mut known = inp.known;
        known.width = known.width.map(|w| clamp_opt(w, min.width, max.width).max(inset_w));
        known.height = known.height.map(|h| clamp_opt(h, min.height, max.height).max(inset_h));
        if let Some(r) = st.aspect_ratio.filter(|r| *r > 0.0) {
            match (known.width, known.height) {
                (Some(w), None) => known.height = Some(w / r),
                (None, Some(h)) => known.width = Some(h * r),
                _ => {}
            }
        }

        let content_known = Size::new(known.width.map(|w| (w - inset_w).max(0.0)), known.height.map(|h| (h - inset_h).max(0.0)));
        // 尺寸没定时内容在可用空间里排，而可用空间不能超过这个节点自己的最大尺寸：
        // 否则文字按更宽的可用宽度折行、量出的高度偏矮，节点的宽度却又被夹回最大宽度，下面的内容压到它身上
        let capped = |a: Room, max: Option<f32>, inset: f32| match (a, max) {
            (Room::Exact(p), Some(m)) => Room::Exact(Px(p.0.min((m - inset).max(0.0)))),
            (_, Some(m)) => Room::Exact(Px((m - inset).max(0.0))),
            (a, None) => a,
        };
        let content_avail = Size::new(
            match known.width {
                Some(w) => Room::Exact(Px((w - inset_w).max(0.0))),
                None => capped(avail_sub(inp.avail.width, inset_w), max.width, inset_w),
            },
            match known.height {
                Some(h) => Room::Exact(Px((h - inset_h).max(0.0))),
                None => capped(avail_sub(inp.avail.height, inset_h), max.height, inset_h),
            },
        );

        // 自己的最小 / 最大尺寸（内容区）：尺寸没定时 flex 先夹到这里再分配空间、对齐（CSS 9.2 第 4 步、9.4 第 8、15 步）
        let content_min = Size::new(min.width.map(|m| (m - inset_w).max(0.0)), min.height.map(|m| (m - inset_h).max(0.0)));
        let content_max = Size::new(max.width.map(|m| (m - inset_w).max(0.0)), max.height.map(|m| (m - inset_h).max(0.0)));

        let has_measure = self.rows[id.0 as usize].text != 0;
        let content = if has_measure {
            if let (Some(w), Some(h)) = (content_known.width, content_known.height) {
                Size::new(w, h)
            } else {
                let r = (self.measure)(id.0, content_known, content_avail);
                Size::new(content_known.width.unwrap_or(r.width), content_known.height.unwrap_or(r.height))
            }
        } else {
            let origin = Point::new(border.left + padding.left, border.top + padding.top);
            let ctx = Container { st: flex_style, content_known, content_avail, content_min, content_max, origin, perform: inp.perform };
            match display {
                Display::Flex => self.flex(id, ctx),
                _ => self.block(id, ctx),
            }
        };

        let mut w = known.width.unwrap_or(content.width + inset_w);
        let mut h = known.height.unwrap_or(content.height + inset_h);
        if known.width.is_none() {
            w = clamp_opt(w, min.width, max.width).max(inset_w);
        }
        if known.height.is_none() {
            h = clamp_opt(h, min.height, max.height).max(inset_h);
            if st_whole {
                h = self.snap.ceil_len(h);
            }
        }
        let s = Size::new(w, h);
        if inp.perform && !has_measure && self.s.plan[self.at(id)].positioned {
            self.place_positioned(id, s, padding, border, display == Display::Flex, flex_style);
        }
        s
    }

    /// 块级布局：子元素自上而下排列，宽度没写时撑满内容区
    fn block(&mut self, id: RowIx, c: Container) -> Size<f32> {
        let children = self.children(id);
        let cw = c.content_known.width;
        let parent = Size::new(c.content_known.width, c.content_known.height);
        let mut y = 0.0f32;
        let mut max_w = 0.0f32;
        for ch in children {
            let cs = self.style(ch);
            if cs.position == Position::Absolute {
                continue;
            }
            let m = cs.margin.map(|l| res(*l, cw).unwrap_or(0.0));
            // 宽度 auto：内容区宽度已经定了就撑满它；还在量内容尺寸（作为 flex 项、绝对定位）时按内容收缩
            let sz = self.sizes(ch);
            let width = res(sz.width, parent.width).or_else(|| c.content_known.width.map(|w| (w - m.left - m.right).max(0.0)));
            let height = res(sz.height, parent.height);
            let avail = Size::new(
                match width {
                    Some(w) => Room::Exact(Px(w)),
                    None => avail_sub(c.content_avail.width, m.left + m.right),
                },
                Room::Max,
            );
            let s = self.compute(ch, Inputs { known: Size::new(width, height), parent, avail, perform: c.perform, basis_of: None });
            y += m.top;
            if c.perform {
                self.set_rel(ch, Point::new(c.origin.x + m.left, c.origin.y + y), s);
            }
            y += s.height + m.bottom;
            max_w = max_w.max(s.width + m.left + m.right);
        }
        Size::new(c.content_known.width.unwrap_or(max_w), c.content_known.height.unwrap_or(y))
    }

    /// 已验证整行是同布局的空叶子。保留通用路径的浮点累加顺序和冻结阈值。
    fn uniform_row(&mut self, id: RowIx, c: Container, plan: Kind, width: f32, height: f32) -> Option<Size<f32>> {
        let start = id.0 as usize + 1;
        let end = id.0 as usize + self.rows[start - 1].len as usize;
        // 动画可单独改变任一项的高度，不重编计划。
        if self.slot[start..end].iter().any(|&at| !self.s.height[at as usize].is_nan()) {
            return None;
        }
        if c.perform {
            let l = &self.rows[start].style().l;
            let n = end - start;
            let gap = c.st.gap.width;
            let w = if plan == Kind::FixedRow {
                res(l.size.width, None)?
            } else {
                let basis = res(l.basis, Some(width))?;
                let sum: f32 = (0..n).map(|_| basis).sum();
                let free = width - (sum + gap * (n - 1) as f32);
                if free.abs() < 0.01 || basis == 0.0 && free < 0.0 {
                    basis
                } else if free > 0.0 {
                    basis + free / n as f32
                } else {
                    (basis + free * (basis / sum)).max(0.0)
                }
            };
            let mut x = 0.0;
            for j in start..end {
                if j != start {
                    x += gap;
                }
                self.set_rel(RowIx(j as u32), Point::new(c.origin.x + x, c.origin.y), Size::new(w, height));
                x += w;
            }
        }
        Some(Size::new(width, height))
    }

    /// 固定项和等权伸缩项混排。先按原序求总基准，再直接摆放。
    /// 所有可伸缩项的下限都是 0，收缩时按基准成比例分摊。
    fn mixed_row(&mut self, id: RowIx, c: Container, width: f32, height: f32) -> Option<Size<f32>> {
        let children = self.children(id);
        let measured = self.s.plan[self.at(id)].measured;
        if !c.perform && !measured {
            return Some(Size::new(width, height));
        }
        let mut sum = 0.0;
        let mut scaled = 0.0;
        let mut flex = 0.0;
        let mut n = 0usize;
        for ch in children {
            if !self.s.height[self.at(ch)].is_nan() {
                return None;
            }
            let l = self.style(ch);
            let basis = if l.grow == 0.0 {
                res(l.size.width, None)?
            } else {
                let b = res(l.basis, Some(width))?;
                scaled += b;
                flex += 1.0;
                b
            };
            sum += basis;
            n += 1;
        }
        let gap = c.st.gap.width;
        let free = width - (sum + gap * (n - 1) as f32);
        if !free.is_finite() || (flex > 1.0 && free < -scaled) {
            return None;
        }
        let mut x = 0.0;
        for (k, ch) in children.enumerate() {
            let l = self.style(ch);
            let w = if l.grow == 0.0 {
                res(l.size.width, None)?
            } else {
                let b = res(l.basis, Some(width))?;
                if free.abs() < 0.01 {
                    b
                } else if free > 0.0 {
                    b + free / flex
                } else if scaled > 0.0 {
                    (b + free * (b / scaled)).max(0.0)
                } else {
                    b
                }
            };
            if measured && self.rows[ch.0 as usize].text != 0 {
                self.compute(ch, Inputs {
                    known: Size::new(Some(w), None), parent: c.content_known,
                    avail: Size::new(Room::Exact(Px(w)), Room::Exact(Px(height))), perform: false, basis_of: None,
                });
            }
            if c.perform {
                if k != 0 {
                    x += gap;
                }
                self.place_sized(ch, c.content_known, Point::new(c.origin.x + x, c.origin.y), Size::new(w, height));
                x += w;
            }
        }
        Some(Size::new(width, height))
    }

    /// 已知宽度、自然高度，子项无外边距且沿交叉轴拉伸。主轴没有剩余空间要分。
    fn natural_column(&mut self, id: RowIx, c: Container, width: f32) -> Size<f32> {
        let gap = c.st.gap.height;
        let mut y = 0.0;
        let mut sum = 0.0;
        let mut n = 0usize;
        for ch in self.children(id) {
            let (held, min) = self.held(ch);
            let height = held.or_else(|| res(self.style(ch).size.height, None));
            let h = if let Some(h) = height {
                let h = h.max(min.unwrap_or(0.0)).max(0.0);
                if self.s.plan[self.at(ch)].measured {
                    self.compute(ch, Inputs {
                        known: Size::new(None, Some(h)), parent: c.content_known,
                        avail: Size::new(Room::Exact(Px(width)), Room::Exact(Px(h))), perform: false, basis_of: None,
                    });
                }
                h
            } else {
                let s = self.compute(ch, Inputs {
                    known: Size::new(Some(width), None), parent: c.content_known,
                    avail: Size::new(Room::Exact(Px(width)), c.content_avail.height), perform: false, basis_of: Some(false),
                });
                s.height.max(min.unwrap_or(0.0)).max(0.0)
            };
            if c.perform {
                if n != 0 {
                    y += gap;
                }
                self.place_sized(ch, c.content_known, Point::new(c.origin.x, c.origin.y + y), Size::new(width, h));
                y += h;
            }
            sum += h;
            n += 1;
        }
        Size::new(width, sum + gap * n.saturating_sub(1) as f32)
    }

    /// 两轴已按 min/max 和内边距夹紧，叶子没有后代要排。
    #[inline]
    fn place_sized(&mut self, id: RowIx, parent: Size<Option<f32>>, origin: Point<f32>, size: Size<f32>) {
        let got = if self.rows[id.0 as usize].len == 1 {
            size
        } else {
            self.compute(id, Inputs {
                known: Size::new(Some(size.width), Some(size.height)), parent,
                avail: size.map(|v| Room::Exact(Px(v))), perform: true, basis_of: None,
            })
        };
        self.set_rel(id, origin, got);
    }

    fn flex(&mut self, id: RowIx, c: Container) -> Size<f32> {
        let plan = self.s.plan[self.at(id)].kind;
        if let Some(width) = c.content_known.width {
            match (plan, c.content_known.height) {
                (Kind::Column | Kind::Stack, None) if c.content_min.height.is_none() && c.content_max.height.is_none() => {
                    return self.natural_column(id, c, width);
                }
                (Kind::FixedRow | Kind::EqualRow, Some(height)) => {
                    if let Some(size) = self.uniform_row(id, c, plan, width, height) {
                        return size;
                    }
                }
                (Kind::MixedRow, Some(height)) => {
                    if let Some(size) = self.mixed_row(id, c, width, height) {
                        return size;
                    }
                }
                _ => {}
            }
        }
        let st = c.st;
        let ax = Axes { row: is_row(st.direction) };
        let children = self.children(id);
        let parent = Size::new(c.content_known.width, c.content_known.height);
        let cw = c.content_known.width;
        let inner_main = ax.main(c.content_known);
        let inner_cross = ax.cross(c.content_known);
        let avail_main = ax.main(c.content_avail);
        let avail_cross = ax.cross(c.content_avail);
        let gap_main = ax.main(st.gap);
        let gap_cross = ax.cross(st.gap);
        let align_default = st.align_items.unwrap_or(AlignItems::Stretch);

        // 1. 各项的基准尺寸
        let mut items = self.item_pool.pop().unwrap_or_default();
        items.clear();
        self.collect_items(&mut items, children, st, ax, parent, cw, inner_main, inner_cross, avail_main, avail_cross, align_default);

        // 单行且交叉轴已定：无需分行、统计行高或再次拉伸。
        if let (FlexWrap::NoWrap, Some(cross)) = (st.wrap, inner_cross) {
            let line = 0..items.len();
            let lines = std::slice::from_ref(&line);
            let main = Self::container_main_size(&items, lines, c, st, ax, inner_main, avail_main, gap_main).unwrap_or(0.0);
            self.resolve_flexible(&mut items, main, gap_main, ax, parent);
            self.size_items_cross(&mut items, true, ax, parent, inner_cross, avail_cross);
            if c.perform {
                self.place_items(&items, lines, c, st, ax, parent, main, gap_main, gap_cross, &[cross]);
            }
            self.item_pool.push(items);
            return ax.size(main, cross);
        }

        // 2. 分行
        let lines = Self::split_lines(&items, st, inner_main, avail_main, gap_main, ax);

        // 3. 每行分配主轴空间
        let container_main = Self::container_main_size(&items, &lines, c, st, ax, inner_main, avail_main, gap_main);
        let main_size = container_main.unwrap_or(0.0);
        for r in &lines {
            self.resolve_flexible(&mut items[r.clone()], main_size, gap_main, ax, parent);
        }

        // 4. 交叉轴尺寸
        let single = st.wrap == FlexWrap::NoWrap;
        self.size_items_cross(&mut items, single, ax, parent, inner_cross, avail_cross);
        let (line_cross, cross_size) = Self::line_cross_sizes(&items, &lines, c, ax, single, inner_cross, gap_cross);
        Self::stretch_items(&mut items, &lines, &line_cross, ax);

        // 5. 摆放
        if c.perform {
            self.place_items(&items, &lines, c, st, ax, parent, main_size, gap_main, gap_cross, &line_cross);
        }
        self.item_pool.push(items);
        ax.size(main_size, cross_size)
    }

    /// 1. 每个子项的基准尺寸、夹取范围与对齐方式，供后面的分行、收缩与拉伸用
    fn collect_items(&mut self, items: &mut Vec<Item>, children: Kids<'a>, st: FlexStyle, ax: Axes, parent: Size<Option<f32>>, cw: Option<f32>, inner_main: Option<f32>, inner_cross: Option<f32>, avail_main: Room, avail_cross: Room, align_default: AlignItems) {
        for ch in children {
            let cs = self.style(ch);
            if cs.position == Position::Absolute {
                continue;
            }
            let overflow = self.overflow(ch);
            let (overflow_main, grow, shrink) = (if ax.row { overflow.x } else { overflow.y }, cs.grow, cs.shrink);
            let sz = self.sizes(ch);
            let margin = cs.margin.map(|l| res(*l, cw).unwrap_or(0.0));
            let auto_margin = cs.margin.map(|l| *l == Extent::Auto);
            let (m0, m1) = ax.main_edges(margin);
            let (c0, c1) = ax.cross_edges(margin);
            let size_main = res(ax.main(sz), ax.main(parent));
            let size_cross = res(ax.cross(sz), ax.cross(parent));
            let mins = self.mins(ch);
            let min_main = res(ax.main(mins), ax.main(parent));
            let max_main = res(ax.main(cs.max_size), ax.main(parent));
            let min_cross = res(ax.cross(mins), ax.cross(parent));
            let max_cross = res(ax.cross(cs.max_size), ax.cross(parent));
            let am = auto_margin.map(|v| if *v { 1.0 } else { 0.0 });
            let stretch = align_default == AlignItems::Stretch && size_cross.is_none() && ax.cross_edges(am) == (0.0, 0.0);
            // 交叉轴尺寸能提前知道时（拉伸、单行、容器交叉尺寸已知），量内容时带上它：文字按这个宽度折行
            let cross_hint = size_cross.or_else(|| {
                (stretch && st.wrap == FlexWrap::NoWrap).then_some(inner_cross).flatten().map(|v| (v - c0 - c1).max(0.0))
            });
            let basis_len = match cs.basis {
                Extent::Ratio(f) => inner_main.map(|m| m * f),
                l => res(l, inner_main),
            };
            // 竖排里不拉伸、高度按内容的项：先按内容定宽（不超过可用宽度），再按这个宽度量高度（CSS 先定行内尺寸再排块向）。
            // 否则宽度没定时，里面按百分比撑满的子项（表格的各行）按各列的基准挤着排、折出更多行，量出的高度比最后摆放时高。
            // 文字叶子不用：没给宽度时测量函数本来就按可用宽度折行
            let mut pre_measured: Option<Size<f32>> = None;
            let cross_hint = cross_hint.or_else(|| {
                if ax.row || basis_len.or(size_main).is_some() || self.rows[ch.0 as usize].text != 0 {
                    return None;
                }
                let avail = avail_sub(avail_cross, c0 + c1);
                let s = self.compute(ch, Inputs { known: Size::new(None, None), parent, avail: Size::new(avail, Room::Max), perform: false, basis_of: None });
                let w = match avail {
                    Room::Exact(p) => s.width.min(p.0),
                    _ => s.width,
                };
                let clamped = clamp_opt(w, min_cross, max_cross);
                if (clamped - s.width).abs() < 1e-3 && !self.s.plan[self.at(ch)].percent {
                    pre_measured = Some(s);
                }
                Some(clamped)
            });
            let pad = cs.padding;
            let (inset_main, inset_cross) = {
                let ((p0, p1), (b0, b1)) = (ax.main_edges(pad), ax.main_edges(cs.border));
                let ((q0, q1), (d0, d1)) = (ax.cross_edges(pad), ax.cross_edges(cs.border));
                (p0 + p1 + b0 + b1, q0 + q1 + d0 + d1)
            };
            // 量内容时交叉轴尺寸是否已经是最后拉伸成的那个（见第 4 步）
            let mut cross_measured = false;
            let mut measured: Option<Size<f32>> = None;
            let basis = match basis_len.or(size_main) {
                Some(b) => b,
                None => {
                    // 按内容定基准尺寸：主轴上在可用空间里量，折行的文字报告最宽的那一行（与测量函数的约定一致，
                    // 交叉轴上靠右的气泡也是靠这个贴着字）。CSS 按 max-content 量再收缩到行宽，折行的文字会撑满整行；
                    // 这里有意不同：后面的项紧跟在最宽那一行之后
                    cross_measured = stretch && cross_hint.is_some();
                    let basis_avail = match avail_main {
                        Room::Exact(p) => Room::Exact(Px((p.0 - m0 - m1).max(0.0))),
                        o => o,
                    };
                    let s = if let Some(s0) = pre_measured
                        && min_main.is_none()
                        && max_main.is_none()
                        && (basis_avail == Room::Max || matches!(basis_avail, Room::Exact(p) if s0.height <= p.0))
                    {
                        s0
                    } else {
                        let known = ax.size(None, cross_hint);
                        let avail = ax.size(
                            basis_avail,
                            match cross_hint {
                                Some(v) => Room::Exact(Px(v)),
                                None => avail_sub(avail_cross, c0 + c1),
                            },
                        );
                        self.compute(ch, Inputs { known, parent, avail, perform: false, basis_of: Some(ax.row) })
                    };
                    measured = Some(s);
                    ax.main(s)
                }
            }
            // 写的尺寸比内边距 + 边框还小时，内容区按 0 算（border-box 不会更小）
            .max(inset_main);
            // overflow 不是 visible 的项、写了最小尺寸的项不需要再量内容
            let mut min_auto = min_main.is_none() && overflow_main == Overflow::Visible;
            let mut min_main = min_main;
            // 写了 flex-basis 的项（flex_1 的 0%）基准尺寸可能比内容的最小尺寸还小：自动最小尺寸要现在就求，
            // 不收缩时它也要撑住（CSS 4.5）。按内容定基准的项基准不会小于最小内容，留到收缩时再求
            if min_auto && basis_len.is_some() {
                min_auto = false;
                min_main = Some(self.auto_min(ch, margin, cross_hint, ax, parent, max_main));
            }
            let hypo = clamp_opt(basis, min_main, max_main).max(inset_main);
            items.push(Item {
                id: ch,
                margin,
                auto_margin,
                basis,
                inset_main,
                inset_cross,
                hypo,
                min_main,
                max_main,
                min_auto,
                target: hypo,
                state: FlexState::Active,
                cross: 0.0,
                min_cross,
                max_cross,
                stretch,
                cross_measured,
                cross_hint,
                align: align_default,
                grow,
                shrink,
                measured,
            });
        }
    }

    /// 2. 分行：量最小内容时每项各占一行，换行的按主轴可用空间折行
    fn split_lines(items: &[Item], st: FlexStyle, inner_main: Option<f32>, avail_main: Room, gap_main: f32, ax: Axes) -> SmallVec<[std::ops::Range<usize>; 2]> {
        let line_limit = inner_main.or(match avail_main {
            Room::Exact(p) => Some(p.0),
            Room::Min => Some(0.0),
            Room::Max => None,
        });
        let mut lines: SmallVec<[std::ops::Range<usize>; 2]> = SmallVec::new();
        if st.wrap != FlexWrap::NoWrap {
            if let Some(limit) = line_limit {
                let mut start = 0;
                let mut used = 0.0f32;
                for (i, it) in items.iter().enumerate() {
                    let (m0, m1) = ax.main_edges(it.margin);
                    let outer = it.hypo + m0 + m1;
                    let add = if i > start { gap_main } else { 0.0 };
                    if i > start && used + add + outer > limit + 0.01 {
                        lines.push(start..i);
                        start = i;
                        used = outer;
                    } else {
                        used += add + outer;
                    }
                }
                lines.push(start..items.len());
                if st.wrap == FlexWrap::Balance && lines.len() > 1 {
                    Self::balance_lines(items, &mut lines, limit, gap_main, ax);
                }
            } else {
                lines.push(0..items.len());
            }
        } else {
            lines.push(0..items.len());
        }
        lines
    }

    /// 行数不变，各行项数摊匀（前面的行多一项）；摊匀后哪一行放不下就照原样
    fn balance_lines(items: &[Item], lines: &mut SmallVec<[std::ops::Range<usize>; 2]>, limit: f32, gap_main: f32, ax: Axes) {
        let (n, k) = (items.len(), lines.len());
        let mut even: SmallVec<[std::ops::Range<usize>; 2]> = SmallVec::new();
        let mut start = 0;
        for l in 0..k {
            let end = start + n / k + usize::from(l < n % k);
            let used: f32 = items[start..end].iter().map(|it| it.hypo + ax.main_edges(it.margin).0 + ax.main_edges(it.margin).1).sum::<f32>() + gap_main * (end - start).saturating_sub(1) as f32;
            if used > limit + 0.01 && end - start > 1 {
                return;
            }
            even.push(start..end);
            start = end;
        }
        *lines = even;
    }

    /// 3. 主轴尺寸未定时按内容（最长的一行）定，再夹到自己的最小 / 最大尺寸
    fn container_main_size(items: &[Item], lines: &[std::ops::Range<usize>], c: Container, st: FlexStyle, ax: Axes, inner_main: Option<f32>, avail_main: Room, gap_main: f32) -> Option<f32> {
        let mut container_main = inner_main;
        if container_main.is_none() {
            // 主轴尺寸未定：按内容（最长的一行）
            let mut longest = 0.0f32;
            for r in lines {
                let sum: f32 = items[r.clone()].iter().map(|it| it.hypo + ax.main_edges(it.margin).0 + ax.main_edges(it.margin).1).sum::<f32>()
                    + gap_main * r.len().saturating_sub(1) as f32;
                longest = longest.max(sum);
            }
            // 横排不换行、可用空间有限、内容放不下时（量最大内容之外的情形），按可用空间收缩
            let main = match avail_main {
                Room::Exact(p) if ax.row && st.wrap == FlexWrap::NoWrap && longest > p.0 => p.0,
                _ => longest,
            };
            // 再夹到自己的最小 / 最大尺寸：min_w 撑开的空间也要分给 flex_1、按 justify 对齐
            container_main = Some(clamp_opt(main, ax.main(c.content_min), ax.main(c.content_max)));
        }
        container_main
    }

    /// 4. 各项的交叉轴尺寸：竖排里拉伸的项已按宽度量过的不再量
    fn size_items_cross(&mut self, items: &mut [Item], single: bool, ax: Axes, parent: Size<Option<f32>>, inner_cross: Option<f32>, avail_cross: Room) {
        let fixed_line = inner_cross.filter(|_| single);
        for it in items {
            let (c0, c1) = ax.cross_edges(it.margin);
            let stretched = fixed_line.filter(|_| it.stretch).map(|lc| (lc - c0 - c1).max(0.0));
            // 没有测量回调的子树可跳过试排。竖排若已按最终宽度量过也可跳过。
            // 其余项保留测量以更新文字折行、嵌入内容和子树的状态。
            if let Some(v) = stretched {
                if (!ax.row && it.cross_measured) || !self.s.plan[self.at(it.id)].measured {
                    it.cross = clamp_opt(v, it.min_cross, it.max_cross).max(it.inset_cross);
                    continue;
                }
            }
            let size_cross = res(ax.cross(self.sizes(it.id)), ax.cross(parent));
            it.cross = match size_cross {
                Some(v) => v,
                None => {
                    if let Some(s) = it.measured
                        && (it.target - ax.main(s)).abs() < 1e-3
                        && !self.s.plan[self.at(it.id)].percent
                        && (inner_cross.is_none() || inner_cross.is_some_and(|v| ax.cross(s) <= (v - c0 - c1).max(0.0)))
                    {
                        ax.cross(s)
                    } else {
                        let known = ax.size(Some(it.target), None);
                        let avail = ax.size(
                            Room::Exact(Px(it.target)),
                            match inner_cross {
                                Some(v) => Room::Exact(Px((v - c0 - c1).max(0.0))),
                                None => avail_sub(avail_cross, c0 + c1),
                            },
                        );
                        let s = self.compute(it.id, Inputs { known, parent, avail, perform: false, basis_of: None });
                        ax.cross(s)
                    }
                }
            };
            it.cross = clamp_opt(stretched.unwrap_or(it.cross), it.min_cross, it.max_cross).max(it.inset_cross);
        }
    }

    /// 4. 行的交叉轴尺寸：单行时行高就是容器的交叉尺寸；多行时多出的空间平分给各行。返回（各行，容器）
    fn line_cross_sizes(items: &[Item], lines: &[std::ops::Range<usize>], c: Container, ax: Axes, single: bool, inner_cross: Option<f32>, gap_cross: f32) -> (SmallVec<[f32; 2]>, f32) {
        let mut line_cross: SmallVec<[f32; 2]> = lines
            .iter()
            .map(|r| items[r.clone()].iter().map(|it| it.cross + ax.cross_edges(it.margin).0 + ax.cross_edges(it.margin).1).fold(0.0, f32::max))
            .collect();
        let (min_cross, max_cross) = (ax.cross(c.content_min), ax.cross(c.content_max));
        // 单行（不换行）：行高就是容器的交叉尺寸；没定时按内容、夹到容器的最小 / 最大尺寸（min_h 的行里 items_center 居中在整个 min_h 里）。
        // 换行的容器即使只排出一行也是多行容器：行按内容定高，多出的空间平分给各行
        if single {
            line_cross[0] = inner_cross.unwrap_or_else(|| clamp_opt(line_cross[0], min_cross, max_cross));
        }
        let content_cross: f32 = line_cross.iter().sum::<f32>() + gap_cross * lines.len().saturating_sub(1) as f32;
        let cross_size = inner_cross.unwrap_or_else(|| clamp_opt(content_cross, min_cross, max_cross));
        if !single && cross_size > content_cross {
            let each = (cross_size - content_cross) / lines.len() as f32;
            line_cross.iter_mut().for_each(|l| *l += each);
        }
        (line_cross, cross_size)
    }

    /// 4. 拉伸：交叉轴上要拉伸的项撑满所在行的交叉尺寸
    fn stretch_items(items: &mut [Item], lines: &[std::ops::Range<usize>], line_cross: &[f32], ax: Axes) {
        for (li, r) in lines.iter().enumerate() {
            for it in &mut items[r.clone()] {
                if it.stretch {
                    let (c0, c1) = ax.cross_edges(it.margin);
                    it.cross = clamp_opt((line_cross[li] - c0 - c1).max(0.0), it.min_cross, it.max_cross).max(it.inset_cross);
                }
            }
        }
    }

    /// 5. 摆放：按主轴、交叉轴的对齐算出每一项的位置，子项按定下的尺寸再排一遍
    fn place_items(&mut self, items: &[Item], lines: &[std::ops::Range<usize>], c: Container, st: FlexStyle, ax: Axes, parent: Size<Option<f32>>, main_size: f32, gap_main: f32, gap_cross: f32, line_cross: &[f32]) {
        let justify = st.justify.unwrap_or(JustifyContent::Start);
        let mut cross_pos = 0.0f32;
        let reverse = matches!(st.direction, FlexDirection::RowReverse | FlexDirection::ColumnReverse);
        // 反向时按正向排好再镜像：靠主轴起点（另一端）的外边距是另一侧的那条，排之前先对调
        let main_edges = |e: Insets<f32>| {
            let (a, b) = ax.main_edges(e);
            if reverse { (b, a) } else { (a, b) }
        };
        for (li, r) in lines.iter().enumerate() {
            let n = r.len();
            let used: f32 = items[r.clone()].iter().map(|it| it.target + ax.main_edges(it.margin).0 + ax.main_edges(it.margin).1).sum::<f32>()
                + gap_main * n.saturating_sub(1) as f32;
            let free = main_size - used;
            // 主轴上的 auto 外边距吃掉剩余空间
            let autos: usize = items[r.clone()].iter().map(|it| {
                let (a, b) = ax.main_edges(it.auto_margin.map(|v| if *v { 1.0 } else { 0.0 }));
                (a + b) as usize
            }).sum();
            let (mut pos, between) = if autos > 0 { (0.0, 0.0) } else { distribute(justify, free, n) };
            let auto_each = if autos > 0 { free.max(0.0) / autos as f32 } else { 0.0 };
            let lc = line_cross[li];
            // 反向（row-reverse / column-reverse）：按正向排好，再沿主轴镜像，起点就在另一端
            for (k, i) in r.clone().enumerate() {
                let it = &items[i];
                let (m0, m1) = main_edges(it.margin);
                let (am0, am1) = main_edges(it.auto_margin.map(|v| if *v { 1.0 } else { 0.0 }));
                if k > 0 {
                    pos += gap_main + between;
                }
                pos += m0 + am0 * auto_each;
                let main_at = pos;
                pos += it.target + m1 + am1 * auto_each;
                let (c0, c1) = ax.cross_edges(it.margin);
                let slack = lc - it.cross - c0 - c1;
                let cross_at = cross_pos
                    + c0
                    + match it.align {
                        AlignItems::Center => slack / 2.0,
                        AlignItems::End => slack,
                        _ => 0.0,
                    };
                let main_at = if reverse { main_size - main_at - it.target } else { main_at };
                let s = ax.size(it.target, it.cross);
                let o = if ax.row { Point::new(main_at, cross_at) } else { Point::new(cross_at, main_at) };
                self.place_sized(it.id, parent, Point::new(c.origin.x + o.x, c.origin.y + o.y), s);
            }
            cross_pos += lc + gap_cross;
        }
    }

    /// 按 flex-grow / flex-shrink 分配一行的剩余空间（CSS 的“冻结”迭代）
    #[allow(clippy::too_many_arguments)]
    fn resolve_flexible(&mut self, items: &mut [Item], main: f32, gap: f32, ax: Axes, parent: Size<Option<f32>>) {
        if items.is_empty() {
            return;
        }
        let gaps = gap * (items.len() - 1) as f32;
        // collect_items 已将 target 初始化为 hypo，每项只属于一行。
        let mut margins = 0.0;
        let mut sum_hypo = 0.0;
        let mut can_grow = false;
        let mut can_shrink = false;
        for it in items.iter() {
            let (start, end) = ax.main_edges(it.margin);
            margins += start + end;
            sum_hypo += it.hypo;
            can_grow |= it.grow > 0.0;
            can_shrink |= it.shrink > 0.0;
        }
        let occupied = sum_hypo + margins + gaps;
        let growing = main > occupied;
        let flexible = if growing { can_grow } else { can_shrink };
        if (occupied - main).abs() < 0.01 || !flexible {
            return;
        }
        for it in items.iter_mut() {
            let can = if growing { it.grow > 0.0 } else { it.shrink > 0.0 };
            if !can || (growing && it.basis > it.hypo) || (!growing && it.basis < it.hypo) {
                it.state = FlexState::Frozen;
            } else if !growing && it.min_auto {
                it.min_auto = false;
                it.min_main = Some(self.auto_min(it.id, it.margin, it.cross_hint, ax, parent, it.max_main));
            }
        }
        let scaled = |it: &Item| it.shrink * (it.basis - it.inset_main).max(0.0);
        for _ in 0..8 {
            let mut used = 0.0;
            let mut total = 0.0;
            let mut active = false;
            for it in items.iter() {
                if it.state == FlexState::Frozen {
                    used += it.target;
                } else {
                    active = true;
                    used += it.basis;
                    total += if growing { it.grow } else { scaled(it) };
                }
            }
            if !active {
                break;
            }
            let free = main - (used + margins + gaps);
            let share = free / total.max(1.0);
            // 先原位夹紧，只记越界方向。整行的净偏差决定下一轮冻结哪一侧。
            let mut violation = 0.0f32;
            for it in items.iter_mut().filter(|it| it.state != FlexState::Frozen) {
                let raw = if growing {
                    it.basis + share * it.grow
                } else {
                    let k = if total > 0.0 { scaled(it) / total } else { 0.0 };
                    it.basis + free * k
                };
                it.target = clamp_opt(raw, it.min_main, it.max_main).max(it.inset_main);
                let delta = it.target - raw;
                violation += delta;
                it.state = if delta > 1e-3 {
                    FlexState::HitMin
                } else if delta < -1e-3 {
                    FlexState::HitMax
                } else {
                    FlexState::Active
                };
            }
            if violation.abs() < 1e-3 {
                break;
            }
            let freeze = if violation > 0.0 { FlexState::HitMin } else { FlexState::HitMax };
            for it in items.iter_mut() {
                if it.state == freeze {
                    it.state = FlexState::Frozen;
                }
            }
        }
    }

    /// flex 项的自动最小尺寸（CSS 4.5）：主轴上的最小内容尺寸；写了主轴尺寸时不超过它，再夹到最大尺寸。
    /// 交叉轴尺寸与量基准尺寸时一样（拉伸的项按拉伸后的宽度）：竖排里子孙的百分比最小 / 最大尺寸、折行都要按它算
    #[allow(clippy::too_many_arguments)]
    fn auto_min(&mut self, id: RowIx, margin: Insets<f32>, cross_hint: Option<f32>, ax: Axes, parent: Size<Option<f32>>, max_main: Option<f32>) -> f32 {
        let (c0, c1) = ax.cross_edges(margin);
        let cs_size = self.sizes(id);
        let known = ax.size(None, cross_hint);
        let avail = ax.size(Room::Min, match (cross_hint, ax.cross(parent)) {
            (Some(v), _) => Room::Exact(Px(v)),
            (None, Some(v)) => Room::Exact(Px((v - c0 - c1).max(0.0))),
            (None, None) => Room::Max,
        });
        let s = self.compute(id, Inputs { known, parent, avail, perform: false, basis_of: None });
        let content = ax.main(s);
        let size_main = res(ax.main(cs_size), ax.main(parent));
        clamp_opt(size_main.map_or(content, |s| s.min(content)), None, max_main)
    }

    /// 定位的子元素：相对定位的平移，绝对定位的相对 padding box 排放
    #[allow(clippy::too_many_arguments)]
    fn place_positioned(&mut self, id: RowIx, s: Size<f32>, padding: Insets<f32>, border: Insets<f32>, flex: bool, st: FlexStyle) {
        let children = self.children(id);
        let pad_box = Rect::new(Point::new(border.left, border.top), Size::new((s.width - border.left - border.right).max(0.0), (s.height - border.top - border.bottom).max(0.0)));
        let content = Rect::new(
            Point::new(border.left + padding.left, border.top + padding.top),
            Size::new((pad_box.width - padding.left - padding.right).max(0.0), (pad_box.height - padding.top - padding.bottom).max(0.0)),
        );
        let row = is_row(st.direction);
        for ch in children {
            let cs = self.style(ch);
            if cs.position == Position::Absolute {
                continue;
            }
            // 相对定位：排好以后整体平移，不影响兄弟的位置。left 优先于 right，top 优先于 bottom，
            // 百分比相对容器的内容区
            let (cw, ch_) = (content.width, content.height);
            let dx = res(cs.inset.left, Some(cw)).or_else(|| res(cs.inset.right, Some(cw)).map(|r| -r)).unwrap_or(0.0);
            let dy = res(cs.inset.top, Some(ch_)).or_else(|| res(cs.inset.bottom, Some(ch_)).map(|b| -b)).unwrap_or(0.0);
            let at = self.at(ch);
            self.s.shift[at] = Point::new(dx, dy);
            if dx != 0.0 || dy != 0.0 {
                self.record_original(at);
                self.s.rel[at].x += dx;
                self.s.rel[at].y += dy;
            }
        }
        for ch in children {
            let cs = self.style(ch);
            if cs.position != Position::Absolute {
                continue;
            }
            let (pw, ph) = (pad_box.width, pad_box.height);
            let left = res(cs.inset.left, Some(pw));
            let right = res(cs.inset.right, Some(pw));
            let top = res(cs.inset.top, Some(ph));
            let bottom = res(cs.inset.bottom, Some(ph));
            let m = cs.margin.map(|l| res(*l, Some(pw)).unwrap_or(0.0));
            let sz = self.sizes(ch);
            let mut w = res(sz.width, Some(pw));
            let mut h = res(sz.height, Some(ph));
            if w.is_none()
                && let (Some(l), Some(r)) = (left, right)
            {
                w = Some((pw - l - r - m.left - m.right).max(0.0));
            }
            if h.is_none()
                && let (Some(t), Some(b)) = (top, bottom)
            {
                h = Some((ph - t - b - m.top - m.bottom).max(0.0));
            }
            let parent = Size::new(Some(pw), Some(ph));
            let avail = Size::new(
                Room::Exact(Px(w.unwrap_or((pw - left.unwrap_or(0.0) - right.unwrap_or(0.0) - m.left - m.right).max(0.0)))),
                Room::Exact(Px(h.unwrap_or((ph - top.unwrap_or(0.0) - bottom.unwrap_or(0.0) - m.top - m.bottom).max(0.0)))),
            );
            // 宽度没定：CSS 的 shrink-to-fit，min(max(最小内容, 可用宽度), 最大内容)。放不下时才量最小内容：
            // 容器再窄也不把框压到比最长的词还窄（压窄了字照样伸出框外，背景、命中区域却跟着缩）
            if w.is_none() {
                let room = avail.width.exact().map_or(f32::MAX, |p| p.0);
                let probe = self.compute(ch, Inputs { known: Size::new(None, h), parent, avail: Size::new(Room::Max, avail.height), perform: false, basis_of: None });
                let mut fit = probe.width;
                if fit > room {
                    let least = self.compute(ch, Inputs { known: Size::new(None, h), parent, avail: Size::new(Room::Min, avail.height), perform: false, basis_of: None });
                    fit = least.width.max(room).min(fit);
                }
                w = Some(fit);
            }
            let got = self.compute(ch, Inputs { known: Size::new(w, h), parent, avail, perform: true, basis_of: None });
            // 四边 auto：按容器的对齐方式放在内容区里（flex 容器），否则贴着内容区起点
            let static_x = || {
                let align = |j: Option<JustifyContent>, a: Option<AlignItems>, main: bool| -> f32 {
                    let slack = content.width - got.width - m.left - m.right;
                    if !flex {
                        return 0.0;
                    }
                    if main {
                        match j {
                            Some(JustifyContent::Center) => slack / 2.0,
                            Some(JustifyContent::End) => slack,
                            _ => 0.0,
                        }
                    } else {
                        match a {
                            Some(AlignItems::Center) => slack / 2.0,
                            Some(AlignItems::End) => slack,
                            _ => 0.0,
                        }
                    }
                };
                content.x + m.left + align(st.justify, st.align_items, row)
            };
            let static_y = || {
                let slack = content.height - got.height - m.top - m.bottom;
                let off = if !flex {
                    0.0
                } else if !row {
                    match st.justify {
                        Some(JustifyContent::Center) => slack / 2.0,
                        Some(JustifyContent::End) => slack,
                        _ => 0.0,
                    }
                } else {
                    match st.align_items {
                        Some(AlignItems::Center) => slack / 2.0,
                        Some(AlignItems::End) => slack,
                        _ => 0.0,
                    }
                };
                content.y + m.top + off
            };
            let x = match (left, right) {
                (Some(l), _) => pad_box.x + l + m.left,
                (None, Some(r)) => pad_box.x + pw - r - m.right - got.width,
                (None, None) => static_x(),
            };
            let y = match (top, bottom) {
                (Some(t), _) => pad_box.y + t + m.top,
                (None, Some(b)) => pad_box.y + ph - b - m.bottom - got.height,
                (None, None) => static_y(),
            };
            self.set_rel(ch, Point::new(x, y), got);
        }
    }
}
