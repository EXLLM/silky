// 背景图那盏灯底下人物的覆盖图（lamp.rs）：一级级缩小成 mipmap。背景上人物的影子离人物越远越虚，按模糊的宽度取哪一级

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var lin: sampler;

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

// 上一级缩小一半：目标纹素的中心正好落在上一级 2×2 块的中间，一次双线性就是四格平均
@fragment
fn fs_down(v: V) -> @location(0) vec4<f32> {
    return vec4<f32>(textureSampleLevel(src, lin, v.uv, 0.0).r, 0.0, 0.0, 1.0);
}
