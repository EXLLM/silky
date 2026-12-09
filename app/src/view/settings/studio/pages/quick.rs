//! 快捷回复：输入框上方的一排按钮（SillyTavern 的 Quick Replies），以及斜杠命令的说明。

use silky_flat::{Fx, Ui};

use crate::ai::slash::HELP;
use crate::i18n::tr;
use crate::view::widgets::kit::{Act, Kit};
use crate::view::settings::studio::parts::*;
use crate::view::settings::studio::Studio;
use crate::view::World;

use super::*;

fn pick_quick(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(move |t| t.quick = id, &w.store);
}

pub(super) fn quick(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let q = &w.store.settings.quick;
    let items: Vec<(u64, String)> = q.items.iter().map(|x| (x.id, x.label.clone())).collect();
    card(kit, ui, 0, |ui| {
        kit.switch_row(ui, 0, tr("在输入框上方显示"), tr("点一下就发出去；以斜杠开头的是命令，比如 /impersonate、/regenerate"), q.on, |w, _| {
            Studio::update(&mut w.store, |st| st.quick.on = !st.quick.on)
        });
        item_chips(kit, ui, &items, s.quick, pick_quick, tr("新建快捷回复"), |w, _| w.studio.add_quick(&mut w.store));
        ui.node(&BUTTON_ROW, 1, |ui| pill(kit, ui, 0, tr("加上常用的（代写、重新生成）"), Act::Idle, |w, _| w.studio.add_common_quick(&mut w.store)));
    });
    if let Some(x) = q.items.iter().find(|x| x.id == s.quick) {
        let (id, insert) = (x.id, x.insert);
        detail(s, ui, 1, id, |ui| {
            card(kit, ui, 1, |ui| {
                labeled(ui, tr("按钮上的字"), |ui| kit.field(ui, 0, &s.name, tr("留空用内容的开头"), get_name, commit_on));
                labeled(ui, tr("内容：一句话，或者斜杠命令（几条用 | 连起来）"), |ui| area(ui, &s.body, "/impersonate", false, get_body, &s.body_scroll, commit_on));
                kit.switch_row(ui, 2, tr("放进输入框，不直接发"), tr("只对普通的话有用；命令总是直接执行"), insert, move |w, _| {
                    Studio::update(&mut w.store, move |st| {
                        if let Some(q) = st.quick.items.iter_mut().find(|q| q.id == id) {
                            q.insert = !q.insert;
                        }
                    })
                });
                ui.node(&BUTTON_ROW, 3, |ui| {
                    act_pill(kit, ui, s, &format!("quick-delete-{id}"), tr("删除"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                        Studio::act(w, format!("quick-delete-{id}"), fx, move |w, _| w.studio.delete_quick(id, &mut w.store));
                    });
                });
            });
        });
    }
    card(kit, ui, 2, |ui| {
        title(ui, tr("斜杠命令"));
        hint(ui, tr("在输入框里直接打也行。参数里可以写宏（{{user}}、{{getvar::名字}}……），前一条命令的结果是 {{pipe}}"));
        for (i, (cmd, what)) in HELP.iter().enumerate() {
            ui.node(&ROW_SPACE, i as u64, |ui| hint(ui, &format!("{cmd}　{}", tr(what))));
        }
    });
}
