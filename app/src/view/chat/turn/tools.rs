//! MCP 与本地 agent 的调用：放行、审核、执行、记录与取消。

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use silky_flat::Str;

use silky_flat::Fx;

use crate::ai::agent;
use crate::ai::backend::Endpoint;
use crate::ai::review::{self, Verdict};
use crate::ai::tools::{self, NOTE_HEAD};
use crate::ai::web;
use crate::data::store::{AgentMode, CallLog, CallOutcome, Store};
use crate::i18n::{tr, trf};
use crate::text::message::{LiveCall, Message, Role};
use crate::view::{fresh_id, usable, ChatView, World};

use super::*;

impl ChatView {
    /// 发出一次 MCP 调用。写错了（没有这个工具、参数不是 JSON）不发，原因作为结果交给 AI
    pub(super) fn start_mcp(&mut self, body: &str, store: &Store, fx: &mut Fx<World>) {
        let servers = self.backend.mcp_tools(&store.settings.mcp);
        if self.mcp.batch == 0 {
            self.mcp.batch = fresh_id();
        }
        let native = self.native_id(body);
        let call = match tools::parse_mcp(body, &servers) {
            Ok(call) => call,
            Err(e) => {
                let label = body.split(['{', ' ', '\n']).next().unwrap_or_default().trim();
                self.mcp.notes.push(tagged(tools::mcp_note(label, Err(&e)), native.as_deref()));
                return;
            }
        };
        let (batch, label) = (self.mcp.batch, call.label());
        let fut = self.backend.mcp_call(&call.server, &call.tool, call.args);
        self.mcp.inflight += 1;
        let post = fx.post();
        fx.spawn(async move {
            let r = fut.await;
            let note = tagged(tools::mcp_note(&label, r.as_deref().map_err(String::as_str)), native.as_deref());
            post.send(move |w: &mut World, fx| w.chat.mcp_done(batch, note, &mut w.store, fx));
        })
        .detach();
    }

    /// 一个 MCP 调用（或本地工具调用）回来了。回复已经结束、这是最后一个时交给 AI
    pub(super) fn mcp_done(&mut self, batch: u64, note: String, store: &mut Store, fx: &mut Fx<World>) {
        let m = &mut self.mcp;
        if m.batch != batch {
            return;
        }
        m.inflight = m.inflight.saturating_sub(1);
        m.notes.push(note);
        if m.inflight == 0 && m.waiting.is_some() {
            let done = std::mem::take(&mut self.mcp);
            let mut notes = done.notes;
            notes.extend(done.waiting.unwrap_or_default());
            self.wake_with(notes, done.agent, store, fx);
            self.ring_timers(store, fx);
        }
    }

    /// 一次本地工具调用。写错了（没有这个工具、参数不对）不执行，原因作为结果交给 AI；task 派出子代理
    pub(super) fn start_agent(&mut self, body: &str, store: &mut Store, fx: &mut Fx<World>) {
        if self.mcp.batch == 0 {
            self.mcp.batch = fresh_id();
        }
        self.mcp.agent = true;
        let native = self.native_id(body);
        let call = match agent::parse(body) {
            Ok(call) => call,
            Err(e) => {
                self.mcp.notes.push(tagged(agent::note(agent::name_in(body), Err(&e)), native.as_deref()));
                return;
            }
        };
        let msg = self.turn.as_ref().map_or(0, |t| t.cur);
        self.mcp.inflight += 1;
        match call {
            agent::Call::Task(task) => self.start_task(task, msg, native, store, fx),
            // 清单已经随回复的原文记下了（见 ChatView::todo），这里只给个结果
            agent::Call::Todo(a) => {
                let text = agent::todo_text(&a.todos);
                let log = agent::finish_log(agent::Call::Todo(a).log(CallOutcome::Done, "", ""), true, None, &text, None, 0);
                let note = agent::note("todo", Ok(&format!("{text}\n\nThe list is shown to the user and kept in your context.")));
                self.finish(self.mcp.batch, Owner::Main(native), msg, note, log, store, fx);
            }
            call @ agent::Call::Question(_) => self.mcp.questions.push_back(Question { id: fresh_id(), call, msg, native }),
            call => self.gate(call, Owner::Main(native), msg, String::new(), store, fx),
        }
    }

    /// 对话里最近一次写下的任务清单（todo 的调用就在回复的原文里，不另外保存）。从新到旧找，结果按对话的样子缓存
    pub(in crate::view) fn todo(&self) -> Option<Rc<[agent::TodoItem]>> {
        let pending = self.turn.as_ref().and_then(|t| t.pending.as_ref());
        let last = self.messages.last();
        let key = TodoKey {
            count: self.messages.len(),
            last: last.map_or(0, |m| m.id),
            len: last.map_or(0, |m| m.history_text().len() + m.hidden.iter().map(|h| h.text.len()).sum::<usize>()),
            pending: pending.map_or(0, |m| m.history_text().len()),
        };
        let Ok(mut cache) = self.todo_cache.try_borrow_mut() else {
            return self.scan_todo(pending, None);
        };
        if cache.key == key {
                return cache.todo.clone();
            }
        let todo = self.scan_todo(pending, Some(&mut cache));
        (cache.key, cache.todo) = (key, todo.clone());
        todo
    }

    /// 从新到旧找清单：先找还没进列表的回复与最后一条，没有定论再看更早的那些（结果记在 cache 里，前面的消息没变就不再扫）
    fn scan_todo(&self, pending: Option<&Message>, cache: Option<&mut TodoCache>) -> Option<Rc<[agent::TodoItem]>> {
        // 一条消息后面挂着的（只有标记的回复）比它自己新
        fn texts(m: &Message) -> impl Iterator<Item = &str> {
            let own = (m.role == Role::Assistant).then(|| m.history_text());
            m.hidden.iter().rev().filter(|h| h.role == Role::Assistant || &*h.text == agent::TODO_CLEARED).map(|h| &*h.text).chain(own)
        }
        let (older, newest) = self.messages.split_at(self.messages.len().saturating_sub(1));
        if let Some(found) = agent::find_todo(pending.map(Message::history_text).into_iter().chain(newest.iter().flat_map(texts))) {
            return found.map(Into::into);
        }
        let older_key = (older.len(), older.last().map_or(0, |m| m.id));
        if let Some(c) = cache.as_ref().filter(|c| c.older_key == older_key) {
            return c.older.clone();
        }
        let todo: Option<Rc<[agent::TodoItem]>> = agent::latest_todo(older.iter().rev().flat_map(texts)).map(Into::into);
        if let Some(c) = cache {
            (c.older_key, c.older) = (older_key, todo.clone());
        }
        todo
    }

    /// 对方在输入框上方点了“清除”：清单不再显示、不再带给 AI，AI 从上下文里知道是对方清掉的（随对话保存）
    pub(in crate::view) fn clear_todo(&mut self, store: &mut Store) {
        if self.todo().is_some() {
            self.note_hidden(Role::User, agent::TODO_CLEARED.to_owned());
            self.persist(store);
        }
    }

    /// 排在最前面的 ask（输入框上方的表格）
    pub(in crate::view) fn question(&self) -> Option<QuestionCard> {
        let q = self.mcp.questions.front()?;
        let agent::Call::Question(a) = &q.call else { return None;
        };
        Some(QuestionCard {
            id: q.id,
            question: a.question.clone().into(),
            columns: a.columns.iter().map(|c| Str::from(c.clone())).collect(),
            rows: a.rows.iter().map(|r| r.iter().map(|c| Str::from(c.clone())).collect()).collect(),
            more: self.mcp.questions.len() - 1,
        })
    }

    /// 对方回答了排在最前面的 ask：选的那一行（或者写的别的方案）作为结果交回去
    pub(in crate::view) fn answer_question(&mut self, choice: Choice, store: &mut Store, fx: &mut Fx<World>) {
        let Some(q) = self.mcp.questions.pop_front() else { return;
        };
        let agent::Call::Question(a) = &q.call else { return;
        };
        let (note, said) = match &choice {
            Choice::Row(i) => {
                let row = a.rows.get(*i).map(|r| r.join(" | ")).unwrap_or_default();
                (format!("{NOTE_HEAD} 对方在“{}”里选了：{row}\n按这个方案接着做。", a.question), trf("你选了：{}", &[&a.rows.get(*i).map_or("", |r| r[0].as_str())]))
            }
            Choice::Other(text) => {
                let text = text.trim();
                (format!("{NOTE_HEAD} 对方在“{}”里没有选列出的方案，自己写了：\n{text}\n按对方说的接着做。", a.question), trf("你写了：{}", &[&agent::one_line(text, 200)]))
            }
        };
        let log = agent::finish_log(q.call.log(CallOutcome::Done, "", ""), true, None, &said, None, 0);
        // 对方说话了：AI 接下来自己行动的次数重新数
        self.wakes = 0;
        let batch = self.mcp.batch;
        self.finish(batch, Owner::Main(q.native), q.msg, note, log, store, fx);
    }

    /// 按设置里的模式放行：不改东西的、对方点过总是允许的、无限制模式直接执行；每次问的排队等对方；AI 审核的先交给审核
    pub(super) fn gate(&mut self, call: agent::Call, owner: Owner, msg: u64, by: String, store: &Store, fx: &mut Fx<World>) {
        let id = fresh_id();
        let s = &store.settings.agent;
        let cwd = agent::workdir(s);
        if call.ask().is_none() || s.mode == AgentMode::Full || self.allow.iter().any(|r| r.allows(&call, &cwd)) {
            self.run_agent(id, call, owner, msg, by, None, store, fx);
            return;
        }
        let (detail, rule) = (call.detail(&cwd).into(), call.rule(&cwd));
        let p = Pending { id, call, owner, msg, by, detail, rule, unsure: None };
        match s.mode {
            AgentMode::Review => self.review(p, store, fx),
            _ => self.mcp.asks.push_back(p),
        }
    }

    /// 交给审核 AI，带上对方最近说的话。它拿不准、出错、超时都转成问对方
    pub(super) fn review(&mut self, p: Pending, store: &Store, fx: &mut Fx<World>) {
        let s = &store.settings;
        let mut words: Vec<&str> = self.messages.iter().rev().filter(|m| m.role == Role::User && usable(m)).take(REVIEW_WORDS).map(Message::history_text).collect();
        words.reverse();
        let msgs = review::request(&words, &p.call, &agent::workdir(&s.agent));
        let fut = self.backend.complete(Endpoint::profile(s, s.agent.reviewer), msgs);
        let (batch, id) = (self.mcp.batch, p.id);
        self.mcp.reviewing.push(p);
        let post = fx.post();
        let asked = fx.spawn(async move {
            let verdict = match fut.await {
                Ok(reply) => review::parse(&reply),
                Err(e) => Verdict::Unsure(trf("审核出错：{}", &[&e])),
            };
            post.send(move |w: &mut World, fx| w.chat.reviewed(batch, id, verdict, &mut w.store, fx));
        });
        let post = fx.post();
        let timeout = fx.spawn(async move {
            silky_flat::Timer::after(REVIEW_TIMEOUT).await;
            post.send(move |w: &mut World, fx| {
                w.chat.reviewed(batch, id, Verdict::Unsure(tr("审核 AI 没有及时回答").to_owned()), &mut w.store, fx)
            });
        });
        self.mcp.tasks.extend([asked, timeout]);
    }

    /// 审核 AI 的结论（或者超时）。先到的算数，后到的那个找不到这次调用了
    pub(super) fn reviewed(&mut self, batch: u64, id: u64, verdict: Verdict, store: &mut Store, fx: &mut Fx<World>) {
        if self.mcp.batch != batch {
            return;
        }
        let Some(i) = self.mcp.reviewing.iter().position(|p| p.id == id) else { return;
        };
        let mut p = self.mcp.reviewing.remove(i);
        match verdict {
            Verdict::Allow(reason) => {
                let via = if reason.is_empty() { tr("审核 AI 放行").to_owned() } else { trf("审核 AI 放行：{}", &[&reason]) };
                self.run_agent(p.id, p.call, p.owner, p.msg, p.by, Some(via), store, fx);
            }
            Verdict::Deny(reason) => {
                let note = agent::reviewed_note(p.call.name(), &reason);
                let log = p.call.log(CallOutcome::Denied, &trf("审核 AI 拒绝：{}", &[&reason]), &p.by);
                self.finish(batch, p.owner, p.msg, note, log, store, fx);
            }
            Verdict::Unsure(reason) => {
                p.unsure = Some(reason);
                self.mcp.asks.push_back(p);
            }
        }
    }

    /// 对方回答了排在最前面的确认：允许就执行；总是允许的同时放行排着的同一类；不允许把拒绝作为结果交回去
    pub(in crate::view) fn answer_agent(&mut self, answer: Answer, store: &mut Store, fx: &mut Fx<World>) {
        let Some(p) = self.mcp.asks.pop_front() else { return;
        };
        match answer {
            Answer::Deny => {
                let batch = self.mcp.batch;
                let note = agent::denied_note(p.call.name());
                let log = p.call.log(CallOutcome::Denied, tr("你没有允许"), &p.by);
                self.finish(batch, p.owner, p.msg, note, log, store, fx);
            }
            Answer::Allow => self.run_agent(p.id, p.call, p.owner, p.msg, p.by, Some(tr("你允许了").to_owned()), store, fx),
            Answer::Always => {
                if let Some(rule) = p.rule {
                    if !self.allow.contains(&rule) {
                        self.allow.push(rule);
                    }
                }
                let via = tr("你选了总是允许");
                self.run_agent(p.id, p.call, p.owner, p.msg, p.by, Some(via.to_owned()), store, fx);
                let cwd = agent::workdir(&store.settings.agent);
                let allow = &self.allow;
                let (go, keep): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.mcp.asks).into_iter().partition(|q| allow.iter().any(|r| r.allows(&q.call, &cwd)));
                self.mcp.asks = keep;
                for q in go {
                    self.run_agent(q.id, q.call, q.owner, q.msg, q.by, Some(via.to_owned()), store, fx);
                }
            }
        }
    }

    /// 在单独的线程上执行，回来了交给 agent_done。via：谁放行的（记进调用记录）
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_agent(&mut self, id: u64, call: agent::Call, owner: Owner, msg: u64, by: String, via: Option<String>, store: &Store, fx: &mut Fx<World>) {
        let doing = call.shown(false);
        let log = call.log(CallOutcome::Done, "", &by);
        let started = Instant::now();
        self.live_call(msg, LiveCall { id, tool: log.tool.clone(), what: log.what.clone(), since: started }, fx);
        let s = &store.settings;
        // 要上网的经后端的连接池，别的在自己的线程上执行
        let (stop, result): (Option<_>, Outcome<agent::Ran>) = match call {
            agent::Call::Fetch(a) => {
                let fut = web::fetch(self.backend.clone(), a.url, s.protocol, a.render);
                (None, Box::pin(async move { fut.await.map(agent::Ran::from) }))
            }
            agent::Call::Search(_) if !s.search.configured() => (None, Box::pin(async { Err("web search is not set up; the user can configure a search service in Silky's settings under Services".to_owned()) })),
            agent::Call::Search(a) => {
                let fut = self.backend.search(&s.search, s.protocol, &a.query);
                (None, Box::pin(async move { fut.await.map(|(hits, _)| agent::Ran::from(web::search_text(&a.query, &hits))) }))
            }
            call => {
                let (stop, result) = agent::spawn(call, agent::workdir(&s.agent), self.conv_id.unwrap_or(0));
                (Some(stop), Box::pin(result))
            }
        };
        let m = &mut self.mcp;
        match &owner {
            Owner::Main(_) => m.running.push((id, doing)),
            Owner::Sub { sub, .. } => {
                if let Some(s) = m.subs.iter_mut().find(|s| s.id == *sub) {
                    s.doing = doing;
                }
            }
        }
        if let Some(stop) = stop {
            m.stops.push(stop);
        }
        let batch = m.batch;
        let post = fx.post();
        fx.spawn(async move {
            let r = result.await;
            let ms = started.elapsed().as_millis() as u64;
            let (r, diff) = match r {
                Ok(agent::Ran { text, diff }) => (Ok(text), diff),
                Err(e) => (Err(e), None),
            };
            let note = agent::note(&log.tool, r.as_deref().map_err(String::as_str));
            let log = agent::finish_log(log, r.is_ok(), via.as_deref(), r.as_ref().unwrap_or_else(|e| e), diff, ms);
            post.send(move |w: &mut World, fx| w.chat.agent_done(batch, id, owner, msg, note, log, &mut w.store, fx));
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn agent_done(&mut self, batch: u64, id: u64, owner: Owner, msg: u64, note: String, log: CallLog, store: &mut Store, fx: &mut Fx<World>) {
        if self.mcp.batch == batch {
            self.mcp.running.retain(|(i, _)| *i != id);
        }
        self.drop_live(msg, id);
        self.finish(batch, owner, msg, note, log, store, fx);
    }

    /// 一次调用开始执行：回复底下先列出这一行，用时一秒一秒往上数（见 calls.rs）。那条回复还没进列表时不列
    pub(super) fn live_call(&mut self, msg: u64, call: LiveCall, fx: &mut Fx<World>) {
        let pending = self.turn.as_mut().and_then(|t| t.pending.as_mut());
        let Some(m) = self.messages.iter_mut().chain(pending).find(|m| m.id == msg) else { return;
        };
        m.live.push(call);
        if self.live_tick.is_some() {
            return;
        }
        // 每到某个调用的整秒重写一次。没有在执行的了就停下（在那一刻把自己丢掉）
        let post = fx.post();
        self.live_tick = Some(fx.spawn(async move {
            let mut wait = Duration::from_secs(1);
            loop {
                silky_flat::Timer::after(wait).await;
                let next = post.ask(|w: &mut World, _| {
                    let next = w.chat.live_wait();
                    if next.is_none() {
                        w.chat.live_tick = None;
                    }
                    next
                });
                match next.await {
                    Ok(Some(d)) => wait = d,
                    _ => break,
                }
            }
        }));
    }

    /// 调用执行完了：那一行换成调用记录（见 log_call）
    pub(super) fn drop_live(&mut self, msg: u64, id: u64) {
        let pending = self.turn.as_mut().and_then(|t| t.pending.as_mut());
        if let Some(m) = self.messages.iter_mut().chain(pending).find(|m| m.id == msg) {
            m.live.retain(|c| c.id != id);
        }
    }

    /// 离最近一个在执行的调用数到下一整秒还有多久；没有在执行的为 None
    pub(super) fn live_wait(&self) -> Option<Duration> {
        let now = Instant::now();
        self.messages.iter().flat_map(|m| &m.live).map(|c| {
            let ms = now.saturating_duration_since(c.since).as_millis() as u64;
            Duration::from_millis(1000 - ms % 1000 + 5)
        }).min()
    }

    /// 一次调用有了结果（执行完、被拒绝）：记在回复上，结果交给主 AI 或子代理
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish(&mut self, batch: u64, owner: Owner, msg: u64, note: String, log: CallLog, store: &mut Store, fx: &mut Fx<World>) {
        if self.mcp.batch != batch {
            return;
        }
        self.log_call(msg, log);
        self.persist(store);
        match owner {
            Owner::Main(call) => self.mcp_done(batch, tagged(note, call.as_deref()), store, fx),
            Owner::Sub { tx, .. } => {
                let _ = tx.send(note);
            }
        }
    }

    /// 调用记录挂到发起它的那条回复上。那条只有标记、没有进列表的话，先攒着，挂到下一条进列表的回复上
    pub(super) fn log_call(&mut self, msg: u64, log: CallLog) {
        if let Some(m) = self.messages.iter_mut().find(|m| m.id == msg) {
            return m.push_call(log);
        }
        if let Some(m) = self.turn.as_mut().and_then(|t| t.pending.as_mut()).filter(|m| m.id == msg) {
            return m.push_call(log);
        }
        self.orphan_calls.push(log);
    }

    /// 还没回来的 MCP 调用作废，回来了的结果记进上下文（AI 下次看得到）。有调用在途时返回 true
    pub(super) fn cancel_mcp(&mut self) -> bool {
        let done = std::mem::take(&mut self.mcp);
        // 没执行完的调用连同那一行一起作废（正在跑的命令随 Stops 停下，不再记下来）
        let pending = self.turn.as_mut().and_then(|t| t.pending.as_mut());
        for m in self.messages.iter_mut().chain(pending) {
            m.live.clear();
        }
        self.live_tick = None;
        for n in done.notes.into_iter().chain(done.waiting.into_iter().flatten()) {
            self.note_hidden(Role::User, n);
        }
        done.inflight > 0
    }
}
