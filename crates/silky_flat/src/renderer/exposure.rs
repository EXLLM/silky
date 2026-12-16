//! 把绘制顺序上连续、同轨迹的图元先画在透明层里。只在合成时曝光，不蓄积上一帧的颜色。
pub(super) mod gpu;
mod kernel;
use super::{Renderer, damage, flat};
use crate::{
    scene::{Batch, FlatUse, Scene},
    sway::NodeGpu,
};
use kernel::{History, Kernel};
use std::{collections::HashMap, time::Instant};

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum Track {
    Outer(u32),
    Flat { layer: u64, outer: u32, group: u32, node: u32 },
}

#[derive(Default)]
pub(super) struct Exposure {
    histories: HashMap<Track, History>,
    pub gpu: Option<gpu::Gpu>,
    pub active: bool,
    settings: crate::MotionBlur,
    size: [u32; 2],
}

impl Renderer {
    pub(crate) fn set_motion_blur(&mut self, settings: Option<crate::MotionBlur>) {
        if let Some(settings) = settings {
            self.exposure.get_or_insert_with(Default::default).settings = settings;
        } else if self.exposure.take().is_some() {
            self.painted.forget();
        }
    }
    pub(crate) fn has_trails(&self) -> bool {
        self.exposure.as_ref().is_some_and(|e| e.active)
    }
}

pub(super) struct Run {
    pub start: usize,
    pub end: usize,
    pub kernel: Kernel,
    pub clip: [f32; 4],
}
#[derive(Default)]
pub(super) struct Frame {
    pub batches: Vec<Batch>,
    pub flats: Vec<FlatUse>,
    pub runs: Vec<Run>,
}

impl Exposure {
    pub fn prepare(&mut self, scene: &Scene, batches: &[Batch], nodes: &[NodeGpu], now: Instant, size: [u32; 2]) -> Option<Frame> {
        if self.size != size {
            *self = Self { size, settings: self.settings, ..Default::default() };
        }
        let mut prior = std::mem::take(&mut self.histories);
        let mut kernels = HashMap::new();
        let mut result = Frame::default();
        for batch in batches {
            let backdrop = matches!(batch, Batch::Custom { index } if scene.customs[*index].draw.backdrop());
            let mut emit = |mut batch: Batch, flat_range: Option<std::ops::Range<u32>>, key: Track, p: [f32; 2], clip: [f32; 4]| {
                let i = result.batches.len();
                if key == Track::Outer(0) {
                    result.batches.push(batch);
                    return;
                }
                let k = kernels.entry(key).or_insert_with(|| {
                    let mut h = prior.remove(&key).unwrap_or_default();
                    let k = h.push(now, p, self.settings);
                    self.histories.insert(key, h);
                    k
                });
                let last = result.runs.last_mut().filter(|r| r.end == i);
                let same = match (&last, k.as_ref()) {
                    (None, None) => true,
                    (Some(r), Some(k)) => !backdrop && r.clip == clip && r.kernel == *k,
                    _ => false,
                };
                if let (Batch::Flat { index }, Some(range)) = (&mut batch, flat_range) {
                    let f = &scene.flats[*index];
                    // 只拆开原批次内真正需要不同曝光的节点。
                    if same && range.start != f.range.start {
                        result.flats.last_mut().unwrap().range.end = range.end;
                        return;
                    }
                    *index = result.flats.len();
                    result.flats.push(FlatUse { range, ..f.clone() });
                }
                result.batches.push(batch);
                if let Some(k) = k {
                    if let Some(last) = last.filter(|_| same) {
                        last.end += 1;
                    } else {
                        result.runs.push(Run { start: i, end: i + 1, kernel: k.clone(), clip });
                    }
                }
            };
            match batch {
                Batch::Flat { index } => {
                    let f = &scene.flats[*index];
                    let l = f.layer.borrow();
                    let outer = l.outer();
                    let node = nodes.get(outer as usize).copied().unwrap_or(NodeGpu::ROOT);
                    let [x, y] = node.offset();
                    // 每个节点的局部平移也会变化（滑块、入场文字等）。同轨迹仍合成一层。
                    let mut start = f.range.start;
                    while start < f.range.end {
                        let id = l.insts[start as usize].node;
                        let n = &l.nodes[id as usize];
                        let mut end = start + 1;
                        while end < f.range.end && l.insts[end as usize].node == id {
                            end += 1;
                        }
                        let mut clip = node.clip;
                        if n.clip != 0. {
                            let cut = l.clips[n.clip as usize];
                            if cut.edge[0] != -1e30 {
                                let [a, b, r, s] = cut.rect;
                                clip = damage::intersect(clip, [a + x, b + y, r + x, s + y]);
                            }
                        }
                        let shift = l.shift(n);
                        let key = Track::Flat { layer: l.id, outer, group: n.group as u32, node: id };
                        emit(batch.clone(), Some(start..end), key, [x + shift[0], y + shift[1]], clip);
                        start = end;
                    }
                }
                Batch::Instances { range, .. } | Batch::Blurred { range } => {
                    let id_at = |i: u32| match batch {
                        Batch::Instances { .. } => scene.instances[i as usize].node,
                        _ => scene.blurred[i as usize].node,
                    };
                    let mut start = range.start;
                    while start < range.end {
                        let id = id_at(start);
                        let mut end = start + 1;
                        while end < range.end && id_at(end) == id {
                            end += 1;
                        }
                        let node = nodes.get(id as usize).copied().unwrap_or(NodeGpu::ROOT);
                        let part = match batch {
                            Batch::Instances { aux, .. } => Batch::Instances { aux: *aux, range: start..end },
                            _ => Batch::Blurred { range: start..end },
                        };
                        emit(part, None, Track::Outer(id), node.offset(), node.clip);
                        start = end;
                    }
                }
                Batch::Custom { index } => {
                    let item = &scene.customs[*index];
                    if item.draw.motion_layer() && item.draw.pairs() == 0 {
                        let node = nodes.get(item.node as usize).copied().unwrap_or(NodeGpu::ROOT);
                        emit(batch.clone(), None, Track::Outer(item.node), node.offset(), node.clip);
                    } else {
                        result.batches.push(batch.clone());
                    }
                }
            }
        }
        self.active = !result.runs.is_empty();
        self.active.then_some(result)
    }
}

impl Frame {
    // 卷积只画图元及其运动轨迹覆盖的区域。
    pub fn rect(&self, run: &Run, scene: &Scene, nodes: &[NodeGpu], size: [u32; 2]) -> Option<[u32; 4]> {
        let screen = [0., 0., size[0] as f32, size[1] as f32];
        let mut bounds = damage::EMPTY;
        for batch in &self.batches[run.start..run.end] {
            if let Batch::Instances { range, .. } = batch {
                for i in &scene.instances[range.start as usize..range.end as usize] {
                    bounds = damage::union(bounds, damage::instance_rect(i, nodes));
                }
                continue;
            }
            if let Batch::Blurred { range } = batch {
                for sprite in &scene.blurred[range.start as usize..range.end as usize] {
                    bounds = damage::union(bounds, damage::blur_rect(sprite, nodes));
                }
                continue;
            }
            if let Batch::Custom { index } = batch {
                let item = &scene.customs[*index];
                let node = nodes.get(item.node as usize).copied().unwrap_or(NodeGpu::ROOT);
                let c = item.clip;
                let clip = node.place([c.x, c.y, c.x + c.width, c.y + c.height], [0.; 4]).0;
                bounds = damage::union(bounds, clip);
                continue;
            }
            let Batch::Flat { index } = batch else { unreachable!() };
            let f = &self.flats[*index];
            let l = f.layer.borrow();
            let [x, y] = nodes.get(l.outer() as usize).copied().unwrap_or(NodeGpu::ROOT).offset();
            for i in &l.insts[f.range.start as usize..f.range.end as usize] {
                let [a, b, r, s] = flat::inst_rect(i, &l.nodes, &l.clips, &l.paints);
                bounds = damage::union(bounds, [a + x, b + y, r + x, s + y]);
            }
        }
        if damage::empty(bounds) {
            return None;
        }
        let mut rect = bounds;
        for &[x, y, ..] in &run.kernel.taps {
            rect = damage::union(rect, [bounds[0] - x, bounds[1] - y, bounds[2] - x, bounds[3] - y]);
        }
        let [x, y, r, b] = damage::intersect(damage::intersect(screen, run.clip), rect);
        if r <= x || b <= y {
            return None;
        }
        Some([x.floor() as u32, y.floor() as u32, (r.ceil() - x.floor()) as u32, (b.ceil() - y.floor()) as u32])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flat::{FlatClip, FlatInst, FlatLayer, FlatNode, flat_kind};
    use crate::scene::AuxTexture;
    use bytemuck::Zeroable;
    use std::time::Duration;

    #[test]
    fn local_motion_splits_only_the_moving_nodes() {
        let mut l = FlatLayer::default();
        for id in 1..=3 {
            l.nodes.push(FlatNode { opacity: 1., ..FlatNode::zeroed() });
            l.insts.push(FlatInst::cover(id, flat_kind::BOX, 0));
        }
        let layer = std::rc::Rc::new(std::cell::RefCell::new(l));
        let mut scene = Scene::default();
        scene.push_flat(FlatUse { layer: layer.clone(), aux: AuxTexture::None, range: 0..3 });
        let mut e = Exposure::default();
        let start = Instant::now();
        let mut frame = |ms| e.prepare(&scene, &[Batch::Flat { index: 0 }], &[NodeGpu::ROOT], start + Duration::from_millis(ms), [96, 64]);
        assert!(frame(0).is_none());
        layer.borrow_mut().nodes[3].shift = [4., 7.];
        let f = frame(10).unwrap();
        assert_eq!(f.flats.len(), 2);
        assert_eq!(f.flats[0].range, 0..2);
        assert_eq!(f.runs.len(), 1);
        assert_eq!(f.runs[0].start, 1);
        assert!(f.runs[0].kernel.taps.iter().any(|t| t[0] > 0. && t[1] > 0.));
    }

    #[test]
    fn trails_are_opt_in_and_disappear_after_stopping_or_disabling() {
        let _gpu = crate::check::gpu();
        let Ok(mut r) = Renderer::new(&mut None, None, [96, 64], wgpu::Backends::VULKAN, false) else {
            eprintln!("no Vulkan device");
            return;
        };
        eprintln!("motion blur device: {}", r.gpu.adapter.get_info().name);
        let mut l = FlatLayer::default();
        l.set_head(0, 1., FlatClip { rect: [0., 0., 96., 64.], edge: [0.; 4] });
        l.clips.push(FlatClip::pose([0., 0.], 1.));
        l.nodes.push(FlatNode { rect: [8., 8., 8., 8.], opacity: 1., group: 1., ..FlatNode::zeroed() });
        l.nodes.push(FlatNode { rect: [8., 40., 8., 8.], opacity: 1., ..FlatNode::zeroed() });
        l.paints[0].fill = [1.; 4];
        l.insts.extend([FlatInst::cover(1, flat_kind::BOX, 0), FlatInst::cover(2, flat_kind::BOX, 0)]);
        let layer = std::rc::Rc::new(std::cell::RefCell::new(l));
        let mut scene = Scene::default();
        scene.push_flat(FlatUse { layer: layer.clone(), aux: AuxTexture::None, range: 0..2 });
        let mut atlas = crate::atlas::GlyphAtlas::new();
        let start = Instant::now();
        let mut draw = |r: &mut Renderer, ms, x| {
            if layer.borrow_mut().set_group_clip(1, FlatClip::pose([x, 0.], 1.)) {
                layer.borrow_mut().shifted((0, 1), 1);
            }
            r.draw(
                &mut scene,
                &[NodeGpu::ROOT],
                start + Duration::from_millis(ms),
                &mut atlas,
                crate::Srgba { r: 0., g: 0., b: 0., a: 1. },
                false,
                false,
                || {},
            );
            r.read_offscreen().unwrap().2
        };
        draw(&mut r, 0, 0.);
        let sharp = draw(&mut r, 10, 20.);
        assert!(!r.has_trails());
        r.set_motion_blur(Some(Default::default()));
        draw(&mut r, 20, 0.);
        let moving = draw(&mut r, 30, 20.);
        let pixel = |image: &[u8], x: usize| image[(10 * 96 + x) * 4];
        assert!(r.has_trails());
        assert_eq!(pixel(&sharp, 30), 255);
        assert_eq!(pixel(&sharp, 24), 0);
        assert!(pixel(&moving, 24) > 0);
        assert!(sharp[32 * 96 * 4..] == moving[32 * 96 * 4..]);
        let stopped = draw(&mut r, 42, 20.);
        assert!(pixel(&stopped, 24) > 0 && pixel(&stopped, 24) < pixel(&moving, 24));
        draw(&mut r, 90, 20.);
        assert!(sharp == draw(&mut r, 115, 20.));
        assert!(!r.has_trails());
        draw(&mut r, 125, 0.);
        assert!(r.has_trails());
        r.set_motion_blur(None);
        assert!(sharp == draw(&mut r, 135, 20.));
    }
}
