// 森林的表面：树（原型网格 + 实例，见 woods.rs）与地形。画两遍：
// - 影子图：从太阳看过去，只要深度。枝条卡片按贴图的 alpha 镂空，影子里才有针叶的细碎光斑；
// - 相机：表面反射、透过来的光（线性，未乘曝光）。直射光乘影子图，天光查探针、乘遮蔽；针叶背着太阳时透光。


struct View {
    view_proj: mat4x4<f32>,
}

@group(1) @binding(0) var<uniform> view: View;
@group(1) @binding(2) var albedo_t: texture_2d_array<f32>;
@group(1) @binding(3) var normal_t: texture_2d_array<f32>;
@group(1) @binding(4) var branch_t: texture_2d<f32>;
@group(1) @binding(5) var dead_t: texture_2d<f32>;
@group(1) @binding(8) var material_s: sampler;
// 活枝下面挂的垂枝（侧看，主枝在 v = 0.5）
@group(1) @binding(9) var comb_t: texture_2d<f32>;
// 两种活枝的法线贴图：x 沿 u、y 沿 v、z 朝卡片正面（平卡是枝条的上面）
@group(1) @binding(10) var branch_n_t: texture_2d<f32>;
@group(1) @binding(11) var comb_n_t: texture_2d<f32>;
// 林下植物（侧看，四格：绿草、蕨、枯草、半黄半绿的草）
@group(1) @binding(12) var under_t: texture_2d<f32>;

// 材质数组的层
const LEAVES: i32 = 0;
const GRASS: i32 = 1;
const SOIL: i32 = 2;
const BARK: i32 = 3;
const GRAVEL: i32 = 4;

// 针叶贴图（branches.py 程序画的云杉枝条）本身就是深的灰绿：这里只把亮度定下来。照片里的树冠是不怎么饱和的橄榄灰绿
// （左边被太阳照到的树叶像素中位 (118,118,93)，几乎不带绿；暗处 (48,49,45)）。原来的冷杉贴图偏黄绿，再乘偏黄的 (0.3,0.38,0.16)，
// 蓝只剩绿的一成，树冠一片鲜绿、受光处发荧光黄
const NEEDLE: vec3<f32> = vec3<f32>(0.86, 0.8, 0.9);
// 光透过针叶之后的颜色（叶绿素吸收红蓝）
const THROUGH: vec3<f32> = vec3<f32>(1.1, 1.2, 0.7);

struct TreeIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) normal: vec4<f32>,
    // x 种类/5，y 遮蔽，z 离树干多远，w 树冠里的高度
    @location(3) extra: vec4<f32>,
    // 实例：xyz 位置，w 绕竖轴的角度
    @location(4) at: vec4<f32>,
    // 水平缩放、竖直缩放、颜色偏差、敞亮（挨着林道的树看得见一大片天）
    @location(5) scale: vec4<f32>,
    // x 枝条的水平缩放（树干按 scale.x，见 woods.rs 的 Instance::crown）
    @location(6) crown: vec2<f32>,
}

struct TreeV {
    // 深度预先画一遍、着色那一遍按“相等”比较（见 fs_tree_depth）：两遍算出来的位置要一模一样
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) normal: vec3<f32>,
    @location(3) extra: vec4<f32>,
    // x 离树根多高（米），y 颜色偏差，z 敞亮
    @location(4) misc: vec3<f32>,
    // 这棵树的树干在哪（世界 xz）：树冠自己挡光按离树干多远算（见 crown_shade）
    @location(5) axis: vec2<f32>,
}

fn place_tree(i: TreeIn) -> TreeV {
    let s = sin(i.at.w);
    let c = cos(i.at.w);
    let wide = select(i.crown.x, i.scale.x, i.extra.x < 0.1);
    let local = vec3<f32>(i.pos.x * wide, i.pos.y * i.scale.y, i.pos.z * wide);
    let world = i.at.xyz + vec3<f32>(c * local.x - s * local.z, local.y, s * local.x + c * local.z);
    let n = i.normal.xyz;
    var o: TreeV;
    o.world = world;
    o.clip = view.view_proj * vec4<f32>(world, 1.0);
    o.uv = i.uv;
    o.normal = vec3<f32>(c * n.x - s * n.z, n.y, s * n.x + c * n.z);
    o.extra = i.extra;
    o.misc = vec3<f32>(local.y, i.scale.z, i.scale.w);
    o.axis = i.at.xz;
    return o;
}

@vertex
fn vs_tree(i: TreeIn) -> TreeV {
    return place_tree(i);
}

fn kind_of(v: TreeV) -> u32 {
    return u32(v.extra.x * 5.0 + 0.5);
}

// 影子图：卡片镂空。几张图都取（取样的导数要在统一的控制流里），按种类挑
// 相机那一遍的深度预先画一遍：只按贴图的 alpha 镂空、写深度，什么都不着色。
// 枝条卡片要镂空（discard），着色器里一有 discard 显卡就不能先做深度测试：层层叠叠的枝条每一层都把整个着色器跑一遍，
// 最后只留最前面那层。先只画深度，着色那一遍按深度“相等”比较、不再镂空，每个像素只着色一次（多一张法线贴图原来要多 2.5 ms）。
// 镂空的取法要和原来着色时一样：活枝按细一级的 mipmap（远处的枝条还留着针叶的锯齿边）
@fragment
fn fs_tree_depth(v: TreeV) {
    let dx = dpdx(v.uv);
    let dy = dpdy(v.uv);
    let kind = kind_of(v);
    var a = 1.0;
    if (kind == 1u) {
        a = textureSampleGrad(branch_t, material_s, v.uv, dx * 0.5, dy * 0.5).a;
    } else if (kind == 2u) {
        a = textureSampleGrad(dead_t, material_s, v.uv, dx, dy).a;
    } else if (kind == 3u) {
        a = textureSampleGrad(comb_t, material_s, v.uv, dx * 0.5, dy * 0.5).a;
    } else if (kind == 4u) {
        a = textureSampleGrad(under_t, material_s, v.uv, dx * 0.5, dy * 0.5).a;
    }
    if (a < 0.5) {
        discard;
    }
}

@fragment
fn fs_tree_shadow(v: TreeV) {
    let live = textureSample(branch_t, material_s, v.uv).a;
    let dead = textureSample(dead_t, material_s, v.uv).a;
    let comb = textureSample(comb_t, material_s, v.uv).a;
    let kind = kind_of(v);
    let a = select(select(select(1.0, comb, kind == 3u), dead, kind == 2u), live, kind == 1u);
    if (a < 0.5) {
        discard;
    }
}

// 卡片上法线贴图的方向 → 世界：贴图的 u、v 在世界里朝哪边，按屏幕上的导数解出来（不用顶点里存切线）。
// 解出来的是真正的 dP/du、dP/dv，和从哪一面看卡片无关：朝上的那簇针叶从下面看也还是朝上
fn needle_normal(r: vec3<f32>, dpx: vec3<f32>, dpy: vec3<f32>, duvx: vec2<f32>, duvy: vec2<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let det = duvx.x * duvy.y - duvx.y * duvy.x;
    if (abs(det) < 1e-12) {
        return fallback;
    }
    let t = (dpx * duvy.y - dpy * duvx.y) / det;
    let b = (dpy * duvx.x - dpx * duvy.x) / det;
    let tl = length(t);
    let bl = length(b);
    if (tl < 1e-9 || bl < 1e-9) {
        return fallback;
    }
    let tn = t / tl;
    let bn = b / bl;
    let nn = cross(tn, bn);
    let ln = length(nn);
    if (ln < 1e-4) {
        return fallback;
    }
    return tn * r.x + bn * r.y + nn / ln * r.z;
}

// 树冠里的针叶比画出来的卡片多得多：卡片之间满是空当，影子图里阳光能一直钻到树冠深处，整棵树冠被照得匀匀的（侧光看过去一片亮的橄榄绿）。
// 照片里左边坡上的树冠大半是暗的蓝绿，只有朝着太阳那一面的枝梢亮着一簇簇黄绿。
// 把树冠当成一根竖的圆柱（半径 = 这根枝条的长，按离树干多远、在枝条上的位置反算），算阳光从这一点到穿出树冠要走多远，按针叶的消光衰减：
// 朝太阳那面的枝梢几乎不挡，里头、背着太阳那半边要穿过两三米针叶，只剩一两成
const CROWN_EXTINCTION: f32 = 0.85;
fn crown_shade(world: vec3<f32>, axis: vec2<f32>, reach: f32, l: vec3<f32>) -> f32 {
    let r = world.xz - axis;
    let rl = length(r);
    // 这根枝条多长：离树干 rl，在枝条上 reach（0 根、1 梢）
    let big = max(rl / max(reach, 0.15), rl + 0.2);
    let lh = l.xz;
    let a = max(dot(lh, lh), 1e-4);
    let b = dot(r, lh);
    let c = dot(r, r) - big * big;
    // 沿阳光（水平分量）走到圆柱面上：t 是阳光方向上的长度（l 是单位向量）
    let t = (-b + sqrt(max(b * b - a * c, 0.0))) / a;
    return exp(-CROWN_EXTINCTION * max(t, 0.0));
}

@fragment
fn fs_tree(v: TreeV) -> @location(0) vec4<f32> {
    // 导数在统一的控制流里先求好，按种类只取用得着的那张图（显式导数的取样可以放在分支里）
    let dx = dpdx(v.uv);
    let dy = dpdy(v.uv);
    let dpx = dpdx(v.world);
    let dpy = dpdy(v.world);
    let kind = kind_of(v);
    let to_eye = normalize(f.camera.xyz - v.world);
    let l = u.light_dir.xyz;
    let geo = normalize(v.normal);
    var n = geo;
    var albedo: vec3<f32>;
    // 针叶这一簇朝哪边（世界，没归一：远处 mipmap 里各个方向平均掉了，长度变短，体积法线就占了上风）
    var tuft = vec3<f32>(0.0);
    if (kind == 1u) {
        let live = textureSampleGrad(branch_t, material_s, v.uv, dx, dy);
        tuft = needle_normal(textureSampleGrad(branch_n_t, material_s, v.uv, dx, dy).xyz * 2.0 - 1.0, dpx, dpy, dx, dy, vec3<f32>(0.0));
        // 一棵一棵深浅不同，树冠里头的老叶更暗
        albedo = live.rgb * NEEDLE * (1.0 + 0.12 * v.misc.y) * (0.75 + 0.25 * v.extra.z);
    } else if (kind == 2u) {
        let dead = textureSampleGrad(dead_t, material_s, v.uv, dx, dy);
        albedo = dead.rgb * vec3<f32>(0.95, 0.92, 0.88);
    } else if (kind == 3u) {
        // 垂枝：和活枝同样的针叶，画出来的针叶比枝条图里的小枝深一些，提一点
        let comb = textureSampleGrad(comb_t, material_s, v.uv, dx, dy);
        tuft = needle_normal(textureSampleGrad(comb_n_t, material_s, v.uv, dx, dy).xyz * 2.0 - 1.0, dpx, dpy, dx, dy, vec3<f32>(0.0));
        albedo = comb.rgb * 1.2 * NEEDLE * (1.0 + 0.12 * v.misc.y) * (0.75 + 0.25 * v.extra.z);
    } else if (kind == 4u) {
        // 贴图是太阳底下拍的草丛、蕨叶，颜色鲜：照片里背阴的草、蕨是暗的橄榄绿，只有逆光透亮的那几点是饱和的黄绿（透光项另外加）
        let raw = textureSampleGrad(under_t, material_s, v.uv, dx, dy).rgb;
        albedo = mix(vec3<f32>(luminance(raw)), raw, 0.7) * vec3<f32>(0.85, 0.85, 0.7) * (1.0 + 0.15 * v.misc.y);
    } else {
        let bark = textureSampleGrad(albedo_t, material_s, v.uv, BARK, dx, dy);
        let bark_n = textureSampleGrad(normal_t, material_s, v.uv, BARK, dx, dy).xyz * 2.0 - 1.0;
        // 树干的切线：绕树干一圈的水平方向，副切线朝上（贴图的 v 沿树干往上）
        let t = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), geo) + vec3<f32>(1e-4, 0.0, 0.0));
        let b = cross(geo, t);
        n = normalize(t * bark_n.x - b * bark_n.y + geo * max(bark_n.z, 0.2));
        // 根部潮湿、长苔藓，颜色深一些、偏绿
        let wet = 1.0 - smoothstep(0.3, 2.2, v.misc.x);
        albedo = bark.rgb * mix(vec3<f32>(0.42), vec3<f32>(0.3, 0.33, 0.26), wet) * (1.0 + 0.08 * v.misc.y);
    }
    // 镂空在深度那一遍做过了（fs_tree_depth）：到这里的都是看得见的
    // 法线方向挪一点再查影子图，免得自己挡自己（影子的“痤疮”）
    let depth = dot(v.world - f.camera.xyz, u.forward.xyz);
    let c = cascade_of(depth);
    let lift = select(select(f.texel.z, f.texel.y, c == 1), f.texel.x, c == 0) * 1.5;
    // 针叶本来就碎，影子软不软看不出来：只有树干取四个点（树占了森林一大半的开销，大半在层层叠叠的枝条上）
    // 林下植物是两面的竖卡：法线朝着看的人那面
    let face = select(geo, -geo, dot(geo, to_eye) < 0.0);
    var vis = sun_visibility(v.world + face * lift + l * lift, depth, kind == 0u);
    // 大树树冠以下的枝叶（大树下半截的活枝、林下的小树，离树根十几米以内）：照片里树干之间一簇簇被光柱照亮的黄绿枝叶。
    // 影子图里这一层几乎全在上面树冠的影子里（三米半一棵，阳光斜着要穿过二三十米的树冠）；雾里的光柱是画面外更高的树冠漏下来的（canopy_gaps），
    // 枝叶按同一张缺口图受光：落在光柱里的那几簇亮起来，其余的还是暗的
    if (kind == 1u || kind == 3u) {
        let under = max(select(0.0, 1.0, v.extra.w < 0.02), 1.0 - smoothstep(12.0, 16.0, v.misc.x));
        if (under > 0.0) {
            let side = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), l));
            vis = max(vis, canopy_gaps(v.world, side, cross(l, side), 0.04) * 0.8 * under);
        }
    }
    // 左边坡上的草丛（敞亮 0.9 的那些）和脚下的地面同一片光斑：不然影子里的坡上一丛丛草亮着
    if (kind == 4u && v.misc.z > 0.85) {
        vis *= slope_dapple(v.world);
    }
    if (kind == 1u || kind == 3u) {
        vis *= crown_shade(v.world, v.axis, v.extra.z, l);
    }
    let sun = ground_light() * vis * f.clip.w;
    if (kind == 1u || kind == 3u) {
        // 针叶按每一簇自己的朝向受光（法线贴图），再带一点树冠的体积法线：近处一簇簇朝着太阳的亮、朝里的暗，枝条上是一粒粒的明暗，
        // 不是一整片平的颜色（原来整张卡片一个颜色，侧看树冠是一叠平平的纸片、一道道羽叶）；远处 mipmap 平均掉了，就是体积法线
        n = normalize(geo * 0.6 + tuft);
    }
    let ndl = dot(n, l);
    // 林子里头顶的天只露出一小块：越往下越暗
    // 挨着林道的树朝着路这条豁口，天光多一倍多（照片里左边坡上的树影子里也是绿的）
    let open = (0.15 + 0.65 * smoothstep(1.0, 32.0, v.misc.x)) * (1.0 + 1.6 * max(v.misc.z, 0.0));
    // 针叶的天光多一些：一簇簇针叶朝各个方向，总有一些朝着天（照片里左边树冠的暗处是带点蓝的灰绿，不是橄榄色）
    let needles = kind == 1u || kind == 3u;
    var ambient = (probe(n) * select(1.0, 2.6, needles) + bounce()) * v.extra.y * open;
    var col: vec3<f32>;
    if (kind == 4u) {
        // 一丛草、蕨：叶子朝各个方向，按偏上的法线受光（朝着天的多）；逆光时一片片叶子透亮，梢上最亮。
        // 照片里右边树脚下、左边坡上最亮的那几点黄绿（163,167,75）就是逆光的草叶，比被照到的碎石还饱和
        let pn = normalize(vec3<f32>(0.0, 0.7, 0.0) + face * 0.3);
        let wrap = saturate(0.4 + 0.6 * dot(pn, l));
        let facing = saturate(dot(-to_eye, l));
        let through = (0.3 + 1.8 * pow(facing, 3.0)) * (0.35 + 0.65 * v.extra.w);
        ambient = (probe(pn) * 1.4 + bounce()) * v.extra.y * (0.35 + 0.65 * max(v.misc.z, 0.0));
        col = albedo * (sun * wrap * 1.6 + ambient) / PI + albedo * THROUGH * sun * through / PI;
    } else if (needles) {
        // 针叶：一束一束的，各朝各的方向，阳光照得到（vis，影子图里已经算过被自己的枝叶挡掉没有）的那一簇，
        // 总有一些针叶正对着太阳：按树冠的“体积法线”只微微分出明暗。只按它的话，树冠背着太阳那半边照到了阳光也是黑的，
        // 等于自己挡自己算了两遍（照片里左边坡上的树我们看到的是侧逆光的那面，整棵是亮的）；背着太阳看时透光。
        // 试过按影子图里挡在前面的东西有多远、让阳光钻进树冠几米（每像素多取四次影子图）：+0.6 ms，几乎看不出来
        let wrap = saturate(0.3 + 0.7 * ndl);
        // 透光：差不多正对太阳的那一小片最亮；离太阳二三十度、晒得到太阳的枝叶也透出一层黄绿（照片里太阳左边中上部那几簇发亮的枝叶），
        // 再远就只剩一点。挡在太阳前面的枝叶大多在别的树的影子里（vis 是 0），还是黑的
        let facing = saturate(dot(-to_eye, l));
        let back = pow(facing, 16.0);
        col = albedo * (sun * wrap * 4.0 + ambient) / PI + albedo * THROUGH * sun * (0.04 + 0.15 * back + 0.35 * pow(facing, 5.0)) / PI;
    } else if (kind == 0u) {
        col = albedo * (sun * saturate(ndl) + ambient) / PI;
        // 逆光时树干朝着太阳的边上亮起一道
        let back = saturate(dot(-to_eye, l));
        let rim = pow(1.0 - saturate(dot(n, to_eye)), 3.0) * back * saturate(ndl + 0.3);
        col += albedo * sun * rim * 0.18;
    } else {
        // 枯枝是一根根细木棍，不透光：看得见的那半圈被照到多少只看视线和阳光的夹角，朝着太阳看时是背光的那半圈，几乎全黑。
        // 卡片的法线是朝上的，按它算的话逆光的枯枝和后面的亮雾一样亮，一根也看不见（照片里右边是一张黑的细枝网，衬在亮雾前面）。
        // 只在差不多正对太阳时边上亮一圈
        let back = saturate(dot(-to_eye, l));
        col = albedo * (sun * 0.5 * (1.0 - back) + ambient * 0.6) / PI + albedo * sun * pow(back, 24.0) * 0.08;
    }
    return vec4<f32>(col, 1.0);
}

struct GroundIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec4<f32>,
    // 林道、草、林下土的权重，w 环境光
    @location(2) weights: vec4<f32>,
    // 草的贴图坐标挪多少（左边陡坡上按坡面弧长铺，见 woods.rs 的 Ground::slide）
    @location(3) slide: vec2<f32>,
}

struct GroundV {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) weights: vec4<f32>,
    @location(3) slide: vec2<f32>,
}

@vertex
fn vs_ground(i: GroundIn) -> GroundV {
    var o: GroundV;
    o.world = i.pos;
    o.clip = view.view_proj * vec4<f32>(i.pos, 1.0);
    o.normal = i.normal.xyz;
    o.weights = i.weights;
    o.slide = i.slide;
    return o;
}

// 影子里的补光：四周被太阳照亮的地面、发亮的雾反过来的光，偏暖，没有方向
fn bounce() -> vec3<f32> {
    return ground_light() * f.look.y * vec3<f32>(1.0, 0.92, 0.78);
}

// GGX 镜面反射（含菲涅尔、Smith 遮蔽），乘好了 n·l。非金属，F0 = 0.04
fn specular(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, rough: f32) -> f32 {
    let nl = saturate(dot(n, l));
    let nv = max(dot(n, v), 1e-3);
    if (nl <= 0.0) {
        return 0.0;
    }
    let h = normalize(v + l);
    let nh = saturate(dot(n, h));
    let a = rough * rough;
    let a2 = a * a;
    let q = nh * nh * (a2 - 1.0) + 1.0;
    let d = a2 / (PI * q * q);
    let k = a * 0.5;
    let g = nv / (nv * (1.0 - k) + k) * nl / (nl * (1.0 - k) + k);
    let fr = 0.04 + 0.96 * pow(1.0 - saturate(dot(v, h)), 5.0);
    return d * g * fr / (4.0 * nv * nl) * nl;
}

// 法线贴图（OpenGL 约定）→ 世界：地面的切线沿 +x，贴图的上方沿 -z
fn ground_normal(t: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let b = normalize(cross(n, vec3<f32>(1.0, 0.0, 0.0)));
    let tt = cross(b, n);
    return normalize(tt * t.x + b * t.y + n * t.z);
}

// 一种地面材质：同一张图两种尺度叠起来（看不出平铺的接缝），返回颜色与切线空间的法线。dx、dy 是 xz 的导数
fn ground_layer(xz: vec2<f32>, layer: i32, tile: f32, tile2: f32, shift: f32, dx: vec2<f32>, dy: vec2<f32>) -> array<vec3<f32>, 2> {
    let a = textureSampleGrad(albedo_t, material_s, xz / tile, layer, dx / tile, dy / tile).rgb;
    let b = textureSampleGrad(albedo_t, material_s, xz.yx / tile2 + shift, layer, dx.yx / tile2, dy.yx / tile2).rgb;
    let n = textureSampleGrad(normal_t, material_s, xz / tile, layer, dx / tile, dy / tile).xyz * 2.0 - 1.0;
    return array<vec3<f32>, 2>(mix(a, b, 0.38), n);
}

// 碎石的起伏：高度图（法线那一层的 alpha）的 0..1 是一张图边长的多少。一张五米的图里石子五六厘米大、一两厘米高（起伏的标准差 1.4 厘米），低太阳下三成的路面在石子自己的影子里
const RELIEF: f32 = 0.05;
// 被照到的碎石面平均有多少不在石子自己的影子里：远处石子小过一个像素，高度图的 mipmap 是平的、算不出影子，按平均值
const RELIEF_MEAN: f32 = 0.7;
// 缝的明暗在整张图上的平均（远处按它）
const CAVITY_MEAN: f32 = 0.66;

// 石子自己的影子：从这一点沿阳光的水平方向在高度图上往前看几步，前面有石子高过阳光那条斜线，这一点就在它的影子里。
// 太阳只有二十几度高，一厘米高的石子背后拖着两厘米长的影子：被照亮的路面是一片亮的碎屑夹着暗缝（照片里近处的路面就是这样），
// 只按法线明暗的话是一层均匀的米色、像砂纸。uv 是高度图的坐标，dir 是阳光每水平走一米 uv 走多少，rise 是阳光每水平走一米升多高
// tile 是一张图多少米（石子的大小、高矮跟着它）。高度图按像素横向的宽度取 mipmap：平着看过去一个像素纵向有好几厘米，
// 按那个取石子就全抹平了；横向取细的，纵向靠每帧的抖动在时间上平均
// 返回 x 不在影子里的比例，y 缝里有多暗（石子之间的缝低，天光照不进去：影子里的路面也看得出一颗颗石子）
fn relief_shadow(uv: vec2<f32>, layer: i32, tile: f32, dir: vec2<f32>, rise: f32, lod: f32) -> vec2<f32> {
    let k = RELIEF * tile;
    let raw = textureSampleLevel(normal_t, material_s, uv, layer, lod).a;
    let h0 = raw * k;
    var over = 0.0;
    for (var i = 1; i <= 4; i += 1) {
        let r = f32(i * i) * 0.0008 * tile;
        let h = textureSampleLevel(normal_t, material_s, uv + dir * r / tile, layer, lod).a * k;
        over = max(over, h - h0 - r * rise);
    }
    return vec2<f32>(1.0 - smoothstep(0.0, 0.0006 * tile, over), smoothstep(0.58, 0.76, raw));
}

// 同一张图的两种尺度按 pick（0..1，一块一块的）挑一个：两张直接平均的话，一粒粒石子的明暗被抹掉一半，路面像砂纸。
// 返回颜色、切线空间的法线、石子自己的影子（x）与缝（y，见 relief_shadow）。l 是阳光方向
fn ground_pick(xz: vec2<f32>, layer: i32, tile: f32, tile2: f32, shift: f32, pick: f32, dx: vec2<f32>, dy: vec2<f32>, l: vec3<f32>) -> array<vec3<f32>, 3> {
    let ua = xz / tile;
    let ub = xz.yx / tile2 + shift;
    let a = textureSampleGrad(albedo_t, material_s, ua, layer, dx / tile, dy / tile).rgb;
    let na = textureSampleGrad(normal_t, material_s, ua, layer, dx / tile, dy / tile).xyz * 2.0 - 1.0;
    let b = textureSampleGrad(albedo_t, material_s, ub, layer, dx.yx / tile2, dy.yx / tile2).rgb;
    // 第二种尺度的贴图是转置着贴的：切线空间的 x、y 也对调
    let nb = (textureSampleGrad(normal_t, material_s, ub, layer, dx.yx / tile2, dy.yx / tile2).xyz * 2.0 - 1.0).yxz;
    let m = smoothstep(0.42, 0.58, pick);
    // 石子的影子：只在近处算（一颗石子还有好几个像素大），远处按平均值
    let flat = length(l.xz);
    let dir = l.xz / max(flat, 1e-4);
    let rise = l.y / max(flat, 1e-4);
    let footprint = min(length(dx), length(dy));
    let far = smoothstep(0.008, 0.03, footprint);
    // 高度图一边 512 个纹素
    let lod = max(log2(footprint * 512.0 / tile), 0.0);
    var shade = vec2<f32>(RELIEF_MEAN, CAVITY_MEAN);
    if (far < 1.0) {
        var near = vec2<f32>(0.0);
        if (m < 0.99) {
            near += relief_shadow(ua, layer, tile, dir, rise, lod) * (1.0 - m);
        }
        if (m > 0.01) {
            near += relief_shadow(ub, layer, tile2, dir.yx, rise, lod + log2(tile / tile2)) * m;
        }
        shade = mix(near, shade, far);
    }
    return array<vec3<f32>, 3>(mix(a, b, m), mix(na, nb, m), vec3<f32>(shade, 0.0));
}

@fragment
fn fs_ground(v: GroundV) -> @location(0) vec4<f32> {
    let xz = v.world.xz;
    let dx = dpdx(xz);
    let dy = dpdy(xz);
    // 一块一块的大噪声调深浅
    let big = textureSample(noise_t, wrapped, xz / 61.0);
    // 小一些的斑块：落叶厚薄（取样的导数要在统一的控制流里，放在分支外面）
    let fine = textureSample(noise_t, wrapped, xz / 9.0);
    // 草按坡面铺（左边的陡坡上贴图不顺着坡拉长，见 Ground::slide）
    let gxz = xz + v.slide;
    let gdx = dpdx(gxz);
    let gdy = dpdy(gxz);
    // 一米来大的一丛丛：坡上的草、越橘丛、苔藓
    let tuft = textureSample(noise_t, wrapped, gxz / 1.3);
    let w = v.weights;
    let k = w.xyz / max(w.x + w.y + w.z, 1e-3);
    // 大多数像素只有一两种材质：权重小的不取
    var albedo = vec3<f32>(0.0);
    var tn = vec3<f32>(0.0, 0.0, 0.3);
    // 粗糙度：碎石面比土亮、比落叶滑，逆光时一颗颗反光（照片里被太阳照到的路面发白、亮晶晶的）
    var rough = 0.8;
    // 碎石：石子朝着太阳的一面亮、背面和石子之间的缝在自己的影子里（见 relief_shadow）
    var stones = 0.0;
    var relief = 1.0;
    var cavity = 1.0;
    // 林道：土上压着一层碎石，车辙里碎石薄、露出土，零零星星压着落叶和针叶；林下是土上铺着落叶和针叶，颜色深
    if (k.x + k.z > 0.004) {
        let soil = ground_layer(xz, SOIL, 2.3, 6.3, 0.53, dx, dy);
        let on_road = k.x / max(k.x + k.z, 1e-3);
        var c = soil[0];
        var cn = soil[1];
        if (on_road > 0.01) {
            // 石子要大（照片里近处一粒粒看得清）：平着看过去，三米一张图的石子竖向只剩一两个像素
            let gravel = ground_pick(xz, GRAVEL, 6.5, 9.7, 0.41, fine.b, dx, dy, u.light_dir.xyz);
            // 碎石贴图是灰的：照片里被照亮的碎石是暖的米黄（亮处 (188,169,148)），影子里是中性的灰褐。
            // 明暗拉开一些（照片里一粒粒亮石子夹着暗的碎屑、枯叶，局部对比是原来的一倍半）；缝里压得更暗
            let lg = luminance(gravel[0]);
            let g = gravel[0] * vec3<f32>(1.12, 1.0, 0.84) * 1.15 * smoothstep(0.03, 0.3, lg) * (0.55 + 0.9 * smoothstep(0.12, 0.5, lg));
            stones = saturate(0.95 + 1.5 * (big.g - 0.5) + 1.1 * (fine.r - 0.5)) * on_road;
            c = mix(c, g, stones);
            relief = gravel[2].x;
            cavity = gravel[2].y;
            cn = mix(cn, gravel[1] * vec3<f32>(1.6, 1.6, 1.0), stones);
        }
        // 落叶：林下铺满，路上一小片一小片的（照片里碎石中间夹着干叶子）
        let litter = saturate(0.55 + 1.4 * (fine.g - 0.5)) * (1.0 - on_road) + saturate((fine.g - 0.62) * 5.0) * on_road * 0.8;
        if (litter > 0.01) {
            let leaves = ground_layer(xz, LEAVES, 1.5, 4.1, 0.31, dx, dy);
            c = mix(c, leaves[0] * mix(0.8, 1.5, on_road), litter);
            cn = mix(cn, leaves[1], litter);
            stones *= 1.0 - litter;
        }
        let tone = mix(vec3<f32>(luminance(c)), c, 0.8) * (0.8 + 0.4 * big.r);
        albedo += tone * (k.x + k.z * 0.7);
        tn += cn * (k.x + k.z);
        rough = mix(0.8, 0.42, stones);
    }
    if (k.y > 0.004) {
        let g = ground_layer(gxz, GRASS, 2.1, 5.3, 0.17, gdx, gdy);
        // 山坡上的草：照片里大半在影子里、发暗，被光斑照到的地方逆光发黄
        // 一丛一丛深浅不同、朝向不同：照片里的坡上是杂草、越橘丛、苔藓和落下的针叶，受光的是一块块亮的黄绿，不是一张平平的草皮
        // 偏绿一些：阳光是桃黄的（preset 的 light_color），照亮的草要还是黄绿（照片里 163,167,75，绿不比红少）
        let hue = mix(vec3<f32>(0.3, 0.46, 0.16), vec3<f32>(0.6, 0.62, 0.13), smoothstep(0.3, 0.8, tuft.b));
        albedo += g[0] * hue * (0.7 + 0.5 * big.g) * (0.5 + 0.9 * fine.g) * (0.45 + 1.0 * tuft.g) * k.y;
        tn += (g[1] * vec3<f32>(1.6, 1.6, 1.0) + vec3<f32>(tuft.r - 0.5, tuft.a - 0.5, 0.0) * 2.4) * k.y;
    }
    tn = normalize(tn);
    let geo = normalize(v.normal);
    let n = ground_normal(tn, geo);
    let l = u.light_dir.xyz;
    let depth = dot(v.world - f.camera.xyz, u.forward.xyz);
    let c = cascade_of(depth);
    let lift = select(select(f.texel.z, f.texel.y, c == 1), f.texel.x, c == 0) * 1.5;
    var vis = sun_visibility_pcss(v.world + geo * lift, depth, ign(v.clip.xy, f.jitter.w) * 6.2831853, false);
    if (k.y > 0.3) {
        // 草坡上的影子边是毛的：草叶一根根互相挡、高低不平，近处树干投下的长影子在坡上是一片软的明暗，不是一道道硬边的斜条
        // （照片里坡上是一块块光斑，看不出树干的影子）：影子图在周围一米里取四个点平均，光斑的形状交给 slope_dapple
        let o = vec3<f32>(0.9, 0.0, 0.0);
        let q = vec3<f32>(0.0, 0.0, 0.9);
        let wide = (sun_visibility(v.world + geo * lift + o, depth, false) + sun_visibility(v.world + geo * lift - o, depth, false)
            + sun_visibility(v.world + geo * lift + q, depth, false) + sun_visibility(v.world + geo * lift - q, depth, false)) * 0.25;
        vis = mix(vis, (vis + 3.0 * wide) * 0.25, k.y);
        vis *= mix(1.0, slope_dapple(v.world), k.y);
    }
    // 石子之间互相挡（太阳低，一粒粒石子都拖着小影子）：照片里被照亮的路面一半是亮的石子顶、一半是暗的缝，不是一片均匀的米色。
    // 只按一半算：高度图里石子是一块块连着的，全按它的话缝连成一张网，路面像干裂的泥地
    let micro = mix(1.0, mix(1.0, relief, 0.45) * (0.85 + 0.15 * cavity), stones);
    let sun = ground_light() * vis * micro * f.clip.w;
    // 林道上空敞着一条天：影子里的路面是天光照着的，中性灰（照片里影子里的碎石是 (31,29,28)，不棕也不蓝）；天光多了发蓝
    let open_sky = saturate(k.x);
    let ambient = (probe(n) * (1.0 + 0.2 * open_sky) + bounce() * (1.0 - 0.2 * open_sky)) * w.w * mix(1.0, 0.45 + 0.55 * cavity, stones);
    // 坡上的草：光斑里亮、影子里暗（照片里坡上的影子 34，光斑是亮的黄绿 163,167,75），直射乘 2.6、天光减四成
    var col = albedo * (sun * saturate(dot(n, l)) * (1.0 + 2.8 * k.y) + ambient * (1.0 - 0.4 * k.y)) / PI;
    let to_eye = normalize(f.camera.xyz - v.world);
    // 镜面反射（GGX）：逆光、掠射看过去，路面被照到的地方泛起一层白光，碎石一颗颗闪
    col += sun * specular(n, to_eye, l, rough);
    // 草叶逆光透亮
    col += albedo * k.y * THROUGH * sun * pow(saturate(dot(-to_eye, l)), 2.0) * 0.5 / PI;
    return vec4<f32>(col, 1.0);
}
