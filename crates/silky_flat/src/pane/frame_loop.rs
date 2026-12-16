//! 一帧：画、推进动画、更新场景、提交；空闲时收缩缓存，输入法位置。

use std::time::{Duration, Instant};

use crate::renderer::{DrawOutcome, Renderer};
use crate::*;

use super::*;

/// 首次取帧失败立即补画，连续失败逐步延长等待。输入触发的重画仍可提前恢复。
#[derive(Default)]
pub(super) struct SurfaceRetry {
    failures: u8,
    due: Option<Instant>,
}

impl SurfaceRetry {
    fn failed(&mut self, now: Instant) -> Option<Instant> {
        if self.due.is_some() {
            return None;
        }
        self.failures = (self.failures + 1).min(7);
        if self.failures == 1 {
            return Some(now);
        }
        self.due = Some(now + Duration::from_millis(16 << (self.failures - 2)));
        self.due
    }

    fn wake(&mut self, at: Instant) -> bool {
        self.due.take_if(|due| *due == at).is_some()
    }
}

impl Pane {
    pub(crate) fn draw(&mut self, rt: &mut Rt) {
        if self.removed || self.screen.is_none() {
            return;
        }
        self.notify_focus_changes(rt);
        // 帧回调到了：先呈现上一次提前画好的那一帧
        if let Some(r) = self.renderer.as_mut() {
            let platform = &self.platform;
            r.present_ahead(|| pre_present(&**platform));
        }
        // 这一帧要画时才定下这一帧动画的时刻（见 frame_clock.rs），画完之前各处读到的都是它
        if !self.wants_frame() {
            return;
        }
        let began = Instant::now();
        let scheduled = crate::frame_clock::schedule_at(began);
        // 帧率上限：离上一帧开始还不到最短间隔就先不画，到点再要
        if let Some(min) = crate::frame_limit::min_interval()
            && let Some(due) = self.cap_last.map(|l| l + min).filter(|d| scheduled + Duration::from_micros(300) < *d)
        {
            self.arm_cap(due, rt);
            return;
        }
        let free = crate::frame_limit::free_running();
        let chained = self.chain_next;
        self.refresh = self.platform.frame_interval();
        // 帧回调报了垂直同步的时刻（移动端）就按它：比开始画的时刻早一两毫秒，是刷新真正的相位。
        // 比此刻还晚、或早了一个周期以上的（不是这一次的回调）不用
        let within = self.refresh.unwrap_or(Duration::from_millis(20));
        let vsync = crate::frame_clock::take_vsync().filter(|v| *v <= began && began.duration_since(*v) < within);
        let frame_time = self.frame_clock.tick(vsync.unwrap_or(scheduled), self.refresh.filter(|_| !free), chained);
        let _clock = crate::frame_clock::enter(frame_time);
        if !self.ensure_renderer() {
            return;
        }
        let (logical, z) = (self.platform.logical_size(), self.zoom);
        let (viewport, scale) = (Size::new(logical.width / z, logical.height / z), self.platform.scale_factor() * z);
        if (viewport, scale) != (self.viewport, self.scale) {
            (self.viewport, self.scale) = (viewport, scale);
            self.full = true;
        }
        self.frame_time = frame_time;
        self.frame_number += 1;
        self.chained_now.set(chained);
        self.advance(frame_time, rt);
        let update = self.content_urgent() || std::mem::take(&mut self.landed);
        if !update && !self.motion_live && !self.rendered.replays() && !self.redraw {
            return;
        }
        if crate::frame_limit::min_interval().is_some() {
            self.cap_last = Some(scheduled);
        }
        let paced = if update || self.motion_live { None } else { self.rendered.replay_every() };
        self.chained = std::mem::take(&mut self.chain_next);
        // 隔着定时器的帧不是一串连续的帧，帧间隔不说明赶没赶上这次刷新
        let in_chain = if update { self.chained } else { paced.is_none() };
        if crate::renderer::profile::enabled() && in_chain {
            crate::renderer::profile::pace(scheduled.saturating_duration_since(self.pacing.last), self.refresh.filter(|_| !free));
        }
        let ahead = self.pacing.begin(scheduled, in_chain, update, self.refresh.filter(|_| self.late_frame_callback && !free));
        if update {
            self.update_scene(rt);
            self.uploaded = false;
            rt.clear_frame_wanted();
        } else if self.motion_live {
            // 内容没重写、只有动画在动：悬停要跟着动过的那一层重算。
            // 重写的那条路 update_scene 末尾已经算过一次，这里不重复
            self.rehover();
        }
        self.redraw = false;
        crate::frame_clock::note_replay(frame_time);

        let tree_done = Instant::now();
        let size = self.platform.device_size();
        let mut skipped = None;
        if let Some(r) = self.renderer.as_mut() {
            r.resize(size);
            r.set_motion_blur(self.motion_blur);
            let clear = clear_color(self.transparent && r.is_transparent(), self.opaque_clear);
            let platform = &self.platform;
            match r.draw(&mut self.rendered.scene, &self.motion.values, frame_time, &mut self.atlas, clear, ahead, self.uploaded, || pre_present(&**platform)) {
                DrawOutcome::Skipped { retry } => {
                    self.redraw = true;
                    skipped = Some(retry);
                }
                DrawOutcome::Presented => {
                    self.redraw |= r.has_trails();
                    // 图传上去了：表不再抓着解码出来的像素
                    if !std::mem::replace(&mut self.uploaded, true) {
                        if let Some(root) = &mut self.screen {
                            root.images_uploaded();
                        }
                    }
                }
            }
        }
        if skipped != Some(true) {
            self.surface_retry = SurfaceRetry::default();
        }
        if crate::renderer::profile::enabled() {
            crate::renderer::profile::frame(update.then(|| tree_done - began), tree_done.elapsed());
        }
        if update {
            // 贴图集这一帧装满清空了，或要记下用到哪些字形（见 GlyphAtlas::end_frame）：留着的图元都重新查块，全部重画。
            // 补画一帧也装满的画面不接着补（免得每帧清空、重画个不停）
            let cleared = self.atlas.end_frame();
            if cleared {
                self.full = true;
                self.redraw |= !self.atlas_retried;
            }
            self.atlas_retried = cleared;
            for f in std::mem::take(&mut self.after_paint) {
                f(self, rt);
            }
            self.update_ime(rt);
            self.notify_focus_changes(rt);
        }
        // 不能只靠动画或下次输入带来重画，静止画面也要补上最后一次更新。
        if skipped == Some(true) {
            self.chain_next = false;
            let now = crate::frame_clock::wall_now();
            match self.surface_retry.failed(now) {
                Some(at) if at == now => self.platform.request_frame(),
                Some(at) => wake_at(rt, at, move |w| {
                    if w.surface_retry.wake(at) {
                        w.platform.request_frame();
                    }
                    None
                }),
                None => {}
            }
            self.trim_when_idle(rt);
            return;
        }
        // 动着的表、还在走的层、重放：接着要帧
        let more = (self.redraw && skipped.is_none()) || self.content_pending() || (self.full && !self.atlas_retried) || self.motion_live;
        let replay = self.rendered.replays();
        let paced = self.rendered.replay_every().filter(|_| replay && !more);
        self.chain_next = more || (replay && paced.is_none());
        if self.chain_next || self.renderer.as_ref().is_some_and(Renderer::has_ahead) {
            self.platform.request_frame();
        } else if let Some(every) = paced {
            self.request_frame_after(every, scheduled, rt);
        }
        self.trim_when_idle(rt);
    }

    /// 有没有要画的：没有就不定时刻、不取交换链图像
    pub(super) fn wants_frame(&self) -> bool {
        self.renderer.is_none() || self.redraw || self.landed || self.motion_live || self.rendered.replays() || self.content_urgent()
    }

    pub(super) fn content_pending(&self) -> bool {
        !self.surface_ticks.is_empty() || self.screen.as_ref().is_some_and(|root| root.needs_frame())
    }

    pub(super) fn content_urgent(&self) -> bool {
        self.full || self.content_pending()
    }

    pub(super) fn dirty_owner(&mut self, id: u64) {
        self.surface_ticks.insert(id, false);
    }

    /// 这一块要重写（不只是动画走一帧）
    pub(crate) fn rewrite(&mut self, h: TickHandle) {
        self.dirty_owner(h.0);
        self.request_update();
    }

    pub(super) fn ensure_renderer(&mut self) -> bool {
        if self.renderer.is_some() {
            return true;
        }
        let target = self.platform.target();
        if target.is_none() && !self.platform.offscreen() {
            return false;
        }
        let size = self.platform.device_size();
        match GPU.with(|g| Renderer::new(&mut g.borrow_mut(), target, size, self.backends, self.mailbox)) {
            Ok(mut r) => {
                // 新渲染器的字形贴图是空的。贴图集留着的话，它记着的字形都当作已经上传，不会再传：
                // 移动端切后台再回来（表面重建）之后，切走之前显示过的字全成了空白，只有新出现的字能显示。
                // 图片的贴图也没了：全部重画一遍
                self.atlas.reset();
                r.set_transparent(self.transparent);
                self.renderer = Some(r);
                self.full = true;
                true
            }
            Err(e) => {
                log::error!("创建渲染器失败：{e:#}");
                false
            }
        }
    }

    /// 一帧开头：推进重放的内容与各层动画，据此标出要重画的表
    pub(super) fn advance(&mut self, now: Instant, rt: &mut Rt) {
        // 搭车的排在后面：它们看的往往是前面那些刚推进到的（滚动走到哪了）
        let ticks: smallvec::SmallVec<[_; 8]> = self.rendered.replay.iter().cloned().collect();
        let drive = ticks.iter().filter(|r| r.2 != Pace::Ride);
        let ride = ticks.iter().filter(|r| r.2 == Pace::Ride);
        for &(id, ref tick, pace) in drive.chain(ride) {
            // 表这一帧本来就要重画、会重新登记：不用推进。搭车的每帧都叫到
            let skip = pace != Pace::Ride && (self.full || self.surface_ticks.contains_key(&id)
                || self.screen.as_ref().is_none_or(|root| root.needs_surface(TickHandle(id))));
            let keep = skip || tick.try_borrow_mut().map_or(true, |mut t| t(rt));
            if !keep {
                self.dirty_owner(id);
            }
        }
        if !self.motion_live {
            return;
        }
        self.motion.evaluate(now, self.scale);
        // 落定了的层：它的表重画一遍，界面的状态（抽屉收好、计时器停下）跟着落定，层也让出来
        for id in self.motion.settled(now) {
            self.dirty_owner(id);
        }
        // 悬停的重算统一在 draw() 里做一次（这里算会与 update_scene 重复一遍）
    }

    /// 由根按动画层此刻的位置重算悬停，更新平台的光标。
    pub(super) fn rehover(&mut self) -> bool {
        let (style, changed) = self.with_root(|root, pane| root.rehover(pane)).unwrap_or_default();
        if style != self.cursor {
            self.cursor = style;
            self.platform.set_cursor(style);
        }
        changed
    }

    /// 让根更新各表，再按当前动画位置更新命中结果。
    pub(super) fn update_scene(&mut self, rt: &mut Rt) {
        let Some(mut root) = self.screen.take() else { return };
        self.drawing = true;
        self.at = DrawScope::new(self.viewport);
        let full = std::mem::take(&mut self.full);
        root.frame(full, self, rt);
        self.screen = Some(root);
        self.drawing = false;
        self.motion.evaluate(self.frame_time, self.scale);
        self.motion_live = self.motion.moving(self.frame_time);
        self.rehover();
    }

    /// 根准备里要了整个重画（页面缩放 set_zoom 改了视口与设备像素比）：这一帧接着的各表就按新的画——画的范围换成此刻的视口，
    /// 各表都重新准备。不接的话这一帧还裁在旧的视口里（缩小时右边、下边一条画不出来），各表按旧的宽度排、新的视口摆，下一帧才对上
    pub(crate) fn take_full(&mut self) -> bool {
        if !std::mem::take(&mut self.full) {
            return false;
        }
        self.at = DrawScope::new(self.viewport);
        true
    }

    /// 帧率上限压住的那一帧：到点再要。一次只等一个
    pub(super) fn arm_cap(&mut self, at: Instant, rt: &mut Rt) {
        if std::mem::replace(&mut self.cap_armed, true) {
            return;
        }
        wake_at(rt, at, |w| {
            w.cap_armed = false;
            w.platform.request_frame();
            None
        });
    }

    /// 过一会儿再要下一帧（隔着定时器重放的天空、视频背景，慢设备上的水波）：按这一帧开始的时刻 began 定，见 paced_next。
    /// 一次只等一个：等的这段时间里出了别的帧也不用再等一遍
    pub(super) fn request_frame_after(&mut self, every: Duration, began: Instant, rt: &mut Rt) {
        if std::mem::replace(&mut self.pace_armed, true) {
            return;
        }
        let (at, due) = paced_next(every, began, self.pace_due, self.refresh, self.vsync_wait);
        self.pace_due = Some(due);
        wake_at(rt, at, |w| {
            w.pace_armed = false;
            w.platform.request_frame();
            None
        });
    }

    /// 这一阵帧画完、又安静了 IDLE_TRIM_AFTER 之后，放掉能重建的东西（显卡资源、这两帧结构的容量）。
    /// 下一次出帧时才重建，只多花不到一毫秒。标着 armed 的时候不再起新任务：动画中每帧都走到这里
    pub(super) fn trim_when_idle(&mut self, rt: &mut Rt) {
        self.last_frame = crate::frame_clock::wall_now();
        if std::mem::replace(&mut self.trim_armed, true) {
            return;
        }
        wake_at(rt, Instant::now() + IDLE_TRIM_AFTER, |w| {
            let idle = crate::frame_clock::wall_now().saturating_duration_since(w.last_frame);
            if idle < IDLE_TRIM_AFTER {
                return Some(Instant::now() + (IDLE_TRIM_AFTER - idle));
            }
            w.trim_armed = false;
            w.trim();
            None
        });
    }

    pub(super) fn trim(&mut self) {
        if let Some(r) = self.renderer.as_mut() {
            r.trim();
        }
    }

    pub(super) fn update_ime(&mut self, rt: &mut Rt) {
        let has = self.focus.is_some_and(|id| self.screen.as_ref().is_some_and(|root| root.has_input(id)));
        if has != self.ime_enabled {
            self.ime_enabled = has;
            self.ime_dirty = true;
        }
        if !std::mem::take(&mut self.ime_dirty) {
            return;
        }
        if !has {
            self.platform.update_ime(false, None);
            return;
        }
        let mut area = None;
        self.with_ime(rt, &mut |h| {
            if let Some(s) = h.state() {
                area = h.rect_of(s.preedit.clone().unwrap_or_else(|| s.selection()));
            }
        });
        let z = self.zoom;
        self.platform.update_ime(true, area.map(|r| Rect::new(Point::new(r.x * z, r.y * z), Size::new(r.width * z, r.height * z))));
    }
}

/// 窗口自己的定时：到 at 时借出窗口跑 step，它给出下一次的时刻就接着等；返回 None 或窗口没了就停
fn wake_at(rt: &mut Rt, at: Instant, mut step: impl FnMut(&mut Pane) -> Option<Instant> + 'static) {
    let app = rt.link();
    rt.local()
        .spawn(async move {
            let mut at = at;
            loop {
                crate::executor::Timer::at(at).await;
                match app.in_pane(|w, _| step(w)) {
                    Ok(Some(next)) => at = next,
                    _ => break,
                }
            }
        })
        .detach();
}

#[test]
fn surface_retry_recovers_without_input_and_limits_wakeups() {
    let mut retry = SurfaceRetry::default();
    let mut now = Instant::now();
    assert_eq!(retry.failed(now), Some(now));
    for ms in [16, 32, 64, 128, 256, 512, 512] {
        let at = now + Duration::from_millis(ms);
        assert_eq!(retry.failed(now), Some(at));
        assert_eq!(retry.failed(now), None);
        assert!(retry.wake(at));
        now = at;
    }
    let stale = retry.failed(now).unwrap();
    retry = SurfaceRetry::default(); // 定时器到点前已经画成功
    assert_eq!(retry.failed(now), Some(now));
    let next = retry.failed(now).unwrap();
    assert!(!retry.wake(stale));
    assert!(retry.wake(next));
}
