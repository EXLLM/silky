//! 设置抽屉里的“视觉小说”卡片：背景预览（默认纯黑）、导入图片 / 恢复纯黑、进入视觉小说页面（见 vn.rs），
//! 以及人物形象：可以添加多个人物，每个人物导入若干形象（静态立绘或动态形象），每个形象有一个状态名。
//! 形象多于一个的人物由 AI 按情绪选择显示哪个（见 stage.rs），只有一个的直接显示。
//! 导入走系统的文件选择框（Linux 上经 xdg-desktop-portal，Android 上是系统的文档选择器）；选中的文件在后台解码校验，再复制进数据目录
//! （背景见 backdrop.rs，人物形象见 cast_import.rs），换掉、删掉时一并删掉复制品。更改即时写入 Store

use std::collections::HashMap;
use std::path::PathBuf;

use silky_flat::*;
use silky_flat::{block, col, cover, row, ty, Edit, Skin, Type, Ui, ROUND};

use super::services_panel::one_line;
use super::settings_panel::SettingsPanel;
use crate::data::cast_import;
use crate::data::store::{chars_dir, now_ms, vn_dir, FormKind, Store, VnCharacter, VnFocus, VnForm};
use crate::i18n::{tr, trc, trf};
use crate::media::backdrop::{self, Imported};
use crate::theme::look;
use crate::view::widgets::{ink::*, kit::*};
use crate::view::vn::vn_cast::FormStatus;
use crate::view::vn::Source;
use crate::view::widgets::icons::Icon;
use crate::view::World;

/// 预览框的宽高比
const PREVIEW_ASPECT: f32 = 16.0 / 9.0;
/// 形象缩略图的大小
const TILE_W: f32 = 92.0;
const TILE_H: f32 = 118.0;
/// 人物数的上限、每个人物形象数的上限
const MAX_CHARS: usize = 12;
const MAX_FORMS: usize = 24;


pub(crate) struct VnUi {
    importing: bool,
    error: Option<Str>,
    /// 等文件选择框的结果、后台导入：分开存，前者完成时要启动后者
    _pick: Option<Task<()>>,
    _task: Option<Task<()>>,
    /// 人物名、状态名的输入框（按人物 / 形象 id）
    names: HashMap<u64, Edit>,
    states: HashMap<u64, Edit>,
    synced: Vec<VnCharacter>,
    /// 正在给哪个人物导入形象（一次一批）
    adding: Option<u64>,
    _add_pick: Option<Task<()>>,
    _add: Option<Task<()>>,
    /// 导入形象出错的人物与提示
    char_error: Option<(u64, Str)>,
    /// 正在删除的人物：卡片先收起，收完才真的删掉（见 remove_character）
    removing: HashMap<u64, Task<()>>,
    /// 形象出错的提示收起时还要接着画一会儿：收起前的那一句
    char_error_last: Option<(u64, Str)>,
}

impl VnUi {
    pub(crate) fn new() -> Self {
        Self {
            importing: false,
            error: None,
            _pick: None,
            _task: None,
            names: HashMap::new(),
            states: HashMap::new(),
            synced: Vec::new(),
            adding: None,
            _add_pick: None,
            _add: None,
            char_error: None,
            removing: HashMap::new(),
            char_error_last: None,
        }
    }
}

/// 删掉换下来的那张复制品（只删本程序导入时存下的，见 backdrop::owned）
pub(in crate::view) fn remove_replaced(old: String, fx: &mut Fx<World>) {
    let Some(dir) = vn_dir().filter(|_| !old.is_empty()) else { return;
    };
    let path = PathBuf::from(old);
    if backdrop::owned(&path, &dir) {
        fx.bg(async move {
            if crate::media::video::is_video(&path) {
                let _ = std::fs::remove_file(crate::media::video::poster_path(&path));
            }
            let _ = std::fs::remove_file(path);
        })
        .detach();
    }
}

impl SettingsPanel {
    /// 弹出系统的文件选择框，选中后导入
    fn import_background(w: &mut World, fx: &mut Fx<World>) {
        if w.settings.vn_ui.importing {
            return;
        }
        let picked = crate::view::pick_image(tr("导入"), fx);
        let ui = &mut w.settings.vn_ui;
        ui.importing = true;
        ui.error = None;
        let post = fx.post();
        ui._pick = Some(fx.spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                Err(e) => {
                    let msg = one_line(&trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]));
                    post.send(move |w: &mut World, _| {
                        let ui = &mut w.settings.vn_ui;
                        ui.importing = false;
                        ui.error = Some(msg);
                    });
                    return;
                }
                // 取消了选择
                _ => None,
            };
            post.send(move |w: &mut World, fx| match path {
                Some(path) => Self::import_file(w, path, fx),
                None => w.settings.vn_ui.importing = false,
            });
        }));
    }

    /// 在后台解码校验 path 并复制进数据目录，成功后换上
    fn import_file(w: &mut World, path: PathBuf, fx: &mut Fx<World>) {
        let ui = &mut w.settings.vn_ui;
        let Some(dir) = vn_dir() else {
            ui.importing = false;
            ui.error = Some(tr("这台设备上没有可写的数据目录，无法导入").into());
            return;
        };
        ui.importing = true;
        ui.error = None;
        let stamp = now_ms();
        let job = fx.bg(async move { backdrop::import_media(&path, &dir, &format!("bg-{stamp}")) });
        let post = fx.post();
        ui._task = Some(fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, fx| {
                w.settings.vn_ui.importing = false;
                match r {
                    Ok(imp) => Self::apply_background(w, imp, fx),
                    Err(e) => w.settings.vn_ui.error = Some(one_line(&e)),
                }
            });
        }));
    }

    fn apply_background(w: &mut World, imp: Imported, fx: &mut Fx<World>) {
        let path = imp.path.to_string_lossy().into_owned();
        let old = Self::set_background(path.clone(), &mut w.store);
        w.backdrop.set_decoded(path, imp.image, fx);
        remove_replaced(old, fx);
    }

    fn clear_background(w: &mut World, fx: &mut Fx<World>) {
        w.settings.vn_ui.error = None;
        let old = Self::set_background(String::new(), &mut w.store);
        w.backdrop.load("", fx);
        remove_replaced(old, fx);
    }

    /// 写进设置，返回换下来的路径
    fn set_background(path: String, store: &mut Store) -> String {
        let old = store.settings.vn.background.clone();
        store.update_settings(|st| st.vn.background = path);
        old
    }

    fn toggle_switch_motion(store: &mut Store) {
        store.update_settings(|st| st.vn.switch_motion = !st.vn.switch_motion);
    }

    fn set_focus(focus: VnFocus, store: &mut Store) {
        store.update_settings(|st| st.vn.focus = focus);
    }
}

/// 换下来的人物形象：删掉复制进数据目录的文件
fn remove_files(forms: Vec<VnForm>, whole_dir: Option<u64>, fx: &mut Fx<World>) {
    let Some(dir) = chars_dir() else { return };
    fx.bg(async move {
        for f in forms {
            cast_import::remove_form(&PathBuf::from(&f.path), &dir, f.kind);
        }
        if let Some(id) = whole_dir {
            let _ = std::fs::remove_dir_all(dir.join(id.to_string()));
        }
    })
    .detach();
}

/// 同一个人物里不重名的状态名：重名时加上序号
fn unique_state(c: &VnCharacter, base: &str) -> String {
    let taken = |s: &str| c.forms.iter().any(|f| f.state.trim().eq_ignore_ascii_case(s));
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|k| format!("{base} {k}")).find(|s| !taken(s)).unwrap_or_default()
}

impl SettingsPanel {
    /// 改人物表，随后输入框跟上
    fn update_characters(w: &mut World, fx: &mut Fx<World>, f: impl FnOnce(&mut Vec<VnCharacter>)) {
        w.store.update_settings(|st| f(&mut st.vn.characters));
        Self::sync_vn_fields(w, false, fx);
    }

    /// 人物名、状态名的输入框：设置里多出来的建上，没了的放掉；人物形象的读入也跟上
    pub(super) fn sync_vn_fields(w: &mut World, reload_cast: bool, fx: &mut Fx<World>) {
        let chars = &w.store.settings.vn.characters;
        let ui = &mut w.settings.vn_ui;
        if !reload_cast && ui.synced == *chars {
            return;
        }
        ui.synced = chars.to_vec();
        let chars = &ui.synced;
        for c in chars {
            ui.names.entry(c.id).or_insert_with(|| Edit::line(&c.name));
            for form in &c.forms {
                ui.states.entry(form.id).or_insert_with(|| Edit::line(&form.state));
            }
        }
        ui.names.retain(|id, _| chars.iter().any(|c| c.id == *id));
        ui.states.retain(|id, _| chars.iter().any(|c| c.forms.iter().any(|f| f.id == *id)));
        w.cast.sync(chars, fx);
    }

    fn rename_character(w: &mut World, id: u64, fx: &mut Fx<World>) {
        let Some(name) = w.settings.vn_ui.names.get(&id).map(|f| f.text.trim().to_owned()) else { return;
        };
        Self::update_characters(w, fx, |cs| {
            if let Some(c) = cs.iter_mut().find(|c| c.id == id) {
                c.name = name;
            }
        });
    }

    fn rename_form(w: &mut World, cid: u64, fid: u64, fx: &mut Fx<World>) {
        let Some(state) = w.settings.vn_ui.states.get(&fid).map(|f| f.text.trim().to_owned()) else { return;
        };
        Self::update_characters(w, fx, |cs| {
            if let Some(form) = cs.iter_mut().find(|c| c.id == cid).and_then(|c| c.forms.iter_mut().find(|f| f.id == fid)) {
                form.state = state;
            }
        });
    }

    fn add_character(w: &mut World, fx: &mut Fx<World>) {
        let chars = &w.store.settings.vn.characters;
        if chars.len() >= MAX_CHARS {
            return;
        }
        let id = now_ms().max(chars.iter().map(|c| c.id).max().unwrap_or(0) + 1);
        let name = trf("人物 {}", &[&(chars.len() + 1)]);
        Self::update_characters(w, fx, |cs| cs.push(VnCharacter { id, name, on_stage: true, forms: Vec::new() }));
    }

    /// 删除人物：卡片先平滑地收起（高度收到 0、内容随之淡出），收完再真的删掉，下面的卡片跟着挪上来
    fn remove_character(w: &mut World, id: u64, fx: &mut Fx<World>) {
        if w.settings.vn_ui.removing.contains_key(&id) {
            return;
        }
        let post = fx.post();
        let task = fx.spawn(async move {
            silky_flat::Timer::after(std::time::Duration::from_secs_f32(silky_flat::fx::GROW + 0.04)).await;
            post.send(move |w: &mut World, fx| {
                w.settings.vn_ui.removing.remove(&id);
                Self::drop_character(w, id, fx);
            });
        });
        w.settings.vn_ui.removing.insert(id, task);
    }

    fn drop_character(w: &mut World, id: u64, fx: &mut Fx<World>) {
        let Some(c) = w.store.settings.vn.characters.iter().find(|c| c.id == id).cloned() else { return;
        };
        let ui = &mut w.settings.vn_ui;
        if ui.adding == Some(id) {
            ui.adding = None;
            ui._add = None;
            ui._add_pick = None;
        }
        Self::update_characters(w, fx, |cs| cs.retain(|c| c.id != id));
        remove_files(c.forms, Some(id), fx);
    }

    fn toggle_on_stage(w: &mut World, id: u64, fx: &mut Fx<World>) {
        let mut toggled = None;
        Self::update_characters(w, fx, |cs| {
            if let Some(c) = cs.iter_mut().find(|c| c.id == id) {
                c.on_stage = !c.on_stage;
                toggled = Some((crate::ai::stage::display_name(c).to_owned(), c.on_stage));
            }
        });
        if let Some((name, on)) = toggled {
            fx.later(move |w, _| w.chat.note_stage(&name, on, &mut w.store));
        }
    }

    fn remove_form(w: &mut World, cid: u64, fid: u64, fx: &mut Fx<World>) {
        let mut gone = Vec::new();
        Self::update_characters(w, fx, |cs| {
            if let Some(c) = cs.iter_mut().find(|c| c.id == cid) {
                if let Some(i) = c.forms.iter().position(|f| f.id == fid) {
                    gone.push(c.forms.remove(i));
                }
            }
        });
        remove_files(gone, None, fx);
    }

    /// 设为默认形象（排到第一个：没有标记时显示它）
    fn make_default(w: &mut World, cid: u64, fid: u64, fx: &mut Fx<World>) {
        Self::update_characters(w, fx, |cs| {
            if let Some(c) = cs.iter_mut().find(|c| c.id == cid) {
                if let Some(i) = c.forms.iter().position(|f| f.id == fid) {
                    let f = c.forms.remove(i);
                    c.forms.insert(0, f);
                }
            }
        });
    }

    /// 弹出文件选择框，给人物导入形象（可多选：图片、model3.json、.moc3、.zip）
    fn pick_forms(w: &mut World, cid: u64, fx: &mut Fx<World>) {
        if w.settings.vn_ui.adding.is_some() {
            return;
        }
        // 什么类型都给选：.moc3 没有登记的类型，按类型过滤的话它在选择器里是灰的
        let picked = fx.pick(Pick::Files, tr("导入"));
        Self::await_forms(w, cid, picked, fx);
    }

    /// 选模型所在的文件夹：里面的动态角色模型各算一个形象。手机上这是导入散文件模型最省事的办法
    fn pick_form_folder(w: &mut World, cid: u64, fx: &mut Fx<World>) {
        if w.settings.vn_ui.adding.is_some() {
            return;
        }
        #[cfg(target_os = "android")]
        let picked = silky_flat::platform::android::pick_folder();
        #[cfg(not(target_os = "android"))]
        let picked = fx.pick(Pick::Folder, tr("导入"));
        Self::await_forms(w, cid, picked, fx);
    }

    fn await_forms(w: &mut World, cid: u64, picked: PathPick, fx: &mut Fx<World>) {
        let ui = &mut w.settings.vn_ui;
        ui.adding = Some(cid);
        ui.char_error = None;
        let post = fx.post();
        ui._add_pick = Some(fx.spawn(async move {
            let r = picked.await;
            post.send(move |w: &mut World, fx| match r {
                Ok(Some(paths)) if !paths.is_empty() => Self::import_forms(w, cid, paths, fx),
                Err(e) => {
                    let ui = &mut w.settings.vn_ui;
                    ui.adding = None;
                    ui.char_error = Some((cid, one_line(&trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]))));
                    ui.keep_char_error();
                }
                _ => w.settings.vn_ui.adding = None,
            });
        }));
    }

    /// 在后台逐个导入选中的文件，成功的加进人物的形象里
    fn import_forms(w: &mut World, cid: u64, paths: Vec<PathBuf>, fx: &mut Fx<World>) {
        let ui = &mut w.settings.vn_ui;
        let Some(dir) = chars_dir().map(|d| d.join(cid.to_string())) else {
            ui.adding = None;
            ui.char_error = Some((cid, tr("这台设备上没有可写的数据目录，无法导入").into()));
            ui.keep_char_error();
            return;
        };
        ui.adding = Some(cid);
        let stamp = now_ms();
        let job = fx.bg(async move {
            let results = cast_import::import_batch(&paths, &dir, stamp);
            // 手机上选文件夹是整个复制到缓存里的，模型可以有几百兆：导入完不留着等下一次选择
            if cfg!(target_os = "android") {
                paths.iter().filter(|p| p.is_dir()).for_each(|p| drop(std::fs::remove_dir_all(p)));
            }
            results
        });
        let post = fx.post();
        ui._add = Some(fx.spawn(async move {
            let results = job.await;
            post.send(move |w: &mut World, fx| {
                w.settings.vn_ui.adding = None;
                let mut errors = Vec::new();
                let mut added = Vec::new();
                for r in results {
                    match r {
                        Ok(imp) => added.push(imp),
                        Err(e) => errors.push(e),
                    }
                }
                let mut leftover = Vec::new();
                let mut new_ids = Vec::new();
                Self::update_characters(w, fx, |cs| {
                    let Some(c) = cs.iter_mut().find(|c| c.id == cid) else {
                        leftover = added.iter().map(|imp| VnForm { id: 0, state: String::new(), kind: imp.kind, path: imp.path.to_string_lossy().into_owned() }).collect();
                        return;
                    };
                    let mut next = now_ms().max(c.forms.iter().map(|f| f.id).max().unwrap_or(0) + 1);
                    for imp in &added {
                        if c.forms.len() >= MAX_FORMS {
                            leftover.push(VnForm { id: 0, state: String::new(), kind: imp.kind, path: imp.path.to_string_lossy().into_owned() });
                            continue;
                        }
                        let state = unique_state(c, &imp.state);
                        c.forms.push(VnForm { id: next, state, kind: imp.kind, path: imp.path.to_string_lossy().into_owned() });
                        new_ids.push(next);
                        next += 1;
                    }
                });
                // 已经读好的直接交给舞台与缩略图
                for (id, imp) in new_ids.iter().zip(&added) {
                    w.cast.insert_imported(*id, imp, fx);
                }
                if !leftover.is_empty() {
                    if new_ids.len() < added.len() && w.store.settings.vn.characters.iter().any(|c| c.id == cid) {
                        errors.push(trf("每个人物最多 {} 个形象", &[&MAX_FORMS]));
                    }
                    remove_files(leftover, None, fx);
                }
                let ui = &mut w.settings.vn_ui;
                ui.char_error = (!errors.is_empty()).then(|| (cid, one_line(&errors.join(tr("；")))));
                ui.keep_char_error();
            });
        }));
    }
}

impl VnUi {
    /// 出错的提示记一份：收起的途中还显示它
    fn keep_char_error(&mut self) {
        if self.char_error.is_some() {
            self.char_error_last.clone_from(&self.char_error);
        }
    }
}

// —— 界面 ——

/// 缩略图在格子里的大小：按形象的宽高比放进格子，贴着格子的底
pub(super) fn tile_place(aspect: f32) -> (f32, f32) {
    if aspect > TILE_W / TILE_H { (TILE_W, TILE_W / aspect) } else { (TILE_H * aspect, TILE_H) }
}

pub(super) fn vn_card(w: &World, ui: &mut Ui<World>, kit: &Kit, key: u64) {
    let p = &w.settings;
    let s = &w.store.settings.vn;
    let importing = p.vn_ui.importing;
    kit.page_card(ui, key, &PAGE_CARD, |ui| {
        ui.node(&SPREAD, 0, |ui| {
            kit.section(ui, Icon::Image, tr("视觉小说"));
            ui.node(&ENTER, 0, |ui| {
                ui.on_press(|_, fx| fx.later(|w, fx| w.open_vn_from_drawer(fx)));
                ui.text(&PLAIN, &ENTER_TEXT, tr("进入"));
            });
        });
        ui.node(&SCREEN_FRAME[kit.lines()], 0, |ui| ui.node(&SCREEN, 0, |ui| screen(w, ui)));
        ui.node(&SIDE, 0, |ui| {
            let label = if importing { tr("导入中…") } else if crate::MOBILE { tr("导入图片") } else { tr("导入图片或视频") };
            kit.pill(ui, label, if importing { Act::Busy } else { Act::Idle }, |w, fx| SettingsPanel::import_background(w, fx));
            if !s.background.is_empty() {
                kit.pill(ui, tr("恢复纯黑"), Act::Idle, |w, fx| SettingsPanel::clear_background(w, fx));
            }
        });
        if let Some(e) = &p.vn_ui.error {
            ui.text(&PLAIN, &WARN, e);
        }
        // 手机上没有快捷键，也放不了视频背景
        ui.text(&PLAIN, &HINT, if crate::MOBILE { tr("进入时背景自上而下铺满对话页，对白框显示最新一条消息，输入框照常可用。默认纯黑，可导入 PNG / JPEG / WebP / GIF / BMP 图片，复制一份到本机保存") } else { tr("进入时背景自上而下铺满对话页，对白框显示最新一条消息，输入框照常可用。默认纯黑，可导入 PNG / JPEG / WebP / GIF / BMP 图片，或 MP4 / WebM / MOV / MKV / AVI 视频（循环播放、不出声，要装有 FFmpeg），复制一份到本机保存。Ctrl+J 进入或退出，Esc 退出") });
        if kit.lines() == 1 {
            ui.leaf(&RULE, 0);
        }
        ui.node(&STACK, 0, |ui| focus(s.focus, ui, kit));
        ui.node(&STACK, 1, |ui| switch_motion(s.switch_motion, ui, kit));
        ui.node(&CAST, 0, |ui| cast(w, &s.characters, ui, kit));
    });
}

/// 背景的预览：默认纯黑，图读好了由虚到实显出来；读取、准备中扫着流光，换成下一步的说明时旧字飘走新字升起。
/// 图由设置抽屉的每帧一步取来（见 settings_panel.rs 的 step）
fn screen(w: &World, ui: &mut Ui<World>) {
    let b = &w.backdrop;
    let ready = b.ready();
    let (caption, failed) = match b.source() {
        Source::None => (Some(Str::from(tr("纯黑背景"))), false),
        Source::Loading => (Some(tr("正在读取…").into()), false),
        Source::Failed(e) => (Some(trf("背景图读取失败：{}", &[&e]).into()), true),
        Source::Ready => match b.video_error() {
            Some(e) => (Some(e.into()), true),
            None => ((!ready).then(|| tr("正在准备预览…").into()), false),
        },
    };
    let thumb = w.settings.previews.vn.clone();
    ui.draw(&SCREEN_IMAGE, 0, move |d, pane| {
        let Some((image, fade)) = thumb.clone() else { return;
        };
        if fade < 1.0 {
            pane.request_frame();
        }
        paint_cover(pane, image, d.bounds, 0.0, fade);
    });
    if let Some(text) = caption {
        ui.node(&SCREEN_NOTE, 1, |ui| {
            let shine = text.ends_with('…');
            ui.swap(&PLAIN, &SCREEN_TEXT[usize::from(failed)], &text, shine);
        });
    }
}

/// 人物的焦点由谁定：三选一
fn focus(picked: VnFocus, ui: &mut Ui<World>, kit: &Kit) {
    let hint = match picked {
        VnFocus::Speaker => tr("焦点锁定此刻说话的人物，其余人物变暗。用户、没有出场的人物说话，或看不出是谁说的时，人物全部变暗；还没有对话时都不变暗"),
        VnFocus::Ai => tr("由 AI 决定焦点，可以是几个人；无焦点时人物全部变暗，对话开始后 AI 还没选过时也一样；还没有对话时都不变暗。需要打开行动工具里的“焦点”"),
        VnFocus::Off => tr("人物都不变暗"),
    };
    ui.text(&PLAIN, &LABEL, tr("人物焦点"));
    let picks = [(tr("说话的人"), VnFocus::Speaker), (tr("AI 决定"), VnFocus::Ai), (trc("开关", "关闭"), VnFocus::Off)];
    kit.wide_chips(ui, &THREE, 0, picks.iter().position(|(_, f)| *f == picked), |ui| {
        for (i, (label, f)) in picks.into_iter().enumerate() {
            kit.wide_chip(ui, i as u64, label, picked == f, move |w, _| SettingsPanel::set_focus(f, &mut w.store));
        }
    });
    ui.text(&PLAIN, &HINT, hint);
}

/// 换形象的动画：开着时下沉、换图、一跳，关掉时直接换图
fn switch_motion(on: bool, ui: &mut Ui<World>, kit: &Kit) {
    ui.node(&SIDE, 0, |ui| {
        ui.node(&FILL, 0, |ui| ui.text(&PLAIN, &LABEL, tr("立绘切换动画")));
        kit.toggle(ui, on, |w, _| SettingsPanel::toggle_switch_motion(&mut w.store));
    });
    ui.text(&PLAIN, &HINT, if on { tr("人物换形象时先往下一沉，换图后轻轻一跳，全程不透明") } else { tr("人物换形象时直接换图，没有动画") });
}

/// 人物形象：每个人物一张小卡片，添加时从 0 高度长出来，删除时先收起
fn cast(w: &World, chars: &[VnCharacter], ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let gone = |c: &VnCharacter| p.vn_ui.removing.contains_key(&c.id);
    ui.node(&SPREAD, 0, |ui| {
        ui.text(&PLAIN, &LABEL, tr("人物形象"));
        if chars.len() < MAX_CHARS {
            kit.pill(ui, tr("添加人物"), Act::Idle, |w, fx| SettingsPanel::add_character(w, fx));
        }
    });
    // 没有人物（最后一个正在删除也算）：提示展开
    ui.fold(&FOLD, 0, chars.iter().all(gone), |ui| {
        ui.node(&FOLDED, 0, |ui| ui.text(&PLAIN, &GUIDE, tr("还没有人物。添加后导入立绘或动态形象，进入视觉小说时站在对白框后面")));
    });
    for c in chars {
        ui.fold(&CAST_FOLD, c.id, !gone(c), |ui| ui.node(&FOLDED, 0, |ui| ui.node(&PERSON[kit.lines()], 0, |ui| person(w, c, ui, kit))));
    }
    ui.text(&PLAIN, &HINT, if !silky_rig::allow::OPEN {
        // 为什么只有 Mao 见 data/cast_import.rs 的开头；样例模型的版权表示按 Live2D 样例条款要求的写法
        tr("每个形象对应人物的一种外在表现，状态名会告诉 AI。立绘支持 PNG / JPEG / WebP。动态形象（Live2D）暂时只能用官方样例 Mao：从 Live2D 官网的样例数据或 GitHub 上的 Live2D/CubismWebSamples（Samples/Resources/Mao）取来，导入它的模型文件夹。让用户导入任意 Live2D 模型属于 Live2D 许可里的“拓展性应用”，要等 Live2D 批准后才能开放，之前导入的其他 Live2D 模型也暂不显示。Mao 是 Live2D 的官方样例（This content uses sample data owned and copyrighted by Live2D Inc.）。Live2D 形象的形变使用 Live2D Cubism SDK（This application contains Live2D Cubism SDK, which is licensed by Live2D Inc.）。可同时登场多个人物")
    } else if cfg!(target_os = "android") {
        tr("每个形象对应人物的一种外在表现，状态名会告诉 AI。立绘支持 PNG / JPEG / WebP；动态形象支持 Live2D Cubism 3 及以后的模型（.moc3）：选“模型文件夹”，或导入打包的 .zip，也可以把 .moc3 和贴图一起选上。Live2D 形象的形变使用 Live2D Cubism SDK（This application contains Live2D Cubism SDK, which is licensed by Live2D Inc.）。可同时登场多个人物")
    } else {
        tr("每个形象对应人物的一种外在表现，状态名会告诉 AI。立绘支持 PNG / JPEG / WebP；动态形象支持 Live2D Cubism 3 及以后的模型（.moc3）：选模型文件夹、model3.json、打包的 .zip，或把 .moc3 和贴图一起选上。Live2D 形象的形变使用 Live2D Cubism SDK（This application contains Live2D Cubism SDK, which is licensed by Live2D Inc.）。可同时登场多个人物")
    });
}

fn person(w: &World, c: &VnCharacter, ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let id = c.id;
    let adding = p.vn_ui.adding == Some(id);
    ui.node(&SIDE, 0, |ui| {
        ui.node(&FILL, 0, |ui| {
            if let Some(f) = p.vn_ui.names.get(&id) {
                kit.field(ui, 0, f, tr("人物名（AI 按它称呼）"), move |w: &mut World| w.settings.vn_ui.names.get_mut(&id), |ui| ui.on_change(move |w, fx| SettingsPanel::rename_character(w, id, fx)));
            }
        });
        ui.text(&PLAIN, &SUB, tr("登场"));
        kit.toggle(ui, c.on_stage, move |w, fx| SettingsPanel::toggle_on_stage(w, id, fx));
        kit.icon_button(ui, Icon::Trash, tr("删除"), None, move |w, fx| SettingsPanel::remove_character(w, id, fx));
    });
    // 导入的形象多出一行时高度平滑地长出来
    ui.node(&TILES_BOX, 0, |ui| {
        ui.node(&TILES, 0, |ui| {
            for (i, f) in c.forms.iter().enumerate() {
                ui.node(&TILE, f.id, |ui| tile(w, id, f, i == 0, ui, kit));
            }
            let label = if adding { tr("导入中…") } else { tr("添加形象") };
            add_tile(ui, kit, 0, label, adding, adding, move |w, fx| SettingsPanel::pick_forms(w, id, fx));
            if cfg!(not(target_os = "ios")) {
                add_tile(ui, kit, 1, tr("模型文件夹"), adding, false, move |w, fx| SettingsPanel::pick_form_folder(w, id, fx));
            }
        });
    });
    let states: Vec<&str> = c.forms.iter().map(|f| f.state.trim()).filter(|s| !s.is_empty()).collect();
    let summary: Str = match c.forms.len() {
        0 => tr("还没有形象：点“添加形象”导入立绘或动态形象").into(),
        1 => tr("只有一个形象：直接显示，不需要 AI 选择").into(),
        n => trf("{} 个形象：AI 会按情绪在 {} 之间选择显示哪个；点缩略图设为默认", &[&n, &(states.join(tr("、")))]).into(),
    };
    ui.node(&PLAIN, 1, |ui| ui.swap(&PLAIN, &HINT, &summary, false));
    // 导入出错的提示：出现时展开，下一次导入开始时收起（收起途中还显示原来那一句）
    let mine = |e: &Option<(u64, Str)>| e.as_ref().filter(|(c, _)| *c == id).map(|(_, e)| e.clone());
    let error = mine(&p.vn_ui.char_error);
    ui.fold(&FOLD, 2, error.is_some(), |ui| {
        ui.node(&FOLDED, 0, |ui| ui.swap(&PLAIN, &WARN, &error.or_else(|| mine(&p.vn_ui.char_error_last)).unwrap_or_default(), false));
    });
}

/// 一个形象的缩略图格子：缩略图、种类、删除；下方是状态名。缩略图由设置抽屉的每帧一步取来（见 settings_panel.rs 的 step）
fn tile(w: &World, cid: u64, f: &VnForm, first: bool, ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let fid = f.id;
    let cast = &w.cast;
    let place = cast.aspect(fid).map(tile_place);
    let caption: Option<(Str, bool)> = match cast.status(fid) {
        FormStatus::Loading => Some((tr("读取中…").into(), false)),
        FormStatus::Failed(e) => Some((e, true)),
        FormStatus::Ready => place.is_none().then(|| (tr("准备中…").into(), false)),
    };
    let skin = &SHOT[usize::from(!first)][kit.lines()][usize::from(look().hollow)];
    ui.node(skin, 0, |ui| {
        // 默认形象不描蓝边：与其它形象一样只用普通描边
        if !first {
            ui.on_press(move |w, fx| SettingsPanel::make_default(w, cid, fid, fx));
        }
        if let Some((tw, th)) = place {
            let at = ui.styled(SHOT_IMAGE.abs((TILE_W - tw) * 0.5, TILE_H - th).size(tw, th));
            let thumb = p.previews.thumbs.get(&fid).map(|t| (t.look.clone(), t.fade));
            ui.draw(at, 0, move |d, win| {
                let Some((look, fade)) = &thumb else { return };
                if *fade < 1.0 {
                    win.request_frame();
                }
                win.with_opacity(*fade, |win| look.paint(d.exact, win));
            });
        }
        if let Some((text, failed)) = caption {
            ui.node(&SHOT_NOTE, 1, |ui| {
                let shine = text.ends_with('…');
                ui.swap(&PLAIN, &SHOT_TEXT[usize::from(failed)], &text, shine);
            });
        }
        ui.node(&TAGS, 2, |ui| {
            ui.node(&TAG_BOX, 0, |ui| ui.text(&PLAIN, &TAG_TEXT, if f.kind == FormKind::Rig { tr("动态") } else { tr("立绘") }));
            if first {
                ui.node(&TAG_BOX, 1, |ui| ui.text(&PLAIN, &TAG_TEXT, tr("默认")));
            }
        });
        ui.node(&DELETE, 3, |ui| {
            ui.on_press(move |w, fx| SettingsPanel::remove_form(w, cid, fid, fx));
            ui.node(&DELETE_STAR, 0, |ui| star(ui, &DELETE_STAR, WHITE));
        });
    });
    if let Some(s) = p.vn_ui.states.get(&fid) {
        kit.field(ui, 1, s, tr("状态名"), move |w: &mut World| w.settings.vn_ui.states.get_mut(&fid), |ui| ui.on_change(move |w, fx| SettingsPanel::rename_form(w, cid, fid, fx)));
    }
}

/// 添加形象的格子。muted 的字淡一点，busy 的字上扫着流光
fn add_tile(ui: &mut Ui<World>, kit: &Kit, key: u64, label: &str, muted: bool, busy: bool, f: impl Fn(&mut World, &mut Fx<'_, World>) + Copy + 'static) {
    ui.node(&ADD[kit.lines()], key, |ui| {
        ui.on_press(f);
        ui.node(&ADD_STAR, 0, |ui| star(ui, &ADD_STAR, HEAD));
        ui.swap(&ADD_LABEL, &ADD_TEXT[usize::from(muted)], label, busy);
    });
}

const EASE: f32 = silky_flat::fx::TRANSITION;

static ENTER: Skin = row().fixed().h(26.0).pad_xy(12.0, 0.0).round(ROUND).center().fill(ACCENT).pointer();
static ENTER_TEXT: Type = ty(12.0, WHITE).medium();
static SCREEN_FRAME: [Skin; 2] = [block().round(8.0).pad(3.0), block().round(8.0).pad(3.0).border(1.0, LINE)];
static SCREEN: Skin = block().w_full().aspect(PREVIEW_ASPECT).round(8.0).hidden().fill(BLACK);
static SCREEN_IMAGE: Skin = cover();
static SCREEN_NOTE: Skin = cover_row().pad_xy(16.0, 0.0);
static SCREEN_TEXT: [Type; 2] = [ty(12.0, PALE).line(17.0), ty(12.0, ROSE).line(17.0)];
static THREE: Skin = row().gap(6.0);
static CAST: Skin = col().gap(10.0);
static CAST_FOLD: Skin = block().margin_t(-10.0).smooth().unfolds();
static PERSON: [Skin; 2] = [col().gap(10.0).pad(10.0).round(8.0), col().gap(10.0).pad(10.0).round(8.0).border(1.0, LINE)];
static TILES_BOX: Skin = block().smooth();
static TILES: Skin = row().wrap().gap(10.0);
static TILE: Skin = col().w(TILE_W).fixed().gap(5.0).appear();
/// 缩略图的框：点得了（不是默认的）、有描边、镂空
static SHOT: [[[Skin; 2]; 2]; 2] = {
    const S: Skin = block().size(TILE_W, TILE_H).round(6.0).hidden();
    const L: Skin = S.border(1.0, LINE);
    [[[S.fill(CHIP), S], [L.fill(CHIP), L]], [[S.fill(CHIP).pointer(), S.pointer()], [L.fill(CHIP).pointer(), L.pointer()]]]
};
const SHOT_IMAGE: Skin = block();
static SHOT_NOTE: Skin = cover_row().pad(6.0);
static SHOT_TEXT: [Type; 2] = [ty(10.5, MUTED).line(14.0), ty(10.5, DANGER).line(14.0)];
static TAGS: Skin = row().abs_low(4.0, 4.0).gap(3.0);
static TAG_BOX: Skin = row().pad_xy(5.0, 0.0).h(16.0).center().round(4.0).fill(TAG);
static TAG_TEXT: Type = ty(10.0, WHITE);
static DELETE: Skin = row().abs_right(4.0, 4.0).size(20.0, 20.0).round(ROUND).center().middle().pointer().fill(DISC);
static DELETE_STAR: Skin = block().size(11.0, 11.0).fixed();
static ADD: [Skin; 2] = {
    const A: Skin = col().size(TILE_W, TILE_H).fixed().round(6.0).center().middle().gap(6.0).pointer();
    [A, A.border(1.0, LINE)]
};
static ADD_STAR: Skin = block().size(16.0, 16.0).fixed();
static ADD_LABEL: Skin = block().ease(EASE);
static ADD_TEXT: [Type; 2] = [ty(11.5, HEAD), ty(11.5, MUTED)];

/// 铺满父节点、内容居中的一层
const fn cover_row() -> Skin {
    row().abs(0.0, 0.0).full().center().middle()
}
