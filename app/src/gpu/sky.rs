//! 天空：silky_sky 算好的天空贴进窗口、人物受光、页面光影，接到界面的自定义绘制上。
//!
//! - [`SkyHost`]：一个窗口一份，抓着天空的引擎和场景时钟。根视图每帧告诉它这一幕是什么，第一个要画的自定义绘制在 prepare 里按时间更新一次。
//!   画天空的代价和窗口帧率无关：天空只有几十赫兹，别的帧贴一下现成的结果；
//! - [`SkyDraw`]：铺背景，帘幕的几片各画一次；
//! - [`LitActor`]：人物按天空打光（RigDraw、[`LitPicture`] 用它）；
//! - [`PageLightDraw`]：盖在页面最上面的一层光影，要背景拷贝，拷贝不了的 GL 环境没有这一层。
//!
//! 引擎要编译七八条管线、算噪声，第一次打开时放到后台线程，建好之前帘幕是黑的、人物是原样的。
//! 手机上 GL 的上下文只能在渲染线程上用，引擎只能在那里建：只有噪声放到后台线程算（见 SkyHost::ensure）

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use silky_flat::renderer::{float_targets_supported, BackdropContext, CustomDraw, DrawContext, PrepareContext, PrimitiveInfo};
use silky_flat::{wgpu, Bitmap};
use silky_sky::{ActorLight, ActorPaint, IceTune, Lighting, OpticsMask, PageInput, PageLight, Scene, Sky, SkyInput, SkyNoise};

use super::blit::{self, Quad};
use super::relight::LampHost;
use super::Custom;
use crate::data::store::{PageSettings, SkyScene};

/// 天空两次更新至少隔这么久（秒）：比这更快的窗口帧直接贴上一次的结果。实际的间隔见 update_interval
const UPDATE_MIN: f32 = 1.0 / 38.0;
/// 一次绘制留着的贴图绑定上限（见 RigDraw 的 MAX_PAINTS）
const MAX_PAINTS: usize = 8;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 天空多久更新一次与刷新周期（秒）：间隔是不短于 UPDATE_MIN 的整数个刷新周期（60Hz、120Hz 下 33 ms，90Hz 三个周期，144Hz 四个），
/// 页面别的地方都不动时窗口也按它重放（见 replay_every）。
/// 以前更新定在 31.25 ms、重放定在 32 ms，重放的间隔又按刷新周期往下取整（silky_flat 的 paced_next）：除了 60Hz，
/// 到点的那次重放总差一点没到 31.25 ms（120Hz 下 25 ms、144Hz 下 27.8 ms），天空要等再下一次重放才更新，
/// 高刷新率的屏幕上只剩十六到二十帧，中间那次重放整帧白画。
/// 森林背景包含连续 3D 相机移动，按屏幕原生刷新率（60Hz、120Hz、144Hz 等）逐帧更新以确保相机平滑无顿挫
fn update_interval(scene: Option<Scene>) -> (f32, f32) {
    let period = crate::motion::clock::display_refresh().unwrap_or(1.0 / 60.0).clamp(1.0 / 240.0, 1.0 / 20.0);
    if scene == Some(Scene::Forest) {
        (period, period)
    } else {
        (interval_at(period), period)
    }
}

fn interval_at(period: f32) -> f32 {
    (UPDATE_MIN / period - 1e-3).ceil().max(1.0) * period
}

/// 窗口上重放一帧的间隔：页面别的地方都不动时，靠它让天空动起来
pub(crate) fn replay_every(scene: Option<Scene>) -> Duration {
    Duration::from_secs_f32(update_interval(scene).0)
}

fn scene_of(s: SkyScene) -> Option<Scene> {
    match s {
        SkyScene::Clear => Some(Scene::Clear),
        SkyScene::Rain => Some(Scene::Rain),
        SkyScene::Sunset => Some(Scene::Sunset),
        SkyScene::Stars => Some(Scene::Stars),
        SkyScene::Aurora => Some(Scene::Aurora),
        SkyScene::Forest => Some(Scene::Forest),
        SkyScene::AfterRain => Some(Scene::AfterRain),
        SkyScene::Dusk => Some(Scene::Dusk),
        SkyScene::Off => None,
    }
}

/// 这一幕的光影强度
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tune {
    actor: f32,
    actor_shadow: f32,
    /// 原画上画好的明暗保留几成（见 actor.wgsl 的 art）
    actor_keep: f32,
    /// 眼睛里真实的反光有几成
    actor_eyes: f32,
    rays: f32,
    shadow: f32,
    page: f32,
    speed: f32,
    optics: OpticsMask,
}

/// 设置里大气光学的逐项开关
fn optics_of(p: &PageSettings) -> OpticsMask {
    OpticsMask {
        halo22: p.optics_halo22,
        halo46: p.optics_halo46,
        arcs: p.optics_arcs,
        sundog: p.optics_sundog,
        sundog_ring: p.optics_sundog_ring,
        zenith_arc: p.optics_zenith_arc,
        horizon_arc: p.optics_horizon_arc,
        iridescence: p.optics_iridescence,
        twilight_rays: p.optics_twilight_rays,
        noctilucent: p.optics_noctilucent,
        afterglow: p.optics_afterglow,
        parry: p.optics_parry,
        corona: p.optics_corona,
        pillar: p.optics_pillar,
        rainbow: p.optics_rainbow,
        earth_shadow: p.optics_earth_shadow,
        mirage: p.optics_mirage,
        sundog120: p.optics_sundog120,
        lateral: p.optics_lateral,
        ice: IceTune {
            amount: [p.ice_random, p.ice_plate, p.ice_column, p.ice_parry, p.ice_pillar],
            plate_ratio: p.ice_plate_ratio,
            plate_tilt: p.ice_plate_tilt,
            column_ratio: p.ice_column_ratio,
            column_tilt: p.ice_column_tilt,
            parry_spin: p.ice_parry_spin,
            pillar_tilt: p.ice_pillar_tilt,
        },
    }
}

struct Clock {
    /// 场景时钟（秒）：按流动速度走，速度为 0 时停住
    time: f32,
    last: Option<Instant>,
}

impl Clock {
    fn advance(&mut self, now: Instant, scene: Scene, speed: f32, period: f32) -> f32 {
        if let Some(last) = self.last.replace(now) {
            let elapsed = now.saturating_duration_since(last).as_secs_f32();
            // 森林暂停很久后，从下一帧的位置接着走。8 倍速补 250 ms 会让相机和人物受光一下跳两秒。
            let step = if scene == Scene::Forest && elapsed >= 0.25 { period } else { elapsed.min(0.25) };
            self.time += step * speed;
        }
        self.time
    }
}

#[derive(Default)]
struct Engine {
    sky: Option<(Arc<wgpu::Device>, Sky)>,
    page: Option<PageLight>,
}

pub(crate) struct SkyHost {
    engine: Mutex<Engine>,
    building: AtomicBool,
    /// 手机上后台线程算好的噪声，等渲染线程拿去建引擎（见 ensure）
    noise: Mutex<Option<SkyNoise>>,
    state: Mutex<(Option<Scene>, Tune)>,
    clock: Mutex<Clock>,
    /// 上一次更新天空的时刻、结果的尺寸、用的是哪一幕、画的时候有没有大气光学现象、算没算偏振
    updated: Mutex<(Option<Instant>, [u32; 2], Option<Scene>, OpticsMask, bool)>,
    /// 合成时另外算偏振（偏振玻璃透过膜看天空，见 set_polar）
    polar: AtomicBool,
}

/// 这一帧铺进窗口的天空的偏振（SkyDraw 的 prepare 填，偏振玻璃读，见 optic.rs）：屏幕坐标里的 q、u 与色调映射的斜率（Sky::polar_view），
/// 天空贴在窗口的哪个矩形里（设备像素）。窗口的 alpha 这一帧记着每处盖住天空的比例
#[derive(Clone)]
pub(crate) struct SkyPolar {
    pub(crate) view: wgpu::TextureView,
    /// 天空自己的颜色（Sky::view，sRGB 编码）
    pub(crate) color: wgpu::TextureView,
    pub(crate) rect: [f32; 4],
    frame: u64,
    viewport: [u32; 2],
}

static SKY_POLAR: Mutex<Option<SkyPolar>> = Mutex::new(None);

#[cfg(test)]
impl SkyPolar {
    /// 测试里直接给天空的偏振与颜色
    pub(crate) fn new(view: wgpu::TextureView, color: wgpu::TextureView, rect: [f32; 4]) -> Self {
        Self { view, color, rect, frame: 0, viewport: [0; 2] }
    }
}

/// 这一帧（frame、窗口尺寸对得上）铺着的、算着偏振的天空
pub(crate) fn sky_polar(frame: u64, viewport: [u32; 2]) -> Option<SkyPolar> {
    lock(&SKY_POLAR).as_ref().filter(|p| p.frame == frame && p.viewport == viewport).cloned()
}

impl SkyHost {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            engine: Mutex::default(),
            building: AtomicBool::new(false),
            noise: Mutex::new(None),
            state: Mutex::new((None, Tune { actor: 1.0, actor_shadow: 1.0, actor_keep: 1.0, actor_eyes: 1.0, rays: 1.0, shadow: 1.0, page: 1.0, speed: 1.0, optics: OpticsMask::default() })),
            clock: Mutex::new(Clock { time: 40.0, last: None }),
            updated: Mutex::new((None, [0; 2], None, OpticsMask::default(), false)),
            polar: AtomicBool::new(false),
        })
    }

    /// 天空要不要另外算偏振（偏振玻璃的“看天空、水面的偏振”，窗口不透明时）。关着时天空与界面逐位照旧
    pub(crate) fn set_polar(&self, on: bool) {
        self.polar.store(on, Ordering::Relaxed);
    }

    /// 这一帧的设置。page 里没有选天空，或这台设备画不了时 scene() 为 None
    pub(crate) fn set(&self, p: &PageSettings, shown: bool) {
        let scene = scene_of(p.sky).filter(|_| shown && float_targets_supported());
        *lock(&self.state) = (scene, Tune { actor: p.sky_actor, actor_shadow: p.sky_actor_shadow, actor_keep: p.sky_actor_keep, actor_eyes: p.sky_actor_eyes, rays: p.sky_rays, shadow: p.sky_shadow, page: p.sky_page, speed: p.sky_speed, optics: optics_of(p) });
        if scene.is_none() {
            // 关掉了：下次打开时间接着走，不补这段时间
            lock(&self.clock).last = None;
        }
        if scene_of(p.sky).is_none() {
            self.release();
        }
    }

    pub(crate) fn scene(&self) -> Option<Scene> {
        lock(&self.state).0
    }

    /// 天空在动，窗口要一直出帧。森林在后台准备时也要：得有人去取准备好的结果
    pub(crate) fn animating(&self) -> bool {
        let (scene, tune) = *lock(&self.state);
        scene.is_some_and(|scene| tune.speed > 0.0 || !lock(&self.engine).sky.as_ref().is_some_and(|(_, s)| s.ready_for(scene)))
    }

    /// 已有完整的背景和光照可用
    pub(crate) fn ready(&self) -> bool {
        lock(&self.engine).sky.as_ref().is_some_and(|(_, s)| s.ready())
    }

    /// 铺背景的一段绘制
    pub(crate) fn background(self: &Arc<Self>) -> Custom {
        Custom::new(Arc::new(SkyDraw { host: self.clone(), paints: Mutex::new(Vec::new()), polar: AtomicBool::new(false) }))
    }

    /// 没有这一幕了：放掉引擎，它占着几十 MB 显存
    fn release(&self) {
        *lock(&self.engine) = Engine::default();
        *lock(&self.updated) = (None, [0; 2], None, OpticsMask::default(), false);
    }

    /// 引擎还没建时建一个：桌面上放到后台线程，手机上 GL 的上下文只能在一个线程上用。
    /// format 为窗口目标的格式：桌面上顺带把人物受光的管线按它建好（见 LitActor），第一次有人物登场时不必在界面线程上现建
    fn ensure(self: &Arc<Self>, device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, format: wgpu::TextureFormat) {
        {
            let mut e = lock(&self.engine);
            if e.sky.as_ref().is_some_and(|(d, _)| Arc::ptr_eq(d, device)) {
                return;
            }
            // 显卡换了（重置）：旧的都作废
            *e = Engine::default();
        }
        if cfg!(any(target_os = "android", target_os = "ios")) {
            // 噪声在后台线程算（手机上要几百毫秒），算好之前这几帧天空先不画（animating 一直要帧，算好后的下一帧接着建）
            if let Some(noise) = lock(&self.noise).take() {
                let sky = Sky::with_noise(device, queue, noise);
                lock(&self.engine).sky = Some((device.clone(), sky));
                self.building.store(false, Ordering::Release);
                return;
            }
            if self.building.swap(true, Ordering::AcqRel) {
                return;
            }
            let host = self.clone();
            let run = move || *lock(&host.noise) = Some(SkyNoise::generate());
            if let Err(e) = std::thread::Builder::new().name("silky_sky_noise".into()).spawn(run) {
                eprintln!("无法启动天空噪声的后台线程：{e}");
                let sky = Sky::new(device, queue);
                lock(&self.engine).sky = Some((device.clone(), sky));
                self.building.store(false, Ordering::Release);
            }
            return;
        }
        if self.building.swap(true, Ordering::AcqRel) {
            return;
        }
        let (host, device, queue) = (self.clone(), device.clone(), queue.clone());
        let run = move || {
            let sky = Sky::new(&device, &queue);
            // 人物受光的管线建一次要二三十毫秒：放在界面线程上的话，人物登场的头一帧卡住，一下子滑进来一大截。管线由天空留着，这里建的这份随即丢掉
            drop(ActorLight::new(silky_sky::Lighting::Sky(&sky), &device, format));
            lock(&host.engine).sky = Some((device, sky));
            host.building.store(false, Ordering::Release);
        };
        if let Err(e) = std::thread::Builder::new().name("silky_sky".into()).spawn(run) {
            eprintln!("无法启动天空的后台线程：{e}");
            self.building.store(false, Ordering::Release);
        }
    }

    /// 这一帧更新天空（到时间了才真的画）。画过至少一帧时返回 true
    fn update(self: &Arc<Self>, cx: &mut PrepareContext<'_>) -> bool {
        let (scene, tune) = *lock(&self.state);
        let Some(scene) = scene else { return self.ready();
        };
        self.ensure(cx.device, cx.queue, cx.info.target_format);
        let now = silky_flat::now();
        let viewport = cx.info.viewport;
        let (every, period) = update_interval(Some(scene));
        let time = lock(&self.clock).advance(now, scene, tune.speed, period);
        let mut updated = lock(&self.updated);
        let (last, size, drawn, optics, polar) = *updated;
        let polar_now = self.polar.load(Ordering::Relaxed);
        let mut engine = lock(&self.engine);
        // 还在准备（森林）、冰晶的晕与弧还在后台算：时钟停着也要接着取
        let waiting = engine.sky.as_ref().is_some_and(|(_, s)| !s.ready_for(scene) || !s.halos_ready());
        // 帧的时刻按刷新周期走，差半个周期以内算到点：定时器重放的帧按真实时间，早到一点也不该错过
        let due = last.is_none_or(|t| now.saturating_duration_since(t).as_secs_f32() >= every - 0.5 * period && (tune.speed > 0.0 || waiting));
        // 大气光学现象的开关变了也要重画：时钟停着（速度为 0）时不然要等到下一个周期才生效
        if !due && size == viewport && drawn == Some(scene) && optics == tune.optics && polar == polar_now {
            return engine.sky.as_ref().is_some_and(|(_, s)| s.ready());
        }
        let Some((_, sky)) = engine.sky.as_mut() else { return false;
        };
        sky.set_polar(polar_now);
        sky.update(cx.encoder, &SkyInput { scene, width: viewport[0], height: viewport[1], time, speed: tune.speed, detail: super::pace::detail(), optics: tune.optics });
        // 天空画不完时降它的内部分辨率（见 pace.rs）：只看接连按时更新的那些次
        if tune.speed > 0.0 && drawn == Some(scene) && size == viewport && sky.ready_for(scene) {
            super::pace::sky(every);
        }
        *updated = (Some(now), viewport, Some(scene), tune.optics, polar_now);
        sky.ready()
    }

    fn tune(&self) -> Tune {
        lock(&self.state).1
    }
}

type PaintKey = [u32; 7];

fn paint_key(info: &PrimitiveInfo) -> PaintKey {
    let b = info.bounds;
    let [x, y, w, h, o] = [b.x, b.y, b.width, b.height, info.opacity].map(f32::to_bits);
    [x, y, w, h, o, info.viewport[0], info.viewport[1]]
}

/// 铺天空：把合成好的结果贴进显示框
struct SkyDraw {
    host: Arc<SkyHost>,
    paints: Mutex<Vec<(PaintKey, wgpu::TextureView, blit::Bound)>>,
    /// 这一帧天空算着偏振：按 Blit::draw_sky 铺（见 SkyPolar）
    polar: AtomicBool,
}

impl CustomDraw for SkyDraw {
    fn label(&self) -> [&'static str; 3] {
        ["sky.prep", "sky.backdrop", "sky.draw"]
    }

    fn prepare(&self, cx: &mut PrepareContext<'_>) {
        self.polar.store(false, Ordering::Relaxed);
        if !self.host.update(cx) {
            return;
        }
        let info = cx.info;
        let key = paint_key(&info);
        let engine = lock(&self.host.engine);
        let Some(view) = engine.sky.as_ref().and_then(|(_, s)| s.view()) else { return;
        };
        if let Some(pv) = engine.sky.as_ref().and_then(|(_, s)| s.polar_view()) {
            let b = info.bounds;
            self.polar.store(true, Ordering::Relaxed);
            *lock(&SKY_POLAR) = Some(SkyPolar { view: pv.clone(), color: view.clone(), rect: [b.x, b.y, b.width, b.height], frame: cx.frame, viewport: info.viewport });
        }
        let mut paints = lock(&self.paints);
        // 森林还在准备时可能先用旧尺寸的天空；新纹理到了，同一个显示框也要改绑新纹理
        paints.retain(|(_, texture, _)| texture == view);
        if paints.iter().any(|(k, _, _)| *k == key) {
            return;
        }
        let b = info.bounds;
        let quad = Quad {
            rect: [b.x, b.y, b.width, b.height],
            uv: [0.0, 0.0, 1.0, 1.0],
            viewport: info.viewport.map(|v| v as f32),
            opacity: info.opacity,
            opaque: 1.0,
            bicubic: 0.0,
            dither: if info.target_format == wgpu::TextureFormat::Rgba16Float { 0.0 } else { 1.0 },
            fade: [0.0; 2],
            tint: [0.0; 4],
            shade: 1.0,
            mask_radius: 0.0,
            mask_feather: 0.0,
            mask_inset: 0.0,
            mask: [0.0; 4],
            mask2: [0.0; 4],
        };
        let group = blit::blit(cx.device, info.target_format).bind(view, quad);
        if paints.len() >= MAX_PAINTS {
            paints.remove(0);
        }
        paints.push((key, view.clone(), group));
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        let key = paint_key(&cx.info);
        let paints = lock(&self.paints);
        if let Some((_, _, group)) = paints.iter().find(|(k, _, _)| *k == key) {
            let blit = blit::blit(cx.device, cx.info.target_format);
            if self.polar.load(Ordering::Relaxed) {
                blit.draw_sky(cx.pass, group);
            } else {
                blit.draw(cx.pass, group);
            }
        }
    }
}

#[derive(Clone)]
pub(crate) enum ActorLighting {
    Sky(Arc<SkyHost>),
    Lamp(Arc<LampHost>),
}

impl PartialEq for ActorLighting {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Sky(a), Self::Sky(b)) => Arc::ptr_eq(a, b),
            (Self::Lamp(a), Self::Lamp(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl ActorLighting {
    pub(crate) fn ready(&self) -> bool {
        match self {
            Self::Sky(host) => host.ready(),
            Self::Lamp(_) => true,
        }
    }
}

/// 一个人物受的光：静态立绘和动态形象共用
pub(crate) struct LitActor {
    host: ActorLighting,
    light: Mutex<Option<(Arc<wgpu::Device>, wgpu::TextureFormat, ActorLight)>>,
    /// 这一个人物的几次贴图：显示框 → 位置，带最近一次贴它的帧号
    slots: Mutex<Vec<(PaintKey, u64)>>,
}

impl LitActor {
    pub(crate) fn new(host: ActorLighting) -> Self {
        Self { host, light: Mutex::new(None), slots: Mutex::new(Vec::new()) }
    }

    pub(crate) fn host(&self) -> &ActorLighting {
        &self.host
    }

    /// 准备一次贴图。source 是预乘 alpha 的纹理，用到其中 uv 这一块；redo 为真时它的内容变了，轮廓图要重做。
    /// layered 为 2D Rig 按网格画好的形体（silky_rig 的 Rendered::shape）或立绘按深度分好层的形体：有它就不按轮廓充气。
    /// albedo 为去掉画上明暗的来源（立绘有，见 LitPicture），没有时按原画受光；material 为材质图（silky_sky 的 materials.rs 的约定），没有时全身一种材质；
    /// eyes 为每只眼的圆（silky_rig 的 Rendered::eyes，source 的归一化坐标），角膜按它反光。
    /// 天空还没准备好时返回 false，调用方照原样画
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(&self, cx: &mut PrepareContext<'_>, source: &wgpu::TextureView, layered: Option<&wgpu::TextureView>, albedo: Option<&wgpu::TextureView>,
        material: Option<&wgpu::TextureView>, eyes: &[[f32; 4]],
        uv: [f32; 2], redo: bool, rect: [f32; 4], actor_height: f32, shade: f32) -> bool {
        let eyes = silky_sky::eyes(eyes);
        let prepare = |cx: &mut PrepareContext<'_>, lighting: Lighting<'_>, [strength, shadow, keep, eye_shine]: [f32; 4], clip| {
            let paint = ActorPaint { rect, uv: [0.0, 0.0, uv[0], uv[1]], viewport: cx.info.viewport.map(|v| v as f32), opacity: cx.info.opacity, shade, strength, shadow, keep, eyes, eye_shine };
            self.prepare_lit(cx, lighting, source, layered, albedo, material, redo, &paint, clip, actor_height);
        };
        match &self.host {
            ActorLighting::Sky(host) => {
                if !host.update(cx) {
                    return false;
                }
                let engine = lock(&host.engine);
                let Some((_, sky)) = engine.sky.as_ref().filter(|(_, sky)| sky.view().is_some()) else { return false };
                let tune = host.tune();
                prepare(cx, Lighting::Sky(sky), [tune.actor, tune.actor_shadow, tune.actor_keep, tune.actor_eyes], None);
                true
            }
            ActorLighting::Lamp(host) => {
                let Some(clip) = cx.info.visible_rect() else { return false };
                host.prepare(cx, |cx, lamp, look, [keep, eye_shine]| {
                    prepare(cx, Lighting::Lamp(lamp), [look.strength, 1.0, keep, eye_shine], Some(clip));
                }).is_some()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_lit(&self, cx: &mut PrepareContext<'_>, lighting: Lighting<'_>, source: &wgpu::TextureView, layered: Option<&wgpu::TextureView>, albedo: Option<&wgpu::TextureView>,
        material: Option<&wgpu::TextureView>, redo: bool, paint: &ActorPaint, clip: Option<[u32; 4]>, actor_height: f32) {
        let info = cx.info;
        let mut light = lock(&self.light);
        let fresh = light.as_ref().is_none_or(|(d, f, _)| !Arc::ptr_eq(d, cx.device) || *f != info.target_format);
        if fresh {
            *light = Some((cx.device.clone(), info.target_format, ActorLight::new(lighting, cx.device, info.target_format)));
        }
        let (_, _, actor) = light.as_mut().expect("刚建好");
        if redo || fresh {
            let uv = [paint.uv[2], paint.uv[3]];
            let display = [paint.rect[2], paint.rect[3]];
            match layered {
                Some(layered) => actor.update_layered_cropped(cx.device, cx.queue, cx.encoder, source, layered, uv, display, actor_height),
                None => actor.update_shape(cx.device, cx.queue, cx.encoder, source, uv, display),
            }
        }
        let key = paint_key(&info);
        let mut slots = lock(&self.slots);
        // 新的显示框顶掉最久没贴的那一格，原地换：原来删掉第一格再追加，别的显示框的位置跟着挪一格，
        // 这一帧已经贴好的那一片画的时候按新位置取到的是别人的参数（滑动、淡入时每帧都是新的显示框）
        let slot = match slots.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None if slots.len() < ActorLight::SLOTS as usize => {
                slots.push((key, cx.frame));
                slots.len() - 1
            }
            None => {
                let i = slots.iter().enumerate().min_by_key(|(_, (_, f))| *f).map_or(0, |(i, _)| i);
                slots[i].0 = key;
                i
            }
        };
        slots[slot].1 = cx.frame;
        actor.paint_clipped(cx.device, cx.queue, cx.encoder, lighting, source, albedo, material, slot as u32, cx.frame, paint, clip);
    }

    /// 贴进窗口。这一块没有准备过时返回 false
    pub(crate) fn draw(&self, cx: &mut DrawContext<'_, '_>) -> bool {
        let key = paint_key(&cx.info);
        let Some(slot) = lock(&self.slots).iter().position(|(k, _)| *k == key) else { return false;
        };
        let device = cx.device;
        let mut draw = |lighting: Lighting<'_>| {
            let light = lock(&self.light);
            let Some((_, _, actor)) = light.as_ref().filter(|(d, _, _)| Arc::ptr_eq(d, device)) else { return false };
            actor.draw(cx.pass, lighting, slot as u32);
            true
        };
        match &self.host {
            ActorLighting::Sky(host) => lock(&host.engine).sky.as_ref().is_some_and(|(_, sky)| draw(Lighting::Sky(sky))),
            ActorLighting::Lamp(host) => host.with_lamp(device, |lamp| draw(Lighting::Lamp(lamp))).unwrap_or(false),
        }
    }
}

/// 立绘去光之后的两份，都与贴图同样大小、预乘 alpha 的 RGBA（后台算好，见 vn_cast.rs 的 delight_later）
pub(crate) struct SpriteArt {
    /// 去掉画上明暗的反照率（silky_sky 的 delight.rs）
    pub(crate) albedo: Vec<u8>,
    /// 材质图（silky_sky 的 materials.rs）
    pub(crate) materials: Vec<u8>,
}

/// 受光的立绘（见 vn_cast.rs 的 Picture）：着色器要读一张预乘 alpha 的纹理，立绘的贴图（预乘的 RGBA）另传一次，
/// 在显卡上做 mipmap（silky_flat::renderer::generate_mips）：显示得比原图小多少，着色器都按缩放挑一级取样（见 actor.wgsl 的 source）。
/// 后台按深度分好层的形体（silky_sky 的 sprite.rs）到了就传上去，之后按它受光（与 2D Rig 按网格画好的形体同一个约定），不再整体充气；
/// 去掉画上明暗的那一份（silky_sky 的 delight.rs）与材质图（materials.rs）到了也传上去，同样做 mipmap，受光时当反照率、分材质
pub(crate) struct LitPicture {
    actor: LitActor,
    image: Arc<Bitmap>,
    texture: Mutex<Option<(Arc<wgpu::Device>, wgpu::TextureView)>>,
    layers: Arc<OnceLock<Arc<silky_sky::SpriteShape>>>,
    /// 传上去的分层形体
    layered: Mutex<Option<wgpu::TextureView>>,
    art: Arc<OnceLock<Arc<SpriteArt>>>,
    /// 传上去的去光的那一份、材质图
    albedo: Mutex<Option<(wgpu::TextureView, wgpu::TextureView)>>,
    /// 上次求轮廓时的显示尺寸（设备像素）：轮廓图按显示尺寸做，变了（窗口改大小）要重做
    shaped: Mutex<[f32; 2]>,
    shade: AtomicU32,
}

impl LitPicture {
    pub(crate) fn new(host: ActorLighting, image: Arc<Bitmap>, layers: Arc<OnceLock<Arc<silky_sky::SpriteShape>>>,
        art: Arc<OnceLock<Arc<SpriteArt>>>,
    ) -> Self {
        Self {
            actor: LitActor::new(host),
            image,
            texture: Mutex::new(None),
            layers,
            layered: Mutex::new(None),
            art,
            albedo: Mutex::new(None),
            shaped: Mutex::new([0.0; 2]),
            shade: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    pub(crate) fn lighting(&self) -> &ActorLighting {
        self.actor.host()
    }

    /// 分好层的形体传成一张半精度的纹理（silky_rig 的 SHAPE_FORMAT）
    fn upload_layers(device: &wgpu::Device, queue: &wgpu::Queue, shape: &silky_sky::SpriteShape) -> wgpu::TextureView {
        let size = wgpu::Extent3d { width: shape.width, height: shape.height, depth_or_array_layers: 1 };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lit_picture_layers"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let px: Vec<u16> = shape.texels.iter().flatten().map(|&v| half::f16::from_f32(v).to_bits()).collect();
        queue.write_texture(texture.as_image_copy(), bytemuck::cast_slice(&px), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(shape.width * 8), rows_per_image: Some(shape.height) }, size);
        texture.create_view(&Default::default())
    }

    pub(crate) fn set_shade(&self, shade: f32) {
        self.shade.store(shade.to_bits(), Ordering::Relaxed);
    }

    fn upload(&self, device: &Arc<wgpu::Device>, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder) -> wgpu::TextureView {
        let sz = self.image.size();
        let (w, h) = (sz.width.max(1) as u32, sz.height.max(1) as u32);
        let px = Some(self.image.pixels()).filter(|b| b.len() >= (w * h * 4) as usize);
        Self::upload_rgba(device, queue, encoder, w, h, px)
    }

    /// 一张预乘 alpha 的 RGBA（w×h）传成带 mipmap 的纹理；px 为 None 时是空的
    fn upload_rgba(device: &Arc<wgpu::Device>, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, w: u32, h: u32, px: Option<&[u8]>) -> wgpu::TextureView {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lit_picture"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: silky_flat::renderer::mip_levels(w, h),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        if let Some(px) = px {
            queue.write_texture(
                texture.as_image_copy(),
                px,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            silky_flat::renderer::generate_mips(device, encoder, &texture);
        }
        texture.create_view(&Default::default())
    }
}

impl CustomDraw for LitPicture {
    fn label(&self) -> [&'static str; 3] {
        ["lit_picture.prep", "lit_picture.backdrop", "lit_picture.draw"]
    }

    fn prepare(&self, cx: &mut PrepareContext<'_>) {
        let mut texture = lock(&self.texture);
        let fresh = texture.as_ref().is_none_or(|(d, _)| !Arc::ptr_eq(d, cx.device));
        if fresh {
            *texture = Some((cx.device.clone(), self.upload(cx.device, cx.queue, cx.encoder)));
            *lock(&self.layered) = None;
            *lock(&self.albedo) = None;
        }
        let view = texture.as_ref().expect("立绘贴图已上传").1.clone();
        drop(texture);
        let mut layered = lock(&self.layered);
        let arrived = match (layered.is_none(), self.layers.get()) {
            (true, Some(shape)) => {
                *layered = Some(Self::upload_layers(cx.device, cx.queue, shape));
                true
            }
            _ => false,
        };
        let b = cx.info.bounds;
        let rect = [b.x, b.y, b.width, b.height];
        let redo = {
            let mut shaped = lock(&self.shaped);
            let changed = (shaped[0] - rect[2]).abs() > 0.5 || (shaped[1] - rect[3]).abs() > 0.5;
            let redo = fresh || changed || arrived;
            if redo {
                *shaped = [rect[2], rect[3]];
            }
            redo
        };
        let mut albedo = lock(&self.albedo);
        if albedo.is_none() {
            if let Some(art) = self.art.get() {
                let sz = self.image.size();
                let (w, h) = (sz.width.max(1) as u32, sz.height.max(1) as u32);
                let n = (w * h * 4) as usize;
                if art.albedo.len() >= n && art.materials.len() >= n {
                    let upload =
                        |px: &[u8], cx: &mut PrepareContext<'_>| Self::upload_rgba(cx.device, cx.queue, cx.encoder, w, h, Some(px));
                    *albedo = Some((upload(&art.albedo, cx), upload(&art.materials, cx)));
                }
            }
        }
        let (albedo, material) = albedo.as_ref().map(|(a, m)| (a, m)).unzip();
        self.actor.prepare(cx, &view, layered.as_ref(), albedo,
            material, &[], [1.0, 1.0], redo, rect, rect[3], f32::from_bits(self.shade.load(Ordering::Relaxed)));
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        self.actor.draw(cx);
    }
}

/// 页面上的光影：盖在对话页、舞台最上面。alpha 为淡入的进度
pub(crate) struct PageLightDraw {
    host: Arc<SkyHost>,
    alpha: f32,
}

impl PageLightDraw {
    pub(crate) fn new(host: Arc<SkyHost>, alpha: f32) -> Self {
        Self { host, alpha }
    }
}

impl CustomDraw for PageLightDraw {
    fn label(&self) -> [&'static str; 3] {
        ["page_light.prep", "page_light.backdrop", "page_light.draw"]
    }

    fn backdrop(&self) -> bool {
        true
    }

    fn filter_backdrop(&self, cx: &mut BackdropContext<'_>) {
        let opacity = cx.info.opacity.clamp(0.0, 1.0);
        if opacity <= 0.002 || self.alpha <= 0.002 {
            return;
        }
        let [x, y, w, h] = cx.region;
        let tex = cx.texture.texture();
        let tune = self.host.tune();
        let input = PageInput {
            copy_uv: [w as f32 / tex.width() as f32, h as f32 / tex.height() as f32],
            rect: [x as f32, y as f32, w as f32, h as f32],
            viewport: cx.info.viewport.map(|v| v as f32),
            rays: tune.rays * opacity,
            shadow: tune.shadow * opacity,
            surface: tune.page * opacity,
            alpha: self.alpha * opacity,
            frame: cx.frame,
        };
        let mut engine = lock(&self.host.engine);
        let Engine { sky, page } = &mut *engine;
        let Some((_, sky)) = sky.as_ref() else { return };
        if sky.view().is_none() {
            return;
        }
        page.get_or_insert_with(|| PageLight::new(cx.device)).filter(cx.device, cx.queue, cx.encoder, sky, cx.texture, cx.info.target_format, &input);
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        let alpha = self.alpha * cx.info.opacity.clamp(0.0, 1.0);
        if alpha <= 0.002 {
            return;
        }
        let engine = lock(&self.host.engine);
        if let (Some((_, sky)), Some(page)) = (engine.sky.as_ref(), engine.page.as_ref()) {
            page.draw(cx.pass, sky, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{interval_at, Clock, Duration, Instant, Scene, UPDATE_MIN};

    /// 各种刷新率下：间隔是整数个周期、不短于 UPDATE_MIN 且是最短的那个；定时器重放（silky_flat 的 paced_next 按
    /// floor(间隔 / 周期 + 0.1) 取整）每次都到点；逐帧出帧时每 n 帧更新一次
    #[test]
    fn sky_updates_on_every_paced_replay() {
        for hz in [50.0_f32, 59.94, 60.0, 75.0, 90.0, 100.0, 120.0, 144.0, 165.0, 240.0] {
            let p = 1.0 / hz;
            let every = interval_at(p);
            let n = (every / p).round();
            assert!((every / p - n).abs() < 1e-4, "{hz}Hz：{every} 不是整数个周期");
            assert!(every >= UPDATE_MIN - 1e-6 && every - p < UPDATE_MIN, "{hz}Hz：{n} 个周期");
            assert_eq!((every / p + 0.1).floor(), n, "{hz}Hz：重放的间隔与更新的间隔一致");
            // 帧的时刻落在周期上（各帧差一点点）：只有每第 n 帧到点
            let due = |frames: f32, jitter: f32| frames * p + jitter >= every - 0.5 * p;
            assert!(due(n, -0.2 * p) && !due(n - 1.0, 0.2 * p), "{hz}Hz");
            assert!((25.0..=38.0).contains(&(1.0 / every)), "{hz}Hz：天空 {} 帧", 1.0 / every);
        }
    }

    #[test]
    fn forest_updates_per_frame() {
        let (every, period) = super::update_interval(Some(super::Scene::Forest));
        assert_eq!(every, period);
    }

    #[test]
    fn forest_clock_continues_after_missed_frames_and_skips_idle_gaps() {
        let now = Instant::now();
        let mut clock = Clock { time: 40.0, last: None };
        let period = 1.0 / 60.0;
        let missed = now + Duration::from_millis(75);
        assert_eq!(clock.advance(now, Scene::Forest, 8.0, period), 40.0);
        let continuous = clock.advance(missed, Scene::Forest, 8.0, period);
        assert!((continuous - 40.6).abs() < 1e-5);
        let resumed = clock.advance(missed + Duration::from_secs(1), Scene::Forest, 8.0, period);
        assert!((resumed - continuous - 8.0 * period).abs() < 1e-5);
    }
}
