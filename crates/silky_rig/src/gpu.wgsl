// 2D Rig 的 GPU 画法（见 gpu.rs）。与 raster.rs 的结果一致：贴图是预乘 alpha 的，输出也是预乘的；
// 混合方式（普通 / 加法 / 乘法）在管线的混合状态里，这里只算源颜色

struct View {
    // 画布坐标到裁剪空间：clip = p * scale + offset
    scale: vec2<f32>,
    offset: vec2<f32>,
    // 形体（fs_shape）：x 最厚处的半厚（像素），y 画布的一个单位是几像素，z 形体纹理比画面每边小几倍（gpu.rs 的 SHAPE_DOWN）
    bulk: vec4<f32>,
}

struct Draw {
    // 遮罩在哪个通道（独热）
    channel: vec4<f32>,
    opacity: f32,
    // 遮罩在第几层；-1 为没有遮罩
    mask_layer: i32,
    // 反向遮罩（画在遮罩之外）为 1
    invert: f32,
    pad: f32,
    // 乘算色与屏幕色（v4.2 规范起；没有的是 1 与 0）
    multiply: vec4<f32>,
    screen: vec4<f32>,
    // 材质（fs_draw_lit，见 material.rs）：r 皮肤、g 头发、b 光滑的，a 为 1
    material: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
@group(2) @binding(0) var<uniform> draw: Draw;
// 遮罩的覆盖度：每个遮罩组占一层里的一个通道，与画面同尺寸，按像素取（不插值，与 CPU 画法逐像素相乘一样）
@group(3) @binding(0) var masks: texture_2d_array<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // 形体（fs_shape）：中面离画布平面多远（画布单位）
    @location(1) lift: f32,
}

@vertex
fn vs(@location(0) p: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) lift: f32) -> VOut {
    var o: VOut;
    o.pos = vec4<f32>(p * view.scale + view.offset, 0.0, 1.0);
    o.uv = uv;
    o.lift = lift;
    return o;
}

@fragment
fn fs_draw(i: VOut) -> @location(0) vec4<f32> {
    return drawn(i);
}

// 一个网格这一点的颜色（预乘），fs_draw、fs_draw_lit 共用
fn drawn(i: VOut) -> vec4<f32> {
    var t = textureSample(tex, samp, i.uv);
    // 预乘 alpha 下的乘算与屏幕混合（与官方着色器相同）
    let rgb = t.rgb * draw.multiply.rgb;
    t = vec4<f32>(rgb + draw.screen.rgb * t.a - rgb * draw.screen.rgb, t.a);
    var k = draw.opacity;
    if (draw.mask_layer >= 0) {
        let m = dot(textureLoad(masks, vec2<i32>(i.pos.xy), draw.mask_layer, 0), draw.channel);
        k = k * mix(m, 1.0 - m, draw.invert);
    }
    return t * k;
}

// 遮罩：把遮罩网格的贴图 alpha 加到所在的通道上（加法混合，超出 1 截断，与 CPU 画法的饱和加法一样）
@fragment
fn fs_mask(i: VOut) -> @location(0) vec4<f32> {
    return draw.channel * textureSample(tex, samp, i.uv).a;
}

// 受光时同一遍多画一张材质图（受光用，见 material.rs 与 silky_sky 的 actor.wgsl）：普通混合的网格都画（眼睛、嘴这些花纹也画），
// 乘上覆盖度预乘，按 over 叠起来：每个像素是看得见的那一层的材质。rgb 除以 a 是各材质的份量，剩下的是布料。
// 加法、乘法的网格也走这里，管线的写掩码不让它写材质图
struct Lit {
    @location(0) color: vec4<f32>,
    @location(1) material: vec4<f32>,
}

@fragment
fn fs_draw_lit(i: VOut) -> Lit {
    var o: Lit;
    o.color = drawn(i);
    // 颜色的 alpha 就是贴图 alpha × 不透明度 × 遮罩（乘算色、屏幕色不改 alpha）
    o.material = draw.material * o.color.a;
    return o;
}

// ---------------------------------------------------------------- 形体（受光用，见 bulk.rs 与 silky_sky 的 actor.rs）
//
// 同一套网格、同一个形变，画进另一张图：r 前表面的高度（离画布平面多远，像素），gb 它沿屏幕 x、y（y 朝下）的坡度，a 这一层的厚度（像素）。
// 每个网格的高度在贴图空间里烘焙好了（bulk_t：f 与它的梯度，单位是页的格，h = √(2f)），这里按网格此刻的形变换算到屏幕上：
// 页的格到屏幕像素的雅可比由贴图坐标的屏幕导数给出，高度按它的面积比缩放、坡度按它转过去（部件被物理甩动、转动时法线跟着转）。
// 中面的深度按静止姿势里的前后关系，每个顶点一个（搭在身后的表面上，见 bulk.rs 的 lift）。只画普通混合的网格，
// 几乎透明的地方不写（后面的那一层留着）；画在别的网格上的花纹（眼睛、嘴）不画，那里是脸的表面

@group(1) @binding(2) var bulk_t: texture_2d<f32>;

// 坡度上限：轮廓上开方在 0 附近的奇点（与 actor.wgsl 的 MAX_SLOPE 一致）
const MAX_SLOPE: f32 = 40.0;

@fragment
fn fs_shape(i: VOut) -> @location(0) vec4<f32> {
    // 导数在分支之前：之后的 discard 让控制流不再一致
    // 形体纹理比画面小 bulk.z 倍：导数按画面的像素算，高度、坡度的单位与画面一致（受光那边按画面的像素换算成格）
    let page = i.uv * vec2<f32>(textureDimensions(bulk_t));
    let jx = dpdx(page) / view.bulk.z;
    let jy = dpdy(page) / view.bulk.z;
    let b = textureSampleLevel(bulk_t, samp, i.uv, 0.0);
    // 盖没盖到按烘焙的覆盖度（b.a，烘焙时按贴图的不透明处算过，网格里围住的小洞填上了，见 bulk.rs 的 HOLE_MAX），不再看贴图本身的 alpha：
    // 不然填上的洞在形体图里露出底下那一层，还是一个坑
    var k = draw.opacity;
    if (draw.mask_layer >= 0) {
        // 遮罩与画面同尺寸：取这个形体纹素中间那一点
        let m = dot(textureLoad(masks, vec2<i32>(i.pos.xy * view.bulk.z), draw.mask_layer, 0), draw.channel);
        k = k * mix(m, 1.0 - m, draw.invert);
    }
    if (k < 0.5 || b.a < 0.5) {
        discard;
    }
    // 屏幕上一个像素是页的几格（面积比开方），倒过来是页的一格在屏幕上多大
    let scale = inverseSqrt(max(abs(jx.x * jy.y - jx.y * jy.x), 1e-12));
    let hp = sqrt(2.0 * max(b.r, 0.0));
    var gp = b.gb / max(hp, 1e-3);
    let m = length(gp);
    if (m > MAX_SLOPE) {
        gp *= MAX_SLOPE / m;
    }
    // 宽的部件压扁成椭圆（见 bulk.rs 的 CAP）：充气出来的剖面是圆的，半厚等于半宽，身子、长发那一大片会厚得像一团。
    // 圆剖面上局部的半宽 R² = 2f + |∇f|²（长条上处处精确），按 1/√(1 + (R/c)²) 整段一起压：剖面还是圆滑的椭圆，不是削平的台子
    let r = sqrt(2.0 * max(b.r, 0.0) + dot(b.gb, b.gb)) * scale;
    let c = max(view.bulk.x, 1e-3);
    let squash = inverseSqrt(1.0 + r * r / (c * c));
    let h = hp * scale * squash;
    let g = vec2<f32>(dot(gp, jx), dot(gp, jy)) * scale * squash;
    return vec4<f32>(i.lift * view.bulk.y + h, g, 2.0 * h);
}
