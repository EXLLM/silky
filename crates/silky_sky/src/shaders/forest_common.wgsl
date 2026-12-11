// 森林各遍共用（见 forest.rs）：参数、太阳的影子图。长度一律是米，世界坐标与天空相同的朝向（y 朝上、z 朝前），原点在相机的家脚下

struct Forest {
    // 相机这一帧（投影抖动过亚像素）
    view_proj: mat4x4<f32>,
    // 它的逆：从深度还原世界坐标
    inv_view_proj: mat4x4<f32>,
    // 上一帧，不抖动：重投影
    prev_view_proj: mat4x4<f32>,
    // 世界 → 三级影子图的裁剪空间（近、中、远）
    shadow0: mat4x4<f32>,
    shadow1: mat4x4<f32>,
    shadow2: mat4x4<f32>,
    // xyz 相机位置，w 场景时钟（秒）
    camera: vec4<f32>,
    // xy 这一帧的抖动（NDC），z 历史能不能用（0/1），w 帧序号
    jitter: vec4<f32>,
    // xy 全分辨率，zw 雾的分辨率
    size: vec4<f32>,
    // 雾：x 地面的散射系数（1/米），y 标高（米），z 前向散射的 g，w 天光的倍数
    fog: vec4<f32>,
    // 影子图：xy 前两级的远端，z 最远一级的远端（沿视线方向的深度），w 影子图之外按多少比例受光
    cascade: vec4<f32>,
    // 三级影子图一个纹素多宽（米），w 影子图的边长（纹素）
    texel: vec4<f32>,
    // xyz 雾被风带走的距离，w 雾的浓淡起伏
    wind: vec4<f32>,
    // x 近裁剪面，y 雾走到多远为止，z 树梢的高度（再往上就全是阳光），w 太阳的光柱有多亮（倍数）
    clip: vec4<f32>,
    // x 露出来的天空亮多少倍（相机按逆光的林子曝光，天比物理值亮），y 影子里的暖色补光（被照亮的地面、雾反过来的光，占直射光的比例），
    // z 雾里的多次散射（浓雾整团都在发亮，影子里的雾也不是黑的；各向同性，占直射光的比例；这是贴地的，往上按高度减弱，见 fs_fog），w 雾里阳光的倍数（光柱的亮度）
    look: vec4<f32>,
    // 三级影子图各自沿阳光方向管多深（米），w 雾的受光体积的边长（格）
    span: vec4<f32>,
    // 三级影子图里一个点（NDC 的 xy、深度、1）在世界里多高：逆矩阵的 y 那一行。雾的受光体积按它烘（见 forest_post.wgsl 的 fs_bake）
    rise0: vec4<f32>,
    rise1: vec4<f32>,
    rise2: vec4<f32>,
}

@group(1) @binding(1) var<uniform> f: Forest;
@group(0) @binding(6) var noise_t: texture_2d<f32>;
@group(1) @binding(6) var shadow_t: texture_depth_2d_array;
@group(1) @binding(7) var shadow_s: sampler_comparison;

fn shadow_matrix(c: i32) -> mat4x4<f32> {
    // 不用 uniform 数组按下标取：有的驱动上发散的下标会很慢或者出错
    if (c == 0) {
        return f.shadow0;
    }
    if (c == 1) {
        return f.shadow1;
    }
    return f.shadow2;
}

// 沿视线方向的深度 → 第几级
fn cascade_of(depth: f32) -> i32 {
    return select(select(2, 1, depth < f.cascade.y), 0, depth < f.cascade.x);
}

// 太阳照到 p 的比例（0 全在影子里）。depth 为 p 沿视线方向的深度。soft 时取错开半个纹素的四个点，
// 每个点硬件再做 2×2 的比较、按位置插值，合起来相当于 3×3 的帐篷形滤波
fn sun_visibility(p: vec3<f32>, depth: f32, soft: bool) -> f32 {
    if (p.y > f.clip.z) {
        return 1.0;
    }
    if (depth > f.cascade.z) {
        return f.cascade.w;
    }
    let c = cascade_of(depth);
    let q = shadow_matrix(c) * vec4<f32>(p, 1.0);
    let s = vec3<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5, q.z);
    if (s.x < 0.0 || s.y < 0.0 || s.x > 1.0 || s.y > 1.0 || s.z > 1.0) {
        return f.cascade.w;
    }
    if (!soft) {
        return textureSampleCompareLevel(shadow_t, shadow_s, s.xy, c, s.z);
    }
    let t = 0.5 / f.texel.w;
    return (textureSampleCompareLevel(shadow_t, shadow_s, s.xy + vec2<f32>(-t, -t), c, s.z)
        + textureSampleCompareLevel(shadow_t, shadow_s, s.xy + vec2<f32>(t, -t), c, s.z)
        + textureSampleCompareLevel(shadow_t, shadow_s, s.xy + vec2<f32>(-t, t), c, s.z)
        + textureSampleCompareLevel(shadow_t, shadow_s, s.xy + vec2<f32>(t, t), c, s.z)) * 0.25;
}

// 太阳的视直径（正切）：半影宽 = 遮挡物到受光点的距离 × 它。0.53° 的光盘是 0.0093；晨雾里太阳周围一大圈都亮，光源比光盘大
const SUN_SPREAD: f32 = 0.0093;
// 找遮挡物的范围（米，半径）：半影最宽按它的两倍算（七十米外的树冠）
const BLOCKER_REACH: f32 = 0.45;

fn shadow_rise(c: i32) -> vec4<f32> {
    return select(select(f.rise2, f.rise1, c == 1), f.rise0, c == 0);
}

fn shadow_texel(c: i32) -> f32 {
    return select(select(f.texel.z, f.texel.y, c == 1), f.texel.x, c == 0);
}

fn shadow_span(c: i32) -> f32 {
    return select(select(f.span.z, f.span.y, c == 1), f.span.x, c == 0);
}

// 单位圆里的第 i 个点（共 n 个，按黄金角转着排，均匀铺满）
fn vogel(i: i32, n: i32, spin: f32) -> vec2<f32> {
    let r = sqrt((f32(i) + 0.5) / f32(n));
    let a = f32(i) * 2.3999632 + spin;
    return vec2<f32>(cos(a), sin(a)) * r;
}

// 人物用的遮挡搜索：对四个纹素分别做深度比较，再插值贡献。直接取整时，细枝刚跨过纹素就会让半影宽度突变。
fn filtered_blocker(pixel: vec2<f32>, depth: f32, c: i32, top: vec2<i32>, fade: f32) -> vec2<f32> {
    let at = pixel - 0.5;
    let base = vec2<i32>(floor(at));
    let sub = fract(at);
    var blocker = vec2<f32>(0.0);
    for (var j = 0; j < 2; j += 1) {
        for (var i = 0; i < 2; i += 1) {
            let p = clamp(base + vec2<i32>(i, j), vec2<i32>(0), top);
            let gap = max(depth - textureLoad(shadow_t, p, c, 0), 0.0);
            let xy = mix(1.0 - sub, sub, vec2<f32>(f32(i), f32(j)));
            let weight = xy.x * xy.y * smoothstep(0.0, fade, gap);
            blocker += vec2<f32>(weight, weight * gap);
        }
    }
    return blocker;
}

// 太阳照到 p 的比例，半影按遮挡物的远近变宽（PCSS）：先在周围找遮挡物、平均它们离 p 多远，再按那么宽的半影过滤。
// 几米外的树干投在路上的影子边是利的，四五十米外的树冠投下来糊成一片柔和的明暗（不是一块块清楚的碎斑）。
// spin 是每个像素每帧换的转角，时间上累积起来就是平滑的
fn sun_visibility_pcss(p: vec3<f32>, depth: f32, spin: f32, filter_blockers: bool) -> f32 {
    if (p.y > f.clip.z) {
        return 1.0;
    }
    if (depth > f.cascade.z) {
        return f.cascade.w;
    }
    let c = cascade_of(depth);
    let q = shadow_matrix(c) * vec4<f32>(p, 1.0);
    let s = vec3<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5, q.z);
    if (s.x < 0.0 || s.y < 0.0 || s.x > 1.0 || s.y > 1.0 || s.z > 1.0) {
        return f.cascade.w;
    }
    let size = f.texel.w;
    let texel = shadow_texel(c);
    let span = shadow_span(c);
    let top = vec2<i32>(i32(size) - 1);
    let reach = BLOCKER_REACH / (texel * size);
    var blockers = vec2<f32>(0.0);
    for (var i = 0; i < 8; i += 1) {
        let pixel = (s.xy + vogel(i, 8, spin) * reach) * size;
        if (filter_blockers) {
            blockers += filtered_blocker(pixel, s.z, c, top, texel / span);
        } else {
            let at = clamp(vec2<i32>(pixel), vec2<i32>(0), top);
            let gap = s.z - textureLoad(shadow_t, at, c, 0);
            if (gap > 0.0) {
                blockers += vec2<f32>(1.0, gap);
            }
        }
    }
    if (!filter_blockers && blockers.x == 0.0) {
        return 1.0;
    }
    // 搜索点全部漏过细枝时，人物仍在接收点附近做深度比较，半影半径平滑收回到一个纹素。
    let gap = blockers.y / max(blockers.x, 1.0) * span;
    let radius = max(gap * SUN_SPREAD * 0.5, texel) / (texel * size);
    var lit = 0.0;
    for (var i = 0; i < 12; i += 1) {
        lit += textureSampleCompareLevel(shadow_t, shadow_s, s.xy + vogel(i, 12, spin + 1.7) * radius, c, s.z);
    }
    return lit / 12.0;
}

// 每个像素一个、每帧换一套的噪声（interleaved gradient noise）：步进的起点错开，时间上累积起来就平滑了
fn ign(p: vec2<f32>, frame: f32) -> f32 {
    let q = p + 5.588238 * (frame % 64.0);
    return fract(52.9829189 * fract(dot(q, vec2<f32>(0.06711056, 0.00583715))));
}

// 树冠缺口的斑块多大（米，垂直于阳光的平面里）、从哪儿算缺口、不是缺口的地方漏多少。
// 照片里光柱一两米宽、二三十道，从太阳那儿扇形散开；斑块大了只有几道很宽的，缺口多了背景和光柱一样亮、没有反差。
// 原来 13 米：查影子图时随机错开半米，光柱边本来就糊，细了也看不出来；受光体积（fs_bake）把边做干净以后改成 8 米，一束束很细。
// 第九轮又回到 12 米、边放软（canopy_gaps 的 smoothstep 宽 0.12）：照片里的光柱是一道道宽而软的，8 米的是一把细线、亮的地方像放射状的星芒
const GAP_SCALE: f32 = 12.0;
const GAP_AT: f32 = 0.665;
const GAP_FLOOR: f32 = 0.02;

// 树冠层里的缺口（雾、树冠以下的枝叶用，见 forest_geo.wgsl 的 fs_tree）：沿着阳光方向投下去的一张斑块图，同一条光线上的点取到同一个值，就是一根根平行的光柱。
// 林子的树冠远不止画出来的这些（再往上、画面外还有好几层），斜射的阳光要穿过几十米的树冠才到得了雾里：
// 真正漏下来的只是零星几个缺口，光柱一道一道分得很开，中间的雾是暗的（照片里那样）。不加这一层，影子图里树冠之间的空当太多，
// 雾里到处都有光，叠起来是一整片亮纱。地面不乘它：路上那一大片阳光和树干的斜影要留着
fn canopy_gaps(p: vec3<f32>, side: vec3<f32>, lift: vec3<f32>, wider: f32) -> f32 {
    let q = vec2<f32>(dot(p, side), dot(p, lift));
    let a = textureSampleLevel(noise_t, wrapped, q / GAP_SCALE + vec2<f32>(0.37, 0.11), 0.0).r;
    let b = textureSampleLevel(noise_t, wrapped, q / (GAP_SCALE * 0.37) + vec2<f32>(0.71, 0.53), 0.0).r;
    let k = a * 0.7 + b * 0.3;
    let at = GAP_AT - wider;
    return mix(GAP_FLOOR, 1.0, smoothstep(at - 0.02, at + 0.1, k));
}

// 左边坡上的光斑（0..1，地面和坡上的草丛共用：草丛按它自己的位置取，和脚下的地面是同一片光斑）。
// 阳光是从路对面那片林子的树干、树冠之间漏过来的（照片里坡上是一片暗、零零星星一块块亮的黄绿和橙黄，横着长、长是宽的两三倍）。
// 影子图里只有树干挡在坡和太阳之间（树冠都高过那条光线），坡上是一道道整齐的斜条，要另外铺一层斑块。
// 斑块铺在坡面上（沿林道 × 高度），不沿阳光投：阳光差不多擦着坡面过来，沿光线投下去的斑块在坡上被拉长七八倍，
// 整面坡是一道道又细又长的斜条（原来就是这样，换了不带纹理的草也一样，是光斑本身）
fn slope_dapple(p: vec3<f32>) -> f32 {
    let q = vec2<f32>(p.z * 0.955 - p.x * 0.296, p.y);
    let a = textureSampleLevel(noise_t, wrapped, q / vec2<f32>(4.6, 1.9) + vec2<f32>(0.21, 0.67), 0.0).r;
    let b = textureSampleLevel(noise_t, wrapped, q / vec2<f32>(1.5, 0.6) + vec2<f32>(0.43, 0.19), 0.0).g;
    return smoothstep(0.57, 0.64, a * 0.75 + b * 0.25);
}
