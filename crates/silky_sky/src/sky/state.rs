//! Sky 本体：结构体、构造、给人物与页面取用的访问器。

use std::sync::{Arc, Mutex, PoisonError};

use silky_shader::{join, Hot};

use crate::actor::{ActorPipelines, Look};
use crate::forest::self;
use crate::light::PagePipelines;
use crate::noise;
use crate::preset::Scene;

use super::*;

pub struct Sky {
    pub(super) actor_look: Look,
    pub(super) actor_group: Option<wgpu::BindGroup>,
    pub(super) page_group: Option<wgpu::BindGroup>,
    pub(super) sky_layout: wgpu::BindGroupLayout,
    pub(super) actor_pipelines: Mutex<Vec<Hot<Arc<ActorPipelines>>>>,
    pub(super) page_pipelines: Hot<PagePipelines>,
    /// page_pipelines 第几份（热重载换过几次）：页面光影按它重建自己的那条管线
    pub(super) page_version: u64,
    /// 人物这一帧盖住了窗口的哪些地方（见 ActorMask）
    pub(super) actor_mask: Mutex<Option<ActorMask>>,
    pub(super) device: Arc<wgpu::Device>,
    pub(super) queue: Arc<wgpu::Queue>,
    pub(super) shared: Shared,
    /// 着色器改了（热重载）在 update 开头重建，查找表、累积的历史跟着重算
    pub(super) passes: Hot<Passes>,
    pub(super) sun_shade_group: wgpu::BindGroup,
    /// 天空各幕：人物所在的地方照得到多少太阳（1×1，云挡住多少，按真实时间平滑过）。fs_sun_shade 读它、写 sun_next，再拷回来
    pub(super) sun_one: Target,
    pub(super) sun_next: Target,
    /// 上一次更新的场景时钟（算真实时间过了多久，见 common.wgsl 的 clock）
    pub(super) clock_was: Option<f32>,
    /// 更新过几次：人物的光照状态（actor.rs）一次更新只往前平滑一步
    pub(super) updates: u64,
    /// 这一次更新离上一次的真实秒数；为 None 时不平滑（刚换场景）
    pub(super) real_dt: Option<f32>,
    /// 换过几次场景（着色器热重载也算）：人物的光照状态认它，换了就直接取新值，不从上一幕平滑过来
    pub(super) scenes: u64,
    pub(super) transmittance: Target,
    pub(super) multi: Target,
    pub(super) skyview: Target,
    pub(super) aurora: Target,
    pub(super) probe: Target,
    /// 探针写进这张再拷回 probe（fs_probe 读上一份平滑）
    pub(super) probe_next: Target,
    pub(super) capture: Target,
    pub(super) capture_group: wgpu::BindGroup,
    /// 离上一次更新探针过了多少真实秒
    pub(super) probe_age: f32,
    pub(super) noise_view: wgpu::TextureView,
    /// 彩虹的表（drops.rs）：横轴离对日点的角，纵轴雨滴半径；下面接着华的表（corona.rs）、大气折射的两行（refraction.rs，换场景时重写）
    pub(super) drops: wgpu::Texture,
    pub(super) drops_view: wgpu::TextureView,
    /// 冰晶的晕与弧（ice.rs）：横轴离太阳的方位差、纵轴仰角，后台算好了换上去
    pub(super) halo_map: wgpu::Texture,
    pub(super) halo_view: wgpu::TextureView,
    pub(super) baker: crate::ice::Baker,
    /// 显卡上那张图按哪个太阳高度（度）算的；None 为还没有这一幕的图
    pub(super) halo_shown: Option<f64>,
    /// 这一幕、这个太阳高度要的图算好了
    pub(super) halo_ready: bool,
    /// 这一幕的空气与按它算的大气折射（CPU 上留一份，反算太阳看上去在哪）
    pub(super) bending: Option<(crate::refraction::Air, crate::refraction::Bending)>,
    pub(super) volume_view: wgpu::TextureView,
    pub(super) ridges: wgpu::Texture,
    pub(super) ridges_view: wgpu::TextureView,
    pub(super) multi_group: wgpu::BindGroup,
    pub(super) skyview_group: wgpu::BindGroup,
    pub(super) aurora_group: wgpu::BindGroup,
    pub(super) probe_group: wgpu::BindGroup,
    pub(super) sized: Option<Sized>,
    pub(super) scene_now: Option<Scene>,
    /// 这张历史是第几份（0/1）与一共累积了几帧
    pub(super) flip: usize,
    pub(super) frames: u32,
    /// 上一帧风把云带到了哪（Uniform::wind）：算这一帧挪了多远（重投影）
    pub(super) wind_was: Option<[f32; 4]>,
    pub(super) last_slow: f32,
    pub(super) light: Light,
    pub(crate) light_radius: f32,
    pub(super) forest: ForestSlot,
    /// 森林按封顶的分辨率画进这张（尺寸、贴图、放大到窗口用的绑定）；与窗口一样大时直接画进 output
    pub(super) forest_out: Option<((u32, u32), Target, wgpu::BindGroup)>,
    /// 别的场景的合成按封顶的分辨率画进这张（见 COMPOSITE_PIXELS），同 forest_out
    pub(super) composite_out: Option<((u32, u32), Target, wgpu::BindGroup)>,
    /// 这一帧合成画多大（设备像素）：与窗口一样大时直接画进 output
    pub(super) composite_size: (u32, u32),
    /// 合成时另外写偏振（见 set_polar）与写进的那张（合成的尺寸）
    pub(super) polar: bool,
    pub(super) polar_out: Option<((u32, u32), Target)>,
    /// 这一帧的相机与光（森林要用）
    pub(super) frame: forest::Frame,
}

impl Sky {
    pub fn new(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> Self {
        Self::with_noise(device, queue, SkyNoise::generate())
    }

    /// 噪声已经算好（见 SkyNoise）
    pub fn with_noise(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, data: SkyNoise) -> Self {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky_uniform"),
            size: size_of::<Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let linear = wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, mipmap_filter: wgpu::MipmapFilterMode::Linear, ..Default::default() };
        let clamped = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("sky_clamp"), address_mode_u: wgpu::AddressMode::ClampToEdge, address_mode_v: wgpu::AddressMode::ClampToEdge, ..linear.clone() });
        let wrapped = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("sky_wrap"), address_mode_u: wgpu::AddressMode::Repeat, address_mode_v: wgpu::AddressMode::Repeat, address_mode_w: wgpu::AddressMode::Repeat, ..linear });
        let shared = Shared { uniform, clamped, wrapped };

        let passes = Hot::new(device, || Passes::new(device));

        let sky_layout = world_layout(device);
        let page_pipelines = Hot::new(device, || PagePipelines::new(device, &join(&[&COMMON, &ATMOSPHERE, &PROBE_READ, &RAIN, &TONEMAP, &PAGE]), &sky_layout));

        let transmittance = target(device, "sky_transmittance", TRANSMITTANCE_SIZE.0, TRANSMITTANCE_SIZE.1);
        let multi = target(device, "sky_multi", MULTI_SIZE, MULTI_SIZE);
        let skyview = target(device, "sky_view", SKYVIEW_SIZE.0, SKYVIEW_SIZE.1);
        let aurora = target(device, "sky_aurora", AURORA_SIZE, AURORA_SIZE);
        let probe = target_with(device, "sky_probe", PROBE_SIZE.0, PROBE_SIZE.1, wgpu::TextureUsages::COPY_DST);
        let probe_next = target(device, "sky_probe_next", PROBE_SIZE.0, PROBE_SIZE.1);
        let capture = target(device, "sky_capture", CAPTURE_SIZE.0, CAPTURE_SIZE.1);
        let sun_one = target_with(device, "sky_sun_one", 1, 1, wgpu::TextureUsages::COPY_DST);
        let sun_next = target(device, "sky_sun_next", 1, 1);

        let mips = data.noise;
        let noise_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sky_noise"),
            size: wgpu::Extent3d { width: noise::NOISE_SIZE, height: noise::NOISE_SIZE, depth_or_array_layers: 1 },
            mip_level_count: mips.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level, data) in mips.iter().enumerate() {
            let size = noise::NOISE_SIZE >> level;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &noise_texture, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * 4), rows_per_image: Some(size) },
                wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            );
        }
        let noise_view = noise_texture.create_view(&Default::default());
        let volume_data = data.volume;
        let volume_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sky_volume"),
            size: wgpu::Extent3d { width: noise::VOLUME_SIZE, height: noise::VOLUME_SIZE, depth_or_array_layers: noise::VOLUME_SIZE },
            mip_level_count: volume_data.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level, data) in volume_data.iter().enumerate() {
            let size = noise::VOLUME_SIZE >> level;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &volume_texture, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * 4), rows_per_image: Some(size) },
                wgpu::Extent3d { width: size, height: size, depth_or_array_layers: size },
            );
        }
        let volume_view = volume_texture.create_view(&Default::default());
        let drops = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sky_drops"),
            size: wgpu::Extent3d { width: crate::drops::BOW_ANGLES as u32, height: crate::drops::TABLE_ROWS as u32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &drops, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bytemuck::cast_slice(&data.drops),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(crate::drops::BOW_ANGLES as u32 * 8), rows_per_image: Some(crate::drops::TABLE_ROWS as u32) },
            wgpu::Extent3d { width: crate::drops::BOW_ANGLES as u32, height: crate::drops::TABLE_ROWS as u32, depth_or_array_layers: 1 },
        );
        let drops_view = drops.create_view(&Default::default());
        let halo_map = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sky_halos"),
            size: wgpu::Extent3d { width: crate::ice::HALO_AZ as u32, height: crate::ice::HALO_EL as u32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let halo_view = halo_map.create_view(&Default::default());
        let ridges = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sky_ridges"),
            size: wgpu::Extent3d { width: noise::RIDGE_SIZE, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let ridges_view = ridges.create_view(&Default::default());

        let multi_group = passes.multi.group(device, &shared, &[&transmittance.view]);
        let skyview_group = passes.skyview.group(device, &shared, &[&transmittance.view, &multi.view]);
        let aurora_group = passes.aurora.group(device, &shared, &[&noise_view]);
        let probe_group = passes.probe.group(device, &shared, &[&transmittance.view, &skyview.view, &capture.view, &probe.view]);
        let capture_group = passes.capture.group(device, &shared, &[&transmittance.view, &skyview.view, &noise_view, &aurora.view, &volume_view]);
        let sun_shade_group = passes.sun_shade.group(device, &shared, &[&transmittance.view, &skyview.view, &noise_view, &aurora.view, &sun_one.view, &volume_view]);

        Self {
            actor_look: Look { look: [1.0, 1.0, 0.0, 0.55, 1.0, 0.35], adapt: ACTOR_ADAPT, scene: [3.0, -2.5, 0.0, 0.0], saturation: 1.0 },
            actor_group: None,
            page_group: None,
            sky_layout,
            actor_pipelines: Mutex::new(Vec::new()),
            page_pipelines,
            page_version: 0,
            actor_mask: Mutex::new(None),
            device: device.clone(),
            queue: queue.clone(),
            shared,
            passes,
            sun_shade_group,
            sun_one,
            sun_next,
            clock_was: None,
            updates: 0,
            real_dt: None,
            scenes: 0,
            transmittance,
            multi,
            skyview,
            aurora,
            probe,
            probe_next,
            capture,
            capture_group,
            probe_age: 0.0,
            noise_view,
            drops,
            drops_view,
            halo_map,
            halo_view,
            baker: Default::default(),
            halo_shown: None,
            halo_ready: false,
            bending: None,
            volume_view,
            ridges,
            ridges_view,
            multi_group,
            skyview_group,
            aurora_group,
            probe_group,
            sized: None,
            scene_now: None,
            flip: 0,
            frames: 0,
            wind_was: None,
            last_slow: f32::NEG_INFINITY,
            light: Light::default(),
            light_radius: 0.0,
            forest: ForestSlot::Idle,
            forest_out: None,
            composite_out: None,
            composite_size: (1, 1),
            polar: false,
            polar_out: None,
            frame: forest::Frame { right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], forward: [0.0, 0.0, 1.0], tan_h: 1.0, tan_v: 1.0, shift: 0.0, light: [0.0, 1.0, 0.0], time: 0.0, speed: 1.0, size: (1, 1) },
        }
    }

    /// 有完整的画面可显示（换到森林时可能还是上一幕）
    pub fn ready(&self) -> bool {
        self.sized.is_some()
    }

    /// 所选的场景已经画出来了
    pub fn ready_for(&self, scene: Scene) -> bool {
        self.ready() && self.scene_now == Some(scene)
    }

    /// 最近一次 update 要的冰晶的晕与弧算好了（后台算，桌面上不到一秒；离屏截图等它）
    pub fn halos_ready(&self) -> bool {
        self.halo_ready
    }

    /// 合成结果：gamma 编码、不透明，尺寸为最近一次 update 给的尺寸
    pub fn view(&self) -> Option<&wgpu::TextureView> {
        self.sized.as_ref().map(|s| &s.output.view)
    }

    pub fn light(&self) -> Light {
        self.light
    }

    /// 人物受光的管线（按目标格式各一份）。actor.wgsl、actor_shape.wgsl 改了（热重载）就换一份新的，人物那边按指针认出来
    pub(crate) fn actor_pipelines(&self, format: wgpu::TextureFormat) -> Arc<ActorPipelines> {
        let make = || Arc::new(ActorPipelines::new(&self.device, &actor_source(), format, self.sky_layout.clone()));
        let mut all = self.actor_pipelines.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(p) = all.iter_mut().find(|p| p.format() == format) {
            p.refresh(&self.device, make);
            return Arc::clone(p);
        }
        let p = Hot::new(&self.device, make);
        let shared = Arc::clone(&p);
        all.push(p);
        shared
    }

    pub(crate) fn page_pipelines(&self) -> &PagePipelines {
        &self.page_pipelines
    }

    /// page_pipelines 换过几次（见 PageLight::pipeline）
    pub(crate) fn page_version(&self) -> u64 {
        self.page_version
    }

    /// 人物的样子（见 Preset::actor）
    pub(crate) fn actor_look(&self) -> Look {
        self.actor_look
    }

    pub(crate) fn actor_group(&self) -> Option<&wgpu::BindGroup> {
        self.actor_group.as_ref()
    }

    pub(crate) fn page_group(&self) -> Option<&wgpu::BindGroup> {
        self.page_group.as_ref()
    }

    /// 往人物的覆盖图里画（draw 里画）：frame 这一帧第一次画时先清掉，窗口尺寸变了重建
    pub(crate) fn mark_actor(&self, encoder: &mut wgpu::CommandEncoder, frame: u64, viewport: [u32; 2], draw: impl FnOnce(&mut wgpu::RenderPass<'_>)) {
        let mut mask = self.actor_mask.lock().unwrap_or_else(PoisonError::into_inner);
        let size = viewport.map(|v| v.max(1));
        if mask.as_ref().is_none_or(|m| m.size != size) {
            let view = self
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("actor_mask"),
                    size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: MASK,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            *mask = Some(ActorMask { size, view, frame: u64::MAX });
        }
        let mask = mask.as_mut().expect("刚建好");
        let load = if mask.frame == frame { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) };
        mask.frame = frame;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("actor_mask"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &mask.view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        draw(&mut pass);
    }

    /// 这一帧人物的覆盖图（这一帧没有人物时为 None）
    pub(crate) fn actor_mask(&self, frame: u64, viewport: [u32; 2]) -> Option<wgpu::TextureView> {
        let mask = self.actor_mask.lock().unwrap_or_else(PoisonError::into_inner);
        mask.as_ref().filter(|m| m.frame == frame && m.size == viewport.map(|v| v.max(1))).map(|m| m.view.clone())
    }

    /// 合成时是否另外算偏振（偏振玻璃透过它看天空）。关着时合成与原来逐位一样、也不多花一点时间
    pub fn set_polar(&mut self, on: bool) {
        self.polar = on;
        if !on {
            self.polar_out = None;
        }
    }

    /// 最近一次合成的偏振（与 view 对齐、合成的分辨率）：r、g 为屏幕坐标里的 q、u（Q 沿横轴为正，U 沿右上 45° 为正），
    /// b 为色调映射的局部斜率（见 composite.wgsl 的 fs_composite_polar）。没开、森林里没有
    pub fn polar_view(&self) -> Option<&wgpu::TextureView> {
        self.polar_out.as_ref().filter(|_| self.polar && self.scene_now != Some(Scene::Forest)).map(|(_, t)| &t.view)
    }

    /// 合成结果的纹理（读回、拷贝用）
    pub fn output_texture(&self) -> Option<&wgpu::Texture> {
        self.sized.as_ref().map(|s| &s.output.texture)
    }
}
