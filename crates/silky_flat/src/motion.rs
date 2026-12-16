//! 一个节点身上正在动的东西。都是按时间求值的闭式：值只取决于此刻离起点多久，帧来得早晚只影响采样；
//! 中途改目标时速度接得上（见 silky_flat 的 ease.rs）

use std::rc::Rc;

use crate::fx::{ease_in_out, ease_out, mix_color, Fade};
use crate::spring::{smooth_or_critical, Spring};
use crate::*;
use smallvec::SmallVec;

use crate::style::{Moves, Type};
use crate::text::Shaped;
use crate::text_fx::{haze, TextWave, WordPose};

/// 换字：新字在旧字开始离开后多久开始升起，每个字升起的时长，第一个字到最后一个字的错开，旧字离开的时长与错开
const ENTER_DELAY: f32 = 0.05;
const ENTER_DUR: f32 = 0.42;
const RISE_DUR: f32 = 0.36;
const ENTER_SPREAD: f32 = 0.14;
const LEAVE_DUR: f32 = 0.24;
const LEAVE_SPREAD: f32 = 0.08;
/// 升起、飘走的距离与最糊时的 σ（以字号为单位）
const RISE_EM: f32 = 0.42;
const LEAVE_EM: f32 = 0.32;
const BLUR_EM: f32 = 0.14;
/// 换字时字的散开：旧字飘走时从中间往两边散开、新字升起时从两边收回中间（以字号为单位）；起步时缩小的比例
const FAN_EM: f32 = 0.03;
const LEAVE_SHRINK: f32 = 0.05;
const ENTER_SHRINK: f32 = 0.04;
/// 换字时框的大小从旧的过去的时长
const SIZE_DUR: f32 = 0.36;
/// 换颜色的字（Ui::swap_recolor）每个字升起、飘走得慢几倍：字没变，动作要看得出来
const RECOLOR_SLOW: f32 = 1.8;
/// 同时在退场的旧字最多几段
const MAX_LEAVING: usize = 2;
/// 流光扫过一遍的周期、亮带半宽（占全宽的比例），亮起、熄灭的时长
const SHIMMER_PERIOD: f32 = 1.6;
const SHIMMER_HALF: f32 = 0.28;
const SHIMMER_IN: f32 = 0.25;
const SHIMMER_OUT: f32 = 0.45;
/// 流光把字色在 OKLab 里提亮多少（色度不动：红字扫过的是亮一点点的红，不往白混）
const SHIMMER_LIFT: f32 = 0.04;
/// 光带以外最多减去原字色三成的不透明度，启停跟着流光一起淡入淡出。
pub(crate) const SHIMMER_DIM: f32 = 0.30;
/// 光晕泛开一次的周期、最大时比圆点大出的直径
pub(crate) const PULSE_PERIOD: f64 = 1.3;
pub(crate) const PULSE_GROW: f32 = 11.0;
/// 图标转一圈的弹簧、连着转时的转速（圈 / 秒）
const SPIN_OMEGA: f32 = 9.0;
const SPIN_SPEED: f32 = 1.3;

/// 一个节点此刻看上去的外观（颜色都解出来了）
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Look {
    pub fill: Hsl,
    pub fill2: Hsl,
    pub stroke: Hsl,
    pub opacity: f32,
    /// 字、图标的颜色
    pub ink: Hsl,
}

impl Look {
    pub fn mix(&self, to: &Look, k: f32) -> Look {
        if k >= 1.0 {
            return *to;
        }
        Look {
            fill: mix_color(self.fill, to.fill, k),
            fill2: mix_color(self.fill2, to.fill2, k),
            stroke: mix_color(self.stroke, to.stroke, k),
            opacity: self.opacity + (to.opacity - self.opacity) * k,
            ink: mix_color(self.ink, to.ink, k),
        }
    }
}

/// 外观从哪变到哪：k 是从 from（0）到 to（1）的进度
#[derive(Clone, Copy)]
pub(crate) struct Turn {
    pub from: Look,
    pub to: Look,
    k: Track,
}

impl Turn {
    /// 外观换成 to（from 是此刻自己的样子，不含悬停、按下）。正在走的这一段起止就有 to（开关来回切、选中又取消）时
    /// 原路折回：进度接着此刻的速度与加速度（四次，见 ease.rs），时长按剩下的距离缩短；以前从此刻的样子重新起一段缓出，
    /// 速度当场换成设计的起步速度、方向一折，颜色像撞在墙上。走向第三种样子的没有一条线可接，从此刻的样子按设计起步
    pub fn toward(old: Option<&Turn>, from: Look, to: Look, now: f64, secs: f32, curve: Curve) -> Option<Self> {
        if let Some(t) = old.filter(|t| !t.done(now)) {
            let end = if to == t.from { Some(0.0) } else if to == t.to { Some(1.0) } else { None };
            if let Some(end) = end {
                let mut k = t.k;
                k.retarget(end, now, secs, 0.0, curve);
                return Some(Self { k, ..*t });
            }
        }
        (from != to).then(|| Self { from, to, k: Track::launch(0.0, 0.0, 1.0, now, secs, 0.0, curve) })
    }
    pub fn at(&self, now: f64) -> Look {
        // 折回时顺着惯性可能略过一点端点：颜色、不透明度不外推
        self.from.mix(&self.to, self.progress(now))
    }
    /// 此刻走到哪（0..1）
    pub fn progress(&self, now: f64) -> f32 {
        self.k.value(now).clamp(0.0, 1.0)
    }
    pub fn done(&self, now: f64) -> bool {
        self.k.done(now)
    }
}

/// 高度跟着内容伸缩
#[derive(Clone, Copy)]
pub(crate) struct Grow {
    pub track: Track,
    /// 弹簧伸缩的（样式写 springs）：不走 track
    pub spring: Option<Spring>,
    /// 里面还有在伸缩的：自己贴着内容，不再另起一段
    pub inner: bool,
}

/// 弹簧伸缩的高度差多少算到位（逻辑像素）
const SPRUNG: f32 = 0.25;

impl Grow {
    pub fn rest(h: f32) -> Self {
        Self { track: Track::rest(h), spring: None, inner: false }
    }
    pub fn toward(&mut self, to: f32, now: f64, m: &Moves) {
        if m.spring > 0.0 {
            if m.down_only && to > self.value(now) {
                *self = Self::rest(to);
                return;
            }
            // 按设置里的阶数，默认三阶：输入框连续回车、粘贴、输入法上屏时一行行长高，还在长就又换目标，
            // 二阶每换一次加速度跳一下。tune 接着此刻的位置、速度、加速度，设置改了下一次换目标就换过去
            // （见 spring::smooth_or_critical）
            let (damping, w) = smooth_or_critical(m.spring);
            let mut s = match self.spring {
                Some(s) if !self.done(now) => s,
                _ => Spring::rest(self.value(now), w, damping, SPRUNG),
            };
            s.tune(w, damping, now);
            s.aim(to, now);
            self.spring = Some(s);
        } else {
            if self.spring.is_some() {
                *self = Self { inner: self.inner, ..Self::rest(self.value(now)) };
            }
            self.track.redirect(to, now, m.grow, 0.0, m.grow_curve);
        }
    }
    pub fn target(&self) -> f32 {
        self.spring.map_or(self.track.target(), |s| s.goal())
    }
    pub fn value(&self, now: f64) -> f32 {
        match self.spring {
            Some(s) => s.value(now),
            None => self.track.value(now),
        }
    }
    /// 起止相同（刚出现、内容没变）就是落定的
    pub fn done(&self, now: f64) -> bool {
        match self.spring {
            Some(s) => s.settled(now),
            None => ((self.track.target() - self.track.origin()).abs() <= 0.5 && !self.track.launched_moving()) || self.track.done(now),
        }
    }
    pub fn same(&self, o: &Self) -> bool {
        self.track == o.track && self.spring == o.spring && self.inner == o.inner
    }
}

/// 换下来的一段旧字
pub(crate) struct Leaving {
    pub shaped: Rc<Shaped>,
    pub ty: &'static Type,
    /// 换下来时的颜色
    pub ink: Hsl,
    pub since: f64,
    /// 换下来时自己入场到了哪
    pub alpha: f32,
    /// 每个字飘走用的时长
    pub dur: f32,
    /// 换下来时怎么排的，飘走途中照旧（不跟着新字的折行、框宽重排，免得截断的字整段露出来冲出框）
    pub lay: Lay,
}

/// 一段字怎么排：按框宽收进去（Shaped::fit），或大小过渡途中按量尺寸时的可用宽度折行（Shaped::laid）
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Lay {
    Fit(f32),
    Wrap(Option<f32>),
}

/// 会过渡的文字
#[derive(Default)]
pub(crate) struct Swap {
    pub since: Option<f64>,
    pub old: SmallVec<[Leaving; MAX_LEAVING]>,
    /// 大小在从旧的过去
    pub resize: Option<Resize>,
    /// 上一次排出来的大小
    pub shown: Size<f32>,
    /// 上一次排的时候新字本来多大（大小过渡的终点）
    aim: Size<f32>,
    /// 大小在过渡时，排版这一次问过的宽度各得了什么
    pub asked: SmallVec<[Asked; 4]>,
    /// 大小在过渡时按多宽折行（见 pick）
    pub wrap: Option<f32>,
    /// 只换了颜色：每个字走得慢（见 RECOLOR_SLOW）
    slow: bool,
    /// 新字按加载波进来（全局的文字效果，见 text_fx.rs），不按换字的样子
    pub wave: Option<TextWave>,
    /// 上一次换字是什么时候（引擎替应用加的换字隔得太近就不再动，见 FX_BURST）
    pub changed: Option<f64>,
}

/// 大小在过渡的文字被问了一次多大
#[derive(Clone, Copy)]
pub(crate) struct Asked {
    /// 问的是多宽
    pub width: Option<f32>,
    pub size: Size<f32>,
    /// 字按多宽折行
    pub wrap: Option<f32>,
    /// 新字在这个宽度里本来多大
    pub natural: Size<f32>,
}

/// 换字时框的大小从旧的过去：宽、高各一条从 from（0）到新字的大小（1）的进度。
/// 新字多大要等排版来问时才知道，两条进度在头一次量的时候按换字那一刻框的速度、加速度起步（见 start）
#[derive(Clone, Copy)]
pub(crate) struct Resize {
    from: Size<f32>,
    at: f64,
    /// 换字那一刻框的宽、高在动的速度与加速度（px/s、px/s²）
    carry: [(f32, f32); 2],
    k: Option<[Track; 2]>,
}

impl Resize {
    fn new(from: Size<f32>, at: f64, carry: [(f32, f32); 2]) -> Self {
        Self { from, at, carry, k: None }
    }

    /// 走向 to 时两条进度怎么走。以前每次换字都从此刻的大小静止起一段 ease_in_out：计数、状态字连着变时，
    /// 框还在长就被拽停、再从 0 加速，一段一顿。这里起步接上此刻的速度和加速度（四次，见 ease.rs）；
    /// 走的距离太短（不到半个像素）的那一边换算不出进度的速度，静止起步
    fn ks(&self, to: Size<f32>) -> [Track; 2] {
        if let Some(k) = self.k {
            return k;
        }
        let spans = [to.width - self.from.width, to.height - self.from.height];
        std::array::from_fn(|i| {
            let (v, a) = if spans[i].abs() > 0.5 { (self.carry[i].0 / spans[i], self.carry[i].1 / spans[i]) } else { (0.0, 0.0) };
            Track::launch_with(0.0, v, a, 1.0, self.at, SIZE_DUR, 0.0, Curve::EASE_IN_OUT)
        })
    }

    /// 头一次量到新字多大：定下两条进度
    fn start(&mut self, to: Size<f32>) {
        self.k = Some(self.ks(to));
    }

    fn at(&self, to: Size<f32>, now: f64) -> Size<f32> {
        let [kx, ky] = self.ks(to);
        let f = self.from;
        Size::new((f.width + (to.width - f.width) * kx.value(now)).max(0.0), (f.height + (to.height - f.height) * ky.value(now)).max(0.0))
    }

    /// 走向 to 时此刻宽、高的速度与加速度
    fn motion(&self, to: Size<f32>, now: f64) -> [(f32, f32); 2] {
        let k = self.ks(to);
        let spans = [to.width - self.from.width, to.height - self.from.height];
        std::array::from_fn(|i| (spans[i] * k[i].velocity(now), spans[i] * k[i].acceleration(now)))
    }

    fn done(&self, now: f64) -> bool {
        self.k.map_or((now - self.at) as f32 >= SIZE_DUR, |k| k.iter().all(|k| k.done(now)))
    }
}

/// 一个字此刻的样子（见 WordPose）。None 为看不见
pub(crate) type GlyphPose = Option<WordPose>;

impl Swap {
    /// 每个字升起、飘走用的时长
    fn durs(&self) -> (f32, f32) {
        if self.slow { (ENTER_DUR * RECOLOR_SLOW, LEAVE_DUR * RECOLOR_SLOW) } else { (ENTER_DUR, LEAVE_DUR) }
    }

    fn entering(&self, now: f64) -> bool {
        let span = self.wave.map_or(ENTER_DELAY + ENTER_SPREAD + self.durs().0, |w| w.span());
        self.since.is_some_and(|s| ((now - s) as f32) < span)
    }

    /// 此刻整体入场的程度（取中间那个字；加载波取头一个）
    fn alpha(&self, now: f64) -> f32 {
        match (self.since, self.wave) {
            (None, _) => 1.0,
            (Some(s), Some(w)) => w.pose((now - s) as f32, 0.0, 1.0).alpha,
            (Some(s), None) => ease_out(enter_k(now, s, 0.5, self.durs().0)),
        }
    }

    /// 重新露出来（滚进视口的条目入场、新出现）：at 起新字从头入场，wave 有值时按加载波，否则按换字的样子升起。at 可以在将来（排在入场的波里）
    pub fn reload(&mut self, at: f64, wave: Option<TextWave>) {
        self.old.clear();
        self.since = Some(at);
        self.wave = wave;
    }

    pub fn settle(&mut self, now: f64) {
        self.old.retain(|o| ((now - o.since) as f32) < LEAVE_SPREAD + o.dur);
        if self.resize.is_some_and(|r| r.done(now)) {
            self.resize = None;
        }
        if !self.entering(now) {
            self.since = None;
        }
    }

    pub fn moving(&self, now: f64) -> bool {
        !self.old.is_empty() || self.resize.is_some() || self.entering(now)
    }

    /// 换上新字：old 是换下来的。slow：只换了颜色（Ui::swap_recolor），每个字走得慢
    pub fn change(&mut self, shaped: Rc<Shaped>, ty: &'static Type, ink: Hsl, now: f64, slow: bool) {
        self.settle(now);
        let alpha = self.alpha(now);
        self.slow = slow;
        (self.wave, self.changed) = (None, Some(now));
        let dur = self.durs().1;
        // 空的、还没露出来的字不必退场；正在退场的接着飘完，最早的那段让位
        if !shaped.text.trim().is_empty() && alpha > 0.02 {
            if self.old.len() >= MAX_LEAVING {
                self.old.remove(0);
            }
            let lay = if self.resize.is_some() { Lay::Wrap(self.wrap) } else { Lay::Fit(self.shown.width) };
            self.old.push(Leaving { shaped, ty, ink, since: now, alpha, dur, lay });
        }
        self.since = Some(now);
        self.asked.clear();
        if self.shown.width > 0.0 {
            // 上一段还没量过（同一帧里连换两次）就不知道它往哪走，静止起步
            let carry = self.resize.filter(|r| r.k.is_some()).map_or([(0.0, 0.0); 2], |r| r.motion(self.aim, now));
            self.resize = Some(Resize::new(self.shown, now, carry));
        }
    }

    /// 在给的宽度里此刻占多大：natural 是新字在这个宽度里的大小
    pub fn measure(&mut self, width: Option<f32>, natural: impl FnOnce() -> Size<f32>, now: f64) -> Size<f32> {
        if self.resize.is_none() {
            return natural();
        }
        let same = |a: Option<f32>, b: Option<f32>| match (a, b) {
            (Some(a), Some(b)) => (a - b).abs() < 0.5,
            (a, b) => a == b,
        };
        if let Some(m) = self.asked.iter().find(|m| same(m.width, width)) {
            return m.size;
        }
        let natural = natural();
        if let Some(r) = &mut self.resize {
            r.start(natural);
        }
        let size = self.size(natural, now);
        // 按内容收缩的父元素会拿刚报上去的过渡宽度再问一次：那是自己报的宽度，按它折行的话新字在途中被折成两行
        if !width.is_some_and(|w| (w - size.width).abs() < 0.5) {
            self.asked.push(Asked { width: Some(size.width), size, wrap: width, natural });
        }
        self.asked.push(Asked { width, size, wrap: width, natural });
        size
    }

    /// 排好了、占 shown：过渡途中框比新字窄，字按量尺寸时那个可用宽度折行，不按此刻的框。
    /// 都对不上时（折了行的字，框是父元素给的宽度，比最宽的那行宽）取按不比框窄的宽度排的、最接近框的。
    /// 框比报上去的窄（父元素压窄了，如省略号截断的标题）的不算：按它折行的话截断的字整段露出来冲出框，只好按框折
    pub fn settled(&mut self, shown: Size<f32>) {
        self.shown = shown;
        let w = shown.width;
        let found = self
            .asked
            .iter()
            .filter(|m| (m.size.width - w).abs() < 0.5)
            .min_by(|a, b| (a.size.height - shown.height).abs().total_cmp(&(b.size.height - shown.height).abs()))
            .or_else(|| {
                self.asked
                    .iter()
                    .filter(|m| m.width.is_none_or(|x| x >= w - 0.5) && m.size.width <= w + 0.5)
                    .min_by(|a, b| a.width.unwrap_or(f32::INFINITY).total_cmp(&b.width.unwrap_or(f32::INFINITY)))
            });
        self.wrap = found.map_or(Some(w), |m| m.wrap);
        self.aim = found.map_or(shown, |m| m.natural);
    }

    /// 此刻占多大：natural 是新字的大小
    pub fn size(&self, natural: Size<f32>, now: f64) -> Size<f32> {
        self.resize.map_or(natural, |r| r.at(natural, now))
    }

    /// 新字里在全宽 f 处的一个字；order 是它按阅读顺序排在第几个字号宽（加载波用）
    pub fn enter_pose(&self, now: f64, f: f32, order: f32, fs: f32) -> GlyphPose {
        let Some(since) = self.since else { return Some(WordPose::REST) };
        if let Some(w) = self.wave {
            let p = w.pose((now - since) as f32, order, fs);
            return (p.alpha > 0.0).then_some(p);
        }
        let t = enter_k(now, since, f, self.durs().0);
        // 上升用 360ms，最后 60ms 只收模糊。换色慢放时两段同比拉长。
        let m = (t * ENTER_DUR / RISE_DUR).min(1.0);
        let e = ease_out(m);
        // 仍在移动时给模糊留一点余量，最后一小段平滑退掉，避免清晰笔画在亚像素间拖尾。
        let dy = RISE_EM * (1.0 - e) * fs;
        let tail = (0.4 + dy * 0.1) * (1.0 - ease_in_out(((t - 0.74) / 0.26).clamp(0.0, 1.0)));
        Some(WordPose {
            dx: (0.5 - f) * FAN_EM * fs * (1.0 - e),
            dy,
            scale: 1.0 - ENTER_SHRINK * (1.0 - e),
            alpha: ease_out((t / 0.7).min(1.0)),
            sigma: haze(BLUR_EM * fs, t).max(tail.min(BLUR_EM * fs)),
        })
    }
}

impl Leaving {
    pub fn pose(&self, now: f64, f: f32, fs: f32) -> GlyphPose {
        let k = (((now - self.since) as f32 - LEAVE_SPREAD * f) / self.dur).clamp(0.0, 1.0);
        let e = ease_in_out(k);
        (e < 1.0).then(|| WordPose {
            dx: (f - 0.5) * FAN_EM * fs * e,
            dy: -LEAVE_EM * e * fs,
            scale: 1.0 - LEAVE_SHRINK * e,
            alpha: self.alpha * (1.0 - e),
            sigma: haze(BLUR_EM * fs, 1.0 - k),
        })
    }
}

fn enter_k(now: f64, since: f64, f: f32, dur: f32) -> f32 {
    (((now - since) as f32 - ENTER_DELAY - ENTER_SPREAD * f) / dur).clamp(0.0, 1.0)
}

/// 流光
#[derive(Clone, Copy)]
pub(crate) struct Shimmer {
    pub since: f64,
    pub shine: Track,
}

impl Shimmer {
    pub fn new(now: f64) -> Self {
        Self { since: now, shine: Track::rest(0.0) }
    }

    pub fn turn(&mut self, on: bool, now: f64) {
        let to = f32::from(u8::from(on));
        if self.shine.target() != to {
            let (secs, curve) = if on { (SHIMMER_IN, Curve::EASE_OUT) } else { (SHIMMER_OUT, Curve::EASE_IN_OUT) };
            self.shine.retarget(to, now, secs, 0.0, curve);
        }
    }

    /// 此刻的强度，亮带的中心与半宽（占全宽的比例）
    pub fn at(&self, now: f64) -> (f32, f32, f32) {
        let c = (((now - self.since) / f64::from(SHIMMER_PERIOD)).fract()) as f32 * (1.0 + 4.0 * SHIMMER_HALF) - 2.0 * SHIMMER_HALF;
        (self.shine.value(now), c, SHIMMER_HALF)
    }

    pub fn over(&self, now: f64) -> bool {
        self.shine.target() == 0.0 && self.shine.done(now)
    }
}

/// 流光扫到时字变成的颜色：字色本身提亮
pub(crate) fn lift(c: Hsl) -> Hsl {
    let mut o = crate::color::Oklab::from(Srgba::from(c));
    o.l = (o.l + SHIMMER_LIFT).min(1.0);
    Hsl { a: 1.0, ..Srgba::from(o).into() }
}

/// 与 shaders.wgsl 的 inked 一致，亮带中心恢复原有不透明度。
pub(crate) fn shimmer_color(c: Hsl, k: f32, weight: f32) -> Hsl {
    mix_color(c, Hsl { a: c.a, ..lift(c) }, k * weight).mul_alpha(1.0 - SHIMMER_DIM * k * (1.0 - weight))
}

/// 亮带在 x 处的强弱（同 silky_flat 的 band_weight）
pub(crate) fn band(x: f32, center: f32, half: f32) -> f32 {
    let u = 1.0 - ((x - center).abs() / half.max(1e-6)).min(1.0);
    u * u * (3.0 - 2.0 * u)
}

/// 转着的图标：点一下至少转满一圈，忙着的时候匀速转，停下时减速停回原来的朝向
#[derive(Clone, Copy, Default)]
pub(crate) struct Spin {
    pub turns: f32,
    v: f32,
    target: f32,
    last: f64,
    busy: bool,
}

impl Spin {
    pub fn set(&mut self, busy: bool, now: f64) {
        if busy && !self.busy {
            self.kick(now);
        }
        self.busy = busy;
    }

    /// 至少转满一圈
    pub fn kick(&mut self, now: f64) {
        if self.still() {
            self.last = now;
        }
        let at_least = (self.turns.max(self.target) + 1e-3).floor() + 1.0;
        self.target = self.target.max(at_least);
    }

    pub fn step(&mut self, now: f64) {
        let dt = ((now - self.last) as f32).clamp(0.0, 0.05);
        self.last = now;
        self.target = if self.busy { self.target.max(self.turns) + SPIN_SPEED * dt } else { (self.target - 1e-3).ceil() };
        let (x, v) = crate::spring::respond(self.turns - self.target, self.v, SPIN_OMEGA, 1.0, dt);
        (self.turns, self.v) = (self.target + x, v);
        if !self.busy && (self.turns - self.target).abs() < 1e-3 && self.v.abs() < 1e-2 {
            (self.turns, self.target, self.v) = (0.0, 0.0, 0.0);
        }
    }

    pub fn still(&self) -> bool {
        !self.busy && self.turns == 0.0 && self.v == 0.0 && self.target == 0.0
    }
}

/// 滚进视口时的入场
#[derive(Clone, Copy)]
pub(crate) struct Entrance {
    pub alpha: Track,
    pub dy: Track,
    /// 已经入场（或在等、正在入场），完全滚出视口时复位
    pub shown: bool,
    /// 开始入场的时刻（含延迟）：后露出来的排在它后面
    pub at: f64,
}

impl Entrance {
    pub const HIDDEN: Self = Self { alpha: Track::rest(0.0), dy: Track::rest(0.0), shown: false, at: 0.0 };

    pub fn done(&self, now: f64) -> bool {
        self.alpha.done(now) && self.dy.done(now)
    }
}

/// 一个节点身上正在动的
#[derive(Default)]
pub(crate) struct Live {
    pub turn: Option<Turn>,
    pub hover: Option<Fade>,
    pub press: Option<Fade>,
    /// 挪开的 x、y，少了多少不透明度
    pub shift: Option<[Track; 3]>,
    pub glide: Option<(Track, Track)>,
    /// 出现的时刻（含延迟）
    pub born: Option<(f64, f32)>,
    pub grow: Option<Grow>,
    pub swap: Option<Box<Swap>>,
    pub shimmer: Option<Shimmer>,
    pub spin: Option<Spin>,
    /// 图标转到哪个角度（圈）
    pub tilt: Option<Track>,
    pub entry: Option<Entrance>,
    /// 跟着整块一起出现的（见 Moves::quiet）
    pub quiet: bool,
    /// 横向撞向终点（见 Moves::hits），代替 shift 的 x
    pub hit: Option<ShiftHit>,
}

/// 横向撞向终点（Moves::hits）：照 slide 的时长曲线走，只是范围变大、撞上那头折回（见 reflect::Reflect）
pub(crate) type ShiftHit = crate::reflect::Reflect<Track>;

#[cfg(test)]
mod tests {
    use super::*;

    /// 中途折回：进度接着此刻的速度走，起止不换。比设计的起步慢时按比例补一点设计的冲量（见 Curve::launched），
    /// 所以那一刻不是逐位相等，而是顺着原来的方向先减速再折回；以前当场换成反方向的设计起步速度
    #[test]
    fn turn_reverses_along_its_motion() {
        let look = |opacity: f32| Look { fill: Hsl::default(), fill2: Hsl::default(), stroke: Hsl::default(), opacity, ink: Hsl::default() };
        let (a, b) = (look(0.0), look(1.0));
        let go = Turn::toward(None, a, b, 0.0, 0.3, Curve::EASE_OUT).unwrap();
        let (t, h) = (0.1, 1e-4);
        let back = Turn::toward(Some(&go), go.at(t), a, t, 0.3, Curve::EASE_OUT).unwrap();
        assert_eq!((back.from, back.to), (a, b), "原路折回，起止不换");
        let before = (go.at(t).opacity - go.at(t - h).opacity) / h as f32;
        let after = (back.at(t + h).opacity - back.at(t).opacity) / h as f32;
        let fresh = Turn::toward(None, go.at(t), a, t, 0.3 * go.at(t).opacity, Curve::EASE_OUT).unwrap();
        let snapped = (fresh.at(t + h).opacity - fresh.at(t).opacity) / h as f32;
        assert!(before > 1.0 && after > 0.0 && after < before, "顺着原来的方向减速：{before} → {after}");
        assert!(snapped < -1.0, "从静止重新起步的会当场反向：{snapped}");
        assert!(back.at(t + 0.3).opacity == 0.0 && back.done(t + 0.3));
        // 走向第三种样子：从此刻的样子起步
        let c = look(0.5);
        let other = Turn::toward(Some(&go), go.at(t), c, t, 0.3, Curve::EASE_OUT).unwrap();
        assert_eq!((other.from, other.to), (go.at(t), c));
    }

    /// 框还在变大时又换字：大小的速度接得上
    #[test]
    fn resize_carries_velocity_into_the_next_change() {
        let (from, to, to2) = (Size::new(100.0, 20.0), Size::new(200.0, 40.0), Size::new(320.0, 40.0));
        let mut r = Resize::new(from, 0.0, [(0.0, 0.0); 2]);
        r.start(to);
        let (t, h) = (0.1, 1e-4);
        let mut next = Resize::new(r.at(to, t), t, r.motion(to, t));
        next.start(to2);
        let before = (r.at(to, t).width - r.at(to, t - h).width) / h as f32;
        let after = (next.at(to2, t + h).width - next.at(to2, t).width) / h as f32;
        assert!(before > 100.0 && (after - before).abs() < 0.02 * before, "{before} → {after}");
        assert_eq!(next.at(to2, t + f64::from(SIZE_DUR)), to2);
        assert!(next.done(t + f64::from(SIZE_DUR)));
    }

    /// 换字时框被父元素压得比字窄（省略号截断的标题）：按框折行，不按不限宽排得整段冲出框；
    /// 框真是报上去的过渡大小（变长途中）时照旧按量尺寸的可用宽度折行
    #[test]
    fn squeezed_swap_wraps_at_the_box() {
        let mut s = Swap::default();
        s.asked.push(Asked { width: None, size: Size::new(300.0, 20.0), wrap: None, natural: Size::new(300.0, 20.0) });
        s.settled(Size::new(120.0, 20.0));
        assert_eq!(s.wrap, Some(120.0));
        s.settled(Size::new(300.0, 20.0));
        assert_eq!(s.wrap, None);
    }

    #[test]
    fn shimmer_preserves_source_alpha_at_peak_and_when_off() {
        let c = Hsl { a: 0.6, ..Hsl::default() };
        assert_eq!(shimmer_color(c, 0.0, 0.5), c);
        assert!((shimmer_color(c, 1.0, 0.0).a - 0.42).abs() < 1e-6);
        assert!((shimmer_color(c, 0.5, 0.0).a - 0.51).abs() < 1e-6);
        assert!((shimmer_color(c, 1.0, 1.0).a - c.a).abs() < 1e-6);
    }

    #[test]
    fn swap_rise_moves_past_126ms_without_overshoot() {
        let mut s = Swap::default();
        s.reload(0.0, None);
        let pose = |ms: f64| s.enter_pose(0.05 + ms / 1000.0, 0.0, 0.0, 16.0).unwrap();
        assert!(pose(126.0).dy > 1.5);
        assert!(pose(360.0).dy < 0.001);
        for i in 0..420 {
            let (a, b) = (pose(i as f64), pose((i + 1) as f64));
            assert!(a.dy >= b.dy && a.scale <= b.scale && b.scale <= 1.0 && a.sigma >= b.sigma);
        }
    }

    /// 笔画变清楚时，剩余位移与缩放不足 0.05 像素。
    #[test]
    fn swap_rise_settles_before_the_haze_clears() {
        for fs in [12.0, 16.0, 32.0] {
            let mut s = Swap::default();
            s.reload(0.0, None);
            for i in 0..=800 {
                let Some(p) = s.enter_pose(f64::from(i) / 1000.0, 0.5, 0.0, fs) else { continue };
                if p.sigma < 0.4 {
                    assert!(p.dx.abs() < 0.05 && p.dy.abs() < 0.05 && (p.scale - 1.0).abs() * fs < 0.05, "{fs}px {i}ms: {p:?}");
                }
            }
        }
    }
}
