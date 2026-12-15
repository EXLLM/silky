//! 对照：平表上的求解增量与全新重建逐位比；动画、退场、读排版的规矩
//!
//! - `enter`：入场与翻页
//! - `incremental`：增量求解的对照
//! - `random`：随机的界面树
//! - `rewrap`：重新分行时字滑到新的位置
//! - `rules`：动画与排版的规矩
//! - `scroll`：滚动
//! - `stage`：测试的舞台
//! - `zoom_snap`：页面缩放途中对齐到设备像素的几种办法

mod enter;
mod flex_probe;
mod incremental;
mod pose;
mod random;
mod rewrap;
mod rules;
mod scroll;
mod stage;
mod zoom_snap;

pub(crate) use stage::gpu;

use incremental::*;
use random::*;
use rules::*;
use scroll::*;
use stage::*;
