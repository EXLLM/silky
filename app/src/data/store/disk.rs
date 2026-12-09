//! 后台单线程落盘：写请求先攒一会儿再排队顺序执行，被后来的同一目标覆盖的跳过；多实例时设置按三方合并。

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::*;

pub(super) enum DiskJob {
    /// 启动时读到的设置：之后保存时据此判断哪些字段是这个实例改的（见 merge_settings）
    SettingsLoaded(Box<Settings>),
    /// 设置的最新快照：到了写盘线程才转成 JSON，拖动滑块时不占 UI 线程
    Settings(PathBuf, Box<Settings>),
    /// 对话的最新快照：到了写盘线程才转成 JSON。长对话有几十 MB，每发一条消息、每收完一条回复都要存，
    /// 放在 UI 线程上就是一次看得见的卡顿；排队期间又有新快照的话这一份连转都不用转
    Save(PathBuf, Arc<Conversation>),
    Remove(PathBuf),
    /// 之前排队的写请求都已完成时回复
    Flush(mpsc::Sender<bool>),
}

/// 排在后面、对同一文件的写入或删除会覆盖 job 的结果时，job 可以直接跳过。
/// 只看到下一个 Flush 为止：Flush 承诺此前的写入都已落盘
pub(super) fn superseded(job: &DiskJob, later: &VecDeque<DiskJob>) -> bool {
    let (DiskJob::Settings(path, _) | DiskJob::Save(path, _)) = job else { return false;
    };
    later
        .iter()
        .take_while(|j| !matches!(j, DiskJob::Flush(_)))
        .any(|j| matches!(j, DiskJob::Settings(p, _) | DiskJob::Save(p, _) | DiskJob::Remove(p) if p == path))
}

/// 三方合并：这个实例没改的地方（ours 与 base 相同）取 theirs，改了的取 ours。对象逐键合并，其余的（包括数组）整个算一项
pub(super) fn merge3(base: &Value, ours: &Value, theirs: &Value) -> Value {
    if ours == base {
        return theirs.clone();
    }
    let (Value::Object(b), Value::Object(o), Value::Object(t)) = (base, ours, theirs) else { return ours.clone();
    };
    // 键以 ours 为准，文件里多出来的不留：只读不写的旧字段（PageSettings 的 bars）留下来的话，每次启动都要再换算一遍，把新的设置盖掉
    let merged = o.iter().map(|(k, v)| {
        let m = match t.get(k) {
            Some(tv) => merge3(b.get(k).unwrap_or(&Value::Null), v, tv),
            None => v.clone(),
        };
        (k.clone(), m)
    });
    Value::Object(merged.collect())
}

/// 要写进设置文件的内容。同时开着几个实例时，每个实例内存里的设置都是它启动时读到的，直接整个写回去的话，
/// 改一个滑块就把另一个实例这期间换的背景图、填的密钥全盖回旧值（旧背景图的文件还已经删了）：只写这个实例改过的字段，
/// 其余的以磁盘上的为准。base 为这个实例上次读到或写下的内容；文件读不了、合并出来又解析不了时按原来的做法整个写
pub(super) fn merge_settings(base: Option<&Value>, ours: &Value, path: &Path) -> Value {
    let theirs = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let (Some(base), Some(theirs)) = (base, theirs) else { return ours.clone();
    };
    let merged = merge3(base, ours, &theirs);
    if serde_json::from_value::<Settings>(merged.clone()).is_ok() { merged } else { ours.clone() }
}

/// 写请求到了先不动手，等这么久没有新的（QUIET）或者攒满 HOLD 再写：拖滑块时设置每帧来一份快照，
/// agent 走一步对话要存好几次（回复收尾、这一轮结束、调用有了结果），几十 MB 的对话文件每次都要整个重写、fsync 一遍。
/// 攒下的同一文件只写最新的一份。崩溃时最多丢 HOLD 这么久的改动；Flush（退出前、切到后台）不等
pub(super) const QUIET: Duration = Duration::from_millis(300);
pub(super) const HOLD: Duration = Duration::from_secs(1);

/// 攒写请求：直到安静了 QUIET、攒满 HOLD、来了 Flush 或者发送端关了
pub(super) fn gather(rx: &mpsc::Receiver<DiskJob>, queue: &mut VecDeque<DiskJob>) {
    let until = Instant::now() + HOLD;
    while !queue.iter().any(|j| matches!(j, DiskJob::Flush(_))) {
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            return;
        };
        match rx.recv_timeout(QUIET.min(left)) {
            Ok(job) => queue.push_back(job),
            Err(_) => return,
        }
    }
}

/// 唯一的写盘线程。发送端随 Store 释放而关闭，线程处理完队列中剩余的写请求后退出。
/// 设置随每个按键保存，每次写入都要 fsync：攒一会儿（见 gather），排队中同一文件的旧快照直接跳过，只写最新的一份
pub(super) struct Disk {
    pub(super) tx: Option<mpsc::Sender<DiskJob>>,
}

impl Disk {
    pub(super) fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<DiskJob>();
        let ok = std::thread::Builder::new()
            .name("silky_store".into())
            .spawn(move || {
                let mut queue = VecDeque::new();
                let mut settings_base = None;
                let mut failed_paths = HashSet::new();
                while let Ok(first) = rx.recv() {
                    queue.push_back(first);
                    gather(&rx, &mut queue);
                    // 每处理一项前都把这期间新到的请求收进来：fsync 期间连续按键排起的旧快照也能被跳过
                    while let Some(job) = {
                        queue.extend(rx.try_iter());
                        queue.pop_front()
                    } {
                        run_job(job, &queue, &mut settings_base, &mut failed_paths);
                    }
                }
            })
            .is_ok();
        Self { tx: ok.then_some(tx) }
    }

    pub(super) fn send(&self, job: DiskJob) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(job);
        }
    }
}

/// 执行一项写盘请求；later 为排在它后面的请求，settings_base 见 merge_settings
pub(super) fn run_job(job: DiskJob, later: &VecDeque<DiskJob>, settings_base: &mut Option<Value>, failed_paths: &mut HashSet<PathBuf>) {
    if superseded(&job, later) {
        return;
    }
    let r = match &job {
        DiskJob::SettingsLoaded(s) => {
            *settings_base = serde_json::to_value(&**s).ok();
            Ok(())
        }
        DiskJob::Settings(path, s) => serde_json::to_value(&**s).map_err(std::io::Error::other).and_then(|ours| {
            let merged = merge_settings(settings_base.as_ref(), &ours, path);
            write_atomic(path, &serde_json::to_vec_pretty(&merged).map_err(std::io::Error::other)?)?;
            *settings_base = Some(ours);
            Ok(())
        }),
        DiskJob::Save(path, c) => serde_json::to_vec(&**c).map_err(std::io::Error::other).and_then(|bytes| write_atomic(path, &bytes)),
        DiskJob::Remove(path) => match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        },
        DiskJob::Flush(done) => {
            let _ = done.send(failed_paths.is_empty());
            Ok(())
        }
    };
    if let DiskJob::Settings(path, ..) | DiskJob::Save(path, ..) | DiskJob::Remove(path) = &job {
        match r {
            Ok(()) => {
                failed_paths.remove(path);
            }
            Err(e) => {
                failed_paths.insert(path.clone());
                eprintln!("[store] {}: {e}", path.display());
            }
        }
    }
}

pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}
