// 呈现：主渲染画在半精度浮点目标里（界面、阴影、模糊的晕都在浮点里混合，不累积 8 位舍入误差），
// 这里把整帧量化成 8 位贴进交换链，量化之前加一次抖动。
// 噪声只有 ±0.43 个 8 位色阶：画面上恰好落在整数色阶上的颜色（纯色背景、文字）取整后原样不变，不会被加上颗粒；
// 留出的 0.07 是半精度浮点的误差余量（0.5～1 之间 1 ULP 约 1/8 色阶）。
// 红绿蓝各用一份错开的噪声：亮度上互相抵消一部分，剩下的主要是人眼不敏感的色度噪声，比三通道同步的颗粒细得多

@group(0) @binding(0) var scene: texture_2d<f32>;
// 只重画一块时先把那一块刷成的底色（见 damage.rs）
@group(0) @binding(1) var<uniform> clear: array<vec4<f32>, 8>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    return vec4<f32>(unit * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// Interleaved gradient noise：0..1 之间，能量集中在高频
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn dither(p: vec2<f32>, c: vec4<f32>) -> vec4<f32> {
    let n = vec3<f32>(ign(p), ign(p + vec2<f32>(23.0, 11.0)), ign(p + vec2<f32>(7.0, 41.0))) - 0.5;
    return vec4<f32>(c.rgb + n * (0.86 / 255.0), c.a);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return dither(pos.xy, textureLoad(scene, vec2<i32>(pos.xy), 0));
}

struct Wipe {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) color: vec4<f32>,
}

@vertex
fn vs_wipe(@builtin(vertex_index) i: u32, @builtin(instance_index) slot: u32) -> Wipe {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    return Wipe(vec4<f32>(unit * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0), clear[slot]);
}

@fragment
fn fs_wipe(v: Wipe) -> @location(0) vec4<f32> {
    return v.color;
}
