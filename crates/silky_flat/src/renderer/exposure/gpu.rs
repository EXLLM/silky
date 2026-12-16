use super::kernel::Kernel;
use wgpu::{util::DeviceExt, *};

pub(in crate::renderer) struct Gpu {
    pub source: TextureView,
    linear: TextureView,
    decode: RenderPipeline,
    input: BindGroup,
    sampler: Sampler,
    blur: RenderPipeline,
}

impl Gpu {
    pub fn new(device: &Device, format: TextureFormat, size: [u32; 2]) -> Self {
        let target = |format| {
            device
                .create_texture(&TextureDescriptor {
                    label: Some("motion layer"),
                    size: Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let source = target(format);
        let linear = target(TextureFormat::Rgba16Float);
        let module = device.create_shader_module(include_wgsl!("blur.wgsl"));
        let pipeline = |entry, format, blend| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                vertex: VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(ColorTargetState { format, blend, write_mask: ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState { topology: PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let decode = pipeline("decode", TextureFormat::Rgba16Float, None);
        let input = device.create_bind_group(&BindGroupDescriptor {
            label: Some("motion input"),
            layout: &decode.get_bind_group_layout(0),
            entries: &[BindGroupEntry { binding: 0, resource: BindingResource::TextureView(&source) }],
        });
        let sampler =
            device.create_sampler(&SamplerDescriptor { min_filter: FilterMode::Linear, mag_filter: FilterMode::Linear, ..Default::default() });
        let blur = pipeline("blur", format, Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        Self { source, linear, decode, input, sampler, blur }
    }

    pub fn composite(&self, device: &Device, encoder: &mut CommandEncoder, out: &TextureView, k: &Kernel, [x, y, w, h]: [u32; 4]) {
        let mut data = [[0f32; 4]; 129];
        data[0][0] = f32::from_bits(k.taps.len() as u32);
        data[1..=k.taps.len()].copy_from_slice(&k.taps);
        let buf = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("motion kernel"),
            contents: bytemuck::cast_slice(&data),
            usage: BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("motion composite"),
            layout: &self.blur.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry { binding: 0, resource: BindingResource::TextureView(&self.linear) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(&self.sampler) },
                BindGroupEntry { binding: 2, resource: buf.as_entire_binding() },
            ],
        });
        for (view, pipeline, bindings, load) in
            [(&self.linear, &self.decode, &self.input, LoadOp::Clear(Color::TRANSPARENT)), (out, &self.blur, &group, LoadOp::Load)]
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("motion exposure"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations { load, store: StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_scissor_rect(x, y, w, h);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bindings, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}
