// mipmap 的一级：上一级缩成一半（向下取整，至少 1）。来源是预乘 alpha 的，用硬件双线性取样做三角形核：
// 偶数边长（k = 2）时 4 次双线性取样正好是 [1, 3, 3, 1] / 8；奇数边长（k > 2）时补到 3×3 次双线性取样

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    return vec4<f32>(unit * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

fn mip_pair(c: f32, k: f32) -> vec4<f32> {
    // 4 个相邻纹素覆盖半径 k <= 2 的三角形核，分两组双线性取样
    let i = floor(c - 0.5);
    let f = c - 0.5 - i;
    let w0 = max(1.0 - (1.0 + f) / k, 0.0);
    let w1 = max(1.0 - f / k, 0.0);
    let w2 = max(1.0 - (1.0 - f) / k, 0.0);
    let w3 = max(1.0 - (2.0 - f) / k, 0.0);
    let a = w0 + w1;
    let b = w2 + w3;
    return vec4<f32>(i - 0.5 + w1 / max(a, 1e-6), i + 1.5 + w3 / max(b, 1e-6), a / (a + b), b / (a + b));
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(src));
    let sd = vec2<f32>(size);
    let k = sd / max(floor(sd * 0.5), vec2<f32>(1.0));
    let c = (floor(pos.xy) + vec2<f32>(0.5)) * k;
    let inv = 1.0 / sd;
    if (k.x <= 2.0 && k.y <= 2.0) {
        let x = mip_pair(c.x, k.x);
        let y = mip_pair(c.y, k.y);
        return textureSampleLevel(src, src_sampler, vec2<f32>(x.x, y.x) * inv, 0.0) * (x.z * y.z)
            + textureSampleLevel(src, src_sampler, vec2<f32>(x.y, y.x) * inv, 0.0) * (x.w * y.z)
            + textureSampleLevel(src, src_sampler, vec2<f32>(x.x, y.y) * inv, 0.0) * (x.z * y.w)
            + textureSampleLevel(src, src_sampler, vec2<f32>(x.y, y.y) * inv, 0.0) * (x.w * y.w);
    }
    // 奇数边长（k 在 2..=3）：最多 6×6 纹素，用 3×3 次双线性取样
    let first = vec2<i32>(floor(c - k));
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var y = 0; y < 6; y += 2) {
        let ty = first.y + y;
        let wy0 = select(0.0, max(1.0 - abs(f32(ty) + 0.5 - c.y) / k.y, 0.0), ty >= 0 && ty < size.y);
        let wy1 = select(0.0, max(1.0 - abs(f32(ty + 1) + 0.5 - c.y) / k.y, 0.0), ty + 1 >= 0 && ty + 1 < size.y);
        let wy = wy0 + wy1;
        if (wy <= 0.0) { continue; }
        let py = (f32(ty) + 0.5 + wy1 / wy) * inv.y;
        for (var x = 0; x < 6; x += 2) {
            let tx = first.x + x;
            let wx0 = select(0.0, max(1.0 - abs(f32(tx) + 0.5 - c.x) / k.x, 0.0), tx >= 0 && tx < size.x);
            let wx1 = select(0.0, max(1.0 - abs(f32(tx + 1) + 0.5 - c.x) / k.x, 0.0), tx + 1 >= 0 && tx + 1 < size.x);
            let wx = wx0 + wx1;
            if (wx <= 0.0) { continue; }
            let px = (f32(tx) + 0.5 + wx1 / wx) * inv.x;
            let w = wx * wy;
            sum += textureSampleLevel(src, src_sampler, vec2<f32>(px, py), 0.0) * w;
            total += w;
        }
    }
    return sum / total;
}
