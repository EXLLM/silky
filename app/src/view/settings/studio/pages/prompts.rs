//! 提示词（全局、局部、内置）、对话预设（兼容 SillyTavern）与技能。

use silky_flat::*;
use silky_flat::{row, Rest, Ui};

use crate::ai::prompt::{self, Source, Tier};
use crate::data::store::{PresetPlace, PresetRole, Settings};
use crate::i18n::{tr, trf};
use crate::view::widgets::kit::{Act, Kit, PLAIN};
use crate::view::settings::studio::parts::*;
use crate::view::settings::studio::Studio;
use crate::view::World;

use super::*;

/// 一段提示词：标题（带一个标记）、正文、按钮。正在改的那一段换成编辑框
pub(super) fn text_block(ui: &mut Ui<World>, title: &str, badge: Option<(&str, bool)>, text: &str) {
    ui.node(&TEXT_BLOCK, 0, |ui| {
        ui.node(&TEXT_BLOCK_HEAD, 0, |ui| {
            ui.text(&PLAIN, &WIDE_TITLE, title);
            if let Some((b, on)) = badge {
                ui.swap_recolor(&PLAIN, if on { &BADGE_ON } else { &BADGE }, b, on);
            }
        });
        ui.text(&PLAIN, &NOTE_TEXT, text);
    });
}

pub(super) fn slot_key(slot: Source) -> u64 {
    match slot {
        Source::Global(id) => id * 3,
        Source::Project(id) => id * 3 + 1,
        Source::Character(id) => id * 3 + 2,
        // 内置的种类不多，放在最大的编号段里，不会和上面的撞
        Source::Builtin(k) => u64::MAX - k as u64,
        Source::Fixed => u64::MAX - 100,
    }
}

/// 一段可以改的提示词。正在改的那一段，编辑框就换到它的位置上；其余的显示文字，带“编辑”
pub(super) fn prompt_block(kit: &Kit, ui: &mut Ui<World>, s: &Studio, slot: Option<Source>, title: &str, badge: Option<(&str, bool)>, text: &str, custom: bool) {
    let Some(slot) = slot else {
        text_block(ui, title, badge, text);
        return;
    };
    let key = slot_key(slot);
    if s.editing == Some(slot) {
        ui.node(&TEXT_BLOCK, key, |ui| {
            ui.text(&PLAIN, &WIDE_TITLE, title);
            area(ui, &s.prompt_area, tr("写在这里…"), false, get_prompt_area, &s.prompt_scroll, slot_on);
            ui.node(&BUTTON_ROW, 0, |ui| {
                pill(kit, ui, 0, tr("完成"), Act::Idle, |w, _| w.studio.editing = None);
            });
        });
        return;
    }
    ui.node(&TEXT_BLOCK, key, |ui| {
        text_block(ui, title, badge, text);
        ui.node(&BUTTON_ROW, 1, |ui| {
            pill(kit, ui, 0, tr("编辑"), Act::Idle, move |w, fx| {
                w.studio.start_edit(slot, &w.store);
                Studio::focus_prompt(w, fx);
            });
            if let (Source::Builtin(k), true) = (slot, custom) {
                let rk = format!("prompt-restore-{key}");
                act_pill(kit, ui, s, &rk, tr("恢复默认"), tr("正在恢复…"), tr("已恢复"), move |w, fx| {
                    Studio::act(w, format!("prompt-restore-{key}"), fx, move |w, _| w.studio.restore_builtin(k, &mut w.store));
                });
            }
        });
    });
}

pub(super) fn pick_prompt(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(|t| t.prompt = id, &w.store);
}

pub(super) fn flip_prompts_on(st: &mut Settings) {
    st.prompts_on = !st.prompts_on;
}

pub(super) fn flip_prompt_off(st: &mut Settings, id: u64) {
    if let Some(p) = st.prompts.iter_mut().find(|p| p.id == id) {
        p.off = !p.off;
    }
}

pub(super) fn prompts(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    card(kit, ui, 0, |ui| {
        kit.switch_row(ui, 0, tr("发送提示词给 AI"), tr("关掉后 AI 不带任何提示词，只看到对话消息"), st.prompts_on, |w, _| Studio::update(&mut w.store, flip_prompts_on));
        ui.node(&BUTTON_ROW, 1, |ui| {
            act_pill(kit, ui, s, "prompts-export", tr("导出对话提示词"), tr("正在导出…"), tr("已导出"), |w, fx| {
                Studio::act(w, "prompts-export", fx, |w, fx| Studio::export_conversation(w, fx))
            });
            act_pill(kit, ui, s, "prompts-import", tr("导入提示词"), tr("正在打开…"), tr("已打开"), |w, fx| Studio::act(w, "prompts-import", fx, |w, fx| w.studio.import_prompts(fx)),
            );
        });
        hint(ui, tr("导出：全部全局提示词，以及这个对话的项目与角色的提示词。导入：全部新建，不覆盖已有的"));
        if let Some(t) = &s.io_note {
            live(ui, t, false);
        }
    });
    // 这个对话下一次请求发出去的全部提示词，按发送的先后
    let order = w.chat.prompt_preview(&w.store);
    card(kit, ui, 1, |ui| {
        chip_row(kit, ui, Some(usize::from(s.prompt_all)), |ui| {
            kit.chip(ui, 0, tr("按类别"), !s.prompt_all, |w, _| w.studio.prompt_all = false);
            kit.chip(ui, 1, tr("全部"), s.prompt_all, |w, _| w.studio.prompt_all = true);
        });
    });
    if s.prompt_all {
        all_prompts(s, kit, &order, st, ui);
        return;
    }
    let items: Vec<(u64, String)> = st.prompts.iter().map(|p| (p.id, p.name.clone())).collect();
    card(kit, ui, 2, |ui| {
        title(ui, tr("全局提示词"));
        hint(ui, tr("每个对话都会带上，排在最前面"));
        item_chips(kit, ui, &items, s.prompt, pick_prompt, tr("新建提示词"), |w, _| w.studio.add_prompt(&mut w.store));
    });
    if let Some(p) = st.prompts.iter().find(|p| p.id == s.prompt) {
        let (id, off) = (p.id, p.off);
        detail(s, ui, 3, id, |ui| {
            card(kit, ui, 0, |ui| {
                labeled(ui, tr("名称"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on));
                labeled(ui, tr("内容"), |ui| area(ui, &s.body, tr("写在这里…"), false, get_body, &s.body_scroll, commit_on));
                kit.switch_row(ui, 1, tr("启用"), "", !off, move |w, _| Studio::update(&mut w.store, move |st| flip_prompt_off(st, id)));
                ui.node(&BUTTON_ROW, 2, |ui| {
                    act_pill(kit, ui, s, &format!("prompt-delete-{id}"), tr("删除"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                        Studio::act(w, format!("prompt-delete-{id}"), fx, move |w, _| w.studio.delete_prompt(id, &mut w.store));
                    });
                });
            });
        });
    }
    let tier = |t: Tier| match t {
        Tier::Global => tr("全局"),
        Tier::Local => tr("局部"),
        Tier::Builtin => tr("内置"),
    };
    card(kit, ui, 4, |ui| {
        title(ui, tr("当前对话发送的提示词"));
        hint(ui, tr("按发送的先后，世界树按最近的消息匹配"));
        for (i, b) in order.iter().enumerate() {
            ui.node(&ROW_SPACE, i as u64, |ui| {
                ui.swap(&PLAIN, &NOTE_TEXT, &trf("{}. [{}] {} · {} 字", &[&(i + 1), &(tier(b.tier)), &b.title, &(b.text.chars().count())]), false);
            });
        }
        if order.is_empty() {
            hint(ui, tr("没有提示词"));
        }
    });
    card(kit, ui, 5, |ui| {
        title(ui, tr("内置提示词"));
        hint(ui, tr("程序自带的说明，可以直接改；改过的标“已修改”，恢复默认即回到程序自带的写法。开关仍在“工具调用”和“多模态”里"));
        for (i, b) in prompt::builtins(st).into_iter().enumerate() {
            let title = if b.custom { trf("{} · 已修改", &[&b.name]) } else { b.name.to_owned() };
            let custom = b.custom;
            ui.node(&ROW_SPACE, i as u64, |ui| {
                prompt_block(kit, ui, s, Some(Source::Builtin(b.key)), &title, Some((if b.on { tr("生效中") } else { tr("未启用") }, b.on)), &b.text, custom);
            });
        }
    });
}

/// 全部提示词连成一列：这个对话下一次发给 AI 的全部提示词（消息除外），全文显示；能改的直接改
pub(super) fn all_prompts(s: &Studio, kit: &Kit, blocks: &[prompt::Block], st: &Settings, ui: &mut Ui<World>) {
    card(kit, ui, 6, |ui| {
        title(ui, tr("全部提示词"));
        hint(ui, tr("这个对话下一次发给 AI 的全部提示词（不含消息），按发送的先后排列。全局、项目、角色、内置的可以直接改；用户信息、记忆等在它们自己的页面里改"));
        if !st.prompts_on {
            hint(ui, tr("提示词已关闭：AI 不带任何提示词"));
        } else if blocks.is_empty() {
            hint(ui, tr("没有提示词"));
        }
        for (i, b) in blocks.iter().enumerate() {
            let slot = (b.source != Source::Fixed).then_some(b.source);
            let custom = matches!(b.source, Source::Builtin(k) if prompt::is_custom(st, k));
            ui.node(&ROW_SPACE, i as u64, |ui| prompt_block(kit, ui, s, slot, &b.title, None, &b.text, custom));
        }
    });
}


pub(super) fn pick_preset(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(|t| (t.preset, t.entry) = (id, 0), &w.store);
}

pub(super) fn role_label(r: PresetRole) -> &'static str {
    match r {
        PresetRole::System => "system",
        PresetRole::User => "user",
        PresetRole::Assistant => "assistant",
    }
}

/// 口吻的一排标签：角色备注、世界树节点插进对话时用
pub(super) fn role_chips(kit: &Kit, ui: &mut Ui<World>, role: PresetRole, set: fn(&mut World, PresetRole)) {
    labeled(ui, tr("口吻"), |ui| {
        let roles = [PresetRole::System, PresetRole::User, PresetRole::Assistant];
        chip_row(kit, ui, roles.iter().position(|r| *r == role), |ui| {
            for (i, r) in roles.into_iter().enumerate() {
                kit.chip(ui, i as u64, role_label(r), r == role, move |w, _| set(w, r));
            }
        });
    });
}

pub(super) fn presets(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let items: Vec<(u64, String)> = st.presets.iter().map(|p| (p.id, if p.id == st.active_preset { trf("{} · 使用中", &[&p.name]) } else { p.name.clone() })).collect();
    card(kit, ui, 0, |ui| {
        title(ui, tr("对话预设"));
        hint(ui, tr("兼容 SillyTavern 的对话补全预设：条目按顺序发送，可以开关、增删、改内容与口吻，也可以插进对话记录里。导入导出的是 SillyTavern 的 JSON 文件"));
        item_chips(kit, ui, &items, s.preset, pick_preset, tr("新建预设"), |w, _| w.studio.add_preset(&mut w.store));
        ui.node(&BUTTON_ROW, 1, |ui| {
            act_pill(kit, ui, s, "preset-import", tr("导入预设"), tr("正在打开…"), tr("已打开"), |w, fx| Studio::act(w, "preset-import", fx, |w, fx| w.studio.import_presets(fx)));
            if st.presets.iter().any(|p| p.id == s.preset) {
                act_pill(kit, ui, s, "preset-export", tr("导出预设"), tr("正在导出…"), tr("已导出"), |w, fx| {
                    Studio::act(w, "preset-export", fx, |w, fx| w.studio.export_preset(&w.store, fx))
                });
            }
        });
        if let Some(t) = &s.preset_note {
            live(ui, t, false);
        }
    });
    let Some(p) = st.presets.iter().find(|p| p.id == s.preset) else { return;
    };
    let (pid, active, use_params) = (p.id, p.id == st.active_preset, p.use_params);
    let params: Vec<String> = p.params.values.iter().filter(|(_, v)| !v.trim().is_empty()).map(|(k, v)| format!("{k} {v}")).collect();
    detail(s, ui, 1, pid, |ui| {
        card(kit, ui, 0, |ui| {
            labeled(ui, tr("名称"), |ui| kit.field(ui, 0, &s.preset_name, tr("名称"), get_preset_name, commit_on));
            kit.switch_row(ui, 1, tr("用这个预设发送"), tr("开着时提示词按下面的条目排；同时只用一套预设。提示词页的总开关关着时预设也不发"), active, move |w, _| Studio::use_preset(pid, &mut w.store),
            );
            let note = if params.is_empty() { tr("预设里没有采样参数").to_owned() } else { params.join(" · ") };
            kit.switch_row(ui, 2, tr("使用预设的采样参数"), &note, use_params, move |w, _| {
                Studio::update(&mut w.store, move |st| {
                    if let Some(p) = st.presets.iter_mut().find(|p| p.id == pid) {
                        p.use_params = !p.use_params;
                    }
                })
            });
            ui.node(&BUTTON_ROW, 3, |ui| {
                act_pill(kit, ui, s, &format!("preset-delete-{pid}"), tr("删除预设"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                    Studio::act(w, format!("preset-delete-{pid}"), fx, move |w, _| w.studio.delete_preset(pid, &mut w.store));
                });
            });
        });
    });
    let at = p.entries.iter().position(|e| e.id == s.entry);
    card(kit, ui, 2, |ui| {
        title(ui, tr("条目"));
        hint(ui, tr("从上往下发送；点一行编辑，开关决定发不发。占位条目由程序填：角色卡、我的信息、世界树、对话记录"));
        ui.node(&LIST, 0, |ui| {
            kit.list_bar(ui, Rest { on_click: true, ..Rest::default() });
            kit.list_mark(ui, Rest { at, ..Rest::default() });
            for e in &p.entries {
                let (id, on) = (e.id, e.on);
                let label = name_or(&e.name, tr("未命名"));
                let mut tag = if e.marker { tr("占位").to_owned() } else { role_label(e.role).to_owned() };
                if e.place == PresetPlace::InChat {
                    tag = trf("{} · 对话中，深度 {}", &[&tag, &e.depth]);
                }
                let line = ui.styled(row().min_h(32.0).pad_l(10.0).pad_r(10.0).gap(10.0).center().round(6.0).pointer());
                let open = born_open(s, ui, id);
                ui.fold(&ROW_FOLD, id, open, |ui| {
                    ui.node(line, 0, |ui| {
                        ui.cell(6.0);
                        ui.on_press(move |w, _| w.studio.pick_item(move |t| t.entry = id, &w.store));
                        ui.node(&ROW_FILL, 0, |ui| ui.text(&PLAIN, &TREE_LABEL, &label));
                        ui.node(&ROW_FILL, 1, |ui| ui.text(&PLAIN, &TREE_TAG, &tag));
                        kit.toggle(ui, on, move |w, _| {
                            Studio::update(&mut w.store, move |st| {
                                crate::view::settings::studio::preset_state::with_entry(st, pid, id, |e| e.on = !e.on)
                            })
                        });
                    });
                });
            }
        });
        ui.node(&BUTTON_ROW, 1, |ui| {
            act_pill(kit, ui, s, "entry-add", tr("添加条目"), tr("正在添加…"), tr("已添加"), |w, fx| Studio::act(w, "entry-add", fx, |w, _| w.studio.add_entry(&mut w.store)));
            if at.is_some() {
                pill(kit, ui, 1, tr("上移"), Act::Idle, |w, _| w.studio.move_entry(true, &mut w.store));
                pill(kit, ui, 2, tr("下移"), Act::Idle, |w, _| w.studio.move_entry(false, &mut w.store));
            }
        });
    });
    if let Some(e) = p.entries.iter().find(|e| e.id == s.entry) {
        let (eid, on, role, place, marker) = (e.id, e.on, e.role, e.place, e.marker);
        let identifier = e.identifier.clone();
        card(kit, ui, 3, |ui| {
            labeled(ui, tr("名称"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on));
            if marker {
                hint(ui, &trf("占位条目（{}）：内容由程序填，自己没有文字", &[&identifier]));
            } else {
                labeled(ui, tr("内容"), |ui| {
                    area(ui, &s.body, tr("写在这里…{{user}}、{{char}} 会换成名字"), true, get_body, &s.body_scroll, commit_on)
                });
            }
            labeled(ui, tr("口吻"), |ui| {
                let roles = [PresetRole::System, PresetRole::User, PresetRole::Assistant];
                chip_row(kit, ui, roles.iter().position(|r| *r == role), |ui| {
                    for (i, r) in roles.into_iter().enumerate() {
                        kit.chip(ui, i as u64, role_label(r), r == role, move |w, _| {
                            Studio::update(&mut w.store, move |st| {
                                crate::view::settings::studio::preset_state::with_entry(st, pid, eid, |e| e.role = r)
                            })
                        });
                    }
                });
            });
            labeled(ui, tr("位置"), |ui| {
                let places = [(PresetPlace::Relative, tr("按顺序")), (PresetPlace::InChat, tr("插进对话"))];
                chip_row(kit, ui, places.iter().position(|(pl, _)| *pl == place), |ui| {
                    for (i, (pl, label)) in places.into_iter().enumerate() {
                        kit.chip(ui, i as u64, label, pl == place, move |w, _| {
                            Studio::update(&mut w.store, move |st| {
                                crate::view::settings::studio::preset_state::with_entry(st, pid, eid, |e| e.place = pl)
                            })
                        });
                    }
                });
            });
            if place == PresetPlace::InChat {
                labeled(ui, tr("深度（后面还有几条消息，0 是最末尾）"), |ui| kit.field(ui, 0, &s.depth, "4", get_depth, commit_on));
            }
            ui.node(&TOGGLE_ROW, 4, |ui| {
                ui.text(&PLAIN, &ROW_TEXT, tr("启用"));
                kit.toggle(ui, on, move |w, _| {
                    Studio::update(&mut w.store, move |st| {
                        crate::view::settings::studio::preset_state::with_entry(st, pid, eid, |e| e.on = !e.on)
                    })
                });
                act_pill(kit, ui, s, &format!("entry-delete-{eid}"), tr("删除"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                    Studio::act(w, format!("entry-delete-{eid}"), fx, move |w, _| w.studio.delete_entry(eid, &mut w.store));
                });
            });
        });
    }
    card(kit, ui, 4, |ui| {
        title(ui, tr("当前对话的发送顺序"));
        if !active {
            hint(ui, tr("这套预设没有在用：打开上面的“用这个预设发送”"));
            return;
        }
        let l = w.chat.preset_preview(&w.store);
        let count = |t: &str| t.chars().count();
        let mut n = 0;
        let mut line = |ui: &mut Ui<World>, text: String| {
            n += 1;
            // 开关、挪动条目时跟着变的一行：换过去，不是一下子跳
            ui.node(&ROW_SPACE, n, |ui| ui.swap(&PLAIN, &NOTE_TEXT, &text, false));
        };
        for m in &l.head {
            line(ui, trf("[{}] {} · {} 字", &[&role_label(m.role), &m.title, &count(&m.text)]));
        }
        line(ui, tr("—— 对话记录 ——").to_owned());
        for (depth, _, m) in &l.inject {
            line(ui, trf("[{}] {} · {} 字 · 插在倒数第 {} 条之前", &[&role_label(m.role), &m.title, &count(&m.text), &depth]));
        }
        for m in &l.tail {
            line(ui, trf("[{}] {} · {} 字", &[&role_label(m.role), &m.title, &count(&m.text)]));
        }
    });
}


pub(super) fn pick_skill(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(|t| t.skill = id, &w.store);
}

pub(super) fn skills(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let items: Vec<(u64, String)> = st.skills.iter().map(|k| (k.id, k.name.clone())).collect();
    card(kit, ui, 0, |ui| {
        title(ui, tr("技能"));
        hint(ui, tr("与 Claude 的 SKILL.md 同一种写法。平时只把名字和用途告诉 AI；你在消息里写 /技能名 或提到关键词时，把全文放进提示词。常驻的一直带着"));
        item_chips(kit, ui, &items, s.skill, pick_skill, tr("新建技能"), |w, _| w.studio.add_skill(&mut w.store));
        ui.node(&BUTTON_ROW, 1, |ui| {
            act_pill(kit, ui, s, "skill-import", tr("导入 SKILL.md"), tr("正在打开…"), tr("已打开"), |w, fx| Studio::act(w, "skill-import", fx, |w, fx| w.studio.import_skills(fx)));
            if st.skills.iter().any(|k| k.id == s.skill) {
                act_pill(kit, ui, s, "skill-export", tr("导出技能"), tr("正在导出…"), tr("已导出"), |w, fx| {
                    Studio::act(w, "skill-export", fx, |w, fx| w.studio.export_skill(&w.store, fx))
                });
            }
        });
        if let Some(t) = &s.preset_note {
            live(ui, t, false);
        }
    });
    let Some(k) = st.skills.iter().find(|k| k.id == s.skill) else { return;
    };
    let (id, off, always) = (k.id, k.off, k.always);
    let dir = k.dir.clone();
    detail(s, ui, 1, id, |ui| {
        card(kit, ui, 0, |ui| {
            labeled(ui, tr("名称（写 /名称 打开）"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on));
            labeled(ui, tr("用途"), |ui| kit.field(ui, 0, &s.desc, tr("什么时候用：AI 平时只看到这一句"), get_desc, commit_on));
            labeled(ui, tr("关键词"), |ui| kit.field(ui, 0, &s.keys, tr("关键词，用逗号或顿号隔开"), get_keys, commit_on));
            labeled(ui, tr("内容"), |ui| area(ui, &s.body, tr("写在这里…"), true, get_body, &s.body_scroll, commit_on));
            if !dir.is_empty() {
                hint(ui, &trf("文件在 {}：本地 Agent 开着时 AI 能读里面附带的文件", &[&dir]));
            }
            ui.node(&TOGGLE_ROW, 2, |ui| {
                ui.text(&PLAIN, &ROW_TEXT, tr("启用"));
                kit.toggle(ui, !off, move |w, _| {
                    Studio::update(&mut w.store, move |st| {
                        crate::view::settings::studio::preset_state::with_skill(st, id, |k| k.off = !k.off)
                    })
                });
                ui.text(&PLAIN, &ROW_TEXT, tr("常驻"));
                kit.toggle(ui, always, move |w, _| {
                    Studio::update(&mut w.store, move |st| {
                        crate::view::settings::studio::preset_state::with_skill(st, id, |k| k.always = !k.always)
                    })
                });
                act_pill(kit, ui, s, &format!("skill-delete-{id}"), tr("删除"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                    Studio::act(w, format!("skill-delete-{id}"), fx, move |w, _| {
                            w.studio.delete_skill(id, &mut w.store)
                        });
                    },
                );
                });
            });
        });
    }
