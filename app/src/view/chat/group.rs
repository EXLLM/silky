//! 群聊的调度：对方（或某个成员）说完一句之后，问群里的成员要不要接话（提示词与名单见 ai/group.rs）。
//! - 每个成员的请求是一个通道：内容先攒着，看出 TA 开口了（有了看得见的正文）才“拿到话筒”，
//!   攒下的内容交给这一轮回复（turn.rs），之后的内容直接跟上，逐字入场与单人对话一样；只写了沉默标记的通道直接丢掉；
//! - 并行：同时问所有有新消息可回的成员，开口的按先后一个接一个地播；这一轮播完，每个人都看得到同时说出的这几句，
//!   再问一轮；
//! - 逐个：一次只问一个。有人开口，播完后以这句为新的话头重新排；一圈都不说话就停；
//! - 对方说一句之后，AI 们最多连说 GroupCard::run_limit 条。对方发新消息、Esc、换对话都会停下所有通道。
//!
//! 拿着话筒的通道，任务交给 ChatView::stream_task、回复交给 turn：取消、停止、保存都走单人对话的那一套。
//!
//! 裁判开着时（见 ai/judge.rs），每条新消息播出来以后交给裁判，一次判一条；判完了才问下一轮，成员看到的是判过的上下文。
//! 消息照常马上显示给对方：对方看得到全部

use std::collections::VecDeque;

use silky_flat::{Fx, Task};

use crate::ai::backend::{Endpoint, ReplyRequest};
use crate::ai::judge;
use crate::ai::prompt::{self, BuiltinKey};
use crate::ai::tools::{Piece, Syntax, Tool, ToolFilter};
use crate::data::store::{
    ConvSummary, GroupCard, GroupMode, GroupPace, GroupSight, MemberView, Perception, Sense, Settings, Store, StoredRole, VnFocus,
};
use crate::text::markdown::strip_think;
use crate::text::message::{Message, Role};
use crate::view::{usable, ChatView, ToolPrompts, World};

/// 通道里的回复看出了什么
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// 还在想（只有思维链、标记，或者什么都还没有）
    Pending,
    /// 开口了：第几个开口的（按这个顺序拿话筒）
    Speaks(u64),
    /// 不说话
    Silent,
}

/// 一个成员这一轮的请求
struct Lane {
    /// 通道的编号，也是拿到话筒后这条回复的 id（网络线程按它送内容）
    id: u64,
    member: u64,
    /// 丢掉即取消请求
    task: Option<Task<()>>,
    filter: ToolFilter,
    /// 收到的原文：拿到话筒时整段交给回复
    raw: String,
    /// 过滤掉标记以后的文字：看 TA 开没开口
    said: String,
    silent: bool,
    verdict: Verdict,
    /// 流结束了，以及失败的原因
    ended: Option<Option<String>>,
}

impl Lane {
    /// 新到的一段：看 TA 开没开口
    fn feed(&mut self, chunk: &str, order: &mut u64) {
        self.raw.push_str(chunk);
        let pieces = self.filter.feed(chunk);
        self.judge(pieces, order);
    }

    fn finish(&mut self, err: Option<String>, order: &mut u64) {
        let pieces = self.filter.finish();
        self.ended = Some(err);
        self.judge(pieces, order);
        if self.verdict == Verdict::Pending {
            self.verdict = Verdict::Silent;
        }
    }

    fn judge(&mut self, pieces: Vec<Piece>, order: &mut u64) {
        for p in pieces {
            match p {
                Piece::Text(t) => self.said.push_str(&t),
                Piece::Tool(Tool::NoAction) => self.silent = true,
                // 生成图片、视频也算开口：占位要出现在列表里
                Piece::Tool(Tool::Image(_) | Tool::Video(_)) => self.said.push('\u{fffc}'),
                Piece::Tool(_) => {}
            }
        }
        if self.verdict != Verdict::Pending {
            return;
        }
        if opened(&self.said) {
            *order += 1;
            self.verdict = Verdict::Speaks(*order);
        } else if self.silent {
            self.verdict = Verdict::Silent;
        }
    }
}

/// 已经说出看得见的话了：去掉思维链还有字。只有一个 `<` 起头的短片段时可能是没写完的思维链标记，再等等
fn opened(said: &str) -> bool {
    let body = strip_think(said);
    let body = body.trim();
    !body.is_empty() && !(body.starts_with('<') && body.len() < 16)
}

/// 群聊此刻的调度状态（见模块说明）
#[derive(Default)]
pub(in crate::view) struct Crew {
    lanes: Vec<Lane>,
    /// 逐个问时，这一轮还没问到的成员
    queue: VecDeque<u64>,
    /// 拿着话筒的成员（TA 的回复在 turn 里）
    floor: Option<u64>,
    /// 对方说话以后 AI 们说了几条
    run: u32,
    /// 这一轮有人开口了（并行：播完再问一轮）
    spoke: bool,
    /// 开口的先后
    order: u64,
    /// 群聊刚开始：这一轮问的是开场白设成“AI 自己说”的成员
    opening: bool,
    /// 下一个开的通道是重说：请求最后加一句通知，叫 TA 这次一定开口
    redo: bool,
    /// 这一轮里最近一次请求失败的原因：一个人都没开口时显示出来
    error: Option<String>,
    /// 正在判的消息与请求（丢掉即取消）
    judging: Option<(u64, Task<()>)>,
    /// 等裁判判完再问下一轮
    wait_round: bool,
    /// 裁判最近一次失败的原因：这一轮结束时显示出来
    judge_error: Option<String>,
}

impl Crew {
    /// 拿着话筒的成员；0 为没有（单人对话也是 0）
    pub(in crate::view) fn floor_member(&self) -> u64 {
        self.floor.unwrap_or(0)
    }

    pub(in crate::view) fn has_floor(&self) -> bool {
        self.floor.is_some()
    }

    /// 还有成员在想、在说
    pub(in crate::view) fn busy(&self) -> bool {
        !self.lanes.is_empty() || !self.queue.is_empty() || self.floor.is_some() || self.judging.is_some()
    }

    /// 停下所有通道（请求随任务取消）。返回之前有没有在进行
    pub(in crate::view) fn stop(&mut self) -> bool {
        let busy = self.busy();
        *self = Self::default();
        busy
    }
}

/// 裁判的判定交给这条消息：说明那一行（有人没全感知到时），与点开后列出的各人的理由
pub(in crate::view) fn show_perception(m: &mut Message, p: &Perception, s: &Settings) {
    m.note = perception_note(p, s).map(Into::into);
    let rows: Vec<(String, String)> = p
        .heard
        .iter()
        .filter_map(|h| {
            let name = s.character(h.who)?.name.trim().to_owned();
            let what = match h.get {
                Sense::All => crate::i18n::tr("全部感知到"),
                Sense::Part => crate::i18n::tr("只感知到一部分"),
                Sense::None => crate::i18n::tr("没有感知到"),
            };
            let mut detail = h.why.trim().to_owned();
            if h.get == Sense::Part && !h.part.trim().is_empty() {
                let part = crate::i18n::trf("感知到的：{}", &[&h.part.trim()]);
                detail = if detail.is_empty() { part } else { format!("{detail}\n{part}") };
            }
            Some((format!("{name} · {what}"), detail))
        })
        .collect();
    m.perceived = rows.into();
}

/// 回复上方那行说明：谁只感知到一部分、谁没有感知到。都感知到了的不写
pub(in crate::view) fn perception_note(p: &Perception, s: &Settings) -> Option<String> {
    let names = |get: Sense| {
        p.heard
            .iter()
            .filter(|h| h.get == get)
            .filter_map(|h| s.character(h.who))
            .map(|c| c.name.trim().to_owned())
            .collect::<Vec<_>>()
            .join("、")
    };
    let (part, none) = (names(Sense::Part), names(Sense::None));
    let mut out = Vec::new();
    if !part.is_empty() {
        out.push(crate::i18n::trf("{} 只感知到一部分", &[&part]));
    }
    if !none.is_empty() {
        out.push(crate::i18n::trf("{} 没有感知到", &[&none]));
    }
    (!out.is_empty()).then(|| out.join(" · "))
}

/// 这个成员在视觉小说里的名字：(名牌上的名字, 演 TA 的人物)。没有人物形象时名牌用角色卡的名字
pub(in crate::view) fn stage_name(s: &Settings, member: u64) -> Option<(String, Option<String>)> {
    let card = s.character(member)?;
    let cast = s.vn.characters.iter().find(|v| v.id == card.cast).map(|v| crate::ai::stage::display_name(v).to_owned());
    let plate = cast.clone().unwrap_or_else(|| card.name.trim().to_owned());
    Some((plate, cast))
}

/// 群里此刻还在的成员：(角色卡 id, 名字)。删掉的角色卡不算
fn roster(s: &Settings, g: &GroupCard) -> Vec<(u64, String)> {
    g.members.iter().filter_map(|&id| s.character(id)).map(|c| (c.id, c.name.trim().to_owned())).collect()
}

impl ChatView {
    /// 对方说了话（发出提问、重试、改了提问）：AI 们重新开始数，问一轮
    pub(in crate::view) fn crew_start(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        self.crew.stop();
        self.crew_round(store, fx);
    }

    /// 群聊刚开始：开场白写好了的成员直接说出来，开场白交给 AI 的成员问一轮（TA 们也可以不说）
    pub(in crate::view) fn greet_group(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        use crate::data::store::GreetingMode;
        let s = &store.settings;
        let Some(g) = s.group(self.group) else { return };
        let message_bytes = s.message_limit.message_bytes();
        let (mut said, mut ai) = (false, false);
        let seed = crate::data::store::now_ms();
        for c in g.members.iter().filter_map(|&id| s.character(id)) {
            match c.greeting_mode {
                GreetingMode::Custom if !c.pick_greeting(seed ^ c.id).is_empty() => {
                    let text = crate::ai::macros::expand(c.pick_greeting(seed ^ c.id), &self.macro_env(s, c.id));
                    let mut m = Message::restored_with_limit(crate::view::fresh_id(), Role::Assistant, text, message_bytes);
                    m.speaker = c.id;
                    m.stage_name = stage_name(s, c.id);
                    self.messages.push(m);
                    said = true;
                }
                GreetingMode::Ai => ai = true,
                _ => {}
            }
        }
        if said {
            self.persist(store);
            self.scroll.borrow_mut().stick_bottom();
        }
        let s = &store.settings;
        if ai && s.configured() && !s.model.trim().is_empty() {
            self.crew.stop();
            self.crew.opening = true;
            self.crew_round(store, fx);
        }
    }

    /// 重说这个成员的一句（重试）：只问 TA，TA 说完照常往下
    pub(in crate::view) fn crew_redo(&mut self, member: u64, store: &mut Store, fx: &mut Fx<World>) {
        self.crew.stop();
        self.wakes = 0;
        self.crew.redo = true;
        self.open_lane(member, store, fx);
        self.crew.redo = false;
        if self.crew.lanes.is_empty() {
            self.crew_done(store);
        }
    }

    /// 问一轮：有新消息可回的成员，按点名、打乱排好。裁判开着时先等还没判的消息判完
    fn crew_round(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        self.crew.spoke = false;
        let Some(limit) = store.settings.group(self.group).map(GroupCard::run_limit) else {
            self.crew.stop();
            return;
        };
        if self.crew.run >= limit {
            self.crew_done(store);
            return;
        }
        if self.crew_judge(store, fx) {
            self.crew.wait_round = true;
            return;
        }
        let s = &store.settings;
        let Some(g) = s.group(self.group) else { return };
        let speakers: Vec<u64> = self.messages.iter().filter(|m| usable(m)).map(|m| if m.role == Role::User { 0 } else { m.speaker }).collect();
        // 开场：开场白交给 AI、还没说过话的成员。之后：自己说完以后又有人说了话的成员
        let opening = std::mem::take(&mut self.crew.opening);
        let ai_opens =
            |id: u64| s.character(id).is_some_and(|c| c.greeting_mode == crate::data::store::GreetingMode::Ai) && !speakers.contains(&id);
        let members: Vec<(u64, String)> = roster(s, g).into_iter().filter(|(id, _)| if opening { ai_opens(*id) } else { crate::ai::group::has_news(speakers.iter().copied(), *id) }).collect();
        let trigger = self.messages.iter().rev().find(|m| usable(m)).map_or("", |m| m.text.as_str());
        let order = crate::ai::group::order(&members, trigger, crate::data::store::now_ms());
        if order.is_empty() {
            self.crew_done(store);
            return;
        }
        match g.pace {
            GroupPace::Sequential => {
                self.crew.queue = order.into();
                self.crew_ask_next(store, fx);
            }
            GroupPace::Parallel => {
                for id in order {
                    self.open_lane(id, store, fx);
                }
                if self.crew.lanes.is_empty() {
                    self.crew_done(store);
                }
            }
        }
    }

    /// 逐个问：问下一个；问完了这一轮就结束
    fn crew_ask_next(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        while self.crew.lanes.is_empty() {
            let Some(id) = self.crew.queue.pop_front() else {
                self.crew_done(store);
                return;
            };
            self.open_lane(id, store, fx);
        }
    }

    /// 给这个成员开一个通道
    fn open_lane(&mut self, member: u64, store: &Store, fx: &mut Fx<World>) {
        let Some(req) = self.member_request(member, store) else { return;
        };
        // 宏改过的全局变量：这里改不了设置，交给根视图
        if self.globals.borrow().is_some() {
            fx.later(|w, _| w.chat.commit_globals(&mut w.store));
        }
        let id = crate::view::fresh_id();
        let task = self.backend.request_lane(req, id, fx);
        let filter = ToolFilter::new(Syntax::for_group(&store.settings));
        self.crew.lanes.push(Lane { id, member, task: Some(task), filter, raw: String::new(), said: String::new(), silent: false, verdict: Verdict::Pending, ended: None });
    }

    /// 以这个成员的身份请求：TA 的角色卡、TA 的群聊说明、从 TA 的视角看的上下文
    pub(in crate::view) fn member_request(&self, me: u64, store: &Store) -> Option<ReplyRequest> {
        let settings = store.settings.clone();
        let g = settings.group(self.group)?;
        let card = settings.character(me)?;
        let syntax = Syntax::for_group(&settings);
        let cast = self.vn_stage.then(|| self.stage_cast(&settings.vn.characters));
        let focus = settings.vn_focus(self.project) == VnFocus::Ai;
        let acts = syntax.prompt(cast.as_deref(), focus).map(|d| prompt::custom_or(&settings, BuiltinKey::Tools, d));
        let gen = syntax.gen_prompt(&settings.media_gen).map(|d| prompt::custom_or(&settings, BuiltinKey::Gen, d));
        let tools = ToolPrompts { acts, gen, mcp: None, agent: None };
        let others: Vec<String> = roster(&settings, g).into_iter().filter(|(id, _)| *id != me).map(|(_, n)| n).collect();
        let others: Vec<&str> = others.iter().map(String::as_str).collect();
        let key = match g.mode {
            GroupMode::Chat => BuiltinKey::GroupChat,
            GroupMode::Scene => BuiltinKey::GroupScene,
        };
        let template = prompt::custom_or(&settings, key, crate::ai::group::default_prompt(g.mode).to_owned());
        let user = prompt::names(&settings, None).0;
        let brief = crate::ai::group::fill(&template, g, card.name.trim(), &others, user, syntax.silent_tag());
        // 裁判开着时用 TA 自己的总结：共用的那份里有别人没感知到的事
        let summary = match g.sight {
            GroupSight::All => self.summary.as_ref(),
            GroupSight::Judge => self.views.iter().find(|v| v.who == me).map(|v| &v.summary),
        };
        let summary = summary.map(|s| s.text.as_str());
        let (mut history, _) = self.reply_context(&syntax, &settings, me);
        // 对方还没说过话（群聊刚开始）：reply_context 补的单人对话开场通知换成群聊的；只有别人的开场白时补在最后
        if !self.messages.iter().any(|m| usable(m) && m.role == Role::User) {
            match history.first_mut() {
                Some(first) if crate::ai::tools::is_note(&first.text) => first.text = crate::ai::tools::group_opening_note(),
                _ => history.push(crate::ai::backend::CtxMsg::new(Role::User, crate::ai::tools::group_opening_note())),
            }
        }
        if self.crew.redo {
            history.push(crate::ai::backend::CtxMsg::new(Role::User, crate::ai::tools::redo_note()));
        }
        // 视觉小说开着时：形象的提示词只列 TA 自己演的人物
        let stage = cast.as_deref().and_then(|c| {
            let mine: Vec<_> = c.iter().filter(|v| v.id == card.cast).cloned().collect();
            crate::ai::stage::prompt(&mine).map(|d| prompt::custom_or(&settings, BuiltinKey::Stage, d))
        });
        let (system, layout) = self.system_prompts_for(&settings, tools, stage, store, me, Some(brief), summary);
        let call_tags = syntax.call_tags();
        let mut settings = settings;
        crate::ai::preset::apply_params(&mut settings);
        Some(ReplyRequest { settings, history, system, layout, recognize: Vec::new(), tools: Vec::new(), call_tags, same_prefix: false })
    }

    /// 网络线程送来通道里的一段。返回 false 表示这个通道没用了（不说话、被取消），请求停下
    pub(crate) fn lane_push(&mut self, lane: u64, chunk: &str, store: &mut Store, fx: &mut Fx<World>) -> bool {
        if self.turn.as_ref().is_some_and(|t| t.is_for(lane)) {
            let alive = self.turn_push(chunk, store, fx);
            // 回复超过长度上限被截断：这一轮没有走到收尾
            if self.turn.is_none() && self.crew.has_floor() {
                self.crew_turn_closed(store, fx);
            }
            return alive;
        }
        let Some(l) = self.crew.lanes.iter_mut().find(|l| l.id == lane) else { return false;
        };
        l.feed(chunk, &mut self.crew.order);
        match l.verdict {
            Verdict::Silent => {
                self.crew.lanes.retain(|l| l.id != lane);
                self.crew_next(store, fx);
                false
            }
            Verdict::Speaks(_) => {
                self.crew_pass_floor(store, fx);
                true
            }
            Verdict::Pending => true,
        }
    }

    /// 通道的流结束了（err 为 Some 表示失败）
    pub(crate) fn lane_end(&mut self, lane: u64, err: Option<String>, store: &mut Store, fx: &mut Fx<World>) {
        if self.turn.as_ref().is_some_and(|t| t.is_for(lane)) {
            self.turn_finish(err, store, fx);
            return;
        }
        let Some(l) = self.crew.lanes.iter_mut().find(|l| l.id == lane) else { return;
        };
        l.task = None;
        // 失败、什么都没说的通道不播：一个人都没开口时再显示失败的原因
        if let Some(e) = err.as_ref().filter(|_| !opened(&l.said)) {
            self.crew.error = Some(e.clone());
            l.verdict = Verdict::Silent;
        }
        l.finish(err, &mut self.crew.order);
        if l.verdict == Verdict::Silent {
            self.crew.lanes.retain(|l| l.id != lane);
        }
        self.crew_next(store, fx);
    }

    /// 一个通道定下来不说话了：话筒空着就交给下一个开口的；这一轮都定下来了，按节奏往下走
    fn crew_next(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        self.crew_pass_floor(store, fx);
        if self.crew.floor.is_some() || !self.crew.lanes.is_empty() {
            return;
        }
        let pace = store.settings.group(self.group).map(|g| g.pace);
        match pace {
            Some(GroupPace::Sequential) => self.crew_ask_next(store, fx),
            Some(GroupPace::Parallel) if self.crew.spoke => self.crew_round(store, fx),
            _ => self.crew_done(store),
        }
    }

    /// 话筒空着时交给最先开口的通道：攒下的内容交给新的一轮回复，之后的内容直接跟上
    fn crew_pass_floor(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        if self.crew.floor.is_some() || self.turn.is_some() {
            return;
        }
        let limit = store.settings.group(self.group).map_or(0, GroupCard::run_limit);
        if self.crew.run >= limit {
            // 说够了：还在想的、等着播的都不要了
            self.crew.lanes.clear();
            self.crew.queue.clear();
            return;
        }
        let next = self.crew.lanes.iter().enumerate().filter_map(|(i, l)| if let Verdict::Speaks(n) = l.verdict { Some((n, i)) } else { None }).min();
        let Some((_, i)) = next else { return };
        let lane = self.crew.lanes.remove(i);
        self.crew.floor = Some(lane.member);
        self.crew.spoke = true;
        let message_bytes = store.settings.message_limit.message_bytes();
        let mut reply = Message::streaming_with_limit(lane.id, Role::Assistant, message_bytes);
        reply.speaker = lane.member;
        reply.stage_name = stage_name(&store.settings, lane.member);
        self.make_room(1, store, fx);
        self.turn = Some(super::turn::Turn::new(reply, Syntax::for_group(&store.settings)));
        self.stream_task = lane.task;
        self.turn_push(&lane.raw, store, fx);
        if let Some(err) = lane.ended {
            if self.turn.as_ref().is_some_and(|t| t.is_for(lane.id)) {
                self.turn_finish(err, store, fx);
            }
        }
        if self.turn.is_none() && self.crew.floor.is_some() {
            self.crew_turn_closed(store, fx);
        }
    }

    /// 拿着话筒的成员说完了（turn.rs 的 close_turn）：算一条，接着往下。裁判开着时这就开始判 TA 说的话
    pub(in crate::view) fn crew_turn_closed(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        if self.crew.floor.take().is_none() {
            return;
        }
        self.crew.run += 1;
        self.stream_task = None;
        self.crew_judge(store, fx);
        let pace = store.settings.group(self.group).map(|g| g.pace);
        match pace {
            // 以刚说的这句为新的话头，重新排
            Some(GroupPace::Sequential) => {
                self.crew.queue.clear();
                self.crew_round(store, fx);
            }
            Some(GroupPace::Parallel) => self.crew_next(store, fx),
            None => {
                self.crew.stop();
            }
        }
    }

    /// 这一轮问完了，没有人要说话：一个人都没开口、又有请求失败时，把原因显示出来；裁判失败过也说一声
    fn crew_done(&mut self, store: &mut Store) {
        let error = self.crew.error.take().filter(|_| self.crew.run == 0);
        let judge = self.crew.judge_error.take();
        // 最后几句可能还在判：判完自己收尾（见 judged）
        let judging = self.crew.judging.take();
        self.crew.stop();
        self.crew.judging = judging;
        let message_bytes = store.settings.message_limit.message_bytes();
        let judge = judge.map(|e| crate::i18n::trf("裁判没判出来，按所有人都感知到算：{}", &[&e]));
        for e in error.into_iter().chain(judge) {
            let mut m = Message::completed_with_limit(crate::view::fresh_id(), Role::Assistant, e, message_bytes);
            m.error = true;
            self.messages.push(m);
        }
        self.persist(store);
    }

    /// 对话里的每条消息（较早移出列表的在前）从这个成员的视角看是什么：(自己说的为 Assistant, 文字)；没感知到的为 None。
    /// 下标与总结记下的位置（ConvSummary::covered）是同一套
    fn member_lines(&self, me: u64, s: &Settings) -> Vec<Option<(Role, String)>> {
        let user = prompt::names(s, None).0;
        let name = |id: u64| s.character(id).map_or_else(|| crate::i18n::tr("未命名").to_owned(), |c| c.name.trim().to_owned());
        let line = |user_said: bool, speaker: u64, heard: Option<&Perception>, own: String, shown: String| -> Option<(Role, String)> {
            if !user_said && speaker == me {
                return Some((Role::Assistant, own));
            }
            let by = if user_said { user.to_owned() } else { name(speaker) };
            match heard.and_then(|p| p.of(me)) {
                Some(h) if h.get == Sense::None => None,
                Some(h) => Some((Role::User, crate::ai::group::partly(&by, &h.part))),
                None => Some((Role::User, crate::ai::group::quoted(&by, &shown))),
            }
        };
        let archived = self.archived.iter().map(|m| {
            let plain = strip_think(&crate::ai::stage::strip(&m.text).0).into_owned();
            line(m.role == StoredRole::User, m.speaker, m.heard.as_ref(), strip_think(&m.text).into_owned(), plain)
        });
        let shown = self.messages.iter().filter(|m| usable(m)).map(|m| {
            line(
                m.role == Role::User,
                m.speaker,
                m.heard.as_ref(),
                strip_think(m.history_text()).into_owned(),
                strip_think(&m.text).into_owned(),
            )
        });
        archived.chain(shown).collect()
    }

    /// 裁判开着的群聊：每个成员各总结一份自己感知到的（一次总结一个人，总结完接着看下一个）。
    /// 记忆不在这里记：同一件事每个成员各记一遍
    pub(in crate::view) fn summarize_members(&mut self, force: bool, store: &Store, fx: &mut Fx<World>) {
        let s = &store.settings;
        let Some(g) = s.group(self.group) else { return };
        let total = self.archived.len() + self.messages.iter().filter(|m| usable(m)).count();
        let end = total.saturating_sub(if force { 0 } else { s.summary.keep as usize });
        let every = if self.project != 0 { s.summary.project_every } else { s.summary.every }.max(1) as usize;
        let done = |id: u64| self.views.iter().find(|v| v.who == id).map_or(0, |v| v.summary.covered).min(total);
        let Some(me) = roster(s, g).into_iter().map(|(id, _)| id).find(|&id| end > done(id) && (force || end - done(id) >= every)) else {
            return;
        };
        let from = done(me);
        let lines = self.member_lines(me, s);
        let picked: Vec<(usize, (Role, String))> =
            lines[from..end].iter().enumerate().filter_map(|(k, l)| l.clone().map(|l| (from + k, l))).collect();
        let previous = self.views.iter().find(|v| v.who == me).map(|v| v.summary.text.clone());
        let base = prompt::custom_or(s, BuiltinKey::Summary, prompt::SUMMARY_SYSTEM.to_owned());
        let msgs: Vec<(Role, String)> = picked.iter().map(|(_, l)| l.clone()).collect();
        let (system, user, taken) = prompt::summary_request(previous.as_deref(), &msgs, false, base);
        // 一次放不下的：总结到放进去的最后一条为止，下次接着
        let covered = if taken >= picked.len() { end } else { picked[taken].0 };
        let set = move |chat: &mut ChatView, text: String| {
            let summary = ConvSummary { text, covered, at: crate::data::store::now_ms() };
            match chat.views.iter_mut().find(|v| v.who == me) {
                Some(v) => v.summary = summary,
                None => chat.views.push(MemberView { who: me, summary }),
            }
        };
        // 这一段 TA 什么都没感知到：总结不变，只把位置往后挪
        if picked.is_empty() {
            set(self, previous.unwrap_or_default());
            self.summarize_members(force, store, fx);
            return;
        }
        let msgs = vec![serde_json::json!({ "role": "system", "content": system }), serde_json::json!({ "role": "user", "content": user })];
        let fut = self.backend.complete(Endpoint::chat(s, &s.summary.model), msgs);
        let post = fx.post();
        let task = fx.spawn(async move {
            let reply = fut.await;
            post.send(move |w: &mut World, fx| {
                w.chat.summary_task = None;
                let Ok(reply) = reply else { return };
                let (text, _) = prompt::parse_summary(&reply);
                if text.is_empty() {
                    return;
                }
                set(&mut w.chat, text);
                w.chat.persist(&mut w.store);
                w.chat.maybe_summarize(force, &w.store, fx);
            });
        });
        self.summary_task = Some((task, covered));
    }

    /// 群里此刻的成员连同角色提示词（交给裁判的名单）
    fn judge_roster(s: &Settings, g: &GroupCard) -> Vec<judge::Member> {
        g.members.iter().filter_map(|&id| s.character(id)).map(|c| (c.id, c.name.trim().to_owned(), c.prompt.clone())).collect()
    }

    /// 裁判开着时，把最早一条还没判的消息交给裁判。最近一次判过的消息之后的都要判；一条都没判过（刚打开裁判）时只判最新一条，
    /// 更早的算所有人都感知到。返回 true 表示有消息在判
    fn crew_judge(&mut self, store: &Store, fx: &mut Fx<World>) -> bool {
        if self.crew.judging.is_some() {
            return true;
        }
        let s = &store.settings;
        let Some(g) = s.group(self.group).filter(|g| g.sight == GroupSight::Judge) else {
            return false;
        };
        let shown: Vec<usize> = (0..self.messages.len())
            .filter(|&i| usable(&self.messages[i]) && self.turn.as_ref().is_none_or(|t| !t.is_for(self.messages[i].id)))
            .collect();
        let last_judged = shown.iter().rposition(|&i| self.messages[i].heard.is_some());
        let todo = match last_judged {
            Some(k) => shown.get(k + 1).copied(),
            None => shown.last().copied(),
        };
        let Some(i) = todo else { return false };
        let roster = Self::judge_roster(s, g);
        let user = prompt::names(s, None).0.to_owned();
        let name = |m: &Message| {
            if m.role == Role::User {
                user.clone()
            } else {
                roster.iter().find(|r| r.0 == m.speaker).map_or_else(|| crate::i18n::tr("未命名").to_owned(), |r| r.1.clone())
            }
        };
        let line = |m: &Message, heard: String| judge::Line { by: name(m), text: strip_think(&m.text).trim().to_owned(), heard };
        let before = &shown[..shown.iter().position(|&k| k == i).unwrap_or(0)];
        let recent: Vec<judge::Line> = before
            .iter()
            .rev()
            .take(judge::RECENT)
            .rev()
            .map(|&k| line(&self.messages[k], judge::heard_line(self.messages[k].heard.as_ref(), &roster)))
            .collect();
        let last_scene = before
            .iter()
            .rev()
            .filter_map(|&k| self.messages[k].heard.as_ref())
            .map(|p| p.scene.as_str())
            .find(|t| !t.trim().is_empty())
            .unwrap_or("");
        let m = &self.messages[i];
        let system = prompt::custom_or(s, BuiltinKey::Judge, judge::SYSTEM.to_owned());
        let msgs = judge::request(&system, &g.scene, &roster, last_scene, &recent, &line(m, String::new()));
        let fut = self.backend.complete(Endpoint::profile(s, g.judge_api), msgs);
        let id = m.id;
        let post = fx.post();
        let task = fx.spawn(async move {
            let reply = fut.await;
            post.send(move |w: &mut World, fx| w.chat.judged(id, reply, &mut w.store, fx));
        });
        self.crew.judging = Some((id, task));
        true
    }

    /// 裁判判完一条（或者失败了）：记在消息上，判下一条；都判完了、又在等着的话，问下一轮
    pub(crate) fn judged(&mut self, id: u64, reply: Result<String, String>, store: &mut Store, fx: &mut Fx<World>) {
        if self.crew.judging.as_ref().is_none_or(|j| j.0 != id) {
            return;
        }
        self.crew.judging = None;
        let s = &store.settings;
        let roster = s.group(self.group).map_or(Vec::new(), |g| Self::judge_roster(s, g));
        let Some(m) = self.messages.iter_mut().find(|m| m.id == id) else {
            return;
        };
        let speaker = if m.role == Role::User { 0 } else { m.speaker };
        let p = match reply.and_then(|r| judge::parse(&r, &roster, speaker)) {
            Ok(p) => p,
            Err(e) => {
                self.crew.judge_error = Some(e);
                Perception::default()
            }
        };
        if m.sources.is_empty() {
            show_perception(m, &p, s);
        }
        m.heard = Some(p);
        self.persist(store);
        if self.crew_judge(store, fx) {
            return;
        }
        if std::mem::take(&mut self.crew.wait_round) {
            self.crew_round(store, fx);
        } else if !self.crew.busy() {
            // 一轮已经结束，判完的是最后几句：裁判失败过的话这时说一声
            if self.crew.judge_error.is_some() {
                self.crew_done(store);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane() -> Lane {
        Lane { id: 1, member: 1, task: None, filter: ToolFilter::new(Syntax::default()), raw: String::new(), said: String::new(), silent: false, verdict: Verdict::Pending, ended: None }
    }

    #[test]
    fn a_lane_opens_on_visible_words_and_stays_quiet_on_silence() {
        let mut order = 0;
        let mut l = lane();
        for c in ["<think>要不要说", "呢</think>", "  "] {
            l.feed(c, &mut order);
        }
        assert_eq!(l.verdict, Verdict::Pending, "只有思维链还算在想");
        l.feed("<no_action>", &mut order);
        l.finish(None, &mut order);
        assert_eq!(l.verdict, Verdict::Silent);

        let mut l = lane();
        l.feed("<thi", &mut order);
        assert_eq!(l.verdict, Verdict::Pending, "半截的思维链标记不算开口");
        l.feed("nk>嗯</think>我觉得", &mut order);
        assert_eq!(l.verdict, Verdict::Speaks(1));
        assert_eq!(l.raw, "<think>嗯</think>我觉得", "原文整段留着，拿到话筒时交给回复");

        let mut l = lane();
        l.feed("<think>算了", &mut order);
        l.finish(None, &mut order);
        assert_eq!(l.verdict, Verdict::Silent, "写完了也没开口就是不说话");
    }

    /// 群里三个人：甲说了一句，乙悄悄说了一句（裁判判定丙没听到、甲只听到一部分）
    fn whisper() -> super::super::msg_test::Test {
        use crate::data::store::{CharacterCard, Heard, Sense, StoredMsg, StoredRole};
        let said = |role, speaker: u64, text: &str, heard: Option<Perception>| StoredMsg {
            role,
            text: text.into(),
            speaker,
            heard,
            hidden: Vec::new(),
            timers: Vec::new(),
            attachments: Vec::new(),
            sources: Vec::new(),
            calls: Vec::new(),
            took: Default::default(),
            ghost: false,
        };
        let heard = Perception {
            heard: vec![
                Heard { who: 3, get: Sense::None, ..Heard::default() },
                Heard { who: 1, get: Sense::Part, part: "……别告诉……".into(), ..Heard::default() },
            ],
            scene: String::new(),
        };
        let msgs = vec![
            said(StoredRole::User, 0, "大家好", None),
            said(StoredRole::Assistant, 1, "甲的话", None),
            said(StoredRole::Assistant, 2, "（小声）别告诉丙", Some(heard)),
        ];
        super::super::msg_test::Test::new(1.0, (480.0, 640.0), msgs, |s| {
            s.characters = [(1, "甲"), (2, "乙"), (3, "丙")]
                .into_iter()
                .map(|(id, n)| CharacterCard { id, name: n.into(), ..CharacterCard::default() })
                .collect();
            s.groups =
                vec![GroupCard { id: 9, name: "茶会".into(), members: vec![1, 2, 3], sight: GroupSight::Judge, ..GroupCard::default() }];
        })
    }

    #[test]
    fn each_member_sees_the_chat_from_where_they_stand() {
        let t = whisper();
        let view = |me: u64, sight: GroupSight| {
            t.with(move |c, store, _| {
                c.group = 9;
                store.settings.groups[0].sight = sight;
                let (ctx, _) = c.reply_context(&Syntax::for_group(&store.settings), &store.settings, me);
                ctx.into_iter().map(|m| (m.role, m.text)).collect::<Vec<_>>()
            })
        };
        let (u, a) = (Role::User, Role::Assistant);
        assert_eq!(
            view(1, GroupSight::Judge),
            [(u, "【用户】大家好".to_owned()), (a, "甲的话".to_owned()), (u, "【乙】（你只感知到一部分）……别告诉……".to_owned())],
            "自己说的是 assistant；只听到一部分的只给那一部分"
        );
        assert_eq!(view(3, GroupSight::Judge), [(u, "【用户】大家好".to_owned()), (u, "【甲】甲的话".to_owned())], "没听到的整条不发");
        assert_eq!(view(2, GroupSight::Judge)[2], (a, "（小声）别告诉丙".to_owned()), "说话人自己总是完整知道");
        assert_eq!(view(3, GroupSight::All)[2], (u, "【乙】（小声）别告诉丙".to_owned()), "全都看得到时不看裁判的判定");
    }

    #[test]
    fn each_member_summarizes_only_what_they_perceived() {
        let t = whisper();
        let lines = |me: u64| t.with(move |c, store, _| c.member_lines(me, &store.settings));
        let (u, a) = (Role::User, Role::Assistant);
        assert_eq!(lines(3), [Some((u, "【用户】大家好".to_owned())), Some((u, "【甲】甲的话".to_owned())), None], "丙没听到乙的悄悄话");
        assert_eq!(lines(1)[1], Some((a, "甲的话".to_owned())));
        assert_eq!(lines(1)[2], Some((u, "【乙】（你只感知到一部分）……别告诉……".to_owned())));
    }

    #[test]
    fn written_greetings_open_the_group_without_asking_anyone() {
        use crate::data::store::GreetingMode;
        let t = super::super::msg_test::Test::new(1.0, (480.0, 640.0), Vec::new(), |s| {
            s.characters = [(1, "甲", "大家好，我是甲"), (2, "乙", "")]
                .into_iter()
                .map(|(id, n, g)| crate::data::store::CharacterCard {
                    id,
                    name: n.into(),
                    greeting: g.into(),
                    greeting_mode: if g.is_empty() { GreetingMode::None } else { GreetingMode::Custom },
                    ..Default::default()
                })
                .collect();
            s.groups = vec![GroupCard { id: 9, members: vec![1, 2], ..GroupCard::default() }];
        });
        let said = t.with(|c, store, fx| {
            c.reset();
            c.group = 9;
            c.greet(store, fx);
            assert!(!c.crew.busy(), "没有人的开场白交给 AI：不问");
            c.messages.iter().map(|m| (m.speaker, m.text.clone(), m.stage_name.clone().map(|n| n.0))).collect::<Vec<_>>()
        });
        assert_eq!(said, [(1, "大家好，我是甲".to_owned(), Some("甲".to_owned()))]);
    }

    #[test]
    fn parallel_lanes_play_one_after_another_and_silence_never_shows() {
        let t = whisper();
        let said = t.with(|c, store, fx| {
            c.group = 9;
            let g = &mut store.settings.groups[0];
            (g.sight, g.pace, g.max_run) = (GroupSight::All, GroupPace::Parallel, 2);
            for (id, member) in [(101, 1), (102, 2), (103, 3)] {
                let filter = ToolFilter::new(Syntax::for_group(&store.settings));
                c.crew.lanes.push(Lane {
                    id,
                    member,
                    task: None,
                    filter,
                    raw: String::new(),
                    said: String::new(),
                    silent: false,
                    verdict: Verdict::Pending,
                    ended: None,
                });
            }
            let before = c.messages.len();
            assert!(c.lane_push(101, "<think>要不要说呢", store, fx), "还在想");
            assert!(c.lane_push(102, "我先说", store, fx));
            assert_eq!(c.crew.floor, Some(2), "先开口的拿到话筒");
            c.lane_push(103, "<no_action>", store, fx);
            c.lane_end(103, None, store, fx);
            assert!(c.lane_push(101, "</think>我后说", store, fx), "话筒占着：攒着");
            assert_eq!(c.messages.len(), before + 1, "只有拿着话筒的在列表里");
            c.lane_end(102, None, store, fx);
            assert_eq!(c.crew.floor, Some(1), "说完了交给下一个开口的");
            c.lane_end(101, None, store, fx);
            assert!(!c.crew.busy(), "说够两条就停");
            c.messages[before..]
                .iter()
                .map(|m| (m.speaker, crate::text::markdown::strip_think(&m.text).trim().to_owned()))
                .collect::<Vec<_>>()
        });
        assert_eq!(said, [(2, "我先说".to_owned()), (1, "我后说".to_owned())], "不说话的丙什么都没留下");
    }

    #[test]
    fn speaking_lanes_queue_in_the_order_they_opened() {
        let mut order = 0;
        let (mut a, mut b) = (lane(), lane());
        b.feed("先说", &mut order);
        a.feed("后说", &mut order);
        assert!(matches!((a.verdict, b.verdict), (Verdict::Speaks(2), Verdict::Speaks(1))));
    }
}
