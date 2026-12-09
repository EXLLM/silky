//! 联网搜索找到的网页：回复上方那行“已联网搜索 · N 条参考”点一下，下面展开一张列表（序号、标题、网站、摘要），
//! 点一行用系统的浏览器打开那个网页。本地工具的调用不在这里，一行一行列在回复底下（见 calls.rs），点开命令看结果也用这里的动作。
//!
//! 展开、收起与思考过程是同一套动作（见 Md::think）：
//! - 展开：一行行自上而下由虚到实地升起（与展开思考过程时字重新入场同一份配置），露出的高度跟着已开始入场的行往下长
//! - 收起：露出的高度沿曲线收回说明那一行，字由实到虚、淡出、往上收，下缘是软的；收到一半又点开就原路展开回去

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use silky_flat::*;
use silky_flat::{block, col, row, ty, Ink, Skin, Type, Ui, ROUND};

use super::md_motion::Enter;
use super::md_render::{unfold_rise, FOLD_BLUR, FOLD_FADE, FOLD_FEATHER, FOLD_LIFT};
use crate::motion::spring::{smooth_or_critical, Spring};
use crate::text::message::Message;
use crate::theme::Theme;
use crate::util::{alpha_linear, mix, snap_px};
use crate::view::widgets::tween::Tween;
use crate::view::World;
use silky_flat::rise::easing::Bezier;

/// 收起（以及收到一半又原路展开）的时长与曲线：与思考过程相同
const FOLD_SEC: f32 = 0.4;
const FOLD_EASE: Bezier = Bezier { x1: 0.4, y1: 0.0, x2: 0.2, y2: 1.0 };
/// 还露着这么多以上时原路展开回去，不从头重放
const REOPEN_K: f32 = 0.35;
/// 相邻两行开始入场的间隔（秒）：一道波自上而下扫过。行多（命令的结果）时压短，整道波最多 WAVE_MAX
const ROW_STAGGER: f32 = 0.06;
const WAVE_MAX: f32 = 0.6;
/// 露出的高度追目标的弹簧（与思考过程同一组；二阶的 ω，三阶时乘 SMOOTH_RATIO）
const OMEGA: f32 = 26.0;
/// 行与行之间、列表上下的留白
const ROW_GAP: f32 = 10.0;
const PAD_T: f32 = 2.0;
const PAD_B: f32 = 10.0;
/// 入场时字最模糊到的 σ
const ROW_BLUR: f32 = 6.0;
/// 摘要最多显示几行
const SNIPPET_LINES: u8 = 2;

/// 一条回复的网页列表（或一次调用的结果，见 calls.rs）的展开状态，不保存（打开对话时收着）
pub(crate) struct SourcesCard {
    st: RefCell<State>,
    /// 各行的下缘（相对列表内容顶边），摆好后回写
    rows: Rc<RefCell<Vec<f32>>>,
    /// 列表内容的顶边、全高，摆好后回写
    top: Rc<Cell<f32>>,
    full: Rc<Cell<f32>>,
}

struct State {
    open: Tween,
    /// 展开的时刻（动画时间）：各行按序号从这里错开入场
    opened_at: f64,
    height: Spring,
    /// 展开后行正一行行入场：露出的高度跟着行走
    wave: bool,
    /// 上一帧的动画时间
    last: f64,
}

impl Default for SourcesCard {
    fn default() -> Self {
        Self {
            st: RefCell::new(State {
                open: Tween::rest(0.0, FOLD_EASE),
                opened_at: f64::NEG_INFINITY,
                // 三阶：展开时一行行入场，每隔一个错峰就把目标挪到下一行底边，框还在走就换目标（见 silky_flat::spring::smooth_or_critical）
                height: {
                    let (damping, w) = smooth_or_critical(OMEGA);
                    Spring::rest(0.0, w, damping, 0.25)
                },
                wave: false,
                last: f64::NEG_INFINITY,
            }),
            rows: Rc::default(),
            top: Rc::default(),
            full: Rc::default(),
        }
    }
}

/// 网页列表这一帧的样子
#[derive(Clone, Copy)]
pub(crate) struct SourcesFrame {
    /// 展开程度（说明那一行箭头的角度）：1 为展开
    pub(crate) k: f32,
    /// 列表露出的高度
    body: f32,
    /// 收起的程度：0 为展开着，1 为收好了
    fold: f32,
    opened_at: f64,
    /// 相邻两行开始入场的间隔
    stagger: f32,
    /// 要排版列表：收好了不排
    rows: bool,
    pub(crate) moving: bool,
}

impl SourcesCard {
    /// 展开或收起
    pub(crate) fn toggle(&self, now: f64) {
        let mut s = self.st.borrow_mut();
        let k = s.open.value(now).clamp(0.0, 1.0);
        let opening = s.open.target() < 0.5;
        if !opening && s.wave {
            // 行还在入场时收起：从此刻露出的高度收下去（收起时露出的是 height·k）
            let body = s.height.value(now);
            s.height.snap(body / k.max(0.05));
            s.wave = false;
        }
        s.open.retarget(if opening { 1.0 } else { 0.0 }, now, FOLD_SEC, 0.0);
        if opening && k < REOPEN_K {
            s.wave = true;
            s.opened_at = now;
            s.height.snap(0.0);
        }
    }

    /// 每帧绘制时调用一次，n 为网页数：读走上一帧量出的各行位置，推进动画
    pub(crate) fn frame(&self, n: usize, now: f64) -> SourcesFrame {
        let mut s = self.st.borrow_mut();
        // 露出的高度跟着上一帧量出来的走：目标从上一帧的时刻起换
        let from = crate::motion::spring::since(s.last, now);
        s.last = now;
        let full = self.full.get();
        let k = s.open.value(now).clamp(0.0, 1.0);
        let stagger = ROW_STAGGER.min(WAVE_MAX / n.max(1) as f32);
        if s.open.target() > 0.5 {
            if s.wave {
                // 露出到已开始入场的最后一行为止；行都出发了就是全高。头一帧还没量过，先停在 0
                let rows = self.rows.borrow();
                let started = (0..n).filter(|&i| now >= s.opened_at + f64::from(i as f32 * stagger)).count();
                if let Some(&bottom) = started.checked_sub(1).and_then(|i| rows.get(i)) {
                    s.height.aim((bottom + PAD_B).min(full), from);
                }
                if started >= n && rows.len() >= n && s.open.done(now) && s.height.settled(now) {
                    s.wave = false;
                }
            } else {
                s.height.aim(full, from);
            }
        }
        let last_row = s.opened_at + f64::from(n.saturating_sub(1) as f32 * stagger) + f64::from(unfold_rise().duration);
        let moving = s.wave || !s.open.done(now) || !s.height.settled(now) || (s.open.target() > 0.5 && now < last_row);
        SourcesFrame {
            k,
            body: if s.wave { s.height.value(now) } else { s.height.value(now) * k },
            fold: if s.wave { 0.0 } else { 1.0 - k },
            opened_at: s.opened_at,
            stagger,
            rows: s.open.target() > 0.5 || !s.open.done(now),
            moving,
        }
    }
}

/// 网页列表里点开的只能是网页：搜索结果给的网址不可信，系统那一层只拦下本地文件、脚本一类，
/// 别的协议（各种应用的深链接）还是会交给系统，这里只放行 http(s)
fn is_web(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, rest)| (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")) && !rest.is_empty())
}

/// 网址里给人看的那一段：去掉协议与 www.，只留主机名
fn site_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

impl SourcesCard {
    /// 露出的那一块：外层按露出的高度裁切，收起途中里面的内容往上收、淡出、变糊。w 为内容的宽度，rows 写各行（各行用 enter 入场）
    pub(super) fn pane<A: 'static>(&self, ui: &mut Ui<A>, f: SourcesFrame, w: f32, scale: f32, key: u64, rows: impl FnOnce(&mut Ui<A>)) {
        let body_h = snap_px(f.body, scale);
        let pane = ui.styled(if f.rows { block().fixed().w(w).h(body_h).hidden() } else { block().fixed().h(body_h).hidden() });
        ui.node(pane, key, |ui| {
            if !f.rows {
                return;
            }
            let feather = (FOLD_FEATHER * (f.fold * 3.0).min(1.0)).max(if f.k < 1.0 || f.moving { 10.0 } else { 0.0 }).min(body_h * 0.6);
            if feather > 0.0 {
                ui.veil(0.0, feather);
            }
            let content = ui.styled(CONTENT.w(w));
            ui.node(content, 0, |ui| {
                ui.shift(0.0, -FOLD_LIFT * f.fold);
                if f.fold > 0.0 {
                    ui.opacity((1.0 - f.fold).powf(FOLD_FADE));
                    ui.haze(FOLD_BLUR * f.fold);
                }
                let (top, full) = (self.top.clone(), self.full.clone());
                ui.spot(move |s| {
                    top.set(f32::from(s.rest.top()));
                    full.set(f32::from(s.rest.height));
                    false
                });
                rows(ui);
            });
        });
    }

    /// 第 i 行自上而下由虚到实地升起（在这一行的节点里调用），摆好后记下它的下缘：露出的高度跟着已开始入场的行往下长
    pub(super) fn enter<A: 'static>(&self, ui: &mut Ui<A>, f: SourcesFrame, i: usize, now: f64) {
        let cfg = unfold_rise();
        let en = Enter::at((now - f.opened_at) as f32 - i as f32 * f.stagger, &cfg);
        if !en.done() {
            ui.again();
        }
        ui.shift(0.0, en.offset(&cfg, 13.0).1);
        ui.opacity(en.o);
        if !en.done() {
            ui.haze(en.sigma(ROW_BLUR));
        }
        let (rows, top) = (self.rows.clone(), self.top.clone());
        ui.spot(move |s| {
            let mut rows = rows.borrow_mut();
            if rows.len() <= i {
                rows.resize(i + 1, 0.0);
            }
            rows[i] = f32::from(s.rest.bottom()) - top.get();
            false
        });
    }
}

/// 说明那一行下面的网页列表。w 为列表的宽度，fg 为标题的颜色
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn list(ui: &mut Ui<World>, chat: u64, theme: &Theme, m: &Message, f: SourcesFrame, w: f32, fg: Hsl, time: &Rc<Cell<f64>>, scale: f32) {
    let (card, id, now) = (&m.sources_card, m.id, time.get());
    let muted = mix(fg, theme.muted, 0.6);
    let (fg, muted, accent) = (ui.ink(fg), ui.ink(muted), ui.ink(theme.accent));
    let badge = ui.ink(alpha_linear(theme.accent, 0.12));
    let badge = ui.styled(BADGE.fill(badge));
    card.pane(ui, f, w, scale, 2, |ui| {
        // 群聊裁判对各成员的判定：谁、感知到多少，下面是理由。点了不打开什么
        if m.sources.is_empty() {
            for (i, (title, detail)) in m.perceived.iter().enumerate() {
                ui.node(&ROW, i as u64, |ui| {
                    card.enter(ui, f, i, now);
                    ui.node(badge, 0, |ui| ui.text_ink(&PLAIN, &BADGE_TEXT, &(i + 1).to_string(), accent));
                    ui.node(&LINES, 1, |ui| {
                        ui.text_ink(&LINE, &TITLE, title, fg);
                        if !detail.is_empty() {
                            ui.text_ink(&SNIPPET, &REASON_TEXT, detail, muted);
                        }
                    });
                });
            }
            return;
        }
        for (i, src) in m.sources.iter().enumerate() {
            let title = if src.title.trim().is_empty() { src.url.as_str() } else { src.title.trim() };
            ui.node(&ENTRY, i as u64, |ui| {
                card.enter(ui, f, i, now);
                ui.on_press(move |w, fx| {
                    let url = w.chat_by_id(chat).and_then(|c| c.messages.iter().find(|m| m.id == id)).and_then(|m| m.sources.get(i)).map(|s| s.url.clone());
                    if let Some(url) = url.filter(|u| is_web(u)) {
                        fx.open_url(&url);
                    }
                });
                ui.node(badge, 0, |ui| ui.text_ink(&PLAIN, &BADGE_TEXT, &(i + 1).to_string(), accent));
                ui.node(&LINES, 1, |ui| {
                    ui.text_ink(&LINE, &TITLE, title, fg);
                    ui.text_ink(&LINE, &SITE, site_of(&src.url), muted);
                    if !src.snippet.trim().is_empty() {
                        ui.text_ink(&SNIPPET, &SNIPPET_TEXT, src.snippet.trim(), muted);
                    }
                });
            });
        }
    });
}

static PLAIN: Skin = block();
const CONTENT: Skin = col().abs(0.0, 0.0).pad_t(PAD_T).pad_b(PAD_B).gap(ROW_GAP - 8.0).hazy();
static ENTRY: Skin = row().gap(8.0).pad_xy(6.0, 4.0).round(8.0).pointer().hazy();
/// 裁判判定的一行：不能点
static ROW: Skin = row().gap(8.0).pad_xy(6.0, 4.0).round(8.0).hazy();
const BADGE: Skin = row().fixed().size(16.0, 16.0).margin_t(1.0).round(ROUND).center().middle();
static BADGE_TEXT: Type = ty(10.0, Ink::NONE).line(16.0);
static LINES: Skin = col().grow().min_w(0.0).gap(1.0);
static LINE: Skin = block().min_w(0.0);
static TITLE: Type = ty(13.0, Ink::NONE).line(18.0).ellipsis();
static SITE: Type = ty(11.5, Ink::NONE).line(15.0).ellipsis();
static SNIPPET: Skin = block().margin_t(2.0);
static SNIPPET_TEXT: Type = ty(12.0, Ink::NONE).line(17.0).clamp(SNIPPET_LINES);
/// 裁判的理由不截断：就是要看它怎么想的
static REASON_TEXT: Type = ty(12.0, Ink::NONE).line(17.0);

#[cfg(test)]
mod tests {
    use super::is_web;

    #[test]
    fn only_web_pages_open() {
        assert!(is_web("https://example.com/a") && is_web("HTTP://example.com"));
        for url in ["steam://run/1", "ms-settings:privacy", "file:///etc/passwd", "javascript:alert(1)", "https://", "example.com"] {
            assert!(!is_web(url), "{url}");
        }
    }
}
