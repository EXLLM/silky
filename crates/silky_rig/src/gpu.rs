//! GPU 画法（wgpu）：与 raster.rs 画出来的一样——预乘 alpha 的 RGBA8，取景、混合、遮罩都相同——只是交给显卡：
//! - 贴图连同各级 mipmap（最清晰一级同样预先反锐化，见 raster::Texture）只上传一次。三线性采样、按像素选级别：
//!   不像 CPU 画法那样按网格选一级，网格伸缩时不在两级之间闪，用不着 LOD_HOLD；
//! - 每帧只写顶点位置（画布坐标，几千个点）与每个网格的不透明度，取景变换在顶点着色器里做；
//! - 官方默认只画正面（屏幕上顺时针的三角形，见 DrawData::culling），遮罩网格同样如此。一种混合方式、是否只画正面对应一条管线，模型用不到的不建；
//! - 遮罩：各遮罩组先画进遮罩纹理的一个通道（一层四组，与画面同尺寸），带遮罩的网格按像素取覆盖度相乘；
//! - 画进离屏纹理，由调用方合成到窗口上：整个人物按一个图层淡入淡出，加法、乘法混合也只与人物自己画出的部分相混。
//!
//! 参数、动作、物理与形变仍在 CPU 上算（Puppet::update，一帧约 0.05ms）：形变器一层套一层、前后依赖，
//! 搬进计算着色器要按层数一趟趟调度，省下的远不及多出来的开销

use std::sync::{Arc, Mutex, PoisonError};

use silky_shader::{wgsl, Hot, Wgsl};
use wgpu::util::DeviceExt;

use crate::bulk::{self, Bulk};
use crate::raster::Texture;
use crate::rig::{Blend, Color, Rig};
use crate::{Model, Puppet};

static SHADER: Wgsl = wgsl!("src/gpu.wgsl");

/// 离屏纹理与遮罩纹理的格式：与 CPU 画法同精度
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
// 顶点、贴图都按内存里的样子直接交给显卡
const _: () = assert!(cfg!(target_endian = "little"));

/// 一帧要画的样子：从 Puppet 拷出来，只有顶点与不透明度，可以交给别的线程
#[derive(Clone)]
pub struct GpuFrame {
    /// 全部网格的顶点（画布坐标，x、y 交替），按网格依次排，与顶点缓冲的布局一致
    verts: Vec<f32>,
    /// 这一帧要画的网格（绘制顺序）及其不透明度、乘算色与屏幕色
    draws: Vec<(u32, f32, Color)>,
    /// 各网格此刻可见与否（遮罩只用可见的网格）
    visible: Vec<bool>,
}

impl Puppet {
    /// 此刻（上一次 update 之后）的样子，给 GPU 画
    pub fn gpu_frame(&self, model: &Model) -> GpuFrame {
        let rig = &model.rig;
        let total: usize = rig.drawables.iter().map(|d| d.points).sum();
        let mut verts = Vec::with_capacity(total * 2);
        let mut visible = Vec::with_capacity(rig.drawables.len());
        for (d, st) in rig.drawables.iter().zip(&self.pose.draws) {
            let src = st.vertices();
            let n = d.points * 2;
            let ok = src.len() >= n && st.visible();
            if src.len() >= n {
                // 与 CPU 画法一样夹住离谱的坐标，免得个别坏网格拉出横贯画面的三角形。NaN 夹不住，交给显卡的结果各家不同，同样按 0 算
                verts.extend(src[..n].iter().map(|&v| if v.is_nan() { 0.0 } else { v.clamp(-1e6, 1e6) }));
            } else {
                verts.resize(verts.len() + n, 0.0);
            }
            visible.push(ok);
        }
        let draws = self
            .seq
            .iter()
            .filter(|&&i| visible[i] && rig.drawables[i].texture < model.texture_count())
            .map(|&i| (i as u32, self.pose.draws[i].opacity.clamp(0.0, 1.0), self.pose.draws[i].color))
            .filter(|&(_, o, _)| o > 0.0)
            .collect();
        GpuFrame { verts, draws, visible }
    }
}

/// 画好的一帧：离屏纹理（预乘 alpha）的左上角 uv_max 那么大的一块
#[derive(Clone)]
pub struct Rendered {
    pub device: Arc<wgpu::Device>,
    pub view: wgpu::TextureView,
    pub uv_max: [f32; 2],
    pub size: [u32; 2],
    /// 形体（[`GpuRenderer::render_shaped_in`] 才有）：比 view 每边小 [`SHAPE_DOWN`] 倍、uv 对齐，r 前表面的高度、gb 坡度、a 这一层的厚度（像素，见 gpu.wgsl 的 fs_shape）
    pub shape: Option<wgpu::TextureView>,
    /// 材质图（同上才有）：与 view 同尺寸，预乘的 r 皮肤、g 头发、b 光滑的，a 覆盖度（见 gpu.wgsl 的 fs_draw_lit）
    pub material: Option<wgpu::TextureView>,
    /// 这一帧每只眼的圆（见 eyes_in）：中心 u、v，半径 u、v，按离屏纹理的归一化坐标，最多 MAX_EYES 只
    pub eyes: Vec<[f32; 4]>,
}

/// 最多量几只眼（silky_sky 的 actor.wgsl 同样大小）
pub const MAX_EYES: usize = 4;

/// 这一帧每只眼的圆：瞳孔（material.rs 的 Cornea）各网格此刻顶点的外接框，叠在一起的并成一只（瞳孔、虹膜分开画的模型），
/// 换到离屏纹理（size 像素）的归一化坐标。按网格量，不按画出来的像素：瞳孔上半常被眼皮、眼白的遮罩剪掉，角膜的球还是整个虹膜那么大。
/// 闭眼时瞳孔被剪光，材质图上没有光滑的那一块，圆在也不起作用。网格比画的东西多出的那一点边不管（几个像素）
fn eyes_in(model: &Model, frame: &GpuFrame, v: &crate::raster::View, size: [f32; 2]) -> Vec<[f32; 4]> {
    let rig = &model.rig;
    let mut starts = Vec::with_capacity(rig.drawables.len());
    let mut at = 0;
    for d in &rig.drawables {
        starts.push(at);
        at += d.points * 2;
    }
    // 外接框（像素）：x0、y0、x1、y1
    let mut boxes: Vec<[f32; 4]> = Vec::new();
    for &(i, _, _) in &frame.draws {
        let i = i as usize;
        if model.materials.get(i) != Some(&crate::material::Material::Cornea) {
            continue;
        }
        let Some(pts) = frame.verts.get(starts[i]..starts[i] + rig.drawables[i].points * 2) else { continue };
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for &[px, py] in pts.as_chunks::<2>().0 {
            let (x, y) = (px * v.scale + v.dx, py * v.scale + v.dy);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        if b[2] > b[0] && b[3] > b[1] {
            boxes.push(b);
        }
    }
    circles(boxes, size)
}

/// 瞳孔各网格的外接框（像素：x0、y0、x1、y1）→ 每只眼的圆：叠在一起的并成一只，大的先，最多 MAX_EYES 只
fn circles(mut boxes: Vec<[f32; 4]>, size: [f32; 2]) -> Vec<[f32; 4]> {
    // 叠在一起的并起来，并到不再变
    let overlap = |a: &[f32; 4], b: &[f32; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for j in 0..boxes.len() {
            for k in j + 1..boxes.len() {
                if overlap(&boxes[j], &boxes[k]) {
                    let b = boxes.swap_remove(k);
                    let a = &mut boxes[j];
                    *a = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
    // 大的先：不到一个像素的不算
    boxes.retain(|b| b[2] - b[0] >= 2.0 && b[3] - b[1] >= 2.0);
    boxes.sort_by(|a, b| ((b[2] - b[0]) * (b[3] - b[1])).total_cmp(&((a[2] - a[0]) * (a[3] - a[1]))));
    boxes.truncate(MAX_EYES);
    boxes.iter().map(|b| [(b[0] + b[2]) * 0.5 / size[0], (b[1] + b[3]) * 0.5 / size[1], (b[2] - b[0]) * 0.5 / size[0], (b[3] - b[1]) * 0.5 / size[1]]).collect()
}

/// 材质图的格式
pub const MATERIAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// 形体纹理的格式
pub const SHAPE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// 形体纹理比离屏画面每边小几倍。受光把形体缩到形体图上（silky_sky 的 actor_shape.wgsl fs_layered），一格是显示上四个像素上下、
/// 超采样后八个纹素，每格只取八个点：按画面的分辨率画，64 个纹素里大半白画。每边小 2 倍时一格还有 4×4 个纹素，八个点各落在不同的纹素上：
/// 与每格 64 个点的平均逐格对照（四个模型，900 像素高），阳光 P99 误差 0.07～0.11，按画面分辨率画时 0.07～0.09；
/// 小 4 倍时每个纹素取两次，误差到 0.10～0.15，比小 2 倍只多省 0.01 ms（RTX 2060），不值。
/// 离屏纹理的尺寸是 64 的倍数，除得尽：两边的归一化坐标正好对齐
pub const SHAPE_DOWN: u32 = 2;

/// 一个模型在某个 GPU 设备上的资源，外加几个离屏纹理（舞台、缩略图各用一个，见 render 的 slot）。
/// 第一次画时才建；设备换了（显卡重置）就重建
pub struct GpuRenderer {
    model: Arc<Model>,
    state: Mutex<Option<State>>,
}

struct State {
    device: Arc<wgpu::Device>,
    textures: Vec<wgpu::BindGroup>,
    /// 各网格在顶点缓冲、索引缓冲里的位置
    ranges: Vec<Range>,
    /// 各网格的遮罩组（下标进 Rig::mask_sets，显卡放不下的组不算）
    mask_of: Vec<Option<usize>>,
    /// 用得上的遮罩组数（Rig::mask_sets 的前这么多个）
    mask_set_count: usize,
    /// 遮罩纹理至少几层（见 State::new）
    min_mask_layers: u32,
    positions: wgpu::Buffer,
    uvs: wgpu::Buffer,
    /// 各顶点的中面深度（画布单位，形体用，见 bulk.rs）
    lifts: wgpu::Buffer,
    indices: wgpu::Buffer,
    view_buf: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    draw_buf: wgpu::Buffer,
    draw_group: wgpu::BindGroup,
    draw_stride: u64,
    draw_cap: u64,
    mask_layout: wgpu::BindGroupLayout,
    draw_pipe_layout: wgpu::PipelineLayout,
    mask_pipe_layout: wgpu::PipelineLayout,
    /// gpu.wgsl 改了（热重载）就重建；贴图、网格不动（内存里的贴图上传后已经放掉）
    pipes: Hot<Pipes>,
    targets: Vec<Option<Target>>,
    /// 每个网格自己的形体（bulk.rs）：贴图上传之前烘焙，没有贴图时为 None
    bulk: Option<BulkGpu>,
    shape_pipe_layout: wgpu::PipelineLayout,
}

/// 形体页上传到显卡：每张贴图一个绑定（颜色、采样器、形体页），哪些网格是画在别的网格上的花纹（形体图里不画）
struct BulkGpu {
    groups: Vec<wgpu::BindGroup>,
    decal: Vec<bool>,
}

struct Pipes {
    /// 网格的管线：下标见 draw_pipe。模型用不到的组合没有建
    draws: [Option<wgpu::RenderPipeline>; 6],
    /// 遮罩的管线：下标为是否只画正面
    masks: [Option<wgpu::RenderPipeline>; 2],
    /// 形体的管线（fs_shape）：下标为是否只画正面
    shapes: [Option<wgpu::RenderPipeline>; 2],
    /// 受光时画网格的管线（fs_draw_lit）：同 draws，另多写一张材质图
    lit_draws: [Option<wgpu::RenderPipeline>; 6],
}

#[derive(Clone, Copy)]
struct Range {
    first_index: u32,
    index_count: u32,
}

struct Target {
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    /// 形体、材质图（要的时候才建，与 color 同尺寸）
    shape: Option<wgpu::TextureView>,
    material: Option<wgpu::TextureView>,
    layer_views: Vec<wgpu::TextureView>,
    mask_group: wgpu::BindGroup,
}

/// 每帧绘制用的资源（draw_resources 建出来，交给 State）
struct DrawRes {
    mask_set_count: usize,
    mask_of: Vec<Option<usize>>,
    min_mask_layers: u32,
    mask_layout: wgpu::BindGroupLayout,
    view_buf: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    draw_buf: wgpu::Buffer,
    draw_group: wgpu::BindGroup,
    draw_stride: u64,
    draw_cap: u64,
    draw_pipe_layout: wgpu::PipelineLayout,
    mask_pipe_layout: wgpu::PipelineLayout,
    shape_pipe_layout: wgpu::PipelineLayout,
    pipes: Hot<Pipes>,
}

/// 每个网格的一份 uniform（与 gpu.wgsl 的 Draw 一致）
#[repr(C)]
#[derive(Clone, Copy)]
struct DrawUniform {
    channel: [f32; 4],
    opacity: f32,
    mask_layer: i32,
    /// 反向遮罩为 1
    invert: f32,
    pad: f32,
    /// 乘算色、屏幕色（rgb，第四个不用）
    multiply: [f32; 4],
    screen: [f32; 4],
    /// 材质（material.rs）
    material: [f32; 4],
}

impl DrawUniform {
    fn new(channel: [f32; 4], opacity: f32, mask_layer: i32, invert: bool, c: &Color, material: [f32; 4]) -> Self {
        Self { channel, opacity, mask_layer, invert: f32::from(u8::from(invert)), pad: 0.0, multiply: [c[0], c[1], c[2], 1.0], screen: [c[3], c[4], c[5], 0.0], material }
    }
}

/// 网格与遮罩的管线（gpu.wgsl）：模型用不到的组合不建
fn pipes(device: &wgpu::Device, rig: &Rig, mask_set_count: usize, draw_pipe_layout: &wgpu::PipelineLayout, mask_pipe_layout: &wgpu::PipelineLayout, shape_pipe_layout: &wgpu::PipelineLayout) -> Pipes {
    let module = SHADER.module(device, "rig_shader");
    let attrs = [
        [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 }],
        [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 1 }],
        [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 0, shader_location: 2 }],
    ];
    let buffers = [
        Some(wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs[0] }),
        Some(wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs[1] }),
        Some(wgpu::VertexBufferLayout { array_stride: 4, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs[2] }),
    ];
    let pipeline = |label: &str, layout: &wgpu::PipelineLayout, fs: &str, targets: &[Option<wgpu::ColorTargetState>], culling: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fs),
                targets,
                compilation_options: Default::default(),
            }),
            // 取景变换把 y 轴翻成了朝上，屏幕上看到的绕向不变：正面仍是顺时针（与官方的 glFrontFace(GL_CW) 相同）
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Cw,
                cull_mode: culling.then_some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as Op};
    let comp = |src, dst| C { src_factor: src, dst_factor: dst, operation: Op::Add };
    // 与 raster.rs 的 band 相同：普通为预乘 over；加法、乘法只改颜色，alpha 留着底下的
    let keep_alpha = comp(F::Zero, F::One);
    let blended = |color, alpha| wgpu::ColorTargetState { format: FORMAT, blend: Some(wgpu::BlendState { color, alpha }), write_mask: wgpu::ColorWrites::ALL };
    let over = comp(F::One, F::OneMinusSrcAlpha);
    let combos = [(Blend::Normal, false), (Blend::Normal, true), (Blend::Add, false), (Blend::Add, true), (Blend::Multiply, false), (Blend::Multiply, true)];
    let color = |blend| match blend {
        Blend::Normal => ("rig_normal", blended(over, over)),
        Blend::Add => ("rig_add", blended(comp(F::One, F::One), keep_alpha)),
        Blend::Multiply => ("rig_multiply", blended(comp(F::Dst, F::OneMinusSrcAlpha), keep_alpha)),
    };
    let draws = combos.map(|(blend, culling)| {
        rig.drawables.iter().any(|d| d.blend == blend && d.culling == culling).then(|| {
            let (label, target) = color(blend);
            pipeline(label, draw_pipe_layout, "fs_draw", &[Some(target)], culling)
        })
    });
    // 材质图与颜色同一遍画（第二个输出）：原来单独一遍，网格、遮罩全再走一次。普通混合的网格按预乘 over 叠上去，
    // 加法、乘法的网格不写材质图（写掩码为空），与原来只画普通混合的网格一样
    let lit_draws = combos.map(|(blend, culling)| {
        rig.drawables.iter().any(|d| d.blend == blend && d.culling == culling).then(|| {
            let (label, target) = color(blend);
            let write_mask = if blend == Blend::Normal { wgpu::ColorWrites::ALL } else { wgpu::ColorWrites::empty() };
            let material = wgpu::ColorTargetState { format: MATERIAL_FORMAT, blend: Some(wgpu::BlendState { color: over, alpha: over }), write_mask };
            pipeline(label, draw_pipe_layout, "fs_draw_lit", &[Some(target), Some(material)], culling)
        })
    });
    let masks = [false, true].map(|culling| {
        let used = rig.mask_sets[..mask_set_count].iter().flatten().any(|&m| rig.drawables[m].culling == culling);
        used.then(|| pipeline("rig_mask", mask_pipe_layout, "fs_mask", &[Some(blended(comp(F::One, F::One), comp(F::One, F::One)))], culling))
    });
    // 形体：直接覆盖（后画的在前面），几乎透明的地方 discard
    let shapes = [false, true].map(|culling| {
        let used = rig.drawables.iter().any(|d| d.blend == Blend::Normal && d.culling == culling);
        used.then(|| pipeline("rig_shape", shape_pipe_layout, "fs_shape", &[Some(wgpu::ColorTargetState { format: SHAPE_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })], culling))
    });
    Pipes { draws, masks, shapes, lit_draws }
}

/// 画不画受光用的图：不画、只画材质图（形体留着上次的）、材质图和形体都画
#[derive(Clone, Copy, PartialEq)]
enum Lit {
    No,
    Material,
    Shape,
}

/// 网格管线的下标
fn draw_pipe(blend: Blend, culling: bool) -> usize {
    blend as usize * 2 + usize::from(culling)
}

fn bytes_of<T: Copy>(v: &T) -> &[u8] {
    // SAFETY: 只用于 #[repr(C)]、全是 f32 / i32、没有填充字节的结构
    unsafe { std::slice::from_raw_parts((v as *const T).cast::<u8>(), size_of::<T>()) }
}

fn f32_bytes(v: &[f32]) -> &[u8] {
    // SAFETY: f32 没有无效的位模式，按字节读出来就是它在内存里的样子
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), size_of_val(v)) }
}

fn u16_bytes(v: &[u16]) -> &[u8] {
    // SAFETY: 同上
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), size_of_val(v)) }
}

fn u32_bytes(v: &[u32]) -> &[u8] {
    // SAFETY: 同上
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), size_of_val(v)) }
}

impl GpuRenderer {
    pub fn new(model: Arc<Model>) -> Self {
        Self { model, state: Mutex::new(None) }
    }

    pub fn model(&self) -> &Arc<Model> {
        &self.model
    }

    /// 把 frame 画进第 slot 个离屏纹理左上角的 w×h（清成透明），取景同 CPU 画法（铺满、居中、底边对齐）。
    /// 命令录进 encoder，由调用方提交；返回的纹理在下次画同一个 slot 之前一直有效
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        device: &Arc<wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        frame: &GpuFrame,
        w: u32,
        h: u32,
    ) -> Option<Rendered> {
        self.render_in(device, queue, encoder, slot, frame, w, h, [0.0, 0.0, w as f32, h as f32])
    }

    /// 同 render，取景范围铺进 w×h 里的 frame_box (x, y, w, h) 这个框：框可以落在小数像素上，
    /// 人物滑动时按亚像素平移（离屏纹理再一比一或整数倍缩小贴出去，不必重新采样），也可以按整数倍超采样
    #[allow(clippy::too_many_arguments)]
    pub fn render_in(
        &self,
        device: &Arc<wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        frame: &GpuFrame,
        w: u32,
        h: u32,
        frame_box: [f32; 4],
    ) -> Option<Rendered> {
        self.render_with(device, queue, encoder, slot, frame, w, h, frame_box, Lit::No)
    }

    /// 同 render_in，顺带画出形体（[`Rendered::shape`]，给受光用）。模型没有贴图时没有形体
    #[allow(clippy::too_many_arguments)]
    pub fn render_shaped_in(
        &self,
        device: &Arc<wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        frame: &GpuFrame,
        w: u32,
        h: u32,
        frame_box: [f32; 4],
    ) -> Option<Rendered> {
        self.render_with(device, queue, encoder, slot, frame, w, h, frame_box, Lit::Shape)
    }

    /// 同 render_shaped_in，但不重画形体：形体纹理留着上一次 render_shaped_in 画的（姿势只动了一点，见 app 的 rig.rs），
    /// 材质图照画（跟颜色同一遍，几乎不多花）
    #[allow(clippy::too_many_arguments)]
    pub fn render_material_in(
        &self,
        device: &Arc<wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        frame: &GpuFrame,
        w: u32,
        h: u32,
        frame_box: [f32; 4],
    ) -> Option<Rendered> {
        self.render_with(device, queue, encoder, slot, frame, w, h, frame_box, Lit::Material)
    }

    /// now 比 base 的形体动了多少：看得见的网格的顶点最大位移，按 frame_box 取景后离屏纹理的纹素算。
    /// 显隐、绘制次序变了，或某个网格的不透明度跨过 0.5（fs_shape 按它取舍）、变了 0.25 以上（覆盖度跟着变）时为 None：非重画不可
    pub fn shape_shift(&self, now: &GpuFrame, base: &GpuFrame, frame_box: [f32; 4]) -> Option<f32> {
        if now.visible != base.visible || now.verts.len() != base.verts.len() || now.draws.len() != base.draws.len() {
            return None;
        }
        let same = |(a, b): (&(u32, f32, Color), &(u32, f32, Color))| a.0 == b.0 && (a.1 >= 0.5) == (b.1 >= 0.5) && (a.1 - b.1).abs() <= 0.25;
        if !now.draws.iter().zip(&base.draws).all(same) {
            return None;
        }
        let mut at = 0;
        let mut worst = 0.0f32;
        for (d, &shown) in self.model.rig.drawables.iter().zip(&now.visible) {
            let n = d.points * 2;
            if shown {
                for (p, q) in now.verts[at..at + n].as_chunks::<2>().0.iter().zip(base.verts[at..at + n].as_chunks::<2>().0) {
                    worst = worst.max((p[0] - q[0]).hypot(p[1] - q[1]));
                }
            }
            at += n;
        }
        Some(worst * crate::framing_in(&self.model, frame_box).scale)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_with(
        &self,
        device: &Arc<wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        frame: &GpuFrame,
        w: u32,
        h: u32,
        frame_box: [f32; 4],
        lit: Lit,
    ) -> Option<Rendered> {
        let limit = device.limits().max_texture_dimension_2d;
        let (w, h) = (w.clamp(1, limit), h.clamp(1, limit));
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Self::ensure(&mut guard, device, queue, &self.model);
        let st = guard.as_mut()?;
        st.pipes.refresh(device, || pipes(device, &self.model.rig, st.mask_set_count, &st.draw_pipe_layout, &st.mask_pipe_layout, &st.shape_pipe_layout));
        if frame.verts.len() * 4 != st.positions.size() as usize || frame.visible.len() != st.ranges.len() {
            return None;
        }
        st.render(encoder, &self.model, slot, frame, w, h, frame_box, lit)
    }

    fn ensure(state: &mut Option<State>, device: &Arc<wgpu::Device>, queue: &wgpu::Queue, model: &Model) {
        if state.as_ref().is_none_or(|s| !Arc::ptr_eq(&s.device, device)) {
            *state = State::new(device, queue, model);
        }
    }

    /// 提前把贴图、网格、管线建到这块显卡上。放在读模型的后台线程里调用：人物第一次上台的那一帧不必等它们（十几毫秒）
    pub fn warm(&self, device: &Arc<wgpu::Device>, queue: &wgpu::Queue) {
        Self::ensure(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner), device, queue, &self.model);
    }

    /// 放掉第 slot 个离屏纹理（连同和画面一样大的遮罩层）：人物下台后不必一直占着显存。
    /// 贴图、网格留着，再上台时不用重新上传；还在用的那一帧的纹理等它画完才真正释放
    pub fn release_target(&self, slot: usize) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(t) = guard.as_mut().and_then(|s| s.targets.get_mut(slot)) {
            *t = None;
        }
    }
}

impl State {
    fn new(device: &Arc<wgpu::Device>, queue: &wgpu::Queue, model: &Model) -> Option<Self> {
        let rig = &model.rig;
        let pixels = model.pixels()?;
        let (sampler, tex_layout) = Self::sampler_and_texture_layout(device);
        let baked = Self::bake_shape(model, &pixels);
        let shape_tex_layout = Self::shape_texture_layout(device);
        let (textures, bulk_groups) = Self::upload_textures(device, queue, &pixels, &baked.pages, &sampler, &tex_layout, &shape_tex_layout);
        let (positions, uvs, lifts, indices, ranges) = Self::static_buffers(device, rig, &baked);
        let DrawRes { mask_set_count, mask_of, min_mask_layers, mask_layout, view_buf, view_group, draw_buf, draw_group, draw_stride, draw_cap, draw_pipe_layout, mask_pipe_layout, shape_pipe_layout, pipes } =
            Self::draw_resources(device, rig, &tex_layout, &shape_tex_layout);
        let state = Self {
            device: device.clone(),
            textures,
            ranges,
            mask_of,
            mask_set_count,
            min_mask_layers,
            positions,
            uvs,
            lifts,
            indices,
            view_buf,
            view_group,
            draw_buf,
            draw_group,
            draw_stride,
            draw_cap,
            mask_layout,
            draw_pipe_layout,
            mask_pipe_layout,
            pipes,
            targets: Vec::new(),
            bulk: Some(BulkGpu { groups: bulk_groups, decal: baked.decal }),
            shape_pipe_layout,
        };
        // 显存里有了：内存里那一份不再留着（见 Pixels）
        model.release_pixels();
        Some(state)
    }

    /// 采样器与贴图的绑定布局（颜色与采样器）
    fn sampler_and_texture_layout(device: &Arc<wgpu::Device>) -> (wgpu::Sampler, wgpu::BindGroupLayout) {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rig_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rig_texture_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        (sampler, tex_layout)
    }

    /// 形体：贴图还在内存里时烘焙（几十到一两百毫秒，与上传一样在读模型的后台线程里）
    fn bake_shape(model: &Model, pixels: &Arc<Vec<Texture>>) -> Bulk {
        let rig = &model.rig;
        let mut p = crate::Puppet::new(model);
        p.update(model, 0.0);
        let rest: Vec<(&[f32], f32)> = p.pose.draws.iter().map(|d| (d.vertices(), d.opacity)).collect();
        // 藏着的网格也要排进去（lift 里给深度、认花纹，但不挡后面的）：只按此刻画的那些排的话，张开的嘴、别的手势出现时中面在画布上，
        // 在脸、身子里凹下去一个坑，遮蔽、自阴影在嘴边、袖子上一团灰
        let mut all = Vec::new();
        rig.sequence_all(&p.pose, &mut all);
        Bulk::bake(rig, &pixels, &rest, &all, model.bounds, &model.materials)
    }

    /// 形体页的贴图绑定布局：颜色、采样器、形体页
    fn shape_texture_layout(device: &Arc<wgpu::Device>) -> wgpu::BindGroupLayout {
        let shape_tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rig_shape_texture_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
            ],
        });
        shape_tex_layout
    }

    /// 每张贴图上传到显卡（mip 链、形体页），各建一个绑定：网格的贴图绑定、形体页的绑定
    fn upload_textures(device: &Arc<wgpu::Device>, queue: &wgpu::Queue, pixels: &Arc<Vec<Texture>>, pages: &[crate::bulk::Page], sampler: &wgpu::Sampler, tex_layout: &wgpu::BindGroupLayout, shape_tex_layout: &wgpu::BindGroupLayout) -> (Vec<wgpu::BindGroup>, Vec<wgpu::BindGroup>) {
        let mut bulk_groups = Vec::with_capacity(pixels.len());
        let limit = device.limits().max_texture_dimension_2d as usize;
        let textures: Vec<wgpu::BindGroup> = pixels
            .iter()
            .zip(pages)
            .map(|(t, page)| {
                // 显卡的贴图上限比最清晰的一级还小时从放得下的一级开始（最小一级 1×1，总放得下）
                let levels: Vec<_> = t.levels().filter(|l| l.0 <= limit && l.1 <= limit).collect();
                let (w, h) = (levels[0].0, levels[0].1);
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("rig_texture"),
                    size: wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
                    mip_level_count: levels.len() as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                for (i, &(lw, lh, stride, px)) in levels.iter().enumerate() {
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: i as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                        u32_bytes(px),
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride as u32 * 4), rows_per_image: Some(lh as u32) },
                        wgpu::Extent3d { width: lw as u32, height: lh as u32, depth_or_array_layers: 1 },
                    );
                }
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let page_texture = device.create_texture_with_data(
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some("rig_bulk_page"),
                        size: wgpu::Extent3d { width: page.w as u32, height: page.h as u32, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba16Float,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    u16_bytes(page.texels.as_flattened()),
                );
                let page_view = page_texture.create_view(&Default::default());
                bulk_groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("rig_shape_group"),
                    layout: shape_tex_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&page_view) },
                    ],
                }));
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("rig_texture_group"),
                    layout: tex_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                    ],
                })
            })
            .collect();

        (textures, bulk_groups)
    }

    /// 静态的贴图坐标、顶点的中面深度与索引，各网格接在一起；顶点与索引缓冲在这里建好
    fn static_buffers(device: &Arc<wgpu::Device>, rig: &Rig, baked: &Bulk) -> (wgpu::Buffer, wgpu::Buffer, wgpu::Buffer, wgpu::Buffer, Vec<Range>) {
        // 静态的贴图坐标与索引：所有网格接在一起，索引直接写成全局的顶点序号（不靠 base_vertex，GLES 3.0 也能画）
        let mut uvs = Vec::new();
        let mut lifts: Vec<f32> = Vec::new();
        let mut indices = Vec::new();
        let mut ranges = Vec::with_capacity(rig.drawables.len());
        let mut first_vertex = 0u32;
        for (i, d) in rig.drawables.iter().enumerate() {
            let n = d.points;
            uvs.extend((0..n * 2).map(|k| d.uvs.get(k).copied().unwrap_or(0.0)));
            let l = baked.lifts.get(i).map(Vec::as_slice).unwrap_or(&[]);
            lifts.extend((0..n).map(|k| l.get(k).copied().unwrap_or(0.0)));
            let first_index = indices.len() as u32;
            for t in d.indices.as_chunks::<3>().0 {
                if t.iter().all(|&k| usize::from(k) < n) {
                    indices.extend(t.iter().map(|&k| first_vertex + u32::from(k)));
                }
            }
            ranges.push(Range { first_index, index_count: indices.len() as u32 - first_index });
            first_vertex += n as u32;
        }
        let total = first_vertex as u64;
        let positions = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rig_positions"),
            size: (total * 8).max(8),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if uvs.is_empty() {
            uvs.extend([0.0, 0.0]);
            lifts.push(0.0);
        }
        if indices.is_empty() {
            indices.extend([0, 0, 0]);
        }
        let uvs = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rig_uvs"),
            contents: f32_bytes(&uvs),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let lifts = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rig_lifts"),
            contents: f32_bytes(&lifts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rig_indices"),
            contents: u32_bytes(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        (positions, uvs, lifts, indices, ranges)
    }

    /// 每帧用的统一变量、遮罩与网格的绑定缓冲，管线布局与各种管线（形体的管线也在这里建）
    fn draw_resources(device: &Arc<wgpu::Device>, rig: &Rig, tex_layout: &wgpu::BindGroupLayout, shape_tex_layout: &wgpu::BindGroupLayout) -> DrawRes {
        let mask_set_count = rig.mask_sets.len().min(device.limits().max_texture_array_layers as usize * 4);
        let mask_of = rig.drawables.iter().map(|d| d.mask_set.filter(|&s| s < mask_set_count)).collect();
        // GL 后端按层数决定纹理的类型：只有一层的是 TEXTURE_2D，绑不到着色器里的 texture_2d_array 上，
        // 读出来全是 0，带遮罩的网格整个不见了（一个遮罩组也没有的除外，着色器不会去取）。所以 GL 上至少两层
        let min_mask_layers = if device.adapter_info().backend == wgpu::Backend::Gl { 2 } else { 1 };

        let uniform_entry = |binding: u32, visibility: wgpu::ShaderStages, dynamic: bool, size: u64| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: dynamic,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rig_view_layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false, 32)],
        });
        let draw_size = size_of::<DrawUniform>() as u64;
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rig_draw_layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::FRAGMENT, true, draw_size)],
        });
        let mask_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rig_mask_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let view_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rig_view"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rig_view_group"),
            layout: &view_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: view_buf.as_entire_binding() }],
        });
        let draw_stride = draw_size.next_multiple_of(u64::from(device.limits().min_uniform_buffer_offset_alignment));
        // 每帧最多画全部网格一遍，外加每个遮罩组的遮罩网格各一遍
        let draw_cap = (rig.drawables.len() + rig.mask_sets[..mask_set_count].iter().map(Vec::len).sum::<usize>()).max(1) as u64;
        let draw_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rig_draws"),
            size: draw_stride * draw_cap,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rig_draw_group"),
            layout: &draw_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &draw_buf, offset: 0, size: wgpu::BufferSize::new(draw_size) }),
            }],
        });

        let draw_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rig_draw_pipeline_layout"),
            bind_group_layouts: &[Some(&view_layout), Some(tex_layout), Some(&draw_layout), Some(&mask_layout)],
            immediate_size: 0,
        });
        let mask_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rig_mask_pipeline_layout"),
            bind_group_layouts: &[Some(&view_layout), Some(tex_layout), Some(&draw_layout)],
            immediate_size: 0,
        });
        let shape_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rig_shape_pipeline_layout"),
            bind_group_layouts: &[Some(&view_layout), Some(shape_tex_layout), Some(&draw_layout), Some(&mask_layout)],
            immediate_size: 0,
        });
        let pipes = Hot::new(device, || pipes(device, rig, mask_set_count, &draw_pipe_layout, &mask_pipe_layout, &shape_pipe_layout));

        DrawRes { mask_set_count, mask_of, min_mask_layers, mask_layout, view_buf, view_group, draw_buf, draw_group, draw_stride, draw_cap, draw_pipe_layout, mask_pipe_layout, shape_pipe_layout, pipes }
    }

    fn mask_layers(&self) -> u32 {
        (self.mask_set_count.div_ceil(4) as u32).max(self.min_mask_layers)
    }

    /// slot 的离屏纹理，至少 w×h：不够大就按 64 的倍数放大重建（人物滑动、缩放时尺寸逐帧在变，不必每帧重建）
    fn ensure_target(&mut self, slot: usize, w: u32, h: u32) {
        if self.targets.len() <= slot {
            self.targets.resize_with(slot + 1, || None);
        }
        let fits = self.targets[slot].as_ref().is_some_and(|t| t.color.width() >= w && t.color.height() >= h);
        if !fits {
            let limit = self.device.limits().max_texture_dimension_2d;
            let (old_w, old_h) = self.targets[slot].as_ref().map_or((0, 0), |t| (t.color.width(), t.color.height()));
            let size = wgpu::Extent3d {
                width: w.max(old_w).next_multiple_of(64).min(limit),
                height: h.max(old_h).next_multiple_of(64).min(limit),
                depth_or_array_layers: 1,
            };
            let color = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rig_target"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                // COPY_SRC：测试里读回来与 CPU 画法对照
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let layers = self.mask_layers();
            // 没有遮罩的模型只是为了绑定组占个位：着色器不会去取它，不必和画面一样大
            let mask_size = if self.mask_set_count == 0 { wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: layers } } else { wgpu::Extent3d { depth_or_array_layers: layers, ..size } };
            let masks = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rig_masks"),
                size: mask_size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let layer_views = (0..layers)
                .map(|l| {
                    masks.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_array_layer: l,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();
            let array = masks.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
            let mask_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rig_mask_group"),
                layout: &self.mask_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&array) }],
            });
            let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
            self.targets[slot] = Some(Target { color, color_view, shape: None, material: None, layer_views, mask_group });
        }
    }

    /// 数据按命令的顺序传进缓冲（暂存缓冲再拷贝）：queue.write_buffer 统统排在这次提交的最前面，
    /// 同一帧里画两次（舞台与设置里的缩略图）的话，前一次的命令会用上后一次的顶点与取景，舞台上的人物跟着跳。
    /// 这一帧的几份数据（长度都是 4 的倍数，满足拷贝的对齐）共用一个暂存缓冲，每帧只建一个
    fn upload(&self, encoder: &mut wgpu::CommandEncoder, parts: &[(&wgpu::Buffer, &[u8])]) {
        let mut contents = Vec::with_capacity(parts.iter().map(|(_, bytes)| bytes.len()).sum());
        for (_, bytes) in parts {
            contents.extend_from_slice(bytes);
        }
        let staging = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("rig_upload"), contents: &contents, usage: wgpu::BufferUsages::COPY_SRC });
        let mut at = 0u64;
        for (dst, bytes) in parts.iter().filter(|(_, bytes)| !bytes.is_empty()) {
            encoder.copy_buffer_to_buffer(&staging, at, dst, 0, bytes.len() as u64);
            at += bytes.len() as u64;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render(&mut self, encoder: &mut wgpu::CommandEncoder, model: &Model, slot: usize, frame: &GpuFrame, w: u32, h: u32, frame_box: [f32; 4], lit: Lit) -> Option<Rendered> {
        // 取景：与 CPU 画法同一个变换（lib.rs 的 framing），再换到裁剪空间
        let v = crate::framing_in(model, frame_box);
        let (fw, fh) = (w as f32, h as f32);
        // 形体最厚处的半厚（像素）：人物高度的 CAP 倍
        let cap = bulk::CAP * (model.bounds[3] - model.bounds[1]).max(1.0) * v.scale;
        let view = [2.0 * v.scale / fw, -2.0 * v.scale / fh, 2.0 * v.dx / fw - 1.0, 1.0 - 2.0 * v.dy / fh, cap, v.scale, SHAPE_DOWN as f32, 0.0];

        // 每次绘制一份 uniform：先是用到的遮罩组里的遮罩网格，再是这一帧的网格
        let mut uniforms: Vec<u8> = Vec::with_capacity(self.draw_cap as usize * self.draw_stride as usize);
        let mut push = |u: DrawUniform| -> u32 {
            let at = uniforms.len();
            uniforms.extend_from_slice(bytes_of(&u));
            uniforms.resize(at + self.draw_stride as usize, 0);
            at as u32
        };
        let channel = |set: usize| {
            let mut c = [0.0; 4];
            c[set % 4] = 1.0;
            c
        };
        let mask_sets = &model.rig.mask_sets[..self.mask_set_count];
        let mut used = vec![false; mask_sets.len()];
        for &(i, _, _) in &frame.draws {
            if let Some(s) = self.mask_of[i as usize] {
                used[s] = true;
            }
        }
        // (层, 网格, uniform 偏移)
        let mut mask_draws: Vec<(u32, usize, u32)> = Vec::new();
        for (s, set) in mask_sets.iter().enumerate().filter(|(s, _)| used[*s]) {
            for &m in set.iter().filter(|&&m| frame.visible.get(m).copied().unwrap_or(false)) {
                if model.rig.drawables[m].texture < self.textures.len() {
                    let off = push(DrawUniform::new(channel(s), 1.0, -1, false, &crate::rig::NO_COLOR, [0.0; 4]));
                    mask_draws.push(((s / 4) as u32, m, off));
                }
            }
        }
        let draws: Vec<(usize, u32)> = frame
            .draws
            .iter()
            .map(|&(i, opacity, color)| {
                let i = i as usize;
                let (mask_layer, ch) = match self.mask_of[i] {
                    Some(s) => ((s / 4) as i32, channel(s)),
                    None => (-1, [0.0; 4]),
                };
                (i, push(DrawUniform::new(ch, opacity, mask_layer, model.rig.drawables[i].inverted, &color, model.material(i))))
            })
            .collect();
        self.upload(encoder, &[(&self.view_buf, f32_bytes(&view)), (&self.positions, f32_bytes(&frame.verts)), (&self.draw_buf, &uniforms)]);

        self.ensure_target(slot, w, h);
        let shaped = lit != Lit::No && self.bulk.is_some();
        if shaped {
            let t = self.targets[slot].as_mut()?;
            if t.shape.is_none() {
                let size = wgpu::Extent3d { width: t.color.width() / SHAPE_DOWN, height: t.color.height() / SHAPE_DOWN, depth_or_array_layers: 1 };
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("rig_shape"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: SHAPE_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                t.shape = Some(texture.create_view(&Default::default()));
            }
            if t.material.is_none() {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("rig_material"),
                    size: t.color.size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: MATERIAL_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                t.material = Some(texture.create_view(&Default::default()));
            }
        }
        let st = &*self;
        let target = st.targets[slot].as_ref()?;
        // down：目标比画面每边小几倍（形体纹理，SHAPE_DOWN）。同一个取景，裁剪空间不变，只换视口
        let bind_common = |pass: &mut wgpu::RenderPass<'_>, down: u32| {
            pass.set_viewport(0.0, 0.0, fw / down as f32, fh / down as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, w.div_ceil(down), h.div_ceil(down));
            pass.set_bind_group(0, &st.view_group, &[]);
            pass.set_vertex_buffer(0, st.positions.slice(..));
            pass.set_vertex_buffer(1, st.uvs.slice(..));
            pass.set_vertex_buffer(2, st.lifts.slice(..));
            pass.set_index_buffer(st.indices.slice(..), wgpu::IndexFormat::Uint32);
        };
        // 相邻的网格大多用同一张贴图：bound 记着这一趟绑着哪张，不必每个网格绑一次
        let draw_mesh = |pass: &mut wgpu::RenderPass<'_>, bound: &mut Option<usize>, i: usize, off: u32| {
            let r = st.ranges[i];
            if r.index_count == 0 {
                return;
            }
            let texture = model.rig.drawables[i].texture;
            if *bound != Some(texture) {
                pass.set_bind_group(1, &st.textures[texture], &[]);
                *bound = Some(texture);
            }
            pass.set_bind_group(2, &st.draw_group, &[off]);
            pass.draw_indexed(r.first_index..r.first_index + r.index_count, 0, 0..1);
        };

        // 遮罩：用到的层每层一趟，各组画进自己的通道。遮罩网格都看不见的组也清一次（带遮罩的网格要取到 0）；
        // 这一帧没用到的层没有网格去取，不碰它：铺满整层的清除在手机的分块渲染器上并不便宜
        for (l, _) in used.chunks(4).enumerate().filter(|(_, sets)| sets.contains(&true)) {
            let l = l as u32;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rig_masks"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.layer_views[l as usize],
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            if mask_draws.iter().any(|d| d.0 == l) {
                bind_common(&mut pass, 1);
                let (mut culling, mut bound) = (None, None);
                for &(_, m, off) in mask_draws.iter().filter(|d| d.0 == l) {
                    let want = model.rig.drawables[m].culling;
                    if culling != Some(want) {
                        pass.set_pipeline(st.pipes.masks[usize::from(want)].as_ref()?);
                        culling = Some(want);
                    }
                    draw_mesh(&mut pass, &mut bound, m, off);
                }
            }
        }

        // 受光时材质图跟颜色同一遍画（fs_draw_lit 的第二个输出）
        let material = target.material.as_ref().filter(|_| shaped);
        let attach = |view| Some(wgpu::RenderPassColorAttachment { view, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store }, depth_slice: None });
        let attachments = [attach(&target.color_view), material.and_then(attach)];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rig_model"),
            color_attachments: &attachments[..if material.is_some() { 2 } else { 1 }],
            ..Default::default()
        });
        bind_common(&mut pass, 1);
        pass.set_bind_group(3, &target.mask_group, &[]);
        let pipes = if material.is_some() { &st.pipes.lit_draws } else { &st.pipes.draws };
        let (mut current, mut bound) = (None, None);
        for &(i, off) in &draws {
            let d = &model.rig.drawables[i];
            let pipe = draw_pipe(d.blend, d.culling);
            if current != Some(pipe) {
                pass.set_pipeline(pipes[pipe].as_ref()?);
                current = Some(pipe);
            }
            draw_mesh(&mut pass, &mut bound, i, off);
        }
        drop(pass);
        let shape = match (shaped && lit == Lit::Shape, &target.shape, &st.bulk) {
            (false, shape, _) => shape.as_ref().filter(|_| shaped).cloned(),
            (true, Some(shape), Some(bulk)) => {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rig_shape"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: shape,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                        depth_slice: None,
                    })],
                    ..Default::default()
                });
                bind_common(&mut pass, SHAPE_DOWN);
                pass.set_bind_group(3, &target.mask_group, &[]);
                let (mut culling, mut bound) = (None, None);
                for &(i, off) in &draws {
                    let d = &model.rig.drawables[i];
                    let r = st.ranges[i];
                    if d.blend != Blend::Normal || r.index_count == 0 || bulk.decal.get(i).copied().unwrap_or(false) {
                        continue;
                    }
                    if culling != Some(d.culling) {
                        pass.set_pipeline(st.pipes.shapes[usize::from(d.culling)].as_ref()?);
                        culling = Some(d.culling);
                    }
                    if bound != Some(d.texture) {
                        pass.set_bind_group(1, &bulk.groups[d.texture], &[]);
                        bound = Some(d.texture);
                    }
                    pass.set_bind_group(2, &st.draw_group, &[off]);
                    pass.draw_indexed(r.first_index..r.first_index + r.index_count, 0, 0..1);
                }
                Some(shape.clone())
            }
            _ => None,
        };
        let material = material.cloned();
        let eyes = if material.is_some() { eyes_in(model, frame, &v, [target.color.width() as f32, target.color.height() as f32]) } else { Vec::new() };
        Some(Rendered { device: st.device.clone(), view: target.color_view.clone(), uv_max: [fw / target.color.width() as f32, fh / target.color.height() as f32], size: [w, h], shape, material, eyes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pupils_merge_into_eyes() {
        // 右眼的虹膜、瞳孔（在虹膜里）、左眼的虹膜，一个不到两像素的碎片，再加四只小的（多出来的不要）
        let boxes = vec![[10.0, 10.0, 30.0, 40.0], [15.0, 20.0, 25.0, 30.0], [60.0, 12.0, 78.0, 38.0], [90.0, 90.0, 91.0, 91.0], [0.0, 80.0, 4.0, 84.0], [10.0, 80.0, 14.0, 84.0], [20.0, 80.0, 24.0, 84.0], [30.0, 80.0, 34.0, 84.0]];
        let eyes = circles(boxes, [100.0, 200.0]);
        assert_eq!(eyes.len(), MAX_EYES);
        assert_eq!(eyes[0], [0.2, 0.125, 0.1, 0.075]);
        assert_eq!(eyes[1], [0.69, 0.125, 0.09, 0.065]);
        // 链着叠的（a 叠 b、b 叠 c，a 不叠 c）并成一只
        let chain = circles(vec![[0.0, 0.0, 10.0, 10.0], [20.0, 0.0, 30.0, 10.0], [8.0, 0.0, 22.0, 10.0]], [100.0, 100.0]);
        assert_eq!(chain, vec![[0.15, 0.05, 0.15, 0.05]]);
    }
}
