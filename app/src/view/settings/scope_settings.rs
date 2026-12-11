//! 设置里的“角色与项目”：选一个项目，对话列表只看它的对话、新对话归到它里面；点一个角色就和 TA 开始新对话。
//! 原来在对话抽屉顶上的两排芯片搬到这里。新建、改名、删除在 AI 工作台里做，这里的“管理”直接跳过去

use silky_flat::*;
use silky_flat::{row, Skin, Ui};

use super::settings_panel::SettingsPanel;
use super::studio::Tab;
use crate::data::store::Store;
use crate::i18n::tr;
use crate::view::widgets::kit::*;
use crate::view::World;
use crate::view::widgets::icons::Icon;

impl SettingsPanel {
    /// 选项目：列表与新对话跟着它走（再点别的项目、或选“全部对话”换掉）
    fn scope_pick_project(id: u64, store: &mut Store, fx: &mut Fx<World>) {
        store.update_settings(|st| st.current_project = id);
        store.set_scope(id);
        fx.later(|w, fx| w.scope_changed(fx));
    }

    /// 点一个角色：和 TA 开始新对话。再点一次已选中的角色取消
    fn scope_pick_character(id: u64, store: &mut Store, fx: &mut Fx<World>) {
        let was = store.settings.current_character;
        let next = if was == id { 0 } else { id };
        store.update_settings(|st| (st.current_character, st.current_group) = (next, 0));
        fx.later(|w, fx| w.new_chat(fx));
    }

    /// 点一个群：开一个新群聊。再点一次已选中的群取消
    fn scope_pick_group(id: u64, store: &mut Store, fx: &mut Fx<World>) {
        if store.settings.current_group == id {
            store.update_settings(|st| st.current_group = 0);
        } else {
            store.update_settings(|st| st.start_with_group(id));
        }
        fx.later(|w, fx| w.new_chat(fx));
    }
}

/// 角色与项目：两排芯片，点哪个哪个就选中
pub(super) fn scope_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let s = &w.store.settings;
    let project = s.project(s.current_project).map_or(0, |p| p.id);
    let character = s.character(s.current_character).map_or(0, |c| c.id);
    let group = s.group(s.current_group).map_or(0, |g| g.id);
    kit.card(ui, |ui| {
        kit.section(ui, Icon::Folder, tr("项目"));
        ui.text(&PLAIN, &GUIDE, tr("项目决定对话列表里看哪些对话、新对话归到哪里；各对话的总结在同一个项目里互相看得到"));
        let at = if project == 0 { Some(0) } else { s.projects.iter().position(|x| x.id == project).map(|k| k + 1) };
        kit.chips(ui, &PICKS, 0, at, |ui| {
            kit.chip(ui, 0, tr("全部对话"), project == 0, |w, fx| SettingsPanel::scope_pick_project(0, &mut w.store, fx));
            for x in &s.projects {
                let id = x.id;
                kit.chip(ui, id, &x.name, id == project, move |w, fx| SettingsPanel::scope_pick_project(id, &mut w.store, fx));
            }
            kit.chip(ui, 0, tr("管理项目"), false, |_, fx| fx.later(|w, fx| w.open_studio(Tab::Projects, fx)));
        });
        kit.section(ui, Icon::User, tr("角色"));
        ui.text(&PLAIN, &GUIDE, tr("点一个角色就和 TA 开始新对话，再点已选中的那个则取消选中"));
        kit.chips(ui, &PICKS, 1, s.characters.iter().position(|c| c.id == character), |ui| {
            for c in &s.characters {
                let id = c.id;
                let label = if c.name.trim().is_empty() { tr("未命名") } else { &c.name };
                kit.chip(ui, id, label, id == character, move |w, fx| SettingsPanel::scope_pick_character(id, &mut w.store, fx));
            }
            kit.chip(ui, 0, tr("管理角色"), false, |_, fx| fx.later(|w, fx| w.open_studio(Tab::Characters, fx)));
        });
        if s.characters.is_empty() {
            ui.text(&PLAIN, &GUIDE, tr("还没有角色卡：点“管理角色”在 AI 工作台里建一张"));
        }
        kit.section(ui, Icon::User, tr("群聊"));
        ui.text(&PLAIN, &GUIDE, tr("点一个群就开始新的群聊：群里的每张角色卡各是一个 AI，自己决定说不说话"));
        kit.chips(ui, &PICKS, 2, s.groups.iter().position(|g| g.id == group), |ui| {
            for g in &s.groups {
                let id = g.id;
                let label = if g.name.trim().is_empty() { tr("未命名") } else { &g.name };
                kit.chip(ui, id, label, id == group, move |w, fx| SettingsPanel::scope_pick_group(id, &mut w.store, fx));
            }
            kit.chip(ui, 0, tr("管理群聊"), false, |_, fx| fx.later(|w, fx| w.open_studio(Tab::Groups, fx)));
        });
    });
}

static PICKS: Skin = row().wrap().gap(6.0);
