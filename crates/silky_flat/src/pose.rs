//! 固定结构的叶子及容器位移和不透明度。完整写表仍以视图里的值为准。

use std::sync::atomic::{AtomicU64, Ordering};

use crate::Ui;

/// 只在当前表的本次写入有效。每次写表都要保存新句柄。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoseHandle {
    pub(crate) epoch: u64,
    pub(crate) row: u32,
    pub(crate) plain: bool,
    pub(crate) group: bool,
}

/// 同时设置两个属性，含义同 Ui::shift 和 Ui::opacity。
#[derive(Clone, Copy, Debug)]
pub struct PoseUpdate {
    pub handle: PoseHandle,
    pub shift: [f32; 2],
    pub opacity: f32,
}

impl<A: 'static> Ui<'_, A> {
    /// 在 node 闭包内绑定当前叶子。最终资格由 Engine::try_update_poses 在闭包结束后检查。
    /// 保留业务状态中的位移和不透明度，完整写表时仍需照常调用 shift 和 opacity。
    pub fn bind_pose(&mut self) -> PoseHandle {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let row = self.stack.last().expect("bind_pose 须在节点内调用").0;
        if self.f.pose_epoch == 0 {
            self.f.pose_epoch = NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("位移绑定代号耗尽");
        }
        // 样式在本次写入期间固定，避免逐帧比较整份 Moves。
        let skin = self.f.rows[row as usize].style();
        let plain = !skin.scroll && skin.moves == crate::Moves::NONE;
        PoseHandle { epoch: self.f.pose_epoch, row, plain, group: false }
    }

    /// 绑定普通非滚动容器。在位移为零、不透明度为一时也保留变换组。
    /// 后代共享变换，嵌套组和裁切按外到内更新。仅对需要逐帧更新的容器使用。
    pub fn bind_group_pose(&mut self) -> PoseHandle {
        let mut handle = self.bind_pose();
        handle.group = true;
        if handle.plain {
            self.f.pose_groups.push(handle.row);
        }
        handle
    }
}
