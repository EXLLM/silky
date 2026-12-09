//! 排版并推进逐字动画，将排好的文字画进场景。
//!
//! - `cache`：共享的入场时刻
//! - `draw`：摆放与绘制
//! - `edit`：改字后的退场与对应
//! - `arrange`：排开这一帧的字
//! - `rise_text`：RiseText 本体与推进
//! - `state`：动画状态与揭开
//! - `glide`：页面缩放重新分行时字滑到新的位置

mod cache;
mod draw;
mod edit;
mod arrange;
mod rise_text;
mod state;
pub(crate) mod glide;

pub use cache::*;
use draw::*;
pub use edit::*;
pub use rise_text::*;
pub use state::*;
pub(crate) use glide::Glide;

#[cfg(test)]
#[path = "text_test.rs"]
mod tests;
