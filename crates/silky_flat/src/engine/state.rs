//! 引擎的状态：Engine 本体、列表记忆、各种动画的小结构与常量；构造与读取、设置的接口。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::flat::*;
use crate::*;
use smallvec::SmallVec;

use crate::field::Show;
use crate::frame::*;
use crate::frame::Frame;
use crate::motion::*;
use crate::reflect::{Aim, Motion, Reflect};
use crate::paints::{self, Paints};
use crate::slots::{Acc, Slots};
use crate::solve::*;
use crate::style::*;
use crate::text::TextEngine;
use crate::FastMap;
use crate::geometry::round_edge;

/// 列表的高度：估的，量过的换成真的
pub(crate) struct ListMem {
    heights: Vec<f32>,
    tree: Vec<f32>,
}

impl ListMem {
    pub fn new(n: usize, est: f32) -> Self {
        let mut tree = vec![0.0; n + 1];
        for i in 1..=n {
            tree[i] += est;
            let j = i + (i & i.wrapping_neg());
            if j <= n {
                tree[j] += tree[i];
            }
        }
        Self { heights: vec![est; n], tree }
    }
    pub fn len(&self) -> usize {
        self.heights.len()
    }
    /// 前 n 行的高度之和
    pub fn sum(&self, n: usize) -> f32 {
        let (mut i, mut s) = (n, 0.0);
        while i > 0 {
            s += self.tree[i];
            i &= i - 1;
        }
        s
    }
    pub(super) fn set(&mut self, i: usize, h: f32) -> bool {
        let d = h - self.heights[i];
        if d.abs() < 1e-3 {
            return false;
        }
        self.heights[i] = h;
        let mut k = i + 1;
        while k < self.tree.len() {
            self.tree[k] += d;
            k += k & k.wrapping_neg();
        }
        true
    }
    /// 高度 y 处是第几行
    pub fn at(&self, y: f32) -> usize {
        let (mut pos, mut left, mut step) = (0usize, y, self.tree.len().next_power_of_two() / 2);
        while step > 0 {
            let next = pos + step;
            if next < self.tree.len() && self.tree[next] <= left {
                pos = next;
                left -= self.tree[next];
            }
            step /= 2;
        }
        pos.min(self.heights.len())
    }
}

/// 写表时读得到的、跨帧留着的
#[derive(Default)]
pub(crate) struct Memory {
    pub size: FastMap<u64, [f32; 2]>,
    pub lists: FastMap<u64, ListMem>,
    pub scroll: FastMap<u64, [f32; 2]>,
    /// 展开着、或正在收起的折叠块
    pub folding: FastMap<u64, bool>,
    pub(super) palette: Vec<Hsl>,
    /// 应用的调色板有几种颜色，往后是这一帧才定的
    base: usize,
    inks: FastMap<[u32; 4], u16>,
    /// 应用的各种字体（同 TextEngine::fonts）
    pub fonts: Vec<Str>,
    /// 输入行的显示状态（按 Edit 的编号）
    pub edits: FastMap<u64, Rc<RefCell<Show>>>,
    /// 正在编辑的；窗口在前台、焦点在这一块里
    pub focus: Option<u64>,
    pub active: bool,
    pub now: f64,
}

impl Memory {
    pub fn color(&self, i: Ink) -> Hsl {
        paints::color(&self.palette, i)
    }
    pub fn ink(&mut self, c: Hsl) -> Ink {
        let key = [c.h, c.s, c.l, c.a].map(f32::to_bits);
        if let Some(&i) = self.inks.get(&key) {
            return Ink(i);
        }
        if self.palette.is_empty() {
            self.palette.push(Hsl::default());
        }
        let Ok(i) = u16::try_from(self.palette.len()) else { return Ink::NONE };
        self.palette.push(c);
        self.inks.insert(key, i);
        Ink(i)
    }
}

/// 退场的一段：行留着，播完再放掉；同一个 id 回来就接着它的槽
pub(super) struct Ghost {
    pub(super) rows: Vec<Row>,
    pub(super) slots: Vec<u32>,
    /// 开始退场时各节点的不透明度
    pub(super) from: Vec<f32>,
    pub(super) start: f64,
    pub(super) secs: f32,
    pub(super) insts: Vec<FlatInst>,
    /// 外面的裁切区停在那一刻的样子（0 没有）
    pub(super) clip: u32,
}

/// 时间走到现在，还要做什么
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Tick {
    /// 还在动，要下一帧
    pub more: bool,
    /// 大小变了，要重新排
    pub solve: bool,
    /// 视图要重写一遍（收起的折叠块收完了）
    pub rewrite: bool,
}

/// 鼠标动了之后要做的
pub struct Hit<A: 'static> {
    pub fires: SmallVec<[Fire<A>; 2]>,
    /// 外观变了，要出一帧
    pub changed: bool,
    pub cursor: CursorKind,
}

/// 裁在哪：硬裁切，上下的渐隐（窗口坐标：上缘从透明到不透明、下缘从不透明到透明）
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Cut {
    pub bounds: Rect<Px>,
    pub edge: [Px; 4],
}

/// 画的时候的一段：平表的一段图元，或要另外画的一行（自定义绘制、内嵌的平表、逐帧画的字）
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Insts(std::ops::Range<u32>),
    Draw(u32),
    Embedded(u32),
    /// 模糊着的字
    Blurred(u32),
    /// 正在换的字
    Swap(u32),
    /// 还没落定的逐字入场的字
    Prose(u32),
}

/// 一点都看不见的一片：哪几行，图元在哪一段
pub(super) struct Unseen {
    pub(super) rows: [u32; 2],
    pub(super) insts: (u32, u32),
}

/// 移动亮条追着目标走的弹簧，按时间求值。亮度是临界阻尼；位置跟着设置里选的阶数（glide）：
/// 光标一行行划过去时目标一格格跳，二阶在每次换目标时加速度跳 ω²·行高，亮条一顿一顿地往前蹿，三阶的加速度连续（见 spring::smooth_or_critical）
#[derive(Clone, Copy, Default)]
pub(super) struct Chase {
    pub(super) to: f32,
    x: f32,
    v: f32,
    a: f32,
    at: f64,
    /// 这一段是三阶（换目标时定下，ω 乘 SMOOTH_RATIO）
    third: bool,
}

impl Chase {
    /// 此刻相对目标的位移、速度、加速度
    fn state(&self, now: f64, w: f32) -> (f32, f32, f32) {
        let t = (now - self.at).max(0.0) as f32;
        if self.third {
            return crate::spring::respond3(self.x, self.v, self.a, w * crate::spring::SMOOTH_RATIO, t);
        }
        let c = self.v + w * self.x;
        let e = (-w * t).exp();
        ((self.x + c * t) * e, (self.v - w * c * t) * e, w * (w * c * t - c - self.v) * e)
    }
    pub(super) fn eval(&self, now: f64, w: f32) -> (f32, f32) {
        let (x, v, _) = self.state(now, w);
        (x + self.to, v)
    }
    fn retarget(&mut self, to: f32, now: f64, w: f32, third: bool) {
        if to != self.to {
            let (x, v, a) = self.state(now, w);
            *self = Self { to, x: x + self.to - to, v, a, at: now, third };
        }
    }
    /// 临界阻尼地换目标（亮度）
    pub(super) fn aim(&mut self, to: f32, now: f64, w: f32) {
        self.retarget(to, now, w, false);
    }
    /// 按设置里的阶数换目标（位置、大小）：位置、速度、加速度都接着走
    pub(super) fn glide(&mut self, to: f32, now: f64, w: f32) {
        self.retarget(to, now, w, crate::spring::third_order());
    }
    pub(super) fn snap(&mut self, to: f32) {
        *self = Self { to, ..Self::default() };
    }
    /// 同一条运动换到挪开 d 的坐标里（交接给别的框的条，见 Rest::link）
    pub(super) fn shifted(self, d: f32) -> Self {
        Self { to: self.to + d, ..self }
    }
    /// 上次换目标的时刻
    pub(super) fn since(&self) -> f64 {
        self.at
    }
    /// 位置的单位换了 k 倍（设备像素比变了）：终点与此刻的位移、速度、加速度一起乘，走的还是同一条曲线
    pub(super) fn rescale(&mut self, k: f32) {
        (self.to, self.x, self.v, self.a) = (self.to * k, self.x * k, self.v * k, self.a * k);
    }
    /// 此刻在 x、速度 v，朝 to 去（撞墙回弹途中换到别处时接手）
    pub(super) fn launch(&mut self, to: f32, x: f32, v: f32, now: f64) {
        *self = Self { to, x: x - to, v, a: 0.0, at: now, third: false };
    }
    pub(super) fn done(&self, now: f64, w: f32, eps: f32) -> bool {
        if self.x == 0.0 && self.v == 0.0 && self.a == 0.0 {
            return true;
        }
        let (x, v, a) = self.state(now, w);
        x.abs() < eps && v.abs() < eps * w && a.abs() < eps * w * w
    }
    /// 此刻的值，停稳了就是终点
    pub(super) fn value(&self, now: f64, w: f32, eps: f32) -> f32 {
        if self.done(now, w, eps) { self.to } else { self.eval(now, w).0 }
    }
}

/// 一条移动亮条：此刻在哪（相对栏的左上角）、多大、多圆、多亮
#[derive(Clone, Default)]
pub(super) struct Bar {
    pub(super) rect: [Chase; 5],
    pub(super) vis: Chase,
    /// 点下去的时刻与位置（相对栏）：绕自身中心缩一下再弹回
    pub(super) press: Option<(f64, Point<f32>)>,
    pub(super) seen: bool,
    /// 上次停在第几个按钮上（见 Ui::bar）
    pub(super) chosen: u64,
    /// 指着的按钮的槽（加一）
    pub(super) cell: u32,
    /// 上次的 Rest::snap、kicks
    pub(super) snap: f32,
    pub(super) kicks: u64,
    /// 这一帧要摆：上次摆的时候还在动、看过一遍
    pub(super) live: bool,
    /// 上次看的时候光标在栏里
    pub(super) over: bool,
    /// 撞向栏的一头（见 Rest::hits）：横向由它管，rect[0] 停在终点
    pub(super) hit: Option<Reflect<Glide>>,
    /// 交接途中跟着走（见 Rest::link）：照着这个槽的条此刻的样子画，它停稳了就收起
    pub(super) relay: Option<u32>,
    /// 交接途中：不裁在自己的框里，同一次交接的几条各画一段（裁在 cut 里，见 flight_span），连起来飞过空隙
    pub(super) flying: bool,
    /// 自己的裁切区（交接途中用，头一次要时才占，槽放掉时还回去）
    pub(super) cut: u32,
    /// 交接途中先藏着：外面套着它的框里跟着走的那条替它画（见 relay_bars）
    pub(super) veil: bool,
    /// 光标离开后在原处亮到这一刻再淡出（见 LINK_HOLD），0 为没在等
    pub(super) hold: f64,
    /// 抽屉式出现、离开途中（见 Rest::drawer）：条不压扁，整条照 full 那么高画，裁在 rect 里的高那一段里
    pub(super) slide: Slide,
    /// 抽屉途中整条画多高（设备像素）
    pub(super) full: f32,
    /// 交接时从上一条此刻的投影过渡到领头的样式。
    pub(super) shadow: Option<Rc<BarShadowTurn>>,
}

pub(super) struct BarShadowTurn {
    pub(super) from: SmallVec<[FlatPaint; 2]>,
    pub(super) start: f64,
}

impl BarShadowTurn {
    const SECS: f64 = 0.36;

    pub(super) fn done(&self, now: f64) -> bool {
        now >= self.start + Self::SECS
    }

    pub(super) fn paint(&self, index: usize, to: Option<FlatPaint>, now: f64) -> Option<FlatPaint> {
        if self.done(now) {
            return to;
        }
        let from = self.from.get(index).copied();
        let clear = |mut p: FlatPaint| {
            p.fill[3] = 0.0;
            p
        };
        let (a, b) = (from.or_else(|| to.map(clear))?, to.or_else(|| from.map(clear))?);
        if now <= self.start {
            return Some(a);
        }
        let t = crate::rise::smootherstep(((now - self.start) / Self::SECS) as f32);
        let lerp = |x: f32, y: f32| x + (y - x) * t;
        let alpha = lerp(a.fill[3], b.fill[3]);
        let rgb = |i| {
            if alpha > 0.0 { lerp(a.fill[i] * a.fill[3], b.fill[i] * b.fill[3]) / alpha } else { 0.0 }
        };
        Some(FlatPaint {
            fill: [rgb(0), rgb(1), rgb(2), alpha],
            fill2: std::array::from_fn(|i| lerp(a.fill2[i], b.fill2[i])),
            border: [lerp(a.border[0], b.border[0]), 0.0, 0.0, 0.0],
            ..b
        })
    }
}

/// 抽屉式出现、离开（见 Bar::slide）。高变的那一段（rect 的位置、高）是露出来的窗口，条本身不压扁（玻璃的条压扁了整条都在倒角里，一闪一闪地亮）：
/// 出现时条的底边贴着窗口的底边，从窗口的顶边后面往下抽出来；离开时条的顶边贴着窗口的顶边，往下滑进窗口的底边后面
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Slide {
    #[default]
    Off,
    In,
    Out,
}

impl Bar {
    /// 抽屉（Rest::link 的入场、退场）变的那一边：高（rect 里第 3 个，它的位置是第 1 个）。入场顶边不动、从上往下抽出来，
    /// 退场底边不动、往下滑出去
    pub(super) const DRAWER: usize = 3;

    pub(super) fn presence(&self, now: f64, soft: bool) -> f32 {
        let alpha = self.vis.value(now, BAR_VIS, EPS_VIS).clamp(0.0, 1.0);
        if !soft {
            return alpha;
        }
        let shown = if self.slide == Slide::Off {
            alpha
        } else {
            let full = self.full.max(self.rect[Self::DRAWER].to);
            let height = self.rect[Self::DRAWER].value(now, BAR_OMEGA, EPS_PX);
            alpha * height / full.max(f32::EPSILON)
        };
        crate::rise::smootherstep(shown).clamp(0.0, 1.0)
    }

    pub(super) fn moving(&self, now: f64) -> bool {
        self.press.is_some()
            || self.shadow.as_ref().is_some_and(|s| !s.done(now))
            || now < self.hold
            || !self.vis.done(now, BAR_VIS, EPS_VIS)
            || self.rect.iter().any(|c| !c.done(now, BAR_OMEGA, EPS_PX))
            || self.hit.is_some_and(|h| !h.done(now))
    }

    /// 设备像素比变成 k 倍（页面缩放）：条的位置、大小、圆角存的是设备像素，跟着乘，不然停着的条还是原来那么大。
    /// 撞头的那一段不好按比例换，从此刻的位置、速度照普通的弹簧接着走
    pub(super) fn rescale(&mut self, k: f32, now: f64) {
        if let Some(h) = self.hit.take() {
            let (x, v, _) = h.at(now);
            self.rect[0].launch(self.rect[0].to, x, v, now);
        }
        self.rect.iter_mut().for_each(|c| c.rescale(k));
        if let Some((_, p)) = &mut self.press {
            *p = Point::new(p.x * k, p.y * k);
        }
        // 停着的条这一帧也要重新摆一次（见 bar_nodes）
        self.live = true;
    }

    /// 往下滑出去（Rest::drawer 的条离开时）：窗口的底边不动，顶边往下赶上去、高收到 0（两边同一条弹簧，底边一直停在原处），
    /// 条贴着窗口的顶边一起往下走（见 Slide）。已经在滑出的不再换目标
    pub(super) fn tuck(&mut self, now: f64) {
        let (at, size) = (Self::DRAWER - 2, Self::DRAWER);
        if self.rect[size].to != 0.0 {
            (self.slide, self.full) = (Slide::Out, self.rect[size].to);
            let end = self.rect[at].to + self.rect[size].to;
            self.rect[at].glide(end, now, BAR_OMEGA);
            self.rect[size].glide(0.0, now, BAR_OMEGA);
        }
    }
    /// 收起不画（交接给了别的条、滑出去了）：亮、高都归 0，再亮起时从 0 抽出来
    pub(super) fn hide(&mut self) {
        self.vis.snap(0.0);
        self.rect[Self::DRAWER].snap(0.0);
        self.slide = Slide::Off;
        self.shadow = None;
    }
    /// 此刻的左边与横向速度：撞墙途中按回弹算
    pub(super) fn left(&self, now: f64) -> (f32, f32) {
        match self.hit {
            Some(h) => {
                let (x, v, _) = h.at(now);
                (x, v)
            }
            None => self.rect[0].eval(now, BAR_OMEGA),
        }
    }
}

/// 亮条原来的运动（一段 Chase）当作撞头的一程（见 reflect::Reflect）：这一程拉长了几倍，ω 就除几倍，照原来的速度走
#[derive(Clone, Copy)]
pub(super) struct Glide {
    c: Chase,
    w: f32,
    end: f64,
}

impl Glide {
    pub(super) fn new(g: Aim) -> Self {
        let (x, v, a) = g.from;
        let c = Chase { to: g.to, x: x - g.to, v, a, at: g.at, third: crate::spring::third_order() };
        let w = BAR_OMEGA / g.stretch;
        let mut end = g.at;
        while !c.done(end, w, g.rest.max(EPS_PX)) && end < g.at + 3.0 {
            end += 0.004;
        }
        Self { c, w, end }
    }
}

impl Motion for Glide {
    fn at(&self, t: f64) -> (f32, f32, f32) {
        let (x, v, a) = self.c.state(t, self.w);
        (x + self.c.to, v, a)
    }
    fn end(&self) -> f64 {
        self.end
    }
}

impl Chase {
    /// 此刻的位置、速度、加速度
    pub(super) fn motion(&self, now: f64, w: f32) -> (f32, f32, f32) {
        let (x, v, a) = self.state(now, w);
        (x + self.to, v, a)
    }
}

/// 滑块物理的条折回不到 HIT_REST 逻辑像素就不再弹
pub(super) const HIT_REST: f32 = 0.3;
/// 条撞头时终点至多放到那头外多远（逻辑像素）
pub(super) const HIT_REACH: f32 = 12.0;

/// 亮条的位置、亮度的弹簧
pub(super) const BAR_OMEGA: f32 = 19.0;
pub(super) const BAR_VIS: f32 = 22.0;
/// 落定的阈值：像素、亮度
pub(super) const EPS_PX: f32 = 0.05;
pub(super) const EPS_VIS: f32 = 1e-3;
/// 墨染：锋面的软边有几个字号宽
pub(super) const SWEEP_SOFT: f32 = 3.5;
/// 墨染的时长 = SWEEP_BASE + 阅读序的总长 / SWEEP_SPEED（逻辑像素每秒），不超过 SWEEP_MAX。
/// 不跟着 Moves::look（0.28 秒里看不清）：短词也走上 0.4 秒
pub(super) const SWEEP_BASE: f32 = 0.35;
pub(super) const SWEEP_SPEED: f32 = 700.0;
pub(super) const SWEEP_MAX: f32 = 0.9;
/// 触屏：没有悬停
pub(super) const TOUCH: bool = cfg!(any(target_os = "android", target_os = "ios"));
pub(super) fn smoother(k: f32) -> f32 {
    k * k * k * (k * (k * 6.0 - 15.0) + 10.0)
}

/// 隔 d 行的影响：正对为 1，隔一行以上为 0
pub(super) fn near(d: f32) -> f32 {
    if d.abs() < 1.0 { smoother(1.0 - d.abs()) } else { 0.0 }
}

/// 滚动区域里条目的入场走到哪了
#[derive(Clone, Copy)]
pub(super) struct Wave {
    pub(super) open: bool,
    /// 打开的时刻；打开那一波已经排上几个
    pub(super) opened: f64,
    pub(super) rank: usize,
    /// 上一帧滚到哪
    pub(super) prev: Option<f32>,
    /// 第几轮（见 Ui::entrance_round）
    pub(super) round: u64,
}

/// 拖一个还在入场的：不透明度到这里才算看得清。再等下去是曲线的长尾，离终点只差十来像素
pub(super) const DRAG_SEEN: f32 = 0.75;
/// 行内底色的圆角（同 rise/paint.rs）
pub(super) const CHIP_ROUND: f32 = 4.0;
/// 自己画的东西伸出框外最多这么多（影子、辉光）
pub(crate) const SPILL: f32 = 80.0;
/// 裁切区里这一边没有裁
pub(super) const FAR: f32 = 1e6;
/// 条目露出这么多（矮于两倍的取高度的一半）才入场：只露出一条细边时先不播
pub(super) const REVEAL_AT: f32 = 14.0;
/// 打开后这段时间里露出、不是滚动带出来的，算打开时的那一波：自上而下依次落下，最多排这么久
pub(super) const WAVE_WINDOW: f64 = 0.3;
pub(super) const WAVE_LAG: f32 = 0.5;
/// 滚动偏移在一帧里变化超过它才算在滚
pub(super) const SCROLL_EPS: f32 = 0.05;

/// 图标的来源：编号与大小（逻辑像素）给出路径（原点在左上角）
pub type Icons = fn(u32, f32) -> Path;

/// 改文字只失效尺寸。布局规则、子项结构或测量依赖改变时才需要重编计划。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum LayoutDirty {
    Clean,
    Measure,
    Recompile,
}

pub struct Engine<A: 'static> {
    pub(super) cur: Frame<A>,
    pub(super) prev: Frame<A>,
    pub(super) slot: Vec<u32>,
    pub(super) prev_slot: Vec<u32>,
    /// 槽 → 行（没有的是 u32::MAX）
    pub(super) row_of: Vec<u32>,
    pub(super) id_row: FastMap<u64, u32>,
    pub(super) id_row_valid: bool,
    pub(super) ldirty: Vec<LayoutDirty>,
    /// 按内容定高的内嵌界面：哪个节点、上次按多宽量的、多大、没对齐到像素的多大
    pub(super) fitted: FastMap<u64, (Option<f32>, Size<f32>, Size<f32>)>,
    /// 有内嵌的界面正在伸缩（上次按对齐的排时量到的）
    pub(super) fit_ease: bool,
    /// 伸缩途中整块没对齐到像素的大小（见 unsnapped）
    pub(super) exact_root: Option<Size<f32>>,
    pub(super) any_l: bool,
    pub(super) need_settle: bool,
    /// 行的增删、换序：图元要重新接起来
    pub(super) relist: bool,
    /// 有图元要重发
    pub(super) any_p: bool,
    pub(super) run: (i64, usize),
    pub(super) column_wrap: bool,
    pub(super) s: Slots,
    pub(crate) mem: Memory,
    pub(super) te: TextEngine,
    pub layer: Rc<RefCell<FlatLayer>>,
    pub(super) next: Vec<FlatInst>,
    pub(super) paints: Paints,
    pub(super) pool: Vec<Vec<Item>>,
    /// 外观这次变了、要从旧的样子过渡过去的：槽、旧的样子
    pub(super) turned: Vec<(u32, Look)>,
    pub(super) moved: Vec<(u32, Rect<f32>)>,
    pub(super) ghosts: Vec<Ghost>,
    pub(super) ghost_index: std::collections::BTreeSet<(u64, usize)>,
    pub(super) pulse_visible: bool,
    pub(super) labels: Vec<u32>,
    pub(super) live: Vec<u32>,
    pub(super) ticking: Vec<u32>,
    pub(super) bars: FastMap<u32, Bar>,
    /// 有图标、有特别画法、有伸缩高度、有亮条的行
    pub(super) icons: Vec<u32>,
    pub(super) special: Vec<u32>,
    pub(super) grows: Vec<u32>,
    /// 伸缩途中没对齐到像素的高度与对齐的不一样的（行、没对齐的高度，见 set_heights）
    pub(super) ease: Vec<(u32, f32)>,
    /// 按没对齐的高度排与按对齐的排差出来的（槽、横竖挪了多少、高了多少，见 solve）
    pub(super) gaps: Vec<(u32, [f32; 3])>,
    /// 第二遍排版中已经记过原始矩形的槽，算出差值后复位。
    pub(super) recorded: Vec<bool>,
    /// 差的补到画面上：挪多少、加高多少（按槽）；补过的槽
    pub(super) nudge: Vec<[f32; 2]>,
    /// 连同祖先一共补了多少（按槽）：自己画的东西按它连续地走（见 part）
    pub(super) drift: Vec<[f32; 2]>,
    pub(super) stretch: Vec<f32>,
    pub(super) spread: Vec<u32>,
    pub(super) panels: Vec<bool>,
    pub(super) owner: Vec<u32>,
    pub(super) reveal_end: Vec<usize>,
    pub(super) bar_rows: Vec<u32>,
    /// 给相互交接的实色条预留足够的投影图元，允许有影和无影的条互相交接。
    pub(super) linked_shadows: usize,
    /// 跟着灰条染色的字
    pub(super) tints: Vec<u32>,
    /// 滚动的区域；会入场的条目（哪一行、在哪个滚动区域里），按行看是不是条目
    pub(super) scroll_rows: Vec<u32>,
    pub(super) reveal_rows: Vec<(u32, u32)>,
    pub(super) items: Vec<bool>,
    pub(super) waves: FastMap<u64, Wave>,
    pub(super) scrolling: bool,
    /// 滚到了没建出来的行，要重写
    pub(super) uncovered: bool,
    pub(super) icon_of: Icons,
    pub(super) icon_cache: FastMap<(u32, u32, u32), (Path, u64)>,
    pub(super) blurred: Vec<u32>,
    pub(super) worded_rows: Vec<u32>,
    /// 有会糊着走的（样式写 blurs）、此刻糊着的（样式写 hazy）
    pub(super) blurs: bool,
    pub(super) hazes: bool,
    /// 逐字入场的字
    pub(super) proses: Vec<u32>,
    /// 裁切表里是组的各条：累计到此刻的样子（外面各层的都算上了）。空着的条
    pub(super) poses: Vec<Acc>,
    pub(super) spare: Vec<u32>,
    /// 占着记录的行，从上到下
    pub(super) bearers: Vec<u32>,
    /// 这一帧动过的组、裁切区
    pub(super) stir: Vec<bool>,
    pub(super) stirs: Vec<u32>,
    /// 这一帧要重算节点的槽
    pub(super) dues: Vec<u32>,
    pub(super) all_due: bool,
    /// 上次问过之后设备像素比变过（见 take_rescaled）
    pub(super) rescaled: bool,
    /// 行的增删、样式变了：哪些行占一组要重新定
    pub(super) regroup: bool,
    /// 图标的路径要重摆
    pub(super) paths_due: bool,
    /// 重写过、重排过：滚进视口的要重看
    pub(super) laid: bool,
    /// 有东西挪了位置：悬停要再看；这一帧自己挪了的行（外面挪了带着走的不算），亮条要跟上；亮条全部重看
    pub(super) stirred: bool,
    pub(super) hover_due: bool,
    pub(super) strayed: Vec<u32>,
    pub(super) bars_due: bool,
    pub(super) pulse_rows: Vec<u32>,
    pub(super) hit_rows: Vec<u32>,
    pub(super) hovered: SmallVec<[u32; 8]>,
    pub(super) pressed: Option<u32>,
    /// 正按着拖的；按的时候还没入场到看得清，先不开头；怎么跑它的事件（这一行滚出去、不建了也要收尾）
    pub(super) dragged: Option<u32>,
    pub(super) drag_held: bool,
    pub(super) drag_by: Option<Fire<A>>,
    pub(super) mouse: Option<Point<f32>>,
    pub(super) avail: Option<[u32; 2]>,
    pub(super) origin: (Point<f64>, Point<f64>),
    pub(super) scale: f32,
    pub(super) phased: bool,
    /// 缩放途中字形的取法（见 GlyphZoom）
    pub(super) glyph_zoom: crate::text::GlyphZoom,
    /// 怎么对齐到设备像素（见 Snap、Engine::snap）：None 照字形的取法定
    pub(super) snap_by: Option<Snap>,
    /// 各槽的四条边（设备像素）随比例挪得多快、上次摆时精确的四条边与比例（见 place、Snap::span_at）
    pub(super) pace: Vec<[f64; 4]>,
    pub(super) paced: Vec<[f64; 5]>,
    pub(super) generation: u64,
    pub(super) first: bool,
    pub now: f64,
    /// 求解了几个节点、发了几行图元（量耗时、对照用）
    pub computed: u64,
    pub emitted: u64,
}

impl<A: 'static> Engine<A> {
    pub fn new(ts: Arc<Typesetter>) -> Self {
        let mut layer = FlatLayer::default();
        let paints = Paints::new(&mut layer.paints);
        Self {
            cur: Frame::default(),
            prev: Frame::default(),
            slot: Vec::new(),
            prev_slot: Vec::new(),
            row_of: Vec::new(),
            id_row: FastMap::default(),
            id_row_valid: false,
            fitted: FastMap::default(),
            fit_ease: false,
            exact_root: None,
            ldirty: Vec::new(),
            any_l: false,
            need_settle: false,
            relist: false,
            any_p: false,
            run: (i64::MIN, 0),
            column_wrap: false,
            s: Slots::default(),
            mem: Memory::default(),
            te: TextEngine::new(ts),
            layer: Rc::new(RefCell::new(layer)),
            next: Vec::new(),
            paints,
            pool: Vec::new(),
            turned: Vec::new(),
            moved: Vec::new(),
            ghosts: Vec::new(),
            ghost_index: Default::default(),
            pulse_visible: false,
            labels: Vec::new(),
            live: Vec::new(),
            ticking: Vec::new(),
            bars: FastMap::default(),
            icons: Vec::new(),
            special: Vec::new(),
            grows: Vec::new(),
            ease: Vec::new(),
            gaps: Vec::new(),
            recorded: Vec::new(),
            nudge: Vec::new(),
            drift: Vec::new(),
            stretch: Vec::new(),
            spread: Vec::new(),
            panels: Vec::new(),
            owner: Vec::new(),
            reveal_end: Vec::new(),
            bar_rows: Vec::new(),
            linked_shadows: 0,
            tints: Vec::new(),
            scroll_rows: Vec::new(),
            reveal_rows: Vec::new(),
            items: Vec::new(),
            waves: FastMap::default(),
            scrolling: false,
            uncovered: false,
            icon_of: |_, _| Sketch::new().fill(FillRule::EvenOdd).unwrap_or_else(|_| unreachable!("空的路径")),
            icon_cache: FastMap::default(),
            blurred: Vec::new(),
            worded_rows: Vec::new(),
            blurs: false,
            hazes: false,
            proses: Vec::new(),
            poses: vec![Acc::STILL],
            spare: Vec::new(),
            bearers: Vec::new(),
            stir: vec![false],
            stirs: Vec::new(),
            dues: Vec::new(),
            all_due: false,
            rescaled: false,
            regroup: false,
            paths_due: false,
            laid: true,
            stirred: false,
            hover_due: true,
            strayed: Vec::new(),
            bars_due: true,
            pulse_rows: Vec::new(),
            hit_rows: Vec::new(),
            hovered: SmallVec::new(),
            pressed: None,
            dragged: None,
            drag_held: false,
            drag_by: None,
            mouse: None,
            avail: None,
            origin: Default::default(),
            scale: 1.0,
            phased: false,
            glyph_zoom: crate::text::GlyphZoom::Exact,
            snap_by: None,
            pace: Vec::new(),
            paced: Vec::new(),
            generation: 0,
            first: true,
            now: 0.0,
            computed: 0,
            emitted: 0,
        }
    }

    pub fn rows(&self) -> &[Row] {
        &self.cur.rows
    }
    pub fn slot_of(&self, row: usize) -> u32 {
        self.slot[row]
    }
    #[cfg(test)]
    pub fn span(&self, row: usize) -> (u32, u32) {
        self.s.span[self.slot[row] as usize]
    }
    pub fn text_of(&self, row: usize) -> &str {
        self.cur.text(row)
    }
    /// 排好的矩形（不含动画）
    pub fn out(&self, row: usize) -> Rect<f32> {
        let at = self.slot[row] as usize;
        let (o, m, rest) = (self.s.out[at], self.s.moved[at], self.s.rest[at]);
        let edge = |v: f64| round_edge(v * f64::from(self.scale)) / f64::from(self.scale);
        Rect::new(Point::new((edge(rest.x) + m.x) as f32, (edge(rest.y) + m.y) as f32), o.size())
    }
    /// 节点此刻在屏幕上的矩形（含动画、滚动），设备像素
    pub fn seen(&self, id: u64) -> Option<[f32; 4]> {
        let i = self.cur.rows.iter().position(|r| r.id == id)?;
        Some(self.screen(i))
    }
    pub fn ghosts(&self) -> usize {
        self.ghosts.len()
    }
    pub fn shaped(&self) -> u64 {
        self.te.shaped
    }
    pub(crate) fn frame(&self) -> &Frame<A> {
        &self.cur
    }

    /// 应用的调色板（第 0 种透明）。换了主题就换一份，行不用动
    pub fn set_palette(&mut self, colors: &[Hsl]) {
        let same = self.mem.base == colors.len() + 1 && self.mem.palette.get(1..self.mem.base).is_some_and(|p| p == colors);
        if same {
            return;
        }
        if self.mem.base == colors.len() + 1 {
            self.mem.palette[1..=colors.len()].copy_from_slice(colors);
        } else {
            self.mem.palette.clear();
            self.mem.palette.push(Hsl::default());
            self.mem.palette.extend_from_slice(colors);
            self.mem.base = colors.len() + 1;
            self.mem.inks.clear();
        }
        self.repaint_all();
    }

    pub fn set_icons(&mut self, icons: Icons) {
        self.icon_of = icons;
    }

    /// 各种字体（第 0 种是界面字体）
    pub fn set_fonts(&mut self, fonts: &[Str]) {
        if self.te.fonts != fonts {
            self.te.fonts = fonts.to_vec();
            self.mem.fonts = fonts.to_vec();
            self.te.forget();
            for at in 0..self.s.len() {
                self.s.shaped[at] = None;
                self.s.run[at] = None;
                self.s.prose[at] = None;
                self.s.stale[at] = true;
                self.s.forget_layout(at);
            }
            (self.any_l, self.any_p) = (true, true);
            self.ldirty.fill(LayoutDirty::Measure);
        }
    }

    /// 缩放；字照上次的取法
    pub fn keep_scale(&mut self, scale: f32) {
        self.set_scale(scale, self.phased);
    }

    pub fn set_scale(&mut self, scale: f32, phased: bool) {
        if (self.scale, self.phased) == (scale, phased) {
            return;
        }
        let rescaled = self.scale != scale;
        if rescaled {
            let (k, now) = (scale / self.scale, self.now);
            if k.is_finite() && k > 0.0 {
                self.bars.values_mut().for_each(|b| b.rescale(k, now));
            }
            self.scale = scale;
            self.rescaled = true;
            for at in 0..self.s.len() {
                self.s.forget_layout(at);
                self.s.placed[at] = false;
            }
            self.any_l = true;
            self.all_due = true;
        }
        self.phased = phased;
        self.generation = u64::MAX;
        if rescaled {
            self.repaint_all();
        }
    }

    /// 缩放途中字形怎么取（见 GlyphZoom）：变了就整个重发字
    pub fn set_glyph_zoom(&mut self, g: crate::text::GlyphZoom) {
        if self.glyph_zoom != g {
            let was = self.snap();
            self.glyph_zoom = g;
            self.snapped_from(was);
            self.generation = u64::MAX;
        }
    }

    /// 怎么对齐到设备像素：给了的照给的（页面缩放途中由 Pane 定，见 Pane::snap），没给的静止时对齐到此刻的比例、缩放途中不对齐
    pub fn snap(&self) -> Snap {
        match self.snap_by {
            Some(s) => s,
            None if self.glyph_zoom != crate::text::GlyphZoom::Exact => Snap::FREE,
            None => Snap::grid(self.scale),
        }
    }

    pub fn set_snap(&mut self, s: Option<Snap>) {
        if self.snap_by != s {
            let was = self.snap();
            self.snap_by = s;
            self.snapped_from(was);
        }
    }

    /// 对齐的方式变了：都重新摆（见 place），整块凑整的高度重新量（见 pass）
    fn snapped_from(&mut self, was: Snap) {
        if self.snap() != was {
            self.s.touched.iter_mut().for_each(|t| *t = true);
            (0..self.s.len()).for_each(|at| self.s.forget_layout(at));
            self.any_l = true;
        }
    }

    /// 外观表全部重算
    fn repaint_all(&mut self) {
        {
            let mut layer = self.layer.borrow_mut();
            self.paints.recompute(&mut layer.paints, &self.mem.palette, self.scale);
            layer.redo();
        }
        self.spare_inks();
        for i in 0..self.cur.rows.len() {
            if self.s.own[self.slot[i] as usize].1 > 0 {
                self.write_own(i);
            }
        }
    }

    /// 这一帧才定的颜色攒得太多了（主题渐变着换了几千次）：编号从头来，图元全部重发
    pub(super) fn spare_inks(&mut self) {
        if self.mem.palette.len() > self.mem.base.max(1) + 4096 {
            self.mem.palette.truncate(self.mem.base.max(1));
            self.mem.inks.clear();
            self.paints.forget();
            self.s.stale.iter_mut().for_each(|v| *v = true);
            self.any_p = true;
        }
    }

    pub(crate) fn needs_place(&self) -> bool {
        self.any_l
            || self.any_p
            || self.relist
            || self.all_due
            || self.need_settle
            || !self.dues.is_empty()
            || !self.strayed.is_empty()
            || self.bars_due
            || self.paths_due
            || self.uncovered
            || self.moving()
    }

    pub(crate) fn hover_due(&self) -> bool {
        self.hover_due
    }

    pub(crate) fn has_cues(&self) -> bool {
        !self.cur.cues.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{Chase, Glide, BAR_OMEGA, EPS_PX};
    use crate::reflect::Reflect;

    /// 亮条一行行换目标：位置、速度、加速度在换目标那一刻都不跳，最后停在终点上
    #[test]
    fn chase_glide_keeps_acceleration_continuous() {
        let mut c = Chase::default();
        c.snap(0.0);
        c.glide(87.0, 0.0, BAR_OMEGA);
        let t = 0.1;
        let before = c.state(t, BAR_OMEGA);
        let y = c.eval(t, BAR_OMEGA).0;
        c.glide(174.0, t, BAR_OMEGA);
        let after = c.state(t, BAR_OMEGA);
        assert!((c.eval(t, BAR_OMEGA).0 - y).abs() < 1e-3);
        assert!((before.1 - after.1).abs() < 1e-3 && (before.2 - after.2).abs() < 1e-2, "{before:?} → {after:?}");
        assert!(c.done(t + 2.0, BAR_OMEGA, EPS_PX));
        assert_eq!(c.eval(t + 2.0, BAR_OMEGA).0.round(), 174.0);
    }

    /// 亮条从 100 滑到最右一格（停在 400）：和不开物理的一样快，不越过那头，撞上折回一点，最后停在终点
    #[test]
    fn hit_keeps_the_glide_speed_and_settles() {
        let hit = Reflect::new((100.0, 0.0, 0.0), 400.0, 0.0, 0.45, 12.0, 0.3, Glide::new);
        let mut plain = Chase::default();
        plain.snap(100.0);
        plain.glide(400.0, 0.0, BAR_OMEGA);
        let (mut fast, mut fast_plain, mut back, mut reached) = (0.0f32, 0.0f32, 0.0f32, false);
        let mut t = 0.0;
        while !hit.done(t) {
            let (x, v, _) = hit.at(t);
            assert!(x <= 400.0 + 1e-3, "{t}: 越过了右头 {x}");
            fast = fast.max(v);
            fast_plain = fast_plain.max(plain.eval(t, BAR_OMEGA).1);
            reached |= x >= 399.0;
            if reached {
                back = back.max(400.0 - x);
            }
            t += 0.0005;
        }
        assert!((fast / fast_plain - 1.0).abs() < 0.02, "最快和不开物理一样：{fast} {fast_plain}");
        assert!(back > 2.0, "撞完要折回来：{back}");
        assert!(hit.end() < 2.0, "{}", hit.end());
        assert_eq!(hit.at(hit.end() + 0.01).0, 400.0);
    }
}
