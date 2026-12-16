//! 字：整形、折行走 silky_flat 的文字系统。整形好的、折好的、排成图元的各留一份，挪动时不用重发

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use crate::flat::*;
use crate::*;
use smallvec::SmallVec;

use crate::frame::Span;
use crate::style::{Ink, Type, Wrap};
use crate::FastMap;

/// 字形贴图集
pub trait Glyphs {
    fn tile(&mut self, p: &GlyphKey) -> Option<GlyphTile>;
    /// 一段字要用的字形先报一遍：没见过的多就一批栅格化（见 Atlas::prefetch）
    fn prefetch(&mut self, _keys: &[GlyphKey]) {}
    /// 清空过几次：之前拿到的块都作废
    fn generation(&self) -> u64;
}

impl Glyphs for Pane {
    fn tile(&mut self, p: &GlyphKey) -> Option<GlyphTile> {
        self.glyph_tile(p)
    }
    fn prefetch(&mut self, keys: &[GlyphKey]) {
        self.glyph_prefetch(keys);
    }
    fn generation(&self) -> u64 {
        self.glyph_generation()
    }
}

/// 缩放途中（页面缩放每帧在变）字形怎么取。理由与代价见 atlas.rs 开头
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GlyphZoom {
    /// 按此刻的字号精确栅格化：静止时、缩放落定的那一帧
    Exact,
    /// 字号取一架梯子上的档，缩放着画：档是 target × 2^(k / steps)（target 是缩放的终点，或捏合起手时的比例），
    /// 取不小于此刻字号的那一档缩小着画（缩小取样不发虚）；只比某一档大不到四分之一档的，用那一档略微放大（不到 2^(1/4steps)）。
    /// 档就是 target 本身时，按静止时的取法（同一张位图、同样的亚像素档与取整）再缩放：缩放比例趋近 1 时
    /// 画出来就趋近静止的样子，到终点那一帧换回 Exact 是同一张位图、不跳。steps 越大档越密：每档都要把一屏的字重新栅格化一遍，
    /// 缩放的比例离档越近、画得越像静止的（平衡省电用 4，激进用 24）
    Ladder { target: f32, steps: u8 },
    /// 每帧精确栅格化：字形按此刻的字号、此刻不取整的位置（1/FINE_STEPS 像素）栅格化，块原样取、不重新取样，
    /// 每一帧都与停在这个比例上的字一样清楚（微调、求并集、even_rows 都是静止时那一套）。emoji 按此刻的字号、不挪的那一张平移着画。
    /// 到了 target 那一帧按静止时的取法（亚像素档与取整），与 Exact 是同一张位图
    Fine { target: f32 },
}

impl GlyphZoom {
    /// 缩放的终点（捏合时为梯子此刻以之为准的比例）；不在缩放时为 None。按比例画死的图（头像）途中按它画一次，不必每帧重画
    pub fn target(self) -> Option<f32> {
        match self {
            GlyphZoom::Exact => None,
            GlyphZoom::Ladder { target, .. } | GlyphZoom::Fine { target } => Some(target),
        }
    }

    /// 此刻的比例 scale 下字形按哪个比例栅格化：(栅格化用的比例, 档是不是 target 本身)。Exact 为 (scale, true)，Fine 为 (scale, 到没到 target)
    pub fn rung(self, scale: f32) -> (f32, bool) {
        match self {
            GlyphZoom::Exact => (scale, true),
            GlyphZoom::Fine { target } => (scale, scale == target),
            GlyphZoom::Ladder { target, steps } => {
                let steps = f32::from(steps.max(1));
                let e = (scale / target).log2() * steps;
                let k = (e - 0.25).ceil();
                if k == 0.0 { (target, true) } else { (target * (k / steps).exp2(), false) }
            }
        }
    }
}

/// 排成图元的一段字：位置相对节点左上角，颜色按段
pub(crate) struct GlyphRun {
    pub insts: Vec<FlatInst>,
    /// 各图元多不透明（换了折法、换行的字淡出淡入，见 Path::Hop）；空的为都是不透明的
    pub fades: Vec<u8>,
    key: (u64, u32, bool, u64, u32),
}

/// 按一个宽度折好的字
pub(crate) struct Laid {
    width: Option<u32>,
    pub lines: Vec<TextBlock>,
    // 截断前各段的字节数，颜色仍按原文定位。
    original: Vec<u32>,
    pub size: Size<f32>,
    run: RefCell<Option<Rc<GlyphRun>>>,
    /// 换了折法时各字形从原来的地方滑过来（见 glide_from）
    glide: RefCell<Option<Glide>>,
    /// 此刻还差几成滑到（1 为还在起点，0 为到了），见 glide_at
    left: Cell<f32>,
}

/// 换行的字滑出、滑进多远（字号的几倍）
const HOP_EM: f32 = 1.5;

/// 换了折法时各字形怎么过来（见 Laid::glide_from）：按排列的顺序各一条，与开始的时刻、换行的字滑多远
struct Glide {
    from: Vec<Path>,
    start: f64,
    hop: f32,
}

/// 一个字形从原来的地方过来的走法（逻辑像素，相对文字块）
#[derive(Clone, Copy)]
enum Path {
    /// 还在原来那一行（整行上下挪了也算）：从起点（起点减终点）滑过来
    Slide([f32; 2]),
    /// 换了一行：原来那行的一份顺着读的方向滑出去、淡掉，新的一行里的一份从另一头滑进来、淡入。
    /// 把一段字看成折起来的一整行，换行的字在这一整行里只挪了一点：不横穿整段斜着飞过去。up：换到了上面的行
    Hop { at: [f32; 2], up: bool },
}

pub(crate) struct Shaped {
    pub text: Str,
    runs: Vec<RunStyle>,
    /// 各段的长度与颜色
    pub inks: SmallVec<[(u32, Ink); 1]>,
    pub ty: &'static Type,
    laid: RefCell<SmallVec<[Rc<Laid>; 4]>>,
    /// 最小内容宽度（见 least_width）
    least: Cell<Option<f32>>,
}

/// 画字要的字样：字号、行高、对齐
#[derive(Clone, Copy)]
pub(crate) struct Face {
    pub size: f32,
    pub lh: f32,
    pub align: TextAlign,
}

impl From<&Type> for Face {
    fn from(t: &Type) -> Self {
        Self { size: t.size, lh: t.line_height(), align: t.align }
    }
}

/// 逐个交出来的字形：相对文字块左上角的原点，字形、字号、颜色
pub(crate) struct At {
    pub x: f32,
    pub y: f32,
    pub font: FontId,
    pub glyph: GlyphId,
    pub emoji: bool,
    pub ink: Ink,
}

pub(crate) struct TextEngine {
    pub ts: Arc<Typesetter>,
    pub fonts: Vec<Str>,
    /// 整形过几段（量耗时用）
    pub shaped: u64,
    /// 整形结果与最近一次用到的钟点。节点里拿着的不丢；没人拿着的多过 IDLE_KEEP 条时从最久没用的丢起（同 typeset 的行缓存）
    cache: FastMap<u64, (Rc<Shaped>, u64)>,
    clock: u64,
    /// 条数到这么多时扫一遍（见 end）
    next_sweep: usize,
    frames_since_sweep: usize,
}

/// 没有节点拿着的整形结果留多少条：抽屉收起又打开、列表滚出去又滚回来时还在
const IDLE_KEEP: usize = 256;
/// 没有新增条目时，节点仍可能释放大量引用。
const SWEEP_INTERVAL: usize = 120;

impl TextEngine {
    pub fn new(ts: Arc<Typesetter>) -> Self {
        Self { ts, fonts: vec![Str::new_static(UI_FAMILY)], shaped: 0, cache: FastMap::default(), clock: 0, next_sweep: IDLE_KEEP, frames_since_sweep: 0 }
    }

    fn font(&self, t: &Type) -> Typeface {
        Typeface {
            family: self.fonts.get(usize::from(t.family)).or(self.fonts.first()).cloned().unwrap_or_default(),
            weight: Weight(t.weight),
            style: if t.italic { Slant::Italic } else { Slant::Normal },
        }
    }

    pub fn shape(&mut self, key: u64, s: &str, t: &'static Type, spans: &[Span]) -> Rc<Shaped> {
        self.clock += 1;
        let now = self.clock;
        if let Some(x) = self.cache.get_mut(&key) {
            x.1 = now;
            return x.0.clone();
        }
        self.shaped += 1;
        let run = |len: usize, t: &Type| RunStyle::new(len, self.font(t), Hsl::BLACK);
        let (runs, inks) = if spans.is_empty() {
            (vec![run(s.len(), t)], smallvec::smallvec![(s.len() as u32, t.ink)])
        } else {
            (spans.iter().map(|x| run(x.len as usize, x.ty)).collect(), spans.iter().map(|x| (x.len, x.ty.ink)).collect())
        };
        let x = Rc::new(Shaped { text: Str::new(s), runs, inks, ty: t, laid: RefCell::default(), least: Cell::new(None) });
        self.cache.insert(key, (x.clone(), now));
        x
    }

    /// 写完一张表：没人拿着的多了，从最久没用到的丢起，留下最近的 IDLE_KEEP 条。
    /// 新增四分之一个上限或到达复查间隔时再扫。
    pub fn end(&mut self) {
        if self.cache.len() <= IDLE_KEEP {
            return;
        }
        self.frames_since_sweep += 1;
        if self.cache.len() <= self.next_sweep && self.frames_since_sweep < SWEEP_INTERVAL {
            return;
        }
        self.frames_since_sweep = 0;
        let mut idle: Vec<u64> = self.cache.values().filter(|x| Rc::strong_count(&x.0) == 1).map(|x| x.1).collect();
        if idle.len() > IDLE_KEEP {
            let cut = idle.len() - IDLE_KEEP;
            // 钟点各不相同：第 cut 个最早的（含）以前的都丢
            let (_, &mut oldest_kept, _) = idle.select_nth_unstable(cut);
            self.cache.retain(|_, x| Rc::strong_count(&x.0) > 1 || x.1 >= oldest_kept);
        }
        self.next_sweep = self.cache.len() + IDLE_KEEP / 4;
    }

    /// 换了字体：全部重来
    pub fn forget(&mut self) {
        self.cache.clear();
        self.next_sweep = IDLE_KEEP;
        self.frames_since_sweep = 0;
    }
}

fn width_key(w: f32) -> u32 {
    (w * 1000.0).round().to_bits()
}

impl Shaped {
    pub fn laid(&self, width: Option<f32>, te: &TextEngine) -> Rc<Laid> {
        let t = self.ty;
        let bits = width.map(width_key);
        if let Some(hit) = {
            let mut m = self.laid.borrow_mut();
            m.iter().position(|l| l.width == bits).map(|pos| {
                if pos + 1 != m.len() {
                    let l = m.remove(pos);
                    m.push(l);
                }
                m.last().unwrap().clone()
            })
        } {
            return hit;
        }
        let single = t.wrap != Wrap::Wrap;
        let fs = Px(t.size);
        let mut lines = te.ts.paragraphs(self.text.clone(), fs, &self.runs, Fold { width: width.filter(|_| !single).map(Px), rows: (t.clamp > 0).then_some(usize::from(t.clamp)) });
        let mut original = Vec::new();
        if let (Wrap::Ellipsis, Some(w)) = (t.wrap, width) {
            let (mut start, mut first, mut base) = (0, 0, 0);
            for (i, line) in lines.iter_mut().enumerate() {
                let end = start + line.text.len();
                if line.shape.width > Px(w + 0.5) {
                    while first < self.runs.len() && base + self.runs[first].len <= start {
                        base += self.runs[first].len;
                        first += 1;
                    }
                    let mut runs = smallvec::SmallVec::<[RunStyle; 4]>::new();
                    let mut at = base;
                    for r in &self.runs[first..] {
                        let next = at + r.len;
                        runs.push(RunStyle { len: next.min(end) - at.max(start), ..r.clone() });
                        if next >= end { break; }
                        at = next;
                    }
                    original.resize(i + 1, u32::MAX);
                    original[i] = line.text.len() as u32;
                    *line = truncate(line, &runs, Px(w), fs, &te.ts);
                }
                start = end + 1;
            }
        }
        let lh = t.line_height();
        let mut size = Size::new(0.0f32, 0.0f32);
        for l in &lines {
            let s = l.size(Px(lh));
            size.width = size.width.max(s.width.0);
            size.height += s.height.0;
        }
        if lines.is_empty() {
            size.height = lh;
        }
        let l = Rc::new(Laid { width: bits, original, lines, size, run: RefCell::new(None), glide: RefCell::new(None), left: Cell::new(0.0) });
        let mut m = self.laid.borrow_mut();
        if m.len() == 4 {
            m.remove(0);
        }
        m.push(l.clone());
        l
    }

    /// 最小内容宽度（收缩的格子最窄到多少）：最长的那个词，同 CSS 的 min-content。
    /// 按宽度 0 折行来量的话词从中间断开（Completi / ons），收缩时选择条里的一个词被挤成一列字。
    /// 不折行的字照旧按 0 算（一行到底、省略号的按给的宽度截）
    pub fn least_width(&self, te: &TextEngine) -> f32 {
        if self.ty.wrap != Wrap::Wrap {
            return 0.0;
        }
        if let Some(w) = self.least.get() {
            return w;
        }
        let w = self.laid(None, te).lines.iter().map(|l| l.min_content_width().0).fold(0.0, f32::max);
        self.least.set(Some(w));
        w
    }

    /// 最后的宽度里用哪一种折法：只看内容与宽度（没取整到像素的，与量高度时的是同一个），与以前量过什么无关
    pub fn fit(&self, w: f32, te: &TextEngine) -> Rc<Laid> {
        let bits = Some(width_key(w));
        if let Some(hit) = {
            let mut m = self.laid.borrow_mut();
            let pos = m.iter().position(|l| l.width == bits)
                .or_else(|| m.iter().position(|l| l.width.is_none() && l.size.width <= w + 1e-3));
            pos.map(|pos| {
                if pos + 1 != m.len() {
                    let l = m.remove(pos);
                    m.push(l);
                }
                m.last().unwrap().clone()
            })
        } {
            return hit;
        }
        let whole = self.laid(None, te);
        if whole.size.width <= w + 1e-3 { whole } else { self.laid(Some(w), te) }
    }
}

impl Laid {
    /// 已经折好的
    pub fn of(lines: &[TextBlock], size: Size<f32>) -> Self {
        Self { width: None, original: Vec::new(), lines: lines.iter().cloned().collect(), size, run: RefCell::new(None), glide: RefCell::new(None), left: Cell::new(0.0) }
    }

    /// 同一段字换了折法（页面缩放时重新分行）：各字形从 old 此刻画在的地方滑到新的位置（old 自己还在滑的，同一行里的按它此刻的位置）。
    /// 换了行的不斜着横穿整段飞过去，见 Path::Hop。两边的字形对不上（字变了）就不滑
    pub fn glide_from(&self, old: &Laid, t: Face, width: (f32, f32), now: f64) {
        // (字形, 落点, 此刻画在哪)
        let mut was: Vec<(GlyphId, [f32; 2], [f32; 2])> = Vec::new();
        let k = old.glide_at(now);
        let mut shift = old.glide.borrow_mut();
        let mut n = 0usize;
        old.glyphs(t, &[], width.0, |at| {
            let d = match shift.as_ref().and_then(|g| g.from.get(n)) {
                Some(Path::Slide(d)) => [d[0] * k, d[1] * k],
                _ => [0.0; 2],
            };
            was.push((at.glyph, [at.x, at.y], [at.x + d[0], at.y + d[1]]));
            n += 1;
        });
        let (mut from, mut same, mut kept) = (Vec::with_capacity(was.len()), true, true);
        self.glyphs(t, &[], width.1, |at| match was.get(from.len()) {
            Some((g, rest, p)) if *g == at.glyph => {
                kept &= (rest[0] - at.x).abs() < 0.01 && (rest[1] - at.y).abs() < 0.01;
                let d = [p[0] - at.x, p[1] - at.y];
                // 同一行里左右挪、整行上下挪：直接滑；又换行又左右挪的才是换了一行
                from.push(if d[0].abs() < 0.5 || d[1].abs() < 0.5 { Path::Slide(d) } else { Path::Hop { at: *p, up: d[1] > 0.0 } });
            }
            _ => same = false,
        });
        let same = same && from.len() == was.len();
        // 折法没变（宽度只差一点零头）：old 还在滑的接着滑，不从头再来
        if same && kept {
            *self.glide.borrow_mut() = shift.take();
            return;
        }
        let moves = from.iter().any(|p| match p {
            Path::Slide(d) => d[0].abs() > 0.5 || d[1].abs() > 0.5,
            Path::Hop { .. } => true,
        });
        *self.glide.borrow_mut() = (same && moves).then_some(Glide { from, start: now, hop: t.size * HOP_EM });
    }

    /// 还在滑（要接着画下一帧）
    pub fn gliding(&self) -> bool {
        self.glide.borrow().is_some()
    }

    /// 走到 now：返回还差几成滑到，并记下来给 run 用。滑完就丢掉起点
    pub fn glide_at(&self, now: f64) -> f32 {
        let mut g = self.glide.borrow_mut();
        let left = g.as_ref().map_or(0.0, |g| 1.0 - Curve::EASE_OUT.eval((((now - g.start) as f32) / crate::fx::GLIDE).clamp(0.0, 1.0)));
        if left <= 0.0 {
            *g = None;
        }
        let left = left.max(0.0);
        self.left.set(left);
        left
    }

    /// 逐个字形交给 each，连同它的不透明度（u8）：换了折法、还在过来的（见 Path）滑的挪回起点的 left 成；换行的画两份，各按 left 淡出、淡入
    pub fn glided(&self, t: Face, inks: &[(u32, Ink)], width: f32, left: f32, mut each: impl FnMut(At, u8)) {
        let glide = self.glide.borrow();
        let paths = glide.as_ref().filter(|_| left > 0.0);
        let mut n = 0usize;
        self.glyphs(t, inks, width, |at| {
            let path = paths.and_then(|g| g.from.get(n).map(|p| (*p, g.hop)));
            n += 1;
            match path {
                None => each(at, u8::MAX),
                Some((Path::Slide(d), _)) => each(At { x: at.x + d[0] * left, y: at.y + d[1] * left, ..at }, u8::MAX),
                Some((Path::Hop { at: o, up }, hop)) => {
                    // 往上换的顺着读的方向：原来那份往左滑出去，新的从行尾那头滑进来；往下换的反过来
                    let dir = if up { 1.0 } else { -1.0 };
                    let fade = |a: f32| (a * f32::from(u8::MAX)).round() as u8;
                    each(At { x: o[0] - dir * hop * (1.0 - left), y: o[1], ..at }, fade(left));
                    each(At { x: at.x + dir * hop * left, ..at }, fade(1.0 - left));
                }
            }
        });
    }

    /// 逐个字形交给 each。width 是文字块的宽度（对齐方式要用）
    pub fn glyphs(&self, t: Face, inks: &[(u32, Ink)], width: f32, mut each: impl FnMut(At)) {
        let lh = t.lh;
        let mut top = 0.0f32;
        let (mut k, mut end, mut base) = (0usize, inks.first().map_or(u32::MAX, |x| x.0), 0u32);
        for (i, line) in self.lines.iter().enumerate() {
            let original = self.original.get(i).copied().filter(|&n| n != u32::MAX);
            let l = &line.shape;
            let rows = line.spans();
            let mut bidi;
            let line = if line.is_bidi() {
                bidi = line.clone();
                bidi.set_block_width(Px(width));
                &bidi
            } else {
                line
            };
            let baseline = (Px(lh) - l.ascent - l.descent) * 0.5 + l.ascent;
            let offset = |i: usize| -> f32 {
                if let Some((left, right)) = line.row_extent(i) {
                    return match t.align {
                        TextAlign::Center => (width - (right - left).0) * 0.5 - left.0,
                        TextAlign::Right => width - right.0,
                        TextAlign::Left => 0.0,
                    };
                }
                let (a, b, _, _) = rows[i];
                match t.align {
                    TextAlign::Center => (width - (b - a).0) * 0.5,
                    TextAlign::Right => width - (b - a).0,
                    TextAlign::Left => 0.0,
                }
            };
            let mut row = 0usize;
            for (n, g) in l.stamps.iter().enumerate() {
                if line.rows.get(row + 1).is_some_and(|r| r.glyph == n) {
                    row += 1;
                }
                let byte = if original.is_some() && g.byte + "…".len() == line.len() { g.byte.saturating_sub(1) } else { g.byte };
                let index = base + byte as u32;
                while index >= end && k + 1 < inks.len() {
                    k += 1;
                    end += inks[k].0;
                }
                let x = offset(row) + line.visual_x(n).map_or_else(|| (g.at.x - rows[row].0).0, |x| x.0);
                let y = top + lh * row as f32 + baseline.0 + g.at.y.0;
                each(At { x, y, font: l.font_of(g), glyph: g.glyph, emoji: g.emoji, ink: inks.get(k).map_or(Ink::NONE, |x| x.1) });
            }
            top += lh * rows.len() as f32;
            base += original.unwrap_or(line.len() as u32) + 1;
        }
    }

    /// 排成图元，字形的取整与 Pane::draw_glyph 同一种。节点静止时的左上角总在整像素上（见 geometry.rs 的 snap_wide），
    /// 所以按相对它的位置取整就是按窗口里的位置取整：同一段字摆在哪都是同样的图元
    ///
    /// 缩放途中（zoom 为 Ladder）字形取梯子上的档（见 GlyphZoom）：位置按此刻的比例不取整，位图按档与此刻之比缩放，
    /// 都不分竖直相位。档就是终点时位置照静止时取整、用静止时那张位图，只缩放不到一档的那点
    #[allow(clippy::too_many_arguments)]
    pub fn run(&self, g: &mut dyn Glyphs, scale: f32, phased: bool, zoom: GlyphZoom, t: Face, inks: &[(u32, Ink)], width: f32) -> Rc<GlyphRun> {
        let (rung, home) = zoom.rung(scale);
        let laddered = zoom != GlyphZoom::Exact;
        let fine = matches!(zoom, GlyphZoom::Fine { .. });
        let left = self.left.get();
        let key = (g.generation(), scale.to_bits(), phased, if laddered { u64::from(rung.to_bits()) | u64::from(home) << 32 | u64::from(fine) << 33 } else { 0 }, left.to_bits());
        let mut prefetch = true;
        if let Some(r) = &*self.run.borrow() {
            if r.key == key { return r.clone(); }
            // 只改变滑动进度时，字形已取过。个别新相位由 tile 按需补齐。
            prefetch = (r.key.0, r.key.1, r.key.2, r.key.3) != (key.0, key.1, key.2, key.3);
        }
        // 档与此刻之比：位图上一个纹素在屏幕上占几个设备像素
        let r = scale / rung;
        let scaled = laddered && !(home && r == 1.0);
        // 先把要的字形都列出来，一起交给贴图集（换了字号时一批并行栅格化，见 Atlas::prefetch），再一个个取块
        let mut want: Vec<(GlyphKey, (f32, f32), u16, bool, u8)> = Vec::new();
        let mut each = |at: At, fade: u8| {
            let variants = if at.emoji { 1.0 } else { f32::from(SUBPIXEL_STEPS) };
            let ink = at.ink.0;
            if scaled {
                let size_bits = (t.size * rung).to_bits();
                // 档就是终点：照静止时（比例 rung）的取法取整、取位图，整张静止的样子缩放 r。
                // 别的档：原点按此刻的位置不取整，位图是不挪的那一张（左上角相对原点 left、top 个纹素）
                let (p, origin) = if fine && !at.emoji {
                    // 精确档：按此刻不取整的位置栅格化，原点是整像素，r 为 1：着色器原样取
                    let (p, x, y) = crate::typeset::fine_glyph(at.font, at.glyph, size_bits, at.x * scale, at.y * scale);
                    (p, (x, y))
                } else if home {
                    let qx = ((at.x * rung * variants) + 0.5).floor() / variants;
                    let floor = qx.floor();
                    let sub_x = (((qx - floor) * variants) as u8).min(SUBPIXEL_STEPS - 1);
                    (GlyphKey { font: at.font, glyph: at.glyph, size_bits, sub_x, sub_y: 0 }, (floor * r, row_of(at.y * rung) * r))
                } else {
                    (GlyphKey { font: at.font, glyph: at.glyph, size_bits, sub_x: 0, sub_y: 0 }, (at.x * scale, at.y * scale))
                };
                want.push((p, origin, ink, at.emoji, fade));
                return;
            }
            let (ox, oy) = (at.x * scale, at.y * scale);
            let qx = ((ox * variants) + 0.5).floor() / variants;
            let floor = qx.floor();
            let p = GlyphKey {
                font: at.font,
                glyph: at.glyph,
                size_bits: (t.size * scale).to_bits(),
                sub_x: (((qx - floor) * variants) as u8).min(SUBPIXEL_STEPS - 1),
                sub_y: if phased && !at.emoji { SUBPIXEL_STEPS } else { 0 },
            };
            want.push((p, (floor, row_of(oy)), ink, at.emoji, fade));
        };
        self.glided(t, inks, width, left, &mut each);
        if prefetch && want.len() >= 2 {
            let keys: Vec<GlyphKey> = want.iter().map(|w| w.0).collect();
            g.prefetch(&keys);
        }
        let mut insts = Vec::with_capacity(want.len());
        let mut fades = Vec::new();
        for (p, (x, y), ink, emoji, fade) in want {
            if fade == 0 {
                continue;
            }
            let Some(k) = g.tile(&p) else { continue };
            if fade < u8::MAX || !fades.is_empty() {
                fades.resize(insts.len(), u8::MAX);
                fades.push(fade);
            }
            let kind = if k.color { flat_kind::COLOR } else { flat_kind::MONO };
            // 颜色的编号先放在外观编号的位置，发图元时换成外观
            let style = if emoji { 0 } else { u32::from(ink) } | kind << 16;
            let uv = [k.x as u16, k.y as u16, (k.x + k.w) as u16, (k.y + k.h) as u16];
            if scaled {
                insts.push(FlatInst { rect: [x + k.left as f32 * r, y - k.top as f32 * r, k.w as f32 * r, k.h as f32 * r], uv, node: 0, style: style | SCALED });
                continue;
            }
            let four = p.sub_y == SUBPIXEL_STEPS && !k.color;
            let h = if four { crate::typeset::phased_height(k.h) } else { k.h };
            insts.push(FlatInst { rect: [x + k.left as f32, y - k.top as f32, k.w as f32, h as f32], uv, node: 0, style: style | if four { PHASED } else { 0 } });
        }
        fades.resize(if fades.is_empty() { 0 } else { insts.len() }, u8::MAX);
        let r = Rc::new(GlyphRun { insts, fades, key });
        *self.run.borrow_mut() = Some(r.clone());
        r
    }
}

/// 基线落在哪一行设备像素（同 silky_flat 的 round_row）
fn row_of(v: f32) -> f32 {
    (v - 0.5 - 1.0 / 64.0).ceil()
}

/// 截断一行：保留放得下的前缀，接上省略号（同 silky_flat 的 text.rs）
fn truncate(line: &TextBlock, runs: &[RunStyle], width: Px, fs: Px, ts: &Typesetter) -> TextBlock {
    let ellipsis = Str::new_static("…");
    let base = runs.first().cloned();
    let tail = |len: usize| RunStyle { len, ..base.clone().unwrap_or_else(|| RunStyle::new(0, Typeface::ui(), Hsl::BLACK)) };
    let ew = ts.width_of(&ellipsis, fs, tail(ellipsis.len()));
    let l = &line.shape;
    let limit = (width - ew).max(Px(0.0));
    let mut cut = 0usize;
    for g in &l.stamps {
        if g.at.x > limit {
            break;
        }
        cut = g.byte;
    }
    let next = |at: usize| line.text[at..].chars().next().map_or(0, char::len_utf8);
    if l.x_at(cut + next(cut)) <= limit {
        cut += next(cut);
    }
    while cut > 0 && !line.text.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut s = line.text[..cut].trim_end().to_owned();
    let kept = s.len();
    s.push_str(&ellipsis);
    let mut out: Vec<RunStyle> = Vec::new();
    let mut at = 0usize;
    for r in runs {
        let end = (at + r.len).min(kept);
        if end > at {
            out.push(RunStyle { len: end - at, ..r.clone() });
        }
        at += r.len;
        if at >= kept {
            break;
        }
    }
    out.push(RunStyle { len: ellipsis.len(), ..out.last().cloned().unwrap_or_else(|| tail(0)) });
    ts.paragraphs(s.into(), fs, &out, Fold::NONE).into_iter().next().unwrap_or_else(|| line.clone())
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    static T: Type = crate::style::ty(14., Ink(1));

    #[test]
    fn fit_reuses_measured_widths_without_aliasing() {
        let mut te = TextEngine::new(Arc::new(Typesetter::new(Default::default())));
        let sh = te.shape(1, &"word ".repeat(60), &T, &[]);
        let measured: Vec<_> = (0..4).map(|i| sh.laid(Some(100. + i as f32), &te)).collect();
        for i in 0..40 {
            let j = i % 4;
            assert!(Rc::ptr_eq(&measured[j], &sh.fit(100. + j as f32, &te)));
        }
        let sh = te.shape(2, "short", &T, &[]);
        let narrow = sh.laid(Some(1.), &te);
        let wide = sh.fit(1000., &te);
        assert!(!Rc::ptr_eq(&narrow, &wide));
        assert!(Rc::ptr_eq(&wide, &sh.laid(None, &te)));
    }

    #[test]
    fn released_entries_age_out_without_new_text() {
        let mut te = TextEngine::new(Arc::new(Typesetter::new(Default::default())));
        let held: Vec<_> = (0..4096).map(|i| te.shape(i, &format!("line{i}"), &T, &[])).collect();
        te.end();
        assert_eq!(te.cache.len(), held.len());
        let keep = held[0].clone();
        drop(held);
        for _ in 0..SWEEP_INTERVAL {
            te.end();
        }
        assert_eq!(te.cache.len(), IDLE_KEEP + 1);
        assert!(Rc::ptr_eq(&te.cache[&0].0, &keep));
        assert!(te.cache.contains_key(&4095));
        te.forget();
        for i in 0..=IDLE_KEEP {
            te.shape(i as u64, &format!("line{i}"), &T, &[]);
        }
        te.end();
        assert_eq!(te.cache.len(), IDLE_KEEP);
    }
}
