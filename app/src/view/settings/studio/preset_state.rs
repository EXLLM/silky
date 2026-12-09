//! 工作台的预设页与技能页的动作：新建、删除、排序、开关，导入导出（文件格式见 data/preset_io.rs）。写的都是 Store，写完即存

use std::path::{Path, PathBuf};

use silky_flat::*;

use super::Studio;
use crate::data::outfile;
use crate::data::preset_io;
use crate::data::store::{ChatPreset, PresetEntry, Settings, Skill, Store};
use crate::i18n::{tr, trf};
use crate::view::World;

/// 对预设 preset 里的条目 entry 做 f
pub(super) fn with_entry(st: &mut Settings, preset: u64, entry: u64, f: impl FnOnce(&mut PresetEntry)) {
    if let Some(e) = st.presets.iter_mut().find(|p| p.id == preset).and_then(|p| p.entries.iter_mut().find(|e| e.id == entry)) {
        f(e);
    }
}

pub(super) fn with_skill(st: &mut Settings, id: u64, f: impl FnOnce(&mut Skill)) {
    if let Some(k) = st.skills.iter_mut().find(|k| k.id == id) {
        f(k);
    }
}

impl Studio {
    // —— 预设 ——

    /// 新建一套预设：SillyTavern 默认预设的条目
    pub(super) fn add_preset(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        let mut entries = preset_io::default_entries();
        for e in &mut entries {
            e.id = Self::next_id(store);
        }
        self.entry = entries.first().map_or(0, |e| e.id);
        Self::update(store, |s| {
            s.presets.push(ChatPreset { id, name: trf("预设 {}", &[&(s.presets.len() + 1)]), entries, ..ChatPreset::default() })
        });
        self.mark_born(id);
        self.preset = id;
        self.load_fields(store);
    }

    pub(super) fn delete_preset(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| {
            s.presets.retain(|p| p.id != id);
            if s.active_preset == id {
                s.active_preset = 0;
            }
        });
        if self.preset == id {
            self.preset = 0;
        }
        self.load_fields(store);
    }

    /// 用这套预设发送；已经在用的再按一次就不用了
    pub(super) fn use_preset(id: u64, store: &mut Store) {
        Self::update(store, |s| s.active_preset = if s.active_preset == id { 0 } else { id });
    }

    /// 在选中的条目后面加一个空条目
    pub(super) fn add_entry(&mut self, store: &mut Store) {
        let (preset, after) = (self.preset, self.entry);
        let id = Self::next_id(store);
        Self::update(store, |s| {
            let Some(p) = s.presets.iter_mut().find(|p| p.id == preset) else { return;
            };
            let at = p.entries.iter().position(|e| e.id == after).map_or(p.entries.len(), |i| i + 1);
            let e = PresetEntry { id, identifier: format!("silky-{id}"), name: tr("新条目").to_owned(), on: true, depth: 4, order: 100, ..PresetEntry::default() };
            p.entries.insert(at, e);
        });
        self.mark_born(id);
        self.entry = id;
        self.load_fields(store);
    }

    pub(super) fn delete_entry(&mut self, id: u64, store: &mut Store) {
        let preset = self.preset;
        Self::update(store, |s| {
            if let Some(p) = s.presets.iter_mut().find(|p| p.id == preset) {
                p.entries.retain(|e| e.id != id);
            }
        });
        if self.entry == id {
            self.entry = 0;
        }
        self.load_fields(store);
    }

    /// 选中的条目往前（up）或往后挪一位：发送的先后跟着变
    pub(super) fn move_entry(&mut self, up: bool, store: &mut Store) {
        let (preset, entry) = (self.preset, self.entry);
        Self::update(store, |s| {
            let Some(p) = s.presets.iter_mut().find(|p| p.id == preset) else { return;
            };
            let Some(i) = p.entries.iter().position(|e| e.id == entry) else { return;
            };
            let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&j| j < p.entries.len()) };
            if let Some(j) = j {
                p.entries.swap(i, j);
            }
        });
    }

    /// 选几个 SillyTavern 预设文件导入，各建一套新的
    pub(super) fn import_presets(&mut self, fx: &mut Fx<World>) {
        let picked = fx.pick(Pick::Files, tr("选择 SillyTavern 预设（JSON）"));
        let post = fx.post();
        self.preset_task = Some(fx.spawn(async move {
            let Ok(Some(paths)) = picked.await else { return;
            };
            if paths.is_empty() {
                return;
            }
            let res = post.bg(async move { paths.iter().map(|p| read_preset(p)).collect::<Vec<_>>() }).await;
            post.send(move |w: &mut World, _| {
                let (mut ok, mut errors) = (0usize, Vec::new());
                for r in res {
                    match r {
                        Ok(mut p) => {
                            p.id = Self::next_id(&mut w.store);
                            for e in &mut p.entries {
                                e.id = Self::next_id(&mut w.store);
                            }
                            w.studio.preset = p.id;
                            Self::update(&mut w.store, |s| s.presets.push(p));
                            ok += 1;
                        }
                        Err(e) => errors.push(e),
                    }
                }
                let t = &mut w.studio;
                t.entry = 0;
                t.load_fields(&w.store);
                let mut note = if ok > 0 { trf("导入了 {} 套预设", &[&ok]) } else { String::new() };
                if let Some(e) = errors.first() {
                    if !note.is_empty() {
                        note.push_str(tr("；"));
                    }
                    note.push_str(&crate::view::settings::services_panel::one_line(e));
                }
                t.preset_note = Some(note.into());
            });
        }));
    }

    /// 选中的预设写成 SillyTavern 认得的 JSON
    pub(super) fn export_preset(&mut self, store: &Store, fx: &mut Fx<World>) {
        let Some(p) = store.settings.presets.iter().find(|p| p.id == self.preset) else { return;
        };
        let name = format!("{}.json", outfile::safe_name(&p.name).unwrap_or_else(|| tr("预设").to_owned()));
        self.save(preset_io::export_preset(p), name, fx);
    }

    // —— 技能 ——

    pub(super) fn add_skill(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        Self::update(store, |s| s.skills.push(Skill { id, name: format!("skill-{}", s.skills.len() + 1), ..Skill::default() }));
        self.mark_born(id);
        self.skill = id;
        self.load_fields(store);
    }

    pub(super) fn delete_skill(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| s.skills.retain(|k| k.id != id));
        if self.skill == id {
            self.skill = 0;
        }
        self.load_fields(store);
    }

    /// 选几个 SKILL.md 导入，各建一项技能；文件所在的目录记下来（附带的脚本、参考文件在那里）
    pub(super) fn import_skills(&mut self, fx: &mut Fx<World>) {
        let picked = fx.pick(Pick::Files, tr("选择技能文件（SKILL.md）"));
        let post = fx.post();
        self.preset_task = Some(fx.spawn(async move {
            let Ok(Some(paths)) = picked.await else { return;
            };
            if paths.is_empty() {
                return;
            }
            let res = post.bg(async move { paths.iter().map(|p| read_skill(p)).collect::<Vec<_>>() }).await;
            post.send(move |w: &mut World, _| {
                let (mut ok, mut errors) = (0usize, Vec::new());
                for r in res {
                    match r {
                        Ok(mut k) => {
                            k.id = Self::next_id(&mut w.store);
                            w.studio.skill = k.id;
                            Self::update(&mut w.store, |s| s.skills.push(k));
                            ok += 1;
                        }
                        Err(e) => errors.push(e),
                    }
                }
                let t = &mut w.studio;
                t.load_fields(&w.store);
                let mut note = if ok > 0 { trf("导入了 {} 项技能", &[&ok]) } else { String::new() };
                if let Some(e) = errors.first() {
                    if !note.is_empty() {
                        note.push_str(tr("；"));
                    }
                    note.push_str(&crate::view::settings::services_panel::one_line(e));
                }
                t.preset_note = Some(note.into());
            });
        }));
    }

    pub(super) fn export_skill(&mut self, store: &Store, fx: &mut Fx<World>) {
        let Some(k) = store.settings.skills.iter().find(|k| k.id == self.skill) else { return;
        };
        let name = format!("{}-SKILL.md", outfile::safe_name(&k.name).unwrap_or_else(|| "skill".to_owned()));
        self.save(preset_io::export_skill(k), name, fx);
    }

    /// 写进输出目录（手机上交给系统的“下载”），不覆盖已有的
    fn save(&mut self, text: String, name: String, fx: &mut Fx<World>) {
        let post = fx.post();
        self.preset_task = Some(fx.spawn(async move {
            let note = outfile::save_and_export(&post, name, Ok(text.into_bytes())).await;
            post.send(move |w: &mut World, _| w.studio.preset_note = Some(note.into()));
        }));
    }
}

fn read_text(path: &Path, label: &'static str) -> Result<String, String> {
    let bytes = silky_rig::read_limited(path, preset_io::MAX_BYTES, label)?;
    String::from_utf8(bytes).map_err(|_| tr("读不了文件：不是 UTF-8 文字").to_owned())
}

fn read_preset(path: &PathBuf) -> Result<ChatPreset, String> {
    let text = read_text(path, tr("预设文件"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    preset_io::parse_preset(&text, &name)
}

fn read_skill(path: &PathBuf) -> Result<Skill, String> {
    let text = read_text(path, tr("技能文件"))?;
    let dir = path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    // SKILL.md 的名字一般是它所在的目录名
    let stem = match path.file_stem().map(|s| s.to_string_lossy().into_owned()) {
        Some(s) if !s.eq_ignore_ascii_case("skill") => s,
        _ => path.parent().and_then(Path::file_name).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    preset_io::parse_skill(&text, &dir, &stem)
}
