//! 一轮的收尾：分条、等待结束、收尾与唤醒、回复的定稿、空回复的隐藏、舞台标记。

use std::time::{Duration, Instant};

use silky_flat::Fx;

use crate::ai::agent;
use crate::ai::stage;
use crate::ai::tools::{self, Tool};
use crate::data::store::{now_ms, AttachKind, Store};
use crate::text::markdown::strip_think;
use crate::text::message::{Hidden, Message, Role};
use crate::view::{fresh_id, usable, ChatRoot, ChatView, World};

use super::*;

impl ChatView {
    /// 当前这条消息到此为止，后面的内容进新的一条。还没有正文（或只有思维链）的消息接着用
    pub(super) fn next_bubble(&mut self, now: Instant, store: &mut Store, fx: &mut Fx<World>) {
        let message_bytes = store.settings.message_limit.message_bytes();
        let Some(t) = &mut self.turn else { return };
        let Some(m) = current(t, &mut self.messages) else {
            self.turn = None;
            return;
        };
        if (strip_think(&m.text).trim().is_empty() && !m.has_media()) || !t.take_bubble() {
            return;
        }
        let Some(m) = current(t, &mut self.messages) else { return;
        };
        m.flush_stage(now);
        if !m.done {
            m.mark_done();
        }
        let mut next = Message::streaming_with_limit(fresh_id(), Role::Assistant, message_bytes);
        next.speaker = self.crew.floor_member();
        next.stage_name = crate::view::chat::group::stage_name(&store.settings, next.speaker);
        for tool in &t.sticky {
            next.push_tool(tool);
        }
        t.cur = next.id;
        t.trim = true;
        t.pending = Some(next);
        self.make_room(1, store, fx);
        self.persist(store);
    }

    /// 等够了
    pub(super) fn wait_over(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        if let Some(t) = &mut self.turn {
            t.waiting = None;
        }
        self.pump_turn(store, fx);
    }

    /// 这一轮结束。最后一次等待之后什么都没说：时间已经到了，轮到 AI 行动；写了提醒自己也是
    pub(super) fn close_turn(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        let Some(t) = &self.turn else { return };
        let failed = matches!(t.ended, Some(Some(_)));
        let quiet = |after: &str| strip_think(&stage::strip(after).0).trim().is_empty();
        let mut notes: Vec<String> = t.last_wait.filter(|_| !t.silent && !failed && quiet(&t.after_wait)).map(tools::finished_note).into_iter().collect();
        notes.extend(t.reminds.iter().map(|r| tools::reminder_note(r)));
        // 设置要求每条回复都配图（或视频）、AI 却没写：拿这条回复的正文去生成
        let gen = &store.settings.media_gen;
        let owed: Vec<AttachKind> = [AttachKind::Image, AttachKind::Video]
            .into_iter()
            .enumerate()
            .filter(|&(i, k)| !t.drew[i] && !t.silent && !failed && gen.of(k).enabled && !gen.of(k).ai_decides)
            .map(|(_, k)| k)
            .collect();
        let cur = t.cur;
        if !t.settled {
            self.settle_reply(store, fx);
        }
        self.turn = None;
        for kind in owed {
            let Some(prompt) = self.messages.iter().find(|m| m.id == cur && !m.error).and_then(|m| crate::view::chat::media_gen::fallback_prompt(kind, &m.text)) else { continue;
            };
            let slot = self.start_gen(cur, kind, prompt, store, fx);
            if let Some(m) = self.messages.iter_mut().find(|m| m.id == cur) {
                m.gens.push(slot);
            }
        }
        // MCP 调用的结果排在最前面：这一轮就是为它们停下来的
        let mut all = std::mem::take(&mut self.mcp.notes);
        all.extend(notes);
        if failed {
            // 连接断了：记下提醒，这次不接着请求
            self.mcp.waiting = Some(all);
            self.cancel_mcp();
            self.persist(store);
        } else if self.mcp.inflight > 0 {
            // 调用还没回来：最后一个回来时一起交给 AI（见 mcp_done）
            self.mcp.waiting = Some(all);
            self.persist(store);
        } else {
            let agent = self.mcp.agent;
            self.mcp = Default::default();
            self.wake_with(all, agent, store, fx);
        }
        self.ring_timers(store, fx);
        // 回复收尾时这一轮还算在进行：到这里才轮得到总结
        self.maybe_summarize(false, store, fx);
        // 群聊：拿着话筒的成员说完了，轮到下一个
        if self.crew.has_floor() {
            self.crew_turn_closed(store, fx);
        }
    }

    /// AI 接着行动：通知记进上下文，再请求一次。agent：通知里有本地工具的结果（连续行动的上限放宽）
    pub(super) fn wake_with(&mut self, notes: Vec<String>, agent: bool, store: &mut Store, fx: &mut Fx<World>) {
        if notes.is_empty() || !self.messages.iter().any(usable) {
            return;
        }
        for n in notes {
            self.note_hidden(Role::User, n);
        }
        // 群聊里成员不会自己接着行动（等待、提醒都不认）：通知留给 TA 下次开口时看
        if self.group != 0 || self.wakes >= if agent { MAX_AGENT_WAKES } else { MAX_WAKES } {
            self.persist(store);
            return;
        }
        self.wakes += 1;
        self.make_room(1, store, fx);
        // 不滚动：用户可能正翻着上面的内容，AI 也可能什么都不说
        self.request_reply(store, fx);
    }

    /// 定下一次闹钟：最早到点的那个提醒。切走的对话不计时，再打开时补上；
    /// 这个对话里有结束了、还没告诉 AI 的后台命令时马上响
    pub(in crate::view) fn arm_timers(&mut self, fx: &mut Fx<World>) {
        let jobs = agent::has_ended_jobs(self.conv_id.unwrap_or(0)).then(now_ms);
        let next = self.messages.iter().filter(|m| usable(m)).flat_map(|m| &m.timers).map(|t| t.due).chain(jobs).min();
        self.alarm = next.map(|due| {
            let ms = due.saturating_sub(now_ms());
            let post = fx.post();
            fx.spawn(async move {
                silky_flat::Timer::after(Duration::from_millis(ms)).await;
                post.send(|w: &mut World, fx| {
                    let ChatRoot { chat, store, .. } = w;
                    chat.ring_timers(store, fx);
                });
            })
        });
    }

    /// 到点的提醒、结束了的后台命令交给 AI。正在回复时先不响，这一轮结束时再来看
    pub(in crate::view) fn ring_timers(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        if self.turn.is_some() || self.mcp.inflight > 0 || !self.messages.iter().any(usable) {
            return;
        }
        // 后台命令结束：放出它的是本地 agent，不归行动工具的开关管
        let mut notes = agent::ended_notes(self.conv_id.unwrap_or(0));
        let jobs = !notes.is_empty();
        if !store.settings.tool_calls {
            self.wake_with(notes, true, store, fx);
            return;
        }
        let now = now_ms();
        for m in self.messages.iter_mut().filter(|m| usable(m)) {
            m.timers.retain(|t| {
                let due = t.due <= now;
                if due {
                    notes.push(tools::reminder_note(&t.text));
                }
                !due
            });
        }
        self.wake_with(notes, jobs, store, fx);
        self.arm_timers(fx);
    }

    /// 这条回复收尾（可能还要接着等）
    pub(super) fn settle_reply(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        let Some(t) = &mut self.turn else { return };
        t.settled = true;
        let (id, used) = (t.cur, t.used());
        let err = t.ended.clone().flatten();
        if used && self.hide_if_blank() {
            self.persist(store);
        } else {
            // 没用工具、也没有内容（请求失败、模型什么都没回）：照常显示错误提示
            self.reveal_pending();
            if let Some(i) = self.index_of(id) {
                self.end_reply(i, id, err, store, fx);
            }
        }
    }

    /// 还没进列表的回复现在就进去（有东西要显示：联网搜索的进展、错误提示）
    pub(in crate::view) fn reveal_pending(&mut self) {
        if let Some(mut m) = self.turn.as_mut().and_then(|t| t.pending.take()) {
            // 前面只有标记、没进列表的回复调用过的本地工具，记在这一条上
            for c in self.orphan_calls.drain(..) {
                m.push_call(c);
            }
            self.messages.push(m);
        }
    }

    /// 回复只有标记、没有正文：不留在列表里，原文挂到前一条消息后面
    pub(super) fn hide_if_blank(&mut self) -> bool {
        let Some(t) = &mut self.turn else { return false;
        };
        let id = t.cur;
        let now = silky_flat::now();
        if let Some(m) = &mut t.pending {
            m.flush_stage(now);
        }
        if let Some(m) = t.pending.take_if(|m| m.text.is_empty() && !m.has_media()) {
            self.orphan_calls.extend(m.calls.iter().cloned());
            self.note_hidden(Role::Assistant, m.history_text().trim().to_owned());
            return true;
        }
        self.reveal_pending();
        let Some(m) = self.messages.iter_mut().find(|m| m.id == id) else { return false;
        };
        m.flush_stage(now);
        if !strip_think(&m.text).trim().is_empty() || m.has_media() {
            return false;
        }
        // 只写了思维链：思考过程已经显示过了，收起
        let raw = strip_think(m.history_text()).trim().to_owned();
        m.finalize();
        self.collapse_message(id, self.layout_gen, false);
        self.note_hidden(Role::Assistant, raw);
        true
    }

    /// 最新一条有效消息后面记一条不显示的上下文
    pub(super) fn note_hidden(&mut self, role: Role, text: String) {
        let (call, text) = untag(text);
        if text.is_empty() {
            return;
        }
        if let Some(m) = self.messages.iter_mut().rev().find(|m| usable(m)) {
            let by = self.crew.floor_member();
            m.push_hidden_entry(Hidden { role, text: text.into(), call, native: None, by });
        }
    }

    /// 用户在设置里拨了人物的登场开关：对话里写过入场、退场时，开关要盖过它们，AI 也得知道
    pub(crate) fn note_stage(&mut self, name: &str, on: bool, store: &mut Store) {
        let chars = store.settings.vn.characters.clone();
        let differs = self.stage_cast(&chars).iter().any(|c| stage::display_name(c) == name && c.on_stage != on);
        if differs {
            let tool = if on { Tool::Enter(name.to_owned()) } else { Tool::Exit(name.to_owned()) };
            self.note_hidden(Role::Assistant, tool.raw());
            self.persist(store);
        }
    }

    /// 打断这一轮：by_message 为对方发来了新消息。还没显示的内容不再显示。返回是否有进行中的一轮。
    /// 调用方负责保存（send 随后会发起请求，cancel_stream 收尾时保存）
    pub(in crate::view) fn stop_turn(&mut self, by_message: bool) -> bool {
        let calls = self.cancel_mcp();
        let Some(t) = &self.turn else { return calls };
        let (settled, used) = (t.settled, t.used());
        if !settled && !(used && self.hide_if_blank()) {
            self.reveal_pending();
            let id = self.turn.as_ref().map(|t| t.cur);
            if let Some(m) = self.messages.iter_mut().find(|m| Some(m.id) == id) {
                m.halt(silky_flat::now());
            }
        }
        let Some(t) = self.turn.take() else { return false;
        };
        if let Some(w) = &t.waiting {
            let waited = w.since.elapsed().as_millis() as u64;
            let unsaid = stage::strip(&t.queued_raw()).0;
            self.note_hidden(Role::User, tools::interrupted_note(w.ms, waited, &unsaid, by_message));
        }
        for r in &t.reminds {
            self.note_hidden(Role::User, tools::reminder_note(r));
        }
        true
    }
}
