//! 把顶栏的设置按钮拖到正在写的回复上：中断这一轮回复，连同回复里正在执行的命令（见 bar_drag.rs 与 ChatView::cancel_stream）。
//!
//! 那一块沉进回复里化掉的同时，回复里的字从落点起泛开一道波：往上、往下两头同时漫开，
//! 扫到的字原地糊开、换上那一块图标的强调色，再由虚到实地清晰回来，颜色随后褪回原来的（见 silky_flat 的 rise::select::Wave）。
//! 波源跟着落点所在的那条消息走：波还没走完时列表滚动、消息挪动，波源和字一起挪

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use silky_flat::rise::select::Wave;
use silky_flat::*;

use crate::data::store::Store;
use crate::text::message::Role;
use crate::view::{ChatView, World};

/// 松手之后过这么久波才出发：那一块先沉下去一点，字从它化开的地方接着变
const WAVE_DELAY: f32 = 0.08;

/// 这一页写出来的各条消息上一帧在窗口里的位置（量消息时不算）。每次写表时清空重记：没写的消息不留旧位置
pub(in crate::view) type MsgFrames = Rc<RefCell<HashMap<u64, Rect<Px>>>>;

/// 正在扫过的一道波
pub(in crate::view) struct StopWave {
    /// 出发的时刻（对话页的动画时钟）
    at: f64,
    /// 波源落在哪条消息上、离它左上角多远
    anchor: u64,
    off: Point<Px>,
    /// 波源上一次知道的窗口坐标：那条消息滚出去没写时沿用
    last: std::cell::Cell<Point<Px>>,
    /// 被中断的几条回复
    ids: Vec<u64>,
    /// 最后一个字也复原的时刻
    end: f64,
}

impl StopWave {
    pub(in crate::view) fn running(&self, now: f64) -> bool {
        now < self.end
    }
}

impl ChatView {
    /// 这一轮回复还没完：在写、在等、有命令在跑或等着确认
    pub(in crate::view) fn can_stop(&self) -> bool {
        self.turn.is_some() || self.mcp.busy() || (self.stream_task.is_some() && self.messages.iter().any(|m| !m.done))
    }

    /// 这一轮的回复：最后一条提问之后的各条回复（正在收起的不算）
    fn reply_ids(&self) -> Vec<u64> {
        let from = self.messages.iter().rposition(|m| m.role == Role::User).map_or(0, |i| i + 1);
        self.messages[from..].iter().filter(|m| m.role == Role::Assistant && m.collapse.is_none()).map(|m| m.id).collect()
    }

    /// 能把设置按钮丢上去中断的地方：这一轮各条回复此刻在窗口里合起来的那一块。没有可中断的、或都不在窗口里时为 None
    pub(in crate::view) fn stop_frame(&self) -> Option<Rect<Px>> {
        if !self.can_stop() {
            return None;
        }
        let at = self.msg_at.borrow();
        self.reply_ids().iter().filter_map(|id| at.get(id).copied()).reduce(|a, b| a.union(&b))
    }

    /// 设置按钮在 at 处沉进了回复：中断这一轮（连同正在执行的命令），波从 at 泛开
    pub(in crate::view) fn interrupt_at(&mut self, at: Point<Px>, store: &mut Store, fx: &mut Fx<World>) {
        let ids = self.reply_ids();
        let frames: Vec<(u64, Rect<Px>)> = {
            let m = self.msg_at.borrow();
            ids.iter().filter_map(|id| Some((*id, *m.get(id)?))).collect()
        };
        if !self.cancel_stream(store, fx) {
            return;
        }
        // 落点所在的那条（落在两条之间时取竖直方向最近的）当波源的依靠
        let dist = |r: &Rect<Px>| f32::from((r.top() - at.y).max(at.y - r.bottom()).max(Px(0.0)));
        let Some(&(anchor, r)) = frames.iter().min_by(|a, b| dist(&a.1).total_cmp(&dist(&b.1))) else { return;
        };
        // 波走到最远那个字的距离：这一轮的回复里离落点最远的一角
        let reach = frames.iter().map(|(_, r)| f32::from((at.y - r.top()).abs().max((r.bottom() - at.y).abs()))).fold(0.0, f32::max);
        let start = crate::motion::spring::now() + f64::from(WAVE_DELAY);
        self.stop_wave = Some(StopWave {
            at: start,
            anchor,
            off: Point::new(at.x - r.left(), at.y - r.top()),
            last: std::cell::Cell::new(at),
            end: start + f64::from(Wave::end_at(reach)),
            ids: frames.into_iter().map(|(id, _)| id).collect(),
        });
        self.stale = true;
    }

    /// 写表之前：记下波源此刻在哪（上一帧量到的那条消息的位置），然后清空，等这一帧写到的消息重新记
    pub(in crate::view) fn begin_frames(&self) {
        if let Some(w) = self.stop_wave.as_ref().filter(|w| w.running(crate::motion::spring::now())) {
            if let Some(r) = self.msg_at.borrow().get(&w.anchor) {
                w.last.set(Point::new(r.left() + w.off.x, r.top() + w.off.y));
            }
        }
        self.msg_at.borrow_mut().clear();
    }

    /// 整个推进时：走完的波丢掉
    pub(in crate::view) fn settle_wave(&mut self) {
        if !self.waving() {
            self.stop_wave = None;
        }
    }

    /// 消息 id 此刻要叠上的波；颜色是那一块图标的强调色
    pub(in crate::view) fn wave_on(&self, id: u64) -> Option<Wave> {
        let w = self.stop_wave.as_ref().filter(|w| w.running(crate::motion::spring::now()) && w.ids.contains(&id))?;
        let o = w.last.get();
        Some(Wave { x: o.x.0, y: o.y.0, t: (crate::motion::spring::now() - w.at) as f32, color: crate::theme::current_theme().accent })
    }

    /// 波还在走：每帧都要重写
    pub(in crate::view) fn waving(&self) -> bool {
        self.stop_wave.as_ref().is_some_and(|w| w.running(crate::motion::spring::now()))
    }
}
