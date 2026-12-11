//! HTTP / SOCKS5 代理配置、代理认证，以及 NO_PROXY 匹配。

use std::{env, fmt};
use std::net::IpAddr;

use anyhow::{anyhow, ensure};
use http::HeaderValue;
use zeroize::Zeroizing;

use super::*;

/// 代理协议
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    /// HTTP 正向代理（CONNECT 隧道）
    Http,
    /// SOCKS5（RFC 1928，可选 RFC 1929 用户名/密码认证）。`remote_dns`（`socks5h://`）为 true 时由代理解析
    /// 目标主机名；否则（`socks5://`）在本地解析，把 IP 交给代理
    Socks5 { remote_dns: bool },
}

/// 正向代理：HTTP（CONNECT 隧道）或 SOCKS5。凭据只以敏感头 / 自清零缓冲的形式保存，Debug 与 Display 均脱敏
#[derive(Clone)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
    pub kind: ProxyKind,
    /// HTTP 代理：预编码的 `Proxy-Authorization: Basic …`
    pub(super) auth: Option<HeaderValue>,
    /// SOCKS5 代理：(用户名, 密码)，长度已按 RFC 1929 校验
    pub(super) socks_auth: Option<(Secret, Secret)>,
}

/// 释放时清零的字节串
pub(super) type Secret = Zeroizing<Vec<u8>>;

impl fmt::Display for Proxy {
    /// `scheme://host:port`，不含凭据
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = match self.kind {
            ProxyKind::Http => "http",
            ProxyKind::Socks5 { remote_dns: false } => "socks5",
            ProxyKind::Socks5 { remote_dns: true } => "socks5h",
        };
        if self.host.contains(':') {
            write!(f, "{scheme}://[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{scheme}://{}:{}", self.host, self.port)
        }
    }
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let auth = self.auth.is_some() || self.socks_auth.is_some();
        write!(f, "Proxy({self}{})", if auth { ", auth=***" } else { "" })
    }
}

impl Proxy {
    /// `http://` / `socks5://` / `socks5h://` + `[user:pass@]host[:port]`；省略协议按 http、省略端口按 1080
    /// （与 curl 一致）。用户名/密码支持百分号编码
    pub fn parse(url: &str) -> anyhow::Result<Self> {
        let raw = url.trim().trim_end_matches('/');
        let (kind, rest) = if let Some(r) = strip_prefix_ci(raw, "http://") {
            (ProxyKind::Http, r)
        } else if let Some(r) = strip_prefix_ci(raw, "socks5h://") {
            (ProxyKind::Socks5 { remote_dns: true }, r)
        } else if let Some(r) = strip_prefix_ci(raw, "socks5://") {
            (ProxyKind::Socks5 { remote_dns: false }, r)
        } else {
            ensure!(
                !raw.contains("://"),
                "仅支持 http:// 、socks5:// 与 socks5h:// 代理（不支持 https / socks4）"
            );
            (ProxyKind::Http, raw)
        };
        ensure!(!rest.contains(['/', '?', '#']), "代理地址不应包含路径");
        let (userinfo, authority) = match rest.rsplit_once('@') {
            Some((u, a)) => (Some(u), a),
            None => (None, rest),
        };
        // 错误信息不回显地址：漏写 `@主机` 时 `user:pass` 会被当成主机与端口，回显即泄露密码
        let (host, port) =
            parse_authority(authority, 1080).map_err(|_| anyhow!("代理地址的主机名或端口无效"))?;
        let (mut auth, mut socks_auth) = (None, None);
        if let Some(u) = userinfo {
            let (user, pass) = u.split_once(':').unwrap_or((u, ""));
            let user = Zeroizing::new(percent_decode(user)?);
            let pass = Zeroizing::new(percent_decode(pass)?);
            match kind {
                ProxyKind::Http => auth = Some(basic_auth(&user, &pass)?),
                ProxyKind::Socks5 { .. } => {
                    ensure!(
                        (1..=255).contains(&user.len()) && pass.len() <= 255,
                        "SOCKS5 用户名须为 1~255 字节、密码至多 255 字节"
                    );
                    socks_auth = Some((user, pass));
                }
            }
        }
        Ok(Self { host, port, kind, auth, socks_auth })
    }

    /// HTTP 代理的 `Proxy-Authorization` 头
    pub fn auth(&self) -> Option<&HeaderValue> {
        self.auth.as_ref()
    }

    /// SOCKS5 代理的 (用户名, 密码)
    pub fn socks_auth(&self) -> Option<(&[u8], &[u8])> {
        self.socks_auth.as_ref().map(|(u, p)| (u.as_slice(), p.as_slice()))
    }

    /// 按 curl 约定从环境变量选择代理：https 目标看 `https_proxy` / `HTTPS_PROXY`，http 目标只看小写
    /// `http_proxy`（CGI 等环境会把请求头 `Proxy:` 暴露成 `HTTP_PROXY`，即 httpoxy；curl 同样忽略大写），
    /// 都回退 `all_proxy` / `ALL_PROXY`；命中 `no_proxy` / `NO_PROXY` 或目标是本机回环地址时直连
    pub fn from_env(target: &NetTarget) -> anyhow::Result<Option<Self>> {
        let get = |names: &[&str]| {
            names
                .iter()
                .find_map(|k| env::var(k).ok().filter(|v| !v.trim().is_empty()))
        };
        let primary: &[&str] = if target.tls { &["https_proxy", "HTTPS_PROXY"] } else { &["http_proxy"] };
        let Some(url) = get(primary).or_else(|| get(&["all_proxy", "ALL_PROXY"])) else {
            return Ok(None);
        };
        let no_proxy = get(&["no_proxy", "NO_PROXY"]).unwrap_or_default();
        if is_loopback_host(&target.host) || no_proxy_matches(&no_proxy, &target.host) {
            return Ok(None);
        }
        Self::parse(&url).map(Some).map_err(|e| anyhow!("代理配置无效: {e:#}"))
    }
}

/// `Basic base64(user:pass)`。中间缓冲区都预留精确容量（扩容会留下未清零的旧分配），用后清零
pub(super) fn basic_auth(user: &[u8], pass: &[u8]) -> anyhow::Result<HeaderValue> {
    const PREFIX: &[u8] = b"Basic ";
    let mut cred = Zeroizing::new(Vec::with_capacity(user.len() + 1 + pass.len()));
    cred.extend_from_slice(user);
    cred.push(b':');
    cred.extend_from_slice(pass);
    let mut v = Zeroizing::new(Vec::with_capacity(PREFIX.len() + cred.len().div_ceil(3) * 4));
    v.extend_from_slice(PREFIX);
    base64_encode(&cred, &mut v);
    debug_assert_eq!(v.len(), v.capacity(), "预留容量必须精确");
    let mut h = HeaderValue::from_bytes(&v).map_err(|_| anyhow!("代理凭据非法"))?;
    h.set_sensitive(true);
    Ok(h)
}

/// 指向本机的目标不走代理。未指定地址（`0.0.0.0` / `::`）连的也是本机：交给代理只会连到代理自己那台机器
pub(super) fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// `NO_PROXY`：逗号分隔；`*` 匹配全部；域名匹配自身及子域（前导 `.` 或 `*.` 可有可无）；IP 精确匹配或 CIDR
pub fn no_proxy_matches(no_proxy: &str, host: &str) -> bool {
    let ip = host.parse::<IpAddr>().ok();
    no_proxy.split(',').map(str::trim).filter(|e| !e.is_empty()).any(|e| {
        if e == "*" {
            return true;
        }
        if let Some((net, bits)) = e.split_once('/') {
            let net = net.trim_matches(['[', ']']);
            return match (ip, net.parse::<IpAddr>(), bits.parse::<u32>()) {
                (Some(ip), Ok(net), Ok(bits)) => cidr_contains(net, bits, ip),
                _ => false,
            };
        }
        // 去掉条目里的端口（`host:port` / `[v6]:port`）
        let e = match e.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or(v6),
            None if e.matches(':').count() == 1 => e.split(':').next().unwrap_or(e),
            None => e,
        };
        if let (Some(ip), Ok(eip)) = (ip, e.parse::<IpAddr>()) {
            return ip == eip;
        }
        // 企业配置里常见的 `*.corp.example` 写法与 `.corp.example` 等价
        let e = e.strip_prefix('*').unwrap_or(e).trim_start_matches('.').to_ascii_lowercase();
        !e.is_empty() && (host == e || host.strip_suffix(&e).is_some_and(|p| p.ends_with('.')))
    })
}

pub(super) fn cidr_contains(net: IpAddr, bits: u32, ip: IpAddr) -> bool {
    let (net, ip, width) = match (net, ip) {
        (IpAddr::V4(n), IpAddr::V4(i)) => (u128::from(u32::from(n)), u128::from(u32::from(i)), 32),
        (IpAddr::V6(n), IpAddr::V6(i)) => (u128::from(n), u128::from(i), 128),
        _ => return false,
    };
    if bits > width {
        return false;
    }
    let shift = width - bits;
    shift >= 128 || (net >> shift) == (ip >> shift)
}
