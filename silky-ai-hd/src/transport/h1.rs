//! TCP（明文或 TLS 1.2/1.3）+ HTTP/1.1 传输，可经 HTTP 代理或 SOCKS5 代理。
//! https 目标经 HTTP 代理时建 CONNECT 隧道；http 目标则像 curl 一样把绝对形式的请求直接交给代理转发
//! （RFC 9112 §3.2.2）——Squid、tinyproxy 等默认只允许 CONNECT 到 443 端口，隧道到 11434、8080 会被拒绝。
//!
//! 自带一个小巧的 HTTP/1.1 响应解析器（RFC 9112），原则是“定界严格、其余宽松”：
//! - 决定消息边界的字段（Transfer-Encoding / Content-Length / Connection）一律严格：互相矛盾的
//!   Content-Length、无法解码的传输编码、非法值直接报错，避免把下一条响应的字节当成本次正文；
//! - 其余部分尽量兼容老旧服务器与中间设备：接受 HTTP/1.0、只用 LF 的行尾、缺失原因短语、
//!   展开 obs-fold 续行（RFC 9112 §5.2）、容忍字段名后的空白、跳过无法解析的非关键头部、
//!   跳过 1xx 中间响应、chunk 大小两侧的空白、TLS 对端不发 close_notify 就关闭的“读到关闭为止”响应；
//! - 可疑但能读懂的定界（TE 与 CL 并存、HTTP/1.0 带 TE、定界字段名后有空白）照常解码本条消息，但不再复用连接；
//! - 响应头总长、字段数、中间响应数都有上限；
//! - 只有完整读完消息体、缓冲区没有多余字节、且双方都未要求关闭时，连接才可放回连接池复用；
//!   服务器以 `Keep-Alive: timeout=N` 声明的空闲超时会被记录，连接池据此提前淘汰。
//!
//! 背压天然成立：UI 读得慢 → 不再从 socket 读 → TCP 接收窗口收紧 → 上游放慢。

use std::{
    borrow::Cow,
    fmt, io,
    net::{IpAddr, SocketAddr},
    path::Path,
    pin::Pin,
    task::{Context, Poll, Waker},
    time::Duration,
};

use anyhow::{anyhow, bail, ensure};
use bytes::{Bytes, BytesMut};
use http::{
    HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode,
    header::{CONNECTION, CONTENT_LENGTH, HOST, TRANSFER_ENCODING},
};
use rustls::pki_types::ServerName;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use crate::{
    diag,
    net::{
        self, ApiKey, CLOSE_GRACE, MAX_RESPONSE_HEADER_BYTES, NetTarget, Proto, Proxy, ProxyKind,
        ResponseBody, SendError, Timeouts, TlsTcp, Transport, USER_AGENT_VALUE,
    },
    spsc::BytesProducer,
};

const MAX_HEADERS: usize = 256;
/// 最多跳过的 1xx 中间响应数
const MAX_INTERIM: usize = 16;
/// chunk-size 行（含扩展）长度上限
const MAX_CHUNK_LINE: usize = 4096;
const READ_RESERVE: usize = 16 * 1024;
/// 判断连接能否复用时，最多再读这么多剩余正文；超过说明流还远没结束，直接放弃复用
const MAX_DRAIN: usize = 64 << 10;
const TRUNCATED: &str = "连接在响应体结束前关闭（响应被截断）";

#[derive(Debug, Default, Clone, Copy)]
pub struct H1;

impl Transport for H1 {
    const NAME: &'static str = "TCP / HTTP/1.1";
    const SUPPORTS_PROXY: bool = true;

    async fn stream_chat_body(
        &self,
        target: &NetTarget,
        key: &ApiKey,
        body: Bytes,
        prod: &mut BytesProducer,
    ) -> anyhow::Result<()> {
        let t = &target.timeouts;
        let kind = if target.tls { "TLS" } else { "明文" };
        let via = match (&target.unix, &target.proxy) {
            (Some(sock), _) => format!("（经 Unix 套接字 {}）", sock.display()),
            (None, Some(p)) => format!("（经代理 {p}）"),
            (None, None) => String::new(),
        };
        diag!(">>> [TCP] 正在建立 {kind} HTTP/1.1 连接{via}...");
        let conn = tokio::time::timeout(t.connect, connect(target))
            .await
            .map_err(|_| anyhow!("HTTP/1.1 连接超时 ({:?})", t.connect))??;
        diag!(">>> [TCP] HTTP/1.1 连接成功，通道已激活");

        let conn = net::with_total_deadline(t, stream_on(conn, target, key, body, prod)).await?;
        if let Some(c) = conn {
            c.close().await;
        }
        Ok(())
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// 请求行的形式（RFC 9112 §3.2）
enum RequestForm {
    /// `POST /v1/chat/completions`：直连源站，或经代理隧道
    Origin,
    /// `POST http://host:port/v1/chat/completions`：连接通向 HTTP 代理本身，由它转发明文请求；
    /// 代理凭据须随每个请求发送
    Absolute { proxy_auth: Option<HeaderValue> },
}

/// 一条 HTTP/1.1 连接：底层流（明文 TCP 或 TLS）加上已读未用的字节
pub struct H1Conn {
    io: Box<dyn Io>,
    buf: BytesMut,
    /// 上一条响应以 `Keep-Alive: timeout=N` 声明的空闲超时
    keep_alive_timeout: Option<Duration>,
    form: RequestForm,
}

impl H1Conn {
    pub fn plain(tcp: TcpStream) -> Self {
        Self::new(Box::new(tcp))
    }

    pub fn tls(tls: TlsTcp) -> Self {
        Self::new(Box::new(tls))
    }

    /// 已连上 HTTP 代理的明文连接：请求以绝对形式交给代理转发
    fn forward(tcp: TcpStream, proxy_auth: Option<HeaderValue>) -> Self {
        Self { form: RequestForm::Absolute { proxy_auth }, ..Self::plain(tcp) }
    }

    fn new(io: Box<dyn Io>) -> Self {
        Self {
            io,
            buf: BytesMut::with_capacity(READ_RESERVE),
            keep_alive_timeout: None,
            form: RequestForm::Origin,
        }
    }

    /// 服务器声明的 keep-alive 空闲超时（Apache、Node.js 默认 5s，远短于常见的 60s）。
    /// 空闲得比它久的连接多半已被服务器关闭，复用时正好撞上关闭竞态
    pub fn keep_alive_timeout(&self) -> Option<Duration> {
        self.keep_alive_timeout
    }

    /// 空闲连接能否复用：不阻塞地探一次读。对端已关闭（FIN / RST / TLS close_notify），或空闲期间发来了
    /// 任何数据（例如超时前的 408 响应）都不可复用；TLS 握手后的 NewSessionTicket 等消息会被吸收、不产生明文。
    /// 原实现直接在这样的连接上发请求（含 API Key），再靠“未收到任何响应字节”的重试兜底
    pub fn is_reusable(&mut self) -> bool {
        if !self.buf.is_empty() {
            return false;
        }
        let mut cx = Context::from_waker(Waker::noop());
        let mut byte = [0u8; 1];
        let mut rb = ReadBuf::new(&mut byte);
        matches!(Pin::new(&mut self.io).poll_read(&mut cx, &mut rb), Poll::Pending)
    }

    /// 读入更多字节。缓冲区里的旧数据都已交出且对应的 `Bytes` 已释放时，
    /// `reserve` 会原地回收同一块内存，稳态下不再分配
    async fn fill(&mut self) -> io::Result<usize> {
        self.buf.reserve(READ_RESERVE);
        self.io.read_buf(&mut self.buf).await
    }

    /// 尽力优雅关闭（TLS 发送 close_notify），超时即放弃
    pub async fn close(mut self) {
        let _ = tokio::time::timeout(CLOSE_GRACE, self.io.shutdown()).await;
    }
}

/// TLS 参数：(连接器, 证书校验用的服务器名)
type TlsParams = Option<(TlsConnector, ServerName<'static>)>;

fn tls_params(target: &NetTarget) -> anyhow::Result<TlsParams> {
    if !target.tls {
        return Ok(None);
    }
    // 只提供 http/1.1；服务器不支持 ALPN 时同样按 HTTP/1.1 处理
    Ok(Some((net::tls_connector(target, &[b"http/1.1"])?, net::server_name(target)?)))
}

async fn upgrade(tcp: TcpStream, tls: &TlsParams) -> anyhow::Result<H1Conn> {
    let Some((connector, name)) = tls else {
        return Ok(H1Conn::plain(tcp));
    };
    let s = net::tls_handshake(tcp, name.clone(), connector).await?;
    let alpn = s.get_ref().1.alpn_protocol();
    ensure!(
        alpn.is_none_or(|p| p == b"http/1.1"),
        "ALPN 协商出了非 HTTP/1.1 协议: {:?}",
        alpn.map(String::from_utf8_lossy)
    );
    Ok(H1Conn::tls(s))
}

/// 建立连接：直连时对每个候选地址完成 TCP（+ TLS）后再参与竞速，某个地址 TLS 失败会自动换下一个；
/// 配置了代理时先连代理、建隧道（HTTP CONNECT 或 SOCKS5），再在隧道里做 TLS。
/// 例外是 http 目标经 HTTP 代理：不建隧道，返回连向代理本身、以绝对形式发请求的连接。
/// Unix 套接字目标直接连那个文件，不解析、不经代理
pub async fn connect(target: &NetTarget) -> anyhow::Result<H1Conn> {
    if let Some(sock) = &target.unix {
        return unix_connect(sock).await;
    }
    let tls = tls_params(target)?;
    let per_addr = target.timeouts.per_addr;
    let Some(proxy) = &target.proxy else {
        let addrs = net::resolve(&target.host, target.port).await?;
        net::check_cleartext_allowed(target, &addrs)?;
        return net::race_connect(&target.host, addrs, per_addr, Proto::Tcp, move |addr| {
            let tls = tls.clone();
            async move { upgrade(net::tcp_connect(addr).await?, &tls).await }
        })
        .await;
    };

    match via_proxy(target, proxy).await? {
        ViaProxy::Forward(tcp) => Ok(H1Conn::forward(tcp, proxy.auth().cloned())),
        ViaProxy::Tunnel(tcp) => upgrade(tcp, &tls).await,
    }
}

/// 本机进程间的连接：链路不出本机，明文发送 API Key 也不会外泄
#[cfg(unix)]
async fn unix_connect(sock: &Path) -> anyhow::Result<H1Conn> {
    let s = tokio::net::UnixStream::connect(sock)
        .await
        .map_err(|e| anyhow!("连接 Unix 套接字 {} 失败: {e}", sock.display()))?;
    Ok(H1Conn::new(Box::new(s)))
}

#[cfg(not(unix))]
async fn unix_connect(_: &Path) -> anyhow::Result<H1Conn> {
    bail!("此平台不支持 Unix 套接字")
}

/// 经代理拿到的 TCP 连接
enum ViaProxy {
    /// 隧道已建好（HTTP CONNECT 或 SOCKS5），之后的字节直达目标
    Tunnel(TcpStream),
    /// 明文目标经 HTTP 代理：连向代理本身，请求以绝对形式交给它转发
    Forward(TcpStream),
}

/// 连上代理并按目标建好通路。明文策略在连接代理之前检查
async fn via_proxy(target: &NetTarget, proxy: &Proxy) -> anyhow::Result<ViaProxy> {
    let per_addr = target.timeouts.per_addr;
    let dest = match proxy.kind {
        // socks5://：本地解析，最终去向已知，明文策略与直连相同。由代理去连、无法竞速，
        // 优先 IPv4（代理出口未必有 IPv6）
        ProxyKind::Socks5 { remote_dns: false } => {
            let addrs = net::resolve(&target.host, target.port).await?;
            let addr = addrs.iter().copied().find(SocketAddr::is_ipv4).unwrap_or(addrs[0]);
            net::check_cleartext_allowed(target, &[addr])?;
            Dest::Addr(addr)
        }
        // 由代理解析目标主机，无法确认明文请求的最终去向：除非目标本身是内网 IP 字面量，否则需显式放行
        ProxyKind::Http | ProxyKind::Socks5 { remote_dns: true } => {
            ensure!(
                target.tls
                    || target.allow_insecure_http
                    || target.host.parse::<IpAddr>().is_ok_and(net::is_local_ip),
                "拒绝经代理以明文 HTTP 发送 API Key（无法确认最终去向）；请改用 https，\
                 或确认风险后设置 PIPE_ALLOW_INSECURE_HTTP=1"
            );
            Dest::Name(&target.host, target.port)
        }
    };
    let addrs = net::resolve(&proxy.host, proxy.port).await?;
    // 明文请求（含 API Key）在到达代理之前同样一路裸奔：原实现只检查最终目标，
    // `http_proxy` 指向公网代理时，内网目标的密钥照样以明文穿过公网
    net::check_cleartext_allowed(target, &addrs)
        .map_err(|e| anyhow!("{e:#}（明文请求要先经过代理 {proxy}）"))?;
    let mut tcp = net::race_connect(&proxy.host, addrs, per_addr, Proto::Tcp, net::tcp_connect)
        .await
        .map_err(|e| anyhow!("连接代理 {proxy} 失败: {e:#}"))?;
    match proxy.kind {
        ProxyKind::Http if !target.tls => return Ok(ViaProxy::Forward(tcp)),
        ProxyKind::Http => http_tunnel(&mut tcp, proxy, &dest).await?,
        ProxyKind::Socks5 { .. } => socks5_tunnel(&mut tcp, proxy, &dest).await?,
    }
    Ok(ViaProxy::Tunnel(tcp))
}

/// 经代理建好通往 https 目标的隧道，返回隧道内的 TCP 流（之后由调用方做 TLS）。供 HTTP/2 传输使用
pub(crate) async fn proxy_tunnel(target: &NetTarget, proxy: &Proxy) -> anyhow::Result<TcpStream> {
    ensure!(target.tls, "只有 https 目标经代理时才建隧道");
    match via_proxy(target, proxy).await? {
        ViaProxy::Tunnel(tcp) => Ok(tcp),
        ViaProxy::Forward(_) => bail!("https 目标经代理时应建隧道"),
    }
}

/// 隧道目的地：交给代理解析的主机名，或已在本地解析好的地址
enum Dest<'a> {
    Name(&'a str, u16),
    Addr(SocketAddr),
}

impl fmt::Display for Dest<'_> {
    /// 总是带端口的 `host:port`（IPv6 加方括号），即 CONNECT 请求目标的写法
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(h, p) if h.contains(':') => write!(f, "[{h}]:{p}"),
            Self::Name(h, p) => write!(f, "{h}:{p}"),
            Self::Addr(a) => write!(f, "{a}"),
        }
    }
}

/// SOCKS5 握手（RFC 1928）：协商认证方式（RFC 1929 用户名/密码），发 CONNECT，等到成功应答。
/// 每一步都按长度精确读取，不会多读走隧道里的数据
async fn socks5_tunnel<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    proxy: &Proxy,
    dest: &Dest<'_>,
) -> anyhow::Result<()> {
    const VER: u8 = 5;
    let io_err = |e: io::Error| anyhow!("与 SOCKS5 代理握手失败: {e}");
    let cred = proxy.socks_auth();
    // 0x00 无需认证；0x02 用户名/密码
    let hello: &[u8] = if cred.is_some() { &[VER, 2, 0x00, 0x02] } else { &[VER, 1, 0x00] };
    s.write_all(hello).await.map_err(io_err)?;
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await.map_err(io_err)?;
    ensure!(r[0] == VER, "代理不是 SOCKS5 服务（版本号 {}）", r[0]);
    match (r[1], cred) {
        (0x00, _) => {}
        (0x02, Some((user, pass))) => {
            // 长度已在解析代理地址时校验（1~255 / 0~255）
            let mut msg = Zeroizing::new(Vec::with_capacity(3 + user.len() + pass.len()));
            msg.push(1);
            msg.push(user.len() as u8);
            msg.extend_from_slice(user);
            msg.push(pass.len() as u8);
            msg.extend_from_slice(pass);
            s.write_all(&msg).await.map_err(io_err)?;
            drop(msg);
            s.read_exact(&mut r).await.map_err(io_err)?;
            ensure!(r[1] == 0, "SOCKS5 代理认证失败：凭据被拒绝");
        }
        (0xFF, None) => bail!("SOCKS5 代理需要认证：请在代理地址中提供 user:pass@"),
        (0xFF, Some(_)) => bail!("SOCKS5 代理不接受用户名/密码认证"),
        (m, _) => bail!("SOCKS5 代理选择了未提供的认证方式 0x{m:02x}"),
    }

    // CONNECT：VER CMD=1 RSV ATYP DST.ADDR DST.PORT
    let mut req = Vec::with_capacity(4 + 1 + 255 + 2);
    req.extend_from_slice(&[VER, 0x01, 0x00]);
    let ip = match *dest {
        Dest::Addr(a) => Ok(a),
        Dest::Name(h, p) => h.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, p)).map_err(|_| (h, p)),
    };
    let port = match ip {
        Ok(SocketAddr::V4(a)) => {
            req.push(0x01);
            req.extend_from_slice(&a.ip().octets());
            a.port()
        }
        Ok(SocketAddr::V6(a)) => {
            req.push(0x04);
            req.extend_from_slice(&a.ip().octets());
            a.port()
        }
        Err((h, p)) => {
            ensure!(h.len() <= 255, "主机名过长，SOCKS5 无法表示");
            req.push(0x03);
            req.push(h.len() as u8);
            req.extend_from_slice(h.as_bytes());
            p
        }
    };
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).await.map_err(io_err)?;

    // 应答：VER REP RSV ATYP BND.ADDR BND.PORT；绑定地址对客户端无用，按类型读掉
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await.map_err(io_err)?;
    ensure!(head[0] == VER, "SOCKS5 应答版本号无效: {}", head[0]);
    if head[1] != 0 {
        bail!("SOCKS5 代理拒绝建立到 {dest} 的连接：{}", socks5_reply(head[1]));
    }
    let addr_len = match head[3] {
        0x01 => 4,
        0x04 => 16,
        0x03 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await.map_err(io_err)?;
            usize::from(l[0])
        }
        t => bail!("SOCKS5 应答地址类型无效: {t}"),
    };
    let mut rest = [0u8; 255 + 2];
    s.read_exact(&mut rest[..addr_len + 2]).await.map_err(io_err)?;
    Ok(())
}

fn socks5_reply(code: u8) -> &'static str {
    match code {
        0x01 => "一般性失败",
        0x02 => "代理规则不允许",
        0x03 => "网络不可达",
        0x04 => "主机不可达",
        0x05 => "连接被拒绝",
        0x06 => "TTL 已过期",
        0x07 => "不支持 CONNECT 命令",
        0x08 => "不支持该地址类型",
        _ => "未知错误",
    }
}

/// 发送 CONNECT 并等到 2xx。隧道建立前代理不应多发任何字节（TLS 与 HTTP 都是客户端先说话）
async fn http_tunnel<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    proxy: &Proxy,
    dest: &Dest<'_>,
) -> anyhow::Result<()> {
    let host_port = dest.to_string();
    let host_port = host_port.as_str();
    let mut req = Zeroizing::new(Vec::with_capacity(
        256 + proxy.auth().map_or(0, HeaderValue::len) + 2 * host_port.len(),
    ));
    for part in [
        "CONNECT ", host_port, " HTTP/1.1\r\nHost: ", host_port,
        "\r\nUser-Agent: ", USER_AGENT_VALUE, "\r\nProxy-Connection: Keep-Alive\r\n",
    ] {
        req.extend_from_slice(part.as_bytes());
    }
    if let Some(auth) = proxy.auth() {
        req.extend_from_slice(b"Proxy-Authorization: ");
        req.extend_from_slice(auth.as_bytes());
        req.extend_from_slice(b"\r\n");
    }
    req.extend_from_slice(b"\r\n");
    s.write_all(&req).await.map_err(|e| anyhow!("向代理发送 CONNECT 失败: {e}"))?;
    drop(req);

    let mut buf = BytesMut::with_capacity(4096);
    for _ in 0..=MAX_INTERIM {
        let mut scan = HeadScan::default();
        let end = loop {
            let end = scan.find_end(&mut buf);
            ensure!(
                end.unwrap_or(buf.len()) <= MAX_RESPONSE_HEADER_BYTES as usize,
                "代理响应头过长"
            );
            if let Some(end) = end {
                break end;
            }
            ensure!(s.read_buf(&mut buf).await? != 0, "代理在响应 CONNECT 之前关闭了连接");
        };
        // 2xx 的 CONNECT 响应没有消息体，按 HEAD 语义解析
        let head = parse_head(&buf.split_to(end), true)?;
        let status = head.status;
        if status.is_informational() {
            continue;
        }
        if status.is_success() {
            ensure!(buf.is_empty(), "代理在隧道建立前发送了多余数据");
            return Ok(());
        }
        if status == StatusCode::PROXY_AUTHENTICATION_REQUIRED {
            return Err(proxy_auth_error(proxy.auth().is_some()));
        }
        bail!("代理拒绝建立到 {host_port} 的隧道：HTTP {status}");
    }
    bail!("代理返回的中间响应过多")
}

fn proxy_auth_error(sent_credentials: bool) -> anyhow::Error {
    anyhow!(
        "代理需要认证（407）：{}",
        if sent_credentials { "凭据被拒绝" } else { "请在代理地址中提供 user:pass@" }
    )
}

/// `content-type` → `Content-Type`。部分老旧服务器与中间设备按大小写敏感处理字段名
fn push_title_case(out: &mut Vec<u8>, name: &str) {
    let mut up = true;
    for &b in name.as_bytes() {
        out.push(if up { b.to_ascii_uppercase() } else { b });
        up = b == b'-';
    }
}

/// 序列化请求。缓冲区含 Bearer 密钥（及代理凭据）：精确预留容量（扩容会留下未清零的旧分配），用后清零。
/// 字段值由 `http::HeaderValue` 保证不含 CR/LF，不会发生头注入。
fn encode_request(
    req: &Request<()>,
    body: &[u8],
    form: &RequestForm,
) -> anyhow::Result<Zeroizing<Vec<u8>>> {
    const VERSION: &[u8] = b" HTTP/1.1\r\n";
    // 显式声明 keep-alive：对 HTTP/1.1 是默认值，但能让只懂 HTTP/1.0 的代理/服务器保持连接
    const KEEP_ALIVE: &[u8] = b"Connection: keep-alive\r\n";
    const PROXY_AUTH: &[u8] = b"Proxy-Authorization: ";
    let uri = req.uri();
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let authority = uri.authority().ok_or_else(|| anyhow!("请求 URI 缺少主机"))?.as_str();
    let method = req.method().as_str();
    let headers = || req.headers().iter().filter(|(k, _)| *k != HOST && *k != CONNECTION);
    // 绝对形式：`scheme://authority` 写在路径之前（RFC 9112 §3.2.2），Host 仍须与之一致
    let (scheme, proxy_auth) = match form {
        RequestForm::Origin => (None, None),
        RequestForm::Absolute { proxy_auth } => (Some(uri.scheme_str().unwrap_or("http")), proxy_auth.as_ref()),
    };

    let len = method.len()
        + 1
        + scheme.map_or(0, |s| s.len() + "://".len() + authority.len())
        + path.len()
        + VERSION.len()
        + "Host: \r\n".len()
        + authority.len()
        + KEEP_ALIVE.len()
        + proxy_auth.map_or(0, |v| PROXY_AUTH.len() + v.len() + 2)
        + headers().map(|(k, v)| k.as_str().len() + 2 + v.len() + 2).sum::<usize>()
        + 2
        + body.len();
    let mut out = Zeroizing::new(Vec::with_capacity(len));
    out.extend_from_slice(method.as_bytes());
    out.push(b' ');
    if let Some(s) = scheme {
        out.extend_from_slice(s.as_bytes());
        out.extend_from_slice(b"://");
        out.extend_from_slice(authority.as_bytes());
    }
    out.extend_from_slice(path.as_bytes());
    out.extend_from_slice(VERSION);
    out.extend_from_slice(b"Host: ");
    out.extend_from_slice(authority.as_bytes());
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(KEEP_ALIVE);
    if let Some(v) = proxy_auth {
        out.extend_from_slice(PROXY_AUTH);
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    for (k, v) in headers() {
        push_title_case(&mut out, k.as_str());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    debug_assert_eq!(out.len(), len, "预留容量必须精确");
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    Empty,
    Length(u64),
    Chunked,
    /// 读到连接关闭为止（不可复用）
    Close,
}

#[derive(Debug)]
struct Head {
    status: StatusCode,
    headers: HeaderMap,
    framing: Framing,
    keep_alive: bool,
    keep_alive_timeout: Option<Duration>,
}

/// `Keep-Alive: timeout=5, max=100`（RFC 2068 §19.7.1；Apache、Node.js、nginx 都会发）中的空闲超时
fn keep_alive_timeout(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get_all("keep-alive")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .find_map(|param| {
            let (k, v) = param.split_once('=')?;
            if !k.trim().eq_ignore_ascii_case("timeout") {
                return None;
            }
            v.trim().trim_matches('"').parse::<u64>().ok()
        })
        .map(Duration::from_secs)
}

/// 增量查找响应头的结束位置（空行之后）。容忍只用 LF 的行尾，以及上一条消息之后多出的空行（RFC 9112 §2.2）。
///
/// 记住扫到的位置，每次只扫新到的字节：原实现每读一次都从头扫描，
/// 服务器（或中间人）把 64KB 的头部逐字节慢慢吐出来时，总开销是 O(n²)。
/// 扫描位置与行首分开记录：只记行首时，首行迟迟不结束（一个超长状态行）仍会每次从头扫
#[derive(Default)]
struct HeadScan {
    /// 尚未结束的那一行的行首
    line_start: usize,
    /// 已查找过换行符的前缀长度
    scanned: usize,
}

impl HeadScan {
    /// 返回响应头（含结尾空行）的长度
    fn find_end(&mut self, buf: &mut BytesMut) -> Option<usize> {
        if self.scanned == 0 {
            // 还没有扫到任何非空行字节：开头的空行是上一条消息的残留
            skip_blank_lines(buf);
        }
        let base = self.scanned;
        let mut start = self.line_start;
        for i in memchr::memchr_iter(b'\n', &buf[base..]) {
            let i = base + i;
            if matches!(&buf[start..i], b"" | b"\r") {
                *self = Self::default();
                return Some(i + 1);
            }
            start = i + 1;
        }
        self.line_start = start;
        self.scanned = buf.len();
        None
    }
}

fn skip_blank_lines(buf: &mut BytesMut) {
    let n = buf.iter().take_while(|b| matches!(b, b'\r' | b'\n')).count();
    if n != 0 {
        let _ = buf.split_to(n);
    }
}

fn tokens(headers: &HeaderMap, name: &HeaderName) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    for v in headers.get_all(name) {
        let s = v.to_str().map_err(|_| anyhow!("{name} 含非 ASCII 字符"))?;
        out.extend(
            s.split(',')
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty()),
        );
    }
    Ok(out)
}

/// 决定消息边界或连接去留的字段：值非法时必须报错，不能静默跳过
fn is_framing_field(name: &[u8]) -> bool {
    [&b"content-length"[..], b"transfer-encoding", b"connection"]
        .iter()
        .any(|f| name.eq_ignore_ascii_case(f))
}

fn parse_head(raw: &[u8], no_body: bool) -> anyhow::Result<Head> {
    let mut lines = raw
        .split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l));

    // 状态行：HTTP/1.x SP 3DIGIT [SP reason]
    let status_line = lines.next().unwrap_or_default();
    let v11 = match status_line.get(..9) {
        Some([b'H', b'T', b'T', b'P', b'/', b'1', b'.', minor, b' ']) if minor.is_ascii_digit() => {
            *minor != b'0'
        }
        _ => bail!(
            "不是 HTTP/1.x 响应: {:?}",
            String::from_utf8_lossy(&status_line[..status_line.len().min(64)])
        ),
    };
    let code = status_line[9..].trim_ascii_start();
    ensure!(
        code.len() >= 3
            && code[..3].iter().all(u8::is_ascii_digit)
            && code.get(3).is_none_or(|b| matches!(b, b' ' | b'\t')),
        "状态行无效"
    );
    let status = StatusCode::from_bytes(&code[..3]).map_err(|_| anyhow!("状态码无效"))?;
    ensure!((100..600).contains(&status.as_u16()), "状态码超出范围: {status}");

    // 先切出 (字段名, 值)，展开 obs-fold；只有被续行的字段才会分配
    let mut fields: Vec<(&[u8], Cow<'_, [u8]>)> = Vec::new();
    // 定界字段名与冒号之间有空白（`Transfer-Encoding : chunked`）：RFC 9112 §5.1 禁止，是经典的请求走私手法。
    // 各实现对它的理解不一，中间设备可能另行定界：本条照常解码，但之后不再复用连接
    let mut ws_before_colon = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if matches!(line[0], b' ' | b'\t') {
            if let Some((_, v)) = fields.last_mut() {
                let v = v.to_mut();
                v.push(b' ');
                v.extend_from_slice(line.trim_ascii());
            }
            continue;
        }
        // 没有冒号的垃圾行直接忽略（浏览器与 curl 的做法）
        let Some(colon) = memchr::memchr(b':', line) else { continue };
        let name = line[..colon].trim_ascii_end();
        ws_before_colon |= name.len() != colon && is_framing_field(name);
        fields.push((name, Cow::Borrowed(line[colon + 1..].trim_ascii())));
    }
    ensure!(fields.len() <= MAX_HEADERS, "响应头字段过多（上限 {MAX_HEADERS}）");

    let mut headers = HeaderMap::with_capacity(fields.len());
    for (name, value) in fields {
        let critical = is_framing_field(name);
        match (HeaderName::from_bytes(name), HeaderValue::from_bytes(&value)) {
            (Ok(n), Ok(v)) => {
                headers.append(n, v);
            }
            _ if critical => bail!("响应头 {} 的值非法", String::from_utf8_lossy(name)),
            // 非关键字段名/值非法：跳过该字段而不是让整个响应失败
            _ => {}
        }
    }

    // identity 是已废弃的“无编码”，等同于没有
    let te: Vec<String> = tokens(&headers, &TRANSFER_ENCODING)?
        .into_iter()
        .filter(|c| c != "identity")
        .collect();
    let has_cl = headers.contains_key(CONTENT_LENGTH);
    let framing = if no_body
        || status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED
    {
        Framing::Empty
    } else if !te.is_empty() {
        // 不解压：请求已声明 Accept-Encoding: identity，gzip 等传输编码说明对端不守约
        ensure!(te == ["chunked"], "不支持的传输编码: {}", te.join(", "));
        Framing::Chunked
    } else if has_cl {
        let lens = tokens(&headers, &CONTENT_LENGTH)?;
        let first = lens.first().ok_or_else(|| anyhow!("Content-Length 为空"))?;
        ensure!(lens.iter().all(|l| l == first), "多个 Content-Length 互相矛盾");
        ensure!(
            first.len() <= 19 && first.bytes().all(|b| b.is_ascii_digit()),
            "Content-Length 无效: {first}"
        );
        Framing::Length(first.parse()?)
    } else {
        Framing::Close
    };

    let conn = tokens(&headers, &CONNECTION)?;
    let wants = |t: &str| conn.iter().any(|c| c == t);
    let keep_alive = (if v11 { !wants("close") } else { wants("keep-alive") })
        && framing != Framing::Close
        // TE 与 CL 并存、或 HTTP/1.0 携带 TE，属于可疑定界：本次按 chunked 读完，但之后不再复用
        && !(!te.is_empty() && (has_cl || !v11))
        && !ws_before_colon;
    let keep_alive_timeout = keep_alive_timeout(&headers);

    Ok(Head { status, headers, framing, keep_alive, keep_alive_timeout })
}

/// 读取最终响应头（跳过 1xx）。在收到任何响应字节之前连接就断开且连接是复用来的，归为可重试
async fn read_head(conn: &mut H1Conn, no_body: bool, reused: bool) -> Result<Head, SendError> {
    let fail = SendError::Failed;
    let mut seen_any = false;
    for _ in 0..=MAX_INTERIM {
        let mut scan = HeadScan::default();
        let end = loop {
            // 结束标记可能与超长头部在同一次读取中到达：找到结尾后同样要检查长度
            let end = scan.find_end(&mut conn.buf);
            if end.unwrap_or(conn.buf.len()) > MAX_RESPONSE_HEADER_BYTES as usize {
                return Err(fail(anyhow!("响应头超过上限（{MAX_RESPONSE_HEADER_BYTES} 字节）")));
            }
            if let Some(end) = end {
                break end;
            }
            let stale = !seen_any && conn.buf.is_empty() && reused;
            let n = match conn.fill().await {
                Ok(n) => n,
                Err(e) if stale => {
                    return Err(SendError::Unprocessed(anyhow!("复用的连接已失效: {e}")));
                }
                Err(e) => return Err(fail(anyhow!("读取响应头失败: {e}"))),
            };
            if n == 0 {
                let e = anyhow!("连接在收到完整响应头之前被关闭");
                return Err(if stale { SendError::Unprocessed(e) } else { fail(e) });
            }
            seen_any = true;
        };
        let raw = conn.buf.split_to(end);
        let head = parse_head(&raw, no_body).map_err(fail)?;
        if head.status == StatusCode::SWITCHING_PROTOCOLS {
            return Err(fail(anyhow!("服务器意外切换协议（101），未请求升级")));
        }
        if !head.status.is_informational() {
            return Ok(head);
        }
    }
    Err(fail(anyhow!("服务器返回的 1xx 中间响应过多")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyState {
    Length(u64),
    ChunkSize,
    ChunkData(u64),
    ChunkDataEnd,
    /// 已读 trailer 字节数
    Trailers(usize),
    Close,
    Done,
}

pub struct H1Body {
    conn: H1Conn,
    state: BodyState,
    keep_alive: bool,
    keep_alive_timeout: Option<Duration>,
}

/// chunk-size [ BWS ";" chunk-ext ]。只认 1~16 位十六进制（`from_str_radix` 会接受 `+` 前缀），
/// 两侧空白宽容处理
fn parse_chunk_size(line: &[u8]) -> anyhow::Result<u64> {
    let size = memchr::memchr(b';', line).map_or(line, |i| &line[..i]).trim_ascii();
    ensure!(
        (1..=16).contains(&size.len()) && size.iter().all(u8::is_ascii_hexdigit),
        "chunk 大小无效: {:?}",
        String::from_utf8_lossy(&line[..line.len().min(32)])
    );
    // 已校验为纯十六进制 ASCII
    Ok(u64::from_str_radix(std::str::from_utf8(size)?, 16)?)
}

impl H1Body {
    fn new(conn: H1Conn, head: &Head) -> Self {
        let state = match head.framing {
            Framing::Empty | Framing::Length(0) => BodyState::Done,
            Framing::Length(n) => BodyState::Length(n),
            Framing::Chunked => BodyState::ChunkSize,
            Framing::Close => BodyState::Close,
        };
        Self { conn, state, keep_alive: head.keep_alive, keep_alive_timeout: head.keep_alive_timeout }
    }

    async fn fill_or_truncated(&mut self) -> anyhow::Result<()> {
        match self.conn.fill().await {
            Ok(0) => bail!(TRUNCATED),
            Ok(_) => Ok(()),
            // TLS 对端不发 close_notify 就断开：有明确定界（长度 / 分块）时同样是截断，
            // 不要把 rustls 的底层错误原样抛给用户
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => bail!(TRUNCATED),
            Err(e) => Err(e.into()),
        }
    }

    /// 读一行（去掉 LF 与可选的 CR）
    async fn read_line(&mut self, max: usize) -> anyhow::Result<BytesMut> {
        loop {
            if let Some(i) = memchr::memchr(b'\n', &self.conn.buf) {
                let mut line = self.conn.buf.split_to(i + 1);
                line.truncate(i);
                if line.last() == Some(&b'\r') {
                    line.truncate(i - 1);
                }
                return Ok(line);
            }
            ensure!(self.conn.buf.len() <= max, "chunked 编码行过长");
            self.fill_or_truncated().await?;
        }
    }

    /// 取出至多 `rem` 字节已缓冲的正文（缓冲区空时先读）
    async fn take(&mut self, rem: u64) -> anyhow::Result<Bytes> {
        if self.conn.buf.is_empty() {
            self.fill_or_truncated().await?;
        }
        let n = rem.min(self.conn.buf.len() as u64) as usize;
        Ok(self.conn.buf.split_to(n).freeze())
    }

    /// 消息体是否已完整读完
    pub fn is_complete(&self) -> bool {
        self.state == BodyState::Done
    }

    /// 在 `within` 内读完剩余正文（SSE 收到 [DONE] 后通常只剩 chunked 结束标记）。
    /// 读完、缓冲区无多余字节、且允许 keep-alive 时交还连接以便复用
    pub async fn into_reusable(mut self, within: Duration) -> Option<H1Conn> {
        if !self.keep_alive {
            return None;
        }
        if !net::drain_body(&mut self, within, MAX_DRAIN).await || !self.conn.buf.is_empty() {
            return None;
        }
        self.conn.keep_alive_timeout = self.keep_alive_timeout;
        Some(self.conn)
    }
}

impl ResponseBody for H1Body {
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Bytes>> {
        loop {
            match self.state {
                BodyState::Done => return Ok(None),
                BodyState::Length(rem) => {
                    let b = self.take(rem).await?;
                    let rem = rem - b.len() as u64;
                    self.state = if rem == 0 { BodyState::Done } else { BodyState::Length(rem) };
                    return Ok(Some(b));
                }
                BodyState::Close => {
                    if self.conn.buf.is_empty() {
                        match self.conn.fill().await {
                            Ok(0) => {}
                            Ok(_) => return Ok(Some(self.conn.buf.split().freeze())),
                            // 大量服务器关闭 TLS 前不发 close_notify。这里只在“读到关闭为止”的定界下宽容，
                            // 截断仍会被上层发现：SSE 要求 [DONE]，JSON 不完整会解析失败
                            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {}
                            Err(e) => return Err(e.into()),
                        }
                        self.state = BodyState::Done;
                        return Ok(None);
                    }
                    return Ok(Some(self.conn.buf.split().freeze()));
                }
                BodyState::ChunkSize => {
                    let line = self.read_line(MAX_CHUNK_LINE).await?;
                    let size = parse_chunk_size(&line)?;
                    self.state = if size == 0 { BodyState::Trailers(0) } else { BodyState::ChunkData(size) };
                }
                BodyState::ChunkData(rem) => {
                    let b = self.take(rem).await?;
                    let rem = rem - b.len() as u64;
                    self.state = if rem == 0 { BodyState::ChunkDataEnd } else { BodyState::ChunkData(rem) };
                    return Ok(Some(b));
                }
                BodyState::ChunkDataEnd => {
                    let line = self.read_line(2).await?;
                    ensure!(line.is_empty(), "chunk 数据之后缺少 CRLF");
                    self.state = BodyState::ChunkSize;
                }
                BodyState::Trailers(seen) => {
                    let max = MAX_RESPONSE_HEADER_BYTES as usize;
                    let line = self.read_line(max.saturating_sub(seen)).await?;
                    if line.is_empty() {
                        self.state = BodyState::Done;
                        return Ok(None);
                    }
                    let seen = seen + line.len() + 2;
                    ensure!(seen <= max, "trailer 超过上限");
                    self.state = BodyState::Trailers(seen);
                }
            }
        }
    }
}

/// 发出请求并读到最终响应头。`reused` 表示连接来自连接池（决定失败能否安全重试）
pub async fn send(
    mut conn: H1Conn,
    req: &Request<()>,
    body: &[u8],
    t: &Timeouts,
    reused: bool,
) -> Result<(StatusCode, HeaderMap, H1Body), SendError> {
    let wire = encode_request(req, body, &conn.form).map_err(SendError::Failed)?;
    let no_body = req.method() == Method::HEAD;
    net::within_header_timeout(t, async move {
        let write = async {
            conn.io.write_all(&wire).await?;
            conn.io.flush().await
        };
        let written = write.await;
        drop(wire);
        let head = match written {
            Ok(()) => read_head(&mut conn, no_body, reused).await?,
            // 复用的连接写不进去：多半是对端早已关闭了空闲连接，请求没有送达
            Err(e) if reused => return Err(SendError::Unprocessed(anyhow!("发送请求失败: {e}"))),
            // 服务器可能没读完请求体就先给出响应（413 请求体过大、401 密钥无效……）并关闭连接，
            // 写入随之以 EPIPE / ECONNRESET 失败。已经到达的响应远比“Broken pipe”有用：尽力把它读出来
            Err(e) => match tokio::time::timeout(t.err_body, read_head(&mut conn, no_body, false)).await {
                // 请求没有发完，这条连接不能再复用
                Ok(Ok(head)) => Head { keep_alive: false, ..head },
                _ => return Err(SendError::Failed(anyhow!("发送请求失败: {e}"))),
            },
        };
        // 复用的连接上收到 408：服务器空闲超时、没有处理这个请求（RFC 9110 §15.5.9），可换新连接重发
        if reused && head.status == StatusCode::REQUEST_TIMEOUT {
            return Err(SendError::Unprocessed(anyhow!("复用的连接已被服务器超时关闭（408）")));
        }
        // 经代理转发时 407 来自代理而不是源站：与 CONNECT 隧道给出同样明确的提示
        if head.status == StatusCode::PROXY_AUTHENTICATION_REQUIRED
            && let RequestForm::Absolute { proxy_auth } = &conn.form
        {
            return Err(SendError::Failed(proxy_auth_error(proxy_auth.is_some())));
        }
        let body = H1Body::new(conn, &head);
        Ok((head.status, head.headers, body))
    })
    .await
}

/// 在给定连接上完成一次流式聊天；正常结束且连接可复用时交还连接
pub async fn stream_on(
    conn: H1Conn,
    target: &NetTarget,
    key: &ApiKey,
    body: Bytes,
    prod: &mut BytesProducer,
) -> anyhow::Result<Option<H1Conn>> {
    let t = &target.timeouts;
    let req = target.chat_request_with(key, body.len())?;
    let (status, headers, mut rb) = send(conn, &req, &body, t, false).await?;
    net::check_response(status, &headers, &mut rb, t).await?;
    net::pump_sse(&mut rb, prod, t, target.show_reasoning).await?;
    Ok(rb.into_reusable(CLOSE_GRACE).await)
}

#[cfg(test)]
#[path = "h1_test.rs"]
mod tests;
