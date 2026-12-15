//! 光学玻璃在显卡上的结论（没有可用的显卡时跳过）：
//! - 恒等：没显现时整个绘制范围与背景逐位一致；绘制范围最外面一圈像素（光照图在那里退回 1）逐位一致；
//! - 白炉：均匀的白光穹顶（没有主光源、柔光箱）、反照率为 1 的白纸，玻璃整个消失（处处与 1 差不到 1/255）；
//! - 烘焙对 CPU 上的光学：离玻璃远的地方每盏灯正好是 1（核加起来是 1）；平的中间穹顶、主光源的透过率
//!   等于沿同一组方向按菲涅尔过顶面、底面的乘积（glass_optics::fresnel）

use super::super::gpu_tests::{f16_bits, gpu, pattern, read_bits, texture, Gpu, FORMAT};
use super::*;
use crate::data::store::GlassSettings;
use crate::gpu::glass_optics;

/// 窗口 w×h 正中一块圆角矩形的光学玻璃：默认参数（折射率 1.33、阿贝数 56、厚度 44、倒角 24），显现完，高光开着
fn uniform(w: u32, h: u32, hw: f32, hh: f32, r: f32) -> OpticUniform {
    let mut u = OpticUniform::blank();
    u.area = [0.0, 0.0, w as f32, h as f32];
    u.viewport = [w as f32, h as f32];
    u.scale = 1.0;
    u.count = 1.0;
    u.region = [0.0, 0.0, w as f32, h as f32];
    u.lit = u.region;
    u.uv = [1.0, 1.0, 0.0, 0.0];
    u.optics = [1.33, 56.0, 44.0, 24.0];
    u.look = [1.0, 50.0, 135f32.to_radians(), GAP];
    u.set_rig(0.6, true, 0.8);
    u.tint = [1.0; 4];
    u.post = [0.0, 1.0, 0.0, 0.0];
    u.rects[0] = [w as f32 * 0.5, h as f32 * 0.5, hw, hh];
    u.shapes[0] = [r, 1.0, 0.0, 0.0];
    u
}

/// 烘光照图（参数里显现是多少都按 1 烘），填好 u 的光照图那几项
fn bake(g: &Gpu, p: &OpticPipeline, u: &mut OpticUniform) -> Option<Maps> {
    // 每次隔开几帧：连着几帧都要烘会被当成形状在动、先粗烘
    static FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let frame = FRAME.fetch_add(10, std::sync::atomic::Ordering::Relaxed);
    let mut encoder = g.device.create_command_encoder(&Default::default());
    let maps = p.maps(&g.device, &mut encoder, u, frame);
    g.queue.submit([encoder.finish()]);
    if let Some(m) = &maps {
        m.fill(u);
    }
    maps
}

fn render(g: &Gpu, p: &OpticPipeline, u: &OpticUniform, maps: Option<&Maps>, bg: &[[f32; 4]]) -> Vec<[u16; 4]> {
    render_as(g, p, u, maps, bg, false)
}

/// 同 render，polar 时按偏振玻璃画（u.polar 里的参数）
fn render_as(g: &Gpu, p: &OpticPipeline, u: &OpticUniform, maps: Option<&Maps>, bg: &[[f32; 4]], polar: bool) -> Vec<[u16; 4]> {
    render_sky(g, p, u, maps, bg, polar, None)
}

thread_local! {
    /// 偏振图一格几分之一设备像素（测手机上的半分辨率时改成 0.5）
    static GRID: std::cell::Cell<f32> = const { std::cell::Cell::new(POLAR_RES) };
}

/// 同 render_as，天空算着偏振（sky 为天空的偏振与颜色，贴满整个窗口）
fn render_sky(g: &Gpu, p: &OpticPipeline, u: &OpticUniform, maps: Option<&Maps>, bg: &[[f32; 4]], polar: bool, sky: Option<&SkyPolar>) -> Vec<[u16; 4]> {
    let (w, h) = (u.viewport[0] as u32, u.viewport[1] as u32);
    p.write_spectrum(&g.queue);
    let backdrop = texture(g, w, h, bg, wgpu::TextureUsages::TEXTURE_BINDING);
    let target = texture(g, w, h, bg, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    // 亮度场只盖玻璃附近（同 filter_optic）
    let lr = lit_rect(u, [0, 0, w, h]);
    let mut u = OpticUniform { lit: lr.map(|v| v as f32), ..*u };
    let size = polar.then(|| place_polar_at(&mut u, GRID.get()));
    u.polar[6] = sky_row(sky);
    let u = &u;
    let ubuf = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size_of::<OpticUniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    g.queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(u));
    let view = backdrop.create_view(&Default::default());
    let mut encoder = g.device.create_command_encoder(&Default::default());
    let lit = p.lit(&g.device, &mut encoder, &ubuf, 0, &view, maps, [lr[2], lr[3]], 1);
    let pv = size.and_then(|size| p.polar_map(&g.device, &g.queue, &mut encoder, &ubuf, 0, u, size, 1));
    let group = p.group(&g.device, &ubuf, &view, maps, &lit, pv.as_ref().map(|(view, map)| PolarBind { view, map, sky }).as_ref());
    let tv = target.create_view(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &tv, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }, depth_slice: None })],
            ..Default::default()
        });
        pass.set_pipeline(pv.as_ref().map_or(&p.pipeline, |(pv, _)| pv.pipeline(u)));
        pass.set_bind_group(0, &group, &[0]);
        pass.draw(0..4, 0..1);
    }
    g.queue.submit([encoder.finish()]);
    read_bits(g, &target)
}

/// 在纯色背景上平移一像素，高光应随玻璃一起平移。
#[test]
fn optic_highlights_follow_one_pixel_translation() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (256, 192);
    let mut u = uniform(w, h, 70.0, 41.0, 30.0);
    let bg = vec![[0.35, 0.35, 0.35, 1.0]; (w * h) as usize];
    let before = render(&g, &p, &u, None, &bg);
    u.rects[0][0] += 1.0;
    u.rects[0][1] += 1.0;
    let after = render(&g, &p, &u, None, &bg);
    let mut worst = 0.0f32;
    for y in 52..140 {
        for x in 55..200 {
            let a = before[(y * w + x) as usize];
            let b = after[((y + 1) * w + x + 1) as usize];
            worst = worst.max((value(a[0]) - value(b[0])).abs());
        }
    }
    assert!(worst < 2.0 / 255.0, "平移一像素，高光最大变化 {worst}");
}

fn value(b: u16) -> f32 {
    half::f16::from_bits(b).to_f32()
}

/// 逐位不一样的像素个数与最大的差
fn mismatches(out: &[[u16; 4]], bg: &[[f32; 4]], w: u32, keep: impl Fn(u32, u32) -> bool) -> (usize, f32) {
    let mut worst = 0.0f32;
    let mut bad = 0;
    for (i, (o, b)) in out.iter().zip(bg).enumerate() {
        let (x, y) = (i as u32 % w, i as u32 / w);
        if keep(x, y) && (0..3).any(|c| o[c] != f16_bits(b[c])) {
            bad += 1;
            for c in 0..3 {
                worst = worst.max((value(o[c]) - b[c]).abs());
            }
        }
    }
    (bad, worst)
}

#[test]
fn unformed_optic_glass_is_bitwise_the_backdrop() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (240, 160);
    let mut u = uniform(w, h, 70.0, 40.0, 20.0);
    let maps = bake(&g, &p, &mut u);
    u.look[0] = 0.0;
    let bg = pattern(w, h);
    let (bad, worst) = mismatches(&render(&g, &p, &u, maps.as_ref(), &bg), &bg, w, |_, _| true);
    assert_eq!(bad, 0, "{bad} 个像素变了（最多差 {worst}）");
}

/// 绘制范围最外面那一圈像素（光照图在那里正好退回 1）逐位不变
#[test]
fn optic_draw_edges_are_bitwise_the_backdrop() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (300, 220);
    let mut u = uniform(w, h, 60.0, 40.0, 20.0);
    let maps = bake(&g, &p, &mut u);
    assert!(maps.is_some() || !can_bake(&g.device));
    let bg = pattern(w, h);
    let rim = |x: u32, y: u32| x.min(y).min(w - 1 - x).min(h - 1 - y) == 0;
    let (bad, worst) = mismatches(&render(&g, &p, &u, maps.as_ref(), &bg), &bg, w, rim);
    assert_eq!(bad, 0, "{bad} 个像素变了（最多差 {worst}）");
}

/// 白炉：只有均匀的穹顶，白纸透过玻璃、玻璃的反射、玻璃外的“投影”处处都是 1
#[test]
fn optic_glass_vanishes_in_a_white_furnace() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (280, 200);
    for (ior, r) in [(1.33, 20.0), (1.5, 40.0), (1.8, 8.0)] {
        let mut u = uniform(w, h, 80.0, 50.0, r);
        u.optics[0] = ior;
        u.rig = [0.0, 0.0, 1.0, 1.0];
        let maps = bake(&g, &p, &mut u);
        let bg = vec![[1.0, 1.0, 1.0, 1.0]; (w * h) as usize];
        let out = render(&g, &p, &u, maps.as_ref(), &bg);
        let worst = out.iter().flat_map(|o| (0..3).map(move |c| (value(o[c]) - 1.0).abs())).fold(0.0, f32::max);
        let at = out.iter().position(|o| (0..3).any(|c| (value(o[c]) - 1.0).abs() == worst)).unwrap_or(0);
        assert!(worst < 1.0 / 255.0, "折射率 {ior}：最多差 {worst}，在 ({}, {})", at as u32 % w, at as u32 / w);
    }
}

/// 读回的一张光照图（线性的照度）与它的格数
type MapData = (Vec<[f32; 4]>, [u32; 2]);

fn read_maps(g: &Gpu, maps: &Maps) -> (MapData, MapData) {
    let conv = |t: &wgpu::Texture| (read_bits(g, t).into_iter().map(|b| b.map(value)).collect::<Vec<_>>(), [t.width(), t.height()]);
    (conv(maps.fine.texture()), conv(maps.coarse.texture()))
}

/// 斜射进平板、再从底面出来（不算来回反射）的透过率：s、p 各自 (1 − R_顶)(1 − R_底)，再平均
fn through_slab(t1: f64, n: f64) -> f64 {
    let t2 = (t1.sin() / n).asin();
    let (s1, p1) = glass_optics::fresnel_sp(t1.cos(), n);
    let (s2, p2) = glass_optics::fresnel_sp(t2.cos(), 1.0 / n);
    0.5 * ((1.0 - s1) * (1.0 - s2) + (1.0 - p1) * (1.0 - p2))
}

/// 离玻璃远的地方每盏灯正好是 1；平的中间按 CPU 上的菲涅尔（s、p 分开）：主光源每段过顶面、底面，穹顶按同一组方向加权
#[test]
fn bake_matches_free_space_and_cpu_fresnel() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    if !can_bake(&g.device) {
        return;
    }
    // 玻璃要够大：掠射的穹顶方向在玻璃里斜着走七十来个像素，核再宽三倍半影，落到中间的光线都要从平的顶面进去
    let (w, h) = (600, 500);
    let mut u = uniform(w, h, 270.0, 220.0, 20.0);
    let maps = bake(&g, &p, &mut u).expect("能烘");
    let ((fine, fs), (coarse, cs)) = read_maps(&g, &maps);
    let at = |m: &[[f32; 4]], size: [u32; 2], texel: f32, x: f32, y: f32| m[((y / texel) as u32 * size[0] + (x / texel) as u32) as usize];
    // 离玻璃 60px 开外、离绘制范围的边 30px 以内：光线都不碰玻璃（主光源）
    let free_key = at(&fine, fs, FINE_TEXEL, 20.0, 20.0);
    for (b, v) in free_key.iter().enumerate() {
        assert!((v - 1.0).abs() < 2e-3, "第 {b} 段：{v}");
    }
    // 平的中间
    let c = [w as f32 * 0.5, h as f32 * 0.5];
    let key = at(&fine, fs, FINE_TEXEL, c[0], c[1]);
    let bands = glass_optics::Bands::new();
    for (b, edge) in bands.edges.windows(2).enumerate() {
        let f = 0.5 * (edge[0] + edge[1]);
        let n = glass_optics::Cauchy::new(1.33, 56.0).at_f(f);
        let expect = through_slab(KEY_ZENITH as f64, n);
        assert!((f64::from(key[b]) - expect).abs() < 3e-3, "主光源第 {b} 段：{} vs {expect}", key[b]);
    }
    let n = glass_optics::Cauchy::new(1.33, 56.0).at_f(0.5);
    let mut expect = 0.0;
    for (dir, share, _, target, _, _) in directions(&u, false) {
        if target != 2 {
            continue;
        }
        expect += f64::from(share) * through_slab(f64::from(-dir[2]).acos(), n);
    }
    let dome = at(&coarse, cs, COARSE_TEXEL, c[0], c[1])[1];
    assert!((f64::from(dome) - expect).abs() < 5e-3, "穹顶：{dome} vs {expect}"
    );
}

/// 复数（只够 Jones 向量用）
#[derive(Clone, Copy)]
struct Cx(f64, f64);

impl Cx {
    fn mul(self, o: Cx) -> Cx {
        Cx(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
    fn div(self, o: Cx) -> Cx {
        let m = o.0 * o.0 + o.1 * o.1;
        Cx((self.0 * o.0 + self.1 * o.1) / m, (self.1 * o.0 - self.0 * o.1) / m)
    }
}

fn cross(a: glass_optics::V3, b: glass_optics::V3) -> glass_optics::V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot3(a: glass_optics::V3, b: glass_optics::V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(a: glass_optics::V3) -> glass_optics::V3 {
    let l = dot3(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

/// 界面上 s、p 两个分量的振幅系数（朝着光线来的法线上入射角余弦 c，折射率比 eta）。透射取能量归一的振幅 √(1 − R)；
/// 全反射时 cosθt = i·k，rs、rp 都是模为 1 的复数
fn amplitudes(c: f64, eta: f64, back: bool) -> (Cx, Cx) {
    let st2 = (1.0 - c * c) / (eta * eta);
    if st2 >= 1.0 {
        let k = (st2 - 1.0).sqrt();
        return (Cx(c, -eta * k).div(Cx(c, eta * k)), Cx(eta * c, -k).div(Cx(eta * c, k)));
    }
    let ct = (1.0 - st2).sqrt();
    let rs = (c - eta * ct) / (c + eta * ct);
    let rp = (eta * c - ct) / (eta * c + ct);
    if back {
        (Cx(rs, 0.0), Cx(rp, 0.0))
    } else {
        (Cx((1.0 - rs * rs).sqrt(), 0.0), Cx((1.0 - rp * rp).sqrt(), 0.0))
    }
}

/// optic_common.wgsl 的 pol_at（Stokes 向量、参考方向转 2φ、穆勒矩阵）对一个独立的算法：电场直接是三维的复向量，
/// 每个面上分成沿 s 与沿 p 的两个分量各乘振幅系数，再按出去的方向拼回去（不用任何参考系、Stokes 的转法）；
/// 自然光是两个正交线偏振的强度平均。随机的一串（四个）不共面的界面，有反射、透射、全反射，折射率比大于、小于 1 都有。
/// 同一组里先把 s、p 平均成一个反射率再逐面相乘，大多数都差出 1% 以上：这个测试分得出两种做法
#[test]
fn stokes_matches_jones_vectors() {
    let Some(g) = gpu() else { return };
    static TEST: Wgsl = wgsl!("src/gpu/optic_pol_test.wgsl");
    const CASES: usize = 400;
    const STEPS: usize = 4;
    let mut seed = 0x2545_f491_4f6c_dd1du64;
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
    let mut events: Vec<[f32; 8]> = Vec::new();
    let (mut expect, mut averaged) = (Vec::new(), Vec::new());
    for _ in 0..CASES {
        let mut d = sphere(&mut rnd);
        let e1 = unit(cross(d, if d[0].abs() > 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] }));
        let mut fields = [[Cx(e1[0], 0.0), Cx(e1[1], 0.0), Cx(e1[2], 0.0)], {
            let e2 = cross(d, e1);
            [Cx(e2[0], 0.0), Cx(e2[1], 0.0), Cx(e2[2], 0.0)]
        }];
        let mut avg = 1.0;
        for _ in 0..STEPS {
            let eta = [1.5, 1.0 / 1.5, 2.4, 1.0 / 2.4, 1.33][(rnd() * 5.0) as usize % 5];
            // 朝着光线来、不太贴着掠射的法线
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
            events.push([
                d[0] as f32,
                d[1] as f32,
                d[2] as f32,
                eta as f32,
                n[0] as f32,
                n[1] as f32,
                n[2] as f32,
                if back { 1.0 } else { 0.0 },
            ]);
            let out = if back { glass_optics::reflect(d, n) } else { glass_optics::refract(d, n, eta).unwrap() };
            let s = unit(cross(d, n));
            let (p_in, p_out) = (cross(s, d), cross(s, out));
            let (rs, rp) = amplitudes(c, eta, back);
            for e in &mut fields {
                let along =
                    |v: glass_optics::V3| Cx(e[0].0 * v[0] + e[1].0 * v[1] + e[2].0 * v[2], e[0].1 * v[0] + e[1].1 * v[1] + e[2].1 * v[2]);
                let (es, ep) = (rs.mul(along(s)), rp.mul(along(p_in)));
                *e = std::array::from_fn(|i| Cx(es.0 * s[i] + ep.0 * p_out[i], es.1 * s[i] + ep.1 * p_out[i]));
            }
            let r = glass_optics::fresnel(c, eta);
            avg *= if back { r } else { 1.0 - r };
            d = out;
        }
        expect.push(fields.iter().map(|e| e.iter().map(|c| c.0 * c.0 + c.1 * c.1).sum::<f64>()).sum::<f64>() * 0.5);
        averaged.push(avg);
    }
    let read = {
        use wgpu::util::DeviceExt;
        let module = join(&[&COMMON, &super::super::GLASS_FIELD, &TEST]).module(&g.device, "optic_pol_test");
        let pipeline = g.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("pol_chain"),
            compilation_options: Default::default(),
                cache: None,
            });
        let input = g.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&events),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let size = (CASES * 4) as u64;
        let output = g.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging = g.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let group = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 1, resource: input.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 2, resource: output.as_entire_binding() },
            ],
        });
        let mut encoder = g.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(CASES as u32, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, size);
        g.queue.submit([encoder.finish()]);
        staging.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        g.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = staging.slice(..).get_mapped_range().unwrap();
        bytemuck::cast_slice::<u8, f32>(&data).to_vec()
    };
    let mut apart = 0;
    for (k, (&got, (&want, &avg))) in read.iter().zip(expect.iter().zip(&averaged)).enumerate() {
        assert!((f64::from(got) - want).abs() < 2e-5 + 2e-4 * want, "第 {k} 组：显卡 {got}，Jones {want}");
        if (avg - want).abs() > 0.01 * want.max(1e-3) {
            apart += 1;
        }
    }
    assert!(apart > CASES / 2, "先平均的做法只有 {apart} 组差出 1%");
}


/// 读回一张 Rgba16Float 的第 level 级 mip
fn read_level(g: &Gpu, t: &wgpu::Texture, level: u32) -> (Vec<[f32; 4]>, [u32; 2]) {
    let (w, h) = ((t.width() >> level).max(1), (t.height() >> level).max(1));
    let row = (w * 8).next_multiple_of(256);
    let buf = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = g.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: t, mip_level: level, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    g.queue.submit([encoder.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    g.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buf.slice(..).get_mapped_range().unwrap();
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h as usize {
        let line = &data[y * row as usize..][..(w * 8) as usize];
        out.extend(line.as_chunks::<8>().0.iter().map(|c| std::array::from_fn(|i| value(u16::from_le_bytes([c[2 * i], c[2 * i + 1]])))));
    }
    (out, [w, h])
}

/// 亮度场：没有光照图（处处照度为 1）时四段合回来就是背景的线性光（精确的 sRGB 解码，不是 gamma 2）；
/// 每一级 mip 是上一级 2×2 的平均（线性光里平均）
#[test]
fn lit_field_is_linear_light_with_box_mips() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    p.write_spectrum(&g.queue);
    let (w, h) = (64, 48);
    let u = uniform(w, h, 20.0, 12.0, 6.0);
    let bg = pattern(w, h);
    let backdrop = texture(&g, w, h, &bg, wgpu::TextureUsages::TEXTURE_BINDING);
    let ubuf = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size_of::<OpticUniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    g.queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&u));
    let mut encoder = g.device.create_command_encoder(&Default::default());
    let lit = p.lit(&g.device, &mut encoder, &ubuf, 0, &backdrop.create_view(&Default::default()), None, [w, h], 1);
    g.queue.submit([encoder.finish()]);
    let t = lit.texture();
    assert_eq!(t.mip_level_count(), 6);
    let (_, band) = band_rows();
    let join = |b: [f32; 4]| -> [f32; 3] { std::array::from_fn(|c| (0..4).map(|i| band[i][c] * b[i]).sum()) };
    let lin = |v: f32| {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (l0, s0) = read_level(&g, t, 0);
    for (i, (b, px)) in l0.iter().zip(&bg).enumerate() {
        let c = join(*b);
        for k in 0..3 {
            // 四段各按半精度存（相对误差 2⁻¹¹），合回来的系数有负的（−0.24），舍入差被放大到千分之几：
            // 折到 sRGB 编码值不到 1/255 的十分之一
            let want = lin(value(f16_bits(px[k])));
            assert!((c[k] - want).abs() < 5e-3 * want.max(0.05), "({}, {}) 通道 {k}：{} vs {want}", i as u32 % w, i as u32 / w, c[k]);
        }
    }
    let (l1, s1) = read_level(&g, t, 1);
    assert_eq!(s1, [s0[0] / 2, s0[1] / 2]);
    for y in 0..s1[1] {
        for x in 0..s1[0] {
            let at = |dx: u32, dy: u32| l0[((2 * y + dy) * s0[0] + 2 * x + dx) as usize];
            for (k, &got) in l1[(y * s1[0] + x) as usize].iter().enumerate() {
                let avg = 0.25 * (at(0, 0)[k] + at(1, 0)[k] + at(0, 1)[k] + at(1, 1)[k]);
                assert!((got - avg).abs() < 1e-3 * avg.abs().max(0.05), "({x}, {y}) 段 {k}：{got} vs {avg}");
            }
        }
    }
}

/// 影响范围（reach）够大：按它铺开的绘制范围，边上 EDGE_FADE 那一圈里柔光箱、穹顶的照度与 1 差不到 1/255
/// （渐退只是让最外面一圈逐位不变，不是遮住切断的影子）。几个光照方向、高光开关、折射率 1.33–2.4 都看。
/// 主光源只在 1.33 时也这么要求：1.5 以上贴着侧壁出来的细亮线落到三四百个像素外，到 MAX_REACH 为止（见 reach）；
/// 伸到 MAX_REACH 还装不下的（折射率 2.4、穹顶占得多）只要求差不到 2/255
#[test]
fn reach_holds_the_whole_shadow() {
    use silky_flat::{Rect, Point, Px, Size};
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    if !can_bake(&g.device) {
        return;
    }
    let (sw, sh) = (140.0, 90.0);
    for (ior, light, highlight) in [(1.33, 135.0, true), (1.33, 0.0, true), (1.33, 135.0, false), (1.5, 250.0, true), (1.8, 250.0, true), (2.4, 135.0, false)] {
        let settings = GlassSettings { ior, light, highlight, ..GlassSettings::default() };
        let probe = [GlassShape::new(Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(sw), Px(sh))), 20.0)];
        let [l, t, r, b] = reach(&settings, &probe);
        let (w, h) = ((l + sw + r).ceil() as u32, (t + sh + b).ceil() as u32);
        let mut u = uniform(w, h, sw * 0.5, sh * 0.5, 20.0);
        u.optics[0] = ior;
        u.set_shape(0, [l + sw * 0.5, t + sh * 0.5], sw * 0.5, sh * 0.5, &probe[0]);
        u.look[2] = light.to_radians();
        u.set_rig(settings.caustics, highlight, settings.specular);
        let maps = bake(&g, &p, &mut u).expect("能烘");
        let ((fine, fs), (coarse, cs)) = read_maps(&g, &maps);
        let (tf, tc) = (u.lmap[0], u.lmap[1]);
        let mut worst = (0.0f32, 0.0, 0.0);
        for y in 0..fs[1] {
            for x in 0..fs[0] {
                let (px_, py_) = ((x as f32 + 0.5) * tf, (y as f32 + 0.5) * tf);
                let edge = px_.min(py_).min(w as f32 - px_).min(h as f32 - py_);
                if edge > EDGE_FADE {
                    continue;
                }
                let c = coarse[(((py_ / tc) as u32).min(cs[1] - 1) * cs[0] + ((px_ / tc) as u32).min(cs[0] - 1)) as usize];
                let key = if ior < 1.4 { u.rig[0] } else { 0.0 };
                for k in fine[(y * fs[0] + x) as usize] {
                    let e = key * (k - 1.0) + u.rig[1] * (c[0] - 1.0) + u.rig[2] * (c[1] - 1.0);
                    let dev = e.abs().max(u.rig[2] * (1.0 - c[1]).abs());
                    if dev > worst.0 {
                        worst = (dev, px_, py_);
                    }
                }
            }
        }
        let limit = if [l, t, r, b].contains(&MAX_REACH) { 2.0 * UNSEEN } else { UNSEEN };
        assert!(worst.0 < limit, "折射率 {ior}、光照方向 {light}°、高光 {highlight}：伸出 {:?}，边上差 {}，在 ({}, {})（{w}×{h}）", [l, t, r, b], worst.0, worst.1, worst.2);
    }
}



/// 调试用：把一个像设置页的场景（白底、灰字、一张卡片、一个分段控件那样的小胶囊）画出来存成 PNG，连同几张光照图
#[test]
#[ignore = "调试用，手动跑：SILKY_OPTIC_PNG=目录 cargo test ... -- --ignored"]
fn render_scene_png() {
    let Some(dir) = std::env::var_os("SILKY_OPTIC_PNG") else { return;
    };
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (420u32, 320u32);
    let bg: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let text = (y % 24) > 9 && (y % 24) < 17 && ((x / 7) % 5) != 0 && x > 30 && x < 390;
            let v = if text { 0.35 } else { 0.97 };
            [v, v, v + 0.01, 1.0]
        })
        .collect();
    use silky_flat::{Rect, Point, Px, Size};
    let mut u = uniform(w, h, 150.0, 35.0, 8.0);
    u.count = 3.0;
    let shape = |r: f32| GlassShape::new(Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(1.0), Px(1.0))), r);
    u.set_shape(0, [210.0, 90.0], 150.0, 35.0, &shape(8.0).legible(1.0));
    u.set_shape(1, [160.0, 220.0], 60.0, 15.0, &shape(15.0));
    // 一块大的面板伸进画面右下角（抽屉那样的大玻璃按完整的厚度）
    u.set_shape(2, [520.0, 420.0], 200.0, 200.0, &shape(20.0));
    u.look[1] = 0.0;
    if std::env::var_os("SILKY_OPTIC_HIGH").is_some() {
        u.optics[0] = 1.8;
    }
    let maps = bake(&g, &p, &mut u);
    let out = render(&g, &p, &u, maps.as_ref(), &bg);
    let save = |name: &str, w: u32, h: u32, px: Vec<[f32; 3]>| {
        let raw: Vec<u8> = px.iter().flat_map(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        image::RgbImage::from_raw(w, h, raw).unwrap().save(std::path::Path::new(&dir).join(name)).unwrap();
    };
    save("scene.png", w, h, out.iter().map(|o| [value(o[0]), value(o[1]), value(o[2])]).collect());
    if let Some(m) = &maps {
        let ((fine, fs), (coarse, cs)) = read_maps(&g, m);
        save("key.png", fs[0], fs[1], fine.iter().map(|k| [k[0] * 0.5, k[1] * 0.5, k[3] * 0.5]).collect());
        save("coarse.png", cs[0], cs[1], coarse.iter().map(|c| [c[0] * 0.5, c[1] * 0.5, 0.0]).collect());
        let lo = coarse.iter().map(|c| c[1]).fold(f32::MAX, f32::min);
        let klo = fine.iter().map(|k| k[0]).fold(f32::MAX, f32::min);
        eprintln!("dome min {lo}, key min {klo}, soft min {}", coarse.iter().map(|c| c[0]).fold(f32::MAX, f32::min));
        for (x, y) in [(326.0f32, 300.0f32), (334.0, 300.0), (342.0, 300.0), (352.0, 300.0), (370.0, 300.0), (400.0, 300.0)] {
            let k = fine[((y / u.lmap[0]) as u32 * fs[0] + (x / u.lmap[0]) as u32) as usize];
            let c = coarse[((y / u.lmap[1]) as u32 * cs[0] + (x / u.lmap[1]) as u32) as usize];
            eprintln!("map ({x},{y}) key {k:?} soft {} dome {}", c[0], c[1]);
        }
    }
    for (x, y) in [(326u32, 300u32), (334, 300), (342, 300), (352, 300), (370, 300), (400, 300)] {
        let o = out[(y * w + x) as usize];
        eprintln!("px ({x},{y}) out {:?} bg {:?}", [value(o[0]), value(o[1]), value(o[2])], bg[(y * w + x) as usize]);
    }
    let hot = out.iter().filter(|o| (0..3).any(|c| value(o[c]) > 1.0)).count();
    let colored = out.iter().filter(|o| { let v = [value(o[0]), value(o[1]), value(o[2])]; v.iter().cloned().fold(0.0, f32::max) - v.iter().cloned().fold(1.0, f32::min) > 0.2 }).count();
    eprintln!("over 1: {hot}, strongly colored: {colored}");
}

/// 小东西压矮：30 像素高的胶囊不是一根 68 像素高的玻璃柱（总高不超过短边一半的 0.8 倍）；大的面板按完整的厚度
#[test]
fn small_shapes_are_short_and_panels_full_height() {
    use silky_flat::{Rect, Point, Px, Size};
    let mut u = uniform(400, 300, 10.0, 10.0, 4.0);
    let shape = |r: f32| GlassShape::new(Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(1.0), Px(1.0))), r);
    u.set_shape(0, [100.0, 100.0], 60.0, 15.0, &shape(15.0));
    u.set_shape(1, [100.0, 100.0], 300.0, 200.0, &shape(20.0));
    let height = |i: usize| u.depth[0][i] * (u.optics[2] + u.optics[3] * u.shapes[i][1]);
    assert!(height(0) <= 0.8 * 15.0 + 1e-4, "{}", height(0));
    assert_eq!(u.depth[0][1], 1.0);
}

/// 灰的画面透过默认的光学玻璃：哪里都不出成片的饱和色块。四段的焦散分得很开时合出来的颜色出了 sRGB 色域，
/// 逐通道截断会截成纯黄、纯红（见 optic.wgsl 的 displayable）；照明按真实的阿贝数，焦散本来就几乎是白的。
/// 透过外缘的色散彩边（视线里按界面上的阿贝数放大过）是有意的：允许几个像素带色，但不许成片、不许接近纯色
#[test]
fn grey_scene_stays_free_of_saturated_blotches() {
    use silky_flat::{Rect, Point, Px, Size};
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (360u32, 240u32);
    let bg: Vec<[f32; 4]> = (0..w * h).map(|i| {
            if (i / w) % 24 > 9 && (i / w) % 24 < 17 && (i % w / 7) % 5 != 0 { [0.35, 0.35, 0.35, 1.0] } else { [0.97, 0.97, 0.97, 1.0] }
        }).collect();
    for ior in [1.33, 1.8] {
        let mut u = uniform(w, h, 10.0, 10.0, 4.0);
        u.optics[0] = ior;
        u.count = 2.0;
        let shape = |r: f32| GlassShape::new(Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(1.0), Px(1.0))), r);
        u.set_shape(0, [180.0, 80.0], 140.0, 35.0, &shape(8.0));
        u.set_shape(1, [150.0, 180.0], 60.0, 15.0, &shape(15.0));
        u.look[1] = 0.0;
        let maps = bake(&g, &p, &mut u);
        let out = render(&g, &p, &u, maps.as_ref(), &bg);
        let (mut worst, mut at) = (0.0f32, 0usize);
        for (i, o) in out.iter().enumerate() {
            let v = [value(o[0]), value(o[1]), value(o[2])];
            let spread = v.iter().cloned().fold(0.0, f32::max) - v.iter().cloned().fold(1.0, f32::min);
            if spread > worst {
                (worst, at) = (spread, i);
            }
        }
        let o = out[at];
        let many = out.iter().filter(|o| { let v = [value(o[0]), value(o[1]), value(o[2])]; v.iter().cloned().fold(0.0, f32::max) - v.iter().cloned().fold(1.0, f32::min) > 0.2 }).count();
        assert!(worst < 0.5 && many <= 16, "折射率 {ior}：({}, {}) 处 {:?} 各通道差 {worst}，差过 0.2 的 {many} 个", at as u32 % w, at as u32 / w, [value(o[0]), value(o[1]), value(o[2])]);
    }
}

#[test]
#[ignore = "调试用"]
fn probe_dome_reach_by_height() {
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    let (w, h) = (800u32, 700u32);
    for ior in [1.33f32, 1.8] {
    for scale in [0.2f32, 0.35, 0.53, 0.75, 1.0] {
        for (hw, hh) in [(70.0f32, 45.0f32), (150.0, 30.0)] {
            let mut u = uniform(w, h, hw, hh, 20.0);
            u.optics[0] = ior;
            u.depth[0][0] = scale;
            u.set_rig(0.6, true, 0.8);
            let maps = bake(&g, &p, &mut u).unwrap();
            let (_, (coarse, cs)) = read_maps(&g, &maps);
            let tc = u.lmap[1];
            let mut far = [0.0f32; 4];
            for y in 0..cs[1] { for x in 0..cs[0] {
                let c = coarse[(y * cs[0] + x) as usize];
                let dev = (c[1] - 1.0).abs() * u.rig[2] + (c[0] - 1.0).abs() * u.rig[1];
                if dev <= 1.0 / 255.0 { continue; }
                let (px_, py_) = ((x as f32 + 0.5) * tc, (y as f32 + 0.5) * tc);
                let d = [400.0 - hw - px_, 350.0 - hh - py_, px_ - 400.0 - hw, py_ - 350.0 - hh];
                for k in 0..4 { far[k] = far[k].max(d[k]); }
            }}
            eprintln!("n {ior} scale {scale} {hw}x{hh}: top {:.0} far {:?}", u.top(), far.map(|v| v.round()));
        }
    }
    }
}

/// 调试用：一张设置页卡片那么大的光学玻璃（缩放 2）各遍要多久：烘焙一次、每帧的亮度场与视线
#[test]
#[ignore = "调试用：cargo test ... bench_optic -- --ignored --nocapture"]
fn bench_optic() {
    use silky_flat::{Rect, Point, Px, Size};
use std::time::Instant;
    let Some(g) = gpu() else { return };
    let p = OpticPipeline::new(&g.device, FORMAT);
    p.write_spectrum(&g.queue);
    let wait = || g.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    for (sw, sh, label) in [(380.0f32, 60.0f32, "卡片"), (120.0, 30.0, "分段"), (400.0, 900.0, "面板")] {
        let scale = 2.0;
        let settings = GlassSettings { highlight: true, ..GlassSettings::default() };
        let shape = GlassShape::new(Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(sw), Px(sh))), 8.0);
        let [l, t, r, b] = reach(&settings, std::slice::from_ref(&shape));
        let (lw, lh) = (l + sw + r, t + sh + b);
        let (w, h) = ((lw * scale).ceil() as u32, (lh * scale).ceil() as u32);
        let mut u = uniform(w, h, sw * 0.5, sh * 0.5, 8.0);
        u.scale = scale;
        u.set_shape(0, [l + sw * 0.5, t + sh * 0.5], sw * 0.5, sh * 0.5, &shape);
        let lr = lit_rect(&u, [0, 0, w, h]);
        u.lit = lr.map(|v| v as f32);
        for (rig, name) in
            [([0.45f32, 0.0, 0.55, 1.0], "主光源+穹顶"), ([0.0, 0.0, 1.0, 1.0], "只有穹顶"), ([0.0, 0.24, 0.76, 1.0], "柔光箱+穹顶")] {
            let mut v = u;
            v.rig = rig;
            v.look[1] = 1.0 + rig[1];
            let t0 = Instant::now();
            let _ = bake(&g, &p, &mut v);
            wait();
            eprintln!("  {label} {name}：{:.2}ms", t0.elapsed().as_secs_f64() * 1e3);
        }
        let t0 = Instant::now();
        let maps = bake(&g, &p, &mut u);
        wait();
        let bake_ms = t0.elapsed().as_secs_f64() * 1e3;
        let bg = pattern(w, h);
        let backdrop = texture(&g, w, h, &bg, wgpu::TextureUsages::TEXTURE_BINDING);
    let target = texture(&g, w, h, &bg, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let ubuf = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size_of::<OpticUniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    g.queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&u));
    let view = backdrop.create_view(&Default::default());
    let tv = target.create_view(&Default::default());
        let frame = |lit_only: bool, n: u64| {
            let t0 = Instant::now();
            for k in 0..20 {
                let mut encoder = g.device.create_command_encoder(&Default::default());
                let lit = p.lit(&g.device, &mut encoder, &ubuf, 0, &view, maps.as_ref(), [lr[2], lr[3]], 100 + n * 100 + k);
                if !lit_only {
                    let group = p.group(&g.device, &ubuf, &view, maps.as_ref(), &lit, None);
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &tv, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }, depth_slice: None })],
            ..Default::default()
        });
        pass.set_pipeline(&p.pipeline);
        pass.set_bind_group(0, &group, &[0]);
        pass.draw(0..4, 0..1);
    }
    g.queue.submit([encoder.finish()]);
                wait();
            }
            t0.elapsed().as_secs_f64() * 1e3 / 20.0
        };
        let lit_ms = frame(true, 1);
        let all_ms = frame(false, 2);
        eprintln!("{label}：{w}×{h} 设备像素（伸出 {:?}），烘焙 {bake_ms:.2}ms，亮度场 {lit_ms:.2}ms，亮度场+视线 {all_ms:.2}ms", [l, t, r, b].map(|v| v.round()));
            }
        }

/// 调试用：GPU 时间戳量一次烘焙在显卡上花多久（与提交、分配资源分开）
#[test]
#[ignore = "调试用"]
fn bench_bake_gpu_time() {
    use silky_flat::{Rect, Point, Px, Size};
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let Ok(adapter) = silky_flat::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else { return;
    };
    let features = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if !adapter.features().contains(features) {
        eprintln!("没有时间戳");
        return;
    }
    let (device, queue) =
        silky_flat::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features: features, ..Default::default() }))
            .unwrap();
    let device = Arc::new(device);
    let period = queue.get_timestamp_period();
    let p = OpticPipeline::new(&device, FORMAT);
    for (sw, sh, label) in [(380.0f32, 60.0f32, "卡片"), (120.0, 30.0, "分段")] {
        let settings = GlassSettings { highlight: true, ..GlassSettings::default() };
        let shape = GlassShape::new(Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(sw), Px(sh))), 8.0);
        let [l, t, r, b] = reach(&settings, std::slice::from_ref(&shape));
        let (w, h) = (((l + sw + r) * 2.0) as u32, ((t + sh + b) * 2.0) as u32);
        let mut u = uniform(w, h, sw * 0.5, sh * 0.5, 8.0);
        u.scale = 2.0;
        u.set_shape(0, [l + sw * 0.5, t + sh * 0.5], sw * 0.5, sh * 0.5, &shape);
        let set = device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 3 });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 24,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 24,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.write_timestamp(&set, 0);
        let t0 = std::time::Instant::now();
        let _ = p.maps(&device, &mut encoder, &u, 1000);
        let cpu = t0.elapsed().as_secs_f64() * 1e3;
        encoder.write_timestamp(&set, 1);
        encoder.write_timestamp(&set, 2);
        encoder.resolve_query_set(&set, 0..3, &resolve, 0);
        encoder.copy_buffer_to_buffer(&resolve, 0, &read, 0, 24);
        let t1 = std::time::Instant::now();
        queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let wall = t1.elapsed().as_secs_f64() * 1e3;
        let data = read.slice(..).get_mapped_range().unwrap();
        let ts: Vec<u64> = data.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect();
        eprintln!("{label}：录命令 {cpu:.2}ms，显卡 {:.2}ms，提交到完成 {wall:.2}ms", (ts[1] - ts[0]) as f64 * f64::from(period) / 1e6);
        drop(data);
        read.unmap();
        // 每帧：亮度场与视线
        let mut maps_u = u;
        let maps = p.maps(&device, &mut device.create_command_encoder(&Default::default()), &maps_u, 1000);
        if let Some(m) = &maps {
            m.fill(&mut maps_u);
        }
        let lr = lit_rect(&maps_u, [0, 0, w, h]);
        maps_u.lit = lr.map(|v| v as f32);
        // SILKY_BENCH_POLAR：按偏振玻璃（两面贴膜、钢化）量偏振图（重算一张）与视线那一遍
        let polar = std::env::var("SILKY_BENCH_POLAR").is_ok();
        let mut polar_size = None;
        if polar {
            // SILKY_BENCH_CRYSTAL=calcite / quartz：方解石（两个像）、石英
            let crystal = match std::env::var("SILKY_BENCH_CRYSTAL").as_deref() {
                Ok("calcite") => Crystal::Calcite,
                Ok("quartz") => Crystal::Quartz,
                _ => Crystal::Stressed,
            };
            maps_u.polar = polar_rows(&GlassSettings { crystal, ..settings });
            maps_u.polar[1][2] = edge_reach(&maps_u);
            if std::env::var("SILKY_BENCH_NOSTRESS").is_ok() {
                maps_u.polar[1][0] = 0.0;
            }
            polar_size = Some(place_polar(&mut maps_u));
        }
        p.write_spectrum(&queue);
        let mk = |usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage,
                view_formats: &[],
            })
        };
        let backdrop = mk(wgpu::TextureUsages::TEXTURE_BINDING);
        let target = mk(wgpu::TextureUsages::RENDER_ATTACHMENT);
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size_of::<OpticUniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&maps_u));
        let view = backdrop.create_view(&Default::default());
        let tv = target.create_view(&Default::default());
        let set = device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 4 });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 32, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 32, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        // 头一帧里有驱动第一次用管线、纹理的开销，量第三帧（偏振图每帧都扔掉重算）
        for round in 0..3 {
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.write_timestamp(&set, 0);
            let lit = p.lit(&device, &mut encoder, &ubuf, 0, &view, maps.as_ref(), [lr[2], lr[3]], 2000 + round);
            encoder.write_timestamp(&set, 1);
            if polar {
                p.polar(&queue).forget();
            }
            let pv = polar_size.and_then(|size| p.polar_map(&device, &queue, &mut encoder, &ubuf, 0, &maps_u, size, 2000 + round));
            encoder.write_timestamp(&set, 2);
            let group = p.group(&device, &ubuf, &view, maps.as_ref(), &lit, pv.as_ref().map(|(view, map)| PolarBind { view, map, sky: None }).as_ref());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &tv, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }, depth_slice: None })],
                    ..Default::default()
                });
                pass.set_pipeline(pv.as_ref().map_or(&p.pipeline, |(pv, _)| pv.pipeline(&maps_u)));
                pass.set_bind_group(0, &group, &[0]);
                pass.draw(0..4, 0..1);
            }
            encoder.write_timestamp(&set, 3);
            encoder.resolve_query_set(&set, 0..4, &resolve, 0);
            encoder.copy_buffer_to_buffer(&resolve, 0, &read, 0, 32);
            queue.submit([encoder.finish()]);
            read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = read.slice(..).get_mapped_range().unwrap();
            let ts: Vec<u64> = data.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect();
            let ms = |a: usize, b: usize| (ts[b] - ts[a]) as f64 * f64::from(period) / 1e6;
            if round == 2 {
                let map = polar_size.map_or(String::new(), |[mw, mh]| format!("，偏振图 {mw}×{mh} {:.3}ms", ms(1, 2)));
                eprintln!("{label}：每帧 亮度场 {}×{} {:.3}ms{map}，视线 {w}×{h} {:.3}ms", lr[2], lr[3], ms(0, 1), ms(2, 3));
            }
            drop(data);
            read.unmap();
        }
    }
}

#[path = "polar_gpu_tests.rs"]
mod polar;

#[test]
fn fused_field_matches_height_and_distance_derivatives() {
    use wgpu::util::DeviceExt;
    let Some(g) = gpu() else { return };
    static TEST: Wgsl = wgsl!("src/gpu/optic_field_test.wgsl");
    let module = join(&[&COMMON, &super::super::GLASS_FIELD, &TEST]).module(&g.device, "optic_field_test");
    let pipelines = [FieldMode::Small, FieldMode::Many].map(|mode| g.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("probe_field"),
        compilation_options: mode.options(),
        cache: None,
    }));
    let mut u = uniform(128, 96, 36.0, 18.0, 15.0);
    u.look[1] = 20.0;
    for i in 0..8 {
        let angle = i as f32 * 2.4;
        u.rects[i] = [73.0 + 9.0 * angle.cos(), 50.0 + 9.0 * angle.sin(), 13.0, 13.0];
        u.shapes[i] = [13.0, 0.5 + 0.1 * i as f32, 0.0, 0.0];
        u.depth[i / 4][i % 4] = 0.2 + 0.07 * i as f32;
    }
    let probe = |u: &OpticUniform| {
        let pipeline = &pipelines[usize::from(FieldMode::for_count(u.count as usize) == FieldMode::Many)];
        let input = g.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(u),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let size = 5 * 12 * 4;
        let buffer = |usage| g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
        let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let staging = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let group = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: input.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: output.as_entire_binding() },
            ],
        });
        let mut encoder = g.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(5, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, size);
        g.queue.submit([encoder.finish()]);
        staging.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        g.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = staging.slice(..).get_mapped_range().unwrap();
        bytemuck::cast_slice::<u8, [f32; 12]>(&data).to_vec()
    };
    for n in 1..=8 {
        u.count = n as f32;
        let values = probe(&u);
        let c = values[0];
        assert!(c[0] < 0.0 && (c[0] - c[11]).abs() < 1e-5);
        for axis in 0..2 {
            let diff = |j: usize| (values[1 + 2 * axis][j] - values[2 + 2 * axis][j]) * 16.0;
            for (j, expected) in [(0, c[1 + axis]), (1, c[4 + 2 * axis]), (2, c[5 + 2 * axis]), (3, -c[8 + axis] / c[10])] {
                assert!((diff(j) - expected).abs() < 0.001, "n={n} axis={axis} j={j} {} vs {expected}", diff(j));
            }
        }
        let check = |other: &OpticUniform| {
            for (a, b) in probe(other).iter().flatten().zip(values.iter().flatten()) {
                assert!((a - b).abs() < 2e-5, "n={n} {a} vs {b}");
            }
        };
        u.rects[..n].reverse();
        u.shapes[..n].reverse();
        u.depth.as_flattened_mut()[..n].reverse();
        check(&u);
        if n < 8 {
            let mut far = u;
            far.count += 1.0;
            far.rects[n][0] += 1000.0;
            check(&far);
        }
    }
    // n 个等距图元的均匀期望有独立闭式解。即使全都等距，法线和黑塞也必须有限。
    u.rects.fill([64.25, 49.75, 13.0, 13.0]);
    u.shapes.fill([13.0, 1.0, 0.0, 0.0]);
    u.depth = [[1.0; 4]; 2];
    for n in 1..=8 {
        u.count = n as f32;
        let expected = -4.0 - 15.0 * (u.count - 1.0) / (u.count + 1.0);
        let c = probe(&u)[0];
        assert!(c.iter().all(|x| x.is_finite()));
        assert!((c[0] - expected).abs() < 1e-5 && (c[11] - expected).abs() < 1e-5, "n={n} {c:?}");
    }
    // 采样点落在外缘时 H=0，朝外法线仍是水平的。
    u.count = 1.0;
    u.rects[0][0] = 60.25;
    let c = probe(&u)[0];
    assert!((c[8] - 1.0).abs() < 1e-6 && c[9].abs() < 1e-6 && c[10].abs() < 1e-6);
}

/// 端到端时间含资源准备、提交和读回，只用于同一设备前后比较。首帧分开记，热帧取九次中位数。
#[test]
#[ignore = "手动基准：cargo test -p silky-chat --lib bench_field_modes -- --ignored --nocapture"]
fn bench_field_modes() {
    use std::time::Instant;
    let Some(g) = gpu() else { return };
    let bg = pattern(128, 96);
    let mut modes = [None, None];
    for n in 1..=MAX_SHAPES {
        let mode = FieldMode::for_count(n);
        let start = Instant::now();
        let p = pipeline(&g.device, FORMAT, mode);
        let setup = start.elapsed();
        let cached = modes[usize::from(mode == FieldMode::Many)].get_or_insert_with(|| p.clone());
        assert!(Arc::ptr_eq(&p, cached));
        assert_eq!(p.mode, mode);
        let mut u = uniform(128, 96, 36.0, 18.0, 15.0);
        u.count = n as f32;
        u.look[1] = 20.0;
        for i in 0..n {
            let t = i as f32 * 2.4;
            u.rects[i] = [64.0 + 22.0 * t.cos(), 48.0 + 14.0 * t.sin(), 25.0, 18.0];
            u.shapes[i] = [14.0, 0.6 + 0.07 * i as f32, 0.0, 0.0];
            u.depth[i / 4][i % 4] = 0.2 + 0.07 * i as f32;
        }
        let measure = || {
            let start = Instant::now();
            let pixels = render(&g, &p, &u, None, &bg);
            let elapsed = start.elapsed();
            assert!(pixels.iter().flatten().all(|&x| value(x).is_finite()));
            elapsed
        };
        let first = measure();
        measure();
        measure();
        let mut warm = [(); 9].map(|_| measure());
        warm.sort_unstable();
        eprintln!("{n} 块，管线 {setup:?}，首帧 {first:?}，热帧中位数 {:?}", warm[4]);
    }
}
