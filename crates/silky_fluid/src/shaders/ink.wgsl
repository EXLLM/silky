// 墨水（见 ink.rs）：不可压缩的 Navier–Stokes，Stable Fluids 的做法，交错网格（MAC）。一个子步：
//   1. 速度沿自己平流（半拉格朗日，双线性回溯）、衰减，加上外力（落点往外喷、带一点按角度起伏的噪声，涡量约束才有东西可放大）；
//   2. 涡度 ω = ∂v/∂x − ∂u/∂y（格子中心）；
//   3. 涡量约束：沿 |ω| 的梯度把旋涡卷紧，半拉格朗日的数值耗散抹掉的小涡补回来；
//   4. 散度：每个格子四个面上的流量之和，交错网格上是精确的；
//   5. 压力：切比雪夫加速的雅可比迭代若干遍（墙那一面没有流量，只对开着的面求平均）；
//   6. 减去压力梯度。散度、拉普拉斯、梯度是同一套差分，压力解准了速度场就精确地无散
//      （同位网格的老办法用隔一格的差分算散度和梯度、紧挨着的五点算压力，两者对不上，总留下一层棋盘格的散度）；
//   7. 墨（在格子中心）沿速度场平流（RK2 回溯、单调三次插值、MacCormack 校正，两遍）、化淡，落点加墨。
// 长度按格、时间按秒。速度纹素 (i, j) 存 (u_{i+½, j}, v_{i, j+½})：u 在右边的面上，v 在下边的面上。
// 容器是一个圆角矩形（输入框），外面是墙，墙两侧的面上速度为 0，墨不出去；两头开口时（box_shape.y）左右两头那一段的
// 侧墙换成压力为 0 的开口，水和墨可以从那里流走。网格比容器四周各多一格，开口那一面在容器外的那一格里存着

struct Ink {
    // 网格尺寸（格）
    size: vec2<f32>,
    dt: f32,
    // 速度、墨每秒剩下的比例的对数（负数）
    vel_decay: f32,
    dye_decay: f32,
    // 涡量约束的强度
    vorticity: f32,
    // 这一步的外力个数
    count: f32,
    // 噪声的种子
    seed: f32,
    // 容器（格）：中心 x、y，半宽、半高
    box_rect: vec4<f32>,
    // 容器的圆角（格）、左右两头开口（1）或封闭（0），未用 ×2
    box_shape: vec4<f32>,
    // 外力：中心 x、y（格），半径（格），往外喷的速度（格 / 秒）
    splats: array<vec4<f32>, 8>,
    // 外力：整体的速度 x、y（格 / 秒），未用 ×2
    pushes: array<vec4<f32>, 8>,
    // 外力：加的墨（预乘的颜色）
    dyes: array<vec4<f32>, 8>,
    // 落点的源：中心 x、y（格），半径（格），往外涌的速度（格 / 秒）。这一帧的每个子步都有（外力只在第一个子步）
    sources: array<vec4<f32>, 8>,
    // 源的个数、所有源在容器里的平均值（1/秒，见 ink.rs 的 source_mean），未用 ×2
    source_count: vec4<f32>,
}

@group(0) @binding(0) var<uniform> k: Ink;
@group(0) @binding(1) var lin: sampler;
@group(0) @binding(2) var a_t: texture_2d<f32>;
@group(0) @binding(3) var b_t: texture_2d<f32>;
// 第三张贴图：只有墨的第二遍用（第一遍的结果），别的遍随便绑一张
@group(0) @binding(4) var c_t: texture_2d<f32>;

// 压力的这一遍迭代的系数（见 ink.rs 的 chebyshev）：x' = x + a·(x − 上一遍的 x) + c·(雅可比的一步 − x)
struct Iter {
    a: f32,
    c: f32,
    pad: vec2<f32>,
}

@group(1) @binding(0) var<uniform> it: Iter;

const R = vec2<i32>(1, 0);
const D = vec2<i32>(0, 1);

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

fn sd_box(p: vec2<f32>, b: vec2<f32>, r0: f32) -> f32 {
    let r = min(r0, min(b.x, b.y));
    let q = abs(p) - b + r;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// 格子 p 在容器里面
fn wet(p: vec2<i32>) -> bool {
    if (any(p < vec2<i32>(0)) || any(p >= vec2<i32>(k.size))) {
        return false;
    }
    let x = vec2<f32>(p) + vec2<f32>(0.5);
    return sd_box(x - k.box_rect.xy, k.box_rect.zw, k.box_shape.x) < 0.0;
}

// 格子 p 在容器两头开口的那一段里（直的上下边以外）：它左右的墙是开口，外面压力为 0，水可以从那一面流出去
fn in_end(p: vec2<i32>) -> bool {
    return k.box_shape.y > 0.5 && abs(f32(p.x) + 0.5 - k.box_rect.x) > k.box_rect.z - k.box_rect.w;
}

// p 与 p + R 之间的竖直面上有没有流动：两边都是水，或者一边是水、另一边是那一头的开口
fn x_face(p: vec2<i32>) -> bool {
    let a = wet(p);
    let b = wet(p + R);
    return (a && b) || (a && !b && in_end(p)) || (b && !a && in_end(p + R));
}

fn ld(t: texture_2d<f32>, p: vec2<i32>) -> vec4<f32> {
    return textureLoad(t, clamp(p, vec2<i32>(0), vec2<i32>(k.size) - vec2<i32>(1)), 0);
}

// 面上的速度：网格外面为 0（墙两侧的面本来就存着 0）
fn u_face(p: vec2<i32>) -> f32 {
    return select(0.0, ld(a_t, p).x, all(p >= vec2<i32>(0)) && all(p < vec2<i32>(k.size)));
}

fn v_face(p: vec2<i32>) -> f32 {
    return select(0.0, ld(a_t, p).y, all(p >= vec2<i32>(0)) && all(p < vec2<i32>(k.size)));
}

// 物理位置 x（格，格子中心在 +0.5）处的速度：u 存在 (i + 1, j + ½)、v 存在 (i + ½, j + 1)，各自错开半格双线性取样
fn vel_at(t: texture_2d<f32>, x: vec2<f32>) -> vec2<f32> {
    let u = textureSampleLevel(t, lin, (x - vec2<f32>(0.5, 0.0)) / k.size, 0.0).x;
    let v = textureSampleLevel(t, lin, (x - vec2<f32>(0.0, 0.5)) / k.size, 0.0).y;
    return vec2<f32>(u, v);
}

// 格子中心的速度：左右两个面、上下两个面各取平均
fn center_vel(p: vec2<i32>) -> vec2<f32> {
    return 0.5 * vec2<f32>(u_face(p) + u_face(p - R), v_face(p) + v_face(p - D));
}

fn hash(x: f32) -> f32 {
    return fract(sin(x * 127.1 + k.seed * 311.7) * 43758.5453);
}

// 落点往外喷几对射流
const JET_PAIRS: i32 = 3;

// x 处的外力（格 / 秒的速度增量）。往四周均匀喷的速度场是一个“源”，全是散度，不可压缩的投影会把它整个抹掉
// （封闭的容器里水不会凭空往外涌）；改成从落点往几个方向射出的射流，每股两侧有旋度，投影之后留下一对对涡，墨顺着卷出去。
// 射流成对、方向相反、强弱相同：合起来没有净动量，整团墨不会被推着往一边跑。方向与强弱按种子随机，每次落墨卷法不一样
fn force_at(x: vec2<f32>) -> vec2<f32> {
    var f = vec2<f32>(0.0);
    for (var i = 0; i < i32(k.count); i += 1) {
        let sp = k.splats[i];
        let r = max(sp.z, 0.75);
        let d = x - sp.xy;
        f += k.pushes[i].xy * exp(-dot(d, d) / (r * r));
        if (sp.w == 0.0) {
            continue;
        }
        for (var j = 0; j < JET_PAIRS; j += 1) {
            let jf = f32(j) + f32(i) * 7.0;
            let a = (jf + 0.8 * hash(jf)) * 3.14159265 / f32(JET_PAIRS);
            // 方向按容器的长宽比压扁：又宽又扁的输入框里墨主要往两头走
            let dir = normalize(vec2<f32>(cos(a) * k.box_rect.z, sin(a) * k.box_rect.w) + vec2<f32>(1e-4, 0.0));
            let strength = sp.w * (0.6 + 0.8 * hash(jf + 0.5));
            for (var side = -1.0; side <= 1.0; side += 2.0) {
                let e = x - (sp.xy + side * dir * r * 0.7);
                f += side * dir * strength * exp(-dot(e, e) / (0.3 * r * r));
            }
        }
    }
    return f;
}

// 1. 速度平流 + 外力。a = 速度
@fragment
fn fs_advect_velocity(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let keep = exp(k.vel_decay * k.dt);
    var u = 0.0;
    if (x_face(p)) {
        let face = vec2<f32>(p) + vec2<f32>(1.0, 0.5);
        u = vel_at(a_t, face - k.dt * vel_at(a_t, face)).x * keep + force_at(face).x;
    }
    var v = 0.0;
    if (wet(p) && wet(p + D)) {
        let face = vec2<f32>(p) + vec2<f32>(0.5, 1.0);
        v = vel_at(a_t, face - k.dt * vel_at(a_t, face)).y * keep + force_at(face).y;
    }
    return vec4<f32>(u, v, 0.0, 0.0);
}

// 2. 格子中心的涡度。a = 速度
@fragment
fn fs_curl(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let dvdx = center_vel(p + R).y - center_vel(p - R).y;
    let dudy = center_vel(p + D).x - center_vel(p - D).x;
    return vec4<f32>(0.5 * (dvdx - dudy), 0.0, 0.0, 0.0);
}

// 格子中心 q 处的涡量约束力（b = 涡度）
fn confine(q: vec2<i32>) -> vec2<f32> {
    let l = abs(ld(b_t, q - R).x);
    let r = abs(ld(b_t, q + R).x);
    let t = abs(ld(b_t, q - D).x);
    let b = abs(ld(b_t, q + D).x);
    var n = 0.5 * vec2<f32>(r - l, b - t);
    n = n / (length(n) + 1e-5);
    return k.vorticity * ld(b_t, q).x * vec2<f32>(n.y, -n.x);
}

// 3. 涡量约束：面上的力取两侧格子中心的平均。a = 速度，b = 涡度
@fragment
fn fs_vorticity(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let c = ld(a_t, p).xy;
    let fc = confine(p);
    var u = 0.0;
    if (x_face(p)) {
        u = c.x + k.dt * 0.5 * (fc.x + confine(p + R).x);
    }
    var v = 0.0;
    if (wet(p) && wet(p + D)) {
        v = c.y + k.dt * 0.5 * (fc.y + confine(p + D).y);
    }
    return vec4<f32>(u, v, 0.0, 0.0);
}

// 落点的源（1/秒）：二维的网格是一层水平的流动，墨滴落下时那一处的水往下沉、在水面附近往四周摊开，
// 投到这一层上就是落点有一个源（竖直方向补进来的水）。压力按“散度等于这个源”来解，速度场才会真的从落点往外涌；
// 没有它，往外喷的速度会被不可压缩的投影整个抹掉，墨只在落点打转
fn source_at(x: vec2<f32>) -> f32 {
    var s = 0.0;
    for (var i = 0; i < i32(k.source_count.x); i += 1) {
        let sp = k.sources[i];
        let r = max(sp.z, 0.75);
        let d = x - sp.xy;
        s += sp.w / r * exp(-dot(d, d) / (r * r));
    }
    return s;
}

// 4. 散度：流出四个面的流量，减去落点的源。a = 速度
// 封闭容器的诺伊曼问题只有右边加起来为 0 时才有解：源补进来的水由整个容器均匀地匀走（减去平均值），
// 不然压力里的常数项每遍迭代都往一个方向漂，漂远了半精度剩给梯度的位数越来越少，加速的迭代漂得更快
@fragment
fn fs_divergence(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    if (!wet(p)) {
        return vec4<f32>(0.0);
    }
    let src = source_at(pos.xy) - k.source_count.y;
    return vec4<f32>(u_face(p) - u_face(p - R) + v_face(p) - v_face(p - D) - src, 0.0, 0.0, 0.0);
}

// 5. 压力的一遍迭代：∑(p_邻 − p) = 散度，只算开着的面（墙那一面没有流量，等于诺伊曼边界）。a = 压力，b = 散度。
// 压力纹素存 (这一遍的 x, 上一遍的 x)。普通雅可比每遍只把误差乘一个 cos(π/N) 左右的数，又长又扁的容器里最慢的那几个
// 起伏几十遍几乎不动；切比雪夫加速把同样遍数的雅可比步组合成次数最优的多项式，系数逐遍不同（ink.rs 按遍数算好），
// 每遍的代价不变。预条件后的算子 D⁻¹L 的特征值都在 [0, 2]，多项式在这一段上处处不超过 1，什么情况都不会放大误差
@fragment
fn fs_pressure(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    if (!wet(p)) {
        return vec4<f32>(0.0);
    }
    var sum = 0.0;
    var n = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let q = p + select(select(-D, D, i == 3), select(-R, R, i == 1), i < 2);
        // 两头开口的那一面：外面那一格的压力存着 0
        if (wet(q) || (i < 2 && in_end(p))) {
            sum += ld(a_t, q).x;
            n += 1.0;
        }
    }
    if (n == 0.0) {
        return vec4<f32>(0.0);
    }
    let x = ld(a_t, p).xy;
    let jacobi = (sum - ld(b_t, p).x) / n;
    return vec4<f32>(x.x + it.a * (x.x - x.y) + it.c * (jacobi - x.x), x.x, 0.0, 0.0);
}

// 6. 减去压力梯度。a = 压力，b = 速度
@fragment
fn fs_project(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let c = ld(a_t, p).x;
    let v0 = ld(b_t, p).xy;
    var u = 0.0;
    if (x_face(p)) {
        u = v0.x - (ld(a_t, p + R).x - c);
    }
    var v = 0.0;
    if (wet(p) && wet(p + D)) {
        v = v0.y - (ld(a_t, p + D).x - c);
    }
    return vec4<f32>(u, v, 0.0, 0.0);
}

// —— 墨的平流 ——
// 一阶回溯加双线性插值每步都把墨抹开一点：一圈下来边缘糊开十倍、浓处掉三成、总墨量少一成多。这里：
// - 回溯走两段（中点法 RK2）：打着旋的流里一步直线回溯会往外偏，墨跟着往外甩；
// - 插值用单调三次（Hermite，斜率取两侧差分的调和平均，两侧异号取 0）：比双线性锐得多，又不会冲出相邻格子的范围；
// - MacCormack：先往回平流一次（第一遍），再把结果往前平流回来，与原来的差就是这一步抹掉的量，补回一半；
//   补完夹在回溯点四周四格的最小、最大之间，不生新的极值。
// 同一个转一圈再转回来的测试，误差只剩一阶双线性的六分之一，比单遍的三次插值再少三到四成

// 两侧差分 a、b 的调和平均（异号或有一个为 0 时取 0）：三次曲线在单调的一段里保持单调
fn mono_slope(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
    let s = a * b;
    let d = a + b;
    return select(vec4<f32>(0.0), 2.0 * s / select(d, vec4<f32>(1.0), d == vec4<f32>(0.0)), s > vec4<f32>(0.0));
}

// p1 到 p2 之间的单调三次 Hermite，p0、p3 只用来定斜率
fn mono_cubic(p0: vec4<f32>, p1: vec4<f32>, p2: vec4<f32>, p3: vec4<f32>, t: f32) -> vec4<f32> {
    let m1 = mono_slope(p1 - p0, p2 - p1);
    let m2 = mono_slope(p2 - p1, p3 - p2);
    let t2 = t * t;
    let t3 = t2 * t;
    return (2.0 * t3 - 3.0 * t2 + 1.0) * p1 + (t3 - 2.0 * t2 + t) * m1 + (3.0 * t2 - 2.0 * t3) * p2 + (t3 - t2) * m2;
}

fn dye_row(t: texture_2d<f32>, i: vec2<i32>, fx: f32) -> vec4<f32> {
    return mono_cubic(ld(t, i - R), ld(t, i), ld(t, i + R), ld(t, i + 2 * R), fx);
}

// 格子中心存的量在 x（格）处的单调三次插值：先横着插四行，再竖着插
fn dye_at(t: texture_2d<f32>, x: vec2<f32>) -> vec4<f32> {
    let g = x - vec2<f32>(0.5);
    let i = vec2<i32>(floor(g));
    let f = g - floor(g);
    return mono_cubic(dye_row(t, i - D, f.x), dye_row(t, i, f.x), dye_row(t, i + D, f.x), dye_row(t, i + 2 * D, f.x), f.y);
}

// 从 x 沿速度场（b）倒着走 dt 秒到哪里：先走半步看那里的速度，再按它走一整步。dt 取负就是往前走
fn trace(x: vec2<f32>, dt: f32) -> vec2<f32> {
    let mid = x - 0.5 * dt * vel_at(b_t, x);
    return x - dt * vel_at(b_t, mid);
}

// 7a. 墨往回平流一次（MacCormack 的预测）。a = 墨，b = 速度
@fragment
fn fs_advect_dye_predict(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    if (!wet(p)) {
        return vec4<f32>(0.0);
    }
    return dye_at(a_t, trace(pos.xy, k.dt));
}

// 7b. 校正、化淡，落点加墨。a = 原来的墨，b = 速度，c = 7a 的结果
@fragment
fn fs_advect_dye(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    if (!wet(p)) {
        return vec4<f32>(0.0);
    }
    let x = pos.xy;
    // 预测的结果再往前平流回来，与原来的墨之差是这一步的误差
    let back = dye_at(c_t, trace(x, -k.dt));
    var d = ld(c_t, p) + 0.5 * (ld(a_t, p) - back);
    let g = trace(x, k.dt) - vec2<f32>(0.5);
    let c = vec2<i32>(floor(g));
    let q0 = ld(a_t, c);
    let q1 = ld(a_t, c + R);
    let q2 = ld(a_t, c + D);
    let q3 = ld(a_t, c + R + D);
    d = clamp(d, min(min(q0, q1), min(q2, q3)), max(max(q0, q1), max(q2, q3))) * exp(k.dye_decay * k.dt);
    for (var i = 0; i < i32(k.count); i += 1) {
        let sp = k.splats[i];
        let e = x - sp.xy;
        let w = exp(-dot(e, e) / max(sp.z * sp.z, 1e-4));
        d += k.dyes[i] * w;
    }
    return min(d, vec4<f32>(1.0));
}
