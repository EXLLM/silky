// 字形 / 图片的可分离高斯模糊（见 blur.rs）：两遍各卷积一个方向。水平一遍读贴图集的块（或图片）写进暂存贴图 A 的一块，
// 竖直一遍读 A 的那一块写进 B。每一遍还可以沿该方向缩小（每个输出纹素对应 step 个输入纹素）：高斯本身就是低通滤波。
// 源区域以外的纹素算作透明。单色字形的覆盖度先过清晰字形的粗细曲线（ink），再模糊。

struct Inst {
    // 目标贴图里的输出区域（纹素）：x, y, w, h
    @location(0) dst: vec4<f32>,
    // 源区域：x, y, w, h（贴图集的块，或 A 的一块）
    @location(1) src: vec4<f32>,
    // σ（源纹素）、pad（区域起点之前的源纹素数）、step、彩色标记
    @location(2) blur: vec4<f32>,
    // 单色字形的粗细曲线：β、未用、未用、启用标记（见 blur.rs 的 ink_for）
    @location(3) ink: vec4<f32>,
    // 目标贴图的尺寸
    @location(4) target_size: vec2<f32>,
}

struct Varying {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) dst: vec4<f32>,
    @location(1) @interpolate(flat) src: vec4<f32>,
    @location(2) @interpolate(flat) blur: vec4<f32>,
    @location(3) @interpolate(flat) ink: vec4<f32>,
    // 每个输出纹素的高斯权重总和相同（包括落在源区域外的权重）。
    @location(4) @interpolate(flat) weight_sum: f32,
}

@group(0) @binding(0) var t_src: texture_2d<f32>;

fn gaussian_weight(d: f32, inv: f32) -> f32 {
    return exp(d * d * inv);
}

@vertex
fn vs_blur(@builtin(vertex_index) vertex_id: u32, inst: Inst) -> Varying {
    let unit = vec2<f32>(f32(vertex_id & 1u), f32((vertex_id >> 1u) & 1u));
    let p = inst.dst.xy + unit * inst.dst.zw;
    var out: Varying;
    out.position = vec4<f32>(p / inst.target_size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.dst = inst.dst;
    out.src = inst.src;
    out.blur = inst.blur;
    out.ink = inst.ink;
    out.weight_sum = 1.0;
    let sigma = inst.blur.x;
    if (sigma >= 0.05) {
        // step 是整数，pad 也是整数，所有输出中心的小数部分都一样。
        let phase = fract(0.5 * inst.blur.z);
        let reach = ceil(sigma * 3.0);
        let k0 = i32(floor(phase - reach));
        let k1 = i32(ceil(phase + reach));
        let inv = -0.5 / (sigma * sigma);
        var total = 0.0;
        for (var k = k0; k <= k1; k += 1) {
            total += gaussian_weight(f32(k) + 0.5 - phase, inv);
        }
        out.weight_sum = max(total, 1e-6);
    }
    return out;
}

// 清晰字形的粗细曲线（与 shaders.wgsl 的 text_alpha 相同）
fn ink_alpha(s: f32, ink: vec4<f32>) -> f32 {
    if (ink.w < 0.5) {
        return s;
    }
    return s / ((1.0 / ink.x - 2.0) * (1.0 - s) + 1.0);
}

// mode 0：单色贴图集（覆盖率在 r，校正后铺到四个通道）；1：彩色（非预乘，这里先预乘，透明纹素才不会把模糊压暗）；
// 2：暂存贴图，已经是模糊用的表示
fn fetch(src: vec4<f32>, x: i32, y: i32, mode: u32, ink: vec4<f32>) -> vec4<f32> {
    let t = textureLoad(t_src, vec2<i32>(i32(src.x) + x, i32(src.y) + y), 0);
    if (mode == 0u) {
        return vec4<f32>(ink_alpha(t.r, ink));
    }
    if (mode == 1u) {
        return vec4<f32>(t.rgb * t.a, t.a);
    }
    return t;
}

// 一个方向的卷积。along 为沿模糊方向的输出位置（自区域起点的输出纹素数），across 为另一方向的源纹素下标
fn convolve(v: Varying, along: f32, across: i32, horizontal: bool, first_pass: bool) -> vec4<f32> {
    let sigma = v.blur.x;
    let pad = v.blur.y;
    let step = v.blur.z;
    let mode = select(2u, select(0u, 1u, v.blur.w > 0.5), first_pass);
    let len = select(i32(v.src.w), i32(v.src.z), horizontal);
    // 这个输出纹素的中心，换算到源纹素坐标
    let c = (along + 0.5) * step - pad;
    if (sigma < 0.05) {
        let k = i32(floor(c));
        if (k < 0 || k >= len) {
            return vec4<f32>(0.0);
        }
        if (horizontal) {
            return fetch(v.src, k, across, mode, v.ink);
        }
        return fetch(v.src, across, k, mode, v.ink);
    }
    let reach = ceil(sigma * 3.0);
    let k0 = max(0, i32(floor(c - reach)));
    let k1 = min(len - 1, i32(ceil(c + reach)));
    let inv = -0.5 / (sigma * sigma);
    var acc = vec4<f32>(0.0);
    for (var k = k0; k <= k1; k += 1) {
        let d = f32(k) + 0.5 - c;
        let w = gaussian_weight(d, inv);
        if (horizontal) {
            acc += w * fetch(v.src, k, across, mode, v.ink);
        } else {
            acc += w * fetch(v.src, across, k, mode, v.ink);
        }
    }
    return acc / v.weight_sum;
}

@fragment
fn fs_blur_h(v: Varying) -> @location(0) vec4<f32> {
    let local = floor(v.position.xy - v.dst.xy);
    return convolve(v, local.x, i32(local.y), true, true);
}

@fragment
fn fs_blur_v(v: Varying) -> @location(0) vec4<f32> {
    let local = floor(v.position.xy - v.dst.xy);
    return convolve(v, local.y, i32(local.x), false, false);
}
