//! 常量：离屏纹理的尺寸、调参（每个值的来历写在旁边）、着色器源码。

use silky_shader::{wgsl, Wgsl};

pub(crate) const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub(super) const TRANSMITTANCE_SIZE: (u32, u32) = (256, 64);
pub(super) const MULTI_SIZE: u32 = 32;
pub(super) const SKYVIEW_SIZE: (u32, u32) = (224, 128);
pub(super) const AURORA_SIZE: u32 = 768;
pub(super) const PROBE_SIZE: (u32, u32) = (24, 12);
/// 探针的来源：整片天（含云）的经纬度图（scene.wgsl 的 fs_capture）
pub(super) const CAPTURE_SIZE: (u32, u32) = (64, 32);
/// 探针往新值平滑的时间常数（真实秒）
pub(super) const PROBE_TAU: f32 = 0.6;
/// 低分辨率天空层的像素数上限。手机上减半：晴天、晚霞的一次更新里它占一半上下，云本来就是软的，
/// 按三倍像素密度的屏幕看不出差别（1344×2992 上晴天 1.36 → 0.98 ms）
pub(super) const SCENE_PIXELS: f32 = if LIGHT { 550_000.0 } else { 1_100_000.0 };
/// 森林最多按这么多像素画，再放大到窗口（见 fs_upscale）。原先按窗口满分辨率画：4K 窗口八百多万像素，
/// 手机 1344×2992 四百万，核显、手机上一帧三五十毫秒，滚动、水波纹都跟着卡。再乘上 SkyInput::detail
pub(super) const FOREST_PIXELS: f32 = if LIGHT { 1_000_000.0 } else { 2_600_000.0 };
/// 别的场景的全分辨率合成（composite.wgsl）最多按这么多像素画，再放大到窗口（fs_upscale）。合成的开销与像素数成正比
/// （RTX 2060 上雨天 1080p 1.1 ms、手机的 1344×2992 2.0 ms、4K 3.4 ms），手机上三四百万像素每 32 ms 画一遍，
/// 显卡慢的机型一次十几毫秒，赶上它的那一帧就掉了。桌面上不封顶，只按 SkyInput::detail 降（显卡跟不上时）。
/// 手机屏幕的像素密度是逻辑像素的三倍上下，按一百五十万像素画再放大也比逻辑分辨率细得多
pub(super) const COMPOSITE_PIXELS: f32 = if LIGHT { 1_500_000.0 } else { f32::MAX };
/// 内部分辨率是窗口的这么多倍以上就不放大了：放大那一遍按窗口满分辨率写，省下的合成抵不过它
pub(super) const UPSCALE_BELOW: f32 = 0.9;
/// 有云的场景每帧只重算这么多分之一的像素（scene.wgsl）
pub(super) const CLOUD_PHASES: u32 = 64;
/// 时钟比这快时云重算得更勤
pub(super) const FAST_CLOUDS: f32 = 1.5;
/// 一帧之内风带走的距离超过它（km）就当时钟跳了，不重投影
pub(super) const MAX_MOTION_KM: f32 = 2.0;
/// 云的三维噪声的绑定号
pub(super) const VOLUME_SLOT: u32 = 12;
/// 竖直半视场（度）。相机抬头的角度按场景定（Preset::pitch）
pub(super) const HALF_FOV: f32 = 26.0;
/// 探针、极光图、天空视图更新的间隔（秒）
pub(super) const PROBE_EVERY: f32 = 0.09;

pub(crate) static COMMON: Wgsl = wgsl!("src/shaders/common.wgsl");
pub(crate) static ATMOSPHERE: Wgsl = wgsl!("src/shaders/atmosphere.wgsl");
pub(super) static LUTS: Wgsl = wgsl!("src/shaders/luts.wgsl");
pub(super) static SCENE: Wgsl = wgsl!("src/shaders/scene.wgsl");
pub(super) static AURORA_COMMON: Wgsl = wgsl!("src/shaders/aurora_common.wgsl");
pub(super) static AURORA: Wgsl = wgsl!("src/shaders/aurora.wgsl");
pub(super) static PROBE: Wgsl = wgsl!("src/shaders/probe.wgsl");
pub(crate) static PROBE_READ: Wgsl = wgsl!("src/shaders/probe_read.wgsl");
pub(super) static COMPOSITE: Wgsl = wgsl!("src/shaders/composite.wgsl");
pub(super) static OPTICS: Wgsl = wgsl!("src/shaders/optics.wgsl");
pub(crate) static TONEMAP: Wgsl = wgsl!("src/shaders/tonemap.wgsl");
pub(super) static RAIN: Wgsl = wgsl!("src/shaders/rain.wgsl");
pub(super) static ACTOR: Wgsl = wgsl!("src/shaders/actor.wgsl");
pub(super) static PAGE: Wgsl = wgsl!("src/shaders/page.wgsl");
pub(super) static ENV: Wgsl = wgsl!("src/shaders/env.wgsl");
/// 人物用的环境：最细一级是窗口的几分之一、一共几级（见 Env）
pub(super) const ENV_DIV: u32 = 8;
pub(super) const ENV_LEVELS: u32 = 4;

pub(crate) const MASK: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// 手机：树少一些、影子图小一些
pub(super) const LIGHT: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// 天空底下的人物往照明的颜色适应多少（actor.wgsl 的 extra.x）：与背景同一台相机，背景不做白平衡。
/// 0.15 时夕阳的光（红是亮度的两倍多、蓝不到三成）几乎原样照在人身上，整个人橙红；0.6 又被“校正”成冷灰粉，像贴上去的。
/// 眼睛对着暖光会适应掉一大半，取三成五：夕阳下还是暖的，皮肤、衣服本来的颜色认得出
pub(super) const ACTOR_ADAPT: f32 = 0.35;
/// 人物身上光的颜色的饱和度跟背景的 grade.w 走多少：背景的 AgX 本身会褪色，加饱和有一部分是抵它的；人物不过 AgX，
/// 跟多了光的颜色比背景还艳（夕阳 grade.w 1.5，原来按 0.6 跟，光的饱和度再乘 1.3）
pub(super) const ACTOR_SATURATION: f32 = 0.25;
