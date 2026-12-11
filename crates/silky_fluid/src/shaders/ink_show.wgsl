// —— 画到窗口里：墨贴在容器的位置上，圆角外抗锯齿 ——

struct Show {
    // 容器在窗口里的位置（设备像素）：x、y、宽、高
    rect: vec4<f32>,
    // 窗口的设备像素尺寸、圆角（设备像素）、不透明度
    viewport: vec2<f32>,
    radius: f32,
    alpha: f32,
    // 墨的网格里，容器占的 uv 范围：起点、大小
    uv: vec4<f32>,
    // 贴着容器的边往里渐隐多宽（设备像素），未用 ×3
    soft: vec4<f32>,
}

@group(0) @binding(0) var<uniform> show: Show;
@group(0) @binding(1) var show_lin: sampler;
@group(0) @binding(2) var dye_t: texture_2d<f32>;

struct ShowOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
}

@vertex
fn vs_show(@builtin(vertex_index) i: u32) -> ShowOut {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    let q = show.rect.xy + unit * show.rect.zw;
    var o: ShowOut;
    o.pos = vec4<f32>(q / show.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    o.local = unit;
    return o;
}

@fragment
fn fs_show(o: ShowOut) -> @location(0) vec4<f32> {
    let half = show.rect.zw * 0.5;
    let d = sd_box(o.local * show.rect.zw - half, half, show.radius);
    // 贴着边的那一圈往里渐隐：墨顺着框的上下边走时不显出一道硬线
    let cover = clamp(0.5 - d, 0.0, 1.0) * smoothstep(0.0, max(show.soft.x, 1.0), -d);
    let c = sample_bspline(show.uv.xy + o.local * show.uv.zw);
    return c * (cover * show.alpha);
}

// 墨的网格每格几个像素，放大时按三次 B 样条插值（四次双线性采样合成）：平流几乎不抹之后墨的边只有一两格宽，
// 双线性放大会把格子显成一级级的台阶（同 app 里 blit.wgsl 的放大）
fn sample_bspline(uv: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(dye_t));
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
    let c0 = (i - 0.5 + w1 / max(g0, vec2<f32>(1e-6))) / dims;
    let c1 = (i + 1.5 + w3 / max(g1, vec2<f32>(1e-6))) / dims;
    return g0.y * (g0.x * textureSampleLevel(dye_t, show_lin, vec2<f32>(c0.x, c0.y), 0.0) + g1.x * textureSampleLevel(dye_t, show_lin, vec2<f32>(c1.x, c0.y), 0.0))
        + g1.y * (g0.x * textureSampleLevel(dye_t, show_lin, vec2<f32>(c0.x, c1.y), 0.0) + g1.x * textureSampleLevel(dye_t, show_lin, vec2<f32>(c1.x, c1.y), 0.0));
}

fn sd_box(p: vec2<f32>, b: vec2<f32>, r0: f32) -> f32 {
    let r = min(r0, min(b.x, b.y));
    let q = abs(p) - b + r;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}
