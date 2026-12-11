//! 建连：TCP / TLS 握手，地址交错排序，Happy Eyeballs 竞速与记住上次成功的地址。

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, ensure};
use rustls::pki_types::ServerName;
use tokio::{net::TcpStream, task::JoinSet};
use tokio_rustls::TlsConnector;

use super::*;

pub async fn tcp_connect(addr: SocketAddr) -> anyhow::Result<TcpStream> {
    let tcp = TcpStream::connect(addr)
        .await
        .map_err(|e| anyhow!("{addr}: TCP 连接失败: {e}"))?;
    tcp.set_nodelay(true)?;
    Ok(tcp)
}

pub async fn tls_handshake(
    tcp: TcpStream,
    server_name: ServerName<'static>,
    tls: &TlsConnector,
) -> anyhow::Result<TlsTcp> {
    let peer = tcp.peer_addr().map_or_else(|_| "?".to_owned(), |a| a.to_string());
    tls.connect(server_name, tcp)
        .await
        .map_err(|e| anyhow!("{peer}: TLS 握手失败: {e}"))
}

/// 去重后按地址族交替排列（RFC 8305 §4），首个地址族沿用解析器给出的优先顺序。
pub fn interleave_by_family(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let (mut v6, mut v4) = (Vec::new(), Vec::new());
    let mut prefer_v6 = None;
    for a in addrs {
        let fam = if a.is_ipv6() { &mut v6 } else { &mut v4 };
        if fam.contains(&a) {
            continue;
        }
        prefer_v6.get_or_insert(a.is_ipv6());
        fam.push(a);
    }
    let (first, second) = if prefer_v6.unwrap_or(true) {
        (v6, v4)
    } else {
        (v4, v6)
    };
    let mut out = Vec::with_capacity(first.len() + second.len());
    let (mut a, mut b) = (first.into_iter(), second.into_iter());
    loop {
        match (a.next(), b.next()) {
            (None, None) => break,
            (x, y) => out.extend(x.into_iter().chain(y)),
        }
    }
    out.truncate(MAX_ADDR_CANDIDATES);
    out
}

pub async fn resolve(host: &str, port: u16) -> anyhow::Result<Vec<SocketAddr>> {
    let found = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| anyhow!("DNS 解析 {host} 失败: {e}"))?;
    let addrs = interleave_by_family(found);
    ensure!(!addrs.is_empty(), "DNS 解析 {host} 无可用候选地址");
    Ok(addrs)
}

/// 建连所用的传输层：决定 Happy Eyeballs 的错峰间隔；同一主机的 TCP 与 QUIC 可能走不同的地址族，胜出记录分开存
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto {
    Tcp,
    Quic,
}

impl Proto {
    pub(super) fn stagger(self) -> Duration {
        match self {
            Self::Tcp => HE_STAGGER,
            Self::Quic => HE_STAGGER_QUIC,
        }
    }
}

/// 最近一次竞速胜出的地址，按 (主机, 端口, 传输层) 记录。RFC 8305 §4 允许参考历史结果给候选排序：
/// 某个地址族被静默丢包时（家用路由器 IPv6 坏掉、某个地址不提供 QUIC），只有第一次建连需要等满错峰间隔，
/// 之后先试上次成功的地址。记录失效（地址变了、那条路也坏了）时照常回落到其余候选
pub(super) type Winner = (String, u16, Proto, SocketAddr);

pub(super) static WINNERS: Mutex<Vec<Winner>> = Mutex::new(Vec::new());

pub(super) const MAX_WINNERS: usize = 32;

pub(super) fn last_winner_first(host: &str, proto: Proto, addrs: &mut [SocketAddr]) {
    let Some(port) = addrs.first().map(SocketAddr::port) else { return };
    let winners = WINNERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&(.., won)) = winners.iter().find(|(h, p, pr, _)| h == host && *p == port && *pr == proto) else {
        return;
    };
    if let Some(i) = addrs.iter().position(|a| *a == won) {
        // 其余候选保持原有的地址族交替顺序
        addrs[..=i].rotate_right(1);
    }
}

pub(super) fn remember_winner(host: &str, proto: Proto, addr: SocketAddr) {
    let mut winners = WINNERS.lock().unwrap_or_else(|e| e.into_inner());
    match winners.iter_mut().find(|(h, p, pr, _)| h == host && *p == addr.port() && *pr == proto) {
        Some(w) => w.3 = addr,
        None => {
            if winners.len() >= MAX_WINNERS {
                winners.remove(0);
            }
            winners.push((host.to_owned(), addr.port(), proto, addr));
        }
    }
}

/// Happy Eyeballs 竞速：先试上次胜出的地址，之后每隔错峰间隔启动下一个候选，失败则立即启动下一个，取最先成功者。
/// 落败但已建立的连接随 JoinSet 释放而被丢弃（各传输的会话类型在 Drop 中负责关闭）。
pub async fn race_connect<T, F, Fut>(
    host: &str,
    mut addrs: Vec<SocketAddr>,
    per_addr: Duration,
    proto: Proto,
    attempt: F,
) -> anyhow::Result<T>
where
    T: Send + 'static,
    F: Fn(SocketAddr) -> Fut,
    Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
{
    let spawn = |set: &mut JoinSet<(SocketAddr, anyhow::Result<T>)>, addr: SocketAddr| {
        let fut = attempt(addr);
        set.spawn(async move {
            let r = tokio::time::timeout(per_addr, fut)
                .await
                .unwrap_or_else(|_| Err(anyhow!("{addr}: 握手超时 ({per_addr:?})")));
            (addr, r)
        });
    };

    last_winner_first(host, proto, &mut addrs);
    let mut queue = addrs.into_iter();
    let mut set = JoinSet::new();
    let mut last_err = None;
    if let Some(a) = queue.next() {
        spawn(&mut set, a);
    }

    loop {
        tokio::select! {
            biased;
            r = set.join_next() => {
                let e = match r {
                    Some(Ok((addr, Ok(s)))) => {
                        remember_winner(host, proto, addr);
                        return Ok(s);
                    }
                    Some(Ok((_, Err(e)))) => e,
                    Some(Err(e)) => e.into(),
                    None => break,
                };
                last_err = Some(e);
                if let Some(a) = queue.next() {
                    spawn(&mut set, a);
                }
            }
            () = tokio::time::sleep(proto.stagger()), if queue.len() != 0 => {
                if let Some(a) = queue.next() {
                    spawn(&mut set, a);
                }
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow!("所有候选地址均连接失败")))
}
