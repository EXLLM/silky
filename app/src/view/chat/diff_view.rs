//! 本地 agent 改过的文件：回复底下那一行点一下，右边逐行对照着看。加上的行绿底、删掉的行红底，
//! 一对改过的行里真正改了的那一截再亮一块；左边的对话照常能看、能打字。再点那一行（或右上角的叉）收起。
//!
//! - 位置：窗口够宽时占住右边一栏，对话那一栏立刻按让出后的宽度排好，面板随后滑进来（滑的途中不重新分行）；
//!   窄的窗口里盖在对话上
//! - 字：与对话共用页面自定义里的参数：等宽字体、字号与回复里的代码块相同；逐字入场按“文本过快动画”那一套（theme::fast_rise），
//!   各行接力，一行接一行很快地扫下去。滚出视口的行复位，滚回来时再出来一遍，与消息一样（引擎替 RiseText 做这件事）
//! - 亮块（加上、删掉的行）：一行的字开始入场时，整行的底色自左向右铺开，先亮一下再退到平时的浓度，左边一道竖条跟着亮起；
//!   改了的那一截的亮块跟着字往右铺、由糊变清（RiseText 的底色块）；这一行的字都出发以后，一道柔光从左往右扫过整行
//!
//! 太长的行按面板的宽度折到下一行（行号只写在第一段），每行的高度一样，只建看得见的行

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use silky_flat::ease::secs;
use silky_flat::rise::{RiseCache, RiseText};
use silky_flat::*;
use silky_flat::{block, col, cover, row, ty, Flat, Ink, Skin, Step, Type, Ui, ROUND};

use super::md_render::{Fonts, CODE};
use crate::ai::diff::{self, Kind};
use crate::data::store::CallLog;
use crate::i18n::{tr, trf};
use crate::theme::{added_ink, current_theme, fast_rise, look, Theme};
use crate::util::{alpha_linear, mix};
use crate::view::widgets::{self, ink::*};
use crate::view::widgets::drawer::DRAWER_EASE;
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::widgets::panel_scroll::PanelScroll;
use crate::view::widgets::tween::{self, Tween};
use crate::view::{ChatRoot, World};

/// 滑进来、滑出去的时长
const SLIDE_SEC: f32 = 0.5;
/// 分栏时对话那一栏至少留这么宽；留不下就盖在对话上
const MIN_CHAT: f32 = 420.0;
/// 面板占窗口宽度的几成，与上下限
const PANEL_FRAC: f32 = 0.46;
const PANEL_MIN: f32 = 340.0;
const PANEL_MAX: f32 = 760.0;
/// 面板离窗口边缘、离对话那一栏的间隙
pub(in crate::view) const INSET: f32 = 10.0;
const RADIUS: f32 = 16.0;
/// 正文左右、上下的留白
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 10.0;
/// 行号与正文之间、标记前后各空一格
const GUTTER_GAP: usize = 1;
/// 制表符换成几个空格
const TAB: usize = 4;
/// 量不出字宽时按这么宽排（字号的几成）
const ADVANCE_GUESS: f32 = 0.6;

/// 亮块：整行底色的浓度，改了的那一截的浓度
const TINT: f32 = 0.11;
const SPAN: f32 = 0.30;
/// 刚铺开时亮出几倍，退回平时的浓度用多久
const FLASH: f32 = 1.6;
const FLASH_SEC: f32 = 0.7;
/// 整行底色自左向右铺开用多久
const WIPE_SEC: f32 = 0.32;
/// 字都出发以后隔多久扫过一道柔光、扫多久、光带多宽
const GLINT_DELAY: f32 = 0.18;
const GLINT_SEC: f32 = 0.55;
const GLINT_W: f32 = 120.0;
/// 柔光的浓度
const GLINT: f32 = 0.22;

/// 打开着的一份对照
struct Doc {
    chat: u64,
    msg: u64,
    call: usize,
    tool: Str,
    path: Str,
    added: u32,
    removed: u32,
    lines: Vec<Line>,
    /// 行号最多几位
    digits: usize,
}

/// 对照里的一行（制表符已换成空格；span 是改了的那一截）
struct Line {
    kind: Kind,
    old: u32,
    new: u32,
    text: String,
    span: Option<Range<usize>>,
}

/// 按面板宽度折好的一行：显示的全部文字（行号、标记、正文）
struct Shown {
    kind: Kind,
    text: Str,
    /// 行号与标记占的字节
    gutter: usize,
    /// 改了的那一截（在 text 里的字节范围）
    span: Option<Range<usize>>,
}

/// 右边的对照面板
pub(crate) struct DiffPanel {
    pub(crate) flat: Flat<World>,
    doc: Option<Doc>,
    open: bool,
    slide: Tween,
    scroll: PanelScroll,
    fonts: Fonts,
    /// 动画时间（silky_flat::ease::secs）：逐帧推进，各行的字按它走
    time: Rc<Cell<f64>>,
    /// 各行的字、标题的字
    caches: RefCell<Vec<RiseCache>>,
    head: [RiseCache; 2],
    /// 按几列折的、折好的各行
    shown: RefCell<Option<(usize, Rc<[Shown]>)>>,
    /// 画出来的东西还在动，到这个时刻为止（各行的亮块写进来）
    busy: Rc<Cell<f64>>,
}

/// 根视图摆面板用的：多宽、是不是让出对话那一栏的宽度、滑动
pub(in crate::view) struct DiffSeat {
    pub(in crate::view) w: f32,
    pub(in crate::view) split: bool,
    pub(in crate::view) slide: Motion,
}

impl DiffPanel {
    pub(in crate::view) fn new(fonts: Fonts, ts: &std::sync::Arc<Typesetter>) -> Self {
        let flat = widgets::page(fonts.ui.family.clone(), view, ts);
        flat.engine().borrow_mut().set_fonts(&[fonts.ui.family.clone(), fonts.mono.family.clone(), fonts.bold.family.clone()]);
        flat.stepping(step);
        Self {
            flat,
            doc: None,
            open: false,
            slide: Tween::rest(0.0, DRAWER_EASE),
            scroll: PanelScroll::new(),
            fonts,
            time: Rc::new(Cell::new(0.0)),
            caches: RefCell::default(),
            head: Default::default(),
            shown: RefCell::default(),
            busy: Rc::new(Cell::new(0.0)),
        }
    }

    /// 打开着（不算正在收起的）
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// 正对照着这个对话里哪条回复的第几次调用
    pub(crate) fn viewing(&self, chat: u64) -> Option<(u64, usize)> {
        self.doc.as_ref().filter(|d| self.open && d.chat == chat).map(|d| (d.msg, d.call))
    }

    /// 换成这一次调用的对照，滑进来（已经开着就原地换，字从头扫一遍）
    fn show(&mut self, chat: u64, msg: u64, call: usize, c: &CallLog) {
        let parsed = diff::lines(&c.diff);
        let spans = diff::changed_spans(&parsed);
        let lines: Vec<Line> = parsed
            .iter()
            .zip(spans)
            .map(|(l, span)| {
                let (text, span) = expand_tabs(l.text, span);
                Line { kind: l.kind, old: l.old, new: l.new, text, span }
            })
            .collect();
        let digits = lines.iter().map(|l| l.old.max(l.new)).max().unwrap_or(1).max(1).to_string().len();
        self.doc = Some(Doc { chat, msg, call, tool: c.tool.clone().into(), path: c.what.clone().into(), added: c.added, removed: c.removed, lines, digits });
        self.shown.replace(None);
        self.caches.borrow_mut().clear();
        self.head.iter().for_each(RiseCache::rewind);
        self.scroll = PanelScroll::new();
        let now = secs(silky_flat::now());
        self.time.set(now);
        if !self.open {
            self.open = true;
            self.slide.retarget(1.0, now, SLIDE_SEC, 0.0);
        }
    }

    pub(crate) fn close(&mut self) {
        if self.open {
            self.open = false;
            self.slide.retarget(0.0, secs(silky_flat::now()), SLIDE_SEC, 0.0);
        }
    }

    /// 这一帧怎么摆：avail 为主界面的宽度（让开系统栏以后）。收好了的没有
    pub(in crate::view) fn seat(&self, wall: Instant, avail: f32) -> Option<DiffSeat> {
        let now = secs(wall);
        if !self.open && self.slide.done(now) {
            return None;
        }
        let w = (avail * PANEL_FRAC).clamp(PANEL_MIN, PANEL_MAX);
        let split = avail - w - 3.0 * INSET >= MIN_CHAT;
        let w = if split { w } else { (avail - 2.0 * INSET).max(1.0) };
        let travel = w + INSET + 24.0;
        let s = self.slide;
        let slide = tween::motion(now, s.end().max(now), move |t| {
            let k = s.value(t);
            Pose::new(travel * (1.0 - k), 0.0, (k * 1.6).clamp(0.0, 1.0))
        });
        Some(DiffSeat { w, split, slide })
    }

    /// 按 cols 列折好的各行：宽度变了才重新折，折过的字从头入场
    fn rows(&self, doc: &Doc, cols: usize) -> Rc<[Shown]> {
        if let Some((_, rows)) = self.shown.borrow().as_ref().filter(|(c, _)| *c == cols) {
            return rows.clone();
        }
        let rows: Rc<[Shown]> = wrap(doc, cols).into();
        self.shown.replace(Some((cols, rows.clone())));
        self.caches.borrow_mut().clear();
        rows
    }

    fn cache(&self, i: usize) -> RiseCache {
        let mut c = self.caches.borrow_mut();
        if c.len() <= i {
            c.resize_with(i + 1, RiseCache::default);
        }
        c[i].clone()
    }
}

impl ChatRoot {
    /// 回复底下改文件的那一行被点了：右边打开它的对照；正对照着的就收起
    pub(in crate::view) fn open_diff(&mut self, chat: u64, msg: u64, call: usize, _: &mut Fx<World>) {
        if self.diff.viewing(chat) == Some((msg, call)) {
            return self.diff.close();
        }
        let Some(c) = self.chat_by_id(chat).and_then(|c| c.messages.iter().find(|m| m.id == msg)).and_then(|m| m.calls.get(call)).filter(|c| !c.diff.is_empty()).cloned() else { return;
        };
        self.diff.show(chat, msg, call, &c);
    }
}

/// 制表符换成空格，改了的那一截跟着挪
fn expand_tabs(text: &str, span: Option<Range<usize>>) -> (String, Option<Range<usize>>) {
    if !text.contains('\t') {
        return (text.to_owned(), span);
    }
    let (mut out, mut map) = (String::with_capacity(text.len() + 8), Vec::with_capacity(text.len() + 1));
    let mut col = 0;
    for (i, c) in text.char_indices() {
        while map.len() <= i {
            map.push(out.len());
        }
        if c == '\t' {
            let n = TAB - col % TAB;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else {
            out.push(c);
            col += 1;
        }
    }
    while map.len() <= text.len() {
        map.push(out.len());
    }
    (out, span.map(|s| map[s.start]..map[s.end]))
}

/// 等宽字体里占几格：中日韩的字、全角符号占两格
fn cells(c: char) -> usize {
    let u = c as u32;
    let wide = matches!(u, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

/// 按 cols 列折好：行号与标记在前（续行空着），正文太长的折到下一行
fn wrap(doc: &Doc, cols: usize) -> Vec<Shown> {
    let d = doc.digits;
    let num = |n: u32| {
        if n == 0 { " ".repeat(d) } else { format!("{n:>d$}")
        }
    };
    let gutter_cols = 2 * d + 3 + GUTTER_GAP;
    let room = cols.saturating_sub(gutter_cols).max(8);
    let mut out = Vec::new();
    for l in &doc.lines {
        match l.kind {
            Kind::Gap => out.push(Shown { kind: Kind::Gap, text: format!("{}⋯", " ".repeat(d + 1)).into(), gutter: 0, span: None }),
            Kind::More => {
                let n = l.text.parse::<u64>().unwrap_or(0);
                out.push(Shown { kind: Kind::More, text: trf("…后面还有 {} 行没有记下", &[&n]).into(), gutter: 0, span: None });
            }
            kind => {
                let sign = match kind {
                    Kind::Add => '+',
                    Kind::Del => '-',
                    _ => ' ',
                };
                let head = format!("{} {} {sign}{}", num(l.old), num(l.new), " ".repeat(GUTTER_GAP));
                let blank = " ".repeat(gutter_cols);
                // 按列数切段：(起, 止) 字节
                let mut cuts = vec![0usize];
                let mut used = 0;
                for (i, c) in l.text.char_indices() {
                    let w = cells(c);
                    if used + w > room && i > *cuts.last().unwrap_or(&0) {
                        cuts.push(i);
                        used = 0;
                    }
                    used += w;
                }
                cuts.push(l.text.len());
                for (k, seg) in cuts.windows(2).enumerate() {
                    let (a, b) = (seg[0], seg[1]);
                    let lead = if k == 0 { &head } else { &blank };
                    let span = l.span.as_ref().and_then(|s| {
                        let (x, y) = (s.start.max(a), s.end.min(b));
                        (x < y).then(|| lead.len() + x - a..lead.len() + y - a)
                    });
                    out.push(Shown { kind, text: format!("{lead}{}", &l.text[a..b]).into(), gutter: lead.len(), span });
                    if a == b {
                        break;
                    }
                }
            }
        }
    }
    out
}

/// 每一帧：时钟走一步；收好了丢掉内容
fn step(w: &mut World, _: bool, _: &mut Fx<World>) -> Step {
    let p = &mut w.diff;
    let now = secs(silky_flat::now());
    p.time.set(now);
    let sliding = !p.slide.done(now);
    if !p.open && !sliding && p.doc.is_some() {
        p.doc = None;
        p.shown.replace(None);
        p.caches.borrow_mut().clear();
        return Step { rewrite: true, more: false };
    }
    Step { rewrite: false, more: sliding || now < p.busy.get() }
}

fn view(w: &World, ui: &mut Ui<World>) {
    let p = &w.diff;
    let Some(doc) = p.doc.as_ref() else { return };
    let t = current_theme();
    let lines = f32::from(u8::from(look().lines));
    // 底色跟着页面自定义里面板的透明度，但不透得太多：窄的窗口里面板盖在对话上，底下的字不能透上来
    let (edge, bg) = (t.line, alpha_linear(t.panel, (t.panel.a * look().panel_alpha).max(0.94)));
    ui.node(&FRAME, 0, |ui| {
        // 面板里的点击不落到底下的对话上
        ui.block();
        ui.draw(&COVER, 0, move |d, w| w.draw_slab(Slab::new(d.bounds).fill(bg).radii(Px(RADIUS)).rim(Px(lines.max(1.0))).rim_color(edge)));
        head(ui, p, doc, &t);
        // 量等宽字一个字多宽、正文那一栏多宽：按它折行
        let probe = ui.peek_id(9);
        let advance = ui.size_of(probe)[0] / 10.0;
        ui.node(&PROBE, 9, |ui| ui.text(&PLAIN, &PROBE_TEXT, "0000000000"));
        let body = ui.peek_id(2);
        let body_w = ui.size_of(body)[0];
        let advance = if advance > 0.5 { advance } else { CODE.0 * ADVANCE_GUESS };
        let cols = if body_w > 0.0 { ((body_w - 2.0 * PAD_X) / advance).floor().max(16.0) as usize } else { 80 };
        let rows = p.rows(doc, cols);
        ui.scroller(&BODY, 2, p.scroll.driver(), |ui| {
            let n = rows.len();
            let content = ui.styled(CONTENT.h(n as f32 * CODE.1 + 2.0 * PAD_Y));
            ui.node(content, 0, |ui| {
                let seen = ui.in_view(n, CODE.1);
                let at = ui.styled(ROWS.abs(0.0, PAD_Y + CODE.1 * seen.start as f32).w_full());
                // 各行接力入场：后一行的字排在前一行最后一个字之后（同一帧写到的这几行共用）
                let chain = Rc::new(Cell::new(f64::NEG_INFINITY));
                ui.node(at, 1, |ui| {
                    for i in seen {
                        line(ui, p, &rows[i], i, &chain, &t);
                    }
                });
            });
        });
    });
}

/// 标题：工具、文件、+加 −删（与回复底下那一行一样滑入），关闭
fn head(ui: &mut Ui<World>, p: &DiffPanel, doc: &Doc, t: &Theme) {
    let now = p.time.get();
    let (green, red) = (added_ink(t), t.danger);
    ui.node(&HEAD, 1, |ui| {
        if icon_shown(Icon::Edit) {
            ui.node(&FIXED, 0, |ui| ui.icon(&HEAD_ICON, Icon::Edit as u32, MUTED));
        }
        ui.node(&TITLES, 1, |ui| {
            ui.text(&PLAIN, &TOOL, &doc.tool);
            let path = RiseText::new(doc.path.clone(), p.fonts.mono.clone(), Px(13.0), Px(18.0), t.text).with_config(fast_rise()).at_time(now).with_cache(p.head[0].clone()).nowrap();
            ui.node(&PATH_BOX, 1, |ui| ui.prose(&PLAIN, 0, path, &p.time));
        });
        let (add, del) = (format!("+{}", doc.added), format!("−{}", doc.removed));
        let mono = p.fonts.mono.clone();
        let run = |len: usize, color: Hsl| RunStyle::new(len, mono.clone(), color);
        let text = format!("{add} {del}");
        let runs: Rc<[RunStyle]> = Rc::from([run(add.len(), green), run(1, green), run(del.len(), red)]);
        let stats = RiseText::new(text, p.fonts.mono.clone(), Px(13.0), Px(18.0), green)
            .with_config(fast_rise())
            .at_time(now)
            .with_cache(p.head[1].clone())
            .nowrap()
            .rich(runs, u64::from(doc.added) << 32 | u64::from(doc.removed));
        ui.node(&FIXED, 2, |ui| ui.prose(&PLAIN, 0, stats, &p.time));
        ui.node(&CLOSE, 3, |ui| {
            ui.on_press(|w, _| w.diff.close());
            if icon_shown(Icon::Close) {
                ui.icon(&CLOSE_ICON, Icon::Close as u32, MUTED);
            } else {
                ui.text(&PLAIN, &CLOSE_TEXT, tr("关闭"));
            }
        });
    });
}

/// 一行：底下的亮块（自己画），上面逐字入场的字
fn line(ui: &mut Ui<World>, p: &DiffPanel, r: &Shown, i: usize, chain: &Rc<Cell<f64>>, t: &Theme) {
    let cache = p.cache(i);
    let fonts = &p.fonts;
    let (green, red) = (added_ink(t), t.danger);
    let tint = match r.kind {
        Kind::Add => Some(green),
        Kind::Del => Some(red),
        _ => None,
    };
    let (fg, faint) = (t.text, mix(t.text, t.muted, 0.7));
    let mono = fonts.mono.clone();
    let run = |len: usize, color: Hsl, bg: Option<Hsl>| RunStyle { deco: Deco { back: bg, rule: None }, ..RunStyle::new(len, mono.clone(), color) };
    let mut runs = Vec::with_capacity(4);
    match r.kind {
        Kind::Gap | Kind::More => runs.push(run(r.text.len(), faint, None)),
        _ => {
            // 行号淡、标记跟着行的颜色，改了的那一截垫一块亮的
            let sign_ink = tint.unwrap_or(faint);
            let num = r.gutter.saturating_sub(1 + GUTTER_GAP);
            runs.push(run(num, faint, None));
            runs.push(run(r.gutter - num, sign_ink, None));
            let body = r.gutter..r.text.len();
            match (&r.span, tint) {
                (Some(s), Some(c)) => {
                    runs.push(run(s.start - body.start, fg, None));
                    runs.push(run(s.len(), fg, Some(alpha_linear(c, SPAN))));
                    runs.push(run(body.end - s.end, fg, None));
                }
                _ => runs.push(run(body.len(), fg, None)),
            }
            runs.retain(|r| r.len > 0);
        }
    }
    let sig = r.span.as_ref().map_or(0, |s| (s.start as u64) << 32 | s.end as u64) ^ (r.kind as u64) << 60;
    let text = RiseText::new(r.text.clone(), fonts.mono.clone(), Px(CODE.0), Px(CODE.1), fg)
        .with_config(fast_rise())
        .at_time(p.time.get())
        .with_cache(cache.clone())
        .nowrap()
        .chain(chain.clone())
        .rich(runs.into(), sig);
    ui.node(&LINE, i as u64, |ui| {
        let (time, busy) = (p.time.clone(), p.busy.clone());
        let duration = f64::from(fast_rise().duration);
        ui.draw(&COVER, 0, move |d, w| {
            let Some((t0, t1)) = cache.span() else { return };
            let now = time.get();
            let end = match tint {
                Some(c) => paint_tint(w, d.bounds, c, now, t0, t1),
                None => t1 + duration,
            };
            busy.set(busy.get().max(end));
            if now < end {
                w.request_frame();
            }
        });
        ui.prose(&TEXT, 1, text, &p.time);
    });
}

/// 加上、删掉的行的亮块：整行底色自左向右铺开、先亮一下再退回平时的浓度，左边的竖条跟着亮起；
/// 字都出发以后一道柔光从左往右扫过。返回动画走完的时刻
fn paint_tint(w: &mut Pane, b: Rect<Px>, c: Hsl, now: f64, t0: f64, t1: f64) -> f64 {
    let ease = |x: f32| 1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3);
    let k = (now - t0) as f32;
    let glint_at = t1 + f64::from(GLINT_DELAY);
    let end = (t0 + f64::from(FLASH_SEC.max(WIPE_SEC))).max(glint_at + f64::from(GLINT_SEC));
    if k <= 0.0 {
        return end;
    }
    let (x0, width, h) = (f32::from(b.left()), f32::from(b.width), b.height);
    let wipe = ease(k / WIPE_SEC);
    let flash = 1.0 + FLASH * (1.0 - ease(k / FLASH_SEC));
    let tinted = Rect::new(b.at(), Size::new(Px(width * wipe), h));
    w.draw_slab(Slab::new(tinted).fill(alpha_linear(c, (TINT * flash).min(1.0))));
    w.draw_slab(Slab::new(Rect::new(b.at(), Size::new(Px(2.0), h))).fill(alpha_linear(c, 0.85 * ease(k / (WIPE_SEC * 0.6)))));
    // 柔光：一条两头渐隐的亮带，裁在这一行里
    let g = (now - glint_at) as f32 / GLINT_SEC;
    if (0.0..1.0).contains(&g) {
        let light = mix(c, hsl(0.0, 0.0, 1.0, 1.0), 0.55);
        let peak = alpha_linear(light, GLINT * (1.0 - (2.0 * g - 1.0).powi(4)));
        let clear = alpha_linear(light, 0.0);
        let mid = x0 - GLINT_W * 0.5 + (width + GLINT_W) * ease(g);
        for (from, to, a, z) in [(mid - GLINT_W * 0.5, mid, clear, peak), (mid, mid + GLINT_W * 0.5, peak, clear)] {
            let (l, r) = (from.max(x0), to.min(x0 + width));
            if r > l {
                let q = Rect::new(Point::new(Px(l), b.y), Size::new(Px(r - l), h));
                // 裁掉的半边按比例截掉渐变的那一截
                let span = to - from;
                let (u, v) = ((l - from) / span, (r - from) / span);
                let at = |s: f32| mix(a, z, s);
                w.draw_slab(Slab::new(q).fill(Fill::linear(90.0, [(at(u), 0.0), (at(v), 1.0)])));
            }
        }
    }
    end
}

static PLAIN: Skin = block();
static COVER: Skin = cover();
static FIXED: Skin = block().fixed();
static FRAME: Skin = col().full().round(RADIUS).hidden();
static HEAD: Skin = row().center().gap(10.0).pad_xy(16.0, 0.0).h(56.0).fixed();
static HEAD_ICON: Skin = block().size(16.0, 16.0).fixed();
static TITLES: Skin = col().grow().min_w(0.0).gap(1.0);
static TOOL: Type = ty(11.5, MUTED).line(15.0).medium().single();
static PATH_BOX: Skin = block().w_full().min_w(0.0).hidden();
static CLOSE: Skin = row().size(28.0, 28.0).fixed().round(ROUND).center().middle().pointer();
static CLOSE_ICON: Skin = block().size(12.0, 12.0).fixed();
static CLOSE_TEXT: Type = ty(12.0, MUTED).line(16.0).single();
static PROBE: Skin = block().abs(0.0, 0.0).fixed().opacity(0.0);
static PROBE_TEXT: Type = ty(CODE.0, Ink::NONE).line(CODE.1).family(1).single();
static BODY: Skin = block().grow().min_h(0.0).w_full().scrolls().fades(18.0);
const CONTENT: Skin = block().w_full().fixed();
const ROWS: Skin = col();
static LINE: Skin = block().h(CODE.1).w_full().fixed().pad_xy(PAD_X, 0.0).hidden();
static TEXT: Skin = block();

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Doc {
        let parsed = diff::lines(text);
        let spans = diff::changed_spans(&parsed);
        let lines: Vec<Line> = parsed.iter().zip(spans).map(|(l, span)| {
            let (text, span) = expand_tabs(l.text, span);
            Line { kind: l.kind, old: l.old, new: l.new, text, span }
        }).collect();
        Doc { chat: 0, msg: 0, call: 0, tool: "edit".into(), path: "a.rs".into(), added: 0, removed: 0, lines, digits: 2 }
    }

    #[test]
    fn tabs_move_the_span() {
        let (t, s) = expand_tabs("\tx = 1;", Some(5..6));
        assert_eq!(t, "    x = 1;");
        assert_eq!(&t[s.unwrap()], "1");
    }

    #[test]
    fn long_lines_wrap_and_keep_the_span() {
        let d = doc("@ 9 9\n-let value = 1;\n+let value = 2; // a long comment that will not fit\n");
        let rows = wrap(&d, 2 * 2 + 3 + GUTTER_GAP + 20);
        assert_eq!(rows[0].kind, Kind::Gap, "第一段不从文件开头起");
        assert!(rows[1].text.starts_with(" 9    - "), "{:?}", rows[1].text);
        assert_eq!(&rows[1].text[rows[1].span.clone().unwrap()], "1;");
        assert!(rows[2].text.starts_with("    9 + "), "{:?}", rows[2].text);
        assert!(rows[2].text[rows[2].span.clone().unwrap()].starts_with('2'));
        assert!(rows.len() >= 4 && rows[3].kind == Kind::Add, "加上的那一行折成了几段");
        assert!(rows[3].text.starts_with("        ") && rows[3].gutter == 8, "续行不写行号和标记：{:?}", rows[3].text);
        assert_eq!(rows[3].span, Some(8..rows[3].text.len()), "改了的那一截接着垫到续行");
    }

    #[test]
    fn wide_chars_take_two_cells() {
        assert_eq!(cells('中'), 2);
        assert_eq!(cells('a'), 1);
    }
}
