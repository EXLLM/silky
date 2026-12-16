//! 每帧的计划：自定义绘制的信息、这一帧重画的范围、背景贴图。

use crate::geometry::*;
use crate::sway::NodeGpu;
use crate::scene::{Batch, Scene};
use super::damage::{CustomKey, FlatKey, Now, Plan};

use super::*;

impl Renderer {
    /// 自定义绘制这一帧的位置：在动的层里的按层此刻的平移、裁切与不透明度（见 motion.rs）
    pub(super) fn info(&self, item: &crate::scene::CustomItem, nodes: &[NodeGpu]) -> PrimitiveInfo {
        let (mut b, c) = (item.bounds, item.clip);
        let mut clip = [c.x, c.y, c.x + c.width, c.y + c.height];
        let mut opacity = item.opacity;
        let mut shift = [0.0; 2];
        if let Some(n) = nodes.get(item.node as usize).filter(|_| item.node != 0) {
            let [dx, dy] = n.offset();
            shift = [dx, dy];
            b.x += dx;
            b.y += dy;
            clip = n.place(clip, [0.0; 4]).0;
            opacity *= n.opacity();
        }
        let [x0, y0, x1, y1] = clip;
        PrimitiveInfo {
            target_format: self.render_format,
            viewport: [self.config.width, self.config.height],
            bounds: b,
            clip: Rect::new(Point::new(x0, y0), Size::new((x1 - x0).max(0.0), (y1 - y0).max(0.0))),
            opacity,
            shift,
            elapsed: self.now.saturating_duration_since(item.born).as_secs_f64(),
        }
    }

    /// 下一帧整个重画
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) fn forget_painted(&mut self) {
        self.painted.forget();
    }

    /// 这一帧从哪画起、重画哪一块（见 damage.rs）
    pub(super) fn plan(&mut self, scene: &Scene, batches: &[Batch], nodes: &[NodeGpu], clear: crate::Srgba, size: [u32; 2], same: bool) -> Plan {
        let rect = |b: Rect<f32>| [b.x, b.y, b.x + b.width, b.y + b.height];
        let mut customs = std::mem::take(&mut self.painted.scratch_customs);
        customs.clear();
        customs.extend(scene.customs.iter().map(|c| {
            let info = self.info(c, nodes);
            CustomKey { bounds: rect(info.bounds), clip: rect(info.clip), opacity: info.opacity, shift: info.shift, backdrop: c.draw.backdrop() }
        }));
        let mut flats = std::mem::take(&mut self.painted.scratch_keys);
        flats.clear();
        let reuse = self.painted.flats.len() == scene.flats.len();
        #[cfg(test)]
        let reuse = reuse && !self.flats.force_rebuild;
        if reuse
            && self.painted.flats.iter().zip(&scene.flats).all(|(k, f)| k.matches(f))
        {
            flats.extend_from_slice(&self.painted.flats);
            if self.flats.dirty {
                for (key, usage) in flats.iter_mut().zip(&scene.flats) {
                    self.flats.update_bounds(&mut self.painted, key, usage);
                }
            }
        } else {
            self.painted.flat_bounds.clear();
            self.painted.flat_chunks.clear();
            flats.extend(scene.flats.iter().map(|f| FlatKey::of(f, &mut self.painted.flat_bounds, &mut self.painted.flat_chunks)));
            self.painted.build_bounds(&flats);
        }
        let plan = self.painted.plan(&Now { scene, batches, nodes, customs: &customs, flats: &flats, tables: Some(&self.flats), at: self.now, clear: [clear.r, clear.g, clear.b, clear.a], size, same });
        self.painted.scratch_customs = customs;
        self.painted.scratch_keys = flats;
        plan
    }

    pub(super) fn backdrop_texture(&mut self, w: u32, h: u32) -> (wgpu::Texture, wgpu::TextureView) {
        let format = self.render_format;
        let device = self.gpu.device.clone();
        self.backdrop.get(&device, w, h, |size| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("backdrop_copy"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                // 要留到下一次背景拷贝之后的，自己再拷走一份（见 BackdropContext::texture）
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        })
    }
}
