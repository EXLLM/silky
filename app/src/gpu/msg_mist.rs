//! 只模糊消息，不模糊底下的背景图。消息不能单独画进一张透明的贴图（玻璃的对话框要折射窗口里已有的画面），
//! 所以事后抠：消息画上去之前拷一份画面 B，画完之后的画面是 F，两者有差别的像素就是消息，抠出来是一层带 alpha 的图，
//! 模糊之后盖回 B。没有消息的地方 F = B，抠出来是空的，背景图一个像素都不变。
//! 不用 B + 模糊(F − B)：不透明的对话框底下，模糊掉的差抵不掉 B 的细节，背景图的纹路会从框里透出来

use std::sync::{Arc, Mutex, PoisonError};

use silky_flat::renderer::{on_idle_trim, same_kind, BackdropContext, BindCache, CustomDraw, DrawContext, ScratchTextures};
use silky_flat::wgpu;
use silky_shader::{wgsl, Hot, Wgsl};

use super::{gauss, Custom};

/// 与 msg_mist.wgsl 的 Mist 一致
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    rect: [f32; 4],
    viewport: [f32; 2],
    fade: [f32; 2],
    uv_max: [f32; 2],
    opacity: f32,
    pad: f32,
}

type Scratch = (wgpu::Texture, wgpu::TextureView);

struct State {
    device: Arc<wgpu::Device>,
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    layer: wgpu::RenderPipeline,
    merge: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// 消息画上去之前的画面、消息层
    textures: [ScratchTextures<1>; 2],
    groups: [BindCache; 2],
    /// 这一帧拷好的区域：画在消息之后的那层用完清掉
    captured: Option<[u32; 4]>,
}

static SHADER: Wgsl = wgsl!("src/gpu/msg_mist.wgsl");

static CACHE: Mutex<Vec<Hot<Arc<Mutex<State>>>>> = Mutex::new(Vec::new());

fn trim_textures() {
    for g in CACHE.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        let mut g = g.lock().unwrap_or_else(PoisonError::into_inner);
        g.textures.iter_mut().for_each(ScratchTextures::clear);
        g.groups.iter_mut().for_each(BindCache::clear);
    }
}

fn state(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat, scratch_format: wgpu::TextureFormat) -> Arc<Mutex<State>> {
    on_idle_trim(trim_textures);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|g| Arc::ptr_eq(&g.lock().unwrap_or_else(PoisonError::into_inner).device, device));
    if let Some(g) = cache.iter_mut().find(|g| g.lock().unwrap_or_else(PoisonError::into_inner).format == format) {
        g.refresh(device, || Arc::new(Mutex::new(State::new(device, format, scratch_format))));
        return Arc::clone(g);
    }
    let g = Hot::new(device, || Arc::new(Mutex::new(State::new(device, format, scratch_format))));
    let shared = Arc::clone(&g);
    cache.push(g);
    shared
}

impl State {
    fn new(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat, scratch_format: wgpu::TextureFormat) -> Self {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("msg_mist_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Uniforms>() as u64),
                    },
                    count: None,
                },
                texture(1),
                texture(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let module = SHADER.module(device, "msg_mist_shader");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("msg_mist_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry, target| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("msg_mist"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), targets: &[Some(target)], compilation_options: Default::default() }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let layer = pipeline("fs_layer", wgpu::ColorTargetState { format: scratch_format, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let merge = pipeline("fs_merge", wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("msg_mist_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self { device: device.clone(), format, layout, layer, merge, sampler, textures: Default::default(), groups: Default::default(), captured: None }
    }

    fn texture(&mut self, i: usize, format: wgpu::TextureFormat, usage: wgpu::TextureUsages, w: u32, h: u32) -> Scratch {
        let device = self.device.clone();
        self.textures[i].get(&device, w, h, |size| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("msg_mist_texture"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        })
    }

    /// i：0 抠消息层，1 合成。t 是贴图 binding 1
    fn group(&mut self, i: usize, buffer: &wgpu::Buffer, t: &wgpu::TextureView, under: &wgpu::TextureView) -> wgpu::BindGroup {
        let (device, layout, sampler) = (&self.device, &self.layout, &self.sampler);
        self.groups[i].get(buffer, t, || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("msg_mist_group"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: wgpu::BufferSize::new(size_of::<Uniforms>() as u64) }),
                    },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(t) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(under) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        })
    }
}

/// 画在消息之前：把这一块拷走。背景拷贝的贴图这一帧后面的玻璃还要用，留不住
struct Under;

impl CustomDraw for Under {
    fn label(&self) -> [&'static str; 3] {
        ["mist_under.prep", "mist_under.backdrop", "mist_under.draw"]
    }

    fn backdrop(&self) -> bool {
        true
    }

    fn filter_backdrop(&self, cx: &mut BackdropContext<'_>) {
        let [_, _, w, h] = cx.region;
        let state = state(cx.device, cx.info.target_format, cx.scratch_format);
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        let (under, _) = s.texture(0, cx.info.target_format, wgpu::TextureUsages::COPY_DST, w, h);
        cx.encoder.copy_texture_to_texture(cx.texture.texture().as_image_copy(), under.as_image_copy(), wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });
        s.captured = Some(cx.region);
    }

    fn draw(&self, _cx: &mut DrawContext<'_, '_>) {}

    fn pairs(&self) -> i32 {
        1
    }

    fn unchanged(&self, last: &dyn CustomDraw, _elapsed: f64) -> bool {
        same_kind::<Self>(last).is_some()
    }
}

/// 画在消息之后：这一块换成没有消息的画面盖上模糊过的消息层
struct Over {
    /// 模糊的 σ（设备像素）
    sigma: f32,
    /// 这一块的高度的多少处模糊到顶
    rise: f32,
    bound: Mutex<Option<(wgpu::RenderPipeline, wgpu::BindGroup, u32)>>,
}

impl CustomDraw for Over {
    fn label(&self) -> [&'static str; 3] {
        ["mist_over.prep", "mist_over.backdrop", "mist_over.draw"]
    }

    fn backdrop(&self) -> bool {
        true
    }

    fn filter_backdrop(&self, cx: &mut BackdropContext<'_>) {
        let state = state(cx.device, cx.info.target_format, cx.scratch_format);
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        if s.captured.take() != Some(cx.region) {
            return;
        }
        let [x, y, w, h] = cx.region;
        let (_, under) = s.texture(0, cx.info.target_format, wgpu::TextureUsages::COPY_DST, w, h);
        let (layer, layer_view) = s.texture(1, cx.scratch_format, wgpu::TextureUsages::RENDER_ATTACHMENT, w, h);

        let size = [w as f32, h as f32];
        let (offset, _) = cx.uniforms.push(&[Uniforms { rect: [0.0, 0.0, size[0], size[1]], viewport: size, fade: [0.0; 2], uv_max: [0.0; 2], opacity: 1.0, pad: 0.0 }]);
        let group = s.group(0, cx.uniforms.buffer(), cx.texture, &under);
        {
            let mut pass = cx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("msg_mist_layer"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &layer_view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            pass.set_viewport(0.0, 0.0, size[0], size[1], 0.0, 1.0);
            pass.set_pipeline(&s.layer);
            pass.set_bind_group(0, &group, &[offset]);
            pass.draw(0..4, 0..1);
        }

        let blurred = gauss::blur(cx.device, cx.encoder, cx.uniforms, &layer_view, [w, h], [layer.width(), layer.height()], self.sigma, cx.scratch_format);
        let (offset, _) = cx.uniforms.push(&[Uniforms {
            rect: [x as f32, y as f32, size[0], size[1]],
            viewport: cx.info.viewport.map(|v| v as f32),
            fade: [y as f32, y as f32 + size[1] * self.rise],
            uv_max: blurred.uv_max,
            opacity: cx.info.opacity,
            pad: 0.0,
        }]);
        let group = s.group(1, cx.uniforms.buffer(), &blurred.view, &under);
        *self.bound.lock().unwrap_or_else(PoisonError::into_inner) = Some((s.merge.clone(), group, offset));
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        if let Some((pipeline, group, offset)) = self.bound.lock().unwrap_or_else(PoisonError::into_inner).take() {
            cx.pass.set_pipeline(&pipeline);
            cx.pass.set_bind_group(0, &group, &[offset]);
            cx.pass.draw(0..4, 0..1);
        }
    }

    fn pairs(&self) -> i32 {
        -1
    }

    fn unchanged(&self, last: &dyn CustomDraw, _elapsed: f64) -> bool {
        same_kind::<Self>(last).is_some_and(|l| (l.sigma, l.rise) == (self.sigma, self.rise))
    }
}

pub(crate) struct MsgMist;

impl MsgMist {
    /// (画在消息之前的一层, 画在消息之后的一层)，要铺在同一块上
    pub(crate) fn layers(sigma: f32, rise: f32) -> (Custom, Custom) {
        let over = Over { sigma, rise, bound: Mutex::new(None) };
        (Custom::new(Arc::new(Under)), Custom::new(Arc::new(over)))
    }
}
