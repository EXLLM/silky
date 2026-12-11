//! 卡片式的列表：项目、角色卡、群聊，以及群聊的聊天记录。

use silky_flat::*;
use silky_flat::{Rest, Ui};

use crate::data::store::{CharacterCard, GreetingMode, GroupCard, GroupMode, GroupPace, GroupSight, PresetRole, Project, Settings};
use crate::i18n::{tr, trc, trf};
use crate::view::chat::history_panel::relative_time;
use crate::view::widgets::kit::{Act, Kit, PLAIN};
use crate::view::settings::studio::parts::*;
use crate::view::settings::studio::Studio;
use crate::view::World;

use super::*;

pub(super) fn pick_project(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(|t| t.project = id, &w.store);
}

pub(super) fn projects(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let items: Vec<(u64, String)> = st.projects.iter().map(|p| (p.id, p.name.clone())).collect();
    card(kit, ui, 0, |ui| {
        title(ui, tr("项目"));
        hint(ui, tr("一个项目里可以有多个对话：它们共用下面的项目提示词，各对话的总结互相看得到。可以开多个项目"));
        item_chips(kit, ui, &items, s.project, pick_project, tr("新建项目"), |w, _| w.studio.add_project(&mut w.store));
    });
    if let Some(p) = st.project(s.project) {
        let store = &w.store;
        let (n, shared) = (store.project_len(p.id), store.project_briefs(p.id, None).len());
        let (id, on) = (p.id, st.current_project == p.id);
        detail(s, ui, 1, id, |ui| {
            card(kit, ui, 1, |ui| {
                labeled(ui, tr("名称"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on));
                labeled(ui, tr("项目提示词"), |ui| area(ui, &s.body, tr("写在这里…"), true, get_body, &s.body_scroll, commit_on));
                hint(ui, &trf("{} 个对话，其中 {} 个已有总结", &[&n, &shared]));
                ui.node(&BUTTON_ROW, 0, |ui| {
                    act_pill(kit, ui, s, &format!("project-new-chat-{id}"), tr("在这个项目里新建对话"), tr("正在打开…"), tr("已打开"), move |w, fx| {
                        Studio::act(w, format!("project-new-chat-{id}"), fx, move |w, fx| {
                            Studio::update(&mut w.store, |st| st.current_project = id);
                            w.store.set_scope(id);
                            fx.later(|w, fx| w.studio_new_chat(fx));
                        });
                    });
                    if on {
                        ui.text(&PLAIN, &ACCENT_TEXT, tr("当前选中"));
                    }
                    act_pill(kit, ui, s, &format!("project-delete-{id}"), tr("删除项目"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                        Studio::act(w, format!("project-delete-{id}"), fx, move |w, fx| w.studio.delete_project(id, &mut w.store, fx));
                    });
                });
                hint(ui, tr("删除项目不会删除对话，它们会变回普通对话"));
                project_look(s, kit, p, ui);
            });
        });
    }
}

/// 项目的背景与视觉小说：背景图（导入、清掉）、铺在哪些页面，视觉小说的人物焦点
pub(super) fn project_look(s: &Studio, kit: &Kit, p: &Project, ui: &mut Ui<World>) {
    use crate::data::store::{ProjectBg, VnFocus};
    let id = p.id;
    let has_bg = !p.background.is_empty();
    let file = std::path::Path::new(&p.background).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let bg_on = p.bg_on;
    let focus = p.vn_focus;
    let note = match (&s.bg_note, s.bg_busy) {
        (_, true) => tr("正在导入…").to_owned(),
        (Some(n), false) => n.to_string(),
        (None, false) if has_bg => trf("背景图：{}", &[&file]),
        (None, false) => tr("没有自己的背景，用设置里的").to_owned(),
    };
    ui.node(&ROW_SPACE, 1, |ui| {
        title(ui, tr("背景与视觉小说"));
        hint(ui, tr("当前对话在这个项目里时，对话页与视觉小说用这里的背景图和人物焦点；没设的跟着设置"));
        ui.node(&BUTTON_ROW, 0, |ui| {
            act_pill_plain(kit, ui, s.bg_busy, 0, if has_bg { tr("换一张背景") } else { tr("导入背景") }, move |w, fx| {
                w.studio.import_project_bg(id, fx)
            });
            if has_bg {
                pill(kit, ui, 1, tr("清除背景"), Act::Idle, move |w, fx| {
                    w.studio.bg_note = None;
                    Studio::set_project_bg(id, String::new(), &mut w.store, fx);
                });
            }
            live(ui, &note, s.bg_note.is_some());
        });
        let bgs = ProjectBg::ALL;
        chip_row(kit, ui, bgs.iter().position(|b| *b == bg_on), |ui| {
            for (i, b) in bgs.into_iter().enumerate() {
                kit.chip(ui, i as u64, tr(b.label()), bg_on == b, move |w, _| {
                    Studio::update(&mut w.store, move |st| {
                        if let Some(p) = st.projects.iter_mut().find(|p| p.id == id) {
                            p.bg_on = b;
                        }
                    });
                });
            }
        });
        hint(ui, tr("视觉小说人物焦点"));
        let focus_opts: [(Option<VnFocus>, &str); 4] =
            [(None, tr("跟着设置")), (Some(VnFocus::Speaker), tr("说话的人")), (Some(VnFocus::Ai), tr("AI 决定")), (Some(VnFocus::Off), trc("开关", "关闭"))];
        chip_row(kit, ui, focus_opts.iter().position(|(f, _)| *f == focus), |ui| {
            for (i, (f, label)) in focus_opts.into_iter().enumerate() {
                kit.chip(ui, i as u64, label, focus == f, move |w, _| {
                    Studio::update(&mut w.store, move |st| {
                        if let Some(p) = st.projects.iter_mut().find(|p| p.id == id) {
                            p.vn_focus = f;
                        }
                    });
                });
            }
        });
    });
}

/// 按钮，进行中时显示“正在…”（由调用方给的 busy）
#[track_caller]
pub(super) fn act_pill_plain<F>(kit: &Kit, ui: &mut Ui<World>, busy: bool, key: u64, label: &str, f: F)
where
    F: Fn(&mut World, &mut Fx<'_, World>) + Copy + 'static,
{
    pill(kit, ui, key, label, if busy { Act::Busy } else { Act::Idle }, f);
}

pub(super) fn pick_character(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(|t| t.character = id, &w.store);
}

pub(super) fn characters(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    // 收藏的排在前面；按标签筛
    let mut list: Vec<&CharacterCard> = st.characters.iter().filter(|c| s.tag_filter.as_ref().is_none_or(|t| c.tags.contains(t))).collect();
    list.sort_by_key(|c| !c.fav);
    let items: Vec<(u64, String)> = list.iter().map(|c| (c.id, if c.fav { format!("★ {}", c.name) } else { c.name.clone() })).collect();
    let tags = crate::view::settings::studio::roleplay::all_tags(st);
    card(kit, ui, 0, |ui| {
        title(ui, tr("角色卡"));
        hint(ui, tr("角色有自己的名字、头像、提示词和开场白，在对话抽屉里选中后开始新对话。提示词里可以写 {{user}}、{{char}} 和其他宏"));
        if !tags.is_empty() {
            let at = s.tag_filter.as_ref().map_or(Some(0), |t| tags.iter().position(|x| x == t).map(|k| k + 1));
            chip_row(kit, ui, at, |ui| {
                kit.chip(ui, 0, tr("全部标签"), s.tag_filter.is_none(), |w, _| w.studio.tag_filter = None);
                for (i, t) in tags.iter().enumerate() {
                    kit.chip(ui, i as u64 + 1, t, s.tag_filter.as_ref() == Some(t), move |w, _| w.studio.tag_filter = crate::view::settings::studio::roleplay::all_tags(&w.store.settings).get(i).cloned());
                }
            });
        }
        item_chips(kit, ui, &items, s.character, pick_character, tr("新建角色"), |w, _| w.studio.add_character(&mut w.store));
    });
    if let Some(c) = st.character(s.character) {
        let id = c.id;
        detail(s, ui, 1, id, |ui| card(kit, ui, 1, |ui| character_card(s, st, c, kit, ui)));
        chat_logs(w, kit, ui, id);
    }
    // 角色卡的提示词可以导出成文件，也可以从文件导入成新角色
    card(kit, ui, 2, |ui| {
        title(ui, tr("导入导出"));
        hint(ui, tr("导出当前选中的角色卡：Silky 自己的文件，或者 SillyTavern 的卡（PNG 带着头像；只给这个角色用的世界树节点、正则脚本一起带上）。导入会新建一张角色卡：认得这几种文件，卡里的世界书放进世界树、正则脚本都只用在这个角色的对话里"));
        ui.node(&BUTTON_ROW, 0, |ui| {
            act_pill(kit, ui, s, "character-export", tr("导出角色卡"), tr("正在导出…"), tr("已导出"), |w, fx| {
                Studio::act(w, "character-export", fx, |w, fx| w.studio.export_character(&w.store, fx))
            });
            act_pill(kit, ui, s, "character-export-png", tr("导出成 SillyTavern 卡（PNG）"), tr("正在导出…"), tr("已导出"), |w, fx| {
                Studio::act(w, "character-export-png", fx, |w, fx| w.studio.export_st(true, &w.store, fx))
            });
            act_pill(kit, ui, s, "character-export-json", tr("导出成 SillyTavern 卡（JSON）"), tr("正在导出…"), tr("已导出"), |w, fx| {
                Studio::act(w, "character-export-json", fx, |w, fx| w.studio.export_st(false, &w.store, fx))
            });
            act_pill(kit, ui, s, "character-import", tr("导入角色卡"), tr("正在打开…"), tr("已打开"), |w, fx| {
                Studio::act(w, "character-import", fx, |w, fx| w.studio.import_prompts(fx))
            });
        });
        if let Some(t) = &s.io_note {
            live(ui, t, false);
        }
    });
}

pub(super) fn character_card(s: &Studio, st: &Settings, c: &CharacterCard, kit: &Kit, ui: &mut Ui<World>) {
    let id = c.id;
    let mode = c.greeting_mode;
    labeled(ui, tr("名字"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on));
    ui.node(&BUTTON_ROW, 1, |ui| {
        let avatar_label = if c.avatar.is_empty() { tr("选择头像") } else { tr("更换头像") };
        act_pill(kit, ui, s, "character-avatar", avatar_label, tr("正在选择…"), tr("已更换"), |w, fx| w.studio.pick_avatar(fx));
        if let Some(n) = std::path::Path::new(&c.avatar).file_name() {
            hint(ui, &n.to_string_lossy());
        }
        if let Some(e) = &s.avatar_error {
            live(ui, e, true);
        }
    });
    labeled(ui, tr("角色提示词：只在这个角色的对话里注入"), |ui| {
        area(ui, &s.body, tr("写在这里…"), false, get_body, &s.body_scroll, commit_on)
    });
    labeled(ui, tr("开场白"), |ui| {
        let modes = [(GreetingMode::Ai, tr("AI 自己说")), (GreetingMode::Custom, tr("我来填写")), (GreetingMode::None, tr("不要开场白"))];
        chip_row(kit, ui, modes.iter().position(|(m, _)| *m == mode), |ui| {
            for (i, (m, label)) in modes.into_iter().enumerate() {
                kit.chip(ui, i as u64, label, mode == m, move |w, _| w.studio.set_greeting(m, &mut w.store));
            }
        });
    });
    if mode == GreetingMode::Custom {
        area(ui, &s.greeting, tr("开场白…"), false, get_greeting, &s.greeting_scroll, commit_on);
        for (i, (e, scroll)) in s.alts.iter().enumerate() {
            ui.node(&ALT, i as u64, |ui| {
                area(ui, e, tr("备选开场白…"), false, get_alt(i), scroll, commit_on);
                pill(kit, ui, 0, tr("删掉这条备选"), Act::Idle, move |w, _| w.studio.delete_alt(i, &mut w.store));
            });
        }
        ui.node(&BUTTON_ROW, 3, |ui| pill(kit, ui, 0, tr("添加备选开场白"), Act::Idle, |w, _| w.studio.add_alt(&mut w.store)));
        if !s.alts.is_empty() || c.random_greeting {
            kit.switch_row(ui, 4, tr("新对话随机挑一条"), tr("从开场白与备选开场白里挑；关着时总用第一条"), c.random_greeting, |w, _| {
                w.studio.with_character(&mut w.store, |c| c.random_greeting = !c.random_greeting)
            });
        }
    }
    labeled(ui, tr("角色备注：插进对话记录里，离末尾几条消息的地方（SillyTavern 的 Character's Note）"), |ui| {
        area(ui, &s.note, tr("留空就不插"), false, get_note, &s.note_scroll, commit_on)
    });
    if !c.note.trim().is_empty() {
        labeled(ui, tr("深度（后面还有几条消息，0 是最末尾）"), |ui| kit.field(ui, 0, &s.depth, "4", get_depth, commit_on));
        role_chips(kit, ui, c.note_role, set_note_role);
    }
    kit.switch_row(ui, 5, tr("收藏"), tr("收藏的角色在上面的列表里排在前面"), c.fav, |w, _| w.studio.with_character(&mut w.store, |c| c.fav = !c.fav));
    ui.node(&SPEC, 6, |ui| {
        let fields = [(tr("作者"), ""), (tr("版本"), ""), (tr("标签（逗号隔开）"), ""), (tr("群聊里多爱说话（0～100）"), "50")];
        for (i, (label, hint)) in fields.into_iter().enumerate() {
            ui.node(&FIELD_W, i as u64, |ui| labeled(ui, label, |ui| kit.field(ui, 0, &s.cmeta[i], hint, get_cmeta(i), commit_on)));
        }
    });
    labeled(ui, tr("作者备注：给人看的说明，不发给 AI"), |ui| area(ui, &s.cnotes, tr("留空"), false, get_cnotes, &s.cnotes_scroll, commit_on));
    labeled(ui, tr("朗读音色：朗读 TA 的回复时用"), |ui| {
        kit.field(ui, 0, &s.voice, tr("留空用设置里的音色"), get_voice, commit_on)
    });
    let cast = c.cast;
    labeled(ui, tr("人物形象：视觉小说里由谁来演 TA"), |ui| {
        let at = if cast == 0 { Some(0) } else { st.vn.characters.iter().position(|v| v.id == cast).map(|k| k + 1) };
        chip_row(kit, ui, at, |ui| {
            kit.chip(ui, 0, tr("不用"), cast == 0, move |w, _| Studio::set_cast(id, 0, &mut w.store));
            for v in &st.vn.characters {
                let vid = v.id;
                let name = name_or(&v.name, tr("未命名"));
                kit.chip(ui, vid, &name, cast == vid, move |w, _| Studio::set_cast(id, vid, &mut w.store));
            }
        });
    });
    if st.vn.characters.is_empty() {
        hint(ui, tr("还没有视觉小说人物：在设置的“页面自定义 → 视觉小说”里添加"));
    }
    if !st.personas.is_empty() {
        let persona = c.persona;
        labeled(ui, tr("用户身份：和 TA 对话时换成这个身份"), |ui| {
            let at = if persona == 0 { Some(0) } else { st.personas.iter().position(|p| p.id == persona).map(|k| k + 1) };
            chip_row(kit, ui, at, |ui| {
                kit.chip(ui, 0, tr("不换"), persona == 0, move |w, _| w.studio.with_character(&mut w.store, |c| c.persona = 0));
                for p in &st.personas {
                    let pid = p.id;
                    kit.chip(ui, pid, &name_or(&p.name, tr("未命名")), persona == pid, move |w, _| w.studio.with_character(&mut w.store, move |c| c.persona = pid));
                }
            });
        });
    }
    ui.node(&BUTTON_ROW, 2, |ui| {
        act_pill(kit, ui, s, &format!("character-new-chat-{id}"), tr("和 TA 开始新对话"), tr("正在打开…"), tr("已打开"), move |w, fx| {
            Studio::act(w, format!("character-new-chat-{id}"), fx, move |w, fx| {
                Studio::update(&mut w.store, |st| st.start_with_character(id));
                fx.later(|w, fx| w.studio_new_chat(fx));
            });
        });
        act_pill(kit, ui, s, &format!("character-import-chat-{id}"), tr("导入聊天记录"), tr("正在导入…"), tr("已导入"), move |w, fx| w.studio.import_chat(id, fx));
        act_pill(kit, ui, s, &format!("character-copy-{id}"), tr("复制角色"), tr("正在复制…"), tr("已复制"), move |w, fx| {
            Studio::act(w, format!("character-copy-{id}"), fx, move |w, _| w.studio.duplicate_character(id, &mut w.store));
        });
        act_pill(kit, ui, s, &format!("character-delete-{id}"), tr("删除角色"), tr("正在删除…"), tr("已删除"), move |w, fx| {
            Studio::act(w, format!("character-delete-{id}"), fx, move |w, fx| w.studio.delete_character(id, &mut w.store, fx));
        });
    });
    if let Some(t) = &s.import_note {
        live(ui, t, false);
    }
}

/// 一条备选开场白：框与删掉的按钮
static ALT: Skin = col().gap(6.0);

fn set_note_role(w: &mut World, r: PresetRole) {
    w.studio.with_character(&mut w.store, move |c| c.note_role = r);
}

pub(super) fn pick_group(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(|t| t.group = id, &w.store);
}

pub(super) fn groups(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let items: Vec<(u64, String)> = st.groups.iter().map(|g| (g.id, g.name.clone())).collect();
    card(kit, ui, 0, |ui| {
        title(ui, tr("群聊"));
        hint(ui, tr("把几张角色卡拉进一个群：每张卡是一个独立的 AI，带着自己的提示词，自己决定这次说不说话"));
        item_chips(kit, ui, &items, s.group, pick_group, tr("新建群聊"), |w, _| w.studio.add_group(&mut w.store));
    });
    if let Some(g) = st.group(s.group) {
        detail(s, ui, 1, g.id, |ui| card(kit, ui, 1, |ui| group_card(s, st, g, kit, ui)));
    }
}

pub(super) fn group_card(s: &Studio, st: &Settings, g: &GroupCard, kit: &Kit, ui: &mut Ui<World>) {
    let id = g.id;
    labeled(ui, tr("名字"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on));
    labeled(ui, tr("成员：点一下拉进群，再点一下移出"), |ui| {
        chip_row(kit, ui, None, |ui| {
            for c in &st.characters {
                let cid = c.id;
                let name = name_or(&c.name, tr("未命名"));
                kit.chip_lit(ui, cid, &name, g.members.contains(&cid), move |w, _| Studio::toggle_member(id, cid, &mut w.store));
            }
        });
    });
    if st.characters.is_empty() {
        hint(ui, tr("还没有角色卡：先在“角色卡”页建几张"));
    }
    labeled(ui, tr("模式"), |ui| {
        let modes = [(GroupMode::Chat, tr("群聊")), (GroupMode::Scene, tr("多人物"))];
        chip_row(kit, ui, modes.iter().position(|(m, _)| *m == g.mode), |ui| {
            for (i, (m, label)) in modes.into_iter().enumerate() {
                kit.chip(ui, i as u64, label, g.mode == m, move |w, _| Studio::set_group_mode(id, m, &mut w.store));
            }
        });
    });
    hint(
        ui,
        match g.mode {
            GroupMode::Chat => tr("像聊天软件里的群：消息短，被点名、感兴趣时才接话"),
            GroupMode::Scene => tr("多人角色扮演：各自只演自己的人物，写言行、神态与心理"),
        },
    );
    labeled(ui, tr("发言：一条消息之后怎么问各个成员"), |ui| {
        let paces = [(GroupPace::Parallel, tr("同时问")), (GroupPace::Sequential, tr("逐个问"))];
        chip_row(kit, ui, paces.iter().position(|(p, _)| *p == g.pace), |ui| {
            for (i, (p, label)) in paces.into_iter().enumerate() {
                kit.chip(ui, i as u64, label, g.pace == p, move |w, _| Studio::set_group_pace(id, p, &mut w.store));
            }
        });
    });
    hint(
        ui,
        match g.pace {
            GroupPace::Parallel => tr("所有人同时想，想说话的一个接一个说出来；说完后每个人都看得到这几句，可以再接着说"),
            GroupPace::Sequential => tr("一次问一个：有人开口，其余的人看到这句再决定。更连贯，沉默的人多时慢一些"),
        },
    );
    labeled(ui, tr("谁看得到哪些消息"), |ui| {
        let sights = [(GroupSight::All, tr("全都看得到")), (GroupSight::Judge, tr("裁判决定"))];
        chip_row(kit, ui, sights.iter().position(|(v, _)| *v == g.sight), |ui| {
            for (i, (v, label)) in sights.into_iter().enumerate() {
                kit.chip(ui, i as u64, label, g.sight == v, move |w, _| Studio::set_group_sight(id, v, &mut w.store));
            }
        });
    });
    if g.sight == GroupSight::Judge {
        hint(ui, tr("每条消息之后，裁判模型推理在场的每个人感知到了多少：全部、一部分（比如只听到几个词）或者没有。成员只知道自己感知到的。每条消息多一次请求"));
        labeled(ui, tr("裁判用的连接"), |ui| {
            let current = if st.api_profiles.iter().any(|p| p.id == g.judge_api) { g.judge_api } else { 0 };
            let at = if current == 0 { Some(0) } else { st.api_profiles.iter().position(|p| p.id == current).map(|k| k + 1) };
            chip_row(kit, ui, at, |ui| {
                kit.chip(ui, 0, tr("跟随当前"), current == 0, move |w, _| Studio::edit_group(id, &mut w.store, |g| g.judge_api = 0));
                for p in &st.api_profiles {
                    let pid = p.id;
                    let name = if p.model.trim().is_empty() { p.name.clone() } else { format!("{} · {}", p.name, p.model.trim()) };
                    kit.chip(ui, pid, &name, pid == current, move |w, _| Studio::edit_group(id, &mut w.store, |g| g.judge_api = pid));
                }
            });
        });
    }
    if g.mode == GroupMode::Scene || g.sight == GroupSight::Judge {
        labeled(ui, tr("场景说明：交给每个成员，也交给裁判"), |ui| {
            area(ui, &s.body, tr("在哪里、什么时候、谁在做什么…"), false, get_body, &s.body_scroll, commit_on)
        });
    }
    labeled(ui, tr("对方说一句之后，AI 们最多连着说几条"), |ui| kit.field(ui, 1, &s.max_run, "8", get_max_run, commit_on));
    ui.node(&BUTTON_ROW, 2, |ui| {
        act_pill(kit, ui, s, &format!("group-new-chat-{id}"), tr("开始群聊"), tr("正在打开…"), tr("已打开"), move |w, fx| {
            Studio::act(w, format!("group-new-chat-{id}"), fx, move |w, fx| {
                Studio::update(&mut w.store, |st| st.start_with_group(id));
                fx.later(|w, fx| w.studio_new_chat(fx));
            });
        });
        act_pill(kit, ui, s, &format!("group-delete-{id}"), tr("删除群聊"), tr("正在删除…"), tr("已删除"), move |w, fx| {
            Studio::act(w, format!("group-delete-{id}"), fx, move |w, _| w.studio.delete_group(id, &mut w.store));
        });
    });
}

/// 这个角色的聊天记录：点一行打开那个对话
pub(super) fn chat_logs(w: &World, kit: &Kit, ui: &mut Ui<World>, id: u64) {
    let logs = w.store.character_convs(id);
    let n = logs.len();
    card(kit, ui, 2, |ui| {
        title(ui, &trf("聊天记录 · {} 个对话", &[&n]));
        hint(ui, tr("和 TA 的对话（不分项目），最近的在前。点一下打开"));
        ui.node(&LIST, 0, |ui| {
            kit.list_bar(ui, Rest { on_click: true, ..Rest::default() });
            for (i, (conv, t, updated, count)) in logs.into_iter().take(MAX_LOG_ROWS).enumerate() {
                let shown = name_or(&t, tr("未命名对话"));
                let meta = format!("{count} 条 · {}", relative_time(updated, crate::data::store::now_ms()));
                ui.node(&ROW_BOX, i as u64, |ui| {
                    ui.cell(8.0);
                    ui.on_press(move |_, fx| fx.later(move |w, fx| w.studio_open(conv, fx)));
                    ui.node(&ROW_FILL, 0, |ui| ui.text(&PLAIN, &LOG_TITLE, &shown));
                    ui.text(&PLAIN, &LOG_META, &meta);
                });
            }
        });
        if n == 0 {
            hint(ui, tr("还没有和 TA 的对话"));
        }
        if n > MAX_LOG_ROWS {
            hint(ui, &trf("还有 {} 个更早的对话，在对话抽屉里", &[&(n - MAX_LOG_ROWS)]));
        }
    });
}
