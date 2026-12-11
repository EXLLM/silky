//! 绑定布局与上传：世界与人物的绑定布局、斜坡与半精度的转换。

use silky_shader::{join, Joined};

use crate::noise;
use crate::preset::Preset;

use super::*;

/// 人物和页面的着色器看到的“世界”（组 0）：参数、采样器、透射率表、噪声、天空层、探针、身后的环境、照得到太阳的比例。
/// 背景图那盏灯底下的人物（lamp.rs）也按这个布局绑一份自己的
pub(crate) fn world_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
    let tex = |binding: u32| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vf,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    };
    let sampler_entry = |binding: u32| wgpu::BindGroupLayoutEntry { binding, visibility: vf, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("sky_for_actors"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: vf,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(size_of::<Uniform>() as u64) },
                count: None,
            },
            sampler_entry(1),
            sampler_entry(2),
            tex(3),
            tex(6),
            tex(9),
            tex(11),
            tex(13),
            tex(14),
        ],
    })
}

/// 人物受光的着色器源码
pub(crate) fn actor_source() -> Joined {
    join(&[&COMMON, &ATMOSPHERE, &PROBE_READ, &TONEMAP, &ACTOR])
}

pub(super) fn slope_ridges(queue: &wgpu::Queue, texture: &wgpu::Texture, preset: &Preset, notch_az: f32) {
    let data = noise::ridges(&preset.ridges, preset.ridge_seed, notch_az, preset.notch);
    let half: Vec<u16> = data.iter().map(|&v| half_float(v)).collect();
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&half),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(noise::RIDGE_SIZE * 8), rows_per_image: Some(1) },
        wgpu::Extent3d { width: noise::RIDGE_SIZE, height: 1, depth_or_array_layers: 1 },
    );
}

/// f32 → 半精度浮点（山脊线的值都在 ±2 以内，不用管无穷和非规格数以外的情况）
pub(super) fn half_float(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let man = bits & 0x7f_ffff;
    if exp <= 0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7c00;
    }
    sign | ((exp as u16) << 10) | ((man >> 13) as u16)
}
