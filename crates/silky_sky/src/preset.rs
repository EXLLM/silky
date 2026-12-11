//! 各个场景的参数。太阳的位置按屏幕给（窗口窄的时候也要在画面里），其余都是物理量

use crate::noise::RidgeLayer;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scene {
    /// 夏天的海，太阳很高：卷云里有环地平弧和 46° 晕的碎片
    Clear,
    Rain,
    /// 海上日落：卷云里淡淡的幻日、22° 晕和上切弧，太阳近旁薄云上的虹彩，曙暮光线
    Sunset,
    /// 夏夜的高山湖：银河，地平线下的太阳留下的余晖和夜光云，气辉
    Stars,
    Aurora,
    /// 晨雾里的云杉林：三维的林子，阳光从树干之间穿过雾，一道道光柱（见 forest.rs）
    Forest,
    /// 雨后的海：太阳低低地在身后，对面一片阵雨挂下来，雨幕里主虹、副虹、附属虹和中间的暗带，背着太阳的天上反曙暮晖往对日点收拢
    AfterRain,
    /// 太阳刚落下，背着它看海：地平线上灰蓝的地影，上面一条粉色的金星带，反曙暮晖往对日点收拢
    Dusk,
}

impl Scene {
    pub const ALL: [Self; 8] = [Self::Clear, Self::Rain, Self::Sunset, Self::Stars, Self::Aurora, Self::Forest, Self::AfterRain, Self::Dusk];
}

/// 一个场景的全部参数
#[derive(Clone, Copy, Debug)]
pub(crate) struct Preset {
    /// 光源的高度角（度）与它慢慢摆动的幅度（度）、周期（秒）
    pub(crate) light_elevation: f32,
    pub(crate) light_swing: f32,
    pub(crate) swing_period: f32,
    /// 光源在屏幕上的横向位置（-1 左..1 右）；world 时是相对视线的方位（度），不随窗口宽窄变：
    /// 光源在相机身后的几幕，和树按太阳摆好的森林（见 woods::SUN_AZIMUTH）
    pub(crate) light_x: f32,
    pub(crate) world: bool,
    /// 相机抬头的角度（度）
    pub(crate) pitch: f32,
    /// 镜头往上平移多少（视场的正切）：相机不抬头、整个画面往上挪（建筑摄影的移轴镜头）。竖直的东西在画面里还是竖直的，
    /// 地平线落在画面中间以下。抬头的话左右两边的树干都往中间歪（三点透视），照片里的树干是笔直的
    pub(crate) shift: f32,
    /// 大气外的辐照度（太阳是 1 左右，月亮要低得多）
    pub(crate) light_color: [f32; 3],
    /// 光盘的亮度倍数、角半径（度）
    pub(crate) disc: f32,
    pub(crate) radius_deg: f32,
    /// 气溶胶的浓度（倍数）、标高（km）
    pub(crate) turbidity: f32,
    pub(crate) mie_height: f32,
    pub(crate) mie_g: f32,
    pub(crate) rayleigh_k: f32,
    pub(crate) ground: [f32; 3],
    pub(crate) clouds: [f32; 4],
    pub(crate) cirrus: [f32; 3],
    /// 低云的尺度（倍数）：高处的云要大一些，看上去才不碎
    pub(crate) cloud_scale: f32,
    /// 风速（km/s）：低云、卷云
    pub(crate) wind: [f32; 2],
    pub(crate) stars: f32,
    pub(crate) milky_way: f32,
    pub(crate) airglow: f32,
    pub(crate) aurora: f32,
    pub(crate) exposure: f32,
    pub(crate) grade: [f32; 3],
    pub(crate) saturation: f32,
    pub(crate) water: [f32; 4],
    /// 水自身的颜色（看进水里的那部分，乘天光）
    pub(crate) sea: [f32; 3],
    /// 相机离水面的高度（km）
    pub(crate) camera_km: f32,
    /// 雨的强度、云层挡掉多少直射光（0..1）、雨被风吹斜的程度
    pub(crate) rain: f32,
    pub(crate) overcast: f32,
    pub(crate) slant: f32,
    pub(crate) land: [f32; 4],
    pub(crate) rock: [f32; 4],
    pub(crate) haze: [f32; 4],
    pub(crate) ridges: [RidgeLayer; 4],
    pub(crate) ridge_seed: u32,
    /// 太阳方位上山谷压低的比例
    pub(crate) notch: f32,
    /// 这一帧新结果的权重：动得快的（极光）留得少
    pub(crate) blend: f32,
    /// 光束的强度（倍数）：只有太阳在画面里才有
    pub(crate) rays: f32,
    /// 页面上投影的强度
    pub(crate) shadow: f32,
    /// 光束、边缘高光的颜色（显示空间）
    pub(crate) page_light: [f32; 3],
    /// 盖在页面上的环境色与浓度
    pub(crate) page_tint: [f32; 4],
    /// 人物（actor.wgsl）：曝光（再乘的倍数）、天光有多开阔（森林里头顶大半是树冠）、四周的环境（这一帧背景的平均辐亮度）当面光源的比例
    /// （天空各幕的探针里已经有天和地面，是 0；林子里阴影处的光主要是四周被照透的暖色雾）、表面粗糙度（淋湿了更光滑）、
    /// 阳光透过薄处的倍数、光包裹的强度（轮廓外缘渗进身后背景的光，见 actor.wgsl）
    pub(crate) actor: [f32; 6],
    /// 人物（actor.wgsl 的 extra.y、scene）：反光板的光比（0 不补）、整体最暗与最亮几档（相对原画）、淋湿的程度
    pub(crate) actor_scene: [f32; 4],
    /// 半个竖直视场（度）
    pub(crate) fov: f32,
    pub(crate) optics: Optics,
}

/// 大气光学现象的强度（optics.wgsl），0 为没有。晕和弧只出现在卷云里，越厚越亮；华只出现在薄云里
#[derive(Clone, Copy, Debug)]
pub(crate) struct Optics {
    /// 卷云里的冰晶（ice.rs，光线追出来的晕与弧）有多少：随机取向的（22° 晕、46° 晕）、轴竖直的片晶（幻日、幻日环、环天顶弧、环地平弧）、
    /// 轴水平的柱晶（上下切弧、外接晕、上下侧弧）、帕里取向的柱晶（帕里弧）、晃得厉害的大片晶（光柱）。
    /// 随机取向的 1 份，22° 晕的峰值约为 1（与原来手画的一样）；有取向的冰晶把光聚得很紧，百分之一上下就有很亮的幻日、切弧
    pub(crate) ice: [f32; 5],
    /// 云上虹彩、曙暮光线、夜光云、夜里贴地平线的余晖
    pub(crate) glow: [f32; 4],
    /// 华：薄云里的水滴围着光源的彩环。强度（月亮时要放大很多倍，月光只有阳光的几百分之一）、水滴半径（微米，corona.rs 的表 1.5..20）
    pub(crate) corona: [f32; 2],
    /// 彩虹的强度、远处阵雨的雨幕有多浓（雨幕不跟着开关走）、雨滴的半径（毫米：越小虹越宽、越白，附属虹越开）
    pub(crate) bow: [f32; 3],
    /// 地影与金星带（太阳在地平线下、背着它看时）
    pub(crate) belt: f32,
    /// 夜里地平线下的太阳：方位（度，相对视线）、高度（度）。主光源是月亮时，夜光云和余晖按它算
    pub(crate) dusk: [f32; 2],
    /// 下蜃景（refraction.rs）：贴着海面的那层空气比标准大气暖多少（K）、这层多厚（米，按 e 指数往上淡掉）、贴地热空气抖动的幅度（度）。
    /// 0 K 时只有标准大气的折射（每一幕都有：落日压扁、抬高）
    pub(crate) mirage: [f32; 3],
}

const NO_OPTICS: Optics = Optics { ice: [0.0; 5], glow: [0.0; 4], corona: [0.0, 5.5], bow: [0.0, 0.0, 0.25], belt: 0.0, dusk: [0.0, -90.0], mirage: [0.0; 3] };

const fn layer(base: f32, amp: f32, freq: f32, gap: f32) -> RidgeLayer {
    RidgeLayer { base, amp, freq, gap }
}

impl Scene {
    pub(crate) fn preset(self) -> Preset {
        match self {
            // 夏天的海：深蓝的天、一朵朵积云，太阳在画面左上方外面，云边和海面都在发亮。
            // 太阳高过 58°，左边低处的卷云里一段彩色的环地平弧，上面 46° 晕的碎片
            Self::Clear => Preset {
                light_elevation: 42.0,
                light_swing: 0.0,
                swing_period: 1.0,
                light_x: -34.0,
                world: true,
                pitch: 12.0,
                shift: 0.0,
                light_color: [0.98, 1.0, 1.04],
                disc: 46.0,
                radius_deg: 0.3,
                turbidity: 0.42,
                mie_height: 1.2,
                mie_g: 0.8,
                rayleigh_k: 1.08,
                ground: [0.16, 0.2, 0.24],
                clouds: [0.5, 1.0, 3.4, 12.0],
                cirrus: [0.6, 9.5, 0.3],
                cloud_scale: 1.0,
                wind: [0.008, 0.03],
                stars: 0.0,
                milky_way: 0.0,
                airglow: 0.0,
                aurora: 0.0,
                exposure: 9.0,
                grade: [1.0, 1.0, 1.0],
                saturation: 1.5,
                water: [0.12, 1.0, 0.012, 0.0],
                sea: [0.016, 0.075, 0.13],
                camera_km: 0.03,
                rain: 0.0,
                overcast: 0.0,
                slant: 0.0,
                land: [0.6, 0.55, 0.42, 0.0],
                rock: [0.16, 0.22, 0.17, 2.0],
                haze: [0.2, 0.01, 110.0, 1.0],
                ridges: [layer(0.0, 0.0, 1.0, 0.9), layer(0.0, 0.0, 1.0, 0.9), layer(0.0, 0.0, 1.0, 0.9), layer(0.0, 0.0, 1.0, 0.9)],
                ridge_seed: 15,
                notch: 0.0,
                blend: 0.5,
                rays: 0.2,
                shadow: 0.15,
                page_light: [1.0, 0.97, 0.92],
                page_tint: [1.02, 1.0, 0.98, 0.3],
                actor: [1.0, 1.0, 0.0, 0.55, 1.0, 0.3],
                // 逆光（太阳在画面左上），反光板 3:1
                actor_scene: [3.0, -2.5, 0.0, 0.0],
                fov: 34.0,
                optics: Optics { ice: [3.0, 0.9, 0.0, 0.0, 0.0], ..NO_OPTICS },
            },
            // 烟雨里的山湖：云压到半山腰，水面上全是雨点。天光是灰的，没有方向，人物只剩上亮下暗
            Self::Rain => Preset {
                light_elevation: 62.0,
                light_swing: 0.0,
                swing_period: 1.0,
                light_x: 0.1,
                world: false,
                pitch: 12.0,
                shift: 0.0,
                light_color: [1.0, 1.0, 1.0],
                disc: 0.0,
                radius_deg: 0.3,
                turbidity: 8.0,
                mie_height: 1.8,
                mie_g: 0.5,
                rayleigh_k: 0.5,
                ground: [0.1, 0.11, 0.12],
                clouds: [1.25, 0.5, 3.0, 3.6],
                cirrus: [0.0, 9.0, 0.0],
                cloud_scale: 2.4,
                wind: [0.014, 0.0],
                stars: 0.0,
                milky_way: 0.0,
                airglow: 0.0,
                aurora: 0.0,
                exposure: 2.5,
                grade: [0.97, 0.99, 1.03],
                saturation: 0.9,
                water: [0.09, 11.0, 0.01, 0.0],
                sea: [0.012, 0.018, 0.02],
                camera_km: 0.004,
                rain: 1.0,
                overcast: 0.97,
                slant: 0.1,
                land: [0.3, 0.3, 0.3, 0.0],
                rock: [0.13, 0.16, 0.15, 2.0],
                haze: [0.7, 0.03, 16.0, 1.0],
                ridges: [layer(0.03, 0.09, 3.0, 0.0), layer(0.018, 0.08, 4.8, 0.0), layer(0.008, 0.06, 7.5, 0.1), layer(0.0, 0.04, 11.0, 0.4)],
                ridge_seed: 27,
                notch: 0.0,
                blend: 0.25,
                rays: 0.0,
                shadow: 0.08,
                page_light: [0.72, 0.8, 0.88],
                page_tint: [0.9, 0.95, 1.02, 0.5],
                actor: [1.0, 1.0, 0.0, 0.32, 1.0, 0.3],
                // 没有方向的光，不补；淋湿了
                actor_scene: [0.0, -2.0, 0.0, 1.0],
                fov: 26.0,
                optics: NO_OPTICS,
            },
            // 傍晚的海：海平线、零星的岛，气溶胶多，云底被烧红。
            // 冷空气吹过暖海面，贴着水有一层比上面暖 8 K 的空气（refraction.rs）：地平线下的视线被它往上弯，海平线附近一条倒过来的天，
            // 岛的脚浮起来、底下挂着倒影（相机 30 米高，倒像只有 0.15° 高，真实的大小）。
            // 太阳摆到最低时（中心真高度 −0.25°，折射把它抬在地平线上）下缘碰到蜃景线，和自己的倒影连成 Ω 形（伊特鲁里亚花瓶）
            // 卷云里 22° 晕和上切弧的碎片（两边的幻日多半藏在地平线上的云后面，云散开时才露出来），太阳近旁那片薄云上淡淡的虹彩，低空几道曙暮光线
            Self::Sunset => Preset {
                light_elevation: 1.5,
                light_swing: 1.75,
                swing_period: 1100.0,
                light_x: -0.42,
                world: false,
                pitch: 12.0,
                shift: 0.0,
                light_color: [1.0, 0.95, 0.86],
                disc: 46.0,
                radius_deg: 0.46,
                turbidity: 2.2,
                mie_height: 1.6,
                mie_g: 0.82,
                rayleigh_k: 1.05,
                ground: [0.08, 0.09, 0.11],
                clouds: [0.74, 2.2, 4.2, 10.0],
                cirrus: [0.64, 9.5, 0.5],
                cloud_scale: 2.2,
                wind: [-0.009, -0.04],
                stars: 0.0,
                milky_way: 0.0,
                airglow: 0.0,
                aurora: 0.0,
                exposure: 6.5,
                grade: [1.03, 0.98, 0.96],
                saturation: 1.5,
                water: [0.17, 1.0, 0.012, 0.075],
                sea: [0.01, 0.024, 0.032],
                camera_km: 0.03,
                rain: 0.0,
                overcast: 0.0,
                slant: 0.0,
                land: [0.26, 0.22, 0.17, 0.035],
                rock: [0.07, 0.07, 0.085, 2.0],
                haze: [0.3, 0.012, 62.0, 1.0],
                ridges: [layer(0.0, 0.0, 1.0, 0.9), layer(0.0, 0.03, 5.0, 0.52), layer(0.0, 0.05, 7.0, 0.58), layer(0.0, 0.0, 1.0, 0.9)],
                ridge_seed: 21,
                notch: 0.0,
                blend: 0.5,
                rays: 1.15,
                shadow: 0.28,
                page_light: [1.0, 0.56, 0.26],
                page_tint: [1.1, 0.9, 0.82, 0.5],
                actor: [1.0, 1.0, 0.0, 0.5, 1.0, 0.3],
                // 逆光，反光板 4:1，最多暗三档
                actor_scene: [4.0, -3.0, 0.0, 0.0],
                fov: 26.0,
                optics: Optics { ice: [1.5, 0.011, 0.012, 0.0, 1.0], glow: [1.0, 0.2, 0.0, 0.0], mirage: [8.0, 3.0, 0.03], ..NO_OPTICS },
            },
            // 无月的高山湖：银河倒映在静水里。一点月光从相机身后左上方照来，人物才有形状（脸上一道冷色的主光）。
            // 原来方位是 −30°，月亮落在画面左上方：一圈放大了几百倍的彩色华和晕，旁边还挂着很亮的银河——
            // 月光会把银河洗掉，三样不会同时看到。现在月亮在身后，画面里是无月的夜空。
            // 夏天北方的夜：太阳在右前方地平线下 9°，那边山顶上还留着一层余晖，上面一片蓝白的夜光云
            Self::Stars => Preset {
                light_elevation: 24.0,
                light_swing: 0.0,
                swing_period: 1.0,
                light_x: 150.0,
                world: true,
                pitch: 12.0,
                shift: 0.0,
                light_color: [0.0017, 0.002, 0.003],
                disc: 40.0,
                radius_deg: 0.3,
                turbidity: 0.7,
                mie_height: 1.2,
                mie_g: 0.8,
                rayleigh_k: 1.0,
                ground: [0.12, 0.13, 0.16],
                clouds: [0.0, 2.5, 3.5, 2.0],
                cirrus: [0.75, 9.0, 0.12],
                cloud_scale: 1.0,
                wind: [0.004, 0.01],
                stars: 1.0,
                milky_way: 0.0036,
                airglow: 0.00032,
                aurora: 0.0,
                exposure: 60.0,
                grade: [0.96, 0.99, 1.08],
                saturation: 1.25,
                water: [0.02, 1.0, 0.00018, 0.09],
                sea: [0.01, 0.024, 0.032],
                camera_km: 0.03,
                rain: 0.0,
                overcast: 0.0,
                slant: 0.0,
                land: [0.24, 0.25, 0.27, 0.04],
                rock: [0.09, 0.1, 0.12, 0.78],
                haze: [0.1, 0.008, 160.0, 7.0],
                ridges: [layer(0.05, 0.075, 3.3, 0.0), layer(0.03, 0.07, 5.3, 0.0), layer(0.015, 0.05, 8.5, 0.0), layer(0.004, 0.035, 13.0, 0.3)],
                ridge_seed: 9,
                notch: 0.0,
                blend: 0.33,
                rays: 0.0,
                shadow: 0.22,
                page_light: [0.62, 0.72, 0.95],
                page_tint: [0.9, 0.96, 1.14, 0.5],
                actor: [1.0, 1.0, 0.0, 0.55, 1.0, 0.3],
                // 夜里没有反光板；暗到四档半，最亮也只到原画的三分之一多
                actor_scene: [0.0, -4.5, -1.5, 0.0],
                fov: 26.0,
                optics: Optics { ice: [350.0, 0.0, 5.1, 7.4, 0.0], glow: [0.0, 0.0, 1.7, 0.02], corona: [250.0, 5.5], dusk: [38.0, -9.0], ..NO_OPTICS },
            },
            // 极光下的雪原：几乎没有月光，地上的光全是天上来的
            Self::Aurora => Preset {
                light_elevation: 12.0,
                light_swing: 0.0,
                swing_period: 1.0,
                light_x: -155.0,
                world: true,
                pitch: 12.0,
                shift: 0.0,
                light_color: [0.0007, 0.0008, 0.0012],
                disc: 0.0,
                radius_deg: 0.3,
                turbidity: 0.5,
                mie_height: 1.2,
                mie_g: 0.8,
                rayleigh_k: 1.0,
                ground: [0.6, 0.65, 0.72],
                clouds: [0.0, 2.5, 3.5, 2.0],
                cirrus: [0.0, 9.0, 0.0],
                cloud_scale: 1.0,
                wind: [0.0, 0.0],
                stars: 0.65,
                milky_way: 0.0005,
                airglow: 0.00018,
                aurora: 1.0,
                exposure: 60.0,
                grade: [0.98, 1.0, 1.04],
                saturation: 1.3,
                water: [0.008, 1.0, 0.00012, 0.17],
                sea: [0.01, 0.024, 0.032],
                camera_km: 0.03,
                rain: 0.0,
                overcast: 0.0,
                slant: 0.0,
                land: [0.66, 0.7, 0.76, 0.07],
                rock: [0.11, 0.12, 0.15, 0.42],
                haze: [0.06, 0.008, 170.0, 3.2],
                ridges: [layer(0.04, 0.05, 3.7, 0.0), layer(0.024, 0.048, 6.0, 0.0), layer(0.012, 0.036, 9.0, 0.12), layer(0.003, 0.03, 14.0, 0.34)],
                ridge_seed: 33,
                notch: 0.0,
                blend: 0.5,
                rays: 0.0,
                shadow: 0.2,
                page_light: [0.4, 0.95, 0.62],
                page_tint: [0.88, 1.1, 0.98, 0.5],
                actor: [1.0, 1.0, 0.0, 0.55, 1.0, 0.3],
                // 同星空
                actor_scene: [0.0, -4.5, -1.5, 0.0],
                fov: 26.0,
                optics: NO_OPTICS,
            },
            // 晨雾里的云杉林：太阳在画面右上角的树冠后面（照片里光柱都从那里散开），逆光，树干和树冠是黑的剪影。
            // 太阳按世界方位给：林子里朝太阳那一条稀林、挡在太阳前面的那棵树都是照着这个方位摆的
            // 相机平视、镜头往上移 tan 12°（移轴）：路是平的，路尽头落在画面四分之三高的地方（照片里路左边沿从左边缘 0.83 高斜到 0.2 处的 0.75 高，
            // 按这两点反算的），树干是竖直的（照片里左右两边的树干都笔直，原来抬头 12° 时左边的树往右歪、右边的往左歪五六度，像要倒下来）。
            // 太阳在照片里那个位置（右上 0.84、0.14，最粗那根树干的右边沿）：移轴后同样的方位、高度会往右上跑 0.03、0.04，方位、高度各收一点
            Self::Forest => Preset {
                light_elevation: 27.7,
                light_swing: 0.0,
                swing_period: 1.0,
                light_x: crate::woods::SUN_AZIMUTH,
                world: true,
                pitch: 0.0,
                shift: 0.2126,
                // 偏桃黄：照片里被照亮的碎石、光柱都是暖的米黄偏橙（色相三十度上下），原来 0.91、0.76 偏柠檬黄、光柱发灰
                light_color: [1.0, 0.87, 0.71],
                disc: 46.0,
                radius_deg: 0.3,
                turbidity: 0.1,
                mie_height: 1.2,
                mie_g: 0.8,
                rayleigh_k: 1.0,
                ground: [0.07, 0.09, 0.06],
                clouds: [0.0, 2.5, 3.5, 2.0],
                cirrus: [0.0, 9.0, 0.0],
                cloud_scale: 1.0,
                wind: [0.0, 0.0],
                stars: 0.0,
                milky_way: 0.0,
                airglow: 0.0,
                aurora: 0.0,
                exposure: 11.0,
                grade: [1.0, 1.0, 1.0],
                saturation: 1.05,
                water: [0.0, 1.0, 0.01, 0.0],
                sea: [0.01, 0.02, 0.03],
                camera_km: 0.002,
                rain: 0.0,
                overcast: 0.0,
                slant: 0.0,
                land: [0.3, 0.3, 0.3, 0.0],
                rock: [0.1, 0.1, 0.1, 2.0],
                haze: [0.0, 0.01, 100.0, 1.0],
                ridges: [layer(0.0, 0.0, 1.0, 0.9), layer(0.0, 0.0, 1.0, 0.9), layer(0.0, 0.0, 1.0, 0.9), layer(0.0, 0.0, 1.0, 0.9)],
                ridge_seed: 1,
                notch: 0.0,
                blend: 0.5,
                // 林子里自己就有体积光柱，页面上的光束只补一点（气泡、对白框挡出来的那几道）。太阳在画面里，
                // 页面的光束从画面中间散开、滤色盖在整张图上，0.35 时整片发白、天上一道道横纹
                rays: 0.1,
                shadow: 0.3,
                page_light: [1.0, 0.88, 0.66],
                page_tint: [0.96, 1.0, 0.92, 0.35],
                actor: [1.0, 0.25, 0.7, 0.55, 1.0, 0.3],
                // 逆光，反光板 3:1
                actor_scene: [3.0, -2.5, 0.0, 0.0],
                fov: 26.0,
                optics: NO_OPTICS,
            },
            // 雨刚过去的海：太阳在身后 9° 高，暖色的低光；对面的阵雨云底下挂着雨幕，被阳光照着的雨滴里一道完整的虹，
            // 副虹在外面淡一些，两道之间的天暗（亚历山大暗带），主虹里面亮。身后云缝漏下的光在对面的天上收拢成反曙暮晖。
            // 广角一点、稍微抬头，才装得下 42° 的主虹和外面 51° 的副虹
            Self::AfterRain => Preset {
                light_elevation: 9.0,
                light_swing: 0.0,
                light_x: 180.0,
                world: true,
                pitch: 14.0,
                fov: 34.0,
                light_color: [1.0, 0.95, 0.88],
                disc: 0.0,
                turbidity: 1.2,
                clouds: [0.5, 1.4, 4.0, 6.0],
                cirrus: [0.3, 9.5, 0.2],
                cloud_scale: 1.6,
                exposure: 6.0,
                saturation: 1.15,
                haze: [0.35, 0.012, 70.0, 1.0],
                rays: 0.0,
                page_light: [1.0, 0.9, 0.78],
                page_tint: [1.02, 0.98, 0.95, 0.35],
                optics: Optics { glow: [0.0, 0.2, 0.0, 0.0], bow: [1.5, 1.0, 0.25], ..NO_OPTICS },
                ..Self::Clear.preset()
            },
            // 太阳落下 3°，背着它看海：地平线上一条灰蓝的地球影子，影子上面一条粉色的金星带（大气把落日的红光往回散射），
            // 再往上是暮色的蓝；身后地平线外的云缝漏出的光在对面的天上收拢成反曙暮晖，往对日点（地平线下 3°）汇过去
            Self::Dusk => Preset {
                light_elevation: -3.0,
                light_swing: 0.0,
                light_x: 180.0,
                world: true,
                pitch: 10.0,
                fov: 30.0,
                light_color: [1.0, 0.96, 0.9],
                disc: 0.0,
                turbidity: 0.9,
                clouds: [0.42, 1.6, 3.6, 6.0],
                cirrus: [0.35, 9.5, 0.15],
                exposure: 240.0,
                saturation: 1.2,
                haze: [0.25, 0.012, 90.0, 1.0],
                rays: 0.0,
                page_light: [0.95, 0.78, 0.82],
                page_tint: [1.0, 0.94, 1.0, 0.45],
                optics: Optics { glow: [0.0, 0.2, 0.0, 0.0], belt: 1.0, ..NO_OPTICS },
                // 暮色里没有直射光，不补；可以暗到三档半
                actor_scene: [0.0, -3.5, -0.5, 0.0],
                ..Self::Clear.preset()
            },
        }
    }
}
