//! 液态玻璃的水面：整个窗口一张网格（每格几个设备像素），只有落在玻璃里的格子有水，玻璃的边就是池壁。
//! 每块玻璃各是一池水（[`Shape::pool`]），分两层：
//! - 底下一层：不叠在别的玻璃里的那些（面板、气泡、输入框、抽屉）各一池。叠在它们里面的玻璃（设置面板上的一行、卡片、
//!   对话管理的亮条、拖着的设置按钮）不算池壁，浪直接从它们底下穿过去；
//! - 上面一层：叠在别的玻璃里的那块自己的水，有自己的池壁。底下的浪从它里面往外走时，有一份（[`SurfaceParams::trap`]）
//!   被它的边挡回来留在它里面（往里来的不挡）：浪穿过去，只在碰到的框里留下涟漪，这些涟漪在框里碰到边再弹回来。
//!   跟着页面滚动时这一层的水跟着框走，不会被框外面没动的水撕开。
//!
//! 框里看到的水面是两层相加。窄的玻璃里浪消得更快（见 SurfaceParams::narrow）。
//!
//! 方程与离散见 surface.wgsl。时间按固定的子步推进：子步长由最快的波（网格上最短的波长，色散让它更快）定，
//! 一帧走几步取决于这一帧过了多久，所以 60Hz 与 144Hz 下水面一样快。
//!
//! 什么时候不算：每次扰动记下它有多强，按衰减率在 CPU 上推算此刻还剩多少（指数衰减，不必从显卡读回来），
//! 降到看不出来就停下，不再出帧、不再占显卡；读水面的着色器看到 [`Surface::readout`] 为 None 就跳过。
//! 再被扰动时先把网格清零再开始

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use silky_shader::{wgsl, Hot, Wgsl};

use crate::target::{Target, FIELD};

static SURFACE: Wgsl = wgsl!("src/shaders/surface.wgsl");
static MASK: Wgsl = wgsl!("src/shaders/surface_mask.wgsl");
static CARRY: Wgsl = wgsl!("src/shaders/surface_carry.wgsl");

/// 一帧最多推进多少秒：卡了很久的那一帧不一下子补完（补的那几十步也是白算，画面已经跳过去了）
const MAX_FRAME: f32 = 1.0 / 20.0;
/// 一帧最多几个子步。参数调得很快、网格很细时宁可慢放，也不让一帧的显卡时间失控。
/// 默认参数下子步最长约 3.8 ms：6 步够 44Hz 以上实时走；再慢的帧（手机、核显上开着森林）水面慢放。
/// 以前是 12：帧一慢子步就翻倍，每个子步是三到六个前后相依的渲染通道，手机的分块显卡上一个通道的固定开销不小，
/// 帧越慢算得越多、越算越慢，一路掉到 20Hz 以下
const MAX_SUBSTEPS: u32 = 6;
/// 一步最多几个外力（与 surface.wgsl 的数组长度一致）；多出来的合进最后一个
pub const MAX_SPLATS: usize = 16;
/// 一步最多带走几块挪动的玻璃里的水（与 surface_carry.wgsl 的数组长度一致）；多出来的不带，水留在原地
pub const MAX_MOVERS: usize = 32;
/// 子步长按最快的波留的余量：辛欧拉对每个频率 ω 在 ω·dt ≤ 2 时稳定
const STABILITY: f32 = 1.4;
/// 起伏（水面的斜率）降到这么小就算平了
const REST_SLOPE: f32 = 0.002;
/// 框自己的水（上面那一层）里窄处的拖拽打几折：框里留下的就是要看的涟漪，按底下那一层的拖拽，44px 高的一行里四十毫秒就没了。
/// 留下的只是被框的边挡回来的那一份，比整道浪矮一半，打四折（相当于 narrow 按 40 算）时细长的框里也看不出皱纹
const BOX_DRAG: f32 = 0.25;

/// 水面的参数
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceParams {
    /// 波速（逻辑像素 / 秒）
    pub speed: f32,
    /// 起伏按 e^(−decay·t) 衰减（1/秒）
    pub decay: f32,
    /// 黏度（0..1）：短波衰减得更快
    pub viscosity: f32,
    /// 色散（0..1）：短波跑得更快，一圈涟漪散成一串细浪
    pub dispersion: f32,
    /// 窄的玻璃里浪消得更快（逻辑像素）：半宽 r 的玻璃里速度每秒多衰减 (narrow / r)³（半宽正好是 narrow 时多 1/秒，
    /// 窄一半多 8/秒，宽一倍只多 1/8 秒⁻¹：只管细长的条，聊天气泡、面板这样宽的几乎不变）。
    /// 细长的一条玻璃里浪只能顺着它来回跑，碰到两边的池壁也散不开，一道道直的波纹排在里面久久不消，看着像皱纹；
    /// 真的水在窄槽里也被两边的壁拖着，消得比开阔的水面快
    pub narrow: f32,
    /// 叠在别的玻璃里的框（0..1）：底下的浪从框里往外走时被框的边挡回来、留在框里的那一份（见文件开头）
    pub trap: f32,
}

impl Default for SurfaceParams {
    fn default() -> Self {
        Self { speed: 420.0, decay: 2.2, viscosity: 0.35, dispersion: 0.5, narrow: 64.0, trap: 0.5 }
    }
}

/// 一块玻璃（设备像素）
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Shape {
    /// x、y、宽、高
    pub rect: [f32; 4],
    /// 圆角半径
    pub radius: f32,
    /// 属于哪一池水：同一池的形状挨着就连成一片，不同池之间隔着池壁；叠在一起时后给的那块占着重叠的地方
    pub pool: u32,
    /// 这一池整个落在先给的另一块玻璃里（Surface::set_shapes 按位置算）：在上面那一层（见文件开头）
    nested: u32,
    pad: u32,
}

impl Shape {
    pub fn new(rect: [f32; 4], radius: f32) -> Self {
        Self { rect, radius, pool: 0, nested: 0, pad: 0 }
    }

    /// 叠在先给的另一块玻璃里（Surface::set_shapes 之后的 Surface::shapes 里才算好）
    pub fn nested(&self) -> bool {
        self.nested != 0
    }

    /// 放进第 pool 池
    pub fn in_pool(self, pool: u32) -> Self {
        Self { pool, ..self }
    }

    /// 同一个地方、同样的形状（不管属于哪一池）
    pub fn same_place(&self, other: &Self) -> bool {
        self.rect == other.rect && self.radius == other.radius
    }

    /// rect 整个落在这块的矩形里（四边各放宽 slack）
    fn holds(&self, [x, y, w, h]: [f32; 4], slack: f32) -> bool {
        let [ox, oy, ow, oh] = self.rect;
        x >= ox - slack && y >= oy - slack && x + w <= ox + ow + slack && y + h <= oy + oh + slack
    }

    fn contains(&self, [x, y]: [f32; 2]) -> bool {
        let [rx, ry, w, h] = self.rect;
        let (hw, hh) = (w * 0.5, h * 0.5);
        let r = self.radius.min(hw).min(hh).max(0.0);
        let (qx, qy) = ((x - rx - hw).abs() - hw + r, (y - ry - hh).abs() - hh + r);
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
        outside + qx.max(qy).min(0.0) - r < 0.0
    }
}

/// 一次扰动（设备像素）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Splat {
    /// 按下去一个坑：中心、半径、深度
    Drop { at: [f32; 2], radius: f32, depth: f32 },
    /// 推一把：中心、半径、给水的速度（设备像素 / 秒）
    Push { at: [f32; 2], radius: f32, velocity: [f32; 2] },
    /// 整池水按惯性甩一下：盛水的玻璃速度变了 Δv，在玻璃里看水的速度就变了 −Δv（换到玻璃的参照系，一步到位）。
    /// pool 为第几池（Shape::pool），at 为那块玻璃里的一点（可以被叠在上面的玻璃盖着），velocity 为给水的速度（设备像素 / 秒），
    /// 整池一样、贴着池壁的几格渐渐减到 0（见 surface.wgsl 的 wall_ease）：迎着的那头水堆起来、另一头低下去，再来回荡
    Kick { at: [f32; 2], pool: u32, velocity: [f32; 2] },
}

/// 一块跟着页面滚动的玻璃（设备像素）：此刻的位置，与从上一步到现在挪了多少。见 [`Surface::carry`]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mover {
    pub rect: [f32; 4],
    pub shift: [f32; 2],
    /// (此刻第几池, 挪动之前第几池)：知道时只带走、清掉这块玻璃自己的格子。挪动的玻璃从别的玻璃底下滑过时
    /// （切换对话时旧页的消息框从抽屉底下滑走），盖在上面的那块（抽屉）的水不能跟着它走，也不能被它清掉。
    /// None 时不看归属，矩形里的格子一律带走
    pub pools: Option<[u32; 2]>,
}

impl Mover {
    pub fn new(rect: [f32; 4], shift: [f32; 2]) -> Self {
        Self { rect, shift, pools: None }
    }

    /// 此刻是第 pool 池、挪动之前是第 from 池（两步的池号可以不同：别的玻璃出现、消失时会重新编号）
    pub fn in_pools(self, pool: u32, from: u32) -> Self {
        Self { pools: Some([pool, from]), ..self }
    }

    /// 挪动之前在哪
    fn before(&self) -> [f32; 4] {
        let [x, y, w, h] = self.rect;
        [x - self.shift[0], y - self.shift[1], w, h]
    }
}

/// 着色器读水面要的东西
pub struct Readout<'a> {
    /// (h, 未用, 未用, 池号 + 1)，h 以格为单位（框里是两层相加），墙里池号为 0
    pub view: &'a wgpu::TextureView,
    /// 每格多少设备像素
    pub cell: f32,
    /// 网格尺寸（格）
    pub size: [u32; 2],
}

/// 与 surface.wgsl 的 Sim 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Sim {
    size: [f32; 2],
    dt: f32,
    c2: f32,
    damp: f32,
    visc: f32,
    sigma: f32,
    count: f32,
    drag: f32,
    kappa: f32,
    layer: f32,
    trap: f32,
    splats: [[f32; 4]; MAX_SPLATS],
    pushes: [[f32; 4]; MAX_SPLATS],
}

/// 与 surface_carry.wgsl 的 Carry 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Carry {
    size: [f32; 2],
    count: f32,
    /// 带的是哪一层：0 底下那一层，1 叠在别的玻璃里的框
    layer: f32,
    rects: [[f32; 4]; MAX_MOVERS],
    shifts: [[f32; 4]; MAX_MOVERS],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Grid {
    size: [f32; 2],
    cell: f32,
    pad: f32,
}

struct Pipelines {
    sim_layout: wgpu::BindGroupLayout,
    lap: wgpu::RenderPipeline,
    velocity: wgpu::RenderPipeline,
    height: wgpu::RenderPipeline,
    /// 两层相加成读水面用的那张（见 surface.wgsl 的 fs_show）
    show: wgpu::RenderPipeline,
    shape_layout: wgpu::BindGroupLayout,
    /// 墙：底下那一层的玻璃写 b、a 两个通道（并清掉 r、g），叠在里面的只写 r、g（见 surface_mask.wgsl）
    shape: wgpu::RenderPipeline,
    shape_nested: wgpu::RenderPipeline,
    carry_layout: wgpu::BindGroupLayout,
    carry: wgpu::RenderPipeline,
}

impl Pipelines {
    fn new(device: &wgpu::Device) -> Self {
        let module = SURFACE.module(device, "fluid_surface");
        let mask_module = MASK.module(device, "fluid_surface_mask");
        let carry_module = CARRY.module(device, "fluid_surface_carry");
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let sim_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fluid_surface_sim"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(size_of::<Sim>() as u64) },
                    count: None,
                },
                texture(1),
                texture(2),
                texture(3),
                texture(4),
            ],
        });
        let shape_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fluid_surface_grid"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(size_of::<Grid>() as u64) },
                count: None,
            }],
        });
        let fullscreen = |entry: &str, layout: &wgpu::BindGroupLayout, format: wgpu::TextureFormat| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(entry), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let lap = fullscreen("fs_lap", &sim_layout, crate::target::LAP);
        let velocity = fullscreen("fs_velocity", &sim_layout, FIELD);
        let height = fullscreen("fs_height", &sim_layout, FIELD);
        let show = fullscreen("fs_show", &sim_layout, FIELD);
        let shape_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("fluid_shape"), bind_group_layouts: &[Some(&shape_layout)], immediate_size: 0 });
        let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32, 2 => Uint32];
        let mask_pipeline = |entry: &str, write_mask: wgpu::ColorWrites| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&shape_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &mask_module,
                    entry_point: Some("vs_shape"),
                    buffers: &[Some(wgpu::VertexBufferLayout { array_stride: size_of::<Shape>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &attrs })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &mask_module,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format: crate::target::MASK, blend: None, write_mask })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let shape = mask_pipeline("fs_shape", wgpu::ColorWrites::ALL);
        let shape_nested = mask_pipeline("fs_nested", wgpu::ColorWrites::RED | wgpu::ColorWrites::GREEN);
        let carry_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fluid_surface_carry"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(size_of::<Carry>() as u64) },
                    count: None,
                },
                texture(1),
                texture(2),
            ],
        });
        let carry_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("fluid_carry"), bind_group_layouts: &[Some(&carry_layout)], immediate_size: 0 });
        let carry = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fluid_carry"),
            layout: Some(&carry_pipeline_layout),
            vertex: wgpu::VertexState { module: &carry_module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &carry_module,
                entry_point: Some("fs_carry"),
                targets: &[Some(wgpu::ColorTargetState { format: FIELD, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { sim_layout, lap, velocity, height, show, shape_layout, shape, shape_nested, carry_layout, carry }
    }
}

/// 一种尺寸的网格与它的贴图
struct Field {
    size: [u32; 2],
    cell: f32,
    /// 底下一层：水面在 a 里（每个子步 a → lap、a → b、b → a）
    a: Target,
    b: Target,
    mask: Target,
    lap: Target,
    /// 上面一层（叠在别的玻璃里的框自己的水）的同样三张；show 是两层相加、给着色器读的那张
    a2: Target,
    b2: Target,
    lap2: Target,
    show: Target,
    /// 读 a 写 lap、读 a 与 lap 写 b、读 b 写 a
    lap_group: wgpu::BindGroup,
    velocity_group: wgpu::BindGroup,
    height_group: wgpu::BindGroup,
    /// 上面一层同样三遍，另外都读着底下那一层这一子步的速度（b）
    lap2_group: wgpu::BindGroup,
    velocity2_group: wgpu::BindGroup,
    height2_group: wgpu::BindGroup,
    /// 读 a2 与 a 写 show
    show_group: wgpu::BindGroup,
    grid_group: wgpu::BindGroup,
    /// 读 a、写 b（上面一层：读 a2、写 b2）：把挪动的玻璃里的水带过去（见 Surface::carry）
    carry_group: wgpu::BindGroup,
    carry2_group: wgpu::BindGroup,
}

pub struct Surface {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    /// 着色器改了（热重载）在 step 开头重建；绑定布局内容不变，wgpu 认作同一个，已有的绑定组照样能用
    pipelines: Hot<Pipelines>,
    /// 四份 Sim：底下一层带外力的（每帧第一个子步）与不带的，上面一层的这两份，按动态偏移取
    uniform: wgpu::Buffer,
    stride: u64,
    /// 两层各一份 Carry
    carry_uniform: [wgpu::Buffer; 2],
    shape_buffer: Option<wgpu::Buffer>,
    field: Option<Field>,
    params: SurfaceParams,
    /// 窗口的设备像素尺寸、每格多少设备像素、缩放比（设备像素 / 逻辑像素）
    viewport: [u32; 2],
    cell: f32,
    scale: f32,
    shapes: Vec<Shape>,
    /// shapes 里有叠在别的玻璃里的：要算上面那一层
    nested_any: bool,
    /// 网格里的墙要按 shapes 重画
    mask_dirty: bool,
    /// 这一步的外力；true 的那些落在框自己的水里（见 splat_own）
    splats: Vec<(Splat, bool)>,
    /// 这一阵（从上次平下来算起）扰动落过的点（设备像素）：只算包含它们的那几块玻璃，别的玻璃里的水一直是平的
    stirred: Vec<[f32; 2]>,
    /// 此刻水面还剩多大的起伏（斜率）；0 时停着
    level: f32,
    /// 停下以后网格里的东西作废，再开始时先清零
    stale: bool,
    /// 这一步要带走水的玻璃（见 carry）
    movers: Vec<Mover>,
}

impl Surface {
    pub fn new(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> Self {
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(1);
        let stride = (size_of::<Sim>() as u64).next_multiple_of(align);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("fluid_surface_sim"), size: stride * 4, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let carry_uniform = std::array::from_fn(|_| device.create_buffer(&wgpu::BufferDescriptor { label: Some("fluid_surface_carry"), size: size_of::<Carry>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }));
        Self {
            device: device.clone(),
            queue: queue.clone(),
            pipelines: Hot::new(device, || Pipelines::new(device)),
            uniform,
            stride,
            carry_uniform,
            shape_buffer: None,
            field: None,
            params: SurfaceParams::default(),
            viewport: [0, 0],
            cell: 4.0,
            scale: 1.0,
            shapes: Vec::new(),
            nested_any: false,
            mask_dirty: true,
            splats: Vec::new(),
            stirred: Vec::new(),
            level: 0.0,
            stale: true,
            movers: Vec::new(),
        }
    }

    pub fn set_params(&mut self, params: SurfaceParams) {
        self.params = params;
    }

    pub fn params(&self) -> SurfaceParams {
        self.params
    }

    /// 窗口的设备像素尺寸、每格多少设备像素、缩放比（设备像素 / 逻辑像素：波速按逻辑像素给）。变了才重建网格
    pub fn configure(&mut self, viewport: [u32; 2], cell: f32, scale: f32) {
        let cell = cell.max(1.0);
        self.scale = scale.max(0.1);
        if viewport != self.viewport || cell != self.cell {
            self.viewport = viewport;
            self.cell = cell;
            self.field = None;
            self.stale = true;
            self.mask_dirty = true;
        }
    }

    /// 这一帧的玻璃（设备像素），按从下往上画的顺序：叠在一起时后面的占着重叠的地方（见 Shape::pool）。和上一帧一样时什么也不做。
    /// 一池的形状都整个落在先给的另一池的某块玻璃里（差一个设备像素以内）时，这一池在上面那一层（见文件开头）
    pub fn set_shapes(&mut self, shapes: &[Shape]) {
        let same = self.shapes.len() == shapes.len() && self.shapes.iter().zip(shapes).all(|(a, b)| a.same_place(b) && a.pool == b.pool);
        if same {
            return;
        }
        self.shapes.clear();
        self.shapes.extend_from_slice(shapes);
        let pools: Vec<u32> = {
            let mut p: Vec<u32> = shapes.iter().map(|s| s.pool).collect();
            p.dedup();
            p
        };
        for pool in pools {
            let first = shapes.iter().position(|s| s.pool == pool).unwrap_or(0);
            let inside = shapes.iter().filter(|s| s.pool == pool).all(|s| shapes[..first].iter().any(|o| o.pool != pool && o.holds(s.rect, 1.0)));
            for s in self.shapes.iter_mut().filter(|s| s.pool == pool) {
                s.nested = u32::from(inside && first > 0);
            }
        }
        self.nested_any = self.shapes.iter().any(Shape::nested);
        self.mask_dirty = true;
    }

    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }

    /// 这些玻璃跟着页面滚动挪了位置（set_shapes 给的是挪过以后的）：下一步先把它们里面的水带过去，
    /// 浪跟着玻璃走，不停在窗口的原处；挪走后空出来的地方清零。扰动过的点也跟着挪一份，还算在那块玻璃里。
    /// 原处还落在别的玻璃里的那个点留着：挪动的玻璃（拖着的设置按钮）刚从一条消息上划过时，消息里的涟漪还在接着算，
    /// 不能跟着按钮走掉，不然按钮一离开那条消息，它的涟漪就停在半路
    pub fn carry(&mut self, movers: &[Mover]) {
        self.movers.clear();
        self.movers.extend(movers.iter().take(MAX_MOVERS).copied());
        let moved: Vec<[f32; 2]> = self
            .stirred
            .iter()
            .filter_map(|p| self.movers.iter().find(|m| contains_point(m.before(), *p)).map(|m| [p[0] + m.shift[0], p[1] + m.shift[1]]))
            .collect();
        let shapes = &self.shapes;
        let top = |p: [f32; 2]| shapes.iter().rposition(|s| s.contains(p));
        self.stirred.retain(|p| top(*p).is_some());
        for q in moved {
            if top(q).is_some_and(|k| !self.stirred.iter().any(|p| top(*p) == Some(k))) {
                self.stirred.push(q);
            }
        }
    }

    /// 点 at（设备像素）落在哪块玻璃里（最上面那块）
    pub fn shape_at(&self, at: [f32; 2]) -> Option<&Shape> {
        self.shapes.iter().rev().find(|s| s.contains(at))
    }

    /// 点 at 处底下那一层的玻璃：叠在别的玻璃里的框不算，取它底下那块；底下没有玻璃时就是框自己
    fn base_at(&self, at: [f32; 2]) -> Option<&Shape> {
        self.shapes.iter().rev().find(|s| !s.nested() && s.contains(at)).or_else(|| self.shape_at(at))
    }

    /// 这块水面建在 device 上
    pub fn same_device(&self, device: &Arc<wgpu::Device>) -> bool {
        Arc::ptr_eq(&self.device, device)
    }

    /// 扰动一下：下一次 step 时加上去。按下、推一把落在底下那一层（叠在别的玻璃里的框不挡，浪从框底下散开），
    /// 甩一下落在它给的那一池。落在玻璃外面的不算，返回 false
    pub fn splat(&mut self, s: Splat) -> bool {
        self.push_splat(s, false)
    }

    /// 同 splat，只是落在 at 处最上面那块玻璃自己的水里：框跟着页面滚过停着的光标时，涟漪只起在这个框里
    pub fn splat_own(&mut self, s: Splat) -> bool {
        self.push_splat(s, true)
    }

    fn push_splat(&mut self, s: Splat, own: bool) -> bool {
        let (at, level) = match s {
            Splat::Drop { at, radius, depth } => (at, depth.abs() / radius.max(1.0)),
            // 推出来的浪高大约是 速度 / 波速 × 半径，斜率再除以半径；甩一下时池壁边堆起的浪高同样是 速度 / 波速
            Splat::Push { at, velocity, .. } | Splat::Kick { at, velocity, .. } => (at, (velocity[0].hypot(velocity[1]) / (self.params.speed * self.scale).max(1.0)).min(1.0) * 0.5),
        };
        if self.shape_at(at).is_none() || !level.is_finite() || level <= 0.0 {
            return false;
        }
        if self.level == 0.0 {
            self.stale = true;
            self.stirred.clear();
        }
        self.level = self.level.max(level);
        // 落在同一块玻璃里的点记一个就够（指针划过一路都在记）
        if !self.stirred.iter().any(|p| self.shape_at(*p).is_some_and(|a| a.contains(at))) {
            self.stirred.push(at);
        }
        if self.splats.len() == MAX_SPLATS {
            self.splats.pop();
        }
        self.splats.push((s, own));
        true
    }

    /// 水面还在动（要接着出帧）
    pub fn active(&self) -> bool {
        self.level > 0.0
    }

    /// 还要多少秒才平下来（不再有新的扰动的话）
    pub fn settles_in(&self) -> f32 {
        if self.level <= REST_SLOPE {
            return 0.0;
        }
        (self.level / REST_SLOPE).ln() / self.params.decay.max(1e-3)
    }

    /// 读水面用；停着的时候为 None
    pub fn readout(&self) -> Option<Readout<'_>> {
        let f = self.field.as_ref().filter(|_| self.active() && !self.stale)?;
        Some(Readout { view: if self.nested_any { &f.show.view } else { &f.a.view }, cell: f.cell, size: f.size })
    }

    /// 停着的时候放掉网格（窗口空闲时调用）
    pub fn trim(&mut self) {
        if !self.active() {
            self.field = None;
            self.shape_buffer = None;
            self.stale = true;
            self.mask_dirty = true;
        }
    }

    /// 测试用：底下那一层的水面（h, u, v）与墙两张贴图
    #[doc(hidden)]
    pub fn debug_textures(&self) -> Option<(&wgpu::Texture, &wgpu::Texture)> {
        let f = self.field.as_ref()?;
        Some((f.a.texture(), f.mask.texture()))
    }

    /// 测试用：上面那一层（框自己的水）与两层相加的那张
    #[doc(hidden)]
    pub fn debug_layers(&self) -> Option<(&wgpu::Texture, &wgpu::Texture)> {
        let f = self.field.as_ref()?;
        Some((f.a2.texture(), f.show.texture()))
    }

    /// 测试用：这一帧各子步的系数 (c², σ, γ, ν, 窄处的拖拽)（格与秒）
    #[doc(hidden)]
    pub fn debug_coefficients(&self) -> [f32; 5] {
        let (c2, sigma, damp, visc) = self.coefficients();
        [c2, sigma, damp, visc, self.drag().powi(3)]
    }

    /// 窄处的拖拽按多窄算（格）：半宽 r 格的玻璃里速度每秒多衰减 (drag / r)³
    fn drag(&self) -> f32 {
        self.params.narrow.max(0.0) * self.scale / self.cell
    }

    /// 子步长与一帧的子步数：每格多少设备像素决定了网格上的波速（格 / 秒）
    fn coefficients(&self) -> (f32, f32, f32, f32) {
        let p = self.params;
        let c = (p.speed * self.scale / self.cell).max(1.0);
        let c2 = c * c;
        // 色散：网格上最短的波（k² = 8）比没有表面张力时快 √(1 + dispersion)
        let sigma = p.dispersion.clamp(0.0, 1.0) * c2 / 8.0;
        // 振幅按 e^(−γt/2) 衰减
        let damp = 2.0 * p.decay.max(0.0);
        // 黏度按最短的波每秒多衰减多少来给：ν·k² = viscosity × 40/秒
        let visc = p.viscosity.clamp(0.0, 1.0) * 40.0 / 8.0;
        (c2, sigma, damp, visc)
    }

    /// 能稳定推进的最长子步（秒）。最快的频率按拉普拉斯 L 的谱半径的上界 Λ = 20/3（格舍戈林圆，池壁边上也成立）算：
    /// ω² ≤ c²(Λ + κΛ²) + σΛ²，κ 取上界 1/12
    pub fn max_substep(&self) -> f32 {
        let (c2, sigma, damp, visc) = self.coefficients();
        const SPECTRUM: f32 = 20.0 / 3.0;
        let omega = (c2 * (SPECTRUM + SPECTRUM * SPECTRUM / 12.0) + sigma * SPECTRUM * SPECTRUM).sqrt();
        (STABILITY / omega).min(0.2 / visc.max(1e-6)).min(0.5 / damp.max(1e-6))
    }

    fn ensure_field(&mut self) {
        if self.field.is_some() {
            return;
        }
        let [vw, vh] = self.viewport;
        let size = [(vw as f32 / self.cell).ceil().max(1.0) as u32, (vh as f32 / self.cell).ceil().max(1.0) as u32];
        let d = &self.device;
        let a = Target::field(d, "fluid_surface_a", size);
        let b = Target::field(d, "fluid_surface_b", size);
        let mask = Target::mask(d, "fluid_surface_mask", size);
        let lap = Target::lap(d, "fluid_surface_lap", size);
        let a2 = Target::field(d, "fluid_surface_a2", size);
        let b2 = Target::field(d, "fluid_surface_b2", size);
        let lap2 = Target::lap(d, "fluid_surface_lap2", size);
        let show = Target::field(d, "fluid_surface_show", size);
        // 第 3 个绑定是 L h，第 4 个是底下那一层这一子步的速度（上面那一层用）。用不上的随便绑一张这一遍不写的
        let sim = |from: &Target, lap: &Target, base: &Target| {
            d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fluid_surface_sim"),
                layout: &self.pipelines.sim_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.uniform, offset: 0, size: wgpu::BufferSize::new(size_of::<Sim>() as u64) }),
                    },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&from.view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&mask.view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&lap.view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&base.view) },
                ],
            })
        };
        let lap_group = sim(&a, &b, &b);
        let velocity_group = sim(&a, &lap, &lap);
        let height_group = sim(&b, &lap, &b);
        let lap2_group = sim(&a2, &b2, &b);
        let velocity2_group = sim(&a2, &lap2, &b);
        let height2_group = sim(&b2, &lap2, &b);
        let show_group = sim(&a2, &lap, &a);
        let carry = |uniform: &wgpu::Buffer, from: &Target| {
            d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fluid_surface_carry"),
                layout: &self.pipelines.carry_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&from.view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&mask.view) },
                ],
            })
        };
        let carry_group = carry(&self.carry_uniform[0], &a);
        let carry2_group = carry(&self.carry_uniform[1], &a2);
        let grid = d.create_buffer(&wgpu::BufferDescriptor { label: Some("fluid_surface_grid"), size: size_of::<Grid>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        self.queue.write_buffer(&grid, 0, bytemuck::bytes_of(&Grid { size: size.map(|v| v as f32), cell: self.cell, pad: 0.0 }));
        let grid_group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fluid_surface_grid"),
            layout: &self.pipelines.shape_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: grid.as_entire_binding() }],
        });
        self.field = Some(Field {
            size,
            cell: self.cell,
            a,
            b,
            mask,
            lap,
            a2,
            b2,
            lap2,
            show,
            lap_group,
            velocity_group,
            height_group,
            lap2_group,
            velocity2_group,
            height2_group,
            show_group,
            grid_group,
            carry_group,
            carry2_group,
        });
        self.mask_dirty = true;
        self.stale = true;
    }

    /// 墙按这一帧的玻璃重画
    fn draw_mask(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let bytes: &[u8] = bytemuck::cast_slice(&self.shapes);
        if !bytes.is_empty() && self.shape_buffer.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
            self.shape_buffer = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fluid_surface_shapes"),
                size: (bytes.len() as u64).next_power_of_two().max(1024),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(b) = self.shape_buffer.as_ref().filter(|_| !bytes.is_empty()) {
            self.queue.write_buffer(b, 0, bytes);
        }
        let f = self.field.as_ref().expect("ensure_field");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("fluid_surface_mask"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &f.mask.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        if let Some(b) = self.shape_buffer.as_ref().filter(|_| !bytes.is_empty()) {
            pass.set_bind_group(0, &f.grid_group, &[]);
            pass.set_vertex_buffer(0, b.slice(..bytes.len() as u64));
            // 按给的顺序画：连着的几块同一层的一次画完，换层时换管线
            let mut from = 0;
            while from < self.shapes.len() {
                let nested = self.shapes[from].nested();
                let to = self.shapes[from..].iter().position(|s| s.nested() != nested).map_or(self.shapes.len(), |k| from + k);
                pass.set_pipeline(if nested { &self.pipelines.shape_nested } else { &self.pipelines.shape });
                pass.draw(0..4, from as u32..to as u32);
                from = to;
            }
        }
        drop(pass);
        self.mask_dirty = false;
    }

    /// 推进 dt 秒（这一帧过了多久）。停着的时候什么也不做
    pub fn step(&mut self, encoder: &mut wgpu::CommandEncoder, dt: f32) {
        self.pipelines.refresh(&self.device, || Pipelines::new(&self.device));
        let movers = std::mem::take(&mut self.movers);
        if !self.active() {
            self.splats.clear();
            return;
        }
        if self.viewport[0] == 0 || self.viewport[1] == 0 || self.shapes.is_empty() {
            self.level = 0.0;
            self.splats.clear();
            return;
        }
        let dt = if dt.is_finite() { dt.clamp(0.0, MAX_FRAME) } else { 0.0 };
        self.ensure_field();
        if self.mask_dirty {
            self.draw_mask(encoder);
        }
        let f = self.field.as_ref().expect("ensure_field");
        let cleared = self.stale;
        if std::mem::take(&mut self.stale) {
            for t in [&f.a, &f.b, &f.lap, &f.a2, &f.b2, &f.lap2, &f.show] {
                drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fluid_surface_clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &t.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                }));
            }
        }
        if !cleared && !movers.is_empty() {
            self.carry_water(encoder, &movers);
        }
        let f = self.field.as_ref().expect("ensure_field");
        let max = self.max_substep();
        // 有新的扰动时，dt 为 0 的那一帧也走一步，把扰动放进去
        let n = ((dt / max).ceil() as u32).clamp(u32::from(!self.splats.is_empty()), MAX_SUBSTEPS);
        if n > 0 {
            let sub = (dt / n as f32).min(max).max(if dt == 0.0 { max * 0.25 } else { 0.0 });
            let (c2, sigma, damp, visc) = self.coefficients();
            let kappa = dispersion_kappa(c2, sub);
            let trap = self.params.trap.clamp(0.0, 1.0);
            let mut sim = Sim { size: f.size.map(|v| v as f32), dt: sub, c2, damp, visc, sigma, count: 0.0, drag: self.drag().powi(3), kappa, layer: 0.0, trap, splats: [[0.0; 4]; MAX_SPLATS], pushes: [[0.0; 4]; MAX_SPLATS] };
            let quiet = sim;
            let cell = self.cell;
            for (k, (s, own)) in self.splats.iter().enumerate() {
                // 只扰动一池（池号两层不重复，着色器按池号认是哪一层的）：按下、推一把落在底下那一层，
                // 碰一下面板上的一行，浪从这一行底下散开；框滚过停着的光标时落在框自己的水里
                let at = match *s {
                    Splat::Drop { at, .. } | Splat::Push { at, .. } | Splat::Kick { at, .. } => at,
                };
                let pool = match *s {
                    Splat::Kick { pool, .. } => pool as f32 + 1.0,
                    _ if *own => self.shape_at(at).map_or(0.0, |s| s.pool as f32 + 1.0),
                    _ => self.base_at(at).map_or(0.0, |s| s.pool as f32 + 1.0),
                };
                match *s {
                    Splat::Drop { at, radius, depth } => {
                        sim.splats[k] = [at[0] / cell, at[1] / cell, (radius / cell).max(0.75), depth / cell];
                        sim.pushes[k] = [0.0, 0.0, pool, 0.0];
                    }
                    Splat::Push { at, radius, velocity } => {
                        sim.splats[k] = [at[0] / cell, at[1] / cell, (radius / cell).max(0.75), 0.0];
                        sim.pushes[k] = [velocity[0] / cell, velocity[1] / cell, pool, 0.0];
                    }
                    Splat::Kick { velocity, .. } => {
                        sim.splats[k] = [0.0; 4];
                        sim.pushes[k] = [velocity[0] / cell, velocity[1] / cell, pool, 1.0];
                    }
                }
            }
            sim.count = self.splats.len() as f32;
            let stride = self.stride as usize;
            let mut bytes = vec![0_u8; stride * 4];
            let boxed = |v: Sim| Sim { layer: 1.0, drag: v.drag * BOX_DRAG, ..v };
            for (k, v) in [sim, quiet, boxed(sim), boxed(quiet)].iter().enumerate() {
                bytes[stride * k..][..size_of::<Sim>()].copy_from_slice(bytemuck::bytes_of(v));
            }
            self.queue.write_buffer(&self.uniform, 0, &bytes);
            let stirred: Vec<Shape> = self.shapes.iter().filter(|s| self.stirred.iter().any(|p| s.contains(*p))).copied().collect();
            let rect = active_rect(&stirred, cell, f.size);
            // 上面那一层只在被扰动的那片里有框时才算
            let boxes = self.nested_any && overlaps(&self.shapes, rect, cell);
            for i in 0..n {
                let offset = if i == 0 { 0 } else { self.stride as u32 };
                run(encoder, &f.lap.view, &self.pipelines.lap, &f.lap_group, offset, rect);
                run(encoder, &f.b.view, &self.pipelines.velocity, &f.velocity_group, offset, rect);
                if boxes {
                    // 框里的水要读底下那一层这一子步的速度（b）：在底下那一层推进高度之前算
                    let offset = offset + 2 * self.stride as u32;
                    run(encoder, &f.lap2.view, &self.pipelines.lap, &f.lap2_group, offset, rect);
                    run(encoder, &f.b2.view, &self.pipelines.velocity, &f.velocity2_group, offset, rect);
                    run(encoder, &f.a2.view, &self.pipelines.height, &f.height2_group, offset, rect);
                }
                run(encoder, &f.a.view, &self.pipelines.height, &f.height_group, offset, rect);
            }
        }
        if self.nested_any {
            // 两层相加给着色器读：整张网格一遍（每格一次读写，比水面的一个子步便宜得多），挪动的玻璃带走的水也在里面
            let f = self.field.as_ref().expect("ensure_field");
            run(encoder, &f.show.view, &self.pipelines.show, &f.show_group, 0, [0, 0, f.size[0], f.size[1]]);
        }
        self.splats.clear();
        // 按水面真正走过的时间衰减：子步封了顶慢放时，水面没走完的那段不算，不然显卡上还在荡、这里先判成平了
        let advanced = if n > 0 { (dt / n as f32).min(max) * n as f32 } else { 0.0 };
        self.level *= (-self.params.decay.max(0.0) * advanced).exp();
        if self.level < REST_SLOPE {
            self.level = 0.0;
        }
    }
}

impl Surface {
    /// 挪动的玻璃里的水带过去：读 a 写 b，再把这一片拷回 a（叠在别的玻璃里的框：上面那一层，读 a2 写 b2 再拷回 a2）。
    /// 只动挪动的玻璃挪动前后与被扰动的玻璃所在的那一片
    fn carry_water(&mut self, encoder: &mut wgpu::CommandEncoder, movers: &[Mover]) {
        let nested = |m: &Mover| self.shapes.iter().any(|s| s.nested() && s.rect == m.rect);
        let (top, base): (Vec<Mover>, Vec<Mover>) = movers.iter().partition(|m| nested(m));
        self.carry_layer(encoder, &base, 0);
        self.carry_layer(encoder, &top, 1);
    }

    fn carry_layer(&self, encoder: &mut wgpu::CommandEncoder, movers: &[Mover], layer: usize) {
        if movers.is_empty() {
            return;
        }
        let f = self.field.as_ref().expect("ensure_field");
        let cell = self.cell;
        let mut carry = Carry { size: f.size.map(|v| v as f32), count: movers.len() as f32, layer: layer as f32, rects: [[0.0; 4]; MAX_MOVERS], shifts: [[0.0; 4]; MAX_MOVERS] };
        let mut cover: Vec<Shape> = self.shapes.iter().filter(|s| self.stirred.iter().any(|p| s.contains(*p))).copied().collect();
        for (k, m) in movers.iter().enumerate() {
            carry.rects[k] = m.rect.map(|v| v / cell);
            // 池号 + 1，0 为不知道（见 Mover::pools）
            let [pool, from] = m.pools.map_or([0.0; 2], |p| p.map(|v| v as f32 + 1.0));
            carry.shifts[k] = [m.shift[0] / cell, m.shift[1] / cell, pool, from];
            cover.push(Shape::new(m.rect, 0.0));
            cover.push(Shape::new(m.before(), 0.0));
        }
        self.queue.write_buffer(&self.carry_uniform[layer], 0, bytemuck::bytes_of(&carry));
        let rect = active_rect(&cover, cell, f.size);
        let [x, y, w, h] = rect;
        if w == 0 || h == 0 {
            return;
        }
        let (from, to, group) = if layer == 0 { (&f.a, &f.b, &f.carry_group) } else { (&f.a2, &f.b2, &f.carry2_group) };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("fluid_surface_carry"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &to.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_scissor_rect(x, y, w, h);
            pass.set_pipeline(&self.pipelines.carry);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        let origin = wgpu::Origin3d { x, y, z: 0 };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo { texture: to.texture(), mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyTextureInfo { texture: from.texture(), mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
}

/// 有形状叠在这片（格）里
fn overlaps(shapes: &[Shape], [x, y, w, h]: [u32; 4], cell: f32) -> bool {
    let (x0, y0, x1, y1) = (x as f32 * cell, y as f32 * cell, (x + w) as f32 * cell, (y + h) as f32 * cell);
    shapes.iter().filter(|s| s.nested()).any(|s| s.rect[0] < x1 && s.rect[0] + s.rect[2] > x0 && s.rect[1] < y1 && s.rect[1] + s.rect[3] > y0)
}

fn contains_point([x, y, w, h]: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= x && p[0] < x + w && p[1] >= y && p[1] < y + h
}

/// 只算被扰动过的那几块玻璃所在的地方（格）：x、y、宽、高。别的玻璃里的水一直是平的，整片窗口大多是天空，更没有水
fn active_rect(shapes: &[Shape], cell: f32, size: [u32; 2]) -> [u32; 4] {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for s in shapes {
        let [x, y, w, h] = s.rect;
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + w);
        y1 = y1.max(y + h);
    }
    let lo = |v: f32, max: u32| ((v / cell).floor() as i64 - 2).clamp(0, i64::from(max)) as u32;
    let hi = |v: f32, max: u32| ((v / cell).ceil() as i64 + 2).clamp(0, i64::from(max)) as u32;
    let (ax, ay, bx, by) = (lo(x0, size[0]), lo(y0, size[1]), hi(x1, size[0]), hi(y1, size[1]));
    [ax, ay, bx.saturating_sub(ax), by.saturating_sub(ay)]
}

/// 波速那一项的四阶修正（见 surface.wgsl 开头）：κ = (1 − c²dt²) / 12，c 与 dt 按格与秒
#[doc(hidden)]
pub fn dispersion_kappa(c2: f32, dt: f32) -> f32 {
    ((1.0 - c2 * dt * dt) / 12.0).max(0.0)
}

fn run(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, pipeline: &wgpu::RenderPipeline, group: &wgpu::BindGroup, offset: u32, [x, y, w, h]: [u32; 4]) {
    if w == 0 || h == 0 {
        return;
    }
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("fluid_surface_step"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            // 只写玻璃那一块，外面的留着（都是 0）
            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
        })],
        ..Default::default()
    });
    pass.set_scissor_rect(x, y, w, h);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[offset]);
    pass.draw(0..3, 0..1);
}
