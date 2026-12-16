//! Renderer 的状态：字段与构造、尺寸变化、转换表与着色器的重载。

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use silky_shader::{wgsl, Hot, Wgsl};

use crate::sway::NodeGpu;
use super::blur::BlurRenderer;
use super::damage::Painted;
use super::flat::FlatCache;
use super::paths::PathCache;

use super::*;

pub(crate) struct Renderer {
    pub(super) exposure: Option<Box<super::exposure::Exposure>>,
    pub(super) gpu: Rc<GpuContext>,
    /// 离屏的渲染器（没有窗口）没有表面
    pub(super) surface: Option<wgpu::Surface<'static>>,
    /// 离屏的渲染器画到的图（尺寸跟着 config）
    pub(super) offscreen: Option<wgpu::Texture>,
    pub(super) config: wgpu::SurfaceConfiguration,
    /// 交换链支持的呈现方式、平台是否偏好 Mailbox：帧率上限一改就按它们换呈现方式（见 frame_limit.rs）
    pub(super) present_modes: Vec<wgpu::PresentMode>,
    pub(super) mailbox: bool,
    /// 平时的呈现方式，与透出窗口背后时用的（设备支持时）
    pub(super) opaque_alpha: wgpu::CompositeAlphaMode,
    pub(super) premultiplied_alpha: Option<wgpu::CompositeAlphaMode>,
    pub(super) copyable: bool,
    /// 主渲染的目标格式：有浮点目标时是它的格式，否则就是交换链的格式
    pub(super) render_format: wgpu::TextureFormat,
    /// 把浮点目标抖动后贴进交换链（只有浮点目标时才有）
    pub(super) present: Option<Hot<Present>>,
    pub(super) _target: Option<Arc<dyn WindowTarget>>,
    pub(super) globals_buf: wgpu::Buffer,
    /// 各层动画此刻的值（见 motion.rs），与 globals 绑在一起
    pub(super) nodes_buf: wgpu::Buffer,
    /// 上一次写进 nodes_buf 的：没变就不再写
    pub(super) nodes_written: Vec<NodeGpu>,
    pub(super) globals_group: wgpu::BindGroup,
    pub(super) globals_layout: wgpu::BindGroupLayout,
    pub(super) atlas_layout: wgpu::BindGroupLayout,
    pub(super) aux_layout: wgpu::BindGroupLayout,
    pub(super) pipeline: Hot<wgpu::RenderPipeline>,
    /// 平表界面的各张表与图元（见 flat.rs）
    pub(super) flats: FlatCache,
    /// 路径的覆盖率贴图（见 paths.rs）
    pub(super) paths: PathCache,
    pub(super) sampler: wgpu::Sampler,
    pub(super) mono: GpuPage,
    pub(super) color: GpuPage,
    pub(super) atlas_staging: Option<wgpu::Buffer>,
    pub(super) atlas_staging_bytes: Vec<u8>,
    pub(super) scratch_flat_ranges: Vec<std::ops::Range<u32>>,
    pub(super) atlas_group: wgpu::BindGroup,
    pub(super) dummy_group: wgpu::BindGroup,
    pub(super) images: HashMap<u64, ImageTex>,
    pub(super) instances: Option<wgpu::Buffer>,
    pub(super) blur: Hot<BlurRenderer>,
    pub(super) backdrop: ScratchTextures<2>,
    pub(super) uniforms: FrameUniforms,
    /// globals 是按这个视口写的：内容只随视口变，不必每帧写一遍
    pub(super) globals_for: [u32; 2],
    /// 提前画好、还没呈现的一帧（见 present_ahead）。重新配置交换链之前要先放掉
    pub(super) ahead: Option<FrameImage>,
    /// 空闲时放掉过实例缓冲与路径贴图：重放的帧（见 draw）也要重新写一遍
    pub(super) trimmed: bool,
    /// 显卡执行一帧的耗时（只在开着帧耗时统计时有，见 profile.rs）
    pub(super) timer: Option<profile::GpuTimer>,
    /// 画过几帧（见 PrepareContext::frame）
    pub(super) frame: u64,
    /// 这一帧的时刻（见 PrimitiveInfo::elapsed）
    pub(super) now: Instant,
    /// 浮点目标里现在是什么：只重画与它不一样的地方（见 damage.rs）
    pub(super) painted: Painted,
    /// 上一帧的字形贴图集、着色器是第几版，有几批图片还没传上去：变了就整个重画
    pub(super) stamps: (u64, u64, usize),
}

pub(super) static SHADERS: Wgsl = wgsl!("src/renderer/shaders.wgsl");
pub(super) static PRESENT: Wgsl = wgsl!("src/renderer/present.wgsl");

impl Renderer {
    /// target 为 None 时离屏渲染（见 platform/headless.rs）
    pub(crate) fn new(gpu: &mut Option<Rc<GpuContext>>, target: Option<Arc<dyn WindowTarget>>, size: [u32; 2], backends: wgpu::Backends, mailbox: bool) -> Result<Self> {
        let (surface, gpu) = match (gpu, &target) {
            (Some(g), Some(t)) => (Some(surface_on(&g.instance, t)?), g.clone()),
            (Some(g), None) => (None, g.clone()),
            (slot, Some(t)) => {
                let (surface, context) = connect(t, backends)?;
                (Some(surface), slot.insert(Rc::new(context)).clone())
            }
            (slot, None) => (None, slot.insert(Rc::new(connect_offscreen(backends)?)).clone()),
        };
        let device = &gpu.device;
        let caps = match &surface {
            Some(s) => s.get_capabilities(&gpu.adapter),
            None => wgpu::SurfaceCapabilities {
                formats: vec![wgpu::TextureFormat::Bgra8Unorm],
                alpha_modes: vec![wgpu::CompositeAlphaMode::Opaque, wgpu::CompositeAlphaMode::PreMultiplied],
                present_modes: vec![wgpu::PresentMode::Fifo],
                usages: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                ..Default::default()
            },
        };
        let format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm]
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .or_else(|| caps.formats.iter().copied().find(|f| !f.has_srgb_suffix()))
            .or_else(|| caps.formats.first().copied())
            .context("绘制表面没有可用的格式")?;
        let alpha_mode = [wgpu::CompositeAlphaMode::Opaque, wgpu::CompositeAlphaMode::Inherit]
            .into_iter()
            .find(|m| caps.alpha_modes.contains(m))
            .unwrap_or(caps.alpha_modes[0]);
        let premultiplied_alpha = caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied).then_some(wgpu::CompositeAlphaMode::PreMultiplied);
        let float_target = float_target_supported(&gpu.adapter);
        let render_format = if float_target { FLOAT_TARGET } else { format };
        let surface_copyable = caps.usages.contains(wgpu::TextureUsages::COPY_SRC);
        // 背景拷贝读的是主渲染的目标：浮点目标总能拷贝
        let copyable = float_target || surface_copyable;
        custom::note_target_copyable(copyable);
        let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        if surface_copyable {
            usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let config = wgpu::SurfaceConfiguration {
            usage,
            format,
            width: size[0].max(1),
            height: size[1].max(1),
            present_mode: present_mode(&caps.present_modes, mailbox, crate::frame_limit::free_running()),
            desired_maximum_frame_latency: 2,
            alpha_mode,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: vec![],
        };
        if let Some(s) = &surface {
            s.configure(device, &config);
        }

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Globals>() as u64),
                    },
                    count: None,
                },
                // 各层动画的值：uniform 数组，GL / 手机上顶点着色器读不了存储缓冲
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(NODES_BYTES),
                    },
                    count: None,
                },
            ],
        });
        let tex_entry = |binding: u32, filterable: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("atlas_layout"),
            entries: &[
                tex_entry(0, true),
                tex_entry(1, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let aux_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("aux_layout"), entries: &[tex_entry(0, true)] });
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let nodes_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motion_nodes"),
            size: NODES_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // 第 0 层（不动的根）：没有动画的帧只读它
        gpu.queue.write_buffer(&nodes_buf, 0, bytemuck::bytes_of(&NodeGpu::ROOT));
        let globals_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals_group"),
            layout: &globals_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: nodes_buf.as_entire_binding() },
            ],
        });
        let main_pipeline = || Hot::new(device, || main_pipeline(device, [&globals_layout, &atlas_layout, &aux_layout], render_format));

        let flat_cache = || FlatCache::new(device, [&globals_layout, &atlas_layout, &aux_layout], render_format);

        let path_format = gpu.path_format;
        let adapter = &gpu.adapter;
        let path_cache = || PathCache::new(device, adapter, path_format);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mono = page_texture(device, crate::atlas::MONO_INITIAL, wgpu::TextureFormat::R8Unorm, "mono_atlas");
        let color = page_texture(device, crate::atlas::COLOR_INITIAL, wgpu::TextureFormat::Rgba8Unorm, "color_atlas");
        let atlas_group = Self::atlas_group(device, &atlas_layout, &mono, &color, &sampler);
        let dummy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dummy_aux"),
            layout: &aux_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&dummy.create_view(&Default::default())) }],
        });
        let scratch_format = gpu.scratch_format;
        custom::run_device_ready(device, &gpu.queue, render_format, scratch_format);
        let ((pipeline, (paths, flats)), (blur, present)) = both(
            || both(main_pipeline, || both(path_cache, flat_cache)),
            || both(|| Hot::new(device, || BlurRenderer::new(device, scratch_format, render_format, &globals_layout)), || float_target.then(|| Hot::new(device, || Present::new(device, format)))),
        );
        Ok(Self {
            exposure: None,
            present_modes: caps.present_modes.clone(),
            mailbox,
            gpu: gpu.clone(),
            surface,
            offscreen: None,
            config,
            opaque_alpha: alpha_mode,
            premultiplied_alpha,
            copyable,
            render_format,
            present,
            _target: target,
            globals_buf,
            nodes_buf,
            nodes_written: vec![NodeGpu::ROOT],
            globals_group,
            globals_layout,
            atlas_layout,
            aux_layout,
            pipeline,
            flats,
            paths,
            sampler,
            mono,
            color,
            atlas_staging: None,
            atlas_staging_bytes: Vec::new(),
            scratch_flat_ranges: Vec::new(),
            atlas_group,
            dummy_group,
            images: HashMap::new(),
            instances: None,
            blur,
            backdrop: ScratchTextures::default(),
            uniforms: FrameUniforms::new(device, &gpu.queue),
            globals_for: [0, 0],
            ahead: None,
            trimmed: false,
            timer: profile::GpuTimer::new(device, &gpu.queue),
            frame: 0,
            painted: Painted::default(),
            stamps: (0, 0, 0),
            now: Instant::now(),
        })
    }

    pub(super) fn atlas_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, mono: &GpuPage, color: &GpuPage, sampler: &wgpu::Sampler) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atlas_group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&mono.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&color.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    }

    pub(crate) fn resize(&mut self, size: [u32; 2]) -> bool {
        let (w, h) = (size[0].max(1), size[1].max(1));
        // 帧率上限改了：换呈现方式（与尺寸一样要重新配置交换链）
        let mode = present_mode(&self.present_modes, self.mailbox, crate::frame_limit::free_running());
        if (w, h) != (self.config.width, self.config.height) || mode != self.config.present_mode {
            self.config.width = w;
            self.config.height = h;
            self.config.present_mode = mode;
            // 尺寸变了窗口总要重画，提前画好的旧尺寸的那一帧不要了
            self.ahead = None;
            self.configure();
            return true;
        }
        false
    }

    /// 窗口空闲了：放掉下一帧用的时候能重建的贴图与缓冲。下一帧整个重画就是了：
    /// 抽屉虚化过的窗口里，背景拷贝、模糊的中间结果、浮点目标加起来有窗口像素数的好几倍乘 8 字节
    pub(crate) fn trim(&mut self) {
        self.backdrop.clear();
        if let Some(e) = &mut self.exposure { e.gpu = None; }
        self.paths.trim();
        self.flats.trim();
        self.instances = None;
        self.trimmed = true;
        self.blur.trim();
        self.evict_images(Instant::now());
        if let Some(p) = &mut self.present {
            (p.target, p.saved) = (None, None);
        }
        self.painted.forget();
        custom::run_idle_trim();
        // 放掉的资源要等设备下一次清点已完成的提交才真正释放，而空闲时不再有提交
        let _ = self.gpu.device.poll(wgpu::PollType::Poll);
    }

    /// 此刻是不是按预乘 alpha 呈现、窗口背后透得出来。Windows 上 DX12 的窗口交换链、Vulkan 与 GL 都只能不透明呈现
    pub(crate) fn is_transparent(&self) -> bool {
        self.premultiplied_alpha == Some(self.config.alpha_mode)
    }

    /// 窗口背后是否透出来。只在需要时才换成预乘 alpha，平时的呈现路径不变
    pub(crate) fn set_transparent(&mut self, on: bool) {
        let mode = if on { self.premultiplied_alpha.unwrap_or(self.opaque_alpha) } else { self.opaque_alpha };
        if self.config.alpha_mode != mode {
            self.config.alpha_mode = mode;
            self.ahead = None;
            self.configure();
        }
    }

    /// 着色器源码改了（热重载，见 silky_shader）：换上新管线
    pub(super) fn refresh_shaders(&mut self) {
        let device = &self.gpu.device;
        self.pipeline.refresh(device, || main_pipeline(device, [&self.globals_layout, &self.atlas_layout, &self.aux_layout], self.render_format));
        self.flats.refresh(device, [&self.globals_layout, &self.atlas_layout, &self.aux_layout], self.render_format);
        self.paths.refresh(device);
        self.blur.refresh(device, || BlurRenderer::new(device, self.gpu.scratch_format, self.render_format, &self.globals_layout));
        if let Some(p) = &mut self.present {
            p.refresh(device, || Present::new(device, self.config.format));
        }
    }
}
