//! 动：编辑辉光、折叠、滚动、页面宽度与模糊、每帧推进。

use std::time::Instant;

use smallvec::SmallVec;

use crate::consts::*;
use crate::motion::scroll::Scroll;
use crate::text::message::Message;

use crate::view::widgets::tween::Tween;

use super::*;

/// 滚动这一步走了超过这么多（逻辑像素）才改方向（见 ahead）
const HEADING_MIN: f32 = 0.5;

impl ChatView {
    pub(in crate::view) fn needs_animation(&self, busy: bool) -> bool {
        busy || self.collapsing || self.actions.animating() || self.head_pending || self.waving() || self.edit_glows.iter().any(|(_, t)| !t.done(crate::motion::spring::now()))
    }

    /// 编辑提醒辉光跟上 self.editing（它在好几处被改写，这里每帧对一次）
    pub(in crate::view) fn sync_edit_glows(&mut self) {
        let (now, editing) = (crate::motion::spring::now(), self.editing);
        for (id, t) in &mut self.edit_glows {
            let to = if editing == Some(*id) { 1.0 } else { 0.0 };
            if t.target() != to {
                t.retarget(to, now, EDIT_GLOW_DUR, 0.0);
            }
        }
        if let Some(id) = editing.filter(|id| !self.edit_glows.iter().any(|(g, _)| g == id)) {
            let mut t = Tween::rest(0.0, EDIT_GLOW_EASE);
            t.retarget(1.0, now, EDIT_GLOW_DUR, 0.0);
            self.edit_glows.push((id, t));
        }
        self.edit_glows.retain(|(_, t)| t.target() > 0.0 || !t.done(now));
    }

    /// 这条消息的编辑提醒辉光此刻的进度（0 为不画）
    pub(in crate::view) fn edit_glow(&self, id: u64) -> f32 {
        self.edit_glows.iter().find(|(g, _)| *g == id).map_or(0.0, |(_, t)| t.value(crate::motion::spring::now()).clamp(0.0, 1.0))
    }

    /// 移除空消息并同步 hidx / active_from / plan
    pub(in crate::view) fn prune_empty(&mut self) {
        self.remove_where(empty_shell);
    }

    /// 移除满足条件的消息并同步 hidx / active_from / plan
    pub(in crate::view) fn remove_where(&mut self, mut gone: impl FnMut(&Message) -> bool) {
        let mut removed: SmallVec<[usize; 4]> = SmallVec::new();
        let mut i = 0usize;
        self.messages.retain(|m| {
            let keep = !gone(m);
            if !keep { removed.push(i); }
            i += 1;
            keep
        });
        if removed.is_empty() { return; }
        let before = removed.iter().filter(|&&x| x < self.active_from).count();
        self.active_from = (self.active_from - before).min(self.messages.len());
        self.hidx.remove_sorted(&removed);
        self.plan.clear();
        self.invalidate_content_h();
    }

    pub(in crate::view) fn index_of(&self, id: u64) -> Option<usize> {
        self.messages.iter().position(|m| m.id == id)
    }

    /// 第 i 条及之后的消息开始收起（重试、编辑提问时被替换掉的后文）
    pub(in crate::view) fn collapse_from(&mut self, i: usize) {
        let gen = self.layout_gen;
        let ids: SmallVec<[u64; 8]> = self.messages.iter().skip(i).map(|m| m.id).collect();
        for id in ids {
            self.collapse_message(id, gen, false);
        }
    }

    /// 一条消息开始收起。从没画出来过的消息没有动画可播，直接移除。
    /// slide：先往它自己那一侧滑出去（删除：提问往右、回复往左）
    pub(in crate::view) fn collapse_message(&mut self, id: u64, gen: u64, slide: bool) {
        if self.editing == Some(id) {
            self.editing = None;
            self.edit_gone = true;
        }
        let Some(i) = self.index_of(id) else { return };
        self.orphans.extend(self.messages[i].attachments.iter().cloned());
        let side = match (slide, self.messages[i].role) {
            (false, _) => 0.0,
            (true, crate::text::message::Role::User) => 1.0,
            (true, _) => -1.0,
        };
        if self.messages[i].begin_collapse(gen, side) {
            self.collapsing = true;
        } else {
            self.remove_where(|m| m.id == id);
        }
    }

    /// 收完的消息从列表里移除（收起按时间求值）
    pub(in crate::view) fn step_collapses(&mut self, now: f64) {
        if !self.collapsing {
            return;
        }
        let mut done = false;
        let mut any = false;
        for m in &self.messages {
            if let Some(c) = &m.collapse {
                done |= c.done(now);
                any = true;
            }
        }
        if done {
            self.remove_where(|m| m.collapse.as_ref().is_some_and(|c| c.done(now)));
        }
        self.collapsing = any && self.messages.iter().any(|m| m.collapse.is_some());
    }

    /// 内容被移除后，上一帧量得的 content_h 偏大：排版之前估的内容高度取 max(hidx, content_h)，
    /// 不作废的话这一帧要写哪些消息按旧的高度算（排好版之后会量出真的，滚动按真的走）
    pub(in crate::view) fn invalidate_content_h(&self) {
        self.shared.content_h.set(0.0);
    }

    /// 消息区的水平位置由根视图按切换动画逐帧设置
    pub(crate) fn set_slide(&mut self, x: f32) {
        let x = if x.abs() < 1e-5 { 0.0 } else { x };
        if (x - self.slide).abs() > 1e-5 {
            self.slide = x;
        }
    }

    /// 消息列表此刻的宽度，由根视图逐帧设置（主界面的宽度，排版前就知道）。列表自己的测量层在绘制时才写回，
    /// 晚一帧：拖窗口边时每一步都先按旧宽度排一帧（框伸出去、按旧宽度折行），下一帧才换成新宽度
    pub(crate) fn set_width(&mut self, w: f32) {
        let (vw, vh) = self.shared.viewport.get();
        let w = (w * 100.0).round() / 100.0;
        if w > 0.0 && vw > 0.0 && (w - vw).abs() > 0.01 {
            self.shared.viewport.set((w, vh));
        }
    }

    /// 抽屉进度由根视图逐帧设置。抽屉打开时的淡出、顶开由根视图包在按进度求值的层里（见 depth::DrawerCurve），
    /// 这里只有加载动画的暂停（LOAD_HOLD_BLUR）看它
    pub(crate) fn set_blur(&mut self, b: f32) {
        self.blur = if b < 1e-3 { 0.0 } else { b.min(1.0) };
    }

    /// 翻页步长：视口高度减去两行作为上下文重叠，换算成 wheel_lines 的单位（每单位 LINE_HEIGHT × 2.5）。
    /// 旧实现固定 8 单位 = 480px，窗口矮时一次翻过头、窗口高时要按好几次
    pub(in crate::view) fn page_lines(&self) -> f32 {
        let (_, vh) = self.shared.viewport.get();
        let step = LINE_HEIGHT * 2.5;
        (vh - 2.0 * LINE_HEIGHT).max(step) / step
    }

    /// PageUp（dir = 1）/ PageDown（dir = -1），由输入框的按键处理转发过来
    pub(crate) fn scroll_page(&mut self, dir: f32) {
        let lines = dir * self.page_lines();
        self.scroll.borrow_mut().wheel_lines(lines);
    }

    /// 这一帧滚到哪：照着排版之前估的内容高度先走一步（滚动自己不动），哪些消息要写、入场的波都按它排。
    /// 真正的一步在排好版之后按这一帧量出的高度走（见 ListSeat::step）：同一时刻、同一套物理，差的只是内容高度
    pub(in crate::view) fn ahead(&mut self, wall: Instant) -> Scroll {
        let (_, vh) = self.shared.viewport.get();
        let mut s = self.scroll.borrow().clone();
        s.observe(self.seen_h, vh);
        s.step_to(wall);
        let pos = s.offset_px();
        // 方向按这一帧走了多少算；锚点补偿、页面缩放对准中心这些平移在挪滚动位置时已把 pos 一起挪了（见 shift_scroll），不算。
        // 页面缩放时一帧推进两遍（见 silky_flat 的 solve_table），两遍的平移一正一负，算进来的话方向一帧翻两次，
        // 每翻一次还没轮到的行都复位重排（见 rewind_rows），看着的字一直出不来。不到半像素的（换了设备像素比重新对齐、滑行的余波）也不算
        let moved = pos - self.pos.replace(pos);
        if moved.abs() > HEADING_MIN {
            self.heading = moved;
        }
        s
    }

    /// 没有整个推进的帧：只看滚动走到哪。排好版之后照常走，不再贴底（滚动过的就不管了）
    pub(in crate::view) fn ride(&mut self, wall: Instant) -> Scroll {
        self.seat.land.set(crate::view::chat::render::Land::Step);
        let s = self.ahead(wall);
        self.begin_front();
        s
    }

    /// 消息、收起、工具栏、视口宽度走到 wall，返回还有消息在动。滚动不在这里走（见 ahead）
    pub(in crate::view) fn tick(&mut self, wall: Instant) -> bool {
        if wall <= self.last_full {
            return self.last_busy;
        }
        // 消息从上一次整个推进走到这一帧。停过一阵（上一帧没有在动的）之后的头一步只走一个刷新周期：
        // 停着的那段没什么在动，流式输出刚开始时不一下子补走
        let gap = wall.saturating_duration_since(std::mem::replace(&mut self.last_full, wall)).as_secs_f32();
        let frame = crate::motion::clock::display_refresh().unwrap_or(1.0 / 120.0);
        let dt = if !self.last_busy && gap > (2.5 * frame).max(0.05) { frame } else { gap };

        let mut busy = false;
        for m in &mut self.messages[self.active_from..] {
            m.advance(dt, wall);
            busy |= !m.quiet();
        }
        while let Some(m) = self.messages.get_mut(self.active_from) {
            if !(m.finalized && m.quiet()) {
                break;
            }
            // 收完的消息此后不再 advance：框的尺寸动画在这里丢掉，之后框直接跟着排版走。
            // 不丢的话框停在此刻的高度，之后思考过程收起（只有思考的回复，收完才折叠）框底下空着一截
            m.box_anim = None;
            self.active_from += 1;
        }

        self.step_collapses(crate::motion::spring::now());
        self.actions.step(wall);
        self.sync_edit_glows();
        // 拉出工具栏时视口不跟着被推开的内容往下滚：那条消息原地不动，工具栏从它下方划出。最后一条也一样：
        // 贴底时它下面到输入框之间的空白正好放得下工具栏（见 BOTTOM_FADE_BAR）。只有还在流式输出的那条照常吸附底部，不然看不到新内容
        let streaming = self.messages.iter().rev().find(|m| m.collapse.is_none()).filter(|m| !m.finalized).map(|m| m.id);
        let engaged = self.actions.engaged().any(|id| Some(id) != streaming);
        self.scroll.borrow_mut().set_hold(engaged);

        let (vw, _) = self.shared.viewport.get();
        // 宽度变了（拖窗口边）：消息重新分行，内容高度一帧一变。贴底时平常的弹簧跟随（流式输出用的）这时会让整列消息
        // 每次折行都先往下掉一截、再滑回来，拖动期间一直上下抽动。宽度在变及之后一小段（屏外的消息陆续按新宽度重量）贴底当帧落定
        if self.last_vw > 0.0 && (vw - self.last_vw).abs() > 0.01 {
            self.reflow_until = wall + REFLOW_HOLD;
        }
        self.last_vw = vw;
        self.seen_h = self.hidx.total_height().max(self.shared.content_h.get()).max(0.0);

        self.last_busy = busy;
        busy
    }
}
