// 物理大气（Hillaire 2020，A Scalable and Production Ready Sky and Atmosphere Rendering Technique）：
// 瑞利散射、米氏散射、臭氧吸收。三张查找表：
// - 透射率：任意高度、任意方向到大气顶的透射率（Bruneton 的参数化）；
// - 多重散射：二次及以上散射的各向同性近似，这才有太阳落下之后还亮着的暮光；
// - 天空视图：相机所在高度看向各个方向的散射亮度，太阳动了才重算。

@group(0) @binding(3) var transmittance_t: texture_2d<f32>;
@group(0) @binding(4) var multi_t: texture_2d<f32>;
@group(0) @binding(5) var skyview_t: texture_2d<f32>;

const TRANSMITTANCE_SIZE: vec2<f32> = vec2<f32>(256.0, 64.0);
const MULTI_SIZE: f32 = 32.0;

// 高度 h 处的 (瑞利密度, 米氏密度, 臭氧密度)
fn densities(h: f32) -> vec3<f32> {
    let o = max(0.0, 1.0 - abs(h - 25.0) / 15.0);
    return vec3<f32>(exp(-h / u.rayleigh.w), exp(-h / u.mie.z), o);
}

fn extinction(d: vec3<f32>) -> vec3<f32> {
    return u.rayleigh.rgb * d.x + vec3<f32>(u.mie.x + u.mie.y) * d.y + u.ozone.rgb * d.z;
}

fn phase_rayleigh(c: f32) -> f32 {
    return 3.0 / (16.0 * PI) * (1.0 + c * c);
}

// Cornette-Shanks
fn phase_mie(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    let k = 3.0 / (8.0 * PI) * (1.0 - g2) / (2.0 + g2);
    return k * (1.0 + c * c) / pow(max(1.0 + g2 - 2.0 * g * c, 1e-5), 1.5);
}

// 表里的坐标映射到纹素中心之间，边上不做过滤外推
fn to_texel(x: vec2<f32>, size: vec2<f32>) -> vec2<f32> {
    return (x * (size - 1.0) + 0.5) / size;
}

fn from_texel(uv: vec2<f32>, size: vec2<f32>) -> vec2<f32> {
    return (uv * size - 0.5) / (size - 1.0);
}

// 透射率表：(r, mu) → 表坐标
fn transmittance_uv(r: f32, mu: f32) -> vec2<f32> {
    let h = sqrt(RT * RT - RG * RG);
    let rho = sqrt(max(r * r - RG * RG, 0.0));
    let disc = r * r * (mu * mu - 1.0) + RT * RT;
    let d = max(-r * mu + sqrt(max(disc, 0.0)), 0.0);
    let d_min = RT - r;
    let d_max = rho + h;
    return to_texel(vec2<f32>((d - d_min) / (d_max - d_min), rho / h), TRANSMITTANCE_SIZE);
}

fn transmittance(r: f32, mu: f32) -> vec3<f32> {
    return textureSampleLevel(transmittance_t, clamped, transmittance_uv(r, mu), 0.0).rgb;
}

// 位置 p（以地心为原点）看光源方向 l 的透射率，地平线以下为 0：
// 太阳的角直径差不多是半度，这里按它的宽度柔和过渡
fn light_transmittance(p: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    let r = length(p);
    let mu = dot(p, l) / r;
    let k = RG / r;
    let horizon = -sqrt(max(1.0 - k * k, 0.0));
    return transmittance(r, mu) * smoothstep(horizon - 0.0045, horizon + 0.0045, mu);
}

fn multi_scatter(r: f32, mu: f32) -> vec3<f32> {
    let x = vec2<f32>(mu * 0.5 + 0.5, (r - RG) / (RT - RG));
    return textureSampleLevel(multi_t, clamped, to_texel(x, vec2<f32>(MULTI_SIZE)), 0.0).rgb;
}

// 天空视图表：纵向在地平线附近加密（平方映射），横向在太阳附近加密
fn skyview_uv(view_zenith_cos: f32, light_view_cos: f32, r: f32) -> vec2<f32> {
    let horizon_len = sqrt(max(r * r - RG * RG, 0.0));
    let beta = acos(clamp(horizon_len / r, -1.0, 1.0));
    let zenith_horizon = PI - beta;
    let view_zenith = acos(clamp(view_zenith_cos, -1.0, 1.0));
    var v: f32;
    if (view_zenith < zenith_horizon) {
        v = (1.0 - sqrt(max(1.0 - view_zenith / zenith_horizon, 0.0))) * 0.5;
    } else {
        v = sqrt(max((view_zenith - zenith_horizon) / beta, 0.0)) * 0.5 + 0.5;
    }
    return vec2<f32>(sqrt(saturate(0.5 - 0.5 * light_view_cos)), v);
}

// d 方向的天空散射亮度（不含光盘）
fn sky_view(d: vec3<f32>) -> vec3<f32> {
    let flat_d = normalize(vec2<f32>(d.x, d.z) + vec2<f32>(0.0, 1e-5));
    let flat_l = normalize(vec2<f32>(u.light_dir.x, u.light_dir.z) + vec2<f32>(0.0, 1e-5));
    let c = dot(flat_d, flat_l);
    let uv = skyview_uv(d.y, c, RG + u.forward.w);
    return textureSampleLevel(skyview_t, clamped, uv, 0.0).rgb;
}

// 天空的偏振（Berry、Dennis、Lee 2004）：瑞利单次散射在太阳、反日点各有一个二重的中性点（偏振度 0），多次散射把每个劈成两个，
// 沿太阳所在的竖直大圆往上、往下各错开 NEUTRAL：太阳上方 Babinet、下方 Brewster，反日点上方 Arago（下方那个通常在地平线下）。
// - 偏振的亮度按 sin²Θ 的推广：(1/4)·Π|d − p_k|（四个中性点处为 0；劈开前正是 (1/4)·|d − s|²·|d + s|² = 1 − c²）；
// - 方向：球极平面投影 ζ = (x + iz)/(1 + y)（从天底投，保角）里，偏振方向角 χ = ½·arg Π(ζ − ζ_k) − arg(ζ_a − ζ_s) + π/2。
//   劈开前两对点重合，过 ζ_s、ζ_a 与 ζ 的圆是过太阳、反日点与 d 的大圆的像，它在 ζ 处的切向是 arg[(ζ − ζ_s)(ζ − ζ_a)/(ζ_a − ζ_s)]，
//   χ 正好垂直于它（垂直于散射面，与单次散射一致）；劈开之后是 Berry 的同一个复函数。χ 再按投影的雅可比换回 d 处的三维方向
// 中性点离太阳、反日点多远（弧度）：晴天的 Babinet、Brewster、Arago 点实测约 15–25°，取 19°
const NEUTRAL: f32 = 0.33;

// 四个中性点：太阳上方、下方，反日点上方、下方（沿过天顶的大圆）。太阳在天顶附近时那个大圆没有方向，随便取一个水平方向
fn neutral_points() -> array<vec3<f32>, 4> {
    let s = u.light_dir.xyz;
    let t0 = vec3<f32>(0.0, 1.0, 0.0) - s.y * s;
    let t = select(vec3<f32>(1.0, 0.0, 0.0), t0 / max(length(t0), 1e-6), length(t0) > 1e-4);
    let c = cos(NEUTRAL);
    let k = sin(NEUTRAL);
    return array<vec3<f32>, 4>(c * s + k * t, c * s - k * t, -c * s + k * t, -c * s - k * t);
}

fn stereo(v: vec3<f32>) -> vec2<f32> {
    return v.xz / max(1.0 + v.y, 1e-4);
}

fn cmul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

// d 处天空偏振亮度的角度因子（单次散射的 1 − c² 的推广，中性点上为 0）。一个像素里问好几次（雾、远山、倒影），只要四段距离
fn sky_pol_amount(d: vec3<f32>) -> f32 {
    let p = neutral_points();
    return 0.25 * length(d - p[0]) * length(d - p[1]) * length(d - p[2]) * length(d - p[3]);
}

// d 处天空的偏振方向（单位长、垂直于 d；中性点上为 0）
fn sky_polarization(d: vec3<f32>) -> vec3<f32> {
    let p = neutral_points();
    let z = stereo(d);
    let w = cmul(cmul(z - stereo(p[0]), z - stereo(p[1])), cmul(z - stereo(p[2]), z - stereo(p[3])));
    let ends = stereo(-u.light_dir.xyz) - stereo(u.light_dir.xyz);
    let chi = 0.5 * atan2(w.y, w.x) - atan2(ends.y, ends.x) + 1.5707963;
    // 投影的雅可比：v = (2X, 1 − R², 2Y)/(1 + R²)，∂v/∂X ∝ (D − 2X², −2X, −2XY)，∂v/∂Y ∝ (−2XY, −2Y, D − 2Y²)
    let dd = 1.0 + dot(z, z);
    let ex = normalize(vec3<f32>(dd - 2.0 * z.x * z.x, -2.0 * z.x, -2.0 * z.x * z.y));
    let ey = normalize(vec3<f32>(-2.0 * z.x * z.y, -2.0 * z.y, dd - 2.0 * z.y * z.y));
    return select(vec3<f32>(0.0), cos(chi) * ex + sin(chi) * ey, dot(w, w) > 1e-12);
}

// d 方向天空散射里线偏振的那部分亮度：天空视图表的 a（沿视线积出来的、不含角度因子，见 luts.wgsl 的 fs_skyview）乘上 d 处的角度因子
fn sky_view_pol(d: vec3<f32>) -> f32 {
    let flat_d = normalize(vec2<f32>(d.x, d.z) + vec2<f32>(0.0, 1e-5));
    let flat_l = normalize(vec2<f32>(u.light_dir.x, u.light_dir.z) + vec2<f32>(0.0, 1e-5));
    let c = dot(flat_d, flat_l);
    let uv = skyview_uv(d.y, c, RG + u.forward.w);
    return textureSampleLevel(skyview_t, clamped, uv, 0.0).a * sky_pol_amount(d);
}
