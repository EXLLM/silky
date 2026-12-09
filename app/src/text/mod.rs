//! 文字的内容模型：消息、输入框的编辑状态、回复的 Markdown 与公式，以及逐字浮现的文字元素。
//!
//! - `message`：一条消息（角色、正文、流式状态、排版缓存）
//! - `markdown`：回复正文的 Markdown 解析成浅的块结构（流式时只往后长，不改已显示的字）
//! - `math`：LaTeX 公式换成可读的 Unicode 文字
//! - `height_index`：消息列表的高度索引（长列表只排版看得见的消息）
//! - `flash`：复制、朗读的变色

pub(crate) mod flash;
pub(crate) mod height_index;
pub(crate) mod markdown;
pub(crate) mod math;
pub(crate) mod message;
pub(crate) mod regex_script;
