//! Forest 本体：着色器与常量、每帧的 uniform，构造（读贴图、建管线与缓冲）。

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use silky_shader::{wgsl, Hot, Wgsl};

use crate::sky::HDR;
use crate::woods::{Instance, Vertex, Woods};

use super::*;

pub(super) static FOREST_COMMON: Wgsl = wgsl!("src/shaders/forest_common.wgsl");
pub(super) static FOREST_GEO: Wgsl = wgsl!("src/shaders/forest_geo.wgsl");
pub(super) static FOREST_POST: Wgsl = wgsl!("src/shaders/forest_post.wgsl");

/// 材质数组的五层：落叶、草、土、树皮、碎石（与 forest_geo.wgsl 一致）
pub(super) const ALBEDO: [&[u8]; 5] = [
    include_bytes!("../../assets/forest/leaves.jpg"),
    include_bytes!("../../assets/forest/grass.jpg"),
    include_bytes!("../../assets/forest/floor.jpg"),
    include_bytes!("../../assets/forest/bark.jpg"),
    include_bytes!("../../assets/forest/gravel.jpg"),
];
pub(super) const NORMAL: [&[u8]; 5] = [
    include_bytes!("../../assets/forest/leaves_n.jpg"),
    include_bytes!("../../assets/forest/grass_n.jpg"),
    include_bytes!("../../assets/forest/floor_n.jpg"),
    include_bytes!("../../assets/forest/bark_n.jpg"),
    include_bytes!("../../assets/forest/gravel_n.jpg"),
];
/// 碎石的高度图（灰度），解码时放进法线那一层的 alpha：一颗颗石子拖着的小影子靠它（forest_geo.wgsl 的 relief_shadow）
pub(super) const GRAVEL_HEIGHT: &[u8] = include_bytes!("../../assets/forest/gravel_h.jpg");
pub(super) const GRAVEL_LAYER: usize = 4;
pub(super) const BRANCH: &[u8] = include_bytes!("../../assets/forest/branch.png");
pub(super) const DEAD: &[u8] = include_bytes!("../../assets/forest/dead.png");
pub(super) const COMB: &[u8] = include_bytes!("../../assets/forest/comb.png");
/// 两种活枝卡片的法线：每一簇针叶绕小枝朝哪边（assets/forest/branches.py 画颜色时一起画的）
pub(super) const BRANCH_N: &[u8] = include_bytes!("../../assets/forest/branch_n.png");
pub(super) const COMB_N: &[u8] = include_bytes!("../../assets/forest/comb_n.png");
/// 林下植物（plants.py 拿 Poly Haven 的草丛、蕨叶拼的，四格：绿草、蕨、枯草、半黄半绿的草）
pub(super) const UNDER: &[u8] = include_bytes!("../../assets/forest/under.png");

pub(super) const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// 相机的近裁剪面（米），远处是无穷远（反向 Z）
pub(super) const NEAR: f32 = 0.1;
/// 三级影子图各自管到多远（沿视线方向的深度，米）
pub(super) const CASCADES: [f32; 3] = [26.0, 85.0, 300.0];
/// 影子图之外按多少比例受光（林子深处平均下来）
pub(super) const BEYOND: f32 = 0.3;
/// 再往上就没有树挡了（米）
pub(super) const TREETOP: f32 = 60.0;
/// 雾走到多远为止（米）
pub(super) const FOG_FAR: f32 = 320.0;
/// 超过这段连续播放的间隔（按播放倍速换算）就不用历史
pub(super) const MAX_PLAYBACK_GAP: f32 = 0.5;
/// 雾的受光体积每一级影子图多少层（与 forest_post.wgsl 的 VIS_LAYERS 一致），一遍烘四层
/// （应用按 downlevel 的限制要设备，颜色附件最多四个；只在太阳或画面比例变了时烘一次，遍数多一点无所谓）
pub(super) const VIS_LAYERS: u32 = 48;
pub(super) const VIS_PER_PASS: u32 = 4;
/// 半分辨率的雾每个像素代表的距离
pub(super) const FOG_DIST: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

/// 与 forest_common.wgsl 的 Forest 一致
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Uniform {
    pub(super) view_proj: Mat,
    pub(super) inv_view_proj: Mat,
    pub(super) prev_view_proj: Mat,
    pub(super) shadow: [Mat; 3],
    pub(super) camera: [f32; 4],
    pub(super) jitter: [f32; 4],
    pub(super) size: [f32; 4],
    pub(super) fog: [f32; 4],
    pub(super) cascade: [f32; 4],
    pub(super) texel: [f32; 4],
    pub(super) wind: [f32; 4],
    pub(super) clip: [f32; 4],
    pub(super) look: [f32; 4],
    pub(super) span: [f32; 4],
    pub(super) rise: [[f32; 4]; 3],
}

/// 这一帧的相机与光（Sky::fill 算好的）
pub(crate) struct Frame {
    pub(crate) right: [f32; 3],
    pub(crate) up: [f32; 3],
    pub(crate) forward: [f32; 3],
    pub(crate) tan_h: f32,
    pub(crate) tan_v: f32,
    /// 镜头往上平移多少（视场的正切）
    pub(crate) shift: f32,
    pub(crate) light: [f32; 3],
    pub(crate) time: f32,
    pub(crate) speed: f32,
    pub(crate) size: (u32, u32),
}

pub(crate) struct Forest {
    pub(super) device: Arc<wgpu::Device>,
    pub(super) queue: Arc<wgpu::Queue>,
    pub(super) layouts: Layouts,
    /// 着色器改了（热重载）在 render 开头重建，影子图、受光体积、累积的历史跟着重算
    pub(super) pipes: Hot<Pipes>,
    pub(super) uniform: wgpu::Buffer,
    pub(super) camera: wgpu::Buffer,
    pub(super) cascade_views: [wgpu::Buffer; 3],
    pub(super) shadow_groups: [wgpu::BindGroup; 3],
    pub(super) geo_group: wgpu::BindGroup,
    pub(super) bake_group: wgpu::BindGroup,
    /// 雾的受光体积：三级影子图各 VIS_LAYERS 层（见 forest_post.wgsl 的 fs_bake），每一层一个视图给烘的那一遍写
    pub(super) vis_layers: Vec<wgpu::TextureView>,
    pub(super) vis_view: wgpu::TextureView,
    pub(super) vis_size: u32,
    pub(super) shadow_layers: [wgpu::TextureView; 3],
    pub(super) shadow_view: wgpu::TextureView,
    pub(super) shadow_size: u32,
    pub(super) compare: wgpu::Sampler,
    pub(super) sun_target: [wgpu::TextureView; 2],
    pub(super) sun_flip: usize,
    pub(super) tree_vertices: wgpu::Buffer,
    pub(super) tree_indices: wgpu::Buffer,
    pub(super) instances: wgpu::Buffer,
    pub(super) draws: Vec<Draw>,
    pub(super) ground_vertices: wgpu::Buffer,
    pub(super) ground_indices: wgpu::Buffer,
    pub(super) ground_count: u32,
    pub(super) targets: Option<Targets>,
    /// 影子图是按哪个太阳、哪种画面比例画的
    pub(super) shadow_key: Option<[u32; 6]>,
    pub(super) shadow: [Mat; 3],
    pub(super) texel: [f32; 3],
    /// 三级影子图各自沿阳光方向管多深（米）：深度差换成米，半影按遮挡物的远近变宽
    pub(super) span: [f32; 3],
    pub(super) prev_view_proj: Option<Mat>,
    pub(super) last_time: f32,
    pub(super) frames: u32,
    /// 这一帧写入哪一份历史（颜色、雾、太阳可见率用同一个下标）
    pub(super) flip: usize,
}

impl Forest {
    /// 建管线、传贴图和网格。cpu 是 Cpu::build 的结果（可以在别的线程里做）
    pub(crate) fn new(
        device: &Arc<wgpu::Device>,
        queue: &Arc<wgpu::Queue>,
        cpu: Cpu,
        light: bool,
    ) -> Self {
        let layouts = build_layouts(device);
        let pipes = Hot::new(device, || pipes(device, &layouts));
        let Layouts {
            shadow: shadow_layout,
            geo: geo_layout,
            bake: bake_layout,
            ..
        } = &layouts;

        let (albedo, normal, branch, dead, comb, branch_n, comb_n, under) = upload_textures(device, queue, &cpu);
        let (material, compare) = make_samplers(device);
        let (shadow_size, shadow_layers, shadow_view, vis_size, vis_layers, vis_view) = shadow_and_vis_targets(device, light);
        let uniform = uniform_buffer(device, "forest_uniform", size_of::<Uniform>());
        let camera = uniform_buffer(device, "forest_camera", size_of::<Mat>());
        let cascade_views: [wgpu::Buffer; 3] =
            std::array::from_fn(|_| uniform_buffer(device, "forest_cascade", size_of::<Mat>()));
        let shadow_groups = std::array::from_fn(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("forest_shadow"),
                layout: shadow_layout,
                entries: &[
                    entry(0, cascade_views[i].as_entire_binding()),
                    entry(4, wgpu::BindingResource::TextureView(&branch)),
                    entry(5, wgpu::BindingResource::TextureView(&dead)),
                    entry(8, wgpu::BindingResource::Sampler(&material)),
                    entry(9, wgpu::BindingResource::TextureView(&comb)),
                ],
            })
        });
        let geo_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("forest_geo"),
            layout: geo_layout,
            entries: &[
                entry(0, camera.as_entire_binding()),
                entry(1, uniform.as_entire_binding()),
                entry(2, wgpu::BindingResource::TextureView(&albedo)),
                entry(3, wgpu::BindingResource::TextureView(&normal)),
                entry(4, wgpu::BindingResource::TextureView(&branch)),
                entry(5, wgpu::BindingResource::TextureView(&dead)),
                entry(6, wgpu::BindingResource::TextureView(&shadow_view)),
                entry(7, wgpu::BindingResource::Sampler(&compare)),
                entry(8, wgpu::BindingResource::Sampler(&material)),
                entry(9, wgpu::BindingResource::TextureView(&comb)),
                entry(10, wgpu::BindingResource::TextureView(&branch_n)),
                entry(11, wgpu::BindingResource::TextureView(&comb_n)),
                entry(12, wgpu::BindingResource::TextureView(&under)),
            ],
        });
        let sun_target = [
            hdr_target(device, "forest_sun_a", 1, 1, HDR),
            hdr_target(device, "forest_sun_b", 1, 1, HDR),
        ];
        let bake_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("forest_bake"),
            layout: bake_layout,
            entries: &[
                entry(1, uniform.as_entire_binding()),
                entry(6, wgpu::BindingResource::TextureView(&shadow_view)),
            ],
        });

        // 原型都拼进一个顶点缓冲、一个索引缓冲；实例按原型分组排好
        let woods = &cpu.woods;
        let (vertices, indices, all, draws) = batch_draws(woods);
        let (tree_vertices, tree_indices, instances, ground_vertices, ground_indices) = upload_buffers(device, queue, woods, vertices, indices, all);

        Self {
            device: device.clone(),
            queue: queue.clone(),
            layouts,
            pipes,
            uniform,
            camera,
            cascade_views,
            shadow_groups,
            geo_group,
            bake_group,
            vis_layers,
            vis_view,
            vis_size,
            shadow_layers,
            shadow_view,
            shadow_size,
            compare,
            sun_target,
            sun_flip: 0,
            tree_vertices,
            tree_indices,
            instances,
            draws,
            ground_vertices,
            ground_indices,
            ground_count: woods.ground_indices.len() as u32,
            targets: None,
            shadow_key: None,
            shadow: [[[0.0; 4]; 4]; 3],
            texel: [0.05; 3],
            span: [300.0; 3],
            prev_view_proj: None,
            last_time: 0.0,
            frames: 0,
            flip: 0,
        }
    }
}

/// 建各个管线用的绑定组布局：每一组要哪些槽位，与着色器里的 @binding 对应
fn build_layouts(device: &Arc<wgpu::Device>) -> Layouts {
    use wgpu::TextureViewDimension as Dim;
    let sky_layout = layout(
        device,
        "forest_sky",
        &[
            (0, Slot::Uniform),
            (1, FILTERING),
            (2, FILTERING),
            (3, FLOAT2D),
            (5, FLOAT2D),
            (6, FLOAT2D),
            (11, FLOAT2D),
            (
                12,
                Slot::Texture(wgpu::TextureSampleType::Float { filterable: true }, Dim::D3),
            ),
        ],
    );
    let shadow_layout = layout(
        device,
        "forest_shadow",
        &[
            (0, Slot::Uniform),
            (4, FLOAT2D),
            (5, FLOAT2D),
            (8, FILTERING),
            (9, FLOAT2D),
        ],
    );
    let geo_layout = layout(
        device,
        "forest_geo",
        &[
            (0, Slot::Uniform),
            (1, Slot::Uniform),
            (2, FLOAT2DA),
            (3, FLOAT2DA),
            (4, FLOAT2D),
            (5, FLOAT2D),
            (6, DEPTH2DA),
            (7, Slot::Sampler(wgpu::SamplerBindingType::Comparison)),
            (8, FILTERING),
            (9, FLOAT2D),
            (10, FLOAT2D),
            (11, FLOAT2D),
            (12, FLOAT2D),
        ],
    );
    let sun_layout = layout(
        device,
        "forest_sun",
        &[(1, Slot::Uniform), (9, DEPTH2D), (10, FLOAT2D)],
    );
    let fog_layout = layout(
        device,
        "forest_fog",
        &[
            (1, Slot::Uniform),
            (6, DEPTH2DA),
            (7, Slot::Sampler(wgpu::SamplerBindingType::Comparison)),
            (9, DEPTH2D),
            (10, FLOAT2D),
            (14, FLOAT2DA),
        ],
    );
    let bake_layout = layout(device, "forest_bake", &[(1, Slot::Uniform), (6, DEPTH2DA)]);
    let resolve_layout = layout(
        device,
        "forest_resolve",
        &[
            (1, Slot::Uniform),
            (9, DEPTH2D),
            (10, FLOAT2D),
            (11, FLOAT2D),
            (12, FLOAT2D),
            (13, FLOAT2D),
            (15, FLOAT2D),
        ],
    );
    let actor_layout = layout(
        device,
        "forest_actor",
        &[
            (1, Slot::Uniform),
            (6, DEPTH2DA),
            (7, Slot::Sampler(wgpu::SamplerBindingType::Comparison)),
            (12, FLOAT2D),
            (13, FLOAT2D),
        ],
    );

    let layouts = Layouts {
        sky: sky_layout,
        shadow: shadow_layout,
        geo: geo_layout,
        sun: sun_layout,
        fog: fog_layout,
        bake: bake_layout,
        resolve: resolve_layout,
        actor: actor_layout,
    };
    layouts
}

/// 读贴图、传到 GPU：材质（落叶、草、土、树皮、碎石）、枝叶卡片与林下植物
fn upload_textures(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, cpu: &Cpu) -> (wgpu::TextureView, wgpu::TextureView, wgpu::TextureView, wgpu::TextureView, wgpu::TextureView, wgpu::TextureView, wgpu::TextureView, wgpu::TextureView) {
    let srgb = wgpu::TextureFormat::Rgba8UnormSrgb;
    let albedo = texture(
        device,
        queue,
        "forest_albedo",
        srgb,
        &cpu.albedo.iter().collect::<Vec<_>>(),
    );
    let normal = texture(
        device,
        queue,
        "forest_normal",
        wgpu::TextureFormat::Rgba8Unorm,
        &cpu.normal.iter().collect::<Vec<_>>(),
    );
    let branch = texture(device, queue, "forest_branch", srgb, &[&cpu.branch]);
    let dead = texture(device, queue, "forest_dead", srgb, &[&cpu.dead]);
    let comb = texture(device, queue, "forest_comb", srgb, &[&cpu.comb]);
    let branch_n = texture(
        device,
        queue,
        "forest_branch_n",
        wgpu::TextureFormat::Rgba8Unorm,
        &[&cpu.branch_n],
    );
    let comb_n = texture(
        device,
        queue,
        "forest_comb_n",
        wgpu::TextureFormat::Rgba8Unorm,
        &[&cpu.comb_n],
    );
    let under = texture(device, queue, "forest_under", srgb, &[&cpu.under]);
    (albedo, normal, branch, dead, comb, branch_n, comb_n, under)
}

/// 材质用的采样器（各向异性 16）与影子比较采样器
fn make_samplers(device: &Arc<wgpu::Device>) -> (wgpu::Sampler, wgpu::Sampler) {
    let material = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("forest_material"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        // 地面几乎是平着看过去的：各向异性不够，路面的落叶和土一片糊
        anisotropy_clamp: 16,
        ..Default::default()
    });
    let compare = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("forest_shadow"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    });
    (material, compare)
}

/// 影子图（三级，每级一层）与雾的受光体积（每级 VIS_LAYERS 层）的贴图和视图；影子图的分辨率按 light 定
fn shadow_and_vis_targets(device: &Arc<wgpu::Device>, light: bool) -> (u32, [wgpu::TextureView; 3], wgpu::TextureView, u32, Vec<wgpu::TextureView>, wgpu::TextureView) {
    use wgpu::TextureViewDimension as Dim;
    let shadow_size = if light { 1024 } else { 2048 };
    let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("forest_shadow"),
        size: wgpu::Extent3d {
            width: shadow_size,
            height: shadow_size,
            depth_or_array_layers: 3,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let shadow_layers: [wgpu::TextureView; 3] = std::array::from_fn(|i| {
        shadow_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(Dim::D2),
            base_array_layer: i as u32,
            array_layer_count: Some(1),
            ..Default::default()
        })
    });
    let shadow_view = shadow_texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(Dim::D2Array),
        ..Default::default()
    });
    // 体积一格四个纹素（第二级影子图里 0.25 m，与原来随机错开查的半影差不多宽）
    let vis_size = shadow_size / 4;
    let vis_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("forest_vis"),
        size: wgpu::Extent3d {
            width: vis_size,
            height: vis_size,
            depth_or_array_layers: VIS_LAYERS * 3,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: VIS_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let vis_layers: Vec<wgpu::TextureView> = (0..VIS_LAYERS * 3)
        .map(|i| {
            vis_texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(Dim::D2),
                base_array_layer: i,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    let vis_view = vis_texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(Dim::D2Array),
        ..Default::default()
    });
    (shadow_size, shadow_layers, shadow_view, vis_size, vis_layers, vis_view)
}

/// 把网格和实例按原型拼成连续的顶点、索引、实例数组，并记下每一次画哪一段（影子图只画投影子的那几段）
fn batch_draws(woods: &Woods) -> (Vec<Vertex>, Vec<u32>, Vec<Instance>, Vec<Draw>) {
    let (mut vertices, mut indices, mut all) = (Vec::new(), Vec::new(), Vec::new());
    let mut draws = Vec::new();
    for (((mesh, list), &seen), &casts) in woods
        .protos
        .iter()
        .zip(&woods.instances)
        .zip(&woods.in_view)
        .zip(&woods.casts)
    {
        let first = indices.len() as u32;
        let base = vertices.len() as i32;
        vertices.extend_from_slice(&mesh.vertices);
        indices.extend_from_slice(&mesh.indices);
        let at = all.len() as u32;
        all.extend_from_slice(list);
        if !list.is_empty() {
            // 不投影子的（林下植物）影子图那一遍不画
            let shadow = if casts { at..all.len() as u32 } else { at..at };
            draws.push(Draw {
                indices: first..indices.len() as u32,
                base_vertex: base,
                instances: shadow,
                camera: at..at + seen as u32,
            });
        }
    }
    (vertices, indices, all, draws)
}

/// 把拼好的网格、实例和地面传到 GPU 缓冲
fn upload_buffers(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, woods: &Woods, vertices: Vec<Vertex>, indices: Vec<u32>, all: Vec<Instance>) -> (wgpu::Buffer, wgpu::Buffer, wgpu::Buffer, wgpu::Buffer, wgpu::Buffer) {
    let usage = wgpu::BufferUsages::empty();
    let tree_vertices = buffer(
        device,
        queue,
        "forest_tree_vertices",
        usage | wgpu::BufferUsages::VERTEX,
        bytemuck::cast_slice(&vertices),
    );
    let tree_indices = buffer(
        device,
        queue,
        "forest_tree_indices",
        usage | wgpu::BufferUsages::INDEX,
        bytemuck::cast_slice(&indices),
    );
    let instances = buffer(
        device,
        queue,
        "forest_instances",
        usage | wgpu::BufferUsages::VERTEX,
        bytemuck::cast_slice(&all),
    );
    let ground_vertices = buffer(
        device,
        queue,
        "forest_ground_vertices",
        usage | wgpu::BufferUsages::VERTEX,
        bytemuck::cast_slice(&woods.ground),
    );
    let ground_indices = buffer(
        device,
        queue,
        "forest_ground_indices",
        usage | wgpu::BufferUsages::INDEX,
        bytemuck::cast_slice(&woods.ground_indices),
    );
    (tree_vertices, tree_indices, instances, ground_vertices, ground_indices)
}
