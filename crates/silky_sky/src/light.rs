//! 页面上的光影（着色器见 page.wgsl）：拿窗口此刻的画面（背景拷贝）和天空比，得到遮挡图，做光束、投影和表面的受光，再盖回窗口

use bytemuck::{Pod, Zeroable};

use crate::sky::{Sky, HDR};

/// 低分辨率图的长边
const LOW_SIZE: f32 = 560.0;
/// 走几遍沿光线的模糊，每遍的步长（屏幕的比例）：光束、投影
const RAY_REACH: [f32; 3] = [0.95, 0.12, 0.016];
const SHADOW_REACH: [f32; 3] = [0.16, 0.03, 0.006];

/// 与 page.wgsl 的 Page 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    light: [f32; 2],
    radial: f32,
    rays: f32,
    copy_uv: [f32; 2],
    reach: f32,
    shadow: f32,
    rect: [f32; 4],
    viewport: [f32; 2],
    surface: f32,
    shadow_reach: f32,
    color: [f32; 4],
    tint: [f32; 4],
    light_cam: [f32; 4],
}

/// 这一帧的页面光影
#[derive(Clone, Copy, Debug)]
pub struct PageInput {
    /// 拷贝的画面里用到的部分（归一化）
    pub copy_uv: [f32; 2],
    /// 拷贝的区域（窗口的设备像素）：x、y、宽、高
    pub rect: [f32; 4],
    pub viewport: [f32; 2],
    /// 光束、投影、表面受光的强度（0..1）
    pub rays: f32,
    pub shadow: f32,
    pub surface: f32,
    /// 这一层的不透明度：淡入时用
    pub alpha: f32,
    /// 渲染器的帧号：这一帧画过的人物（ActorLight::paint 用的同一个帧号）一定算“盖着东西”
    pub frame: u64,
}

pub(crate) struct PagePipelines {
    pub(crate) layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    occlusion: wgpu::RenderPipeline,
    rays: wgpu::RenderPipeline,
    align: u64,
}

fn low_pipeline(device: &wgpu::Device, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, entry: &str) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module,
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
}

impl PagePipelines {
    pub(crate) fn new(device: &wgpu::Device, source: &silky_shader::Joined, sky_layout: &wgpu::BindGroupLayout) -> Self {
        let tex = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("page_light"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(size_of::<Uniform>() as u64) },
                    count: None,
                },
                tex(1),
                tex(2),
                tex(3),
                tex(4),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("page_light"), bind_group_layouts: &[Some(sky_layout), Some(&layout)], immediate_size: 0 });
        let module = source.module(device, "page_light");
        let occlusion = low_pipeline(device, &pipeline_layout, &module, "fs_occlusion");
        let rays = low_pipeline(device, &pipeline_layout, &module, "fs_rays");
        let align = (size_of::<Uniform>() as u64).next_multiple_of(u64::from(device.limits().min_uniform_buffer_offset_alignment));
        Self { layout, pipeline_layout, module, occlusion, rays, align }
    }
}

/// 窗口画面上的这一层。一个窗口一份
pub struct PageLight {
    uniform: wgpu::Buffer,
    low: Option<([u32; 2], [wgpu::TextureView; 2])>,
    /// 目标格式、按天空的第几份页面管线建的（见 Sky::page_version）
    /// 贴回窗口的管线：目标格式、天空页面管线的版本、偏振开着没有（开着时不写 alpha，见 pipeline）
    composite: Option<(wgpu::TextureFormat, u64, bool, wgpu::RenderPipeline)>,
    group: Option<wgpu::BindGroup>,
    /// 低分辨率那几遍读的绑定（读 low 的哪一张各一份），按读的画面、天空、人物的覆盖图认：这几样一般好几帧都不换，不必每帧重建
    reads: Option<([wgpu::TextureView; 3], [wgpu::BindGroup; 2])>,
    /// 这一帧没有人物时绑的空覆盖图（1×1，全 0）
    empty: Option<wgpu::TextureView>,
}

const PASSES: u64 = 4;

impl PageLight {
    pub fn new(device: &wgpu::Device) -> Self {
        let align = (size_of::<Uniform>() as u64).next_multiple_of(u64::from(device.limits().min_uniform_buffer_offset_alignment));
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("page_light"), size: align * PASSES, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Self { uniform, low: None, composite: None, group: None, reads: None, empty: None }
    }

    /// 贴回窗口的那条管线（按目标格式）。不单独包 Hot：天空的页面管线换了（page_version 变了）就照新模块重建
    /// 天空算着偏振时（Sky::polar_view），窗口的 alpha 记着每处还透出几成天空（偏振玻璃读它），这一层只写颜色、不动 alpha；
    /// 关着时与原来一样
    fn pipeline(&mut self, device: &wgpu::Device, sky: &Sky, format: wgpu::TextureFormat) {
        let polar = sky.polar_view().is_some();
        if self.composite.as_ref().is_some_and(|(f, v, p, _)| *f == format && *v == sky.page_version() && *p == polar) {
            return;
        }
        let p = sky.page_pipelines();
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("page_light_composite"),
            layout: Some(&p.pipeline_layout),
            vertex: wgpu::VertexState { module: &p.module, entry_point: Some("vs_page"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &p.module,
                entry_point: Some("fs_page"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    // 不透明度只用来淡入：盖回去的是完整的一层画面
                    blend: Some(wgpu::BlendState { color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Constant, dst_factor: wgpu::BlendFactor::OneMinusConstant, operation: wgpu::BlendOperation::Add }, alpha: wgpu::BlendComponent::REPLACE }),
                    write_mask: if polar { wgpu::ColorWrites::COLOR } else { wgpu::ColorWrites::ALL },
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.composite = Some((format, sky.page_version(), polar, pipeline));
    }

    /// 从拷贝出来的画面算出这一帧的光影。page 只在这次调用和紧接着的 draw 里用
    #[allow(clippy::too_many_arguments)]
    pub fn filter(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, sky: &Sky, page: &wgpu::TextureView, format: wgpu::TextureFormat, input: &PageInput) {
        self.pipeline(device, sky, format);
        let [_, _, w, h] = input.rect;
        let k = (LOW_SIZE / w.max(h)).min(1.0);
        let size = [((w * k) as u32).max(8), ((h * k) as u32).max(8)];
        if self.low.as_ref().is_none_or(|(s, _)| *s != size) {
            let make = || {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("page_light_low"),
                        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: HDR,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            self.low = Some((size, [make(), make()]));
            self.reads = None;
        }
        let Some(sky_view) = sky.view() else { return };
        let Some(sky_group) = sky.page_group() else { return };
        let p = sky.page_pipelines();
        let light = sky.light();
        let (screen, radial) = match light.screen {
            Some(s) => (s, 1.0),
            None => ([0.5, 0.5], 0.0),
        };
        let cam = light.camera;
        let tint = light.tint;
        let base = Uniform {
            light: screen,
            radial,
            rays: input.rays * light.rays,
            copy_uv: input.copy_uv,
            reach: 1.0,
            shadow: input.shadow * light.shadow,
            rect: input.rect,
            viewport: input.viewport,
            surface: input.surface,
            shadow_reach: 0.0,
            color: [light.color[0], light.color[1], light.color[2], 1.0],
            tint: [tint[0], tint[1], tint[2], tint[3] * input.surface],
            light_cam: [cam[0], cam[1], cam[2], light.rain],
        };
        let align = p.align as usize;
        let mut bytes = vec![0_u8; align * PASSES as usize];
        let mut put = |i: usize, reach: f32, shadow_reach: f32| {
            let u = Uniform { reach, shadow_reach, ..base };
            bytes[i * align..i * align + size_of::<Uniform>()].copy_from_slice(bytemuck::bytes_of(&u));
        };
        put(0, 1.0, 0.0);
        for i in 0..RAY_REACH.len() {
            put(1 + i, RAY_REACH[i], SHADOW_REACH[i]);
        }
        queue.write_buffer(&self.uniform, 0, &bytes);

        let (_, low) = self.low.as_ref().expect("刚建好");
        let viewport = input.viewport.map(|v| v as u32);
        let actors = sky.actor_mask(input.frame, viewport);
        let none = self.empty.get_or_insert_with(|| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("page_light_no_actor"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: crate::sky::MASK,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
        let actors = actors.as_ref().unwrap_or(none);
        let group = |low_view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("page_light"),
                layout: &p.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.uniform, offset: 0, size: wgpu::BufferSize::new(size_of::<Uniform>() as u64) }),
                    },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(page) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(sky_view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(low_view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(actors) },
                ],
            })
        };
        let run = |encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::RenderPipeline, target: &wgpu::TextureView, read: &wgpu::BindGroup, slot: u64| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, sky_group, &[]);
            pass.set_bind_group(1, read, &[(slot * p.align) as u32]);
            pass.draw(0..3, 0..1);
        };
        // 第一步写 0，之后三遍在两张低分辨率图之间来回倒，最后留在 1 里
        let key = [page.clone(), sky_view.clone(), actors.clone()];
        let read = match &self.reads {
            Some((k, groups)) if *k == key => groups.clone(),
            _ => {
                let groups = [group(&low[0]), group(&low[1])];
                self.reads = Some((key, groups.clone()));
                groups
            }
        };
        run(encoder, &p.occlusion, &low[0], &read[1], 0);
        run(encoder, &p.rays, &low[1], &read[0], 1);
        run(encoder, &p.rays, &low[0], &read[1], 2);
        run(encoder, &p.rays, &low[1], &read[0], 3);
        let [_, last] = read;
        self.group = Some(last);
    }

    /// 盖回窗口（在主渲染里）
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, sky: &Sky, alpha: f32) {
        let (Some((_, _, _, pipeline)), Some(group), Some(sky_group)) = (&self.composite, &self.group, sky.page_group()) else { return };
        pass.set_pipeline(pipeline);
        pass.set_blend_constant(wgpu::Color { r: f64::from(alpha), g: f64::from(alpha), b: f64::from(alpha), a: f64::from(alpha) });
        pass.set_bind_group(0, sky_group, &[]);
        pass.set_bind_group(1, group, &[0]);
        pass.draw(0..4, 0..1);
    }
}
