//! 自绘用的块、阴影与字形：圆角矩形（可描边、可渐变）、它外面的阴影，一个要画的字形。

use crate::typeset::{FontId, GlyphId};
use crate::{geometry::*, Fill, Hsl};

/// 要画的一个字形。ink 为 None 是彩色字形（emoji）：不吃颜色，只随元素不透明度淡入淡出
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub font: FontId,
    pub id: GlyphId,
    pub size: Px,
    pub ink: Option<Hsl>,
}

/// 一块圆角矩形：填充、圆角、描边（rim）
#[derive(Clone, Debug)]
pub struct Slab {
    pub rect: Rect<Px>,
    pub radii: Radii<Px>,
    pub fill: Fill,
    /// 四边描边的宽度
    pub rim: Insets<Px>,
    pub rim_color: Hsl,
}

impl Slab {
    /// 盖住 rect 的一块，透明、没有圆角和描边
    pub fn new(rect: impl Into<Rect<Px>>) -> Self {
        Slab { rect: rect.into(), radii: Radii::default(), fill: Fill::default(), rim: Insets::default(), rim_color: Hsl::CLEAR }
    }
    pub fn radii(mut self, r: impl Into<Radii<Px>>) -> Self {
        self.radii = r.into();
        self
    }
    pub fn rim(mut self, w: impl Into<Insets<Px>>) -> Self {
        self.rim = w.into();
        self
    }
    pub fn rim_color(mut self, c: impl Into<Hsl>) -> Self {
        self.rim_color = c.into();
        self
    }
    pub fn fill(mut self, f: impl Into<Fill>) -> Self {
        self.fill = f.into();
        self
    }
}

impl From<Px> for Insets<Px> {
    fn from(v: Px) -> Self {
        Insets::all(v)
    }
}


/// 块外面的一层阴影，自绘时直接给颜色。样式里的阴影是 style::Shadow（调色板下标，跟着主题重算）；
/// Pane 手里没有调色板，所以两者分开，字段保持一致
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Shade {
    pub color: Hsl,
    pub dx: Px,
    pub dy: Px,
    /// 高斯的 σ
    pub blur: Px,
    /// 先把块向外扩多少再模糊
    pub spread: Px,
}
