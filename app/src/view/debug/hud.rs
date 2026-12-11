//! 顶栏 HUD：帧率、刷新率、流式积压、消息数。
//!
//! 帧数按窗口真正画出的帧数，只数动画途中相连的帧（见 FpsMeter）：读数低于刷新率就是真的掉帧了。
//! 停止出帧后补画一帧把读数换成 IDLE，不再一直显示最后那段动画的帧率

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use silky_flat::*;

use crate::view::ChatRoot;

/// 统计窗口：读数是最近这段时间里画出的帧
const FPS_WINDOW: Duration = Duration::from_millis(500);
/// 读数的刷新间隔（每帧都换字反而看不清）
const TEXT_EVERY: Duration = Duration::from_millis(200);
/// 停止出帧这么久之后补画一帧：窗口里已经没有帧，读数归零
const IDLE_AFTER: Duration = Duration::from_millis(550);

/// 最近 FPS_WINDOW 内相连的帧：(这一帧的时刻, 与前一帧的间隔)。
/// 界面按需出帧：静止时不画，光标闪一下、鼠标划过按钮只画几帧。按“窗口里的帧数 / 首末两帧的跨度”算的话，
/// 一小串帧之间的空闲也算进了跨度，明明每一帧都准时，读数却只有二三十。这里只数上一帧就要求接着画的帧（Pane::frame_chained）：
/// 动画途中真的掉帧照样算进去，空闲不算
#[derive(Default)]
pub(in crate::view) struct FpsMeter {
    frames: VecDeque<(Instant, Duration)>,
    last: Option<Instant>,
}

impl FpsMeter {
    pub(in crate::view) fn frame(&mut self, at: Instant, chained: bool) {
        if let Some(prev) = self.last.filter(|_| chained) {
            self.frames.push_back((at, at.saturating_duration_since(prev)));
        }
        self.last = Some(at);
        self.prune(at);
    }

    fn prune(&mut self, now: Instant) {
        while self.frames.front().is_some_and(|&(t, _)| now.saturating_duration_since(t) > FPS_WINDOW) {
            self.frames.pop_front();
        }
    }

    /// 此刻的帧率：窗口里相连的帧平均每秒几帧。窗口里没有相连的帧（停下来了）为 0。
    /// 画出的帧多于刷新次数时多出来的不会显示，以刷新率封顶
    pub(in crate::view) fn fps(&mut self, now: Instant, refresh_hz: Option<f32>) -> f32 {
        self.prune(now);
        let span: f32 = self.frames.iter().map(|f| f.1.as_secs_f32()).sum();
        if span <= 0.0 {
            return 0.0;
        }
        let fps = self.frames.len() as f32 / span;
        refresh_hz.map_or(fps, |hz| fps.min(hz))
    }
}

pub(in crate::view) struct Hud {
    /// 每出一帧记一次，不管是哪个视图在动（见 Pane::on_each_frame）：只在根视图重画时记的话，
    /// 消息列表自己在动、根视图不重画的那些帧都漏了
    meter: Rc<RefCell<FpsMeter>>,
    text: Str,
    text_at: Option<Instant>,
    /// 最近一帧（不含补画的那一帧）的时刻，补画任务据此判断是否已经停下
    last: Rc<Cell<Instant>>,
    /// 下一帧是停下后补画的：不计入帧数
    refresh: Rc<Cell<bool>>,
    watch: Option<Task<()>>,
}

impl Hud {
    pub(in crate::view) fn new() -> Self {
        Self {
            meter: Rc::default(),
            text: Str::new_static(" "),
            text_at: None,
            last: Rc::new(Cell::new(Instant::now())),
            refresh: Rc::new(Cell::new(false)),
            watch: None,
        }
    }

    pub(in crate::view) fn text(&self) -> Str {
        self.text.clone()
    }
}

impl ChatRoot {
    /// 根视图 render 时调用：登记每帧计数，按时刷新读数，并确保停下后会补画一帧
    pub(in crate::view) fn tick_hud(&mut self, fx: &mut Fx<Self>) {
        // 关着时不计帧，也不为补画读数多出一帧
        if !crate::theme::look().hud {
            return;
        }
        let now = Instant::now();
        let refresh = self.hud.refresh.replace(false);
        if !refresh {
            self.watch_idle(fx);
        }
        let (meter, last, pending) = (self.hud.meter.clone(), self.hud.last.clone(), self.hud.refresh.clone());
        let text_at = self.hud.text_at;
        fx.pane().on_each_frame(move |chained, _| {
            // 停下后补画读数的那一帧不算
            if pending.get() {
                return true;
            }
            let now = Instant::now();
            meter.borrow_mut().frame(now, chained);
            last.set(now);
            // 读数到点了：根视图重画一次，更新文字（停下后的补画也由那时重新安排）
            text_at.is_some_and(|t| now.saturating_duration_since(t) < TEXT_EVERY)
        });
        if !refresh && self.hud.text_at.is_some_and(|t| now.saturating_duration_since(t) < TEXT_EVERY) {
            return;
        }
        self.hud.text_at = Some(now);
        let hz = fx.pane().frame_interval().map(|d| 1.0 / d.as_secs_f32());
        // 不跟垂直同步（帧率上限、解锁）时帧率可以高过刷新率，不按刷新率封顶
        let fps = self.hud.meter.borrow_mut().fps(now, hz.filter(|_| silky_flat::frame_limit() == silky_flat::FrameLimit::Vsync));
        let (backlog, msgs) = self.chat.hud_info();
        let hz = hz.map_or_else(String::new, |hz| format!(" / {hz:.0} Hz"));
        // 没有动画时一帧都不用画：显示待机，不是帧率掉到了 0
        let rate = if fps > 0.0 { format!("{fps:.0} FPS{hz} · {:.2} ms", 1000.0 / fps) } else { format!("IDLE{hz}") };
        self.hud.text = Str::from(format!("SILKY  {rate} · buf {backlog:.0} ch · {msgs} msgs"));
    }

    /// 一段时间没有新帧就补画一帧（只重跑根视图，消息列表沿用缓存）。同一时间只有一个等待任务
    fn watch_idle(&mut self, fx: &mut Fx<Self>) {
        if self.hud.watch.is_some() {
            return;
        }
        let (last, refresh) = (self.hud.last.clone(), self.hud.refresh.clone());
        let post = fx.post();
        self.hud.watch = Some(fx.spawn(async move {
            loop {
                let since = last.get().elapsed();
                if since >= IDLE_AFTER {
                    break;
                }
                silky_flat::Timer::after(IDLE_AFTER - since).await;
            }
            post.send(move |w: &mut Self, _| {
                w.hud.watch = None;
                refresh.set(true);
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::FpsMeter;

    fn run(m: &mut FpsMeter, t0: Instant, frames: u32, every: Duration) -> Instant {
        let mut t = t0;
        for _ in 0..frames {
            m.frame(t, true);
            t += every;
        }
        t - every
    }

    /// 读数是真正画出的帧数：144Hz 下每帧都画就是 144，隔一帧画一次就是 72
    #[test]
    fn counts_presented_frames() {
        let mut m = FpsMeter::default();
        let t = run(&mut m, Instant::now(), 200, Duration::from_secs_f64(1.0 / 144.0));
        assert!((m.fps(t, Some(144.0)) - 144.0).abs() < 1.0);
        let t = run(&mut m, t, 200, Duration::from_secs_f64(2.0 / 144.0));
        assert!((m.fps(t, Some(144.0)) - 72.0).abs() < 1.0);
    }

    /// 停下来之后读数归零，不再停在最后那段动画的帧率上；画得比刷新还勤时以刷新率封顶
    #[test]
    fn idle_reads_zero_and_extra_frames_are_capped() {
        let mut m = FpsMeter::default();
        let t = run(&mut m, Instant::now(), 60, Duration::from_secs_f64(1.0 / 60.0));
        assert!((m.fps(t, Some(60.0)) - 60.0).abs() < 1.0);
        assert_eq!(m.fps(t + Duration::from_secs(1), Some(60.0)), 0.0);
        let t = run(&mut m, t + Duration::from_secs(3), 100, Duration::from_secs_f64(1.0 / 75.0));
        assert_eq!(m.fps(t, Some(60.0)), 60.0);
    }

    /// 光标闪烁这样隔一段才动几帧：每一帧都准时，读数就是满的，帧之间的空闲不算；相连的帧真的迟到了才掉
    #[test]
    fn idle_gaps_between_bursts_do_not_count() {
        let mut m = FpsMeter::default();
        let every = Duration::from_secs_f64(1.0 / 60.0);
        let mut t = Instant::now();
        for _ in 0..4 {
            m.frame(t, false);
            t = run(&mut m, t + every, 6, every) + Duration::from_millis(200);
        }
        assert!((m.fps(t - Duration::from_millis(200), Some(60.0)) - 60.0).abs() < 1.0);
        let t = run(&mut m, t, 40, every * 2);
        assert!((m.fps(t, Some(60.0)) - 30.0).abs() < 1.0, "动画途中掉帧照样显示");
    }
}
