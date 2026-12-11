// mipmap 的一级：上一级缩成一半（向下取整，至少 1）。来源是预乘 alpha 的，直接加权平均，透明的邻居不会把边缘染黑。
// 核是以目标纹素中心为中心、半径为一个目标纹素（k 个来源纹素）的三角形：偶数边长时就是 [1, 3, 3, 1] / 8。
// 2×2 盒式平均对接近来源奈奎斯特频率的细纹（发丝、远处的树叶、一像素宽的条纹）几乎不衰减，缩小后折叠成粗的摩尔纹，
// 三角形核在那里压低到盒式的四分之一。只在上传时做一次，多取几个纹素无所谓。
// 边长是奇数时 k = 2 + 1/n，最多碰到 6 个来源纹素；出界的不算，权重按界内的重新归一

@group(0) @binding(0) var src: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    return vec4<f32>(unit * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(src));
    let sd = vec2<f32>(size);
    let k = sd / max(floor(sd * 0.5), vec2<f32>(1.0));
    // 目标纹素的中心在来源里的位置；一边只有一个纹素时（k = 1）就是原样拷贝
    let c = (floor(pos.xy) + vec2<f32>(0.5)) * k;
    let first = vec2<i32>(floor(c - k));
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var y = 0; y < 6; y += 1) {
        for (var x = 0; x < 6; x += 1) {
            let t = first + vec2<i32>(x, y);
            let w = max(vec2<f32>(1.0) - abs(vec2<f32>(t) + vec2<f32>(0.5) - c) / k, vec2<f32>(0.0));
            if (w.x * w.y > 0.0 && all(t >= vec2<i32>(0)) && all(t < size)) {
                sum += textureLoad(src, t, 0) * (w.x * w.y);
                total += w.x * w.y;
            }
        }
    }
    return sum / total;
}
