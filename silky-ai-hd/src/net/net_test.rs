//! net 的测试。

use std::time::Instant;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode};
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};

use super::*;

fn a(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

#[test]
fn addr_candidates_interleaved_and_deduped() {
    let got = interleave_by_family([
        a("1.1.1.1:443"),
        a("[::1]:443"),
        a("1.1.1.1:443"),
        a("2.2.2.2:443"),
        a("3.3.3.3:443"),
        a("[::2]:443"),
    ]);
    assert_eq!(
        got,
        [
            a("1.1.1.1:443"),
            a("[::1]:443"),
            a("2.2.2.2:443"),
            a("[::2]:443"),
            a("3.3.3.3:443"),
        ]
    );
}

#[test]
fn content_type_check() {
    let mut h = HeaderMap::new();
    assert!(is_event_stream(&h));
    h.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("Text/Event-Stream; charset=utf-8"),
    );
    assert!(is_event_stream(&h));
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    assert!(!is_event_stream(&h));
}

#[test]
fn api_key_validation_and_redaction() {
    assert!(ApiKey::new("  ").is_err());
    assert!(ApiKey::new("sk-a\nInjected: 1").is_err());
    assert!(ApiKey::new("sk-密钥").is_err());
    let k = ApiKey::new(" sk-abc123 ").unwrap();
    assert_eq!(format!("{k:?}"), "ApiKey(***)");
    let h = k.bearer().unwrap();
    assert!(h.is_sensitive());
    assert_eq!(h.as_bytes(), b"Bearer sk-abc123");
    assert!(
        !format!("{h:?}").contains("sk-abc123"),
        "敏感头的 Debug 不应包含密钥"
    );
}

#[test]
fn url_parsing() {
    let t = NetTarget::from_url("https://api.openai.com/v1/").unwrap();
    assert_eq!((t.host.as_str(), t.port, t.tls, t.base_path.as_str()), ("api.openai.com", 443, true, "/v1"));
    let t = NetTarget::from_url("api.deepseek.com").unwrap();
    assert_eq!((t.port, t.base_path.as_str()), (443, "/v1"));
    let t = NetTarget::from_url("http://127.0.0.1:11434/v1/chat/completions").unwrap();
    assert_eq!((t.host.as_str(), t.port, t.tls, t.base_path.as_str()), ("127.0.0.1", 11434, false, "/v1"));
    assert_eq!(t.origin(), "http://127.0.0.1:11434");
    let t = NetTarget::from_url("https://x.com/api/openai/v1/models").unwrap();
    assert_eq!(t.base_path, "/api/openai/v1");
    let t = NetTarget::from_url("https://[::1]:8443").unwrap();
    assert_eq!((t.host.as_str(), t.port), ("::1", 8443));
    assert!(NetTarget::from_url("ftp://x").is_err());
    assert!(NetTarget::from_url("https://u:p@x.com").is_err());
    assert!(NetTarget::from_url("https://x.com:abc").is_err());
    assert!(NetTarget::from_url("  ").is_err());
    // 未加方括号的 IPv6 / 多余冒号 / 非法 IPv6 字面量 / 带符号端口
    assert!(NetTarget::from_url("http://::1").is_err());
    assert!(NetTarget::from_url("http://a:b:80").is_err());
    assert!(NetTarget::from_url("https://[a:b]").is_err());
    assert!(NetTarget::from_url("https://[::1]x").is_err());
    assert!(NetTarget::from_url("https://x.com:+80").is_err());
    assert!(NetTarget::from_url("https://x.com:").is_err());
}

#[test]
fn non_ascii_scheme_prefix_does_not_panic() {
    // 协议前缀位置落在多字节字符中间：不能因切片越过字符边界而 panic
    for u in ["http中文.com", "htt中文", "https中文/v1", "ｈttps://x.com", "socks5中"] {
        let _ = NetTarget::from_url(u);
        let _ = Proxy::parse(u);
    }
    assert_eq!(strip_prefix_ci("HTTPS://x", "https://"), Some("x"));
    assert_eq!(strip_prefix_ci("http中文", "https://"), None);
}

#[test]
fn pasted_endpoint_at_root_is_kept() {
    // 粘贴的接口挂在根路径上：保留根路径，而不是改写成 /v1/chat/completions
    let t = NetTarget::from_url("https://x.com/chat/completions").unwrap();
    assert_eq!((t.base_path.as_str(), t.chat_path().as_str()), ("", "/chat/completions"));
    assert_eq!(t.models_path(), "/models");
    let t = NetTarget::from_url("https://x.com/models/").unwrap();
    assert_eq!(t.chat_path(), "/chat/completions");
    // 没写路径时仍补 /v1
    for u in ["https://x.com", "https://x.com/", "https://x.com?a=1"] {
        assert_eq!(NetTarget::from_url(u).unwrap().chat_path(), "/v1/chat/completions", "{u}");
    }
}

#[test]
fn url_errors_do_not_echo_secrets() {
    for (u, secret) in [
        ("socks5://user:hunter2@x.com", "hunter2"),
        ("https://user:pa?ss@x.com", "user"),
        ("https://user:pa/ss@x.com", "pa"),
        ("x.com/?key=sk-live://abc", "sk-live"),
        ("https://?key=sk-123", "sk-123"),
    ] {
        let e = format!("{:#}", NetTarget::from_url(u).err().unwrap());
        assert!(!e.contains(secret), "{u} → {e}");
    }
    let e = NetTarget::from_url("ftp://x.com").err().unwrap().to_string();
    assert!(e.contains("ftp://"), "可安全回显的协议名仍应给出: {e}");
    // 不含凭据时，主机与端口错误照常给出细节
    let e = NetTarget::from_url("https://x.com:abc").err().unwrap().to_string();
    assert!(e.contains("x.com:abc"), "{e}");
}

#[test]
fn unspecified_address_counts_as_local() {
    // 本地 LLM 推理服务常把监听地址 0.0.0.0:11434 原样展示，用户直接填进 API 地址
    let t = NetTarget::from_url("http://0.0.0.0:11434/v1").unwrap();
    assert!(check_cleartext_allowed(&t, &[a("0.0.0.0:11434"), a("[::]:11434")]).is_ok());
    // 指向本机，交给代理只会连到代理自己：直连
    assert!(is_loopback_host("0.0.0.0") && is_loopback_host("::"));
    assert!(!is_loopback_host("10.0.0.1"));
}

#[test]
fn cleartext_policy() {
    let mut t = NetTarget::from_url("http://example.com").unwrap();
    let local = [a("127.0.0.1:80"), a("192.168.1.2:80"), a("[::1]:80"), a("[fd00::1]:80"), a("[::ffff:10.0.0.1]:80")];
    assert!(check_cleartext_allowed(&t, &local).is_ok());
    let e = check_cleartext_allowed(&t, &[a("127.0.0.1:80"), a("8.8.8.8:80")]).unwrap_err();
    assert!(e.to_string().contains("8.8.8.8"));
    assert!(check_cleartext_allowed(&t, &[a("[2001:db8::1]:80")]).is_err());
    t.allow_insecure_http = true;
    assert!(check_cleartext_allowed(&t, &[a("8.8.8.8:80")]).is_ok());
    let https = NetTarget::from_url("https://example.com").unwrap();
    assert!(check_cleartext_allowed(&https, &[a("8.8.8.8:443")]).is_ok());
}

#[test]
fn proxy_parsing_and_no_proxy() {
    let p = Proxy::parse("http://us%40er:p%3Ass@proxy.corp:3128/").unwrap();
    assert_eq!((p.host.as_str(), p.port), ("proxy.corp", 3128));
    // base64("us@er:p:ss")
    assert_eq!(p.auth().unwrap().as_bytes(), b"Basic dXNAZXI6cDpzcw==");
    assert!(p.auth().unwrap().is_sensitive());
    assert!(!format!("{p:?}").contains("dXN"));
    let p = Proxy::parse("10.0.0.1").unwrap();
    assert_eq!((p.port, p.auth().is_none()), (1080, true));
    assert!(Proxy::parse("https://x:1").is_err());
    assert!(Proxy::parse("socks4://x:1").is_err());
    assert!(Proxy::parse("http://u:%zz@x:1").is_err());
    assert!(Proxy::parse("http://u:%+5@x:1").is_err(), "百分号编码不应接受符号位");
    // 漏写 `@主机`：错误信息不能回显被误当成地址的密码
    let e = Proxy::parse("http://admin:s3cret").unwrap_err().to_string();
    assert!(!e.contains("s3cret"), "{e}");

    let p = Proxy::parse("SOCKS5H://u%3A1:p@127.0.0.1:7890").unwrap();
    assert_eq!((p.kind, p.port), (ProxyKind::Socks5 { remote_dns: true }, 7890));
    assert_eq!(p.socks_auth(), Some((&b"u:1"[..], &b"p"[..])));
    assert!(p.auth().is_none());
    assert_eq!(p.to_string(), "socks5h://127.0.0.1:7890");
    assert!(!format!("{p:?}").contains("u:1"));
    let p = Proxy::parse("socks5://[::1]").unwrap();
    assert_eq!((p.kind, p.port, p.socks_auth()), (ProxyKind::Socks5 { remote_dns: false }, 1080, None));
    assert_eq!(p.to_string(), "socks5://[::1]:1080");
    // RFC 1929：用户名不能为空，长度至多 255
    assert!(Proxy::parse("socks5://:p@x:1").is_err());
    assert!(Proxy::parse(&format!("socks5://{}:p@x:1", "u".repeat(256))).is_err());

    let np = " .corp.example, api.x.com:443, 10.0.0.0/8, [fd00::]/8, ::1, *.wild.example, . ";
    assert!(no_proxy_matches(np, "a.corp.example"));
    assert!(no_proxy_matches(np, "corp.example"));
    assert!(!no_proxy_matches(np, "evilcorp.example"));
    assert!(no_proxy_matches(np, "api.x.com"));
    assert!(no_proxy_matches(np, "10.2.3.4"));
    assert!(!no_proxy_matches(np, "11.2.3.4"));
    assert!(no_proxy_matches(np, "fd12::1"));
    assert!(no_proxy_matches(np, "a.wild.example") && no_proxy_matches(np, "wild.example"));
    assert!(!no_proxy_matches(np, "notwild.example"));
    assert!(!no_proxy_matches(np, "example"), "孤立的 `.` 不应匹配任何主机");
    assert!(no_proxy_matches("*", "anything"));
    assert!(!no_proxy_matches("", "anything"));
    assert!(no_proxy_matches("0.0.0.0/0", "8.8.8.8"));
}

#[test]
fn base64_vectors() {
    for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg==")] {
        let mut v = Vec::new();
        base64_encode(i.as_bytes(), &mut v);
        assert_eq!(v, o.as_bytes());
    }
}

#[test]
fn tls_config_cached_per_key() {
    let r = webpki_roots();
    let a = cached_tls_config(&r, &[b"http/1.1"], TlsVersions::Tls12And13).unwrap();
    let b = cached_tls_config(&r, &[b"http/1.1"], TlsVersions::Tls12And13).unwrap();
    let c = cached_tls_config(&r, &[b"h3"], TlsVersions::Tls13).unwrap();
    assert!(Arc::ptr_eq(&a, &b), "同一键应复用配置（以复用 TLS 会话票据）");
    assert!(!Arc::ptr_eq(&a, &c));
}

#[test]
fn rejects_compressed_stream() {
    let mut h = HeaderMap::new();
    assert!(check_identity_encoding(&h).is_ok());
    h.insert(CONTENT_ENCODING, HeaderValue::from_static("identity"));
    assert!(check_identity_encoding(&h).is_ok());
    h.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    assert!(check_identity_encoding(&h).is_err());

    // 非流式请求（模型列表）同样检查：否则 gzip 正文只会被报成“不是合法 JSON”
    let t = Timeouts::default();
    let mut body = Chunks([Bytes::from_static(b"\x1f\x8b\x08")].into());
    let e = rt().block_on(check_status(StatusCode::OK, &h, &mut body, &t)).unwrap_err();
    assert!(e.to_string().contains("gzip"), "{e}");
    assert!(rt().block_on(check_status(StatusCode::OK, &HeaderMap::new(), &mut body, &t)).is_ok());
}

#[test]
fn drain_body_reports_whether_end_was_reached() {
    let mut body = Chunks([Bytes::from_static(b"tail"), Bytes::new()].into());
    assert!(rt().block_on(drain_body(&mut body, Duration::from_secs(1), 16)));
    // 剩余正文超过上限：放弃等待结尾
    let mut body = Chunks([Bytes::from(vec![0u8; 32])].into());
    assert!(!rt().block_on(drain_body(&mut body, Duration::from_secs(1), 16)));
    // 结尾迟迟不来：超时放弃
    struct Never;
    impl ResponseBody for Never {
        async fn next_chunk(&mut self) -> anyhow::Result<Option<Bytes>> {
            std::future::pending().await
        }
    }
    assert!(!rt().block_on(drain_body(&mut Never, Duration::from_millis(20), 16)));
}

#[test]
fn authority_formats_ipv6_and_port() {
    let mut t = NetTarget::deepseek();
    assert_eq!(t.authority(), "api.deepseek.com");
    t.host = "::1".into();
    t.port = 8443;
    assert_eq!(t.authority(), "[::1]:8443");
    let req = t.chat_request(&ApiKey::new("k").unwrap()).unwrap();
    assert_eq!(req.uri().authority().unwrap().as_str(), "[::1]:8443");
    assert_eq!(
        req.headers()[CONTENT_LENGTH],
        PAYLOAD.len().to_string().as_str()
    );
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn race_starts_next_immediately_on_failure() {
    let t0 = Instant::now();
    let r = rt().block_on(race_connect(
        "race-fail-fast.test",
        vec![a("10.0.0.1:1"), a("10.0.0.2:2")],
        Duration::from_secs(5),
        Proto::Tcp,
        |addr: SocketAddr| async move {
            if addr.port() == 1 {
                bail!("refused")
            }
            Ok(addr.port())
        },
    ));
    assert_eq!(r.unwrap(), 2);
    assert!(t0.elapsed() < HE_STAGGER, "首个候选失败后不应等满错峰间隔");
}

#[test]
fn race_staggers_and_reports_last_error() {
    let t0 = Instant::now();
    let r: anyhow::Result<()> = rt().block_on(race_connect(
        "race-stagger.test",
        vec![a("10.0.0.1:1"), a("10.0.0.2:2")],
        Duration::from_millis(400),
        Proto::Tcp,
        |addr: SocketAddr| async move {
            // 首个候选挂起直至超时，第二个应在错峰间隔后启动并失败。
            if addr.port() == 1 {
                std::future::pending::<()>().await;
            }
            bail!("second failed")
        },
    ));
    let e = format!("{:#}", r.unwrap_err());
    assert!(e.contains("握手超时") || e.contains("second failed"));
    assert!(t0.elapsed() >= Duration::from_millis(400));
}

/// 首个候选静默无响应（不提供 QUIC 的地址、被丢包的地址族），第二个立即成功：返回所需的时间
fn race_with_silent_first(host: &str, proto: Proto) -> (Duration, u16) {
    let t0 = Instant::now();
    let port = rt()
        .block_on(race_connect(
            host,
            vec![a("[2001:db8::1]:443"), a("192.0.2.1:443")],
            Duration::from_secs(5),
            proto,
            |addr: SocketAddr| async move {
                if addr.is_ipv6() {
                    std::future::pending::<()>().await;
                }
                Ok(addr.port())
            },
        ))
        .unwrap();
    (t0.elapsed(), port)
}

#[test]
fn quic_race_uses_shorter_stagger() {
    // QUIC 的失败总是静默的：只等 HE_STAGGER_QUIC，而不是 TCP 的 HE_STAGGER
    let (quic, _) = race_with_silent_first("race-quic.test", Proto::Quic);
    assert!(quic >= HE_STAGGER_QUIC && quic < HE_STAGGER, "{quic:?}");
    let (tcp, _) = race_with_silent_first("race-tcp.test", Proto::Tcp);
    assert!(tcp >= HE_STAGGER, "{tcp:?}");
}

#[test]
fn race_tries_last_winner_first() {
    // 第一次要等满错峰间隔才轮到能连通的 IPv4；记住它之后，同一主机再连直接先试它
    let (first, _) = race_with_silent_first("race-memo.test", Proto::Tcp);
    assert!(first >= HE_STAGGER, "{first:?}");
    let (again, _) = race_with_silent_first("race-memo.test", Proto::Tcp);
    assert!(again < HE_STAGGER_QUIC, "应先试上次胜出的地址: {again:?}");
    // 记录按传输层区分：TCP 的经验不套用到 QUIC
    let (quic, _) = race_with_silent_first("race-memo.test", Proto::Quic);
    assert!(quic >= HE_STAGGER_QUIC, "{quic:?}");

    // 胜者不在本次候选里（地址变了）：顺序不变
    let mut addrs = vec![a("[2001:db8::9]:443"), a("192.0.2.9:443")];
    last_winner_first("race-memo.test", Proto::Tcp, &mut addrs);
    assert_eq!(addrs, [a("[2001:db8::9]:443"), a("192.0.2.9:443")]);
    // 胜者排到最前，其余保持交替顺序
    let mut addrs = vec![a("[2001:db8::1]:443"), a("192.0.2.5:443"), a("[2001:db8::2]:443"), a("192.0.2.1:443")];
    last_winner_first("race-memo.test", Proto::Tcp, &mut addrs);
    assert_eq!(addrs, [a("192.0.2.1:443"), a("[2001:db8::1]:443"), a("192.0.2.5:443"), a("[2001:db8::2]:443")]);
}

struct Chunks(std::collections::VecDeque<Bytes>);

impl ResponseBody for Chunks {
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Bytes>> {
        Ok(self.0.pop_front())
    }
}

#[test]
fn pump_sse_finishes_producer_before_returning() {
    const EV: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n";
    let (mut p, mut c) = crate::spsc::byte_spsc_channel(|| {});
    let mut body = Chunks([Bytes::from_static(EV), Bytes::from_static(b"data: [DONE]\n\n")].into());
    rt().block_on(pump_sse(&mut body, &mut p, &Timeouts::default(), false)).unwrap();
    // 调用方尚未 finish，消费端此刻就应看到流结束：之后的连接回收/关闭不再拖慢 UI
    let (a, _, fin) = c.readable();
    assert!(fin && a == b"x");
    assert!(c.take_error().is_none());

    // 截断时不 finish，留给调用方以错误结束
    let (mut p, mut c) = crate::spsc::byte_spsc_channel(|| {});
    let mut body = Chunks([Bytes::from_static(EV)].into());
    let e = rt().block_on(pump_sse(&mut body, &mut p, &Timeouts::default(), false)).unwrap_err();
    assert!(e.to_string().contains("截断"));
    assert!(!c.readable().2);
}

#[test]
fn total_deadline_fires() {
    let t = Timeouts {
        stream_total: Duration::from_millis(20),
        ..Timeouts::default()
    };
    let r: anyhow::Result<()> = rt().block_on(with_total_deadline(&t, async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        Ok(())
    }));
    assert!(r.unwrap_err().to_string().contains("总时长"));
}

#[test]
fn unix_socket_urls() {
    let t = NetTarget::from_url("unix:/run/llm.sock").unwrap();
    assert_eq!(t.unix.as_deref(), Some(std::path::Path::new("/run/llm.sock")));
    assert_eq!((t.host.as_str(), t.tls, t.base_path.as_str()), (UNIX_HOST, false, "/v1"));
    assert_eq!(t.authority(), "localhost");
    let t = NetTarget::from_url("unix:///run/x.sock:/api/v1/chat/completions").unwrap();
    assert_eq!((t.unix.as_deref(), t.base_path.as_str()), (Some(std::path::Path::new("/run/x.sock")), "/api/v1"));
    let t = NetTarget::from_url("HTTP+UNIX://%2Fvar%2Frun%2Fa%20b.sock/v1/models").unwrap();
    assert_eq!((t.unix.as_deref(), t.base_path.as_str()), (Some(std::path::Path::new("/var/run/a b.sock")), "/v1"));
    let (t, path) = NetTarget::endpoint("unix:/tmp/mcp.sock:/mcp?x=1").unwrap();
    assert_eq!((t.unix.as_deref(), path.as_str()), (Some(std::path::Path::new("/tmp/mcp.sock")), "/mcp?x=1"));
    let (_, path) = NetTarget::endpoint("http+unix://%2Ftmp%2Fs.sock").unwrap();
    assert_eq!(path, "/");
    // 相对路径、以 `/` 结尾、坏的百分号编码、NUL
    for u in ["unix:run/x.sock", "unix:", "unix:/run/", "http+unix://run.sock/v1", "http+unix://%2Fx%zz/v1", "unix:/a\0b"] {
        assert!(NetTarget::from_url(u).is_err(), "{u}");
    }
    // 不同套接字不共享连接；套接字目标与同名 TCP 目标也不共享
    let a = NetTarget::from_url("unix:/run/a.sock").unwrap().conn_key();
    assert_ne!(a, NetTarget::from_url("unix:/run/b.sock").unwrap().conn_key());
    assert_ne!(a, NetTarget::from_url("http://localhost").unwrap().conn_key());
    // 不读代理环境变量（目标是 localhost）
    assert!(Proxy::from_env(&NetTarget::from_url("unix:/run/a.sock").unwrap()).is_ok());
}
