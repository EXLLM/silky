// —— 哪里有水：各块玻璃的圆角矩形画进格子（格子中心在形状里面、离边至少半格才算） ——
//
// 每格记下属于第几池（池号 + 1，0 是墙）与所在那块玻璃的半宽（格，窄处的拖拽按它算，见 surface.wgsl），分两层（见 surface.rs 开头）：
// 底下那一层的玻璃写 b、a，同时把 r、g 清零（盖住了它底下的框）；叠在别的玻璃里的框只写 r、g（管线的写掩码），底下那一层照旧。
// 按给的顺序画、不混合，叠在一起时后画的那块占着重叠的地方

struct Grid {
    // 网格尺寸（格）、每格多少设备像素
    size: vec2<f32>,
    cell: f32,
    pad: f32,
}

@group(0) @binding(0) var<uniform> grid: Grid;

struct ShapeIn {
    // 设备像素：x、y、宽、高
    @location(0) rect: vec4<f32>,
    // 圆角半径（设备像素）
    @location(1) radius: f32,
    // 第几池
    @location(2) pool: u32,
}

struct ShapeOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) rect: vec4<f32>,
    @location(1) @interpolate(flat) radius: f32,
    @location(2) @interpolate(flat) pool: u32,
}

@vertex
fn vs_shape(@builtin(vertex_index) i: u32, shape: ShapeIn) -> ShapeOut {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    // 包围盒往外多铺一格，格子中心刚好在边上的也走到片元里去判
    let lo = shape.rect.xy / grid.cell - vec2<f32>(1.0);
    let hi = (shape.rect.xy + shape.rect.zw) / grid.cell + vec2<f32>(1.0);
    let q = mix(lo, hi, unit);
    var out: ShapeOut;
    out.pos = vec4<f32>(q / grid.size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.rect = shape.rect;
    out.radius = shape.radius;
    out.pool = shape.pool;
    return out;
}

fn sd_box(p: vec2<f32>, b: vec2<f32>, r0: f32) -> f32 {
    let r = min(r0, min(b.x, b.y));
    let q = abs(p) - b + r;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn inside_shape(v: ShapeOut) -> bool {
    let x = v.pos.xy * grid.cell;
    let half = v.rect.zw * 0.5;
    return sd_box(x - (v.rect.xy + half), half, v.radius) <= -0.5 * grid.cell;
}

// 底下那一层的玻璃：写 b、a，r、g 清零
@fragment
fn fs_shape(v: ShapeOut) -> @location(0) vec4<f32> {
    if (!inside_shape(v)) {
        discard;
    }
    return vec4<f32>(0.0, 0.0, f32(v.pool) + 1.0, 0.5 * min(v.rect.z, v.rect.w) / grid.cell);
}

// 叠在别的玻璃里的框：只写 r、g
@fragment
fn fs_nested(v: ShapeOut) -> @location(0) vec4<f32> {
    if (!inside_shape(v)) {
        discard;
    }
    return vec4<f32>(f32(v.pool) + 1.0, 0.5 * min(v.rect.z, v.rect.w) / grid.cell, 0.0, 0.0);
}
