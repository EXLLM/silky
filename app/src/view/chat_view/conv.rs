//! 对话的切换与落盘：保存、新建、丢弃、载入对话，把旧页分出去。

use crate::view::chat::{render, turn};
use std::rc::Rc;

use silky_flat::*;

use crate::data::store::{Store, StoredMsg, StoredRole};
use crate::motion::scroll::Scroll;
use crate::text::height_index::HeightIndex;
use crate::text::message::{Message, Role};

use crate::view::chat::avatars::Avatars;
use crate::view::chat::msg_actions::MsgActions;

use super::*;
use crate::view::*;

impl ChatView {
    /// 把当前对话（不含错误提示与空消息）写入记录
    pub(in crate::view) fn persist(&mut self, store: &mut Store) {
        self.save_now(store);
        let orphans = std::mem::take(&mut self.orphans);
        if !orphans.is_empty() {
            store.release_attachments(&orphans);
        }
    }

    pub(crate) fn save_now(&mut self, store: &mut Store) {
        // 长对话有几十 MB：上次存下的那份按位置对上，没变的原文共用，不整个复制一遍
        let prev = self.conv_id.and_then(|id| store.get(id)).map_or(&[][..], |c| &c.messages[..]);
        let mut prev = prev.iter().skip(self.archived.len());
        let live = self.messages.iter().filter(|m| usable(m)).filter_map(|m| stored(m, prev.next()));
        let msgs: Vec<StoredMsg> = self.archived.iter().cloned().chain(live).collect();
        // 总结到的位置已经没有消息了：总结里有被删掉的内容
        if self.summary.as_ref().is_some_and(|s| s.covered > msgs.len()) {
            self.summary = None;
        }
        self.views.retain(|v| v.summary.covered <= msgs.len());
        if msgs.is_empty() {
            // 消息全被删掉了：记录里的这个对话也一并删除
            if let Some(id) = self.conv_id {
                store.delete(id);
            }
            return;
        }
        let id = match self.conv_id {
            Some(id) => id,
            None => {
                let id = store.next_id();
                self.conv_id = Some(id);
                id
            }
        };
        let meta = self.meta();
        let model = store.settings.model.clone();
        store.save(id, msgs, &model, meta);
    }

    /// 清空消息列表与滚动、排版状态，进行中的回复随任务释放而取消
    pub(in crate::view) fn reset(&mut self) {
        self.stream_task = None;
        self.crew.stop();
        self.group = 0;
        self.turn = None;
        self.mcp = turn::McpCalls::default();
        self.allow.clear();
        self.orphan_calls.clear();
        self.wakes = 0;
        self.alarm = None;
        self.summary_task = None;
        self.summary = None;
        self.views.clear();
        self.author_note = Default::default();
        self.vars.borrow_mut().clear();
        self.timed.borrow_mut().clear();
        self.special = None;
        self.messages.clear();
        self.active_from = 0;
        self.hidx = HeightIndex::new();
        self.plan.clear();
        self.plan_scratch.clear();
        *self.scroll.borrow_mut() = Scroll::new();
        self.heading = 0.0;
        self.load_front = Rc::default();
        self.release_cursor = 0;
        self.conv_id = None;
        self.archived.clear();
        self.actions = MsgActions::new();
        self.action_hover = None;
        self.edit_gone |= self.editing.take().is_some();
        self.collapsing = false;
        self.open_pin = false;
        self.invalidate_content_h();
    }

    pub(crate) fn new_conversation(&mut self, store: &mut Store, avatars: &mut Avatars, fx: &mut Fx<World>) {
        // 回复进行中切走：先把已收到的部分定稿保存。reset 直接丢弃任务，原实现里这部分回复既不显示也不落盘
        self.cancel_stream(store, fx);
        self.reset();
        self.flush_edit_gone(fx);
        self.enter_fresh(store, avatars, fx);
    }

    /// 当前对话被删除：直接放下，进行中的回复随任务取消，不再保存任何内容
    pub(crate) fn discard_conversation(&mut self, store: &Store, avatars: &mut Avatars, fx: &mut Fx<World>) {
        self.reset();
        self.flush_edit_gone(fx);
        self.enter_fresh(store, avatars, fx);
    }

    pub(crate) fn load_conversation(&mut self, id: u64, store: &mut Store, avatars: &mut Avatars, fx: &mut Fx<World>) {
        let Some(conv) = store.get(id).cloned() else { return;
        };
        self.cancel_stream(store, fx);
        self.reset();
        self.flush_edit_gone(fx);
        let mut all = conv.messages;
        let limit = store.settings.message_limit.get();
        let message_bytes = store.settings.message_limit.message_bytes();
        let split = limit.map_or(0, |limit| all.len().saturating_sub(limit));
        let shown = all.split_off(split);
        self.archived = all;
        for m in shown {
            let role = if m.role == StoredRole::User { Role::User } else { Role::Assistant };
            let mut restored = Message::restored_with_limit(fresh_id(), role, m.text.to_string(), message_bytes);
            restored.restore_hidden(m.hidden);
            restored.timers = m.timers;
            restored.attachments = m.attachments;
            restored.set_sources(m.sources, m.calls);
            restored.set_took(&m.took);
            restored.speaker = m.speaker;
            if role == Role::Assistant && m.speaker != 0 {
                restored.stage_name = chat::group::stage_name(&store.settings, m.speaker);
            }
            // 裁判的判定（不覆盖联网搜索那一句）
            if let Some(p) = m.heard.as_ref().filter(|_| restored.note.is_none()) {
                chat::group::show_perception(&mut restored, p, &store.settings);
            }
            restored.heard = m.heard;
            restored.ghost = m.ghost;
            self.messages.push(restored);
        }
        self.conv_id = Some(id);
        (self.project, self.character, self.group, self.summary) = (conv.meta.project, conv.meta.character, conv.meta.group, conv.meta.summary);
        self.views = conv.meta.views;
        self.author_note = conv.meta.note;
        *self.vars.borrow_mut() = conv.meta.vars;
        *self.timed.borrow_mut() = conv.meta.timed;
        self.sync_persona(store, avatars, fx);
        self.scroll.borrow_mut().stick_bottom();
        self.open_pin = true;
        self.load_wave = render::LOAD_WAVE_FRAMES;
        self.arm_timers(fx);
    }

    /// 切换对话前把当前页整个交出去（消息、排版、滚动位置原样保留），由切换动画把它顶出窗口；
    /// 自己换成一张空白新页，沿用视口尺寸与虚化程度，第一帧就按正确的宽度排版。
    /// 当前页没有任何消息时没什么可顶走的，返回 None
    pub(crate) fn split_off_page(&mut self, store: &mut Store, fx: &mut Fx<World>) -> Option<ChatView> {
        // 回复进行中：先把已收到的部分定稿保存，与直接切换时一致
        self.cancel_stream(store, fx);
        if self.messages.is_empty() {
            return None;
        }
        let fresh = ChatView::new(
            self.id,
            self.ui_family.clone(),
            self.mono_family.clone(),
            self.bold_family.clone(),
            self.backend.clone(),
            self.heads.carry(),
        );
        let mut old = std::mem::replace(self, fresh);
        // 主页的编号留给新页（任务与事件找的是主页），退场页另取一个
        old.id = fresh_chat();
        self.shared.viewport.set(old.shared.viewport.get());
        self.blur = old.blur;
        self.vn_stage = old.vn_stage;
        old.stream_task = None;
        old.summary_task = None;
        old.turn = None;
        old.alarm = None;
        old.chrome = false;
        // 表跟着页走：旧页另起一块（带着它自己的编号）
        old.flat = None;
        // 被顶走的旧页不再响应：开着的工具栏随它收起
        old.actions.close();
        old.editing = None;
        Some(old)
    }
}
