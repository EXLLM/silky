//! 背景图的光影（着色器见 relight.wgsl）：拿这张图的深度图（silky_depth 估的）当浮雕，按一盏可调的灯算出每一点的受光与投影，
//! 存成一张和深度图一样大的受光图；贴到窗口时盖在背景图上，乘上去。
//!
//! 受光图只在灯变了的时候重画，平常每帧只有一次乘法混合，和贴一张图差不多。
//!
//! 图前面站着人物时（视觉小说，人物按同一盏灯受光，见 lamp.rs），贴的时候顺带按人物这一帧的覆盖图算人物投到背景上的影子：
//! 人物当作站在浮雕最前面的一层，背景上一点朝灯走到人物那么高，路过的地方盖着人物就照不到灯；身后那一圈补光也被人物挡掉一些
//! （relight.wgsl 的 actor_shade）

use bytemuck::{Pod, Zeroable};
use silky_shader::{wgsl, Hot, Wgsl};

use crate::sky::HDR;

static SHADER: Wgsl = wgsl!("src/shaders/relight.wgsl");

/// 一盏灯
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RelightLook {
    /// 光从画面的哪个方向来（度）：0 右，90 上，180 左
    pub azimuth: f32,
    /// 光与画面的夹角（度）：越小越贴着画面掠过、影子越长，90 是从看画的人身后正面打来
    pub elevation: f32,
    /// 冷暖：-1 冷白，0 白，1 暖黄。影子里的环境光往反方向偏一点
    pub warmth: f32,
    /// 明暗变化的强度（0..1）
    pub strength: f32,
    /// 投影的强度（0..2）
    pub shadow: f32,
}

/// 贴到窗口的一次
#[derive(Clone, Copy, Debug)]
pub struct RelightPaint {
    /// 窗口上的矩形（设备像素）：x、y、宽、高
    pub rect: [f32; 4],
    /// 用受光图的哪一块：左上 u、v，右下 u、v（图铺满时裁掉的部分不用）
    pub uv: [f32; 4],
    pub viewport: [f32; 2],
    pub opacity: f32,
    /// 圆角（设备像素）
    pub radius: f32,
    /// 前面站着的人物投到这块背景上的影子（0..1，0 为不算；覆盖图见 Relight::set_actors）
    pub actors: f32,
}

/// 与 relight.wgsl 的 Shade 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShadeUniform {
    light: [f32; 4],
    sun: [f32; 4],
    ambient: [f32; 4],
    size: [f32; 4],
}

/// 与 relight.wgsl 的 Paint 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PaintUniform {
    rect: [f32; 4],
    uv: [f32; 4],
    viewport: [f32; 2],
    opacity: f32,
    radius: f32,
    actors: [f32; 4],
}

/// 最近处比最远处高出多少（以图的高为 1）
const RELIEF: f32 = 0.28;
/// 求朝向前磨深度的 σ（深度图长边的比例）：大约是模型的一个块
const SMOOTH: f32 = 0.009;
/// 环境光占的比例：剩下的是这盏灯
pub(crate) const AMBIENT: f32 = 0.42;
const WARM: [f32; 3] = [1.0, 0.82, 0.62];
const COOL: [f32; 3] = [0.74, 0.86, 1.0];

fn luminance(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// 从白往 toward 偏 t（0..1），亮度归一
fn lean(toward: [f32; 3], t: f32) -> [f32; 3] {
    let c = [0, 1, 2].map(|i| 1.0 + (toward[i] - 1.0) * t);
    let l = luminance(c).max(1e-4);
    c.map(|v| v / l)
}

impl RelightLook {
    /// 指向光源（x 右、y 下、z 朝着看画的人）
    pub(crate) fn light(&self) -> [f32; 3] {
        let (az, el) = (self.azimuth.to_radians(), self.elevation.clamp(3.0, 90.0).to_radians());
        [el.cos() * az.cos(), -el.cos() * az.sin(), el.sin()]
    }

    /// 灯光与补光的颜色（亮度归一）
    pub(crate) fn colors(&self) -> ([f32; 3], [f32; 3]) {
        let t = self.warmth.clamp(-1.0, 1.0);
        if t >= 0.0 {
            (lean(WARM, t), lean(COOL, t * 0.6))
        } else {
            (lean(COOL, -t), lean(WARM, -t * 0.6))
        }
    }
}

const PAINT_SLOTS: u64 = 4;

/// 一张图的光影。深度图换了就建一个新的
pub struct Relight {
    size: [u32; 2],
    vis_layout: wgpu::BindGroupLayout,
    shade_layout: wgpu::BindGroupLayout,
    paint_pipeline_layout: wgpu::PipelineLayout,
    /// relight.wgsl 改了（热重载）在 update 开头重建，受光图重画
    pipes: Hot<Pipes>,
    sampler: wgpu::Sampler,
    depth: wgpu::TextureView,
    vis: wgpu::TextureView,
    shade: wgpu::TextureView,
    shade_uniform: wgpu::Buffer,
    paint_uniform: wgpu::Buffer,
    paint_layout: wgpu::BindGroupLayout,
    paint_group: wgpu::BindGroup,
    /// 贴图读的人物覆盖图（lamp.rs）；没有人物时是一格空的
    actors: wgpu::TextureView,
    no_actors: wgpu::TextureView,
    align: u64,
    /// 受光图是按哪盏灯画的
    drawn: Option<RelightLook>,
    composite: Option<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
}

/// 受光图的两遍（relight.wgsl），模块留着给贴回窗口的那条管线用
struct Pipes {
    module: wgpu::ShaderModule,
    vis: wgpu::RenderPipeline,
    shade: wgpu::RenderPipeline,
}

impl Pipes {
    fn new(device: &wgpu::Device, vis_layout: &wgpu::BindGroupLayout, shade_layout: &wgpu::BindGroupLayout) -> Self {
        let module = SHADER.module(device, "relight");
        let low = |layout: &wgpu::BindGroupLayout, entry: &str| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(entry), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_shade"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format: HDR, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let vis = low(vis_layout, "fs_vis");
        let shade = low(shade_layout, "fs_shade");
        Self { module, vis, shade }
    }
}

/// 可分离的高斯模糊，σ 为纹素
fn blur(src: &[f32], [w, h]: [u32; 2], sigma: f32) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let r = (sigma * 2.5).ceil() as isize;
    let kernel: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let total: f32 = kernel.iter().sum();
    let pass = |src: &[f32], step: usize, len: usize, lines: usize, stride: usize| {
        let mut dst = vec![0.0; src.len()];
        for line in 0..lines {
            for i in 0..len {
                let mut acc = 0.0;
                for (k, wgt) in kernel.iter().enumerate() {
                    let j = (i as isize + k as isize - r).clamp(0, len as isize - 1) as usize;
                    acc += src[line * stride + j * step] * wgt;
                }
                dst[line * stride + i * step] = acc / total;
            }
        }
        dst
    };
    let across = pass(src, 1, w, h, w);
    pass(&across, w, h, w, 1)
}

/// f32 → 半精度（0..1 的深度用不着次正规数与无穷）
pub(crate) fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    if exp <= 0 {
        return 0;
    }
    if exp >= 31 {
        return 0x7bff;
    }
    (((bits >> 16) & 0x8000) as u16) | ((exp as u16) << 10) | ((bits & 0x7f_ffff) >> 13) as u16
}

/// 受光图要的深度纹理的内容（Rg16Float）：r 原样，g 磨过的（朝向：模型按 14 像素一块看图，深度里有块的网格，求梯度会显成一道道条纹）。
/// 磨要在 CPU 上做一遍高斯模糊（518 宽的深度图几毫秒），在读入、估出深度的后台线程上先做好，渲染线程只管上传（见 Relight::with_depth）
#[derive(Clone, Debug)]
pub struct RelightDepth {
    size: [u32; 2],
    texels: Vec<u16>,
}

impl RelightDepth {
    /// depth：width×height 个 0..1 的深度（1 最近），按行
    pub fn new(width: u32, height: u32, depth: &[f32]) -> Self {
        let size = [width.max(1), height.max(1)];
        let n = (size[0] * size[1]) as usize;
        let mut raw: Vec<f32> = depth.iter().take(n).map(|v| v.clamp(0.0, 1.0)).collect();
        raw.resize(n, 0.0);
        let smooth = blur(&raw, size, SMOOTH * size[0].max(size[1]) as f32);
        let texels = raw.iter().zip(&smooth).flat_map(|(&r, &g)| [half(r), half(g)]).collect();
        Self { size, texels }
    }
}

impl Relight {
    /// depth：width×height 个 0..1 的深度（1 最近），按行。在这里磨深度：渲染线程上能先做好的话用 with_depth
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, width: u32, height: u32, depth: &[f32]) -> Self {
        Self::with_depth(device, queue, &RelightDepth::new(width, height, depth))
    }

    /// 深度纹理的内容已经备好（见 RelightDepth）
    pub fn with_depth(device: &wgpu::Device, queue: &wgpu::Queue, depth: &RelightDepth) -> Self {
        let size = depth.size;
        let extent = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
        let texture = |label: &str, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor { label: Some(label), size: extent, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] })
        };
        // r 原样（投影、天空），g 磨过的（见 RelightDepth）
        let depth_tex = texture("relight_depth", wgpu::TextureFormat::Rg16Float, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        queue.write_texture(depth_tex.as_image_copy(), bytemuck::cast_slice(&depth.texels), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size[0] * 4), rows_per_image: Some(size[1]) }, extent);
        let target = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT;
        let vis_tex = texture("relight_vis", HDR, target);
        let shade_tex = texture("relight_shade", HDR, target);

        let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty, count: None };
        let uniform = |bytes: usize| wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(bytes as u64) };
        let tex = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let samp = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let vis_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("relight_vis"), entries: &[entry(0, uniform(size_of::<ShadeUniform>())), entry(1, tex), entry(2, samp)] });
        let shade_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("relight_shade"),
            entries: &[entry(0, uniform(size_of::<ShadeUniform>())), entry(1, tex), entry(2, samp), entry(5, tex)],
        });
        let paint_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("relight_paint"),
            entries: &[
                entry(0, uniform(size_of::<ShadeUniform>())),
                entry(1, tex),
                entry(2, samp),
                entry(3, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(size_of::<PaintUniform>() as u64) }),
                entry(4, tex),
                entry(6, tex),
            ],
        });
        let paint_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("relight_paint"), bind_group_layouts: &[Some(&paint_layout)], immediate_size: 0 });
        let pipes = Hot::new(device, || Pipes::new(device, &vis_layout, &shade_layout));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("relight"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            // 人物覆盖图按模糊的宽度在各级之间取（别的纹理只有一级）
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let align = (size_of::<PaintUniform>() as u64).next_multiple_of(u64::from(device.limits().min_uniform_buffer_offset_alignment));
        let shade_uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("relight_shade"), size: size_of::<ShadeUniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let paint_uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("relight_paint"), size: align * PAINT_SLOTS, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let depth = depth_tex.create_view(&Default::default());
        let vis = vis_tex.create_view(&Default::default());
        let shade = shade_tex.create_view(&Default::default());
        let no_actors = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("relight_no_actors"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let paint_group = paint_group(device, &paint_layout, &shade_uniform, &depth, &sampler, &paint_uniform, &shade, &no_actors);
        Self {
            size,
            vis_layout,
            shade_layout,
            paint_pipeline_layout,
            pipes,
            sampler,
            depth,
            vis,
            shade,
            shade_uniform,
            paint_uniform,
            paint_layout,
            paint_group,
            actors: no_actors.clone(),
            no_actors,
            align,
            drawn: None,
            composite: None,
        }
    }

    /// 这一帧站在图前面的人物的覆盖图（Lamp::shadow_mask）；None 为没有人物
    pub fn set_actors(&mut self, device: &wgpu::Device, mask: Option<&wgpu::TextureView>) {
        let mask = mask.unwrap_or(&self.no_actors);
        if *mask == self.actors {
            return;
        }
        self.actors = mask.clone();
        self.paint_group = paint_group(device, &self.paint_layout, &self.shade_uniform, &self.depth, &self.sampler, &self.paint_uniform, &self.shade, mask);
    }

    /// 深度图的宽、高
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// 灯变了就重画受光图
    pub fn update(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, look: &RelightLook) {
        if self.pipes.refresh(device, || Pipes::new(device, &self.vis_layout, &self.shade_layout)) {
            (self.drawn, self.composite) = (None, None);
        }
        if self.drawn == Some(*look) {
            return;
        }
        self.drawn = Some(*look);
        let l = look.light();
        let (sun, ambient) = look.colors();
        let [w, h] = self.size.map(|v| v as f32);
        let u = ShadeUniform {
            light: [l[0], l[1], l[2], RELIEF],
            sun: [sun[0], sun[1], sun[2], look.strength.clamp(0.0, 1.0)],
            ambient: [ambient[0], ambient[1], ambient[2], look.shadow.clamp(0.0, 2.0)],
            size: [w, h, w / h, AMBIENT],
        };
        queue.write_buffer(&self.shade_uniform, 0, bytemuck::bytes_of(&u));
        let common = |extra: Option<&wgpu::TextureView>, layout: &wgpu::BindGroupLayout| {
            let mut entries = vec![
                wgpu::BindGroupEntry { binding: 0, resource: self.shade_uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.depth) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ];
            if let Some(view) = extra {
                entries.push(wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(view) });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("relight"), layout, entries: &entries })
        };
        let vis_group = common(None, &self.vis_layout);
        let shade_group = common(Some(&self.vis), &self.shade_layout);
        // 先算没被挡住的比例，再磨着它算受光
        for (target, pipeline, group) in [(&self.vis, &self.pipes.vis, &vis_group), (&self.shade, &self.pipes.shade, &shade_group)] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("relight"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// 贴回窗口的那条管线（按目标格式）。不单独包 Hot：relight.wgsl 改了 update 会清掉它，照新模块重建
    fn pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if self.composite.as_ref().is_some_and(|(f, _)| *f == format) {
            return;
        }
        // dst × src + dst × src：输出 0.5 时原样，按受光图的倍数（0..2）变亮变暗。alpha 不动
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Dst, dst_factor: wgpu::BlendFactor::Src, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("relight_paint"),
            layout: Some(&self.paint_pipeline_layout),
            vertex: wgpu::VertexState { module: &self.pipes.module, entry_point: Some("vs_paint"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &self.pipes.module,
                entry_point: Some("fs_paint"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.composite = Some((format, pipeline));
    }

    /// 准备第 slot 次贴图（0..SLOTS）
    pub fn paint(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, slot: u32, paint: &RelightPaint) {
        self.pipeline(device, format);
        let actors = if self.actors == self.no_actors { 0.0 } else { paint.actors.clamp(0.0, 1.0) };
        let u = PaintUniform { rect: paint.rect, uv: paint.uv, viewport: paint.viewport, opacity: paint.opacity.clamp(0.0, 1.0), radius: paint.radius, actors: [actors, 0.0, 0.0, 0.0] };
        queue.write_buffer(&self.paint_uniform, u64::from(slot.min(Self::SLOTS - 1)) * self.align, bytemuck::bytes_of(&u));
    }

    /// 盖到窗口上（在主渲染里，紧接着背景图）
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, slot: u32) {
        let Some((_, pipeline)) = &self.composite else { return };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.paint_group, &[(u64::from(slot.min(Self::SLOTS - 1)) * self.align) as u32]);
        pass.draw(0..4, 0..1);
    }

    /// 同一帧里最多贴几次（同一张图同时出现在几处）
    pub const SLOTS: u32 = PAINT_SLOTS as u32;
}

#[allow(clippy::too_many_arguments)]
fn paint_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    shade_uniform: &wgpu::Buffer,
    depth: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    paint_uniform: &wgpu::Buffer,
    shade: &wgpu::TextureView,
    actors: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("relight_paint"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: shade_uniform.as_entire_binding() },
            texture_entry(1, depth),
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: paint_uniform, offset: 0, size: wgpu::BufferSize::new(size_of::<PaintUniform>() as u64) }),
            },
            texture_entry(4, shade),
            texture_entry(6, actors),
        ],
    })
}

/// 一张 iw×ih 的图按“铺满、多出的居中裁掉”贴进 w×h 时用到的那一块：左上 u、v，右下 u、v
pub fn cover_uv(image: [f32; 2], frame: [f32; 2]) -> [f32; 4] {
    let (ia, fa) = (image[0] / image[1].max(1e-6), frame[0] / frame[1].max(1e-6));
    if ia > fa {
        let k = fa / ia;
        [0.5 - k * 0.5, 0.0, 0.5 + k * 0.5, 1.0]
    } else {
        let k = ia / fa;
        [0.0, 0.5 - k * 0.5, 1.0, 0.5 + k * 0.5]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_keep_luminance() {
        for warmth in [-1.0, -0.3, 0.0, 0.5, 1.0] {
            let look = RelightLook { azimuth: 0.0, elevation: 45.0, warmth, strength: 1.0, shadow: 1.0 };
            let (sun, ambient) = look.colors();
            assert!((luminance(sun) - 1.0).abs() < 1e-4);
            assert!((luminance(ambient) - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn light_points_where_it_comes_from() {
        let up = RelightLook { azimuth: 90.0, elevation: 30.0, warmth: 0.0, strength: 1.0, shadow: 1.0 }.light();
        assert!(up[1] < -0.8 && up[0].abs() < 1e-5 && (up[2] - 0.5).abs() < 1e-5);
        let front = RelightLook { azimuth: 0.0, elevation: 90.0, warmth: 0.0, strength: 1.0, shadow: 1.0 }.light();
        assert!((front[2] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn cover_crops_the_longer_side() {
        assert_eq!(cover_uv([200.0, 100.0], [100.0, 100.0]), [0.25, 0.0, 0.75, 1.0]);
        assert_eq!(cover_uv([100.0, 200.0], [100.0, 100.0]), [0.0, 0.25, 1.0, 0.75]);
        assert_eq!(cover_uv([160.0, 90.0], [16.0, 9.0]), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn blur_keeps_flat_and_spreads_a_spike() {
        let flat = blur(&[0.3; 12], [4, 3], 1.5);
        assert!(flat.iter().all(|v| (v - 0.3).abs() < 1e-5));
        let mut spike = vec![0.0; 25];
        spike[12] = 1.0;
        let b = blur(&spike, [5, 5], 1.0);
        assert!(b[12] < 0.5 && b[11] > 0.0 && b[7] > 0.0);
        assert!((b.iter().sum::<f32>() - 1.0).abs() < 0.05);
    }

    #[test]
    fn half_round_trips_unit_values() {
        assert_eq!(half(0.0), 0);
        assert_eq!(half(1.0), 0x3c00);
        assert_eq!(half(0.5), 0x3800);
    }
}

fn texture_entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) }
}
