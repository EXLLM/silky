//! MCP（Model Context Protocol）客户端：JSON-RPC 2.0，两种传输。
//!
//! - stdio：拉起本地服务器进程，经 stdin / stdout 按行收发。子进程常驻、会话复用：只握手一次，之后的请求直接写管道；
//!   多个请求可以同时在途（按 id 配对），读端用 64KB 缓冲 + memchr 按行切分，每行原地 `from_slice` 解析。
//!   服务器反过来发的请求（ping 等）就地应答；stderr 只保留最后 2KB，连接失败时附在错误里；
//!   会话释放即结束子进程（kill_on_drop），不留僵尸进程。
//! - Streamable HTTP：每条消息一次 POST，响应可以是 JSON，也可以是只含这条响应的 SSE 流；
//!   `Mcp-Session-Id` 与协商出的协议版本随后续请求带上。HTTP 请求走与聊天相同的连接池（keep-alive / 多路复用）。
//!
//! 全部运行在网络线程的 LocalSet 上（见 client.rs），UI 线程只收到整理好的 `McpInfo`

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    pin::Pin,
    process::Stdio,
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow, bail};
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, oneshot},
    task::JoinHandle,
};

use crate::{
    client::{HttpJob, HttpReply, Wire},
    net::{ApiKey, NetTarget, Proxy, strip_prefix_ci},
};

/// 客户端支持的协议版本（服务器可以协商为更早的版本）
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// 握手时限：`npx -y …` 第一次运行要先下载包
pub const INIT_TIMEOUT: Duration = Duration::from_secs(45);
pub const LIST_TIMEOUT: Duration = Duration::from_secs(15);
pub const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// 工具数上限：防止异常服务器把列表无限分页下去
const MAX_TOOLS: usize = 512;
/// 工具列表最多翻这么多页。只看工具数拦不住每页都是空的、游标却一直给下去的服务器：
/// 原实现会无限翻页，设置里一直显示“连接中…”
const MAX_TOOL_PAGES: usize = 64;
const STDERR_TAIL: usize = 2048;
/// stderr 每次至多读这么多字节（超长的行分几次读，只留末尾 STDERR_TAIL）
const STDERR_CHUNK: u64 = 16 << 10;
/// 单行消息上限（stdio）
const MAX_LINE: usize = 32 << 20;

/// 一台 MCP 服务器怎么连
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpSpec {
    Stdio { command: String, args: Vec<String>, env: Vec<(String, String)> },
    Http { url: String, bearer: Option<String> },
}

impl McpSpec {
    /// 解析一行配置：`http(s)://…` 为 HTTP 服务器，否则是命令行（支持单双引号与 `KEY=VALUE` 前缀的环境变量）
    pub fn parse(line: &str) -> anyhow::Result<Self> {
        let line = line.trim();
        if line.is_empty() {
            bail!("配置为空");
        }
        // 不能按字节下标切 `line[..7]`：第 7、8 个字节落在多字节字符中间（命令行以中文路径开头）时直接 panic
        if strip_prefix_ci(line, "http://").is_some() || strip_prefix_ci(line, "https://").is_some() {
            let mut parts = line.split_whitespace();
            let url = parts.next().unwrap_or_default().to_owned();
            NetTarget::endpoint(&url)?;
            let bearer = parts.next().map(str::to_owned);
            return Ok(Self::Http { url, bearer });
        }
        let words = shell_words(line)?;
        let mut env = Vec::new();
        let mut it = words.into_iter().peekable();
        while let Some(w) = it.peek() {
            match w.split_once('=') {
                Some((k, _)) if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
                    let w = it.next().unwrap_or_default();
                    let (k, v) = w.split_once('=').unwrap_or_default();
                    env.push((k.to_owned(), v.to_owned()));
                }
                _ => break,
            }
        }
        let command = it.next().ok_or_else(|| anyhow!("缺少要运行的命令"))?;
        Ok(Self::Stdio { command, args: it.collect(), env })
    }

    /// 给服务器起个默认名字：HTTP 取主机名，命令行取最后一个像包名的参数（`@scope/server-foo` → `server-foo`）
    pub fn default_name(&self) -> String {
        match self {
            Self::Http { url, .. } => NetTarget::endpoint(url).map(|(t, _)| t.host).unwrap_or_else(|_| "mcp".into()),
            Self::Stdio { command, args, .. } => {
                let pick = args
                    .iter()
                    .rev()
                    .find(|a| !a.starts_with('-') && !a.starts_with('/') && !a.starts_with('.'))
                    .unwrap_or(command);
                let base = pick.rsplit(['/', '\\']).next().unwrap_or(pick);
                let base = base.split('@').find(|s| !s.is_empty()).unwrap_or(base);
                base.trim_end_matches(".py").trim_end_matches(".js").to_owned()
            }
        }
    }
}

/// 极简的 shell 分词：空白分隔，单引号原样、双引号内支持 \" 与 \\
fn shell_words(s: &str) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                has = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => bail!("单引号没有闭合"),
                    }
                }
            }
            '"' => {
                has = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\')) => cur.push(c),
                            Some(c) => {
                                cur.push('\\');
                                cur.push(c);
                            }
                            None => bail!("双引号没有闭合"),
                        },
                        Some(c) => cur.push(c),
                        None => bail!("双引号没有闭合"),
                    }
                }
            }
            c if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                has = true;
                cur.push(c);
            }
        }
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpInfo {
    pub server: String,
    pub version: String,
    pub protocol: String,
    pub tools: Vec<McpTool>,
    /// 从发起连接到拿到工具列表的耗时
    pub latency: Duration,
}

/// 经连接池发一次 HTTP 请求（由 client.rs 提供）
pub type HttpFn = Rc<dyn Fn(HttpJob) -> Pin<Box<dyn Future<Output = anyhow::Result<HttpReply>>>>>;

type Waiters = Rc<RefCell<HashMap<u64, oneshot::Sender<anyhow::Result<Value>>>>>;

struct StdioT {
    stdin: Rc<Mutex<ChildStdin>>,
    waiters: Waiters,
    alive: Rc<Cell<bool>>,
    stderr: Rc<RefCell<String>>,
    tasks: Vec<JoinHandle<()>>,
    _child: Child,
}

impl Drop for StdioT {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl StdioT {
    /// 在 deadline 前写完一行。写不完说明服务器不再读 stdin、管道已满：原实现的写入不受时限约束，
    /// 请求（连同之后排在 stdin 锁上的每个请求）就一直挂着。写到一半放弃的行会把之后的消息拼坏，
    /// 会话随之作废，下次连接时换一个新进程
    async fn write_line_by(&self, msg: &Value, deadline: tokio::time::Instant) -> anyhow::Result<()> {
        match tokio::time::timeout_at(deadline, write_line(&self.stdin, msg)).await {
            Ok(r) => r,
            Err(_) => {
                self.alive.set(false);
                bail!("服务器不再读取输入，写入超时")
            }
        }
    }
}

struct HttpT {
    target: NetTarget,
    path: String,
    wire: Wire,
    auth: Option<HeaderValue>,
    session: RefCell<Option<HeaderValue>>,
    protocol: RefCell<Option<HeaderValue>>,
    http: HttpFn,
}

/// 每台服务器只有一个会话，两种传输的大小差异无关紧要
#[allow(clippy::large_enum_variant)]
enum Transport {
    Stdio(StdioT),
    Http(HttpT),
}

pub struct McpSession {
    transport: Transport,
    next_id: Cell<u64>,
}

/// JSON-RPC 错误对象 → 可读的错误
fn rpc_error(e: &Value) -> anyhow::Error {
    let msg = e.get("message").and_then(Value::as_str).unwrap_or("未知错误");
    match e.get("code").and_then(Value::as_i64) {
        Some(code) => anyhow!("{msg}（{code}）"),
        None => anyhow!("{msg}"),
    }
}

/// 从 SSE 文本里按事件取出 data 段（多行 data 以换行连接）
fn sse_events(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split("\n\n").flat_map(|e| e.split("\r\n\r\n")).filter_map(|ev| {
        let data: Vec<&str> = ev
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|d| d.strip_prefix(' ').unwrap_or(d))
            .collect();
        (!data.is_empty()).then(|| data.join("\n"))
    })
}

/// 在一条或一批 JSON-RPC 消息里找 id 对应的响应
fn find_response(v: Value, id: u64) -> Option<anyhow::Result<Value>> {
    match v {
        Value::Array(items) => items.into_iter().find_map(|m| find_response(m, id)),
        Value::Object(mut o) if o.get("id").and_then(Value::as_u64) == Some(id) && !o.contains_key("method") => {
            Some(match o.remove("error") {
                Some(e) => Err(rpc_error(&e)),
                None => Ok(o.remove("result").unwrap_or(Value::Null)),
            })
        }
        _ => None,
    }
}

async fn write_line(stdin: &Mutex<ChildStdin>, msg: &Value) -> anyhow::Result<()> {
    let mut buf = serde_json::to_vec(msg)?;
    buf.push(b'\n');
    let mut w = stdin.lock().await;
    w.write_all(&buf).await.context("写入服务器 stdin 失败")?;
    w.flush().await.context("写入服务器 stdin 失败")
}

/// stdout 上的一行：响应交给等待者；服务器发来的请求就地应答（ping 回空结果，其余回“不支持”）；通知忽略
fn dispatch(line: &[u8], waiters: &Waiters, stdin: &Rc<Mutex<ChildStdin>>) {
    let line = line.trim_ascii();
    if line.is_empty() || line[0] != b'{' && line[0] != b'[' {
        return;
    }
    let Ok(v) = serde_json::from_slice::<Value>(line) else { return };
    let msgs = match v {
        Value::Array(a) => a,
        v => vec![v],
    };
    for mut m in msgs {
        let Some(o) = m.as_object_mut() else { continue };
        let id = o.get("id").cloned();
        if let Some(method) = o.get("method").and_then(Value::as_str) {
            let Some(id) = id else { continue };
            let reply = if method == "ping" {
                json!({ "jsonrpc": "2.0", "id": id, "result": {} })
            } else {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "客户端不支持该方法" } })
            };
            let stdin = stdin.clone();
            tokio::task::spawn_local(async move {
                let _ = write_line(&stdin, &reply).await;
            });
            continue;
        }
        let Some(id) = id.as_ref().and_then(Value::as_u64) else { continue };
        let Some(tx) = waiters.borrow_mut().remove(&id) else { continue };
        let r = match o.remove("error") {
            Some(e) => Err(rpc_error(&e)),
            None => Ok(o.remove("result").unwrap_or(Value::Null)),
        };
        let _ = tx.send(r);
    }
}

impl McpSession {
    fn spawn_stdio(command: &str, args: &[String], env: &[(String, String)]) -> anyhow::Result<Self> {
        let mut child = Command::new(command)
            .args(args)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| anyhow!("无法启动 {command}：{e}"))?;
        let stdin = Rc::new(Mutex::new(child.stdin.take().context("拿不到 stdin")?));
        let stdout = child.stdout.take().context("拿不到 stdout")?;
        let stderr_pipe = child.stderr.take();
        let waiters: Waiters = Rc::default();
        let alive = Rc::new(Cell::new(true));
        let stderr = Rc::new(RefCell::new(String::new()));
        let mut tasks = Vec::new();
        {
            let (waiters, alive, stdin, stderr) = (waiters.clone(), alive.clone(), stdin.clone(), stderr.clone());
            tasks.push(tokio::task::spawn_local(async move {
                let mut r = BufReader::with_capacity(64 << 10, stdout);
                let mut line = Vec::with_capacity(8 << 10);
                loop {
                    line.clear();
                    // 读取本身就封顶：先读完整行再比长度时，一直不换行的输出会把整段攒进内存
                    match (&mut r).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) if line.len() > MAX_LINE => break,
                        Ok(_) => dispatch(&line, &waiters, &stdin),
                    }
                }
                alive.set(false);
                let tail = stderr.borrow().trim().to_owned();
                let why = if tail.is_empty() { "服务器进程已退出".to_owned() } else { format!("服务器进程已退出：{tail}") };
                for (_, tx) in waiters.borrow_mut().drain() {
                    let _ = tx.send(Err(anyhow!(why.clone())));
                }
            }));
        }
        if let Some(pipe) = stderr_pipe {
            let stderr = stderr.clone();
            tasks.push(tokio::task::spawn_local(async move {
                let mut r = BufReader::new(pipe);
                let mut chunk = Vec::new();
                // 必须一直读到 EOF：读任务一退出，管道的读端随之关闭，服务器再写 stderr 就收到 EPIPE / SIGPIPE 而退出。
                // 按字节读、按块封顶：read_line 遇到一行非 UTF-8 输出就报错退出（日志里混进一个 Latin-1 字符就足以让服务器挂掉），
                // 一直不换行的输出也不会攒成一整行
                loop {
                    chunk.clear();
                    match (&mut r).take(STDERR_CHUNK).read_until(b'\n', &mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let mut s = stderr.borrow_mut();
                    s.push_str(&String::from_utf8_lossy(&chunk));
                    if s.len() > STDERR_TAIL {
                        let mut cut = s.len() - STDERR_TAIL;
                        while !s.is_char_boundary(cut) {
                            cut += 1;
                        }
                        s.drain(..cut);
                    }
                }
            }));
        }
        Ok(Self {
            transport: Transport::Stdio(StdioT { stdin, waiters, alive, stderr, tasks, _child: child }),
            next_id: Cell::new(1),
        })
    }

    fn http(url: &str, bearer: Option<&str>, wire: Wire, http: HttpFn) -> anyhow::Result<Self> {
        let (mut target, path) = NetTarget::endpoint(url)?;
        target.timeouts.response_header = CALL_TIMEOUT;
        let auth = bearer.filter(|b| !b.trim().is_empty()).map(|b| ApiKey::new(b)?.bearer()).transpose()?;
        let wire = if target.tls { wire } else { Wire::H1 };
        // 与聊天请求同样遵循代理环境变量：原实现 MCP 请求一律直连，配置了代理也会绕开它
        if wire.supports_proxy() {
            target.proxy = Proxy::from_env(&target).map_err(|e| anyhow!("代理配置无效：{e:#}"))?;
        }
        Ok(Self {
            transport: Transport::Http(HttpT {
                target,
                path,
                wire,
                auth,
                session: RefCell::new(None),
                protocol: RefCell::new(None),
                http,
            }),
            next_id: Cell::new(1),
        })
    }

    /// 连接并握手、拉取工具列表
    pub async fn connect(spec: &McpSpec, wire: Wire, http: HttpFn) -> anyhow::Result<(Self, McpInfo)> {
        let t0 = Instant::now();
        let s = match spec {
            McpSpec::Stdio { command, args, env } => Self::spawn_stdio(command, args, env)?,
            McpSpec::Http { url, bearer } => Self::http(url, bearer.as_deref(), wire, http)?,
        };
        let init = s
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "silky-ai-chat", "version": env!("CARGO_PKG_VERSION") },
                }),
                INIT_TIMEOUT,
            )
            .await
            .map_err(|e| s.with_stderr(e.context("握手失败")))?;
        let protocol = init.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION).to_owned();
        if let Transport::Http(h) = &s.transport {
            *h.protocol.borrow_mut() = HeaderValue::from_str(&protocol).ok();
        }
        let server = init.pointer("/serverInfo/name").and_then(Value::as_str).unwrap_or("").to_owned();
        let version = init.pointer("/serverInfo/version").and_then(Value::as_str).unwrap_or("").to_owned();
        s.notify("notifications/initialized", json!({})).await?;
        let tools = if init.pointer("/capabilities/tools").is_some() { s.list_tools().await? } else { Vec::new() };
        Ok((s, McpInfo { server, version, protocol, tools, latency: t0.elapsed() }))
    }

    async fn list_tools(&self) -> anyhow::Result<Vec<McpTool>> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TOOL_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = self.request("tools/list", params, LIST_TIMEOUT).await.context("获取工具列表失败")?;
            if let Some(list) = page.get("tools").and_then(Value::as_array) {
                for t in list {
                    let Some(name) = t.get("name").and_then(Value::as_str) else { continue };
                    out.push(McpTool {
                        name: name.to_owned(),
                        description: t.get("description").and_then(Value::as_str).unwrap_or("").to_owned(),
                        schema: t.get("inputSchema").cloned().unwrap_or(Value::Null),
                    });
                }
            }
            let next = page.get("nextCursor").and_then(Value::as_str).map(str::to_owned);
            // 游标原地不动：再翻也还是这一页
            if next.is_none() || next == cursor || out.len() >= MAX_TOOLS {
                break;
            }
            cursor = next;
        }
        out.truncate(MAX_TOOLS);
        Ok(out)
    }

    /// 调用一个工具，返回各段文字内容拼起来的结果；工具报错（isError）时返回错误
    pub async fn call_tool(&self, tool: &str, args: Value) -> anyhow::Result<String> {
        let r = self.request("tools/call", json!({ "name": tool, "arguments": args }), CALL_TIMEOUT).await?;
        let text: Vec<&str> = r
            .get("content")
            .and_then(Value::as_array)
            .map(|c| c.iter().filter_map(|i| i.get("text").and_then(Value::as_str)).collect())
            .unwrap_or_default();
        let text = text.join("\n");
        if r.get("isError").and_then(Value::as_bool) == Some(true) {
            bail!("{text}");
        }
        Ok(text)
    }

    pub fn alive(&self) -> bool {
        match &self.transport {
            Transport::Stdio(t) => t.alive.get(),
            Transport::Http(_) => true,
        }
    }

    fn with_stderr(&self, e: anyhow::Error) -> anyhow::Error {
        match &self.transport {
            Transport::Stdio(t) => {
                let tail = t.stderr.borrow();
                let tail = tail.trim();
                if tail.is_empty() { e } else { e.context(format!("stderr：{tail}")) }
            }
            Transport::Http(_) => e,
        }
    }

    fn id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> anyhow::Result<Value> {
        let id = self.id();
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        match &self.transport {
            Transport::Stdio(t) => {
                if !t.alive.get() {
                    bail!("服务器进程已退出");
                }
                let deadline = tokio::time::Instant::now() + timeout;
                let (tx, rx) = oneshot::channel();
                t.waiters.borrow_mut().insert(id, tx);
                let r = async {
                    t.write_line_by(&msg, deadline).await?;
                    match tokio::time::timeout_at(deadline, rx).await {
                        Ok(Ok(r)) => r,
                        Ok(Err(_)) => bail!("服务器进程已退出"),
                        Err(_) => bail!("{method} 超时（{timeout:?}）"),
                    }
                }
                .await;
                // 收到响应时等待者已被读任务取走；写入失败、超时时在这里注销
                t.waiters.borrow_mut().remove(&id);
                r
            }
            Transport::Http(h) => {
                let reply = tokio::time::timeout(timeout, h.post(&msg)).await.map_err(|_| anyhow!("{method} 超时（{timeout:?}）"))??;
                h.response(reply, id)
            }
        }
    }

    pub async fn notify(&self, method: &str, params: Value) -> anyhow::Result<()> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        match &self.transport {
            Transport::Stdio(t) => t.write_line_by(&msg, tokio::time::Instant::now() + LIST_TIMEOUT).await,
            Transport::Http(h) => {
                let reply = tokio::time::timeout(LIST_TIMEOUT, h.post(&msg)).await.map_err(|_| anyhow!("{method} 超时"))??;
                if !reply.status.is_success() {
                    bail!("HTTP {}：{}", reply.status, String::from_utf8_lossy(&reply.body[..reply.body.len().min(300)]));
                }
                Ok(())
            }
        }
    }
}

impl HttpT {
    fn post(&self, msg: &Value) -> Pin<Box<dyn Future<Output = anyhow::Result<HttpReply>>>> {
        let mut headers: Vec<(HeaderName, HeaderValue)> = vec![
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (header::ACCEPT, HeaderValue::from_static("application/json, text/event-stream")),
        ];
        if let Some(a) = &self.auth {
            headers.push((header::AUTHORIZATION, a.clone()));
        }
        if let Some(s) = self.session.borrow().as_ref() {
            headers.push((HeaderName::from_static("mcp-session-id"), s.clone()));
        }
        if let Some(p) = self.protocol.borrow().as_ref() {
            headers.push((HeaderName::from_static("mcp-protocol-version"), p.clone()));
        }
        let job = HttpJob {
            target: self.target.clone(),
            wire: self.wire,
            method: Method::POST,
            path: self.path.clone(),
            headers,
            body: Some(Bytes::from(serde_json::to_vec(msg).expect("JSON 序列化不会失败"))),
            timeout: CALL_TIMEOUT,
            max_body: crate::net::MAX_PLAIN_BODY,
        };
        (self.http)(job)
    }

    fn response(&self, reply: HttpReply, id: u64) -> anyhow::Result<Value> {
        if let Some(sid) = reply.headers.get("mcp-session-id") {
            *self.session.borrow_mut() = Some(sid.clone());
        }
        if reply.status == StatusCode::NOT_FOUND && self.session.borrow().is_some() {
            bail!("会话已失效（404），请重新连接");
        }
        if !reply.status.is_success() {
            bail!("HTTP {}：{}", reply.status, String::from_utf8_lossy(&reply.body[..reply.body.len().min(300)]).trim());
        }
        parse_reply(&reply.headers, &reply.body, id)
    }
}

/// 响应体：JSON（单条或批量），或 SSE 流里的某个事件
fn parse_reply(headers: &HeaderMap, body: &[u8], id: u64) -> anyhow::Result<Value> {
    let sse = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.trim_start().to_ascii_lowercase().starts_with("text/event-stream"));
    if sse {
        let text = String::from_utf8_lossy(body);
        for data in sse_events(&text) {
            if let Some(r) = serde_json::from_str::<Value>(&data).ok().and_then(|v| find_response(v, id)) {
                return r;
            }
        }
        bail!("SSE 响应里没有找到对应的结果");
    }
    let v: Value = serde_json::from_slice(body).map_err(|e| anyhow!("响应不是合法 JSON：{e}"))?;
    find_response(v, id).unwrap_or_else(|| Err(anyhow!("响应里没有找到对应的结果")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_specs_and_names() {
        let s = McpSpec::parse("API_KEY=x npx -y @modelcontextprotocol/server-filesystem '/tmp/my dir'").unwrap();
        assert_eq!(
            s,
            McpSpec::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into(), "/tmp/my dir".into()],
                env: vec![("API_KEY".into(), "x".into())],
            }
        );
        assert_eq!(s.default_name(), "server-filesystem");
        assert_eq!(McpSpec::parse("uvx mcp-server-time").unwrap().default_name(), "mcp-server-time");
        assert_eq!(McpSpec::parse("python3 /opt/srv/weather.py").unwrap().default_name(), "python3");
        let h = McpSpec::parse("https://mcp.example.com/mcp tok").unwrap();
        assert_eq!(h, McpSpec::Http { url: "https://mcp.example.com/mcp".into(), bearer: Some("tok".into()) });
        assert_eq!(h.default_name(), "mcp.example.com");
        assert!(McpSpec::parse("  ").is_err());
        assert!(McpSpec::parse("echo 'oops").is_err());
        assert!(matches!(McpSpec::parse("HTTPS://mcp.example.com/mcp").unwrap(), McpSpec::Http { .. }));
    }

    #[test]
    fn non_ascii_lines_do_not_panic() {
        // 第 7、8 个字节落在多字节字符中间：原实现按字节下标切片直接 panic（release 构建 panic = abort，整个程序退出）
        for line in ["~/工具/server --stdio", "中文测试服务器", "ab中文", "ｈttps://x.com"] {
            let s = McpSpec::parse(line).unwrap();
            assert!(matches!(s, McpSpec::Stdio { .. }), "{line} → {s:?}");
        }
    }

    #[test]
    fn finds_responses_in_json_and_sse() {
        let mut h = HeaderMap::new();
        let ok = parse_reply(&h, br#"[{"jsonrpc":"2.0","method":"notifications/x"},{"jsonrpc":"2.0","id":7,"result":{"a":1}}]"#, 7).unwrap();
        assert_eq!(ok["a"], 1);
        let err = parse_reply(&h, br#"{"jsonrpc":"2.0","id":7,"error":{"code":-32602,"message":"bad"}}"#, 7).unwrap_err();
        assert_eq!(err.to_string(), "bad（-32602）");
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        let body = b"event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"tools\":[]}}\n\n";
        assert!(parse_reply(&h, body, 3).unwrap()["tools"].is_array());
        assert!(parse_reply(&h, body, 4).is_err());
    }

    /// 真实拉起一个 stdio 服务器（python 写的最小实现）：握手、列工具、调用工具、进程退出后报错
    #[test]
    fn stdio_roundtrip_with_python_server() {
        let Ok(py) = which("python3") else { return };
        let script = r#"
import sys, json
for line in sys.stdin:
    m = json.loads(line)
    if 'id' not in m: continue
    if m['method'] == 'initialize':
        r = {'protocolVersion': '2025-06-18', 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'echo', 'version': '1.0'}}
    elif m['method'] == 'tools/list':
        r = {'tools': [{'name': 'echo', 'description': 'Echo', 'inputSchema': {'type': 'object'}}]}
    elif m['method'] == 'tools/call':
        r = {'content': [{'type': 'text', 'text': 'echo:' + m['params']['arguments']['s']}]}
    else:
        r = {}
    sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': r}) + '\n'); sys.stdout.flush()
"#;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            let spec = McpSpec::Stdio { command: py, args: vec!["-c".into(), script.into()], env: vec![] };
            let http: HttpFn = Rc::new(|_| Box::pin(async { bail!("unused") }));
            let (s, info) = McpSession::connect(&spec, Wire::H1, http).await.unwrap();
            assert_eq!((info.server.as_str(), info.tools.len()), ("echo", 1));
            assert_eq!(s.call_tool("echo", json!({"s": "hi"})).await.unwrap(), "echo:hi");
            // 两个请求同时在途，按 id 配对
            let (a, b) = tokio::join!(s.call_tool("echo", json!({"s": "1"})), s.call_tool("echo", json!({"s": "2"})));
            assert_eq!((a.unwrap(), b.unwrap()), ("echo:1".into(), "echo:2".into()));
            assert!(s.alive());
        });
    }

    /// 服务器往 stderr 先写一行非 UTF-8 字节，再写一大段（多于管道缓冲）不换行的输出：stderr 必须一直被读走，
    /// 否则服务器卡在写 stderr 上、握手超时；留下的只是有限长度的末尾
    #[test]
    fn binary_stderr_flood_does_not_stall_server() {
        let Ok(py) = which("python3") else { return };
        let script = r#"
import sys, json
sys.stderr.buffer.write(b'\xff\xfe\n' + b'x' * (256 << 10)); sys.stderr.buffer.flush()
for line in sys.stdin:
    m = json.loads(line)
    if 'id' not in m: continue
    r = {'protocolVersion': '2025-06-18', 'capabilities': {}, 'serverInfo': {'name': 'noisy', 'version': '1'}} if m['method'] == 'initialize' else {}
    sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': r}) + '\n'); sys.stdout.flush()
"#;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            let spec = McpSpec::Stdio { command: py, args: vec!["-c".into(), script.into()], env: vec![] };
            let http: HttpFn = Rc::new(|_| Box::pin(async { bail!("unused") }));
            let connect = McpSession::connect(&spec, Wire::H1, http);
            let (s, info) = tokio::time::timeout(Duration::from_secs(10), connect).await.expect("握手卡住").unwrap();
            assert_eq!(info.server, "noisy");
            let Transport::Stdio(t) = &s.transport else { unreachable!() };
            assert!(t.stderr.borrow().len() <= STDERR_TAIL + 3, "stderr 只留末尾");
        });
    }

    /// 每页都给下一页游标的服务器：游标原地不动时翻一次就停；一直换新游标时翻到页数上限为止
    #[test]
    fn tool_list_paging_is_bounded() {
        let Ok(py) = which("python3") else { return };
        let script = r#"
import sys, json
n = 0
for line in sys.stdin:
    m = json.loads(line)
    if 'id' not in m: continue
    if m['method'] == 'initialize':
        r = {'protocolVersion': '2025-06-18', 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'pager', 'version': '1'}}
    else:
        n += 1
        if sys.argv[1] == 'same':
            r = {'tools': [], 'nextCursor': 'same'}
        else:
            r = {'tools': [{'name': 't%d' % n}], 'nextCursor': str(n)}
    sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': r}) + '\n'); sys.stdout.flush()
"#;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            for (mode, tools) in [("same", 0), ("endless", MAX_TOOL_PAGES)] {
                let spec = McpSpec::Stdio { command: py.clone(), args: vec!["-c".into(), script.into(), mode.into()], env: vec![] };
                let http: HttpFn = Rc::new(|_| Box::pin(async { bail!("unused") }));
                let connect = McpSession::connect(&spec, Wire::H1, http);
                let (_, info) = tokio::time::timeout(Duration::from_secs(10), connect).await.expect("翻页没有停下").unwrap();
                assert_eq!(info.tools.len(), tools, "{mode}");
            }
        });
    }

    /// 握手后不再读 stdin 的服务器：大请求写满管道后，写入同样受时限约束，会话随之作废
    #[test]
    fn stdio_write_is_bounded_when_server_stops_reading() {
        let Ok(py) = which("python3") else { return };
        let script = r#"
import sys, json, time
m = json.loads(sys.stdin.readline())
r = {'protocolVersion': '2025-06-18', 'capabilities': {}, 'serverInfo': {'name': 'deaf', 'version': '1'}}
sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': r}) + '\n'); sys.stdout.flush()
time.sleep(30)
"#;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            let spec = McpSpec::Stdio { command: py, args: vec!["-c".into(), script.into()], env: vec![] };
            let http: HttpFn = Rc::new(|_| Box::pin(async { bail!("unused") }));
            let (s, _) = McpSession::connect(&spec, Wire::H1, http).await.unwrap();
            let big = json!({ "blob": "x".repeat(4 << 20) });
            let call = s.request("tools/call", big, Duration::from_millis(300));
            let r = tokio::time::timeout(Duration::from_secs(5), call).await.expect("写入一直挂着");
            assert!(r.unwrap_err().to_string().contains("写入超时"));
            assert!(!s.alive(), "写到一半的会话不再复用");
        });
    }

    fn which(name: &str) -> Result<String, ()> {
        std::env::var_os("PATH")
            .and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|f| f.is_file()))
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or(())
    }
}
