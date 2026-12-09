//! 帧率上限（应用设置里的“帧率”）。
//!
//! 默认（Vsync）照旧跟着显示器的垂直同步：交换链 FIFO（Wayland、移动端 Mailbox + 帧回调），一次刷新最多一帧。
//! 设了上限（Cap）或解锁（Unlocked）时不再等垂直同步：交换链换成 Mailbox（没有就 Immediate），Wayland 上也不登记帧回调，
//! 画完就能接着画下一帧，所以帧率可以比显示器的刷新率高。上限由 Pane::draw 开头按定时器压住（见 min_interval），
//! 解锁则完全不限。动画的时刻这时按真实时间走，不按刷新周期锁相（见 frame_clock.rs）：出帧比刷新快时锁相会越走越快

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameLimit {
    /// 跟着垂直同步（默认）
    Vsync,
    /// 每秒最多这么多帧，可以高于显示器的刷新率
    Cap(u32),
    /// 完全不限
    Unlocked,
}

/// 上限能设的范围（帧/秒）
pub const FRAME_CAP_RANGE: (u32, u32) = (10, 1000);

/// 0 = Vsync，u32::MAX = Unlocked，其余是每秒的帧数
static LIMIT: AtomicU32 = AtomicU32::new(0);

pub fn set_frame_limit(limit: FrameLimit) {
    let v = match limit {
        FrameLimit::Vsync => 0,
        FrameLimit::Cap(n) => n.clamp(FRAME_CAP_RANGE.0, FRAME_CAP_RANGE.1),
        FrameLimit::Unlocked => u32::MAX,
    };
    LIMIT.store(v, Ordering::Relaxed);
}

pub fn frame_limit() -> FrameLimit {
    match LIMIT.load(Ordering::Relaxed) {
        0 => FrameLimit::Vsync,
        u32::MAX => FrameLimit::Unlocked,
        n => FrameLimit::Cap(n),
    }
}

/// 不跟垂直同步：交换链不等刷新，也不靠帧回调定节奏
pub(crate) fn free_running() -> bool {
    frame_limit() != FrameLimit::Vsync
}

/// 有上限时相邻两帧开始的最短间隔
pub(crate) fn min_interval() -> Option<Duration> {
    match frame_limit() {
        FrameLimit::Cap(n) => Some(Duration::from_secs_f64(1.0 / f64::from(n.max(1)))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_round_trips_and_clamps() {
        set_frame_limit(FrameLimit::Cap(5));
        assert_eq!(frame_limit(), FrameLimit::Cap(FRAME_CAP_RANGE.0));
        set_frame_limit(FrameLimit::Cap(240));
        assert_eq!(frame_limit(), FrameLimit::Cap(240));
        assert!(free_running() && min_interval().is_some());
        set_frame_limit(FrameLimit::Unlocked);
        assert!(free_running() && min_interval().is_none());
        set_frame_limit(FrameLimit::Vsync);
        assert!(!free_running());
    }
}
