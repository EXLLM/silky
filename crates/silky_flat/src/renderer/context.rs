//! 显卡的连接：窗口句柄、GpuContext、适配器与表面的选择。

use std::fmt::Debug;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

use super::blur::BlurRenderer;

use super::*;

/// 平台窗口交给渲染器的句柄
pub trait WindowTarget: HasWindowHandle + HasDisplayHandle + Debug + Send + Sync + 'static {}
impl<T: HasWindowHandle + HasDisplayHandle + Debug + Send + Sync + 'static> WindowTarget for T {}

#[derive(Debug, Clone)]
pub(super) struct DisplaySource(Arc<dyn WindowTarget>);

impl HasDisplayHandle for DisplaySource {
    fn display_handle(&self) -> std::result::Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        self.0.display_handle()
    }
}

/// 显卡、设备与队列（各窗口共用）
pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: Arc<wgpu::Device>,
    pub queue: Arc<wgpu::Queue>,
    pub(super) scratch_format: wgpu::TextureFormat,
    pub(super) path_format: wgpu::TextureFormat,
}

impl GpuContext {
    pub(super) fn new(instance: wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<Self> {
        let adapter = crate::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| anyhow!("找不到能画这个窗口的显卡：{e}"))?;
        // 按 downlevel 的默认值要（颜色附件最多四个等），分辨率按显卡：低端机上也建得出来。
        // 离线的 example（sky_shot、lamp_shot……）要按同样的限制要设备，否则 example 里好好的，应用里建管线失败
        let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits());
        let (device, queue) = crate::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("silky_device"),
            required_features: profile::features(&adapter),
            required_limits: limits,
            memory_hints: wgpu::MemoryHints::Manual { suballocated_device_memory_block_size: MEMORY_BLOCK..MEMORY_BLOCK },
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            default_queue: wgpu::QueueDescriptor::default(),
        }))
        .map_err(|e| anyhow!("创建显卡设备失败：{e}"))?;
        // wgpu 默认把校验错误与显存不足当作致命错误 panic：发布版 panic = abort，进程直接退出，正在输出的回复也跟着丢了。
        // 个别资源建不出来（超大的图、低端显卡）最多少画一点，记下来继续跑。错误可能每帧都来，只记前几条。
        // 别处另建的设备（silky_depth 的推理设备等）同样要装 on_uncaptured_error 与 device_lost 回调，否则一出错整个进程退出
        static REPORTED: AtomicU32 = AtomicU32::new(0);
        device.on_uncaptured_error(Arc::new(|e: wgpu::Error| {
            if REPORTED.fetch_add(1, Ordering::Relaxed) < MAX_GPU_ERROR_LOGS {
                log::error!("显卡错误：{e}");
                eprintln!("[gpu] {e}");
            }
        }));
        device.set_device_lost_callback(|reason, message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                log::error!("显卡设备丢失 {reason:?} {message}");
            }
        });
        let info = adapter.get_info();
        log::info!("显卡：{} ({:?})", info.name, info.backend);
        let scratch_format = BlurRenderer::scratch_format(&adapter);
        custom::note_float_targets(scratch_format == wgpu::TextureFormat::Rgba16Float);
        // 路径贴图只存覆盖率（path.wgsl 逐像素精确积分，不用多重采样）
        let r8 = adapter.get_texture_format_features(wgpu::TextureFormat::R8Unorm);
        let path_format = if r8.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT) {
            wgpu::TextureFormat::R8Unorm
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        Ok(Self { instance, adapter, device: Arc::new(device), queue: Arc::new(queue), scratch_format, path_format })
    }
}

/// 显卡错误最多记几条
pub(super) const MAX_GPU_ERROR_LOGS: u32 = 16;
/// 贴图多久没画到就放掉（见 Renderer::evict_images）。按帧数算的话，144Hz 下四秒就放掉了，抽屉里的背景图每次打开都要重新上传
pub(super) const IMAGE_KEEP: Duration = Duration::from_secs(10);
/// 显存块的大小，不让它翻倍长大：默认的 MemoryUsage 按 8、16、32、64 MB 往上翻，实际用 44 MB 时占着 127 MB。
/// 比块大的贴图（窗口大小的目标、背景拷贝）各自单独分配，放掉就还给系统
pub(super) const MEMORY_BLOCK: u64 = 8 * 1024 * 1024;

pub(super) fn surface_on(instance: &wgpu::Instance, target: &Arc<dyn WindowTarget>) -> Result<wgpu::Surface<'static>> {
    let handle = target.window_handle().map_err(|e| anyhow!("窗口句柄：{e}"))?.as_raw();
    // SAFETY: target（平台窗口）由渲染器持有，比 surface 活得久（字段顺序：surface 先于 _target 析构）
    unsafe { instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: None, raw_window_handle: handle }) }
        .map_err(|e| anyhow!("创建绘制表面失败：{e}"))
}

pub(super) fn connect_on(target: &Arc<dyn WindowTarget>, backends: wgpu::Backends) -> Result<(wgpu::Surface<'static>, GpuContext)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::default(),
        backend_options: wgpu::BackendOptions::default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: Some(Box::new(DisplaySource(target.clone()))),
    });
    let surface = surface_on(&instance, target)?;
    let context = GpuContext::new(instance, Some(&surface))?;
    Ok((surface, context))
}

/// 离屏渲染用的显卡：没有窗口，也没有要兼容的表面
pub(super) fn connect_offscreen(backends: wgpu::Backends) -> Result<GpuContext> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends;
    GpuContext::new(wgpu::Instance::new(desc), None)
}

/// 只有软件渲染：有真显卡的 GL 比它快得多
pub(super) fn is_software(context: &GpuContext) -> bool {
    context.adapter.get_info().device_type == wgpu::DeviceType::Cpu
}

/// 连上显卡。GL 放到最后才试：实例开着 GL 后端时，哪怕最后用的是 Vulkan，也要把 EGL 加载一遍
/// （NVIDIA 的 EGL 与 GL 核心、Mesa 连同 LLVM），多占近 60 MB，启动慢几十毫秒。
/// 别的后端都用不了、或者只有软件渲染时才用 GL（老显卡没有 Vulkan，Mesa 却有软件的 Vulkan）
pub(super) fn connect(target: &Arc<dyn WindowTarget>, backends: wgpu::Backends) -> Result<(wgpu::Surface<'static>, GpuContext)> {
    let first = backends.difference(wgpu::Backends::GL);
    if first.is_empty() || first == backends {
        return connect_on(target, backends);
    }
    let primary = connect_on(target, first);
    if primary.as_ref().is_ok_and(|(_, c)| !is_software(c)) {
        return primary;
    }
    match connect_on(target, wgpu::Backends::GL) {
        Ok(gl) if primary.is_err() || !is_software(&gl.1) => Ok(gl),
        gl => primary.or(gl),
    }
}
