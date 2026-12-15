
// 与 path.wgsl 一起编译。每个块共用一个 128 位掩码，完全在右侧的边
// 对块里所有像素贡献相同，提前加进 seed。Cell 在存储缓冲中按 32 字节对齐步进。
struct Cell {
    mask: vec4<u32>,
    seed: u32,
}

@group(0) @binding(2) var<storage, read> packed: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> bins: array<Cell>;
@group(0) @binding(4) var<storage, read_write> output_bins: array<Cell>;
@group(0) @binding(5) var<storage, read> jobs: array<vec4<u32>>;

// (x0, y0, dx/dy, y1) -> (行顶 x, 行底 x, 有方向的高度)
// 限制中间乘积，减少融合乘加与 CPU 分开乘、加造成的舍入差异。
fn piece(index: u32, y: f32) -> vec3<f32> {
    let p = bitcast<vec4<f32>>(packed[index]);
    let a = max(y, min(p.y, p.w));
    let b = min(y + 1.0, max(p.y, p.w));
    if b <= a { return vec3<f32>(0.0); }
    let x = vec2<f32>(p.x) + clamp(p.z * (vec2<f32>(a, b) - p.y), vec2<f32>(-1e30), vec2<f32>(1e30));
    return vec3<f32>(x, select(a - b, b - a, p.w > p.y));
}

// info = (边起点, 边数, 每行块数, 分段数)，span = (首行, 块数, 掩码起点, 0)
@compute @workgroup_size(64)
fn build_bins(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let job = jobs[group.x];
    let info = packed[job.x];
    let span = packed[job.x + 1u + job.z];
    let id = job.y + lane;
    if id >= span.y { return; }
    let row = f32(span.x + id / info.z);
    let left = f32((id % info.z) * 16u);
    let base = job.z * 128u;
    var mask = vec4<u32>(0u);
    var seed = 0u;
    for (var i = 0u; i < min(128u, info.y - base); i++) {
        let e = piece(info.x + base + i, row);
        if min(e.x, e.y) >= left + 16.0 {
            seed += fixed_area(e.z);
        } else if max(e.x, e.y) > left {
            mask[i >> 5u] |= 1u << (i & 31u);
        }
    }
    output_bins[span.z + id] = Cell(mask, seed);
}

fn contribution(index: u32, local: vec2<f32>) -> u32 {
    let e = piece(index, local.y);
    return fixed_area(e.z * ramp_mean(e.x - local.x, e.y - local.x));
}

@fragment
fn fs_segments(v: V) -> @location(0) vec4<f32> {
    let local = clamp(floor(v.pos.xy) - v.rect.xy, vec2<f32>(0.0), v.rect.zw - vec2<f32>(1.0));
    let info = packed[v.head];
    var sum = 0u;
    if info.w == 0u {
        for (var i = 0u; i < min(info.y, MAX_ROW_EDGES); i++) {
            sum += contribution(info.x + i, local);
        }
        return coverage(sum);
    }
    for (var part = 0u; part < min(info.w, 32u); part++) {
        let span = packed[v.head + 1u + part];
        let row = u32(local.y);
        if row < span.x { continue; }
        let offset = (row - span.x) * info.z + u32(local.x) / 16u;
        if offset >= span.y { continue; }
        let bin = bins[span.z + offset];
        sum += bin.seed;
        for (var j = 0u; j < 4u; j++) {
            var bits = bin.mask[j];
            while bits != 0u {
                let idx = j * 32u + firstTrailingBit(bits);
                sum += contribution(info.x + part * 128u + idx, local);
                bits &= bits - 1u;
            }
        }
    }
    return coverage(sum);
}
