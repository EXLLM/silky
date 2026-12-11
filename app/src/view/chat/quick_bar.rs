//! 输入框上方的快捷回复（SillyTavern 的 Quick Replies）：一排小按钮，点了发出去、执行命令或放进输入框（见 slash.rs 的 run_quick）。
//! 下面还有一行字：斜杠命令的结果（/echo、/help）与出错的原因

use silky_flat::*;

use crate::data::store::QuickSettings;
use crate::theme::Theme;
use crate::util::mix;
use crate::view::widgets::ink::{ACCENT, TEXT};
use crate::view::widgets::kit::PLAIN;
use crate::view::World;

/// 那一排与那一行字。blur：抽屉开着时的虚化；editing：正在编辑消息时不显示按钮
pub(super) fn write(blur: f32, editing: bool, quick: &QuickSettings, note: Option<&Str>, theme: &Theme, ui: &mut Ui<World>) {
    let items: Vec<(usize, &str)> = if quick.on && !editing {
        quick
            .items
            .iter()
            .enumerate()
            .filter(|(_, q)| !q.text.trim().is_empty())
            .map(|(i, q)| (i, if q.label.trim().is_empty() { q.text.trim() } else { q.label.trim() }))
            .collect()
    } else {
        Vec::new()
    };
    ui.fold(&FOLD, 6, !items.is_empty() || note.is_some(), |ui| {
        ui.node(&SLOT, 0, |ui| {
            ui.opacity(1.0 - blur);
            if !items.is_empty() {
                let (bg, ink) = (ui.ink(mix(theme.panel, theme.accent, 0.1)), ui.ink(theme.accent));
                let pill = ui.styled(PILL.fill(bg));
                ui.node(&ROW, 0, |ui| {
                    for (i, label) in items {
                        ui.node(pill, i as u64, |ui| {
                            ui.cell(PILL_H * 0.5);
                            ui.keeps_focus();
                            ui.on_press(move |w, fx| w.run_quick(i, fx));
                            ui.text_ink(&PLAIN, &LABEL, label, ink);
                        });
                    }
                });
            }
            if let Some(n) = note {
                let muted = ui.ink(theme.muted);
                ui.node(&NOTE, 1, |ui| ui.text_ink(&PLAIN, &NOTE_TEXT, n, muted));
            }
        });
    });
}

const PILL_H: f32 = 24.0;
const EASE: Curve = Curve::new(super::input_view::EDIT_BAR_EASE.x1, super::input_view::EDIT_BAR_EASE.y1, super::input_view::EDIT_BAR_EASE.x2, super::input_view::EDIT_BAR_EASE.y2);
static FOLD: Skin = block().hidden().smooth_on(0.5, EASE).snapped().clear();
static SLOT: Skin = col().w_full().gap(4.0).pad_b(8.0);
static ROW: Skin = row().wrap().gap(6.0);
static PILL: Skin = row().h(PILL_H).pad_xy(10.0, 0.0).center().round(PILL_H * 0.5).pointer();
static LABEL: Type = ty(12.5, ACCENT).line(16.0).medium();
static NOTE: Skin = block().w_full().appear();
static NOTE_TEXT: Type = ty(12.0, TEXT).line(17.0);
