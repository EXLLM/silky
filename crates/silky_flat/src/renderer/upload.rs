//! 上传：字形图集、图片的上传与淘汰。

use std::sync::Arc;
use std::time::Instant;

use crate::atlas::GlyphAtlas;
use crate::image::Bitmap;

use super::*;

impl Renderer {
    /// 把字形贴图集里新增的块传上去；页面加倍时重建贴图、在同一个 encoder 里拷贝旧内容并用暂存缓冲传新字形
    pub(super) fn upload_atlas(&mut self, encoder: &mut wgpu::CommandEncoder, atlas: &mut GlyphAtlas) -> bool {
        let device = self.gpu.device.clone();
        let written = !atlas.mono.pending.is_empty() || !atlas.color.pending.is_empty();
        let mut regroup = false;
        let mut mono_grew = false;
        let mut color_grew = false;

        for (page, gpu, format, label, grew_flag) in [
            (&mut atlas.mono, &mut self.mono, wgpu::TextureFormat::R8Unorm, "mono_atlas", &mut mono_grew),
            (&mut atlas.color, &mut self.color, wgpu::TextureFormat::Rgba8Unorm, "color_atlas", &mut color_grew),
        ] {
            if page.size != gpu.size {
                let fresh = page_texture(&device, page.size, format, label);
                let old = gpu.size.min(page.size);
                encoder.copy_texture_to_texture(
                    gpu.texture.as_image_copy(),
                    fresh.texture.as_image_copy(),
                    wgpu::Extent3d { width: old, height: old, depth_or_array_layers: 1 },
                );
                *gpu = fresh;
                regroup = true;
                *grew_flag = true;
            }
        }

        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let mono_batch = (mono_grew || atlas.mono.pending.len() > 1) && !atlas.mono.pending.is_empty();
        let color_batch = (color_grew || atlas.color.pending.len() > 1) && !atlas.color.pending.is_empty();

        if mono_batch || color_batch {
            self.atlas_staging_bytes.clear();
            let mut mono_end = 0usize;
            for (batch, page, bpp, is_mono) in [
                (mono_batch, &atlas.mono, 1usize, true),
                (color_batch, &atlas.color, 4usize, false),
            ] {
                if !batch {
                    continue;
                }
                for up in &page.pending {
                    let unpadded = up.w as usize * bpp;
                    let padded = unpadded.next_multiple_of(align);
                    let start = self.atlas_staging_bytes.len();
                    self.atlas_staging_bytes.resize(start + padded * up.h as usize, 0);
                    for y in 0..up.h as usize {
                        let src = &up.data[y * unpadded..(y + 1) * unpadded];
                        let dst_start = start + y * padded;
                        self.atlas_staging_bytes[dst_start..dst_start + unpadded].copy_from_slice(src);
                    }
                }
                if is_mono {
                    mono_end = self.atlas_staging_bytes.len();
                }
            }
            let total_bytes = self.atlas_staging_bytes.len().max(align) as u64;
            let need_new = self.atlas_staging.as_ref().is_none_or(|b| b.size() < total_bytes);
            if need_new {
                self.atlas_staging = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("atlas_grow_staging"),
                    size: total_bytes.next_power_of_two(),
                    usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let staging = self.atlas_staging.as_ref().unwrap();
            self.gpu.queue.write_buffer(staging, 0, &self.atlas_staging_bytes);

            let mut offset = 0u64;
            for (batch, page, gpu, bpp, end_offset) in [
                (mono_batch, &mut atlas.mono, &self.mono, 1usize, mono_end as u64),
                (color_batch, &mut atlas.color, &self.color, 4usize, self.atlas_staging_bytes.len() as u64),
            ] {
                if !batch {
                    continue;
                }
                for up in page.pending.drain(..) {
                    let unpadded = up.w as usize * bpp;
                    let padded = unpadded.next_multiple_of(align);
                    encoder.copy_buffer_to_texture(
                        wgpu::TexelCopyBufferInfo {
                            buffer: staging,
                            layout: wgpu::TexelCopyBufferLayout {
                                offset,
                                bytes_per_row: Some(padded as u32),
                                rows_per_image: None,
                            },
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &gpu.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: up.x, y: up.y, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d { width: up.w, height: up.h, depth_or_array_layers: 1 },
                    );
                    offset += (padded * up.h as usize) as u64;
                }
                debug_assert_eq!(offset, end_offset);
            }
        }

        for (batch, page, gpu, bpp) in [
            (mono_batch, &mut atlas.mono, &self.mono, 1u32),
            (color_batch, &mut atlas.color, &self.color, 4u32),
        ] {
            if !batch {
                for up in page.pending.drain(..) {
                    self.gpu.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &gpu.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: up.x, y: up.y, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &up.data,
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(up.w * bpp), rows_per_image: None },
                        wgpu::Extent3d { width: up.w, height: up.h, depth_or_array_layers: 1 },
                    );
                }
            }
        }
        if regroup {
            self.atlas_group = Self::atlas_group(&device, &self.atlas_layout, &self.mono, &self.color, &self.sampler);
        }
        written || regroup
    }

    pub(super) fn upload_images(&mut self, encoder: &mut wgpu::CommandEncoder, images: &[Arc<Bitmap>], now: Instant) {
        for img in images {
            if let Some(t) = self.images.get_mut(&img.id) {
                t.last_used = now;
                t.frame = self.frame;
                continue;
            }
            let sz = img.size();
            let (w, h) = (sz.width.max(0) as u32, sz.height.max(0) as u32);
            let Some(bytes) = Some(img.pixels()).filter(|b| w > 0 && h > 0 && b.len() as u64 >= u64::from(w) * u64::from(h) * 4) else { continue };
            let max = self.gpu.device.limits().max_texture_dimension_2d;
            if w > max || h > max {
                log::warn!("图片 {w}×{h} 超出贴图尺寸上限 {max}，不画");
                continue;
            }
            // 标成 mipmapped 的大图（见 Bitmap::mipmapped）带一整串 mipmap，第 0 级传上去之后在显卡上一级级缩出来
            let mipmapped = img.is_mipmapped();
            let texture = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("image"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: if mipmapped { mip_levels(w, h) } else { 1 },
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | if mipmapped { wgpu::TextureUsages::RENDER_ATTACHMENT } else { wgpu::TextureUsages::empty() },
                view_formats: &[],
            });
            self.gpu.queue.write_texture(
                texture.as_image_copy(),
                bytes,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: None },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            if mipmapped {
                generate_mips(&self.gpu.device, encoder, &texture);
            }
            let view = texture.create_view(&Default::default());
            let group = self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("image_group"),
                layout: &self.aux_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
            });
            self.images.insert(img.id, ImageTex { view, group, last_used: now, frame: self.frame, released: img.released.clone() });
        }
    }

    /// 重放只保存图片编号，空闲回收也必须保留最近一帧正在用的贴图。
    pub(super) fn evict_images(&mut self, now: Instant) {
        self.images.retain(|_, t| {
            t.frame == self.frame || (!t.released.load(std::sync::atomic::Ordering::Relaxed)
                && now.saturating_duration_since(t.last_used) < IMAGE_KEEP)
        });
    }
}
