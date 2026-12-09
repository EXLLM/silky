//! 云杉林：准备、每帧更新、树的数量。

use crate::forest::{self, Forest};

use super::*;

impl Sky {
    /// 森林：第一次用到时开始准备，后台结果到了再建绑定
    pub(super) fn prepare_forest(&mut self) -> bool {
        if matches!(self.forest, ForestSlot::Idle) {
            let (tx, rx) = std::sync::mpsc::channel();
            let (device, queue) = (self.device.clone(), self.queue.clone());
            let run = move || {
                let cpu = forest::Cpu::build(LIGHT);
                let loaded = if LIGHT { Loaded::Cpu(Box::new(cpu)) } else { Loaded::Forest(Box::new(Forest::new(&device, &queue, cpu, LIGHT))) };
                let _ = tx.send(loaded);
            };
            self.forest = match std::thread::Builder::new().name("silky_forest".into()).spawn(run) {
                Ok(_) => ForestSlot::Loading(rx),
                Err(e) => {
                    eprintln!("无法启动森林的后台线程：{e}");
                    ForestSlot::Failed
                }
            };
        }
        if let ForestSlot::Loading(rx) = &self.forest {
            match rx.try_recv() {
                Ok(loaded) => {
                    let forest = match loaded {
                        Loaded::Forest(f) => f,
                        Loaded::Cpu(cpu) => Box::new(Forest::new(&self.device, &self.queue, *cpu, LIGHT)),
                    };
                    let group = forest.sky_group(&self.shared.uniform, &self.shared.clamped, &self.shared.wrapped, &self.transmittance.view, &self.skyview.view, &self.noise_view, &self.probe.view, &self.volume_view);
                    self.forest = ForestSlot::Ready(forest, group);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.forest = ForestSlot::Failed,
            }
        }
        matches!(self.forest, ForestSlot::Ready(..))
    }

    pub(super) fn update_forest(&mut self, encoder: &mut wgpu::CommandEncoder, input: &SkyInput) {
        let sized = self.sized.as_ref().expect("resize 建好了");
        self.frame.time = input.time;
        let (w, h) = sized.size;
        let k = (FOREST_PIXELS / (w as f32 * h as f32)).sqrt().min(1.0) * input.detail.clamp(0.3, 1.0);
        self.frame.size = if k > 0.98 { (w, h) } else { (((w as f32 * k) as u32).max(16), ((h as f32 * k) as u32).max(16)) };
        let scaled = self.frame.size != (w, h);
        if !scaled {
            self.forest_out = None;
        } else if self.forest_out.as_ref().is_none_or(|(size, ..)| *size != self.frame.size) {
            let (fw, fh) = self.frame.size;
            let out = target(&self.device, "forest_out", fw, fh);
            let group = self.passes.upscale.group(&self.device, &self.shared, &[&out.view]);
            self.forest_out = Some((self.frame.size, out, group));
        }
        let ForestSlot::Ready(forest, group) = &mut self.forest else { unreachable!() };
        let into = match &self.forest_out {
            Some((_, out, _)) if scaled => &out.view,
            _ => &sized.output.view,
        };
        forest.render(encoder, &self.frame, group, into, [&sized.env.levels[0], &sized.env.sun_map.view]);
        if let Some((_, _, up)) = self.forest_out.as_ref().filter(|_| scaled) {
            self.passes.upscale.run(encoder, &sized.output.view, up);
        }
        let sun = forest.sun_view().clone();
        let (env, map) = (sized.env.all.clone(), sized.env.sun_map.view.clone());
        self.env_levels(encoder);
        self.bind_for_actors(&sun, &env, &map);
    }

    /// 森林里有几棵树（还没准备好时为 None）
    pub fn forest_trees(&self) -> Option<u32> {
        match &self.forest {
            ForestSlot::Ready(f, _) => Some(f.tree_count()),
            _ => None,
        }
    }
}
