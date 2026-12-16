//! 自定义绘制：元素可以把一段 wgpu 绘制代码放进场景（Pane::draw_custom），渲染器在它的绘制顺序上调用：
//!
//! 1. 主渲染开始前，这一帧的每个自定义图元依次 [`CustomDraw::prepare`]：上传数据、画进自己的离屏目标；
//! 2. [`CustomDraw::backdrop`] 为 true 的，主渲染画到它时先结束渲染，把此前画在它底下的那块拷出来交给
//!    [`CustomDraw::filter_backdrop`]（比如做模糊）；
//! 3. 在主渲染里 [`CustomDraw::draw`]，裁切矩形是它的裁切区。
//!
//! 主渲染只重画变了的那一块（见 damage.rs）：自己与底下都没变的图元，这一帧 2、3 两步不会调用，窗口里留着上次画的。
//!
//! 窗口目标是 gamma 编码的颜色（格式不带 sRGB；桌面上是半精度浮点、呈现时才抖动量化，见 renderer 模块说明），界面在这个空间里混合；
//! 自定义管线也一样，输出预乘 alpha，用 [`wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING`] 混合

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::geometry::Rect;

pub trait CustomDraw: Any + Send + Sync {
    /// 帧耗时统计里显卡片段的名字（见 profile.rs）：三段分别是准备、背景拷贝与滤镜、绘制
    fn label(&self) -> [&'static str; 3] {
        ["custom.prep", "custom.backdrop", "custom.draw"]
    }

    fn prepare(&self, _cx: &mut PrepareContext<'_>) {}

    /// 是否需要底下的画面（见模块说明）：会结束再重开主渲染，有开销，只给需要的效果用
    fn backdrop(&self) -> bool {
        false
    }

    /// 允许在透明层上绘制后随所在节点曝光。需要背景的效果必须显式确认能独立合成。
    fn motion_layer(&self) -> bool {
        !self.backdrop()
    }

    /// 主渲染画到它时、带着它底下已经画好的画面调用。窗口目标不能拷贝（见 [`backdrop_supported`]）或它被裁掉时不调用
    fn filter_backdrop(&self, _cx: &mut BackdropContext<'_>) {}

    /// 画进窗口目标。裁切矩形已设为它的裁切区（只重画一块时再与那一块相交，见 damage.rs），不要自己改；
    /// 管线、绑定、缓冲都由实现自己设置。要背景的只能画在自己的范围（PrimitiveInfo::bounds）里
    fn draw(&self, cx: &mut DrawContext<'_, '_>);

    /// 前后成对、后一个要用前一个这一帧拷下的东西的：前一个 1，后一个 -1。这一对总是一起画，范围要一样
    fn pairs(&self) -> i32 {
        0
    }

    /// 位置、不透明度、底下的画面都没变时，画出来的与上一帧那一个（last，可能就是自己）是不是一样。
    /// 一样的、底下又没变的地方这一帧不重画（见 damage.rs）：prepare 照常调用，filter_backdrop、draw 不调用。
    /// 正随时间变的（天空、视频、动着的水面）返回 false。elapsed 同 PrimitiveInfo::elapsed
    fn unchanged(&self, _last: &dyn CustomDraw, _elapsed: f64) -> bool {
        false
    }
}

/// 上一帧那一个，是同一种的话（见 [`CustomDraw::unchanged`]）
pub fn same_kind<T: CustomDraw>(last: &dyn CustomDraw) -> Option<&T> {
    (last as &dyn Any).downcast_ref()
}

/// 每次回调都能拿到的图元信息
#[derive(Clone, Copy, Debug)]
pub struct PrimitiveInfo {
    /// 窗口目标（及背景拷贝）的格式
    pub target_format: wgpu::TextureFormat,
    /// 窗口目标的设备像素尺寸
    pub viewport: [u32; 2],
    /// 绘制范围（设备像素）
    pub bounds: Rect<f32>,
    /// 绘制时的裁切区（设备像素）
    pub clip: Rect<f32>,
    /// 绘制时元素的不透明度；由实现自己乘上去
    pub opacity: f32,
    /// 所在的动画层（见 motion.rs）此刻把它从画的时候的位置挪开了多少（设备像素）：bounds、clip 已经挪过，
    /// 自己存着窗口坐标的（比如玻璃各块的形状）要加上它
    pub shift: [f32; 2],
    /// 离画出它的那个片段重画过了多久（秒）：重画的那一帧为 0，之后的帧往上走（见 motion.rs）。参数随时间变的据此求值
    pub elapsed: f64,
}

impl PrimitiveInfo {
    /// rect 在窗口目标里的整数矩形 (x, y, w, h)，看不见时为 None
    pub fn pixel_rect(&self, rect: Rect<f32>) -> Option<[u32; 4]> {
        let [vw, vh] = self.viewport;
        let x0 = rect.x.floor().clamp(0.0, vw as f32) as u32;
        let y0 = rect.y.floor().clamp(0.0, vh as f32) as u32;
        let x1 = (rect.x + rect.width).ceil().clamp(0.0, vw as f32) as u32;
        let y1 = (rect.y + rect.height).ceil().clamp(0.0, vh as f32) as u32;
        (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
    }

    /// 看得见的部分（被裁切区与窗口裁过）
    pub fn visible_rect(&self) -> Option<[u32; 4]> {
        if self.opacity <= 0.0 {
            return None;
        }
        self.pixel_rect(self.bounds.intersect(&self.clip))
    }
}

pub struct PrepareContext<'a> {
    pub device: &'a Arc<wgpu::Device>,
    pub queue: &'a Arc<wgpu::Queue>,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub info: PrimitiveInfo,
    /// 渲染器画到第几帧（重放的帧也算一帧）：同一帧里几个图元共用的东西（比如整个窗口一张的流体）据此只算一次
    pub frame: u64,
    pub(crate) timer: Option<&'a mut super::profile::GpuTimer>,
}

impl PrepareContext<'_> {
    /// 录在 f 里的命令在帧耗时统计里单列一段（见 profile.rs），没开统计时直接调用
    pub fn timed<R>(&mut self, name: &'static str, f: impl FnOnce(&mut wgpu::CommandEncoder) -> R) -> R {
        timed(self.timer.as_deref_mut(), self.encoder, name, f)
    }
}

fn timed<R>(timer: Option<&mut super::profile::GpuTimer>, encoder: &mut wgpu::CommandEncoder, name: &'static str, f: impl FnOnce(&mut wgpu::CommandEncoder) -> R) -> R {
    match timer {
        Some(t) => {
            let span = t.span_begin(encoder, name);
            let r = f(encoder);
            t.span_end(encoder, span);
            r
        }
        None => f(encoder),
    }
}

/// 这一帧的小块 uniform 都写在同一块缓冲里，绑定时用动态偏移。每次绘制各建一个小缓冲的话，每帧几十个缓冲又建又放，
/// 全是驱动调用；queue.write_buffer 也是每次都建一块暂存缓冲，所以这里先攒着，提交之前一次写完
pub struct FrameUniforms {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    buffer: wgpu::Buffer,
    bytes: Vec<u8>,
    align: usize,
}

const FRAME_UNIFORMS_INITIAL: u64 = 16 * 1024;

fn uniform_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("frame_uniforms"),
        size,
        // 测试要读回来
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST | if cfg!(test) { wgpu::BufferUsages::COPY_SRC } else { wgpu::BufferUsages::empty() },
        mapped_at_creation: false,
    })
}

impl FrameUniforms {
    pub(crate) fn new(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> Self {
        let align = (device.limits().min_uniform_buffer_offset_alignment as usize).max(1);
        Self { device: device.clone(), queue: queue.clone(), buffer: uniform_buffer(device, FRAME_UNIFORMS_INITIAL), bytes: Vec::new(), align }
    }

    /// 写入 values，返回第一个的偏移与相邻两个的间距。它们都在此刻的 [`Self::buffer`] 里（要先取偏移、再取缓冲）
    pub fn push<T: bytemuck::Pod>(&mut self, values: &[T]) -> (u32, u32) {
        let stride = size_of::<T>().next_multiple_of(self.align);
        let mut at = self.bytes.len().next_multiple_of(self.align);
        let need = (at + stride * values.len()) as u64;
        if need > self.buffer.size() {
            // 放不下：已有的内容留在旧缓冲里（这一帧录好的绑定还指着它），之后换一块大的
            self.flush();
            self.buffer = uniform_buffer(&self.device, (need * 2).next_power_of_two());
            at = 0;
        }
        self.bytes.resize(at + stride * values.len(), 0);
        for (slot, v) in self.bytes[at..].chunks_exact_mut(stride).zip(values) {
            slot[..size_of::<T>()].copy_from_slice(bytemuck::bytes_of(v));
        }
        (at as u32, stride as u32)
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    pub(crate) fn flush(&mut self) {
        if !self.bytes.is_empty() {
            self.queue.write_buffer(&self.buffer, 0, &self.bytes);
            self.bytes.clear();
        }
    }
}

static TEXTURE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// 背景拷贝、模糊的中间贴图换了一张更大的：各处 BindCache 里读旧贴图的绑定组都作废。
/// 绑定组抓着它的贴图，抽屉动画里贴图常常连换几次，留着的话每张旧贴图都还占着显存
pub fn textures_replaced() {
    TEXTURE_GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn texture_generation() -> u64 {
    TEXTURE_GENERATION.load(Ordering::Relaxed)
}

/// 按（uniform 缓冲，纹理视图）留着的绑定组：这两样不变时每帧都能接着用
#[derive(Default)]
pub struct BindCache {
    entries: Vec<(wgpu::Buffer, smallvec::SmallVec<[wgpu::TextureView; 4]>, wgpu::BindGroup)>,
    generation: u64,
}

impl BindCache {
    /// 留几个，顶掉的是最久没用到的。一帧里同一种绘制常常要好几份：一屏的玻璃各有自己的光照图，水面动着时又换一份读水面的。
    /// 以前只留四个、按先进先出顶掉（用到了也不往后挪），一帧要五份以上时轮流把对方顶掉，每帧全部重建
    pub(crate) const MAX: usize = 16;

    pub fn get(&mut self, buffer: &wgpu::Buffer, view: &wgpu::TextureView, make: impl FnOnce() -> wgpu::BindGroup) -> wgpu::BindGroup {
        self.get_views(buffer, &[view], make)
    }

    /// 同 get，绑定组里有好几张纹理时按它们一起做键
    pub fn get_views(&mut self, buffer: &wgpu::Buffer, views: &[&wgpu::TextureView], make: impl FnOnce() -> wgpu::BindGroup) -> wgpu::BindGroup {
        let generation = TEXTURE_GENERATION.load(Ordering::Relaxed);
        if generation != self.generation {
            self.generation = generation;
            self.entries.clear();
        }
        let same = |v: &[wgpu::TextureView]| v.len() == views.len() && v.iter().zip(views).all(|(a, b)| a == *b);
        if let Some(i) = self.entries.iter().position(|(b, v, _)| b == buffer && same(v)) {
            let group = self.entries[i].2.clone();
            if i + 1 != self.entries.len() {
                self.entries[i..].rotate_left(1);
            }
            return group;
        }
        if self.entries.len() >= Self::MAX {
            self.entries.remove(0);
        }
        let group = make();
        self.entries.push((buffer.clone(), views.iter().map(|v| (*v).clone()).collect(), group.clone()));
        group
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// 反复使用的中间贴图，留 N 种尺寸。一帧里要的尺寸常常一个又宽又矮（输入框）、一个又窄又高（回复对话框、抽屉）：
/// 只留一张、放不下就按这次的尺寸重建的话，两种尺寸轮流把对方顶掉，每帧都要向驱动申请、归还几十 MB 显存；
/// 合成一张又是宽取一个、高取另一个，大半用不上
pub struct ScratchTextures<const N: usize> {
    slots: [Option<(wgpu::Texture, wgpu::TextureView)>; N],
}

impl<const N: usize> Default for ScratchTextures<N> {
    fn default() -> Self {
        Self { slots: std::array::from_fn(|_| None) }
    }
}

impl<const N: usize> ScratchTextures<N> {
    /// 至少 w×h 的一张：放得下的里面最小的。都放不下时占一个空位，没有空位就把小的那张放大（按 256 的倍数，宽高都只增不减，
    /// 同一组尺寸走过一遍之后不再重建）。make 按给定的宽高建贴图
    pub fn get(&mut self, device: &wgpu::Device, w: u32, h: u32, make: impl FnOnce(wgpu::Extent3d) -> wgpu::Texture) -> (wgpu::Texture, wgpu::TextureView) {
        let area = |t: &wgpu::Texture| u64::from(t.width()) * u64::from(t.height());
        let fit = self.slots.iter().flatten().filter(|(t, _)| t.width() >= w && t.height() >= h).min_by_key(|(t, _)| area(t));
        if let Some(found) = fit {
            return found.clone();
        }
        let k = (0..N).min_by_key(|&k| self.slots[k].as_ref().map_or(0, |(t, _)| area(t))).expect("至少留一张");
        let old = self.slots[k].as_ref().map_or((0, 0), |(t, _)| (t.width(), t.height()));
        let limit = device.limits().max_texture_dimension_2d;
        let texture = make(wgpu::Extent3d {
            width: w.max(old.0).next_multiple_of(256).min(limit),
            height: h.max(old.1).next_multiple_of(256).min(limit),
            depth_or_array_layers: 1,
        });
        let view = texture.create_view(&Default::default());
        // 新的这张盖得住的，留着也用不上
        let mut evicted = false;
        for slot in &mut self.slots {
            if slot.take_if(|(t, _)| t.width() <= texture.width() && t.height() <= texture.height()).is_some() {
                evicted = true;
            }
        }
        self.slots[k] = Some((texture.clone(), view.clone()));
        if evicted {
            textures_replaced();
        }
        (texture, view)
    }

    pub fn clear(&mut self) {
        self.slots = std::array::from_fn(|_| None);
    }
}

pub struct BackdropContext<'a> {
    pub device: &'a Arc<wgpu::Device>,
    pub queue: &'a Arc<wgpu::Queue>,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub info: PrimitiveInfo,
    pub uniforms: &'a mut FrameUniforms,
    /// 拷出来的画面（格式 info.target_format，可采样）。只有左上角 region 大小那块有效：纹素 (0, 0) 是窗口像素 (region[0], region[1])。
    /// 同一帧之后的背景拷贝会复用这张贴图：要在这里就把读它的命令录好
    pub texture: &'a wgpu::TextureView,
    /// 拷贝的窗口区域 (x, y, w, h)：图元看得见的部分
    pub region: [u32; 4],
    /// 适合做模糊中间结果的格式：能渲染、能过滤的半精度浮点，不支持时为 8 位（又淡又宽的模糊不出色带）
    pub scratch_format: wgpu::TextureFormat,
    /// 见 PrepareContext::frame
    pub frame: u64,
    pub(crate) timer: Option<&'a mut super::profile::GpuTimer>,
}

impl BackdropContext<'_> {
    /// 见 PrepareContext::timed
    pub fn timed<R>(&mut self, name: &'static str, f: impl FnOnce(&mut wgpu::CommandEncoder) -> R) -> R {
        timed(self.timer.as_deref_mut(), self.encoder, name, f)
    }
}

pub struct DrawContext<'a, 'p> {
    pub device: &'a Arc<wgpu::Device>,
    pub queue: &'a Arc<wgpu::Queue>,
    pub pass: &'a mut wgpu::RenderPass<'p>,
    pub info: PrimitiveInfo,
}

static IDLE_TRIM: Mutex<Vec<fn()>> = Mutex::new(Vec::new());

/// 窗口空闲一段时间后调用 f（重复登记只算一次）：放掉能重建的显卡资源、攒着的空闲内存，用的时候再建。
/// 界面上的动画一停就不再出帧，这段时间是程序运行时的绝大部分
pub fn on_idle_trim(f: fn()) {
    let mut hooks = IDLE_TRIM.lock().unwrap_or_else(PoisonError::into_inner);
    if !hooks.iter().any(|h| std::ptr::fn_addr_eq(*h, f)) {
        hooks.push(f);
    }
}

pub(crate) fn run_idle_trim() {
    let hooks = IDLE_TRIM.lock().unwrap_or_else(PoisonError::into_inner).clone();
    for f in hooks {
        f();
    }
}

/// 显卡连上时调用：设备、窗口目标的格式、模糊中间结果的格式
pub type DeviceReady = fn(&Arc<wgpu::Device>, wgpu::TextureFormat, wgpu::TextureFormat);

static DEVICE_READY: Mutex<Vec<DeviceReady>> = Mutex::new(Vec::new());

/// 显卡连上时调用 f：第一帧就要用的管线可以趁这时建好，不在第一帧里临时编译。要在打开窗口之前登记
pub fn on_device_ready(f: DeviceReady) {
    DEVICE_READY.lock().unwrap_or_else(PoisonError::into_inner).push(f);
}

type GpuHandles = (Weak<wgpu::Device>, Weak<wgpu::Queue>);

static CURRENT_GPU: Mutex<Option<GpuHandles>> = Mutex::new(None);

/// 窗口正在用的显卡，给后台线程提前建资源用（读进来的贴图不必等到要画的那一帧才上传）。
/// 窗口的渲染器还没建好、或者移动端用的是 GL（理由见 run_device_ready）时为 None，这时用到才建
pub fn current_gpu() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let current = CURRENT_GPU.lock().unwrap_or_else(PoisonError::into_inner);
    let (device, queue) = current.as_ref()?;
    Some((device.upgrade()?, queue.upgrade()?))
}

/// 第一帧不等它们：要用到的管线还没建好时，用的地方等在各自的锁上。
/// 移动端的 GL 不做：GL 的上下文只能在一个线程上用，放在主线程上就成了每次启动都要等，用到时再建。
/// 移动端的 Vulkan、Metal 照做：以前移动端一律不做，毛玻璃的模糊等管线第一次用到（打开设置抽屉）时才在界面线程上现编，
/// 手机驱动编一条要上百毫秒，抽屉一开就明显卡一下
pub(crate) fn run_device_ready(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, target: wgpu::TextureFormat, scratch: wgpu::TextureFormat) {
    if cfg!(any(target_os = "android", target_os = "ios")) && device.adapter_info().backend == wgpu::Backend::Gl {
        return;
    }
    *CURRENT_GPU.lock().unwrap_or_else(PoisonError::into_inner) = Some((Arc::downgrade(device), Arc::downgrade(queue)));
    let hooks = DEVICE_READY.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let device = device.clone();
    let run = move || {
        for f in hooks {
            f(&device, target, scratch);
        }
    };
    if let Err(e) = std::thread::Builder::new().name("silky_gpu_warm".into()).spawn(run) {
        log::warn!("无法提前建管线：{e}");
    }
}

static FLOAT_TARGETS: AtomicBool = AtomicBool::new(true);

/// 显卡能不能渲染到半精度浮点纹理：离屏算 HDR 的效果（天空）要它
pub fn float_targets_supported() -> bool {
    FLOAT_TARGETS.load(Ordering::Relaxed)
}

pub(crate) fn note_float_targets(supported: bool) {
    FLOAT_TARGETS.store(supported, Ordering::Relaxed);
}

static BACKDROP_UNSUPPORTED: AtomicBool = AtomicBool::new(false);

/// 能否拷贝背景：一旦某个窗口目标不允许 COPY_SRC（部分 GL 平台）就是 false，需要背景的效果应当换用替代画法
pub fn backdrop_supported() -> bool {
    !BACKDROP_UNSUPPORTED.load(Ordering::Relaxed)
}

pub(crate) fn note_target_copyable(copyable: bool) {
    if !copyable {
        BACKDROP_UNSUPPORTED.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[path = "custom_test.rs"]
mod tests;
