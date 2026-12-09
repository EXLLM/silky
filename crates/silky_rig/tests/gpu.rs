//! GPU 画法与 CPU 画法对照：同一个姿势、同一个尺寸，两边画出来的应当几乎一样
//! （只差 mipmap 的选法——CPU 每个网格选一级，GPU 按像素三线性——与整数舍入）。
//! 没有可用的显卡（无头的 CI）时跳过
#![cfg(feature = "gpu")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use silky_rig::{GpuRenderer, Model, Puppet};

/// 用哪个后端可以由 WGPU_BACKEND 指定。GL 的路径与 Vulkan 不全一样（遮罩纹理的层数见 gpu.rs），改动 gpu.rs 之后也跑一遍：
/// `WGPU_BACKEND=gl __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json cargo test -p silky_rig --features gpu`
fn device() -> Option<(Arc<wgpu::Device>, wgpu::Queue)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some((Arc::new(device), queue))
}

/// 读回离屏纹理左上角 w×h（预乘 RGBA8）
fn read_back(device: &wgpu::Device, queue: &wgpu::Queue, encoder: wgpu::CommandEncoder, texture: &wgpu::Texture, w: u32, h: u32) -> Vec<u8> {
    let mut encoder = encoder;
    let row = (w * 4).next_multiple_of(256);
    let buf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buf.slice(..).get_mapped_range().unwrap();
    (0..h as usize).flat_map(|y| data[y * row as usize..][..w as usize * 4].to_vec()).collect()
}

/// 官方样例 Mao（scripts/fetch_live2d_samples.sh 取来，不随源码发布；Mao 带遮罩、加算与乘算）；
/// 名单放开（src/allow.rs）之后 SILKY_MOC3_MODELS 还可以再给几个 model3.json（用 : 分隔）。没有 Core 时读不了，一个也没有
fn samples() -> Vec<PathBuf> {
    if !cfg!(cubism_core) {
        return Vec::new();
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d");
    let builtin = silky_rig::allow::ALLOWED.iter().map(|b| dir.join(b.name).join(b.manifest)).filter(|p| p.exists());
    let extra = std::env::var("SILKY_MOC3_MODELS").ok().filter(|_| silky_rig::allow::OPEN).unwrap_or_default();
    builtin.chain(extra.split(':').filter(|p| !p.is_empty()).map(PathBuf::from)).collect()
}

fn sample_path() -> Option<PathBuf> {
    samples().into_iter().next()
}

#[test]
fn gpu_matches_cpu() {
    for p in samples() {
        eprintln!("{}", p.display());
        compare(&p);
    }
}

fn compare(path: &Path) {
    let Some((device, queue)) = device() else {
        eprintln!("没有可用的显卡，跳过");
        return;
    };
    let model = Arc::new(Model::load(path).unwrap());
    let mut p = Puppet::new(&model);
    for _ in 0..40 {
        p.update(&model, 1.0 / 30.0);
    }
    let (w, h) = (360u32, (360.0 / model.aspect()) as u32);

    let gpu = GpuRenderer::new(model.clone());
    let mut encoder = device.create_command_encoder(&Default::default());
    let r = gpu.render(&device, &queue, &mut encoder, 0, &p.gpu_frame(&model), w, h).expect("画得出来");
    let tex = r.view.texture().clone();
    let got = read_back(&device, &queue, encoder, &tex, w, h);

    // CPU 画法给的是不预乘的 BGRA：换成预乘的 RGBA 对照
    let cpu = silky_rig::render(&model, &p, w, h);
    let want: Vec<u8> = cpu
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|px| {
            let a = u32::from(px[3]);
            let m = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
            [m(px[2]), m(px[1]), m(px[0]), px[3]]
        })
        .collect();

    let (mut sum, mut far, mut opaque) = (0u64, 0usize, 0usize);
    for (a, b) in got.as_chunks::<4>().0.iter().zip(want.as_chunks::<4>().0) {
        let d = (0..4).map(|i| a[i].abs_diff(b[i])).max().unwrap();
        sum += u64::from(d);
        far += usize::from(d > 48);
        opaque += usize::from(b[3] > 128);
    }
    let n = (w * h) as usize;
    let mean = sum as f64 / n as f64;
    eprintln!("平均差 {mean:.2} 级，差得多的像素 {far} / {n}，人物占 {opaque}");
    assert!(opaque > n / 10, "人物应该占画面相当一部分");
    assert!(mean < 3.0, "平均差 {mean}");
    assert!(far < n / 200, "差得多的像素 {far}");
}

/// 同一个模型在一次提交里画两个离屏纹理（舞台与缩略图）：前一个不被后一个的顶点、取景、不透明度串掉；
/// 离屏纹理放掉之后（人物下台又上台）还能重建，画出来一样
#[test]
fn slots_do_not_mix_and_released_targets_come_back() {
    let Some(path) = sample_path() else { return };
    let Some((device, queue)) = device() else {
        eprintln!("没有可用的显卡，跳过");
        return;
    };
    let model = Arc::new(Model::load(&path).unwrap());
    let mut p = Puppet::new(&model);
    p.update(&model, 1.0 / 60.0);
    let first = p.gpu_frame(&model);
    for _ in 0..90 {
        p.update(&model, 1.0 / 30.0);
    }
    let later = p.gpu_frame(&model);
    let (w, h) = (240u32, (240.0 / model.aspect()) as u32);
    let gpu = GpuRenderer::new(model.clone());

    let draw = |slots: &[(usize, &silky_rig::GpuFrame, u32, u32)]| {
        let mut encoder = device.create_command_encoder(&Default::default());
        let tex = slots.iter().map(|&(slot, frame, w, h)| gpu.render(&device, &queue, &mut encoder, slot, frame, w, h).expect("画得出来").view.texture().clone()).next().unwrap();
        read_back(&device, &queue, encoder, &tex, w, h)
    };

    let alone = draw(&[(0, &first, w, h)]);
    assert!(alone.as_chunks::<4>().0.iter().any(|px| px[3] > 128), "画出了东西");
    let shared = draw(&[(0, &first, w, h), (1, &later, w / 2, h / 2)]);
    assert!(alone == shared, "第二次绘制的数据串进了第一次");

    gpu.release_target(0);
    assert!(draw(&[(0, &first, w, h)]) == alone, "重建之后画得一样");
    gpu.release_target(9);
}

/// 材质图（受光用）：人物上有材质，人物外是 0；不受光的画法不量眼睛
#[test]
fn material_map_covers_the_character() {
    let Some((device, queue)) = device() else { return };
    for path in samples() {
        let model = Arc::new(Model::load(&path).unwrap());
        let mut p = Puppet::new(&model);
        p.update(&model, 1.0 / 60.0);
        // 比人物宽：两边留出空的
        let (w, h) = (480u32, 400u32);
        let gpu = GpuRenderer::new(model.clone());
        let mut encoder = device.create_command_encoder(&Default::default());
        let r = gpu.render_shaped_in(&device, &queue, &mut encoder, 0, &p.gpu_frame(&model), w, h, [0.0, 0.0, w as f32, h as f32]).expect("画得出来");
        let tex = r.material.expect("受光的画法有材质图").texture().clone();
        let got = read_back(&device, &queue, encoder, &tex, w, h);
        let covered = got.as_chunks::<4>().0.iter().filter(|px| px[3] > 128).count();
        assert!(covered > (w * h) as usize / 20, "{}: 人物上有材质 {covered}", path.display());
        assert_eq!(got[((h / 2 * w + 2) * 4) as usize..][..4], [0, 0, 0, 0], "{}: 人物外是空的", path.display());
        let mut encoder = device.create_command_encoder(&Default::default());
        let plain = gpu.render_in(&device, &queue, &mut encoder, 1, &p.gpu_frame(&model), w, h, [0.0, 0.0, w as f32, h as f32]).expect("画得出来");
        queue.submit([encoder.finish()]);
        assert!(plain.eyes.is_empty());
    }
}

/// 受光时姿势动得不多就不重画形体（app 的 rig.rs）：shape_shift 按取景后的纹素量出最大位移，同一个姿势是 0、取景放大一倍位移也大一倍；
/// 不重画形体的画法照样画出材质图，形体纹理还是上一次的
#[test]
fn shape_shift_measures_pose_change() {
    let Some((device, queue)) = device() else { return };
    for path in samples() {
        let path = path.display().to_string();
        let model = Arc::new(Model::load(Path::new(&path)).unwrap());
        let gpu = GpuRenderer::new(model.clone());
        let mut p = Puppet::new(&model);
        p.update(&model, 1.0 / 60.0);
        let a = p.gpu_frame(&model);
        for _ in 0..30 {
            p.update(&model, 1.0 / 60.0);
        }
        let b = p.gpu_frame(&model);
        let (w, h) = (256u32, 512u32);
        let frame_box = [0.0, 0.0, w as f32, h as f32];
        assert_eq!(gpu.shape_shift(&a, &a, frame_box), Some(0.0), "{path}");
        let d = gpu.shape_shift(&b, &a, frame_box);
        if let Some(d) = d {
            assert!(d > 0.0, "{path}: 演了半秒没动");
            let d2 = gpu.shape_shift(&b, &a, [0.0, 0.0, 2.0 * w as f32, 2.0 * h as f32]).unwrap();
            assert!((d2 - 2.0 * d).abs() < 1e-3 * d2, "{path}: {d} {d2}");
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let shaped = gpu.render_shaped_in(&device, &queue, &mut encoder, 0, &a, w, h, frame_box).expect("画得出来");
        let kept = gpu.render_material_in(&device, &queue, &mut encoder, 0, &b, w, h, frame_box).expect("画得出来");
        queue.submit([encoder.finish()]);
        assert!(kept.material.is_some(), "{path}");
        assert_eq!(kept.shape, shaped.shape, "{path}: 形体纹理沿用");
        assert_eq!(shaped.shape.as_ref().map(|s| s.texture().width()), Some(shaped.view.texture().width() / silky_rig::SHAPE_DOWN), "{path}");
    }
}
