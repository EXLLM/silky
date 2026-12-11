//! 视觉小说页面里的对白框：就是输入框本身，输入与输出共用一个框、同一块地方。帘幕落下后，输入框往上拉伸变大，
//! 输入区随之移到上方，与对白叠在同一处：没在打字时显示对话里最新的一句（去掉 Markdown 标记的纯文字），
//! 一开始打字，名牌换成“你”。输入区就叠在对白上、不动，第一行与对白的第一行对齐。
//! 一打字，对白整段先模糊着往上飘、飘出框外（与发送出去的字同一套，只是飘得更远，见 away_config），
//! 飘完了输入的字才与聊天输入框里一样平着滑出来（这期间打的字攒着，一起按打字特效写出）；删空了，对白再从上方落回原处。
//! 飘走、落回是同一个进度的两个方向（三阶弹簧），中途打断就从此刻的位置与速度掉头，不跳。
//! 字到框的上下缘渐渐淡掉（框本身不虚）：飘走、升起、滚动的字都不在框边上齐齐切断。
//! 输入的字、光标、对白都与聊天输入框同一个字号、行高。
//! 两段文字各用原来的那一套逐字动画：对白与消息正文同一套（流式回复逐字升起、已有的一句按加载动画扫出），
//! 输入与聊天输入框同一套打字特效。对白区框高固定，放不下时可以滚动，默认贴住末尾。
//! 名牌的名字与流式输出过快时的逐字入场同一套（见 profile.rs 的 name_config）；换人时名牌的宽度与底色跟着滑过去。
//! 回车发送时，输入的文字整段向上飘走：每个字自左向右依次变糊、上升、淡出（RiseText::leave），对白区随即换成回复。
//! 退出时倒放：对白区先收回去，输入框恢复原样，帘幕再卷回

use std::rc::Rc;

use silky_flat::ease::secs;
use silky_flat::rise::easing::Bezier;
use silky_flat::rise::{completion_cutoff, CharRiseConfig, RiseCache, RiseText};
// 对白的字与聊天输入框的字同一个
use crate::view::chat::input_view::{input_rise_config, WORDS};
use silky_flat::*;
use silky_flat::{block, Edit, Scroller, Skin, Ui};

use super::VnLine;
use crate::consts::{INPUT_LINE_HEIGHT, INPUT_PAD_X, INPUT_PAD_Y, INPUT_TEXT_SIZE};
use crate::i18n::{t, tr};
use crate::motion::spring::{Damping, Spring};
use crate::text::message::Role;
use crate::theme::{hairline_width, Theme};
use crate::util::{alpha_linear, mix, smootherstep};
use crate::view::chat::profile::name_config;
use crate::view::widgets::kit::PLAIN;
use crate::view::widgets::drawer::DRAWER_EASE;
use crate::view::widgets::panel_scroll::PanelScroll;
use crate::view::widgets::tween::Tween;
use crate::view::World;

/// 对白区：上边距（名牌骑在框的上缘）、下边距
const DIALOGUE_PAD_TOP: f32 = 22.0;
const DIALOGUE_PAD_BOTTOM: f32 = 16.0;
/// 名牌：字号、左右内边距；换人时宽度与底色滑过去的时长
const PLATE_TEXT: f32 = 13.0;
const PLATE_LINE: f32 = 16.0;
const PLATE_PAD_X: f32 = 12.0;
const PLATE_H: f32 = 26.0;
const PLATE_DUR: f32 = 0.5;
/// 对白与输入的文字左缘对齐，字号、行高都与聊天输入框一样（光标也就一样）
const DIALOGUE_PAD_X: f32 = INPUT_PAD_X;
const TEXT_SIZE: f32 = INPUT_TEXT_SIZE;
const TEXT_LINE: f32 = INPUT_LINE_HEIGHT;
/// 对白区能显示几行：随窗口高度在这个范围内取（行高 18，框高与原先 26 行高时的 3～6 行相当）
const LINES_MIN: f32 = 4.0;
const LINES_MAX: f32 = 8.0;
/// 框内滚动时上下缘的渐隐
const FADE_H: f32 = 18.0;
/// 对白区展开到这个程度才开始逐字入场：框基本撑开了，字才流进来
const TEXT_START: f32 = 0.7;
/// 发送出去的文字：飘走时裁切区比输入区向上多留的高度（px），上升与模糊的晕不被切掉
const SENT_ROOM: f32 = 40.0;
/// 名字
const NAME_ASSISTANT: &str = "Silky";
const NAME_USER: &str = t("你");

fn ink() -> Hsl {
    hex_rgb(0xf1f5f9).into()
}

/// 发送出去的文字向上飘走：倒放一段自上方落下、由糊到清、淡入的入场（rise_em 为负），
/// 倒放后就是上升、变糊、淡出。不缩放（逐帧改字号会整像素跳动）、不横移。
/// 曲线的末端不能是平的：倒放时末端就是开头，平的末端会让字原样停住小半秒才动。
/// 这条曲线末端斜率 0.5、起点斜率 1.5，倒放后一按回车就起步，越飘越快
pub(in crate::view) fn sent_rise_config() -> CharRiseConfig {
    CharRiseConfig {
        duration: 0.5,
        stagger: 0.012,
        max_total_delay: 0.2,
        shift_em: 0.0,
        rise_em: -1.6,
        scale_from: 1.0,
        opacity_stop: 1.0,
        blur_from: 7.0,
        easing: Bezier { x1: 0.3, y1: 0.45, x2: 0.6, y2: 0.8 },
        ..CharRiseConfig::default()
    }
}

/// 开始打字时对白让位：与发送出去的字同一套（变糊、上升、淡出），只是升得更远——lift（px）是看得见的最下面一行
/// 的下缘离框的上缘多远，每个字都升这么高，最下面一行也正好飘出框的上缘。
/// 倒过来就是删空后对白从上方落回原处。每个字走到哪由让位的进度给（见 Away::fold）
fn away_config(lift: f32) -> CharRiseConfig {
    CharRiseConfig { rise_em: -(lift / TEXT_SIZE).max(1.6), ..sent_rise_config() }
}

/// 让位的进度（0 原样、1 整段飘出框外）按三阶弹簧走：起步、停下都是缓的，中途换方向时速度、加速度也接得上。
/// ω 取得飘到九成（输入的字这时出来，见 AWAY_SEEN）约 0.38s：要跟手
const AWAY_OMEGA: f32 = 14.0;
/// 进度里留给自左向右依次起步的那一段：字多时占这么多，字少的按 AWAY_WAVE_CHARS 缩短
const AWAY_WAVE: f32 = 0.25;
const AWAY_WAVE_CHARS: f32 = 10.0;
/// 让到这一步对白就看不见了，输入的字出来：最后那一段字已经升到框上缘的渐隐里、淡得差不多了
const AWAY_SEEN: f32 = 0.9;
/// 删空后对白等输入框删字的退场放到这么多再落回：退场是入场倒放，ease-out 的入场倒过来大半时间都挤在最后、
/// 字早就淡得看不见了（离屏逐帧看，0.45s 的退场 0.15s 左右就看不出了）
const BACK_LAG: f32 = 0.35;

/// 输入框里删掉一个字的退场要放多久：入场看得见的那段（completion_cutoff）按 exit_speed 倍倒放。
/// 删空后对白等它放完再落回。关掉打字特效时删字照样有退场（见 theme::typing_rise）
fn input_exit_secs() -> f32 {
    let cfg = input_rise_config();
    if cfg.exit_anim { cfg.duration * completion_cutoff(&cfg, TEXT_SIZE, 1.0) / cfg.exit_speed.max(0.05) } else { 0.0 }
}

/// 为输入让开的一段对白。text、color、cache、cfg 是让开那一刻对白的那一段与它自己的逐字动画（入场没放完的照样放着），
/// p 是让开到哪。keep：还是对白此刻的那一段（没换过、也不在流式输出），删空后落回原处，落定了就由对白自己接着画，
/// 用的是同一份逐字动画，看不出换过；换了段的那一份只往上飘，飘完就丢
#[derive(Clone)]
struct Away {
    text: Str,
    color: Hsl,
    cache: RiseCache,
    cfg: CharRiseConfig,
    lift: f32,
    p: Spring,
    keep: bool,
}

impl Away {
    fn new(text: Str, color: Hsl, (cache, cfg): (RiseCache, CharRiseConfig), lift: f32, keep: bool, now: f64) -> Self {
        let mut p = Spring::rest(0.0, AWAY_OMEGA, Damping::Smooth, 0.002);
        p.aim(1.0, now);
        Self { text, color, cache, cfg, lift, p, keep }
    }

    fn at(&self, now: f64) -> f32 {
        self.p.value(now).clamp(0.0, 1.0)
    }

    /// 往上飘着（还没落回、也没换成落回）
    fn rising(&self) -> bool {
        self.p.goal() > 0.5
    }

    /// 进度 k 时每个字的样子：自左向右依次起步，字 i 走过自己那一段时按 away_config 倒着放入场（1 原样、0 飘尽）。
    /// 只看进度，所以掉头时每个字都从此刻的样子倒回去
    fn fold(&self, k: f32) -> impl Fn(usize, Rect<Px>) -> f32 + 'static {
        let n = self.text.chars().count().max(2) as f32 - 1.0;
        let wave = AWAY_WAVE * (n / AWAY_WAVE_CHARS).min(1.0);
        move |i, _| 1.0 - ((k - wave * (i as f32 / n).min(1.0)) / (1.0 - wave)).clamp(0.0, 1.0)
    }

    /// 画在 at（字的左上角）
    fn paint(&self, at: Rect<Px>, font: &Typeface, w: &mut Pane) {
        let k = self.at(secs(silky_flat::now()));
        if k >= 1.0 {
            return;
        }
        let text = rise(&self.text, font, TEXT_SIZE, TEXT_LINE, self.color, self.cfg, &self.cache);
        text.fold(away_config(self.lift), Rc::new(self.fold(k))).paint(at, w);
    }

    /// 什么时候让到 level（往上飘着的；落回的不会到）
    fn reach(&self, level: f32, now: f64) -> f64 {
        if !self.rising() {
            return f64::INFINITY;
        }
        (0..=480).map(|i| now + f64::from(i) / 240.0).find(|&t| self.p.value(t) >= level).unwrap_or_else(|| self.p.settle().max(now))
    }
}

/// 对白区此刻显示的是哪一段：换了就换一份新的逐字动画
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shown {
    /// 还没有消息：提示
    Hint,
    /// 回复还在等首字
    Waiting(u64),
    Text(u64),
}

/// 发送出去、正在飘走的输入文字。位置在发送前一帧量好，相对输入框外框的左下角
pub(in crate::view) struct Sent {
    text: Str,
    cache: RiseCache,
    /// 开始飘走的时刻（输入框的时钟）
    at: f64,
    /// 裁切区：下缘离外框下缘的距离、高度；文字在裁切区里的左上角与宽度
    clip_bottom: f32,
    clip_h: f32,
    x: f32,
    y: f32,
    w: f32,
}

impl Sent {
    fn done(&self, now: f64) -> bool {
        leave_done(self.at, now)
    }
}

/// 从 at 起按 sent_rise_config 飘走的文字已经退完
fn leave_done(at: f64, now: f64) -> bool {
    let c = sent_rise_config();
    now - at > f64::from(c.max_total_delay + c.duration) + 0.05
}

/// 名牌名字的逐字入场已经播完
fn name_rise_done(at: f64, now: f64) -> bool {
    let c = name_config();
    now - at > f64::from(c.max_total_delay + c.duration) + 0.05
}

/// 名牌：名字的逐字入场，宽度与底色的过渡
#[derive(Clone)]
struct Plate {
    name: Str,
    user: bool,
    cache: RiseCache,
    w: Tween,
    /// 0 = 回复的底色（主题色），1 = 用户的
    tint: Tween,
    target_w: f32,
    at: Option<f64>,
}

impl Plate {
    /// 还在过渡
    fn moving(&self, now: f64) -> bool {
        !self.w.done(now) || !self.tint.done(now) || self.at.is_some_and(|at| !name_rise_done(at, now))
    }
}

/// 换成另一段的对白（等待的省略号换成回复、提示换成刚发出的话……）：原来那段整段向上飘走，与发送出去的输入同一套，
/// 新的一段同时逐字升起，不是一下子换掉
struct Leaving {
    text: Str,
    color: Hsl,
    cache: RiseCache,
    at: f64,
    /// 换掉那一刻的滚动位置：飘走的字停在原处
    off: f32,
}

/// 输入区在对白框里的位置（相对外框上缘）、高度、不透明度
pub(in crate::view) struct Room {
    pub(in crate::view) top: f32,
    pub(in crate::view) h: f32,
    pub(in crate::view) alpha: f32,
}

/// 写对白框要知道的：窗口多高、抽屉打开时输入框的虚化程度（外框随之淡出，名牌画在框外，要自己跟着淡）、
/// 已换成深色样式的主题、外框多宽
pub(in crate::view) struct Scene<'a> {
    pub(in crate::view) window_h: f32,
    pub(in crate::view) veil: f32,
    pub(in crate::view) theme: Theme,
    pub(in crate::view) width: f32,
    pub(in crate::view) family: &'a Str,
}

impl Scene<'_> {
    fn font(&self) -> Typeface {
        font_of(self.family)
    }
}

fn font_of(family: &Str) -> Typeface {
    Typeface { family: family.clone(), ..Typeface::ui() }
}

/// 对白的滚动：正在打字时对白让开了，不接滚轮
struct DialogueScroll(Rc<dyn Scroller>, bool);

impl Scroller for DialogueScroll {
    fn measured(&self, view: Rect<Px>, content: f32) {
        self.0.measured(view, content);
    }
    fn step(&self, now: std::time::Instant, scale: f32) -> (f32, bool) {
        self.0.step(now, scale)
    }
    fn wheel(&self, e: &WheelInput) -> bool {
        !self.1 && self.0.wheel(e)
    }
}

pub(in crate::view) struct VnBox {
    /// 帘幕盖住输入框的程度：输入框随之换成深色半透明的样式
    pub(in crate::view) cover: f32,
    /// 对白区展开的程度（已缓动）：输入框往上拉伸
    pub(in crate::view) open: f32,
    line: Option<VnLine>,
    scroll: PanelScroll,
    rise: Option<(Shown, RiseCache, CharRiseConfig)>,
    /// 刚被换掉、正在飘走的那段对白
    leaving: Option<Leaving>,
    /// 这一帧对白区显示的文字与颜色、对白看得见的程度：换段时据此留下飘走的那一份
    last_shown: Option<(Str, Hsl)>,
    last_alpha: f32,
    sent: Option<Sent>,
    /// 平时输入区的高度：往上拉伸时从这里出发
    pub(in crate::view) rest_h: f32,
    /// 正在打字（输入框里有字或在组字）：对白让位给输入，名牌是“你”
    typing: bool,
    /// 为输入让开的对白：最多一份 keep 的，另有换了段、还在飘走的旧的
    away: Vec<Away>,
    /// 删空后对白什么时候落回（等输入框删字的退场）
    back_at: Option<f64>,
    /// 这一回打字输入的字已经露出来了；held：露出来之前盖住过（这期间打的字要重放）
    revealed: bool,
    held: bool,
    /// 每露出来一回加一：输入框把攒下的字按打字特效重放一遍（见 EditLook::replay）
    reveals: u32,
    /// 对白框多高（上一次写的）：让位时飘多远
    full: f32,
    plate: Option<Plate>,
}

impl VnBox {
    pub(in crate::view) fn new() -> Self {
        Self {
            cover: 0.0,
            open: 0.0,
            line: None,
            scroll: PanelScroll::bottom_anchored(),
            rise: None,
            leaving: None,
            last_shown: None,
            last_alpha: 0.0,
            sent: None,
            rest_h: 0.0,
            typing: false,
            away: Vec::new(),
            back_at: None,
            revealed: false,
            held: false,
            reveals: 0,
            full: 0.0,
            plate: None,
        }
    }

    /// 写之前跟上此刻：换段、换名字，走完的飘走的字放掉。改了的下一次写还是同样的，写几遍都一样
    pub(in crate::view) fn advance(&mut self, typing: bool, family: &Str, now: f64, ts: &Typesetter) {
        self.typing = typing;
        if self.sent.as_ref().is_some_and(|s| s.done(now)) {
            self.sent = None;
        }
        if self.leaving.as_ref().is_some_and(|l| leave_done(l.at, now)) {
            self.leaving = None;
        }
        if !self.shown() {
            return;
        }
        let (shown, text, color, name) = self.content();
        self.turn(shown, now);
        self.step_away(typing, &text, color, now);
        self.last_shown = Some((text, color));
        match name {
            Some((name, user)) => {
                let f = Typeface { weight: Weight::SEMIBOLD, ..font_of(family) };
                self.name(name, user, &f, now, ts);
            }
            None => self.plate = None,
        }
    }

    /// 下一件要再写一遍的事在什么时候（飘走的字走完、让位的对白停稳、输入的字该露出来、对白该落回），这之前每帧都画；没有时为 0
    pub(in crate::view) fn busy(&self, now: f64) -> f64 {
        let c = sent_rise_config();
        let until = |at: f64| at + f64::from(c.max_total_delay + c.duration) + 0.06;
        let ends = self.sent.iter().map(|s| until(s.at)).chain(self.leaving.iter().map(|l| until(l.at)));
        let away = self.away.iter().map(|a| a.p.settle()).filter(|t| t.is_finite());
        let reveal = (self.typing && !self.revealed).then(|| self.reveal_at(now));
        let t = ends.chain(away).chain(self.back_at).chain(reveal).filter(|&t| t > now).fold(f64::INFINITY, f64::min);
        if t.is_finite() { t } else { 0.0 }
    }

    /// 输入的字什么时候可以露出来：让开的对白都飘到看不见了
    fn reveal_at(&self, now: f64) -> f64 {
        self.away.iter().map(|a| a.reach(AWAY_SEEN, now)).fold(now, f64::max)
    }

    /// 让位跟上此刻：开始打字就往上飘（落回途中的从此刻掉头）；删空了，输入的字露过的等它的删字动画放完再落回，没露过的马上落回。
    /// 对白换过、还在流式输出的那份只往上飘，删空后对白照常显示（新的那段有自己的入场）
    fn step_away(&mut self, typing: bool, text: &Str, color: Hsl, now: f64) {
        // 落定在原处的由对白自己接着画，飘完了的旧的丢掉
        self.away.retain(|a| !a.p.settled(now) || (a.keep && a.rising()));
        if typing {
            self.back_at = None;
            match self.away.iter_mut().find(|a| a.keep) {
                Some(a) => a.p.aim(1.0, now),
                // 看不见的、空的不用飘：输入的字马上出来
                None if self.last_alpha > 0.05 && !text.trim().is_empty() => {
                    let done = self.line.as_ref().is_some_and(|l| l.key().2);
                    // 看得见的最下面一行的下缘离框的上缘多远（内容去掉下边距、减去滚动，最多到对白区的底）
                    let v = self.scroll.view();
                    let lift = (v.content() - DIALOGUE_PAD_BOTTOM - v.pos()).min(self.full - DIALOGUE_PAD_BOTTOM).max(DIALOGUE_PAD_TOP + TEXT_LINE);
                    if let Some((_, cache, cfg)) = &self.rise {
                        self.away.push(Away::new(text.clone(), color, (cache.clone(), *cfg), lift, done, now));
                    }
                }
                None => {}
            }
            if !self.revealed && self.reveal_at(now) <= now {
                self.revealed = true;
                // 盖住过才重放：一打字就露出来的照常入场；刚删空又打的，删字的退场不被重放打断
                if std::mem::take(&mut self.held) {
                    self.reveals = self.reveals.wrapping_add(1);
                }
            }
            self.held |= !self.revealed;
            return;
        }
        if self.back_at.is_none() && self.away.iter().any(|a| a.keep && a.rising()) {
            let lag = if self.revealed { input_exit_secs() * BACK_LAG } else { 0.0 };
            self.back_at = Some(now + f64::from(lag));
        }
        (self.revealed, self.held) = (false, false);
        if self.back_at.is_some_and(|at| now >= at) {
            self.back_at = None;
            for a in self.away.iter_mut().filter(|a| a.keep) {
                a.p.aim(0.0, now);
            }
        }
    }

    /// 输入区此刻的不透明度要乘多少：对白还没飘走时看不见（照样走着，见 HIDDEN）
    fn input_alpha(&self) -> f32 {
        if self.typing && !self.revealed { HIDDEN } else { 1.0 }
    }

    #[cfg(test)]
    pub(in crate::view) fn input_shown(&self) -> bool {
        self.input_alpha() == 1.0
    }

    /// 输入框重放攒下的字的记号（见 reveals）
    pub(in crate::view) fn reveals(&self) -> u32 {
        self.reveals
    }

    /// 对白区拉开了一点：要写
    fn shown(&self) -> bool {
        self.open > 0.002
    }

    /// 每帧由根视图给出：返回是否有变化（需要重绘）。完全收起后丢掉对白的动画状态，下次打开重新扫出来
    pub(in crate::view) fn set(&mut self, cover: f32, open: f32, line: Option<VnLine>) -> bool {
        let snap = |k: f32| if k < 1e-3 { 0.0 } else { k.min(1.0) };
        let (cover, open) = (snap(cover), snap(open));
        // 动画最后一步也要写进表，哪怕离上一帧只差一点。
        let at_end = |a: f32, b: f32| (a == 0.0) != (b == 0.0) || (a == 1.0) != (b == 1.0);
        let mut changed = (cover - self.cover).abs() > 1e-3
            || (open - self.open).abs() > 1e-3
            || at_end(cover, self.cover)
            || at_end(open, self.open);
        self.cover = cover;
        self.open = open;
        if open == 0.0 {
            self.away.clear();
            (self.back_at, self.revealed, self.held) = (None, false, false);
            if self.rise.is_some() || self.line.is_some() || self.plate.is_some() {
                self.rise = None;
                self.leaving = None;
                self.last_shown = None;
                self.line = None;
                self.plate = None;
                self.scroll.stick_bottom();
                changed = true;
            }
            return changed;
        }
        let id = |l: &VnLine| (l.key(), l.speaker.clone(), l.nameless);
        if self.line.as_ref().map(id) != line.as_ref().map(id) {
            self.line = line;
            changed = true;
        }
        changed
    }

    /// 滚动对白
    pub(in crate::view) fn wheel(&mut self, e: &WheelInput) {
        self.scroll.wheel(e);
    }

    /// 对白区看得见（输入框已拉伸开）
    pub(in crate::view) fn active(&self) -> bool {
        self.open > 0.5
    }

    /// 回车发送时调用：把输入框里的文字留一份，按发送前一帧的位置向上飘走。
    /// text_bounds 为输入的字，viewport 为输入区（可滚动的那一块），frame 为外框，都是窗口坐标
    pub(in crate::view) fn send_off(&mut self, text: &str, text_bounds: Rect<Px>, viewport: Rect<Px>, frame: Rect<Px>, now: f64) {
        if text.trim().is_empty() || frame.width <= Px(0.0) {
            return;
        }
        let top = f32::from(viewport.top()) - SENT_ROOM;
        self.sent = Some(Sent {
            text: Str::from(text.to_owned()),
            cache: RiseCache::default(),
            at: now,
            clip_bottom: f32::from(frame.bottom() - viewport.bottom()).max(0.0),
            clip_h: f32::from(viewport.height) + SENT_ROOM,
            x: f32::from(text_bounds.left() - frame.left()),
            y: f32::from(text_bounds.top()) - top,
            w: f32::from(text_bounds.width).max(1.0),
        });
        // 回复来了从末尾看起
        self.scroll.stick_bottom();
    }

    /// 对白区此刻要显示的文字、颜色与名字（None 时不显示名牌）
    fn content(&self) -> (Shown, Str, Hsl, Option<(Str, bool)>) {
        let (shown, text, color, name) = self.line_content();
        // 打字时名牌换成自己
        let name = if self.typing { Some((tr(NAME_USER).into(), true)) } else { name };
        (shown, text, color, name)
    }

    fn line_content(&self) -> (Shown, Str, Hsl, Option<(Str, bool)>) {
        let dim = alpha_linear(ink(), 0.55);
        match &self.line {
            None => (Shown::Hint, "".into(), dim, None),
            Some(l) => {
                let user = l.role == Role::User;
                let name = (!l.nameless).then(|| {
                    if user {
                    (tr(NAME_USER).into(), true)
                } else {
                    (l.speaker.clone().unwrap_or_else(|| NAME_ASSISTANT.into()), false)
                    }
                });
                let id = l.key().0;
                if l.waiting {
                    (Shown::Waiting(id), "……".into(), dim, name)
                } else if l.error {
                    (Shown::Text(id), l.text.clone(), hex_rgb(0xfca5a5).into(), name)
                } else if user {
                    (Shown::Text(id), l.text.clone(), hex_rgb(0xdbeafe).into(), name)
                } else {
                    (Shown::Text(id), l.text.clone(), ink(), name)
                }
            }
        }
    }

    /// 对白区每换一段文字就换一份逐字动画：流式中的回复与消息正文同一套入场，已经收完的一句（打开页面时的最后一条）
    /// 与提示、等待中的省略号按加载动画扫出来
    fn turn(&mut self, shown: Shown, now: f64) {
        if self.rise.as_ref().is_some_and(|(s, ..)| *s == shown) {
            return;
        }
        let streaming = matches!(shown, Shown::Text(_)) && self.line.as_ref().is_some_and(|l| !l.key().2);
        let cfg = if streaming { crate::theme::stream_rise() } else { crate::theme::load_rise() };
        // 让位时换了一段：让开的那份成了旧的，只往上飘（落回途中的从此刻掉头），删空后照常显示新的一段
        let here = !self.away.iter().any(|a| a.keep);
        for a in &mut self.away {
            a.keep = false;
            a.p.aim(1.0, now);
        }
        // 原来那段还看得见：留一份整段飘走（对白让开着、看不见的时候换的就不必了；让开的那份上面接着飘）
        if self.rise.is_some() && self.last_alpha > 0.05 && here && !self.typing {
            if let Some((text, color)) = self.last_shown.take().filter(|(t, _)| !t.trim().is_empty()) {
                self.leaving = Some(Leaving { text, color, cache: RiseCache::default(), at: now, off: self.scroll.pos() });
            }
        }
        self.rise = Some((shown, RiseCache::default(), cfg));
    }

    /// 名牌：名字变了就换一份新的逐字入场，宽度与底色从此刻滑过去
    fn name(&mut self, name: Str, user: bool, font: &Typeface, now: f64, ts: &Typesetter) {
        if let Some(p) = self.plate.as_mut().filter(|p| p.name == name && p.user == user) {
            if self.open >= TEXT_START && p.at.is_none() {
                p.at = Some(now);
                p.w.jump(0.0, p.target_w, now, PLATE_DUR, 0.0);
                p.cache = RiseCache::default();
            }
            return;
        }
        let run = RunStyle::new(name.len(), font.clone(), ink());
        let text_w = f32::from(ts.width_of(&name, Px(PLATE_TEXT), run));
        let w = text_w.ceil() + PLATE_PAD_X * 2.0 + 2.0;
        let tint = if user { 1.0 } else { 0.0 };
        let plate = match self.plate.take() {
            Some(mut p) => {
                p.w.redirect(w, now, PLATE_DUR, 0.0);
                p.tint.retarget(tint, now, PLATE_DUR, 0.0);
                Plate { name, user, cache: RiseCache::default(), w: p.w, tint: p.tint, target_w: w, at: Some(now) }
            }
            None => {
                if self.open < TEXT_START {
                    Plate {
                        name,
                        user,
                        cache: RiseCache::default(),
                        w: Tween::rest(0.0, DRAWER_EASE),
                        tint: Tween::rest(tint, DRAWER_EASE),
                        target_w: w,
                        at: None,
                    }
                } else {
                    let mut w_tween = Tween::rest(0.0, DRAWER_EASE);
                    w_tween.jump(0.0, w, now, PLATE_DUR, 0.0);
                    Plate {
                        name,
                        user,
                        cache: RiseCache::default(),
                        w: w_tween,
                        tint: Tween::rest(tint, DRAWER_EASE),
                        target_w: w,
                        at: Some(now),
                    }
                }
            }
        };
        self.plate = Some(plate);
    }

    /// 对白区：撑开外框。返回输入区放在哪、怎么显示；没拉开时不写，返回 None
    pub(in crate::view) fn section(&mut self, s: &Scene<'_>, input: &Edit, ui: &mut Ui<World>) -> Option<Room> {
        if !self.shown() {
            return None;
        }
        let k = self.open;
        let alpha = smootherstep((k - 0.25) / 0.75);
        // 框高随窗口：4～8 行。外框从平时输入区的高度拉伸到对白框的高度
        let lines = (s.window_h * 0.26 / TEXT_LINE).floor().clamp(LINES_MIN, LINES_MAX);
        let view_h = lines * TEXT_LINE;
        let full_h = DIALOGUE_PAD_TOP + view_h + DIALOGUE_PAD_BOTTOM;
        let rest_h = if self.rest_h > 1.0 { self.rest_h } else { INPUT_LINE_HEIGHT + INPUT_PAD_Y * 2.0 };
        let box_h = rest_h + (full_h - rest_h) * k;
        self.last_alpha = alpha;
        self.full = full_h;
        let (text, color) = self.last_shown.clone().unwrap_or_default();
        let (_, cache, cfg) = self.rise.clone()?;
        let (font, hold) = (s.font(), k < TEXT_START);
        // 对白区随拉伸长高：内容贴着下缘不动，外框的上缘往上走，一行行露出来
        let section = ui.styled(SECTION.h(box_h));
        ui.node(section, 0, |ui| {
            ui.leads_to(input);
            let page = ui.styled(PAGE.h(full_h));
            ui.node(page, 0, |ui| {
                // 让开的途中也照样走着：一点不画的话，回来时从头放起
                ui.opacity(alpha.max(HIDDEN));
                // 字到框的上下缘渐渐淡掉，渐隐带就是上下边距：停着的字碰不到，飘出去、升上来、滚动着的字不在框边上齐齐切断。
                // 淡的是文字本身：框是透明的玻璃、背后是舞台，盖一层底色的渐变会成一道黑边
                ui.veil(DIALOGUE_PAD_TOP, DIALOGUE_PAD_BOTTOM);
                // 滚动区占满整个框（字的边距在内容里）：飘走的字的晕不在边距那里被切成直边
                let view = ui.styled(VIEW.h(full_h));
                ui.scroller(view, 0, Rc::new(DialogueScroll(self.scroll.driver(), self.typing)), |ui| {
                    ui.node(&CONTENT, 0, |ui| {
                        ui.node(&LINES, 0, |ui| {
                            if let Some(l) = &self.leaving {
                                let (text, color, cache, at, off) = (l.text.clone(), l.color, l.cache.clone(), l.at, l.off);
                                let (font, scroll) = (font.clone(), self.scroll.view());
                                ui.draw(&COVER, 0, move |d, w| {
                                    let o = Point::new(d.bounds.left(), d.bounds.top() + Px(scroll.pos() - off));
                                    rise(&text, &font, TEXT_SIZE, TEXT_LINE, color, sent_rise_config(), &cache).leave(at).paint(Rect::new(o, d.exact.size()), w);
                                });
                            }
                            // 让开的那份就是此刻的对白：由它撑起内容的高度、画出来；打字时对白不画（只撑高度）
                            match self.away.iter().find(|a| a.keep).cloned() {
                                Some(a) => {
                                    let font = font.clone();
                                    ui.text_drawn(&PLAIN, &WORDS, &a.text.clone(), move |d, w| a.paint(Rect::new(d.bounds.at(), d.exact.size()), &font, w));
                                }
                                None if self.typing => ui.text_drawn(&PLAIN, &WORDS, &text, |_, _| {}),
                                None => {
                                    let font = font.clone();
                                    ui.text_drawn(&PLAIN, &WORDS, &text.clone(), move |d, w| {
                                        rise(&text, &font, TEXT_SIZE, TEXT_LINE, color, cfg, &cache).hold(hold).paint(Rect::new(d.bounds.at(), d.exact.size()), w);
                                    });
                                }
                            }
                            // 换了段的旧的叠在原处接着飘走
                            for (i, a) in self.away.iter().filter(|a| !a.keep).cloned().enumerate() {
                                let font = font.clone();
                                ui.draw(&COVER, 2 + i as u64, move |d, w| a.paint(Rect::new(d.bounds.at(), d.exact.size()), &font, w));
                            }
                        });
                    });
                });
            });
        });
        // 输入区叠在对白上：文字的上缘与对白的第一行对齐，不动
        Some(Room { top: (DIALOGUE_PAD_TOP - INPUT_PAD_Y) * k, h: rest_h + (view_h + INPUT_PAD_Y * 2.0 - rest_h) * k, alpha: alpha * self.input_alpha() })
    }

    /// 名牌：跟着外框的上缘一起升上去（相对外框定位）。
    /// 名字是 AI 写的，可以很长：最宽到框的两侧各留一份内边距，再长的在名牌里截掉，不伸出对白框
    pub(in crate::view) fn plate(&self, s: &Scene<'_>, ui: &mut Ui<World>) {
        let Some(p) = self.plate.clone().filter(|_| self.shown()) else { return;
        };
        let most = if s.width > 0.0 { (s.width - 2.0 * DIALOGUE_PAD_X).max(PLATE_PAD_X * 4.0) } else { f32::INFINITY };
        let font = Typeface { weight: Weight::SEMIBOLD, ..s.font() };
        let (accent, hold) = (s.theme.accent, self.open < TEXT_START);
        ui.node(&PLATE, 3, |ui| {
            ui.opacity(smootherstep((self.open - 0.25) / 0.75) * (1.0 - s.veil));
            ui.draw(&COVER, 0, move |d, w| {
                let now = secs(silky_flat::now());
                let width = p.w.value(now);
                let o = d.exact.at();
                let b = w.snap_rect(Rect::new(o, Size::new(Px(width.min(most)), Px(PLATE_H))));
                let line = hairline_width();
                let tint = p.tint.value(now).clamp(0.0, 1.0);
                w.draw_slab(Slab {
                    rect: b,
                    radii: Radii::all(Px(silky_flat::ROUND)).clamped_to(b.size()),
                    fill: mix(accent, hsl(0.0, 0.0, 1.0, 0.18), tint).into(),
                    rim: Insets::all(Px(line)),
                    rim_color: hsl(0.0, 0.0, 1.0, 0.18),
                });
                let at = Point::new(o.x + Px((width * 0.5).min(PLATE_PAD_X) + line), o.y + Px((PLATE_H - PLATE_LINE) * 0.5));
                let words = w.snap_rect(Rect::new(at, Size::new(Px(p.target_w), Px(PLATE_LINE))));
                w.with_clip(b, |w| {
                    let mut label = rise(&p.name, &font, PLATE_TEXT, PLATE_LINE, hex_rgb(0xffffff).into(), name_config(), &p.cache).hold(hold).nowrap();
                    label.paint(words, w);
                });
                if p.moving(now) {
                    w.request_frame();
                }
            });
        });
    }

    /// 正在飘走的文字（画在外框之上，相对它的左下角定位）
    pub(in crate::view) fn sent(&self, scene: &Scene<'_>, ui: &mut Ui<World>) {
        let Some(s) = &self.sent else { return };
        let (font, color) = (scene.font(), scene.theme.text);
        let (text, cache, at) = (s.text.clone(), s.cache.clone(), s.at);
        let clip = ui.styled(block().abs_low(0.0, s.clip_bottom).w_full().h(s.clip_h).hidden());
        let place = ui.styled(block().abs(s.x, s.y).w(s.w).h(s.clip_h));
        ui.node(clip, 4, |ui| {
            // 飘出框外的那一段渐渐淡掉，不在裁切区的上缘齐齐切断
            ui.veil(SENT_ROOM, 0.0);
            ui.draw(place, 0, move |d, w| {
                rise(&text, &font, TEXT_SIZE, TEXT_LINE, color, sent_rise_config(), &cache).leave(at).paint(d.bounds, w);
            });
        });
    }
}

fn rise(text: &Str, font: &Typeface, size: f32, line: f32, color: Hsl, cfg: CharRiseConfig, cache: &RiseCache) -> RiseText {
    RiseText::new(text.clone(), font.clone(), Px(size), Px(line), color).with_config(cfg).at_time(secs(silky_flat::now())).with_cache(cache.clone())
}

/// 看不见，但照样走着（整块透明度为 0 的引擎不画，输入框发送后“落定”的标记会留到打下的第一个字，那个字就没了入场）
pub(in crate::view) const HIDDEN: f32 = 1e-3;
static COVER: Skin = silky_flat::cover();
const SECTION: Skin = block().w_full().fixed().hidden();
const PAGE: Skin = block().abs_low(0.0, 0.0).w_full().hidden();
const VIEW: Skin = block().abs(0.0, 0.0).w_full().scrolls().fades(FADE_H);
static CONTENT: Skin = block().pad_l(DIALOGUE_PAD_X).pad_r(DIALOGUE_PAD_X).pad_t(DIALOGUE_PAD_TOP).pad_b(DIALOGUE_PAD_BOTTOM);
/// 对白的字：叠在上面画的（飘走的旧的一段）以它的左上角为原点
static LINES: Skin = block();
static PLATE: Skin = block().abs(DIALOGUE_PAD_X - 4.0, -PLATE_H * 0.5).h(PLATE_H).w(0.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_cover_and_open_publish_below_the_animation_threshold() {
        let mut vn = VnBox::new();
        assert!(vn.set(0.999, 0.999, None));
        assert!(!vn.set(0.9995, 0.9995, None));
        assert!(vn.set(1.0, 0.9995, None));
        assert!(vn.set(1.0, 1.0, None));
        assert!(!vn.set(1.0, 1.0, None));
    }

    #[test]
    fn history_yields_to_typing_then_falls_back() {
        let mut vn = VnBox::new();
        (vn.last_alpha, vn.full) = (1.0, 200.0);
        vn.line = Some(VnLine::said(3, "希尔琪", "只有一句。"));
        vn.turn(Shown::Text(3), 0.0);
        let text: Str = "只有一句。".into();
        let color = ink();
        let step = |vn: &mut VnBox, typing: bool, t: f64| {
            vn.typing = typing;
            vn.step_away(typing, &text, color, t);
        };
        // 一打字对白就往上飘，飘到看不见之前输入区看不见；到点由输入框自己再写一遍（busy 给的就是那一刻）
        step(&mut vn, true, 1.0);
        assert_eq!(vn.away.len(), 1);
        assert_eq!(vn.input_alpha(), HIDDEN);
        let seen = vn.busy(1.0);
        assert!((1.3..1.45).contains(&seen), "飘到九成约 0.38s：{seen}");
        step(&mut vn, true, seen - 0.02);
        assert!(!vn.revealed, "还在飘");
        step(&mut vn, true, seen);
        assert!(vn.revealed && vn.reveals == 1, "飘完了重放输入的字");
        step(&mut vn, true, seen + 0.1);
        assert_eq!(vn.reveals, 1, "只重放一次");
        assert_eq!(vn.input_alpha(), 1.0);
        // 删空：等删字的动画放完才落回，从上方落定后由对白自己接着画
        step(&mut vn, false, 5.0);
        let back = 5.0 + f64::from(input_exit_secs() * BACK_LAG);
        assert_eq!(vn.back_at, Some(back));
        assert_eq!(vn.busy(5.0), back);
        step(&mut vn, false, back);
        assert!(!vn.away[0].rising());
        let landed = vn.busy(back);
        step(&mut vn, false, landed);
        assert!(vn.away.is_empty(), "落定了");
        // 飘到一半删空：从此刻的位置掉头落回，不跳；输入的字没露出来过，不等
        step(&mut vn, true, 10.0);
        let (mid, v) = vn.away[0].p.at(10.15);
        step(&mut vn, false, 10.15);
        assert!(!vn.away[0].rising());
        let (x, u) = vn.away[0].p.at(10.15);
        assert!((x - mid).abs() < 1e-4 && (u - v).abs() < 1e-3, "掉头时位置、速度都接得上：{mid} {v} → {x} {u}");
        assert!(vn.away[0].at(10.6) < mid, "掉头往回落");
        // 落回途中又打字：从此刻接着往上飘，看不见之前输入区照样看不见
        let now = vn.away[0].at(10.25);
        step(&mut vn, true, 10.25);
        assert!(vn.away[0].rising() && (vn.away[0].at(10.25) - now).abs() < 1e-4);
        assert_eq!(vn.input_alpha(), HIDDEN);
        // 对白换了一段（发出去了）：让开的那份只往上飘，删空后照常显示新的一段
        vn.turn(Shown::Text(9), 10.3);
        step(&mut vn, false, 10.4);
        assert!(!vn.away[0].keep && vn.away[0].rising() && vn.back_at.is_none());
        step(&mut vn, false, 12.0);
        assert!(vn.away.is_empty(), "飘完就丢");
        // 对白是空的、看不见的：不用飘，输入的字马上出来，也不重放
        let before = vn.reveals;
        vn.step_away(true, &"".into(), color, 20.0);
        assert!(vn.revealed && vn.reveals == before);
    }

    /// 字自左向右依次起步：进度为 0 时都原样，为 1 时都飘尽，中途左边的走得比右边远
    #[test]
    fn away_wave_runs_left_to_right() {
        let a = Away::new("一二三四五六七八九十十一".into(), ink(), (RiseCache::default(), sent_rise_config()), 40.0, true, 0.0);
        let r = Rect::default();
        assert!((0..12).all(|i| a.fold(0.0)(i, r) == 1.0 && a.fold(1.0)(i, r) == 0.0));
        let f = a.fold(0.4);
        assert!(f(0, r) < f(5, r) && f(5, r) < f(11, r));
    }

    #[test]
    fn plate_entrance_animation_tracking() {
        let mut w = Tween::rest(0.0, DRAWER_EASE);
        w.jump(0.0, 60.0, 1.0, PLATE_DUR, 0.0);
        let p = Plate { name: "Silky".into(), user: false, cache: RiseCache::default(), w, tint: Tween::rest(0.0, DRAWER_EASE), target_w: 60.0, at: Some(1.0) };
        // 动画进行中
        assert!(p.moving(1.1));
        assert!(p.moving(1.4));
        // 超过名牌文字与宽度动画时长后动画结束
        assert!(!p.moving(3.0));
    }
}
