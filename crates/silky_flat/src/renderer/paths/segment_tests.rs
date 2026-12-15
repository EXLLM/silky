use super::*;
use crate::scene::{Instance, PathItem};

struct Harness {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
}

impl Harness {
    fn new() -> Option<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
        let instance = wgpu::Instance::new(desc);
        let adapter = crate::executor::block_on(instance.request_adapter(&Default::default())).ok()?;
        let (device, queue) = crate::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()).using_alignment(adapter.limits()),
            ..Default::default()
        })).ok()?;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0, visibility: wgpu::ShaderStages::FRAGMENT, count: None,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2, multisampled: false,
                },
            }],
        });
        eprintln!("path atlas on {}", adapter.get_info().name);
        Some(Self { adapter, device, queue, layout })
    }

    fn cache(&self) -> PathCache {
        PathCache::new(&self.device, &self.adapter, wgpu::TextureFormat::R8Unorm)
    }

    fn frame(&self, cache: &mut PathCache, scene: &mut Scene, read: bool) -> Vec<u8> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        cache.prepare(&self.device, &self.queue, &mut encoder, &self.layout, scene);
        let out = read.then(|| {
            let atlas = cache.atlas.as_ref().unwrap();
            let size = atlas.size;
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None, size: u64::from(size) * u64::from(size), mapped_at_creation: false,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            });
            encoder.copy_texture_to_buffer(
                atlas.view.texture().as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout {
                    offset: 0, bytes_per_row: Some(size), rows_per_image: None,
                }},
                wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            );
            buf
        });
        self.queue.submit([encoder.finish()]);
        if let Some(buf) = &out { buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap()); }
        self.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        out.map_or_else(Vec::new, |buf| buf.slice(..).get_mapped_range().unwrap().to_vec())
    }
}

fn add(scene: &mut Scene, w: i32, h: i32, count: usize) {
    let mut edges = Vec::new();
    let pitch = (w - 2) as f32 / count as f32;
    for i in 0..count {
        let x = 0.25 + i as f32 * pitch;
        let y = 0.3 + (i % 3) as f32 * 0.125;
        let end = h as f32 - 1.0;
        edges.push([x, y, x + pitch * 0.1, end]);
        edges.push([x + pitch * 0.7, end, x + pitch * 0.6, y]);
    }
    scene.paths.push(PathItem {
        hash: crate::flat::edges_hash(&edges),
        instance: scene.instances.len() as u32, bounds: [0, 0, w, h], origin: [0.125, 0.25], scale: 1.0, edges: edges.into(),
    });
    scene.instances.push(Instance::zeroed());
}

#[test]
fn mixed_atlas_matches_rows_and_survives_reuse() {
    let _lock = crate::check::gpu();
    let Some(h) = Harness::new() else { return };
    let mut cache = h.cache();
    if cache.segments.is_none() { return; }
    let mut rows = h.cache();
    rows.segments = None;
    let mut scene = Scene::default();
    add(&mut scene, 47, 33, 1);
    add(&mut scene, 53, 29, 8);
    add(&mut scene, 257, 171, 65);
    add(&mut scene, 263, 103, 257);
    let expected = h.frame(&mut rows, &mut scene, true);
    let actual = h.frame(&mut cache, &mut scene, true);
    assert_eq!(cache.segments.as_ref().unwrap().tiles().len(), 3);
    assert_eq!(cache.tiles.len(), 4);
    assert!(actual.contains(&255));
    assert_eq!(actual.iter().zip(&expected).filter(|(a,b)| a != b).count(), 0);
    assert!(h.frame(&mut cache, &mut scene, true) == actual);
    assert!(cache.tiles.is_empty());
    cache.trim();
    assert!(h.frame(&mut cache, &mut scene, true) == actual);
    // 已经排好部分块后扩容，必须丢弃旧位置对应的计算任务。
    cache.trim();
    add(&mut scene, 1025, 64, 16);
    if h.device.limits().max_texture_dimension_2d >= 2048 {
        rows.trim();
        assert!(h.frame(&mut cache, &mut scene, true) == h.frame(&mut rows, &mut scene, true));
        assert_eq!(cache.tiles.len(), 5);
    }
}

#[test]
#[ignore = "同步等待的离屏路径图集基准"]
fn path_atlas_timings() {
    let _lock = crate::check::gpu();
    let h = Harness::new().unwrap();
    for (w, n) in [(64, 8), (256, 65), (512, 256)] {
        let mut scene = Scene::default();
        add(&mut scene, w, w, n);
        for rows in [true, false] {
            let mut cache = h.cache();
            assert!(cache.segments.is_some());
            if rows { cache.segments = None; }
            let mut times = Vec::new();
            for i in 0..31 {
                scene.paths[0].origin[0] = i as f32 / 64.0;
                let start = std::time::Instant::now();
                h.frame(&mut cache, &mut scene, false);
                if i >= 6 { times.push(start.elapsed()); }
                assert_eq!(cache.tiles.len(), 1);
            }
            times.sort();
            eprintln!("{w}px {} edges rows={rows} {:?}", n*2, times[12]);
        }
    }
}
