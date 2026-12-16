// 模糊精灵的绘制：blur_pass.wgsl 把字形 / 图片模糊进暂存贴图 B，这里按一个四边形把它画进窗口，
// 单色的按颜色着色（字的粗细曲线在模糊之前已经过了，见 blur_pass.wgsl），彩色的原样；带左侧渐隐与裁切区。输出预乘 alpha。
// B 是缩小过的（σ 大时每个纹素对应好几个设备像素）：按双线性放大会显出纹素的方格，这时按三次 B 样条放大

struct Globals {
    viewport: vec2<f32>,
    pad: vec2<f32>,
    text_bias: vec4<f32>,
}

struct BlurDrawParams {
    scratch_size: vec2<f32>,
    pad: vec2<f32>,
}

@group(0) @binding(0) var<uniform> g: Globals;

// 一层动画此刻的值（同 shaders.wgsl 的 Node，见 motion.rs）
struct Node {
    pose: vec4<f32>,
    clip: vec4<f32>,
    edge: vec4<f32>,
    ink: vec4<f32>,
    band: vec4<f32>,
}

struct Nodes {
    n: array<Node, 200>,
}

// 单色精灵的颜色往层的颜色染（同 shaders.wgsl 的 inked）
fn inked(c: vec4<f32>, node: Node, x: f32) -> vec4<f32> {
    var k = node.pose.w;
    if (k <= 0.0) {
        return c;
    }
    if (node.band.y > 0.0) {
        let u = 1.0 - min(abs(x - node.band.x) / node.band.y, 1.0);
        k *= u * u * (3.0 - 2.0 * u);
        if (k <= 0.0) {
            return c;
        }
    }
    let full = c.a * node.ink.a;
    if (k >= 1.0) {
        return vec4<f32>(node.ink.rgb, full);
    }
    let alpha = c.a + (full - c.a) * k;
    if (alpha <= 1e-6) {
        return vec4<f32>(node.ink.rgb, 0.0);
    }
    return vec4<f32>((c.rgb * c.a + (node.ink.rgb * full - c.rgb * c.a) * k) / alpha, alpha);
}

@group(0) @binding(1) var<uniform> motion: Nodes;
@group(1) @binding(0) var<uniform> blur_params: BlurDrawParams;
@group(1) @binding(1) var t_blurred: texture_2d<f32>;
@group(1) @binding(2) var s_blurred: sampler;

struct BlurredInst {
    // 覆盖的四边形（设备像素）：x, y, w, h
    @location(0) bounds: vec4<f32>,
    // 设备像素 → B 的纹素：bx = px * map.x + map.y，by = py * map.z + map.w
    @location(1) map: vec4<f32>,
    // 这个精灵在 B 里的区域（纹素）：x0, y0, x1, y1
    @location(2) region: vec4<f32>,
    // 颜色（非预乘；彩色精灵只用 alpha）
    @location(3) color: vec4<f32>,
    // gain、不透明度、渐隐起点、终点（设备像素）
    @location(4) params: vec4<f32>,
    // 裁切区 x0, y0, x1, y1
    @location(5) clip: vec4<f32>,
    // 1 为彩色
    @location(6) kind: f32,
    // 上下的软裁切（Scene::edge）
    @location(7) edge: vec4<f32>,
    // 所在的层（见 motion.rs）
    @location(8) node: u32,
}

struct BlurredVarying {
    @builtin(position) position: vec4<f32>,
    @location(0) texel: vec2<f32>,
    @location(1) @interpolate(flat) region: vec4<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(3) @interpolate(flat) params: vec4<f32>,
    @location(4) @interpolate(flat) clip: vec4<f32>,
    @location(5) @interpolate(flat) kind: f32,
    // 三次 B 样条的混合权重
    @location(6) @interpolate(flat) upscale: f32,
    @location(7) @interpolate(flat) edge: vec4<f32>,
}

fn merge_edges(o: vec4<f32>, i: vec4<f32>) -> vec4<f32> {
    var top = i.xy;
    if (o.y > o.x) {
        top = select(o.xy, max(o.xy, i.xy), i.y > i.x);
    }
    var bottom = i.zw;
    if (o.w > o.z) {
        bottom = select(o.zw, min(o.zw, i.zw), i.w > i.z);
    }
    return vec4<f32>(top, bottom);
}

fn shift_edge(e: vec4<f32>, dy: f32) -> vec4<f32> {
    return vec4<f32>(select(e.xy, e.xy + vec2<f32>(dy), e.y > e.x), select(e.zw, e.zw + vec2<f32>(dy), e.w > e.z));
}

@vertex
fn vs_blurred(@builtin(vertex_index) vertex_id: u32, inst: BlurredInst) -> BlurredVarying {
    let unit = vec2<f32>(f32(vertex_id & 1u), f32((vertex_id >> 1u) & 1u));
    // 所在的层此刻的平移：精灵整个挪过去，取样仍按静止时的位置（见 shaders.wgsl 的 vs_main）
    let node = motion.n[min(inst.node, 199u)];
    let d = node.pose.xy;
    let rest = inst.bounds.xy + unit * inst.bounds.zw;
    let p = rest + d;
    var out: BlurredVarying;
    out.position = vec4<f32>(p / g.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.texel = vec2<f32>(rest.x * inst.map.x + inst.map.y, rest.y * inst.map.z + inst.map.w);
    out.region = inst.region;
    // 单色的（字形）往层的颜色染；彩色的只用 alpha，不染
    out.color = select(inst.color, inked(inst.color, node, inst.bounds.x), inst.kind < 0.5);
    out.params = vec4<f32>(inst.params.x, inst.params.y * node.pose.z, select(inst.params.zw, inst.params.zw + vec2<f32>(d.x), inst.params.w > inst.params.z));
    let clip = inst.clip + vec4<f32>(d, d);
    out.clip = vec4<f32>(max(clip.xy, node.clip.xy), min(clip.zw, node.clip.zw));
    out.kind = inst.kind;
    out.edge = merge_edges(node.edge, shift_edge(inst.edge, d.y));
    // 字形缩放回原大小时平滑退回双线性，避免切换滤波器时笔画突然变锐。
    out.upscale = 1.0 - smoothstep(0.8, 1.0, min(inst.map.x, inst.map.z));
    if (out.clip.x >= out.clip.z || out.clip.y >= out.clip.w || out.color.a * out.params.y <= 0.0 || out.params.x <= 0.0) {
        out.position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    return out;
}

fn tap(p: vec2<f32>, region: vec4<f32>) -> vec4<f32> {
    // 夹在区域的纹素中心以内：双线性采样不会读到相邻区域（模糊到区域边上早已消退）
    let t = clamp(p, region.xy + 0.5, region.zw - 0.5);
    return textureSampleLevel(t_blurred, s_blurred, t / blur_params.scratch_size, 0.0);
}

// 三次 B 样条插值，四次双线性采样合成（每个方向两组相邻纹素按权重合成一个采样点）
fn tap_bicubic(p: vec2<f32>, region: vec4<f32>) -> vec4<f32> {
    let q = p - 0.5;
    let i = floor(q);
    let f = q - i;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - 3.0 * f + 3.0 * f2 - f3) / 6.0;
    let w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
    let w2 = (1.0 + 3.0 * f + 3.0 * f2 - 3.0 * f3) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let c0 = i - 0.5 + w1 / max(g0, vec2<f32>(1e-6));
    let c1 = i + 1.5 + w3 / max(g1, vec2<f32>(1e-6));
    return g0.y * (g0.x * tap(vec2<f32>(c0.x, c0.y), region) + g1.x * tap(vec2<f32>(c1.x, c0.y), region))
        + g1.y * (g0.x * tap(vec2<f32>(c0.x, c1.y), region) + g1.x * tap(vec2<f32>(c1.x, c1.y), region));
}

@fragment
fn fs_blurred(input: BlurredVarying) -> @location(0) vec4<f32> {
    let p = input.position.xy;
    // 裁切区按覆盖率抗锯齿（同 shaders.wgsl 的 clip_coverage）
    let lo = saturate(p - input.clip.xy + vec2<f32>(0.5));
    let hi = saturate(input.clip.zw - p + vec2<f32>(0.5));
    let cc = lo * hi;
    var fade = cc.x * cc.y;
    if (input.params.w > input.params.z) {
        let x = saturate((p.x - input.params.z) / (input.params.w - input.params.z));
        fade *= x * x * x * (x * (x * 6.0 - 15.0) + 10.0);
    }
    if (input.edge.y > input.edge.x) {
        fade *= smoothstep(input.edge.x, input.edge.y, p.y);
    }
    if (input.edge.w > input.edge.z) {
        fade *= 1.0 - smoothstep(input.edge.z, input.edge.w, p.y);
    }
    if (fade <= 0.0) {
        discard;
    }
    var sample: vec4<f32>;
    if (input.upscale >= 1.0) {
        sample = tap_bicubic(input.texel, input.region);
    } else {
        sample = tap(input.texel, input.region);
        if (input.upscale > 0.0) {
            sample = mix(sample, tap_bicubic(input.texel, input.region), input.upscale);
        }
    }
    let gain = input.params.x;
    let k = input.params.y * fade;
    if (input.kind > 0.5) {
        let a = min(sample.a * gain, 1.0);
        let rgb = min(sample.rgb * gain, vec3<f32>(a));
        return vec4<f32>(rgb, a) * (input.color.a * k);
    }
    let a = min(sample.r * gain, 1.0) * input.color.a * k;
    return vec4<f32>(input.color.rgb * a, a);
}
