//! 把模型画成 PNG 看看：cargo run --example render_png -- <model3.json> <输出.png> [宽] [秒数] [动作组]
use std::path::Path;

use silky_rig::{render, Model, Puppet};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("用法：render_png <模型描述文件> <输出.png> [宽] [秒数] [动作组]");
        std::process::exit(2);
    }
    let t = std::time::Instant::now();
    let model = Model::load(Path::new(&args[1])).unwrap_or_else(|e| panic!("读不了模型：{e}"));
    let loaded = t.elapsed();
    let w: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(400);
    let secs: f32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let mut p = Puppet::new(&model);
    if let Some(g) = args.get(5) {
        p.play(&model, g);
    }
    let frames = (secs * 60.0) as usize;
    let t = std::time::Instant::now();
    p.update(&model, 0.0);
    for _ in 0..frames {
        p.update(&model, 1.0 / 60.0);
    }
    let per = t.elapsed() / (frames as u32 + 1);
    let h = (w as f32 / model.aspect()).round() as u32;
    let bgra = render(&model, &p, w, h);
    let rgba: Vec<u8> = bgra.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, a]| [r, g, b, a]).collect();
    image::save_buffer(&args[2], &rgba, w, h, image::ColorType::Rgba8).unwrap();
    println!("网格 {}，载入 {loaded:?}，每帧形变 {per:?}，组 {:?}，表情 {:?}", model.drawable_count(), model.motion_groups().collect::<Vec<_>>(), model.expressions().collect::<Vec<_>>());
}
