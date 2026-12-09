//! 子代理（task）：开一个子代理、一步步推进、收回结果。

use std::rc::Rc;
use std::time::Instant;

use serde_json::{json, Value};

use silky_flat::Fx;

use crate::ai::agent::{self, Ask};
use crate::ai::backend::Endpoint;
use crate::ai::native;
use crate::ai::subagent;
use crate::ai::tools::{Syntax, NOTE_HEAD};
use crate::data::store::{CallLog, Store};
use crate::i18n::{tr, trf};
use crate::text::message::LiveCall;
use crate::view::{fresh_id, ChatView, World};

use super::*;

impl ChatView {
    /// 派出一个子代理：它有自己的上下文，用同样的本地工具（同样按模式放行）把事做完，汇报作为结果交回给主 AI。
    /// 它的回复不显示，每一步整段拿回来（见 ai/subagent.rs）；用设置里给子代理选的那套 API 配置。
    /// 那套接口支持原生调用时（见 Endpoint::native）工具随请求发出：调用在回复的原生记录里，结果以 tool 消息交回，
    /// 否则与主 AI 一样写标记，由 subagent::split 认出
    pub(super) fn start_task(&mut self, task: agent::TaskArgs, msg: u64, native: Option<String>, store: &Store, fx: &mut Fx<World>) {
        let (batch, s) = (self.mcp.batch, &store.settings);
        let desc = agent::one_line(&task.description, 60);
        let (ep, backend) = (Endpoint::profile(s, s.agent.sub_api), self.backend.clone());
        let native_calls = ep.native();
        let Some((start, end, system)) = Syntax::for_reply(s).sub_agent(s, native_calls) else {
            self.mcp.inflight -= 1;
            self.mcp.notes.push(tagged(agent::task_note(&desc, Err("本地 Agent 没有开着")), native.as_deref()));
            return;
        };
        // 子代理没有 task、todo、ask（见 agent::tool_specs）
        let tools = if native_calls { agent::tool_specs(true, s.search.configured()) } else { Vec::new() };
        let sub = fresh_id();
        let since = Instant::now();
        self.live_call(msg, LiveCall { id: sub, tool: "task".to_owned(), what: desc.clone(), since }, fx);
        self.mcp.subs.push(Sub { id: sub, desc, msg, step: 0, doing: String::new(), native, since });
        let prompt = task.prompt;
        let budget = s.message_limit.context_bytes();
        let media = s.media.clone();
        let post = fx.post();
        let run = fx.spawn(async move {
            let mut msgs = vec![json!({ "role": "system", "content": system }), json!({ "role": "user", "content": prompt })];
            let mut step = 0;
            let result = loop {
                if step >= subagent::MAX_STEPS {
                    break Err(trf("走了 {} 步还没做完", &[&step]));
                }
                step += 1;
                post.send(move |w: &mut World, _| w.chat.sub_step(batch, sub, step));
                // 较早的结果折起来；折完还装不下，或者这是最后一步，让它停下来写汇报
                let (mut sent, full) = crate::ai::backend::fold_values(&msgs, budget);
                // 没有折动任何一条时，前面的消息原样：思考块可以传回（见 native.rs 的 keep_thinking）
                let keep_thinking = sent == msgs;
                crate::ai::backend::attach_image_values(&mut sent, &media);
                let wrap = full || step == subagent::MAX_STEPS;
                if native_calls {
                    // 工具结果是 tool 消息，不能把文字并进去：单独放一条通知。最后一条本来就是 user 消息（任务、带图片的那条）时接在它后面：
                    // 两条用户消息挨着，有的接口不收
                    if wrap {
                        let note = format!("{NOTE_HEAD} {}", subagent::WRAP_UP);
                        match sent.last_mut().filter(|m| m["role"] == "user") {
                            Some(last) if last["content"].is_string() => {
                                last["content"] = json!(format!("{}\n\n{note}", last["content"].as_str().unwrap_or_default()));
                            }
                            Some(last) if last["content"].is_array() => {
                                if let Some(parts) = last["content"].as_array_mut() {
                                    parts.push(json!({ "type": "text", "text": note }));
                                }
                            }
                            _ => sent.push(json!({ "role": "user", "content": note })),
                        }
                    }
                    let reply = match backend.complete_native(ep.clone(), sent, tools.clone(), keep_thinking).await {
                        Ok(r) => r,
                        Err(e) => break Err(e),
                    };
                    if reply.calls.is_empty() {
                        break Ok(if reply.text.is_empty() { tr("（子代理没有写汇报）").to_owned() } else { reply.text });
                    }
                    let list: Vec<Value> = reply
                        .calls
                        .iter()
                        .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": if c.args.is_empty() { "{}" } else { c.args.as_str() } } }))
                        .collect();
                    let mut assistant = json!({ "role": "assistant", "content": reply.text, "tool_calls": list });
                    if let Some(rec) = &reply.record {
                        assistant["_native"] = rec.clone();
                        if let Some(r) = native::record_reasoning(rec) {
                            assistant["_reasoning"] = json!(r);
                        }
                    }
                    msgs.push(assistant);
                    let mut waits = Vec::new();
                    for c in reply.calls.iter().take(subagent::MAX_CALLS) {
                        let body = format!("{} {}", c.name, c.args.trim());
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        post.send(move |w: &mut World, fx| w.chat.sub_call(batch, sub, &body, tx, &mut w.store, fx));
                        waits.push(rx);
                    }
                    let mut results = Vec::new();
                    for (c, rx) in reply.calls.iter().zip(waits) {
                        // 收不到：这一批作废了，这个任务也快被丢掉了
                        let Ok(note) = rx.await else { return };
                        results.push(json!({ "role": "tool", "tool_call_id": c.id, "name": c.name, "content": note }));
                    }
                    // 每个调用都要有一条结果，超出的也一样
                    for c in reply.calls.iter().skip(subagent::MAX_CALLS) {
                        let note = format!("{NOTE_HEAD} 一步最多执行 {} 个调用，这个调用没有执行，需要的话下一步再调用。", subagent::MAX_CALLS);
                        results.push(json!({ "role": "tool", "tool_call_id": c.id, "name": c.name, "content": note }));
                    }
                    // 图片只从 user 消息里找（见 attach_image_values），tool 消息里的记号留作文字：另起一条 user 消息带上图片
                    let shots: Vec<String> = results.iter().filter_map(|r| r["content"].as_str()).flat_map(image_marks).map(str::to_owned).collect();
                    msgs.extend(results);
                    if !shots.is_empty() {
                        msgs.push(json!({ "role": "user", "content": format!("以下是上面工具结果里的图片：\n{}", shots.join("\n")) }));
                    }
                    continue;
                }
                // 接在最后一条（任务或结果）后面：两条用户消息挨着，有的接口不收
                if let Some(last) = sent.last_mut().filter(|_| wrap) {
                    let text = format!("{}\n\n{NOTE_HEAD} {}", last["content"].as_str().unwrap_or_default(), subagent::WRAP_UP);
                    last["content"] = json!(text);
                }
                let reply = match backend.complete(ep.clone(), sent).await {
                    Ok(r) => r,
                    Err(e) => break Err(e),
                };
                let (text, calls) = subagent::split(&reply, &start, &end);
                if calls.is_empty() {
                    break Ok(if text.is_empty() { tr("（子代理没有写汇报）").to_owned() } else { text });
                }
                msgs.push(json!({ "role": "assistant", "content": reply }));
                let over = calls.len().saturating_sub(subagent::MAX_CALLS);
                let mut waits = Vec::new();
                for body in calls.into_iter().take(subagent::MAX_CALLS) {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    post.send(move |w: &mut World, fx| w.chat.sub_call(batch, sub, &body, tx, &mut w.store, fx));
                    waits.push(rx);
                }
                let mut notes = Vec::new();
                for rx in waits {
                    // 收不到：这一批作废了，这个任务也快被丢掉了
                    let Ok(note) = rx.await else { return };
                    notes.push(note);
                }
                if over > 0 {
                    notes.push(format!("{NOTE_HEAD} 一步最多执行 {} 个调用，后面 {over} 个没有执行。", subagent::MAX_CALLS));
                }
                msgs.push(json!({ "role": "user", "content": notes.join("\n\n") }));
            };
            post.send(move |w: &mut World, fx| w.chat.task_done(batch, sub, result, &mut w.store, fx));
        });
        self.mcp.tasks.push(run);
    }

    pub(super) fn sub_step(&mut self, batch: u64, sub: u64, step: u32) {
        if self.mcp.batch != batch {
            return;
        }
        if let Some(s) = self.mcp.subs.iter_mut().find(|s| s.id == sub) {
            s.step = step;
            s.doing.clear();
        }
    }

    /// 子代理写的一次调用：与主 AI 的一样放行、执行、记录，结果交回给它
    pub(super) fn sub_call(&mut self, batch: u64, sub: u64, body: &str, tx: tokio::sync::oneshot::Sender<String>, store: &mut Store, fx: &mut Fx<World>) {
        if self.mcp.batch != batch {
            return;
        }
        let Some((by, msg)) = self.mcp.subs.iter().find(|s| s.id == sub).map(|s| (s.desc.clone(), s.msg)) else { return;
        };
        match agent::parse(body) {
            Ok(agent::Call::Task(_)) => drop(tx.send(agent::note("task", Err("子代理不能再派子代理，自己做完")))),
            Ok(c @ (agent::Call::Todo(_) | agent::Call::Question(_))) => {
                drop(tx.send(agent::note(c.name(), Err("子代理没有这个工具：自己做完，有拿不准的写进汇报"))))
            }
            Ok(call) => self.gate(call, Owner::Sub { sub, tx }, msg, by, store, fx),
            Err(e) => drop(tx.send(agent::note(agent::name_in(body), Err(&e)))),
        }
    }

    /// 子代理做完了（或者没做完）：汇报作为结果交给主 AI
    pub(super) fn task_done(&mut self, batch: u64, sub: u64, result: Result<String, String>, store: &mut Store, fx: &mut Fx<World>) {
        if self.mcp.batch != batch {
            return;
        }
        let Some(i) = self.mcp.subs.iter().position(|s| s.id == sub) else { return;
        };
        let s = self.mcp.subs.remove(i);
        self.drop_live(s.msg, s.id);
        let note = agent::task_note(&s.desc, result.as_deref().map_err(String::as_str));
        let log = CallLog { tool: "task".to_owned(), what: s.desc, ..CallLog::default() };
        let ms = s.since.elapsed().as_millis() as u64;
        let log = agent::finish_log(log, result.is_ok(), None, result.as_ref().unwrap_or_else(|e| e), None, ms);
        self.finish(batch, Owner::Main(s.native), s.msg, note, log, store, fx);
    }

    /// 输入框上方那一条：排在最前面的、等对方确认的调用；没有的话审核 AI 在看的、正在执行的、子代理
    pub(in crate::view) fn agent_chip(&self) -> Option<AgentChip> {
        let m = &self.mcp;
        let more = (m.asks.len() + m.reviewing.len() + m.running.len() + m.subs.len()).checked_sub(1)?;
        let waiting = |p: &Pending, phase: Phase| AgentChip {
            id: p.id,
            phase,
            text: p.call.shown(true).into(),
            more,
            detail: p.detail.clone(),
            rule: p.rule.as_ref().map(|r| r.shown().into()),
            unsure: p.unsure.clone().map(Into::into),
            by: p.by.clone().into(),
        };
        if let Some(p) = m.asks.front() {
            return Some(waiting(p, Phase::Ask(p.call.ask().unwrap_or(Ask::Run))));
        }
        if let Some(p) = m.reviewing.first() {
            return Some(AgentChip { rule: None, ..waiting(p, Phase::Review) });
        }
        let plain = |id: u64, phase: Phase, text: String, by: &str| AgentChip { id, phase, text: text.into(), more, detail: Rc::from([]), rule: None, unsure: None, by: by.to_owned().into() };
        if let Some((id, doing)) = m.running.first() {
            return Some(plain(*id, Phase::Run, doing.clone(), ""));
        }
        let s = m.subs.first()?;
        let doing = if s.doing.is_empty() { trf("第 {} 步", &[&s.step]) } else { s.doing.clone() };
        Some(plain(s.id, Phase::Sub, doing, &s.desc))
    }
}
