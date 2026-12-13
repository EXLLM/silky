use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use crate::consts::DT_MIN;

/// 比这长的间隔不是刷新周期（卡了、停过），不拿来估计刷新率
pub(super) const REFRESH_MAX: f32 = 1.0 / 15.0;

/// 显示器的刷新间隔（秒，f32 的位），0 表示未知。根视图每帧按窗口所在的显示器更新（见 set_display_refresh）
static DISPLAY_REFRESH: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set_display_refresh(interval: Option<Duration>) {
    let secs = interval.map_or(0.0, |d| d.as_secs_f32());
    let secs = if (DT_MIN..=REFRESH_MAX).contains(&secs) { secs } else { 0.0 };
    DISPLAY_REFRESH.store(secs.to_bits(), Relaxed);
}

pub(crate) fn display_refresh() -> Option<f32> {
    let secs = f32::from_bits(DISPLAY_REFRESH.load(Relaxed));
    (secs > 0.0).then_some(secs)
}
