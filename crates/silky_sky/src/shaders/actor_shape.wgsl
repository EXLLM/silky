// 人物的形体：从离屏画面的 alpha 推出一个“充了气”的高度场（Ink-and-Ray、Monster Mash 那种充气），见 actor.rs。
//
// 轮廓里解泊松方程 −Δf = 1、轮廓外 f = 0，高度 h = √(2f)（形体图存 f，h 按像素算，见 fs_finish）。一条宽 2R 的长条（胳膊、腿、一绺头发）f = (R² − x²)/2，
// 剖面正好是半径 R 的圆；圆盘是压扁一点的半球（中间高是半径的 0.71 倍）。法线在轮廓上正好垂直视线，往里平滑地转向正面，
// 窄的地方（脖子、腰）自己凹下去。原来把 alpha 模糊成三种宽度当高度：轮廓上只塌下去一半，边上的法线最多斜到四五十度，
// 胳膊和身子粘成一团，剖面是钟形不是圆的。
//
// 发丝、抗锯齿的边是部分覆盖：方程写成 c·(−Δf − 1) + (1 − c)·κ·f = 0，c 为覆盖度。c = 1 是泊松方程，c = 0 把 f 钉在 0。
// 长度一律按最细一层的格算（一格 h = 2^层号）。
//
// 解法是多重网格 V(1,1) 循环：每层先一次加权 Jacobi，残差按 2×2 平均限制到粗一层（粗一层解误差方程），粗层的误差双线性插值回来加上
// 再一次 Jacobi；最粗一层（每边不超过 COARSE 格）在一个片元里直接迭代到收敛。最细一层对粗层修正做阻尼。
// 粗一层“从 0 开始的那次 Jacobi”和限制残差在同一遍里写
// （两个输出），插值修正和后一次 Jacobi 也是一遍：一轮只要 2 × 层数 + 2 遍。每一遍都很小，显卡上的固定开销（每遍九微秒上下）
// 才是大头，原来 V(2,2) 一轮 31 遍 0.28 ms。粗层的覆盖度是四格平均再开方：直接平均的话窄缝（胳膊和身子之间）在粗层里被填上，
// 粗层的解偏高，收敛慢一半。从 0 开始先算数轮，之后每次从上一次的解接着一轮。

struct Step {
    // 这一层一格多宽（最细一层的格）
    h: f32,
    cell_in_actor_heights: f32,
    // fs_down 用：一个目标纹素在来源里多大（uv），来源里用到的部分
    dir: vec2<f32>,
    uv_max: vec2<f32>,
    pad: vec2<f32>,
}

@group(0) @binding(0) var<uniform> s: Step;
// 各遍读的东西（见每个入口的注释）。都按格读，不插值
@group(0) @binding(1) var t0: texture_2d<f32>;
@group(0) @binding(2) var t1: texture_2d<f32>;
@group(0) @binding(3) var t2: texture_2d<f32>;
@group(0) @binding(4) var t3: texture_2d<f32>;
// fs_down 的来源：离屏画面（预乘 alpha）
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
// fs_layered 的来源：2D Rig 按网格画出来的形体（silky_rig 的 gpu.wgsl fs_shape：前表面高度、坡度、这一层的厚度，像素）
@group(1) @binding(2) var layered: texture_2d<f32>;

// 部分覆盖的格被钉住的力度（最细一层的格算，1/格²）
const KAPPA: f32 = 32.0;
// Jacobi 的权重：0.8 对 2D 泊松的高频误差压得最狠
const OMEGA: f32 = 0.8;
// 粗网格无法精确表示细一层的轮廓。全量修正会越过解，下一帧反向过冲，反复累积后整片法线和阴影闪烁。
const FINE_CORRECTION: f32 = 0.5;
// 最粗一层每边最多几格（actor.rs 的 COARSE 一致）、在片元里迭代几轮。每个片元都把整张算一遍：
// 12×12 的话一百多个片元各迭代一百多格 × 64 轮，光这一遍 0.7 ms；4×4 只有十六格，多一层网格换回来
const COARSE: i32 = 4;
const COARSE_ITERS: i32 = 8;

struct V {
    @builtin(position) pos: vec4<f32>,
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

// 缩小：s.dir 为一个目标纹素在来源里的大小，取八个点，细发丝才不闪。r 是覆盖度。
// 来源带 mipmap 时（受光的立绘按原图传上来）八个点约合每边 2.8 个，各按那么大挑一级；2D Rig 的离屏纹理只有一级
@fragment
fn fs_down(v: V) -> @location(0) vec4<f32> {
    let d = s.dir;
    let dims = vec2<f32>(textureDimensions(src));
    let lod = max(log2(max(d.x * dims.x, d.y * dims.y) / 2.8), 0.0);
    var sum = 0.0;
    let offsets = array<vec2<f32>, 8>(
        vec2<f32>(-0.375, -0.125), vec2<f32>(0.125, -0.375), vec2<f32>(0.375, 0.125), vec2<f32>(-0.125, 0.375),
        vec2<f32>(-0.125, -0.375), vec2<f32>(0.375, -0.125), vec2<f32>(0.125, 0.375), vec2<f32>(-0.375, 0.125),
    );
    for (var i = 0; i < 8; i += 1) {
        sum += textureSampleLevel(src, samp, v.uv * s.uv_max + offsets[i] * d, lod).a;
    }
    return vec4<f32>(sum / 8.0, 0.0, 0.0, 1.0);
}

fn load(t: texture_2d<f32>, p: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(t));
    if (any(p < vec2<i32>(0)) || any(p >= size)) {
        return 0.0;
    }
    return textureLoad(t, p, 0).r;
}

// 粗一层的覆盖度（t0 = 细一层的覆盖度）：四格平均再开方
@fragment
fn fs_cover(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy) * 2;
    let a = load(t0, p) + load(t0, p + vec2<i32>(1, 0)) + load(t0, p + vec2<i32>(0, 1)) + load(t0, p + vec2<i32>(1, 1));
    return vec4<f32>(sqrt(a * 0.25), 0.0, 0.0, 1.0);
}

// 覆盖度的闭运算（先膨胀、再腐蚀，半径两格的圆）：2D Rig、立绘里人物内部常有透明的细缝（发丝之间、胳膊和身子之间），
// 这些缝在方程里被钉成 0，高度场上是一个个深坑，坑边的法线乱转、天光遮蔽一块块发黑（脸上、头发上的脏斑）。两格以内的缝填上，
// 外轮廓不动（凸的地方闭运算不改，只填窄的凹口）；画面本身的透明还是透明的
fn close_disc(p: vec2<i32>, dilate: bool) -> f32 {
    var v = select(1.0, 0.0, dilate);
    for (var y = -2; y <= 2; y += 1) {
        for (var x = -2; x <= 2; x += 1) {
            if (x * x + y * y <= 5) {
                let c = load(t0, p + vec2<i32>(x, y));
                v = select(min(v, c), max(v, c), dilate);
            }
        }
    }
    return v;
}

@fragment
fn fs_dilate(v: V) -> @location(0) vec4<f32> {
    return vec4<f32>(close_disc(vec2<i32>(v.pos.xy), true), 0.0, 0.0, 1.0);
}

@fragment
fn fs_erode(v: V) -> @location(0) vec4<f32> {
    return vec4<f32>(close_disc(vec2<i32>(v.pos.xy), false), 0.0, 0.0, 1.0);
}

// 对角线上的系数：A f = diag·f − c·Σ邻居/h²
fn diag(c: f32, h: f32) -> f32 {
    return 4.0 * c / (h * h) + (1.0 - c) * KAPPA;
}

fn neighbors(t: texture_2d<f32>, p: vec2<i32>) -> f32 {
    return load(t, p + vec2<i32>(1, 0)) + load(t, p - vec2<i32>(1, 0)) + load(t, p + vec2<i32>(0, 1)) + load(t, p - vec2<i32>(0, 1));
}

// 一次加权 Jacobi：t0 = f，t1 = 覆盖度 c，t2 = 右边 b
@fragment
fn fs_smooth(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy);
    let c = load(t1, p);
    if (c <= 0.0) {
        return vec4<f32>(0.0);
    }
    let b = load(t2, p);
    let h = s.h;
    let f = load(t0, p);
    let next = (b + c * neighbors(t0, p) / (h * h)) / diag(c, h);
    return vec4<f32>(mix(f, next, OMEGA), 0.0, 0.0, 1.0);
}

fn residual(p: vec2<i32>) -> f32 {
    let c = load(t1, p);
    if (c <= 0.0) {
        return 0.0;
    }
    let h = s.h;
    let af = diag(c, h) * load(t0, p) - c * neighbors(t0, p) / (h * h);
    return load(t2, p) - af;
}

struct Restricted {
    // 粗一层的右边
    @location(0) b: vec4<f32>,
    // 粗一层的误差从 0 开始做一次 Jacobi
    @location(1) f: vec4<f32>,
}

// 残差限制到粗一层：t0 = 细一层的 f，t1 = 细一层的 c，t2 = 细一层的 b，t3 = 粗一层的 c；s.h 是细一层的格宽
@fragment
fn fs_residual(v: V) -> Restricted {
    let coarse = vec2<i32>(v.pos.xy);
    let p = coarse * 2;
    let size = vec2<i32>(textureDimensions(t1));
    var sum = 0.0;
    for (var k = 0; k < 4; k += 1) {
        let q = p + vec2<i32>(k & 1, k >> 1);
        if (all(q < size)) {
            sum += residual(q);
        }
    }
    let c = load(t3, coarse);
    let b = select(0.0, sum * 0.25, c > 0.0);
    var o: Restricted;
    o.b = vec4<f32>(b, 0.0, 0.0, 1.0);
    o.f = vec4<f32>(OMEGA * b / diag(c, s.h * 2.0), 0.0, 0.0, 1.0);
    return o;
}

// 最粗一层：在一个片元里把误差方程迭代到收敛（每个片元都算一遍整张，格子不过一两百个）。t1 = 覆盖度，t2 = 右边
@fragment
fn fs_coarse(v: V) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(t1));
    let w = min(size.x, COARSE);
    let hgt = min(size.y, COARSE);
    var cs: array<f32, 16>;
    var bs: array<f32, 16>;
    var e: array<f32, 16>;
    for (var y = 0; y < hgt; y += 1) {
        for (var x = 0; x < w; x += 1) {
            let i = y * COARSE + x;
            cs[i] = load(t1, vec2<i32>(x, y));
            bs[i] = load(t2, vec2<i32>(x, y));
            e[i] = 0.0;
        }
    }
    let h2 = s.h * s.h;
    // 高斯-赛德尔，来回两个方向交替扫（对称）
    for (var it = 0; it < COARSE_ITERS; it += 1) {
        for (var k = 0; k < w * hgt; k += 1) {
            let kk = select(k, w * hgt - 1 - k, (it & 1) == 1);
            let x = kk % w;
            let y = kk / w;
            let i = y * COARSE + x;
            var n = 0.0;
            if (x > 0) { n += e[i - 1]; }
            if (x < w - 1) { n += e[i + 1]; }
            if (y > 0) { n += e[i - COARSE]; }
            if (y < hgt - 1) { n += e[i + COARSE]; }
            let c = cs[i];
            e[i] = (bs[i] + c * n / h2) / diag(c, s.h);
        }
    }
    let p = vec2<i32>(v.pos.xy);
    return vec4<f32>(e[clamp(p.y, 0, COARSE - 1) * COARSE + clamp(p.x, 0, COARSE - 1)], 0.0, 0.0, 1.0);
}

// 粗一层的误差（t3）在细一层 p 这一格的值：格心对格心的双线性
fn prolong(p: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(t1));
    if (any(p < vec2<i32>(0)) || any(p >= size)) {
        return 0.0;
    }
    let x = (vec2<f32>(p) + 0.5) * 0.5 - 0.5;
    let i = vec2<i32>(floor(x));
    let t = x - floor(x);
    let cs = vec2<i32>(textureDimensions(t3)) - 1;
    let a = textureLoad(t3, clamp(i, vec2<i32>(0), cs), 0).r;
    let b = textureLoad(t3, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), cs), 0).r;
    let c = textureLoad(t3, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), cs), 0).r;
    let d = textureLoad(t3, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), cs), 0).r;
    return mix(mix(a, b, t.x), mix(c, d, t.x), t.y);
}

fn corrected(p: vec2<i32>) -> f32 {
    let c = load(t1, p);
    if (c <= 0.0) {
        return 0.0;
    }
    // 只让粗层修正延伸到在本层仍与邻格相连的部分。轮廓外的值必须始终为 0。
    let coupled = (4.0 * c / (s.h * s.h)) / diag(c, s.h);
    let damping = select(1.0, FINE_CORRECTION, s.h == 1.0);
    return load(t0, p) + prolong(p) * coupled * damping;
}

// 加上粗一层插值回来的误差，接着一次 Jacobi：t0 = f，t1 = c，t2 = b，t3 = 粗一层的误差
@fragment
fn fs_correct(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy);
    let c = load(t1, p);
    if (c <= 0.0) {
        return vec4<f32>(0.0);
    }
    let h = s.h;
    let f = corrected(p);
    let n = corrected(p + vec2<i32>(1, 0)) + corrected(p - vec2<i32>(1, 0)) + corrected(p + vec2<i32>(0, 1)) + corrected(p - vec2<i32>(0, 1));
    let next = (load(t2, p) + c * n / (h * h)) / diag(c, h);
    return vec4<f32>(mix(f, next, OMEGA), 0.0, 0.0, 1.0);
}

fn field(p: vec2<i32>) -> f32 {
    return max(load(t0, p), 0.0);
}

// 结果：r 是 f（高度 h = √(2f)，格），gb 是 f 沿 x、y（屏幕朝下）的梯度，a 覆盖度。t0 = f，t1 = c。
// 存 f 不存 h：轮廓附近 f 随离边的距离线性变化，双线性插值是准的；h 在那里是开方的形状，插值会把“法线转到和视线垂直”的那一圈
// 抹宽成一整格（屏幕上四个像素），掠射的菲涅尔把它照成一圈白边。h 和它的梯度在用的时候按像素从 f 算（actor.wgsl 的 shape）
@fragment
fn fs_finish(v: V) -> Finished {
    let p = vec2<i32>(v.pos.xy);
    let fx = field(p + vec2<i32>(1, 0)) - field(p - vec2<i32>(1, 0));
    let fy = field(p + vec2<i32>(0, 1)) - field(p - vec2<i32>(0, 1));
    // 宽的地方压扁成椭圆（与 silky_rig 的 gpu.wgsl fs_shape 同一个算法）：整个轮廓充气时身子、两边的头发、袖子连成一块，
    // 半厚等于半宽，又高又实，腿、手臂整条被它挡住。圆剖面上局部的半宽 R² = 2f + |∇f|²，半厚按 1/√(1 + (R/c)²) 压，
    // c 为形体图高度的 SQUASH 倍（人物大致占满显示框）
    let f = max(field(p), 0.0);
    let g = vec2<f32>(fx, fy) * 0.5;
    let c = SQUASH * f32(textureDimensions(t1).y);
    let k = 1.0 / (1.0 + (2.0 * f + dot(g, g)) / (c * c));
    var o: Finished;
    // h' = √k·h：f' = k·f，∇f' ≈ k·∇f（R 沿剖面不变，长条上精确）
    o.shape = vec4<f32>(k * f, k * g, load(t1, p));
    // 前后对称，厚度是高度的两倍
    o.thick = vec4<f32>(2.0 * sqrt(2.0 * k * f), 0.0, 0.0, 1.0);
    return o;
}

// 见 fs_finish：与 silky_rig 的 bulk.rs CAP 一致
const SQUASH: f32 = 0.06;

// 形体图（同 fs_finish 的约定）和每格那一层的厚度（格）
struct Finished {
    @location(0) shape: vec4<f32>,
    @location(1) thick: vec4<f32>,
}

// 挡光用的体积（actor.wgsl 的 slab）：r 底面、g 顶面（格，FLAT 之前），b 覆盖度；没有人物的格是 (0, 0, 0)（画布那一层，取样插值时不出怪值）。
// 往下一级级取最低的底、最高的顶、最大的覆盖度（fs_slab_down）：沿光线走得远、一步跨好几格时按一步的长度取那一级，看这一步里有没有挡光的东西。
// 原来只取最细一级：一步只看落点那一格，影子的尾巴随着落点落没落在挡光的东西上一截截地跳，细的发丝走远了时有时无。
// 取平均也不行：墙边上地面和墙顶一平均，墙在边上矮了一截，影子的尾巴来回起伏。t0 = 形体图（fs_finish / fs_layered），t1 = 厚度
@fragment
fn fs_slab(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy);
    let s = textureLoad(t0, p, 0);
    if (s.a <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let top = sqrt(2.0 * max(s.r, 0.0));
    return vec4<f32>(top - textureLoad(t1, p, 0).r, top, s.a, 1.0);
}

// 上一级（t0）里最低的底、最高的顶、最大的覆盖度：取 2×2 再往外扩一格（4×4），一级级累起来正好往外扩出这一级的一格。
// 取样在两格之间插值，不扩的话墙边上那一格只有一半高，挡光随落点来回起伏
@fragment
fn fs_slab_down(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy) * 2;
    let size = vec2<i32>(textureDimensions(t0));
    var o = textureLoad(t0, min(p, size - 1), 0);
    for (var y = -1; y <= 2; y += 1) {
        for (var x = -1; x <= 2; x += 1) {
            let q = p + vec2<i32>(x, y);
            if (all(q >= vec2<i32>(0)) && all(q < size)) {
                let s = textureLoad(t0, q, 0);
                o = vec4<f32>(min(o.r, s.r), max(o.g, s.g), max(o.b, s.b), 1.0);
            }
        }
    }
    return o;
}

// 2D Rig：每个网格自己的形体已经按此刻的形变画好了（layered，像素），缩到形体图的格上。覆盖度同 fs_down 取 alpha；
// 高度、坡度、厚度只在画到了的地方（厚度 > 0）平均，换成格：f = h²/2、∇f = h·∇h，与整体充气的形体图同一个约定
@fragment
fn fs_layered(v: V) -> Finished {
    let d = s.dir;
    let dims = vec2<f32>(textureDimensions(src));
    let offsets = array<vec2<f32>, 8>(
        vec2<f32>(-0.375, -0.125), vec2<f32>(0.125, -0.375), vec2<f32>(0.375, 0.125), vec2<f32>(-0.125, 0.375),
        vec2<f32>(-0.125, -0.375), vec2<f32>(0.375, -0.125), vec2<f32>(0.125, 0.375), vec2<f32>(-0.375, 0.125),
    );
    var cover = 0.0;
    var sum = vec4<f32>(0.0);
    var n = 0.0;
    // 形体纹理可以比来源小（silky_rig 的 SHAPE_DOWN），uv 对齐。按最近的纹素取：双线性在轮廓上把空的纹素（高度 0）混进来，
    // 纹素一大，轮廓一圈就矮下去
    let ldims = vec2<i32>(textureDimensions(layered));
    for (var i = 0; i < 8; i += 1) {
        let uv = v.uv * s.uv_max + offsets[i] * d;
        cover += textureSampleLevel(src, samp, uv, 0.0).a;
        let l = textureLoad(layered, clamp(vec2<i32>(floor(uv * vec2<f32>(ldims))), vec2<i32>(0), ldims - 1), 0);
        if (l.a > 0.0) {
            sum += l;
            n += 1.0;
        }
    }
    var o: Finished;
    // 一格是来源的几个像素（形体纹理的高度、厚度也按来源的像素记，见 silky_rig 的 fs_shape）
    let cell = 0.5 * (d.x * dims.x + d.y * dims.y);
    if (n <= 0.0) {
        o.shape = vec4<f32>(0.0, 0.0, 0.0, cover / 8.0);
        o.thick = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        return o;
    }
    let l = sum / n;
    let h = l.r / cell;
    o.shape = vec4<f32>(0.5 * h * h, h * l.g, h * l.b, cover / 8.0);
    o.thick = vec4<f32>(l.a / cell, 0.0, 0.0, 1.0);
    return o;
}
