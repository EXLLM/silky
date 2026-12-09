// 光学玻璃（optic.rs）的公共部分：参数、形状的距离场、实体的几何、玻璃里的光线追踪、光谱分段。
// 视线那一遍（optic.wgsl）与光照烘焙（optic_bake.wgsl）各自接在它后面（silky_shader::join）。
//
// 玻璃是一块实体，长度单位是逻辑像素：
// - 底面是平的，悬在画面上方 gap 处（隔一层空气，见 look.w）；
// - 侧壁是竖直的，高 W（厚度，optics.z）；
// - 顶上一层倒角帽，高 b·H(t/b)（b 为倒角宽度，t = −d 为离边缘的深度，H 为圆角方形截面）：
//   z_top = gap + a·h·(W + b·H(t/b))，a 为显现的程度（玻璃从零长出来时整块按它压扁，菲涅尔反射也按它淡入），
//   h 为这块形状的高度倍数（见 depth）：小的东西（分段控件、按钮）整块压矮，不是一根比自己还高的玻璃柱；
//   倒角的宽度不变，压矮的只是高度，小东西是一块平缓的透镜
// 视线与光线走的是同一块实体、同一个追踪器（trace_inside）：在底面、侧壁、顶面上按精确的菲涅尔分叉，
// 全反射时折回来；走大的那一支，另一支（侧壁上透出去的那一点）单独记下

struct Optic {
    // 绘制范围（窗口设备像素）：x、y、宽、高
    area: vec4<f32>,
    // 窗口目标的设备像素尺寸、缩放比（设备像素 / 逻辑像素）、形状个数
    viewport: vec2<f32>,
    scale: f32,
    count: f32,
    // 背景拷贝的有效区域（设备像素）与它在纹理里占的归一化范围
    region: vec4<f32>,
    uv: vec4<f32>,
    // 折射率（d 线）、阿贝数（界面上的数，真实的阿贝数是它的 1/DISPERSION_GAIN）、厚度 W、倒角宽度
    optics: vec4<f32>,
    // 显现的程度（0..1）、融合半径、光照方向（弧度，0 朝右、逆时针）、底面离画面多高
    look: vec4<f32>,
    // 布光：主光源、柔光箱、穹顶各占画面照度的几成（加起来为 1）；反射开着为 1
    rig: vec4<f32>,
    // 主光源离天顶的角、角半径，柔光箱离天顶的角、角半径（弧度）
    rig_dir: vec4<f32>,
    // 光照图：细的一格多少逻辑像素、粗的一格多少逻辑像素、有没有（0 / 1）、绘制范围边上渐渐退回 1 的宽度（逻辑像素）
    lmap: vec4<f32>,
    // 细、粗两张光照图用到的那块在纹理里的 u、v 上限
    lmap_uv: vec4<f32>,
    // 亮度场盖住的那块（窗口设备像素）：玻璃外接矩形再伸出一圈视线读得到的范围，不是整个绘制范围（见 optic.rs 的 lit_rect）
    lit: vec4<f32>,
    // 着色（sRGB 编码，a 不用）
    tint: vec4<f32>,
    // 着色的浓度、玻璃外的投影强度（倍数），未用 ×2
    post: vec4<f32>,
    // 玻璃底下那层遮罩（同 glass.wgsl）
    unveil: vec4<f32>,
    // 反射率分段（见 glass_optics::Bands::split）：p = M·ρ 的四行（xyz），w 为零空间向量 k 的四个分量
    split: array<vec4<f32>, 4>,
    // 各段的颜色（线性 sRGB，按通道归一），w 为这一段蓝端的光谱位置
    band: array<vec4<f32>, 4>,
    // 各形状：中心 x、y，半宽、半高（逻辑像素，窗口坐标）
    rects: array<vec4<f32>, 8>,
    // 各形状：圆角半径、倒角倍数、易读性、边框宽度（0 为实心）
    shapes: array<vec4<f32>, 8>,
    // 各形状的高度倍数（第 i 块在 depth[i / 4][i % 4]）：实体总高不超过短边一半的 DEPTH_RATIO 倍（见 optic.rs 的 depth_scale）
    depth: array<vec4<f32>, 2>,
    // 偏振玻璃（polar.wgsl；光学玻璃全为 0）：
    // 底面、顶面有没有偏振膜（0 / 1），底面、顶面膜的透光轴（弧度，屏幕平面里，0 朝右、逆时针）
    pol_film: vec4<f32>,
    // 竖直穿过整块最厚处、应力为峰值时的光程差（nm），钢化网格的间距（逻辑像素，0 为没有钢化），应力随离边的深度变化的范围 L（逻辑像素），钢化的强度（边缘为 1）
    pol_stress: vec4<f32>,
    // 偏振膜在线性 sRGB 三个通道上的等效 k1、k2（见 polar_optics::Film，w 不用）
    pol_k1: vec4<f32>,
    pol_k2: vec4<f32>,
    // 傅里叶表：Γ 一格多少 nm、多少格、载波的波数（1/nm）、表一行多宽
    pol_lut: vec4<f32>,
    // 偏振图盖住的那块（逻辑像素，相对绘制范围的左上角）：左上角 x、y，宽、高的倒数（见 optic.rs 的 polar_place）
    pol_map: vec4<f32>,
    // 天空算着偏振时（optic.rs 的 sky_rows）：天空贴在窗口的哪个矩形里（设备像素）：x、y、宽的倒数、高的倒数；没有时全为 0。
    // 这时窗口的 alpha 记着每处盖住天空的比例（app 的 gpu/sky.rs 的 SkyPolar），玻璃写出去的 alpha 也按它接着记（见 optic.wgsl 的 fs）
    pol_sky: vec4<f32>,
    // 偏振玻璃的材料（polar.wgsl 的 STRESSED、CALCITE、QUARTZ）、石英竖直穿过最厚处转过的角（弧度，589nm）、
    // 方解石光轴在屏幕平面里倒向的方位角、光轴与板面法线的夹角（弧度）
    pol_crystal: vec4<f32>,
    // 按压（app 的 gpu/polar_touch.rs）：按在哪（逻辑像素，窗口坐标）、按的那一圈的光程差（nm，0 为没按）、那一圈的半径（逻辑像素）
    pol_press: vec4<f32>,
    // 旋光表（polar_optics::Rotation）：ρ 一格多少弧度、多少格、载波（相位 = ρ·它）、表从纹理的第几行起（接在傅里叶表下面）
    pol_rot: vec4<f32>,
    // 偏振图一逻辑像素几格（设备像素的缩放比，手机上一半，见 optic.rs 的 place_polar），其余不用
    pol_grid: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: Optic;

// 色散放大：界面上的阿贝数是真实值的这么多倍（与旧的液态玻璃同一套数，同一个阿贝数散得一样开）
const DISPERSION_GAIN: f32 = 3.8;
const LAMBDA_D: f32 = 0.5876;
const LAMBDA_F: f32 = 0.4861;
const LAMBDA_C: f32 = 0.6563;
const LAMBDA_RED: f32 = 0.7;
const LAMBDA_BLUE: f32 = 0.4;
// 玻璃里最多走几步（每次碰到底面、侧壁、顶面算一步）
const MAX_EVENTS: i32 = 6;

// ———— 形状：距离场与它的一阶、二阶导数（与 glass.wgsl 相同） ————

struct Field {
    d: f32,
    g: vec2<f32>,
    h: mat2x2<f32>,
}

fn outer2(a: vec2<f32>, b: vec2<f32>) -> mat2x2<f32> {
    return mat2x2<f32>(a * b.x, a * b.y);
}

fn box_field(p: vec2<f32>, b: vec2<f32>, r0: f32) -> Field {
    let r = min(r0, min(b.x, b.y));
    let a = abs(p);
    let w = a - b + r;
    let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    if (all(w > vec2<f32>(0.0))) {
        let l = length(w);
        let n = s * w / l;
        return Field(l - r, n, (mat2x2<f32>(1.0, 0.0, 0.0, 1.0) - outer2(n, n)) * (1.0 / max(l, 0.5)));
    }
    let along_x = w.x > w.y;
    let g = select(vec2<f32>(0.0, s.y), vec2<f32>(s.x, 0.0), along_x);
    return Field(max(w.x, w.y) - r, g, mat2x2<f32>(0.0, 0.0, 0.0, 0.0));
}

fn shape_field(p: vec2<f32>, i: i32) -> Field {
    let c = p - u.rects[i].xy;
    let r = u.shapes[i].x;
    var f = box_field(c, u.rects[i].zw, r);
    let ring = u.shapes[i].w;
    if (ring > 0.0) {
        let inner = box_field(c, max(u.rects[i].zw - ring, vec2<f32>(0.0)), max(r - ring, 0.0));
        if (-inner.d > f.d) {
            f = Field(-inner.d, -inner.g, inner.h * -1.0);
        }
    }
    return f;
}

// 三次多项式的光滑并集（C²），见 glass.wgsl 的 scene
fn scene(p: vec2<f32>) -> Field {
    var f = Field(1e5, vec2<f32>(0.0), mat2x2<f32>(0.0, 0.0, 0.0, 0.0));
    let k = max(u.look.y, 1e-3) * 1.5;
    let n = i32(u.count);
    for (var i = 0; i < 8; i += 1) {
        if (i >= n) {
            break;
        }
        let fi = shape_field(p, i);
        if (i == 0) {
            f = fi;
            continue;
        }
        let s = max(k - abs(fi.d - f.d), 0.0) / k;
        let w = 0.5 * s * s;
        let dg = fi.g - f.g;
        let fold = outer2(dg, dg) * (s / k);
        if (fi.d < f.d) {
            f = Field(fi.d - k * s * s * s / 6.0, mix(fi.g, f.g, w), fi.h * (1.0 - w) + f.h * w - fold);
        } else {
            f = Field(f.d - k * s * s * s / 6.0, mix(f.g, fi.g, w), f.h * (1.0 - w) + fi.h * w - fold);
        }
    }
    return f;
}

// 距离与混合后的参数（x 为距离，yzw 为高度倍数、倒角倍数、易读性；融合处按权重混合）
fn scene_lite(p: vec2<f32>) -> vec4<f32> {
    var d = 1e5;
    var at = vec3<f32>(0.0);
    let k = max(u.look.y, 1e-3) * 1.5;
    let n = i32(u.count);
    for (var i = 0; i < 8; i += 1) {
        if (i >= n) {
            break;
        }
        let di = shape_field(p, i).d;
        let ai = vec3<f32>(u.depth[i / 4][i % 4], u.shapes[i].yz);
        if (i == 0) {
            d = di;
            at = ai;
            continue;
        }
        let s = max(k - abs(di - d), 0.0) / k;
        let w = 0.5 * s * s;
        at = select(mix(at, ai, w), mix(ai, at, w), di < d);
        d = min(d, di) - k * s * s * s / 6.0;
    }
    return vec4<f32>(d, at);
}

// ———— 实体 ————

// 圆角方形截面 H(x) = (1 − (1 − x)⁴)^¼ 与它的斜率（x 为离边缘的深度，倒角宽度为 1）
fn profile_height(x: f32) -> f32 {
    let v = 1.0 - clamp(x, 0.0, 1.0);
    return sqrt(sqrt(max(1.0 - v * v * v * v, 0.0)));
}

fn profile_slope(x: f32) -> f32 {
    let v = 1.0 - clamp(x, 0.0, 1.0);
    let base = max(1.0 - v * v * v * v, 1e-4);
    return v * v * v * pow(base, -0.75);
}

fn gap() -> f32 {
    return u.look.w;
}

// 这一处侧壁的高度（lite 见 scene_lite）
fn walls_at(lite: vec4<f32>) -> f32 {
    return u.optics.z * u.look.x * lite.y;
}

// 倒角宽度（这一处的倍数混合过）
fn bevel_at(lite: vec4<f32>) -> f32 {
    return max(u.optics.w * lite.z, 1.0);
}

// 顶面在 q 处的高度（q 在玻璃外时为侧壁顶的高度）
fn top_z(q: vec2<f32>) -> f32 {
    let lite = scene_lite(q);
    let b = bevel_at(lite);
    return gap() + u.look.x * lite.y * (u.optics.z + b * profile_height(max(-lite.x, 0.0) / b));
}

// 顶面在 q 处朝上的单位法线：z = gap + a·h·(W + b·H(−d/b))，∇z = −a·h·H′·∇d（融合处 h 的变化不算）
fn top_normal(q: vec2<f32>) -> vec3<f32> {
    let lite = scene_lite(q);
    let b = bevel_at(lite);
    let t = max(-lite.x, 0.0);
    if (t >= b) {
        return vec3<f32>(0.0, 0.0, 1.0);
    }
    let f = scene(q);
    return normalize(vec3<f32>(f.g * (u.look.x * lite.y * profile_slope(t / b)), 1.0));
}

// 侧壁在 q 处朝外的单位法线（水平）
fn wall_normal(q: vec2<f32>) -> vec3<f32> {
    let g = scene(q).g;
    let l = length(g);
    return vec3<f32>(select(vec2<f32>(1.0, 0.0), g / l, l > 1e-6), 0.0);
}

// ———— 光学 ————

// 射到界面上（入射角余弦 ci，折射率比 eta = 对面 / 这边）的反射率：s、p 两个偏振各算一遍再平均（单个界面）；超过临界角为 1
fn fresnel(ci: f32, eta: f32) -> f32 {
    let c = clamp(ci, 0.0, 1.0);
    let st2 = (1.0 - c * c) / (eta * eta);
    if (st2 >= 1.0) {
        return 1.0;
    }
    let ct = sqrt(1.0 - st2);
    let rs = (c - eta * ct) / (c + eta * ct);
    let rp = (eta * c - ct) / (eta * c + ct);
    return 0.5 * (rs * rs + rp * rp);
}

// 单位方向 d 射到朝着它来的单位法线 n 上、折射率比 eta：折射方向（全反射时调用方先查过，这里不会走到）
fn bend_dir(d: vec3<f32>, n: vec3<f32>, eta: f32) -> vec3<f32> {
    let c = -dot(d, n);
    let k = 1.0 / eta;
    let st2 = k * k * (1.0 - c * c);
    return normalize(d * k + n * (k * c - sqrt(max(1.0 - st2, 0.0))));
}

// 光谱位置 f（0 为 700nm，1 为 400nm）处的折射率：柯西公式过 d 线的折射率，n_F − n_C = (n_d − 1)/阿贝数。
// 视线里阿贝数按界面上的数除以 DISPERSION_GAIN（色散放大，透过倒角的彩边看得见，与旧的液态玻璃一致）
fn index_at(f: f32) -> f32 {
    return index_with(f, DISPERSION_GAIN);
}

// 同 index_at，色散放大 gain 倍。照明（optic_bake.wgsl）不放大：放大过的四段焦散落得很开，合成一团团纯色的光斑
fn index_with(f: f32, gain: f32) -> f32 {
    let ior = u.optics.x;
    let abbe = max(u.optics.y / gain, 1.0);
    let b = (ior - 1.0) / abbe / (1.0 / (LAMBDA_F * LAMBDA_F) - 1.0 / (LAMBDA_C * LAMBDA_C));
    let red = 1.0 / (LAMBDA_RED * LAMBDA_RED);
    let blue = 1.0 / (LAMBDA_BLUE * LAMBDA_BLUE);
    return max(ior + b * (red + f * (blue - red) - 1.0 / (LAMBDA_D * LAMBDA_D)), 1.0);
}

// ———— 偏振 ————

// 关掉时每个面上 s、p 先平均成一个反射率（旧的做法），留着对比
const POLARIZED: bool = true;

// 光的偏振：Stokes 向量 s =（I、Q、U、V），参考方向 e 垂直于光线方向 d：Q 是沿 e 与沿 e × d 两个线偏振的强度之差，U 是 ±45° 两个之差。
// 每个面上 s、p 两个偏振的反射率差得很多（掠射时 p 几乎全透、s 反射掉一大半），透过一个面的光就偏振了，下一个面上要按它的 s、p 分别算：
// 先平均再逐面相乘，斜射时差出好几成（折射率 2.4、80° 进出一块平板：0.32 对 0.41）
struct Pol {
    s: vec4<f32>,
    e: vec3<f32>,
}

// 沿 d 走的自然光，强度 w
fn unpolarized(d: vec3<f32>, w: f32) -> Pol {
    let a = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(d.x) > 0.9);
    return Pol(vec4<f32>(w, 0.0, 0.0, 0.0), normalize(cross(d, a)));
}

// 偏振光 p 沿单位方向 d 射到界面上（朝着它来的单位法线 n，折射率比 eta = 对面 / 这边），反射（back）或透射出去的那一支。
// 参考方向先转到入射面的法向 s = d × n（Q、U 跟着转 2φ）；s 也垂直于出去的方向，接着当它的参考方向。
// 另一根轴按 s × d 取（进、出各按自己的方向），菲涅尔的振幅系数就是 fresnel 里的 rs、rp（正入射反射时 rp = −rs：反射把 U、V 翻号）。
// 全反射时 rs、rp 的模都是 1，只差一个相位：U、V 之间转过这个相位差。透射时返回的 I 为 0
fn pol_at(p: Pol, d: vec3<f32>, n: vec3<f32>, eta: f32, back: bool) -> Pol {
    var st = p.s;
    var e = p.e;
    let x = cross(d, n);
    let l = length(x);
    // 正入射时 s、p 一样，哪个方向当 s 都行
    if (l > 1e-6) {
        let s = x / l;
        let cp = dot(s, e);
        let sp = dot(s, cross(e, d));
        let cos2 = cp * cp - sp * sp;
        let sin2 = 2.0 * cp * sp;
        st = vec4<f32>(st.x, st.y * cos2 + st.z * sin2, st.z * cos2 - st.y * sin2, st.w);
        e = s;
    }
    let c = clamp(-dot(d, n), 0.0, 1.0);
    let st2 = (1.0 - c * c) / (eta * eta);
    // 穆勒矩阵：I、Q 一块 [[a, b], [b, a]]，U、V 一块 [[cu, −su], [su, cu]]
    var a = 0.0;
    var b = 0.0;
    var cu = 0.0;
    var su = 0.0;
    if (st2 >= 1.0) {
        if (!back) {
            return Pol(vec4<f32>(0.0), e);
        }
        // cosθt = i·k：rs = (c − iηk)/(c + iηk)，rp = (ηc − ik)/(ηc + ik)，模都是 1；
        // rs·conj(rp) = (c − iηk)²·(ηc + ik)² / (|c + iηk|²·|ηc + ik|²) 的实部、虚部就是 cos、sin 相位差（不用反三角）
        let k = sqrt(st2 - 1.0);
        let s2 = vec2<f32>(c * c - eta * eta * k * k, -2.0 * eta * c * k) / (c * c + eta * eta * k * k);
        let p2 = vec2<f32>(eta * eta * c * c - k * k, 2.0 * eta * c * k) / (eta * eta * c * c + k * k);
        a = 1.0;
        cu = s2.x * p2.x - s2.y * p2.y;
        su = s2.x * p2.y + s2.y * p2.x;
    } else {
        let ct = sqrt(1.0 - st2);
        let rs = (c - eta * ct) / (c + eta * ct);
        let rp = (eta * c - ct) / (eta * c + ct);
        if (back) {
            a = 0.5 * (rs * rs + rp * rp);
            b = 0.5 * (rs * rs - rp * rp);
            cu = rs * rp;
        } else {
            let ts = 1.0 - rs * rs;
            let tp = 1.0 - rp * rp;
            a = 0.5 * (ts + tp);
            b = 0.5 * (ts - tp);
            cu = sqrt(ts * tp);
        }
    }
    if (!POLARIZED) {
        return Pol(vec4<f32>(a * st.x, 0.0, 0.0, 0.0), e);
    }
    return Pol(vec4<f32>(a * st.x + b * st.y, b * st.x + a * st.y, cu * st.z - su * st.w, su * st.z + cu * st.w), e);
}

// 从这边（折射率 eta 的玻璃里）射到界面上（入射角余弦 ci）会不会全反射
fn traps(ci: f32, eta: f32) -> bool {
    return (1.0 - ci * ci) * eta * eta >= 1.0;
}

// ———— 玻璃里的光线追踪 ————

// 走出玻璃的方式
const OUT_BOTTOM: i32 = 0;
const OUT_WALL: i32 = 1;
const OUT_TOP: i32 = 2;
const LOST: i32 = 3;

struct Exit {
    // 出来的地方与方向（空气里）
    o: vec3<f32>,
    d: vec3<f32>,
    // 这一支的权重
    w: f32,
    kind: i32,
    // 侧壁上分出去透到外面的那一支（只记第一次）：出来的地方、方向、权重（0 为没有）
    side_o: vec3<f32>,
    side_d: vec3<f32>,
    side_w: f32,
    // 从底面透出去时反射回去的那一支（第二个面的反射）：反射的地方、方向（往上）、权重（视线为占主支的份额，光线为强度；0 为没有）
    ghost_o: vec3<f32>,
    ghost_d: vec3<f32>,
    ghost_w: f32,
}

// 二维上从 p 沿单位方向 dir 走到边缘（距离场过 0）的距离，不超过 limit 时返回，否则 1e9。p 在玻璃里面。
// 按距离场的绝对值步进（光滑并集在融合处略低估距离，乘 0.9；至少半个像素），跨过之后二分 6 次
fn wall_hit(p: vec2<f32>, dir: vec2<f32>, limit: f32) -> f32 {
    var s = 0.0;
    var prev = 0.0;
    for (var k = 0; k < 40; k += 1) {
        let d = scene_lite(p + dir * s).x;
        if (d >= 0.0) {
            var lo = prev;
            var hi = s;
            for (var j = 0; j < 6; j += 1) {
                let mid = 0.5 * (lo + hi);
                if (scene_lite(p + dir * mid).x >= 0.0) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return lo;
        }
        if (s > limit) {
            return 1e9;
        }
        prev = s;
        s += max(-d * 0.9, 0.5);
    }
    return 1e9;
}

// 往上走的光线（d.z > 0）在玻璃里碰到顶面的参数距离，不超过 limit；没碰到为 1e9。
// 步长按离顶面还差多高：顶面要是平的，走 差/d.z 正好碰到；倒角往外是往下斜的，会早一点碰到，所以只走六成（至少半个像素）。
// 跨过之后二分。一个像素一步地走的话，困在里面来回弹的光一次要走几十步，一组线程都陪着它等
fn top_hit(o: vec3<f32>, d: vec3<f32>, limit: f32) -> f32 {
    var s = 0.0;
    var prev = 0.0;
    for (var k = 0; k < 48; k += 1) {
        let q = o + d * s;
        let room = top_z(q.xy) - q.z;
        if (room <= 0.0) {
            var lo = prev;
            var hi = s;
            for (var j = 0; j < 6; j += 1) {
                let mid = 0.5 * (lo + hi);
                let m = o + d * mid;
                if (m.z >= top_z(m.xy)) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return lo;
        }
        if (s > limit) {
            return 1e9;
        }
        prev = s;
        s += clamp(0.6 * room / d.z, 0.5, 24.0);
    }
    return 1e9;
}

// 在玻璃（折射率 eta）里从 o 沿 d 走，直到出去。p0 为进来时的偏振（视线、光线都是从顶面透进来的那一支），每个面上按它的 s、p 分别算。每碰到一个面：
// - 超过临界角时全反射，接着走；
// - 否则反射率 R 很小，透出去的那一支是主支（底面、顶面上透出去就结束；侧壁上透到外面）；
// - 侧壁上 R 过半（掠射）时反射的是主支，透到外面的那一支记成 side（只记第一次）。
// weighted 为 true（光线）时权重就是这一支偏振光的强度（p0 的强度算在里面），丢掉的那一支（透出去时少掉的那点反射）就没了；
// 为 false（视线）时只有记成 side 的那一支从主支里分走，其余丢掉的份额算进主支（倒着看，它们看到的东西与主支差不多）。
// 从底面透出去时，反射回去的那一支（第二个面的反射）记成 ghost：它往上走、从顶面出去，看到的是布光，与主支不一样，视线单独算它
fn trace_inside(o0: vec3<f32>, d0: vec3<f32>, eta: f32, weighted: bool, p0: Pol) -> Exit {
    var ex: Exit;
    ex.side_w = 0.0;
    ex.side_o = vec3<f32>(0.0);
    ex.side_d = vec3<f32>(0.0, 0.0, -1.0);
    ex.ghost_w = 0.0;
    ex.ghost_o = vec3<f32>(0.0);
    ex.ghost_d = vec3<f32>(0.0, 0.0, 1.0);
    var o = o0;
    var d = d0;
    var pol = p0;
    // 视线的主支份额（weighted 时不用）
    var w = 1.0;
    for (var i = 0; i < MAX_EVENTS; i += 1) {
        // 往下走碰到底面、往上走碰到顶面
        var t_flat = 1e9;
        var up = false;
        let h = length(d.xy);
        if (d.z < -1e-6) {
            t_flat = (o.z - gap()) / -d.z;
        } else if (d.z > 1e-6) {
            up = true;
            let room = (gap() + u.look.x * (u.optics.z + u.optics.w * 4.0) - o.z) / d.z;
            t_flat = top_hit(o, d, room);
        }
        var t_wall = 1e9;
        if (h > 1e-5) {
            let limit = select(1e9, t_flat * h, t_flat < 1e8);
            let s = wall_hit(o.xy, d.xy / h, limit);
            if (s < 1e8) {
                t_wall = s / h;
            }
        }
        if (t_wall >= 1e8 && t_flat >= 1e8) {
            break;
        }
        if (t_wall < t_flat) {
            o = o + d * t_wall;
            let n = wall_normal(o.xy);
            let out = pol_at(pol, d, -n, 1.0 / eta, false);
            // 这一束（已经偏振了）在这里的反射率
            let r = 1.0 - out.s.x / max(pol.s.x, 1e-20);
            if (r >= 0.5) {
                if (out.s.x > 0.0 && ex.side_w <= 0.0) {
                    ex.side_o = o;
                    ex.side_d = bend_dir(d, -n, 1.0 / eta);
                    ex.side_w = select(w * (1.0 - r), out.s.x, weighted);
                    w *= r;
                }
                pol = pol_at(pol, d, -n, 1.0 / eta, true);
                d = reflect(d, n);
                // 往里挪一点，下一步的距离场从里面算起
                o = vec3<f32>(o.xy - n.xy * 0.02, o.z);
                continue;
            }
            ex.o = o;
            ex.d = bend_dir(d, -n, 1.0 / eta);
            ex.w = select(w, out.s.x, weighted);
            ex.kind = OUT_WALL;
            return ex;
        }
        o = o + d * t_flat;
        var n = vec3<f32>(0.0, 0.0, 1.0);
        if (up) {
            n = top_normal(o.xy);
        }
        // 朝着光线来的那一侧的法线
        let facing = select(n, -n, up);
        if (traps(-dot(d, facing), eta)) {
            pol = pol_at(pol, d, facing, 1.0 / eta, true);
            d = reflect(d, facing);
            continue;
        }
        let out = pol_at(pol, d, facing, 1.0 / eta, false);
        if (!up) {
            ex.ghost_o = o;
            ex.ghost_d = reflect(d, facing);
            let back = pol.s.x - out.s.x;
            ex.ghost_w = select(w * back / max(pol.s.x, 1e-20), back, weighted);
        }
        ex.o = o;
        ex.d = bend_dir(d, facing, 1.0 / eta);
        ex.w = select(w, out.s.x, weighted);
        ex.kind = select(OUT_BOTTOM, OUT_TOP, up);
        return ex;
    }
    ex.o = o;
    ex.d = d;
    ex.w = select(w, pol.s.x, weighted);
    ex.kind = LOST;
    return ex;
}

// 空气里从 o 沿 d 往下走到画面（z = 0）的落点；朝上走（d.z ≥ 0）时没有落点，返回 o
fn land(o: vec3<f32>, d: vec3<f32>) -> vec2<f32> {
    if (d.z >= -1e-6) {
        return o.xy;
    }
    return o.xy + d.xy * (o.z / -d.z);
}

// ———— 光谱 ————

// 反射率分段（glass_optics::Bands::split）：线性 RGB ρ 分到四段，Σ ρ_b·band[b] = ρ。
// 解在直线 p + t·k 上，t 夹进让每段都在 [0, 1] 里的区间（空的时取中点）
fn split_bands(rho: vec3<f32>) -> vec4<f32> {
    let p = vec4<f32>(dot(u.split[0].xyz, rho), dot(u.split[1].xyz, rho), dot(u.split[2].xyz, rho), dot(u.split[3].xyz, rho));
    let k = vec4<f32>(u.split[0].w, u.split[1].w, u.split[2].w, u.split[3].w);
    let safe = select(k, vec4<f32>(1e-6), abs(k) < vec4<f32>(1e-6));
    let a = -p / safe;
    let z = (vec4<f32>(1.0) - p) / safe;
    let lo4 = select(min(a, z), vec4<f32>(-1e9), abs(k) < vec4<f32>(1e-6));
    let hi4 = select(max(a, z), vec4<f32>(1e9), abs(k) < vec4<f32>(1e-6));
    let lo = max(max(lo4.x, lo4.y), max(lo4.z, lo4.w));
    let hi = min(min(hi4.x, hi4.y), min(hi4.z, hi4.w));
    let t = select(0.5 * (lo + hi), clamp(0.0, lo, hi), lo <= hi);
    return p + t * k;
}

// 四段合回线性 RGB
fn join_bands(b: vec4<f32>) -> vec3<f32> {
    return u.band[0].rgb * b.x + u.band[1].rgb * b.y + u.band[2].rgb * b.z + u.band[3].rgb * b.w;
}

// 各段中间的光谱位置
fn band_mid(i: i32) -> f32 {
    let lo = select(0.0, u.band[max(i - 1, 0)].w, i > 0);
    return 0.5 * (lo + u.band[i].w);
}
