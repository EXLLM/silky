// 偏振玻璃的视线那一遍（接在 optic_common.wgsl、optic.wgsl 后面）：颜色变换在 polar.wgsl 那一遍按格算好，
// 存在偏振图里（见 polar.wgsl 的 Columns、optic.rs 的 PolarView::map），这里读出来乘到透射过来的画面上。
// 偏振图与视线的像素一格对一格（同一个缩放比、整像素对齐），双线性读到的就是那一格；手机上一格两个像素，双线性插出来。
// 方解石（TWIN，见 polar_one.wgsl、polar_twin.wgsl 两条管线）有两个像：o 光、e 光各一张图、各落在画面的一处，按强度相加。
//
// 天空算着偏振时（u.pol_sky，见 app 的 gpu/sky.rs 的 SkyPolar），落点那里透过来的光里有一份是天空的光，它线偏振：
// - 天空占多少：窗口的 alpha 记着盖住天空的比例 A，界面都按预乘 alpha 盖上去，所以画面里天空那份正好是 (1 − A)·天空自己的颜色
//   （阴影、着色、半透明的面板都算对了：它们把天空那份按同样的 1 − a 压下去）。透过来的画面还按布光照亮过（光照图），
//   所以按落点那里原样的画面里天空占几成（按通道）去分透过来的颜色；
// - 天空的光透过膜按 Stokes 算（m·I + qm·Q + um·U），其余的光按不偏振算（m·c）；
// - 天空是 HDR 的，屏幕上的颜色是色调映射过的：膜把天空的光削掉 g 倍时，屏幕上是 D·g^slope 而不是 D·g（slope 见 silky_sky 的 composite.wgsl）

@group(0) @binding(8) var t_polar: texture_2d_array<f32>;
// 天空的偏振（r、g 为屏幕坐标里的 q、u，b 为色调映射的斜率）与天空自己的颜色（sRGB 编码），没算偏振时绑的是随便一格
@group(0) @binding(9) var t_sky_pol: texture_2d<f32>;
@group(0) @binding(10) var t_sky: texture_2d<f32>;

// 一个像：偏振图从第 k 层起的四层（方解石的 e 光从第 4 层起），落点 landing 处透过来的画面 through
fn image(p: vec2<f32>, landing: vec2<f32>, through: vec3<f32>, k: i32) -> vec3<f32> {
    let uv = map_uv(p);
    let c0 = textureSampleLevel(t_polar, s_bg, uv, k, 0.0);
    let c1 = textureSampleLevel(t_polar, s_bg, uv, k + 1, 0.0);
    let c2 = textureSampleLevel(t_polar, s_bg, uv, k + 2, 0.0);
    let m = mat3x3<f32>(c0.rgb, c1.rgb, c2.rgb);
    if (u.pol_sky.z <= 0.0) {
        return m * through;
    }
    let qm = vec3<f32>(c0.a, c1.a, c2.a);
    let um = textureSampleLevel(t_polar, s_bg, uv, k + 3, 0.0).rgb;
    let suv = (landing * u.scale - u.pol_sky.xy) * u.pol_sky.zw;
    let pol = textureSampleLevel(t_sky_pol, s_bg, suv, 0.0).xyz;
    let share = to_linear(textureSampleLevel(t_sky, s_bg, suv, 0.0).rgb) * (1.0 - tex_cover(landing)) / max(to_linear(tex_raw(landing)), vec3<f32>(1e-5));
    let sky = clamp(share, vec3<f32>(0.0), vec3<f32>(1.0)) * max(through, vec3<f32>(0.0));
    let rest = m * (through - sky);
    let lit = m * sky + (qm * pol.x + um * pol.y) * sky;
    let g = max(lit, vec3<f32>(0.0)) / max(sky, vec3<f32>(1e-6));
    return rest + sky * pow(g, vec3<f32>(pol.z));
}

fn map_uv(p: vec2<f32>) -> vec2<f32> {
    return (p - u.area.xy / u.scale - u.pol_map.xy) * u.pol_map.zw;
}

// 方解石两个像相加（相干长度之外，按强度）：o 光的像在 landing，e 光的像在 landing_e
fn transmitted(p: vec2<f32>, landing: vec2<f32>, through: vec3<f32>, landing_e: vec2<f32>, through_e: vec3<f32>) -> vec3<f32> {
    if (!TWIN) {
        return image(p, landing, through, 0);
    }
    return image(p, landing, through, 0) + image(p, landing_e, through_e, 4);
}

// 方解石 e 光的像错开多少（偏振图第 4、8 层的 a，见 polar.wgsl 的 fs_map、fs_map_e）
fn image_shift(p: vec2<f32>) -> vec2<f32> {
    if (!TWIN) {
        return vec2<f32>(0.0);
    }
    let uv = map_uv(p);
    return vec2<f32>(textureSampleLevel(t_polar, s_bg, uv, 3, 0.0).a, textureSampleLevel(t_polar, s_bg, uv, 7, 0.0).a);
}

// 膜把天空的光的偏振改掉了：写出去的 alpha 不再接着记天空（上面再叠一块偏振玻璃时按不偏振算）
fn passes_sky() -> f32 {
    return 0.0;
}
