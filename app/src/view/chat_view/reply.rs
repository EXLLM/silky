//! 发送与回复：发出消息、开始与结束一次回复、流式输出的停止，回复的来源与工具调用。

use crate::view::chat::turn;

use silky_flat::*;

use crate::ai::backend::ReplyRequest;
use crate::ai::prompt;
use crate::i18n::trf;
use crate::consts::*;
use crate::data::store::{Attachment, Store, StoredTimer};
use crate::text::message::{Message, Role};

use super::*;
use crate::view::*;

/// 继续、代写这两种请求要做什么
#[derive(Clone, Copy)]
enum SpecialAsk {
    Continue(u64),
    Impersonate,
}

impl ChatView {
    pub(crate) fn cancel_stream(&mut self, store: &mut Store, fx: &mut Fx<World>) -> bool {
        // 正在等待（Esc 也能让它别等了）
        let stopped = self.stop_turn(false);
        // 群聊里还在想的成员也停下
        let thinking = self.crew.stop();
        // 流已自然结束（尾部仍在淡出）时不再吞掉 Esc
        let live = (self.stream_task.take().is_some() && self.messages.iter().any(|m| !m.done)) || thinking;
        if !live && !stopped {
            return false;
        }
        let now = silky_flat::now();
        for m in &mut self.messages {
            if !m.finalized {
                m.halt(now);
            }
        }
        self.prune_empty();
        // 停下的继续、代写：已经写出来的照样并进去、放进输入框
        if let Some(sp) = self.special.take() {
            self.settle_special(sp, fx);
        }
        self.persist(store);
        // 这一轮挡住的提醒
        self.arm_timers(fx);
        true
    }

    /// 回车发送经 InputView::submit 调到这里，输入框侧的状态已由它自己清理
    pub(in crate::view) fn send(&mut self, text: String, attachments: Vec<Attachment>, store: &mut Store, fx: &mut Fx<World>) {
        // 等待中收到新消息：等待被打断，AI 下面会看到
        self.stop_turn(true);
        self.stream_task = None;
        self.crew.stop();
        let now = silky_flat::now();
        for m in &mut self.messages { m.halt(now); }
        self.prune_empty();
        // 为即将追加的用户消息与回复各留一格
        self.make_room(2, store, fx);
        let message_bytes = store.settings.message_limit.message_bytes();
        let mut m = Message::completed_with_limit(fresh_id(), Role::User, text, message_bytes);
        // 附件先出来（缩略图解好了才出来，见 render_attachments），文字跟在后面
        m.attach_in = (!attachments.is_empty()).then_some(f64::NAN);
        // 气泡这层底也跟着文字晚一点出来（平常刚发出的提问气泡随整条消息一起升上来）
        m.surface_enters = !attachments.is_empty();
        m.attachments = attachments;
        self.messages.push(m);
        // 移动端发通知要用户同意：趁用户在前台操作时问（系统只问一次），回复写完时才发得出去
        if store.settings.notify.enabled {
            silky_flat::platform::request_notification_permission();
        }
        self.start_reply(store, fx);
    }

    /// /send：发一条消息，不让 AI 回
    pub(crate) fn push_user(&mut self, text: String, store: &mut Store, fx: &mut Fx<World>) {
        self.make_room(1, store, fx);
        let message_bytes = store.settings.message_limit.message_bytes();
        self.messages.push(Message::completed_with_limit(fresh_id(), Role::User, text, message_bytes));
        self.scroll.borrow_mut().stick_bottom();
        self.persist(store);
    }

    /// 即将追加 k 条消息：开启消息限制时，超出设定条数的较早消息移进 archived。
    /// 追加前预留位置，避免提问与回复追加后稳态比设置的上限多两条。
    /// 正在收起的消息不占名额：它们零点几秒后就会移除。重试 / 编辑列表里第一条提问时，后文全在收起，
    /// 把它们算进去就会把这条提问本身移进 archived，发出去的上下文里一条提问都没有
    /// 正在编辑的消息也可能被移走（定时提醒、等待结束时 AI 自己接着说）：输入框退出编辑。
    /// 否则提交时找不到那条消息，改好的内容（可能是一条回复）会被当成用户的新提问发出去
    pub(in crate::view) fn make_room(&mut self, k: usize, store: &Store, fx: &mut Fx<World>) {
        let live = self.messages.iter().filter(|m| m.collapse.is_none()).count();
        let over = store.settings.message_limit.get().map_or(0, |limit| (live + k).saturating_sub(limit).min(self.messages.len()));
        if over > 0 {
            if self.editing.is_some_and(|id| self.messages[..over].iter().any(|m| m.id == id)) {
                self.editing = None;
                self.edit_gone = true;
            }
            let dy = self.hidx.top_at(over) - PAD_PX;
            // 移走的消息上没响的定时提醒交给留下来的消息：archived 里的不计时
            let timers: Vec<StoredTimer> = self.messages[..over].iter_mut().filter(|m| usable(m)).flat_map(|m| std::mem::take(&mut m.timers)).collect();
            if let Some(m) = self.messages[over..].iter_mut().find(|m| usable(m)) {
                m.timers.extend(timers);
            }
            self.archived.extend(self.messages.drain(..over).filter_map(|m| stored(&m, None)));
            self.hidx.remove_front(over);
            self.active_from = self.active_from.saturating_sub(over);
            self.scroll.borrow_mut().shift(-dy.max(0.0));
            self.plan.clear();
            self.invalidate_content_h();
        }
        self.active_from = self.active_from.min(self.messages.len());
        self.flush_edit_gone(fx);
    }

    /// 对方的动作引出的回复：滚到底部，AI 自己接着行动的次数重新数
    pub(in crate::view) fn start_reply(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        self.wakes = 0;
        self.scroll.borrow_mut().stick_bottom();
        // 群聊：各个成员自己决定说不说话（见 chat/group.rs）
        if store.settings.group(self.group).is_some() {
            self.persist(store);
            self.crew_start(store, fx);
            return;
        }
        self.request_reply(store, fx);
    }

    /// 继续：接着这条回复（列表里最后一条发给 AI 的消息）往下写，写完并进它（SillyTavern 的 Continue）
    pub(crate) fn continue_reply(&mut self, id: u64, store: &mut Store, fx: &mut Fx<World>) {
        if self.busy() || self.messages.iter().rev().find(|m| sent(m)).map(|m| (m.id, m.role)) != Some((id, Role::Assistant)) {
            return;
        }
        self.scroll.borrow_mut().stick_bottom();
        self.make_room(1, store, fx);
        self.request_with(Some(SpecialAsk::Continue(id)), store, fx);
    }

    /// 代写：AI 以用户的口吻写下一句，写完放进输入框（SillyTavern 的 Impersonate）
    pub(crate) fn impersonate(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        if self.busy() {
            return;
        }
        self.scroll.borrow_mut().stick_bottom();
        self.make_room(1, store, fx);
        self.request_with(Some(SpecialAsk::Impersonate), store, fx);
    }

    /// 拼提示词时宏改过的全局变量写进设置
    pub(in crate::view) fn commit_globals(&self, store: &mut Store) {
        if let Some(g) = self.globals.borrow_mut().take() {
            store.update_settings(|s| s.global_vars = g);
        }
    }

    /// 还有回复在写、在等工具、群聊成员在想
    pub(crate) fn busy(&self) -> bool {
        self.turn.is_some() || self.special.is_some() || self.messages.iter().any(|m| !m.done && !m.error) || self.crew.busy()
    }

    /// 继续、代写写完（或停下）：继续的已经写在原来那条回复里，代写的放进输入框、临时的那条收起
    pub(in crate::view) fn settle_special(&mut self, sp: Special, fx: &mut Fx<World>) {
        match sp {
            Special::Continue { target, .. } => {
                if let Some(i) = self.index_of(target) {
                    self.touch_summary(i);
                    self.active_from = self.active_from.min(i);
                }
            }
            Special::Impersonate { temp } => {
                let Some(ti) = self.index_of(temp) else { return };
                let got = (!self.messages[ti].error).then(|| self.messages[ti].history_text().to_owned()).filter(|t| !t.trim().is_empty());
                self.collapse_message(temp, self.layout_gen, false);
                let Some(got) = got else { return };
                let text = crate::text::markdown::strip_think(&got).trim().to_owned();
                self.to_root(fx, move |w, fx| w.put_draft(&text, fx));
            }
        }
    }

    /// 追加一条等待中的回复并发起请求：上下文是此刻列表里的全部有效消息（不含错误提示与正在收起的）
    pub(in crate::view) fn request_reply(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        self.request_with(None, store, fx);
    }

    /// 同 request_reply；ask 为继续、代写时末尾补一句要求，回复写进临时的一条（不执行工具标记）
    fn request_with(&mut self, ask: Option<SpecialAsk>, store: &mut Store, fx: &mut Fx<World>) {
        // 继续：写进原来那条回复
        let target = match ask {
            Some(SpecialAsk::Continue(id)) => self.index_of(id).map(|i| (id, i)),
            _ => None,
        };
        let (bot_id, bot_index) = target.unwrap_or((fresh_id(), self.messages.len()));
        let message_bytes = store.settings.message_limit.message_bytes();
        let reply = Message::streaming_with_limit(bot_id, Role::Assistant, message_bytes);

        // 先落盘用户消息：回复途中退出也不会丢掉提问
        self.persist(store);
        let settings = store.settings.clone();
        let cast = self.vn_stage.then(|| self.stage_cast(&settings.vn.characters));
        let stage = cast.as_deref().and_then(crate::ai::stage::prompt).map(|d| prompt::custom_or(&settings, prompt::BuiltinKey::Stage, d));
        let syntax = crate::ai::tools::Syntax::for_reply(&settings);
        let mcp = self.backend.mcp_tools(&settings.mcp);
        // 走原生调用时本地 agent 与 MCP 的工具随请求发出（开着哪种发哪种）
        let native = crate::ai::native::native_for(&settings);
        let mut tool_set = crate::ai::native::ToolSet::default();
        if native {
            if syntax.has_agent() {
                tool_set.add_agent(crate::ai::agent::tool_specs(false, settings.search.configured()));
            }
            if syntax.has_mcp() {
                tool_set.add_mcp(&mcp);
            }
        }
        let native = native && !tool_set.is_empty();
        let mut tools = tool_prompt(&syntax, &settings, cast.as_deref(), &mcp, self.project, native);
        // 还没做完的任务清单每次都带着：上下文再长、旧消息折起来了，AI 也记得做到哪了
        if let (Some(p), Some(todo)) = (&mut tools.agent, self.todo().filter(|t| !turn::todo_done(t))) {
            p.push_str(&format!("\n\nThe current todo list (the latest one you wrote with todo):\n{}", crate::ai::agent::todo_text(&todo)));
        }
        let (mut history, recognize) = self.reply_context(&syntax, &settings, 0);
        if let Some(ask) = ask {
            let (user, char_name) = prompt::names(&settings, settings.character(self.character));
            let text = match ask {
                SpecialAsk::Continue(_) => prompt::custom_or(&settings, prompt::BuiltinKey::Continue, prompt::CONTINUE_NUDGE.to_owned()),
                SpecialAsk::Impersonate => prompt::custom_or(&settings, prompt::BuiltinKey::Impersonate, prompt::IMPERSONATE.to_owned()),
            };
            history.push(crate::ai::backend::CtxMsg::new(Role::User, text.replace("{{user}}", user).replace("{{char}}", char_name)));
            self.special = Some(match ask {
                SpecialAsk::Continue(target) => Special::Continue { target, from: self.index_of(target).map_or(0, |i| self.messages[i].text.len()) },
                SpecialAsk::Impersonate => Special::Impersonate { temp: bot_id },
            });
        }
        let (system, layout) = self.system_prompts(&settings, tools, stage, store);
        self.commit_globals(store);
        let call_tags = syntax.call_tags();
        let prefix = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            system.hash(&mut h);
            layout.hash(&mut h);
            tool_set.specs.iter().for_each(|t| t.name.hash(&mut h));
            h.finish()
        };
        // 对方的话引出的请求开始新的一轮（这时还没有要传回的思考块）
        if self.wakes == 0 {
            self.prefix_stable = true;
        } else if prefix != self.last_prefix {
            self.prefix_stable = false;
        }
        self.last_prefix = prefix;
        let same_prefix = self.prefix_stable;
        // 有行动工具时回复可能什么都不说：有了正文才进列表（见 turn.rs）。生成图片、视频的标记也要过这一道
        if target.is_some() {
            self.messages[bot_index].reopen();
        } else if syntax.any() && ask.is_none() {
            let mut t = turn::Turn::new(reply, syntax);
            t.native.targets = std::mem::take(&mut tool_set.targets);
            self.turn = Some(t);
        } else {
            self.messages.push(reply);
        }
        let tools = if native { tool_set.specs } else { Vec::new() };
        let mut settings = settings;
        crate::ai::preset::apply_params(&mut settings);
        let req = ReplyRequest { settings, history, system, layout, recognize, tools, call_tags, same_prefix };
        self.stream_task = Some(self.backend.request_reply(req, bot_id, bot_index, fx));
    }

    /// 联网搜索找到的网页，挂在这条回复上（回复上方那行说明点开后列出来）
    pub(crate) fn set_reply_sources(&mut self, index: usize, id: u64, sources: Vec<crate::data::store::WebSource>) {
        if self.turn.as_ref().is_some_and(|t| t.is_for(id)) {
            self.reveal_pending();
        }
        if let Some(m) = self.message_mut_at(index, id) {
            m.sources = sources.into();
        }
    }

    /// 展开 / 收起回复底下第 i 次调用的结果（见 calls.rs）
    pub(crate) fn toggle_call(&mut self, id: u64, i: usize) {
        let now = crate::motion::spring::now();
        if let Some(m) = self.messages.iter().find(|m| m.id == id) {
            m.strip.toggle(i, now);
        }
    }

    /// 展开 / 收起一条回复联网搜索找到的网页
    pub(crate) fn toggle_sources(&mut self, id: u64) {
        let now = crate::motion::spring::now();
        if let Some(m) = self.messages.iter().find(|m| m.id == id) {
            m.sources_card.toggle(now);
        }
    }

    /// 回复上方的说明（联网搜索的进展与结果）
    pub(crate) fn set_reply_note(&mut self, index: usize, id: u64, note: Option<Str>) {
        if self.turn.as_ref().is_some_and(|t| t.is_for(id)) {
            self.reveal_pending();
        }
        if let Some(m) = self.message_mut_at(index, id) {
            m.note = note;
        }
    }

    /// 网络线程送来的一段回复。返回 false 表示消息已不存在或已定稿（被取消），调用方应停止
    pub(crate) fn push_reply(&mut self, index: usize, id: u64, chunk: &str, store: &mut Store, fx: &mut Fx<World>) -> bool {
        if self.turn.as_ref().is_some_and(|t| t.is_for(id)) {
            return self.turn_push(chunk, store, fx);
        }
        let Some(m) = self.message_mut_at(index, id) else { return false;
        };
        if m.finalized || m.done {
            return false;
        }
        m.push(chunk, silky_flat::now());
        true
    }

    /// 回复结束（err 为 Some 表示失败）。失败且尚无内容时整条显示为错误提示；已有内容则在末尾注明中断原因
    pub(crate) fn finish_reply(&mut self, index: usize, id: u64, err: Option<String>, store: &mut Store, fx: &mut Fx<World>) {
        if self.turn.as_ref().is_some_and(|t| t.is_for(id)) {
            self.turn_finish(err, store, fx);
            return;
        }
        self.end_reply(index, id, err, store, fx);
    }

    /// 回复到此结束：err 与内容为空的处理见 finish_reply
    pub(in crate::view) fn end_reply(&mut self, index: usize, id: u64, err: Option<String>, store: &mut Store, fx: &mut Fx<World>) {
        if let Some(sp) = self.special.filter(|s| s.stream() == id) {
            self.special = None;
            // 继续一个字都没写就失败了：原来那条不动，原因写在输入框上方。代写失败照普通回复显示成错误提示
            let failed = err.is_some() && self.message_mut_at(index, id).is_none_or(|m| m.text.is_empty());
            let added = match sp {
                Special::Continue { from, .. } => self.message_mut_at(index, id).is_some_and(|m| m.text.len() > from),
                Special::Impersonate { .. } => true,
            };
            if !failed || matches!(sp, Special::Continue { .. }) {
                if let Some(m) = self.message_mut_at(index, id) {
                    m.flush_stage(silky_flat::now());
                    m.mark_done();
                }
                if let (Some(e), false) = (err, added) {
                    let note: Str = trf("继续生成失败：{}", &[&e]).into();
                    self.to_root(fx, move |w, _| w.input.set_note(Some(note)));
                }
                self.settle_special(sp, fx);
                self.persist(store);
                return;
            }
        }
        let Some(m) = self.message_mut_at(index, id) else { return;
        };
        if m.finalized {
            return;
        }
        let now = silky_flat::now();
        m.flush_stage(now);
        match err {
            Some(e) if m.text.is_empty() => {
                m.error = true;
                m.push(&e, now);
            }
            Some(e) => m.push(&format!("\n\n（连接中断：{e}）"), now),
            // 只写了生成图片、视频的标记：图就是这条回复的内容
            None if m.text.is_empty() && !m.has_media() => {
                m.error = true;
                m.push("模型没有返回任何内容", now);
            }
            None => {}
        }
        if !m.done {
            // mark_done 而非 finalize：让尾部 EDGE_WINDOW 个字符按 DRAIN_TAU 淡出，
            // 直接 finalize 会把 shown 瞬时拉到全长，造成收尾爆闪
            m.mark_done();
        }
        let done = (!m.error && !m.text.is_empty()).then(|| m.text.clone());
        self.persist(store);
        if let Some(text) = done {
            self.to_root(fx, move |w, fx| w.replied(id, &text, fx));
            self.maybe_summarize(false, store, fx);
        }
    }
}
