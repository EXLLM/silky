//! 绘制记录（场景、逐帧重放）与它的范围：可以跨帧复用。

use std::cell::RefCell;
use std::rc::Rc;

use smallvec::SmallVec;

use crate::scene::Scene;
use crate::pane::{DrawScope, Frame, Pace, ReplayTick};
use crate::TickHandle;

/// 绘制产物。
#[derive(Default)]
pub(crate) struct PaintPart {
    pub scene: Scene,
    /// 各阶段登记的逐帧重放（按 Recording 排）：哪一段重录就清掉那一段和它后面的
    pub replay: [Vec<(ReplayRc, Pace)>; 3],
}

pub(crate) type ReplayRc = Rc<RefCell<ReplayTick>>;

/// 外层裁切、动画与绘制参数。
#[derive(Clone, Debug, PartialEq)]
pub struct PaintScope(pub(crate) DrawScope);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recording {
    Prepare,
    Place,
    Paint,
}

/// 可跨帧沿用的场景和动画记录。
pub struct Surface {
    pub(crate) id: TickHandle,
    pub(crate) paint: PaintPart,
    pub(crate) motions: SmallVec<[u32; 4]>,
    pub(crate) old_motions: SmallVec<[u32; 4]>,
    pub(crate) ticking: bool,
    pub(crate) next: bool,
    /// 正在重录哪一段（见 Pane::push_replay）
    pub(crate) stage: Recording,
}

impl Surface {
    pub fn new(id: TickHandle) -> Self {
        Self {
            id,
            paint: PaintPart::default(),
            motions: SmallVec::new(),
            old_motions: SmallVec::new(),
            ticking: false,
            next: false,
            stage: Recording::Prepare,
        }
    }

    pub fn needs_frame(&self) -> bool {
        self.next
    }

    pub fn images_uploaded(&mut self) {
        self.paint.scene.images.clear();
    }

    /// 这一层画出来的东西的哈希（离屏计量用）：两次相同，画面就没变
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{BuildHasher, Hasher};
        let mut h = foldhash::fast::FixedState::default().build_hasher();
        self.paint.scene.fingerprint(&mut h);
        h.finish()
    }
}

/// 按行的先后拼接各表的产物。
pub struct WindowFrame(pub(crate) Frame);

impl WindowFrame {
    /// 接上这一层画的东西，遇到留给子表的位置就让 child 接上那个子表
    pub fn add_paint(&mut self, surface: &Surface, mut child: impl FnMut(&mut Self)) {
        let scene = &surface.paint.scene;
        let mut from = 0;
        for &at in &scene.children {
            self.0.scene.append(scene, from..at as usize);
            child(self);
            from = at as usize;
        }
        self.0.scene.append(scene, from..scene.batches.len());
        // 上传过的（见 Pane::draw）已经清空，没有可接的
        self.0.scene.images.extend(scene.images.iter().cloned());
    }

    pub fn finish_surface(&mut self, surface: &Surface) {
        self.0.replay.extend(surface.paint.replay.iter().flatten().map(|(t, p)| (surface.id.number(), t.clone(), *p)));
    }
}
