// 极光图：俯视的一张图，一条条东西走向的弧带在上面蜿蜒、打折。r 是亮度（已带上沿弧带排开的细光柱），g 是能量（底边的紫色）。
// 极光很薄，按高度切片时要是当场算这些噪声，切片之间全是断层；先画成一张平滑的图再取，切片之间自然连上

@group(0) @binding(6) var noise_t: texture_2d<f32>;

fn n1(p: vec2<f32>) -> f32 {
    return textureSampleLevel(noise_t, wrapped, p, 0.0).r;
}

fn fbm(p: vec2<f32>) -> f32 {
    return n1(p) * 0.6 + n1(p * 2.03 + vec2<f32>(0.31, 0.77)) * 0.28 + n1(p * 4.07 + vec2<f32>(0.53, 0.19)) * 0.12;
}

@fragment
fn fs_aurora(v: V) -> @location(0) vec4<f32> {
    let t = u.time.x * 0.012;
    let p = v.uv * vec2<f32>(1.0, 1.0);
    // 弧带是 phi 的等值线：phi 主要沿南北增大，再被大小几层噪声推来推去，于是东西走向的长带上有弯折
    let w1 = fbm(p * 0.46 + vec2<f32>(t * 0.5, -t * 0.25)) - 0.5;
    let w2 = fbm(p * 1.3 + vec2<f32>(-t * 0.9, t * 0.6) + w1 * 0.8) - 0.5;
    let w3 = fbm(p * 3.7 + vec2<f32>(t * 1.7, t * 0.5) + w2 * 1.2) - 0.5;
    let phi = p.y + w1 * 0.62 + w2 * 0.33 + w3 * 0.08;
    var glow = 0.0;
    var energy = 0.0;
    // 三条弧带
    for (var i = 0; i < 3; i += 1) {
        let c = 0.42 + f32(i) * 0.135;
        let d = phi - c;
        // 赤道一侧的边缘锐利，极地一侧弥散
        let width = select(0.052, 0.0105, d < 0.0);
        let band = exp(-d * d / (width * width));
        // 沿着弧带慢慢亮起、熄灭
        let along = n1(vec2<f32>(p.x * 0.74 + f32(i) * 0.37, t * 0.9 + f32(i) * 0.21));
        let gate = smoothstep(0.34, 0.68, along);
        glow += band * gate * (1.0 - f32(i) * 0.22);
        energy += band * gate * smoothstep(0.55, 0.8, along);
    }
    // 细光柱：沿弧带排开的亮暗，在流动
    let s = p.x * 15.0 + w2 * 5.0 + w3 * 3.0;
    let rays = n1(vec2<f32>(s * 0.31 + t * 2.3, phi * 0.9)) * 0.55 + n1(vec2<f32>(s * 1.13 - t * 3.7, phi * 1.7)) * 0.45;
    let fine = 0.24 + 1.62 * smoothstep(0.32, 0.72, rays);
    return vec4<f32>(glow * fine, min(energy, 1.0), 0.0, 1.0);
}
