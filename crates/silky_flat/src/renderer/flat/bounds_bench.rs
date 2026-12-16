//! 稳定图元顺序，已知哪些节点移动，单层超过逐图元缓存上限时，单测维护包围盒的代价。
//! 不含找脏节点、上传和绘制。重排或裁切依赖不明时仍须重建。
use super::*;
use bytemuck::Zeroable;
use std::hint::black_box;
use std::time::Instant;

struct Index {
    base: usize,
    tree: Vec<Rect>,
}

impl Index {
    fn new(leaves: &[Rect], base: usize) -> Self {
        let mut tree = vec![EMPTY; base * 2];
        tree[base..base + leaves.len()].copy_from_slice(leaves);
        for i in (1..base).rev() {
            tree[i] = union(tree[i * 2], tree[i * 2 + 1]);
        }
        Self { base, tree }
    }

    fn patch<const GROUP: usize>(&mut self, l: &FlatLayer, dirty: &[usize]) -> Rect {
        let mut last = usize::MAX;
        for &k in dirty {
            let chunk = k / GROUP;
            if chunk == last { continue; }
            last = chunk;
            let start = chunk * GROUP;
            let mut i = self.base + chunk;
            let mut rect = EMPTY;
            for inst in &l.insts[start..(start + GROUP).min(l.insts.len())] {
                rect = union(rect, inst_rect(inst, &l.nodes, &l.clips, &l.paints));
            }
            while self.tree[i] != rect {
                self.tree[i] = rect;
                if i == 1 { break; }
                i /= 2;
                rect = union(self.tree[2 * i], self.tree[2 * i + 1]);
            }
        }
        self.tree[1]
    }
}

fn rebuild(l: &FlatLayer, chunks: &mut Vec<Rect>) -> Rect {
    chunks.clear();
    bounds_chunked(l, 0..l.insts.len() as u32, &mut Vec::new(), Some(chunks))
}

#[test]
#[ignore = "包围盒维护开销"]
fn compare_bounds_paths() {
    for n in [4097, 65537] {
        let mut l = FlatLayer::default();
        l.set_head(0, 1.0, FlatClip { rect: [0.0, 0.0, 1920.0, 1080.0], edge: [0.0; 4] });
        for k in 0..n {
            let rect = [(k % 256) as f32 * 7.0, (k / 256) as f32 * 4.0, 3.0, 3.0];
            l.nodes.push(FlatNode { rect, opacity: 1.0, ..FlatNode::zeroed() });
            l.insts.push(FlatInst::cover(k as u32 + 1, flat_kind::BOX, NODE_PAINT));
        }
        let mut chunks = Vec::new();
        rebuild(&l, &mut chunks);
        // 细粒度版本每个图元一片叶子。补齐到 64 的倍数，使上面第六层正好对应现有的块。
        let mut index = Index::new(&chunks, chunks.len());
        let rects: Vec<_> = l.insts.iter().map(|i| inst_rect(i, &l.nodes, &l.clips, &l.paints)).collect();
        let mut fine = Index::new(&rects, chunks.len() * CHUNK_SIZE);
        for changes in [1, 64, n] {
            let mut times = [Vec::new(), Vec::new(), Vec::new()];
            let mut dirty = Vec::with_capacity(changes);
            for step in 0..101 {
                dirty.clear();
                let offset = (step * 991) % (n / changes);
                dirty.extend((0..changes).map(|i| i * (n / changes) + offset));
                for &k in &dirty {
                    let x = &mut l.nodes[k + 1].shift[0];
                    *x = if *x > 0.0 { -70.5 } else { 101.5 };
                }
                // 轮换先后，避免总由某一路先把数据读进缓存。
                let mut roots = [EMPTY; 3];
                for method in (step..step + 3).map(|i| i % 3) {
                    let start = Instant::now();
                    roots[method] = black_box(match method {
                        0 => rebuild(black_box(&l), &mut chunks),
                        1 => index.patch::<CHUNK_SIZE>(black_box(&l), black_box(&dirty)),
                        _ => fine.patch::<1>(black_box(&l), black_box(&dirty)),
                    });
                    times[method].push(start.elapsed().as_nanos());
                }
                assert_eq!(roots[0], roots[1]);
                assert_eq!(roots[0], roots[2]);
                assert_eq!(&fine.tree[chunks.len()..2 * chunks.len()], chunks);
                assert_eq!(&index.tree[index.base..index.base + chunks.len()], chunks);
            }
            for t in &mut times { t.sort_unstable(); }
            eprintln!("bounds n={n} changes={changes} full={}ns chunk={}ns fine={}ns", times[0][50], times[1][50], times[2][50]);
        }
    }
}

// 同一份 GPU 同步结果，两个独立的历史。对照组每次强制重新计算所有范围。
fn compare_plans(n: u32, rounds: u64, scroll: bool) {
    use crate::renderer::{Renderer, damage::Painted};
    use crate::scene::{AuxTexture, FlatUse, Scene};
    use crate::sway::NodeGpu;
    let _gpu = crate::check::gpu();
    let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let Ok(mut r) = Renderer::new(&mut None, None, [1920, 1080], backends, false) else {
        assert!(rounds < 100);
        return;
    };
    let mut l = FlatLayer::default();
    l.set_head(0, 1.0, FlatClip { rect: [0., 0., 1920., 1080.], edge: [0.; 4] });
    for k in 0..n {
        let rect = [(k % 256) as f32 * 7., (k / 256) as f32 * 4., 3., 3.];
        l.nodes.push(FlatNode { rect, opacity: 1., ..FlatNode::zeroed() });
        l.insts.push(FlatInst::cover(k + 1, flat_kind::BOX, NODE_PAINT));
    }
    l.clips.push(FlatClip::pose([0., 0.], 1.));
    for node in &mut l.nodes[81..601] { node.group = 1.; }
    let id = l.id;
    let layer = std::rc::Rc::new(std::cell::RefCell::new(l));
    let mut scene = Scene::default();
    for range in [0..17, 17..214, 214..n] {
        scene.push_flat(FlatUse { layer: layer.clone(), aux: AuxTexture::None, range });
    }
    let mut background = FlatLayer::default();
    background.set_head(0, 1., FlatClip { rect: [0., 0., 1920., 1080.], edge: [0.; 4] });
    background.nodes.push(FlatNode { rect: [0., 0., 10., 10.], opacity: 1., ..FlatNode::zeroed() });
    background.insts.resize(129, FlatInst::cover(1, flat_kind::BOX, NODE_PAINT));
    let background = std::rc::Rc::new(std::cell::RefCell::new(background));
    scene.push_flat(FlatUse { layer: background.clone(), aux: AuxTexture::None, range: 0..129 });
    let mut histories = [Painted::default(), Painted::default()];
    let mut times = [Vec::new(), Vec::new()];
    for frame in 1..=rounds {
        let mut l = layer.borrow_mut();
        for k in [0, 17, 80, 81, 213, 214, n - 1, frame as u32 * 997 % n] {
            let mut node = l.nodes[k as usize + 1];
            node.shift[0] = if frame % 2 == 0 { 105.25 } else { -58.5 };
            l.set_node(k + 1, node, (k, 1));
        }
        if frame == 2 || frame == 3 {
            let mut paint = l.paints[0];
            if frame == 2 { paint.fill[0] = 1.; } else { paint.fill2[0] = 2.; }
            l.set_paint(0, paint);
        }
        if frame == 9 {
            l.set_clip(1, FlatClip::pose([1., 1.], 1.));
            l.shifted((80, 600), 0);
        }
        if scroll && frame >= 10 {
            let x = if frame % 2 == 0 { 20. } else { -10. };
            l.set_group_clip(1, FlatClip::pose([x, 0.], 1.));
            l.shifted((80, 600), 0);
        }
        if frame == 10 { l.shifted((90, 500), 0); }
        if frame == 5 { l.redo(); }
        if frame == 6 { l.set_head(0, 1., FlatClip { rect: [0., 0., 600., 500.], edge: [0.; 4] }); }
        if frame == 7 { l.touch(1, (0, n)); }
        if frame == 8 { scene.flats[1].range.start = 18; }
        r.flats.begin(frame);
        r.flats.sync(&r.gpu.device, &r.gpu.queue, &mut l, frame);
        r.flats.sync(&r.gpu.device, &r.gpu.queue, &mut background.borrow_mut(), frame);
        assert_eq!(r.flats.layers[&background.borrow().id].rebuild_bounds, frame == 1);
        drop(l);
        let rebuild = r.flats.layers[&id].rebuild_bounds;
        assert_eq!(rebuild, matches!(frame, 1 | 3 | 5..=7 | 9));
        let mut plans = [crate::renderer::damage::Plan::WHOLE; 2];
        for i in [frame as usize % 2, 1 - frame as usize % 2] {
            r.flats.force_rebuild = i == 0;
            std::mem::swap(&mut r.painted, &mut histories[i]);
            let start = Instant::now();
            plans[i] = r.plan(&scene, &scene.batches, &[NodeGpu::ROOT], Default::default(), [1920, 1080], false);
            if frame > 10 { times[i].push(start.elapsed().as_nanos()); }
            std::mem::swap(&mut r.painted, &mut histories[i]);
        }
        assert_eq!(plans[0], plans[1]);
        let [a, b] = &histories;
        assert_eq!(a.flats, b.flats);
        assert_eq!(a.flat_bounds, b.flat_bounds);
        assert_eq!(a.flat_chunks, b.flat_chunks);
    }
    for t in &mut times { t.sort_unstable(); }
    let mid = times[0].len() / 2;
    eprintln!("plan scroll={scroll} n={n} rebuild={}ns incremental={}ns", times[0][mid], times[1][mid]);
}

#[test]
fn incremental_plan_matches_rebuilt_bounds() {
    compare_plans(5001, 24, true);
}

#[test]
#[ignore = "正式渲染计划阶段对照"]
fn compare_index_plans() {
    for n in [4097, 65537] {
        compare_plans(n, 111, false);
        compare_plans(n, 111, true);
    }
}
