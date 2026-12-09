//! 样式：消息列表用到的各种 Skin 与载入动画的曲线。

use silky_flat::ease::Curve;
use silky_flat::{block, col, row, ty, Skin, Type, ANY, ROUND};

use crate::consts::*;
use crate::text::message::BOX_PAD;
use crate::view::chat::msg_actions::{PILL_H, PILL_TOP};
use crate::view::widgets::ink::{ACCENT, MUTED};

use super::*;

/// 加载动画的曲线与时长（见 CharRiseConfig::loading）：不透明度比位置先到
pub(super) const LOAD: Curve = Curve::new(0.25, 0.8, 0.35, 1.0);
pub(super) const LOAD_SEC: f32 = 0.6;
pub(super) const LOAD_FADE_SEC: f32 = LOAD_SEC * 0.55;

pub(super) static PLAIN: Skin = block();
pub(super) static COVER: Skin = silky_flat::cover();
pub(super) static AREA: Skin = block().full().hidden_y();
pub(super) static LIST_VIEW: Skin = {
    let mut s = block().full().scrolls();
    s.tall_clip = true;
    s
};
pub(super) static LIST: Skin = col().w_full().pad_xy(PAD_PX, PAD_PX).pad_t(TOP_BAR_H + PAD_PX - GAP_PX);
pub(super) static MEASURE: Skin = block().pin(MEASURE_Y, PAD_PX, ANY, PAD_PX);
pub(super) const MESSAGE: Skin = col().w_full().fixed().whole().quiet();
pub(super) static MESSAGE_ROW: Skin = MESSAGE.margin_t(GAP_PX);
/// 页面缩放重新分行时：高度用弹簧跟着内容，多出、少掉的那一行平滑伸缩，后面的消息跟着平滑地挪（见 Sheet::smooth）
pub(super) static MESSAGE_ROW_SMOOTH: Skin = MESSAGE_ROW.springs(REWRAP_OMEGA);
/// 与回复框的尺寸弹簧一样快（见 BoxAnim）
const REWRAP_OMEGA: f32 = 26.0;
/// 回复靠左、提问靠右；收起时这一行让出高度（头像那一行不动），框才能跟着收
pub(super) static BODY_COL: [[Skin; 2]; 2] = {
    const L: Skin = col().w_full().start();
    const R: Skin = col().w_full().trail();
    [[L, L.grow().min_h(0.0)], [R, R.grow().min_h(0.0)]]
};
pub(super) static TOOL_SHIFT: Skin = block().w_full().fixed();
/// 气泡的两层（淡入、升起）：平时、收起中；已经知道什么时候入场、还不知道
pub(super) static RISING: [[[Skin; 2]; 2]; 2] = {
    const A: Skin = block().max_full();
    const B: Skin = block();
    const AC: Skin = A.h_full().min_h(0.0);
    const BC: Skin = B.h_full();
    [
        [[A.slide(LOAD_FADE_SEC, LOAD), B.slide(LOAD_SEC, LOAD)], [A, B]],
        [[AC.slide(LOAD_FADE_SEC, LOAD), BC.slide(LOAD_SEC, LOAD)], [AC, BC]],
    ]
};
pub(super) static FADING: [Skin; 2] = {
    const C: Skin = silky_flat::cover();
    [C.slide(LOAD_FADE_SEC, LOAD), C]
};
/// 回复对话框入场时升起的那层：框的底（叠在 FADING 里）、正文（按宽窄）。同提问气泡的 RISING
pub(super) static LIFTING: [Skin; 2] = {
    const C: Skin = silky_flat::cover();
    [C.slide(LOAD_SEC, LOAD), C]
};
pub(super) static LIFT: [[Skin; 2]; 2] = {
    const N: Skin = block().fixed().max_full();
    const W: Skin = block().fixed().w_full();
    [[N.slide(LOAD_SEC, LOAD), N], [W.slide(LOAD_SEC, LOAD), W]]
};
pub(super) static BUBBLE: [Skin; 2] = {
    const B: Skin = block().pad_xy(16.0, 12.0).round(16.0).hazy();
    [B, B.h_full().hidden()]
};
pub(super) static PANEL: [Skin; 2] = {
    const P: Skin = col().fixed().min_w(BOX_MIN_W).max_full().pad_xy(BOX_PAD.0, BOX_PAD.1).start().hazy();
    [P, P.w_full()]
};
pub(super) static BARE: [Skin; 2] = {
    const P: Skin = col().fixed().max_full().pad_xy(0.0, 4.0).start();
    [P, P.w_full()]
};
pub(super) static WAITING: Skin = block().h(LINE_HEIGHT).max_full();
pub(super) static BODY_BOX: [Skin; 2] = [block().max_full(), block().w_full()];

pub(super) static NOTE_FOLD: Skin = block().fixed().smooth();
pub(super) static SOURCES_FOLD: Skin = block().fixed().smooth_natural();
pub(super) static NOTE: [Skin; 2] = {
    const N: Skin = row().center().gap(6.0).margin_b(6.0);
    [N, N.pointer()]
};
pub(super) static APPEARS: Skin = block().appear();
pub(super) static NOTE_ICON: Skin = block().size(13.0, 13.0).fixed();
pub(super) static NOTE_TURN: Skin = block().size(12.0, 12.0).fixed();
pub(super) static NOTE_TEXT: [Type; 2] = {
    const T: Type = ty(12.0, MUTED).line(16.0);
    [T, T.ink(ACCENT)]
};

pub(super) static STARTER: Skin = block().pin(PILL_TOP, ANY, ANY, 0.0).w_full().h(PILL_H);
pub(super) static ACTION: [Skin; 2] = {
    const A: Skin = row().h(ACTION_H).pad_xy(BTN_PAD, 0.0).center().round(ROUND);
    [A, A.pointer()]
};
pub(super) static ACTION_LABEL: Skin = block().ease(silky_flat::fx::TRANSITION);

pub(super) static ATTACHED: [Skin; 2] = [col().gap(6.0).start().margin_t(8.0), col().gap(6.0).trail().margin_b(6.0)];
pub(super) static ATTACH_ROW: [Skin; 2] = {
    const R: Skin = row().wrap().gap(6.0);
    [R, R.end()]
};
pub(super) static ATTACH: [Skin; 2] = [block(), block().pointer()];

#[cfg(test)]
mod tests {
    use super::*;
    use silky_flat::rise::CharRiseConfig;

    /// 样式里写死的曲线、时长就是加载动画的
    #[test]
    pub(super) fn surfaces_enter_like_the_loading_text() {
        let cfg = CharRiseConfig::loading();
        assert_eq!((LOAD.x1, LOAD.y1, LOAD.x2, LOAD.y2), (cfg.easing.x1, cfg.easing.y1, cfg.easing.x2, cfg.easing.y2));
        assert_eq!((LOAD_SEC, LOAD_FADE_SEC), (cfg.duration, cfg.duration * cfg.opacity_stop));
        assert_eq!(cfg.opacity_at(0.0), 0.0);
    }
}
