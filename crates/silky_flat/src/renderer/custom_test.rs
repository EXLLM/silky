//! custom.rs 的测试。

use super::*;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Block([u32; 64]);

/// 没有可用的显卡（无头的 CI）时跳过
fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = crate::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, queue) = crate::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some((Arc::new(device), Arc::new(queue)))
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer) -> Vec<u8> {
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: buffer.size(), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &out, 0, buffer.size());
    queue.submit([encoder.finish()]);
    out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    out.slice(..).get_mapped_range().unwrap().to_vec()
}

/// 放不下时换一块大的：已经写的留在旧缓冲里（这一帧录好的绑定还指着它），每个偏移都读得回自己写的东西
#[test]
fn uniforms_outgrow_the_buffer_without_losing_anything() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    let mut uniforms = FrameUniforms::new(&device, &queue);
    let align = device.limits().min_uniform_buffer_offset_alignment;
    let mut written = Vec::new();
    for i in 0..2000u32 {
        let (offset, _) = uniforms.push(&[Block([i; 64])]);
        assert_eq!(offset % align, 0, "动态偏移要对齐");
        written.push((uniforms.buffer().clone(), offset, i));
    }
    assert!(written[0].0 != written[1999].0, "16 KB 放不下这么多，应当换过缓冲");
    uniforms.flush();
    let mut contents: Vec<(wgpu::Buffer, Vec<u8>)> = Vec::new();
    for (buffer, offset, i) in &written {
        if !contents.iter().any(|(b, _)| b == buffer) {
            contents.push((buffer.clone(), read(&device, &queue, buffer)));
        }
        let (_, data) = contents.iter().find(|(b, _)| b == buffer).unwrap();
        let got: Block = bytemuck::pod_read_unaligned(&data[*offset as usize..][..size_of::<Block>()]);
        assert_eq!(got.0, [*i; 64], "偏移 {offset}");
    }
}

/// 又宽又矮、又窄又高的尺寸轮流要：各留各的，不互相顶掉。只留一张的话这两种尺寸每帧都要把贴图重建一遍
#[test]
fn alternating_sizes_stop_rebuilding_after_the_first_round() {
    let _gpu = crate::check::gpu();
    let Some((device, _)) = device() else { return };
    let mut made = 0;
    let mut slots = ScratchTextures::<2>::default();
    let mut get = |w, h| {
        slots.get(&device, w, h, |size| {
            made += 1;
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        })
    };
    let wide = get(2500, 120).0;
    let tall = get(900, 1200).0;
    for _ in 0..4 {
        assert_eq!(get(2500, 120).0, wide);
        assert_eq!(get(900, 1200).0, tall);
    }
    // 一张全窗口的盖得住前面两张：它们都放掉，之后都用这一张
    let full = get(2500, 1300).0;
    assert_eq!(get(900, 1200).0, full);
    assert!(slots.slots.iter().flatten().count() == 1);
    assert_eq!(made, 3);
}

/// 一次写的几份在同一块缓冲里连续排开（玻璃的几个切片用同一个绑定组）
#[test]
fn values_pushed_together_stay_in_one_buffer() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    let mut uniforms = FrameUniforms::new(&device, &queue);
    uniforms.push(&[Block([9; 64]); 100]);
    let parts: Vec<Block> = (0..200).map(|i| Block([i; 64])).collect();
    let (offset, stride) = uniforms.push(&parts);
    let buffer = uniforms.buffer().clone();
    uniforms.flush();
    let data = read(&device, &queue, &buffer);
    for (i, part) in parts.iter().enumerate() {
        let got: Block = bytemuck::pod_read_unaligned(&data[offset as usize + i * stride as usize..][..size_of::<Block>()]);
        assert_eq!(got.0, part.0);
    }
}
