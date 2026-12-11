//! 背景图那盏灯底下的人物（灯见 relight.rs）。人物受光（actor.rs）原来只认天空，这里给它一个同样的“世界”：
//! 同一布局的绑定（sky.rs 的 world_layout）、同一份着色器，太阳换成设置里的那盏灯（不过大气，见 common.wgsl 的 lens.y），
//! 天光换成灯的补光（各个方向一样），身后的环境是补光的辐亮度。和背景图的受光同一个约定（relight.wgsl）：
//! 正对灯的面收到 1 − AMBIENT 份灯光、AMBIENT 份补光；正对相机的平面是原画的颜色，侧面、背光面、被自己挡住的地方照灯变。
//!
//! 顺带记下人物这一帧盖住了窗口的哪些地方：半分辨率、带 mipmap 的覆盖图。背景图的光影（relight.wgsl 的 fs_paint）按它算
//! 人物投到背景上的影子（灯被挡掉的那部分）和身后那一圈遮蔽（补光被挡掉的那部分）：离人物越远越虚，按模糊的宽度取哪一级

use std::sync::{Arc, Mutex, PoisonError};

use silky_shader::{wgsl, Hot, Wgsl};

use crate::actor::ActorPipelines;
use crate::relight::{half, RelightLook, AMBIENT};
use crate::sky::{actor_source, world_layout, Uniform, HDR, MASK};

static SHADER: Wgsl = wgsl!("src/shaders/lamp.wgsl");

/// 人物的样子（见 Preset::actor）：曝光放得很大（actor.wgsl 的 exposure 封顶在 1，人物不跟着整体变暗：背景图也不变暗）、
/// 补光从各个方向来、四周不另算面光源、粗糙度、透光、身后透过薄处的比例
const LOOK: [f32; 6] = [1000.0, 1.0, 0.0, 0.55, 1.0, 0.15];
/// 背景灯的光盘角半径（弧度），同时用于着色和自阴影缓存。
pub(crate) const ANGULAR_RADIUS: f32 = 0.03;
/// 覆盖图最粗一级的长边（格）
const MASK_COARSEST: u32 = 4;

/// 覆盖图：半个窗口大，一级级缩小
struct Mask {
    size: [u32; 2],
    /// 全部各级（背景的光影读）
    all: wgpu::TextureView,
    /// 每一级单独的视图：画第 0 级、缩小时写第 i 级
    levels: Vec<wgpu::TextureView>,
    /// 读第 i 级的绑定（写第 i + 1 级时用）
    reads: Vec<wgpu::BindGroup>,
    /// 最近一次清掉是哪一帧
    frame: u64,
}

pub struct Lamp {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    /// 补光：天光探针（照度）、身后的环境（辐亮度），各 1×1
    probe: wgpu::Texture,
    env: wgpu::Texture,
    group: wgpu::BindGroup,
    pipelines: Mutex<Vec<Hot<Arc<ActorPipelines>>>>,
    /// 这盏灯、窗口的宽高比：变了才重写参数
    set: Option<(RelightLook, f32)>,
    /// 相机坐标里指向灯（x 右、y 上、z 朝着看的人）
    light: [f32; 3],
    down_layout: wgpu::BindGroupLayout,
    down: Mutex<Hot<wgpu::RenderPipeline>>,
    sampler: wgpu::Sampler,
    mask: Mutex<Option<Mask>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn one(device: &wgpu::Device, label: &str, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn down_pipeline(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> wgpu::RenderPipeline {
    let module = SHADER.module(device, "lamp");
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("lamp_mask_down"), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("lamp_mask_down"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_down"),
            targets: &[Some(wgpu::ColorTargetState { format: MASK, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn clear_pass<'e>(encoder: &'e mut wgpu::CommandEncoder, view: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("lamp_mask"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

impl Lamp {
    pub fn new(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> Self {
        let layout = world_layout(device);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("lamp"), size: size_of::<Uniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        // 透射率表、噪声、天空层、照得到灯的比例都用不着：一格白的（透射率 1、不挡）
        let white = one(device, "lamp_white", wgpu::TextureFormat::Rgba8Unorm);
        queue.write_texture(white.as_image_copy(), &[255; 4], wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) }, white.size());
        let probe = one(device, "lamp_probe", HDR);
        let env = one(device, "lamp_env", HDR);
        let linear = wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, mipmap_filter: wgpu::MipmapFilterMode::Linear, ..Default::default() };
        let clamped = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("lamp_clamp"), address_mode_u: wgpu::AddressMode::ClampToEdge, address_mode_v: wgpu::AddressMode::ClampToEdge, ..linear.clone() });
        let wrapped = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("lamp_wrap"), address_mode_u: wgpu::AddressMode::Repeat, address_mode_v: wgpu::AddressMode::Repeat, ..linear });
        let white_view = white.create_view(&Default::default());
        let (probe_view, env_view) = (probe.create_view(&Default::default()), env.create_view(&Default::default()));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lamp"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&clamped) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&wrapped) },
                texture_entry(3, &white_view),
                texture_entry(6, &white_view),
                texture_entry(9, &white_view),
                texture_entry(11, &probe_view),
                texture_entry(13, &env_view),
                texture_entry(14, &white_view),
            ],
        });
        let frag = wgpu::ShaderStages::FRAGMENT;
        let down_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lamp_mask_down"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: frag,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: frag, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let down = Mutex::new(Hot::new(device, || down_pipeline(device, &down_layout)));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("lamp_mask"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        Self {
            device: device.clone(),
            queue: queue.clone(),
            layout,
            uniform,
            probe,
            env,
            group,
            pipelines: Mutex::new(Vec::new()),
            set: None,
            light: [0.0, 0.0, 1.0],
            down_layout,
            down,
            sampler,
            mask: Mutex::new(None),
        }
    }

    /// 这一帧的灯（背景图的光影用的那一盏）与窗口尺寸（设备像素）
    pub fn set(&mut self, look: &RelightLook, viewport: [u32; 2]) {
        let aspect = viewport[0].max(1) as f32 / viewport[1].max(1) as f32;
        if self.set == Some((*look, aspect)) {
            return;
        }
        self.set = Some((*look, aspect));
        // relight 的光：x 右、y 下、z 朝着看的人。相机坐标 y 朝上；世界坐标按天空的约定（相机朝 +z 看）z 反过来
        let l = look.light();
        self.light = [l[0], -l[1], l[2]];
        let (sun, fill) = look.colors();
        let sun = sun.map(|c| c * (1.0 - AMBIENT));
        let fill = fill.map(|c| c * AMBIENT);
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&Uniform::lamp([l[0], -l[1], -l[2]], sun, aspect)));
        let texel = |c: [f32; 3]| -> [u16; 4] { [half(c[0]), half(c[1]), half(c[2]), 0] };
        let write = |t: &wgpu::Texture, c: [f32; 3]| {
            self.queue.write_texture(t.as_image_copy(), bytemuck::cast_slice(&texel(c)), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(8), rows_per_image: Some(1) }, t.size());
        };
        // 探针是照度（各个方向一样），环境是辐亮度 = 照度 / π；环境的 a（镜头眩光）是 0
        write(&self.probe, fill);
        write(&self.env, fill.map(|c| c / std::f32::consts::PI));
    }

    /// 相机坐标里指向灯
    pub(crate) fn light(&self) -> [f32; 3] {
        self.light
    }

    pub(crate) fn actor_look(&self) -> [f32; 6] {
        LOOK
    }

    pub(crate) fn actor_group(&self) -> &wgpu::BindGroup {
        &self.group
    }

    /// 人物受光的管线（按目标格式各一份），着色器改了（热重载）换一份新的
    pub(crate) fn actor_pipelines(&self, format: wgpu::TextureFormat) -> Arc<ActorPipelines> {
        let make = || Arc::new(ActorPipelines::new(&self.device, &actor_source(), format, self.layout.clone()));
        let mut all = lock(&self.pipelines);
        if let Some(p) = all.iter_mut().find(|p| p.format() == format) {
            p.refresh(&self.device, make);
            return Arc::clone(p);
        }
        let p = Hot::new(&self.device, make);
        let shared = Arc::clone(&p);
        all.push(p);
        shared
    }

    /// 覆盖图按窗口尺寸建好；返回它
    fn mask_for<'m>(&self, mask: &'m mut Option<Mask>, viewport: [u32; 2]) -> &'m mut Mask {
        let size = viewport.map(|v| v.div_ceil(2).max(1));
        if mask.as_ref().is_none_or(|m| m.size != size) {
            let count = 1 + (size[0].max(size[1]) / MASK_COARSEST).max(1).ilog2();
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("lamp_mask"),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: MASK,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let levels: Vec<wgpu::TextureView> =
                (0..count).map(|i| texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: i, mip_level_count: Some(1), ..Default::default() })).collect();
            let reads = levels[..levels.len() - 1]
                .iter()
                .map(|v| {
                    self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("lamp_mask_down"),
                        layout: &self.down_layout,
                        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(v) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) }],
                    })
                })
                .collect();
            *mask = Some(Mask { size, all: texture.create_view(&Default::default()), levels, reads, frame: u64::MAX });
        }
        mask.as_mut().expect("刚建好")
    }

    /// 一帧开始（背景图的光影准备时，人物之前）：这一帧还没清过的话清掉覆盖图的每一级。
    /// 这一帧没有人物时背景读到的就是空的，不会留着上一帧的影子
    pub fn begin_frame(&self, encoder: &mut wgpu::CommandEncoder, frame: u64, viewport: [u32; 2]) {
        let mut mask = lock(&self.mask);
        let mask = self.mask_for(&mut mask, viewport);
        if mask.frame == frame {
            return;
        }
        mask.frame = frame;
        for level in &mask.levels {
            drop(clear_pass(encoder, level, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)));
        }
    }

    /// 往覆盖图里画一个人物（ActorLight::paint 里），再重新缩一遍各级
    pub(crate) fn mark_actor(&self, encoder: &mut wgpu::CommandEncoder, frame: u64, viewport: [u32; 2], clip: Option<[u32; 4]>, draw: impl FnOnce(&mut wgpu::RenderPass<'_>)) {
        if self.set.is_some_and(|(look, _)| look.shadow <= 0.0 || look.strength <= 0.0) {
            return;
        }
        let mut mask = lock(&self.mask);
        let mask = self.mask_for(&mut mask, viewport);
        let load = if mask.frame == frame { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) };
        {
            let mut pass = clear_pass(encoder, &mask.levels[0], load);
            if let Some([x, y, w, h]) = clip {
                let [mw, mh] = mask.size;
                let (x0, y0) = ((x / 2).min(mw), (y / 2).min(mh));
                let (x1, y1) = (x.saturating_add(w).div_ceil(2).min(mw), y.saturating_add(h).div_ceil(2).min(mh));
                pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
            }
            draw(&mut pass);
        }
        mask.frame = frame;
        let mut down = lock(&self.down);
        down.refresh(&self.device, || down_pipeline(&self.device, &self.down_layout));
        for (i, read) in mask.reads.iter().enumerate() {
            let mut pass = clear_pass(encoder, &mask.levels[i + 1], wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
            pass.set_pipeline(&down);
            pass.set_bind_group(0, read, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// 这一帧人物的覆盖图（全部各级，半个窗口大）。begin_frame 或画过人物之后才有
    pub fn shadow_mask(&self, frame: u64) -> Option<wgpu::TextureView> {
        lock(&self.mask).as_ref().filter(|m| m.frame == frame).map(|m| m.all.clone())
    }
}


fn texture_entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) }
}
