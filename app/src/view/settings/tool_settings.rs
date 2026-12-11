//! 页面自定义里的“工具格式”卡片：每个工具一行，单独的开关，开头和结尾的写法都可以改（见 tools.rs）。
//! 只保存与默认不同的工具，留空的写法回到默认。更改即时写入 Store，下一次请求生效

use std::collections::BTreeMap;

use silky_flat::{block, col, row, Edit, Skin, Ui};

use super::settings_panel::SettingsPanel;
use crate::ai::tools::{Spec, SPECS};
use crate::data::store::{Settings, Store, ToolTags};
use crate::i18n::tr;
use crate::view::widgets::kit::*;
use crate::view::World;
use crate::view::widgets::icons::Icon;

struct ToolRow {
    start: Edit,
    /// 一次性工具没有结尾
    end: Option<Edit>,
}

impl ToolRow {
    /// 第 0 个是开头，第 1 个是结尾
    fn edit(&mut self, k: usize) -> Option<&mut Edit> {
        if k == 0 { Some(&mut self.start) } else { self.end.as_mut() }
    }
}

pub(crate) struct ToolUi {
    rows: Vec<ToolRow>,
    /// 工具调用这一块是否展开
    pub(in crate::view) open: bool,
}

impl ToolUi {
    pub(crate) fn new(custom: &BTreeMap<String, ToolTags>) -> Self {
        let field = |default: &str, own: Option<&str>| {
            let text = own.map_or("", str::trim);
            Edit::line(if text.is_empty() { default } else { text })
        };
        let rows = SPECS
            .iter()
            .map(|spec| {
                let own = custom.get(spec.key);
                ToolRow {
                    start: field(spec.start, own.map(|o| o.start.as_str())),
                    end: (!spec.end.is_empty()).then(|| field(spec.end, own.map(|o| o.end.as_str()))),
                }
            })
            .collect();
        Self { rows, open: false }
    }
}

/// 设置里记的样子：只记改过的工具
fn entry(spec: &Spec, off: bool, start: &str, end: &str) -> Option<ToolTags> {
    let own = |text: &str, default: &str| {
        let text = text.trim();
        if text == default { String::new() } else { text.to_owned() }
    };
    let tags = ToolTags { off, start: own(start, spec.start), end: own(end, spec.end) };
    (tags != ToolTags::default()).then_some(tags)
}

impl SettingsPanel {
    fn save_tool_tags(&mut self, store: &mut Store) {
        let off = |key: &str| store.settings.tool_format.get(key).is_some_and(|o| o.off);
        let format: BTreeMap<String, ToolTags> = SPECS
            .iter()
            .zip(&self.tool_ui.rows)
            .filter_map(|(spec, row)| {
                let end = row.end.as_ref().map_or("", |f| &*f.text);
                Some((spec.key.to_owned(), entry(spec, off(spec.key), &row.start.text, end)?))
            })
            .collect();
        store.update_settings(|st| st.tool_format = format);
    }

    fn toggle_tool(&mut self, i: usize, store: &mut Store) {
        let spec = &SPECS[i];
        let row = &self.tool_ui.rows[i];
        let end = row.end.as_ref().map_or("", |f| &*f.text);
        let was_off = store.settings.tool_format.get(spec.key).is_some_and(|o| o.off);
        let tags = entry(spec, !was_off, &row.start.text, end);
        store.update_settings(|st| match tags {
            Some(t) => {
                st.tool_format.insert(spec.key.to_owned(), t);
            }
            None => {
                st.tool_format.remove(spec.key);
            }
        });
    }

    fn reset_tools(&mut self, store: &mut Store) {
        for (spec, row) in SPECS.iter().zip(&mut self.tool_ui.rows) {
            row.start.put(spec.start);
            if let Some(end) = &mut row.end {
                end.put(spec.end);
            }
        }
        store.update_settings(|st| st.tool_format.clear());
    }

    fn toggle_tool_calls(store: &mut Store) {
        store.update_settings(|st| st.tool_calls = !st.tool_calls);
    }
}

/// 设置里单独的一块：点标题展开，里面是工具格式；右边是工具调用的总开关
pub(super) fn tool_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let (p, s) = (&w.settings, &w.store.settings);
    let open = p.tool_ui.open;
    kit.card(ui, |ui| {
        ui.node(&HEADER, 0, |ui| {
            ui.node(&TITLE, 0, |ui| {
                ui.on_press(|w, _| w.settings.tool_ui.open = !w.settings.tool_ui.open);
                kit.section(ui, Icon::Spark, tr("工具调用"));
                kit.chevron(ui, open);
            });
            kit.toggle(ui, s.tool_calls, |w, _| SettingsPanel::toggle_tool_calls(&mut w.store));
        });
        ui.text(&PLAIN, &GUIDE, tr("告诉 AI 可以等待、不回消息、发多条消息、提醒自己，在视觉小说里还能调度人物。关掉后标记不执行，提示词里也不提这些工具（默认关闭）"));
        ui.fold(&FOLD, 0, open, |ui| ui.node(&FOLDED, 0, |ui| kit.panel(ui, &CARD_LOOSE, |ui| tools(p, s, ui, kit))));
    });
}

/// 工具格式：每个工具一行
fn tools(p: &SettingsPanel, s: &Settings, ui: &mut Ui<World>, kit: &Kit) {
    kit.section(ui, Icon::Edit, tr("工具格式"));
    ui.text(&PLAIN, &GUIDE, tr("AI 写哪种标记才算调用工具，改了以后提示词和之前对话的上下文也跟着换成新写法。留空回到默认。总开关是上面的“工具调用”"));
    for (i, (spec, row)) in SPECS.iter().zip(&p.tool_ui.rows).enumerate() {
        let on = !s.tool_format.get(spec.key).is_some_and(|o| o.off);
        ui.node(&TOOL, i as u64, |ui| {
            ui.node(&TOOL_HEAD, 0, |ui| {
                ui.node(&TOOL_NAMES, 0, |ui| {
                    ui.text(&PLAIN, &ITEM, spec.title);
                    ui.text(&PLAIN, &HINT, spec.hint);
                });
                kit.toggle(ui, on, move |w, _| w.settings.toggle_tool(i, &mut w.store));
            });
            // 开头、结尾的输入框跟着开关展开、收起
            ui.fold(&TOOL_FOLD, 0, on, |ui| {
                ui.node(&TOOL_FOLDED, 0, |ui| {
                    let start = if row.end.is_some() { tr("开头") } else { tr("标记") };
                    let fields = std::iter::once((start, &row.start, spec.start)).chain(row.end.as_ref().map(|f| (tr("结尾"), f, spec.end)));
                    for (k, (label, f, hint)) in fields.enumerate() {
                        ui.node(&TOOL_FIELD, k as u64, |ui| {
                            ui.text(&PLAIN, &SUB, label);
                            kit.field(ui, 0, f, hint, move |w: &mut World| w.settings.tool_ui.rows[i].edit(k), |ui| ui.on_change(|w, _| w.settings.save_tool_tags(&mut w.store)));
                        });
                    }
                });
            });
        });
    }
    let (label, act) = p.resets.act("tool-reset");
    kit.pop_pill_line(ui, 0, !s.tool_format.is_empty() || p.resets.shown("tool-reset"), 16, label, act, |w, fx| {
        super::reset_act::reset(w, super::reset_act::settings_home, "tool-reset", fx, |w, _| w.settings.reset_tools(&mut w.store))
    });
}

static HEADER: Skin = row().center().between().h(26.0);
static TITLE: Skin = row().center().gap(6.0).pointer();
static TOOL: Skin = col().gap(8.0);
static TOOL_HEAD: Skin = row().center().between().gap(14.0);
static TOOL_NAMES: Skin = col().grow().min_w(0.0).gap(3.0);
static TOOL_FOLD: Skin = block().margin_t(-8.0).smooth();
static TOOL_FOLDED: Skin = col().gap(8.0).pad_t(8.0);
static TOOL_FIELD: Skin = col().gap(4.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_are_kept() {
        let spec = &SPECS[0];
        assert_eq!(entry(spec, false, spec.start, spec.end), None);
        assert_eq!(entry(spec, false, &format!(" {} ", spec.start), spec.end), None, "前后的空格不算改动");
        let t = entry(spec, false, "[等]", spec.end).unwrap();
        assert_eq!((t.start.as_str(), t.end.as_str(), t.off), ("[等]", "", false));
        assert!(entry(spec, true, spec.start, spec.end).unwrap().off);
        // 留空：记下空的等于默认
        assert_eq!(entry(spec, false, "", ""), None);
    }
}
