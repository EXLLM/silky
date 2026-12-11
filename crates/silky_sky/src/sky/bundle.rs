//! 一整套通道与它们共用的资源：共享的采样器与纹理、环境、林子的槽、按尺寸建的 Passes。

use silky_shader::join;

use crate::forest::{self, Forest};

use super::*;

pub(super) struct Shared {
    pub(super) uniform: wgpu::Buffer,
    pub(super) clamped: wgpu::Sampler,
    pub(super) wrapped: wgpu::Sampler,
}

/// 人物用的环境（actor.wgsl 的 env_t）：背景的线性辐亮度（曝光之前、不含光盘和镜头眩光），窗口的 1/ENV_DIV，往下每级缩小一半。
/// 粗糙的表面反射、透过薄处的背景按模糊的那几级取
pub(super) struct Env {
    /// 所有级（人物读）
    pub(super) all: wgpu::TextureView,
    /// 每一级单独的视图：写这一级、缩小时读上一级
    pub(super) levels: Vec<wgpu::TextureView>,
    /// 缩小那一遍：读第 i 级、写第 i + 1 级
    pub(super) down_groups: Vec<wgpu::BindGroup>,
    /// 人物那个平面上照得到太阳的比例，与第 0 级同尺寸（森林写；天空各幕用 1×1 的 sun_one）
    pub(super) sun_map: Target,
}

/// 人物的覆盖图：窗口大小的一张，人物准备贴图时把自己的 alpha 按最大值画进来，每帧第一次画时清掉。
/// 页面光影（light.rs）原来只靠“画面和天空差多少”判断哪里盖着东西：人物按这一幕的光照亮以后颜色和身后的背景很接近（本来就该这样），
/// 脸上恰好和身后的林子一个颜色的地方被当成天空，叠上光束和投影，是一块块灰斑
pub(super) struct ActorMask {
    pub(super) size: [u32; 2],
    pub(super) view: wgpu::TextureView,
    /// 最近一次画进来的是哪一帧
    pub(super) frame: u64,
}

/// 按窗口尺寸建的那些
pub(super) struct Sized {
    pub(super) size: (u32, u32),
    pub(super) scene: [Target; 2],
    pub(super) output: Target,
    pub(super) scene_groups: [wgpu::BindGroup; 2],
    pub(super) composite_groups: [wgpu::BindGroup; 2],
    /// 人物用的环境第 0 级（与合成读同样的东西）
    pub(super) env_groups: [wgpu::BindGroup; 2],
    pub(super) env: Env,
}

/// 森林那一幕：第一次用到时才在后台准备（贴图解码、几何、管线），准备好之前输出一张深色
pub(super) enum ForestSlot {
    Idle,
    Loading(std::sync::mpsc::Receiver<Loaded>),
    Ready(Box<Forest>, wgpu::BindGroup),
    /// 后台线程起不来：一直是深色
    Failed,
}

/// 后台线程交回来的：桌面上连管线都建好了；手机上 GL 的上下文只能在一个线程上用，只交回 CPU 上的部分
pub(super) enum Loaded {
    Cpu(Box<forest::Cpu>),
    Forest(Box<Forest>),
}

/// 天空的各个通道
pub(super) struct Passes {
    pub(super) transmittance: Pass,
    pub(super) multi: Pass,
    pub(super) skyview: Pass,
    pub(super) aurora: Pass,
    pub(super) probe: Pass,
    pub(super) capture: Pass,
    pub(super) scene: Pass,
    pub(super) composite: Pass,
    /// 同 composite，另外写偏振（Sky::set_polar 开着时用）
    pub(super) composite_polar: Pass,
    pub(super) env: Pass,
    pub(super) env_down: Pass,
    pub(super) sun_shade: Pass,
    pub(super) upscale: Pass,
}

impl Passes {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let luts = join(&[&COMMON, &ATMOSPHERE, &LUTS]);
        let scene = join(&[&COMMON, &ATMOSPHERE, &AURORA_COMMON, &SCENE]);
        let composite = join(&[&COMMON, &ATMOSPHERE, &PROBE_READ, &RAIN, &TONEMAP, &COMPOSITE, &OPTICS]);
        let composite_pass = Pass::new(device, "sky_composite", &composite, "fs_composite", &[3, 5, 6, 9, 10, 11, 14, 16, 17]);
        let composite_polar = composite_pass.variant(device, "sky_composite_polar", &composite, "fs_composite_polar", &[HDR, HDR]);
        Self {
            composite_polar,
            transmittance: Pass::new(device, "sky_transmittance", &luts, "fs_transmittance", &[]),
            multi: Pass::new(device, "sky_multi", &luts, "fs_multi", &[3]),
            skyview: Pass::new(device, "sky_view", &luts, "fs_skyview", &[3, 4]),
            aurora: Pass::new(device, "sky_aurora", &join(&[&COMMON, &AURORA_COMMON, &AURORA]), "fs_aurora", &[6]),
            probe: Pass::new(device, "sky_probe", &join(&[&COMMON, &ATMOSPHERE, &PROBE]), "fs_probe", &[3, 5, 8, 9]),
            capture: Pass::new(device, "sky_capture", &scene, "fs_capture", &[3, 5, 6, 7, VOLUME_SLOT]),
            scene: Pass::new(device, "sky_scene", &scene, "fs_scene", &[3, 5, 6, 7, 8, VOLUME_SLOT]),
            composite: composite_pass,
            env: Pass::new(device, "sky_env", &composite, "fs_env", &[3, 5, 6, 9, 10, 11, 14, 16, 17]),
            env_down: Pass::new(device, "sky_env_down", &join(&[&COMMON, &ENV]), "fs_env_down", &[15]),
            sun_shade: Pass::new(device, "sky_sun_shade", &scene, "fs_sun_shade", &[3, 5, 6, 7, 8, VOLUME_SLOT]),
            upscale: Pass::new(device, "sky_upscale", &join(&[&COMMON, &ENV]), "fs_upscale", &[15]),
        }
    }
}
