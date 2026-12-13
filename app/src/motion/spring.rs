use std::time::Instant;

/// 弹簧按时间求值（见 silky_flat 的 segment.rs）：值只取决于此刻离切段的时刻多久，与显卡上的层走同一条时间轴（ease::secs）。
/// 闭式解也在那边，回弹、滚动的物理直接用
/// 用三阶还是二阶、为什么不用更高阶的，见 silky_flat::spring::smooth_or_critical
pub(crate) use silky_flat::spring::{
    peak_time, respond, set_third_order, smooth_or_critical, third_order, unseen_zeta, Damping, Spring, SMOOTH_RATIO, UNSEEN,
};

/// 显卡上逐步解的模拟（玻璃的水面、墨水）一步最多走多久：数值解的一步太长会发散，卡了一下之后不一下子跳到终点。
/// 弹簧不用它（按时间求值，帧隔多久都一样）
const STEP_MAX: f32 = 1.0 / 15.0;

/// 逐步解的模拟自己的钟：上一步的时刻 → 这一步走多少秒（不超过 STEP_MAX）。
/// 头一步（或停下之后重新开始）没有上一次可比，按显示器的刷新周期走一帧
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ticker {
    last: Option<Instant>,
}

impl Ticker {
    pub(crate) const fn new() -> Self {
        Self { last: None }
    }

    /// 推进到 now，返回这一步的秒数
    pub(crate) fn dt(&mut self, now: Instant) -> f32 {
        let dt = match self.last {
            Some(t) => now.saturating_duration_since(t).as_secs_f32().min(STEP_MAX),
            None => crate::motion::clock::display_refresh().unwrap_or(1.0 / 120.0),
        };
        self.last = Some(now);
        dt
    }

    /// 停下：下一次从头一步起步
    pub(crate) fn rest(&mut self) {
        self.last = None;
    }
}

/// 动画此刻的时间（秒，silky_flat::now() 换到 ease::secs 的时间轴上）
#[inline]
pub(crate) fn now() -> f64 {
    silky_flat::ease::secs(silky_flat::now())
}

/// 每帧都在变的目标（跟着量出来的高度、跟手）从哪一刻起换：目标是上一帧之后变的，从上一帧 prev 起换，
/// 与以前逐帧推进时新目标管整整一步一样，不多晚一帧。连续帧按实际间隔（包括掉帧）走。头一帧或停过一阵只往前算一个刷新周期，
/// 停着的弹簧不会一下子补走停着的那一段
pub(crate) fn since(prev: f64, now: f64) -> f64 {
    let frame = f64::from(crate::motion::clock::display_refresh().unwrap_or(1.0 / 120.0));
    target_start(prev, now, frame)
}

fn target_start(prev: f64, now: f64, frame: f64) -> f64 {
    // 最慢支持的刷新周期内视为连续，在低刷新率下至少容下两帧。
    let continuous = f64::from(crate::motion::clock::REFRESH_MAX).max(2.0 * frame);
    if prev.is_finite() && now - prev <= continuous { prev.min(now) } else { now - frame }
}

#[cfg(test)]
mod tests {
    use super::{Ticker, STEP_MAX};
    use std::time::{Duration, Instant};

    #[test]
    fn target_uses_elapsed_time_until_idle() {
        for hz in [60.0, 90.0, 120.0, 144.0, 240.0] {
            let frame = 1.0 / hz;
            for dt in [frame, 2.0 * frame, 0.05] {
                assert_eq!(super::target_start(1.0, 1.0 + dt, frame), 1.0);
            }
            for prev in [f64::NEG_INFINITY, f64::NAN, 0.0] {
                assert_eq!(super::target_start(prev, 1.0, frame), 1.0 - frame);
            }
            assert_eq!(super::target_start(1.1, 1.0, frame), 1.0);
        }
    }

    #[test]
    fn ticker_starts_with_one_refresh_and_caps_stalls() {
        // 显示器的刷新周期是全局的，别的测试可能同时在设：只按此刻读到的比
        let first = || crate::motion::clock::display_refresh().unwrap_or(1.0 / 120.0);
        let mut t = Ticker::new();
        let t0 = Instant::now();
        assert!((t.dt(t0) - first()).abs() < 1e-6, "头一步走一个刷新周期");
        assert!((t.dt(t0 + Duration::from_millis(7)) - 0.007).abs() < 1e-6);
        assert!((t.dt(t0 + Duration::from_secs(3)) - STEP_MAX).abs() < 1e-6, "卡了很久也只走 STEP_MAX");
        t.rest();
        assert!((t.dt(t0 + Duration::from_secs(9)) - first()).abs() < 1e-6, "停下之后重新起步");
    }
}
