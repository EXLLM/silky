//! 轨迹按帧间线段插值。半余弦快门和三次衰减尾迹都按时间积分，停住的区间也有曝光。
use std::{collections::VecDeque, f64::consts::PI, time::Instant};

use crate::MotionBlur;

const BUDGET: usize = 128;
#[cfg(test)]
const R: usize = 127;

#[derive(Default)]
pub(super) struct History(VecDeque<(Instant, [f32; 2])>);

#[derive(Clone, PartialEq, Debug)]
pub(in crate::renderer) struct Kernel {
    pub taps: Vec<[f32; 4]>,
}

// 累积能量和一阶时间矩。按区间相减后，重心在当前像素区间内。
fn moments(t: f64, cfg: MotionBlur) -> [f64; 2] {
    let total = (cfg.blur + cfg.trail).max(100.);
    let u = t.min(cfg.exposure_ms);
    let k = PI / cfg.exposure_ms;
    let (s, c) = (k * u).sin_cos();
    let a = (cfg.blur / total) / cfg.exposure_ms;
    // 尾迹密度 4(1-t/T)^3/T，末端的值和前两阶导数都为零。
    let z = 1. - t.min(cfg.trail_ms) / cfg.trail_ms;
    let rest = z.powi(4);
    let tail_mass = (cfg.trail / total) * (1. - rest);
    let tail_moment = (cfg.trail / total) * cfg.trail_ms * (0.2 - rest * (1. - 0.8 * z));
    [a * (u + s / k) + tail_mass, a * (u * u * 0.5 + u * s / k + (c - 1.) / (k * k)) + tail_moment]
}

// 只在单轴、完整配对放得下时使用整数栅格。其余轨迹按时间顺序保留二维位置。
fn deposit(w: &mut [f64], pos: f64, mass: f64) {
    let j = pos.floor() as isize;
    let f = pos - pos.floor();
    for (i, weight) in [(j, 1. - f), (j + 1, f)] {
        let idx = i + (w.len() / 2) as isize;
        if let Some(v) = w.get_mut(idx as usize) {
            *v += mass * weight;
        }
    }
}

fn segment(w: &mut [f64], a: f64, b: f64, x: f64, y: f64, cfg: MotionBlur, gain: f64) {
    let v = (y - x) / (b - a);
    let mut m = moments(a, cfg);
    let mut edge = if v > 0. { x.floor() + 1. } else { x.ceil() - 1. };
    loop {
        let end = if v == 0. { b } else { (a + (edge - x) / v).min(b) };
        let n = moments(end, cfg);
        let mass = n[0] - m[0];
        if mass > 1e-14 {
            let pos = x + v * ((n[1] - m[1]) / mass - a);
            deposit(w, pos, mass * gain);
        }
        if end >= b {
            break;
        }
        edge += v.signum();
        m = n;
    }
}

#[derive(Clone, Copy)]
struct Sample {
    p: [f64; 2],
    mass: f64,
    importance: f64,
}

// 在一次帧间移动内分小段。用曝光的一阶矩算位置，样本始终落在实际走过的线段上。
fn sweep(out: &mut Vec<Sample>, a: f64, b: f64, from: [f64; 2], to: [f64; 2], cfg: MotionBlur, gain: f64) {
    let length = (to[0] - from[0]).hypot(to[1] - from[1]);
    let steps = (length * 2.).ceil().max(1.) as usize;
    let mut m = moments(a, cfg);
    for i in 1..=steps {
        let n = moments(a + (b - a) * i as f64 / steps as f64, cfg);
        let mass = n[0] - m[0];
        if mass * gain > 1e-13 {
            let u = (((n[1] - m[1]) / mass - a) / (b - a)).clamp(0., 1.);
            let p = [0, 1].map(|j| from[j] + (to[j] - from[j]) * u);
            let mass = mass * gain;
            out.push(Sample { p, mass, importance: (mass * length / steps as f64).sqrt() });
        }
        m = n;
    }
}

// 按 sqrt(曝光量 × 距离) 划分采样区间，跨界的样本按比例分摊，保持总量与二维重心。
fn compress(samples: &[Sample], taps: &mut Vec<[f32; 4]>) {
    let count = BUDGET - 1; // 预留一个当前位置
    if samples.len() <= count {
        taps.extend(samples.iter().map(|s| [s.p[0] as f32, s.p[1] as f32, s.mass as f32, 0.]));
        return;
    }
    let step = samples.iter().map(|s| s.importance).sum::<f64>() / count as f64;
    let mut left = 0.;
    let mut sum = [0.; 3];
    for s in samples {
        let right = left + s.importance;
        while left < right {
            let boundary = (taps.len() + 1) as f64 * step;
            let end = if taps.len() + 1 == count { right } else { right.min(boundary) };
            let w = s.mass * (end - left) / s.importance;
            sum[0] += w * s.p[0];
            sum[1] += w * s.p[1];
            sum[2] += w;
            if end >= boundary && taps.len() + 1 < count {
                taps.push([(sum[0] / sum[2]) as f32, (sum[1] / sum[2]) as f32, sum[2] as f32, 0.]);
                sum = [0.; 3];
            }
            left = end;
        }
    }
    if sum[2] > 0. {
        taps.push([(sum[0] / sum[2]) as f32, (sum[1] / sum[2]) as f32, sum[2] as f32, 0.]);
    }
}

impl History {
    pub fn push(&mut self, now: Instant, p: [f32; 2], cfg: MotionBlur) -> Option<Kernel> {
        let history = (if cfg.blur > 0. { cfg.exposure_ms } else { 0. }).max(if cfg.trail > 0. { cfg.trail_ms } else { 0. });
        if let Some(&(last, q)) = self.0.back() {
            if now == last {
                self.0.pop_back();
            } else if now < last || now.duration_since(last).as_secs_f64() * 1000. > history.max(84.) || (0..2).any(|i| (p[i] - q[i]).abs() > 256.) {
                self.0.clear();
            }
        }
        if !p.iter().all(|v| v.is_finite()) {
            self.0.clear();
            return None;
        }
        self.0.push_back((now, p));
        let age = |at| now.duration_since(at).as_secs_f64() * 1000.;
        while self.0.len() > 1 && age(self.0[1].0) >= history {
            self.0.pop_front();
        }
        let span = [0, 1].map(|i| self.0.iter().fold(0_f32, |r, (_, q)| r.max((q[i] - p[i]).abs())));
        let axis = usize::from(span[1] > span[0]);
        if span[axis] < 0.05 || history == 0. {
            return None;
        }
        let axial = span[1 - axis] < 1e-4 && span[axis] <= (BUDGET - 1) as f32;
        let mut weights = [0.; 2 * BUDGET - 1];
        let mut samples = Vec::new();
        let mut a = 0.;
        let mut from = [0.; 2];
        for &(at, q) in self.0.iter().rev().skip(1) {
            let b = age(at);
            if a >= history {
                break;
            }
            let end = b.min(history);
            // 反向查源纹理，故用当前位置减去历史位置。
            let to = [0, 1].map(|j| from[j] + (f64::from(p[j] - q[j]) - from[j]) * ((end - a) / (b - a)));
            let speed = (to[0] - from[0]).hypot(to[1] - from[1]) * 1000. / (end - a);
            // 每段按当时的速度分配曝光。停止只影响新段，不会同时抹去整段历史。
            let gain = speed * speed / (speed * speed + cfg.half_speed.powi(2));
            if gain > 0. {
                if axial {
                    segment(&mut weights, a, end, from[axis], to[axis], cfg, gain);
                } else {
                    sweep(&mut samples, a, end, from, to, cfg, gain);
                }
            }
            (a, from) = (end, to);
        }
        let mut taps = Vec::new();
        if !axial {
            let mass = samples.iter().map(|s| s.mass).sum::<f64>();
            if mass < 1e-7 {
                return None;
            }
            compress(&samples, &mut taps);
            taps.push([0., 0., (1. - mass).max(0.) as f32, 0.]);
            return Some(Kernel { taps });
        }
        let origin = BUDGET - 1;
        weights[origin] += 1. - weights.iter().sum::<f64>();
        if weights[origin] > 1. - 1e-7 {
            return None;
        }
        let mut i = 0;
        while i < weights.len() {
            if weights[i] <= 0. {
                i += 1;
                continue;
            }
            let right = weights.get(i + 1).copied().unwrap_or_default();
            let sum = weights[i] + right;
            let mut tap = [0., 0., sum as f32, 0.];
            tap[axis] = (i as f64 - origin as f64 + right / sum) as f32;
            taps.push(tap);
            i += 2;
        }
        Some(Kernel { taps })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn analytic_exposure_matches_dense_time_integration() {
        let cfg = MotionBlur::default();
        let total = 100.;
        for (x, y) in [(0., -72.4), (-30.3, 17.6), (2.75, 2.75)] {
            let mut w = [0.; 2 * R + 1];
            segment(&mut w, 0., cfg.trail_ms, x, y, cfg, 1.);
            let mut reference = [0.; 2 * R + 1];
            let dt = cfg.trail_ms / 100000.;
            for i in 0..100000 {
                let t = (i as f64 + 0.5) * dt;
                let a = if t < cfg.exposure_ms { (cfg.blur / total) * (1. + (t * PI / cfg.exposure_ms).cos()) / cfg.exposure_ms } else { 0. };
                let b = 4. * (cfg.trail / total) / cfg.trail_ms * (1. - t / cfg.trail_ms).powi(3);
                let p = R as f64 + x + (y - x) * t / cfg.trail_ms;
                let j = p as usize;
                reference[j] += (a + b) * dt * (1. - p.fract());
                reference[j + 1] += (a + b) * dt * p.fract();
            }
            assert!(w.iter().zip(reference).all(|(a, b)| (a - b).abs() < 1e-7));
        }
    }

    #[test]
    fn moderate_scroll_has_a_continuous_fading_trail_at_each_refresh_rate() {
        for hz in [60, 120, 240] {
            let mut h = History::default();
            let start = Instant::now();
            let mut last = None;
            for i in 0..=hz / 5 {
                let t = i as f64 / hz as f64;
                last = h.push(start + Duration::from_secs_f64(t), [0., (300. * t) as f32], MotionBlur::default());
            }
            let k = last.unwrap();
            let mut w = [0.; 2 * R + 1];
            for tap in k.taps {
                deposit(&mut w, tap[1] as f64, tap[2] as f64);
            }
            let tail = &w[R..=R + 24];
            assert!(tail.windows(2).all(|pair| pair[0] > pair[1] && pair[1] > 0.));
            assert!(tail[7..].iter().sum::<f64>() > 0.05);
        }
    }

    #[test]
    fn motion_blur_controls_change_the_exposure_independently() {
        let lag = |cfg: MotionBlur| {
            let mut h = History::default();
            let now = Instant::now();
            let mut last = None;
            for i in 0..=20 {
                last = h.push(now + Duration::from_millis(i * 10), [i as f32 * 4., 0.], cfg);
            }
            let Some(k) = last else { return 0. };
            assert!(k.taps.iter().all(|t| t[2] >= 0.));
            assert!((k.taps.iter().map(|t| t[2]).sum::<f32>() - 1.).abs() < 1e-6);
            k.taps.iter().map(|t| t[0] * t[2]).sum::<f32>()
        };
        let d = MotionBlur::default();
        let blur = MotionBlur { trail: 0., ..d };
        let trail = MotionBlur { blur: 0., ..d };
        assert_eq!(lag(MotionBlur { blur: 0., trail: 0., ..d }), 0.);
        assert!(lag(blur) > 0. && lag(trail) > 0.);
        assert!((lag(blur) + lag(trail) - lag(d)).abs() < 1e-5);
        assert!(lag(MotionBlur { exposure_ms: 40., ..blur }) > lag(blur));
        assert!(lag(MotionBlur { trail_ms: 160., ..trail }) > lag(trail));
        assert!(lag(MotionBlur { half_speed: 800., ..d }) < lag(d));
        assert!(lag(MotionBlur { blur: 100., trail: 100., ..d }) > lag(d));
    }

    #[test]
    fn diagonal_turn_and_long_exposure_preserve_the_path() {
        let mut h = History::default();
        let start = Instant::now();
        let cfg = MotionBlur { trail_ms: 160., ..MotionBlur::default() };
        let mut at = |ms, p| h.push(start + Duration::from_millis(ms), p, cfg);
        at(0, [0., 0.]);
        let diagonal = at(10, [15., 30.]).unwrap();
        assert!(diagonal.taps.iter().all(|t| (2. * t[0] - t[1]).abs() < 1e-5));
        let turn = at(20, [35., 30.]).unwrap();
        assert!(turn.taps.iter().any(|t| t[0] > 20. && t[1] > 0.));
        assert!(turn.taps.iter().any(|t| t[0] > 1. && t[1] == 0.));
        for i in 1..=16 {
            let k = at(20 + i * 10, [35. + 30. * i as f32, 30.]).unwrap();
            assert!(k.taps.len() <= BUDGET);
            assert!(k.taps.iter().all(|t| t[2] >= 0.));
            assert!((k.taps.iter().map(|t| t[2]).sum::<f32>() - 1.).abs() < 1e-6);
            if i == 16 {
                assert!(k.taps.iter().any(|t| t[0] > 300. && t[2] > 0.));
            }
        }
        assert!(at(250, [515., 30.]).is_some());
        assert!(at(341, [515., 30.]).is_none());
    }

    #[test]
    fn braking_does_not_leave_a_second_peak() {
        let mut h = History::default();
        let start = Instant::now();
        let mut prev = f32::MAX;
        for i in 0..=50 {
            let k = h.push(start + Duration::from_millis(4 * i), [(i.min(25) * 4) as f32, 0.], MotionBlur::default());
            if i >= 25 {
                let lag = k.map_or(0., |k| k.taps.iter().map(|t| t[0] * t[2]).sum::<f32>());
                assert!(lag >= 0. && lag <= prev + 1e-5);
                prev = lag;
            }
        }
        assert_eq!(prev, 0.);
    }

    #[test]
    fn reversal_preserves_energy_and_frame_gaps_reset_history() {
        let mut h = History::default();
        let start = Instant::now();
        let mut at = |ms, y| h.push(start + Duration::from_millis(ms), [0., y], MotionBlur::default());
        assert!(at(0, 0.).is_none());
        at(8, 20.);
        let k = at(16, 10.).unwrap();
        assert!(k.taps.iter().any(|t| t[1] < 0.));
        assert!(k.taps.iter().any(|t| t[1] > 0.));
        assert!((k.taps.iter().map(|t| t[2]).sum::<f32>() - 1.).abs() < 1e-6);
        assert!(at(110, 35.).is_none());
    }
}
