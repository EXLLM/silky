// 各个通道共用的定义：天空的参数、采样器、全屏三角形、光线与球求交。
// 长度一律是公里，世界坐标 y 朝上、原点在相机正下方的地面上；算大气时换成以地心为原点（见 camera_pos）

const PI: f32 = 3.14159265358979;
// 地面、大气顶的半径（km）
const RG: f32 = 6360.0;
const RT: f32 = 6460.0;

struct Sky {
    // 相机：xyz 为朝向，right.w、up.w 为半视场的正切，forward.w 为相机高度（km）
    right: vec4<f32>,
    up: vec4<f32>,
    forward: vec4<f32>,
    // 主光源（太阳或月亮）：xyz 指向光源，w 为角半径（弧度）
    light_dir: vec4<f32>,
    // rgb 为大气外的辐照度，w 为光盘本身的亮度倍数
    light_color: vec4<f32>,
    // 大气：rgb 散射系数（1/km）、w 标高（km）
    rayleigh: vec4<f32>,
    // x 散射、y 吸收（1/km）、z 标高（km）、w 不对称因子 g
    mie: vec4<f32>,
    // rgb 臭氧吸收（1/km）
    ozone: vec4<f32>,
    // rgb 地面反照率
    ground: vec4<f32>,
    // 低云：覆盖率（超过 1 时铺满整个天空）、云底、云顶（km）、消光系数（1/km）
    clouds: vec4<f32>,
    // 卷云：覆盖率、高度（km）、光学厚度。w 是低云的尺度（倍数）
    cirrus: vec4<f32>,
    // 风带走的距离（km）：xy 低云，zw 卷云
    wind: vec4<f32>,
    // 星星、银河、气辉、极光的强度
    night: vec4<f32>,
    // x 场景时钟（秒）、y 帧序号（抖动用）、z 曝光、w 这一帧新结果的权重（其余来自历史）
    time: vec4<f32>,
    // xy 最终分辨率，zw 低分辨率层的分辨率
    resolution: vec4<f32>,
    // 恒星天球的旋转：三行
    star_x: vec4<f32>,
    star_y: vec4<f32>,
    star_z: vec4<f32>,
    // 水面：波高、细碎度、基础粗糙度、岸线距离（km，近处是陆地）
    water: vec4<f32>,
    // 陆地：rgb 反照率，w 岸线起伏（km）
    land: vec4<f32>,
    // 山：rgb 反照率，w 雪线（0..1，山脊相对高度，1 以上没有雪）
    rock: vec4<f32>,
    // 雾：浓度、贴水面的高度（正切）、能见度（km），w 为山和地面的受光倍数（见 surface_gain）
    haze: vec4<f32>,
    // 调色：rgb 乘在结果上，w 饱和度
    grade: vec4<f32>,
    // 水自身的颜色
    sea: vec4<f32>,
    // 天气：x 雨的强度、y 云层挡掉多少直射光、z 雨被风吹斜的程度。w 决定云多少帧重算一遍（见 scene.wgsl）
    weather: vec4<f32>,
    // 上一帧以来风又带走了多远（km）：xy 低云，zw 卷云。没重算的像素按它挪过来（重投影，见 scene.wgsl）
    motion: vec4<f32>,
    // 镜头：x 往上平移多少（视场的正切，移轴：相机不抬头、地平线落在画面中间以下，竖直的东西还是竖直的）。
    // y 为 1 时这不是天空，是背景图的那盏灯（lamp.rs）：光不过大气（见 ground_light）。
    // z 为合成（composite.wgsl）画的分辨率是最终分辨率的几倍（≤ 1，见 sky.rs 的 COMPOSITE_PIXELS）
    lens: vec4<f32>,
    // 大气光学现象（optics.wgsl）：
    // halo 冰晶的晕与弧那张图（ice.rs）：x 为 1 时有图，y 图是按哪个太阳高度算的（弧度）；
    // glow 云上虹彩、曙暮光线、夜光云、夜里贴地平线的余晖的强度
    halo: vec4<f32>,
    glow: vec4<f32>,
    // 夜里地平线下的太阳（xyz，世界坐标）：主光源是月亮时，夜光云和余晖按它算
    dusk: vec4<f32>,
    // 华的强度（x）、水滴半径（y，微米；optics.wgsl 的 corona）
    corona: vec4<f32>,
    // 阵雨与彩虹（optics.wgsl 的 after_rain）：x 彩虹的强度，y 雨幕有多浓，z 雨滴的半径（毫米）
    bow: vec4<f32>,
    // 地影与金星带的强度（x，optics.wgsl 的 earth_shadow）
    belt: vec4<f32>,
    // 大气折射（composite.wgsl 的 bent）：x 热空气抖动的幅度，y 折射把光源抬高了多少，z、w 地平线一带（海天交界到蜃景线）的中心、半宽（都是弧度）
    mirage: vec4<f32>,
    // 真实时间（不是场景时钟）：x 离上一次更新过了几秒（时钟调快了也按真实的秒算，不跟着快），y 为 1 时这一帧不平滑、直接取新值（刚换场景、刚开始）
    clock: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: Sky;
@group(0) @binding(1) var clamped: sampler;
@group(0) @binding(2) var wrapped: sampler;

struct V {
    @builtin(position) pos: vec4<f32>,
    // 左上角为 (0, 0)
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: V;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

// 屏幕位置 → 视线（单位向量）
fn camera_ray(uv: vec2<f32>) -> vec3<f32> {
    let n = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    return normalize(u.forward.xyz + u.right.xyz * (n.x * u.right.w) + u.up.xyz * (n.y * u.up.w + u.lens.x));
}

// 视线 → 屏幕位置。视线在相机背后时结果没有意义
fn screen_uv(d: vec3<f32>) -> vec2<f32> {
    let c = d / max(dot(d, u.forward.xyz), 1e-4);
    return vec2<f32>(dot(c, u.right.xyz) / u.right.w * 0.5 + 0.5, 0.5 - (dot(c, u.up.xyz) - u.lens.x) / u.up.w * 0.5);
}

// 以地心为原点的相机位置
fn camera_pos() -> vec3<f32> {
    return vec3<f32>(0.0, RG + u.forward.w, 0.0);
}

// 光线与以地心为球心的球：(近交点, 远交点)，错过时近交点大于远交点。
// 判别式里的 c 写成两数之积：贴着地面时 |o|² 和 r² 都是四千万量级，直接相减只剩个位数的精度
fn ray_sphere(o: vec3<f32>, d: vec3<f32>, r: f32) -> vec2<f32> {
    let l = length(o);
    let b = dot(o, d);
    let h = b * b - (l - r) * (l + r);
    if (h < 0.0) {
        return vec2<f32>(1.0, -1.0);
    }
    let s = sqrt(h);
    return vec2<f32>(-b - s, -b + s);
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn saturate(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}
