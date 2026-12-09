// 低分辨率的 HDR 天空层：大气 + 云 + 极光 + 银河。没有锐利边缘，分辨率低也看不出来；每次只抖动着算一份，
// 和上一帧的结果累积。a 通道是云的透射率：星星、太阳、光束都要用。
// 有云的场景每帧只重算六十四分之一（云调快时十六分之一）的像素，别的沿用上一帧，省下来的都用在云的步数上。
// 沿用的那些按风把云带走了多远挪过来（重投影，见 history_uv）：相机不动，画面上会动的只有云。
// 不挪的话，天空调快之后云每帧走好几分之一个像素，没轮到重算的像素落在后面，云的边上一圈方格状的阶梯

@group(0) @binding(6) var noise_t: texture_2d<f32>;
@group(0) @binding(7) var aurora_t: texture_2d<f32>;
@group(0) @binding(8) var history_t: texture_2d<f32>;
@group(0) @binding(12) var volume_t: texture_3d<f32>;

const CLOUD_STEPS: i32 = 26;
const LIGHT_STEPS: i32 = 4;
// 云里的步子比外面小几倍，走出云之后再走几步才换回大步
const FINE_STEP: f32 = 4.0;
const STEPS_INSIDE: i32 = 6;
const AURORA_SLICES: i32 = 28;
// 云图一张的边长（km）
const CLOUD_TILE: f32 = 34.0;
// 三维噪声一张的边长（km）：云团、边缘的细节
const BASE_KM: f32 = 8.5;
const DETAIL_KM: f32 = 1.9;
// 厚云里来回散射的光：上面只算了几次，亮度还差这么多倍
const CLOUD_SCATTER: f32 = 3.0;

// 重算的先后：8×8 的 Bayer 阵，相邻的像素不在相邻的帧
fn phase(p: vec2<f32>) -> u32 {
    let a = vec2<u32>(p);
    let x = a.x & 7u;
    let y = (a.x ^ a.y) & 7u;
    return ((x & 1u) << 5u) | ((y & 1u) << 4u) | ((x & 2u) << 2u) | ((y & 2u) << 1u) | ((x & 4u) >> 1u) | ((y & 4u) >> 2u);
}

fn pixel_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn remap(x: f32, a: f32, b: f32) -> f32 {
    return saturate((x - a) / (b - a));
}

// 低云的密度（0..1）。p 以地心为原点，alt 为海拔（km），lod 为噪声的细节层。fine 为假时不咬边：朝太阳走的那几步用不着
fn cloud_density(p: vec3<f32>, alt: f32, lod: f32, fine: bool) -> f32 {
    let base = u.clouds.y;
    let top = u.clouds.z;
    let hn = (alt - base) / (top - base);
    if (hn <= 0.0 || hn >= 1.0) {
        return 0.0;
    }
    let xz = p.xz + u.wind.xy;
    // 天气图：一片一片的云团，覆盖率由它决定
    let w = textureSampleLevel(noise_t, wrapped, xz / (CLOUD_TILE * 2.6) + vec2<f32>(0.13, 0.41), 1.0).r;
    let cover = saturate(u.clouds.x + (w - 0.5) * 1.1);
    if (cover <= 0.0) {
        return 0.0;
    }
    // 云底平，云顶圆，越往上越瘦。profile 用了两回，各管各的、不是重复乘：
    // 一回压在噪声上（阈值不变，越往上噪声越弱，留下的云团越小）定的是形状；一回乘在最后，是密度在云层上下两边
    // 归零的包络（hn 出了 (0, 1) 直接返回 0，不乘的话云底、云顶一刀切开；铺满的云层 deck 也只靠它分出上下）
    let profile = smoothstep(0.0, 0.05, hn) * smoothstep(1.0, 0.25, hn);
    let q = vec3<f32>(xz.x, alt * 1.7, xz.y);
    let scale = u.cirrus.w;
    let n = textureSampleLevel(volume_t, wrapped, q / (BASE_KM * scale), lod).r;
    let d = remap(n * (0.4 + 0.6 * profile), 1.0 - cover * 0.62, 1.0 - cover * 0.2);
    // 铺满天空的云层：底子是实的，云团只让它厚薄不一
    let deck = saturate((u.clouds.x - 1.0) * 5.0) * (0.1 + 0.9 * n * n);
    if (!fine || d <= 0.0) {
        return max(d, deck) * profile;
    }
    // 细节只咬云的边缘：底下碎、顶上是一团团的菜花
    let e = textureSampleLevel(volume_t, wrapped, (q + vec3<f32>(alt * 0.4, 0.0, -alt * 0.3)) / (DETAIL_KM * scale), lod);
    let k = textureSampleLevel(volume_t, wrapped, (q.zxy - vec3<f32>(alt * 0.2, 0.0, 0.0)) / (DETAIL_KM * scale * 0.31), lod + 1.2);
    // Worley 的亮处是一个个小球：咬掉球和球之间的缝，留下鼓起来的一团团，反过来咬就成了海绵
    let bite = mix((1.0 - e.b) * 0.6 + 0.2, 1.0 - e.g, smoothstep(0.05, 0.45, hn)) * 0.8 + (1.0 - k.g) * 0.2;
    return max(remap(d, bite * 0.62, bite * 0.62 + 0.1), deck) * profile;
}

fn hg(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (4.0 * PI * pow(max(1.0 + g2 - 2.0 * g * c, 1e-4), 1.5));
}

// 云里的相函数：前向尖峰加一点后向
fn cloud_phase(c: f32) -> f32 {
    return mix(hg(c, 0.78), hg(c, -0.28), 0.32);
}

// 云的亮度：一次散射加几次散射的近似（Wrenninge 的 octave 法）
fn cloud_light(tau: f32, c: f32) -> f32 {
    var a = 1.0;
    var b = 1.0;
    var g = 1.0;
    var s = 0.0;
    for (var i = 0; i < 4; i += 1) {
        s += a * exp(-b * tau) * mix(hg(c, 0.78 * g), hg(c, -0.28 * g), 0.32);
        a *= 0.5;
        b *= 0.4;
        g *= 0.5;
    }
    return s;
}

struct CloudResult {
    lum: vec3<f32>,
    trans: f32,
}

fn march_clouds(rd: vec3<f32>, jitter: f32) -> CloudResult {
    var o: CloudResult;
    o.lum = vec3<f32>(0.0);
    o.trans = 1.0;
    if (u.clouds.x <= 0.0 || rd.y < 0.002) {
        return o;
    }
    let cam = camera_pos();
    let t0 = ray_sphere(cam, rd, RG + u.clouds.y).y;
    let t1 = min(ray_sphere(cam, rd, RG + u.clouds.z).y, t0 + 70.0);
    if (t1 <= t0) {
        return o;
    }
    let l = u.light_dir.xyz;
    let c = dot(rd, l);
    // 铺满天空的云层没有轮廓，又厚又平缓：不换小步，朝太阳也少走几步，不然每个像素都走到头，贵好几倍
    let flat_deck = u.clouds.x > 1.0;
    let dt = (t1 - t0) / select(f32(CLOUD_STEPS), 12.0, flat_deck);
    let shrink = select(FINE_STEP, 1.0, flat_deck);
    let light_steps = select(LIGHT_STEPS, 2, flat_deck);
    // 远处用模糊的噪声：贴图的一个纹素不够一个像素时要平均掉，不然地平线上全是闪烁的噪点
    let lod = clamp(log2(max(t0, 1.0) / 30.0), 0.0, 3.0);
    let sigma = u.clouds.w;
    // 环境光：头顶的天光与地平线的余晖
    let ambient = sky_view(vec3<f32>(0.0, 1.0, 0.0)) * 3.2 + sky_view(normalize(l * vec3<f32>(1.0, 0.0, 1.0) + vec3<f32>(0.0, 0.06, 0.0))) * 0.9;
    var t = t0 + dt * jitter;
    var trans = 1.0;
    var lum = vec3<f32>(0.0);
    var depth_sum = 0.0;
    var depth_w = 0.0;
    // 空的地方大步走、不咬边；一进云就退回一步，换小步走，走出云好几步才换回去。云的轮廓都在这几步上
    var inside = 0;
    for (var i = 0; i < CLOUD_STEPS * 3; i += 1) {
        if (t >= t1) {
            break;
        }
        let p = cam + rd * t;
        let alt = length(p) - RG;
        let fine = inside > 0;
        let d = cloud_density(p, alt, lod, fine);
        if (!fine) {
            if (d > 0.0) {
                inside = STEPS_INSIDE;
                t = select(max(t - dt, t0), t, flat_deck);
            } else {
                t += dt;
            }
            continue;
        }
        let ds_view = dt / shrink;
        if (d > 0.002) {
            inside = STEPS_INSIDE;
            // 朝光源走几步，看这一点被挡了多少
            var tau = 0.0;
            var s = 0.0;
            var ds = select(0.07, 0.4, flat_deck);
            for (var k = 0; k < light_steps; k += 1) {
                s += ds;
                let q = p + l * s;
                tau += cloud_density(q, length(q) - RG, lod + 0.5, k == 0) * ds;
                ds *= 2.4;
            }
            let hn = saturate((alt - u.clouds.y) / (u.clouds.z - u.clouds.y));
            let sun = light_transmittance(p, l) * u.light_color.rgb;
            let powder = 1.0 - 0.6 * exp(-tau * sigma * 2.2);
            let source = sun * cloud_light(tau * sigma, c) * powder * CLOUD_SCATTER + ambient * (0.28 + 0.72 * hn) * 0.11;
            let step_t = exp(-d * sigma * ds_view);
            lum += trans * (1.0 - step_t) * source;
            depth_sum += trans * (1.0 - step_t) * t;
            depth_w += trans * (1.0 - step_t);
            trans *= step_t;
            if (trans < 0.03) {
                break;
            }
        } else {
            inside -= 1;
        }
        t += ds_view;
    }
    if (depth_w > 0.0) {
        // 空气透视：云离得越远，它和相机之间的空气越亮，颜色越接近地平线
        let dist = depth_sum / depth_w;
        let air = exp(-dist / u.haze.z);
        lum = lum * air + (1.0 - trans) * (1.0 - air) * sky_view(rd);
    }
    o.lum = lum;
    o.trans = trans;
    return o;
}

// 卷云：高空薄薄一层，太阳落下去之后还被照着
fn cirrus(rd: vec3<f32>) -> CloudResult {
    var o: CloudResult;
    o.lum = vec3<f32>(0.0);
    o.trans = 1.0;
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
    let d = remap(a.r * 0.62 + b.r * 0.38, 1.0 - u.cirrus.x, 1.0);
    if (d <= 0.0) {
        return o;
    }
    let tau = d * d * u.cirrus.z;
    let l = u.light_dir.xyz;
    let c = dot(rd, l);
    let sun = light_transmittance(p, l) * u.light_color.rgb;
    let trans = exp(-tau);
    let air = exp(-t / (u.haze.z * 3.0));
    let source = (sun * (hg(c, 0.72) * 0.75 + 0.09) + sky_view(vec3<f32>(0.0, 1.0, 0.0)) * 0.5) * air + sky_view(rd) * (1.0 - air);
    o.lum = source * (1.0 - trans);
    o.trans = trans;
    return o;
}

// 极光：按高度切片，每一片从极光图（见 aurora.wgsl）上取这个位置的强度，再按高度给颜色：
// 底边 100 km 左右是原子氧 557.7 nm 的绿，往上渐渐变成 200 km 以上 630 nm 的红，能量高时底边露出氮的紫
fn aurora_color(h: f32, e: f32) -> vec3<f32> {
    let h0 = 98.0 - 7.0 * e;
    let edge = smoothstep(h0 - 3.0, h0 + 5.0, h);
    let green = edge * exp(-(h - h0) / 42.0);
    let dr = (h - h0 - 130.0) / 85.0;
    let red = edge * exp(-dr * dr) * 0.15;
    let db = (h - h0 + 1.0) / 5.5;
    let violet = exp(-db * db) * (0.25 + e * 1.2);
    return green * vec3<f32>(0.075, 1.0, 0.29) + red * vec3<f32>(1.0, 0.075, 0.24) + violet * vec3<f32>(0.46, 0.13, 0.95);
}

fn aurora(rd: vec3<f32>, jitter: f32) -> vec3<f32> {
    if (u.night.w <= 0.0 || rd.y < 0.0) {
        return vec3<f32>(0.0);
    }
    let cam = camera_pos();
    var lum = vec3<f32>(0.0);
    for (var i = 0; i < AURORA_SLICES; i += 1) {
        let k = (f32(i) + jitter) / f32(AURORA_SLICES);
        let h = mix(88.0, 330.0, k * k);
        let dh = 242.0 * 2.0 * max(k, 0.03) / f32(AURORA_SLICES);
        let t = ray_sphere(cam, rd, RG + h).y;
        let p = cam + rd * t;
        // 磁力线不是垂直的：越高越往南偏
        let at = aurora_uv(p.xz + vec2<f32>(0.03, -0.3) * (h - 100.0));
        let e = textureSampleLevel(aurora_t, clamped, at, 0.0);
        if (e.r > 0.0005) {
            let mu = max(dot(rd, normalize(p)), 0.1);
            lum += aurora_color(h, e.g) * e.r * dh / mu;
        }
    }
    // 空气吸收：贴地平线的部分暗下去、偏红
    let t_view = transmittance(RG + u.forward.w, max(rd.y, 0.015));
    return lum * t_view * u.night.w * 0.00006;
}

// 银河：银道面一条带，银心鼓起，尘埃带把它从中间撕开
fn milky_way(rd: vec3<f32>) -> vec3<f32> {
    if (u.night.y <= 0.0) {
        return vec3<f32>(0.0);
    }
    let d = vec3<f32>(dot(u.star_x.xyz, rd), dot(u.star_y.xyz, rd), dot(u.star_z.xyz, rd));
    let lat = asin(clamp(d.y, -1.0, 1.0));
    let lon = atan2(d.x, d.z);
    // 噪声按天球上的方向取，经纬线的拉伸不会变成条纹
    let q = d.xz / (1.0 + abs(d.y)) * 1.7 + vec2<f32>(0.37, 0.11);
    let n1 = textureSampleLevel(noise_t, wrapped, q * 0.72, 0.0);
    let n2 = textureSampleLevel(noise_t, wrapped, q * 2.1 + n1.rg * 0.12, 0.0);
    let n3 = textureSampleLevel(noise_t, wrapped, q * 5.3 + n2.rg * 0.06, 0.0);
    let warp_lat = lat + (n1.r - 0.5) * 0.07;
    let band = exp(-pow(abs(warp_lat) / 0.135, 1.7));
    let halo = exp(-pow(abs(lat) / 0.42, 2.0));
    let bulge = exp(-lon * lon / 0.26) * exp(-lat * lat / 0.04);
    let clump = n1.r * 0.45 + n2.r * 0.35 + n3.r * 0.2;
    // 尘埃带：沿银道的裂缝，边缘参差，只把光压暗不压死
    let rift = smoothstep(0.075, 0.0, abs(warp_lat + (n2.r - 0.5) * 0.1)) * smoothstep(0.3, 0.6, n1.g * 0.5 + n2.g * 0.3 + n3.r * 0.3);
    let glow = (band * (0.3 + 0.95 * clump * clump) + bulge * 1.5 * (0.5 + clump)) * (1.0 - rift * 0.72) + halo * 0.07;
    // 星光积起来的颜色：银心是老恒星，偏暖的米白；旋臂偏冷的白。原来暖的一头太饱和，暗处看着是一抹棕
    let warm = vec3<f32>(1.0, 0.9, 0.76);
    let cool = vec3<f32>(0.8, 0.87, 1.0);
    return mix(cool, warm, saturate(bulge * 1.5 + band * 0.18)) * glow * u.night.y;
}

// 气辉：夜空贴地平线的一圈淡绿
fn airglow(rd: vec3<f32>) -> vec3<f32> {
    let k = exp(-max(rd.y, 0.0) * 5.0);
    return vec3<f32>(0.32, 0.5, 0.36) * k * u.night.z;
}

// 这个像素此刻看到的云，上一帧在哪：视线打到云底那层球面上的点，往风的上游挪 motion，再投回屏幕。
// 云是一整片随风平移的场，云底附近的轮廓最显眼，按云底挪；高处的云、卷云差一点视差，几帧之内就重算到了
fn history_uv(uv: vec2<f32>, rd: vec3<f32>) -> vec2<f32> {
    if (u.clouds.x <= 0.0 || rd.y < 0.002 || all(u.motion.xy == vec2<f32>(0.0))) {
        return uv;
    }
    let cam = camera_pos();
    let p = cam + rd * ray_sphere(cam, rd, RG + u.clouds.y).y;
    return screen_uv(normalize(p + vec3<f32>(u.motion.x, 0.0, u.motion.y) - cam));
}

@fragment
fn fs_scene(v: V) -> @location(0) vec4<f32> {
    let rd = camera_ray(v.uv);
    // 挪过来的按双线性取：与每帧全部重算的结果对照（天空 8 倍速、真实设置），误差比不挪小三成；
    // Catmull-Rom 三次插值反而差一点，在云的边上留一道道细纹
    let old = textureSampleLevel(history_t, clamped, history_uv(v.uv, rd), 0.0);
    // 前几帧算全部，画面一出来就是完整的。云被调快时间隔缩短到四分之一，不然边上追不上，看得出方格
    let shift = u32(u.weather.w);
    if (u.clouds.x > 0.0 && u.time.y >= 6.0 && phase(v.pos.xy) >> shift != u32(u.time.y) % (64u >> shift)) {
        return old;
    }
    // 每个像素隔很多帧才轮到一次，抖动不能靠相邻像素互补（ign 会在云上留下斜纹），用白噪声
    let jitter = fract(pixel_hash(v.pos.xy) + floor(u.time.y / 64.0) * 0.61803398875);
    var lum = sky_view(rd);
    lum += milky_way(rd) + airglow(rd);
    lum += aurora(rd, jitter);
    let high = cirrus(rd);
    lum = lum * high.trans + high.lum;
    let low = march_clouds(rd, jitter);
    lum = lum * low.trans + low.lum;
    let out = vec4<f32>(lum, low.trans * high.trans);
    return mix(old, out, u.time.w);
}

// 光照探针的来源（probe.wgsl）：整片天连云一起画进一张小的经纬度图，地平线以下为 0。云只按固定的抖动走一遍
// （这么小一张图，卷积之后看不出台阶），极光、银河、气辉也算进去
@fragment
fn fs_capture(v: V) -> @location(0) vec4<f32> {
    let lon = (v.uv.x - 0.5) * 2.0 * PI;
    let lat = (0.5 - v.uv.y) * PI;
    let rd = vec3<f32>(cos(lat) * sin(lon), sin(lat), cos(lat) * cos(lon));
    if (rd.y <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    var lum = sky_view(rd) + milky_way(rd) + airglow(rd) + aurora(rd, 0.5);
    let high = cirrus(rd);
    lum = lum * high.trans + high.lum;
    let low = march_clouds(rd, 0.5);
    lum = lum * low.trans + low.lum;
    return vec4<f32>(lum, 1.0);
}

// 人物所在的地方照得到多少太阳（1×1，actor.wgsl 的 sun_vis_t；合成里的眩光、水面闪光、地面受光也用它）：朝太阳那几条线上低云、卷云的透射率。
// 云影边上的半影有几百米宽，落在一个人身上是整个人一起暗下去、亮起来，不是一块一块的。原来只取日心一条线，云边扫过时一两帧就从 1 跳到 0
// （时钟调快 8 倍时更快）：改成日盘和它外面一圈半影上七条线的平均，再按真实时间往上一次的值平滑（history_t 是上一次的结果）
const SUN_SHADE_TAU: f32 = 0.35;

@fragment
fn fs_sun_shade(v: V) -> @location(0) vec4<f32> {
    let l = u.light_dir.xyz;
    let a = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(l.y) > 0.9);
    let t = normalize(cross(a, l));
    let b = cross(l, t);
    // 半影比日盘宽一倍：云的边本来就是软的，日盘那么小的一点在几十公里外的云上只扫过几百米
    let r = max(u.light_dir.w, 0.004) * 2.0;
    var k = march_clouds(l, 0.5).trans * cirrus(l).trans;
    for (var i = 0; i < 6; i += 1) {
        let ang = f32(i) * (PI / 3.0);
        let d = normalize(l + (t * cos(ang) + b * sin(ang)) * r);
        k += march_clouds(d, 0.5).trans * cirrus(d).trans;
    }
    k /= 7.0;
    let old = textureLoad(history_t, vec2<i32>(0), 0).r;
    let w = select(1.0 - exp(-u.clock.x / SUN_SHADE_TAU), 1.0, u.clock.y > 0.5);
    let s = mix(old, k, w);
    return vec4<f32>(s, s, s, 1.0);
}
