// 把一张预乘 alpha 的纹理（的一块）贴到窗口的一个矩形里，乘上不透明度（见 blit.rs）

struct Quad {
    // 目标矩形（窗口的设备像素）：x、y、宽、高
    rect: vec4<f32>,
    // 取纹理的哪一块（归一化坐标）：左上 u、v，右下 u、v
    uv: vec4<f32>,
    viewport: vec2<f32>,
    opacity: f32,
    // 1：把纹理当作不透明的（窗口画面的拷贝：不透明窗口里 alpha 通道没有意义）
    opaque: f32,
    // 1：按三次 B 样条插值（缩小过的模糊结果放大回去，双线性会显出纹素的方格）
    bicubic: f32,
    // 1：加抖动再量化（见 dither）
    dither: f32,
    // 不透明度沿竖直方向的渐变（窗口的设备像素）：从 fade_top 的全透明缓到 fade_bottom 的全不透明。两者相等时不渐变
    fade_top: f32,
    fade_bottom: f32,
    // 盖在结果上的颜色（预乘 alpha），与结果在浮点里合成
    tint: vec4<f32>,
    // 乘在纹理颜色上：1 为原样，越小越暗（透明的地方不受影响）
    shade: f32,
    // 只盖在圆角矩形 mask（窗口的设备像素：x、y、宽、高，圆角 mask_radius）里：从边往里 mask_inset 处起整个盖上，
    // 往外 mask_feather 内渐渐淡掉；mask_feather 为 0 时不裁。mask2 宽高不为 0 时盖在两块的并里
    mask_radius: f32,
    mask_feather: f32,
    mask_inset: f32,
    mask: vec4<f32>,
    mask2: vec4<f32>,
}

@group(0) @binding(0) var<uniform> q: Quad;
@group(0) @binding(1) var t: texture_2d<f32>;
@group(0) @binding(2) var s: sampler;

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    let p = q.rect.xy + unit * q.rect.zw;
    var o: V;
    o.pos = vec4<f32>(p / q.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    o.uv = mix(q.uv.xy, q.uv.zw, unit);
    return o;
}

// 三次 B 样条插值，四次双线性采样合成。只采 uv 矩形以内（纹理可能比用到的那块大）
fn sample_bicubic(uv: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(t));
    let lo = q.uv.xy * dims + 0.5;
    let hi = q.uv.zw * dims - 0.5;
    let p = uv * dims - 0.5;
    let i = floor(p);
    let f = p - i;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - 3.0 * f + 3.0 * f2 - f3) / 6.0;
    let w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
    let w2 = (1.0 + 3.0 * f + 3.0 * f2 - 3.0 * f3) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let c0 = clamp(i - 0.5 + w1 / max(g0, vec2<f32>(1e-6)), lo, hi) / dims;
    let c1 = clamp(i + 1.5 + w3 / max(g1, vec2<f32>(1e-6)), lo, hi) / dims;
    return g0.y * (g0.x * textureSampleLevel(t, s, vec2<f32>(c0.x, c0.y), 0.0) + g1.x * textureSampleLevel(t, s, vec2<f32>(c1.x, c0.y), 0.0))
        + g1.y * (g0.x * textureSampleLevel(t, s, vec2<f32>(c0.x, c1.y), 0.0) + g1.x * textureSampleLevel(t, s, vec2<f32>(c1.x, c1.y), 0.0));
}

// 圆角矩形 m 在 p 处盖多少：离边往里 mask_inset 以内为 1，往外 mask_feather 内缓到 0
fn mask_at(p: vec2<f32>, m: vec4<f32>) -> f32 {
    let half = m.zw * 0.5;
    let rel = abs(p - (m.xy + half)) - half + vec2<f32>(q.mask_radius);
    let d = length(max(rel, vec2<f32>(0.0))) + min(max(rel.x, rel.y), 0.0) - q.mask_radius;
    return 1.0 - smoothstep(0.0, q.mask_feather, d + q.mask_inset);
}

@fragment
fn fs(v: V) -> @location(0) vec4<f32> {
    var c: vec4<f32>;
    if (q.bicubic > 0.5) {
        c = sample_bicubic(v.uv);
    } else {
        c = textureSampleLevel(t, s, v.uv, 0.0);
    }
    if (q.opaque > 0.5) {
        c.a = 1.0;
    }
    c = vec4<f32>(c.rgb * q.shade, c.a) * q.opacity;
    if (q.fade_bottom > q.fade_top) {
        c = c * smoothstep(q.fade_top, q.fade_bottom, v.pos.y);
    }
    if (q.mask_feather > 0.0) {
        var k = mask_at(v.pos.xy, q.mask);
        if (q.mask2.z > 0.0 && q.mask2.w > 0.0) {
            k = max(k, mask_at(v.pos.xy, q.mask2));
        }
        c = c * k;
    }
    // source-over：tint 盖在 c 上，两者再一起盖到窗口里已有的画面上
    c = q.tint + c * (1.0 - q.tint.a);
    if (q.dither > 0.5) {
        c = vec4<f32>(clamp(c.rgb + dither(v.pos.xy), vec3<f32>(0.0), vec3<f32>(c.a)), c.a);
    }
    return c;
}

// 每个像素固定的噪声，幅度不到 ±½ 个 8 位色阶，三个通道错开（与 silky_flat 的 present.wgsl 相同）。
// 模糊、压暗后的画面只剩二三十个灰阶，直接量化是一块块等高线似的色斑；抖动后色阶之间是细密均匀的噪点，看上去就是平滑渐变。
// 恰好落在整数色阶上的颜色不受影响
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn dither(p: vec2<f32>) -> vec3<f32> {
    let n = vec3<f32>(ign(p), ign(p + vec2<f32>(23.0, 11.0)), ign(p + vec2<f32>(7.0, 41.0))) - 0.5;
    return n * (0.86 / 255.0);
}
