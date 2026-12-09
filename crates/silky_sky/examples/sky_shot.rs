//! 无窗口地把各个场景画成 PNG：`cargo run -p silky_sky --example sky_shot --release -- <输出目录> [宽] [高] [场景时间] [场景名] [立绘]`
//!
//! 立绘可以是 PNG，也可以是 2D Rig 的 model3.json / model.json：那样人物按网格的形体受光（与应用里一样），序列里每帧推进动作；
//! 按网格的名字分材质（头发、眼睛、皮肤），SKY_NO_MATERIAL=1 时不分，对照用。
//!
//! SKY_SERIES=帧数（要给立绘）：按 8 倍速连续画这么多帧，人物单独画在黑底上，统计人物平均颜色相邻两帧跳了多少（显示值 0..255），
//! 每帧的值写进 <场景>_series.csv。SKY_SERIES_REDO=1 时每帧重做形体（像 2D Rig 那样）

use std::path::Path;
use std::sync::Arc;

use silky_rig::{GpuRenderer, Model, Puppet};
use silky_sky::{ActorLight, ActorPaint, Lighting, PageInput, PageLight, Scene, Sky, SkyInput};

/// 人物：一张立绘，或一个 2D Rig 模型
enum Figure {
    Sprite(wgpu::TextureView),
    Rig { renderer: GpuRenderer, model: Arc<Model>, puppet: Puppet },
}

impl Figure {
    fn load(device: &wgpu::Device, queue: &wgpu::Queue, path: &str) -> Self {
        if path.ends_with(".json") {
            let model = Arc::new(Model::load(Path::new(path)).expect("读不了模型"));
            let mut puppet = Puppet::new(&model);
            puppet.update(&model, 0.0);
            // 先演一秒，站稳
            for _ in 0..60 {
                puppet.update(&model, 1.0 / 60.0);
            }
            return Self::Rig { renderer: GpuRenderer::new(model.clone()), model, puppet };
        }
        Self::Sprite(load_sprite(device, queue, path))
    }

    /// 这一帧的画面（预乘 alpha）、用到的那一块（uv）、2D Rig 的材质图与眼睛的圆；dt 秒推进动作，把形体交给 actor
    #[allow(clippy::too_many_arguments)]
    fn frame(&mut self, device: &Arc<wgpu::Device>, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, actor: &mut ActorLight, size: [f32; 2], dt: f32, redo: bool) -> (wgpu::TextureView, [f32; 2], Option<wgpu::TextureView>, [[f32; 4]; silky_sky::EYES]) {
        match self {
            Self::Sprite(view) => {
                if redo {
                    actor.update_shape(device, queue, encoder, view, [1.0, 1.0], size);
                }
                (view.clone(), [1.0, 1.0], None, [[0.0; 4]; silky_sky::EYES])
            }
            Self::Rig { renderer, model, puppet } => {
                puppet.update(model, dt);
                let frame = puppet.gpu_frame(model);
                let (w, h) = (size[0].round() as u32, size[1].round() as u32);
                // SKY_RIG_OLD=1：按原来的办法（整个轮廓充气、每帧一轮 V 循环），对照用
                let old = std::env::var("SKY_RIG_OLD").is_ok_and(|v| v == "1");
                let r = if old { renderer.render_in(device, queue, encoder, 0, &frame, w, h, [0.0, 0.0, w as f32, h as f32]) } else { renderer.render_shaped_in(device, queue, encoder, 0, &frame, w, h, [0.0, 0.0, w as f32, h as f32]) }.expect("画不出 2D Rig");
                match &r.shape {
                    Some(shape) => actor.update_layered(device, queue, encoder, &r.view, shape, r.uv_max, size),
                    None => actor.update_shape(device, queue, encoder, &r.view, r.uv_max, size),
                }
                let material = r.material.filter(|_| std::env::var_os("SKY_NO_MATERIAL").is_none());
                (r.view, r.uv_max, material, silky_sky::eyes(&r.eyes))
            }
        }
    }
}

fn device() -> (Arc<wgpu::Device>, Arc<wgpu::Queue>) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).expect("没有显卡");
    eprintln!("{:?}", adapter.get_info().name);
    // 显卡计时（有的话）：只量天空这一帧在显卡上花的时间，不受 CPU、别的程序和频率爬升的干扰
    let timing = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    let required_features = adapter.features() & timing;
    // 限制和应用一样（silky_flat 的 renderer：downlevel 的默认值，分辨率按显卡）：比如颜色附件最多四个，这里多了的话应用里建管线就出错
    let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features, required_limits, ..Default::default() })).expect("建不了设备");
    (Arc::new(device), Arc::new(queue))
}

fn save(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture, path: &Path) {
    let (w, h) = (texture.width(), texture.height());
    let row = (w * 8).next_multiple_of(256);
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
    let mut out = vec![0_u8; (w * h * 3) as usize];
    let half = |b: u16| -> f32 {
        let (s, e, m) = ((b >> 15) & 1, (b >> 10) & 31, b & 1023);
        let v = if e == 0 { f32::from(m) / 1024.0 * 2f32.powi(-14) } else { (1.0 + f32::from(m) / 1024.0) * 2f32.powi(i32::from(e) - 15) };
        if s == 1 { -v } else { v }
    };
    for y in 0..h as usize {
        for x in 0..w as usize {
            let p = &data[y * row as usize + x * 8..];
            for c in 0..3 {
                let v = half(u16::from_le_bytes([p[c * 2], p[c * 2 + 1]]));
                out[(y * w as usize + x) * 3 + c] = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
    }
    image::save_buffer(path, &out, w, h, image::ColorType::Rgb8).unwrap();
}

const WINDOW: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    if exp <= 0 {
        return 0;
    }
    ((exp as u16) << 10) | ((bits & 0x7f_ffff) >> 13) as u16
}

/// 盖一块半透明的“界面”
fn fake_ui(queue: &wgpu::Queue, window: &wgpu::Texture, back: &[u8], (w, h): (u32, u32), rect: [u32; 4], color: [f32; 4]) {
    let [x, y, rw, rh] = rect;
    let row = (w * 8) as usize;
    let mut out = vec![0_u8; (rw * rh * 8) as usize];
    let unhalf = |b: u16| -> f32 {
        let (e, m) = ((b >> 10) & 31, b & 1023);
        if e == 0 { 0.0 } else { (1.0 + f32::from(m) / 1024.0) * 2f32.powi(i32::from(e) - 15) }
    };
    for j in 0..rh as usize {
        for i in 0..rw as usize {
            let at = (j + y as usize) * row + (i + x as usize) * 8;
            let px = &mut out[(j * rw as usize + i) * 8..][..8];
            for c in 0..3 {
                let v = unhalf(u16::from_le_bytes([back[at + c * 2], back[at + c * 2 + 1]]));
                let m = v + (color[c] - v) * color[3];
                px[c * 2..c * 2 + 2].copy_from_slice(&half(m).to_le_bytes());
            }
            px[6..8].copy_from_slice(&half(1.0).to_le_bytes());
        }
    }
    let _ = h;
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: window, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
        &out,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(rw * 8), rows_per_image: Some(rh) },
        wgpu::Extent3d { width: rw, height: rh, depth_or_array_layers: 1 },
    );
}

fn read_raw(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let (w, h) = (texture.width(), texture.height());
    let row = (w * 8).next_multiple_of(256);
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
    (0..h as usize).flat_map(|y| data[y * row as usize..][..(w * 8) as usize].to_vec()).collect()
}

fn load_sprite(device: &wgpu::Device, queue: &wgpu::Queue, path: &str) -> wgpu::TextureView {
    let img = image::open(path).expect("立绘").to_rgba8();
    let (w, h) = img.dimensions();
    let mut px = img.into_raw();
    for p in px.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        for c in 0..3 {
            p[c] = ((u32::from(p[c]) * a + 127) / 255) as u8;
        }
    }
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(t.as_image_copy(), &px, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });
    t.create_view(&Default::default())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = args.get(1).map_or(".", String::as_str);
    let w: u32 = args.get(2).map_or(1280, |s| s.parse().unwrap());
    let h: u32 = args.get(3).map_or(720, |s| s.parse().unwrap());
    let time: f32 = args.get(4).map_or(40.0, |s| s.parse().unwrap());
    let only = args.get(5).cloned().unwrap_or_default();
    let sprite_path = args.get(6).cloned();
    let (device, queue) = device();
    let mut sky = Sky::new(&device, &queue);
    let tex = |label: &str, usage: wgpu::TextureUsages| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: WINDOW,
            usage,
            view_formats: &[],
        })
    };
    use wgpu::TextureUsages as U;
    let window = tex("window", U::RENDER_ATTACHMENT | U::COPY_SRC | U::COPY_DST | U::TEXTURE_BINDING);
    let copy = tex("copy", U::COPY_DST | U::TEXTURE_BINDING);
    let window_view = window.create_view(&Default::default());
    let copy_view = copy.create_view(&Default::default());
    let mut sprite = sprite_path.as_deref().map(|p| Figure::load(&device, &queue, p));
    let mut actor = sprite.as_ref().map(|_| ActorLight::new(Lighting::Sky(&sky), &device, WINDOW));
    let mut page = PageLight::new(&device);
    // SKY_DETAIL=0.3..1：按显卡跟不上时降过的内部分辨率画（见 SkyInput::detail）
    let detail: f32 = std::env::var("SKY_DETAIL").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    for (scene, name) in Scene::ALL.into_iter().zip(["clear", "rain", "sunset", "stars", "aurora", "forest", "after_rain", "dusk"]) {
        if !only.is_empty() && !only.contains(name) {
            continue;
        }
        let start = std::time::Instant::now();
        // 森林在后台准备：等它好了再开始数帧
        while scene == Scene::Forest && !sky.ready_for(scene) {
            let mut encoder = device.create_command_encoder(&Default::default());
            sky.update(&mut encoder, &SkyInput { scene, width: w, height: h, time, speed: 1.0, detail, optics: Default::default() });
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // 冰晶的晕与弧在后台算：等它好了再开始数帧
        loop {
            let mut encoder = device.create_command_encoder(&Default::default());
            sky.update(&mut encoder, &SkyInput { scene, width: w, height: h, time, speed: 1.0, detail, optics: Default::default() });
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            if sky.halos_ready() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if scene == Scene::Forest {
            eprintln!("森林准备了 {:?}，{} 棵树", start.elapsed(), sky.forest_trees().unwrap_or(0));
        }
        let mut last = 0.0;
        let gpu = device.features().contains(wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        let queries = gpu.then(|| device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 }));
        let resolve = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let readback = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        // SKY_BENCH=帧数：多跑一些帧，报显卡时间每两帧（雾隔帧才算）的中位数
        // SKY_FROZEN=1：像应用里时钟停着（速度 0）那样，换到这一幕（森林准备好）之后只画一帧
        let frozen = std::env::var("SKY_FROZEN").is_ok_and(|v| v == "1");
        let frames: usize = if frozen { 1 } else { std::env::var("SKY_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(96).max(96) };
        let mut gpu_ms = Vec::new();
        for i in 0..frames {
            let mut encoder = device.create_command_encoder(&Default::default());
            let t0 = std::time::Instant::now();
            if let Some(q) = &queries {
                encoder.write_timestamp(q, 0);
            }
            let (t, speed) = if frozen { (time, 0.0) } else { (time + (i % 96) as f32 * 0.033, 1.0) };
            sky.update(&mut encoder, &SkyInput { scene, width: w, height: h, time: t, speed, detail, optics: Default::default() });
            if let Some(q) = &queries {
                encoder.write_timestamp(q, 1);
                encoder.resolve_query_set(q, 0..2, &resolve, 0);
                encoder.copy_buffer_to_buffer(&resolve, 0, &readback, 0, 16);
            }
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            if (80..96).contains(&i) {
                last += t0.elapsed().as_secs_f32() / 16.0;
            }
            if queries.is_some() && i >= 16 {
                readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                let t: [u64; 2] = bytemuck::cast_slice::<u8, u64>(&readback.slice(..).get_mapped_range().unwrap()).try_into().unwrap();
                readback.unmap();
                gpu_ms.push(t[1].saturating_sub(t[0]) as f64 * f64::from(queue.get_timestamp_period()) / 1e6);
            }
        }
        if !gpu_ms.is_empty() {
            let mut pairs: Vec<f64> = gpu_ms.as_chunks::<2>().0.iter().map(|p| (p[0] + p[1]) * 0.5).collect();
            pairs.sort_by(f64::total_cmp);
            eprintln!("{name}: 显卡每帧（两帧平均）中位 {:.3} ms，{} 对", pairs[pairs.len() / 2], pairs.len());
        }
        let mut lit_ms = 0.0;
        if sprite.is_some() {
            let t0 = std::time::Instant::now();
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_texture(sky.output_texture().unwrap().as_image_copy(), window.as_image_copy(), wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });
            let rect = actor_rect(w, h);
            let (sw, sh) = (rect[2], rect[3]);
            let a = actor.as_mut().unwrap();
            let (source, uv_max, material, eyes) = sprite.as_mut().unwrap().frame(&device, &queue, &mut encoder, a, [sw, sh], 0.0, true);
            let source = &source;
            let uv = [0.0, 0.0, uv_max[0], uv_max[1]];
            // SKY_ACTOR_SHADOW：人物阴影（设置里的那个滑块，1 为物理的）
            let shadow = std::env::var("SKY_ACTOR_SHADOW").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
            // SKY_EYE_SHINE：眼睛里真实的反光有几成（设置里的那个滑块）
            let eye_shine = std::env::var("SKY_EYE_SHINE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
            let paint = ActorPaint { rect, uv, viewport: [w as f32, h as f32], opacity: 1.0, shade: 1.0, strength: 1.0, shadow, keep: 1.0, eyes, eye_shine };
            a.paint(&device, &queue, &mut encoder, Lighting::Sky(&sky), source, None, material.as_ref(), 0, 0, &paint);
            if std::env::var("SKY_PAINT_TWICE").is_ok_and(|v| v == "1") {
                a.paint(&device, &queue, &mut encoder, Lighting::Sky(&sky), source, None, material.as_ref(), 0, 0, &paint);
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &window_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                a.draw(&mut pass, Lighting::Sky(&sky), 0);
            }
            queue.submit([encoder.finish()]);
            // SKY_ACTOR_BENCH=次数：量人物的显卡时间，2D Rig 每帧（形体 + 自阴影 + 贴图）与立绘每帧（只贴图）各一组
            if let (Some(q), Some(n)) = (&queries, std::env::var("SKY_ACTOR_BENCH").ok().and_then(|v| v.parse::<usize>().ok())) {
                for redo in [true, false] {
                    let mut ms = Vec::new();
                    for _ in 0..n {
                        let mut encoder = device.create_command_encoder(&Default::default());
                        encoder.write_timestamp(q, 0);
                        if redo {
                            // 2D Rig 每帧：画模型（连形体）+ 缩到形体图上（或原来的解方程）；立绘：重解形体
                            sprite.as_mut().unwrap().frame(&device, &queue, &mut encoder, a, [sw, sh], 1.0 / 60.0, true);
                        }
                        a.paint(&device, &queue, &mut encoder, Lighting::Sky(&sky), source, None, material.as_ref(), 0, 0, &ActorPaint { rect, uv, viewport: [w as f32, h as f32], opacity: 1.0, shade: 1.0, strength: 1.0, shadow: 1.0, keep: 1.0, eyes, eye_shine });
                        {
                            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: None,
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &window_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            a.draw(&mut pass, Lighting::Sky(&sky), 0);
                        }
                        encoder.write_timestamp(q, 1);
                        encoder.resolve_query_set(q, 0..2, &resolve, 0);
                        encoder.copy_buffer_to_buffer(&resolve, 0, &readback, 0, 16);
                        let t0 = std::time::Instant::now();
                        queue.submit([encoder.finish()]);
                        readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
                        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                        let t: [u64; 2] = bytemuck::cast_slice::<u8, u64>(&readback.slice(..).get_mapped_range().unwrap()).try_into().unwrap();
                        readback.unmap();
                        ms.push((t[1].saturating_sub(t[0]) as f64 * f64::from(queue.get_timestamp_period()) / 1e6, t0.elapsed().as_secs_f64() * 1000.0));
                    }
                    ms.sort_by(|x, y| x.0.total_cmp(&y.0));
                    eprintln!("{name}: 人物{} 显卡中位 {:.3} ms", if redo { "（形体+自阴影+贴图）" } else { "（只贴图）" }, ms[ms.len() / 2].0);
                }
            }
            let back = read_raw(&device, &queue, &window);
            // 对白框和一个气泡
            let (fw, fh) = (w as f32, h as f32);
            fake_ui(&queue, &window, &back, (w, h), [(fw * 0.08) as u32, (fh * 0.74) as u32, (fw * 0.84) as u32, (fh * 0.22) as u32], [0.05, 0.06, 0.08, 0.62]);
            fake_ui(&queue, &window, &back, (w, h), [(fw * 0.66) as u32, (fh * 0.2) as u32, (fw * 0.24) as u32, (fh * 0.16) as u32], [0.96, 0.96, 0.98, 0.88]);
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_texture(window.as_image_copy(), copy.as_image_copy(), wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });
            // SKY_NO_PAGE=1：不盖页面光影，只看人物自己受的光
            let alpha = if std::env::var("SKY_NO_PAGE").is_ok_and(|v| v == "1") { 0.0 } else { 1.0 };
            let input = PageInput { copy_uv: [1.0, 1.0], rect: [0.0, 0.0, w as f32, h as f32], viewport: [w as f32, h as f32], rays: 1.0, shadow: 1.0, surface: 1.0, alpha, frame: 0 };
            page.filter(&device, &queue, &mut encoder, &sky, &copy_view, WINDOW, &input);
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &window_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                page.draw(&mut pass, &sky, alpha);
            }
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            lit_ms = t0.elapsed().as_secs_f32() * 1000.0;
        }
        if let (Some(n), Some(a), Some(figure)) = (std::env::var("SKY_SERIES").ok().and_then(|v| v.parse::<usize>().ok()), actor.as_mut(), sprite.as_mut()) {
            series(&device, &queue, &mut sky, a, figure, scene, (w, h), time, n, detail, &Path::new(dir).join(format!("{name}_series.csv")), name);
        }
        eprintln!("{name}: 96 帧 {:?}，后 16 帧平均 {:.2} ms，受光 {lit_ms:.2} ms", start.elapsed(), last * 1000.0);
        let out = if sprite.is_some() { &window } else { sky.output_texture().unwrap() };
        save(&device, &queue, out, &Path::new(dir).join(format!("{name}.png")));
    }
}

/// 人物显示框（与上面单张的一样）
fn actor_rect(w: u32, h: u32) -> [f32; 4] {
    let (sh, sw) = (h as f32 * 1.12, h as f32 * 1.12 * 608.0 / 920.0);
    [(w as f32 - sw) * 0.5, h as f32 * 0.05, sw, sh]
}

/// 见文件开头的 SKY_SERIES
#[allow(clippy::too_many_arguments)]
fn series(device: &Arc<wgpu::Device>, queue: &wgpu::Queue, sky: &mut Sky, actor: &mut ActorLight, figure: &mut Figure, scene: Scene, (w, h): (u32, u32), time: f32, frames: usize, detail: f32, csv: &Path, name: &str) {
    const SPEED: f32 = 8.0;
    let redo = std::env::var("SKY_SERIES_REDO").is_ok_and(|v| v == "1");
    let solo = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("solo"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WINDOW,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = solo.create_view(&Default::default());
    let rect = actor_rect(w, h);
    let unhalf = |b: u16| -> f32 {
        let (e, m) = ((b >> 10) & 31, b & 1023);
        if e == 0 { 0.0 } else { (1.0 + f32::from(m) / 1024.0) * 2f32.powi(i32::from(e) - 15) }
    };
    let mut rows = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = time + i as f32 * SPEED / 60.0;
        let mut encoder = device.create_command_encoder(&Default::default());
        sky.update(&mut encoder, &SkyInput { scene, width: w, height: h, time: t, speed: SPEED, detail, optics: Default::default() });
        let (source, uv_max, material, eyes) = figure.frame(device, queue, &mut encoder, actor, [rect[2], rect[3]], 1.0 / 60.0, redo || i == 0);
        let source = &source;
        let paint = ActorPaint { rect, uv: [0.0, 0.0, uv_max[0], uv_max[1]], viewport: [w as f32, h as f32], opacity: 1.0, shade: 1.0, strength: 1.0, shadow: 1.0, keep: 1.0, eyes, eye_shine: 1.0 };
        actor.paint(device, queue, &mut encoder, Lighting::Sky(sky), source, None, material.as_ref(), 0, i as u64 + 1, &paint);
        // SKY_PAINT_TWICE=1：同一帧同一格再贴一次，像应用里帘幕的两片落定之后那样
        if std::env::var("SKY_PAINT_TWICE").is_ok_and(|v| v == "1") {
            actor.paint(device, queue, &mut encoder, Lighting::Sky(sky), source, None, material.as_ref(), 0, i as u64 + 1, &paint);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            actor.draw(&mut pass, Lighting::Sky(sky), 0);
        }
        queue.submit([encoder.finish()]);
        let raw = read_raw(device, queue, &solo);
        // 只数几乎不透明的像素：颜色除以 alpha 还原
        let mut sum = [0.0_f64; 3];
        let mut count = 0.0_f64;
        for px in raw.chunks_exact(8) {
            let a = unhalf(u16::from_le_bytes([px[6], px[7]]));
            if a > 0.98 {
                for c in 0..3 {
                    sum[c] += f64::from(unhalf(u16::from_le_bytes([px[c * 2], px[c * 2 + 1]])) / a);
                }
                count += 1.0;
            }
        }
        rows.push(sum.map(|v| (v / count.max(1.0) * 255.0) as f32));
    }
    let mut jumps: Vec<f32> = rows.windows(2).map(|p| (0..3).map(|c| (p[1][c] - p[0][c]).abs()).fold(0.0, f32::max)).collect();
    jumps.sort_by(f32::total_cmp);
    let luma = |c: &[f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let (lo, hi) = rows.iter().map(luma).fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
    // 跳得大的帧：亮度变了还是冷暖变了
    let warmth: Vec<f32> = rows.iter().map(|c| c[0] - c[2]).collect();
    let max_warm = warmth.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f32::max);
    eprintln!(
        "{name} 序列 {frames} 帧（8 倍速）：相邻帧最大跳变 {:.2}，99% {:.2}，中位 {:.3}；冷暖（R−B）最大跳变 {max_warm:.2}；平均亮度 {lo:.1}..{hi:.1}",
        jumps.last().copied().unwrap_or(0.0),
        jumps.get(jumps.len() * 99 / 100).copied().unwrap_or(0.0),
        jumps.get(jumps.len() / 2).copied().unwrap_or(0.0),
    );
    let text: String = rows.iter().enumerate().map(|(i, c)| format!("{i},{:.3},{:.3},{:.3}\n", c[0], c[1], c[2])).collect();
    std::fs::write(csv, text).unwrap();
}
