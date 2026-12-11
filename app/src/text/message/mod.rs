//!
//! - `anim`：入场与折叠动画
//! - `life`：构造与附加信息
//! - `mdview`：Markdown 视图
//! - `progress`：入场与收尾进度
//! - `state`：数据结构
//! - `stream`：流式输入
//! - `think`：思考块卡片

mod anim;
mod life;
mod mdview;
mod progress;
mod state;
mod stream;
mod think;

pub(crate) use anim::*;
pub(crate) use mdview::*;
pub(crate) use state::*;
pub(crate) use think::*;
#[cfg(test)]
#[path = "message_test.rs"]
mod think_tests;
