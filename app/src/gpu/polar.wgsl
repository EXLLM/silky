// 偏振玻璃（Material::Polar）：光学玻璃的同一块实体，材料换成带残余应力的玻璃（应力双折射）、方解石或石英，底面、顶面可以各贴一张偏振膜。
// - 应力玻璃：残余应力（边缘层、钢化网格）加上按压（press_at）；
// - 方解石：o 光、e 光分成两个像（split_image、walk_off），各一张偏振图，视线那一遍在两个落点各读一次画面（polar_view.wgsl 的 TWIN）；
// - 石英：旋光（rotate），按旋光表精确积分。
// 接在 optic_common.wgsl 后面。沿透射那一支的光路再走一遍，按偏振算出一个 3×3 的颜色变换（transfer）。
// 它只取决于几何与参数，与底下画的是什么无关，所以单独一遍（vs_map、fs_map）按玻璃的外接矩形每个设备像素算一次，
// 存进偏振图（矩阵的三列与对偏振光的响应，见 Columns），几何、参数不变就一直用（optic.rs 的 PolarView::map）；
// 视线那一遍只读它乘上去（polar_view.wgsl）。放在视线那一遍里算的话，光是这段代码在着色器里（寄存器多了）整遍就慢一倍。
//
// 光从画面出发往上走到眼睛，视线倒着走：沿视线每碰到一个元件，就把“眼睛看到的强度 = m·S”里的协向量 m 往光源那头推一步
// （m ← Mᵀ·m，M 是这个元件的穆勒矩阵）。画面的光不偏振，推到头取 m 的第一个分量就是透过率。
// - 每个界面按菲涅尔的 s、p 分开算（同 pol_at，全反射时 U、V 之间转过相位差）；
// - 偏振膜是二向色的：沿透光轴透 k1，垂直的漏 k2，按通道各一个数（见 polar_optics::Film），所以协向量按红、绿、蓝各一列；
// - 应力玻璃每一段是一片波片：快轴与光程差 Γ 由这一段中点的应力张量在垂直于光线的平面上的主应力定。
//   第一段（竖直穿过玻璃的那一段）按光谱精确积分：在它这里把协向量拆成常数、cos δ、sin δ 三份，各自接着往下推，
//   最后 I_k = Σ_j c_j·(A_k·δ_kj + B_k·Re F_kj(Γ) + C_k·Im F_kj(Γ))，F 查傅里叶表（polar_optics::Fourier）；
//   之后的段（倒角里全反射、横着走的长路，光程差远超相干长度）用光谱平均过的波片（只取 F 的对角）。
// 第四个通道是对照：同一条路只算菲涅尔（没有膜、没有应力）。光学玻璃那边透射的份额已经按菲涅尔记过账，
// 这里只把“膜与应力多出来的那部分”乘上去：颜色变换 = 偏振的结果 / 对照。没有膜、没有应力时是单位阵（逐位不变）
//
// 应力场来自一个艾里应力函数 φ：σxx = ∂²φ/∂y²、σyy = ∂²φ/∂x²、σxy = −∂²φ/∂x∂y，平衡方程自动成立，
// φ 与它的法向导数在边上都是 0，所以边上没有外力（自由边界）。φ = g(t)，只在离边 L 以内变（s = t/L，t 为离边的深度）：
// - 边缘压应力层：φ = g(t)，g′ = −t(1 − s)³、g″ = −(1 − s)²(1 − 4s)：贴着边沿着边压（L/4 以内）、再往里转成拉，合力为 0；
// L 不超过圆角半径（optic.rs 的 edge_reach）：圆角圆心那里距离场的等值线缩成一点、曲率无穷大，g′ 在那之前已经是 0，应力处处有限；
// g 到 L 是 C²（应力连续），L 以外应力为 0

// 傅里叶表（polar_optics::Fourier，Rgba32Float，按 textureLoad 读）
@group(0) @binding(8) var t_fourier: texture_2d<f32>;

// ———— 协向量 ————

// 三个通道与对照一起推：矩阵的第 i 列是协向量的第 i 个分量，四个通道（红、绿、蓝、只有菲涅尔的对照）排在 xyzw。
// 每一步都是几次 vec4 的乘加，没有按变量取下标（那样整个结构会被放进局部内存）
struct Chain {
    a: mat4x4<f32>,
    // 拆开之后 cos δ、sin δ 的系数（对照那一通道为 0）
    b: mat4x4<f32>,
    c: mat4x4<f32>,
    // 拆开了没有（一条光路上只拆一个元件：第一段的双折射或旋光），拆开的那个是旋光（查旋光表）还是双折射（查傅里叶表）
    split: bool,
    rot: bool,
    // 拆开的那一段：光程差（nm）或 589nm 处转过的角（弧度，可以是负的）
    gamma: f32,
    // 这一段光的前进方向（从画面往眼睛），参考轴 e（垂直于 f；另一根轴为 e × f）
    f: vec3<f32>,
    e: vec3<f32>,
}

const RGB: vec4<f32> = vec4<f32>(1.0, 1.0, 1.0, 0.0);
const REF: vec4<f32> = vec4<f32>(0.0, 0.0, 0.0, 1.0);

fn chain_start(f: vec3<f32>) -> Chain {
    var ch: Chain;
    let zero = mat4x4<f32>(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
    ch.a = mat4x4<f32>(vec4<f32>(1.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
    ch.b = zero;
    ch.c = zero;
    ch.split = false;
    ch.rot = false;
    ch.gamma = 0.0;
    ch.f = f;
    let a = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(f.x) > 0.9);
    ch.e = normalize(cross(f, a));
    return ch;
}

// 参考系转过 2φ：Q、U 那两列跟着转（转动矩阵正交，协向量与 Stokes 同样转）
fn turn(m: mat4x4<f32>, c2: f32, s2: f32) -> mat4x4<f32> {
    return mat4x4<f32>(m[0], c2 * m[1] + s2 * m[2], c2 * m[2] - s2 * m[1], m[3]);
}

// 菲涅尔的 Mᵀ：I、Q 一块 [[a, b], [b, a]]，U、V 一块 [[cu, su], [−su, cu]]
fn fresnel_t(m: mat4x4<f32>, a: f32, b: f32, cu: f32, su: f32) -> mat4x4<f32> {
    return mat4x4<f32>(a * m[0] + b * m[1], b * m[0] + a * m[1], cu * m[2] + su * m[3], cu * m[3] - su * m[2]);
}

// 二向色膜（参考轴在透光轴上）：[[s, d], [d, s]] 与 diag(r, r)，s、d、r 按通道
fn diattenuate(m: mat4x4<f32>, s: vec4<f32>, d: vec4<f32>, r: vec4<f32>) -> mat4x4<f32> {
    return mat4x4<f32>(s * m[0] + d * m[1], d * m[0] + s * m[1], r * m[2], r * m[3]);
}

// 光谱平均过的波片（参考轴在快轴上）：U、V 一块按通道的 cos、sin
fn retard_avg(m: mat4x4<f32>, cr: vec4<f32>, ci: vec4<f32>) -> mat4x4<f32> {
    return mat4x4<f32>(m[0], m[1], cr * m[2] - ci * m[3], cr * m[3] + ci * m[2]);
}

// 参考轴换成 e_new（垂直于 f）
fn reframe(ch: ptr<function, Chain>, e_new: vec3<f32>) {
    let cp = dot(e_new, (*ch).e);
    let sp = dot(e_new, cross((*ch).e, (*ch).f));
    let c2 = cp * cp - sp * sp;
    let s2 = 2.0 * cp * sp;
    (*ch).a = turn((*ch).a, c2, s2);
    if ((*ch).split) {
        (*ch).b = turn((*ch).b, c2, s2);
        (*ch).c = turn((*ch).c, c2, s2);
    }
    (*ch).e = e_new;
}

// 光沿 f_in 射到界面上（朝着它来的法线 n，折射率比 eta = 对面 / 这边），反射（back）或透射成当前这一段（ch.f）。
// 穆勒矩阵与 pol_at 同一套，参考轴是入射面的法向 s
fn cross_face(ch: ptr<function, Chain>, f_in: vec3<f32>, n: vec3<f32>, eta: f32, back: bool) {
    let x = cross(f_in, n);
    let l = length(x);
    if (l > 1e-6) {
        reframe(ch, x / l);
    }
    let c = clamp(-dot(f_in, n), 0.0, 1.0);
    let st2 = (1.0 - c * c) / (eta * eta);
    var a = 0.0;
    var b = 0.0;
    var cu = 0.0;
    var su = 0.0;
    if (st2 >= 1.0) {
        if (back) {
            let k = sqrt(st2 - 1.0);
            let delta = 2.0 * (atan2(k, eta * c) - atan2(eta * k, c));
            a = 1.0;
            cu = cos(delta);
            su = sin(delta);
        }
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
    (*ch).a = fresnel_t((*ch).a, a, b, cu, su);
    if ((*ch).split) {
        (*ch).b = fresnel_t((*ch).b, a, b, cu, su);
        (*ch).c = fresnel_t((*ch).c, a, b, cu, su);
    }
    (*ch).f = f_in;
}

// 一张偏振膜（透光轴 axis 是三维的，投到垂直于光线的平面上），三个通道各自的 k1、k2；对照那一通道不动
fn film(ch: ptr<function, Chain>, axis: vec3<f32>, k1: vec3<f32>, k2: vec3<f32>) {
    let t = axis - dot(axis, (*ch).f) * (*ch).f;
    let l = length(t);
    if (l < 1e-6) {
        return;
    }
    reframe(ch, t / l);
    let s = vec4<f32>(0.5 * (k1 + k2), 1.0);
    let d = vec4<f32>(0.5 * (k1 - k2), 0.0);
    let r = vec4<f32>(sqrt(k1 * k2), 1.0);
    (*ch).a = diattenuate((*ch).a, s, d, r);
    if ((*ch).split) {
        (*ch).b = diattenuate((*ch).b, s, d, r);
        (*ch).c = diattenuate((*ch).c, s, d, r);
    }
}

// 波片：快轴 fast（垂直于 f），慢的那个分量落后 e^{iδ}。V 的正负与 pol_at 同一套（全反射的相位差按它定：U + iV = 2·E_x·conj(E_y)），
// 穆勒矩阵 U、V 一块 [[cos δ, sin δ], [−sin δ, cos δ]]。
// 还没拆开时在这里拆：m·M = (m0, m1, 0, 0) + cos δ·(0, 0, m2, m3) + sin δ·(0, 0, −m3, m2)，光程差 gamma 记下，最后查表精确积分；
// 拆过了的（第二段起）用光谱平均过的 cos δ、sin δ（F 的对角，各通道自己的），对照那一通道不动
fn retard(ch: ptr<function, Chain>, fast: vec3<f32>, gamma: f32) {
    reframe(ch, fast);
    let m = (*ch).a;
    if (!(*ch).split) {
        (*ch).b = mat4x4<f32>(vec4<f32>(0.0), vec4<f32>(0.0), m[2] * RGB, m[3] * RGB);
        (*ch).c = mat4x4<f32>(vec4<f32>(0.0), vec4<f32>(0.0), -m[3] * RGB, m[2] * RGB);
        (*ch).a = mat4x4<f32>(m[0], m[1], m[2] * REF, m[3] * REF);
        (*ch).split = true;
        (*ch).gamma = gamma;
        return;
    }
    let f = fourier_diag(gamma, false);
    let cr = vec4<f32>(f[0].x, f[1].x, f[2].x, 1.0);
    let ci = vec4<f32>(f[0].y, f[1].y, f[2].y, 0.0);
    (*ch).a = retard_avg(m, cr, ci);
    (*ch).b = retard_avg((*ch).b, cr, ci);
    (*ch).c = retard_avg((*ch).c, cr, ci);
}

// 旋光（石英，光轴竖直）：偏振面转过 ρ（589nm 处，各波长按 rotary 转，查旋光表精确积分）。穆勒矩阵把 Q、U 转过 2ρ，
// 与参考轴转到哪无关（平面里的转动可以交换），所以不用换参考系：
// m·R = (m0, 0, 0, m3) + cos 2ρ·(0, m1, m2, 0) + sin 2ρ·(0, m2, −m1, 0)。
// 参考系 (e, e × f) 在屏幕上看是逆时针的（屏幕的 y 朝下，光朝上走时 e × f 在 e 逆时针 90° 处），ρ 为正是左旋；右旋石英传 −ρ（见 medium）
fn rotate(ch: ptr<function, Chain>, rho: f32) {
    let m = (*ch).a;
    (*ch).b = mat4x4<f32>(vec4<f32>(0.0), m[1] * RGB, m[2] * RGB, vec4<f32>(0.0));
    (*ch).c = mat4x4<f32>(vec4<f32>(0.0), m[2] * RGB, -m[1] * RGB, vec4<f32>(0.0));
    (*ch).a = mat4x4<f32>(m[0], m[1] * REF, m[2] * REF, m[3]);
    (*ch).split = true;
    (*ch).rot = true;
    (*ch).gamma = rho;
}

// 光程差远超相干长度的一段双折射（晶体里斜着、横着走的长路）：光谱平均过的波片，参考轴在本征方向上时 U、V 两项为 0
fn scramble(ch: ptr<function, Chain>, axis: vec3<f32>) {
    let t = axis - dot(axis, (*ch).f) * (*ch).f;
    let l = length(t);
    if (l < 1e-4) {
        return;
    }
    reframe(ch, t / l);
    let m = (*ch).a;
    (*ch).a = mat4x4<f32>(m[0], m[1], m[2] * REF, m[3] * REF);
    if ((*ch).split) {
        let b = (*ch).b;
        let c = (*ch).c;
        (*ch).b = mat4x4<f32>(b[0], b[1], b[2] * REF, b[3] * REF);
        (*ch).c = mat4x4<f32>(c[0], c[1], c[2] * REF, c[3] * REF);
    }
}

// 方解石：光一进去就分成 o 光、e 光两束（偏振互相垂直，o 光的垂直于光轴与光线所在的面），各走各的、落在画面的两处。
// 一个像只收它那一束：o 光那个方向上一个理想的起偏器（e 光的像取垂直的那个）。两个像落在一处时加起来是 diag(1, 1, 0, 0)，
// 正是相干长度之外的波片（方解石的光程差几十微米，干涉色早已褪成白）。沿着光轴走时不分，整束归 o 光的像
fn split_image(ch: ptr<function, Chain>, axis: vec3<f32>, e: bool) {
    let o = cross((*ch).f, axis);
    let l = length(o);
    if (l < 1e-4) {
        if (e) {
            let m = (*ch).a;
            (*ch).a = mat4x4<f32>(m[0] * REF, m[1] * REF, m[2] * REF, m[3] * REF);
        }
        return;
    }
    reframe(ch, o / l);
    let s = select(1.0, -1.0, e);
    let m = (*ch).a;
    let half = 0.5 * (m[0] + s * m[1]);
    (*ch).a = mat4x4<f32>(half * RGB + m[0] * REF, s * half * RGB + m[1] * REF, m[2] * REF, m[3] * REF);
}

// ———— 傅里叶表 ————

// 两张表（polar_optics 的 Fourier、Rotation）上下拼在一张纹理里：表从第 base 行起，样本 i 的第 r 个纹素
fn lut_texel(i: i32, r: i32, base: i32) -> vec4<f32> {
    let w = i32(u.pol_lut.w);
    return textureLoad(t_fourier, vec2<i32>(i % w, base + (i / w) * 5 + r), 0);
}

// 查表的位置：样本 i（超出表为 −1，F 为 0）、插值的权重 t、表从第几行起、载波 e^{i·相位}
struct LutAt {
    i: i32,
    t: f32,
    base: i32,
    w: vec2<f32>,
}

// x ≥ 0：傅里叶表按光程差（nm），旋光表（rot）按 589nm 处转过的角（弧度）
fn lut_at(x: f32, rot: bool) -> LutAt {
    var at: LutAt;
    var step = u.pol_lut.x;
    var count = u.pol_lut.y;
    var ph = 6.2831853 * fract(x * u.pol_lut.z);
    at.base = 0;
    if (rot) {
        step = u.pol_rot.x;
        count = u.pol_rot.y;
        ph = x * u.pol_rot.z;
        at.base = i32(u.pol_rot.w);
    }
    let k = x / step;
    at.i = select(i32(floor(k)), -1, k >= count - 1.0);
    at.t = fract(k);
    at.w = vec2<f32>(cos(ph), sin(ph));
    return at;
}

// 表里第 r 个纹素在 at 处的插值
fn lut_mix(at: LutAt, r: i32) -> vec4<f32> {
    return mix(lut_texel(at.i, r, at.base), lut_texel(at.i + 1, r, at.base), at.t);
}

// F 的对角：三个通道各自的 (Re F_kk, Im F_kk)（矩阵的三列）。转过负的角时 F 取共轭（权重是实的）
fn fourier_diag(x: f32, rot: bool) -> mat3x2<f32> {
    let at = lut_at(abs(x), rot);
    if (at.i < 0) {
        return mat3x2<f32>(vec2<f32>(0.0), vec2<f32>(0.0), vec2<f32>(0.0));
    }
    let z = mat3x2<f32>(lut_mix(at, 0).xy, lut_mix(at, 2).xy, lut_mix(at, 4).xy);
    let w = at.w;
    let sg = select(1.0, -1.0, x < 0.0);
    return mat3x2<f32>(
        vec2<f32>(z[0].x * w.x - z[0].y * w.y, sg * (z[0].x * w.y + z[0].y * w.x)),
        vec2<f32>(z[1].x * w.x - z[1].y * w.y, sg * (z[1].x * w.y + z[1].y * w.x)),
        vec2<f32>(z[2].x * w.x - z[2].y * w.y, sg * (z[2].x * w.y + z[2].y * w.x)),
    );
}

struct Fourier {
    // re[j][k] = Re F_kj（re * c 就是 Σ_j Re F_kj·c_j）
    re: mat3x3<f32>,
    im: mat3x3<f32>,
}

fn fourier_full(x: f32, rot: bool) -> Fourier {
    let at = lut_at(abs(x), rot);
    if (at.i < 0) {
        let zero = mat3x3<f32>(vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0));
        return Fourier(zero, zero);
    }
    let t0 = lut_mix(at, 0);
    let t1 = lut_mix(at, 1);
    let t2 = lut_mix(at, 2);
    let t3 = lut_mix(at, 3);
    let t4 = lut_mix(at, 4);
    // 纹素里依次是 F00 F01 F02 F10 F11 F12 F20 F21 F22（实部、虚部交替）
    let gr = mat3x3<f32>(vec3<f32>(t0.x, t1.z, t3.x), vec3<f32>(t0.z, t2.x, t3.z), vec3<f32>(t1.x, t2.z, t4.x));
    let gi = mat3x3<f32>(vec3<f32>(t0.y, t1.w, t3.y), vec3<f32>(t0.w, t2.y, t3.w), vec3<f32>(t1.y, t2.w, t4.y));
    let w = at.w;
    let sg = select(1.0, -1.0, x < 0.0);
    return Fourier(gr * w.x - gi * w.y, (gr * w.y + gi * w.x) * sg);
}

// 推到画面上之后（画面的光不偏振）：颜色 c 透过来是 M·c（除以对照）。
// I_k = a_k·c_k + b_k·Σ_j Re F_kj·c_j + c_k·Σ_j Im F_kj·c_j：F 的第 j 列乘上 b（按行 k）
fn chain_matrix(ch: Chain) -> mat3x3<f32> {
    let a = ch.a[0].rgb;
    var m = mat3x3<f32>(vec3<f32>(a.x, 0.0, 0.0), vec3<f32>(0.0, a.y, 0.0), vec3<f32>(0.0, 0.0, a.z));
    if (ch.split) {
        let f = fourier_full(ch.gamma, ch.rot);
        let b = ch.b[0].rgb;
        let c = ch.c[0].rgb;
        m += mat3x3<f32>(b * f.re[0] + c * f.im[0], b * f.re[1] + c * f.im[1], b * f.re[2] + c * f.im[2]);
    }
    return m * (1.0 / max(ch.a[0].w, 1e-4));
}

// ———— 应力 ————

// 屏幕平面里方向角 a（0 朝右、逆时针；屏幕的 y 朝下）的单位向量
fn axis_of(a: f32) -> vec3<f32> {
    return vec3<f32>(cos(a), -sin(a), 0.0);
}

// q 处的应力张量 (σxx, σyy, σxy)：边缘层的峰值为 1
fn stress_at(q: vec2<f32>) -> vec3<f32> {
    let f = scene(q);
    let t = max(-f.d, 0.0);
    let l = max(u.pol_stress.z, 1.0);
    let s = min(t / l, 1.0);
    let r = 1.0 - s;
    // 边缘层 φ = g(t)：∇t = −∇d，H_t = −H_d，Hφ = g″·∇d∇dᵀ − g′·H_d
    let g1 = -t * r * r * r;
    let g2 = -r * r * (1.0 - 4.0 * s);
    let h = outer2(f.g, f.g) * g2 - f.h * g1;
    return vec3<f32>(h[1][1], h[0][0], -h[0][1]);
}

// 沿 f 走过 q 处长 len 的一段：在垂直于光线的平面里取应力的两个次主应力，差值乘长度就是光程差（光弹性定律），
// 快轴取拉得最多的那个方向。整块最厚处竖直穿过、应力为峰值时光程差是 stress.x
fn stress_segment(ch: ptr<function, Chain>, q: vec2<f32>, len: f32) {
    let pressed = u.pol_press.z > 0.0;
    if ((u.pol_stress.x <= 0.0 && !pressed) || len <= 0.0) {
        return;
    }
    var s = vec3<f32>(0.0);
    if (u.pol_stress.x > 0.0) {
        s = stress_at(q) * u.pol_stress.x;
    }
    if (pressed) {
        s += press_at(q);
    }
    let sig = mat2x2<f32>(s.x, s.z, s.z, s.y);
    let e1 = (*ch).e;
    let e2 = cross(e1, (*ch).f);
    let s11 = dot(e1.xy, sig * e1.xy);
    let s22 = dot(e2.xy, sig * e2.xy);
    let s12 = dot(e1.xy, sig * e2.xy);
    let diff = sqrt((s11 - s22) * (s11 - s22) + 4.0 * s12 * s12);
    let psi = 0.5 * atan2(2.0 * s12, s11 - s22);
    let full = max(u.optics.z + u.optics.w, 1.0);
    retard(ch, cos(psi) * e1 + sin(psi) * e2, diff * len / full);
}

// 按压：手指垂直按在板上，透过整块厚度积起来，按的地方周围的应力是轴对称的。艾里应力函数取 φ = (A/2)·ln(r² + a²)
// （a 为按的那一圈的半径），σxx = φ_yy = A(s − 2y²)/s²、σyy = φ_xx = A(s − 2x²)/s²、σxy = −φ_xy = 2Axy/s²（s = r² + a²），
// 平衡方程自动成立。主应力差 2A·r²/s²，A = 2a²·pol_press.z 让 r = a 处正好是 pol_press.z（nm）：
// 圈外按 1/r² 衰减，彩色条纹是一圈圈同心圆、越往里级数越高；主方向沿半径与切向，等倾线是一个跟着膜转的黑十字
fn press_at(q: vec2<f32>) -> vec3<f32> {
    let r = q - u.pol_press.xy;
    let a2 = u.pol_press.w * u.pol_press.w;
    let s = dot(r, r) + a2;
    let amp = 2.0 * a2 * u.pol_press.z / (s * s);
    return amp * vec3<f32>(s - 2.0 * r.y * r.y, s - 2.0 * r.x * r.x, 2.0 * r.x * r.y);
}

// ———— 晶体 ————

const STRESSED: i32 = 0;
const CALCITE: i32 = 1;
const QUARTZ: i32 = 2;
// 方解石 o 光、e 光的主折射率（589nm）
const CALCITE_NO: f32 = 1.6584;
const CALCITE_NE: f32 = 1.4864;

fn crystal() -> i32 {
    return i32(u.pol_crystal.x + 0.5);
}

// 方解石的光轴（单位长，朝上）：与板面的法线成 pol_crystal.w，往屏幕平面里 pol_crystal.z 的反方向倒，
// 这样 e 光的像往 pol_crystal.z 那边错开（见 walk_off）
fn calcite_axis() -> vec3<f32> {
    let a = axis_of(u.pol_crystal.z);
    return vec3<f32>(-a.xy * sin(u.pol_crystal.w), cos(u.pol_crystal.w));
}

// 玻璃里长 len 的一段（中点 q，方向 ch.f）：应力玻璃按应力，方解石第一段分开两个像，石英第一段旋光；之后的段晶体里按相干长度之外的双折射。
// 石英斜着走时旋光按 cos²θ − ½·sin²θ 变（旋光张量 g₁₁ ≈ −½·g₃₃），横着走时光程差太大、只剩平均掉的线双折射（这一段不算）
fn medium(ch: ptr<function, Chain>, q: vec2<f32>, len: f32, first: bool, e: bool) {
    let kind = crystal();
    if (kind == CALCITE) {
        if (first) {
            split_image(ch, calcite_axis(), e);
        } else {
            scramble(ch, calcite_axis());
        }
        return;
    }
    if (kind == QUARTZ) {
        if (first) {
            let c2 = (*ch).f.z * (*ch).f.z;
            let full = max(u.optics.z + u.optics.w, 1.0);
            // 右旋石英（迎着光看偏振面顺时针转，与膜的方位角反着）
            rotate(ch, -u.pol_crystal.y * len * (1.5 * c2 - 0.5) / full);
        } else {
            scramble(ch, vec3<f32>(0.0, 0.0, 1.0));
        }
        return;
    }
    stress_segment(ch, q, len);
}

// 方解石：e 光的像比 o 光的像错开多少（逻辑像素，加到 o 光的落点上就是 e 光的落点）。
// e 光的波法线在顶面按它自己的折射率 n(θ) 折进去（θ 为波法线与光轴的夹角，1/n² = cos²θ/n_o² + sin²θ/n_e²，迭代两次），
// 能流（光线）偏离波法线：t ∝ ε·k（ε 沿光轴 n_e²、垂直于它 n_o²）。竖直往下看时波法线不折、光线斜着走，
// 穿过厚 h 的板错开 h·tan ρ（光轴倒 44.6° 时 ρ ≈ 6.2°，约厚度的 1/9）。只算第一段：倒角里折回来的路两个像按同一条走
fn walk_off(p: vec2<f32>) -> vec2<f32> {
    let n_top = top_normal(p);
    let down = vec3<f32>(0.0, 0.0, -1.0);
    let d_o = bend_dir(down, n_top, index_at(0.5));
    let c = calcite_axis();
    var k = d_o;
    for (var i = 0; i < 2; i += 1) {
        let kc = dot(k, c);
        k = bend_dir(down, n_top, inverseSqrt(kc * kc / (CALCITE_NO * CALCITE_NO) + (1.0 - kc * kc) / (CALCITE_NE * CALCITE_NE)));
    }
    let t = CALCITE_NO * CALCITE_NO * k + (CALCITE_NE * CALCITE_NE - CALCITE_NO * CALCITE_NO) * dot(k, c) * c;
    let h = max(top_z(p) - gap(), 0.0);
    return (t.xy / max(-t.z, 0.05) - d_o.xy / max(-d_o.z, 0.05)) * h;
}

// ———— 光路 ————

// 一处玻璃对底下透上来的光的作用：不偏振的颜色 c 透过来是 m·c；底下的光本身线偏振时（天空，Stokes 按通道 (I, q·I, u·I)，
// q、u 在屏幕坐标里：Q 沿屏幕横轴为正，U 沿右上 45° 为正）再加 qm·(q·I) + um·(u·I)（按通道相乘）。
// 偏振的那两项只取 F 的对角（各通道自己的干涉色，不跨基光谱）：天空的偏振本来就按亮度记，跨通道的那点差别在这里分不出来
struct Transfer {
    m: mat3x3<f32>,
    qm: vec3<f32>,
    um: vec3<f32>,
}

// 推到画面上之后，协向量第 k 个 Stokes 分量（1 为 Q、2 为 U）对各通道的作用（除以对照）
fn chain_stokes(ch: Chain, k: i32) -> vec3<f32> {
    var v = ch.a[k].rgb;
    if (ch.split) {
        let f = fourier_diag(ch.gamma, ch.rot);
        v += ch.b[k].rgb * vec3<f32>(f[0].x, f[1].x, f[2].x) + ch.c[k].rgb * vec3<f32>(f[0].y, f[1].y, f[2].y);
    }
    return v * (1.0 / max(ch.a[0].w, 1e-4));
}

// 透射过来的画面（optic.wgsl 算好的，线性 RGB）透过膜与应力之后的样子，按显现的程度从原样淡入。p 在玻璃里，
// e 为方解石 e 光的那个像（显现到一半时原样那部分归 o 光的像：两个像加起来淡入）。
// 视线的走法与 trace_inside 的主支一样（侧壁上按自然光的反射率是否过半决定反射还是透出去）
fn transfer(p: vec2<f32>, e: bool) -> Transfer {
    let one = mat3x3<f32>(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0));
    let bottom_film = u.pol_film.x > 0.5;
    let top_film = u.pol_film.y > 0.5;
    if (!bottom_film && !top_film && crystal() != CALCITE) {
        return Transfer(one, vec3<f32>(0.0), vec3<f32>(0.0));
    }
    let eta = index_at(0.5);
    let top = top_z(p);
    let n_top = top_normal(p);
    let down = vec3<f32>(0.0, 0.0, -1.0);
    var d = bend_dir(down, n_top, eta);
    var o = vec3<f32>(p, top);
    var ch = chain_start(-down);
    // 顶面：从玻璃里透出来（膜在玻璃与空气之间，折射率与玻璃一样，菲涅尔在膜的外表面上）
    cross_face(&ch, -d, -n_top, 1.0 / eta, false);
    if (top_film) {
        film(&ch, axis_of(u.pol_film.w), u.pol_k1.rgb, u.pol_k2.rgb);
    }
    for (var i = 0; i < MAX_EVENTS; i += 1) {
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
        let t = min(t_wall, t_flat);
        let hit = o + d * t;
        medium(&ch, 0.5 * (o.xy + hit.xy), t, i == 0, e);
        o = hit;
        if (t_wall < t_flat) {
            let n = wall_normal(o.xy);
            let r = fresnel(-dot(d, -n), 1.0 / eta);
            if (r >= 0.5) {
                let back = reflect(d, n);
                cross_face(&ch, -back, -n, 1.0 / eta, true);
                d = back;
                o = vec3<f32>(o.xy - n.xy * 0.02, o.z);
                continue;
            }
            // 从侧壁透出去：外面的光（没有膜）透进来
            cross_face(&ch, -bend_dir(d, -n, 1.0 / eta), n, eta, false);
            break;
        }
        var n = vec3<f32>(0.0, 0.0, 1.0);
        if (up) {
            n = top_normal(o.xy);
        }
        let facing = select(n, -n, up);
        if (traps(-dot(d, facing), eta)) {
            let back = reflect(d, facing);
            cross_face(&ch, -back, facing, 1.0 / eta, true);
            d = back;
            continue;
        }
        // 从底面、顶面透出去：光从外面先过膜外表面的菲涅尔、再过膜进玻璃（倒着推：先膜后界面）
        if ((up && top_film) || (!up && bottom_film)) {
            film(&ch, axis_of(select(u.pol_film.z, u.pol_film.w, up)), u.pol_k1.rgb, u.pol_k2.rgb);
        }
        cross_face(&ch, -bend_dir(d, facing, 1.0 / eta), -facing, eta, false);
        break;
    }
    // 参考轴转到屏幕的横轴上（投到垂直于光线的平面上）：另一根轴 e × f 在光朝上走时正是屏幕的上方，与天空的 q、u 同一套
    let x = vec3<f32>(1.0, 0.0, 0.0);
    let ex = x - dot(x, ch.f) * ch.f;
    if (length(ex) > 1e-4) {
        reframe(&ch, normalize(ex));
    }
    let a = u.look.x;
    let rest = select(1.0 - a, 0.0, e);
    return Transfer(one * rest + chain_matrix(ch) * a, chain_stokes(ch, 1) * a, chain_stokes(ch, 2) * a);
}

// ———— 偏振图 ————

// 盖住整个偏振图的一个三角形
@vertex
fn vs_map(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// 前三层是 m 的三列（rgb），a 依次是 qm 的三个通道；第四层是 um，a 是方解石两个像错开的一个分量（o 光那张存 x、e 光那张存 y）
struct Columns {
    @location(0) c0: vec4<f32>,
    @location(1) c1: vec4<f32>,
    @location(2) c2: vec4<f32>,
    @location(3) c3: vec4<f32>,
}

// 偏振图的一格（设备像素，手机上两个）。视线那一遍在中心离边不到半个像素（玻璃外面）的像素上也乘它，这些格子按原处算；
// 再往外的格子视线用不到，按挪回到那条线上的点算，双线性插值时混进来的也是连着的值
fn map_point(pos: vec4<f32>) -> vec2<f32> {
    var q = u.area.xy / u.scale + u.pol_map.xy + pos.xy / u.pol_grid.x;
    let rim = 0.5 / u.scale;
    let d = scene_lite(q).x;
    if (d > rim) {
        q -= scene(q).g * (d - rim);
    }
    return q;
}

fn columns(t: Transfer, shift: f32) -> Columns {
    return Columns(vec4<f32>(t.m[0], t.qm.x), vec4<f32>(t.m[1], t.qm.y), vec4<f32>(t.m[2], t.qm.z), vec4<f32>(t.um, shift));
}

@fragment
fn fs_map(@builtin(position) pos: vec4<f32>) -> Columns {
    let q = map_point(pos);
    var shift = 0.0;
    if (crystal() == CALCITE) {
        shift = walk_off(q).x;
    }
    return columns(transfer(q, false), shift);
}

// 方解石 e 光的像（偏振图的后四层）
@fragment
fn fs_map_e(@builtin(position) pos: vec4<f32>) -> Columns {
    let q = map_point(pos);
    return columns(transfer(q, true), walk_off(q).y);
}
