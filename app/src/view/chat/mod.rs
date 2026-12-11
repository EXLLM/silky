//! 对话页：消息列表的绘制（Markdown、头像、搜索来源、生成的图片视频）、输入框、
//! 执行回复里的工具标记、消息工具栏，以及左侧的对话记录抽屉。
//! ChatView 本身定义在 view/mod.rs，这里的文件多是它的 `impl` 与它用到的部件。

pub(super) mod attach_card;
pub(super) mod avatars;
pub(super) mod bar_drag;
pub(super) mod calls;
pub(super) mod diff_view;
pub(super) mod group;
pub(super) mod history_panel;
#[cfg(test)]
mod input_test;
pub(super) mod input_view;
pub(super) mod interrupt;
pub(super) mod load_front;
pub(super) mod md_motion;
pub(super) mod md_render;
pub(super) mod media_gen;
pub(super) mod msg_actions;
#[cfg(test)]
mod msg_test;
pub(super) mod page_slide;
pub(super) mod picker;
pub(super) mod profile;
pub(super) mod pull;
pub(super) mod quick_bar;
pub(super) mod render;
pub(super) mod slash;
pub(super) mod slash_menu;
pub(super) mod sources;
pub(super) mod swipe;
pub(super) mod turn;
