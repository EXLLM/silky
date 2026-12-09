//! 无窗口地跑一段水面与墨，按帧存成 PGM / PPM，调参数时看波形：
//! `cargo run -p silky_fluid --example fluid_shot --release -- <输出目录>`

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use silky_fluid::{Ink, InkSplat, Shape, Splat, Surface};

fn device() -> (Arc<wgpu::Device>, Arc<wgpu::Queue>) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("没有显卡");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("建不了设备");
    (Arc::new(device), Arc::new(queue))
}

fn half(b: u16) -> f32 {
    let (s, e, m) = ((b >> 15) & 1, (b >> 10) & 31, b & 1023);
    let v = if e == 0 { f32::from(m) * 2f32.powi(-24) } else { (1.0 + f32::from(m) / 1024.0) * 2f32.powi(i32::from(e) - 15) };
    if s == 1 { -v } else { v }
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> (u32, u32, Vec<[f32; 4]>) {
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
    let mut out = Vec::new();
    for y in 0..h as usize {
        for x in 0..w as usize {
            let p = &data[y * row as usize + x * 8..];
            out.push(std::array::from_fn(|c| half(u16::from_le_bytes([p[c * 2], p[c * 2 + 1]]))));
        }
    }
    (w, h, out)
}

fn main() {
    let dir = std::env::args().nth(1).expect("输出目录");
    let dir = Path::new(&dir);
    let (device, queue) = device();
    let view = [960_u32, 400];
    let cell = 3.0;
    let mut s = Surface::new(&device, &queue);
    s.configure(view, cell, 1.0);
    s.set_shapes(&[Shape::new([40.0, 40.0, 560.0, 300.0], 40.0), Shape::new([640.0, 120.0, 280.0, 80.0], 40.0)]);
    let mut ink = Ink::new(&device, &queue);
    // 与 app/src/gpu/ink.rs 相同
    ink.set_params(silky_fluid::InkParams { velocity_keep: 0.3, dye_keep: 0.35, vorticity: 5.0, open_ends: true, source_gain: 2.0, ..Default::default() });
    // 与输入框一样又宽又扁
    ink.reset([1360.0, 36.0], 16.0, 3.0);
    for f in 0..90 {
        if f == 0 {
            s.splat(Splat::Drop { at: [220.0, 180.0], radius: 12.0, depth: 6.0 });
        }
        // 落墨之后持续喷 0.3 秒，按平方减弱（与 app/src/gpu/ink.rs 相同）
        if f < 18 {
            let e = f as f32 / 18.0;
            let color = if f == 0 { [0.15 * 0.8, 0.35 * 0.8, 0.8 * 0.8, 0.9 * 0.8] } else { [0.0; 4] };
            ink.splat(InkSplat { at: [680.0, 18.0], radius: 16.0, color, burst: 1500.0 * (1.0 - e).powi(2), velocity: [0.0, 0.0] });
        }
        // 指针从左到右划过第二块
        if (10..40).contains(&f) {
            let x = 640.0 + (f - 10) as f32 * 9.0;
            s.splat(Splat::Push { at: [x, 160.0], radius: 10.0, velocity: [540.0, 0.0] });
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        s.step(&mut encoder, 1.0 / 60.0);
        ink.step(&mut encoder, 1.0 / 60.0);
        queue.submit([encoder.finish()]);
        if f % 6 == 0 {
            let (w, h, field) = read(&device, &queue, s.debug_textures().unwrap().0);
            let mut out = std::fs::File::create(dir.join(format!("surface_{f:03}.pgm"))).unwrap();
            write!(out, "P5\n{w} {h}\n255\n").unwrap();
            // 斜率映射成明暗：玻璃的着色器看到的就是它
            let bytes: Vec<u8> = (0..(w * h) as usize)
                .map(|i| {
                    let x = i % w as usize;
                    let e = field[(i + 1).min(field.len() - 1)][0] - field[i.saturating_sub(1)][0];
                    let g = if x == 0 || x + 1 == w as usize { 0.0 } else { e };
                    (128.0 + g * 600.0).clamp(0.0, 255.0) as u8
                })
                .collect();
            out.write_all(&bytes).unwrap();
            let (textures, flipped) = ink.debug_textures().unwrap();
            let (w, h, dye) = read(&device, &queue, textures[2 + usize::from(flipped)]);
            let mut out = std::fs::File::create(dir.join(format!("ink_{f:03}.ppm"))).unwrap();
            write!(out, "P6\n{w} {h}\n255\n").unwrap();
            let bytes: Vec<u8> = dye.iter().flat_map(|c| [0, 1, 2].map(|k| ((1.0 - c[3] + c[k]) * 255.0).clamp(0.0, 255.0) as u8)).collect();
            out.write_all(&bytes).unwrap();
        }
    }
}
