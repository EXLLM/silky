//! 只重画变了的地方：主渲染的目标（浮点目标）跨帧留着，这一帧与上一帧的场景逐项对照，求出变了的矩形，别处原样不动。
//!
//! 光标闪一下、悬停换个底色，变的是几十个像素，以前整窗口的像素都要重新着色、混合一遍。
//! 裁在矩形里照原来的顺序把同样的图元再画一遍，矩形里的每个像素与整个重画的逐位相同。
//!
//! 对照按绘制顺序：掐掉开头、结尾两截一模一样的，中间剩下的（新旧两边）就是变了的。动画层挪了、淡了的图元也算变了；
//! 自定义绘制默认每帧都在变（天空、视频、水面），[`super::CustomDraw::unchanged`] 说没变的才按“底下没变就没变”算。
//! 要读背景的自定义绘制只要碰到变了的矩形，整块都要重来（它底下的画面已经被盖住了，模糊还会把变化带到别处），矩形随之扩大。
//!
//! 满屏的玻璃一块连一块，这样一扩就是整个窗口：光标在玻璃输入框里闪，每一帧所有玻璃都要重算。所以还有“存档”：
//! 绘制顺序上开头那一截（背景、各块玻璃）连着几帧都没变时，画到那里存一张窗口大小的图，之后从存档接着画——
//! 要重画的那一块先从存档拷回来，只画排在后面的，排在前面的玻璃不再重来，也不再把矩形带大

mod tiles;
pub(super) use tiles::{Region, LIMIT};
use std::sync::Arc;
use std::time::Instant;

use super::flat::{self, FlatCache};
use super::CustomDraw;
use crate::sway::NodeGpu;
use crate::scene::{kind, AuxTexture, Batch, BlurSource, BlurSprite, FlatUse, Instance, Occluder, Scene};

/// 设备像素的矩形 x0, y0, x1, y1
pub(super) type Rect = [f32; 4];

pub(super) const EMPTY: Rect = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
/// 变了的超过窗口的这么多就整个重画：省不了多少，还少一道清底
const FULL_AT: f32 = 0.95;
/// 开头那一截连着这么多帧没变才存档：存档那一帧要从头画到尾，还多拷一遍窗口
const CALM: u32 = 4;
/// 存档能让每帧少画窗口的这么多才值得
const WORTH: f32 = 0.03;

pub(super) fn union(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

pub(super) fn intersect(a: Rect, b: Rect) -> Rect {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

pub(super) fn empty(r: Rect) -> bool {
    r[2] <= r[0] || r[3] <= r[1]
}

/// 按绘制顺序的一项
#[derive(Clone, Copy, PartialEq)]
enum Item {
    Instance(u32, AuxTexture),
    Blur(u32),
    Custom(u32),
    /// 平表界面的一段图元
    Flat(u32),
}

/// 平表界面的一段：哪一层的哪一段，外面的动画层，该段画得到的范围
#[derive(Clone, PartialEq, Debug)]
pub(super) struct FlatKey {
    layer: u64,
    range: std::ops::Range<u32>,
    aux: AuxTexture,
    outer: u32,
    whole: Rect,
    full_layer: bool,
    cached: std::ops::Range<usize>,
    chunks: std::ops::Range<usize>,
}

impl FlatKey {
    pub fn of(u: &FlatUse, cache: &mut Vec<Rect>, chunk_cache: &mut Vec<Rect>) -> Self {
        let l = u.layer.borrow();
        let start = cache.len();
        let chunk_start = chunk_cache.len();
        let whole = if u.range.len() > flat::CHUNK_SIZE {
            flat::bounds_chunked(&l, u.range.clone(), cache, Some(chunk_cache))
        } else {
            flat::bounds(&l, u.range.clone(), cache)
        };
        Self { full_layer: u.range.start == 0 && u.range.end as usize == l.insts.len(), layer: l.id, range: u.range.clone(), aux: u.aux, outer: l.outer(), whole, cached: start..cache.len(), chunks: chunk_start..chunk_cache.len() }
    }

    fn bounds<'a>(&self, cache: &'a [Rect]) -> Option<&'a [Rect]> {
        (self.cached.len() == self.range.len()).then(|| &cache[self.cached.clone()])
    }

    pub(super) fn matches(&self, u: &FlatUse) -> bool {
        let l = u.layer.borrow();
        self.layer == l.id
            && self.range == u.range
            && self.aux == u.aux
            && self.outer == l.outer()
            && self.full_layer == (u.range.start == 0 && u.range.end as usize == l.insts.len())
    }
}

/// 自定义绘制：画在哪（挪过、裁过）、不透明度、所在的层挪开了多少、要不要背景
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct CustomKey {
    pub bounds: Rect,
    pub clip: Rect,
    pub opacity: f32,
    pub shift: [f32; 2],
    pub backdrop: bool,
}

impl CustomKey {
    /// 画得到的范围：要背景的只画在自己的范围里，别的（人物伸到框外的部分）按裁切区
    pub fn rect(&self) -> Rect {
        if self.backdrop { intersect(self.bounds, self.clip) } else { self.clip }
    }
}

/// 上一帧画了什么
#[derive(Default)]
pub(super) struct Painted {
    tiles: tiles::History,
    pub(super) flat_bounds: Vec<Rect>,
    pub(super) flat_chunks: Vec<Rect>,
    // 与 flat_chunks 同段，存每段块包围盒树的内部节点，0 号不用。
    parents: Vec<Rect>,
    items: Vec<Item>,
    instances: Vec<Instance>,
    blurred: Vec<BlurSprite>,
    nodes: Vec<NodeGpu>,
    customs: Vec<(CustomKey, Arc<dyn CustomDraw>)>,
    pub(super) scratch_customs: Vec<CustomKey>,
    pub(super) flats: Vec<FlatKey>,
    pub(super) scratch_keys: Vec<FlatKey>,
    clear: [f32; 4],
    size: [u32; 2],
    /// 目标里确实是上面这些
    valid: bool,
    /// 存档里是前多少项画完的样子（这些项至今没变过）
    saved: Option<usize>,
    /// 这些帧以来前多少项都没变，有几帧了
    calm: (usize, u32),
}

/// 这一帧怎么画
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Plan {
    /// 只重画这一块（x、y、宽、高，对齐到像素）；None 为整个重画，宽高为 0 为不用画
    pub region: Option<[u32; 4]>,
    /// 从第几项接着画：前面的在存档里。0 为从底色画起
    pub start: usize,
    /// 画到第几项之前存档
    pub save: Option<usize>,
}

impl Plan {
    pub const WHOLE: Plan = Plan { region: None, start: 0, save: None };

    pub fn nothing(&self) -> bool {
        self.region.is_some_and(|[.., w, h]| w == 0 || h == 0)
    }
}

/// 要画的批次：遮挡物（见 Scene::occluder）之前的不画
pub(super) fn visible(scene: &Scene, from: Option<Occluder>) -> std::borrow::Cow<'_, [Batch]> {
    let Some(o) = from else { return std::borrow::Cow::Borrowed(&scene.batches) };
    let mut out = scene.batches[o.batch.min(scene.batches.len())..].to_vec();
    if let Some(Batch::Instances { range, .. }) = out.first_mut() {
        range.start = o.instance.min(range.end);
    }
    std::borrow::Cow::Owned(out)
}

/// 把第 at 项所在的批次从它那里切开，返回从它开始的是第几批
pub(super) fn split(batches: &mut Vec<Batch>, at: usize) -> usize {
    let mut seen = 0;
    for n in 0..batches.len() {
        let len = batch_len(&batches[n]);
        if at <= seen {
            return n;
        }
        if at < seen + len {
            let k = (at - seen) as u32;
            let rest = match &mut batches[n] {
                Batch::Instances { aux, range } => {
                    let mid = range.start + k;
                    Batch::Instances { aux: *aux, range: mid..std::mem::replace(&mut range.end, mid) }
                }
                Batch::Blurred { range } => {
                    let mid = range.start + k;
                    Batch::Blurred { range: mid..std::mem::replace(&mut range.end, mid) }
                }
                Batch::Custom { index } => Batch::Custom { index: *index },
                Batch::Flat { index } => Batch::Flat { index: *index },
            };
            batches.insert(n + 1, rest);
            return n + 1;
        }
        seen += len;
    }
    batches.len()
}

fn batch_len(b: &Batch) -> usize {
    match b {
        Batch::Instances { range, .. } | Batch::Blurred { range } => range.len(),
        Batch::Custom { .. } | Batch::Flat { .. } => 1,
    }
}

/// 要画的各项
fn items(batches: &[Batch]) -> Vec<Item> {
    let mut out = Vec::with_capacity(batches.iter().map(batch_len).sum());
    for b in batches {
        match b {
            Batch::Instances { aux, range } => out.extend(range.clone().map(|i| Item::Instance(i, *aux))),
            Batch::Blurred { range } => out.extend(range.clone().map(Item::Blur)),
            Batch::Custom { index } => out.push(Item::Custom(*index as u32)),
            Batch::Flat { index } => out.push(Item::Flat(*index as u32)),
        }
    }
    out
}

/// 图元画到的范围（设备像素，挪过、裁过）
pub(super) fn instance_rect(i: &Instance, nodes: &[NodeGpu]) -> Rect {
    let [x, y, w, h] = i.bounds;
    let grow = match i.params[0] {
        k if k == kind::SHADOW => 3.0 * i.params[1] + 1.0,
        // 带小数平移时往外摊开（见 shaders.wgsl 的 vs_main）
        _ => 2.0,
    };
    placed([x - grow, y - grow, x + w + grow, y + h + grow], i.clip, i.node, nodes)
}

pub(super) fn blur_rect(b: &BlurSprite, nodes: &[NodeGpu]) -> Rect {
    let (x, y) = (b.bounds.x, b.bounds.y);
    placed([x - 2.0, y - 2.0, x + b.bounds.width + 2.0, y + b.bounds.height + 2.0], b.clip, b.node, nodes)
}

fn placed(r: Rect, clip: Rect, node: u32, nodes: &[NodeGpu]) -> Rect {
    let r = intersect(r, [clip[0] - 1.0, clip[1] - 1.0, clip[2] + 1.0, clip[3] + 1.0]);
    let Some(n) = nodes.get(node as usize).filter(|_| node != 0) else { return r };
    let [dx, dy] = n.offset();
    let c = n.clip;
    intersect([r[0] + dx, r[1] + dy, r[2] + dx, r[3] + dy], [c[0] - 1.0, c[1] - 1.0, c[2] + 1.0, c[3] + 1.0])
}

fn same_blur(a: &BlurSprite, b: &BlurSprite) -> bool {
    a.sprite_bounds == b.sprite_bounds
        && a.bounds == b.bounds
        && (a.clip, a.color, a.sigma, a.gain, a.fade, a.edge, a.node) == (b.clip, b.color, b.sigma, b.gain, b.fade, b.edge, b.node)
        && match (&a.source, &b.source) {
            (BlurSource::Atlas { color: p, tile: s }, BlurSource::Atlas { color: q, tile: t }) => (p, s) == (q, t),
            (BlurSource::Image(p), BlurSource::Image(q)) => p.id == q.id,
            _ => false,
        }
}

/// 一帧里要对照的
pub(super) struct Now<'a> {
    pub scene: &'a Scene,
    /// 要画的批次（见 visible）
    pub batches: &'a [Batch],
    pub nodes: &'a [NodeGpu],
    pub customs: &'a [CustomKey],
    pub flats: &'a [FlatKey],
    /// 各层平表这一帧变了的范围
    pub tables: Option<&'a FlatCache>,
    /// 这一帧的时刻
    pub at: Instant,
    pub clear: [f32; 4],
    pub size: [u32; 2],
    /// scene 就是上一帧那份（重放的帧）
    pub same: bool,
}

impl Now<'_> {
    /// 一项画到的范围
    fn rect(&self, it: &Item) -> Rect {
        match it {
            Item::Instance(i, _) => instance_rect(&self.scene.instances[*i as usize], self.nodes),
            Item::Blur(i) => blur_rect(&self.scene.blurred[*i as usize], self.nodes),
            Item::Custom(i) => self.customs.get(*i as usize).map_or(EMPTY, CustomKey::rect),
            Item::Flat(i) => self.flats.get(*i as usize).map_or(EMPTY, |f| beyond(f.whole, f.outer, self.nodes)),
        }
    }
}

/// 外面那一层里的范围此刻落在窗口的哪里
fn beyond(r: Rect, outer: u32, nodes: &[NodeGpu]) -> Rect {
    if empty(r) { EMPTY } else { placed(r, r, outer, nodes) }
}

// n 块放在 [n, 2n)，无需向上补成二次幂。这里只求并集，不依赖左右顺序。
fn parent_rect(parents: &[Rect], leaves: &[Rect], i: usize) -> Rect {
    let get = |k: usize| if k < leaves.len() { parents[k] } else { leaves[k - leaves.len()] };
    union(get(i * 2), get(i * 2 + 1))
}

fn update_chunk(key: &mut FlatKey, leaves: &mut [Rect], parents: &mut [Rect], chunk: usize, rect: Rect) {
    if leaves.is_empty() {
        key.whole = rect;
        return;
    }
    if leaves[chunk] == rect { return; }
    leaves[chunk] = rect;
    let mut i = (leaves.len() + chunk) / 2;
    while i > 0 {
        let r = parent_rect(parents, leaves, i);
        if parents[i] == r { break; }
        parents[i] = r;
        i /= 2;
    }
    key.whole = parents[1];
}

impl Painted {
    pub(super) fn build_bounds(&mut self, keys: &[FlatKey]) {
        self.parents.resize(self.flat_chunks.len(), EMPTY);
        for key in keys {
            let leaves = &self.flat_chunks[key.chunks.clone()];
            let parents = &mut self.parents[key.chunks.clone()];
            for i in (1..leaves.len()).rev() {
                parents[i] = parent_rect(parents, leaves, i);
            }
        }
    }

    pub(super) fn patch_bounds(&mut self, key: &mut FlatKey, usage: &FlatUse, moves: &[(u32, Rect, Rect)]) {
        if moves.is_empty() { return; }
        let bounds = &mut self.flat_bounds[key.cached.clone()];
        let leaves = &mut self.flat_chunks[key.chunks.clone()];
        let parents = &mut self.parents[key.chunks.clone()];
        let layer = usage.layer.borrow();
        let mut rest = moves;
        while let Some(&(first, ..)) = rest.first() {
            let chunk = (first - key.range.start) as usize / flat::CHUNK_SIZE;
            let start = chunk * flat::CHUNK_SIZE;
            let end = (start + flat::CHUNK_SIZE).min(key.range.len());
            let limit = key.range.start + end as u32;
            while let Some(&(k, _, rect)) = rest.first() {
                if k >= limit { break; }
                if !bounds.is_empty() {
                    bounds[(k - key.range.start) as usize] = rect;
                }
                rest = &rest[1..];
            }
            // 逐图元缓存用完的段只重算动过的块，最多 64 个图元。
            let rect = if bounds.is_empty() {
                let from = key.range.start as usize + start;
                layer.insts[from..limit as usize].iter().fold(EMPTY, |r, inst| {
                    union(r, flat::inst_rect(inst, &layer.nodes, &layer.clips, &layer.paints))
                })
            } else {
                bounds[start..end].iter().copied().fold(EMPTY, union)
            };
            update_chunk(key, leaves, parents, chunk, rect);
        }
    }

    /// 大段滚动不生成逐图元的移动记录。只更新相交块，保留其他段的索引和缓存。
    pub(super) fn refresh_range(&mut self, key: &mut FlatKey, usage: &FlatUse, range: std::ops::Range<u32>) {
        let a = range.start.max(key.range.start);
        let b = range.end.min(key.range.end);
        if a >= b { return; }
        let layer = usage.layer.borrow();
        let bounds = &mut self.flat_bounds[key.cached.clone()];
        let leaves = &mut self.flat_chunks[key.chunks.clone()];
        let parents = &mut self.parents[key.chunks.clone()];
        let first = (a - key.range.start) as usize / flat::CHUNK_SIZE;
        let last = (b - 1 - key.range.start) as usize / flat::CHUNK_SIZE;
        for chunk in first..=last {
            let start = chunk * flat::CHUNK_SIZE;
            let end = (start + flat::CHUNK_SIZE).min(key.range.len());
            let base = key.range.start as usize;
            let mut rect = EMPTY;
            for (i, inst) in layer.insts[base + start..base + end].iter().enumerate() {
                let r = flat::inst_rect(inst, &layer.nodes, &layer.clips, &layer.paints);
                if !bounds.is_empty() { bounds[start + i] = r; }
                rect = union(rect, r);
            }
            update_chunk(key, leaves, parents, chunk, rect);
        }
    }

    pub fn regions(&mut self) -> &mut Vec<Region> {
        &mut self.tiles.regions
    }

    /// 目标里的内容不作数了（换了目标、贴图集重来、图片放掉了）
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// 这一帧怎么画。记下这一帧的，下一帧接着对照
    pub fn plan(&mut self, now: &Now<'_>) -> Plan {
        let comparable = self.valid && self.clear == now.clear && self.size == now.size;
        // 目标不作数了（forget）的话上一帧的也没留着，重放的帧照样从场景里取
        let kept = now.same && self.valid;
        let fresh = if kept { std::mem::take(&mut self.items) } else { items(now.batches) };
        let mut plan = if comparable {
            let (d, first) = self.changed(now, &fresh);
            self.choose(now, &fresh, d, first)
        } else {
            (self.saved, self.calm) = (None, (usize::MAX, 0));
            Plan::WHOLE
        };
        let mut tiles = std::mem::take(&mut self.tiles);
        tiles.update(self, now, &fresh, &mut plan);
        self.tiles = tiles;
        self.items = fresh;
        if !kept {
            self.instances.clone_from(&now.scene.instances);
            self.blurred.clone_from(&now.scene.blurred);
        }
        self.nodes.clear();
        self.nodes.extend_from_slice(now.nodes);
        self.customs.clear();
        self.customs.extend(now.customs.iter().zip(&now.scene.customs).map(|(k, c)| (*k, c.draw.clone())));
        self.flats.clear();
        self.flats.extend_from_slice(now.flats);
        (self.clear, self.size, self.valid) = (now.clear, now.size, true);
        plan
    }

    /// d 变了、其中最靠前的是第 first 项：从哪里画起、重画哪一块
    fn choose(&mut self, now: &Now<'_>, fresh: &[Item], d: Rect, first: usize) -> Plan {
        // 存档里的变了就不作数了
        self.saved = self.saved.filter(|p| *p <= first);
        let start = self.saved.unwrap_or(0);
        let order: Vec<usize> = {
            let mut o = vec![usize::MAX; now.customs.len()];
            for (n, it) in fresh.iter().enumerate() {
                if let Item::Custom(i) = it
                    && let Some(slot) = o.get_mut(*i as usize)
                {
                    *slot = n;
                }
            }
            o
        };
        let whole = now.size[0] as f32 * now.size[1] as f32;
        let region = |from: usize| pixels(spread(d, now.customs, &order, from, now.size), now.size);
        let area = |[.., w, h]: [u32; 4]| w as f32 * h as f32;
        let got = region(start);
        if area(got) == 0.0 {
            return Plan { region: Some([0; 4]), start, save: None };
        }
        // 要是存到变了的那一项之前，每帧能少画多少
        let upto = self.calm.0.min(first);
        self.calm = if first < self.calm.0 { (first, 1) } else { (self.calm.0, self.calm.1 + 1) };
        let best = outside_pairs(now, fresh, upto);
        if best > start && area(got) - area(region(best)) > WORTH * whole {
            if self.calm.1 >= CALM {
                (self.saved, self.calm) = (Some(best), (usize::MAX, 0));
                return Plan { save: Some(best), ..Plan::WHOLE };
            }
        } else {
            self.calm = (usize::MAX, 0);
        }
        Plan { region: (area(got) < FULL_AT * whole).then_some(got), start, save: None }
    }

    /// 与上一帧对照：变了的范围，与其中最靠前的是第几项（都没变为 usize::MAX）。fresh 为这一帧的各项
    fn changed(&self, now: &Now<'_>, fresh: &[Item]) -> (Rect, usize) {
        let (mut d, mut first) = (EMPTY, usize::MAX);
        let same_custom = |old: usize, new: usize| match (self.customs.get(old), now.customs.get(new), now.scene.customs.get(new)) {
            (Some((k, was)), Some(key), Some(c)) => k == key && c.draw.unchanged(&**was, now.at.saturating_duration_since(c.born).as_secs_f64()),
            _ => false,
        };
        let mut matched = (fresh.len(), 0);
        if !now.same {
            let eq = |a: &Item, b: &Item| match (a, b) {
                (Item::Instance(i, x), Item::Instance(j, y)) => {
                    x == y && bytemuck::bytes_of(&self.instances[*i as usize]) == bytemuck::bytes_of(&now.scene.instances[*j as usize])
                }
                (Item::Blur(i), Item::Blur(j)) => same_blur(&self.blurred[*i as usize], &now.scene.blurred[*j as usize]),
                (Item::Custom(i), Item::Custom(j)) => same_custom(*i as usize, *j as usize),
                // 层里的内容变没变另看（下面）
                (Item::Flat(i), Item::Flat(j)) => match (self.flats.get(*i as usize), now.flats.get(*j as usize)) {
                    (Some(a), Some(b)) => (a.layer, a.aux, a.outer) == (b.layer, b.aux, b.outer) && (a.range == b.range
                        // 整层仍在同一绘制位置时，图元增删的范围由层内差分给出。
                        || a.full_layer && b.full_layer && now.tables.is_some()
                        // 分段因前面增删整体平移时，未改动的后段直接匹配。
                        || now.tables.is_some_and(|t| t.shifted_match(b.layer, &a.range, &b.range))),
                    _ => false,
                },
                _ => false,
            };
            let old = &self.items;
            let n = old.len().min(fresh.len());
            let head = old.iter().zip(fresh).take_while(|(a, b)| eq(a, b)).count();
            let tail = old.iter().rev().zip(fresh.iter().rev()).take(n - head).take_while(|(a, b)| eq(a, b)).count();
            matched = (head, tail);
            if head < old.len().max(fresh.len()) {
                first = head;
            }
            for it in &old[head..old.len() - tail] {
                d = union(d, self.rect(it));
            }
            for it in &fresh[head..fresh.len() - tail] {
                d = union(d, now.rect(it));
            }
        }
        // 已经铺满窗口了：再往后看也是整个重画
        let [w, h] = now.size.map(|v| v as f32);
        let whole = |d: Rect| d[0] <= 0.0 && d[1] <= 0.0 && d[2] >= w && d[3] >= h;
        // 没换、但所在的层变了的；重放的帧里自己在变的
        let moved = |n: u32| n != 0 && self.nodes.get(n as usize) != now.nodes.get(n as usize);
        for (n, it) in fresh.iter().enumerate() {
            let was = match it {
                Item::Instance(i, _) => {
                    let inst = &now.scene.instances[*i as usize];
                    moved(inst.node).then(|| instance_rect(inst, &self.nodes))
                }
                Item::Blur(i) => {
                    let b = &now.scene.blurred[*i as usize];
                    moved(b.node).then(|| blur_rect(b, &self.nodes))
                }
                Item::Custom(i) => {
                    let i = *i as usize;
                    (now.same && !same_custom(i, i)).then(|| self.customs.get(i).map_or(EMPTY, |(k, _)| k.rect()))
                }
                Item::Flat(i) => {
                    let Some(f) = now.flats.get(*i as usize) else { continue };
                    if moved(f.outer) {
                        // 前后缀的 Flat 索引可以不同。中间未匹配的旧项上面已经并入。
                        let old = if now.same {
                            self.flats.get(*i as usize)
                        } else if n < matched.0 || n >= fresh.len() - matched.1 {
                            let pos = if n < matched.0 { n } else { self.items.len() - (fresh.len() - n) };
                            match self.items[pos] {
                                Item::Flat(j) => self.flats.get(j as usize),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        Some(old.map_or(EMPTY, |was| beyond(was.whole, was.outer, &self.nodes)))
                    } else {
                        let (was, is) = now.tables.map_or((EMPTY, EMPTY), |t| t.changed_in(f.layer, f.range.clone()));
                        let (was, is) = (beyond(was, f.outer, &self.nodes), beyond(is, f.outer, now.nodes));
                        if !empty(was) || !empty(is) {
                            d = union(d, union(was, is));
                            first = first.min(n);
                            if whole(d) {
                                break;
                            }
                        }
                        None
                    }
                }
            };
            if let Some(was) = was {
                d = union(d, union(was, now.rect(it)));
                first = first.min(n);
                if whole(d) {
                    break;
                }
            }
        }
        (d, first)
    }

    /// 上一帧的一项画到的范围
    fn rect(&self, it: &Item) -> Rect {
        match it {
            Item::Instance(i, _) => instance_rect(&self.instances[*i as usize], &self.nodes),
            Item::Blur(i) => blur_rect(&self.blurred[*i as usize], &self.nodes),
            Item::Custom(i) => self.customs.get(*i as usize).map_or(EMPTY, |(k, _)| k.rect()),
            Item::Flat(i) => self.flats.get(*i as usize).map_or(EMPTY, |f| beyond(f.whole, f.outer, &self.nodes)),
        }
    }
}

/// 排在第 from 项之后、碰到变了的范围的、读背景的自定义绘制整块重来，直到不再扩大。order 为各自定义绘制是第几项
fn spread(mut d: Rect, customs: &[CustomKey], order: &[usize], from: usize, size: [u32; 2]) -> Rect {
    let pane = [0.0, 0.0, size[0] as f32, size[1] as f32];
    loop {
        let before = d;
        for (c, _) in customs.iter().zip(order).filter(|(c, n)| c.backdrop && **n >= from && **n != usize::MAX) {
            let r = intersect(c.rect(), pane);
            if !empty(intersect(r, d)) {
                d = union(d, [r[0] - 1.0, r[1] - 1.0, r[2] + 1.0, r[3] + 1.0]);
            }
        }
        if d == before {
            return intersect(d, pane);
        }
    }
}

/// 对齐到像素
fn pixels(d: Rect, [w, h]: [u32; 2]) -> [u32; 4] {
    if empty(d) {
        return [0; 4];
    }
    let (x0, y0) = (d[0].floor() as u32, d[1].floor() as u32);
    let (x1, y1) = ((d[2].ceil() as u32).min(w), (d[3].ceil() as u32).min(h));
    [x0, y0, x1 - x0, y1 - y0]
}

/// 第 at 项或它之前、不在成对的自定义绘制（见 CustomDraw::pairs）中间的地方
fn outside_pairs(now: &Now<'_>, fresh: &[Item], at: usize) -> usize {
    let (mut depth, mut open) = (0, 0);
    for (n, it) in fresh.iter().enumerate().take(at) {
        let Item::Custom(i) = it else { continue };
        let step = now.scene.customs.get(*i as usize).map_or(0, |c| c.draw.pairs());
        if depth == 0 && step > 0 {
            open = n;
        }
        depth = (depth + step).max(0);
    }
    if depth > 0 { open } else { at.min(fresh.len()) }
}

/// 重画 r（x、y、宽、高）时，scene 的这一批实例里要画哪一段：掐掉头尾碰不到它的
pub(super) fn touching(scene: &Scene, range: std::ops::Range<u32>, nodes: &[NodeGpu], r: [u32; 4]) -> std::ops::Range<u32> {
    let r = rect_f32(r);
    let hit = |i: &u32| !empty(intersect(instance_rect(&scene.instances[*i as usize], nodes), r));
    match range.clone().find(|i| hit(i)) {
        None => range.start..range.start,
        Some(a) => a..range.rev().find(|i| hit(i)).map_or(a, |b| b + 1),
    }
}

impl Painted {
    /// 重画 r（x、y、宽、高）时，平表界面的这一段里要画哪一段
    pub fn touching_flat(&self, index: usize, u: &FlatUse, nodes: &[NodeGpu], r: [u32; 4]) -> std::ops::Range<u32> {
        let l = u.layer.borrow();
        let [dx, dy] = nodes.get(l.outer() as usize).filter(|_| l.outer() != 0).map_or([0.0; 2], NodeGpu::offset);
        let [x0, y0, x1, y1] = rect_f32(r);
        let local = [x0 - dx, y0 - dy, x1 - dx, y1 - dy];
        if let Some(rects) = self.flats.get(index).and_then(|f| f.bounds(&self.flat_bounds)) {
            let hit = |&rect: &Rect| !empty(intersect(rect, local));
            let Some(first) = rects.iter().position(hit) else { return u.range.start..u.range.start };
            let last = rects.iter().rposition(hit).unwrap_or(first);
            return u.range.start + first as u32..u.range.start + last as u32 + 1;
        }
        flat::touching(&l, u.range.clone(), local)
    }

    /// 重画 r（x、y、宽、高）时，平表界面的这一段里要画哪些子段（按 CHUNK_SIZE 跳过中间不相交的块）
    pub fn touching_flat_ranges(&self, index: usize, u: &FlatUse, nodes: &[NodeGpu], r: [u32; 4], out: &mut Vec<std::ops::Range<u32>>) {
        out.clear();
        let l = u.layer.borrow();
        let [dx, dy] = nodes.get(l.outer() as usize).filter(|_| l.outer() != 0).map_or([0.0; 2], NodeGpu::offset);
        let [x0, y0, x1, y1] = rect_f32(r);
        let local = [x0 - dx, y0 - dy, x1 - dx, y1 - dy];
        let key = self.flats.get(index).filter(|f| f.layer == l.id && f.range == u.range);
        if let Some(f) = key {
            if empty(intersect(f.whole, local)) {
                return;
            }
            let rects = f.bounds(&self.flat_bounds);
            let push_range = |out: &mut Vec<std::ops::Range<u32>>, range: std::ops::Range<u32>| {
                if range.is_empty() {
                    return;
                }
                if let Some(prev) = out.last_mut()
                    && prev.end == range.start
                {
                    prev.end = range.end;
                } else {
                    out.push(range);
                }
            };
            if !f.chunks.is_empty() {
                let len = u.range.len();
                for (c_idx, &chunk_rect) in self.flat_chunks[f.chunks.clone()].iter().enumerate() {
                    if empty(intersect(chunk_rect, local)) {
                        continue;
                    }
                    let c_start = c_idx * flat::CHUNK_SIZE;
                    let c_end = (c_start + flat::CHUNK_SIZE).min(len);
                    let sub = if let Some(rects) = rects {
                        let hit = |&rect: &Rect| !empty(intersect(rect, local));
                        let slice = &rects[c_start..c_end];
                        match slice.iter().position(hit) {
                            None => u.range.start..u.range.start,
                            Some(first) => {
                                let last = slice.iter().rposition(hit).unwrap_or(first);
                                u.range.start + (c_start + first) as u32..u.range.start + (c_start + last + 1) as u32
                            }
                        }
                    } else {
                        flat::touching(&l, (u.range.start + c_start as u32)..(u.range.start + c_end as u32), local)
                    };
                    push_range(out, sub);
                }
                return;
            }
            if let Some(rects) = rects {
                let hit = |&rect: &Rect| !empty(intersect(rect, local));
                if let Some(first) = rects.iter().position(hit) {
                    let last = rects.iter().rposition(hit).unwrap_or(first);
                    out.push(u.range.start + first as u32..u.range.start + last as u32 + 1);
                }
                return;
            }
        }
        let sub = flat::touching(&l, u.range.clone(), local);
        if !sub.is_empty() {
            out.push(sub);
        }
    }
}

/// 这几个模糊精灵里有碰得到 r 的
pub(super) fn touches_blurred(scene: &Scene, mut range: std::ops::Range<u32>, nodes: &[NodeGpu], r: [u32; 4]) -> bool {
    let r = rect_f32(r);
    range.any(|i| !empty(intersect(blur_rect(&scene.blurred[i as usize], nodes), r)))
}

/// 两个整数矩形（x、y、宽、高）相交的部分
pub(super) fn overlap(a: [u32; 4], b: [u32; 4]) -> Option<[u32; 4]> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then(|| [x0, y0, x1 - x0, y1 - y0])
}

fn rect_f32([x, y, w, h]: [u32; 4]) -> Rect {
    [x as f32, y as f32, (x + w) as f32, (y + h) as f32]
}

#[cfg(test)]
mod tests {
    use bytemuck::Zeroable;

    use super::*;
    use crate::scene::CustomItem;

    const SIZE: [u32; 2] = [800, 600];
    const CLEAR: [f32; 4] = [1.0; 4];

    fn quad(x: f32, y: f32, w: f32, h: f32, red: f32) -> Instance {
        Instance { bounds: [x, y, w, h], clip: [0.0, 0.0, 800.0, 600.0], color: [red, 0.0, 0.0, 1.0], ..Instance::zeroed() }
    }

    fn scene(quads: &[Instance]) -> Scene {
        let mut s = Scene::default();
        for q in quads {
            s.push(*q, AuxTexture::None);
        }
        s
    }

    struct Fake {
        steady: bool,
    }

    impl CustomDraw for Fake {
        fn draw(&self, _cx: &mut crate::renderer::DrawContext<'_, '_>) {}

        fn unchanged(&self, last: &dyn CustomDraw, _elapsed: f64) -> bool {
            crate::renderer::same_kind::<Fake>(last).is_some_and(|l| l.steady && self.steady)
        }
    }

    fn custom(s: &mut Scene, steady: bool) {
        s.push_custom(CustomItem { draw: Arc::new(Fake { steady }), bounds: Default::default(), clip: Default::default(), opacity: 1.0, node: 0, born: Instant::now() });
    }

    fn go(p: &mut Painted, s: &Scene, nodes: &[NodeGpu], customs: &[CustomKey], same: bool) -> Plan {
        p.plan(&Now { scene: s, batches: &visible(s, None), nodes, customs, flats: &[], tables: None, at: Instant::now(), clear: CLEAR, size: SIZE, same })
    }

    fn step(p: &mut Painted, s: &Scene, nodes: &[NodeGpu], customs: &[CustomKey], same: bool) -> Option<[u32; 4]> {
        go(p, s, nodes, customs, same).region
    }

    #[test]
    fn only_the_changed_quad_is_redrawn() {
        let mut p = Painted::default();
        let root = [NodeGpu::ROOT];
        let a = [quad(0.0, 0.0, 800.0, 600.0, 0.0), quad(100.0, 100.0, 20.0, 10.0, 0.2), quad(300.0, 300.0, 5.0, 5.0, 0.3)];
        assert_eq!(step(&mut p, &scene(&a), &root, &[], false), None, "头一帧整个画");
        assert_eq!(step(&mut p, &scene(&a), &root, &[], false), Some([0; 4]), "一模一样：什么也不用画");
        let mut b = a;
        b[1].color[0] = 0.9;
        assert_eq!(step(&mut p, &scene(&b), &root, &[], false), Some([98, 98, 24, 14]));
        // 去掉一个、再加回来：它原来的地方要重画
        assert_eq!(step(&mut p, &scene(&[b[0], b[2]]), &root, &[], false), Some([98, 98, 24, 14]));
        assert_eq!(step(&mut p, &scene(&b), &root, &[], false), Some([98, 98, 24, 14]));
        // 挪开：新旧两处都要
        b[2].bounds[0] = 310.0;
        assert_eq!(step(&mut p, &scene(&b), &root, &[], false), Some([298, 298, 19, 9]));
    }

    #[test]
    fn moving_and_shrinking_flat_clears_old_extent() {
        let mut p = Painted::default();
        let mut scene = Scene::default();
        scene.batches.push(Batch::Flat { index: 0 });
        let mut step = |dx, right| {
            let key = FlatKey { layer: 42, range: 0..1, full_layer: true, aux: AuxTexture::None, outer: 1, whole: [10., 10., right, 30.], cached: 0..0, chunks: 0..0 };
            let nodes = [NodeGpu::ROOT, NodeGpu { pose: [dx, 0., 1., 0.], ..NodeGpu::ROOT }];
            p.plan(&Now { scene: &scene, batches: &scene.batches, nodes: &nodes, customs: &[], flats: &[key], tables: None, at: Instant::now(), clear: CLEAR, size: SIZE, same: false }).region
        };
        step(0., 110.);
        assert_eq!(step(10., 50.), Some([10, 10, 100, 20]));
    }

    #[test]
    fn a_moving_layer_damages_where_it_was_and_where_it_is() {
        let mut p = Painted::default();
        let mut s = scene(&[quad(0.0, 0.0, 800.0, 600.0, 0.0)]);
        s.node = 1;
        s.push(quad(100.0, 100.0, 20.0, 10.0, 0.2), AuxTexture::None);
        let at = |dx: f32| [NodeGpu::ROOT, NodeGpu { pose: [dx, 0.0, 1.0, 0.0], ..NodeGpu::ROOT }];
        step(&mut p, &s, &at(0.0), &[], false);
        assert_eq!(step(&mut p, &s, &at(50.0), &[], true), Some([98, 98, 74, 14]));
        assert_eq!(step(&mut p, &s, &at(50.0), &[], true), Some([0; 4]));
    }

    /// 读背景的：碰到变了的地方整块重来；没碰到、自己又没变的不动；自己在变的每帧都画
    #[test]
    fn backdrops_grow_the_damage() {
        let mut p = Painted::default();
        let root = [NodeGpu::ROOT];
        let key = |y: f32| CustomKey { bounds: [0.0, y, 400.0, y + 100.0], clip: [0.0, 0.0, 800.0, 600.0], opacity: 1.0, shift: [0.0; 2], backdrop: true };
        let scene_of = |red: f32, steady: bool| {
            let mut s = scene(&[quad(0.0, 0.0, 800.0, 600.0, 0.0), quad(100.0, 95.0, 20.0, 10.0, red)]);
            custom(&mut s, steady);
            s
        };
        let (s, t) = (scene_of(0.2, true), scene_of(0.9, true));
        let c = [key(100.0)];
        step(&mut p, &s, &root, &c, false);
        assert_eq!(step(&mut p, &s, &root, &c, true), Some([0; 4]));
        assert_eq!(step(&mut p, &scene_of(0.2, true), &root, &c, false), Some([0; 4]), "换了一个一样的");
        assert_eq!(step(&mut p, &t, &root, &c, false), Some([0, 93, 401, 108]), "露出一截的方块连同整块毛玻璃");
        let far = [key(300.0)];
        step(&mut p, &t, &root, &far, false);
        step(&mut p, &s, &root, &far, false);
        assert_eq!(step(&mut p, &t, &root, &far, false), Some([98, 93, 24, 14]), "碰不到的不动");
        let live = scene_of(0.9, false);
        assert_eq!(step(&mut p, &live, &root, &far, false), Some([0, 299, 401, 102]), "换成在变的");
        assert_eq!(step(&mut p, &live, &root, &far, true), Some([0, 299, 401, 102]), "自己在变");
    }

    /// 被遮挡物盖住的变了也不相干
    #[test]
    fn covered_items_do_not_matter() {
        let mut p = Painted::default();
        let root = [NodeGpu::ROOT];
        let mut go = |red: f32| {
            let s = scene(&[quad(10.0, 10.0, 20.0, 20.0, red), quad(0.0, 0.0, 800.0, 600.0, 0.0), quad(300.0, 300.0, 5.0, 5.0, 0.3)]);
            let from = Some(Occluder { batch: 0, instance: 2, clear: Some([0.0; 3]) });
            p.plan(&Now { scene: &s, batches: &visible(&s, from), nodes: &root, customs: &[], flats: &[], tables: None, at: Instant::now(), clear: CLEAR, size: SIZE, same: false })
        };
        go(0.1);
        assert!(go(0.9).nothing());
    }

    #[test]
    fn big_changes_and_new_targets_redraw_everything() {
        let mut p = Painted::default();
        let root = [NodeGpu::ROOT];
        step(&mut p, &scene(&[quad(0.0, 0.0, 800.0, 600.0, 0.0)]), &root, &[], false);
        let s = scene(&[quad(0.0, 0.0, 800.0, 600.0, 0.5)]);
        assert_eq!(step(&mut p, &s, &root, &[], false), None, "盖满窗口的变了");
        p.forget();
        assert_eq!(step(&mut p, &s, &root, &[], false), None);
        let now = Now { scene: &s, batches: &s.batches, nodes: &root, customs: &[], flats: &[], tables: None, at: Instant::now(), clear: CLEAR, size: [400, 300], same: false };
        assert_eq!(p.plan(&now), Plan::WHOLE, "换了尺寸");
    }

    /// 只画碰得到的那一段
    #[test]
    fn cached_ranges_match_direct_culling_and_fallback() {
        use crate::flat::{flat_kind, FlatInst, FlatLayer, FlatNode};
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut layer = FlatLayer::default();
        layer.nodes[0].rect[0] = 1.0;
        layer.clips[0].rect = [0.0, 0.0, 800.0, 600.0];
        for i in 0..16 {
            layer.nodes.push(FlatNode { rect: [i as f32 * 30.0, 30.0, 18.0, 25.0], ..FlatNode::zeroed() });
            layer.insts.push(FlatInst::cover(i + 1, flat_kind::BOX, 0));
        }
        let u = FlatUse { layer: Rc::new(RefCell::new(layer)), aux: AuxTexture::None, range: 2..14 };
        let mut shifted = NodeGpu::ROOT;
        shifted.pose[0] = 12.5;
        let nodes = [NodeGpu::ROOT, shifted];
        let mut painted = Painted::default();
        for prefix in [10, 4096] {
            painted.flat_bounds.resize(prefix, EMPTY);
            painted.flat_chunks.clear();
            let key = FlatKey::of(&u, &mut painted.flat_bounds, &mut painted.flat_chunks);
            assert_eq!(key.bounds(&painted.flat_bounds).is_some(), prefix == 10);
            painted.flats = vec![key];
            for x in (0..500).step_by(7) {
                let r = [x, 25, 43, 35];
                let local = [x as f32 - 12.5, 25.0, x as f32 + 30.5, 60.0];
                let direct = flat::touching(&u.layer.borrow(), u.range.clone(), local);
                assert_eq!(painted.touching_flat(0, &u, &nodes, r), direct);
            }
        }
    }

    #[test]
    fn large_flat_layer_skips_untouched_middle_chunks() {
        use crate::flat::{flat_kind, FlatInst, FlatLayer, FlatNode};
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut layer = FlatLayer::default();
        layer.nodes[0].rect[0] = 1.0;
        layer.clips[0].rect = [0.0, 0.0, 800.0, 600.0];
        // 0: 命中左上角的背景/卡片；1..2000: 在下方远离脏区；2000: 命中左上角的光标
        layer.nodes.push(FlatNode { rect: [10.0, 10.0, 20.0, 20.0], ..FlatNode::zeroed() });
        layer.insts.push(FlatInst::cover(1, flat_kind::BOX, 0));
        for i in 1..2000u32 {
            layer.nodes.push(FlatNode { rect: [10.0, 400.0 + (i % 10) as f32, 20.0, 10.0], ..FlatNode::zeroed() });
            layer.insts.push(FlatInst::cover(i + 1, flat_kind::BOX, 0));
        }
        layer.nodes.push(FlatNode { rect: [15.0, 12.0, 2.0, 16.0], ..FlatNode::zeroed() });
        layer.insts.push(FlatInst::cover(2001, flat_kind::BOX, 0));

        let u = FlatUse { layer: Rc::new(RefCell::new(layer)), aux: AuxTexture::None, range: 0..2001 };
        let mut painted = Painted::default();
        let key = FlatKey::of(&u, &mut painted.flat_bounds, &mut painted.flat_chunks);
        assert_eq!(key.whole, [8.0, 8.0, 32.0, 421.0]);
        assert!(!key.chunks.is_empty());
        painted.flats = vec![key];

        let mut out = Vec::new();
        painted.touching_flat_ranges(0, &u, &[NodeGpu::ROOT], [10, 10, 15, 20], &mut out);
        assert_eq!(out, vec![0..1, 2000..2001]);

        painted.touching_flat_ranges(0, &u, &[NodeGpu::ROOT], [700, 500, 20, 20], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn culling_trims_both_ends() {
        let s = scene(&[quad(0.0, 0.0, 10.0, 10.0, 0.0), quad(100.0, 0.0, 10.0, 10.0, 0.0), quad(400.0, 0.0, 10.0, 10.0, 0.0), quad(120.0, 0.0, 10.0, 10.0, 0.0), quad(700.0, 0.0, 10.0, 10.0, 0.0)]);
        assert_eq!(touching(&s, 0..5, &[NodeGpu::ROOT], [90, 0, 50, 10]), 1..4);
        assert!(touching(&s, 0..5, &[NodeGpu::ROOT], [500, 100, 50, 10]).is_empty());
    }

    /// 玻璃铺满窗口、只有盖在它上面的一小块在变：连着几帧之后存档，之后只重画那一小块；底下的变了存档作废
    #[test]
    fn a_calm_start_is_saved_and_reused() {
        let mut p = Painted::default();
        let root = [NodeGpu::ROOT];
        let c = [CustomKey { bounds: [0.0, 0.0, 800.0, 600.0], clip: [0.0, 0.0, 800.0, 600.0], opacity: 1.0, shift: [0.0; 2], backdrop: true }];
        let of = |under: f32, over: f32| {
            let mut s = scene(&[quad(0.0, 0.0, 800.0, 600.0, under)]);
            custom(&mut s, true);
            s.push(quad(100.0, 100.0, 20.0, 10.0, over), AuxTexture::None);
            s
        };
        let mut k = 0.0;
        let mut blink = |p: &mut Painted, under: f32| {
            k += 0.01;
            go(p, &of(under, k), &root, &c, false)
        };
        blink(&mut p, 0.5);
        for _ in 1..CALM {
            assert_eq!(blink(&mut p, 0.5), Plan::WHOLE, "玻璃底下盖住了，整块重来");
        }
        assert_eq!(blink(&mut p, 0.5), Plan { save: Some(2), ..Plan::WHOLE });
        for _ in 0..3 {
            assert_eq!(blink(&mut p, 0.5), Plan { region: Some([98, 98, 24, 14]), start: 2, save: None });
        }
        assert_eq!(blink(&mut p, 0.6), Plan::WHOLE, "存档里的变了");
        assert_eq!(blink(&mut p, 0.6), Plan::WHOLE);
    }

    /// 存档不落在成对的自定义绘制中间
    #[test]
    fn a_pair_is_never_split() {
        struct Half(i32);
        impl CustomDraw for Half {
            fn draw(&self, _cx: &mut crate::renderer::DrawContext<'_, '_>) {}
            fn pairs(&self) -> i32 {
                self.0
            }
        }
        let mut s = scene(&[quad(0.0, 0.0, 8.0, 6.0, 0.0)]);
        let half = |s: &mut Scene, k| s.push_custom(CustomItem { draw: Arc::new(Half(k)), bounds: Default::default(), clip: Default::default(), opacity: 1.0, node: 0, born: Instant::now() });
        half(&mut s, 1);
        s.push(quad(0.0, 0.0, 8.0, 6.0, 0.0), AuxTexture::None);
        half(&mut s, -1);
        s.push(quad(0.0, 0.0, 8.0, 6.0, 0.0), AuxTexture::None);
        let now = Now { scene: &s, batches: &s.batches, nodes: &[], customs: &[], flats: &[], tables: None, at: Instant::now(), clear: CLEAR, size: SIZE, same: false };
        let fresh = items(&s.batches);
        assert_eq!([1, 2, 3, 4].map(|at| outside_pairs(&now, &fresh, at)), [1, 1, 1, 4]);
    }

    #[test]
    fn batches_split_at_an_item() {
        let mut s = scene(&[quad(0.0, 0.0, 1.0, 1.0, 0.0); 3]);
        custom(&mut s, true);
        s.push(quad(0.0, 0.0, 1.0, 1.0, 0.0), AuxTexture::None);
        let starts = |at: usize| {
            let mut b = s.batches.clone();
            let n = split(&mut b, at);
            (n, b.len(), b.iter().take(n).map(batch_len).sum::<usize>())
        };
        assert_eq!(starts(0), (0, 3, 0));
        assert_eq!(starts(2), (1, 4, 2));
        assert_eq!(starts(3), (1, 3, 3));
        assert_eq!(starts(4), (2, 3, 4));
        assert_eq!(starts(5), (3, 3, 5));
    }
}
