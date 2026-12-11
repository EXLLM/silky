//! 本地 agent 的调用：回复底下一行一行列出来（运行的命令、读写的文件、搜索……）。
//! 一行是：图标、工具、做了什么（命令、路径），写文件改文件的 +加 −删，状态圆点与用时，能点开的带箭头。
//! - 执行中：圆点向外泛开光晕，用时上扫着流光、一秒一秒往上数，换字时旧的飘走、新的升起（同设置里“测试”的那一套，见 kit.rs 的 status）；
//!   有了结果圆点渐变成结果的颜色（绿 = 完成，红 = 出错，灰 = 没有放行），用时停在最后的用时
//! - 入场：流式输出时新的一行一出现就入场，做了什么、+加 −删 的字按“文本过快动画”那一套参数一齐滑入（见 theme::fast_rise）；
//!   打开对话、滚回视口时与正文一样排进加载的波重播（见 load_front.rs）
//! - 命令与别的有结果的调用：点一下展开，列出完整的命令与结果的开头、结尾；展开、收起与思考过程同一套动作（见 sources.rs）
//! - 写文件、改文件：点一下在右边逐行对照着看（见 diff_view.rs），正在看的那一行亮着
//!
//! 最底下一行是这条回复用了多久（本地 agent 开着时才有；写着时也一秒一秒往上数）

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use silky_flat::rise::{CharRiseConfig, LoadFeed, Reveal, RiseCache, RiseText};
use silky_flat::*;
use silky_flat::{block, col, cover, row, ty, Ink, Skin, Type, Ui};

use super::load_front::{cue, LoadFront};
use super::md_motion::Enter;
use super::md_render::Fonts;
use super::render::{Hot, LoadGate};
use super::sources::{SourcesCard, SourcesFrame};
use crate::data::store::{CallLog, CallOutcome};
use crate::i18n::{tr, trf};
use crate::text::message::{LiveCall, Message};
use crate::theme::{added_ink, fast_rise, Theme};
use crate::util::{alpha_linear, mix};
use crate::view::widgets::kit::{DOT, DOT_RING};
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::World;

/// 一行多高（逻辑像素）
const ROW_H: f32 = 26.0;
/// 入场时从下面多远处升上来、最模糊到的 σ
const ROW_RISE: f32 = 6.0;
const ROW_BLUR: f32 = 4.0;
/// 排进加载的波时一行算几个字
const ROW_CHARS: usize = 12;
/// 做了什么、+加 −删 的字号与行高
const SUMMARY: (f32, f32) = (12.5, 18.0);
/// 点开后的结果：字号与行高
const DETAIL: (f32, f32) = (12.0, 17.0);
/// 结果那一块的底色（正文色的几成）
const DETAIL_FILL: f32 = 0.05;

/// 一条回复底下那几行的入场、展开状态（随消息存活，不保存）
#[derive(Default)]
pub(crate) struct CallStrip {
    rows: RefCell<Vec<Row>>,
    /// 最底下用时那一行
    foot: Row,
    /// 从对话记录恢复的：前几行（与用时那一行）随加载的波出来，之后新添的行照样一出现就入场
    loaded: Cell<Option<usize>>,
}

struct Row {
    /// 这一行开始入场的时刻（动画时间）：NaN 为还没轮到
    at: Rc<Cell<f64>>,
    /// 画过：之后再出来（滚出视口复位以后）都随加载的波
    seen: Cell<bool>,
    /// 这一行是在流式输出时出来的：字按“文本过快动画”的参数入场，复位以后改按加载动画重播
    fast: Cell<bool>,
    text: RiseCache,
    stats: RiseCache,
    /// 点开过才有
    fold: Option<Rc<SourcesCard>>,
}

impl Default for Row {
    fn default() -> Self {
        Self { at: Rc::new(Cell::new(f64::NAN)), seen: Cell::new(false), fast: Cell::new(false), text: RiseCache::default(), stats: RiseCache::default(), fold: None }
    }
}

impl Row {
    fn rewind(&self) {
        self.at.set(f64::NAN);
        self.fast.set(false);
        self.text.rewind();
        self.stats.rewind();
    }
}

/// 一行这一帧要用的：入场时刻、字的缓存、是不是流式输出时出来的
struct Seat {
    at: Rc<Cell<f64>>,
    fast: bool,
    text: RiseCache,
    stats: RiseCache,
    fold: Option<Rc<SourcesCard>>,
}

impl CallStrip {
    /// 从对话记录恢复了 n 次调用
    pub(crate) fn mark_loaded(&self, n: usize) {
        self.loaded.set(Some(n));
    }

    fn seat(&self, i: usize) -> Seat {
        let mut rows = self.rows.borrow_mut();
        if rows.len() <= i {
            rows.resize_with(i + 1, Row::default);
        }
        Self::seat_of(&rows[i], self.loaded.get().is_none_or(|n| i >= n))
    }

    fn seat_of(r: &Row, new: bool) -> Seat {
        // 这一次新添的行（流式输出时、调用刚开始执行）：第一次画就入场，字按“文本过快动画”滑入
        if new && !r.seen.get() && r.at.get().is_nan() {
            r.at.set(f64::NEG_INFINITY);
            r.fast.set(true);
        }
        r.seen.set(true);
        Seat { at: r.at.clone(), fast: r.fast.get(), text: r.text.clone(), stats: r.stats.clone(), fold: r.fold.clone() }
    }

    /// 滚出视口复位：滚回来时随加载的波重播
    pub(crate) fn rewind(&self) {
        self.rows.borrow().iter().for_each(Row::rewind);
        self.foot.rewind();
    }

    /// 展开或收起第 i 行的结果
    pub(in crate::view) fn toggle(&self, i: usize, now: f64) {
        let mut rows = self.rows.borrow_mut();
        if let Some(r) = rows.get_mut(i) {
            r.fold.get_or_insert_with(Rc::default).toggle(now);
        }
    }

    /// 各行结果这一帧的样子（没点开过的为 None），推进展开、收起的动画
    pub(in crate::view) fn frames(&self, calls: &[CallLog], now: f64) -> Vec<Option<SourcesFrame>> {
        let rows = self.rows.borrow();
        rows.iter().enumerate().map(|(i, r)| r.fold.as_ref().zip(calls.get(i)).map(|(f, c)| f.frame(detail(c).len(), now))).collect()
    }
}

/// 点开后列出的各行：(是命令, 文字)。命令前面带 `$ `；写文件、改文件看对照，不在这里列
fn detail(c: &CallLog) -> Vec<(bool, &str)> {
    if !c.diff.is_empty() {
        return Vec::new();
    }
    let shell = matches!(c.tool.as_str(), "bash" | "powershell");
    let cmd = if !c.cmd.is_empty() { c.cmd.as_str() } else if shell { c.what.as_str() } else { "" };
    let out = if c.out.trim().is_empty() { c.detail.as_str() } else { c.out.as_str() };
    let mut lines: Vec<(bool, &str)> = cmd.lines().map(|l| (true, l)).collect();
    lines.extend(out.lines().map(|l| (false, l)));
    lines
}

/// 用时：十秒以内带一位小数，一分钟以内按秒，再长的按分、秒
pub(in crate::view) fn took_label(ms: u64) -> String {
    if ms < 10_000 {
        trf("{} 秒", &[&format!("{:.1}", ms as f32 / 1000.0)])
    } else if ms < 60_000 {
        trf("{} 秒", &[&(ms / 1000)])
    } else {
        trf("{} 分 {} 秒", &[&(ms / 60_000), &(ms / 1000 % 60)])
    }
}

/// 还在走的用时：整秒
fn ticking(since: Instant) -> String {
    let s = since.elapsed().as_secs();
    if s < 60 { trf("{} 秒", &[&s]) } else { trf("{} 分 {} 秒", &[&(s / 60), &(s % 60)]) }
}

/// 工具的图标与名字
fn look_of(tool: &str) -> (Icon, &str) {
    match tool {
        "bash" => (Icon::Terminal, "Bash"),
        "powershell" => (Icon::Terminal, "PowerShell"),
        "job" => (Icon::Terminal, "Job"),
        "read" => (Icon::File, "Read"),
        "write" => (Icon::Edit, "Write"),
        "edit" => (Icon::Edit, "Edit"),
        "glob" => (Icon::File, "Glob"),
        "grep" => (Icon::File, "Grep"),
        "fetch" => (Icon::Globe, "Fetch"),
        "web_search" => (Icon::Globe, "Search"),
        "task" => (Icon::Branch, "Task"),
        "todo" => (Icon::Check, "Todo"),
        "ask" => (Icon::Chat, "Ask"),
        other => (Icon::File, other),
    }
}

/// 这一帧画那几行要用的
pub(in crate::view) struct Strip<'a> {
    pub(in crate::view) chat: u64,
    pub(in crate::view) theme: &'a Theme,
    /// 正文的颜色
    pub(in crate::view) fg: Hsl,
    pub(in crate::view) fonts: &'a Fonts,
    /// 点开后结果那一块的宽度
    pub(in crate::view) w: f32,
    pub(in crate::view) now: f64,
    pub(in crate::view) time: &'a Rc<Cell<f64>>,
    pub(in crate::view) scale: f32,
    pub(in crate::view) gate: LoadGate,
    pub(in crate::view) feed: &'a Rc<LoadFront>,
    /// 各行结果的展开状态（见 CallStrip::frames）
    pub(in crate::view) folds: &'a [Option<SourcesFrame>],
    /// 光标停在第几行上
    pub(in crate::view) hot: Option<usize>,
    /// 右边正对照着第几行改的文件
    pub(in crate::view) viewing: Option<usize>,
    /// 回复框跟着这几行走（流式输出时框按已出来的字拉伸）
    pub(in crate::view) reveal: Option<Rc<Reveal>>,
    /// 最底下显示用了多久
    pub(in crate::view) foot: bool,
}

/// 一行是记下的调用，还是正在执行的
#[derive(Clone, Copy)]
enum Entry<'a> {
    Done(&'a CallLog),
    Live(&'a LiveCall),
}

/// 回复底下的那几行与用时
pub(in crate::view) fn strip(ui: &mut Ui<World>, st: &Strip, m: &Message) {
    let foot = st.foot.then(|| match (m.reply_ms, m.began) {
        (Some(ms), _) => Some((took_label(ms), false)),
        (None, Some(t)) if !m.done => Some((ticking(t), true)),
        _ => None,
    });
    let foot = foot.flatten();
    if m.calls.is_empty() && m.live.is_empty() && foot.is_none() {
        return;
    }
    ui.node(&STRIP, 7, |ui| {
        let entries = m.calls.iter().map(Entry::Done).chain(m.live.iter().map(Entry::Live));
        for (i, e) in entries.enumerate() {
            call_row(ui, st, m, i, e);
        }
        if let Some((label, live)) = foot {
            took_row(ui, st, m, &label, live);
        }
    });
}

/// 这一行入场到哪了：还没轮到的排进加载的波（露出来了才登记），轮到了按加载动画的曲线升起、由虚到实
fn entering(ui: &mut Ui<World>, st: &Strip, at: &Rc<Cell<f64>>) -> Enter {
    let t0 = at.get();
    if t0.is_nan() {
        if !st.gate.hold {
            cue(ui, st.feed, at, ROW_CHARS, Some(ROW_H));
        }
        return Enter::HIDDEN;
    }
    // 流式输出时出来的行在第一次画的这一刻开始
    if t0 == f64::NEG_INFINITY {
        at.set(st.now);
    }
    let en = Enter::at((st.now - at.get()) as f32, &CharRiseConfig::loading());
    if !en.done() {
        ui.again();
    }
    en
}

/// 入场的位移、淡入、模糊，回复框跟着这一行（露出来了才算）
fn pose(ui: &mut Ui<World>, st: &Strip, en: Enter) {
    ui.shift(0.0, ROW_RISE * (1.0 - en.e));
    ui.opacity(en.o);
    if !en.done() {
        ui.haze(en.sigma(ROW_BLUR));
    }
    if let Some(r) = st.reveal.clone().filter(|_| en.o > 0.0) {
        ui.draw(&COVER, 9, move |d, _| r.note(f32::from(d.bounds.right()), f32::from(d.bounds.bottom())));
    }
}

/// 一段跟着入场的字：流式输出时出来的按“文本过快动画”的参数，复位以后与正文一起排进加载的波
fn rising(st: &Strip, s: &Seat, cache: RiseCache, text: impl Into<Str>, font: Typeface, color: Hsl) -> RiseText {
    let cfg = if s.fast { fast_rise() } else { CharRiseConfig::loading() };
    let t = RiseText::new(text, font, Px(SUMMARY.0), Px(SUMMARY.1), color)
        .with_config(cfg)
        .at_time(st.now)
        .with_cache(cache)
        .nowrap()
        .hold(st.gate.hold)
        .start_delay(if s.fast { 0.0 } else { st.gate.delay });
    if s.fast { t } else { t.feed(st.feed.clone() as Rc<dyn LoadFeed>) }
}

fn call_row(ui: &mut Ui<World>, st: &Strip, m: &Message, i: usize, e: Entry) {
    let seat = m.strip.seat(i);
    let en = entering(ui, st, &seat.at);
    let (tool, what) = match e {
        Entry::Done(c) => (c.tool.as_str(), c.what.as_str()),
        Entry::Live(c) => (c.tool.as_str(), c.what.as_str()),
    };
    let (icon, name) = look_of(tool);
    let done = match e {
        Entry::Done(c) => Some(c),
        Entry::Live(_) => None,
    };
    let diff = done.filter(|c| !c.diff.is_empty());
    let lines = done.map(detail).unwrap_or_default();
    let opens = diff.is_some() || !lines.is_empty();
    let lit = st.hot == Some(i) || st.viewing == Some(i);
    let theme = st.theme;
    let muted = mix(st.fg, theme.muted, 0.55);
    let (id, cid) = (m.id, st.chat);
    let (muted_i, lit_i) = (ui.ink(muted), ui.ink(theme.accent));
    ui.node(&ROW, i as u64, |ui| {
        pose(ui, st, en);
        ui.node(&HEAD[usize::from(opens)], 0, |ui| {
            if opens {
                let viewer = diff.is_some();
                ui.on_press(move |w, fx| {
                    if viewer {
                        w.open_diff(cid, id, i, fx);
                    } else if let Some(c) = w.chat_by_id_mut(cid) {
                        c.toggle_call(id, i);
                    }
                });
                ui.on_hover(move |w, _, on| {
                    if let Some(c) = w.chat_by_id_mut(cid) {
                        c.set_hot(Hot::Call(id, i), on);
                    }
                });
            }
            if icon_shown(icon) {
                ui.node(&ICON_BOX, 0, |ui| ui.icon(&ICON, icon as u32, if lit { lit_i } else { muted_i }));
            }
            ui.text_ink(&FIXED, &NAME, name, if lit { lit_i } else { muted_i });
            let ink = if lit { theme.accent } else { st.fg };
            let summary = rising(st, &seat, seat.text.clone(), what.to_owned(), st.fonts.mono.clone(), ink);
            ui.node(&SUMMARY_BOX, 2, |ui| ui.prose(&PLAIN, 0, summary, st.time));
            if let Some(c) = diff.filter(|c| c.added + c.removed > 0) {
                stats(ui, st, &seat, c);
            }
            status(ui, e, muted_i);
            if opens && icon_shown(Icon::ChevronRight) {
                let k = st.folds.get(i).copied().flatten().map_or(0.0, |f| f.k);
                ui.node(&TURN_BOX, 6, |ui| ui.icon_at(&TURN, Icon::ChevronRight as u32, if lit { lit_i } else { muted_i }, 0.25 * k));
            }
        });
        if let (Some(f), Some(card)) = (st.folds.get(i).copied().flatten(), seat.fold.as_ref()) {
            results(ui, st, card, f, &lines);
        }
    });
}

/// +加 −删：加的绿、删的红，与做了什么一起滑入
fn stats(ui: &mut Ui<World>, st: &Strip, seat: &Seat, c: &CallLog) {
    let (add, del) = (format!("+{}", c.added), format!("−{}", c.removed));
    let (green, red) = (added_ink(st.theme), st.theme.danger);
    let mut text = String::new();
    let mut runs = Vec::new();
    let mono = st.fonts.mono.clone();
    let run = |len: usize, color: Hsl| RunStyle::new(len, mono.clone(), color);
    if c.added > 0 {
        text.push_str(&add);
        runs.push(run(add.len(), green));
    }
    if c.removed > 0 {
        if !text.is_empty() {
            text.push(' ');
            runs.push(run(1, green));
        }
        text.push_str(&del);
        runs.push(run(del.len(), red));
    }
    let sig = u64::from(c.added) << 32 | u64::from(c.removed);
    let t = rising(st, seat, seat.stats.clone(), text, st.fonts.mono.clone(), green).rich(runs.into(), sig);
    ui.node(&STATS_BOX, 3, |ui| ui.prose(&PLAIN, 0, t, st.time));
}

/// 状态圆点与用时：执行中圆点泛着光晕、用时扫着流光一秒一秒往上数；有了结果圆点渐变成结果的颜色
fn status(ui: &mut Ui<World>, e: Entry, ink: Ink) {
    let (dot, label) = match e {
        Entry::Live(c) => (1, Some(ticking(c.since))),
        Entry::Done(c) => {
            let dot = match c.outcome {
                CallOutcome::Done => 2,
                CallOutcome::Failed => 3,
                CallOutcome::Denied => 0,
            };
            (dot, (c.ms > 0).then(|| took_label(c.ms)))
        }
    };
    let running = dot == 1;
    ui.node(&DOT_BOX, 4, |ui| {
        ui.node(&DOT[dot], 0, |ui| {
            ui.node(&DOT_RING[usize::from(running)], 0, |ui| {
                if running {
                    ui.pulse();
                }
            });
        });
    });
    if let Some(label) = label {
        ui.node(&TIME_BOX, 5, |ui| ui.swap_ink(&FIXED, &TIME_TEXT, &label, ink, running));
    }
}

/// 点开后的结果：完整的命令，结果的开头与结尾。一行行自上而下升起；收起时整块往上收、淡出、变糊
fn results(ui: &mut Ui<World>, st: &Strip, card: &SourcesCard, f: SourcesFrame, lines: &[(bool, &str)]) {
    let fg = st.fg;
    let (cmd_i, out_i) = (ui.ink(fg), ui.ink(mix(fg, st.theme.muted, 0.45)));
    let fill = ui.ink(alpha_linear(fg, fg.a * DETAIL_FILL));
    let panel = ui.styled(DETAIL_BOX.fill(fill));
    card.pane(ui, f, st.w, st.scale, 1, |ui| {
        ui.node(panel, 0, |ui| {
            for (k, (cmd, line)) in lines.iter().enumerate() {
                ui.node(&DETAIL_ROW, k as u64, |ui| {
                    card.enter(ui, f, k, st.now);
                    let text = if *cmd { format!("$ {line}") } else { (*line).to_owned() };
                    ui.text_ink(&PLAIN, &DETAIL_TEXT, if text.is_empty() { " " } else { &text }, if *cmd { cmd_i } else { out_i });
                });
            }
        });
    });
}

/// 最底下：这条回复用了多久。写着时扫着流光、一秒一秒往上数，写完停在最后的用时
fn took_row(ui: &mut Ui<World>, st: &Strip, m: &Message, label: &str, live: bool) {
    let seat = CallStrip::seat_of(&m.strip.foot, m.strip.loaded.get().is_none());
    let en = entering(ui, st, &seat.at);
    let ink = ui.ink(mix(st.fg, st.theme.muted, 0.6));
    ui.node(&FOOT, u64::MAX, |ui| {
        pose(ui, st, en);
        ui.text_ink(&FIXED, &FOOT_TEXT, if live { tr("正在回复") } else { tr("回复用时") }, ink);
        ui.node(&TIME_BOX, 1, |ui| ui.swap_ink(&FIXED, &FOOT_TEXT, label, ink, live));
    });
}

static PLAIN: Skin = block();
static COVER: Skin = cover();
static FIXED: Skin = block().fixed();
static STRIP: Skin = col().margin_t(6.0).gap(2.0);
static ROW: Skin = col().hazy();
static HEAD: [Skin; 2] = {
    const H: Skin = row().center().gap(7.0).h(ROW_H).pad_xy(6.0, 0.0).round(8.0).max_full();
    [H, H.pointer()]
};
static ICON_BOX: Skin = block().fixed();
static ICON: Skin = block().size(13.0, 13.0).fixed();
static NAME: Type = ty(12.5, Ink::NONE).line(SUMMARY.1).medium().single();
static SUMMARY_BOX: Skin = block().grow().min_w(0.0).hidden();
static STATS_BOX: Skin = block().fixed();
static DOT_BOX: Skin = block().fixed().size(8.0, 8.0);
static TIME_BOX: Skin = block().fixed().ease(silky_flat::fx::TRANSITION);
static TIME_TEXT: Type = ty(12.0, Ink::NONE).line(SUMMARY.1).single();
static TURN_BOX: Skin = block().fixed();
static TURN: Skin = block().size(11.0, 11.0).fixed();
const DETAIL_BOX: Skin = col().pad_xy(10.0, 8.0).round(8.0).gap(1.0);
static DETAIL_ROW: Skin = block().hazy();
static DETAIL_TEXT: Type = ty(DETAIL.0, Ink::NONE).line(DETAIL.1).family(1);
static FOOT: Skin = row().center().gap(5.0).h(22.0).pad_xy(6.0, 0.0).hazy();
static FOOT_TEXT: Type = ty(11.5, Ink::NONE).line(16.0).single();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn took_reads_naturally() {
        assert_eq!(took_label(420), trf("{} 秒", &[&"0.4"]));
        assert_eq!(took_label(12_300), trf("{} 秒", &[&12]));
        assert_eq!(took_label(65_000), trf("{} 分 {} 秒", &[&1, &5]));
    }

    #[test]
    fn command_then_output() {
        let c = CallLog { tool: "bash".into(), what: "cargo build".into(), out: "Compiling\nFinished".into(), ..CallLog::default() };
        assert_eq!(detail(&c), [(true, "cargo build"), (false, "Compiling"), (false, "Finished")]);
        let edit = CallLog { tool: "edit".into(), diff: "@ 1 1\n+x\n".into(), ..CallLog::default() };
        assert!(detail(&edit).is_empty(), "改文件的看对照");
    }
}
