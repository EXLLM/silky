//! 进程骨架：读取配置、启动网络线程、驱动 UI 渲染循环、汇报结果。两种传输共用。
//!
//! 环境变量：
//! - `DEEPSEEK_API_KEY`（必需）、`PIPE_API_URL`（OpenAI 兼容服务地址）、`PIPE_MOCK=1`（离线模拟）；
//! - `PIPE_ALLOW_INSECURE_HTTP=1`：允许经明文 HTTP 向公网发送密钥；
//! - `PIPE_CA_FILE`：额外信任的根证书（PEM），用于自签名服务或企业 TLS 检查代理；
//! - `https_proxy` / `http_proxy`（仅小写，防 httpoxy）/ `all_proxy` / `no_proxy`（大写同样可用）：HTTP/1.1 版本
//!   使用的代理，支持 `http://`、`socks5://`、`socks5h://`（与 curl 约定一致）；HTTP/3 版本走 UDP，不经代理；
//! - `PIPE_NET_CORE` / `PIPE_UI_CORE`：绑核。

use std::{
    env,
    io::{self, Write},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

use crate::{
    diag,
    net::{self, ApiKey, NetTarget, Proxy, SHOW_REASONING, Transport},
    pump::SsePump,
    spsc::{BytesProducer, byte_spsc_channel_for_thread},
    sse::FeedStatus,
    term::{print_error, write_sanitized},
    ui::ChatBuffer,
};

const TARGET_FPS: u64 = 120;
const LIVE_ECHO: bool = true;
const IDLE_PARK_MAX: Duration = Duration::from_millis(250);
const RT_SHUTDOWN_GRACE: Duration = Duration::from_millis(200);

/// 网络线程要做的事。在主线程里构造：配置错误（如缺少密钥）在启动任何线程之前就报出。
#[allow(clippy::large_enum_variant)] // 每个进程只构造一次
pub enum Job {
    Mock,
    Live { target: NetTarget, key: ApiKey },
}

impl Job {
    /// 代理只在传输 `T` 支持时才读取：原实现对 HTTP/3 也解析代理变量，
    /// `all_proxy=socks5://…`（Clash 等的常见配置）会让根本不经代理的 h3_pipe 直接报错退出
    pub fn from_env<T: Transport>() -> anyhow::Result<Self> {
        if matches!(env::var("PIPE_MOCK").as_deref(), Ok("1")) {
            return Ok(Self::Mock);
        }
        let mut target = NetTarget::deepseek();
        if let Ok(url) = env::var("PIPE_API_URL") {
            target = NetTarget::from_url(&url)?;
        }
        target.allow_insecure_http = matches!(env::var("PIPE_ALLOW_INSECURE_HTTP").as_deref(), Ok("1"));
        if let Some(path) = env::var_os("PIPE_CA_FILE") {
            let pem = std::fs::read(&path)
                .map_err(|e| anyhow::anyhow!("读取 PIPE_CA_FILE {path:?} 失败: {e}"))?;
            target.roots = net::roots_with_pem(&pem)?;
        }
        if T::SUPPORTS_PROXY {
            target.proxy = Proxy::from_env(&target)?;
        } else if !matches!(Proxy::from_env(&target), Ok(None)) {
            diag!(">>> 提示：已设置代理环境变量，但 {} 走 UDP 直连，不经代理", T::NAME);
        }
        Ok(Self::Live {
            target,
            key: ApiKey::from_env()?,
        })
    }
}

async fn run_mock_stream(prod: &mut BytesProducer) -> anyhow::Result<()> {
    const MOCK_DATA: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Rust \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"wgpu \"}}]}\n\n",
        "data: {\"choices\":null,\"usage\":{\"total_tokens\":1}}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"\\u6781\\u901f\\ud83e\\udd17 \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"QUIC \\u7ba1\\u9053\\n\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Zero \\\"Overhead\\\"!\\n\"}}]}\n\n",
    );

    diag!(">>> 已检测到 PIPE_MOCK=1，启动离线模拟推流");
    if !prod.write_all("[离线模拟数据]\n".as_bytes()).await {
        return Ok(());
    }
    let mut pump = SsePump::new(SHOW_REASONING);
    'outer: for _ in 0..10 {
        for chunk in MOCK_DATA.as_bytes().chunks(7) {
            match pump.feed(prod, chunk)? {
                FeedStatus::Done | FeedStatus::Stopped => break 'outer,
                FeedStatus::NeedMore => {}
            }
        }
        if !pump.flush(prod).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let _ = pump.step(prod, Some(b"data: [DONE]\n\n")).await?;
    Ok(())
}

pub async fn net_worker<T: Transport>(transport: &T, job: &Job, prod: &mut BytesProducer) {
    let result = match job {
        Job::Mock => run_mock_stream(prod).await,
        Job::Live { target, key } => transport.stream_chat(target, key, prod).await,
    };
    match result {
        Ok(()) => prod.finish(),
        Err(e) => prod.finish_with_error(format!("{e:#}")),
    }
}

pub fn spawn_net_thread<T: Transport>(
    core: Option<core_affinity::CoreId>,
    transport: T,
    job: Job,
    mut prod: BytesProducer,
) -> io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("network_io".into())
        .spawn(move || {
            if let Some(c) = core {
                core_affinity::set_for_current(c);
            }
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    prod.finish_with_error(format!("Tokio Runtime 初始化失败: {e}"));
                    return;
                }
            };
            rt.block_on(net_worker(&transport, &job, &mut prod));
            // Runtime 的默认 Drop 会无限期等待阻塞线程池：DNS 超时后仍卡在 getaddrinfo 的线程
            // 会让本线程迟迟不退出，main 的 join() 随之挂起。
            rt.shutdown_timeout(RT_SHUTDOWN_GRACE);
        })
}

fn pick_core(key: &str) -> Option<core_affinity::CoreId> {
    let idx: usize = env::var(key).ok()?.parse().ok()?;
    core_affinity::get_core_ids()?.get(idx).copied()
}

fn sleep_until(target: Instant) {
    const SPIN: Duration = Duration::from_micros(30);
    loop {
        let now = Instant::now();
        let Some(d) = target.checked_duration_since(now) else {
            return;
        };
        if d > SPIN {
            thread::sleep(d - SPIN);
        } else {
            std::hint::spin_loop();
        }
    }
}

fn run_render_loop(chat: &mut ChatBuffer, t0: Instant) {
    diag!(">>> 激活 {TARGET_FPS}Hz 事件驱动渲染循环...\n");
    let frame_interval = Duration::from_nanos(1_000_000_000 / TARGET_FPS);
    let mut next_deadline = Instant::now();
    let mut renders = 0u32;
    let mut parks = 0u32;
    let mut ttft = None;

    let stdout = io::stdout();
    let mut out = io::BufWriter::with_capacity(64 * 1024, stdout.lock());
    let mut echoed = 0usize;
    let mut echo = LIVE_ECHO;

    while !chat.is_done() {
        if chat.arm_wake_if_idle() {
            parks += 1;
            thread::park_timeout(IDLE_PARK_MAX);
            chat.disarm_wake();

            let now = Instant::now();
            if next_deadline < now {
                next_deadline = now;
            }
            continue;
        }

        sleep_until(next_deadline);

        if chat.on_vsync_tick() {
            renders += 1;
            if ttft.is_none() && !chat.text().is_empty() {
                ttft = Some(t0.elapsed());
            }
            if echo {
                let s = chat.text();
                if echoed < s.len() {
                    // stdout 不可写（如管道被关闭）时停止回显，而不是每帧重复失败。
                    if write_sanitized(&mut out, &s[echoed..])
                        .and_then(|()| out.flush())
                        .is_err()
                    {
                        echo = false;
                    }
                    echoed = s.len();
                }
            }
        }

        next_deadline += frame_interval;
        let now = Instant::now();
        if next_deadline < now {
            next_deadline = now;
        }
    }

    let _ = out.flush();
    drop(out);

    // 统计写到 stderr：stdout 只保留模型输出，便于管道处理；且原先的 println! 在 stdout
    // 已关闭时（如 `| head -1`）会 panic。
    diag!("\n\n=== 管道指标与渲染统计 ===");
    match ttft {
        Some(t) => diag!("首字渲染耗时 (TTFT): {t:?}"),
        None => diag!("首字渲染耗时 (TTFT): 无输出"),
    }
    diag!(
        "接收文本体量: {} 字节 / {} 字符",
        chat.text().len(),
        chat.text().chars().count()
    );
    diag!("定稿历史行数: {}", chat.completed_line_count());
    if let Some(l) = chat.get_line(0) {
        diag!("第 1 行历史样本: {l:?}");
    }
    diag!("末尾活跃行内容: {:?}", chat.tail_line());
    diag!("UI 触发排版刷新次数: {renders} (空闲挂起休眠 {parks} 次)");
    diag!("最终修订号 (Revision): {}", chat.revision());
}

/// 各传输二进制（h1_pipe / h3_pipe）的共同入口。
pub fn run<T: Transport>(transport: T) -> ExitCode {
    diag!("=== 启动 {} 极速流式传输管道 ===", T::NAME);

    let job = match Job::from_env::<T>() {
        Ok(j) => j,
        Err(e) => {
            print_error(&format!("{e:#}"));
            return ExitCode::FAILURE;
        }
    };

    let (prod, cons) = byte_spsc_channel_for_thread(thread::current());
    let mut chat_buf = ChatBuffer::new();
    chat_buf.attach(cons);

    let t0 = Instant::now();
    let net_thread = match spawn_net_thread(pick_core("PIPE_NET_CORE"), transport, job, prod) {
        Ok(h) => h,
        Err(e) => {
            print_error(&format!("网络线程启动失败: {e}"));
            return ExitCode::FAILURE;
        }
    };

    if let Some(c) = pick_core("PIPE_UI_CORE") {
        core_affinity::set_for_current(c);
    }

    run_render_loop(&mut chat_buf, t0);

    let mut ok = net_thread.join().is_ok();
    if let Some(e) = chat_buf.error() {
        print_error(e);
        ok = false;
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_shutdown_does_not_wait_for_stuck_blocking_task() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // 模拟卡住的 getaddrinfo：外层超时后放弃等待，但阻塞线程仍在运行。
            let stuck = tokio::task::spawn_blocking(|| thread::sleep(Duration::from_secs(5)));
            let _ = tokio::time::timeout(Duration::from_millis(10), stuck).await;
        });
        let t = Instant::now();
        rt.shutdown_timeout(RT_SHUTDOWN_GRACE);
        assert!(t.elapsed() < Duration::from_secs(2));
    }
}
