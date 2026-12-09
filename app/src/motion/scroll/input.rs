//! 输入：滚轮、触摸板与拖动的速度，松手后的惯性，输入到来时的收尾。

use std::time::Instant;

use silky_flat::{TouchPhase, WheelDelta, WheelInput};

use crate::consts::*;
use crate::util::overshoot;

use super::*;

impl Scroll {
    /// 滚轮（按行）或触控板 / 触屏平移（按像素）
    pub(crate) fn wheel(&mut self, ev: &WheelInput) {
        self.wheel_at(ev, silky_flat::input_time());
    }

    pub(crate) fn wheel_at(&mut self, ev: &WheelInput, at: Instant) {
        match ev.delta {
            WheelDelta::Px(p) => self.pan_at(p.y.into(), ev.phase, at),
            WheelDelta::Lines(l) => self.wheel_lines_at(l.y, at),
        }
    }

    pub(crate) fn wheel_lines(&mut self, dy_lines: f32) {
        self.wheel_lines_at(dy_lines, silky_flat::input_time());
    }

    pub(crate) fn wheel_lines_at(&mut self, dy_lines: f32, now: Instant) {
        if self.mode == ScrollMode::Drag || !dy_lines.is_finite() || dy_lines == 0.0 {
            return;
        }
        self.advance_before_input(now);
        self.glide_omega = self.last_wheel.map_or(GLIDE_OMEGA, |t| wheel_omega(now.saturating_duration_since(t).as_secs_f32()));
        self.last_wheel = Some(now);
        let d = -dy_lines * LINE_HEIGHT * 2.5;
        self.resume_follow = false;
        if self.mode != ScrollMode::Glide {
            self.glide = None;
            self.target = self.clamped();
            self.mode = ScrollMode::Glide;
        }
        self.bouncing = false;
        if self.coast == Coast::Live { self.coast = Coast::Cut; }

        let max = self.max();
        self.target = from_raw(to_raw(self.target, max) + d, max).clamp(-GLIDE_OVER, max + GLIDE_OVER);
    }

    #[inline]
    pub(super) fn grab(&mut self, keep_vel: bool) {
        self.resume_follow = false;
        self.mode = ScrollMode::Drag;
        self.drag_at = self.pos;
        self.drag_shown = None;
        self.bouncing = false;
        self.glide = None;
        self.fling = None;
        self.bounce_path = None;
        self.follow = None;
        self.follow_at = None;
        // 接着的手势（系统惯性、断流后很快又来的事件）沿用已有的采样：之前的那段在拟合的时间窗里就接得上，过了就自然不算
        if !keep_vel {
            self.vel = 0.0;
            self.track.reset();
        }
    }

    /// 松手（或判定抬手）时的速度：拟合出的速度，按最后一次挪动之后又停了多久（stale 秒，每秒衰减 damp）打折。
    /// 采样不够（只来过一个事件）时沿用此刻的估计
    pub(super) fn release_vel(&self, stale: f32, damp: f32) -> f32 {
        let v = if self.track.ready() { self.track.velocity().clamp(-MAX_FLING_VEL, MAX_FLING_VEL) } else { self.vel };
        v * (-stale * damp).exp()
    }

    #[cfg(test)]
    pub(crate) fn pan(&mut self, dy_px: f32, phase: TouchPhase) {
        self.pan_at(dy_px, phase, silky_flat::input_time());
    }

    pub(crate) fn pan_at(&mut self, dy_px: f32, phase: TouchPhase, now: Instant) {
        // 与 wheel_lines 一致：NaN / ∞ 一旦进了 pos 与 vel 就再也回不来（clamp 保留 NaN），整个列表从此停摆
        let dy_px = if dy_px.is_finite() { dy_px } else { 0.0 };
        let gap = now.saturating_duration_since(self.last_pan_evt).as_secs_f32();
        self.last_pan_evt = now;

        match phase {
            TouchPhase::Started => {
                self.advance_before_input(now);
                self.phased = true;
                self.coast = Coast::Off;
                self.grab(false);
                self.track.add(now, self.drag_run);
            }
            TouchPhase::Moved => {
                if self.coast != Coast::Off && gap > COAST_GAP {
                    self.coast = Coast::Off;
                }
                match self.coast {
                    Coast::Cut => return,
                    // 抬手时已在越界回弹：惯性不再推动内容，直接交给弹簧
                    Coast::Live if self.bouncing => { self.coast = Coast::Cut; return; }
                    _ => {}
                }
                if self.mode == ScrollMode::Drag {
                    if gap < RELEASE_MAX {
                        self.pan_gap += (gap - self.pan_gap) * 0.3;
                    }
                } else {
                    // 系统惯性接管时保留速度，与抬手瞬间的 Fling 速度连续；
                    // 无抬手事件的平台上，断流判定后很快又来的 Moved 是同一手势在继续，同样保留速度
                    let resumed = !self.phased && gap < RELEASE_MAX;
                    if self.coast != Coast::Live {
                        self.advance_before_input(now);
                    }
                    self.grab(self.coast == Coast::Live || resumed);
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => self.phased = true,
        }

        if self.mode == ScrollMode::Drag && dy_px != 0.0 {
            let max = self.max();
            // 在“手指坐标”里累加再映射回越界量：往返无滞回，跨边界的大事件也按真实阻力积分
            let next = from_raw(to_raw(self.drag_at, max) - dy_px, max).clamp(-OVER_MAX, max + OVER_MAX);
            let d = next - self.drag_at;
            self.drag_at = next;
            // 下一帧按帧的时刻重取；在那之前（没有出帧就又来了事件、松手）先用最新事件处的
            self.pos = next;
            // 以前按 d / 事件间隔 做指数平均：一批里同时处理的事件间隔按 1ms 算，速度被放大，松手时内容比手指快一倍地甩出去
            self.drag_run += d;
            self.track.add(now, self.drag_run);
            if self.track.ready() {
                self.vel = self.track.velocity().clamp(-MAX_FLING_VEL, MAX_FLING_VEL);
            }
            self.last_pan_move = now;

            if self.coast == Coast::Live && overshoot(self.pos, max) * d > 0.0 {
                // 惯性冲出边界：立即携外向速度交给回弹弹簧折返，不再被后续惯性事件顶在橡皮筋里
                self.mode = ScrollMode::Fling;
                self.coast = Coast::Cut;
                self.note_input(now);
            }
        }

        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) && self.mode == ScrollMode::Drag {
            self.pos = self.drag_shown.take().unwrap_or(self.pos);
            let stale = now.saturating_duration_since(self.last_pan_move).as_secs_f32();
            self.vel = self.release_vel(stale, 12.0);
            self.mode = ScrollMode::Fling;
            self.coast = Coast::Live;
            self.note_input(now);
        }
    }

    /// 先推进事件之前的自由运动，下一帧只补事件之后的时间。
    pub(super) fn advance_before_input(&mut self, at: Instant) {
        if let Some(last) = self.input_at.or(self.frame_at) {
            if at > last && self.mode != ScrollMode::Drag && !self.idle() {
                self.advance(at.duration_since(last).as_secs_f64(), at, self.boundary_max);
            }
        }
        self.note_input(at);
    }

    pub(super) fn note_input(&mut self, at: Instant) {
        if self.input_at.or(self.frame_at).is_none_or(|last| at > last) {
            self.input_at = Some(at);
        }
    }
}
