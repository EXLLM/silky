use super::Engine;
use crate::frame::flag;
use crate::PoseUpdate;

impl<A: 'static> Engine<A> {
    /// 在 FlatView::stepping 的 ticking 帧、tick 之前调用。不会自行请求下一帧。
    /// 仅用于普通无动画叶子或显式绑定的容器。失败时整批不改变，调用方应返回 Step { rewrite: true, .. }。
    /// 同一节点可重复提交，最后一次有效，节点更新由 due 去重。
    #[must_use]
    pub fn try_update_poses(&mut self, updates: &[PoseUpdate]) -> bool {
        for u in updates {
            if !u.handle.plain || u.handle.epoch != self.cur.pose_epoch || !u.shift.iter().all(|v| v.is_finite())
                || !(0.0..=1.0).contains(&u.opacity) {
                return false;
            }
            let i = u.handle.row as usize;
            let row = &self.cur.rows[i];
            if (row.len > 1) != u.handle.group || row.text != 0 || row.flags & !(flag::HIT | flag::BLOCK) != 0
                || self.s.live[self.slot[i] as usize].is_some() || self.cur.swing_of(u.handle.row).is_some() {
                return false;
            }
        }
        for u in updates {
            let i = u.handle.row as usize;
            let target = [u.shift[0], u.shift[1], 1.0 - u.opacity];
            let num = &mut self.cur.rows[i].num;
            if num[..3] != target {
                num[..3].copy_from_slice(&target);
                self.due(self.slot[i]);
            }
        }
        true
    }
}
