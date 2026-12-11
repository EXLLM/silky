//! 请求目标 `NetTarget`：地址解析、请求头与路径构造，Unix 套接字地址，明文 HTTP 策略。

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, bail, ensure};
use http::{HeaderName, HeaderValue, Method, Request};
use http::header::{ACCEPT, ACCEPT_ENCODING, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, USER_AGENT};
use rustls::RootCertStore;

use crate::dialect::{ANTHROPIC_VERSION, Dialect};

use super::*;

/// (主机, 端口, 是否 TLS, 代理主机端口, Unix 套接字路径)
pub type ConnKey = (String, u16, bool, Option<(String, u16)>, Option<PathBuf>);

/// 经 Unix 套接字连接时的主机名，只用于 `Host` 头（本机服务）
pub const UNIX_HOST: &str = "localhost";

#[derive(Clone)]
pub struct NetTarget {
    pub host: String,
    pub port: u16,
    pub roots: Arc<RootCertStore>,
    pub timeouts: Timeouts,
    /// API 根路径，以 `/` 开头、不含结尾斜杠，为空表示服务挂在根上；聊天接口为 `{base_path}/chat/completions`
    pub base_path: String,
    /// false 表示明文 HTTP（仅 HTTP/1.1 传输支持）
    pub tls: bool,
    /// 是否把 `reasoning_content` 以 `[思考]` 段落送给 UI
    pub show_reasoning: bool,
    /// 允许经明文 HTTP 把 API Key 发往公网地址。默认只放行本机与内网地址
    pub allow_insecure_http: bool,
    /// HTTP/1.1 经此代理（HTTP CONNECT 隧道或 SOCKS5）连接；HTTP/3 走 UDP，不经代理
    pub proxy: Option<Proxy>,
    /// 聊天接口的写法：决定路径、鉴权头与流式响应怎么解（见 dialect.rs）
    pub dialect: Dialect,
    /// Gemini 把模型写在路径里；别的接口不看它
    pub model: String,
    /// 攒原生记录（请求带了工具时，见 dialect.rs）
    pub record: bool,
    /// 经这个 Unix 域套接字连接：只走明文 HTTP/1.1，不经 DNS 与代理；host 固定为 `UNIX_HOST`
    pub unix: Option<PathBuf>,
}

impl NetTarget {
    pub fn deepseek() -> Self {
        Self {
            host: DEFAULT_HOST.to_owned(),
            port: DEFAULT_PORT,
            roots: webpki_roots(),
            timeouts: Timeouts::default(),
            base_path: DEFAULT_BASE_PATH.to_owned(),
            tls: true,
            show_reasoning: SHOW_REASONING,
            allow_insecure_http: false,
            proxy: None,
            dialect: Dialect::Chat,
            model: String::new(),
            record: false,
            unix: None,
        }
    }

    /// 解析用户填写的 API 地址。接受：
    /// `https://api.deepseek.com`、`https://api.openai.com/v1`、`http://127.0.0.1:11434/v1`、
    /// 不带协议的 `api.deepseek.com`（按 https），Unix 套接字（见 `split_unix`），以及误把完整接口地址
    /// `…/chat/completions`、`…/models` 粘进来的情况。没写路径时补 `/v1`
    ///
    /// 错误信息不回显原始地址：其中可能带有凭据（`user:pass@`）或查询串里的密钥（`?key=…`）
    pub fn from_url(url: &str) -> anyhow::Result<Self> {
        let raw = url.trim();
        ensure!(!raw.is_empty(), "API 地址不能为空");
        let (tls, host, port, path, unix) = if let Some(u) = split_unix(raw) {
            let (sock, path) = u?;
            (false, UNIX_HOST.to_owned(), 80, path, Some(sock))
        } else {
            let (tls, rest) = if let Some(r) = strip_prefix_ci(raw, "https://") {
                (true, r)
            } else if let Some(r) = strip_prefix_ci(raw, "http://") {
                (false, r)
            } else if let Some((scheme, _)) = raw.split_once("://") {
                let scheme = if scheme.len() <= 16
                    && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
                {
                    scheme
                } else {
                    "?"
                };
                bail!("不支持的协议 {scheme}://（仅 http / https）");
            } else {
                (true, raw)
            };
            let (authority, path) = match rest.find(['/', '?', '#']) {
                Some(i) => (&rest[..i], &rest[i..]),
                None => (rest, ""),
            };
            ensure!(!authority.is_empty(), "API 地址缺少主机名");
            ensure!(!authority.contains('@'), "API 地址不应包含用户信息");
            // 密码里含 `/`、`?`、`#` 时 `@` 落在了主机名之后，主机部分只剩 `user:pa`：报错时不能回显它
            let (host, port) = parse_authority(authority, if tls { 443 } else { 80 })
                .map_err(|e| if rest.contains('@') { anyhow!("API 地址的主机名或端口无效") } else { e })?;
            (tls, host, port, path, None)
        };
        let path = path.split(['?', '#']).next().unwrap_or("");

        let mut base = path.trim_end_matches('/').to_owned();
        // 去掉接口部分后剩下的就是根路径，即便为空（服务挂在根上，如 `https://host/chat/completions`）。
        // 原实现把它也当作“没写路径”补成 `/v1`，用户粘贴的接口被改写成 `/v1/chat/completions`
        let mut explicit = false;
        for suffix in ["/chat/completions", "/completions", "/responses", "/messages", "/models"] {
            if base.ends_with(suffix) {
                base.truncate(base.len() - suffix.len());
                explicit = true;
                break;
            }
        }
        let base = base.trim_end_matches('/');
        ensure!(
            base.bytes().all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\'),
            "API 路径含非法字符"
        );
        let base_path = if base.is_empty() && !explicit { DEFAULT_BASE_PATH.to_owned() } else { base.to_owned() };
        Ok(Self {
            host: host.to_ascii_lowercase(),
            port,
            roots: webpki_roots(),
            timeouts: Timeouts::default(),
            base_path,
            tls,
            show_reasoning: SHOW_REASONING,
            allow_insecure_http: false,
            proxy: None,
            dialect: Dialect::Chat,
            model: String::new(),
            record: false,
            unix,
        })
    }

    /// 连接复用的键：主机、端口、是否 TLS、代理与 Unix 套接字都相同才共享连接
    pub fn conn_key(&self) -> ConnKey {
        let proxy = self.proxy.as_ref().map(|p| (p.host.clone(), p.port));
        (self.host.clone(), self.port, self.tls, proxy, self.unix.clone())
    }

    pub fn origin(&self) -> String {
        format!("{}://{}", if self.tls { "https" } else { "http" }, self.authority())
    }

    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == if self.tls { 443 } else { 80 } {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    /// 总是带端口的 `host:port`（CONNECT 请求目标）
    pub fn host_port(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn chat_path(&self) -> String {
        self.dialect.chat_path(&self.base_path, &self.model)
    }

    /// 模型列表。Anthropic、Gemini 默认一页只给几十个，要一次拿全
    pub fn models_path(&self) -> String {
        match self.dialect {
            Dialect::Anthropic => format!("{}/models?limit=1000", self.base_path),
            Dialect::Gemini => format!("{}/models?pageSize=1000", self.base_path),
            Dialect::Chat | Dialect::Responses => format!("{}/models", self.base_path),
        }
    }

    /// 按接口写法加上鉴权头。Anthropic 官方只认 `x-api-key`；兼容它的别家（DeepSeek、Kimi、通义）多半认 Bearer，两个都带
    pub(super) fn auth(&self, b: http::request::Builder, key: &ApiKey) -> anyhow::Result<http::request::Builder> {
        Ok(match self.dialect {
            Dialect::Chat | Dialect::Responses => b.header(AUTHORIZATION, key.bearer()?),
            Dialect::Anthropic => {
                let b = b.header("x-api-key", key.header_value("")?).header("anthropic-version", ANTHROPIC_VERSION);
                if self.host == "api.anthropic.com" { b } else { b.header(AUTHORIZATION, key.bearer()?) }
            }
            Dialect::Gemini => b.header("x-goog-api-key", key.header_value("")?),
        })
    }

    /// 流式聊天请求头（请求体另行发送，长度为 `body_len`）
    pub fn chat_request_with(&self, key: &ApiKey, body_len: usize) -> anyhow::Result<Request<()>> {
        Ok(self
            .auth(Request::post(format!("{}{}", self.origin(), self.chat_path())), key)?
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "text/event-stream")
            // 不带 Accept-Encoding 等于声明“任何编码都可接受”（RFC 9110 §12.5.3），
            // 部分网关会因此把 SSE 压缩成 gzip，客户端既解不了也无法逐事件推流
            .header(ACCEPT_ENCODING, "identity")
            .header(CONTENT_LENGTH, body_len)
            .header(USER_AGENT, USER_AGENT_VALUE)
            .body(())?)
    }

    /// 内置演示请求（`PAYLOAD`），命令行版本与端到端测试使用
    pub fn chat_request(&self, key: &ApiKey) -> anyhow::Result<Request<()>> {
        self.chat_request_with(key, PAYLOAD.len())
    }

    /// 任意方法与路径的请求（搜索、语音合成、MCP）。path 含查询串，以 `/` 开头；
    /// 同样声明 `Accept-Encoding: identity`，响应体可直接解析、逐块推流
    pub fn request(
        &self,
        method: Method,
        path: &str,
        headers: &[(HeaderName, HeaderValue)],
        body_len: Option<usize>,
    ) -> anyhow::Result<Request<()>> {
        let mut b = Request::builder()
            .method(method)
            .uri(format!("{}{}", self.origin(), path))
            .header(ACCEPT_ENCODING, "identity")
            .header(USER_AGENT, USER_AGENT_VALUE);
        for (k, v) in headers {
            b = b.header(k, v.clone());
        }
        if let Some(n) = body_len {
            b = b.header(CONTENT_LENGTH, n);
        }
        Ok(b.body(())?)
    }

    /// 任意 HTTP(S) 接口地址（搜索服务、MCP 服务器）：与 `from_url` 同样的协议、主机与凭据校验，
    /// 但路径与查询串原样保留（不补 `/v1`、不剥 `/chat/completions`）。返回 (目标, 路径与查询串)
    pub fn endpoint(url: &str) -> anyhow::Result<(Self, String)> {
        let raw = url.trim();
        ensure!(!raw.is_empty(), "地址不能为空");
        let (tls, host, port, path, unix) = if let Some(u) = split_unix(raw) {
            let (sock, path) = u?;
            (false, UNIX_HOST.to_owned(), 80, path, Some(sock))
        } else {
            let (tls, rest) = if let Some(r) = strip_prefix_ci(raw, "https://") {
                (true, r)
            } else if let Some(r) = strip_prefix_ci(raw, "http://") {
                (false, r)
            } else if raw.contains("://") {
                bail!("不支持的协议（仅 http / https）");
            } else {
                (true, raw)
            };
            let (authority, path) = match rest.find(['/', '?', '#']) {
                Some(i) => (&rest[..i], &rest[i..]),
                None => (rest, ""),
            };
            ensure!(!authority.is_empty(), "地址缺少主机名");
            ensure!(!authority.contains('@'), "地址不应包含用户信息");
            let (host, port) = parse_authority(authority, if tls { 443 } else { 80 })
                .map_err(|e| if rest.contains('@') { anyhow!("地址的主机名或端口无效") } else { e })?;
            (tls, host, port, path, None)
        };
        let path = path.split('#').next().unwrap_or("");
        let path = match path {
            "" => "/".to_owned(),
            p if p.starts_with('?') => format!("/{p}"),
            p => p.to_owned(),
        };
        ensure!(
            path.bytes().all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\'),
            "地址的路径含非法字符（非 ASCII 字符请先百分号编码）"
        );
        Ok((
            Self {
                host,
                port,
                roots: webpki_roots(),
                timeouts: Timeouts::default(),
                base_path: String::new(),
                tls,
                show_reasoning: false,
                allow_insecure_http: false,
                proxy: None,
                dialect: Dialect::Chat,
                model: String::new(),
                record: false,
                unix,
            },
            path,
        ))
    }

    /// 不带请求体的 GET（如 `/models`）
    pub fn get_request(&self, key: &ApiKey, path: &str) -> anyhow::Result<Request<()>> {
        Ok(self
            .auth(Request::get(format!("{}{}", self.origin(), path)), key)?
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .header(USER_AGENT, USER_AGENT_VALUE)
            .body(())?)
    }
}

/// Unix 域套接字地址：`unix:/run/llm.sock`、`unix:/run/llm.sock:/v1`（最后一个 `:/` 之后是接口路径），
/// 或 `http+unix://%2Frun%2Fllm.sock/v1`（requests-unixsocket、Docker SDK 的写法，套接字路径百分号编码）。
/// 返回 (套接字路径, 接口路径与查询串)；两种写法都不是时返回 None。套接字须为绝对路径
pub(super) fn split_unix(raw: &str) -> Option<anyhow::Result<(PathBuf, &str)>> {
    let (sock, path) = if let Some(r) = strip_prefix_ci(raw, "unix:") {
        // `unix:///run/x.sock` 与 `unix:/run/x.sock` 等价
        let r = r.strip_prefix("//").filter(|r| r.starts_with('/')).unwrap_or(r);
        let (sock, path) = r.rfind(":/").map_or((r, ""), |i| (&r[..i], &r[i + 1..]));
        (sock.to_owned(), path)
    } else if let Some(r) = strip_prefix_ci(raw, "http+unix://") {
        let (enc, path) = r.find(['/', '?', '#']).map_or((r, ""), |i| (&r[..i], &r[i..]));
        let sock = percent_decode(enc).ok().and_then(|b| String::from_utf8(b).ok());
        let Some(sock) = sock else { return Some(Err(anyhow!("Unix 套接字路径的百分号编码无效"))) };
        (sock, path)
    } else {
        return None;
    };
    Some(if !sock.starts_with('/') || sock.ends_with('/') || sock.contains('\0') {
        Err(anyhow!("Unix 套接字须写绝对路径，如 unix:/run/llm.sock"))
    } else {
        Ok((PathBuf::from(sock), path))
    })
}

/// 明文 HTTP 会把 Bearer 密钥与对话内容原样暴露在链路上。检查的是实际要连接的解析结果，
/// 因此主机名指向哪里都无法绕过（如把公网域名解析成内网地址不受影响，反之则被拦下）。
pub fn check_cleartext_allowed(target: &NetTarget, addrs: &[SocketAddr]) -> anyhow::Result<()> {
    if target.tls || target.allow_insecure_http {
        return Ok(());
    }
    if let Some(a) = addrs.iter().find(|a| !is_local_ip(a.ip())) {
        bail!(
            "拒绝经明文 HTTP 向公网地址 {a} 发送 API Key；请改用 https，\
             或确认风险后设置 PIPE_ALLOW_INSECURE_HTTP=1"
        );
    }
    Ok(())
}

/// 本机、私有网段与链路本地地址（含 IPv4 映射的 IPv6）。未指定地址（`0.0.0.0` / `::`）作为目的地址时
/// 连的就是本机；本地 LLM 推理服务把监听地址 `0.0.0.0:11434` 原样展示，常被直接填进 API 地址
pub fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_local_ip(IpAddr::V4(v4));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || (seg0 & 0xfe00) == 0xfc00
                || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

/// 解析 `host[:port]` / `[v6][:port]`。主机名转小写
pub(super) fn parse_authority(authority: &str, default_port: u16) -> anyhow::Result<(String, u16)> {
    let parse_port = |p: &str| -> anyhow::Result<u16> {
        // `u16::from_str` 接受前导 `+`，这里只认纯数字
        ensure!(!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()), "端口无效: {authority}");
        p.parse().map_err(|_| anyhow!("端口无效: {authority}"))
    };
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let end = v6.find(']').ok_or_else(|| anyhow!("IPv6 地址缺少 ]: {authority}"))?;
        let host = &v6[..end];
        // 方括号内必须是合法 IPv6 字面量（不支持 zone id），否则 `[a:b]` 之类会混进主机名
        ensure!(host.parse::<Ipv6Addr>().is_ok(), "IPv6 地址无效: {authority}");
        let port = match &v6[end + 1..] {
            "" => default_port,
            p => parse_port(p.strip_prefix(':').ok_or_else(|| anyhow!("端口无效: {authority}"))?)?,
        };
        (host, port)
    } else {
        match authority.split_once(':') {
            // 未加方括号的主机名不能再含冒号：`::1` 不能被拆成主机 `:`、端口 1
            Some((h, p)) => (h, parse_port(p)?),
            None => (authority, default_port),
        }
    };
    ensure!(
        !host.is_empty()
            && (host.contains(':')
                || host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))),
        "主机名含非法字符: {host}"
    );
    ensure!(port != 0, "端口不能为 0");
    Ok((host.to_ascii_lowercase(), port))
}
