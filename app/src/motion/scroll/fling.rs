//! 自由滑行与边界：FreeFling 算滑行的位置与速度，Edge 表示内容的上下边界。

use crate::consts::*;

use super::*;

/// 布局在相邻两次采样之间的线性边界，时间与自由运动使用同一条时间轴。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Edge {
    pub(super) intercept: f64,
    pub(super) speed: f64,
}

impl Edge {
    pub(super) fn fixed(pos: f32) -> Self {
        Self { intercept: f64::from(pos), speed: 0.0 }
    }

    pub(super) fn between(old: f32, new: f32, from: f64, to: f64) -> Self {
        if old == new || from >= to {
            return Self::fixed(new);
        }
        let speed = (f64::from(new) - f64::from(old)) / (to - from);
        Self { intercept: (-speed).mul_add(from, f64::from(old)), speed }
    }

    /// 不低于 0：边界是可滚动的上限。从正数走到 0 的那一段在终点按截距算会落在 −1e-10 上下（页面缩小到内容装得下时），
    /// 拿它当上限的 clamp(0.0, max) 直接 panic
    pub(super) fn at(self, t: f64) -> f64 {
        self.speed.mul_add(t, self.intercept).max(0.0)
    }
}

#[derive(Clone, Copy)]
pub(super) struct FreeFling {
    pub(super) start: f64,
    pub(super) pos: f64,
    pub(super) vel: f64,
}

impl FreeFling {
    pub(super) fn state(&self, t: f64) -> (f64, f64) {
        let friction = f64::from(FLING_FRICTION);
        let u = -friction * (t - self.start);
        let displacement = -self.vel * u.exp_m1() / friction;
        (self.pos + displacement, self.vel * u.exp())
    }

    pub(super) fn at(&self, t: f64) -> (f32, f32) {
        let (pos, vel) = self.state(t);
        (pos as f32, vel as f32)
    }

    pub(super) fn time_at(&self, pos: f32) -> Option<f64> {
        let q = f64::from(FLING_FRICTION) * (f64::from(pos) - self.pos) / self.vel;
        (0.0..1.0).contains(&q).then(|| self.start - (-q).ln_1p() / f64::from(FLING_FRICTION))
    }

    pub(super) fn time_at_speed(&self, speed: f64) -> f64 {
        self.start + (self.vel.abs() / speed).max(1.0).ln() / f64::from(FLING_FRICTION)
    }

    pub(super) fn hits_bottom(&self, edge: Edge, from: f64, to: f64) -> Option<f64> {
        if edge.speed == 0.0 {
            return if self.vel > 0.0 { self.time_at(edge.intercept as f32).filter(|&t| (from..=to).contains(&t))
            } else { None };
        }
        if edge.speed > 0.0 && self.state(from).1 <= edge.speed {
            return None;
        }
        // 正速度与正边界速度相遇时，x−B 可能在帧内达到最大值后回落。
        let last = if self.vel > 0.0 && edge.speed > 0.0 { self.time_at_speed(edge.speed).clamp(from, to) } else { to };
        first_true(from, last, |t| self.state(t).0 > edge.at(t))
    }
}

#[cfg(test)]
mod tests {
    use super::Edge;

    /// 上限从正数走到 0（页面缩小到内容装得下）：终点不能落到负的一点点上，拿它当上限的 clamp(0.0, max) 会 panic
    #[test]
    fn edge_reaching_zero_stays_non_negative() {
        for (old, from, to) in [(386.23682, 48229.363527676454, 48229.370427676455), (1310.5402, 1194.5154727148345, 1194.532139381501)] {
            let max = Edge::between(old, 0.0, from, to).at(to) as f32;
            assert!(max >= 0.0, "{max:e}");
            let _ = 10.0f32.clamp(0.0, max);
        }
    }
}
