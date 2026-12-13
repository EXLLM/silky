// —— 路径光栅化：每个像素按边界精确积分被盖住的面积，写进路径贴图的 r（见 path.rs） ——
//
// 区域的边界是一圈有向线段，环绕数在里面是 ±1、外面是 0。像素方格 [x0, x0+1]×[y0, y0+1] 里环绕数的积分
// 等于每条边在这一行里的那一段 ∫ clamp(x(y) − x0, 0, 1) dy 乘上它的方向之和（只有边右边的点被这条边计入环绕数）。
// x(y) 是线性的，积分是闭式：clamp 的平均值乘这一段的高度，见 ramp_mean。环绕数只取 0、±1，积分就是面积，没有近似。
//
// CPU 已经把每条边按贴图块里的像素行切开（renderer/mod.rs 的 prepare_paths）：
// 每一块先是逐行的表头 (这一行的第一条边, 条数)，各行的边是 (这一行顶上的 x, 底下的 x, 带方向的高度, 0)（块内坐标，f32 的位）

struct PathGlobals {
    size: vec2<f32>,
    pad: vec2<f32>,
}

@group(0) @binding(0) var<uniform> pg: PathGlobals;
@group(0) @binding(1) var data: texture_2d<u32>;

// 数据贴图的宽度（与 mod.rs 的 PATH_DATA_WIDTH 一致）
const DATA_WIDTH: u32 = 2048u;
// 一行最多读这么多条边：数据出了错也不会让显卡卡在循环里（一个图标的一行几十条）
const MAX_ROW_EDGES: u32 = 4096u;

struct Tile {
    @location(0) rect: vec4<f32>,
    @location(1) head: u32,
}

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) rect: vec4<f32>,
    @location(1) @interpolate(flat) head: u32,
}

@vertex
fn vs_path(@builtin(vertex_index) vid: u32, t: Tile) -> V {
    let unit = vec2<f32>(f32(vid & 1u), f32((vid >> 1u) & 1u));
    let p = t.rect.xy + unit * t.rect.zw;
    var out: V;
    out.pos = vec4<f32>(p / pg.size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.rect = t.rect;
    out.head = t.head;
    return out;
}

fn fetch(i: u32) -> vec4<u32> {
    return textureLoad(data, vec2<i32>(i32(i % DATA_WIDTH), i32(i / DATA_WIDTH)), 0);
}

// clamp(u, 0, 1) 在 u 从 a 线性走到 b 这一段上的平均值。各项都是 O(1) 的量，没有大数相减；
// 几乎竖直的边（|b − a| 很小）取中点的值，误差不超过 1e-4
fn ramp_mean(a: f32, b: f32) -> f32 {
    let lo = min(a, b);
    let hi = max(a, b);
    if (hi <= 0.0) {
        return 0.0;
    }
    if (lo >= 1.0) {
        return 1.0;
    }
    let w = hi - lo;
    if (w < 1e-4) {
        return saturate(0.5 * (lo + hi));
    }
    let s = max(lo, 0.0);
    let e = min(hi, 1.0);
    return (0.5 * ((e - s) * (e + s)) + max(hi - max(lo, 1.0), 0.0)) / w;
}

@fragment
fn fs_path(v: V) -> @location(0) vec4<f32> {
    // 夹在块里：2×2 一组着色时块外的辅助像素也跑这段，越界的行号会把别处的边当成表头读，条数是个天文数字
    let local = clamp(floor(v.pos.xy) - v.rect.xy, vec2<f32>(0.0), v.rect.zw - vec2<f32>(1.0));
    let row = fetch(v.head + u32(local.y));
    var acc = 0.0;
    for (var k = 0u; k < min(row.y, MAX_ROW_EDGES); k++) {
        let e = bitcast<vec4<f32>>(fetch(row.x + k));
        acc += e.z * ramp_mean(e.x - local.x, e.y - local.x);
    }
    return vec4<f32>(min(abs(acc), 1.0));
}

// 定点项用无符号加法，按 2^32 取模。边界内部环绕数为 ±1，最终的有符号和
// 能放进 i32，即使中间同向的边很多也可以任意分组。最后统一舍入到 R8。
fn fixed_area(area: f32) -> u32 {
    return bitcast<u32>(i32(round(area * 8388608.0)));
}

fn coverage(sum: u32) -> vec4<f32> {
    let alpha = saturate(abs(f32(bitcast<i32>(sum))) / 8388608.0);
    return vec4<f32>(round(alpha * 255.0) / 255.0);
}

@fragment
fn fs_rows(v: V) -> @location(0) vec4<f32> {
    let local = clamp(floor(v.pos.xy) - v.rect.xy, vec2<f32>(0.0), v.rect.zw - vec2<f32>(1.0));
    let row = fetch(v.head + u32(local.y));
    var sum = 0u;
    for (var k = 0u; k < min(row.y, MAX_ROW_EDGES); k++) {
        let e = bitcast<vec4<f32>>(fetch(row.x + k));
        sum += fixed_area(e.z * ramp_mean(e.x - local.x, e.y - local.x));
    }
    return coverage(sum);
}
