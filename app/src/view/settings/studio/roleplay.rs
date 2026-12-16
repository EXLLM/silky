//! 工作台里跟角色扮演有关的零碎：用户身份、当前对话的作者注释，提示词与角色卡的导入导出。

use silky_flat::*;

use super::Studio;
use crate::data::card_import;
use crate::data::prompt_io;
use crate::data::store::{AuthorNote, Persona, PresetRole, Store};
use crate::i18n::{tr, trf};
use crate::view::World;

impl Studio {
    /// 设置在别处改了（换了用户身份）：开着时输入框跟上
    pub(crate) fn reload(&mut self, store: &Store) {
        if self.visible() {
            self.load_fields(store);
        }
    }

    /// 打开工作台时拿一份当前对话的作者注释
    pub(crate) fn load_chat(&mut self, note: &AuthorNote) {
        self.chat_note = note.clone();
    }

    /// 我的信息页的输入框
    pub(super) fn load_me(&mut self, store: &Store) {
        self.user_info.put(&store.settings.user_info);
        self.user_name.put(&store.settings.profile.user_name);
    }

    /// 名字改了：写进去（正在用的身份跟着改，见 Settings::mirror_persona），设置面板的名字框跟上
    pub(super) fn commit_me(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        let name = self.user_name.text.clone();
        Self::update(store, move |s| s.profile.user_name = name);
        fx.later(|w, _| w.settings.sync_names(&w.store));
    }

    /// 把此刻的名字、头像、我的信息存成一个新身份
    pub(super) fn add_persona(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        self.mark_born(id);
        Self::update(store, |s| {
            let name = if s.profile.user_name.trim().is_empty() { trf("身份 {}", &[&(s.personas.len() + 1)]) } else { s.profile.user_name.clone() };
            s.profile.user_name.clone_from(&name);
            s.personas.push(Persona { id, name, avatar: s.profile.user_avatar.clone(), info: s.user_info.clone() });
            s.active_persona = id;
        });
        self.load_fields(store);
    }

    /// 删掉一个身份：正在用的名字、头像、信息留着，只是不再属于哪个身份；锁定了它的角色不再换
    pub(super) fn delete_persona(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| {
            s.personas.retain(|p| p.id != id);
            if s.active_persona == id {
                s.active_persona = 0;
            }
            for c in s.characters.iter_mut().filter(|c| c.persona == id) {
                c.persona = 0;
            }
        });
        self.load_fields(store);
    }

    /// 上下文总结页上作者注释的输入框
    pub(super) fn load_note(&mut self) {
        let n = &self.chat_note;
        self.note_text.put(&n.text);
        self.depth.put(&n.depth.to_string());
        self.note_every.put(&n.every.to_string());
    }

    /// 作者注释改了：写回当前对话
    pub(super) fn commit_note(&mut self, fx: &mut Fx<World>) {
        let num = |e: &Edit| e.text.trim().parse::<u32>().ok();
        let n = &mut self.chat_note;
        n.text.clone_from(&self.note_text.text);
        n.depth = num(&self.depth).unwrap_or(n.depth);
        n.every = num(&self.note_every).unwrap_or(n.every);
        self.push_note(fx);
    }

    fn push_note(&self, fx: &mut Fx<World>) {
        let note = self.chat_note.clone();
        fx.later(move |w, _| {
            if w.chat.author_note != note {
                w.chat.author_note = note;
                w.chat.persist(&mut w.store);
            }
        });
    }
}

pub(super) fn pick_persona(w: &mut World, id: u64, fx: &mut Fx<World>) {
    w.use_persona(id, fx);
}

/// 作者注释的口吻
pub(super) fn set_note_role(w: &mut World, role: PresetRole) {
    w.studio.chat_note.role = role;
    if w.chat.author_note.role != role {
        w.chat.author_note.role = role;
        w.chat.persist(&mut w.store);
    }
}

impl Studio {
    /// 导出成 SillyTavern 的卡：PNG（头像里带着卡）或 JSON
    pub(super) fn export_st(&mut self, png: bool, store: &Store, fx: &mut Fx<World>) {
        let s = &store.settings;
        let Some(c) = s.character(self.character) else { return };
        let card = crate::data::card_export::card_value(s, c);
        let base = crate::data::outfile::safe_name(&c.name).unwrap_or_else(|| crate::i18n::tr("未命名").to_owned());
        let avatar = c.avatar.clone();
        let post = fx.post();
        self.io_task = Some(fx.spawn(async move {
            let (name, bytes) = if png {
                let bytes = post
                    .bg(async move {
                        let raw = (!avatar.is_empty()).then(|| std::fs::read(&avatar).ok()).flatten();
                        let img = crate::data::card_export::avatar_png(raw.as_deref())?;
                        crate::data::card_export::png_with_card(&img, &card).ok_or_else(|| crate::i18n::tr("头像转不成 PNG").to_owned())
                    })
                    .await;
                (format!("{base}.png"), bytes)
            } else {
                (format!("{base}.json"), serde_json::to_string_pretty(&card).map(String::into_bytes).map_err(|e| e.to_string()))
            };
            let note = crate::data::outfile::save_and_export(&post, name, bytes).await;
            post.send(move |w: &mut World, _| w.studio.io_note = Some(note.into()));
        }));
    }

    /// 复制一张角色卡：头像另存一份；只给 TA 用的世界树节点（连同子树）、正则脚本也复制一份给新卡
    pub(super) fn duplicate_character(&mut self, id: u64, store: &mut Store) {
        let s = &store.settings;
        let Some(c) = s.character(id).cloned() else { return };
        let rows: Vec<crate::data::store::WorldEntry> = crate::ai::prompt::character_world(&s.world, id).into_iter().cloned().collect();
        let regex: Vec<crate::data::store::RegexScript> = s.regex.iter().filter(|r| r.character == id).cloned().collect();
        let new_id = Self::next_id(store);
        let mut ids = std::collections::HashMap::new();
        for e in &rows {
            ids.insert(e.id, Self::next_id(store));
        }
        let regex_ids: Vec<u64> = regex.iter().map(|_| Self::next_id(store)).collect();
        let avatar = copy_avatar(&c.avatar, new_id);
        self.mark_born(new_id);
        Self::update(store, move |s| {
            let name = trf("{} 副本", &[&c.name]);
            s.characters.push(crate::data::store::CharacterCard { id: new_id, name, avatar, fav: false, ..c });
            for e in rows {
                let parent = ids.get(&e.parent).copied().unwrap_or(e.parent);
                let character = if e.character == id { new_id } else { e.character };
                s.world.push(crate::data::store::WorldEntry { id: ids[&e.id], parent, character, ..e });
            }
            for (r, rid) in regex.into_iter().zip(regex_ids) {
                s.regex.push(crate::data::store::RegexScript { id: rid, character: new_id, ..r });
            }
        });
        self.character = new_id;
        self.load_fields(store);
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
        let name = trf("角色卡-{}.json", &[&crate::data::outfile::safe_name(&c.name).unwrap_or_else(|| tr("未命名").to_owned())]);
        let text = prompt_io::character(c);
        self.save_prompts(text, name, fx);
    }

    /// 写进输出目录（和 AI 输出的文件同一处，手机上交给系统的“下载”），不覆盖已有的
    fn save_prompts(&mut self, text: String, name: String, fx: &mut Fx<World>) {
        let post = fx.post();
        self.io_task = Some(fx.spawn(async move {
            let note = crate::data::outfile::save_and_export(&post, name, Ok(text.into_bytes())).await;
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

/// 角色卡上用过的标签，排好序、去掉重复的
pub(super) fn all_tags(s: &crate::data::store::Settings) -> Vec<String> {
    let mut tags: Vec<String> = s.characters.iter().flat_map(|c| c.tags.iter().cloned()).collect();
    tags.sort();
    tags.dedup();
    tags
}

/// 头像另存一份（同一个目录，名字带上新卡的编号）；没有头像或者复制不了的用默认的
fn copy_avatar(path: &str, id: u64) -> String {
    if path.is_empty() {
        return String::new();
    }
    let p = std::path::Path::new(path);
    let ext = p.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    let stem = p.file_stem().map_or("avatar".into(), |s| s.to_string_lossy());
    let to = p.with_file_name(format!("{stem}-{id}{ext}"));
    std::fs::copy(p, &to).map_or(String::new(), |_| to.to_string_lossy().into_owned())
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
        let avatar = super::state::import_avatar(path.to_path_buf(), 0).unwrap_or_default();
        return Ok(Imported::Card(card, avatar));
    }
    if bytes.len() as u64 <= prompt_io::MAX_BYTES {
        if let Ok(file) = String::from_utf8(bytes.clone()).map_err(drop).and_then(|t| prompt_io::parse(&t).map_err(drop)) {
            return Ok(Imported::Prompts(file));
        }
    }
    card_import::parse(&bytes).map(|card| Imported::Card(card, String::new())).map_err(|_| tr("不是提示词文件，也不是 SillyTavern 角色卡").to_owned())
}

impl Studio {
    pub(super) fn add_quick(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        self.mark_born(id);
        Self::update(store, |s| s.quick.items.push(crate::data::store::QuickReply { id, label: trf("快捷回复 {}", &[&(s.quick.items.len() + 1)]), ..Default::default() }));
        self.quick = id;
        self.load_fields(store);
    }

    /// 加上几个常用的：代写、重新生成（已经有同样命令的不重复加）
    pub(super) fn add_common_quick(&mut self, store: &mut Store) {
        let common = [(crate::i18n::tr("代写"), "/impersonate"), (crate::i18n::tr("重新生成"), "/regenerate")];
        let ids: Vec<u64> = common.iter().map(|_| Self::next_id(store)).collect();
        Self::update(store, move |s| {
            for ((label, text), id) in common.into_iter().zip(ids) {
                if !s.quick.items.iter().any(|q| q.text.trim() == text) {
                    s.quick.items.push(crate::data::store::QuickReply { id, label: label.to_owned(), text: text.to_owned(), insert: false });
                }
            }
        });
        self.load_fields(store);
    }

    pub(super) fn delete_quick(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| s.quick.items.retain(|q| q.id != id));
        self.quick = 0;
        self.load_fields(store);
    }
}

impl Studio {
    /// 另外认的思考标签（AI 工作台的模型页）
    pub(super) fn load_think(&mut self, s: &crate::data::store::Settings) {
        self.think_tag.put(&s.think_tag);
    }

    pub(super) fn commit_think(&self, store: &mut Store) {
        let tag = self.think_tag.text.trim().to_owned();
        Self::update(store, move |s| s.think_tag = tag);
    }
}
