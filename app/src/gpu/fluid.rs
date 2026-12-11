//! 玻璃的水面：整个窗口一张浅水方程的网格（silky_fluid::Surface，在显卡上解），每块液态玻璃、毛玻璃都是一池水，
//! 玻璃的边就是池壁。指针在玻璃上划过推出一道尾迹，按下去落下一个坑、一圈圈涟漪散开、碰到边弹回来，松手时水面回弹一下。
//! 叠在别的玻璃里的（设置面板里的一行、卡片、对话管理的亮条、拖着的设置按钮）不挡浪：浪从它们底下穿过去，
//! 只在碰到的框里留下一圈涟漪，在框里碰到框的边再弹回来（见 silky_fluid 的 Surface）。
//! 玻璃的着色器读水面：斜率让透过去的画面跟着折射，曲率聚出焦散（见 glass.wgsl 的 ripple）。
//!
//! 一帧里的顺序：
//! 1. 各块玻璃的 prepare 把自己的形状登记进这一帧（[`register`]），重放的帧也一样，玻璃不动时网格的墙不用重画；
//! 2. 第一块玻璃取背景时推进一步（[`step`]：这时这一帧的玻璃都登记完了），后面的玻璃读同一张水面；
//! 3. 水面还在动时，画玻璃的地方登记重放（[`keep_frames`]）：接下来的帧沿用上一帧的场景，
//!    水面在显卡上接着算。这段时间 CPU 每帧只有录制与提交。
//!
//! 指针的事件从根视图的窗口级监听进来（[`pointer`]）。水面什么时候平下来由 Surface 按衰减率在 CPU 上推算，不必从显卡读回

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use silky_flat::renderer::{on_idle_trim, BackdropContext, PrepareContext};
use silky_flat::{wgpu, Pane, Point, Px};
use silky_fluid::{Mover, Shape, Splat, Surface, SurfaceParams};

use crate::data::store::GlassSettings;
use crate::motion::spring::Ticker;

/// 每格多少逻辑像素：再细的涟漪也看不出，算的格子却按平方涨
const CELL: f32 = 4.0;
/// 指针划过时推一把的半径、按下去的坑的半径与深度（逻辑像素）
const PUSH_RADIUS: f32 = 13.0;
const DROP_RADIUS: f32 = 15.0;
const DROP_DEPTH: f32 = 5.0;
/// 松手时水面回弹的深度（负的坑）
const LIFT_DEPTH: f32 = -1.6;
/// 推一把的速度相对指针速度的比例，与速度上限（逻辑像素 / 秒）：甩得再快也不至于翻江倒海
const PUSH_GAIN: f32 = 0.28;
const MAX_POINTER_SPEED: f32 = 2600.0;
/// 指针两次事件隔太久（停下又动）时不按位移算速度
const POINTER_GAP: f32 = 0.1;
/// 水面在动、却这么久没推进过（秒）：玻璃都不在画面里，不再接着出帧
const STALL: f32 = 0.25;
/// 还没量到鼠标报位置的间隔时先按多少算（秒）
const POINTER_GAP_GUESS: f32 = 1.0 / 250.0;
/// 内容滑过光标的那一帧最多分成几下推（推一把的点沿着滑过的那一段排开）
const SLIDE_PUSHES: usize = 8;
/// 内容滑过光标时比光标自己划过去再推得重一点：滚轮一下滑过的距离比随手一划短，同样的力气看着只有一半
const SLIDE_BOOST: f32 = 2.0;
/// 玻璃碰上停着的光标（滚动、抽屉滑过来）时，在碰到的地方点一下的深度（逻辑像素）：比按下去的坑浅
const TOUCH_DEPTH: f32 = 2.4;
/// 不靠滚动区域报来的位移、按“同样大小、离得最近”认一块玻璃挪到了哪时，最多认多远（逻辑像素）
const MATCH_MAX: f32 = 160.0;
/// 晃动：玻璃的速度变了 Δv 时给水 −Δv 乘上它（再乘设置里的晃动）。整个 −Δv 的话抽屉一滑进来水就翻过池壁：
/// 池壁边堆起的浪高是 Δv / 波速，抽屉峰值两千多像素每秒，是波速的五倍
const SLOSH_GAIN: f32 = 0.25;
/// 速度变化（逻辑像素 / 秒）小于这个就不甩：匀速滚动时帧间隔的抖动算出来的那点速度差不算
const SLOSH_MIN: f32 = 40.0;
/// 一帧里速度变了这么多（逻辑像素 / 秒）不算加速，是跳过去的（换了布局、认错了是哪块玻璃）：不甩
const SLOSH_JUMP: f32 = 1500.0;
/// 甩一下给水的速度最多是波速的这么多倍：超过波速时池壁边堆起的是一道陡的涌潮，色散成一串细浪
const SLOSH_MAX: f32 = 0.5;
/// 两步之间隔了这么久（秒）就不按位移算速度：停了一会儿再动，不是一下子加速的
const SLOSH_GAP: f32 = 0.1;

struct Host {
    surface: Option<Surface>,
    /// 正在登记形状的那一帧、登记到的形状（设备像素）与登记过几块玻璃（每块玻璃一池水）
    collecting: u64,
    shapes: Vec<Shape>,
    pools: u32,
    /// 这一帧登记的静水池（不起涟漪的玻璃，见 register）与水面此刻用着的那一份（与 Surface 里的形状对得上）
    still: Vec<u32>,
    calm: Vec<u32>,
    /// 推进过的那一帧与它的钟
    stepped: u64,
    ticker: Ticker,
    /// 上一次推进的真实时刻（看是不是很久没推进了，见 active）
    last: Option<Instant>,
    /// 这一帧的设置：开关、强度
    on: bool,
    strength: f32,
    /// 缩放比（设备像素 / 逻辑像素）
    scale: f32,
    /// 上一次指针的位置（设备像素）与时刻
    pointer: Option<([f32; 2], Instant)>,
    /// 这一帧各个滚动区域报来的内容挪了多少（设备像素，往下为正）与这个区域在哪（设备像素：x、y、宽、高），见 slide
    slides: Vec<(f32, [f32; 4])>,
    /// 指针移动事件的间隔（秒，滑动平均）：鼠标多快报一次位置，每报一次推一把。内容从停着的光标底下滑过时按同样的密度推（见 touch）
    pointer_gap: f32,
    /// 这一帧设置里的晃动（见 kicks）
    slosh: f32,
    /// 上一步在动的玻璃（设备像素的位置）与它的速度（设备像素 / 秒），以及那一步的时刻（见 kicks）
    moving: Vec<([f32; 4], [f32; 2])>,
    moved_at: Option<Instant>,
}

static HOST: Mutex<Host> = Mutex::new(Host {
    surface: None,
    collecting: 0,
    shapes: Vec::new(),
    pools: 0,
    still: Vec::new(),
    calm: Vec::new(),
    stepped: 0,
    ticker: Ticker::new(),
    last: None,
    on: false,
    strength: 1.0,
    scale: 1.0,
    pointer: None,
    slides: Vec::new(),
    pointer_gap: POINTER_GAP_GUESS,
    slosh: 0.0,
    moving: Vec::new(),
    moved_at: None,
});

fn host() -> MutexGuard<'static, Host> {
    HOST.lock().unwrap_or_else(PoisonError::into_inner)
}

fn trim() {
    if let Some(s) = host().surface.as_mut() {
        s.trim();
    }
}

fn params(g: &GlassSettings) -> SurfaceParams {
    let d = SurfaceParams::default();
    // 黏稠：衰减率 1..4/秒，短波的黏度跟着涨，色散跟着减（稠的液体细浪少）
    let v = g.viscosity.clamp(0.0, 1.0);
    SurfaceParams { decay: 1.0 + 3.0 * v, viscosity: v, dispersion: d.dispersion * (1.0 - 0.6 * v), ..d }
}

/// 当多块形状融在一起（merge > 0）时，在显卡上它们的距离场通过平滑最小值融成了一整块玻璃。
/// 为让水面网格与指针交互覆盖整个融合后的形状，在相邻且相距在融合范围内的形状之间补上连接形状（同一池）。
fn bridged_shapes(g: &GlassSettings, scale: f32, pool: u32, raw_shapes: impl Iterator<Item = ([f32; 4], f32)>) -> Vec<Shape> {
    let base: Vec<Shape> = raw_shapes
        .map(|([x, y, w, hh], r)| Shape::new([x * scale, y * scale, w * scale, hh * scale], r * scale).in_pool(pool))
        .collect();
    if g.merge <= 0.0 || base.len() <= 1 {
        return base;
    }
    // 融合半径（设备像素）：正对着的两条边相距在 0.5 * merge 之内时在显卡上融成一道颈部（k = merge * 1.5，k / 3 = 0.5 * merge）
    let max_gap = 0.5 * g.merge * scale;
    let mut out = base.clone();
    for i in 0..base.len() {
        for j in (i + 1)..base.len() {
            let [x1, y1, w1, h1] = base[i].rect;
            let [x2, y2, w2, h2] = base[j].rect;
            let gap_x1 = x2 - (x1 + w1);
            let gap_x2 = x1 - (x2 + w2);
            let overlap_y_top = y1.max(y2);
            let overlap_y_bot = (y1 + h1).min(y2 + h2);
            let overlap_y = overlap_y_bot - overlap_y_top;

            let gap_y1 = y2 - (y1 + h1);
            let gap_y2 = y1 - (y2 + h2);
            let overlap_x_left = x1.max(x2);
            let overlap_x_right = (x1 + w1).min(x2 + w2);
            let overlap_x = overlap_x_right - overlap_x_left;

            if gap_x1 >= 0.0 && gap_x1 <= max_gap && overlap_y > 0.0 {
                let left = x1 + w1 * 0.5;
                let right = x2 + w2 * 0.5;
                out.push(Shape::new([left, overlap_y_top, right - left, overlap_y], 0.0).in_pool(pool));
            } else if gap_x2 >= 0.0 && gap_x2 <= max_gap && overlap_y > 0.0 {
                let left = x2 + w2 * 0.5;
                let right = x1 + w1 * 0.5;
                out.push(Shape::new([left, overlap_y_top, right - left, overlap_y], 0.0).in_pool(pool));
            } else if gap_y1 >= 0.0 && gap_y1 <= max_gap && overlap_x > 0.0 {
                let top = y1 + h1 * 0.5;
                let bot = y2 + h2 * 0.5;
                out.push(Shape::new([overlap_x_left, top, overlap_x, bot - top], 0.0).in_pool(pool));
            } else if gap_y2 >= 0.0 && gap_y2 <= max_gap && overlap_x > 0.0 {
                let top = y2 + h2 * 0.5;
                let bot = y1 + h1 * 0.5;
                out.push(Shape::new([overlap_x_left, top, overlap_x, bot - top], 0.0).in_pool(pool));
            } else if (gap_x1 > 0.0 || gap_x2 > 0.0) && (gap_y1 > 0.0 || gap_y2 > 0.0) {
                let gx = gap_x1.max(gap_x2);
                let gy = gap_y1.max(gap_y2);
                if gx.hypot(gy) <= max_gap {
                    let min_x = (x1 + w1 * 0.5).min(x2 + w2 * 0.5);
                    let max_x = (x1 + w1 * 0.5).max(x2 + w2 * 0.5);
                    let min_y = (y1 + h1 * 0.5).min(y2 + h2 * 0.5);
                    let max_y = (y1 + h1 * 0.5).max(y2 + h2 * 0.5);
                    out.push(Shape::new([min_x, min_y, max_x - min_x, max_y - min_y], 0.0).in_pool(pool));
                }
            }
        }
    }
    out
}

/// 一块玻璃在这一帧的 prepare 里登记自己（逻辑像素，窗口坐标），按画的顺序：自己一池水，叠在下面那块玻璃上的地方归自己
/// （整个落在先画的玻璃里的，浪从它底下穿过去，它自己的那池只留下碰到它的涟漪）。
/// 一块玻璃的几个形状（融在一起的几块）同一池。只有一圈的边框不算一池水。
/// still：这块玻璃不起涟漪（对话管理的项目水波涟漪关着时）：照样占一池，只是指针落在这里不扰动水面
pub(crate) fn register(cx: &PrepareContext<'_>, g: &GlassSettings, scale: f32, still: bool, shapes: impl Iterator<Item = ([f32; 4], f32)>) {
    let mut h = host();
    if h.surface.as_ref().is_none_or(|s| !s.same_device(cx.device)) {
        on_idle_trim(trim);
        h.surface = Some(Surface::new(cx.device, cx.queue));
    }
    if cx.frame != h.collecting {
        h.collecting = cx.frame;
        h.shapes.clear();
        h.pools = 0;
        h.still.clear();
        h.on = false;
    }
    if !g.fluid {
        return;
    }
    h.on = true;
    h.strength = g.ripple;
    h.slosh = g.slosh;
    h.scale = scale;
    let p = params(g);
    if let Some(s) = h.surface.as_mut() {
        if s.params() != p {
            s.set_params(p);
        }
    }
    let pool = h.pools;
    h.pools += 1;
    if still {
        h.still.push(pool);
    }
    let pool_shapes = bridged_shapes(g, scale, pool, shapes);
    h.shapes.extend(pool_shapes);
}

/// 读水面要的东西（见 glass.wgsl）
pub(crate) struct Readout {
    pub(crate) view: wgpu::TextureView,
    /// 每格多少设备像素、网格尺寸（格）
    pub(crate) cell: f32,
    pub(crate) size: [u32; 2],
    /// 涟漪的强度
    pub(crate) strength: f32,
}

/// 第一块玻璃取背景时推进这一帧（之后的什么也不做），返回此刻的水面；停着的时候为 None
pub(crate) fn step(cx: &mut BackdropContext<'_>) -> Option<Readout> {
    let mut h = host();
    let h = &mut *h;
    let s = h.surface.as_mut()?;
    if cx.frame != h.stepped {
        h.stepped = cx.frame;
        let dt = h.ticker.dt(silky_flat::now());
        h.last = Some(Instant::now());
        // 这一帧没登记形状（玻璃都没画，或者流体关了）：墙是整个窗口，水面直接平下来
        let shapes: &[Shape] = if h.collecting == cx.frame && h.on { &h.shapes } else { &[] };
        s.configure(cx.info.viewport, CELL * h.scale, h.scale);
        let prev = s.shapes().to_vec();
        let slides = std::mem::take(&mut h.slides);
        let movers = movers(&prev, shapes, &slides, MATCH_MAX * h.scale);
        s.set_shapes(shapes);
        h.calm.clone_from(&h.still);
        s.carry(&movers);
        let now = silky_flat::now();
        let gap = h.moved_at.map_or(f32::INFINITY, |t| now.saturating_duration_since(t).as_secs_f32());
        h.moved_at = Some(now);
        if h.on && h.slosh > 0.0 && gap <= SLOSH_GAP {
            let wave = s.params().speed * h.scale;
            // 叠在别的玻璃里的框不甩：它底下那池已经甩过了，框里看到的是两层相加
            let skip: Vec<u32> = h.calm.iter().copied().chain(s.shapes().iter().filter(|x| x.nested()).map(|x| x.pool)).collect();
            kicks(s, &mut h.moving, &skip, &prev, shapes, &movers, gap, h.slosh, h.scale, wave);
        } else {
            h.moving.clear();
        }
        if let Some((at, _)) = h.pointer.filter(|_| h.on && h.strength > 0.0) {
            if !calm_at(s, &h.calm, at) {
                touch(s, &movers, &slides, at, dt, h.pointer_gap, h.scale, h.strength);
            }
        }
        cx.timed("fluid.step", |encoder| s.step(encoder, dt));
        if s.active() {
            super::pace::frame(cx.frame);
        } else {
            h.ticker.rest();
            h.last = None;
        }
    }
    let r = s.readout()?;
    Some(Readout { view: r.view.clone(), cell: r.cell, size: r.size, strength: h.strength })
}

/// 水面还在动：要接着出帧。玻璃都画在看不见的地方（没有人取背景、推进）时，过一会儿就不再算动着，免得空转
pub(crate) fn active() -> bool {
    let h = host();
    h.surface.as_ref().is_some_and(Surface::active) && h.last.is_none_or(|t| t.elapsed().as_secs_f32() < STALL)
}

/// 水面不是平的（不管还出不出帧）：玻璃要重画，重画时才会推进它
pub(crate) fn wet() -> bool {
    host().surface.as_ref().is_some_and(Surface::active)
}

/// 水面还在动时登记重放，下一帧沿用场景并在显卡上接着算。平下来的那一次重放改成整个重画一帧，
/// 那一帧里不再登记，窗口就停下了。
/// 这台设备跟不上逐帧重放时（见 pace.rs：核显、手机上整屏的玻璃每帧都要取背景）隔一个刷新周期重放一帧：
/// 均匀的半帧率比一会儿快一会儿掉帧看着顺。水面按真实的时间步长推进（子步），浪走得一样快
pub(crate) fn keep_frames(pane: &mut Pane) {
    if active() {
        if super::pace::slow() {
            let every = 2.0 * crate::motion::clock::display_refresh().unwrap_or(1.0 / 60.0).clamp(1.0 / 240.0, 1.0 / 40.0);
            pane.replay_frames_every(std::time::Duration::from_secs_f32(every), |_| active());
        } else {
            pane.replay_frames(|_| active());
        }
    }
}

/// 指针的事件（逻辑像素，窗口坐标）
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Pointer {
    Move,
    Down,
    Up,
}

/// 指针动了一下：落在玻璃上就扰动水面。返回要不要出帧（扰动了）
pub(crate) fn pointer(kind: Pointer, at: Point<Px>) -> bool {
    let mut h = host();
    let h = &mut *h;
    let now = silky_flat::now();
    let scale = h.scale;
    let at = [f32::from(at.x) * scale, f32::from(at.y) * scale];
    let prev = h.pointer.replace((at, now));
    if !h.on || h.strength <= 0.0 {
        return false;
    }
    let Some(s) = h.surface.as_mut() else { return false;
    };
    if calm_at(s, &h.calm, at) {
        return false;
    }
    let k = h.strength;
    match kind {
        Pointer::Move => {
            let Some((p0, t0)) = prev else { return false };
            let gap = now.saturating_duration_since(t0).as_secs_f32();
            if gap <= 0.0 || gap > POINTER_GAP {
                return false;
            }
            h.pointer_gap += (gap - h.pointer_gap) * 0.1;
            let mut v = [(at[0] - p0[0]) / gap, (at[1] - p0[1]) / gap];
            let speed = v[0].hypot(v[1]);
            let max = MAX_POINTER_SPEED * scale;
            if speed < 1.0 {
                return false;
            }
            if speed > max {
                v = v.map(|c| c * max / speed);
            }
            s.splat(Splat::Push { at, radius: PUSH_RADIUS * scale, velocity: v.map(|c| c * PUSH_GAIN * k) })
        }
        Pointer::Down => s.splat(Splat::Drop { at, radius: DROP_RADIUS * scale, depth: DROP_DEPTH * scale * k }),
        Pointer::Up => s.splat(Splat::Drop { at, radius: DROP_RADIUS * scale, depth: LIFT_DEPTH * scale * k }),
    }
}

/// 指针离开了窗口：下次进来不按跨过去的位移算速度
pub(crate) fn pointer_left() {
    host().pointer = None;
}

/// 滚轮、触控板的事件带着指针的位置：光标从进窗口起一直没动过、头一回就是滚动时，也知道它停在哪（玻璃滑过来碰到它，见 touch）
pub(crate) fn aim(at: Point<Px>) {
    let mut h = host();
    let at = [f32::from(at.x) * h.scale, f32::from(at.y) * h.scale];
    if h.pointer.is_none_or(|(p, _)| p != at) {
        h.pointer = Some((at, silky_flat::now()));
    }
}

/// 滚动区域每帧报一次这一帧内容往下走了多少（逻辑像素）与这个区域在窗口里的范围（逻辑像素：x、y、宽、高）。
/// 内容从停着的光标底下滑过去，与光标自己反着划过去一样起涟漪（见 touch）；也用来认玻璃挪到了哪
/// （一列一样大的行滚过半行以上时，按“离得最近”会认错成隔壁那行）
pub(crate) fn slide(dy: f32, area: [f32; 4]) {
    if !dy.is_finite() || dy.abs() < 0.05 {
        return;
    }
    let mut h = host();
    let s = h.scale;
    h.slides.push((dy * s, area.map(|v| v * s)));
}

/// 上一步到这一步挪过的玻璃：大小、圆角都没变。滚动区域报来过位移时，先认横向没动、竖直正好挪了那么多的（差一个设备像素以内）；
/// 认不出来再找同样大小里离得最近的（抽屉滑进来、内容被顶开），远过 max 的不算。上一步的玻璃这一步原样还在的，不拿去认别的
fn movers(prev: &[Shape], now: &[Shape], slides: &[(f32, [f32; 4])], max: f32) -> Vec<Mover> {
    let same = |a: f32, b: f32, tol: f32| (a - b).abs() <= tol;
    // 别的玻璃出现、消失时池号会变，认“原样还在”只看位置与形状
    let kept = |list: &[Shape], s: &Shape| list.iter().any(|o| o.same_place(s));
    now.iter()
        .filter(|c| !kept(prev, c))
        .filter_map(|c| {
            let [x, y, w, hh] = c.rect;
            // (挪了多少, 挪之前第几池)
            let like: Vec<([f32; 2], u32)> = prev
                .iter()
                .filter(|p| !kept(now, p) && same(p.rect[2], w, 0.01) && same(p.rect[3], hh, 0.01) && same(p.radius, c.radius, 0.01))
                .map(|p| ([x - p.rect[0], y - p.rect[1]], p.pool))
                .collect();
            let by_slide = like.iter().filter(|(d, _)| same(d[0], 0.0, 0.5) && slides.iter().any(|s| same(d[1], s.0, 1.5))).min_by(|a, b| a.0[1].abs().total_cmp(&b.0[1].abs()));
            let nearest = || {
                like.iter().filter(|(d, _)| d[0].hypot(d[1]) <= max).min_by(|a, b| a.0[0].hypot(a.0[1]).total_cmp(&b.0[0].hypot(b.0[1])))
            };
            // 只带走这块玻璃自己的格子：它从抽屉、输入框底下滑过时，盖在上面那块的水不跟着走（见 Mover::pools）
            by_slide.or_else(nearest).map(|(d, from)| Mover::new(c.rect, *d).in_pools(c.pool, *from))
        })
        .collect()
}

/// 光标碰到哪块玻璃，哪里就起涟漪，光标没动也算：内容从停着的光标底下滑过去（滚动、抽屉滑过来、内容被顶开），
/// 相对内容光标就在反着走，按光标真的这样划过去时的样子推：鼠标每报一次位置推一把，这一帧滑过的那一段上就按同样的密度
/// （量出来的鼠标报位置的间隔）排开推几把，速度就是滑动的速度。玻璃跟着内容挪了的，水已经跟着它走了（见 Surface::carry），
/// 滑过的那一段在光标到光标 + 位移之间，推在光标底下那块玻璃自己的水里（滚过光标的一行只在这一行里起涟漪，它底下的面板没动）；
/// 玻璃不动、只是里面的内容在滚的（对话管理整列的玻璃），按光标前后各一半排开。
/// 玻璃刚碰上光标（这一步之前光标底下没有这块玻璃）时，再在碰到的地方点一下
#[allow(clippy::too_many_arguments)]
fn touch(s: &mut Surface, movers: &[Mover], slides: &[(f32, [f32; 4])], at: [f32; 2], dt: f32, gap: f32, scale: f32, k: f32) {
    let carried = movers.iter().find(|m| inside(m.rect, at));
    let shift = match carried {
        Some(m) => m.shift,
        None if s.shape_at(at).is_some() => match slides.iter().find(|(_, area)| inside(*area, at)) {
            Some((dy, _)) => [0.0, *dy],
            None => return,
        },
        None => return,
    };
    let dt = if dt > 1e-3 { dt } else { 1.0 / 60.0 };
    let max = MAX_POINTER_SPEED * scale;
    let mut v = shift.map(|c| -c / dt);
    let speed = v[0].hypot(v[1]);
    if speed < 1.0 {
        return;
    }
    if speed > max {
        v = v.map(|c| c * max / speed);
    }
    // 这一帧里鼠标会报几次位置；推的点最多排 SLIDE_PUSHES 个，多出来的力气摊到每一把上
    let events = (dt / gap.max(1e-3)).clamp(1.0, 32.0);
    let n = (events.round() as usize).clamp(1, SLIDE_PUSHES);
    let push = v.map(|c| c * PUSH_GAIN * SLIDE_BOOST * k * events / n as f32);
    let from = if carried.is_some() { 0.0 } else { -0.5 };
    for i in 0..n {
        let f = from + (i as f32 + 0.5) / n as f32;
        let p = Splat::Push { at: [at[0] + shift[0] * f, at[1] + shift[1] * f], radius: PUSH_RADIUS * scale, velocity: push };
        if carried.is_some() {
            s.splat_own(p);
        } else {
            s.splat(p);
        }
    }
    if let Some(m) = carried {
        let [x, y, w, hh] = m.rect;
        if !inside([x - m.shift[0], y - m.shift[1], w, hh], at) {
            s.splat_own(Splat::Drop { at, radius: DROP_RADIUS * scale, depth: TOUCH_DEPTH * scale * k });
        }
    }
}

/// 玻璃的速度变了，里面的水按惯性甩一下（见 Splat::Kick）：抽屉滑进来时水往后涌、停下时往前冲再荡回来，滚动时消息框里的水一下一下地晃。
/// 这一步的速度是这一步挪了多少除以两步之间隔了多久（真实的帧时刻，不按 Ticker 夹过的 dt）；上一步的速度按“挪之前在哪”认，
/// 停下来的玻璃这一步原样没挪，按原位认出来，速度从有变成零，同样甩一下。上一步还没有的玻璃（抽屉从窗口外滑进来，头一帧就带着速度）
/// 不知道它之前多快，不甩：当成从静止一下子加速的话，头一帧就是一道陡的涌潮。同一池（融在一起的几块）按平均甩一次，静水池不甩
#[allow(clippy::too_many_arguments)]
fn kicks(s: &mut Surface, last: &mut Vec<([f32; 4], [f32; 2])>, calm: &[u32], prev: &[Shape], shapes: &[Shape], movers: &[Mover], dt: f32, k: f32, scale: f32, wave: f32) {
    let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    let dt = dt.max(1e-3);
    let mut now = Vec::new();
    // 每池：速度变化之和、几块、池里一点
    let mut pools: Vec<(u32, [f32; 2], f32, [f32; 2])> = Vec::new();
    for sh in shapes {
        let shift = movers.iter().find(|m| near(m.rect, sh.rect)).map_or([0.0; 2], |m| m.shift);
        let v = shift.map(|c| c / dt);
        let [x, y, w, hh] = sh.rect;
        let before = [x - shift[0], y - shift[1], w, hh];
        let v0 = match last.iter().find(|(r, _)| near(*r, before)) {
            Some((_, v)) => *v,
            None if prev.iter().any(|p| near(p.rect, before)) => [0.0; 2],
            None => v,
        };
        if v != [0.0; 2] {
            now.push((sh.rect, v));
        }
        let dv = [v[0] - v0[0], v[1] - v0[1]];
        match pools.iter_mut().find(|p| p.0 == sh.pool) {
            Some(p) => {
                p.1 = [p.1[0] + dv[0], p.1[1] + dv[1]];
                p.2 += 1.0;
            }
            None => pools.push((sh.pool, dv, 1.0, [x + w * 0.5, y + hh * 0.5])),
        }
    }
    *last = now;
    let max = SLOSH_MAX * wave;
    for (pool, dv, n, at) in pools {
        let dv = dv.map(|c| c / n);
        let speed = dv[0].hypot(dv[1]);
        if speed < SLOSH_MIN * scale || speed > SLOSH_JUMP * scale || calm.contains(&pool) {
            continue;
        }
        let gain = -SLOSH_GAIN * k * (max / (speed * SLOSH_GAIN * k)).min(1.0);
        s.splat(Splat::Kick { at, pool, velocity: dv.map(|c| c * gain) });
    }
}

/// 指针落在静水池里（不起涟漪的玻璃）
fn calm_at(s: &Surface, calm: &[u32], at: [f32; 2]) -> bool {
    !calm.is_empty() && s.shape_at(at).is_some_and(|sh| calm.contains(&sh.pool))
}

fn inside([x, y, w, h]: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= x && p[0] < x + w && p[1] >= y && p[1] < y + h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_adjacent_shapes_are_bridged() {
        let mut g = GlassSettings::default();
        g.merge = 32.0;
        let scale = 1.0;
        // Two buttons 34x34 with 8px horizontal gap (like vn settings and close buttons)
        let shapes = vec![
            ([100.0, 100.0, 34.0, 34.0], 17.0),
            ([142.0, 100.0, 34.0, 34.0], 17.0),
        ];
        let bridged = bridged_shapes(&g, scale, 1, shapes.into_iter());
        // Original 2 shapes + 1 bridge shape = 3 shapes
        assert_eq!(bridged.len(), 3);
        assert_eq!(bridged[2].pool, 1);
        // The neck point between buttons (x = 138.0, y = 117.0) is inside the bridge shape
        let neck = [138.0, 117.0];
        assert!(inside(bridged[2].rect, neck));
    }

    #[test]
    fn unmerged_or_far_shapes_are_not_bridged() {
        let mut g = GlassSettings::default();
        g.merge = 0.0;
        let scale = 1.0;
        let shapes = vec![
            ([100.0, 100.0, 34.0, 34.0], 17.0),
            ([142.0, 100.0, 34.0, 34.0], 17.0),
        ];
        let bridged = bridged_shapes(&g, scale, 1, shapes.clone().into_iter());
        assert_eq!(bridged.len(), 2);

        // Gap exceeds fusion distance (0.5 * merge)
        g.merge = 10.0; // max_gap = 5.0, but gap is 8.0
        let bridged = bridged_shapes(&g, scale, 1, shapes.into_iter());
        assert_eq!(bridged.len(), 2);
    }
}
