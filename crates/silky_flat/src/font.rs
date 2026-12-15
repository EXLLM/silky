//! 字体、文字样式与整形结果的绘制。

use crate::{Slab, geometry::*, Glyph, Hsl, Str, Pane};
use crate::typeset::{FontId, GlyphId, TextBlock};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Weight(pub f32);

impl Default for Weight {
    fn default() -> Self {
        Weight::NORMAL
    }
}

impl Eq for Weight {}
/// 与 == 一致：+0 与 −0 同一个（见 Px）
impl std::hash::Hash for Weight {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.0 + 0.0).to_bits().hash(state);
    }
}

impl Weight {
    pub const NORMAL: Weight = Weight(400.0);
    pub const MEDIUM: Weight = Weight(500.0);
    pub const SEMIBOLD: Weight = Weight(600.0);
    pub const BOLD: Weight = Weight(700.0);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Slant {
    #[default]
    Normal,
    Italic,
    Oblique,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Typeface {
    pub family: Str,
    pub weight: Weight,
    pub style: Slant,
}

pub fn typeface(family: impl Into<Str>) -> Typeface {
    Typeface { family: family.into(), weight: Weight::NORMAL, style: Slant::Normal }
}

impl Typeface {
    /// 界面字体，常规字重
    pub fn ui() -> Self {
        typeface(UI_FAMILY)
    }

    pub fn bold(mut self) -> Self {
        self.weight = Weight::BOLD;
        self
    }
}

/// 字上的装饰：底色，一条划线
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Deco {
    pub back: Option<Hsl>,
    pub rule: Option<Rule>,
}

impl Deco {
    pub const NONE: Deco = Deco { back: None, rule: None };

    pub fn is_none(&self) -> bool {
        self.back.is_none() && self.rule.is_none()
    }
}

/// 划在字上的一条线：划在哪、多粗（取整到设备像素）、什么颜色（None 跟字走）
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rule {
    pub at: RuleAt,
    pub width: Px,
    pub color: Option<Hsl>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RuleAt {
    /// 基线下面
    Below,
    /// 穿过字身
    Through,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// 一段文字的样式（长度按字节计）
#[derive(Clone, PartialEq, Debug)]
pub struct RunStyle {
    pub len: usize,
    pub font: Typeface,
    pub color: Hsl,
    pub deco: Deco,
}

impl RunStyle {
    /// 没有装饰的一段
    pub fn new(len: usize, font: Typeface, color: Hsl) -> Self {
        Self { len, font, color, deco: Deco::NONE }
    }
}

/// 界面字体的族名（同 CSS 的通用字族 system-ui）：文字系统按平台的候选列表换成本机的字体
pub const UI_FAMILY: &str = "system-ui";

/// paint_glyphs 交给回调的一个字形：at 为基线上的原点（窗口坐标），x 为相对 origin 的横向位置
pub(crate) struct GlyphAt {
    pub(crate) at: Point<Px>,
    pub(crate) font_id: FontId,
    pub(crate) id: GlyphId,
    pub(crate) font_size: Px,
    pub(crate) emoji: bool,
    pub(crate) color: Hsl,
}

/// 画一段（可能折了行的）文字：origin 为第一行的左上角
impl TextBlock {
    pub fn draw(&self, origin: Point<Px>, line_height: Px, pane: &mut Pane) {
        self.paint_glyphs(origin, line_height, pane, |pane, g| {
            let ink = (!g.emoji).then_some(g.color);
            if ink.is_some_and(|c| c.a <= 0.0) {
                return;
            }
            pane.draw_glyph(g.at, Glyph { font: g.font_id, id: g.id, size: g.font_size, ink })
        })
    }

    /// 可见范围里的字形逐个交给 each 去画
    pub(crate) fn paint_glyphs(&self, origin: Point<Px>, line_height: Px, pane: &mut Pane, each: impl FnMut(&mut Pane, GlyphAt)) {
        let vis = pane.cull_mask();
        self.glyphs_in(vis.top(), vis.bottom(), origin, line_height, pane, each)
    }

    /// 落在 [see_top, see_bottom] 里的各行的字形逐个交给 each；先画它们的底色、下划线、删除线
    fn glyphs_in(&self, see_top: Px, see_bottom: Px, origin: Point<Px>, line_height: Px, pane: &mut Pane, mut each: impl FnMut(&mut Pane, GlyphAt)) {
        let l = &self.shape;
        let baseline = (line_height - l.ascent - l.descent) * 0.5 + l.ascent;
        // 行内底色、下划线、删除线：按装饰段与折行求出各段的 x 范围
        let has_deco = self.inks.iter().any(|r| !r.deco.is_none());
        if has_deco {
            // 线的粗细与离基线的距离按整设备像素取：线落在整像素行上，不糊成两行各一半的灰
            let s = pane.scale_factor().max(0.01);
            let whole = |v: Px| Px((v.0 * s).round() / s);
            let mut at = 0usize;
            for run in &self.inks {
                let (a, b) = (at, at + run.len as usize);
                at = b;
                if run.deco.is_none() {
                    continue;
                }
                for (i, x0, x1) in self.range_rects(a, b) {
                    let top = origin.y + line_height * i as f32;
                    if top > see_bottom || top + line_height < see_top {
                        continue;
                    }
                    let x0 = origin.x + x0;
                    let x1 = origin.x + x1;
                    if let Some(bg) = run.deco.back {
                        pane.draw_slab(Slab::new(pane.snap_rect(Rect::spanning(Point::new(x0, top), Point::new(x1, top + line_height)))).fill(bg));
                    }
                    if let Some(r) = run.deco.rule {
                        let t = whole(r.width.max(Px(1.0))).max(Px(1.0 / s));
                        let off = match r.at {
                            RuleAt::Below => whole(l.descent * 0.4),
                            RuleAt::Through => -whole(l.ascent * 0.3),
                        };
                        let y = pane.baseline_y(top + baseline) + off;
                        pane.draw_slab(Slab::new(pane.snap_rect(Rect::spanning(Point::new(x0, y), Point::new(x1, y + t)))).fill(r.color.unwrap_or(run.color)));
                    }
                }
            }
        }
        // 一段几万字的长文只露出几行：从第一个看得见的行开始走，走过最后一个就停，不必把看不见的字都过一遍
        let row_px = line_height.0.max(1.0);
        let mut row = (((see_top - origin.y).0 / row_px).floor().max(1.0) as usize - 1).min(self.rows.len() - 1);
        let mut run_ix = 0usize;
        let mut run_end = self.inks.first().map_or(usize::MAX, |r| r.len as usize);
        let mut color = self.inks.first().map_or(Hsl::BLACK, |r| r.color);
        for (k, g) in l.stamps.iter().enumerate().skip(self.rows[row].glyph) {
            if self.rows.get(row + 1).is_some_and(|r| r.glyph == k) {
                row += 1;
            }
            while g.byte >= run_end && run_ix + 1 < self.inks.len() {
                run_ix += 1;
                run_end += self.inks[run_ix].len as usize;
                color = self.inks[run_ix].color;
            }
            let top = origin.y + line_height * row as f32;
            if top > see_bottom {
                return;
            }
            if top + line_height < see_top {
                continue;
            }
            let x = origin.x + self.visual_x(k).unwrap_or(g.at.x - self.rows[row].x);
            let at = Point::new(x, top + baseline + g.at.y);
            each(pane, GlyphAt { at, font_id: l.font_of(g), id: g.glyph, font_size: l.size, emoji: g.emoji, color });
        }
    }
}

