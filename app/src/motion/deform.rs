//! 提起时给高度一个 −2/s 的应变速度。投影到 (宽+高)、(宽−高) 两个模态，
//! 再投回宽高，两次 1/√2 合成 1/2。单次冲量只需要知道距提起多久。
use super::spring::respond;
use crate::util::smootherstep;

fn shear(t: f32) -> f32 {
    respond(0.0, 1.0, 26.0, 0.8, t).0
}

fn envelope(t: f32, duration: f32) -> f32 {
    1.0 - smootherstep(2.0 * t / duration - 1.0)
}

pub(crate) fn lift(t: f32, duration: f32) -> (f32, f32) {
    if t <= 0.0 || t >= duration {
        return (0.0, 0.0);
    }
    let a = respond(0.0, -1.0, 44.0, 1.0, t).0;
    let b = shear(t);
    // 在原提起动画结束前平滑收尾，不延长重绘。
    let fade = envelope(t, duration);
    ((a + b) * fade, (a - b) * fade)
}

/// 先衰减形变再投影，保证玻璃的附加宽高倍率之积为 1。
pub(crate) fn driven(t: f32, duration: f32, weight: f32, glass: bool, drag: f32) -> (f32, f32) {
    if !glass {
        let (u, v) = lift(t, duration);
        return (weight * (u + drag), weight * (v - drag));
    }
    if weight == 0.0 {
        return (0.0, 0.0);
    }
    // 等面积约束消掉共同伸缩模态，只需解差模。
    let pop = if t > 0. && t < duration { shear(t) * envelope(t, duration) } else { 0. };
    let b = (pop + drag) * weight;
    let m = (1.0 + b * b).sqrt();
    (m + b - 1.0, m - b - 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_area_during_release() {
        for i in 0..=360 {
            for k in [0., 0.25, 0.5, 0.75, 1.] {
                let (u, v) = driven(i as f32 * 0.001, 0.36, k, true, 0.);
                let (x, y) = lift(i as f32 * 0.001, 0.36);
                let b = 0.5 * (x - y) * k;
                let m = (1. + b * b).sqrt();
                assert!((u - (m + b - 1.)).abs() < 3e-7);
                assert!((v - (m - b - 1.)).abs() < 3e-7);
                assert!(((1. + u) * (1. + v) - 1.).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn compare_with_coupled_equations() {
        // 在宽高坐标中用半隐式 Euler 小步积分 M q'' + C q' + K q = 0。
        let (mut x, mut y, mut vx, mut vy) = (0.0_f64, 0.0_f64, 0.0_f64, -2.0_f64);
        let dt = 1e-6;
        let mut error = 0.0_f64;
        let mut peak = [0.0_f32; 2];
        for i in 0..=360_000 {
            if i % 100 == 0 {
                let t = (i as f64 * dt) as f32;
                let (u, v) = lift(t, 0.36);
                peak = [peak[0].max(u.abs()), peak[1].max(v.abs())];
                if i <= 180_000 {
                    error = error.max((u as f64 - x).abs()).max((v as f64 - y).abs());
                }
            }
            let ax = -1306.0*x - 630.0*y - 64.8*vx - 23.2*vy;
            let ay = -630.0*x - 1306.0*y - 23.2*vx - 64.8*vy;
            vx += dt*ax;
            vy += dt*ay;
            x += dt*vx;
            y += dt*vy;
        }
        println!("peak={peak:?}, max_error={error:e}");
        assert!(error < 1e-5);
        assert!(peak.iter().all(|p| (0.001..0.04).contains(p)));
        assert_eq!(lift(0.36, 0.36), (0.0, 0.0));
    }
}
