//! 联网搜索、语音合成推流与 MCP（Streamable HTTP）经 NetClient 的端到端测试：本地起一个最小的 HTTP/1.1 服务器

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use stream_pipe::{
    client::{NetClient, Wire},
    mcp::McpSpec,
    search::{SearchProvider, search_job},
    tts::{AudioKind, audio_kind, speech_job},
};

struct Req {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_req(s: &mut BufReader<TcpStream>) -> Option<Req> {
    let mut line = String::new();
    if s.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        s.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':')?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
    }
    let len = headers.iter().find(|h| h.0 == "content-length").and_then(|h| h.1.parse().ok()).unwrap_or(0);
    let mut body = vec![0; len];
    s.read_exact(&mut body).ok()?;
    Some(Req { method, path, headers, body })
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, extra: &[(&str, &str)], body: &[u8]) {
    let mut head = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

/// PCM 推流：分块慢慢发（chunked），客户端应边收边交给消费端
fn stream_pcm(s: &mut TcpStream, total: usize) {
    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\n\r\n");
    let chunk = vec![7u8; 4800];
    let mut sent = 0;
    while sent < total {
        let n = chunk.len().min(total - sent);
        let _ = s.write_all(format!("{n:x}\r\n").as_bytes());
        let _ = s.write_all(&chunk[..n]);
        let _ = s.write_all(b"\r\n");
        let _ = s.flush();
        sent += n;
        thread::sleep(Duration::from_millis(5));
    }
    let _ = s.write_all(b"0\r\n\r\n");
}

fn mcp_reply(req: &Req, sse: bool) -> (Vec<u8>, Vec<(&'static str, &'static str)>, &'static str, &'static str) {
    let m: Value = serde_json::from_slice(&req.body).unwrap();
    let Some(id) = m.get("id").cloned() else {
        return (Vec::new(), vec![], "202 Accepted", "application/json");
    };
    let session = req.headers.iter().find(|h| h.0 == "mcp-session-id").map(|h| h.1.as_str());
    let method = m["method"].as_str().unwrap_or("");
    if method != "initialize" && session != Some("sess-1") {
        return (b"no session".to_vec(), vec![], "400 Bad Request", "text/plain");
    }
    let result = match method {
        "initialize" => json!({"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}, "serverInfo": {"name": "http-echo", "version": "2.0"}}),
        "tools/list" if m["params"].get("cursor").is_none() => json!({"tools": [{"name": "a"}], "nextCursor": "p2"}),
        "tools/list" => json!({"tools": [{"name": "b", "description": "second page"}]}),
        "tools/call" => json!({"content": [{"type": "text", "text": format!("called {}", m["params"]["name"])}]}),
        _ => json!({}),
    };
    let msg = json!({"jsonrpc": "2.0", "id": id, "result": result});
    let extra = if method == "initialize" { vec![("Mcp-Session-Id", "sess-1")] } else { vec![] };
    if sse {
        let body = format!("event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}}\n\nevent: message\ndata: {msg}\n\n");
        (body.into_bytes(), extra, "200 OK", "text/event-stream")
    } else {
        (serde_json::to_vec(&msg).unwrap(), extra, "200 OK", "application/json")
    }
}

/// 起服务器，返回端口与已接受的连接数
fn start_server(pcm_total: usize) -> (u16, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let a = accepts.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(conn) = conn else { continue };
            a.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || {
                let mut w = conn.try_clone().unwrap();
                let mut r = BufReader::new(conn);
                while let Some(req) = read_req(&mut r) {
                    match (req.method.as_str(), req.path.split('?').next().unwrap_or("")) {
                        ("GET", "/search") => {
                            assert!(req.path.contains("q=%E5%A4%A9%E6%B0%94") && req.path.contains("format=json"), "{}", req.path);
                            let body = json!({"results": [
                                {"title": "天气 <b>预报</b>", "url": "https://w.example/1", "content": "晴"},
                                {"title": "第二条", "url": "https://w.example/2", "content": "多云"},
                            ]});
                            respond(&mut w, "200 OK", "application/json", &[], body.to_string().as_bytes());
                        }
                        ("POST", "/v1/audio/speech") => {
                            let v: Value = serde_json::from_slice(&req.body).unwrap();
                            assert_eq!(v["response_format"], "pcm");
                            stream_pcm(&mut w, pcm_total);
                        }
                        ("POST", "/mcp") => {
                            let (body, extra, status, ct) = mcp_reply(&req, false);
                            respond(&mut w, status, ct, &extra, &body);
                        }
                        ("POST", "/mcp-sse") => {
                            let (body, extra, status, ct) = mcp_reply(&req, true);
                            respond(&mut w, status, ct, &extra, &body);
                        }
                        _ => respond(&mut w, "404 Not Found", "text/plain", &[], b"nope"),
                    }
                }
            });
        }
    });
    (port, accepts)
}

fn block<T>(rx: tokio::sync::oneshot::Receiver<T>) -> T {
    rx.blocking_recv().expect("网络线程应当回复")
}

#[test]
fn search_reuses_connection_and_parses_hits() {
    let (port, accepts) = start_server(0);
    let client = NetClient::spawn().unwrap();
    let url = format!("http://127.0.0.1:{port}");
    for _ in 0..3 {
        let job = search_job(SearchProvider::SearXng, &url, "", "天气", 5, Wire::H2).unwrap();
        let (hits, _elapsed) = block(client.search(job, SearchProvider::SearXng, 5)).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "天气 预报");
    }
    assert_eq!(accepts.load(Ordering::SeqCst), 1, "keep-alive：三次搜索共用一条连接");
}

#[test]
fn speech_streams_into_ring_with_backpressure() {
    // 远大于字节环（64KB）的音频：消费端慢慢读，网络侧要停下来等，不能丢数据
    let total = 300_000;
    let (port, _) = start_server(total);
    let client = NetClient::spawn().unwrap();
    let job = speech_job(&format!("http://127.0.0.1:{port}/v1"), "", "", "", "你好", true, Wire::H1).unwrap();
    let (head, mut cons) = client.stream_body(job);
    let (status, headers) = block(head).unwrap();
    assert_eq!(status.as_u16(), 200);
    assert_eq!(audio_kind(&headers, true), AudioKind::Pcm);
    let mut got = 0usize;
    let start = Instant::now();
    loop {
        let (n, fin) = cons.with_readable(|a, b, fin| {
            assert!(a.iter().chain(b).all(|&x| x == 7));
            // 每次最多取 8KB，模拟按节拍取样的音频回调
            let n = (a.len() + b.len()).min(8192);
            (n, (n, fin))
        });
        got += n;
        if fin && n == 0 {
            break;
        }
        if n == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(start.elapsed() < Duration::from_secs(10), "推流卡住了：已收 {got}");
    }
    assert_eq!(got, total);
    assert!(cons.take_error().is_none());
}

#[test]
fn speech_http_error_reaches_head() {
    let (port, _) = start_server(0);
    let client = NetClient::spawn().unwrap();
    let job = speech_job(&format!("http://127.0.0.1:{port}/nope"), "", "", "", "hi", true, Wire::H1).unwrap();
    let (head, _cons) = client.stream_body(job);
    let e = block(head).unwrap_err().to_string();
    assert!(e.contains("404"), "{e}");
}

#[test]
fn mcp_over_streamable_http_json_and_sse() {
    let (port, _) = start_server(0);
    let client = NetClient::spawn().unwrap();
    for path in ["/mcp", "/mcp-sse"] {
        let spec = McpSpec::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        let info = block(client.mcp_connect("h".into(), spec.clone(), Wire::H1, true)).unwrap();
        assert_eq!((info.server.as_str(), info.protocol.as_str()), ("http-echo", "2025-03-26"));
        assert_eq!(info.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a", "b"], "分页拉全");
        let out = block(client.mcp_call("h".into(), "b".into(), json!({}))).unwrap();
        assert_eq!(out, "called \"b\"");
        // 同样的配置再连：直接复用已有会话
        let again = block(client.mcp_connect("h".into(), spec, Wire::H1, false)).unwrap();
        assert_eq!(again, info);
    }
    client.mcp_close("h".into());
    let e = block(client.mcp_call("h".into(), "a".into(), json!({}))).unwrap_err();
    assert!(e.to_string().contains("未连接"));
}

#[test]
fn mcp_stdio_failure_is_reported() {
    let client = NetClient::spawn().unwrap();
    let spec = McpSpec::parse("/definitely/not/a/binary --x").unwrap();
    let e = block(client.mcp_connect("x".into(), spec, Wire::H1, true)).unwrap_err().to_string();
    assert!(e.contains("无法启动"), "{e}");
}



