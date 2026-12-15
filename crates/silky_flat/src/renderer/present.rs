//! 呈现器：把主渲染的结果抖动量化后画到窗口，取平面与模式的选择。

use super::*;

/// 浮点目标与把它贴进交换链的管线
pub(super) struct Present {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) layout: wgpu::BindGroupLayout,
    /// 只重画一块时，先把那一块刷成底色（清屏没法只清一块）
    pub(super) wipe: wgpu::RenderPipeline,
    pub(super) wipe_color: wgpu::Buffer,
    pub(super) wipe_group: wgpu::BindGroup,
    /// 目标贴图与读它的绑定，尺寸跟着窗口变
    pub(super) target: Option<(wgpu::Texture, wgpu::TextureView, wgpu::BindGroup)>,
    /// 存档：画到一半的目标（见 damage.rs）
    pub(super) saved: Option<wgpu::Texture>,
}

impl Present {
    pub(super) fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present_layout"),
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
        let module = PRESENT.module(device, "present_shader");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format: surface_format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let wipe_color = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wipe_color"),
            size: (super::damage::LIMIT * 16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let wipe_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("wipe_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new((super::damage::LIMIT * 16) as u64) },
                count: None,
            }],
        });
        let wipe_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("wipe_group"),
            layout: &wipe_layout,
            entries: &[wgpu::BindGroupEntry { binding: 1, resource: wipe_color.as_entire_binding() }],
        });
        let wipe_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("wipe_pipeline_layout"),
            bind_group_layouts: &[Some(&wipe_layout)],
            immediate_size: 0,
        });
        let wipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("wipe"),
            layout: Some(&wipe_pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_wipe"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_wipe"),
                targets: &[Some(wgpu::ColorTargetState { format: FLOAT_TARGET, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, layout, wipe, wipe_color, wipe_group, target: None, saved: None }
    }

    /// 把绑着的裁切矩形里刷成底色
    pub(super) fn prepare_wipe(&self, queue: &wgpu::Queue, regions: &[super::damage::Region], clear: crate::Srgba) {
        // 同一趟的所有颜色一次上传，避免后一次 write_buffer 覆盖前一次。
        let mut colors = [[clear.r, clear.g, clear.b, clear.a]; super::damage::LIMIT];
        for (color, region) in colors.iter_mut().zip(regions) {
            if let Some(solid) = region.solid {
                *color = solid;
            }
        }
        queue.write_buffer(&self.wipe_color, 0, bytemuck::cast_slice(&colors[..regions.len()]));
    }

    pub(super) fn wipe(&self, pass: &mut wgpu::RenderPass<'_>, slot: u32) {
        pass.set_pipeline(&self.wipe);
        pass.set_bind_group(0, &self.wipe_group, &[]);
        pass.draw(0..4, slot..slot + 1);
    }

    /// 把目标此刻的样子存进存档
    pub(super) fn save(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, damage: Option<[u32; 4]>) {
        let Some((target, ..)) = &self.target else { return };
        let first = self.saved.is_none();
        let saved = self.saved.get_or_insert_with(|| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("float_saved"),
                size: target.size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FLOAT_TARGET,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        });
        match damage.filter(|_| !first) {
            Some([x, y, w, h]) if w > 0 && h > 0 => {
                let origin = wgpu::Origin3d { x, y, z: 0 };
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo { texture: target, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
                    wgpu::TexelCopyTextureInfo { texture: saved, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
                    wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                );
            }
            Some(_) => {}
            None => {
                encoder.copy_texture_to_texture(target.as_image_copy(), saved.as_image_copy(), target.size());
            }
        }
    }

    /// 目标的这一块换回存档里的样子
    pub(super) fn restore(&self, encoder: &mut wgpu::CommandEncoder, [x, y, w, h]: [u32; 4]) {
        let (Some((target, ..)), Some(saved)) = (&self.target, &self.saved) else { return };
        let origin = wgpu::Origin3d { x, y, z: 0 };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo { texture: saved, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyTextureInfo { texture: target, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }

    /// 窗口尺寸的浮点目标（尺寸变了才重建）
    pub(super) fn target(&mut self, device: &wgpu::Device, [w, h]: [u32; 2]) -> (wgpu::Texture, wgpu::TextureView) {
        if !self.target.as_ref().is_some_and(|(t, _, _)| t.width() == w && t.height() == h) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("float_target"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FLOAT_TARGET,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.saved = None;
            let view = texture.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("present_group"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
            });
            self.target = Some((texture, view, group));
        }
        let (texture, view, _) = self.target.as_ref().expect("建好了");
        (texture.clone(), view.clone())
    }

    pub(super) fn draw(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let Some((_, _, group)) = &self.target else { return };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..4, 0..1);
    }
}

/// 交换链的呈现方式：跟垂直同步时是 FIFO（帧由垂直同步回调驱动的平台优先 Mailbox）；
/// 不跟（帧率上限、解锁，见 frame_limit.rs）时优先 Mailbox（不撕裂），没有就 Immediate，都没有只好 FIFO
pub(super) fn present_mode(modes: &[wgpu::PresentMode], mailbox: bool, free: bool) -> wgpu::PresentMode {
    let has = |m: wgpu::PresentMode| modes.contains(&m);
    if free {
        [wgpu::PresentMode::Mailbox, wgpu::PresentMode::Immediate].into_iter().find(|m| has(*m)).unwrap_or(wgpu::PresentMode::Fifo)
    } else if mailbox && has(wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
    } else {
        wgpu::PresentMode::Fifo
    }
}
