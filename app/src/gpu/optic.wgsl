// 光学玻璃的视线那一遍（接在 optic_common.wgsl 后面）。先有一遍 fs_lit：
// - 亮度场：每帧把背景拷贝那一块被照亮的画面算成一张四段的辐亮度（L_b = ρ_b·E_b/(1 − ρ_b·R)，线性光，Rgba16Float），
//   再逐级 2×2 平均出线性的 mip 金字塔（optic_mip.wgsl）。透过玻璃看到的、倒角里映出的旁边的画面、侧壁透出去的那一支，
//   读的都是它：乘积在积分里面（先照亮再平均，不是分别平均再相乘），过滤都在线性光里；
// 然后每个像素（fs）：
// - 玻璃外面：画面按光照图被照亮（投影、焦散、导光带落到外面的亮）；光照图在这里与 1 差不到半个 LSB 时原样输出背景（逐位一致）；
// - 玻璃里面：竖直往下的视线在顶面按菲涅尔分成反射（布光与旁边的画面）和透射；透射的那支在实体里走（trace_inside），
//   红、蓝两端各走一遍，落到画面上的两点之间按光谱切成几个窗口，每个窗口在亮度场上读一次；
//   每个面上按偏振（Stokes 向量）分 s、p 算；底面反射回去、从顶面出去的那一支（第二个面的反射）看布光，是顶面高光旁边一道淡淡的重影；
// - 读多大一块由协方差定：像素的足迹 J·Jᵀ（J 取相邻像素落点之差，硬件的 dpdxFine，任何光路都一样）加上这个光谱窗口沿色散方向的那一段，
//   开平方成两根半轴交给 textureSampleGrad，硬件按 mip 与各向异性积分。外缘一个像素挤进几十个像素的画面也不混叠、不闪；
//   相邻像素走的不是同一支（一个折回来、一个没折）时那一边按一个像素算；
// - 偏振玻璃在透射那一支上再乘一个按偏振算的颜色变换（transmitted，见 polar.wgsl；光学玻璃接 optic_plain.wgsl，原样返回）；
// - 线性光里算完，最后编码一次，不透明地输出（不靠硬件混合：外缘的覆盖率在线性光里混）

@group(0) @binding(1) var t_bg: texture_2d<f32>;
@group(0) @binding(2) var s_bg: sampler;
// 光谱的累积权重（同 glass.wgsl 的 t_spectrum）
@group(0) @binding(3) var t_spectrum: texture_2d<f32>;
// 光照图：细的那张是主光源四段的照度，粗的那张 r 为柔光箱、g 为穹顶（都按没有玻璃时为 1）
@group(0) @binding(4) var t_fine: texture_2d<f32>;
@group(0) @binding(5) var t_coarse: texture_2d<f32>;
// 亮度场（fs_lit 写的，带 mip）与读它的采样器（镜像折回、三线性、各向异性）。fs_lit 那一遍不绑这两个
@group(0) @binding(6) var t_lit: texture_2d<f32>;
@group(0) @binding(7) var s_lit: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    let p = u.area.xy + unit * u.area.zw;
    return vec4<f32>(p / u.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// 盖住整个目标的一个三角形（亮度场那一遍）
@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// ———— 背景 ————

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}

// 背景拷贝在逻辑像素 q 处原样的颜色（sRGB 编码，遮罩还在）。伸到有效区域外时镜像折回
fn tex_raw(q: vec2<f32>) -> vec3<f32> {
    let span = max(u.region.zw - 1.0, vec2<f32>(1.0));
    let a = q * u.scale - u.region.xy - 0.5;
    let f = a - 2.0 * span * floor(a / (2.0 * span));
    let dev = span - abs(f - span) + 0.5;
    return textureSampleLevel(t_bg, s_bg, dev / u.region.zw * u.uv.xy, 0.0).rgb;
}

// 背景拷贝在 q 处的 alpha：天空算着偏振时（pol_sky）是那里盖住天空的比例；没算时窗口的 alpha 没有意义，按 1
fn tex_cover(q: vec2<f32>) -> f32 {
    if (u.pol_sky.z <= 0.0) {
        return 1.0;
    }
    let span = max(u.region.zw - 1.0, vec2<f32>(1.0));
    let a = q * u.scale - u.region.xy - 0.5;
    let f = a - 2.0 * span * floor(a / (2.0 * span));
    let dev = span - abs(f - span) + 0.5;
    return textureSampleLevel(t_bg, s_bg, dev / u.region.zw * u.uv.xy, 0.0).a;
}

// 透过玻璃看到的背景（线性光）：揭掉遮罩
fn tex_lin(q: vec2<f32>) -> vec3<f32> {
    let c = tex_raw(q);
    return to_linear(mix(c, max(c - u.unveil.rgb, vec3<f32>(0.0)) / u.unveil.a, u.look.x));
}

// ———— 光照 ————

// 画面上 q 处的照度（四段，没有玻璃时为 1）与玻璃把漫反射上来的光挡回去的份额 R
struct Lit {
    e: vec4<f32>,
    r: f32,
}

fn light_at(q: vec2<f32>) -> Lit {
    if (u.lmap.z < 0.5) {
        return Lit(vec4<f32>(1.0), 0.0);
    }
    let local = q - u.area.xy / u.scale;
    let fd = vec2<f32>(textureDimensions(t_fine));
    let cd = vec2<f32>(textureDimensions(t_coarse));
    let tf = clamp(local / u.lmap.x, vec2<f32>(0.5), u.lmap_uv.xy * fd - 0.5);
    let tc = clamp(local / u.lmap.y, vec2<f32>(0.5), u.lmap_uv.zw * cd - 0.5);
    let key = textureSampleLevel(t_fine, s_bg, tf / fd, 0.0);
    let coarse = textureSampleLevel(t_coarse, s_bg, tc / cd, 0.0);
    // 绘制范围边上渐渐退回 1（最外面一个像素正好是 1）：影子伸出范围的那截（还没按布光算影响范围）不在边上切出一道直线
    let edge = min(min(local.x, local.y), min(u.area.z / u.scale - local.x, u.area.w / u.scale - local.y));
    let k = smoothstep(1.0, 1.0 + u.lmap.w, edge) * u.look.x;
    let e = u.rig.x * key + vec4<f32>(u.rig.y * coarse.r + u.rig.z * coarse.g);
    return Lit(mix(vec4<f32>(1.0), e, k), (1.0 - coarse.g) * k);
}

// 被照亮的画面在 q 处四段的辐亮度（按画面原样为 1 的单位）
fn lit_bands(q: vec2<f32>) -> vec4<f32> {
    let rho = split_bands(tex_lin(q));
    let l = light_at(q);
    return rho * l.e / max(vec4<f32>(1.0) - rho * l.r, vec4<f32>(1e-3));
}

fn spectral_cdf(f: f32) -> vec3<f32> {
    return textureSampleLevel(t_spectrum, s_bg, vec2<f32>((clamp(f, 0.0, 1.0) * 64.0 + 0.5) / 65.0, 0.5), 0.0).rgb;
}

// 光谱窗口 [f0, f1] 落在第 b 段的那部分的颜色权重：两头各夹进这一段，夹到段边上时累积权重取段边的值
fn band_weight(b: i32, f0: f32, f1: f32, c0: vec3<f32>, c1: vec3<f32>) -> vec3<f32> {
    let lo = select(0.0, u.band[max(b - 1, 0)].w, b > 0);
    let hi = u.band[b].w;
    var below = vec3<f32>(0.0);
    for (var i = 0; i < 4; i += 1) {
        if (i < b) {
            below += u.band[i].rgb;
        }
    }
    let above = below + u.band[b].rgb;
    let a0 = select(select(c0, above, f0 > hi), below, f0 < lo);
    let a1 = select(select(c1, above, f1 > hi), below, f1 < lo);
    return a1 - a0;
}

// 亮度场的一格对着背景拷贝的一格：纹素 (0, 0) 是窗口设备像素 lit.xy
@fragment
fn fs_lit(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return lit_bands((u.lit.xy + pos.xy) / u.scale);
}

// 足迹的两根半轴（设备像素）：协方差 [[xx, xy], [xy, yy]] 开平方（特征分解）
fn axes(xx: f32, xy: f32, yy: f32) -> mat2x2<f32> {
    let t = 0.5 * (xx + yy);
    let dd = sqrt(max(0.25 * (xx - yy) * (xx - yy) + xy * xy, 0.0));
    let l1 = t + dd;
    let l2 = max(t - dd, 0.0);
    var e1 = select(vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), yy > xx);
    if (abs(xy) > 1e-8) {
        e1 = normalize(vec2<f32>(l1 - yy, xy));
    }
    return mat2x2<f32>(e1 * sqrt(l1), vec2<f32>(-e1.y, e1.x) * sqrt(l2));
}

// 亮度场在逻辑像素 q 处、足迹为 g 的两根半轴（设备像素）那么大一块的平均
fn lit_grad(q: vec2<f32>, g: mat2x2<f32>) -> vec4<f32> {
    let uv = (q * u.scale - u.lit.xy) / u.lit.zw;
    return textureSampleGrad(t_lit, s_lit, uv, g[0] / u.lit.zw, g[1] / u.lit.zw);
}

// q 处宽 width（设备像素）的一块被照亮的画面（线性 RGB，不分色）
fn lit_rgb(q: vec2<f32>, width: f32) -> vec3<f32> {
    return join_bands(lit_grad(q, mat2x2<f32>(width, 0.0, 0.0, width)));
}

// 透射过来的画面：落点在红端 y_r、蓝端 y_b 之间（逻辑像素），像素的足迹两列 ja、jb（设备像素）。
// 两端之间按光谱等分成 n 个窗口（每个窗口在画面上占一段 seg），每个窗口在亮度场上读一次，读的那块 = 足迹 ⊕ 这一段；
// 这一窗落在哪几段光谱里，就用那几段的辐亮度乘各自的颜色权重（累积权重两头相减）
fn seen(y_r: vec2<f32>, y_b: vec2<f32>, ja: vec2<f32>, jb: vec2<f32>) -> vec3<f32> {
    let disp = (y_b - y_r) * u.scale;
    let spread = length(disp);
    let n = select(1.0, clamp(ceil(spread / 1.5), 2.0, 12.0), spread >= 0.5);
    let seg = disp / n;
    let g = axes(ja.x * ja.x + jb.x * jb.x + seg.x * seg.x, ja.x * ja.y + jb.x * jb.y + seg.x * seg.y, ja.y * ja.y + jb.y * jb.y + seg.y * seg.y);
    if (n < 1.5) {
        return join_bands(lit_grad(0.5 * (y_r + y_b), g));
    }
    var sum = vec3<f32>(0.0);
    var total = vec3<f32>(0.0);
    for (var k = 0.0; k < n; k += 1.0) {
        let l = lit_grad(mix(y_r, y_b, (k + 0.5) / n), g);
        let f0 = k / n;
        let f1 = (k + 1.0) / n;
        let c0 = spectral_cdf(f0);
        let c1 = spectral_cdf(f1);
        for (var b = 0; b < 4; b += 1) {
            let w = band_weight(b, f0, f1, c0, c1);
            sum += w * l[b];
            total += w;
        }
    }
    return sum / max(total, vec3<f32>(1e-3));
}

// ———— 布光 ————

// 反射方向在当前像素内的变化。硬件差分跟着屏幕上的 2×2 分组走，玻璃挪一个像素就会换一对取样点，高光随之跳动。
fn reflection_span(p: vec2<f32>, offset: vec2<f32>) -> vec3<f32> {
    let down = vec3<f32>(0.0, 0.0, -1.0);
    return reflect(down, top_normal(p + offset)) - reflect(down, top_normal(p - offset));
}

// 朝着光源的方向（屏幕平面上，单位长；屏幕的 y 朝下）
fn toward_light() -> vec2<f32> {
    return vec2<f32>(cos(u.look.z), -sin(u.look.z));
}

// 一块圆盘光源（离天顶 zenith、角半径 radius、占画面照度 share）在方向 r 上的辐亮度（按白纸为 1 的单位）：
// 圆盘按同样立体角的高斯近似，像素里方向的方差 spread2 把它放宽、峰值按面积压低（能量不变）。
// 辐亮度 L 满足 L·Ω·cosθ = share（Ω ≈ π·radius²），白纸的辐亮度是 1/π，所以按白纸为 1 是 π·L
fn disk(r: vec3<f32>, zenith: f32, radius: f32, share: f32, spread2: f32) -> f32 {
    let l = vec3<f32>(toward_light() * sin(zenith), cos(zenith));
    let c = clamp(dot(r, l), -1.0, 1.0);
    let theta2 = 2.0 * (1.0 - c);
    let s2 = 0.5 * radius * radius;
    let wide = s2 + spread2;
    return share / (radius * radius * cos(zenith)) * exp(-0.5 * theta2 / wide) * (s2 / wide);
}

// 从顶面 at 处朝方向 r 看出去的辐亮度（线性 RGB）：朝上是布光（均匀的穹顶加两块圆盘），朝下落到旁边被照亮的画面上，
// 落得越远，方向在像素里转过的那点角度（方差 spread2）在画面上扫过的范围越大
fn env(at: vec3<f32>, r: vec3<f32>, spread2: f32) -> vec3<f32> {
    let sky = u.rig.z + disk(r, u.rig_dir.x, u.rig_dir.y, u.rig.x, spread2) + disk(r, u.rig_dir.z, u.rig_dir.w, u.rig.y, spread2);
    if (r.z >= 0.0) {
        return vec3<f32>(sky);
    }
    let q = land(at, r);
    let reach = length(q - at.xy) / max(-r.z, 0.05);
    return lit_rgb(q, 1.0 + reach * sqrt(12.0 * spread2) * u.scale);
}

// 走出玻璃之后看到的（不分色）：落到画面上的读被照亮的画面，朝上出去的看布光
fn beyond(ex: Exit) -> vec3<f32> {
    if (ex.kind == OUT_TOP || (ex.kind == OUT_WALL && ex.d.z >= 0.0)) {
        return env(ex.o, ex.d, 0.0);
    }
    return lit_rgb(land(ex.o, ex.d), 1.0);
}

fn side_of(ex: Exit) -> vec3<f32> {
    if (ex.side_w <= 0.0) {
        return vec3<f32>(0.0);
    }
    if (ex.side_d.z >= 0.0) {
        return env(ex.side_o, ex.side_d, 0.0);
    }
    return lit_rgb(land(ex.side_o, ex.side_d), 1.0);
}

// 关掉时不算第二个面的反射（旧的做法：底面反射回去的那点算进透过来的画面），留着对比
const GHOST: bool = true;

// 底面反射回去的那一支（ex.ghost，权重 w 占主支的份额）从顶面出去看到的布光（rgb）与它的份额（w）：玻璃板上那道淡淡的重影，
// 平的地方它出去的方向与顶面的反射一样，错开一点（厚度 × 斜率），亮度是顶面反射的那么多。重影不分色（红、蓝两端的权重平均，按红端的路走一次），
// 出口取反射处正上方顶面那一层的高度（一步，不迭代：倒角上差一点点，重影只有百分之几亮），那里的法线折出去；
// 出不去（全反射，困在里面）时为 0，份额留在主支
fn ghost_of(ex: Exit, w: f32, eta: f32, spread2: f32) -> vec4<f32> {
    if (!GHOST || w <= 0.0 || ex.ghost_d.z <= 0.0) {
        return vec4<f32>(0.0);
    }
    let d = ex.ghost_d;
    let q = ex.ghost_o + d * max(top_z(ex.ghost_o.xy) - ex.ghost_o.z, 0.0) / d.z;
    let n = top_normal(q.xy);
    let ci = dot(d, n);
    if (ci <= 0.0 || traps(ci, eta)) {
        return vec4<f32>(0.0);
    }
    // 出去的方向朝上，布光与出口的位置无关
    return vec4<f32>(env(q, bend_dir(d, -n, 1.0 / eta), spread2), w * (1.0 - fresnel(ci, 1.0 / eta)));
}

// 线性 RGB 收进能显示的范围，色相不变：某个通道为负（四段的光谱分得很开、出了 sRGB 的色域）时往同亮度的灰收到正好为 0；
// 比 1 亮（焦散、高光）时按超出多少往白里收：最亮的通道到 1，其余跟着往 1 靠。不是逐通道截断（那样一道彩色的焦散截成纯黄、纯红）
fn displayable(c: vec3<f32>) -> vec3<f32> {
    let y = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    var v = c;
    let lo = min(v.r, min(v.g, v.b));
    if (lo < 0.0) {
        v = select(vec3<f32>(0.0), mix(vec3<f32>(y), v, y / (y - lo)), y > 0.0);
    }
    let hi = max(v.r, max(v.g, v.b));
    if (hi > 1.0) {
        v = mix(v / hi, vec3<f32>(1.0), 1.0 - 1.0 / hi);
    }
    return v;
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = pos.xy / u.scale;
    let a = u.look.x;
    let lite = scene_lite(p);
    let d = lite.x;
    let inside = d < 0.5 / u.scale && a > 0.0;

    // 顶面的法线与透射的两端（红、蓝）走出玻璃的样子；在玻璃外面落点就是自己
    var n = vec3<f32>(0.0, 0.0, 1.0);
    var ex_r: Exit;
    var ex_b: Exit;
    ex_r.kind = OUT_BOTTOM;
    ex_r.o = vec3<f32>(p, 0.0);
    ex_r.d = vec3<f32>(0.0, 0.0, -1.0);
    ex_r.w = 1.0;
    ex_r.side_w = 0.0;
    ex_r.ghost_w = 0.0;
    ex_b = ex_r;
    var top = 0.0;
    if (inside) {
        top = top_z(p);
        n = top_normal(p);
        let o = vec3<f32>(p, top);
        let eta_r = index_at(0.0);
        let eta_b = index_at(1.0);
        // 倒着走的视线也按偏振算（光路可逆：对不分偏振的眼睛，从哪头算都一样），从顶面透进去时就偏振了
        let down = vec3<f32>(0.0, 0.0, -1.0);
        ex_r = trace_inside(o, bend_dir(down, n, eta_r), eta_r, false, pol_at(unpolarized(down, 1.0), down, n, eta_r, false));
        ex_b = trace_inside(o, bend_dir(down, n, eta_b), eta_b, false, pol_at(unpolarized(down, 1.0), down, n, eta_b, false));
    }
    let y_r = land(ex_r.o, ex_r.d);
    let y_b = land(ex_b.o, ex_b.d);
    // 足迹：相邻像素落点之差（设备像素）。走的不是同一支的那一边按一个像素算
    let branch = f32(ex_r.kind) * 4.0 + select(0.0, 1.0, ex_r.side_w > 0.0) + select(0.0, 2.0, inside);
    let mid = 0.5 * (y_r + y_b) * u.scale;
    let dx = dpdxFine(mid);
    let dy = dpdyFine(mid);
    let bx = dpdxFine(branch);
    let by = dpdyFine(branch);
    let ja = select(vec2<f32>(1.0, 0.0), dx, bx == 0.0 && length(dx) < 64.0);
    let jb = select(vec2<f32>(0.0, 1.0), dy, by == 0.0 && length(dy) < 64.0);
    // 没显现：背景原样
    if (a <= 0.0) {
        return vec4<f32>(tex_raw(p), tex_cover(p));
    }
    let m = clamp(0.5 - d * u.scale, 0.0, 1.0);

    // 玻璃外面：被照亮的画面（玻璃外的部分按投影强度）；光照图与 1 差不到半个 LSB 时逐位原样
    var outside = vec3<f32>(0.0);
    // 天空算着偏振时写出去的 alpha（盖住天空的比例 = 1 − 透出天空的比例 sky_out、sky_in）：玻璃外面按光照压暗多少天空就少多少，
    // 玻璃里面跟着落点那里的，再扣掉侧壁、重影、顶面反射、着色那几份（它们不是透过来的天空）
    var sky_out = 0.0;
    var sky_in = 0.0;
    if (m < 1.0) {
        var l = light_at(p);
        l.e = mix(vec4<f32>(1.0), l.e, u.post.y);
        l.r *= u.post.y;
        let dev = max(max(abs(l.e.x - 1.0), abs(l.e.y - 1.0)), max(max(abs(l.e.z - 1.0), abs(l.e.w - 1.0)), l.r));
        if (m <= 0.0 && dev < 1.0 / 4096.0) {
            return vec4<f32>(tex_raw(p), tex_cover(p));
        }
        let raw = tex_raw(p);
        let rho = split_bands(to_linear(raw));
        outside = join_bands(rho * l.e / max(vec4<f32>(1.0) - rho * l.r, vec4<f32>(1e-3)));
        if (u.pol_sky.z > 0.0) {
            sky_out = (1.0 - tex_cover(p)) * min(luminance(outside) / max(luminance(to_linear(raw)), 1e-6), 1.0);
        }
    }

    var c = outside;
    if (m > 0.0) {
        let rdir = reflect(vec3<f32>(0.0, 0.0, -1.0), n);
        let half_pixel = 0.5 / u.scale;
        var spread2 = 0.0;
        if (-d < bevel_at(lite) + half_pixel && (u.rig.w > 0.0 || ex_r.ghost_w + ex_b.ghost_w > 0.0)) {
            let rx = reflection_span(p, vec2<f32>(half_pixel, 0.0));
            let ry = reflection_span(p, vec2<f32>(0.0, half_pixel));
            spread2 = (dot(rx, rx) + dot(ry, ry)) / 12.0;
        }
        // 透射：两端都落在画面上时按光谱窗口积分；有一端从顶面、侧壁出去看到布光时两端各算一半（不分色）
        var through: vec3<f32>;
        let content = ex_r.kind != OUT_TOP && ex_b.kind != OUT_TOP && !(ex_r.kind == OUT_WALL && ex_r.d.z >= 0.0) && !(ex_b.kind == OUT_WALL && ex_b.d.z >= 0.0);
        if (content) {
            through = seen(y_r, y_b, ja, jb);
        } else {
            through = 0.5 * (beyond(ex_r) + beyond(ex_b));
        }
        // 侧壁上透到外面的那一支、底面反射回去从顶面出去的那一支（两端各一半）
        let sw = 0.5 * (ex_r.side_w + ex_b.side_w);
        let g = ghost_of(ex_r, 0.5 * (ex_r.ghost_w + ex_b.ghost_w), index_at(0.0), spread2);
        let base = through;
        through = through * (1.0 - sw - g.w) + 0.5 * (ex_r.side_w * side_of(ex_r) + ex_b.side_w * side_of(ex_b)) + g.w * g.rgb;
        // 方解石：e 光的像落在错开 shift 的地方，在那里再读一次画面（侧壁、重影两个像共用）；别的玻璃 shift 是常数 0，这段编译时就去掉了
        let landing = 0.5 * (y_r + y_b);
        let shift = image_shift(p);
        var through_e = through;
        if (content && (shift.x != 0.0 || shift.y != 0.0)) {
            through_e = through + (seen(y_r + shift, y_b + shift, ja, jb) - base) * (1.0 - sw - g.w);
        }
        // 偏振玻璃：膜与应力双折射按偏振乘上一个颜色变换，天空的偏振从落点那里读（polar_view.wgsl）；光学玻璃原样（optic_plain.wgsl）
        through = transmitted(p, landing, through, landing + shift, through_e);
        // 顶面的反射：菲涅尔按显现淡入；高光关着时不反射
        let f = fresnel(n.z, index_at(0.5)) * a * u.rig.w;
        var inner = through * (1.0 - f) + env(vec3<f32>(p, top), rdir, spread2) * f;
        // 着色（不是物理的一层：对话框的颜色按浓度盖上去，同旧的液态玻璃）
        inner = mix(inner, to_linear(u.tint.rgb), u.post.x * a);
        c = mix(outside, inner, m);
        if (u.pol_sky.z > 0.0 && content) {
            sky_in = (1.0 - tex_cover(landing)) * (1.0 - sw - g.w) * (1.0 - f) * (1.0 - u.post.x * a) * passes_sky();
        }
    }
    var cover = 1.0;
    if (u.pol_sky.z > 0.0) {
        cover = 1.0 - mix(sky_out, sky_in, m);
    }
    return vec4<f32>(to_gamma(displayable(c)), cover);
}
