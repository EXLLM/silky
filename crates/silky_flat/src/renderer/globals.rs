//! 着色器的全局量与贴图的小工具：Globals、字的粗细曲线、浮点目标、页贴图、FrameImage。

use std::time::Instant;

use bytemuck::{Pod, Zeroable};

use crate::sway::NodeGpu;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Globals {
    pub(super) viewport: [f32; 2],
    pub(super) pad: [f32; 2],
    pub(super) text_bias: [f32; 4],
}

/// 各层动画的 uniform 数组的大小（见 motion.rs）
pub(super) const NODES_BYTES: u64 = (crate::sway::MAX_NODES * size_of::<NodeGpu>()) as u64;

/// 灰度抗锯齿字的粗细：覆盖度 s 过一条 Schlick bias 曲线 s / ((1/β − 2)(1 − s) + 1)，β 按字的亮度
/// （0.30 R + 0.59 G + 0.11 B）在 0、½、¾、1 四处给出、中间线性插值。β 大于 ½ 字变粗，小于 ½ 变细：
/// 深色字略细，中间亮度的字最粗，¾ 处回落一点，浅色字又粗一些。模糊的字形在模糊之前按同一条曲线（见 blur.rs）
pub(super) const TEXT_BIAS: [f32; 4] = [0.48, 0.667, 0.596, 0.688];

/// 亮度 b 处的 β（同 shaders.wgsl 的 bias_at，两份由 tests.rs 的 text_bias_is_the_same_on_cpu_and_gpu 对照）
pub(super) fn text_bias_at(b: f32) -> f32 {
    let [k0, k1, k2, k3] = TEXT_BIAS;
    let b = b.clamp(0.0, 1.0);
    if b < 0.5 {
        k0 + (k1 - k0) * b * 2.0
    } else if b < 0.75 {
        k1 + (k2 - k1) * (b - 0.5) * 4.0
    } else {
        k2 + (k3 - k2) * (b - 0.75) * 4.0
    }
}

/// 主渲染的浮点目标格式（见模块说明）
pub(super) const FLOAT_TARGET: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// 主渲染能不能画在浮点目标里：桌面上，且这个格式能渲染、能混合
pub(super) fn float_target_supported(adapter: &wgpu::Adapter) -> bool {
    let f = adapter.get_texture_format_features(FLOAT_TARGET);
    !cfg!(any(target_os = "android", target_os = "ios"))
        && f.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC)
        && f.flags.contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
}

pub(super) struct GpuPage {
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) size: u32,
}

pub(super) fn page_texture(device: &wgpu::Device, size: u32, format: wgpu::TextureFormat, label: &str) -> GpuPage {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    GpuPage { texture, view, size }
}

pub(super) struct ImageTex {
    pub(super) view: wgpu::TextureView,
    pub(super) group: wgpu::BindGroup,
    pub(super) last_used: Instant,
    pub(super) frame: u64,
    pub(super) released: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// 两件事同时做，都做完才返回。各条管线互不相干：驱动的磁盘缓存里没有时（着色器改过、驱动刚更新）一条要几十毫秒。
/// 移动端不开：GL 的上下文只能在一个线程上用，开了也是排队
pub fn both<A: Send, B: Send>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B + Send) -> (A, B) {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        return (a(), b());
    }
    std::thread::scope(|s| {
        let a = s.spawn(a);
        let b = b();
        (a.join().unwrap_or_else(|e| std::panic::resume_unwind(e)), b)
    })
}

/// 这一帧画到哪张图上：交换链的，或者离屏的（见 platform/headless.rs）
pub(super) enum FrameImage {
    Surface(wgpu::SurfaceTexture),
    Offscreen(wgpu::Texture),
}

impl FrameImage {
    pub(super) fn texture(&self) -> &wgpu::Texture {
        match self {
            FrameImage::Surface(f) => &f.texture,
            FrameImage::Offscreen(t) => t,
        }
    }
}
