//! 视觉小说页面。打开时，背景（默认纯黑，可在设置里导入图片）像一面帘幕，在当前对话页上自上而下丝滑地铺下来：
//! 下缘走 ease-in-out 曲线，背后拖着一道柔和的投影；底下的对话页被它往下推开一点、渐渐变暗，像退到了幕后。
//! 背景图本身带一点视差：从略高的位置跟着帘幕落下，铺满时恰好就位。铺满后输入框往上拉伸成对白框，右上角的按钮淡入浮起。
//! 退出时倒放：先收起对白框，帘幕再自下而上卷回去。
//!
//! 主界面上下两块（消息区、输入框）各画一片帘幕，按同一套坐标拼成一整面；输入框画在帘幕之上，
//! 进入后换成深色半透明的样式，再往上拉伸变大，成为输入与输出共用的对白框（见 vn_box.rs）：
//! 显示对话里最新的一条消息，流式回复到达时跟着长；输入也在这同一处，一开始打字对白就让位给输入的文字。
//!
//! 背景图按显示框的设备像素尺寸裁剪缩放好再贴（见 backdrop.rs），由 Backdrop 实体统一管理：
//! 帘幕一份、设置里的预览一份，尺寸变了在后台重做，期间先用旧的
//!
//! - `bg`：背景：来源（Source）、背景的帧与切换、Backdrop 的加载与播放、视频、场景（Scenery）。
//! - `chat`：与聊天页的接线：ChatView 上的视觉小说入口，ChatRoot 上的按钮、设置抽屉与帘幕的收放。
//! - `line`：对白的数据：帘幕与入场的时间常数、一句对白 VnLine、去掉 Markdown 标记的纯文字。
//! - `scene`：一场戏的状态：Vn 本体、每帧的样子（VnFrame）与区域（VnArea）、等待图片的时限。
//! - `stage`：画面上的控件：Stage 与它的按钮、滚轮，以及按钮与滑块的样式。

pub(super) mod vn_box;
pub(super) mod vn_cast;

mod bg;
mod chat;
mod line;
mod scene;
mod stage;

pub(crate) use bg::*;
use chat::*;
pub(crate) use line::*;
pub(crate) use scene::*;
pub(crate) use stage::*;

#[cfg(test)]
#[path = "vn_test.rs"]
mod tests;
