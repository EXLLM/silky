// 光学玻璃的光照烘焙（接在 optic_common.wgsl 后面，计算着色器）：布光里每一个方向（主光源一个、柔光箱一个、穹顶按天顶角分环的十几个），
// 在玻璃上方一张平面上按网格发出平行光线，穿过同一块实体（与视线同一个 trace_inside），落到画面上，再按落点把能量“溅”到光照图里：
// - bake_trace：每条光线一个线程，走一遍（主光源四段各按自己的折射率走，按真实的阿贝数、不放大；柔光箱、穹顶按中间的折射率走一次），记下落点与透过的权重；
// - bake_splat：每条光线按它与相邻光线落点之差求出这一小块光被拉伸、压缩成什么样（雅可比 J），
//   核取高斯：协方差 = σ_g²·h²·J·Jᵀ（网格本身，σ_g = 0.65 时规则网格上的高斯加起来与 1 差万分之五）+ 半影² + 半个纹素²。
//   光聚到一点（J 退化）时核收到半影那么宽，不会无穷亮；相邻光线走了不同的支（一条折回来、一条透出去）时那一边取另一侧的差。
//   核按离散的和归一（连同落在图外的那部分），每条光线放下的能量正好是它带的那些；
//   定点数累加（atomicAdd，每 1 记 65536）：与先后顺序无关，同一块形状两次烘焙逐位相同，不受半精度混合的舍入影响；
// - bake_resolve：累加的定点数换回浮点写进两张图。没有玻璃挡着的地方每盏灯都正好是 1。
// 所有方向一次调度（每个线程按 global_invocation_id 找到自己是第几个方向的第几条光线）：一个方向一次调度的话，
// 每次只有几十组线程、显卡大半空着，却要等最慢的那条光线走完才能开始下一个方向，三十个方向串起来十几毫秒

struct BakeDir {
    // 光线前进的方向（朝下，单位长）；w 为这一方向占这盏灯的份额
    dir: vec4<f32>,
    // 发射网格：左上角（逻辑像素）、间距 h、发射平面的高度
    grid: vec4<f32>,
    // 网格的格数 nx、ny；写到哪（0 细图四段、1 粗图 r、2 粗图 g）；走几段（4 或 1）
    dims: vec4<u32>,
    // 半影（σ，逻辑像素）、细图一格、粗图一格（逻辑像素）、未用
    blur: vec4<f32>,
    // 细图、粗图的格数（宽、高）
    maps: vec4<u32>,
    // 两张图左上角的窗口坐标（逻辑像素），未用 ×2
    origin: vec4<f32>,
    // 这个方向的光线在 rays 里从第几条起，未用 ×3
    base: vec4<u32>,
}

// 这一次调度管哪几个方向：从 dirs[first] 起 count 个，每个方向最多几条光线
struct BakeRange {
    first: u32,
    count: u32,
    most: u32,
    unused: u32,
}

// 四段的落点按两个 vec4 存（xy 一段、zw 一段）：数组按变量下标取会被放进显存里的本地内存，
// 每次调度驱动都要另外配一遍，三十个方向就是三毫秒
struct RayOut {
    land01: vec4<f32>,
    land23: vec4<f32>,
    w: vec4<f32>,
}

fn land_of(r: RayOut, b: i32) -> vec2<f32> {
    let pair = select(r.land01, r.land23, b >= 2);
    return select(pair.xy, pair.zw, (b & 1) == 1);
}

@group(0) @binding(1) var<storage, read> dirs: array<BakeDir>;
@group(0) @binding(7) var<uniform> range: BakeRange;
// 这个线程所在的方向（入口处从 dirs 里取出来）
var<private> bake: BakeDir;
@group(0) @binding(2) var<storage, read_write> rays: array<RayOut>;
@group(0) @binding(3) var<storage, read_write> acc_fine: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> acc_coarse: array<atomic<u32>>;
@group(0) @binding(5) var fine_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var coarse_out: texture_storage_2d<rgba16float, write>;

// 定点数：每 1 记多少
const FIXED: f32 = 65536.0;
// 网格本身的核宽（按间距 h 计）
const SIGMA_GRID: f32 = 0.65;
// 核最多伸出几格
const REACH_FINE: i32 = 10;
const REACH_COARSE: i32 = 10;

// q 在不在玻璃里（底面以下那层空气不算）
fn in_solid(q: vec3<f32>) -> bool {
    if (q.z <= gap()) {
        return false;
    }
    let lite = scene_lite(q.xy);
    if (lite.x >= 0.0) {
        return false;
    }
    let b = bevel_at(lite);
    return q.z < gap() + u.look.x * lite.y * (u.optics.z + b * profile_height(-lite.x / b));
}

// 一条从玻璃上方 o 沿 d 往下走的光线（折射率 eta）：落到画面上的地方（xy）、透过的权重（z，0 为没落下来）、碰没碰到玻璃（w）
fn light_land(o0: vec3<f32>, d: vec3<f32>, eta: f32) -> vec4<f32> {
    let h = length(d.xy);
    var o = o0;
    var prev = o0;
    var hit = false;
    for (var k = 0; k < 200; k += 1) {
        let lite = scene_lite(o.xy);
        // 倒角上方：按离顶面还差多高走六成（倒角往里是往上斜的，会早一点碰到；进了玻璃再二分），至少半个像素
        var step = 0.5;
        if (lite.x > 0.0) {
            // 玻璃外面：水平走过 lite.x 之前碰不到它
            let floor_at = o.z / -d.z;
            let clear = select(1e9, lite.x / h, h > 1e-6);
            if (clear >= floor_at) {
                return vec4<f32>(land(o, d), 1.0, 0.0);
            }
            step = max(clear, 1.0);
        } else {
            let b = bevel_at(lite);
            let t = -lite.x;
            let zt = gap() + u.look.x * lite.y * (u.optics.z + b * profile_height(t / b));
            if (t >= b) {
                // 平的地方：直接走到顶面那一层，或走出平的那块为止
                let to_top = (o.z - zt) / -d.z;
                let to_edge = select(1e9, (t - b) / h, h > 1e-6);
                step = max(min(to_top, to_edge), 0.5);
            } else {
                step = max(0.6 * (o.z - zt) / -d.z, 0.5);
            }
        }
        if (o.z <= 0.0) {
            return vec4<f32>(o.xy, 1.0, 0.0);
        }
        prev = o;
        o = o + d * step;
        if (in_solid(o)) {
            hit = true;
            break;
        }
        if (o.z <= 0.0) {
            return vec4<f32>(land(prev, d), 1.0, 0.0);
        }
    }
    if (!hit) {
        return vec4<f32>(land(o, d), 1.0, 0.0);
    }
    // 二分出进玻璃的那一点
    var lo = prev;
    var hi = o;
    for (var j = 0; j < 12; j += 1) {
        let mid = 0.5 * (lo + hi);
        if (in_solid(mid)) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let at = scene_lite(lo.xy);
    let wall = at.x > -0.05 && lo.z < gap() + walls_at(at) + 0.05;
    var n: vec3<f32>;
    if (wall) {
        n = wall_normal(hi.xy);
    } else {
        n = top_normal(hi.xy);
    }
    let ci = -dot(d, n);
    if (ci <= 0.0) {
        return vec4<f32>(hi.xy, 0.0, 1.0);
    }
    // 透进顶面的那一支已经偏振了，带着它在玻璃里走：出来时的强度连进来这一面一起算
    let into = pol_at(unpolarized(d, 1.0), d, n, eta, false);
    let ex = trace_inside(hi, bend_dir(d, n, eta), eta, true, into);
    if (ex.kind == OUT_TOP || ex.kind == LOST || ex.d.z >= 0.0) {
        return vec4<f32>(ex.o.xy, 0.0, 1.0);
    }
    return vec4<f32>(land(ex.o, ex.d), ex.w, 1.0);
}

// 一个线程一条光线：id.x 是这个方向里的第几条，id.y 是这次调度里的第几个方向
@compute @workgroup_size(64, 1, 1)
fn bake_trace(@builtin(global_invocation_id) id: vec3<u32>) {
    bake = dirs[range.first + id.y];
    let n = bake.dims.x * bake.dims.y;
    if (id.y >= range.count || id.x >= n) {
        return;
    }
    let cell = vec2<u32>(id.x % bake.dims.x, id.x / bake.dims.x);
    let o = vec3<f32>(bake.grid.xy + (vec2<f32>(cell) + 0.5) * bake.grid.z, bake.grid.w);
    let d = bake.dir.xyz;
    var r: RayOut;
    if (bake.dims.w <= 1u) {
        let l = light_land(o, d, index_with(0.5, 1.0));
        r.land01 = vec4<f32>(l.xy, l.xy);
        r.land23 = r.land01;
        r.w = vec4<f32>(l.z, 0.0, 0.0, 0.0);
    } else {
        // 没碰到玻璃的光线四段都一样，只走一次
        let l0 = light_land(o, d, index_with(band_mid(0), 1.0));
        var l1 = l0;
        var l2 = l0;
        var l3 = l0;
        if (l0.w > 0.5) {
            l1 = light_land(o, d, index_with(band_mid(1), 1.0));
            l2 = light_land(o, d, index_with(band_mid(2), 1.0));
            l3 = light_land(o, d, index_with(band_mid(3), 1.0));
        }
        r.land01 = vec4<f32>(l0.xy, l1.xy);
        r.land23 = vec4<f32>(l2.xy, l3.xy);
        r.w = vec4<f32>(l0.z, l1.z, l2.z, l3.z);
    }
    rays[bake.base.x + id.x] = r;
}

// 第 (i, j) 条光线第 b 段的落点之差（朝 +step 方向），取前后两侧里短的那个（另一侧是另一支时差得很远）
fn spacing(i: i32, j: i32, b: i32, di: i32, dj: i32, here: vec2<f32>) -> vec2<f32> {
    let nx = i32(bake.dims.x);
    let ny = i32(bake.dims.y);
    var best = vec2<f32>(0.0);
    var found = false;
    let fi = i + di;
    let fj = j + dj;
    if (fi < nx && fj < ny) {
        let r = rays[bake.base.x + u32(fj * nx + fi)];
        if (r.w[b] > 0.0) {
            best = land_of(r, b) - here;
            found = true;
        }
    }
    let bi = i - di;
    let bj = j - dj;
    if (bi >= 0 && bj >= 0) {
        let r = rays[bake.base.x + u32(bj * nx + bi)];
        if (r.w[b] > 0.0) {
            let back = here - land_of(r, b);
            if (!found || dot(back, back) < dot(best, best)) {
                best = back;
                found = true;
            }
        }
    }
    if (!found) {
        return vec2<f32>(f32(di), f32(dj)) * bake.grid.z;
    }
    return best;
}

@compute @workgroup_size(64, 1, 1)
fn bake_splat(@builtin(global_invocation_id) id: vec3<u32>) {
    bake = dirs[range.first + id.y];
    let n = bake.dims.x * bake.dims.y;
    if (id.y >= range.count || id.x >= n) {
        return;
    }
    let i = i32(id.x % bake.dims.x);
    let j = i32(id.x / bake.dims.x);
    let r = rays[bake.base.x + id.x];
    let h = bake.grid.z;
    let fine = bake.dims.z == 0u;
    let tau = select(bake.blur.z, bake.blur.y, fine);
    let size = select(vec2<i32>(bake.maps.zw), vec2<i32>(bake.maps.xy), fine);
    let origin = select(bake.origin.zw, bake.origin.xy, fine);
    let reach = select(REACH_COARSE, REACH_FINE, fine);
    let bands = i32(bake.dims.w);
    for (var b = 0; b < 4; b += 1) {
        if (b >= bands) {
            break;
        }
        let w = r.w[b];
        if (w <= 0.0) {
            continue;
        }
        let y = land_of(r, b);
        let ja = spacing(i, j, b, 1, 0, y);
        let jb = spacing(i, j, b, 0, 1, y);
        // 协方差（逻辑像素²）：J·Jᵀ·σ_g²（J 的两列是 ja/h、jb/h，乘 h² 正好约掉）+ 半影² + 半个纹素²
        let iso = bake.blur.x * bake.blur.x + 0.25 * tau * tau;
        let sxx = SIGMA_GRID * SIGMA_GRID * (ja.x * ja.x + jb.x * jb.x) + iso;
        let syy = SIGMA_GRID * SIGMA_GRID * (ja.y * ja.y + jb.y * jb.y) + iso;
        let sxy = SIGMA_GRID * SIGMA_GRID * (ja.x * ja.y + jb.x * jb.y);
        // 换到纹素单位
        let a = sxx / (tau * tau);
        let c = syy / (tau * tau);
        let bb = sxy / (tau * tau);
        let det = max(a * c - bb * bb, 1e-6);
        let ia = c / det;
        let ic = a / det;
        let ib = -bb / det;
        let big = 0.5 * (a + c) + sqrt(0.25 * (a - c) * (a - c) + bb * bb);
        let rad = min(i32(ceil(3.0 * sqrt(big))), reach);
        let center = (y - origin) / tau - 0.5;
        let lo = vec2<i32>(floor(center)) - vec2<i32>(rad);
        let n = 2 * rad + 2;
        var total = 0.0;
        for (var ty = 0; ty < n; ty += 1) {
            for (var tx = 0; tx < n; tx += 1) {
                let v = vec2<f32>(lo + vec2<i32>(tx, ty)) - center;
                total += exp(-0.5 * (ia * v.x * v.x + 2.0 * ib * v.x * v.y + ic * v.y * v.y));
            }
        }
        if (total <= 0.0) {
            continue;
        }
        // 这条光线放下的能量（按没有玻璃时每格为 1 的单位）：份额 × 权重 × 网格的一格面积 / 纹素面积
        let energy = bake.dir.w * w * h * h / (tau * tau) / total;
        for (var ty = 0; ty < n; ty += 1) {
            for (var tx = 0; tx < n; tx += 1) {
                let t = lo + vec2<i32>(tx, ty);
                if (any(t < vec2<i32>(0)) || any(t >= size)) {
                    continue;
                }
                let v = vec2<f32>(t) - center;
                let g = exp(-0.5 * (ia * v.x * v.x + 2.0 * ib * v.x * v.y + ic * v.y * v.y));
                let add = u32(round(energy * g * FIXED));
                if (add == 0u) {
                    continue;
                }
                if (fine) {
                    atomicAdd(&acc_fine[u32(t.y * size.x + t.x) * 4u + u32(b)], add);
                } else {
                    atomicAdd(&acc_coarse[u32(t.y * size.x + t.x) * 2u + bake.dims.z - 1u], add);
                }
            }
        }
    }
}

@compute @workgroup_size(8, 8)
fn bake_resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    bake = dirs[0];
    if (id.x < bake.maps.x && id.y < bake.maps.y) {
        let k = (id.y * bake.maps.x + id.x) * 4u;
        let v = vec4<f32>(f32(atomicLoad(&acc_fine[k])), f32(atomicLoad(&acc_fine[k + 1u])), f32(atomicLoad(&acc_fine[k + 2u])), f32(atomicLoad(&acc_fine[k + 3u])));
        textureStore(fine_out, vec2<i32>(id.xy), v / FIXED);
    }
    if (id.x < bake.maps.z && id.y < bake.maps.w) {
        let k = (id.y * bake.maps.z + id.x) * 2u;
        textureStore(coarse_out, vec2<i32>(id.xy), vec4<f32>(f32(atomicLoad(&acc_coarse[k])), f32(atomicLoad(&acc_coarse[k + 1u])), 0.0, 1.0) / vec4<f32>(FIXED, FIXED, 1.0, 1.0));
    }
}
