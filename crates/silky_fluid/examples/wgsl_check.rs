//! 检查 WGSL 能不能编译，打印编译器的具体报错（行号、原因）：
//! `cargo run -p silky_fluid --example wgsl_check --release -- <a.wgsl> [b.wgsl …]`。
//! 应用里建管线失败时日志只说“解析出错”，具体原因要这样看

fn main() {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("没有显卡");
    let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("建不了设备");
    // 报错从 get_compilation_info 读，不走默认的 panic
    device.on_uncaptured_error(std::sync::Arc::new(|_| {}));
    let mut failed = false;
    for path in std::env::args().skip(1) {
        let source = std::fs::read_to_string(&path).expect("读不了");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(&path), source: wgpu::ShaderSource::Wgsl(source.into()) });
        let info = pollster::block_on(module.get_compilation_info());
        if info.messages.is_empty() {
            println!("{path}: ok");
        }
        for m in info.messages {
            failed |= m.message_type == wgpu::CompilationMessageType::Error;
            let at = m.location.map(|l| format!("{}:{}", l.line_number, l.line_position)).unwrap_or_default();
            println!("{path}:{at}: {:?}: {}", m.message_type, m.message);
        }
    }
    std::process::exit(i32::from(failed));
}
