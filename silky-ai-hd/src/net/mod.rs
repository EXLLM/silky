//! 两种传输（QUIC/HTTP3、TCP/HTTP1.1）共享的网络层：目标与密钥、请求构造、明文策略、HTTP / SOCKS5 代理配置、
//! Happy Eyeballs 竞速、TCP/TLS 建连（配置缓存以复用 TLS 会话票据）、响应校验，以及带背压的 SSE 拉流循环。
//!
//! - `apikey`：API 密钥：持有期间保存在清零的缓冲里，Debug 输出脱敏，生成鉴权头。
//! - `config`：默认值与超时：端口、缓冲与窗口上限、默认接口路径，以及 `Timeouts`。
//! - `connect`：建连：TCP / TLS 握手，地址交错排序，Happy Eyeballs 竞速与记住上次成功的地址。
//! - `encode`：百分号编码、Base64，以及大小写不敏感的前缀匹配。
//! - `proxy`：HTTP / SOCKS5 代理配置、代理认证，以及 NO_PROXY 匹配。
//! - `response`：响应：发送超时与错误类型，响应体的读取与截断，状态与编码校验。
//! - `stream`：SSE 拉流循环（带背压与总时长限制），以及 `Transport` trait。
//! - `target`：请求目标 `NetTarget`：地址解析、请求头与路径构造，Unix 套接字地址，明文 HTTP 策略。
//! - `tls`：TLS：根证书、客户端配置（缓存以复用会话票据）、连接器与 SNI。

mod apikey;
mod config;
mod connect;
mod encode;
mod proxy;
mod response;
mod stream;
mod target;
mod tls;

pub use apikey::*;
pub use config::*;
pub use connect::*;
pub use encode::*;
pub use proxy::*;
pub use response::*;
pub use stream::*;
pub use target::*;
pub use tls::*;

#[cfg(test)]
#[path = "net_test.rs"]
mod tests;
