//! 每帧推进：按模式（跟随、滑行、拖动、甩动）走一步。

use std::time::Instant;

use crate::consts::*;
use crate::motion::spring::{third_order, unseen_zeta, Damping, Spring, SMOOTH_RATIO, UNSEEN};
use crate::util::overshoot;

use super::*;

impl Scroll {
    /// 走到这一帧的时刻 wall：从上一帧起算（同一时刻再调不走）。帧隔多久就走多久，按时间求值的弹簧、滑行都只看时刻
    pub(crate) fn step_to(&mut self, wall: Instant) {
        let dt = self.frame_at.or(self.input_at).map_or(0.0, |prev| wall.saturating_duration_since(prev).as_secs_f32());
        self.step(dt, wall);
    }

    /// 走 dt 秒到 wall（测试按固定步长推进用；帧里用 step_to）
    pub(crate) fn step(&mut self, dt: f32, wall: Instant) {
        let previous = self.frame_at.replace(wall);
        let mut dt = f64::from(dt);
        if let Some(at) = self.input_at {
            if previous.is_none_or(|prev| wall > prev) {
                dt = dt.min(wall.saturating_duration_since(at).as_secs_f64());
            }
            if wall >= at {
                self.input_at = None;
            }
        }
        if dt > 0.0 {
            self.advance(dt, wall, self.max_raw);
        }
    }

    pub(super) fn advance(&mut self, dt: f64, wall: Instant, max_after: f32) {
        let start = self.clock;
        let mut from = start;
        let to = start + dt;
        let max_before = self.boundary_max;
        let bottom = Edge::between(max_before, max_after, start, to);
        if self.mode == ScrollMode::Drag {
            let stale = wall.saturating_duration_since(self.last_pan_evt).as_secs_f32();
            // 有 Ended 的平台沿用固定兜底超时，并按该等待时间衰减；
            // 无 Ended 的平台按事件节奏判定，只有超出正常事件间隔的那段等待才算“手指停留”
            let (timeout, held) = if self.phased {
                (RELEASE_MAX, RELEASE_MAX)
            } else {
                let timeout = (self.pan_gap * RELEASE_GAPS).clamp(RELEASE_MIN, RELEASE_MAX);
                (timeout, (timeout - self.pan_gap).max(0.0))
            };
            if stale > timeout {
                self.pos = self.drag_shown.take().unwrap_or(self.pos);
                self.vel = self.release_vel(held, RELEASE_DAMP);
                self.mode = ScrollMode::Fling;
                from = (to - f64::from(stale - timeout)).max(from);
                if self.coast == Coast::Live { self.coast = Coast::Cut; }
            } else if let Some(r) = self.track.resample(wall) {
                // 画在这一帧的位置：手指在这一帧时刻的轨迹上（drag_run 与 pos 一样按事件累加，差的就是这一截）
                let max = max_after;
                self.pos = (self.drag_at + r - self.drag_run).clamp(-OVER_MAX, max + OVER_MAX);
                self.drag_shown = Some(self.pos);
            }
        }

        // 回弹被手势打断、或已经结束
        if !self.bouncing {
            self.soft_bounce = None;
            self.bounce_path = None;
        }
        if self.mode != ScrollMode::Follow {
            self.follow = None;
            self.follow_at = None;
        }
        if self.mode != ScrollMode::Glide {
            self.glide = None;
        }
        if self.mode != ScrollMode::Fling {
            self.fling = None;
        }
        // 上限的目标每步都在变：这一步开头换上，走 dt 秒。尾巴同样落地：贴底时内容跟着它走，指数爬行的最后两三个像素要十几帧才走完
        self.max_s.aim(max_after, start);
        self.boundary_max = max_after;
        self.clock = to;

        // 暂停吸附期间（工具栏收起、工具栏上点了删除）内容变矮：停在原地的位置顶到上限后贴着它下来，不越界回弹。
        // 越界回弹是给手势的，这里会先冲过头、再用一串整像素的小跳挪回来。
        // 贴的是这一帧真实的上限（max_raw），不是追着它的弹簧：按弹簧贴的话底边慢半拍，收拢中的消息下面那截先往上走、再被拉回来
        if self.hold && self.resume_follow && self.pos > max_after {
            self.max_s.snap(max_after);
            self.pos = max_after;
            // 目标往下取整：落在上限之内，不算越界
            self.target = (max_after / self.unit).floor() * self.unit;
            self.vel = 0.0;
            self.glide = None;
            self.fling = None;
        }
        // 不吸附底部的面板停在最底下、内容变矮（说明收起、列表变短）：底边当帧跟上，看得见的那截原地不动。
        // 让上限弹簧慢慢追的话停着的位置成了越界，整页先往上走一截、再回弹下来
        // 停着：滚轮滑到位（Glide），或越界回弹、惯性走完（Fling）
        let resting = !self.bouncing
            && self.vel.abs() < 0.05
            && match self.mode {
                ScrollMode::Glide => (self.target - self.pos).abs() < 0.5,
                ScrollMode::Fling => true,
                _ => false,
            };
        if resting && self.pos > max_after && self.pos <= max_before + 0.5 {
            self.max_s.snap(max_after);
            self.pos = max_after;
            self.target = max_after;
            self.glide = None;
            self.fling = None;
        }
        match self.mode {
            ScrollMode::Follow => self.step_follow(from, to),
            ScrollMode::Glide => self.step_glide(from, to, bottom),
            ScrollMode::Drag => {
                self.vel *= (-3.0 * dt).exp() as f32;
            }
            ScrollMode::Fling => {
                if self.bouncing {
                    self.step_bounce(from, to, bottom);
                } else {
                    self.step_fling(from, to, bottom);
                }
            }
        }

        let (lo, hi) = (-OVER_MAX, max_after + OVER_MAX);
        if self.pos < lo {
            self.pos = lo;
            self.vel = self.vel.max(0.0);
        } else if self.pos > hi {
            self.pos = hi;
            self.vel = self.vel.min(0.0);
        } else {
            return;
        }
        self.glide = None;
        self.follow = None;
        self.fling = None;
        self.bounce_path = None;
    }

    pub(super) fn step_follow(&mut self, from: f64, to: f64) {
        let max = self.max_s.value(to).max(0.0);
        let bound = self.boundary_max;
        // 内容收缩时贴着当帧的底边，内容长高时沿着连续的目标跟随。
        if !self.hold && self.stick && bound < max {
            self.max_s.snap(bound);
            self.pos = bound;
            self.vel = 0.0;
            self.follow = None;
            self.follow_at = None;
            return;
        }

        let target = (max + self.max_s.velocity(to) * FOLLOW_LEAD).min(bound);
        let (goal, rate) = match self.follow_at {
            Some(old) if to > from && (target - old).abs() > 1e-3 => (old, ((f64::from(target) - f64::from(old)) / (to - from)) as f32),
            _ => (target, 0.0),
        };
        let spring = self.follow.get_or_insert_with(|| {
            let mut spring = Spring::rest(goal, FOLLOW_OMEGA, Damping::Critical, 0.01).landing(SETTLE_LAND);
            spring.track(goal, rate, from);
            spring.launch(self.pos, self.vel, 0.0, from);
            spring
        });
        spring.track(goal, rate, from);
        self.follow_at = Some(target);
        (self.pos, self.vel) = spring.at(to);
    }

    pub(super) fn step_glide(&mut self, from: f64, to: f64, bottom: Edge) {
        let max = bottom.at(to) as f32;
        let start_max = bottom.at(from) as f32;
        // 输入已经按事件时刻的边界约束目标；布局后来移动时让轨迹与边界相遇。
        let target = self.align(self.target);
        self.target = target;
        let d = self.pos - target;
        let toward_bottom = d < 0.0 || (d == 0.0 && self.vel > 0.0);
        let unseen = UNSEEN * self.unit;
        let top = target < 0.0;
        if self.glide.as_ref().is_none_or(|glide| glide.spring.goal() != target || glide.omega != self.glide_omega) {
            // 目标切段时决定是否主动越界。后续布局变化只会与这条轨迹相遇。
            let overscroll = top || target > start_max;
            let omega = self.glide_omega;
            let moving = self.glide.is_some() && self.vel.abs() > 1.0;
            let acc = self.glide.as_ref().map_or(0.0, |glide| glide.spring.accel(from));
            let room = if toward_bottom { start_max - target } else { target };
            let budget = room.clamp(0.0, unseen);
            let (w, damping, land, eps) = if overscroll {
                (omega, Damping::Critical, 0.0, 0.01)
            } else if moving && third_order() {
                (omega * SMOOTH_RATIO, Damping::Smooth, SETTLE_LAND, 0.01)
            } else if !moving {
                let z = unseen_zeta(d, self.vel, omega, budget);
                // 多留一点浮点余量，峰值在一格以内时在第一次进格处停住。
                let eps = if z < 1.0 { unseen * 1.0001 } else { 0.01 };
                (omega, Damping::Fixed(z), SETTLE_LAND, eps)
            } else {
                (omega, Damping::Critical, SETTLE_LAND, 0.01)
            };
            let mut spring = Spring::rest(target, w, damping, eps).landing(land);
            spring.launch(self.pos, self.vel, acc, from);
            if !overscroll && spring.exceeds_overshoot(budget) {
                // 快速回拨可能越过目标，三阶延续加速度只在满足过冲预算时使用。
                let z = unseen_zeta(d, self.vel, omega, budget);
                let eps = if z < 1.0 { unseen * 1.0001 } else { 0.01 };
                spring = Spring::rest(target, omega, Damping::Fixed(z), eps).landing(SETTLE_LAND);
                spring.launch(self.pos, self.vel, 0.0, from);
            }
            self.glide = Some(Glide { spring, omega, overscroll, edge: None, handoff: f64::INFINITY });
        }
        let glide = self.glide.as_mut().unwrap();
        let edge = if top {
            Some(0.0)
        } else if glide.overscroll && bottom.speed == 0.0 && target > max {
            Some(max)
        } else {
            None
        };
        if glide.edge != edge {
            glide.edge = edge;
            glide.handoff = edge.map_or(f64::INFINITY, |bound| glide_handoff(&glide.spring, from, bound));
        }
        let contact = if bottom.speed != 0.0 || (edge.is_none() && target >= max - unseen) {
            glide_hits_bottom(&glide.spring, bottom, from, to).unwrap_or(f64::INFINITY)
        } else {
            f64::INFINITY
        };
        let handoff = glide.handoff.min(contact);
        if handoff <= to {
            let at = handoff.max(from);
            (self.pos, self.vel) = glide.spring.at(at);
            let physical_contact = contact <= glide.handoff;
            if physical_contact {
                if bottom.speed < 0.0 && glide.spring.settled(at) {
                    // 布局收缩碰到已经静止的内容时贴住边缘，和下一帧的静止裁剪一致。
                    (self.pos, self.vel, self.target) = (max, 0.0, max);
                    self.glide = None;
                    return;
                }
                self.pos = bottom.at(at) as f32;
            }
            self.target = target.clamp(0.0, max);
            self.mode = ScrollMode::Fling;
            self.glide = None;
            self.begin_bounce(top && !physical_contact);
            self.step_bounce(at, to, bottom);
            return;
        }

        if !top && target <= max && self.stick && !self.hold && target >= max - 0.5 {
            let ready = |t| {
                let (pos, vel) = glide.spring.at(t);
                (f64::from(pos) - bottom.at(t)).abs() < f64::from(STICK_SLOP) && (f64::from(vel) - bottom.speed).abs() < 20.0
            };
            if let Some(at) = first_true(from, to, ready) {
                (self.pos, self.vel) = glide.spring.at(at);
                self.mode = ScrollMode::Follow;
                self.glide = None;
                self.step_follow(at, to);
                return;
            }
        }
        (self.pos, self.vel) = glide.spring.at(to);
    }

    /// 摩擦、撞边和停稳都在同一条指数轨迹上求时刻，切段后接着走到帧末。
    pub(super) fn step_fling(&mut self, from: f64, to: f64, bottom: Edge) {
        let over = overshoot(self.pos, bottom.at(from) as f32);
        if over != 0.0 {
            self.begin_bounce(over < 0.0);
            self.step_bounce(from, to, bottom);
            return;
        }
        let fling = self.fling.get_or_insert(FreeFling { start: from, pos: self.pos.into(), vel: self.vel.into() });
        let stop = fling.time_at_speed(6.0).max(from);
        let limit = to.min(stop);
        let hit_top = if fling.vel < 0.0 {
            fling.time_at(0.0).filter(|&t| (from..=limit).contains(&t)).unwrap_or(f64::INFINITY)
        } else {
            f64::INFINITY
        };
        let hit_bottom = fling.hits_bottom(bottom, from, limit).unwrap_or(f64::INFINITY);
        let hit = hit_top.min(hit_bottom);
        let end = to.min(hit).min(stop);
        if self.stick && !self.hold {
            let ready = |t| {
                let (pos, vel) = fling.state(t);
                pos >= bottom.at(t) - f64::from(STICK_SLOP) && (-2.0..20.0).contains(&(vel - bottom.speed))
            };
            if let Some(at) = first_true(from, end, ready) {
                (self.pos, self.vel) = fling.at(at);
                self.fling = None;
                self.mode = ScrollMode::Follow;
                self.step_follow(at, to);
                return;
            }
        }
        (self.pos, self.vel) = fling.at(end);
        if hit == end {
            let top = hit_top <= hit_bottom;
            self.pos = if top { 0.0 } else { bottom.at(end) as f32 };
            self.begin_bounce(top);
            self.step_bounce(end, to, bottom);
        } else if stop == end {
            self.vel = 0.0;
            self.fling = None;
            let max = bottom.at(end) as f32;
            let rest = self.align(self.pos);
            if self.stick && !self.hold && self.pos >= max - STICK_SLOP {
                self.mode = ScrollMode::Follow;
                self.step_follow(end, to);
            } else if (rest - self.pos).abs() > 1e-3 && overshoot(rest, max) == 0.0 {
                self.target = rest;
                self.mode = ScrollMode::Glide;
                self.glide = None;
                self.step_glide(end, to, bottom);
            } else if self.pos > bottom.at(to) as f32 {
                self.pos = bottom.at(to) as f32;
            }
        }
    }
}
