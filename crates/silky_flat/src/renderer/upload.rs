//! 上传：字形图集、图片的上传与淘汰。

use std::sync::Arc;
use std::time::Instant;

use crate::atlas::{GlyphAtlas, Page};
use crate::image::Bitmap;

use super::*;

impl Renderer {
    /// 把字形贴图集里新增的块传上去；页面加倍时重建贴图、拷贝旧内容
    pub(super) fn upload_atlas(&mut self, atlas: &mut GlyphAtlas) -> bool {
        let device = self.gpu.device.clone();
        let written = !atlas.mono.pending.is_empty() || !atlas.color.pending.is_empty();
        let mut regroup = false;
        for (page, gpu, format, bpp, label) in [
            (&mut atlas.mono, &mut self.mono, wgpu::TextureFormat::R8Unorm, 1u32, "mono_atlas"),
            (&mut atlas.color, &mut self.color, wgpu::TextureFormat::Rgba8Unorm, 4u32, "color_atlas"),
        ] {
            let page: &mut Page = page;
            if page.size != gpu.size {
                let fresh = page_texture(&device, page.size, format, label);
                let old = gpu.size.min(page.size);
                // write_texture 排在下一次提交的最前面：旧内容的拷贝若放在本帧的命令里，
                // 会盖掉本帧刚写进旧区域的字形。拷贝单独先提交
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("atlas_grow") });
                encoder.copy_texture_to_texture(
                    gpu.texture.as_image_copy(),
                    fresh.texture.as_image_copy(),
                    wgpu::Extent3d { width: old, height: old, depth_or_array_layers: 1 },
                );
                self.gpu.queue.submit([encoder.finish()]);
                *gpu = fresh;
                regroup = true;
            }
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
        if regroup {
            self.atlas_group = Self::atlas_group(&device, &self.atlas_layout, &self.mono, &self.color, &self.sampler);
        }
        written || regroup
    }

    pub(super) fn upload_images(&mut self, encoder: &mut wgpu::CommandEncoder, images: &[Arc<Bitmap>], now: Instant) {
        for img in images {
            if let Some(t) = self.images.get_mut(&img.id) {
                t.last_used = now;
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
            self.images.insert(img.id, ImageTex { view, group, last_used: now });
        }
    }

    /// 这一帧用到的图都上传、标过时间之后调用：放掉已释放的图，很久没画到、也没被显式释放的图（比如视图丢了句柄）十秒左右之后放掉。
    /// 已释放、这一帧却还画着的（重放的表还引用它、刚又传上来）先留着，等没人画了按时放掉：不然那一批图这一帧就画不出来
    pub(super) fn evict_images(&mut self, now: Instant) {
        for id in crate::image::take_released() {
            if self.images.get(&id).is_some_and(|t| t.last_used != now) {
                self.images.remove(&id);
            }
        }
        self.images.retain(|_, t| now.saturating_duration_since(t.last_used) < IMAGE_KEEP);
    }
}
