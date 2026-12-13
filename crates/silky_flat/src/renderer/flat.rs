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
        if let Some((a, b)) = differing(&self.copy, now) {
            self.send(queue, now, a, b);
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
        // 最后一行可能不满：整行的一块传，它另传
        let whole = if now.len() >= (r1 + 1) * per { r1 + 1 } else { r1 };
        part(r0, whole - r0, 0, per);
        if whole == r1 {
            part(r1, 1, 0, (b - 1) % per + 1);
        }
    }
}

/// 两份里不一样的那一段（后一份里的下标，只是变短了的不算）
fn differing<T: PartialEq>(was: &[T], now: &[T]) -> Option<(usize, usize)> {
    let same = was.iter().zip(now).take_while(|(x, y)| x == y).count();
    if same == now.len() {
        return None;
    }
    if was.len() != now.len() {
        return Some((same, now.len()));
    }
    let tail = was.iter().rev().zip(now.iter().rev()).take_while(|(x, y)| x == y).count();
    Some((same, now.len() - tail))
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
    /// 这一帧传过了
    frame: u64,
}

/// 各层在显卡上的样子
pub(super) struct FlatCache {
    layout: wgpu::BindGroupLayout,
    pipeline: Hot<wgpu::RenderPipeline>,
    layers: FastMap<u64, Gpu>,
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
        Self { layout, pipeline, layers: FastMap::default() }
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

    /// 这一帧变了的范围（变之前、变之后）；还没传过的层是空的
    pub fn changed(&self, id: u64) -> (Rect, Rect) {
        self.layers.get(&id).map_or((EMPTY, EMPTY), |g| g.changed)
    }

    /// 一帧开头：各层都还没传，久不画的层放掉
    pub fn begin(&mut self, frame: u64) {
        const KEEP: u64 = 600;
        self.layers.retain(|_, g| frame - g.frame < KEEP);
        for g in self.layers.values_mut() {
            g.changed = (EMPTY, EMPTY);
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
            Gpu { buffer: None, insts: Vec::new(), nodes, clips, paints, group, changed: (EMPTY, EMPTY), frame: 0 }
        });
        if g.frame == frame {
            return;
        }
        g.frame = frame;
        let d = &mut layer.dirt;
        let regroup = if d.all || g.insts.len() != layer.insts.len() {
            g.changed = changes(g, layer);
            g.send_insts(device, queue, &layer.insts);
            g.nodes.sync(device, queue, "flat_nodes", &layer.nodes) | g.clips.sync(device, queue, "flat_clips", &layer.clips) | g.paints.sync(device, queue, "flat_paints", &layer.paints)
        } else {
            d.nodes.sort_unstable();
            d.nodes.dedup();
            d.clips.sort_unstable();
            d.paints.sort_unstable();
            d.insts.sort_unstable();
            g.changed = moved(g, layer);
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
        if let Some((a, b)) = differing(&self.insts, now) {
            let stride = size_of::<FlatInst>();
            queue.write_buffer(self.buffer.as_ref().expect("建好了"), (a * stride) as u64, &bytes[a * stride..b * stride]);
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
        self.insts[a..b].copy_from_slice(&now[a..b]);
        queue.write_buffer(self.buffer.as_ref().expect("建好了"), (a * size_of::<FlatInst>()) as u64, bytemuck::cast_slice(&now[a..b]));
    }
}

/// 图元没重排过：只看改过的，画面上变了的范围（变之前、变之后）
fn moved(g: &Gpu, now: &FlatLayer) -> (Rect, Rect) {
    let (mut old, mut new) = (EMPTY, EMPTY);
    if g.nodes.copy.get(HEAD) != now.nodes.get(HEAD) || g.clips.copy.first() != now.clips.first() {
        return (edges(g.clips.copy.first()), edges(now.clips.first()));
    }
    let mut add = |a: u32, b: u32| {
        for k in a as usize..(b as usize).min(now.insts.len()) {
            old = union(old, inst_rect(&g.insts[k], &g.nodes.copy, &g.clips.copy, &g.paints.copy));
            new = union(new, inst_rect(&now.insts[k], &now.nodes, &now.clips, &now.paints));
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
            was = union(was, intersect(edges(g.clips.copy.first()), if clip == 0 { ALL } else { clip_edges(&g.clips.copy, clip) }));
            is = union(is, intersect(edges(now.clips.first()), if clip == 0 { ALL } else { clip_edges(&now.clips, clip) }));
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
fn changes(g: &Gpu, now: &FlatLayer) -> (Rect, Rect) {
    let (same_nodes, same_clips, same_paints) = (g.nodes.copy[..] == now.nodes[..], g.clips.copy[..] == now.clips[..], g.paints.copy[..] == now.paints[..]);
    if same_nodes && same_clips && same_paints && g.insts == now.insts {
        return (EMPTY, EMPTY);
    }
    let old_rect = |i: &FlatInst| inst_rect(i, &g.nodes.copy, &g.clips.copy, &g.paints.copy);
    let new_rect = |i: &FlatInst| inst_rect(i, &now.nodes, &now.clips, &now.paints);
    let (mut old, mut new) = (EMPTY, EMPTY);
    // 整层一起变的：表头（外面的动画层、不透明度、裁切区）
    let head = g.nodes.copy.get(HEAD) != now.nodes.get(HEAD) || g.clips.copy.first() != now.clips.first();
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
        for i in now.insts[..front].iter().chain(&now.insts[now.insts.len() - back..]) {
            if moved(i) {
                (old, new) = (union(old, old_rect(i)), union(new, new_rect(i)));
            }
        }
    }
    (old, new)
}

/// 图元画到的范围（这一层静止时的窗口坐标）
fn inst_rect(i: &FlatInst, nodes: &[FlatNode], clips: &[FlatClip], paints: &[FlatPaint]) -> Rect {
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
            let [dx, dy, sigma, spread] = paints.get(i.paint() as usize).map_or([0.0; 4], |p| p.fill2);
            let grow = 3.0 * sigma + spread + 1.0;
            [x + dx - grow, y + dy - grow, x + dx + w + grow, y + dy + h + grow]
        }
        // 节点里的一块
        flat_kind::BOX if i.rect[2] > 0.0 => {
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

/// 整层画得到的范围：外面的裁切区（这一层静止时的窗口坐标）
pub(super) fn whole(layer: &FlatLayer) -> Rect {
    edges(layer.clips.first())
}

/// 重画 r（这一层静止时的窗口坐标）时，这一段图元里要画哪一段：掐掉头尾碰不到它的
pub(super) fn touching(layer: &FlatLayer, range: std::ops::Range<u32>, r: Rect) -> std::ops::Range<u32> {
    let hit = |i: &u32| layer.insts.get(*i as usize).is_some_and(|i| !empty(intersect(inst_rect(i, &layer.nodes, &layer.clips, &layer.paints), r)));
    match range.clone().find(|i| hit(i)) {
        None => range.start..range.start,
        Some(a) => a..range.rev().find(|i| hit(i)).map_or(a, |b| b + 1),
    }
}
