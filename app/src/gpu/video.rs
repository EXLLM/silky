//! 视频背景（见 video.rs）：播放线程交出的最新一帧换进贴图，按 cover 铺满绘制范围（居中裁掉多出的部分），带圆角。
//!
//! - 帧是 YUV 4:2:0：Y、U、V 三个平面各上传成一张 R8 贴图，来了新帧时用一遍全屏三角形按色彩矩阵转进一张 RGBA 贴图
//!   （色度按位置双线性取，与 video.rs 的 Frame::to_rgba 同一套），之后照旧交给 blit 合成；
//! - [`VideoHost`]：一路视频背景一份，记着显卡上的贴图与换进去的是哪一帧。按新尺寸重开播放时旧的那张先留着，
//!   新的第一帧到了再换（期间按 cover 拉伸），不闪一下封面；
//! - [`VideoDraw`]：每帧新建的一次绘制。还一帧都没有时什么也不画：底下的封面照旧露着

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use silky_flat::renderer::{CustomDraw, DrawContext, PrepareContext};
use silky_flat::wgpu;
use wgpu::util::DeviceExt;

use super::blit::{self, Quad};
use crate::media::video::Player;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Shown {
    device: Arc<wgpu::Device>,
    /// Y、U、V 三个平面
    planes: [wgpu::Texture; 3],
    /// 转好的 RGBA（blit 读它）
    view: wgpu::TextureView,
    convert: wgpu::BindGroup,
    params: wgpu::Buffer,
    size: (u32, u32),
    /// 换进去的是哪一路的第几帧
    frame: (u64, u64),
}

/// 着色器读的参数：三行矩阵（见 video::Colors::matrix）与色度在横向上的偏移（贴图坐标）
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    rows: [[f32; 4]; 3],
    /// x：色度横向偏半个亮度像素（与偶数列对齐），其余不用
    shift: [f32; 4],
}

/// 写在这里、不放进 .wgsl 文件接热重载（silky_shader）：只有几行，颜色矩阵在 Rust 里按色彩空间算好（Params::rows），要调的都在这边
const SHADER: &str = r"
struct Params { rows: array<vec4<f32>, 3>, shift: vec4<f32> }
@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var u_plane: texture_2d<f32>;
@group(0) @binding(2) var v_plane: texture_2d<f32>;
@group(0) @binding(3) var chroma: sampler;
@group(0) @binding(4) var<uniform> p: Params;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(y_plane));
    let y = textureLoad(y_plane, vec2<i32>(pos.xy), 0).r;
    let at = pos.xy / size + vec2<f32>(p.shift.x, 0.0);
    let yuv = vec4<f32>(y, textureSampleLevel(u_plane, chroma, at, 0.0).r, textureSampleLevel(v_plane, chroma, at, 0.0).r, 1.0);
    return vec4<f32>(clamp(vec3<f32>(dot(p.rows[0], yuv), dot(p.rows[1], yuv), dot(p.rows[2], yuv)), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
";

/// 转换用的管线：每个设备一份
struct Convert {
    device: Arc<wgpu::Device>,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
}

static CONVERT: Mutex<Vec<Arc<Convert>>> = Mutex::new(Vec::new());

fn convert(device: &Arc<wgpu::Device>) -> Arc<Convert> {
    let mut all = lock(&CONVERT);
    all.retain(|c| Arc::strong_count(&c.device) > 1 || Arc::ptr_eq(&c.device, device));
    if let Some(c) = all.iter().find(|c| Arc::ptr_eq(&c.device, device)) {
        return c.clone();
    }
    let tex = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("video_yuv"),
        entries: &[
            tex(0),
            tex(1),
            tex(2),
            wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(size_of::<Params>() as u64) },
                count: None,
            },
        ],
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("video_yuv"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("video_yuv"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("video_yuv"),
        layout: Some(&pl),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8Unorm, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("video_chroma"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let c = Arc::new(Convert { device: device.clone(), layout, pipeline, sampler });
    all.push(c.clone());
    c
}

#[derive(Default)]
pub(crate) struct VideoHost {
    shown: Mutex<Option<Shown>>,
}

impl VideoHost {
    pub(crate) fn new() -> Arc<Self> {
        Arc::default()
    }
}

/// 一次绘制：player 的最新一帧，圆角 radius（设备像素），不透明度 alpha
pub(crate) struct VideoDraw {
    host: Arc<VideoHost>,
    player: Arc<Player>,
    radius: f32,
    alpha: f32,
    bound: Mutex<Option<blit::Bound>>,
}

impl VideoDraw {
    pub(crate) fn new(host: Arc<VideoHost>, player: Arc<Player>, radius: f32, alpha: f32) -> Self {
        Self { host, player, radius, alpha, bound: Mutex::new(None) }
    }
}

/// 一帧换进贴图：三个平面上传，再转进 RGBA。尺寸、设备没变时贴图与绑定都留着用
fn upload(device: &Arc<wgpu::Device>, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, shown: &mut Option<Shown>, player: u64, f: &crate::media::video::Frame) {
    let size = (f.width, f.height);
    let fits = shown.as_ref().is_some_and(|s| Arc::ptr_eq(&s.device, device) && s.size == size);
    if !fits {
        let texture = |label, w: u32, h: u32, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let plane = |label, w, h| {
            texture(label, w, h, wgpu::TextureFormat::R8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST)
        };
        let (w, h) = size;
        let planes = [plane("video_y", w, h), plane("video_u", w / 2, h / 2), plane("video_v", w / 2, h / 2)];
        // COPY_SRC：测试读回来对照
        let rgba = texture("video_frame", w, h, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let view = rgba.create_view(&wgpu::TextureViewDescriptor::default());
        let c = convert(device);
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("video_yuv"),
            contents: bytemuck::bytes_of(&Params { rows: f.colors.matrix(), shift: [0.5 / w as f32, 0.0, 0.0, 0.0] }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let views = planes.each_ref().map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let convert = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video_yuv"),
            layout: &c.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&views[0]) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[1]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[2]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&c.sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: params.as_entire_binding() },
            ],
        });
        // 先放掉旧的再建：两份全尺寸贴图不同时占着显存
        *shown = None;
        *shown = Some(Shown { device: device.clone(), planes, view, convert, params, size, frame: (0, 0) });
    }
    let Some(s) = shown.as_mut() else { return };
    // 换了一路（同样大小、矩阵可能不同）：参数跟着换
    if s.frame.0 != player {
        let w = size.0 as f32;
        queue.write_buffer(&s.params, 0, bytemuck::bytes_of(&Params { rows: f.colors.matrix(), shift: [0.5 / w, 0.0, 0.0, 0.0] }));
    }
    for (t, data) in s.planes.iter().zip(f.planes()) {
        let ext = t.size();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(ext.width), rows_per_image: Some(ext.height) },
            ext,
        );
    }
    let c = convert(device);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("video_yuv"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &s.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&c.pipeline);
    pass.set_bind_group(0, &s.convert, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    s.frame = (player, f.seq);
}

impl CustomDraw for VideoDraw {
    fn label(&self) -> [&'static str; 3] {
        ["video.prep", "video.backdrop", "video.draw"]
    }

    fn prepare(&self, cx: &mut PrepareContext<'_>) {
        self.player.touch();
        let mut shown = lock(&self.host.shown);
        // 显卡换了（重置）：旧贴图不能用了
        if shown.as_ref().is_some_and(|s| !Arc::ptr_eq(&s.device, cx.device)) {
            *shown = None;
        }
        {
            let frame = self.player.frame();
            if let Some(f) = frame.as_ref().filter(|f| shown.as_ref().is_none_or(|s| s.frame != (self.player.id(), f.seq))) {
                upload(cx.device, cx.queue, cx.encoder, &mut shown, self.player.id(), f);
            }
        }
        let bound = shown.as_ref().map(|s| {
            let b = cx.info.bounds;
            let rect = [b.x, b.y, b.width, b.height];
            // 圆角的边缘抗锯齿：里外各半个像素
            let rounded = self.radius > 0.0;
            let quad = Quad {
                rect,
                uv: silky_flat::cover_uv([s.size.0 as f32, s.size.1 as f32], [rect[2], rect[3]]),
                viewport: cx.info.viewport.map(|v| v as f32),
                opacity: self.alpha * cx.info.opacity,
                opaque: 1.0,
                bicubic: 0.0,
                dither: 0.0,
                fade: [0.0; 2],
                tint: [0.0; 4],
                shade: 1.0,
                mask_radius: if rounded { self.radius } else { 0.0 },
                mask_feather: if rounded { 1.0 } else { 0.0 },
                mask_inset: if rounded { 0.5 } else { 0.0 },
                mask: if rounded { rect } else { [0.0; 4] },
                mask2: [0.0; 4],
            };
            blit::blit(cx.device, cx.info.target_format).bind(&s.view, quad)
        });
        *lock(&self.bound) = bound;
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        if let Some(bound) = lock(&self.bound).take() {
            blit::blit(cx.device, cx.info.target_format).draw(cx.pass, &bound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::video::{Colors, Frame};

    /// 没有可用的显卡（无头的 CI）时跳过
    fn device() -> Option<(Arc<wgpu::Device>, wgpu::Queue)> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
        let instance = wgpu::Instance::new(desc);
        let adapter = silky_flat::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        let (device, queue) = silky_flat::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        Some((Arc::new(device), queue))
    }

    /// 显卡转出来的与 CPU 上的 Frame::to_rgba 逐像素一致（差不过 1/255）：三种矩阵、色度按位置插值
    #[test]
    fn the_gpu_converts_like_the_cpu() {
        let Some((device, queue)) = device() else { return;
        };
        let (w, h) = (10u32, 6u32);
        let n = (w * h) as usize;
        let c = n / 4;
        let mut yuv: Vec<u8> = (0..n).map(|i| (16 + (i * 37) % 220) as u8).collect();
        yuv.extend((0..c).map(|i| (16 + (i * 53) % 225) as u8));
        yuv.extend((0..c).map(|i| (16 + (i * 91 + 40) % 225) as u8));
        for colors in [Colors::BT601, Colors::BT709, Colors::BT2020] {
            let f = Frame { width: w, height: h, yuv: yuv.clone(), colors, seq: 1 };
            let mut shown = None;
            let mut enc = device.create_command_encoder(&Default::default());
            upload(&device, &queue, &mut enc, &mut shown, 1, &f);
            let s = shown.as_ref().unwrap();
            let row = 256u32;
            let buf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
            enc.copy_texture_to_buffer(
                s.view.texture().as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            queue.submit([enc.finish()]);
            buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = buf.slice(..).get_mapped_range().unwrap().to_vec();
            let gpu: Vec<u8> = data.chunks(row as usize).flat_map(|r| r[..(w * 4) as usize].to_vec()).collect();
            let cpu = f.to_rgba();
            let worst = gpu.iter().zip(&cpu).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 1, "{colors:?}：差了 {worst}/255");
        }
    }
}
