//! 对话页 ChatView：消息列表、发送与回复、消息上的操作。消息的绘制、输入框等在 `view/chat/`。
//!
//! - `state`：ChatView 本体与构造、常量、小函数
//! - `reply`：发送与回复
//! - `prompt`：提示词与上下文
//! - `actions`：消息上的操作
//! - `conv`：对话的切换与落盘
//! - `motion`：动效与每帧推进

mod actions;
mod conv;
mod motion;
mod prompt;
mod reply;
mod state;

pub(crate) use state::*;
