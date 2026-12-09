//! TLS：根证书、客户端配置（缓存以复用会话票据）、连接器与 SNI。

use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{anyhow, ensure};
use rustls::RootCertStore;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::pki_types::pem::PemObject;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use super::*;

/// 内置 webpki 根证书再加上 PEM 中的额外根证书（自签名的本地服务、企业内网 TLS 检查代理等）
pub fn roots_with_pem(pem: &[u8]) -> anyhow::Result<Arc<RootCertStore>> {
    let mut roots = (*webpki_roots()).clone();
    let mut added = 0;
    for cert in CertificateDer::pem_slice_iter(pem) {
        roots.add(cert.map_err(|e| anyhow!("CA 证书 PEM 解析失败: {e:?}"))?)?;
        added += 1;
    }
    ensure!(added > 0, "CA 文件中没有证书");
    Ok(Arc::new(roots))
}

pub fn webpki_roots() -> Arc<RootCertStore> {
    static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            Arc::new(roots)
        })
        .clone()
}

/// 允许的 TLS 版本。QUIC 强制 TLS 1.3；TCP 上同时允许 1.2 以兼容老旧服务器、负载均衡与内网网关
/// （rustls 的 TLS 1.2 只提供 ECDHE + AEAD 套件并要求 EMS，不存在降级到弱算法的问题）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsVersions {
    Tls13,
    Tls12And13,
}

/// 构造 TLS 客户端配置；不启用 0-RTT（早期数据可被重放）。
pub fn tls_client_config(
    roots: Arc<RootCertStore>,
    alpn: &[&[u8]],
    versions: TlsVersions,
) -> anyhow::Result<rustls::ClientConfig> {
    let versions: &[&'static rustls::SupportedProtocolVersion] = match versions {
        TlsVersions::Tls13 => &[&rustls::version::TLS13],
        TlsVersions::Tls12And13 => &[&rustls::version::TLS13, &rustls::version::TLS12],
    };
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(versions)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    tls.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    tls.enable_early_data = false;
    Ok(tls)
}

/// 按 (根证书, ALPN, 版本) 缓存的 TLS 配置。会话票据缓存挂在 `ClientConfig` 上：
/// 原实现每次连接都新建配置，等于禁用了会话恢复，每次都做完整握手（多一次证书链校验与密钥交换）。
/// 键里保存 `Arc` 本身（而不是裸指针），保证比较 `ptr_eq` 时对方不会被释放后地址复用。
pub fn cached_tls_config(
    roots: &Arc<RootCertStore>,
    alpn: &[&[u8]],
    versions: TlsVersions,
) -> anyhow::Result<Arc<rustls::ClientConfig>> {
    type Entry = (Arc<RootCertStore>, Vec<Vec<u8>>, TlsVersions, Arc<rustls::ClientConfig>);
    const MAX_ENTRIES: usize = 16;
    static CACHE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = cache.iter().find(|e| {
        Arc::ptr_eq(&e.0, roots) && e.2 == versions && e.1.iter().map(Vec::as_slice).eq(alpn.iter().copied())
    }) {
        return Ok(e.3.clone());
    }
    let cfg = Arc::new(tls_client_config(roots.clone(), alpn, versions)?);
    if cache.len() >= MAX_ENTRIES {
        cache.remove(0);
    }
    cache.push((roots.clone(), alpn.iter().map(|p| p.to_vec()).collect(), versions, cfg.clone()));
    Ok(cfg)
}

pub type TlsTcp = tokio_rustls::client::TlsStream<TcpStream>;

/// TCP 上的 TLS（允许 1.2 与 1.3）
pub fn tls_connector(target: &NetTarget, alpn: &[&[u8]]) -> anyhow::Result<TlsConnector> {
    Ok(TlsConnector::from(cached_tls_config(&target.roots, alpn, TlsVersions::Tls12And13)?))
}

/// 证书校验用的服务器名；IP 字面量按 IP 地址校验
pub fn server_name(target: &NetTarget) -> anyhow::Result<ServerName<'static>> {
    ServerName::try_from(target.host.clone()).map_err(|e| anyhow!("非法主机名 {:?}: {e}", target.host))
}
