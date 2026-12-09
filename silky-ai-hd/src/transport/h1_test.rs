//! h1.rs 的测试。

    use super::*;

    fn head(raw: &str) -> anyhow::Result<Head> {
        parse_head(raw.as_bytes(), false)
    }

    /// 用内存管道喂给解析器，按 `split` 字节切分以覆盖所有边界
    fn body_of(raw: &[u8], split: usize) -> (anyhow::Result<Vec<u8>>, bool) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (mut w, r) = tokio::io::duplex(64);
            let raw = raw.to_vec();
            tokio::spawn(async move {
                for c in raw.chunks(split.max(1)) {
                    if w.write_all(c).await.is_err() {
                        return;
                    }
                }
            });
            let mut conn = H1Conn::new(Box::new(r));
            let h = match read_head(&mut conn, false, false).await {
                Ok(h) => h,
                Err(e) => return (Err(e.into()), false),
            };
            let mut b = H1Body::new(conn, &h);
            let mut out = Vec::new();
            let r = async {
                while let Some(c) = b.next_chunk().await? {
                    out.extend_from_slice(&c);
                }
                anyhow::Ok(())
            }
            .await;
            let complete = b.is_complete();
            (r.map(|()| out), complete)
        })
    }

    #[test]
    fn chunked_every_split() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                    5;ext=1\r\nhello\r\n1 \nX\n0\r\nTrailer: v\r\n\r\n";
        for k in 1..raw.len() {
            let (r, done) = body_of(raw, k);
            assert_eq!(r.unwrap(), b"helloX", "split {k}");
            assert!(done);
        }
    }

    #[test]
    fn content_length_and_close_delimited() {
        let (r, done) = body_of(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc", 2);
        assert_eq!((r.unwrap(), done), (b"abc".to_vec(), true));
        let (r, _) = body_of(b"HTTP/1.0 200 OK\r\n\r\nuntil-close", 4);
        assert_eq!(r.unwrap(), b"until-close");
        let (r, _) = body_of(b"HTTP/1.1 204 No Content\r\nContent-Length: 9\r\n\r\n", 4);
        assert_eq!(r.unwrap(), b"");
    }

    #[test]
    fn truncation_detected() {
        let (r, _) = body_of(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc", 64);
        assert!(r.unwrap_err().to_string().contains("截断"));
        let (r, _) = body_of(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab", 64);
        assert!(r.unwrap_err().to_string().contains("截断"));
        // 缺少结束块
        let (r, _) = body_of(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n", 64);
        assert!(r.is_err());
    }

    /// 发完给定字节后读取以 UnexpectedEof 失败：模拟 TLS 对端不发 close_notify 就断开
    struct EofAfter(&'static [u8]);

    impl AsyncRead for EofAfter {
        fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            if self.0.is_empty() {
                return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
            }
            let n = self.0.len().min(buf.remaining());
            buf.put_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for EofAfter {
        fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
            Poll::Ready(Ok(b.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn tls_eof_without_close_notify() {
        let read_all = |raw: &'static [u8]| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            rt.block_on(async {
                let mut conn = H1Conn::new(Box::new(EofAfter(raw)));
                let h = read_head(&mut conn, false, false).await.map_err(anyhow::Error::from)?;
                let mut b = H1Body::new(conn, &h);
                let mut out = Vec::new();
                while let Some(c) = b.next_chunk().await? {
                    out.extend_from_slice(&c);
                }
                anyhow::Ok(out)
            })
        };
        // 有明确长度时报截断，而不是 rustls 的底层错误
        let e = read_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc").unwrap_err().to_string();
        assert!(e.contains("截断"), "{e}");
        // 读到关闭为止的响应照常宽容
        assert_eq!(read_all(b"HTTP/1.1 200 OK\r\n\r\nabc").unwrap(), b"abc");
    }

    #[test]
    fn rejects_malformed_and_ambiguous_framing() {
        assert!(head("HTTP/2 200\r\n\r\n").is_err());
        assert!(head("ICY 200 OK\r\n\r\n").is_err());
        assert!(head("HTTP/1.1 20 OK\r\n\r\n").is_err());
        assert!(head("HTTP/1.1 2000 OK\r\n\r\n").is_err());
        assert!(head("HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n").is_err());
        assert!(head("HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\n").is_err());
        assert!(head("HTTP/1.1 200 OK\r\nContent-Length: 1\x01\r\n\r\n").is_err());
        assert!(head("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n").is_err());
        assert!(head("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, chunked\r\n\r\n").is_err());
        assert!(parse_chunk_size(b"+5").is_err());
        assert!(parse_chunk_size(b"").is_err());
        assert!(parse_chunk_size(b"11111111111111111").is_err());
        assert_eq!(parse_chunk_size(b"1A ; x=y").unwrap(), 26);
        assert_eq!(parse_chunk_size(b" 1a ").unwrap(), 26);

        // TE 与 CL 并存：以 chunked 为准，但不复用连接
        let h = head("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
        assert_eq!(h.framing, Framing::Chunked);
        assert!(!h.keep_alive);
        // HTTP/1.0 带 chunked：照常解码，但不复用
        let h = head("HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n").unwrap();
        assert_eq!((h.framing, h.keep_alive), (Framing::Chunked, false));
        // 同值重复的 Content-Length 合法；identity 视为无传输编码
        let h = head("HTTP/1.1 200 OK\r\nContent-Length: 4, 4\r\nTransfer-Encoding: identity\r\n\r\n").unwrap();
        assert_eq!((h.framing, h.keep_alive), (Framing::Length(4), true));
        let h = head("HTTP/1.1 200 OK\r\nConnection: Close\r\nContent-Length: 4\r\n\r\n").unwrap();
        assert!(!h.keep_alive);
        let h = head("HTTP/1.0 200 OK\r\nConnection: keep-alive\r\nContent-Length: 4\r\n\r\n").unwrap();
        assert!(h.keep_alive);
        assert!(!head("HTTP/1.1 200 OK\r\n\r\n").unwrap().keep_alive, "读到关闭为止的响应不可复用");
    }

    #[test]
    fn lenient_with_legacy_servers() {
        // 无原因短语、LF 行尾、HTTP/1.2 视同 1.1
        assert_eq!(head("HTTP/1.1 200\n\n").unwrap().status, 200);
        assert!(head("HTTP/1.2 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap().keep_alive);
        // obs-fold 续行展开为空格；字段名后空白；无冒号垃圾行与非法非关键字段被跳过
        let h = head(
            "HTTP/1.1 200 OK\r\nX-Long: a\r\n  b\r\n\tc\r\nServer : legacy\r\ngarbage line\r\n\
             Bad Name: x\r\nX-Ctl: a\x01b\r\nContent-Length: 0\r\n\r\n",
        )
        .unwrap();
        assert_eq!(h.headers["x-long"], "a b c");
        assert_eq!(h.headers["server"], "legacy");
        assert!(!h.headers.contains_key("x-ctl"));
        assert_eq!(h.framing, Framing::Length(0));
        // 折行接到 Content-Length 上仍按严格规则校验
        assert!(head("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n 2\r\n\r\n").is_err());
    }

    #[test]
    fn keep_alive_timeout_and_suspicious_whitespace() {
        let h = head("HTTP/1.1 200 OK\r\nKeep-Alive: max=100, Timeout=\"5\"\r\nContent-Length: 0\r\n\r\n").unwrap();
        assert_eq!((h.keep_alive, h.keep_alive_timeout), (true, Some(Duration::from_secs(5))));
        let h = head("HTTP/1.1 200 OK\r\nKeep-Alive: timeout=abc\r\nContent-Length: 0\r\n\r\n").unwrap();
        assert_eq!(h.keep_alive_timeout, None);
        // 定界字段名与冒号之间有空白：照常解码，但不复用连接；非定界字段不受影响
        let h = head("HTTP/1.1 200 OK\r\nTransfer-Encoding : chunked\r\n\r\n").unwrap();
        assert_eq!((h.framing, h.keep_alive), (Framing::Chunked, false));
        let h = head("HTTP/1.1 200 OK\r\nContent-Length\t: 3\r\n\r\n").unwrap();
        assert_eq!((h.framing, h.keep_alive), (Framing::Length(3), false));
        let h = head("HTTP/1.1 200 OK\r\nServer : x\r\nContent-Length: 3\r\n\r\n").unwrap();
        assert!(h.keep_alive);
    }

    #[test]
    fn idle_connection_liveness_probe() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            let pair = || async {
                let (c, s) = tokio::join!(TcpStream::connect(addr), l.accept());
                (H1Conn::plain(c.unwrap()), s.unwrap().0)
            };
            // 对端安静地开着：可复用
            let (mut c, _s) = pair().await;
            assert!(c.is_reusable());
            // 对端已关闭（FIN）
            let (mut c, s) = pair().await;
            drop(s);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!c.is_reusable(), "对端关闭后不应复用");
            // 空闲期间收到数据（如 408）
            let (mut c, mut s) = pair().await;
            s.write_all(b"HTTP/1.1 408 Request Timeout\r\n\r\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!c.is_reusable(), "空闲时收到数据不应复用");
        });
    }

    #[test]
    fn socks5_wire_format() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let proxy = Proxy::parse("socks5h://us:pw@127.0.0.1:1").unwrap();
            let (mut client, mut server) = tokio::io::duplex(1024);
            let fake = tokio::spawn(async move {
                let mut got = Vec::new();
                let mut b = [0u8; 4];
                server.read_exact(&mut b).await.unwrap();
                got.extend_from_slice(&b);
                server.write_all(&[5, 2]).await.unwrap();
                let mut a = [0u8; 1 + 1 + 2 + 1 + 2];
                server.read_exact(&mut a).await.unwrap();
                got.extend_from_slice(&a);
                server.write_all(&[1, 0]).await.unwrap();
                let mut c = [0u8; 4 + 1 + 9 + 2];
                server.read_exact(&mut c).await.unwrap();
                got.extend_from_slice(&c);
                // 成功，绑定地址为 IPv6，之后紧跟隧道里的数据：客户端不能多读
                server.write_all(&[5, 0, 0, 4]).await.unwrap();
                server.write_all(&[0; 16 + 2]).await.unwrap();
                server.write_all(b"TUNNEL").await.unwrap();
                got
            });
            socks5_tunnel(&mut client, &proxy, &Dest::Name("a.example", 443)).await.unwrap();
            let mut rest = [0u8; 6];
            client.read_exact(&mut rest).await.unwrap();
            assert_eq!(&rest, b"TUNNEL");
            let got = fake.await.unwrap();
            let mut want = vec![5, 2, 0, 2, 1, 2, b'u', b's', 2, b'p', b'w', 5, 1, 0, 3, 9];
            want.extend_from_slice(b"a.example");
            want.extend_from_slice(&443u16.to_be_bytes());
            assert_eq!(got, want);

            // 拒绝连接：错误信息带上原因
            let proxy = Proxy::parse("socks5://127.0.0.1:1").unwrap();
            let (mut client, mut server) = tokio::io::duplex(1024);
            tokio::spawn(async move {
                let mut b = [0u8; 3];
                server.read_exact(&mut b).await.unwrap();
                server.write_all(&[5, 0]).await.unwrap();
                let mut c = [0u8; 4 + 4 + 2];
                server.read_exact(&mut c).await.unwrap();
                assert_eq!(&c[..8], &[5, 1, 0, 1, 10, 0, 0, 1]);
                server.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            });
            let dest = Dest::Addr("10.0.0.1:80".parse().unwrap());
            let e = socks5_tunnel(&mut client, &proxy, &dest).await.unwrap_err().to_string();
            assert!(e.contains("连接被拒绝") && e.contains("10.0.0.1:80"), "{e}");
        });
    }

    #[test]
    fn interim_responses_bounded() {
        let many = "HTTP/1.1 103 Early Hints\r\n\r\n".repeat(MAX_INTERIM + 1);
        let (r, _) = body_of(format!("{many}HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").as_bytes(), 512);
        assert!(r.unwrap_err().to_string().contains("1xx"));
        let few = "HTTP/1.1 100 Continue\r\n\r\n".repeat(3);
        let (r, _) = body_of(format!("{few}\r\nHTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nz").as_bytes(), 7);
        assert_eq!(r.unwrap(), b"z");
    }

    #[test]
    fn head_size_and_count_limits() {
        let many: String = (0..MAX_HEADERS + 1).map(|i| format!("x-{i}: v\r\n")).collect();
        assert!(head(&format!("HTTP/1.1 200 OK\r\n{many}\r\n")).is_err());
        let big = format!("HTTP/1.1 200 OK\r\nx: {}\r\n\r\n", "a".repeat(MAX_RESPONSE_HEADER_BYTES as usize));
        let (r, _) = body_of(big.as_bytes(), 4096);
        assert!(r.unwrap_err().to_string().contains("上限"));
    }

    #[test]
    fn request_encoding() {
        let t = NetTarget::from_url("http://127.0.0.1:8080/v1").unwrap();
        let key = ApiKey::new("sk-x").unwrap();
        let req = t.chat_request_with(&key, 2).unwrap();
        let wire = encode_request(&req, b"{}", &RequestForm::Origin).unwrap();
        let s = String::from_utf8(wire.to_vec()).unwrap();
        assert!(
            s.starts_with("POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nConnection: keep-alive\r\n"),
            "{s}"
        );
        assert!(s.contains("\r\nAuthorization: Bearer sk-x\r\n"));
        assert!(s.contains("\r\nContent-Length: 2\r\n"));
        assert!(s.contains("\r\nAccept-Encoding: identity\r\n"));
        assert!(!s.contains("Proxy-Authorization"));
        assert!(s.ends_with("\r\n\r\n{}"));
        assert_eq!(wire.capacity(), wire.len(), "不应发生扩容");

        // 经 HTTP 代理转发：绝对形式的请求行，逐个请求附带代理凭据
        let proxy = Proxy::parse("http://u:p@10.0.0.1:3128").unwrap();
        let form = RequestForm::Absolute { proxy_auth: proxy.auth().cloned() };
        let wire = encode_request(&req, b"{}", &form).unwrap();
        let s = String::from_utf8(wire.to_vec()).unwrap();
        assert!(
            s.starts_with(
                "POST http://127.0.0.1:8080/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n\
                 Connection: keep-alive\r\nProxy-Authorization: Basic dTpw\r\n"
            ),
            "{s}"
        );
        assert!(s.ends_with("\r\n\r\n{}"));
        assert_eq!(wire.capacity(), wire.len(), "不应发生扩容");
        let wire = encode_request(&req, b"", &RequestForm::Absolute { proxy_auth: None }).unwrap();
        assert!(!String::from_utf8_lossy(&wire).contains("Proxy-Authorization"));
        assert_eq!(wire.capacity(), wire.len());
    }

    #[test]
    fn cleartext_through_public_proxy_rejected() {
        // 目标在内网，但代理在公网：明文请求（含 API Key）要先穿过公网才到代理。
        // 应在连接代理之前就拒绝（203.0.113.0/24 为文档保留网段，真去连只会超时）
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for p in ["http://203.0.113.7:3128", "socks5://203.0.113.7:1080", "socks5h://203.0.113.7:1080"] {
            let mut t = NetTarget::from_url("http://192.168.1.20:11434/v1").unwrap();
            t.proxy = Some(Proxy::parse(p).unwrap());
            let t0 = std::time::Instant::now();
            let Err(e) = rt.block_on(connect(&t)) else { panic!("[{p}] 应被拒绝") };
            let e = format!("{e:#}");
            assert!(e.contains("203.0.113.7") && e.contains("代理"), "[{p}] {e}");
            assert!(t0.elapsed() < Duration::from_secs(1), "[{p}] 不应先去连接代理");
            // 显式放行后才会去连（这里只验证不再被策略拦下）
            t.allow_insecure_http = true;
            t.timeouts.per_addr = Duration::from_millis(50);
            let e = format!("{:#}", rt.block_on(connect(&t)).err().unwrap());
            assert!(!e.contains("拒绝经明文"), "[{p}] {e}");
        }
    }

    #[test]
    fn head_scan_resumes_where_it_stopped() {
        let raw = b"\r\n\nHTTP/1.1 200 OK\nA: b\r\nC: d\r\n\r\nbody";
        // 逐字节到达：每次只追加一个字节，结果与一次到达相同
        let mut buf = BytesMut::new();
        let mut scan = HeadScan::default();
        let mut end = None;
        for &b in raw {
            buf.extend_from_slice(&[b]);
            if let Some(e) = scan.find_end(&mut buf) {
                end = Some(e);
                break;
            }
        }
        let end = end.unwrap();
        assert_eq!(&buf[..end], b"HTTP/1.1 200 OK\nA: b\r\nC: d\r\n\r\n");
        let mut all = BytesMut::from(&raw[..]);
        assert_eq!(HeadScan::default().find_end(&mut all), Some(end));

        // 首行迟迟不结束：每次只扫新到的字节，而不是从行首重扫
        let mut buf = BytesMut::new();
        let mut scan = HeadScan::default();
        for _ in 0..1000 {
            buf.extend_from_slice(b"x");
            assert_eq!(scan.find_end(&mut buf), None);
            assert_eq!((scan.line_start, scan.scanned), (0, buf.len()));
        }
        buf.extend_from_slice(b"\r\n\r\n");
        assert_eq!(scan.find_end(&mut buf), Some(1004));
    }

    #[test]
    fn early_response_survives_failed_request_write() {
        // 服务器读完请求头就回 413 并关闭，不读请求体：客户端写请求体失败，但应拿到 413 而不是 Broken pipe
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            tokio::spawn(async move {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = Vec::new();
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let mut tmp = [0u8; 4096];
                    let n = s.read(&mut tmp).await.unwrap();
                    buf.extend_from_slice(&tmp[..n]);
                }
                s.write_all(b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 9\r\nConnection: close\r\n\r\ntoo large")
                    .await
                    .unwrap();
                // 接收缓冲区里还有未读的请求体：关闭会发 RST，客户端的写入随之失败
                drop(s);
            });
            let t = NetTarget::from_url(&format!("http://127.0.0.1:{port}/v1")).unwrap();
            let big = vec![b'x'; 32 << 20];
            let req = t.chat_request_with(&ApiKey::new("k").unwrap(), big.len()).unwrap();
            let conn = H1Conn::plain(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
            let (status, _, mut body) =
                send(conn, &req, &big, &Timeouts::default(), false).await.map_err(anyhow::Error::from).unwrap();
            assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(&body.next_chunk().await.unwrap().unwrap()[..], b"too large");
            assert!(body.into_reusable(Duration::from_secs(1)).await.is_none(), "请求没发完的连接不能复用");
        });
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_roundtrip() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let sock = std::env::temp_dir().join(format!("silky-h1-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        rt.block_on(async {
            let l = tokio::net::UnixListener::bind(&sock).unwrap();
            let server = tokio::spawn(async move {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = Vec::new();
                while !buf.ends_with(b"{}") {
                    let mut tmp = [0u8; 4096];
                    let n = s.read(&mut tmp).await.unwrap();
                    assert!(n > 0, "请求没收完就断了");
                    buf.extend_from_slice(&tmp[..n]);
                }
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await.unwrap();
                String::from_utf8(buf).unwrap()
            });
            let mut t = NetTarget::from_url(&format!("unix:{}", sock.display())).unwrap();
            // 套接字目标不经代理：配了不可达的代理也照样直连
            t.proxy = Some(Proxy::parse("http://203.0.113.7:3128").unwrap());
            let req = t.chat_request_with(&ApiKey::new("k").unwrap(), 2).unwrap();
            let conn = connect(&t).await.unwrap();
            let (status, _, mut body) =
                send(conn, &req, b"{}", &Timeouts::default(), false).await.map_err(anyhow::Error::from).unwrap();
            assert_eq!(status, StatusCode::OK);
            assert_eq!(&body.next_chunk().await.unwrap().unwrap()[..], b"ok");
            let head = server.await.unwrap();
            assert!(head.starts_with("POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\n"), "{head}");

            std::fs::remove_file(&sock).unwrap();
            let e = format!("{:#}", connect(&t).await.err().unwrap());
            assert!(e.contains("Unix 套接字"), "{e}");
        });
    }
