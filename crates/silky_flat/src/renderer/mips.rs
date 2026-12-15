//! 在显卡上做 mipmap：第 0 级传上去之后，一级级按面积平均缩成一半（mips.wgsl）。
//! 界面里标成 mipmapped 的图（见 Bitmap::mipmapped）与 app 里受光的立绘都用它：大图缩小显示时按缩放挑一级取样，
//! 不必为每种显示尺寸在 CPU 上缩一份。纹理的内容要是预乘 alpha 的

use std::sync::{Arc, Mutex, PoisonError};

use silky_shader::{wgsl, Hot, Wgsl};

static SHADER: Wgsl = wgsl!("src/renderer/mips.wgsl");

/// 一直缩到 1×1 的级数
pub fn mip_levels(w: u32, h: u32) -> u32 {
    32 - w.max(h).max(1).leading_zeros()
}

struct MipGen {
    device: Arc<wgpu::Device>,
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
}

impl MipGen {
    fn new(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mips"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mips_linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let module = SHADER.module(device, "mips");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("mips"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mips"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { device: device.clone(), format, layout, sampler, pipeline }
    }
}

static CACHE: Mutex<Vec<Hot<Arc<MipGen>>>> = Mutex::new(Vec::new());

/// 各设备、各格式各建一份；设备换了（显卡重置）的旧条目随之丢掉
fn mip_gen(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) -> Arc<MipGen> {
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|g| Arc::ptr_eq(&g.device, device));
    if let Some(g) = cache.iter_mut().find(|g| g.format == format) {
        g.refresh(device, || Arc::new(MipGen::new(device, format)));
        return Arc::clone(g);
    }
    let g = Hot::new(device, || Arc::new(MipGen::new(device, format)));
    let shared = Arc::clone(&g);
    cache.push(g);
    shared
}

/// 第 0 级已经写好，在 encoder 里由它算出其余各级。纹理要带 TEXTURE_BINDING | RENDER_ATTACHMENT，格式要能当渲染目标
pub fn generate_mips(device: &Arc<wgpu::Device>, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) {
    if texture.mip_level_count() < 2 {
        return;
    }
    let g = mip_gen(device, texture.format());
    let level = |l: u32| texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: l, mip_level_count: Some(1), ..Default::default() });
    let mut src = level(0);
    for l in 1..texture.mip_level_count() {
        let dst = level(l);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mips"),
            layout: &g.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&g.sampler) },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mips"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &dst, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }), store: wgpu::StoreOp::Store } })],
            ..Default::default()
        });
        pass.set_pipeline(&g.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..4, 0..1);
        drop(pass);
        src = dst;
    }
}

#[cfg(test)]
mod tests {
    use super::mip_levels;

    #[test]
    fn levels_reach_one_texel() {
        assert_eq!(mip_levels(1, 1), 1);
        assert_eq!(mip_levels(2, 1), 2);
        assert_eq!(mip_levels(3, 3), 2);
        assert_eq!(mip_levels(4096, 2304), 13);
        assert_eq!(mip_levels(4097, 10), 13);
        assert_eq!(mip_levels(0, 0), 1);
    }
}
