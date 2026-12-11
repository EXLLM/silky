//! 每帧的步骤：update 依次跑大气、天空、人物与合成，太阳与人物的绑定。

use silky_shader::join;

use crate::light::PagePipelines;
use crate::preset::Scene;

use super::*;

impl Sky {
    /// 这一幕的空气变了（换场景、开关蜃景）就重算大气折射，写进表的最后两行。桌面上几毫秒到十几毫秒
    fn bend(&mut self, p: &crate::preset::Preset, input: &SkyInput) {
        let [warm, layer, _] = p.optics.mirage;
        let mut air = crate::refraction::Air::standard(f64::from(p.camera_km) * 1000.0);
        if input.optics.mirage && warm != 0.0 {
            (air.surface_k, air.surface_m) = (f64::from(warm), f64::from(layer));
        }
        if self.bending.as_ref().is_some_and(|(was, _)| *was == air) {
            return;
        }
        let bending = crate::refraction::Bending::new(&air);
        let rows = 2;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.drops, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: crate::drops::REFRACT_ROW0 as u32, z: 0 }, aspect: wgpu::TextureAspect::All },
            bytemuck::cast_slice(&bending.bits()),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(crate::drops::BOW_ANGLES as u32 * 8), rows_per_image: Some(rows) },
            wgpu::Extent3d { width: crate::drops::BOW_ANGLES as u32, height: rows, depth_or_array_layers: 1 },
        );
        self.bending = Some((air, bending));
    }

    /// 冰晶的晕与弧（ice.rs）：这一幕的冰晶、太阳高度变了就在后台重算，算好了、开关变了就换显卡上的图
    fn halos(&mut self, p: &crate::preset::Preset, input: &SkyInput) {
        let m = input.optics;
        let on = [m.halo22, m.halo46, m.arcs, m.parry, m.sundog, m.sundog_ring, m.zenith_arc, m.horizon_arc, m.pillar, m.sundog120, m.lateral];
        let amount = crate::ice::amounts(p.optics.ice, m.ice.amount);
        let elevation = f64::from(uniform::sun_elevation(p, input.time));
        let (bits, shown) = self.baker.step(amount, m.ice, elevation, on);
        if let Some(bits) = bits {
            let (w, h) = (crate::ice::HALO_AZ as u32, crate::ice::HALO_EL as u32);
            self.queue.write_texture(
                self.halo_map.as_image_copy(),
                bytemuck::cast_slice(&bits),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 8), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        }
        self.halo_shown = shown;
        self.halo_ready = self.baker.ready(amount, m.ice, elevation);
    }

    /// 画一帧天空
    pub fn update(&mut self, encoder: &mut wgpu::CommandEncoder, input: &SkyInput) {
        if input.scene == Scene::Forest {
            // 准备期间沿用上一幕的画面与光照。一起推迟切换，避免人物读到半新半旧的光照数据。
            if !self.prepare_forest() {
                return;
            }
        } else {
            // 离开森林或取消切换：贴图、网格、影子图占着上百 MB 显存
            self.forest = ForestSlot::Idle;
        }
        let device = &self.device;
        if self.passes.refresh(device, || Passes::new(device)) {
            // 当作刚换到这一幕：查找表重算，累积的历史作废
            self.scene_now = None;
            self.forest_out = None;
            self.composite_out = None;
        }
        if self.page_pipelines.refresh(device, || PagePipelines::new(device, &join(&[&COMMON, &ATMOSPHERE, &PROBE_READ, &RAIN, &TONEMAP, &PAGE]), &self.sky_layout)) {
            self.page_version += 1;
        }
        let (w, h) = (input.width.max(1), input.height.max(1));
        self.resize(w, h);
        let slow = input.time - self.last_slow >= PROBE_EVERY || input.time < self.last_slow;
        self.composite_size = composite_size(w, h, input.detail);
        let p = input.scene.preset();
        let fresh = self.scene_now != Some(input.scene);
        // 真实时间过了多久：场景时钟按速度走，除回去。换了场景、时钟往回走、一下跳很远时不平滑
        self.real_dt = match self.clock_was.replace(input.time) {
            Some(was) if !fresh && input.time >= was => Some(if input.speed > 0.0 { ((input.time - was) / input.speed).min(0.5) } else { 0.0 }),
            _ => None,
        };
        self.updates += 1;
        if fresh {
            self.scenes += 1;
        }
        self.probe_age += self.real_dt.unwrap_or(0.0);
        let aspect = w as f32 / h as f32;
        self.bend(&p, input);
        self.halos(&p, input);
        let (uniform, light_az) = self.fill(&p, input, aspect);
        if fresh {
            self.scene_now = Some(input.scene);
            self.frames = 0;
            self.last_slow = f32::NEG_INFINITY;
            slope_ridges(&self.queue, &self.ridges, &p, light_az);
            self.queue.write_buffer(&self.shared.uniform, 0, bytemuck::bytes_of(&uniform));
            self.passes.transmittance.run(encoder, &self.transmittance.view, &self.passes.transmittance.group(&self.device, &self.shared, &[]));
            self.passes.multi.run(encoder, &self.multi.view, &self.multi_group);
        } else {
            self.queue.write_buffer(&self.shared.uniform, 0, bytemuck::bytes_of(&uniform));
        }
        if slow || fresh {
            self.last_slow = input.time;
            self.passes.skyview.run(encoder, &self.skyview.view, &self.skyview_group);
            if p.aurora > 0.0 {
                self.passes.aurora.run(encoder, &self.aurora.view, &self.aurora_group);
            }
            self.passes.capture.run(encoder, &self.capture.view, &self.capture_group);
            self.passes.probe.run(encoder, &self.probe_next.view, &self.probe_group);
            let size = wgpu::Extent3d { width: PROBE_SIZE.0, height: PROBE_SIZE.1, depth_or_array_layers: 1 };
            encoder.copy_texture_to_texture(self.probe_next.texture.as_image_copy(), self.probe.texture.as_image_copy(), size);
            self.probe_age = 0.0;
        }
        if input.scene == Scene::Forest {
            self.update_forest(encoder, input);
            return;
        }
        let scaled = self.composite_size != (w, h);
        if !scaled {
            self.composite_out = None;
        } else if self.composite_out.as_ref().is_none_or(|(size, ..)| *size != self.composite_size) {
            let (cw, ch) = self.composite_size;
            let out = target(&self.device, "sky_composite_out", cw, ch);
            let group = self.passes.upscale.group(&self.device, &self.shared, &[&out.view]);
            self.composite_out = Some((self.composite_size, out, group));
        }
        if self.polar && self.polar_out.as_ref().is_none_or(|(size, _)| *size != self.composite_size) {
            let (cw, ch) = self.composite_size;
            self.polar_out = Some((self.composite_size, target(&self.device, "sky_polar", cw, ch)));
        }
        self.shade_sun(encoder);
        let sized = self.sized.as_ref().expect("resize 建好了");
        let now = self.flip;
        self.flip = 1 - now;
        self.passes.scene.run(encoder, &sized.scene[now].view, &sized.scene_groups[now]);
        let polar = self.polar_out.as_ref().filter(|_| self.polar).map(|(_, t)| &t.view);
        let composite = |encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView| match polar {
            Some(p) => self.passes.composite_polar.run_into(encoder, &[view, p], &sized.composite_groups[now]),
            None => self.passes.composite.run(encoder, view, &sized.composite_groups[now]),
        };
        match self.composite_out.as_ref().filter(|_| scaled) {
            Some((_, out, up)) => {
                composite(encoder, &out.view);
                self.passes.upscale.run(encoder, &sized.output.view, up);
            }
            None => composite(encoder, &sized.output.view),
        }
        self.passes.env.run(encoder, &sized.env.levels[0], &sized.env_groups[now]);
        self.env_levels(encoder);
        self.frames = self.frames.saturating_add(1);
        // 人物读的天空层是这一帧刚写的那张
        let sized = self.sized.as_ref().expect("resize 建好了");
        let (scene, env) = (sized.scene[now].view.clone(), sized.env.all.clone());
        self.bind_for_actors(&scene, &env, &self.sun_one.view.clone());
    }

    /// 照得到太阳的比例：读上一次的 sun_one、写 sun_next，再拷回 sun_one（合成、人物都读 sun_one）
    pub(super) fn shade_sun(&self, encoder: &mut wgpu::CommandEncoder) {
        self.passes.sun_shade.run(encoder, &self.sun_next.view, &self.sun_shade_group);
        encoder.copy_texture_to_texture(self.sun_next.texture.as_image_copy(), self.sun_one.texture.as_image_copy(), wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 });
    }

    /// 人物的光照状态往前平滑一步用：第几次更新、离上一次的真实秒数（None 为不平滑，直接取新值）、换过几次场景
    pub(crate) fn clock(&self) -> (u64, Option<f32>, u64) {
        (self.updates, self.real_dt, self.scenes)
    }

    /// 人物、页面的着色器读的天空。scene 是 9 号位：天空层（a 是云挡住太阳多少），森林里是太阳露出多少；
    /// env 是人物身后的环境，sun 是人物所在的地方照得到太阳的比例（见 actor.wgsl）
    pub(super) fn bind_for_actors(&mut self, scene: &wgpu::TextureView, env: &wgpu::TextureView, sun: &wgpu::TextureView) {
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky_for_actors"),
            layout: &self.sky_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.shared.uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.shared.clamped) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.shared.wrapped) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.transmittance.view) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&self.noise_view) },
                wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(scene) },
                wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&self.probe.view) },
                wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::TextureView(env) },
                wgpu::BindGroupEntry { binding: 14, resource: wgpu::BindingResource::TextureView(sun) },
            ],
        });
        self.actor_group = Some(group.clone());
        self.page_group = Some(group);
    }
}
