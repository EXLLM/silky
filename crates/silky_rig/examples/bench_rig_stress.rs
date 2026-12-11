use std::path::Path;
use std::time::Instant;
use silky_rig::{Model, Puppet, render};

fn bench(name: &str, frames: usize, mut f: impl FnMut()) -> (f64, f64, f64) {
    // warmup
    for _ in 0..3 { f(); }
    let mut times = Vec::with_capacity(frames);
    for _ in 0..frames {
        let t = Instant::now();
        f();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = times.iter().sum::<f64>() / frames as f64;
    println!("{name}: med {:.2} ms | avg {:.2} | p95 {:.2} | max {:.2} | fps {:.0}",
        times[frames / 2], avg, times[(frames as f64 * 0.95) as usize], times[frames - 1], 1000.0 / avg);
    (avg, times[frames / 2], times[frames - 1])
}

fn main() {
    let model_path = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d/Mao/Mao.model3.json")).filter(|p| p.exists());
    let Some(model_path) = model_path else {
        eprintln!("Model not found: run scripts/fetch_live2d_samples.sh");
        std::process::exit(1);
    };
    let model = Model::load(&model_path).expect("load model");
    println!("drawables: {}", model.drawable_count());

    println!("\n== 极限分辨率（单实例, 全线程） ==");
    for &(w, h) in &[(1080u32, 1920u32), (1620, 2880), (2160, 3840), (3240, 5760)] {
        let mut p = Puppet::new(&model);
        p.play(&model, "idle");
        let m = &model;
        let _ = render(m, &p, w, h);
        bench(&format!("render {w}x{h} ({} MP, {:.0} MB buf)", w as u64 * h as u64 / 1_000_000, w as u64 * h as u64 * 4 / 1_048_576), 30, || {
            std::hint::black_box(render(m, &p, w, h));
        });
    }

    println!("\n== 并发实例（模拟 N 个角色同时动+画, 各自 1 线程, 1080x1920） ==");
    let m = std::sync::Arc::new(model);
    for n in [2usize, 4, 8, 16] {
        let mut puppets: Vec<Puppet> = (0..n).map(|_| { let mut p = Puppet::new(&m); p.play(&m, "idle"); p }).collect();
        for _ in 0..3 {
            for p in &mut puppets { p.update(&m, 1.0 / 60.0); std::hint::black_box(render(&m, p, 1080, 1920)); }
        }
        let mut times = Vec::with_capacity(30);
        for _ in 0..30 {
            let t = Instant::now();
            let model_ref: &Model = &m;
            std::thread::scope(|s| {
                let handles: Vec<_> = puppets.iter_mut().map(|p| s.spawn(move || {
                    p.update(model_ref, 1.0 / 60.0);
                    std::hint::black_box(render(model_ref, p, 1080, 1920))
                })).collect();
                for h in handles { std::hint::black_box(h.join().unwrap()); }
            });
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let avg = times.iter().sum::<f64>() / 30.0;
        println!("{n} instances: med {:.2} ms | avg {:.2} | p95 {:.2} | max {:.2} | wall-fps {:.0}",
            times[15], avg, times[28], times[29], 1000.0 / avg);
    }
}
