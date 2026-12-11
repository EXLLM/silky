//! 对话输入框的光标绘制。

use silky_flat::*;

use crate::consts::CARET_W;

/// 一根光标细线
pub(crate) fn paint_bar(pane: &mut Pane, at: Point<Px>, line_h: Px, color: Hsl) {
    pane.draw_slab(Slab::new(caret_bounds(at, line_h)).fill(color).radii(Radii::all(Px(CARET_W * 0.5))));
}

fn caret_bounds(at: Point<Px>, line_h: Px) -> Rect<Px> {
    Rect::new(at, Size::new(Px(CARET_W), line_h))
}
