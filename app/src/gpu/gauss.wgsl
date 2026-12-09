// 整张图的可分离高斯模糊（见 gauss.rs）：先水平、再竖直各卷积一遍，每一遍同时把这个方向缩小 step 倍
// （σ 有好几个像素时，高斯本身就是缩小前的低通滤波）。超出源区域的取边缘像素（CSS backdrop-filter 的边缘处理）。
// 相邻两个像素合成一次双线性采样（按两者的权重定采样点），采样次数减半

struct Pass {
    // 源区域的大小（像素，源纹理的左上角这一块）与源纹理的大小
    src_size: vec2<f32>,
    tex_size: vec2<f32>,
    // 这一遍沿哪个方向：(1, 0) 水平，(0, 1) 竖直
    dir: vec2<f32>,
    sigma: f32,
    step: f32,
    // 输出区域的大小
    dst_size: vec2<f32>,
    pad: vec2<f32>,
}

@group(0) @binding(0) var<uniform> pass_: Pass;
@group(0) @binding(1) var t_src: texture_2d<f32>;
@group(0) @binding(2) var s_src: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    return vec4<f32>(unit * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

fn tap(p: vec2<f32>) -> vec4<f32> {
    // 夹在源区域的像素中心之内：双线性采样不会读到区域外（纹理可能比区域大）
    let c = clamp(p, vec2<f32>(0.5), pass_.src_size - 0.5);
    return textureSampleLevel(t_src, s_src, c / pass_.tex_size, 0.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    // 输出像素中心在源坐标里的位置：沿模糊方向放大 step 倍，另一个方向不变
    let scale = vec2<f32>(1.0) + pass_.dir * (pass_.step - 1.0);
    let center = pos.xy * scale;
    let sigma = pass_.sigma;
    let reach = ceil(sigma * 3.0);
    let inv = -0.5 / (sigma * sigma);
    var acc = tap(center) ;
    var total = 1.0;
    // 两两一组：偏移 k 与 k+1 的权重合在一起，在两者之间按比例取一次双线性采样
    for (var k = 1.0; k <= reach; k += 2.0) {
        let w0 = exp(k * k * inv);
        let w1 = exp((k + 1.0) * (k + 1.0) * inv);
        let w = w0 + w1;
        let off = (k * w0 + (k + 1.0) * w1) / w;
        acc += w * (tap(center + pass_.dir * off) + tap(center - pass_.dir * off));
        total += 2.0 * w;
    }
    return acc / total;
}
