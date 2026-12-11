//! 动画的时钟：一帧里所有的动画按同一个时刻求值，这个时刻按显示器的刷新锁相。
//!
//! 以前每处动画各自读 `Instant::now()`：同一帧里先画的和后画的差着布局、绘制的那一两毫秒，彼此对不齐；
//! 帧开始的时刻本身又随帧回调的到达抖动 ±0.5 ms，到了 144Hz（6.9 ms 一帧）就是 ±7% 的速度抖动，快的平移一顿一顿的。
//! 屏幕却是严格按刷新周期一帧一帧显示的：动画该推进的就是整数个刷新周期。
//!
//! 这里每帧开头定下这一帧的时刻（[`FrameClock::tick`]）：连续出帧时是上一帧的时刻加上整数个周期（掉了帧就是两个、三个），
//! 再以 1/10 的比例慢慢拉向真实时间，长期不漂（离真实时间总在半个周期以内）；刚从静止醒来的那一帧直接取真实时间。
//! 画这一帧期间 [`now`] 返回它；处理事件、后台线程里返回真实时间。量耗时（帧统计、超时）要用 `Instant::now()`，不用它

use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    static FRAME: Cell<Option<Instant>> = const { Cell::new(None) };
    static REPLAYED: Cell<Option<Instant>> = const { Cell::new(None) };
    static INPUT: Cell<Option<Instant>> = const { Cell::new(None) };
    static FROZEN: Cell<Option<Instant>> = const { Cell::new(None) };
    static VSYNC: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// 在平台的帧回调里画一帧期间，记下这次垂直同步的时刻（安卓 AChoreographer 的 frame_time_nanos、
/// iOS CADisplayLink 的 timestamp）：这一帧动画的时刻按它定（见 Pane::draw），不按回调到了、开始画的那一刻。
/// 回调晚到的那一两毫秒不再算进动画里；从静止醒来的头一帧也直接落在刷新的相位上，不用等锁相几帧慢慢拉过去
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn with_vsync<R>(t: Instant, f: impl FnOnce() -> R) -> R {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            VSYNC.set(None);
        }
    }
    VSYNC.set(Some(t));
    let _clear = Clear;
    f()
}

/// 这一帧的垂直同步时刻（只在帧回调里有，取一次就清掉）
pub(crate) fn take_vsync() -> Option<Instant> {
    VSYNC.take()
}

/// 定住动画的时刻（None 恢复）：同一刻的画面画两遍来对照（见 platform/headless.rs 的 verify）
#[cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
pub(crate) fn freeze(t: Option<Instant>) {
    FROZEN.set(t);
}

/// 正在派发的输入事件发生的时刻：平台给了事件的时间戳时是它（安卓一帧里攒下的触点各有各的时刻，比处理它们的时刻早），
/// 否则是真实时间。手势的速度要按它算（见 velocity.rs）：一批事件几乎同时处理，按处理的时刻算间隔，速度会被放大好几倍
pub fn input_time() -> Instant {
    INPUT.with(Cell::get).unwrap_or_else(wall_now)
}

/// 派发一个发生在 t 时刻的输入事件期间，input_time 返回 t
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn with_input_time<R>(t: Instant, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            INPUT.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(INPUT.with(|c| c.replace(Some(t))));
    f()
}

/// 最近一次沿用场景、只按时刻推进各动画层的帧时刻（见 motion.rs）。动画都按时间求值，不用据此补帧；
/// 测试拿它看画面上的动画走到了哪个时刻
pub fn last_replay() -> Option<Instant> {
    REPLAYED.with(Cell::get)
}

pub(crate) fn note_replay(t: Instant) {
    REPLAYED.with(|c| c.set(Some(t)));
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn replace_last_replay(t: Option<Instant>) -> Option<Instant> {
    REPLAYED.replace(t)
}

/// 动画此刻的时间：画一帧的时候是这一帧的时刻，别的时候是真实时间
pub fn now() -> Instant {
    FRAME.with(Cell::get).or(FROZEN.get()).unwrap_or_else(wall_now)
}

/// 单调时钟。离屏按固定时间驱动时，定时器和事件也走同一条时间轴。
pub fn wall_now() -> Instant {
    schedule_at(Instant::now())
}

pub(crate) fn schedule_at(real: Instant) -> Instant {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Some(t) = crate::platform::headless::virtual_time() {
        return t;
    }
    real
}

/// 画一帧期间把动画的时刻定为 t，返回的守卫放掉时恢复原样
pub(crate) fn enter(t: Instant) -> Guard {
    Guard(FRAME.with(|c| c.replace(Some(t))))
}

pub(crate) struct Guard(Option<Instant>);

impl Drop for Guard {
    fn drop(&mut self) {
        FRAME.with(|c| c.set(self.0));
    }
}

/// 拉向真实时间的比例：每帧把剩下的偏差消掉这么多
const PULL: f64 = 0.1;

#[derive(Default)]
pub(crate) struct FrameClock {
    last: Option<Instant>,
}

impl FrameClock {
    /// 这一帧的时刻。t 为帧开始的真实时间，period 为刷新周期（不知道时为 None），chained 为紧接着上一帧（动画连着出帧）
    pub(crate) fn tick(&mut self, t: Instant, period: Option<Duration>, chained: bool) -> Instant {
        if let Some(t) = FROZEN.get() {
            self.last = Some(t);
            return t;
        }
        let p = period.filter(|p| (Duration::from_millis(2)..Duration::from_millis(70)).contains(p)).map(|p| p.as_secs_f64());
        let out = match (self.last, p) {
            (Some(last), Some(p)) if chained => {
                // 走整数个周期：这样走到的时刻离真实时间总在半个周期以内，再按 PULL 拉近一点
                let gap = signed(t, last);
                let n = (gap / p).round().max(1.0);
                offset(last, n * p + (gap - n * p) * PULL)
            }
            _ => t,
        };
        // 不跑到真实时间前面去超过半个周期。报的刷新周期比实际出帧的间隔长（系统报 60Hz、屏幕跑 120/144Hz，
        // 或交换链不按垂直同步、出帧比刷新快）时上面每帧至少走一个周期，会越走越快，稳定下来领先真实时间九个“周期差”
        // （报 60 实际 144 时约 90 ms，不跟垂直同步时一两百毫秒）。事件里起步的动画按真实时间记起点
        // （拖着的设置按钮松手飞回、点开抽屉），画出来的第一帧就跳过开头一大截，曲线靠前的回位看上去是瞬移
        let out = match p {
            Some(p) => out.min(offset(t, 0.5 * p)),
            None => out,
        };
        // 不往回走：真实时间对齐时也不早于上一帧
        let out = match self.last {
            Some(last) if out <= last => last + Duration::from_micros(1),
            _ => out,
        };
        self.last = Some(out);
        out
    }
}

/// a − b（秒，可以为负）
fn signed(a: Instant, b: Instant) -> f64 {
    match a.checked_duration_since(b) {
        Some(d) => d.as_secs_f64(),
        None => -b.duration_since(a).as_secs_f64(),
    }
}

fn offset(t: Instant, secs: f64) -> Instant {
    if secs >= 0.0 {
        t + Duration::from_secs_f64(secs)
    } else {
        t.checked_sub(Duration::from_secs_f64(-secs)).unwrap_or(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: Duration = Duration::from_nanos(6_944_444);

    /// 帧回调的到达时间抖 ±0.6 ms：动画的时刻仍是一个周期一个周期地走
    #[test]
    fn jittery_callbacks_give_even_steps() {
        let mut c = FrameClock::default();
        let t0 = Instant::now();
        let jitter = [0.0, 0.5, -0.4, 0.6, -0.6, 0.2, -0.1, 0.55, -0.3, 0.0];
        let mut prev = c.tick(t0, Some(P), false);
        for (k, j) in jitter.iter().cycle().take(200).enumerate() {
            let real = offset(t0, (k + 1) as f64 * P.as_secs_f64() + j * 1e-3);
            let t = c.tick(real, Some(P), true);
            let step = signed(t, prev);
            // 锁相把偏差每帧消掉 10%：步长落在周期 ±0.1 ms 以内（原始的间隔差到 ±1.2 ms）
            assert!((step - P.as_secs_f64()).abs() < 1.2e-4, "第 {k} 帧步长 {step}");
            // 长期不漂：离真实时间不超过 1 ms
            assert!(signed(t, real).abs() < 1e-3, "第 {k} 帧漂了 {}", signed(t, real));
            prev = t;
        }
    }

    /// 掉了一帧：走两个周期，不是一个半
    #[test]
    fn a_missed_frame_advances_two_periods() {
        let mut c = FrameClock::default();
        let t0 = Instant::now();
        let a = c.tick(t0, Some(P), false);
        let b = c.tick(t0 + P, Some(P), true);
        let late = c.tick(t0 + P * 3 + Duration::from_micros(300), Some(P), true);
        assert!((signed(b, a) - P.as_secs_f64()).abs() < 1e-6);
        let step = signed(late, b);
        assert!((step - 2.0 * P.as_secs_f64()).abs() < 1e-4, "{step}");
    }

    /// 从静止醒来：直接取真实时间；卡了很久：走整数个周期，离真实时间不到半个周期；也从不往回走
    #[test]
    fn idle_frames_take_the_real_time_and_time_never_goes_back() {
        let mut c = FrameClock::default();
        let t0 = Instant::now();
        c.tick(t0, Some(P), false);
        let woke = t0 + Duration::from_millis(500);
        assert_eq!(c.tick(woke, Some(P), false), woke);
        let stalled = woke + P * 23 / 2 + Duration::from_micros(200);
        let t = c.tick(stalled, Some(P), true);
        assert!(signed(t, stalled).abs() <= 0.5 * P.as_secs_f64(), "卡了一下之后离真实时间 {}", signed(t, stalled));
        let earlier = c.tick(stalled - Duration::from_millis(5), Some(P), false);
        assert!(earlier > t);
    }

    /// 报的刷新周期比实际出帧的间隔长（报 60Hz，实际 144Hz 出帧）：动画的时刻不跑到真实时间前面去，
    /// 事件里按真实时间起步的动画不会一画就跳过开头
    #[test]
    fn a_too_long_period_does_not_run_ahead() {
        let mut c = FrameClock::default();
        let t0 = Instant::now();
        let reported = Duration::from_nanos(16_666_667);
        c.tick(t0, Some(reported), false);
        let mut prev = t0;
        for k in 1..400u32 {
            let real = t0 + P * k;
            let t = c.tick(real, Some(reported), true);
            assert!(signed(t, real) <= 0.5 * reported.as_secs_f64() + 1e-6, "第 {k} 帧领先 {}", signed(t, real));
            assert!(t > prev);
            prev = t;
        }
    }

    #[test]
    fn now_is_the_frame_time_only_while_drawing() {
        let t = Instant::now() + Duration::from_secs(3);
        assert!(now() < t);
        {
            let _g = enter(t);
            assert_eq!(now(), t);
        }
        assert!(now() < t);
    }
}
