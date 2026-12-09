//! 整个数据的备份与还原：设置（含角色、项目、预设、记忆……）、对话、用量账本，
//! 以及它们用到的文件（头像、背景、视觉小说的人物与背景、附件、AI 输出的文件）打成一个 `.silkybak` 文件。
//! 下载的模型、预览的临时拷贝不打包：重新下载、重新生成就有。
//!
//! 文件格式（逐文件读写）：开头是 MAGIC，之后一条一条：
//! 名字长度（u16）、名字（`config/…` 或 `data/…`，正斜杠）、原始大小（u64）、存法（0 原样、1 deflate）、存下的大小（u64）、内容。
//! 名字长度为 0 的一条是结尾。第一条是 `manifest.json`：打包时的版本、时间与两个根目录（还原时把设置、对话里的绝对路径换到新目录）。
//!
//! 还原：先整个解到数据目录下的临时目录里，读完、校验都过了，才把现在的那些挪进 `before-restore`（上一次还原前的那份被替换），
//! 再把解出来的挪进去。普通写入失败时回滚，回滚失败则保留恢复目录并报告路径。

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

use super::store::{app_roots, create_private_dir, now_ms, write_atomic, Conversation, Settings};
use crate::i18n::{tr, trf};

const MAGIC: &[u8; 9] = b"SILKYBAK\x01";
/// 数据目录里打包的东西；别的（下载的模型、预览）不打包，还原时也不动
const DATA_ITEMS: &[&str] = &["conversations", "attachments", "backgrounds", "avatars", "vn", "outputs", "usage.json"];
const CONFIG_ITEMS: &[&str] = &["settings.json"];
/// 这些扩展名的文件本来就压过，原样存
const PACKED: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "mp4", "webm", "mp3", "m4a", "ogg", "zip", "gz", "zst", "pdf", "moc3", "moc"];
/// 单个文件、名字的上限：读到超过的说明文件坏了
const MAX_FILE: u64 = 4 << 30;
const MAX_NAME: usize = 4096;
const RESTORE_TMP: &str = ".restore-tmp";
const BEFORE_RESTORE: &str = "before-restore";

/// 打包的结果：几个文件、多少字节（压缩前）
pub(crate) struct Packed {
    pub(crate) files: usize,
    pub(crate) bytes: u64,
}

fn io(e: std::io::Error) -> String {
    trf("读写失败：{}", &[&e])
}

fn put_entry(w: &mut impl Write, name: &str, raw: &[u8]) -> Result<(), String> {
    let compress = !PACKED.contains(&name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default().as_str()) && raw.len() > 256;
    let deflated;
    let (method, data): (u8, &[u8]) = if compress {
        deflated = miniz_oxide::deflate::compress_to_vec(raw, 6);
        if deflated.len() < raw.len() { (1, &deflated) } else { (0, raw) }
    } else {
        (0, raw)
    };
    let n = name.as_bytes();
    w.write_all(&(n.len() as u16).to_le_bytes()).map_err(io)?;
    w.write_all(n).map_err(io)?;
    w.write_all(&(raw.len() as u64).to_le_bytes()).map_err(io)?;
    w.write_all(&[method]).map_err(io)?;
    w.write_all(&(data.len() as u64).to_le_bytes()).map_err(io)?;
    w.write_all(data).map_err(io)
}

/// root 下 rel 这一项（文件或整个目录）逐个文件写进去，名字前面加 prefix。符号链接不跟
fn put_tree(w: &mut impl Write, root: &Path, rel: &Path, prefix: &str, out: &mut Packed) -> Result<(), String> {
    let path = root.join(rel);
    let Ok(meta) = std::fs::symlink_metadata(&path) else { return Ok(());
    };
    if meta.is_dir() {
        let mut names: Vec<_> = std::fs::read_dir(&path).map_err(io)?.flatten().map(|e| e.file_name()).collect();
        names.sort();
        for n in names {
            put_tree(w, root, &rel.join(n), prefix, out)?;
        }
    } else if meta.is_file() {
        let Some(rel_s) = rel.to_str() else { return Ok(());
        };
        let name = format!("{prefix}/{}", rel_s.replace('\\', "/"));
        if name.len() > MAX_NAME {
            return Ok(());
        }
        let bytes = std::fs::read(&path).map_err(|e| trf("读不了 {}：{}", &[&path.display(), &e]))?;
        put_entry(w, &name, &bytes)?;
        out.files += 1;
        out.bytes += bytes.len() as u64;
    }
    Ok(())
}

/// 把这一版的数据打包写进 file。调用前先让写盘线程把排队的都写完（Store::flush）
pub(crate) fn pack(file: File) -> Result<Packed, String> {
    pack_roots(file, app_roots())
}

fn pack_roots(file: File, (config, data): (Option<PathBuf>, Option<PathBuf>)) -> Result<Packed, String> {
    let data = data.ok_or(tr("这台设备上没有数据目录"))?;
    let mut w = BufWriter::new(file);
    w.write_all(MAGIC).map_err(io)?;
    let manifest = json!({
        "app": "silky",
        "version": 1,
        "keys_omitted": true,
        "created": now_ms(),
        "config": config.as_ref().and_then(|p| p.to_str()),
        "data": data.to_str(),
    });
    put_entry(&mut w, "manifest.json", manifest.to_string().as_bytes())?;
    let mut out = Packed { files: 0, bytes: 0 };
    if let Some(c) = &config {
        let path = c.join("settings.json");
        let mut settings: Value = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| tr("备份文件已损坏"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                serde_json::to_value(Settings::default()).map_err(|_| tr("备份文件已损坏"))?
            }
            Err(e) => return Err(io(e)),
        };
        strip_keys(&mut settings);
        let bytes = serde_json::to_vec_pretty(&settings).map_err(|_| tr("备份文件已损坏"))?;
        put_entry(&mut w, "config/settings.json", &bytes)?;
        out.files += 1;
        out.bytes += bytes.len() as u64;
    }
    for item in DATA_ITEMS {
        put_tree(&mut w, &data, Path::new(item), "data", &mut out)?;
    }
    w.write_all(&0u16.to_le_bytes()).map_err(io)?;
    w.into_inner().map_err(|e| io(e.into_error()))?.sync_all().map_err(io)?;
    Ok(out)
}

/// API 密钥不写入备份；MCP 命令及地址等自由文本可能包含其他凭据。
fn strip_keys(settings: &mut Value) {
    for path in [
        "/api_key",
        "/search/key",
        "/tts/key",
        "/media_gen/image/key",
        "/media_gen/video/key",
        "/media/image/key",
        "/media/video/key",
        "/media/audio/key",
    ] {
        if let Some(value) = settings.pointer_mut(path) {
            *value = Value::String(String::new());
        }
    }
    if let Some(profiles) = settings.get_mut("api_profiles").and_then(Value::as_array_mut) {
        for profile in profiles {
            if let Some(key) = profile.get_mut("key") {
                *key = Value::String(String::new());
            }
        }
    }
}

fn preserve_keys(incoming: &mut Value, current: &Value) {
    // 只有服务地址仍相同时才沿用密钥，避免把旧密钥发送给另一个服务。
    let paths: &[(&str, &[&str])] = &[
        ("/api_key", &["/api_url"]),
        ("/search/key", &["/search/provider", "/search/endpoint"]),
        ("/tts/key", &["/tts/url"]),
        ("/media_gen/image/key", &["/media_gen/image/url"]),
        ("/media_gen/video/key", &["/media_gen/video/url"]),
        ("/media/image/key", &["/media/image/url"]),
        ("/media/video/key", &["/media/video/url"]),
        ("/media/audio/key", &["/media/audio/url"]),
    ];
    for (path, identity) in paths {
        if identity.iter().all(|field| incoming.pointer(field) == current.pointer(field)) {
            if let (Some(target), Some(value)) = (incoming.pointer_mut(path), current.pointer(path)) {
                *target = value.clone();
            }
        }
    }
    if let (Some(targets), Some(profiles)) =
        (incoming.get_mut("api_profiles").and_then(Value::as_array_mut), current.get("api_profiles").and_then(Value::as_array))
    {
        for target in targets {
            if let Some(profile) =
                profiles.iter().find(|profile| profile.get("id") == target.get("id") && profile.get("url") == target.get("url"))
            {
                if let (Some(key), Some(value)) = (target.get_mut("key"), profile.get("key")) {
                    *key = value.clone();
                }
            }
        }
    }
}

fn read_u64(r: &mut impl Read) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|_| tr("备份文件不完整"))?;
    Ok(u64::from_le_bytes(b))
}

/// 名字里只许有普通的一段一段：不能跳出解压目录
fn safe_rel(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    p.components().all(|c| matches!(c, Component::Normal(_))).then(|| p.to_path_buf())
}

/// 读整个备份，解到 into 下（config/…、data/…），返回 manifest
fn unpack(src: &Path, into: &Path) -> Result<Value, String> {
    let mut r = BufReader::new(File::open(src).map_err(|e| trf("打不开备份文件：{}", &[&e]))?);
    let mut magic = [0u8; 9];
    if r.read_exact(&mut magic).is_err() || &magic != MAGIC {
        return Err(tr("这不是 Silky 的备份文件").into());
    }
    let mut manifest = None;
    loop {
        let mut nl = [0u8; 2];
        r.read_exact(&mut nl).map_err(|_| tr("备份文件不完整"))?;
        let nl = u16::from_le_bytes(nl) as usize;
        if nl == 0 {
            break;
        }
        let mut name = vec![0u8; nl];
        r.read_exact(&mut name).map_err(|_| tr("备份文件不完整"))?;
        let name = String::from_utf8(name).map_err(|_| tr("备份文件已损坏"))?;
        let size = read_u64(&mut r)?;
        let mut method = [0u8; 1];
        r.read_exact(&mut method).map_err(|_| tr("备份文件不完整"))?;
        let stored = read_u64(&mut r)?;
        if size > MAX_FILE || stored > MAX_FILE {
            return Err(tr("备份文件已损坏").into());
        }
        let mut data = Vec::new();
        (&mut r).take(stored).read_to_end(&mut data).map_err(io)?;
        if data.len() as u64 != stored {
            return Err(tr("备份文件不完整").into());
        }
        let raw = match method[0] {
            0 => data,
            1 => miniz_oxide::inflate::decompress_to_vec_with_limit(&data, size as usize).map_err(|_| tr("备份文件已损坏"))?,
            _ => return Err(tr("备份文件已损坏").into()),
        };
        if raw.len() as u64 != size {
            return Err(tr("备份文件已损坏").into());
        }
        if name == "manifest.json" {
            manifest = serde_json::from_slice::<Value>(&raw).ok();
            continue;
        }
        let rel = safe_rel(&name).filter(|p| p.starts_with("config") || p.starts_with("data")).ok_or(tr("备份文件已损坏"))?;
        let to = into.join(rel);
        if let Some(parent) = to.parent() {
            create_private_dir(parent).map_err(io)?;
        }
        std::fs::write(&to, &raw).map_err(io)?;
    }
    let m = manifest.filter(|m| m["app"] == "silky").ok_or(tr("这不是 Silky 的备份文件"))?;
    Ok(m)
}

/// 根据备份内实际包含的文件改写路径，源设备的目录不必存在。
fn rewrite_paths(value: &mut Value, mappings: &[(PathBuf, PathBuf, PathBuf)]) {
    match value {
        Value::String(text) => {
            let path = Path::new(text.as_str());
            for (old, target, staged) in mappings {
                if let Ok(relative) = path.strip_prefix(old) {
                    if staged.join(relative).exists() {
                        if let Some(new_path) = target.join(relative).to_str() {
                            *text = new_path.to_owned();
                        }
                        break;
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_paths(item, mappings);
            }
        }
        Value::Object(items) => {
            for item in items.values_mut() {
                rewrite_paths(item, mappings);
            }
        }
        _ => {}
    }
}

/// 还原的结果：多少个对话
pub(crate) struct Restored {
    pub(crate) conversations: usize,
}

/// 用 src 这个备份换掉现在的数据。调用前先让写盘线程写完；之后要让 Store 重新读一遍（Store::read_all）
pub(crate) fn restore(src: &Path) -> Result<Restored, String> {
    restore_roots(src, app_roots())
}

fn restore_roots(src: &Path, roots: (Option<PathBuf>, Option<PathBuf>)) -> Result<Restored, String> {
    restore_with_hook(src, roots, |_| Ok(()))
}

fn restore_with_hook(src: &Path, (config, data): (Option<PathBuf>, Option<PathBuf>),
    mut after_move: impl FnMut(usize) -> Result<(), String>,
) -> Result<Restored, String> {
    let data = data.ok_or(tr("这台设备上没有数据目录"))?;
    let config = config.unwrap_or_else(|| data.clone());
    let config_rollback = config.join(".restore-config-rollback");
    let data_rollback = data.join(".restore-data-rollback");
    if config_rollback.exists() || data_rollback.exists() {
        return Err(tr("上次还原未完成，请先检查还原备份目录").into());
    }
    let tmp = data.join(RESTORE_TMP);
    if tmp.join("previous-restore").exists() {
        return Err(tr("上次还原未完成，请先检查还原备份目录").into());
    }
    let _ = std::fs::remove_dir_all(&tmp);
    create_private_dir(&tmp).map_err(io)?;
    let manifest = match unpack(src, &tmp) {
        Ok(m) => m,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };
    let (new_config, new_data) = (tmp.join("config"), tmp.join("data"));
    if !new_config.join("settings.json").is_file() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(tr("备份里没有设置文件").into());
    }
    let settings_path = new_config.join("settings.json");
    let settings_bytes = std::fs::read(&settings_path).map_err(io)?;
    let mut incoming: Value = serde_json::from_slice(&settings_bytes).map_err(|_| tr("备份文件已损坏"))?;
    if manifest["keys_omitted"] == true {
        if let Ok(bytes) = std::fs::read(config.join("settings.json")) {
            if let Ok(current) = serde_json::from_slice::<Value>(&bytes) {
                preserve_keys(&mut incoming, &current);
            }
        }
    }
    let mut mappings = Vec::new();
    if let Some(old) = manifest["data"].as_str() {
        mappings.push((PathBuf::from(old), data.clone(), new_data.clone()));
    }
    if let Some(old) = manifest["config"].as_str() {
        mappings.push((PathBuf::from(old), config.clone(), new_config.clone()));
    }
    rewrite_paths(&mut incoming, &mappings);
    serde_json::from_value::<Settings>(incoming.clone()).map_err(|_| tr("备份文件已损坏"))?;
    std::fs::write(&settings_path, serde_json::to_vec_pretty(&incoming).map_err(|_| tr("备份文件已损坏"))?).map_err(io)?;
    let mut conversations = 0;
    let dir = new_data.join("conversations");
    if dir.exists() {
        for entry in std::fs::read_dir(&dir).map_err(io)? {
            let path = entry.map_err(io)?.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let mut value: Value = serde_json::from_slice(&std::fs::read(&path).map_err(io)?).map_err(|_| tr("备份文件已损坏"))?;
            rewrite_paths(&mut value, &mappings);
            serde_json::from_value::<Conversation>(value.clone()).map_err(|_| tr("备份文件已损坏"))?;
            std::fs::write(&path, serde_json::to_vec(&value).map_err(|_| tr("备份文件已损坏"))?).map_err(io)?;
            conversations += 1;
        }
    }

    // 配置与数据可能位于不同文件系统，备份各自保存在同一文件系统上。
    create_private_dir(&config_rollback).map_err(io)?;
    if let Err(error) = create_private_dir(&data_rollback.join("data")) {
        let _ = std::fs::remove_dir_all(&config_rollback);
        return Err(io(error));
    }
    let aside = data.join(BEFORE_RESTORE);
    let previous = tmp.join("previous-restore");
    let mut moved: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    let result = (|| -> Result<(), String> {
        for (root, incoming, rollback, items) in
            [(&config, &new_config, &config_rollback, CONFIG_ITEMS), (&data, &new_data, &data_rollback.join("data"), DATA_ITEMS)]
        {
            for item in items {
                let current = root.join(item);
                let saved = rollback.join(item);
                let had_old = std::fs::symlink_metadata(&current).is_ok();
                if had_old {
                    std::fs::rename(&current, &saved).map_err(io)?;
                }
                moved.push((current.clone(), saved, had_old));
                let replacement = incoming.join(item);
                if replacement.exists() {
                    if incoming == &new_config {
                        // 临时解包目录可能和配置目录不在同一文件系统。
                        write_atomic(&current, &std::fs::read(&replacement).map_err(io)?).map_err(io)?;
                    } else {
                        std::fs::rename(&replacement, &current).map_err(io)?;
                    }
                }
                after_move(moved.len())?;
            }
        }
        // 在提交前准备完整的上一次数据副本。
        create_private_dir(&data_rollback.join("config")).map_err(io)?;
        if config_rollback.join("settings.json").exists() {
            std::fs::copy(config_rollback.join("settings.json"), data_rollback.join("config/settings.json")).map_err(io)?;
        }
        let had_previous = aside.exists();
        if had_previous {
            std::fs::rename(&aside, &previous).map_err(io)?;
        }
        if let Err(error) = std::fs::rename(&data_rollback, &aside) {
            let error = io(error);
            if had_previous {
                std::fs::rename(&previous, &aside).map_err(|e| format!("{error}; previous backup: {} ({e})", previous.display()))?;
            }
            return Err(error);
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback_error = None;
        for (current, saved, had_old) in moved.iter().rev() {
            let remove = if current.is_dir() { std::fs::remove_dir_all(current) } else { std::fs::remove_file(current) };
            if let Err(e) = remove {
                if e.kind() != std::io::ErrorKind::NotFound {
                    rollback_error = Some(e);
                    continue;
                }
            }
            if *had_old {
                if let Err(e) = std::fs::rename(saved, current) {
                    rollback_error = Some(e);
                }
            }
        }
        if let Some(e) = rollback_error {
            return Err(format!(
                "{error}; rollback failed: {e}; saved data: {} and {}",
                config_rollback.display(),
                data_rollback.display()
            ));
        }
        let _ = std::fs::remove_dir_all(&config_rollback);
    let _ = std::fs::remove_dir_all(&data_rollback);
        if !previous.exists() {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        return Err(error);
    }
    let _ = std::fs::remove_dir_all(&config_rollback);
    let _ = std::fs::remove_dir_all(&tmp);
    let book = std::fs::read(data.join("usage.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    super::usage::replace(book);
    Ok(Restored { conversations })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_then_restore_elsewhere_moves_paths_and_keeps_the_old_copy() {
        let base = std::env::temp_dir().join(format!("silky-backup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (c1, d1, c2, d2) = (base.join("c1"), base.join("d1"), base.join("c2"), base.join("d2"));
        for d in [&c1, &d1.join("conversations"), &d1.join("avatars"), &d1.join("models"), &c2, &d2.join("conversations")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let avatar = d1.join("avatars/me.png");
        std::fs::write(&avatar, b"png").unwrap();
        let settings = json!({ "profile": { "avatar": avatar.to_str().unwrap() }, "model": "m".repeat(400), "api_key": "source-secret", "tts": { "key": "speech-secret" } });
        std::fs::write(c1.join("settings.json"), settings.to_string()).unwrap();
        std::fs::write(d1.join("conversations/5.json"), r#"{"id":5,"title":"t","created":0,"updated":0,"messages":[]}"#).unwrap();
        std::fs::write(d1.join("models/big.bin"), b"skip me").unwrap();
        std::fs::write(d2.join("conversations/9.json"), b"old").unwrap();

        let file = base.join("b.silkybak");
        let packed = pack_roots(File::create(&file).unwrap(), (Some(c1.clone()), Some(d1.clone()))).unwrap();
        assert_eq!(packed.files, 3, "设置、对话、头像；模型不打包");
        let unpacked = base.join("inspect");
        unpack(&file, &unpacked).unwrap();
        let exported: Value = serde_json::from_slice(&std::fs::read(unpacked.join("config/settings.json")).unwrap()).unwrap();
        assert_eq!(exported["api_key"], "");
        assert_eq!(exported["tts"]["key"], "");
        std::fs::write(c2.join("settings.json"), br#"{"api_key":"local-secret"}"#).unwrap();
        std::fs::create_dir_all(d2.join("before-restore")).unwrap();
        std::fs::write(d2.join("before-restore/previous"), b"previous").unwrap();
        std::fs::remove_dir_all(&d1).unwrap();
        for fail_at in 1..=CONFIG_ITEMS.len() + DATA_ITEMS.len() {
            let failure = restore_with_hook(&file, (Some(c2.clone()), Some(d2.clone())), |step| {
                if step == fail_at {
                    Err("injected failure".to_owned())
                } else {
                    Ok(())
                }
            });
        assert!(failure.is_err(), "failure at step {fail_at}");
            assert_eq!(std::fs::read(c2.join("settings.json")).unwrap(), br#"{"api_key":"local-secret"}"#);
        assert_eq!(std::fs::read(d2.join("conversations/9.json")).unwrap(), b"old");
            assert_eq!(std::fs::read(d2.join("before-restore/previous")).unwrap(), b"previous");
        }
        let r = restore_roots(&file, (Some(c2.clone()), Some(d2.clone()))).unwrap();
        assert_eq!(r.conversations, 1);
        assert!(d2.join("conversations/5.json").is_file() && !d2.join("conversations/9.json").exists());
        assert!(d2.join("before-restore/data/conversations/9.json").is_file(), "原来的留了底");
        let s: Value = serde_json::from_slice(&std::fs::read(c2.join("settings.json")).unwrap()).unwrap();
        assert_eq!(s["api_key"], "local-secret");
        assert_eq!(s["profile"]["avatar"], d2.join("avatars/me.png").to_str().unwrap(), "路径换到了新目录");
        assert!(!d2.join(RESTORE_TMP).exists());

        // 手机端配置与数据共用目录。
        let phone = base.join("phone");
        std::fs::create_dir_all(&phone).unwrap();
        assert_eq!(restore_roots(&file, (Some(phone.clone()), Some(phone.clone()))).unwrap().conversations, 1);
        assert!(phone.join("conversations/5.json").is_file());
        assert!(phone.join("settings.json").is_file());

        // 坏文件：现在的数据不动
        std::fs::write(&file, b"SILKYBAK\x01\x05\x00ab").unwrap();
        assert!(restore_roots(&file, (Some(c2.clone()), Some(d2.clone()))).is_err());
        assert!(d2.join("conversations/5.json").is_file());
        // 跳出目录的名字不认
        assert!(safe_rel("data/../../x").is_none() && safe_rel("/etc/x").is_none() && safe_rel("data/a/b").is_some());
        let _ = std::fs::remove_dir_all(&base);
    }
}
