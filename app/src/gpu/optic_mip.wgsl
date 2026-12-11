// 亮度场的下一级 mip（见 optic.wgsl 的 fs_lit）：上一级 2×2 一格平均。存的是线性光，平均就是物理的平均，
// 不经过 sRGB 编码（硬件给 sRGB 编码的图生成 mip 时也是先解码，但背景拷贝存的是编码值，硬件不知道）

@group(0) @binding(0) var src: texture_2d<f32>;

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

@fragment
fn fs_mip(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let hi = vec2<i32>(textureDimensions(src)) - vec2<i32>(1);
    let p = vec2<i32>(pos.xy) * 2;
    let a = textureLoad(src, min(p, hi), 0);
    let b = textureLoad(src, min(p + vec2<i32>(1, 0), hi), 0);
    let c = textureLoad(src, min(p + vec2<i32>(0, 1), hi), 0);
    let d = textureLoad(src, min(p + vec2<i32>(1, 1), hi), 0);
    return 0.25 * (a + b + c + d);
}
