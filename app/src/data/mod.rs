//! 落到磁盘上的东西：设置与对话记录的持久化，以及各种导入导出。
//! 这里的函数读写文件，耗时的都在后台线程里调用；界面只拿内存里的权威副本（Store）。
//!
//! - `settings`：设置文件的数据结构
//! - `store`：设置与对话记录：内存中的权威副本 + 后台单线程落盘，多实例时按三方合并；删掉的对话直接从磁盘移除
//! - `usage`：用量账本：每个对话、每个模型用了多少 token
//! - `backup`：整个数据的备份与还原（`.silkybak`）
//! - `regex_io`：SillyTavern 正则脚本的导入导出
//! - `attach`：附件复制进附件目录，发送前编码
//! - `outfile`：AI 输出的文件（`file:文件名` 代码块）的保存
//! - `prompt_io`：提示词的导入导出
//! - `preset_io`：SillyTavern 对话预设与技能（SKILL.md）的导入导出
//! - `card_import`：SillyTavern 角色卡（JSON、PNG）的导入
//! - `card_export`：角色卡导出成 SillyTavern 的卡（JSON、PNG）
//! - `chat_import`：给角色卡导入聊天记录
//! - `cast_import`：视觉小说人物形象（图片、动态模型）的导入

pub(crate) mod attach;
pub(crate) mod backup;
pub(crate) mod card_export;
pub(crate) mod card_import;
pub(crate) mod cast_import;
pub(crate) mod chat_import;
pub(crate) mod outfile;
pub(crate) mod preset_io;
pub(crate) mod prompt_io;
pub(crate) mod regex_io;
pub(crate) mod settings;
pub(crate) mod store;
pub(crate) mod usage;
