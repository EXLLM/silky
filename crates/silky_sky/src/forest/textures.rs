//! 贴图与缓冲：sRGB 换算、解码、Mipmap，上传到显卡。

use crate::woods::Woods;

use super::*;

pub(super) struct Level {
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) data: Vec<u8>,
}

pub(super) fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub(super) fn linear_to_srgb(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5) as u8
}

/// 解码并做好 mipmap。srgb 时在线性空间里平均；alpha 为真时每一级都保持 0.5 阈值下的覆盖率不变（不然远处的枝条越缩越稀）
pub(super) fn decode(bytes: &[u8], srgb: bool, alpha: bool) -> Vec<Level> {
    mipmaps(
        image::load_from_memory(bytes)
            .expect("森林的贴图是编进程序里的，解不开就是坏了")
            .to_rgba8(),
        srgb,
        alpha,
    )
}

/// 法线贴图，height 有的话放进 alpha（大小要和法线一样）
pub(super) fn decode_normal(bytes: &[u8], height: Option<&[u8]>) -> Vec<Level> {
    let mut img = image::load_from_memory(bytes)
        .expect("森林的贴图是编进程序里的，解不开就是坏了")
        .to_rgba8();
    if let Some(h) = height {
        let h = image::load_from_memory(h)
            .expect("森林的贴图是编进程序里的，解不开就是坏了")
            .to_luma8();
        assert_eq!(h.dimensions(), img.dimensions(), "高度图要和法线贴图一样大");
        for (p, v) in img.pixels_mut().zip(h.pixels()) {
            p[3] = v[0];
        }
    }
    mipmaps(img, false, false)
}

pub(super) fn mipmaps(img: image::RgbaImage, srgb: bool, alpha: bool) -> Vec<Level> {
    let (w, h) = img.dimensions();
    let mut levels = vec![Level {
        w,
        h,
        data: img.into_raw(),
    }];
    let lut: Vec<f32> = (0..=255).map(srgb_to_linear).collect();
    let coverage = |data: &[u8], k: f32| {
        data.as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] as f32 * k >= 127.5)
            .count() as f32
            / (data.len() / 4) as f32
    };
    let target = if alpha {
        coverage(&levels[0].data, 1.0)
    } else {
        0.0
    };
    while levels.last().is_some_and(|l| l.w > 1 || l.h > 1) {
        let prev = levels.last().expect("至少一级");
        let (nw, nh) = ((prev.w / 2).max(1), (prev.h / 2).max(1));
        let mut data = vec![0_u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0.0_f32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (x * 2 + dx).min(prev.w - 1);
                    let sy = (y * 2 + dy).min(prev.h - 1);
                    let p = &prev.data[((sy * prev.w + sx) * 4) as usize..][..4];
                    for c in 0..3 {
                        acc[c] += if srgb {
                            lut[p[c] as usize]
                        } else {
                            p[c] as f32 / 255.0
                        };
                    }
                    acc[3] += p[3] as f32 / 255.0;
                }
                let o = &mut data[((y * nw + x) * 4) as usize..][..4];
                for c in 0..3 {
                    let v = acc[c] * 0.25;
                    o[c] = if srgb {
                        linear_to_srgb(v)
                    } else {
                        (v * 255.0 + 0.5) as u8
                    };
                }
                o[3] = (acc[3] * 0.25 * 255.0 + 0.5) as u8;
            }
        }
        if alpha && target > 0.0 {
            // 二分找一个倍数，让这一级过阈值的比例和第一级一样
            let (mut lo, mut hi) = (0.5_f32, 8.0_f32);
            for _ in 0..14 {
                let mid = (lo + hi) * 0.5;
                if coverage(&data, mid) < target {
                    lo = mid
                } else {
                    hi = mid
                }
            }
            let k = (lo + hi) * 0.5;
            for p in data.as_chunks_mut::<4>().0 {
                p[3] = (p[3] as f32 * k).min(255.0) as u8;
            }
        }
        levels.push(Level { w: nw, h: nh, data });
    }
    levels
}

/// 后台线程里准备好的：解码好的贴图、生成好的几何
pub(crate) struct Cpu {
    pub(super) albedo: Vec<Vec<Level>>,
    pub(super) normal: Vec<Vec<Level>>,
    pub(super) branch: Vec<Level>,
    pub(super) dead: Vec<Level>,
    pub(super) comb: Vec<Level>,
    pub(super) branch_n: Vec<Level>,
    pub(super) comb_n: Vec<Level>,
    pub(super) under: Vec<Level>,
    pub(super) woods: Woods,
}

impl Cpu {
    pub(crate) fn build(light: bool) -> Self {
        Self {
            albedo: ALBEDO.iter().map(|b| decode(b, true, false)).collect(),
            normal: NORMAL
                .iter()
                .enumerate()
                .map(|(i, b)| decode_normal(b, (i == GRAVEL_LAYER).then_some(GRAVEL_HEIGHT)))
                .collect(),
            branch: decode(BRANCH, true, true),
            dead: decode(DEAD, true, true),
            comb: decode(COMB, true, true),
            branch_n: decode(BRANCH_N, false, false),
            comb_n: decode(COMB_N, false, false),
            under: decode(UNDER, true, true),
            woods: Woods::new(light),
        }
    }
}

pub(super) fn texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    format: wgpu::TextureFormat,
    layers: &[&Vec<Level>],
) -> wgpu::TextureView {
    let first = &layers[0][0];
    let mips = layers[0].len() as u32;
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: first.w,
            height: first.h,
            depth_or_array_layers: layers.len() as u32,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (layer, levels) in layers.iter().enumerate() {
        for (mip, l) in levels.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &t,
                    mip_level: mip as u32,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &l.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(l.w * 4),
                    rows_per_image: Some(l.h),
                },
                wgpu::Extent3d {
                    width: l.w,
                    height: l.h,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    let dimension = if layers.len() > 1 {
        wgpu::TextureViewDimension::D2Array
    } else {
        wgpu::TextureViewDimension::D2
    };
    t.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dimension),
        ..Default::default()
    })
}

pub(super) fn buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    usage: wgpu::BufferUsages,
    data: &[u8],
) -> wgpu::Buffer {
    let b = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (data.len() as u64).next_multiple_of(4).max(4),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&b, 0, data);
    b
}

pub(super) fn uniform_buffer(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
