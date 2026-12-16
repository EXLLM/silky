//! 窗口：Pane 本体与几种编号、焦点键、触摸拖动、帧与绘制作用域这些小类型；构造，以及窗口状态的读写。

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use smallvec::SmallVec;

use crate::atlas::GlyphAtlas;
use crate::fast_hash::FastMap;
use crate::pane_surface::ReplayRc;
use crate::geometry::*;
use crate::input::*;
use crate::sway::Nodes;
use crate::platform::{NativePane, PaneOptions};
use crate::renderer::{GpuContext, Renderer};
use crate::scene::Scene;
use crate::typeset::Typesetter;
use crate::*;

use super::*;

/// 可以获得键盘焦点的编号。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct FocusKey(pub(super) u64);

impl FocusKey {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    pub fn is_focused(&self, pane: &Pane) -> bool {
        pane.focus == Some(*self)
    }
}

/// 触屏上哪种方向的平移算拖动这个区域（其余方向照常滚动）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TouchDrag {
    /// 横向的：竖着划过滑块仍是滚动列表
    Horizontal,
    /// 任何方向
    Any,
    /// 按住不放的（长按拿起来这类，靠鼠标按下后计时实现）：手指一碰就是鼠标按下，移动是按住拖动，抬起是松开，
    /// 从它开始的手势不再判定点按、平移、长按（见 TouchReader::hold）。不能放在要滚动的内容里
    Hold,
}

/// 一次触屏平移走到哪一步
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum TouchPan {
    #[default]
    None,
    /// 刚开始，还没看到方向
    Started,
    /// 就是滚动
    Scrolling,
    /// 落在按住拖的元素上：已换成鼠标拖动
    Dragging,
}

/// 摆放时确定的范围，查询时按当前动画层的位置换算。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputArea {
    pub(super) bounds: Rect<Px>,
    pub(super) layer: u32,
}

impl InputArea {
    pub fn on_screen(self, pane: &Pane) -> Rect<Px> {
        if self.layer == 0 {
            return self.bounds;
        }
        let v = pane.motion.value(self.layer);
        let s = pane.scale.max(0.01);
        let [dx, dy] = v.offset();
        let [x0, y0, x1, y1] = v.clip;
        let clip = Rect::new(Point::new(Px(x0 / s), Px(y0 / s)), Size::new(Px((x1 - x0) / s), Px((y1 - y0) / s)));
        self.bounds.offset(Point::new(Px(dx / s), Px(dy / s))).intersect(&clip)
    }
}

/// 模糊精灵的参数
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteBlur {
    /// 高斯的标准差（水平、竖直）
    pub sigma: Point<Px>,
    /// 覆盖率（或预乘的颜色）先乘上它再截到 1：模糊时细笔画不至于淡得看不见
    pub gain: f32,
    /// 自左向右渐显（窗口坐标）：.0 处透明，.1 之后不透明（smootherstep）
    pub fade: Option<(Px, Px)>,
}

/// 平表界面的一段图元用到的贴图（见 Pane::draw_flat）
pub enum FlatAux {
    None,
    Paths,
}

pub(super) type AfterPaint = Box<dyn FnOnce(&mut Pane, &mut Rt)>;

/// 重放多久一次
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Pace {
    Every,
    After(Duration),
    /// 搭车：别的原因出帧时顺带调用，自己不要帧
    Ride,
}

/// 窗口根交来的场景与重放回调。
#[derive(Default)]
pub(crate) struct Frame {
    pub scene: Scene,
    /// 各表登记的重放（见 Pane::replay_frames）
    pub replay: Vec<(u64, ReplayRc, Pace)>,
}

impl Frame {
    pub(super) fn clear(&mut self) {
        self.scene.clear();
        self.replay.clear();
    }

    /// 有要重放的（搭车的不算）
    pub(super) fn replays(&self) -> bool {
        self.replay.iter().any(|r| r.2 != Pace::Ride)
    }

    /// 重放的间隔：几处都登记时取最短的，有逐帧的就逐帧
    pub(super) fn replay_every(&self) -> Option<Duration> {
        let each = self.replay.iter().filter_map(|r| match r.2 {
            Pace::Every => Some(None),
            Pace::After(d) => Some(Some(d)),
            Pace::Ride => None,
        });
        each.reduce(|a, b| a.zip(b).map(|(a, b)| a.min(b))).flatten()
    }

}

thread_local! {
    /// 各窗口共用的显卡上下文
    pub(super) static GPU: std::cell::RefCell<Option<Rc<GpuContext>>> = const { std::cell::RefCell::new(None) };
}

/// 进程即将 exit 时调用：显卡上下文不再析构。glibc 的 exit 会先跑本线程的 TLS 析构，
/// 那时 wgpu 自己的 TLS（LockTrace）可能已经销毁，Queue::drop 访问它就会 panic 并中止。
/// 进程马上结束，泄漏这一份由系统回收
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn leak_gpu_at_exit() {
    GPU.with(|g| std::mem::forget(g.take()));
}

/// 不再用的显卡上下文趁线程还在时放掉（见 platform/headless.rs）
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn release_gpu() {
    GPU.with(|g| drop(g.take()));
}

/// 呈现之前告诉平台（Wayland 上登记帧回调）。不跟垂直同步时（帧率上限、解锁，见 frame_limit.rs）不登记：
/// 帧回调一登记，之后的重画请求就要等到下一次刷新，帧率被压回显示器的刷新率
pub(super) fn pre_present(platform: &dyn NativePane) {
    if !crate::frame_limit::free_running() {
        platform.pre_present();
    }
}

/// （裁切区，缩放）→ 设备像素的裁切区
pub(super) type ClipMemo = ((Rect<Px>, f32), [f32; 4]);
/// （颜色，不透明度）→ 乘过不透明度的 RGBA
pub(super) type RgbaMemo = ((Hsl, f32), [f32; 4]);

/// 一个表（见 Pane::tick）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TickHandle(pub(super) u64);

impl TickHandle {
    pub fn for_surface(id: u64) -> Self {
        assert!(id != 0);
        Self(id)
    }

    pub fn number(self) -> u64 {
        self.0
    }
}

/// 重放一帧之前调用（见 Pane::replay_frames）。返回 false 时不重放，重画登记它的表
pub(crate) type ReplayTick = Box<dyn FnMut(&mut Rt) -> bool>;

/// 焦点失去时的回调（blur 监听、关窗确认）
pub(super) type CloseHook = Box<dyn FnMut(&mut Pane, &mut Rt) -> bool>;

/// 染色栈的一层：颜色、程度，只染一条带时带的（中心, 半宽）（逻辑像素，见 Pane::with_ink_band）
pub(crate) type InkMix = (Hsl, f32, Option<(f32, f32)>);

/// 绘制一张表时继承的裁切、动画层与字形相位。
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct DrawScope {
    /// 悬停 / 按下时子元素的文字与路径（图标）染成的颜色与程度（由外到里），见 with_ink_band
    pub ink: SmallVec<[InkMix; 2]>,
    pub clip: DrawClip,
    /// 此刻画在哪一层动画里（0 是不动的根）
    pub motion: u32,
    pub opacity: f32,
    /// 文字模糊的 σ（逻辑像素）：有值时画出的字形都按它高斯模糊，见 with_text_blur
    pub text_blur: Option<f32>,
    /// 平移着的字形相对静止位置的竖直位移（设备像素），见 with_glyph_shift
    pub glyph_shift: f32,
    /// 字形取四个竖直相位合在一张里的块，见 with_text_phases
    pub text_phases: bool,
    /// 此刻的内容比静止时往右平移了多少（逻辑像素），见 with_motion_x
    pub motion_x: f32,
    /// 上下的软裁切（见 Scene::edge）
    pub edge: [f32; 4],
}

/// 裁切区（逻辑像素）。不在动的层里时三个都一样
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct DrawClip {
    /// 全部裁切区的交集
    pub content: Rect<Px>,
    /// 此刻这一层动画里的交集：实例记下的裁切区，层外的由层自己带着（见 motion.rs）
    pub local: Rect<Px>,
    /// 剔除用的范围：层外的裁切区按动画能走到的范围放宽后再交上层里的（见 cull_mask）
    pub cull: Rect<Px>,
}

impl DrawScope {
    pub(super) fn new(viewport: Size<Px>) -> Self {
        let all = Rect::new(Point::default(), viewport);
        Self {
            ink: SmallVec::new(),
            clip: DrawClip { content: all, local: all, cull: all },
            motion: 0,
            opacity: 1.0,
            text_blur: None,
            glyph_shift: 0.0,
            text_phases: false,
            motion_x: 0.0,
            edge: [0.0; 4],
        }
    }
}

/// 这一帧的清屏色：窗口背后透得出来时全透明（界面画出的 alpha 交给合成器混合），否则是窗口底色。
/// 界面要透明、交换链却只能不透明呈现时（Windows 的 DX12 / Vulkan、GL）还用底色：清成全透明的话，
/// 半透明的页面叠在黑底上，整页发暗发灰，也透不出桌面
pub(super) fn clear_color(transparent: bool, opaque: Srgba) -> Srgba {
    if transparent { Srgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 } } else { opaque }
}

pub struct Pane {
    /// 窗口里的屏（见 screen.rs）：平表、输入的分发
    pub(crate) screen: Option<Box<dyn crate::screen::Drive>>,
    pub(super) surface: Option<Surface>,
    pub(super) surface_ticks: FastMap<u64, bool>,
    pub(crate) removed: bool,
    pub(super) platform: Box<dyn NativePane>,
    pub(super) backends: wgpu::Backends,
    /// 帧由平台的垂直同步回调驱动（移动端、Wayland，见 Platform::prefers_mailbox）：交换链优先 Mailbox
    pub(super) mailbox: bool,
    /// 要了一帧总要等到下一次垂直同步才画（移动端，见 Platform::frames_wait_for_vsync）：隔着定时器的帧提前半个周期要（见 paced_next）
    pub(super) vsync_wait: bool,
    pub(super) late_frame_callback: bool,
    pub(super) renderer: Option<Renderer>,
    pub(super) motion_blur: Option<MotionBlur>,
    pub(super) typeset: Arc<Typesetter>,
    pub(super) atlas: GlyphAtlas,
    pub(super) frame_time: Instant,
    pub(super) frame_number: u64,
    pub(super) full: bool,
    /// 拼好的一帧
    pub(super) rendered: Frame,
    /// 各层动画（见 motion.rs）
    pub(crate) motion: Nodes,
    /// 还有没落定的层：之后的帧就算别的都没变，也按时刻再画一遍
    pub(super) motion_live: bool,
    pub(super) after_paint: Vec<AfterPaint>,
    /// 当前事件接收者的绘制层（见 request_frame）
    pub(super) dispatching: u64,
    /// 此刻外面的样子（见 DrawScope）
    pub(crate) at: DrawScope,
    /// 见 device_clip
    pub(super) clip_memo: std::cell::Cell<ClipMemo>,
    /// （颜色，不透明度）→ RGBA：一段文字的字形都是同一个颜色，见 rgba
    pub(super) rgba_memo: std::cell::Cell<RgbaMemo>,
    pub(super) viewport: Size<Px>,
    pub(super) scale: f32,
    /// 平台给的（未按 zoom 换算，见 visible_rect）
    pub(super) insets: Insets<Px>,
    /// 页面缩放：窗口里的一切按这么多倍画，逻辑视口相应变小（见 set_zoom）
    pub(super) zoom: f32,
    /// 缩放途中字形怎么取（见 GlyphZoom）
    pub(super) glyph_zoom: crate::text::GlyphZoom,
    /// 见 set_snap
    pub(super) snap_by: Option<Snap>,
    /// 见 set_hold_rewinds
    pub(super) hold_rewinds: bool,
    pub(super) touch_pan: TouchPan,
    pub(super) pointer: Point<Px>,
    pub(super) modifiers: Mods,
    pub(super) pressed_button: Option<Button>,
    pub(crate) focus: Option<FocusKey>,
    /// 要再画一帧（不见得有表要重画）
    pub(super) redraw: bool,
    /// 树在两帧之间重画过了（见 land_live），还没交给渲染器
    pub(super) landed: bool,
    /// rendered 的场景已经交给渲染器画过：接着画同一份时不必再传。画的时候取不到交换链图像的不算
    pub(super) uploaded: bool,
    /// 上一帧因为字形贴图集装满而补画过（见 draw 末尾）：一帧就要塞满整页的画面不再接着补，免得每帧清空、重画个不停
    pub(super) atlas_retried: bool,
    pub(super) surface_retry: super::frame_loop::SurfaceRetry,
    /// 上一帧画完时 dirty 还是真的（这一帧与它相连），见 frame_chained
    pub(super) chain_next: bool,
    pub(super) chained: bool,
    /// 同 chained，交给 on_each_frame 的回调
    pub(super) chained_now: Rc<std::cell::Cell<bool>>,
    pub(super) drawing: bool,
    pub(super) active: bool,
    pub(super) focus_held: bool,
    pub(super) should_close: Vec<CloseHook>,
    pub(super) cursor: CursorKind,
    pub(super) ime_dirty: bool,
    pub(super) ime_enabled: bool,
    /// 窗口底色（清屏色）。窗口背后透出来时清成全透明，见 clear_color
    pub(super) opaque_clear: Srgba,
    /// 界面要窗口背后透出来（交换链能不能按 alpha 呈现另说，见 Renderer::is_transparent）
    pub(super) transparent: bool,
    pub(super) last_frame: Instant,
    /// 等着空闲回收的任务在跑
    pub(super) trim_armed: bool,
    /// 正等着定时器要下一帧（见 request_frame_after）
    pub(super) pace_armed: bool,
    /// 上一次隔着定时器要的那一帧该在什么时候开始（见 paced_next）
    pub(super) pace_due: Option<Instant>,
    pub(super) pacing: AheadPacing,
    /// 帧率上限（见 frame_limit.rs）：上一帧开始的时刻，与正等着定时器补要的那一帧
    pub(super) cap_last: Option<Instant>,
    pub(super) cap_armed: bool,
    /// 动画的时刻按刷新锁相（见 frame_clock.rs）
    pub(super) frame_clock: crate::frame_clock::FrameClock,
    /// 这一帧开始时窗口所在显示器的刷新间隔：视图每帧都要问，每次都去查显示器不值得
    pub(super) refresh: Option<Duration>,
}

impl Pane {
    pub(crate) fn new(options: PaneOptions, rt: &mut Rt) -> Result<Self> {
        let platform = rt.platform.open_pane(&options)?;
        let handler = Handler { link: rt.link() };
        platform.set_handler(Box::new(handler));
        let viewport = platform.logical_size();
        let scale = platform.scale_factor();
        let insets = platform.insets();
        let active = platform.is_active();
        Ok(Self {
            screen: None,
            surface: None,
            surface_ticks: FastMap::default(),
            removed: false,
            platform,
            backends: rt.platform.gpu_backends(),
            mailbox: rt.platform.prefers_mailbox(),
            vsync_wait: rt.platform.frames_wait_for_vsync(),
            late_frame_callback: rt.platform.late_frame_callback(),
            renderer: None,
            motion_blur: None,
            typeset: rt.typeset.clone(),
            atlas: GlyphAtlas::new(),
            frame_time: crate::frame_clock::wall_now(),
            frame_number: 0,
            full: true,
            rendered: Frame::default(),
            motion: Nodes::default(),
            motion_live: false,
            after_paint: Vec::new(),
            dispatching: 0,
            at: DrawScope::new(viewport),
            clip_memo: std::cell::Cell::new(((Rect::default(), 0.0), [0.0; 4])),
            rgba_memo: std::cell::Cell::new(((Hsl::default(), 0.0), [0.0; 4])),
            viewport,
            scale,
            insets,
            zoom: 1.0,
            glyph_zoom: crate::text::GlyphZoom::Exact,
            snap_by: None,
            hold_rewinds: false,
            touch_pan: TouchPan::None,
            pointer: Point::new(Px(-1.0e4), Px(-1.0e4)),
            modifiers: Mods::default(),
            pressed_button: None,
            focus: None,
            redraw: true,
            landed: false,
            uploaded: false,
            atlas_retried: false,
            surface_retry: Default::default(),
            chain_next: false,
            chained: false,
            chained_now: Rc::default(),
            drawing: false,
            active,
            focus_held: false,
            should_close: Vec::new(),
            cursor: CursorKind::Arrow,
            ime_dirty: true,
            ime_enabled: false,
            opaque_clear: options.background,
            transparent: false,
            last_frame: crate::frame_clock::wall_now(),
            trim_armed: false,
            pace_armed: false,
            pace_due: None,
            pacing: AheadPacing::new(),
            cap_last: None,
            cap_armed: false,
            frame_clock: Default::default(),
            refresh: None,
        })
    }

    #[cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
    pub(crate) fn timed_layers_moving(&self) -> bool {
        self.motion.timed(self.frame_time)
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) fn layers_moving(&self) -> bool {
        self.motion_live
    }

    /// 离屏渲染的最后一帧（见 platform/headless.rs）
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) fn read_offscreen(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.renderer.as_ref()?.read_offscreen()
    }

    /// 下一帧从头来：表都重画，像素也都重画（见 platform/headless.rs 的 verify）
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) fn repaint_all(&mut self) {
        if let Some(r) = &mut self.renderer {
            r.forget_painted();
        }
        self.redraw_all();
    }

    pub fn snap_placement(&self, rest: Point<f64>, moved: Point<f64>, exact: Size<f32>) -> Rect<Px> {
        // 照 snap 对齐（同 Engine::place）
        let snap = self.snap();
        let (x, w) = snap.span(rest.x, exact.width, false);
        let (y, h) = snap.span(rest.y, exact.height, false);
        Rect::new(Point::new(Px((x + moved.x) as f32), Px((y + moved.y) as f32)), Size::new(Px(w), Px(h)))
    }

    pub fn paint_scope(&self) -> PaintScope {
        PaintScope(self.at.clone())
    }

    pub fn in_paint_scope<R>(&mut self, scope: &PaintScope, f: impl FnOnce(&mut Pane) -> R) -> R {
        let previous = std::mem::replace(&mut self.at, scope.0.clone());
        let result = f(self);
        self.at = previous;
        result
    }

    pub(crate) fn pending_ticks(&self) -> impl Iterator<Item = u64> + '_ {
        self.surface_ticks.keys().copied()
    }

    pub fn take_surface_tick(&mut self, id: TickHandle) -> Option<bool> {
        self.surface_ticks.remove(&id.0)
    }

    pub fn retain_surface_ticks(&mut self, mut live: impl FnMut(TickHandle) -> bool) {
        self.surface_ticks.retain(|&id, _| live(TickHandle(id)));
    }

    pub fn release_surface(&mut self, output: &Surface) {
        self.surface_ticks.remove(&output.id.0);
        for &id in output.motions.iter().chain(&output.old_motions) {
            self.motion.free(id);
        }
    }

    pub fn record_surface<R>(&mut self, output: &mut Surface, stage: Recording, ticking: bool, f: impl FnOnce(&mut Pane) -> R) -> R {
        let mut next = std::mem::replace(output, Surface::new(output.id));
        next.paint.replay[stage as usize..].iter_mut().for_each(Vec::clear);
        next.stage = stage;
        match stage {
            Recording::Prepare => next.next = false,
            Recording::Place => {
                next.old_motions = std::mem::take(&mut next.motions);
                for &id in &next.old_motions {
                    self.motion.free(id);
                }
            }
            Recording::Paint => {
                next.paint.scene.clear();
                next.paint.scene.node = self.at.motion;
                next.paint.scene.edge = self.at.edge;
            }
        }
        next.ticking = ticking;
        let parent = self.surface.replace(next);
        let result = f(self);
        let mut next = std::mem::replace(&mut self.surface, parent).expect("已登记绘制层");
        if stage == Recording::Paint {
            next.old_motions.clear();
        }
        *output = next;
        result
    }

    /// 下一个子表接在此刻画到的地方（见 Scene::children）
    pub(crate) fn leave_child_slot(&mut self) {
        self.surface.as_mut().expect("正在登记绘制层").paint.scene.leave_child_slot();
    }

    pub fn frame_number(&self) -> u64 {
        self.frame_number
    }

    pub fn begin_window_frame(&mut self) -> WindowFrame {
        let mut frame = std::mem::take(&mut self.rendered);
        frame.clear();
        WindowFrame(frame)
    }

    pub fn submit_frame(&mut self, frame: WindowFrame) {
        self.rendered = frame.0;
    }
}

impl Pane {
    /// 对运动中的图层做时间曝光，默认关闭。关闭后下一帧清除残影。
    pub fn set_motion_blur(&mut self, enabled: bool) {
        self.configure_motion_blur(enabled.then(MotionBlur::default));
    }

    /// 调整曝光时保留当前轨迹。传入 None 会关闭效果。
    pub fn configure_motion_blur(&mut self, settings: Option<MotionBlur>) {
        let settings = settings.map(MotionBlur::bounded).filter(|s| s.blur > 0. || s.trail > 0.);
        if self.motion_blur != settings {
            self.motion_blur = settings;
            self.redraw = true;
        }
    }
}

/// 运动曝光。两种强度按百分比表示，合计超过 100 时按比例分配。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionBlur {
    pub blur: f64,
    pub exposure_ms: f64,
    pub trail: f64,
    pub trail_ms: f64,
    /// 效果达到一半强度时的速度（设备像素/秒）
    pub half_speed: f64,
}

impl Default for MotionBlur {
    fn default() -> Self {
        Self { blur: 36., exposure_ms: 18., trail: 30., trail_ms: 84., half_speed: 190. }
    }
}

impl MotionBlur {
    pub fn bounded(self) -> Self {
        let d = Self::default();
        let limit = |v: f64, lo, hi, fallback| if v.is_finite() { v.clamp(lo, hi) } else { fallback };
        Self {
            blur: limit(self.blur, 0., 100., d.blur),
            exposure_ms: limit(self.exposure_ms, 4., 40., d.exposure_ms),
            trail: limit(self.trail, 0., 100., d.trail),
            trail_ms: limit(self.trail_ms, 24., 160., d.trail_ms),
            half_speed: limit(self.half_speed, 50., 800., d.half_speed),
        }
    }
}
