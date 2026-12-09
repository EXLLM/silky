//! 接入 silky-ai-hd（stream_pipe）后端：一个长驻网络线程承接所有请求，连接按目标复用。
//! UI 侧只做三件事：组装请求、在前台任务里消费 SPSC 字节环、把文本交给 ChatView。
//! 联网搜索、语音合成与 MCP 也走同一个网络线程与连接池（见 stream_pipe 的 search / tts / mcp）：
//! - 开了联网搜索时，先发搜索、同时预热聊天连接，两者的握手与等待重叠；搜索结果作为 system 消息放在对话最前面；
//! - 朗读走 pcm 边下边播（见 audio.rs），地址与 Key 留空时沿用聊天的；
//! - MCP 服务器按名字常驻在网络线程里，设置里显示握手结果与工具列表；连上的服务器的工具记在这里（mcp_tools），
//!   AI 在回复里写 MCP 标记时按它解析、调用（见 tools.rs 的 parse_mcp、view/chat/turn.rs）
//! - 聊天接口有四种写法（Chat Completions、Responses、Anthropic、Gemini，见 native.rs 与 stream_pipe 的 dialect.rs）：
//!   请求先按 Chat Completions 组好再换成目标写法；走原生调用时回复里的调用与原生记录以帧的形式夹在字节环里，在这里分出来
//!
//! - `context`：上下文的整理
//! - `models`：模型列表与组请求
//! - `reply`：回复
//! - `request`：请求与上下文消息
//! - `service`：后端本体
//! - `transport`：地址与协议

mod context;
mod models;
mod reply;
mod request;
mod service;
mod transport;

pub(crate) use context::*;
pub(crate) use request::*;
pub(crate) use service::*;
pub(crate) use transport::*;

#[cfg(test)]
#[path = "backend_test.rs"]
mod tests;
