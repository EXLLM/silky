//! 给天空的输入、给人物与页面的光、噪声贴图：SkyInput、Light、OpticsMask、SkyNoise。

use crate::noise;
use crate::preset::Scene;

/// 大气光学现象，一项一个开关（设置里逐项开关）：关掉的那一项不画。冰晶的样子（ice）也在设置里调
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpticsMask {
    /// 22° 晕
    pub halo22: bool,
    /// 46° 晕
    pub halo46: bool,
    /// 上下切弧与外接晕
    pub arcs: bool,
    /// 幻日
    pub sundog: bool,
    /// 幻日环
    pub sundog_ring: bool,
    /// 环天顶弧
    pub zenith_arc: bool,
    /// 环地平弧
    pub horizon_arc: bool,
    /// 云上虹彩
    pub iridescence: bool,
    /// 曙暮光线
    pub twilight_rays: bool,
    /// 夜光云
    pub noctilucent: bool,
    /// 夜里贴地平线的余晖
    pub afterglow: bool,
    /// 帕里弧
    pub parry: bool,
    /// 华（月或日周围薄云里的彩环）
    pub corona: bool,
    /// 光柱（太阳贴着地平线时，片晶反射出的一道竖直的光）
    pub pillar: bool,
    /// 彩虹（主虹、副虹、附属虹与中间的暗带）
    pub rainbow: bool,
    /// 地影与金星带
    pub earth_shadow: bool,
    /// 下蜃景（海面上的海市蜃楼：地平线附近倒过来的天、岛和落日）
    pub mirage: bool,
    /// 120° 幻日（片晶里在两个柱面上反射，落在幻日环上离太阳 120° 的地方）
    pub sundog120: bool,
    /// 上下侧弧（柱晶的 90° 棱镜：底面进、柱面出，在 46° 晕附近）
    pub lateral: bool,
    pub ice: IceTune,
}

/// 卷云里冰晶的样子（ice.rs，改了在后台重算，不到一秒）。
/// amount 依次为随机取向的、片晶、柱晶、帕里取向的柱晶、光柱的大片晶各是这一幕原本的几倍；这一幕原本没有的，过了 1 才加进来，2 为常见的量。
/// 片晶、柱晶的高与对边宽之比，几种冰晶的轴偏离应有方向的标准差（度）、帕里取向绕轴转偏多少（度）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IceTune {
    pub amount: [f32; 5],
    pub plate_ratio: f32,
    pub plate_tilt: f32,
    pub column_ratio: f32,
    pub column_tilt: f32,
    pub parry_spin: f32,
    pub pillar_tilt: f32,
}

impl Default for IceTune {
    fn default() -> Self {
        Self { amount: [1.0; 5], plate_ratio: 0.5, plate_tilt: 0.8, column_ratio: 2.0, column_tilt: 0.8, parry_spin: 1.5, pillar_tilt: 3.0 }
    }
}

impl Default for OpticsMask {
    fn default() -> Self {
        Self {
            halo22: true,
            halo46: true,
            arcs: true,
            sundog: true,
            sundog_ring: true,
            zenith_arc: true,
            horizon_arc: true,
            iridescence: true,
            twilight_rays: true,
            noctilucent: true,
            afterglow: true,
            parry: true,
            corona: true,
            pillar: true,
            rainbow: true,
            earth_shadow: true,
            mirage: true,
            sundog120: true,
            lateral: true,
            ice: IceTune::default(),
        }
    }
}

/// 一次更新的输入
#[derive(Clone, Copy, Debug)]
pub struct SkyInput {
    pub scene: Scene,
    /// 合成结果的尺寸（设备像素）
    pub width: u32,
    pub height: u32,
    /// 场景时钟（秒）
    pub time: f32,
    /// 时钟走得多快（1 为原速）
    pub speed: f32,
    /// 画得多细（0.3..1）：显卡跟不上时调低，森林、别的场景的合成的内部分辨率按它的比例缩小（见 FOREST_PIXELS、COMPOSITE_PIXELS）
    pub detail: f32,
    /// 画哪些大气光学现象（晕、幻日、虹彩、曙暮光线、夜光云……）：关掉的那一项强度记为 0
    pub optics: OpticsMask,
}

/// 这一刻的光（页面光影用）
#[derive(Clone, Copy, Debug, Default)]
pub struct Light {
    /// 相机坐标里指向光源（x 右、y 上、z 朝向观众）
    pub camera: [f32; 3],
    /// 光束、边缘高光的颜色（显示空间）
    pub color: [f32; 3],
    /// 盖在页面上的环境色（亮度归一）与它的浓度
    pub tint: [f32; 4],
    /// 光源的屏幕位置（窗口的 0..1，可以在窗口外）；相机身后时为 None
    pub screen: Option<[f32; 2]>,
    /// 光束、投影的强度
    pub rays: f32,
    pub shadow: f32,
    /// 雨的强度
    pub rain: f32,
}

/// 着色器用的噪声贴图（见 noise.rs）与彩虹、华的表（见 drops.rs、corona.rs）：在 CPU 上算，桌面上一百多毫秒，手机上更久。可以先在别的线程算好再交给 [`Sky::with_noise`]：
/// 手机上 GL 的上下文只能在一个线程上用，Sky 只能在渲染线程上建，噪声不必跟着在那里算、卡住一帧
pub struct SkyNoise {
    pub(super) noise: Vec<Vec<u8>>,
    pub(super) volume: Vec<Vec<u8>>,
    pub(super) drops: Vec<u16>,
}

impl SkyNoise {
    pub fn generate() -> Self {
        Self { noise: noise::noise_mips(), volume: noise::volume_mips(), drops: crate::drops::rainbow_bits() }
    }
}
