// 人物用的环境（sky.rs 的 Env）：上一级缩小一半（a 的镜头眩光一起）。取四个双线性点，等于 4×4 的盒子

@group(0) @binding(15) var env_src: texture_2d<f32>;

@fragment
fn fs_env_down(v: V) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(env_src));
    var sum = vec4<f32>(0.0);
    for (var k = 0; k < 4; k += 1) {
        let o = (vec2<f32>(f32(k & 1), f32(k >> 1)) - 0.5) * 2.0 * texel;
        sum += textureSampleLevel(env_src, clamped, v.uv + o, 0.0);
    }
    return sum * 0.25;
}

// 森林按封顶的分辨率画（sky.rs 的 FOREST_PIXELS），放大到窗口：Catmull-Rom，九个点的核用双线性取样合成五次。
// 比双线性锐，树枝、草叶不糊成一层；负的瓣在亮暗交界处可能冲出负值，夹到 0
@fragment
fn fs_upscale(v: V) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(env_src));
    let pos = v.uv * dims - 0.5;
    let cell = floor(pos);
    let fr = pos - cell;
    let k0 = fr * (-0.5 + fr * (1.0 - 0.5 * fr));
    let k1 = 1.0 + fr * fr * (-2.5 + 1.5 * fr);
    let k2 = fr * (0.5 + fr * (2.0 - 1.5 * fr));
    let k3 = fr * fr * (-0.5 + 0.5 * fr);
    let k12 = k1 + k2;
    let a = (cell - 0.5) / dims;
    let b = (cell + 0.5 + k2 / k12) / dims;
    let c = (cell + 2.5) / dims;
    var sum = textureSampleLevel(env_src, clamped, vec2<f32>(b.x, a.y), 0.0) * (k12.x * k0.y);
    sum += textureSampleLevel(env_src, clamped, vec2<f32>(a.x, b.y), 0.0) * (k0.x * k12.y);
    sum += textureSampleLevel(env_src, clamped, b, 0.0) * (k12.x * k12.y);
    sum += textureSampleLevel(env_src, clamped, vec2<f32>(c.x, b.y), 0.0) * (k3.x * k12.y);
    sum += textureSampleLevel(env_src, clamped, vec2<f32>(b.x, c.y), 0.0) * (k12.x * k3.y);
    let total = k12.x * k0.y + k0.x * k12.y + k12.x * k12.y + k3.x * k12.y + k12.x * k3.y;
    return max(sum / total, vec4<f32>(0.0));
}
