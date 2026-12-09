//! 主渲染的管线：批次的绑定布局与颜色、深度的设置。

use crate::scene::Instance;

use super::*;

/// 主渲染的管线（shaders.wgsl）：绑定组依次是 globals、字形贴图集、辅助贴图
pub(super) fn main_pipeline(device: &wgpu::Device, [globals_layout, atlas_layout, aux_layout]: [&wgpu::BindGroupLayout; 3], render_format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = SHADERS.module(device, "silky_shaders");
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("main_layout"),
        bind_group_layouts: &[Some(globals_layout), Some(atlas_layout), Some(aux_layout)],
        immediate_size: 0,
    });
    let attrs = wgpu::vertex_attr_array![
        0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4,
        4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Uint32
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("main"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Instance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attrs,
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: render_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}
