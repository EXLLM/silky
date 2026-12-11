//! 提示词：系统提示词、回复的上下文、预览、世界书扫描、开场白、自动总结。

use crate::view::chat::media_gen;

use silky_flat::*;

use crate::ai::backend::{CtxMsg, Endpoint, RecognizeJob};
use crate::ai::prompt;
use crate::data::store::{now_ms, Attachment, ConvSummary, GreetingMode, Settings, Store, StoredRole};
use crate::text::message::{Message, Role};

use crate::i18n::tr;

use super::*;
use crate::view::*;

impl ChatView {
    /// 这次请求的提示词（见 prompt.rs）
    pub(in crate::view) fn system_prompts(&self, settings: &Settings, tools: ToolPrompts, stage: Option<String>, store: &Store,
    ) -> (Vec<String>, crate::ai::preset::Layout) {
        self.system_prompts_for(settings, tools, stage, store, self.character, None, self.summary.as_ref().map(|s| s.text.as_str()))
    }

    /// 以这张角色卡的身份请求时的提示词。group：群聊里这个成员的群聊说明；summary：带上的对话总结
    #[allow(clippy::too_many_arguments)]
    pub(in crate::view) fn system_prompts_for(
        &self,
        settings: &Settings,
        tools: ToolPrompts,
        stage: Option<String>,
        store: &Store,
        character: u64,
        group: Option<String>,
        summary: Option<&str>,
    ) -> (Vec<String>, crate::ai::preset::Layout) {
        let briefs = store.project_briefs(self.project, self.conv_id);
        let scan = self.world_scan(settings);
        let recent = self.world_recent();
        let (len, fired) = (self.chat_len(), std::cell::RefCell::new(Vec::new()));
        let timed = self.timed.borrow().clone();
        let env = self.macro_env(settings, character);
        let out = crate::ai::preset::arrange(&prompt::Inputs {
            settings,
            project: settings.project(self.project),
            character: settings.character(character),
            briefs: &briefs,
            summary,
            scan: &scan,
            tools: tools.acts,
            gen: tools.gen,
            mcp: tools.mcp,
            agent: tools.agent,
            stage,
            group,
            note: self.note_due(),
            recent: &recent,
            len,
            timed: Some(&timed),
            fired: Some(&fired),
            env: Some(&env),
        });
        // 宏改过的变量：对话的写回对话，全局的等发请求的地方写进设置
        *self.vars.borrow_mut() = env.vars.into_inner();
        let globals = env.globals.into_inner();
        if globals != settings.global_vars {
            *self.globals.borrow_mut() = Some(globals);
        }
        // 真要发出去了：新触发的世界树节点记下这一刻，粘滞、冷却从这里数
        let mut timed = self.timed.borrow_mut();
        for id in fired.into_inner() {
            timed.insert(id, len as u32);
        }
        out
    }

    /// 发给 AI 的上下文，以及发请求前要先识别的附件。工具标记换成设置里的写法，总结过的消息不再发原文
    /// me：群聊里从这个成员（角色卡 id）的视角看：TA 自己说的是 assistant，别人的话以【名字】开头、作为对方说的话，
    /// 不显示的上下文只带 TA 自己的（见 chat/group.rs）。0 为单人对话
    pub(in crate::view) fn reply_context(&self, syntax: &crate::ai::tools::Syntax, settings: &Settings, me: u64) -> (Vec<CtxMsg>, Vec<RecognizeJob>) {
        let media = &settings.media;
        // 裁判开着的群聊里每个成员用自己的总结（共用的总结里有别人没感知到的事）
        let judged = me != 0 && settings.group(self.group).is_some_and(|g| g.sight == crate::data::store::GroupSight::Judge);
        let covered = if judged { self.views.iter().find(|v| v.who == me).map(|v| &v.summary) } else { self.summary.as_ref() };
        let covered = covered.map_or(0, |s| s.covered).saturating_sub(self.archived.len());
        let user = prompt::names(settings, None).0;
        let name_of = |id: u64| settings.character(id).map_or_else(|| tr("未命名").to_owned(), |c| c.name.trim().to_owned());
        let msgs: Vec<&Message> = self.messages.iter().filter(|m| usable(m)).collect();
        // 最近几条带媒体的消息发原件，更早的只留文字：每次都带着整个对话的图片，请求会越来越大
        let originals: Vec<u64> = msgs
            .iter()
            .rev()
            .filter(|m| m.attachments.iter().any(|a| media.native_for(a.kind)))
            .take(media.native.keep as usize)
            .map(|m| m.id)
            .collect();
        let mut out: Vec<CtxMsg> = Vec::new();
        let mut jobs: Vec<RecognizeJob> = Vec::new();
        // 附件放进 cur：聊天模型直接收、已有识别结果的接上结果、还没识别的排进识别、都不行的说一声看不到
        let attach = |cur: &mut CtxMsg, at: usize, m: &Message, index: usize, a: &Attachment, jobs: &mut Vec<RecognizeJob>| {
            if media.native_for(a.kind) && originals.contains(&m.id) {
                cur.media.push(a.clone());
            } else if !a.note.is_empty() {
                cur.text.push_str(&attachment_note(a, &a.note));
            } else if media.recognizer(a.kind).is_some_and(|r| r.enabled && !r.model.trim().is_empty()) && jobs.len() < MAX_RECOGNIZE {
                jobs.push(RecognizeJob { msg: m.id, index, at, att: a.clone() });
            } else {
                cur.text.push_str(&format!("{ATTACH_MARK}{}（{}）：看不到内容]", a.name, a.kind.label()));
            }
        };
        let total = msgs.len();
        let character = self.character;
        for (i, m) in msgs.into_iter().enumerate().skip(covered) {
            // 隐藏的消息不发：总结覆盖到的位置按所有消息数，所以在这里跳过而不是先滤掉
            if m.ghost {
                continue;
            }
            // 群聊里别人说的话：只有看得见的正文（舞台标记里有 TA 的内心），作为对方的话
            let is_user = m.role == Role::User;
            let theirs = me != 0 && !(m.role == Role::Assistant && m.speaker == me);
            // 裁判判过的：没感知到的整条不发，只感知到一部分的只发那一部分
            let sense = if theirs && judged { m.heard.as_ref().and_then(|p| p.of(me)) } else { None };
            let by = if is_user { user.to_owned() } else { name_of(m.speaker) };
            let mut cur = if let Some(h) = sense {
                // 没感知到的是空的：不发。挂在后面、属于 TA 自己的上下文照发
                let part = if h.get == crate::data::store::Sense::Part { crate::ai::group::partly(&by, &h.part) } else { String::new() };
                CtxMsg::new(Role::User, part)
            } else {
                // 只给要发出的那份文字套正则，保存与显示仍使用各自的文本
                let text = if theirs && !is_user { &m.text } else { m.history_text() };
                let text = crate::text::regex_script::for_prompt(text, is_user, total - 1 - i, character);
                if !theirs {
                    CtxMsg::new(m.role, crate::text::markdown::strip_think(&text).into_owned())
                } else if is_user {
                    CtxMsg::new(Role::User, crate::ai::group::quoted(&by, &text))
                } else {
                    let said = crate::text::markdown::strip_think(&text);
                    CtxMsg::new(Role::User, if said.trim().is_empty() { String::new() } else { crate::ai::group::quoted(&by, &said) })
                }
            };
            // AI 生成的图片、视频不放在回复里（多数接口不收 assistant 消息里的图片）：跟在后面，作为程序的通知交回给它
            let made = !theirs && m.role == Role::Assistant && m.attachments.iter().any(|a| !a.gen.is_empty());
            // 只有思维链、没有正文的回复：不留空消息（有的接口会拒绝）
            if !cur.text.is_empty() {
                if cur.role == Role::Assistant {
                    cur.text = syntax.localize(&cur.text).into_owned();
                }
                let at = out.len();
                // 别的成员生成的图片不发：识别出来的说明也是 TA 的
                for (index, a) in m.attachments.iter().enumerate().filter(|(_, a)| (!made || a.gen.is_empty()) && !(theirs && m.role == Role::Assistant) && sense.is_none()) {
                    attach(&mut cur, at, m, index, a, &mut jobs);
                }
                out.push(cur);
            }
            for h in m.hidden.iter().filter(|h| me == 0 || h.by == me) {
                // 回复的原生记录：正文为空，挂在一条空的 assistant 消息上，和那条回复并到一起（见 backend.rs 的 native_history）
                if let Some(rec) = &h.native {
                    out.push(CtxMsg { native: Some(rec.clone()), ..CtxMsg::new(Role::Assistant, String::new()) });
                }
                // 通知是程序写的，AI 自己没说出声的话也是
                if !h.text.is_empty() {
                    out.push(CtxMsg { call: h.call.clone(), ..CtxMsg::new(h.role, syntax.localize(&h.text).into_owned()) });
                }
            }
            if made {
                let at = out.len();
                let mut note = CtxMsg::new(Role::User, String::new());
                for (index, a) in m.attachments.iter().enumerate().filter(|(_, a)| !a.gen.is_empty()) {
                    note.text.push_str(&media_gen::made_note(a));
                    attach(&mut note, at, m, index, a, &mut jobs);
                }
                out.push(note);
            }
        }
        // 对话以开场白开头时补一条：有的接口拒绝 assistant 打头的上下文，裁剪时开场白就被丢掉了
        match out.first().map(|m| m.role) {
            None => out.push(CtxMsg::new(Role::User, crate::ai::tools::greeting_note())),
            Some(Role::Assistant) => {
                out.insert(0, CtxMsg::new(Role::User, crate::ai::tools::opening_note()));
                for j in &mut jobs {
                    j.at += 1;
                }
            }
            Some(Role::User) => {}
        }
        (out, jobs)
    }

    /// 这个对话下一次请求带的提示词（工作台里显示）
    pub(crate) fn prompt_preview(&self, store: &Store) -> Vec<prompt::Block> {
        self.with_preview_inputs(store, prompt::assemble)
    }

    /// 用了对话预设时，这个对话下一次请求按预设排好的提示词（工作台的预设页显示）
    pub(crate) fn preset_preview(&self, store: &Store) -> crate::ai::preset::Layout {
        self.with_preview_inputs(store, |i| crate::ai::preset::arrange(i).1)
    }

    pub(in crate::view) fn with_preview_inputs<R>(&self, store: &Store, f: impl FnOnce(&prompt::Inputs) -> R) -> R {
        let settings = &store.settings;
        let syntax = crate::ai::tools::Syntax::for_reply(settings);
        let cast = self.vn_stage.then(|| self.stage_cast(&settings.vn.characters));
        let tools = tool_prompt(&syntax, settings, cast.as_deref(), &self.backend.mcp_tools(&settings.mcp), self.project, crate::ai::native::native_for(settings));
        let stage = cast.as_deref().and_then(crate::ai::stage::prompt).map(|d| prompt::custom_or(settings, prompt::BuiltinKey::Stage, d));
        let briefs = store.project_briefs(self.project, self.conv_id);
        let scan = self.world_scan(settings);
        let recent = self.world_recent();
        let timed = self.timed.borrow().clone();
        let env = self.macro_env(settings, self.character);
        f(&prompt::Inputs {
            settings,
            project: settings.project(self.project),
            character: settings.character(self.character),
            briefs: &briefs,
            summary: self.summary.as_ref().map(|s| s.text.as_str()),
            scan: &scan,
            tools: tools.acts,
            gen: tools.gen,
            mcp: tools.mcp,
            agent: tools.agent,
            stage,
            group: None,
            note: self.note_due(),
            recent: &recent,
            len: self.chat_len(),
            timed: Some(&timed),
            fired: None,
            env: Some(&env),
        })
    }

    /// 这次请求要插的作者注释：对话里的消息数按 every 取余（SillyTavern 的插入频率）
    pub(in crate::view) fn note_due(&self) -> Option<&crate::data::store::AuthorNote> {
        self.author_note.due(self.chat_len()).then_some(&self.author_note)
    }

    /// 宏展开时看得到的：名字、最近的消息、对话变量与全局变量（改了的不会写回，见 system_prompts_for）
    pub(in crate::view) fn macro_env<'a>(&'a self, settings: &'a Settings, character: u64) -> crate::ai::macros::Env<'a> {
        let (user, char_name) = prompt::names(settings, settings.character(character));
        let last_of = |role: Option<Role>| self.messages.iter().rev().filter(|m| sent(m)).find(|m| role.is_none_or(|r| m.role == r)).map_or("", |m| m.history_text());
        let group = match settings.group(self.group) {
            Some(g) => g.members.iter().filter_map(|id| settings.character(*id)).map(|c| c.name.trim()).collect::<Vec<_>>().join(", "),
            None => char_name.to_owned(),
        };
        let globals = self.globals.borrow().clone().unwrap_or_else(|| settings.global_vars.clone());
        crate::ai::macros::Env {
            group,
            last: [last_of(None), last_of(Some(Role::User)), last_of(Some(Role::Assistant))],
            len: self.chat_len(),
            model: &settings.model,
            seed: self.conv_id.unwrap_or(0),
            vars: self.vars.clone(),
            globals: std::cell::RefCell::new(globals),
            ..crate::ai::macros::Env::basic(user, char_name)
        }
    }

    /// 对话里有几条消息（含移出列表的较早消息）
    pub(in crate::view) fn chat_len(&self) -> usize {
        self.archived.len() + self.messages.iter().filter(|m| usable(m)).count()
    }

    /// 世界树、技能的关键词在这段文字里找：最近几条发给 AI 的消息（条数见世界树的设置）
    pub(in crate::view) fn world_scan(&self, settings: &Settings) -> String {
        let depth = settings.world_opts.scan_depth.max(1) as usize;
        let scan: Vec<&str> = self.messages.iter().rev().filter(|m| sent(m)).take(depth).map(|m| m.text.as_str()).collect();
        scan.join("\n")
    }

    /// 最近发给 AI 的消息，新的在前（世界树的节点可以各自看得更远）
    pub(in crate::view) fn world_recent(&self) -> Vec<&str> {
        self.messages.iter().rev().filter(|m| sent(m)).take(crate::ai::world::MAX_SCAN_MSGS).map(|m| m.text.as_str()).collect()
    }

    /// 新对话开始：角色有开场白时说出来
    pub(crate) fn greet(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        if !self.messages.is_empty() || self.conv_id.is_some() {
            return;
        }
        let message_bytes = store.settings.message_limit.message_bytes();
        // 群聊：各成员自己的开场白
        if store.settings.group(self.group).is_some() {
            self.greet_group(store, fx);
            return;
        }
        let s = &store.settings;
        let Some(card) = s.character(self.character) else { return;
        };
        match card.greeting_mode {
            GreetingMode::None => {}
            GreetingMode::Custom => {
                // 开场白里的宏（{{user}}、{{time}}……）在说出来时展开，同 SillyTavern
                let text = crate::ai::macros::expand(card.pick_greeting(now_ms()), &self.macro_env(s, self.character));
                if !text.is_empty() {
                    self.messages.push(Message::restored_with_limit(fresh_id(), Role::Assistant, text, message_bytes));
                    self.persist(store);
                    self.scroll.borrow_mut().stick_bottom();
                }
            }
            GreetingMode::Ai if s.configured() && !s.model.trim().is_empty() => self.start_reply(store, fx),
            GreetingMode::Ai => {}
        }
    }

    /// 识别模型给出的结果记在附件上：下次不用再识别
    pub(crate) fn set_attachment_note(&mut self, msg: u64, index: usize, note: String, store: &mut Store) {
        let Some(a) = self.messages.iter_mut().find(|m| m.id == msg).and_then(|m| m.attachments.get_mut(index)) else { return;
        };
        a.note = note;
        self.persist(store);
    }

    /// 这条消息的位置（从整个对话的开头数）。它改了、没了：总结里写的是旧内容，作废
    pub(in crate::view) fn touch_summary(&mut self, i: usize) {
        let at = self.archived.len() + self.messages[..i].iter().filter(|m| usable(m)).count();
        if self.summary.as_ref().is_some_and(|s| at < s.covered) {
            self.summary = None;
        }
        self.views.retain(|v| at >= v.summary.covered);
        // 正在总结的那一段里有它：总结回来时写的是旧内容，记下的位置也对不上了（删掉一条，后面一条没总结过的原文就不再发）
        if self.summary_task.as_ref().is_some_and(|(_, end)| at < *end) {
            self.summary_task = None;
        }
    }

    /// 回复写完后看一眼要不要总结。force：用户点了“立即总结”，不看积累了多少条，最近的消息也总结进去
    pub(crate) fn maybe_summarize(&mut self, force: bool, store: &Store, fx: &mut Fx<World>) {
        let s = store.settings.clone();
        if (!s.summary.enabled && !force) || self.summary_task.is_some() || self.turn.is_some() || !s.configured() {
            return;
        }
        if s.group(self.group).is_some_and(|g| g.sight == crate::data::store::GroupSight::Judge) {
            self.summarize_members(force, store, fx);
            return;
        }
        // 附件的内容也算对话内容：总结过的消息不再发原文，这里不写进去就丢了
        let with_notes = |text: &str, atts: &[Attachment]| {
            let mut t = crate::text::markdown::strip_think(text).into_owned();
            for a in atts.iter().filter(|a| !a.note.is_empty()) {
                t.push_str(&attachment_note(a, &a.note));
            }
            t
        };
        let all: Vec<(Role, String)> = self
            .archived
            .iter()
            .map(|m| (if m.role == StoredRole::User { Role::User } else { Role::Assistant }, with_notes(&m.text, &m.attachments)))
            .chain(self.messages.iter().filter(|m| usable(m)).map(|m| (m.role, if m.ghost { String::new() } else { with_notes(m.history_text(), &m.attachments) })))
            .collect();
        let done = self.summary.as_ref().map_or(0, |x| x.covered).min(all.len());
        let end = all.len().saturating_sub(if force { 0 } else { s.summary.keep as usize });
        let every = if self.project != 0 { s.summary.project_every } else { s.summary.every }.max(1) as usize;
        if end <= done || (!force && end - done < every) {
            return;
        }
        let memory = s.memory.enabled && s.memory.auto;
        let previous = self.summary.as_ref().map(|x| x.text.as_str());
        let base = prompt::custom_or(&s, prompt::BuiltinKey::Summary, prompt::SUMMARY_SYSTEM.to_owned());
        let (system, user, taken) = prompt::summary_request(previous, &all[done..end], memory, base);
        // 一次放不下的留着原文，这次总结完接着总结下一段
        let (end, more) = (done + taken, done + taken < end);
        let msgs = vec![serde_json::json!({ "role": "system", "content": system }), serde_json::json!({ "role": "user", "content": user })];
        let fut = self.backend.complete(Endpoint::chat(&s, &s.summary.model), msgs);
        let post = fx.post();
        let task = fx.spawn(async move {
            let reply = fut.await;
            post.send(move |w: &mut World, fx| {
                w.chat.summary_task = None;
                let Ok(reply) = reply else { return };
                let (text, facts) = prompt::parse_summary(&reply);
                if text.is_empty() {
                    return;
                }
                w.chat.summary = Some(ConvSummary { text, covered: end, at: now_ms() });
                for fact in facts {
                    let (id, at) = (w.store.next_item_id(), now_ms());
                    w.store.update_settings(|x| {
                        prompt::remember(&mut x.memory.items, &fact, id, at);
                    });
                }
                w.chat.persist(&mut w.store);
                if more {
                    w.chat.maybe_summarize(force, &w.store, fx);
                }
            });
        });
        self.summary_task = Some((task, end));
    }

    /// 正在总结
    pub(crate) fn summarizing(&self) -> bool {
        self.summary_task.is_some()
    }
}
