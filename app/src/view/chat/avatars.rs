//! 头像的贴图：设置里的两张头像（用户、助手）读入后，按各处要的尺寸在后台画好（见 avatar.rs），
//! 由世界里的一份 Avatars 统一管理（ChatRoot::avatars），消息列表（各页共用）与设置面板里的预览都从这里取。
//!
//! - 换了头像时 look 随之改变：在新图画好之前照旧显示旧的一份，画好再换上，
//!   消息上的头像据此重播一次入场（见 profile.rs）；
//! - 只换了形状不重播入场：新形状的图换上的那一刻起，圆角从旧形状弹到新形状（见 Morph）；
//! - 头像图片还在读入时不给贴图：读好之前不先闪一下默认头像

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use image::DynamicImage;
use silky_flat::*;

use crate::view::World;

use crate::data::store::{AvatarShape, ProfileSettings};
use crate::i18n::trf;
use crate::media::avatar::{self, slot};
use crate::text::message::Role;

/// 放掉一份贴图
fn drop_now(image: Arc<Bitmap>, fx: &mut Fx<World>) {
    fx.free_image(image);
}

fn render_image(buf: image::RgbaImage) -> Arc<Bitmap> {
    Arc::new(Bitmap::new(buf))
}

/// 头像的外观：图片的版本与形状。变了就是换了头像
pub(crate) type Look = (u64, AvatarShape);

/// 换形状的过渡放多久（秒）：欠阻尼的弹簧到这时已经看不出还在动
const MORPH_SECS: f64 = 0.8;
/// 圆角跟过去的弹簧：略微过头一点再回来（换成圆角方形时先方一点再圆回去），像按了一下
const MORPH_OMEGA: f32 = 15.0;
const MORPH_ZETA: f32 = 0.5;

/// 形状的圆角占边长的比例
pub(crate) fn round_of(shape: AvatarShape) -> f32 {
    match shape {
        AvatarShape::Circle => 0.5,
        AvatarShape::Rounded => avatar::ROUNDED,
    }
}

/// 只换了形状：新形状的图换上的那一刻起圆角从旧的弹到新的。贴图的形状是画死在图里的，
/// 圆形整个落在圆角方形里面，所以途中画圆角方形的那张、按此刻的圆角裁（见 profile.rs 的 paint_avatar）
pub(crate) struct Morph {
    /// 出发时的圆角（占边长的比例）：上一次过渡还没放完又换回来的，从那时的圆角接着走
    from: f32,
    /// 换上的时刻（silky_flat::ease::secs）
    start: f64,
    /// 圆角方形的那一张
    wide: Arc<Bitmap>,
}

/// 画好的一份头像
pub(crate) struct ArtSet {
    pub(crate) look: Look,
    pub(crate) sharp: Arc<Bitmap>,
    /// 按这个窗口缩放比画的：贴图的设备像素按它换算成逻辑像素
    pub(crate) scale: f32,
    pub(crate) morph: Option<Morph>,
}

impl ArtSet {
    fn release(&self, fx: &mut Fx<World>) {
        drop_now(self.sharp.clone(), fx);
    }

    /// 此刻的圆角（占边长的比例）与过渡途中要画的那张图；不在过渡里为（形状的圆角, None）
    pub(crate) fn round_at(&self, now: f64) -> (f32, Option<Arc<Bitmap>>) {
        let to = round_of(self.look.1);
        match &self.morph {
            Some(m) if now < m.start + MORPH_SECS => {
                let (x, _) = silky_flat::spring::respond(m.from - to, 0.0, MORPH_OMEGA, MORPH_ZETA, (now - m.start).max(0.0) as f32);
                ((to + x).clamp(0.0, 0.5), Some(m.wide.clone()))
            }
            _ => (to, None),
        }
    }
}

fn wall() -> f64 {
    silky_flat::ease::secs(silky_flat::now())
}

#[derive(Default)]
struct Source {
    path: String,
    image: Option<Arc<DynamicImage>>,
    /// 版本：每换一次图片（含恢复默认、读入失败退回默认）加一
    ver: u64,
    loading: bool,
    failed: Option<Str>,
    _task: Option<Task<()>>,
}

#[derive(Default)]
struct Slot {
    have: Option<Rc<ArtSet>>,
    /// 换形状时换下来、过渡途中还要画的图，与放完的时刻：过了再放掉
    retired: Vec<(Arc<Bitmap>, f64)>,
    /// 正在后台画的外观与缩放比（f32 的位）
    busy: Option<(Look, u32)>,
    _task: Option<Task<()>>,
}

pub(crate) struct Avatars {
    /// 前两个是设置里的头像（按 slot(角色)），后面的是群聊成员的（见 members）
    src: Vec<Source>,
    /// 按（src 的下标，逻辑像素边长的位）各存一份。缩放比变了（页面缩放）同一格重画：新的画好之前照旧画旧的那份
    /// （按它自己的缩放比换算大小，只是糊一点）。按缩放比分格的话缩放途中每帧都是空的一格，头像消失，格子越攒越多
    arts: HashMap<(usize, u32), Slot>,
    /// 群聊成员的头像：角色卡 id → src 的下标
    members: HashMap<u64, usize>,
}

/// src 的这个下标画默认头像时按哪一边画：群聊成员按助手
fn role_at(r: usize) -> Role {
    if r == slot(Role::User) {
        Role::User
    } else {
        Role::Assistant
    }
}

impl Avatars {
    pub(crate) fn new(p: &ProfileSettings, fx: &mut Fx<World>) -> Self {
        let mut this = Self { src: vec![Source::default(), Source::default()], arts: HashMap::new(), members: HashMap::new() };
        this.load(Role::User, p.user_avatar.clone(), fx);
        this.load(Role::Assistant, p.bot_avatar.clone(), fx);
        this
    }

    /// 在后台读入设置里的头像；空串为默认头像
    pub(crate) fn load(&mut self, role: Role, path: String, fx: &mut Fx<World>) {
        self.load_at(slot(role), path, fx);
    }

    fn load_at(&mut self, at: usize, path: String, fx: &mut Fx<World>) {
        let s = &mut self.src[at];
        s.failed = None;
        if path.is_empty() {
            *s = Source { ver: s.ver + 1, ..Source::default() };
            return;
        }
        s.path.clone_from(&path);
        s.loading = true;
        let job = fx.bg(async move { avatar::load(&PathBuf::from(path)) });
        let post = fx.post();
        s._task = Some(fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, _| {
                let Some(s) = w.avatars.src.get_mut(at) else {
                    return;
                };
                s.loading = false;
                s.ver += 1;
                match r {
                    Ok(image) => s.image = Some(image),
                    Err(e) => {
                        s.image = None;
                        s.failed = Some(trf("头像读取失败：{}", &[&e]).into());
                    }
                }
            });
        }));
    }

    /// 换成这张头像；已经是它时不重读
    pub(crate) fn show(&mut self, role: Role, path: String, fx: &mut Fx<World>) {
        if self.src[slot(role)].path != path {
            self.load(role, path, fx);
        }
    }

    /// 刚导入、已经解码好的头像直接换上
    pub(crate) fn set_decoded(&mut self, role: Role, path: String, image: Arc<DynamicImage>) {
        let s = &mut self.src[slot(role)];
        *s = Source { path, image: Some(image), ver: s.ver + 1, ..Source::default() };
    }

    /// 设置里的头像读入失败的原因（此时显示默认头像）
    pub(crate) fn failed(&self, role: Role) -> Option<Str> {
        self.src[slot(role)].failed.clone()
    }

    /// 这个角色此刻的头像已经读好、按这个外观画好了（art 返回的不是旧的一份）
    pub(crate) fn ready(&self, role: Role, art: Option<&ArtSet>, shape: AvatarShape) -> bool {
        let src = &self.src[slot(role)];
        !src.loading && art.is_some_and(|a| a.look == (src.ver, shape))
    }

    /// 群聊成员（角色卡 id）的头像换成这张；空串为默认头像。已经是它时不重读
    pub(crate) fn show_member(&mut self, id: u64, path: String, fx: &mut Fx<World>) {
        let r = match self.members.get(&id) {
            Some(&r) => r,
            None => {
                self.src.push(Source::default());
                self.members.insert(id, self.src.len() - 1);
                // 新的一格从默认头像开始：path 为空时下面不会再读
                self.src.len() - 1
            }
        };
        if self.src[r].path != path || (path.is_empty() && self.src[r].ver == 0) {
            self.load_at(r, path, fx);
        }
    }

    /// 群聊成员的头像，见 art。没有 show_member 过的成员为 None
    pub(crate) fn member_art(&mut self, id: u64, edge: f32, sf: f32, shape: AvatarShape, fx: &mut Fx<World>) -> Option<Rc<ArtSet>> {
        let r = *self.members.get(&id)?;
        self.art_at(r, edge, sf, shape, fx)
    }

    /// edge 逻辑像素见方的头像（sf 为窗口缩放比）。还没画好时在后台开画，先返回上一份（没有就是 None）。
    /// 页面缩放途中按缩放的终点画（见 GlyphZoom::target）：只画一次，不是每帧一张
    pub(crate) fn art(&mut self, role: Role, edge: f32, sf: f32, shape: AvatarShape, fx: &mut Fx<World>) -> Option<Rc<ArtSet>> {
        self.art_at(slot(role), edge, sf, shape, fx)
    }

    fn art_at(&mut self, r: usize, edge: f32, sf: f32, shape: AvatarShape, fx: &mut Fx<World>) -> Option<Rc<ArtSet>> {
        let role = role_at(r);
        let src = &self.src[r];
        let sf = fx.pane().glyph_zoom().target().unwrap_or(sf);
        let dev = (edge * sf).round().max(1.0) as u32;
        let key = (r, edge.to_bits());
        let look = (src.ver, shape);
        let want = (look, sf.to_bits());
        let slot_ = self.arts.entry(key).or_default();
        if !slot_.retired.is_empty() {
            let now = wall();
            for (image, _) in slot_.retired.extract_if(.., |(_, until)| *until <= now) {
                drop_now(image, fx);
            }
        }
        let stale = slot_.have.as_ref().is_none_or(|a| (a.look, a.scale.to_bits()) != want);
        if src.loading || !stale || slot_.busy == Some(want) {
            return slot_.have.clone();
        }
        let image = src.image.clone();
        slot_.busy = Some(want);
        let job = fx.bg(async move {
            let art = avatar::render(image.as_deref(), role, shape, dev, sf);
            ArtSet {
                look,
                sharp: render_image(art.sharp),
                scale: sf,
                morph: None,
            }
        });
        let post = fx.post();
        slot_._task = Some(fx.spawn(async move {
            let mut set = job.await;
            post.send(move |w: &mut World, fx| {
                let Some(s) = w.avatars.arts.get_mut(&key) else { return;
                };
                // 画的途中又换了图：这份作废，下次取时按新的外观重画
                if s.busy != Some((set.look, set.scale.to_bits())) {
                    set.release(fx);
                    return;
                }
                s.busy = None;
                // 同一张图只换了形状：从旧形状此刻的圆角过渡过去。圆角方形的那张若是换下来的，留到过渡放完
                let now = wall();
                let mut keep = None;
                if let Some(old) = s.have.as_ref().filter(|o| o.look.0 == set.look.0 && o.look.1 != set.look.1) {
                    let wide = if set.look.1 == AvatarShape::Rounded {
                        set.sharp.clone()
                    } else {
                        keep = Some(old.sharp.clone());
                        old.sharp.clone()
                    };
                    set.morph = Some(Morph { from: old.round_at(now).0, start: now, wide });
                }
                if let Some(old) = s.have.replace(Rc::new(set)) {
                    match keep {
                        Some(image) => s.retired.push((image, now + MORPH_SECS)),
                        None => old.release(fx),
                    }
                }
            });
        }));
        slot_.have.clone()
    }
}

#[cfg(test)]
impl Avatars {
    /// （存着的格数，其中已经有图的格数）
    pub(crate) fn slots_for_test(&self) -> (usize, usize) {
        (self.arts.len(), self.arts.values().filter(|s| s.have.is_some()).count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只换了形状：圆角从旧形状的弹到新形状的，换成圆角方形时先方一点再回来；放完不再画过渡的图
    #[test]
    fn shape_change_springs_the_corner() {
        let image = render_image(image::RgbaImage::new(4, 4));
        let art = ArtSet { look: (1, AvatarShape::Rounded), sharp: image.clone(), scale: 1.0, morph: Some(Morph { from: 0.5, start: 10.0, wide: image }) };
        assert_eq!(art.round_at(10.0).0, 0.5);
        assert!(art.round_at(10.0).1.is_some());
        let low = (1..80).map(|i| art.round_at(10.0 + f64::from(i) * 0.01).0).fold(1.0, f32::min);
        assert!(low < avatar::ROUNDED - 0.01, "略过头：{low}");
        let (end, wide) = art.round_at(10.0 + MORPH_SECS);
        assert_eq!(end, avatar::ROUNDED);
        assert!(wide.is_none());
    }
}
