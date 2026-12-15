//! 模糊精灵：字形与图片按高斯模糊画出来。
//!
//! 主渲染之前，这一帧的模糊精灵逐个可分离地卷积进暂存贴图：水平一遍从贴图集的块（或图片）写进 A，
//! 竖直一遍从 A 写进 B（blur_pass.wgsl）。σ 到了几个纹素后每一遍都按 2 的幂缩小，所以重模糊与轻模糊开销差不多。
//! 主渲染里每个精灵是一个采样 B 的四边形（blur_draw.wgsl），一批精灵一次绘制。
//!
//! 单色字形的粗细曲线（与清晰字形同一条）在模糊之前、按清晰的覆盖度过：CSS 的 `filter: blur()`
//! 模糊的是已经画好的字。校正放在模糊之后的话，模糊摊薄的那层淡晕会被成倍加深，入场中的字是一团发黑的墨

use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use silky_shader::{wgsl, Wgsl};
use smallvec::SmallVec;

use crate::scene::{BlurSource, BlurSprite};
use crate::pane::fast_ceil;

static PASS: Wgsl = wgsl!("src/renderer/blur_pass.wgsl");
static DRAW: Wgsl = wgsl!("src/renderer/blur_draw.wgsl");

/// 暂存贴图的宽度：各区域按行（shelf）排开
const SCRATCH_WIDTH: u32 = 2048;
/// 暂存贴图按这么多行一档加高
const SCRATCH_ROWS: u32 = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PassInstance {
    dst: [f32; 4],
    src: [f32; 4],
    blur: [f32; 4],
    /// 单色字形在模糊前的覆盖度校正（见 ink_for）；其余为 0
    ink: [f32; 4],
    target_size: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawInstance {
    bounds: [f32; 4],
    map: [f32; 4],
    region: [f32; 4],
    color: [f32; 4],
    params: [f32; 4],
    clip: [f32; 4],
    kind: f32,
    edge: [f32; 4],
    /// 属于哪一层动画（见 motion.rs）
    node: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawParams {
    scratch_size: [f32; 2],
    pad: [f32; 2],
}

/// 模糊的源贴图
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum Src {
    Mono,
    Color,
    Image(u64),
}

struct Plan {
    src: Src,
    tile: [f32; 4],
    sigma: [f32; 2],
    pad: [f32; 2],
    step: [f32; 2],
    a_size: [u32; 2],
    b_size: [u32; 2],
    a_at: [u32; 2],
    b_at: [u32; 2],
}

#[derive(Default)]
struct Shelves {
    x: u32,
    y: u32,
    row_height: u32,
}

impl Shelves {
    fn place(&mut self, [w, h]: [u32; 2]) -> [u32; 2] {
        if self.x + w > SCRATCH_WIDTH {
            self.y += self.row_height;
            self.x = 0;
            self.row_height = 0;
        }
        let at = [self.x, self.y];
        self.x += w;
        self.row_height = self.row_height.max(h);
        at
    }

    fn height(&self) -> u32 {
        self.y + self.row_height
    }
}

/// 单色字形的粗细曲线参数（与 shaders.wgsl 的 text_alpha 一致）：β、两个空位、启用标记
fn ink_for(color: [f32; 4]) -> [f32; 4] {
    let b = color[0] * 0.30 + color[1] * 0.59 + color[2] * 0.11;
    [super::globals::text_bias_at(b), 0.0, 0.0, 1.0]
}

/// σ 个纹素模糊的一个方向的缩小倍数：σ 不到 4 个纹素时不缩小（流式输出的字大多在这个范围，晕的细节全留着），
/// 再大就让 σ 保持在 2～4 个输出纹素，高斯本身就够当抗锯齿滤波
fn step_for(sigma: f32) -> f32 {
    if sigma < 4.0 {
        1.0
    } else {
        2.0f32.powi((sigma / 2.0).log2().floor() as i32).min(16.0)
    }
}

/// 缩小过的结果按三次 B 样条放大，放大本身相当于方差 step²/3 的模糊：卷积时先扣掉，
/// 跨过缩小倍数的档位时模糊程度连续，字不会忽然变糊一点
fn pass_sigma(sigma: f32, step: f32) -> f32 {
    if step > 1.0 {
        (sigma * sigma - step * step / 3.0).max(0.25).sqrt()
    } else {
        sigma
    }
}

pub(crate) struct BlurRenderer {
    scratch_format: wgpu::TextureFormat,
    src_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    h_pipeline: wgpu::RenderPipeline,
    v_pipeline: wgpu::RenderPipeline,
    draw_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    scratch: Option<Scratch>,
    /// 读各张源贴图的绑定（字形贴图集两页，加上用到的图片）
    src_groups: crate::FastMap<Src, (wgpu::TextureView, wgpu::BindGroup, bool)>,
    pass_instances: Option<wgpu::Buffer>,
    draw_instances: Option<wgpu::Buffer>,
    /// 这一帧有模糊精灵
    ready: bool,
    /// prepare 的中间结果，容量留给下一帧：入场时一帧上千个精灵，这几个数组加起来几百 KB，每帧分配一遍太浪费
    plans: Vec<Option<Plan>>,
    order: Vec<usize>,
    pass: Vec<PassInstance>,
    draws: Vec<DrawInstance>,
    /// 暂存贴图里现有的卷积结果：滑动、裁切和淡化变化时只重传合成实例。
    uses_atlas: bool,
    atlas_dirty: bool,
    cached_draws: Vec<DrawInstance>,
    cached_pass: Vec<PassInstance>,
    cached_sources: SmallVec<[(Option<wgpu::TextureView>, Range<u32>); 4]>,
}

/// 暂存贴图（水平一遍写 A，竖直一遍写 B）与读它们的绑定：只增不减，稳定的动画每帧接着用
struct Scratch {
    size: [u32; 2],
    a: wgpu::TextureView,
    b: wgpu::TextureView,
    /// 竖直一遍读 A
    a_group: wgpu::BindGroup,
    /// 主渲染读 B
    draw_group: wgpu::BindGroup,
}

fn begin_pass<'e>(encoder: &'e mut wgpu::CommandEncoder, view: &wgpu::TextureView, label: &str, preserve: bool) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            ops: wgpu::Operations { load: if preserve { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) }, store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        ..Default::default()
    })
}

fn instance_buffer(device: &wgpu::Device, slot: &mut Option<wgpu::Buffer>, bytes: &[u8], label: &str) {
    let len = bytes.len() as u64;
    if slot.as_ref().is_none_or(|b| b.size() < len) {
        *slot = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: len.next_power_of_two().max(4096),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
}

impl BlurRenderer {
    /// 半精度浮点：又淡又宽的模糊不出色带；不能渲染到它时退回 8 位
    pub(crate) fn scratch_format(adapter: &wgpu::Adapter) -> wgpu::TextureFormat {
        let f = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float);
        if f.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT) && f.flags.contains(wgpu::TextureFormatFeatureFlags::FILTERABLE) {
            wgpu::TextureFormat::Rgba16Float
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        }
    }

    pub(crate) fn new(device: &wgpu::Device, scratch_format: wgpu::TextureFormat, target_format: wgpu::TextureFormat, globals_layout: &wgpu::BindGroupLayout) -> Self {
        let src_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur_src_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur_draw_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<DrawParams>() as u64),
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
        let pass_module = PASS.module(device, "blur_pass_shader");
        let draw_module = DRAW.module(device, "blur_draw_shader");
        let pass_attributes = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x2];
        let draw_attributes = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32, 7 => Float32x4, 8 => Uint32
        ];
        let pass_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blur_pass_layout"),
            bind_group_layouts: &[Some(&src_layout)],
            immediate_size: 0,
        });
        let draw_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blur_draw_layout"),
            bind_group_layouts: &[Some(globals_layout), Some(&draw_layout)],
            immediate_size: 0,
        });
        #[allow(clippy::too_many_arguments)]
        let pipeline = |label: &str,
                        layout: &wgpu::PipelineLayout,
                        module: &wgpu::ShaderModule,
                        vs: &str,
                        fs: &str,
                        stride: usize,
                        attributes: &[wgpu::VertexAttribute],
                        format: wgpu::TextureFormat,
                        blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    buffers: &[Some(wgpu::VertexBufferLayout { array_stride: stride as u64, step_mode: wgpu::VertexStepMode::Instance, attributes })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pass_stride = std::mem::size_of::<PassInstance>();
        let h_pipeline = pipeline("blur_h", &pass_layout, &pass_module, "vs_blur", "fs_blur_h", pass_stride, &pass_attributes, scratch_format, None);
        let v_pipeline = pipeline("blur_v", &pass_layout, &pass_module, "vs_blur", "fs_blur_v", pass_stride, &pass_attributes, scratch_format, None);
        let draw_pipeline = pipeline(
            "blurred_sprites",
            &draw_pipeline_layout,
            &draw_module,
            "vs_blurred",
            "fs_blurred",
            std::mem::size_of::<DrawInstance>(),
            &draw_attributes,
            target_format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blur_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blur_params"),
            size: std::mem::size_of::<DrawParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            scratch_format,
            src_layout,
            draw_layout,
            h_pipeline,
            v_pipeline,
            draw_pipeline,
            sampler,
            params,
            scratch: None,
            pass_instances: None,
            draw_instances: None,
            ready: false,
            src_groups: Default::default(),
            plans: Vec::new(),
            order: Vec::new(),
            pass: Vec::new(),
            draws: Vec::new(),
            uses_atlas: false,
            atlas_dirty: false,
            cached_draws: Vec::new(),
            cached_pass: Vec::new(),
            cached_sources: SmallVec::new(),
        }
    }

    /// 字形源贴图写入了新像素，即使卷积的参数没有变也要重新计算。
    pub(crate) fn atlas_written(&mut self) -> bool {
        self.atlas_dirty |= self.uses_atlas;
        self.uses_atlas
    }

    /// 放掉暂存贴图与实例缓冲（见 Renderer::trim）
    pub(crate) fn trim(&mut self) {
        self.scratch = None;
        self.ready = false;
        self.src_groups.clear();
        self.pass_instances = None;
        self.draw_instances = None;
        self.plans = Vec::new();
        self.order = Vec::new();
        self.pass = Vec::new();
        self.draws = Vec::new();
        self.cached_draws = Vec::new();
        self.uses_atlas = false;
        self.atlas_dirty = false;
        self.cached_pass = Vec::new();
        self.cached_sources = SmallVec::new();
    }

    /// 把这一帧的精灵模糊进暂存贴图，写好它们的绘制实例。source 给出各源贴图。
    pub(crate) fn prepare<'v>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        sprites: &[BlurSprite],
        source: impl Fn(Src) -> Option<&'v wgpu::TextureView>,
    ) {
        self.ready = !sprites.is_empty();
        if !self.ready {
            self.src_groups.clear();
            self.cached_sources.clear();
            self.cached_pass.clear();
            self.uses_atlas = false;
            return;
        }
        let max_rows = device.limits().max_texture_dimension_2d;
        let (mut a_shelves, mut b_shelves) = (Shelves::default(), Shelves::default());
        let mut plans = std::mem::take(&mut self.plans);
        plans.clear();
        plans.extend(sprites.iter().map(|s| {
                let (src, tile) = match &s.source {
                    BlurSource::Atlas { color, tile } => (if *color { Src::Color } else { Src::Mono }, tile.map(|v| v as f32)),
                    BlurSource::Image(img) => {
                        let sz = img.size();
                        (Src::Image(img.id), [0.0, 0.0, sz.width as f32, sz.height as f32])
                    }
                };
                let (tw, th) = (tile[2], tile[3]);
                let (sw, sh) = (s.sprite_bounds.width, s.sprite_bounds.height);
                let mono = matches!(src, Src::Mono);
                if tw < 1.0
                    || th < 1.0
                    || sw <= 0.0
                    || sh <= 0.0
                    || s.gain <= 0.0
                    || s.bounds.width <= 0.0
                    || s.bounds.height <= 0.0
                    || s.clip[2] <= s.clip[0]
                    || s.clip[3] <= s.clip[1]
                    || (!mono && s.color[3] <= 0.0)
                {
                    return None;
                }
                // 每个源纹素对应几个设备像素（字形是 1；图片可能缩放）
                let k = [sw / tw, sh / th];
                let sigma = [s.sigma[0].max(0.0) / k[0], s.sigma[1].max(0.0) / k[1]];
                // 至少一个纹素的透明边：精灵画在亚像素位置上时，四边夹取到的是透明而不是字形边缘的墨
                let pad = sigma.map(|s| fast_ceil(s * 3.0).max(1.0));
                let step = sigma.map(step_for);
                let sigma = [pass_sigma(sigma[0], step[0]), pass_sigma(sigma[1], step[1])];
                let a_size = [fast_ceil((tw + 2.0 * pad[0]) / step[0]) as u32, th as u32];
                let b_size = [a_size[0], fast_ceil((th + 2.0 * pad[1]) / step[1]) as u32];
                if a_size[0] > SCRATCH_WIDTH || b_size[1] > SCRATCH_WIDTH || a_size[1] > SCRATCH_WIDTH {
                    return None;
                }
                let a_at = a_shelves.place(a_size);
                let b_at = b_shelves.place(b_size);
                if a_shelves.height() > max_rows || b_shelves.height() > max_rows {
                    return None;
                }
                Some(Plan { src, tile, sigma, pad, step, a_size, b_size, a_at, b_at })
        }));

        // 暂存贴图只增不减（按整档），稳定的动画不再分配
        let rows = a_shelves.height().max(b_shelves.height()).max(1).next_multiple_of(SCRATCH_ROWS).min(max_rows);
        let width = SCRATCH_WIDTH.min(max_rows);
        if self.scratch.as_ref().is_none_or(|sc| sc.size[1] < rows) {
            let make = |label| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d { width, height: rows, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: self.scratch_format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default())
            };
            let (a, b) = (make("blur_scratch_a"), make("blur_scratch_b"));
            let a_group = Self::src_group(device, &self.src_layout, &a);
            let draw_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("blur_draw_group"),
                layout: &self.draw_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&b) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&DrawParams { scratch_size: [width as f32, rows as f32], pad: [0.0; 2] }));
            self.scratch = Some(Scratch { size: [width, rows], a, b, a_group, draw_group });
        }
        let Some(scratch) = self.scratch.as_ref() else {
            self.plans = plans;
            return;
        };
        let a_dims = scratch.size.map(|v| v as f32);
        let b_dims = a_dims;

        // 水平一遍的实例按源贴图分组（各一个绑定），然后是竖直一遍的
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        order.extend((0..plans.len()).filter(|&i| plans[i].is_some()));
        order.sort_by_key(|&i| match plans[i].as_ref().expect("filtered").src {
            Src::Mono => (0, 0),
            Src::Color => (1, 0),
            Src::Image(id) => (2, id),
        });
        let mut pass = std::mem::take(&mut self.pass);
        pass.clear();
        let mut groups: SmallVec<[(Src, Range<u32>); 4]> = SmallVec::new();
        for &i in &order {
            let p = plans[i].as_ref().expect("filtered");
            let at = pass.len() as u32;
            match groups.last_mut() {
                Some((src, range)) if *src == p.src => range.end = at + 1,
                _ => groups.push((p.src, at..at + 1)),
            }
            let poly = !matches!(p.src, Src::Mono);
            let mode = match &sprites[i].source {
                BlurSource::Image(img) if img.is_mipmapped() => 2.0,
                _ => poly as u32 as f32,
            };
            pass.push(PassInstance {
                dst: [p.a_at[0] as f32, p.a_at[1] as f32, p.a_size[0] as f32, p.a_size[1] as f32],
                src: p.tile,
                blur: [p.sigma[0], p.pad[0], p.step[0], mode],
                ink: if poly { [0.0; 4] } else { ink_for(sprites[i].color) },
                target_size: a_dims,
            });
        }
        let v_start = pass.len() as u32;
        for &i in &order {
            let p = plans[i].as_ref().expect("filtered");
            let poly = !matches!(p.src, Src::Mono);
            pass.push(PassInstance {
                dst: [p.b_at[0] as f32, p.b_at[1] as f32, p.b_size[0] as f32, p.b_size[1] as f32],
                src: [p.a_at[0] as f32, p.a_at[1] as f32, p.a_size[0] as f32, p.a_size[1] as f32],
                blur: [p.sigma[1], p.pad[1], p.step[1], poly as u32 as f32],
                ink: [0.0; 4],
                target_size: b_dims,
            });
        }
        let v_end = pass.len() as u32;

        let mut draws = std::mem::take(&mut self.draws);
        draws.clear();
        draws.extend(sprites.iter().zip(&plans).map(|(s, p)| {
                let Some(p) = p else { return DrawInstance::zeroed() };
                let sb = s.sprite_bounds;
                // 设备像素 → 源纹素 → B 里区域的纹素
                let kx = sb.width / p.tile[2];
                let ky = sb.height / p.tile[3];
                let map = [
                    1.0 / (kx * p.step[0]),
                    p.b_at[0] as f32 + (p.pad[0] - sb.x / kx) / p.step[0],
                    1.0 / (ky * p.step[1]),
                    p.b_at[1] as f32 + (p.pad[1] - sb.y / ky) / p.step[1],
                ];
                let region = [p.b_at[0] as f32, p.b_at[1] as f32, (p.b_at[0] + p.b_size[0]) as f32, (p.b_at[1] + p.b_size[1]) as f32];
                let poly = !matches!(p.src, Src::Mono);
                DrawInstance {
                    bounds: [s.bounds.x, s.bounds.y, s.bounds.width, s.bounds.height],
                    map,
                    region,
                    color: s.color,
                    params: [s.gain, 1.0, s.fade[0], s.fade[1]],
                    clip: s.clip,
                    kind: poly as u32 as f32,
                    edge: s.edge,
                    node: s.node,
                }
        }));

        let pass_bytes: &[u8] = bytemuck::cast_slice(&pass);
        let draw_bytes: &[u8] = bytemuck::cast_slice(&draws);
        if draw_bytes != bytemuck::cast_slice::<_, u8>(&self.cached_draws) {
            instance_buffer(device, &mut self.draw_instances, draw_bytes, "blur_draw_instances");
            queue.write_buffer(self.draw_instances.as_ref().expect("created"), 0, draw_bytes);
            std::mem::swap(&mut draws, &mut self.cached_draws);
        }
        if pass.is_empty() {
            self.src_groups.clear();
            self.cached_pass.clear();
            self.cached_sources.clear();
        }
        self.uses_atlas = groups.iter().any(|(src, _)| !matches!(src, Src::Image(_)));

        let cached = pass_bytes == bytemuck::cast_slice::<_, u8>(&self.cached_pass)
            && self.cached_sources.len() == groups.len()
            && self.cached_sources.iter().zip(&groups).all(|((view, cached_range), (src, range))| {
                cached_range == range && view.as_ref() == source(*src)
            });
        let dirty = std::mem::take(&mut self.atlas_dirty);
        if !pass.is_empty() && (!cached || dirty) {
            // 两趟都按源排序，图集在图片前面。只有图集写入时保留 B 中图片的结果。
            let glyphs = groups.iter().take_while(|(src, _)| !matches!(src, Src::Image(_))).map(|(_, r)| r.end).last().unwrap_or(0);
            let partial = cached && dirty && glyphs < v_start;
            let v_end = if partial { v_start + glyphs } else { v_end };
            instance_buffer(device, &mut self.pass_instances, pass_bytes, "blur_pass_instances");
            let instances = self.pass_instances.as_ref().expect("created");
            if !cached { queue.write_buffer(instances, 0, pass_bytes); }
            let stride = std::mem::size_of::<PassInstance>() as u64;
            let slice = |range: Range<u32>| instances.slice(u64::from(range.start) * stride..u64::from(range.end) * stride);
            {
                let mut rpass = begin_pass(encoder, &scratch.a, "blur_h", false);
                rpass.set_pipeline(&self.h_pipeline);
                for (src, range) in &groups {
                    if partial && range.start >= glyphs { break; }
                    let Some(view) = source(*src) else { continue };
                    let entry = self.src_groups.entry(*src).or_insert_with(|| {
                        (view.clone(), Self::src_group(device, &self.src_layout, view), false)
                    });
                    if entry.0 != *view {
                        *entry = (view.clone(), Self::src_group(device, &self.src_layout, view), false);
                    }
                    entry.2 = !partial;
                    rpass.set_bind_group(0, &entry.1, &[]);
                    rpass.set_vertex_buffer(0, slice(range.clone()));
                    rpass.draw(0..4, 0..range.len() as u32);
                }
            }
            {
                let mut rpass = begin_pass(encoder, &scratch.b, "blur_v", partial);
                rpass.set_pipeline(&self.v_pipeline);
                rpass.set_bind_group(0, &scratch.a_group, &[]);
                rpass.set_vertex_buffer(0, slice(v_start..v_end));
                rpass.draw(0..4, 0..v_end - v_start);
            }
            // 局部重画时图片批次仍在复用，只在完整重建时淘汰。
            if !partial {
                self.src_groups.retain(|_, entry| std::mem::take(&mut entry.2));
            }
            if !cached {
                std::mem::swap(&mut self.cached_pass, &mut pass);
                self.cached_sources.clear();
                self.cached_sources.extend(groups.into_iter().map(|(src, range)| (source(src).cloned(), range)));
            }
        }
        self.plans = plans;
        self.order = order;
        self.pass = pass;
        self.draws = draws;
    }

    fn src_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blur_src_group"),
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) }],
        })
    }

    /// 画这一帧模糊精灵里的 range 一段
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, globals: &wgpu::BindGroup, range: Range<u32>) {
        let (Some(scratch), Some(instances)) = (&self.scratch, &self.draw_instances) else { return };
        if range.is_empty() || !self.ready {
            return;
        }
        let stride = std::mem::size_of::<DrawInstance>() as u64;
        pass.set_pipeline(&self.draw_pipeline);
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, &scratch.draw_group, &[]);
        pass.set_vertex_buffer(0, instances.slice(u64::from(range.start) * stride..u64::from(range.end) * stride));
        pass.draw(0..4, 0..range.len() as u32);
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod tests {
    use super::*;
    use crate::atlas::{GlyphAtlas, Upload};
    use crate::geometry::{Point, Rect, Size};
    use crate::renderer::{DrawOutcome, Renderer};
    use crate::scene::Scene;
    use crate::sway::NodeGpu;

    #[test]
    fn moving_and_fading_sprites_reuse_blur_until_the_atlas_changes() {
        let _gpu = crate::check::gpu();
        let size = [64, 48];
        let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
        let mut renderer = match Renderer::new(&mut None, None, size, backends, false) {
            Ok(renderer) => renderer,
            Err(e) => {
                eprintln!("skip blur readback: {e:#}");
                return;
            }
        };
        let mut atlas = GlyphAtlas::new();
        let upload = |value| Upload { x: 0, y: 0, w: 8, h: 8, data: vec![value; 64] };
        atlas.mono.pending.push(upload(255));
        let mut scene = Scene::default();
        scene.push_blurred(BlurSprite {
            sprite_bounds: Rect::new(Point::new(16.0, 16.0), Size::new(8.0, 8.0)),
            bounds: Rect::new(Point::new(8.0, 8.0), Size::new(24.0, 24.0)),
            clip: [0.0, 0.0, 64.0, 48.0],
            color: [1.0; 4],
            sigma: [2.0; 2],
            gain: 1.0,
            fade: [1.0; 2],
            edge: [0.0; 4],
            node: 0,
            source: BlurSource::Atlas { color: false, tile: [0, 0, 8, 8] },
        });
        let draw = |renderer: &mut Renderer, scene: &mut Scene, atlas: &mut GlyphAtlas| {
            renderer.forget_painted();
            assert!(matches!(
                renderer.draw(scene, &[NodeGpu::ROOT], std::time::Instant::now(), atlas, crate::Srgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }, false, false, || {}),
                DrawOutcome::Presented
            ));
            renderer.read_offscreen().unwrap().2
        };

        let first = draw(&mut renderer, &mut scene, &mut atlas);
        let cached = renderer.blur.cached_pass.as_ptr();
        let sprite = &mut scene.blurred[0];
        sprite.bounds.x += 12.0;
        sprite.sprite_bounds.x += 12.0;
        sprite.color[3] = 0.5;
        let moved = draw(&mut renderer, &mut scene, &mut atlas);
        assert_eq!(renderer.blur.cached_pass.as_ptr(), cached);
        assert_ne!(moved, first);
        renderer.blur.atlas_written();
        assert_eq!(moved, draw(&mut renderer, &mut scene, &mut atlas));

        scene.blurred[0].sigma = [3.0; 2];
        let wider = draw(&mut renderer, &mut scene, &mut atlas);
        assert_ne!(moved, wider);

        atlas.mono.pending.push(upload(0));
        assert_ne!(wider, draw(&mut renderer, &mut scene, &mut atlas));

        // 同一张半透明白图，非预乘和预乘的结果必须一致。
        let bitmap = |v| crate::Bitmap::new(::image::RgbaImage::from_pixel(8, 8, ::image::Rgba([v, v, v, 128])));
        scene.blurred[0].source = BlurSource::Image(std::sync::Arc::new(bitmap(255)));
        let straight = draw(&mut renderer, &mut scene, &mut atlas);
        assert!(straight.iter().any(|&v| v != 0));
        scene.blurred[0].source = BlurSource::Image(std::sync::Arc::new(bitmap(128).mipmapped()));
        let premultiplied = draw(&mut renderer, &mut scene, &mut atlas);
        assert!(straight.iter().zip(&premultiplied).all(|(a, b)| a.abs_diff(*b) <= 1));
        let cached = renderer.blur.cached_pass.as_ptr();
        atlas.mono.pending.push(upload(255));
        assert_eq!(premultiplied, draw(&mut renderer, &mut scene, &mut atlas));
        assert_eq!(renderer.blur.cached_pass.as_ptr(), cached);

        let mut glyph = scene.blurred[0].clone();
        glyph.source = BlurSource::Atlas { color: false, tile: [0, 0, 8, 8] };
        glyph.bounds.x -= 20.;
        glyph.sprite_bounds.x -= 20.;
        scene.push_blurred(glyph);
        let mixed = draw(&mut renderer, &mut scene, &mut atlas);
        atlas.mono.pending.push(upload(0));
        let partial = draw(&mut renderer, &mut scene, &mut atlas);
        assert_ne!(mixed, partial);
        renderer.blur.cached_pass.clear();
        assert_eq!(partial, draw(&mut renderer, &mut scene, &mut atlas));
        assert_eq!(renderer.blur.src_groups.len(), 2);
        let BlurSource::Image(image) = &scene.blurred[0].source else { unreachable!() };
        let id = image.id;
        crate::image::release(image);
        renderer.trim();
        assert!(renderer.images.contains_key(&id), "重放还会用到当前画面的图片");
        draw(&mut renderer, &mut scene, &mut atlas);
        scene.clear();
        draw(&mut renderer, &mut scene, &mut atlas);
        assert!(renderer.blur.cached_sources.is_empty() && renderer.blur.src_groups.is_empty());
        assert!(!renderer.images.contains_key(&id));
    }
}
