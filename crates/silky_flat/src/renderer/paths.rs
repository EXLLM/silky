//! 路径（图标、水波……）的覆盖率贴图，跨帧留着。
//!
//! 一条路径的覆盖率只取决于它的边、缩放与落在像素里的位置（亚像素相位）：整像素地挪动、换颜色都不变。
//! 画过的块留在贴图里，下一帧还是这几样就直接用，不切边、不上传、不开渲染通道。贴图放不下时先放掉这一帧没用到的，
//! 再不够就加倍重来
//!
//! 曲线在 CPU 上拆成折线。稀疏路径按行切好上传，其余路径上传原始边，
//! 小块直接积分，大块先在 GPU 上为每行的 16 像素块筛选相交的边。

mod segments;
use segments::Segments;

use std::rc::Rc;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use etagere::{size2, AllocId, AtlasAllocator};
use silky_shader::{wgsl, Hot, Wgsl};

use crate::fast_hash::FastMap;

use crate::scene::Scene;

static PATH: Wgsl = wgsl!("src/renderer/path.wgsl");

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct PathGlobals {
    pub size: [f32; 2],
    pub pad: [f32; 2],
}

/// 路径贴图里的一块：位置与大小（纹素），逐行表头在数据贴图里从哪开始（见 path.wgsl）
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct PathTile {
    pub rect: [f32; 4],
    pub head: u32,
}

/// 路径数据贴图（Rgba32Uint）的宽度：与 path.wgsl 的 DATA_WIDTH 一致，一行正好 32 KB（写贴图要求每行 256 字节对齐）
pub(super) const PATH_DATA_WIDTH: u32 = 2048;
const INITIAL: u32 = 1024;

/// 一条边（块内坐标 x0, y0, x1, y1）落在各像素行 [j, j+1) 里的那一段：f(j, 段顶上的 x, 段底下的 x, 带方向的高度)。
/// 方向按 y 增大为正（与 path.wgsl 的环绕数积分一致），块外的行不要
pub(super) fn row_pieces(e: [f32; 4], rows: usize, mut f: impl FnMut(usize, f32, f32, f32)) {
    let [x0, y0, x1, y1] = e;
    if y0 == y1 || !(y0.is_finite() && y1.is_finite()) {
        return;
    }
    let (dir, top, bottom) = if y1 > y0 { (1.0, y0, y1) } else { (-1.0, y1, y0) };
    let first = top.floor().max(0.0) as usize;
    let last = (bottom.ceil().max(0.0) as usize).min(rows);
    let k = (x1 - x0) / (y1 - y0);
    for j in first..last {
        let ys = top.max(j as f32);
        let ye = bottom.min(j as f32 + 1.0);
        if ye > ys {
            f(j, x0 + k * (ys - y0), x0 + k * (ye - y0), (ye - ys) * dir);
        }
    }
}

/// 路径画进路径贴图的管线（path.wgsl）
fn pipeline(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = PATH.module(device, "path_shader");
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("path_layout"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    render_pipeline(device, Some(&layout), format, &module, "fs_rows")
}

fn render_pipeline(device: &wgpu::Device, layout: Option<&wgpu::PipelineLayout>, format: wgpu::TextureFormat,
                   module: &wgpu::ShaderModule, fragment: &str) -> wgpu::RenderPipeline {
    let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Uint32];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("path_raster"),
        layout,
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_path"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<PathTile>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attrs,
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// 决定覆盖率的几样（边另比）：缩放、亚像素相位（按位比）、块的大小
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Shape {
    edges: u64,
    scale: u32,
    phase: [u32; 2],
    size: [i32; 2],
}

struct Entry {
    edges: Arc<[[f32; 4]]>,
    id: AllocId,
    at: [u32; 2],
    used: u64,
}

struct Atlas {
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
    alloc: AtlasAllocator,
    entries: FastMap<Shape, Entry>,
    size: u32,
    /// 还没画过任何东西：头一次画之前清空
    fresh: bool,
}

/// 这一帧新画的路径的边（按行切好）所在的数据贴图与读它的绑定：只增不减
struct Data {
    rows: u32,
    texture: wgpu::Texture,
    group: wgpu::BindGroup,
}

pub(super) struct PathCache {
    segments: Option<Segments>,
    pipeline: Hot<wgpu::RenderPipeline>,
    layout: wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    globals: wgpu::Buffer,
    atlas: Option<Atlas>,
    data: Option<Data>,
    tile_buf: Option<wgpu::Buffer>,
    frame: u64,
    queries: u64,
    visited: FastMap<usize, ()>,
    /// 这一帧有块让出来另作他用了：同样的 uv 不再是同样的内容（见 damage.rs）
    reused: bool,
    texels: Vec<[u32; 4]>,
    tiles: Vec<PathTile>,
    cursor: Vec<u32>,
}
impl PathCache {
    pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("path_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<PathGlobals>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
            ],
        })
    }

    pub fn new(device: &wgpu::Device, adapter: &wgpu::Adapter, format: wgpu::TextureFormat) -> Self {
        let layout = Self::layout(device);
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("path_globals"),
            size: size_of::<PathGlobals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pipeline = Hot::new(device, || pipeline(device, &layout, format));
        Self { segments: Segments::new(device, adapter), pipeline, layout, format, globals, atlas: None, data: None, tile_buf: None, frame: 0, queries: 0, visited: FastMap::default(), reused: false, texels: Vec::new(), tiles: Vec::new(), cursor: Vec::new() }
    }

    pub fn refresh(&mut self, device: &wgpu::Device) {
        if let Some(gpu) = &mut self.segments { gpu.refresh(device, self.format); }
        self.pipeline.refresh(device, || pipeline(device, &self.layout, self.format));
    }

    pub fn group(&self) -> Option<&wgpu::BindGroup> {
        self.atlas.as_ref().map(|a| &a.group)
    }

    /// 窗口空闲了：放掉能重建的
    pub fn trim(&mut self) {
        self.atlas = None;
        self.data = None;
        self.tile_buf = None;
        if let Some(gpu) = &mut self.segments { gpu.trim(); }
        self.texels = Vec::new();
        self.tiles = Vec::new();
        self.cursor = Vec::new();
        self.visited = FastMap::default();
    }

    /// 上次问到现在，有没有块让出来另作他用
    pub fn take_reused(&mut self) -> bool {
        std::mem::take(&mut self.reused)
    }

    fn new_atlas(&self, device: &wgpu::Device, queue: &wgpu::Queue, aux_layout: &wgpu::BindGroupLayout, size: u32) -> Atlas {
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("path_atlas"),
                size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
                    | if cfg!(test) { wgpu::TextureUsages::COPY_SRC } else { wgpu::TextureUsages::empty() },
                view_formats: &[],
            })
            .create_view(&Default::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("path_aux"),
            layout: aux_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
        });
        queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&PathGlobals { size: [size as f32; 2], pad: [0.0; 2] }));
        Atlas { view, group, alloc: AtlasAllocator::new(size2(size as i32, size as i32)), entries: FastMap::default(), size, fresh: true }
    }

    /// 给这一帧的每条路径找到（或画出）它的块，回填实例的 uv
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, aux_layout: &wgpu::BindGroupLayout, scene: &mut Scene) {
        if scene.paths.is_empty() && scene.flats.iter().all(|f| f.layer.borrow().paths.is_empty()) {
            return;
        }
        let start = super::profile::work_start();
        self.queries = 0;
        self.frame += 1;
        let max = device.limits().max_texture_dimension_2d;
        if self.atlas.is_none() {
            self.atlas = Some(self.new_atlas(device, queue, aux_layout, INITIAL.min(max)));
        }
        self.texels.clear();
        self.tiles.clear();
        if let Some(gpu) = &mut self.segments { gpu.clear(); }
        // 定期清理长时间未使用的路径条目，避免等到满图集才淘汰并触发全屏重绘
        if self.frame.is_multiple_of(64)
            && let Some(a) = self.atlas.as_mut()
            && a.entries.len() > 64
        {
            let frame = self.frame;
            let alloc = &mut a.alloc;
            a.entries.retain(|_, e| {
                let keep = frame.saturating_sub(e.used) <= 120;
                if !keep {
                    alloc.deallocate(e.id);
                }
                keep
            });
        }
        // 放不下：先放掉这一帧没用到的再试；还不够就把贴图加倍，从头来（已经回填的 uv 全部重填）
        let mut evicted = false;
        loop {
            match self.place(scene, max) {
                Ok(()) => break,
                Err(()) if !evicted => {
                    evicted = true;
                    self.reused = true;
                    let frame = self.frame;
                    let a = self.atlas.as_mut().expect("建好了");
                    let alloc = &mut a.alloc;
                    a.entries.retain(|_, e| {
                        let keep = e.used == frame;
                        if !keep {
                            alloc.deallocate(e.id);
                        }
                        keep
                    });
                }
                Err(()) => {
                    let size = self.atlas.as_ref().map_or(INITIAL, |a| a.size);
                    if size >= max {
                        log::warn!("这一帧的路径太多，放不进路径贴图");
                        hide(scene);
                        break;
                    }
                    self.reused = true;
                    self.atlas = Some(self.new_atlas(device, queue, aux_layout, (size * 2).min(max)));
                    self.texels.clear();
                    self.tiles.clear();
                    if let Some(gpu) = &mut self.segments { gpu.clear(); }
                }
            }
        }
        let rows = self.tiles.len();
        self.raster(device, queue, encoder, max, scene);
        if let Some(start) = start {
            let elapsed = start.elapsed();
            let (direct, bins) = self.segments.as_ref().map_or((0, 0), Segments::counts);
            super::profile::paths(self.queries, rows, direct, bins, elapsed);
        }
    }

    /// 逐条找块；新的排进贴图、切好边。放不下时返回 Err（已经排好的留着）
    fn place(&mut self, scene: &mut Scene, max: u32) -> Result<(), ()> {
        for p in &scene.paths {
            let Some(inst) = scene.instances.get_mut(p.instance as usize) else { continue };
            match self.find(&p.edges, p.hash, p.origin, p.scale, p.bounds, max)? {
                Some(uv) => inst.uv = uv.map(|v| v as f32),
                None => inst.clip = [0.0; 4],
            }
        }
        // 平表界面的：一层常分成几段画，头一段时一起办了
        self.visited.clear();
        let mut last = None;
        for f in &scene.flats {
            let key = Rc::as_ptr(&f.layer) as usize;
            if last.replace(key) == Some(key) || self.visited.insert(key, ()).is_some() {
                continue;
            }
            let mut layer = f.layer.borrow_mut();
            let paths = std::mem::take(&mut layer.paths);
            let placed = paths.iter().try_for_each(|p| {
                // 放不进的留空：着色器在块外取到的是透明
                let uv = self.find(&p.edges, p.hash, p.origin, p.scale, p.bounds, max)?.unwrap_or_default().map(|v| v as u16);
                layer.set_uv(p.inst, uv);
                Ok(())
            });
            layer.paths = paths;
            placed?;
        }
        Ok(())
    }

    /// 一条路径的块在贴图里的位置（没画过的排上）；大得画不了的为 None
    fn find(&mut self, edges: &Arc<[[f32; 4]]>, hash: u64, [ox, oy]: [f32; 2], s: f32, [bx, by, bw, bh]: [i32; 4], max: u32) -> Result<Option<[u32; 4]>, ()> {
        let a = self.atlas.as_mut().expect("建好了");
        // 比整张贴图还大的一条（包围盒算出了无穷大、巨大的缩放）单独不画，不要拖着这一帧所有的图标一起放不下
        if bw <= 0 || bh <= 0 || bw >= max as i32 || bh >= max as i32 {
            return Ok(None);
        }
        self.queries += 1;
        let (tx, ty) = (bx as f32, by as f32);
        // 相位按 1/1024 像素归并：同一个图标换个整像素位置时，浮点误差不该让它重画一遍
        let phase = [ox * s - tx, oy * s - ty].map(|v| (v * 1024.0).round() / 1024.0);
        let shape = Shape { edges: hash, scale: s.to_bits(), phase: phase.map(f32::to_bits), size: [bw, bh] };
        let hit = a.entries.get_mut(&shape).filter(|e| Arc::ptr_eq(&e.edges, edges) || e.edges[..] == edges[..]);
        let [ax, ay] = match hit {
            Some(e) => {
                e.used = self.frame;
                e.at
            }
            None => {
                // 哈希撞上了别的路径（几乎不会）：让出位置
                if let Some(old) = a.entries.remove(&shape) {
                    a.alloc.deallocate(old.id);
                    self.reused = true;
                }
                let got = a.alloc.allocate(size2(bw + 1, bh + 1)).ok_or(())?;
                let at = [got.rectangle.min.x as u32, got.rectangle.min.y as u32];
                a.entries.insert(shape, Entry { edges: edges.clone(), id: got.id, at, used: self.frame });
                let local = |e: &[f32; 4]| [e[0] * s + phase[0], e[1] * s + phase[1], e[2] * s + phase[0], e[3] * s + phase[1]];
                let rect = [at[0] as f32, at[1] as f32, bw as f32, bh as f32];
                if !self.segments.as_mut().is_some_and(|gpu| gpu.push(rect, edges, local)) {
                    slice_rows(edges, local, bh as usize, &mut self.texels, &mut self.cursor, |head| {
                        self.tiles.push(PathTile { rect, head });
                    });
                }
                at
            }
        };
        Ok(Some([ax, ay, ax + bw as u32, ay + bh as u32]))
    }

    /// 把新的块画进贴图
    fn raster(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, max: u32, scene: &mut Scene) {
        if self.tiles.is_empty() && self.segments.as_ref().is_none_or(|gpu| gpu.tiles().is_empty()) {
            return;
        }
        let rows = (self.texels.len() as u32).div_ceil(PATH_DATA_WIDTH);
        if rows > max {
            // 边多到数据贴图放不下（几百万条，正常界面到不了）：这一帧的路径都不画，留下的块也不可信
            log::warn!("这一帧路径的边太多，放不进路径数据贴图");
            hide(scene);
            self.atlas = None;
            self.reused = true;
            return;
        }
        if rows != 0 { self.upload_rows(device, queue, rows, max); }
        let row_tiles = self.tiles.len() as u32;
        if let Some(gpu) = &mut self.segments {
            gpu.prepare(device, queue, encoder, &self.globals, self.format);
            self.tiles.extend_from_slice(gpu.tiles());
        }
        let bytes: &[u8] = bytemuck::cast_slice(&self.tiles);
        if self.tile_buf.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
            self.tile_buf = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("path_tiles"),
                size: (bytes.len() as u64).next_power_of_two().max(1024),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let buf = self.tile_buf.as_ref().expect("建好了");
        queue.write_buffer(buf, 0, bytes);
        let atlas = self.atlas.as_mut().expect("建好了");
        let load = if std::mem::take(&mut atlas.fresh) { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("paths"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &atlas.view,
                resolve_target: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            ..Default::default()
        });
        pass.set_vertex_buffer(0, buf.slice(..bytes.len() as u64));
        if row_tiles != 0 {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.data.as_ref().unwrap().group, &[]);
            pass.draw(0..4, 0..row_tiles);
        }
        if let Some(gpu) = &self.segments { gpu.draw(&mut pass, row_tiles); }
    }

    fn upload_rows(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, rows: u32, max: u32) {
        self.texels.resize((rows * PATH_DATA_WIDTH) as usize, [0; 4]);
        if self.data.as_ref().is_none_or(|d| d.rows < rows) {
            let cap = rows.next_power_of_two().max(8).min(max);
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("path_data"),
                size: wgpu::Extent3d { width: PATH_DATA_WIDTH, height: cap, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("path_data_group"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.globals.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                ],
            });
            self.data = Some(Data { rows: cap, texture, group });
        }
        let data = self.data.as_ref().expect("建好了");
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &data.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bytemuck::cast_slice(&self.texels),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(PATH_DATA_WIDTH * 16), rows_per_image: None },
            wgpu::Extent3d { width: PATH_DATA_WIDTH, height: rows, depth_or_array_layers: 1 },
        );
    }
}

/// 没排进贴图的路径：实例的 uv 没有回填，会取到别的图标，整个裁掉
fn hide(scene: &mut Scene) {
    for p in &scene.paths {
        if let Some(inst) = scene.instances.get_mut(p.instance as usize) {
            inst.clip = [0.0; 4];
        }
    }
    for f in &scene.flats {
        let mut layer = f.layer.borrow_mut();
        for k in 0..layer.paths.len() {
            let inst = layer.paths[k].inst;
            layer.set_uv(inst, [0; 4]);
        }
    }
}

/// 一条路径的边换到它那一块的坐标里，按像素行切开：先是逐行的表头，再是各行的边（见 path.wgsl）。done 收到表头的位置
fn slice_rows(edges: &[[f32; 4]], local: impl Fn(&[f32; 4]) -> [f32; 4], rows: usize, texels: &mut Vec<[u32; 4]>, cursor: &mut Vec<u32>, done: impl FnOnce(u32)) {
    cursor.clear();
    cursor.resize(rows, 0);
    for e in edges {
        row_pieces(local(e), rows, |j, _, _, _| cursor[j] += 1);
    }
    let head = texels.len();
    let mut next = (head + rows) as u32;
    texels.resize(head + rows, [0; 4]);
    for (j, c) in cursor.iter_mut().enumerate() {
        texels[head + j] = [next, *c, 0, 0];
        (*c, next) = (next, next + *c);
    }
    texels.resize(next as usize, [0; 4]);
    for e in edges {
        row_pieces(local(e), rows, |j, xs, xe, dy| {
            texels[cursor[j] as usize] = [xs.to_bits(), xe.to_bits(), dy.to_bits(), 0];
            cursor[j] += 1;
        });
    }
    done(head as u32);
}

#[cfg(test)]
mod segment_tests;
