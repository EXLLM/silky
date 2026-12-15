//! 只针对不读背景、没有自定义批次的平表场景。比较相同绘制位置上的输入，
//! 一旦增删引起错位，多标记的区域仍然安全。按顺序清除两帧都被遮住的变化。
use super::*;
use crate::flat::{flat_kind, FlatClip, FlatInst, FlatNode, FlatPaint, NODE_PAINT};

const MAX_ITEMS: usize = 2048;
pub(in super::super) const LIMIT: usize = 8;

#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Region {
    pub rect: Option<[u32; 4]>,
    pub solid: Option<Rect>,
}

#[derive(Default)]
pub(super) struct History {
    prev: Frame,
    next: Frame,
    pub regions: Vec<Region>,
}

#[derive(Default)]
struct Frame {
    entries: Vec<Entry>,
    inputs: Arc<Vec<Input>>,
}

// vs_flat 所读取的全部记录。不能只比编号，表可原地更新。
#[derive(PartialEq)]
#[derive(Clone)]
struct Input {
    inst: FlatInst,
    node: FlatNode,
    paint: FlatPaint,
    root: FlatClip,
    clip: FlatClip,
    group: FlatClip,
    ink: FlatClip,
    opacity: f32,
    aux: AuxTexture,
}

#[derive(Clone, Copy)]
struct Entry {
    item: Item,
    outer: u32,
    rect: Rect,
    input: usize,
    core: Rect,
    color: Option<Rect>,
}

impl Frame {
    fn collect(&mut self, cache: &[Rect], now: &Now<'_>, items: &[Item]) -> Option<()> {
        self.entries.clear();
        if Arc::get_mut(&mut self.inputs).is_none() {
            let cap = self.inputs.len().max(64);
            self.inputs = Arc::new(Vec::with_capacity(cap));
        }
        let inputs = Arc::get_mut(&mut self.inputs).unwrap();
        inputs.clear();
        if items.len() > MAX_ITEMS || now.nodes.len() > 200 || !now.customs.is_empty() || now.scene.flats.is_empty() {
            return None;
        }
        for &item in items {
            let Item::Flat(id) = item else {
                let outer = match item {
                    Item::Instance(i, _) => now.scene.instances[i as usize].node,
                    Item::Blur(i) => now.scene.blurred[i as usize].node,
                    _ => return None,
                };
                self.entries.push(Entry { item, outer, rect: now.rect(&item), input: 0, core: EMPTY, color: None });
                continue;
            };
            let f = now.scene.flats.get(id as usize)?;
            let l = f.layer.borrow();
            if inputs.len() + f.range.len() + items.len() > MAX_ITEMS { return None; }
            let outer = l.outer();
            if outer >= 200 { return None; }
            let motion = if outer == 0 { &NodeGpu::ROOT } else { now.nodes.get(outer as usize)? };
            let root = *l.clips.first()?;
            let bounds = now.flats.get(id as usize).and_then(|key| key.bounds(cache));
            for (k, &inst) in l.insts.get(f.range.start as usize..f.range.end as usize)?.iter().enumerate() {
                let local = bounds.map_or_else(|| flat::inst_rect(&inst, &l.nodes, &l.clips, &l.paints), |v| v[k]);
                let rect = if outer == 0 { local } else { beyond(local, outer, now.nodes) };
                if empty(rect) { continue; }
                let node = *l.nodes.get(inst.node as usize)?;
                let paint = *l.paints.get(if inst.paint() == NODE_PAINT { node.paint as usize } else { inst.paint() as usize })?;
                let clip = *l.clips.get(node.clip as usize)?;
                if clip.edge[0] == -1e30 && clip.edge[1] != node.group { return None; }
                let group = *l.clips.get(node.group as usize)?;
                let ink = *l.clips.get(node.ink as usize)?;
                let input = Input { inst, node, paint, root, clip, group, ink, opacity: l.nodes.first()?.rect[1], aux: f.aux };
                let (core, color) = input.coverage(motion, clip.resolved(&l.clips));
                self.entries.push(Entry { item, outer, rect, input: inputs.len(), core, color });
                inputs.push(input);
            }
        }
        Some(())
    }
}

impl Input {
    // 竖直平移时，同一屏幕行的硬裁切和渐隐不变。矩形的直边只依赖 x。
    // 阴影在离上下边 8σ 之外 erf 已舍入到 ±1，且不再积分圆角。
    // 只在布局、外观和横向位置完全匹配时复用中段。
    fn straight(&self, other: &Self, dy: f32) -> Option<(f32, f32)> {
        let n = self.node;
        let p = self.paint;
        if n.group == 0.0 || other.node.group == 0.0 || self.clip.edge[0] == -1e30
            || self.inst.rect[2] > 0.0 || other.inst.rect[2] > 0.0 || self.inst.kind() != other.inst.kind() || self.paint != other.paint
            || self.clip != other.clip || self.root != other.root || self.opacity != other.opacity
            || self.group.rect[0] != other.group.rect[0] || self.group.rect[2] != other.group.rect[2]
            || n.rect != other.node.rect || n.shift != other.node.shift || n.opacity != other.node.opacity {
            return None;
        }
        let r = p.radii.into_iter().fold(0f32, f32::max);
        let (offset, margin) = match self.inst.kind() {
            flat_kind::BOX if p.border == [0.0; 4] => (0.0, r + 2.0),
            flat_kind::SHADOW if p.border[0] == 0.0 && p.fill2[3] == 0.0 => {
                let sigma = p.fill2[2];
                (p.fill2[1], 2.0 + (r + 4.0 * (sigma + 0.3)).max(8.0 * (sigma + 0.3)))
            }
            _ => return None,
        };
        let top = |v: &Self| (n.rect[1] + offset) + ((n.shift[1] + v.group.rect[1]) + dy);
        let a = top(self);
        let b = top(other);
        let lo = a.max(b) + margin;
        let hi = a.min(b) + n.rect[3] - margin;
        (lo < hi).then_some((lo, hi))
    }

    // 内部留出抗锯齿和浮点舍入余量。软边、渐变和描边都不参与颜色折叠。
    fn coverage(&self, m: &NodeGpu, clip: FlatClip) -> (Rect, Option<Rect>) {
        let n = self.node;
        let p = self.paint;
        if self.inst.kind() != flat_kind::BOX || p.border != [0.0; 4] ||
            self.root.edge != [0.0; 4] || clip.edge != [0.0; 4] || m.edge != [0.0; 4] { return (EMPTY, None) }
        let [gx, gy, alpha, _] = if n.group == 0.0 { [0.0, 0.0, 1.0, 0.0] } else { self.group.rect };
        let [dx, dy] = m.offset();
        let [ix, iy, w, h] = if self.inst.rect[2] > 0.0 { self.inst.rect } else { [0.0, 0.0, n.rect[2], n.rect[3]] };
        let x = (n.rect[0] + ix) + ((n.shift[0] + gx) + dx);
        let y = (n.rect[1] + iy) + ((n.shift[1] + gy) + dy);
        let r = p.radii.into_iter().fold(0f32, f32::max);
        let [l, t, right, b] = intersect(self.root.rect, clip.rect);
        let clip = intersect([l + dx, t + dy, right + dx, b + dy], m.clip);
        let [l, t, right, b] = intersect(clip, [x + r, y + r, x + w - r, y + h - r]);
        let core = [l + 2.0, t + 2.0, right - 2.0, b - 2.0];
        if empty(core) { return (EMPTY, None) }
        let mut color = p.fill;
        color[3] *= n.opacity * alpha * self.opacity * m.opacity();
        (core, Some(color))
    }
}

impl History {
    // 小脏区直接走单裁切。放弃快照时必须同时中断跨帧对照。
    pub fn update(&mut self, old: &Painted, now: &Now<'_>, fresh: &[Item], plan: &mut Plan) {
        self.regions.clear();
        if plan.nothing() || plan.region.is_some_and(|[_, _, w, h]| w * h < 90_000) {
            self.prev.entries.clear();
            return;
        }
        // 外层变换也未变的平表复用整份输入和覆盖范围。非平表的动画位置仍逐项更新。
        let reuse = now.same && old.valid && !self.prev.entries.is_empty()
            && now.tables.is_some_and(|t| !t.dirty)
            && now.flats.iter().all(|f| f.outer == 0 || old.nodes.get(f.outer as usize) == now.nodes.get(f.outer as usize));
        if reuse {
            self.next.inputs = Arc::clone(&self.prev.inputs);
            self.next.entries.clone_from(&self.prev.entries);
            for e in &mut self.next.entries {
                if !matches!(e.item, Item::Flat(_)) {
                    e.rect = now.rect(&e.item);
                }
            }
        } else if self.next.collect(&old.flat_bounds, now, fresh).is_none() {
            self.prev.entries.clear();
            return;
        }
        if old.valid && old.size == now.size && old.clear == now.clear && !self.prev.entries.is_empty()
            && plan.start == 0 && plan.save.is_none() {
            self.refine(old, now, plan);
        }
        std::mem::swap(&mut self.prev, &mut self.next);
    }

    fn refine(&mut self, old: &Painted, now: &Now<'_>, plan: &mut Plan) {
        let mut map = Map::new(now.size);
        // 批次越多，增加一个裁切区的重放代价越高。
        map.penalty += now.batches.len().min(24) as u32 * 4_000;
        let a = &self.prev;
        let b = &self.next;
        for k in 0..a.entries.len().max(b.entries.len()) {
            let (Some(x), Some(y)) = (a.entries.get(k), b.entries.get(k)) else {
                map.mark(a.entries.get(k).or_else(|| b.entries.get(k)).unwrap().rect);
                continue;
            };
            let still = x.outer == y.outer && (x.outer == 0 || old.nodes.get(x.outer as usize) == now.nodes.get(y.outer as usize));
            let same = still
                && match (x.item, y.item) {
                    (Item::Flat(_), Item::Flat(_)) => (Arc::ptr_eq(&a.inputs, &b.inputs) && x.input == y.input) || a.inputs[x.input] == b.inputs[y.input],
                    (Item::Instance(i, p), Item::Instance(j, q)) => p == q && bytemuck::bytes_of(&old.instances[i as usize]) == bytemuck::bytes_of(&now.scene.instances[j as usize]),
                    (Item::Blur(i), Item::Blur(j)) => same_blur(&old.blurred[i as usize], &now.scene.blurred[j as usize]),
                    _ => false,
                };
            if !same && still && matches!((x.item, y.item), (Item::Flat(_), Item::Flat(_)))
                && let Some((lo, hi)) = a.inputs[x.input].straight(&b.inputs[y.input], now.nodes.get(x.outer as usize).map_or(0.0, |n| n.pose[1])) {
                for [l, t, r, b] in [x.rect, y.rect] {
                    map.mark([l, t, r, b.min(lo)]);
                    map.mark([l, t.max(hi), r, b]);
                }
                continue;
            }
            if let Some(c) = x.color && Some(c) == y.color {
                let common = intersect(x.core, y.core);
                if !empty(common) {
                    if !same {
                        map.outside(x.rect, common);
                        map.outside(y.rect, common);
                    }
                    if c[3] == 1.0 { map.hide(common) }
                    continue;
                }
            }
            if !same { map.mark(x.rect); map.mark(y.rect) }
        }
        let [w, h] = now.size;
        let [_, _, bw, bh] = plan.region.unwrap_or([0, 0, w, h]);
        let budget = bw * bh;
        if !map.partition(&mut self.regions, budget) {
            self.regions.clear();
            return;
        }
        if self.regions.is_empty() {
            plan.region = Some([0; 4]);
            return;
        }
        // 反向找覆盖整个分区的最上层实色。遇到任何其他贡献就正常重放。
        for region in &mut self.regions {
            let [x, y, w, h] = region.rect.unwrap();
            let r = [x as f32, y as f32, (x + w) as f32, (y + h) as f32];
            region.solid = match b.entries.iter().rev().find(|e| !empty(intersect(e.rect, r))) {
                None => Some(now.clear),
                Some(e) if intersect(e.core, r) == r => e.color.filter(|c| c[3] == 1.0),
                _ => None,
            };
        }
        plan.region = self.regions[0].rect;
    }
}

// 一行一个 u128；大窗口按比例放大块，限制分析开销。只有整块被覆盖才清位。
struct Map {
    rows: [u128; 128],
    size: [u32; 2],
    step: u32,
    penalty: u32,
}

fn mask(from: u32, to: u32) -> u128 {
    if from >= to { 0 } else { (u128::MAX << from) & (u128::MAX >> (128 - to)) }
}

impl Map {
    fn new(size: [u32; 2]) -> Self {
        let step = size[0].max(size[1]).div_ceil(128).max(8).next_power_of_two();
        Self { rows: [0; 128], size, step, penalty: 30_000 }
    }

    fn mark(&mut self, r: Rect) {
        if empty(r) { return; }
        let [w, h] = self.size;
        let s = self.step;
        let [l, t, x, y] = r;
        let m = mask(l as u32 / s, (x.ceil() as u32).min(w).div_ceil(s));
        for j in t as u32 / s..(y.ceil() as u32).min(h).div_ceil(s) {
            self.rows[j as usize] |= m;
        }
    }

    fn outside(&mut self, [l, t, r, b]: Rect, [x, y, u, v]: Rect) {
        self.mark([l, t, r, y]);
        self.mark([l, v, r, b]);
        self.mark([l, y, x, v]);
        self.mark([u, y, r, v]);
    }

    fn hide(&mut self, [l, t, r, b]: Rect) {
        let [w, h] = self.size;
        let s = self.step;
        let m = mask((l.ceil() as u32).div_ceil(s), (r as u32).min(w) / s);
        for j in (t.ceil() as u32).div_ceil(s)..(b as u32).min(h) / s {
            self.rows[j as usize] &= !m;
        }
    }

    // 每增加一次批次重放，至少要省下 penalty 个像素。超出原计划成本就回退。
    fn partition(&self, out: &mut Vec<Region>, budget: u32) -> bool {
        let [w, h] = self.size;
        let s = self.step;
        let mut cols = [0u128; 128];
        // 连续相同的行一次转置，避免在大片实心区域逐块枚举。
        let mut start = 0;
        while start < 128 {
            let mut bits = self.rows[start];
            let mut end = start + 1;
            while end < 128 && self.rows[end] == bits { end += 1 }
            let m = mask(start as u32, end as u32);
            while bits != 0 {
                cols[bits.trailing_zeros() as usize] |= m;
                bits &= bits - 1;
            }
            start = end;
        }
        let lines = [&cols, &self.rows];
        let mut stack = [[0u32; 4]; LIMIT];
        stack[0] = [0, 0, w.div_ceil(s), h.div_ceil(s)];
        let mut pending = 1;
        let mut total = 0;
        while pending != 0 {
            pending -= 1;
            let mut q = stack[pending];
            let mut cost = u32::MAX;
            let mut best = None;
            for i in 0..2 {
                let j = 1 - i;
                let m = mask(q[j], q[j + 2]);
                let line = |k: u32| lines[i][k as usize] & m;
                let mut a = q[i];
                let mut b = q[i + 2];
                while a < b && line(a) == 0 { a += 1 }
                if a == b { return pending == 0 && out.is_empty(); }
                while line(b - 1) == 0 { b -= 1 }
                q[i] = a; q[i + 2] = b;
                // 前缀和后缀分别给出切线两侧的紧包围盒。
                let mut suffix = [0u128; 129];
                for k in (a..b).rev() { suffix[k as usize] = suffix[k as usize + 1] | line(k) }
                let span = |v: u128| 128 - v.leading_zeros() - v.trailing_zeros();
                cost = cost.min(span(suffix[a as usize]) * (b - a) * s * s);
                if pending + out.len() + 2 > LIMIT || cost <= self.penalty { continue; }
                let mut pre = 0u128;
                let mut end = a;
                for k in a + 1..b {
                    let val = line(k - 1);
                    pre |= val;
                    if val != 0 { end = k }
                    if line(k) == 0 { continue; }
                    let c = ((end - a) * span(pre) + (b - k) * span(suffix[k as usize])) * s * s + self.penalty;
                    if c < cost { cost = c; best = Some((i, k)) }
                }
            }
            if let Some((i, k)) = best {
                let mut p = q;
                p[i + 2] = k;
                q[i] = k;
                stack[pending] = p;
                stack[pending + 1] = q;
                pending += 2;
            } else {
                let x = q[0] * s;
                let y = q[1] * s;
                let dx = w.min(q[2] * s) - x;
                let dy = h.min(q[3] * s) - y;
                total += dx * dy + if out.is_empty() { 0 } else { self.penalty };
                if total >= budget { return false; }
                out.push(Region { rect: Some([x, y, dx, dy]), solid: None });
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;

    #[test]
    fn cuts_cover_every_marked_pixel_once() {
        for size in [[1024, 1024], [1920, 1290], [3840, 2160], [855, 4096], [113, 37]] {
            let [w, h] = size;
            let mut seed = 73u32;
            let mut random = || {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed
            };
            for count in 1..80 {
                let mut map = Map::new(size);
                map.mark([-20., -1., 1., 1.]);
                map.mark([(w - 1) as f32, (h - 1) as f32, w as f32, h as f32]);
                for _ in 0..count {
                    let x = (random() % w) as f32;
                    let y = (random() % h) as f32;
                    map.mark([x, y, x + 1., y + 1.]);
                }
                let mut out = Vec::new();
                assert!(map.partition(&mut out, u32::MAX));
                assert!((1..=LIMIT).contains(&out.len()));
                let mut covered = Map::new(size);
                for (i, region) in out.iter().enumerate() {
                    let r @ [x, y, dx, dy] = region.rect.unwrap();
                    assert!(dx > 0 && dy > 0 && x + dx <= w && y + dy <= h);
                    assert!(out[..i].iter().all(|q| overlap(q.rect.unwrap(), r).is_none()));
                    covered.mark(rect_f32(r));
                }
                for (row, hit) in map.rows.iter().zip(covered.rows) {
                    assert_eq!(row & !hit, 0);
                }
            }
        }
    }

    #[test]
    fn occlusion_preserves_partial_tiles() {
        let mut map = Map::new([1024; 2]);
        map.mark([0., 0., 1024., 1024.]);
        map.hide([0.1, 0.1, 1023.9, 1023.9]);
        assert_eq!(map.rows[0], u128::MAX);
        assert_eq!(map.rows[127], u128::MAX);
        assert_eq!(map.rows[1], 1 | (1 << 127));
        map.mark([1030., 1200., 1300., 1450.]);
        map.hide([0., 0., 1024., 1024.]);
        assert_eq!(map.rows, [0; 128]);
    }

    fn panel() -> Input {
        let mut node = FlatNode::zeroed();
        node.rect = [10., 20., 500., 400.];
        node.group = 1.;
        node.opacity = 1.;
        let mut paint = FlatPaint::zeroed();
        paint.radii = [20.; 4];
        paint.fill = [1.; 4];
        let root = FlatClip { rect: [0., 0., 800., 600.], edge: [0.; 4] };
        Input {
            inst: FlatInst::cover(1, flat_kind::BOX, NODE_PAINT), node, paint, root, clip: root,
            group: FlatClip::pose([0., 0.], 1.), ink: root, opacity: 1., aux: AuxTexture::None,
        }
    }

    #[test]
    fn vertical_reuse_requires_stationary_horizontal_profile() {
        let a = panel();
        let mut b = panel();
        b.group.rect[1] = 20.;
        assert_eq!(a.straight(&b, 0.), Some((62., 398.)));
        b.group.rect[0] = 0.125;
        assert_eq!(a.straight(&b, 0.), None);
        b.group.rect[0] = 0.;
        b.paint.fill[3] = 0.9;
        assert_eq!(a.straight(&b, 0.), None);
        b = panel();
        b.inst.rect = [1., 1., 20., 20.];
        assert_eq!(a.straight(&b, 0.), None);
    }

    #[test]
    fn only_hard_clipped_interiors_are_solid() {
        let mut a = panel();
        assert_eq!(a.coverage(&NodeGpu::ROOT, a.clip), ([32., 42., 488., 398.], Some([1.; 4])));
        a.clip.edge = [0., 30., 0., 0.];
        assert_eq!(a.coverage(&NodeGpu::ROOT, a.clip), (EMPTY, None));
    }

    #[test]
    fn moving_a_panel_keeps_the_middle_and_invalidates_after_a_gap() {
        use crate::flat::FlatLayer;
        use std::cell::RefCell;
        use std::rc::Rc;

        let input = panel();
        let mut layer = FlatLayer::default();
        layer.set_head(0, 1.0, input.root);
        layer.nodes.push(input.node);
        layer.clips.push(input.group);
        layer.paints[0] = input.paint;
        layer.insts.push(input.inst);
        let layer = Rc::new(RefCell::new(layer));
        let mut scene = Scene::default();
        scene.flats.push(FlatUse { layer: layer.clone(), aux: AuxTexture::None, range: 0..1 });
        let old = Painted { valid: true, size: [800, 600], ..Painted::default() };
        let now = Now {
            scene: &scene, batches: &[], nodes: &[NodeGpu::ROOT], customs: &[], flats: &[],
            tables: None, at: Instant::now(), clear: old.clear, size: old.size, same: false,
        };
        let mut history = History::default();
        let items = [Item::Flat(0)];
        let mut plan = Plan::WHOLE;
        history.update(&old, &now, &items, &mut plan);
        assert!(history.regions.is_empty());
        layer.borrow_mut().clips[1].rect[1] = 20.;
        history.update(&old, &now, &items, &mut plan);
        assert_eq!(history.regions.len(), 2);
        for r in &history.regions {
            assert!(overlap(r.rect.unwrap(), [10, 100, 500, 230]).is_none());
        }
        let mut tiny = Plan { region: Some([0, 0, 10, 10]), ..Plan::WHOLE };
        history.update(&old, &now, &items, &mut tiny);
        assert!(history.regions.is_empty());
        layer.borrow_mut().clips[1].rect[1] = 40.;
        let mut next = Plan::WHOLE;
        history.update(&old, &now, &items, &mut next);
        assert_eq!(next, Plan::WHOLE);
    }
}
