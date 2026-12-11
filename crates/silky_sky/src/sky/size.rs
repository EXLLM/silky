//! 尺寸变化：按视口重建离屏纹理与环境图，合成的尺寸。

use super::*;

/// 合成这一帧画多大（见 COMPOSITE_PIXELS）：w×h 为窗口（设备像素），detail 见 SkyInput::detail
pub(super) fn composite_size(w: u32, h: u32, detail: f32) -> (u32, u32) {
    let k = (COMPOSITE_PIXELS / (w as f32 * h as f32)).sqrt().min(1.0) * detail.clamp(0.3, 1.0);
    if k >= UPSCALE_BELOW {
        return (w, h);
    }
    (((w as f32 * k) as u32).clamp(16.min(w), w), ((h as f32 * k) as u32).clamp(16.min(h), h))
}

impl Sky {
    pub(super) fn resize(&mut self, w: u32, h: u32) {
        if self.sized.as_ref().is_some_and(|s| s.size == (w, h)) {
            return;
        }
        let k = (SCENE_PIXELS / (w as f32 * h as f32)).sqrt().min(1.0);
        let (sw, sh) = (((w as f32 * k) as u32).max(16), ((h as f32 * k) as u32).max(16));
        let device = &self.device;
        let scene = [target(device, "sky_scene_a", sw, sh), target(device, "sky_scene_b", sw, sh)];
        let output = target(device, "sky_output", w, h);
        let sg = |history: &Target| self.passes.scene.group(device, &self.shared, &[&self.transmittance.view, &self.skyview.view, &self.noise_view, &self.aurora.view, &history.view, &self.volume_view]);
        let scene_groups = [sg(&scene[1]), sg(&scene[0])];
        let cg = |s: &Target| self.passes.composite.group(device, &self.shared, &[&self.transmittance.view, &self.skyview.view, &self.noise_view, &s.view, &self.ridges_view, &self.probe.view, &self.sun_one.view, &self.drops_view, &self.halo_view]);
        let composite_groups = [cg(&scene[0]), cg(&scene[1])];
        let eg = |s: &Target| self.passes.env.group(device, &self.shared, &[&self.transmittance.view, &self.skyview.view, &self.noise_view, &s.view, &self.ridges_view, &self.probe.view, &self.sun_one.view, &self.drops_view, &self.halo_view]);
        let env_groups = [eg(&scene[0]), eg(&scene[1])];
        let env = self.env(w, h);
        self.sized = Some(Sized { size: (w, h), scene, output, scene_groups, composite_groups, env_groups, env });
        self.frames = 0;
        self.actor_group = None;
    }

    pub(super) fn env(&self, w: u32, h: u32) -> Env {
        let (ew, eh) = (w.div_ceil(ENV_DIV).max(8), h.div_ceil(ENV_DIV).max(8));
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sky_env"),
            size: wgpu::Extent3d { width: ew, height: eh, depth_or_array_layers: 1 },
            mip_level_count: ENV_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let all = texture.create_view(&Default::default());
        let levels: Vec<wgpu::TextureView> =
            (0..ENV_LEVELS).map(|i| texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: i, mip_level_count: Some(1), ..Default::default() })).collect();
        let down_groups = (0..ENV_LEVELS - 1).map(|i| self.passes.env_down.group(&self.device, &self.shared, &[&levels[i as usize]])).collect();
        let sun_map = target(&self.device, "sky_sun_map", ew, eh);
        Env { all, levels, down_groups, sun_map }
    }

    /// 人物用的环境：第 0 级写好之后，往下每级缩小一半
    pub(super) fn env_levels(&self, encoder: &mut wgpu::CommandEncoder) {
        let env = &self.sized.as_ref().expect("resize 建好了").env;
        for (i, group) in env.down_groups.iter().enumerate() {
            self.passes.env_down.run(encoder, &env.levels[i + 1], group);
        }
    }
}
