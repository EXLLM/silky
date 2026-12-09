// 分块矩阵乘：网络里所有的全连接、卷积、转置卷积、注意力都走这一个。C[m, n] = 收尾(alpha · Σ_k A[m, k]·B[k, n])
//
// 激活值都在 arena 里（HWC 排布：像素在前、通道在后），权重都在 weights 里，偏移、跨度按 f32 个数算。
// A 的读法（flags）：
//   - 默认：A[m, k] = arena[a_off + z·a_bs + m·a_rs + k]
//   - A_CONV：卷积的 im2col，不落地。m 是输出像素（oy·ow + ox），k = (ky·kw + kx)·cin + c（权重读进来时已排成 OHWI），越界补零
//   - A_CONV | A_UP：同上，但输入是把 ih×iw 的特征图按 align_corners=True 双线性放大到 uh×uw 之后的那张：现插，不落地
//   - A_RELU：读进来先过 ReLU（残差卷积单元的激活）
// B[k, n] = (B_ARENA ? arena : weights)[b_off + z·b_bs + k·b_sk + n·b_sn]
// 收尾：+ bias → 激活 → × gamma[n] → + res[m, n] → + res2[m, n]，再按 C 的存法：
//   - 默认：arena[c_off + z·c_bs + m·c_rs + n]
//   - C_SCATTER：核宽等于步长的转置卷积。m 是输入像素，n = (i·s + j)·cout + co，散到输出的 (y·s + i, x·s + j, co)，bias 按 co
//   - C_DOT：一行（一个像素）的 n 个值点乘 weights[dot_off..]，加 dot_bias 过 ReLU，只存这一个数（最后那层 1×1 卷积，n ≤ 64）
//
// 64×64 的块、每步 16 个 k，256 个线程每个算 4×4 个（行 ly + 16i、列 lx + 16j，交错排开：共享内存读不冲突、写回是连续的）。
// 试过每线程 8×8、按 vec4 读共享内存（128×128 与 64×64 两种块）：在 RTX 2060 上反而慢 10%～40%，卡在每个元素那段带分支的全局读上
const A_CONV: u32 = 1u;
const A_UP: u32 = 2u;
const A_RELU: u32 = 4u;
const B_ARENA: u32 = 8u;
const BIAS: u32 = 16u;
const GAMMA: u32 = 32u;
const RES: u32 = 64u;
const RES2: u32 = 128u;
const C_SCATTER: u32 = 256u;
const C_DOT: u32 = 512u;

const ACT_GELU: u32 = 1u;
const ACT_RELU: u32 = 2u;

struct Mm {
    m: u32, n: u32, k: u32, flags: u32,
    a_off: u32, a_rs: u32, a_bs: u32, cin: u32,
    ih: u32, iw: u32, ow: u32, kw: u32,
    stride: u32, pad: u32, uh: u32, uw: u32,
    ry: f32, rx: f32, b_off: u32, b_sk: u32,
    b_sn: u32, b_bs: u32, bias_off: u32, gamma_off: u32,
    res_off: u32, res2_off: u32, res_rs: u32, c_off: u32,
    c_rs: u32, c_bs: u32, act: u32, alpha: f32,
    ct_s: u32, ct_cout: u32, ct_iw: u32, dot_off: u32,
    dot_bias: f32, _p0: u32, _p1: u32, _p2: u32,
}

@group(0) @binding(0) var<storage, read_write> arena: array<f32>;
@group(0) @binding(1) var<storage, read> weights: array<f32>;
@group(0) @binding(2) var<uniform> p: Mm;

const TM: u32 = 64u;
const TN: u32 = 64u;
const TK: u32 = 16u;
// 共享内存一行 65 个：按 k 写进来时相邻线程差 65，落在不同的存储体
const LD: u32 = 65u;

var<workgroup> sa: array<f32, 1040>;
var<workgroup> sb: array<f32, 1040>;
// 双线性取 HWC 特征图 (ih×iw) 在 (fy, fx) 处 c 通道的值（align_corners=True 的坐标，fy、fx ≥ 0），与 PyTorch 的写法一致
fn sample(fy: f32, fx: f32, c: u32) -> f32 {
    let y0 = min(u32(fy), p.ih - 1u);
    let x0 = min(u32(fx), p.iw - 1u);
    let y1 = y0 + select(0u, 1u, y0 < p.ih - 1u);
    let x1 = x0 + select(0u, 1u, x0 < p.iw - 1u);
    let ly = fy - f32(y0);
    let lx = fx - f32(x0);
    let r0 = p.a_off + y0 * p.iw * p.cin;
    let r1 = p.a_off + y1 * p.iw * p.cin;
    let a = arena[r0 + x0 * p.cin + c];
    let b = arena[r0 + x1 * p.cin + c];
    let d = arena[r1 + x0 * p.cin + c];
    let e = arena[r1 + x1 * p.cin + c];
    return (1.0 - ly) * ((1.0 - lx) * a + lx * b) + ly * ((1.0 - lx) * d + lx * e);
}

fn load_a(row: u32, col: u32, z: u32) -> f32 {
    if row >= p.m || col >= p.k {
        return 0.0;
    }
    var v: f32;
    if (p.flags & A_CONV) != 0u {
        let oy = row / p.ow;
        let ox = row - oy * p.ow;
        let tap = col / p.cin;
        let c = col - tap * p.cin;
        let ky = tap / p.kw;
        let kx = tap - ky * p.kw;
        let iy = i32(oy * p.stride + ky) - i32(p.pad);
        let ix = i32(ox * p.stride + kx) - i32(p.pad);
        if (p.flags & A_UP) != 0u {
            if iy < 0 || ix < 0 || iy >= i32(p.uh) || ix >= i32(p.uw) {
                return 0.0;
            }
            v = sample(f32(iy) * p.ry, f32(ix) * p.rx, c);
        } else {
            if iy < 0 || ix < 0 || iy >= i32(p.ih) || ix >= i32(p.iw) {
                return 0.0;
            }
            v = arena[p.a_off + (u32(iy) * p.iw + u32(ix)) * p.cin + c];
        }
    } else {
        v = arena[p.a_off + z * p.a_bs + row * p.a_rs + col];
    }
    if (p.flags & A_RELU) != 0u {
        v = max(v, 0.0);
    }
    return v;
}

fn load_b(kk: u32, col: u32, z: u32) -> f32 {
    if kk >= p.k || col >= p.n {
        return 0.0;
    }
    let i = p.b_off + z * p.b_bs + kk * p.b_sk + col * p.b_sn;
    if (p.flags & B_ARENA) != 0u {
        return arena[i];
    }
    return weights[i];
}

// erf 按 Abramowitz–Stegun 7.1.26，|误差| ≤ 1.5e-7
fn erf(x: f32) -> f32 {
    let a = abs(x);
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let poly = ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
    return sign(x) * (1.0 - poly * exp(-a * a));
}

fn finish(row: u32, col: u32, acc: f32) -> f32 {
    var v = acc * p.alpha;
    if (p.flags & BIAS) != 0u {
        var at = col;
        if (p.flags & C_SCATTER) != 0u {
            at = col % p.ct_cout;
        }
        v += weights[p.bias_off + at];
    }
    if p.act == ACT_GELU {
        v = 0.5 * v * (1.0 + erf(v * 0.70710678118654752));
    } else if p.act == ACT_RELU {
        v = max(v, 0.0);
    }
    if (p.flags & GAMMA) != 0u {
        v *= weights[p.gamma_off + col];
    }
    if (p.flags & RES) != 0u {
        v += arena[p.res_off + row * p.res_rs + col];
    }
    if (p.flags & RES2) != 0u {
        v += arena[p.res2_off + row * p.res_rs + col];
    }
    return v;
}

fn store(row: u32, col: u32, z: u32, v: f32) {
    if (p.flags & C_SCATTER) != 0u {
        let q = col / p.ct_cout;
        let co = col - q * p.ct_cout;
        let i = q / p.ct_s;
        let j = q - i * p.ct_s;
        let y = row / p.ct_iw;
        let x = row - y * p.ct_iw;
        arena[p.c_off + ((y * p.ct_s + i) * p.ct_iw * p.ct_s + x * p.ct_s + j) * p.ct_cout + co] = v;
    } else {
        arena[p.c_off + z * p.c_bs + row * p.c_rs + col] = v;
    }
}

@compute @workgroup_size(16, 16)
fn matmul(@builtin(local_invocation_id) l: vec3<u32>, @builtin(local_invocation_index) t: u32, @builtin(workgroup_id) g: vec3<u32>) {
    let m0 = g.y * TM;
    let n0 = g.x * TN;
    let z = g.z;
    var acc: array<vec4<f32>, 4>;
    let k_major = p.b_sk == 1u;
    for (var k0 = 0u; k0 < p.k; k0 += TK) {
        // A 的块：相邻线程读相邻的 k（A 沿 k 是连续的）
        for (var r = 0u; r < 4u; r++) {
            let row = l.y + 16u * r;
            sa[l.x * LD + row] = load_a(m0 + row, k0 + l.x, z);
        }
        // B 的块：沿 k 连续（全连接、卷积的权重）就按 k 读，沿 n 连续（转置卷积、注意力的 V）就按 n 读
        for (var r = 0u; r < 4u; r++) {
            if k_major {
                let col = l.y + 16u * r;
                sb[l.x * LD + col] = load_b(k0 + l.x, n0 + col, z);
            } else {
                let col = t % 64u;
                let kk = t / 64u + 4u * r;
                sb[kk * LD + col] = load_b(k0 + kk, n0 + col, z);
            }
        }
        workgroupBarrier();
        for (var kk = 0u; kk < TK; kk++) {
            let a = vec4<f32>(sa[kk * LD + l.y], sa[kk * LD + l.y + 16u], sa[kk * LD + l.y + 32u], sa[kk * LD + l.y + 48u]);
            let b = vec4<f32>(sb[kk * LD + l.x], sb[kk * LD + l.x + 16u], sb[kk * LD + l.x + 32u], sb[kk * LD + l.x + 48u]);
            acc[0] += a.x * b;
            acc[1] += a.y * b;
            acc[2] += a.z * b;
            acc[3] += a.w * b;
        }
        workgroupBarrier();
    }
    if (p.flags & C_DOT) != 0u {
        // 每行在本块里的 n 个值：先各自点乘，再把同一行的 16 个线程的部分和加起来（借 sa 放部分和）
        for (var i = 0u; i < 4u; i++) {
            let row = m0 + l.y + 16u * i;
            var part = 0.0;
            for (var j = 0u; j < 4u; j++) {
                let col = n0 + l.x + 16u * j;
                if row < p.m && col < p.n {
                    part += finish(row, col, acc[i][j]) * weights[p.dot_off + col];
                }
            }
            sa[(l.y + 16u * i) * 16u + l.x] = part;
        }
        workgroupBarrier();
        if t < 64u && m0 + t < p.m {
            var s = p.dot_bias;
            for (var x = 0u; x < 16u; x++) {
                s += sa[t * 16u + x];
            }
            arena[p.c_off + m0 + t] = max(s, 0.0);
        }
        return;
    }
    for (var i = 0u; i < 4u; i++) {
        let row = m0 + l.y + 16u * i;
        for (var j = 0u; j < 4u; j++) {
            let col = n0 + l.x + 16u * j;
            if row < p.m && col < p.n {
                store(row, col, z, finish(row, col, acc[i][j]));
            }
        }
    }
}
