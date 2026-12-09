//! 换姿势时人物受光整条链路各段的 GPU 时间：真实模型逐帧演，Rig 只画颜色 / 连形体一起画、缩到形体格、自阴影全量、只更新直射。
//! SILKY_PROBE_MODELS 给一个 model3.json（冒号分隔时取第一个），没给时跳过。
//! cargo test -p silky_sky --release chain_gpu_time -- --ignored --nocapture

use super::*;
use std::path::Path;

const SEGMENTS: [&str; 8] = ["Rig 只画颜色", "Rig 颜色+形体", "缩到形体格+分层图", "自阴影全量", "只更新直射", "最终着色（每帧）", "Rig 颜色+形体 1/4 线分辨率", "Rig 颜色+材质（形体留着）"];
const STAGE_MARGIN: [f32; 4] = [0.15, 0.08, 0.15, 0.04];

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let options = wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() };
    let adapter = pollster::block_on(instance.request_adapter(&options)).ok()?;
    eprintln!("计时设备 {}", adapter.get_info().name);
    let features = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if !adapter.features().contains(features) {
        return None;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features: features, ..Default::default() })).ok()?;
    Some((Arc::new(device), Arc::new(queue)))
}

fn run(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, model: &Arc<silky_rig::Model>, actor_height: f32) {
    let [ml, mt, mr, mb] = STAGE_MARGIN;
    let (ih, iw) = (actor_height, actor_height * model.aspect());
    let display = [iw * (1.0 + ml + mr), ih * (1.0 + mt + mb)];
    let ss = 2.0;
    let (tw, th) = ((display[0] * ss) as u32, (display[1] * ss) as u32);
    let frame_box = [iw * ml * ss, ih * mt * ss, iw * ss, ih * ss];
    let rig = silky_rig::GpuRenderer::new(model.clone());
    let mut puppet = silky_rig::Puppet::new(model);
    let mut lamp = Lamp::new(device, queue);
    let mut look = crate::RelightLook { azimuth: 30.0, elevation: 25.0, warmth: 0.0, strength: 1.0, shadow: 1.0 };
    lamp.set(&look, [tw, th]);
    let mut actor = ActorLight::new(Lighting::Lamp(&lamp), device, HDR);
    let target = field_texture(device, "bench_target", [display[0] as u32, display[1] as u32], HDR);
    let n = SEGMENTS.len() as u32 * 2;
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: n });
    let bytes = u64::from(n) * 8;
    let resolve = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: bytes, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let result = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: bytes, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let mut ms: Vec<Vec<f64>> = vec![Vec::new(); SEGMENTS.len()];
    let mut cells = [0, 0];
    for frame in 0..140u64 {
        puppet.update_stage(model, 1.0 / 60.0);
        let pose = puppet.gpu_frame(model);
        look.azimuth = 30.0 + frame as f32;
        lamp.set(&look, [tw, th]);
        let mut enc = device.create_command_encoder(&Default::default());
        enc.write_timestamp(&queries, 0);
        rig.render_in(device, queue, &mut enc, 0, &pose, tw, th, frame_box);
        enc.write_timestamp(&queries, 1);
        enc.write_timestamp(&queries, 2);
        let r = rig.render_shaped_in(device, queue, &mut enc, 0, &pose, tw, th, frame_box).expect("画得出来");
        enc.write_timestamp(&queries, 3);
        enc.write_timestamp(&queries, 4);
        actor.update_layered_cropped(device, queue, &mut enc, &r.view, r.shape.as_ref().expect("有形体"), r.uv_max, display, actor_height);
        enc.write_timestamp(&queries, 5);
        let s = actor.shape.as_ref().unwrap();
        cells = s.size;
        let p = &actor.pipelines;
        let groups = [(lamp.actor_group(), &[][..]), (&s.relief_group, &[][..])];
        enc.write_timestamp(&queries, 6);
        pass_to(&mut enc, &[&s.relief, &s.bent], &p.relief, &groups);
        enc.write_timestamp(&queries, 7);
        enc.write_timestamp(&queries, 8);
        render_fields(&mut enc, &[&s.relief], &p.direct, &groups, wgpu::LoadOp::Load);
        enc.write_timestamp(&queries, 9);
        // 每帧都要的最后一步：按显示框整块着色贴出去
        let paint = ActorPaint { rect: [0.0, 0.0, display[0], display[1]], uv: [0.0, 0.0, r.uv_max[0], r.uv_max[1]], viewport: display, opacity: 1.0, shade: 1.0, strength: 1.0, shadow: 1.0, keep: 1.0, eyes: eyes(&r.eyes), eye_shine: 1.0 };
        actor.paint(device, queue, &mut enc, Lighting::Lamp(&lamp), &r.view, None, r.material.as_ref(), 0, frame, &paint);
        enc.write_timestamp(&queries, 10);
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &target, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            actor.draw(&mut pass, Lighting::Lamp(&lamp), 0);
        }
        enc.write_timestamp(&queries, 11);
        enc.write_timestamp(&queries, 12);
        rig.render_shaped_in(device, queue, &mut enc, 1, &pose, tw / 4, th / 4, frame_box.map(|v| v / 4.0));
        enc.write_timestamp(&queries, 13);
        enc.write_timestamp(&queries, 14);
        rig.render_material_in(device, queue, &mut enc, 0, &pose, tw, th, frame_box);
        enc.write_timestamp(&queries, 15);
        enc.resolve_query_set(&queries, 0..n, &resolve, 0);
        enc.copy_buffer_to_buffer(&resolve, 0, &result, 0, bytes);
        queue.submit([enc.finish()]);
        result.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = result.slice(..).get_mapped_range().unwrap();
        let ticks: &[u64] = bytemuck::cast_slice(&data);
        if frame >= 40 {
            for (i, t) in ticks.chunks_exact(2).enumerate() {
                ms[i].push(t[1].saturating_sub(t[0]) as f64 * f64::from(queue.get_timestamp_period()) / 1e6);
            }
        }
        drop(data);
        result.unmap();
    }
    eprintln!("人物高 {actor_height} px：离屏 {tw}×{th}，形体图 {}×{} 格", cells[0], cells[1]);
    for (label, mut t) in SEGMENTS.into_iter().zip(ms) {
        t.sort_by(f64::total_cmp);
        eprintln!("  {label:<12} P50 {:.3} ms  P95 {:.3} ms", t[t.len() / 2], t[t.len() * 95 / 100]);
    }
}

#[test]
#[ignore = "GPU 时间戳基准，需要模型文件"]
fn chain_gpu_time() {
    let _lock = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(path) = std::env::var("SILKY_PROBE_MODELS").ok().and_then(|l| l.split(':').next().map(str::to_owned)) else {
        eprintln!("没给 SILKY_PROBE_MODELS，跳过");
        return;
    };
    let Some((device, queue)) = device() else { return };
    let model = Arc::new(silky_rig::Model::load(Path::new(&path)).expect("读得进模型"));
    for h in [900.0, 450.0] {
        run(&device, &queue, &model, h);
    }
}

/// 同一个姿势的形体图、自阴影图、弯曲法线存成文件（半精度 RGBA，按行），改了画法之后与改之前逐格比较。
/// SILKY_DUMP 给目录、SILKY_DUMP_TAG 给这一次的名字
#[test]
#[ignore = "需要模型文件，手动跑"]
fn dump_relief() {
    let _lock = crate::GPU_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (Ok(list), Ok(dir), Ok(tag)) = (std::env::var("SILKY_PROBE_MODELS"), std::env::var("SILKY_DUMP"), std::env::var("SILKY_DUMP_TAG")) else {
        eprintln!("没给 SILKY_PROBE_MODELS / SILKY_DUMP / SILKY_DUMP_TAG，跳过");
        return;
    };
    let Some((device, queue)) = device() else { return };
    for (m, path) in list.split(':').filter(|s| !s.is_empty()).enumerate() {
        let model = Arc::new(silky_rig::Model::load(Path::new(path)).expect("读得进模型"));
        let [ml, mt, mr, mb] = STAGE_MARGIN;
        let actor_height = 900.0;
        let (ih, iw) = (actor_height, actor_height * model.aspect());
        let display = [iw * (1.0 + ml + mr), ih * (1.0 + mt + mb)];
        let (tw, th) = ((display[0] * 2.0) as u32, (display[1] * 2.0) as u32);
        let frame_box = [iw * ml * 2.0, ih * mt * 2.0, iw * 2.0, ih * 2.0];
        let rig = silky_rig::GpuRenderer::new(model.clone());
        let mut puppet = silky_rig::Puppet::new(&model);
        let frames: u32 = std::env::var("SILKY_DUMP_FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(120);
        for _ in 0..frames {
            puppet.update(&model, 1.0 / 60.0);
        }
        let pose = puppet.gpu_frame(&model);
        let mut lamp = Lamp::new(&device, &queue);
        lamp.set(&crate::RelightLook { azimuth: 40.0, elevation: 25.0, warmth: 0.0, strength: 1.0, shadow: 1.0 }, [tw, th]);
        let mut actor = ActorLight::new(Lighting::Lamp(&lamp), &device, HDR);
        let mut enc = device.create_command_encoder(&Default::default());
        let r = rig.render_shaped_in(&device, &queue, &mut enc, 0, &pose, tw, th, frame_box).expect("画得出来");
        actor.update_layered_cropped(&device, &queue, &mut enc, &r.view, r.shape.as_ref().expect("有形体"), r.uv_max, display, actor_height);
        let s = actor.shape.as_ref().unwrap();
        let groups = [(lamp.actor_group(), &[][..]), (&s.relief_group, &[][..])];
        pass_to(&mut enc, &[&s.relief, &s.bent], &actor.pipelines.relief, &groups);
        queue.submit([enc.finish()]);
        // 离屏画面与材质图（RGBA8）：材质图合进画颜色那一遍之后应当逐字节不变
        for (name, view) in [("color", &r.view), ("material", r.material.as_ref().expect("有材质图"))] {
            let size = view.texture().size();
            let row = (size.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * size.height), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(view.texture().as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } }, size);
            queue.submit([enc.finish()]);
            buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let bytes = buffer.slice(..).get_mapped_range().unwrap().to_vec();
            std::fs::write(format!("{dir}/{m}_{tag}_{name}_{}x{}.rgba8", size.width, size.height), bytes).unwrap();
        }
        for (name, view) in [("shape", &s.shape), ("thick", &s.thick), ("relief", &s.relief), ("bent", &s.bent)] {
            let texels = super::optics_tests::read(&device, &queue, view);
            let size = view.texture().size();
            let file = format!("{dir}/{m}_{tag}_{name}_{}x{}.bin", size.width, size.height);
            std::fs::write(&file, bytemuck::cast_slice(&texels)).unwrap();
        }
    }
}
