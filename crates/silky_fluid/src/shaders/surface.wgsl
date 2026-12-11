// 液态玻璃的水面（见 surface.rs）：线性化的浅水方程，交错网格（Arakawa C），辛欧拉一步两遍。
//
//   ∂h/∂t = −∇·u
//   ∂u/∂t = −c²∇h + σ∇(∇²h) − γu + ν∇²u + 外力
//
// 长度、时间都按格子与秒：h 是水面高出静止水面多少格，u 是每秒多少格。σ 那一项是表面张力，短波跑得比长波快（色散），
// 一圈涟漪会散成一串细浪，不是一道齐整的圆环；γ 让整片水面按指数衰减，ν 让短波衰减得更快（细碎的格子噪声先没）。
//
// 空间离散是各向同性的四阶格式（见 smooth_diff、fs_lap）。普通的五点差分下波沿对角线比沿坐标轴快：波长六格的差 4.5%，
// 三格的（色散让它们跑在一圈涟漪的最前面）差 19%，一圈细浪跑一会儿就成了圆角方形；它比真解慢的那一截（k⁴/12）也一路累积。
// 现在面上的差分横向掺进两侧平行的面（权重 1/12），散度再取它就是各向同性的九点拉普拉斯 L（对角与坐标轴差 0.2%、2.5%）；
// 波速那一项用 h − κ·Lh 的梯度，κ = (1 − c²dt²)/12 同时消掉空间离散慢的那一截与辛欧拉快的那一截（c²dt²/12），
// 色散关系对到 k⁴。与这组方程的精确解（逐波数的阻尼振子 + 汉克尔变换）对照，0.5 秒时误差 5.1% → 2.6%、最大 0.21 → 0.08，
// 方向上的差别 1.7% → 0.2%。L 按“散度取梯度”在单独一遍里算好（池壁上通量为 0），同一个面的梯度两遍用的是同一个式子，
// 算子对称负定，池壁边上也稳定。
//
// 纹素 (i, j) 存 (h_ij, u_{i+½, j}, v_{i, j+½}, 池号 + 1)：h 在格子中心，u 在右边的面上，v 在下边的面上。
// 每块玻璃各是一池：两边不是同一池的面上速度为 0，水碰到玻璃的边就反射回去。网格（窗口）的四条边是开着的：
// 玻璃伸出窗口时水在外面还接着，边上的流量照抄里面的。窄的玻璃里速度每秒多衰减 drag / r³（r 为那块玻璃的半宽），隐式地乘上去，多窄都稳定。
//
// 分两层（见 surface.rs 开头），同一套式子各算一遍，s.layer 选用 mask 的哪两个通道：
// - 底下一层（b 为池号 + 1、a 为半宽）：叠在别的玻璃里的框不是池壁，浪从框底下穿过去；
// - 上面一层（r、g）：框自己的水，框的边是池壁。底下那一层的浪从框里往外走、过框的边时，框把往外的那部分（出射的特征量
//   (c·h + u_n) / 2）挡回 trap 份，留在框里（见 fs_height 的 trapped）；往里来的不挡。读水面看的是两层相加（fs_show）

struct Sim {
    // 网格尺寸（格）
    size: vec2<f32>,
    dt: f32,
    // 波速的平方（格² / 秒²）
    c2: f32,
    // 速度的衰减率 γ（1/秒）
    damp: f32,
    // 黏度 ν（格² / 秒）
    visc: f32,
    // 表面张力 σ（格⁴ / 秒²）
    sigma: f32,
    // 这一步的外力个数
    count: f32,
    // 窄处的拖拽（格³ / 秒）
    drag: f32,
    // 波速那一项的四阶修正 κ = (1 − c²dt²) / 12（见文件开头）
    kappa: f32,
    // 0 为底下那一层，1 为上面那一层（框自己的水）
    layer: f32,
    // 框挡回来、留在框里的那一份（见文件开头）
    trap: f32,
    // 外力：中心 x、y（格），半径（格），按下去的深度（格）
    splats: array<vec4<f32>, 16>,
    // 外力：推一把的速度 x、y（格 / 秒），落在第几池（池号 + 1：只扰动这一池），1 为整池一起甩（惯性，见 Splat::Kick）、0 为按半径推
    pushes: array<vec4<f32>, 16>,
}

@group(0) @binding(0) var<uniform> s: Sim;
@group(0) @binding(1) var state: texture_2d<f32>;
@group(0) @binding(2) var mask: texture_2d<f32>;
// 各格的 L h（fs_lap 写的；它自己那一遍不读）
@group(0) @binding(3) var lap_t: texture_2d<f32>;
// 上面那一层：底下那一层这一子步算好速度之后的水面（h 还是旧的；fs_show 读的是算完高度的）。底下那一层自己不读
@group(0) @binding(4) var base_t: texture_2d<f32>;

const R = vec2<i32>(1, 0);
const D = vec2<i32>(0, 1);

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

fn inside(p: vec2<i32>) -> bool {
    return all(p >= vec2<i32>(0)) && all(p < vec2<i32>(s.size));
}

fn st(p: vec2<i32>) -> vec4<f32> {
    return textureLoad(state, clamp(p, vec2<i32>(0), vec2<i32>(s.size) - vec2<i32>(1)), 0);
}

fn mask_at(p: vec2<i32>) -> vec4<f32> {
    return textureLoad(mask, clamp(p, vec2<i32>(0), vec2<i32>(s.size) - vec2<i32>(1)), 0);
}

// 格子在这一层属于第几池（池号 + 1）；墙、网格外面为 0
fn pool(p: vec2<i32>) -> f32 {
    let m = mask_at(p);
    return select(0.0, select(m.b, m.r, s.layer > 0.5), inside(p));
}

// 格子在底下那一层属于第几池
fn base_pool(p: vec2<i32>) -> f32 {
    return select(0.0, mask_at(p).b, inside(p));
}

// 有水的格子：在玻璃里面，网格外面一律算墙
fn wet(p: vec2<i32>) -> bool {
    return pool(p) > 0.5;
}

fn lap_at(p: vec2<i32>) -> f32 {
    return textureLoad(lap_t, clamp(p, vec2<i32>(0), vec2<i32>(s.size) - vec2<i32>(1)), 0).r;
}

// 格 p 的 3×3 邻域：水面状态、L h 与“与 p 同一池”。下标 (dx + 1) + 3 (dy + 1)，4 是 p 自己。
// 每个格只读一次：按面去问“这两格通不通”的话，一个面要把同一格的池号读上好几遍
struct Hood {
    s: array<vec4<f32>, 9>,
    l: array<f32, 9>,
    same: array<bool, 9>,
}

fn hood(p: vec2<i32>, here: f32, with_lap: bool) -> Hood {
    var n: Hood;
    for (var k = 0; k < 9; k += 1) {
        let q = p + vec2<i32>(k % 3 - 1, k / 3 - 1);
        n.s[k] = st(q);
        n.same[k] = pool(q) == here;
        n.l[k] = 0.0;
        if (with_lap) {
            n.l[k] = lap_at(q);
        }
    }
    return n;
}

// 面 (a, b) 上的差，横向按 1/12 掺进两侧平行的面 (a1, b1)、(a2, b2)；那个面不在这一池（池壁）时按镜像用中间这个面的。
// 散度再取它：内部是 (4·四邻 + 四角 − 20·中心) / 6，池壁边上通量为 0。v 是这几格的值，same 是它们在不在这一池
fn smooth_diff(v: array<f32, 9>, same: array<bool, 9>, a: i32, b: i32, a1: i32, b1: i32, a2: i32, b2: i32) -> f32 {
    let d0 = v[b] - v[a];
    let d1 = select(d0, v[b1] - v[a1], same[a1] && same[b1]);
    let d2 = select(d0, v[b2] - v[a2], same[a2] && same[b2]);
    return (10.0 * d0 + d1 + d2) / 12.0;
}

// 邻域里四个面上的差（右、左、下、上；左、上两个面的方向仍是从左往右、从上往下）。各面的两侧：
// 右面 (4,5) 两侧 (7,8)、(1,2)；左面 (3,4) 两侧 (6,7)、(0,1)；下面 (4,7) 两侧 (5,8)、(3,6)；上面 (1,4) 两侧 (2,5)、(0,3)
fn face_diffs(v: array<f32, 9>, same: array<bool, 9>) -> vec4<f32> {
    return vec4<f32>(
        smooth_diff(v, same, 4, 5, 7, 8, 1, 2),
        smooth_diff(v, same, 3, 4, 6, 7, 0, 1),
        smooth_diff(v, same, 4, 7, 5, 8, 3, 6),
        smooth_diff(v, same, 1, 4, 2, 5, 0, 3),
    );
}

fn heights(n: Hood) -> array<f32, 9> {
    var h: array<f32, 9>;
    for (var k = 0; k < 9; k += 1) {
        h[k] = n.s[k].r;
    }
    return h;
}

// p 与 q 之间那个面上的速度这一步留下多少：窄处的拖拽按两格里窄的那块玻璃算
fn keep(p: vec2<i32>, q: vec2<i32>) -> f32 {
    let mp = textureLoad(mask, p, 0);
    let mq = textureLoad(mask, q, 0);
    let r = max(select(min(mp.a, mq.a), min(mp.g, mq.g), s.layer > 0.5), 0.5);
    return 1.0 / (1.0 + s.dt * s.drag / (r * r * r));
}

// 第 k 个外力在 x（格）处的权重
fn splat_w(k: i32, x: vec2<f32>) -> f32 {
    let sp = s.splats[k];
    let d = x - sp.xy;
    return exp(-dot(d, d) / max(sp.z * sp.z, 1e-4));
}

// 第 k 个外力是整池一起甩（惯性，见 Splat::Kick）
fn is_kick(k: i32) -> bool {
    return s.pushes[k].w > 0.5;
}

// 整池一起甩时，p 与 p + dir 之间那个面上给的速度打几折：沿 dir 离池壁（墙、别的池）越近越少，紧挨着为 0，十二格开外不打折
// （每两格量一次）。池壁上的速度是 0，甩一下要是满池一样，贴着池壁速度一下子从 −Δv 跳到 0，是一道陡坎，色散把它散成一排排细浪；
// 渐变的那一段越宽，池壁边堆起的浪越宽、跑起来越不散（四格时撞回来的浪还拖着一串细纹）；
// 叠在上面的玻璃在这一池里挖出的洞的边也是池壁，所以不能只按这一池的外框算，要按身边的格子量。
// 网格（窗口）的边不算：玻璃伸出窗口时（抽屉从窗口外滑进来）它在外面还接着，按池壁打折的话这道“墙”每帧扫过一截水，留下一道道坎
fn wall_ease(p: vec2<i32>, dir: vec2<i32>, here: f32) -> f32 {
    var gap = 12.0;
    for (var i = 2; i <= 12; i += 2) {
        let a = p - dir * i;
        let b = p + dir * (i + 1);
        if ((inside(a) && pool(a) != here) || (inside(b) && pool(b) != here)) {
            gap = min(gap, f32(i - 1));
        }
    }
    return smoothstep(0.0, 12.0, gap);
}

// 第 k 个坑在 x 处按下去多少（整池一起甩的不按）：中间按下去，外面一圈两倍宽的隆起把水补回来，总体积为零。
// 不然每按一下整块水面就降一点，按多了水面整体偏得很远，半精度剩给涟漪的精度越来越少
fn drop_at(k: i32, x: vec2<f32>) -> f32 {
    if (is_kick(k)) {
        return 0.0;
    }
    let sp = s.splats[k];
    let d = x - sp.xy;
    let r2 = dot(d, d) / max(sp.z * sp.z, 1e-4);
    return sp.w * (exp(-r2) - 0.25 * exp(-0.25 * r2));
}

// 第一遍：各格的 L h = 四个面上平滑过的差的散度（池壁上的面通量为 0）
@fragment
fn fs_lap(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let here = pool(p);
    if (here < 0.5) {
        return vec4<f32>(0.0);
    }
    let n = hood(p, here, false);
    let g = face_diffs(heights(n), n.same);
    let l = select(0.0, g.x, n.same[5]) - select(0.0, g.y, n.same[3]) + select(0.0, g.z, n.same[7]) - select(0.0, g.w, n.same[1]);
    return vec4<f32>(l, 0.0, 0.0, 0.0);
}

// 第二遍：面上的速度。读旧的 h、u、v 与 L h，写新的 u、v（h 原样带过去）
@fragment
fn fs_velocity(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let here = pool(p);
    if (here < 0.5) {
        return vec4<f32>(0.0);
    }
    let n = hood(p, here, true);
    let c = n.s[4];
    let hc = c.r;
    let gh = face_diffs(heights(n), n.same);
    let gl = face_diffs(n.l, n.same);
    // 面上速度 (u, v) 的九点拉普拉斯（黏度项：短波衰减得一样快，不论朝哪个方向）。墙里的速度是 0
    let near = n.s[1].gb + n.s[3].gb + n.s[5].gb + n.s[7].gb;
    let corner = n.s[0].gb + n.s[2].gb + n.s[6].gb + n.s[8].gb;
    let visc = s.visc * (4.0 * near + corner - 20.0 * c.gb) / 6.0;
    // −c²∇(h − κLh) + σ∇(Lh)
    let lk = s.c2 * s.kappa + s.sigma;
    var u = 0.0;
    // 网格（窗口）的右边、下边是开着的：玻璃伸出窗口时（抽屉滑进来、滚到一半的消息框）水在外面还接着，按墙算的话
    // 每帧都在窗口边上截出一道坎，玻璃一挪就带进池子里，一帧一道，满池竖着的台阶。边上那个面的速度照抄里面那个面
    if (!inside(p + R)) {
        u = select(0.0, n.s[3].g, n.same[3]);
    }
    if (n.same[5]) {
        let a = -s.c2 * gh.x + lk * gl.x - s.damp * c.g + visc.x;
        u = (c.g + s.dt * a) * keep(p, p + R);
        let face = vec2<f32>(p) + vec2<f32>(1.0, 0.5);
        var ease = -1.0;
        for (var k = 0; k < i32(s.count); k += 1) {
            if (s.pushes[k].z == here) {
                if (is_kick(k)) {
                    if (ease < 0.0) {
                        ease = wall_ease(p, R, here);
                    }
                    u += s.pushes[k].x * ease;
                } else {
                    u += s.pushes[k].x * splat_w(k, face);
                }
            }
        }
    }
    var v = 0.0;
    if (!inside(p + D)) {
        v = select(0.0, n.s[1].b, n.same[1]);
    }
    if (n.same[7]) {
        let a = -s.c2 * gh.z + lk * gl.z - s.damp * c.b + visc.y;
        v = (c.b + s.dt * a) * keep(p, p + D);
        let face = vec2<f32>(p) + vec2<f32>(0.5, 1.0);
        var ease = -1.0;
        for (var k = 0; k < i32(s.count); k += 1) {
            if (s.pushes[k].z == here) {
                if (is_kick(k)) {
                    if (ease < 0.0) {
                        ease = wall_ease(p, D, here);
                    }
                    v += s.pushes[k].y * ease;
                } else {
                    v += s.pushes[k].y * splat_w(k, face);
                }
            }
        }
    }
    return vec4<f32>(hc, u, v, here);
}

fn base_at(p: vec2<i32>) -> vec4<f32> {
    return textureLoad(base_t, clamp(p, vec2<i32>(0), vec2<i32>(s.size) - vec2<i32>(1)), 0);
}

// 框（上面那一层）在格 p 的这一子步从底下那一层留下来多少水（格 / 秒）：p 挨着框的边、底下那一层的水从边上流过去（两边同一池）的那几个面上，
// 往外走的那部分（出射的特征量 (c·h + u_n) / 2，u_n 为朝外的速度：纯往外走的浪就是 u_n，纯往里来的为 0）挡回 trap 份。
// 底下那一层照旧流出去，框里就多出这一份，是往回走的浪：等于框的边把出去的浪反射回来 trap 份，而底下的浪不受影响
fn trapped(p: vec2<i32>, here: f32) -> f32 {
    let bp = base_pool(p);
    if (bp < 0.5 || s.trap <= 0.0) {
        return 0.0;
    }
    let c = sqrt(s.c2);
    let b = base_at(p);
    var gain = 0.0;
    // 右、左、下、上四个面：对面那一格，与朝外的速度（右、下两个面的速度存在 p，左、上的在对面那一格）
    var qs = array<vec2<i32>, 4>(p + R, p - R, p + D, p - D);
    var un = array<f32, 4>(b.g, -base_at(p - R).g, b.b, -base_at(p - D).b);
    for (var k = 0; k < 4; k += 1) {
        let q = qs[k];
        if (pool(q) != here && base_pool(q) == bp) {
            let hf = 0.5 * (b.r + base_at(q).r);
            gain += 0.5 * s.trap * (c * hf + un[k]);
        }
    }
    return gain;
}

// 第三遍：水面高度按新的速度散度变化，再按下外力
@fragment
fn fs_height(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    if (!wet(p)) {
        return vec4<f32>(0.0);
    }
    let c = st(p);
    // 网格最左、最上那一列外面也是开着的（见 fs_velocity）：流进来的与流出去的一样多（st 会把越界的下标夹回自己，不能拿来用）
    let uw = select(c.g, st(p - R).g, p.x > 0);
    let vu = select(c.b, st(p - D).b, p.y > 0);
    var h = c.r - s.dt * (c.g - uw + c.b - vu);
    if (s.layer > 0.5) {
        h += s.dt * trapped(p, pool(p));
    }
    let center = vec2<f32>(p) + vec2<f32>(0.5);
    let here = pool(p);
    for (var k = 0; k < i32(s.count); k += 1) {
        if (s.pushes[k].z == here) {
            h -= drop_at(k, center);
        }
    }
    return vec4<f32>(h, c.g, c.b, here);
}

// 读水面用的那张：框里是两层相加（池号取框的），别处是底下那一层。state 绑的是上面那一层，base_t 是底下那一层算完的水面
@fragment
fn fs_show(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let m = mask_at(p);
    let under = select(0.0, base_at(p).r, m.b > 0.5);
    if (m.r > 0.5) {
        return vec4<f32>(st(p).r + under, 0.0, 0.0, m.r);
    }
    return vec4<f32>(under, 0.0, 0.0, m.b);
}
