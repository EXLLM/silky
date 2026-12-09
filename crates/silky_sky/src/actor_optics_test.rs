//! 人物光照的 GPU 回读：同一张薄片缩放、裁切、转灯后与全量求解比较。

use super::*;
use crate::{OpticsMask, Scene, SkyInput};

fn gpu(features: wgpu::Features) -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("没有 Vulkan 适配器，跳过人物光照回读");
        return None;
    };
    if !features.is_empty() {
        eprintln!("计时设备 {}", adapter.get_info().name);
    }
    if !adapter.features().contains(features) {
        eprintln!("适配器不支持指定的 GPU 计时功能");
        return None;
    }
    let descriptor = wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
    Some((Arc::new(device), Arc::new(queue)))
}

pub(super) fn read(device: &wgpu::Device, queue: &wgpu::Queue, view: &wgpu::TextureView) -> Vec<[u16; 4]> {
    let size = view.texture().size();
    let row = (size.width * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * size.height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        view.texture().as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([enc.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = buffer.slice(..).get_mapped_range().unwrap();
    bytes
        .chunks_exact(row as usize)
        .flat_map(|r| bytemuck::cast_slice(&r[..size.width as usize * 8]).iter().copied())
        .collect()
}

struct Sheet {
    color: wgpu::TextureView,
    layers: wgpu::TextureView,
}

fn sheet(device: &wgpu::Device, queue: &wgpu::Queue, height: u32) -> Sheet {
    sheet_with(device, queue, height, 96..104)
}

/// 同 sheet，脊占来源的 ridge 这几列
fn sheet_with(device: &wgpu::Device, queue: &wgpu::Queue, height: u32, ridge: std::ops::Range<u32>) -> Sheet {
    let w = 128;
    let view = field_texture(device, "sheet", [w, height], HDR);
    // 平面上垫一条脊，使转灯能改变投影、环境遮蔽也有非零的结构。厚度均为来源的 6 像素。
    let data: Vec<u16> = (0..w * height)
        .flat_map(|i| {
            let top = if ridge.contains(&(i % w)) { 24.0 } else { 4.0 };
            [top, 0.0, 0.0, 6.0].map(crate::relight::half)
        })
        .collect();
    let color = field_texture(device, "sheet_color", [w, height], HDR);
    let white = vec![crate::relight::half(1.0); (4 * w * height) as usize];
    for (texture, texels) in [(&color, white), (&view, data)] {
        queue.write_texture(
            texture.texture().as_image_copy(),
            bytemuck::cast_slice(&texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 8),
                rows_per_image: None,
            },
            texture.texture().size(),
        );
    }
    Sheet { color, layers: view }
}

fn paint(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    actor: &mut ActorLight,
    lighting: Lighting<'_>,
    src: &Sheet,
    display: [f32; 2],
    full_height: f32,
    redo: bool,
) {
    let mut enc = device.create_command_encoder(&Default::default());
    if redo {
        actor.update_layered_cropped(device, queue, &mut enc, &src.color, &src.layers, [1.0; 2], display, full_height);
    }
    let paint = ActorPaint {
        rect: [0.0, 0.0, display[0], display[1]],
        uv: [0.0, 0.0, 1.0, 1.0],
        viewport: [256.0; 2],
        opacity: 1.0,
        shade: 1.0,
        strength: 1.0,
        shadow: 1.0,
        keep: 1.0,
        eyes: [[0.0; 4]; EYES],
        eye_shine: 1.0,
    };
    actor.paint(device, queue, &mut enc, lighting, &src.color, None, None, 0, 0, &paint);
    queue.submit([enc.finish()]);
}

#[test]
fn light_only_update_matches_full_relief() {
    let _lock = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((device, queue)) = gpu(wgpu::Features::empty()) else { return };
    let mut lamp = Lamp::new(&device, &queue);
    let look = crate::RelightLook {
        azimuth: 0.0,
        elevation: 20.0,
        warmth: 0.0,
        strength: 1.0,
        shadow: 1.0,
    };
    lamp.set(&look, [256; 2]);
    let src = sheet(&device, &queue, 256);
    let mut actor = ActorLight::new(Lighting::Lamp(&lamp), &device, HDR);
    let capture = |a: &ActorLight| {
        let s = a.shape.as_ref().unwrap();
        (read(&device, &queue, &s.relief), read(&device, &queue, &s.bent))
    };
    paint(&device, &queue, &mut actor, Lighting::Lamp(&lamp), &src, [256.0, 512.0], 512.0, true);
    let (first, bent) = capture(&actor);
    lamp.set(&crate::RelightLook { azimuth: 180.0, ..look }, [256; 2]);
    paint(&device, &queue, &mut actor, Lighting::Lamp(&lamp), &src, [256.0, 512.0], 512.0, false);
    let (cached, cached_bent) = capture(&actor);
    assert!(first.iter().zip(&cached).any(|(a, b)| a[0] != b[0]));
    assert!(first.iter().zip(&cached).all(|(a, b)| a[2..] == b[2..]));
    assert_eq!(bent, cached_bent);
    paint(&device, &queue, &mut actor, Lighting::Lamp(&lamp), &src, [256.0, 512.0], 512.0, true);
    assert_eq!(capture(&actor), (cached, cached_bent));
}

#[test]
fn optical_length_uses_the_full_actor_height_at_three_scales() {
    let _lock = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((device, queue)) = gpu(wgpu::Features::empty()) else { return };
    let mut sky = Sky::new(&device, &queue);
    let mut enc = device.create_command_encoder(&Default::default());
    sky.update(
        &mut enc,
        &SkyInput {
            scene: Scene::Clear,
            width: 128,
            height: 128,
            time: 40.0,
            speed: 1.0,
            detail: 1.0,
            optics: OpticsMask::default(),
        },
    );
    queue.submit([enc.finish()]);
    let light = Lighting::Sky(&sky);
    let mut actor = ActorLight::new(light, &device, HDR);
    let src = sheet(&device, &queue, 256);
    let cropped = sheet(&device, &queue, 128);
    let mut values = Vec::new();
    let mut legacy = Vec::new();
    let center_transmission = |a: &ActorLight| {
        let s = a.shape.as_ref().unwrap();
        let center = (s.size[1] / 2 * s.size[0] + s.size[0] / 2) as usize;
        half::f16::from_bits(read(&device, &queue, &s.relief)[center][1]).to_f32()
    };
    // 最后一组是舞台上调色时的尺寸：显示框连留边 1.12 倍人物高，形体图高 256 格
    for (src, w, h, full_height) in [
        (&src, 128., 256., 256.),
        (&src, 256., 512., 512.),
        (&src, 512., 1024., 1024.),
        (&cropped, 256., 256., 512.),
        (&src, 512., 1024., 1024. / 1.12),
    ] {
        paint(&device, &queue, &mut actor, light, src, [w, h], full_height, true);
        values.push(center_transmission(&actor));
        // 对照组：令一格恒为身高的 1.12/256（REF_CELLS），正好还原旧的 exp(-0.22 * 格数光程)。
        let size = actor.shape.as_ref().unwrap().size;
        let cell = 0.5 * (w / size[0] as f32 + h / size[1] as f32);
        paint(&device, &queue, &mut actor, light, src, [w, h], 256.0 / 1.12 * cell, true);
        legacy.push(center_transmission(&actor));
    }
    eprintln!("薄片中央线性透射（256/512/1024 px、512 px 裁半、舞台标定）旧 {legacy:?}，新 {values:?}");
    assert!(values.iter().all(|v| (0.01..0.95).contains(v)));
    assert!(values[..4].iter().all(|v| (v - values[2]).abs() < 0.05), "{values:?}");
    assert!(legacy[0] - legacy[2] > 0.25, "{legacy:?}");
    assert_eq!(values[4], legacy[4], "调色时的尺寸上与原来一样");
    assert_eq!(values[1], values[3]);
    let key = light.relief_key();
    sky.light_radius *= 2.0;
    let other = Lighting::Sky(&sky).relief_key();
    assert_eq!(key[..3], other[..3]);
    assert_ne!(key[3], other[3]);
}

/// 环境遮蔽、身体下方遮挡的范围按人物身高算：同一张带脊的薄片在三种尺寸、裁掉一半时，离脊同样远（按人物高）的一点遮蔽一样。
/// 原来按格写死（最远 19.5 格），256 像素高时够得着 0.3 个人物高，1024 像素高时只有 0.08 个
#[test]
fn occlusion_reach_uses_the_full_actor_height() {
    let _lock = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((device, queue)) = gpu(wgpu::Features::empty()) else { return };
    let mut lamp = Lamp::new(&device, &queue);
    lamp.set(&crate::RelightLook { azimuth: 0.0, elevation: 20.0, warmth: 0.0, strength: 1.0, shadow: 1.0 }, [256; 2]);
    let light = Lighting::Lamp(&lamp);
    let mut actor = ActorLight::new(light, &device, HDR);
    // 一堵宽墙（来源的 88..128 列，共 128 列，宽是半个人物高）：环境遮蔽每个方向只取五个点，窄的脊会落在两点之间。
    // 离墙 0.1 个宽（0.05 人物高，够得着）与 0.28 个宽（0.14 人物高，够不着）
    let src = sheet_with(&device, &queue, 256, 88..128);
    let cropped = sheet_with(&device, &queue, 128, 88..128);
    let ao_at = |a: &ActorLight, fx: f32| {
        let s = a.shape.as_ref().unwrap();
        let (x, y) = ((fx * s.size[0] as f32) as u32, s.size[1] / 2);
        half::f16::from_bits(read(&device, &queue, &s.relief)[(y * s.size[0] + x) as usize][2]).to_f32()
    };
    let mut near = Vec::new();
    let mut far = Vec::new();
    for (src, w, h, full_height) in [(&src, 128., 256., 256.), (&src, 256., 512., 512.), (&src, 512., 1024., 1024.), (&cropped, 256., 256., 512.)] {
        paint(&device, &queue, &mut actor, light, src, [w, h], full_height, true);
        near.push(ao_at(&actor, 0.586));
        far.push(ao_at(&actor, 0.406));
    }
    eprintln!("环境遮蔽（256/512/1024 px、512 px 裁半）离脊近 {near:?}，远 {far:?}");
    assert!(near.iter().all(|v| *v < 0.98), "够得着的地方要有遮蔽：{near:?}");
    assert!(near.iter().all(|v| (v - near[2]).abs() < 0.03), "{near:?}");
    assert!(far.iter().all(|v| *v > 0.99), "够不着的地方不该有遮蔽：{far:?}");
}

// 单独运行，避免其他测试干扰时间戳。比较同一片形体在同一光向下两条 relief 路径的 GPU 时间。
#[test]
#[ignore = "GPU 时间戳基准"]
fn rotating_light_gpu_time() {
    let _lock = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((device, queue)) = gpu(wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS) else {
        return;
    };
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count: 4,
    });
    let buf = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 32,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolve = buf(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
    let result = buf(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let mut lamp = Lamp::new(&device, &queue);
    let mut look = crate::RelightLook {
        azimuth: 0.0,
        elevation: 20.0,
        warmth: 0.0,
        strength: 1.0,
        shadow: 1.0,
    };
    lamp.set(&look, [256; 2]);
    let mut actor = ActorLight::new(Lighting::Lamp(&lamp), &device, HDR);
    let src = sheet(&device, &queue, 256);
    paint(&device, &queue, &mut actor, Lighting::Lamp(&lamp), &src, [256., 512.], 512., true);
    let s = actor.shape.as_ref().unwrap();
    let p = &actor.pipelines;
    let mut ms = [Vec::new(), Vec::new()];
    for frame in 0..120 {
        look.azimuth = (frame * 3) as f32;
        lamp.set(&look, [256; 2]);
        let mut enc = device.create_command_encoder(&Default::default());
        let groups = [(lamp.actor_group(), &[][..]), (&s.relief_group, &[][..])];
        // 交替调换先后顺序，两条路径经过相同的光向。
        for i in 0..2 {
            let path = (frame + i) % 2;
            enc.write_timestamp(&queries, 2 * i);
            if path == 0 {
                pass_to(&mut enc, &[&s.relief, &s.bent], &p.relief, &groups);
            } else {
                render_fields(&mut enc, &[&s.relief], &p.direct, &groups, wgpu::LoadOp::Load);
            }
            enc.write_timestamp(&queries, 2 * i + 1);
        }
        enc.resolve_query_set(&queries, 0..4, &resolve, 0);
        enc.copy_buffer_to_buffer(&resolve, 0, &result, 0, 32);
        queue.submit([enc.finish()]);
        result.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = result.slice(..).get_mapped_range().unwrap();
        let ticks: &[u64] = bytemuck::cast_slice(&bytes);
        if frame >= 20 {
            for (i, t) in ticks.chunks_exact(2).enumerate() {
                ms[(frame as usize + i) % 2].push(t[1].saturating_sub(t[0]) as f64 * f64::from(queue.get_timestamp_period()) / 1e6);
            }
        }
        drop(bytes);
        result.unmap();
    }
    for (label, mut times) in ["联合", "只写 RG"].into_iter().zip(ms) {
        times.sort_by(f64::total_cmp);
        eprintln!("{label} 64×128 格（100 帧）P50 {:.3} ms，P95 {:.3} ms", times[49], times[94]);
    }
}

/// 一只眼：平的灰色薄片（来源 128×256，显示 256×512），材质图上一块光滑的（in_gloss 给出哪些纹素），眼睛的圆心在正中、半径 radius 纹素。
/// 按灯 look 贴出来，返回显示上每个像素的亮度（行优先）
fn eye_shot(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, look: &crate::RelightLook, radius: f32, eye_shine: f32, in_gloss: impl Fn(f32, f32) -> bool) -> (Vec<f32>, [f32; 3]) {
    let (w, h) = (128u32, 256u32);
    let display = [256.0, 512.0];
    let mut lamp = Lamp::new(device, queue);
    lamp.set(look, [256, 512]);
    let upload = |t: &wgpu::TextureView, bytes: &[u8], texel: u32| {
        queue.write_texture(t.texture().as_image_copy(), bytes, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * texel), rows_per_image: None }, t.texture().size());
    };
    let color = field_texture(device, "eye_color", [w, h], HDR);
    let gray = [0.15, 0.15, 0.15, 1.0].map(crate::relight::half);
    upload(&color, bytemuck::cast_slice(&vec![gray; (w * h) as usize]), 8);
    let layers = field_texture(device, "eye_layers", [w, h], HDR);
    upload(&layers, bytemuck::cast_slice(&vec![[4.0, 0.0, 0.0, 6.0].map(crate::relight::half); (w * h) as usize]), 8);
    let material = field_texture(device, "eye_material", [w, h], wgpu::TextureFormat::Rgba8Unorm);
    let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.5);
    let texels: Vec<[u8; 4]> = (0..w * h).map(|i| if in_gloss((i % w) as f32 + 0.5 - cx, (i / w) as f32 + 0.5 - cy) { [0, 0, 255, 255] } else { [0, 0, 0, 255] }).collect();
    upload(&material, bytemuck::cast_slice(&texels), 4);
    let mut actor = ActorLight::new(Lighting::Lamp(&lamp), device, HDR);
    let mut enc = device.create_command_encoder(&Default::default());
    actor.update_layered_cropped(device, queue, &mut enc, &color, &layers, [1.0; 2], display, display[1]);
    let paint = ActorPaint {
        rect: [0.0, 0.0, display[0], display[1]],
        uv: [0.0, 0.0, 1.0, 1.0],
        viewport: display,
        opacity: 1.0,
        shade: 1.0,
        strength: 1.0,
        shadow: 1.0,
        keep: 1.0,
        eyes: eyes(&[[0.5, 0.5, radius / w as f32, radius / h as f32]]),
        eye_shine,
    };
    actor.paint(device, queue, &mut enc, Lighting::Lamp(&lamp), &color, None, Some(&material), 0, 0, &paint);
    let out = field_texture(device, "eye_out", [display[0] as u32, display[1] as u32], HDR);
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &out, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
            ..Default::default()
        });
        actor.draw(&mut pass, Lighting::Lamp(&lamp), 0);
    }
    queue.submit([enc.finish()]);
    let f = |b: u16| half::f16::from_bits(b).to_f32();
    let lum = read(device, queue, &out).iter().map(|p| 0.2126 * f(p[0]) + 0.7152 * f(p[1]) + 0.0722 * f(p[2])).collect();
    (lum, lamp.light())
}

/// 眼睛里最亮的一点（显示像素）、它比圆里的中位数亮多少、亮过一半的有几个像素。r 为圆的半径（显示像素）
fn catchlight(lum: &[f32], r: f32) -> ([f32; 2], f32, usize) {
    let (w, cx, cy) = (256usize, 128.0, 256.0);
    let inside: Vec<(usize, f32)> = lum.iter().copied().enumerate().filter(|&(i, _)| (((i % w) as f32 + 0.5 - cx).powi(2) + ((i / w) as f32 + 0.5 - cy).powi(2)) < (r * 0.95).powi(2)).collect();
    let mut sorted: Vec<f32> = inside.iter().map(|p| p.1).collect();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    let &(at, peak) = inside.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let half = inside.iter().filter(|p| p.1 - median > (peak - median) * 0.5).count();
    ([(at % w) as f32 + 0.5, (at / w) as f32 + 0.5], peak - median, half)
}

/// 角膜按球面反光：灯的高光落在法线等于半角向量的那一点（离圆心 sinθ / CORNEA_EDGE 个半径），随灯走；
/// 原来按光滑那一块的轮廓鼓起来，高光跟着轮廓的形状走、拉成条，半只眼映着身后的背景
#[test]
fn cornea_catchlight_sits_where_the_sphere_faces_the_half_vector() {
    let _lock = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((device, queue)) = gpu(wgpu::Features::empty()) else { return };
    let base = crate::RelightLook { azimuth: 0.0, elevation: 20.0, warmth: 0.0, strength: 1.0, shadow: 1.0 };
    let disc = |r: f32| move |x: f32, y: f32| x * x + y * y < r * r;
    let mut checked = 0;
    // 仰角是朝着看的人的那个角（l.z = sin），方位角在画面里转
    for (az, el) in [(20.0, 50.0), (-30.0, 45.0), (100.0, 60.0), (200.0, 40.0), (300.0, 55.0), (160.0, 20.0)] {
        let look = crate::RelightLook { azimuth: az, elevation: el, ..base };
        let (lum, l) = eye_shot(&device, &queue, &look, 12.0, 1.0, disc(12.0));
        // 视线在画面正中按 (0, 0, 1)；显示上一个纹素两个像素，圆的半径 24 像素
        let hv = [l[0], l[1], l[2] + 1.0];
        let n = (hv[0] * hv[0] + hv[1] * hv[1] + hv[2] * hv[2]).sqrt();
        let p = [hv[0] / n / 0.75, -hv[1] / n / 0.75];
        if l[2] < 0.2 || p[0].hypot(p[1]) > 0.8 {
            eprintln!("灯 {az}° {el}°：l = {l:?}，高光不在角膜上，不比");
            continue;
        }
        let want = [128.0 + p[0] * 24.0, 256.0 + p[1] * 24.0];
        let (at, contrast, area) = catchlight(&lum, 24.0);
        eprintln!("灯 {az}° {el}°：高光在 {at:?}，算的 {want:?}，亮 {contrast:.3}，过半的 {area} 像素");
        assert!((at[0] - want[0]).hypot(at[1] - want[1]) < 2.5, "高光的位置 {at:?}，该在 {want:?}");
        assert!(contrast > 0.1, "{contrast}");
        assert!(area >= 2, "高光不该只有一个像素（会闪）：{area}");
        checked += 1;
    }
    assert!(checked >= 5, "比过的灯太少：{checked}");

    // 光滑的那块被眼皮剪掉一边（左边三成），圆还是整个虹膜：高光不动
    let look = crate::RelightLook { azimuth: 20.0, elevation: 50.0, ..base };
    let (full, _) = eye_shot(&device, &queue, &look, 12.0, 1.0, disc(12.0));
    let (cut, _) = eye_shot(&device, &queue, &look, 12.0, 1.0, |x, y| x * x + y * y < 144.0 && x > -4.8);
    let (a, b) = (catchlight(&full, 24.0).0, catchlight(&cut, 24.0).0);
    assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 1.0, "剪掉一边后高光从 {a:?} 挪到 {b:?}");

    // 小眼睛（半径 6 像素）：高光照样不止一个像素；关掉眼睛里的反光后没有高光
    let (small, _) = eye_shot(&device, &queue, &look, 3.0, 1.0, disc(3.0));
    let (s_at, s_contrast, s_area) = catchlight(&small, 6.0);
    eprintln!("小眼睛：高光在 {s_at:?}，亮 {s_contrast:.3}，过半的 {s_area} 像素");
    assert!(s_area >= 2 && s_contrast > 0.05, "{s_area} {s_contrast}");
    // 关掉之后圆里只剩漫反射本身的起伏（几个百分点），没有高光
    let (_, on_contrast, _) = catchlight(&full, 24.0);
    let (off, _) = eye_shot(&device, &queue, &look, 12.0, 0.0, disc(12.0));
    let (_, off_contrast, _) = catchlight(&off, 24.0);
    assert!(off_contrast < on_contrast * 0.1, "关掉之后还有高光：{off_contrast}（开着 {on_contrast}）");
}
