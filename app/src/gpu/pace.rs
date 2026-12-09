//! 显卡跟不跟得上：量几处逐帧在显卡上动的效果实际出帧的间隔，跟不上时把重的效果降一档，宽裕了再慢慢升回去。
//! Windows 的核显、手机上森林与水波纹一起时一帧几十毫秒，滚动、拖动都跟着一顿一顿的。
//!
//! - 天空每隔整数个刷新周期画一次（见 sky.rs 的 update_interval）：两次之间的间隔远超过它，就是天空自己画不完，天空的内部分辨率降一档（[`detail`]，
//!   见 silky_sky 的 FOREST_PIXELS、COMPOSITE_PIXELS：森林整个画面、别的场景全分辨率的合成）；
//! - 水波纹、墨水在动时每个刷新周期都重放一帧：相邻两帧的间隔超过刷新周期一截，就算这台设备跟不上（[`slow`]，
//!   之后水波纹隔一帧重放、墨水降精度，再慢就换回模糊的色块）。被节流之后帧间隔本来就长，量不出宽裕没有：这一项不往回升。
//!
//! 量的是真实时间（Instant::now），帧间隔里也有排版的 CPU 时间：卡的时候降这几样不会更糟

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// 逐帧动画的帧间隔超过刷新周期的这么多倍、又超过 SLOW_MIN 秒，算跟不上
const SLOW_K: f32 = 1.6;
const SLOW_MIN: f32 = 1.0 / 40.0;
/// 超过这么久（秒）算很慢：墨水不再在流体里化开，换回模糊的色块
const CRAWL: f32 = 1.0 / 18.0;
/// 天空两次更新的间隔超过预定间隔的这么多倍算画不完，低于这么多倍算宽裕
const SKY_SLOW: f32 = 1.35;
const SKY_FAST: f32 = 1.12;
/// 森林的细节每档的比例、最低到多少；两次调档至少隔这么久（秒）：换分辨率要重建贴图、累积的画面作废
const STEP_DOWN: f32 = 0.8;
const STEP_UP: f32 = 1.1;
const DETAIL_MIN: f32 = 0.6;
const SETTLE: f32 = 2.5;
/// 两帧隔了这么久（秒）不算连续出帧（停了一会儿又动）
const GAP: f32 = 0.2;
/// 平滑：每次往新的间隔靠这么多；攒够这么多次才下结论
const BLEND: f32 = 0.08;
const WARM: u32 = 24;

#[derive(Clone, Copy)]
struct Meter {
    at: Option<Instant>,
    avg: f32,
    samples: u32,
}

impl Meter {
    const NEW: Self = Self { at: None, avg: 0.0, samples: 0 };

    /// 记一次，返回攒够了样本的平均间隔
    fn tick(&mut self, now: Instant, gap: f32) -> Option<f32> {
        let dt = self.at.replace(now).map(|t| now.saturating_duration_since(t).as_secs_f32());
        let Some(dt) = dt.filter(|d| *d < gap) else {
            self.samples = 0;
            return None;
        };
        self.avg = if self.samples == 0 { dt } else { self.avg + (dt - self.avg) * BLEND };
        self.samples += 1;
        (self.samples >= WARM).then_some(self.avg)
    }
}

struct Pace {
    frame: u64,
    frames: Meter,
    sky: Meter,
    detail: f32,
    changed: Option<Instant>,
    slow: bool,
    crawl: bool,
}

static PACE: Mutex<Pace> = Mutex::new(Pace { frame: u64::MAX, frames: Meter::NEW, sky: Meter::NEW, detail: 1.0, changed: None, slow: false, crawl: false });

fn pace() -> MutexGuard<'static, Pace> {
    PACE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn period() -> f32 {
    crate::motion::clock::display_refresh().unwrap_or(1.0 / 60.0).clamp(1.0 / 240.0, 1.0 / 20.0)
}

/// 逐帧动着的效果（水波纹、墨水）在第 frame 帧画了一次（同一帧里多处报只算一次）
pub(crate) fn frame(frame: u64) {
    let mut p = pace();
    if p.frame == frame {
        return;
    }
    p.frame = frame;
    let Some(avg) = p.frames.tick(Instant::now(), GAP) else { return;
    };
    if avg > (period() * SLOW_K).max(SLOW_MIN) {
        p.slow = true;
    }
    if avg > CRAWL {
        p.crawl = true;
    }
}

/// 天空按预定间隔 every（秒，已经是整数个刷新周期，见 sky.rs 的 update_interval）更新了一次
pub(crate) fn sky(every: f32) {
    let mut p = pace();
    let now = Instant::now();
    let Some(avg) = p.sky.tick(now, every * 6.0) else { return;
    };
    if p.changed.is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() < SETTLE) {
        return;
    }
    let due = every;
    let detail = if avg > due * SKY_SLOW {
        (p.detail * STEP_DOWN).max(DETAIL_MIN)
    } else if avg < due * SKY_FAST {
        (p.detail * STEP_UP).min(1.0)
    } else {
        p.detail
    };
    if (detail - p.detail).abs() > 1e-3 {
        p.detail = detail;
        p.changed = Some(now);
        // 换了分辨率，之前的间隔不算
        p.sky = Meter::NEW;
    }
}

/// 天空的细节（0.6..1，见 SkyInput::detail）
pub(crate) fn detail() -> f32 {
    pace().detail
}

/// 这台设备跟不上逐帧的水波纹、墨水：水波纹隔一帧重放，墨水降精度
pub(crate) fn slow() -> bool {
    pace().slow
}

/// 慢得厉害：墨水换回模糊的色块
pub(crate) fn crawl() -> bool {
    pace().crawl
}

#[cfg(test)]
mod tests {
    use super::Meter;
    use std::time::{Duration, Instant};

    #[test]
    fn meter_needs_continuous_frames() {
        let mut m = Meter::NEW;
        let t0 = Instant::now();
        let mut out = None;
        for k in 0..40u32 {
            out = m.tick(t0 + Duration::from_millis(u64::from(k) * 30), 0.2);
        }
        assert!(out.is_some_and(|a| (a - 0.03).abs() < 1e-3));
        // 停了一会儿：从头攒
        assert!(m.tick(t0 + Duration::from_secs(5), 0.2).is_none());
        assert!(m.tick(t0 + Duration::from_millis(5016), 0.2).is_none());
    }
}
