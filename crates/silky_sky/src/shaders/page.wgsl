// 页面上的光影。天空和窗口里此刻的画面都在手里，两者不同的地方就是盖在天空上的东西（消息、对白框、人物、抽屉）：
// - 遮挡图：画面与天空的差。半透明的东西差得少，挡得也少，正好符合物理；
// - 光束：从亮的天空出发，朝光源方向径向模糊。云、山、人物、气泡都在挡，缝隙里漏出来的就是一道道光（屏幕空间的体积散射）；
// - 投影：一个点朝光走一段路，路上有多少比例被挡住，它就暗多少。离遮挡物越远影子越淡、越散，就是体积里的阴影；
// - 表面：盖在天空上的东西染上这一刻的环境色，朝着光的边缘亮起来。

@group(0) @binding(6) var noise_t: texture_2d<f32>;

struct Page {
    // 光源的屏幕位置（窗口的 0..1）
    light: vec2<f32>,
    // 1 光源在画面这一侧，径向；0 在相机身后，平行光
    radial: f32,
    // 光束强度
    rays: f32,
    // 拷贝的画面里用到的部分（归一化）
    copy_uv: vec2<f32>,
    // 这一遍径向模糊的步长（屏幕的比例）
    reach: f32,
    // 投影强度
    shadow: f32,
    // 拷贝的区域（窗口的设备像素）
    rect: vec4<f32>,
    viewport: vec2<f32>,
    // 表面受光的强度
    surface: f32,
    // 这一遍投影模糊的步长（屏幕的比例）
    shadow_reach: f32,
    // 光的颜色（显示空间）
    color: vec4<f32>,
    // 环境色（亮度归一）
    tint: vec4<f32>,
    // 相机坐标里指向光源，w 为雨的强度
    light_cam: vec4<f32>,
}

@group(1) @binding(0) var<uniform> p: Page;
@group(1) @binding(1) var page_t: texture_2d<f32>;
@group(1) @binding(2) var sky_t: texture_2d<f32>;
@group(1) @binding(3) var low_t: texture_2d<f32>;
// 这一帧人物盖住的地方（sky.rs 的 ActorMask，窗口大小）：人物的颜色和身后的背景再像也算盖着
@group(1) @binding(4) var actor_t: texture_2d<f32>;

// 这一块窗口上的 uv（0..1 铺满拷贝的区域）→ 窗口的 uv
fn window_uv(uv: vec2<f32>) -> vec2<f32> {
    return (p.rect.xy + uv * p.rect.zw) / p.viewport;
}

fn coverage(page: vec3<f32>, sky: vec3<f32>, w: vec2<f32>) -> f32 {
    let d = abs(page - sky);
    return max(smoothstep(0.018, 0.14, max(d.x, max(d.y, d.z))), textureSampleLevel(actor_t, clamped, w, 0.0).r);
}

// 第一步：缩小。r 遮挡，g 光源（亮的天空，且没有被挡），b 投影（从遮挡开始）
@fragment
fn fs_occlusion(v: V) -> @location(0) vec4<f32> {
    let w = window_uv(v.uv);
    let page = textureSampleLevel(page_t, clamped, v.uv * p.copy_uv, 0.0).rgb;
    let sky = textureSampleLevel(sky_t, clamped, w, 0.0).rgb;
    let cover = coverage(page, sky, w);
    let l = luminance(sky);
    let to_light = (w - p.light) * vec2<f32>(p.viewport.x / p.viewport.y, 1.0);
    let near = exp(-dot(to_light, to_light) * 1.6);
    let emit = (1.0 - cover) * smoothstep(0.42, 0.95, l) * near;
    return vec4<f32>(cover, emit, cover, 1.0);
}

const RAY_TAPS: i32 = 8;

// 窗口上朝着光的方向（单位长度，按屏幕高度量）
fn toward_light(w: vec2<f32>) -> vec2<f32> {
    let aspect = p.viewport.x / p.viewport.y;
    if (p.radial > 0.5) {
        return normalize((p.light - w) * vec2<f32>(aspect, 1.0) + vec2<f32>(1e-4, 0.0));
    }
    // 光在相机身后：影子朝画面里面落，屏幕上看是平行的
    return normalize(vec2<f32>(p.light_cam.x, -p.light_cam.y) + vec2<f32>(1e-4, 0.0));
}

// 第二步：沿光线模糊，走几遍，每遍步长不同（8×8×8 个样本只花 24 次采样）。g 朝光源的径向模糊是光束；b 朝光走一段的平均是投影
@fragment
fn fs_rays(v: V) -> @location(0) vec4<f32> {
    let w = window_uv(v.uv);
    let aspect = p.viewport.x / p.viewport.y;
    let scale = p.rect.zw / p.viewport;
    let dir = (p.light - w) * p.reach / scale;
    let along = toward_light(w) * vec2<f32>(1.0 / aspect, 1.0) * p.shadow_reach / scale;
    var glow = 0.0;
    var shade = 0.0;
    var weight = 0.0;
    var k = 1.0;
    for (var i = 0; i < RAY_TAPS; i += 1) {
        let t = (f32(i) + 0.5) / f32(RAY_TAPS);
        glow += textureSampleLevel(low_t, clamped, v.uv + dir * t, 0.0).g * k;
        shade += textureSampleLevel(low_t, clamped, v.uv + along * t, 0.0).b;
        weight += k;
        k *= 0.94;
    }
    // 遮挡图也磨一磨：深色的人物盖在暗水面上时，画面和天空差不多，只有波光那几点算“挡住了”，边缘高光会沿着这些点亮成一片碎屑
    let t = 1.0 / vec2<f32>(textureDimensions(low_t));
    let keep = (textureSampleLevel(low_t, clamped, v.uv, 0.0).r
        + textureSampleLevel(low_t, clamped, v.uv + vec2<f32>(t.x, 0.0), 0.0).r
        + textureSampleLevel(low_t, clamped, v.uv - vec2<f32>(t.x, 0.0), 0.0).r
        + textureSampleLevel(low_t, clamped, v.uv + vec2<f32>(0.0, t.y), 0.0).r
        + textureSampleLevel(low_t, clamped, v.uv - vec2<f32>(0.0, t.y), 0.0).r) * 0.2;
    return vec4<f32>(keep, glow / weight, shade / f32(RAY_TAPS), 1.0);
}

// 最后：贴回窗口
@vertex
fn vs_page(@builtin(vertex_index) i: u32) -> V {
    let unit = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
    let q = p.rect.xy + unit * p.rect.zw;
    var o: V;
    o.pos = vec4<f32>(q / p.viewport * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    o.uv = unit;
    return o;
}

@fragment
fn fs_page(v: V) -> @location(0) vec4<f32> {
    let w = window_uv(v.uv);
    let page = textureSampleLevel(page_t, clamped, v.uv * p.copy_uv, 0.0);
    let sky = textureSampleLevel(sky_t, clamped, w, 0.0).rgb;
    let cover = coverage(page.rgb, sky, w);
    let low = textureSampleLevel(low_t, clamped, v.uv, 0.0);
    var col = page.rgb;
    // 投影只落在天空上。挡掉的是空气里散射的光：离光源近的地方这部分光最多，远处的天空本来就不靠它亮
    let to_light = (w - p.light) * vec2<f32>(p.viewport.x / p.viewport.y, 1.0);
    let air = mix(0.3, 0.3 + 0.7 * exp(-dot(to_light, to_light) * 1.1), p.radial);
    col *= 1.0 - smoothstep(0.02, 0.9, low.b) * p.shadow * air * (1.0 - cover);
    // 表面：染上环境色，云飘过时暗一点
    let drift = cloud_drift(w, textureSampleLevel(noise_t, wrapped, drift_uv(w), 2.0).r);
    let tinted = col * mix(vec3<f32>(1.0), p.tint.rgb, p.tint.a) * mix(1.0, drift, p.surface * 0.06);
    col = mix(col, tinted, cover);
    // 朝着光的边缘：遮挡图的梯度就是这块东西边缘的朝向
    let t = 1.0 / vec2<f32>(textureDimensions(low_t));
    let gx = textureSampleLevel(low_t, clamped, v.uv + vec2<f32>(t.x, 0.0), 0.0).r - textureSampleLevel(low_t, clamped, v.uv - vec2<f32>(t.x, 0.0), 0.0).r;
    let gy = textureSampleLevel(low_t, clamped, v.uv + vec2<f32>(0.0, t.y), 0.0).r - textureSampleLevel(low_t, clamped, v.uv - vec2<f32>(0.0, t.y), 0.0).r;
    let toward = toward_light(w);
    let rim = saturate(dot(-vec2<f32>(gx, gy), toward)) * cover * p.surface;
    col += p.color.rgb * rim * 0.4;
    // 光束：加在最上面（滤色，不会把白色的东西烧穿），人物和气泡之间、之上的空气一样在发光
    let rays = clamp(p.color.rgb * low.g * p.rays * mix(1.25, 0.2, cover), vec3<f32>(0.0), vec3<f32>(1.0));
    col = vec3<f32>(1.0) - (vec3<f32>(1.0) - clamp(col, vec3<f32>(0.0), vec3<f32>(1.0))) * (vec3<f32>(1.0) - rays);
    if (p.light_cam.w > 0.0) {
        // 雨滴的辐亮度按背景那台相机映射成显示颜色，往它混（见 rain.wgsl）
        let drop = tonemap(drop_radiance() * u.time.z * u.grade.rgb);
        col = col + (drop - col) * rain_mix(drop, col, near_rain(w) * p.light_cam.w);
    }
    return vec4<f32>(col, 1.0);
}

// 落在人物和气泡前面的雨：离得近，粗一些、快一些、稀一些。焦点在人物上，越近越虚：
// 一米上下的那层略虚，最近的那层（半米内）糊成又宽又淡的一道道
fn near_rain(w: vec2<f32>) -> f32 {
    let s = w * vec2<f32>(p.viewport.x / p.viewport.y, 1.0);
    let width = 1.2 / p.viewport.y;
    var k = rain_layer(s, 5.0, vec2<f32>(0.024, 0.32), 1.6, 0.4, width, 0.55, width * 0.8) * 0.3;
    k += rain_layer(s, 4.0, vec2<f32>(0.04, 0.5), 2.3, 0.4, width * 1.3, 0.5, width * 2.5) * 0.36;
    k += rain_layer(s, 7.0, vec2<f32>(0.09, 0.9), 3.4, 0.45, width * 2.0, 0.35, width * 9.0) * 0.5;
    return k * rain_veil(s);
}
