//! 墨水：圆角矩形的容器（输入框）里的不可压缩流体，墨跟着流场走。方程与各遍见 ink.wgsl。
//!
//! 容器多大网格就多大（每格几个设备像素），[`Ink::reset`] 时建好、清零；之后每帧 [`Ink::step`] 推进、[`Ink::draw`] 贴进窗口。
//! 墨化淡到看不出来就停（按衰减率在 CPU 上推算），不再占显卡

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use silky_shader::{wgsl, Hot, Wgsl};

use crate::target::{Target, FIELD};

/// 一步最多几个外力（与 ink.wgsl 的数组长度一致）
pub const MAX_INK_SPLATS: usize = 8;
const MAX_FRAME: f32 = 1.0 / 20.0;
const MAX_SUBSTEPS: u32 = 6;
/// 网格比容器四周各多出一圈（格）：容器两头开口时，流出去的那一面（在容器外面那一格里存着）左右两边都存得下
const PAD: u32 = 1;
/// 墨的浓度降到这么低就算没了
const GONE: f32 = 0.004;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkParams {
    /// 涡量约束：越大卷得越紧
    pub vorticity: f32,
    /// 速度每秒剩下的比例
    pub velocity_keep: f32,
    /// 墨每秒剩下的比例
    pub dye_keep: f32,
    /// 压力的雅可比迭代次数（取偶数）
    pub iterations: u32,
    /// 子步长（秒）
    pub substep: f32,
    /// 容器左右两头开口：两头的压力为 0，落点涌出来的水（和墨）顺着框往两头流、从那里流走。
    /// 封闭的容器里涌出来的水只能均匀地匀走，墨卷一卷就停在落点附近
    pub open_ends: bool,
    /// 落点往外涌的水量是 burst 的几倍（只放大涌出来的源，不放大喷流）。两头开口时靠它把墨顺着框推开
    pub source_gain: f32,
}

impl Default for InkParams {
    fn default() -> Self {
        Self {
            vorticity: 18.0,
            velocity_keep: 0.25,
            dye_keep: 0.35,
            iterations: 24,
            substep: 1.0 / 120.0,
            open_ends: false,
            source_gain: 1.0,
        }
    }
}

/// 落一滴墨（设备像素，相对容器的左上角）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkSplat {
    pub at: [f32; 2],
    pub radius: f32,
    /// 预乘的颜色
    pub color: [f32; 4],
    /// 往外喷的速度（设备像素 / 秒）
    pub burst: f32,
    /// 整体推一把的速度（设备像素 / 秒）
    pub velocity: [f32; 2],
}

/// 与 ink.wgsl 的 Ink 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    size: [f32; 2],
    dt: f32,
    vel_decay: f32,
    dye_decay: f32,
    vorticity: f32,
    count: f32,
    seed: f32,
    box_rect: [f32; 4],
    box_shape: [f32; 4],
    splats: [[f32; 4]; MAX_INK_SPLATS],
    pushes: [[f32; 4]; MAX_INK_SPLATS],
    dyes: [[f32; 4]; MAX_INK_SPLATS],
    sources: [[f32; 4]; MAX_INK_SPLATS],
    source_count: [f32; 4],
}

/// 与 ink_show.wgsl 的 Show 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Show {
    rect: [f32; 4],
    viewport: [f32; 2],
    radius: f32,
    alpha: f32,
    uv: [f32; 4],
    soft: [f32; 4],
}

// 贴图的编号
const V0: usize = 0;
const V1: usize = 1;
const D0: usize = 2;
const D1: usize = 3;
const P0: usize = 4;
const P1: usize = 5;
const CURL: usize = 6;
const DIV: usize = 7;
/// 墨的平流第一遍（MacCormack 的预测）
const DYE_HAT: usize = 8;

/// 压力迭代的系数：切比雪夫加速的雅可比（见 ink.wgsl 的 fs_pressure）。预条件后的算子 D⁻¹L 的特征值在 [0, 2]，
/// 常数（压力只差一个常数无所谓）是 0，其余最小的一个是 1 − cos(π/N) 量级，N 是容器最长的一边有几格。
/// 迭代 n 遍的多项式顾不到比 ~6/n² 还小的特征值（那几个最平缓的起伏靠上一个子步的压力起步慢慢收），
/// 把区间下限定在那里，同样遍数的残差最小：n = 24 时比普通雅可比小 2.5 到 4 倍。
/// 第 k 遍：x' = x + a·(x − 上一遍的 x) + c·(雅可比的一步 − x)（Saad, Iterative Methods 算法 12.1）
fn chebyshev(iterations: u32) -> Vec<[f32; 4]> {
    let n = iterations.max(1) as f64;
    let lo = (6.0 / (n * n)).clamp(1e-4, 0.5);
    let (theta, delta) = ((2.0 + lo) / 2.0, (2.0 - lo) / 2.0);
    let sigma = theta / delta;
    let mut out = vec![[0.0, (1.0 / theta) as f32, 0.0, 0.0]];
    let mut rho = 1.0 / sigma;
    for _ in 1..iterations {
        let next = 1.0 / (2.0 * sigma - rho);
        out.push([(next * rho) as f32, (2.0 * next / delta) as f32, 0.0, 0.0]);
        rho = next;
    }
    out
}

/// 有向距离：p 相对圆角矩形的中心，b 为半宽、半高（与 ink.wgsl 的 sd_box 一致）
fn sd_box(p: [f32; 2], b: [f32; 2], r0: f32) -> f32 {
    let r = r0.min(b[0]).min(b[1]);
    let q = [p[0].abs() - b[0] + r, p[1].abs() - b[1] + r];
    q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0) - r
}

/// 源（ink.wgsl 的 source_at）在容器里每格的平均值：从散度里减掉它，封闭容器的压力方程才有解
fn source_mean(
    size: [u32; 2],
    center: [f32; 2],
    half: [f32; 2],
    radius: f32,
    sources: &[[f32; 4]],
) -> f32 {
    let (mut sum, mut wet) = (0.0_f64, 0_u32);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let c = [x as f32 + 0.5, y as f32 + 0.5];
            if sd_box([c[0] - center[0], c[1] - center[1]], half, radius) >= 0.0 {
                continue;
            }
            wet += 1;
            for s in sources {
                let r = s[2].max(0.75);
                let (dx, dy) = (c[0] - s[0], c[1] - s[1]);
                sum += f64::from(s[3] / r * (-(dx * dx + dy * dy) / (r * r)).exp());
            }
        }
    }
    if wet == 0 {
        0.0
    } else {
        (sum / f64::from(wet)) as f32
    }
}

struct Grid {
    size: [u32; 2],
    cell: f32,
    /// 容器（设备像素）的宽高、圆角
    box_size: [f32; 2],
    radius: f32,
    textures: Vec<Target>,
    /// (a, b, c) → 绑定组
    groups: Vec<((usize, usize, usize), wgpu::BindGroup)>,
    /// 速度与墨此刻在 V0 / D0（false）还是 V1 / D1（true）
    flipped: bool,
}

static INK: Wgsl = wgsl!("src/shaders/ink.wgsl");
static INK_SHOW: Wgsl = wgsl!("src/shaders/ink_show.wgsl");

/// 各遍的管线（ink.wgsl），按入口点名
fn passes(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    iter_layout: &wgpu::BindGroupLayout,
) -> Vec<(&'static str, wgpu::RenderPipeline)> {
    let module = INK.module(device, "fluid_ink");
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fluid_ink"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    // 只有压力那一遍要第二组（每遍的系数）
    let pressure_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fluid_ink_pressure"),
        bind_group_layouts: &[Some(layout), Some(iter_layout)],
        immediate_size: 0,
    });
    [
        "fs_advect_velocity",
        "fs_curl",
        "fs_vorticity",
        "fs_divergence",
        "fs_pressure",
        "fs_project",
        "fs_advect_dye_predict",
        "fs_advect_dye",
    ]
    .into_iter()
    .map(|entry| {
        let p = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: Some(if entry == "fs_pressure" {
                &pressure_layout
            } else {
                &pipeline_layout
            }),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FIELD,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        (entry, p)
    })
    .collect()
}

/// 把墨画进窗口目标的管线（ink_show.wgsl）
fn show_pipeline(
    device: &wgpu::Device,
    show_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> Shower {
    let module = INK_SHOW.module(device, "fluid_ink_show");
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fluid_ink_show"),
        bind_group_layouts: &[Some(show_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("fluid_ink_show"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_show"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_show"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    Shower { format, pipeline }
}

struct Shower {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
}

pub struct Ink {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    layout: wgpu::BindGroupLayout,
    /// 着色器改了（热重载）在 step 开头重建
    passes: Hot<Vec<(&'static str, wgpu::RenderPipeline)>>,
    show_layout: wgpu::BindGroupLayout,
    shower: Option<Hot<Shower>>,
    show_buffer: wgpu::Buffer,
    show_groups: Vec<(bool, wgpu::BindGroup)>,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    stride: u64,
    /// 压力每一遍的系数（chebyshev），一遍占 iter_stride 字节，按动态偏移取
    iter_layout: wgpu::BindGroupLayout,
    iter_group: wgpu::BindGroup,
    iter_buffer: wgpu::Buffer,
    iter_stride: u64,
    /// iter_buffer 里此刻是几遍的系数
    iter_count: u32,
    grid: Option<Grid>,
    params: InkParams,
    splats: Vec<InkSplat>,
    /// 此刻墨最浓处大约多浓；0 时停着
    level: f32,
    seed: f32,
    /// 网格要先清零（reset 之后）
    pending_clear: bool,
}

impl Ink {
    pub fn new(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> Self {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fluid_ink"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Uniform>() as u64),
                    },
                    count: None,
                },
                sampler_entry,
                texture(2),
                texture(3),
                texture(4),
            ],
        });
        let iter_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fluid_ink_iter"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(16),
                },
                count: None,
            }],
        });
        let passes = Hot::new(device, || passes(device, &layout, &iter_layout));
        let show_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fluid_ink_show"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Show>() as u64),
                    },
                    count: None,
                },
                sampler_entry,
                texture(2),
            ],
        });
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(1);
        let stride = (size_of::<Uniform>() as u64).next_multiple_of(align);
        let iter_stride = 16_u64.next_multiple_of(align);
        let (iter_buffer, iter_group) = Self::iter_storage(device, &iter_layout, iter_stride, 1);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fluid_ink"),
            size: stride * 2,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let show_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fluid_ink_show"),
            size: size_of::<Show>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("fluid_ink"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            device: device.clone(),
            queue: queue.clone(),
            layout,
            passes,
            show_layout,
            shower: None,
            show_buffer,
            show_groups: Vec::new(),
            sampler,
            uniform,
            stride,
            iter_layout,
            iter_group,
            iter_buffer,
            iter_stride,
            iter_count: 0,
            grid: None,
            params: InkParams::default(),
            splats: Vec::new(),
            level: 0.0,
            seed: 0.0,
            pending_clear: false,
        }
    }

    pub fn set_params(&mut self, params: InkParams) {
        self.params = params;
    }

    /// 放得下 count 遍系数的缓冲与绑定组
    fn iter_storage(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        stride: u64,
        count: u32,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fluid_ink_iter"),
            size: stride * u64::from(count.max(1)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fluid_ink_iter"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(16),
                }),
            }],
        });
        (buffer, group)
    }

    /// 压力迭代 iterations 遍的系数写进 iter_buffer（遍数变了才写）
    fn ensure_iter(&mut self, iterations: u32) {
        if self.iter_count == iterations {
            return;
        }
        if self.iter_buffer.size() < self.iter_stride * u64::from(iterations) {
            (self.iter_buffer, self.iter_group) = Self::iter_storage(
                &self.device,
                &self.iter_layout,
                self.iter_stride,
                iterations,
            );
        }
        let mut bytes = vec![0_u8; (self.iter_stride * u64::from(iterations)) as usize];
        for (i, c) in chebyshev(iterations).iter().enumerate() {
            bytes[i * self.iter_stride as usize..][..16].copy_from_slice(bytemuck::bytes_of(c));
        }
        self.queue.write_buffer(&self.iter_buffer, 0, &bytes);
        self.iter_count = iterations;
    }

    /// 这团墨建在 device 上
    pub fn same_device(&self, device: &Arc<wgpu::Device>) -> bool {
        Arc::ptr_eq(&self.device, device)
    }

    /// 换一个容器：宽高与圆角（设备像素），每格多少设备像素。网格清零
    pub fn reset(&mut self, box_size: [f32; 2], radius: f32, cell: f32) {
        let cell = cell.max(1.0);
        let size = [
            (box_size[0] / cell).ceil().max(1.0) as u32 + 2 * PAD,
            (box_size[1] / cell).ceil().max(1.0) as u32 + 2 * PAD,
        ];
        let reuse = self
            .grid
            .as_ref()
            .is_some_and(|g| g.size == size && g.cell == cell);
        if !reuse {
            let names = [
                "fluid_ink_v0",
                "fluid_ink_v1",
                "fluid_ink_d0",
                "fluid_ink_d1",
                "fluid_ink_p0",
                "fluid_ink_p1",
                "fluid_ink_curl",
                "fluid_ink_div",
                "fluid_ink_dye_hat",
            ];
            let textures = names
                .iter()
                .map(|n| Target::field(&self.device, n, size))
                .collect();
            self.grid = Some(Grid {
                size,
                cell,
                box_size,
                radius,
                textures,
                groups: Vec::new(),
                flipped: false,
            });
            self.show_groups.clear();
        }
        let g = self.grid.as_mut().expect("刚建好");
        g.box_size = box_size;
        g.radius = radius;
        g.flipped = false;
        self.splats.clear();
        self.level = 0.0;
        self.seed = (self.seed + 0.618_034) % 1.0;
        self.pending_clear = true;
    }

    pub fn splat(&mut self, s: InkSplat) {
        if self.grid.is_none() {
            return;
        }
        if self.splats.len() == MAX_INK_SPLATS {
            self.splats.pop();
        }
        self.level = self.level.max(s.color[3].clamp(0.0, 1.0));
        self.splats.push(s);
    }

    /// 还有墨（要接着推进、画）
    pub fn active(&self) -> bool {
        self.level > 0.0
    }

    /// 停着的时候放掉网格
    pub fn trim(&mut self) {
        if !self.active() {
            self.grid = None;
            self.show_groups.clear();
        }
    }

    fn group(&mut self, a: usize, b: usize, c: usize) -> wgpu::BindGroup {
        let g = self.grid.as_mut().expect("有网格");
        if let Some((_, group)) = g.groups.iter().find(|(k, _)| *k == (a, b, c)) {
            return group.clone();
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fluid_ink"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniform,
                        offset: 0,
                        size: wgpu::BufferSize::new(size_of::<Uniform>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&g.textures[a].view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&g.textures[b].view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&g.textures[c].view),
                },
            ],
        });
        g.groups.push(((a, b, c), group.clone()));
        group
    }

    /// 一遍：读 a、b（与 c，只有墨的第二遍用；不用时与 a 相同），写 out。iter 为压力的第几遍（别的遍为 None）
    fn pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entry: &str,
        [a, b, c]: [usize; 3],
        out: usize,
        offset: u32,
        iter: Option<u32>,
    ) {
        let group = self.group(a, b, c);
        let pipeline = &self
            .passes
            .iter()
            .find(|(n, _)| *n == entry)
            .expect("建好了")
            .1;
        let g = self.grid.as_ref().expect("有网格");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(entry),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &g.textures[out].view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[offset]);
        if let Some(i) = iter {
            pass.set_bind_group(
                1,
                &self.iter_group,
                &[(u64::from(i) * self.iter_stride) as u32],
            );
        }
        pass.draw(0..3, 0..1);
    }

    /// 推进 dt 秒
    pub fn step(&mut self, encoder: &mut wgpu::CommandEncoder, dt: f32) {
        self.passes.refresh(&self.device, || {
            passes(&self.device, &self.layout, &self.iter_layout)
        });
        let Some(g) = self.grid.as_ref() else { return };
        let (size, cell, box_size, radius) = (g.size, g.cell, g.box_size, g.radius);
        if std::mem::take(&mut self.pending_clear) {
            for t in &g.textures {
                drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fluid_ink_clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &t.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                }));
            }
        }
        if !self.active() {
            return;
        }
        let dt = if dt.is_finite() {
            dt.clamp(0.0, MAX_FRAME)
        } else {
            0.0
        };
        let p = self.params;
        let max = p.substep.max(1e-4);
        let n = ((dt / max).ceil() as u32).clamp(u32::from(!self.splats.is_empty()), MAX_SUBSTEPS);
        if n > 0 {
            let sub = if dt == 0.0 {
                max
            } else {
                (dt / n as f32).min(max)
            };
            let half = [box_size[0] / cell * 0.5, box_size[1] / cell * 0.5];
            let pad = PAD as f32;
            let center = [half[0] + pad, half[1] + pad];
            let mut u = Uniform {
                size: size.map(|v| v as f32),
                dt: sub,
                vel_decay: p.velocity_keep.clamp(1e-4, 1.0).ln(),
                dye_decay: p.dye_keep.clamp(1e-4, 1.0).ln(),
                vorticity: p.vorticity,
                count: 0.0,
                seed: self.seed,
                box_rect: [center[0], center[1], half[0], half[1]],
                box_shape: [radius / cell, if p.open_ends { 1.0 } else { 0.0 }, 0.0, 0.0],
                splats: [[0.0; 4]; MAX_INK_SPLATS],
                pushes: [[0.0; 4]; MAX_INK_SPLATS],
                dyes: [[0.0; 4]; MAX_INK_SPLATS],
                sources: [[0.0; 4]; MAX_INK_SPLATS],
                source_count: [0.0; 4],
            };
            // 落点往外涌的源每个子步都有，外力与加墨只在第一个子步
            for (k, s) in self.splats.iter().filter(|s| s.burst > 0.0).enumerate() {
                u.sources[k] = [
                    s.at[0] / cell + pad,
                    s.at[1] / cell + pad,
                    (s.radius / cell).max(0.75),
                    s.burst / cell * p.source_gain.max(0.0),
                ];
                u.source_count[0] = (k + 1) as f32;
            }
            let sources = u.source_count[0] as usize;
            // 两头开口时涌出来的水从两头流走，不必匀走
            if sources > 0 && !p.open_ends {
                u.source_count[1] =
                    source_mean(size, center, half, radius / cell, &u.sources[..sources]);
            }
            let quiet = u;
            for (k, s) in self.splats.iter().enumerate() {
                u.splats[k] = [
                    s.at[0] / cell + pad,
                    s.at[1] / cell + pad,
                    (s.radius / cell).max(0.75),
                    s.burst / cell,
                ];
                u.pushes[k] = [s.velocity[0] / cell, s.velocity[1] / cell, 0.0, 0.0];
                u.dyes[k] = s.color;
            }
            u.count = self.splats.len() as f32;
            let mut bytes = vec![0_u8; self.stride as usize * 2];
            bytes[..size_of::<Uniform>()].copy_from_slice(bytemuck::bytes_of(&u));
            bytes[self.stride as usize..][..size_of::<Uniform>()]
                .copy_from_slice(bytemuck::bytes_of(&quiet));
            self.queue.write_buffer(&self.uniform, 0, &bytes);
            let iterations = p.iterations.max(2).next_multiple_of(2);
            self.ensure_iter(iterations);
            for i in 0..n {
                let offset = if i == 0 { 0 } else { self.stride as u32 };
                let flipped = self.grid.as_ref().expect("有网格").flipped;
                let (va, vb, da, db) = if flipped {
                    (V1, V0, D1, D0)
                } else {
                    (V0, V1, D0, D1)
                };
                self.pass(
                    encoder,
                    "fs_advect_velocity",
                    [va, da, va],
                    vb,
                    offset,
                    None,
                );
                self.pass(encoder, "fs_curl", [vb, da, vb], CURL, offset, None);
                self.pass(encoder, "fs_vorticity", [vb, CURL, vb], va, offset, None);
                self.pass(encoder, "fs_divergence", [va, da, va], DIV, offset, None);
                for it in 0..iterations {
                    let (from, to) = if it % 2 == 0 { (P0, P1) } else { (P1, P0) };
                    self.pass(
                        encoder,
                        "fs_pressure",
                        [from, DIV, from],
                        to,
                        offset,
                        Some(it),
                    );
                }
                self.pass(encoder, "fs_project", [P0, va, P0], vb, offset, None);
                self.pass(
                    encoder,
                    "fs_advect_dye_predict",
                    [da, vb, da],
                    DYE_HAT,
                    offset,
                    None,
                );
                self.pass(
                    encoder,
                    "fs_advect_dye",
                    [da, vb, DYE_HAT],
                    db,
                    offset,
                    None,
                );
                self.grid.as_mut().expect("有网格").flipped = !flipped;
            }
        }
        self.splats.clear();
        self.level *= p.dye_keep.clamp(1e-4, 1.0).powf(dt);
        if self.level < GONE {
            self.level = 0.0;
        }
    }

    /// 画之前（主渲染开始前）写好这一帧画的位置：容器在窗口里的矩形（设备像素）、窗口尺寸、不透明度，
    /// 贴着边往里渐隐多宽（设备像素）
    pub fn prepare_draw(
        &mut self,
        format: wgpu::TextureFormat,
        rect: [f32; 4],
        viewport: [u32; 2],
        alpha: f32,
        feather: f32,
    ) {
        let Some(g) = self.grid.as_ref() else { return };
        if self.shower.as_ref().is_none_or(|s| s.format != format) {
            self.shower = Some(Hot::new(&self.device, || {
                show_pipeline(&self.device, &self.show_layout, format)
            }));
        } else if let Some(s) = &mut self.shower {
            s.refresh(&self.device, || {
                show_pipeline(&self.device, &self.show_layout, format)
            });
        }
        let span = [g.size[0] as f32 * g.cell, g.size[1] as f32 * g.cell];
        let show = Show {
            rect,
            viewport: viewport.map(|v| v as f32),
            radius: g.radius,
            alpha: alpha.clamp(0.0, 1.0),
            uv: [
                PAD as f32 * g.cell / span[0],
                PAD as f32 * g.cell / span[1],
                g.box_size[0] / span[0],
                g.box_size[1] / span[1],
            ],
            soft: [feather, 0.0, 0.0, 0.0],
        };
        self.queue
            .write_buffer(&self.show_buffer, 0, bytemuck::bytes_of(&show));
        let flipped = g.flipped;
        if !self.show_groups.iter().any(|(f, _)| *f == flipped) {
            let view = &g.textures[if flipped { D1 } else { D0 }].view;
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fluid_ink_show"),
                layout: &self.show_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.show_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                ],
            });
            self.show_groups.push((flipped, group));
        }
    }

    /// 把墨画进窗口目标（预乘 alpha 混合）。先 prepare_draw
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        let (Some(g), Some(shower)) = (self.grid.as_ref(), self.shower.as_ref()) else {
            return;
        };
        let Some((_, group)) = self.show_groups.iter().find(|(f, _)| *f == g.flipped) else {
            return;
        };
        pass.set_pipeline(&shower.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..4, 0..1);
    }

    /// 测试用：网格里的贴图（0..=7 依次是速度 ×2、墨 ×2、压力 ×2、涡度、散度）与此刻速度、墨在哪一张
    #[doc(hidden)]
    pub fn debug_textures(&self) -> Option<(Vec<&wgpu::Texture>, bool)> {
        let g = self.grid.as_ref()?;
        Some((g.textures.iter().map(Target::texture).collect(), g.flipped))
    }
}
