//! 拖动用事件时间估速，只在越界时拟合。冲量在帧时间轴上施加。
use super::contact::Contact;
use silky_flat::{spring::Spring, VelocityTracker};
use std::time::{Duration, Instant};

const SLOP: f32 = 0.5;
const N: usize = 24;

pub(crate) struct Impact {
    samples: [(Instant, f32); N],
    len: usize,
    next: usize,
    width: f32,
    side: Contact,
}

impl Impact {
    pub(crate) fn new(t: Instant, x: f32, width: f32) -> Self {
        Self {
            samples: [(t, x); N],
            len: 1,
            next: 1,
            width,
            side: Contact::at(x - x.clamp(0., width)),
        }
    }

    fn back(&self, i: usize) -> (Instant, f32) {
        self.samples[(self.next + N - 1 - i) % N]
    }

    pub(crate) fn sample(&mut self, t: Instant, x: f32, width: f32, gain: f32, limit: f32) -> f32 {
        let (last, _) = self.back(0);
        if width != self.width || t < last || t - last > Duration::from_millis(40) {
            *self = Self::new(t, x, width);
            return 0.;
        }
        if t == last {
            self.samples[(self.next + N - 1) % N].1 = x;
        } else {
            self.samples[self.next] = (t, x);
            self.next = (self.next + 1) % N;
            self.len = (self.len + 1).min(N);
        }
        let over = x - x.clamp(0., width);
        if over == 0. {
            let margin = SLOP.min(width * 0.5);
            if matches!(self.side, Contact::Left) && x >= margin
                || matches!(self.side, Contact::Right) && x <= width - margin
            {
                self.side = Contact::Inside;
            }
            return 0.;
        }
        if self.side == Contact::at(over) {
            return 0.;
        }
        let dir = over.signum();
        // 从最新点向前找转向点。忽略半像素内的噪声，不让上次撞击进入本次拟合。
        let mut low = x * dir;
        let mut end = 0;
        let mut reversed = false;
        for i in 1..self.len {
            let p = self.back(i).1 * dir;
            if p - low >= SLOP {
                reversed = true;
                break;
            }
            if p < low {
                low = p;
                end = i;
            }
        }
        let mut speed = 0.;
        if x * dir - low >= SLOP || (end >= 2 && (self.back(1).1 - self.back(2).1) * dir > 0.) {
            if reversed {
                while end > 1 && t - self.back(end).0 > Duration::from_millis(8) {
                    end -= 1;
                }
            }
            let mut track = VelocityTracker::new();
            for i in (0..=end).rev() {
                let (at, pos) = self.back(i);
                track.add(at, pos);
            }
            speed = track.velocity();
        }
        self.len = 1;
        self.side.enter(over, speed, gain, limit)
    }
}

// 只用于按住时的二阶欠阻尼弹簧。第一处向外极大值或起点。
pub(super) fn peak(x: f32, v: f32, g: f32, w: f32, z: f32) -> f32 {
    // 以 v/ω 统一量纲。把极值处的 sin、cos 直接代回位移解。
    let (w, z) = (w as f64, z as f64);
    let u = v as f64 / w;
    let r = ((1. - z) * (1. + z)).sqrt();
    let a = x as f64 - g as f64 + z * u;
    let b = r * u;
    let angle = b.atan2(a).rem_euclid(std::f64::consts::TAU);
    x.max((g as f64 + (a * a + b * b).sqrt() * (-z * angle / r).exp()) as f32)
}

pub(crate) fn kick(hand: &mut Spring, t: f64, j: f32, reach: f32) {
    if j == 0. {
        return;
    }
    let n = j.signum();
    let (x, v) = hand.at(t);
    let (x, v, g) = (x * n, v * n, hand.goal() * n);
    let mut dv = (j.abs() - v.max(0.)).max(0.);
    if dv == 0. {
        return;
    }
    if x != 0. || v != 0. {
        let (w, z) = (hand.omega(), hand.zeta());
        let top = |speed| peak(x, speed, g, w, z);
        let predicted = top(v + dv);
        if predicted > reach {
            let budget = reach.max(peak(0., j.abs(), g, w, z));
            if predicted > budget {
                let (mut lo, mut hi) = (0., dv);
                for _ in 0..12 {
                    let mid = (lo + hi) * 0.5;
                    if top(v + mid) > budget {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                dv = lo;
            }
        }
    }
    if dv > 0. {
        hand.kick(n * dv, t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silky_flat::spring::Damping;

    #[test]
    fn mirror_rearm_and_pause() {
        let t = Instant::now();
        for dir in [-1., 1.] {
            let at = |x: f32| if dir > 0. { 200. + x } else { -x };
            let mut h = Impact::new(t, at(-1.), 200.);
            let mut step =
                |ms, x| dir * h.sample(t + Duration::from_millis(ms), at(x), 200., 0.55, 1600.);
            assert!((step(2, 1.) - 550.).abs() < 0.01);
            assert_eq!(step(3, -0.2), 0.);
            assert_eq!(step(4, 0.2), 0.);
            assert_eq!(step(6, -2.), 0.);
            assert!((step(9, 1.) - 550.).abs() < 0.01);
            assert_eq!(step(10, -2.), 0.);
            assert_eq!(step(60, 1.), 0.);
        }
    }

    #[test]
    fn repeated_hits_preserve_single_peak() {
        for n in [-1., 1.] {
            let mut s = Spring::rest(0., 30., Damping::Fixed(0.65), 0.05);
            for i in 0..6 {
                let t = i as f64 * 0.008;
                s.aim(0., t);
                s.aim(n * 3., t + 0.004);
                kick(&mut s, t + 0.004, n * 1600., 26.);
                if i == 0 {
                    assert_eq!(s.velocity(t + 0.004), n * 1600.);
                }
            }
            let max = peak(0., 1600., 3., 30., 0.65);
            for i in 0..250 {
                assert!(n * s.value(0.044 + i as f64 * 0.001) <= max + 0.01);
            }
        }
    }
}
