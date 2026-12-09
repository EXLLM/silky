//! 设置文件（settings.json）的数据结构。读写、落盘在 `data::store`。
//!
//! - `root`：Settings 总表
//! - `api`：接口、协议、搜索、语音合成、模型参数、API 档案
//! - `glass`：液态玻璃
//! - `page`：页面自定义、配色、动效
//! - `vn`：视觉小说
//! - `cards`：用户资料、项目、角色卡、群聊、预设、世界书等内容
//! - `features`：智能体、记忆、总结、通知、语音识别、媒体等功能的参数

mod api;
mod cards;
mod features;
mod glass;
mod page;
mod root;
mod vn;

pub(crate) use api::*;
pub(crate) use cards::*;
pub(crate) use features::*;
pub(crate) use glass::*;
pub(crate) use page::*;
pub(crate) use root::*;
pub(crate) use vn::*;
