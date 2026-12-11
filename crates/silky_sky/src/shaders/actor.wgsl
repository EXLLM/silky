// 人物受光：把立绘或 .moc 的离屏画面（预乘 alpha）当作一个有体积的东西，放进这一刻的天空里打光（见 actor.rs）。
//
// 形体：前表面的高度场 H 与每格那一层的厚度 T，人物在每格占着 H − T ≤ z ≤ H 这一段（z 朝着相机，单位是形体图的格，都再乘 FLAT）。
// 立绘：actor_shape.wgsl 从轮廓整个充气出来（剖面是圆的，轮廓上法线垂直视线），前后对称，T = 2H。
// 2D Rig：每个网格在贴图空间里单独充气，按前后关系叠起来（silky_rig 的 bulk.rs、gpu.wgsl 的 fs_shape）：T 是最前面那个网格自己的厚度。
// 整个轮廓充气时裙子和两边的头发、袖子连成一块，又高又实，腿整条被它挡住；分开以后裙摆是裙子自己的边，只在下面挡出一小段
//
// 光（全按物理量算，同一套单位：天空的辐照度、辐亮度）：
// - 太阳（夜里是月亮）：大气透射之后的辐照度 ground_light()，乘环境挡掉的部分（云挡太阳的透射率；森林里是人物所在那个平面上
//   树冠漏下来的光斑，见 forest_post.wgsl 的 fs_actor_light）、自己挡自己的部分（fs_relief：沿着光线在体积里走）；
//   漫反射按朗伯，明暗交界线顺着画面里的衣褶、发丝走（画面亮度的梯度只加在这一项上）
// - 天光：探针（余弦卷积过的天空，含地面反光），按法线查；凹处按高度场的地平线遮掉一些（AO）。森林里头顶大半是树冠，
//   天光按林道上的开阔程度打折；四周被阳光照透的雾、被照亮的地面是一大片暖色的面光源，按这一帧背景的平均辐亮度算（env_t 最粗一级）
// - 镜面：皮肤、布料、头发表面都是电介质（F0 = 0.04），太阳按 GGX + Smith + 菲涅尔；环境反射取人物身后的背景（env_t：
//   这一帧背景的线性辐亮度，按粗糙度取模糊的那一级），朝着相机这一侧的按探针，总量按 split-sum 的 BRDF 积分（env_brdf）。
//   逆光时轮廓上那一圈亮边就是掠射时反射的身后的天、雾
// - 透光：光从背后穿过薄的地方（发梢、衣角、耳朵）——在体积里走过的路程按指数衰减（fs_relief），按 HG 相位函数朝前散射，
//   颜色是材质本身的；身后的背景也会透过来一点
//
// 明暗按线性的光照比例算：以人物朝着相机那一面收到的光为准（平的受光片朝着相机：天光 + 照到这一面的阳光；
// 用半球形的测光罩的话逆光时身后的太阳也算进去一成，太阳比天光亮二十倍，脸只剩三成亮），照到这么多光的地方是原画的颜色，
// 亮的过曝（色相不变地压到 1 以内）、暗的按物理比例暗下去。云飘过太阳时人物整个暗下去，不会被拉回来。
// 整体多亮按背景的那台相机（见 light_state 的 exposure），只跟一半的档数：逆光的林子里、夕阳下人物比平时暗，但看得清脸；
// 暗多少档、最亮多亮按场景给（scene.xy）：夜里也不会亮到原画那么亮（眼睛适应了黑暗，东西看上去还是暗的）。
// 原画不直接过背景的色调曲线：AgX 是对数刻度的低反差曲线，原画的暗部会被抬成灰的；但光的颜色按背景同样的饱和度、调色走（scene.z、grade）。
// 白平衡与背景是同一台相机：背景不做白平衡，人物只往照明的颜色适应一部分（extra.x，天空 0.35）。原来适应六成，夕阳里背景是橙的，
// 人被“校正”成冷灰粉，像贴上去的。适应的是整个场景的照明和人物脸上那一面的照明各一半。夜里同样适应（视杆细胞的偏色另算）。
// 补光（反光板）按场景给光比（extra.y）：晴天逆光 3:1、夕阳 4:1，阴雨天、夜里不补（没有方向的光、没有可反的光）。
// 逆光：发梢、衣角透光（fs_relief 的穿透），布料、头发表面的绒毛在掠射时把身后的太阳散射过来（sheen），轮廓上一圈亮边；
// 身后的背景在轮廓外缘渗进来一点（合成里的 light wrap），代替原来按厚度透过薄处的背景（发丝、轮廓整片半透明，像幽灵）。
// 原画的颜色本身含着正对着看时那 4% 的表面反射，镜面只加比它多出来的部分（掠射时的菲涅尔）

// 背景的线性辐亮度（曝光之前），几级模糊（见 sky.rs 的 Env）；a 是那一处镜头眩光的亮度（composite.wgsl 的 fs_env）
@group(0) @binding(13) var env_t: texture_2d<f32>;
// 人物所在位置照得到太阳的比例：天空各幕是 1×1（云挡住太阳多少），森林是按屏幕位置的一张（人物那个平面上的光斑）
@group(0) @binding(14) var sun_vis_t: texture_2d<f32>;

struct Actor {
    // 目标矩形（窗口的设备像素）：x、y、宽、高
    rect: vec4<f32>,
    // 取纹理的哪一块（归一化）：左上 u、v，右下 u、v
    uv: vec4<f32>,
    viewport: vec2<f32>,
    opacity: f32,
    // 焦点之外的人物变暗（见 vn_cast.rs）
    shade: f32,
    // x 受光程度（0 原样，1 全按天空的光），y 阴影的浓度（明暗比按它取幂，1 为物理的），z 曝光（倍数），w 天光有多开阔（森林里头顶大半是树冠）
    look: vec4<f32>,
    // x 四周的环境（这一帧背景的平均辐亮度）当面光源的比例，y 表面粗糙度，z 阳光透过薄处的倍数，w 身后背景透过薄处的比例
    material: vec4<f32>,
    // x 白平衡往照明的颜色适应多少（天空 0.15；背景图的灯 0：背景按灯的颜色乘过，人物要跟它一样冷暖），
    // y 反光板补光的光比（正对太阳的面与正对相机的面受光之比最多这么大，0 不补：阴雨、夜里、背景图的灯），
    // z、w 光照状态这一步往新值走多少（fs_state）：z 曝光，w 光盘被人物挡住多少（1 为直接取新值）
    extra: vec4<f32>,
    // 这一幕：xy 整体最暗、最亮几档（相对原画，负的是暗），z 光的颜色的饱和度（与背景的 grade.w 对应），w 淋湿的程度（雨里 1）
    scene: vec4<f32>,
    // x 原画上画好的明暗保留几成（0 全按去光的反照率受光，1 按原画），y 有没有去光的来源（delit_t，1 有），
    // z 有没有材质图（material_t，1 有），w 眼睛里真实的反光有几成
    art: vec4<f32>,
    // 每只眼的圆（color_t 的 uv）：中心 u、v，半径 u、v；半径为 0 的不算（actor.rs 的 ActorPaint::eyes）
    eyes: array<vec4<f32>, 4>,
}

@group(1) @binding(0) var<uniform> a: Actor;
@group(1) @binding(1) var color_t: texture_2d<f32>;
// 形体：r 高度（格），gb 高度沿 x、y 的梯度，a 覆盖度（actor_shape.wgsl 的 fs_finish / fs_layered）
@group(1) @binding(2) var shape_t: texture_2d<f32>;
// 每格那一层的厚度（格，FLAT 之前）
@group(1) @binding(5) var thick_t: texture_2d<f32>;
// 自己挡自己：r 阳光不被别处挡住的比例，g 从背后穿透过来的比例，b 天光的遮蔽（AO），a 底下有多少是自己的身子（fs_relief）
@group(1) @binding(3) var relief_t: texture_2d<f32>;
// 光照状态（4×1，fs_state 写、按真实时间平滑过）：0 太阳 × 测光（rgb）、曝光，1 测光（rgb）、光盘露出多少，2 四周的环境 × 测光，3 反光板 × 测光
@group(1) @binding(4) var state_t: texture_2d<f32>;
// 弯曲法线：天光从哪个方向进来得最多（形体图的坐标：x 右、y 朝下、z 朝着相机，fs_relief）
@group(1) @binding(6) var bent_t: texture_2d<f32>;
// 去掉画上明暗的来源（delight.rs：同样大小、同样的 uv、预乘 alpha）；没有时绑的是 color_t 本身
@group(1) @binding(8) var delit_t: texture_2d<f32>;
// 材质图（materials.rs：同样的 uv，预乘的 r 皮肤、g 头发、b 光滑的，a 覆盖度）；没有时绑的是 color_t 本身，art.z 为 0 不读
@group(1) @binding(9) var material_t: texture_2d<f32>;

// 体积往里压扁多少：充气出来的剖面是圆的，人的身子前后比左右薄
const FLAT: f32 = 0.8;
// 长度的单位。形体图跟着显示尺寸变（一格总是四个显示像素上下，长边最多 256 格），所以“几格”在不同尺寸、裁切下是人物身上不同的长度。
// 按物理意义分两类：
// - 物理长度（吸收、环境遮蔽的远端、身体下方遮挡的范围、阴影投多远）按人物身高（裁切前、扣掉舞台留边）算，
//   乘 scale.cell_in_actor_heights 换算：同一个人物缩放、出屏时样子不变。
// - 数值长度（PENUMBRA_MIN、GRAZE_LIFT、occluded 收的半格、soft_cells、环境遮蔽的近端、步长的起点、轮廓光包裹 WRAP_CELLS）
//   是为了抗锯齿、不自己挡自己、跟屏幕像素走的，留在格上。
// 不把形体图固定成每人物 256 格：小人物格数多 4～16 倍；Rig 的离屏只画窗口里的那块，按可见框定格人物出屏时比例会变；
// 自适应的格本来就和屏幕像素对得上，换单位就够了。也不只改吸收一项：环境遮蔽、下方遮挡、阴影投多远同样按格写死，只改一项其余照样随尺寸变。
// 以下常数按原来调色时的尺寸标定：显示高 ≥ 1024 像素时形体图高 256 格盖住连舞台留边（上 0.08、下 0.04）1.12 倍的人物高
const REF_CELLS: f32 = 256.0 / 1.12;
// 吸收系数（每人物高）
const ABSORPTION: f32 = 0.22 * REF_CELLS;
// 与 actor_shape.wgsl 的 Step 共用缓冲区，只读开头两个字段。
struct ShapeScale {
    h: f32,
    cell_in_actor_heights: f32,
}
@group(1) @binding(10) var<uniform> scale: ShapeScale;
// 别的部位挡光：走过一格就挡掉大半
const SIGMA_OCC: f32 = 0.8;
// 原画最白的颜色当作多大的反照率（雪 0.9、白布 0.8）
const ALBEDO: f32 = 0.85;
// 光照状态（state_t，半精度）里存的上限
const STATE_MAX: f32 = 60000.0;
// 人物的曝光跟背景那台相机的几成（按档数，见 light_state）
const EXPOSE_FOLLOW: f32 = 0.5;
// 身子、衣服的平均反照率（底下反上来的光，见 fs_relief 的 below）
const BODY_ALBEDO: f32 = 0.55;
// 朝前散射的程度（头发、布料的纤维，HG 的 g）
const FORWARD_G: f32 = 0.55;
// 绒毛（sheen，Estevez、Kulla 2017 的 Charlie 分布）：粗糙度、反射率（乘材质的颜色）。逆光时轮廓上那一圈亮边
const SHEEN_ROUGH: f32 = 0.4;
const SHEEN_K: f32 = 0.6;
// 光包裹：轮廓外缘几格（形体图的格）以内渗进身后的光
const WRAP_CELLS: f32 = 1.6;
// 一个像素里法线的变化算进粗糙度（见 filtered_roughness）：像素的滤波核（方差，像素²）、最多加多少（α² 的增量）。Kaplanyan 2016 的取值
const NDF_SIGMA2: f32 = 0.25;
const NDF_KAPPA: f32 = 0.18;
// 次表面渗进暗处多远（包裹光照的 w：n·l 到 −w 才全暗）、渗过来的光有多少
const SSS_WRAP: f32 = 0.45;
const SSS_K: f32 = 0.6;
// 轮廓上高度的坡度最多这么陡（法线与视线最多差 88° 上下），再陡就是开方在 0 附近的奇点
const MAX_SLOPE: f32 = 40.0;
// 材质（有材质图时，materials.rs）。没有材质图时全身按一种：次表面 SSS_K、绒毛 SHEEN_K、粗糙度 material.y，与原来一样
// 次表面渗进暗处的份量：皮肤最多（交界上红润的一道），头发透一些，布料很少，光滑的（眼睛、宝石）没有
const SKIN_SSS: f32 = 0.9;
const HAIR_SSS: f32 = 0.35;
const CLOTH_SSS: f32 = 0.2;
// 绒毛：布料全按 SHEEN_K，头发一半，皮肤的汗毛一点
const HAIR_SHEEN: f32 = 0.5;
const SKIN_SHEEN: f32 = 0.25;
// 皮肤比布料滑一些（皮脂）
const SKIN_ROUGH: f32 = 0.42;
// 光滑的：角膜上的泪膜、宝石。比太阳的光盘还小的粗糙度没有意义（反射出来的是光盘本身那么大）
const GLOSS_ROUGH: f32 = 0.08;
// 宝石、金属件（不在眼睛里的光滑的）是凸的：按它自己的轮廓鼓起来（半径取显示高度的这么多），法线往外偏这么多
const DOME_RADIUS: f32 = 0.015;
const DOME: f32 = 1.5;
// 角膜：眼睛的圆（a.eyes）里光滑的那部分。曲率半径 7.8 mm、看得见的直径 11.7 mm，边上的法线比正中斜 asin(5.85 / 7.8) ≈ 48.6°：
// 离中心 |p|（按圆的半径）处法线斜 asin(|p| · CORNEA_EDGE)。反射几乎都朝着人物前面（相机这边），只有最外 6% 那一圈斜过 45°
// 映到身后，又在眼皮底下：眼睛里只映探针（天、地、太阳），不取身后的背景。原来按光滑那一块的轮廓鼓起来，整只眼都在斜坡上，
// 半只眼映着身后的背景，放大、不模糊，分界是一条直线
const CORNEA_EDGE: f32 = 0.75;
// 眼白在眼球上：眼球半径 12 mm，按虹膜的半径是 12 / 5.85 ≈ 2.05 倍。离眼睛的圆心 SCLERA_REACH 倍半径以内的光滑的算眼白，更远的是宝石
const EYEBALL: f32 = 2.05;
const SCLERA_REACH: f32 = 2.6;
// 眼白表面（结膜）比泪膜下的角膜粗
const SCLERA_ROUGH: f32 = 0.2;
// 泪膜（折射率 1.337）的 F0：((n − 1) / (n + 1))² ≈ 0.021
const TEAR_F0: f32 = 0.021;
// 头发（Kajiya-Kay，Scheuermann 的两道错开的高光）：沿发丝方向是长条的高光。R 是表面的反射（白的，F0 按折射率 1.55），
// 往发根错开；TRT 穿进去一个来回再出来，带头发自己的颜色，往发梢错开、更宽。能量按 Marschner：沿发丝方向是一维的高斯
// （sinᵉ 约等于宽 1/√e 的高斯，按一维归一），绕发丝一圈分出去 HAIR_AZIMUTH 那么多；HAIR_TRT 是穿一个来回剩下的份量
const HAIR_F0: f32 = 0.046;
const HAIR_EXP_R: f32 = 120.0;
const HAIR_EXP_TRT: f32 = 30.0;
const HAIR_SHIFT_R: f32 = -0.12;
const HAIR_SHIFT_TRT: f32 = 0.08;
const HAIR_TRT: f32 = 0.5;
const HAIR_AZIMUTH: f32 = 0.25;
// 挡光按光盘算（false 为原来按密度累积、过渡固定一格）：光盘有角半径（u.light_dir.w），离挡光的东西越远影子边越虚。
// 太阳、月亮的半影在人身上只有几毫米（一格上下），背景图的灯大得多。光盘在 z 上的半径至少半格：形体图本身的分辨率
const SOFT_SHADOW: bool = true;
// 原来半格：影子边就落在格与格之间，一格是显示上四五个像素，下巴、发丝的影子边一块块的，看上去是一层颗粒
const PENUMBRA_MIN: f32 = 1.25;
// 天光按弯曲法线查探针（false 为按形体的法线）：凹处、被头发挡着的地方收到的是从开口那边进来的天色
const BENT: bool = true;
// 人物身上自己投的影子（下巴投在脖子上的、头发投在脸侧和身上的）留几成阳光：发丝、衣角是一层层半透的薄片，光从缝里、从里面透过来，
// 立绘里脖子、头发下的影子也是淡淡的一层。只留在漫反射上，高光、绒毛照样被挡掉
const CAST_KEEP: f32 = 0.5;
// 天光的遮蔽按几成算：AO 按形体图的高度场找挡着的东西，两边垂着头发的脖子、发束之间整片算成凹处，全按它算是一块块灰的
const AO_K: f32 = 0.6;
// 漫反射用的法线朝下最多斜到多少（形体图的坡度）：按轮廓充气，头、头发下沿、下巴这些下边缘都卷成朝下 90°，光从上面来时
// 整圈发暗（脖子周围、脸下半一道灰环）。真的下摆、发梢是垂着的，下巴底下也被脖子挡着看不见，朝下的那一面最多斜三十来度
const HEM_SLOPE: f32 = 0.55;
const DBG: i32 = 0;

// 形体：r 高度 h（格），gb 高度沿 x、y 的梯度，a 覆盖度。形体图存的是 f 和它的梯度（actor_shape.wgsl 的 fs_finish），
// 这里按取样的这一点算 h = √(2f)、∇h = ∇f / h：轮廓附近 f 是线性的，插值准，开方之后剖面在像素上也是圆的
fn shape(uv: vec2<f32>) -> vec4<f32> {
    let s = textureSampleLevel(shape_t, clamped, uv, 0.0);
    let h = sqrt(2.0 * max(s.r, 0.0));
    var g = s.gb / max(h, 1e-4);
    let m = length(g);
    if (m > MAX_SLOPE) {
        g *= MAX_SLOPE / m;
    }
    return vec4<f32>(h, g, s.a);
}

// 挡光用的体积（actor_shape.wgsl 的 fs_slab）：r 底面、g 顶面（格），b 覆盖度；往下一级级取最低的底、最高的顶、最大的覆盖度。只有 fs_relief 用
@group(1) @binding(7) var slab_t: texture_2d<f32>;

// 形体图上 (x, y) 格（y 朝下）处人物占着的 z 范围的中间、半厚、覆盖度。lod 为第几级：一步跨好几格时取一步那么大的，看这一步里有没有挡光的
fn slab(p: vec2<f32>, size: vec2<f32>, lod: f32) -> vec3<f32> {
    if (any(p < vec2<f32>(0.0)) || any(p > size)) {
        return vec3<f32>(0.0);
    }
    let s = textureSampleLevel(slab_t, clamped, p / size, lod);
    let bottom = s.r * FLAT;
    let top = s.g * FLAT;
    return vec3<f32>(0.5 * (top + bottom), 0.5 * max(top - bottom, 0.0), s.b);
}

// ---------------------------------------------------------------- 自己挡自己（形体图的分辨率，形体或光变了才算）

struct ReliefV {
    @builtin(position) pos: vec4<f32>,
    // 相机坐标里指向光源
    @location(0) @interpolate(flat) light: vec3<f32>,
}

@vertex
fn vs_relief(@builtin(vertex_index) i: u32) -> ReliefV {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: ReliefV;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.light = normalize(world_to_camera(u.light_dir.xyz));
    return o;
}

const RELIEF_STEPS: i32 = 28;
const AO_DIRS: i32 = 8;
const AO_STEPS: i32 = 5;
// 环境遮蔽：每个方向 AO_STEPS 个点，从 AO_NEAR 格（数值长度，别取到自己）按等比走到 AO_FAR 个人物高
// （原来 1.5 格起每步 ×1.9，在标定尺寸下最远 19.5 格）
const AO_NEAR: f32 = 1.5;
const AO_FAR: f32 = 1.5 * 1.9 * 1.9 * 1.9 * 1.9 / REF_CELLS;
// 底下的身子：往下（左右各偏 30°、60°）五个方向，各走 BELOW_STEPS 步，最远 BELOW_REACH 个人物高
// （原来是形体图高度的 0.15 倍：人物下半身出屏时形体图变矮，这一圈跟着缩一半）
const BELOW_STEPS: i32 = 4;
const BELOW_REACH: f32 = 0.15 * 1.12;
// 阴影最远投多远（人物高，沿光线）：原来 28 步在标定尺寸下走到 193 格。按格走的话小人物投得更远（一直走出形体图），
// 特写（人物比窗口大，形体图只盖住看得见的那块，格变细）又投不到原来那么远
const SHADOW_REACH: f32 = 193.0 / REF_CELLS;

// 特写里格比标定时细（每人物高的格数多于 REF_CELLS）时步子长得更快，28 步仍走得到 SHADOW_REACH
// （每步按步长取粗一级的分层图，细节不丢）。还在体积里时不放大：掠射时穿透的路程有几十格，步子一大积分就粗，
// 同一片薄发三种尺寸的透射率差到 0.1。格比标定时粗的不改：一步不到一格是白走，靠 SHADOW_REACH 停下
fn step_scale() -> f32 {
    return max(1.0 / (REF_CELLS * scale.cell_in_actor_heights), 1.0);
}

// 单位圆盘在 x < u 那一边的面积占几成（u 在 −1..1）：光盘被一道水平的边挡住多少
fn disc_below(u: f32) -> f32 {
    let x = clamp(u, -1.0, 1.0);
    return 0.5 + (x * sqrt(1.0 - x * x) + asin(x)) / PI;
}

// 天光遮蔽的一个方向（形体图里的 dir）上看得见的那一段仰角：从 e0（相对画面，弧度）到正对相机，
// 按弧长加权、方向取这一段的中间。弯曲法线就是各个方向上这些的和
fn open_arc(e0: f32, dir: vec2<f32>) -> vec3<f32> {
    let w = max(0.5 * PI - e0, 0.0);
    let m = 0.5 * (e0 + 0.5 * PI);
    return w * vec3<f32>(cos(m) * dir, sin(m));
}

// 细分一步时最多分几小步（见 fs_relief）：一小步不超过形体图的一格，步子更长时才取粗一些的那一级
const SUB: i32 = 16;
// 背着光的地方问“擦着照不照得到”时从表面往外抬几格起步（见 fs_relief 的 grazed）
const GRAZE_LIFT: f32 = 1.0;

// 光线在高度 z、光盘在 z 上的半径 rho 时，这一片 b（中间、半厚）挡住光盘的几成。这一片往里收半格（薄的发丝收它一半厚），
// 与原来“进去一格才全挡”对齐：擦着表面过去的光不挡，比半格还薄的发丝只挡一部分
fn occluded(b: vec3<f32>, z: f32, rho: f32) -> f32 {
    let inset = min(0.5, 0.5 * b.y);
    let lo = (b.x - b.y + inset - z) / rho;
    let hi = (b.x + b.y - inset - z) / rho;
    return max(disc_below(hi) - disc_below(lo), 0.0);
}

struct Relief {
    // r 阳光不被别处挡住的比例（背着光的地方是擦着照不照得到，见 grazed），g 从背后穿透过来的比例，b 天光的遮蔽（AO），a 底下有多少是自己的身子
    @location(0) relief: vec4<f32>,
    // xyz 弯曲法线（形体图的坐标，见 bent_t）
    @location(1) bent: vec4<f32>,
}

fn direct_light(p: vec2<f32>, size: vec2<f32>, top: f32, n: vec3<f32>, light: vec3<f32>) -> vec2<f32> {
    let l = vec3<f32>(light.x, -light.y, light.z);
    // 表面朝着光：光直接照到，沿光线走碰到的都是别的部位（挡光）。背着光：光只能从体积里穿过来，先走的那一段是穿透的路程，
    // 出了体积再碰到的才是挡光
    let facing = dot(n, l) > 0.0;
    var inside = 0.0;
    var blocked = 0.0;
    // 光盘被挡住的最多那一步挡了几成（SOFT_SHADOW）。光盘偏开一个小角 δ，同一处 xy 上光线的高度差 t·δ / cos e（e 是光线
    // 离画面的仰角），所以光盘在 z 上的半径随走过的路程 t 线性张开：离挡光的东西越远，影子边越虚
    var hidden = 0.0;
    // 背着光的地方直射本来就是 0，太阳只通过明暗交界上的次表面（wrap）、绒毛（sheen）照到它：那要问的是光能不能从外面擦着照到这一带，
    // 不是穿过身子之后还挡不挡（那是透光的事）。从表面往外抬 GRAZE_LIFT 格起步、不穿体积另走一份：原来用穿过身子之后的那份，
    // 太阳在身后时垂在袖子前的发丝被袖子“挡住”，交界上那道次表面的光一块有一块没有（袖子、头发上的斑，脸上的圈）
    var grazed = 0.0;
    let spread = tan(u.light_dir.w) / max(length(l.xy), 0.2);
    // 已经走出体积多少（0..1）：原来按 k > 0.5 一刀切，裙摆、发丝动一点，穿透和挡光就在两种算法之间跳，阴影一闪一闪
    var out = select(0.0, 1.0, facing);
    var t = select(0.25, 0.75, facing);
    let stretch = step_scale();
    for (var i = 0; i < RELIEF_STEPS; i += 1) {
        let dt = 0.6 + t * 0.14 * mix(1.0, stretch, out);
        let q = vec3<f32>(p, top) + l * (t + dt * 0.5);
        // 一步在形体图上跨几格，就取那么大的那一级（见 actor_shape.wgsl 的 fs_slab）：这一步里有没有挡光的东西
        let lod = select(0.0, log2(max(dt * length(l.xy), 1.0)), SOFT_SHADOW);
        let b = slab(q.xy, size, lod);
        // 在这一片的 z 范围里多深（格，负的是在外面）。挡光的那一侧软一格：擦着表面过去的光（明暗交界）是半挡
        let depth = b.y - abs(q.z - b.x);
        let cover = smoothstep(0.25, 0.75, b.z);
        let k = saturate(depth + 0.5) * cover;
        inside += dt * k * (1.0 - out);
        out = max(out, smoothstep(0.6, 0.4, k));
        blocked += dt * saturate(depth) * cover * out;
        // 光盘被挡住多少。一步跨好几格时，先按这一级（往外扩过、偏多）和这一步里离它最近的光线高度看可能挡多少，
        // 可能比已经挡住的多才细分成 SUB 小步、按细一些的那几级逐个算：一步只算落点一处的话，落点在挡光的东西里的那几格挡多少都一样，
        // 影子的尾巴是一截截平台
        // 粗的那几级往外扩过，只用来跳过空的地方，挡不挡由第 0 级（或步子太长时细几级的那级）定：扩过的一格里常常含着自己身上
        // 更高的那一块（脸、胸口鼓起来的顶），按它算的话凸面上自己挡自己，脸上一个圈、一团黑，袖子、头发上一块块的斑
        if (SOFT_SHADOW) {
            let z0 = top + l.z * t;
            let z1 = z0 + l.z * dt;
            let coarse = slab(q.xy, size, ceil(lod));
            let rho_c = max((t + dt) * spread, PENUMBRA_MIN);
            let cover_c = smoothstep(0.25, 0.75, coarse.z);
            let may = occluded(coarse, clamp(coarse.x, min(z0, z1), max(z0, z1)), rho_c) * cover_c * out > hidden;
            let may_g = !facing && occluded(coarse, clamp(coarse.x, min(z0, z1) + GRAZE_LIFT, max(z0, z1) + GRAZE_LIFT), rho_c) * cover_c > grazed;
            if (may || may_g) {
                let cells = dt * length(l.xy);
                let count = clamp(i32(ceil(cells)), 1, SUB);
                let fine = floor(log2(max(cells / f32(SUB), 1.0)));
                for (var j = 0; j < count; j += 1) {
                    let tj = t + dt * (f32(j) + 0.5) / f32(count);
                    let qj = vec3<f32>(p, top) + l * tj;
                    let bj = slab(qj.xy, size, fine);
                    let rho_j = max(tj * spread, PENUMBRA_MIN);
                    let cover_j = smoothstep(0.25, 0.75, bj.z);
                    hidden = max(hidden, occluded(bj, qj.z, rho_j) * cover_j * out);
                    grazed = max(grazed, occluded(bj, qj.z + GRAZE_LIFT, rho_j) * cover_j);
                }
            }
        }
        t += dt;
        if (hidden >= 0.999 && (facing || grazed >= 0.999)) {
            break;
        }
        if (q.x < -2.0 || q.y < -2.0 || q.x > size.x + 2.0 || q.y > size.y + 2.0 || t * scale.cell_in_actor_heights > SHADOW_REACH) {
            break;
        }
    }
    let lit = select(exp(-SIGMA_OCC * blocked), 1.0 - hidden, SOFT_SHADOW);
    let through = select(exp(-ABSORPTION * (inside * scale.cell_in_actor_heights)) * lit, 0.0, facing);
    let sun_lit = select(lit, 1.0 - grazed, SOFT_SHADOW && !facing);
    return vec2<f32>(sun_lit, through);
}

// 形体已算过，只写 relief.rg；BA 由附件的 Load 和管线写掩码保留。
@fragment
fn fs_direct(v: ReliefV) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(shape_t));
    let s = shape(v.pos.xy / size);
    if (s.a < 0.02) { return vec4<f32>(1.0, 0.0, 0.0, 0.0); }
    let n = normalize(vec3<f32>(-s.gb * FLAT, 1.0));
    return vec4<f32>(direct_light(v.pos.xy, size, s.r * FLAT, n, v.light), 0.0, 0.0);
}

@fragment
fn fs_relief(v: ReliefV) -> Relief {
    let size = vec2<f32>(textureDimensions(shape_t));
    let p = v.pos.xy;
    let s = shape(p / size);
    var o: Relief;
    if (s.a < 0.02) {
        o.relief = vec4<f32>(1.0, 0.0, 1.0, 0.0);
        o.bent = vec4<f32>(0.0, 0.0, 1.0, 1.0);
        return o;
    }
    let top = s.r * FLAT;
    let g = vec2<f32>(s.g, s.b) * FLAT;
    let n = normalize(vec3<f32>(-g, 1.0));
    let direct = direct_light(p, size, top, n, v.light);
    // 天光的遮蔽：每个方向上找挡着的东西，按余弦加权算挡掉了多少（漫反射收到的光，掠射过来的几乎不算）：
    // 在切面上方仰角 e 以下都被挡住的话，这一半的切片少了 sin²e（原来按 sin e 算，挡得多一倍，脸两边垂着头发，下半张脸就灰了）。
    // 挡着的东西是有厚度的一片（形体图的 a），不是往后一直实心的墙：光可以从垂在脸前的发丝后面绕过来，
    // 只挡仰角落在它前后表面之间的那一段。几片里取挡得最多的那一片
    var occl = 0.0;
    // 弯曲法线：各个方向上看得见的那一段（挡住的 / 不挡时）。不挡时的和不一定正好朝着 n（每个方向只取一个竖切面），
    // 只把两者之差加到 n 上：四周什么都不挡时弯曲法线就是 n
    var open_occ = vec3<f32>(0.0);
    var open_free = vec3<f32>(0.0);
    let cells_per_height = 1.0 / max(scale.cell_in_actor_heights, 1e-6);
    let ao_grow = pow(max(AO_FAR * cells_per_height / AO_NEAR, 1.0), 1.0 / f32(AO_STEPS - 1));
    for (var d = 0; d < AO_DIRS; d += 1) {
        let ang = (f32(d) + 0.5) * (2.0 * PI / f32(AO_DIRS));
        let dir = vec2<f32>(cos(ang), sin(ang));
        let tangent = atan(dot(g, dir));
        var worst = 0.0;
        var r = AO_NEAR;
        for (var k = 0; k < AO_STEPS; k += 1) {
            let q = p + dir * r;
            let b = shape(q / size);
            if (b.a > 0.5) {
                let front = b.r * FLAT;
                let back = front - textureSampleLevel(thick_t, clamped, q / size, 0.0).r * FLAT;
                let hi = clamp(atan((front - top) / r) - tangent, 0.0, 0.5 * PI);
                let lo = clamp(atan((back - top) / r) - tangent, 0.0, 0.5 * PI);
                worst = max(worst, sin(hi) * sin(hi) - sin(lo) * sin(lo));
            }
            r *= ao_grow;
        }
        occl += worst;
        // 挡掉的那一份（余弦加权）折成从切线往上整片挡住的仰角
        let h = asin(sqrt(saturate(worst)));
        open_occ += open_arc(tangent + h, dir);
        open_free += open_arc(tangent, dir);
    }
    let ao = 1.0 - occl / f32(AO_DIRS);
    o.bent = vec4<f32>(normalize(n * length(open_free) + open_occ - open_free), 1.0);

    // 底下的身子：下巴、胸口、头发下沿朝下的那一面看到的大半是自己被照亮的衣服、身子，不是远处的地面
    // （夕阳、阴天里地面暗，只按地面算的话脸的下沿、头发下沿一圈发黑，像下巴上抹了炭）。近的格算得多
    var below = 0.0;
    for (var d = 0; d < 5; d += 1) {
        let ang = 0.5 * PI + (f32(d) - 2.0) * (PI / 6.0);
        let dir = vec2<f32>(cos(ang), sin(ang));
        var hit = 0.0;
        for (var k = 0; k < BELOW_STEPS; k += 1) {
            let r = BELOW_REACH * cells_per_height * (f32(k) + 1.0) / f32(BELOW_STEPS);
            let w = 1.0 - f32(k) / f32(BELOW_STEPS);
            hit = max(hit, smoothstep(0.25, 0.75, shape((p + dir * r) / size).a) * w);
        }
        below += hit;
    }
    o.relief = vec4<f32>(direct, ao, below / 5.0);
    return o;
}

// ---------------------------------------------------------------- 贴进窗口

// 自阴影图、弯曲法线按形体图的格算，一格是显示上四五个像素：原来只取四个点（各偏 0.75 格），影子边、发丝挡出来的那几格
// 在格与格之间一块块地跳，看上去是一层颗粒。取 3×3 个点、隔一格、按 1-2-1 加权（双线性再叠一层帐篷，过渡约三格）
fn soft_cells(t: texture_2d<f32>, uv: vec2<f32>, cell: vec2<f32>) -> vec4<f32> {
    var sum = vec4<f32>(0.0);
    for (var j = -1; j <= 1; j += 1) {
        for (var i = -1; i <= 1; i += 1) {
            let w = f32((2 - abs(i)) * (2 - abs(j)));
            sum += textureSampleLevel(t, clamped, uv + vec2<f32>(f32(i), f32(j)) * cell, 0.0) * w;
        }
    }
    return sum / 16.0;
}

struct Vo {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) shape_uv: vec2<f32>,
    // 太阳（月亮）的辐照度，除以测光的那么多光、乘白平衡
    @location(2) @interpolate(flat) sun: vec3<f32>,
    // 白平衡 / 测光的辐照度：天光、环境乘它
    @location(3) @interpolate(flat) meter: vec3<f32>,
    // 相机坐标里指向光源
    @location(4) @interpolate(flat) light: vec3<f32>,
    // 窗口上的位置（0..1）
    @location(5) screen: vec2<f32>,
    // 四周环境照来的辐照度（除以测光）
    @location(6) @interpolate(flat) bounce: vec3<f32>,
    // 整体亮度：照到测光那么多光的原画在这一幕的曝光下有多亮（倍数，见 vs_actor）
    @location(8) @interpolate(flat) exposure: f32,
    // 一个屏幕像素在来源纹理里有多大（归一化）
    @location(7) @interpolate(flat) pixel: vec2<f32>,
    // 太阳（月亮）的光盘有多少没被这个人物挡住：挡住了镜头里就没有它的眩光
    @location(9) @interpolate(flat) sun_open: f32,
    // 反光板补到脸上的光（除以测光）
    @location(10) @interpolate(flat) fill: vec3<f32>,
}

// 天光：朝 n（世界坐标）的表面收到的
fn sky_light(n: vec3<f32>) -> vec3<f32> {
    return probe(n) * a.look.w;
}

@vertex
fn vs_actor(@builtin(vertex_index) i: u32) -> Vo {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    let p = a.rect.xy + unit * a.rect.zw;
    var o: Vo;
    o.pos = vec4<f32>(p / a.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    o.uv = mix(a.uv.xy, a.uv.zw, unit);
    o.shape_uv = unit;
    o.screen = p / a.viewport;
    o.pixel = (a.uv.zw - a.uv.xy) / a.rect.zw;
    o.light = normalize(world_to_camera(u.light_dir.xyz));
    let s0 = textureLoad(state_t, vec2<i32>(0, 0), 0);
    let s1 = textureLoad(state_t, vec2<i32>(1, 0), 0);
    o.sun = s0.rgb;
    o.exposure = s0.a;
    o.meter = s1.rgb;
    o.sun_open = s1.a;
    o.bounce = textureLoad(state_t, vec2<i32>(2, 0), 0).rgb;
    o.fill = textureLoad(state_t, vec2<i32>(3, 0), 0).rgb;
    return o;
}

// ---------------------------------------------------------------- 光照状态（一个人物 4×1，天空每更新一次往前走一步）
//
// 用当前帧的光源和测光一起算归一化的照明。用上一帧的测光去乘这一帧的天光，云影扫过时会让整个人先变得过暗，
// 再慢慢恢复。相机的曝光和人物挡住的眩光按真实时间平滑，人身上的光斑仍跟着光源走。

struct StateV {
    @builtin(position) pos: vec4<f32>,
}

@vertex
fn vs_state(@builtin(vertex_index) i: u32) -> StateV {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: StateV;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    return o;
}

@fragment
fn fs_state(v: StateV) -> @location(0) vec4<f32> {
    let slot = i32(v.pos.x);
    // 测光很低时，限制半精度纹理里存的倍数，免得溢成无穷大。
    var goal = min(light_state(slot), vec4<f32>(STATE_MAX));
    if (slot == 0 && a.extra.z < 1.0) {
        let old = textureLoad(state_t, vec2<i32>(slot, 0), 0).a;
        if (old > 0.0 && old < STATE_MAX) {
            goal.a = mix(old, goal.a, a.extra.z);
        }
    } else if (slot == 1 && a.extra.w < 1.0) {
        let old = textureLoad(state_t, vec2<i32>(slot, 0), 0).a;
        if (old >= 0.0 && old <= 1.0) {
            goal.a = mix(old, goal.a, a.extra.w);
        }
    }
    return goal;
}

// 这一刻的光照状态（不平滑），第 k 格（见 state_t）
fn light_state(slot: i32) -> vec4<f32> {
    let l = normalize(world_to_camera(u.light_dir.xyz));
    let sun = ground_light();
    // 四周：背景最粗一级上取 4×3 个点的平均辐亮度，当作各个方向都一样的面光源（π·L）
    var around = vec3<f32>(0.0);
    for (var k = 0; k < 12; k += 1) {
        let q = (vec2<f32>(f32(k % 4), f32(k / 4)) + 0.5) / vec2<f32>(4.0, 3.0);
        around += textureSampleLevel(env_t, clamped, q, 3.0).rgb;
    }
    let bounce = around / 12.0 * PI * a.material.x;
    // 反光板：侧逆光、逆光时朝着相机的那一面只有天光，比朝着太阳的面暗好几档（晴天十几倍）：按背景那台相机拍，
    // 脸是一团被蓝天染青的暗灰，受光的那半边又全白。拍人像都拿反光板把阳光反一点回脸上：白的反光板，颜色就是阳光的，
    // 补到朝着相机的面受光不少于朝着太阳的面的 1/extra.y（光比 2.5:1）。乘人物这一片照得到太阳的比例（目标矩形里 3×3 个点）：
    // 云挡住了太阳、站在树荫里，反光板也没光可反
    var vis = 0.0;
    for (var k = 0; k < 9; k += 1) {
        let q = a.rect.xy + (vec2<f32>(f32(k % 3), f32(k / 3)) + 0.5) / 3.0 * a.rect.zw;
        vis += textureSampleLevel(sun_vis_t, clamped, clamp(q / a.viewport, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).r;
    }
    // 测光和实际着色用同一份阳光可见率。被云或树冠挡住的阳光不计入站在阴影里的人的测光。
    let visible_sun = sun * (vis / 9.0);
    let front = camera_to_world(vec3<f32>(0.0, 0.0, 1.0));
    let facing = visible_sun * (0.6 * smoothstep(-0.2, 1.0, l.z)) + sky_light(front) + bounce;
    let key = visible_sun + sky_light(u.light_dir.xyz) + bounce;
    var fill = vec3<f32>(0.0);
    if (a.extra.y > 0.0) {
        fill = visible_sun / max(luminance(visible_sun), 1e-9) * max(luminance(key) / a.extra.y - luminance(facing), 0.0) * (vis / 9.0);
    }
    let meter = facing + fill;
    let y = max(luminance(meter), 1e-9);
    let scene = sun * saturate(u.light_dir.y) + sky_light(vec3<f32>(0.0, 1.0, 0.0)) + bounce;
    let white = scene / max(luminance(scene), 1e-9) + meter / y;
    let balance = mix(vec3<f32>(1.0), vec3<f32>(luminance(white)) / max(white, vec3<f32>(0.05)), a.extra.x);
    let meter_k = balance / y;
    // 曝光：背景用的是同一台相机（同一个曝光、地面同样的受光倍数）。一张脸（原画亮度 0.6 上下）照到测光那么多光，
    // 在这个曝光下是多亮（AgX 的亮度曲线）：比原画暗的照这个暗下去——逆光的林子里、夕阳下人物是暗的，和身边的路面、礁石一样；
    // 但暗不过 scene.x 档（再暗是补光：摄影师给人物打的反光板，不然夕阳、夜里只剩一个剪影），亮不过 scene.y 档（夜里也不会亮到原画那么亮）
    let face = 0.6;
    let x = face * y * ALBEDO / PI * u.time.z * surface_gain() * a.look.z;
    // 只跟一半的档数（EXPOSE_FOLLOW）：全跟的话晴天人物也只有原画一半亮，夜里、黄昏、雨里暗到十几分之一，一团灰看不清脸；
    // 拍人像也是按人物、背景各测一半——背景暗多少人物照样跟着暗，只是暗得少些
    let exposure = exp2(clamp(log2(max(scene_luma(x) / face, 1e-12)) * EXPOSE_FOLLOW, a.scene.x, a.scene.y));
    switch slot {
        case 0: { return vec4<f32>(sun * meter_k, exposure); }
        case 1: { return vec4<f32>(meter_k, 1.0 - sun_covered()); }
        case 2: { return vec4<f32>(bounce * meter_k, 0.0); }
        default: { return vec4<f32>(fill * meter_k, 0.0); }
    }
}

// 这个人物挡住了光盘的多少：光盘和外面一圈（眩光最亮的那一团比光盘大）上 13 个点取人物的 alpha，按模糊的那一级取。
// 原来只取 5 个点：太阳旁边的发梢一摆，眩光整片开、整片关
fn sun_covered() -> f32 {
    let d = u.light_dir.xyz;
    if (dot(d, u.forward.xyz) <= 0.05) {
        return 0.0;
    }
    let at = screen_uv(d) * a.viewport;
    // 光盘的半径（窗口像素）
    let r = u.light_dir.w / u.up.w * 0.5 * a.viewport.y;
    let dims = vec2<f32>(textureDimensions(color_t));
    let lod = max(log2(r * 0.5 * max((a.uv.z - a.uv.x) * dims.x / a.rect.z, (a.uv.w - a.uv.y) * dims.y / a.rect.w)), 0.0);
    var sum = 0.0;
    for (var k = 0; k < 13; k += 1) {
        let ring = select(select(2.0, 1.0, k <= 6), 0.0, k == 0);
        let ang = f32(k) * (PI / 3.0) + select(0.0, PI / 6.0, k > 6);
        let o = vec2<f32>(cos(ang), sin(ang)) * r * ring;
        let unit = (at + o - a.rect.xy) / a.rect.zw;
        if (all(unit >= vec2<f32>(0.0)) && all(unit <= vec2<f32>(1.0))) {
            sum += textureSampleLevel(color_t, clamped, mix(a.uv.xy, a.uv.zw, unit), lod).a;
        }
    }
    return sum / 13.0 * a.opacity;
}

// 光的颜色按背景的饱和度走（scene.z）：背景的 AgX look 把天、云的颜色加饱和了（晴天、夕阳 1.5 倍），人物身上的光要跟着一样暖、一样冷。
// 只动光的色度、不动亮度；原画的颜色（反照率）不加饱和
fn light_chroma(c: vec3<f32>) -> vec3<f32> {
    let y = luminance(c);
    return max(vec3<f32>(y) + (c - vec3<f32>(y)) * a.scene.z, vec3<f32>(0.0));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
}

// 过曝的地方色相不变地压到 1 以内，0.8 以下不动（原画的颜色尽量保持）；亮过一档多的才往白里褪一些（胶片、眼睛都是这样）：
// 太阳照着的发梢先是亮的本色、最亮处才发白。原来从 1 就开始褪，受光的那半边头发整片褪成灰白
fn shoulder(c: vec3<f32>) -> vec3<f32> {
    let m = max(max(c.r, c.g), c.b);
    if (m <= 0.8) {
        return c;
    }
    let k = 0.8;
    let y = k + (1.0 - k) * (1.0 - exp(-(m - k) / (1.0 - k)));
    let scaled = c * (y / m);
    return mix(scaled, vec3<f32>(y), smoothstep(1.6, 6.0, m) * 0.5);
}

// 背景的色调曲线（AgX 加对比的 look，见 tonemap.wgsl）对亮度的作用：场景亮度 → 线性的显示亮度。
// 只用来定人物整体多亮；人物里面的明暗按线性的光照比例走，不过这条曲线（它的对数刻度把原画的暗部抬成灰的）
fn scene_luma(y: f32) -> f32 {
    let g = pow(max(agx(vec3<f32>(max(y, 1e-6))).g, 0.0), 1.3);
    return pow(g, 2.2);
}

// 山、地面的受光倍数（与 composite.wgsl 一致）：夜里的地面比物理值亮好几倍，眼睛适应了
fn surface_gain() -> f32 {
    return u.haze.w;
}

// 一个屏幕像素盖着几个纹素（取大的那个方向）
fn texels_per_pixel(pixel: vec2<f32>) -> f32 {
    let dims = vec2<f32>(textureDimensions(color_t));
    return max(pixel.x * dims.x, pixel.y * dims.y);
}

// 立绘比显示框大时，一个屏幕像素盖着好几个纹素，只取一点的话细线和发丝的边是一串点：取一个像素里的四个点。
// 来源带 mipmap 时（受光的立绘按原图传上来，见 app 的 LitPicture）四个点各按半个像素的大小挑一级，图比显示框大多少都不闪；
// Live2D 的离屏纹理只有一级，取到的就是第 0 级
fn source(t: texture_2d<f32>, uv: vec2<f32>, pixel: vec2<f32>) -> vec4<f32> {
    let k = texels_per_pixel(pixel);
    if (k < 1.3) {
        return textureSampleLevel(t, clamped, uv, 0.0);
    }
    let lod = max(log2(k * 0.5), 0.0);
    return (textureSampleLevel(t, clamped, uv + pixel * vec2<f32>(-0.375, -0.125), lod)
        + textureSampleLevel(t, clamped, uv + pixel * vec2<f32>(0.125, -0.375), lod)
        + textureSampleLevel(t, clamped, uv + pixel * vec2<f32>(0.375, 0.125), lod)
        + textureSampleLevel(t, clamped, uv + pixel * vec2<f32>(-0.125, 0.375), lod)) * 0.25;
}

// 淋湿了：水填进纤维、发丝之间，光在里面多走几回被吸收得多，颜色深一些、饱和一些（白的几乎不变）。c 为预乘 alpha 的来源
fn wet_albedo(c: vec4<f32>) -> vec3<f32> {
    let wet = a.scene.w;
    return pow(to_linear(saturate3(c.rgb / c.a)), vec3<f32>(1.0 + 0.5 * wet)) * (1.0 - 0.1 * wet);
}

// 发丝的方向：原画的亮度在 4×4 个点上的结构张量（发丝画成一道道细线，梯度垂直于发丝）。返回 xy 为发丝方向（画面坐标，y 朝下，
// 朝下的那一头：头发从头顶往下长，朝下就是朝发梢），z 为方向有多确定（0 没有方向、1 全是一个方向）
fn strand_dir(uv: vec2<f32>, lod: f32, step: vec2<f32>) -> vec3<f32> {
    var lum: array<f32, 16>;
    for (var j = 0; j < 4; j += 1) {
        for (var i = 0; i < 4; i += 1) {
            lum[j * 4 + i] = luminance(textureSampleLevel(color_t, clamped, uv + (vec2<f32>(f32(i), f32(j)) - 1.5) * step, lod).rgb);
        }
    }
    var jxx = 0.0;
    var jxy = 0.0;
    var jyy = 0.0;
    for (var j = 0; j < 3; j += 1) {
        for (var i = 0; i < 3; i += 1) {
            let gx = lum[j * 4 + i + 1] - lum[j * 4 + i];
            let gy = lum[(j + 1) * 4 + i] - lum[j * 4 + i];
            jxx += gx * gx;
            jxy += gx * gy;
            jyy += gy * gy;
        }
    }
    let theta = 0.5 * atan2(2.0 * jxy, jxx - jyy);
    var t = vec2<f32>(-sin(theta), cos(theta));
    if (t.y < 0.0) {
        t = -t;
    }
    let coherence = sqrt((jxx - jyy) * (jxx - jyy) + 4.0 * jxy * jxy) / (jxx + jyy + 1e-6);
    return vec3<f32>(t, coherence * smoothstep(1e-4, 4e-3, jxx + jyy));
}

fn strand_lobe(t: vec3<f32>, h: vec3<f32>, e: f32) -> f32 {
    let th = dot(t, h);
    return pow(sqrt(max(1.0 - th * th, 0.0)), e) * sqrt(e / (2.0 * PI)) * HAIR_AZIMUTH;
}

// 头发的镜面（乘好了 n·l）：t 为发丝方向（相机坐标，贴在表面上）
fn hair_spec(t: vec3<f32>, n: vec3<f32>, view: vec3<f32>, l: vec3<f32>, albedo: vec3<f32>) -> vec3<f32> {
    let h = normalize(view + l);
    let r = strand_lobe(normalize(t + n * HAIR_SHIFT_R), h, HAIR_EXP_R) * HAIR_F0;
    let trt = strand_lobe(normalize(t + n * HAIR_SHIFT_TRT), h, HAIR_EXP_TRT) * HAIR_TRT;
    return (vec3<f32>(r) + albedo * trt) * saturate(dot(n, l));
}

// 材质图在 uv 处光滑的份量
fn gloss_at(uv: vec2<f32>, lod: f32) -> f32 {
    let m = textureSampleLevel(material_t, clamped, uv, lod);
    return m.b / max(m.a, 1e-3);
}

// 画上的明暗（细节法线用）：有去光的来源时是原画与去光之比（线稿、配色的边上两者一样，是 1：不当成起伏），没有时是原画的亮度
fn painted_shade(uv: vec2<f32>, lod: f32) -> f32 {
    let o = luminance(textureSampleLevel(color_t, clamped, uv, lod).rgb);
    if (a.art.y < 0.5) {
        return o;
    }
    return o / max(luminance(textureSampleLevel(delit_t, clamped, uv, lod).rgb), 1e-3);
}

// GGX 法线分布 × Smith 遮蔽（高度相关的近似）× 菲涅尔，乘好了 n·l
fn ggx(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, rough: f32) -> f32 {
    return ggx_f0(n, v, l, rough, 0.04);
}

fn ggx_f0(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, rough: f32, f0: f32) -> f32 {
    let nl = saturate(dot(n, l));
    if (nl <= 0.0) {
        return 0.0;
    }
    let nv = max(dot(n, v), 1e-3);
    let h = normalize(v + l);
    let nh = saturate(dot(n, h));
    let al = rough * rough;
    let a2 = al * al;
    let d = a2 / (PI * pow(nh * nh * (a2 - 1.0) + 1.0, 2.0));
    let vis = 0.5 / (nl * sqrt(nv * nv * (1.0 - a2) + a2) + nv * sqrt(nl * nl * (1.0 - a2) + a2));
    let f = f0 + (1.0 - f0) * pow(1.0 - saturate(dot(v, h)), 5.0);
    return d * vis * f * nl;
}

// 环境反射的总量（split-sum 里 BRDF 对半球的积分，F0 = 0.04）：Karis 的解析近似。粗糙的表面掠射时大半被微表面自己挡掉，
// 只按菲涅尔算的话轮廓上一圈都是亮线（粗糙度 0.55 时掠射 0.45，实际只有 0.16）
fn env_brdf(rough: f32, nv: f32) -> f32 {
    return env_brdf_f0(rough, nv, 0.04);
}

fn env_brdf_f0(rough: f32, nv: f32, f0: f32) -> f32 {
    let r = rough * vec4<f32>(-1.0, -0.0275, -0.572, 0.022) + vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let k = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * k + r.zw;
    return f0 * ab.x + ab.y;
}

// 离 uv 最近的那只眼（a.eyes）：p 为按圆的半径算的位置（右、下为正），step 为一个屏幕像素（pixel，uv）在 p 上多长
struct EyeAt {
    p: vec2<f32>,
    step: vec2<f32>,
    found: bool,
}

fn eye_at(uv: vec2<f32>, pixel: vec2<f32>) -> EyeAt {
    var best = EyeAt(vec2<f32>(0.0), vec2<f32>(0.0), false);
    var d = 1e9;
    for (var k = 0; k < 4; k += 1) {
        let e = a.eyes[k];
        if (e.z <= 0.0 || e.w <= 0.0) {
            continue;
        }
        let p = (uv - e.xy) / e.zw;
        if (dot(p, p) < d) {
            d = dot(p, p);
            best = EyeAt(p, pixel / e.zw, true);
        }
    }
    return best;
}

// 脸的法线 n 上立起球面上的一点：t 为球面法线在脸的平面里的分量（相机坐标的 x 右、y 上，|t| < 1）
fn on_face(n: vec3<f32>, t: vec2<f32>) -> vec3<f32> {
    let tx = normalize(vec3<f32>(n.z, 0.0, -n.x));
    let ty = cross(n, tx);
    return normalize(tx * t.x + ty * t.y + n * sqrt(max(1.0 - dot(t, t), 0.0)));
}

// 形体的法线（相机坐标），只用形体图本身：镜面用它
fn proxy_normal(uv: vec2<f32>) -> vec3<f32> {
    let s = shape(uv);
    return normalize(vec3<f32>(-s.g * FLAT, s.b * FLAT, 1.0));
}

// 法线分布过滤（Kaplanyan、Hoffman 2016）：一个像素盖着的那一小块表面法线变化得多（轮廓上剖面转过九十度就在一两个像素里），
// 统计上就是更粗糙的微表面：像素里法线差多少，粗糙度（α²）就加多少。不加的话轮廓上那一个像素按一个法线算掠射的菲涅尔，
// 时有时无地闪成一圈细亮线。footprint 是一个屏幕像素在形体图上多大（uv）
fn filtered_roughness(uv: vec2<f32>, footprint: vec2<f32>, rough: f32) -> f32 {
    let t = footprint * 0.5;
    let dx = proxy_normal(uv + vec2<f32>(t.x, 0.0)) - proxy_normal(uv - vec2<f32>(t.x, 0.0));
    let dy = proxy_normal(uv + vec2<f32>(0.0, t.y)) - proxy_normal(uv - vec2<f32>(0.0, t.y));
    let kernel = min(2.0 * NDF_SIGMA2 * (dot(dx, dx) + dot(dy, dy)), NDF_KAPPA);
    let a = rough * rough;
    return sqrt(sqrt(min(a * a + kernel, 1.0)));
}

// 多次反弹的遮蔽（Jimenez et al. 2016, GTAO）：一次反弹的可见度 v、反照率 a → 算上挡着的表面再反射过来的光之后的可见度
fn multi_bounce(v: f32, a: vec3<f32>) -> vec3<f32> {
    let p = 2.0404 * a - 0.3324;
    let q = -4.7951 * a + 0.6417;
    let k = 2.7552 * a + 0.6903;
    return max(vec3<f32>(v), ((p * v + q) * v + k) * v);
}

fn henyey_greenstein(c: f32, g: f32) -> f32 {
    let k = 1.0 + g * g - 2.0 * g * c;
    return (1.0 - g * g) / (4.0 * PI * k * sqrt(k));
}

// 环境的辐亮度：方向 d（相机坐标）落在画面里就取背景（lod 越大越模糊），朝着相机这一侧按探针（余弦卷积过，当作很粗糙的反射）
fn environment(d: vec3<f32>, lod: f32) -> vec3<f32> {
    let w = camera_to_world(d);
    let far = probe(w) / PI * a.look.w;
    if (d.z > -0.05) {
        return far;
    }
    let uv = screen_uv(w);
    let inside = smoothstep(-0.05, -0.2, d.z) * (1.0 - smoothstep(0.0, 0.08, max(max(-uv.x, uv.x - 1.0), max(-uv.y, uv.y - 1.0))));
    let plate = textureSampleLevel(env_t, clamped, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), lod).rgb;
    return mix(far, plate, inside);
}

@fragment
fn fs_actor(v: Vo) -> @location(0) vec4<f32> {
    let c = source(color_t, v.uv, v.pixel);
    if (c.a < 0.002) {
        return vec4<f32>(0.0);
    }
    let wet = a.scene.w;
    // 原画（不受光时就是它）；受光用的反照率：去掉画上明暗的（delight.rs）与原画按保留几成在线性里混合。
    // 原画直接当反照率的话，画上的阴影再被天空的光照一遍，阴影上叠阴影，画师的光和天空的光方向不同时两边都暗
    let art = wet_albedo(c);
    var albedo = art;
    if (a.art.y > 0.5) {
        albedo = mix(wet_albedo(source(delit_t, v.uv, v.pixel)), art, a.art.x);
    }
    // 材质：皮肤、头发、光滑的各几成，剩下的是布料。没有材质图时都是 0，下面各处取回原来的一种
    let typed = a.art.z > 0.5;
    var mat = vec3<f32>(0.0);
    if (typed) {
        let m = source(material_t, v.uv, v.pixel);
        mat = clamp(m.rgb / max(m.a, 1e-3), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let skin = mat.r;
    let hair = mat.g;
    let gloss = mat.b;
    let cloth = saturate(1.0 - skin - hair - gloss);

    let size = vec2<f32>(textureDimensions(shape_t));
    let s = shape(v.shape_uv);
    // 自阴影图按形体图的格算，发丝那么细的地方挡没挡住在相邻格之间跳：取 3×3 个点（soft_cells）
    let cell = 1.0 / size;
    let r = soft_cells(relief_t, v.shape_uv, cell);
    // 形体的法线（相机坐标：x 右、y 上、z 朝着相机；形体图的 y 朝下）
    let g0 = vec2<f32>(s.g, s.b) * FLAT;
    // 朝下的坡（相机里 n.y < 0，即 g.y < 0）软限制在 HEM_SLOPE 以内
    let g = vec2<f32>(g0.x, select(g0.y, -HEM_SLOPE * tanh(-g0.y / HEM_SLOPE), g0.y < 0.0));
    let n = normalize(vec3<f32>(-g.x, g.y, 1.0));

    // 画上的明暗也算一点起伏：头发丝、衣褶（暗的是凹进去的）。有去光的来源时取原画与去光之比（painted_shade）：
    // 线稿、两种颜色的交界不算起伏，按天空的光重新照出画师画的褶子；没有时取原画的亮度。只取人物内部，轮廓上的亮度跳变不算；
    // 只用在直射光的明暗交界上（天光、镜面用形体的法线：阴天头顶比正前方亮得多，图上一点杂色都会放大成麻点）
    // 差分的步长是 2.5 个屏幕像素：来源比显示框大得多时（受光的立绘按原图传上来）按屏幕像素算、在一个像素大小的那一级上取，
    // 否则（Live2D 的离屏纹理与显示框差不多大）就是 2.5 个纹素
    let kp = texels_per_pixel(v.pixel);
    let ct = select(2.5 / vec2<f32>(textureDimensions(color_t)), 2.5 * v.pixel, kp >= 1.3);
    let cl = select(0.0, max(log2(kp), 0.0), kp >= 1.3);
    let lx0 = painted_shade(v.uv - vec2<f32>(ct.x, 0.0), cl);
    let lx1 = painted_shade(v.uv + vec2<f32>(ct.x, 0.0), cl);
    let ly0 = painted_shade(v.uv - vec2<f32>(0.0, ct.y), cl);
    let ly1 = painted_shade(v.uv + vec2<f32>(0.0, ct.y), cl);
    // 线稿的黑线跳变很大，不限制的话法线在线的两侧来回翻，线上一串亮点
    let interior = smoothstep(0.6, 0.95, s.a) * smoothstep(1.0, 4.0, s.r);
    let detail = clamp(vec2<f32>(lx1 - lx0, ly1 - ly0), vec2<f32>(-0.3), vec2<f32>(0.3)) * interior;
    let nd = normalize(vec3<f32>(-g.x - detail.x * 1.2, g.y + detail.y * 1.2, 1.0));

    let l = v.light;
    // 视线（相机坐标，从人物指向相机）：人物离相机近，画面两边的视线斜二三十度，身后背景该取哪一块按它算
    let view = -normalize(world_to_camera(camera_ray(v.screen)));
    // 太阳照得到多少：环境（云、树冠）× 自己挡自己
    let env_vis = textureSampleLevel(sun_vis_t, clamped, v.screen, 0.0).r;
    let sun = v.sun * env_vis * r.r;
    // 漫反射用的阳光：自己投的影子里留 CAST_KEEP
    let sun_diffuse = v.sun * env_vis * mix(CAST_KEEP, 1.0, r.r);
    let ao = mix(1.0, r.b, AO_K);
    // 漫反射的天光遮蔽多算一次反弹：挡着的头发、下巴、衣服自己也被照亮，浅色的反射回来不少（Jimenez 2016 按反照率拟合的
    // 多次反弹 AO）。只按一次算的话脖子、头发下沿这些凹处在雨后、夜里（主要靠天光）发灰发黑，浅粉、白的人物尤其不像
    let ao_d = mix(vec3<f32>(1.0), multi_bounce(r.b, albedo), AO_K);

    // 漫反射：直射按朗伯（交界线顺着衣褶走），天光按法线查探针，四周的环境各个方向一样
    let ndl = dot(nd, l);
    let wn = camera_to_world(n);
    // 天光按弯曲法线查（同自阴影图一样取四个点）：被头发、胳膊挡着的那一面收到的是从开口那边进来的天色
    let bt = soft_cells(bent_t, v.shape_uv, cell).xyz;
    let wb = select(wn, camera_to_world(normalize(vec3<f32>(bt.x, -bt.y, max(bt.z, 1e-3)))), BENT);
    // 次表面：皮肤、头发、布料里的光会散开，明暗交界线往暗处渗进去一段，渗出来的光是材质自己的颜色、散射了好几回更饱和：
    // 交界上一道暖的、饱和的颜色（脸上红润的那一道），不是一刀切下去的灰。按包裹光照（wrap）比朗伯多出来的那部分算，
    // 颜色是反照率归一到最亮的那个通道再取幂（白的、黑的不变色）
    let wrap = saturate((ndl + SSS_WRAP) / (1.0 + SSS_WRAP));
    let deep = pow(albedo / max(max(max(albedo.r, albedo.g), albedo.b), 1e-3), vec3<f32>(1.5));
    let sss = select(SSS_K, SKIN_SSS * skin + HAIR_SSS * hair + CLOTH_SSS * cloth, typed);
    let direct = sun_diffuse * (saturate(ndl) + deep * (max(wrap - saturate(ndl), 0.0) * sss));
    // 反光板很大、离得近，光是软的：从相机这边略偏下照过来，侧面也照到一些
    let reflector = v.fill * saturate(dot(n, normalize(vec3<f32>(0.0, -0.2, 1.0))) * 0.6 + 0.4);
    // 朝下的那一半看到的有一部分是自己的身子（r.a）：它被天光、四周、反光板照着，反照率按 BODY_ALBEDO，替掉那一份暗的地面
    let body = BODY_ALBEDO * (sky_light(camera_to_world(normalize(vec3<f32>(0.0, 0.5, 1.0)))) * v.meter + v.bounce + v.fill);
    let down = r.a * (0.5 - 0.5 * wn.y);
    let ambient = (mix(sky_light(wb) * v.meter, body, down) + v.bounce + reflector) * ao_d;
    var irr = light_chroma(direct + ambient);
    // 人物阴影（look.y）：明暗比按它取幂，1 为物理的、0 为平的（只留光的颜色）
    let y = max(luminance(irr), 1e-6);
    irr *= pow(y, a.look.y - 1.0);

    // 镜面：太阳 + 身后的环境。粗糙的表面反射模糊的那一级背景。光滑的那几成另算（见下）
    let base_rough = select(a.material.y, (a.material.y * (cloth + hair) + SKIN_ROUGH * skin) / max(cloth + hair + skin, 1e-3), typed);
    let rough = filtered_roughness(v.shape_uv, 1.0 / a.rect.zw, base_rough * (1.0 - 0.35 * wet));
    let nv = saturate(dot(n, view));
    // 比正对着看时多出来的那部分反射（原画里已经含着正对着的那份）
    let fr_rest = max(env_brdf(rough, nv) - env_brdf(rough, 1.0), 0.0);
    let refl = reflect(-view, n);
    // 漫反射 → 显示：原画的颜色是“照到测光那么多光时”的样子；镜面、透光是绝对量，除以白色反照率换算
    let to_display = PI / ALBEDO;
    // 太阳的高光：头发顺着发丝拉成长条（方向不确定的地方还是圆的）。发丝方向按十几个像素那么大一片看（一笔一笔的线稿上逐像素地跳，
    // 高光会碎成渣），法线用形体的、不加画上的起伏：一圈高光（天使环）是整个头的弧度给的，画上的发丝明暗再错开它就成了横的条纹
    var sun_lobe = vec3<f32>(ggx(n, view, l, rough));
    if (hair > 0.01) {
        let st = strand_dir(v.uv, cl + 2.0, 4.0 * select(1.0 / vec2<f32>(textureDimensions(color_t)), v.pixel, kp >= 1.3));
        let t2 = vec3<f32>(st.x, -st.y, 0.0);
        let t3 = normalize(t2 - n * dot(n, t2) + vec3<f32>(1e-5));
        sun_lobe = mix(sun_lobe, hair_spec(t3, n, view, l, albedo), hair * st.z);
    }
    var spec = sun * sun_lobe * to_display + fr_rest * environment(refl, 1.0 + rough * 3.0) * v.meter * ao * to_display;
    var fr = fr_rest;
    // 光滑的：眼睛里的（角膜、眼白）按眼球的球面，别的（宝石、金属件）按自己的轮廓鼓起来。反射太阳的光盘和天，不模糊。
    // 原画里画的眼睛高光留着，这里的是这一刻天空真的映在眼睛里的样子，整份都加（原画里没有）
    if (gloss > 0.01) {
        let e = eye_at(v.uv, v.pixel);
        let r2 = dot(e.p, e.p);
        if (e.found && r2 < SCLERA_REACH * SCLERA_REACH) {
            let cornea = r2 <= 1.0;
            let k = select(1.0 / EYEBALL, CORNEA_EDGE, cornea);
            let t0 = vec2<f32>(e.p.x, -e.p.y) * k;
            let t = t0 * min(1.0, 0.95 / max(length(t0), 1e-6));
            let ng = on_face(n, t);
            // 粗糙度：表面本身 + 一个像素里法线转过多少（同 filtered_roughness，球面上解析地算：小眼睛里整个天缩成几个像素，
            // 太阳反出来不到一个像素，不加的话时有时无地闪）+ 光盘的角半径（半角向量散开一半）
            let base = select(SCLERA_ROUGH, GLOSS_ROUGH, cornea);
            let dt = e.step * k;
            let kernel = min(2.0 * NDF_SIGMA2 * dot(dt, dt) / max(1.0 - dot(t, t), 0.1), NDF_KAPPA);
            let disc = 0.5 * u.light_dir.w;
            let rough_e = sqrt(sqrt(min(pow(base, 4.0) + kernel + disc * disc, 1.0)));
            let fr_e = env_brdf_f0(rough_e, saturate(dot(ng, view)), TEAR_F0) * a.art.w;
            let front = probe(camera_to_world(reflect(-view, ng))) / PI * a.look.w;
            let spec_e = sun * ggx_f0(ng, view, l, rough_e, TEAR_F0) * a.art.w * to_display + fr_e * front * v.meter * ao * to_display;
            spec = mix(spec, spec_e, gloss);
            fr = mix(fr_rest, fr_e, gloss);
        } else {
            let ruv = DOME_RADIUS * a.rect.w * v.pixel;
            let glod = max(log2(DOME_RADIUS * a.rect.w * texels_per_pixel(v.pixel) * 0.5), 0.0);
            var toward = vec2<f32>(0.0);
            for (var k = 0; k < 8; k += 1) {
                let ang = f32(k) * (PI / 4.0);
                let d = vec2<f32>(cos(ang), sin(ang));
                toward += d * gloss_at(v.uv + d * ruv, glod);
            }
            toward *= 0.25;
            let ng = normalize(n + vec3<f32>(-toward.x, toward.y, 0.0) * DOME);
            let nvg = saturate(dot(ng, view));
            let fr_g = env_brdf(GLOSS_ROUGH, nvg);
            let spec_g = sun * ggx(ng, view, l, GLOSS_ROUGH) * to_display + fr_g * environment(reflect(-view, ng), 0.0) * v.meter * ao * to_display;
            spec = mix(spec, spec_g, gloss);
            fr = mix(fr_rest, fr_g, gloss);
        }
    }

    // 透光：从背后穿过薄的地方，按相位函数朝相机散射；颜色是材质本身的（光在里面散射了好几回，比原画饱和：
    // 皮肤透出来偏红，逆光的耳朵、指尖是红的）
    let tint = pow(albedo, vec3<f32>(0.75)) * deep;
    let behind = saturate(-l.z);
    let through = sun * r.g * behind * henyey_greenstein(dot(-l, view), FORWARD_G) * a.material.z;
    let trans = tint * through * to_display;

    // 绒毛：太阳在身后、擦着轮廓照过来时，布料和头发表面的细毛把光朝前散射（Charlie 分布 + Neubelt 的可见性）。
    // 亮边只在朝着太阳那一侧的轮廓上（n·l > 0），被别处挡住的地方没有（sun 已乘自阴影）
    let hv = normalize(view + l);
    let nl_s = saturate(dot(n, l));
    let sin_h = sqrt(max(1.0 - pow(saturate(dot(n, hv)), 2.0), 0.0));
    let sheen_d = (2.0 + 1.0 / SHEEN_ROUGH) * pow(sin_h, 1.0 / SHEEN_ROUGH) / (2.0 * PI);
    let sheen_v = 1.0 / (4.0 * max(nl_s + nv - nl_s * nv, 1e-3));
    let fuzz = select(1.0, cloth + HAIR_SHEEN * hair + SKIN_SHEEN * skin, typed);
    let sheen = sun * sheen_d * sheen_v * nl_s * SHEEN_K * fuzz * sqrt(albedo) * to_display;

    // 光包裹：轮廓外缘（形体图的覆盖度往外模糊之后不满的地方）把身后背景的光渗进来，亮的背景渗得多。只在最外一圈，里面的发丝不透
    var cover = 0.0;
    for (var k = 0; k < 8; k += 1) {
        let ang = f32(k) * (PI / 4.0);
        cover += textureSampleLevel(shape_t, clamped, v.shape_uv + vec2<f32>(cos(ang), sin(ang)) * WRAP_CELLS / size, 0.0).a;
    }
    let edge = pow(saturate(1.0 - cover / 8.0) * 2.0, 1.5) * 0.35;
    let wrap_light = textureSampleLevel(env_t, clamped, v.screen, 2.0).rgb * v.meter * edge * a.material.w * to_display;

    var lit = albedo * irr * (1.0 - fr) + light_chroma(spec + trans + sheen) + wrap_light;
    if (DBG == 1) { lit = albedo * irr; }
    if (DBG == 2) { lit = albedo * irr * (1.0 - fr) + sun * ggx(n, view, l, rough) * to_display + trans; }
    if (DBG == 3) { lit = albedo * irr * (1.0 - fr) + spec + tint * through * to_display; }
    if (DBG == 4) { lit = albedo * direct; }
    if (DBG == 5) { lit = albedo * ambient; }
    if (DBG == 6) { lit = spec + trans + sheen; }
    // 夜里：视杆细胞分不清颜色，亮度看起来偏蓝（暗视觉的峰值在 507 nm）。越暗越偏：中间视觉按显示上的亮度在
    // 视锥与视杆之间过渡。只取一点意思：照真实的暗视觉（暗处只剩两三成颜色）整个人是一尊蓝灰的石膏像，粉的头发、红的眼睛都没了；
    // 夜景照片、电影里的夜也都留着颜色。暗处去掉两成五颜色、亮处一成，偏一点蓝
    if (u.night.x > 0.0) {
        let shown = luminance(lit) * v.exposure;
        let rod = 0.25 - 0.15 * smoothstep(0.02, 0.4, shown);
        lit = mix(lit, vec3<f32>(luminance(lit)) * vec3<f32>(0.9, 0.96, 1.1), rod);
    }
    // 背景的调色（grade）同样乘在人物上：同一台相机、同一份调色
    let shaded = mix(art, shoulder(lit * v.exposure * u.grade.rgb), a.look.x);
    // 焦点之外变暗是乘在显示的颜色上的（原来的 to_gamma(shaded) * shade），眩光在镜头里，不跟着暗
    var out = to_gamma(shaded * pow(a.shade, 2.2) + glare_veil(v.screen) * v.sun_open * a.look.x);
    if (DBG == 8) { out = vec3<f32>(textureSampleLevel(sun_vis_t, clamped, v.screen, 0.0).r, luminance(v.fill), textureSampleLevel(sun_vis_t, clamped, vec2<f32>(0.5), 0.0).r); }
    if (DBG == 9) { out = vec3<f32>(luminance(v.bounce), luminance(sky_light(vec3<f32>(0.0,1.0,0.0)) * v.meter) / 4.0, luminance(ground_light()) / max(luminance(sky_light(vec3<f32>(0.0,1.0,0.0))), 1e-6) / 20.0); }
    return vec4<f32>(out, 1.0) * c.a * a.opacity;
}

// 镜头的眩光（composite.wgsl、forest_post.wgsl 的 light_glare）：太阳在镜头里散开的光是相机里的事，盖在整张画面上，
// 站在前面的人物身上也有一层；原来人物把它挡成一个边缘利落的剪影，像贴上去的。背景那一层是按背景的色调曲线加上去的，
// 这里取同一处背景加眩光前后在显示上（线性）差了多少，照样加在人物上：眩光在人物的轮廓两边是连着的
fn glare_veil(screen: vec2<f32>) -> vec3<f32> {
    let e = textureSampleLevel(env_t, clamped, screen, 0.0);
    let sun = ground_light();
    let y = luminance(sun);
    if (e.a <= 0.0 || y <= 0.0) {
        return vec3<f32>(0.0);
    }
    let k = u.time.z * u.grade.rgb;
    let glare = sun / y * e.a;
    return max(to_linear(tonemap(k * (e.rgb + glare))) - to_linear(tonemap(k * e.rgb)), vec3<f32>(0.0));
}

// 人物的覆盖图（sky.rs 的 ActorMask）：只要 alpha
@fragment
fn fs_mask(v: Vo) -> @location(0) vec4<f32> {
    let k = source(color_t, v.uv, v.pixel).a * a.opacity;
    return vec4<f32>(k, k, k, k);
}

fn saturate3(c: vec3<f32>) -> vec3<f32> {
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}
