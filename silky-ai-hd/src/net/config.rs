//! 默认值与超时：端口、缓冲与窗口上限、默认接口路径，以及 `Timeouts`。

use std::env;
use std::time::Duration;

pub const DEFAULT_HOST: &str = "api.deepseek.com";
pub const DEFAULT_PORT: u16 = 443;
/// Happy Eyeballs (RFC 8305) 相邻两次尝试的启动间隔；前一次失败则立即启动下一次。
pub const HE_STAGGER: Duration = Duration::from_millis(250);
/// QUIC 的错峰间隔。TCP 连不上时通常立刻就知道（RST / ICMP 让 connect 立即失败），只有被静默丢包时才等满间隔；
/// QUIC 走 UDP，quinn 不采信 ICMP（可被伪造），任何失败都是静默的：排在前面的地址不提供 QUIC 时
/// （只在 IPv4 上监听却有 AAAA 记录、某个地址族的 UDP 被拦截），每次建连都要白等一整个间隔。
/// 取 RFC 8305 §5 建议的下限 100ms
pub const HE_STAGGER_QUIC: Duration = Duration::from_millis(100);
pub const MAX_ADDR_CANDIDATES: usize = 8;
pub const CLOSE_GRACE: Duration = Duration::from_millis(200);
pub const MAX_ERR_BODY: usize = 4096;
/// 响应头（解码后）上限。h3 默认是 VarInt::MAX，等于不设限。
pub const MAX_RESPONSE_HEADER_BYTES: u32 = 64 << 10;
/// QUIC 单流 / 整条连接的接收窗口
pub const STREAM_WINDOW: u32 = 4 << 20;
pub const CONN_WINDOW: u32 = 16 << 20;
pub const FEED_SLICE: usize = 16 * 1024;
pub const SHOW_REASONING: bool = true;
/// 默认 API 根路径：OpenAI 兼容服务的 `/v1`
pub const DEFAULT_BASE_PATH: &str = "/v1";
/// 非流式响应（如模型列表）读取上限
pub const MAX_PLAIN_BODY: usize = 8 << 20;
pub const USER_AGENT_VALUE: &str = concat!("stream_pipe/", env!("CARGO_PKG_VERSION"));
pub const PAYLOAD: &[u8] =
    br#"{"model":"deepseek-chat","messages":[{"role":"user","content":"Hi"}],"stream":true}"#;

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// DNS + 握手总时长。
    pub connect: Duration,
    pub per_addr: Duration,
    /// 发出请求到收到响应头。
    pub response_header: Duration,
    /// 两次收到数据之间的最长间隔。
    pub stream_idle: Duration,
    /// 请求发出到流结束的总时长。原实现只有空闲超时：上游每 29 秒推一个字节即可无限期占住连接。
    pub stream_total: Duration,
    pub err_body: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(6),
            per_addr: Duration::from_secs(3),
            response_header: Duration::from_secs(20),
            stream_idle: Duration::from_secs(30),
            stream_total: Duration::from_secs(10 * 60),
            err_body: Duration::from_secs(2),
        }
    }
}
