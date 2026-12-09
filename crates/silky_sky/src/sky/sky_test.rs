//! 天空的测试。

use std::sync::Arc;

use crate::preset::Scene;

use super::*;

fn read_red(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<f32> {
    let size = texture.size();
    let row = (size.width * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("forest_test_readback"),
        size: u64::from(row) * u64::from(size.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
        size,
    );
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = read.slice(..).get_mapped_range().unwrap();
    data.chunks_exact(row as usize)
        .flat_map(|line| line[..size.width as usize * 8].chunks_exact(8))
        .map(|pixel| {
            let b = u16::from_le_bytes([pixel[0], pixel[1]]);
            let exp = i32::from((b >> 10) & 31);
            let frac = f32::from(b & 1023) / 1024.0;
            assert!(exp < 31 && b & 0x8000 == 0, "无效的颜色或可见率：{b:#06x}");
            if exp == 0 { frac * 2.0_f32.powi(-14) } else { (1.0 + frac) * 2.0_f32.powi(exp - 15) }
        })
        .collect()
}

#[test]
fn forest_keeps_history_through_detail_changes_and_missed_frames() {
    let _gpu = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    // 目前 wgpu 的 GL 后端不能编译森林已有的深度纹理 textureLoad。
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
        eprintln!("没有可用的显卡，跳过森林回归测试");
        return;
    };
    eprintln!("森林回归测试：{}", adapter.get_info().name);
    let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits, ..Default::default() })).expect("建不了设备");
    let (device, queue) = (Arc::new(device), Arc::new(queue));
    let mut sky = Sky::new(&device, &queue);
    let render = |sky: &mut Sky, input: &SkyInput| {
        let mut encoder = device.create_command_encoder(&Default::default());
        sky.update(&mut encoder, input);
        let submitted = queue.submit([encoder.finish()]);
        device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: Some(std::time::Duration::from_secs(30)) }).unwrap();
    };
    let mut input = SkyInput { scene: Scene::Clear, width: 256, height: 144, time: 40.0, speed: 1.0, detail: 1.0, optics: OpticsMask::default() };
    let read_scene = |sky: &Sky| read_red(&device, &queue, sky.output_texture().unwrap());
    render(&mut sky, &input);
    let clear = read_scene(&sky);
    let lighting = sky.actor_group().cloned();
    let clock = sky.clock();
    let (pending, rx) = std::sync::mpsc::channel();
    sky.forest = ForestSlot::Loading(rx);
    input.scene = Scene::Forest;
    render(&mut sky, &input);
    assert!(sky.ready_for(Scene::Clear) && !sky.ready_for(Scene::Forest));
    assert_eq!(read_scene(&sky), clear, "森林准备期间继续显示上一幕");
    assert_eq!(sky.actor_group(), lighting.as_ref());
    assert_eq!(sky.clock(), clock);
    drop(pending);
    sky.forest = ForestSlot::Idle;
    let start = std::time::Instant::now();
    while !sky.ready_for(input.scene) {
        render(&mut sky, &input);
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "森林准备超时");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for _ in 0..12 {
        render(&mut sky, &input);
    }
    let read_sun = |sky: &Sky| read_red(&device, &queue, &sky.sized.as_ref().unwrap().env.sun_map.texture);
    let before = read_scene(&sky);
    let sun_before = read_sun(&sky);

    input.detail = 0.65;
    render(&mut sky, &input);
    let resized = read_scene(&sky);
    assert_eq!(read_sun(&sky), sun_before, "人物受光按窗口的位置取样");
    render(&mut sky, &input);
    let next = read_scene(&sky);

    // 同一时刻、同样的分辨率，但先跳开再跳回来，得到没有历史时的画面。
    render(&mut sky, &SkyInput { time: input.time + 1.0, ..input });
    render(&mut sky, &input);
    let cold = read_scene(&sky);
    let delta = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.len() as f32;
    let warmed = delta(&before, &resized);
    let restarted = delta(&before, &cold);
    let following = delta(&resized, &next);
    eprintln!("换档首帧差异 {warmed:.5}，随后一帧 {following:.5}，清空历史 {restarted:.5}");
    assert!(warmed < restarted, "换档: {warmed}，重建历史: {restarted}");
    assert!(following < restarted, "换档后的下一帧应接上新历史");

    input.speed = 8.0;
    for _ in 0..8 {
        render(&mut sky, &input);
    }
    let before_miss = read_scene(&sky);
    // 实际相隔 75 ms，8 倍速时是 0.6 场景秒。
    input.time += input.speed * 0.075;
    render(&mut sky, &input);
    let after_miss = read_scene(&sky);
    render(&mut sky, &SkyInput { time: input.time + 5.0, ..input });
    render(&mut sky, &input);
    let after_seek = read_scene(&sky);
    let late = delta(&before_miss, &after_miss);
    let sought = delta(&before_miss, &after_seek);
    assert!(late < sought, "8 倍速掉帧: {late}，跳转后重建历史: {sought}");
}

/// Rgba16Float 的纹理整张读回来
fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<[f32; 4]> {
    let size = texture.size();
    let row = (size.width * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row) * u64::from(size.height), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(texture.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } }, size);
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = read.slice(..).get_mapped_range().unwrap();
    data.chunks_exact(row as usize)
        .flat_map(|line| line[..size.width as usize * 8].chunks_exact(8))
        .map(|p| std::array::from_fn(|c| half::f16::from_le_bytes([p[2 * c], p[2 * c + 1]]).to_f32()))
        .collect()
}

/// 偏振那一份合成：颜色与不算偏振时逐位一样；天空的偏振离太阳 90° 一带最强、太阳跟前很弱，
/// 方向垂直于视线与太阳所在的面（按相机在屏幕上量）
type V3 = [f32; 3];

fn dot3(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit3(a: V3) -> V3 {
    let l = dot3(a, a).sqrt();
    a.map(|v| v / l)
}

fn cross3(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// atmosphere.wgsl 的 sky_polarization 的一份 CPU 抄本（中性点离太阳、反日点 delta 弧度）：偏振方向与角度因子
fn berry(d: V3, s: V3, delta: f32) -> (V3, f32) {
    let t0 = [-s[1] * s[0], 1.0 - s[1] * s[1], -s[1] * s[2]];
    let t = unit3(t0);
    let (c, k) = (delta.cos(), delta.sin());
    let p = [[c * s[0] + k * t[0], c * s[1] + k * t[1], c * s[2] + k * t[2]], [c * s[0] - k * t[0], c * s[1] - k * t[1], c * s[2] - k * t[2]], [-c * s[0] + k * t[0], -c * s[1] + k * t[1], -c * s[2] + k * t[2]], [-c * s[0] - k * t[0], -c * s[1] - k * t[1], -c * s[2] - k * t[2]]];
    let len = |a: V3, b: V3| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    let amount = 0.25 * p.iter().map(|&q| len(d, q)).product::<f32>();
    let stereo = |v: V3| [v[0] / (1.0 + v[1]).max(1e-4), v[2] / (1.0 + v[1]).max(1e-4)];
    let cmul = |a: [f32; 2], b: [f32; 2]| [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]];
    let z = stereo(d);
    let sub = |a: [f32; 2], b: [f32; 2]| [a[0] - b[0], a[1] - b[1]];
    let w = p.iter().fold([1.0, 0.0], |w, &q| cmul(w, sub(z, stereo(q))));
    let ends = sub(stereo(s.map(|v| -v)), stereo(s));
    let chi = 0.5 * w[1].atan2(w[0]) - ends[1].atan2(ends[0]) + std::f32::consts::FRAC_PI_2;
    let dd = 1.0 + z[0] * z[0] + z[1] * z[1];
    let ex = unit3([dd - 2.0 * z[0] * z[0], -2.0 * z[0], -2.0 * z[0] * z[1]]);
    let ey = unit3([-2.0 * z[0] * z[1], -2.0 * z[1], dd - 2.0 * z[1] * z[1]]);
    (std::array::from_fn(|i| chi.cos() * ex[i] + chi.sin() * ey[i]), amount)
}

/// 两根轴（垂直于 d）之间差多少度（按 180° 一圈）
fn axis_gap(a: V3, b: V3) -> f32 {
    let c = (dot3(a, b) / (dot3(a, a) * dot3(b, b)).sqrt()).abs().min(1.0);
    c.acos().to_degrees()
}

/// 中性点不劈开（delta = 0）时 Berry 的式子就是瑞利单次散射：方向垂直于散射面，角度因子 1 − c²；
/// 劈开以后太阳上方 delta 处（Babinet 点）偏振为 0，绕它一圈偏振方向转半圈（指数 ½ 的奇点）
#[test]
fn berry_reduces_to_rayleigh_and_splits_the_neutral_points() {
    let mut seed = 7u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    };
    let mut worst = (0.0f32, 0.0f32);
    for _ in 0..2000 {
        let s = unit3([rnd(), rnd().abs() * 0.9 + 0.05, rnd()]);
        let d = unit3([rnd(), rnd().abs() + 0.02, rnd()]);
        let c = dot3(d, s);
        if c.abs() > 0.995 {
            continue;
        }
        let (axis, amount) = berry(d, s, 0.0);
        worst.0 = worst.0.max(axis_gap(axis, cross3(d, s)));
        worst.1 = worst.1.max((amount - (1.0 - c * c)).abs());
    }
    assert!(worst.0 < 0.05 && worst.1 < 1e-4, "方向差 {}°、角度因子差 {}", worst.0, worst.1);
    // 太阳仰角 30°：Babinet 点在太阳正上方 19°
    let s = unit3([0.0, 0.5, 0.866]);
    let delta = 0.33f32;
    let up = unit3([0.0, 1.0 - s[1] * s[1], -s[1] * s[2]]);
    let b = unit3(std::array::from_fn(|i| delta.cos() * s[i] + delta.sin() * up[i]));
    assert!(berry(b, s, delta).1 < 1e-5);
    // 绕 Babinet 点一小圈（半径 3°）：偏振方向在切平面里的角连续地累计，一圈转过 ±180°
    let side = unit3(cross3(b, up));
    let up_b = cross3(side, b);
    let ring = |a: f32| unit3(std::array::from_fn(|i| b[i] + 0.05 * (a.cos() * side[i] + a.sin() * up_b[i])));
    let mut total = 0.0f32;
    let mut last: Option<f32> = None;
    for k in 0..=360 {
        let d = ring((k as f32).to_radians());
        let (axis, _) = berry(d, s, delta);
        let ang = dot3(axis, up_b).atan2(dot3(axis, side));
        if let Some(l) = last {
            let mut step = ang - l;
            // 轴按 π 一圈
            step = (step + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::PI) - std::f32::consts::FRAC_PI_2;
            total += step;
        }
        last = Some(ang);
    }
    assert!((total.abs() - std::f32::consts::PI).abs() < 0.05, "一圈转过 {}°", total.to_degrees());
}

/// 开了偏振，天空的颜色逐位不变；偏振度离太阳 90° 一带最高、太阳跟前很低，落在中性点（Berry）附近几乎为 0；
/// 偏振方向处处与 berry 的式子一致
#[test]
fn polar_sky_keeps_colors_and_follows_berry() {
    let _gpu = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
        eprintln!("没有可用的显卡，跳过");
        return;
    };
    let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits, ..Default::default() })).expect("建不了设备");
    let (device, queue) = (Arc::new(device), Arc::new(queue));
    let input = SkyInput { scene: Scene::Clear, width: 256, height: 144, time: 40.0, speed: 1.0, detail: 1.0, optics: OpticsMask::default() };
    let run = |sky: &mut Sky| {
        for _ in 0..4 {
            let mut encoder = device.create_command_encoder(&Default::default());
            sky.update(&mut encoder, &input);
            queue.submit([encoder.finish()]);
        }
        read_rgba(&device, &queue, sky.output_texture().unwrap())
    };
    let mut plain = Sky::new(&device, &queue);
    let mut polar = Sky::new(&device, &queue);
    polar.set_polar(true);
    let a = run(&mut plain);
    let b = run(&mut polar);
    assert!(a == b, "开了偏振，颜色变了");
    assert!(plain.polar_view().is_none());
    let (_, target) = polar.polar_out.as_ref().expect("偏振那张");
    assert_eq!((target.texture.width(), target.texture.height()), (input.width, input.height));
    let pol = read_rgba(&device, &queue, &target.texture);

    let (u, _) = polar.fill(&input.scene.preset(), &input, input.width as f32 / input.height as f32);
    let v3 = |a: [f32; 4]| [a[0], a[1], a[2]];
    let (right, up, forward, light) = (v3(u.right), v3(u.up), v3(u.forward), v3(u.light_dir));
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let unit = |a: [f32; 3]| {
        let l = dot(a, a).sqrt();
        a.map(|v| v / l)
    };
    let less = |a: [f32; 3], k: f32, b: [f32; 3]| [a[0] - k * b[0], a[1] - k * b[1], a[2] - k * b[2]];
    assert!(light[1] > 0.05, "太阳在地平线上：{light:?}");
    let (mut near, mut side, mut checked, mut worst) = (0.0f32, 0.0f32, 0, 0.0f32);
    for y in 0..input.height {
        for x in 0..input.width {
            let n = [(x as f32 + 0.5) / input.width as f32 * 2.0 - 1.0, 1.0 - (y as f32 + 0.5) / input.height as f32 * 2.0];
            let k = [n[0] * u.right[3], n[1] * u.up[3] + u.lens[0]];
            let rd = unit(std::array::from_fn(|i| forward[i] + right[i] * k[0] + up[i] * k[1]));
            if rd[1] < 0.08 {
                continue;
            }
            let p = pol[(y * input.width + x) as usize];
            let deg = (p[0] * p[0] + p[1] * p[1]).sqrt();
            let angle = dot(rd, light).clamp(-1.0, 1.0).acos().to_degrees();
            if angle < 15.0 {
                near = near.max(deg);
            }
            if (80.0..100.0).contains(&angle) {
                side = side.max(deg);
            }
            if deg > 0.2 {
                // 预言的偏振方向（Berry 的中性点，见 berry）在屏幕上的角（从横轴往上量）
                let a = berry(rd, light, 0.33).0;
                let e1 = unit(less(right, dot(right, rd), rd));
                let up_p = less(up, dot(up, rd), rd);
                let e2 = unit(less(up_p, dot(up_p, e1), e1));
                let want = dot(a, e2).atan2(dot(a, e1));
                let got = 0.5 * p[1].atan2(p[0]);
                let mut d = (got - want).rem_euclid(std::f32::consts::PI);
                d = d.min(std::f32::consts::PI - d);
                worst = worst.max(d.to_degrees());
                checked += 1;
            }
        }
    }
    // 四个中性点（太阳上下、反日点上下 19°）各自 3° 以内：几乎不偏振
    let up_s = unit(less([0.0, 1.0, 0.0], light[1], light));
    let (c, k) = (0.33f32.cos(), 0.33f32.sin());
    let points: [V3; 4] = [1.0f32, -1.0].map(|side| [1.0f32, -1.0].map(|a| unit(std::array::from_fn(|i| side * c * light[i] + a * k * up_s[i])))).as_flattened().try_into().unwrap();
    let mut neutral = (0, 0.0f32);
    for y in 0..input.height {
        for x in 0..input.width {
            let n = [(x as f32 + 0.5) / input.width as f32 * 2.0 - 1.0, 1.0 - (y as f32 + 0.5) / input.height as f32 * 2.0];
            let k = [n[0] * u.right[3], n[1] * u.up[3] + u.lens[0]];
            let rd = unit(std::array::from_fn(|i| forward[i] + right[i] * k[0] + up[i] * k[1]));
            if rd[1] > 0.08 && points.iter().any(|&q| dot(rd, q).clamp(-1.0, 1.0).acos().to_degrees() < 3.0) {
                let p = pol[(y * input.width + x) as usize];
                neutral = (neutral.0 + 1, neutral.1.max((p[0] * p[0] + p[1] * p[1]).sqrt()));
            }
        }
    }
    eprintln!("偏振度：太阳跟前至多 {near:.3}，离太阳 90° 至多 {side:.3}，中性点 3° 以内至多 {:.3}（{} 个像素）；方向检查 {checked} 个像素，最大偏差 {worst:.2}°", neutral.1, neutral.0);
    assert!(neutral.0 > 50 && neutral.1 < 0.1 * side, "中性点附近 {}（{} 个像素）", neutral.1, neutral.0);
    assert!(side > 0.3 && side < 0.95, "90° 处的偏振度 {side}");
    assert!(near < 0.5 * side, "太阳跟前 {near}，90° 处 {side}");
    assert!(checked > 100 && worst < 3.0, "方向偏差 {worst}°（{checked} 个像素）");
}

/// 调试用：偏振那一份合成比原来的多花多少（整次更新的墙钟时间，1920×1080，等每次做完）
#[test]
#[ignore = "调试用"]
fn bench_polar_composite() {
    let _gpu = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else { return };
    let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits, ..Default::default() })).expect("建不了设备");
    let (device, queue) = (Arc::new(device), Arc::new(queue));
    let mut sky = Sky::new(&device, &queue);
    let mut input = SkyInput { scene: Scene::Sunset, width: 1920, height: 1080, time: 40.0, speed: 1.0, detail: 1.0, optics: OpticsMask::default() };
    let mut run = |sky: &mut Sky, polar: bool| {
        sky.set_polar(polar);
        let mut best = f64::MAX;
        for _ in 0..40 {
            input.time += 0.03;
            let t = std::time::Instant::now();
            let mut encoder = device.create_command_encoder(&Default::default());
            sky.update(&mut encoder, &input);
            let i = queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::Wait { submission_index: Some(i), timeout: None }).unwrap();
            best = best.min(t.elapsed().as_secs_f64() * 1e3);
        }
        best
    };
    for _ in 0..2 {
        let (plain, polar) = (run(&mut sky, false), run(&mut sky, true));
        eprintln!("一次更新（最快的一次）：原来 {plain:.2}ms，算偏振 {polar:.2}ms，多 {:.2}ms", polar - plain);
    }
}
