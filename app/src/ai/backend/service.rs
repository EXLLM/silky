//! 后端的本体：用量的记账，网络线程、搜索、朗读、下载、MCP 连接与工具、连接的预热。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::Value;
use silky_flat::Post;
use stream_pipe::client::{HttpJob, HttpReply, NetClient, Wire};
use stream_pipe::dialect::Tokens;
use stream_pipe::mcp::{McpInfo, McpSpec, McpTool};
use stream_pipe::net::NetTarget;
use stream_pipe::search::{search_job, SearchHit};
use stream_pipe::tts::speech_job;

use crate::data::store::{McpServerConfig, Protocol, SearchSettings, Settings};
use crate::data::usage;
use crate::i18n::{tr, trf};
use crate::media::audio::{Job, SpeakEvent, Speaker, Speaking};
use crate::view::World;

use super::*;

/// 一次聊天请求的用量：接口报了就用报的，没报按字数估。流结束时记在当前对话名下
pub(super) struct Tally {
    pub(super) model: String,
    pub(super) guess_in: u64,
    pub(super) out: u64,
    pub(super) got: Option<Tokens>,
}

impl Tally {
    pub(super) fn new(req: &ReplyRequest) -> Self {
        Self { model: req.settings.model.trim().to_owned(), guess_in: guess_request(req), out: 0, got: None }
    }

    pub(super) fn book(&self, post: &Post<World>) {
    let (model, got, guess) = (self.model.clone(), self.got, (self.guess_in, self.out));
        post.send(move |w: &mut World, _| usage::record(w.chat.conv_id.unwrap_or(0), &model, got, guess));
            }
}

pub(crate) struct Backend {
    pub(super) client: Result<NetClient, String>,
    pub(super) speaker: Speaker,
    /// 连上了的 MCP 服务器（按名字）与它们的工具：最近一次握手成功时的列表，断开、失败时去掉
    pub(super) mcp: Rc<RefCell<BTreeMap<String, Vec<McpTool>>>>,
}

impl Backend {
    pub(crate) fn new() -> Self {
        Self { client: NetClient::spawn().map_err(|e| trf("网络线程启动失败：{}", &[&e])), speaker: Speaker::new(), mcp: Rc::default() }
    }

    /// 联网搜索，返回 (结果, 耗时)
    pub(crate) fn search(
        &self,
        s: &SearchSettings,
        protocol: Protocol,
        query: &str,
    ) -> impl Future<Output = Result<(Vec<SearchHit>, Duration), String>> + 'static {
        let provider = provider_of(s.provider);
        let rx = self.client.as_ref().map_err(Clone::clone).and_then(|client| {
            let mut job = search_job(provider, &s.endpoint, &s.key, query, SEARCH_COUNT, wire_for(protocol, true))
                .map_err(|e| format!("{e:#}"))?;
            add_proxy(&mut job.target, job.wire)?;
            Ok(client.search(job, provider, SEARCH_COUNT))
        });
        async move { rx?.await.map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}")) }
    }

    /// 朗读一段文字：pcm 边下边播。返回进展的接收端（开始出声、结束）
    pub(crate) fn speak(&self, settings: &Settings, text: &str) -> Speaking {
        let (events, speaking) = Speaking::new();
        let (url, key) = tts_endpoint(settings);
        let t = &settings.tts;
        let job = self.client.as_ref().map_err(Clone::clone).and_then(|client| {
            let mut job = speech_job(&url, &key, &t.model, &t.voice, text, true, wire_for(settings.protocol, true))
                .map_err(|e| format!("{e:#}"))?;
            add_proxy(&mut job.target, job.wire)?;
            Ok(client.stream_body(job))
        });
        match job {
            Ok((head, cons)) => {
                self.speaker.play(Job { head, cons: cons.into_send(), pcm: true, t0: Instant::now(), events, progress: speaking.progress.clone(),
                });
            }
            Err(e) => {
                let _ = events.send(SpeakEvent::Finished(Err(e)));
            }
        }
        speaking
    }

    /// 发一个普通的 HTTP 请求（生成图片、视频的各步，见 view/chat/media_gen.rs）：补上代理，经同一个连接池
    pub(crate) fn http(&self, job: anyhow::Result<HttpJob>) -> impl Future<Output = Result<HttpReply, String>> + 'static {
        let rx = self.client.as_ref().map_err(Clone::clone).and_then(|client| {
            let mut job = job.map_err(|e| format!("{e:#}"))?;
            add_proxy(&mut job.target, job.wire)?;
            Ok(client.http(job))
        });
        async move { rx?.await.map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}")) }
    }

    /// 下载一个大文件写到 dest（Linux 环境的系统包，见 ai/linux.rs），边下边算 sha256，完成时返回它（小写十六进制）。
    /// progress：已下载、总共的字节数（总数取 Content-Length，没有时不动），stop 置上就停
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn download(
        &self,
        url: &str,
        protocol: Protocol,
        dest: std::path::PathBuf,
        progress: std::sync::Arc<crate::ai::linux::Progress>,
    ) -> impl Future<Output = Result<String, String>> + 'static {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let started = self.client.as_ref().map_err(Clone::clone).and_then(|client| {
            let mut job = stream_pipe::media::download_job(url, DOWNLOAD_MAX, wire_for(protocol, url.starts_with("https://"))).map_err(|e| format!("{e:#}"))?;
            job.timeout = DOWNLOAD_TIMEOUT;
            add_proxy(&mut job.target, job.wire)?;
            Ok(client.stream_body(job))
        });
        match started {
            Ok((head, cons)) => {
                let mut cons = cons.into_send();
                std::thread::spawn(move || {
                    let run = || -> Result<String, String> {
                        let (_, headers) = silky_flat::block_on(head).map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}"))?;
                        let total = headers.get("content-length").and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
                        if let Some(n) = total {
                            progress.total.store(n, std::sync::atomic::Ordering::Relaxed);
                        }
                        let mut file = std::fs::File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
                        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
                        let c = cons.get_mut();
                        loop {
                            if progress.stop.load(std::sync::atomic::Ordering::Relaxed) {
                                return Err(tr("已取消").to_string());
                            }
                            let (a, b, fin) = c.readable();
                            let n = a.len() + b.len();
                            for part in [a, b] {
                                ctx.update(part);
                                std::io::Write::write_all(&mut file, part).map_err(|e| format!("{}: {e}", dest.display()))?;
                            }
                            if n > 0 {
                                c.consume(n);
                                progress.done.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                                continue;
                            }
                            if fin {
                                if let Some(e) = c.take_error() {
                                    return Err(e.to_owned());
                                }
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Ok(ctx.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect())
                    };
                    let _ = tx.send(run());
                });
            }
            Err(e) => {
                let _ = tx.send(Err(e));
            }
        }
        async move { rx.await.unwrap_or_else(|_| Err(tr("下载线程意外退出").to_string())) }
    }

    pub(crate) fn stop_speaking(&self) {
        self.speaker.stop();
    }

    /// 连接（或复用已有会话）一台 MCP 服务器
    pub(crate) fn mcp_connect(
        &self,
        cfg: &McpServerConfig,
        protocol: Protocol,
        force: bool,
    ) -> impl Future<Output = Result<McpInfo, String>> + 'static {
        let rx = self.client.as_ref().map_err(Clone::clone).and_then(|client| {
            let spec = McpSpec::parse(&cfg.line).map_err(|e| format!("{e:#}"))?;
            Ok(client.mcp_connect(cfg.name.clone(), spec, wire_for(protocol, true), force))
        });
        let (registry, name) = (self.mcp.clone(), cfg.name.clone());
        async move {
            let r = async { rx?.await.map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}")) }.await;
            match &r {
                Ok(info) => registry.borrow_mut().insert(name, info.tools.clone()),
                Err(_) => registry.borrow_mut().remove(&name),
            };
            r
        }
    }

    pub(crate) fn mcp_close(&self, name: &str) {
        self.mcp.borrow_mut().remove(name);
        if let Ok(client) = &self.client {
            client.mcp_close(name.to_owned());
        }
    }

    /// 连上了的 MCP 服务器与它们的工具，只留 servers 里开着的（按设置里的顺序）
    pub(crate) fn mcp_tools(&self, servers: &[McpServerConfig]) -> Vec<(String, Vec<McpTool>)> {
        let map = self.mcp.borrow();
        servers.iter().filter(|m| m.enabled).filter_map(|m| map.get(&m.name).map(|t| (m.name.clone(), t.clone()))).collect()
    }

    /// 调用一台已连接的 MCP 服务器上的工具，返回文字结果
    pub(crate) fn mcp_call(&self, server: &str, tool: &str, args: Value) -> impl Future<Output = Result<String, String>> + 'static {
        let rx = self.client.as_ref().map_err(Clone::clone).map(|client| client.mcp_call(server.to_owned(), tool.to_owned(), args));
        async move { rx?.await.map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}")) }
    }

    /// 搜索服务与语音合成的连接也提前建好（设置就绪、打开设置时）
    pub(crate) fn prewarm_services(&self, s: &Settings) {
        let Ok(client) = &self.client else { return };
        let wire = wire_for(s.protocol, true);
        if s.search.enabled && s.search.configured() {
            let url = match s.search.endpoint.trim() {
                "" => provider_of(s.search.provider).default_endpoint(),
                u => u,
            };
            // 代理与真正的搜索请求一致：连接池按含代理的目标复用，不一致的话预热的连接用不上
            if let Ok((mut t, _)) = NetTarget::endpoint(url) {
                let w = if t.tls { wire } else { Wire::H1 };
                if add_proxy(&mut t, w).is_ok() {
                    client.prewarm(t, w);
                }
            }
        }
    }

    /// 提前建好连接：设置就绪后、用户打字时调用，首字可少等 1~3 个 RTT
    pub(crate) fn prewarm(&self, settings: &Settings) {
        if !settings.configured() {
            return;
        }
        if let (Ok(client), Ok((target, wire, _))) = (&self.client, chat_target(&settings.chat_url(), settings.protocol, settings.api_kind, &settings.model)) {
            client.prewarm(target, wire);
        }
    }
}
