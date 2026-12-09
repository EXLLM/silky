// 液态玻璃（见 glass.rs）：若干圆角矩形按光滑并集融成一块玻璃，底下的画面（背景拷贝）透过它折射出来。
// 长度单位是逻辑像素（与参数一致），片元坐标除以缩放比换算过来。输出预乘 alpha
//
// 整块玻璃是一张高度场 h(p) = bevel·H(−d(p)/bevel)：d 是融合后的距离场，H 是截面，中间平、边缘一道斜坡，
// 按透过去的画面不翻折反过来定（见 profile_slope）。法线、折射、读背景的足迹都是这张高度场的一阶、二阶导数，全部解析地求（见 Field、footprint）：
// - 距离场连同梯度、黑塞矩阵一起算出来；光滑并集用三次多项式（C²），融合处的曲率连续，折射过去的画面在接缝上没有折痕；
// - 坡度是 H′·∇d，不是 H′ 乘单位方向：融合的颈部梯度变短、在正中间为零，那里的坡就缓下来、平滑地翻过去，
//   不会沿中线把画面撕成两半（旧的做法在颈部画出一道道白色的条纹）；
// - 折射按像素的足迹积分（倒角里画面被放大，旧截面的外缘一个像素挤进十几个像素的画面）：足迹由折射映射的雅可比矩阵解析地给出，
//   沿法线那一项取像素两头的割线（外缘压缩率在一个像素之内差好几倍），切向那一项是等值线的曲率；
// - 色散按光谱积分：折射率随波长按柯西公式变（由折射率与阿贝数定），把 400–700nm 分成几段，
//   每段按 CIE 1931 配色函数在线性光里加权（见 glass.rs 的 spectrum_table），边上散出连续的彩虹，不是红绿蓝三道重影。
//
// 光照是一套物理的光路，没有手调的亮边：
// - 光路（焦散与投影，见 irradiance）：主光源（方位即光照方向、天顶角 KEY_ZENITH、有角半径的一块柔光）的光穿过同一张高度场，
//   按斯涅尔折射、按精确的菲涅尔透过，落到底下的画面上。倒角把落在它上面的光往里折：外缘一圈接不到光（暗边），
//   光在像翻转的地方叠成一道亮线（焦散），圆角处切向也聚；斜着照时整块的光比空气里的光少偏一点，一侧亮一侧暗。
//   照度沿梯度线一维地“铺光”求出来：每段倒角的光按线性落到一段上、折叠的地方自然相加，用半影的钟形核解析地积分，
//   三个通道各按一个波长的折射率走，焦散带彩边；靠近角的地方两条边的线叠加，各管各的玻璃。它只跟形状与参数有关，
//   每块玻璃先算进一张两个逻辑像素一格的光照图（fs_light，按形状相对绘制范围的位置缓存，滚动、滑动、淡入淡出都不重算），
//   折射的每个取样点读它一次，透过玻璃看到的画面按它被照亮；玻璃外面只留它聚起来的亮，暗边的半影只有几个像素，
//   白底上像剪下来贴上去的一圈灰框，外面的暗改由一片柔和的投影来（见 drop_shadow）。对着二维光线追踪的真值（同一张高度场、
//   两千五百万条光线）：直边平均差 0.01、能量守恒到 0.5% 以内；融合的颈部（并集的鞍形桥）是一维模型最粗的地方；
// - 反射（高光，见 reflection）：表面按精确的菲涅尔反射周围——朝下的反射光线（倒角最陡的一圈）照出玻璃旁边的画面，
//   朝上的贴着地平线是远处的画面、再往上是环境的底色，加上一块柔光箱的镜面反射（按法线在像素里转过的角度放宽，能量不变）；
//   透过去的光相应少掉 F。所以外缘是周围画面的倒影，迎光那侧倒角上一道随曲率走的亮弧，平的地方是百分之二的一层天光；
// - 显现（presence）：玻璃淡入淡出时不是与背景叠两层（折射过的与没折射的两份画面错开叠成重影），而是厚度、遮罩、
//   着色、高光、投影一起从零长出来：像一滴水凝起来。
//
// 没有全反射，也没有困在玻璃里来回弹的光，这是有意不做的：
// - 这张高度场是贴在画面上的：视线和主光源都只从空气进玻璃（从光疏进光密，不会全反射），进去之后直接落到画面上，
//   路上没有第二个“玻璃→空气”的面。所以这套模型里全反射根本发生不了，不是漏算了一项；
// - 换成底面悬空、隔一层空气的模型，竖直往下的视线要在平的底面上超过临界角（41.8°），入射处得倾斜超过 83.3°（坡度 8.5）。
//   现在的截面外缘最陡也只有 EDGE_SLOPE（坡度 2.75），根本够不着；旧的竖直截面（OLD_PROFILE）够陡的也只有倒角最外 1.4%：
//   倒角 24 时约 0.34 个逻辑像素，比一个像素还窄。换来的只是一根亚像素的细线，代价是折射改成两次、厚度和倒角全部重调；
// - 贴合的模型里全反射真正起作用的，是画面被照亮后漫反射回玻璃里的光：约六成（玻璃内侧的漫反射率 0.596）在顶面被挡回去，
//   在画面和顶面之间来回弹，每弹一次被画面吸收一部分。东西湿了颜色变深就是这个原因（Lekner–Dorf 1988）。
//   折射率 1.5、正对着看、线性光：反照率 1 看起来是 1.015，0.9 是 0.80，0.5 是 0.29，0.2 是 0.09。
//   白的基本不变，越暗压得越狠、颜色更浓，玻璃底下的东西像泡了水，和“透明”正好相反。现实里玻璃放在纸上不这样：
//   中间有一层很薄的空气，从空气进来的光在玻璃里都比临界角陡，到顶面都出得去，困不住。
//   困住的光走到倒角能逃出来、让倒角微微发亮，可那和变暗是同一件事的两面：只加亮边，能量是凭空多出来的；
// - 全局光照（发光的元素照亮旁边、卡片互相反光）也不归玻璃管：画面是已经定好颜色的成品（背景图、文字），
//   分不出哪部分是材质本身的颜色、哪部分是照在上面的光，也没有光源。要做得把整个界面改成受光渲染，那是另一种界面风格。
//
// 如果需要全反射和困光，请看厚玻璃optic.rs，在厚玻璃optic.rs的模型里，全反射和困光是成立且真实的
//
// 液态玻璃纯透明，不着色；承载文字时只在透出的画面太亮（太暗）、字看不清的地方局部压光（见 clarity）。
//
// 毛玻璃是同一块形状的另一种材质：不折射、没有色散，透出的画面已经模糊过（见 glass.rs），提一点饱和度、盖一层着色（承载文字时按透出的明暗自适应加深，保证可读），倒角与反射同液态玻璃，可以再加颗粒

struct Glass {
    // 绘制范围（窗口设备像素）：x、y、宽、高
    area: vec4<f32>,
    // 窗口目标的设备像素尺寸、缩放比（设备像素 / 逻辑像素）、形状个数
    viewport: vec2<f32>,
    scale: f32,
    count: f32,
    // 背景拷贝的有效区域在窗口里的位置与大小（设备像素）
    region: vec4<f32>,
    // 有效区域在纹理里占的归一化范围（u、v 上限）；第三项为 1 时按三次 B 样条取样（缩小过的模糊结果放大回来），
    // 第四项为 1 时绑的是模糊过的拷贝（玻璃外面不能拿它当原样的画面，见 fs 的焦散提亮）
    uv: vec4<f32>,
    // 折射率、阿贝数、厚度、倒角宽度
    optics: vec4<f32>,
    // 高光、着色、融合半径、光照方向（弧度）
    look: vec4<f32>,
    // 底色有多深（0..1）、柔光高光（0 / 1）、不透明度、投影强度
    mode: vec4<f32>,
    // 着色（rgb）
    tint: vec4<f32>,
    // 毛玻璃（0 / 1）、饱和度、颗粒、天空算着偏振（0 / 1，见 over_backdrop）
    frost: vec4<f32>,
    // 玻璃底下那层遮罩（见 GlassDraw::unveil）：画面 = a·原样 + rgb
    unveil: vec4<f32>,
    // 水面（见 fluid.rs）：涟漪的折射倍数（0 时水面平着、不读）、每格多少设备像素、网格尺寸（格）
    fluid: vec4<f32>,
    // 水面焦散的强度，未用 ×3
    fluid_look: vec4<f32>,
    // 液态玻璃上的字（见 clarity）：字的亮度（线性光的相对亮度）、要保证的对比度（不大于 1 时不管），未用 ×2
    ink: vec4<f32>,
    // 显现的程度（0..1，见 fs：厚度、遮罩、着色、高光、投影一起按它长出来）、焦散（0..1，主光源的光里有多少按光路算，见 irradiance）、
    // 切片的上缘比整块低多少（设备像素，读光照图、偏振图时退回去）、切片的显现（偏振液态的膜与应力跟着淡，整块时为 1）
    light: vec4<f32>,
    // 光照图（见 fs_light）：一个纹素多少设备像素、用到的那块在纹理里的 u、v 上限、有没有（0 / 1）
    lmap: vec4<f32>,
    // 偏振液态（glass_polar.wgsl）：偏振图盖住的那块（逻辑像素，相对绘制范围的左上角：x、y，宽、高的倒数，同 optic_common.wgsl 的 pol_map），
    // 天空算着偏振时天空在窗口里的矩形（设备像素：x、y，宽、高的倒数，同 pol_sky）；普通液态全为 0
    pol_map: vec4<f32>,
    pol_sky: vec4<f32>,
    // 各形状：中心 x、y，半宽、半高（逻辑像素，窗口坐标）
    rects: array<vec4<f32>, 8>,
    // 各形状：圆角半径、倒角倍数、易读性、边框宽度（0 为实心）
    shapes: array<vec4<f32>, 8>,
}

@group(0) @binding(0) var<uniform> u: Glass;
@group(0) @binding(1) var t_bg: texture_2d<f32>;
@group(0) @binding(2) var s_bg: sampler;
@group(0) @binding(3) var t_water: texture_2d<f32>;
// 色散的光谱（glass.rs 的 spectrum_table）：65×1，折射率在两端之间的位置 f（0 为 700nm，1 为 400nm）按 1/64 一格，
// 每格是红端到 f 的累积权重（线性光 rgb，各通道到 f = 1 时为 1），光谱上任意一段的权重就是两头之差。
// 放在贴图里按线性过滤读：每个像素读的格子各不相同，放在 uniform 数组里按下标读的话一组线程要排队读常量缓存
@group(0) @binding(4) var t_spectrum: texture_2d<f32>;
// 光照图：主光源穿过玻璃落到画面上的照度（见 fs_light），按 1/4 存（聚光处比 1 亮好几倍，8 位的退路也装得下）
@group(0) @binding(5) var t_light: texture_2d<f32>;

// 色散放大：真实的阿贝数在屏幕上几乎看不出色散。红、蓝两个通道（按配色函数加权）的平均折射率之差是 n_F − n_C 的这么多倍
// （与旧的红绿蓝三点取样散得一样开：两端各差 8 倍的 n_F − n_C、红蓝的重心在 1/6 与 5/6 处）
const DISPERSION_GAIN: f32 = 3.8;
// 柯西公式里用到的谱线（微米）：d 线（黄）定折射率，F（蓝）、C（红）两条线定阿贝数；光谱的两端
const LAMBDA_D: f32 = 0.5876;
const LAMBDA_F: f32 = 0.4861;
const LAMBDA_C: f32 = 0.6563;
const LAMBDA_RED: f32 = 0.7;
const LAMBDA_BLUE: f32 = 0.4;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    let p = u.area.xy + unit * u.area.zw;
    return vec4<f32>(p / u.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// ———— 形状：距离场与它的一阶、二阶导数 ————

// 距离 d、梯度 g（朝外；融合处长度不到 1）、黑塞矩阵 h（对称）；m 为过这一点的梯度线从边缘往里走到中轴（两边的边一样近的地方）有多深，
// 窄的玻璃（胶囊、细条）两侧的倒角在那里碰头，对面倒角折过来的光也要算（见 irradiance）
struct Field {
    d: f32,
    g: vec2<f32>,
    h: mat2x2<f32>,
    m: f32,
}

// a·bᵀ
fn outer2(a: vec2<f32>, b: vec2<f32>) -> mat2x2<f32> {
    return mat2x2<f32>(a * b.x, a * b.y);
}

fn neg(f: Field) -> Field {
    return Field(-f.d, -f.g, f.h * -1.0, f.m);
}

// 圆角矩形。圆角那一角（四条边都退进 r 之后剩下的那一块之外）是到圆心的距离：梯度沿半径、黑塞 (I − nnᵀ)/l；
// 四条边外与里面是分段线性的，黑塞为 0。圆心上 l → 0（那里本来就没有方向），曲率封顶在半个逻辑像素。
// 中轴：圆角的梯度线都汇到圆心，圆心就在中轴上（深 r）；边上的梯度线垂直往里，碰到从圆心出发的 45° 斜线（深 b⊥ − |p∥|）
// 或中间那一段（深 b）为止
fn box_field(p: vec2<f32>, b: vec2<f32>, r0: f32) -> Field {
    let r = min(r0, min(b.x, b.y));
    let a = abs(p);
    let w = a - b + r;
    let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    if (all(w > vec2<f32>(0.0))) {
        let l = length(w);
        let n = s * w / l;
        return Field(l - r, n, (mat2x2<f32>(1.0, 0.0, 0.0, 1.0) - outer2(n, n)) * (1.0 / max(l, 0.5)), r);
    }
    let along_x = w.x > w.y;
    let g = select(vec2<f32>(0.0, s.y), vec2<f32>(s.x, 0.0), along_x);
    let m = select(min(b.x - a.x, b.y), min(b.y - a.y, b.x), along_x);
    return Field(max(w.x, w.y) - r, g, mat2x2<f32>(0.0, 0.0, 0.0, 0.0), max(m, 0.0));
}

// 第 i 块形状；有边框宽度时只要外框减去内框剩下的一圈（输入框的边框）
fn shape_field(p: vec2<f32>, i: i32) -> Field {
    let c = p - u.rects[i].xy;
    let r = u.shapes[i].x;
    var f = box_field(c, u.rects[i].zw, r);
    let ring = u.shapes[i].w;
    if (ring > 0.0) {
        let inner = neg(box_field(c, max(u.rects[i].zw - ring, vec2<f32>(0.0)), max(r - ring, 0.0)));
        if (inner.d > f.d) {
            f = inner;
        }
        f.m = min(f.m, ring * 0.5);
    }
    return f;
}

// 各块形状按三次多项式光滑并集融在一起：差 δ = |a − b| 在 k 之内时 d = min(a, b) − k·s³/6，s = 1 − δ/k。
// 两边的梯度按 s²/2 混合（大的那边分得 s²/2），黑塞多一项 −(s/k)·ΔgΔgᵀ，在融合的边界上连续地降到 0：
// 二次的光滑并集在那里黑塞是跳的，折射过去的直线在接缝上弯出一道折痕。
// 融合半径按 1.5 倍放大：正对着的两条边在相距融合半径的一半时连起来，与旧的二次并集一样
fn scene(p: vec2<f32>) -> Field {
    var f = Field(1e5, vec2<f32>(0.0), mat2x2<f32>(0.0, 0.0, 0.0, 0.0), 0.0);
    let k = max(u.look.z, 1e-3) * 1.5;
    let n = i32(u.count);
    for (var i = 0; i < 8; i += 1) {
        if (i >= n) {
            break;
        }
        let fi = shape_field(p, i);
        if (i == 0) {
            f = fi;
            continue;
        }
        let s = max(k - abs(fi.d - f.d), 0.0) / k;
        let w = 0.5 * s * s;
        let dg = fi.g - f.g;
        let fold = outer2(dg, dg) * (s / k);
        if (fi.d < f.d) {
            f = Field(fi.d - k * s * s * s / 6.0, mix(fi.g, f.g, w), fi.h * (1.0 - w) + f.h * w - fold, mix(fi.m, f.m, w));
        } else {
            f = Field(f.d - k * s * s * s / 6.0, mix(f.g, fi.g, w), f.h * (1.0 - w) + fi.h * w - fold, mix(f.m, fi.m, w));
        }
    }
    return f;
}

// 只要距离与混合后的参数（x 为距离，yzw 为此处的圆角、倒角倍数、易读性，融合处按权重混合）。大部分像素只用得到这些：外面只有投影，倒角以里是平的，
// 梯度、黑塞只在倒角那一圈里求
fn scene_lite(p: vec2<f32>) -> vec4<f32> {
    var d = 1e5;
    var at = vec3<f32>(0.0);
    let k = max(u.look.z, 1e-3) * 1.5;
    let n = i32(u.count);
    for (var i = 0; i < 8; i += 1) {
        if (i >= n) {
            break;
        }
        let di = shape_field(p, i).d;
        let ai = u.shapes[i].xyz;
        if (i == 0) {
            d = di;
            at = ai;
            continue;
        }
        let s = max(k - abs(di - d), 0.0) / k;
        let w = 0.5 * s * s;
        at = select(mix(at, ai, w), mix(ai, at, w), di < d);
        d = min(d, di) - k * s * s * s / 6.0;
    }
    return vec4<f32>(d, at);
}

// ———— 背景 ————

// 揭掉玻璃底下那层遮罩（随玻璃显现一起揭开）
fn clear(c: vec3<f32>) -> vec3<f32> {
    return mix(c, max(c - u.unveil.rgb, vec3<f32>(0.0)) / u.unveil.a, u.light.x);
}

// 背景拷贝在逻辑像素 q 处原样的颜色（遮罩还在）。折射伸到有效区域外时镜像折回（夹在边上会拉出条纹）
fn tex_raw(q: vec2<f32>) -> vec3<f32> {
    let span = max(u.region.zw - 1.0, vec2<f32>(1.0));
    let a = q * u.scale - u.region.xy - 0.5;
    let f = a - 2.0 * span * floor(a / (2.0 * span));
    let dev = span - abs(f - span) + 0.5;
    return textureSampleLevel(t_bg, s_bg, dev / u.region.zw * u.uv.xy, 0.0).rgb;
}

// 透过玻璃看到的背景：揭掉遮罩
fn tex(q: vec2<f32>) -> vec3<f32> {
    return clear(tex_raw(q));
}

// 画面上逻辑像素 q 处被主光源照亮的倍数（线性光，光照图双线性插值；按焦散的强度与“没有光路”的 1 混合）
fn light_at(q: vec2<f32>) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(t_light));
    let used = u.lmap.yz * dims;
    let tc = clamp((q * u.scale - u.area.xy + vec2<f32>(0.0, u.light.z)) / u.lmap.x, vec2<f32>(0.5), used - 0.5);
    let e = textureSampleLevel(t_light, s_bg, tc / dims, 0.0).rgb * 4.0;
    return mix(vec3<f32>(1.0), e, u.light.y * u.light.x);
}

// 模糊过的画面在逻辑像素 q 处的颜色：缩小过的放大回来时按三次 B 样条插值，双线性会显出纹素的方格（同 blit.wgsl）
fn tex_soft(q: vec2<f32>) -> vec3<f32> {
    if (u.uv.z < 0.5) {
        return tex(q);
    }
    let dims = vec2<f32>(textureDimensions(t_bg));
    let lo = vec2<f32>(0.5);
    let hi = u.uv.xy * dims - 0.5;
    let dev = clamp(q * u.scale - u.region.xy, vec2<f32>(0.0), u.region.zw);
    let a = dev / u.region.zw * u.uv.xy * dims - 0.5;
    let i = floor(a);
    let f = a - i;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - 3.0 * f + 3.0 * f2 - f3) / 6.0;
    let w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
    let w2 = (1.0 + 3.0 * f + 3.0 * f2 - 3.0 * f3) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let c0 = clamp(i - 0.5 + w1 / max(g0, vec2<f32>(1e-6)), lo, hi) / dims;
    let c1 = clamp(i + 1.5 + w3 / max(g1, vec2<f32>(1e-6)), lo, hi) / dims;
    let s = g0.y * (g0.x * textureSampleLevel(t_bg, s_bg, vec2<f32>(c0.x, c0.y), 0.0) + g1.x * textureSampleLevel(t_bg, s_bg, vec2<f32>(c1.x, c0.y), 0.0))
        + g1.y * (g0.x * textureSampleLevel(t_bg, s_bg, vec2<f32>(c0.x, c1.y), 0.0) + g1.x * textureSampleLevel(t_bg, s_bg, vec2<f32>(c1.x, c1.y), 0.0));
    return clear(s.rgb);
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}

// ———— 文字可读 ————

// 承载文字的毛玻璃：按透出的明暗自适应加深着色，保证可读
fn legible(c: vec3<f32>, k: f32) -> vec3<f32> {
    let lum = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let need = mix(clamp((0.72 - lum) / max(1.0 - lum, 1e-3), 0.0, 1.0), clamp((lum - 0.24) / max(lum, 1e-3), 0.0, 1.0), u.mode.x);
    return mix(c, u.tint.rgb, need * k);
}

// 柔和地压到 top 以下：0.85·top 以下原样，往上渐近 top。斜率连续，压光的范围里没有一道折痕；
// 膝盖再宽的话，对比度本来就够的地方也被压（0.6 时深色字底下的蓝玻璃整片提亮发灰）
fn soft_cap(y: f32, top: f32) -> f32 {
    let a = 0.85 * top;
    if (y <= a) {
        return y;
    }
    let w = top - a;
    return a + w * (1.0 - exp(-(y - a) / w));
}

// 承载文字的液态玻璃：保证字与透出的画面之间的对比度（WCAG 的亮度比），玻璃仍是透明的。
// 毛玻璃是往着色上盖（legible），液态玻璃那样做就成了一块雾。这里只看周围的低频亮度（半径 26px 的圆盘），
// 只在它与字太接近的地方，按它在线性光里整体乘暗（浅色的字）或往白提（深色的字）：画面的细节、颜色都还在，
// 像相机按局部测光压住天上的白云；蓝天这类本来就压得住字的地方原样不动。圆盘按 Vogel 螺旋取 10 个点，偏移固定，
// 估出来的亮度随位置连续变化，背后的云飘过时压光跟着平滑地走
fn clarity(c: vec3<f32>, p: vec2<f32>, k: f32) -> vec3<f32> {
    // 只用来定压多少：按 gamma 2 换算线性光（平方、开方）就够准，省掉每个点三次 pow
    var acc = vec3<f32>(0.0);
    for (var i = 0; i < 10; i += 1) {
        let r = sqrt((f32(i) + 0.5) / 10.0) * 26.0;
        let a = f32(i) * 2.39996323;
        let s = tex(p + vec2<f32>(cos(a), sin(a)) * r);
        acc += s * s;
    }
    let mean = mix(sqrt(acc / 10.0), u.tint.rgb, u.look.y);
    let around = mean * mean;
    let y = dot(around, vec3<f32>(0.2126, 0.7152, 0.0722));
    let contrast = 1.0 + (u.ink.y - 1.0) * k;
    let ink = u.ink.x;
    if (ink >= 0.18) {
        // 浅色的字：背后最亮只能到 top
        let top = (ink + 0.05) / contrast - 0.05;
        if (top <= 0.0 || y <= 0.85 * top) {
            return c;
        }
        return to_gamma(to_linear(c) * (soft_cap(y, top) / y));
    }
    // 深色的字：背后最暗只能到 1 − room，按离白有多远压
    let room = 1.0 - (contrast * (ink + 0.05) - 0.05);
    let dim = 1.0 - y;
    if (room <= 0.0 || dim <= 0.85 * room) {
        return c;
    }
    return to_gamma(1.0 - (1.0 - to_linear(c)) * (soft_cap(dim, room) / dim));
}

// ———— 水面 ————

// 三次 B 样条在 f（0..1）处对四个格（相对 floor 在 −1、0、1、2）的权重，与它的一阶、二阶导数
fn bspline_w(f: f32) -> vec4<f32> {
    let g = 1.0 - f;
    return vec4<f32>(g * g * g, (3.0 * f - 6.0) * f * f + 4.0, ((-3.0 * f + 3.0) * f + 3.0) * f + 1.0, f * f * f) / 6.0;
}

fn bspline_d(f: f32) -> vec4<f32> {
    let g = 1.0 - f;
    return vec4<f32>(-0.5 * g * g, (1.5 * f - 2.0) * f, (-1.5 * f + 1.0) * f + 0.5, 0.5 * f * f);
}

fn bspline_s(f: f32) -> vec4<f32> {
    return vec4<f32>(1.0 - f, 3.0 * f - 2.0, 1.0 - 3.0 * f, f);
}

// 第 j 行（相对 base）四个格的高度：不在 at 那一池的按 at 的高度补上（池壁按镜像）
fn water_row(base: vec2<i32>, j: i32, hi: vec2<i32>, at: vec4<f32>) -> vec4<f32> {
    let p = base + vec2<i32>(0, j);
    let a = textureLoad(t_water, clamp(p, vec2<i32>(0), hi), 0);
    let b = textureLoad(t_water, clamp(p + vec2<i32>(1, 0), vec2<i32>(0), hi), 0);
    let c = textureLoad(t_water, clamp(p + vec2<i32>(2, 0), vec2<i32>(0), hi), 0);
    let d = textureLoad(t_water, clamp(p + vec2<i32>(3, 0), vec2<i32>(0), hi), 0);
    return select(vec4<f32>(at.r), vec4<f32>(a.r, b.r, c.r, d.r), vec4<f32>(a.a, b.a, c.a, d.a) == vec4<f32>(at.a));
}

// 水面在窗口设备像素 pos 处的斜率（x、y）与曲率（z）：高度以格为单位，斜率没有量纲，曲率按格。
// 水面按格子中心的高度做三次 B 样条（C²），斜率、曲率取它的精确导数，一次读 4×4 个格。
// 以前按双线性读高度、在 ±1 格处取中心差分：斜率在每个格子中心折一下（折射出来是一格一格的棱），
// 而且沿对角线的浪比沿坐标轴的显得陡（波长六格时差 8.6%、四格时差 21%）；现在斜率连续可导、各方向差 0.1%、1.1%，
// 随亚像素位置的抖动小 7 倍，读的格子还少了四个。
// 只取与这一格同一池的格子（水面贴图的 a 是池号 + 1），墙、隔壁那块玻璃的水按这一格的高度补上（池壁按镜像）：
// 直接读的话墙里的 0、隔壁没动的水都算进来，池壁边上平白多出一道陡坡，折射成贴着玻璃边的一道亮线。
// 离玻璃的边 t（逻辑像素）不到两格的地方渐渐压平：墙边的格子是阶梯，不让它的锯齿折射出来
fn ripple(pos: vec2<f32>, t: f32) -> vec3<f32> {
    let q = pos / u.fluid.y;
    let hi = vec2<i32>(u.fluid.zw) - vec2<i32>(1);
    var at = textureLoad(t_water, clamp(vec2<i32>(floor(q)), vec2<i32>(0), hi), 0);
    if (at.a < 0.5) {
        let nearest = clamp(vec2<i32>(round(q - vec2<f32>(0.5))), vec2<i32>(0), hi);
        let at_near = textureLoad(t_water, nearest, 0);
        if (at_near.a < 0.5) {
            return vec3<f32>(0.0);
        }
        at = at_near;
    }
    let g = q - vec2<f32>(0.5);
    let base = vec2<i32>(floor(g)) - vec2<i32>(1);
    let f = g - floor(g);
    let wx = bspline_w(f.x);
    let dx = bspline_d(f.x);
    let sx = bspline_s(f.x);
    let wy = bspline_w(f.y);
    let dy = bspline_d(f.y);
    let sy = bspline_s(f.y);
    // 每一行先沿 x 合成（值、一阶、二阶），再沿 y 合成
    let r0 = water_row(base, 0, hi, at);
    let r1 = water_row(base, 1, hi, at);
    let r2 = water_row(base, 2, hi, at);
    let r3 = water_row(base, 3, hi, at);
    let along = mat4x4<f32>(vec4<f32>(dot(r0, wx), dot(r0, dx), dot(r0, sx), 0.0), vec4<f32>(dot(r1, wx), dot(r1, dx), dot(r1, sx), 0.0),
        vec4<f32>(dot(r2, wx), dot(r2, dx), dot(r2, sx), 0.0), vec4<f32>(dot(r3, wx), dot(r3, dx), dot(r3, sx), 0.0));
    let by_w = along * wy;
    let by_d = along * dy;
    let by_s = along * sy;
    let out = vec3<f32>(by_w.y, by_d.x, by_w.z + by_s.x);
    let edge = smoothstep(0.0, 2.0 * u.fluid.y / u.scale, t);
    return out * edge;
}

// 法线 n 叠上水面的斜率：两张斜面的梯度相加
fn with_ripple(n: vec3<f32>, slope: vec2<f32>) -> vec3<f32> {
    return normalize(vec3<f32>(n.xy / max(n.z, 0.05) - slope * u.fluid.x, 1.0));
}

// 水面的焦散：凸起的浪峰把光聚起来、凹下去的地方散开。曲率为正（凹）的地方暗一点（只看曲率的一阶近似；
// 玻璃自己的焦散见 irradiance，它不含水面）
fn caustic(lap: f32) -> f32 {
    return clamp(1.0 - lap * u.fluid_look.x, 0.6, 1.6);
}

// ———— 截面与光学 ————

// ———— 截面：透过倒角看过去的画面不翻折 ————
//
// 旧截面是圆角方形 H(x) = (1 − (1 − x)⁴)^¼（OLD_PROFILE），外缘是竖直的墙（坡度无穷大）。竖直往下的视线在离外缘 t 处
// 往里偏开 |β(σ(t))|（β 见 shift_by），看到的是画面上深 s(t) = t + |β| 的地方。坡度往里减得越快，|β| 也减得越快，
// 一旦每走一个像素 |β| 少掉不止一个像素，s(t) 就倒着走——画面翻折了。折射率 1.33、厚度 44、倒角 53 时：
// 外缘看到深 33 处，往里走到 t ≈ 10 退到 18 再往回走；最外一圈是往里翻过来、压扁的倒像，
// t 从 5 到 16 那十来个像素全在看深 18–20 的两三个像素，拉成一整圈纯色。整块看起来是一圈色框围着一个原样的洞，不像玻璃。
// 现实里厚的圆边玻璃（玻璃珠）放在纸上确实会这样：纸在局部焦距之外，像就倒过来。可界面上的玻璃该像放大镜——纸始终在焦距以内，
// 像是正的、连续的、越往边上放得越大，字在倒角里也读得出来。所以截面反过来定：先定视线的落点，再由它解出坡度。
//
// - 落点偏开 |β| = T·r，r = R·q(x)：x = t/倒角宽度，q = 1 − smoothstep(x) = (1 − x)²(1 + 2x)。
//   q′(0) = 0：外缘是一道有限的斜坡（EDGE_SLOPE，约 70°，像水滴的接触角），贴边的那几个像素不被拉成一道；
//   q′(1) = q(1) = 0：坡度、放大倍数都连续地接到平的中间，交界处没有折痕。
// - 由 r 解坡度（解析的，不用迭代）：竖直的视线从坡度 tanθ 的面折进去，偏离竖直 δ = θ − θₜ，sinθₜ = sinθ/η。
//   sin(θ − δ) = sinθ/η 展开得 tanθ = sinδ/(cosδ − 1/η)，代 tanδ = r 就是 σ = r/(1 − √(1 + r²)/η)。
// - 不翻折的条件：ds/dt = 1 − (T·R/w)·|q′| ≥ MAG_MIN，|q′| 最大 1.5（x = ½）。所以 T·R ≤ (1 − MAG_MIN)·w/1.5：
//   偏开的上限跟着倒角宽度走，最多放大 1/MAG_MIN 倍。R 取 EDGE_SLOPE 那道坡的偏角与这个上限中小的那个：
//   没到上限时厚度、折射率越大偏得越多（和旧的一样随滑块变），到了上限就不再多偏——再多就要翻了，这是有意付的代价。
// - η 按色散最折的那一端（400nm，见 spectral_ends）定：同一张面，红端偏得比它少，各波长都不翻；
//   厚度用设置里的整份（u.optics.z）：显现时厚度从零长出来（fs 的 thick 乘了 a），偏得只会更少，面的形状不跟着变。
// - η → 1 时没有折射、翻不了，坡度直接取 EDGE_SLOPE·q（高光、光路还要这张面）。
// 保证的是截面（沿梯度线、直边上）。圆角里切向还会被压（J_TT = 1 − |β|/(r − t)，见 footprint），
// 窄的形状倒角比中轴还深时两侧的坡在中线上碰出一道脊，这两处仍按原样
const OLD_PROFILE: bool = true;
const EDGE_SLOPE: f32 = 2.75;
const MAG_MIN: f32 = 0.25;

fn profile_q(x: f32) -> f32 {
    let c = clamp(x, 0.0, 1.0);
    return 1.0 - c * c * (3.0 - 2.0 * c);
}

// 截面的坡度：x 为离边缘的深度（倒角宽度为 1，x ≥ 1 处是平的），bevel 为倒角宽度（逻辑像素）
fn profile_slope(x: f32, bevel: f32) -> f32 {
    if (OLD_PROFILE) {
        let v = 1.0 - clamp(x, 0.0, 1.0);
        let base = max(1.0 - v * v * v * v, 1e-4);
        return v * v * v * pow(base, -0.75);
    }
    let eta = spectral_ends(u.optics.x, u.optics.y).y;
    if (eta < 1.001) {
        return EDGE_SLOPE * profile_q(x);
    }
    let edge = -shift_by(EDGE_SLOPE, eta, 1.0);
    let r = min(edge, (1.0 - MAG_MIN) / 1.5 * bevel / max(u.optics.z, 1e-3)) * profile_q(x);
    return r / (1.0 - sqrt(1.0 + r * r) / eta);
}

// 截面的高度（以倒角宽度为单位）：旧截面是 H(x)；新截面没有闭式，坡度从外缘积到 x（辛普森，只有反射找倒影落点用）
fn profile_height(x: f32, bevel: f32) -> f32 {
    let c = clamp(x, 0.0, 1.0);
    if (OLD_PROFILE) {
        let v = 1.0 - c;
        return sqrt(sqrt(max(1.0 - v * v * v * v, 0.0)));
    }
    return c / 6.0 * (profile_slope(0.0, bevel) + 4.0 * profile_slope(0.5 * c, bevel) + profile_slope(c, bevel));
}

// 坡度向量 σ（朝外、下坡）的法线
fn slope_normal(s: vec2<f32>) -> vec3<f32> {
    return normalize(vec3<f32>(s, 1.0));
}

// 竖直向下的视线从坡度 σ（标量）的表面折进折射率 eta 的玻璃、走过厚度 thick 之后，沿下坡方向偏开多远（负的是往里）。
// 法线 n = (σ·dir, 1)/√(1 + σ²)，入射角的余弦 cᵢ = 1/√(1 + σ²)；折射光线 r = I/η + (cᵢ/η − cₜ)·n
fn shift_by(sigma: f32, eta: f32, thick: f32) -> f32 {
    let ci = inverseSqrt(1.0 + sigma * sigma);
    let si = sigma * ci;
    let k = 1.0 / eta;
    let ct = sqrt(max(1.0 - k * k * si * si, 0.0));
    let a = k * ci - ct;
    return thick * a * si / max(k - a * ci, 0.15);
}

// 视线按法线 n 折进折射率 eta 的玻璃后，在厚度 thick 处偏开多远（任意法线：叠上了水面的斜率）
fn bend(n: vec3<f32>, eta: f32, thick: f32) -> vec2<f32> {
    let r = refract(vec3<f32>(0.0, 0.0, -1.0), n, 1.0 / eta);
    return r.xy / max(-r.z, 0.15) * thick;
}

// 色散两端（700nm、400nm）的折射率：柯西公式 n(λ) = A + B/λ² 过 d 线的折射率，n_F − n_C = (n_d − 1)/阿贝数（再乘色散放大）
fn spectral_ends(ior: f32, abbe: f32) -> vec2<f32> {
    let b = DISPERSION_GAIN * (ior - 1.0) / max(abbe, 1.0) / (1.0 / (LAMBDA_F * LAMBDA_F) - 1.0 / (LAMBDA_C * LAMBDA_C));
    let at = 1.0 / (LAMBDA_D * LAMBDA_D);
    return vec2<f32>(max(ior + b * (1.0 / (LAMBDA_RED * LAMBDA_RED) - at), 1.0), ior + b * (1.0 / (LAMBDA_BLUE * LAMBDA_BLUE) - at));
}

// 非偏振光从空气射进折射率 eta 的介质的反射率（精确的菲涅尔公式，s、p 两个偏振各一半）
fn fresnel(ci: f32, eta: f32) -> f32 {
    let c = clamp(ci, 0.0, 1.0);
    let ct = sqrt(max(1.0 - (1.0 - c * c) / (eta * eta), 0.0));
    let rs = (c - eta * ct) / (c + eta * ct);
    let rp = (eta * c - ct) / (eta * c + ct);
    return 0.5 * (rs * rs + rp * rp);
}

// 此处高度场的几何：离边缘的深度、朝外的单位方向与切向、坡度，以及折射映射的雅可比要用的二阶导数
struct Geo {
    // 距离（按梯度长度归一，覆盖度的抗锯齿用）、深度 −d（逻辑像素，高度场用）
    d: f32,
    t: f32,
    // 梯度的长度（融合处不到 1，颈部正中为 0）、朝外的单位方向、切向
    glen: f32,
    dir: vec2<f32>,
    tan: vec2<f32>,
    // 黑塞矩阵在法向、切向上的分量（真距离场 hdd = hdt = 0，htt/glen 是等值线的曲率）
    hdd: f32,
    hdt: f32,
    htt: f32,
    // 梯度线走到中轴的深度（见 Field）
    m: f32,
}

// 平的地方与玻璃外面：没有坡，用不到方向
fn flat_geo(d: f32) -> Geo {
    return Geo(d, -d, 1.0, vec2<f32>(0.0), vec2<f32>(0.0), 0.0, 0.0, 0.0, 1e5);
}

fn geometry(f: Field) -> Geo {
    let gl = length(f.g);
    let dir = select(vec2<f32>(0.0), f.g / gl, gl > 1e-6);
    let tn = vec2<f32>(-dir.y, dir.x);
    let hd = f.h * dir;
    return Geo(f.d / max(gl, 0.1), -f.d, gl, dir, tn, dot(dir, hd), dot(tn, hd), dot(tn, f.h * tn), f.m);
}

// 深度 t 处的坡度（标量）：H′(t/bevel)·|∇d|（H′ 见 profile_slope）
fn slope_at(t: f32, bevel: f32, glen: f32) -> f32 {
    return profile_slope(max(t, 0.0) / bevel, bevel) * glen;
}

// 折射映射 q(p) = p + β(σ(p))·dir 的足迹：屏幕上挪一个设备像素（x、y 两个方向），读背景的位置挪多远（设备像素），
// 两列张成的平行四边形就是这个像素在背景上盖住的那块。坡度向量 σ⃗ = H′·∇d，它的导数 M = H′·∇²d − (H″/bevel)·∇d∇dᵀ
// 是高度场的曲率；B(σ⃗) = β(|σ⃗|)·σ⃗/|σ⃗| 的导数是 β′·DDᵀ + (β/σ)·TTᵀ，J = I + ∂B/∂σ⃗ · M。在法向 D、切向 T 上：
//   J_TT = 1 + β·htt/|g|（等值线的曲率：圆角里 1/(r − t)，倒角往里偏时切向被压扁、太偏时整个翻过来）
//   J_TD = β·htd/|g|，J_DT = β′·H′·hdt（只有融合处不为 0）
//   J_DD 取割线：这个像素往外、往里各半个设备像素处的 β 之差（外缘一个像素之内压缩率差好几倍，单点的导数不够）
// 返回 [J·eₓ, J·e_y]
fn footprint(g: Geo, bevel: f32, eta: f32, thick: f32) -> mat2x2<f32> {
    let h = 0.5 / u.scale;
    let sigma = slope_at(g.t, bevel, g.glen);
    let b = shift_by(sigma, eta, thick);
    // 两头的深度、梯度长度都按一阶展开（∂t/∂D = −|g|，∂|g|/∂D = hdd），不再求两次距离场
    let so = slope_at(g.t - h * g.glen, bevel, max(g.glen + h * g.hdd, 0.0));
    let si = slope_at(g.t + h * g.glen, bevel, max(g.glen - h * g.hdd, 0.0));
    let jdd = 1.0 + (shift_by(so, eta, thick) - shift_by(si, eta, thick)) * u.scale;
    // β/σ 在 σ → 0 时的极限 β′(0) = thick·(1/η − 1)：颈部正中梯度为零，那里的切向一项仍连续
    let ratio = select(b / max(sigma, 1e-6), thick * (1.0 / eta - 1.0), sigma < 1e-4);
    let s0 = profile_slope(g.t / bevel, bevel);
    let jtt = 1.0 + ratio * s0 * g.htt;
    let jtd = ratio * s0 * g.hdt;
    let e = 1e-3 * (1.0 + sigma);
    let db = (shift_by(sigma + e, eta, thick) - shift_by(max(sigma - e, 0.0), eta, thick)) / (sigma + e - max(sigma - e, 0.0));
    let jdt = db * s0 * g.hdt;
    let dd = g.dir;
    let tt = g.tan;
    // J·e = e + D·[(J_DD − 1)(D·e) + J_DT(T·e)] + T·[J_TD(D·e) + (J_TT − 1)(T·e)]
    let col = vec2<f32>(1.0, 0.0);
    let ja = col + dd * ((jdd - 1.0) * dd.x + jdt * tt.x) + tt * (jtd * dd.x + (jtt - 1.0) * tt.x);
    let jb = col.yx + dd * ((jdd - 1.0) * dd.y + jdt * tt.y) + tt * (jtd * dd.y + (jtt - 1.0) * tt.y);
    return mat2x2<f32>(ja, jb);
}

// 光谱上从红端到 f 的累积权重（rgb），f 在 [0, 1] 之外夹到两端
fn spectral_cdf(f: f32) -> vec3<f32> {
    return textureSampleLevel(t_spectrum, s_bg, vec2<f32>((clamp(f, 0.0, 1.0) * 64.0 + 0.5) / 65.0, 0.5), 0.0).rgb;
}

// 倒角处折射进来的画面：这个像素盖住的那块背景（足迹，两列 ja、jb，见 footprint）在整段光谱上的积分。
// o_red、o_blue 是两端波长读的偏移，中间的按折射率线性插值（色散只差百分之几的折射率，位移几乎是线性的）。
// 色散只沿一个方向把画面错开（没有水面时就是法向），足迹在倒角上也是沿法向拉得最长：沿这根轴，
// 读到的是背景与“足迹 ⊗ 光谱”这个核的一维卷积。轴上等距取 n 个点（覆盖足迹与色散两段长度之和，每设备像素约一个，3..12），
// 每个点读一次背景、三个通道一起用：第 j 个点代表轴上 [y − w/2, y + w/2] 这一窗（w = 足迹 + 点距），
// 它在某个通道的权重是落进这一窗的那段光谱的权重，由累积权重两头相减精确得到。旧的做法每次取样只算一个波长、只喂一两个通道，
// 外缘一个像素挤进十几个像素的画面时，每个通道只分到三四个点，色散成一片噪点。垂直于轴的那点宽度按黄金分割错开。
// 在线性光里加权：一道白边挤进一个像素、彩虹的几种颜色叠在一起，都按光的能量相加。线性光按 gamma 2 换算（平方、开方）：
// 两头互逆，颜色均匀的地方与倒角外原样透出的画面逐位一致，又省掉每次取样三个 pow；与 sRGB 曲线的差只在权重上，看不出来
// 照亮之后的画面也在同一组点上积分：每个点在光照图里读照度乘上去（足迹里的照度先平均，焦散透过倒角压缩的那一条不闪）。
// 返回 (没照亮的, 照亮的)
struct Seen {
    plain: vec3<f32>,
    lit: vec3<f32>,
}

// 透过玻璃落在 p + o_red … p + o_blue（红端到蓝端，逻辑像素）上看到的画面：折过的（bent）按足迹 j 与光谱积分（见 refracted），
// 没折的读那一点。也按光路被照亮（光照图），提亮的部分柔和地趋向白（见 brighten）
fn seen_at(p: vec2<f32>, o_red: vec2<f32>, o_blue: vec2<f32>, j: mat2x2<f32>, bent: bool) -> vec3<f32> {
    var c: vec3<f32>;
    if (bent) {
        let seen = refracted(p, o_red, o_blue, j[0], j[1]);
        c = seen.plain;
        if (u.lmap.w > 0.5) {
            c = brighten(c, seen.lit * seen.lit / max(c * c, vec3<f32>(1e-5)));
        }
    } else {
        c = tex(p + o_red);
        if (u.lmap.w > 0.5) {
            c = brighten(c, light_at(p + o_red));
        }
    }
    return c;
}

fn refracted(p: vec2<f32>, o_red: vec2<f32>, o_blue: vec2<f32>, ja: vec2<f32>, jb: vec2<f32>) -> Seen {
    let disp = (o_blue - o_red) * u.scale;
    let spread = length(disp);
    let la = length(ja);
    let lb = length(jb);
    let longest = select(jb / max(lb, 1e-6), ja / max(la, 1e-6), la >= lb);
    let axis = select(longest, disp / spread, spread > 1e-3);
    let side = vec2<f32>(-axis.y, axis.x);
    // 足迹在轴上、轴外各伸多长（设备像素）：双线性本身盖住一个纹素，只把超出的部分铺开
    let along = max(abs(dot(ja, axis)) + abs(dot(jb, axis)) - 1.0, 0.0);
    let across = max(abs(dot(ja, side)) + abs(dot(jb, side)) - 1.0, 0.0);
    let reach = along + spread;
    let n = clamp(ceil((reach + 1.0) * (across + 1.0)), 3.0, 12.0);
    let gap = reach / n;
    let half_win = 0.5 * (along + gap);
    // 没有色散时每个点三个通道一样重（窗口盖住整段光谱）
    let dispersed = spread > 1e-3;
    let per = 1.0 / max(spread, 1e-3);
    let lit = u.lmap.w > 0.5;
    var sum = vec3<f32>(0.0);
    var sum_lit = vec3<f32>(0.0);
    var total = vec3<f32>(0.0);
    for (var j = 0.0; j < n; j += 1.0) {
        let y = (j + 0.5) * gap - 0.5 * along;
        let w = select(vec3<f32>(1.0), spectral_cdf((y + half_win) * per) - spectral_cdf((y - half_win) * per), dispersed);
        let off = (fract(0.5 + j * 0.6180339887) - 0.5) * across;
        let q = p + o_red + (axis * y + side * off) / u.scale;
        let c = tex(q);
        sum += c * c * w;
        if (lit) {
            // 光照图描述的是光走到的那一层（LIGHT_DEPTH 成的深度）：视线穿过那一层时只偏开这么多。按整个偏移去读的话，
            // 窄的玻璃（输入框、设置里的一格）在陡的角上看到的是对面边外的投影，一个个灰色的小卷角
            sum_lit += c * c * w * light_at(p + (q - p) * LIGHT_DEPTH);
        }
        total += w;
    }
    let norm = 1.0 / max(total, vec3<f32>(1e-3));
    let plain = sqrt(max(sum * norm, vec3<f32>(0.0)));
    return Seen(plain, select(plain, sqrt(max(sum_lit * norm, vec3<f32>(0.0))), lit));
}

// 法线在一个设备像素里转过的角度的方差（盒形像素，Δ²/12）：法向那一项取像素两头法线倾角之差，切向那一项是等值线的曲率乘倾斜
fn normal_spread(g: Geo, bevel: f32) -> f32 {
    let h = 0.5 / u.scale;
    let so = slope_at(g.t - h * g.glen, bevel, g.glen);
    let si = slope_at(g.t + h * g.glen, bevel, g.glen);
    let dn = atan(so) - atan(si);
    let sigma = slope_at(g.t, bevel, g.glen);
    let dt = sigma * inverseSqrt(1.0 + sigma * sigma) * abs(g.htt) / max(g.glen, 1e-3) / u.scale;
    return (dn * dn + dt * dt) / 12.0;
}

// ———— 光 ————

// 主光源：方位即光照方向（u.look.w，0 朝右、逆时针，屏幕的 y 朝下），离天顶 KEY_ZENITH，角半径 KEY_RADIUS（一大块柔光，不是点光：
// 投影与焦散的边按它晕开）。只用于光路（投影与焦散）
const KEY_ZENITH: f32 = 0.42;
const KEY_RADIUS: f32 = 0.25;
// 光走到画面上的深度是厚度的几成。厚度是折射看上去有多深（用户调的透镜强度），照它走的话玻璃像悬在内容上方一大截：
// 投影离得远、倒角把光推开的暗带有二十来个像素宽、半影又硬，白底上是一圈生硬的灰框，小按钮整个变成一块偏开的灰方块。
// 按四成走，投影贴着玻璃、暗带收成一道细边，聚光照样落在倒角里
const LIGHT_DEPTH: f32 = 0.4;
// 玻璃外面的投影（见 drop_shadow）：把玻璃当作悬在画面上方 LIFT 处的一块板，画面被两种光照着：
// - 四面八方来的环境光（天光、屋里的漫射）：板挡掉的那部分按形状因子算——平行的半平面边缘外 d 处被挡住
//   ½(1 − d/√(d² + LIFT²))，边上一半、往外按平方衰减。贴着边最暗、拖一条很长很淡的尾巴，这就是东西放在桌上时
//   底下那圈“接地”的暗；高斯的影子尾巴掉得太快，一圈均匀的灰雾，像 CSS 的 box-shadow
// - 主光源（方位即光照方向、离天顶 KEY_ZENITH、角半径 KEY_RADIUS 的一块柔光）：影子背着光挪开 LIFT·tan(天顶角)，
//   半影按光源的角半径在 LIFT 这么高处铺开的宽度（高斯近似）
// 两者按 SHADOW_KEY 分；最深处浅色、深色页面上各压暗这么多（再乘投影强度）。
// 尾巴伸到 40 以外只剩 2%（再乘强度不到千分之五），比绘制范围多出的那一圈（glass.rs 的 GLASS_MARGIN）小
const LIFT: f32 = 8.0;
const SHADOW_KEY: f32 = 0.5;
const SHADOW_LIGHT: f32 = 0.24;
const SHADOW_DARK: f32 = 0.45;
// 反射里的柔光箱：低一些、大一些（离天顶 HL_ZENITH、角半径 HL_RADIUS），亮度按高光强度乘 HL_GAIN
// （它比画面亮得多：平的玻璃只反射百分之二，倒角上落进它的那一弧才看得见）
const HL_ZENITH: f32 = 1.15;
const HL_RADIUS: f32 = 0.35;
const HL_GAIN: f32 = 18.0;
// 对面那一侧的补光（环境里另一扇窗，比主光暗）
const HL_FILL: f32 = 0.35;
// 光路沿梯度线把一侧倒角分成几段铺光：旧截面按深度的平方加密（外缘坡度变得最快），新截面外缘是一道缓坡、坡度在倒角中间变得最快，等分
const SEGMENTS: i32 = 8;
// 焦散的三个通道各按光谱上哪一点的折射率走（折射率在 700nm、400nm 两端之间的位置：红、绿、蓝按配色函数加权的重心）
const CHANNEL_F: vec3<f32> = vec3<f32>(0.17, 0.5, 0.83);

// Abramowitz–Stegun 7.1.26（同 silky_flat 的 shaders.wgsl 的 erf2）
fn erf1(x: f32) -> f32 {
    let a = abs(x);
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let p = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    return sign(x) * (1.0 - p * exp(-a * a));
}

// 玻璃外面 p 处的投影（压暗的比例，未乘投影强度）：环境光被挡掉的形状因子，加上主光源的柔影（见 LIFT 处的说明）。
// 圆角矩形按距离场近似：凸的圆角外面实际挡得少一些，差别在尾巴上，看不出来。光路自己算出的暗边只有几个像素的半影
// （光源再大也大不过它的角半径），白底上是一圈生硬的灰框，像把玻璃剪下来贴上去的，所以玻璃外面的暗由这里来，
// 光照图在外面只留聚光的亮（见 fs）
fn drop_shadow(p: vec2<f32>, d0: f32, dark: f32) -> f32 {
    let d = max(d0, 0.0);
    let ambient = 1.0 - d * inverseSqrt(d * d + LIFT * LIFT);
    let shift = LIFT * tan(KEY_ZENITH);
    let sigma = max(LIFT * KEY_RADIUS / cos(KEY_ZENITH), 0.5);
    let ds = scene_lite(p + toward_light() * shift).x;
    let key = 0.5 - 0.5 * erf1(ds * (0.70710678 / sigma));
    if (NO_SHADOW) { return 0.0; }
    if (OLD_SHADOW) {
        let ds0 = scene_lite(p + toward_light() * 5.0).x;
        let key0 = 0.5 - 0.5 * erf1(ds0 * (0.70710678 / 9.0));
        let contact = exp(-max(d0, 0.0) / 3.0);
        return mix(0.2, 0.42, dark) * mix(contact, key0, 0.7);
    }
    return mix(SHADOW_LIGHT, SHADOW_DARK, dark) * mix(ambient, key, SHADOW_KEY);
}
const OLD_SHADOW: bool = false;
const NO_SHADOW: bool = false;

// 朝着光源的方向（屏幕平面上，单位长）
fn toward_light() -> vec2<f32> {
    return vec2<f32>(cos(u.look.w), -sin(u.look.w));
}

// 主光源的光线（朝下走）
fn light_ray() -> vec3<f32> {
    return vec3<f32>(-toward_light() * sin(KEY_ZENITH), -cos(KEY_ZENITH));
}

// 半影：主光源的角半径走过厚度 thick 在画面上铺开的半宽（逻辑像素）
fn penumbra(thick: f32) -> f32 {
    let c = cos(KEY_ZENITH);
    return max(thick * KEY_RADIUS / (c * c), 0.25);
}

// 一束光（每个通道一个折射率）穿过法线 n 的表面、在玻璃里走过厚度 thick 之后的落点，只要沿 d 的分量（逻辑像素）与透过率。
// 折射光线 r = v/η + (c/η − cₜ)·n，c = −v·n；表面背着光（c ≤ 0）的地方光进不来。
// 只按红、蓝两端的折射率求，绿的取两者之间（CHANNEL_F 里绿在正中，色散不过百分之几的折射率，落点对它是线性的）；
// 透过率按绿的算（各波长的菲涅尔差不到千分之一）。三个通道各求一遍的话铺光要多花三成
struct Landing {
    along: vec3<f32>,
    through: vec3<f32>,
}

fn landing(v: vec3<f32>, n: vec3<f32>, d: vec2<f32>, eta: vec3<f32>, thick: f32) -> Landing {
    // 背着光的地方透过率为 0，落点仍按掠射（c → 0）的折射方向算：一段光的两头落点要连续，
    // 否则头一段照到的光被线性插值抹到一个不相干的位置上（对着光度追踪的真值，背光那侧的暗边因此偏开一两个像素）
    let c0 = -dot(v, n);
    let c = max(c0, 1e-4);
    let k = 1.0 / eta.xz;
    let ct = sqrt(max(1.0 - k * k * (1.0 - c * c), vec2<f32>(0.0)));
    let a = k * c - ct;
    let rd = k * dot(v.xy, d) + a * dot(n.xy, d);
    let rz = k * v.z + a * n.z;
    let ends = rd / max(-rz, vec2<f32>(0.15)) * thick;
    return Landing(vec3<f32>(ends.x, 0.5 * (ends.x + ends.y), ends.y), vec3<f32>(select(0.0, 1.0 - fresnel(c, eta.y), c0 > 1e-4)));
}

// 一段光在 s0 处的照度：玻璃上长 len 的一段，光按线性落在 [sa, sb] 上（三个通道各一段）、透过率 rho，再按半影的钟形核
// （smoothstep(−w, w) 的导数，宽 2w）铺开：核在这一段上的积分就是两头 smoothstep 之差，除以段长就是线密度。
// 段落得几乎重合（光聚成一点）时取极限：核在那一点的值 × 光的长度。折叠处两段叠在一起，照度自然相加，也不会无穷亮
fn splat(sa: vec3<f32>, sb: vec3<f32>, len: f32, rho: vec3<f32>, s0: vec3<f32>, w: f32) -> vec3<f32> {
    let lo = min(sa, sb) - s0;
    let hi = max(sa, sb) - s0;
    let span = hi - lo;
    let mid = 0.5 * (lo + hi) / w;
    let point = 0.75 * max(1.0 - mid * mid, vec3<f32>(0.0)) / w;
    let spread = (smoothstep(vec3<f32>(-w), vec3<f32>(w), hi) - smoothstep(vec3<f32>(-w), vec3<f32>(w), lo)) / max(span, vec3<f32>(1e-6));
    return rho * len * select(spread, point, span < vec3<f32>(1e-3 * w));
}

// 一侧倒角（朝外的方向 d，深度 0..len）的光落在 s0 处的照度。落点的深度 s(t) = t − (落点偏开 − 平处偏开)·d（以平处那份光为参照）；
// 对面那一侧（far = 2·中轴深度、flip = −1）的落点按 far − s 翻过来。kappa 为深度 0 那条等值线的曲率：
// 圆角处光从半径 R − t 的弧落到 R − s 的弧上，线密度再乘弧长之比（光往圆心聚，圆角亮带更亮）
fn side_light(v: vec3<f32>, d: vec2<f32>, eta: vec3<f32>, thick: f32, flat_d: vec3<f32>, bevel: f32, glen: f32, len: f32, s0: vec3<f32>, w: f32, kappa: f32, far: f32, flip: f32) -> vec3<f32> {
    var e = vec3<f32>(0.0);
    var ta = 0.0;
    let la0 = landing(v, slope_normal(d * slope_at(0.0, bevel, glen)), d, eta, thick);
    // 沿线走 t 个像素，距离场（融合处走得慢）只降 t·glen
    var sa = -(la0.along - flat_d);
    var ra = la0.through;
    for (var i = 1; i <= SEGMENTS; i += 1) {
        let f = f32(i) / f32(SEGMENTS);
        let tb = len * select(f, f * f, OLD_PROFILE);
        let lb = landing(v, slope_normal(d * slope_at(tb * glen, bevel, glen)), d, eta, thick);
        let sb = tb - (lb.along - flat_d);
        let tm = 0.5 * (ta + tb);
        let sm = 0.5 * (sa + sb);
        let arc = abs(1.0 - kappa * tm) / max(abs(1.0 - kappa * sm), vec3<f32>(0.25));
        e += splat(far + flip * sa, far + flip * sb, tb - ta, 0.5 * (ra + lb.through) * arc, s0, w);
        ta = tb;
        sa = sb;
        ra = lb.through;
    }
    return e;
}

// 一条梯度线（朝外的方向 d）上各处落下的光在 s0（沿这条线的深度，三个通道各一个）处的照度：
// 外面的空气（落在 s < −(空气偏移 − 平处偏移) 的一段）、本侧倒角（深度 0..min(倒角, tm)）、平的中间、
// 对面（opp 为 true：这条线一直穿到对面的边，对面在 2·tm 处，按镜像落光）。tm 为这条线管到哪一深度（中轴）：
// 过了它的玻璃归别的边管，倒角的光沿各自的梯度线走、落不到这条线上；平的那部分原地落下——
// cut 为 true 时由相邻那条线算（见 irradiance），否则这里把平处一直算下去（圆角的圆心、靠角的直边上，过了中轴也是平的玻璃）
// end_shift：管到的尽头按通道各挪多少（尽头在斜线上时，它就是 q 在相邻那条线上的深度，那条线的深度按通道挪了多少它就挪多少，
// 两条线的平处在斜线上才严丝合缝地接上，不留一道彩线）
// 沿线的位置都按像素算：倒角宽度、中轴深度是距离场的值，融合处距离场比真实距离走得慢（梯度长 glen 不到 1），要除以它
fn line_light(v: vec3<f32>, d: vec2<f32>, eta: vec3<f32>, thick: f32, flat_d: vec3<f32>, flat_t: vec3<f32>, air_d: f32, bevel_d: f32, glen: f32, tm0: f32, opp: bool, cut: bool, end_shift: vec3<f32>, kappa: f32, s0: vec3<f32>, w: f32) -> vec3<f32> {
    let tm = max(tm0, 0.5) / glen;
    let bevel = bevel_d / glen;
    let len = min(bevel, tm);
    let lo = vec3<f32>(-w);
    let hi = vec3<f32>(w);
    var e = smoothstep(lo, hi, -(air_d - flat_d) - s0);
    e += side_light(v, d, eta, thick, flat_d, bevel_d, glen, len, s0, w, kappa, 0.0, 1.0);
    let far = 2.0 * tm;
    // 平的中间：s = t，到这条线管的尽头为止（对面的边也归它管时到对面倒角为止）
    if (opp || cut) {
        if (tm > bevel) {
            let end = select(vec3<f32>(tm) + end_shift, vec3<f32>(far - bevel), opp);
            e += flat_t * (smoothstep(lo, hi, end - s0) - smoothstep(lo, hi, vec3<f32>(bevel) - s0));
        }
    } else {
        e += flat_t * (1.0 - smoothstep(lo, hi, vec3<f32>(bevel) - s0));
    }
    // 对面的倒角与空气（够得着这里才算）
    if (opp && far - (len + thick + 2.0 * w) < max(s0.x, max(s0.y, s0.z))) {
        e += side_light(v, -d, eta, thick, -flat_d, bevel_d, glen, len, s0, w, 0.0, far, -1.0);
        e += 1.0 - smoothstep(lo, hi, far + (-air_d + flat_d) - s0);
    }
    return e;
}

// 离 q 最近的那块形状（x 为序号，y 为到它的距离）
fn nearest_shape(q: vec2<f32>) -> vec2<f32> {
    var best = 0;
    var d = 1e5;
    let n = i32(u.count);
    for (var i = 0; i < 8; i += 1) {
        if (i >= n) {
            break;
        }
        let di = shape_field(q, i).d;
        if (di < d) {
            d = di;
            best = i;
        }
    }
    return vec2<f32>(f32(best), d);
}

// 一块圆角矩形里，q 所在的梯度线与另一条：
// - 边上的梯度线若一直穿到对面的边（中轴是中间那一段）则 opp；否则它在 45° 的斜线上到头，斜线那边归相邻的边管；
// - 在四个圆角都退进去之后的那块矩形里（两条边的深度都比圆角深），过 q 垂直于相邻那条边的线上也有光落过来：
//   那条边的倒角把光沿它自己的法线折过来。perp 为那条线朝外的方向、q 在它上面的深度、它管到哪一深度、它是否穿到对面
// wedge 为离圆角那一块（四条边都退进 r 之后剩下的角）有多远（在里面为正）、radius 为圆角半径：
// 圆角里光沿半径往圆心聚，直边上不聚，两者在边界上按半影宽度渐变（真实的光在那里也被半影抹开，不是一道硬线）
struct BoxLines {
    opp: bool,
    has_perp: bool,
    perp: vec2<f32>,
    perp_t: f32,
    perp_m: f32,
    perp_opp: bool,
    wedge: f32,
    radius: f32,
}

fn box_lines(q: vec2<f32>, i: i32) -> BoxLines {
    let c = q - u.rects[i].xy;
    let b = u.rects[i].zw;
    let r = min(u.shapes[i].x, min(b.x, b.y));
    let a = abs(c);
    let w = a - b + r;
    let wedge = min(w.x, w.y);
    if (u.shapes[i].w > 0.0) {
        return BoxLines(true, false, vec2<f32>(0.0), 0.0, 0.0, false, wedge, r);
    }
    let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), c >= vec2<f32>(0.0));
    if (all(w > vec2<f32>(0.0))) {
        return BoxLines(false, false, vec2<f32>(0.0), 0.0, 0.0, false, wedge, r);
    }
    let along_x = w.x > w.y;
    // 本线：x 边（along_x）穿到对面要 b.y − |y| > b.x
    let opp = select(b.x - a.x > b.y, b.y - a.y > b.x, along_x);
    let inner = all(w <= vec2<f32>(0.0));
    let perp = select(vec2<f32>(s.x, 0.0), vec2<f32>(0.0, s.y), along_x);
    let perp_t = select(b.x - a.x, b.y - a.y, along_x);
    let perp_m = select(min(b.y - a.y, b.x), min(b.x - a.x, b.y), along_x);
    let perp_opp = select(b.y - a.y > b.x, b.x - a.x > b.y, along_x);
    return BoxLines(opp, inner, perp, perp_t, perp_m, perp_opp, wedge, r);
}

// 主光源在底下的画面上 q 处的照度（没被玻璃挡的地方为 1）：光穿过玻璃（见文件开头的“光路”）。
// widen 为额外的核宽（逻辑像素）：透过倒角看过来时一个像素盖住画面上一长条，照度按足迹预先平均（见 fs）。
// 按梯度线一维地算（见 line_light）：直边上这是精确的（沿边平移不变）；圆角按弧长之比修正；融合处按 q′ 的梯度长度把坡放缓；
// 靠近角的地方再加上相邻那条边的线（两条线各管各的玻璃，平的那份光只算一次，在斜线两边连续）
fn irradiance(q: vec2<f32>, widen: f32, ends: vec2<f32>, thick: f32) -> vec3<f32> {
    let v = light_ray();
    let eta = mix(vec3<f32>(ends.x), vec3<f32>(ends.y), CHANNEL_F);
    let toward = toward_light();
    let flat = landing(v, vec3<f32>(0.0, 0.0, 1.0), toward, eta, thick);
    // 平处的偏移沿光的方位（取绿的做参照找梯度线）、空气里的偏移
    let o_green = toward * flat.along.y;
    let o_air = v.xy / -v.z * thick;
    let qp = q - o_green;
    let lite = scene_lite(qp);
    let bevel = max(u.optics.w * lite.z, 1.0);
    let w = sqrt(penumbra(thick) * penumbra(thick) + widen * widen);
    let reach = bevel + thick + 2.0 * w;
    if (lite.x < -reach) {
        return flat.through;
    }
    if (lite.x > reach) {
        return vec3<f32>(1.0);
    }
    let g = geometry(scene(qp));
    let near = nearest_shape(qp);
    let lines = box_lines(qp, i32(near.x));
    // 融合的颈部：那里是并集的距离场说了算，最近那块的边、对面、圆角都不作数（按它算的话两块之间的桥上平白多出对面倒角的一道亮带）。
    // 离最近那块的距离与并集的差开始变大时，渐渐换成只沿并集梯度线的一条线（平处一直平下去）
    let merged = smoothstep(0.25, 3.0, abs(near.y - lite.x));
    let d = g.dir;
    // 各通道平处偏移沿 d 的分量；q′ 的深度按通道各挪一点
    let flat_d = flat.along * dot(toward, d);
    let glen = max(g.glen, 0.25);
    let s0 = vec3<f32>(g.t / glen) + (flat_d - flat_d.y);
    // 深度 0 那条等值线的曲率：靠近圆角时按圆角渐变（见 BoxLines），别处取融合后的距离场（颈部是凹的，光散开）
    let kl = g.htt / max(g.glen, 1e-3);
    var kappa = kl / max(1.0 + kl * g.t / glen, 0.05);
    if (lines.wedge > -w && lines.radius > 0.5) {
        kappa = smoothstep(-w, w, lines.wedge) / lines.radius;
    }
    var plain = vec3<f32>(0.0);
    if (merged < 1.0) {
        let pd = lines.perp;
        let flat_p = flat.along * dot(toward, pd);
        let near_perp = lines.has_perp && lines.perp_t < reach + lines.perp_m;
        let shift_p = select(vec3<f32>(0.0), flat_p - flat_p.y, near_perp);
        plain = line_light(v, d, eta, thick, flat_d, flat.through, dot(o_air, d), bevel, glen, g.m, lines.opp, near_perp, shift_p, kappa, s0, w);
        if (near_perp) {
            let sp = vec3<f32>(lines.perp_t) + (flat_p - flat_p.y);
            plain += line_light(v, pd, eta, thick, flat_p, flat.through, dot(o_air, pd), bevel, 1.0, lines.perp_m, lines.perp_opp, true, flat_d - flat_d.y, 0.0, sp, w);
        }
    }
    var neck = vec3<f32>(0.0);
    if (merged > 0.0) {
        neck = line_light(v, d, eta, thick, flat_d, flat.through, dot(o_air, d), bevel, glen, max(g.m, bevel), false, false, vec3<f32>(0.0), kl / max(1.0 + kl * g.t / glen, 0.05), s0, w);
    }
    return mix(plain, neck, merged);
}

// 反射（高光开着时）：表面按精确的菲涅尔反射率 F 反射周围，透过去的光相应少 F。反射光线 R = reflect(↓, n)：
// - 朝下的（倒角最陡的一圈，坡度大于 1）落到玻璃旁边的画面上，离这里 L = 高度·|R_xy|/|R_z|：越靠外缘落得越近，越往里越远、越模糊；
// - 朝上的贴着地平线还是远处的画面，越往上越是环境的底色（浅色页面是亮的天光，深色页面是暗的）；
// - 再加上柔光箱的镜面反射：R 落进它的角半径里就亮（迎光那侧倒角上一道随曲率拐弯的亮弧），光斑按法线在像素里转过的角度的方差放宽、
//   峰值按面积压低（反射把角度放大两倍，方差乘 4）。
// spread 为法线的方差（见 normal_spread）。返回 (环境色, F)
fn reflection(p: vec2<f32>, n: vec3<f32>, dir: vec2<f32>, t: f32, x: f32, bevel: f32, ior: f32, spread: f32) -> vec4<f32> {
    let nl = length(n.xy);
    let rd = select(dir, n.xy / nl, nl > 1e-5);
    let rz = 2.0 * n.z * n.z - 1.0;
    let rxy = 2.0 * n.z * nl;
    let sky = mix(vec3<f32>(0.94, 0.96, 0.99), vec3<f32>(0.04, 0.05, 0.07), u.mode.x);
    var env = sky;
    let up = smoothstep(-0.05, 0.45, rz);
    if (up < 1.0) {
        let h = bevel * profile_height(x, bevel);
        let reach = select(3.0 * bevel, min(h * rxy / max(-rz, 1e-3), 3.0 * bevel), rz < 0.0);
        let at = p + rd * max(reach, t + 0.5);
        // 落得越远，同一个像素扫过的范围越大：沿切向散开取 4 个点
        let side = vec2<f32>(-rd.y, rd.x) * (0.5 + reach * 0.2);
        let c = (tex(at - side * 0.75) + tex(at - side * 0.25) + tex(at + side * 0.25) + tex(at + side * 0.75)) * 0.25;
        env = mix(c, sky, up);
    }
    let l3 = vec3<f32>(toward_light() * sin(HL_ZENITH), cos(HL_ZENITH));
    let f3 = vec3<f32>(-l3.xy, l3.z);
    let r3 = vec3<f32>(rd * rxy, rz);
    let a2 = HL_RADIUS * HL_RADIUS + 4.0 * spread;
    let lobe = (exp((dot(r3, l3) - 1.0) / a2) + HL_FILL * exp((dot(r3, f3) - 1.0) / a2)) * (HL_RADIUS * HL_RADIUS / a2);
    env += vec3<f32>(lobe * u.look.x * HL_GAIN);
    return vec4<f32>(env, fresnel(n.z, ior));
}

// 毛玻璃透出的颜色。at 见 scene_lite，rip 见 ripple。没有折射与色散：透出的画面就是此处模糊过的画面
fn frosted(p: vec2<f32>, pos: vec2<f32>, at: vec3<f32>, rip: vec3<f32>) -> vec3<f32> {
    // 水面起伏时，透出的模糊画面跟着斜率挪一点，浪峰亮、浪谷暗
    var c = tex_soft(p - rip.xy * u.fluid.x * 6.0) * caustic(rip.z);
    let l = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    c = mix(vec3<f32>(l), c, u.frost.y);
    c = legible(mix(c, u.tint.rgb, u.look.y), at.z);
    // 颗粒：每个设备像素一个随机数，不随玻璃移动
    let grain = fract(sin(dot(pos, vec2<f32>(12.9898, 78.233))) * 43758.5453) - 0.5;
    c += vec3<f32>(grain * u.frost.z * 0.1);
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

// 画面（gamma 编码）在线性光里乘上 e（按 gamma 2 换算）：压暗照原样乘；提亮的部分柔和地趋向白（焦散聚出来的光比画面亮得多，
// 硬切到 1 会是一块死白、还丢了颜色），没被照亮的地方逐位不变
fn brighten(c: vec3<f32>, e: vec3<f32>) -> vec3<f32> {
    let lin = c * c;
    let out = lin * e;
    let room = max(1.0 - lin, vec3<f32>(1e-4));
    let up = lin + room * (1.0 - exp(-(out - lin) / room));
    return sqrt(select(out, up, out > lin));
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = pos.xy / u.scale;
    // 显现：厚度、遮罩、着色、高光、投影都按它长出来（见 clear）
    let a = u.light.x;
    let lite = scene_lite(p);
    let at = lite.yzw;
    let ior = u.optics.x;
    let thick = u.optics.z * a;
    let dark = u.mode.x;
    let bevel = max(u.optics.w * at.y, 1.0);
    // 倒角那一圈（连同外缘抗锯齿的那个像素）才要梯度与黑塞
    var g = flat_geo(lite.x);
    if (lite.x < 0.5 / u.scale + 1e-3 && -lite.x < bevel) {
        g = geometry(scene(p));
    }

    let t = max(g.t, 0.0);
    let x = t / bevel;
    var n = slope_normal(g.dir * slope_at(t, bevel, g.glen));
    // 水面：涟漪的斜率叠到法线上（平的中间也跟着折射），曲率聚出焦散。它让读的位置多挪的那一截按 2×2 差分求足迹：
    // 水面是格子上的样条插值，平缓，差分够准（要在任何分支之前，整个 2×2 一起求）；倒角那部分是解析的
    var rip = vec3<f32>(0.0);
    var wave = mat2x2<f32>(0.0, 0.0, 0.0, 0.0);
    if (u.fluid.x > 0.0) {
        let n0 = n;
        rip = ripple(pos.xy, t) * a;
        n = with_ripple(n, rip.xy);
        let extra = (bend(n, ior, thick) - bend(n0, ior, thick)) * u.scale;
        wave = mat2x2<f32>(dpdxFine(extra), dpdyFine(extra));
    }

    // 覆盖度：一个设备像素的抗锯齿边（距离按梯度长度归一：融合处距离场走得慢，不归一的话边会糊）
    let m = clamp(0.5 - g.d * u.scale, 0.0, 1.0);
    let ends = spectral_ends(ior, u.optics.y);
    // 主光源的光里按光路算的份额（毛玻璃不折射，没有；见 light_at）
    let k = u.light.y * a;

    // 玻璃外面的画面乘上 lit：投影（见 drop_shadow）与光路聚起来的亮。
    // 玻璃里面（覆盖度为 1）不必求：大块的玻璃绝大部分像素都在里面
    var lit = vec3<f32>(1.0);
    if (m < 1.0) {
        var sh = 0.0;
        if (u.mode.w > 0.0) {
            sh = drop_shadow(p, lite.x, dark) * u.mode.w * a;
        }
        lit = vec3<f32>(1.0 - sh);
        if (u.lmap.w > 0.5) {
            // 照度是线性光里的倍数，画面是 gamma 编码的（按 gamma 2 换算）。只留比 1 亮的部分（焦散落到玻璃外面的那点光）：
            // 暗的那部分（倒角把光推开的暗边）是一道硬边，改由投影来（见 drop_shadow）
            lit = sqrt(max(light_at(p), vec3<f32>(1.0))) * (1.0 - sh);
        }
        // 模糊过的拷贝不是玻璃外面原样的画面，只能压暗
        if (u.uv.w > 0.5) {
            lit = min(lit, vec3<f32>(1.0));
        }
    }
    // 预乘输出要的是 画面·lit：压暗的部分写进 alpha（1 − 最暗的通道），其余（彩边、焦散提亮）拿原样的画面乘出来加上
    let lo = min(min(lit.r, min(lit.g, lit.b)), 1.0);
    var under = vec3<f32>(0.0);
    if (max(lit.r, max(lit.g, lit.b)) - lo > 1e-4) {
        let raw = tex_raw(p);
        under = brighten(raw, lit * lit) - raw * lo;
    }
    let shade = vec4<f32>(under, 1.0 - lo);
    if (m <= 0.0) {
        return over_backdrop(p, shade * u.mode.z, 0.0);
    }

    var spread = 0.0;
    if (x < 1.0 && u.look.x > 0.0) {
        spread = normal_spread(g, bevel);
    }

    var c: vec3<f32>;
    if (u.frost.x > 0.5) {
        c = frosted(p, pos.xy, at, rip);
    } else {
        let wavy = dot(rip.xy, rip.xy) > 1e-10;
        // 折射：倒角处（和起伏的水面下）按法线把视线折进玻璃，按足迹与光谱积分（见 seen_at）
        let bent = (x < 1.0 || wavy) && thick > 0.0;
        var o_red = vec2<f32>(0.0);
        var o_blue = vec2<f32>(0.0);
        var j = mat2x2<f32>(0.0, 0.0, 0.0, 0.0);
        if (bent) {
            j = footprint(g, bevel, ior, thick) + wave;
            o_red = bend(n, ends.x, thick);
            o_blue = bend(n, ends.y, thick);
        }
        c = seen_at(p, o_red, o_blue, j, bent);
        // 偏振液态：方解石 e 光的像落在错开 shift 的地方，在那里再看一次；膜、应力按偏振乘上颜色变换（glass_polar.wgsl）。
        // 普通液态接 glass_plain.wgsl：shift 是常数 0、原样返回，这段编译时就去掉了
        let shift = image_shift(p);
        var c_e = c;
        if (shift.x != 0.0 || shift.y != 0.0) {
            c_e = seen_at(p, o_red + shift, o_blue + shift, j, bent);
        }
        let landing = p + 0.5 * (o_red + o_blue);
        c = polarize(p, landing, c, landing + shift, c_e);
        c *= caustic(rip.z);
        // 着色（液态玻璃只有设了颜色才有，见 GlassDraw）：折射进来的画面按浓度盖上颜色
        c = mix(c, u.tint.rgb, u.look.y * a);
        // 压光按显现混进来：强度为 0 时 clarity 在白边附近仍有一点点软压，淡出到底要与背景逐位一致
        if (u.ink.y > 1.0 && at.z > 0.0 && a > 0.0) {
            c = mix(c, clarity(c, p, at.z), a);
        }
    }

    // 透过来的天空占玻璃这份颜色的几成（天空算着偏振时用，见 over_backdrop）：着色、反射盖掉的不算；毛玻璃把偏振打散了，不算
    var sky = select(1.0 - u.look.y * a, 0.0, u.frost.x > 0.5) * passes_sky();
    // 反射（高光开着时，见 reflection）：周围的倒影与柔光箱，透过去的光少掉 F
    if (u.look.x > 0.0) {
        let r = reflection(p, n, g.dir, t, x, bevel, ior, spread);
        c = mix(c, r.rgb, r.a * a);
        sky *= 1.0 - r.a * a;
    }
    let glass = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return over_backdrop(p, (vec4<f32>(glass * m, m) + shade * (1.0 - m)) * u.mode.z, sky * m * u.mode.z);
}

// 预乘的结果 out。天空算着偏振时（frost.w）不靠硬件混合（管线的 blend 为 None，见 glass.rs 的 polar_pipeline），
// 在这里照预乘 alpha 盖到底下（背景拷贝里这个像素，原样的、没模糊过）上，alpha 另算：窗口的 alpha 记着盖住天空的比例 A，
// 透出天空的比例 1 − A。盖上一层不透明度 a 的东西本来是 (1 − A)·(1 − a)，玻璃透过来的那份（sky，已乘覆盖度与不透明度）
// 还是天空（折射只挪了几个像素，天空平缓），再加回 (1 − A)·sky
fn over_backdrop(p: vec2<f32>, out: vec4<f32>, sky: f32) -> vec4<f32> {
    if (u.frost.w < 0.5) {
        return out;
    }
    let span = max(u.region.zw - 1.0, vec2<f32>(1.0));
    let q = p * u.scale - u.region.xy - 0.5;
    let f = q - 2.0 * span * floor(q / (2.0 * span));
    let below = textureSampleLevel(t_bg, s_bg, (span - abs(f - span) + 0.5) / u.region.zw * u.uv.xy, 0.0);
    // 硬件混合前先把输出存成目标的精度（半精度），照做才与原来的混合一样
    let o = quantizeToF16(out);
    let through = (1.0 - below.a) * (1.0 - o.a + sky);
    return vec4<f32>(o.rgb + below.rgb * (1.0 - o.a), 1.0 - through);
}

// ———— 光照图 ————
// 每块玻璃画之前先把主光源的照度（irradiance）按每 lmap.x 设备像素一个纹素算进一张小图，盖住整个绘制范围：
// 照度只跟形状、参数有关，与背后的画面无关；半影把它抹得很平缓，两个逻辑像素一格足够。主绘制的每个折射取样点读它一次（见 refracted）。
// 逐像素地算要多花五倍的时间（倒角上每个像素十几个取样点各要一次）

@vertex
fn vs_light(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    return vec4<f32>(unit * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// 半影其实是二维的（光源是一块圆盘）：irradiance 只沿梯度线铺开，这里再沿边的切向取三个点（1:2:1）补上另一个方向。
// 一维的光路在圆角、直边、斜线这几块的交界上各按各的线算，切向一抹就接上了，不留细小的刻痕
@fragment
fn fs_light(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = (u.area.xy + pos.xy * u.lmap.x) / u.scale;
    // 按显现完的厚度算：淡入淡出时图案不变、只是光路的份额跟着显现长出来（见 light_at），光照图一直命中
    let thick = u.optics.z * LIGHT_DEPTH;
    let ends = spectral_ends(u.optics.x, u.optics.y);
    // 核再放宽半个纹素：双线性插值回去时不丢窄的亮线
    let widen = 0.5 * u.lmap.x / u.scale;
    let e = irradiance(p, widen, ends, thick);
    let lite = scene_lite(p);
    let w = sqrt(penumbra(thick) * penumbra(thick) + widen * widen);
    if (abs(lite.x) > max(u.optics.w * lite.z, 1.0) + thick + 3.0 * w) {
        return vec4<f32>(e * 0.25, 1.0);
    }
    // 只有各块交界的附近要抹：圆角那一块的两条边界、里面的 45° 斜线、融合的颈部（离最近那块的距离与融合后的不一样）。
    // 长长的直边上切向三个点算出来一样
    let i = i32(nearest_shape(p).x);
    let c = abs(p - u.rects[i].xy);
    let wv = c - u.rects[i].zw + min(u.shapes[i].x, min(u.rects[i].z, u.rects[i].w));
    let seam = min(min(abs(wv.x), abs(wv.y)), abs(wv.x - wv.y));
    if (seam > 3.0 * w && abs(shape_field(p, i).d - lite.x) < 0.5) {
        return vec4<f32>(e * 0.25, 1.0);
    }
    let g = scene(p).g;
    let gl = length(g);
    let tn = select(vec2<f32>(1.0, 0.0), vec2<f32>(-g.y, g.x) / gl, gl > 1e-4) * (0.7 * w);
    let side = irradiance(p - tn, widen, ends, thick) + irradiance(p + tn, widen, ends, thick);
    return vec4<f32>((2.0 * e + side) * 0.0625, 1.0);
}
