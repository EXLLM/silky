//! 写进提示词的内容：世界树、全局记忆、上下文总结、我的信息。

use silky_flat::{row, Rest, Ui};

use crate::ai::prompt;
use crate::data::store::{KeyLogic, MemoryItem, PresetRole, Settings};
use crate::i18n::{tr, trf};
use crate::view::widgets::kit::{Act, Kit, FOLDED_14, PLAIN};
use crate::view::settings::studio::parts::*;
use crate::view::settings::studio::roleplay::{pick_persona, set_note_role};
use crate::view::settings::studio::Studio;
use crate::view::World;

use super::*;

pub(super) fn world(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let selected = s.world;
    let rows = prompt::world_rows(&st.world);
    let at = rows.iter().position(|(_, e)| e.id == selected);
    card(kit, ui, 0, |ui| {
        title(ui, tr("世界树"));
        hint(ui, tr("对话里提到关键词时注入这个节点的内容，连同它的所有上级节点；关掉一个节点，它的子树也不生效"));
        ui.node(&LIST, 0, |ui| {
            kit.list_bar(ui, Rest { on_click: true, ..Rest::default() });
            kit.list_mark(ui, Rest { at, ..Rest::default() });
            for (depth, e) in &rows {
                let id = e.id;
                let label = name_or(&e.name, tr("未命名"));
                let tag = if e.off {
                    tr("已关闭").to_owned()
                } else if e.constant {
                    tr("常驻").to_owned()
                } else {
                    e.keys.clone()
                };
                let line = ui.styled(row().min_h(32.0).pad_l(10.0 + *depth as f32 * TREE_INDENT).pad_r(10.0).gap(10.0).center().round(6.0).pointer());
                // 刚加的节点从上往下展开出来
                let open = born_open(s, ui, id);
                ui.fold(&ROW_FOLD, id, open, |ui| {
                    ui.node(line, 0, |ui| {
                        ui.cell(6.0);
                        ui.on_press(move |w, _| w.studio.pick_item(move |t| t.world = id, &w.store));
                        ui.node(&ROW_FILL, 0, |ui| ui.text(&PLAIN, &TREE_LABEL, &label));
                        ui.node(&ROW_FILL, 1, |ui| ui.text(&PLAIN, &TREE_TAG, &tag));
                    });
                });
            }
        });
        ui.node(&BUTTON_ROW, 1, |ui| {
            act_pill(kit, ui, s, "world-add", tr("添加根节点"), tr("正在添加…"), tr("已添加"), |w, fx| {
                Studio::act(w, "world-add", fx, |w, _| w.studio.add_world(0, &mut w.store))
            });
            if selected != 0 {
                act_pill(kit, ui, s, "world-add-child", tr("添加子节点"), tr("正在添加…"), tr("已添加"), move |w, fx| {
                    Studio::act(w, "world-add-child", fx, move |w, _| w.studio.add_world(selected, &mut w.store));
                });
            }
        });
    });
    if let Some(e) = st.world.iter().find(|e| e.id == selected) {
        let (id, off, constant) = (e.id, e.off, e.constant);
        let (logic, deep, role, bound, case_sensitive, whole_word) = (e.logic, e.depth.is_some(), e.role, e.character, e.case_sensitive, e.whole_word);
        card(kit, ui, 1, |ui| {
            labeled(ui, tr("名称"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on));
            labeled(ui, tr("关键词"), |ui| kit.field(ui, 0, &s.keys, tr("关键词，用逗号或顿号隔开"), get_keys, commit_on));
            labeled(ui, tr("次要关键词：关键词提到之后再看它们，留空不看"), |ui| kit.field(ui, 0, &s.keys2, tr("次要关键词，用逗号或顿号隔开"), get_keys2, commit_on));
            if !e.keys2.trim().is_empty() {
                let labels = [tr("提到任意一个"), tr("没有全部提到"), tr("一个都没提到"), tr("全部提到")];
                chip_row(kit, ui, KeyLogic::ALL.iter().position(|l| *l == logic), |ui| {
                    for (i, (l, label)) in KeyLogic::ALL.into_iter().zip(labels).enumerate() {
                        kit.chip(ui, i as u64, label, l == logic, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.logic = l)));
                    }
                });
            }
            labeled(ui, tr("内容"), |ui| area(ui, &s.body, tr("写在这里…"), false, get_body, &s.body_scroll, commit_on));
            labeled(ui, tr("位置"), |ui| {
                chip_row(kit, ui, Some(usize::from(deep)), |ui| {
                    for (i, label) in [tr("和世界设定放在一起"), tr("插进对话")].into_iter().enumerate() {
                        kit.chip(ui, i as u64, label, deep == (i == 1), move |w, _| set_world_depth(w, id, i == 1));
                    }
                });
            });
            if deep {
                labeled(ui, tr("深度（后面还有几条消息，0 是最末尾）"), |ui| kit.field(ui, 0, &s.depth, "4", get_depth, commit_on));
                role_chips(kit, ui, role, set_world_role);
            }
            labeled(ui, tr("触发的概率（百分比，留空是 100）"), |ui| kit.field(ui, 0, &s.chance, "100", get_chance, commit_on));
            labeled(ui, tr("只在和谁的对话里生效（连同子节点）"), |ui| {
                let at = if bound == 0 { Some(0) } else { st.characters.iter().position(|c| c.id == bound).map(|k| k + 1) };
                chip_row(kit, ui, at, |ui| {
                    kit.chip(ui, 0, tr("所有对话"), bound == 0, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.character = 0)));
                    for c in &st.characters {
                        let cid = c.id;
                        kit.chip(ui, cid, &name_or(&c.name, tr("未命名")), bound == cid, move |w, _| {
                            Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.character = cid))
                        });
                    }
                });
            });
            ui.node(&SPEC, 5, |ui| {
                let nums = [(tr("扫描深度（留空跟着下面的设置）"), ""), (tr("粘滞（触发后再留几条消息）"), "0"), (tr("冷却（之后几条消息内不触发）"), "0"), (tr("延迟（对话满几条才触发）"), "0")];
                for (i, (label, hint)) in nums.into_iter().enumerate() {
                    ui.node(&FIELD_W, i as u64, |ui| labeled(ui, label, |ui| kit.field(ui, 0, &s.wnum[i], hint, get_wnum(i), commit_on)));
                }
            });
            ui.node(&SPEC, 6, |ui| {
                ui.node(&FIELD_W, 0, |ui| labeled(ui, tr("分组（同一组一次只注入一个）"), |ui| kit.field(ui, 0, &s.wgroup, tr("留空不分组"), get_wgroup, commit_on)));
                if !e.group.trim().is_empty() {
                    ui.node(&FIELD_W, 1, |ui| labeled(ui, tr("分组权重"), |ui| kit.field(ui, 0, &s.wnum[4], "100", get_wnum(4), commit_on)));
                }
            });
            let (no_recurse, stop_recurse, ignore_budget, group_override) = (e.no_recurse, e.stop_recurse, e.ignore_budget, e.group_override);
            ui.node(&TOGGLE_ROW, 7, |ui| {
                ui.text(&PLAIN, &ROW_TEXT, tr("不被递归触发"));
                kit.toggle(ui, no_recurse, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.no_recurse = !e.no_recurse)));
                ui.text(&PLAIN, &ROW_TEXT, tr("不往下递归"));
                kit.toggle(ui, stop_recurse, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.stop_recurse = !e.stop_recurse)));
            });
            ui.node(&TOGGLE_ROW, 8, |ui| {
                ui.text(&PLAIN, &ROW_TEXT, tr("不占预算"));
                kit.toggle(ui, ignore_budget, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.ignore_budget = !e.ignore_budget)));
                ui.text(&PLAIN, &ROW_TEXT, tr("组里优先"));
                kit.toggle(ui, group_override, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.group_override = !e.group_override)));
            });
            ui.node(&TOGGLE_ROW, 3, |ui| {
                ui.text(&PLAIN, &ROW_TEXT, tr("区分大小写"));
                kit.toggle(ui, case_sensitive, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.case_sensitive = !e.case_sensitive)));
                ui.text(&PLAIN, &ROW_TEXT, tr("全词匹配"));
                kit.toggle(ui, whole_word, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.whole_word = !e.whole_word)));
            });
            ui.node(&TOGGLE_ROW, 2, |ui| {
                ui.text(&PLAIN, &ROW_TEXT, tr("启用"));
                kit.toggle(ui, !off, move |w, _| Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.off = !e.off)));
                ui.text(&PLAIN, &ROW_TEXT, tr("常驻"));
                kit.toggle(ui, constant, move |w, _| {
                    Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.constant = !e.constant))
                });
                act_pill(kit, ui, s, &format!("world-delete-{id}"), tr("删除"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                    Studio::act(w, format!("world-delete-{id}"), fx, move |w, _| w.studio.delete_world(id, &mut w.store));
                });
            });
        });
    }
    world_options(w, kit, ui);
}

/// 世界树的全局设置：扫描深度、递归、预算
fn world_options(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let (s, o) = (&w.studio, &w.store.settings.world_opts);
    card(kit, ui, 2, |ui| {
        title(ui, tr("世界树设置"));
        kit.switch_row(ui, 0, tr("递归"), tr("注入的内容里提到别的节点的关键词时，那些节点接着触发"), o.recursive, |w, _| {
            Studio::update(&mut w.store, |st| st.world_opts.recursive = !st.world_opts.recursive)
        });
        ui.node(&SPEC, 1, |ui| {
            let fields = [(tr("在最近几条消息里找关键词"), "6"), (tr("递归最多几轮（0 为不限）"), "0"), (tr("最多注入多少字（0 为不限）"), "0")];
            for (i, (label, hint)) in fields.into_iter().enumerate() {
                ui.node(&FIELD_W, i as u64, |ui| labeled(ui, label, |ui| kit.field(ui, 0, &s.wopt[i], hint, get_wopt(i), commit_on)));
            }
        });
    });
}

/// 插进对话还是和世界设定放在一起：换成插进对话时深度从 4 起（同 SillyTavern）
fn set_world_depth(w: &mut World, id: u64, deep: bool) {
    Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.depth = if deep { e.depth.or(Some(4)) } else { None }));
    w.studio.load_fields(&w.store);
}

fn set_world_role(w: &mut World, r: PresetRole) {
    let id = w.studio.world;
    Studio::update(&mut w.store, move |st| flip_world(st, id, |e| e.role = r));
}

pub(super) fn flip_world(st: &mut Settings, id: u64, f: impl FnOnce(&mut crate::data::store::WorldEntry)) {
    if let Some(e) = st.world.iter_mut().find(|e| e.id == id) {
        f(e);
    }
}

pub(super) fn memory(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    card(kit, ui, 0, |ui| {
        kit.switch_row(ui, 0, tr("全局记忆"), tr("AI 在所有对话里都记得下面这些事"), st.memory.enabled, |w, _| {
            Studio::update(&mut w.store, flip_memory_on)
        });
        kit.switch_row(
            ui,
            1,
            tr("自动记忆"),
            tr("总结对话时顺带记下值得长期记住的事。开了工具调用时，AI 也可以用“记住”工具自己记"),
            st.memory.auto,
            |w, _| Studio::update(&mut w.store, flip_memory_auto),
        );
    });
    card(kit, ui, 1, |ui| {
        title(ui, if s.memory != 0 { tr("修改这条记忆") } else { tr("手动添加") });
        area(ui, &s.body, tr("写在这里…"), false, get_body, &s.body_scroll, commit_on);
        ui.node(&BUTTON_ROW, 0, |ui| {
            let (idle, busy, done) =
                if s.memory != 0 { (tr("完成编辑"), tr("正在保存…"), tr("已保存")) } else { (tr("记下这件事"), tr("正在记下…"), tr("记住了")) };
            act_pill(kit, ui, s, "memory-add", idle, busy, done, |w, fx| {
                Studio::act(w, "memory-add", fx, |w, _| w.studio.add_memory(&mut w.store))
            });
        });
    });
    let items: Vec<&MemoryItem> = st.memory.items.iter().rev().collect();
    card(kit, ui, 2, |ui| {
        title(ui, &trf("记着的事 · {} 条", &[&st.memory.items.len()]));
        ui.node(&LIST, 0, |ui| {
            kit.list_bar(ui, Rest { on_click: true, ..Rest::default() });
            let at = items.iter().position(|m| m.id == s.memory);
            kit.list_mark(ui, Rest { at, ..Rest::default() });
            for m in &items {
                let id = m.id;
                let text = m.text.clone();
                let open = born_open(s, ui, id);
                ui.fold(&ROW_FOLD, id, open, |ui| {
                    ui.node(&ROW_BOX, 0, |ui| {
                        ui.cell(6.0);
                        ui.on_press(move |w, _| w.studio.pick_item(move |t| t.memory = id, &w.store));
                        ui.node(&ROW_FILL, 0, |ui| ui.text(&PLAIN, &ROW_TEXT, &text));
                        act_pill(kit, ui, s, &format!("memory-delete-{id}"), tr("删除"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                            Studio::act(w, format!("memory-delete-{id}"), fx, move |w, _| w.studio.delete_memory(id, &mut w.store));
                        },
                        );
                    });
                });
            }
        });
        if st.memory.items.is_empty() {
            hint(ui, tr("还没有记忆"));
        }
    });
}

pub(super) fn flip_memory_on(st: &mut Settings) {
    st.memory.enabled = !st.memory.enabled;
}

pub(super) fn flip_memory_auto(st: &mut Settings) {
    st.memory.auto = !st.memory.auto;
}


pub(super) fn summary(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    card(kit, ui, 0, |ui| {
        kit.switch_row(
            ui,
            0,
            tr("自动总结"),
            tr("对话变长后，把早先的内容总结成一段话，原文不再发送，省下的上下文留给最近的消息"),
            st.summary.enabled,
            |w, _| Studio::update(&mut w.store, |st| st.summary.enabled = !st.summary.enabled),
        );
        ui.node(&SPEC, 1, |ui| {
            ui.node(&FIELD_W, 0, |ui| {
                labeled(ui, tr("普通对话每多少条总结"), |ui| {
                    kit.field(ui, 0, &s.summary_every, "24", get_summary_every, commit_on)
                })
            });
            ui.node(&FIELD_W, 1, |ui| {
                labeled(ui, tr("项目里的对话每多少条总结"), |ui| {
                    kit.field(ui, 0, &s.summary_project, "6", get_summary_project, commit_on)
                })
            });
            ui.node(&FIELD_W, 2, |ui| {
                labeled(ui, tr("最近多少条保留原文"), |ui| kit.field(ui, 0, &s.summary_keep, "6", get_summary_keep, commit_on))
            });
        });
        labeled(ui, tr("总结用的模型"), |ui| kit.field(ui, 0, &s.summary_model, tr("留空用当前模型"), get_summary_model, commit_on));
    });
    card(kit, ui, 1, |ui| {
        kit.switch_row(
            ui,
            0,
            tr("限制消息数量"),
            tr("开启后，消息列表只保留最近的若干条，较早的消息仍完整保存在对话记录里；关闭后不再裁剪，重新打开对话会加载全部消息"),
            st.message_limit.enabled,
            |w, _| Studio::update(&mut w.store, |st| st.message_limit.enabled = !st.message_limit.enabled),
        );
        ui.node(&SPEC, 1, |ui| {
            ui.node(&FIELD_W, 0, |ui| {
                labeled(ui, tr("最多保留多少条消息"), |ui| kit.field(ui, 0, &s.message_max, "400", get_message_max, commit_on))
            });
            ui.node(&FIELD_W, 1, |ui| {
                labeled(ui, tr("单条消息大小上限(KB)"), |ui| kit.field(ui, 0, &s.message_kb, "64", get_message_kb, commit_on))
            });
            ui.node(&FIELD_W, 2, |ui| {
                labeled(ui, tr("聊天输入大小上限(KB)"), |ui| kit.field(ui, 0, &s.input_kb, "16", get_input_kb, commit_on))
            });
            ui.node(&FIELD_W, 3, |ui| {
                labeled(ui, tr("发送上下文大小上限(KB)"), |ui| kit.field(ui, 0, &s.context_kb, "256", get_context_kb, commit_on))
            });
        });
    });
    card(kit, ui, 4, |ui| {
        title(ui, tr("当前对话的作者注释"));
        hint(ui, tr("只属于当前这个对话，插进对话记录里离末尾几条消息的地方（SillyTavern 的 Author's Note）。可以写 {{user}}、{{char}} 和其他宏"));
        area(ui, &s.note_text, tr("留空就不插"), false, get_note_text, &s.note_text_scroll, commit_on);
        if !s.chat_note.text.trim().is_empty() {
            ui.node(&SPEC, 1, |ui| {
                ui.node(&FIELD_W, 0, |ui| labeled(ui, tr("深度（后面还有几条消息）"), |ui| kit.field(ui, 0, &s.depth, "4", get_depth, commit_on)));
                ui.node(&FIELD_W, 1, |ui| labeled(ui, tr("每几条消息插一次（0 为不插）"), |ui| kit.field(ui, 0, &s.note_every, "1", get_note_every, commit_on)));
            });
            role_chips(kit, ui, s.chat_note.role, set_note_role);
        }
    });
    let (summary, project, busy) = {
        let c = &w.chat;
        let (project, _, summary) = c.scope();
        (summary.cloned(), project, c.summarizing())
    };
    card(kit, ui, 2, |ui| {
        title(ui, tr("当前对话的总结"));
        live(
            ui,
            &match &summary {
                Some(x) => trf("已总结前 {} 条\n{}", &[&x.covered, &x.text]),
                None => tr("还没有总结").to_owned(),
            },
            false,
        );
        ui.node(&BUTTON_ROW, 0, |ui| {
            let (label, act) = if busy { (tr("正在总结…"), Act::Busy) } else { (tr("立即总结"), Act::Idle) };
            pill(kit, ui, 0, label, act, |w, fx| Studio::summarize_now(w, fx));
        });
    });
    if project != 0 {
        let shared = w.store.project_briefs(project, w.chat.conv_id);
        card(kit, ui, 3, |ui| {
            title(ui, tr("同项目其他对话的总结"));
            hint(ui, tr("这些内容会带给当前对话"));
            for (i, (t, text)) in shared.iter().enumerate() {
                ui.node(&ROW_SPACE, i as u64, |ui| text_block(ui, t, None, text));
            }
            if shared.is_empty() {
                hint(ui, tr("同项目的其他对话还没有总结"));
            }
        });
    }
}


pub(super) fn me(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let items: Vec<(u64, String)> = st.personas.iter().map(|p| (p.id, p.name.clone())).collect();
    card(kit, ui, 1, |ui| {
        title(ui, tr("用户身份"));
        hint(ui, tr("保存几套名字、头像和我的信息，点一下就换（SillyTavern 的 Persona）。正在用的身份随改随存；头像在设置的“头像与名字”里换。角色卡上可以锁定和 TA 对话时用哪个身份"));
        item_chips(kit, ui, &items, st.active_persona, pick_persona, tr("保存当前为新身份"), |w, _| w.studio.add_persona(&mut w.store));
        ui.node(&ROW_END, 1, |ui| {
            ui.node(&ROW_FILL, 0, |ui| labeled(ui, tr("名字"), |ui| kit.field(ui, 0, &s.user_name, tr("留空用默认的名字"), get_user_name, commit_on)));
            if let Some(p) = st.personas.iter().find(|p| p.id == st.active_persona) {
                let id = p.id;
                act_pill(kit, ui, s, &format!("persona-delete-{id}"), tr("删除身份"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                    Studio::act(w, format!("persona-delete-{id}"), fx, move |w, _| w.studio.delete_persona(id, &mut w.store));
                });
            }
        });
    });
    let saved = &w.store.settings.user_info;
    let dirty = s.user_info.text != *saved;
    let showing = ["me-save", "me-cancel"].iter().any(|k| s.acts.contains_key(*k));
    card(kit, ui, 0, |ui| {
        title(ui, tr("我的信息"));
        hint(ui, tr("AI 在所有对话里都看得到这些内容。改完点“确认”才会保存。名字在设置的“头像与名字”里"));
        area(ui, &s.user_info, tr("你的称呼、身份、偏好…AI 在所有对话里都看得到"), true, get_user_info, &s.user_scroll, commit_on);
        // 改了还没确认时，下面展开一排“取消”“确认”
        ui.fold(&DETAIL_FOLD, 1, dirty || showing, |ui| {
            ui.node(&FOLDED_14, 0, |ui| {
                ui.node(&ROW_END, 0, |ui| {
                    ui.node(&ROW_FILL, 0, |ui| ui.text(&PLAIN, &NOTE_TEXT, if dirty { tr("改过了，还没有保存") } else { "" }));
                    act_pill(kit, ui, s, "me-cancel", tr("取消"), tr("正在还原…"), tr("已还原"), |w, fx| {
                        Studio::act(w, "me-cancel", fx, |w, _| w.studio.revert_me(&w.store))
                    });
                    act_pill(kit, ui, s, "me-save", tr("确认"), tr("正在保存…"), tr("已保存"), |w, fx| {
                        Studio::act(w, "me-save", fx, |w, _| w.studio.save_me(&mut w.store))
                    });
                });
            });
        });
    });
}
