//! 界面。整个应用的状态就是一个普通结构体 ChatRoot（root.rs 管它的每一帧）：它持有对话页 ChatView（本文件）、
//! 左右两个抽屉与整页的设置页面，也持有各处共用的记录（Store）、头像（Avatars）、背景图、人物形象。
//! 各面板之间不存句柄：要用别的面板或记录时由调用方显式传进来（`w.picker.open(.., &mut w.store, fx)`），
//! 面板要根做的事（收起抽屉、切换对话……）在这一段结束后拿着整个世界做：`fx.later(|w, fx| w.close_drawers(fx))`。
//!
//! - `chat/`：对话页：消息绘制、输入框、工具标记的执行、消息工具栏、对话记录抽屉
//! - `settings/`：设置抽屉与点进去的整页（页面自定义、液态玻璃、AI 工作台）
//! - `vn/`：视觉小说页面（帘幕、对白框、舞台上的人物）
//! - `widgets/`：共用的控件与动效（输入框、滑动亮条、滚动、入场、图标……）
//! - `debug/`：HUD 与渲染计数
//! - `world`：ChatRoot，整个应用的世界
//! - `chat_view/`：对话页 ChatView 本体

mod chat;
mod chat_view;
mod debug;
#[cfg(test)]
mod gold_test;
mod root;
#[cfg(test)]
mod root_test;
mod settings;
mod shell;
mod vn;
pub(crate) mod widgets;
mod world;
mod zoom;
pub(crate) use chat::calls::CallStrip;
pub(crate) use chat::md_render::SideScroll;
pub(crate) use chat::media_gen::GenSlot;
pub(crate) use chat::sources::SourcesCard;
pub(crate) use chat_view::*;
pub(crate) use settings::bg_light::DepthMap;
pub(crate) use world::*;

#[cfg(test)]
#[path = "view_test.rs"]
mod tests;
