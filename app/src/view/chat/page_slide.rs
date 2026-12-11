//! 切换对话的抽屉式过渡：新对话自右侧滑入，把旧对话整页顶向左侧，直到完全替换。
//! 曲线与时长沿用抽屉（drawer.rs 的 --ease，0.7s）：前段迅速，尾段长长地减速贴合。
//!
//! 位置以“页”为单位：当前对话位于 offset·(W + PAGE_GAP)，旧对话一页页排在它左边（offset − 1、offset − 2…），
//! 像抽屉一样被直接顶走。过渡途中再次切换时整列右移一页、从当前位置继续滑向 0，
//! 已在屏上的旧页不会突然消失；完全滑出窗口的旧页随即释放。
//!
//! 对话记录抽屉开着时主界面整体右移（见 depth.rs），透明的玻璃抽屉底下看得到主界面的左缘：
//! 消息区不裁水平方向，页与页之间多留 PAGE_GAP，旧页滑到头时连同平移量一起完全离开窗口，不会在左边留下一条切割线


use crate::motion::spring::now;
use crate::view::widgets::drawer::{DRAWER_EASE, PANEL_DUR};
use crate::view::widgets::tween::Tween;
use crate::view::ChatView;

/// 相邻两页之间多留的距离：盖过主界面的平移（DEPTH_SHIFT）与玻璃气泡的投影
pub(crate) const PAGE_GAP: f32 = 110.0;
/// 整列最多偏出两页：再往前的旧页一定在窗口之外
const MAX_OFFSET: f32 = 2.0;

pub(crate) struct PageSlide {
    offset: Tween,
    /// 紧贴当前页左侧的旧页，近的在前
    ghosts: Vec<ChatView>,
}

impl PageSlide {
    pub(crate) fn new() -> Self {
        Self { offset: Tween::rest(0.0, DRAWER_EASE), ghosts: Vec::new() }
    }

    /// 当前页刚换成新对话，ghost 是被替换下来的旧页：新页从右侧一页之外出发
    pub(crate) fn push(&mut self, ghost: ChatView) {
        let now = now();
        let from = (self.offset.value(now) + 1.0).min(MAX_OFFSET);
        self.ghosts.insert(0, ghost);
        // 上一页还在滑：坐标挪了一页，滑动的速度接着
        self.offset.carry(from, 0.0, now, PANEL_DUR, 0.0);
    }

    pub(crate) fn animating(&self) -> bool {
        !self.offset.done(now())
    }

    /// 每帧调用：丢弃已整页滑出左缘的旧页，返回当前页此刻的位置（页）
    pub(crate) fn tick(&mut self) -> f32 {
        let x = self.offset.value(now());
        let keep = (0..self.ghosts.len()).take_while(|&k| x - (k as f32 + 1.0) > -1.0 + 1e-4).count();
        self.ghosts.truncate(keep);
        x
    }

    /// 屏上的旧页与各自的位置（页）
    pub(crate) fn ghosts_mut(&mut self) -> impl Iterator<Item = (&mut ChatView, f32)> {
        let x = self.offset.value(now());
        self.ghosts.iter_mut().enumerate().map(move |(k, g)| (g, x - (k as f32 + 1.0)))
    }

    /// 按编号找屏上的旧页
    pub(crate) fn find(&self, id: u64) -> Option<&ChatView> {
        self.ghosts.iter().find(|g| g.id == id)
    }

    pub(crate) fn find_mut(&mut self, id: u64) -> Option<&mut ChatView> {
        self.ghosts.iter_mut().find(|g| g.id == id)
    }
}
