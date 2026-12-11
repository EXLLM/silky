//! 配置、数据目录的位置，第一次启动时从旧版目录迁移，原子写。

use std::path::{Path, PathBuf};

#[cfg(not(target_os = "android"))]
use dirs::{config_dir, data_dir};
use serde_json::Value;

use super::*;

/// 这一版的设置、数据在配置目录、数据目录下各占的子目录名。
///
/// 以前的版本（3.0 及更早）都用 `silky-ai-chat`，而且它们写回文件时只写自己认识的字段。
/// 跟这一版共用目录的话，在旧版里改一下设置，玻璃、页面、回复框样式、背景、API 档案、项目、角色卡……整段就从文件里没了；
/// 存一次对话，附件、隐藏上下文、提醒、网页来源和对话所属的项目也没了。
/// 所以 3.1 换了自己的目录 `silky-ai-chat-3.1`；现在目录名不再带版本号，改叫 `silky`。
/// 第一次启动时把最新的旧目录整个拷过来（见 settle_dirs），之后各写各的：旧版再改什么，这边都看不到
pub(super) const APP_DIR: &str = "silky";
/// 以前用过的目录名，新的在前：这一版的目录还不存在时，从第一个存在的拷过来
pub(super) const LEGACY_DIRS: &[&str] = &["silky-ai-chat-3.1", "silky-ai-chat"];

/// Android 的应用进程没有可写的 HOME：dirs 给出的 `$HOME/.config`、`$HOME/.local/share` 写不进去，
/// 每次保存都静默失败、重启后什么都不剩。设置和数据都改放应用私有的 files 目录
#[cfg(target_os = "android")]
pub(super) fn config_dir() -> Option<PathBuf> {
    silky_flat::platform::android::files_dir().map(Path::to_path_buf)
}

#[cfg(target_os = "android")]
pub(super) fn data_dir() -> Option<PathBuf> {
    config_dir()
}

/// 这一版在配置目录、数据目录下各自的子目录（`<根>/APP_DIR`）。第一次用到时定下来，旧版的目录要迁的话在这时迁，见 settle_dirs
pub(super) struct AppDirs {
    pub(super) config: Option<PathBuf>,
    pub(super) data: Option<PathBuf>,
}

/// 注意 dirs 遇到相对路径的 XDG_CONFIG_HOME / XDG_DATA_HOME 会悄悄退回用户真正的目录：
/// 测试时给隔离目录要写绝对路径，不然测试实例改的是真实的设置与对话
pub(super) fn app_dirs() -> &'static AppDirs {
    static DIRS: std::sync::OnceLock<AppDirs> = std::sync::OnceLock::new();
    DIRS.get_or_init(|| settle_dirs(config_dir(), data_dir()))
}

/// 定下这一版用的目录。某个根下这一版的目录还不存在、旧版目录在的话，把旧目录整个拷成这一版的：
/// - 先拷进同一个根下的临时目录、拷完再改名：拷到一半退出不会留下半个目录，让下次以为已经迁过了。
///   两个实例同时第一次启动时各拷各的，改名晚的那个看到目录已经在了就丢掉自己那份。
/// - 设置、对话里存着绝对路径（视觉小说背景、人物形象、附件），指向旧目录里的文件的一并换成新目录：
///   否则这一版还在读旧版的文件，旧版换背景时删了旧图这边就断了，这一版删图也会删到旧版在用的。
/// - 有一个根拷不成（磁盘满之类）就把这次已经拷好的也撤掉，这次还用旧目录、下次启动从头再迁：
///   总比打开一片空白的默认设置好，也不会一半迁了一半没迁、两边各写一部分。
///
/// 安卓上配置和数据是同一个根，只迁一次
pub(super) fn settle_dirs(config: Option<PathBuf>, data: Option<PathBuf>) -> AppDirs {
    let legacy = |root: &Path| LEGACY_DIRS.iter().map(|n| root.join(n)).find(|d| d.is_dir());
    let mut roots: Vec<&PathBuf> = config.iter().chain(data.iter()).collect();
    roots.dedup();
    // 两个根下的旧目录都要换：设置在配置目录里，里面的路径指向数据目录
    let swaps: Vec<(PathBuf, PathBuf)> = roots.iter().filter_map(|r| Some((legacy(r)?, r.join(APP_DIR)))).collect();
    let mut made = Vec::new();
    let mut ok = true;
    for (from, to) in swaps.iter().filter(|(_, to)| !to.exists()) {
        match migrate(from, to, &swaps) {
            Ok(()) => made.push(to),
            Err(e) => {
                eprintln!("[store] 没能把 {} 迁到 {}（{e}），这次先用旧目录", from.display(), to.display());
                ok = false;
                break;
            }
        }
    }
    if !ok {
        for to in made {
            let _ = std::fs::remove_dir_all(to);
        }
    }
    let pick = |root: Option<PathBuf>| root.map(|r| if ok { r.join(APP_DIR) } else { legacy(&r).unwrap_or_else(|| r.join(APP_DIR)) });
    AppDirs { config: pick(config), data: pick(data) }
}

pub(super) fn migrate(from: &Path, to: &Path, swaps: &[(PathBuf, PathBuf)]) -> std::io::Result<()> {
    let tmp = to.with_file_name(format!(".{APP_DIR}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let r = copy_tree(from, &tmp, swaps, true, false).and_then(|()| std::fs::rename(&tmp, to));
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
        // 另一个实例先迁好了
        if to.is_dir() {
            return Ok(());
        }
    }
    r
}

/// 整个目录拷过去，权限照旧（附件、对话目录是 0700，设置、对话文件是 0600）。
/// 下载的模型（`models`）硬链接过去不另占一份：只读，下载时先写 `.part` 再改名，两边不会改到同一个文件；
/// 下了一半的 `.part` 不要
pub(super) fn copy_tree(from: &Path, to: &Path, swaps: &[(PathBuf, PathBuf)], top: bool, link: bool) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        let ext = src.extension().and_then(|e| e.to_str());
        if kind.is_dir() {
            copy_tree(&src, &dst, swaps, false, link || (top && entry.file_name() == "models"))?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if link {
            if ext != Some("part") {
                std::fs::hard_link(&src, &dst).or_else(|_| std::fs::copy(&src, &dst).map(|_| ()))?;
            }
        } else {
            std::fs::copy(&src, &dst)?;
            if ext == Some("json") {
                swap_paths_in(&dst, swaps)?;
            }
        }
    }
    Ok(())
}

/// 拷过来的 JSON 里，整个字符串是旧目录里一个现存文件（或目录）的路径的，换成新目录下同一个位置。
/// 按路径分量比，`silky-ai-chat-3.1/…` 不会被当成 `silky-ai-chat/…`；还要求那个文件在，
/// 消息正文里贴了一段路径再接着说话的，整句不是一个存在的文件，不会被改。
/// 文件里根本没提到旧目录的不解析（对话文件能有几十 MB），解析不了的原样留着
pub(crate) fn swap_paths_in(path: &Path, swaps: &[(PathBuf, PathBuf)]) -> std::io::Result<()> {
    fn swap(v: &mut Value, swaps: &[(PathBuf, PathBuf)]) -> bool {
        match v {
            Value::String(s) => {
                let p = Path::new(s.as_str());
                let to = swaps.iter().find_map(|(old, new)| {
                    let rest = p.strip_prefix(old).ok()?;
                    Some(if rest.as_os_str().is_empty() { new.clone() } else { new.join(rest) })
                });
                match to.filter(|_| p.exists()).and_then(|t| t.to_str().map(str::to_owned)) {
                    Some(t) => {
                        *s = t;
                        true
                    }
                    None => false,
                }
            }
            Value::Array(a) => a.iter_mut().fold(false, |any, x| swap(x, swaps) | any),
            Value::Object(o) => o.values_mut().fold(false, |any, x| swap(x, swaps) | any),
            _ => false,
        }
    }
    let bytes = std::fs::read(path)?;
    let mentions = swaps.iter().any(|(old, _)| {
        let Some(needle) = old.to_str().and_then(|s| serde_json::to_string(s).ok()) else { return false;
        };
        let needle = &needle.as_bytes()[1..needle.len() - 1];
        bytes.windows(needle.len()).any(|w| w == needle)
    });
    let Some(mut v) = mentions.then(|| serde_json::from_slice::<Value>(&bytes).ok()).flatten() else { return Ok(());
    };
    if !swap(&mut v, swaps) {
        return Ok(());
    }
    let out = if bytes.contains(&b'\n') { serde_json::to_vec_pretty(&v) } else { serde_json::to_vec(&v) };
    // 截断重写，拷贝时带过来的 0600 留着
    std::fs::write(path, out.map_err(std::io::Error::other)?)
}

pub(super) fn app_config_dir() -> Option<PathBuf> {
    app_dirs().config.clone()
}

pub(super) fn app_data_dir() -> Option<PathBuf> {
    app_dirs().data.clone()
}

/// 这一版的配置目录、数据目录（备份时整个打包，见 data/backup.rs）
pub(crate) fn app_roots() -> (Option<PathBuf>, Option<PathBuf>) {
    (app_config_dir(), app_data_dir())
}

/// 用量账本（见 data/usage.rs）
pub(crate) fn usage_path() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("usage.json"))
}

/// 视觉小说背景图所在的目录（数据目录下的 `APP_DIR/vn`）；移动端没有约定的数据目录时为 None
pub(crate) fn vn_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("vn"))
}

/// 各页面背景图所在的目录（数据目录下的 `APP_DIR/backgrounds`）
pub(crate) fn background_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("backgrounds"))
}

/// 导入的模型所在的目录（数据目录下的 `APP_DIR/models`，背景光影的深度模型，见 view/settings/bg_light.rs）
pub(crate) fn model_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("models"))
}

/// 头像所在的目录（数据目录下的 `APP_DIR/avatars`）
pub(crate) fn avatar_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("avatars"))
}

pub(crate) fn attach_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("attachments"))
}

pub(crate) fn outputs_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("outputs"))
}

/// AI 输出的网页等交给浏览器预览时的临时拷贝（见 outfile::write_preview）
pub(crate) fn preview_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("preview"))
}

/// 人物形象所在的目录：每个人物一个子目录（`vn/chars/<人物 id>`）
pub(crate) fn chars_dir() -> Option<PathBuf> {
    vn_dir().map(|d| d.join("chars"))
}

/// 先写同目录下的临时文件、落盘后再 rename，崩溃或断电时旧文件完好
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    // 上次崩溃留下的同名临时文件可能权限更宽：mode 只在新建时生效，先删掉
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    let r = f.write_all(bytes).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = r.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// 对话文件名里的 id（`<id>.json`）
pub(super) fn file_id(path: &Path) -> Option<u64> {
    path.file_stem()?.to_str()?.parse().ok()
}
