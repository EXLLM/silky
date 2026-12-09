//! 工作台的数据：各页选中的条目、输入框与设置之间的来回写，按钮的动作。写的都是 Store，写完即存。
//! 输入框是 Edit（见 silky_flat）：内容留在这里，显示由引擎按视图画；改动走 on_change 回到 commit

use std::path::PathBuf;
use std::rc::Rc;

use silky_flat::Edit;
use silky_flat::*;

use super::{Studio, Tab, ACT_SHOWN};
use crate::ai::prompt::{self, Source};
use crate::data::card_import;
use crate::data::outfile;
use crate::data::prompt_io;
use crate::data::store::{
    avatar_dir, now_ms, ApiProfile, CharacterCard, GlobalPrompt, GreetingMode, GroupCard, GroupMode, GroupPace, GroupSight, ParamKind,
    Project, Recognizer, Settings, Store, WorldEntry, PARAMS,
};
use crate::i18n::{tr, trf};
use crate::media::avatar;
use crate::text::message::Role;
use crate::view::widgets::kit::Act;
use crate::view::settings::services_panel::{hold_busy, one_line};
use crate::view::settings::vn_settings::remove_replaced;
use crate::view::World;

impl Studio {
    /// 按钮此刻的状态（进行中、刚做完；平时为 None）
    pub(super) fn phase(&self, key: &str) -> Option<Act> {
        self.acts.get(key).map(|a| a.0)
    }

    pub(super) fn set_tab(&mut self, tab: Tab, store: &Store, fx: &mut Fx<World>) {
        self.tab = tab;
        self.editing = None;
        self.scroll.jump_top();
        self.load_fields(store);
        if tab == Tab::Model && self.metas.is_empty() && store.settings.configured() {
            self.fetch_params(store, fx);
        }
    }

    /// 输入框换成这一页、这一项的内容
    pub(super) fn load_fields(&mut self, store: &Store) {
        let s = store.settings.clone();
        let (mut name, mut body, mut keys) = (String::new(), String::new(), String::new());
        match self.tab {
            Tab::Projects => {
                if s.project(self.project).is_none() {
                    self.project = s.projects.first().map_or(0, |p| p.id);
                }
                if let Some(p) = s.project(self.project) {
                    (name, body) = (p.name.clone(), p.prompt.clone());
                }
            }
            Tab::Characters => {
                if s.character(self.character).is_none() {
                    self.character = s.characters.first().map_or(0, |c| c.id);
                }
                if let Some(c) = s.character(self.character) {
                    (name, body) = (c.name.clone(), c.prompt.clone());
                    self.greeting.put(&c.greeting);
                    self.voice.put(&c.voice);
                    self.note.put(&c.note);
                    self.depth.put(&c.note_depth().to_string());
                    self.alts = c.greetings.iter().map(|g| (super::area_edit(g), Rc::default())).collect();
                    let talk = c.talkativeness.map_or(String::new(), |t| format!("{}", (t * 100.0).round() as u32));
                    for (f, v) in self.cmeta.iter_mut().zip([c.creator.clone(), c.version.clone(), c.tags.join(", "), talk]) {
                        f.put(&v);
                    }
                    self.cnotes.put(&c.creator_notes);
                }
                self.import_note = None;
            }
            Tab::Groups => {
                if s.group(self.group).is_none() {
                    self.group = s.groups.first().map_or(0, |g| g.id);
                }
                if let Some(g) = s.group(self.group) {
                    (name, body) = (g.name.clone(), g.scene.clone());
                    self.max_run.put(&g.run_limit().to_string());
                }
            }
            Tab::Prompts => {
                if !s.prompts.iter().any(|p| p.id == self.prompt) {
                    self.prompt = s.prompts.first().map_or(0, |p| p.id);
                }
                if let Some(p) = s.prompts.iter().find(|p| p.id == self.prompt) {
                    (name, body) = (p.name.clone(), p.text.clone());
                }
            }
            Tab::Presets => {
                if !s.presets.iter().any(|p| p.id == self.preset) {
                    self.preset = if s.active_preset != 0 { s.active_preset } else { s.presets.first().map_or(0, |p| p.id) };
                }
                let p = s.presets.iter().find(|p| p.id == self.preset);
                self.preset_name.put(p.map_or("", |p| p.name.as_str()));
                let entries = p.map_or(&[][..], |p| p.entries.as_slice());
                if !entries.iter().any(|e| e.id == self.entry) {
                    self.entry = entries.first().map_or(0, |e| e.id);
                }
                let e = entries.iter().find(|e| e.id == self.entry);
                if let Some(e) = e {
                    (name, body) = (e.name.clone(), e.content.clone());
                }
                self.depth.put(&e.map_or(String::new(), |e| e.depth.to_string()));
            }
            Tab::Skills => {
                if !s.skills.iter().any(|k| k.id == self.skill) {
                    self.skill = s.skills.first().map_or(0, |k| k.id);
                }
                let k = s.skills.iter().find(|k| k.id == self.skill);
                if let Some(k) = k {
                    (name, body, keys) = (k.name.clone(), k.body.clone(), k.keys.clone());
                }
                self.desc.put(k.map_or("", |k| k.description.as_str()));
            }
            Tab::World => {
                if !s.world.iter().any(|e| e.id == self.world) {
                    self.world = prompt::world_rows(&s.world).first().map_or(0, |(_, e)| e.id);
                }
                let e = s.world.iter().find(|e| e.id == self.world);
                if let Some(e) = e {
                    (name, body, keys) = (e.name.clone(), e.text.clone(), e.keys.clone());
                }
                self.keys2.put(e.map_or("", |e| e.keys2.as_str()));
                self.chance.put(&e.and_then(|e| e.chance).map_or(String::new(), |c| c.to_string()));
                self.depth.put(&e.and_then(|e| e.depth).map_or(String::new(), |d| d.to_string()));
                let n = |v: u32| if v == 0 { String::new() } else { v.to_string() };
                let nums = e.map_or([None, None, None, None, None], |e| [e.scan_depth, Some(e.sticky), Some(e.cooldown), Some(e.delay), e.group_weight]);
                for (f, v) in self.wnum.iter_mut().zip(nums) {
                    f.put(&v.map_or(String::new(), n));
                }
                self.wgroup.put(e.map_or("", |e| e.group.as_str()));
                let o = &s.world_opts;
                for (f, v) in self.wopt.iter_mut().zip([o.scan_depth, o.max_recursion, o.budget]) {
                    f.put(&n(v));
                }
            }
            Tab::Memory => {
                if let Some(m) = s.memory.items.iter().find(|m| m.id == self.memory) {
                    body.clone_from(&m.text);
                } else {
                    self.memory = 0;
                }
            }
            Tab::Me => self.load_me(store),
            Tab::Model => {
                if !s.api_profiles.iter().any(|p| p.id == self.profile) {
                    self.profile = s.active_api;
                }
                name = s.api_profiles.iter().find(|p| p.id == self.profile).map_or(String::new(), |p| p.name.clone());
                self.api_url.put(&s.api_url);
                self.api_key.put(&s.api_key);
                self.api_model.put(&s.model);
                for (spec, f) in PARAMS.iter().zip(&mut self.params) {
                    f.put(&s.params.values.get(spec.key).cloned().unwrap_or_default());
                }
                self.extra.put(&s.params.extra);
                self.load_think(&s);
            }
            Tab::Summary => {
                let vals = [
                    (&mut self.summary_every, s.summary.every),
                    (&mut self.summary_project, s.summary.project_every),
                    (&mut self.summary_keep, s.summary.keep),
                    (&mut self.message_max, s.message_limit.max_messages),
                    (&mut self.message_kb, s.message_limit.max_message_kb),
                    (&mut self.input_kb, s.message_limit.max_input_kb),
                    (&mut self.context_kb, s.message_limit.max_context_kb),
                ];
                for (f, v) in vals {
                    f.put(&v.to_string());
                }
                self.summary_model.put(&s.summary.model);
                self.load_note();
            }
            Tab::Media => {
                let n = &s.media.native;
                for (f, v) in [(&mut self.native_edge, n.max_edge), (&mut self.native_keep, n.keep), (&mut self.native_mb, n.max_mb)] {
                    f.put(&v.to_string());
                }
                for (ui, r) in self.recog.iter_mut().zip([&s.media.image, &s.media.video, &s.media.audio]) {
                    ui.url.put(&r.url);
                    ui.key.put(&r.key);
                    ui.model.put(&r.model);
                    ui.prompt.put(&r.prompt);
                }
            }
            Tab::Output => {}
            Tab::Quick => {
                if !s.quick.items.iter().any(|q| q.id == self.quick) {
                    self.quick = s.quick.items.first().map_or(0, |q| q.id);
                }
                if let Some(q) = s.quick.items.iter().find(|q| q.id == self.quick) {
                    (name, body) = (q.label.clone(), q.text.clone());
                }
            }
            Tab::Regex | Tab::Usage | Tab::Backup => {
                (name, body) = super::extra::load(self, &s).unwrap_or_default();
            }
        }
        self.name.put(&name);
        self.body.put(&body);
        self.keys.put(&keys);
    }

    pub(super) fn update(store: &mut Store, f: impl FnOnce(&mut Settings)) {
        store.update_settings(f);
    }

    /// 输入框改了：写回这一页、这一项
    pub(super) fn commit(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        let name = self.name.text.clone();
        let body = self.body.text.clone();
        let (project, character, prompt, world, memory, profile) = (self.project, self.character, self.prompt, self.world, self.memory, self.profile);
        match self.tab {
            Tab::Projects => Self::update(store, move |s| {
                if let Some(p) = s.projects.iter_mut().find(|p| p.id == project) {
                    (p.name, p.prompt) = (name, body);
                }
            }),
            Tab::Characters => {
                let greeting = self.greeting.text.clone();
                let voice = self.voice.text.trim().to_owned();
                let (note, depth) = (self.note.text.clone(), self.depth.text.trim().parse::<u32>().ok());
                let greetings: Vec<String> = self.alts.iter().map(|(e, _)| e.text.clone()).collect();
                let [creator, version, tags, talk] = self.cmeta.each_ref().map(|e| e.text.trim().to_owned());
                let tags: Vec<String> = prompt::split_keys(&tags).map(str::to_owned).collect();
                // 多爱说话写的是百分比；空着为默认，写错了不改
                let talk = match talk.as_str() {
                    "" => Some(None),
                    t => t.parse::<f32>().ok().map(|v| Some((v / 100.0).clamp(0.0, 1.0))),
                };
                let notes = self.cnotes.text.clone();
                Self::update(store, move |s| {
                    if let Some(c) = s.characters.iter_mut().find(|c| c.id == character) {
                        (c.name, c.prompt, c.greeting, c.voice, c.note, c.greetings) = (name, body, greeting, voice, note, greetings);
                        (c.creator, c.version, c.tags, c.creator_notes) = (creator, version, tags, notes);
                        c.talkativeness = talk.unwrap_or(c.talkativeness);
                        c.note_depth = depth.or(c.note_depth);
                    }
                });
                fx.later(|w, fx| w.chat.refresh_persona(&w.store, &mut w.avatars, fx));
            }
            Tab::Groups => {
                let (group, max_run) = (self.group, self.max_run.text.trim().parse::<u32>().ok());
                Self::update(store, move |s| {
                    if let Some(g) = s.groups.iter_mut().find(|g| g.id == group) {
                        (g.name, g.scene) = (name, body);
                        if let Some(n) = max_run {
                            g.max_run = n.clamp(1, 64);
                        }
                    }
                });
            }
            Tab::Prompts => {
                // 同一条全局提示词若正在另一个编辑框里改，两边保持一致
                if self.editing == Some(Source::Global(prompt)) {
                    self.prompt_area.put(&body);
                }
                Self::update(store, move |s| {
                    if let Some(p) = s.prompts.iter_mut().find(|p| p.id == prompt) {
                        (p.name, p.text) = (name, body);
                    }
                });
            }
            Tab::Presets => {
                let (preset, entry) = (self.preset, self.entry);
                let preset_name = self.preset_name.text.clone();
                let depth = self.depth.text.trim().parse::<u32>().ok();
                Self::update(store, move |s| {
                    let Some(p) = s.presets.iter_mut().find(|p| p.id == preset) else { return;
                    };
                    p.name = preset_name;
                    if let Some(e) = p.entries.iter_mut().find(|e| e.id == entry) {
                        (e.name, e.depth) = (name, depth.unwrap_or(e.depth));
                        if !e.marker {
                            e.content = body;
                        }
                    }
                });
            }
            Tab::Skills => {
                let skill = self.skill;
                let (keys, desc) = (self.keys.text.clone(), self.desc.text.clone());
                Self::update(store, move |s| {
                    if let Some(k) = s.skills.iter_mut().find(|k| k.id == skill) {
                        (k.name, k.description, k.keys, k.body) = (name, desc, keys, body);
                    }
                });
            }
            Tab::World => {
                let (keys, keys2) = (self.keys.text.clone(), self.keys2.text.clone());
                // 概率：空着或写了 100 以上是总会触发；写错了不改
                let chance = match self.chance.text.trim() {
                    "" => Some(None),
                    t => t.parse::<u32>().ok().map(|c| (c < 100).then_some(c as u8)),
                };
                let depth = self.depth.text.trim().parse::<u32>().ok();
                // 空着是没有（0、跟着全局、默认权重）；写错了不改
                let num = |f: &Edit| match f.text.trim() {
                    "" => Some(None),
                    t => t.parse::<u32>().ok().map(Some),
                };
                let [scan, sticky, cooldown, delay, weight] = self.wnum.each_ref().map(num);
                let [o_scan, o_rec, o_budget] = self.wopt.each_ref().map(num);
                let group = self.wgroup.text.trim().to_owned();
                Self::update(store, move |s| {
                    let o = &mut s.world_opts;
                    o.scan_depth = o_scan.map_or(o.scan_depth, |v| v.unwrap_or(6).clamp(1, crate::ai::world::MAX_SCAN_MSGS as u32));
                    o.max_recursion = o_rec.map_or(o.max_recursion, Option::unwrap_or_default);
                    o.budget = o_budget.map_or(o.budget, Option::unwrap_or_default);
                    if let Some(e) = s.world.iter_mut().find(|e| e.id == world) {
                        (e.name, e.text, e.keys, e.keys2, e.group) = (name, body, keys, keys2, group);
                        e.scan_depth = scan.unwrap_or(e.scan_depth).map(|d| d.max(1));
                        e.sticky = sticky.map_or(e.sticky, Option::unwrap_or_default);
                        e.cooldown = cooldown.map_or(e.cooldown, Option::unwrap_or_default);
                        e.delay = delay.map_or(e.delay, Option::unwrap_or_default);
                        e.group_weight = weight.unwrap_or(e.group_weight);
                        e.chance = chance.unwrap_or(e.chance);
                        if let (Some(d), Some(_)) = (depth, e.depth) {
                            e.depth = Some(d);
                        }
                    }
                });
            }
            Tab::Memory if memory != 0 => Self::update(store, move |s| {
                if let Some(m) = s.memory.items.iter_mut().find(|m| m.id == memory) {
                    m.text = body;
                }
            }),
            Tab::Memory => {}
            // 我的信息改了先不存：下面出现确认、取消，确认了才写进去。名字随改随存
            Tab::Me => self.commit_me(store, fx),
            Tab::Model => {
                let url = self.api_url.text.trim().to_owned();
                let key = self.api_key.text.trim().to_owned();
                let model = self.api_model.text.trim().to_owned();
                let values: Vec<(&'static str, String)> = PARAMS.iter().zip(&self.params).map(|(p, f)| (p.key, f.text.trim().to_owned())).collect();
                let extra = self.extra.text.clone();
                Self::update(store, move |s| {
                    if let Some(p) = s.api_profiles.iter_mut().find(|p| p.id == profile) {
                        p.name = name;
                    }
                    (s.api_url, s.api_key, s.model) = (url, key, model);
                    s.params.extra = extra;
                    for (k, v) in values {
                        if v.is_empty() {
                            s.params.values.remove(k);
                        } else {
                            s.params.values.insert(k.to_owned(), v);
                        }
                    }
                });
                self.commit_think(store);
                // 设置面板的输入框跟上。不拉模型列表：Key 不能发给打了一半的地址
                fx.later(|w, fx| w.settings.sync_credentials(&w.store, fx));
            }
            Tab::Summary => {
                let num = |f: &Edit| f.text.trim().parse::<u32>().ok();
                let (every, project_every, keep) = (num(&self.summary_every), num(&self.summary_project), num(&self.summary_keep));
                let max_messages = num(&self.message_max);
                let (message_kb, input_kb, context_kb) = (num(&self.message_kb), num(&self.input_kb), num(&self.context_kb));
                let model = self.summary_model.text.trim().to_owned();
                Self::update(store, move |s| {
                    s.summary.every = every.unwrap_or(s.summary.every).max(1);
                    s.summary.project_every = project_every.unwrap_or(s.summary.project_every).max(1);
                    s.summary.keep = keep.unwrap_or(s.summary.keep);
                    s.summary.model = model;
                    s.message_limit.max_messages = max_messages.unwrap_or(s.message_limit.max_messages).max(2);
                    let l = &mut s.message_limit;
                    l.max_message_kb = message_kb.unwrap_or(l.max_message_kb).max(1);
                    l.max_input_kb = input_kb.unwrap_or(l.max_input_kb).max(1);
                    l.max_context_kb = context_kb.unwrap_or(l.max_context_kb).max(1);
                });
                self.commit_note(fx);
            }
            Tab::Media => {
                let num = |f: &Edit| f.text.trim().parse::<u32>().ok();
                let (edge, keep, mb) = (num(&self.native_edge), num(&self.native_keep), num(&self.native_mb));
                let read = |ui: &RecogFields| {
                    (ui.url.text.trim().to_owned(), ui.key.text.trim().to_owned(), ui.model.text.trim().to_owned(), ui.prompt.text.trim().to_owned())
                };
                let rows = [read(&self.recog[0]), read(&self.recog[1]), read(&self.recog[2])];
                Self::update(store, move |s| {
                    let n = &mut s.media.native;
                    n.max_edge = edge.unwrap_or(n.max_edge);
                    n.keep = keep.unwrap_or(n.keep);
                    n.max_mb = mb.unwrap_or(n.max_mb).max(1);
                    let [a, b, c] = rows;
                    let put = |r: &mut Recognizer, x: (String, String, String, String)| (r.url, r.key, r.model, r.prompt) = x;
                    put(&mut s.media.image, a);
                    put(&mut s.media.video, b);
                    put(&mut s.media.audio, c);
                });
            }
            Tab::Output | Tab::Usage | Tab::Backup => {}
            Tab::Quick => {
                let quick = self.quick;
                Self::update(store, move |s| {
                    if let Some(q) = s.quick.items.iter_mut().find(|q| q.id == quick) {
                        (q.label, q.text) = (name, body);
                    }
                });
            }
            Tab::Regex => self.commit_regex(store),
        }
    }

    /// 新建一项用的编号
    pub(super) fn next_id(store: &mut Store) -> u64 {
        store.next_item_id()
    }

    /// 新建的那一项（标签、卡片、行）：视图里它头一帧按收着画，之后展开（见 pages.rs 的 born_open）
    pub(super) fn mark_born(&mut self, id: u64) {
        self.born = Some(id);
        self.born_seen.set(false);
    }

    pub(super) fn add_project(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        self.mark_born(id);
        Self::update(store, |s| {
            s.projects.push(Project { id, name: trf("项目 {}", &[&(s.projects.len() + 1)]), prompt: String::new(), ..Project::default() })
        });
        self.project = id;
        self.load_fields(store);
    }

    /// 给项目 id 导入背景图（视频也行）：选文件、在后台校验并复制进数据目录，成功后换上，换下来的那张删掉
    pub(super) fn import_project_bg(&mut self, id: u64, fx: &mut Fx<World>) {
        if self.bg_busy {
            return;
        }
        let Some(dir) = crate::data::store::vn_dir() else {
            self.bg_note = Some(tr("这台设备上没有可写的数据目录，无法导入").into());
            return;
        };
        let picked = crate::view::pick_image(tr("导入"), fx);
        self.bg_busy = true;
        self.bg_note = None;
        let post = fx.post();
        self.bg_task = Some(fx.spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                Err(e) => {
                    let msg = one_line(&trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]));
                    post.send(move |w: &mut World, _| {
                        w.studio.bg_busy = false;
                        w.studio.bg_note = Some(msg);
                    });
                    return;
                }
                _ => None,
            };
            let Some(path) = path else {
                post.send(|w: &mut World, _| w.studio.bg_busy = false);
                return;
            };
            let stamp = now_ms();
            let r = post.bg(async move { crate::media::backdrop::import_media(&path, &dir, &format!("bg-{stamp}")) }).await;
            post.send(move |w: &mut World, fx| {
                w.studio.bg_busy = false;
                match r {
                    Ok(imp) => Self::set_project_bg(id, imp.path.to_string_lossy().into_owned(), &mut w.store, fx),
                    Err(e) => w.studio.bg_note = Some(one_line(&e)),
                }
            });
        }));
    }

    /// 换上项目 id 的背景图（空串为清掉），换下来的那张删掉
    pub(super) fn set_project_bg(id: u64, path: String, store: &mut Store, fx: &mut Fx<World>) {
        let mut old = String::new();
        Self::update(store, |s| {
            if let Some(p) = s.projects.iter_mut().find(|p| p.id == id) {
                old = std::mem::replace(&mut p.background, path);
            }
        });
        remove_replaced(old, fx);
    }

    pub(super) fn delete_project(&mut self, id: u64, store: &mut Store, fx: &mut Fx<World>) {
        let old = store.settings.project(id).map(|p| p.background.clone()).unwrap_or_default();
        remove_replaced(old, fx);
        Self::update(store, |s| {
            s.projects.retain(|p| p.id != id);
            if s.current_project == id {
                s.current_project = 0;
            }
        });
        store.drop_project(id);
        if self.project == id {
            self.project = 0;
        }
        self.load_fields(store);
        fx.later(|w, fx| w.chat.refresh_persona(&w.store, &mut w.avatars, fx));
    }

    pub(super) fn add_character(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        self.mark_born(id);
        Self::update(store, |s| {
            s.characters.push(CharacterCard { id, name: trf("角色 {}", &[&(s.characters.len() + 1)]), ..CharacterCard::default() })
        });
        self.character = id;
        self.load_fields(store);
    }

    pub(super) fn delete_character(&mut self, id: u64, store: &mut Store, fx: &mut Fx<World>) {
        let mut avatar = String::new();
        Self::update(store, |s| {
            avatar = s.character(id).map_or(String::new(), |c| c.avatar.clone());
            s.characters.retain(|c| c.id != id);
            for g in &mut s.groups {
                g.members.retain(|&m| m != id);
            }
            if s.current_character == id {
                s.current_character = 0;
            }
        });
        remove_avatar(&avatar);
        if self.character == id {
            self.character = 0;
        }
        self.load_fields(store);
        fx.later(|w, fx| w.chat.refresh_persona(&w.store, &mut w.avatars, fx));
    }

    pub(super) fn add_group(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        self.mark_born(id);
        Self::update(store, |s| s.groups.push(GroupCard { id, name: trf("群聊 {}", &[&(s.groups.len() + 1)]), ..GroupCard::default() }));
        self.group = id;
        self.load_fields(store);
    }

    pub(super) fn delete_group(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| {
            s.groups.retain(|g| g.id != id);
            if s.current_group == id {
                s.current_group = 0;
            }
        });
        if self.group == id {
            self.group = 0;
        }
        self.load_fields(store);
    }

    /// 改这个群：只改设置，输入框里的字不动
    pub(super) fn edit_group(id: u64, store: &mut Store, f: impl FnOnce(&mut GroupCard)) {
        Self::update(store, move |s| {
            if let Some(g) = s.groups.iter_mut().find(|g| g.id == id) {
                f(g);
            }
        });
    }

    /// 角色卡拉进群，已经在群里的移出去
    pub(super) fn toggle_member(id: u64, character: u64, store: &mut Store) {
        Self::edit_group(id, store, |g| {
            if g.members.contains(&character) {
                g.members.retain(|&m| m != character);
            } else {
                g.members.push(character);
            }
        });
    }

    /// 换模式：发言方式与可见性跟着换成这个模式的默认值（之后可以再单独改）
    pub(super) fn set_group_mode(id: u64, mode: GroupMode, store: &mut Store) {
        Self::edit_group(id, store, |g| {
            if g.mode != mode {
                g.mode = mode;
                (g.pace, g.sight) = mode.defaults();
            }
        });
    }

    pub(super) fn set_group_pace(id: u64, pace: GroupPace, store: &mut Store) {
        Self::edit_group(id, store, |g| g.pace = pace);
    }

    pub(super) fn set_group_sight(id: u64, sight: GroupSight, store: &mut Store) {
        Self::edit_group(id, store, |g| g.sight = sight);
    }

    /// 角色的人物形象换成视觉小说里的这个人物（0 为不用）
    pub(super) fn set_cast(id: u64, cast: u64, store: &mut Store) {
        Self::update(store, move |s| {
            if let Some(c) = s.characters.iter_mut().find(|c| c.id == id) {
                c.cast = cast;
            }
        });
    }

    /// 给角色导入一段聊天记录：选文件、读出来、存成 TA 名下的一个对话。按钮在这期间是“正在导入…”
    pub(super) fn import_chat(&mut self, id: u64, fx: &mut Fx<World>) {
        let key: Str = format!("character-import-chat-{id}").into();
        if self.acts.get(&key).is_some_and(|a| a.0 == Act::Busy) {
            return;
        }
        self.acts.insert(key.clone(), (Act::Busy, silky_flat::now()));
        self.import_note = None;
        let picked = fx.pick(Pick::File, tr("选择聊天记录（JSON / JSONL）"));
        let post = fx.post();
        self.import_task = Some(fx.spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                _ => None,
            };
            let started = silky_flat::now();
            let res = match path {
                Some(path) => Some(post.bg(async move { crate::data::chat_import::read(&path) }).await),
                None => None,
            };
            if res.is_some() {
                hold_busy(started).await;
            }
            let shown = key.clone();
            let done = post
                .ask(move |w: &mut World, _| {
                    let t = &mut w.studio;
                    let ok = match res {
                        None => false,
                        Some(Ok(msgs)) => {
                            let n = msgs.len();
                            w.store.import_conversation(msgs, id);
                            t.import_note = Some(trf("导入了 {} 条消息，在下面的聊天记录里", &[&n]).into());
                            true
                        }
                        Some(Err(e)) => {
                            t.import_note = Some(one_line(&e));
                            false
                        }
                    };
                    if ok {
                        t.acts.insert(shown.clone(), (Act::Done, silky_flat::now()));
                    } else {
                        t.acts.remove(&shown);
                    }
                    ok.then_some(shown)
                })
                .await;
            if let Ok(Some(key)) = done {
                silky_flat::Timer::after(ACT_SHOWN).await;
                post.send(move |w: &mut World, _| {
                    if w.studio.acts.get(&key).is_some_and(|a| a.0 == Act::Done) {
                        w.studio.acts.remove(&key);
                    }
                });
            }
        }));
    }

    /// 加一条空的备选开场白
    pub(super) fn add_alt(&mut self, store: &mut Store) {
        let id = self.character;
        Self::update(store, move |s| {
            if let Some(c) = s.characters.iter_mut().find(|c| c.id == id) {
                c.greetings.push(String::new());
            }
        });
        self.load_fields(store);
    }

    pub(super) fn delete_alt(&mut self, at: usize, store: &mut Store) {
        let id = self.character;
        Self::update(store, move |s| {
            if let Some(c) = s.characters.iter_mut().find(|c| c.id == id).filter(|c| at < c.greetings.len()) {
                c.greetings.remove(at);
            }
        });
        self.load_fields(store);
    }

    /// 改选中角色卡的一项（开关、标签）
    pub(super) fn with_character(&self, store: &mut Store, f: impl FnOnce(&mut CharacterCard) + 'static) {
        let id = self.character;
        Self::update(store, move |s| {
            if let Some(c) = s.characters.iter_mut().find(|c| c.id == id) {
                f(c);
            }
        });
    }

    pub(super) fn set_greeting(&self, mode: GreetingMode, store: &mut Store) {
        let id = self.character;
        Self::update(store, move |s| {
            if let Some(c) = s.characters.iter_mut().find(|c| c.id == id) {
                c.greeting_mode = mode;
            }
        });
    }

    pub(super) fn pick_avatar(&mut self, fx: &mut Fx<World>) {
        let id = self.character;
        let picked = crate::view::pick_image(tr("选择头像"), fx);
        self.avatar_error = None;
        let key = Str::from("character-avatar");
        self.acts.insert(key.clone(), (Act::Busy, silky_flat::now()));
        let post = fx.post();
        self.avatar_task = Some(fx.spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                _ => None,
            };
            let Some(path) = path else {
                let k = key.clone();
                post.send(move |w: &mut World, _| {
                    w.studio.acts.remove(&k);
                });
                return;
            };
            let started = silky_flat::now();
            let job = post.bg(async move { import_avatar(path, id) });
            let res = job.await;
            hold_busy(started).await;
            let ok = res.is_ok();
            let k = key.clone();
            post.send(move |w: &mut World, fx| {
                let p = &mut w.studio;
                if ok {
                    p.acts.insert(k.clone(), (Act::Done, silky_flat::now()));
                } else {
                    p.acts.remove(&k);
                }
                match res {
                    Ok(path) => {
                        let mut old = String::new();
                        Self::update(&mut w.store, |s| {
                            if let Some(c) = s.characters.iter_mut().find(|c| c.id == id) {
                                old = std::mem::replace(&mut c.avatar, path);
                            }
                        });
                        remove_avatar(&old);
                        fx.later(|w, fx| w.chat.refresh_persona(&w.store, &mut w.avatars, fx));
                    }
                    Err(e) => p.avatar_error = Some(one_line(&e)),
                }
            });
            if ok {
                silky_flat::Timer::after(ACT_SHOWN).await;
                post.send(move |w: &mut World, _| {
                    if w.studio.acts.get(&key).is_some_and(|a| a.0 == Act::Done) {
                        w.studio.acts.remove(&key);
                    }
                });
            }
        }));
    }

    pub(super) fn add_prompt(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        self.mark_born(id);
        Self::update(store, |s| {
            s.prompts.push(GlobalPrompt { id, name: trf("提示词 {}", &[&(s.prompts.len() + 1)]), ..GlobalPrompt::default() })
        });
        self.prompt = id;
        self.load_fields(store);
    }

    pub(super) fn delete_prompt(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| s.prompts.retain(|p| p.id != id));
        if self.editing == Some(Source::Global(id)) {
            self.editing = None;
        }
        if self.prompt == id {
            self.prompt = 0;
        }
        self.load_fields(store);
    }

    /// 打开这一段的编辑框，内容换成它现在的文字
    pub(super) fn start_edit(&mut self, slot: Source, store: &Store) {
        let s = store.settings.clone();
        let text = match slot {
            Source::Global(id) => s.prompts.iter().find(|p| p.id == id).map(|p| p.text.clone()),
            Source::Project(id) => s.project(id).map(|p| p.prompt.clone()),
            Source::Character(id) => s.character(id).map(|c| c.prompt.clone()),
            Source::Builtin(k) => prompt::builtins(&s).into_iter().find(|b| b.key == k).map(|b| b.text),
            Source::Fixed => None,
        };
        let Some(text) = text else { return };
        self.editing = Some(slot);
        self.prompt_area.put(&text);
        if let Source::Global(id) = slot {
            // 分类页上的全局提示词编辑框也要是这一条
            self.prompt = id;
            self.load_fields(store);
        }
    }

    /// 编辑框改了：写回正在改的那一段
    pub(super) fn commit_slot(&mut self, store: &mut Store) {
        let Some(slot) = self.editing else { return };
        let text = self.prompt_area.text.clone();
        if slot == Source::Global(self.prompt) {
            self.body.put(&text);
        }
        Self::update(store, move |s| match slot {
            Source::Global(id) => {
                if let Some(p) = s.prompts.iter_mut().find(|p| p.id == id) {
                    p.text = text;
                }
            }
            Source::Project(id) => {
                if let Some(p) = s.projects.iter_mut().find(|p| p.id == id) {
                    p.prompt = text;
                }
            }
            Source::Character(id) => {
                if let Some(c) = s.characters.iter_mut().find(|c| c.id == id) {
                    c.prompt = text;
                }
            }
            Source::Builtin(k) => prompt::set_custom(s, k, text),
            Source::Fixed => {}
        });
    }

    /// 恢复内置提示词的默认写法
    pub(super) fn restore_builtin(&mut self, k: prompt::BuiltinKey, store: &mut Store) {
        Self::update(store, move |s| prompt::set_custom(s, k, String::new()));
        if self.editing == Some(Source::Builtin(k)) {
            self.editing = None;
        }
    }

    pub(super) fn add_world(&mut self, parent: u64, store: &mut Store) {
        let id = Self::next_id(store);
        Self::update(store, |s| s.world.push(WorldEntry { id, parent, name: tr("新节点").into(), ..WorldEntry::default() }));
        self.mark_born(id);
        self.world = id;
        self.load_fields(store);
    }

    /// 删掉节点和它的整棵子树
    pub(super) fn delete_world(&mut self, root: u64, store: &mut Store) {
        Self::update(store, |s| {
            let mut gone = vec![root];
            let mut i = 0;
            while i < gone.len() {
                let at = gone[i];
                gone.extend(s.world.iter().filter(|e| e.parent == at && !gone.contains(&e.id)).map(|e| e.id).collect::<Vec<_>>());
                i += 1;
            }
            s.world.retain(|e| !gone.contains(&e.id));
        });
        if self.world == root {
            self.world = 0;
        }
        self.load_fields(store);
    }

    /// 选中的记忆收起编辑；没选中时把框里的内容记成新的一条
    pub(super) fn add_memory(&mut self, store: &mut Store) {
        if self.memory != 0 {
            self.memory = 0;
            self.body.put("");
            return;
        }
        let text = self.body.text.clone();
        let id = Self::next_id(store);
        Self::update(store, |s| {
            prompt::remember(&mut s.memory.items, &text, id, now_ms());
        });
        // 记下的那一行从上往下展开（重复的记忆并进已有的一条时没有新行）
        self.mark_born(id);
        self.body.put("");
    }

    pub(super) fn delete_memory(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| s.memory.items.retain(|m| m.id != id));
        if self.memory == id {
            self.memory = 0;
            self.body.put("");
        }
    }

    pub(super) fn pick_item(&mut self, set: impl FnOnce(&mut Self), store: &Store) {
        set(self);
        self.load_fields(store);
    }

    /// 按钮按下：先显示“…中”（至少 MIN_BUSY），再做 f，换成结果，过一会儿换回原来的字。正在进行中的再按不算
    pub(super) fn act(w: &mut World, key: impl Into<Str>, fx: &mut Fx<World>, f: impl FnOnce(&mut World, &mut Fx<World>) + 'static) {
        let key: Str = key.into();
        if w.studio.acts.get(&key).is_some_and(|a| a.0 == Act::Busy) {
            return;
        }
        let started = silky_flat::now();
        w.studio.acts.insert(key.clone(), (Act::Busy, started));
        let k = key.clone();
        let post = fx.post();
        let task = fx.spawn(async move {
            hold_busy(started).await;
            let done = k.clone();
            let alive = post
                .ask(move |w, fx| {
                    f(w, fx);
                    w.studio.acts.insert(done, (Act::Done, silky_flat::now()));
                })
                .await
                .is_ok();
            if !alive {
                return;
            }
            silky_flat::Timer::after(ACT_SHOWN).await;
            let _ = post
                .ask(move |w, _| {
                    if w.studio.acts.get(&k).is_some_and(|a| a.0 == Act::Done) {
                        w.studio.acts.remove(&k);
                    }
                })
                .await;
        });
        w.studio.act_tasks.insert(key, task);
    }

    /// 立即总结当前对话
    pub(super) fn summarize_now(w: &mut World, fx: &mut Fx<World>) {
        w.chat.maybe_summarize(true, &w.store, fx);
    }

    /// 编辑提示词的那一段：焦点给它的编辑框（光标在原来的地方）
    pub(super) fn focus_prompt(w: &mut World, fx: &mut Fx<World>) {
        let id = w.studio.prompt_area.id();
        let flat = w.studio.flat.clone();
        flat.focus_edit(id, w, fx);
    }

    /// 我的信息：确认了才存
    pub(super) fn save_me(&self, store: &mut Store) {
        let t = self.user_info.text.clone();
        Self::update(store, move |s| s.user_info = t);
    }

    /// 取消“我的信息”的改动：换回存着的
    pub(super) fn revert_me(&mut self, store: &Store) {
        self.user_info.put(&store.settings.user_info);
    }

    /// 把此刻的连接存成一套新配置
    pub(super) fn add_profile(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        self.mark_born(id);
        Self::update(store, |s| {
            let name = trf("配置 {}", &[&(s.api_profiles.len() + 1)]);
            s.api_profiles.push(ApiProfile {
                id,
                name,
                url: s.api_url.clone(),
                key: s.api_key.clone(),
                protocol: s.protocol,
                model: s.model.clone(),
                params: s.params.clone(),
                api_kind: s.api_kind,
                tool_mode: s.tool_mode,
                uds: s.uds,
            });
            s.active_api = id;
        });
        self.profile = id;
        self.load_fields(store);
    }

    pub(super) fn use_profile(&mut self, id: u64, store: &mut Store, fx: &mut Fx<World>) {
        Self::update(store, |s| s.use_profile(id));
        self.profile = id;
        self.metas.clear();
        self.load_fields(store);
        fx.later(|w, fx| w.studio_credentials(fx));
        self.fetch_params(store, fx);
    }

    pub(super) fn delete_profile(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| {
            s.api_profiles.retain(|p| p.id != id);
            if s.active_api == id {
                s.active_api = 0;
            }
        });
        self.profile = 0;
        self.load_fields(store);
    }

    /// 向后端要模型参数
    pub(super) fn fetch_params(&mut self, store: &Store, fx: &mut Fx<World>) {
        let s = store.settings.clone();
        if !s.configured() {
            self.fetch_error = Some(tr("先填写 API 地址与 Key").into());
            return;
        }
        self.fetching = true;
        self.fetch_error = None;
        let fut = self.backend.model_infos(&s.chat_url(), &s.api_key, s.protocol, s.api_kind);
        let post = fx.post();
        self.fetch_task = Some(fx.spawn(async move {
            let r = fut.await;
            post.send(move |w: &mut World, _| {
                let p = &mut w.studio;
                p.fetching = false;
                match r {
                    Ok(list) => p.metas = list.into_iter().map(|m| (m.id.clone(), m)).collect(),
                    Err(e) => p.fetch_error = Some(one_line(&e)),
                }
            });
        }));
    }

    /// 把服务端给的默认值填进参数框
    pub(super) fn apply_defaults(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        let Some(m) = self.metas.get(&store.settings.model).cloned() else {
            return;
        };
        for (spec, f) in PARAMS.iter().zip(&mut self.params) {
            if let Some((_, v)) = m.default_parameters.iter().find(|(k, _)| k == spec.key) {
                let text = if spec.kind == ParamKind::Int { format!("{}", *v as i64) } else { v.to_string() };
                f.put(&text);
            }
        }
        self.commit(store, fx);
    }

    /// 导出这个对话的提示词：全局提示词，加上它所属的项目与角色
    pub(super) fn export_conversation(w: &mut World, fx: &mut Fx<World>) {
        let s = &w.store.settings;
        let (project, character, _) = w.chat.scope();
        let text = prompt_io::conversation(s, s.project(project), s.character(character));
        w.studio.save_prompts(text, tr("对话提示词.json").to_owned(), fx);
    }

    /// 导出一张角色卡的提示词
    pub(super) fn export_character(&mut self, store: &Store, fx: &mut Fx<World>) {
        let s = &store.settings;
        let Some(c) = s.character(self.character) else {
            return;
        };
        let name = trf("角色卡-{}.json", &[&outfile::safe_name(&c.name).unwrap_or_else(|| tr("未命名").to_owned())]);
        let text = prompt_io::character(c);
        self.save_prompts(text, name, fx);
    }

    /// 写进输出目录（和 AI 输出的文件同一处，手机上交给系统的“下载”），不覆盖已有的
    fn save_prompts(&mut self, text: String, name: String, fx: &mut Fx<World>) {
        let post = fx.post();
        self.io_task = Some(fx.spawn(async move {
            let note = outfile::save_and_export(&post, name, Ok(text.into_bytes())).await;
            post.send(move |w: &mut World, _| w.studio.io_note = Some(note.into()));
        }));
    }

    /// 选一个提示词文件导入。新建，不覆盖
    pub(super) fn import_prompts(&mut self, fx: &mut Fx<World>) {
        let picked = fx.pick(Pick::File, tr("导入"));
        let post = fx.post();
        self.io_task = Some(fx.spawn(async move {
            let Ok(Some(paths)) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let res = post.bg(async move { read_import(&path) }).await;
            post.send(move |w: &mut World, _| {
                let note = match res {
                    Ok(Imported::Prompts(file)) => Self::apply_import(file, &mut w.store).into(),
                    Ok(Imported::Card(card, avatar)) => Self::apply_card(card, avatar, &mut w.store).into(),
                    Err(e) => e.into(),
                };
                w.studio.io_note = Some(note);
            });
        }));
    }

    /// 把读进来的提示词加进设置，返回给用户看的一句话
    fn apply_import(file: prompt_io::PromptFile, store: &mut Store) -> String {
        // 编号要一个不少地留出来：之后新建的东西不能撞上它们
        let need = file.items() as u64;
        let first = store.next_item_id();
        for _ in 1..need {
            store.next_item_id();
        }
        // apply 从 base + 1 起编号：第一个就是 first
        let base = first - 1;
        let mut added = prompt_io::Added::default();
        Self::update(store, |s| added = prompt_io::apply(s, file, base));
        let mut parts = Vec::new();
        if added.global > 0 {
            parts.push(trf("全局提示词 {} 条", &[&added.global]));
        }
        if added.project {
            parts.push(tr("项目 1 个").to_owned());
        }
        if added.character {
            parts.push(tr("角色卡 1 张").to_owned());
        }
        if parts.is_empty() { tr("文件里的提示词都是空的，没有导入").to_owned() } else { trf("已导入：{}", &[&(parts.join(tr("，")))]) }
    }

    /// 把读进来的 SillyTavern 角色卡加进设置，返回给用户看的一句话
    fn apply_card(card: card_import::StCard, avatar: String, store: &mut Store) -> String {
        let first = store.next_item_id();
        for _ in 1..card.items() {
            store.next_item_id();
        }
        let (name, more) = (card.name.clone(), card.greetings.len());
        let mut added = card_import::Added::default();
        Self::update(store, |s| added = card_import::apply(s, card, first - 1, avatar));
        let mut note = trf("已导入角色卡：{}", &[&name]);
        if added.book > 0 {
            note.push_str(&trf("，世界书 {} 条（在世界树里，只对这个角色生效）", &[&added.book]));
        }
        if added.regex > 0 {
            note.push_str(&trf("，正则脚本 {} 条", &[&added.regex]));
        }
        if more > 0 {
            note.push_str(&trf("，备选开场白 {} 条", &[&more]));
        }
        note
    }
}

/// 媒体框的状态：识别模型的四个输入（见 settings 的 Recognizer）
pub(super) struct RecogFields {
    pub(super) url: Edit,
    pub(super) key: Edit,
    pub(super) model: Edit,
    pub(super) prompt: Edit,
}

/// 导入的文件读出来是什么
enum Imported {
    Prompts(prompt_io::PromptFile),
    /// SillyTavern 角色卡，以及从卡的图片复制进数据目录的头像（JSON 卡与头像导入失败时为空串）
    Card(card_import::StCard, String),
}

/// 读导入的文件：Silky 的提示词文件，或 SillyTavern 的角色卡（JSON、PNG）。太大、读不了、哪种都不是都报错
fn read_import(path: &std::path::Path) -> Result<Imported, String> {
    // 大小以实际读到的为准：管道一类文件报告的大小是 0，读起来却没完没了
    let bytes = silky_rig::read_limited(path, card_import::MAX_BYTES, tr("导入的文件"))?;
    if card_import::is_png(&bytes) {
        let card = card_import::parse(&bytes)?;
        // 卡本身那张图当头像；图坏了也照样导入卡，用默认头像
        let avatar = import_avatar(path.to_path_buf(), 0).unwrap_or_default();
        return Ok(Imported::Card(card, avatar));
    }
    if bytes.len() as u64 <= prompt_io::MAX_BYTES {
        if let Ok(file) = String::from_utf8(bytes.clone()).map_err(drop).and_then(|t| prompt_io::parse(&t).map_err(drop)) {
            return Ok(Imported::Prompts(file));
        }
    }
    card_import::parse(&bytes).map(|card| Imported::Card(card, String::new())).map_err(|_| tr("不是提示词文件，也不是 SillyTavern 角色卡").to_owned())
}

/// 头像复制进数据目录。每张角色卡的文件名不同：avatar::import 的文件名里带时间戳
pub(in crate::view) fn import_avatar(path: PathBuf, id: u64) -> Result<String, String> {
    let dir = avatar_dir().ok_or(tr("这台设备上没有可写的数据目录，无法导入"))?;
    let (saved, _) = avatar::import(&path, &dir, Role::Assistant, id ^ now_ms())?;
    Ok(saved.to_string_lossy().into_owned())
}

pub(in crate::view) fn remove_avatar(path: &str) {
    if avatar_dir().is_some_and(|d| !path.is_empty() && avatar::owned(std::path::Path::new(path), &d)) {
        let _ = std::fs::remove_file(path);
    }
}
