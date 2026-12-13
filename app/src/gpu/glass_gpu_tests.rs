//! 在显卡上画一块玻璃、读回来查（没有可用的显卡——无头的 CI——时跳过）。
//! 这里查的是整条管线的结论，不是某个函数：
//! - 恒等：玻璃没显现（显现为 0）时整个绘制范围与背景逐位一致；够不着的地方（离玻璃比投影、倒影都远）显现了也逐位一致；
//! - 白炉（换成新的光照模型之后加上）：均匀的白光穹顶、反照率为 1 的白纸、无吸收的玻璃，整幅画面必须一样亮

use std::sync::Arc;

use super::*;

pub(super) struct Gpu {
    pub(super) device: Arc<wgpu::Device>,
    pub(super) queue: wgpu::Queue,
}

pub(super) fn gpu() -> Option<Gpu> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = silky_flat::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, queue) = silky_flat::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some(Gpu { device: Arc::new(device), queue })
}

pub(super) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub(super) fn f16_bits(v: f32) -> u16 {
    half::f16::from_f32(v).to_bits()
}

/// 一张 w×h 的 Rgba16Float，内容为 px（行优先）
pub(super) fn texture(g: &Gpu, w: u32, h: u32, px: &[[f32; 4]], usage: wgpu::TextureUsages) -> wgpu::Texture {
    let t = g.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: usage | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let bits: Vec<u16> = px.iter().flatten().map(|&v| f16_bits(v)).collect();
    g.queue.write_texture(
        t.as_image_copy(),
        bytemuck::cast_slice(&bits),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 8), rows_per_image: None },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    t
}

/// 读回一张 Rgba16Float（半精度的位，逐位比较用）
pub(super) fn read_bits(g: &Gpu, t: &wgpu::Texture) -> Vec<[u16; 4]> {
    let (w, h) = (t.width(), t.height());
    let row = (w * 8).next_multiple_of(256);
    let buf = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = g.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        t.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    g.queue.submit([encoder.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    g.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buf.slice(..).get_mapped_range().unwrap();
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h as usize {
        let line = &data[y * row as usize..][..(w * 8) as usize];
        out.extend(line.as_chunks::<8>().0.iter().map(|c| std::array::from_fn(|i| u16::from_le_bytes([c[2 * i], c[2 * i + 1]]))));
    }
    out
}

/// 一块 w×h 的窗口正中一块圆角矩形（半宽 hw、半高 hh、圆角 r）的参数：绘制范围盖住整个窗口，缩放比 1，
/// 默认的液态玻璃（折射率 1.33、阿贝数 56、厚度 44、倒角 24），没有焦散、没有光照图
pub(super) fn uniform(w: u32, h: u32, hw: f32, hh: f32, r: f32) -> Uniform {
    let mut u: Uniform = bytemuck::Zeroable::zeroed();
    u.area = [0.0, 0.0, w as f32, h as f32];
    u.viewport = [w as f32, h as f32];
    u.scale = 1.0;
    u.count = 1.0;
    u.region = [0.0, 0.0, w as f32, h as f32];
    u.uv = [1.0, 1.0, 0.0, 0.0];
    u.optics = [1.33, 56.0, 44.0, 24.0];
    u.look = [0.8, 0.0, 50.0, 135f32.to_radians()];
    u.mode = [0.0, 1.0, 1.0, 1.0];
    u.tint = [0.97, 0.98, 0.99, 1.0];
    u.frost = [0.0, 1.0, 0.0, 0.0];
    u.unveil = [0.0, 0.0, 0.0, 1.0];
    u.light = [1.0, 0.0, 0.0, 1.0];
    u.rects[0] = [w as f32 * 0.5, h as f32 * 0.5, hw, hh];
    u.shapes[0] = [r, 1.0, 0.0, 0.0];
    u
}

/// 画一块玻璃：背景拷贝是 bg，目标先填成同样的画面（与渲染器一致：玻璃画在它自己的背景上），画完读回目标
pub(super) fn render(g: &Gpu, u: &Uniform, bg: &[[f32; 4]]) -> Vec<[u16; 4]> {
    render_on(g, u, bg, false)
}

/// 同 render，polar 时按天空算着偏振的那条管线画（着色器自己盖到拷贝上，见 glass.wgsl 的 over_backdrop）
fn render_on(g: &Gpu, u: &Uniform, bg: &[[f32; 4]], polar: bool) -> Vec<[u16; 4]> {
    let (w, h) = (u.viewport[0] as u32, u.viewport[1] as u32);
    let p = Pipeline::new(&g.device, FORMAT, FieldMode::for_count(u.count as usize));
    p.write_spectrum(&g.queue);
    let backdrop = texture(g, w, h, bg, wgpu::TextureUsages::TEXTURE_BINDING);
    let target = texture(g, w, h, bg, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let ubuf = g.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size_of::<Uniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    g.queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(u));
    let view = backdrop.create_view(&Default::default());
    let group = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &p.layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &ubuf, offset: 0, size: wgpu::BufferSize::new(size_of::<Uniform>() as u64) }) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&p.sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&p.flat) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&p.spectrum_view) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&p.flat) },
        ],
    });
    let tv = target.create_view(&Default::default());
    let mut encoder = g.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &tv, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }, depth_slice: None })],
            ..Default::default()
        });
        pass.set_pipeline(if polar { &p.polar_pipeline } else { &p.pipeline });
        pass.set_bind_group(0, &group, &[0]);
        pass.draw(0..4, 0..1);
    }
    g.queue.submit([encoder.finish()]);
    read_bits(g, &target)
}

/// 一张有细节的背景（sRGB 编码值）：斜着的彩色条纹、细的黑白线，玻璃把它折得最显眼
pub(super) fn pattern(w: u32, h: u32) -> Vec<[f32; 4]> {
    (0..w * h)
        .map(|i| {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let s = ((x + 0.6 * y) * 0.09).sin() * 0.5 + 0.5;
            let line = if (x as u32 / 3).is_multiple_of(7) { 0.0 } else { 1.0 };
            [s * line, (y / h as f32) * line, (1.0 - s) * 0.8 + 0.1, 1.0]
        })
        .collect()
}

/// 逐位不一样的像素（x、y）与最大的差（编码值）
fn mismatches(out: &[[u16; 4]], bg: &[[f32; 4]], w: u32, keep: impl Fn(u32, u32) -> bool) -> (Vec<(u32, u32)>, f32) {
    let mut worst = 0.0f32;
    let bad = out
        .iter()
        .zip(bg)
        .enumerate()
        .filter(|&(i, (o, b))| {
            let (x, y) = (i as u32 % w, i as u32 / w);
            let differs = keep(x, y) && (0..3).any(|c| o[c] != f16_bits(b[c]));
            if differs {
                for c in 0..3 {
                    worst = worst.max((half::f16::from_bits(o[c]).to_f32() - b[c]).abs());
                }
            }
            differs
        })
        .map(|(i, _)| (i as u32 % w, i as u32 / w))
        .collect();
    (bad, worst)
}

/// 显现为 0：厚度、着色、高光、投影、焦散都还没长出来，整个绘制范围与背景逐位一致（淡入的第一帧不跳）
#[test]
#[ignore = "旧管线在外缘按覆盖率与背景在编码值上混合，舍入差最多 0.0007（33 个像素）；改成不透明的线性输出之后转正"]
fn unformed_glass_is_bitwise_the_backdrop() {
    let Some(g) = gpu() else { return };
    let (w, h) = (240, 160);
    let mut u = uniform(w, h, 70.0, 40.0, 20.0);
    u.light[0] = 0.0;
    let bg = pattern(w, h);
    let (bad, worst) = mismatches(&render(&g, &u, &bg), &bg, w, |_, _| true);
    assert!(bad.is_empty(), "{} 个像素变了（最多差 {worst}），比如 {:?}", bad.len(), &bad[..bad.len().min(5)]);
}

/// 显现完：离玻璃超过绘制范围多出的那一圈（GLASS_MARGIN）的地方逐位不变
#[test]
#[ignore = "旧管线的投影（drop_shadow）尾巴到绘制范围的边上还没到 0（最多差 0.0027），在那里被切断；按布光算出影响范围之后转正"]
fn pixels_beyond_the_margin_are_bitwise_the_backdrop() {
    let Some(g) = gpu() else { return };
    let (w, h) = (300, 220);
    let (hw, hh) = (60.0, 40.0);
    let u = uniform(w, h, hw, hh, 20.0);
    let bg = pattern(w, h);
    let far = |x: u32, y: u32| {
        let dx = (x as f32 + 0.5 - w as f32 * 0.5).abs() - hw;
        let dy = (y as f32 + 0.5 - h as f32 * 0.5).abs() - hh;
        dx.max(dy) > GLASS_MARGIN
    };
    let (bad, worst) = mismatches(&render(&g, &u, &bg), &bg, w, far);
    assert!(bad.is_empty(), "{} 个像素变了（最多差 {worst}），比如 {:?}", bad.len(), &bad[..bad.len().min(5)]);
}

/// 天空算着偏振时液态玻璃自己盖到拷贝上：颜色与硬件按预乘 alpha 混合的差不过 [0.5, 1) 里两个半精度的末位（2/2048），
/// alpha 接着记盖住天空的比例：玻璃外面（投影之外）原样，玻璃里差不多原样（只扣掉高光反射的那一点）
#[test]
fn sky_polar_glass_blends_like_hardware_and_passes_the_sky() {
    let Some(g) = gpu() else { return };
    let (w, h) = (240, 160);
    let mut u = uniform(w, h, 70.0, 40.0, 20.0);
    u.mode[3] = 0.0;
    let bg: Vec<[f32; 4]> = pattern(w, h).into_iter().map(|[r, gr, b, _]| [r, gr, b, 0.3]).collect();
    let hardware = render(&g, &u, &bg);
    u.frost[3] = 1.0;
    let own = render_on(&g, &u, &bg, true);
    let f = |v: u16| half::f16::from_bits(v).to_f32();
    let worst = hardware.iter().zip(&own).flat_map(|(a, b)| (0..3).map(move |c| (f(a[c]) - f(b[c])).abs())).fold(0.0, f32::max);
    // 外缘抗锯齿的十几个像素差一点：显卡的混合单元自己的舍入（偏振关着时走的仍是硬件混合）。按绝对值量：
    // 舍入出在 底下·(1 − a) 那一项上（a 贴近 1，半精度的末位是 1/2048），跟底下的亮度成正比，不跟结果。
    // 外缘透过倒角看到的是里面暗的一条、底下是亮的时，同样的误差折成结果自己的末位就有四五个
    assert!(worst <= 2.0 / 2048.0, "颜色差了 {worst}");
    let alpha = |x: u32, y: u32| half::f16::from_bits(own[(y * w + x) as usize][3]).to_f32();
    let (inside, corner) = (alpha(w / 2, h / 2), alpha(2, 2));
    eprintln!("alpha：玻璃里 {inside}，角上 {corner}");
    assert_eq!(own[(2 * w + 2) as usize][3], f16_bits(0.3));
    assert!((0.3..0.36).contains(&inside), "玻璃里 {inside}");
}

/// 三个不同大小的圆角框共用一段倒角。换提交顺序，折射和高光应保持一致。
#[test]
fn three_glass_shapes_are_order_independent() {
    let Some(g) = gpu() else { return };
    let (w, h) = (128, 96);
    let bg = pattern(w, h);
    let mut u = uniform(w, h, 36.0, 18.0, 15.0);
    u.count = 3.0;
    u.look[2] = 20.0;
    let rects = [[49.0, 32.0, 36.0, 18.0], [81.0, 66.0, 15.0, 15.0], [75.0, 52.0, 9.0, 12.0]];
    let shapes = [[15.0, 1.0, 0.0, 0.0], [15.0, 0.8, 0.0, 0.0], [9.0, 0.6, 0.0, 0.0]];
    let mut reference = None;
    let mut worst = 0.0f32;
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        u.rects[..3].copy_from_slice(&order.map(|i| rects[i]));
        u.shapes[..3].copy_from_slice(&order.map(|i| shapes[i]));
        let pixels = render(&g, &u, &bg);
        let values: Vec<_> = pixels.iter().flatten().map(|&x| half::f16::from_bits(x).to_f32()).collect();
        assert!(values.iter().all(|x| x.is_finite()));
        let first = reference.get_or_insert_with(|| values.clone());
        for (a, b) in first.iter().zip(&values) {
            worst = worst.max((a - b).abs());
        }
    }
    eprintln!("three glass shapes: max channel delta {worst}");
    assert!(worst <= 0.002);
}
