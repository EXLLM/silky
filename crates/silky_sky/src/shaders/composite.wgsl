// 全分辨率合成：低分辨率天空层放大，加上要锐利的东西（星星、光盘、山的剪影、水面、岸），曝光、色调映射，编成窗口用的 gamma 颜色

@group(0) @binding(6) var noise_t: texture_2d<f32>;
@group(0) @binding(9) var scene_t: texture_2d<f32>;
@group(0) @binding(10) var ridges_t: texture_2d<f32>;
// 照得到太阳的比例（1×1，scene.wgsl 的 fs_sun_shade：日盘上几条线的平均，按真实时间平滑过）
@group(0) @binding(14) var sun_t: texture_2d<f32>;

const LAYERS: i32 = 4;
// 各层山的距离（km），由远及近
const LAYER_KM: array<f32, 4> = array<f32, 4>(72.0, 34.0, 15.0, 6.5);
// 山脊线覆盖的方位角（与 noise.rs 一致）
const RIDGE_RANGE: f32 = 1.75;

// ———— 偏振（只有 fs_composite_polar 用：偏振玻璃透过它看天空，见 app 的 polar_view.wgsl） ————
// 颜色的算法一点不动，偏振在旁边跟着算：
// - 天空里线偏振的那部分来自瑞利散射（天空视图表的 a），云按透射率挡掉，雾、远山的空气透视、雨幕按混进来的比例冲淡，
//   彩虹几乎全偏振；偏振方向按天空的（sky_axis：Berry 的中性点，离开中性点几十度就是垂直于视线与光源所在的面，
//   彩虹的严格说是后者，在 Arago 点附近差一点），用一个数 pol_p 跟着就够了；
// - 水面的倒影按精确的菲涅尔（s、p 分开）把倒映的天空光的偏振转一遍，太阳的闪光按反射面变成 s 偏振；
// - 最后在屏幕坐标里记 (Q, U)（pol）：Q 沿屏幕横轴为正，U 沿右上 45° 为正，按亮度计；星星、光盘、眩光、冰晕、地面不偏振

// 彩虹的偏振度（一阶约 96%，二阶与超虹低一些）
const BOW_POL: f32 = 0.9;
// 水的折射率
const WATER_N: f32 = 1.333;

// 刚算出来的那份辐亮度里偏振的亮度（偏振方向为 sky_axis）
var<private> pol_p: f32 = 0.0;
// 这个像素的 (Q, U)（屏幕坐标）与它的视线
var<private> pol: vec2<f32> = vec2<f32>(0.0);
var<private> pol_view: vec3<f32> = vec3<f32>(0.0, 0.0, 1.0);
// 最近一层山的空气透视占多少（mountain 写）
var<private> mountain_air: f32 = 1.0;

// 天空（与彩虹）的偏振方向（atmosphere.wgsl 的 sky_polarization）
fn sky_axis(d: vec3<f32>) -> vec3<f32> {
    return sky_polarization(d);
}

// 垂直于 d 与光源所在的面（正对、背对光源时没有方向）：水面闪光的 s 偏振
fn scatter_axis(d: vec3<f32>) -> vec3<f32> {
    let a = cross(d, u.light_dir.xyz);
    let l = length(a);
    return select(vec3<f32>(0.0), a / max(l, 1e-6), l > 1e-5);
}

// 沿 a 线偏振、偏振亮度为 p 的光传到这个像素，在屏幕坐标里的 (Q, U)
fn screen_qu(a: vec3<f32>, p: f32) -> vec2<f32> {
    let d = pol_view;
    let e1 = normalize(u.right.xyz - dot(u.right.xyz, d) * d);
    let up = u.up.xyz - dot(u.up.xyz, d) * d;
    let e2 = normalize(up - dot(up, e1) * e1);
    let x = dot(a, e1);
    let y = dot(a, e2);
    return p * vec2<f32>(x * x - y * y, 2.0 * x * y) / max(x * x + y * y, 1e-8);
}

// 地平线附近、朝这个方位的天空里偏振的亮度（同 horizon_color）
fn horizon_pol(rd: vec3<f32>) -> f32 {
    return sky_view_pol(normalize(vec3<f32>(rd.x, 0.012, rd.z)));
}

// 菲涅尔振幅反射系数 (r_s, r_p)：从空气射到折射率 n 的面上，入射角余弦 ci
fn fresnel_sp(ci: f32, n: f32) -> vec2<f32> {
    let ct = sqrt(max(1.0 - (1.0 - ci * ci) / (n * n), 0.0));
    return vec2<f32>((ci - n * ct) / (ci + n * ct), (n * ci - ct) / (n * ci + ct));
}

// 三次 B 样条放大：低分辨率层直接双线性放大，天空上能看出方格
fn scene_bicubic(uv: vec2<f32>) -> vec4<f32> {
    let dims = u.resolution.zw;
    let p = uv * dims - 0.5;
    let i = floor(p);
    let f = p - i;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - 3.0 * f + 3.0 * f2 - f3) / 6.0;
    let w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
    let w2 = (1.0 + 3.0 * f + 3.0 * f2 - 3.0 * f3) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let c0 = (i - 0.5 + w1 / g0 + 0.5) / dims;
    let c1 = (i + 1.5 + w3 / g1 + 0.5) / dims;
    return g0.y * (g0.x * textureSampleLevel(scene_t, clamped, vec2<f32>(c0.x, c0.y), 0.0) + g1.x * textureSampleLevel(scene_t, clamped, vec2<f32>(c1.x, c0.y), 0.0))
        + g1.y * (g0.x * textureSampleLevel(scene_t, clamped, vec2<f32>(c0.x, c1.y), 0.0) + g1.x * textureSampleLevel(scene_t, clamped, vec2<f32>(c1.x, c1.y), 0.0));
}

fn hash12(p: vec2<f32>) -> f32 {
    var q = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn hash22(p: vec2<f32>) -> vec2<f32> {
    var q = fract(vec3<f32>(p.x, p.y, p.x) * vec3<f32>(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    return fract((q.xx + q.yz) * q.zy);
}

// 八面体映射的逆：正方形上的点 → 单位方向
fn from_octahedral(p: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(p.x, 1.0 - abs(p.x) - abs(p.y), p.y);
    if (n.y < 0.0) {
        let q = (vec2<f32>(1.0) - abs(n.zx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xz >= vec2<f32>(0.0));
        n = vec3<f32>(q.x, n.y, q.y);
    }
    return normalize(n);
}

// 八面体映射：把球面铺到一个正方形上，星星放在正方形的格子里
fn octahedral(d: vec3<f32>) -> vec2<f32> {
    let n = d / (abs(d.x) + abs(d.y) + abs(d.z));
    if (n.y >= 0.0) {
        return n.xz;
    }
    return (vec2<f32>(1.0) - abs(n.zx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xz >= vec2<f32>(0.0));
}

fn star_color(k: f32) -> vec3<f32> {
    // 光谱型：蓝白 → 白 → 黄 → 橙
    let a = vec3<f32>(0.66, 0.78, 1.0);
    let b = vec3<f32>(1.0, 0.98, 0.95);
    let c = vec3<f32>(1.0, 0.84, 0.64);
    if (k < 0.62) {
        return mix(a, b, k / 0.62);
    }
    return mix(b, c, (k - 0.62) / 0.38);
}

// 一层星星：cells 为每边的格数，bright 为这一层的总亮度。按视星等的分布取亮度（暗星多、亮星少），PSF 是亚像素的高斯，
// 随天球转动时不闪烁。density 是银河带附近加密
fn star_layer(d: vec3<f32>, cells: f32, bright: f32, density: f32, px: f32, airmass: f32) -> vec3<f32> {
    let g = octahedral(d) * cells;
    let base = floor(g - 0.5);
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < 2; j += 1) {
        for (var i = 0; i < 2; i += 1) {
            let cell = base + vec2<f32>(f32(i), f32(j));
            let h = hash22(cell);
            let present = hash12(cell + 71.7);
            if (present < density) {
                // PSF 在球面上算：八面体的格子不等距，在格子里量距离星星会被拉长
                let at = from_octahedral((cell + h) / cells);
                let chord = at - d;
                let dist = length(chord);
                let m = hash12(cell + 13.1);
                // m 均匀分布，星等 ~ 2·log10(m)：亮度 ~ m^-0.8，少数极亮
                let flux = min(bright * pow(max(m, 0.01), -0.8) * 0.075, 3.2);
                let sigma = px * (0.42 + 0.46 * sqrt(min(flux, 2.2)));
                let psf = exp(-dist * dist / (2.0 * sigma * sigma));
                let phase = hash12(cell + 5.3) * 6.2831;
                // 闪烁是大气湍流：头顶几乎不闪，贴着地平线（空气厚）才闪得明显
                let tw = 1.0 + (0.03 + 0.5 * airmass * airmass) * sin(u.time.x * (2.0 + 7.0 * hash12(cell + 9.1)) + phase);
                sum += star_color(hash12(cell + 3.7)) * flux * psf * tw;
            }
        }
    }
    return sum;
}

fn stars(rd: vec3<f32>, px: f32) -> vec3<f32> {
    if (u.night.x <= 0.0 || rd.y <= 0.0) {
        return vec3<f32>(0.0);
    }
    let d = vec3<f32>(dot(u.star_x.xyz, rd), dot(u.star_y.xyz, rd), dot(u.star_z.xyz, rd));
    // 银河带上暗星密得多
    let band = exp(-pow(abs(d.y) / 0.24, 1.6));
    let airmass = saturate(1.0 - rd.y * 4.0);
    var s = star_layer(d, 58.0, 1.0, 0.85, px, airmass);
    s += star_layer(d, 150.0, 0.32, 0.55 + band * 0.4, px, airmass);
    s += star_layer(d, 380.0, 0.13, 0.1 + band * 0.75, px, airmass);
    // 贴地平线的星被大气吃掉、变红。亮度是按显示算的，不跟着曝光走
    let air = sqrt(transmittance(RG + u.forward.w, max(rd.y, 0.012)));
    return s * air * u.night.x / u.time.z * star_gain;
}

// 太阳或月亮的光盘：边缘变暗；视线上的大气吃掉一部分，云再吃掉一部分。rd 为出了大气的方向（绿光），
// 红、蓝各自往天顶多偏 disc_split（贴着地平线时太阳上缘发绿、下缘发红）
fn light_disc(rd: vec3<f32>, cloud: f32) -> vec3<f32> {
    let l = u.light_dir.xyz;
    let radius = u.light_dir.w;
    if (dot(rd, l) < cos(radius * 1.2 + 0.01)) {
        return vec3<f32>(0.0);
    }
    let up = normalize(vec3<f32>(0.0, 1.0, 0.0) - rd * rd.y + vec3<f32>(1e-6, 0.0, 0.0));
    let shift = vec3<f32>(disc_split.x, 0.0, disc_split.y);
    var shape = vec3<f32>(0.0);
    for (var ch = 0; ch < 3; ch += 1) {
        let a = acos(clamp(dot(normalize(rd + up * shift[ch]), l), -1.0, 1.0)) / radius;
        shape[ch] = (1.0 - smoothstep(0.86, 1.1, a)) * (0.5 + 0.5 * sqrt(max(1.0 - a * a, 0.0)));
    }
    return u.light_color.rgb * u.light_color.w * transmittance(RG + u.forward.w, max(rd.y, -0.02)) * shape * cloud;
}

// 太阳周围的眩光：镜头（和眼睛）里的散射，大气的那部分天空层里已经有了（Mie 的前向散射）。光在镜头里散开，
// 盖在整张画面上——天、山、水面，还有站在前面的人物（actor.wgsl 按 Env 的 alpha 加），不是天上的一团亮雾。cloud 为云挡住太阳多少
fn light_glare(rd: vec3<f32>, cloud: f32) -> vec3<f32> {
    // 眩光围着看上去的太阳（折射抬高了 mirage.y）
    let flat_l = u.light_dir.xz / max(length(u.light_dir.xz), 1e-5);
    let l = at_elevation(flat_l, asin(clamp(u.light_dir.y, -1.0, 1.0)) + u.mirage.y);
    if (l.y < -0.04) {
        return vec3<f32>(0.0);
    }
    let c = max(dot(rd, l), 0.0);
    let a = acos(min(c, 1.0));
    let g = 1.4 / (1.0 + pow(a / 0.012, 2.0)) + 0.34 / (1.0 + pow(a / 0.07, 2.0)) + 0.05 / (1.0 + pow(a / 0.34, 2.0));
    let t = transmittance(RG + u.forward.w, max(l.y, 0.0));
    return u.light_color.rgb * t * g * (0.2 + 0.8 * cloud) * step(0.5, u.light_color.w);
}

// 山、地面收到的光比物理值亮多少：夜景里的眼睛适应了黑暗，地上的东西比天空暗一百倍就什么都看不见了
fn surface_gain() -> f32 {
    return u.haze.w;
}

// 地平线附近、朝这个方位的天空颜色：远山的空气透视就是往这个颜色走
fn horizon_color(rd: vec3<f32>) -> vec3<f32> {
    let flat_d = normalize(vec3<f32>(rd.x, 0.012, rd.z));
    return sky_view(flat_d);
}

fn ridge_at(rd: vec3<f32>) -> vec4<f32> {
    let az = atan2(rd.x, rd.z);
    return textureSampleLevel(ridges_t, clamped, vec2<f32>(az / RIDGE_RANGE * 0.5 + 0.5, 0.5), 0.0);
}

// 一层山：el 为这个方向的高度角正切，ridge 为山脊的高度角正切
fn mountain(i: i32, rd: vec3<f32>, el: f32, ridge: f32, px: f32) -> vec4<f32> {
    let cov = smoothstep(-px * 0.75, px * 0.75, ridge - el);
    if (cov <= 0.0 || ridge <= 0.0) {
        return vec4<f32>(0.0);
    }
    let km = LAYER_KM[i];
    let az = atan2(rd.x, rd.z);
    let fi = f32(i);
    // 山体的起伏：把方位角、高度角当坐标取噪声（近的山细节更大），算出一个表面法线
    let scale = 1.0 + fi * 0.65;
    let q = vec2<f32>(az * scale + fi * 0.37, el * scale * 5.0 + fi * 0.11);
    let n0 = textureSampleLevel(noise_t, wrapped, q, 0.0).r;
    let nx = textureSampleLevel(noise_t, wrapped, q + vec2<f32>(0.008, 0.0), 0.0).r;
    let ny = textureSampleLevel(noise_t, wrapped, q + vec2<f32>(0.0, 0.008), 0.0).r;
    let fine = textureSampleLevel(noise_t, wrapped, q * 3.7, 0.0).r;
    let slope = vec2<f32>(nx - n0, ny - n0) * 22.0;
    let n = normalize(vec3<f32>(slope.x, 0.5 + slope.y, -1.0));
    let ndl = saturate(dot(n, u.light_dir.xyz));
    // 雪：高处才有，一块一块的，陡的地方挂不住
    let height_k = saturate(el / max(ridge, 1e-4));
    let snow = smoothstep(0.0, 0.16, height_k - u.rock.w + (n0 - 0.5) * 0.9 + (fine - 0.5) * 0.45) * smoothstep(1.3, 0.3, length(slope));
    let albedo = mix(u.rock.rgb * (0.7 + 0.6 * fine), vec3<f32>(0.8, 0.84, 0.9), snow);
    let lit = albedo * (ground_light() * ndl + probe(vec3<f32>(n.x, max(n.y, 0.25), n.z)) * 0.9) / PI * surface_gain();
    let air = exp(-km / u.haze.z * 1.6);
    mountain_air = air;
    return vec4<f32>(mix(horizon_color(rd), lit, air), cov);
}

// 水面以上看到的一切：天、星、山。倒影也走这里，blur 把天空层的取样模糊一点
fn above(rd: vec3<f32>, uv: vec2<f32>, px: f32) -> vec3<f32> {
    let sky = scene_bicubic(uv);
    // 云挡掉身后天空的偏振；曙暮光线、地影把天压暗多少，偏振的那部分也暗多少
    let lit = sky_optics(rd, uv, sky.rgb, sky.a);
    pol_p = sky_view_pol(rd) * sky.a * min(luminance(lit) / max(luminance(sky.rgb), 1e-6), 1.0);
    var col = after_rain(rd, lit + ice_optics(rd, sky.a), sky.a);
    let el = rd.y / max(length(rd.xz), 1e-4);
    let night = stars(far_rd, px) * sky.a;
    col += night;
    // 给人物当环境时不要光盘：太阳的直射另外算（actor.wgsl），模糊进环境里就算了两遍。镜头的眩光在 fs_composite 里整张盖上
    if (!for_env) {
        col += light_disc(far_rd, sky.a);
    }
    // 贴水面的雾：太阳低时最美的一层
    let mist_k = u.haze.x * exp(-max(el, 0.0) / u.haze.y);
    col = mix(col, horizon_color(rd) * 1.08, saturate(mist_k * 0.8));
    let hp = horizon_pol(rd);
    pol_p = mix(pol_p, hp * 1.08, saturate(mist_k * 0.8));
    let ridge = ridge_at(rd);
    for (var i = 0; i < LAYERS; i += 1) {
        let m = mountain(i, rd, el, ridge[i], px);
        if (m.a > 0.0) {
            var c = m.rgb;
            // 山脚浸在雾里
            let foot = saturate(u.haze.x * exp(-max(el, 0.0) / (u.haze.y * (1.0 + f32(3 - i) * 0.5))));
            c = mix(c, horizon_color(rd) * 1.02, foot);
            col = mix(col, c, m.a);
            // 山本身漫反射不偏振，空气透视那部分是天光
            pol_p = mix(pol_p, mix(hp * (1.0 - mountain_air), hp * 1.02, foot), m.a);
        }
    }
    return col;
}

// 水面的斜率。波比一个像素的足迹还细时被 mipmap 平均掉（趋于 0），看不见的那部分斜率方差留给 water_variance
fn water_slope(xz: vec2<f32>, lod: f32) -> vec2<f32> {
    let t = u.time.x;
    let k = u.water.y;
    let a = textureSampleLevel(noise_t, wrapped, xz * k / 53.0 + vec2<f32>(t * 0.0033, t * 0.0013), lod - 1.2).ba - 0.5;
    let b = textureSampleLevel(noise_t, wrapped, xz.yx * k / 19.0 + vec2<f32>(-t * 0.0067, t * 0.0043), lod).ba - 0.5;
    let c = textureSampleLevel(noise_t, wrapped, xz * k / 7.1 + vec2<f32>(t * 0.011, -t * 0.0083), lod + 1.2).ba - 0.5;
    return (a * 0.9 + b * 0.55 + c * 0.32) * u.water.x;
}

// 雨点打出来的涟漪：水面上一个个扩散、衰减的圆环，返回斜率。比一个像素的足迹还细的就看不见了，只留下粗糙度
fn ripples(xz: vec2<f32>, foot: f32) -> vec2<f32> {
    let k = u.weather.x * (1.0 - smoothstep(0.05, 0.4, foot));
    if (k <= 0.0) {
        return vec2<f32>(0.0);
    }
    var sum = vec2<f32>(0.0);
    for (var o = 0; o < 2; o += 1) {
        let cell = 1.5 - 0.7 * f32(o);
        let g = xz / cell + f32(o) * 17.3;
        let base = floor(g - 0.5);
        for (var j = 0; j < 2; j += 1) {
            for (var i = 0; i < 2; i += 1) {
                let c = base + vec2<f32>(f32(i), f32(j));
                let h = hash22(c);
                let period = 0.9 + 0.9 * h.x;
                let phase = u.time.x / period + h.y * 7.0;
                let cycle = floor(phase);
                let age = (phase - cycle) * period;
                let d = (g - (c + 0.5 + (hash22(c + cycle) - 0.5) * 0.6)) * cell;
                let r = length(d);
                let x = (r - 0.05 - age * 0.45) / 0.15;
                sum += d / max(r, 1e-3) * sin(x * 6.2832) * exp(-x * x * 1.5 - age * 2.6);
            }
        }
    }
    return sum * 0.16 * k;
}

// 取一个方向的倒影：天空层竖着取三次（波面把一个像素的光从不同高度角反射过来），再盖上山
fn reflected(r: vec3<f32>, spread: f32, px: f32) -> vec3<f32> {
    let uv = screen_uv(r);
    let dv = spread / u.up.w * 0.5;
    let top = 0.004;
    let s0 = textureSampleLevel(scene_t, clamped, vec2<f32>(uv.x, max(uv.y, top)), 0.0);
    let s1 = textureSampleLevel(scene_t, clamped, vec2<f32>(uv.x, max(uv.y - dv, top)), 0.0);
    let s2 = textureSampleLevel(scene_t, clamped, vec2<f32>(uv.x, max(uv.y - dv * 2.2, top)), 0.0);
    var col = s0.rgb * 0.42 + s1.rgb * 0.36 + s2.rgb * 0.22;
    pol_p = sky_view_pol(r) * (s0.a * 0.42 + s1.a * 0.36 + s2.a * 0.22);
    col += stars(r, px * 1.6) * s0.a * 0.85;
    // 晕和弧的倒影
    col += ice_optics(r, s0.a);
    // 雨幕与彩虹的倒影
    col = after_rain(r, col, s0.a);
    let el = r.y / max(length(r.xz), 1e-4);
    let ridge = ridge_at(r);
    for (var i = 0; i < LAYERS; i += 1) {
        let m = mountain(i, r, el, ridge[i], px * 2.0 + spread * 0.5);
        if (m.a > 0.0) {
            col = mix(col, m.rgb, m.a);
            pol_p = mix(pol_p, horizon_pol(r) * (1.0 - mountain_air), m.a);
        }
    }
    return col;
}

fn shade_water(p: vec3<f32>, rd: vec3<f32>, dist_m: f32, px: f32) -> vec3<f32> {
    // 一个像素在水面上的足迹（米）：掠射时沿视线拉得很长
    let foot = px * dist_m * dist_m / max(u.forward.w * 1000.0, 1.0);
    let lod = clamp(log2(max(foot, 0.02) / 0.12), 2.2, 7.0);
    let slope = water_slope(p.xz * 1000.0, lod) + ripples(p.xz * 1000.0, foot);
    // 足迹里看不见的波：既把倒影抹开，也把太阳的闪光路拓宽
    let unresolved = saturate(lod / 7.0);
    let variance = u.water.z + 0.022 * u.water.x * unresolved + 0.012 * u.weather.x;
    let n = normalize(vec3<f32>(slope.x, 1.0, slope.y));
    var r = reflect(rd, n);
    r.y = max(abs(r.y), 0.0012);
    r = normalize(r);
    let cos_v = saturate(dot(-rd, n));
    let f = 0.02 + 0.98 * pow(1.0 - cos_v, 5.0);
    let refl = reflected(r, sqrt(variance) * 0.9, px);
    let deep = probe(vec3<f32>(0.0, 1.0, 0.0)) * u.sea.rgb;
    var col = mix(deep, refl, f);
    // 倒影的偏振：倒映的天空光（偏振方向 sky_axis(r)）按菲涅尔的穆勒矩阵反射（参考轴为入射面的法向 s，另一根轴 s × 光的方向，
    // 同 app 的 polar.wgsl）。亮度仍按上面的 f，偏振按精确的 r_s、r_p 与平均反射率之比
    let sp = fresnel_sp(cos_v, WATER_N);
    let fa = 0.5 * (sp.x * sp.x + sp.y * sp.y);
    let fb = 0.5 * (sp.x * sp.x - sp.y * sp.y);
    var s_axis = cross(-r, n);
    s_axis = select(normalize(cross(rd, vec3<f32>(0.0, 1.0, 0.0)) + vec3<f32>(1e-5, 0.0, 0.0)), s_axis / max(length(s_axis), 1e-6), length(s_axis) > 1e-5);
    let a_in = sky_axis(r);
    let x = dot(a_in, s_axis);
    let y = dot(a_in, cross(s_axis, -r));
    let qu_in = pol_p * vec2<f32>(x * x - y * y, 2.0 * x * y) / max(x * x + y * y, 1e-8);
    let q_out = (fb * luminance(refl) + fa * qu_in.x) / max(fa, 1e-6);
    let u_out = sp.x * sp.y * qu_in.y / max(fa, 1e-6);
    let half_angle = 0.5 * atan2(u_out, q_out);
    let a_out = cos(half_angle) * s_axis + sin(half_angle) * cross(s_axis, -rd);
    pol = screen_qu(a_out, length(vec2<f32>(q_out, u_out)) * f);
    // 太阳的闪光路：波面法线的分布（Beckmann）。朝着太阳的波面才把光反进眼睛，所以是一条竖着的光带，近处碎、远处连成片
    let l = u.light_dir.xyz;
    if (l.y > -0.03 && u.light_color.w > 0.5) {
        // 比水面法线更细的毛细波：每个小波面单独闪一下，光路才是碎的
        let xz = p.xz * 1000.0;
        let t = u.time.x;
        let g0 = textureSampleLevel(noise_t, wrapped, xz / 3.3 + vec2<f32>(t * 0.05, -t * 0.03), max(lod - 2.0, 0.0)).ba - 0.5;
        let g1 = textureSampleLevel(noise_t, wrapped, xz.yx / 1.7 + vec2<f32>(-t * 0.08, t * 0.06), max(lod - 1.0, 0.0)).ba - 0.5;
        let glint = normalize(n + vec3<f32>(g0.x + g1.x, 0.0, g0.y + g1.y) * 0.4 * (1.0 - unresolved));
        let h = normalize(l - rd);
        let hn = max(dot(h, glint), 0.02);
        let tan2 = (1.0 - hn * hn) / (hn * hn);
        let d = exp(-tan2 / (2.0 * variance)) / (2.0 * PI * variance * hn * hn * hn * hn);
        let spec = d * 0.25 / max(cos_v, 0.05) * (0.02 + 0.98 * pow(1.0 - saturate(dot(h, l)), 5.0));
        let glint_col = min(ground_light() * spec * cloud_shade(), vec3<f32>(2.2));
        col += glint_col;
        // 闪光：不偏振的阳光在小波面上反射，s 偏振（垂直于阳光与视线所在的面）占 (r_s² − r_p²)/(r_s² + r_p²)
        let gs = fresnel_sp(saturate(dot(h, l)), WATER_N);
        let g_deg = (gs.x * gs.x - gs.y * gs.y) / max(gs.x * gs.x + gs.y * gs.y, 1e-6);
        pol += screen_qu(scatter_axis(rd), g_deg * luminance(glint_col));
    }
    return col;
}

// 云挡住太阳的程度。原来太阳在画面里时取天空层上日心那个像素：云每 16 帧（调快时）才重算一遍，中间按风挪过来，
// 日心那一点挪着挪着就差了，重算时一下跳回去，眩光跟着整片一闪一闪（人物身上那层眩光也是）。现在与人物用同一个值
fn cloud_shade() -> f32 {
    return textureLoad(sun_t, vec2<i32>(0), 0).r;
}

fn shade_land(p: vec3<f32>, rd: vec3<f32>, dist_m: f32) -> vec3<f32> {
    let q = p.xz * 1000.0;
    // 雪地、沙地缓缓的起伏：只有低频，近处不要颗粒
    let lod = clamp(log2(dist_m * 0.004 + 0.5), 1.0, 7.0);
    let a = textureSampleLevel(noise_t, wrapped, q / 150.0, lod);
    let b = textureSampleLevel(noise_t, wrapped, q / 41.0, lod);
    let slope = (a.ba - 0.5) * 0.2 + (b.ba - 0.5) * 0.08;
    let n = normalize(vec3<f32>(slope.x, 1.0, slope.y));
    let albedo = u.land.rgb * (0.94 + 0.12 * a.r);
    let sky = probe(n);
    // 探针里极光的颜色很纯，整片地面都染成它就假了：地面还收到星光、月光这些看不出颜色的光
    let e = mix(vec3<f32>(luminance(sky)), sky, 0.62);
    let lit = albedo * (ground_light() * saturate(dot(n, u.light_dir.xyz)) * cloud_shade() + e) / PI * surface_gain();
    let air = exp(-dist_m * 0.001 / u.haze.z);
    pol_p = horizon_pol(rd) * (1.0 - air);
    return mix(horizon_color(rd), lit, air);
}

fn shoreline(x_km: f32) -> f32 {
    let n = textureSampleLevel(noise_t, wrapped, vec2<f32>(x_km * 3.1, 0.37), 2.0).r;
    let m = textureSampleLevel(noise_t, wrapped, vec2<f32>(x_km * 0.83, 0.71), 1.0).r;
    return u.water.w + ((n - 0.5) * 0.6 + (m - 0.5)) * u.land.w;
}

// 正在算人物用的环境（fs_env）
var<private> for_env: bool = false;

// 大气折射的表（refraction.rs，接在彩虹、华的表下面）：横轴看过去的仰角 REFRACT_LO..REFRACT_HI，两行。
// 第一行：出了大气以后的方向减看过去的仰角（g 绿；r、b 为红、蓝再减去绿），a 看到的是天（1）还是海（0）；
// 第二行：r 打到海面的视线在平海面上的等效方向，g 景物（天光、云、山）该按哪个方向画，都减看过去的仰角
const REFRACT_LO: f32 = -3.0 * DEG;
const REFRACT_HI: f32 = 12.0 * DEG;
const REFRACT_ROW0: f32 = 32.0;

// 一个像素的视线被空气弯过以后
struct Bent {
    // 景物（天光、云、山、晕）按这个方向画
    scene: vec3<f32>,
    // 太阳、星星这些无穷远的东西按这个方向（绿光）
    far: vec3<f32>,
    // 打到海面的视线在平海面上的等效方向
    sea: vec3<f32>,
    // 看到的是天的比例（海天交界处在 0、1 之间）
    sky: f32,
    // 红、蓝比绿多弯的（弧度，往天顶为正）
    split: vec2<f32>,
}

// 水平方向 h（单位向量）、仰角 e 的方向
fn at_elevation(h: vec2<f32>, e: f32) -> vec3<f32> {
    return vec3<f32>(h.x * cos(e), sin(e), h.y * cos(e));
}

// 热空气一缕缕往上冒，折射率跟着变：地平线一带（mirage.z 为中心、mirage.w 为半宽）的东西都在微微地抖，抖动的花纹慢慢往上走。
// 抖的是看过去的仰角，抖完再查表
fn shimmer(rd: vec3<f32>, e: f32) -> f32 {
    let half_band = max(u.mirage.w, 0.02 * DEG);
    let near = exp(-pow((e - u.mirage.z) / (half_band * 2.0), 2.0));
    let az = atan2(rd.x, rd.z);
    let t = u.time.x;
    let q = vec2<f32>(az * 9.0, (e - u.mirage.z) / half_band * 0.18 - t * 0.045);
    let n = textureSampleLevel(noise_t, wrapped, q, 0.0).r * 0.6 + textureSampleLevel(noise_t, wrapped, q * 2.3 + vec2<f32>(0.31, -t * 0.03), 0.0).r * 0.4;
    return e + u.mirage.x * near * (n - 0.5) * 2.0;
}

fn bent(rd: vec3<f32>) -> Bent {
    let flat_len = max(length(rd.xz), 1e-4);
    let h = rd.xz / flat_len;
    var e = atan2(rd.y, flat_len);
    if (u.mirage.x > 0.0) {
        e = shimmer(rd, e);
    }
    let x = clamp((e - REFRACT_LO) / (REFRACT_HI - REFRACT_LO), 0.0, 1.0);
    let a = textureSampleLevel(drops_t, clamped, vec2<f32>(x, (REFRACT_ROW0 + 0.5) / TABLE_ROWS), 0.0);
    let b = textureSampleLevel(drops_t, clamped, vec2<f32>(x, (REFRACT_ROW0 + 1.5) / TABLE_ROWS), 0.0);
    // 表以上折射按 cot e 往下掉；表以下的海面视线不弯
    let k = select(1.0, tan(REFRACT_HI) / tan(e), e > REFRACT_HI);
    var o: Bent;
    o.far = at_elevation(h, e + a.g * k);
    o.scene = at_elevation(h, e + b.g * k);
    o.sea = at_elevation(h, e + select(b.r, 0.0, e < REFRACT_LO));
    o.sky = select(select(a.a, 1.0, e > REFRACT_HI), 0.0, e < REFRACT_LO);
    o.split = vec2<f32>(a.r, a.b) * k;
    return o;
}

// 这一个像素里太阳、星星按哪个方向放，红、蓝比绿多弯多少（light_disc、stars 用）
var<private> far_rd: vec3<f32> = vec3<f32>(0.0, 1.0, 0.0);
var<private> disc_split: vec2<f32> = vec2<f32>(0.0);

// 看向海面（或近处的岸）：rd 为平海面上的等效方向
fn below(rd: vec3<f32>, px: f32) -> vec3<f32> {
    let h = u.forward.w;
    let t = h / -min(rd.y, -1e-6);
    let p = vec3<f32>(0.0, h, 0.0) + rd * t;
    let dist_m = t * 1000.0;
    let shore = shoreline(p.x);
    let wave_edge = smoothstep(-0.0016, 0.0016, p.z - shore);
    var c = vec3<f32>(0.0);
    pol = vec2<f32>(0.0);
    if (wave_edge > 0.0) {
        c = shade_water(p, rd, dist_m, px);
    }
    if (wave_edge < 1.0) {
        c = mix(shade_land(p, rd, dist_m), c, wave_edge);
        pol = mix(screen_qu(sky_axis(rd), pol_p), pol, wave_edge);
    }
    // 水面远处的雾
    let el = -rd.y / max(length(rd.xz), 1e-4);
    let mist = saturate(u.haze.x * 0.8 * exp(-el / (u.haze.y * 0.8)));
    pol = mix(pol, screen_qu(sky_axis(rd), horizon_pol(rd)), mist);
    return mix(c, horizon_color(rd), mist);
}

// 一个像素的线性辐亮度（曝光、色调映射之前）。px 为一个像素在高度角正切上的大小。
// 视线先过一遍大气折射（bent）：天、云、山按景物的方向，太阳、星星按出了大气的方向，海面按平海面上的落点；海天交界处两边按比例混
fn scene_color(uv: vec2<f32>, px: f32) -> vec3<f32> {
    let rd = camera_ray(uv);
    pol_view = rd;
    let b = bent(rd);
    far_rd = b.far;
    disc_split = b.split;
    var col = vec3<f32>(0.0);
    var p = vec2<f32>(0.0);
    if (b.sky > 0.0) {
        col = above(b.scene, screen_uv(b.scene), px) * b.sky;
        p = screen_qu(sky_axis(b.scene), pol_p) * b.sky;
    }
    if (b.sky < 1.0) {
        col += below(b.sea, px) * (1.0 - b.sky);
        p += pol * (1.0 - b.sky);
    }
    pol = p;
    return col;
}

// 合成按比窗口小的分辨率画、再放大时（common.wgsl 的 lens.z）：星星的 PSF 按画的像素宽，亮度按面积折回来，放大以后总的光不变
var<private> star_gain: f32 = 1.0;

// 合成画的分辨率是窗口的几倍
fn composite_scale() -> f32 {
    return select(1.0, u.lens.z, u.lens.z > 0.0);
}

@fragment
fn fs_composite(v: V) -> @location(0) vec4<f32> {
    let k = composite_scale();
    star_gain = k * k;
    var col = scene_color(v.uv, 2.0 * u.up.w / (u.resolution.y * k)) + light_glare(camera_ray(v.uv), cloud_shade());
    // 人物身后的雨按辐亮度混进去（见 rain.wgsl）：暗处亮、亮天上几乎看不见
    if (u.weather.x > 0.0) {
        let drop = drop_radiance();
        col = mix(col, drop, rain_mix(drop, col, far_rain(v.uv) * u.weather.x));
    }
    let graded = col * u.time.z * u.grade.rgb;
    return vec4<f32>(tonemap(graded), 1.0);
}

struct Polarized {
    @location(0) color: vec4<f32>,
    // 偏振：q、u（屏幕坐标，Q、U 除以亮度，见 pol），色调映射在这个像素的局部斜率 d ln Y_显示 / d ln L，a 不用
    @location(1) pol: vec4<f32>,
}

// sRGB 编码 → 线性（显示）
fn display_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

// 同 fs_composite（颜色逐位一样），再输出偏振与色调映射的斜率：偏振片按偏振把天空的光削掉 g 倍时，显示出来的不是 D·g，
// 而是 TM(g·L) ≈ D·g^slope（亮的云在色调映射的肩上，削一半光只暗一点）。斜率按 g = 1/2 的割线取（偏振片的增益在这一带）
@fragment
fn fs_composite_polar(v: V) -> Polarized {
    let k = composite_scale();
    star_gain = k * k;
    var col = scene_color(v.uv, 2.0 * u.up.w / (u.resolution.y * k)) + light_glare(camera_ray(v.uv), cloud_shade());
    // 人物身后的雨按辐亮度混进去（见 rain.wgsl）：暗处亮、亮天上几乎看不见
    if (u.weather.x > 0.0) {
        let drop = drop_radiance();
        let w = rain_mix(drop, col, far_rain(v.uv) * u.weather.x);
        col = mix(col, drop, w);
        pol *= 1.0 - w;
    }
    let graded = col * u.time.z * u.grade.rgb;
    let shown = tonemap(graded);
    let y1 = luminance(display_linear(shown));
    let y_half = luminance(display_linear(tonemap(graded * 0.5)));
    let slope = select(1.0, clamp(log2(max(y1, 1e-7) / max(y_half, 1e-7)), 0.0, 2.0), y1 > 1e-5);
    let qu = pol / max(luminance(col), 1e-6);
    let deg = length(qu);
    return Polarized(vec4<f32>(shown, 1.0), vec4<f32>(qu / max(deg, 1.0), slope, 0.0));
}

// 人物身后的雨：细、密、落得慢，越远越细越密，最远的一层糊成雨雾。线宽按画的像素量（窄过一个像素就闪烁、断成一截截），
// 放大以后宽了，亮度按宽度折回来。按辐亮度混进去以后在亮的天上看不见，比原来在显示颜色上叠的要浓一些
fn far_rain(uv: vec2<f32>) -> f32 {
    let s = uv * vec2<f32>(u.resolution.x / u.resolution.y, 1.0);
    let scale = composite_scale();
    let w = 1.1 / (u.resolution.y * scale);
    var k = rain_layer(s, 1.0, vec2<f32>(0.013, 0.2), 1.05, 0.45, w, 0.75, 0.0) * 0.42;
    k += rain_layer(s, 2.0, vec2<f32>(0.007, 0.13), 0.72, 0.4, w * 0.85, 0.8, 0.0) * 0.3;
    k += rain_layer(s, 3.0, vec2<f32>(0.004, 0.09), 0.46, 0.34, w * 0.75, 0.85, 0.0) * 0.2;
    k += rain_layer(s, 6.0, vec2<f32>(0.0025, 0.06), 0.3, 0.3, w * 0.7, 0.9, w * 0.6) * 0.12;
    return k * rain_veil(s) * scale;
}

// 人物用的环境（sky.rs 的 Env 最细一级，窗口的 1/8）：rgb 背景的线性辐亮度（不含光盘和镜头眩光），a 镜头眩光的亮度
// （颜色是阳光的，见 actor.wgsl 的 fs_actor）。一个像素管 8×8 个窗口像素，取 2×2 个点平均（星星、水面的碎光在这么粗的格子上本来就该平均掉）
@fragment
fn fs_env(v: V) -> @location(0) vec4<f32> {
    for_env = true;
    let px = 16.0 * u.up.w / u.resolution.y;
    let cloud = cloud_shade();
    var sum = vec4<f32>(0.0);
    for (var k = 0; k < 4; k += 1) {
        let o = vec2<f32>(f32(k & 1), f32(k >> 1)) - 0.5;
        let uv = v.uv + o * 4.0 / u.resolution.xy;
        sum += vec4<f32>(scene_color(uv, px), luminance(light_glare(camera_ray(uv), cloud)));
    }
    return sum * 0.25;
}
