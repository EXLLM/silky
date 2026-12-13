//! 只处理图集未命中的路径。边、任务和掩码各用一个跨帧复用的缓冲。
//! 任务按段分配，末尾不满 64 个块的工作组不跨到下一段。
use super::*;

static SEGMENTS: Wgsl = wgsl!("src/renderer/path_segments.wgsl");
const CELL_BYTES: u64 = 32;
const PART: usize = 128;

#[derive(Default)]
struct Batch {
    tiles: Vec<PathTile>,
    packed: Vec<[u32; 4]>,
    jobs: Vec<[u32; 4]>,
    cells: u32,
}

pub(super) struct Segments {
    batch: Batch,
    max_bytes: u64,
    max_jobs: u32,
    pipes: Option<Hot<Pipes>>,
    buffers: Option<Buffers>,
}

impl Segments {
    pub fn new(device: &wgpu::Device, adapter: &wgpu::Adapter) -> Option<Self> {
        use wgpu::DownlevelFlags as Flags;
        let limits = device.limits();
        let flags = adapter.get_downlevel_capabilities().flags;
        if !flags.contains(Flags::COMPUTE_SHADERS | Flags::FRAGMENT_STORAGE)
            || limits.max_storage_buffers_per_shader_stage < 3
            || limits.max_compute_workgroup_size_x < 64 || limits.max_compute_invocations_per_workgroup < 64 {
            return None;
        }
        // 掩码比输入大得多，限制单帧高水位。超额的路径仍能走数据贴图。
        let max_bytes = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size).min(32 << 20);
        if max_bytes < 1024 { return None; }
        Some(Self {
            batch: Batch::default(), max_bytes, max_jobs: limits.max_compute_workgroups_per_dimension,
            pipes: None, buffers: None,
        })
    }

    pub fn clear(&mut self) {
        self.batch.tiles.clear();
        self.batch.packed.clear();
        self.batch.jobs.clear();
        self.batch.cells = 0;
    }

    pub fn trim(&mut self) {
        self.batch = Batch::default();
        self.buffers = None;
    }

    pub fn refresh(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if let Some(pipes) = &mut self.pipes {
            if pipes.refresh(device, || Pipes::new(device, format)) {
                self.buffers = None;
            }
        }
    }

    // 先预算，再写任务。预算失败时回退单条路径，不影响本批已放好的内容。
    pub fn push(&mut self, rect: [f32; 4], edges: &[[f32; 4]], local: impl Fn(&[f32; 4]) -> [f32; 4]) -> bool {
        if !(6..=4096).contains(&edges.len()) { return false; }
        let [_, _, w, h] = rect;
        let (width, height) = (w as u32, h as u32);
        let cols = width.div_ceil(16);
        let mut pieces = 0u64;
        let mut ranges = [(height, 0u32); 32];
        for (chunk, range) in edges.chunks(PART).zip(&mut ranges) {
            for edge in chunk {
                let [x, y, u, v] = local(edge);
                if ![x, y, u, v].iter().all(|a| a.is_finite() && a.abs() < 1e29) { return false; }
                if y == v { continue; }
                let lo = (y.min(v).floor() as u32).min(height);
                let hi = (y.max(v).ceil() as u32).min(height);
                pieces += u64::from(hi - lo);
                range.0 = range.0.min(lo);
                range.1 = range.1.max(hi);
            }
        }
        // 稀疏轮廓（如圆）逐行读几条边就够了。小块直接积分，不开计算通道。
        if pieces < 6 * u64::from(height) { return false; }
        let work = u64::from(width) * u64::from(height) * edges.len() as u64;
        let parts = if work < 2_100_000 { 0 } else { edges.len().div_ceil(PART) };
        let batch = &mut self.batch;
        let head = batch.packed.len();
        let start = head + 1 + parts;
        if (start + edges.len()) as u64 * 16 > self.max_bytes { return false; }
        let mut spans = [[0u32; 4]; 32];
        let mut cells = u64::from(batch.cells);
        let mut jobs = batch.jobs.len() as u64;
        for (span, &(lo, hi)) in spans[..parts].iter_mut().zip(&ranges) {
            let (first, rows) = if edges.len() >= 512 { (lo, hi.saturating_sub(lo)) } else { (0, height) };
            let count = u64::from(rows) * u64::from(cols);
            *span = [first, count as u32, cells as u32, 0];
            cells += count;
            jobs += count.div_ceil(64);
        }
        if cells * CELL_BYTES > self.max_bytes || jobs > u64::from(self.max_jobs) || jobs * 16 > self.max_bytes {
            return false;
        }
        batch.packed.push([start as u32, edges.len() as u32, cols, parts as u32]);
        batch.packed.extend_from_slice(&spans[..parts]);
        for edge in edges {
            let [x, y, u, v] = local(edge);
            let slope = if y == v { 0.0 } else { (u - x) / (v - y) };
            if !slope.is_finite() {
                batch.packed.truncate(head);
                return false;
            }
            batch.packed.push([x, y, slope, v].map(f32::to_bits));
        }
        for (part, span) in spans[..parts].iter().enumerate() {
            for offset in (0..span[1]).step_by(64) {
                batch.jobs.push([head as u32, offset, part as u32, 0]);
            }
        }
        batch.cells = cells as u32;
        batch.tiles.push(PathTile { rect, head: head as u32 });
        true
    }

    pub fn counts(&self) -> (usize, usize) {
        let direct = self.batch.tiles.iter().filter(|tile| self.batch.packed[tile.head as usize][3] == 0).count();
        (direct, self.batch.tiles.len() - direct)
    }

    pub fn tiles(&self) -> &[PathTile] { &self.batch.tiles }

    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder,
                   globals: &wgpu::Buffer, format: wgpu::TextureFormat) {
        let batch = &self.batch;
        if batch.tiles.is_empty() { return; }
        let pipes = self.pipes.get_or_insert_with(|| Hot::new(device, || Pipes::new(device, format)));
        let needed = [batch.packed.len() as u64 * 16, batch.cells as u64 * CELL_BYTES, batch.jobs.len() as u64 * 16];
        if self.buffers.as_ref().is_none_or(|b| b.storage.iter().zip(needed).any(|(buf, n)| buf.size() < n)) {
            let storage = std::array::from_fn(|i| {
                if let Some(old) = &self.buffers {
                    if old.storage[i].size() >= needed[i] { return old.storage[i].clone(); }
                }
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(["path_edges", "path_masks", "path_jobs"][i]),
                    size: needed[i].max(1024).next_power_of_two().min(self.max_bytes),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            });
            let bind = |layout: wgpu::BindGroupLayout, bindings: [(u32, &wgpu::Buffer); 3]| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("path_segments"), layout: &layout,
                    entries: &bindings.map(|(binding, buf)| wgpu::BindGroupEntry { binding, resource: buf.as_entire_binding() }),
                })
            };
            let draw = bind(pipes.draw.get_bind_group_layout(0), [(0, globals), (2, &storage[0]), (3, &storage[1])]);
            let compute = bind(pipes.compute.get_bind_group_layout(0), [(2, &storage[0]), (4, &storage[1]), (5, &storage[2])]);
            self.buffers = Some(Buffers { storage, draw, compute });
        }
        let buffers = self.buffers.as_ref().unwrap();
        queue.write_buffer(&buffers.storage[0], 0, bytemuck::cast_slice(&batch.packed));
        if !batch.jobs.is_empty() {
            queue.write_buffer(&buffers.storage[2], 0, bytemuck::cast_slice(&batch.jobs));
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("path_partition"), timestamp_writes: None });
            pass.set_pipeline(&pipes.compute);
            pass.set_bind_group(0, &buffers.compute, &[]);
            pass.dispatch_workgroups(batch.jobs.len() as u32, 1, 1);
        }
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass, first: u32) {
        if self.batch.tiles.is_empty() { return; }
        pass.set_pipeline(&self.pipes.as_ref().unwrap().draw);
        pass.set_bind_group(0, &self.buffers.as_ref().unwrap().draw, &[]);
        pass.draw(0..4, first..first + self.batch.tiles.len() as u32);
    }
}

struct Buffers {
    storage: [wgpu::Buffer; 3],
    draw: wgpu::BindGroup,
    compute: wgpu::BindGroup,
}

struct Pipes {
    draw: wgpu::RenderPipeline,
    compute: wgpu::ComputePipeline,
}

impl Pipes {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = silky_shader::join(&[&PATH, &SEGMENTS]).module(device, "path_segments");
        let draw = render_pipeline(device, None, format, &module, "fs_segments");
        let compute = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("path_partition"), layout: None, module: &module, entry_point: Some("build_bins"),
            compilation_options: Default::default(), cache: None,
        });
        Self { draw, compute }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_fallback_preserves_pending_work() {
        let mut gpu = Segments {
            batch: Batch::default(), max_bytes: 32 << 20, max_jobs: 65535, pipes: None, buffers: None,
        };
        let rect = [0.0, 0.0, 257.0, 128.0];
        let edge = [0.0, 0.0, 1.0, 128.0];
        assert!(!gpu.push(rect, &[edge; 5], |e| *e));
        assert!(gpu.push(rect, &[edge; 8], |e| *e));
        assert!(gpu.batch.jobs.is_empty());
        let mut edges = vec![edge; 4096];
        for e in &mut edges[..128] { *e = [0.0, 33.25, 1.0, 35.5]; }
        // 第 2 段完全落在块外，不发任何任务。
        for e in &mut edges[128..256] { *e = [0.0, -2.0, 1.0, -1.0]; }
        assert!(gpu.push(rect, &edges, |e| *e));
        assert_eq!(gpu.batch.cells, 17 * (3 + 30 * 128));
        assert_eq!(gpu.batch.jobs.len(), 1 + 30 * 34);
        let before = gpu.batch.packed.clone();
        gpu.max_jobs = gpu.batch.jobs.len() as u32;
        assert!(!gpu.push(rect, &edges, |e| *e));
        gpu.max_jobs = 65535;
        gpu.max_bytes = u64::from(gpu.batch.cells) * CELL_BYTES;
        assert!(!gpu.push(rect, &edges, |e| *e));
        edges.push(edge);
        assert!(!gpu.push(rect, &edges, |e| *e));
        assert_eq!(gpu.batch.packed, before);
        assert_eq!(gpu.tiles().len(), 2);
        gpu.clear();
        assert!(gpu.tiles().is_empty() && gpu.batch.jobs.is_empty() && gpu.batch.cells == 0);
    }
}
