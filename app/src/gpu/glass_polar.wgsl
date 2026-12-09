// 偏振液态（接在 glass.wgsl 后面，再接 polar_one.wgsl 或 polar_twin.wgsl）：液态玻璃同样换成带应力的玻璃或晶体、贴偏振膜。
// 颜色变换与偏振光学共用一张偏振图：同样的形状、参数按光学玻璃的实体算（app 的 gpu/optic.rs 的 liquid_polar、polar.wgsl 的 fs_map）。
// 两种实体在中间平的地方一样（竖直穿过、厚度、应力都一样），倒角的轮廓不同，那一圈的膜与应力按光学玻璃的光路算，乘在液态玻璃折过的画面上。
// 液态玻璃的颜色是 sRGB 编码的，颜色变换在线性光里乘；天空的偏振、方解石的两个像同 polar_view.wgsl

@group(0) @binding(6) var t_polar: texture_2d_array<f32>;
// 天空的偏振（r、g 为屏幕坐标里的 q、u，b 为色调映射的斜率）与天空自己的颜色（sRGB 编码），没算偏振时绑的是随便一格
@group(0) @binding(7) var t_sky_pol: texture_2d<f32>;
@group(0) @binding(8) var t_sky: texture_2d<f32>;

// 偏振图按整块的绘制范围摆放：切片的 area 上缘挪过 light.z，退回去
fn map_uv(p: vec2<f32>) -> vec2<f32> {
    return (p - (u.area.xy - vec2<f32>(0.0, u.light.z)) / u.scale - u.pol_map.xy) * u.pol_map.zw;
}

// 背景拷贝在 q 处的 alpha：天空算着偏振时窗口的 alpha 记着盖住天空的比例（同 over_backdrop 的读法，镜像折回）
fn cover_at(q: vec2<f32>) -> f32 {
    let span = max(u.region.zw - 1.0, vec2<f32>(1.0));
    let a = q * u.scale - u.region.xy - 0.5;
    let f = a - 2.0 * span * floor(a / (2.0 * span));
    return textureSampleLevel(t_bg, s_bg, (span - abs(f - span) + 0.5) / u.region.zw * u.uv.xy, 0.0).a;
}

// 一个像（线性光）：偏振图从第 k 层起的四层，落点 landing 处透过来的画面 through（同 polar_view.wgsl 的 image）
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
    let share = to_linear(textureSampleLevel(t_sky, s_bg, suv, 0.0).rgb) * (1.0 - cover_at(landing)) / max(to_linear(tex_raw(landing)), vec3<f32>(1e-5));
    let sky = clamp(share, vec3<f32>(0.0), vec3<f32>(1.0)) * max(through, vec3<f32>(0.0));
    let rest = m * (through - sky);
    let lit = m * sky + (qm * pol.x + um * pol.y) * sky;
    let g = max(lit, vec3<f32>(0.0)) / max(sky, vec3<f32>(1e-6));
    return rest + sky * pow(g, vec3<f32>(pol.z));
}

// 透过来的画面 c（sRGB 编码）透过膜与应力之后：方解石两个像按强度相加。
// 切片还没入场、在渐隐里时（light.w < 1）按它淡回没贴膜的样子：偏振图是按整块的显现算的
fn polarize(p: vec2<f32>, landing: vec2<f32>, c: vec3<f32>, landing_e: vec2<f32>, c_e: vec3<f32>) -> vec3<f32> {
    var out = image(p, landing, to_linear(c), 0);
    if (TWIN) {
        out += image(p, landing_e, to_linear(c_e), 4);
    }
    return mix(c, to_gamma(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0))), clamp(u.light.w, 0.0, 1.0));
}

// 方解石 e 光的像错开多少（偏振图第 4、8 层的 a）
fn image_shift(p: vec2<f32>) -> vec2<f32> {
    if (!TWIN) {
        return vec2<f32>(0.0);
    }
    let uv = map_uv(p);
    return vec2<f32>(textureSampleLevel(t_polar, s_bg, uv, 3, 0.0).a, textureSampleLevel(t_polar, s_bg, uv, 7, 0.0).a);
}

// 膜把天空的光的偏振改掉了：写出去的 alpha 不再接着记天空
fn passes_sky() -> f32 {
    return 0.0;
}
