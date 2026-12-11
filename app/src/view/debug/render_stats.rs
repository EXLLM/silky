//! 调试用渲染计数：设置 SILKY_RENDER_STATS 后每秒向 stderr 打印一次各视图的 render 次数。
//! 根视图每次绘制都会重跑，它的次数即帧数；chat 是消息列表写表的次数（推进时写的、引擎到点要求重写的都算）。
//! 用来确认光标闪烁、打字只重绘输入框，滚动、消息入场时消息列表保持缓存。
//! 另按刷新周期统计动画途中相连两帧的间隔（gaps，空闲之后被事件唤醒的那一帧不算）：动画匀速时只有一档，两档交替出现就是帧间隔不均（顿挫）；
//! 动态角色单独统计换上新一帧的间隔（rig，见 vn_cast.rs 的 Pace）。
//! UI 线程更新一帧的耗时看 SILKY_FRAME_STATS 的 tree（silky_flat 的 renderer/profile.rs）

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

static CHAT_RENDERS: AtomicU32 = AtomicU32::new(0);
static INPUT_RENDERS: AtomicU32 = AtomicU32::new(0);

/// 间隔按刷新周期取整后的档数，末档收拢更长的间隔
const GAP_BINS: usize = 8;
/// 比这长的间隔算作空闲（两段动画之间），不计入统计
const IDLE_GAP: Duration = Duration::from_millis(250);
/// 界面不重建时多久报一次
const REPLAY_REPORT: Duration = Duration::from_millis(1100);
/// 拿不到显示器刷新率时按 60Hz 折算
const FALLBACK_REFRESH: Duration = Duration::from_micros(16_667);

/// 消息列表写了一遍表
#[inline]
pub(in crate::view) fn count_chat() {
    CHAT_RENDERS.fetch_add(1, Relaxed);
    #[cfg(test)]
    CHAT_HERE.set(CHAT_HERE.get() + 1);
}

#[cfg(test)]
thread_local! {
    /// 这个线程里消息列表写表的次数：离屏窗口与测试在同一个线程，别的测试同时在写也数不进来
    static CHAT_HERE: Cell<u32> = const { Cell::new(0) };
}

/// 这个线程里消息列表一共写了几遍表
#[cfg(test)]
pub(in crate::view) fn chat_writes_here() -> u32 {
    CHAT_HERE.get()
}

#[inline]
pub(in crate::view) fn count_input() {
    INPUT_RENDERS.fetch_add(1, Relaxed);
}

thread_local! {
    static RIG: RefCell<Gaps> = RefCell::new(Gaps::default());
    /// 上一次打印的时刻：界面不重建时根视图不走 frame，由 rig_swapped 打印
    static PRINTED: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SILKY_RENDER_STATS").is_some())
}

/// 一帧 2D Rig 此刻换上（窗口空闲时即此刻绘制，随后的那次刷新上屏）
pub(in crate::view) fn rig_swapped(at: Instant, cost: Duration) {
    RIG.with_borrow_mut(|g| {
        g.add(at, crate::motion::clock::display_refresh().map(Duration::from_secs_f32));
        g.note = cost;
    });
    // 只有人物在动的时候根视图不重建（见 Pane::replay_frames），这里接着报 rig 这一项
    if enabled() && PRINTED.get().is_none_or(|t| at.duration_since(t) >= REPLAY_REPORT) {
        PRINTED.set(Some(at));
        eprintln!("[render/s] replay · frames 0 · chat 0 · input 0 · gaps(vsync) - · rig {}", RIG.with_borrow_mut(Gaps::take));
    }
}

/// 相邻两个时刻的间隔按刷新周期取整后计数
#[derive(Default)]
struct Gaps {
    last: Option<Instant>,
    /// 下标 n：隔了约 n 个刷新周期
    bins: [u32; GAP_BINS],
    max: Duration,
    /// 附带显示的耗时（动态角色画一帧的耗时估计）
    note: Duration,
}

impl Gaps {
    fn add(&mut self, now: Instant, refresh: Option<Duration>) {
        let Some(gap) = self.last.replace(now).map(|t| now - t).filter(|g| *g < IDLE_GAP) else { return;
        };
        let refresh = refresh.unwrap_or(FALLBACK_REFRESH).as_secs_f32();
        let n = (gap.as_secs_f32() / refresh).round() as usize;
        self.bins[n.min(GAP_BINS - 1)] += 1;
        self.max = self.max.max(gap);
    }

    /// 打印后清零（last 留着，跨秒的间隔照常计入）
    fn take(&mut self) -> String {
        let bins: Vec<String> = self.bins.iter().enumerate().filter(|(_, c)| **c > 0).map(|(n, c)| format!("{n}:{c}")).collect();
        let note = if self.note.is_zero() { String::new() } else { format!(" · cost {:.1}ms", self.note.as_secs_f32() * 1000.0) };
        let s = if bins.is_empty() { "-".into() } else { format!("{} · max {:.1}ms{note}", bins.join(" "), self.max.as_secs_f32() * 1000.0) };
        self.bins = [0; GAP_BINS];
        self.max = Duration::ZERO;
        s
    }
}

pub(in crate::view) struct RenderStats {
    enabled: bool,
    since: Instant,
    frames: u32,
    gaps: Gaps,
}

impl RenderStats {
    pub(in crate::view) fn from_env() -> Self {
        Self {
            enabled: enabled(),
            since: Instant::now(),
            frames: 0,
            gaps: Gaps::default(),
        }
    }

    /// 根视图每次 render 调用一次
    pub(in crate::view) fn frame(&mut self, refresh: Option<Duration>, chained: bool) {
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        // 空闲之后被事件唤醒的一帧：与上一帧的间隔不是掉帧
        if !chained {
            self.gaps.last = None;
        }
        self.gaps.add(now, refresh);
        self.frames += 1;
        let secs = self.since.elapsed().as_secs_f32();
        if secs < 1.0 {
            return;
        }
        eprintln!(
            "[render/s] {} · frames {:.0} · chat {:.0} · input {:.0} · gaps(vsync) {} · l2d {}",
            refresh.map_or("?Hz".into(), |r| format!("{:.0}Hz", 1.0 / r.as_secs_f32())),
            self.frames as f32 / secs,
            CHAT_RENDERS.swap(0, Relaxed) as f32 / secs,
            INPUT_RENDERS.swap(0, Relaxed) as f32 / secs,
            self.gaps.take(),
            RIG.with_borrow_mut(Gaps::take),
        );
        self.frames = 0;
        self.since = now;
        PRINTED.set(Some(now));
    }
}
