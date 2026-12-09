//! 设置抽屉里的连接：联网搜索、语音合成（TTS）、MCP 服务器各有一张卡片，显示配置与此刻的连接状态
//! （圆点：灰 = 未测试 / 未配置，蓝 = 连接中，绿 = 已连接，红 = 失败，后面跟着耗时、结果数、工具数或错误）。
//! - 联网搜索：服务商用与传输协议同一套滑动高亮选择；“测试”真的搜一次，报告结果数与往返耗时；
//! - 语音合成：“试听”真的合成一句并边下边播，报告从发出请求到开始出声的延迟；
//! - MCP：每行一台服务器（命令行或 http(s) 地址，`名字: 配置` 可自定名字），回车添加后立即握手、列出工具；
//!   启动时自动连接所有已添加的服务器，之后会话常驻在网络线程里；
//! - 本地 Agent：开关、工作目录、运行命令和写文件前怎么放行（每次问 / AI 审核 / 无限制）、审核与子代理用哪套 API 配置（见 ai/agent.rs）。
//!
//! 所有更改即时写入 Store

use std::collections::HashMap;
use std::time::{Duration, Instant};

use silky_flat::*;
use silky_flat::{col, hash, ty, Edit, Skin, Type, Ui};

use super::settings_panel::SettingsPanel;
use crate::data::store::{AgentMode, McpServerConfig, SearchKind, Store};
use crate::i18n::{t, tr, trf};
use crate::media::audio::SpeakEvent;
use crate::theme::look;
use crate::util::sanitize_text;
use crate::view::widgets::{ink::*, kit::*};
use crate::view::widgets::icons::Icon;
use crate::view::World;

/// 试听用的句子
const TTS_SAMPLE: &str = t("你好，我是 Silky。这是一段语音合成的试听。");
/// 测试搜索用的查询
const SEARCH_SAMPLE: &str = "Silky AI";
/// 状态里错误信息最多显示的字符数
const MAX_STATUS_CHARS: usize = 160;
/// 工具名小标签最多显示几个
const MAX_TOOL_CHIPS: usize = 8;
/// 测试、试听至少“进行中”这么久：本地的服务几毫秒就回来，“测试中…”刚要升起就被换回去，按钮一抽一抽的；
/// 等它完整升起、流光扫过一遍再换成结果（报告的耗时仍是真实的往返时间）
const MIN_BUSY: Duration = Duration::from_millis(520);

/// 从 started 起不到 MIN_BUSY 时等够再往下走
pub(in crate::view) async fn hold_busy(started: Instant) {
    if let Some(rest) = MIN_BUSY.checked_sub(started.elapsed()) {
        silky_flat::Timer::after(rest).await;
    }
}

fn provider_label(k: SearchKind) -> &'static str {
    match k {
        SearchKind::Tavily => "Tavily",
        SearchKind::Brave => "Brave",
        SearchKind::Serper => "Serper",
        SearchKind::SearXng => "SearXNG",
    }
}

fn provider_hint(k: SearchKind) -> &'static str {
    match k {
        SearchKind::Tavily => tr("为 AI 检索优化，返回干净的正文摘要；Key 以 tvly- 开头"),
        SearchKind::Brave => tr("独立索引，隐私友好；在 api.search.brave.com 申请 Key"),
        SearchKind::Serper => tr("Google 搜索结果；在 serper.dev 申请 Key"),
        SearchKind::SearXng => tr("自建的元搜索引擎，无需 Key：填实例地址，并在其设置里开启 json 格式"),
    }
}

fn endpoint_placeholder(k: SearchKind) -> &'static str {
    match k {
        SearchKind::SearXng => "http://127.0.0.1:8888",
        k => stream_pipe::search::SearchProvider::ALL[match k {
            SearchKind::Tavily => 0,
            SearchKind::Brave => 1,
            SearchKind::Serper => 2,
            SearchKind::SearXng => 3,
        }]
        .default_endpoint(),
    }
}

/// 服务端或网络给出的文字压成一行、去掉控制符并截断
pub(in crate::view) fn one_line(e: &str) -> Str {
    let flat = sanitize_text(e, true).split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(MAX_STATUS_CHARS) {
        Some((at, _)) => format!("{}…", &flat[..at]).into(),
        None => flat.into(),
    }
}

/// 一次连接 / 测试的状态
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Probe {
    Idle,
    Running,
    Ok(Str),
    Failed(Str),
}

struct McpState {
    probe: Probe,
    tools: Vec<Str>,
    _task: Option<Task<()>>,
}

pub(crate) struct Services {
    search_url: Edit,
    search_key: Edit,
    tts_url: Edit,
    tts_key: Edit,
    tts_model: Edit,
    tts_voice: Edit,
    mcp_add: Edit,
    agent_dir: Edit,
    /// Android：正在选工作目录，与选不成时的说明
    #[cfg(target_os = "android")]
    agent_pick: Option<Task<()>>,
    #[cfg(target_os = "android")]
    agent_pick_error: Option<Str>,
    /// Android：Linux 环境的下载、装工具
    #[cfg(target_os = "android")]
    linux: LinuxUi,
    search_probe: Probe,
    search_task: Option<Task<()>>,
    tts_probe: Probe,
    tts_task: Option<Task<()>>,
    mcp: HashMap<String, McpState>,
    /// 添加 MCP 服务器时配置解析失败的提示
    mcp_error: Option<Str>,
}

/// Android：Linux 环境那一块的状态（见 ai/linux.rs）
#[cfg(target_os = "android")]
#[derive(Default)]
pub(crate) struct LinuxUi {
    /// 还没下载时选着的发行版
    distro: crate::ai::linux::Distro,
    /// 正在做的事（给人看的一句）；None 为空闲
    doing: Option<Str>,
    task: Option<Task<()>>,
    progress: std::sync::Arc<crate::ai::linux::Progress>,
    error: Option<Str>,
    /// 占了多少空间：装好、装卸工具以后算一次
    size: Option<u64>,
    /// 点过一次删除，再点才删；点过一次某个已装的工具，再点才卸载
    confirm_remove: bool,
    confirm_tool: Option<usize>,
}

impl Services {
    pub(crate) fn new(store: &crate::data::store::Settings) -> Self {
        let (search, tts) = (&store.search, &store.tts);
        Self {
            search_url: Edit::line(&search.endpoint),
            search_key: Edit::secret(&search.key),
            tts_url: Edit::line(&tts.url),
            tts_key: Edit::secret(&tts.key),
            tts_model: Edit::line(&tts.model),
            tts_voice: Edit::line(&tts.voice),
            mcp_add: Edit::line(""),
            agent_dir: Edit::line(&store.agent.workdir),
            #[cfg(target_os = "android")]
            agent_pick: None,
            #[cfg(target_os = "android")]
            agent_pick_error: None,
            #[cfg(target_os = "android")]
            linux: LinuxUi { size: crate::ai::linux::home().filter(|h| h.installed().is_some()).map(|h| h.size()), ..LinuxUi::default() },
            search_probe: Probe::Idle,
            search_task: None,
            tts_probe: Probe::Idle,
            tts_task: None,
            mcp: HashMap::new(),
            mcp_error: None,
        }
    }
}

impl SettingsPanel {
    fn save_search(&mut self, store: &mut Store) {
        let endpoint = self.svc.search_url.text.trim().to_owned();
        let key = self.svc.search_key.text.trim().to_owned();
        store.update_settings(|st| {
            st.search.endpoint = endpoint;
            st.search.key = key;
        });
        self.svc.search_task = None;
        self.svc.search_probe = Probe::Idle;
    }

    fn save_tts(&mut self, store: &mut Store) {
        let v = &self.svc;
        let [url, key, model, voice] = [&v.tts_url, &v.tts_key, &v.tts_model, &v.tts_voice].map(|f| f.text.trim().to_owned());
        store.update_settings(|st| {
            st.tts.url = url;
            st.tts.key = key;
            st.tts.model = model;
            st.tts.voice = voice;
        });
        self.svc.tts_probe = Probe::Idle;
    }

    fn select_search_provider(&mut self, k: SearchKind, store: &mut Store) {
        store.update_settings(|st| st.search.provider = k);
        self.svc.search_task = None;
        self.svc.search_probe = Probe::Idle;
    }

    fn toggle_search(store: &mut Store, fx: &mut Fx<World>) {
        store.update_settings(|st| st.search.enabled = !st.search.enabled);
        fx.later(|w, _| w.credentials_changed());
    }

    /// 每点一次都从“连接中…”重新走一遍：结果与上次一样也换一次字（旧字飘走、新字升起），看得出确实又测了一次。
    /// 没填 Key / 实例地址时同样先“连接中…”转一下再报出来，不一点就直接换成提示、按钮也不动
    fn test_search(&mut self, store: &Store, fx: &mut Fx<World>) {
        let s = store.settings.clone();
        self.svc.search_probe = Probe::Running;
        let missing = (!s.search.configured()).then(|| {
            if s.search.provider == SearchKind::SearXng { tr("请先填写 SearXNG 实例地址") } else { tr("请先填写 API Key")
            }
        });
        let fut = missing.is_none().then(|| self.backend.search(&s.search, s.protocol, SEARCH_SAMPLE));
        let started = silky_flat::now();
        let post = fx.post();
        self.svc.search_task = Some(fx.spawn(async move {
            let r = match (fut, missing) {
                (Some(fut), _) => fut.await,
                (None, m) => Err(m.unwrap_or_default().to_owned()),
            };
            hold_busy(started).await;
            post.send(move |w: &mut World, _| {
                w.settings.svc.search_probe = match r {
                    Ok((hits, dt)) => Probe::Ok(trf("已连接 · {} 条结果 · {} ms", &[&hits.len(), &dt.as_millis()]).into()),
                    Err(e) => Probe::Failed(one_line(&e)),
                };
            });
        }));
    }

    fn test_tts(&mut self, store: &Store, fx: &mut Fx<World>) {
        let s = store.settings.clone();
        self.svc.tts_probe = Probe::Running;
        let mut speaking = self.backend.speak(&s, tr(TTS_SAMPLE));
        let started = silky_flat::now();
        let post = fx.post();
        self.svc.tts_task = Some(fx.spawn(async move {
            while let Some(ev) = speaking.events.recv().await {
                hold_busy(started).await;
                let done = matches!(ev, SpeakEvent::Finished(_));
                post.send(move |w: &mut World, _| {
                    let svc = &mut w.settings.svc;
                    match ev {
                        SpeakEvent::Started(dt) => {
                            svc.tts_probe = Probe::Ok(trf("已连接 · 首音 {} ms · 边下边播", &[&dt.as_millis()]).into());
                        }
                        SpeakEvent::Finished(Err(e)) if svc.tts_probe == Probe::Running || e != "已停止" => {
                            svc.tts_probe = Probe::Failed(one_line(&e));
                        }
                        SpeakEvent::Finished(_) => {}
                    }
                });
                if done {
                    break;
                }
            }
        }));
    }

    /// 添加一台 MCP 服务器：`名字: 配置` 或直接写配置（名字取默认）
    fn add_mcp(&mut self, line: &str, store: &mut Store, fx: &mut Fx<World>) {
        let (name, cfg) = match line.split_once(':') {
            Some((n, rest))
                if !n.trim().is_empty()
                    && !n.contains(char::is_whitespace)
                    && !n.eq_ignore_ascii_case("http")
                    && !n.eq_ignore_ascii_case("https")
                    && rest.starts_with(char::is_whitespace) =>
            {
                (Some(n.trim().to_owned()), rest.trim())
            }
            _ => (None, line),
        };
        let spec = match stream_pipe::mcp::McpSpec::parse(cfg) {
            Ok(s) => s,
            Err(e) => {
                self.svc.mcp_error = Some(one_line(&format!("{e:#}")));
                return;
            }
        };
        let base = name.unwrap_or_else(|| spec.default_name());
        let taken: Vec<String> = store.settings.mcp.iter().map(|m| m.name.clone()).collect();
        let mut name = base.clone();
        let mut k = 2;
        while taken.contains(&name) {
            name = format!("{base}-{k}");
            k += 1;
        }
        let entry = McpServerConfig { name: name.clone(), line: cfg.to_owned(), enabled: true };
        store.update_settings(|st| st.mcp.push(entry));
        self.svc.mcp_add.put("");
        self.connect_mcp(&name, true, store, fx);
    }

    fn remove_mcp(&mut self, name: &str, store: &mut Store) {
        self.backend.mcp_close(name);
        self.svc.mcp.remove(name);
        let name = name.to_owned();
        store.update_settings(|st| st.mcp.retain(|m| m.name != name));
    }

    fn connect_mcp(&mut self, name: &str, force: bool, store: &Store, fx: &mut Fx<World>) {
        let settings = &store.settings;
        let Some(cfg) = settings.mcp.iter().find(|m| m.name == name).cloned() else { return;
        };
        let fut = self.backend.mcp_connect(&cfg, settings.protocol, force);
        let key = cfg.name.clone();
        let post = fx.post();
        let task = fx.spawn(async move {
            let r = fut.await;
            post.send(move |w: &mut World, _| {
                if let Some(st) = w.settings.svc.mcp.get_mut(&key) {
                    match r {
                        Ok(info) => {
                            let who = if info.server.is_empty() { String::new() } else { format!("{} · ", info.server) };
                            st.probe = Probe::Ok(
                                trf("已连接 · {}{} 个工具 · {} ms", &[&who, &info.tools.len(), &info.latency.as_millis()]).into(),
                            );
                            st.tools = info.tools.iter().map(|t| Str::from(t.name.clone())).collect();
                        }
                        Err(e) => {
                            st.probe = Probe::Failed(one_line(&e));
                            st.tools.clear();
                        }
                    }
                }
            });
        });
        let st = self.svc.mcp.entry(cfg.name).or_insert_with(|| McpState { probe: Probe::Idle, tools: Vec::new(), _task: None });
        st.probe = Probe::Running;
        st._task = Some(task);
    }

    /// 启动时连接所有已添加的服务器
    pub(crate) fn connect_all_mcp(&mut self, store: &Store, fx: &mut Fx<World>) {
        let names: Vec<String> = store.settings.mcp.iter().filter(|m| m.enabled).map(|m| m.name.clone()).collect();
        for n in names {
            self.connect_mcp(&n, false, store, fx);
        }
    }

    pub(crate) fn services_on_open(&mut self, store: &Store) {
        self.backend.prewarm_services(&store.settings);
    }

    fn save_agent_dir(&mut self, store: &mut Store) {
        let dir = self.svc.agent_dir.text.trim().to_owned();
        store.update_settings(|st| st.agent.workdir = dir);
    }

    /// Android：下载、核对、解压 Linux 系统。一步步写进 doing，进度在 progress 里
    #[cfg(target_os = "android")]
    fn linux_install(w: &mut World, fx: &mut Fx<World>) {
        use crate::ai::linux;
        let Some(home) = linux::home() else { return };
        let lx = &mut w.settings.svc.linux;
        if lx.task.is_some() {
            return;
        }
        let (d, m, protocol) = (lx.distro, w.store.settings.agent.mirror, w.store.settings.protocol);
        let backend = w.settings.backend.clone();
        let progress = std::sync::Arc::new(linux::Progress::default());
        lx.progress = progress.clone();
        lx.error = None;
        lx.doing = Some(tr("正在读取最新版本…").into());
        let post = fx.post();
        lx.task = Some(fx.spawn(async move {
            // 下载、解压期间切到后台不被系统杀掉
            let _awake = crate::ai::agent::awake();
            let step = |text: String| post.send(move |w: &mut World, _| w.settings.svc.linux.doing = Some(text.into()));
            let result: Result<(), String> = async {
                let index = linux::index_url(d, m);
                let job = stream_pipe::media::download_job(&index, 1 << 20, crate::ai::backend::wire_for(protocol, true));
                let reply = backend.http(job).await?;
                if !reply.status.is_success() {
                    return Err(trf("读取版本信息失败：HTTP {}", &[&reply.status.as_u16()]));
                }
                let rel = linux::parse_index(d, &index, &String::from_utf8_lossy(&reply.body)).ok_or_else(|| tr("发行版目录里没找到系统包").to_owned())?;
                step(trf("正在下载 {} {}", &[&d.name(), &rel.version]));
                if let Some(n) = rel.size {
                    progress.total.store(n, std::sync::atomic::Ordering::Relaxed);
                }
                std::fs::create_dir_all(&home.dir).map_err(|e| e.to_string())?;
                let sha = ticking(&post, backend.download(&rel.url, protocol, home.download(), progress.clone())).await?;
                if sha != rel.sha256 {
                    let _ = std::fs::remove_file(home.download());
                    return Err(tr("下载的文件校验不对（可能没下完整），再试一次").to_owned());
                }
                step(tr("正在解压…").to_owned());
                progress.done.store(0, std::sync::atomic::Ordering::Relaxed);
                progress.total.store(0, std::sync::atomic::Ordering::Relaxed);
                let (tx, rx) = tokio::sync::oneshot::channel();
                let (p, version) = (progress.clone(), rel.version.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(linux::unpack(&home, d, m, &version, &p.done).map_err(|e| e.to_string()));
                });
                ticking(&post, async { rx.await.unwrap_or_else(|_| Err(tr("解压线程意外退出").to_owned())) }).await
            }
            .await;
            post.send(move |w: &mut World, _| linux_finished(w, result));
        }));
    }

    /// Android：装上一样工具；已装的点第二次才卸载
    #[cfg(target_os = "android")]
    fn linux_tool(w: &mut World, t: usize, fx: &mut Fx<World>) {
        use crate::ai::linux::{self, TOOLS};
        let (Some(home), Some(runner)) = (linux::home(), linux::runner()) else { return;
        };
        let Some(installed) = home.installed() else { return;
        };
        let lx = &mut w.settings.svc.linux;
        if lx.task.is_some() {
            return;
        }
        let tool = &TOOLS[t];
        let remove = tool.installed(&home.rootfs());
        if remove && lx.confirm_tool != Some(t) {
            lx.confirm_tool = Some(t);
            lx.confirm_remove = false;
            return;
        }
        lx.confirm_tool = None;
        let script = if remove { tool.remove_script(installed.distro) } else { tool.install_script(installed.distro) };
        let progress = std::sync::Arc::new(linux::Progress::default());
        lx.progress = progress.clone();
        lx.error = None;
        lx.doing = Some(if remove { trf("正在卸载 {}…", &[&tr(tool.name)]) } else { trf("正在安装 {}…", &[&tr(tool.name)]) }.into());
        let post = fx.post();
        lx.task = Some(fx.spawn(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let p = progress.clone();
            std::thread::spawn(move || {
                let _ = tx.send(linux::run_script(&runner, &script, &p));
            });
            let result = ticking(&post, async { rx.await.unwrap_or_else(|_| Err(tr("安装线程意外退出").to_owned())) }).await;
            post.send(move |w: &mut World, _| linux_finished(w, result));
        }));
    }

    /// Android：删掉整个 Linux 环境（点两次）
    #[cfg(target_os = "android")]
    fn linux_remove(w: &mut World, _: &mut Fx<World>) {
        let lx = &mut w.settings.svc.linux;
        if lx.task.is_some() {
            return;
        }
        if !lx.confirm_remove {
            lx.confirm_remove = true;
            lx.confirm_tool = None;
            return;
        }
        lx.confirm_remove = false;
        if let Some(home) = crate::ai::linux::home() {
            if let Err(e) = home.remove() {
                lx.error = Some(trf("没能删除：{}", &[&e]).into());
            }
        }
        lx.size = None;
    }

    /// Android：在系统的文件夹选择框里选工作目录，填进去的是文件夹本身的路径
    #[cfg(target_os = "android")]
    fn pick_agent_dir(w: &mut World, fx: &mut Fx<World>) {
        if w.settings.svc.agent_pick.is_some() {
            return;
        }
        let picked = silky_flat::platform::android::pick_folder_path();
        w.settings.svc.agent_pick_error = None;
        let post = fx.post();
        w.settings.svc.agent_pick = Some(fx.spawn(async move {
            let result = picked.await;
            post.send(move |w: &mut World, _| {
                let svc = &mut w.settings.svc;
                svc.agent_pick = None;
                match result {
                    Ok(Some(paths)) => {
                        if let Some(dir) = paths.into_iter().next() {
                            svc.agent_dir = Edit::line(&dir.to_string_lossy());
                            w.settings.save_agent_dir(&mut w.store);
                        }
                    }
                    Err(e) => svc.agent_pick_error = Some(trf("没能用这个文件夹：{}", &[&e]).into()),
                    _ => {}
                }
            });
        }));
    }

    fn toggle_tts_auto(store: &mut Store, vn: bool) {
        store.update_settings(|st| {
            let on = if vn { &mut st.tts.auto_vn } else { &mut st.tts.auto_chat };
            *on = !*on;
        });
    }
}

// —— 三张卡片 ——

pub(super) fn search_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let svc = &w.settings.svc;
    let s = &w.store.settings.search;
    kit.card(ui, |ui| {
        ui.node(&SPREAD, 0, |ui| {
            kit.section(ui, Icon::Globe, tr("联网搜索"));
            ui.node(&SIDE, 0, |ui| {
                ui.text(&PLAIN, &SUB, tr("回复前搜索"));
                kit.toggle(ui, s.enabled, |w, fx| SettingsPanel::toggle_search(&mut w.store, fx));
            });
        });
        kit.segments(ui, &SearchKind::ALL.map(provider_label), s.provider.index(), |w, _, i| {
                w.settings.select_search_provider(SearchKind::ALL[i], &mut w.store)
            },
        );
        ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &HINT, provider_hint(s.provider), false));
        ui.text(&PLAIN, &SUB, tr("接口地址"));
        kit.field(ui, 0, &svc.search_url, tr(endpoint_placeholder(s.provider)), |w: &mut World| Some(&mut w.settings.svc.search_url), |ui| ui.on_change(|w, _| w.settings.save_search(&mut w.store)));
        // 换到 SearXNG 时 Key 一栏收起，换回来再展开：高度平滑地收放，下面的状态行跟着挪
        ui.fold(&FOLD, 0, s.provider != SearchKind::SearXng, |ui| {
            ui.node(&FOLDED, 0, |ui| {
                ui.text(&PLAIN, &SUB, "API Key");
                kit.field(ui, 1, &svc.search_key, tr("搜索服务的 API Key"), |w: &mut World| Some(&mut w.settings.svc.search_key), |ui| ui.on_change(|w, _| w.settings.save_search(&mut w.store)));
            });
        });
        let idle = if s.configured() { tr("已配置，未测试") } else { tr("未配置") };
        let label = if svc.search_probe == Probe::Running { tr("测试中…") } else { tr("测试") };
        kit.test_row(ui, &svc.search_probe, idle, label, |w, fx| w.settings.test_search(&w.store, fx));
    });
}

pub(super) fn tts_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let svc = &w.settings.svc;
    let s = &w.store.settings.tts;
    kit.card(ui, |ui| {
        kit.section(ui, Icon::Wave, tr("语音合成（TTS）"));
        ui.text(&PLAIN, &SUB, tr("接口地址（OpenAI 兼容的 /audio/speech）"));
        kit.field(ui, 0, &svc.tts_url, tr("留空则使用上面的 API 地址"), |w: &mut World| Some(&mut w.settings.svc.tts_url), |ui| ui.on_change(|w, _| w.settings.save_tts(&mut w.store)));
        ui.text(&PLAIN, &SUB, tr("API Key（地址留空时沿用聊天的 Key）"));
        kit.field(ui, 1, &svc.tts_key, "sk-…", |w: &mut World| Some(&mut w.settings.svc.tts_key), |ui| ui.on_change(|w, _| w.settings.save_tts(&mut w.store)));
        ui.node(&HALVES, 0, |ui| {
            for (i, (label, f, hint)) in [(tr("模型"), &svc.tts_model, "tts-1"), (tr("音色"), &svc.tts_voice, "alloy")].into_iter().enumerate() {
                ui.node(&HALF, i as u64, |ui| {
                    ui.text(&PLAIN, &SUB, label);
                    kit.field(ui, 0, f, hint, move |w: &mut World| Some(if i == 0 { &mut w.settings.svc.tts_model } else { &mut w.settings.svc.tts_voice }), |ui| ui.on_change(|w, _| w.settings.save_tts(&mut w.store)));
                });
            }
        });
        let idle = if s.url.trim().is_empty() { tr("沿用聊天的 API 地址，未测试") } else { tr("已配置，未测试") };
        let label = if svc.tts_probe == Probe::Running { tr("合成中…") } else { tr("试听") };
        kit.test_row(ui, &svc.tts_probe, idle, label, |w, fx| w.settings.test_tts(&w.store, fx));
        ui.text(&PLAIN, &HINT, tr("请求 pcm 格式边下边播，首段音频到达约 0.15s 后出声；消息工具栏里的“朗读”使用这里的设置"));
        // 回复写完后是否自动朗读
        ui.node(&SPREAD, 0, |ui| {
            ui.text(&PLAIN, &ITEM, tr("视觉小说里自动朗读回复"));
            kit.toggle(ui, s.auto_vn, |w, _| SettingsPanel::toggle_tts_auto(&mut w.store, true));
        });
        ui.node(&SPREAD, 1, |ui| {
            ui.text(&PLAIN, &ITEM, tr("普通聊天里自动朗读回复"));
            kit.toggle(ui, s.auto_chat, |w, _| SettingsPanel::toggle_tts_auto(&mut w.store, false));
        });
    });
}

pub(super) fn mcp_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let svc = &w.settings.svc;
    let servers = &w.store.settings.mcp;
    kit.card(ui, |ui| {
        kit.section(ui, Icon::Wrench, tr("MCP 服务器"));
        if servers.is_empty() {
            ui.text(&PLAIN, &NOTE, tr("还没有添加服务器。支持本地命令（stdio）与 http(s) 地址（Streamable HTTP）"));
        }
        for (i, m) in servers.iter().enumerate() {
            let st = svc.mcp.get(&m.name);
            let skin = match (i, look().lines) {
                (0, _) => &SERVER,
                (_, true) => &SERVER_LINED,
                _ => &SERVER_NEXT,
            };
            // 按名字标识：删掉前面一台时后面的行不会被当成新出现的
            ui.node(skin, hash(&m.name), |ui| {
                ui.node(&SIDE, 0, |ui| {
                    ui.node(&NAMES, 0, |ui| {
                        ui.text(&PLAIN, &SERVER_NAME, &m.name);
                        ui.text(&PLAIN, &SERVER_LINE, &m.line);
                    });
                    let busy = st.is_some_and(|s| s.probe == Probe::Running);
                    kit.icon_button(ui, Icon::Refresh, tr("重连"), Some(busy), move |w, fx| {
                        if let Some(name) = w.store.settings.mcp.get(i).map(|m| m.name.clone()) {
                            w.settings.connect_mcp(&name, true, &w.store, fx);
                        }
                    });
                    kit.icon_button(ui, Icon::Close, tr("移除"), None, move |w, _| {
                        if let Some(name) = w.store.settings.mcp.get(i).map(|m| m.name.clone()) {
                            w.settings.remove_mcp(&name, &mut w.store);
                        }
                    });
                });
                kit.status(ui, st.map_or(&Probe::Idle, |s| &s.probe), tr("未连接"));
                let tools = st.map_or(&[][..], |s| &s.tools);
                if tools.is_empty() {
                    return;
                }
                ui.node(&CHIPS, 0, |ui| {
                    // 刚连上：工具标签自左向右依次淡入升起
                    for (k, t) in tools.iter().take(MAX_TOOL_CHIPS).enumerate() {
                        ui.node(&CHIP_SKIN, k as u64, |ui| {
                            ui.delay(0.03 * k as f32);
                            ui.text(&PLAIN, &CHIP_TEXT, t);
                        });
                    }
                    let extra = tools.len().saturating_sub(MAX_TOOL_CHIPS);
                    if extra > 0 {
                        ui.node(&CHIP_MORE, 0, |ui| ui.text(&PLAIN, &CHIP_MORE_TEXT, &format!("+{extra}")));
                    }
                });
            });
        }
        kit.field(ui, 0, &svc.mcp_add, tr("命令行或 http(s) 地址，回车添加"), |w: &mut World| Some(&mut w.settings.svc.mcp_add), |ui| {
            ui.on_change(|w, _| w.settings.svc.mcp_error = None);
            ui.on_submit(|w, fx| {
                let line = w.settings.svc.mcp_add.text.trim().to_owned();
                if !line.is_empty() {
                    w.settings.add_mcp(&line, &mut w.store, fx);
                }
            });
        });
        if let Some(e) = &svc.mcp_error {
            ui.node(&APPEAR, 0, |ui| ui.swap(&PLAIN, &WARN, e, false));
        }
        ui.text(&PLAIN, &HINT, tr("可写成“名字: 配置”自定名字；KEY=VALUE 前缀设置环境变量；http 地址后可跟一个 Bearer Token。启动时自动连接"));
    });
}

pub(super) fn agent_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let svc = &w.settings.svc;
    let st = &w.store.settings;
    let s = &st.agent;
    kit.card(ui, |ui| {
        ui.node(&SPREAD, 0, |ui| {
            kit.section(ui, Icon::File, tr("本地 Agent"));
            kit.toggle(ui, s.enabled, |w, _| {
                w.store.update_settings(|st| st.agent.enabled = !st.agent.enabled);
            });
        });
        #[cfg(not(target_os = "android"))]
        let (intro, empty) = (
            tr("让 AI 在这台电脑上运行命令、读写文件、找文件、搜内容（bash、read、write、edit、glob、grep），看了结果再做下一步；大一点的事可以派子代理（task）去做。提示词与工具说明来自 deepseek-harness"),
            tr("留空则使用主目录"),
        );
        #[cfg(target_os = "android")]
        let (intro, empty) = (
            tr("让 AI 在这台手机上运行命令（系统自带的 sh 与 toybox，没有 bash、python）、读写文件、找文件、搜内容，看了结果再做下一步；大一点的事可以派子代理（task）去做"),
            if silky_flat::platform::android::shared_storage().is_some() { tr("留空则使用手机存储") } else { tr("留空则使用应用自己的目录") },
        );
        ui.text(&PLAIN, &HINT, intro);
        ui.text(&PLAIN, &SUB, tr("工作目录"));
        kit.field(ui, 0, &svc.agent_dir, empty, |w: &mut World| Some(&mut w.settings.svc.agent_dir), |ui| ui.on_change(|w, _| w.settings.save_agent_dir(&mut w.store)));
        #[cfg(target_os = "android")]
        android_storage(w, ui, kit);
        #[cfg(target_os = "android")]
        android_linux(w, ui, kit);
        ui.text(&PLAIN, &SUB, tr("运行命令、写文件前"));
        let modes = [AgentMode::Ask, AgentMode::Review, AgentMode::Full];
        let current = modes.iter().position(|m| *m == s.mode).unwrap_or(0);
        kit.segments(ui, &[tr("每次问我"), tr("AI 审核"), tr("无限制")], current, move |w, _, i| {
            w.store.update_settings(|st| st.agent.mode = modes[i]);
        });
        let hint = match s.mode {
            AgentMode::Ask => tr("每次都在输入框上方问你；可以点“总是允许”，这个对话里同一类的不再问"),
            AgentMode::Review => tr("先交给下面选的模型审核，它看你最近说的话判断该不该做；拿不准、出错或超时还是问你"),
            AgentMode::Full if crate::MOBILE => tr("AI 写下的命令直接运行，可以删改手机存储里的任何文件"),
            AgentMode::Full => tr("AI 写下的命令直接运行，可以删改这台电脑上你能动的任何文件"),
        };
        let skin = if s.mode == AgentMode::Full { &WARN } else { &HINT };
        ui.node(&APPEAR, s.mode as u64, |ui| ui.text(&PLAIN, skin, hint));
        if s.mode == AgentMode::Review {
            ui.text(&PLAIN, &SUB, tr("审核用的模型"));
            profile_picks(ui, kit, 1, st, s.reviewer, |st, id| st.agent.reviewer = id);
        }
        ui.text(&PLAIN, &SUB, tr("子代理用的模型"));
        profile_picks(ui, kit, 2, st, s.sub_api, |st, id| st.agent.sub_api = id);
        ui.text(&PLAIN, &HINT, tr("在 AI 工作台里保存的 API 配置；选便宜快一点的模型能省钱"));
    });
}

/// Android：选工作目录、“所有文件访问”有没有。没有时只能读写应用自己的目录；
/// 去系统设置里打开后回到这里就生效（回到前台时重读）
#[cfg(target_os = "android")]
fn android_storage(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let svc = &w.settings.svc;
    let shared = silky_flat::platform::android::shared_storage().is_some();
    ui.node(&PICKS, 7, |ui| {
        kit.pill(ui, tr("选文件夹"), if svc.agent_pick.is_some() { Act::Busy } else { Act::Idle }, SettingsPanel::pick_agent_dir);
        if !shared {
            kit.pill(ui, tr("打开所有文件访问"), Act::Idle, |_, _| silky_flat::platform::android::request_all_files_access());
        }
    });
    if shared {
        ui.text(&PLAIN, &HINT, tr("已有所有文件访问：可以读写手机存储里的文件（Android/data 除外）"));
    } else {
        ui.text(&PLAIN, &WARN, tr("没有所有文件访问：只能读写应用自己的目录。在系统设置里打开后回到这里就生效"));
    }
    if let Some(e) = &svc.agent_pick_error {
        ui.text(&PLAIN, &WARN, e);
    }
}

/// 等 fut 做完，其间每 0.2 秒让界面重画一次：进度在后台线程里走，界面自己不知道
#[cfg(target_os = "android")]
async fn ticking<T>(post: &Post<World>, fut: impl std::future::Future<Output = T>) -> T {
    use std::future::Future;
    use std::task::Poll;
    let mut fut = std::pin::pin!(fut);
    loop {
        let mut timer = std::pin::pin!(silky_flat::Timer::after(Duration::from_millis(200)));
        let done = std::future::poll_fn(|cx| match fut.as_mut().poll(cx) {
            Poll::Ready(v) => Poll::Ready(Some(v)),
            Poll::Pending => timer.as_mut().poll(cx).map(|()| None),
        })
        .await;
        match done {
            Some(v) => return v,
            None => post.send(|_: &mut World, _| {}),
        }
    }
}

/// 一件长活做完了（成没成）：重新算占用
#[cfg(target_os = "android")]
fn linux_finished(w: &mut World, result: Result<(), String>) {
    let lx = &mut w.settings.svc.linux;
    lx.task = None;
    lx.doing = None;
    lx.size = crate::ai::linux::home().filter(|h| h.installed().is_some()).map(|h| h.size());
    if let Err(e) = result {
        lx.error = Some(e.into());
    }
}

/// Android：Linux 环境。没下载时选发行版、下载源，点一下下载；下载好以后一排工具点一下装上，
/// 已装的再点两下卸载；整个环境可以删掉
#[cfg(target_os = "android")]
fn android_linux(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    use crate::ai::linux::{self, Distro, Mirror, TOOLS};
    let lx = &w.settings.svc.linux;
    let Some(home) = linux::home() else { return };
    let installed = home.installed();
    let busy = lx.doing.is_some();
    ui.text(&PLAIN, &SUB, tr("Linux 环境"));
    match &installed {
        None => {
            ui.text(&PLAIN, &HINT, tr("下载一个 Linux 系统，AI 的命令改在里面运行，还能装 Python、Node.js、Git。Alpine 小（约 4 MB）；Ubuntu 大一些（约 30 MB），网上的预编译程序更容易直接用"));
            if !busy {
                kit.chips(ui, &PICKS, 21, Distro::ALL.iter().position(|d| *d == lx.distro), |ui| {
                    for (i, d) in Distro::ALL.into_iter().enumerate() {
                        kit.chip(ui, i as u64, d.name(), lx.distro == d, move |w, _| w.settings.svc.linux.distro = d);
                    }
                });
            }
        }
        Some(i) => {
            let size = lx.size.map(linux::human).unwrap_or_default();
            ui.text(&PLAIN, &HINT, &trf("已装好 {} {}，AI 的命令在里面运行。占用 {}", &[&i.distro.name(), &i.version, &size]));
            let rootfs = home.rootfs();
            ui.node(&PICKS, 22, |ui| {
                for (t, tool) in TOOLS.iter().enumerate() {
                    let on = tool.installed(&rootfs);
                    let label = if lx.confirm_tool == Some(t) { trf("再点一次卸载 {}", &[&tr(tool.name)]) } else { tr(tool.name).to_owned() };
                    kit.chip_lit(ui, t as u64, &label, on, move |w, fx| SettingsPanel::linux_tool(w, t, fx));
                }
            });
            ui.text(&PLAIN, &HINT, tr("点一下装上；已装的点两下卸载"));
        }
    }
    if !busy {
        let current = w.store.settings.agent.mirror;
        kit.chips(ui, &PICKS, 23, Mirror::ALL.iter().position(|m| *m == current), |ui| {
            for (i, m) in Mirror::ALL.into_iter().enumerate() {
                kit.chip(ui, i as u64, tr(m.label()), current == m, move |w, _| {
                    w.store.update_settings(|st| st.agent.mirror = m);
                });
            }
        });
        ui.text(&PLAIN, &HINT, tr("下载源：系统包与之后装的软件都从这里下，国内选清华或中科大快"));
    }
    if let Some(doing) = &lx.doing {
        let p = &lx.progress;
        let (done, total) = (p.done.load(std::sync::atomic::Ordering::Relaxed), p.total.load(std::sync::atomic::Ordering::Relaxed));
        let amount = match (done, total) {
            (0, _) => String::new(),
            (d, 0) => format!(" · {}", linux::human(d)),
            (d, t) => format!(" · {} / {}（{}%）", linux::human(d), linux::human(t), d * 100 / t.max(1)),
        };
        ui.text(&PLAIN, &SUB, &format!("{doing}{amount}"));
        let line = p.line.lock().map(|l| l.clone()).unwrap_or_default();
        if !line.is_empty() {
            ui.text(&PLAIN, &HINT, &line);
        }
    }
    if let Some(e) = &lx.error {
        ui.text(&PLAIN, &WARN, e);
    }
    ui.node(&PICKS, 24, |ui| {
        if busy {
            kit.pill(ui, tr("取消"), Act::Busy, |w, _| {
                w.settings.svc.linux.progress.stop.store(true, std::sync::atomic::Ordering::Relaxed)
            });
        } else if installed.is_none() {
            kit.pill(ui, &trf("下载 {}", &[&lx.distro.name()]), Act::Idle, SettingsPanel::linux_install);
        } else {
            kit.pill(ui, if lx.confirm_remove { tr("再点一次删除") } else { tr("删除 Linux 环境") }, Act::Idle, SettingsPanel::linux_remove);
        }
    });
}

/// 一排芯片：跟随聊天当前的配置，或者 AI 工作台里保存的某一套
fn profile_picks(ui: &mut Ui<World>, kit: &Kit, key: u64, st: &crate::data::store::Settings, current: u64, set: fn(&mut crate::data::store::Settings, u64)) {
    // 选过的那套被删了：算作跟随当前
    let current = if st.api_profiles.iter().any(|p| p.id == current) { current } else { 0 };
    let at = if current == 0 { Some(0) } else { st.api_profiles.iter().position(|p| p.id == current).map(|k| k + 1) };
    kit.chips(ui, &PICKS, key, at, |ui| {
        kit.chip(ui, 0, tr("跟随当前"), current == 0, move |w, _| {
            w.store.update_settings(|st| set(st, 0));
        });
        for p in &st.api_profiles {
            let id = p.id;
            let name = if p.model.trim().is_empty() { p.name.clone() } else { format!("{} · {}", p.name, p.model.trim()) };
            kit.chip(ui, id, &name, id == current, move |w, _| {
                w.store.update_settings(|st| set(st, id));
            });
        }
    });
}

static NAMES: Skin = col().grow().min_w(0.0).gap(2.0);
static PICKS: Skin = row().wrap().gap(6.0);
static SERVER: Skin = col().gap(6.0).appear();
static SERVER_NEXT: Skin = col().gap(6.0).pad_t(10.0).appear();
static SERVER_LINED: Skin = col().gap(6.0).pad_t(10.0).border_t(1.0, LINE).appear();
static SERVER_NAME: Type = ty(13.0, TEXT).medium().ellipsis();
static SERVER_LINE: Type = ty(11.0, MUTED).ellipsis();
