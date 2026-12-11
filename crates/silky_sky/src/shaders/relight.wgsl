// 背景图的光影（见 relight.rs）。深度图当作一张浮雕：
// - 受光：深度的梯度就是表面的朝向，朝着光的亮、背着光的暗（包裹光照，背光面不至于死黑）；
// - 投影：从一点朝光走一段，路上有比光线高出来的地方，这一点就在影子里。离遮挡越远影子越虚、越淡。
//   只算和这一点深度相近的遮挡：浮雕上近处的人和远处的雪地连成一片，真实的世界里中间隔着很远，人的影子落不到那里；
//   每个点的步子错开一点（交错梯度噪声），再按深度保边地磨一遍，影子边缘是柔的，不出一圈圈的台阶；
// - 画面原本就有明暗，结果是相对正对镜头的平面的倍数：正面不变，侧面、影子按新的光变化。天空（最远处）原样。
// 两步都按深度图的分辨率画，灯变了才重画；盖到图上是一次乘法混合。
// 图前面站着人物时（lamp.rs），盖到图上的时候还按人物这一帧的覆盖图算人物投到背景上的影子（见 actor_shade）

struct Shade {
    // 指向光源（x 右、y 下、z 朝着看画的人），w 为起伏：最近处比最远处高出多少（以图的高为 1）
    light: vec4<f32>,
    // 光的颜色，a 为受光的强度
    sun: vec4<f32>,
    // 环境光的颜色，a 为投影的强度
    ambient: vec4<f32>,
    // 深度图的宽、高，宽高比，环境光占的比例
    size: vec4<f32>,
}

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // 贴到窗口时：这一点离圆角矩形中心的距离（设备像素）
    @location(1) local: vec2<f32>,
}

@group(0) @binding(0) var<uniform> s: Shade;
@group(0) @binding(1) var depth_t: texture_2d<f32>;
@group(0) @binding(2) var lin: sampler;
// 第一步的结果：没被挡住的比例
@group(0) @binding(5) var vis_t: texture_2d<f32>;

// 朝光走的步数、最远走多远（图的高的比例）
const STEPS: i32 = 32;
const REACH: f32 = 0.3;
// 影子边缘随距离变虚的程度
const PENUMBRA: f32 = 0.12;
// 深度比这一点近出这么多的遮挡渐渐不算（从 THICK 的六成到一倍半）
const THICK: f32 = 0.2;
// 包裹光照：背着光的面还留着这么些光
const WRAP: f32 = 0.35;

@vertex
fn vs_shade(@builtin(vertex_index) i: u32) -> V {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: V;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    o.local = vec2<f32>(0.0);
    return o;
}

fn depth_at(uv: vec2<f32>) -> f32 {
    return textureSampleLevel(depth_t, lin, uv, 0.0).r;
}

// 磨过的深度：只用来求朝向
fn smooth_at(uv: vec2<f32>) -> f32 {
    return textureSampleLevel(depth_t, lin, uv, 0.0).g;
}

// 交错梯度噪声：相邻像素的步子错开，台阶散成细密的噪点，磨一遍就没了
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// 第一步：没被挡住的比例
@fragment
fn fs_vis(v: V) -> @location(0) vec4<f32> {
    let uv = v.uv;
    let l = s.light.xyz;
    let lxy = length(l.xy);
    if (lxy < 1e-3 || s.ambient.a <= 0.0) {
        return vec4<f32>(1.0);
    }
    let texel = 1.0 / s.size.xy;
    let aspect = s.size.z;
    let relief = s.light.w;
    let d = depth_at(uv);
    let dir = l.xy / lxy * vec2<f32>(1.0 / aspect, 1.0);
    // 光线每走一个单位升高多少
    let rise = l.z / lxy;
    let h0 = d * relief + 0.004;
    let jitter = ign(v.pos.xy);
    var vis = 1.0;
    for (var i = 0; i < STEPS; i += 1) {
        let f = (f32(i) + jitter) / f32(STEPS);
        let t = REACH * f * f + texel.y;
        let q = uv + dir * t;
        if (any(q < vec2<f32>(0.0)) || any(q > vec2<f32>(1.0))) {
            break;
        }
        let dq = depth_at(q);
        let above = h0 + rise * t - dq * relief;
        var lit = saturate(above / (PENUMBRA * t * relief + 0.003) + 0.5);
        lit = max(lit, smoothstep(THICK * 0.6, THICK * 1.5, dq - d));
        // 远处的遮挡淡一些
        lit = mix(lit, 1.0, f * f * 0.7);
        vis = min(vis, lit);
    }
    return vec4<f32>(vis, 0.0, 0.0, 1.0);
}

// 按深度保边地磨：5×5，隔一个半纹素取一次，深度差得多的不算（影子不渗到前后的东西上）
fn soft_vis(uv: vec2<f32>, d: f32) -> f32 {
    let texel = 1.5 / s.size.xy;
    var sum = 0.0;
    var weight = 0.0;
    for (var y = -2; y <= 2; y += 1) {
        for (var x = -2; x <= 2; x += 1) {
            let o = vec2<f32>(f32(x), f32(y));
            let q = clamp(uv + o * texel, vec2<f32>(0.0), vec2<f32>(1.0));
            let dd = (depth_at(q) - d) * 24.0;
            let w = exp(-dot(o, o) * 0.3 - dd * dd);
            sum += textureSampleLevel(vis_t, lin, q, 0.0).r * w;
            weight += w;
        }
    }
    return sum / weight;
}

// 第二步：受光
@fragment
fn fs_shade(v: V) -> @location(0) vec4<f32> {
    let uv = v.uv;
    let texel = 1.0 / s.size.xy;
    let aspect = s.size.z;
    let relief = s.light.w;
    let d = depth_at(uv);
    // 朝向：磨过的深度隔一个半纹素取差，x 按图的高量，和 y 同一个单位。贴着图边的那一圈只取得到一侧，差按实际的间距除
    let e = 1.5 * texel;
    let x0 = max(uv.x - e.x, 0.0);
    let x1 = min(uv.x + e.x, 1.0);
    let y0 = max(uv.y - e.y, 0.0);
    let y1 = min(uv.y + e.y, 1.0);
    let hx = (smooth_at(vec2<f32>(x1, uv.y)) - smooth_at(vec2<f32>(x0, uv.y))) * relief / ((x1 - x0) * aspect);
    let hy = (smooth_at(vec2<f32>(uv.x, y1)) - smooth_at(vec2<f32>(uv.x, y0))) * relief / (y1 - y0);
    let n = normalize(vec3<f32>(-hx, -hy, 1.0));
    let l = s.light.xyz;
    let diffuse = saturate((dot(n, l) + WRAP) / (1.0 + WRAP));
    let facing = saturate((l.z + WRAP) / (1.0 + WRAP));

    let vis = 1.0 - (1.0 - soft_vis(uv, d)) * min(s.ambient.a, 1.0);
    let a = s.size.w;
    let direct = s.sun.rgb * (1.0 - a) * diffuse * vis;
    let lit = s.ambient.rgb * a + direct;
    let base = a + (1.0 - a) * facing;
    // 投影强度超过 1 时影子比环境光还暗
    let deep = 1.0 - max(s.ambient.a - 1.0, 0.0) * (1.0 - vis) * 0.5;
    var shade = lit / base * deep;
    // 天空：最远的那一片不受这盏灯
    let k = s.sun.a * keep_lit(d);
    shade = mix(vec3<f32>(1.0), shade, k);
    // a：结果里灯直接照来的那部分占多少（亮度）。人物挡住灯时减掉的就是这部分（actor_shade）
    let share = k * luminance3(direct) / base * deep / max(luminance3(shade), 1e-3);
    return vec4<f32>(shade, share);
}

// 受这盏灯的程度：最远的那一片（天空）不受
fn keep_lit(d: f32) -> f32 {
    return smoothstep(0.03, 0.14, d);
}

fn luminance3(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

struct Paint {
    // 窗口上的矩形（设备像素）：x、y、宽、高
    rect: vec4<f32>,
    // 用受光图的哪一块（铺满裁掉的部分）：左上 u、v，右下 u、v
    uv: vec4<f32>,
    viewport: vec2<f32>,
    opacity: f32,
    radius: f32,
    // x 前面站着的人物投到这块背景上的影子（0..1，0 为不算）
    actors: vec4<f32>,
}

@group(0) @binding(3) var<uniform> paint: Paint;
@group(0) @binding(4) var shade_t: texture_2d<f32>;
// 人物这一帧盖住的地方（lamp.rs 的覆盖图）：半个窗口大，带 mipmap
@group(0) @binding(6) var actor_t: texture_2d<f32>;

// 人物站在浮雕的多高（深度，1 最近）：最前面。脚下（图底边那一片最近的地面）影子贴着人物，越往后的墙、树影子离人物越远
const STAND: f32 = 1.0;
// 灯的大小：影子离人物每远一个单位（图的高），边缘虚掉多宽（半宽，图的高）。和受光图的投影一样柔
const SOFT: f32 = 0.06;

// 窗口上 w 处（设备像素）、半径 r（设备像素）以内人物盖住了多少：按半径取覆盖图的那一级，四个点错开取，块状的边就没了
fn actor_cover(w: vec2<f32>, r: f32) -> f32 {
    let size = vec2<f32>(textureDimensions(actor_t));
    let uv = w / paint.viewport;
    // 半分辨率：第 L 级的一格是 2^(L+1) 个窗口像素，一格宽对着直径 2r
    let lod = log2(max(r, 1.0)) - 1.0;
    let o = r * 0.5 / paint.viewport;
    return (textureSampleLevel(actor_t, lin, uv + vec2<f32>(o.x, o.y * 0.3), lod).r + textureSampleLevel(actor_t, lin, uv - vec2<f32>(o.x, o.y * 0.3), lod).r
        + textureSampleLevel(actor_t, lin, uv + vec2<f32>(-o.x * 0.3, o.y), lod).r + textureSampleLevel(actor_t, lin, uv + vec2<f32>(o.x * 0.3, -o.y), lod).r) * 0.25;
}

// 人物投到背景上的影子（受光图的倍数）。人物当作浮雕最前面（STAND）那一层，背景上这一点（uv 处，深度 d，窗口上 w）离它 gap 高：
// - 灯：朝灯走到人物那么高要走 gap·|l.xy|/l.z，那里盖着人物就照不到灯，离得越远影子越虚（灯有大小）。减掉的是受光图里灯直接照来的那部分（a）；
// - 补光：人物挡住了这一点头顶（朝着看的人那一侧）的一片。平面上高 gap 处的遮挡对这一点的余弦加权立体角：半径 gap 以内占五成，
//   gap 到 2gap 占三成，再往外两成，按三个半径的平均覆盖加权。墙前一米站着人，人身后一圈墙就是暗一点的
fn actor_shade(uv: vec2<f32>, w: vec2<f32>, total: f32, share: f32) -> f32 {
    let d = depth_at(uv);
    let relief = s.light.w;
    let gap = max(STAND - d, 0.0) * relief;
    // 一个图的高是多少窗口像素
    let px = paint.rect.w / max(paint.uv.w - paint.uv.y, 1e-4);
    let l = s.light.xyz;
    let lxy = length(l.xy);
    var lamp = 0.0;
    if (l.z > 1e-3) {
        let t = gap * lxy / l.z;
        let dir = select(vec2<f32>(0.0), l.xy / max(lxy, 1e-4), lxy > 1e-4);
        lamp = actor_cover(w + dir * t * px, (t * SOFT + 0.002) * px);
    }
    let h = max(gap * px, 1.0);
    let fill = actor_cover(w, h) * 0.5 + actor_cover(w, h * 2.0) * 0.3 + actor_cover(w, h * 4.0) * 0.2;
    // 补光在结果里占多少：受光图按这盏灯打光的那部分里，补光对正对着看的平面的比例
    let a = s.size.w;
    let facing = saturate((s.light.z + WRAP) / (1.0 + WRAP));
    let fill_share = s.sun.a * keep_lit(d) * a / (a + (1.0 - a) * facing) / max(total, 1e-3);
    let k = min(s.ambient.a, 1.0) * paint.actors.x;
    return max(1.0 - (share * lamp + fill_share * fill) * k, 0.0);
}

@vertex
fn vs_paint(@builtin(vertex_index) i: u32) -> V {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    let p = paint.rect.xy + unit * paint.rect.zw;
    var o: V;
    o.pos = vec4<f32>(p / paint.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    o.uv = mix(paint.uv.xy, paint.uv.zw, unit);
    o.local = (unit - 0.5) * paint.rect.zw;
    return o;
}

// 混合是 dst × src × 2：输出 0.5 不变，0 全黑，1 亮一倍
@fragment
fn fs_paint(v: V) -> @location(0) vec4<f32> {
    let t = textureSampleLevel(shade_t, lin, v.uv, 0.0);
    var shade = clamp(t.rgb, vec3<f32>(0.0), vec3<f32>(2.0));
    if (paint.actors.x > 0.0) {
        // 窗口上的位置按显示框算（画进离屏的一层时片元坐标不是窗口的），和人物的覆盖图同一套坐标
        shade *= actor_shade(v.uv, paint.rect.xy + paint.rect.zw * 0.5 + v.local, luminance3(t.rgb), t.a);
    }
    let r = min(paint.radius, min(paint.rect.z, paint.rect.w) * 0.5);
    let q = abs(v.local) - paint.rect.zw * 0.5 + r;
    let sd = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    let k = paint.opacity * (1.0 - smoothstep(-0.5, 0.5, sd));
    return vec4<f32>(mix(vec3<f32>(0.5), shade * 0.5, k), 1.0);
}
