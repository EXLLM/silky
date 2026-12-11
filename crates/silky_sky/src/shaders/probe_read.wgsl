// 读光照探针（见 probe.wgsl）：朝 n 这个方向的表面收到的天光

@group(0) @binding(11) var probe_t: texture_2d<f32>;

fn probe(n: vec3<f32>) -> vec3<f32> {
    let uv = vec2<f32>(atan2(n.x, n.z) / (2.0 * PI) + 0.5, 0.5 - asin(clamp(n.y, -1.0, 1.0)) / PI);
    return textureSampleLevel(probe_t, wrapped, uv, 0.0).rgb;
}

// 相机坐标（x 右、y 上、z 朝向观众）→ 世界坐标
fn camera_to_world(n: vec3<f32>) -> vec3<f32> {
    return u.right.xyz * n.x + u.up.xyz * n.y - u.forward.xyz * n.z;
}

// 世界 → 相机坐标
fn world_to_camera(d: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(d, u.right.xyz), dot(d, u.up.xyz), -dot(d, u.forward.xyz));
}

// 地面上收到的直射光（太阳或月亮），算上大气
fn ground_light() -> vec3<f32> {
    // 背景图的那盏灯（lamp.rs）：不过大气，从哪个方向来都照得到
    if (u.lens.y > 0.5) {
        return u.light_color.rgb;
    }
    return light_transmittance(vec3<f32>(0.0, RG + 0.02, 0.0), u.light_dir.xyz) * u.light_color.rgb * (1.0 - u.weather.y);
}

// 云飘过太阳时的明暗：屏幕坐标 p 上慢慢移动的一片片影子，1 为不挡。没有云、或者整个天都是云时恒为 1
fn cloud_drift(p: vec2<f32>, noise: f32) -> f32 {
    if (u.clouds.x <= 0.0) {
        return 1.0;
    }
    return 1.0 - smoothstep(0.46, 0.6, noise) * 0.8 * (1.0 - u.weather.y);
}

fn drift_uv(p: vec2<f32>) -> vec2<f32> {
    let aspect = u.resolution.x / u.resolution.y;
    return vec2<f32>(p.x * aspect, p.y) * 0.21 + u.wind.xy * 0.8;
}
