//! 在显卡上跑 Depth Anything V2 Small：DINOv2 ViT-S/14 编码 + DPT 解码，按原版的结构（facebookresearch/dinov2、Depth-Anything-V2）。
//!
//! - 设备自己建一个（无窗口）：推理一次几十毫秒，不跟界面抢同一个队列；分几段提交、每段等完，界面那边的活能插进来；
//! - 权重整份放一个只读存储缓冲，卷积的权重读进来时排成 OHWI（k 沿输入通道连续）、转置卷积排成 I·kh·kw·O；
//!   激活值都放一个读写的“场地”缓冲，各张中间结果按计划（Plan）分到里面不同的区间，用完的区间给后面的复用；
//! - 每一步的参数排进一个 uniform 缓冲，按动态偏移取：整趟推理只有一个 bind group；
//! - 所有全连接、卷积、注意力都是 matmul.wgsl 那一个分块矩阵乘（im2col 不落地，激活、LayerScale、残差都在收尾里做），
//!   另外只有 LayerNorm、softmax、加位置编码、双线性放大几个小内核；
//! - 解码头最大的两张中间图不落地：输出前那两层 3×3 卷积读输入时现做双线性放大（A_UP），最后的 1×1 卷积在收尾里按行点乘（C_DOT）。
//!   融合块里放大之后的 1×1 卷积挪到放大之前做（两者都是线性的、插值权重和为 1，结果一样），少算四倍

use std::collections::HashMap;
use std::sync::Arc;

use crate::tensors;

/// ViT-S 的宽度、头数、层数
const DIM: u32 = 384;
const HEADS: u32 = 6;
const HEAD_DIM: u32 = 64;
const DEPTH: usize = 12;
const PATCH: u32 = 14;
/// 预训练时的块网格（位置编码按 37×37 训练）
const GRID: u32 = 37;
/// 送进解码头的是这几层的输出
const TAPS: [usize; 4] = [2, 5, 8, 11];
const HEAD_CH: [u32; 4] = [48, 96, 192, 384];
/// 注意力分数矩阵（头数 × 记号数²）最多占这么多个 f32：记号多时分几趟，一趟算几个头
const SCORES_BUDGET: u64 = 12 << 20;
/// 每步参数在 uniform 缓冲里占的字节（动态偏移的对齐）
const PARAM_STRIDE: u64 = 256;
/// 场地缓冲里各区间按这么多个 f32 对齐（256 字节）
const ALIGN: u32 = 64;
/// 每段提交这么多步，等它做完再提交下一段
const CHUNK: usize = 24;

const A_CONV: u32 = 1;
const A_UP: u32 = 2;
const A_RELU: u32 = 4;
const B_ARENA: u32 = 8;
const BIAS: u32 = 16;
const GAMMA: u32 = 32;
const RES: u32 = 64;
const RES2: u32 = 128;
const C_SCATTER: u32 = 256;
const C_DOT: u32 = 512;
const ACT_GELU: u32 = 1;
const ACT_RELU: u32 = 2;

/// 与 matmul.wgsl 的 Mm 一一对应
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Mm {
    m: u32,
    n: u32,
    k: u32,
    flags: u32,
    a_off: u32,
    a_rs: u32,
    a_bs: u32,
    cin: u32,
    ih: u32,
    iw: u32,
    ow: u32,
    kw: u32,
    stride: u32,
    pad: u32,
    uh: u32,
    uw: u32,
    ry: f32,
    rx: f32,
    b_off: u32,
    b_sk: u32,
    b_sn: u32,
    b_bs: u32,
    bias_off: u32,
    gamma_off: u32,
    res_off: u32,
    res2_off: u32,
    res_rs: u32,
    c_off: u32,
    c_rs: u32,
    c_bs: u32,
    act: u32,
    alpha: f32,
    ct_s: u32,
    ct_cout: u32,
    ct_iw: u32,
    dot_off: u32,
    dot_bias: f32,
    _pad: [u32; 3],
}

/// 与 rows.wgsl 的 Rows 一一对应
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Rows {
    rows: u32,
    len: u32,
    in_off: u32,
    in_rs: u32,
    out_off: u32,
    out_rs: u32,
    w_off: u32,
    b_off: u32,
    eps: f32,
    _pad: [u32; 3],
}

/// 与 shape.wgsl 的 Shape 一一对应
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Shape {
    total: u32,
    c: u32,
    src: u32,
    dst: u32,
    ih: u32,
    iw: u32,
    oh: u32,
    ow: u32,
    ry: f32,
    rx: f32,
    cls: u32,
    _pad: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kernel {
    Matmul,
    LayerNorm,
    Softmax,
    Embed,
    Upsample,
}

struct Op {
    kernel: Kernel,
    params: [u8; PARAM_STRIDE as usize],
    groups: [u32; 3],
}

fn op<T: bytemuck::Pod>(kernel: Kernel, p: &T, groups: [u32; 3]) -> Op {
    let mut params = [0u8; PARAM_STRIDE as usize];
    let b = bytemuck::bytes_of(p);
    params[..b.len()].copy_from_slice(b);
    Op { kernel, params, groups }
}

/// 逐元素的内核铺多少个工作组：一维装不下就折成两维（着色器按 x + y·宽 还原下标）
fn spread(total: u32) -> [u32; 3] {
    let groups = total.div_ceil(256);
    if groups <= 65535 { [groups.max(1), 1, 1] } else { [65535, groups.div_ceil(65535), 1] }
}

/// 场地缓冲里的区间：首次适配、相邻的空闲区间合并，记下用到的最高处
#[derive(Default)]
struct Alloc {
    free: Vec<(u32, u32)>,
    top: u32,
}

impl Alloc {
    fn get(&mut self, n: u32) -> u32 {
        let n = n.div_ceil(ALIGN) * ALIGN;
        if let Some(i) = self.free.iter().position(|&(_, len)| len >= n) {
            let (off, len) = self.free[i];
            if len == n {
                self.free.remove(i);
            } else {
                self.free[i] = (off + n, len - n);
            }
            return off;
        }
        // 紧挨着顶上的空闲区间接着往上长
        if let Some(&(off, len)) = self.free.last().filter(|&&(off, len)| off + len == self.top) {
            self.free.pop();
            self.top = off + n;
            let _ = len;
            return off;
        }
        let off = self.top;
        self.top += n;
        off
    }

    fn put(&mut self, off: u32, n: u32) {
        let n = n.div_ceil(ALIGN) * ALIGN;
        let i = self.free.partition_point(|&(o, _)| o < off);
        self.free.insert(i, (off, n));
        if i + 1 < self.free.len() && self.free[i].0 + self.free[i].1 == self.free[i + 1].0 {
            self.free[i].1 += self.free[i + 1].1;
            self.free.remove(i + 1);
        }
        if i > 0 && self.free[i - 1].0 + self.free[i - 1].1 == self.free[i].0 {
            self.free[i - 1].1 += self.free[i].1;
            self.free.remove(i);
        }
    }
}

/// 场地里的一张特征图（HWC）
#[derive(Clone, Copy, Debug)]
struct Fm {
    off: u32,
    h: u32,
    w: u32,
    c: u32,
}

impl Fm {
    fn len(&self) -> u32 {
        self.h * self.w * self.c
    }
}

/// 权重缓冲里各张量的位置（f32 个数）与原来的形状
pub(crate) struct Weights {
    index: HashMap<String, (u32, Vec<usize>)>,
    /// 位置编码（1 + 37² 个记号 × 384），按块网格插值时要在 CPU 上用
    pos: Vec<f32>,
    /// 最后那层 1×1 卷积的偏置（一个数，进 C_DOT 的参数）
    out_bias: f32,
}

impl Weights {
    fn at(&self, name: &str) -> Result<u32, String> {
        self.index.get(name).map(|(o, _)| *o).ok_or_else(|| format!("权重里没有 {name}"))
    }

    fn shape(&self, name: &str) -> Result<&[usize], String> {
        self.index.get(name).map(|(_, s)| s.as_slice()).ok_or_else(|| format!("权重里没有 {name}"))
    }

    fn has(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }
}

/// 读权重时检查的形状（其余用到的在排计划时按需要的形状检查）
fn expected_shapes() -> Vec<(String, Vec<usize>)> {
    let d = DIM as usize;
    let mut v = vec![
        ("pretrained.patch_embed.proj.weight".to_owned(), vec![d, 3, 14, 14]),
        ("pretrained.patch_embed.proj.bias".to_owned(), vec![d]),
        ("pretrained.cls_token".to_owned(), vec![1, 1, d]),
        ("pretrained.pos_embed".to_owned(), vec![1, (GRID * GRID + 1) as usize, d]),
        ("pretrained.norm.weight".to_owned(), vec![d]),
        ("pretrained.norm.bias".to_owned(), vec![d]),
        ("depth_head.scratch.output_conv2.2.weight".to_owned(), vec![1, 32, 1, 1]),
        ("depth_head.scratch.output_conv2.2.bias".to_owned(), vec![1]),
    ];
    for i in 0..DEPTH {
        let b = format!("pretrained.blocks.{i}.");
        for (k, s) in [
            ("norm1.weight", vec![d]),
            ("norm1.bias", vec![d]),
            ("attn.qkv.weight", vec![3 * d, d]),
            ("attn.qkv.bias", vec![3 * d]),
            ("attn.proj.weight", vec![d, d]),
            ("attn.proj.bias", vec![d]),
            ("ls1.gamma", vec![d]),
            ("norm2.weight", vec![d]),
            ("norm2.bias", vec![d]),
            ("mlp.fc1.weight", vec![4 * d, d]),
            ("mlp.fc1.bias", vec![4 * d]),
            ("mlp.fc2.weight", vec![d, 4 * d]),
            ("mlp.fc2.bias", vec![d]),
            ("ls2.gamma", vec![d]),
        ] {
            v.push((format!("{b}{k}"), s));
        }
    }
    v
}

fn f32s(bytes: &[u8]) -> impl Iterator<Item = f32> + '_ {
    bytes.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c))
}

/// 一个张量按显卡上要的排布写进 dst：核大于 1×1 的 4 维权重把第二维挪到最后——
/// 卷积 [O, I, kh, kw] → [O, kh, kw, I]（im2col 的 k 沿输入通道连续），转置卷积 [I, O, kh, kw] → [I, kh, kw, O]（散开时沿输出通道连续）；其余原样
fn pack(shape: &[usize], src: &[u8], dst: &mut [f32]) {
    let v: Vec<f32> = f32s(src).collect();
    match *shape {
        [a, b, kh, kw] if kh * kw > 1 => {
            for i in 0..a {
                for j in 0..b {
                    for y in 0..kh {
                        for x in 0..kw {
                            let from = ((i * b + j) * kh + y) * kw + x;
                            dst[((i * kh + y) * kw + x) * b + j] = v[from];
                        }
                    }
                }
            }
        }
        _ => dst[..v.len()].copy_from_slice(&v),
    }
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

/// 设备与几个计算管线：按一串步骤在一块场地上算（见 execute）
struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    pipes: HashMap<Kernel, wgpu::ComputePipeline>,
    max_binding: u64,
    /// 显卡报的错（显存不够、设备丢了）：wgpu 默认直接 panic，在应用的进程里就是整个退出，这里记下来、当这次推理失败
    error: Arc<std::sync::Mutex<Option<String>>>,
}

pub(crate) struct Net {
    gpu: Gpu,
    weights: wgpu::Buffer,
    w: Weights,
}

/// 推理的计划：各步、场地多大、输入输出在哪
struct Plan {
    ops: Vec<Op>,
    size: u32,
    img: u32,
    pos: u32,
    out: Fm,
}

impl Gpu {
    /// 无窗口地建一个能跑计算着色器、存储缓冲至少 need 字节的设备
    fn new(need: u64) -> Result<Self, String> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY | wgpu::Backends::GL);
        let instance = wgpu::Instance::new(desc);
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() }))
            .map_err(|e| format!("找不到显卡：{e}"))?;
        if !adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS) {
            return Err("这块显卡不支持计算着色器".into());
        }
        let have = adapter.limits();
        let max_binding = have.max_storage_buffer_binding_size.min(have.max_buffer_size);
        if max_binding < need || have.max_compute_invocations_per_workgroup < 256 || have.max_compute_workgroup_storage_size < 8320 {
            return Err("这块显卡的存储缓冲太小，跑不了深度模型".into());
        }
        let limits = wgpu::Limits { max_storage_buffer_binding_size: max_binding, max_buffer_size: max_binding, ..wgpu::Limits::downlevel_defaults() };
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("silky_depth"), required_limits: limits, ..Default::default() }))
            .map_err(|e| format!("建不了显卡设备：{e}"))?;
        let error = Arc::new(std::sync::Mutex::new(None));
        let keep = |slot: &Arc<std::sync::Mutex<Option<String>>>, e: String| {
            slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
        };
        let (e1, e2) = (error.clone(), error.clone());
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| keep(&e1, format!("显卡出错：{e}"))));
        device.set_device_lost_callback(move |_, why| keep(&e2, format!("显卡设备丢了：{why}")));

        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("depth"),
            entries: &[
                storage(0, false),
                storage(1, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("depth"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let mut pipes = HashMap::new();
        // 不接热重载（silky_shader）：每张图只推理一次、结果缓存成 .depth2.png，没有每帧可换的地方，
        // 中途换核会让新旧深度图出自两种算法；核的改动按测试里对 PyTorch 参考的对照来验，不靠眼看
        for (src, entries) in [
            (include_str!("shaders/matmul.wgsl"), &[("matmul", Kernel::Matmul)][..]),
            (include_str!("shaders/rows.wgsl"), &[("layernorm", Kernel::LayerNorm), ("softmax", Kernel::Softmax)][..]),
            (include_str!("shaders/shape.wgsl"), &[("embed", Kernel::Embed), ("upsample", Kernel::Upsample)][..]),
        ] {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("depth"), source: wgpu::ShaderSource::Wgsl(src.into()) });
            for &(entry, kernel) in entries {
                let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pl),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                });
                pipes.insert(kernel, pipe);
            }
        }
        Ok(Self { device, queue, layout, pipes, max_binding, error })
    }

    /// 到这里为止显卡报过错没有（报过就当失败）
    fn check(&self) -> Result<(), String> {
        match self.error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// 只读的存储缓冲，内容由 fill 按字节偏移一段段写进去（映射出来的只能写）
    fn weights(&self, floats: u64, fill: impl FnOnce(&mut wgpu::BufferViewMut)) -> wgpu::Buffer {
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("depth_weights"), size: floats.max(1) * 4, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: true });
        // 显存不够时缓冲建不出来、映射不了：不填，错误由 check 报出来
        if let Ok(mut view) = buf.slice(..).get_mapped_range_mut() {
            fill(&mut view);
        }
        buf.unmap();
        buf
    }

    /// 在 size 个 f32 的场地上依次做 ops：先把 inputs（偏移、内容）写进场地，做完读回 out（偏移、个数）
    fn execute(&self, weights: &wgpu::Buffer, ops: &[Op], size: u32, inputs: &[(u32, &[f32])], out: (u32, u32)) -> Result<Vec<f32>, String> {
        let bytes = u64::from(size.max(1)) * 4;
        if bytes > self.max_binding {
            return Err("这张图太大，显卡上放不下".into());
        }
        self.check()?;
        let arena = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("depth_arena"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("depth_params"),
            size: ops.len().max(1) as u64 * PARAM_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let all: Vec<u8> = ops.iter().flat_map(|o| o.params).collect();
        self.queue.write_buffer(&params, 0, &all);
        for (off, data) in inputs {
            self.queue.write_buffer(&arena, u64::from(*off) * 4, bytemuck::cast_slice(data));
        }
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("depth"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: arena.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: weights.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &params, offset: 0, size: wgpu::BufferSize::new(PARAM_STRIDE) }),
                },
            ],
        });
        let out_bytes = u64::from(out.1.max(1)) * 4;
        let read = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("depth_read"),
            size: out_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let chunks = ops.len().div_ceil(CHUNK).max(1);
        for c in 0..chunks {
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("depth") });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("depth"), timestamp_writes: None });
                for (i, o) in ops.iter().enumerate().skip(c * CHUNK).take(CHUNK) {
                    pass.set_pipeline(&self.pipes[&o.kernel]);
                    pass.set_bind_group(0, &bind, &[(i as u64 * PARAM_STRIDE) as u32]);
                    pass.dispatch_workgroups(o.groups[0], o.groups[1], o.groups[2]);
                }
            }
            if c + 1 == chunks {
                enc.copy_buffer_to_buffer(&arena, u64::from(out.0) * 4, &read, 0, out_bytes);
            }
            self.queue.submit([enc.finish()]);
            self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("显卡出错：{e}"))?;
            self.check()?;
        }
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("显卡出错：{e}"))?;
        rx.recv().map_err(|_| "读不回结果".to_owned())?.map_err(|e| format!("读不回结果：{e}"))?;
        let view = slice.get_mapped_range().map_err(|e| format!("{e}"))?;
        let mut v = bytemuck::cast_slice::<u8, f32>(&view).to_vec();
        drop(view);
        read.unmap();
        self.check()?;
        v.truncate(out.1 as usize);
        Ok(v)
    }
}

/// 核对头与形状（不占显卡），排好权重缓冲里的位置：返回张量表、要写进缓冲的名字（按名字排）、缓冲的总长（f32 个数）、Weights
fn layout(file: &[u8]) -> Result<(HashMap<String, tensors::Tensor>, Vec<String>, u64, Weights), String> {
    let t = tensors::parse(file)?;
    for (name, shape) in expected_shapes() {
        match t.get(&name) {
            Some(x) if x.shape == shape => {}
            Some(x) => return Err(format!("{name} 的形状是 {:?}，应为 {shape:?}", x.shape)),
            None => return Err("不是 Depth Anything V2 Small 的权重".into()),
        }
    }
    let mut names: Vec<String> = t.keys().filter(|k| k.starts_with("pretrained.") || k.starts_with("depth_head.")).cloned().collect();
    names.sort();
    let mut index = HashMap::new();
    let mut total = 0u64;
    for n in &names {
        let len = u64::try_from(t[n].len()).map_err(|_| "张量太大")?;
        index.insert(n.clone(), (u32::try_from(total).map_err(|_| "权重太大")?, t[n].shape.clone()));
        total += len.div_ceil(u64::from(ALIGN)) * u64::from(ALIGN);
    }
    let pos = f32s(&file[t["pretrained.pos_embed"].bytes.clone()]).collect();
    let out_bias = f32s(&file[t["depth_head.scratch.output_conv2.2.bias"].bytes.clone()]).next().unwrap_or(0.0);
    Ok((t, names, total, Weights { index, pos, out_bias }))
}

/// 只核对权重文件：头、形状，还有推理时用到的张量（按标准的 37×37 块网格排一遍计划，不占显卡）。导入模型时用它把关
pub(crate) fn check(file: &[u8]) -> Result<(), String> {
    let (_, _, _, w) = layout(file)?;
    plan(&w, GRID, GRID).map(drop)
}

impl Net {
    /// 读进来的整个权重文件 → 显卡上的权重
    pub(crate) fn new(file: &[u8]) -> Result<Self, String> {
        let (t, names, total, w) = layout(file)?;
        // 场地最大的时候（长边 1036 的输入）约 100 MB
        let gpu = Gpu::new((total * 4).max(128 << 20))?;
        let weights = gpu.weights(total, |view| {
            let mut tmp = Vec::new();
            for n in &names {
                let (off, shape) = &w.index[n];
                let x = &t[n];
                tmp.clear();
                tmp.resize(x.len(), 0.0);
                pack(shape, &file[x.bytes.clone()], &mut tmp);
                let at = *off as usize * 4;
                view.slice(at..at + tmp.len() * 4).copy_from_slice(bytemuck::cast_slice(&tmp));
            }
        });
        gpu.check()?;
        Ok(Self { gpu, weights, w })
    }

    /// img：gh·14 × gw·14 的 HWC 图（已按均值方差归一化）。返回同样大小的相对逆深度（越近越大）
    pub(crate) fn run(&self, img: &[f32], gh: u32, gw: u32) -> Result<Vec<f32>, String> {
        if gh == 0 || gw == 0 || img.len() != (gh * PATCH * gw * PATCH * 3) as usize {
            return Err("输入的尺寸不对".into());
        }
        let plan = plan(&self.w, gh, gw)?;
        let pos = pos_table(&self.w.pos, gh, gw);
        self.gpu.execute(&self.weights, &plan.ops, plan.size, &[(plan.img, img), (plan.pos, &pos)], (plan.out.off, plan.out.len()))
    }
}

/// 块网格是 gh×gw 时的位置编码：37×37 的原样用，别的按 DINOv2 的 interpolate_pos_encoding
/// （PyTorch 的 bicubic，A = −0.75，不抗锯齿，按 scale_factor = (g + 0.1) / 37 取坐标，下标夹在边上）
fn pos_table(pos: &[f32], gh: u32, gw: u32) -> Vec<f32> {
    let d = DIM as usize;
    if (gh, gw) == (GRID, GRID) {
        return pos.to_vec();
    }
    let n = GRID as usize;
    // 每个输出位置取的 4 个下标与权重
    let taps = |out: u32| -> Vec<([usize; 4], [f32; 4])> {
        let scale = (1.0 / ((f64::from(out) + 0.1) / f64::from(GRID))) as f32;
        (0..out)
            .map(|o| {
                let real = scale * (o as f32 + 0.5) - 0.5;
                let i = (real.floor() as i64).min(n as i64 - 1);
                let t = (real - i as f32).clamp(0.0, 1.0);
                const A: f32 = -0.75;
                let near = |x: f32| ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
                let far = |x: f32| ((A * x - 5.0 * A) * x + 8.0 * A) * x - 4.0 * A;
                let w = [far(t + 1.0), near(t), near(1.0 - t), far(2.0 - t)];
                let idx = [0, 1, 2, 3].map(|j| (i - 1 + j).clamp(0, n as i64 - 1) as usize);
                (idx, w)
            })
            .collect()
    };
    let (ys, xs) = (taps(gh), taps(gw));
    let mut out = vec![0.0; (1 + gh as usize * gw as usize) * d];
    out[..d].copy_from_slice(&pos[..d]);
    let grid = &pos[d..];
    for (oy, (yi, yw)) in ys.iter().enumerate() {
        for (ox, (xi, xw)) in xs.iter().enumerate() {
            let dst = &mut out[d + (oy * gw as usize + ox) * d..][..d];
            for (a, &y) in yi.iter().enumerate() {
                for (b, &x) in xi.iter().enumerate() {
                    let w = yw[a] * xw[b];
                    let src = &grid[(y * n + x) * d..][..d];
                    for (o, s) in dst.iter_mut().zip(src) {
                        *o += w * s;
                    }
                }
            }
        }
    }
    out
}

struct Builder<'a> {
    w: &'a Weights,
    ops: Vec<Op>,
    a: Alloc,
}

impl Builder<'_> {
    fn alloc(&mut self, h: u32, w: u32, c: u32) -> Fm {
        Fm { off: self.a.get(h * w * c), h, w, c }
    }

    fn free(&mut self, x: Fm) {
        self.a.put(x.off, x.len());
    }

    fn mm(&mut self, p: Mm, batch: u32) {
        debug_assert!(p.flags & C_DOT == 0 || p.n <= 64);
        self.ops.push(op(Kernel::Matmul, &p, [p.n.div_ceil(64), p.m.div_ceil(64), batch]));
    }

    fn rows(&mut self, kernel: Kernel, p: Rows) {
        self.ops.push(op(kernel, &p, [p.rows, 1, 1]));
    }

    /// x 的每一行 LayerNorm 到 out
    fn layernorm(&mut self, rows: u32, x: u32, out: u32, name: &str) -> Result<(), String> {
        let p = Rows { rows, len: DIM, in_off: x, in_rs: DIM, out_off: out, out_rs: DIM, w_off: self.w.at(&format!("{name}.weight"))?, b_off: self.w.at(&format!("{name}.bias"))?, eps: 1e-6, ..Default::default() };
        self.rows(Kernel::LayerNorm, p);
        Ok(())
    }

    /// 全连接 out = x·Wᵀ + b（x 有 rows 行、k 列），extra 改收尾
    fn linear(&mut self, rows: u32, x: u32, k: u32, name: &str, out: u32, extra: impl FnOnce(&mut Mm)) -> Result<(), String> {
        let n = *self.w.shape(&format!("{name}.weight"))?.first().ok_or("形状不对")? as u32;
        let mut p = Mm {
            m: rows,
            n,
            k,
            flags: BIAS,
            a_off: x,
            a_rs: k,
            b_off: self.w.at(&format!("{name}.weight"))?,
            b_sk: 1,
            b_sn: k,
            bias_off: self.w.at(&format!("{name}.bias"))?,
            c_off: out,
            c_rs: n,
            alpha: 1.0,
            ..Default::default()
        };
        extra(&mut p);
        self.mm(p, 1);
        Ok(())
    }

    /// 卷积（权重 [cout, x.c, k, k]，有偏置就加），步长 stride、补边 pad。up 为 Some 时输入是 x 双线性放大到 up 之后的那张
    #[allow(clippy::too_many_arguments)]
    fn conv(&mut self, x: Fm, name: &str, stride: u32, pad: u32, relu_in: bool, up: Option<(u32, u32)>, res: Option<Fm>, res2: Option<Fm>) -> Result<Fm, String> {
        let shape = self.w.shape(&format!("{name}.weight"))?.to_vec();
        let [cout, cin, k, k2] = shape[..] else { return Err(format!("{name} 不是卷积")) };
        if cin as u32 != x.c || k != k2 {
            return Err(format!("{name} 的形状 {shape:?} 与输入的 {} 个通道对不上", x.c));
        }
        let (cout, k) = (cout as u32, k as u32);
        let (ih, iw) = up.unwrap_or((x.h, x.w));
        let (oh, ow) = ((ih + 2 * pad - k) / stride + 1, (iw + 2 * pad - k) / stride + 1);
        let out = self.alloc(oh, ow, cout);
        let bias = format!("{name}.bias");
        let mut p = Mm {
            m: oh * ow,
            n: cout,
            k: k * k * x.c,
            flags: if relu_in { A_RELU } else { 0 },
            b_off: self.w.at(&format!("{name}.weight"))?,
            b_sk: 1,
            b_sn: k * k * x.c,
            res_rs: cout,
            c_off: out.off,
            c_rs: cout,
            alpha: 1.0,
            ..Default::default()
        };
        if self.w.has(&bias) {
            p.flags |= BIAS;
            p.bias_off = self.w.at(&bias)?;
        }
        if k == 1 && stride == 1 && pad == 0 && up.is_none() {
            (p.a_off, p.a_rs) = (x.off, x.c);
        } else {
            p.flags |= A_CONV;
            (p.a_off, p.cin, p.ih, p.iw, p.ow, p.kw, p.stride, p.pad) = (x.off, x.c, x.h, x.w, ow, k, stride, pad);
            if let Some((uh, uw)) = up {
                p.flags |= A_UP;
                (p.uh, p.uw) = (uh, uw);
                (p.ry, p.rx) = (ratio(x.h, uh), ratio(x.w, uw));
            }
        }
        for (r, flag) in [(res, RES), (res2, RES2)] {
            if let Some(r) = r {
                debug_assert_eq!((r.h, r.w, r.c), (oh, ow, cout));
                p.flags |= flag;
                if flag == RES { p.res_off = r.off } else { p.res2_off = r.off }
            }
        }
        self.mm(p, 1);
        Ok(out)
    }

    /// 残差卷积单元：conv2(relu(conv1(relu(x)))) + x（+ extra）
    fn rcu(&mut self, x: Fm, name: &str, extra: Option<Fm>) -> Result<Fm, String> {
        let t = self.conv(x, &format!("{name}.conv1"), 1, 1, true, None, None, None)?;
        let out = self.conv(t, &format!("{name}.conv2"), 1, 1, true, None, Some(x), extra)?;
        self.free(t);
        Ok(out)
    }

    fn upsample(&mut self, x: Fm, h: u32, w: u32) -> Fm {
        let out = self.alloc(h, w, x.c);
        let p = Shape { total: out.len(), c: x.c, src: x.off, dst: out.off, ih: x.h, iw: x.w, oh: h, ow: w, ry: ratio(x.h, h), rx: ratio(x.w, w), ..Default::default() };
        self.ops.push(op(Kernel::Upsample, &p, spread(p.total)));
        out
    }

    /// 融合块 n：(path + rcu1(skip)) → rcu2 → 1×1 卷积；to 为 Some 时再放大成 to（否则留给下一层现插）。用过的都放掉
    fn fuse(&mut self, n: u32, path: Option<Fm>, skip: Fm, to: Option<(u32, u32)>) -> Result<Fm, String> {
        let k = format!("depth_head.scratch.refinenet{n}");
        let x = match path {
            Some(p) => {
                let x = self.rcu(skip, &format!("{k}.resConfUnit1"), Some(p))?;
                self.free(p);
                self.free(skip);
                x
            }
            None => skip,
        };
        let y = self.rcu(x, &format!("{k}.resConfUnit2"), None)?;
        self.free(x);
        let z = self.conv(y, &format!("{k}.out_conv"), 1, 0, false, None, None, None)?;
        self.free(y);
        Ok(match to {
            Some((h, w)) => {
                let up = self.upsample(z, h, w);
                self.free(z);
                up
            }
            None => z,
        })
    }
}

/// align_corners=True 时输出坐标到输入坐标的比例
fn ratio(from: u32, to: u32) -> f32 {
    if to > 1 { (from - 1) as f32 / (to - 1) as f32 } else { 0.0 }
}

fn plan(w: &Weights, gh: u32, gw: u32) -> Result<Plan, String> {
    let mut b = Builder { w, ops: Vec::new(), a: Alloc::default() };
    let (c, np) = (DIM, gh * gw);
    let t = np + 1;
    let (ih, iw) = (gh * PATCH, gw * PATCH);
    let img = b.alloc(ih, iw, 3);
    let pos = b.alloc(t, 1, c);
    let x = b.alloc(t, 1, c);
    let kp = PATCH * PATCH * 3;
    b.mm(
        Mm {
            m: np,
            n: c,
            k: kp,
            flags: A_CONV | BIAS,
            a_off: img.off,
            cin: 3,
            ih,
            iw,
            ow: gw,
            kw: PATCH,
            stride: PATCH,
            b_off: w.at("pretrained.patch_embed.proj.weight")?,
            b_sk: 1,
            b_sn: kp,
            bias_off: w.at("pretrained.patch_embed.proj.bias")?,
            c_off: x.off + c,
            c_rs: c,
            alpha: 1.0,
            ..Default::default()
        },
        1,
    );
    let p = Shape { total: t * c, c, src: pos.off, dst: x.off, cls: w.at("pretrained.cls_token")?, ..Default::default() };
    b.ops.push(op(Kernel::Embed, &p, spread(p.total)));
    b.free(img);
    b.free(pos);

    let h = b.alloc(t, 1, c);
    let qkv = b.alloc(t, 1, 3 * c);
    let ao = b.alloc(t, 1, c);
    let per_pass = (SCORES_BUDGET / (u64::from(t) * u64::from(t))).clamp(1, u64::from(HEADS)) as u32;
    // 注意力分数与 MLP 的中间层不同时活着，共用一块
    let scratch_len = (u64::from(per_pass) * u64::from(t) * u64::from(t)).max(u64::from(t) * u64::from(4 * c));
    let scratch = b.a.get(u32::try_from(scratch_len).map_err(|_| "图太大")?);
    let mut feats = Vec::new();
    for i in 0..DEPTH {
        let k = format!("pretrained.blocks.{i}");
        b.layernorm(t, x.off, h.off, &format!("{k}.norm1"))?;
        b.linear(t, h.off, c, &format!("{k}.attn.qkv"), qkv.off, |_| {})?;
        let mut h0 = 0;
        while h0 < HEADS {
            let hn = per_pass.min(HEADS - h0);
            b.mm(
                Mm {
                    m: t,
                    n: t,
                    k: HEAD_DIM,
                    flags: B_ARENA,
                    a_off: qkv.off + h0 * HEAD_DIM,
                    a_rs: 3 * c,
                    a_bs: HEAD_DIM,
                    b_off: qkv.off + c + h0 * HEAD_DIM,
                    b_sk: 1,
                    b_sn: 3 * c,
                    b_bs: HEAD_DIM,
                    c_off: scratch,
                    c_rs: t,
                    c_bs: t * t,
                    alpha: 1.0 / (HEAD_DIM as f32).sqrt(),
                    ..Default::default()
                },
                hn,
            );
            b.rows(Kernel::Softmax, Rows { rows: hn * t, len: t, in_off: scratch, in_rs: t, ..Default::default() });
            b.mm(
                Mm {
                    m: t,
                    n: HEAD_DIM,
                    k: t,
                    flags: B_ARENA,
                    a_off: scratch,
                    a_rs: t,
                    a_bs: t * t,
                    b_off: qkv.off + 2 * c + h0 * HEAD_DIM,
                    b_sk: 3 * c,
                    b_sn: 1,
                    b_bs: HEAD_DIM,
                    c_off: ao.off + h0 * HEAD_DIM,
                    c_rs: c,
                    c_bs: HEAD_DIM,
                    alpha: 1.0,
                    ..Default::default()
                },
                hn,
            );
            h0 += hn;
        }
        let residual = |gamma: u32| {
            move |p: &mut Mm| {
                p.flags |= GAMMA | RES;
                (p.gamma_off, p.res_off, p.res_rs) = (gamma, x.off, c);
            }
        };
        b.linear(t, ao.off, c, &format!("{k}.attn.proj"), x.off, residual(w.at(&format!("{k}.ls1.gamma"))?))?;
        b.layernorm(t, x.off, h.off, &format!("{k}.norm2"))?;
        b.linear(t, h.off, c, &format!("{k}.mlp.fc1"), scratch, |p| p.act = ACT_GELU)?;
        b.linear(t, scratch, 4 * c, &format!("{k}.mlp.fc2"), x.off, residual(w.at(&format!("{k}.ls2.gamma"))?))?;
        if TAPS.contains(&i) {
            let f = b.alloc(gh, gw, c);
            b.layernorm(np, x.off + c, f.off, "pretrained.norm")?;
            feats.push(f);
        }
    }
    for r in [h, qkv, ao, x] {
        b.free(r);
    }
    b.a.put(scratch, scratch_len as u32);

    // 解码头：四层特征各自投影、缩放到 4×、2×、1×、½× 的网格
    let mut layers = Vec::new();
    for (j, f) in feats.into_iter().enumerate() {
        let name = format!("depth_head.projects.{j}");
        let oc = HEAD_CH[j];
        let pj = b.alloc(gh, gw, oc);
        b.linear(np, f.off, c, &name, pj.off, |_| {})?;
        b.free(f);
        let layer = match j {
            0 | 1 => {
                let s = if j == 0 { 4 } else { 2 };
                let name = format!("depth_head.resize_layers.{j}");
                if w.shape(&format!("{name}.weight"))? != [oc as usize, oc as usize, s as usize, s as usize] {
                    return Err(format!("{name} 的形状不对"));
                }
                let out = b.alloc(gh * s, gw * s, oc);
                b.mm(
                    Mm {
                        m: np,
                        n: s * s * oc,
                        k: oc,
                        flags: BIAS | C_SCATTER,
                        a_off: pj.off,
                        a_rs: oc,
                        b_off: w.at(&format!("{name}.weight"))?,
                        b_sk: s * s * oc,
                        b_sn: 1,
                        bias_off: w.at(&format!("{name}.bias"))?,
                        c_off: out.off,
                        ct_s: s,
                        ct_cout: oc,
                        ct_iw: gw,
                        alpha: 1.0,
                        ..Default::default()
                    },
                    1,
                );
                b.free(pj);
                out
            }
            2 => pj,
            _ => {
                let out = b.conv(pj, "depth_head.resize_layers.3", 2, 1, false, None, None, None)?;
                b.free(pj);
                out
            }
        };
        layers.push(layer);
    }
    let mut rn = Vec::new();
    for (j, l) in layers.into_iter().enumerate() {
        rn.push(b.conv(l, &format!("depth_head.scratch.layer{}_rn", j + 1), 1, 1, false, None, None, None)?);
        b.free(l);
    }
    let p4 = b.fuse(4, None, rn[3], Some((rn[2].h, rn[2].w)))?;
    let p3 = b.fuse(3, Some(p4), rn[2], Some((rn[1].h, rn[1].w)))?;
    let p2 = b.fuse(2, Some(p3), rn[1], Some((rn[0].h, rn[0].w)))?;
    // 最后一个融合块放大两倍：不落地，输出前的卷积现插
    let p1 = b.fuse(1, Some(p2), rn[0], None)?;
    let o1 = b.conv(p1, "depth_head.scratch.output_conv1", 1, 1, false, Some((p1.h * 2, p1.w * 2)), None, None)?;
    b.free(p1);
    // 放大到输入大小 → 3×3 卷积 + ReLU → 1×1 卷积 + ReLU：放大不落地，1×1 在收尾里点乘
    let name = "depth_head.scratch.output_conv2.0";
    let shape = w.shape(&format!("{name}.weight"))?;
    if shape != [32, o1.c as usize, 3, 3] {
        return Err(format!("{name} 的形状不对"));
    }
    let out = b.alloc(ih, iw, 1);
    b.mm(
        Mm {
            m: ih * iw,
            n: 32,
            k: 9 * o1.c,
            flags: A_CONV | A_UP | BIAS | C_DOT,
            a_off: o1.off,
            cin: o1.c,
            ih: o1.h,
            iw: o1.w,
            uh: ih,
            uw: iw,
            ry: ratio(o1.h, ih),
            rx: ratio(o1.w, iw),
            ow: iw,
            kw: 3,
            stride: 1,
            pad: 1,
            b_off: w.at(&format!("{name}.weight"))?,
            b_sk: 1,
            b_sn: 9 * o1.c,
            bias_off: w.at(&format!("{name}.bias"))?,
            act: ACT_RELU,
            dot_off: w.at("depth_head.scratch.output_conv2.2.weight")?,
            dot_bias: w.out_bias,
            c_off: out.off,
            alpha: 1.0,
            ..Default::default()
        },
        1,
    );
    b.free(o1);
    Ok(Plan { ops: b.ops, size: b.a.top, img: img.off, pos: pos.off, out })
}

#[cfg(test)]
#[path = "net_test.rs"]
mod tests;
