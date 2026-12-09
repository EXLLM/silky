//! 回复正文的 Markdown：pulldown-cmark 拉取式解析（内部按 memchr / SIMD 扫描特殊字符，事件零拷贝借用原文），
//! 折叠成一棵很浅的块结构。每段可显示的文字是一片“叶子”（纯文本 + 行内样式区间），由 RiseText 逐字绘制，
//! 所以 Markdown 渲染与逐字入场动画是同一套：标题、段落、列表项、引用、代码块、表格单元格各是一片叶子。
//!
//! 流式输出时文本随时停在半截标记上：`**加粗` 还没等到收尾，`|` 表头还没等到分隔行，
//! 直接解析会先把 `**`、`|` 当普通字符显示出来，等收尾到达再消失、后面的字整段重播入场。
//! `stabilize` 在解析前把这些半截结构补齐（行内标记补上收尾）或暂时扣下（还在输入的块标记行、没成形的表格），
//! 让已显示的文字只增不改。定稿后按原文解析，与补齐的结果一致
//!
//! 思维链（`<think>…</think>`、`<thinking>…</thinking>`）在解析前先从原文切出来，里面的内容照常按 Markdown 解析，
//! 成为一块 Block::Think，留在原文里的位置（想一段、写一段、再想一段，各段思考显示在各自开始的地方）。它的叶子与正文同一套接力入场，流式输出时一样逐字出现
//!
//! - `build`：事件拼成块
//! - `model`：数据模型与查询
//! - `parser`：整段与增量解析
//! - `stabilize`：流式补齐
//! - `think`：思维链切分

mod build;
mod model;
mod parser;
mod stabilize;
mod think;

use build::*;
pub(crate) use model::*;
pub(crate) use parser::*;
#[cfg(test)]
pub(crate) use stabilize::*;
#[cfg(not(test))]
use stabilize::*;
pub(crate) use think::*;
#[cfg(test)]
#[path = "markdown_test.rs"]
mod tests;
