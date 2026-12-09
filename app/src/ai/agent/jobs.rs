//! 后台命令：job 工具，启动、查看、停掉在后台跑的命令，结束时通知。

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::ai::tools::NOTE_HEAD;

use super::*;

/// 同时最多留几个后台命令（跑完了、结果还没看过的也算）
pub(super) const MAX_JOBS: usize = 8;
/// 后台命令的输出文件超过这么大时停掉它：一直往外吐的命令不能把磁盘写满
pub(super) const JOB_MAX_LOG: u64 = 256 << 20;
/// 隔多久看一眼后台命令结束没有
pub(super) const JOB_POLL: Duration = Duration::from_millis(200);

/// 一个后台命令：输出（stdout、stderr 合在一起）写进文件，job 每次交回上次之后的新内容
pub(super) struct Job {
    id: u64,
    description: String,
    command: String,
    log: PathBuf,
    started: Instant,
    child: Arc<Mutex<std::process::Child>>,
    /// 结束了：怎么结束的（退出码、信号、被停掉）
    ended: Arc<Mutex<Option<String>>>,
    /// 已经交给 AI 的输出到哪个字节
    read: u64,
    /// 在哪个对话里启动的：结束时通知那个对话里的 AI（见 ended_notes）
    conv: u64,
}

pub(super) static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());
pub(super) static NEXT_JOB: AtomicUsize = AtomicUsize::new(1);
/// 有后台命令结束了：界面线程上等着它的任务（见 view/mod.rs）接着把结束的通知交给 AI
pub(super) static JOB_ENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// 等下一个后台命令结束（在界面线程上等）
pub(crate) async fn job_ended() {
    JOB_ENDED.notified().await;
}

/// 退出状态的说法（与 bash 结果末尾的标记一致）
pub(super) fn status_text(s: &std::process::ExitStatus) -> String {
    match (signal_of(s), s.code()) {
        (Some(sig), _) => format!("killed by signal: {sig}"),
        (None, Some(code)) => format!("exit code: {code}"),
        (None, None) => "exit code: unknown".to_owned(),
    }
}

pub(super) fn start_job(a: BashArgs, cwd: &Path, conv: u64) -> Result<String, String> {
    if a.description.trim().is_empty() {
        return Err("invalid description: expected a non-empty string".to_owned());
    }
    let dir = resolve(cwd, a.workdir.as_deref().unwrap_or("."));
    if !dir.is_dir() {
        return Err(format!("working directory does not exist: {}", dir.display()));
    }
    let mut jobs = lock(&JOBS);
    if jobs.iter().filter(|j| lock(&j.ended).is_none()).count() >= MAX_JOBS {
        return Err(format!("{MAX_JOBS} background jobs are already running; stop one with job first"));
    }
    // 结束了的留着等通知它的对话（见 ended_notes）；那个对话一直不打开时，太多了丢掉最早的
    while jobs.len() >= MAX_JOBS * 4 {
        let Some(i) = jobs.iter().position(|j| lock(&j.ended).is_some()) else { break;
        };
        jobs.remove(i);
    }
    let id = NEXT_JOB.fetch_add(1, Ordering::Relaxed) as u64;
    let logs = tmp_dir().join("silky-agent");
    fs::create_dir_all(&logs).map_err(|e| io_error(&logs, &e))?;
    let log = logs.join(format!("job-{}-{id}.log", std::process::id()));
    let file = File::create(&log).map_err(|e| io_error(&log, &e))?;
    let err = file.try_clone().map_err(|e| io_error(&log, &e))?;
    let mut cmd = shell(&a.command, &dir);
    cmd.current_dir(&dir).stdin(Stdio::null()).stdout(file).stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd.spawn().map_err(|e| format!("failed to start {SHELL_TOOL}: {e}"))?;
    let pid = child.id();
    let (child, ended) = (Arc::new(Mutex::new(child)), Arc::new(Mutex::new(None)));
    // 看着它结束：结束前一直保活；输出文件太大时停掉
    let (watch_child, done, path) = (child.clone(), ended.clone(), log.clone());
    let watcher = thread::Builder::new().name("silky-job".into()).spawn(move || {
        let _awake = awake();
        watch(&watch_child, &done, &path);
        JOB_ENDED.notify_one();
    });
    fn watch(watch: &Mutex<std::process::Child>, done: &Mutex<Option<String>>, path: &Path) {
        loop {
            let mut c = lock(watch);
            match c.try_wait() {
                Ok(Some(s)) => {
                    lock(done).get_or_insert_with(|| status_text(&s));
                    return;
                }
                Err(e) => {
                    *lock(done) = Some(format!("lost track of the process: {e}"));
                    return;
                }
                Ok(None) => {}
            }
            if fs::metadata(path).is_ok_and(|m| m.len() > JOB_MAX_LOG) {
                kill_tree(&mut c);
                let _ = c.wait();
                *lock(done) = Some(format!("stopped: output exceeded {} MB", JOB_MAX_LOG >> 20));
                return;
            }
            drop(c);
            thread::sleep(JOB_POLL);
        }
    }
    if let Err(e) = watcher {
        let mut c = lock(&child);
        kill_tree(&mut c);
        let _ = c.wait();
        return Err(format!("failed to watch the job: {e}"));
    }
    jobs.push(Job { id, description: a.description.trim().to_owned(), command: a.command, log: log.clone(), started: Instant::now(), child, ended, read: 0, conv });
    Ok(format!("Started background job {id} (pid {pid}). Output goes to {}. Check it with job {{\"id\": {id}}}; stop it with job {{\"id\": {id}, \"stop\": true}}.", log.display()))
}

/// 跑了多久：秒、分、小时
pub(super) fn elapsed(d: Duration) -> String {
    match d.as_secs() {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m{}s", s / 60, s % 60),
        s => format!("{}h{}m", s / 3600, s % 3600 / 60),
    }
}

pub(super) fn job(a: JobArgs) -> Result<String, String> {
    let mut jobs = lock(&JOBS);
    let Some(id) = a.id else {
        if jobs.is_empty() {
            return Ok("No background jobs.".to_owned());
        }
        let lines: Vec<String> = jobs
            .iter()
            .map(|j| {
                let state = lock(&j.ended).clone().unwrap_or_else(|| format!("running for {}", elapsed(j.started.elapsed())));
                format!("{} · {state} · {} · {}", j.id, j.description, one_line(&j.command, 120))
            })
            .collect();
        return Ok(lines.join("\n"));
    };
    let Some(i) = jobs.iter().position(|j| j.id as f64 == id) else {
        return Err(format!("no background job {id}; call job without id to list them"));
    };
    if a.stop && lock(&jobs[i].ended).is_none() {
        let mut c = lock(&jobs[i].child);
        kill_tree(&mut c);
        let _ = c.wait();
        *lock(&jobs[i].ended) = Some("stopped".to_owned());
    }
    let (body, done) = report(&mut jobs[i]);
    // 结束了、输出也都交出去了：不再列着
    if done {
        jobs.remove(i);
    }
    Ok(body)
}

/// 一个后台命令上次之后的新输出（太多时只给最后一段）与它的状态；结束了、输出也都交出去了时第二项为 true
pub(super) fn report(j: &mut Job) -> (String, bool) {
    let mut out = Vec::new();
    let len = fs::metadata(&j.log).map_or(0, |m| m.len());
    let from = j.read.max(len.saturating_sub(BASH_MAX_OUTPUT as u64));
    if let Ok(mut f) = File::open(&j.log) {
        use std::io::Seek;
        if f.seek(std::io::SeekFrom::Start(from)).is_ok() {
            let _ = f.take(len - from).read_to_end(&mut out);
        }
    }
    let skipped = from - j.read;
    j.read = from + out.len() as u64;
    let mut body = String::from_utf8_lossy(&out).into_owned();
    if skipped > 0 {
        body = format!("[{skipped} earlier bytes skipped; full output: {}]\n{body}", j.log.display());
    }
    if body.is_empty() {
        body.push_str("(no new output)");
    }
    if !body.ends_with('\n') {
        body.push('\n');
    }
    let state = lock(&j.ended).clone();
    body.push_str(&match &state {
        Some(s) => format!("[job {} ended after {}: {s}]", j.id, elapsed(j.started.elapsed())),
        None => format!("[job {} still running for {}]", j.id, elapsed(j.started.elapsed())),
    });
    (body, state.is_some() && j.read >= len)
}

/// 这个对话里结束了、AI 还没看过结果的后台命令：各一条通知，交出去以后不再列着（AI 用 job 看过的不再通知）
pub(crate) fn ended_notes(conv: u64) -> Vec<String> {
    let mut jobs = lock(&JOBS);
    let mut notes = Vec::new();
    jobs.retain_mut(|j| {
        if j.conv != conv || lock(&j.ended).is_none() {
            return true;
        }
        let (body, _) = report(j);
        notes.push(format!("{NOTE_HEAD} 后台命令 {}（{}）结束了，它最后的输出：\n{}\n\n需要的话接着处理；不用管的话直接回答。", j.id, j.description, clip(&body)));
        false
    });
    notes
}

/// 这个对话里有结束了、还没通知 AI 的后台命令
pub(crate) fn has_ended_jobs(conv: u64) -> bool {
    lock(&JOBS).iter().any(|j| j.conv == conv && lock(&j.ended).is_some())
}

/// 停掉所有后台命令（程序退出时）
pub(crate) fn stop_jobs() {
    for j in lock(&JOBS).drain(..) {
        if lock(&j.ended).is_none() {
            let mut c = lock(&j.child);
            kill_tree(&mut c);
            let _ = c.wait();
        }
    }
}
