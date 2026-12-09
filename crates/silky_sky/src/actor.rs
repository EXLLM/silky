//! 人物受光（着色器见 actor.wgsl、actor_shape.wgsl）。一个人物一份 [`ActorLight`]：它的形体（从轮廓充气出来的高度场）、
//! 沿光线在形体里走出来的自阴影和透光，以及把它贴进窗口的绑定。来源是一张预乘 alpha 的纹理，立绘、Live2D 的离屏画面都行。
//!
//! 2D Rig 不用解方程：每个网格的形体在模型载入时烘焙好，画的时候按同一个形变一起画出来（silky_rig 的 bulk.rs），
//! 这里只缩到形体图的格上（[`ActorLight::update_layered`]）。
//!
//! 立绘的形体图按 R32Float 解泊松方程（多重网格 V 循环，见 actor_shape.wgsl）：半精度在最细一层只剩零点几的分辨率，
//! 残差相减之后全是噪声。从上一次的解接着算：Live2D 每帧只挪一点，一轮就够；尺寸变了则从 0 开始多算几轮

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use silky_shader::{wgsl, Joined, Wgsl};

use crate::lamp::Lamp;
use crate::sky::{Sky, HDR, MASK};

static SHAPE_SHADER: Wgsl = wgsl!("src/shaders/actor_shape.wgsl");
/// 形体图的长边上限（格）。法线、自阴影都在这张图上算；Live2D 每帧都要重做
const SHAPE_MAX: f32 = 256.0;
/// 形体图比显示框小多少倍
const SHAPE_DIV: f32 = 4.0;
/// 最粗一层每边最多几格（actor_shape.wgsl 的 COARSE）：在一个片元里直接解
const COARSE: u32 = 4;
/// 首次从 0 开始求解，多迭代几轮使带阻尼的粗层修正收敛到足够准确的形体
const COLD_CYCLES: u32 = 10;
/// 一个人物一帧最多贴几次：帘幕的几片各贴一次
const MAX_SLICES: u64 = 4;
/// 光照状态往前走一步（fs_state）用的参数单独放在最后这一格：帘幕的两片落定之后显示框一样，同一帧里同一格要贴两次，
/// 第二次写进去的“这一步走多少”是 0。缓冲区的写入在提交时才落到显卡上、先于这一帧的所有命令，fs_state 读到的就是 0，
/// 测光、曝光永远停在上一次跳变（换场景时测光差了四档以上）那一刻：从黄昏换到雨里人物白得发亮，换进林子里一团黑
const STATE_SLOT: u64 = MAX_SLICES;
/// 解方程用的格式
const FIELD: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// 人物受光的样子：着色器的 look、material、extra.xy、scene（见 actor.wgsl 的 Actor）
#[derive(Clone, Copy)]
pub(crate) struct Look {
    /// 曝光（再乘的倍数）、天光有多开阔、四周的环境当面光源的比例、表面粗糙度、阳光透过薄处的倍数、光包裹的强度
    pub(crate) look: [f32; 6],
    /// 白平衡往照明的颜色适应多少
    pub(crate) adapt: f32,
    /// 反光板的光比、整体最暗与最亮几档、淋湿的程度（Preset::actor_scene）
    pub(crate) scene: [f32; 4],
    /// 光的颜色的饱和度
    pub(crate) saturation: f32,
}

/// 光照状态（actor.wgsl 的 fs_state）往新值平滑的时间常数（真实秒）：曝光像相机的自动曝光那样一秒上下跟上；
/// 光盘被人物挡住多少快一些（发梢扫过太阳时眩光是渐变的，不是一开一关）
const STATE_TAU: f32 = 1.0;
const SUN_OPEN_TAU: f32 = 0.25;

/// 一次贴图的矩形与样子
#[derive(Clone, Copy, Debug)]
pub struct ActorPaint {
    /// 目标矩形（窗口的设备像素）
    pub rect: [f32; 4],
    /// 来源纹理里用到的部分：左上 u、v，右下 u、v
    pub uv: [f32; 4],
    pub viewport: [f32; 2],
    pub opacity: f32,
    /// 焦点之外的人物变暗，1 为原样
    pub shade: f32,
    /// 受光程度（0 原样，1 全按天空的光）
    pub strength: f32,
    /// 阴影的浓度：明暗比按它取幂，1 为物理的
    pub shadow: f32,
    /// 原画上画好的明暗保留几成（0 全按去光的反照率受光，1 按原画受光）；没有去光的来源时不起作用
    pub keep: f32,
    /// 每只眼的圆（来源纹理的归一化坐标：中心 u、v，半径 u、v；半径为 0 的不算）：材质图上光滑的、落在圆里的是角膜，
    /// 按球面反光（silky_rig 的 Rendered::eyes，用 [`eyes`] 换成这个样子）
    pub eyes: [[f32; 4]; EYES],
    /// 眼睛里真实的反光（角膜、眼白映出的天和太阳）有几成，0 关掉
    pub eye_shine: f32,
}

/// 最多几只眼（与 actor.wgsl 的 Actor::eyes、silky_rig 的 MAX_EYES 一样）
pub const EYES: usize = 4;

/// 一串眼睛的圆换成 [`ActorPaint::eyes`]：多的不要，不够的空着
pub fn eyes(list: &[[f32; 4]]) -> [[f32; 4]; EYES] {
    let mut out = [[0.0; 4]; EYES];
    for (o, e) in out.iter_mut().zip(list) {
        *o = *e;
    }
    out
}

/// 与 actor.wgsl 的 Actor 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    rect: [f32; 4],
    uv: [f32; 4],
    viewport: [f32; 2],
    opacity: f32,
    shade: f32,
    look: [f32; 4],
    material: [f32; 4],
    /// x 白平衡往照明的颜色适应多少，y 反光板补光：正对太阳的面与正对相机的面受光之比最多这么大（0 不补），zw 光照状态这一步走多少
    extra: [f32; 4],
    /// 整体最暗、最亮几档，光的颜色的饱和度，淋湿的程度
    scene: [f32; 4],
    /// x 原画的明暗保留几成，y 有没有去光的来源（1 有），z 有没有材质图，w 眼睛里真实的反光有几成
    art: [f32; 4],
    eyes: [[f32; 4]; EYES],
}

/// 人物受的光从哪来：天空的一幕，或背景图的那盏灯（lamp.rs）。两边给的东西一样：同一布局的绑定、同一份着色器、人物的覆盖图
#[derive(Clone, Copy)]
pub enum Lighting<'a> {
    Sky(&'a Sky),
    Lamp(&'a Lamp),
}

impl<'a> Lighting<'a> {
    fn pipelines(self, format: wgpu::TextureFormat) -> Arc<ActorPipelines> {
        match self {
            Self::Sky(s) => s.actor_pipelines(format),
            Self::Lamp(l) => l.actor_pipelines(format),
        }
    }

    fn group(self) -> Option<&'a wgpu::BindGroup> {
        match self {
            Self::Sky(s) => s.actor_group(),
            Self::Lamp(l) => Some(l.actor_group()),
        }
    }

    /// 方向沿用原有量化，半影取着色器实际使用的光盘角半径。
    fn relief_key(self) -> [u32; 4] {
        let (direction, radius) = match self {
            Self::Sky(s) => (s.light().camera, s.light_radius),
            Self::Lamp(l) => (l.light(), crate::lamp::ANGULAR_RADIUS),
        };
        let [x, y, z] = direction.map(|v| (v * 2048.0).round().to_bits());
        [x, y, z, radius.to_bits()]
    }

    /// 人物的样子（见 Preset::actor、Preset::actor_scene）：天空底下与背景同一台相机，只往照明的颜色适应一点（夕阳下是暖的），
    /// 逆光时按场景的光比拿反光板把太阳反一点到脸上（见 actor.wgsl 的 light_state）；
    /// 灯底下一点不适应、也不补光，背景图是按灯的颜色、灯的方向照的，人物得跟它一样冷暖、一样明暗
    fn look(self) -> Look {
        match self {
            Self::Sky(s) => s.actor_look(),
            Self::Lamp(l) => Look { look: l.actor_look(), adapt: 0.0, scene: [0.0, -2.5, 0.0, 0.0], saturation: 1.0 },
        }
    }

    /// 天空第几次更新、离上一次的真实秒数（None 为不平滑）、换过几次场景；灯底下没有时钟，每次都直接取新值
    fn clock(self) -> Option<(u64, Option<f32>, u64)> {
        match self {
            Self::Sky(s) => Some(s.clock()),
            Self::Lamp(_) => None,
        }
    }

    fn mark(self, encoder: &mut wgpu::CommandEncoder, frame: u64, viewport: [u32; 2], clip: Option<[u32; 4]>, draw: impl FnOnce(&mut wgpu::RenderPass<'_>)) {
        match self {
            Self::Sky(s) => s.mark_actor(encoder, frame, viewport, draw),
            Self::Lamp(l) => l.mark_actor(encoder, frame, viewport, clip, draw),
        }
    }
}

/// 与 actor_shape.wgsl 的 Step 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Step {
    h: f32,
    cell_in_actor_heights: f32,
    dir: [f32; 2],
    uv_max: [f32; 2],
    pad: [f32; 2],
}

/// 各个人物共用的管线，建一次
pub(crate) struct ActorPipelines {
    actor_layout: wgpu::BindGroupLayout,
    lit: wgpu::RenderPipeline,
    /// 光照状态往前平滑一步（actor.wgsl 的 fs_state）
    state: wgpu::RenderPipeline,
    /// 往覆盖图里画（见 Sky::mark_actor）
    mask: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    relief_layout: wgpu::BindGroupLayout,
    relief: wgpu::RenderPipeline,
    direct: wgpu::RenderPipeline,
    /// 挡光用的体积与它的各级（actor_shape.wgsl 的 fs_slab、fs_slab_down）
    slab: wgpu::RenderPipeline,
    slab_down: wgpu::RenderPipeline,
    step_layout: wgpu::BindGroupLayout,
    source_layout: wgpu::BindGroupLayout,
    down: wgpu::RenderPipeline,
    /// 2D Rig 按网格画好的形体缩到形体图上（actor_shape.wgsl 的 fs_layered）
    layered_layout: wgpu::BindGroupLayout,
    layered: wgpu::RenderPipeline,
    grow: wgpu::RenderPipeline,
    erode: wgpu::RenderPipeline,
    cover: wgpu::RenderPipeline,
    smooth: wgpu::RenderPipeline,
    residual: wgpu::RenderPipeline,
    coarse: wgpu::RenderPipeline,
    correct: wgpu::RenderPipeline,
    finish: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// 没用到的纹理位
    dummy: wgpu::TextureView,
    align: u64,
    step_align: u64,
}

fn texture_entry(binding: u32, visibility: wgpu::ShaderStages, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    }
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages, size: usize) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(size as u64) },
        count: None,
    }
}

fn field_texture(device: &wgpu::Device, label: &str, size: [u32; 2], format: wgpu::TextureFormat) -> wgpu::TextureView {
    let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    if cfg!(test) {
        usage |= wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
    }
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl ActorPipelines {
    pub(crate) fn new(device: &wgpu::Device, source: &Joined, format: wgpu::TextureFormat, sky_layout: wgpu::BindGroupLayout) -> Self {
        let frag = wgpu::ShaderStages::FRAGMENT;
        let actor_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("actor_layout"),
            // 来源纹理顶点着色器也读：太阳被这个人物挡住多少（actor.wgsl 的 sun_covered）
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, size_of::<Uniform>()),
                texture_entry(1, wgpu::ShaderStages::VERTEX_FRAGMENT, true),
                texture_entry(2, frag, true),
                texture_entry(3, frag, true),
                texture_entry(4, wgpu::ShaderStages::VERTEX_FRAGMENT, true),
                texture_entry(5, frag, true),
                texture_entry(6, frag, true),
                texture_entry(8, frag, true),
                texture_entry(9, frag, true),
            ],
        });
        let relief_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("actor_relief_layout"),
            entries: &[
                texture_entry(2, frag, true), texture_entry(5, frag, true), texture_entry(7, frag, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 10, visibility: frag, ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(8),
                    }, count: None,
                },
            ],
        });
        let module = source.module(device, "actor");
        let multi = |label: &str, layouts: &[Option<&wgpu::BindGroupLayout>], module: &wgpu::ShaderModule, entry: (&str, &str), targets: &[Option<wgpu::ColorTargetState>], strip: bool| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: layouts, immediate_size: 0 });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module, entry_point: Some(entry.0), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState { module, entry_point: Some(entry.1), targets, compilation_options: Default::default() }),
                primitive: wgpu::PrimitiveState { topology: if strip { wgpu::PrimitiveTopology::TriangleStrip } else { wgpu::PrimitiveTopology::TriangleList }, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let plain = |label: &str, layouts: &[Option<&wgpu::BindGroupLayout>], module: &wgpu::ShaderModule, entry: (&str, &str), target: wgpu::TextureFormat, blend: Option<wgpu::BlendState>, strip: bool| {
            multi(label, layouts, module, entry, &[Some(wgpu::ColorTargetState { format: target, blend, write_mask: wgpu::ColorWrites::ALL })], strip)
        };
        let lit = plain("actor", &[Some(&sky_layout), Some(&actor_layout)], &module, ("vs_actor", "fs_actor"), format, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), true);
        let max = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Max };
        let mask = plain("actor_mask", &[Some(&sky_layout), Some(&actor_layout)], &module, ("vs_actor", "fs_mask"), MASK, Some(wgpu::BlendState { color: max, alpha: max }), true);
        let hdr = || Some(wgpu::ColorTargetState { format: HDR, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let relief = multi("actor_relief", &[Some(&sky_layout), Some(&relief_layout)], &module, ("vs_relief", "fs_relief"), &[hdr(), hdr()], false);
        let rg = Some(wgpu::ColorTargetState { format: HDR, blend: None, write_mask: wgpu::ColorWrites::RED | wgpu::ColorWrites::GREEN });
        let direct = multi("actor_direct", &[Some(&sky_layout), Some(&relief_layout)], &module, ("vs_relief", "fs_direct"), &[rg], false);
        let state = plain("actor_state", &[Some(&sky_layout), Some(&actor_layout)], &module, ("vs_state", "fs_state"), HDR, None, false);

        let step_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("actor_step_layout"),
            entries: &[uniform_entry(0, frag, size_of::<Step>()), texture_entry(1, frag, false), texture_entry(2, frag, false), texture_entry(3, frag, false), texture_entry(4, frag, false)],
        });
        let source_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("actor_source_layout"),
            entries: &[
                texture_entry(0, frag, true),
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: frag, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let shape_module = SHAPE_SHADER.module(device, "actor_shape");
        let field = |entry: &str| plain("actor_shape", &[Some(&step_layout)], &shape_module, ("vs", entry), FIELD, None, false);
        let residual = {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("actor_residual"), bind_group_layouts: &[Some(&step_layout)], immediate_size: 0 });
            let target = Some(wgpu::ColorTargetState { format: FIELD, blend: None, write_mask: wgpu::ColorWrites::ALL });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("actor_residual"),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &shape_module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState { module: &shape_module, entry_point: Some("fs_residual"), targets: &[target.clone(), target], compilation_options: Default::default() }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let down = plain("actor_shape", &[Some(&step_layout), Some(&source_layout)], &shape_module, ("vs", "fs_down"), FIELD, None, false);
        let (cover, smooth, coarse, correct) = (field("fs_cover"), field("fs_smooth"), field("fs_coarse"), field("fs_correct"));
        let (grow, erode) = (field("fs_dilate"), field("fs_erode"));
        let slab = plain("actor_slab", &[Some(&step_layout)], &shape_module, ("vs", "fs_slab"), HDR, None, false);
        let slab_down = plain("actor_slab", &[Some(&step_layout)], &shape_module, ("vs", "fs_slab_down"), HDR, None, false);
        let shape_targets = [Some(wgpu::ColorTargetState { format: HDR, blend: None, write_mask: wgpu::ColorWrites::ALL }), Some(wgpu::ColorTargetState { format: HDR, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let finish = multi("actor_shape", &[Some(&step_layout)], &shape_module, ("vs", "fs_finish"), &shape_targets, false);
        let layered_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("actor_layered_layout"),
            entries: &[
                texture_entry(0, frag, true),
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: frag, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                texture_entry(2, frag, true),
            ],
        });
        let layered = multi("actor_layered", &[Some(&step_layout), Some(&layered_layout)], &shape_module, ("vs", "fs_layered"), &shape_targets, false);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("actor_shape"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let dummy = field_texture(device, "actor_dummy", [1, 1], FIELD);
        let limit = u64::from(device.limits().min_uniform_buffer_offset_alignment);
        let align = (size_of::<Uniform>() as u64).next_multiple_of(limit);
        let step_align = (size_of::<Step>() as u64).next_multiple_of(limit);
        Self { actor_layout, lit, state, mask, format, relief_layout, relief, direct, slab, slab_down, step_layout, source_layout, down, layered_layout, layered, grow, erode, cover, smooth, residual, coarse, correct, finish, sampler, dummy, align, step_align }
    }

    pub(crate) fn format(&self) -> wgpu::TextureFormat {
        self.format
    }
}

/// 多重网格的一层
struct Level {
    /// 覆盖度
    c: wgpu::TextureView,
    /// 右边（最细一层就是覆盖度本身，不另建）
    b: Option<wgpu::TextureView>,
    /// 解：两份轮流写。一轮 V 循环之后最细一层的结果在第 0 份（下一次从它接着算），粗的几层的在第 1 份
    f: [wgpu::TextureView; 2],
}

/// 一种尺寸的形体图：多重网格各层、最终的形体图、自阴影，以及各遍的绑定
struct Shape {
    size: [u32; 2],
    levels: Vec<Level>,
    /// r 高度、gb 梯度、a 覆盖度（actor_shape.wgsl 的 fs_finish / fs_layered）
    shape: wgpu::TextureView,
    /// 每格那一层的厚度（格）
    thick: wgpu::TextureView,
    /// 自阴影、透光、遮蔽、厚度（actor.wgsl 的 fs_relief）
    relief: wgpu::TextureView,
    /// 弯曲法线（同一遍写）
    bent: wgpu::TextureView,
    /// 挡光用的体积（fs_relief 读，全部各级在 relief_group 里）：每一级单独的视图，写第 i 级的绑定（第 0 级读形体图和厚度，之后读上一级）
    slab_levels: Vec<wgpu::TextureView>,
    slab_groups: Vec<wgpu::BindGroup>,
    steps: wgpu::Buffer,
    /// 缩小那一遍读来源：来源变了才重建
    source_group: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    /// 2D Rig 的那一遍读画面和形体：变了才重建
    layered_group: Option<(wgpu::TextureView, wgpu::TextureView, wgpu::BindGroup)>,
    /// 不读纹理的那几遍（缩小）
    bare: wgpu::BindGroup,
    /// 闭运算：膨胀读覆盖度、写第 0 层的第 1 份解（这时还空着）；腐蚀读它、写回覆盖度
    close: [wgpu::BindGroup; 2],
    /// 第 l 层的覆盖度从第 l − 1 层缩小（下标 l − 1）
    cover: Vec<wgpu::BindGroup>,
    /// 最细一层先做一次 Jacobi
    smooth: wgpu::BindGroup,
    /// 第 l 层：限制残差（顺带粗一层的覆盖度）、插值修正（顺带粗一层的误差）
    restrict: Vec<wgpu::BindGroup>,
    correct: Vec<wgpu::BindGroup>,
    coarse: wgpu::BindGroup,
    finish: wgpu::BindGroup,
    relief_group: wgpu::BindGroup,
    /// 下次更新要算几轮 V 循环（刚建好时从 0 开始，多算几轮）
    cycles: u32,
}

#[derive(Clone)]
struct ShapeArgs {
    uv_max: [f32; 2],
    display: [f32; 2],
    actor_height: f32,
    layered: Option<wgpu::TextureView>,
}

/// 一个人物
pub struct ActorLight {
    pipelines: Arc<ActorPipelines>,
    uniform: wgpu::Buffer,
    shape: Option<Shape>,
    /// 贴图的绑定：来源、去光的来源、材质图变了才重建
    group: Option<(wgpu::TextureView, Option<wgpu::TextureView>, Option<wgpu::TextureView>, wgpu::BindGroup)>,
    /// 自阴影是按哪个光、哪一版形体算的；None 要重算
    relief_key: Option<[u32; 4]>,
    /// 上次重做形体时的 uv_max、显示框与 2D Rig 的形体：着色器改了（热重载）换管线时照它重做
    shape_args: Option<ShapeArgs>,
    /// 光照状态（4×1）：贴图读第 0 张；fs_state 读它、写第 1 张，再拷回第 0 张
    state: [wgpu::Texture; 2],
    state_view: wgpu::TextureView,
    /// 光照状态最近一次是按天空的第几次更新、第几幕走的；None 为还没算过（下次直接取新值）
    state_at: Option<(u64, u64)>,
}

/// 形体图多大（格）：显示框的 1/SHAPE_DIV，长边不超过 SHAPE_MAX。一格跟着显示尺寸变、总是四个显示像素上下，
/// 着色器里的物理长度按人物身高换算（actor.wgsl 的 REF_CELLS 一段说了为什么不固定格数）
fn shape_size(display: [f32; 2]) -> [u32; 2] {
    let k = (1.0 / SHAPE_DIV).min(SHAPE_MAX / display[0].max(display[1]).max(1.0));
    [((display[0] * k) as u32).max(8), ((display[1] * k) as u32).max(8)]
}

/// 显示框为 display（设备像素）时形体图的一格有几个设备像素
pub fn shape_cell(display: [f32; 2]) -> f32 {
    let [w, _] = shape_size(display);
    display[0] / w as f32
}

fn pass(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, pipeline: &wgpu::RenderPipeline, groups: &[(&wgpu::BindGroup, &[u32])]) {
    pass_to(encoder, &[view], pipeline, groups);
}

/// 同 pass，写几个目标
fn pass_to(encoder: &mut wgpu::CommandEncoder, views: &[&wgpu::TextureView], pipeline: &wgpu::RenderPipeline, groups: &[(&wgpu::BindGroup, &[u32])]) {
    render_fields(encoder, views, pipeline, groups, wgpu::LoadOp::Clear(wgpu::Color::BLACK));
}

fn render_fields(encoder: &mut wgpu::CommandEncoder, views: &[&wgpu::TextureView], pipeline: &wgpu::RenderPipeline, groups: &[(&wgpu::BindGroup, &[u32])], load: wgpu::LoadOp<wgpu::Color>) {
    let attachments: Vec<_> = views
        .iter()
        .map(|view| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } }))
        .collect();
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("actor_shape"),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    for (i, (group, offsets)) in groups.iter().enumerate() {
        pass.set_bind_group(i as u32, *group, offsets);
    }
    pass.draw(0..3, 0..1);
}

/// 限制残差那一遍：写粗一层的右边和从 0 开始的第一次 Jacobi
fn restrict(encoder: &mut wgpu::CommandEncoder, targets: [&wgpu::TextureView; 2], pipeline: &wgpu::RenderPipeline, group: &wgpu::BindGroup, offset: u32) {
    let attachment = |view| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } });
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("actor_restrict"),
        color_attachments: &[attachment(targets[0]), attachment(targets[1])],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[offset]);
    pass.draw(0..3, 0..1);
}

impl Shape {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, p: &ActorPipelines, size: [u32; 2]) -> Self {
        let mut sizes = vec![size];
        while sizes.last().is_some_and(|s| s[0].max(s[1]) > COARSE) {
            let s = sizes[sizes.len() - 1];
            sizes.push([s[0].div_ceil(2), s[1].div_ceil(2)]);
        }
        let levels: Vec<Level> = sizes
            .iter()
            .enumerate()
            .map(|(i, &s)| Level {
                c: field_texture(device, "actor_cover", s, FIELD),
                b: (i > 0).then(|| field_texture(device, "actor_rhs", s, FIELD)),
                f: [field_texture(device, "actor_field_a", s, FIELD), field_texture(device, "actor_field_b", s, FIELD)],
            })
            .collect();
        // 每层一份，末尾的一份由缩小和透射共用。
        let count = levels.len() + 1;
        let steps = device.create_buffer(&wgpu::BufferDescriptor { label: Some("actor_steps"), size: p.step_align * count as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        for (i, _) in levels.iter().enumerate() {
            let step = Step { h: (1u32 << i) as f32, cell_in_actor_heights: 0.0, dir: [0.0; 2], uv_max: [1.0; 2], pad: [0.0; 2] };
            queue.write_buffer(&steps, i as u64 * p.step_align, bytemuck::bytes_of(&step));
        }
        let group = |t: [&wgpu::TextureView; 4]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("actor_step"),
                layout: &p.step_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &steps, offset: 0, size: wgpu::BufferSize::new(size_of::<Step>() as u64) }) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(t[0]) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(t[1]) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(t[2]) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(t[3]) },
                ],
            })
        };
        let d = &p.dummy;
        fn rhs(l: &Level) -> &wgpu::TextureView {
            l.b.as_ref().unwrap_or(&l.c)
        }
        let bare = group([d, d, d, d]);
        let close = [group([&levels[0].c, d, d, d]), group([&levels[0].f[1], d, d, d])];
        let cover = (1..levels.len()).map(|i| group([&levels[i - 1].c, d, d, d])).collect();
        let top = levels.len() - 1;
        // 最细一层：先 Jacobi 写第 1 份，限制、修正都读第 1 份，修正写回第 0 份；粗的几层：限制那一遍写第 0 份，修正读它写第 1 份
        let current = |i: usize| if i == 0 { &levels[0].f[1] } else { &levels[i].f[0] };
        let smooth = group([&levels[0].f[0], &levels[0].c, &levels[0].c, d]);
        let restrict = (0..top).map(|i| group([current(i), &levels[i].c, rhs(&levels[i]), &levels[i + 1].c])).collect();
        let correct = (0..top).map(|i| group([current(i), &levels[i].c, rhs(&levels[i]), &levels[i + 1].f[1]])).collect();
        let last = &levels[top];
        let coarse = group([d, &last.c, rhs(last), d]);
        let finish = group([&levels[0].f[0], &levels[0].c, d, d]);
        let shape = field_texture(device, "actor_shape", size, HDR);
        let thick = field_texture(device, "actor_thick", size, HDR);
        let relief = field_texture(device, "actor_relief", size, HDR);
        let bent = field_texture(device, "actor_bent", size, HDR);
        let slab_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("actor_slab"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: size[0].max(size[1]).ilog2() + 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let slab = slab_texture.create_view(&Default::default());
        let slab_levels: Vec<wgpu::TextureView> = (0..slab_texture.mip_level_count())
            .map(|l| slab_texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: l, mip_level_count: Some(1), ..Default::default() }))
            .collect();
        let slab_groups = (0..slab_levels.len()).map(|l| if l == 0 { group([&shape, &thick, d, d]) } else { group([&slab_levels[l - 1], d, d, d]) }).collect();
        let relief_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("actor_relief"),
            layout: &p.relief_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&shape) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&thick) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&slab) },
                wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &steps, offset: (count - 1) as u64 * p.step_align, size: wgpu::BufferSize::new(size_of::<Step>() as u64),
                }) },
            ],
        });
        Self { size, levels, shape, thick, relief, bent, slab_levels, slab_groups, steps, source_group: None, layered_group: None, bare, close, cover, smooth, restrict, correct, coarse, finish, relief_group, cycles: COLD_CYCLES }
    }

    fn step(&self, p: &ActorPipelines, level: usize) -> u32 {
        (level as u64 * p.step_align) as u32
    }

    /// 形体图做好之后：挡光用的体积和它的各级
    fn source_step(&self, queue: &wgpu::Queue, p: &ActorPipelines, uv_max: [f32; 2], display: [f32; 2], actor_height: f32) -> u32 {
        // fs_layered 的高度、厚度以横纵两个方向的平均格宽为单位。裁剪只改变可见范围。
        let cell = 0.5 * (display[0] / self.size[0] as f32 + display[1] / self.size[1] as f32);
        let step = Step {
            h: 1.0, cell_in_actor_heights: cell / actor_height.max(1.0),
            dir: [uv_max[0] / self.size[0] as f32, uv_max[1] / self.size[1] as f32], uv_max, pad: [0.0; 2],
        };
        let offset = self.step(p, self.levels.len());
        queue.write_buffer(&self.steps, u64::from(offset), bytemuck::bytes_of(&step));
        offset
    }

    fn build_slab(&self, encoder: &mut wgpu::CommandEncoder, p: &ActorPipelines) {
        let zero = self.step(p, 0);
        for (l, (view, group)) in self.slab_levels.iter().zip(&self.slab_groups).enumerate() {
            pass(encoder, view, if l == 0 { &p.slab } else { &p.slab_down }, &[(group, &[zero])]);
        }
    }

    /// 一轮 V(1,1) 循环（见 actor_shape.wgsl）。最细一层的结果在第 0 份
    fn cycle(&self, encoder: &mut wgpu::CommandEncoder, p: &ActorPipelines) {
        let top = self.levels.len() - 1;
        pass(encoder, &self.levels[0].f[1], &p.smooth, &[(&self.smooth, &[self.step(p, 0)])]);
        for l in 0..top {
            let next = &self.levels[l + 1];
            restrict(encoder, [next.b.as_ref().expect("粗的几层有右边"), &next.f[0]], &p.residual, &self.restrict[l], self.step(p, l));
        }
        pass(encoder, &self.levels[top].f[1], &p.coarse, &[(&self.coarse, &[self.step(p, top)])]);
        for l in (0..top).rev() {
            let target = if l == 0 { &self.levels[0].f[0] } else { &self.levels[l].f[1] };
            pass(encoder, target, &p.correct, &[(&self.correct[l], &[self.step(p, l)])]);
        }
    }
}

impl ActorLight {
    pub fn new(lighting: Lighting<'_>, device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let pipelines = lighting.pipelines(format);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("actor"),
            size: pipelines.align * (MAX_SLICES + 1),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let state_texture = |label: &str, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: 4, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR,
                usage,
                view_formats: &[],
            })
        };
        use wgpu::TextureUsages as U;
        let state = [state_texture("actor_state", U::TEXTURE_BINDING | U::COPY_DST), state_texture("actor_state_next", U::RENDER_ATTACHMENT | U::COPY_SRC)];
        let state_view = state[0].create_view(&Default::default());
        Self { pipelines, uniform, shape: None, group: None, relief_key: None, shape_args: None, state, state_view, state_at: None }
    }

    /// 一帧里最多贴几次（帘幕的几片各贴一次）
    pub const SLOTS: u32 = MAX_SLICES as u32;

    /// 重做形体：source 的内容变了才要（立绘只有一次，Live2D 每个姿势一次）。uv_max 为纹理里用到的部分，display 为显示框的大小（设备像素）
    pub fn update_shape(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, source: &wgpu::TextureView, uv_max: [f32; 2], display: [f32; 2]) {
        self.shape_args = Some(ShapeArgs { uv_max, display, actor_height: display[1], layered: None });
        let size = shape_size(display);
        let p = self.pipelines.clone();
        if self.shape.as_ref().is_none_or(|s| s.size != size) {
            self.shape = Some(Shape::new(device, queue, &p, size));
            self.group = None;
        }
        let shape = self.shape.as_mut().expect("刚建好");
        let down_at = shape.source_step(queue, &p, uv_max, display, display[1]);
        if shape.source_group.as_ref().is_none_or(|(v, _)| v != source) {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("actor_source"),
                layout: &p.source_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&p.sampler) }],
            });
            shape.source_group = Some((source.clone(), group));
        }
        let source_group = &shape.source_group.as_ref().expect("刚建好").1;
        pass(encoder, &shape.levels[0].c, &p.down, &[(&shape.bare, &[down_at]), (source_group, &[])]);
        let zero = shape.step(&p, 0);
        pass(encoder, &shape.levels[0].f[1], &p.grow, &[(&shape.close[0], &[zero])]);
        pass(encoder, &shape.levels[0].c, &p.erode, &[(&shape.close[1], &[zero])]);
        for l in 1..shape.levels.len() {
            pass(encoder, &shape.levels[l].c, &p.cover, &[(&shape.cover[l - 1], &[shape.step(&p, l)])]);
        }
        for _ in 0..shape.cycles.max(1) {
            shape.cycle(encoder, &p);
        }
        shape.cycles = 1;
        pass_to(encoder, &[&shape.shape, &shape.thick], &p.finish, &[(&shape.finish, &[shape.step(&p, 0)])]);
        shape.build_slab(encoder, &p);
        self.relief_key = None;
    }

    /// 2D Rig：形体已经按网格画好了（layered，silky_rig 的 Rendered::shape），缩到形体图的格上，不解方程。
    /// source 为同一帧的离屏画面（覆盖度取它的 alpha），其余同 update_shape
    #[allow(clippy::too_many_arguments)]
    pub fn update_layered(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, source: &wgpu::TextureView, layered: &wgpu::TextureView, uv_max: [f32; 2], display: [f32; 2]) {
        self.update_layered_cropped(device, queue, encoder, source, layered, uv_max, display, display[1]);
    }

    /// display 是纹理覆盖的显示区域，actor_height 是去掉舞台留边、裁切之前的完整取景高度（设备像素）。
    #[allow(clippy::too_many_arguments)]
    pub fn update_layered_cropped(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, source: &wgpu::TextureView, layered: &wgpu::TextureView, uv_max: [f32; 2], display: [f32; 2], actor_height: f32) {
        self.shape_args = Some(ShapeArgs { uv_max, display, actor_height, layered: Some(layered.clone()) });
        let size = shape_size(display);
        let p = self.pipelines.clone();
        if self.shape.as_ref().is_none_or(|s| s.size != size) {
            self.shape = Some(Shape::new(device, queue, &p, size));
            self.group = None;
        }
        let shape = self.shape.as_mut().expect("刚建好");
        let down_at = shape.source_step(queue, &p, uv_max, display, actor_height);
        if shape.layered_group.as_ref().is_none_or(|(s, l, _)| s != source || l != layered) {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("actor_layered"),
                layout: &p.layered_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&p.sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(layered) },
                ],
            });
            shape.layered_group = Some((source.clone(), layered.clone(), group));
        }
        let group = &shape.layered_group.as_ref().expect("刚建好").2;
        pass_to(encoder, &[&shape.shape, &shape.thick], &p.layered, &[(&shape.bare, &[down_at]), (group, &[])]);
        shape.build_slab(encoder, &p);
        // 下次换回整体充气时从 0 开始解
        shape.cycles = COLD_CYCLES;
        self.relief_key = None;
    }

    /// 准备一次贴图：写进第 slot 个位置（小于 [`Self::SLOTS`]），之后交给 [`Self::draw`]。形体或光变了时先重算自阴影；
    /// 顺带把这一块画进人物的覆盖图（页面光影按它认人物，frame 是渲染器的帧号）。还没做过形体时什么都不做。
    /// albedo 为去掉画上明暗的来源（delight.rs，与 source 同样大小、同样的 uv、预乘 alpha），没有时按原画受光；
    /// material 为材质图（materials.rs 的约定，与 source 同样的 uv），没有时全身一种材质
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, lighting: Lighting<'_>, source: &wgpu::TextureView, albedo: Option<&wgpu::TextureView>, material: Option<&wgpu::TextureView>, slot: u32, frame: u64, paint: &ActorPaint) {
        self.paint_clipped(device, queue, encoder, lighting, source, albedo, material, slot, frame, paint, None);
    }

    /// clip 是灯光覆盖图中可见的区域，按窗口设备像素给出 (x, y, w, h)。
    #[allow(clippy::too_many_arguments)]
    pub fn paint_clipped(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, lighting: Lighting<'_>, source: &wgpu::TextureView, albedo: Option<&wgpu::TextureView>, material: Option<&wgpu::TextureView>, slot: u32, frame: u64, paint: &ActorPaint, clip: Option<[u32; 4]>) {
        // 天空（灯）那边换了一份管线（热重载，或者换成了另一边的光）：形体、自阴影都按新的着色器从头算
        let latest = lighting.pipelines(self.pipelines.format);
        if !Arc::ptr_eq(&latest, &self.pipelines) {
            self.pipelines = latest;
            (self.shape, self.group, self.relief_key, self.state_at) = (None, None, None, None);
            if let Some(args) = self.shape_args.clone() {
                match args.layered {
                    Some(layered) => self.update_layered_cropped(device, queue, encoder, source, &layered, args.uv_max, args.display, args.actor_height),
                    None => self.update_shape(device, queue, encoder, source, args.uv_max, args.display),
                }
            }
        }
        let Some(shape) = self.shape.as_ref() else { return };
        let p = &self.pipelines;
        // 形体变了整张重算；只有光变了只重算直射（RG），环境遮蔽、下方遮挡、弯曲法线留着（约省四成，RTX 2060 上实测）。
        // 不按形体预先算好各个方向的地平线、换光时查表：前后有空隙的薄片（光从垂在脸前的发丝后面绕过来）、穿透的路程
        // 都表示不了；而且 Rig 舞台上形体隔几帧就重做，光单独变的帧本来不多
        let key = lighting.relief_key();
        if self.relief_key != Some(key) {
            if let Some(sky_group) = lighting.group() {
                let groups = [(sky_group, &[][..]), (&shape.relief_group, &[][..])];
                if self.relief_key.is_none() {
                    pass_to(encoder, &[&shape.relief, &shape.bent], &p.relief, &groups);
                } else {
                    render_fields(encoder, &[&shape.relief], &p.direct, &groups, wgpu::LoadOp::Load);
                }
                self.relief_key = Some(key);
            }
        }
        if self.group.as_ref().is_none_or(|(v, a, m, _)| v != source || a.as_ref() != albedo || m.as_ref() != material) {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("actor"),
                layout: &p.actor_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.uniform, offset: 0, size: wgpu::BufferSize::new(size_of::<Uniform>() as u64) }),
                    },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(source) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&shape.shape) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&shape.relief) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&self.state_view) },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&shape.thick) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&shape.bent) },
                    wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(albedo.unwrap_or(source)) },
                    wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(material.unwrap_or(source)) },
                ],
            });
            self.group = Some((source.clone(), albedo.cloned(), material.cloned(), group));
        }
        let look = lighting.look();
        // 光照状态这一次往新值走多少：天空每更新一次只走一步（一帧贴好几片时只有第一片走），还没算过、刚换场景时直接取新值
        let clock = lighting.clock();
        let step = match (clock, self.state_at) {
            (Some((n, _, s)), Some(at)) if (n, s) == at => None,
            (Some((_, Some(dt), s)), Some((_, at))) if s == at => Some([1.0 - (-dt / STATE_TAU).exp(), 1.0 - (-dt / SUN_OPEN_TAU).exp()]),
            _ => Some([1.0, 1.0]),
        };
        let weights = step.unwrap_or([0.0, 0.0]);
        let uniform = Uniform {
            rect: paint.rect,
            uv: paint.uv,
            viewport: paint.viewport,
            opacity: paint.opacity,
            shade: paint.shade,
            look: [paint.strength, paint.shadow, look.look[0], look.look[1]],
            material: [look.look[2], look.look[3], look.look[4], look.look[5]],
            extra: [look.adapt, look.scene[0], weights[0], weights[1]],
            scene: [look.scene[1], look.scene[2], look.saturation, look.scene[3]],
            art: [paint.keep, if albedo.is_some() { 1.0 } else { 0.0 }, if material.is_some() { 1.0 } else { 0.0 }, paint.eye_shine],
            eyes: paint.eyes,
        };
        queue.write_buffer(&self.uniform, u64::from(slot) * p.align, bytemuck::bytes_of(&uniform));
        if let (Some(_), Some((_, _, _, group)), Some(sky_group)) = (step, &self.group, lighting.group()) {
            queue.write_buffer(&self.uniform, STATE_SLOT * p.align, bytemuck::bytes_of(&uniform));
            let next = self.state[1].create_view(&Default::default());
            pass(encoder, &next, &p.state, &[(sky_group, &[]), (group, &[(STATE_SLOT * p.align) as u32])]);
            encoder.copy_texture_to_texture(self.state[1].as_image_copy(), self.state[0].as_image_copy(), wgpu::Extent3d { width: 4, height: 1, depth_or_array_layers: 1 });
            self.state_at = Some(clock.map_or((0, 0), |(n, _, s)| (n, s)));
        }
        if let (Some((_, _, _, group)), Some(sky_group)) = (&self.group, lighting.group()) {
            lighting.mark(encoder, frame, paint.viewport.map(|v| v as u32), clip, |pass| {
                pass.set_pipeline(&p.mask);
                pass.set_bind_group(0, sky_group, &[]);
                pass.set_bind_group(1, group, &[(u64::from(slot) * p.align) as u32]);
                pass.draw(0..4, 0..1);
            });
        }
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, lighting: Lighting<'_>, slot: u32) {
        let (Some((_, _, _, group)), Some(sky_group)) = (&self.group, lighting.group()) else { return };
        pass.set_pipeline(&self.pipelines.lit);
        pass.set_bind_group(0, sky_group, &[]);
        pass.set_bind_group(1, group, &[(u64::from(slot) * self.pipelines.align) as u32]);
        pass.draw(0..4, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_cycles_stay_stable_across_frames() {
        let _gpu = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
            eprintln!("没有可用的 Vulkan 适配器，跳过人物形体回归测试");
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let (device, queue) = (Arc::new(device), Arc::new(queue));
        let lamp = Lamp::new(&device, &queue);
        let pipes = lamp.actor_pipelines(HDR);
        let (w, h) = (243, 255);
        let shape = Shape::new(&device, &queue, &pipes, [w, h]);
        let coverage = shape.levels[0].c.texture();
        let field = shape.levels[0].f[0].texture();
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("actor_test_readback"),
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let solve = |left, cycles| {
            let inside = |x, y| (left..left + 140).contains(&x) && (85..169).contains(&y);
            let mask: Vec<f32> = (0..h).flat_map(|y| (0..w).map(move |x| if inside(x, y) { 1.0 } else { 0.0 })).collect();
            queue.write_texture(coverage.as_image_copy(), bytemuck::cast_slice(&mask), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: None }, coverage.size());
            let mut encoder = device.create_command_encoder(&Default::default());
            for l in 1..shape.levels.len() {
                pass(&mut encoder, &shape.levels[l].c, &pipes.cover, &[(&shape.cover[l - 1], &[shape.step(&pipes, l)])]);
            }
            for _ in 0..cycles {
                shape.cycle(&mut encoder, &pipes);
            }
            encoder.copy_texture_to_buffer(
                field.as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: &read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
                field.size(),
            );
            queue.submit([encoder.finish()]);
            read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let bytes = read.slice(..).get_mapped_range().unwrap();
            let mut peak = 0.0_f32;
            for (y, line) in bytes.chunks_exact(row as usize).enumerate() {
                for (x, px) in line[..w as usize * 4].chunks_exact(4).enumerate() {
                    let v = f32::from_le_bytes(px.try_into().unwrap());
                    if inside(x as u32, y as u32) {
                        // 高 84 格的无限长条给出上界 85²/8，留少许迭代误差。
                        assert!((0.0..=920.0).contains(&v), "形体发散 ({x}, {y}) = {v}");
                        peak = peak.max(v);
                    } else {
                        assert_eq!(v, 0.0, "轮廓外残留高度 ({x}, {y})");
                    }
                }
            }
            assert!(peak > 500.0, "有覆盖的区域应求出有厚度的形体");
            drop(bytes);
            read.unmap();
        };
        // 旧的无阻尼 V 循环会在这个奇数尺寸的轮廓上正负交替发散。
        solve(52, 32);
        // 轮廓往右挪一格后接着前一帧算，原来左侧的形体立即清零。
        solve(53, 1);
    }

    fn from_half(h: u16) -> f32 {
        let (sign, exp, frac) = (u32::from(h >> 15), u32::from((h >> 10) & 0x1f), u32::from(h & 0x3ff));
        let v = match exp {
            0 => frac as f32 / 1024.0 * 2f32.powi(-14),
            31 => f32::INFINITY,
            _ => (1.0 + frac as f32 / 1024.0) * 2f32.powi(exp as i32 - 15),
        };
        if sign == 1 {
            -v
        } else {
            v
        }
    }

    /// 地面（高 4 格）上两道墙，光从右边低低地打过来（背景图的灯：角半径 0.03）：
    /// 上半张是矮墙（高 12），下半张是高墙（高 40），墙都在右边。影子的尾巴离墙越远越虚；四周不挡的地方弯曲法线就是法线，
    /// 贴着墙的地面弯曲法线偏离墙
    #[test]
    fn penumbra_widens_with_distance_and_bent_normal_leans_away() {
        let _gpu = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
            eprintln!("没有可用的 Vulkan 适配器，跳过半影测试");
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let (device, queue) = (Arc::new(device), Arc::new(queue));
        let mut lamp = Lamp::new(&device, &queue);
        lamp.set(&crate::RelightLook { azimuth: 0.0, elevation: 20.0, warmth: 0.0, strength: 1.0, shadow: 1.0 }, [256, 256]);
        let pipes = lamp.actor_pipelines(HDR);
        let (w, h) = (192u32, 96u32);
        let shape = Shape::new(&device, &queue, &pipes, [w, h]);
        // 人物高按标定尺寸（actor.wgsl 的 REF_CELLS）：步长、环境遮蔽、阴影能投多远都与原来按格写死时一样。
        // 按 h 算的话人物只有 96 格高，高墙 0.4 个人物高、影子长 0.9 个人物高，超出 SHADOW_REACH 被截断（真人物前后没这么厚）
        shape.source_step(&queue, &pipes, [1.0; 2], [w as f32, h as f32], 256.0 / 1.12);
        let (wall0, wall1) = (160, 176);
        let height = |x: u32, y: u32| if (wall0..wall1).contains(&x) { if y < h / 2 { 12.0 } else { 40.0 } } else { 4.0_f32 };
        let texels = |f: &dyn Fn(u32, u32) -> [f32; 4]| -> Vec<u16> { (0..w * h).flat_map(|i| f(i % w, i / w)).map(crate::relight::half).collect() };
        // 形体图存 f = H²/2 与它的梯度（台阶两边各自平的，梯度当 0：只看挡光）、覆盖度；厚度是两倍高度（前后对称）
        let f = texels(&|x, y| [0.5 * height(x, y).powi(2), 0.0, 0.0, 1.0]);
        let t = texels(&|x, y| [2.0 * height(x, y), 0.0, 0.0, 1.0]);
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 8), rows_per_image: None };
        queue.write_texture(shape.shape.texture().as_image_copy(), bytemuck::cast_slice(&f), layout, shape.shape.texture().size());
        queue.write_texture(shape.thick.texture().as_image_copy(), bytemuck::cast_slice(&t), layout, shape.thick.texture().size());
        let mut encoder = device.create_command_encoder(&Default::default());
        shape.build_slab(&mut encoder, &pipes);
        pass_to(&mut encoder, &[&shape.relief, &shape.bent], &pipes.relief, &[(lamp.actor_group(), &[]), (&shape.relief_group, &[])]);
        let row = (w * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = |label| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: u64::from(row * h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let (relief_read, bent_read) = (buffer("relief_read"), buffer("bent_read"));
        for (view, read) in [(&shape.relief, &relief_read), (&shape.bent, &bent_read)] {
            encoder.copy_texture_to_buffer(
                view.texture().as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
                view.texture().size(),
            );
        }
        queue.submit([encoder.finish()]);
        let read = |buf: &wgpu::Buffer| -> Vec<[f32; 4]> {
            buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let bytes = buf.slice(..).get_mapped_range().unwrap();
            let out = bytes.chunks_exact(row as usize).flat_map(|line| line[..w as usize * 8].as_chunks::<8>().0.iter().map(|p| std::array::from_fn(|k| from_half(u16::from_le_bytes([p[2 * k], p[2 * k + 1]]))))).collect();
            drop(bytes);
            buf.unmap();
            out
        };
        let (relief, bent) = (read(&relief_read), read(&bent_read));
        let at = |v: &[[f32; 4]], x: u32, y: u32| v[(y * w + x) as usize];
        // 影子尾巴上 10%..90% 的那一段有几格宽，尾巴在哪
        let tip = |y: u32| {
            let lit: Vec<f32> = (0..wall0).map(|x| at(&relief, x, y)[0]).collect();
            let soft = lit.iter().filter(|&&v| (0.1..0.9).contains(&v)).count();
            let end = lit.iter().rposition(|&v| v > 0.5).unwrap_or(0);
            (soft, end, lit)
        };
        let (short, short_end, short_lit) = tip(h / 4);
        let (tall, tall_end, tall_lit) = tip(3 * h / 4);
        let show = |lit: &[f32]| lit.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(" ");
        // 墙顶高出地面 (H − 4)·FLAT，光的仰角 20°：影子长 (H − 4)·0.8 / tan 20°
        // actor.wgsl 的 FLAT
        let length = |wall: f32| (wall - 4.0) * 0.8 / 20f32.to_radians().tan();
        assert!((wall0 as f32 - short_end as f32 - length(12.0)).abs() < 4.0, "矮墙的影子到 {short_end}：{}", show(&short_lit));
        assert!((wall0 as f32 - tall_end as f32 - length(40.0)).abs() < 8.0, "高墙的影子到 {tall_end}：{}", show(&tall_lit));
        assert!(tall >= 2 * short.max(1) && tall >= 5, "半影：矮墙 {short} 格，高墙 {tall} 格\n矮 {}\n高 {}", show(&short_lit), show(&tall_lit));
        // 尾巴往墙那边一路变暗、没有一截截的平台和大跳：一步只看落点一处时是 0.28 平着走八九格再一跳
        for lit in [&short_lit, &tall_lit] {
            for x in 1..lit.len() {
                assert!(lit[x] <= lit[x - 1] + 0.02, "离墙近的反而亮（{x}）：{}", show(lit));
            }
        }
        let jump = tall_lit.windows(2).map(|p| p[0] - p[1]).fold(0.0, f32::max);
        assert!(jump < 0.2, "高墙的半影一格跳 {jump}：{}", show(&tall_lit));
        // 弯曲法线：远离墙的平地上是 (0, 0, 1)；贴着墙的地面朝离开墙的方向（−x）偏
        let open = at(&bent, 40, h / 4);
        assert!(open[0].abs() < 0.02 && open[1].abs() < 0.02 && open[2] > 0.999, "空地上 {open:?}");
        let near = at(&bent, wall0 - 2, 3 * h / 4);
        assert!(near[0] < -0.1 && near[1].abs() < 0.05, "墙脚 {near:?}");
        let len = (near[0] * near[0] + near[1] * near[1] + near[2] * near[2]).sqrt();
        assert!((len - 1.0).abs() < 0.01, "弯曲法线不是单位长：{len}");
    }
}

#[cfg(test)]
#[path = "actor_optics_test.rs"]
mod optics_tests;

#[cfg(test)]
#[path = "actor_chain_bench_test.rs"]
mod chain_bench;
