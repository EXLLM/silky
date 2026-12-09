//! 排队与执行：原生函数调用、一段段往下走的队列、文字与工具标记。

use std::time::{Duration, Instant};

use silky_flat::Fx;

use crate::ai::native;
use crate::ai::tools::{Piece, Tool};
use crate::data::store::{now_ms, AttachKind, Store, StoredTimer};
use crate::text::message::{Hidden, Role};
use crate::view::{usable, ChatRoot, ChatView, World};

use super::*;

impl ChatView {
    /// 流式输出的一段。返回 false 表示这一轮结束了，调用方应停止接收
    pub(in crate::view) fn turn_push(&mut self, chunk: &str, store: &mut Store, fx: &mut Fx<World>) -> bool {
        let Some(t) = &mut self.turn else { return false;
        };
        let pieces = t.filter.feed(chunk);
        t.queue.extend(pieces);
        self.pump_turn(store, fx);
        // 超过长度上限被截断（或消息没了）：后面的内容没有地方放了
        if let Some(cur) = self.turn.as_ref().filter(|t| t.pending.is_none()).map(|t| t.cur) {
            if self.index_of(cur).is_none_or(|i| self.messages[i].done) {
                self.turn = None;
                self.persist(store);
                // 这一轮挡住的提醒
                self.arm_timers(fx);
            }
        }
        self.turn.as_ref().is_some_and(|t| t.ended.is_none())
    }

    /// 回复里的一次原生调用：换成工具（与标记写的调用一样执行、确认、审核，原文里记成标记），执行时按工具里的内容认回调用的 id。
    /// 不经过工具过滤：参数再长也不会被当成正文（标记夹着的内容有长度上限）。返回 false 表示这一轮结束了
    pub(crate) fn push_native_call(&mut self, id: u64, call: String, name: &str, args: &str, store: &mut Store, fx: &mut Fx<World>) -> bool {
        let Some(t) = self.turn.as_mut().filter(|t| t.is_for(id)) else { return false;
        };
        let args = args.trim();
        let tool = match t.native.targets.get(name) {
            Some(native::Target::Mcp { server, tool }) => Tool::Mcp(format!("{server}/{tool} {args}")),
            // 认不出的函数名也按本地工具交出去：解析时报“没有这个工具”，原因交回给 AI
            _ => Tool::Agent(format!("{name} {args}")),
        };
        let (Tool::Mcp(body) | Tool::Agent(body)) = &tool else { unreachable!() };
        t.native.queue.push_back((call, body.clone()));
        t.queue.push_back(Piece::Tool(tool));
        self.pump_turn(store, fx);
        self.turn.as_ref().is_some_and(|t| t.ended.is_none())
    }

    /// 流结束前交来的原生记录：先记在这一轮上，流正常结束时记进上下文（见 turn_finish）
    pub(crate) fn set_native_record(&mut self, id: u64, rec: serde_json::Value) -> bool {
        let Some(t) = self.turn.as_mut().filter(|t| t.is_for(id)) else { return false;
        };
        t.native.record = Some(rec);
        true
    }

    /// 执行一次调用前：它是不是原生调用换成的标记，是的话取回调用的 id
    pub(super) fn native_id(&mut self, body: &str) -> Option<String> {
        let q = &mut self.turn.as_mut()?.native.queue;
        let body = body.trim();
        let i = q.iter().position(|(_, b)| b.trim() == body)?;
        q.remove(i).map(|(id, _)| id)
    }

    /// 流结束了
    pub(in crate::view) fn turn_finish(&mut self, err: Option<String>, store: &mut Store, fx: &mut Fx<World>) {
        // 回复的原生记录跟在它后面（正文为空的一条），接下来的调用结果再跟在后面。失败的回复不记：调用不完整
        if let Some(rec) = self.turn.as_mut().and_then(|t| t.native.record.take()).filter(|_| err.is_none()) {
            if let Some(m) = self.messages.iter_mut().rev().find(|m| usable(m)) {
                m.push_hidden_entry(Hidden { role: Role::Assistant, text: "".into(), call: None, native: Some(std::sync::Arc::new(rec)),
                    by: 0,
                });
            }
        }
        let Some(t) = &mut self.turn else { return };
        let pieces = t.filter.finish();
        t.queue.extend(pieces);
        t.ended = Some(err);
        self.pump_turn(store, fx);
        // 正在等待、后面又没有要说的话：不用开着这条回复等到时间到，现在就收尾
        if let Some(t) = self.turn.as_mut().filter(|t| t.waiting.is_some() && t.only_blank_queued()) {
            let rest = t.queued_text();
            t.queue.clear();
            let now = silky_flat::now();
            if let Some(m) = current(t, &mut self.messages) {
                m.push(&rest, now);
            }
            self.settle_reply(store, fx);
        }
    }

    /// 队列往下走，直到碰上等待或走空。走空且流也结束了，这一轮结束
    pub(super) fn pump_turn(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        let now = silky_flat::now();
        loop {
            let Some(t) = &mut self.turn else { return };
            if t.waiting.is_some() {
                return;
            }
            let Some(piece) = t.queue.pop_front() else { break;
            };
            match piece {
                Piece::Text(s) => self.turn_text(&s, now),
                Piece::Tool(tool) => self.turn_tool(tool, now, store, fx),
            }
            let Some(t) = &mut self.turn else { return };
            // 生成图片、视频也算有内容：占位马上出现在列表里
            if let Some(m) = t.pending.take_if(|m| !m.text.is_empty() || m.has_media()) {
                self.messages.push(m);
            }
        }
        if self.turn.as_ref().is_some_and(|t| t.ended.is_some()) {
            self.close_turn(store, fx);
        }
    }

    pub(super) fn turn_text(&mut self, s: &str, now: Instant) {
        let Some(t) = &mut self.turn else { return };
        if t.last_wait.is_some() {
            t.after_wait.push_str(s);
        }
        let s = if t.trim { s.trim_start() } else { s };
        if s.is_empty() {
            return;
        }
        t.trim = false;
        match current(t, &mut self.messages) {
            Some(m) => m.push(s, now),
            None => self.turn = None,
        }
    }

    pub(super) fn turn_tool(&mut self, tool: Tool, now: Instant, store: &mut Store, fx: &mut Fx<World>) {
        let Some(t) = &mut self.turn else { return };
        t.acted = true;
        // 发送的开头属于下一条
        if tool == Tool::SendStart {
            self.next_bubble(now, store, fx);
        }
        let Some(t) = &mut self.turn else { return };
        let Some(m) = current(t, &mut self.messages) else {
            self.turn = None;
            return;
        };
        m.push_tool(&tool);
        if let Tool::Image(p) | Tool::Video(p) = &tool {
            let kind = if matches!(tool, Tool::Video(_)) { AttachKind::Video } else { AttachKind::Image };
            t.drew[usize::from(kind == AttachKind::Video)] = true;
            let (cur, prompt) = (t.cur, p.clone());
            if !prompt.trim().is_empty() && t.gens < MAX_GENS {
                t.gens += 1;
                let slot = self.start_gen(cur, kind, prompt, store, fx);
                if let Some(m) = self.turn.as_mut().and_then(|t| current(t, &mut self.messages)) {
                    m.gens.push(slot);
                }
            }
            return;
        }
        if let Tool::Mcp(body) = &tool {
            if t.mcp_calls < MAX_MCP_CALLS {
                t.mcp_calls += 1;
                let body = body.clone();
                self.start_mcp(&body, store, fx);
            }
            return;
        }
        if let Tool::Agent(body) = &tool {
            if t.agent_calls < MAX_AGENT_CALLS {
                t.agent_calls += 1;
                let body = body.clone();
                self.start_agent(&body, store, fx);
            }
            return;
        }
        match &tool {
            Tool::NoAction => {
                t.silent = true;
                t.queue.clear();
                t.ended.get_or_insert(None);
            }
            Tool::Wait(ms, _) => {
                let ms = *ms;
                t.last_wait = Some(ms);
                t.after_wait.clear();
                let post = fx.post();
                let timer = fx.spawn(async move {
                    silky_flat::Timer::after(Duration::from_millis(ms)).await;
                    post.send(|w: &mut World, fx| {
                        let ChatRoot { chat, store, .. } = w;
                        chat.wait_over(store, fx);
                    });
                });
                t.waiting = Some(Waiting { ms, since: now, _timer: timer });
            }
            Tool::NoName | Tool::Offstage(_) => t.keep_sticky(tool.clone()),
            Tool::Remind(text) => t.keep_remind(text),
            Tool::Remember(text) => {
                let text = text.clone();
                let (id, at) = (store.next_item_id(), now_ms());
                store.update_settings(|st| {
                    if st.memory.enabled {
                        crate::ai::prompt::remember(&mut st.memory.items, &text, id, at);
                    }
                });
            }
            Tool::Timer(ms, text) => {
                if self.messages.iter().map(|m| m.timers.len()).sum::<usize>() < MAX_TIMERS {
                    let timer = StoredTimer { due: now_ms().saturating_add(*ms), text: text.clone() };
                    if let Some(m) = self.messages.iter_mut().rev().find(|m| usable(m)) {
                        m.timers.push(timer);
                    }
                    self.arm_timers(fx);
                }
            }
            Tool::SendStart => t.trim = true,
            Tool::SendEnd => self.next_bubble(now, store, fx),
            Tool::WaitEnd | Tool::Silent(_) | Tool::Enter(_) | Tool::Exit(_) | Tool::Focus(_) | Tool::Image(_) | Tool::Video(_) | Tool::Mcp(_) | Tool::Agent(_) => {}
        }
    }
}
