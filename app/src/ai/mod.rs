//! 与 AI 打交道的一层：请求怎么发、提示词怎么拼、回复里的标记怎么认。
//! 不碰界面，也不直接读写文件（设置与对话记录交给 data::store）。
//!
//! - `backend`：接入 silky-ai-hd（stream_pipe）：长驻网络线程、SPSC 字节环、模型列表、搜索、朗读、识别
//! - `prompt`：发给 AI 的 system 提示词按什么顺序拼起来（发请求与“提示词”页面的显示共用）
//! - `preset`：用了对话预设时，提示词与对话记录按预设的条目排成消息；技能的说明与全文
//! - `tools`：回复里的工具标记（分条发送、沉默、定时、调度人物……）的写法与流式切分
//! - `stage`：视觉小说里人物的外在表现：告诉 AI 有哪些形象、从回复里认出切换形象的标记
//! - `group`：群聊：每个成员的群聊说明、谁先开口、谁有新消息可回
//! - `judge`：群聊的感知裁判：每条消息在场的成员各感知到多少
//! - `notify`：回复写完时发一条系统通知
//! - `agent`：本地 agent：AI 在这台电脑上运行命令、读写文件（提示词与工具说明照搬 deepseek-harness）
//! - `diff`：本地 agent 写文件、改文件时前后两版的逐行对照（加了几行、删了几行，改动附近的几段）
//! - `native`：接口原生的工具调用：认服务商、工具的 JSON Schema、对话换成 Anthropic / Gemini / Responses 的写法
//! - `linux`：本地 agent 在手机上的 Linux 环境：下载、解压、配置，经 proot 运行（Android）
//! - `review`：本地 agent 的“AI 审核”模式：另一个模型决定放不放行
//! - `subagent`：子代理：从它的回复里认出工具调用
//! - `world`：世界树这次注入哪些节点：关键词、递归、分组、定时效果、预算
//! - `macros`：提示词里的宏（{{time}}、{{random}}、{{getvar}}……，对照 SillyTavern）
//! - `slash`：斜杠命令（STscript 常用的那部分）的拆法
//! - `web`：本地 agent 的 fetch、web_search：网页转文字、跟着跳转、按字符集解码

pub(crate) mod agent;
pub(crate) mod backend;
pub(crate) mod diff;
pub(crate) mod group;
pub(crate) mod judge;
pub(crate) mod linux;
pub(crate) mod macros;
pub(crate) mod native;
pub(crate) mod notify;
pub(crate) mod preset;
pub(crate) mod prompt;
pub(crate) mod review;
pub(crate) mod slash;
pub(crate) mod stage;
pub(crate) mod subagent;
pub(crate) mod tools;
pub(crate) mod web;
pub(crate) mod world;
