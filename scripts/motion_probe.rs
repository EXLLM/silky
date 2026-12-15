//! 离线对照。编译命令见 MOTION_PLAN.md。只读现有模块，不改运行时。
use silky_flat::{rise as util, spring, VelocityTracker};
use std::{
    hint::black_box,
    time::{Duration, Instant},
};
#[path = "../app/src/motion/contact.rs"]
mod contact;
#[path = "../app/src/motion/impact.rs"]
mod impact;
#[path = "../app/src/motion/deform.rs"]
mod deform;

// 滑块右端为 0，所有合成输入以逻辑 px 和秒计。前四列为原滤波、改用事件时间、
// 引擎历史拟合、接触前最近一段同向割线（最多 8 ms，至少取一段）。
// 第五列额外要求同向位移至少 0.5 px，且采样间隔不超过 40 ms。
fn probe(points: &[(f64, f32)], batch: bool) -> [f32; 8] {
    let start = Instant::now();
    let mut track = VelocityTracker::new();
    let mut live = impact::Impact::new(start, 200. + points[0].1, 200.);
    // 第七列保留历史，单次接触前内移超过 0.5 px 时用局部拟合，退回轨内 0.5 px 才重新触发。
    let mut armed = true;
    let mut low = 0;
    let mut high = points[0].1;
    let mut inward = 0.0_f32;
    let mut last = [points[0]; 2];
    let mut speed = [0f32; 8];
    let mut total = [0f32; 8];
    let mut sides = [contact::Contact::at(points[0].1.max(0.)); 8];
    for (i, &(t, x)) in points.iter().enumerate() {
        track.add(start + Duration::from_secs_f64(t), x);
        if i == 0 {
            continue;
        }
        for j in 0..2 {
            let now = if batch && j == 0 {
                (t * 60.).ceil() / 60.
            } else {
                t
            };
            let dt = (now - last[j].0) as f32;
            if dt > 0.002 {
                let v = (x - last[j].1) / dt;
                speed[j] = if dt > 0.1 {
                    v
                } else {
                    speed[j] * 0.4 + v * 0.6
                };
                last[j] = (now, x);
            }
        }
        speed[2] = track.velocity();
        let mut k = i - 1;
        while k > 0
            && i - k < 8
            && t - points[k - 1].0 <= 0.00800001
            && points[k].1 >= points[k - 1].1
        {
            k -= 1;
        }
        let dt = (t - points[k].0) as f32;
        speed[3] = if dt >= 0.0005 {
            (x - points[k].1) / dt
        } else {
            0.
        };
        speed[4] = if x - points[k].1 >= 0.5 && dt <= 0.04 {
            speed[3]
        } else {
            0.
        };
        // 第六列只在接触时拟合同向段。微小位移需要至少两次连续前进。
        let mut local = VelocityTracker::new();
        speed[5] = 0.;
        if x > 0.
            && points[i - 1].1 <= 0.
            && dt <= 0.04
            && (x - points[k].1 >= 0.5 || (i - k >= 2 && points[i - 1].1 > points[i - 2].1))
        {
            for &(at, pos) in &points[k..=i] {
                local.add(start + Duration::from_secs_f64(at), pos);
            }
            speed[5] = local.velocity().clamp(0., 2. * speed[3]);
        }
        if x <= -0.5 {
            armed = true;
        }
        if x < points[low].1 {
            low = i;
        }
        speed[6] = 0.;
        if x > 0. && points[i - 1].1 <= 0. && armed {
            let travel = x - points[low].1;
            if travel >= 0.5 || (i >= 2 && points[i - 2].1 < points[i - 1].1) {
                speed[6] = if inward >= 0.5 { speed[5] } else { speed[2] };
                armed = false;
            }
        }
        high = high.max(x);
        inward = inward.max(high - x);
        total[7] += live.sample(start + Duration::from_secs_f64(t), 200. + x, 200., 0.55, 1600.);
        for j in 0..7 {
            total[j] += sides[j].enter(x.max(0.), speed[j], 0.55, 1600.);
        }
    }
    total
}

fn impacts() {
    for hz in [60, 120, 240, 500, 1000] {
        let dt = 1. / hz as f64;
        for (name, n, batch) in [
            ("first", 1, false),
            ("steady", 10, false),
            ("batch", 10, true),
        ] {
            let p: Vec<_> = (0..=n)
                .map(|i| {
                    (
                        i as f64 * dt,
                        ((i - n) as f64 + 0.5) as f32 * dt as f32 * 1000.,
                    )
                })
                .collect();
            println!("{name} {hz} {:?}", probe(&p, batch));
        }
    }
    // 前一段向内 2000 px/s，最后一段反向 1000 px/s。
    let reverse = [
        (0., -1.),
        (0.004, -9.),
        (0.008, -17.),
        (0.012, -25.),
        (0.04, 3.),
    ];
    println!("reverse {:?}", probe(&reverse, false));
    let jitter: Vec<_> = (0..20)
        .map(|i| (i as f64 * 0.001, if i % 2 == 0 { -0.2 } else { 0.2 }))
        .collect();
    println!("jitter {:?}", probe(&jitter, false));
    for v in [40., 100., 1000.] {
        let p: Vec<_> = (0..=10)
            .map(|i| (i as f64 * 0.001, (i as f32 - 9.5) * v * 0.001))
            .collect();
        println!("slow {v} {:?}", probe(&p, false));
    }
    let accel: Vec<_> = (0..=20)
        .map(|i| {
            let t = i as f64 * 0.001;
            (t, (25000. * t * t - 9.99) as f32)
        })
        .collect();
    println!("accelerating {:?}", probe(&accel, false));
    assert_eq!(probe(&jitter, false)[7], 0.);
    assert!((probe(&reverse, false)[7] - 550.).abs() < 0.01);
    assert_eq!(probe(&jitter, false)[5], 0.);
    for v in [100., 1000.] {
        let mut seed = 123u32;
        let mut err = [0f32; 8];
        for _ in 0..1000 {
            let mut p = vec![];
            for i in 0..=15 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let x = (i as f32 - 10.5) * 0.001 * v + (seed as f32 / u32::MAX as f32 - 0.5) * 0.4;
                p.push((i as f64 * 0.001, x));
            }
            for (e, j) in err.iter_mut().zip(probe(&p, false)) {
                *e += (j - v * 0.55).abs() / 1000.;
            }
        }
        println!("jittered {v} mean absolute impulse error {err:?}");
    }
    assert_eq!(probe(&jitter, false)[4], 0.);
    assert!((probe(&reverse, false)[4] - 550.).abs() < 0.01);
}

fn shape(t: f32) -> (f32, f32) {
    deform::driven(t, 0.36, 1., true, 0.)
}
fn quadratic(t: f32) -> (f32, f32) {
    let b = spring::respond(0., 1., 26., 0.8, t).0 * (1. - util::smootherstep(2. * t / 0.36 - 1.));
    let c = 0.5 * b * b;
    (c + b, c - b)
}
fn two(t: f32) -> (f32, f32) {
    deform::lift(t, 0.36)
}

fn old_shape(t: f32) -> (f32, f32) {
    let (u, v) = two(t);
    let b = (u - v) * 0.5;
    let m = (1. + b * b).sqrt();
    (m + b - 1., m - b - 1.)
}

fn compare_peak() {
    let direct = |x, v, g| impact::peak(x, v, g, 30., 0.65);
    let mut error = 0f32;
    for g in [-12., 0., 3., 12.] {
        for x in -64..=64 {
            for v in -256..=256 {
                let (x, v) = (x as f32, v as f32 * 16.);
                error = error.max((direct(x, v, g) - peak(x, v, g)).abs());
            }
        }
    }
    println!("peak max error {error} px");
    assert!(error < 0.0001);
    for (name, f) in [("reference", peak as fn(f32, f32, f32) -> f32), ("direct", direct)] {
        let mut times = [0.; 9];
        for time in &mut times {
            let start = Instant::now();
            for i in 0..500_000 {
                black_box(f(black_box((i % 65) as f32 - 32.), black_box((i % 3201) as f32 - 1600.), 3.));
            }
            *time = start.elapsed().as_secs_f64() * 2000.;
        }
        times.sort_by(f64::total_cmp);
        println!("{name} peak median {:.2} ns", times[4]);
    }
}

fn main() {
    compare_peak();
    stress();
    impacts();
    for (name, f) in [
        ("two", two as fn(f32) -> (f32, f32)),
        ("old_shape", old_shape),
        ("shape", shape),
        ("quadratic", quadratic),
    ] {
        let mut peaks = [0f32; 4];
        for i in 0..=3600 {
            let (x, y) = f(i as f32 / 10000.);
            for (p, q) in peaks
                .iter_mut()
                .zip([x, y, (1. + x) * (1. + y) - 1., x - y])
            {
                *p = p.max(q.abs());
            }
        }
        if name != "two" {
            assert!(peaks[2] < 1e-6);
        }
        let mut rounds = [0f64; 9];
        for r in &mut rounds {
            let start = Instant::now();
            for i in 0..500_000 {
                black_box(f(black_box((i % 359 + 1) as f32 * 0.001)));
            }
            *r = start.elapsed().as_secs_f64() * 2000.;
        }
        rounds.sort_by(f64::total_cmp);
        println!(
            "{name} width height area difference {peaks:?}, median {:.2} ns",
            rounds[4]
        );
    }
}

// 对照同一个端点每隔 2h 重新接触的轨迹。让测速完全准确，单独看冲量累积。
// 给定固定目标，欠阻尼振子第一次向外极大的时刻由 v(t)=0 给出。
fn peak(x: f32, v: f32, goal: f32) -> f32 {
    let d = x - goal;
    let q = 30. * (1.0_f32 - 0.65 * 0.65).sqrt();
    let angle = (q * v)
        .atan2(19.5 * v + 900. * d)
        .rem_euclid(std::f32::consts::TAU);
    x.max(goal + spring::respond(d, v, 30., 0.65, angle / q).0)
}

fn repeat(h: f64, speed: f32, count: usize, mode: usize) -> (f32, f32) {
    let mut hand = spring::Spring::rest(0., 30., spring::Damping::Fixed(0.65), 0.05);
    let over = speed * h as f32 / 2.;
    let goal = 26. * (1. - 1. / (1. + 0.55 * over / 26.));
    let mut max_x = 0f32;
    let mut max_v = 0f32;
    for i in 0..2 * count {
        let t = i as f64 * h;
        hand.aim(if i % 2 == 1 { goal } else { 0. }, t);
        if i % 2 == 1 && mode == 3 {
            impact::kick(&mut hand, t, (0.55 * speed).min(1600.), 26.);
        } else if i % 2 == 1 {
            let (x, v) = hand.at(t);
            let mut dv = (0.55 * speed).min(1600.);
            let budget = 26.;
            if mode >= 1 {
                dv = (dv - v.max(0.)).max(0.);
            }
            if mode >= 2 && dv > 0. && peak(x, v + dv, goal) > budget {
                let (mut lo, mut hi) = (0., dv);
                for _ in 0..12 {
                    let m = (lo + hi) / 2.;
                    if peak(x, v + m, goal) > budget {
                        hi = m;
                    } else {
                        lo = m;
                    }
                }
                dv = lo;
            }
            if dv > 0. {
                hand.kick(dv, t);
            }
        }
        max_v = max_v.max(hand.velocity(t));
        let end = if i + 1 == 2 * count { 0.25 } else { h };
        for j in 0..=500 {
            max_x = max_x.max(hand.value(t + end * j as f64 / 500.));
        }
    }
    (max_x, max_v)
}

fn composed() {
    let mut min_h = [32f32; 4];
    let mut max_delta = [0f32; 4];
    for i in 0..=3600 {
        let t = i as f32 / 10000.;
        let u = t / 0.36 - 1.;
        let size = 32. * (1. + 0.06 * (1. + 2.70158 * u * u * u + 1.70158 * u * u));
        for (j, (_, y)) in [
            two(t),
            shape(t),
            quadratic(t),
            (0., two(t).1 * util::smootherstep(t / 0.012)),
        ]
        .into_iter()
        .enumerate()
        {
            min_h[j] = min_h[j].min(size * (1. + y));
            max_delta[j] = max_delta[j].max(size * y.abs());
        }
    }
    println!("32px min composed height {min_h:?}, max difference from original {max_delta:?}");
}

fn stress() {
    for (h, v, n) in [
        (0.004, 1000., 1),
        (0.004, 1000., 6),
        (0.008, 1000., 6),
        (0.016, 1000., 6),
        (0.016, 3000., 1),
        (0.004, 3000., 6),
    ] {
        println!(
            "h={h} v={v} n={n}, peak (px, px/s) {:?}",
            [0, 1, 2, 3].map(|m| repeat(h, v, n, m))
        );
    }
    let p: Vec<_> = (0..=10).map(|i| (0., i as f32 - 9.5)).collect();
    println!("no timestamp {:?}", probe(&p, false));
    let mut changed = [0; 2];
    for h in [0.001, 0.002, 0.004, 0.008, 0.016, 0.032] {
        for v in (100..=4000).step_by(100) {
            let base = repeat(h, v as f32, 1, 0).0;
            for mode in [2, 3] {
                if (base - repeat(h, v as f32, 1, mode).0).abs() > 0.01 {
                    changed[mode - 2] += 1;
                }
            }
        }
    }
    println!("changed isolated peaks (>0.01px) / 240: {changed:?}");
    assert_eq!(changed[1], 0);
    composed();
}
