//! 显卡上的解与 CPU 上同一套离散格式对照，再查几条物理上该成立的事：墙里没有水、多快的帧率都稳定、扰动停了就平下来、
//! 墨的速度场投影之后没有散度、墨不出容器。没有可用的显卡（无头的 CI）时跳过

use std::sync::Arc;

use silky_fluid::{Ink, InkParams, InkSplat, Mover, Shape, Splat, Surface, SurfaceParams};

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some((Arc::new(device), Arc::new(queue)))
}

fn f16_to_f32(b: u16) -> f32 {
    let (s, e, m) = ((b >> 15) & 1, (b >> 10) & 31, b & 1023);
    let v = match e {
        0 => f32::from(m) * 2f32.powi(-24),
        31 => {
            if m == 0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => (1.0 + f32::from(m) / 1024.0) * 2f32.powi(i32::from(e) - 15),
    };
    if s == 1 {
        -v
    } else {
        v
    }
}

/// f32 → f16 → f32：显卡把结果存进半精度贴图时做的事。舍入方式各家不同（Vulkan 允许就近舍入也允许向零截断，
/// 这台的 NVIDIA 是截断），toward_zero 选哪一种
fn round_f16(v: f32, toward_zero: bool) -> f32 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let a = v.abs();
    let e = a.log2().floor().max(-14.0);
    let ulp = 2f32.powf(e - 10.0);
    let q = a / ulp;
    let r = if toward_zero {
        q.floor()
    } else if (q - q.floor() - 0.5).abs() < 1e-6 {
        // 正好在两个之间时取偶数
        let f = q.floor();
        if f % 2.0 == 0.0 { f } else { f + 1.0 }
    } else {
        q.round()
    };
    (r * ulp).copysign(v)
}

/// 读回一张贴图：Rgba16Float、Rgba32Float 返回每格四个通道，Rg32Float 两个，R8Unorm 一个
fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<f32> {
    let (w, h) = (texture.width(), texture.height());
    let bpp = texture.format().block_copy_size(None).expect("非压缩格式");
    let row = (w * bpp).next_multiple_of(256);
    let buf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buf.slice(..).get_mapped_range().unwrap();
    let mut out = Vec::new();
    for y in 0..h as usize {
        let line = &data[y * row as usize..][..(w * bpp) as usize];
        match texture.format() {
            wgpu::TextureFormat::R8Unorm => out.extend(line.iter().map(|&b| f32::from(b) / 255.0)),
            wgpu::TextureFormat::Rg32Float | wgpu::TextureFormat::Rgba32Float => out.extend(line.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))),
            _ => out.extend(line.chunks_exact(2).map(|c| f16_to_f32(u16::from_le_bytes([c[0], c[1]])))),
        }
    }
    out
}

fn sd_box(p: [f32; 2], b: [f32; 2], r0: f32) -> f32 {
    let r = r0.min(b[0]).min(b[1]);
    let q = [p[0].abs() - b[0] + r, p[1].abs() - b[1] + r];
    (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt() + q[0].max(q[1]).min(0.0) - r
}

/// CPU 上的同一套格式（surface.wgsl），状态每遍之后舍入成半精度
struct Reference {
    w: i32,
    h: i32,
    wet: Vec<bool>,
    /// 每格属于第几池（池号 + 1，0 是墙）与所在那块玻璃的半宽（格）
    pool: Vec<f32>,
    half: Vec<f32>,
    s: Vec<[f32; 4]>,
    toward_zero: bool,
}

impl Reference {
    fn new(w: i32, h: i32, cell: f32, shapes: &[Shape]) -> Self {
        let n = (w * h) as usize;
        let (mut pool, mut half) = (vec![0.0; n], vec![0.0; n]);
        for y in 0..h {
            for x in 0..w {
                let c = [(x as f32 + 0.5) * cell, (y as f32 + 0.5) * cell];
                // 后给的那块占着重叠的地方
                if let Some(s) = shapes.iter().rev().find(|s| {
                    let [rx, ry, rw, rh] = s.rect;
                    sd_box([c[0] - rx - rw * 0.5, c[1] - ry - rh * 0.5], [rw * 0.5, rh * 0.5], s.radius) <= -0.5 * cell
                }) {
                    let i = (y * w + x) as usize;
                    pool[i] = s.pool as f32 + 1.0;
                    half[i] = 0.5 * s.rect[2].min(s.rect[3]) / cell;
                }
            }
        }
        Self { w, h, wet: pool.iter().map(|&p| p > 0.5).collect(), pool, half, s: vec![[0.0; 4]; n], toward_zero: false }
    }

    fn inside(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.w && y < self.h
    }

    fn wet(&self, x: i32, y: i32) -> bool {
        self.inside(x, y) && self.wet[(y * self.w + x) as usize]
    }

    /// 两格之间通着水：都有水、是同一池
    fn joined(&self, (x, y): (i32, i32), (qx, qy): (i32, i32)) -> bool {
        self.wet(x, y) && self.wet(qx, qy) && self.pool[(y * self.w + x) as usize] == self.pool[(qy * self.w + qx) as usize]
    }

    /// 两格之间那个面上的速度这一步留下多少（窄处的拖拽）
    fn keep(&self, (x, y): (i32, i32), (qx, qy): (i32, i32), dt: f32, drag: f32) -> f32 {
        let r = self.half[(y * self.w + x) as usize].min(self.half[(qy * self.w + qx) as usize]).max(0.5);
        1.0 / (1.0 + dt * drag / (r * r * r))
    }

    fn st(&self, x: i32, y: i32) -> [f32; 4] {
        self.s[(y.clamp(0, self.h - 1) * self.w + x.clamp(0, self.w - 1)) as usize]
    }

    /// 面 (p, p + dir) 上 f 的差，横向按 1/12 掺进两侧平行的面（同 surface.wgsl 的 grad_h）
    fn grad(&self, f: &dyn Fn(i32, i32) -> f32, (x, y): (i32, i32), (dx, dy): (i32, i32)) -> f32 {
        let (tx, ty) = (dy, dx);
        let d0 = f(x + dx, y + dy) - f(x, y);
        let side = |sx: i32, sy: i32| self.joined((x, y), (x + sx, y + sy)) && self.joined((x, y), (x + dx + sx, y + dy + sy));
        let dp = if side(tx, ty) { f(x + dx + tx, y + dy + ty) - f(x + tx, y + ty) } else { d0 };
        let dm = if side(-tx, -ty) { f(x + dx - tx, y + dy - ty) - f(x - tx, y - ty) } else { d0 };
        (10.0 * d0 + dp + dm) / 12.0
    }

    /// 各格的 L h：四个面上的 grad 的散度，池壁上通量为 0（同 fs_lap）
    fn laplacian(&self) -> Vec<f32> {
        let h = |x: i32, y: i32| self.st(x, y)[0];
        let mut out = vec![0.0; self.s.len()];
        for y in 0..self.h {
            for x in 0..self.w {
                if !self.wet(x, y) {
                    continue;
                }
                let mut l = 0.0;
                if self.joined((x, y), (x + 1, y)) {
                    l += self.grad(&h, (x, y), (1, 0));
                }
                if self.joined((x, y), (x - 1, y)) {
                    l -= self.grad(&h, (x - 1, y), (1, 0));
                }
                if self.joined((x, y), (x, y + 1)) {
                    l += self.grad(&h, (x, y), (0, 1));
                }
                if self.joined((x, y), (x, y - 1)) {
                    l -= self.grad(&h, (x, y - 1), (0, 1));
                }
                out[(y * self.w + x) as usize] = l;
            }
        }
        out
    }

    /// 面上速度的九点拉普拉斯（同 lap_uv）
    fn lap_uv(&self, x: i32, y: i32, ch: usize) -> f32 {
        let s = |dx: i32, dy: i32| self.st(x + dx, y + dy)[ch];
        (4.0 * (s(1, 0) + s(-1, 0) + s(0, 1) + s(0, -1)) + s(1, 1) + s(-1, 1) + s(1, -1) + s(-1, -1) - 20.0 * s(0, 0)) / 6.0
    }

    /// 一个子步。k = [c², σ, γ, ν, 窄处的拖拽]；splats 为 (x, y, 半径, 深度, 推的速度 x, y, 落在第几池)，单位是格，池号 + 1
    fn substep(&mut self, dt: f32, k: [f32; 5], splats: &[[f32; 7]]) {
        let [c2, sigma, damp, visc, drag] = k;
        let lk = c2 * silky_fluid::dispersion_kappa(c2, dt) + sigma;
        let lap = self.laplacian();
        let (w, hh) = (self.w, self.h);
        let l = |x: i32, y: i32| lap[(y.clamp(0, hh - 1) * w + x.clamp(0, w - 1)) as usize];
        let h = |x: i32, y: i32| self.st(x, y)[0];
        let w8 = |sp: &[f32; 7], p: [f32; 2]| {
            let d = [p[0] - sp[0], p[1] - sp[1]];
            (-(d[0] * d[0] + d[1] * d[1]) / (sp[2] * sp[2]).max(1e-4)).exp()
        };
        let mut next = self.s.clone();
        for y in 0..self.h {
            for x in 0..self.w {
                let i = (y * self.w + x) as usize;
                if !self.wet(x, y) {
                    next[i] = [0.0; 4];
                    continue;
                }
                let c = self.st(x, y);
                let mut u = 0.0;
                if self.joined((x, y), (x + 1, y)) {
                    let a = -c2 * self.grad(&h, (x, y), (1, 0)) + lk * self.grad(&l, (x, y), (1, 0)) - damp * c[1] + visc * self.lap_uv(x, y, 1);
                    u = (c[1] + dt * a) * self.keep((x, y), (x + 1, y), dt, drag);
                    for sp in splats.iter().filter(|sp| sp[6] == self.pool[i]) {
                        u += sp[4] * w8(sp, [x as f32 + 1.0, y as f32 + 0.5]);
                    }
                }
                let mut v = 0.0;
                if self.joined((x, y), (x, y + 1)) {
                    let a = -c2 * self.grad(&h, (x, y), (0, 1)) + lk * self.grad(&l, (x, y), (0, 1)) - damp * c[2] + visc * self.lap_uv(x, y, 2);
                    v = (c[2] + dt * a) * self.keep((x, y), (x, y + 1), dt, drag);
                    for sp in splats.iter().filter(|sp| sp[6] == self.pool[i]) {
                        v += sp[5] * w8(sp, [x as f32 + 0.5, y as f32 + 1.0]);
                    }
                }
                let z = self.toward_zero;
                next[i] = [round_f16(c[0], z), round_f16(u, z), round_f16(v, z), self.pool[i]];
            }
        }
        self.s = next;
        let mut next = self.s.clone();
        for y in 0..self.h {
            for x in 0..self.w {
                let i = (y * self.w + x) as usize;
                if !self.wet(x, y) {
                    next[i] = [0.0; 4];
                    continue;
                }
                let c = self.st(x, y);
                let uw = if x > 0 { self.st(x - 1, y)[1] } else { 0.0 };
                let vu = if y > 0 { self.st(x, y - 1)[2] } else { 0.0 };
                let mut h = c[0] - dt * (c[1] - uw + c[2] - vu);
                for sp in splats.iter().filter(|sp| sp[6] == self.pool[i]) {
                    // 坑的体积为零：中间按下去，外面一圈两倍宽的隆起把水补回来
                    let at = [x as f32 + 0.5, y as f32 + 0.5];
                    let wide = [sp[0], sp[1], sp[2] * 2.0, 0.0, 0.0, 0.0, 0.0];
                    h -= sp[3] * (w8(sp, at) - 0.25 * w8(&wide, at));
                }
                next[i] = [round_f16(h, self.toward_zero), c[1], c[2], self.pool[i]];
            }
        }
        self.s = next;
    }
}

const VIEW: [u32; 2] = [320, 160];
const CELL: f32 = 4.0;

/// 一块大的、叠在它上面的一条窄的（自己一池，在上面那一层：底下那一层的浪从它底下穿过去）、旁边一块单独的
fn shapes() -> Vec<Shape> {
    vec![Shape::new([21.3, 17.7, 230.2, 101.1], 26.0), Shape::new([60.4, 38.2, 150.3, 22.6], 11.0).in_pool(1), Shape::new([262.6, 30.1, 41.2, 60.3], 9.0).in_pool(2)]
}

fn frame(device: &wgpu::Device, queue: &wgpu::Queue, s: &mut Surface, dt: f32) {
    let mut encoder = device.create_command_encoder(&Default::default());
    s.step(&mut encoder, dt);
    queue.submit([encoder.finish()]);
}

#[test]
fn surface_matches_the_cpu_reference() {
    let Some((device, queue)) = device() else { return };
    let mut s = Surface::new(&device, &queue);
    s.configure(VIEW, CELL, 1.0);
    let shapes = shapes();
    s.set_shapes(&shapes);
    let drop = Splat::Drop { at: [101.0, 63.0], radius: 14.0, depth: 6.0 };
    let push = Splat::Push { at: [181.0, 80.0], radius: 10.0, velocity: [900.0, -300.0] };
    s.splat(drop);
    s.splat(push);
    let (w, h) = ((VIEW[0] as f32 / CELL).ceil() as i32, (VIEW[1] as f32 / CELL).ceil() as i32);
    // 两种舍入各算一份，取对得上的那份
    // 参照只算底下那一层：叠在大块里的那一条不是池壁
    let base: Vec<Shape> = s.shapes().iter().filter(|s| !s.nested()).copied().collect();
    assert_eq!(base.len(), 2, "那一条叠在大块里");
    let mut refs = [Reference::new(w, h, CELL, &base), Reference { toward_zero: true, ..Reference::new(w, h, CELL, &base) }];
    let k = s.debug_coefficients();
    let max = s.max_substep();
    let dt = 1.0 / 60.0;
    let n = (dt / max).ceil().max(1.0) as usize;
    let sub = (dt / n as f32).min(max);
    // 两下都落在大的那块里（第 0 池）：坑紧挨着叠在上面的那一条，浪从那一条底下穿过去
    let splats = [[101.0 / CELL, 63.0 / CELL, 14.0 / CELL, 6.0 / CELL, 0.0, 0.0, 1.0], [181.0 / CELL, 80.0 / CELL, 10.0 / CELL, 0.0, 900.0 / CELL, -300.0 / CELL, 1.0]];
    for f in 0..40 {
        frame(&device, &queue, &mut s, dt);
        for r in &mut refs {
            for i in 0..n {
                r.substep(sub, k, if f == 0 && i == 0 { &splats } else { &[] });
            }
        }
    }
    let (state, mask) = s.debug_textures().expect("有网格");
    let mask = read(&device, &queue, mask);
    for (i, m) in mask.chunks_exact(4).enumerate() {
        let (pool, half) = (refs[0].pool[i], refs[0].half[i]);
        assert_eq!(m[2], pool, "池不一样：格 {}, {}", i as i32 % w, i as i32 / w);
        if pool > 0.0 {
            assert!((m[3] - half).abs() < 1e-4, "半宽不一样：格 {}, {}：{} 对 {half}", i as i32 % w, i as i32 / w, m[1]);
        }
    }
    let gpu = read(&device, &queue, state);
    let worst = refs
        .iter()
        .map(|r| {
            let peak = r.s.iter().map(|c| c[0].abs()).fold(0.0, f32::max);
            assert!(peak > 0.01, "40 帧之后水面应当还在动：{peak}");
            let mut worst = 0.0_f32;
            for (i, c) in r.s.iter().enumerate() {
                for ch in 0..3 {
                    let scale = if ch == 0 { peak } else { r.s.iter().map(|c| c[ch].abs()).fold(1e-3, f32::max) };
                    worst = worst.max((gpu[i * 4 + ch] - c[ch]).abs() / scale);
                }
            }
            worst
        })
        .fold(f32::MAX, f32::min);
    assert!(worst < 5e-3, "显卡与 CPU 的解差太多：相对误差 {worst}");
}

#[test]
fn walls_stay_dry_and_every_frame_rate_is_stable() {
    let Some((device, queue)) = device() else { return };
    // 参数拉到头：最快、最不黏、色散最大、窄处拖得最狠
    for params in [SurfaceParams::default(), SurfaceParams { speed: 1600.0, decay: 0.2, viscosity: 0.0, dispersion: 1.0, narrow: 400.0, trap: 1.0 }] {
        for dt in [1.0_f32 / 240.0, 1.0 / 144.0, 1.0 / 60.0, 1.0 / 20.0, 0.5] {
            let mut s = Surface::new(&device, &queue);
            s.set_params(params);
            s.configure(VIEW, CELL, 1.0);
            let shapes = shapes();
            s.set_shapes(&shapes);
            s.splat(Splat::Drop { at: [60.0, 60.0], radius: 6.0, depth: 8.0 });
            s.splat(Splat::Push { at: [200.0, 70.0], radius: 6.0, velocity: [4000.0, 0.0] });
            let frames = (1.0 / dt).ceil() as usize;
            for _ in 0..frames {
                frame(&device, &queue, &mut s, dt);
            }
            let (state, _) = s.debug_textures().expect("有网格");
            let gpu = read(&device, &queue, state);
            let base: Vec<Shape> = s.shapes().iter().filter(|s| !s.nested()).copied().collect();
            let r = Reference::new((VIEW[0] as f32 / CELL).ceil() as i32, (VIEW[1] as f32 / CELL).ceil() as i32, CELL, &base);
            for (i, &wet) in r.wet.iter().enumerate() {
                let c = &gpu[i * 4..i * 4 + 3];
                assert!(c.iter().all(|v| v.is_finite()), "{params:?} dt={dt}: 发散了");
                if !wet {
                    assert!(c.iter().all(|&v| v == 0.0), "{params:?} dt={dt}: 墙里有水 {c:?}");
                } else {
                    assert!(c[0].abs() < 8.0 / CELL * 1.5, "{params:?} dt={dt}: 浪比按下去的还高 {}", c[0]);
                }
            }
        }
    }
}

/// 浪从叠在大块里的那一条底下穿过去：底下那一层与没有那一条时一模一样；那一条里留下被它的边挡回来的涟漪
/// （挡回来的份数为 0 时一点不留），读水面的那张在那一条里是两层相加
#[test]
fn a_wave_passes_under_a_nested_strip_and_leaves_a_ripple_in_it() {
    let Some((device, queue)) = device() else { return };
    let panel = Shape::new([20.0, 20.0, 280.0, 130.0], 16.0);
    let strip = Shape::new([60.0, 50.0, 200.0, 48.0], 12.0).in_pool(1);
    let run = |shapes: &[Shape], trap: f32| {
        let mut s = Surface::new(&device, &queue);
        s.set_params(SurfaceParams { trap, ..SurfaceParams::default() });
        s.configure(VIEW, CELL, 1.0);
        s.set_shapes(shapes);
        assert_eq!(s.shapes().iter().filter(|s| s.nested()).count(), shapes.len() - 1);
        assert!(s.splat(Splat::Drop { at: [160.0, 125.0], radius: 10.0, depth: 6.0 }));
        for _ in 0..15 {
            frame(&device, &queue, &mut s, 1.0 / 60.0);
        }
        let (state, mask) = s.debug_textures().expect("有网格");
        let (base, mask) = (read(&device, &queue, state), read(&device, &queue, mask));
        let (top, show) = s.debug_layers().expect("有网格");
        (base, mask, read(&device, &queue, top), read(&device, &queue, show))
    };
    let (alone, ..) = run(&[panel], 0.5);
    let (base, mask, top, show) = run(&[panel, strip], 0.5);
    assert_eq!(base, alone, "底下那一层不管叠在上面的那一条");
    let peak = (0..base.len() / 4).map(|i| base[i * 4].abs()).fold(0.0, f32::max);
    assert!(peak > 0.01, "水面在动：{peak}");
    let in_strip = |i: usize| mask[i * 4] > 0.5;
    let n = base.len() / 4;
    let kept = (0..n).filter(|&i| in_strip(i)).map(|i| top[i * 4].abs()).fold(0.0, f32::max);
    assert!(kept > 0.05 * peak, "那一条里留下了涟漪：{kept} 对 {peak}");
    for i in 0..n {
        if in_strip(i) {
            assert!((show[i * 4] - (base[i * 4] + top[i * 4])).abs() < 2e-3 * peak.max(1.0), "格 {i}：读水面的那张是两层相加");
            assert_eq!(show[i * 4 + 3], 2.0, "池号取那一条的");
        } else {
            assert_eq!(top[i * 4], 0.0, "格 {i}：那一条外面没有它的水");
            assert_eq!(show[i * 4], base[i * 4]);
        }
    }
    let (_, _, none, _) = run(&[panel, strip], 0.0);
    assert!(none.chunks_exact(4).all(|c| c[0] == 0.0), "不挡的话那一条里什么也不留");
}

/// 挪动的玻璃从另一块上面划过去：那一块里的涟漪接着算，不跟着挪动的玻璃走（拖着设置按钮划过一条消息再挪开）
#[test]
fn a_glass_sliding_across_keeps_the_ripple_under_it_going() {
    let Some((device, queue)) = device() else { return };
    let mut s = Surface::new(&device, &queue);
    s.configure(VIEW, CELL, 1.0);
    let bubble = Shape::new([20.0, 20.0, 200.0, 100.0], 16.0);
    let button = |x: f32| Shape::new([x, 50.0, 32.0, 32.0], 8.0).in_pool(1);
    s.set_shapes(&[bubble, button(40.0)]);
    s.splat(Splat::Drop { at: [56.0, 66.0], radius: 10.0, depth: 6.0 });
    s.splat(Splat::Drop { at: [120.0, 66.0], radius: 10.0, depth: 6.0 });
    frame(&device, &queue, &mut s, 1.0 / 60.0);
    // 按钮一帧挪 30px，挪出气泡
    for k in 1..12 {
        let x = 40.0 + 30.0 * k as f32;
        s.set_shapes(&[bubble, button(x)]);
        s.carry(&[Mover::new(button(x).rect, [30.0, 0.0])]);
        frame(&device, &queue, &mut s, 1.0 / 60.0);
    }
    let (state, _) = s.debug_textures().expect("有网格");
    let before = read(&device, &queue, state);
    frame(&device, &queue, &mut s, 1.0 / 60.0);
    let (state, _) = s.debug_textures().expect("有网格");
    let after = read(&device, &queue, state);
    let w = (VIEW[0] as f32 / CELL).ceil() as usize;
    let at = |v: &[f32], x: usize, y: usize| v[(y * w + x) * 4];
    let changed = (8..28).flat_map(|y| (8..52).map(move |x| (x, y))).map(|(x, y)| (at(&after, x, y) - at(&before, x, y)).abs()).fold(0.0, f32::max);
    assert!(changed > 1e-4, "气泡里的涟漪还在动：{changed}");
}

/// 玻璃跟着页面挪了整两格：水原样跟过去，挪走后空出来的那条清零
#[test]
fn water_moves_with_its_glass() {
    let Some((device, queue)) = device() else { return };
    let mut s = Surface::new(&device, &queue);
    s.configure(VIEW, CELL, 1.0);
    let glass = Shape::new([20.0, 20.0, 160.0, 100.0], 10.0);
    s.set_shapes(&[glass]);
    s.splat(Splat::Drop { at: [100.0, 70.0], radius: 14.0, depth: 6.0 });
    for _ in 0..10 {
        frame(&device, &queue, &mut s, 1.0 / 60.0);
    }
    let (state, _) = s.debug_textures().expect("有网格");
    let before = read(&device, &queue, state);
    let moved = Shape::new([20.0, 28.0, 160.0, 100.0], 10.0);
    s.set_shapes(&[moved]);
    s.carry(&[Mover::new(moved.rect, [0.0, 8.0])]);
    assert!(s.active());
    frame(&device, &queue, &mut s, 0.0);
    let (state, _) = s.debug_textures().expect("有网格");
    let after = read(&device, &queue, state);
    let w = (VIEW[0] as f32 / CELL).ceil() as usize;
    let at = |v: &[f32], x: usize, y: usize| v[(y * w + x) * 4];
    let peak = (0..before.len() / 4).map(|i| before[i * 4].abs()).fold(0.0, f32::max);
    assert!(peak > 0.01, "水面在动：{peak}");
    // 玻璃里面（离边远一点，圆角那几格不算）：往下两格就是原来的水
    for y in 10..28 {
        for x in 10..40 {
            assert!((at(&after, x, y + 2) - at(&before, x, y)).abs() < 1e-3, "格 {x}, {y} 没跟着走：{} 对 {}", at(&after, x, y + 2), at(&before, x, y));
        }
    }
    // 挪走后空出来的上面两行清零
    for y in 5..7 {
        for x in 8..42 {
            assert_eq!(&after[(y * w + x) * 4..(y * w + x) * 4 + 3], &[0.0, 0.0, 0.0], "格 {x}, {y} 还留着水");
        }
    }
}

/// 消息框（先画）从抽屉（后画、盖在上面）底下滑走：抽屉里的水原样留着，既不跟着消息框走、也不被它清掉；
/// 消息框露在外面的那截照样带着自己的水走
#[test]
fn moving_glass_leaves_the_water_of_glass_above_it() {
    let Some((device, queue)) = device() else { return };
    let mut s = Surface::new(&device, &queue);
    s.configure(VIEW, CELL, 1.0);
    let bubble = |x: f32| Shape::new([x, 40.0, 200.0, 80.0], 12.0);
    let drawer = Shape::new([10.0, 10.0, 120.0, 180.0], 12.0).in_pool(1);
    s.set_shapes(&[bubble(60.0), drawer]);
    s.splat(Splat::Drop { at: [70.0, 80.0], radius: 14.0, depth: 6.0 });
    s.splat(Splat::Drop { at: [220.0, 80.0], radius: 14.0, depth: 6.0 });
    for _ in 0..8 {
        frame(&device, &queue, &mut s, 1.0 / 60.0);
    }
    let (state, _) = s.debug_textures().expect("有网格");
    let before = read(&device, &queue, state);
    // 消息框往左挪两格：它在抽屉底下的那截盖着，没有水
    s.set_shapes(&[bubble(52.0), drawer]);
    s.carry(&[Mover::new(bubble(52.0).rect, [-8.0, 0.0]).in_pools(0, 0)]);
    frame(&device, &queue, &mut s, 0.0);
    let (state, _) = s.debug_textures().expect("有网格");
    let after = read(&device, &queue, state);
    let w = (VIEW[0] as f32 / CELL).ceil() as usize;
    let at = |v: &[f32], x: usize, y: usize| v[(y * w + x) * 4];
    let peak = (12..28).flat_map(|y| (6..28).map(move |x| (x, y))).map(|(x, y)| at(&before, x, y).abs()).fold(0.0, f32::max);
    assert!(peak > 0.01, "抽屉里有涟漪：{peak}");
    // 抽屉里（离边两格以内的不看）、正好压在消息框挪动前后范围里的格子：一个零步只放进扰动，水还是原来的
    for y in 13..27 {
        for x in 17..28 {
            assert!((at(&after, x, y) - at(&before, x, y)).abs() < 1e-3, "抽屉的格 {x}, {y} 被滑过的消息框动了：{} 对 {}", at(&after, x, y), at(&before, x, y));
        }
    }
    // 露在外面的那截跟着走了两格
    for y in 13..27 {
        for x in 40..60 {
            assert!((at(&after, x - 2, y) - at(&before, x, y)).abs() < 1e-3, "消息框的格 {x}, {y} 没跟着走");
        }
    }
}

#[test]
fn the_surface_calms_down_and_stops() {
    let Some((device, queue)) = device() else { return };
    let mut s = Surface::new(&device, &queue);
    s.configure(VIEW, CELL, 1.0);
    s.set_shapes(&shapes());
    assert!(!s.active() && s.readout().is_none(), "没扰动过就不算");
    s.splat(Splat::Drop { at: [500.0, 500.0], radius: 10.0, depth: 6.0 });
    assert!(!s.active(), "落在玻璃外面的扰动不算");
    s.splat(Splat::Drop { at: [101.0, 63.0], radius: 14.0, depth: 6.0 });
    assert!(s.active());
    let budget = s.settles_in();
    assert!(budget > 0.5 && budget < 5.0, "平下来要 {budget} 秒");
    let mut t = 0.0;
    while s.active() {
        frame(&device, &queue, &mut s, 1.0 / 60.0);
        t += 1.0 / 60.0;
        assert!(t < budget + 0.1, "推算 {budget} 秒平下来，过了 {t} 秒还在动");
    }
    assert!(s.readout().is_none());
    // 停下以后真的平了：剩下的斜率比开始时（深度 / 半径）小两个数量级。坑的体积为零，整块水面也没有降下去
    let (state, mask) = s.debug_textures().expect("有网格");
    let h = read(&device, &queue, state);
    // 底下那一层的池号：四个通道里的第三个
    let wet: Vec<f32> = read(&device, &queue, mask).chunks_exact(4).map(|m| m[2]).collect();
    let w = (VIEW[0] as f32 / CELL).ceil() as usize;
    let mut slope = 0.0_f32;
    let mut level = 0.0_f32;
    for i in 0..wet.len() {
        if wet[i] > 0.5 {
            level = level.max(h[i * 4].abs());
            // 不同的两池之间隔着池壁，水面不必连着
            if i + 1 < wet.len() && wet[i + 1] == wet[i] && (i + 1) % w != 0 {
                slope = slope.max((h[(i + 1) * 4] - h[i * 4]).abs());
            }
        }
    }
    assert!(slope < 6.0 / 14.0 * 0.01, "停下时还剩斜率 {slope}");
    assert!(level < 0.05, "水面整体偏了 {level} 格");
}

#[test]
fn ink_is_divergence_free_and_stays_in_its_box() {
    let Some((device, queue)) = device() else { return };
    let mut ink = Ink::new(&device, &queue);
    ink.set_params(InkParams { iterations: 60, ..InkParams::default() });
    let (bw, bh, radius, cell) = (300.0, 80.0, 24.0, 4.0);
    ink.reset([bw, bh], radius, cell);
    ink.splat(InkSplat { at: [150.0, 40.0], radius: 14.0, color: [0.2, 0.4, 0.8, 0.9], burst: 600.0, velocity: [0.0, 0.0] });
    for _ in 0..20 {
        let mut encoder = device.create_command_encoder(&Default::default());
        ink.step(&mut encoder, 1.0 / 60.0);
        queue.submit([encoder.finish()]);
    }
    assert!(ink.active());
    let (textures, flipped) = ink.debug_textures().expect("有网格");
    let (w, h) = (textures[0].width() as usize, textures[0].height() as usize);
    let vel = read(&device, &queue, textures[usize::from(flipped)]);
    let dye = read(&device, &queue, textures[2 + usize::from(flipped)]);
    let wet = |x: i64, y: i64| -> bool {
        x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && sd_box([(x as f32 - 0.5) - bw / cell * 0.5, (y as f32 - 0.5) - bh / cell * 0.5], [bw / cell * 0.5, bh / cell * 0.5], radius / cell) < 0.0
    };
    // 网格比容器四周各多一格（容器的中心在 半宽 + 1 格处）。交错网格：纹素 (x, y) 存右边面上的 u 与下边面上的 v，网格外面的面为 0
    let face = |x: i64, y: i64, c: usize| if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h { vel[(y as usize * w + x as usize) * 4 + c] } else { 0.0 };
    let (mut div, mut speed) = (0.0_f32, 0.0_f32);
    let mut ink_total = 0.0;
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            let i = (y as usize * w + x as usize) * 4;
            if !wet(x, y) {
                assert!(dye[i..i + 4].iter().all(|&d| d == 0.0), "墨出了容器：{x}, {y}");
                continue;
            }
            ink_total += dye[i + 3];
            speed = speed.max(face(x, y, 0).hypot(face(x, y, 1)));
            div = div.max((face(x, y, 0) - face(x - 1, y, 0) + face(x, y, 1) - face(x, y - 1, 1)).abs());
        }
    }
    assert!(speed > 1.0, "墨应当还在流动：{speed}");
    assert!(ink_total > 1.0, "墨不见了");
    // 交错网格上投影是精确的，剩下的只是雅可比迭代没收敛完的那一点
    assert!(div < 0.02 * speed, "投影之后散度 {div}，流速 {speed}");
    // 化淡到看不出来就停
    let mut t = 0.0;
    while ink.active() {
        let mut encoder = device.create_command_encoder(&Default::default());
        ink.step(&mut encoder, 1.0 / 30.0);
        queue.submit([encoder.finish()]);
        t += 1.0 / 30.0;
        assert!(t < 8.0, "墨一直不散");
    }
}

#[test]
fn open_ends_carry_the_ink_further_and_stay_divergence_free() {
    let Some((device, queue)) = device() else { return };
    let (bw, bh, radius, cell) = (600.0, 36.0, 16.0, 3.0);
    let mut reach = [0.0_f32; 2];
    for (k, open_ends) in [false, true].into_iter().enumerate() {
        let mut ink = Ink::new(&device, &queue);
        ink.set_params(InkParams { vorticity: 5.0, open_ends, source_gain: 2.0, iterations: 60, ..InkParams::default() });
        ink.reset([bw, bh], radius, cell);
        for f in 0..24 {
            let e = f as f32 / 18.0;
            if f < 18 {
                let color = if f == 0 { [0.2, 0.4, 0.8, 0.9] } else { [0.0; 4] };
                ink.splat(InkSplat { at: [300.0, 18.0], radius: 16.0, color, burst: 1500.0 * (1.0 - e).powi(2), velocity: [0.0, 0.0] });
            }
            let mut encoder = device.create_command_encoder(&Default::default());
            ink.step(&mut encoder, 1.0 / 60.0);
            queue.submit([encoder.finish()]);
        }
        let (textures, flipped) = ink.debug_textures().expect("有网格");
        let (w, h) = (textures[0].width() as usize, textures[0].height() as usize);
        let vel = read(&device, &queue, textures[usize::from(flipped)]);
        let dye = read(&device, &queue, textures[2 + usize::from(flipped)]);
        let wet = |x: i64, y: i64| -> bool {
            x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && sd_box([(x as f32 - 0.5) - bw / cell * 0.5, (y as f32 - 0.5) - bh / cell * 0.5], [bw / cell * 0.5, bh / cell * 0.5], radius / cell) < 0.0
        };
        let face = |x: i64, y: i64, c: usize| if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h { vel[(y as usize * w + x as usize) * 4 + c] } else { 0.0 };
        let (mut div, mut speed) = (0.0_f32, 0.0_f32);
        for y in 0..h as i64 {
            for x in 0..w as i64 {
                let i = (y as usize * w + x as usize) * 4;
                if !wet(x, y) {
                    assert!(dye[i..i + 4].iter().all(|&d| d == 0.0), "墨出了容器：{x}, {y}");
                    continue;
                }
                if dye[i + 3] > 0.02 {
                    reach[k] = reach[k].max((x as f32 + 0.5 - w as f32 * 0.5).abs());
                }
                speed = speed.max(face(x, y, 0).hypot(face(x, y, 1)));
                div = div.max((face(x, y, 0) - face(x - 1, y, 0) + face(x, y, 1) - face(x, y - 1, 1)).abs());
            }
        }
        // 落点的源已经停了：开口的那一面也算进散度，照样无散
        assert!(div < 0.02 * speed, "开口 {open_ends}：投影之后散度 {div}，流速 {speed}");
    }
    assert!(reach[1] > reach[0] * 1.2, "两头开口时墨应当走得更远：封闭 {} 格，开口 {} 格", reach[0], reach[1]);
}

/// 抽屉带着倾斜的水面从窗口外滑进来、边走边减速（每帧按惯性甩一下，同 app 的 gpu/fluid.rs kicks）：水面要是一整片平滑的斜坡。
/// 三处会在水面上留下一道道竖着的坎：挪水时插值掺进墙里的 0、窗口外滑进来的水读成 0、窗口边按墙截住流量
#[test]
fn a_sloshing_pool_sliding_in_from_outside_stays_smooth() {
    let Some((device, queue)) = device() else { return };
    let view = [800u32, 400u32];
    let mut s = Surface::new(&device, &queue);
    s.configure(view, CELL, 1.0);
    // 抽屉一池，上面叠着一块列表（自己一池）
    let glass = |x: f32| vec![Shape::new([x, 10.0, 400.0, 380.0], 20.0), Shape::new([x + 24.0, 120.0, 352.0, 220.0], 12.0).in_pool(1)];
    let (mut x, mut v, dt) = (-200.0_f32, 2400.0_f32, 1.0 / 60.0);
    s.set_shapes(&glass(x));
    let (w, h) = ((view[0] as f32 / CELL) as usize, (view[1] as f32 / CELL) as usize);
    let mut worst = 0.0_f32;
    for f in 0..12 {
        let shift = v * dt;
        x += shift;
        let shapes = glass(x);
        s.set_shapes(&shapes);
        s.carry(&shapes.iter().map(|g| Mover::new(g.rect, [shift, 0.0])).collect::<Vec<_>>());
        let next = v * 0.8;
        for g in &shapes {
            let [gx, gy, gw, _] = g.rect;
            s.splat(Splat::Kick { at: [gx + gw * 0.5, gy + 30.0], pool: g.pool, velocity: [(0.375 * (v - next)).min(210.0), 0.0] });
        }
        v = next;
        frame(&device, &queue, &mut s, dt);
        if f < 2 {
            continue;
        }
        let (state, _) = s.debug_textures().expect("有网格");
        let g = read(&device, &queue, state);
        // 同一池里横向的二阶差分（离池壁三格以内的不算），相对整片的浪高
        let peak = (0..w * h).map(|i| g[i * 4].abs()).fold(1e-6, f32::max);
        let (mut rough, mut n) = (0.0, 0.0);
        for y in 0..h {
            for c in 3..w - 3 {
                let at = |dx: i32| &g[(y * w + (c as i32 + dx) as usize) * 4..][..4];
                if (-3..=3).all(|d| at(d)[3] > 0.5 && at(d)[3] == at(0)[3]) {
                    rough += (at(-1)[0] - 2.0 * at(0)[0] + at(1)[0]).abs();
                    n += 1.0;
                }
            }
        }
        worst = worst.max(rough / n / peak);
    }
    // 这台（RTX 2060）上：三处都修好 0.013；窗口边按墙截住 0.017；挪水的两处不修 0.057；都不修 0.084
    assert!(worst < 0.015, "水面上有一道道坎：二阶差分 / 浪高 = {worst}");
}

/// 一圈涟漪往各个方向一样快：一大池水中间按一下，0.3 秒后同一半径上各个方向的高度与这一圈的平均差不到峰值的 0.5%
/// （现在 0.29%，大半是这里双线性取样与半精度的底噪）。五点差分下对角线上的细浪跑得快，一圈成了圆角方形：同样的量 1.19%
#[test]
fn a_ripple_ring_stays_round() {
    let Some((device, queue)) = device() else { return };
    let mut s = Surface::new(&device, &queue);
    let side = 1280.0;
    s.configure([side as u32; 2], CELL, 1.0);
    s.set_shapes(&[Shape::new([0.0, 0.0, side, side], 0.0)]);
    s.splat(Splat::Drop { at: [side * 0.5, side * 0.5], radius: 15.0, depth: 5.0 });
    for _ in 0..43 {
        frame(&device, &queue, &mut s, 1.0 / 144.0);
    }
    let (state, _) = s.debug_textures().expect("有网格");
    let n = (side / CELL) as usize;
    let h: Vec<f32> = read(&device, &queue, state).chunks_exact(4).map(|c| c[0]).collect();
    // 格子中心在 i + 0.5，双线性
    let at = |x: f32, y: f32| {
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (ix, iy) = (fx.floor() as usize, fy.floor() as usize);
        let (ax, ay) = (fx - ix as f32, fy - iy as f32);
        let g = |i: usize, j: usize| h[j * n + i];
        (g(ix, iy) * (1.0 - ax) + g(ix + 1, iy) * ax) * (1.0 - ay) + (g(ix, iy + 1) * (1.0 - ax) + g(ix + 1, iy + 1) * ax) * ay
    };
    let c = n as f32 * 0.5;
    let peak = h.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let (mut dev2, mut count) = (0.0f64, 0.0f64);
    for ri in 8..120 {
        let r = ri as f32 * 0.5;
        let ring: Vec<f32> = (0..72).map(|a| {
            let t = a as f32 * std::f32::consts::TAU / 72.0;
            at(c + r * t.cos(), c + r * t.sin())
        }).collect();
        let mean = ring.iter().sum::<f32>() / ring.len() as f32;
        for v in ring {
            dev2 += f64::from((v - mean) * (v - mean));
            count += 1.0;
        }
    }
    let aniso = (dev2 / count).sqrt() as f32 / peak;
    assert!(peak > 0.01, "水面应当还在动：{peak}");
    assert!(aniso < 0.005, "涟漪不圆：同一半径上的起伏是峰值的 {aniso}");
}
