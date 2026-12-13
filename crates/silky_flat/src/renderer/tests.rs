//! 覆盖率着色器在显卡上的结果与 CPU 上的参考值对照：圆角矩形（shaders.wgsl 里截出那几个函数）与路径（path.wgsl + row_pieces）。
//! 没有可用的显卡（无头的 CI）时跳过

use super::paths::{row_pieces, PathGlobals, PathTile, PATH_DATA_WIDTH};
use super::*;
use crate::geometry::{Point, Px};
use std::sync::Arc;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = crate::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    crate::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

/// 画一个 w×h 的 R32Float 目标并读回：draw 往 pass 里录绘制命令
fn render(device: &wgpu::Device, queue: &wgpu::Queue, [w, h]: [u32; 2], draw: impl FnOnce(&mut wgpu::RenderPass)) -> Vec<f32> {
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let row = (w * 4).next_multiple_of(256);
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            ..Default::default()
        });
        draw(&mut pass);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &out, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = out.slice(..).get_mapped_range().unwrap().to_vec();
    (0..h).flat_map(|y| (0..w).map(move |x| (y, x))).map(|(y, x)| {
        let at = (y * row + x * 4) as usize;
        f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }).collect()
}

fn pipeline(device: &wgpu::Device, src: &str, layout: &wgpu::PipelineLayout, buffers: &[Option<wgpu::VertexBufferLayout>], vs: &str, fs: &str) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(src.into()) });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some(vs), buffers, compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(fs),
            targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::R32Float, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// 圆角矩形（各角横竖半径 rx、ry：左上、右上、右下、左下）与水平线 y（相对中心）的交
fn rrect_row(half: [f64; 2], rx: [f64; 4], ry: [f64; 4], y: f64) -> Option<(f64, f64)> {
    if y.abs() > half[1] {
        return None;
    }
    let side = |k: usize| {
        let dy = y.abs() - (half[1] - ry[k]);
        if rx[k] <= 0.0 || ry[k] <= 0.0 || dy <= 0.0 {
            half[0]
        } else {
            let t = (dy / ry[k]).min(1.0);
            half[0] - rx[k] + rx[k] * (1.0 - t * t).max(0.0).sqrt()
        }
    };
    let (l, r) = if y < 0.0 { (side(0), side(1)) } else { (side(3), side(2)) };
    Some((-l, r))
}

#[test]
fn rounded_rect_coverage_is_the_exact_pixel_area() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    const MAIN: &str = include_str!("shaders.wgsl");
    let a = MAIN.find("// —— 圆角矩形对像素方格的精确覆盖率 ——").expect("覆盖率函数的开头");
    let b = MAIN.find("fn outer_coverage(").expect("覆盖率函数的结尾");
    // 每个用例一块 32×32：中心（块内，带小数）、半宽高、rx、ry
    let cases: [([f32; 2], [f32; 2], [f32; 4], [f32; 4]); 6] = [
        ([16.3, 15.55], [10.2, 7.7], [0.0; 4], [0.0; 4]),
        ([16.5, 16.5], [10.2, 7.7], [1.5; 4], [1.5; 4]),
        ([15.81, 16.17], [12.0, 6.0], [6.0; 4], [6.0; 4]),
        ([16.37, 15.61], [13.0, 9.0], [7.0, 2.0, 5.0, 0.0], [3.0, 6.0, 1.5, 4.0]),
        ([16.4, 16.2], [0.35, 0.2], [0.1; 4], [0.1; 4]),
        ([-330.0, -330.6], [370.0, 370.0], [370.0; 4], [370.0; 4]),
    ];
    let mut body = String::new();
    for (k, (c, h, rx, ry)) in cases.iter().enumerate() {
        body += &format!(
            "if (k == {k}) {{ return vec4<f32>(rrect_coverage(local - vec2<f32>({:?}, {:?}), vec2<f32>({:?}, {:?}), vec4<f32>({:?}, {:?}, {:?}, {:?}), vec4<f32>({:?}, {:?}, {:?}, {:?}))); }}\n",
            c[0], c[1], h[0], h[1], rx[0], rx[1], rx[2], rx[3], ry[0], ry[1], ry[2], ry[3]
        );
    }
    let src = format!(
        "{}\n@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
            let u = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
            return vec4<f32>(u * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
        }}
        @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
            let k = i32(pos.x / 32.0);
            let local = pos.xy - vec2<f32>(f32(k) * 32.0, 0.0);
            {body}
            return vec4<f32>(0.0);
        }}",
        &MAIN[a..b]
    );
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[], immediate_size: 0 });
    let pipe = pipeline(&device, &src, &layout, &[], "vs", "fs");
    let w = 32 * cases.len() as u32;
    let got = render(&device, &queue, [w, 32], |pass| {
        pass.set_pipeline(&pipe);
        pass.draw(0..4, 0..1);
    });
    let mut worst: f64 = 0.0;
    for (k, (c, h, rx, ry)) in cases.iter().enumerate() {
        let (half, rx, ry) = ([h[0] as f64, h[1] as f64], rx.map(f64::from), ry.map(f64::from));
        for j in 0..32 {
            for i in 0..32 {
                // 参考值：横向精确，竖向 1024 行
                let (x0, y0) = (i as f64 - c[0] as f64, j as f64 - c[1] as f64);
                let mut area = 0.0;
                for r in 0..1024 {
                    if let Some((l, rr)) = rrect_row(half, rx, ry, y0 + (r as f64 + 0.5) / 1024.0) {
                        area += (rr.min(x0 + 1.0) - l.max(x0)).max(0.0);
                    }
                }
                let e = (got[j * w as usize + k * 32 + i] as f64 - area / 1024.0).abs();
                worst = worst.max(e);
            }
        }
    }
    assert!(worst * 255.0 < 0.5, "最大误差 {:.3}/255", worst * 255.0);
}

/// 阴影用的 erf2（shaders.wgsl 里截出来）在 [-4, 4] 上与 f64 的参考值对照
#[test]
fn shadow_erf_is_accurate() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    const MAIN: &str = include_str!("shaders.wgsl");
    let a = MAIN.find("fn erf2(").expect("erf2 的开头");
    let b = MAIN.find("fn shadow_reach(").expect("erf2 的结尾");
    const W: u32 = 2048;
    let x_at = |i: u32| (i as f64 + 0.5) / W as f64 * 8.0 - 4.0;
    let src = format!(
        "{}\n@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
            let u = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
            return vec4<f32>(u * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
        }}
        @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
            return vec4<f32>(erf2(vec2<f32>(pos.x / {W}.0 * 8.0 - 4.0)).x);
        }}",
        &MAIN[a..b]
    );
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[], immediate_size: 0 });
    let pipe = pipeline(&device, &src, &layout, &[], "vs", "fs");
    let got = render(&device, &queue, [W, 1], |pass| {
        pass.set_pipeline(&pipe);
        pass.draw(0..4, 0..1);
    });
    // 参考值：erf(x) = 2/√π · e^(−x²) · Σ 2ⁿ x^(2n+1) / (1·3·…·(2n+1))，各项同号，不会相消
    let erf = |x: f64| {
        let (mut term, mut sum) = (x, x);
        for n in 1..200 {
            term *= 2.0 * x * x / (2 * n + 1) as f64;
            sum += term;
        }
        2.0 / std::f64::consts::PI.sqrt() * (-x * x).exp() * sum
    };
    let worst = (0..W).map(|i| (got[i as usize] as f64 - erf(x_at(i))).abs()).fold(0.0, f64::max);
    assert!(worst < 2e-6, "最大误差 {worst:e}");
}

/// 字的粗细曲线写了两份：着色器里画字（shaders.wgsl 的 bias_at），CPU 上给模糊的字形先过一遍（globals.rs 的 text_bias_at）。
/// 两份逐点对照，亮度也取到 [0, 1] 外面
#[test]
fn text_bias_is_the_same_on_cpu_and_gpu() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    const MAIN: &str = include_str!("shaders.wgsl");
    let cut = &MAIN[MAIN.find("fn bias_at(").expect("bias_at 的开头")..MAIN.find("fn text_alpha(").expect("bias_at 的结尾")];
    let [k0, k1, k2, k3] = super::globals::TEXT_BIAS;
    let cut = cut.replace("g.text_bias", &format!("vec4<f32>({k0:?}, {k1:?}, {k2:?}, {k3:?})"));
    const W: u32 = 1024;
    let b_at = |i: u32| (i as f32 + 0.5) / W as f32 * 1.2 - 0.1;
    let src = format!(
        "{cut}\n@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
            let u = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
            return vec4<f32>(u * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
        }}
        @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
            return vec4<f32>(bias_at(pos.x / {W}.0 * 1.2 - 0.1));
        }}"
    );
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[], immediate_size: 0 });
    let pipe = pipeline(&device, &src, &layout, &[], "vs", "fs");
    let got = render(&device, &queue, [W, 1], |pass| {
        pass.set_pipeline(&pipe);
        pass.draw(0..4, 0..1);
    });
    let worst = (0..W).map(|i| (got[i as usize] - super::globals::text_bias_at(b_at(i))).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-5, "最大差 {worst:e}");
}

/// shaders.wgsl 里覆盖率与阴影那两截，加一个铺满 [w, h] 目标的四边形；fs 里 p 是像素中心
fn shadow_shader(body: &str) -> String {
    const MAIN: &str = include_str!("shaders.wgsl");
    let cov = &MAIN[MAIN.find("// 圆角矩形的有向距离").expect("覆盖率的开头")..MAIN.find("// —— 灰度抗锯齿字的粗细").expect("覆盖率的结尾")];
    let sh = &MAIN[MAIN.find("// —— 阴影：圆角矩形与高斯核的卷积").expect("阴影的开头")..MAIN.find("// 上下的软裁切").expect("阴影的结尾")];
    format!(
        "{cov}\n{sh}\n@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
            let u = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
            return vec4<f32>(u * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
        }}
        @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
            let p = pos.xy;
            return vec4<f32>({body});
        }}"
    )
}

fn erf64(x: f64) -> f64 {
    if x.abs() > 6.0 {
        return x.signum();
    }
    // 同 shadow_erf_is_accurate 的级数，各项同号
    let (mut term, mut sum) = (x, x);
    for n in 1..400 {
        term *= 2.0 * x * x / (2 * n + 1) as f64;
        sum += term;
        if term.abs() < 1e-17 * sum.abs() {
            break;
        }
    }
    2.0 / std::f64::consts::PI.sqrt() * (-x * x).exp() * sum
}

/// 圆角矩形（中心在原点，半宽 hx、半高 hy，圆角 r：左上、右上、右下、左下）与高斯（σ = s）卷积在 (px, py) 处的精确值：
/// 竖着按行积分，在各角圆角带的端点分段；贴着顶边、底边的那几段缩进是 √ 形，换元 y = a + (b − a)u² 往边上加密，每 σ/4 一小段取 8 个 Gauss–Legendre 点
fn exact_shadow(px: f64, py: f64, hx: f64, hy: f64, r: [f64; 4], s: f64) -> f64 {
    let inset = |r: f64, d: f64| if d < r { r - (d * (2.0 * r - d)).max(0.0).sqrt() } else { 0.0 };
    let k = std::f64::consts::FRAC_1_SQRT_2 / s;
    let row = |y: f64| {
        let (dt, db) = (y + hy, hy - y);
        let x0 = -hx + inset(r[0], dt).max(inset(r[3], db));
        let x1 = hx - inset(r[1], dt).max(inset(r[2], db));
        0.5 * (erf64((x1 - px) * k) - erf64((x0 - px) * k)) * (-(py - y) * (py - y) / (2.0 * s * s)).exp() / ((2.0 * std::f64::consts::PI).sqrt() * s)
    };
    const GL8: [(f64, f64); 8] = [
        (-0.9602898564975363, 0.1012285362903763),
        (-0.7966664774136267, 0.2223810344533745),
        (-0.5255324099163290, 0.3137066458778873),
        (-0.1834346424956498, 0.3626837833783620),
        (0.1834346424956498, 0.3626837833783620),
        (0.5255324099163290, 0.3137066458778873),
        (0.7966664774136267, 0.2223810344533745),
        (0.9602898564975363, 0.1012285362903763),
    ];
    let (lo, hi) = ((-hy).max(py - 9.0 * s), hy.min(py + 9.0 * s));
    if hi <= lo {
        return 0.0;
    }
    let mut cuts = vec![lo, hi];
    cuts.extend([-hy + r[0], -hy + r[1], hy - r[3], hy - r[2]].into_iter().filter(|&c| c > lo && c < hi));
    cuts.sort_by(f64::total_cmp);
    let mut sum = 0.0;
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        // 贴着顶边的往 a 加密，贴着底边的往 b 加密
        let (from_top, from_bottom) = (a <= -hy, b >= hy);
        let n = ((b - a) / (0.25 * s)).ceil().max(4.0) as usize;
        for j in 0..n {
            let (u0, u1) = (j as f64 / n as f64, (j + 1) as f64 / n as f64);
            for &(z, wt) in &GL8 {
                let u = 0.5 * (u0 + u1) + 0.5 * (u1 - u0) * z;
                let (y, dy) = if from_top && !from_bottom {
                    (a + (b - a) * u * u, 2.0 * (b - a) * u)
                } else if from_bottom && !from_top {
                    (b - (b - a) * u * u, 2.0 * (b - a) * u)
                } else {
                    (a + (b - a) * u, b - a)
                };
                sum += 0.5 * (u1 - u0) * wt * dy * row(y);
            }
        }
    }
    sum
}

/// 阴影与 f64 的精确卷积对照（σ 换成 σ_eff）：各种大小、σ 与圆角之比、四角不同的半径，靠近圆角的像素多抽
#[test]
fn shadow_matches_the_exact_convolution() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[], immediate_size: 0 });
    // 宽、高、圆角（左上、右上、右下、左下）、σ（设备像素）
    let scenes: [(f32, f32, [f32; 4], f32); 9] = [
        (80.0, 32.0, [8.0; 4], 4.0),
        (300.0, 200.0, [12.0; 4], 7.0),
        (800.0, 600.0, [16.0; 4], 24.0),
        (24.0, 24.0, [12.0; 4], 2.0),
        (120.0, 36.0, [10.0, 10.0, 0.0, 0.0], 6.0),
        (400.0, 300.0, [24.0; 4], 36.0),
        (200.0, 40.0, [20.0; 4], 1.0),
        (40.0, 24.0, [12.0, 0.0, 4.0, 12.0], 3.0),
        (60.0, 30.0, [10.0; 4], 0.5),
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rand = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % u64::from(n)) as u32
    };
    let mut worst = (0.0f64, 0usize, 0u32, 0u32);
    for (si, &(w, h, r, sigma)) in scenes.iter().enumerate() {
        let g = 3.0 * sigma + 2.0;
        let (tw, th) = ((w + 2.0 * g).ceil() as u32, (h + 2.0 * g).ceil() as u32);
        let src = shadow_shader(&format!(
            "shadow_alpha(p, vec4<f32>({g}, {g}, {w}, {h}), vec4<f32>({}, {}, {}, {}), {sigma})",
            r[0], r[1], r[2], r[3]
        ));
        let pipe = pipeline(&device, &src, &layout, &[], "vs", "fs");
        let got = render(&device, &queue, [tw, th], |pass| {
            pass.set_pipeline(&pipe);
            pass.draw(0..4, 0..1);
        });
        let s = (f64::from(sigma).powi(2) + 1.0 / 12.0).sqrt();
        let near = ((g + r.iter().copied().fold(0.0, f32::max)) as f64 + 4.0 * s) as u32 + 2;
        for i in 0..400 {
            // 一半随便抽，一半抽在左上、右下两个角附近
            let (x, y) = match i % 4 {
                0 | 1 => (rand(tw), rand(th)),
                2 => (rand(near.min(tw)), rand(near.min(th))),
                _ => (tw - 1 - rand(near.min(tw)), th - 1 - rand(near.min(th))),
            };
            let (cx, cy) = (f64::from(x) + 0.5 - f64::from(g + w / 2.0), f64::from(y) + 0.5 - f64::from(g + h / 2.0));
            let want = exact_shadow(cx, cy, f64::from(w / 2.0), f64::from(h / 2.0), r.map(f64::from), s);
            let e = (f64::from(got[(y * tw + x) as usize]) - want).abs();
            if e > worst.0 {
                worst = (e, si, x, y);
            }
        }
    }
    assert!(worst.0 * 255.0 < 0.25, "最大误差 {:.3}/255（第 {} 个场景，像素 {}, {}）", worst.0 * 255.0, worst.1, worst.2, worst.3);
}

/// 挖空的阴影：洞是元素本身，不跟着阴影挪。以前洞挪了 (dx, dy)：元素正下方最深的那条被挖掉，元素顶上一条反而压暗
#[test]
fn hollow_shadow_hole_is_the_element_itself() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[], immediate_size: 0 });
    // 元素在 (40, 40) 起 200×100，阴影往下挪 10、σ = 6
    let src = shadow_shader(
        "shadow_alpha(p, vec4<f32>(40.0, 50.0, 200.0, 100.0), vec4<f32>(12.0), 6.0) * outside_box(p, vec4<f32>(40.0, 50.0, 200.0, 100.0), vec4<f32>(12.0), 0.0, vec2<f32>(0.0, 10.0))",
    );
    let pipe = pipeline(&device, &src, &layout, &[], "vs", "fs");
    let got = render(&device, &queue, [280, 200], |pass| {
        pass.set_pipeline(&pipe);
        pass.draw(0..4, 0..1);
    });
    let at = |x: usize, y: usize| got[y * 280 + x];
    assert_eq!(at(140, 44), 0.0, "元素顶上一条（在挪过的阴影里、元素里面）不该压暗");
    assert_eq!(at(140, 120), 0.0, "元素中间");
    assert!(at(140, 142) > 0.6, "元素正下方（阴影最深处）被挖掉了：{}", at(140, 142));
    assert!(at(140, 36) < 0.05, "元素上方是阴影外面：{}", at(140, 36));
}

#[test]
fn path_coverage_matches_the_exact_area_of_the_outline() {
    use crate::path::{LineCap, LineJoin, Sketch, StrokeOptions};
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    // 两笔交叉的 X 加一条斜线，放在相邻的两块里（块外的辅助像素读到别的块的数据也不能卡住）
    let opts = StrokeOptions::default().with_line_width(1.3).with_line_cap(LineCap::Round).with_line_join(LineJoin::Round);
    let mut pb = Sketch::new();
    pb.move_to(Point::new(Px(3.2), Px(3.7)));
    pb.line_to(Point::new(Px(16.6), Px(17.1)));
    pb.move_to(Point::new(Px(16.9), Px(3.3)));
    pb.line_to(Point::new(Px(3.4), Px(16.8)));
    pb.move_to(Point::new(Px(2.0), Px(10.4)));
    pb.line_to(Point::new(Px(18.3), Px(12.9)));
    let path = pb.stroke(&opts).unwrap();
    let (tw, th) = (21u32, 21u32);
    let mut texels: Vec<[u32; 4]> = Vec::new();
    let mut tiles = Vec::new();
    for t in 0..2u32 {
        let head = texels.len();
        let rows = th as usize;
        let mut cursor = vec![0u32; rows];
        for e in path.edges.iter() {
            row_pieces(*e, rows, |j, _, _, _| cursor[j] += 1);
        }
        let mut next = (head + rows) as u32;
        texels.resize(head + rows, [0; 4]);
        for (j, c) in cursor.iter_mut().enumerate() {
            texels[head + j] = [next, *c, 0, 0];
            (*c, next) = (next, next + *c);
        }
        texels.resize(next as usize, [0; 4]);
        for e in path.edges.iter() {
            row_pieces(*e, rows, |j, xs, xe, dy| {
                texels[cursor[j] as usize] = [xs.to_bits(), xe.to_bits(), dy.to_bits(), 0];
                cursor[j] += 1;
            });
        }
        tiles.push(PathTile { rect: [(t * tw) as f32, 0.0, tw as f32, th as f32], head: head as u32 });
    }
    let rows = (texels.len() as u32).div_ceil(PATH_DATA_WIDTH);
    texels.resize((rows * PATH_DATA_WIDTH) as usize, [0; 4]);
    let data = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: PATH_DATA_WIDTH, height: rows, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &data, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(PATH_DATA_WIDTH * 16), rows_per_image: None },
        wgpu::Extent3d { width: PATH_DATA_WIDTH, height: rows, depth_or_array_layers: 1 },
    );
    let size = [2 * tw, th];
    let globals = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    queue.write_buffer(&globals, 0, bytemuck::bytes_of(&PathGlobals { size: [size[0] as f32, size[1] as f32], pad: [0.0; 2] }));
    let tile_buf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    queue.write_buffer(&tile_buf, 0, bytemuck::cast_slice(&tiles));
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
        ],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&data.create_view(&Default::default())) },
        ],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Uint32];
    let buffers = [Some(wgpu::VertexBufferLayout { array_stride: size_of::<PathTile>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &attrs })];
    let pipe = pipeline(&device, include_str!("path.wgsl"), &layout, &buffers, "vs_path", "fs_path");
    let got = render(&device, &queue, size, |pass| {
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &group, &[]);
        pass.set_vertex_buffer(0, tile_buf.slice(..));
        pass.draw(0..4, 0..2);
    });
    // 参考值：同一圈边在像素方格里的环绕数积分（f64）
    let reference = |x0: f64, y0: f64| -> f64 {
        let mut acc = 0.0;
        for e in path.edges.iter() {
            let [ax, ay, bx, by] = e.map(|v| v as f64);
            let (ys, ye) = ((ay.min(by) - y0).max(0.0), (ay.max(by) - y0).min(1.0));
            if ys >= ye {
                continue;
            }
            // 这一段上把 x 细分 4096 份数值积分 clamp(x(y) − x0, 0, 1)
            let n = 4096;
            let mut s = 0.0;
            for q in 0..n {
                let y = y0 + ys + (ye - ys) * (q as f64 + 0.5) / n as f64;
                s += (ax + (bx - ax) * (y - ay) / (by - ay) - x0).clamp(0.0, 1.0);
            }
            acc += s * (ye - ys) / n as f64 * if by > ay { 1.0 } else { -1.0 };
        }
        acc.abs().min(1.0)
    };
    let mut worst: f64 = 0.0;
    let mut total = [0.0; 2];
    for t in 0..2 {
        for j in 0..th {
            for i in 0..tw {
                let g = got[(j * size[0] + t * tw + i) as usize] as f64;
                worst = worst.max((g - reference(i as f64, j as f64)).abs());
                total[t as usize] += g;
            }
        }
    }
    assert!(worst < 1e-3, "最大误差 {worst}");
    assert_eq!(total[0], total[1], "两块画的是同一条路径");
}

/// w×h 的 Bgra8Unorm 贴图（带一整串 mipmap），第 0 级写入 bytes，再在显卡上做出其余各级（mips.rs）
fn mipmapped_texture(device: &Arc<wgpu::Device>, queue: &wgpu::Queue, [w, h]: [u32; 2], bytes: &[u8]) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: mip_levels(w, h),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    queue.write_texture(texture.as_image_copy(), bytes, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: None }, wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });
    let mut encoder = device.create_command_encoder(&Default::default());
    generate_mips(device, &mut encoder, &texture);
    queue.submit([encoder.finish()]);
    texture
}

/// 读回贴图的第 level 级（BGRA 字节，按行紧排）
fn read_level(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture, level: u32) -> Vec<u8> {
    let (w, h) = ((texture.width() >> level).max(1), (texture.height() >> level).max(1));
    let row = (w * 4).next_multiple_of(256);
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture, mip_level: level, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &out, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = out.slice(..).get_mapped_range().unwrap().to_vec();
    (0..h).flat_map(|y| bytes[(y * row) as usize..(y * row + w * 4) as usize].to_vec()).collect()
}

/// 每一级都是上一级按三角形核（半径一个目标纹素，偶数边长时为 [1, 3, 3, 1] / 8）的加权平均，出界的纹素不算
#[test]
fn mipmaps_are_tent_filtered_from_the_level_above() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    let device = Arc::new(device);
    let (w, h) = (7u32, 5u32);
    let mut seed = 12345u32;
    let bytes: Vec<u8> = (0..w * h * 4)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        })
        .collect();
    let texture = mipmapped_texture(&device, &queue, [w, h], &bytes);
    assert_eq!(texture.mip_level_count(), 3);
    let mut above: Vec<f64> = bytes.iter().map(|&b| f64::from(b) / 255.0).collect();
    let (mut sw, mut sh) = (w as usize, h as usize);
    for level in 1..texture.mip_level_count() {
        let (dw, dh) = ((sw / 2).max(1), (sh / 2).max(1));
        let (kx, ky) = (sw as f64 / dw as f64, sh as f64 / dh as f64);
        let tent = |i: usize, o: usize, k: f64| (1.0 - ((i as f64 + 0.5) - (o as f64 + 0.5) * k).abs() / k).max(0.0);
        let mut want = vec![0.0; dw * dh * 4];
        for y in 0..dh {
            for x in 0..dw {
                let mut total = 0.0;
                for sy in 0..sh {
                    for sx in 0..sw {
                        let wt = tent(sx, x, kx) * tent(sy, y, ky);
                        total += wt;
                        for c in 0..4 {
                            want[(y * dw + x) * 4 + c] += above[(sy * sw + sx) * 4 + c] * wt;
                        }
                    }
                }
                for c in 0..4 {
                    want[(y * dw + x) * 4 + c] /= total;
                }
            }
        }
        let got = read_level(&device, &queue, &texture, level);
        // 每一级都量化成 8 位（显卡转 8 位时的舍入允许差一级），再往下算的参考值也从量化后的这一级接着算
        for (i, (&g, &v)) in got.iter().zip(&want).enumerate() {
            assert!((f64::from(g) - v * 255.0).abs() <= 1.0, "第 {level} 级第 {i} 个分量：{g} 对 {:.3}", v * 255.0);
        }
        above = got.iter().map(|&b| f64::from(b) / 255.0).collect();
        (sw, sh) = (dw, dh);
    }
}

/// 带 mipmap 的图缩小显示（shaders.wgsl 的 sample_scaled，截出来单独画）：
/// 渐变按像素的覆盖范围取平均、常量原样、比像素细得多的条纹不出摩尔纹
#[test]
fn scaled_images_are_filtered_by_their_footprint() {
    let _gpu = crate::check::gpu();
    let Some((device, queue)) = device() else { return };
    let device = Arc::new(device);
    const MAIN: &str = include_str!("shaders.wgsl");
    let a = MAIN.find("// 三角形滤波").expect("tent_pair 的开头");
    let b = MAIN.find("@fragment\nfn fs_main").expect("sample_scaled 的结尾");
    let n = 512u32;
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
        ],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    // 画成 out×out：一个像素盖着 n / out 个纹素
    let draw = |value: &dyn Fn(u32, u32) -> f64, out: u32| {
        let bytes: Vec<u8> = (0..n * n).flat_map(|i| [0, 0, (value(i % n, i / n) * 255.0).round() as u8, 255]).collect();
        let texture = mipmapped_texture(&device, &queue, [n, n], &bytes);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&texture.create_view(&Default::default())) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let src = format!(
            "struct V {{ uv: vec4<f32>, bounds: vec4<f32> }}
            @group(0) @binding(0) var t_aux: texture_2d<f32>;
            @group(0) @binding(1) var s_linear: sampler;
            {}
            @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
                let u = vec2<f32>(f32(i & 1u), f32((i >> 1u) & 1u));
                return vec4<f32>(u * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
            }}
            @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
                var v: V;
                v.uv = vec4<f32>(0.0, 0.0, 1.0, 1.0);
                v.bounds = vec4<f32>(0.0, 0.0, {out}.0, {out}.0);
                return vec4<f32>(sample_scaled(v, pos.xy / {out}.0).r);
            }}",
            &MAIN[a..b]
        );
        let pipe = pipeline(&device, &src, &layout, &[], "vs", "fs");
        render(&device, &queue, [out, out], |pass| {
            pass.set_pipeline(&pipe);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..4, 0..1);
        })
    };
    for out in [500u32, 341, 256, 155, 97, 23] {
        let k = n as f64 / out as f64;
        let flat = draw(&|_, _| 0.7, out);
        assert!(flat.iter().all(|v| (f64::from(*v) - 0.7).abs() < 1.0 / 255.0), "常量 {out}");
        // 横向渐变：像素中心对应的位置（离两端一点距离，免得夹在边上）
        let ramp = draw(&|x, _| f64::from(x) / f64::from(n - 1), out);
        // 边上的纹素按夹边取，各级 mipmap 的边都偏一点：离边几个像素之外再比
        let margin = 3;
        for x in margin..out - margin {
            let want = ((f64::from(x) + 0.5) * k - 0.5) / f64::from(n - 1);
            let got = f64::from(ramp[(out / 2 * out + x) as usize]);
            assert!((got - want).abs() < 2.0 / 255.0, "渐变 {out}：x={x} 得 {got:.4}，要 {want:.4}");
        }
        // 周期 3 纹素的竖条（两暗一亮）：缩小之后只剩平均的 1/3，残留的起伏有限
        let stripes = draw(&|x, _| if x % 3 == 2 { 1.0 } else { 0.0 }, out);
        // 起伏（最亮减最暗）：在 CPU 上缩（image 的 Triangle / CatmullRom）缩到 155 时是 0.094 / 0.078，这里是 0.16
        // （大半是 mipmap 本身折叠进来的，锐化只添了 0.03），缩到 97 时是 0.039 / 0.043 对 0.059
        if k >= 3.0 {
            let (lo, hi) = stripes.iter().fold((1.0f32, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
            let mean = stripes.iter().map(|&v| f64::from(v)).sum::<f64>() / stripes.len() as f64;
            assert!(hi - lo < 0.17 && (mean - 1.0 / 3.0).abs() < 0.01, "条纹 {out}：{lo:.3}..{hi:.3}，平均 {mean:.3}");
        }
    }
}

/// 绑定组缓存：一帧轮流用到好几份（一屏的玻璃各有自己的光照图）时第二帧起全部命中；满了顶掉的是最久没用到的
#[test]
fn bind_cache_keeps_a_screenful_and_evicts_the_least_recent() {
    let _gpu = crate::check::gpu();
    let Some((device, _queue)) = device() else { return };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
        ],
    });
    let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 256, usage: wgpu::BufferUsages::UNIFORM, mapped_at_creation: false });
    let views: Vec<wgpu::TextureView> = (0..BindCache::MAX + 1)
        .map(|_| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        })
        .collect();
    let make = |v: &wgpu::TextureView| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(v) }],
        })
    };
    let run = || {
        let mut cache = BindCache::default();
        let made = std::cell::Cell::new(0);
        let mut get = |v: &wgpu::TextureView| {
            cache.get(&buffer, v, || {
                made.set(made.get() + 1);
                make(v)
            });
        };
        // 一帧六份，连着三帧
        for _ in 0..3 {
            views[..6].iter().for_each(&mut get);
        }
        let first = made.replace(0);
        // 填满，再用一次最早的那份：多出来的一份顶掉的是第二早的
        views[..BindCache::MAX].iter().for_each(&mut get);
        for k in [0, BindCache::MAX, 0, 1] {
            get(&views[k]);
        }
        (first, made.get())
    };
    // 别的测试同时在换贴图，缓存会整个作废：没被打断的那一次才算
    let (first, then) = loop {
        let before = super::custom::texture_generation();
        let out = run();
        if before == super::custom::texture_generation() {
            break out;
        }
    };
    assert_eq!(first, 6, "第二帧起都命中");
    assert_eq!(then, BindCache::MAX - 6 + 2, "满了以后：新的一份、被顶掉的第二早的那份要重建，刚用过的最早那份不用");
}
