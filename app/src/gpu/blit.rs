//! 贴图合成：把离屏画好的纹理（预乘 alpha）按矩形、不透明度贴进窗口。动态角色与背景虚化共用

use std::sync::{Arc, Mutex, PoisonError};

use silky_flat::renderer::{on_idle_trim, BindCache, FrameUniforms};
use silky_flat::wgpu;
use silky_shader::{wgsl, Hot, Wgsl};
use wgpu::util::DeviceExt;

/// 一次贴图的参数（与 blit.wgsl 的 Quad 一致）
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Quad {
    pub(crate) rect: [f32; 4],
    pub(crate) uv: [f32; 4],
    pub(crate) viewport: [f32; 2],
    pub(crate) opacity: f32,
    /// 1.0：纹理当作不透明的（窗口画面的拷贝）
    pub(crate) opaque: f32,
    /// 1.0：按三次 B 样条插值放大（缩小过的模糊结果），否则双线性
    pub(crate) bicubic: f32,
    /// 1.0：输出加一层抖动（不到 ±½ 级、三个通道错开的噪声）再量化成 8 位，平缓的渐变不出色阶
    pub(crate) dither: f32,
    /// 不透明度沿竖直方向的渐变（窗口的设备像素）：从 [0] 处的全透明缓到 [1] 处的全不透明。两个数相等时不渐变
    pub(crate) fade: [f32; 2],
    /// 再盖一层颜色（预乘 alpha，按 source-over 一并算进输出）：遮罩与模糊画面在浮点里合成，只量化一次
    pub(crate) tint: [f32; 4],
    /// 乘在纹理颜色上：1.0 为原样，越小越暗
    pub(crate) shade: f32,
    /// 只盖在圆角矩形 mask（窗口的设备像素：x、y、宽、高）里，圆角 mask_radius：从它的边往里 mask_inset 处起整个盖上，
    /// 由此往外 mask_feather 个设备像素内渐渐淡掉。mask_feather 为 0 时不裁。
    /// mask2 宽高不为 0 时盖在两块（同一个圆角）的并里：两处各自虚化的话，叠在一起的地方虚两遍
    pub(crate) mask_radius: f32,
    pub(crate) mask_feather: f32,
    pub(crate) mask_inset: f32,
    pub(crate) mask: [f32; 4],
    pub(crate) mask2: [f32; 4],
}

pub(crate) struct Blit {
    device: Arc<wgpu::Device>,
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    /// 铺天空、天空算着偏振时（见 sky.rs 的 SkyDraw）：颜色照样按预乘 alpha 盖上去，alpha 改成乘上 1 − a。
    /// 窗口的 alpha 于是记着“盖在天空上面的东西挡掉了几成”：界面都是预乘混合，盖上去 alpha 自然按 a + (1 − a)·α 涨
    sky_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    groups: Mutex<BindCache>,
}

/// 贴图要用的绑定与参数的偏移
pub(crate) struct Bound {
    group: wgpu::BindGroup,
    offset: u32,
}

static SHADER: Wgsl = wgsl!("src/gpu/blit.wgsl");

static CACHE: Mutex<Vec<Hot<Arc<Blit>>>> = Mutex::new(Vec::new());

/// 窗口空闲了：绑定组放掉，它们抓着背景拷贝与模糊的中间结果
fn trim_groups() {
    for b in CACHE.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        b.groups.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// 各设备、各目标格式各建一份（几个窗口的格式一般相同）；设备换了（显卡重置）的旧条目随之丢掉
pub(crate) fn blit(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) -> Arc<Blit> {
    on_idle_trim(trim_groups);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|b| Arc::ptr_eq(&b.device, device));
    if let Some(b) = cache.iter_mut().find(|b| b.format == format) {
        b.refresh(device, || Arc::new(Blit::new(device, format)));
        return Arc::clone(b);
    }
    let b = Hot::new(device, || Arc::new(Blit::new(device, format)));
    let shared = Arc::clone(&b);
    cache.push(b);
    shared
}

pub(super) fn warm_up(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) {
    blit(device, format);
}

impl Blit {
    fn new(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Quad>() as u64),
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
        let module = SHADER.module(device, "blit_shader");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |label: &str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = make("blit", wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let sky_alpha = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
        let sky_pipeline = make("blit_sky_polar", wgpu::BlendState { color: wgpu::BlendComponent::OVER, alpha: sky_alpha });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blit_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self { device: device.clone(), format, layout, pipeline, sky_pipeline, sampler, groups: Mutex::default() }
    }

    fn group(&self, buffer: &wgpu::Buffer, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit_group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: wgpu::BufferSize::new(size_of::<Quad>() as u64) }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }

    /// 要留到以后的帧里接着用的贴图：参数单独一个小缓冲
    pub(crate) fn bind(&self, view: &wgpu::TextureView, quad: Quad) -> Bound {
        let buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("blit_quad"),
            contents: bytemuck::bytes_of(&quad),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        Bound { group: self.group(&buf, view), offset: 0 }
    }

    /// 只在这一帧里画的贴图
    pub(crate) fn bind_frame(&self, uniforms: &mut FrameUniforms, view: &wgpu::TextureView, quad: Quad) -> Bound {
        let (offset, _) = uniforms.push(&[quad]);
        let buffer = uniforms.buffer();
        let group = self.groups.lock().unwrap_or_else(PoisonError::into_inner).get(buffer, view, || self.group(buffer, view));
        Bound { group, offset }
    }

    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, bound: &Bound) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bound.group, &[bound.offset]);
        pass.draw(0..4, 0..1);
    }

    /// 同 draw，按 sky_pipeline 铺天空（天空算着偏振时）
    pub(crate) fn draw_sky(&self, pass: &mut wgpu::RenderPass<'_>, bound: &Bound) {
        pass.set_pipeline(&self.sky_pipeline);
        pass.set_bind_group(0, &bound.group, &[bound.offset]);
        pass.draw(0..4, 0..1);
    }
}
