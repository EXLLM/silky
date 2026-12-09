//! Scroll 本体与对外接口：构造、设置高度与跳转、钉底、观察内容变化、是否静止。

use std::time::Instant;

use silky_flat::VelocityTracker;

use crate::consts::*;
use crate::motion::spring::{Damping, Spring};
use crate::util::overshoot;

use super::*;

#[derive(Clone)]
pub(crate) struct Scroll {
    pub(crate) pos: f32,
    pub(crate) vel: f32,
    pub(crate) target: f32,
    pub(crate) mode: ScrollMode,
    pub(super) max_raw: f32,
    /// 上一个已经进入物理时间轴的布局边界。
    pub(super) boundary_max: f32,
    /// 贴底时的平滑目标。
    pub(super) max_s: Spring,
    /// 滚动自己的时间轴：每一步加上这一步的秒数（上限的弹簧按它求值）
    pub(super) clock: f64,
    /// 最近显示帧和已经处理到的输入时刻，用来扣除帧间已推进的时间
    pub(super) frame_at: Option<Instant>,
    pub(super) input_at: Option<Instant>,
    pub(super) bouncing: bool,
    /// 这次回弹是取消编辑带来的（见 viewport_changed）：走黏滞的慢弹簧。值为回弹前是否吸附着底部
    pub(super) soft_bounce: Option<bool>,
    pub(super) bounce_top: bool,
    pub(super) bounce_path: Option<(Edge, Bounce)>,
    pub(super) fling: Option<FreeFling>,
    pub(super) last_pan_evt: Instant,
    pub(super) last_pan_move: Instant,
    pub(super) coast: Coast,
    /// 手势内事件间隔的 EMA（秒），用于断流判定抬手
    pub(super) pan_gap: f32,
    /// 平台是否发送过 Started / Ended：发过（macOS）就以 Ended 为准，超时只做兜底
    pub(super) phased: bool,
    /// 一个设备像素对应的逻辑像素（1 / scale_factor）。所有静止位置都落在它的整数倍上
    pub(super) unit: f32,
    /// 不对齐到设备像素（见 set_free）
    pub(super) free: bool,
    /// 页面缩放途中画的偏移怎么对齐（见 set_zoom_snap、drawn）
    pub(super) zoom_snap: Option<silky_flat::Snap>,
    /// 画的偏移（设备像素）、那时的比例、它随比例挪得多快（见 drawn）
    pub(super) paced: [f64; 3],
    /// 缩放中心在窗口里的设备像素位置（见 set_zoom_snap）
    pub(super) pivot: Option<f32>,
    /// 是否吸附底部（Follow）。消息列表吸附底部、跟随新内容；抽屉里的面板与列表从顶部开始，
    /// 到底时只是停住，内容增减时不追随底部
    pub(super) stick: bool,
    /// 暂停吸附底部：消息下方拉出工具栏、把后面的内容推开时，视口不跟着往下滚（见 msg_actions.rs）
    pub(super) hold: bool,
    /// 暂停前正吸附着底部：暂停结束时恢复（期间用户自己滚动过就不再恢复）
    pub(super) resume_follow: bool,
    /// Glide 弹簧此刻的角频率（见 WHEEL_RUN_OMEGA）
    pub(super) glide_omega: f32,
    pub(super) glide: Option<Glide>,
    pub(super) last_wheel: Option<Instant>,
    /// 贴底时上一步末的目标：这一步里目标从它匀速走到新的目标（见 Spring::track）；刚开始跟、位置被整个挪走时没有
    pub(super) follow_at: Option<f32>,
    pub(super) follow: Option<Spring>,
    /// 拖动的速度：按事件发生的时刻拟合（见 silky_flat 的 velocity.rs）。记的是拖动累计挪过的距离 drag_run，
    /// 不是 pos：拖动中上方的内容变高、锚点补偿把 pos 平移一截（shift）不该算成手指的速度
    pub(super) track: VelocityTracker,
    pub(super) drag_run: f32,
    /// 拖动中最新一个事件处的位置。画面上的 pos 每帧按帧的时刻在手指的轨迹上重取（见 VelocityTracker::resample），
    /// 事件只挪它
    pub(super) drag_at: f32,
    /// 拖动中上一帧画出来的位置：松手时惯性从这里接着走，不先跳回最新事件处
    pub(super) drag_shown: Option<f32>,
}

impl Scroll {
    pub(crate) fn new() -> Self {
        let now = silky_flat::wall_now();
        Self {
            pos: 0.0,
            vel: 0.0,
            target: 0.0,
            mode: ScrollMode::Follow,
            max_raw: 0.0,
            boundary_max: 0.0,
            max_s: Spring::rest(0.0, MAX_OMEGA, Damping::Critical, 0.01).landing(SETTLE_LAND),
            clock: 0.0,
            frame_at: None,
            input_at: None,
            bouncing: false,
            soft_bounce: None,
            bounce_top: false,
            bounce_path: None,
            fling: None,
            last_pan_evt: now,
            last_pan_move: now,
            coast: Coast::Off,
            pan_gap: 1.0 / 60.0,
            phased: false,
            unit: 1.0,
            free: false,
            zoom_snap: None,
            paced: [f64::NAN; 3],
            pivot: None,
            stick: true,
            hold: false,
            resume_follow: false,
            glide_omega: GLIDE_OMEGA,
            glide: None,
            last_wheel: None,
            follow_at: None,
            follow: None,
            track: VelocityTracker::new(),
            drag_run: 0.0,
            drag_at: 0.0,
            drag_shown: None,
        }
    }

    /// 暂停 / 恢复吸附底部。暂停时原地停住（Glide 到当前位置），内容变高也不跟随；
    /// 恢复时若暂停前在吸附底部，就平滑地回到底部继续吸附
    pub(crate) fn set_hold(&mut self, hold: bool) {
        if hold == self.hold {
            return;
        }
        self.hold = hold;
        if hold {
            if self.mode == ScrollMode::Follow {
                self.follow = None;
                self.follow_at = None;
                self.glide = None;
                self.mode = ScrollMode::Glide;
                self.target = self.align(self.pos);
                self.resume_follow = true;
            }
        } else if std::mem::take(&mut self.resume_follow) && self.mode == ScrollMode::Glide {
            self.mode = ScrollMode::Follow;
        }
    }

    /// 视口高度从 old_vh 变成 new_vh（输入框长高时变小）。吸附着底部时内容跟着视口下缘走、当帧到位：
    /// 输入框往上拉伸多少，消息就往上走多少，两者之间不留缝、也不压住，不必等弹簧追上去。
    /// 平移量是可滚动上限实际的变化：内容没占满视口时上限一直是 0，消息不动。
    /// 没吸附时视口变大也可能把上限压到当前位置以下（编辑途中翻到了底部附近）：位置贴着上限下来，不越界。
    /// bounce（刚取消编辑）时不这样收住：消息跟着输入框一起下去，越界多少就黏滞地慢慢弹回多少
    pub(crate) fn viewport_changed(&mut self, old_vh: f32, new_vh: f32, content_h: f32, bounce: bool) {
        let d = self.align((content_h - new_vh).max(0.0)) - self.align((content_h - old_vh).max(0.0));
        let old_max = self.boundary_max;
        let max = (old_max + d).max(0.0);
        let bounce = bounce && new_vh > old_vh;
        let soft = self.soft_bounce;
        let stuck = self.stick && self.mode == ScrollMode::Follow;
        if bounce && (stuck || soft == Some(true)) {
            self.shift(old_vh - new_vh);
        } else if stuck {
            self.shift(d);
        } else if d < 0.0 && self.mode != ScrollMode::Drag && (!self.bouncing || soft.is_some()) {
            let was = self.max_s.value(self.clock);
            self.max_s.push(max - was, self.clock);
            // 目标往下取整：落在上限之内，不算越界。本来就在界外的目标是手势带出来的，照常回弹
            if self.target > max && self.target <= old_max + 0.5 {
                self.target = (max / self.unit).floor() * self.unit;
            }
            if !bounce && soft.is_none() && self.pos > max && self.pos <= old_max + 0.5 {
                self.pos = max;
                self.vel = 0.0;
                self.glide = None;
                self.fling = None;
                if self.stick && !self.hold {
                    self.stick_bottom();
                }
            }
        }
        self.boundary_max = max;
        if bounce && self.mode != ScrollMode::Drag && (!self.bouncing || soft.is_some()) {
            let over = overshoot(self.pos, max);
            if over != 0.0 {
                if soft.is_none() {
                    self.soft_bounce = Some(self.mode == ScrollMode::Follow);
                    self.vel = 0.0;
                    self.bounce_path = None;
                }
                self.mode = ScrollMode::Fling;
                self.bouncing = true;
                if self.bounce_top != (over < 0.0) {
                    self.bounce_path = None;
                    self.bounce_top = over < 0.0;
                }
                self.resume_follow = false;
                if self.coast == Coast::Live { self.coast = Coast::Cut; }
            }
        }
    }

    /// 从顶部开始、不吸附底部的滚动：抽屉里的面板与列表用它，与消息列表同一套惯性、越界与回弹
    pub(crate) fn top_anchored() -> Self {
        Self { mode: ScrollMode::Glide, stick: false, ..Self::new() }
    }

    /// 以 Glide 的弹簧平滑滚到 t（键盘移动高亮、让某一行露出来）
    pub(crate) fn glide_to(&mut self, t: f32) {
        if self.mode == ScrollMode::Drag || !t.is_finite() {
            return;
        }
        self.advance_before_input(silky_flat::input_time());
        if self.mode != ScrollMode::Glide {
            self.glide = None;
        }
        self.mode = ScrollMode::Glide;
        self.glide_omega = GLIDE_OMEGA;
        self.bouncing = false;
        if self.coast == Coast::Live { self.coast = Coast::Cut; }
        self.target = t.clamp(0.0, self.max_raw);
    }

    /// 打开对话时贴在底部：消息的高度还在陆续量出来（估计值换成真实值，上限变动几千像素），
    /// 跟着弹簧追的话整段对话从眼前飞过去。量完之前上限与位置直接落到底
    pub(crate) fn pin_bottom(&mut self, content_h: f32, viewport_h: f32) {
        self.observe(content_h, viewport_h);
        self.boundary_max = self.max_raw;
        self.max_s.snap(self.max_raw);
        self.pos = self.max_raw;
        self.target = self.max_raw;
        self.follow_at = None;
        self.follow = None;
        self.vel = 0.0;
        self.bouncing = false;
        self.mode = ScrollMode::Follow;
    }

    /// 吸附着底部、跟着新内容走
    pub(crate) fn pinned(&self) -> bool {
        self.stick && !self.hold && self.mode == ScrollMode::Follow
    }

    /// 内容重新分了行（视口宽度变了）：吸附着底部时上限与位置当帧落到底，不用弹簧追。没吸附时不动
    pub(crate) fn reflowed(&mut self) {
        if !self.pinned() {
            return;
        }
        self.boundary_max = self.max_raw;
        self.max_s.snap(self.max_raw);
        self.pos = self.max_raw;
        self.target = self.max_raw;
        self.follow_at = None;
        self.follow = None;
        self.vel = 0.0;
    }

    /// 内容整体换了（筛选结果换成完整列表）：上限与位置一起落到新值，不播放任何过渡
    pub(crate) fn jump(&mut self, pos: f32, content_h: f32, viewport_h: f32) {
        self.observe(content_h, viewport_h);
        self.boundary_max = self.max_raw;
        self.max_s.snap(self.max_raw);
        let p = self.align(pos.clamp(0.0, self.max_raw));
        self.pos = p;
        self.target = p;
        self.follow_at = None;
        self.follow = None;
        self.glide = None;
        self.fling = None;
        self.vel = 0.0;
        self.bouncing = false;
        self.mode = if self.stick && p >= self.max_raw - 0.5 { ScrollMode::Follow } else { ScrollMode::Glide };
        if self.coast == Coast::Live { self.coast = Coast::Cut; }
    }

    /// 由视图每帧告知缩放比，静止位置据此对齐到设备像素
    pub(crate) fn set_scale(&mut self, scale_factor: f32) {
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.unit = 1.0 / scale_factor;
        }
    }

    /// 页面缩放途中不对齐到设备像素：内容按连续的比例摆（字也不在整像素上，见 silky_flat 的 GlyphZoom），
    /// 滚动位置每帧都对齐的话，缩放的平移带着它一会儿往上舍、一会儿往下入，整个列表一帧帧上下抖一两像素。落定后照常对齐
    pub(crate) fn set_free(&mut self, on: bool) {
        // 缩放完了：位置带着途中的零头，没人再对齐的话整个列表一直停在半像素上（字、边都发虚），直到下一次滚动
        if self.free && !on {
            self.free = false;
            self.pos = self.align(self.pos);
            if self.mode == ScrollMode::Glide {
                self.target = self.align(self.target);
            }
        }
        self.free = on;
    }

    /// 页面缩放途中画的偏移按它对齐（见 silky_flat 的 Snap::handoff），pivot 为缩放中心在窗口里的设备像素位置（对准视口上缘时为 None）。
    /// 缩放完了（设回 None）把位置对齐到此刻的设备像素：途中不对齐（set_free），落定时交接已经画在了整像素上，物理的位置跟上，之后不再带着零头
    pub(crate) fn set_zoom_snap(&mut self, s: Option<silky_flat::Snap>, pivot: Option<f32>) {
        self.pivot = pivot;
        if self.zoom_snap.is_some() && s.is_none() {
            self.pos = self.align(self.pos);
            if self.mode == ScrollMode::Glide {
                self.target = self.align(self.target);
            }
        }
        self.zoom_snap = s;
    }

    /// 画的偏移：页面缩放途中按 zoom_snap 对齐，零头按终点时的位置取，不随它一帧帧进进舍舍（见 Snap::span_at）。
    /// 偏移（设备像素）随比例挪得多快：中心底下那一点钉在窗口的 pivot 处时，偏移 × s = (视口上缘 + 那一点)·s − pivot，
    /// 斜率是此刻的偏移 + pivot / s；对准视口上缘时偏移不变，斜率就是偏移；贴底时按比例变了的两帧之差算。
    /// 不拿钉中心的偏移两帧相减：它每帧带着零点几像素的误差，比例差很小时斜率就飞了，推出的终点来回跳一像素。
    /// 不交接时：滑动、拖动途中照原样连续地走（见 align）；停着、缩放落定后还对准中心的那一会儿（pivot）对齐到设备像素（缩放途中 free，照原样）。
    /// 锚点补偿（量出的高度、落定时对准中心）挪的是零点几像素，不对齐的话列表停在半像素上发虚，落定后量高度那几帧还来回差半像素
    pub(crate) fn drawn(&mut self) -> f32 {
        let v = self.offset_px();
        let Some(snap) = self.zoom_snap else { return if self.pivot.is_some() || self.still() { self.offset_snapped() } else { v } };
        let s = 1.0 / self.unit;
        let dev = f64::from(v) * f64::from(s);
        let [last, ls, was] = self.paced;
        let k = match self.pivot {
            Some(y) if !self.pinned() => f64::from(v) + f64::from(y) / f64::from(s),
            _ if self.pinned() && (f64::from(s) - ls).abs() > 1e-6 => (dev - last) / (f64::from(s) - ls),
            _ if self.pinned() && !was.is_nan() => was,
            _ => f64::from(v),
        };
        self.paced = [dev, f64::from(s), k];
        snap.edge_at(f64::from(v), s, k) as f32
    }

    /// 对齐到最近的设备像素。字形竖直方向只按整像素栅格化，静止时内容必须停在整像素上才清晰；
    /// 旧实现在低速时把每帧的偏移量往“最近像素”混合，滚动收尾时先往回拉、越过半像素又突然跳 1px，
    /// 表现为动画结束后一次明显的位置矫正。现改为只让物理的终点落在整像素上，运动过程保持连续
    #[inline]
    pub(super) fn align(&self, v: f32) -> f32 {
        if self.free {
            return v;
        }
        (v / self.unit).round() * self.unit
    }

    #[inline] pub(crate) fn max(&self) -> f32 { self.boundary_max }

    /// 提交本帧的实际布局范围。step 用帧时刻把它接到上一份布局样本。
    pub(crate) fn observe(&mut self, content_h: f32, viewport_h: f32) {
        self.max_raw = self.align((content_h - viewport_h).max(0.0));
    }

    /// 锚点补偿 / 历史裁剪：锚点上方的高度变化会等量平移可滚动上限，
    /// 上限弹簧必须同步平移，否则底部附近会被滞后的上限截断，表现为跳变或误触发越界回弹
    pub(crate) fn shift(&mut self, d: f32) {
        if !d.is_finite() || d == 0.0 {
            return;
        }
        let was = self.max_s.value(self.clock);
        let max_shift = (was + d).max(0.0) - was;
        self.max_s.translate(max_shift);
        let previous = self.boundary_max;
        self.boundary_max = (previous + d).max(0.0);
        self.max_raw = (self.max_raw + d).max(0.0);
        let max = self.boundary_max;
        let shifted = self.pos + d;
        self.pos = shifted.clamp(-OVER_MAX, max + OVER_MAX);
        self.target = (self.target + d).clamp(-GLIDE_OVER, max + GLIDE_OVER);
        self.follow_at = self.follow_at.map(|t| t + d);
        self.drag_at = (self.drag_at + d).clamp(-OVER_MAX, max + OVER_MAX);
        self.drag_shown = self.drag_shown.map(|p| (p + d).clamp(-OVER_MAX, max + OVER_MAX));
        if self.pos == shifted {
            if let Some(glide) = &mut self.glide {
                glide.spring.translate(d);
            }
            if let Some(follow) = &mut self.follow {
                follow.translate(d);
            }
            if let Some(fling) = &mut self.fling {
                fling.pos += f64::from(d);
            }
            if !self.bounce_top && max - previous == d {
                if let Some((bound, _)) = &mut self.bounce_path {
                    bound.intercept += f64::from(d);
                }
            } else {
                self.bounce_path = None;
            }
        } else {
            self.glide = None;
            self.follow = None;
            self.fling = None;
            self.bounce_path = None;
        }
    }

    pub(crate) fn idle(&self) -> bool {
        self.max_s.settled(self.clock) && self.still()
    }

    /// 内容停着：除了可滚动的上限还在追内容的高度，别的都静止（idle 还要上限也落定）。
    /// 停在上限以内、不贴底时上限怎么动都挪不动内容，画面上什么都没变（打开抽屉时头一回量到列表的高度）
    pub(crate) fn still(&self) -> bool {
        if self.bouncing || self.vel.abs() >= 0.05 { return false; }
        if (self.pos - self.clamped()).abs() >= 0.05 { return false; }
        match self.mode {
            // 贴底时内容跟着上限走
            ScrollMode::Follow => self.max_s.settled(self.clock) && (self.pos - self.max()).abs() < 0.05,
            ScrollMode::Glide => (self.target - self.pos).abs() < 0.05,
            ScrollMode::Drag => false,
            ScrollMode::Fling => true,
        }
    }
}
