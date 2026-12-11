//! 无窗口地给一张图打光，存成 PNG：
//! `cargo run -p silky_sky --example relight_shot --release -- <图> <深度.png（16 位灰度，silky_depth 的 depth_shot 出的）> <输出.png> [方位 高度 冷暖 强度 投影]...`
//! 每五个数一盏灯，几盏灯的结果竖着拼在一起，最上面是原图

use std::sync::Arc;

use silky_sky::{Relight, RelightLook, RelightPaint};

fn device() -> (Arc<wgpu::Device>, Arc<wgpu::Queue>) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).expect("没有显卡");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("建不了设备");
    (Arc::new(device), Arc::new(queue))
}

const WINDOW: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("用法：relight_shot 图 深度.png 输出.png [方位 高度 冷暖 强度 投影]...");
        std::process::exit(2);
    }
    let img = image::open(&args[1]).expect("读图").to_rgba8();
    let depth = image::open(&args[2]).expect("读深度").to_luma16();
    let nums: Vec<f32> = args[4..].iter().map(|a| a.parse().expect("数")).collect();
    let mut looks: Vec<RelightLook> = nums.chunks_exact(5).map(|c| RelightLook { azimuth: c[0], elevation: c[1], warmth: c[2], strength: c[3], shadow: c[4] }).collect();
    if looks.is_empty() {
        looks.push(RelightLook { azimuth: 150.0, elevation: 25.0, warmth: 0.5, strength: 1.0, shadow: 1.0 });
    }
    let (w, h) = img.dimensions();
    let (device, queue) = device();
    let values: Vec<f32> = depth.as_raw().iter().map(|&v| f32::from(v) / 65535.0).collect();
    let mut relight = Relight::new(&device, &queue, depth.width(), depth.height(), &values);
    let rows = looks.len() as u32 + 1;
    let mut out = image::RgbaImage::new(w, h * rows);
    image::imageops::replace(&mut out, &img, 0, 0);
    for (i, look) in looks.iter().enumerate() {
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: WINDOW,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        queue.write_texture(target.as_image_copy(), img.as_raw(), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, target.size());
        let mut encoder = device.create_command_encoder(&Default::default());
        let t = std::time::Instant::now();
        relight.update(&device, &queue, &mut encoder, look);
        relight.paint(&device, &queue, WINDOW, 0, &RelightPaint { rect: [0.0, 0.0, w as f32, h as f32], uv: [0.0, 0.0, 1.0, 1.0], viewport: [w as f32, h as f32], opacity: 1.0, radius: 0.0, actors: 0.0 });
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
    out.save(&args[3]).expect("存");
}
