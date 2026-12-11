//! 窗口的帧时钟、平台输入、焦点和绘制。窗口根更新界面并提交场景，由窗口交给渲染器。
//!
//! - `state`：Pane 本体与小类型，构造与读取
//! - `window`：窗口状态的读写与请求
//! - `pacing`：帧的节奏与提前栅格化的预算
//! - `focus`：焦点与绘制作用域
//! - `frame_loop`：一帧的流程
//! - `events`：事件分发
//! - `draw`：绘制图元

mod draw;
mod events;
mod focus;
mod frame_loop;
mod pacing;
mod state;
mod window;

pub(crate) use draw::*;
use events::*;
use pacing::*;
pub use state::*;
