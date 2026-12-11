//! 运行命令：bash（Windows 上是 PowerShell）工具，输出的截取与超时；跑命令期间不让系统休眠。

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "android")]
use crate::i18n::tr;

use super::*;

pub(super) const BASH_DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub(super) const BASH_MAX_TIMEOUT_MS: u64 = 600_000;
/// 命令输出每一路（stdout、stderr）最多给 AI 看多少字节：多的从前面截掉，完整的存进临时文件
pub(super) const BASH_MAX_OUTPUT: usize = 30 * 1024;
/// 存进临时文件的输出最多多少字节：一直往外吐的命令不能把磁盘写满
pub(super) const BASH_MAX_SPILL: usize = 64 << 20;
/// 命令退出后再等它的输出多久：放到后台的子进程还拿着管道时，读输出的线程会一直等下去
pub(super) const BASH_OUTPUT_GRACE: Duration = Duration::from_secs(2);
/// 隔多久看一眼命令跑完没有、要不要停
pub(super) const BASH_POLL: Duration = Duration::from_millis(20);

/// 一路输出：留着最后 BASH_MAX_OUTPUT 字节给 AI 看，超出时完整的写进临时文件
#[derive(Default)]
pub(super) struct Captured {
    tail: Vec<u8>,
    total: usize,
    spill: Option<(PathBuf, Option<File>)>,
}

impl Captured {
    fn push(&mut self, chunk: &[u8], name: &str) {
        if self.spill.is_none() && self.tail.len() + chunk.len() > BASH_MAX_OUTPUT {
            self.spill = Some(open_spill(name, &self.tail));
        }
        if let Some((_, Some(f))) = &mut self.spill {
            if self.total < BASH_MAX_SPILL && f.write_all(chunk).is_err() {
                self.spill = Some((PathBuf::new(), None));
            }
        }
        self.total += chunk.len();
        self.tail.extend_from_slice(chunk);
        // 攒到两倍再一起挪：每来一块都挪一次是平方的
        if self.tail.len() > 2 * BASH_MAX_OUTPUT {
            self.tail.drain(..self.tail.len() - BASH_MAX_OUTPUT);
        }
    }

    /// 给 AI 看的文字（harness 的格式：截掉了的在末尾注明完整输出在哪）
    fn text(&self) -> String {
        let tail = &self.tail[self.tail.len().saturating_sub(BASH_MAX_OUTPUT)..];
        let text = String::from_utf8_lossy(tail).into_owned();
        if self.total <= tail.len() {
            return text;
        }
        let at = match &self.spill {
            Some((p, Some(_))) => p.display().to_string(),
            _ => "(unavailable)".to_owned(),
        };
        format!("{text}\n[output truncated; full output: {at}]")
    }
}

/// 存完整输出的临时文件，先写进已经收到的部分；建不了就算了（结果里写“unavailable”）
pub(super) fn open_spill(name: &str, head: &[u8]) -> (PathBuf, Option<File>) {
    let dir = tmp_dir().join("silky-agent");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let path = dir.join(format!("bash-{}-{nanos}-{name}.log", std::process::id()));
    let file = fs::create_dir_all(&dir).ok().and_then(|_| File::create(&path).ok()).and_then(|mut f| f.write_all(head).ok().map(|_| f));
    (path, file)
}

/// 在后台线程上读一路输出
pub(super) fn capture(pipe: Option<impl Read + Send + 'static>, name: &'static str) -> (Arc<Mutex<Captured>>, thread::JoinHandle<()>) {
    let out = Arc::new(Mutex::new(Captured::default()));
    let sink = out.clone();
    let handle = thread::spawn(move || {
        let Some(mut pipe) = pipe else { return };
        let mut chunk = [0u8; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            if let Ok(mut c) = sink.lock() {
                c.push(&chunk[..n], name);
            }
        }
    });
    (out, handle)
}

/// 运行一段命令的进程
#[cfg(not(any(windows, target_os = "android")))]
pub(super) fn shell(command: &str, _dir: &Path) -> Command {
    let mut cmd = Command::new("bash");
    cmd.arg("-c").arg(command);
    if let Some(path) = login_path() {
        cmd.env("PATH", path);
    }
    cmd
}

/// Android：系统自带的 sh（mksh）与 toybox。应用进程没有 HOME，默认的 TMPDIR（/data/local/tmp）也写不进去，
/// mksh 的 here-document 要用它
#[cfg(target_os = "android")]
pub(super) fn shell(command: &str, dir: &Path) -> Command {
    // 装了 Linux 环境：在它里面运行（见 ai/linux.rs）
    if let Some(r) = crate::ai::linux::runner() {
        return r.command(dir, command);
    }
    let mut cmd = Command::new("/system/bin/sh");
    cmd.arg("-c").arg(command);
    let tmp = tmp_dir();
    let _ = fs::create_dir_all(&tmp);
    cmd.env("TMPDIR", tmp).env("HOME", home());
    cmd
}

/// 登录 shell 里的 PATH。从桌面、Finder 启动时程序拿到的 PATH 很短（macOS 上只有 /usr/bin:/bin:/usr/sbin:/sbin），
/// 写在 shell 配置里的 ~/.cargo/bin、Homebrew 都不在，`bash -c` 又不读配置，命令会找不到。
/// 第一次运行命令时问一次对方的登录 shell（这台机器上 fish 14ms、bash 55ms），之后一直用它；问不到用原来的
#[cfg(all(unix, not(target_os = "android")))]
pub(super) fn login_path() -> Option<&'static std::ffi::OsStr> {
    use std::os::unix::process::CommandExt;
    const MARK: &str = "__SILKY_ENV__";
    static PATH: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let sh = std::env::var_os("SHELL").filter(|s| !s.is_empty())?;
        // -i：zsh 用户的 PATH 多半写在 .zshrc 里。配置打印的东西夹在标记外面，不算
        let mut child = Command::new(sh)
            .args(["-l", "-i", "-c", &format!("echo {MARK}; /usr/bin/env; echo {MARK}")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .ok()?;
        let mut out = child.stdout.take()?;
        let reader = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            buf
        });
        // 配置里有卡住的东西时不等它
        let started = Instant::now();
        while !matches!(child.try_wait(), Ok(Some(_))) {
            if started.elapsed() > Duration::from_secs(3) {
                kill_tree(&mut child);
                let _ = child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let buf = reader.join().ok()?;
        let text = String::from_utf8_lossy(&buf);
        let env = text.split(MARK).nth(1)?;
        env.lines().find_map(|l| l.strip_prefix("PATH=")).filter(|p| !p.is_empty()).map(Into::into)
    })
    .as_deref()
}

/// Windows：有 PowerShell 7（pwsh）用它，没有用系统自带的 5.1。输出按 UTF-8 写，退出码取最后一个外部程序的
#[cfg(windows)]
pub(super) fn shell(command: &str, _dir: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    static PWSH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let pwsh = *PWSH.get_or_init(|| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pwsh.exe").is_file())));
    let script = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = [System.Text.Encoding]::UTF8\n{command}\n\
         $__silky_ok = $?; if ($LASTEXITCODE) {{ exit $LASTEXITCODE }} elseif (-not $__silky_ok) {{ exit 1 }}"
    );
    let mut cmd = Command::new(if pwsh { "pwsh" } else { "powershell" });
    cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script]);
    // CREATE_NO_WINDOW：不弹黑框
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// 杀掉命令与它启动的子进程（unix 上是同一个进程组，Windows 上按父子关系找）
pub(crate) fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).creation_flags(0x0800_0000).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: kill 只收两个整数、不碰内存；进程组号是 spawn 时用 process_group(0) 建的、与 bash 的进程号相同
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

#[cfg(unix)]
pub(super) fn signal_of(status: &std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    let n = status.signal()?;
    let name = match n {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        6 => "SIGABRT",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        15 => "SIGTERM",
        _ => return Some(format!("signal {n}")),
    };
    Some(name.to_owned())
}

#[cfg(not(unix))]
pub(super) fn signal_of(_: &std::process::ExitStatus) -> Option<String> {
    None
}

pub(super) fn bash(a: BashArgs, cwd: &Path, stop: &AtomicBool) -> Result<String, String> {
    if a.description.trim().is_empty() {
        return Err("invalid description: expected a non-empty string".to_owned());
    }
    let timeout_ms = match a.timeout_ms {
        None => BASH_DEFAULT_TIMEOUT_MS,
        Some(t) if t.is_finite() && t > 0.0 => (t as u64).clamp(1, BASH_MAX_TIMEOUT_MS),
        Some(t) => return Err(format!("invalid timeoutMs: expected a positive number, got {t}")),
    };
    let dir = resolve(cwd, a.workdir.as_deref().unwrap_or("."));
    if !dir.is_dir() {
        return Err(format!("working directory does not exist: {}", dir.display()));
    }
    let mut cmd = shell(&a.command, &dir);
    cmd.current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 自成一个进程组：停下时连它启动的子进程一起杀
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("failed to start {SHELL_TOOL}: {e}"))?;
    let _awake = awake();
    let (out, out_thread) = capture(child.stdout.take(), "stdout");
    let (err, err_thread) = capture(child.stderr.take(), "stderr");
    let started = Instant::now();
    let limit = Duration::from_millis(timeout_ms);
    let (status, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(s)) => break (Some(s), false),
            Ok(None) => {}
            Err(e) => {
                kill_tree(&mut child);
                return Err(format!("failed to wait for {SHELL_TOOL}: {e}"));
            }
        }
        if stop.load(Ordering::Relaxed) {
            kill_tree(&mut child);
            let _ = child.wait();
            return Err(STOPPED.to_owned());
        }
        if started.elapsed() >= limit {
            kill_tree(&mut child);
            break (child.wait().ok(), true);
        }
        thread::sleep(BASH_POLL);
    };
    // 放到后台的子进程还拿着管道时不等它：输出收到哪儿算哪儿
    let grace = Instant::now();
    while !(out_thread.is_finished() && err_thread.is_finished()) && grace.elapsed() < BASH_OUTPUT_GRACE {
        thread::sleep(BASH_POLL);
    }
    let text = |c: &Arc<Mutex<Captured>>| c.lock().map(|c| c.text()).unwrap_or_default();
    let (stdout, stderr) = (text(&out), text(&err));

    // harness 的 renderResult：stdout，再是标出来的 stderr，最后是退出状态的标记（退出码 0 不标）
    let mut body = stdout;
    if !stderr.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("[stderr]\n");
        body.push_str(&stderr);
    }
    if body.is_empty() {
        body.push_str("(no output)");
    }
    let mut markers = Vec::new();
    if timed_out {
        markers.push(format!("[timed out after {timeout_ms}ms]"));
    }
    if let Some(s) = &status {
        match signal_of(s) {
            Some(sig) => markers.push(format!("[killed by signal: {sig}]")),
            None => match s.code() {
                Some(0) => {}
                Some(code) => markers.push(format!("[exit code: {code}]")),
                None => markers.push("[exit code: unknown]".to_owned()),
            },
        }
    }
    if !markers.is_empty() {
        if !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&markers.join("\n"));
    }
    Ok(body)
}

/// 正在进行的长任务数（命令、后台命令、下载 Linux 环境）：从 0 变 1 时打开 Android 的前台服务，回到 0 时关掉
pub(super) static AWAKE: Mutex<usize> = Mutex::new(0);

/// 长任务进行期间拿着它：应用切到后台时进程不被系统杀掉（Android 的前台服务；别的系统上什么都不做）
pub(crate) struct Awake(());

pub(crate) fn awake() -> Awake {
    let mut n = lock(&AWAKE);
    *n += 1;
    if *n == 1 {
        keep_alive(true);
    }
    Awake(())
}

impl Drop for Awake {
    fn drop(&mut self) {
        let mut n = lock(&AWAKE);
        *n = n.saturating_sub(1);
        if *n == 0 {
            keep_alive(false);
        }
    }
}

#[cfg(target_os = "android")]
pub(super) fn keep_alive(on: bool) {
    silky_flat::platform::android::keep_alive(on, tr("Silky 正在运行任务"), tr("本地 Agent 的命令还在运行，回到应用可以查看"));
}

#[cfg(not(target_os = "android"))]
pub(super) fn keep_alive(_: bool) {}
