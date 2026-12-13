//! rustc --edition 2021 -O scripts/resample_probe.rs -o /tmp/resample && /tmp/resample
#[allow(dead_code)]
#[path = "../crates/silky_flat/src/velocity.rs"]
mod velocity;
use std::{hint::black_box, time::{Instant, Duration}};
fn main() {
    for hz in [60, 120, 240, 1000] {
        let mut track = velocity::VelocityTracker::new();
        let start = Instant::now();
        for i in 0..=200 {
            track.add(start + Duration::from_secs_f64(i as f64 / hz as f64), (i * i) as f32);
        }
        let end = start + Duration::from_secs_f64(200. / hz as f64);
        let mut times = [0.; 9];
        let mut hash = 0u64;
        for time in &mut times {
            let t = Instant::now();
            for i in 0..100_000 {
                let at = end + Duration::from_micros(i % 16000);
                let x = black_box(&track).resample(at).unwrap();
                hash = hash.rotate_left(7) ^ x.to_bits() as u64;
            }
            *time = t.elapsed().as_secs_f64() * 10000.;
        }
        times.sort_by(f64::total_cmp);
        println!("{hz} Hz {:.2} ns {hash:x}", times[4]);
    }
}
