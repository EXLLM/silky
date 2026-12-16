// 界面的统一着色器：每个实例一个四边形，按 kind 决定画什么（与 scene.rs 的 kind 一致）。
// 窗口目标是 gamma 编码的颜色（格式不带 sRGB），在这个空间里按预乘 alpha 混合。

struct Globals {
    viewport: vec2<f32>,
    pad: vec2<f32>,
    // 字的粗细曲线在亮度 0、½、¾、1 处的 β（见 globals.rs 的 TEXT_BIAS）
    text_bias: vec4<f32>,
}

@group(0) @binding(0) var<uniform> g: Globals;

// 一层动画此刻的值（见 motion.rs）：平移、不透明度与染色的程度，进这一层时外面的裁切区与软裁切，都已与外面各层合成（窗口坐标）；
// 字与图标染成的颜色（gamma 编码、不预乘）与染色带（中心 x、半宽，半宽为 0 时整层一起染）
struct Node {
    pose: vec4<f32>,
    clip: vec4<f32>,
    edge: vec4<f32>,
    ink: vec4<f32>,
    band: vec4<f32>,
}

// 长度与 motion.rs 的 MAX_NODES 一致
struct Nodes {
    n: array<Node, 200>,
}

fn band_weight(x: f32, center: f32, radius: f32) -> f32 {
    let u = 1.0 - min(abs(x - center) / radius, 1.0);
    return u * u * (3.0 - 2.0 * u);
}

// 层里左缘在 x 的单色字形、路径的颜色（不预乘）往层的颜色染：与 Pane::inked、fx::mix_color 同一种混合（按 alpha 加权），
// 染色带按 motion.rs 的 band_weight 减弱
fn inked(c: vec4<f32>, node: Node, x: f32) -> vec4<f32> {
    var k = node.pose.w;
    if (k <= 0.0) {
        return c;
    }
    if (node.band.y > 0.0) {
        k *= band_weight(x, node.band.x, node.band.y);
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
@group(1) @binding(0) var t_mono: texture_2d<f32>;
@group(1) @binding(1) var t_color: texture_2d<f32>;
@group(1) @binding(2) var s_linear: sampler;
@group(2) @binding(0) var t_aux: texture_2d<f32>;

struct Inst {
    @location(0) bounds: vec4<f32>,
    @location(1) clip: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) color2: vec4<f32>,
    @location(4) radii: vec4<f32>,
    @location(5) border: vec4<f32>,
    @location(6) uv: vec4<f32>,
    @location(7) params: vec4<f32>,
    @location(8) edge: vec4<f32>,
    @location(9) node: u32,
}

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) bounds: vec4<f32>,
    @location(1) @interpolate(flat) clip: vec4<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(3) @interpolate(flat) color2: vec4<f32>,
    @location(4) @interpolate(flat) radii: vec4<f32>,
    @location(5) @interpolate(flat) border: vec4<f32>,
    @location(6) @interpolate(flat) uv: vec4<f32>,
    @location(7) @interpolate(flat) params: vec4<f32>,
    @location(8) @interpolate(flat) edge: vec4<f32>,
}

const K_QUAD: i32 = 0;
const K_SHADOW: i32 = 1;
const K_MONO: i32 = 2;
const K_COLOR: i32 = 3;
const K_IMAGE: i32 = 4;
const K_GRADIENT: i32 = 5;
const K_PATH: i32 = 6;

fn to_ndc(p: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(p / g.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// 两层软裁切合在一起（同 motion.rs 的 merge_edges）：每一侧取更靠里的那条渐变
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

// 软裁切跟着层上下平移（空着的一侧仍是空的）
fn shift_edge(e: vec4<f32>, dy: f32) -> vec4<f32> {
    return vec4<f32>(select(e.xy, e.xy + vec2<f32>(dy), e.y > e.x), select(e.zw, e.zw + vec2<f32>(dy), e.w > e.z));
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: Inst) -> V {
    let unit = vec2<f32>(f32(vid & 1u), f32((vid >> 1u) & 1u));
    // 所在的层：按它此刻的平移摆放，裁切区里层里的跟着走、层外的不动，不透明度乘上去。第 0 层不动
    let node = motion.n[min(inst.node, 199u)];
    var d = node.pose.xy;
    let k = i32(inst.params.x);
    var params = inst.params;
    let phased = k == K_MONO && inst.params.y > 0.5;
    if (phased) {
        // 四个竖直相位都在一张里的字形（见 phased_alpha）：整像素的部分挪四边形，剩下的是相位（带小数，取样时在相邻两个相位之间插）
        let q = snap_phase(inst.params.z + d.y * 4.0);
        let whole = floor(q * 0.25);
        params.z = q - whole * 4.0;
        d.y = whole;
    }
    let bounds = vec4<f32>(inst.bounds.xy + d, inst.bounds.zw);
    var uv = inst.uv;
    var b = bounds;
    if (k == K_SHADOW) {
        // 阴影向四周晕开 3σ_eff
        let m = shadow_reach(inst.params.y);
        b = vec4<f32>(b.xy - vec2<f32>(m), b.zw + vec2<f32>(2.0 * m));
        if (inst.params.w > 0.5) {
            // 只留在 within（uv）里面的模糊：画的范围收到两者相交处，外扩 1 像素给 within 的边抗锯齿
            uv = vec4<f32>(uv.xy + d, uv.zw);
            let lo = max(b.xy, uv.xy - vec2<f32>(1.0));
            let hi = min(b.xy + b.zw, uv.xy + uv.zw + vec2<f32>(1.0));
            b = vec4<f32>(lo, max(hi - lo, vec2<f32>(0.0)));
        }
    } else if (phased) {
        if (fract(bounds.x) != 0.0) {
            b = vec4<f32>(b.x - 2.0, b.y, b.z + 4.0, b.w);
        }
    } else if ((k == K_MONO || k == K_COLOR || k == K_PATH) && (any(fract(bounds.xy) != vec2<f32>(0.0)) || (k != K_PATH && inst.params.w > 0.5))) {
        // 按亚像素平移的字形、路径重新取样（见 sample_moving），往外摊开不到两个像素：四边多铺 2 像素
        b = vec4<f32>(b.xy - vec2<f32>(2.0), b.zw + vec2<f32>(4.0));
    } else if (k == K_QUAD || k == K_IMAGE || k == K_GRADIENT) {
        if (any(fract(b) != vec4<f32>(0.0))) {
            // 按覆盖率抗锯齿的几种往外多铺 1 像素；整像素对齐时外侧覆盖率为 0，不必多铺
            b = vec4<f32>(b.xy - vec2<f32>(1.0), b.zw + vec2<f32>(2.0));
        }
    }
    var out: V;
    out.pos = to_ndc(b.xy + unit * b.zw);
    out.bounds = bounds;
    let clip = inst.clip + vec4<f32>(node.pose.xy, node.pose.xy);
    out.clip = vec4<f32>(max(clip.xy, node.clip.xy), min(clip.zw, node.clip.zw));
    var color = inst.color;
    if (k == K_MONO || k == K_PATH) {
        color = inked(color, node, inst.bounds.x);
    }
    out.color = vec4<f32>(color.rgb, color.a * node.pose.z);
    out.color2 = vec4<f32>(inst.color2.rgb, inst.color2.a * node.pose.z);
    if (out.clip.x >= out.clip.z || out.clip.y >= out.clip.w || (out.color.a <= 0.0 && out.color2.a <= 0.0)) {
        out.pos = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    out.radii = inst.radii;
    out.border = inst.border;
    out.uv = uv;
    out.params = params;
    out.edge = merge_edges(node.edge, shift_edge(inst.edge, node.pose.y));
    return out;
}

// —— 平表界面（crates/silky_flat，见 flat.rs）——
// 图元只有相对节点的位置与外观编号，节点在哪、多透明、裁在哪、什么颜色从三张数据贴图里查，拼成与 vs_main 一样的 V

@group(3) @binding(0) var t_nodes: texture_2d<f32>;
@group(3) @binding(1) var t_clips: texture_2d<f32>;
@group(3) @binding(2) var t_paints: texture_2d<f32>;

// 一条记录几个纹素、一行几条（与 renderer/flat.rs 一致）
fn node_texel(i: u32, k: u32) -> vec4<f32> {
    return textureLoad(t_nodes, vec2<i32>(vec2<u32>((i % 256u) * 3u + k, i / 256u)), 0);
}

fn clip_texel(i: u32, k: u32) -> vec4<f32> {
    return textureLoad(t_clips, vec2<i32>(vec2<u32>((i % 256u) * 2u + k, i / 256u)), 0);
}

fn paint_texel(i: u32, k: u32) -> vec4<f32> {
    return textureLoad(t_paints, vec2<i32>(vec2<u32>((i % 128u) * 6u + k, i / 128u)), 0);
}

// sRGB 编码值 ↔ OKLab（同 color.rs 的 Oklab）
fn decode_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn encode_srgb(l: vec3<f32>) -> vec3<f32> {
    let v = clamp(l, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(1.055 * pow(v, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055), v * 12.92, v <= vec3<f32>(0.0031308));
}

fn to_oklab(c: vec3<f32>) -> vec3<f32> {
    let r = decode_srgb(c);
    let lms = pow(vec3<f32>(
        0.41222147 * r.x + 0.53633255 * r.y + 0.051445995 * r.z,
        0.2119035 * r.x + 0.6806995 * r.y + 0.10739696 * r.z,
        0.08830246 * r.x + 0.28171885 * r.y + 0.6299787 * r.z,
    ), vec3<f32>(1.0 / 3.0));
    return vec3<f32>(
        0.21045426 * lms.x + 0.7936178 * lms.y - 0.004072047 * lms.z,
        1.9779985 * lms.x - 2.4285922 * lms.y + 0.4505937 * lms.z,
        0.025904037 * lms.x + 0.78277177 * lms.y - 0.80867577 * lms.z,
    );
}

fn from_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = c.x + 0.39633778 * c.y + 0.21580376 * c.z;
    let m = c.x - 0.105561346 * c.y - 0.06385417 * c.z;
    let s = c.x - 0.08948418 * c.y - 1.2914855 * c.z;
    let q = vec3<f32>(l * l * l, m * m * m, s * s * s);
    return encode_srgb(vec3<f32>(
        4.0767417 * q.x - 3.3077116 * q.y + 0.23096994 * q.z,
        -1.268438 * q.x + 2.6097574 * q.y - 0.34131938 * q.z,
        -0.0041960863 * q.x - 0.7034186 * q.y + 1.7076147 * q.z,
    ));
}

// 墨染途中一个字的颜色（见 engine/paint.rs 的 sweep_entry）。r 是字相对节点的矩形；
// 外观的 fill2、stroke 是旧色、新色，border 是节点宽、行高、行数（设备像素），gradient 是锋面、软边、（空）、开关
fn swept(paint: u32, r: vec4<f32>, sw: vec4<f32>) -> vec4<f32> {
    let span = paint_texel(paint, 3u);
    let row = clamp(floor((r.y + r.w * 0.5) / span.y), 0.0, span.z - 1.0);
    let s = (row * span.x + clamp(r.x + r.z * 0.5, 0.0, span.x)) / (span.z * span.x);
    let u = clamp((sw.x - s) / sw.y, 0.0, 1.0);
    if (u <= 0.0) {
        return paint_texel(paint, 1u);
    }
    if (u >= 1.0) {
        return paint_texel(paint, 2u);
    }
    let p = u * u * (3.0 - 2.0 * u);
    let a = paint_texel(paint, 1u);
    let b = paint_texel(paint, 2u);
    let alpha = mix(a.a, b.a, p);
    if (alpha <= 1e-6) {
        return vec4<f32>(b.rgb, 0.0);
    }
    let lab = (to_oklab(a.rgb) * a.a * (1.0 - p) + to_oklab(b.rgb) * b.a * p) / alpha;
    return vec4<f32>(from_oklab(lab), alpha);
}

struct FlatInst {
    @location(0) rect: vec4<f32>,
    @location(1) uv: vec4<u32>,
    @location(2) node: u32,
    @location(3) style: u32,
}

// 种类（与 flat.rs 的 flat_kind 一致）
const F_BOX: u32 = 0u;
const F_GRADIENT: u32 = 1u;
const F_BORDER: u32 = 2u;
const F_SHADOW: u32 = 3u;
const F_MONO: u32 = 4u;
const F_COLOR: u32 = 5u;
const F_IMAGE: u32 = 6u;
const F_PATH: u32 = 7u;

@vertex
fn vs_flat(@builtin(vertex_index) vid: u32, inst: FlatInst) -> V {
    let unit = vec2<f32>(f32(vid & 1u), f32((vid >> 1u) & 1u));
    // 第 0 个节点是表头：外面的动画层、整层的不透明度
    let head = node_texel(0u, 0u);
    let outer = motion.n[min(u32(head.x), 199u)];
    let rest = node_texel(inst.node, 0u);
    let pose = node_texel(inst.node, 1u);
    let refs = node_texel(inst.node, 2u);
    // 所在的组：一起挪开、一起淡
    let group = u32(refs.z);
    var group_shift = vec2<f32>(0.0);
    var shift = pose.xy;
    var alpha = pose.z;
    if (group != 0u) {
        let by = clip_texel(group, 0u);
        group_shift = by.xy;
        shift += group_shift;
        alpha *= by.z;
    }
    var d = shift + outer.pose.xy;
    var opacity = alpha * head.y * outer.pose.z;
    let f = (inst.style >> 16u) & 15u;
    var paint = inst.style & 0xffffu;
    if (paint == 0xffffu) {
        paint = u32(pose.w);
    }
    var out: V;
    out.color2 = vec4<f32>(0.0);
    out.border = vec4<f32>(0.0);
    out.radii = vec4<f32>(0.0);
    out.uv = vec4<f32>(0.0);
    var color = paint_texel(paint, 0u);
    var params = vec4<f32>(0.0);
    var at = rest;
    var k = K_QUAD;
    var phased = false;
    switch f {
        case 3u: {
            // 阴影：节点的矩形挪开、外扩
            let s = paint_texel(paint, 1u);
            at = vec4<f32>(rest.xy + s.xy - vec2<f32>(s.w), rest.zw + vec2<f32>(2.0 * s.w));
            k = K_SHADOW;
            params = vec4<f32>(0.0, s.z, paint_texel(paint, 3u).x, 0.0);
            out.border = vec4<f32>(s.w, 0.0, s.xy);
            out.radii = paint_texel(paint, 4u);
        }
        case 4u: {
            at = vec4<f32>(rest.xy + inst.rect.xy, inst.rect.zw);
            k = K_MONO;
            out.uv = vec4<f32>(inst.uv);
            phased = (inst.style & 0x100000u) != 0u;
            // 缩放着画的字形（SCALED，见 GlyphZoom::Ladder）：params.w 记着，取样时按矩形与块的大小之比换算（见 sample_moving）
            params.w = select(0.0, 1.0, (inst.style & 0x800000u) != 0u);
            let sw = paint_texel(paint, 5u);
            if (sw.w > 0.5) {
                color = swept(paint, inst.rect, sw);
            }
        }
        case 5u: {
            at = vec4<f32>(rest.xy + inst.rect.xy, inst.rect.zw);
            k = K_COLOR;
            out.uv = vec4<f32>(inst.uv);
            params.w = select(0.0, 1.0, (inst.style & 0x800000u) != 0u);
            color = vec4<f32>(1.0, 1.0, 1.0, color.a);
        }
        case 7u: {
            at = vec4<f32>(rest.xy + inst.rect.xy, inst.rect.zw);
            k = K_PATH;
            out.uv = vec4<f32>(inst.uv);
        }
        default: {
            // 节点里的一块：矩形写在图元里
            if (inst.rect.z > 0.0) {
                at = vec4<f32>(rest.xy + inst.rect.xy, inst.rect.zw);
            }
            out.radii = paint_texel(paint, 4u);
            if (f == F_GRADIENT) {
                k = K_GRADIENT;
                params = vec4<f32>(0.0, paint_texel(paint, 5u).xyz);
                out.color2 = paint_texel(paint, 1u);
            } else {
                out.border = paint_texel(paint, 3u);
                out.color2 = paint_texel(paint, 2u);
                if (f == F_BORDER) {
                    color = vec4<f32>(0.0);
                }
            }
        }
    }
    if (k != K_SHADOW) {
        // 圆角夹到短边的一半（同 Radii::clamped_to）
        out.radii = min(out.radii, vec4<f32>(min(at.z, at.w) * 0.5));
    }
    if (phased) {
        // 同 vs_main
        let q = snap_phase(f32((inst.style >> 21u) & 3u) + d.y * 4.0);
        let whole = floor(q * 0.25);
        params.y = 1.0;
        params.z = q - whole * 4.0;
        d.y = whole;
    }
    params.x = f32(k);
    let bounds = vec4<f32>(at.xy + d, at.zw);
    var b = bounds;
    if (k == K_SHADOW) {
        let m = shadow_reach(params.y);
        b = vec4<f32>(b.xy - vec2<f32>(m), b.zw + vec2<f32>(2.0 * m));
    } else if (phased) {
        if (fract(bounds.x) != 0.0) {
            b = vec4<f32>(b.x - 2.0, b.y, b.z + 4.0, b.w);
        }
    } else if (k == K_MONO || k == K_COLOR || k == K_PATH) {
        if (any(fract(bounds.xy) != vec2<f32>(0.0)) || params.w > 0.5) {
            b = vec4<f32>(b.xy - vec2<f32>(2.0), b.zw + vec2<f32>(4.0));
        }
    } else if (any(fract(b) != vec4<f32>(0.0))) {
        b = vec4<f32>(b.xy - vec2<f32>(1.0), b.zw + vec2<f32>(2.0));
    }
    out.pos = to_ndc(b.xy + unit * b.zw);
    out.bounds = bounds;
    var clip = clip_texel(0u, 0u);
    var edge = clip_texel(0u, 1u);
    let c = u32(refs.x);
    if (c != 0u) {
        var r = clip_texel(c, 0u);
        let soft = clip_texel(c, 1u);
        if (soft.x == -1e30) {
            // FlatClip::local：本组内的硬裁切，组平移后再对齐边界。
            let origin = r.xy + (group_shift + soft.zw);
            r = vec4<f32>(origin, origin + r.zw);
            r = select(r, round(r), abs(r - round(r)) < vec4<f32>(0.001));
        } else {
            edge = merge_edges(edge, soft);
        }
        clip = vec4<f32>(max(clip.xy, r.xy), min(clip.zw, r.zw));
    }
    clip = clip + vec4<f32>(outer.pose.xy, outer.pose.xy);
    out.clip = vec4<f32>(max(clip.xy, outer.clip.xy), min(clip.zw, outer.clip.zw));
    out.edge = merge_edges(outer.edge, shift_edge(edge, outer.pose.y));
    if (k == K_MONO || k == K_PATH) {
        // 自己在染就用自己的，不然沿用外面的
        let ink = u32(refs.y);
        var by = outer;
        if (ink != 0u) {
            let band = clip_texel(ink, 1u);
            by.pose.w = band.x;
            by.ink = clip_texel(ink, 0u);
            by.band = vec4<f32>(band.y, band.z, 0.0, 0.0);
            // 流光带以外按启停进度降低不透明度，普通染色 band.w 为零。
            if (band.w > 0.0) {
                opacity *= 1.0 - band.w * band.x * (1.0 - band_weight(at.x, band.y, band.z));
            }
        }
        color = inked(color, by, at.x);
    }
    out.color = vec4<f32>(color.rgb, color.a * opacity);
    out.color2 = vec4<f32>(out.color2.rgb, out.color2.a * opacity);
    if (out.clip.x >= out.clip.z || out.clip.y >= out.clip.w || (out.color.a <= 0.0 && out.color2.a <= 0.0)) {
        out.pos = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    out.params = params;
    return out;
}

// 字形、路径贴图集里的一块按亚像素平移后取样：静止时位图正好对着像素，原样取（textureLoad）；
// 彩色字形、路径和缩放中的字形平移带小数时按 Catmull-Rom 三次插值重新取样（只沿带小数的方向取 4 个纹素，两个方向都带小数时 16 个），
// 块外当作透明（不取到贴图集里旁边的字）。双线性会把字边抹开，静止的字是清楚的、一动就发虚，三次插值保留的边锐利得多。彩色的先预乘再插值
// 缩放着画的字形（params.w，见 GlyphZoom::Ladder）：块按别的字号栅格化，像素中心先按矩形与块的大小之比换到块里的纹素坐标，
// 再同样三次插值。缩小（缩放途中取不小于此刻字号的档）时一个像素跨不到 1.2 个纹素，四个纹素宽的核够用
fn sample_moving(t: texture_2d<f32>, v: V, p: vec2<f32>, colored: bool) -> vec4<f32> {
    var q = p - v.bounds.xy - vec2<f32>(0.5);
    if (v.params.w > 0.5) {
        q = (p - v.bounds.xy) * (v.uv.zw - v.uv.xy) / max(v.bounds.zw, vec2<f32>(1e-3)) - vec2<f32>(0.5);
    }
    let i = floor(q);
    let f = q - i;
    if (all(f == vec2<f32>(0.0))) {
        return texel(t, v, i, colored);
    }
    let wx = catmull_rom(f.x);
    let wy = catmull_rom(f.y);
    // 不带小数的方向只有中间那个权重是 1
    let x0 = select(-1, 0, f.x == 0.0);
    let x1 = select(2, 0, f.x == 0.0);
    let y0 = select(-1, 0, f.y == 0.0);
    let y1 = select(2, 0, f.y == 0.0);
    var sum = vec4<f32>(0.0);
    for (var y = y0; y <= y1; y++) {
        var row = vec4<f32>(0.0);
        for (var x = x0; x <= x1; x++) {
            row += wx[x + 1] * texel(t, v, i + vec2<f32>(f32(x), f32(y)), colored);
        }
        sum += wy[y + 1] * row;
    }
    // 三次插值在边上会略微过冲：夹回覆盖率的范围（预乘的颜色不超过 alpha）
    let a = saturate(sum.a);
    return select(saturate(sum), vec4<f32>(min(max(sum.rgb, vec3<f32>(0.0)), vec3<f32>(a)), a), colored);
}

// 单色字形平移按像素重叠面积分配校正后的不透明度。三次插值的负瓣被截掉后，细笔画在半像素处会周期性变粗。
fn mono_row(t: texture_2d<f32>, v: V, i: vec2<f32>, f: f32) -> f32 {
    let a = text_alpha(texel(t, v, i, false).r, v.color.rgb);
    if (f == 0.0) {
        return a;
    }
    let b = text_alpha(texel(t, v, i + vec2<f32>(1.0, 0.0), false).r, v.color.rgb);
    return mix(a, b, f);
}

fn moving_alpha(t: texture_2d<f32>, v: V, p: vec2<f32>) -> f32 {
    let q = p - v.bounds.xy - vec2<f32>(0.5);
    let i = floor(q);
    let f = q - i;
    let a = mono_row(t, v, i, f.x);
    if (f.y == 0.0) {
        return a;
    }
    return mix(a, mono_row(t, v, i + vec2<f32>(0.0, 1.0), f.x), f.y);
}

// 相位离整数不到 1/1000 的就是整的：层的平移带着浮点误差，停在整像素上时与不挪的画得一样
fn snap_phase(q: f32) -> f32 {
    return select(q, round(q), abs(q - round(q)) < 1e-3);
}

// 四个竖直相位合在一张里的字形（贴图一行是 1/4 像素高，见 glyph_raster.rs 的 rasterize_phases）：一个像素是往下挪了 params.z 行之后
// 盖住它的那四行的平均，就是在这个 1/4 像素位置上直接栅格化的覆盖率，滚动途中的字与停下来重画的一样清楚。
// 相位带小数 u 时是那四行往下挪 u 行的平均（上面那行进来 u、最下面那行留 1 − u，同在相邻两个相位之间线性插）：
// 只取整到 1/4 像素的话，慢慢停下的那一段字一格一格地走，框却是连续的，字在框里来回抖。水平方向带小数（抽屉滑动）时同 mono_row
fn phased_alpha(t: texture_2d<f32>, v: V, p: vec2<f32>) -> f32 {
    let q = p - v.bounds.xy - vec2<f32>(0.5);
    let z = floor(v.params.z);
    let u = v.params.z - z;
    let row = 4.0 * round(q.y) - z;
    let i = floor(q.x);
    let f = q.x - i;
    if (f == 0.0) {
        return phased_texel(t, v, i, row, u);
    }
    return mix(phased_texel(t, v, i, row, u), phased_texel(t, v, i + 1.0, row, u), f);
}

fn phased_texel(t: texture_2d<f32>, v: V, x: f32, row: f32, u: f32) -> f32 {
    var sum = 0.0;
    for (var k = 0; k < 4; k++) {
        sum += texel(t, v, vec2<f32>(x, row + f32(k)), false).r;
    }
    if (u > 0.0) {
        sum += u * (texel(t, v, vec2<f32>(x, row - 1.0), false).r - texel(t, v, vec2<f32>(x, row + 3.0), false).r);
    }
    return text_alpha(sum * 0.25, v.color.rgb);
}

// 相对 floor 在 -1、0、1、2 处的四个纹素的 Catmull-Rom 权重（f = 0 时为 0、1、0、0）
fn catmull_rom(f: f32) -> vec4<f32> {
    let f2 = f * f;
    let f3 = f2 * f;
    return 0.5 * vec4<f32>(-f3 + 2.0 * f2 - f, 3.0 * f3 - 5.0 * f2 + 2.0, -3.0 * f3 + 4.0 * f2 + f, f3 - f2);
}

fn texel(t: texture_2d<f32>, v: V, c: vec2<f32>, colored: bool) -> vec4<f32> {
    let size = v.uv.zw - v.uv.xy;
    if (any(c < vec2<f32>(0.0)) || any(c >= size)) {
        return vec4<f32>(0.0);
    }
    let s = textureLoad(t, vec2<i32>(v.uv.xy + c), 0);
    return select(s, premul(s), colored);
}

fn premul(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c.rgb * c.a, c.a);
}

// 圆角矩形的有向距离（rel 相对中心）
fn rounded_sdf(rel: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(rel) - half + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// —— 圆角矩形对像素方格的精确覆盖率 ——
// 像素方格 S 与圆角矩形的交的面积 = S 与直角矩形的交（横竖两个方向的重叠长度相乘）减去四个角被圆角切掉的部分。
// 一个角切掉的是角上那块 rx×ry 的小矩形 Q 去掉四分之一椭圆；S∩Q 是与坐标轴对齐的小矩形，它落在椭圆里的面积
// 按 ∫√(1−u²) 的闭式算（disc_area）。四块 Q 互不重叠，所以整个覆盖率就是方格滤波的真值：
// 不是“0.5 − 有向距离”的估计（那个在斜着的弧上差到 4%，在直角的角上把四分之一像素算成一半），描边的环也是外框减内框，精确。

// ∫_a^b √(1 − u²) du（0 ≤ a ≤ b ≤ 1）。不写成原函数之差：两项各有 π/4 那么大、相减剩下 b − a 量级，
// f32 丢掉的有效位乘上 r² 就是一大块面积。改用两端 s = √(1 − u²) 的和差与夹角差的 atan2，各项都与结果同一量级
fn arc_integral(a: f32, b: f32) -> f32 {
    let sa = sqrt(max((1.0 - a) * (1.0 + a), 0.0));
    let sb = sqrt(max((1.0 - b) * (1.0 + b), 0.0));
    let ss = sa + sb;
    if (ss <= 0.0) {
        return 0.0;
    }
    let d = b - a;
    let q = (a + b) * (a + b) / ss;
    // ½(b·sb − a·sa) + ½(θb − θa)，其中 sin θ = u
    return 0.25 * d * (ss - q) + 0.5 * atan2(0.5 * d * (ss + q), sa * sb + a * b);
}

// 与坐标轴对齐的小矩形 [lo, hi]（单位圆的坐标，都不小于 0）落在单位圆里的面积。
// 沿圆弧较平的那个方向积分（矩形中心在 45° 线的哪一边），被积函数的斜率不超过 1 左右
fn disc_area(lo0: vec2<f32>, hi0: vec2<f32>) -> f32 {
    let flip = lo0.x + hi0.x > lo0.y + hi0.y;
    let lo = select(lo0, lo0.yx, flip);
    let hi = select(hi0, hi0.yx, flip);
    // u 到这里之前整列都在圆里（√(1−u²) ≥ v1），过了那里之后整列都在圆外（√(1−u²) ≤ v0）
    let full = clamp(sqrt(max((1.0 - hi.y) * (1.0 + hi.y), 0.0)), lo.x, hi.x);
    let none = clamp(sqrt(max((1.0 - lo.y) * (1.0 + lo.y), 0.0)), lo.x, hi.x);
    return (hi.y - lo.y) * (full - lo.x) + arc_integral(full, none) - lo.y * (none - full);
}

// 像素方格（中心相对矩形中心为 rel）在一个角被圆角切掉的面积。sgn 为这个角的方向，r 为它横竖两个半径
fn corner_cut(rel: vec2<f32>, half: vec2<f32>, sgn: vec2<f32>, r: vec2<f32>) -> f32 {
    if (r.x <= 0.0 || r.y <= 0.0) {
        return 0.0;
    }
    // 角上的局部坐标：原点在圆角的圆心，朝角外为正
    let c = rel * sgn - (half - r);
    let lo = max(c - vec2<f32>(0.5), vec2<f32>(0.0));
    let hi = min(c + vec2<f32>(0.5), r);
    if (any(lo >= hi)) {
        return 0.0;
    }
    return (hi.x - lo.x) * (hi.y - lo.y) - r.x * r.y * disc_area(lo / r, hi / r);
}

// 圆角矩形（半宽高 half，各角横竖半径 rx、ry：左上、右上、右下、左下，都不超过 half）盖住像素方格的面积
fn rrect_coverage(rel: vec2<f32>, half: vec2<f32>, rx: vec4<f32>, ry: vec4<f32>) -> f32 {
    let span = saturate(min(rel + vec2<f32>(0.5), half) - max(rel - vec2<f32>(0.5), -half));
    // 碰不到任何一个角的小矩形 Q（大块底色的绝大多数像素）：横竖重叠相乘就是答案
    let a = abs(rel) + vec2<f32>(0.5);
    if (a.x <= half.x - max(max(rx.x, rx.y), max(rx.z, rx.w)) || a.y <= half.y - max(max(ry.x, ry.y), max(ry.z, ry.w))) {
        return span.x * span.y;
    }
    let cut = corner_cut(rel, half, vec2<f32>(-1.0, -1.0), vec2<f32>(rx.x, ry.x))
        + corner_cut(rel, half, vec2<f32>(1.0, -1.0), vec2<f32>(rx.y, ry.y))
        + corner_cut(rel, half, vec2<f32>(1.0, 1.0), vec2<f32>(rx.z, ry.z))
        + corner_cut(rel, half, vec2<f32>(-1.0, 1.0), vec2<f32>(rx.w, ry.w));
    return max(span.x * span.y - cut, 0.0);
}

// 圆角为圆的（radii 按 CSS 夹到短边的一半）
fn box_coverage(rel: vec2<f32>, half: vec2<f32>, radii: vec4<f32>) -> f32 {
    let r = clamp(radii, vec4<f32>(0.0), vec4<f32>(min(half.x, half.y)));
    return rrect_coverage(rel, half, r, r);
}

fn outer_coverage(p: vec2<f32>, b: vec4<f32>, radii: vec4<f32>) -> f32 {
    let half = b.zw * 0.5;
    return box_coverage(p - (b.xy + half), half, radii);
}

// —— 灰度抗锯齿字的粗细：覆盖度过一条 Schlick bias 曲线，β 按字的亮度插值（见 globals.rs 的 TEXT_BIAS） ——
fn brightness(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.30, 0.59, 0.11));
}

fn bias_at(b: f32) -> f32 {
    let k = g.text_bias;
    if (b < 0.5) {
        return mix(k.x, k.y, saturate(b * 2.0));
    }
    if (b < 0.75) {
        return mix(k.y, k.z, (b - 0.5) * 4.0);
    }
    return mix(k.z, k.w, saturate((b - 0.75) * 4.0));
}

fn text_alpha(sample: f32, color: vec3<f32>) -> f32 {
    let beta = bias_at(brightness(color));
    return sample / ((1.0 / beta - 2.0) * (1.0 - sample) + 1.0);
}

// —— 阴影：圆角矩形与高斯核的卷积 ——
// 按行积分：固定 y 时一行横向的积分是两个 erf 之差，竖着把各行加起来。每一行的左右端由这一行两侧的那两个角各自的半径定，
// 四个角半径不同也是精确的。
// - 中间的直段每行都是满宽，横竖可分离，闭式；像素横向离两侧的圆角都在 4σ 以外时，圆角那一带的行对它来说也是满宽，并进直段；
// - 顶上、底下的圆角带里行宽随 y 变，在像素 ±4σ 的窗口里数值积分。圆角在边上切线是平的，缩进在那里是 √ 形（斜率无穷）：
//   换元 d = t²（d 是离边的距离）把它抹平，四个角的这个奇点都在边上，一次换元全管；两角半径不同时较小的那个在 d = 它的半径处缩进归零，
//   从那里分开。每 2σ 一段，各取 4 个 Gauss–Legendre 点，最多 4 段。
// σ 换成 σ_eff = √(σ² + 1/12)：卷积值本该是像素方格里的平均，方格（宽 1）的方差是 1/12，与高斯的方差相加。
// 只取像素中心的话 σ = 1 时差 2.5/255、σ = 0.5 时 9.4/255，这样是 0.04、0.54/255。
// 与 f64 的精确卷积对照，误差不超过 0.25/255（见 tests.rs 的 shadow_matches_the_exact_convolution）
// Abramowitz–Stegun 7.1.26：erf(x) ≈ 1 − t·P(t)·e^(−x²)，t = 1/(1 + p·x)，在 [0, ∞) 上误差 1.5e-7（f32 下实测 5e-7）。
// 以前是 7.1.27 的 1 − 1/(1 + a₁x + a₂x² + a₄x⁴)⁴ 还丢了 x³ 项，[0, 4] 上误差 8.2e-4（满不透明时约 0.2/255）
fn erf2(x: vec2<f32>) -> vec2<f32> {
    let s = sign(x);
    let a = abs(x);
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let p = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    return s - s * p * exp(-a * a);
}

// 顶点外扩到这里：边外 3σ_eff 处只剩 Φ(−3) ≈ 0.0013
fn shadow_reach(sigma: f32) -> f32 {
    return 3.0 * sqrt(sigma * sigma + 1.0 / 12.0);
}

// 离边 d 处、半径 r 的那一角往里缩多少
fn corner_inset(r: f32, d: f32) -> f32 {
    return select(0.0, r - sqrt(max(d * (2.0 * r - d), 0.0)), d < r);
}

// 圆角带里换元后 t（d = t²）处的那一行：行的覆盖（两个 erf 之差）× 竖向的高斯 × dd/dt 的一半（2t 与 erf 的 ½ 约掉）
fn band_row(x: f32, dy: f32, s: f32, k: f32, hx: f32, rl: f32, rr: f32, t: f32) -> f32 {
    let d = t * t;
    let e = erf2(vec2<f32>(hx - corner_inset(rr, d) - x, corner_inset(rl, d) - hx - x) * k);
    let z = (dy - d) / s;
    return t * exp(-0.5 * z * z) * (e.x - e.y);
}

// 圆角带里 [lo, hi]（离边的距离）这一截。四个点写开，不用数组循环：显卡上展开的比循环快三成
fn band_piece(x: f32, dy: f32, s: f32, k: f32, hx: f32, rl: f32, rr: f32, lo: f32, hi: f32) -> f32 {
    let n = clamp(ceil((hi - lo) / (2.0 * s)), 1.0, 4.0);
    let t0 = sqrt(lo);
    let h = (sqrt(hi) - t0) / (2.0 * n);
    var sum = 0.0;
    for (var j = 0.0; j < n; j += 1.0) {
        let m = t0 + h * (2.0 * j + 1.0);
        sum += 0.34785485 * (band_row(x, dy, s, k, hx, rl, rr, m - 0.86113631 * h) + band_row(x, dy, s, k, hx, rl, rr, m + 0.86113631 * h))
            + 0.65214515 * (band_row(x, dy, s, k, hx, rl, rr, m - 0.33998104 * h) + band_row(x, dy, s, k, hx, rl, rr, m + 0.33998104 * h));
    }
    return sum * h;
}

// 一条圆角带：dy 是像素离这条边（顶边或底边）往里的距离，rl、rr 是这条边左右两角的半径
fn shadow_band(x: f32, dy: f32, s: f32, hx: f32, rl: f32, rr: f32) -> f32 {
    let k = sqrt(0.5) / s;
    let d0 = max(0.0, dy - 4.0 * s);
    let d1 = min(max(rl, rr), dy + 4.0 * s);
    if (d1 <= d0) {
        return 0.0;
    }
    let rs = min(rl, rr);
    var sum: f32;
    if (rs > d0 && rs < d1) {
        sum = band_piece(x, dy, s, k, hx, rl, rr, d0, rs) + band_piece(x, dy, s, k, hx, rl, rr, rs, d1);
    } else {
        sum = band_piece(x, dy, s, k, hx, rl, rr, d0, d1);
    }
    return sum / (sqrt(2.0 * 3.14159265) * s);
}

// radii：左上、右上、右下、左下
fn shadow_alpha(p: vec2<f32>, b: vec4<f32>, radii: vec4<f32>, sigma: f32) -> f32 {
    let half = b.zw * 0.5;
    let rel = p - (b.xy + half);
    if (sigma < 0.05) {
        return box_coverage(rel, half, radii);
    }
    let s = sqrt(sigma * sigma + 1.0 / 12.0);
    let r = clamp(radii, vec4<f32>(0.0), vec4<f32>(min(half.x, half.y)));
    let w = 4.0 * s;
    // 离边缘 4σ 以内都在形状里：高斯核在半径 4σ 以外只剩 e⁻⁸ ≈ 3e-4，直接算满（大块面板的投影大半是这一片）
    if (rounded_sdf(rel, half, max(max(r.x, r.y), max(r.z, r.w))) < -w) {
        return 1.0;
    }
    let k = sqrt(0.5) / s;
    let dt = rel.y + half.y;
    let db = half.y - rel.y;
    let lx = rel.x + half.x;
    let rx = half.x - rel.x;
    let top = dt - w < max(r.x, r.y) && ((r.x > 0.0 && lx - r.x < w) || (r.y > 0.0 && rx - r.y < w));
    let bottom = db - w < max(r.w, r.z) && ((r.w > 0.0 && lx - r.w < w) || (r.z > 0.0 && rx - r.z < w));
    // 直段：上下圆角带要单独积分的话从这里让开
    let lo = -half.y + select(0.0, max(r.x, r.y), top);
    let hi = half.y - select(0.0, max(r.w, r.z), bottom);
    let ex = erf2(vec2<f32>(rel.x + half.x, rel.x - half.x) * k);
    let ey = erf2(vec2<f32>(rel.y - lo, rel.y - hi) * k);
    var a = select(0.0, 0.25 * (ex.x - ex.y) * (ey.x - ey.y), hi > lo);
    if (top) {
        a += shadow_band(rel.x, dt, s, half.x, r.x, r.y);
    }
    if (bottom) {
        a += shadow_band(rel.x, db, s, half.x, r.w, r.z);
    }
    return a;
}

/// 挖空的阴影：元素本身以内为 0，以外为 1。元素 = 阴影的范围挪回 offset、往回缩 spread
fn outside_box(p: vec2<f32>, b: vec4<f32>, radii: vec4<f32>, spread: f32, offset: vec2<f32>) -> f32 {
    let half = b.zw * 0.5;
    let inner = max(half - vec2<f32>(spread), vec2<f32>(0.0));
    return 1.0 - box_coverage(p - (b.xy + half - offset), inner, max(radii - vec4<f32>(spread), vec4<f32>(0.0)));
}

// 上下的软裁切（Scene::edge）：y0..y1 渐显，y2..y3 渐隐，区间为空的一侧不渐变
fn soft_edge(y: f32, e: vec4<f32>) -> f32 {
    var a = 1.0;
    if (e.y > e.x) {
        a *= smoothstep(e.x, e.y, y);
    }
    if (e.w > e.z) {
        a *= 1.0 - smoothstep(e.z, e.w, y);
    }
    return a;
}

// 裁切区（不取整的设备像素）对这个像素的覆盖率：切口那一行按落在像素里的比例淡出，
// 裁切线随内容按亚像素移动时切口跟着连续地走。裁切线落在整像素上时为 0 或 1，与硬裁切一样
fn clip_coverage(v: V, p: vec2<f32>) -> f32 {
    var lo = saturate(p - v.clip.xy + vec2<f32>(0.5));
    var hi = saturate(v.clip.zw - p + vec2<f32>(0.5));
    let k = i32(v.params.x);
    if (k == K_QUAD || k == K_IMAGE || k == K_GRADIENT) {
        // 自己的边落在裁切线上或里面（铺满裁切区的底色、图）：那一侧不再乘裁切的覆盖率，
        // 抗锯齿交给形状自己，不然边上那一行要乘两遍，淡成 c²
        lo = select(lo, vec2<f32>(1.0), v.bounds.xy >= v.clip.xy - vec2<f32>(0.001));
        hi = select(hi, vec2<f32>(1.0), v.bounds.xy + v.bounds.zw <= v.clip.zw + vec2<f32>(0.001));
    }
    let c = lo * hi;
    return c.x * c.y;
}

// 三角形滤波（半径 r 个纹素，1 ≤ r < 2）沿一个方向用到的四个纹素，合成两次双线性取样：
// 返回两处取样的位置（纹素坐标）与各自的权重。c 为取样点的纹素坐标（纹素中心在 i + 0.5）
fn tent_pair(c: f32, r: f32) -> vec4<f32> {
    let i = floor(c - 0.5);
    let f = c - 0.5 - i;
    // 到 i - 1、i、i + 1、i + 2 四个纹素中心的距离：f + 1、f、1 − f、2 − f
    let w0 = max(1.0 - (f + 1.0) / r, 0.0);
    let w1 = max(1.0 - f / r, 0.0);
    let w2 = max(1.0 - (1.0 - f) / r, 0.0);
    let w3 = max(1.0 - (2.0 - f) / r, 0.0);
    let a = w0 + w1;
    let b = w2 + w3;
    return vec4<f32>(i - 0.5 + w1 / max(a, 1e-6), i + 1.5 + w3 / max(b, 1e-6), a / (a + b), b / (a + b));
}

// 在第 level 级上以 uv 为中心做半径 r 个纹素的三角形滤波（四次双线性取样）
fn tent_at(uv: vec2<f32>, level: f32, r: vec2<f32>) -> vec4<f32> {
    let ld = vec2<f32>(textureDimensions(t_aux, u32(level)));
    let c = uv * ld;
    let x = tent_pair(c.x, r.x);
    let y = tent_pair(c.y, r.y);
    let inv = 1.0 / ld;
    return textureSampleLevel(t_aux, s_linear, vec2<f32>(x.x, y.x) * inv, level) * (x.z * y.z)
        + textureSampleLevel(t_aux, s_linear, vec2<f32>(x.y, y.x) * inv, level) * (x.w * y.z)
        + textureSampleLevel(t_aux, s_linear, vec2<f32>(x.x, y.y) * inv, level) * (x.z * y.w)
        + textureSampleLevel(t_aux, s_linear, vec2<f32>(x.y, y.y) * inv, level) * (x.w * y.w);
}

// 缩小时减去多少粗一级的三角形（见 sample_scaled）：0.3 时负瓣的深浅与 Catmull-Rom 相当
const SHARPEN: f32 = 0.3;

// 预乘、带 mipmap 的图按这一刻的缩放取样：一个设备像素盖着 k 个纹素。不缩小时就是双线性；
// 缩小时挑 2^L ≤ k 的那一级（比要的细一点），在那一级上按剩下的倍数 r（1..2）做三角形滤波，再减去一点下一级上同样大小
// （也就是两倍宽）的三角形：(1 + s)·T(r) − s·T(2r)，核带一圈负瓣，与在 CPU 上按显示尺寸用 Catmull-Rom 缩一份的清晰度差不多
// （只用三角形的话像 Triangle 核，边缘的梯度少一成半）。换尺寸、动画里缩放都不用重做
fn sample_scaled(v: V, uv: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(t_aux));
    let k = abs(v.uv.zw - v.uv.xy) * dims / max(v.bounds.zw, vec2<f32>(1e-3));
    let km = max(k.x, k.y);
    if (km <= 1.0) {
        return textureSampleLevel(t_aux, s_linear, uv, 0.0);
    }
    // mipmap 一直做到 1×1（见 mips.rs）
    let top = floor(log2(max(dims.x, dims.y)));
    let level = min(floor(log2(km)), top);
    let ld = vec2<f32>(textureDimensions(t_aux, u32(level)));
    let r = clamp(k * ld / dims, vec2<f32>(1.0), vec2<f32>(1.999));
    let fine = tent_at(uv, level, r);
    if (level >= top) {
        return fine;
    }
    let s = (1.0 + SHARPEN) * fine - SHARPEN * textureSampleLevel(t_aux, s_linear, uv, level + 1.0);
    // 负瓣在边上会过冲：夹回预乘颜色的范围
    let a = saturate(s.a);
    return vec4<f32>(clamp(s.rgb, vec3<f32>(0.0), vec3<f32>(a)), a);
}

@fragment
fn fs_main(v: V) -> @location(0) vec4<f32> {
    let p = v.pos.xy;
    let c = clip_coverage(v, p);
    if (c <= 0.0) {
        discard;
    }
    let e = soft_edge(p.y, v.edge);
    if (e <= 0.0) {
        discard;
    }
    return shade(v, p) * (c * e);
}

fn shade(v: V, p: vec2<f32>) -> vec4<f32> {
    let k = i32(v.params.x);
    switch k {
        case 0: {
            let b = v.bounds;
            let half = b.zw * 0.5;
            let rel = p - (b.xy + half);
            let r = clamp(v.radii, vec4<f32>(0.0), vec4<f32>(min(half.x, half.y)));
            let outer = rrect_coverage(rel, half, r, r);
            let fill = premul(v.color);
            if (!any(v.border > vec4<f32>(0.0))) {
                return fill * outer;
            }
            // 描边（border：上、右、下、左）：内框四边各收进描边宽度，圆角按 CSS 是同一个圆心、横竖半径各减去两侧宽度的椭圆。
            // 像素里内框占 inner、环占 ring = outer − inner（都是精确面积）：环上是描边盖在底色上，内框里只有底色。
            // 不透明的描边下底色只剩内框那一份，外缘不会透出一圈底色的毛边
            let w = v.border;
            let lo = b.xy + vec2<f32>(w.w, w.x);
            let hi = b.xy + b.zw - vec2<f32>(w.y, w.z);
            let ihalf = max((hi - lo) * 0.5, vec2<f32>(0.0));
            let rx = clamp(r - vec4<f32>(w.w, w.y, w.y, w.w), vec4<f32>(0.0), vec4<f32>(ihalf.x));
            let ry = clamp(r - vec4<f32>(w.x, w.x, w.z, w.z), vec4<f32>(0.0), vec4<f32>(ihalf.y));
            let inner = rrect_coverage(p - (lo + ihalf), ihalf, rx, ry);
            let ring = max(outer - inner, 0.0);
            let edge = premul(v.color2);
            return edge * ring + fill * (outer - ring * edge.a);
        }
        case 1: {
            // 挖空的（border：外扩的距离、within 的圆角、挪开的 dx、dy）：元素里面不用再算阴影
            var hole = 1.0;
            if (v.params.z > 0.0) {
                let outside = outside_box(p, v.bounds, v.radii, v.border.x, v.border.zw);
                hole = mix(1.0, outside, v.params.z);
                if (hole <= 0.0) {
                    return vec4<f32>(0.0);
                }
            }
            var a = shadow_alpha(p, v.bounds, v.radii, v.params.y) * hole;
            if (v.params.w > 0.5) {
                // 只留 within（uv：x, y, w, h，圆角 border.y）里面的部分（见 Pane::draw_blur_within）
                a *= outer_coverage(p, v.uv, vec4<f32>(v.border.y));
            }
            return premul(v.color) * a;
        }
        case 2: {
            var s: f32;
            if (v.params.y > 0.5) {
                s = phased_alpha(t_mono, v, p);
            } else if (v.params.w > 0.5) {
                s = text_alpha(sample_moving(t_mono, v, p, false).r, v.color.rgb);
            } else {
                s = moving_alpha(t_mono, v, p);
            }
            let a = s * v.color.a;
            return vec4<f32>(v.color.rgb * a, a);
        }
        case 3: {
            return sample_moving(t_color, v, p, true) * v.color.a;
        }
        case 4: {
            // 图片：uv 是贴图里的归一化矩形；color.rgb 乘在颜色上（调暗），圆角按 bounds，
            // params.z 的第 2 位：预乘、带 mipmap 的大图（见 Bitmap::mipmapped），按缩放取样（sample_scaled）。
            // 往外多铺的那 1 像素（见 vs_main）按边上的颜色取，不取到贴图集里旁边的图
            let f = saturate((p - v.bounds.xy) / v.bounds.zw);
            let uv = mix(v.uv.xy, v.uv.zw, f);
            var s: vec4<f32>;
            if ((u32(v.params.z) & 2u) != 0u) {
                s = sample_scaled(v, uv);
            } else {
                s = textureSampleLevel(t_aux, s_linear, uv, 0.0);
            }
            if ((u32(v.params.z) & 2u) == 0u) {
                s = premul(s);
            }
            return vec4<f32>(v.color.rgb, 1.0) * s * (v.color.a * outer_coverage(p, v.bounds, v.radii));
        }
        case 5: {
            // 线性渐变：params.y 角度（度，0 朝上、顺时针），z、w 两个色标的位置
            let b = v.bounds;
            let half = b.zw * 0.5;
            let rel = p - (b.xy + half);
            let a = radians(v.params.y);
            let dir = vec2<f32>(sin(a), -cos(a));
            let extent = abs(half.x * dir.x) + abs(half.y * dir.y);
            let t = dot(rel, dir) / max(extent, 1e-3) * 0.5 + 0.5;
            let span = max(v.params.w - v.params.z, 1e-4);
            let w = saturate((t - v.params.z) / span);
            let c = mix(premul(v.color), premul(v.color2), w);
            return c * outer_coverage(p, b, v.radii);
        }
        case 6: {
            let s = sample_moving(t_aux, v, p, false).r;
            return premul(v.color) * s;
        }
        default: {
            return vec4<f32>(0.0);
        }
    }
}
