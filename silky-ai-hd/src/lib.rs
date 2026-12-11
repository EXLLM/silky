//! 流式聊天管道：网络线程（HTTP/3、HTTP/2 或 HTTP/1.1）→ 无锁 SPSC 字节环 → UI 线程。
//! 同一个网络线程与连接池还承接联网搜索（search.rs）、语音合成的边下边播（tts.rs）、生成图片与视频（media.rs）与 MCP 客户端（mcp.rs）。

pub mod app;
pub mod client;
pub mod dialect;
pub mod media;
pub mod mcp;
pub mod net;
pub mod pump;
pub mod search;
pub mod spsc;
pub mod sse;
pub mod term;
pub mod tts;
pub mod ui;

pub mod transport {
    pub mod h1;
    pub mod h2;
    pub mod h3;
}
