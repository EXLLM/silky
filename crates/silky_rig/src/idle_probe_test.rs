//! 舞台上待机、说话时网格动得有多快：按形体图的格算，人物受光要不要每帧重做形体（silky_sky 的 actor.rs）。
//! 模型路径由 SILKY_PROBE_MODELS 给（冒号分隔），没给时跳过。
//! cargo test -p silky_rig --release idle_probe -- --ignored --nocapture

use super::*;

/// 人物高度上有几格：显示高 ≥ 1024 时形体图长边 256 格盖住连留边 1.12 倍的人物高，512 时是 512 / 4
const CELLS_PER_HEIGHT: [f32; 2] = [256.0 / 1.12, 128.0];
const EPS: [f32; 3] = [0.25, 0.5, 1.0];
const FPS: f32 = 60.0;
const SECONDS: f32 = 60.0;

struct Snap {
    verts: Vec<Vec<f32>>,
    visible: Vec<bool>,
    opacity: Vec<f32>,
    seq: Vec<usize>,
}

fn snap(p: &Puppet) -> Snap {
    Snap {
        verts: p.pose.draws.iter().map(|d| d.vertices().to_vec()).collect(),
        visible: p.pose.draws.iter().map(|d| d.visible()).collect(),
        opacity: p.pose.draws.iter().map(|d| d.opacity).collect(),
        seq: p.seq.clone(),
    }
}

/// 与 base 比，可见网格的顶点最大位移（画布单位）及位移超过 lim 的顶点包围盒。forced 与 GpuRenderer::shape_shift 同一个规则：
/// 显隐、次序变了，或不透明度跨过 0.5、变了 0.25 以上
fn diff(base: &Snap, now: &Snap, lim: f32) -> (f32, Option<[f32; 4]>, bool) {
    let mut worst = 0.0f32;
    let mut bb: Option<[f32; 4]> = None;
    let forced = base.visible != now.visible || base.seq != now.seq || base.opacity.iter().zip(&now.opacity).any(|(a, b)| (*a >= 0.5) != (*b >= 0.5) || (a - b).abs() > 0.25);
    for (i, (a, b)) in base.verts.iter().zip(&now.verts).enumerate() {
        if !now.visible[i] || now.opacity[i] <= 0.0 {
            continue;
        }
        for (pa, pb) in a.chunks_exact(2).zip(b.chunks_exact(2)) {
            let d = (pa[0] - pb[0]).hypot(pa[1] - pb[1]);
            worst = worst.max(d);
            if d > lim {
                let r = bb.get_or_insert([pb[0], pb[1], pb[0], pb[1]]);
                *r = [r[0].min(pa[0].min(pb[0])), r[1].min(pa[1].min(pb[1])), r[2].max(pa[0].max(pb[0])), r[3].max(pa[1].max(pb[1]))];
            }
        }
    }
    (worst, bb, forced)
}

fn pct(v: &mut [f32], q: f32) -> f32 {
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * q) as usize]
}

fn run(model: &Model, talk: bool) {
    let [x0, y0, x1, y1] = model.bounds;
    let (bw, bh) = (x1 - x0, y1 - y0);
    let mut p = Puppet::new(model);
    let dt = 1.0 / FPS;
    // 先演几秒，跳过上台时的过渡
    for _ in 0..(3.0 * FPS) as usize {
        p.update_stage(model, dt);
    }
    let frames = (SECONDS * FPS) as usize;
    let mut snaps = Vec::with_capacity(frames);
    for f in 0..frames {
        if talk {
            // 一秒四五个音节，开合不规则
            let t = f as f32 * dt;
            let s = (t * 4.7 * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            p.set_mouth(s * (0.6 + 0.4 * (t * 1.3).sin().abs()));
        }
        p.update_stage(model, dt);
        snaps.push(snap(&p));
    }
    // 相邻两帧的最大位移（人物高度的千分之几）
    let mut step: Vec<f32> = snaps.windows(2).map(|w| diff(&w[0], &w[1], f32::INFINITY).0 / bh * 1000.0).collect();
    let (s50, s95, smax) = (pct(&mut step, 0.5), pct(&mut step, 0.95), pct(&mut step, 1.0));
    println!("  {}  相邻帧最大位移 P50 {:.2}‰  P95 {:.2}‰  最大 {:.2}‰ 人物高", if talk { "说话" } else { "待机" }, s50, s95, smax);
    for cph in CELLS_PER_HEIGHT {
        let cell = bh / cph;
        let mut line = format!("    {:>5.1} 格/人物高", cph);
        for eps in EPS {
            let lim = eps * cell;
            let mut base = 0;
            let (mut rebuilds, mut forced_n, mut area) = (0usize, 0usize, Vec::new());
            for i in 1..snaps.len() {
                let (worst, bb, forced) = diff(&snaps[base], &snaps[i], lim);
                if worst > lim || forced {
                    rebuilds += 1;
                    forced_n += usize::from(forced && worst <= lim);
                    if let Some(b) = bb {
                        area.push(((b[2] - b[0]) * (b[3] - b[1])) / (bw * bh));
                    }
                    base = i;
                }
            }
            let n = (snaps.len() - 1) as f32;
            let a50 = if area.is_empty() { 0.0 } else { pct(&mut area, 0.5) };
            line += &format!("  ε={eps}: 重建 {:>5.1}%（显隐 {}） 脏框 P50 {:>4.1}%", rebuilds as f32 / n * 100.0, forced_n, a50 * 100.0);
        }
        println!("{line}");
    }
}

#[test]
#[ignore = "需要模型文件，手动跑"]
fn idle_probe() {
    let Ok(list) = std::env::var("SILKY_PROBE_MODELS") else {
        eprintln!("没给 SILKY_PROBE_MODELS，跳过");
        return;
    };
    for path in list.split(':').filter(|s| !s.is_empty()) {
        let model = match Model::load(Path::new(path)) {
            Ok(m) => m,
            Err(e) => {
                println!("{path}: {e}");
                continue;
            }
        };
        println!("{path}  网格 {}", model.drawable_count());
        run(&model, false);
        run(&model, true);
    }
}
