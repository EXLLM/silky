//!
//! - `api`：本体与对外接口
//! - `bounce`：回弹与钉底
//! - `fling`：自由滑行与边界
//! - `input`：输入与惯性
//! - `solve`：数值求解
//! - `state`：参数与模式
//! - `step`：每帧推进

mod api;
mod bounce;
mod fling;
mod input;
mod solve;
mod state;
mod step;

pub(crate) use api::*;
use bounce::*;
use fling::*;
use solve::*;
pub(crate) use state::*;
