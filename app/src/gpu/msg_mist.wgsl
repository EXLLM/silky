// 只模糊消息（见 msg_mist.rs）：比较消息画上去前后的画面，抠出消息这一层，模糊之后盖回没有消息的画面

struct Mist {
    // 目标矩形（设备像素）：x、y、宽、高
    rect: vec4<f32>,
    viewport: vec2<f32>,
    // 不透明度沿竖直方向的渐变（窗口的设备像素）：从 x 处的全透明缓到 y 处的全不透明
    fade: vec2<f32>,
    // 模糊结果用到的那块（归一化坐标）
    uv_max: vec2<f32>,
    opacity: f32,
    pad: f32,
}

@group(0) @binding(0) var<uniform> q: Mist;
// layer 里是画完消息的画面，merge 里是模糊过的消息层
@group(0) @binding(1) var t: texture_2d<f32>;
// 消息画上去之前的画面。纹素 (0, 0) 是这块的左上角
@group(0) @binding(2) var under: texture_2d<f32>;
@group(0) @binding(3) var s: sampler;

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
    o.uv = unit * q.uv_max;
    return o;
}

// 前后差这么多（gamma 编码的颜色）时算消息盖满了这个像素。差得更少的渐隐，差不到 EDGE_LOW 的就是背景：
// 半透明的对话框只要看得出来就算在消息里，颜色取画好的画面，里面已经有透出来的部分
const EDGE_LOW: f32 = 0.002;
const EDGE_HIGH: f32 = 0.03;

// 预乘 alpha 的消息层
@fragment
fn fs_layer(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy);
    let f = textureLoad(t, p, 0).rgb;
    let d = abs(f - textureLoad(under, p, 0).rgb);
    let a = smoothstep(EDGE_LOW, EDGE_HIGH, max(d.r, max(d.g, d.b)));
    return vec4<f32>(f * a, a);
}

@fragment
fn fs_merge(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy - q.rect.xy);
    let l = textureSampleLevel(t, s, v.uv, 0.0);
    let c = l.rgb + textureLoad(under, p, 0).rgb * (1.0 - l.a);
    let k = smoothstep(q.fade.x, q.fade.y, v.pos.y) * q.opacity;
    return vec4<f32>(c * k, k);
}
