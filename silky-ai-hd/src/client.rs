//! 面向 GUI 的长驻客户端：一个网络线程（current-thread Tokio + LocalSet）承接所有请求。
//!
//! 与命令行版本（每次请求起一个线程、新建一条连接）不同，这里：
//! - 连接按目标（主机、端口、是否 TLS、代理）复用：HTTP/1.1 连接在完整读完响应后放回空闲池（keep-alive），
//!   HTTP/2、HTTP/3 会话多路复用共享。后续请求省掉 TCP + TLS 或 QUIC 握手（首字延迟通常少 1~3 个 RTT）；
//! - 空闲连接按时淘汰（后台清理任务；HTTP/1.1 还遵循服务器的 `Keep-Alive: timeout`），取用前探测对端是否已关闭；
//! - 可在用户打字时预热连接（`prewarm`）。同一目标有连接即将可用时（预热、并发的 HTTP/2、HTTP/3 握手、
//!   上一条回复的连接正在回收），后来的请求等它完成后直接取用，而不是再并行握手一次；
//! - 默认走 HTTP/1.1（http 明文只允许本机/内网；可经 `NetTarget::proxy` 走 HTTP 或 SOCKS5 代理），
//!   `Wire::H2` 走 TLS + HTTP/2（同样可经代理），`Wire::H3` 走 QUIC；
//! - 复用连接上的请求只在“服务器确定没处理”时自动换新连接重发一次，避免聊天请求被重复计费；
//! - 收到 [DONE] 即结束流，读完剩余正文、回收连接在其后进行，不拖慢 UI；
//! - `ChatStream` 被释放即取消：即便正在等响应头或下一块数据，也会立即中止请求；
//! - UI 侧以 `ChatStream` 消费 SPSC 环：`arm()` 返回 true 时 `wait().await`，被生产端唤醒后再 `drain()`。
//!   唤醒基于 `tokio::sync::Notify`，与执行器无关，可直接在 silky_flat 的前台任务里 await。

use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    io,
    rc::{Rc, Weak},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail};
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use serde_json::{Map, Value};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::{
    mcp::{HttpFn, McpInfo, McpSession, McpSpec},
    net::{self, ApiKey, CLOSE_GRACE, ConnKey, NetTarget, ResponseBody, SendError},
    search::{self, SearchHit, SearchProvider},
    spsc::{BytesConsumer, BytesProducer, byte_spsc_channel},
    transport::{
        h1::{self, H1Body, H1Conn},
        h2::{self, H2Body, H2Session},
        h3::{self, H3Body, H3Session},
    },
    ui::append_bytes,
};

const RT_SHUTDOWN_GRACE: Duration = Duration::from_millis(200);
/// 空闲超过该时长的 HTTP/1.1 连接不再复用：NAT/负载均衡常在 60s 左右静默丢弃空闲 TCP，
/// 在这种连接上发请求只能等到响应头超时
const H1_IDLE_MAX: Duration = Duration::from_secs(50);
/// 服务器以 `Keep-Alive: timeout=N` 声明的空闲超时再扣掉的余量：我们读完正文才开始计时，比服务器晚，
/// 请求在路上也要时间，贴着超时复用正好撞上服务器关闭连接
const KEEP_ALIVE_MARGIN: Duration = Duration::from_secs(1);
/// HTTP/3 会话靠 QUIC keep-alive 保活，可以留得更久；但不无限期发 PING（移动网络耗电）
const H3_IDLE_MAX: Duration = Duration::from_secs(120);
/// HTTP/2 会话不发 PING 保活，与 HTTP/1.1 一样受 NAT/负载均衡的空闲回收限制
const H2_IDLE_MAX: Duration = H1_IDLE_MAX;
/// 仍有请求在用的 HTTP/2、HTTP/3 会话不算空闲，清理任务隔这么久再来看
const BUSY_RECHECK: Duration = Duration::from_secs(30);
/// 每个目标最多保留的空闲 HTTP/1.1 连接数
const H1_IDLE_PER_KEY: usize = 4;
/// [DONE] 之后为等到 HTTP/2、HTTP/3 流结束标记最多再读的字节数；超过说明流远未结束，直接取消
const MAX_STREAM_DRAIN: usize = 64 << 10;

/// 传输选择
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Wire {
    /// TCP + HTTP/1.1（https 走 TLS 1.2/1.3；keep-alive 复用；支持 HTTP 代理）
    #[default]
    H1,
    /// TCP + TLS + HTTP/2（只支持 https；会话多路复用；支持代理）
    H2,
    /// QUIC + HTTP/3（会话复用；不经代理，UDP 被拦截的网络无法使用）
    H3,
}

impl Wire {
    /// 能否经 `NetTarget::proxy` 连接。HTTP/3 走 UDP，代理配置对它无效
    pub const fn supports_proxy(self) -> bool {
        !matches!(self, Self::H3)
    }

    /// 能否用于明文 http 地址：HTTP/2（h2c）与 HTTP/3 都只支持 TLS
    pub const fn supports_cleartext(self) -> bool {
        matches!(self, Self::H1)
    }
}

pub struct ChatJob {
    pub target: NetTarget,
    pub key: ApiKey,
    pub body: Bytes,
    pub wire: Wire,
}

/// 一次普通 HTTP 请求（搜索、语音合成、MCP）：经连接池发出，与聊天共用连接
pub struct HttpJob {
    pub target: NetTarget,
    pub wire: Wire,
    pub method: Method,
    /// 路径与查询串，以 `/` 开头
    pub path: String,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Option<Bytes>,
    /// 整个请求（含读完响应体）的时限
    pub timeout: Duration,
    /// 响应体最多读这么多字节（一般的请求用 `net::MAX_PLAIN_BODY`，下载生成的视频要大得多）
    pub max_body: usize,
}

/// 完整读回的响应（不论状态码，由调用方判断）
pub struct HttpReply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub elapsed: Duration,
}

/// `/models` 中的一项。各家字段名不统一，能识别的都收进来，缺失为 None
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub context_length: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// 服务端声明支持的请求参数（如 OpenRouter 的 `supported_parameters`）；空表示未知
    pub supported_parameters: Vec<String>,
    /// 服务端给出的默认参数值（如 OpenRouter 的 `default_parameters`）
    pub default_parameters: Vec<(String, f64)>,
}

enum Cmd {
    Chat(ChatJob, BytesProducer),
    Models {
        target: NetTarget,
        key: ApiKey,
        wire: Wire,
        reply: oneshot::Sender<anyhow::Result<Vec<ModelInfo>>>,
    },
    Prewarm(NetTarget, Wire),
    Http(HttpJob, oneshot::Sender<anyhow::Result<HttpReply>>),
    Search {
        job: HttpJob,
        provider: SearchProvider,
        count: usize,
        reply: oneshot::Sender<anyhow::Result<(Vec<SearchHit>, Duration)>>,
    },
    /// 响应体原样写进 SPSC 字节环（语音合成边下边播）；响应头先经 head 送回
    Stream(HttpJob, BytesProducer, oneshot::Sender<anyhow::Result<(StatusCode, HeaderMap)>>),
    McpConnect {
        name: String,
        spec: McpSpec,
        wire: Wire,
        /// 已有同样配置的会话也重新连接（设置里的“重新连接”）
        force: bool,
        reply: oneshot::Sender<anyhow::Result<McpInfo>>,
    },
    McpCall {
        name: String,
        tool: String,
        args: Value,
        reply: oneshot::Sender<anyhow::Result<String>>,
    },
    McpClose(String),
}

/// 网络线程已退出时，给命令的回复端补一个错误
fn fail_cmd(cmd: Cmd, msg: &str) {
    match cmd {
        Cmd::Chat(_, mut prod) => prod.finish_with_error(msg.to_owned()),
        Cmd::Models { reply, .. } => {
            let _ = reply.send(Err(anyhow!(msg.to_owned())));
        }
        Cmd::Http(_, reply) => {
            let _ = reply.send(Err(anyhow!(msg.to_owned())));
        }
        Cmd::Search { reply, .. } => {
            let _ = reply.send(Err(anyhow!(msg.to_owned())));
        }
        Cmd::Stream(_, mut prod, head) => {
            let _ = head.send(Err(anyhow!(msg.to_owned())));
            prod.finish_with_error(msg.to_owned());
        }
        Cmd::McpConnect { reply, .. } => {
            let _ = reply.send(Err(anyhow!(msg.to_owned())));
        }
        Cmd::McpCall { reply, .. } => {
            let _ = reply.send(Err(anyhow!(msg.to_owned())));
        }
        Cmd::Prewarm(..) | Cmd::McpClose(_) => {}
    }
}

pub struct NetClient {
    tx: mpsc::UnboundedSender<Cmd>,
}

impl NetClient {
    /// 启动网络线程。线程随最后一个 `NetClient` 释放（命令通道关闭）而退出
    pub fn spawn() -> io::Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        thread::Builder::new()
            .name("silky_net".into())
            .spawn(move || run_thread(rx))?;
        Ok(Self { tx })
    }

    /// 发起流式聊天。返回的 `ChatStream` 被释放即取消
    pub fn stream_chat(&self, job: ChatJob) -> ChatStream {
        let signal = Arc::new(Notify::new());
        let wake = signal.clone();
        let (prod, cons) = byte_spsc_channel(move || wake.notify_one());
        if let Err(mpsc::error::SendError(Cmd::Chat(_, mut prod))) = self.tx.send(Cmd::Chat(job, prod)) {
            prod.finish_with_error("网络线程已退出");
        }
        ChatStream { cons: Some(cons), signal, pending: [0; 4], pending_len: 0 }
    }

    /// 经 HTTP/1.1 拉取模型列表。返回的接收端可在任意执行器上 await
    pub fn list_models(
        &self,
        target: NetTarget,
        key: ApiKey,
    ) -> oneshot::Receiver<anyhow::Result<Vec<ModelInfo>>> {
        self.list_models_via(target, key, Wire::H1)
    }

    /// 经指定传输拉取模型列表：与随后的聊天请求共用同一条 HTTP/2、HTTP/3 会话，顺带完成预热
    pub fn list_models_via(
        &self,
        target: NetTarget,
        key: ApiKey,
        wire: Wire,
    ) -> oneshot::Receiver<anyhow::Result<Vec<ModelInfo>>> {
        let (reply, rx) = oneshot::channel();
        if let Err(mpsc::error::SendError(Cmd::Models { reply, .. })) =
            self.tx.send(Cmd::Models { target, key, wire, reply })
        {
            let _ = reply.send(Err(anyhow!("网络线程已退出")));
        }
        rx
    }

    /// 提前建好连接放进连接池（已有可用连接或正在预热时什么也不做）
    pub fn prewarm(&self, target: NetTarget, wire: Wire) {
        let _ = self.tx.send(Cmd::Prewarm(target, wire));
    }

    fn send(&self, cmd: Cmd) {
        if let Err(mpsc::error::SendError(cmd)) = self.tx.send(cmd) {
            fail_cmd(cmd, "网络线程已退出");
        }
    }

    /// 普通 HTTP 请求，完整读回响应体
    pub fn http(&self, job: HttpJob) -> oneshot::Receiver<anyhow::Result<HttpReply>> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Http(job, reply));
        rx
    }

    /// 联网搜索：在网络线程里解析结果，返回 (结果, 耗时)
    pub fn search(
        &self,
        job: HttpJob,
        provider: SearchProvider,
        count: usize,
    ) -> oneshot::Receiver<anyhow::Result<(Vec<SearchHit>, Duration)>> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Search { job, provider, count, reply });
        rx
    }

    /// 响应体原样推进 SPSC 字节环。消费端不需要唤醒（音频回调按节拍主动来取），释放消费端即取消请求。
    /// 返回 (响应头, 消费端)；非 2xx 时响应头那一端收到错误
    pub fn stream_body(
        &self,
        job: HttpJob,
    ) -> (oneshot::Receiver<anyhow::Result<(StatusCode, HeaderMap)>>, BytesConsumer) {
        let (prod, cons) = byte_spsc_channel(|| {});
        let (head, rx) = oneshot::channel();
        self.send(Cmd::Stream(job, prod, head));
        (rx, cons)
    }

    /// 连接（或复用）一台 MCP 服务器，返回握手信息与工具列表
    pub fn mcp_connect(&self, name: String, spec: McpSpec, wire: Wire, force: bool) -> oneshot::Receiver<anyhow::Result<McpInfo>> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::McpConnect { name, spec, wire, force, reply });
        rx
    }

    /// 调用已连接的 MCP 服务器上的工具，返回文字结果
    pub fn mcp_call(&self, name: String, tool: String, args: Value) -> oneshot::Receiver<anyhow::Result<String>> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::McpCall { name, tool, args, reply });
        rx
    }

    /// 断开并释放一台 MCP 服务器（stdio 服务器的进程随之结束）
    pub fn mcp_close(&self, name: String) {
        let _ = self.tx.send(Cmd::McpClose(name));
    }
}

/// 一次流式回复的 UI 侧句柄
pub struct ChatStream {
    cons: Option<BytesConsumer>,
    signal: Arc<Notify>,
    pending: [u8; 4],
    pending_len: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StreamState {
    Open,
    /// 流已结束；Some 为错误信息
    Finished(Option<String>),
}

impl ChatStream {
    /// 把已到达的字节按 UTF-8 校验后追加到 `out`（跨块的半个字符留到下次）
    pub fn drain(&mut self, out: &mut String) -> StreamState {
        let Some(cons) = self.cons.as_mut() else {
            return StreamState::Finished(None);
        };
        cons.disarm_wake();
        let (pending, pending_len) = (&mut self.pending, &mut self.pending_len);
        let fin = cons.with_readable(|a, b, fin| {
            append_bytes(out, pending, pending_len, a);
            append_bytes(out, pending, pending_len, b);
            (a.len() + b.len(), fin)
        });
        if !fin {
            return StreamState::Open;
        }
        if self.pending_len != 0 {
            self.pending_len = 0;
            out.push('\u{FFFD}');
        }
        let err = cons.take_error().map(str::to_owned);
        self.cons = None;
        StreamState::Finished(err)
    }

    /// 准备休眠：返回 true 表示当前无数据，调用方应 `wait().await`；false 表示应立刻再 drain
    pub fn arm(&mut self) -> bool {
        self.cons.as_mut().is_some_and(BytesConsumer::arm_wake)
    }

    /// 等待生产端写入新数据或结束
    pub async fn wait(&self) {
        self.signal.notified().await;
    }
}

/// 组装 OpenAI 兼容的流式聊天请求体。`extra` 中的参数并入顶层（temperature、max_tokens 等），
/// 但不能覆盖 `model` / `messages` / `stream`：原实现后插入 `extra`，一个名为 `messages` 的参数就会把整段对话替换掉
pub fn chat_body<'a>(
    model: &str,
    messages: impl IntoIterator<Item = (&'a str, &'a str)>,
    extra: &Map<String, Value>,
) -> Bytes {
    chat_body_with(model, messages, extra, true)
}

/// 同 `chat_body`，stream 为假时请求一次性返回整段回复（`SsePump` 认得这种响应）
pub fn chat_body_with<'a>(
    model: &str,
    messages: impl IntoIterator<Item = (&'a str, &'a str)>,
    extra: &Map<String, Value>,
    stream: bool,
) -> Bytes {
    let mut m = Map::with_capacity(extra.len() + 3);
    for (k, v) in extra {
        m.insert(k.clone(), v.clone());
    }
    m.insert("model".into(), Value::String(model.to_owned()));
    let msgs = messages
        .into_iter()
        .map(|(role, content)| {
            let mut o = Map::with_capacity(2);
            o.insert("role".into(), Value::String(role.to_owned()));
            o.insert("content".into(), Value::String(content.to_owned()));
            Value::Object(o)
        })
        .collect();
    m.insert("messages".into(), Value::Array(msgs));
    m.insert("stream".into(), Value::Bool(stream));
    Bytes::from(serde_json::to_vec(&Value::Object(m)).expect("JSON 序列化不会失败"))
}


/// 同 `chat_body_with`，messages 已经是组好的 JSON：内容含图片、音频等多段时用它
pub fn chat_body_values(model: &str, messages: Vec<Value>, extra: &Map<String, Value>, stream: bool) -> Bytes {
    let mut m = Map::with_capacity(extra.len() + 3);
    for (k, v) in extra {
        m.insert(k.clone(), v.clone());
    }
    m.insert("model".into(), Value::String(model.to_owned()));
    m.insert("messages".into(), Value::Array(messages));
    m.insert("stream".into(), Value::Bool(stream));
    Bytes::from(serde_json::to_vec(&Value::Object(m)).expect("JSON 序列化不会失败"))
}

/// 可多路复用、由多个请求共享的会话（HTTP/2、HTTP/3）
trait Mux {
    /// 连接驱动任务已退出，不能再发新请求
    fn is_closed(&self) -> bool;
}

impl Mux for H2Session {
    fn is_closed(&self) -> bool {
        H2Session::is_closed(self)
    }
}

impl Mux for H3Session {
    fn is_closed(&self) -> bool {
        H3Session::is_closed(self)
    }
}

struct MuxEntry<S> {
    session: Rc<S>,
    last_used: Instant,
}

/// 每个目标至多一条共享会话
struct MuxPool<S> {
    map: HashMap<ConnKey, MuxEntry<S>>,
    idle_max: Duration,
}

impl<S: Mux> MuxPool<S> {
    fn new(idle_max: Duration) -> Self {
        Self { map: HashMap::new(), idle_max }
    }

    fn get(&mut self, k: &ConnKey) -> Option<Rc<S>> {
        let e = self.map.get_mut(k)?;
        // 仍有请求在用（强引用 > 1）的会话不算空闲
        let idle = Rc::strong_count(&e.session) == 1 && e.last_used.elapsed() > self.idle_max;
        if e.session.is_closed() || idle {
            self.map.remove(k);
            return None;
        }
        e.last_used = Instant::now();
        Some(e.session.clone())
    }

    /// 已有可用会话时保留旧的（例如预热与首个请求并发建连），返回是否放入
    fn put(&mut self, k: ConnKey, s: Rc<S>) -> bool {
        if self.map.get(&k).is_some_and(|e| !e.session.is_closed()) {
            return false;
        }
        self.map.insert(k, MuxEntry { session: s, last_used: Instant::now() });
        true
    }

    fn touch(&mut self, k: &ConnKey) {
        if let Some(e) = self.map.get_mut(k) {
            e.last_used = Instant::now();
        }
    }

    /// 只移除同一个会话：期间可能已有新会话替换了它
    fn evict(&mut self, k: &ConnKey, s: &Rc<S>) {
        if self.map.get(k).is_some_and(|e| Rc::ptr_eq(&e.session, s)) {
            self.map.remove(k);
        }
    }

    fn sweep(&mut self, now: Instant, due: &mut impl FnMut(Instant)) {
        let idle_max = self.idle_max;
        self.map.retain(|_, e| {
            if e.session.is_closed() {
                return false;
            }
            if Rc::strong_count(&e.session) > 1 {
                due(now + BUSY_RECHECK);
                return true;
            }
            let expiry = e.last_used + idle_max;
            if expiry <= now {
                return false;
            }
            due(expiry);
            true
        });
    }
}

/// 空闲 HTTP/1.1 连接最多保留多久：服务器声明了 keep-alive 超时就以它（扣掉余量）为准
fn h1_idle_limit(c: &H1Conn) -> Duration {
    c.keep_alive_timeout()
        .map_or(H1_IDLE_MAX, |t| t.saturating_sub(KEEP_ALIVE_MARGIN).min(H1_IDLE_MAX))
}

struct Pool {
    h3: MuxPool<H3Session>,
    h2: MuxPool<H2Session>,
    /// 空闲的 HTTP/1.1 连接（后进先出：最近用过的最可能仍然存活）
    h1: HashMap<ConnKey, Vec<(H1Conn, Instant)>>,
    /// 即将可用的连接：正在建立（预热，或 HTTP/3 请求自己发起的握手）或正在回收（读完上一条响应的剩余正文），
    /// 完成时通知等待者。同时防止用户连续打字时发起一串并发预热
    pending: HashMap<(ConnKey, Wire), Rc<Notify>>,
    /// 有连接入池时唤醒清理任务，让它按新的到期时间重新安排
    sweep: Rc<Notify>,
}

impl Default for Pool {
    fn default() -> Self {
        Self {
            h3: MuxPool::new(H3_IDLE_MAX),
            h2: MuxPool::new(H2_IDLE_MAX),
            h1: HashMap::new(),
            pending: HashMap::new(),
            sweep: Rc::default(),
        }
    }
}

impl Pool {
    fn put_h3(&mut self, k: ConnKey, s: Rc<H3Session>) {
        if self.h3.put(k, s) {
            self.sweep.notify_one();
        }
    }

    fn put_h2(&mut self, k: ConnKey, s: Rc<H2Session>) {
        if self.h2.put(k, s) {
            self.sweep.notify_one();
        }
    }

    /// 取一条仍然可用的空闲连接；超时的、探测出对端已关闭的直接丢弃
    fn take_h1(&mut self, k: &ConnKey) -> Option<H1Conn> {
        let idle = self.h1.get_mut(k)?;
        let mut found = None;
        while let Some((mut c, since)) = idle.pop() {
            if since.elapsed() <= h1_idle_limit(&c) && c.is_reusable() {
                found = Some(c);
                break;
            }
        }
        if idle.is_empty() {
            self.h1.remove(k);
        }
        found
    }

    fn put_h1(&mut self, k: ConnKey, c: H1Conn) {
        // 服务器只给 1s 左右的 keep-alive：来不及复用，留着只会撞上关闭竞态
        if h1_idle_limit(&c).is_zero() {
            return;
        }
        let idle = self.h1.entry(k).or_default();
        if idle.len() >= H1_IDLE_PER_KEY {
            idle.remove(0);
        }
        idle.push((c, Instant::now()));
        self.sweep.notify_one();
    }

    fn take(&mut self, k: &ConnKey, wire: Wire) -> Option<Lease> {
        match wire {
            Wire::H3 => self.h3.get(k).map(Lease::H3),
            Wire::H2 => self.h2.get(k).map(Lease::H2),
            Wire::H1 => self.take_h1(k).map(Lease::H1),
        }
    }

    fn has_usable(&mut self, k: &ConnKey, wire: Wire) -> bool {
        match wire {
            Wire::H3 => self.h3.get(k).is_some(),
            Wire::H2 => self.h2.get(k).is_some(),
            Wire::H1 => self
                .h1
                .get(k)
                .is_some_and(|idle| idle.iter().any(|(c, since)| since.elapsed() <= h1_idle_limit(c))),
        }
    }

    /// 关闭空闲过久的连接，返回下一次需要检查的时间（池空时为 None）。
    /// 原实现只在下一次取用同一目标时才检查：没人再用的 HTTP/3 会话会一直每 10s 发一次 keep-alive PING，
    /// 空闲 TCP 连接也一直占着两端的资源
    fn sweep(&mut self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut due = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        self.h3.sweep(now, &mut due);
        self.h2.sweep(now, &mut due);
        self.h1.retain(|_, idle| {
            idle.retain(|(c, since)| {
                let expiry = *since + h1_idle_limit(c);
                if expiry <= now {
                    return false;
                }
                due(expiry);
                true
            });
            !idle.is_empty()
        });
        next
    }
}

type SharedPool = Rc<RefCell<Pool>>;

/// 一台已连接的 MCP 服务器：(配置, 会话, 握手信息)
type McpEntry = (McpSpec, Rc<McpSession>, McpInfo);

/// 后台清理任务：睡到最早的到期时间（池空时一直睡），被新入池的连接唤醒后重新安排。
/// 只持有弱引用：命令循环结束时连接池（及其中的连接）照常在运行时内释放
async fn sweeper(pool: Weak<RefCell<Pool>>) {
    let Some(kick) = pool.upgrade().map(|p| p.borrow().sweep.clone()) else {
        return;
    };
    loop {
        let Some(next) = pool.upgrade().map(|p| p.borrow_mut().sweep(Instant::now())) else {
            return;
        };
        // notify_one 在无人等待时会留下许可：清理期间入池的连接不会被漏掉
        let kicked = kick.notified();
        match next {
            Some(at) => {
                let _ = tokio::time::timeout_at(at.into(), kicked).await;
            }
            None => kicked.await,
        }
    }
}

/// 一次登记在案的建连或回收。释放时（成功、失败或被取消）注销并唤醒等待者；
/// 成功时须先把连接放进池里再释放，等待者醒来才取得到
struct Pending {
    pool: SharedPool,
    key: (ConnKey, Wire),
    done: Rc<Notify>,
}

impl Pending {
    /// 同一目标已有登记时返回 None
    fn begin(pool: &SharedPool, key: (ConnKey, Wire)) -> Option<Self> {
        let done = Rc::new(Notify::new());
        match pool.borrow_mut().pending.entry(key.clone()) {
            Entry::Occupied(_) => return None,
            Entry::Vacant(v) => {
                v.insert(done.clone());
            }
        }
        Some(Self { pool: pool.clone(), key, done })
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        // 没有任何代码跨 await 持有连接池的借用，这里总能借到；万一借不到也不能在 Drop 里 panic
        let removed = self.pool.try_borrow_mut().map(|mut p| p.pending.remove(&self.key));
        debug_assert!(removed.is_ok(), "释放建连登记时连接池正被借用");
        self.done.notify_waiters();
    }
}

fn run_thread(mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            // 没有运行时就无法服务任何请求：逐个以错误结束
            let msg = format!("Tokio Runtime 初始化失败: {e}");
            while let Some(cmd) = rx.blocking_recv() {
                fail_cmd(cmd, &msg);
            }
            return;
        }
    };
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        let pool: SharedPool = Rc::default();
        tokio::task::spawn_local(sweeper(Rc::downgrade(&pool)));
        // MCP 会话按名字登记：(配置, 会话, 握手信息)。释放会话即断开（stdio 服务器的进程随之结束）
        let mcp: Rc<RefCell<HashMap<String, McpEntry>>> = Rc::default();
        // 进行中的连接（按名字）。断开、或同名的新连接到来时中止它：半路的会话随之释放，不再登记进 mcp。
        // 原实现照样登记，设置里在“连接中…”时删掉的 stdio 服务器，进程会一直留到程序退出
        let connecting: Rc<RefCell<HashMap<String, tokio::task::AbortHandle>>> = Rc::default();
        let http_fn: HttpFn = {
            let pool = pool.clone();
            Rc::new(move |job: HttpJob| {
                let pool = pool.clone();
                Box::pin(async move { run_http(&pool, &job).await })
            })
        };
        while let Some(cmd) = rx.recv().await {
            let pool = pool.clone();
            match cmd {
                Cmd::Chat(job, mut prod) => {
                    tokio::task::spawn_local(async move {
                        let watch = prod.watch_consumer();
                        // UI 放弃回复时立即丢弃请求 future：TCP 连接随之关闭 / QUIC 流以 H3_REQUEST_CANCELLED 终止
                        let r = tokio::select! {
                            r = run_chat(&pool, &job, &mut prod) => r,
                            () = watch.gone() => Ok(None),
                        };
                        match r {
                            Ok(rest) => {
                                prod.finish();
                                // 流已结束、UI 多半随即释放 ChatStream：回收连接放在取消竞速之外，
                                // 否则 UI 一释放，读完剩余正文就被打断，连接无法回到池里
                                if let Some(body) = rest {
                                    recycle(&pool, &job.target, body).await;
                                }
                            }
                            Err(e) => prod.finish_with_error(format!("{e:#}")),
                        }
                    });
                }
                Cmd::Models { target, key, wire, reply } => {
                    tokio::task::spawn_local(async move {
                        let t = target.timeouts;
                        let r = tokio::time::timeout(t.connect + t.response_header + t.stream_idle, async {
                            let body = get(&pool, &target, &key, wire, &target.models_path()).await?;
                            parse_models(&body)
                        })
                        .await
                        .unwrap_or_else(|_| Err(anyhow!("获取模型列表超时")));
                        let _ = reply.send(r);
                    });
                }
                Cmd::Prewarm(target, wire) => {
                    tokio::task::spawn_local(prewarm(pool, target, wire));
                }
                Cmd::Http(job, reply) => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(run_http(&pool, &job).await);
                    });
                }
                Cmd::Search { job, provider, count, reply } => {
                    tokio::task::spawn_local(async move {
                        let r = run_http(&pool, &job).await.and_then(|rep| {
                            if !rep.status.is_success() {
                                let preview = String::from_utf8_lossy(&rep.body[..rep.body.len().min(300)]).trim().to_owned();
                                bail!("HTTP {}：{preview}", rep.status);
                            }
                            Ok((search::parse_hits(provider, &rep.body, count)?, rep.elapsed))
                        });
                        let _ = reply.send(r);
                    });
                }
                Cmd::Stream(job, mut prod, head) => {
                    tokio::task::spawn_local(async move {
                        let watch = prod.watch_consumer();
                        let mut head = Some(head);
                        let limit = job.timeout;
                        let r = tokio::select! {
                            r = tokio::time::timeout(limit, run_stream(&pool, &job, &mut prod, &mut head)) => {
                                r.unwrap_or_else(|_| Err(anyhow!("下载超时（{limit:?}）")))
                            }
                            () = watch.gone() => Ok(None),
                        };
                        match r {
                            Ok(rest) => {
                                prod.finish();
                                if let Some(body) = rest {
                                    recycle(&pool, &job.target, body).await;
                                }
                            }
                            Err(e) => {
                                let msg = format!("{e:#}");
                                if let Some(h) = head.take() {
                                    let _ = h.send(Err(anyhow!(msg.clone())));
                                }
                                prod.finish_with_error(msg);
                            }
                        }
                    });
                }
                Cmd::McpConnect { name, spec, wire, force, reply } => {
                    if !force {
                        let cached = mcp.borrow().get(&name).filter(|e| e.0 == spec && e.1.alive()).map(|e| e.2.clone());
                        if let Some(info) = cached {
                            let _ = reply.send(Ok(info));
                            continue;
                        }
                    }
                    // 先放下旧会话（结束旧进程）与同名的进行中连接，再按新配置连接
                    mcp.borrow_mut().remove(&name);
                    if let Some(old) = connecting.borrow_mut().remove(&name) {
                        old.abort();
                    }
                    let (mcp, conns, http_fn, key) = (mcp.clone(), connecting.clone(), http_fn.clone(), name.clone());
                    let task = tokio::task::spawn_local(async move {
                        let r = McpSession::connect(&spec, wire, http_fn).await;
                        // 走到这里说明没被中止，登记的仍是本任务
                        conns.borrow_mut().remove(&name);
                        match r {
                            Ok((s, info)) => {
                                mcp.borrow_mut().insert(name, (spec, Rc::new(s), info.clone()));
                                let _ = reply.send(Ok(info));
                            }
                            Err(e) => {
                                let _ = reply.send(Err(e));
                            }
                        }
                    });
                    // LocalSet 上新任务要等本轮命令处理完才会运行：先登记再运行，不会漏掉
                    connecting.borrow_mut().insert(key, task.abort_handle());
                }
                Cmd::McpCall { name, tool, args, reply } => {
                    let session = mcp.borrow().get(&name).map(|e| e.1.clone());
                    tokio::task::spawn_local(async move {
                        let r = match session {
                            Some(s) => s.call_tool(&tool, args).await,
                            None => Err(anyhow!("MCP 服务器 {name} 未连接")),
                        };
                        let _ = reply.send(r);
                    });
                }
                Cmd::McpClose(name) => {
                    if let Some(c) = connecting.borrow_mut().remove(&name) {
                        c.abort();
                    }
                    mcp.borrow_mut().remove(&name);
                }
            }
        }
    });
    rt.shutdown_timeout(RT_SHUTDOWN_GRACE);
}

async fn prewarm(pool: SharedPool, target: NetTarget, wire: Wire) {
    let key = target.conn_key();
    if pool.borrow_mut().has_usable(&key, wire) {
        return;
    }
    let Some(pending) = Pending::begin(&pool, (key.clone(), wire)) else {
        return;
    };
    let r = tokio::time::timeout(target.timeouts.connect, connect(&target, wire)).await;
    match r {
        Ok(Ok(Lease::H3(s))) => pool.borrow_mut().put_h3(key, s),
        Ok(Ok(Lease::H2(s))) => pool.borrow_mut().put_h2(key, s),
        Ok(Ok(Lease::H1(c))) => pool.borrow_mut().put_h1(key, c),
        _ => {}
    }
    // 先入池再唤醒等待者
    drop(pending);
}

/// 一次请求借用的连接
enum Lease {
    /// 与连接池共享的 HTTP/3 会话
    H3(Rc<H3Session>),
    /// 与连接池共享的 HTTP/2 会话
    H2(Rc<H2Session>),
    /// 独占的 HTTP/1.1 连接，用完且可复用时归还
    H1(H1Conn),
}

async fn connect(target: &NetTarget, wire: Wire) -> anyhow::Result<Lease> {
    Ok(match wire {
        Wire::H1 => Lease::H1(h1::connect(target).await?),
        Wire::H2 => Lease::H2(Rc::new(h2::connect(target).await?)),
        Wire::H3 => Lease::H3(Rc::new(h3::connect(target).await?)),
    })
}

/// 取一条连接：先查连接池（`pooled`），否则新建。返回 (连接, 是否复用)
async fn lease(
    pool: &SharedPool,
    target: &NetTarget,
    wire: Wire,
    pooled: bool,
) -> anyhow::Result<(Lease, bool)> {
    let key = target.conn_key();
    let t = target.timeouts.connect;
    if pooled {
        if let Some(l) = pool.borrow_mut().take(&key, wire) {
            return Ok((l, true));
        }
        // 同一目标有连接即将可用（用户打字时的预热、并发的 HTTP/2、HTTP/3 握手、上一条回复的连接正在回收）：
        // 等它完成后直接取用，而不是再并行握手一次。原实现在预热完成前点发送，会白白多做一次握手，
        // 首字也不会更快。等待者在借用池的同一时刻创建，之后才可能被通知，不会错过唤醒
        let inflight = pool.borrow().pending.get(&(key.clone(), wire)).cloned();
        if let Some(done) = inflight {
            let _ = tokio::time::timeout(t, done.notified()).await;
            if let Some(l) = pool.borrow_mut().take(&key, wire) {
                return Ok((l, true));
            }
        }
    }
    // HTTP/2、HTTP/3 会话可多路复用：登记本次握手，让并发请求等着共享它；HTTP/1.1 连接独占，无需登记
    let pending = match wire {
        Wire::H2 | Wire::H3 => Pending::begin(pool, (key.clone(), wire)),
        Wire::H1 => None,
    };
    let fresh = tokio::time::timeout(t, connect(target, wire))
        .await
        .map_err(|_| anyhow!("连接超时（{t:?}）"))??;
    match &fresh {
        Lease::H3(s) => pool.borrow_mut().put_h3(key, s.clone()),
        Lease::H2(s) => pool.borrow_mut().put_h2(key, s.clone()),
        Lease::H1(_) => {}
    }
    drop(pending);
    Ok((fresh, false))
}

enum AnyBody {
    H3 {
        /// h3 的流对象较大（约 0.4KB），装箱让 H1 路径不必为它付出空间
        body: Box<H3Body>,
        /// 流所在的会话。必须随响应体一起持有：会话若因并发建连没能入池（池里已有另一条），
        /// 这就是它唯一的强引用，原实现在拿到响应头后即释放，连接随之关闭，流以
        /// “Connection closed by client” 中断。字段按声明顺序释放：先结束流，再视情况关闭会话
        session: Rc<H3Session>,
    },
    /// 同上：响应体先于会话释放
    H2 {
        body: H2Body,
        session: Rc<H2Session>,
    },
    H1(H1Body),
}

impl ResponseBody for AnyBody {
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Bytes>> {
        match self {
            Self::H3 { body, .. } => body.next_chunk().await,
            Self::H2 { body, .. } => body.next_chunk().await,
            Self::H1(b) => b.next_chunk().await,
        }
    }
}

/// 发出请求并拿到响应头。复用的连接若在服务器处理请求之前就已失效，换一条新连接重发一次
async fn exchange(
    pool: &SharedPool,
    target: &NetTarget,
    wire: Wire,
    make_req: impl Fn() -> anyhow::Result<Request<()>>,
    body: Option<&Bytes>,
) -> anyhow::Result<(StatusCode, HeaderMap, AnyBody)> {
    let t = &target.timeouts;
    let mut pooled = true;
    loop {
        let (lease, reused) = lease(pool, target, wire, pooled).await?;
        let req = make_req()?;
        let r = match lease {
            Lease::H3(s) => {
                let r = h3::send(&s, req, body.cloned(), t, reused).await;
                if r.is_err() {
                    // 出错的会话不再分给后续请求；已在其上进行的流不受影响
                    pool.borrow_mut().h3.evict(&target.conn_key(), &s);
                }
                r.map(|(st, h, b)| (st, h, AnyBody::H3 { body: Box::new(b), session: s }))
            }
            Lease::H2(s) => {
                let r = h2::send(&s, req, body.cloned(), t, reused).await;
                if r.is_err() {
                    pool.borrow_mut().h2.evict(&target.conn_key(), &s);
                }
                r.map(|(st, h, b)| (st, h, AnyBody::H2 { body: b, session: s }))
            }
            Lease::H1(c) => h1::send(c, &req, body.map_or(&[][..], |b| b), t, reused)
                .await
                .map(|(st, h, b)| (st, h, AnyBody::H1(b))),
        };
        match r {
            Ok(x) => return Ok(x),
            Err(SendError::Unprocessed(_)) if reused => pooled = false,
            Err(e) => return Err(e.into()),
        }
    }
}

/// 请求正常结束后：HTTP/2、HTTP/3 读到流结束标记后刷新空闲计时，HTTP/1.1 读完剩余正文后放回空闲池
async fn recycle(pool: &SharedPool, target: &NetTarget, body: AnyBody) {
    let key = target.conn_key();
    match body {
        AnyBody::H3 { mut body, session } => {
            // [DONE] 之后的 FIN 往往还在路上：读到它再释放，否则每个成功的请求都会以 STOP_SENDING(H3_REQUEST_CANCELLED) 收尾
            net::drain_body(&mut *body, CLOSE_GRACE, MAX_STREAM_DRAIN).await;
            drop(body);
            let mut p = pool.borrow_mut();
            // 没能入池的会话在池里那一条失效后顶上；否则随这里的释放而关闭
            if !session.is_closed() {
                p.put_h3(key.clone(), session);
            }
            p.h3.touch(&key);
        }
        AnyBody::H2 { mut body, session } => {
            // 读到 END_STREAM 再释放，否则流以 RST_STREAM(CANCEL) 收尾
            net::drain_body(&mut body, CLOSE_GRACE, MAX_STREAM_DRAIN).await;
            drop(body);
            let mut p = pool.borrow_mut();
            if !session.is_closed() {
                p.put_h2(key.clone(), session);
            }
            p.h2.touch(&key);
        }
        AnyBody::H1(b) => {
            // 流已结束，UI 随时可能发出下一条请求：读完剩余正文期间登记为“即将可用”，
            // 让它等这条连接回池，而不是另建一条
            let pending = Pending::begin(pool, (key.clone(), Wire::H1));
            if let Some(c) = b.into_reusable(CLOSE_GRACE).await {
                pool.borrow_mut().put_h1(key, c);
            }
            drop(pending);
        }
    }
}

/// 完成一次流式聊天（`pump_sse` 成功时已 finish 生产端），返回尚待回收的响应体
async fn run_chat(
    pool: &SharedPool,
    job: &ChatJob,
    prod: &mut BytesProducer,
) -> anyhow::Result<Option<AnyBody>> {
    let ChatJob { target, key, body, wire } = job;
    let t = &target.timeouts;
    net::with_total_deadline(t, async {
        let (status, headers, mut rb) = exchange(
            pool,
            target,
            *wire,
            || target.chat_request_with(key, body.len()),
            Some(body),
        )
        .await?;
        net::check_response(status, &headers, &mut rb, t).await?;
        net::pump_chat(&mut rb, prod, target).await?;
        Ok(Some(rb))
    })
    .await
}

/// 普通请求：发出、读完响应体并回收连接。整个过程受 job.timeout 约束
async fn run_http(pool: &SharedPool, job: &HttpJob) -> anyhow::Result<HttpReply> {
    let t0 = Instant::now();
    let limit = job.timeout;
    tokio::time::timeout(limit, async {
        let t = &job.target.timeouts;
        let make = || job.target.request(job.method.clone(), &job.path, &job.headers, job.body.as_ref().map(Bytes::len));
        let (status, headers, mut rb) = exchange(pool, &job.target, job.wire, make, job.body.as_ref()).await?;
        if status.is_success() {
            net::check_identity_encoding(&headers)?;
        }
        let body = net::read_body_max(&mut rb, t, job.max_body).await?;
        recycle(pool, &job.target, rb).await;
        Ok(HttpReply { status, headers, body: Bytes::from(body), elapsed: t0.elapsed() })
    })
    .await
    .unwrap_or_else(|_| Err(anyhow!("请求超时（{limit:?}）")))
}

/// 响应体原样推进字节环：环满时停止读取（背压经 TCP / QUIC 流控传回服务端），消费端离线即返回。
/// 读完时返回尚待回收的响应体
async fn run_stream(
    pool: &SharedPool,
    job: &HttpJob,
    prod: &mut BytesProducer,
    head: &mut Option<oneshot::Sender<anyhow::Result<(StatusCode, HeaderMap)>>>,
) -> anyhow::Result<Option<AnyBody>> {
    let t = &job.target.timeouts;
    let make = || job.target.request(job.method.clone(), &job.path, &job.headers, job.body.as_ref().map(Bytes::len));
    let (status, headers, mut rb) = exchange(pool, &job.target, job.wire, make, job.body.as_ref()).await?;
    if !status.is_success() {
        bail!("HTTP {status}：{}", net::read_body_prefix(&mut rb, t.err_body).await);
    }
    net::check_identity_encoding(&headers)?;
    if let Some(h) = head.take() {
        let _ = h.send(Ok((status, headers)));
    }
    loop {
        let next = tokio::time::timeout(t.stream_idle, rb.next_chunk())
            .await
            .map_err(|_| anyhow!("下载空闲超时（超过 {:?} 未收到数据）", t.stream_idle))??;
        let Some(buf) = next else { return Ok(Some(rb)) };
        if !prod.write_all(&buf).await {
            return Ok(None);
        }
    }
}

/// 非流式 GET（如模型列表）
async fn get(pool: &SharedPool, target: &NetTarget, key: &ApiKey, wire: Wire, path: &str) -> anyhow::Result<Vec<u8>> {
    let t = &target.timeouts;
    let (status, headers, mut rb) =
        exchange(pool, target, wire, || target.get_request(key, path), None).await?;
    net::check_status(status, &headers, &mut rb, t).await?;
    let body = net::read_body_all(&mut rb, t).await?;
    recycle(pool, target, rb).await;
    Ok(body)
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn uint(v: Option<&Value>) -> Option<u64> {
    v.and_then(num).filter(|n| n.is_finite() && *n > 0.0).map(|n| n as u64)
}

/// 宽松解析各家 `/models` 响应
pub fn parse_models(body: &[u8]) -> anyhow::Result<Vec<ModelInfo>> {
    let v: Value = serde_json::from_slice(body).map_err(|e| {
        let preview = String::from_utf8_lossy(&body[..body.len().min(200)]).into_owned();
        anyhow!("模型列表不是合法 JSON（{e}）：{preview}")
    })?;
    let list = match &v {
        Value::Array(a) => a,
        Value::Object(o) => o
            .get("data")
            .or_else(|| o.get("models"))
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("模型列表缺少 data 数组"))?,
        _ => anyhow::bail!("模型列表格式无法识别"),
    };
    let mut out: Vec<ModelInfo> = list
        .iter()
        .filter_map(|m| {
            let o = match m {
                Value::String(s) => return Some(ModelInfo { id: s.clone(), ..Default::default() }),
                Value::Object(o) => o,
                _ => return None,
            };
            let id = ["id", "name", "model"]
                .iter()
                .find_map(|k| o.get(*k).and_then(Value::as_str))?
                .trim();
            // Gemini 的名字是 `models/gemini-…`，路径里只写后半；不能生成内容的（嵌入模型等）不列
            let id = id.strip_prefix("models/").unwrap_or(id).to_owned();
            let methods = o.get("supportedGenerationMethods").and_then(Value::as_array);
            if id.is_empty() || methods.is_some_and(|m| !m.iter().any(|x| x.as_str().is_some_and(|x| x.starts_with("generateContent") || x == "streamGenerateContent"))) {
                return None;
            }
            let top = o.get("top_provider").and_then(Value::as_object);
            let context_length = ["context_length", "context_window", "max_context_length", "max_model_len", "max_input_tokens", "inputTokenLimit"]
                .iter()
                .find_map(|k| uint(o.get(*k)))
                .or_else(|| top.and_then(|t| uint(t.get("context_length"))));
            let max_output_tokens = ["max_completion_tokens", "max_output_tokens", "output_token_limit", "max_tokens", "outputTokenLimit"]
                .iter()
                .find_map(|k| uint(o.get(*k)))
                .or_else(|| top.and_then(|t| uint(t.get("max_completion_tokens"))));
            let supported_parameters = o
                .get("supported_parameters")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            let default_parameters = o
                .get("default_parameters")
                .and_then(Value::as_object)
                .map(|d| d.iter().filter_map(|(k, v)| Some((k.clone(), num(v)?))).collect())
                .unwrap_or_default();
            Some(ModelInfo { id, context_length, max_output_tokens, supported_parameters, default_parameters })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_openai_and_openrouter_models() {
        let body = br#"{"object":"list","data":[
            {"id":"deepseek-reasoner","object":"model"},
            {"id":"deepseek-chat","object":"model","owned_by":"deepseek"},
            {"id":"x/y","context_length":131072,"top_provider":{"max_completion_tokens":8192},
             "supported_parameters":["temperature","top_p","max_tokens"],
             "default_parameters":{"temperature":0.6,"top_p":null}}
        ]}"#;
        let m = parse_models(body).unwrap();
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["deepseek-chat", "deepseek-reasoner", "x/y"]);
        assert_eq!(m[2].context_length, Some(131072));
        assert_eq!(m[2].max_output_tokens, Some(8192));
        assert_eq!(m[2].supported_parameters.len(), 3);
        assert_eq!(m[2].default_parameters, vec![("temperature".to_owned(), 0.6)]);
        assert!(parse_models(b"<html>").is_err());
        assert_eq!(parse_models(br#"{"models":["a"]}"#).unwrap()[0].id, "a");
    }

    #[test]
    fn pool_sweep_evicts_idle_and_schedules_next() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let c = tokio::net::TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
            let _peer = l.accept().await.unwrap();
            let mut pool = Pool::default();
            let key: ConnKey = ("h".into(), 1, false, None, None);
            assert_eq!(pool.sweep(Instant::now()), None, "空池无需定时");
            let t0 = Instant::now();
            pool.put_h1(key.clone(), H1Conn::plain(c));
            let next = pool.sweep(t0).expect("有空闲连接时应安排下一次检查");
            assert!(next >= t0 + H1_IDLE_MAX && next <= Instant::now() + H1_IDLE_MAX);
            assert!(pool.has_usable(&key, Wire::H1));
            assert_eq!(pool.sweep(t0 + H1_IDLE_MAX + Duration::from_secs(1)), None);
            assert!(!pool.has_usable(&key, Wire::H1), "过期的空闲连接应被清理");
        });
    }

    /// 握手还没完成就断开（设置里删掉了这台服务器）：连接被中止、进程随之结束，而不是握手完成后照样登记、一直留着
    #[cfg(target_os = "linux")]
    #[test]
    fn closing_mcp_server_while_connecting_ends_its_process() {
        let Some(py) = std::env::var_os("PATH")
            .and_then(|p| std::env::split_paths(&p).map(|d| d.join("python3")).find(|f| f.is_file()))
        else {
            return;
        };
        // 记下自己的 pid，握手应答拖 1 秒再给
        let script = r#"
import os, sys, json, time
open(sys.argv[1], 'w').write(str(os.getpid()))
for line in sys.stdin:
    m = json.loads(line)
    if 'id' not in m: continue
    time.sleep(1)
    r = {'protocolVersion': '2025-06-18', 'capabilities': {}, 'serverInfo': {'name': 'slow', 'version': '1'}}
    sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': r}) + '\n'); sys.stdout.flush()
"#;
        let pid_file = std::env::temp_dir().join(format!("silky-mcp-race-{}", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let spec = McpSpec::Stdio {
            command: py.to_string_lossy().into_owned(),
            args: vec!["-c".into(), script.into(), pid_file.to_string_lossy().into_owned()],
            env: vec![],
        };
        let client = NetClient::spawn().unwrap();
        let rx = client.mcp_connect("slow".into(), spec, Wire::H1, false);
        let wait = |cond: &dyn Fn() -> bool| {
            let t0 = Instant::now();
            while !cond() && t0.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(10));
            }
            cond()
        };
        assert!(wait(&|| std::fs::read_to_string(&pid_file).is_ok_and(|s| !s.is_empty())), "服务器没有启动");
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        client.mcp_close("slow".into());
        assert!(rx.blocking_recv().is_err(), "被中止的连接不再回复成功");
        // 进程不存在、或已是僵尸（等待回收）都算结束
        let gone = || std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |s| s.contains(") Z"));
        assert!(wait(&gone), "删掉的服务器进程还活着");
        let _ = std::fs::remove_file(&pid_file);
    }

    #[test]
    fn chat_body_shape() {
        let mut extra = Map::new();
        extra.insert("temperature".into(), Value::from(0.5));
        let b = chat_body("m", [("system", "s"), ("user", "你好\"")], &extra);
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["model"], "m");
        assert_eq!(v["stream"], true);
        assert_eq!(v["temperature"], 0.5);
        assert_eq!(v["messages"][1]["content"], "你好\"");

        // extra 不能覆盖保留字段
        let mut extra = Map::new();
        extra.insert("messages".into(), Value::from("pwn"));
        extra.insert("stream".into(), Value::from(false));
        extra.insert("model".into(), Value::from("other"));
        let v: Value = serde_json::from_slice(&chat_body("m", [("user", "hi")], &extra)).unwrap();
        assert_eq!((v["model"].as_str(), v["stream"].as_bool()), (Some("m"), Some(true)));
        assert_eq!(v["messages"][0]["content"], "hi");
    }
}
