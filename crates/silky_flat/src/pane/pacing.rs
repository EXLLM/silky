//! 帧的节奏：空闲多久收缩缓存，帧回调慢了时改成提前画。

use std::time::{Duration, Instant};

/// 多久没出帧算空闲（见 Pane::trim_when_idle）
pub(super) const IDLE_TRIM_AFTER: Duration = Duration::from_secs(10);

/// 这么多帧之内赶不上两次，就改成提前画（见 AheadPacing）
pub(super) const MISS_WINDOW: u32 = 64;
/// 动画停下这么久之后才回到帧回调时现画：一串帧常常紧跟着另一串，每串开头都要再掉两帧才切换的话，每次动画都顿一下
pub(super) const AHEAD_HOLD: Duration = Duration::from_secs(3);

/// 隔着定时器的帧按刷新周期取整时最多比要的间隔长出一个周期的这一比例（见 paced_next）：天空要的 32 ms 在 60Hz 屏上按两个周期走；
/// 视频的帧间隔不会因此变长到跳过视频帧（30 帧的视频在 144Hz 屏上按四个周期，不是五个）
pub(super) const PACE_SLACK: f64 = 0.1;

/// 隔着定时器的下一帧：返回 (什么时候要帧, 那一帧该在什么时候开始)。began 为这一帧开始的时刻，
/// due 为上一次定下的“该开始”的时刻，vsync 为要了帧总要等到下一次垂直同步的回调才画（移动端，见 Platform::frames_wait_for_vsync）。
/// - 从这一帧开始时算起，不从画完算：以前定时器在画完之后才开始计时，画这一帧的时间加进了间隔，
///   由回调驱动的平台上等来的回调总要再晚一个周期，慢设备上水波的“隔一帧重放”成了隔两帧（60Hz 上只剩 20 帧），
///   天空、30 帧的视频背景也只有 20 帧；
/// - 间隔按刷新周期取整（不足一个按一个）：屏幕一个周期一个周期地换画面，不是整数个周期的间隔只会一会儿两个、一会儿三个周期；
/// - 等回调的平台提前半个周期要：要了之后等来的就是该开始的那一次回调，回调到得早晚差一点也不会错过或多等一个周期；
/// - 要了就画的平台（Windows、macOS、X11：FIFO 再等垂直同步；Wayland：上一帧的帧回调早到了）接着上一次定下的时刻走，
///   间隔不随定时器、事件循环的那点延迟一帧帧变长，不会每过几十帧就有一帧多停一个周期。落后了半个间隔以上就从这一帧重新算
pub(super) fn paced_next(every: Duration, began: Instant, due: Option<Instant>, refresh: Option<Duration>, vsync: bool) -> (Instant, Instant) {
    let period = refresh.filter(|p| (Duration::from_millis(2)..Duration::from_millis(70)).contains(p));
    let (every, lead) = match period {
        Some(p) => {
            let n = (every.as_secs_f64() / p.as_secs_f64() + PACE_SLACK).floor().max(1.0);
            (p.mul_f64(n), if vsync { p / 2 } else { Duration::ZERO })
        }
        None => (every, Duration::ZERO),
    };
    let base = match due {
        Some(d) if !vsync && began < d + every / 2 => d,
        _ => began,
    };
    let next = base + every;
    (next - lead, next)
}

/// Wayland 上一帧什么时候画。
///
/// 合成器每次刷新先画完自己的一帧才发帧回调，新内容要赶在下一次刷新之前提交：回调到了才开始画的话，一帧能用的时间
/// 只有刷新周期减去合成器自己的耗时。144Hz 下实测只剩 3～4 毫秒，大窗口里显卡一忙就赶不上，帧间隔在 7 和 14 毫秒之间来回跳。
/// 赶不上的时候改成提前画：回调到了先呈现上一次已经画好、提交了的那一帧（一定赶得上），接着画下一帧，
/// 一帧能用的时间变成整整一个刷新周期，代价是画面晚一帧。没掉帧时不切换，点击、打字仍是最短的延迟。
///
/// 提前画的那一阵里，新的一串帧从头一帧起就提前画。头一帧现画、第二帧才改提前画的话，第二帧前面没有攒着的帧可呈现、
/// 也就没登记帧回调，紧接着来的重画请求立刻就到：第二帧刚提交给显卡就呈现，显卡没画完赶不上这次合成，
/// 头一帧在屏上停两次刷新（抽屉、帘幕一动就先顿一下）
pub(super) struct AheadPacing {
    pub(super) ahead: bool,
    /// 上一帧开始的时刻
    pub(super) last: Instant,
    /// 上一帧动画（紧接着前一帧画的）开始的时刻。定时器隔一阵重放的帧（天空、视频）不算：它们一直在出，
    /// 按任意一帧算停了多久的话，掉过一次帧之后就再也回不到现画
    pub(super) last_chained: Instant,
    /// 离上一次赶不上过了多少帧
    pub(super) since_miss: u32,
}

impl AheadPacing {
    pub(super) fn new() -> Self {
        let now = crate::frame_clock::wall_now();
        Self { ahead: false, last: now, last_chained: now, since_miss: MISS_WINDOW }
    }

    /// 每帧开始时调用，返回这一帧要不要提前画。chained 为紧接着上一帧，start 为整个重画的一帧（可能是一串帧的头一帧，
    /// 定时器隔一阵重放的不是）。refresh 为 None 时平台不靠帧回调定节奏，或者不知道刷新周期
    pub(super) fn begin(&mut self, now: Instant, chained: bool, start: bool, refresh: Option<Duration>) -> bool {
        let gap = now.saturating_duration_since(std::mem::replace(&mut self.last, now));
        if !chained {
            if now.saturating_duration_since(self.last_chained) > AHEAD_HOLD {
                self.ahead = false;
                self.since_miss = MISS_WINDOW;
            }
            return start && self.ahead;
        }
        self.last_chained = now;
        if self.ahead {
            return true;
        }
        let Some(t) = refresh else { return false };
        // 隔得更久的是窗口被遮住、合成器没有刷新，与一帧画多久无关
        if gap > t * 3 / 2 && gap < t * 4 {
            self.ahead = self.since_miss < MISS_WINDOW;
            self.since_miss = 0;
        } else {
            self.since_miss = self.since_miss.saturating_add(1);
        }
        self.ahead
    }
}

#[cfg(test)]
#[path = "pacing_test.rs"]
mod pacing_tests;
