//! 消息列表：整列是一块平表（见 silky_flat），每一帧先由 pace 推进（弹簧、哪些消息要画，滚动先按估计的高度看一眼），
//! 排好版、量出高度之后滚动才真正走（见 ListSeat::step）。
//! 表由只读的 view 写。滚动只改节点表，不重写；入场中的字各自走，也不重写。
//! 文字怎么入场见 silky_flat 的 rise 与 load_front.rs，正文的 Markdown 见 md_render.rs
//!
//! - `pace`：每帧的推进
//! - `parts`：消息的各部分
//! - `scene`：写表
//! - `style`：样式

mod goo;
mod pace;
mod parts;
mod scene;
mod style;

pub(in crate::view) use pace::*;
use parts::*;
use scene::*;
use style::*;
