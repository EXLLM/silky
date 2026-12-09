//! 管线：绑定布局、渲染目标、各道管线的创建。

use silky_shader::join;

use crate::sky::{ATMOSPHERE, COMMON, HDR, PROBE_READ, TONEMAP};
use crate::woods::{Ground, Instance, Vertex};

use super::*;

/// 一个原型的一次绘制：影子图画全部实例（不投影子的原型一个都不画），相机只画看得见的那些（排在前面）
pub(super) struct Draw {
    pub(super) indices: std::ops::Range<u32>,
    pub(super) base_vertex: i32,
    pub(super) instances: std::ops::Range<u32>,
    pub(super) camera: std::ops::Range<u32>,
}

#[derive(Clone, Copy)]
pub(super) enum Slot {
    Uniform,
    Texture(wgpu::TextureSampleType, wgpu::TextureViewDimension),
    Sampler(wgpu::SamplerBindingType),
}

pub(super) fn layout(device: &wgpu::Device, label: &str, entries: &[(u32, Slot)]) -> wgpu::BindGroupLayout {
    let entries: Vec<wgpu::BindGroupLayoutEntry> = entries
        .iter()
        .map(|&(binding, slot)| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: match slot {
                Slot::Uniform => wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                Slot::Texture(sample_type, view_dimension) => wgpu::BindingType::Texture {
                    sample_type,
                    view_dimension,
                    multisampled: false,
                },
                Slot::Sampler(t) => wgpu::BindingType::Sampler(t),
            },
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

pub(super) const FLOAT2D: Slot = Slot::Texture(
    wgpu::TextureSampleType::Float { filterable: true },
    wgpu::TextureViewDimension::D2,
);
pub(super) const FLOAT2DA: Slot = Slot::Texture(
    wgpu::TextureSampleType::Float { filterable: true },
    wgpu::TextureViewDimension::D2Array,
);
pub(super) const DEPTH2D: Slot = Slot::Texture(
    wgpu::TextureSampleType::Depth,
    wgpu::TextureViewDimension::D2,
);
pub(super) const DEPTH2DA: Slot = Slot::Texture(
    wgpu::TextureSampleType::Depth,
    wgpu::TextureViewDimension::D2Array,
);
pub(super) const FILTERING: Slot = Slot::Sampler(wgpu::SamplerBindingType::Filtering);

pub(super) const TREE_LAYOUT: [Option<wgpu::VertexBufferLayout<'static>>; 2] = [
    Some(wgpu::VertexBufferLayout {
        array_stride: size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Snorm8x4, 3 => Unorm8x4],
    }),
    Some(wgpu::VertexBufferLayout {
        array_stride: size_of::<Instance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![4 => Float32x4, 5 => Float32x4, 6 => Float32x2],
    }),
];
pub(super) const GROUND_LAYOUT: [Option<wgpu::VertexBufferLayout<'static>>; 1] = [Some(
    wgpu::VertexBufferLayout {
        array_stride: size_of::<Ground>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4, 3 => Float32x2],
    },
)];

pub(super) struct Targets {
    pub(super) size: (u32, u32),
    pub(super) lit: wgpu::TextureView,
    pub(super) depth: wgpu::TextureView,
    pub(super) history: [wgpu::TextureView; 2],
    pub(super) sun_groups: [wgpu::BindGroup; 2],
    pub(super) fog_groups: [wgpu::BindGroup; 2],
    pub(super) fog: [wgpu::TextureView; 2],
    /// 半分辨率的雾每个像素按哪一点的距离算的（最近一次算雾时写的，见 forest_post.wgsl 的 fs_fog）
    pub(super) fog_dist: wgpu::TextureView,
    pub(super) resolve_groups: [wgpu::BindGroup; 2],
    /// 人物用的环境与光斑：读第几份历史
    pub(super) actor_groups: [wgpu::BindGroup; 2],
}

/// 雾的受光体积的格式
pub(super) const VIS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// 各遍的绑定布局（建管线、建绑定组都用）
pub(super) struct Layouts {
    pub(super) sky: wgpu::BindGroupLayout,
    pub(super) shadow: wgpu::BindGroupLayout,
    pub(super) geo: wgpu::BindGroupLayout,
    pub(super) sun: wgpu::BindGroupLayout,
    pub(super) fog: wgpu::BindGroupLayout,
    pub(super) bake: wgpu::BindGroupLayout,
    pub(super) resolve: wgpu::BindGroupLayout,
    pub(super) actor: wgpu::BindGroupLayout,
}

pub(super) struct Pipes {
    pub(super) shadow_tree: wgpu::RenderPipeline,
    pub(super) tree_depth: wgpu::RenderPipeline,
    pub(super) tree: wgpu::RenderPipeline,
    pub(super) ground: wgpu::RenderPipeline,
    pub(super) sun: wgpu::RenderPipeline,
    pub(super) fog: wgpu::RenderPipeline,
    pub(super) resolve: wgpu::RenderPipeline,
    pub(super) actor_light: wgpu::RenderPipeline,
    pub(super) bake: wgpu::RenderPipeline,
}

/// 各遍的管线（forest_geo.wgsl、forest_post.wgsl，前面接着天空的公共部分）
pub(super) fn pipes(device: &wgpu::Device, l: &Layouts) -> Pipes {
    let geo = join(&[
        &COMMON,
        &ATMOSPHERE,
        &PROBE_READ,
        &FOREST_COMMON,
        &FOREST_GEO,
    ])
    .module(device, "forest_geo");
    let post = join(&[
        &COMMON,
        &ATMOSPHERE,
        &PROBE_READ,
        &TONEMAP,
        &FOREST_COMMON,
        &FOREST_POST,
    ])
    .module(device, "forest_post");
    let hdr = |format| {
        Some(wgpu::ColorTargetState {
            format,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })
    };
    let shadow_tree = pipeline(
        device,
        "forest_shadow_tree",
        &[&l.sky, &l.shadow],
        &geo,
        ("vs_tree", "fs_tree_shadow"),
        &TREE_LAYOUT,
        &[],
        Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 1.5,
                clamp: 0.0,
            },
        }),
    );
    let camera_depth = || {
        Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Greater),
            stencil: Default::default(),
            bias: Default::default(),
        })
    };
    // 树：先只画深度（按 alpha 镂空），着色那一遍按深度相等比较、不写深度（见 forest_geo.wgsl 的 fs_tree_depth）
    let tree_depth = pipeline(
        device,
        "forest_tree_depth",
        &[&l.sky, &l.geo],
        &geo,
        ("vs_tree", "fs_tree_depth"),
        &TREE_LAYOUT,
        &[],
        camera_depth(),
    );
    let tree = pipeline(
        device,
        "forest_tree",
        &[&l.sky, &l.geo],
        &geo,
        ("vs_tree", "fs_tree"),
        &TREE_LAYOUT,
        &[hdr(HDR)],
        Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Equal),
            stencil: Default::default(),
            bias: Default::default(),
        }),
    );
    let ground = pipeline(
        device,
        "forest_ground",
        &[&l.sky, &l.geo],
        &geo,
        ("vs_ground", "fs_ground"),
        &GROUND_LAYOUT,
        &[hdr(HDR)],
        camera_depth(),
    );
    let sun = pipeline(
        device,
        "forest_sun",
        &[&l.sky, &l.sun],
        &post,
        ("vs", "fs_sun"),
        &[],
        &[hdr(HDR)],
        None,
    );
    let fog = pipeline(
        device,
        "forest_fog",
        &[&l.sky, &l.fog],
        &post,
        ("vs", "fs_fog"),
        &[],
        &[hdr(HDR), hdr(FOG_DIST)],
        None,
    );
    let resolve = pipeline(
        device,
        "forest_resolve",
        &[&l.sky, &l.resolve],
        &post,
        ("vs", "fs_resolve"),
        &[],
        &[hdr(HDR), hdr(HDR)],
        None,
    );
    let actor_light = pipeline(
        device,
        "forest_actor",
        &[&l.sky, &l.actor],
        &post,
        ("vs", "fs_actor_light"),
        &[],
        &[hdr(HDR), hdr(HDR)],
        None,
    );
    let bake_targets: [Option<wgpu::ColorTargetState>; VIS_PER_PASS as usize] =
        std::array::from_fn(|_| hdr(VIS_FORMAT));
    let bake = pipeline(
        device,
        "forest_bake",
        &[&l.sky, &l.bake],
        &post,
        ("vs_bake", "fs_bake"),
        &[],
        &bake_targets,
        None,
    );
    Pipes {
        shadow_tree,
        tree_depth,
        tree,
        ground,
        sun,
        fog,
        resolve,
        actor_light,
        bake,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pipeline(
    device: &wgpu::Device,
    label: &str,
    layouts: &[&wgpu::BindGroupLayout],
    module: &wgpu::ShaderModule,
    (vs, fs): (&str, &str),
    buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
    targets: &[Option<wgpu::ColorTargetState>],
    depth: Option<wgpu::DepthStencilState>,
) -> wgpu::RenderPipeline {
    let layouts: Vec<Option<&wgpu::BindGroupLayout>> = layouts.iter().map(|l| Some(*l)).collect();
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &layouts,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vs),
            buffers,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            targets,
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: depth,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(super) fn hdr_target(
    device: &wgpu::Device,
    label: &str,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

pub(super) fn entry(binding: u32, resource: wgpu::BindingResource<'_>) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource }
}
