//! 回收站：对话记录里删掉的对话先放在这里（见 history_panel.rs），可以恢复；在这里删掉才彻底没了，防止手滑。
//! 点一行选中 / 取消选中，下面一排按钮对选中的恢复、彻底删除，或者清空整个回收站。彻底删除都要点两次

use std::collections::HashSet;

use silky_flat::{block, col, row, ty, Px, Rest, Slab, Skin, Type, Ui};

use super::page_settings::{BACK, BACK_ICON, BACK_TEXT, PAGE};
use super::settings_panel::SettingsPanel;
use crate::data::store::now_ms;
use crate::i18n::{tr, trf};
use crate::view::chat::history_panel::relative_time;
use crate::view::widgets::{ink::*, kit::*};
use crate::view::widgets::icons::{icon_shown, paint_check, Icon};
use crate::view::World;

/// 彻底删除点过一次、等着再点一次的是哪个按钮
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::view) enum Arm {
    Picked,
    All,
}

#[derive(Default)]
pub(in crate::view) struct TrashUi {
    /// 选中的对话
    pub(in crate::view) picked: HashSet<u64>,
    pub(in crate::view) arm: Option<Arm>,
}

impl SettingsPanel {
    /// 点一行：选中或取消
    fn pick_trashed(&mut self, id: u64) {
        let t = &mut self.trash_ui;
        if !t.picked.remove(&id) {
            t.picked.insert(id);
        }
        t.arm = None;
    }

    /// 全选；都选上了时全不选
    fn pick_all_trashed(w: &mut World) {
        let all: HashSet<u64> = w.store.trashed().iter().map(|c| c.id).collect();
        let t = &mut w.settings.trash_ui;
        t.picked = if t.picked == all { HashSet::new() } else { all };
        t.arm = None;
    }

    /// 选中的放回对话记录
    fn restore_picked(w: &mut World) {
        for id in std::mem::take(&mut w.settings.trash_ui.picked) {
            w.store.restore(id);
        }
        w.settings.trash_ui.arm = None;
    }

    /// 彻底删除选中的（头一次只是换成“再点一次彻底删除”）
    fn purge_picked(w: &mut World) {
        let t = &mut w.settings.trash_ui;
        if t.picked.is_empty() {
            return;
        }
        if t.arm != Some(Arm::Picked) {
            t.arm = Some(Arm::Picked);
            return;
        }
        t.arm = None;
        for id in std::mem::take(&mut t.picked) {
            w.store.purge(id);
        }
    }

    /// 清空回收站（同样要点两次）
    fn purge_all_trashed(w: &mut World) {
        let t = &mut w.settings.trash_ui;
        if t.arm != Some(Arm::All) {
            t.arm = Some(Arm::All);
            return;
        }
        *t = TrashUi::default();
        w.store.purge_all();
    }
}

pub(super) fn page(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let t = &w.settings.trash_ui;
    let list = w.store.trashed();
    ui.node(&PAGE, 0, |ui| {
        ui.node(&BACK, 0, |ui| {
            ui.on_press(|w, _| w.settings.close_page());
            if icon_shown(Icon::ChevronLeft) {
                ui.icon(&BACK_ICON, Icon::ChevronLeft as u32, HEAD);
            }
            ui.text(&PLAIN, &BACK_TEXT, tr("回收站"));
        });
        ui.text(&PLAIN, &GUIDE, tr("对话记录里删除的对话先放在这里，可以恢复；在这里彻底删除后就不能恢复了"));
        if list.is_empty() {
            ui.node(&EMPTY, 1, |ui| {
                ui.icon(&EMPTY_ICON, Icon::Trash as u32, LINE);
                ui.text(&PLAIN, &GUIDE, tr("回收站是空的"));
            });
            return;
        }
        let now = now_ms();
        kit.framed(ui, &SELECT, |ui| {
            ui.node(&ROWS, 1, |ui| {
                kit.list_bar(ui, Rest { on_click: true, bounce: true, ..Rest::default() });
                for c in &list {
                    let id = c.id;
                    let on = t.picked.contains(&id);
                    ui.node(&ROW, id, |ui| {
                        ui.cell(8.0);
                        ui.on_press(move |w, _| w.settings.pick_trashed(id));
                        kit.row_selection(ui, on);
                        // 用同一条可反向的过渡驱动蓝底和勾线，快速连点时从当前进度接着画。
                        ui.draw(&TICK[usize::from(on)], 0, |d, pane| {
                            let theme = crate::theme::current_theme();
                            let progress = d.fill.a.clamp(0.0, 1.0);
                            let fill = (progress / 0.72).min(1.0);
                            let check = ((progress - 0.42) / 0.58).clamp(0.0, 1.0);
                            let b = d.exact;
                            if fill < 1.0 {
                                let mut edge = theme.input_bd;
                                edge.a *= 1.0 - fill * fill;
                                pane.draw_slab(Slab::new(b).radii(Px(5.0)).rim(Px(1.5)).rim_color(edge));
                            }
                            if fill > 0.0 {
                                let blue = b.inset(Px(9.0 * (1.0 - fill)));
                                pane.draw_slab(Slab::new(blue).radii(Px(5.0 * fill)).fill(theme.accent));
                                paint_check(pane, b.inset(Px(3.0)).at(), 12.0, theme.user_fg, check);
                            }
                        });
                        ui.node(&LINES, 1, |ui| {
                            ui.text(&PLAIN, &TITLE, &c.shown_title());
                            let sub = trf("{}删除 · {} 条消息", &[&relative_time(c.mark.trashed, now), &c.messages.len()]);
                            ui.text(&PLAIN, &SUB, &sub);
                        });
                    });
                }
            });
        });
        let picked = !t.picked.is_empty();
        let all = t.picked.len() == list.len();
        ui.node(&ACTIONS, 2, |ui| {
            ui.node(&PLAIN, 0, |ui| kit.pill(ui, if all { tr("全不选") } else { tr("全选") }, Act::Idle, |w, _| SettingsPanel::pick_all_trashed(w)));
            ui.node(&PLAIN, 1, |ui| kit.pill(ui, tr("恢复所选"), if picked { Act::Done } else { Act::Idle }, |w, _| SettingsPanel::restore_picked(w)));
            let purge = if t.arm == Some(Arm::Picked) { tr("再点一次彻底删除") } else { tr("彻底删除所选") };
            ui.node(&PLAIN, 2, |ui| kit.pill(ui, purge, Act::Idle, |w, _| SettingsPanel::purge_picked(w)));
            let empty = if t.arm == Some(Arm::All) { tr("再点一次清空") } else { tr("清空回收站") };
            ui.node(&PLAIN, 3, |ui| kit.pill(ui, empty, Act::Idle, |w, _| SettingsPanel::purge_all_trashed(w)));
        });
        if t.arm.is_some() {
            ui.text(&PLAIN, &WARN, tr("彻底删除后不能恢复"));
        }
    });
}

static GUIDE: Type = ty(12.0, MUTED).line(17.0);
static WARN: Type = ty(12.0, DANGER).line(17.0);
static EMPTY: Skin = col().pad_t(32.0).center().gap(12.0);
static EMPTY_ICON: Skin = block().size(30.0, 30.0).fixed();
static ROWS: Skin = col();
static ROW: Skin = row().h(50.0).fixed().pad_xy(12.0, 0.0).center().gap(10.0).pointer();
static TICK: [Skin; 2] = {
    const T: Skin = block().size(18.0, 18.0).fixed().ease(0.32);
    [T.fill(CLEAR), T.fill(WHITE)]
};
static LINES: Skin = col().grow().min_w(0.0).gap(2.0);
static TITLE: Type = ty(12.5, HEAD).medium().ellipsis();
static SUB: Type = ty(11.5, MUTED).ellipsis();
static ACTIONS: Skin = row().wrap().gap(8.0);
