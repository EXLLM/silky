// 按行的运算：LayerNorm、softmax（就地）。一个工作组一行，256 个线程跨着读

struct Rows {
    rows: u32, len: u32, in_off: u32, in_rs: u32,
    out_off: u32, out_rs: u32, w_off: u32, b_off: u32,
    eps: f32, _p0: u32, _p1: u32, _p2: u32,
}

@group(0) @binding(0) var<storage, read_write> arena: array<f32>;
@group(0) @binding(1) var<storage, read> weights: array<f32>;
@group(0) @binding(2) var<uniform> p: Rows;

var<workgroup> red: array<f32, 256>;

fn sum_all(t: u32, v: f32) -> f32 {
    red[t] = v;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if t < s {
            red[t] += red[t + s];
        }
        workgroupBarrier();
    }
    let r = red[0];
    workgroupBarrier();
    return r;
}

fn max_all(t: u32, v: f32) -> f32 {
    red[t] = v;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if t < s {
            red[t] = max(red[t], red[t + s]);
        }
        workgroupBarrier();
    }
    let r = red[0];
    workgroupBarrier();
    return r;
}

// 先求均值、再按与均值的差求方差（两遍，不拿平方和减平方）
@compute @workgroup_size(256)
fn layernorm(@builtin(workgroup_id) g: vec3<u32>, @builtin(local_invocation_index) t: u32) {
    let row = g.x;
    if row >= p.rows {
        return;
    }
    let src = p.in_off + row * p.in_rs;
    var s = 0.0;
    for (var i = t; i < p.len; i += 256u) {
        s += arena[src + i];
    }
    let mean = sum_all(t, s) / f32(p.len);
    var q = 0.0;
    for (var i = t; i < p.len; i += 256u) {
        let d = arena[src + i] - mean;
        q += d * d;
    }
    let inv = inverseSqrt(sum_all(t, q) / f32(p.len) + p.eps);
    let dst = p.out_off + row * p.out_rs;
    for (var i = t; i < p.len; i += 256u) {
        arena[dst + i] = (arena[src + i] - mean) * inv * weights[p.w_off + i] + weights[p.b_off + i];
    }
}

@compute @workgroup_size(256)
fn softmax(@builtin(workgroup_id) g: vec3<u32>, @builtin(local_invocation_index) t: u32) {
    let row = g.x;
    if row >= p.rows {
        return;
    }
    let at = p.in_off + row * p.in_rs;
    var m = -3.0e38;
    for (var i = t; i < p.len; i += 256u) {
        m = max(m, arena[at + i]);
    }
    m = max_all(t, m);
    var s = 0.0;
    for (var i = t; i < p.len; i += 256u) {
        s += exp(arena[at + i] - m);
    }
    let inv = 1.0 / sum_all(t, s);
    for (var i = t; i < p.len; i += 256u) {
        arena[at + i] = exp(arena[at + i] - m) * inv;
    }
}
