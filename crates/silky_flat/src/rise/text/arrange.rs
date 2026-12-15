//! 排开这一帧的字：提前排版、回退与申请行、兑现。

use crate::{Rect, Px, Pane};
use std::ops::Range;
use std::rc::Rc;

use crate::rise::constants::WRAP_EPS;
use crate::rise::layout::{Layout, LayoutKey, Schedule, Style, Tints};

use super::*;

impl RiseText {
    pub(super) fn arrange(
        &mut self,
        bounds: Rect<Px>,
        clip: Option<Rect<Px>>,
        req: &mut Gauge,
        pane: &mut Pane,
    ) -> Arranged {
        let mut config = self.config.normalized();
        if self.feed.is_some() {
            // 按行放行时顺序由波定（见 LoadFeed）
            config.reverse = false;
        }
        let width = bounds.width;
        let scale_factor = pane.scale_factor();
        let now = self.time.unwrap_or_else(wall_seconds);


        let measured = req.take(width);
        let key = LayoutKey {
            font: self.font.clone(),
            font_size: self.font_size,
            line_height: self.line_height,
            width: if self.nowrap { Px(0.0) } else { Px((width.as_f32() / WRAP_EPS).round() * WRAP_EPS) },
            shape_cfg: (config.stagger_mode, config.max_slots),
            runs_sig: self.runs_sig(),
            color: self.color,
        };

        if let Some(cache) = self.cache.clone() {
            let prev = cache.0.borrow_mut().take();
            let (mut pre, mut state) = self.advance(prev, measured, key, config, now, scale_factor, width, pane);
            if state.schedule.gated && !self.hold {
                // 页面缩放途中位置可能是按估计的高度排的（见 table.rs 的 solve_table），不按它把露着的行当成滚出去了复位
                let zooming = pane.holds_rewinds();
                if self.rewind_rows(&mut state, &pre.layout, bounds, pre.elapsed, zooming) {
                    // 下一帧按新的时刻表重新排版
                    state.key = None;
                }
                pre.tickets = self.request_rows(&state, &pre.layout, bounds, clip);
            }
            *cache.0.borrow_mut() = Some(state);
            return pre;
        }

        let lines = measured.map(MeasuredLines::into_lines).unwrap_or_else(|| self.shape_lines(pane, width));
        let fs = self.font_size.as_f32();
        let style = Style::shared(config, fs, scale_factor);
        let tints = match &self.rich {
            Some((runs, _)) => Tints::from_runs(runs, self.color),
            None => Tints::default(),
        };
        let layout = Layout::build(lines, &key, &style, &mut Schedule::default(), 0.0, false, None, &tints, f64::NEG_INFINITY);
        self.arranged(Rc::new(layout), style, 0.0)
    }

    /// 整行滚出视口就复位。换向时只重排还没出发的行，已经在屏幕上播放的行继续播完。
    /// zooming：页面缩放途中，只按换向复位
    pub(super) fn rewind_rows(&self, state: &mut RiseState, layout: &Layout, bounds: Rect<Px>, elapsed: f64, zooming: bool) -> bool {
        let Some(feed) = self.feed.as_ref() else { return false };
        let turned = state.direction != feed.direction_revision();
        state.direction = feed.direction_revision();
        let (top, bottom) = (bounds.top().as_f32(), bounds.bottom().as_f32());
        if !turned && (zooming || !feed.gone(top, top + 1.0) && !feed.gone(bottom - 1.0, bottom)) {
            return false;
        }
        let lh = self.line_height.as_f32();
        let times = &mut state.schedule.times;
        let mut changed = false;
        for (top, ords) in layout.row_ordinals(self.line_height, state.style.cfg.stagger_mode) {
            let y = (bounds.y + *top).as_f32();
            let row = &mut times[ords.clone()];
            let reset = !zooming && feed.gone(y, y + lh) || turned && row.iter().all(|&t| t >= elapsed);
            if reset && row.iter().any(|t| t.is_finite()) {
                row.fill(f64::INFINITY);
                changed = true;
            }
        }
        changed
    }

    /// 露出来的行分别登记，由 LoadFeed 在排版结束后统一排序
    pub(super) fn request_rows(&self, state: &RiseState, layout: &Layout, bounds: Rect<Px>, clip: Option<Rect<Px>>) -> Vec<(Ticket, Range<usize>)> {
        let Some(feed) = self.feed.as_ref() else { return Vec::new() };
        let times = &state.schedule.times;
        // 思考卡片的裁切区跟着文字入场撑开，尚未开始时按视口判定
        let clip = clip.filter(|_| self.reveal.is_none());
        if clip.is_some_and(|clip| !bounds.intersects(&clip)) || !times.iter().any(|t| t.is_infinite()) {
            return Vec::new();
        }
        let lh = self.line_height.as_f32();
        let mut tickets = Vec::new();
        for (top, ords) in layout.row_ordinals(self.line_height, state.style.cfg.stagger_mode) {
            let top = (bounds.y + *top).as_f32();
            let bottom = top + lh;
            let (visible_top, visible_bottom) = clip.map_or((top, bottom), |clip| {
                (top.max(clip.top().as_f32()), bottom.min(clip.bottom().as_f32()))
            });
            if visible_top < visible_bottom && feed.visible(visible_top, visible_bottom) {
                let n = times[ords.clone()].iter().filter(|t| t.is_infinite()).count();
                if n > 0 {
                    tickets.push((feed.request(n, (top, bottom)), ords.clone()));
                }
            }
        }
        tickets
    }

    /// 所有行登记完后写入调度表，下一帧按新时刻重新排版
    pub(crate) fn redeem(&self, pre: &mut Arranged, pane: &mut Pane) {
        if pre.tickets.is_empty() {
            return;
        }
        let (Some(feed), Some(cache)) = (&self.feed, &self.cache) else { return };
        let Ok(mut guard) = cache.0.try_borrow_mut() else { return };
        let Some(s) = guard.as_mut() else { return };
        let mut changed = false;
        for (ticket, ords) in pre.tickets.drain(..) {
            if let Some((t0, step)) = feed.resolve(ticket) {
                for (k, t) in s.schedule.times[ords].iter_mut().filter(|t| t.is_infinite()).enumerate() {
                    *t = t0 + step * k as f64 - s.start;
                    changed = true;
                }
            }
        }
        if changed {
            s.key = None;
            s.waiting = false;
            pane.request_frame();
        }
    }
}
