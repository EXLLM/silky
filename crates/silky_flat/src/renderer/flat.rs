//! 平表界面（见 crate::flat）放上显卡：图元一份顶点缓冲，节点、裁切、外观各一张数据贴图（GL、手机的顶点着色器读不了存储缓冲），
//! 着色器是 shaders.wgsl 的 vs_flat，片元与别的图元同一个。
//!
//! 每层留一份上次传上去的内容。改过哪几条由层自己记着（见 Dirt）：只传这几条，画面上变了的范围也只看它们（见 damage.rs）；
//! 图元重排过的那些帧整个比一遍

use bytemuck::Pod;
use silky_shader::Hot;

use crate::fast_hash::FastMap;
use crate::flat::{flat_kind, FlatClip, FlatInst, FlatLayer, FlatNode, FlatPaint, HEAD, NODE_PAINT};

use super::damage::{empty, intersect, union, Rect, EMPTY};

/// 一张表：若干条记录排成贴图的行，每条占 size_of::<T>() / 16 个纹素
struct Table<T> {
    per_row: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// 上次传上去的
    copy: Vec<T>,
}

/// 各张表一行几条（与 shaders.wgsl 一致）
const NODES_PER_ROW: u32 = 256;
const CLIPS_PER_ROW: u32 = 256;
const PAINTS_PER_ROW: u32 = 128;

impl<T: Pod + PartialEq> Table<T> {
    const TEXELS: u32 = (size_of::<T>() / 16) as u32;

    fn new(device: &wgpu::Device, label: &str, per_row: u32, rows: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: per_row * Self::TEXELS, height: rows, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self { per_row, texture, view, copy: Vec::new() }
    }

    /// 装得下 n 条：装不下的换一张大的，返回换没换（要重新绑）
    fn fit(&mut self, device: &wgpu::Device, label: &str, n: usize) -> bool {
        let rows = (n as u32).div_ceil(self.per_row).max(1);
        let grew = rows > self.texture.height();
        if grew {
            *self = Self::new(device, label, self.per_row, rows.next_power_of_two());
        }
        grew
    }

    /// 整个比一遍，把不一样的那一段传上去，返回贴图换没换
    fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, label: &str, now: &[T]) -> bool {
        let grew = self.fit(device, label, now.len());
        let mut any = false;
        for_each_diff_span(&self.copy, now, 32, |a, b| {
            self.send(queue, now, a, b);
            any = true;
        });
        if any || self.copy.len() != now.len() {
            self.copy.clear();
            self.copy.extend_from_slice(now);
        }
        grew
    }

    /// 只传改过的几条（下标，从小到大）与后来添上的，返回贴图换没换
    fn patch(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, label: &str, now: &[T], dirty: impl Iterator<Item = usize>) -> bool {
        if self.fit(device, label, now.len()) {
            self.sync(device, queue, label, now);
            return true;
        }
        let was = self.copy.len();
        if now.len() < was {
            return self.sync(device, queue, label, now);
        }
        self.copy.extend_from_slice(&now[was..]);
        // 攒成一行里的一段、或连着的几行，一次传一块
        let per = self.per_row as usize;
        let mut run: Option<(usize, usize)> = None;
        for i in dirty.filter(|i| *i < was).chain(was..now.len()) {
            if i < was {
                if self.copy[i] == now[i] {
                    continue;
                }
                self.copy[i] = now[i];
            }
            run = Some(match run {
                Some((a, b)) if i / per <= (b - 1) / per + 1 => (a, b.max(i + 1)),
                Some((a, b)) => {
                    self.send(queue, now, a, b);
                    (i, i + 1)
                }
                None => (i, i + 1),
            });
        }
        if let Some((a, b)) = run {
            self.send(queue, now, a, b);
        }
        false
    }

    /// 第 a 到 b 条传上去：在一行里的只传这一段，跨行的传整行
    fn send(&self, queue: &wgpu::Queue, now: &[T], a: usize, b: usize) {
        if b <= a {
            return;
        }
        let per = self.per_row as usize;
        let part = |r: usize, rows: usize, x0: usize, x1: usize| {
            let from = r * per + x0;
            let to = (from + if rows > 1 { rows * per } else { x1 - x0 }).min(now.len());
            super::profile::flat_upload((to - from) * size_of::<T>());
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: x0 as u32 * Self::TEXELS, y: r as u32, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&now[from..to]),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some((x1 - x0) as u32 * Self::TEXELS * 16), rows_per_image: None },
                wgpu::Extent3d { width: (x1 - x0) as u32 * Self::TEXELS, height: rows as u32, depth_or_array_layers: 1 },
            );
        };
        let (r0, r1) = (a / per, (b - 1) / per);
        if r0 == r1 {
            part(r0, 1, a % per, (b - 1) % per + 1);
            return;
        }
        // 只跨过一条行界且改动很少时，分两次写，避免为两个相邻节点上传两整行。
        if r1 == r0 + 1 && b - a <= per / 4 {
            part(r0, 1, a % per, per);
            part(r1, 1, 0, (b - 1) % per + 1);
            return;
        }
        // 最后一行可能不满：整行的一块传，它另传
        let whole = if now.len() >= (r1 + 1) * per { r1 + 1 } else { r1 };
        part(r0, whole - r0, 0, per);
        if whole == r1 {
            part(r1, 1, 0, (b - 1) % per + 1);
        }
    }
}

/// 相邻或重叠的图元只传一次，分开的区间仍各自比较、上传。
fn merge_inst_ranges(ranges: &mut Vec<[u32; 2]>) {
    ranges.sort_unstable();
    ranges.dedup_by(|next, prev| {
        if next[0] > prev[1] {
            return false;
        }
        prev[1] = prev[1].max(next[1]);
        true
    });
}

/// 两份里不一样的各段（跳过至少 `min_gap` 个连续相同的元素，避免首尾各改一处时上传整表）
fn for_each_diff_span<T: PartialEq>(was: &[T], now: &[T], min_gap: usize, mut f: impl FnMut(usize, usize)) {
    let common = was.len().min(now.len());
    let mut i = 0usize;
    while i < common {
        if was[i] == now[i] {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1;
        let mut same_run = 0usize;
        i += 1;
        while i < common {
            if was[i] == now[i] {
                same_run += 1;
                if same_run >= min_gap {
                    break;
                }
            } else {
                same_run = 0;
                end = i + 1;
            }
            i += 1;
        }
        if end == common && now.len() > was.len() {
            f(start, now.len());
            return;
        }
        f(start, end);
    }
    if now.len() > was.len() {
        f(common, now.len());
    }
}

struct Gpu {
    buffer: Option<wgpu::Buffer>,
    insts: Vec<FlatInst>,
    nodes: Table<FlatNode>,
    clips: Table<FlatClip>,
    paints: Table<FlatPaint>,
    group: wgpu::BindGroup,
    /// 这一帧变了的范围：变之前的、变之后的（这一层静止时的窗口坐标）。没变的是空的
    changed: (Rect, Rect),
    head_changed: bool,
    rebuild_bounds: bool,
    dirty_span_end: u32,
    len_delta: i64,
    dirty_runs: Vec<(std::ops::Range<u32>, Rect, Rect)>,
    moved_insts: Vec<(u32, Rect, Rect)>,
    /// 这一帧传过了
    frame: u64,
}

/// 各层在显卡上的样子
pub(super) struct FlatCache {
    layout: wgpu::BindGroupLayout,
    pipeline: Hot<wgpu::RenderPipeline>,
    layers: FastMap<u64, Gpu>,
    pub(super) dirty: bool,
    #[cfg(test)]
    pub(super) force_rebuild: bool,
}

/// 读三张表的绑定：顶点着色器用 textureLoad 取
fn table_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("flat_layout"), entries: &[entry(0), entry(1), entry(2)] })
}

fn pipeline(device: &wgpu::Device, layouts: [&wgpu::BindGroupLayout; 4], format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = super::SHADERS.module(device, "silky_shaders");
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("flat_pipeline_layout"),
        bind_group_layouts: &layouts.map(Some),
        immediate_size: 0,
    });
    let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Uint16x4, 2 => Uint32, 3 => Uint32];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("flat"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_flat"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<FlatInst>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attrs,
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl FlatCache {
    pub fn new(device: &wgpu::Device, [globals, atlas, aux]: [&wgpu::BindGroupLayout; 3], format: wgpu::TextureFormat) -> Self {
        let layout = table_layout(device);
        let pipeline = Hot::new(device, || pipeline(device, [globals, atlas, aux, &layout], format));
        Self {
            layout, pipeline, dirty: true, layers: FastMap::default(),
            #[cfg(test)]
            force_rebuild: false,
        }
    }

    pub fn refresh(&mut self, device: &wgpu::Device, [globals, atlas, aux]: [&wgpu::BindGroupLayout; 3], format: wgpu::TextureFormat) {
        let layout = &self.layout;
        self.pipeline.refresh(device, || pipeline(device, [globals, atlas, aux, layout], format));
    }

    pub fn trim(&mut self) {
        self.layers.clear();
    }

    pub fn pipeline(&self) -> &wgpu::RenderPipeline {
        &self.pipeline
    }

    /// 这一层的图元缓冲与三张表的绑定
    pub fn bound(&self, id: u64) -> Option<(&wgpu::Buffer, &wgpu::BindGroup)> {
        let g = self.layers.get(&id)?;
        Some((g.buffer.as_ref()?, &g.group))
    }

    pub(super) fn update_bounds(&self, painted: &mut super::damage::Painted, key: &mut super::damage::FlatKey, usage: &crate::scene::FlatUse) {
        let g = &self.layers[&usage.layer.borrow().id];
        if g.rebuild_bounds {
            painted.refresh_range(key, usage, usage.range.clone());
            return;
        }
        let moves = &g.moved_insts;
        let start = moves.partition_point(|m| m.0 < usage.range.start);
        let end = moves.partition_point(|m| m.0 < usage.range.end);
        painted.patch_bounds(key, usage, &moves[start..end]);
        // 父子滚动可能重叠。保留各自的损伤裁切，仅合并包围盒更新。
        let mut pending: Option<std::ops::Range<u32>> = None;
        for (range, ..) in &g.dirty_runs {
            if range.end <= usage.range.start { continue; }
            if range.start >= usage.range.end { break; }
            if let Some(prev) = &mut pending {
                if range.start <= prev.end {
                    prev.end = prev.end.max(range.end);
                    continue;
                }
                painted.refresh_range(key, usage, prev.clone());
            }
            pending = Some(range.clone());
        }
        if let Some(range) = pending {
            painted.refresh_range(key, usage, range);
        }
    }

    pub fn changed_in(&self, id: u64, range: std::ops::Range<u32>) -> (Rect, Rect) {
        let Some(g) = self.layers.get(&id) else { return (EMPTY, EMPTY) };
        if g.head_changed {
            return g.changed;
        }
        let (mut was, mut is) = (EMPTY, EMPTY);
        for (r, r_was, r_is) in &g.dirty_runs {
            let hit = if r.is_empty() {
                let pos = r.start;
                (pos >= range.start && pos < range.end) || (pos == range.end && pos as usize == g.insts.len())
            } else {
                range.start < r.end && range.end > r.start
            };
            if hit {
                was = union(was, *r_was);
                is = union(is, *r_is);
            }
        }
        let start = g.moved_insts.partition_point(|&(idx, _, _)| idx < range.start);
        for &(idx, o, n) in &g.moved_insts[start..] {
            if idx >= range.end {
                break;
            }
            was = union(was, o);
            is = union(is, n);
        }
        (was, is)
    }

    pub fn shifted_match(&self, id: u64, old_range: &std::ops::Range<u32>, new_range: &std::ops::Range<u32>) -> bool {
        let Some(g) = self.layers.get(&id) else { return false };
        !g.head_changed
            && old_range.len() == new_range.len()
            && new_range.start >= g.dirty_span_end
            && i64::from(new_range.start) - i64::from(old_range.start) == g.len_delta
    }

    /// 一帧开头：各层都还没传，久不画的层放掉
    pub fn begin(&mut self, frame: u64) {
        self.dirty = false;
        const KEEP: u64 = 600;
        self.layers.retain(|_, g| frame - g.frame < KEEP);
        for g in self.layers.values_mut() {
            g.changed = (EMPTY, EMPTY);
            g.head_changed = false;
            g.dirty_span_end = 0;
            g.len_delta = 0;
            g.dirty_runs.clear();
            g.moved_insts.clear();
        }
    }

    /// 传上去。一帧里同一层只传一次
    pub fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, layer: &mut FlatLayer, frame: u64) {
        let layout = &self.layout;
        let bind = |nodes: &Table<FlatNode>, clips: &Table<FlatClip>, paints: &Table<FlatPaint>| {
            let entry = |binding, view| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) };
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("flat_tables"),
                layout,
                entries: &[entry(0, &nodes.view), entry(1, &clips.view), entry(2, &paints.view)],
            })
        };
        let g = self.layers.entry(layer.id).or_insert_with(|| {
            let nodes = Table::new(device, "flat_nodes", NODES_PER_ROW, 1);
            let clips = Table::new(device, "flat_clips", CLIPS_PER_ROW, 1);
            let paints = Table::new(device, "flat_paints", PAINTS_PER_ROW, 1);
            let group = bind(&nodes, &clips, &paints);
            Gpu {
                buffer: None,
                insts: Vec::new(),
                nodes,
                clips,
                paints,
                group,
                changed: (EMPTY, EMPTY),
                head_changed: false,
                rebuild_bounds: false,
                dirty_span_end: 0,
                len_delta: 0,
                dirty_runs: Vec::new(),
                moved_insts: Vec::new(),
                frame: 0,
            }
        });
        if g.frame == frame {
            return;
        }
        g.frame = frame;
        let d = &mut layer.dirt;
        // 共享裁切、结构变化只使本层失效。外观中只有阴影的 fill2 参与 inst_rect。
        g.rebuild_bounds = d.all || d.unscoped_clip || (!d.clips.is_empty() && d.runs.is_empty())
            || !d.insts.is_empty() || g.insts.len() != layer.insts.len()
            || g.nodes.copy.get(HEAD) != layer.nodes.get(HEAD) || g.clips.copy.first() != layer.clips.first()
            || d.paints.iter().any(|&[a, b]| (a as usize..b as usize).any(|i| {
                g.paints.copy.get(i).map(|p| p.fill2) != layer.paints.get(i).map(|p| p.fill2)
            }));
        self.dirty |= g.rebuild_bounds || !d.nodes.is_empty() || !d.runs.is_empty() || !d.paints.is_empty();
        let regroup = if d.all || g.insts.len() != layer.insts.len() {
            g.changed = changes(g, layer);
            g.moved_insts.sort_unstable_by_key(|x| x.0);
            g.send_insts(device, queue, &layer.insts);
            g.nodes.sync(device, queue, "flat_nodes", &layer.nodes) | g.clips.sync(device, queue, "flat_clips", &layer.clips) | g.paints.sync(device, queue, "flat_paints", &layer.paints)
        } else {
            d.nodes.sort_unstable();
            d.nodes.dedup();
            d.clips.sort_unstable();
            d.paints.sort_unstable();
            merge_inst_ranges(&mut d.insts);
            g.changed = moved(g, layer);
            g.dirty_runs.sort_unstable_by_key(|(r, ..)| r.start);
            g.rebuild_bounds |= g.moved_insts.len() > layer.insts.len() / 4;
            g.moved_insts.sort_unstable_by_key(|x| x.0);
            let d = &layer.dirt;
            for &[a, b] in &d.insts {
                g.patch_insts(queue, &layer.insts, a as usize, b as usize);
            }
            // 表头总要看一眼
            let nodes = std::iter::once(HEAD).chain(d.nodes.iter().map(|n| n.0 as usize));
            let clips = std::iter::once(0).chain(d.clips.iter().map(|c| *c as usize));
            let paints = d.paints.iter().flat_map(|[a, b]| *a as usize..*b as usize);
            g.nodes.patch(device, queue, "flat_nodes", &layer.nodes, nodes)
                | g.clips.patch(device, queue, "flat_clips", &layer.clips, clips)
                | g.paints.patch(device, queue, "flat_paints", &layer.paints, paints)
        };
        layer.dirt.clear();
        debug_assert!(g.nodes.copy == layer.nodes && g.clips.copy == layer.clips && g.paints.copy == layer.paints && g.insts == layer.insts,
            "有改动没记下来：节点 {} 裁切 {} 外观 {} 图元 {}（false 是对不上的）",
            g.nodes.copy == layer.nodes,
            g.clips.copy == layer.clips,
            g.paints.copy == layer.paints,
            g.insts == layer.insts
        );
        if regroup {
            g.group = bind(&g.nodes, &g.clips, &g.paints);
        }
    }
}

impl Gpu {
    /// 整个比一遍，把不一样的那一段传上去
    fn send_insts(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, now: &[FlatInst]) {
        let bytes: &[u8] = bytemuck::cast_slice(now);
        if self.buffer.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("flat_instances"),
                size: (bytes.len() as u64).next_power_of_two().max(16 * 1024),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.insts.clear();
        }
        let stride = size_of::<FlatInst>();
        let mut any = false;
        for_each_diff_span(&self.insts, now, 32, |a, b| {
            super::profile::flat_upload((b - a) * stride);
            queue.write_buffer(self.buffer.as_ref().expect("建好了"), (a * stride) as u64, &bytes[a * stride..b * stride]);
            any = true;
        });
        if any {
            self.insts.clear();
            self.insts.extend_from_slice(now);
        }
        // 只是末尾少了几个：没有要传的，长度也要跟上
        self.insts.truncate(now.len());
    }

    /// 就地换过的一段
    fn patch_insts(&mut self, queue: &wgpu::Queue, now: &[FlatInst], a: usize, b: usize) {
        let b = b.min(now.len());
        if a >= b || self.insts[a..b] == now[a..b] {
            return;
        }
        super::profile::flat_upload((b - a) * size_of::<FlatInst>());
        self.insts[a..b].copy_from_slice(&now[a..b]);
        queue.write_buffer(self.buffer.as_ref().expect("建好了"), (a * size_of::<FlatInst>()) as u64, bytemuck::cast_slice(&now[a..b]));
    }
}

/// 图元没重排过：只看改过的，画面上变了的范围（变之前、变之后）
fn moved(g: &mut Gpu, now: &FlatLayer) -> (Rect, Rect) {
    let (mut old, mut new) = (EMPTY, EMPTY);
    if g.nodes.copy.get(HEAD) != now.nodes.get(HEAD) || g.clips.copy.first() != now.clips.first() {
        g.head_changed = true;
        return (edges(g.clips.copy.first()), edges(now.clips.first()));
    }
    let mut add = |a: u32, b: u32| {
        for k in a as usize..(b as usize).min(now.insts.len()) {
            let old_r = inst_rect(&g.insts[k], &g.nodes.copy, &g.clips.copy, &g.paints.copy);
            let new_r = inst_rect(&now.insts[k], &now.nodes, &now.clips, &now.paints);
            g.moved_insts.push((k as u32, old_r, new_r));
            old = union(old, old_r);
            new = union(new, new_r);
        }
    };
    for &(_, [a, b]) in &now.dirt.nodes {
        add(a, b);
    }
    // 一大片一起动的（滚动）不逐个看，就当裁切区里全变了
    const MANY: u32 = 256;
    let (mut was, mut is) = (EMPTY, EMPTY);
    for &([a, b], clip) in &now.dirt.runs {
        if b - a <= MANY {
            add(a, b);
        } else {
            let clip = clip as usize;
            let w = intersect(edges(g.clips.copy.first()), if clip == 0 { ALL } else { clip_edges(&g.clips.copy, clip) });
            let i = intersect(edges(now.clips.first()), if clip == 0 { ALL } else { clip_edges(&now.clips, clip) });
            g.dirty_runs.push((a..b.min(now.insts.len() as u32), w, i));
            was = union(was, w);
            is = union(is, i);
        }
    }
    (union(old, was), union(new, is))
}

const ALL: Rect = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];

/// 裁切区里画得到的范围
fn clip_edges(clips: &[FlatClip], i: usize) -> Rect {
    edges(clips.get(i).map(|c| c.resolved(clips)).as_ref())
}

fn edges(c: Option<&FlatClip>) -> Rect {
    c.map_or(EMPTY, |c| [c.rect[0] - 1.0, c.rect[1] - 1.0, c.rect[2] + 1.0, c.rect[3] + 1.0])
}

/// 与上次传的相比，画面上变了的范围（变之前、变之后）
fn changes(g: &mut Gpu, now: &FlatLayer) -> (Rect, Rect) {
    let (same_nodes, same_clips, same_paints) = (g.nodes.copy[..] == now.nodes[..], g.clips.copy[..] == now.clips[..], g.paints.copy[..] == now.paints[..]);
    if same_nodes && same_clips && same_paints && g.insts == now.insts {
        return (EMPTY, EMPTY);
    }
    let old_rect = |i: &FlatInst| inst_rect(i, &g.nodes.copy, &g.clips.copy, &g.paints.copy);
    let new_rect = |i: &FlatInst| inst_rect(i, &now.nodes, &now.clips, &now.paints);
    let (mut old, mut new) = (EMPTY, EMPTY);
    // 整层一起变的：表头（外面的动画层、不透明度、裁切区）
    let head = g.nodes.copy.get(HEAD) != now.nodes.get(HEAD) || g.clips.copy.first() != now.clips.first();
    g.head_changed = head;
    g.len_delta = now.insts.len() as i64 - g.insts.len() as i64;
    let n = g.insts.len().min(now.insts.len());
    let (front, back) = if head {
        (0, 0)
    } else {
        let front = g.insts.iter().zip(&now.insts).take_while(|(a, b)| a == b).count();
        (front, g.insts.iter().rev().zip(now.insts.iter().rev()).take(n - front).take_while(|(a, b)| a == b).count())
    };
    for i in &g.insts[front..g.insts.len() - back] {
        old = union(old, old_rect(i));
    }
    for i in &now.insts[front..now.insts.len() - back] {
        new = union(new, new_rect(i));
    }
    let mid_end = (now.insts.len() - back) as u32;
    g.dirty_span_end = mid_end;
    if !head && (front < now.insts.len() - back || front < g.insts.len() - back) {
        g.dirty_runs.push((front as u32..mid_end, old, new));
    }
    if !(same_nodes && same_clips && same_paints) {
        // 图元没变，它的节点、裁切区、外观变了
        let moved = |i: &FlatInst| {
            let k = i.node as usize;
            let (a, b) = (g.nodes.copy.get(k), now.nodes.get(k));
            if a != b {
                return true;
            }
            let Some(node) = b else { return false };
            let paint = if i.paint() == NODE_PAINT { node.paint as usize } else { i.paint() as usize };
            (!same_clips && [node.clip, node.ink, node.group].into_iter().any(|c| g.clips.copy.get(c as usize) != now.clips.get(c as usize))) || (!same_paints && g.paints.copy.get(paint) != now.paints.get(paint))
        };
        let suffix_start = now.insts.len() - back;
        for (idx, i) in now.insts[..front].iter().enumerate().chain(now.insts[suffix_start..].iter().enumerate().map(|(k, i)| (suffix_start + k, i))) {
            if moved(i) {
                let (o, n) = (old_rect(i), new_rect(i));
                g.moved_insts.push((idx as u32, o, n));
                (old, new) = (union(old, o), union(new, n));
            }
        }
    }
    (old, new)
}

/// 图元画到的范围（这一层静止时的窗口坐标）
pub(super) fn inst_rect(i: &FlatInst, nodes: &[FlatNode], clips: &[FlatClip], paints: &[FlatPaint]) -> Rect {
    let Some(n) = nodes.get(i.node as usize) else { return EMPTY };
    let [gx, gy] = clips.get(n.group as usize).filter(|_| n.group > 0.0).map_or([0.0; 2], |g| [g.rect[0], g.rect[1]]);
    let (x, y) = (n.rect[0] + n.shift[0] + gx, n.rect[1] + n.shift[1] + gy);
    let (w, h) = (n.rect[2], n.rect[3]);
    let r = match i.kind() {
        flat_kind::MONO | flat_kind::COLOR | flat_kind::PATH => {
            let [gx, gy, gw, gh] = i.rect;
            // 按亚像素平移时往外摊开
            [x + gx - 3.0, y + gy - 3.0, x + gx + gw + 3.0, y + gy + gh + 3.0]
        }
        flat_kind::SHADOW => {
            let [dx, dy, sigma, spread] = paints.get(if i.paint() == NODE_PAINT { n.paint as usize } else { i.paint() as usize }).map_or([0.0; 4], |p| p.fill2);
            let grow = 3.0 * sigma + spread + 1.0;
            [x + dx - grow, y + dy - grow, x + dx + w + grow, y + dy + h + grow]
        }
        // 节点里的一块
        _ if i.rect[2] > 0.0 => {
            let [gx, gy, gw, gh] = i.rect;
            [x + gx - 2.0, y + gy - 2.0, x + gx + gw + 2.0, y + gy + gh + 2.0]
        }
        _ => [x - 2.0, y - 2.0, x + w + 2.0, y + h + 2.0],
    };
    let clip = |r: Rect, c: usize| clips.get(c).map_or(r, |c| {
        let c = c.resolved(clips);
        intersect(r, [c.rect[0] - 1.0, c.rect[1] - 1.0, c.rect[2] + 1.0, c.rect[3] + 1.0])
    });
    let r = clip(clip(r, 0), n.clip as usize);
    if empty(r) { EMPTY } else { r }
}

pub(super) const CHUNK_SIZE: usize = 64;

/// 平表分段穿插在其他绘制之间。只计入这一段的图元，避免把外层裁切区当作内容。
pub(super) fn bounds(layer: &FlatLayer, range: std::ops::Range<u32>, cache: &mut Vec<Rect>) -> Rect {
    bounds_chunked(layer, range, cache, None)
}

/// 同 [`bounds`]，同时按 [`CHUNK_SIZE`] 收集每块的粗包围盒，供局部重绘跳过中间不相交的块。
pub(super) fn bounds_chunked(layer: &FlatLayer, range: std::ops::Range<u32>, cache: &mut Vec<Rect>, mut chunks: Option<&mut Vec<Rect>>) -> Rect {
    let clip = edges(layer.clips.first());
    let Some(insts) = layer.insts.get(range.start as usize..range.end as usize) else { return clip };
    // 本帧已有的逐图元范围留给变化分析和各个裁切区使用，超大场景按需重算。
    let keep = cache.len() + insts.len() <= 4096;
    if keep {
        cache.reserve(insts.len());
    }
    if let Some(c) = chunks.as_deref_mut() {
        c.reserve(insts.len().div_ceil(CHUNK_SIZE));
    }
    let mut whole = EMPTY;
    for chunk in insts.chunks(CHUNK_SIZE) {
        let mut chunk_rect = EMPTY;
        for inst in chunk {
            let rect = inst_rect(inst, &layer.nodes, &layer.clips, &layer.paints);
            if keep {
                cache.push(rect);
            }
            chunk_rect = union(chunk_rect, rect);
        }
        if let Some(c) = chunks.as_deref_mut() {
            c.push(chunk_rect);
        }
        whole = union(whole, chunk_rect);
    }
    whole
}

/// 重画 r（这一层静止时的窗口坐标）时，这一段图元里要画哪一段：掐掉头尾碰不到它的
pub(super) fn touching(layer: &FlatLayer, range: std::ops::Range<u32>, r: Rect) -> std::ops::Range<u32> {
    let hit = |i: &u32| layer.insts.get(*i as usize).is_some_and(|i| !empty(intersect(inst_rect(i, &layer.nodes, &layer.clips, &layer.paints), r)));
    match range.clone().find(|i| hit(i)) {
        None => range.start..range.start,
        Some(a) => a..range.rev().find(|i| hit(i)).map_or(a, |b| b + 1),
    }
}

/// 只有一个图元的全屏纯色底层直接作为清屏色，局部更新时由 wipe 填充。
pub(super) fn background(layer: &FlatLayer, index: u32, [w, h]: [u32; 2]) -> Option<crate::Srgba> {
    let i = layer.insts.get(index as usize)?;
    let n = layer.nodes.get(i.node as usize)?;
    let paint = if i.paint() == NODE_PAINT { n.paint as usize } else { i.paint() as usize };
    let p = layer.paints.get(paint)?;
    if i.kind() != flat_kind::BOX || i.rect[2] > 0.0 || layer.outer() != 0 || layer.nodes[HEAD].rect[1] != 1.0
        || n.group != 0.0 || n.shift != [0.0; 2] || n.opacity != 1.0 || n.rect != [0.0, 0.0, w as f32, h as f32]
        || p.fill[3] != 1.0 || p.border != [0.0; 4] || p.radii != [0.0; 4] {
        return None;
    }
    for id in [0, n.clip as usize] {
        let clip = layer.clips.get(id)?;
        if clip.edge != [0.0; 4] || clip.rect[0] > 0.0 || clip.rect[1] > 0.0 || clip.rect[2] < w as f32 || clip.rect[3] < h as f32 {
            return None;
        }
    }
    let [r, g, b, a] = p.fill;
    Some(crate::Srgba { r, g, b, a })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;

    #[test]
    fn adjacent_quads_form_one_upload_range() {
        let mut ranges = (0..2000).map(|i| [i, i + 1]).collect();
        merge_inst_ranges(&mut ranges);
        assert_eq!(ranges, [[0, 2000]]);
    }

    #[test]
    fn overlapping_inst_ranges_merge_without_bridging_gaps() {
        let mut ranges = vec![[9, 10], [2, 4], [0, 5], [4, 7], [0, 5], [7, 8]];
        merge_inst_ranges(&mut ranges);
        assert_eq!(ranges, [[0, 8], [9, 10]]);
    }

    fn layer() -> FlatLayer {
        let mut layer = FlatLayer::default();
        let rect = [0.0, 0.0, 800.0, 600.0];
        layer.set_head(0, 1.0, FlatClip { rect, edge: [0.0; 4] });
        layer.nodes.push(FlatNode { rect, opacity: 1.0, ..FlatNode::zeroed() });
        layer.paints[0].fill = [0.5, 0.25, 0.75, 1.0];
        layer.insts.push(FlatInst::cover(1, flat_kind::BOX, NODE_PAINT));
        layer
    }

    #[test]
    fn appending_to_a_large_flat_only_damages_the_added_quad() {
        use crate::renderer::Renderer;
        use crate::scene::{AuxTexture, FlatUse, Scene};
        use crate::sway::NodeGpu;
        let _gpu = crate::check::gpu();
        let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
        let Ok(mut renderer) = Renderer::new(&mut None, None, [800, 600], backends, false) else { return };
        let mut l = layer();
        l.insts.resize(513, l.insts[0]);
        let layer = std::rc::Rc::new(std::cell::RefCell::new(l));
        let mut scene = Scene::default();
        scene.push_flat(FlatUse { layer: layer.clone(), aux: AuxTexture::None, range: 0..513 });
        let mut frame = |n, scene: &Scene| {
            renderer.flats.begin(n);
            renderer.flats.sync(&renderer.gpu.device, &renderer.gpu.queue, &mut layer.borrow_mut(), n);
            renderer.plan(scene, &scene.batches, &[NodeGpu::ROOT], Default::default(), [800, 600], false).region
        };
        frame(1, &scene);
        let mut extra = FlatInst::cover(1, flat_kind::BOX, NODE_PAINT);
        extra.rect = [100., 50., 20., 10.];
        layer.borrow_mut().insts.push(extra);
        scene.flats[0].range.end += 1;
        assert_eq!(frame(2, &scene), Some([98, 48, 24, 14]));
        layer.borrow_mut().insts.pop();
        scene.flats[0].range.end -= 1;
        assert_eq!(frame(3, &scene), Some([98, 48, 24, 14]));
    }

    #[test]
    fn only_solid_unclipped_background_becomes_clear() {
        let mut l = layer();
        let check = |l: &FlatLayer| background(l, 0, [800, 600]);
        assert_eq!(check(&l).unwrap().g, 0.25);
        assert!(background(&l, 0, [801, 600]).is_none());
        l.paints[0].radii[0] = 1.0;
        assert!(check(&l).is_none());
        l.paints[0].radii[0] = 0.0;
        l.clips[0].rect[2] -= 0.5;
        assert!(check(&l).is_none());
        l.clips[0].rect[2] = 800.0;
        l.nodes[1].opacity = 0.9;
        assert!(check(&l).is_none());
        l.nodes[1].opacity = 1.0;
        l.nodes[1].group = 1.0;
        assert!(check(&l).is_none());
    }

    #[test]
    fn damage_uses_only_the_drawn_range_with_motion_and_clipping() {
        let mut l = layer();
        l.clips.push(FlatClip::pose([20.0, 5.5], 1.0));
        l.clips.push(FlatClip::local([0.0, 0.0, 40.0, 40.0], 1, [0.0; 2]));
        l.nodes.push(FlatNode { rect: [10.0, 10.0, 50.0, 20.0], group: 1.0, clip: 2.0, ..l.nodes[1] });
        l.insts.push(FlatInst::cover(2, flat_kind::BOX, 0));
        assert_eq!(bounds(&l, 1..2, &mut Vec::new()), [28.0, 13.5, 61.0, 37.5]);
        assert_eq!(bounds(&l, 0..2, &mut Vec::new()), [-1.0, -1.0, 801.0, 601.0]);
    }
}

#[cfg(test)]
mod bounds_bench;
