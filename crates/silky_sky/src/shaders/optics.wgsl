// 大气光学现象：卷云里冰晶的晕与弧、薄云边上的虹彩、曙暮光线，夜里贴着地平线的余晖与夜光云。
// 晕和弧是 CPU 上把光线一条条追过冰晶算出来的一张图（ice.rs），位置、形状、颜色、谁亮谁暗都是光学算的。
// 它们不是盖在整个天上的一圈圈线：冰晶就在卷云里，哪里有卷云、卷云多厚，哪里才有、才亮，前面的低云把它挡住。
// 强度见 common.wgsl 的 halo、glow

const DEG: f32 = 0.01745329;

// 两个方向在水平面上的方位差（弧度，0..π）
fn azimuth_between(a: vec3<f32>, b: vec3<f32>) -> f32 {
    let fa = normalize(vec2<f32>(a.x, a.z) + vec2<f32>(1e-6, 0.0));
    let fb = normalize(vec2<f32>(b.x, b.z) + vec2<f32>(1e-6, 0.0));
    return acos(clamp(dot(fa, fb), -1.0, 1.0));
}

fn elevation(d: vec3<f32>) -> f32 {
    return asin(clamp(d.y, -1.0, 1.0));
}

// 冰晶的晕与弧的图（ice.rs）：六棱柱按几种取向摆、光线一条条追出来的。横轴离光源的方位差 0..180°，纵轴仰角 0..90°，
// 每球面度散射出去的比例：各种冰晶按预设的多少加好、设置里关掉的现象去掉了。
// 图按 u.halo.y 那个太阳高度算；太阳又挪了一点、后台还没重算好的时候，整张跟着上下挪
@group(0) @binding(17) var halo_t: texture_2d<f32>;

// 图的单位换到画面上：随机取向的冰晶 1 份时 22° 晕的峰值约为 1（与原来手画的一样亮）
const HALO_GAIN: f32 = 0.7;

fn ice_halos(rd: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    let h = elevation(rd) - (elevation(l) - u.halo.y);
    let uv = vec2<f32>(azimuth_between(rd, l) / PI, h / (0.5 * PI));
    return textureSampleLevel(halo_t, clamped, uv, 0.0).rgb * HALO_GAIN;
}

// 这个方向上的卷云（与 scene.wgsl 的 cirrus 同一张图）：amount 为散射掉的比例，light 为照到那里的光（远处的隔着一层空气，淡一些）
struct Veil {
    amount: f32,
    light: vec3<f32>,
}

fn ice_veil(rd: vec3<f32>) -> Veil {
    var o: Veil;
    o.amount = 0.0;
    o.light = vec3<f32>(0.0);
    if (u.cirrus.x <= 0.0 || rd.y < 0.004) {
        return o;
    }
    let cam = camera_pos();
    let t = ray_sphere(cam, rd, RG + u.cirrus.y).y;
    let p = cam + rd * t;
    let xz = (p.xz + u.wind.zw) * vec2<f32>(1.0, 0.42);
    let lod = clamp(log2(max(t, 1.0) / 70.0), 0.0, 5.0);
    let a = textureSampleLevel(noise_t, wrapped, xz / 310.0, lod);
    let b = textureSampleLevel(noise_t, wrapped, (xz + vec2<f32>(a.r, a.g) * 70.0) / 93.0, lod);
    let d = saturate((a.r * 0.62 + b.r * 0.38 - 1.0 + u.cirrus.x) / u.cirrus.x);
    o.amount = 1.0 - exp(-d * d * u.cirrus.z);
    o.light = u.light_color.rgb * light_transmittance(p, u.light_dir.xyz) * exp(-t / (u.haze.z * 3.0));
    return o;
}

// 卷云里冰晶的晕与弧。cloud 为这个方向上低云、卷云合起来的透射率：除掉卷云自己那层，剩下的是挡在前面的低云。
// 晕的光是卷云散射出来的光里聚到那几个角度上的一份，所以和卷云散射掉的比例成正比
fn ice_optics(rd: vec3<f32>, cloud: f32) -> vec3<f32> {
    if (u.halo.x <= 0.0 && u.corona.x <= 0.0) {
        return vec3<f32>(0.0);
    }
    let v = ice_veil(rd);
    if (v.amount <= 0.0) {
        return vec3<f32>(0.0);
    }
    let l = u.light_dir.xyz;
    let c = select(vec3<f32>(0.0), ice_halos(rd, l), u.halo.x > 0.0);
    let low = saturate(cloud / max(1.0 - v.amount, 1e-3));
    let shade = v.light * v.amount * low * 0.25;
    // 华不是冰晶，是薄云里的水滴，但也只在薄云里，和晕用同一块云的透光
    return c * shade + corona(rd, l) * u.corona.x * shade;
}

// 彩虹的表（drops.rs）：横轴离对日点 0..BOW_ANGLE_MAX，纵轴雨滴半径 BOW_R_MIN..BOW_R_MAX（毫米，对数等分 BOW_ROWS 行）。
// 每单位截面、每球面度散射出去的比例：外面反射的底色、主虹副虹、附属虹、亚历山大暗带、虹里面被照亮的雨幕，都是几何光学 + Airy 理论算出来的，
// 按雨滴大小的分布、太阳光盘、CIE 配色函数积过（对 Lorenz–Mie 的严格解测过）
@group(0) @binding(16) var drops_t: texture_2d<f32>;

const BOW_ANGLE_MAX: f32 = 72.0 * DEG;
const BOW_ANGLES: f32 = 2304.0;
const BOW_ROWS: f32 = 8.0;
// 整张表的行数：彩虹 BOW_ROWS 行，下面接着华的 CORONA_ROWS 行，再下面两行大气折射（composite.wgsl 的 bent）
const TABLE_ROWS: f32 = 34.0;
const BOW_R_MIN: f32 = 0.03;
const BOW_R_MAX: f32 = 0.8;
// 表的单位换到画面上：0.25mm 的雨滴主虹的峰值约为 1（与原来手画的那道虹一样亮），其余按表里的比例
const BOW_GAIN: f32 = 11.0;

// 彩虹：按离对日点的角距离与雨滴的半径（bow.z）查表
fn rainbow(rd: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    let rho = acos(clamp(dot(rd, -l), -1.0, 1.0));
    let row = log(clamp(u.bow.z, BOW_R_MIN, BOW_R_MAX) / BOW_R_MIN) / log(BOW_R_MAX / BOW_R_MIN) * (BOW_ROWS - 1.0);
    let uv = vec2<f32>((min(rho / BOW_ANGLE_MAX, 1.0) * (BOW_ANGLES - 1.0) + 0.5) / BOW_ANGLES, (row + 0.5) / TABLE_ROWS);
    return textureSampleLevel(drops_t, clamped, uv, 0.0).rgb * BOW_GAIN;
}

// 远处的阵雨：一片片从云底挂下来的雨幕，按方位取（在世界里不动，随风慢慢挪），竖着一缕缕的雨丝，离得近，能挂到很高
fn shower(rd: vec3<f32>) -> f32 {
    if (u.bow.y <= 0.0 || rd.y < -0.02) {
        return 0.0;
    }
    let az = atan2(rd.x, rd.z);
    let el = elevation(abs(rd));
    let drift = u.time.x * 0.0004;
    let big = textureSampleLevel(noise_t, wrapped, vec2<f32>(az * 0.3 + drift, 0.23), 0.0).r;
    let shafts = textureSampleLevel(noise_t, wrapped, vec2<f32>(az * 1.4 + drift * 3.0, el * 0.3 + 0.5), 1.0).r;
    let cover = smoothstep(0.12, 0.55, big);
    let top = 1.0 - smoothstep(24.0 * DEG, 40.0 * DEG, el);
    return cover * (0.8 + 0.2 * shafts) * top * u.bow.y;
}

// 雨幕后面是阵雨云底下的暗处，天被压暗、发灰；阳光从身后照在雨滴上，雨幕里才有彩虹
fn after_rain(rd: vec3<f32>, col: vec3<f32>, cloud: f32) -> vec3<f32> {
    // 近处的云挡在雨幕前面
    let m = shower(rd) * mix(0.25, 1.0, cloud);
    if (m <= 0.0) {
        return col;
    }
    let grey = luminance(col) * vec3<f32>(0.78, 0.84, 0.95);
    var c = mix(col, grey * 0.45, m * 0.75);
    // 雨幕散射出来的光不偏振；彩虹几乎全偏振，方向沿着弧（垂直于视线与太阳所在的面，同瑞利散射）
    pol_p *= 1.0 - m * 0.75;
    if (u.bow.x > 0.0) {
        let light = u.light_color.rgb * light_transmittance(camera_pos(), u.light_dir.xyz);
        let bow = rainbow(rd, u.light_dir.xyz) * light * m * u.bow.x * 0.05;
        c += bow;
        pol_p += BOW_POL * luminance(bow);
    }
    return c;
}

// 华的表（corona.rs，接在彩虹的表下面）：横轴离太阳 0..CORONA_ANGLE_MAX，纵轴水滴半径 CORONA_R_MIN..CORONA_R_MAX（微米，对数等分）。
// 衍射（Fraunhofer）加穿过水滴、在外面反射的两支几何光学，按水滴大小的分布、光盘、CIE 配色函数积过（对 Lorenz–Mie 测过），单位同彩虹的表
const CORONA_ANGLE_MAX: f32 = 32.0 * DEG;
const CORONA_ROW0: f32 = 8.0;
const CORONA_ROWS: f32 = 24.0;
const CORONA_R_MIN: f32 = 1.5;
const CORONA_R_MAX: f32 = 20.0;
// 表的单位换到画面上：5.5µm 的华在 3..6° 的彩环与原来手画的一样亮（贴着月亮的晕光比原来亮，原来压过一道 pow 0.55）
const CORONA_GAIN: f32 = 0.028;

// 离光源 theta、半径 radius（微米）的水滴：查表
fn corona_at(theta: f32, radius: f32) -> vec3<f32> {
    let row = log(clamp(radius, CORONA_R_MIN, CORONA_R_MAX) / CORONA_R_MIN) / log(CORONA_R_MAX / CORONA_R_MIN) * (CORONA_ROWS - 1.0);
    let uv = vec2<f32>(min(theta / CORONA_ANGLE_MAX, 1.0), (CORONA_ROW0 + row + 0.5) / TABLE_ROWS);
    return textureSampleLevel(drops_t, clamped, uv, 0.0).rgb;
}

// 华：薄云里大小差不多的水滴（半径 corona.y 微米）把光衍射成一圈圈彩环，紧挨光源的晕光发蓝白，外面一圈红棕，再往外是彩环。
// 环外面表里剩下的是云自己往前散射的光（穿过水滴的、衍射的尾巴），云层（scene.wgsl 的 cirrus）已经按相函数画了：
// 从第一道暗环的 3 倍到 4 倍淡掉
fn corona(rd: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    let theta = acos(clamp(dot(rd, l), -1.0, 1.0));
    let first = 0.61 * 0.55 / u.corona.y;
    if (theta > min(4.0 * first, CORONA_ANGLE_MAX)) {
        return vec3<f32>(0.0);
    }
    return corona_at(theta, u.corona.y) * CORONA_GAIN * (1.0 - smoothstep(3.0 * first, 4.0 * first, theta));
}

// 云上虹彩：太阳附近又薄又匀的云（卷积云、高积云、薄的卷云）里，水滴或小冰晶大小一致，衍射出一片片淡淡的粉红、浅绿，像贝壳里面。
// 只给这片云染一点色，亮度不变；颗粒大小随云的厚薄变，颜色跟着云的纹理慢慢变。
// 厚云的边上虽然也薄，但只有画面上一两个像素宽，染了色像镜头的色差：要这个像素和周围一小片（soft）都是薄的才算。
// cloud 为这个像素的云透光率，返回乘在颜色上的色调
fn iridescence(rd: vec3<f32>, l: vec3<f32>, cloud: f32, soft: f32) -> vec3<f32> {
    let theta = acos(clamp(dot(rd, l), -1.0, 1.0));
    let veil = 1.0 - cloud;
    let even = 1.0 - smoothstep(0.04, 0.16, abs(cloud - soft));
    let thin = smoothstep(0.03, 0.12, veil) * smoothstep(0.5, 0.3, veil) * smoothstep(0.55, 0.7, soft) * even;
    if (thin <= 0.0 || theta > 26.0 * DEG) {
        return vec3<f32>(1.0);
    }
    // 几度以内淹在太阳的光里，看不出颜色
    let near = smoothstep(2.5 * DEG, 7.0 * DEG, theta) * (1.0 - smoothstep(12.0 * DEG, 26.0 * DEG, theta));
    let i = corona_at(theta, mix(2.0, 4.5, saturate(veil * 2.5))) + vec3<f32>(1e-6);
    var tint = clamp(i / ((i.r + i.g + i.b) / 3.0), vec3<f32>(0.4), vec3<f32>(1.8));
    tint /= luminance(tint);
    return mix(vec3<f32>(1.0), tint, thin * near * 0.3 * u.glow.x);
}

// 天空层的云透光率在 uv 周围一小片（画面高度的百分之一多）的平均
fn soft_cloud(uv: vec2<f32>) -> f32 {
    let r = vec2<f32>(u.resolution.y / u.resolution.x, 1.0) * 0.014;
    var sum = 0.0;
    for (var i = 0; i < 6; i += 1) {
        let a = f32(i) * 1.0471976 + 0.4;
        sum += textureSampleLevel(scene_t, clamped, uv + vec2<f32>(cos(a), sin(a)) * r, 0.0).a;
    }
    return sum / 6.0;
}

// 夜里贴着地平线的余晖：太阳在地平线下十来度，朝它的那一边低空还有一层很淡的光，贴地的偏橙，往上变成青蓝，宽四五十度
fn twilight_arch(rd: vec3<f32>) -> vec3<f32> {
    let s = u.dusk.xyz;
    let h = max(elevation(rd), 0.0);
    let psi = azimuth_between(rd, s);
    let dip = max(-elevation(s), 1.0 * DEG);
    // 太阳沉得越深，光弧越低、越窄
    let height = 14.0 * DEG * exp(-dip / (12.0 * DEG));
    let side = exp(-psi * psi / (2.0 * pow(0.5 + height * 2.0, 2.0)));
    let up = exp(-h / height);
    let warm = vec3<f32>(1.0, 0.5, 0.24);
    let cool = vec3<f32>(0.3, 0.55, 0.9);
    let air = sqrt(transmittance(RG + u.forward.w, max(rd.y, 0.01)));
    return mix(warm, cool, saturate(h / (height * 1.2))) * side * up * air * u.glow.w;
}

// 地影与金星带：太阳刚落下时背着它看，地平线上一条灰蓝的带子是地球投在大气里的影子，影子上沿随太阳往下沉而升高；
// 影子上面一条粉色的金星带，是高处还照得到的红色落日光被往回散射。大气本身（天空视图）已经有了影子，这里只把两条带子的颜色分出来：
// 影子里偏冷、发灰，金星带偏粉，再往上过渡到暮色的蓝
fn earth_shadow(rd: vec3<f32>, col: vec3<f32>) -> vec3<f32> {
    let l = u.light_dir.xyz;
    let dip = -elevation(l);
    if (dip <= 0.0 || rd.y < -0.02) {
        return col;
    }
    let away = saturate(dot(normalize(vec2<f32>(rd.x, rd.z) + 1e-5), -normalize(vec2<f32>(l.x, l.z) + 1e-5)));
    let k = away * away * u.belt.x;
    let h = elevation(rd);
    let edge = dip * 0.8 + 0.8 * DEG;
    let shadow = smoothstep(edge + 1.2 * DEG, edge - 0.8 * DEG, h);
    let belt = exp(-pow((h - edge - 4.0 * DEG) / (3.5 * DEG), 2.0)) * (1.0 - shadow);
    let high = smoothstep(edge + 6.0 * DEG, edge + 22.0 * DEG, h);
    var c = mix(col, luminance(col) * vec3<f32>(0.62, 0.76, 1.08) * 0.9, shadow * k * 0.75);
    c *= mix(vec3<f32>(1.0), vec3<f32>(1.25, 0.92, 1.0), belt * k);
    c *= mix(vec3<f32>(1.0), vec3<f32>(0.68, 0.84, 1.28), high * k);
    return c;
}

// 天上的现象（在低云和山后面）：云上虹彩、曙暮光线、夜里的余晖与夜光云。col 为天空层在 uv 处的颜色，返回改过的
fn sky_optics(rd: vec3<f32>, uv: vec2<f32>, col: vec3<f32>, cloud: f32) -> vec3<f32> {
    let l = u.light_dir.xyz;
    var c = col;
    if (u.glow.x > 0.0 && dot(rd, l) > cos(26.0 * DEG) && cloud < 0.98) {
        c *= iridescence(rd, l, cloud, soft_cloud(uv));
    }
    if (u.glow.y > 0.0 && rd.y > 0.0) {
        // 曙暮光线：地平线外的云挡住阳光，在空气里投下的一道道影子。它们都是过太阳的大圆，所以只看绕太阳的角度；
        // 影子只把天压暗一些，太阳跟前和高处都淡
        var e1 = cross(l, vec3<f32>(0.0, 1.0, 0.0));
        e1 = normalize(e1 + vec3<f32>(1e-5, 0.0, 0.0));
        var e2 = cross(e1, l);
        if (e2.y < 0.0) {
            e2 = -e2;
        }
        let q = rd - dot(rd, l) * l;
        let psi = atan2(dot(q, e1), dot(q, e2));
        let t = u.time.x * 0.0008;
        let n = textureSampleLevel(noise_t, wrapped, vec2<f32>(psi * 0.55 + t, 0.37), 0.0).r * 0.7 + textureSampleLevel(noise_t, wrapped, vec2<f32>(psi * 1.5 - t, 0.71), 0.0).r * 0.3;
        let shade = smoothstep(0.46, 0.64, n);
        let theta = acos(clamp(dot(rd, l), -1.0, 1.0));
        // 背着太阳的那一边，同一些影子又往对日点收拢（反曙暮晖）
        // 汇到对日点之前就淡进地平线上的雾里，不然一圈辐条扎在一点上
        let anti = exp(-(PI - theta) / (40.0 * DEG)) * smoothstep(4.0 * DEG, 16.0 * DEG, PI - theta) * 0.8;
        let fade = (smoothstep(1.5 * DEG, 10.0 * DEG, theta) * exp(-theta / (40.0 * DEG)) + anti) * exp(-max(rd.y, 0.0) / 0.4);
        c *= 1.0 - u.glow.y * shade * fade;
    }
    if (u.belt.x > 0.0) {
        c = earth_shadow(rd, c);
    }
    if (u.glow.w > 0.0) {
        c += twilight_arch(rd) * cloud;
    }
    if (u.glow.z > 0.0) {
        c += noctilucent(rd, cloud) * u.glow.z;
    }
    return c;
}

// 夜光云：82 km 高的冰晶云，太阳在地平线下 6..16° 时只有它还照得到太阳，在暗下来的天上发出蓝白的光。
// 样子是一片片薄纱，里面是顺着一个方向拉长的波带，波带上横着更细的波纹（重力波）
fn noctilucent(rd: vec3<f32>, cloud: f32) -> vec3<f32> {
    if (rd.y < 0.005) {
        return vec3<f32>(0.0);
    }
    let o = camera_pos();
    let t = ray_sphere(o, rd, RG + 82.0).y;
    let p = o + rd * t;
    let s = u.dusk.xyz;
    // 从这一点朝太阳的光线离地心最近处：低于 20 km 就被地球和低层大气挡掉了
    let along = dot(p, s);
    let closest = select(length(p), sqrt(max(dot(p, p) - along * along, 0.0)), along < 0.0);
    let lit = smoothstep(RG + 12.0, RG + 28.0, closest);
    if (lit <= 0.0) {
        return vec3<f32>(0.0);
    }
    // 照到它的阳光擦着平流层过来，臭氧吃掉了黄、橙光：夜光云是蓝白的，只有贴着地影边上的那一点偏暖
    let sun = mix(vec3<f32>(1.0, 0.72, 0.5), vec3<f32>(1.0), smoothstep(RG + 18.0, RG + 40.0, closest));
    // 一个像素在这一层上盖住多远（km）：斜着看时沿视线拉得很长。比它细的波纹按细节层平均掉，不然混叠成一圈圈的花纹
    let foot = t * u.up.w * 2.0 / u.resolution.y / max(dot(rd, normalize(p)), 0.1);
    // 整个图案被大尺度的风轻轻扭一下（扭得多了波带成了大理石花纹）
    // 波带斜着跨过视线（转 35°）：正对着横跨的话，远处压扁成一条条等距的横线，像扫描线；斜着的往地平线上一点收拢，照片里就是这样
    let w = p.xz + (textureSampleLevel(noise_t, wrapped, p.xz / 1400.0 + vec2<f32>(0.71, 0.29), 0.0).rg - 0.5) * 30.0;
    let q = vec2<f32>(w.x * 0.819 - w.y * 0.574, w.x * 0.574 + w.y * 0.819);
    let drift = u.time.x * 0.0003;
    let patches = smoothstep(0.48, 0.8, textureSampleLevel(noise_t, wrapped, q / 1300.0 + vec2<f32>(0.13, 0.41), 0.0).r);
    let bands = textureSampleLevel(noise_t, wrapped, vec2<f32>(q.x / 900.0, q.y / 60.0) + drift, nlc_lod(foot, 60.0)).r * 0.6
        + textureSampleLevel(noise_t, wrapped, vec2<f32>(q.x / 500.0, q.y / 24.0) - drift, nlc_lod(foot, 24.0)).r * 0.4;
    let billows = textureSampleLevel(noise_t, wrapped, vec2<f32>(q.x / 12.0, q.y / 70.0) - drift, nlc_lod(foot, 12.0)).r;
    let density = patches * saturate(0.4 + (bands - 0.5) * 1.15 + (billows - 0.5) * 0.55);
    // 斜着看穿这一层：越贴地平线越厚，但也被低层大气吃得越多（贴地平线的发黄，颜色只留一部分：调色会把它放大）
    let slant = min(1.0 / max(rd.y, 0.08), 5.0);
    let tr = transmittance(RG + u.forward.w, max(rd.y, 0.01));
    let path = mix(vec3<f32>(luminance(tr)), tr, 0.55);
    let phase = 1.0 + 0.6 * dot(rd, s);
    return sun * vec3<f32>(0.68, 0.9, 1.2) * density * slant * path * phase * lit * 0.0025 * cloud;
}

// 周期为 period（km）的噪声在一个像素盖住 foot（km）时该取的细节层（噪声图 256 个像素一个周期）
fn nlc_lod(foot: f32, period: f32) -> f32 {
    return clamp(log2(foot * 256.0 / period), 0.0, 7.0);
}
