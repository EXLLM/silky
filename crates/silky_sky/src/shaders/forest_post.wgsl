// 森林的后几遍（见 forest.rs）：太阳露出多少、雾里的光柱、合成与时间上的累积。
//
// 丁达尔效应就是雾这一遍：沿每条视线往里走，每一步问影子图“这里有没有太阳”。有太阳的那几段空气把阳光散射进眼睛，
// 被树干、枝叶挡住的那几段是暗的，一明一暗排成一道道光柱。前向散射很强（雾滴比光的波长大），朝着太阳看时最亮。

@group(0) @binding(12) var volume_t: texture_3d<f32>;

@group(1) @binding(9) var depth_t: texture_depth_2d;
// 雾那一遍：上一帧的雾；合成那一遍：这一帧的雾
@group(1) @binding(10) var fog_t: texture_2d<f32>;
@group(1) @binding(11) var lit_t: texture_2d<f32>;
@group(1) @binding(12) var history_t: texture_2d<f32>;
@group(1) @binding(13) var sun_t: texture_2d<f32>;
// 雾那一遍：受光体积（见 fs_bake）
@group(1) @binding(14) var vis_t: texture_2d_array<f32>;
// 合成那一遍：半分辨率的雾每个像素是按全分辨率哪个像素的距离算的（见 fs_fog）
@group(1) @binding(15) var fog_dist_t: texture_2d<f32>;

fn depth_at(p: vec2<i32>) -> f32 {
    let size = vec2<i32>(f.size.xy);
    return textureLoad(depth_t, clamp(p, vec2<i32>(0), size - 1), 0);
}

// 屏幕位置（0..1）+ 深度 → 世界坐标。深度 0 是无穷远
fn world_at(uv: vec2<f32>, d: f32) -> vec3<f32> {
    let q = f.inv_view_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0);
    return q.xyz / q.w;
}

// 沿视线的距离；天空当作 far
fn view_distance(d: f32, far: f32) -> f32 {
    // 反向 Z、远处无穷：d = near / 深度
    return select(far, f.clip.x / max(d, 1e-9), d > 0.0);
}

fn ray_at(uv: vec2<f32>) -> vec3<f32> {
    return normalize(world_at(uv, 1.0) - f.camera.xyz);
}

// ---------------------------------------------------------------- 太阳露出多少（1×1）

fn sky_coverage(uv: vec2<f32>) -> f32 {
    let pixel = uv * f.size.xy - 0.5;
    let p = vec2<i32>(floor(pixel));
    let k = fract(pixel);
    let a = select(0.0, 1.0, depth_at(p) <= 0.0);
    let b = select(0.0, 1.0, depth_at(p + vec2<i32>(1, 0)) <= 0.0);
    let c = select(0.0, 1.0, depth_at(p + vec2<i32>(0, 1)) <= 0.0);
    let d = select(0.0, 1.0, depth_at(p + vec2<i32>(1, 1)) <= 0.0);
    return mix(mix(a, b, k.x), mix(c, d, k.x), k.y);
}

@fragment
fn fs_sun(v: V) -> @location(0) vec4<f32> {
    let l = u.light_dir.xyz;
    if (dot(l, u.forward.xyz) < 0.1) {
        return vec4<f32>(1.0);
    }
    let c = screen_uv(l);
    if (c.x < -0.02 || c.y < -0.02 || c.x > 1.02 || c.y > 1.02) {
        // 太阳在画面外：林子里大概有一半是挡着的
        return vec4<f32>(0.6, 0.6, 0.6, 0.8);
    }
    // 光盘的三倍半径里数天空的像素；抵消深度图的亚像素抖动，采样点不随抖动跨过树枝边缘
    let r = vec2<f32>(u.light_dir.w * 3.0 / u.up.w * 0.5 * u.resolution.y / u.resolution.x, u.light_dir.w * 3.0 / u.up.w * 0.5);
    let unjitter = vec2<f32>(f.jitter.x * 0.5, -f.jitter.y * 0.5);
    var sky = 0.0;
    var all = 0.0;
    for (var j = 0; j < 12; j += 1) {
        for (var i = 0; i < 12; i += 1) {
            let o = (vec2<f32>(f32(i), f32(j)) + 0.5) / 12.0 * 2.0 - 1.0;
            if (dot(o, o) <= 1.0) {
                sky += sky_coverage(c + o * r + unjitter);
                all += 1.0;
            }
        }
    }
    let raw_vis = sky / max(all, 1.0);
    // 光盘本身露出多少（g）：光盘整个藏在树干后面时，四周露出来的天只给宽的眩光，中间那团亮的不画在树干上
    // （照片里太阳贴着树干的边，树干还是黑的）
    var disc = 0.0;
    var disc_all = 0.0;
    for (var j = 0; j < 6; j += 1) {
        for (var i = 0; i < 6; i += 1) {
            let o = (vec2<f32>(f32(i), f32(j)) + 0.5) / 6.0 * 2.0 - 1.0;
            if (dot(o, o) <= 1.0) {
                disc += sky_coverage(c + o * r / 3.0 + unjitter);
                disc_all += 1.0;
            }
        }
    }
    let raw_shown = disc / max(disc_all, 1.0);
    // 时间上平滑过渡（fog_t 在这里绑定的是上一帧的太阳结果）：消除光斑与眩光每帧跳动的频闪
    let prev = textureLoad(fog_t, vec2<i32>(0), 0);
    let vis = mix(prev.r, raw_vis, select(0.15, 1.0, f.jitter.z < 0.5));
    let shown = mix(prev.g, raw_shown, select(0.15, 1.0, f.jitter.z < 0.5));
    // a 给人物用（actor.wgsl 的 sky_shade）：林子里阳光是一束一束漏下来的，人物的逆光不会全没
    return vec4<f32>(vis, shown, vis, 0.55 + 0.45 * vis);
}

// ---------------------------------------------------------------- 雾的受光体积（太阳或画面比例变了才烘一次）
//
// 雾里的每一步要问“这里照不照得到太阳”。直接查影子图的话，枝条卡片的针叶是一张筛子：每根光柱沿途被一个个小孔切碎，
// 光柱边上全是毛刺；原来每步、每帧在半米的圆里随机错开着查，靠时间上的累积平均掉，可雾隔帧才算、只累积十几帧，光柱里一直是斑驳的颗粒。
// 太阳不动，影子图也不变：干脆一次把“错开着查再平均”做完。按影子图的 uv（阳光方向上同一条线）和世界里的高度排成一摞：
// 每一格存它周围一片（帐篷形权重，一格宽）里有多少比例的光线在这个高度以上还没被挡住。同一条光线越往下被挡得越多，按高度插值是对的；
// 一片里一半是针叶一半是孔，就是一半的光——这就是半影，没有噪声。雾里每一步只取两次（上下两层）

// 每一级影子图的体积有多少层、最低一层多高（米）、层距（米）：从右边下坡远处的谷底到雾顶（左坡上的雾抬高了七成坡高，见 fs_fog）。
// 与 forest.rs 的 VIS_LAYERS 一致
const VIS_LAYERS: i32 = 48;
const VIS_Y0: f32 = -14.0;
const VIS_DY: f32 = 1.25;

struct BakeV {
    @builtin(position) pos: vec4<f32>,
    // 第几遍：哪一级影子图（/12）、写哪四层（%12）
    @location(0) @interpolate(flat) pass_id: u32,
}

@vertex
fn vs_bake(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> BakeV {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: BakeV;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.pass_id = k;
    return o;
}

struct Baked {
    @location(0) a: f32,
    @location(1) b: f32,
    @location(2) c: f32,
    @location(3) d: f32,
}

@fragment
fn fs_bake(v: BakeV) -> Baked {
    let c = i32(v.pass_id / 12u);
    let first = i32(v.pass_id % 12u) * 4;
    let size = i32(f.texel.w);
    // 体积一格是影子图的几个纹素
    let ratio = f.texel.w / f.span.w;
    let center = v.pos.xy * ratio;
    let rise = shadow_rise(c);
    let r = i32(ceil(ratio));
    let base = vec2<i32>(floor(center)) - vec2<i32>(r);
    var acc = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
    var wsum = 0.0;
    for (var j = 0; j < 2 * r + 1; j += 1) {
        for (var i = 0; i < 2 * r + 1; i += 1) {
            let t = base + vec2<i32>(i, j);
            let o = abs(vec2<f32>(t) + 0.5 - center) / ratio;
            let w = max(1.0 - o.x, 0.0) * max(1.0 - o.y, 0.0);
            if (w <= 0.0) {
                continue;
            }
            let d = textureLoad(shadow_t, clamp(t, vec2<i32>(0), vec2<i32>(size - 1)), c, 0);
            let s = (vec2<f32>(t) + 0.5) / f.texel.w;
            // 这一条光线上第一个挡光的东西有多高：比它低的点都在它的影子里（没有遮挡的是远平面，在地底下）
            let y = dot(rise, vec4<f32>(s.x * 2.0 - 1.0, 1.0 - s.y * 2.0, d, 1.0));
            for (var k = 0; k < 4; k += 1) {
                acc[k] += select(0.0, w, y <= VIS_Y0 + f32(first + k) * VIS_DY);
            }
            wsum += w;
        }
    }
    let n = 1.0 / max(wsum, 1e-6);
    return Baked(acc[0] * n, acc[1] * n, acc[2] * n, acc[3] * n);
}

// 雾里一点照到太阳的比例（已经按半影平均过）。depth 为它沿视线方向的深度
fn fog_visibility(p: vec3<f32>, depth: f32) -> f32 {
    if (p.y > f.clip.z) {
        return 1.0;
    }
    if (depth > f.cascade.z) {
        return f.cascade.w;
    }
    let c = cascade_of(depth);
    let q = shadow_matrix(c) * vec4<f32>(p, 1.0);
    let s = vec2<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
    if (s.x < 0.0 || s.y < 0.0 || s.x > 1.0 || s.y > 1.0) {
        return f.cascade.w;
    }
    let w = clamp((p.y - VIS_Y0) / VIS_DY, 0.0, f32(VIS_LAYERS - 1) - 0.001);
    let k = floor(w);
    let layer = c * VIS_LAYERS + i32(k);
    let a = textureSampleLevel(vis_t, clamped, s, layer, 0.0).r;
    let b = textureSampleLevel(vis_t, clamped, s, layer + 1, 0.0).r;
    return mix(a, b, w - k);
}

// ---------------------------------------------------------------- 雾（半分辨率）

const FOG_STEPS: i32 = 32;
// 林子外面山谷里的雾被太阳整团照透，各向同性地发亮（占直射光的比例）：从林道上看过去路的尽头几乎是白的、偏冷。
// 只算远处（九十米外起）；林子里的那一段按这一点照不照得到太阳（连树冠缺口一起）减弱，一百多米外出了林子才整团亮（见 fs_fog）。
// 不乘缺口的话，林子深处贴地的雾到处都亮，树干之间是一根根竖着的白柱（照片里那里是中灰的，前面斜插着光柱）；
// 从三十几米就开始算的话，左边坡上的树冠前面横着一道道亮带（照片里那些树冠是干净的深绿）
const VALLEY: f32 = 1.3;
// 雾的顶（米）：再往上浓度是 0（见 fog_density）。照片里光柱从太阳那儿一直斜插下来，树冠高度上就有：雾顶低了上半截没有光柱。
// 标高（forest.rs 的 fog.y）也要大：雾全积在贴地的几米，画面中上部朝着太阳的光柱比照片暗两成多，远处贴地的雾反倒比照片亮。
// 天那一条不受它影响（那里的白是远处贴地的雾和天本身）。第九轮再抬高（标高 22→34 m、雾顶 34→42 m、贴地浓度 0.016→0.014）：
// 照片里太阳左下方二三十度那一片光柱最亮，原来最亮的是太阳旁边、往左平着散开的那几道
const FOG_TOP: f32 = 42.0;
// 山谷里的雾比林子里浓多少。浓了远处的雾光学厚度饱和，亮度只看平均受光：树干后面一片白，看不见更远的树干
const BANK: f32 = 0.5;
// 贴地的雾里缺口开得大多少（GAP_AT 往下挪）：照片里光柱越往下越宽、越多，一直落到路上被照亮的那几块。
// 缺口那一层代表的是画面外更高处的树冠，光过了它到树冠底下就散开了；全打开的话贴地的雾到处都亮（影子图在树冠底下漏光很多）
// 贴地的范围到 18 m 高、八十米远（原来 16 m、七十米）：照片里光柱一直落到画面中间路尽头右边那排树的树脚
const GAP_LOW: f32 = 0.09;
// 远处少画的那些树本来挡掉多少光（见 fs_fog 里的 thinned）
const THINNED: f32 = 0.45;
// canopy_gaps 在整片林子上的平均值（缺口只占百分之六七）
const GAP_MEAN: f32 = 0.075;
// 林道中线：z = 0 处的 x（米）与走向的正切（woods.rs 的 road，这一段是直的；远处往左拐，那里的雾按山谷算）
const ROAD_X0: f32 = -2.6;
const ROAD_SLOPE: f32 = -0.3093;

fn henyey_greenstein(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (4.0 * PI * pow(max(1.0 + g2 - 2.0 * g * c, 1e-4), 1.5));
}

// 雾的浓度：贴地浓、往上按标高变淡，到树梢以上就散了（晨雾积在林子里，天还是蓝的），一团一团地被风推着走。
// dt 是这一步的长度：噪声按它取 mipmap（一步里的起伏本来就平均掉了），远处的大步子也不会把纹理缓存打乱；calm 是一团一团的起伏留几成
fn fog_density(p: vec3<f32>, dt: f32, calm: f32) -> f32 {
    // 林子里的雾薄（三十米外的树干还是黑的，光柱亮是因为朝着太阳看），往前山谷里积着一大片浓雾（路尽头那团白）
    let bank = 1.0 + BANK * smoothstep(40.0, 120.0, length(p.xz));
    let base = f.fog.x * bank * exp(-max(p.y, 0.0) / f.fog.y) * (1.0 - smoothstep(4.0, FOG_TOP, p.y));
    let a = textureSampleLevel(volume_t, wrapped, (p + f.wind.xyz) / 46.0, clamp(log2(dt / 0.72), 0.0, 5.0)).r;
    let b = textureSampleLevel(volume_t, wrapped, (p * vec3<f32>(1.0, 1.6, 1.0) + f.wind.xyz * 1.8) / 13.0, clamp(log2(dt / 0.2), 0.0, 5.0)).g;
    return base * max(1.0 + f.wind.w * calm * ((a - 0.5) * 2.2 + (b - 0.5) * 0.9), 0.08);
}

struct FogOut {
    @location(0) fog: vec4<f32>,
    // 这个半分辨率像素代表的那一点有多远（沿视线方向的深度）：合成时按它挑深度对得上的雾
    @location(1) dist: f32,
}

@fragment
fn fs_fog(v: V) -> FogOut {
    let px = vec2<i32>(v.pos.xy);
    // 一个半分辨率像素管 2×2 个全分辨率像素，棋盘格地轮流取其中最远的、最近的那个来算：树冠里一两个像素的小天窗、树干的边上，
    // 周围总有一个半分辨率像素是按同样远近算的。原来固定取右下角那个，小天窗只能借旁边枝叶的雾（短了一截），在雾里是一个个清清楚楚的蓝点，
    // 边上一圈 2×2 的台阶
    let far_pick = ((px.x + px.y) & 1) == 0;
    var full = px * 2;
    var d = depth_at(full);
    for (var k = 1; k < 4; k += 1) {
        let q = px * 2 + vec2<i32>(k & 1, k >> 1);
        let dq = depth_at(q);
        // 反向 Z：越大越近，天空是 0
        if (select(dq > d, dq < d, far_pick)) {
            d = dq;
            full = q;
        }
    }
    let uv = (vec2<f32>(full) + 0.5) / f.size.xy;
    let rd = ray_at(uv);
    let along = dot(rd, u.forward.xyz);
    let far = f.clip.y;
    // 到表面的距离（沿视线）；朝上看的走出雾顶就停：步子都花在有雾的那一段，天空的像素也便宜
    var t_max = min(view_distance(d, far) / max(along, 1e-3), far);
    if (rd.y > 1e-3) {
        t_max = min(t_max, max(FOG_TOP - f.camera.y, 0.0) / rd.y);
    }
    let l = u.light_dir.xyz;
    let cos_t = dot(rd, l);
    // 雾滴的前向散射很强（g 0.66，forest.rs 的 fog.z）：朝着太阳的那一片最亮，别处弱得多（照片里越靠近太阳光柱越亮，
    // 画面中上部离太阳一二十度的雾比下面离太阳三十度的亮；g 小了反过来），左边离太阳六十度的只剩一层亮雾。
    // 再叠一点很尖的：太阳周围那一团亮。尖的多了太阳周围十几度整片发白，近处的树干都罩成灰的（照片里是漆黑的剪影）
    // 侧着看（离太阳三四十度以外）光柱糊成一片：单次散射的相位函数在侧面弱，雾里的多次散射（各向同性、把明暗抹平）占了大头。
    // 照片里画面左边的树前只有一层柔和的亮雾，看不出一道道的光柱，上面树冠前离太阳四五十度的光柱也是淡淡的几道；
    // 朝着太阳看才是一根根分明的（不糊的话树冠前面一道道横着的亮带，像百叶窗）。平均亮度不变
    // 离太阳五十度以外（画面左边）一道也不留：照片里左边坡顶后面只是一团柔和的白雾，原来留着一成半，坡前横着几道斜光柱
    let side_blur = 1.0 - smoothstep(0.66, 0.95, cos_t);
    let phase = henyey_greenstein(cos_t, f.fog.z) * 0.94 + henyey_greenstein(cos_t, 0.88) * 0.06;
    let sun_light = ground_light() * f.clip.w;
    // 雾里的阳光离太阳远的地方颜色洗淡一些：看到的多半是在雾里来回散射过好几次的光（照片里左边离太阳六十度的雾是灰白的）。
    // 原来洗掉七成，光柱全是灰白的、整张图发闷；照片里太阳左下方那一大片光柱都是暖的米黄（色相三十度上下），只洗掉三成半
    let sun = mix(vec3<f32>(luminance(sun_light)), sun_light, 0.35 + 0.65 * smoothstep(0.5, 0.88, cos_t));
    // 天光：从头顶的天空来，林子里只露出一部分
    let sky = probe(vec3<f32>(0.0, 1.0, 0.0)) / PI * f.fog.w * 2.0;
    // 多次散射：各向同性。贴地的雾厚，光在里面来回散射，影子里的雾也亮（照片里画面左边离太阳六十度，树前一层亮雾）；
    // 树冠那么高的雾薄，多次散射少：按高度减弱，不然上面的树冠全罩在一层灰纱里（照片里树冠是深绿的，前面只有一道道光柱）
    // 偏暖：在金黄的雾里来回散射的光还是暖的（原来略冷，光柱之间的雾发灰；照片里那里是 (105,96,83) 的暖灰）
    let multiple = luminance(sun_light) * vec3<f32>(1.04, 0.98, 0.88) * f.look.z;
    // 山谷里的雾被天光和多次散射照着，比直射的阳光白、略带一点蓝
    let valley = luminance(sun_light) * vec3<f32>(0.88, 0.98, 1.12) * VALLEY;
    let jitter = ign(v.pos.xy, f.jitter.w);
    // 树冠缺口那张图铺在垂直于阳光的平面里
    let side = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), l));
    let lift = cross(l, side);
    var light = vec3<f32>(0.0);
    var trans = 1.0;
    let n = f32(FOG_STEPS);
    for (var i = 0; i < FOG_STEPS; i += 1) {
        // 平方分布：近处的步子细，光柱贴着脸的那段才不出台阶
        let a = (f32(i) + jitter) / n;
        let b = min((f32(i) + 1.0 + jitter) / n, 1.0);
        let t0 = t_max * a * a;
        let t1 = t_max * b * b;
        let dt = t1 - t0;
        if (dt <= 0.0) {
            continue;
        }
        let t = (t0 + t1) * 0.5;
        let p = f.camera.xyz + rd * t;
        // 脚下十几米的雾淡：近处的路面、树干是清楚的（照片里前景的碎石一颗颗看得见），画面右边缘那棵近树的枝叶是黑的
        // （近处浓了的话，太阳从它枝叶缝里漏下来的一道道细光柱就在眼前，整棵树罩在亮晶晶的毛边里）
        // 雾贴着地积：左边的坡比路高出十来米（woods.rs 的 height_at，这里按横向位置近似），坡上树干之间的雾和路面上的一样浓。
        // 按世界的高度算的话那里的雾薄、多次散射也只剩一成，照片里左边一根根细树干后面那片白亮的雾就成了灰的。只抬七成：再多左边树冠前也罩上一层纱
        let lateral = (p.x - ROAD_X0 - ROAD_SLOPE * p.z) * 0.955;
        let bank = 12.0 * (1.0 - exp(-max(-lateral - 4.5, 0.0) / 7.0));
        // 树冠那么高的地方近处的雾更淡、淡到更远（四十米）：照片里头顶近处的树冠和挡太阳的枝叶是干净的深色剪影，前面没有一层亮纱；
        // 贴地的还按原来的（画面中部的光柱就是近处二三十米贴地的雾，一起淡了光柱也暗了两成）
        let near = mix(0.04 + 0.96 * smoothstep(10.0, 40.0, t), 0.08 + 0.92 * smoothstep(5.0, 25.0, t), 1.0 - smoothstep(6.0, 14.0, p.y - bank));
        // 左边山坡的林子（见下面的 open）：树冠那么高的雾薄。照片里左边坡上树干之间、坡顶后面是一片白亮的雾，上面的树冠是干净的深绿、
        // 透着蓝天，前面没有一层纱（原来按路面上的雾一样浓，左上角的树冠罩在一层米黄里，中位亮度 96，照片 81）
        let left = 1.0 - smoothstep(-8.0, 3.0, lateral);
        // 左边坡上二三十米外、贴地那层雾：照片里是一片白亮的雾，一根根细树干一根比一根淡、五六十米外还看得见；
        // 按路上的雾那样浓的话，亮度够了，树干全埋在里面，是一团一团翻滚的烟。这里透光多一半（消光减半），发的光照旧（见下面 thin），起伏也小
        let clear = left * smoothstep(20.0, 45.0, t) * (1.0 - smoothstep(10.0, 20.0, p.y - bank));
        let sigma = fog_density(p - vec3<f32>(0.0, 0.7 * bank, 0.0), dt, 1.0 - 0.6 * clear) * near * (1.0 - 0.75 * left * smoothstep(10.0, 20.0, p.y - bank));
        // 半影已经烘在受光体积里了（fs_bake）：光柱的边是虚的、连贯的，没有针叶小孔拉出来的毛刺
        let lit = fog_visibility(p, t * along);
        // 远处的林子为了省是稀的（woods.rs 的 thin_out），影子图里漏光多：照着原来的密度补上挡掉的那部分。
        // 不补的话远处树干之间的雾一片白，一根根树干像琴键（照片里那里是暗一些的奶黄色雾）
        let thinned = 1.0 - THINNED * smoothstep(70.0, 140.0, length(p.xz));
        // 左边山坡的林子深处：整片山往右低下去，左边是朝着太阳的坡，阳光从右边低处斜着钻到树冠底下，
        // 坡上树干之间、几十米外的雾是亮的（照片里左边一根根细树干后面是一片白亮的雾）。近处、树冠那么高的雾还按树冠缺口算：
        // 照片里左边近处的树冠前面是干净的，林道上空也没有一层亮纱
        let open = left * smoothstep(30.0, 60.0, t) * (1.0 - smoothstep(8.0, 18.0, p.y));
        // 近处贴地的雾缺口开得大（见 GAP_LOW）；远处的雾本来就亮，不加。正对太阳下面那一片不加：照片里太阳正下方是黑的树干和枯枝网，
        // 加了是一大片白亮的雾
        let low = (1.0 - smoothstep(4.0, 18.0, p.y)) * (1.0 - smoothstep(45.0, 80.0, t));
        let gaps = mix(mix(canopy_gaps(p, side, lift, GAP_LOW * low * (1.0 - smoothstep(0.86, 0.95, cos_t))), GAP_MEAN, side_blur), 1.0, open);
        // 从相机朝太阳那条线的右边：林子密（woods.rs 的 sun_lane 只是线左边、靠林道那一条稀），照片里太阳右下方是黑的树冠和树干，
        // 只有几道细光柱；按树冠缺口平均下来，那里是一大团白亮的雾（中位 86，照片 59）
        let lxz = normalize(l.xz);
        let across = p.x * lxz.y - p.z * lxz.x;
        let vis = lit * thinned * gaps * (1.0 - 0.55 * smoothstep(0.5, 5.0, across) * (1.0 - open));
        // 林道上空、左边的坡上头顶敞着，雾还被蓝天照着、在被阳光照透的雾里来回散射：照片里左边那片雾是白的、
        // 左边树冠前面那层薄雾也是中性的灰，不偏黄（只有阳光的话树冠都罩在一层橄榄色里）
        // 多次散射在近处少一些、左边几十米外的雾里多：照片里左边近处的草坡是清楚的（影子里 31），坡顶后面那一片雾才是白的
        let s = sigma * (sun * vis * phase * f.look.w + sky * (1.0 + 4.0 * left * smoothstep(18.0, 40.0, t) * exp(-max(p.y - bank - 4.0, 0.0) / 8.0)) + multiple * (0.6 + 0.4 * smoothstep(10.0, 30.0, t) + 2.0 * left * smoothstep(28.0, 55.0, t)) * exp(-max(p.y - bank, 0.0) / 7.0) + valley * smoothstep(90.0, 200.0, t) * mix(0.08 + 0.92 * vis, 1.0, smoothstep(120.0, 220.0, t)));
        // 一段之内透射率按指数变化的解析积分（不然步子大的地方会过亮）。左边坡上那层雾消光减半、发的光不变（见 clear）
        let thin = sigma * (1.0 - 0.5 * clear);
        let tr = exp(-thin * dt);
        light += trans * s * (1.0 - tr) / max(thin, 1e-7);
        trans *= tr;
    }
    var out = vec4<f32>(light, trans);
    // 与上一帧累积：按表面（天空按方向）重投影
    if (f.jitter.z > 0.5) {
        let anchor = select(f.camera.xyz + rd * 2000.0, world_at(uv, d), d > 0.0);
        let q = f.prev_view_proj * vec4<f32>(anchor, 1.0);
        let prev_uv = vec2<f32>(q.x / q.w * 0.5 + 0.5, 0.5 - q.y / q.w * 0.5);
        if (q.w > 0.0 && all(prev_uv >= vec2<f32>(0.0)) && all(prev_uv <= vec2<f32>(1.0))) {
            let prev = textureSampleLevel(fog_t, clamped, prev_uv, 0.0);
            // 透射率差得多说明换了一样东西（遮挡关系变了），少用历史
            let keep = select(0.9, 0.5, abs(prev.a - trans) > 0.25);
            out = mix(out, prev, keep);
        }
    }
    return FogOut(out, view_distance(d, far));
}

// ---------------------------------------------------------------- 合成

fn light_disc(rd: vec3<f32>) -> vec3<f32> {
    let l = u.light_dir.xyz;
    let c = dot(rd, l);
    let radius = u.light_dir.w;
    if (c < cos(radius * 1.2)) {
        return vec3<f32>(0.0);
    }
    let a = acos(clamp(c, -1.0, 1.0)) / radius;
    let disc = 1.0 - smoothstep(0.86, 1.1, a);
    let limb = 0.5 + 0.5 * sqrt(max(1.0 - a * a, 0.0));
    return u.light_color.rgb * u.light_color.w * transmittance(RG + u.forward.w, max(rd.y, -0.02)) * disc * limb;
}

// 太阳周围的眩光，按太阳露出多少减弱：中间那团按光盘本身露出多少（shown），宽的按周围露出多少（vis）
fn light_glare(rd: vec3<f32>, vis: f32, shown: f32) -> vec3<f32> {
    let l = u.light_dir.xyz;
    let a = acos(min(max(dot(rd, l), 0.0), 1.0));
    // 中间那团收得快（洛伦兹的平方）：只按 1/a² 收的话，三四度外还有一层亮雾罩在挡太阳的树干上
    let core = 1.0 / (1.0 + pow(a / 0.012, 2.0));
    let g = 1.4 * core * core * shown + (0.03 / (1.0 + pow(a / 0.07, 2.0)) + 0.012 / (1.0 + pow(a / 0.34, 2.0))) * vis;
    return ground_light() * g;
}

// 雾按深度放大：周围 3×3 个半分辨率的雾按距离做高斯，深度相近的权重大，树干的边上不会糊一圈。
// 光柱的边是逐帧错开查影子图得来的（见 fs_fog），时间上累积之后还剩一点颗粒，空间上再平均一下就没了
fn fog_upsample(px: vec2<i32>, dist: f32) -> vec4<f32> {
    let h = (vec2<f32>(px) + 0.5) * 0.5 - 0.5;
    let base = vec2<i32>(round(h));
    let fog_size = vec2<i32>(f.size.zw);
    var sum = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var j = -1; j <= 1; j += 1) {
        for (var i = -1; i <= 1; i += 1) {
            let q = clamp(base + vec2<i32>(i, j), vec2<i32>(0), fog_size - 1);
            let o = vec2<f32>(q) - h;
            let bw = exp(-dot(o, o) * 0.6);
            let dq = textureLoad(fog_dist_t, q, 0).r;
            let w = bw / (abs(dq - dist) / max(dist, 0.5) + 0.02) + 1e-5;
            sum += textureLoad(fog_t, q, 0) * w;
            wsum += w;
        }
    }
    return sum / wsum;
}

// 一个像素不加雾的颜色：表面，或天空
fn surface(p: vec2<i32>) -> vec3<f32> {
    let size = vec2<i32>(f.size.xy);
    let q = clamp(p, vec2<i32>(0), size - 1);
    let d = textureLoad(depth_t, q, 0);
    if (d > 0.0) {
        return textureLoad(lit_t, q, 0).rgb;
    }
    let rd = ray_at((vec2<f32>(q) + 0.5) / f.size.xy);
    return sky_color(rd) + light_disc(rd);
}

// 露出来的天：头顶是深蓝，越贴近地平线越白——远处山谷里的晨雾被太阳照透了，照片里林道尽头的天几乎是白的
// （照片那一条天从上往下：(119,169,227) → (200,219,244) → (235,240,248) → (246,248,250)，一直带一点冷蓝；
// 白的那头要很亮：AgX 的肩很长，乘 4.6 时只到 194 的灰白）
fn sky_color(rd: vec3<f32>) -> vec3<f32> {
    let raw = sky_view(rd) * f.look.x;
    // 林子里的天只露出一条缝，按逆光的林子曝光时比物理值亮、也蓝得多（相机的偏振、对比）
    let l = luminance(raw);
    let base = max(vec3<f32>(l) + (raw - vec3<f32>(l)) * 3.3, vec3<f32>(0.0)) * 0.9;
    let mist = 1.0 - smoothstep(0.2, 0.56, rd.y);
    let zenith = luminance(sky_view(vec3<f32>(0.0, 1.0, 0.0))) * f.look.x;
    let white = vec3<f32>(0.86, 0.97, 1.16) * zenith * 16.0;
    // 太阳周围三十几度是一圈白亮的雾：林子上空的晨雾逆光被照透（雾滴前向散射极强），从树冠缝里看出去全是白的，不是蓝天。
    // 照片里离太阳 35° 以内露出来的亮处没有一点蓝，40° 外才是左上那条蓝天；只按高度混白的话树冠缝里满是蓝点。
    // 缝里的天是中性的灰白（照片右上的缝最亮的 3% 是 (206,206,207)），贴着太阳才偏暖（那是眩光和雾）；再亮就是一个个刺眼的白洞
    let halo = smoothstep(0.75, 0.85, dot(rd, u.light_dir.xyz));
    let warm = vec3<f32>(1.02, 1.0, 0.97) * zenith * 5.0;
    return mix(mix(base, white, mist), warm, halo);
}

fn to_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(c.x * 0.25 + c.y * 0.5 + c.z * 0.25, c.x * 0.5 - c.z * 0.5, -c.x * 0.25 + c.y * 0.5 - c.z * 0.25);
}

fn from_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

// 历史取五个点的 Catmull-Rom：双线性取历史，每帧都糊一点，累积几十帧之后整张都软了
fn history_at(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(history_t));
    let p = uv * size - 0.5;
    let i = floor(p);
    let t = p - i;
    let w0 = t * (-0.5 + t * (1.0 - 0.5 * t));
    let w1 = 1.0 + t * t * (-2.5 + 1.5 * t);
    let w2 = t * (0.5 + t * (2.0 - 1.5 * t));
    let w3 = t * t * (-0.5 + 0.5 * t);
    let w12 = w1 + w2;
    let c0 = (i - 0.5) / size;
    let c3 = (i + 2.5) / size;
    let c12 = (i + 0.5 + w2 / w12) / size;
    var col = textureSampleLevel(history_t, clamped, vec2<f32>(c12.x, c0.y), 0.0).rgb * (w12.x * w0.y);
    col += textureSampleLevel(history_t, clamped, vec2<f32>(c0.x, c12.y), 0.0).rgb * (w0.x * w12.y);
    col += textureSampleLevel(history_t, clamped, vec2<f32>(c12.x, c12.y), 0.0).rgb * (w12.x * w12.y);
    col += textureSampleLevel(history_t, clamped, vec2<f32>(c3.x, c12.y), 0.0).rgb * (w3.x * w12.y);
    col += textureSampleLevel(history_t, clamped, vec2<f32>(c12.x, c3.y), 0.0).rgb * (w12.x * w3.y);
    let wsum = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(col / wsum, vec3<f32>(0.0));
}

struct Resolved {
    // 线性、未乘曝光：下一帧的历史
    @location(0) history: vec4<f32>,
    // 显示颜色
    @location(1) color: vec4<f32>,
}

@fragment
fn fs_resolve(v: V) -> Resolved {
    let px = vec2<i32>(v.pos.xy);
    let uv = (vec2<f32>(px) + 0.5) / f.size.xy;
    let d = depth_at(px);
    let rd = ray_at(uv);
    let dist = view_distance(d, f.clip.y);
    let fog = fog_upsample(px, dist);
    let sun_vis = textureLoad(sun_t, vec2<i32>(0), 0);
    let glare = light_glare(rd, sun_vis.r, sun_vis.g);
    let center = surface(px) * fog.a + fog.rgb + glare;
    // 邻域的范围：3×3（雾和眩光都取中心的：它们本来就是平滑的）
    var lo = to_ycocg(center);
    var hi = lo;
    var m1 = lo;
    var m2 = lo * lo;
    for (var j = -1; j <= 1; j += 1) {
        for (var i = -1; i <= 1; i += 1) {
            if (i == 0 && j == 0) {
                continue;
            }
            let c = to_ycocg(surface(px + vec2<i32>(i, j)) * fog.a + fog.rgb + glare);
            lo = min(lo, c);
            hi = max(hi, c);
            m1 += c;
            m2 += c * c;
        }
    }
    var out = center;
    if (f.jitter.z > 0.5) {
        let anchor = select(f.camera.xyz + rd * 5000.0, world_at(uv, d), d > 0.0);
        let q = f.prev_view_proj * vec4<f32>(anchor, 1.0);
        let prev_uv = vec2<f32>(q.x / q.w * 0.5 + 0.5, 0.5 - q.y / q.w * 0.5);
        if (q.w > 0.0 && all(prev_uv >= vec2<f32>(0.0)) && all(prev_uv <= vec2<f32>(1.0))) {
            // 方差裁剪：比 min/max 盒子紧，鬼影少；3×3 邻域涵盖对角抖动，2.0 避免细针叶被误裁导致边缘抖动
            let mean = m1 / 9.0;
            let sigma = sqrt(max(m2 / 9.0 - mean * mean, vec3<f32>(0.0)));
            let box_lo = max(lo, mean - sigma * 2.0);
            let box_hi = min(hi, mean + sigma * 2.0);
            let hist = from_ycocg(clamp(to_ycocg(history_at(prev_uv)), box_lo, box_hi));
            out = mix(hist, center, 0.1);
        }
    }
    var r: Resolved;
    r.history = vec4<f32>(out, 1.0);
    // 镜头的暗角：照片四角暗下去三成多（左下角影子里的路面只有 25，右下角不到 20），中间不变。只压显示的颜色，不进历史
    let corner = length((uv - 0.5) * vec2<f32>(1.0, 0.85)) / 0.66;
    let vignette = 1.0 - 0.35 * smoothstep(0.4, 1.0, corner);
    r.color = vec4<f32>(tonemap(out * u.time.z * u.grade.rgb * vignette), 1.0);
    return r;
}

// ---------------------------------------------------------------- 人物（actor.wgsl）用的：身后的环境、人物那个平面上的阳光（窗口的 1/8）

// 人物站得离相机多远：舞台上的人物比窗口高 12%（app 的 vn_cast.rs 的 STAND_H），按一米六的身高反算，一米半上下
const ACTOR_HEIGHT: f32 = 1.6;
const STAND_H: f32 = 1.12;

struct ActorLight {
    // rgb 背景的线性辐亮度（曝光之前，不含镜头眩光：太阳的直射人物自己算），a 镜头眩光的亮度（盖在人物身上的那一层）
    @location(0) env: vec4<f32>,
    // r 人物这一点照得到太阳的比例
    @location(1) sun: vec4<f32>,
}

@fragment
fn fs_actor_light(v: V) -> ActorLight {
    // 一个像素管 8×8 个窗口像素：四个双线性点，范围按窗口算，内部分辨率换档时保持一致
    var env = vec3<f32>(0.0);
    for (var k = 0; k < 4; k += 1) {
        let o = (vec2<f32>(f32(k & 1), f32(k >> 1)) - 0.5) * 4.0;
        env += textureSampleLevel(history_t, clamped, v.uv + o / u.resolution.xy, 0.0).rgb;
    }
    let rd = camera_ray(v.uv);
    let sun_vis = textureLoad(sun_t, vec2<i32>(0), 0);
    let glare = light_glare(rd, sun_vis.r, sun_vis.g);
    env = max(env * 0.25 - glare, vec3<f32>(0.0));
    // 人物身上的一点：沿视线到人物那个平面。照得到太阳的比例和脚下的路面一样按影子图查（PCSS：几米外的树干投下来是利的，
    // 几十米外的树冠糊成一片柔和的明暗）。两套错开的点平均，遮挡搜索按纹素覆盖度滤波。
    let depth = ACTOR_HEIGHT / (STAND_H * 2.0 * u.up.w);
    let p = f.camera.xyz + rd * (depth / max(dot(rd, u.forward.xyz), 0.1));
    let vis = (sun_visibility_pcss(p, depth, 0.0, true) + sun_visibility_pcss(p, depth, 1.3, true)) * 0.5;
    var o: ActorLight;
    o.env = vec4<f32>(env, luminance(glare));
    o.sun = vec4<f32>(vis, vis, vis, 1.0);
    return o;
}
