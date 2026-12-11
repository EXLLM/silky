//! 整张图的高斯模糊（gauss.wgsl）：抽屉遮罩底下的背景虚化、液态玻璃的磨砂用。σ 大时边模糊边缩小，
//! 缩小的倍数让 σ 保持在 3～6 个输出像素，模糊多重开销都差不多。
//! 缩得更狠（σ 只剩 1.5 个输出像素）时，贴回去要把每个纹素放大八倍、十六倍，双线性插值的折线在平缓的渐变上
//! 显出一格一格的方块：现在缩小得少一些，贴回去按三次 B 样条插值（见 blit.wgsl）。中间结果用半精度浮点，免得出色带

use std::sync::{Arc, Mutex, PoisonError};

use silky_flat::renderer::{BindCache, FrameUniforms, ScratchTextures};
use silky_flat::wgpu;
use silky_shader::{wgsl, Hot, Wgsl};

/// 与 gauss.wgsl 的 Pass 一致
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Pass {
    src_size: [f32; 2],
    tex_size: [f32; 2],
    dir: [f32; 2],
    sigma: f32,
    step: f32,
    dst_size: [f32; 2],
    pad: [f32; 2],
}

/// 模糊的结果：纹理的左上角 uv_max 那么大的一块
pub(crate) struct Blurred {
    pub(crate) view: wgpu::TextureView,
    pub(crate) uv_max: [f32; 2],
    /// 缩小过：贴回去时要放大（按三次 B 样条插值）
    pub(crate) upscaled: bool,
}

struct Gauss {
    device: Arc<wgpu::Device>,
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// 水平一遍的结果、竖直一遍的结果
    textures: [ScratchTextures<SIZES>; 2],
    groups: BindCache,
}

type Scratch = (wgpu::Texture, wgpu::TextureView);

/// 每一遍留几种尺寸的中间纹理：输入框上的雾又宽又矮，抽屉底下的虚化缩小过、又窄又高。合用一张的话宽取一个、高取另一个，
/// 两张都有窗口那么大，四十来 MB 只用得上一小块
const SIZES: usize = 2;

/// 缩小的倍数：σ 不到 6 个像素时不缩小
fn step_for(sigma: f32) -> f32 {
    if sigma < 6.0 {
        1.0
    } else {
        2f32.powi((sigma / 3.0).log2().floor() as i32).min(16.0)
    }
}

static SHADER: Wgsl = wgsl!("src/gpu/gauss.wgsl");

static CACHE: Mutex<Vec<Hot<Arc<Mutex<Gauss>>>>> = Mutex::new(Vec::new());

/// 窗口空闲了：中间纹理放掉，下次模糊时再建。全窗口大小的半精度浮点，一张就是窗口像素数乘 8 字节
fn trim_textures() {
    for g in CACHE.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        let mut g = g.lock().unwrap_or_else(PoisonError::into_inner);
        g.textures.iter_mut().for_each(ScratchTextures::clear);
        g.groups.clear();
    }
}

fn gauss(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) -> Arc<Mutex<Gauss>> {
    silky_flat::renderer::on_idle_trim(trim_textures);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|g| Arc::ptr_eq(&g.lock().unwrap_or_else(PoisonError::into_inner).device, device));
    if let Some(g) = cache.iter_mut().find(|g| g.lock().unwrap_or_else(PoisonError::into_inner).format == format) {
        g.refresh(device, || Arc::new(Mutex::new(Gauss::new(device, format))));
        return Arc::clone(g);
    }
    let g = Hot::new(device, || Arc::new(Mutex::new(Gauss::new(device, format))));
    let shared = Arc::clone(&g);
    cache.push(g);
    shared
}

pub(super) fn warm_up(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) {
    gauss(device, format);
}

impl Gauss {
    fn new(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gauss_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Pass>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let module = SHADER.module(device, "gauss_shader");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gauss_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gauss"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("gauss_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self { device: device.clone(), format, layout, pipeline, sampler, textures: Default::default(), groups: BindCache::default() }
    }

    /// 第 i 遍的中间纹理，至少 w×h
    fn texture(&mut self, i: usize, w: u32, h: u32) -> Scratch {
        let (device, format) = (self.device.clone(), self.format);
        self.textures[i].get(&device, w, h, |size| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("gauss_texture"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn pass(&mut self, encoder: &mut wgpu::CommandEncoder, uniforms: &mut FrameUniforms, src: &wgpu::TextureView, src_size: [f32; 2], tex_size: [f32; 2], dir: [f32; 2], sigma: f32, step: f32, dst: &wgpu::TextureView, dst_size: [u32; 2]) {
        let p = Pass { src_size, tex_size, dir, sigma, step, dst_size: dst_size.map(|v| v as f32), pad: [0.0; 2] };
        let (offset, _) = uniforms.push(&[p]);
        let buffer = uniforms.buffer();
        let (device, layout, sampler) = (&self.device, &self.layout, &self.sampler);
        let group = self.groups.get(buffer, src, || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gauss_group"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: wgpu::BufferSize::new(size_of::<Pass>() as u64) }),
                    },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        });
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gauss"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            ..Default::default()
        });
        rpass.set_viewport(0.0, 0.0, dst_size[0] as f32, dst_size[1] as f32, 0.0, 1.0);
        rpass.set_pipeline(&self.pipeline);
        rpass.set_bind_group(0, &group, &[offset]);
        rpass.draw(0..4, 0..1);
    }
}

/// 把 src 左上角 size 那么大的一块（src 纹理整个大小为 tex_size）按 σ（像素）模糊，命令录进 encoder。
/// format 为中间结果的格式（BackdropContext::scratch_format）
#[allow(clippy::too_many_arguments)]
pub(crate) fn blur(
    device: &Arc<wgpu::Device>,
    encoder: &mut wgpu::CommandEncoder,
    uniforms: &mut FrameUniforms,
    src: &wgpu::TextureView,
    size: [u32; 2],
    tex_size: [u32; 2],
    sigma: f32,
    format: wgpu::TextureFormat,
) -> Blurred {
    let g = gauss(device, format);
    let mut g = g.lock().unwrap_or_else(PoisonError::into_inner);
    let sigma = sigma.max(0.5);
    let step = step_for(sigma);
    let [w, h] = size;
    let ow = (w as f32 / step).ceil().max(1.0) as u32;
    let oh = (h as f32 / step).ceil().max(1.0) as u32;
    let (a, av) = g.texture(0, ow, h);
    let (b, bv) = g.texture(1, ow, oh);
    let f = |v: [u32; 2]| v.map(|x| x as f32);
    g.pass(encoder, uniforms, src, f(size), f(tex_size), [1.0, 0.0], sigma, step, &av, [ow, h]);
    g.pass(encoder, uniforms, &av, [ow as f32, h as f32], f([a.width(), a.height()]), [0.0, 1.0], sigma, step, &bv, [ow, oh]);
    Blurred { view: bv, uv_max: [ow as f32 / b.width() as f32, oh as f32 / b.height() as f32], upscaled: step > 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 没有可用的显卡（无头的 CI）时跳过
    fn device() -> Option<Arc<wgpu::Device>> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
        let instance = wgpu::Instance::new(desc);
        let adapter = silky_flat::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        let (device, _) = silky_flat::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        Some(Arc::new(device))
    }

    /// 又宽又矮、又窄又高的模糊各用各的中间纹理：合用一张的话宽取一个、高取另一个，两张都有窗口那么大
    #[test]
    fn wide_and_tall_blurs_do_not_inflate_one_texture() {
        let Some(device) = device() else { return };
        let mut g = Gauss::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let wide = g.texture(0, 2500, 200).0;
        let tall = g.texture(0, 700, 1360).0;
        assert!(wide.height() < 512 && tall.width() < 1024, "{}×{} {}×{}", wide.width(), wide.height(), tall.width(), tall.height());
        assert_eq!(g.texture(0, 2400, 150).0, wide, "放得下就接着用");
        assert_eq!(g.texture(0, 600, 1000).0, tall);
        let smaller = if tall.width() * tall.height() <= wide.width() * wide.height() { &tall } else { &wide };
        assert_eq!(&g.texture(0, 100, 100).0, smaller, "都放得下时用小的那张");
    }

    /// 两个位置都有贴图、又都放不下：放大小的那张，不会把大的换成小的又立刻重建
    #[test]
    fn the_smaller_texture_is_the_one_that_grows() {
        let Some(device) = device() else { return };
        let mut g = Gauss::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let big = g.texture(0, 2500, 1300).0;
        let small = g.texture(0, 3000, 100).0;
        assert_ne!(big, small);
        let grown = g.texture(0, 3000, 400).0;
        assert!(grown.width() >= 3000 && grown.height() >= 400);
        assert_eq!(g.texture(0, 2500, 1300).0, big, "大的还在");
    }
}
