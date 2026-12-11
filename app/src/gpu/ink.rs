//! 墨水（silky_fluid::Ink）接到界面上：设置按钮融进输入框时，从落点化开的那团墨（见 view/chat/bar_drag.rs）。
//! 一次只有一团：[`begin`] 记下这一团从哪落、落进哪个框，下一次画的时候在显卡上建网格、落墨，之后每帧推进一步、贴进窗口。
//! 网格按输入框的大小建，墨跟着流场卷开，只留在框的轮廓里

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use silky_flat::renderer::{float_targets_supported, on_idle_trim, CustomDraw, DrawContext, PrepareContext};
use silky_flat::{Pane, Px, Rect};
use silky_fluid::{Ink, InkParams, InkSplat};

use crate::motion::spring::Ticker;

/// 每格多少逻辑像素
const CELL: f32 = 3.0;
/// 贴着框的边往里渐隐多宽（逻辑像素）
const FEATHER: f32 = 6.0;
/// 落墨时往外喷的速度（逻辑像素 / 秒）与喷多久（秒，按平方减弱）：只喷一下的话墨卷一卷就停在落点附近，
/// 持续喷一小会儿才顺着框往两头走得开
const BURST: f32 = 1500.0;
const SPREAD_SEC: f32 = 0.3;
/// 流体的参数。压力解得准（切比雪夫加速）、墨的平流几乎不抹（MacCormack）之后：
/// - 封闭的框里喷流只卷成原地的一对对涡，墨走不开：框的两头开口，落点涌出的水（放大 2 倍）带着墨往外推。
///   到 2.5 倍墨会一直冲到框的两头、铺成一条；2 倍时停在落点两侧，与以前的范围相近；
/// - 涡量约束原来 18 是为了补双线性平流抹掉的小涡，平流不抹了还按 18 放大，格子尺度的涡会卷成一块块方形的回纹：降到 5；
/// - 墨不再被抹掉，同样的量看着浓两成多：落下的墨按 0.8 倍，每秒剩 35%
const PARAMS: InkParams = InkParams { vorticity: 5.0, velocity_keep: 0.3, dye_keep: 0.35, iterations: 24, substep: 1.0 / 120.0, open_ends: true, source_gain: 2.0 };
const DYE: f32 = 0.8;
/// 喷流的速度按框的宽度缩放（宽到这么多逻辑像素就是 BURST）：手机上输入框只有三百来像素宽，同样的喷流一下子冲到框的两头、
/// 从开口流走，墨还没卷开就没了，看着又稀又快；按宽度缩放后墨在框里走的比例与桌面上一样，铺得开、化得慢
const BURST_W: f32 = 720.0;
const BURST_MIN: f32 = 0.4;
/// 跟不上逐帧时（见 pace.rs）的退化：压力少解几遍、格子放大一半，子步长一点。再慢就不画流体，换回模糊的色块（supported）
const LIGHT_PARAMS: InkParams = InkParams { iterations: 12, substep: 1.0 / 60.0, ..PARAMS };
const LIGHT_CELL: f32 = 4.5;

/// 下一次画的时候要落的墨（逻辑像素，相对框的左上角）
struct Pending {
    at: [f32; 2],
    radius: f32,
    color: [f32; 4],
}

struct Host {
    ink: Option<Ink>,
    pending: Option<Pending>,
    /// 这一团墨落在哪（逻辑像素，相对框）、多大、什么时候落的：SPREAD_SEC 之内每帧接着喷
    source: Option<([f32; 2], f32, Instant)>,
    /// 框的大小与圆角（逻辑像素）
    size: [f32; 2],
    radius: f32,
    stepped: u64,
    ticker: Ticker,
}

static HOST: Mutex<Host> = Mutex::new(Host { ink: None, pending: None, source: None, size: [0.0; 2], radius: 0.0, stepped: 0, ticker: Ticker::new() });

fn host() -> MutexGuard<'static, Host> {
    HOST.lock().unwrap_or_else(PoisonError::into_inner)
}

fn trim() {
    if let Some(i) = host().ink.as_mut() {
        i.trim();
    }
}

/// 这台设备能不能画墨（要能渲染半精度浮点的贴图，也不能慢得厉害，见 pace.rs）；不能时调用方照旧画模糊的圆角矩形
pub(crate) fn supported() -> bool {
    float_targets_supported() && !super::pace::crawl()
}

/// 落一团墨：at 为落点（窗口逻辑像素），seed 为落下来那一块的大小，into 为框，color 为非预乘的颜色
pub(crate) fn begin(at: silky_flat::Point<Px>, seed: f32, into: Rect<Px>, radius: f32, color: silky_flat::Hsl) {
    let c = silky_flat::Srgba::from(color);
    let mut h = host();
    h.size = [f32::from(into.width), f32::from(into.height)];
    h.radius = radius;
    h.pending = Some(Pending {
        at: [f32::from(at.x - into.x), f32::from(at.y - into.y)],
        radius: seed * 0.5,
        color: [c.r * c.a * DYE, c.g * c.a * DYE, c.b * c.a * DYE, c.a * DYE],
    });
}

/// 画这一团墨：铺在框上，alpha 为此刻的浓度
pub(crate) fn paint(pane: &mut Pane, into: Rect<Px>, alpha: f32) {
    pane.draw_custom(into, Arc::new(InkDraw { alpha, scale: pane.scale_factor() }));
}

struct InkDraw {
    alpha: f32,
    scale: f32,
}

impl CustomDraw for InkDraw {
    fn label(&self) -> [&'static str; 3] {
        ["ink.prep", "ink.backdrop", "ink.draw"]
    }

    fn prepare(&self, cx: &mut PrepareContext<'_>) {
        let mut h = host();
        let h = &mut *h;
        // 头一次画，或显卡上下文换过（同 fluid.rs 的 register）：旧设备上那一团墨不要了
        if h.ink.as_ref().is_none_or(|i| !i.same_device(cx.device)) {
            if h.ink.is_none() {
                on_idle_trim(trim);
            }
            let mut ink = Ink::new(cx.device, cx.queue);
            ink.set_params(PARAMS);
            h.ink = Some(ink);
            h.source = None;
        }
        let Some(ink) = h.ink.as_mut() else { return };
        let s = self.scale;
        let burst = BURST * (h.size[0] / BURST_W).clamp(BURST_MIN, 1.0);
        if let Some(p) = h.pending.take() {
            let light = super::pace::slow();
            ink.set_params(if light { LIGHT_PARAMS } else { PARAMS });
            ink.reset([h.size[0] * s, h.size[1] * s], h.radius * s, if light { LIGHT_CELL } else { CELL } * s);
            ink.splat(InkSplat { at: [p.at[0] * s, p.at[1] * s], radius: p.radius * s, color: p.color, burst: burst * s, velocity: [0.0, 0.0] });
            h.source = Some((p.at, p.radius, silky_flat::now()));
            h.ticker.rest();
        }
        if cx.frame != h.stepped {
            h.stepped = cx.frame;
            if let Some((at, radius, t0)) = h.source {
                let e = silky_flat::now().saturating_duration_since(t0).as_secs_f32() / SPREAD_SEC;
                if e < 1.0 {
                    ink.splat(InkSplat { at: [at[0] * s, at[1] * s], radius: radius * s, color: [0.0; 4], burst: burst * s * (1.0 - e).powi(2), velocity: [0.0, 0.0] });
                } else {
                    h.source = None;
                }
            }
            let dt = h.ticker.dt(silky_flat::now());
            cx.timed("ink.step", |encoder| ink.step(encoder, dt));
            super::pace::frame(cx.frame);
        }
        let b = cx.info.bounds;
        ink.prepare_draw(cx.info.target_format, [b.x, b.y, b.width, b.height], cx.info.viewport, self.alpha * cx.info.opacity, FEATHER * s);
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        if let Some(ink) = host().ink.as_ref() {
            ink.draw(cx.pass);
        }
    }
}
