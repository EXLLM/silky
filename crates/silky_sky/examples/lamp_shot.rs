//! 无窗口地画“背景图打光 + 站在前面的人物按同一盏灯受光、投影”，存成 PNG：
//! `cargo run -p silky_sky --example lamp_shot --release -- <图> <深度.png（16 位灰度）> <立绘.png> <输出.png> [宽 高] [方位 高度 冷暖 强度 投影]...`
//! 图按窗口铺满（多出的居中裁掉），人物照视觉小说的站法（比窗口高 12%、头顶离上缘 5%）。每五个数一盏灯，几盏灯的结果竖着拼，
//! 最上面是原样（不打光、人物原样）。LAMP_NO_ACTOR_SHADOW=1：人物受光但不往背景上投影；
//! LAMP_ART=1：人物先去光（delight）、按颜色认皮肤（sprite_materials），与应用里的立绘一样受光；LAMP_ART=delit 只去光

use std::sync::Arc;

use silky_sky::{cover_uv, delight, sprite_materials, ActorLight, ActorPaint, Lamp, Lighting, Relight, RelightLook, RelightPaint};

fn device() -> (Arc<wgpu::Device>, Arc<wgpu::Queue>) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).expect("没有显卡");
    // 限制和应用一样（downlevel 的默认值，分辨率按显卡）
    let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits, ..Default::default() })).expect("建不了设备");
    (Arc::new(device), Arc::new(queue))
}

const WINDOW: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn texture(device: &wgpu::Device, w: u32, h: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WINDOW,
        usage,
        view_formats: &[],
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        eprintln!("用法：lamp_shot 图 深度.png 立绘.png 输出.png [宽 高] [方位 高度 冷暖 强度 投影]...");
        std::process::exit(2);
    }
    let img = image::open(&args[1]).expect("读图").to_rgba8();
    let depth = image::open(&args[2]).expect("读深度").to_luma16();
    let sprite = image::open(&args[3]).expect("读立绘").to_rgba8();
    let nums: Vec<f32> = args[5..].iter().map(|a| a.parse().expect("数")).collect();
    let (w, h, rest) = if nums.len() % 5 == 2 { (nums[0] as u32, nums[1] as u32, &nums[2..]) } else { (1280, 720, &nums[..]) };
    let mut looks: Vec<RelightLook> = rest.chunks_exact(5).map(|c| RelightLook { azimuth: c[0], elevation: c[1], warmth: c[2], strength: c[3], shadow: c[4] }).collect();
    if looks.is_empty() {
        looks.push(RelightLook { azimuth: 135.0, elevation: 30.0, warmth: 0.3, strength: 0.8, shadow: 0.9 });
    }
    let shadows = std::env::var("LAMP_NO_ACTOR_SHADOW").map_or(true, |v| v != "1");
    let (device, queue) = device();
    let values: Vec<f32> = depth.as_raw().iter().map(|&v| f32::from(v) / 65535.0).collect();
    let mut relight = Relight::new(&device, &queue, depth.width(), depth.height(), &values);
    let mut lamp = Lamp::new(&device, &queue);

    // 背景：按窗口铺满裁好
    let crop = cover_uv([img.width() as f32, img.height() as f32], [w as f32, h as f32]);
    let (cx, cy) = ((crop[0] * img.width() as f32) as u32, (crop[1] * img.height() as f32) as u32);
    let (cw, ch) = (((crop[2] - crop[0]) * img.width() as f32) as u32, ((crop[3] - crop[1]) * img.height() as f32) as u32);
    let back = image::imageops::resize(&image::imageops::crop_imm(&img, cx, cy, cw, ch).to_image(), w, h, image::imageops::FilterType::Triangle);
    // 立绘：预乘 alpha
    let (sw, sh) = sprite.dimensions();
    let premultiply = |mut px: Vec<u8>| {
        for p in px.chunks_exact_mut(4) {
            let a = u32::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
        px
    };
    // 去光、材质图（LAMP_ART=1），材质图本来就是预乘的
    let art = std::env::var_os("LAMP_ART").is_some().then(|| {
        let straight: Vec<[u8; 4]> = sprite.as_raw().as_chunks::<4>().0.to_vec();
        let delit = delight(&straight, sw, sh);
        let materials = (std::env::var("LAMP_ART").as_deref() != Ok("delit")).then(|| sprite_materials(&delit).into_flattened());
        (premultiply(delit.into_flattened()), materials)
    });
    let px = premultiply(sprite.into_raw());
    let upload = |px: &[u8]| {
        let t = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: sw, height: sh, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(t.as_image_copy(), px, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(sw * 4), rows_per_image: Some(sh) }, t.size());
        t.create_view(&Default::default())
    };
    let source = upload(&px);
    let art = art.map(|(delit, materials)| (upload(&delit), materials.map(|m| upload(&m))));
    let keep = if art.is_some() { 0.3 } else { 1.0 };
    let (ah, aw) = (h as f32 * 1.12, h as f32 * 1.12 * sw as f32 / sh as f32);
    let rect = [(w as f32 - aw) * 0.5, h as f32 * 0.05, aw, ah];
    let viewport = [w as f32, h as f32];
    let mut actor = ActorLight::new(Lighting::Lamp(&lamp), &device, WINDOW);

    let rows = looks.len() as u32 + 1;
    let mut out = image::RgbaImage::new(w, h * rows);
    // 原样：背景图、人物都不打光
    let mut flat = back.clone();
    let small = image::imageops::resize(&image::RgbaImage::from_raw(sw, sh, px.clone()).expect("立绘"), aw as u32, ah as u32, image::imageops::FilterType::Triangle);
    for (x, y, p) in small.enumerate_pixels() {
        let (tx, ty) = (rect[0] as i64 + i64::from(x), rect[1] as i64 + i64::from(y));
        if tx < 0 || ty < 0 || tx >= i64::from(w) || ty >= i64::from(h) {
            continue;
        }
        let d = flat.get_pixel_mut(tx as u32, ty as u32);
        let a = u32::from(p[3]);
        for c in 0..3 {
            d[c] = (u32::from(p[c]) + u32::from(d[c]) * (255 - a) / 255) as u8;
        }
    }
    image::imageops::replace(&mut out, &flat, 0, 0);

    for (i, look) in looks.iter().enumerate() {
        let frame = i as u64 + 1;
        let target = texture(&device, w, h, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC);
        queue.write_texture(target.as_image_copy(), back.as_raw(), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, target.size());
        let mut encoder = device.create_command_encoder(&Default::default());
        let t = std::time::Instant::now();
        // 和应用里的顺序一样：背景的光影先准备（清覆盖图），人物再准备（画进覆盖图），最后按画的顺序贴
        relight.update(&device, &queue, &mut encoder, look);
        lamp.set(look, [w, h]);
        lamp.begin_frame(&mut encoder, frame, [w, h]);
        relight.set_actors(&device, if shadows { lamp.shadow_mask(frame) } else { None }.as_ref());
        let [dw, dh] = relight.size().map(|v| v as f32);
        relight.paint(&device, &queue, WINDOW, 0, &RelightPaint { rect: [0.0, 0.0, w as f32, h as f32], uv: cover_uv([dw, dh], viewport), viewport, opacity: 1.0, radius: 0.0, actors: 1.0 });
        if i == 0 {
            actor.update_shape(&device, &queue, &mut encoder, &source, [1.0, 1.0], [aw, ah]);
        }
        let paint = ActorPaint { rect, uv: [0.0, 0.0, 1.0, 1.0], viewport, opacity: 1.0, shade: 1.0, strength: look.strength, shadow: 1.0, keep, eyes: [[0.0; 4]; silky_sky::EYES], eye_shine: 1.0 };
        actor.paint(&device, &queue, &mut encoder, Lighting::Lamp(&lamp), &source, art.as_ref().map(|a| &a.0), art.as_ref().and_then(|a| a.1.as_ref()), 0, frame, &paint);
        {
            let view = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            relight.draw(&mut pass, 0);
            actor.draw(&mut pass, Lighting::Lamp(&lamp), 0);
        }
        let row = (w * 4).next_multiple_of(256);
        let buf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } }, target.size());
        queue.submit([encoder.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        eprintln!("{look:?}: {:?}", t.elapsed());
        let data = buf.slice(..).get_mapped_range().unwrap();
        for y in 0..h {
            let src = &data[(y * row) as usize..][..(w * 4) as usize];
            for x in 0..w {
                let p = &src[(x * 4) as usize..][..4];
                out.put_pixel(x, h * (i as u32 + 1) + y, image::Rgba([p[0], p[1], p[2], 255]));
            }
        }
    }
    out.save(&args[4]).expect("存");
}
