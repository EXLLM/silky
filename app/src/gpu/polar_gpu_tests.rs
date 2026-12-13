//! 偏振玻璃在显卡上的结论（没有可用的显卡时跳过）：
//! - 协向量的推法（polar.wgsl 的 cross_face、film、retard）对一份三维电场的琼斯参照（不用参考系、Stokes、穆勒矩阵）：
//!   随机的一串界面（反射、透射、全反射）、偏振膜（三个通道各自的 k1、k2）、至多一片波片，透过率 A + B·cos δ + C·sin δ 与电场直接算的一致；
//! - 艾里应力场：数值散度为 0（平衡方程），边上 σ·n = 0（自由边界）；
//! - 画出来：两面都没贴膜时与光学玻璃逐位一样；没有应力时正交的两张膜几乎全黑、平行的透过约三成；有应力时正交的膜之间出现彩色；
//! - 方解石的两个像（各一半，膜挑走一个）、石英的颜色对光谱积分（还有左右旋）、按压的同心圈与黑十字

use super::*;
use crate::data::store::{GlassTune, Material};

static TEST: Wgsl = wgsl!("src/gpu/polar_test.wgsl");

/// 下面的结论按这份受力玻璃算（应力 700、两张膜正交）；出厂默认值跟着用户的设置走，测试不跟着漂
fn base() -> GlassSettings {
    GlassSettings { ior: 1.33, abbe: 56.0, specular: 0.8, light: 135.0, caustics: 0.6, film_angle: 90.0, stress: 700.0, crystal: Crystal::Stressed, axis: 30.0, ..GlassSettings::default() }
}

type V3 = glass_optics::V3;
/// 三维的复电场
type E3 = [Cx; 3];

fn along(e: &E3, v: V3) -> Cx {
    Cx(e[0].0 * v[0] + e[1].0 * v[1] + e[2].0 * v[2], e[0].1 * v[0] + e[1].1 * v[1] + e[2].1 * v[2])
}

/// a·x̂ + b·ŷ（a、b 为复数，x̂、ŷ 为实的单位向量）
fn compose(a: Cx, x: V3, b: Cx, y: V3) -> E3 {
    std::array::from_fn(|i| Cx(a.0 * x[i] + b.0 * y[i], a.1 * x[i] + b.1 * y[i]))
}

fn power(e: &E3) -> f64 {
    e.iter().map(|c| c.0 * c.0 + c.1 * c.1).sum()
}

/// v 去掉沿 d 的分量再归一
fn across(v: V3, d: V3) -> V3 {
    let k = dot3(v, d);
    unit([v[0] - k * d[0], v[1] - k * d[1], v[2] - k * d[2]])
}

fn uniform_buffer(g: &Gpu, u: &OpticUniform) -> wgpu::Buffer {
    use wgpu::util::DeviceExt;
    g.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::bytes_of(u), usage: wgpu::BufferUsages::UNIFORM })
}

/// 跑 polar_test.wgsl 的一个入口：binding 0 为参数，其余按 (binding, 数据) 给的只读存储，结果在 binding 2，读回 n 个 vec4
fn run(g: &Gpu, p: &OpticPipeline, entry: &str, u: &OpticUniform, inputs: &[(u32, &[u8])], n: usize) -> Vec<[f32; 4]> {
    use wgpu::util::DeviceExt;
    let module = join(&[&COMMON, &super::super::super::GLASS_FIELD, &POLAR, &TEST]).module(&g.device, "polar_test");
    let pipeline = g.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: None, layout: None, module: &module, entry_point: Some(entry), compilation_options: Default::default(), cache: None });
    let ubuf = uniform_buffer(g, u);
    let bufs: Vec<(u32, wgpu::Buffer)> = inputs.iter().map(|(b, data)| {
            (*b, g.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: data, usage: wgpu::BufferUsages::STORAGE }))
        }).collect();
    let size = (n * 16) as u64;
    let output = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let staging = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let pv = p.polar(&g.queue);
    let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() }, wgpu::BindGroupEntry { binding: 2, resource: output.as_entire_binding() }];
    entries.extend(bufs.iter().map(|(b, buf)| wgpu::BindGroupEntry { binding: *b, resource: buf.as_entire_binding() }));
    if entry == "polar_chain" {
        entries.push(wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&pv.lut) });
    }
    let group = g.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries: &entries });
    let mut encoder = g.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(n as u32 / if entry == "polar_chain" { 3 } else { 1 }, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, size);
    g.queue.submit([encoder.finish()]);
    staging.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    g.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = staging.slice(..).get_mapped_range().unwrap();
    bytemuck::cast_slice::<u8, [f32; 4]>(&data).to_vec()
}

fn polar_uniform() -> OpticUniform {
    let mut u = OpticUniform::blank();
    u.polar = polar_rows(&base());
    u
}

#[test]
fn polar_chain_matches_jones_vectors() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    const CASES: usize = 400;
    const STEPS: usize = 6;
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let sphere = |rnd: &mut dyn FnMut() -> f64| {
        let z = rnd() * 2.0 - 1.0;
        let a = rnd() * std::f64::consts::TAU;
        let r = (1.0 - z * z).sqrt();
        [r * a.cos(), r * a.sin(), z]
    };
    let mut events: Vec<[f32; 16]> = Vec::new();
    // 每组：三个通道的强度、对照的强度、波片的 δ
    let mut expect: Vec<([f64; 3], f64, Option<f64>)> = Vec::new();
    for _ in 0..CASES {
        let mut d = sphere(&mut rnd);
        let e1 = unit(cross(d, if d[0].abs() > 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] }));
        let e2 = cross(d, e1);
        let start = |e: V3| -> E3 { [Cx(e[0], 0.0), Cx(e[1], 0.0), Cx(e[2], 0.0)] };
        // 三个通道与对照，各两个正交的线偏振（自然光是两者强度的平均）
        let mut fields: [[E3; 2]; 4] = [[start(e1), start(e2)]; 4];
        let mut forward: Vec<[f32; 16]> = Vec::new();
        let mut delta = None;
        for _ in 0..STEPS {
            let r = rnd();
            if delta.is_none() && r < 0.25 {
                let axis = sphere(&mut rnd);
                if dot3(axis, d).abs() > 0.95 {
                    continue;
                }
                let dl = rnd() * std::f64::consts::TAU;
                let a = across(axis, d);
                let b = cross(a, d);
                for set in fields.iter_mut().take(3) {
                    for e in set.iter_mut() {
                        let (ea, eb) = (along(e, a), along(e, b));
                        *e = compose(ea, a, eb.mul(Cx(dl.cos(), dl.sin())), b);
                    }
                }
                forward.push([2.0, 0.0, dl as f32, 0.0, axis[0] as f32, axis[1] as f32, axis[2] as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
                delta = Some(dl);
            } else if r < 0.5 {
                let axis = sphere(&mut rnd);
                if dot3(axis, d).abs() > 0.95 {
                    continue;
                }
                let k1: [f64; 3] = std::array::from_fn(|_| 0.3 + 0.65 * rnd());
                let k2: [f64; 3] = std::array::from_fn(|_| 0.2 * rnd());
                let t = across(axis, d);
                let w = cross(t, d);
                for (ch, set) in fields.iter_mut().take(3).enumerate() {
                    for e in set.iter_mut() {
                        let (et, ew) = (along(e, t), along(e, w));
                        let (a, b) = (k1[ch].sqrt(), k2[ch].sqrt());
                        *e = compose(Cx(et.0 * a, et.1 * a), t, Cx(ew.0 * b, ew.1 * b), w);
                    }
                }
                forward.push([1.0, 0.0, 0.0, 0.0, axis[0] as f32, axis[1] as f32, axis[2] as f32, 0.0, k1[0] as f32, k1[1] as f32, k1[2] as f32, 0.0, k2[0] as f32, k2[1] as f32, k2[2] as f32, 0.0]);
            } else {
                let eta = [1.5, 1.0 / 1.5, 2.4, 1.0 / 2.4, 1.33][(rnd() * 5.0) as usize % 5];
                let n = loop {
                    let mut n = sphere(&mut rnd);
                    if dot3(n, d) > 0.0 {
                        n = [-n[0], -n[1], -n[2]];
                    }
                    if -dot3(n, d) > 0.05 {
                        break n;
                    }
                };
                let c = -dot3(d, n);
                let tir = (1.0 - c * c) / (eta * eta) >= 1.0;
                let back = tir || rnd() < 0.5;
                let out = if back { glass_optics::reflect(d, n) } else { glass_optics::refract(d, n, eta).unwrap() };
                let s = unit(cross(d, n));
                let (p_in, p_out) = (cross(s, d), cross(s, out));
                let (rs, rp) = amplitudes(c, eta, back);
                for set in &mut fields {
                    for e in set.iter_mut() {
                        *e = compose(rs.mul(along(e, s)), s, rp.mul(along(e, p_in)), p_out);
                    }
                }
                forward.push([0.0, if back { 1.0 } else { 0.0 }, eta as f32, 0.0, d[0] as f32, d[1] as f32, d[2] as f32, 0.0, n[0] as f32, n[1] as f32, n[2] as f32, 0.0, 0.0, 0.0, 0.0, 0.0]);
                d = out;
            }
        }
        while forward.len() < STEPS {
            forward.push([3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        }
        events.push([-1.0, 0.0, 0.0, 0.0, d[0] as f32, d[1] as f32, d[2] as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        events.extend(forward.iter().rev());
        let i = |set: &[E3; 2]| 0.5 * (power(&set[0]) + power(&set[1]));
        expect.push(([i(&fields[0]), i(&fields[1]), i(&fields[2])], i(&fields[3]), delta));
    }
    let out = run(&g, &p, "polar_chain", &polar_uniform(), &[(1, bytemuck::cast_slice(&events))], CASES * 3);
    let mut retarded = 0;
    for (k, (want, reference, delta)) in expect.iter().enumerate() {
        let [a, b, c] = [out[3 * k], out[3 * k + 1], out[3 * k + 2]];
        let tol = |v: f64| 5e-5 + 5e-4 * v;
        assert!((f64::from(a[3]) - reference).abs() < tol(*reference), "第 {k} 组的对照：显卡 {}，琼斯 {reference}", a[3]);
        match delta {
            Some(dl) => {
                retarded += 1;
                assert!((f64::from(b[3]) - dl).abs() < 1e-5, "第 {k} 组没记下 δ");
                for ch in 0..3 {
                    let got = f64::from(a[ch]) + f64::from(b[ch]) * dl.cos() + f64::from(c[ch]) * dl.sin();
                    assert!((got - want[ch]).abs() < tol(want[ch]), "第 {k} 组通道 {ch}：显卡 {got}，琼斯 {}", want[ch]);
                }
            }
            None => {
                assert!(b[3] < 0.0);
                for ch in 0..3 {
                    assert!((f64::from(a[ch]) - want[ch]).abs() < tol(want[ch]), "第 {k} 组通道 {ch}：显卡 {}，琼斯 {}", a[ch], want[ch]);
                }
            }
        }
    }
    assert!(retarded > CASES / 4, "只有 {retarded} 组有波片");
}

/// 一块圆（半径 r）：应力场的散度在每个象限里（距离场在坐标轴上换了写法，二阶导数在那里跳，绕开）处处为 0，
/// 边上 σ·n = 0；再一块圆角矩形，边上同样没有外力
#[test]
fn airy_stress_is_balanced_and_free_at_the_edge() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    for (hw, hh, radius) in [(50.0f32, 50.0f32, 50.0f32), (90.0, 60.0, 24.0)] {
        let mut u = polar_uniform();
        u.count = 1.0;
        u.look = [1.0, 50.0, 0.0, GAP];
        u.rects[0] = [200.0, 150.0, hw, hh];
        u.shapes[0] = [radius, 1.0, 0.0, 0.0];
        u.polar[1][2] = edge_reach(&u);
        let reach = u.polar[1][2];
        let h = 0.25f32;
        // 散度：每个点取左右上下四个邻点（只在圆里查）
        let mut points: Vec<[f32; 2]> = Vec::new();
        let mut centers = Vec::new();
        if hw == hh {
            let mut k = 0u32;
            while centers.len() < 300 {
                k += 1;
                let a = (k as f32 * 2.399_963).rem_euclid(std::f32::consts::TAU);
                let r = hw * (0.05 + 0.94 * ((k as f32 * 0.618_034).fract()));
                let q = [200.0 + r * a.cos(), 150.0 + r * a.sin()];
                if (q[0] - 200.0).abs() < 2.0 || (q[1] - 150.0).abs() < 2.0 {
                    continue;
                }
                centers.push(q);
                for o in [[h, 0.0], [-h, 0.0], [0.0, h], [0.0, -h]] {
                    points.push([q[0] + o[0], q[1] + o[1]]);
                }
            }
        }
        // 边上：沿轮廓一圈（按距离场在边上的点），法线是距离场的梯度
        let rim: Vec<([f32; 2], [f32; 2])> = (0..240)
            .map(|i| {
                let a = i as f32 / 240.0 * std::f32::consts::TAU;
                let (c, s) = (a.cos(), a.sin());
                // 从中心沿 (c, s) 二分到距离场为 0：圆角矩形的 SDF 在 CPU 上写一遍
                let sdf = |x: f32, y: f32| {
                    let r = radius.min(hw).min(hh);
                    let (wx, wy) = (x.abs() - hw + r, y.abs() - hh + r);
                    if wx > 0.0 && wy > 0.0 { (wx * wx + wy * wy).sqrt() - r } else { wx.max(wy) - r }
                };
                let (mut lo, mut hi) = (0.0f32, 200.0f32);
                for _ in 0..40 {
                    let m = 0.5 * (lo + hi);
                    if sdf(m * c, m * s) < 0.0 { lo = m } else { hi = m }
                }
                let (x, y) = (lo * c, lo * s);
                let e = 1e-2;
                let n = [sdf(x + e, y) - sdf(x - e, y), sdf(x, y + e) - sdf(x, y - e)];
                let l = (n[0] * n[0] + n[1] * n[1]).sqrt();
                ([200.0 + x, 150.0 + y], [n[0] / l, n[1] / l])
            })
            .collect();
        let first_rim = points.len();
        points.extend(rim.iter().map(|r| r.0));
        let out = run(&g, &p, "polar_stress", &u, &[(3, bytemuck::cast_slice(&points))], points.len());
        let peak = out.iter().map(|s| s[0].abs().max(s[1].abs()).max(s[2].abs())).fold(0.0f32, f32::max);
        assert!(peak > 0.5, "应力太小：{peak}");
        let mut worst_div = 0.0f32;
        let mut worst_grad = 0.0f32;
        for c in 0..centers.len() {
            let [xp, xm, yp, ym] = [out[4 * c], out[4 * c + 1], out[4 * c + 2], out[4 * c + 3]];
            // ∂xσxx + ∂yσxy、∂xσxy + ∂yσyy
            let dx = |a: [f32; 4], b: [f32; 4], i: usize| (a[i] - b[i]) / (2.0 * h);
            let div = [dx(xp, xm, 0) + dx(yp, ym, 2), dx(xp, xm, 2) + dx(yp, ym, 1)];
            worst_div = worst_div.max(div[0].abs()).max(div[1].abs());
            worst_grad = worst_grad.max(dx(xp, xm, 0).abs()).max(dx(yp, ym, 2).abs());
        }
        if !centers.is_empty() {
            // 两项各自是 0.1/像素这个量级，加起来抵消到千分之几以内
            assert!(worst_grad > 0.02, "梯度太小，查不出来：{worst_grad}");
            assert!(worst_div < 2e-3, "散度 {worst_div}（单项的梯度最大 {worst_grad}，L = {reach}）");
        }
        let mut worst_traction = 0.0f32;
        for (k, (_, n)) in rim.iter().enumerate() {
            let s = out[first_rim + k];
            let t = [s[0] * n[0] + s[2] * n[1], s[2] * n[0] + s[1] * n[1]];
            worst_traction = worst_traction.max((t[0] * t[0] + t[1] * t[1]).sqrt());
        }
        assert!(worst_traction < 0.02 * peak, "边上的外力 {worst_traction}（峰值 {peak}）");
    }
}

/// 背景一片均匀的颜色
fn flat(w: u32, h: u32, c: [f32; 4]) -> Vec<[f32; 4]> {
    vec![c; (w * h) as usize]
}

fn polar_scene(w: u32, h: u32, s: &GlassSettings) -> OpticUniform {
    let mut u = uniform(w, h, 80.0, 50.0, 24.0);
    // 布光按设置（高光关着时顶面不反射：顶面的反射在膜外面，不被膜挡）
    u.set_rig(s.caustics, s.highlight, s.specular);
    u.polar = polar_rows(s);
    u.polar[1][2] = edge_reach(&u);
    u
}

fn pixel(out: &[[u16; 4]], w: u32, x: u32, y: u32) -> [f32; 3] {
    let o = out[(y * w + x) as usize];
    [value(o[0]), value(o[1]), value(o[2])]
}

/// 两面都不贴膜时偏振玻璃与光学玻璃逐位一样（应力只有夹在偏振膜之间才看得见）
#[test]
fn polar_glass_without_films_is_the_optic_glass() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (260, 180);
    let s = GlassSettings { film_bottom: false, film_top: false, ..base() };
    let mut u = polar_scene(w, h, &s);
    let maps = bake(&g, &p, &mut u);
    let bg = pattern(w, h);
    let optic = render(&g, &p, &u, maps.as_ref(), &bg);
    let polar = render_as(&g, &p, &u, maps.as_ref(), &bg, true);
    let bad = optic.iter().zip(&polar).filter(|(a, b)| a != b).count();
    assert_eq!(bad, 0, "{bad} 个像素不一样");
}

/// 没有应力、高光关着（顶面的反射在膜外面，不被膜挡，关掉才看得清透过来的那份）：中间平的地方，正交的两张膜之间几乎全黑（膜的一点漏光），
/// 一张膜透过约四成，平行的约三成（两张 HN38 一类的膜 (k1² + k2²)/2）；有应力时正交的膜之间亮起来、带颜色
#[test]
fn crossed_films_go_dark_and_stress_lights_them_up() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (260, 180);
    let bg = flat(w, h, [0.8, 0.8, 0.8, 1.0]);
    let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let lin = |c: [f32; 3]| c.map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) });
    let draw = |s: &GlassSettings, polar: bool| {
        let mut u = polar_scene(w, h, s);
        let maps = bake(&g, &p, &mut u);
        render_as(&g, &p, &u, maps.as_ref(), &bg, polar)
    };
    let calm = GlassSettings { stress: 0.0, highlight: false, ..base() };
    let clear = lin(pixel(&draw(&calm, false), w, w / 2, h / 2));
    let crossed = lin(pixel(&draw(&GlassSettings { film_angle: 90.0, ..calm }, true), w, w / 2, h / 2));
    let parallel = lin(pixel(&draw(&GlassSettings { film_angle: 0.0, ..calm }, true), w, w / 2, h / 2));
    assert!(lum(crossed) < 0.01 * lum(clear), "正交：{crossed:?}，没有膜：{clear:?}");
    let ratio = lum(parallel) / lum(clear);
    assert!((0.25..0.36).contains(&ratio), "平行透过 {ratio}");
    let single = lum(lin(pixel(&draw(&GlassSettings { film_top: false, ..calm }, true), w, w / 2, h / 2))) / lum(clear);
    assert!((0.34..0.42).contains(&single), "一张膜透过 {single}");
    // 有应力：正交的膜之间，玻璃里总有一些地方亮起来，而且是彩色的（干涉色）。同一片地方没有应力时也有倒角上菲涅尔转过偏振漏出的一点，
    // 所以和没有应力的比，不看绝对值
    let peaks = |stress: f32| {
        let out = draw(&GlassSettings { film_angle: 90.0, stress, ..calm }, true);
        let (mut brightest, mut most_chroma) = (0.0f32, 0.0f32);
        for y in (h / 2 - 40)..(h / 2 + 40) {
            for x in (w / 2 - 70)..(w / 2 + 70) {
                let c = lin(pixel(&out, w, x, y));
                brightest = brightest.max(lum(c));
                let (hi, lo) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
                most_chroma = most_chroma.max(hi - lo);
            }
        }
        (brightest, most_chroma)
    };
    let (lit, tint) = peaks(700.0);
    let (dark, gray) = peaks(0.0);
    eprintln!("有应力：最亮 {lit:.4}，颜色 {tint:.4}；没有应力：最亮 {dark:.4}，颜色 {gray:.4}");
    assert!(lit > 2.0 * dark + 0.005, "应力处没亮：{lit}，没有应力 {dark}");
    assert!(tint > 2.0 * gray + 0.005, "没有干涉色：{tint}，没有应力 {gray}");
}

/// 调试用：把正交偏振膜下的偏振玻璃画成 PNG（SILKY_POLAR_PNG 为输出路径）
#[test]
#[ignore]
fn render_polar_png() {
    let Some(g) = gpu() else { return };
    let Ok(path) = std::env::var("SILKY_POLAR_PNG") else { return;
    };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (420, 300);
    let mut u = uniform(w, h, 150.0, 100.0, 28.0);
    u.polar = polar_rows(&base());
    u.polar[1][2] = edge_reach(&u);
    let maps = bake(&g, &p, &mut u);
    let bg = pattern(w, h);
    let out = render_as(&g, &p, &u, maps.as_ref(), &bg, true);
    let bytes: Vec<u8> = out.iter().flat_map(|o| [0, 1, 2].map(|c| (value(o[c]).clamp(0.0, 1.0) * 255.0).round() as u8).into_iter().chain([255])).collect();
    image::save_buffer(&path, &bytes, w, h, image::ColorType::Rgba8).unwrap();
}

/// 天空贴满窗口：偏振 (q, u)、色调映射的斜率 slope，天空自己的颜色 color（sRGB 编码）
fn sky_of(g: &Gpu, w: u32, h: u32, pol: [f32; 3], color: [f32; 3]) -> (wgpu::Texture, wgpu::Texture) {
    let usage = wgpu::TextureUsages::TEXTURE_BINDING;
    (texture(g, w, h, &flat(w, h, [pol[0], pol[1], pol[2], 0.0]), usage), texture(g, w, h, &flat(w, h, [color[0], color[1], color[2], 1.0]), usage))
}

fn linear(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) })
}

fn lum(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// 只贴底面一张膜（透光轴朝右）、没有应力，底下是线偏振的天空（窗口的 alpha 为 0：全是天空）：
/// 偏振沿横轴（q = 1）时透过 (k1 + k2)/2 的两倍左右，沿竖轴（q = −1）时只漏一点，不偏振（q = 0）时与不算天空的偏振一样；
/// 窗口的 alpha 为 1（天空全被盖住）时偏振不起作用；斜率小于 1 时（天空在色调映射的肩上）膜削掉的光在屏幕上少一些
#[test]
fn polarized_sky_through_one_film_follows_malus() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (260, 180);
    let s = GlassSettings { film_top: false, stress: 0.0, highlight: false, ..base() };
    let mut u = polar_scene(w, h, &s);
    let maps = bake(&g, &p, &mut u);
    let grey = 0.6;
    let center = |pol: [f32; 3], cover: f32| {
        let (sp, sc) = sky_of(&g, w, h, pol, [grey; 3]);
        let sky = SkyPolar::new(sp.create_view(&Default::default()), sc.create_view(&Default::default()), [0.0, 0.0, w as f32, h as f32]);
        let out = render_sky(&g, &p, &u, maps.as_ref(), &flat(w, h, [grey, grey, grey, cover]), true, Some(&sky));
        lum(linear(pixel(&out, w, w / 2, h / 2)))
    };
    let plain = lum(linear(pixel(&render_as(&g, &p, &u, maps.as_ref(), &flat(w, h, [grey, grey, grey, 0.0]), true), w, w / 2, h / 2)));
    let unpolarized = center([0.0, 0.0, 1.0], 0.0);
    let along = center([1.0, 0.0, 1.0], 0.0);
    let across = center([-1.0, 0.0, 1.0], 0.0);
    let diagonal = center([0.0, 1.0, 1.0], 0.0);
    let covered = center([1.0, 0.0, 1.0], 1.0);
    let shoulder = center([1.0, 0.0, 0.5], 0.0);
    eprintln!("不偏振 {unpolarized:.4}（不算天空 {plain:.4}），沿透光轴 {along:.4}，垂直 {across:.4}，45° {diagonal:.4}，盖住 {covered:.4}，斜率 0.5 {shoulder:.4}");
    assert!((unpolarized / plain - 1.0).abs() < 0.01, "不偏振的天空 {unpolarized}，不算天空 {plain}");
    assert!((1.8..2.05).contains(&(along / plain)), "沿透光轴 {}", along / plain);
    assert!(across / plain < 0.1, "垂直 {}", across / plain);
    assert!((diagonal / plain - 1.0).abs() < 0.02, "45° 的偏振对朝右的膜不起作用：{}", diagonal / plain);
    assert!((covered / plain - 1.0).abs() < 0.01, "天空被盖住时 {}", covered / plain);
    assert!(shoulder > along, "斜率 0.5 时 {shoulder}，斜率 1 时 {along}");
}

/// 天空算着偏振时，光学玻璃写出去的 alpha 接着记盖住天空的比例：远处原样、玻璃里跟着落点（高光关着、没有着色；
/// 底面反射回去的那道重影约占 2%，它不是天空），
/// 偏振玻璃里面不再记（膜把天空的偏振改了）；天空没算偏振时 alpha 一律为 1（原样）
#[test]
fn glass_passes_the_sky_cover_through() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (260, 180);
    let calm = GlassSettings { highlight: false, ..base() };
    let mut u = polar_scene(w, h, &calm);
    let maps = bake(&g, &p, &mut u);
    let bg = flat(w, h, [0.5, 0.5, 0.5, 0.25]);
    let (sp, sc) = sky_of(&g, w, h, [0.0, 0.0, 1.0], [0.5; 3]);
    let sky = SkyPolar::new(sp.create_view(&Default::default()), sc.create_view(&Default::default()), [0.0, 0.0, w as f32, h as f32]);
    let alpha = |out: &[[u16; 4]], x: u32, y: u32| value(out[(y * w + x) as usize][3]);
    let optic = render_sky(&g, &p, &u, maps.as_ref(), &bg, false, Some(&sky));
    let polar = render_sky(&g, &p, &u, maps.as_ref(), &bg, true, Some(&sky));
    let old = render(&g, &p, &u, maps.as_ref(), &bg);
    let (cx, cy) = (w / 2, h / 2);
    eprintln!("光学玻璃：中间 {}、角上 {}；偏振玻璃中间 {}；没算偏振 {}", alpha(&optic, cx, cy), alpha(&optic, 1, 1), alpha(&polar, cx, cy), alpha(&old, cx, cy));
    assert_eq!(optic[(w + 1) as usize][3], f16_bits(0.25), "远处原样");
    assert!((0.25..0.28).contains(&alpha(&optic, cx, cy)), "玻璃里跟着落点：{}", alpha(&optic, cx, cy));
    assert_eq!(alpha(&polar, cx, cy), 1.0);
    assert!(old.iter().all(|o| o[3] == f16_bits(1.0)), "没算偏振时 alpha 原样为 1");
    let colors = |out: &[[u16; 4]]| out.iter().map(|o| [o[0], o[1], o[2]]).collect::<Vec<_>>();
    assert!(colors(&optic) == colors(&old), "算不算偏振，颜色都一样");
}

/// 晶体的场景：大一点的板（中间是完整的厚度 68），折射率、阿贝数按晶体的
fn crystal_scene(w: u32, h: u32, s: &GlassSettings) -> OpticUniform {
    let mut u = uniform(w, h, 150.0, 100.0, 28.0);
    let s = s.seen_as(Material::Polar);
    u.optics = [s.ior, s.abbe, s.thickness, s.bevel];
    u.set_rig(s.caustics, s.highlight, s.specular);
    u.polar = polar_rows(&s);
    u.polar[1][2] = edge_reach(&u);
    u
}

/// 方解石：底下一道竖的黑线，透过来成两道（o 光的在原处，e 光的往光轴倒的方向错开厚度的 1/9 左右），不贴膜时每道各有一半的深浅；
/// 只贴底面那张膜（透光轴横着，正是 e 光的偏振）只剩 e 光那道，只贴顶面那张、转到竖着（o 光的偏振）只剩 o 光那道
#[test]
fn calcite_doubles_the_line_and_films_pick_one() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (420, 300);
    let (back, ink) = (0.8f32, 0.1f32);
    let mut bg = flat(w, h, [back, back, back, 1.0]);
    for y in 0..h {
        for x in (w / 2 - 1)..=(w / 2 + 1) {
            bg[(y * w + x) as usize] = [ink, ink, ink, 1.0];
        }
    }
    let calcite = GlassSettings { crystal: Crystal::Calcite, axis: 0.0, highlight: false, stress: 0.0, ..base() };
    let row = |s: &GlassSettings| -> Vec<f32> {
        let mut u = crystal_scene(w, h, s);
        let maps = bake(&g, &p, &mut u);
        let out = render_as(&g, &p, &u, maps.as_ref(), &bg, true);
        (0..w).map(|x| lum(linear(pixel(&out, w, x, h / 2)))).collect()
    };
    // 深浅：比旁边（往左 30 个像素）暗了几成
    let dip = |r: &[f32], x0: u32, x1: u32| {
        let side = r[(w / 2 - 30) as usize];
        let low = (x0..=x1).map(|x| r[x as usize]).fold(f32::MAX, f32::min);
        1.0 - low / side
    };
    let lin = |v: f32| linear([v; 3])[0];
    let full = 1.0 - lin(ink) / lin(back);
    let clear = row(&GlassSettings { film_bottom: false, film_top: false, ..calcite });
    // e 光那道在哪：中间往右最暗的地方
    let e_at = (w / 2 + 3..w / 2 + 16).min_by(|&a, &b| clear[a as usize].total_cmp(&clear[b as usize])).unwrap();
    let shift = e_at as f32 - (w / 2) as f32;
    let (o, e) = (dip(&clear, w / 2 - 1, w / 2 + 1), dip(&clear, e_at - 1, e_at + 1));
    eprintln!("错开 {shift} 个像素；不贴膜：o {o:.3}、e {e:.3}（一道线原本 {full:.3}）");
    // 光轴倒 44.6°：走离角 6.2°，68 厚错开 7.4（第一段顶面到底面 67）
    assert!((6.0..9.0).contains(&shift), "错开 {shift}");
    assert!((o / full - 0.5).abs() < 0.08 && (e / full - 0.5).abs() < 0.08, "两道各一半：o {o}、e {e}，原本 {full}");
    let gap = dip(&clear, w / 2 + 3, e_at - 3);
    assert!(gap < 0.1 * full, "两道之间是亮的：{gap}");
    let bottom = row(&GlassSettings { film_top: false, ..calcite });
    let (o, e) = (dip(&bottom, w / 2 - 1, w / 2 + 1), dip(&bottom, e_at - 1, e_at + 1));
    eprintln!("底面的膜（横）：o {o:.3}、e {e:.3}");
    assert!(o < 0.05 * full && e > 0.85 * full, "横的膜只透 e 光：o {o}、e {e}");
    let top = row(&GlassSettings { film_bottom: false, film_angle: 90.0, ..calcite });
    let (o, e) = (dip(&top, w / 2 - 1, w / 2 + 1), dip(&top, e_at - 1, e_at + 1));
    eprintln!("顶面的膜（竖）：o {o:.3}、e {e:.3}");
    assert!(e < 0.05 * full && o > 0.85 * full, "竖的膜只透 o 光：o {o}、e {e}");
}

/// 石英：两张膜之间，中间（竖直穿过整块，转过 ρ）透过的颜色与 CPU 上按旋光色散对光谱积出来的一致：
/// 第一张膜（轴朝右）出来 (s, d, 0, 0)，转过 2ρ(λ)，第二张膜（轴 α）看 s² + d²·cos(2ρ(λ) ± 2α)。
/// 右旋（迎着光看顺时针转）：转得不多时，顶面那张膜顺时针转 45°（α = 135°）比逆时针转 45° 透得多
#[test]
fn quartz_rotation_colors_match_the_spectrum() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (420, 300);
    let grey = 0.8;
    let bg = flat(w, h, [grey, grey, grey, 1.0]);
    let quartz = GlassSettings { crystal: Crystal::Quartz, highlight: false, ..base() };
    let center = |s: &GlassSettings, polar: bool| {
        let mut u = crystal_scene(w, h, s);
        let maps = bake(&g, &p, &mut u);
        linear(pixel(&render_as(&g, &p, &u, maps.as_ref(), &bg, polar), w, w / 2, h / 2))
    };
    let spec = polar_optics::Spectrum::new();
    let film = polar_optics::Film::new(&spec);
    // 灰的背景：通道 k 透过的比例 = A_k + B_k·Σ_j Re F_kj + C_k·Σ_j Im F_kj
    let expect = |rho_deg: f64, alpha_deg: f64| -> [f64; 3] {
        let f = spec.rotation(rho_deg.to_radians());
        let a2 = 2.0 * alpha_deg.to_radians();
        std::array::from_fn(|k| {
            let (s, d) = (0.5 * (film.k1[k] + film.k2[k]), 0.5 * (film.k1[k] - film.k2[k]));
            let (re, im) = (f[k].iter().map(|z| z.0).sum::<f64>(), f[k].iter().map(|z| z.1).sum::<f64>());
            s * s + d * d * (a2.cos() * re - a2.sin() * im)
        })
    };
    let clear = center(&GlassSettings { film_bottom: false, film_top: false, ..quartz }, false);
    let mut worst = 0.0f64;
    // 都在 sRGB 色域里（色域外的会被 displayable 往亮度收，对不上积分；转 180° 时正交的膜之间就在色域外）
    for (rho, alpha) in [(180.0, 0.0), (120.0, 90.0), (300.0, 90.0), (90.0, 45.0), (60.0, 135.0)] {
        let got = center(&GlassSettings { rotation: rho as f32, film_angle: alpha as f32, ..quartz }, true);
        let want = expect(rho, alpha);
        let ratio: [f64; 3] = std::array::from_fn(|k| f64::from(got[k] / clear[k]));
        eprintln!("转 {rho}°、膜 {alpha}°：显卡 {ratio:.4?}，光谱 {want:.4?}");
        for k in 0..3 {
            worst = worst.max((ratio[k] - want[k]).abs());
        }
    }
    assert!(worst < 2e-3, "差 {worst}");
    // 转 180° 时正交的膜之间是有颜色的（旋光色散）
    let tint = center(&GlassSettings { rotation: 180.0, film_angle: 90.0, ..quartz }, true);
    let (hi, lo) = (tint[0].max(tint[1]).max(tint[2]), tint[0].min(tint[1]).min(tint[2]));
    assert!(hi - lo > 0.05, "没有颜色：{tint:?}");
    // 右旋：转 30° 时偏振面顺时针到了 −30°，离 135°（顺时针 45°）近、离 45° 远
    let cw = lum(center(&GlassSettings { rotation: 30.0, film_angle: 135.0, ..quartz }, true));
    let ccw = lum(center(&GlassSettings { rotation: 30.0, film_angle: 45.0, ..quartz }, true));
    eprintln!("转 30°：膜在 135° {cw:.4}、45° {ccw:.4}");
    assert!(cw > 1.5 * ccw, "右旋：135° {cw}、45° {ccw}");
}

/// 按压：正交的两张膜之间、没有残余应力，按的地方一圈圈亮起来：正中间（各向同性）和沿着两张膜的轴的方向（主方向正好对着膜，等倾线）是黑的，
/// 斜 45° 的方向最亮、带颜色；没按时整块都是黑的
#[test]
fn pressing_draws_rings_with_a_dark_cross() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (420, 300);
    let bg = flat(w, h, [0.8, 0.8, 0.8, 1.0]);
    let s = GlassSettings { stress: 0.0, highlight: false, film_angle: 90.0, ..base() };
    // 按在一个像素的正中（那个像素读到的就是 r = 0）
    let (cx, cy) = (w as f32 * 0.5 - 29.5, h as f32 * 0.5 + 0.5);
    let draw = |press: [f32; 4]| {
        let mut u = crystal_scene(w, h, &s);
        u.polar[8] = press;
        let maps = bake(&g, &p, &mut u);
        render_as(&g, &p, &u, maps.as_ref(), &bg, true)
    };
    let out = draw([cx, cy, PRESS_PEAK, PRESS_CORE]);
    let at = |dx: f32, dy: f32| lum(linear(pixel(&out, w, (cx + dx) as u32, (cy + dy) as u32)));
    let (mut diagonal, mut axis, mut chroma) = (0.0f32, 0.0f32, 0.0f32);
    for r in 4..60 {
        let r = r as f32;
        let d = r * std::f32::consts::FRAC_1_SQRT_2;
        diagonal = diagonal.max(at(d, d)).max(at(-d, d));
        axis = axis.max(at(r, 0.0)).max(at(0.0, r)).max(at(-r, 0.0));
        let c = linear(pixel(&out, w, (cx + d) as u32, (cy - d) as u32));
        chroma = chroma.max(c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]));
    }
    let middle = at(0.0, 0.0);
    let calm = draw([0.0; 4]);
    let dark = lum(linear(pixel(&calm, w, cx as u32 + 20, cy as u32 + 20)));
    eprintln!("斜 45° 最亮 {diagonal:.4}，沿膜的轴 {axis:.4}，正中 {middle:.4}，颜色 {chroma:.3}，没按 {dark:.4}");
    assert!(diagonal > 0.1, "斜着没亮：{diagonal}");
    assert!(axis < 0.15 * diagonal, "黑十字：{axis}");
    assert!(middle < 0.15 * diagonal, "正中：{middle}");
    assert!(chroma > 0.05, "没有干涉色：{chroma}");
    assert!(dark < 0.01, "没按时：{dark}");
}

/// 手机上偏振图半分辨率（一格两个设备像素，视线那一遍双线性插出来），按手机的缩放比 3 画：
/// 应力条纹在正交的膜之间与整分辨率的差不多，平均差不到 1/255，99% 的像素差不到 8/255；
/// 差得多的只在倒角里光路换支的那几条线上（整分辨率时一个像素走这支、下一个走那支，半分辨率时那一格是两支的平均，像抗锯齿）
#[test]
fn half_resolution_polar_map_looks_the_same() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (480, 360);
    let bg = pattern(w, h);
    let s = GlassSettings { highlight: false, ..base() };
    let draw = |res: f32| {
        let mut u = polar_scene(w, h, &s);
        u.scale = 3.0;
        u.rects[0] = [80.0, 60.0, 64.0, 44.0];
        u.shapes[0][0] = 14.0;
        u.depth[0][0] = (0.8 * 44.0 / 68.0f32).min(1.0);
        u.polar[1][2] = edge_reach(&u);
        let maps = bake(&g, &p, &mut u);
        super::GRID.set(res);
        let out = render_as(&g, &p, &u, maps.as_ref(), &bg, true);
        super::GRID.set(POLAR_RES);
        out
    };
    let (full, half) = (draw(1.0), draw(0.5));
    let mut d: Vec<f32> = Vec::new();
    for y in 30..h - 30 {
        for x in 30..w - 30 {
            let (a, b) = (pixel(&full, w, x, y), pixel(&half, w, x, y));
            d.extend((0..3).map(|c| (a[c] - b[c]).abs()));
        }
    }
    let mean = d.iter().sum::<f32>() / d.len() as f32;
    d.sort_by(f32::total_cmp);
    let p99 = d[d.len() * 99 / 100];
    let worst = d[d.len() - 1];
    eprintln!("半分辨率：平均差 {:.2}/255，99% 在 {:.1}/255 以内，最大 {:.1}/255", mean * 255.0, p99 * 255.0, worst * 255.0);
    assert!(mean < 1.0 / 255.0 && p99 < 8.0 / 255.0, "平均 {mean}、99% {p99}");
}

/// 偏振液态：液态玻璃（glass.wgsl 接 glass_polar.wgsl）读按光学玻璃的实体算的偏振图。w×h 的窗口正中一块 hw×hh 的玻璃，
/// 背景 bg，polar 为 false 时照普通液态画（同一块玻璃，对照用）
fn liquid(g: &Gpu, s: &GlassSettings, (w, h): (u32, u32), (hw, hh): (f32, f32), bg: &[[f32; 4]], polar: bool) -> Vec<[u16; 4]> {
    use super::super::super::gpu_tests::uniform as liquid_uniform;
    use super::super::super::{glass_polar::PolarPipes, Pipeline};
    use silky_flat::{Rect, Point, Px, Size};
    let s = s.seen_as(Material::PolarLiquid);
    let shape = GlassShape::new(Rect::new(Point::new(Px(w as f32 * 0.5 - hw), Px(h as f32 * 0.5 - hh)), Size::new(Px(hw * 2.0), Px(hh * 2.0))), 24.0);
    let draw = GlassDraw::new(s, GlassTune::default(), 0.0, vec![shape], 1.0).material(Material::PolarLiquid);
    let mut u = liquid_uniform(w, h, hw, hh, 24.0);
    u.optics = [s.ior, s.abbe, s.thickness, s.bevel];
    u.look[0] = 0.0;
    let p = Pipeline::new(&g.device, FORMAT, FieldMode::for_count(u.count as usize));
    p.write_spectrum(&g.queue);
    let backdrop = texture(g, w, h, bg, wgpu::TextureUsages::TEXTURE_BINDING);
    let target = texture(g, w, h, bg, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let view = backdrop.create_view(&Default::default());
    let mut encoder = g.device.create_command_encoder(&Default::default());
    let optic = OpticPipeline::new(&g.device, FORMAT);
    let (ou, map_size) = draw.liquid_uniform([0.0, 0.0, w as f32, h as f32], [w as f32, h as f32], 1.0, [0.0, 0.0]);
    let obuf = uniform_buffer(g, &ou);
    let map = polar.then(|| optic.polar_map(&g.device, &g.queue, &mut encoder, &obuf, 0, &ou, map_size, 1).map(|(_, m)| LiquidMap { map: m, place: ou.polar[5], twin: twin(&ou) })).flatten();
    if let Some(m) = &map {
        u.pol_map = m.place;
    }
    use wgpu::util::DeviceExt;
    let ubuf = g.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::bytes_of(&u), usage: wgpu::BufferUsages::UNIFORM });
    let (group, pipeline) = match &map {
        Some(m) => PolarPipes::new(&g.device, FORMAT, p.mode).bind(&g.device, &p, &ubuf, [&view, &p.flat, &p.flat], m, None, false),
        None => {
            let group = g.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &p.layout, entries: &p.entries(&ubuf, [&view, &p.flat, &p.flat]) });
            (group, p.pipeline.clone())
        }
    };
    let tv = target.create_view(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &tv, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }, depth_slice: None })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[0]);
        pass.draw(0..4, 0..1);
    }
    g.queue.submit([encoder.finish()]);
    read_bits(g, &target)
}

/// 偏振液态：没有应力时正交的两张膜之间几乎全黑、平行的透过约三成（同偏振光学）；有应力时正交的膜之间出现彩色
#[test]
fn polarized_liquid_glass_follows_the_films() {
    let Some(g) = gpu() else { return };
    let (w, h) = (300, 220);
    let bg = flat(w, h, [0.8, 0.8, 0.8, 1.0]);
    let calm = GlassSettings { stress: 0.0, ..base() };
    let center = |s: &GlassSettings, polar: bool| lum(linear(pixel(&liquid(&g, s, (w, h), (110.0, 75.0), &bg, polar), w, w / 2, h / 2)));
    let clear = center(&calm, false);
    let crossed = center(&GlassSettings { film_angle: 90.0, ..calm }, true);
    let parallel = center(&GlassSettings { film_angle: 0.0, ..calm }, true);
    eprintln!("偏振液态：没有膜 {clear:.4}，正交 {crossed:.4}，平行 {parallel:.4}");
    assert!(crossed < 0.01 * clear, "正交 {crossed}");
    assert!((0.25..0.36).contains(&(parallel / clear)), "平行透过 {}", parallel / clear);
    // 和没有应力的同一片比（倒角上本来就漏一点）
    let peaks = |stress: f32| {
        let out = liquid(&g, &GlassSettings { film_angle: 90.0, stress, ..calm }, (w, h), (110.0, 75.0), &bg, true);
        let (mut brightest, mut chroma) = (0.0f32, 0.0f32);
        for y in (h / 2 - 60)..(h / 2 + 60) {
            for x in (w / 2 - 95)..(w / 2 + 95) {
                let c = linear(pixel(&out, w, x, y));
                brightest = brightest.max(lum(c));
                chroma = chroma.max(c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]));
            }
        }
        (brightest, chroma)
    };
    let (lit, tint) = peaks(700.0);
    let (dark, gray) = peaks(0.0);
    eprintln!("有应力：最亮 {lit:.4}，颜色 {tint:.4}；没有应力：最亮 {dark:.4}，颜色 {gray:.4}");
    assert!(lit > 2.0 * dark + 0.005 && tint > 2.0 * gray + 0.005, "应力：最亮 {lit}、颜色 {tint}；没有应力 {dark}、{gray}");
}

/// 偏振液态的方解石：一道竖的黑线透过来成两道，各一半深（两个像那条管线，glass_polar.wgsl 的 TWIN）
#[test]
fn calcite_liquid_glass_doubles_the_line() {
    let Some(g) = gpu() else { return };
    let (w, h) = (420, 300);
    let (back, ink) = (0.8f32, 0.1f32);
    let mut bg = flat(w, h, [back, back, back, 1.0]);
    for y in 0..h {
        for x in (w / 2 - 1)..=(w / 2 + 1) {
            bg[(y * w + x) as usize] = [ink, ink, ink, 1.0];
        }
    }
    let s = GlassSettings { crystal: Crystal::Calcite, axis: 0.0, film_bottom: false, film_top: false, stress: 0.0, ..base() };
    let out = liquid(&g, &s, (w, h), (150.0, 100.0), &bg, true);
    let row: Vec<f32> = (0..w).map(|x| lum(linear(pixel(&out, w, x, h / 2)))).collect();
    let side = row[(w / 2 - 30) as usize];
    let dip = |x0: u32, x1: u32| 1.0 - (x0..=x1).map(|x| row[x as usize]).fold(f32::MAX, f32::min) / side;
    let full = 1.0 - linear([ink; 3])[0] / linear([back; 3])[0];
    let e_at = (w / 2 + 3..w / 2 + 16).min_by(|&a, &b| row[a as usize].total_cmp(&row[b as usize])).unwrap();
    let (o, e) = (dip(w / 2 - 1, w / 2 + 1), dip(e_at - 1, e_at + 1));
    eprintln!("偏振液态的方解石：错开 {} 个像素，o {o:.3}、e {e:.3}（原本 {full:.3}）", e_at - w / 2);
    assert!((6..10).contains(&(e_at - w / 2)), "错开 {}", e_at - w / 2);
    assert!((o / full - 0.5).abs() < 0.1 && (e / full - 0.5).abs() < 0.1, "o {o}、e {e}");
}
