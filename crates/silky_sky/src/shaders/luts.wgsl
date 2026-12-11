// 三张大气查找表的画法（见 atmosphere.wgsl）

const TRANSMITTANCE_STEPS: i32 = 40;
const MULTI_DIRS: i32 = 64;
const MULTI_STEPS: i32 = 20;
const VIEW_STEPS: i32 = 32;

@fragment
fn fs_transmittance(v: V) -> @location(0) vec4<f32> {
    let x = from_texel(v.uv, TRANSMITTANCE_SIZE);
    let h = sqrt(RT * RT - RG * RG);
    let rho = h * saturate(x.y);
    let r = sqrt(rho * rho + RG * RG);
    let d_min = RT - r;
    let d_max = rho + h;
    let d = d_min + saturate(x.x) * (d_max - d_min);
    var mu = 1.0;
    if (d > 0.0) {
        mu = clamp((h * h - rho * rho - d * d) / (2.0 * r * d), -1.0, 1.0);
    }
    let o = vec3<f32>(0.0, r, 0.0);
    let dir = vec3<f32>(sqrt(max(1.0 - mu * mu, 0.0)), mu, 0.0);
    let t = ray_sphere(o, dir, RT).y;
    let dt = t / f32(TRANSMITTANCE_STEPS);
    var tau = vec3<f32>(0.0);
    for (var i = 0; i < TRANSMITTANCE_STEPS; i += 1) {
        let p = o + dir * ((f32(i) + 0.5) * dt);
        tau += extinction(densities(length(p) - RG)) * dt;
    }
    return vec4<f32>(exp(-tau), 1.0);
}

// 沿一条线把一次散射到相机的亮度 L 和“传递比例” f 积出来。
// f 只乘视线这一路的透射率、不乘到光源的那一段，是有意的（Hillaire 2020 式 7、8）：f 问的是“各处都被均匀、
// 各向同性地照亮时，这一点周围的大气又散射回来几成”，光源的方向与路上的衰减已经在 L 里，再乘一次就重复了；
// 级数 L·(1 + f + f² + …) = L/(1 − f) 靠的就是 f 与光源无关
fn integrate_multi(o: vec3<f32>, d: vec3<f32>, l: vec3<f32>) -> array<vec3<f32>, 2> {
    let top = ray_sphere(o, d, RT);
    let bottom = ray_sphere(o, d, RG);
    let hits_ground = bottom.x <= bottom.y && bottom.x > 0.0;
    let t_max = select(max(top.y, 0.0), bottom.x, hits_ground);
    let dt = t_max / f32(MULTI_STEPS);
    let iso = 1.0 / (4.0 * PI);
    var lum = vec3<f32>(0.0);
    var fms = vec3<f32>(0.0);
    var through = vec3<f32>(1.0);
    for (var i = 0; i < MULTI_STEPS; i += 1) {
        let p = o + d * ((f32(i) + 0.5) * dt);
        let dens = densities(length(p) - RG);
        let scat = u.rayleigh.rgb * dens.x + vec3<f32>(u.mie.x) * dens.y;
        let ext = max(extinction(dens), vec3<f32>(1e-6));
        let step_t = exp(-ext * dt);
        let source = scat * iso * light_transmittance(p, l);
        lum += through * (source - source * step_t) / ext;
        fms += through * (scat - scat * step_t) / ext;
        through *= step_t;
    }
    if (hits_ground) {
        let p = o + d * t_max;
        let n = normalize(p);
        lum += through * u.ground.rgb / PI * saturate(dot(n, l)) * light_transmittance(p, l);
    }
    return array<vec3<f32>, 2>(lum, fms);
}

@fragment
fn fs_multi(v: V) -> @location(0) vec4<f32> {
    let x = from_texel(v.uv, vec2<f32>(MULTI_SIZE));
    let mu = x.x * 2.0 - 1.0;
    let r = RG + (RT - RG) * clamp(x.y, 0.0005, 0.9995);
    let o = vec3<f32>(0.0, r, 0.0);
    let l = vec3<f32>(sqrt(max(1.0 - mu * mu, 0.0)), mu, 0.0);
    var lum = vec3<f32>(0.0);
    var fms = vec3<f32>(0.0);
    for (var i = 0; i < MULTI_DIRS; i += 1) {
        // 球面上均匀的斐波那契点
        let k = (f32(i) + 0.5) / f32(MULTI_DIRS);
        let y = 1.0 - 2.0 * k;
        let phi = f32(i) * 2.399963229;
        let s = sqrt(max(1.0 - y * y, 0.0));
        let r2 = integrate_multi(o, vec3<f32>(s * cos(phi), y, s * sin(phi)), l);
        lum += r2[0];
        fms += r2[1];
    }
    // 各方向的平均：球面积分乘各向同性相函数，4π 正好抵消
    lum /= f32(MULTI_DIRS);
    fms /= f32(MULTI_DIRS);
    return vec4<f32>(lum / max(vec3<f32>(1.0) - fms, vec3<f32>(1e-3)), 1.0);
}

@fragment
fn fs_skyview(v: V) -> @location(0) vec4<f32> {
    let r = RG + u.forward.w;
    let horizon_len = sqrt(max(r * r - RG * RG, 0.0));
    let beta = acos(clamp(horizon_len / r, -1.0, 1.0));
    let zenith_horizon = PI - beta;
    var view_zenith: f32;
    if (v.uv.y < 0.5) {
        let c = 1.0 - v.uv.y * 2.0;
        view_zenith = zenith_horizon * (1.0 - c * c);
    } else {
        let c = v.uv.y * 2.0 - 1.0;
        view_zenith = zenith_horizon + beta * c * c;
    }
    let light_view_cos = 1.0 - 2.0 * v.uv.x * v.uv.x;
    let sin_vz = sin(view_zenith);
    let cos_lv = light_view_cos;
    let sin_lv = sqrt(max(1.0 - cos_lv * cos_lv, 0.0));
    // 表按光源的方位角为 0 算：视线在光源方位两侧对称，只要一半
    let d = vec3<f32>(sin_vz * sin_lv, cos(view_zenith), sin_vz * cos_lv);
    let light_h = sqrt(max(1.0 - u.light_dir.y * u.light_dir.y, 0.0));
    let l = vec3<f32>(0.0, u.light_dir.y, light_h);
    let o = vec3<f32>(0.0, r, 0.0);

    let top = ray_sphere(o, d, RT);
    let bottom = ray_sphere(o, d, RG);
    let hits_ground = bottom.x <= bottom.y && bottom.x > 0.0;
    let t_max = select(max(top.y, 0.0), bottom.x, hits_ground);
    let c = dot(d, l);
    let pr = phase_rayleigh(c);
    let pm = phase_mie(c, u.mie.w);
    var lum = vec3<f32>(0.0);
    // 偏振的那部分：瑞利单次散射的相函数 3/16π·(1 + c²) 里，3/16π·(1 − c²) 是线偏振的（90° 处全偏振）；
    // 米氏散射、多次散射按不偏振算。天空某处的偏振度 = 它 / 总亮度，贴地平线、雾霾、日落时自然变低。
    // 角度的那个因子 1 − c² 沿一条视线是常数，表里不乘：留给 composite 按 Berry 的中性点推广（atmosphere.wgsl 的 sky_polarization）
    let pr_pol = 3.0 / (16.0 * PI);
    var pol = vec3<f32>(0.0);
    var through = vec3<f32>(1.0);
    var t0 = 0.0;
    for (var i = 0; i < VIEW_STEPS; i += 1) {
        // 步长近密远疏：贴地的一段最要紧
        let k = (f32(i) + 1.0) / f32(VIEW_STEPS);
        let t1 = t_max * k * k;
        let dt = t1 - t0;
        let p = o + d * (0.5 * (t0 + t1));
        t0 = t1;
        let dens = densities(length(p) - RG);
        let rs = u.rayleigh.rgb * dens.x;
        let ms = vec3<f32>(u.mie.x) * dens.y;
        let ext = max(extinction(dens), vec3<f32>(1e-6));
        let step_t = exp(-ext * dt);
        let pr_len = length(p);
        let mu_l = dot(p, l) / pr_len;
        let source = (rs * pr + ms * pm) * light_transmittance(p, l) + (rs + ms) * multi_scatter(pr_len, mu_l);
        lum += through * (source - source * step_t) / ext;
        pol += through * (rs * pr_pol * light_transmittance(p, l)) * (1.0 - step_t) / ext;
        through *= step_t;
    }
    // a：偏振的亮度除以角度因子（按亮度计，见 atmosphere.wgsl 的 sky_view_pol）
    return vec4<f32>(lum * u.light_color.rgb, luminance(pol * u.light_color.rgb));
}
