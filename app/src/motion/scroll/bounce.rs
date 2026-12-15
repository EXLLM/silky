//! 回弹：到边界后的弹回与收住；钉在底部。

use crate::consts::*;
use crate::motion::spring::{peak_time, third_order, unseen_zeta, Damping, Spring, SMOOTH_RATIO};
use crate::util::rubber;

use super::*;

#[derive(Clone, Copy)]
pub(super) enum Bounce {
    Outward { spring: Spring, peak: f64 },
    Return { spring: Spring, smooth: bool },
}

impl Scroll {
    pub(super) fn begin_bounce(&mut self, top: bool) {
        self.bouncing = true;
        self.bounce_top = top;
        self.bounce_path = None;
        self.fling = None;
    }

    pub(super) fn step_bounce(&mut self, from: f64, to: f64, bottom: Edge) {
        let edge = if self.bounce_top { Edge::fixed(0.0) } else { bottom };
        let dir = if self.bounce_top { -1.0 } else { 1.0 };
        let speed = edge.speed as f32;
        let smooth = third_order();
        let same_motion = |old: Edge| (old.at(from) - edge.at(from)).abs() < 1e-5 && (old.speed - edge.speed).abs() < 1e-5;
        let mut path = match self.bounce_path.take() {
            Some((old, path @ Bounce::Outward { .. })) if same_motion(old) => path,
            Some((old, path @ Bounce::Return { smooth: ordered_smooth, .. }))
                if same_motion(old) && ordered_smooth == smooth => path,
            old => {
                let x = self.pos - edge.at(from) as f32;
                // 边界连续但斜率变了：屏幕速度 = 边界速度 + rubber′ · 相对速度。
                // 先在屏幕空间接住旧轨迹，再换到新边界的相对坐标。
                let (v, acc) = match old {
                    Some((prev, path)) if (prev.at(from) - edge.at(from)).abs() < 1e-5 => {
                        let (_, k) = to_screen(x, dir);
                        let (sv, sa) = match path {
                            Bounce::Return { spring, .. } => (spring.velocity(from), spring.accel(from)),
                            Bounce::Outward { spring, .. } => {
                                let u = spring.velocity(from);
                                // (f(x))″ = f′·x″ + f″·x′²，外冲在原点取越界一侧的导数。
                                let curvature = -2.0 * dir * k / (RUBBER_CAP + x.abs());
                                (k * u, k * spring.accel(from) + curvature * u * u)
                            }
                        };
                        ((sv + (prev.speed - edge.speed) as f32) / k, Some(sa))
                    }
                    _ => (self.vel - speed, None),
                };
                if x * dir >= 0.0 && v * dir > 0.0 {
                    let (w, z) = outward_params(x.abs(), v.abs());
                    let mut spring = Spring::rest(0.0, w, Damping::Fixed(z), 0.001);
                    spring.launch(x, v, 0.0, from);
                    let peak = from + f64::from(peak_time(x, v, w, z).unwrap_or(0.0));
                    Bounce::Outward { spring, peak }
                } else {
                    self.return_bounce(x, v, acc, from, dir, smooth)
                }
            }
        };

        let bound = edge.at(to) as f32;
        if let Bounce::Outward { spring, peak } = path {
            if peak > to {
                let (x, v) = spring.at(to);
                (self.pos, self.vel) = (bound + x, speed + v);
                self.bounce_path = Some((edge, path));
                return;
            }
            let x = spring.value(peak);
            let (_, k) = to_screen(x, dir);
            // 峰值处速度为零，屏幕加速度只含 rubber 的一阶导数。
            let acc = -spring.omega().powi(2) * x * k;
            path = self.return_bounce(x, 0.0, Some(acc), peak, dir, smooth);
        }
        let Bounce::Return { spring, .. } = path else { unreachable!() };
        if spring.settled(to) {
            let at = spring.settle().clamp(from, to);
            (self.pos, self.vel) = (bound, 0.0);
            self.bouncing = false;
            if (!self.bounce_top || self.soft_bounce == Some(true)) && self.stick && !self.hold {
                (self.pos, self.vel) = (edge.at(at) as f32, speed);
                self.mode = ScrollMode::Follow;
                self.step_follow(at, to);
            } else if speed > 0.0 {
                // 下边界继续远离时，滚动带着边界速度脱离接触。保留接触位置的 f64 精度，
                // 避免取整后被判断为刚刚越界。
                (self.pos, self.vel) = (edge.at(at) as f32, speed);
                self.fling = Some(FreeFling { start: at, pos: edge.at(at), vel: edge.speed });
                self.step_fling(at, to, bottom);
            }
        } else {
            let (x, v) = spring.at(to);
            let (over, k) = from_screen(x, dir);
            (self.pos, self.vel) = (bound + over, speed + v / k);
            self.bounce_path = Some((edge, path));
        }
    }

    /// 折返在屏幕坐标里求解，避免逻辑越界压缩造成峰值附近像停住。
    pub(super) fn return_bounce(&self, x: f32, v: f32, acc: Option<f32>, from: f64, dir: f32, smooth: bool) -> Bounce {
        let (vis, k) = to_screen(x, dir);
        let v = v * k;
        let omega = if self.soft_bounce.is_some() { SOFT_BOUNCE_OMEGA } else { BOUNCE_OMEGA };
        let (w, damping) = if smooth { (omega * SMOOTH_RATIO, Damping::Smooth) } else { (omega, Damping::Fixed(BOUNCE_ZETA)) };
        let mut a = acc.unwrap_or(-omega * omega * vis - 2.0 * BOUNCE_ZETA * omega * v);
        if smooth {
            let c = a + 2.0 * w * v + w * w * vis;
            if c * dir < 0.0 {
                a -= c;
            }
        }
        let mut spring = Spring::rest(0.0, w, damping, 0.001).landing(BOUNCE_LAND);
        spring.launch(vis, v, a, from);
        if vis != 0.0 && spring.exceeds_overshoot(0.0) {
            let z = unseen_zeta(vis, v, omega, 0.0);
            spring = Spring::rest(0.0, omega, Damping::Fixed(z), 0.001).landing(BOUNCE_LAND);
            spring.launch(vis, v, 0.0, from);
        }
        Bounce::Return { spring, smooth }
    }

    pub(crate) fn stick_bottom(&mut self) {
        self.resume_follow = false;
        if self.mode != ScrollMode::Follow {
            self.follow = None;
            self.follow_at = None;
        }
        self.mode = ScrollMode::Follow;
        self.bouncing = false;
        if self.coast == Coast::Live { self.coast = Coast::Cut; }
    }
    #[inline] pub(crate) fn clamped(&self) -> f32 { self.pos.clamp(0.0, self.max()) }
    #[inline] pub(crate) fn offset_px(&self) -> f32 { self.clamped() + rubber(self.pos - self.clamped(), RUBBER_CAP) }
    /// 绘制用的偏移：对齐到设备像素。字形竖直方向只按整像素绘制，内容不整体按整像素移动的话，
    /// 字和气泡、卡片的边各取各的整，滚动途中字在框里一颤一颤的
    #[inline] pub(crate) fn offset_snapped(&self) -> f32 { self.align(self.offset_px()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_edge_preserves_screen_motion_on_handoff() {
        let mut scroll = Scroll::new();
        scroll.begin_bounce(false);
        let mut outward = Spring::rest(0.0, 5.0, Damping::Fixed(2.8), 0.001);
        outward.launch(20.0, 20.0, 0.0, 0.0);
        scroll.pos = 120.0;
        scroll.vel = 20.0;
        scroll.bounce_path = Some((Edge::fixed(100.0), Bounce::Outward { spring: outward, peak: 0.02 }));
        // 边界从静止改为每秒 20px，追上仍在向外走的内容，再次变速时已在折返。
        for speed in [20.0, 24.0] {
            scroll.step_bounce(0.0, 0.0, Edge { intercept: 100.0, speed });
            let Some((_, Bounce::Return { spring, smooth })) = scroll.bounce_path else { panic!("应当折返") };
            let (x, v, a) = spring.sample(0.0);
            assert!((x - 16.0).abs() < 1e-5);
            assert!((v + speed - 12.8).abs() < 1e-4);
            if smooth {
                // rubber′(20) = 0.64，rubber″(20) = −0.0128。
                assert!((a - (0.64 * -1060.0 - 0.0128 * 400.0)).abs() < 0.001);
            }
        }
    }
}
