//! 逐帧求值的 CSS transition：给定起止值、时长、延迟与缓动曲线，按动画时间求当前值。
//! 抽屉、切换对话的整页滑动、API Key 的虚化都用它。
//!
//! 与浏览器一致的细节：中途反向时从当前值出发，时长按剩余距离缩短（CSS Transitions 的
//! reversing shortening factor，距离以 1 为满程），来回快速切换不会出现“先等满时长再动”的迟滞。
//! 比浏览器多的一点：改目标时速度也接得上（silky_flat 的 ease.rs）。抽屉滑到一半点关闭，先顺着惯性再出去一点、平滑地折回来，
//! 不再从往外 1700px/s 一帧之间变成往回 2700px/s；不被打断时与原来的曲线逐位相同

use silky_flat::{Curve, Track};

use silky_flat::rise::easing::Bezier;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Tween {
    track: Track,
    ease: Curve,
}

impl Tween {
    pub(crate) const fn rest(v: f32, ease: Bezier) -> Self {
        Self { track: Track::rest(v), ease: Curve::new(ease.x1, ease.y1, ease.x2, ease.y2) }
    }

    pub(crate) fn value(&self, now: f64) -> f32 {
        self.track.value(now)
    }

    /// 此刻的速度（单位 / 秒）
    #[cfg(test)]
    pub(crate) fn velocity(&self, now: f64) -> f32 {
        self.track.velocity(now)
    }

    /// 正在走向（或已停在）的值
    pub(crate) fn target(&self) -> f32 {
        self.track.target()
    }

    /// 走完的时刻（动画时间）
    pub(crate) fn end(&self) -> f64 {
        self.track.end()
    }

    pub(crate) fn done(&self, now: f64) -> bool {
        self.track.done(now)
    }

    /// 从当前值重新指向 to；剩余距离（满程为 1）即时长缩短比例，起步接住此刻的速度
    pub(crate) fn retarget(&mut self, to: f32, now: f64, dur: f32, delay: f32) {
        self.track.retarget(to, now, dur, delay, self.ease);
    }

    /// 从当前值走满时长到 to，起步接住此刻的速度（目标是连续变的位置、宽度，不按距离缩短）
    pub(crate) fn redirect(&mut self, to: f32, now: f64, dur: f32, delay: f32) {
        self.track.redirect(to, now, dur, delay, self.ease);
    }

    /// 坐标整体换了（新的一页顶进来，旧的位置挪成 from）：从 from 带着此刻的速度与加速度走满时长到 to。停着时同 jump
    pub(crate) fn carry(&mut self, from: f32, to: f32, now: f64, dur: f32, delay: f32) {
        self.track = self.track.carried(from, to, now, dur, delay, self.ease);
    }

    /// 从指定值静止出发、以完整时长走向 to
    pub(crate) fn jump(&mut self, from: f32, to: f32, now: f64, dur: f32, delay: f32) {
        self.track.jump(from, to, now, dur, delay, self.ease);
    }
}

/// 交给显卡逐帧求值的位移与不透明度（见 silky_flat 的 motion.rs）：now 为这一帧的动画时间，end 为全部走完的动画时间，
/// pose 按动画时间求值。动画期间场景未变时，每帧只把这些闭式求一次。
pub(crate) fn motion(now: f64, end: f64, pose: impl Fn(f64) -> silky_flat::Pose + 'static) -> silky_flat::Motion {
    silky_flat::Motion::new(end - now, move |t| pose(now + t))
}

#[cfg(test)]
mod tests {
    use super::Tween;
    use silky_flat::rise::easing::Bezier;

    const LINEAR: Bezier = Bezier { x1: 0.0, y1: 0.0, x2: 1.0, y2: 1.0 };

    #[test]
    fn retarget_starts_from_current_value_with_shortened_duration() {
        let mut t = Tween::rest(0.0, LINEAR);
        t.retarget(1.0, 0.0, 1.0, 0.0);
        assert!((t.value(0.25) - 0.25).abs() < 1e-3);
        t.retarget(0.0, 0.25, 1.0, 0.0);
        assert!((t.value(0.25) - 0.25).abs() < 1e-3, "反向不跳变");
        assert_eq!(t.value(0.5 + 1e-3), 0.0, "只走了 0.25 的距离，收回只用 0.25s");
        assert!(t.done(0.6));
    }

    /// 不被打断时与 rise 的 Bezier 逐位相同（抽屉的曲线）
    #[test]
    fn an_uninterrupted_drawer_is_the_css_curve() {
        let ease = crate::view::widgets::drawer::DRAWER_EASE;
        let mut t = Tween::rest(0.0, ease);
        t.retarget(1.0, 3.0, 0.7, 0.15);
        for i in 0..=100 {
            let now = 3.0 + f64::from(i) * 0.009;
            let want = ease.eval((((now - 3.0) as f32) - 0.15) / 0.7);
            assert_eq!(t.value(now), want, "{now}");
        }
    }

    /// 抽屉打开途中点关闭：位置连续，速度也连续（以前一帧之间从往外变成以设计的起步速度往回）
    #[test]
    fn reversing_the_drawer_mid_flight_keeps_its_speed() {
        let ease = crate::view::widgets::drawer::DRAWER_EASE;
        let mut t = Tween::rest(0.0, ease);
        t.retarget(1.0, 0.0, 0.7, 0.0);
        let at = 0.05;
        let (p, v) = (t.value(at), t.velocity(at));
        t.retarget(0.0, at, 0.7, 0.0);
        assert_eq!(t.value(at), p);
        let after = (t.value(at + 1e-4) - p) / 1e-4;
        assert!(v > 3.0 && (after - v).abs() < 0.1 * v, "{v} → {after}");
        assert_eq!(t.value(t.end()), 0.0);
    }

    #[test]
    fn jump_keeps_full_duration_beyond_unit_distance() {
        let mut t = Tween::rest(0.0, LINEAR);
        t.jump(2.0, 0.0, 1.0, 0.5, 0.0);
        assert_eq!(t.value(1.0), 2.0);
        assert!((t.value(1.25) - 1.0).abs() < 1e-3);
        assert_eq!(t.value(1.5), 0.0);
    }
}
