//! 引擎：比、排、摆、动、发图元，到节点表为止。
//!
//! 一次改动：write（写表、比）→ solve（排）→ settle（摆，起动画）→ paint（发变了的图元）→ nodes（节点表）。
//! 只是时间过去了：tick（推进动画）→ 要排的再 solve、settle → paint → nodes。都是增量的，没变的不走
//!
//! - `state`：Engine 本体与小结构、常量，构造与读写接口
//! - `write`：写、比
//! - `solve`：排、摆
//! - `tick`：动
//! - `paint`：外观、发图元
//! - `nodes`：节点表
//! - `pieces`：画的时候的各段
//! - `input`：鼠标与滚动

mod input;
mod nodes;
mod paint;
mod pose;
mod pieces;
mod solve;
mod state;
mod tick;
mod write;

pub(crate) use pieces::*;
pub use state::*;
