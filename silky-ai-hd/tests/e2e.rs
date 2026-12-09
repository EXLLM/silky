//! 端到端测试：本地自签名证书起真实的 HTTP/1.1（明文与 TLS 1.2/1.3、经 CONNECT 代理）、HTTP/2（TCP+TLS）与 HTTP/3（QUIC）服务器，
//! 客户端走与生产完全相同的路径（竞速连接 → TLS 校验 → 请求 → SSE → SPSC 环 → UI 缓冲）。

use std::{
    future::poll_fn,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use bytes::{Buf, Bytes, BytesMut};
use http::{Request, Response, StatusCode};
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use stream_pipe::{
    app::{Job, spawn_net_thread},
    client::{ChatJob, NetClient, StreamState, Wire},
    net::{ApiKey, NetTarget, PAYLOAD, Proxy, Timeouts, Transport},
    spsc::byte_spsc_channel_for_thread,
    transport::{h1::H1, h2::H2, h3::H3},
    ui::ChatBuffer,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const KEY: &str = "sk-test-123";
const BIG_EVENTS: usize = 6000;
const BIG_EVENT_LEN: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    /// 6MB 正文（超过 4MB 单流接收窗口），以 [DONE] 结束。
    Big,
    NotSse,
    Unauthorized,
    /// 正常事件后直接关闭流，没有 [DONE]。
    Truncated,
    /// 每 50ms 推一个事件，永不结束。
    Trickle,
    /// 推一个事件后静默。
    Stall,
    /// [DONE] 之后过一会儿才发出剩余字节（一行 SSE 注释）并结束流：流结束标记晚于 [DONE] 到达
    TailAfterDone,
    /// 推一个无法解析的事件后保持流打开：客户端因解码出错提前放弃响应体
    BadEvent,
}

fn big_text() -> String {
    (0..BIG_EVENTS)
        .map(|i| {
            char::from(b'a' + (i % 26) as u8)
                .to_string()
                .repeat(BIG_EVENT_LEN)
        })
        .collect()
}

fn event(content: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\n")
}

/// 校验请求；不符合预期时返回 400 及原因，让客户端侧断言能看到具体问题。
fn check_request(req: &Request<()>, body: &[u8]) -> Result<(), String> {
    let h = req.headers();
    let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("");
    if req.method() != http::Method::POST || req.uri().path() != "/v1/chat/completions" {
        return Err(format!("bad target {} {}", req.method(), req.uri()));
    }
    if get("authorization") != format!("Bearer {KEY}") {
        return Err("bad authorization".into());
    }
    if get("content-type") != "application/json" || get("accept") != "text/event-stream" {
        return Err("bad content headers".into());
    }
    if get("accept-encoding") != "identity" {
        return Err("missing accept-encoding: identity".into());
    }
    if body != PAYLOAD {
        return Err(format!("bad body: {:?}", String::from_utf8_lossy(body)));
    }
    Ok(())
}

/// 服务端的响应计划：状态码、content-type、若干数据块、各块之间的间隔、是否最终结束流。
struct Plan {
    status: StatusCode,
    content_type: &'static str,
    chunks: Box<dyn Iterator<Item = Bytes> + Send>,
    gap: Duration,
    /// 发完后保持流打开、不再发送任何数据。
    hang: bool,
}

fn plan(scenario: Scenario, verdict: Result<(), String>) -> Plan {
    let once = |s: String| -> Box<dyn Iterator<Item = Bytes> + Send> {
        Box::new(std::iter::once(Bytes::from(s)))
    };
    if let Err(why) = verdict {
        return Plan {
            status: StatusCode::BAD_REQUEST,
            content_type: "text/plain",
            chunks: once(why),
            gap: Duration::ZERO,
            hang: false,
        };
    }
    let sse = "text/event-stream";
    match scenario {
        Scenario::Big => {
            let mut body = String::with_capacity(BIG_EVENTS * (BIG_EVENT_LEN + 64));
            for i in 0..BIG_EVENTS {
                body.push_str(&event(
                    &char::from(b'a' + (i % 26) as u8)
                        .to_string()
                        .repeat(BIG_EVENT_LEN),
                ));
            }
            body.push_str("data: [DONE]\n\n");
            let body = Bytes::from(body);
            let pieces: Vec<Bytes> = (0..body.len())
                .step_by(16 * 1024)
                .map(|i| body.slice(i..(i + 16 * 1024).min(body.len())))
                .collect();
            Plan {
                status: StatusCode::OK,
                content_type: sse,
                chunks: Box::new(pieces.into_iter()),
                gap: Duration::ZERO,
                hang: false,
            }
        }
        Scenario::NotSse => Plan {
            status: StatusCode::OK,
            content_type: "application/json",
            chunks: once(r#"{"error":{"message":"quota exceeded"}}"#.into()),
            gap: Duration::ZERO,
            hang: false,
        },
        Scenario::Unauthorized => Plan {
            status: StatusCode::UNAUTHORIZED,
            content_type: "application/json",
            chunks: once(r#"{"error":"invalid key"}"#.into()),
            gap: Duration::ZERO,
            hang: false,
        },
        Scenario::Truncated => Plan {
            status: StatusCode::OK,
            content_type: sse,
            chunks: once(event("part")),
            gap: Duration::ZERO,
            hang: false,
        },
        Scenario::Trickle => Plan {
            status: StatusCode::OK,
            content_type: sse,
            chunks: Box::new(std::iter::repeat_with(|| Bytes::from(event("t")))),
            gap: Duration::from_millis(50),
            hang: false,
        },
        Scenario::Stall => Plan {
            status: StatusCode::OK,
            content_type: sse,
            chunks: once(event("s")),
            gap: Duration::ZERO,
            hang: true,
        },
        Scenario::TailAfterDone => Plan {
            status: StatusCode::OK,
            content_type: sse,
            chunks: Box::new(
                [event("a") + "data: [DONE]\n\n", ": tail\n\n".to_owned()].into_iter().map(Bytes::from),
            ),
            gap: Duration::from_millis(30),
            hang: false,
        },
        Scenario::BadEvent => Plan {
            status: StatusCode::OK,
            content_type: sse,
            chunks: once("data: {not json}\n\n".to_owned()),
            gap: Duration::ZERO,
            hang: true,
        },
    }
}

fn response(p: &Plan) -> Response<()> {
    Response::builder()
        .status(p.status)
        .header("content-type", p.content_type)
        .body(())
        .unwrap()
}

struct Tls {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
}

fn self_signed() -> Tls {
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    Tls {
        cert: ck.cert.der().clone(),
        key: ck.key_pair.serialize_der(),
    }
}

fn server_tls(tls: &Tls, alpn: &[u8]) -> rustls::ServerConfig {
    server_tls_versions(tls, alpn, &[&rustls::version::TLS13])
}

fn server_tls_versions(
    tls: &Tls,
    alpn: &[u8],
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> rustls::ServerConfig {
    let mut cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(versions)
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![tls.cert.clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(tls.key.clone())),
    )
    .unwrap();
    if !alpn.is_empty() {
        cfg.alpn_protocols = vec![alpn.to_vec()];
    }
    cfg
}

fn server_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// HTTP/2 测试服务器：严格按对端流控窗口发送，客户端若不归还额度会停在 poll_capacity
async fn serve_h2(listener: tokio::net::TcpListener, tls: rustls::ServerConfig, sc: Scenario, accepts: Arc<AtomicUsize>) {
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            return;
        };
        accepts.fetch_add(1, Ordering::SeqCst);
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            let Ok(tls) = acceptor.accept(tcp).await else {
                return;
            };
            let Ok(mut conn) = h2::server::handshake(tls).await else {
                return;
            };
            while let Some(Ok((req, mut respond))) = conn.accept().await {
                tokio::spawn(async move {
                    let (parts, mut body) = req.into_parts();
                    let mut got = BytesMut::new();
                    while let Some(Ok(d)) = body.data().await {
                        let _ = body.flow_control().release_capacity(d.len());
                        got.extend_from_slice(&d);
                    }
                    let req = Request::from_parts(parts, ());
                    let mut p = plan(sc, check_request(&req, &got));
                    let Ok(mut send) = respond.send_response(response(&p), false) else {
                        return;
                    };
                    for mut data in p.chunks.by_ref() {
                        while !data.is_empty() {
                            send.reserve_capacity(data.len());
                            let Some(Ok(cap)) = poll_fn(|cx| send.poll_capacity(cx)).await else {
                                return;
                            };
                            let n = cap.min(data.len());
                            if send.send_data(data.split_to(n), false).is_err() {
                                return;
                            }
                        }
                        if !p.gap.is_zero() {
                            tokio::time::sleep(p.gap).await;
                        }
                    }
                    if p.hang {
                        std::future::pending::<()>().await;
                    }
                    let _ = send.send_data(Bytes::new(), true);
                });
            }
        });
    }
}

/// 起 HTTP/2 服务器（`alpn` 为空表示不协商 ALPN），返回 (运行时守卫, 端口, 信任根, 连接数)
fn start_h2(sc: Scenario, alpn: &'static [u8]) -> (tokio::runtime::Runtime, u16, Arc<RootCertStore>, Arc<AtomicUsize>) {
    let tls = self_signed();
    let mut roots = RootCertStore::empty();
    roots.add(tls.cert.clone()).unwrap();
    let rt = server_rt();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepts = Arc::new(AtomicUsize::new(0));
    rt.spawn(serve_h2(listener, server_tls(&tls, alpn), sc, accepts.clone()));
    (rt, port, Arc::new(roots), accepts)
}

#[derive(Default)]
struct H3Stats {
    conns: AtomicUsize,
    /// 发送响应途中被客户端叫停（STOP_SENDING / 连接关闭）的次数
    stopped: AtomicUsize,
}

async fn serve_h3(endpoint: quinn::Endpoint, sc: Scenario, stats: Arc<H3Stats>) {
    while let Some(incoming) = endpoint.accept().await {
        stats.conns.fetch_add(1, Ordering::SeqCst);
        let stats = stats.clone();
        tokio::spawn(async move {
            let Ok(conn) = incoming.await else {
                return;
            };
            let Ok(mut h3c) =
                h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(conn)).await
            else {
                return;
            };
            while let Ok(Some(resolver)) = h3c.accept().await {
                let Ok((req, mut stream)) = resolver.resolve_request().await else {
                    return;
                };
                let stats = stats.clone();
                tokio::spawn(async move {
                    let mut got = BytesMut::new();
                    while let Ok(Some(mut b)) = stream.recv_data().await {
                        got.extend_from_slice(&b.copy_to_bytes(b.remaining()));
                    }
                    let mut p = plan(sc, check_request(&req, &got));
                    if stream.send_response(response(&p)).await.is_err() {
                        return;
                    }
                    for data in p.chunks.by_ref() {
                        if stream.send_data(data).await.is_err() {
                            stats.stopped.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                        if !p.gap.is_zero() {
                            tokio::time::sleep(p.gap).await;
                        }
                    }
                    if p.hang {
                        std::future::pending::<()>().await;
                    }
                    let _ = stream.finish().await;
                });
            }
        });
    }
}

/// HTTP/1.1 测试服务器的消息体定界方式
#[derive(Clone, Copy, PartialEq, Eq)]
enum H1Framing {
    Chunked,
    Length,
    /// 不给长度，写完即关闭连接
    Close,
}

#[derive(Clone, Copy)]
struct H1Opts {
    framing: H1Framing,
    /// 响应写完后服务器静默关闭连接（模拟 keep-alive 超时），客户端复用时须自动重试
    close_after: bool,
    /// 附加在响应头里的 `Keep-Alive` 值
    keep_alive: Option<&'static str>,
    /// 同一连接上的第二个请求回 408 并关闭（Apache 等在 keep-alive 超时边缘的行为）
    timeout_on_reuse: bool,
}

#[derive(Default)]
struct H1Stats {
    accepts: AtomicUsize,
    /// hang 状态下观察到客户端关闭连接的次数
    hang_closed: AtomicUsize,
    /// 以 408 拒绝的请求数
    timeouts_sent: AtomicUsize,
}

const H1_DEFAULT: H1Opts =
    H1Opts { framing: H1Framing::Chunked, close_after: false, keep_alive: None, timeout_on_reuse: false };

/// 写出并立即 flush。tokio-rustls 的 `write_all` 返回时，加密后的记录可能还压在 rustls 的发送缓冲里
/// （TCP 发送缓冲满时）；不 flush 就转去读下一个请求，响应尾部就永远发不出去，客户端只能等到空闲超时。
/// 这正是 `net_client_h1_keeps_alive` 在整套测试并行跑时偶发失败的原因
async fn send<S: AsyncWrite + Unpin>(s: &mut S, data: &[u8]) -> std::io::Result<()> {
    s.write_all(data).await?;
    s.flush().await
}

/// 读一个 HTTP/1.1 请求（测试用的简易解析）。连接关闭时返回 None
async fn read_h1_request<S: AsyncRead + Unpin>(s: &mut S, buf: &mut Vec<u8>) -> Option<(Request<()>, Vec<u8>)> {
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let mut tmp = [0u8; 4096];
        let n = s.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8(buf.drain(..end).collect()).ok()?;
    let mut lines = head.split("\r\n");
    let mut parts = lines.next()?.split(' ');
    let (method, path) = (parts.next()?, parts.next()?);
    let mut b = Request::builder().method(method).uri(path);
    let mut len = 0usize;
    for l in lines.filter(|l| !l.is_empty()) {
        let (k, v) = l.split_once(':')?;
        if k.eq_ignore_ascii_case("content-length") {
            len = v.trim().parse().ok()?;
        }
        b = b.header(k.trim(), v.trim());
    }
    while buf.len() < len {
        let mut tmp = [0u8; 4096];
        let n = s.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf.drain(..len).collect();
    Some((b.body(()).ok()?, body))
}

async fn handle_h1<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, sc: Scenario, o: H1Opts, stats: Arc<H1Stats>) {
    let mut buf = Vec::new();
    let mut served = 0usize;
    while let Some((req, body)) = read_h1_request(&mut s, &mut buf).await {
        served += 1;
        if o.timeout_on_reuse && served == 2 {
            stats.timeouts_sent.fetch_add(1, Ordering::SeqCst);
            let _ = send(&mut s, b"HTTP/1.1 408 Request Timeout\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await;
            let _ = s.shutdown().await;
            return;
        }
        let mut p = plan(sc, check_request(&req, &body));
        // 先发一个 1xx 中间响应，客户端必须跳过
        let mut head = format!(
            "HTTP/1.1 103 Early Hints\r\nlink: </x>\r\n\r\nHTTP/1.1 {} X\r\ncontent-type: {}\r\n",
            p.status.as_u16(),
            p.content_type
        );
        if let Some(ka) = o.keep_alive {
            head.push_str(&format!("keep-alive: {ka}\r\n"));
        }
        let mut all = Vec::new();
        match o.framing {
            H1Framing::Chunked => head.push_str("transfer-encoding: chunked\r\n"),
            H1Framing::Length => {
                all = p.chunks.by_ref().flat_map(|b| b.to_vec()).collect();
                head.push_str(&format!("content-length: {}\r\n", all.len()));
            }
            H1Framing::Close => head.push_str("connection: close\r\n"),
        }
        head.push_str("\r\n");
        if send(&mut s, head.as_bytes()).await.is_err() {
            return;
        }
        if o.framing == H1Framing::Length {
            if send(&mut s, &all).await.is_err() {
                return;
            }
        } else {
            for data in p.chunks.by_ref() {
                let r = if o.framing == H1Framing::Chunked {
                    let mut c = format!("{:x}\r\n", data.len()).into_bytes();
                    c.extend_from_slice(&data);
                    c.extend_from_slice(b"\r\n");
                    send(&mut s, &c).await
                } else {
                    send(&mut s, &data).await
                };
                if r.is_err() {
                    return;
                }
                if !p.gap.is_zero() {
                    tokio::time::sleep(p.gap).await;
                }
            }
        }
        if p.hang {
            // 不再发送任何数据，直到客户端关闭连接
            let mut b = [0u8; 1];
            while matches!(s.read(&mut b).await, Ok(n) if n > 0) {}
            stats.hang_closed.fetch_add(1, Ordering::SeqCst);
            return;
        }
        match o.framing {
            H1Framing::Chunked => {
                if send(&mut s, b"0\r\n\r\n").await.is_err() {
                    return;
                }
            }
            H1Framing::Length => {}
            H1Framing::Close => {
                let _ = s.shutdown().await;
                return;
            }
        }
        if o.close_after {
            let _ = s.flush().await;
            tokio::time::sleep(Duration::from_millis(30)).await;
            return;
        }
    }
}

async fn serve_h1(
    listener: tokio::net::TcpListener,
    tls: Option<rustls::ServerConfig>,
    sc: Scenario,
    o: H1Opts,
    stats: Arc<H1Stats>,
) {
    let acceptor = tls.map(|c| tokio_rustls::TlsAcceptor::from(Arc::new(c)));
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            return;
        };
        stats.accepts.fetch_add(1, Ordering::SeqCst);
        let (acceptor, stats) = (acceptor.clone(), stats.clone());
        tokio::spawn(async move {
            match acceptor {
                Some(a) => {
                    if let Ok(tls) = a.accept(tcp).await {
                        handle_h1(tls, sc, o, stats).await;
                    }
                }
                None => handle_h1(tcp, sc, o, stats).await,
            }
        });
    }
}

/// 起 HTTP/1.1 服务器（`tls` 为 false 时明文），返回 (运行时守卫, 端口, 信任根, 统计)
fn start_h1(
    sc: Scenario,
    tls: bool,
    alpn: &'static [u8],
    o: H1Opts,
) -> (tokio::runtime::Runtime, u16, Arc<RootCertStore>, Arc<H1Stats>) {
    let cert = self_signed();
    let mut roots = RootCertStore::empty();
    roots.add(cert.cert.clone()).unwrap();
    let rt = server_rt();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let stats = Arc::new(H1Stats::default());
    let cfg = tls.then(|| server_tls(&cert, alpn));
    rt.spawn(serve_h1(listener, cfg, sc, o, stats.clone()));
    (rt, port, Arc::new(roots), stats)
}

/// 起 HTTP/3 服务器，返回 (运行时守卫, 端口, 信任根, 统计)。
fn start_h3(sc: Scenario) -> (tokio::runtime::Runtime, u16, Arc<RootCertStore>, Arc<H3Stats>) {
    let tls = self_signed();
    let mut roots = RootCertStore::empty();
    roots.add(tls.cert.clone()).unwrap();
    let rt = server_rt();
    let local: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let cfg = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(server_tls(&tls, b"h3")).unwrap(),
    ));
    let endpoint = {
        let _g = rt.enter();
        quinn::Endpoint::server(cfg, local).unwrap()
    };
    let port = endpoint.local_addr().unwrap().port();
    let stats = Arc::new(H3Stats::default());
    rt.spawn(serve_h3(endpoint, sc, stats.clone()));
    (rt, port, Arc::new(roots), stats)
}

fn test_timeouts() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(5),
        per_addr: Duration::from_secs(3),
        response_header: Duration::from_secs(5),
        stream_idle: Duration::from_secs(5),
        stream_total: Duration::from_secs(30),
        err_body: Duration::from_secs(1),
    }
}

struct Outcome {
    text: String,
    error: Option<String>,
    elapsed: Duration,
}

/// 与 `app::run` 相同的线程布局：网络线程生产，当前线程以 park/unpark 消费。
fn run_client<T: Transport>(
    transport: T,
    port: u16,
    roots: Arc<RootCertStore>,
    timeouts: Timeouts,
) -> Outcome {
    run_client_tls(transport, port, roots, timeouts, true)
}

fn run_client_tls<T: Transport>(
    transport: T,
    port: u16,
    roots: Arc<RootCertStore>,
    timeouts: Timeouts,
    tls: bool,
) -> Outcome {
    let target = NetTarget {
        host: "localhost".into(),
        port,
        roots,
        timeouts,
        tls,
        ..NetTarget::deepseek()
    };
    run_client_target(transport, target)
}

fn run_client_target<T: Transport>(transport: T, target: NetTarget) -> Outcome {
    let job = Job::Live {
        target,
        key: ApiKey::new(KEY).unwrap(),
    };
    let (prod, cons) = byte_spsc_channel_for_thread(thread::current());
    let mut ui = ChatBuffer::new();
    ui.attach(cons);

    let t0 = Instant::now();
    let h = spawn_net_thread(None, transport, job, prod).unwrap();
    while !ui.is_done() {
        assert!(t0.elapsed() < Duration::from_secs(60), "客户端整体超时");
        if ui.arm_wake_if_idle() {
            thread::park_timeout(Duration::from_millis(50));
            ui.disarm_wake();
        }
        ui.on_vsync_tick();
    }
    h.join().unwrap();
    Outcome {
        text: ui.text().to_owned(),
        error: ui.error().map(str::to_owned),
        elapsed: t0.elapsed(),
    }
}

fn run_h2(sc: Scenario, t: Timeouts) -> Outcome {
    let (_rt, port, roots, _) = start_h2(sc, b"h2");
    run_client(H2, port, roots, t)
}

fn run_h3(sc: Scenario, t: Timeouts) -> Outcome {
    let (_rt, port, roots, _) = start_h3(sc);
    run_client(H3, port, roots, t)
}

fn run_h1(sc: Scenario, t: Timeouts, tls: bool, framing: H1Framing) -> Outcome {
    let o = H1Opts { framing, ..H1_DEFAULT };
    let (_rt, port, roots, _) = start_h1(sc, tls, b"http/1.1", o);
    run_client_tls(H1, port, roots, t, tls)
}

/// 每个场景跑遍所有传输：HTTP/3、HTTP/1.1（TLS / 明文，chunked 定界）
fn both(sc: Scenario, t: Timeouts, check: impl Fn(&str, Outcome)) {
    check("h2", run_h2(sc, t));
    check("h3", run_h3(sc, t));
    check("h1-tls", run_h1(sc, t, true, H1Framing::Chunked));
    check("h1-plain", run_h1(sc, t, false, H1Framing::Chunked));
}

#[test]
fn big_stream_exceeding_flow_control_window() {
    let expect = big_text();
    both(Scenario::Big, test_timeouts(), |p, o| {
        assert_eq!(o.error, None, "[{p}] 不应出错");
        assert_eq!(o.text.len(), expect.len(), "[{p}] 长度不符");
        assert!(o.text == expect, "[{p}] 内容或顺序不符");
    });
}

#[test]
fn h1_all_framings_deliver_big_stream() {
    let expect = big_text();
    for (name, f) in [("length", H1Framing::Length), ("close", H1Framing::Close)] {
        for tls in [true, false] {
            let o = run_h1(Scenario::Big, test_timeouts(), tls, f);
            assert_eq!(o.error, None, "[{name} tls={tls}] 不应出错");
            assert!(o.text == expect, "[{name} tls={tls}] 内容不符（{} 字节）", o.text.len());
        }
    }
    // Content-Length 定界但没有 [DONE]：消息体完整，仍应判为截断
    let o = run_h1(Scenario::Truncated, test_timeouts(), false, H1Framing::Length);
    assert_eq!(o.text, "part");
    assert!(o.error.unwrap_or_default().contains("截断"));
}

#[test]
fn h1_tls_without_alpn_is_accepted() {
    // 服务器不支持 ALPN：HTTP/1.1 本就是默认协议，应正常工作
    let (_rt, port, roots, _) = start_h1(Scenario::Big, true, b"", H1_DEFAULT);
    let o = run_client(H1, port, roots, test_timeouts());
    assert_eq!(o.error, None);
    assert_eq!(o.text.len(), big_text().len());
}

#[test]
fn non_sse_200_reports_body() {
    both(Scenario::NotSse, test_timeouts(), |p, o| {
        let e = o.error.unwrap_or_default();
        assert!(
            e.contains("上游返回错误") && e.contains("quota exceeded"),
            "[{p}] {e}"
        );
    });
}

#[test]
fn http_error_status_reports_body() {
    both(Scenario::Unauthorized, test_timeouts(), |p, o| {
        let e = o.error.unwrap_or_default();
        assert!(e.contains("401") && e.contains("invalid key"), "[{p}] {e}");
    });
}

#[test]
fn missing_done_is_truncation() {
    both(Scenario::Truncated, test_timeouts(), |p, o| {
        assert_eq!(o.text, "part", "[{p}]");
        assert!(o.error.unwrap_or_default().contains("截断"), "[{p}]");
    });
}

#[test]
fn trickle_hits_total_deadline() {
    let t = Timeouts {
        stream_total: Duration::from_millis(800),
        ..test_timeouts()
    };
    both(Scenario::Trickle, t, |p, o| {
        assert!(o.error.unwrap_or_default().contains("总时长"), "[{p}]");
        assert!(!o.text.is_empty(), "[{p}] 截止前的内容应已送达");
        assert!(o.elapsed < Duration::from_secs(10), "[{p}]");
    });
}

#[test]
fn stall_hits_idle_timeout() {
    let t = Timeouts {
        stream_idle: Duration::from_millis(500),
        ..test_timeouts()
    };
    both(Scenario::Stall, t, |p, o| {
        assert_eq!(o.text, "s", "[{p}]");
        assert!(o.error.unwrap_or_default().contains("空闲超时"), "[{p}]");
    });
}

#[test]
fn untrusted_certificate_rejected() {
    {
        let (_rt, port, _trusted, _) = start_h1(Scenario::Big, true, b"http/1.1", H1_DEFAULT);
        let mut other = RootCertStore::empty();
        other.add(self_signed().cert).unwrap();
        let o = run_client(H1, port, Arc::new(other), test_timeouts());
        assert!(o.text.is_empty() && o.error.is_some(), "[h1] 证书不受信任时必须失败");
    }
    {
        let (_rt, port, _trusted, _) = start_h2(Scenario::Big, b"h2");
        let mut other = RootCertStore::empty();
        other.add(self_signed().cert).unwrap();
        let o = run_client(H2, port, Arc::new(other), test_timeouts());
        assert!(o.text.is_empty() && o.error.is_some(), "[h2] 证书不受信任时必须失败");
    }
    {
        let (_rt, port, _trusted, _) = start_h3(Scenario::Big);
        // 用另一张无关证书作为信任根：服务器证书无法验证，必须拒绝连接。
        let mut other = RootCertStore::empty();
        other.add(self_signed().cert).unwrap();
        let o = run_client(H3, port, Arc::new(other), test_timeouts());
        assert!(o.text.is_empty(), "[h3]");
        assert!(o.error.is_some(), "[h3] 证书不受信任时必须失败");
    }
}

/// 用 NetClient（GUI 走的路径）发一次请求，返回 (正文, 错误)
fn client_round(client: &NetClient, target: &NetTarget) -> (String, Option<String>) {
    client_round_wire(client, target, Wire::H1)
}

fn client_round_wire(client: &NetClient, target: &NetTarget, wire: Wire) -> (String, Option<String>) {
    let waiter = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut s = client.stream_chat(ChatJob {
        target: target.clone(),
        key: ApiKey::new(KEY).unwrap(),
        body: Bytes::from_static(PAYLOAD),
        wire,
    });
    let mut text = String::new();
    let t0 = Instant::now();
    loop {
        if let StreamState::Finished(e) = s.drain(&mut text) {
            return (text, e);
        }
        assert!(t0.elapsed() < Duration::from_secs(60), "客户端整体超时");
        if s.arm() {
            let _ = waiter.block_on(async {
                tokio::time::timeout(Duration::from_millis(200), s.wait()).await
            });
        }
    }
}

#[test]
fn net_client_reuses_h3_session() {
    let (_rt, port, roots, stats) = start_h3(Scenario::Big);
    let target = local_target(port, roots, true);
    let client = NetClient::spawn().unwrap();
    client.prewarm(target.clone(), Wire::H3);
    client.prewarm(target.clone(), Wire::H3);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(stats.conns.load(Ordering::SeqCst), 1, "并发预热应只建一条 QUIC 连接");
    let expect = big_text();
    for i in 0..3 {
        let (text, err) = client_round_wire(&client, &target, Wire::H3);
        assert_eq!(err, None, "第 {i} 次请求出错");
        assert!(text == expect, "第 {i} 次内容不符（{} 字节）", text.len());
    }
    assert_eq!(stats.conns.load(Ordering::SeqCst), 1, "预热与三次请求应复用同一条 QUIC 连接");
}

#[test]
fn net_client_reuses_h2_session() {
    let (_rt, port, roots, accepts) = start_h2(Scenario::Big, b"h2");
    let target = local_target(port, roots, true);
    let client = NetClient::spawn().unwrap();
    client.prewarm(target.clone(), Wire::H2);
    client.prewarm(target.clone(), Wire::H2);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(accepts.load(Ordering::SeqCst), 1, "并发预热应只建一条 HTTP/2 连接");
    let expect = big_text();
    for i in 0..3 {
        let (text, err) = client_round_wire(&client, &target, Wire::H2);
        assert_eq!(err, None, "第 {i} 次请求出错");
        assert!(text == expect, "第 {i} 次内容不符（{} 字节）", text.len());
    }
    assert_eq!(accepts.load(Ordering::SeqCst), 1, "预热与三次请求应复用同一条 HTTP/2 连接");
}

#[test]
fn net_client_h2_rejects_cleartext_and_non_h2_servers() {
    // 服务器不协商 ALPN（只会说 HTTP/1.1）：明确报错，不悄悄降级
    let (_rt, port, roots, _) = start_h2(Scenario::Big, b"");
    let client = NetClient::spawn().unwrap();
    let (text, err) = client_round_wire(&client, &local_target(port, roots.clone(), true), Wire::H2);
    assert!(text.is_empty());
    let err = err.unwrap_or_default();
    assert!(err.contains("ALPN"), "{err}");
    let (_, err) = client_round_wire(&client, &local_target(port, roots, false), Wire::H2);
    let err = err.unwrap_or_default();
    assert!(err.contains("https"), "{err}");
}

#[test]
fn h3_cancel_stops_server_promptly() {
    // Trickle 永不结束：丢弃 ChatStream 后服务器应很快收到 STOP_SENDING
    let (_rt, port, roots, stats) = start_h3(Scenario::Trickle);
    let client = NetClient::spawn().unwrap();
    let mut s = client.stream_chat(ChatJob {
        target: local_target(port, roots, true),
        key: ApiKey::new(KEY).unwrap(),
        body: Bytes::from_static(PAYLOAD),
        wire: Wire::H3,
    });
    let mut text = String::new();
    let t0 = Instant::now();
    while text.is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(10));
        assert_eq!(s.drain(&mut text), StreamState::Open);
        thread::sleep(Duration::from_millis(10));
    }
    drop(s);
    let t1 = Instant::now();
    while stats.stopped.load(Ordering::SeqCst) == 0 {
        assert!(t1.elapsed() < Duration::from_secs(3), "服务器应很快收到取消");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn streams_end_cleanly_after_done() {
    // 服务器在 [DONE] 之后才发完剩余字节并结束流：所有传输都应正常结束
    both(Scenario::TailAfterDone, test_timeouts(), |p, o| {
        assert_eq!((o.text.as_str(), o.error), ("a", None), "[{p}]");
    });
    // HTTP/3 的命令行与 GUI 两条路径：客户端应读到 FIN 再释放流。原实现收到 [DONE] 就丢弃响应体，
    // 每个成功的请求都以 STOP_SENDING(H3_REQUEST_CANCELLED) 收尾，服务器把它记作客户端取消
    let (_rt, port, roots, stats) = start_h3(Scenario::TailAfterDone);
    let o = run_client(H3, port, roots.clone(), test_timeouts());
    assert_eq!((o.text.as_str(), o.error), ("a", None));
    let client = NetClient::spawn().unwrap();
    let target = local_target(port, roots, true);
    for i in 0..2 {
        let (text, err) = client_round_wire(&client, &target, Wire::H3);
        assert_eq!((text.as_str(), err), ("a", None), "第 {i} 次");
    }
    // GUI 路径在流结束后才读剩余字节（不拖慢 UI）：等它读完
    thread::sleep(Duration::from_millis(200));
    assert_eq!(stats.stopped.load(Ordering::SeqCst), 0, "成功的请求不应被客户端叫停");
}

#[test]
fn abandoning_body_mid_stream_is_clean() {
    // 解码出错后立即放弃仍在进行中的响应体：应如实报错，网络线程不能 panic（run_client 会 join 它）。
    // 原 HTTP/3 实现在这里必然 panic：h3 交出已缓冲的 DATA 时底层读取仍挂起，Drop 中的 stop_sending 碰上 unwrap
    both(Scenario::BadEvent, test_timeouts(), |p, o| {
        let e = o.error.unwrap_or_default();
        assert!(e.contains("非合法") && !e.contains("panic"), "[{p}] {e}");
    });
}

/// 以指定请求体发起一次流式聊天，返回错误信息
fn chat_with_body<T: Transport>(transport: T, target: NetTarget, body: Bytes) -> String {
    let (mut prod, _cons) = stream_pipe::spsc::byte_spsc_channel(|| {});
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let key = ApiKey::new(KEY).unwrap();
    let r = rt.block_on(transport.stream_chat_body(&target, &key, body, &mut prod));
    r.err().map(|e| format!("{e:#}")).unwrap_or_default()
}

#[test]
fn large_request_body_is_delivered() {
    // 1MB 请求体（长对话历史）：远超 HTTP/2 默认 64KB 初始窗口、QUIC 初始拥塞窗口与 socket 缓冲，
    // 须按对端流控分批送达。测试服务器只认内置 PAYLOAD、读完整个请求体后才回 400 "bad body"：
    // 拿到这个 400 就说明请求体完整送到了
    let body = format!(
        r#"{{"model":"m","messages":[{{"role":"user","content":"{}"}}],"stream":true}}"#,
        "x".repeat(1 << 20)
    );
    let body = Bytes::from(body);
    let check = |p: &str, e: String| assert!(e.contains("400") && e.contains("bad body"), "[{p}] {e}");

    let (_r2, port, roots, _) = start_h2(Scenario::Big, b"h2");
    check("h2", chat_with_body(H2, local_target(port, roots, true), body.clone()));
    let (_r3, port, roots, _) = start_h3(Scenario::Big);
    check("h3", chat_with_body(H3, local_target(port, roots, true), body.clone()));
    for tls in [true, false] {
        let (_r1, port, roots, _) = start_h1(Scenario::Big, tls, b"http/1.1", H1_DEFAULT);
        check("h1", chat_with_body(H1, local_target(port, roots, tls), body.clone()));
    }
}

#[test]
fn net_client_reports_http_errors_and_model_list_failure() {
    let (_rt, port, roots, _) = start_h1(Scenario::Unauthorized, true, b"http/1.1", H1_DEFAULT);
    let target = local_target(port, roots, true);
    let client = NetClient::spawn().unwrap();
    let (text, err) = client_round(&client, &target);
    assert!(text.is_empty());
    let e = err.unwrap_or_default();
    assert!(e.contains("401") && e.contains("invalid key"), "{e}");

    // 测试服务器只认 POST /v1/chat/completions：GET /v1/models 得到 400，错误应原样带回
    let rx = client.list_models(target, ApiKey::new(KEY).unwrap());
    let r = futures_lite_block_on(rx).unwrap();
    let e = format!("{:#}", r.unwrap_err());
    assert!(e.contains("400") && e.contains("bad target"), "{e}");
}

fn futures_lite_block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

fn local_target(port: u16, roots: Arc<RootCertStore>, tls: bool) -> NetTarget {
    NetTarget {
        host: "localhost".into(),
        port,
        roots,
        timeouts: test_timeouts(),
        tls,
        ..NetTarget::deepseek()
    }
}

#[test]
fn net_client_h1_keeps_alive() {
    let expect = big_text();
    for tls in [true, false] {
        let (_rt, port, roots, stats) = start_h1(Scenario::Big, tls, b"http/1.1", H1_DEFAULT);
        let target = local_target(port, roots, tls);
        let client = NetClient::spawn().unwrap();
        client.prewarm(target.clone(), Wire::H1);
        client.prewarm(target.clone(), Wire::H1);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(stats.accepts.load(Ordering::SeqCst), 1, "[tls={tls}] 并发预热应只建一条连接");
        for i in 0..3 {
            let (text, err) = client_round(&client, &target);
            assert_eq!(err, None, "[tls={tls}] 第 {i} 次请求出错");
            assert!(text == expect, "[tls={tls}] 第 {i} 次内容不符（{} 字节）", text.len());
        }
        assert_eq!(
            stats.accepts.load(Ordering::SeqCst),
            1,
            "[tls={tls}] HTTP/1.1 keep-alive 应复用同一条连接"
        );
    }
}

#[test]
fn net_client_does_not_reuse_close_delimited_h1() {
    let (_rt, port, roots, stats) =
        start_h1(Scenario::Big, false, b"", H1Opts { framing: H1Framing::Close, ..H1_DEFAULT });
    let target = local_target(port, roots, false);
    let client = NetClient::spawn().unwrap();
    for i in 0..2 {
        let (text, err) = client_round(&client, &target);
        assert_eq!(err, None, "第 {i} 次请求出错");
        assert_eq!(text.len(), big_text().len());
    }
    assert_eq!(stats.accepts.load(Ordering::SeqCst), 2, "读到关闭为止的响应不能复用连接");
}

#[test]
fn net_client_retries_stale_keepalive_connection() {
    // 服务器每次响应后都静默关闭连接：池里的连接已失效，复用时应自动换新连接重发
    for tls in [true, false] {
        let (_rt, port, roots, stats) =
            start_h1(Scenario::Big, tls, b"http/1.1", H1Opts { close_after: true, ..H1_DEFAULT });
        let target = local_target(port, roots, tls);
        let client = NetClient::spawn().unwrap();
        for i in 0..3 {
            let (text, err) = client_round(&client, &target);
            assert_eq!(err, None, "[tls={tls}] 第 {i} 次请求出错");
            assert_eq!(text.len(), big_text().len(), "[tls={tls}]");
            thread::sleep(Duration::from_millis(150));
        }
        assert_eq!(stats.accepts.load(Ordering::SeqCst), 3, "[tls={tls}]");
    }
}

#[test]
fn net_client_cancels_promptly_when_stream_dropped() {
    // Stall：推一个事件后静默。丢弃 ChatStream 后应立即关闭连接，而不是等到 30s 空闲超时
    let (_rt, port, roots, stats) = start_h1(Scenario::Stall, false, b"", H1_DEFAULT);
    let mut target = local_target(port, roots, false);
    target.timeouts.stream_idle = Duration::from_secs(30);
    let client = NetClient::spawn().unwrap();
    let mut s = client.stream_chat(ChatJob {
        target,
        key: ApiKey::new(KEY).unwrap(),
        body: Bytes::from_static(PAYLOAD),
        wire: Wire::H1,
    });
    let mut text = String::new();
    let t0 = Instant::now();
    while text.is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(10));
        assert_eq!(s.drain(&mut text), StreamState::Open);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(text, "s");
    drop(s);
    let t1 = Instant::now();
    while stats.hang_closed.load(Ordering::SeqCst) == 0 {
        assert!(t1.elapsed() < Duration::from_secs(2), "丢弃 ChatStream 后连接应很快关闭");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn net_client_h1_model_list() {
    // 测试服务器只认 POST /v1/chat/completions：GET /v1/models 得到 400，错误应原样带回（经 HTTP/1.1）
    let (_rt, port, roots, _) = start_h1(Scenario::Big, false, b"", H1_DEFAULT);
    let client = NetClient::spawn().unwrap();
    let rx = client.list_models(local_target(port, roots, false), ApiKey::new(KEY).unwrap());
    let e = format!("{:#}", futures_lite_block_on(rx).unwrap().unwrap_err());
    assert!(e.contains("400") && e.contains("bad target"), "{e}");
}

// ---------- 兼容性：TLS 1.2、HTTP 代理、老旧服务器 ----------

#[test]
fn h1_works_with_tls12_only_server() {
    let cert = self_signed();
    let mut roots = RootCertStore::empty();
    roots.add(cert.cert.clone()).unwrap();
    let rt = server_rt();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let cfg = server_tls_versions(&cert, b"http/1.1", &[&rustls::version::TLS12]);
    rt.spawn(serve_h1(listener, Some(cfg), Scenario::Big, H1_DEFAULT, Arc::default()));
    let o = run_client(H1, port, Arc::new(roots), test_timeouts());
    assert_eq!(o.error, None);
    assert_eq!(o.text.len(), big_text().len());
}

#[derive(Default)]
struct ProxyStats {
    /// 向上游建立的连接数（CONNECT 隧道或转发）
    tunnels: AtomicUsize,
    /// 其中以绝对形式转发明文请求的连接数
    forwarded: AtomicUsize,
    /// 每条上游连接的目的地 `host:port`
    targets: std::sync::Mutex<Vec<String>>,
}

/// 极简 HTTP 代理：CONNECT 建隧道；绝对形式的明文请求（`POST http://host:port/path`）直接转发
/// （源站按 RFC 9112 §3.2.2 接受绝对形式，同一连接上的后续请求原样转发）。可要求 Basic 认证
async fn serve_proxy(listener: tokio::net::TcpListener, auth: Option<&'static str>, stats: Arc<ProxyStats>) {
    loop {
        let Ok((mut c, _)) = listener.accept().await else { return };
        let stats = stats.clone();
        tokio::spawn(async move {
            let mut buf = Vec::new();
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let mut tmp = [0u8; 1024];
                match c.read(&mut tmp).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            let head = String::from_utf8_lossy(&buf).into_owned();
            let mut parts = head.split("\r\n").next().unwrap_or("").split(' ');
            let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let ok_auth = auth.is_none_or(|a| {
                head.lines().any(|l| l.to_ascii_lowercase().starts_with("proxy-authorization:") && l.ends_with(a))
            });
            let forward = target.strip_prefix("http://").map(|rest| rest.split('/').next().unwrap_or(rest));
            let dest = match forward {
                Some(authority) if method != "CONNECT" => authority.to_owned(),
                _ if method == "CONNECT" => target.to_owned(),
                _ => {
                    let _ = c.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await;
                    return;
                }
            };
            if !ok_auth {
                let _ = c
                    .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\nContent-Length: 0\r\n\r\n")
                    .await;
                return;
            }
            let Ok(mut up) = tokio::net::TcpStream::connect(dest.as_str()).await else {
                let _ = c.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n").await;
                return;
            };
            stats.tunnels.fetch_add(1, Ordering::SeqCst);
            stats.targets.lock().unwrap().push(dest);
            let started = if method == "CONNECT" {
                c.write_all(b"HTTP/1.1 200 Connection established\r\nVia: test\r\n\r\n").await
            } else {
                stats.forwarded.fetch_add(1, Ordering::SeqCst);
                up.write_all(&buf).await
            };
            if started.is_ok() {
                let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
            }
        });
    }
}

fn start_proxy(rt: &tokio::runtime::Runtime, auth: Option<&'static str>) -> (u16, Arc<ProxyStats>) {
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stats = Arc::new(ProxyStats::default());
    rt.spawn(serve_proxy(listener, auth, stats.clone()));
    (port, stats)
}

#[test]
fn h1_through_connect_proxy() {
    let expect = big_text();
    for tls in [true, false] {
        let (rt, port, roots, _) = start_h1(Scenario::Big, tls, b"http/1.1", H1_DEFAULT);
        // "u:p" → dTpw
        let (pport, pstats) = start_proxy(&rt, Some("Basic dTpw"));
        let mut target = local_target(port, roots, tls);
        // 明文经代理：目标是内网 IP 字面量才放行（TLS 时保留 localhost 以匹配证书）
        if !tls {
            target.host = "127.0.0.1".into();
        }
        target.proxy = Some(Proxy::parse(&format!("http://u:p@127.0.0.1:{pport}")).unwrap());

        let client = NetClient::spawn().unwrap();
        for i in 0..2 {
            let (text, err) = client_round(&client, &target);
            assert_eq!(err, None, "[tls={tls}] 第 {i} 次经代理请求出错");
            assert!(text == expect, "[tls={tls}]");
        }
        assert_eq!(pstats.tunnels.load(Ordering::SeqCst), 1, "[tls={tls}] 经代理的连接应被复用");
        assert_eq!(pstats.targets.lock().unwrap()[0], format!("{}:{port}", target.host));
        // https 走 CONNECT 隧道；http 像 curl 一样以绝对形式交给代理转发（很多代理只允许 CONNECT 到 443）
        let forwarded = pstats.forwarded.load(Ordering::SeqCst);
        assert_eq!(forwarded, usize::from(!tls), "[tls={tls}] 转发方式不符");

        // 缺少凭据：407 应给出明确提示（两种方式都是）
        target.proxy = Some(Proxy::parse(&format!("127.0.0.1:{pport}")).unwrap());
        let e = run_client_target(H1, target.clone()).error.unwrap_or_default();
        assert!(e.contains("407") && e.contains("user:pass@"), "[tls={tls}] {e}");
    }
}

#[test]
fn cleartext_via_proxy_requires_opt_in() {
    let (rt, port, roots, _) = start_h1(Scenario::Big, false, b"", H1_DEFAULT);
    let (pport, pstats) = start_proxy(&rt, None);
    let mut target = local_target(port, roots, false);
    target.proxy = Some(Proxy::parse(&format!("127.0.0.1:{pport}")).unwrap());
    // 主机名经代理解析，无法确认去向
    let o = run_client_target(H1, target.clone());
    assert!(o.error.unwrap_or_default().contains("代理"));
    assert_eq!(pstats.tunnels.load(Ordering::SeqCst), 0, "被拒绝时不应向代理发出任何请求");
    target.allow_insecure_http = true;
    let o = run_client_target(H1, target);
    assert_eq!(o.error, None);
}

/// 老旧服务器：HTTP/1.0、LF 行尾、obs-fold、字段名后空白、无冒号垃圾行、读到关闭为止，
/// TLS 下不发 close_notify 直接断开
async fn serve_legacy(listener: tokio::net::TcpListener, tls: Option<rustls::ServerConfig>) {
    let acceptor = tls.map(|c| tokio_rustls::TlsAcceptor::from(Arc::new(c)));
    loop {
        let Ok((tcp, _)) = listener.accept().await else { return };
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            async fn reply<S: AsyncRead + AsyncWrite + Unpin>(mut s: S) {
                let mut buf = Vec::new();
                if read_h1_request(&mut s, &mut buf).await.is_none() {
                    return;
                }
                let mut out = String::from(
                    "HTTP/1.0 200\nContent-Type: text/event-stream\nX-Fold: a\n  b\nServer : legacy\nnonsense\n\n",
                );
                out.push_str(&event("old"));
                out.push_str(&event("-school"));
                out.push_str("data: [DONE]\n\n");
                let _ = s.write_all(out.as_bytes()).await;
                let _ = s.flush().await;
                // 不调用 shutdown：TLS 下即“不发 close_notify 就断开”
            }
            match acceptor {
                Some(a) => {
                    if let Ok(t) = a.accept(tcp).await {
                        reply(t).await;
                    }
                }
                None => reply(tcp).await,
            }
        });
    }
}

#[test]
fn h1_compatible_with_legacy_server() {
    for tls in [true, false] {
        let cert = self_signed();
        let mut roots = RootCertStore::empty();
        roots.add(cert.cert.clone()).unwrap();
        let rt = server_rt();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(serve_legacy(listener, tls.then(|| server_tls(&cert, b""))));
        let o = run_client_tls(H1, port, Arc::new(roots.clone()), test_timeouts(), tls);
        assert_eq!(o.error, None, "[tls={tls}]");
        assert_eq!(o.text, "old-school", "[tls={tls}]");
        // GUI 路径同样可用（且不会把读到关闭为止的连接放回池里）
        let client = NetClient::spawn().unwrap();
        for _ in 0..2 {
            let (text, err) = client_round(&client, &local_target(port, Arc::new(roots.clone()), tls));
            assert_eq!((text.as_str(), err), ("old-school", None), "[tls={tls}]");
        }
    }
}

// ---------- 连接复用：进行中的预热 / 握手、keep-alive 超时、408、SOCKS5 ----------

#[test]
fn request_joins_inflight_prewarm() {
    // 预热刚发出就点发送：请求应等那次进行中的握手，而不是并行再建一条
    let expect = big_text();
    {
        let (_rt, port, roots, stats) = start_h3(Scenario::Big);
        let target = local_target(port, roots, true);
        let client = NetClient::spawn().unwrap();
        client.prewarm(target.clone(), Wire::H3);
        let (text, err) = client_round_wire(&client, &target, Wire::H3);
        assert_eq!(err, None, "[h3]");
        assert!(text == expect, "[h3]");
        assert_eq!(stats.conns.load(Ordering::SeqCst), 1, "[h3] 请求应复用进行中的预热握手");
    }
    for tls in [true, false] {
        let (_rt, port, roots, stats) = start_h1(Scenario::Big, tls, b"http/1.1", H1_DEFAULT);
        let target = local_target(port, roots, tls);
        let client = NetClient::spawn().unwrap();
        client.prewarm(target.clone(), Wire::H1);
        let (text, err) = client_round(&client, &target);
        assert_eq!(err, None, "[tls={tls}]");
        assert!(text == expect, "[tls={tls}]");
        assert_eq!(stats.accepts.load(Ordering::SeqCst), 1, "[tls={tls}] 请求应取用进行中的预热连接");
    }
}

#[test]
fn concurrent_h3_requests_share_one_handshake() {
    let (_rt, port, roots, stats) = start_h3(Scenario::Big);
    let target = local_target(port, roots, true);
    let client = NetClient::spawn().unwrap();
    let job = || ChatJob {
        target: target.clone(),
        key: ApiKey::new(KEY).unwrap(),
        body: Bytes::from_static(PAYLOAD),
        wire: Wire::H3,
    };
    let mut streams = [client.stream_chat(job()), client.stream_chat(job())];
    let mut texts = [String::new(), String::new()];
    let mut done: [Option<Option<String>>; 2] = [None, None];
    let t0 = Instant::now();
    while done.iter().any(Option::is_none) {
        assert!(t0.elapsed() < Duration::from_secs(60), "客户端整体超时");
        for i in 0..2 {
            if done[i].is_none()
                && let StreamState::Finished(e) = streams[i].drain(&mut texts[i])
            {
                done[i] = Some(e);
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    let expect = big_text();
    for i in 0..2 {
        assert_eq!(done[i], Some(None), "第 {i} 个请求出错");
        assert!(texts[i] == expect, "第 {i} 个请求内容不符");
    }
    assert_eq!(stats.conns.load(Ordering::SeqCst), 1, "冷启动时并发的 HTTP/3 请求应共享同一次握手");
}

#[test]
fn net_client_honors_server_keep_alive_timeout() {
    // 服务器声明只保留 2s：扣掉 1s 余量后，空闲超过 1s 的连接不应再拿来发请求
    let o = H1Opts { keep_alive: Some("timeout=2, max=100"), ..H1_DEFAULT };
    let (_rt, port, roots, stats) = start_h1(Scenario::Big, false, b"", o);
    let target = local_target(port, roots, false);
    let client = NetClient::spawn().unwrap();
    for _ in 0..2 {
        let (text, err) = client_round(&client, &target);
        assert_eq!((err, text.len()), (None, big_text().len()));
    }
    assert_eq!(stats.accepts.load(Ordering::SeqCst), 1, "keep-alive 超时之内应复用（含紧接着发出的请求）");
    thread::sleep(Duration::from_millis(1300));
    let (_, err) = client_round(&client, &target);
    assert_eq!(err, None);
    assert_eq!(stats.accepts.load(Ordering::SeqCst), 2, "超过服务器声明的 keep-alive 超时后应换新连接");
}

#[test]
fn net_client_retries_after_408_on_reused_connection() {
    let o = H1Opts { timeout_on_reuse: true, ..H1_DEFAULT };
    for tls in [true, false] {
        let (_rt, port, roots, stats) = start_h1(Scenario::Big, tls, b"http/1.1", o);
        let target = local_target(port, roots, tls);
        let client = NetClient::spawn().unwrap();
        for i in 0..2 {
            let (text, err) = client_round(&client, &target);
            assert_eq!(err, None, "[tls={tls}] 第 {i} 次请求出错");
            assert_eq!(text.len(), big_text().len(), "[tls={tls}]");
        }
        assert_eq!(stats.timeouts_sent.load(Ordering::SeqCst), 1, "[tls={tls}] 第二次请求应先在复用连接上收到 408");
        assert_eq!(stats.accepts.load(Ordering::SeqCst), 2, "[tls={tls}] 408 之后应换新连接重发");
    }
}

/// 极简 SOCKS5 代理（RFC 1928 / 1929）：可要求用户名/密码；记录请求的目的地
async fn serve_socks5(
    listener: tokio::net::TcpListener,
    auth: Option<(&'static str, &'static str)>,
    stats: Arc<ProxyStats>,
) {
    loop {
        let Ok((mut c, _)) = listener.accept().await else { return };
        let stats = stats.clone();
        tokio::spawn(async move {
            let mut b2 = [0u8; 2];
            if c.read_exact(&mut b2).await.is_err() || b2[0] != 5 {
                return;
            }
            let mut methods = vec![0u8; usize::from(b2[1])];
            if c.read_exact(&mut methods).await.is_err() {
                return;
            }
            let want = if auth.is_some() { 2 } else { 0 };
            let chosen = if methods.contains(&want) { want } else { 0xFF };
            if c.write_all(&[5, chosen]).await.is_err() || chosen == 0xFF {
                return;
            }
            if let Some((u, p)) = auth {
                let mut l = [0u8; 2];
                if c.read_exact(&mut l).await.is_err() {
                    return;
                }
                let mut user = vec![0u8; usize::from(l[1])];
                let mut pl = [0u8; 1];
                if c.read_exact(&mut user).await.is_err() || c.read_exact(&mut pl).await.is_err() {
                    return;
                }
                let mut pass = vec![0u8; usize::from(pl[0])];
                if c.read_exact(&mut pass).await.is_err() {
                    return;
                }
                let ok = l[0] == 1 && user == u.as_bytes() && pass == p.as_bytes();
                if c.write_all(&[1, if ok { 0 } else { 1 }]).await.is_err() || !ok {
                    return;
                }
            }
            let mut h = [0u8; 4];
            if c.read_exact(&mut h).await.is_err() || h[..3] != [5, 1, 0] {
                return;
            }
            let host = match h[3] {
                1 => {
                    let mut a = [0u8; 4];
                    let _ = c.read_exact(&mut a).await;
                    std::net::Ipv4Addr::from(a).to_string()
                }
                4 => {
                    let mut a = [0u8; 16];
                    let _ = c.read_exact(&mut a).await;
                    format!("[{}]", std::net::Ipv6Addr::from(a))
                }
                3 => {
                    let mut l = [0u8; 1];
                    let _ = c.read_exact(&mut l).await;
                    let mut n = vec![0u8; usize::from(l[0])];
                    let _ = c.read_exact(&mut n).await;
                    String::from_utf8_lossy(&n).into_owned()
                }
                _ => return,
            };
            let mut port = [0u8; 2];
            if c.read_exact(&mut port).await.is_err() {
                return;
            }
            let dest = format!("{host}:{}", u16::from_be_bytes(port));
            let Ok(mut up) = tokio::net::TcpStream::connect(dest.as_str()).await else {
                let _ = c.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                return;
            };
            stats.tunnels.fetch_add(1, Ordering::SeqCst);
            stats.targets.lock().unwrap().push(dest);
            // 以域名类型回应绑定地址，覆盖客户端按长度读掉 BND.ADDR 的分支
            if c.write_all(&[5, 0, 0, 3, 4, b'b', b'n', b'd', b'x', 0x1F, 0x90]).await.is_err() {
                return;
            }
            let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
        });
    }
}

#[test]
fn h1_through_socks5_proxy() {
    let expect = big_text();
    // (TLS, socks5h 由代理解析主机名)：TLS 时保留 localhost 以匹配证书；明文经 socks5（本地解析），
    // 解析结果是本机地址，按直连规则放行，代理收到的是 IP
    for (tls, remote_dns) in [(true, true), (false, false), (true, false)] {
        let (rt, port, roots, _) = start_h1(Scenario::Big, tls, b"http/1.1", H1_DEFAULT);
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let pport = listener.local_addr().unwrap().port();
        let pstats = Arc::new(ProxyStats::default());
        rt.spawn(serve_socks5(listener, Some(("u", "p@ss")), pstats.clone()));
        let scheme = if remote_dns { "socks5h" } else { "socks5" };
        let mut target = local_target(port, roots, tls);
        target.proxy = Some(Proxy::parse(&format!("{scheme}://u:p%40ss@127.0.0.1:{pport}")).unwrap());

        let client = NetClient::spawn().unwrap();
        for i in 0..2 {
            let (text, err) = client_round(&client, &target);
            assert_eq!(err, None, "[{scheme} tls={tls}] 第 {i} 次经 SOCKS5 请求出错");
            assert!(text == expect, "[{scheme} tls={tls}]");
        }
        assert_eq!(pstats.tunnels.load(Ordering::SeqCst), 1, "[{scheme} tls={tls}] 隧道内的连接应被复用");
        let want = if remote_dns { format!("localhost:{port}") } else { format!("127.0.0.1:{port}") };
        assert_eq!(pstats.targets.lock().unwrap()[0], want, "[{scheme} tls={tls}]");

        // 命令行路径同样可用
        let o = run_client_target(H1, target.clone());
        assert_eq!(o.error, None, "[{scheme} tls={tls}]");
        assert!(o.text == expect);

        // 凭据错误 / 缺少凭据：给出明确提示
        target.proxy = Some(Proxy::parse(&format!("{scheme}://u:bad@127.0.0.1:{pport}")).unwrap());
        let e = run_client_target(H1, target.clone()).error.unwrap_or_default();
        assert!(e.contains("认证失败"), "[{scheme} tls={tls}] {e}");
        target.proxy = Some(Proxy::parse(&format!("{scheme}://127.0.0.1:{pport}")).unwrap());
        let e = run_client_target(H1, target).error.unwrap_or_default();
        assert!(e.contains("需要认证"), "[{scheme} tls={tls}] {e}");
    }
}

#[test]
fn cleartext_via_socks5h_requires_opt_in() {
    // socks5h 由代理解析主机名，无法确认明文请求的去向：与 HTTP 代理同样需要显式放行
    let (rt, port, roots, _) = start_h1(Scenario::Big, false, b"", H1_DEFAULT);
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let pport = listener.local_addr().unwrap().port();
    let pstats = Arc::new(ProxyStats::default());
    rt.spawn(serve_socks5(listener, None, pstats.clone()));
    let mut target = local_target(port, roots, false);
    target.proxy = Some(Proxy::parse(&format!("socks5h://127.0.0.1:{pport}")).unwrap());
    let o = run_client_target(H1, target.clone());
    assert!(o.error.unwrap_or_default().contains("代理"));
    assert_eq!(pstats.tunnels.load(Ordering::SeqCst), 0, "被拒绝时不应向代理发出任何请求");
    target.allow_insecure_http = true;
    let o = run_client_target(H1, target);
    assert_eq!(o.error, None);
    assert_eq!(pstats.tunnels.load(Ordering::SeqCst), 1);
}

#[test]
fn h2_requires_alpn_h2() {
    // 服务器不支持 ALPN：TLS 握手成功但未协商出 h2，必须由客户端主动拒绝。
    let (_rt, port, roots, _) = start_h2(Scenario::Big, b"");
    let e = run_client(H2, port, roots, test_timeouts()).error.unwrap_or_default();
    assert!(e.contains("ALPN"), "{e}");

    // 服务器只支持 http/1.1：rustls 在握手阶段即以 no_application_protocol 失败。
    let (_rt, port, roots, _) = start_h2(Scenario::Big, b"http/1.1");
    let o = run_client(H2, port, roots, test_timeouts());
    assert!(o.error.is_some() && o.text.is_empty());

    // 明文地址：HTTP/2 只支持 https
    let mut t = local_target(1, Arc::new(RootCertStore::empty()), false);
    t.timeouts = test_timeouts();
    assert!(run_client_target(H2, t).error.unwrap_or_default().contains("https"));
}

#[test]
fn h2_through_connect_proxy() {
    let (rt, port, roots, accepts) = start_h2(Scenario::Big, b"h2");
    let (pport, pstats) = start_proxy(&rt, Some("Basic dTpw"));
    let mut target = local_target(port, roots, true);
    target.proxy = Some(Proxy::parse(&format!("http://u:p@127.0.0.1:{pport}")).unwrap());
    let o = run_client_target(H2, target.clone());
    assert_eq!(o.error, None);
    assert!(o.text == big_text(), "经代理的 HTTP/2 内容不符（{} 字节）", o.text.len());
    assert_eq!(pstats.tunnels.load(Ordering::SeqCst), 1, "应经 CONNECT 隧道连接");
    assert_eq!(accepts.load(Ordering::SeqCst), 1);
    // 缺少凭据：407 应给出明确提示
    target.proxy = Some(Proxy::parse(&format!("127.0.0.1:{pport}")).unwrap());
    assert!(run_client_target(H2, target).error.unwrap_or_default().contains("407"));
}
