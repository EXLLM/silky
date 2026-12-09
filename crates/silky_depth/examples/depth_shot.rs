//! cargo run --release -p silky_depth --example depth_shot -- 权重.safetensors 图片 输出.png [原始输出.f32]
//! 第四个参数给了的话，另存一份模型的原始输出（输入大小的 f32，小端，按行），拿去与参考实现对照
use std::time::Instant;

use image::imageops::FilterType;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (weights, input, output, raw) = match &args[1..] {
        [w, i, o] => (w, i, o, None),
        [w, i, o, r] => (w, i, o, Some(r)),
        _ => {
            eprintln!("用法：depth_shot 权重.safetensors 图片 输出.png [原始输出.f32]");
            std::process::exit(2);
        }
    };
    let t = Instant::now();
    let model = silky_depth::Model::load(weights.as_ref()).expect("读权重");
    eprintln!("读权重、建设备 {:?}", t.elapsed());
    // 输入是 518×518 的裸 RGB（参考实现用的同一份）时直接用
    let (rgb, size) = if input.ends_with(".rgb") {
        (std::fs::read(input).unwrap(), (518, 518))
    } else {
        let img = image::open(input).expect("读图");
        let size = silky_depth::input_size(img.width(), img.height());
        (img.resize_exact(size.0, size.1, FilterType::CatmullRom).to_rgb8().into_raw(), size)
    };
    let k = 518.0 / size.0.max(size.1) as f32;
    let out = [(size.0 as f32 * k).round() as u32, (size.1 as f32 * k).round() as u32];
    for _ in 0..3 {
        let t = Instant::now();
        let d = model.estimate(&rgb, size, out).expect("推理");
        eprintln!("推理 {}×{} {:?}", size.0, size.1, t.elapsed());
        let px: Vec<u16> = d.values.iter().map(|v| (v * 65535.0) as u16).collect();
        image::ImageBuffer::<image::Luma<u16>, _>::from_raw(d.width, d.height, px).unwrap().save(output).unwrap();
    }
    if let Some(raw) = raw {
        let v = model.infer(&rgb, size).expect("推理");
        std::fs::write(raw, v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        // 送进模型的那份输入也存下（参考实现读同一份）
        std::fs::write(format!("{raw}.{}x{}.rgb", size.0, size.1), &rgb).unwrap();
    }
}
