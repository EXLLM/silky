//! 工作台各页的界面：只读地从 Studio 与设置里取数，写成一张平表。每一页是几张卡片，卡片里是字段、按钮、开关与标签排
//!
//! - `cards`：项目、角色卡、群聊
//! - `context`：世界树、记忆、总结与我的信息
//! - `fields`：输入框取数
//! - `frame`：框架与入口
//! - `model`：API、模型与多模态
//! - `prompts`：提示词、预设与技能
//! - `quick`：快捷回复与斜杠命令的说明

mod cards;
mod context;
mod fields;
mod frame;
mod model;
mod prompts;
mod quick;

use cards::*;
use context::*;
use fields::*;
pub(super) use frame::*;
use model::*;
use prompts::*;
use quick::*;
