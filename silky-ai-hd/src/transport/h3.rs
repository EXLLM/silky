//! QUIC + HTTP/3 传输。
//!
//! `H3Session` 可被多个请求并发共享（GUI 客户端的连接池会复用它，省掉 QUIC 握手），命令行版本每次新建一条。
//! TLS 配置按 (根证书, ALPN) 缓存，重连时可用会话票据恢复。

use std::{
    fmt,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::{anyhow, ensure};
use bytes::{Buf, Bytes};
use h3::error::{Code, StreamError};
use http::{HeaderMap, Request, StatusCode};
use quinn::{Endpoint, IdleTimeout, VarInt};

use crate::{
    diag,
    net::{
        self, ApiKey, CLOSE_GRACE, CONN_WINDOW, MAX_RESPONSE_HEADER_BYTES, NetTarget, Proto,
        ResponseBody, STREAM_WINDOW, SendError, Timeouts, TlsVersions, Transport,
    },
    spsc::BytesProducer,
};

const H3_NO_ERROR: u32 = 0x100;
const H3_INTERNAL_ERROR: u32 = 0x102;
/// 关闭会话后留给连接驱动任务发出 CONNECTION_CLOSE 的时间（它在下一次被调度时就会发出）
const CLOSE_FLUSH: Duration = Duration::from_millis(15);
/// [DONE] 之后为等到流的 FIN 最多再读的字节数；超过说明流远未结束，直接取消
const MAX_FIN_DRAIN: usize = 64 << 10;

type H3Sender = h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>;
type H3Stream = h3::client::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>;

#[derive(Debug, Default, Clone, Copy)]
pub struct H3;

impl Transport for H3 {
    const NAME: &'static str = "QUIC / HTTP/3";

    async fn stream_chat_body(
        &self,
        target: &NetTarget,
        key: &ApiKey,
        body: Bytes,
        prod: &mut BytesProducer,
    ) -> anyhow::Result<()> {
        let t = &target.timeouts;
        diag!(">>> [QUIC] 正在建立 HTTP/3 握手...");
        let session = tokio::time::timeout(t.connect, connect(target))
            .await
            .map_err(|_| anyhow!("HTTP/3 连接超时 ({:?})", t.connect))??;
        diag!(">>> [QUIC] HTTP/3 连接成功，通道已激活");

        let res = net::with_total_deadline(t, stream_on(&session, target, key, body, prod)).await;
        session.close().await;
        res
    }
}

pub struct H3Session {
    endpoint: Endpoint,
    sender: H3Sender,
    driver: tokio::task::AbortHandle,
}

impl H3Session {
    /// 连接驱动任务已退出（对端关闭、空闲超时或出错），不能再发新请求
    pub fn is_closed(&self) -> bool {
        self.driver.is_finished()
    }

    /// 发送 CONNECTION_CLOSE(H3_NO_ERROR)，等它离开本机后返回。
    ///
    /// 不等连接排空：`wait_idle` 要等完 3 个 PTO 的 draining 期，公网上通常超过 `CLOSE_GRACE`，
    /// 原实现因此每次都在退出前白等满 200ms。CONNECTION_CLOSE 在连接驱动任务下一次运行时就已发出，
    /// draining 期只是为了应答对端迟到的包，对端收不到这些应答也会按自己的空闲超时清理
    pub async fn close(self) {
        let endpoint = self.endpoint.clone();
        drop(self);
        let _ = tokio::time::timeout(CLOSE_FLUSH, endpoint.wait_idle()).await;
    }
}

impl Drop for H3Session {
    /// 任何路径丢弃会话（包括 Happy Eyeballs 竞速中落败但已握手成功的连接）都必须关闭端点并终止驱动任务，
    /// 否则 keep-alive 会让孤儿连接与后台任务一直存活。
    fn drop(&mut self) {
        self.endpoint.close(VarInt::from_u32(H3_NO_ERROR), b"done");
        self.driver.abort();
    }
}

fn client_config(target: &NetTarget) -> anyhow::Result<quinn::ClientConfig> {
    // QUIC 要求 TLS 1.3；配置被缓存，会话票据跨连接共享
    let tls = net::cached_tls_config(&target.roots, &[b"h3"], TlsVersions::Tls13)?;
    let mut quic_cfg = quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(tls)?,
    ));

    let mut transport = quinn::TransportConfig::default();
    // 尚无 RTT 样本时的初值。规范默认 333ms 使首个 PTO 约为 1s：Initial 包（ClientHello）一旦丢失，
    // 握手要白等一秒才重传。取 100ms（与 Chrome 相同），丢包时约 300ms 即重传；真实 RTT 更大时
    // 至多多发一个 Initial，第一个 RTT 样本到达后即按实测值计算
    transport.initial_rtt(Duration::from_millis(100));
    // 空闲连接留在池里时靠 keep-alive 维持 NAT 映射
    transport.keep_alive_interval(Some(Duration::from_secs(10)));
    transport.max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(60_000))));
    transport.stream_receive_window(STREAM_WINDOW.into());
    transport.receive_window(CONN_WINDOW.into());
    // 服务器不应发起双向流；单向流只需控制流 + QPACK 编解码流
    transport.max_concurrent_bidi_streams(0u32.into());
    transport.max_concurrent_uni_streams(16u32.into());
    // 不使用 QUIC DATAGRAM，省掉接收缓冲
    transport.datagram_receive_buffer_size(None);
    quic_cfg.transport_config(Arc::new(transport));

    Ok(quic_cfg)
}

async fn try_one(
    addr: SocketAddr,
    host: Arc<str>,
    config: quinn::ClientConfig,
) -> anyhow::Result<H3Session> {
    let bind: SocketAddr = if addr.is_ipv6() {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    };

    let mut endpoint = Endpoint::client(bind).map_err(|e| anyhow!("{addr}: 本地绑定失败: {e}"))?;
    endpoint.set_default_client_config(config);

    let fail = |endpoint: &Endpoint, e: &dyn fmt::Display| {
        endpoint.close(VarInt::from_u32(H3_INTERNAL_ERROR), b"err");
        anyhow!("{addr}: {e}")
    };

    let connecting = endpoint
        .connect(addr, &host)
        .map_err(|e| fail(&endpoint, &format_args!("连接发起失败: {e}")))?;
    let conn = connecting.await.map_err(|e| fail(&endpoint, &e))?;
    let (mut driver, sender) = h3::client::builder()
        // 默认值为 VarInt::MAX（不设限）；该值也会通过 SETTINGS 告知服务器。
        .max_field_section_size(u64::from(MAX_RESPONSE_HEADER_BYTES))
        // 不发 GREASE：h3 只在“同一个 SendRequest 的首个请求”结束时附带一个保留帧，而这里每个请求都
        // 克隆一份 sender，标记从未被清掉，结果每个请求在 FIN 前都多写一帧；连接建立时还要多开一条
        // GREASE 单向流。关掉后首个飞行更小，也避开个别中间设备/服务器对保留类型处理不当
        .send_grease(false)
        .build(h3_quinn::Connection::new(conn))
        .await
        .map_err(|e| fail(&endpoint, &e))?;

    let driver = tokio::spawn(async move {
        let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
    })
    .abort_handle();

    Ok(H3Session {
        endpoint,
        sender,
        driver,
    })
}

pub async fn connect(target: &NetTarget) -> anyhow::Result<H3Session> {
    ensure!(target.unix.is_none(), "Unix 套接字只走 HTTP/1.1");
    ensure!(target.tls, "HTTP/3 只支持 https 地址");
    let addrs = net::resolve(&target.host, target.port).await?;
    let config = client_config(target)?;
    let host: Arc<str> = target.host.as_str().into();
    net::race_connect(&target.host, addrs, target.timeouts.per_addr, Proto::Quic, move |addr| {
        try_one(addr, host.clone(), config.clone())
    })
    .await
}

/// 响应体。提前放弃（解码出错、输出超限、用户取消）时不必另行通知服务器：quinn 释放未读完的接收流时
/// 自动发送 STOP_SENDING，服务器随即停止发送。
///
/// 原实现在 Drop 里再以 H3_REQUEST_CANCELLED 调一次 `stop_sending`，并用“读取是否进行中”的标志躲开
/// h3-quinn 的一处 `unwrap()`：底层 quinn 流被一次未完成的读取占用时，`stop_sending` 会 panic。
/// 但这个标志判断不了全部情形——h3 会先把已缓冲的 DATA 交出来，而底层读取仍挂起、流仍在那个 future 里，
/// `recv_data` 此时已正常返回。于是服务器在 [DONE] 之后稍晚才发 FIN（很常见）时，释放响应体就让网络线程
/// panic：命令行版本明明收全了回复，却以“网络线程异常终止”和失败退出码结束。只为换一个更好看的错误码
/// （quinn 自动发送的是 0），不值得冒这个风险
pub struct H3Body {
    stream: H3Stream,
}

impl ResponseBody for H3Body {
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Bytes>> {
        // h3_quinn 的数据块本身就是 Bytes，copy_to_bytes 对其是零拷贝。
        match self.stream.recv_data().await? {
            Some(mut b) => Ok(Some(b.copy_to_bytes(b.remaining()))),
            None => Ok(None),
        }
    }
}

/// 服务器明确没有处理该请求：GOAWAY 之后（RFC 9114 §5.2）或 H3_REQUEST_REJECTED（§4.1.1）
fn unprocessed(e: &StreamError) -> bool {
    matches!(e, StreamError::RemoteClosing { .. })
        || matches!(e, StreamError::RemoteTerminate { code, .. } if *code == Code::H3_REQUEST_REJECTED)
}

/// 在会话上发出一个请求并等到响应头。`reused` 表示会话来自连接池：
/// 此时连接级错误多半是会话已失效（对端空闲关闭、网络切换），归为可重试。
pub async fn send(
    s: &H3Session,
    req: Request<()>,
    body: Option<Bytes>,
    t: &Timeouts,
    reused: bool,
) -> Result<(StatusCode, HeaderMap, H3Body), SendError> {
    let classify = |e: StreamError, what: &str| {
        let stale = reused && matches!(e, StreamError::ConnectionError { .. });
        let err = anyhow!("HTTP/3 {what}失败: {e}");
        if unprocessed(&e) || stale { SendError::Unprocessed(err) } else { SendError::Failed(err) }
    };
    net::within_header_timeout(t, async {
        let mut sender = s.sender.clone();
        // 打开流失败说明请求根本没发出去
        let mut stream = sender
            .send_request(req)
            .await
            .map_err(|e| SendError::Unprocessed(anyhow!("HTTP/3 连接不可用: {e}")))?;
        if let Some(b) = body {
            // 请求体未完整送达前服务器不可能处理该请求
            stream
                .send_data(b)
                .await
                .map_err(|e| SendError::Unprocessed(anyhow!("HTTP/3 发送请求体失败: {e}")))?;
        }
        stream.finish().await.map_err(|e| classify(e, "结束请求流"))?;
        let resp = stream.recv_response().await.map_err(|e| classify(e, "接收响应头"))?;
        let (parts, ()) = resp.into_parts();
        Ok((parts.status, parts.headers, H3Body { stream }))
    })
    .await
}

/// 在已有会话上完成一次流式聊天
pub async fn stream_on(
    s: &H3Session,
    target: &NetTarget,
    key: &ApiKey,
    body: Bytes,
    prod: &mut BytesProducer,
) -> anyhow::Result<()> {
    let t = &target.timeouts;
    let req = target.chat_request_with(key, body.len())?;
    let (status, headers, mut rb) = send(s, req, Some(body), t, false).await?;
    net::check_response(status, &headers, &mut rb, t).await?;
    net::pump_sse(&mut rb, prod, t, target.show_reasoning).await?;
    // pump_sse 返回前已结束生产端，UI 不必等这一步：读到 FIN 再释放，流以正常完成告终，
    // 而不是以 STOP_SENDING(H3_REQUEST_CANCELLED) 中止一个已经成功的请求
    net::drain_body(&mut rb, CLOSE_GRACE, MAX_FIN_DRAIN).await;
    Ok(())
}
