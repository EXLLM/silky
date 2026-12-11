use std::path::Path;
use std::time::Instant;
use silky_rig::{Model, Puppet, render};

fn main() {
    println!("=== Silky-AI 3.1 2D Rig (Release) Micro-Benchmark ===");
    let model_path = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d/Mao/Mao.model3.json")).filter(|p| p.exists());
    let Some(model_path) = model_path else {
        eprintln!("Model not found: run scripts/fetch_live2d_samples.sh");
        std::process::exit(1);
    };

    // 1. Model Load Time
    let t0 = Instant::now();
    let model = Model::load(&model_path).expect("Failed to load 2D Rig model");
    let load_time = t0.elapsed();
    println!("Model Load Time: {:.2} ms", load_time.as_secs_f64() * 1000.0);
    println!("Drawables count: {}", model.drawable_count());
    let bounds = model.bounds();
    println!("Model bounds: [{:.1}, {:.1}, {:.1}, {:.1}], aspect: {:.3}", bounds[0], bounds[1], bounds[2], bounds[3], model.aspect());

    // 2. Motion / Physics / Kinematics update benchmark
    let mut puppet = Puppet::new(&model);
    puppet.play(&model, "idle");

    let num_frames = 200;
    let mut update_times = Vec::with_capacity(num_frames);
    for _ in 0..num_frames {
        let t = Instant::now();
        puppet.update(&model, 1.0 / 60.0);
        update_times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    update_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg_update = update_times.iter().sum::<f64>() / num_frames as f64;
    let med_update = update_times[num_frames / 2];
    let p95_update = update_times[(num_frames as f64 * 0.95) as usize];
    println!("\n[Puppet Update (Kinematics, Physics, Motions) - 200 frames]");
    println!("  Min: {:.3} ms | Median: {:.3} ms | Avg: {:.3} ms | P95: {:.3} ms", update_times[0], med_update, avg_update, p95_update);

    // 3. Software Rasterization across resolutions
    let resolutions = [(320, 480), (600, 900), (1080, 1920)];

    for &(w, h) in &resolutions {
        let mut render_times = Vec::with_capacity(num_frames);
        let mut total_bytes = 0;
        // Warmup
        for _ in 0..5 {
            puppet.update(&model, 1.0 / 60.0);
            let buf = render(&model, &puppet, w, h);
            total_bytes = buf.len();
        }

        for _ in 0..num_frames {
            puppet.update(&model, 1.0 / 60.0);
            let t = Instant::now();
            let buf = render(&model, &puppet, w, h);
            let dur = t.elapsed().as_secs_f64() * 1000.0;
            render_times.push(dur);
            total_bytes = buf.len();
        }

        render_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let avg_render = render_times.iter().sum::<f64>() / num_frames as f64;
        let med_render = render_times[num_frames / 2];
        let p95_render = render_times[(num_frames as f64 * 0.95) as usize];
        let max_render = render_times[num_frames - 1];
        let theoretical_fps = 1000.0 / avg_render;

        println!("\n[CPU Software Rasterization: {}x{} ({} pixels, {:.1} MB frame buffer)]", w, h, w * h, total_bytes as f64 / 1024.0 / 1024.0);
        println!("  Min:    {:.2} ms", render_times[0]);
        println!("  Median: {:.2} ms", med_render);
        println!("  Avg:    {:.2} ms", avg_render);
        println!("  P95:    {:.2} ms", p95_render);
        println!("  Max:    {:.2} ms", max_render);
        println!("  Single-core Max Render FPS: {:.1} fps", theoretical_fps);
    }
}
