//! 设置抽屉里的“头像与名字”卡片：显示开关、头像形状（默认圆形），以及助手与用户各自的头像、名字。
//! 头像走系统的文件选择框导入（Linux 上经 xdg-desktop-portal，Android 上是系统的文档选择器），在后台裁成正方形、
//! 复制进数据目录（见 avatar.rs），换掉、恢复默认时一并删掉复制品。预览里的头像换了就重播一次入场。更改即时写入 Store

use std::path::PathBuf;

use silky_flat::*;
use silky_flat::{block, col, row, Edit, Skin, Ui};

use super::services_panel::one_line;
use super::settings_panel::SettingsPanel;
use crate::data::store::{avatar_dir, now_ms, AvatarShape, ProfileSettings, Store};
use crate::i18n::{tr, trf};
use crate::media::avatar::{self, slot};
use crate::text::message::Role;
use crate::view::chat::profile::{morphing, paint_avatar};
use crate::view::widgets::kit::*;
use crate::view::World;
use crate::view::widgets::icons::Icon;

/// 预览头像的边长
pub(super) const PREVIEW: f32 = 46.0;
const SHAPES: [AvatarShape; 2] = [AvatarShape::Circle, AvatarShape::Rounded];
/// 卡片里自上而下：助手、用户
const ROLES: [Role; 2] = [Role::Assistant, Role::User];

fn shape_index(s: AvatarShape) -> usize {
    SHAPES.iter().position(|x| *x == s).unwrap_or(0)
}

fn shape_label(s: AvatarShape) -> &'static str {
    match s {
        AvatarShape::Circle => tr("圆形"),
        AvatarShape::Rounded => tr("圆角方形"),
    }
}

fn avatar_path(p: &ProfileSettings, role: Role) -> &str {
    match role {
        Role::User => &p.user_avatar,
        Role::Assistant => &p.bot_avatar,
    }
}

pub(crate) struct ProfileUi {
    /// 名字输入框（按 avatar::slot 的顺序：用户、助手）
    names: [Edit; 2],
    importing: [bool; 2],
    error: [Option<Str>; 2],
    /// 等文件选择框的结果、后台导入：分开存，前者完成时要启动后者
    _pick: [Option<Task<()>>; 2],
    _task: [Option<Task<()>>; 2],
}

impl ProfileUi {
    pub(crate) fn new(p: &ProfileSettings) -> Self {
        Self {
            names: [Edit::line(&p.user_name), Edit::line(&p.bot_name)],
            importing: [false; 2],
            error: [None, None],
            _pick: [None, None],
            _task: [None, None],
        }
    }
}

/// 删掉换下来的那张复制品（只删本程序导入时存下的，见 avatar::owned）
fn remove_replaced(old: String, fx: &mut Fx<World>) {
    let Some(dir) = avatar_dir().filter(|_| !old.is_empty()) else { return;
    };
    let path = PathBuf::from(old);
    if avatar::owned(&path, &dir) {
        fx.bg(async move {
            let _ = std::fs::remove_file(path);
        })
        .detach();
    }
}

impl SettingsPanel {
    /// 名字在别处换了（换了用户身份）：输入框跟上
    pub(in crate::view) fn sync_names(&mut self, store: &Store) {
        let p = &store.settings.profile;
        self.profile_ui.names[0].put(&p.user_name);
        self.profile_ui.names[1].put(&p.bot_name);
    }

    fn save_names(&mut self, store: &mut Store) {
        let [user, bot] = [0, 1].map(|i: usize| self.profile_ui.names[i].text.clone());
        store.update_settings(|st| {
            st.profile.user_name = user;
            st.profile.bot_name = bot;
        });
    }

    fn toggle_profile(store: &mut Store) {
        store.update_settings(|st| st.profile.show = !st.profile.show);
    }

    pub(in crate::view) fn toggle_reply_box(store: &mut Store) {
        store.update_settings(|st| st.reply_box = !st.reply_box);
    }

    fn select_shape(shape: AvatarShape, store: &mut Store) {
        store.update_settings(|st| st.profile.shape = shape);
    }

    /// 弹出系统的文件选择框，选中后导入
    fn pick_avatar(w: &mut World, role: Role, fx: &mut Fx<World>) {
        let r = slot(role);
        if w.settings.profile_ui.importing[r] {
            return;
        }
        let picked = crate::view::pick_image(tr("选择头像"), fx);
        let ui = &mut w.settings.profile_ui;
        ui.importing[r] = true;
        ui.error[r] = None;
        let post = fx.post();
        ui._pick[r] = Some(fx.spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                Err(e) => {
                    let msg = one_line(&trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]));
                    post.send(move |w: &mut World, _| {
                        let ui = &mut w.settings.profile_ui;
                        ui.importing[r] = false;
                        ui.error[r] = Some(msg);
                    });
                    return;
                }
                // 取消了选择
                _ => None,
            };
            post.send(move |w: &mut World, fx| match path {
                Some(path) => Self::import_avatar(w, role, path, fx),
                None => w.settings.profile_ui.importing[r] = false,
            });
        }));
    }

    /// 在后台解码校验、裁成正方形并复制进数据目录，成功后换上
    fn import_avatar(w: &mut World, role: Role, path: PathBuf, fx: &mut Fx<World>) {
        let r = slot(role);
        let ui = &mut w.settings.profile_ui;
        let Some(dir) = avatar_dir() else {
            ui.importing[r] = false;
            ui.error[r] = Some(tr("这台设备上没有可写的数据目录，无法导入").into());
            return;
        };
        ui.importing[r] = true;
        ui.error[r] = None;
        let stamp = now_ms();
        let job = fx.bg(async move { avatar::import(&path, &dir, role, stamp) });
        let post = fx.post();
        ui._task[r] = Some(fx.spawn(async move {
            let res = job.await;
            post.send(move |w: &mut World, fx| {
                w.settings.profile_ui.importing[r] = false;
                match res {
                    Ok((path, image)) => {
                        let path = path.to_string_lossy().into_owned();
                        let old = Self::set_avatar_path(role, path.clone(), &mut w.store);
                        w.avatars.set_decoded(role, path, image);
                        remove_replaced(old, fx);
                    }
                    Err(e) => w.settings.profile_ui.error[r] = Some(one_line(&e)),
                }
            });
        }));
    }

    fn clear_avatar(w: &mut World, role: Role, fx: &mut Fx<World>) {
        w.settings.profile_ui.error[slot(role)] = None;
        let old = Self::set_avatar_path(role, String::new(), &mut w.store);
        w.avatars.load(role, String::new(), fx);
        remove_replaced(old, fx);
    }

    /// 写进设置，返回换下来的路径
    fn set_avatar_path(role: Role, path: String, store: &mut Store) -> String {
        let old = avatar_path(&store.settings.profile, role).to_owned();
        store.update_settings(|st| match role {
            Role::User => st.profile.user_avatar = path,
            Role::Assistant => st.profile.bot_avatar = path,
        });
        old
    }
}

pub(super) fn profile_card(w: &World, ui: &mut Ui<World>, kit: &Kit, key: u64) {
    let s = &w.store.settings.profile;
    kit.page_card(ui, key, &PAGE_CARD, |ui| {
        ui.node(&SPREAD, 0, |ui| {
            kit.section(ui, Icon::User, tr("头像与名字"));
            ui.node(&SIDE, 0, |ui| {
                ui.text(&PLAIN, &SUB, tr("在消息上显示"));
                kit.toggle(ui, s.show, |w, _| SettingsPanel::toggle_profile(&mut w.store));
            });
        });
        for (i, role) in ROLES.into_iter().enumerate() {
            if i > 0 && kit.lines() == 1 {
                ui.leaf(&RULE, 0);
            }
            ui.node(&PERSON, i as u64, |ui| person(w, role, s, ui, kit));
        }
        ui.text(&PLAIN, &SUB, tr("头像形状"));
        kit.segments_low(ui, &SHAPES.map(shape_label), shape_index(s.shape), |w, _, i| SettingsPanel::select_shape(SHAPES[i], &mut w.store));
        ui.text(&PLAIN, &HINT, tr("头像与名字显示在每条消息上方：AI 在左、你在右。名字留空用默认名；头像可导入 PNG / JPEG / WebP / GIF / BMP，自动裁成正方形并复制一份到本机保存"));
    });
}

fn person(w: &World, role: Role, s: &ProfileSettings, ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let r = slot(role);
    let importing = p.profile_ui.importing[r];
    let (label, clear_id) = match role {
        Role::Assistant => ("AI", "avatar-clear-bot"),
        Role::User => (tr("我"), "avatar-clear-user"),
    };
    // 换了头像时不重播入场动画：预览直接换成新图（头像由设置抽屉的每帧一步取来，见 settings_panel.rs 的 step）；
    // 只换了形状时圆角从旧的弹到新的（见 avatars.rs 的 Morph），途中逐帧重写
    let (art, shape) = (p.previews.faces[r].clone(), s.shape);
    let wall = silky_flat::ease::secs(silky_flat::now());
    if morphing(art.as_ref(), wall) {
        ui.again();
    }
    ui.node(&PORTRAIT, 0, |ui| {
        ui.draw(&FACE, 0, move |d, win| paint_avatar(win, d.bounds, d.exact, art.as_ref(), shape, wall));
    });
    ui.node(&BESIDE, 1, |ui| {
        ui.text(&PLAIN, &SUB, label);
        let hint = if role == Role::User { tr("我") } else { "Silky" };
        kit.field(ui, 0, &p.profile_ui.names[r], hint, move |w: &mut World| w.settings.profile_ui.names.get_mut(r), |ui| ui.on_change(|w, _| w.settings.save_names(&mut w.store)));
        ui.node(&SIDE, 0, |ui| {
            let label = if importing { tr("导入中…") } else { tr("更换头像") };
            kit.pill(ui, label, if importing { Act::Busy } else { Act::Idle }, move |w, fx| SettingsPanel::pick_avatar(w, role, fx));
            let (label, act) = p.resets.act(clear_id);
            kit.pop_pill(ui, 1, !avatar_path(s, role).is_empty() || p.resets.shown(clear_id), label, act, move |w, fx| {
                super::reset_act::reset(w, super::reset_act::settings_home, clear_id, fx, move |w, fx| SettingsPanel::clear_avatar(w, role, fx))
            });
        });
        if let Some(e) = p.profile_ui.error[r].clone().or_else(|| w.avatars.failed(role)) {
            ui.text(&PLAIN, &WARN, &e);
        }
    });
}

static PERSON: Skin = row().start().gap(12.0);
static PORTRAIT: Skin = block().pad_t(2.0);
static FACE: Skin = block().size(PREVIEW, PREVIEW).fixed();
static BESIDE: Skin = col().grow().min_w(0.0).gap(7.0);
