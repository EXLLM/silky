//! 人物切换状态（动作、表情）时的受光：无窗口地把一个 2D Rig 模型按时间表切换状态，每帧按应用里的办法受光（形体 + 自阴影 + 页面光影），
//! 录成视频，并把每帧人物的平均颜色（只数几乎不透明的像素）写进 csv，方便看切换的那一刻亮度、冷暖有没有跳。
//! `cargo run -p silky_sky --example state_shot --release -- <model3.json> <输出目录> [场景] [宽] [高]`
//! 输出：<输出目录>/state_switch.mp4（要装 ffmpeg）、<输出目录>/state_switch.csv（帧号、秒、当前状态、r、g、b，0..255）

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use silky_rig::{GpuRenderer, Model, Puppet};
use silky_sky::{ActorLight, ActorPaint, Lighting, PageInput, PageLight, Scene, Sky, SkyInput};

const FPS: usize = 60;
const SECONDS: f32 = 12.0;
const WINDOW: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// 时间表上的一次切换
enum Cue {
    Motion(&'static str),
    Expression(Option<&'static str>),
}

/// 秒、切换内容：动作之间、表情之间都切一次，好看到淡入淡出的过程
const CUES: [(f32, Cue); 5] = [
    (2.0, Cue::Motion("Nod")),
    (4.0, Cue::Expression(Some("Surprised"))),
    (6.0, Cue::Motion("Wave")),
    (8.0, Cue::Expression(None)),
    (9.5, Cue::Motion("HandToChin")),
];

fn device() -> (Arc<wgpu::Device>, Arc<wgpu::Queue>) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).expect("没有显卡");
    eprintln!("显卡：{:?}", adapter.get_info().name);
    let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits, ..Default::default() })).expect("建不了设备");
    (Arc::new(device), Arc::new(queue))
}

fn unhalf(b: u16) -> f32 {
    let (e, m) = ((b >> 10) & 31, b & 1023);
    if e == 0 { 0.0 } else { (1.0 + f32::from(m) / 1024.0) * 2f32.powi(i32::from(e) - 15) }
}

/// 把一张 Rgba16Float 的图读回来（每像素 8 字节）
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

/// 人物显示框（与 sky_shot 的一样：比窗口高 12%，头顶离上缘 5%）
fn actor_rect(w: u32, h: u32) -> [f32; 4] {
    let (sh, sw) = (h as f32 * 1.12, h as f32 * 1.12 * 608.0 / 920.0);
    [(w as f32 - sw) * 0.5, h as f32 * 0.05, sw, sh]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("用法：state_shot <model3.json> <输出目录> [场景] [宽] [高]");
        std::process::exit(2);
    }
    let (model_path, dir) = (&args[1], Path::new(&args[2]));
    let scene_name = args.get(3).map_or("dusk", String::as_str);
    let w: u32 = args.get(4).map_or(1280, |s| s.parse().unwrap());
    let h: u32 = args.get(5).map_or(720, |s| s.parse().unwrap());
    let names = ["clear", "rain", "sunset", "stars", "aurora", "forest", "after_rain", "dusk"];
    let scene = Scene::ALL[names.iter().position(|n| *n == scene_name).expect("场景名")];
    std::fs::create_dir_all(dir).unwrap();

    // 人物：先演一秒站稳，与应用里一样
    let model = Arc::new(Model::load(Path::new(model_path)).expect("读不了模型"));
    let mut puppet = Puppet::new(&model);
    puppet.update(&model, 0.0);
    for _ in 0..FPS {
        puppet.update(&model, 1.0 / FPS as f32);
    }
    let renderer = GpuRenderer::new(model.clone());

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
    let solo = tex("solo", U::RENDER_ATTACHMENT | U::COPY_SRC);
    let window_view = window.create_view(&Default::default());
    let copy_view = copy.create_view(&Default::default());
    let solo_view = solo.create_view(&Default::default());
    let mut actor = ActorLight::new(Lighting::Sky(&sky), &device, WINDOW);
    let mut page = PageLight::new(&device);

    // 森林在后台准备，等它好了再开始
    while scene == Scene::Forest && !sky.ready_for(scene) {
        let mut encoder = device.create_command_encoder(&Default::default());
        sky.update(&mut encoder, &SkyInput { scene, width: w, height: h, time: 40.0, speed: 1.0, detail: 1.0, optics: Default::default() });
        queue.submit([encoder.finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let rect = actor_rect(w, h);
    let (sw, sh) = (rect[2], rect[3]);
    let frames = (SECONDS * FPS as f32) as usize;
    let mut ffmpeg = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{w}x{h}"), "-r", &FPS.to_string(), "-i", "-", "-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p"])
        .arg(dir.join("state_switch.mp4"))
        .stdin(Stdio::piped())
        .spawn()
        .expect("启动不了 ffmpeg");
    let mut video = ffmpeg.stdin.take().unwrap();
    let mut csv = String::from("frame,t,state,r,g,b\n");
    let mut next = 0;
    let mut state = String::from("idle");
    // 天空的时钟从 40 秒起走，与 sky_shot 的默认一样
    let time0 = 40.0_f32;

    for i in 0..frames {
        let t = i as f32 / FPS as f32;
        while next < CUES.len() && CUES[next].0 <= t {
            match CUES[next].1 {
                Cue::Motion(group) => {
                    assert!(puppet.play(&model, group), "没有动作组 {group}");
                    state = format!("motion {group}");
                }
                Cue::Expression(name) => {
                    assert!(puppet.set_expression(&model, name), "没有表情 {name:?}");
                    state = format!("expression {}", name.unwrap_or("none"));
                }
            }
            next += 1;
        }
        puppet.update(&model, 1.0 / FPS as f32);
        let frame = puppet.gpu_frame(&model);

        let mut encoder = device.create_command_encoder(&Default::default());
        sky.update(&mut encoder, &SkyInput { scene, width: w, height: h, time: time0 + t, speed: 1.0, detail: 1.0, optics: Default::default() });
        encoder.copy_texture_to_texture(sky.output_texture().unwrap().as_image_copy(), window.as_image_copy(), wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });

        let r = renderer.render_shaped_in(&device, &queue, &mut encoder, 0, &frame, sw.round() as u32, sh.round() as u32, [0.0, 0.0, sw.round(), sh.round()]).expect("画不出 2D Rig");
        match &r.shape {
            Some(shape) => actor.update_layered(&device, &queue, &mut encoder, &r.view, shape, r.uv_max, [sw, sh]),
            None => actor.update_shape(&device, &queue, &mut encoder, &r.view, r.uv_max, [sw, sh]),
        }
        let paint = ActorPaint { rect, uv: [0.0, 0.0, r.uv_max[0], r.uv_max[1]], viewport: [w as f32, h as f32], opacity: 1.0, shade: 1.0, strength: 1.0, shadow: 1.0, keep: 1.0, eyes: silky_sky::eyes(&r.eyes), eye_shine: 1.0 };
        actor.paint(&device, &queue, &mut encoder, Lighting::Sky(&sky), &r.view, None, r.material.as_ref(), 0, i as u64 + 1, &paint);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &window_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            actor.draw(&mut pass, Lighting::Sky(&sky), 0);
        }
        // 只有人物（透明底），用来量人物自己的颜色
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &solo_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            actor.draw(&mut pass, Lighting::Sky(&sky), 0);
        }
        // 页面光影：盖在整张画面上（与应用里一样）
        encoder.copy_texture_to_texture(window.as_image_copy(), copy.as_image_copy(), wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });
        let input = PageInput { copy_uv: [1.0, 1.0], rect: [0.0, 0.0, w as f32, h as f32], viewport: [w as f32, h as f32], rays: 1.0, shadow: 1.0, surface: 1.0, alpha: 1.0, frame: 0 };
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
            page.draw(&mut pass, &sky, 1.0);
        }
        queue.submit([encoder.finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        // 视频：Rgba16Float 的显示值截到 0..1 再乘 255（与 sky_shot 的 save 一样）
        let raw = read_raw(&device, &queue, &window);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in raw.chunks_exact(8) {
            for c in 0..3 {
                let v = unhalf(u16::from_le_bytes([px[c * 2], px[c * 2 + 1]]));
                rgb.push((v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
        }
        video.write_all(&rgb).expect("写视频失败");

        // 人物颜色：几乎不透明的像素，颜色除以 alpha 还原
        let raw = read_raw(&device, &queue, &solo);
        let (mut sum, mut count) = ([0.0_f64; 3], 0.0_f64);
        for px in raw.chunks_exact(8) {
            let a = unhalf(u16::from_le_bytes([px[6], px[7]]));
            if a > 0.98 {
                for c in 0..3 {
                    sum[c] += f64::from(unhalf(u16::from_le_bytes([px[c * 2], px[c * 2 + 1]])) / a);
                }
                count += 1.0;
            }
        }
        let mean = sum.map(|v| v / count.max(1.0) * 255.0);
        csv.push_str(&format!("{i},{t:.4},{state},{:.3},{:.3},{:.3}\n", mean[0], mean[1], mean[2]));
    }

    drop(video);
    let status = ffmpeg.wait().expect("等 ffmpeg 失败");
    assert!(status.success(), "ffmpeg 出错");
    std::fs::write(dir.join("state_switch.csv"), csv).unwrap();
    println!("{frames} 帧，场景 {scene_name}，输出 {}", dir.join("state_switch.mp4").display());
}
