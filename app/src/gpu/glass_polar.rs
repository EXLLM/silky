//! 偏振液态（Material::PolarLiquid，液态玻璃开着偏振）：同一个 glass.wgsl 接 glass_polar.wgsl（普通液态接 glass_plain.wgsl），
//! 多绑偏振图（optic.rs 的 liquid_map，按光学玻璃的实体算）与天空的偏振、颜色。方解石的两个像另一条管线（polar_twin.wgsl）

use std::sync::{Mutex, PoisonError};

use silky_flat::renderer::BindCache;
use silky_flat::wgpu;
use silky_shader::{join, wgsl, Wgsl};

use super::optic::{LiquidMap, POLAR_ONE, POLAR_TWIN};
use super::{glass_entries, glass_pipeline, Pipeline, SHADER};

static GLASS_POLAR: Wgsl = wgsl!("src/gpu/glass_polar.wgsl");

pub(super) struct PolarPipes {
    layout: wgpu::BindGroupLayout,
    /// [一个像 / 两个像（方解石）][硬件混合 / 自己盖到拷贝上（天空算着偏振，见 glass.wgsl 的 over_backdrop）]
    pipelines: [[wgpu::RenderPipeline; 2]; 2],
    groups: Mutex<BindCache>,
}

impl PolarPipes {
    pub(super) fn new(device: &wgpu::Device, format: wgpu::TextureFormat, mode: super::FieldMode) -> Self {
        let texture = |binding, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension, multisampled: false },
            count: None,
        };
        let mut entries = glass_entries().to_vec();
        entries.extend([texture(6, wgpu::TextureViewDimension::D2Array), texture(7, wgpu::TextureViewDimension::D2), texture(8, wgpu::TextureViewDimension::D2)]);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("glass_polar_layout"), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("glass_polar_pipeline_layout"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let pipelines = [&POLAR_ONE, &POLAR_TWIN].map(|images| {
            let module = join(&[&SHADER, &super::GLASS_FIELD, &GLASS_POLAR, images]).module(device, "glass_polar_shader");
            [Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), None].map(|blend| glass_pipeline(device, "glass_polar", &pipeline_layout, &module, format, blend, mode))
        });
        Self { layout, pipelines, groups: Mutex::default() }
    }

    /// 这一帧的绑定与管线：views 为普通液态的那三张（画面、水面、光照图），sky 为天空的偏振与颜色（没算偏振时绑 flat）
    #[allow(clippy::too_many_arguments)]
    pub(super) fn bind(
        &self,
        device: &wgpu::Device,
        p: &Pipeline,
        buffer: &wgpu::Buffer,
        views: [&wgpu::TextureView; 3],
        map: &LiquidMap,
        sky: Option<[&wgpu::TextureView; 2]>,
        sky_polar: bool,
    ) -> (wgpu::BindGroup, wgpu::RenderPipeline) {
        let [view, field, lit] = views;
        let [sky_pol, sky_color] = sky.unwrap_or([&p.flat, &p.flat]);
        let group = self.groups.lock().unwrap_or_else(PoisonError::into_inner).get_views(buffer, &[view, field, lit, &map.map, sky_pol, sky_color], || {
            let mut entries = p.entries(buffer, [view, field, lit]).to_vec();
            entries.extend([
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&map.map) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(sky_pol) },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(sky_color) },
            ]);
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("glass_polar_group"), layout: &self.layout, entries: &entries })
        });
        (group, self.pipelines[usize::from(map.twin)][usize::from(sky_polar)].clone())
    }

    pub(super) fn trim(&self) {
        *self.groups.lock().unwrap_or_else(PoisonError::into_inner) = BindCache::default();
    }
}
