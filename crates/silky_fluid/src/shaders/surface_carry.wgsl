// —— 跟着页面滚动的玻璃把自己的水带走（见 surface.rs 的 Surface::carry）——
//
// 网格钉在窗口上，玻璃滚过去时水要跟着玻璃走：格子落在某块挪过的玻璃里，就从它挪动之前的地方取水
// （Catmull-Rom 插值：每帧挪的多半是零点几格，双线性每帧都把细浪抹平一点，几帧就糊了）。
// 玻璃挪走后空出来的地方清零，免得别的玻璃以后滚到这里时读到一片停住的旧浪。
// 只动这块玻璃自己的格子（知道池号时，见 surface.rs 的 Mover::pools）：它从别的玻璃底下滑过时（切换对话时旧页的消息框
// 从抽屉底下滑走、消息从输入框底下滚过），盖在上面的那块的格子归那块，水不跟着走、也不清掉。以前整个矩形一律带走、清零，
// 抽屉里正荡着的涟漪被滑过的消息框一下子抹平、换成挪过来的一片，看上去就是水波一闪、没了

struct Carry {
    // 网格尺寸（格）、挪动的玻璃有几块
    size: vec2<f32>,
    count: f32,
    // 带的是哪一层：0 底下那一层（格子归谁看 mask 的 b），1 叠在别的玻璃里的框（看 r）
    layer: f32,
    // 此刻的位置（格）：x、y、宽、高
    rects: array<vec4<f32>, 32>,
    // 从上一步到现在挪了多少（格）：x、y；此刻的池号 + 1、挪动之前的池号 + 1（0 为不知道：不看格子归谁）
    shifts: array<vec4<f32>, 32>,
}

@group(0) @binding(0) var<uniform> c: Carry;
@group(0) @binding(1) var state: texture_2d<f32>;
// 这一帧的墙（已按这一帧的玻璃画好）：格子此刻归第几池
@group(0) @binding(2) var mask: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// 网格外面没有水
fn ld(q: vec2<i32>) -> vec4<f32> {
    if (any(q < vec2<i32>(0)) || any(q >= vec2<i32>(c.size))) {
        return vec4<f32>(0.0);
    }
    return textureLoad(state, q, 0);
}

fn catmull(t: f32) -> vec4<f32> {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4<f32>(
        0.5 * (-t3 + 2.0 * t2 - t),
        0.5 * (3.0 * t3 - 5.0 * t2 + 2.0),
        0.5 * (-3.0 * t3 + 4.0 * t2 + t),
        0.5 * (t3 - t2),
    );
}

// 在 x（格，格子中心在 i + 0.5）处取一份水。4×4 的格子里只拿与 x 所在那一格同一池的（a 为池号 + 1），
// 墙、隔壁那池的格子按 x 所在那一格补上（与 glass.wgsl 读水面的 water_at 同理）：直接插值的话，池壁边的水每挪一帧
// 都掺进墙里的 0，贴着池壁削出一道坎；水面整片倾着（晃动，见 surface.wgsl 的 tilt_at）时池壁边正是浪最高的地方，
// 一帧一道坎，色散把它们散成满池竖着的条纹
fn sample(x: vec2<f32>) -> vec4<f32> {
    let g = x - vec2<f32>(0.5);
    let i = vec2<i32>(floor(g));
    let f = g - floor(g);
    let wx = catmull(f.x);
    let wy = catmull(f.y);
    let home = ld(vec2<i32>(floor(x)));
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < 4; j += 1) {
        var row = vec4<f32>(0.0);
        for (var k = 0; k < 4; k += 1) {
            let t = ld(i + vec2<i32>(k - 1, j - 1));
            row += wx[k] * select(home, t, t.a == home.a);
        }
        acc += wy[j] * row;
    }
    return acc;
}

fn within(x: vec2<f32>, r: vec4<f32>) -> bool {
    return all(x >= r.xy) && all(x < r.xy + r.zw);
}

// 格子此刻在这一层归第几池（池号 + 1，墙为 0）
fn owner(p: vec2<i32>) -> f32 {
    let m = textureLoad(mask, p, 0);
    return select(m.b, m.r, c.layer > 0.5);
}

@fragment
fn fs_carry(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let x = vec2<f32>(p) + vec2<f32>(0.5);
    let n = i32(c.count);
    let here = owner(p);
    for (var k = 0; k < n; k += 1) {
        let m = c.shifts[k];
        // 这一格此刻归盖在上面的别的玻璃：不归这块管
        if (within(x, c.rects[k]) && (m.z < 0.5 || here == m.z)) {
            // 池号不插值：取挪动之前那一格的。挪动之前在网格（窗口）外面的（抽屉从窗口外滑进来），按网格边上那一格补：
            // 读成 0 的话，水面倾着时每帧从窗口边灌进来一条平的水，一帧一道坎
            let src = clamp(x - m.xy, vec2<f32>(0.5), c.size - vec2<f32>(0.5));
            let home = ld(vec2<i32>(floor(src)));
            // 挪动之前那一格归别的玻璃（这块那时被它盖着）：这块在那里没有水
            if (m.w > 0.5 && home.a != m.w) {
                return vec4<f32>(0.0, 0.0, 0.0, here);
            }
            return vec4<f32>(sample(src).rgb, home.a);
        }
    }
    let old = ld(p);
    for (var k = 0; k < n; k += 1) {
        let r = c.rects[k];
        let m = c.shifts[k];
        // 原处的水是这块玻璃的才清：归盖在上面那块的照旧
        if (within(x, vec4<f32>(r.xy - m.xy, r.zw)) && (m.w < 0.5 || old.a == m.w)) {
            return vec4<f32>(0.0);
        }
    }
    return old;
}
