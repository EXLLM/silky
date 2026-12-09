// 逐元素的：加位置编码（插类别记号）、按 align_corners=True 双线性放大 HWC 特征图

struct Shape {
    total: u32, c: u32, src: u32, dst: u32,
    ih: u32, iw: u32, oh: u32, ow: u32,
    ry: f32, rx: f32, cls: u32, _p0: u32,
}

@group(0) @binding(0) var<storage, read_write> arena: array<f32>;
@group(0) @binding(1) var<storage, read> weights: array<f32>;
@group(0) @binding(2) var<uniform> p: Shape;

fn index(id: vec3<u32>, n: vec3<u32>) -> u32 {
    return id.x + id.y * n.x * 256u;
}

// 记号 dst（第 0 行是类别记号、之后是各块）加上 src 里的位置编码；第 0 行先填进 weights[cls..] 的类别记号
@compute @workgroup_size(256)
fn embed(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) n: vec3<u32>) {
    let i = index(id, n);
    if i >= p.total {
        return;
    }
    if i < p.c {
        arena[p.dst + i] = weights[p.cls + i] + arena[p.src + i];
    } else {
        arena[p.dst + i] += arena[p.src + i];
    }
}

// 与 PyTorch 的 upsample_bilinear2d(align_corners=True) 同一套算法
@compute @workgroup_size(256)
fn upsample(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) n: vec3<u32>) {
    let i = index(id, n);
    if i >= p.total {
        return;
    }
    let px = i / p.c;
    let c = i - px * p.c;
    let oy = px / p.ow;
    let ox = px - oy * p.ow;
    let fy = f32(oy) * p.ry;
    let fx = f32(ox) * p.rx;
    let y0 = min(u32(fy), p.ih - 1u);
    let x0 = min(u32(fx), p.iw - 1u);
    let y1 = y0 + select(0u, 1u, y0 < p.ih - 1u);
    let x1 = x0 + select(0u, 1u, x0 < p.iw - 1u);
    let ly = fy - f32(y0);
    let lx = fx - f32(x0);
    let a = arena[p.src + (y0 * p.iw + x0) * p.c + c];
    let b = arena[p.src + (y0 * p.iw + x1) * p.c + c];
    let d = arena[p.src + (y1 * p.iw + x0) * p.c + c];
    let e = arena[p.src + (y1 * p.iw + x1) * p.c + c];
    arena[p.dst + i] = (1.0 - ly) * ((1.0 - lx) * a + lx * b) + ly * ((1.0 - lx) * d + lx * e);
}
