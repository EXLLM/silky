//! 改磁盘上的着色器：对的换上，有错的接着用旧的、不交给未捕获错误处理（wgpu 默认 panic）。
//! 没有能用的显卡时跳过

use std::time::{Duration, Instant};

use silky_shader::{Hot, Wgsl};

const RED: &str = "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f { return vec4f(f32(i), 0.0, 0.0, 1.0); }\n\
                   @fragment fn fs() -> @location(0) vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }\n";
const GREEN: &str = "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f { return vec4f(f32(i), 0.0, 0.0, 1.0); }\n\
                     @fragment fn fs() -> @location(0) vec4f { return vec4f(0.0, 1.0, 0.0, 1.0); }\n";
/// 语法对、入口点没了：管线建不出来
const NO_ENTRY: &str = "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f { return vec4f(0.0); }\n";
const BROKEN: &str = "@fragment fn fs() -> @location(0) vec4f { return vec4f(1.0 }\n";

fn device() -> Option<wgpu::Device> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some(device)
}

fn pipeline(device: &wgpu::Device, w: &'static Wgsl) -> wgpu::RenderPipeline {
    let module = w.module(device, "test");
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("test"),
        layout: None,
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8Unorm, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// 写进去，等后台线程看到
fn save(path: &std::path::Path, w: &'static Wgsl, text: &str) {
    std::fs::write(path, text).unwrap();
    let start = Instant::now();
    while w.text() != text {
        assert!(start.elapsed() < Duration::from_secs(5), "后台线程没看到改动");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn reload_keeps_old_on_error() {
    assert!(silky_shader::enabled(), "调试构建的测试里热重载应当开着");
    let Some(device) = device() else {
        eprintln!("没有能用的显卡，跳过");
        return;
    };
    // 两个文件：一个从编进去的版本起步，一个启动时磁盘上就是坏的
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("silky_shader_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.wgsl");
    std::fs::write(&path, RED).unwrap();
    let w: &'static Wgsl = Box::leak(Box::new(Wgsl::new(RED, Box::leak(path.to_str().unwrap().to_owned().into_boxed_str()))));

    let mut hot = Hot::new(&device, || pipeline(&device, w));
    assert!(!hot.refresh(&device, || pipeline(&device, w)), "没改过不该重建");

    save(&path, w, GREEN);
    assert!(hot.refresh(&device, || pipeline(&device, w)), "改对了应当换上");
    assert!(!hot.refresh(&device, || pipeline(&device, w)), "同一版只换一次");

    // 有错：不 panic、不换，同一版不再试
    for bad in [BROKEN, NO_ENTRY] {
        save(&path, w, bad);
        assert!(!hot.refresh(&device, || pipeline(&device, w)), "有错的不该换上");
        assert!(!hot.refresh(&device, || pipeline(&device, w)));
    }
    save(&path, w, RED);
    assert!(hot.refresh(&device, || pipeline(&device, w)), "改回来应当换上");

    // 第一次建时磁盘上就是坏的：改用编进去的，之后改好了照样换上
    let broken = dir.join("b.wgsl");
    std::fs::write(&broken, BROKEN).unwrap();
    let b: &'static Wgsl = Box::leak(Box::new(Wgsl::new(GREEN, Box::leak(broken.to_str().unwrap().to_owned().into_boxed_str()))));
    let mut hot_b = Hot::new(&device, || pipeline(&device, b));
    save(&broken, b, RED);
    assert!(hot_b.refresh(&device, || pipeline(&device, b)));

    // 未捕获的错误默认 panic：走到这里说明上面的错都被错误范围接住了
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
