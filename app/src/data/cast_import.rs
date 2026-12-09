//! 人物形象的导入：一张图片或一个 2D Rig 模型，复制进数据目录的 `vn/chars/<人物 id>/`，
//! 原文件之后被挪走、删掉也不受影响。
//! - 图片：与背景图同一套校验、缩小与重新编码（见 backdrop.rs），带透明的保留透明；
//! - 2D Rig（Live2D Cubism 3 及以后：model3.json + .moc3；Cubism 2 的 model.json + .moc 不支持）：选模型的文件夹、
//!   模型描述文件、模型目录里的 .moc3，或打包好的 .zip。
//!   手机的文件选择器把选中的文件各自复制出来，.moc3 旁边什么都没有：这时要么选文件夹，要么把 .moc3 和贴图（可以连 model3.json）
//!   一起选上，同一批里的文件按名字拼回一个模型（见 import_batch）。
//!   先完整读一遍校验（.moc3、贴图、动作、物理），再只复制模型描述文件引用到的文件，保持相对路径；
//!   失败时不留下半截目录。引用的文件经符号链接跑到模型文件夹外面的，整个模型都不收。
//!
//! 默认的状态名取文件名（fear.png → fear；…/smile/model3.json → smile；Mao.model3.json → Mao），之后可以在设置里改
//!
//! 眼下 2D Rig 只收 Live2D 的官方样例 Mao：让用户导入任意 Live2D 模型属于 Live2D 许可里的“拓展性应用”，
//! 正式发布前要 Live2D 批准，批下来之前只认固定的人物（详见 silky_rig 的 allow.rs）。程序里不带 Mao，用户自己取来再导入，
//! 读模型时按 .moc3 的哈希认；批下来后把 silky_rig::allow::OPEN 改成 true，任意模型就都能导入

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::DynamicImage;
use silky_rig::Model;

use crate::data::store::FormKind;
use crate::i18n::{t, tr, trf};
use crate::media::backdrop;

/// .zip 的大小上限与解压后的总量上限
const MAX_ZIP_BYTES: u64 = 256 << 20;
const MAX_UNPACKED: u64 = 512 << 20;
/// 单个文件解压后的上限
const MAX_ENTRY: u64 = 128 << 20;

pub(crate) struct ImportedForm {
    pub(crate) kind: FormKind,
    /// 复制进数据目录后的路径（图片文件或模型描述文件）
    pub(crate) path: PathBuf,
    /// 默认的状态名
    pub(crate) state: String,
    /// 已经读好的内容，随后直接用于显示
    pub(crate) image: Option<Arc<DynamicImage>>,
    pub(crate) model: Option<Arc<Model>>,
}

fn ext_of(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

/// 默认状态名：图片取文件名；model3.json 取所在文件夹的名字，xxx.model3.json 取 xxx
fn state_name(p: &Path) -> String {
    let file = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let lower = file.to_ascii_lowercase();
    let suffix = [".model3.json"].into_iter().find(|s| lower.ends_with(s) && lower.len() > s.len());
    let stem = if ["model3.json", "index.json"].contains(&lower.as_str()) {
        p.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()).unwrap_or("默认")
    } else if let Some(sfx) = suffix {
        &file[..file.len() - sfx.len()]
    } else {
        p.file_stem().and_then(|n| n.to_str()).unwrap_or("默认")
    };
    let s: String = crate::util::sanitize_text(stem, true).trim().chars().take(24).collect();
    if s.is_empty() { "默认".into() } else { s }
}

/// 导入一个文件，存进 dir（人物的目录）。stamp 让每次导入的文件名都不同
pub(crate) fn import(src: &Path, dir: &Path, stamp: u64) -> Result<ImportedForm, String> {
    match ext_of(src).as_str() {
        "json" => import_rig_dir(src, dir, stamp),
        "moc" => Err(tr(RIG_CUBISM2).into()),
        "moc3" => {
            let json = find_manifest_for(src)?;
            import_rig_dir(&json, dir, stamp)
        }
        "zip" => import_rig_zip(src, dir, stamp),
        _ => {
            let imp = backdrop::import_as(src, dir, &format!("img-{stamp}"))?;
            Ok(ImportedForm { kind: FormKind::Image, path: imp.path, state: state_name(src), image: Some(imp.image), model: None })
        }
    }
}

/// silky_rig 读到不在名单里的模型时的错误（allow::NOT_ALLOWED，同一句原文），在这里翻译
const RIG_NOT_ALLOWED: &str = t("Live2D 形象暂时只能用官方样例 Mao：Live2D 批准拓展性应用的许可之前，不能导入其他模型");

/// Cubism 2 的模型（silky_rig::CUBISM2，同一句原文）
const RIG_CUBISM2: &str = t("只支持 Cubism 3 及以后的 Live2D 模型（model3.json + .moc3），不支持 Cubism 2 的 model.json + .moc");

/// 读模型的错误：silky_rig 里固定的几句换成当前语言
pub(crate) fn rig_error(e: String) -> String {
    if e == silky_rig::allow::NOT_ALLOWED {
        tr(RIG_NOT_ALLOWED).into()
    } else if e == silky_rig::CUBISM2 {
        tr(RIG_CUBISM2).into()
    } else {
        e
    }
}

/// 选的是文件夹时最多往下找几层、看多少个文件
const MAX_DEPTH: usize = 6;
const MAX_WALK: usize = 20_000;

/// 一批里的一件事
enum Job {
    /// 一个文件或一个模型描述文件
    One(PathBuf),
    /// .moc3 与同一批里的其他文件拼成的模型：模型描述文件（没选就按贴图现写一份）、其余文件
    Loose { moc: PathBuf, manifest: Option<PathBuf>, files: Vec<PathBuf> },
    Fail(String, String),
}

fn file_name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 文件名是否相同：不分大小写；手机上复制出来的文件名里，字母数字以外的字符换成了下划线（SilkyActivity.safeName）
fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.chars().map(|c| if c.is_alphanumeric() || ".-_".contains(c) { c.to_ascii_lowercase() } else { '_' }).collect::<String>()
    };
    norm(a) == norm(b)
}

fn moc_name(manifest: &Path) -> Option<String> {
    let v = silky_rig::read_manifest(manifest).ok()?;
    let m = silky_rig::manifest_moc(&v)?.replace('\\', "/");
    Some(m.rsplit('/').next()?.to_owned())
}

/// .moc3（.moc 是 Cubism 2 的，不认）
fn is_moc(p: &Path) -> bool {
    ext_of(p) == "moc3"
}

/// 文件夹里所有的模型描述文件（model3.json），浅的在前。一个文件夹里常常是同一个人的几套表情，各算一个形象
fn manifests_in(root: &Path) -> Vec<PathBuf> {
    let (mut found, mut level, mut seen) = (Vec::new(), vec![root.to_path_buf()], 0usize);
    for _ in 0..MAX_DEPTH {
        let mut next = Vec::new();
        for dir in &level {
            let Ok(rd) = std::fs::read_dir(dir) else { continue;
            };
            for e in rd.flatten() {
                seen += 1;
                if seen > MAX_WALK {
                    return found;
                }
                let p = e.path();
                // 符号链接不跟：别人打包好的模型不能借此把文件夹外面的东西带进来
                let Ok(meta) = std::fs::symlink_metadata(&p) else { continue;
                };
                if meta.is_dir() {
                    next.push(p);
                } else if meta.is_file() && ext_of(&p) == "json" && moc_name(&p).is_some_and(|m| is_moc(Path::new(&m))) {
                    found.push(p);
                }
            }
        }
        level = next;
    }
    found.sort_by_key(|p| (p.components().count(), p.clone()));
    found
}

/// 导入选中的一批：文件夹换成里面的模型，.moc3 与同一批的贴图拼成一个模型，其余各算一个形象。
/// 返回的错误带着文件名。stamp 往后各用一个
pub(crate) fn import_batch(paths: &[PathBuf], dir: &Path, stamp: u64) -> Vec<Result<ImportedForm, String>> {
    let jobs = plan(paths);
    jobs.into_iter()
        .enumerate()
        .map(|(i, job)| {
            let stamp = stamp + i as u64;
            match job {
                Job::One(p) => import(&p, dir, stamp).map_err(|e| format!("{}：{e}", file_name_of(&p))),
                Job::Loose { moc, manifest, files } => {
                    import_loose(&moc, manifest.as_deref(), &files, dir, stamp).map_err(|e| format!("{}：{e}", file_name_of(&moc)))
                }
                Job::Fail(name, e) => Err(format!("{name}：{e}")),
            }
        })
        .collect()
}

fn plan(paths: &[PathBuf]) -> Vec<Job> {
    let mut jobs = Vec::new();
    let mut files = Vec::new();
    for p in paths {
        if p.is_dir() {
            let found = manifests_in(p);
            if found.is_empty() {
                jobs.push(Job::Fail(file_name_of(p), tr("这个文件夹里没有找到 2D 模型（model3.json）").into()));
            }
            jobs.extend(found.into_iter().map(Job::One));
        } else {
            files.push(p.clone());
        }
    }
    // .moc3 旁边有模型描述文件的照常走目录；没有的才看同一批里有什么
    let (mocs, mut rest): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|p| is_moc(p));
    for moc in mocs {
        if find_manifest_for(&moc).is_ok() {
            jobs.push(Job::One(moc));
            continue;
        }
        let name = file_name_of(&moc);
        let manifest = rest.iter().position(|p| ext_of(p) == "json" && moc_name(p).is_some_and(|m| same_name(&m, &name))).map(|i| rest.remove(i));
        let wanted = |p: &Path| {
            manifest.as_deref().and_then(|m| silky_rig::read_manifest(m).ok()).and_then(|v| silky_rig::referenced_files(&v).ok()).is_some_and(|fs| fs.iter().any(|f| same_name(&file_name_of(f), &file_name_of(p))))
        };
        let (mine, others): (Vec<PathBuf>, Vec<PathBuf>) = rest.into_iter().partition(|p| if manifest.is_some() { wanted(p) } else { is_image(p) });
        rest = others;
        if mine.iter().any(|p| is_image(p)) {
            jobs.push(Job::Loose { moc, manifest, files: mine });
        } else {
            // 只有 .moc3：报它的错
            jobs.push(Job::One(moc));
            rest.extend(mine);
        }
    }
    jobs.extend(rest.into_iter().map(Job::One));
    jobs
}

fn is_image(p: &Path) -> bool {
    matches!(ext_of(p).as_str(), "png" | "jpg" | "jpeg" | "webp")
}

/// .moc3 与散着选上的文件：按模型描述文件写的相对路径摆好（没有就现写一份，贴图按文件名排序），之后与普通的模型目录一样导入
fn import_loose(moc: &Path, manifest: Option<&Path>, files: &[PathBuf], dir: &Path, stamp: u64) -> Result<ImportedForm, String> {
    let stage = dir.join(format!("loose-{stamp}"));
    let _guard = Cleanup(Some(stage.clone()));
    let put = |rel: &Path, from: &Path| -> Result<(), String> {
        let to = stage.join(rel);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).map_err(|e| trf("保存失败：{}", &[&e]))?;
        }
        std::fs::copy(from, &to).map(|_| ()).map_err(|e| trf("复制 {} 失败：{}", &[&(file_name_of(from)), &e]))
    };
    let json = stage.join(manifest.and_then(Path::file_name).unwrap_or("model3.json".as_ref()));
    match manifest {
        Some(m) => {
            let v = silky_rig::read_manifest(m)?;
            let rels = silky_rig::referenced_files(&v)?;
            for rel in &rels {
                let name = file_name_of(rel);
                if same_name(&name, &file_name_of(moc)) {
                    put(rel, moc)?;
                } else if let Some(f) = files.iter().find(|f| same_name(&file_name_of(f), &name)) {
                    put(rel, f)?;
                }
            }
            put(Path::new(json.file_name().unwrap_or_default()), m)?;
        }
        None => {
            let mut textures: Vec<&PathBuf> = files.iter().filter(|p| is_image(p)).collect();
            textures.sort_by_key(|p| file_name_of(p));
            let names: Vec<String> = textures.iter().enumerate().map(|(i, p)| format!("texture_{i:02}.{}", ext_of(p))).collect();
            for (p, name) in textures.iter().zip(&names) {
                put(Path::new(name), p)?;
            }
            put(Path::new("model.moc3"), moc)?;
            let v = serde_json::json!({ "Version": 3, "FileReferences": { "Moc": "model.moc3", "Textures": names } });
            std::fs::write(&json, v.to_string()).map_err(|e| trf("保存失败：{}", &[&e]))?;
        }
    }
    let form = import_rig_dir(&json, dir, stamp)?;
    // 状态名取选中的文件，不取中转目录
    Ok(ImportedForm { state: state_name(moc), ..form })
}

/// 选的是 .moc3：同目录里找引用它的模型描述文件
fn find_manifest_for(moc: &Path) -> Result<PathBuf, String> {
    let dir = moc.parent().ok_or(tr("找不到模型所在的文件夹"))?;
    let name = moc.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let rd = std::fs::read_dir(dir).map_err(|e| trf("无法读取模型所在的文件夹：{}", &[&e]))?;
    for e in rd.flatten() {
        let p = e.path();
        if ext_of(&p) != "json" {
            continue;
        }
        if let Ok(v) = silky_rig::read_manifest(&p) {
            let m = silky_rig::manifest_moc(&v).unwrap_or_default().replace('\\', "/");
            if m.rsplit('/').next() == Some(name) {
                return Ok(p);
            }
        }
    }
    Err(tr("没有在模型文件旁边找到 model3.json：请选模型所在的文件夹、打包的 .zip，或把 .moc3 和贴图一起选上").into())
}

/// 导入失败时删掉建了一半的目录
struct Cleanup(Option<PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(d) = self.0.take() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

fn import_rig_dir(json: &Path, dir: &Path, stamp: u64) -> Result<ImportedForm, String> {
    let manifest = silky_rig::read_manifest(json)?;
    let files = silky_rig::referenced_files(&manifest)?;
    let base = json.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // 路径本身是安全的相对路径，但文件夹里可以放符号链接：别人打包好的模型不能借此把这台机器上的文件读进来、复制进数据目录
    let root = std::fs::canonicalize(base).map_err(|e| trf("无法读取模型所在的文件夹：{}", &[&e]))?;
    for rel in &files {
        if std::fs::canonicalize(base.join(rel)).is_ok_and(|real| !real.starts_with(&root)) {
            return Err(trf("模型引用了文件夹外面的文件：{}", &[&rel.display()]));
        }
    }
    // 先在原位置完整读一遍：读不了的模型不复制。复制的正是这里读到的文件，读好的模型直接拿去显示，不必再读一遍
    let model = Model::load(json).map_err(rig_error)?;
    let dest = dir.join(format!("rig-{stamp}"));
    let mut guard = Cleanup(Some(dest.clone()));
    let mut total = 0u64;
    for rel in &files {
        let from = base.join(rel);
        // 缺失的动作、表情文件不影响使用（读模型时同样跳过）
        let Ok(meta) = std::fs::metadata(&from) else { continue;
        };
        if !meta.is_file() {
            continue;
        }
        total += meta.len();
        if total > MAX_UNPACKED {
            return Err(tr("模型文件太大").into());
        }
        let to = dest.join(rel);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).map_err(|e| trf("保存失败：{}", &[&e]))?;
        }
        std::fs::copy(&from, &to).map_err(|e| trf("复制 {} 失败：{}", &[&rel.display(), &e]))?;
    }
    let name = json.file_name().ok_or(tr("模型描述文件没有文件名"))?;
    let out = dest.join(name);
    std::fs::copy(json, &out).map_err(|e| trf("保存失败：{}", &[&e]))?;
    guard.0 = None;
    Ok(ImportedForm { kind: FormKind::Rig, path: out, state: state_name(json), image: None, model: Some(Arc::new(model)) })
}

fn import_rig_zip(src: &Path, dir: &Path, stamp: u64) -> Result<ImportedForm, String> {
    let bytes = silky_rig::read_limited(src, MAX_ZIP_BYTES, tr("压缩包"))?;
    let entries = zip::entries(&bytes)?;
    // 最浅的一个模型描述文件（model3.json）
    let skip = [".exp.json", ".exp3.json", ".motion3.json", ".physics3.json", ".pose3.json", ".cdi3.json", ".userdata3.json"];
    let mut candidates: Vec<&zip::Entry> = entries
        .iter()
        .filter(|e| {
            let n = e.name.to_ascii_lowercase();
            n.ends_with(".json") && !skip.iter().any(|s| n.ends_with(s))
        })
        .collect();
    candidates.sort_by_key(|e| (e.name.matches('/').count(), e.name.len()));
    let mut found = None;
    // 找模型描述文件时解压的总量也算在上限里：几万个高压缩比的小 json 每个都解一遍同样是压缩炸弹
    let mut left = MAX_UNPACKED;
    for e in candidates {
        if e.size > 4 << 20 {
            continue;
        }
        left = left.checked_sub(e.size).ok_or(tr("压缩包里的文件太大"))?;
        let Ok(data) = zip::extract(&bytes, e) else { continue;
        };
        let Ok(v) = silky_rig::parse_json(&data) else { continue;
        };
        if silky_rig::manifest_moc(&v).is_some() {
            found = Some((e, data));
            break;
        }
    }
    let (manifest_entry, manifest_bytes) = found.ok_or(tr("压缩包里没有找到 2D 模型（model3.json）"))?;
    let manifest = silky_rig::parse_json(&manifest_bytes).map_err(|e| trf("模型描述文件不是有效的 JSON：{}", &[&e]))?;
    let files = silky_rig::referenced_files(&manifest)?;
    let (prefix, json_name) = match manifest_entry.name.rsplit_once('/') {
        Some((d, n)) => (format!("{d}/"), n.to_owned()),
        None => (String::new(), manifest_entry.name.clone()),
    };
    let dest = dir.join(format!("rig-{stamp}"));
    let mut guard = Cleanup(Some(dest.clone()));
    let mut total = 0u64;
    let by_name: HashMap<&str, &zip::Entry> = entries.iter().map(|e| (e.name.as_str(), e)).collect();
    for rel in &files {
        // 压缩包里的名字总是用 `/`，rel 在 Windows 上是 `\\`
        let want = format!("{prefix}{}", rel.to_string_lossy().replace('\\', "/"));
        let Some(e) = by_name.get(want.as_str()) else { continue;
        };
        total += e.size;
        if total > MAX_UNPACKED {
            return Err(tr("模型文件太大").into());
        }
        let data = zip::extract(&bytes, e)?;
        let to = dest.join(rel);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).map_err(|e| trf("保存失败：{}", &[&e]))?;
        }
        std::fs::write(&to, data).map_err(|e| trf("保存失败：{}", &[&e]))?;
    }
    let json_name = crate::util::sanitize_text(&json_name, true).into_owned();
    let json_name = if json_name.is_empty() || json_name.contains(['/', '\\']) || json_name.starts_with('.') { "model3.json".to_owned() } else { json_name };
    let out = dest.join(&json_name);
    std::fs::create_dir_all(&dest).map_err(|e| trf("保存失败：{}", &[&e]))?;
    std::fs::write(&out, &manifest_bytes).map_err(|e| trf("保存失败：{}", &[&e]))?;
    let model = Model::load(&out).map_err(rig_error)?;
    guard.0 = None;
    // 状态名：压缩包里 model3.json 所在的文件夹，没有就用压缩包的名字
    let generic = json_name.eq_ignore_ascii_case("model3.json");
    let state = if generic && !prefix.is_empty() {
        state_name(Path::new(&format!("{prefix}{json_name}")))
    } else if generic {
        state_name(&src.with_extension(""))
    } else {
        state_name(Path::new(&json_name))
    };
    Ok(ImportedForm { kind: FormKind::Rig, path: out, state, image: None, model: Some(Arc::new(model)) })
}

/// 立绘分层用的深度图（view/settings/bg_light.rs 的 sprite_depth）：存在立绘旁边，删立绘时一并删掉
pub(crate) fn sprite_depth_cache(image: &Path) -> PathBuf {
    let mut name = image.as_os_str().to_owned();
    name.push(".cast-depth.png");
    PathBuf::from(name)
}

/// 删掉一个形象复制进来的文件：2D Rig 删整个模型目录，图片删文件。只删本程序在人物目录里建的
pub(crate) fn remove_form(path: &Path, chars: &Path, kind: FormKind) {
    if !path.starts_with(chars) || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return;
    }
    match kind {
        FormKind::Rig => {
            if let Some(d) = path.parent().filter(|d| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rig-") || n.starts_with("l2d-"))) {
                let _ = std::fs::remove_dir_all(d);
            }
        }
        FormKind::Image => {
            if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("img-")) {
                let _ = std::fs::remove_file(path);
                let _ = std::fs::remove_file(sprite_depth_cache(path));
            }
        }
    }
}

/// 最小的 zip 读取：中央目录 + 本地头，支持不压缩与 deflate；不支持加密、分卷与 zip64
mod zip {
    use super::*;

    pub(crate) struct Entry {
        pub(crate) name: String,
        method: u16,
        comp: u64,
        pub(crate) size: u64,
        offset: u64,
    }

    fn u16_at(b: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
    }

    fn u32_at(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }

    pub(crate) fn entries(b: &[u8]) -> Result<Vec<Entry>, String> {
        let bad = tr("不是有效的 zip 压缩包");
        // 目录结束记录在末尾（后面可能跟最多 64KB 的注释）
        let lo = b.len().saturating_sub(22 + 0xffff);
        let eocd = (lo..b.len().saturating_sub(21)).rev().find(|&i| u32_at(b, i) == Some(0x0605_4b50)).ok_or(bad)?;
        let count = u16_at(b, eocd + 10).ok_or(bad)? as usize;
        let mut at = u32_at(b, eocd + 16).ok_or(bad)? as usize;
        let mut out = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            if u32_at(b, at) != Some(0x0201_4b50) {
                return Err(bad.into());
            }
            let flags = u16_at(b, at + 8).ok_or(bad)?;
            let method = u16_at(b, at + 10).ok_or(bad)?;
            let comp = u32_at(b, at + 20).ok_or(bad)?;
            let size = u32_at(b, at + 24).ok_or(bad)?;
            let (n, x, c) = (u16_at(b, at + 28).ok_or(bad)? as usize, u16_at(b, at + 30).ok_or(bad)? as usize, u16_at(b, at + 32).ok_or(bad)? as usize);
            let offset = u32_at(b, at + 42).ok_or(bad)?;
            let name = b.get(at + 46..at + 46 + n).ok_or(bad)?;
            if comp == u32::MAX || size == u32::MAX || offset == u32::MAX {
                return Err(tr("不支持 zip64 格式的压缩包").into());
            }
            let name = String::from_utf8_lossy(name).replace('\\', "/");
            at += 46 + n + x + c;
            if flags & 1 != 0 || name.ends_with('/') {
                continue;
            }
            out.push(Entry { name, method, comp: comp.into(), size: size.into(), offset: offset.into() });
        }
        Ok(out)
    }

    #[cfg(test)]
    impl Entry {
        pub(crate) fn stored_for_test(comp: u64, size: u64) -> Self {
            Self { name: String::new(), method: 0, comp, size, offset: 0 }
        }
    }

    pub(crate) fn extract(b: &[u8], e: &Entry) -> Result<Vec<u8>, String> {
        let bad = tr("压缩包里的文件已损坏");
        if e.size > MAX_ENTRY {
            return Err(tr("压缩包里的文件太大").into());
        }
        let at = usize::try_from(e.offset).map_err(|_| bad)?;
        if u32_at(b, at) != Some(0x0403_4b50) {
            return Err(bad.into());
        }
        let (n, x) = (u16_at(b, at + 26).ok_or(bad)? as usize, u16_at(b, at + 28).ok_or(bad)? as usize);
        let start = at + 30 + n + x;
        let data = b.get(start..start + usize::try_from(e.comp).map_err(|_| bad)?).ok_or(bad)?;
        match e.method {
            // 不压缩的条目实际大小就是 comp：声明的 size 对不上时，单个文件与解压总量的上限都拦不住它
            0 if e.comp != e.size => Err(bad.into()),
            0 => Ok(data.to_vec()),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, e.size as usize).map_err(|_| bad.to_owned()),
            m => Err(trf("不支持这种压缩方式（{}）", &[&m])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 从文件导入用的模型：官方样例 Mao 的文件夹（scripts/fetch_live2d_samples.sh 取来，不随源码分发）；没取来、没有 Core 时跳过
    fn sample_rig() -> Option<PathBuf> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/live2d/Mao");
        (silky_rig::has_core() && dir.join("Mao.model3.json").exists()).then_some(dir)
    }

    /// 不压缩的条目声明的大小比实际小：拒绝，不让它绕过解压上限
    #[test]
    fn stored_entry_size_must_match() {
        let mut b = vec![0u8; 30];
        b[..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        b.extend_from_slice(&[7u8; 64]);
        let entry = |size| zip::Entry::stored_for_test(64, size);
        assert!(zip::extract(&b, &entry(1)).is_err());
        assert_eq!(zip::extract(&b, &entry(64)).unwrap().len(), 64);
    }

    /// 选的 .zip 其实是指向设备文件的符号链接（大小报告为 0，读起来没完）：报错，不把内存读满
    #[cfg(unix)]
    #[test]
    fn zip_that_is_not_a_regular_file_is_refused() {
        let root = std::env::temp_dir().join(format!("silky-cast-devzip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink("/dev/zero", root.join("m.zip")).unwrap();
        assert!(import(&root.join("m.zip"), &root, 1).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 手机的选择器：每个文件单独复制到一个目录里，.moc3 旁边什么都没有
    #[test]
    fn picked_like_a_phone_become_one_model() {
        let Some(root) = sample_rig() else { return;
        };
        let dir = std::env::temp_dir().join(format!("silky-cast-loose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pick = |i: usize, name: &str, from: &Path| {
            let p = dir.join("picked").join(i.to_string()).join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::copy(from, &p).unwrap();
            p
        };
        let into = dir.join("char");
        // 只有 .moc3：说清楚怎么办，不留下东西
        let moc = pick(0, "Mao.moc3", &root.join("Mao.moc3"));
        let r = import_batch(std::slice::from_ref(&moc), &into, 1);
        assert!(r[0].as_ref().err().is_some_and(|e| e.contains("文件夹")), "只选 .moc3 的提示");
        // .moc3 + 贴图：现写一份 model3.json；贴图不算单独的形象
        let tex = pick(1, "texture_00.png", &root.join("Mao.2048/texture_00.png"));
        let r = import_batch(&[moc.clone(), tex.clone()], &into, 2);
        assert_eq!(r.len(), 1, "拼成一个模型");
        let form = r.into_iter().next().unwrap().unwrap();
        assert_eq!((form.kind, form.state.as_str()), (FormKind::Rig, "Mao"));
        assert!(!into.join("loose-2").exists(), "中转目录不留下");
        // 再加 model3.json：贴图放回它写的路径
        let json = pick(2, "Mao.model3.json", &root.join("Mao.model3.json"));
        let r = import_batch(&[json, moc, tex], &into, 3);
        assert_eq!(r.len(), 1);
        let form = r.into_iter().next().unwrap().unwrap();
        assert!(form.path.parent().unwrap().join("Mao.2048/texture_00.png").exists());
        // 文件夹：里面的模型
        let r = import_batch(&[root.clone()], &into, 4);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].as_ref().map(|f| f.state.as_str()), Ok("Mao"));
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(import_batch(&[empty], &into, 5)[0].is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 写到哪里只由 model3.json 里的相对路径决定，跑出模型目录的一律拒绝（zip slip）
    #[test]
    fn manifest_paths_escaping_the_model_dir_are_refused() {
        let m = serde_json::json!({ "FileReferences": { "Moc": "m.moc3", "Textures": ["../../evil.png"] } });
        assert!(silky_rig::referenced_files(&m).is_err());
        let m = serde_json::json!({ "FileReferences": { "Moc": "/etc/passwd", "Textures": [] } });
        assert!(silky_rig::referenced_files(&m).is_err());
    }

    /// 文件夹里的符号链接指向外面：路径看着是安全的，也不能把外面的文件读进来、复制进数据目录
    #[cfg(unix)]
    #[test]
    fn symlinks_leaving_the_model_folder_are_refused() {
        let root = std::env::temp_dir().join(format!("silky-cast-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (model, data) = (root.join("model"), root.join("data"));
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(root.join("secret.json"), "secret").unwrap();
        std::os::unix::fs::symlink(root.join("secret.json"), model.join("a.motion3.json")).unwrap();
        std::fs::write(model.join("model3.json"), r#"{"FileReferences":{"Moc":"m.moc3","Textures":["t.png"],"Motions":{"Idle":[{"File":"a.motion3.json"}]}}}"#).unwrap();
        let e = import_rig_dir(&model.join("model3.json"), &data, 1).err().unwrap();
        assert!(e.contains("文件夹外面"), "{e}");
        assert!(!data.join("rig-1").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 名单收紧期间（silky_rig::allow::OPEN 为 false）：不是 Mao 的模型读到 .moc3 就不收，说明原因，不留下东西
    #[test]
    fn rigs_off_the_list_are_refused() {
        if silky_rig::allow::OPEN {
            return;
        }
        let root = std::env::temp_dir().join(format!("silky-cast-closed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (model, data) = (root.join("model"), root.join("data"));
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(model.join("m.moc3"), b"MOC3 not a listed model").unwrap();
        std::fs::write(model.join("model3.json"), r#"{"FileReferences":{"Moc":"m.moc3","Textures":["t.png"]}}"#).unwrap();
        let e = import(&model.join("model3.json"), &data, 1).err();
        assert_eq!(e.as_deref(), Some(tr(RIG_NOT_ALLOWED)));
        assert!(!data.join("rig-1").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_state_names_follow_file_names() {
        assert_eq!(state_name(Path::new("/a/fear.png")), "fear");
        assert_eq!(state_name(Path::new("/x/mao.model3.json")), "mao");
        assert_eq!(state_name(Path::new("/x/Mao/Mao.model3.json")), "Mao");
        assert_eq!(state_name(Path::new("/x/smile/model3.json")), "smile");
    }

    /// 一个 model3.json（默认是样例 Mao；SILKY_MOC3_MODEL 可以换一个，名单收紧期间只认 Mao）按文件夹、模型描述文件、.moc3、
    /// 散着选的 .moc3 + 贴图几种方式导入，复制进来的模型都读得出来
    #[test]
    fn moc3_models_import_every_way() {
        let Some(json) = std::env::var_os("SILKY_MOC3_MODEL").map(PathBuf::from).filter(|_| silky_rig::allow::OPEN).or_else(|| sample_rig().map(|d| d.join("Mao.model3.json"))) else { return;
        };
        let folder = json.parent().unwrap();
        let dir = std::env::temp_dir().join(format!("silky-cast-moc3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let into = dir.join("char");
        let v = silky_rig::read_manifest(&json).unwrap();
        let moc = folder.join(silky_rig::manifest_moc(&v).unwrap());
        let r = import_batch(&[folder.to_path_buf(), json.clone(), moc.clone()], &into, 1);
        assert_eq!(r.len(), 3);
        for f in &r {
            let f = f.as_ref().unwrap();
            assert_eq!(f.kind, FormKind::Rig);
            assert!(Model::load(&f.path).is_ok(), "复制进来的模型读得出来：{}", f.path.display());
        }
        let stem = json.file_name().unwrap().to_str().unwrap().trim_end_matches(".model3.json").to_owned();
        assert_eq!(r[1].as_ref().unwrap().state, stem);
        // 手机的选择器：.moc3 与贴图各自复制出来，现写一份 model3.json
        let tex = folder.join(v["FileReferences"]["Textures"][0].as_str().unwrap());
        let pick = |i: usize, from: &Path| {
            let p = dir.join("picked").join(i.to_string()).join(from.file_name().unwrap());
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::copy(from, &p).unwrap();
            p
        };
        let r = import_batch(&[pick(0, &moc), pick(1, &tex)], &into, 10);
        assert_eq!(r.len(), 1);
        let f = r[0].as_ref().unwrap();
        assert!(f.path.ends_with("model3.json") && Model::load(&f.path).is_ok());
        // SILKY_MOC3_ZIP：同一个模型打包成的 .zip
        if let Some(z) = std::env::var_os("SILKY_MOC3_ZIP") {
            let f = import(Path::new(&z), &into, 20).unwrap();
            assert!(Model::load(&f.path).is_ok());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sample_model_and_images_import_into_the_character_dir() {
        let Some(root) = sample_rig() else { return;
        };
        let json = root.join("Mao.model3.json");
        let dir = std::env::temp_dir().join(format!("silky-cast-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rig_form = import(&json, &dir, 1).unwrap();
        assert_eq!((rig_form.kind, rig_form.state.as_str()), (FormKind::Rig, "Mao"));
        assert!(rig_form.path.starts_with(dir.join("rig-1")) && rig_form.path.exists());
        assert!(dir.join("rig-1/Mao.2048/texture_00.png").exists() && dir.join("rig-1/motions/mtn_01.motion3.json").exists());
        // 手机上选文件夹、散着选：见 picked_like_a_phone_become_one_model
        // 选 .moc3 本身也能找到 model3.json
        let via_moc = import(&root.join("Mao.moc3"), &dir, 2).unwrap();
        assert_eq!(via_moc.kind, FormKind::Rig);
        let cast = dir.join("cast");
        std::fs::create_dir_all(cast.join("image")).unwrap();
        image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 100, 50, 128])).save(cast.join("image/love.png")).unwrap();
        let img = import(&cast.join("image/love.png"), &dir, 3).unwrap();
        assert_eq!((img.kind, img.state.as_str()), (FormKind::Image, "love"));
        assert!(img.image.unwrap().color().has_alpha(), "立绘保留透明");
        remove_form(&rig_form.path, &dir, FormKind::Rig);
        remove_form(&img.path, &dir, FormKind::Image);
        assert!(!dir.join("rig-1").exists() && !img.path.exists());
        assert!(import(&cast.join("missing.json"), &dir, 4).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_with_a_model_folder_imports() {
        let Some(root) = sample_rig() else { return;
        };
        // 手工打一个只存储（不压缩）的 zip，外加一个 deflate 压缩的条目
        fn crc32(bytes: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in bytes {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                }
            }
            !c
        }
        let mut files = Vec::new();
        for rel in ["Mao.model3.json", "Mao.moc3", "Mao.physics3.json", "Mao.2048/texture_00.png", "motions/mtn_01.motion3.json"] {
            files.push((format!("mao/{rel}"), std::fs::read(root.join(rel)).unwrap()));
        }
        let mut zip = Vec::new();
        let mut central = Vec::new();
        for (k, (name, data)) in files.iter().enumerate() {
            let deflate = k == 4;
            let body = if deflate { miniz_oxide::deflate::compress_to_vec(data, 6) } else { data.clone() };
            let off = zip.len() as u32;
            let mut h = Vec::new();
            h.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            h.extend_from_slice(&[20, 0, 0, 0]);
            h.extend_from_slice(&(if deflate { 8u16 } else { 0 }).to_le_bytes());
            h.extend_from_slice(&[0; 4]);
            h.extend_from_slice(&crc32(data).to_le_bytes());
            h.extend_from_slice(&(body.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&[0, 0]);
            zip.extend_from_slice(&h);
            zip.extend_from_slice(name.as_bytes());
            zip.extend_from_slice(&body);
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[20, 0]);
            central.extend_from_slice(&h[4..30]);
            // 注释长度、磁盘号、内部属性、外部属性
            central.extend_from_slice(&[0; 10]);
            central.extend_from_slice(&off.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_off = zip.len() as u32;
        zip.extend_from_slice(&central);
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&[0; 4]);
        zip.extend_from_slice(&(files.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(files.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(central.len() as u32).to_le_bytes());
        zip.extend_from_slice(&cd_off.to_le_bytes());
        zip.extend_from_slice(&[0, 0]);
        let dir = std::env::temp_dir().join(format!("silky-cast-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("mao.zip");
        std::fs::write(&src, &zip).unwrap();
        let imp = import(&src, &dir, 7).unwrap();
        assert_eq!((imp.kind, imp.state.as_str()), (FormKind::Rig, "Mao"));
        assert_eq!(std::fs::read(dir.join("rig-7/motions/mtn_01.motion3.json")).unwrap(), files[4].1, "deflate 条目解压正确");
        // 坏掉的压缩包报错，不留下目录
        std::fs::write(&src, &zip[..zip.len() / 2]).unwrap();
        assert!(import(&src, &dir, 8).is_err());
        assert!(!dir.join("rig-8").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
