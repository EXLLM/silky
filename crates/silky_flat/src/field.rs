//! 输入行的显示：逐字入场、退场的字，跟着它们走的光标，横向滚动，提示，选中的颜色，密文的虚化程度。
//! 内容（文字、光标、选区）是应用状态里的 Edit，这里只有怎么显示；谁正在编辑、按键、输入法在 typing.rs。
//!
//! 停稳、没聚焦的输入行就是普通的一行字，排成图元留在显卡上；聚焦着、或有东西在动时换成逐字画。
//! 两种画法落定时逐像素一致，换过去看不出来

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use crate::ease::secs;
use crate::*;
use smallvec::SmallVec;

use crate::edit::{Edit, Rows};
use crate::frame::{flag, EditUse};
use crate::lines::{Area, Para};
use crate::spring::{smooth_or_critical, Damping, Spring};
use crate::rise::select::{SelectFade, SelectTint};
use crate::rise::constants::{BLUR_DECAY_EXP, FINISH_EPS, SIGMA_MIN};
use crate::rise::{CharRiseConfig, RiseCache, RiseText};
use crate::style::*;
use crate::ui::Ui;

/// 光标：宽（逻辑像素），久未输入多久后停止闪烁（秒），淡入、淡出、换位置时滑过去的弹簧（滑过去的是二阶的 ω，见 glide）
pub const CARET_W: f32 = 2.0;
pub const CARET_IDLE: f64 = 10.0;
pub const CARET_FADE_IN: f32 = 36.0;
pub const CARET_FADE_OUT: f32 = 26.0;
pub const CARET_SLIDE: f32 = 38.0;
/// 画出来的位置换了一行（打字折行、回车）时滑过去的弹簧：要横穿整个框，比上面慢一些（约 0.2 秒）
pub const CARET_WRAP: f32 = 26.0;
/// 换了一个框聚焦：光标从上一个框里画的地方滑过去，位置、高度一起（同移动亮条的弹簧，见 engine::state::BAR_OMEGA）
pub const CARET_HOP: f32 = 19.0;
/// 上一个框失焦后多久内聚焦的框还从它那里接过光标（秒）：同一次点击里一个失焦、一个聚焦，先后差不过一帧。
/// 再晚就是没有光标的时候点进来的，光标同打字的字一样由虚到实地滑出
const HOP_GAP: f64 = 0.12;

/// 提示的显出、收起：时长（秒）、走过的距离（px）、起始模糊 σ（px）。与字的入场同一个样子：由虚到实地滑到位，
/// 收起时比显出快，给第一个字让路
const HINT_IN: f32 = 0.32;
const HINT_OUT: f32 = 0.14;
const HINT_SHIFT: f32 = 10.0;
const HINT_BLUR: f32 = 3.0;
const HINT_EASE: Curve = Curve::new(0.33, 1.0, 0.68, 1.0);
/// 聚焦的渐入渐出
pub const FOCUS_SEC: f32 = 0.32;
pub const FOCUS_EASE: Curve = Curve::new(0.25, 0.1, 0.25, 1.0);

/// 输入行的样子
#[derive(Clone, Copy)]
pub struct EditLook {
    pub ty: &'static Type,
    /// 提示、选中的字、组字下划线的颜色
    pub hint: Ink,
    pub selected: Ink,
    pub line: Ink,
    /// 光标的颜色：聚焦到几成、亮到几成
    pub caret: fn(f32, f32) -> Hsl,
    /// 光标闪烁的间隔（秒），None 不画光标
    pub blink: Option<f32>,
    pub rise: CharRiseConfig,
    /// 字一直糊着的 σ
    pub blur: Option<f32>,
    /// 字所在的框：左边露出留白的（没滚动，行首的字从留白里滑入）、裁到字的左缘的（滚动了）
    pub view: &'static [Skin; 2],
    /// 框里的那一行：一行高，占满框
    pub row: &'static Skin,
    /// 密文清晰起来、虚化回去的时长与曲线；开关转一圈的
    pub veil: (f32, Curve),
    pub spin: (f32, Curve),
    /// 字的颜色，NONE 用 ty 的
    pub ink: Ink,
    /// 几行的：回车是发出去（Shift 回车才换行），否则回车就是换行
    pub send: bool,
    /// 复制了一段之后那一段怎么变色
    pub flash: Option<fn(&str, Range<usize>, f64) -> Rc<dyn Flash>>,
    /// 一变就把整段按打字特效自左向右重新写出一遍（内容不变）：之前被盖住、没看到入场的字。
    /// 由写的那一遍给，不必等应用改到编辑框本身
    pub replay: u32,
}

impl EditLook {
    pub const fn new(ty: &'static Type, view: &'static [Skin; 2], row: &'static Skin) -> Self {
        Self {
            ty,
            hint: Ink::NONE,
            selected: Ink::NONE,
            line: Ink::NONE,
            caret: |_, a| Hsl { a, ..Hsl::BLACK },
            blink: None,
            rise: CharRiseConfig::DEFAULT,
            blur: None,
            view,
            row,
            veil: (0.0, Curve::EASE_OUT),
            spin: (0.0, Curve::EASE_OUT),
            ink: Ink::NONE,
            send: false,
            flash: None,
            replay: 0,
        }
    }
}

/// 复制之后的变色
pub trait Flash {
    fn running(&self, now: f64) -> bool;
    /// 各字此刻的颜色，叠在选中的渐变之上
    fn tint(&self, now: f64, text: &str, under: Option<SelectTint>) -> Option<SelectTint>;
}

/// 光标：闪烁、淡入淡出、换位置时滑过去
#[derive(Debug)]
pub(crate) struct Caret {
    pub alpha: Spring,
    /// 最近一次唤醒（输入、聚焦）的时刻：闪烁从这里计时
    woke: f64,
    /// 换了位置的滑动；画出来的位置换了一行的滑动
    slide: [Spring; 2],
    wrap: [Spring; 2],
    /// 上一帧的逻辑位置、画在哪（不含滑动）
    last: Option<Point<f32>>,
    seen: Option<Point<f32>>,
    /// 从上一个框接过来的：还要偏多少（x、y、高）；聚焦时记下的上一个框里的光标，头一次画时推进 hop
    hop: [Spring; 3],
    from: Option<Rect<Px>>,
    /// 没有可接的光标：从这一刻起按字的入场显出
    enter: Option<f64>,
}

/// 光标此刻画在哪个框的哪（窗口坐标，含换框的滑动）；那个框失焦的时刻（没失焦为 None）
#[derive(Clone, Copy)]
struct Held {
    owner: u64,
    bar: Rect<Px>,
    freed: Option<f64>,
}

thread_local! {
    static HELD: Cell<Option<Held>> = const { Cell::new(None) };
    static SHOWS: Cell<u64> = const { Cell::new(0) };
}

/// 框 me 不再有光标（失焦、没了）
fn release(me: u64, now: f64) {
    if let Some(h) = HELD.get().filter(|h| h.owner == me && h.freed.is_none()) {
        HELD.set(Some(Held { freed: Some(now), ..h }));
    }
}

/// 头一次出现的光标此刻的入场：位移、不透明度、清晰到几成（1 − 晕）、晕的 σ
#[derive(Clone, Copy)]
pub(crate) struct Enter {
    shift: Point<f32>,
    alpha: f32,
    clear: f32,
    sigma: f32,
}

impl Caret {
    fn new() -> Self {
        Self {
            alpha: fade(0.0, CARET_FADE_IN),
            woke: 0.0,
            slide: [glide(CARET_SLIDE); 2],
            wrap: [glide(CARET_WRAP); 2],
            last: None,
            seen: None,
            hop: [glide(CARET_HOP); 3],
            from: None,
            enter: None,
        }
    }

    /// 框 me 聚焦了：别的框里的光标还在（或刚失焦）就从那里滑过来，否则按字的入场滑出
    fn arrive(&mut self, me: u64, now: f64) {
        match HELD.get() {
            Some(h) if h.owner != me && h.freed.is_none_or(|t| now - t <= HOP_GAP) => self.from = Some(h.bar),
            _ => self.enter = Some(now),
        }
    }

    /// 光标此刻在 bar（没算换框）：加上从上一个框滑过来还差的，记下来给下一个聚焦的框
    pub(crate) fn hop(&mut self, me: u64, bar: Rect<Px>, now: f64) -> Rect<Px> {
        if let Some(f) = self.from.take() {
            for (s, d) in self.hop.iter_mut().zip([f.x.0 - bar.x.0, f.y.0 - bar.y.0, f.height.0 - bar.height.0]) {
                s.push(d, now);
            }
        }
        let [x, y, h] = self.hop.each_ref().map(|s| s.value(now));
        let r = Rect::new(bar.at() + Point::new(Px(x), Px(y)), Size::new(bar.width, Px((bar.height.0 + h).max(1.0))));
        HELD.set(Some(Held { owner: me, bar: r, freed: None }));
        r
    }

    /// 头一次出现：同打字的字入场（cfg），自左滑入、由虚到实、淡入。fs 是字号
    pub(crate) fn entering(&mut self, cfg: &CharRiseConfig, fs: f32, now: f64) -> Option<Enter> {
        let t0 = self.enter?;
        let p = ((now - t0) as f32 / cfg.duration.max(FINISH_EPS)).max(0.0);
        if p >= 1.0 || cfg.reduced_motion || cfg.instant_enter {
            self.enter = None;
            return None;
        }
        let e = cfg.easing.eval(p);
        let alpha = cfg.opacity_at(cfg.easing.eval((p / cfg.opacity_stop.max(FINISH_EPS)).min(1.0))).clamp(0.0, 1.0);
        let k = 1.0 - e;
        let sigma = if cfg.blur { cfg.blur_from * k.powf(BLUR_DECAY_EXP) } else { 0.0 };
        Some(Enter { shift: Point::new(cfg.shift_em * fs * k, cfg.rise_em * fs * k), alpha, clear: if sigma > SIGMA_MIN { e } else { 1.0 }, sigma })
    }

    /// 唤醒：立即全亮，从此刻重新计时
    fn kick(&mut self, now: f64) {
        self.woke = now;
        self.alpha = fade(1.0, CARET_FADE_IN);
    }

    /// 闪烁到亮的一相。久未输入停在亮的一相
    fn lit(&self, now: f64, blink: f32) -> bool {
        let t = (now - self.woke).max(0.0);
        t >= CARET_IDLE || ((t / f64::from(blink.max(0.05))) as u64).is_multiple_of(2)
    }

    /// 下一次翻相位的时刻
    pub fn next(&self, now: f64, blink: f32) -> Option<f64> {
        let (t, b) = ((now - self.woke).max(0.0), f64::from(blink.max(0.05)));
        (t < CARET_IDLE).then(|| self.woke + ((t / b).floor() + 1.0) * b)
    }

    /// 光标换了位置（文本没变）从原处滑过去，返回此刻还要挪多少。at 为逻辑位置，vis 为画在哪（贴着入场、退场的字）；
    /// 打字、删字（edited）时直接到位，光标照旧贴着入场、退场的字走，只有换了一行才从上一行滑过去；
    /// 有选区时（record 为 false，拖选途中逐帧移动）不滑
    #[allow(clippy::too_many_arguments)]
    pub fn slide(&mut self, at: Point<f32>, vis: Point<f32>, lh: f32, edited: bool, focused: bool, record: bool, now: f64) -> Point<f32> {
        let reset = edited || !focused;
        let mut jumped = false;
        let push = |s: &mut [Spring; 2], d: Point<f32>| {
            s[0].push(d.x, now);
            s[1].push(d.y, now);
        };
        if reset || !record {
            self.slide = [glide(CARET_SLIDE); 2];
        } else if let Some(last) = self.last {
            let d = Point::new(last.x - at.x, last.y - at.y);
            if d.x.abs() > 0.5 || d.y.abs() > 0.5 {
                push(&mut self.slide, d);
                jumped = true;
            }
        }
        self.last = (!reset).then_some(at);
        let follow = focused && record;
        if !follow {
            self.wrap = [glide(CARET_WRAP); 2];
        } else if let Some(last) = self.seen {
            // 换了一行、又不是上面记过的那一跳：从上一帧画的地方滑过去。同一行里的移动不管，光标照旧贴着字走
            if !jumped && (last.y - vis.y).abs() > lh * 0.5 {
                push(&mut self.wrap, Point::new(last.x - vis.x, last.y - vis.y));
            }
        }
        self.seen = follow.then_some(vis);
        let off = |s: &[Spring; 2]| Point::new(s[0].value(now), s[1].value(now));
        let (a, b) = (off(&self.slide), off(&self.wrap));
        Point::new(a.x + b.x, a.y + b.y)
    }

    pub fn sliding(&self, now: f64) -> bool {
        !done(&self.slide, now) || !done(&self.wrap, now) || !done(&self.hop, now) || self.from.is_some() || self.enter.is_some()
    }
}

fn done(s: &[Spring], now: f64) -> bool {
    s.iter().all(|s| s.settled(now))
}

/// 画一根光标：头一次出现的入场叠在上面（挪开、同色的晕、淡入）。paint 画清晰的那根，给它框与不透明度的倍数
pub(crate) fn put_caret(pane: &mut Pane, bar: Rect<Px>, enter: Option<Enter>, haze: Hsl, paint: impl FnOnce(&mut Pane, Rect<Px>, f32)) {
    let Some(f) = enter else { return paint(pane, bar, 1.0) };
    let bar = Rect::new(bar.at() + Point::new(Px(f.shift.x), Px(f.shift.y)), bar.size());
    let a = haze.a * f.alpha * (1.0 - f.clear);
    if a > 1.0 / 510.0 {
        let shade = Shade { color: Hsl { a, ..haze }, dx: Px(0.0), dy: Px(0.0), blur: Px(f.sigma), spread: Px(0.0) };
        pane.draw_shades(bar, Radii::all(Px(CARET_W * 0.5)), &[shade]);
    }
    paint(pane, bar, f.alpha * f.clear);
}

/// 光标滑过去的弹簧：差 0.05px 算到位。w 是二阶的 ω，按设置里的阶数，默认三阶（ω 乘 SMOOTH_RATIO，停稳的时间一样）：
/// 按住方向键、连着回车或打字折行时，光标还在滑就又被推一下，二阶每推一次加速度跳一下，一顿一顿的。
/// 三阶从静止起步晚 7～19ms，光标只有 2px 宽，看不出来（见 spring::smooth_or_critical）
fn glide(w: f32) -> Spring {
    let (damping, w) = smooth_or_critical(w);
    Spring::rest(0.0, w, damping, 0.05)
}

/// 光标的淡入淡出
const fn fade(to: f32, w: f32) -> Spring {
    Spring::rest(to, w, Damping::Critical, 0.01)
}

/// 雾层要盖住的光标与选区（窗口坐标），画的时候写入。光标带着它此刻（含闪烁）的颜色
#[derive(Clone, Copy, Default)]
pub struct Marks {
    pub caret: Option<(Rect<Px>, Hsl)>,
    pub selection: Option<Rect<Px>>,
}

/// 一个输入行的显示状态，跨帧留着
pub struct Show {
    /// 哪个框（光标换框时认上一个是谁）
    pub(crate) uid: u64,
    /// 这一张表里有
    pub(crate) seen: bool,
    /// 还有在动的：逐字画
    pub(crate) active: bool,
    /// 停稳了，换成普通的一行字要再写一遍
    pub(crate) again: bool,
    /// 光标下一次翻相位的时刻
    pub(crate) wake: Option<f64>,
    pub(crate) look: EditLook,
    pub(crate) inks: [Hsl; 4],
    font: Typeface,
    pub(crate) text: Str,
    pub(crate) version: u64,
    settled: u32,
    streamed: u32,
    copies: u32,
    hint_text: Str,
    pub(crate) cursor: usize,
    pub(crate) selection: Option<Range<usize>>,
    pub(crate) marked: Option<Range<usize>>,
    secret: bool,
    reveal: bool,
    pub(crate) fixed: bool,
    pub(crate) focused: bool,
    pub(crate) rise: RiseCache,
    pub(crate) select: SelectFade,
    pub(crate) caret: Caret,
    hint: Track,
    clarity: Track,
    spin: Track,
    pub(crate) glow: Track,
    scroll: f32,
    /// 程序写入的文本下一次画以落定状态出现，不播放逐字入场
    pub(crate) settle: bool,
    /// 上次画过之后文本变过
    pub(crate) edited: bool,
    /// 光标贴着退回删除处的字走：退格删除时为真，光标或文本另有变动就取消（向后删除时光标本就在删除处）
    pub(crate) trail_exit: bool,
    had_selection: bool,
    pub(crate) para: Option<Rc<Para>>,
    pub(crate) hint_line: Option<TextBlock>,
    /// 框多宽
    width: f32,
    /// 几行的：怎么滚、光标怎么画；按多宽折行；退场的字伸到多低；光标、文本动过
    pub(crate) area: Option<Area>,
    pub(crate) wrap: Option<f32>,
    pub(crate) tall: f32,
    /// 输入法组字时排到过多高、什么时候起可以收回去（组字中为 ∞）：见 lines.rs 的 ime_hold
    pub(crate) ime_peak: Option<(f32, f64)>,
    pub(crate) moved: bool,
    pub(crate) flash: Option<(Rc<dyn Flash>, u64)>,
    /// 那一行此刻在窗口里的哪（没算横向滚动）
    pub(crate) rect: Rect<Px>,
    marks: Marks,
}

impl Drop for Show {
    /// 聚焦着的框没了（页面关掉）：光标随它放开
    fn drop(&mut self) {
        release(self.uid, secs(crate::now()));
    }
}

impl Show {
    fn new(look: &EditLook) -> Self {
        let uid = SHOWS.get() + 1;
        SHOWS.set(uid);
        Self {
            uid,
            seen: true,
            active: true,
            again: false,
            wake: None,
            look: *look,
            inks: [Hsl::default(); 4],
            font: Typeface::ui(),
            text: Str::default(),
            version: u64::MAX,
            settled: 0,
            streamed: 0,
            copies: 0,
            hint_text: Str::default(),
            cursor: 0,
            selection: None,
            marked: None,
            secret: false,
            reveal: false,
            fixed: false,
            focused: false,
            rise: RiseCache::default(),
            select: SelectFade::default(),
            caret: Caret::new(),
            hint: Track::rest(1.0),
            clarity: Track::rest(0.0),
            spin: Track::rest(0.0),
            glow: Track::rest(0.0),
            scroll: 0.0,
            settle: true,
            edited: false,
            trail_exit: false,
            had_selection: false,
            para: None,
            hint_line: None,
            width: 0.0,
            area: None,
            wrap: None,
            tall: 0.0,
            ime_peak: None,
            moved: false,
            flash: None,
            rect: Rect::default(),
            marks: Marks::default(),
        }
    }

    /// 写表时：跟上此刻的内容。返回要不要逐字画
    #[allow(clippy::too_many_arguments)]
    fn sync(&mut self, e: &Edit, hint: &str, look: &EditLook, inks: [Hsl; 4], font: Typeface, width: f32, focused: bool, now: f64) -> bool {
        let first = self.version == u64::MAX;
        (self.seen, self.again, self.look) = (true, false, *look);
        self.inks = inks;
        if self.font != font || self.hint_text.as_ref() != hint {
            (self.para, self.hint_line) = (None, None);
            (self.font, self.hint_text) = (font, hint.to_owned().into());
        }
        if self.settled != e.settled() {
            self.settled = e.settled();
            (self.settle, self.active, self.scroll) = (true, true, 0.0);
            // 发出去、程序写入：框照新的内容马上收，不替组字留着
            self.ime_peak = None;
            if let Some(a) = &self.area {
                a.scroll.reset();
            }
        }
        let streamed = e.streamed().wrapping_add(look.replay);
        if self.streamed != streamed {
            self.streamed = streamed;
            // 一份全新的入场状态：每个字都重新排期、从第一个字起依次入场，而不是只播放与旧文本不同的那一段
            self.rise = RiseCache::default();
            (self.settle, self.active, self.scroll) = (first, true, 0.0);
        }
        if self.version != e.text_version {
            self.version = e.text_version;
            self.trail_exit = e.text.len() < self.text.len() && (e.cursor < self.cursor || self.had_selection);
            self.text = e.text.clone().into();
            self.para = None;
            (self.edited, self.active, self.moved) = (true, true, true);
            self.caret.kick(now);
        } else if e.cursor != self.cursor {
            (self.trail_exit, self.moved) = (false, true);
        }
        // 只能看的头一次显示就逐字入场
        self.settle &= !(first && e.is_fixed());
        let (copies, range) = e.copies();
        if std::mem::replace(&mut self.copies, copies) != copies {
            self.copied(e, Some(range.clone()));
        }
        self.cursor = e.cursor;
        self.had_selection = e.has_selection();
        self.selection = e.selection_range();
        self.marked = e.preedit.clone();
        (self.secret, self.fixed) = (e.is_secret(), e.is_fixed());
        if self.reveal != e.revealed() {
            self.reveal = e.revealed();
            let to = f32::from(u8::from(self.reveal));
            if first {
                (self.clarity, self.spin) = (Track::rest(to), Track::rest(to));
            } else {
                self.clarity.retarget(to, now, look.veil.0, 0.0, look.veil.1);
                self.spin.retarget(to, now, look.spin.0, 0.0, look.spin.1);
                self.active = true;
            }
        }
        if self.focused != focused {
            self.focused = focused;
            self.active = true;
            self.glow.retarget(f32::from(u8::from(focused)), now, FOCUS_SEC, 0.0, FOCUS_EASE);
            self.caret = Caret::new();
            if focused {
                self.caret.kick(now);
                if look.blink.is_some() {
                    self.caret.arrive(self.uid, now);
                }
            } else {
                release(self.uid, now);
            }
        }
        if (self.width - width).abs() > 0.01 {
            self.width = width;
            self.active |= self.scroll > 0.0;
        }
        self.live()
    }

    pub(crate) fn live(&self) -> bool {
        self.flash.is_some() || self.active || self.focused || self.selection.is_some() || self.marked.is_some() || self.look.blur.is_some()
    }

    /// 唤醒光标
    pub(crate) fn kick(&mut self, now: f64) {
        self.caret.kick(now);
    }

    fn shape(&self, text: &Str, color: Hsl, ts: &Typesetter) -> Option<TextBlock> {
        let run = RunStyle::new(text.len(), self.font.clone(), color);
        ts.paragraphs(text.clone(), Px(self.look.ty.size), &[run], Fold::NONE).into_iter().next()
    }

    /// 排好的：定位、命中用
    pub(crate) fn shaped(&mut self, ts: &Typesetter) -> Rc<Para> {
        if let Some(p) = &self.para {
            return p.clone();
        }
        let run = RunStyle::new(self.text.len(), self.font.clone(), self.inks[0]);
        let lines = ts.paragraphs(self.text.clone(), Px(self.look.ty.size), &[run], Fold::width(self.wrap.map(Px)));
        self.para.insert(Rc::new(Para { lines, lh: self.line_height() })).clone()
    }

    /// 排的就是 e 此刻的内容
    pub(crate) fn fresh(&self, e: &Edit) -> bool {
        self.version == e.text_version
    }

    pub(crate) fn line_height(&self) -> Px {
        Px(self.look.ty.line_height())
    }

    /// 窗口里 p 处是哪个字节
    pub(crate) fn index_at(&mut self, p: Point<Px>, ts: &Typesetter) -> usize {
        let para = self.shaped(ts);
        let x = (p.x - self.rect.left()).0;
        let local = if self.area.is_some() { Point::new(x, (p.y - self.rect.top()).0) } else { Point::new(x + self.scroll, para.lh.0 * 0.5) };
        para.index(local)
    }

    /// 字节区间在窗口里占的地方
    pub(crate) fn place_of(&mut self, r: Range<usize>, ts: &Typesetter) -> Rect<Px> {
        let para = self.shaped(ts);
        let (a, b) = (para.at(r.start), para.at(r.end));
        if self.area.is_some() {
            let one = a.y == b.y;
            let (left, width) = if one { (a.x.min(b.x), (b.x - a.x).abs().max(CARET_W)) } else { (a.x, CARET_W) };
            return Rect::new(self.rect.at() + Point::new(Px(left), Px(a.y)), Size::new(Px(width), para.lh));
        }
        let left = self.rect.left().0 - self.scroll + a.x.min(b.x);
        Rect::new(Point::new(Px(left), self.rect.top()), Size::new(Px((b.x - a.x).abs().max(1.5)), self.rect.height))
    }

    pub(crate) fn rtl_at(&mut self, at: usize, ts: &Typesetter) -> bool {
        self.shaped(ts).rtl_at(at)
    }

    /// 光标贴着入场中的字走：所在行的起处与已写出文字的右缘（取最右者，光标只进不退），见 RiseCache::caret_follow。
    /// 折到另一行的字不算：它们的 x 与这一行无关
    pub(crate) fn follow(&self, para: &Para, now: f64) -> Option<(Point<f32>, f32)> {
        let chain = self.rise.caret_follow(self.cursor, now, Px(self.look.ty.size))?;
        let (&(a0, dx0), rest) = chain.split_first()?;
        let p0 = para.at(a0);
        let mut x = p0.x + dx0.0;
        for &(at, dx) in rest {
            let p = para.at(at);
            if (p.y - p0.y).abs() >= 0.5 {
                break;
            }
            x = x.max(p.x + dx.0);
        }
        Some((p0, x))
    }

    /// 逐字画。b 是那一行的位置
    pub(crate) fn paint(&mut self, b: Rect<Px>, pane: &mut Pane) {
        let now = secs(crate::now());
        let look = self.look;
        let [color, muted, selected, accent] = self.inks;
        let (lh, fs) = (self.line_height(), Px(look.ty.size));
        self.rect = b;
        self.marks = Marks::default();
        let ts = pane.typesetter().clone();
        let para = self.shaped(&ts);

        let edited = std::mem::take(&mut self.edited);
        let settle = std::mem::take(&mut self.settle);
        let (hint, hint_on) = self.hinting(edited, settle, now);
        let clarity = if self.secret { self.clarity.value(now) } else { 1.0 };
        let glow = self.glow.value(now);

        let picked = if self.marked.is_none() { self.selection.clone() } else { None };
        self.select.sync(&self.text, picked, self.version, now);
        let tint = self.select.tint(now, selected);
        let mut rise = self.letters(color, settle, now).select_tint(tint).nowrap();
        let width = para.lines.first().map_or(Px(0.0), |l| l.size(lh).width);
        let mut placed = rise.place(Rect::new(b.at(), Size::new(width, lh)), pane);

        // 光标的视觉位置：贴着正在滑入的字一起前进，而不是先一步跳到终点
        let (start, at) = (para.at(0).x, para.at(self.cursor).x);
        let x = self.follow(&para, now).map_or(at, |(p0, x)| x.clamp(start.min(p0.x), start.max(p0.x)));
        // 退格删除：光标贴着正往回退的字的右缘，与它一同退到删除处
        let x = match self.trail_exit.then(|| self.rise.exit_front(self.cursor, now, fs)).flatten() {
            Some(d) => at + d.0,
            None => x,
        };
        // 水平滚动跟随光标的视觉位置：长的一段写出时视口跟着写到的地方走，而不是一开始就跳到末尾、让前半段在视口外写完
        let end = para.at(self.text.len()).x.max(start);
        let sf = pane.scale_factor().max(0.5);
        let next = scroll_to(self.scroll, x, end, b.width.0, sf);
        if (next - self.scroll).abs() > 0.5 / sf {
            self.scroll = next;
        }
        let o = Point::new(b.left() - Px(self.scroll), b.top());
        // 滚动了就裁到字的左缘；没滚动时留白里本来就没有字，切换的那一刻不会有已落定的字突然出现或消失
        let mask = (self.scroll > 0.0).then(|| Rect::spanning(Point::new(b.left(), b.top() - Px(1e4)), Point::new(b.right() + Px(1e4), b.bottom() + Px(1e4))));

        let fogged = self.secret && clarity < 0.999;
        let alpha = if self.focused { self.blink(now) } else { 0.0 };
        let caret = (self.focused && alpha > 0.01 && look.blink.is_some()).then(|| (look.caret)(glow, alpha));
        let here = |x: f32| Point::new(x, 0.0);
        let slide = if look.blink.is_some() { self.caret.slide(here(at), here(at), lh.0, edited, self.focused, self.selection.is_none(), now).x } else { 0.0 };
        let (uid, raw) = (self.uid, Rect::new(Point::new(o.x + Px(x + slide), o.y), Size::new(Px(CARET_W), b.height)));
        let bar = (self.focused && look.blink.is_some()).then(|| self.caret.hop(uid, raw, now));
        let enter = self.caret.entering(&look.rise, fs.0, now);

        pane.with_text_blur(look.blur, |pane| {
            let mut body = |pane: &mut Pane| {
                // 清晰时选中的字逐字渐变成选中色；雾层里没有逐字的字形，选区画成一团光晕
                if let Some(r) = self.selection.clone().filter(|_| fogged && !self.text.is_empty()) {
                    let (p0, p1) = (para.at(r.start).x, para.at(r.end).x);
                    self.marks.selection = Some(Rect::new(Point::new(o.x + Px(p0.min(p1)), o.y), Size::new(Px((p1 - p0).abs()), b.height)));
                }
                if let Some(r) = self.marked.clone() {
                    let (p0, p1) = (para.at(r.start).x, para.at(r.end).x);
                    let under = Rect::new(Point::new(o.x + Px(p0.min(p1)), o.y + b.height - Px(1.5)), Size::new(Px((p1 - p0).abs()), Px(1.0)));
                    pane.draw_slab(Slab::new(under).fill(accent));
                }
                pane.with_opacity(clarity, |pane| rise.draw(Rect::new(o, Size::new(width, lh)), &mut placed, pane));
                self.draw_hint(b.at(), hint, if self.secret { clarity } else { 1.0 }, muted, pane);
                if let Some((c, bar)) = caret.zip(bar) {
                    let k = if fogged { clarity } else { 1.0 };
                    if k > 0.004 {
                        let c = Hsl { a: c.a * k, ..c };
                        put_caret(pane, bar, enter, c, |pane, bar, m| pane.draw_slab(Slab::new(bar).fill(Hsl { a: c.a * m, ..c }).radii(Radii::all(Px(CARET_W * 0.5)))));
                    }
                    if fogged {
                        self.marks.caret = Some((bar, c));
                    }
                }
            };
            match mask {
                Some(m) => pane.with_clip(m, body),
                None => body(pane),
            }
        });

        let moving = self.stirring(hint_on, now) || self.clearing(now);
        self.rest(moving, pane, now);
    }

    /// 还有在动的（hint_on 是提示该不该显着）
    pub(crate) fn stirring(&self, hint_on: bool, now: f64) -> bool {
        !self.rise.settled(now)
            || self.select.animating(now)
            || !self.glow.done(now)
            || !self.hint.done(now)
            || (self.text.is_empty() && self.marked.is_none() && !hint_on)
            || (self.focused && (!self.caret.alpha.settled(now) || self.caret.sliding(now)))
    }

    /// 画完了：还在动的要下一帧，停稳了的要再写一遍（换成普通的字）
    pub(crate) fn rest(&mut self, moving: bool, pane: &mut Pane, now: f64) {
        self.active = moving;
        self.again |= !self.live();
        if moving || self.again {
            pane.request_frame();
        }
        self.wake = self.look.blink.filter(|_| self.focused).and_then(|b| self.caret.next(now, b));
    }

    /// 提示显出到几成、该不该显着
    pub(crate) fn hinting(&mut self, edited: bool, settle: bool, now: f64) -> (f32, bool) {
        let empty = self.text.is_empty() && self.marked.is_none();
        // 这一帧才删空时退场的字要到排版时才有：先不显出，下一帧再看
        let on = empty && !edited && !self.rise.exiting();
        let to = |on: bool| f32::from(u8::from(on));
        if settle {
            self.hint = Track::rest(to(empty));
        } else if self.hint.target() != to(on) {
            self.hint.retarget(to(on), now, if on { HINT_IN } else { HINT_OUT }, 0.0, HINT_EASE);
        }
        (self.hint.value(now).clamp(0.0, 1.0), on)
    }

    /// 逐字的那一段
    pub(crate) fn letters(&self, color: Hsl, settle: bool, now: f64) -> RiseText {
        let look = &self.look;
        RiseText::new(self.text.clone(), self.font.clone(), Px(look.ty.size), self.line_height(), color)
            .with_config(if settle { CharRiseConfig { reduced_motion: true, ..look.rise } } else { look.rise })
            .at_time(now)
            .with_cache(self.rise.clone())
            .compose(self.marked.is_some())
            .caret(self.cursor)
    }

    pub(crate) fn draw_hint(&mut self, o: Point<Px>, hint: f32, alpha: f32, color: Hsl, pane: &mut Pane) {
        let sharp = hint * alpha;
        if hint <= 0.0 || sharp <= 0.0 || self.hint_text.is_empty() {
            return;
        }
        if self.hint_line.is_none() {
            let ts = pane.typesetter().clone();
            self.hint_line = self.shape(&self.hint_text, color, &ts);
        }
        let Some(l) = &self.hint_line else { return };
        let (at, lh) = (Point::new(o.x + Px(HINT_SHIFT * (1.0 - hint)), o.y), self.line_height());
        pane.with_opacity(sharp, |pane| {
            pane.with_text_blur((hint < 0.999).then_some(HINT_BLUR * (1.0 - hint)), |pane| {
                l.draw(at, lh, pane);
            });
        });
    }

    /// 光标此刻的亮度：闪烁不是硬切，弹簧淡入淡出
    pub(crate) fn blink(&mut self, now: f64) -> f32 {
        let lit = self.look.blink.is_none_or(|b| self.caret.lit(now, b));
        let (to, w) = if lit { (1.0, CARET_FADE_IN) } else { (0.0, CARET_FADE_OUT) };
        if self.caret.alpha.goal() != to {
            self.caret.alpha.tune(w, Damping::Critical, now);
            self.caret.alpha.aim(to, now);
        }
        self.caret.alpha.value(now).clamp(0.0, 1.0)
    }

    // —— 给密文的雾层 ——

    /// 此刻清晰到几成（0 完全虚化）
    pub fn clarity(&self, now: f64) -> f32 {
        if self.secret { self.clarity.value(now) } else { 1.0 }
    }
    /// 清晰程度正在变、开关正在转
    pub fn clearing(&self, now: f64) -> bool {
        self.secret && !(self.clarity.done(now) && self.spin.done(now))
    }
    /// 虚化着，或正在变
    pub fn fogged(&self, now: f64) -> bool {
        self.secret && (!self.reveal || !self.clarity.done(now))
    }
    /// 开关转了几圈
    pub fn turns(&self, now: f64) -> f32 {
        self.spin.value(now)
    }
    pub fn rise(&self) -> &RiseCache {
        &self.rise
    }
    pub fn marks(&self) -> Marks {
        self.marks
    }
    /// 虚化的字：内容与（空着时的）提示，排好的各一行
    pub fn fog_lines(&mut self, ts: &Typesetter) -> SmallVec<[(Str, TextBlock, bool); 2]> {
        let mut out = SmallVec::new();
        if let Some(l) = self.shaped(ts).lines.first() {
            out.push((self.text.clone(), l.clone(), false));
        }
        if self.text.is_empty() && self.marked.is_none() {
            if self.hint_line.is_none() {
                self.hint_line = self.shape(&self.hint_text, self.inks[1], ts);
            }
            if let Some(l) = self.hint_line.clone() {
                out.push((self.hint_text.clone(), l, true));
            }
        }
        out
    }
    /// 横向滚动了多少
    pub fn scrolled(&self) -> f32 {
        self.scroll
    }
    pub fn font(&self) -> &Typeface {
        &self.font
    }
}

/// 光标在 x（排版坐标）、内容到 end、框宽 w：横向要滚到哪。偏移对齐到设备像素：字形原点按设备像素量化，
/// 带小数的偏移下一帧再算又差出零点几像素，来回取整，文字静止时也一直左右跳
fn scroll_to(now: f32, x: f32, end: f32, w: f32, scale: f32) -> f32 {
    let pad = CARET_W;
    let mut to = now;
    if x - now > w - pad {
        to = x - (w - pad);
    } else if x < now {
        to = x;
    }
    let to = to.clamp(0.0, (end - w + pad).max(0.0));
    (to * scale).round() / scale
}

impl<A: 'static> Ui<'_, A> {
    /// 一行可以编辑的字。e 是内容，get 从应用状态里把它取出来改；空着时显示 hint。
    /// area 是收鼠标、裁字的框。f 里登记 on_change、on_submit、on_blur，不写子节点
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub fn edit<F>(&mut self, area: &'static Skin, key: u64, e: &Edit, hint: &str, look: &EditLook, get: F, f: impl FnOnce(&mut Self)) -> Rc<RefCell<Show>>
    where
        F: for<'x> Fn(&'x mut A) -> Option<&'x mut Edit> + Copy + 'static,
    {
        let id = self.open(area, key);
        let k = self.edits(e, get);
        self.top().flags |= flag::HIT;
        f(self);
        let width = self.size_of(id)[0];
        let show = self.show(e, look);
        let live = self.sync_show(&show, e, hint, look, width);
        let (scroll, hidden) = {
            let s = show.borrow();
            (s.scroll, s.secret && !s.reveal)
        };
        let view = &look.view[usize::from(!live && scroll > 0.0)];
        self.seat_edit(k);
        self.node(view, 0, |ui| {
            if live {
                let s = show.clone();
                ui.draw(look.row, 0, move |d, w| s.borrow_mut().paint(d.bounds, w));
            } else if !hidden {
                let (s, ink) = if e.text.is_empty() { (hint, look.hint) } else { (&*e.text, look.ink) };
                ui.node(&SLID, 1, |ui| {
                    ui.shift(-scroll, 0.0);
                    ui.text_ink(&WORDS, look.ty, s, ink);
                });
            }
        });
        self.close();
        show
    }

    /// 当前节点是输入 e，get 从应用状态里把它取出来。返回是第几个
    pub(crate) fn edits<F>(&mut self, e: &Edit, get: F) -> usize
    where
        F: for<'x> Fn(&'x mut A) -> Option<&'x mut Edit> + Copy + 'static,
    {
        unsafe fn call<A, F: for<'x> Fn(&'x mut A) -> Option<&'x mut Edit>>(p: *const u8, a: &mut A) -> Option<&mut Edit> {
            // SAFETY: p 指向 Frame::keep 按同一个 F 写下的字节
            unsafe { (*p.cast::<F>())(a) }
        }
        let (row, at) = (self.stack.last().map_or(0, |s| s.0), self.f.keep(get));
        self.f.edits.push(EditUse { row, seat: row, id: e.id(), at, len: size_of::<F>().div_ceil(16) as u32, call: call::<A, F> });
        self.f.edits.len() - 1
    }

    /// 第 k 个输入的字从下一行起
    pub(crate) fn seat_edit(&mut self, k: usize) {
        self.f.edits[k].seat = self.f.rows.len() as u32;
    }

    pub(crate) fn show(&mut self, e: &Edit, look: &EditLook) -> Rc<RefCell<Show>> {
        self.mem.edits.entry(e.id()).or_insert_with(|| Rc::new(RefCell::new(Show::new(look)))).clone()
    }

    /// 显示跟上此刻的内容。返回要不要逐字画
    pub(crate) fn sync_show(&mut self, show: &Rc<RefCell<Show>>, e: &Edit, hint: &str, look: &EditLook, width: f32) -> bool {
        let t = look.ty;
        let font = Typeface {
            family: self.mem.fonts.get(usize::from(t.family)).or(self.mem.fonts.first()).cloned().unwrap_or_default(),
            weight: Weight(t.weight),
            style: if t.italic { Slant::Italic } else { Slant::Normal },
        };
        let ink = if look.ink == Ink::NONE { t.ink } else { look.ink };
        let inks = [ink, look.hint, look.selected, look.line].map(|i| self.mem.color(i));
        let focused = self.editing(e);
        show.borrow_mut().sync(e, hint, look, inks, font, width, focused, self.mem.now)
    }

    /// 正在编辑 e（窗口在前台）
    pub fn editing(&self, e: &Edit) -> bool {
        self.mem.active && self.mem.focus == Some(e.id())
    }

    /// 内容变了（输入法组字途中不算）
    pub fn on_change<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        self.on_edit(crate::frame::On::Change, f);
    }
    /// 回车
    pub fn on_submit<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        self.on_edit(crate::frame::On::Submit, f);
    }
    /// 失去焦点（切换窗口不算）：结束了这一处的编辑
    pub fn on_blur<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        self.on_edit(crate::frame::On::Blur, f);
    }
}

static SLID: Skin = row().fixed();
static WORDS: Skin = block().fixed();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_follows_the_caret_and_stays_put() {
        // 放得下：不滚
        assert_eq!(scroll_to(0.0, 50.0, 50.0, 100.0, 1.0), 0.0);
        // 光标出了右边
        let s = scroll_to(0.0, 150.0, 150.0, 100.0, 1.0);
        assert_eq!(s, 52.0);
        // 不动点：再算一次不变
        assert_eq!(scroll_to(s, 150.0, 150.0, 100.0, 1.0), s);
        // 往左移到视口外
        assert_eq!(scroll_to(s, 20.0, 150.0, 100.0, 1.0), 20.0);
        // 删短了，右边不留空
        assert_eq!(scroll_to(s, 90.0, 120.0, 100.0, 1.0), 22.0);
        // 带小数的缩放：对齐到设备像素
        for x in 100..200 {
            let s = scroll_to(0.0, x as f32 + 0.37, 300.0, 100.0, 1.25);
            assert!((s * 1.25 - (s * 1.25).round()).abs() < 1e-3);
            assert!((scroll_to(s, x as f32 + 0.37, 300.0, 100.0, 1.25) - s).abs() < 0.5 / 1.25 + 1e-4);
        }
    }

    #[test]
    fn caret_blinks_then_rests_lit() {
        let mut c = Caret::new();
        c.kick(10.0);
        assert!(c.lit(10.1, 0.5) && !c.lit(10.6, 0.5) && c.lit(11.2, 0.5));
        assert_eq!(c.next(10.1, 0.5), Some(10.5));
        assert_eq!(c.next(10.6, 0.5), Some(11.0));
        assert!(c.lit(10.0 + CARET_IDLE + 0.7, 0.5), "久未输入停在亮的一相");
        assert_eq!(c.next(10.0 + CARET_IDLE + 0.7, 0.5), None);
    }

    #[test]
    fn caret_slides_from_where_it_was() {
        let mut c = Caret::new();
        let mut go = |x: f32, edited: bool, now: f64| c.slide(Point::new(x, 0.0), Point::new(x, 0.0), 18.0, edited, true, true, now).x;
        assert_eq!(go(10.0, false, 0.0), 0.0);
        // 跳到别处：这一帧还画在原处
        assert!((go(60.0, false, 0.1) + 50.0).abs() < 1e-3);
        let mid = go(60.0, false, 0.14);
        assert!(mid < -1.0 && mid > -50.0, "{mid}");
        // 途中又跳：接着此刻的位置走
        let next = go(80.0, false, 0.14);
        assert!((next - (mid - 20.0)).abs() < 1e-3);
        assert_eq!(go(80.0, false, 2.0), 0.0);
        // 打字直接到位
        assert_eq!(go(88.0, true, 2.1), 0.0);
        assert_eq!(go(96.0, false, 2.2), 0.0, "打字那一帧不留位置");
    }

    #[test]
    fn caret_slides_across_a_wrap_while_typing() {
        let mut c = Caret::new();
        let mut go = |x: f32, y: f32, now: f64| c.slide(Point::new(x, y), Point::new(x, y), 18.0, true, true, true, now);
        assert_eq!(go(190.0, 0.0, 0.0), Point::new(0.0, 0.0));
        assert_eq!(go(198.0, 0.0, 0.1), Point::new(0.0, 0.0), "同一行里直接到位");
        // 折到下一行：从上一行滑下来，接着打字也不作废
        let d = go(8.0, 18.0, 0.2);
        assert!((d.x - 190.0).abs() < 1e-3 && (d.y + 18.0).abs() < 1e-3, "{d:?}");
        let mid = go(16.0, 18.0, 0.25);
        assert!(mid.x > 1.0 && mid.x < 190.0 && mid.y < -0.1, "{mid:?}");
        assert_eq!(go(16.0, 18.0, 2.0), Point::new(0.0, 0.0));
    }

    /// 换框聚焦：光标从上一个框里画的地方滑过来，高度一起变；没有可接的光标时同打字的字一样滑出
    #[test]
    fn caret_hops_between_boxes_or_slides_in_fresh() {
        HELD.set(None);
        let bar = |x: f32, y: f32, h: f32| Rect::new(Point::new(Px(x), Px(y)), Size::new(Px(CARET_W), Px(h)));
        let near = |a: Rect<Px>, b: Rect<Px>| [a.x - b.x, a.y - b.y, a.height - b.height].iter().all(|d| d.0.abs() < 0.05);
        let cfg = CharRiseConfig { shift_em: -0.5, blur_from: 4.0, opacity_from: 0.0, ..CharRiseConfig::default() };

        let mut a = Caret::new();
        a.arrive(1, 0.0);
        assert!(a.enter.is_some() && a.from.is_none(), "没有别的光标：滑出");
        let e = a.entering(&cfg, 16.0, 0.02).unwrap();
        assert!(e.shift.x < -1.0 && e.alpha < 1.0 && e.sigma > 0.0, "从左边由虚到实地滑出");
        assert!(a.entering(&cfg, 16.0, 5.0).is_none() && !a.sliding(5.0));
        assert!(near(a.hop(1, bar(10.0, 10.0, 20.0), 5.0), bar(10.0, 10.0, 20.0)));

        // 点了另一个框：同一次点击里这个失焦、那个聚焦
        release(1, 6.0);
        let mut b = Caret::new();
        b.arrive(2, 6.0);
        assert!(b.enter.is_none());
        let to = bar(110.0, 210.0, 30.0);
        assert!(near(b.hop(2, to, 6.0), bar(10.0, 10.0, 20.0)), "从上一个框的光标那里出发");
        let mid = b.hop(2, to, 6.1);
        assert!(mid.x.0 > 10.0 && mid.x.0 < 110.0 && mid.height.0 > 20.0 && mid.height.0 < 30.0, "{mid:?}");
        assert!(b.sliding(6.1));
        assert!(near(b.hop(2, to, 8.0), to) && !b.sliding(8.0));

        // 失焦以后隔了一阵才点进来：重新滑出
        release(2, 8.0);
        let mut c = Caret::new();
        c.arrive(3, 9.0);
        assert!(c.from.is_none() && c.enter.is_some());
    }
}
