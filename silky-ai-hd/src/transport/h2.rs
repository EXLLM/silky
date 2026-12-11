//! TCP + TLS（1.2 / 1.3，ALPN h2）+ HTTP/2 传输。rustls 的 TLS 1.2 只有 ECDHE + AEAD 套件，
//! 满足 RFC 9113 §9.2 对 HTTP/2 over TLS 1.2 的要求。
//!
//! 与 HTTP/3 版本共享请求构造、竞速连接、响应校验与 SSE 拉流循环，差异只在连接建立与流控：
//! HTTP/2 的接收窗口必须由应用显式归还（`release_capacity`），否则收满初始窗口（4MB）后流会永久停滞。
//!
//! `H2Session` 可被多个请求共享（GUI 客户端的连接池），命令行版本每次新建一条。

use std::{net::SocketAddr, time::Duration};

use anyhow::{anyhow, ensure};
use bytes::Bytes;
use h2::{Reason, RecvStream, SendStream, client::SendRequest};
use http::{HeaderMap, Request, StatusCode};
use rustls::pki_types::ServerName;
use tokio::{net::TcpStream, task::JoinHandle};
use tokio_rustls::TlsConnector;

use crate::{
    diag,
    net::{
        self, ApiKey, CLOSE_GRACE, CONN_WINDOW, MAX_RESPONSE_HEADER_BYTES, NetTarget, Proto, ResponseBody,
        STREAM_WINDOW, SendError, Timeouts, TlsTcp, Transport,
    },
    spsc::BytesProducer,
    transport::h1,
};

/// [DONE] 之后为等到 END_STREAM 最多再读的字节数；超过说明流远未结束，直接取消
const MAX_END_DRAIN: usize = 64 << 10;

#[derive(Debug, Default, Clone, Copy)]
pub struct H2;

impl Transport for H2 {
    const NAME: &'static str = "TCP / TLS / HTTP/2";
    const SUPPORTS_PROXY: bool = true;

    async fn stream_chat_body(
        &self,
        target: &NetTarget,
        key: &ApiKey,
        body: Bytes,
        prod: &mut BytesProducer,
    ) -> anyhow::Result<()> {
        let t = &target.timeouts;
        diag!(">>> [TCP] 正在建立 TLS + HTTP/2 连接...");
        let session = tokio::time::timeout(t.connect, connect(target))
            .await
            .map_err(|_| anyhow!("HTTP/2 连接超时 ({:?})", t.connect))??;
        diag!(">>> [TCP] HTTP/2 连接成功，通道已激活");

        let res = net::with_total_deadline(t, stream_on(&session, target, key, body, prod)).await;
        session.close().await;
        res
    }
}

/// 后台连接驱动任务的句柄：释放即中止，避免孤儿任务。
struct AbortOnDrop(JoinHandle<()>);

impl AbortOnDrop {
    /// 给驱动任务一段时间完成优雅关闭（GOAWAY），超时则中止。
    async fn join_within(mut self, d: Duration) {
        let _ = tokio::time::timeout(d, &mut self.0).await;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct H2Session {
    send: SendRequest<Bytes>,
    driver: AbortOnDrop,
}

impl H2Session {
    /// 连接驱动任务已退出（对端 GOAWAY、连接出错或被关闭），不能再发新请求
    pub fn is_closed(&self) -> bool {
        self.driver.0.is_finished()
    }

    /// 释放全部 `SendRequest` 句柄后，h2 连接在流结束时发送 GOAWAY 并完成；给它一小段时间优雅退出。
    pub async fn close(self) {
        drop(self.send);
        self.driver.join_within(CLOSE_GRACE).await;
    }
}

/// 在已完成 TLS（且 ALPN 协商出 h2）的连接上做 HTTP/2 握手并启动驱动任务
pub async fn handshake(tls: TlsTcp, addr: SocketAddr) -> anyhow::Result<H2Session> {
    let (send, conn) = h2::client::Builder::new()
        .enable_push(false)
        .initial_window_size(STREAM_WINDOW)
        .initial_connection_window_size(CONN_WINDOW)
        .max_header_list_size(MAX_RESPONSE_HEADER_BYTES)
        .handshake::<_, Bytes>(tls)
        .await
        .map_err(|e| anyhow!("{addr}: HTTP/2 握手失败: {e}"))?;

    let driver = AbortOnDrop(tokio::spawn(async move {
        let _ = conn.await;
    }));
    Ok(H2Session { send, driver })
}

/// 只提供 h2 的 TLS 连接（命令行 HTTP/2 版本与 GUI 客户端的 `Wire::H2` 共用；不回退到 HTTP/1.1，
/// 用户明确选了 HTTP/2 时应当如实报告服务器不支持）。
/// 配置了代理时经 HTTP CONNECT / SOCKS5 隧道（与 HTTP/1.1 版本共用同一套代理逻辑）
pub async fn connect(target: &NetTarget) -> anyhow::Result<H2Session> {
    ensure!(target.unix.is_none(), "Unix 套接字只走 HTTP/1.1");
    ensure!(target.tls, "HTTP/2 传输只支持 https 地址（明文请用 HTTP/1.1）");
    let server_name = net::server_name(target)?;
    let tls = net::tls_connector(target, &[b"h2"])?;
    if let Some(proxy) = &target.proxy {
        let tcp = h1::proxy_tunnel(target, proxy).await?;
        let addr = tcp.peer_addr()?;
        return over_tls(tcp, addr, server_name, &tls).await;
    }
    let addrs = net::resolve(&target.host, target.port).await?;
    net::race_connect(&target.host, addrs, target.timeouts.per_addr, Proto::Tcp, move |addr| {
        let (server_name, tls) = (server_name.clone(), tls.clone());
        async move { over_tls(net::tcp_connect(addr).await?, addr, server_name, &tls).await }
    })
    .await
}

async fn over_tls(
    tcp: TcpStream,
    addr: SocketAddr,
    server_name: ServerName<'static>,
    tls: &TlsConnector,
) -> anyhow::Result<H2Session> {
    let s = net::tls_handshake(tcp, server_name, tls).await?;
    // 未协商出 h2（例如服务器不支持 ALPN）时直接报错，而不是让 HTTP/2 前言在 HTTP/1.1 连接上失败得莫名其妙。
    let alpn = s.get_ref().1.alpn_protocol();
    ensure!(
        alpn == Some(b"h2"),
        "{addr}: 服务器未通过 ALPN 协商 h2（实际: {:?}）",
        alpn.map(String::from_utf8_lossy)
    );
    handshake(s, addr).await
}

pub struct H2Body {
    recv: RecvStream,
    // 持有发送半边直到响应读完：提前释放可能让 h2 以 RST_STREAM(CANCEL) 结束整个流。
    _send: Option<SendStream<Bytes>>,
    /// 已交给调用方、尚未归还的流控额度。推迟到下一次读取时归还：调用方（SSE 拉流循环）
    /// 把上一块送进环之后才会再来读，UI 读得慢时背压因此一路传回上游
    unreleased: usize,
}

impl ResponseBody for H2Body {
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Bytes>> {
        if self.unreleased != 0 {
            self.recv.flow_control().release_capacity(self.unreleased)?;
            self.unreleased = 0;
        }
        let chunk = self.recv.data().await.transpose()?;
        self.unreleased = chunk.as_ref().map_or(0, Bytes::len);
        Ok(chunk)
    }
}

/// 服务器明确没有处理该流：REFUSED_STREAM（RFC 9113 §8.7），或对端以 NO_ERROR 优雅 GOAWAY 时
/// 编号大于 last_stream_id 的流（§6.8）。
///
/// 不能只看 `is_go_away()`：h2 在本端检测到协议错误、或对端以错误码 GOAWAY 时，会用同一种 GoAway 错误
/// 重置**所有**活跃流，其中包括服务器早已接收、可能正在处理的那些；把它们当作“未处理”重发，
/// 非幂等的聊天请求就会被重复计费。优雅 GOAWAY 不会影响编号不大于 last_stream_id 的流，
/// 因此带 NO_ERROR 的远端 GoAway 错误只会落在确实未被处理的流上
fn unprocessed(e: &h2::Error) -> bool {
    e.reason() == Some(Reason::REFUSED_STREAM)
        || (e.is_go_away() && e.is_remote() && e.reason() == Some(Reason::NO_ERROR))
}

/// 在会话上发出一个请求并等到响应头。`reused` 表示连接来自连接池：此时连接层 I/O 错误
/// 多半是对端早已静默关闭了空闲连接，也归为可重试。
pub async fn send(
    s: &H2Session,
    req: Request<()>,
    body: Option<Bytes>,
    t: &Timeouts,
    reused: bool,
) -> Result<(StatusCode, HeaderMap, H2Body), SendError> {
    // 复用连接上只有传输层 I/O 失败才可能是“连接早已失效”；服务器发来的 RST_STREAM（如 INTERNAL_ERROR）
    // 说明它收到并处理过这个请求，原实现在复用连接上把任何错误都当作可重试
    let stale = |e: h2::Error| {
        let retry = unprocessed(&e) || (reused && e.is_io());
        let e = anyhow!("HTTP/2 连接不可用: {e}");
        if retry { SendError::Unprocessed(e) } else { SendError::Failed(e) }
    };
    net::within_header_timeout(t, async {
        // ready() / send_request() 失败说明请求根本没发出去，任何情况下都可以安全重试
        let mut sender = s
            .send
            .clone()
            .ready()
            .await
            .map_err(|e| SendError::Unprocessed(anyhow!("HTTP/2 连接不可用: {e}")))?;
        let end_of_stream = body.is_none();
        let (resp, mut send) = sender
            .send_request(req, end_of_stream)
            .map_err(|e| SendError::Unprocessed(anyhow!("HTTP/2 发送请求失败: {e}")))?;
        let send = match body {
            Some(b) => {
                // 请求体未完整送达前服务器不可能处理该请求
                send.send_data(b, true)
                    .map_err(|e| SendError::Unprocessed(anyhow!("HTTP/2 发送请求体失败: {e}")))?;
                Some(send)
            }
            None => None,
        };
        let resp = resp.await.map_err(stale)?;
        let (parts, recv) = resp.into_parts();
        Ok((parts.status, parts.headers, H2Body { recv, _send: send, unreleased: 0 }))
    })
    .await
}

/// 在已有会话上完成一次流式聊天
pub async fn stream_on(
    s: &H2Session,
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
    // pump_sse 返回前已结束生产端，UI 不必等这一步：读到 END_STREAM 再释放，流以正常完成告终，
    // 而不是以 RST_STREAM(CANCEL) 中止一个已经成功的请求
    net::drain_body(&mut rb, CLOSE_GRACE, MAX_END_DRAIN).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_only_when_server_cannot_have_processed() {
        // REFUSED_STREAM：服务器明确没有处理，任何连接上都可重发
        assert!(unprocessed(&Reason::REFUSED_STREAM.into()));
        // 服务器以 INTERNAL_ERROR 等重置了流：它收到过这个请求，不能重发
        for r in [Reason::INTERNAL_ERROR, Reason::CANCEL, Reason::NO_ERROR, Reason::PROTOCOL_ERROR] {
            assert!(!unprocessed(&r.into()), "{r:?}");
        }
    }
}
