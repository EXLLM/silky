//! 消息上方的头像与名字（设置里可以关掉）。助手的回复靠左、用户的提问靠右，头像在外侧，名字挨着头像。
//!
//! - 头像与名字的入场与设置抽屉里的条目同一套（见 drawer.rs）：从外侧滑进来、同时淡入，前段迅速、尾段长长地减速贴合；
//!   名字比头像晚一个错峰间隔出发。助手那边自左侧滑入、用户那边自右侧，与两侧抽屉的方向一致；
//! - 头像贴图按自己的设备像素一比一地画（见 tex_place），按静止的位置落在整像素上：静止时不发虚，
//!   滑动途中按亚像素连续地走，不一格一格地跳；
//! - 头像图片还在读入、按新外观重画时不开始入场（见 Avatars::ready）：先用旧图打开、新图到了再从头重播，头像会闪一下；
//! - 打开 / 关闭显示：头像与名字所占的一行高度随之展开 / 收起，展开时一屏消息的头像自上而下错开入场；
//!   关闭时头像与名字同时（抽屉关闭时条目不错峰）从此刻的进度沿同一条曲线滑出、淡出，退得差不多了再收起高度。
//!   来回切换时从此刻的进度接着走，不跳变；
//! - 打开对话时恢复的消息：与正文的加载动画同一时机开始（见 render.rs 的 load_gate）；
//! - 同一个角色接连发的几条消息只有第一条带头像与名字（见 head_solo）。中间那条删掉、前后变成同一个角色接连发的，
//!   后面那条的头像行淡出、高度收起；反过来展开、头像打开。

use std::cell::Cell;
use std::rc::Rc;

use silky_flat::*;

use super::avatars::{ArtSet, Avatars};
use super::render::{LoadGate, LOAD_WAVE_FRAMES};
use crate::data::store::{AvatarBorder, AvatarShape, GlassTune, Material, ProfileSettings, Store};
use crate::gpu::GlassLook;
use crate::i18n::tr;
use crate::media::avatar::slot;
use crate::text::message::{Message, Role};
use crate::theme::look;
use crate::view::widgets::drawer::{DRAWER_EASE, ITEM_DELAY_STEP, ITEM_DUR, ITEM_SHIFT};
use crate::view::widgets::tween::Tween;
use crate::view::{ChatView, World};
use silky_flat::ease::Curve;
use silky_flat::rise::easing::Bezier;
use silky_flat::rise::CharRiseConfig;
use silky_flat::{block, row, ty, Ink, Skin, Type, Ui, Watch, ANY};

/// 消息上的头像边长
pub(in crate::view) const AVATAR: f32 = 28.0;
/// 头像与名字之间、头像行与正文之间的间隔
const NAME_GAP: f32 = 8.0;
const HEAD_BELOW: f32 = 6.0;
/// 头像行（含与正文的间隔）的高度
pub(in crate::view) const HEAD_BLOCK: f32 = AVATAR + HEAD_BELOW;
const NAME_SIZE: f32 = 13.0;
const NAME_LINE: f32 = 18.0;
/// 名字最多显示的字符数
const NAME_MAX_CHARS: usize = 32;
/// 头像、名字的入场时长与名字晚出发的间隔：与设置抽屉里的条目一样（ITEM_DUR、ITEM_DELAY_STEP）
const SLIDE_SEC: f32 = ITEM_DUR;
const NAME_LAG: f64 = ITEM_DELAY_STEP as f64;
/// 从入场开始到头像、名字都落定
pub(in crate::view) const ENTER_SEC: f64 = NAME_LAG + SLIDE_SEC as f64;
/// 视觉小说名牌的名字沿用流式输出过快时的逐字入场（见 name_config）：整串字在这么久之内全部出发，
/// 位移收在头像行之内（左移不超过头像与名字之间的间隔，下移不超过头像行底下的留白）
const NAME_SWEEP: f32 = 0.06;
const NAME_SHIFT_EM: f32 = -0.55;
const NAME_RISE_EM: f32 = 0.7;
/// 打开显示时高度展开的时长；关闭时先等头像、名字退得差不多，再收起高度
const OPEN_SEC: f32 = 0.38;
const CLOSE_SEC: f32 = 0.38;
const CLOSE_DELAY: f32 = 0.42;
/// 接连发的消息收起头像行：头像、名字像发出去的附件卡片那样往上飘走、淡掉、糊开（见 input_view.rs 的 SENT），
/// 名字先走、头像隔 NAME_LAG 跟上（入场倒过来）；飘了 LEAVE_HOLD 秒高度才开始收，飘走与收起接着走
const LEAVE_SEC: f32 = 0.42;
const LEAVE_RISE: f32 = 12.0;
const LEAVE_BLUR: f32 = 3.0;
const LEAVE_HOLD: f32 = 0.2;
/// 打开对话时恢复的消息自上而下错开（与 render.rs 的 LOAD_CASCADE 一致）
const CASCADE: f32 = 0.22;
/// 正文第一个字开始入场不到这么久（秒）时头像行跟着它的时刻入场；再早的（头像行单独滚出去又滚回来）从现在开始
const HEAD_SYNC_SEC: f64 = 0.25;
const HEIGHT_EASE: Bezier = Bezier { x1: 0.32, y1: 0.72, x2: 0.0, y2: 1.0 };

/// 默认名
fn default_name(role: Role) -> &'static str {
    match role {
        Role::User => tr("我"),
        Role::Assistant => "Silky",
    }
}

/// 显示用的名字：去掉首尾空白与控制符、截断；留空为默认名
pub(in crate::view) fn display_name(p: &ProfileSettings, role: Role) -> Str {
    let raw = match role {
        Role::User => &p.user_name,
        Role::Assistant => &p.bot_name,
    };
    let flat: String = raw.trim().chars().filter(|c| !c.is_control()).take(NAME_MAX_CHARS).collect();
    if flat.is_empty() { default_name(role).into() } else { flat.into() }
}

/// 名字的逐字入场（视觉小说名牌用）：流式输出过快时的逐字入场（错峰被压缩、一齐滑入），删掉的字倒放退场
pub(in crate::view) fn name_config() -> CharRiseConfig {
    crate::theme::with_delete(CharRiseConfig { max_total_delay: NAME_SWEEP, shift_em: NAME_SHIFT_EM, rise_em: NAME_RISE_EM, ..CharRiseConfig::default() })
}

/// 视图里的显示开关与高度
pub(in crate::view) struct Heads {
    on: bool,
    /// 上一次切换开关的时刻
    since: f64,
    height: Tween,
    shape: AvatarShape,
    names: [Str; 2],
    /// 这个对话的角色名：有的话代替设置里的名字
    bot_name: Option<Str>,
    /// 刚打开显示后的几帧：这几帧里出现的一屏消息自上而下错开入场
    wave: u8,
}

impl Heads {
    pub(in crate::view) fn new(p: &ProfileSettings) -> Self {
        Self {
            on: p.show,
            since: f64::NEG_INFINITY,
            height: Tween::rest(if p.show { 1.0 } else { 0.0 }, HEIGHT_EASE),
            shape: p.shape,
            names: [display_name(p, Role::User), display_name(p, Role::Assistant)],
            bot_name: None,
            wave: 0,
        }
    }

    pub(in crate::view) fn set_bot_name(&mut self, name: Option<Str>) {
        self.bot_name = name;
    }

    /// 换页时新页沿用此刻的开关与高度，不重播展开
    pub(in crate::view) fn carry(&self) -> Self {
        Self { names: self.names.clone(), bot_name: self.bot_name.clone(), wave: 0, ..*self }
    }
}

/// 贴图在头像框里的位置与边长（逻辑像素）：按贴图自己的设备像素一比一地画、不缩放，左上角离头像框整数个设备像素
fn tex_place(size: f32, art: &ArtSet) -> (f32, f32) {
    let sf = art.scale.max(0.5);
    let tex = art.sharp.size().width.max(1) as f32;
    (((size * sf - tex) * 0.5).round() / sf, tex / sf)
}

/// 头像的边框（页面自定义里设）：一道线，或液态玻璃的一圈，画在头像框的外缘
enum Ring {
    Off,
    Line(Hsl, f32),
    Glass(Box<GlassLook>, f32),
}

impl Ring {
    fn current() -> Self {
        let p = look();
        let (color, width, opacity) = (crate::theme::current_theme().avatar, p.avatar_border_width, p.avatar_border_opacity);
        match p.avatar_border {
            AvatarBorder::Off => Self::Off,
            AvatarBorder::Line => Self::Line(Hsl { a: color.a * opacity, ..color }, width),
            AvatarBorder::Glass => GlassLook::with(&crate::theme::glass(), GlassTune { opacity, ..GlassTune::default() }, Material::Liquid).map_or(Self::Off, |g| Self::Glass(Box::new(g.tint(color)), width)),
        }
    }
}

/// 此刻（silky_flat::ease::secs）的头像还在换形状：写表的这一帧之后还要接着写
pub(in crate::view) fn morphing(art: Option<&Rc<ArtSet>>, now: f64) -> bool {
    art.is_some_and(|a| a.round_at(now).1.is_some())
}

/// 头像连同边框画在 b（正方形）里。exact 为没对齐到像素的 b：图片伸出框外，自己对齐。
/// now（silky_flat::ease::secs）为写表的时刻：换形状途中画圆角方形的那张图、按那时的圆角裁，边框跟着同一个圆角（见 avatars.rs 的 Morph）
pub(in crate::view) fn paint_avatar(w: &mut Pane, b: Rect<Px>, exact: Rect<Px>, art: Option<&Rc<ArtSet>>, shape: AvatarShape, now: f64) {
    paint_avatar_blurred(w, b, exact, art, shape, now, 0.0);
}

/// 同 paint_avatar，图糊开 σ（px）：飘走时（见 LEAVE_BLUR）。边框照常画
pub(in crate::view) fn paint_avatar_blurred(w: &mut Pane, b: Rect<Px>, exact: Rect<Px>, art: Option<&Rc<ArtSet>>, shape: AvatarShape, now: f64, blur: f32) {
    let size = f32::from(exact.width);
    let round = art.map_or(super::avatars::round_of(shape), |a| a.round_at(now).0);
    if let Some(art) = art {
        let (off, side) = tex_place(size, art);
        let at = Rect::new(Point::new(exact.x + Px(off), exact.y + Px(off)), silky_flat::Size::new(Px(side), Px(side)));
        let at = w.snap_rect(at);
        let (image, clip) = match art.round_at(now).1 {
            Some(wide) => (wide, round * f32::from(at.width)),
            None => (art.sharp.clone(), 0.0),
        };
        // 平时的那张已经按形状裁好（不用再按圆角裁），可以直接糊；换形状途中的那张要按圆角裁，模糊不带裁切，照常画
        if blur > 0.05 && clip == 0.0 {
            w.draw_image_blurred(at, image, SpriteBlur { sigma: Point::new(Px(blur), Px(blur)), gain: 1.0, fade: None });
        } else {
            w.draw_image(at, Radii::all(Px(clip)), image, [0.0, 0.0, 1.0, 1.0], 1.0);
        }
    }
    let radius = round * size;
    match Ring::current() {
        Ring::Off => {}
        Ring::Line(color, width) => w.draw_slab(Slab::new(b).radii(Radii::all(Px(radius))).rim(Px(width)).rim_color(color)),
        Ring::Glass(g, width) => crate::gpu::paint_glass_ring(w, *g, b, radius, width),
    }
}

/// 本帧所有消息共用的头像行参数
pub(in crate::view) struct HeadFrame {
    /// 头像行的高度比例（0..1）
    k: f32,
    shape: AvatarShape,
    on: bool,
    since: f64,
    names: [Str; 2],
    arts: [Option<Rc<ArtSet>>; 2],
    /// 头像已按此刻的图片与形状画好（见 Avatars::ready）
    ready: [bool; 2],
    /// 群聊成员：(角色卡 id, 名字, 头像)。消息的 speaker 在这里的，名字与头像用这里的
    members: Vec<(u64, Str, Option<Rc<ArtSet>>)>,
    color: Hsl,
    /// 头像行的高度怎么对齐到设备像素（同窗口，见 Pane::snap）：页面缩放途中起点、终点两张网格交接，按此刻的比例对齐的话消息的高度一帧一变
    snap: silky_flat::Snap,
}

#[cfg(test)]
impl HeadFrame {
    /// 头像行开着、图都画好了
    pub(in crate::view) fn test(scale: f32) -> Self {
        Self { k: 1.0, shape: AvatarShape::default(), on: true, since: 0.0, names: ["".into(), "".into()], arts: [None, None], ready: [true; 2], members: Vec::new(), color: Hsl::default(), snap: silky_flat::Snap::grid(scale) }
    }
}

impl ChatView {
    /// 每帧读一次设置：开关变了就开始展开 / 收起。返回本帧的头像行参数，完全收起时为 None
    pub(in crate::view) fn head_frame(&mut self, scale: f32, store: &Store, avatars: &mut Avatars, fx: &mut Fx<World>) -> Option<HeadFrame> {
        let now = crate::motion::spring::now();
        let mut p = store.settings.profile.clone();
        // 群聊里要分清谁在说话：头像行一直开着
        let group = store.settings.group(self.group);
        p.show |= group.is_some();
        let h = &mut self.heads;
        if p.show != h.on {
            let was = h.since;
            h.on = p.show;
            h.since = now;
            if p.show {
                h.height.retarget(1.0, now, OPEN_SEC, 0.0);
                h.wave = LOAD_WAVE_FRAMES;
                // 退场到一半又打开：从此刻的进度接着放（由进度反推出发时刻）
                for m in &mut self.messages {
                    let v = progress(m.head.at, false, was, now, 0.0);
                    m.head.at = (v > 0.0).then(|| now - f64::from(unease(v) * SLIDE_SEC));
                }
            } else {
                h.height.retarget(0.0, now, CLOSE_SEC, CLOSE_DELAY);
            }
        }
        let h = &mut self.heads;
        h.shape = p.shape;
        for role in [Role::User, Role::Assistant] {
            let name = h.bot_name.clone().filter(|_| role == Role::Assistant).unwrap_or_else(|| display_name(&p, role));
            if h.names[slot(role)] != name {
                h.names[slot(role)] = name;
            }
        }
        let k = h.height.value(now);
        if !h.height.done(now) {
            self.head_pending = true;
        }
        if k <= 0.0 && !h.on {
            return None;
        }
        let shape = h.shape;
        let roles = [Role::User, Role::Assistant];
        let arts = roles.map(|r| avatars.art(r, AVATAR, scale, shape, fx));
        let ready = [0, 1].map(|i| avatars.ready(roles[i], arts[i].as_deref(), shape));
        let members = group.map_or(Vec::new(), |g| {
            g.members
                .iter()
                .filter_map(|&id| store.settings.character(id))
                .map(|c| {
                    let path = if c.avatar.is_empty() { p.bot_avatar.clone() } else { c.avatar.clone() };
                    avatars.show_member(c.id, path, fx);
                    let name: Str = match c.name.trim() {
                        "" => tr("未命名").into(),
                        n => n.chars().filter(|c| !c.is_control()).take(NAME_MAX_CHARS).collect::<String>().into(),
                    };
                    (c.id, name, avatars.member_art(c.id, AVATAR, scale, shape, fx))
                })
                .collect()
        });
        let h = &self.heads;
        Some(HeadFrame {
            k: HEIGHT_EASE.eval(k.clamp(0.0, 1.0)).min(1.0),
            shape,
            on: h.on,
            since: h.since,
            names: h.names.clone(),
            arts,
            ready,
            members,
            color: if crate::theme::chat_on_sky() { crate::theme::sky_ink() } else { { let t = crate::theme::current_theme(); crate::util::mix(t.text, t.head, 0.3) } },
            // 没给对齐的方式（交接关着）时同以前：缩放途中按终点的比例
            snap: fx.pane().snap_by().unwrap_or_else(|| Snap::grid(fx.pane().glyph_zoom().target().unwrap_or(scale))),
        })
    }

    /// 打开显示后的“刚打开”几帧倒数（抽屉盖着时不倒数）
    pub(in crate::view) fn step_head_wave(&mut self, hold: bool) {
        if self.heads.wave > 0 && !hold {
            self.heads.wave -= 1;
            self.head_pending = true;
        }
    }

    /// 头像行的开始时机：正文在加载时与这条消息的第一个字同一时刻（字排进加载的波以后才知道，见 load_front.rs），
    /// 几条消息的头像与各自的正文一起、按先看到的先出来；刚打开显示时一屏消息自上而下错开；
    /// 头像行自己还在视口之外（整条在保留区里预先排版的，或只露出了下面一截正文）先不开始，等滚进来再播
    #[allow(clippy::too_many_arguments)]
    pub(in crate::view) fn head_gate(&self, i: usize, offset_px: f32, vh: f32, gen: u64, body: LoadGate, hold_load: bool, now: f64) -> LoadGate {
        let m = &self.messages[i];
        if m.head.at.is_some() {
            return LoadGate { hold: false, delay: 0.0 };
        }
        // 刚发出的提问带着附件：头像跟着附件出来，不等文字（附件还在等缩略图时正文也拦着，下面一起等）
        if let Some(t) = m.attach_in.filter(|t| t.is_finite() && *t > now - HEAD_SYNC_SEC) {
            return LoadGate { hold: false, delay: t - now };
        }
        if body.hold {
            return body;
        }
        if m.measured_height(gen).is_none() {
            return LoadGate { hold: true, delay: 0.0 };
        }
        let top = self.hidx.top_at(i) - offset_px;
        let offscreen = top + AVATAR <= 0.0 || top >= vh;
        if hold_load || offscreen {
            return LoadGate { hold: true, delay: 0.0 };
        }
        // 正文在加载：跟着第一个字。还没排上就先等（排上的那一帧之后就有时刻了）；没有字的消息（只有附件）不等
        if (m.role == Role::User || m.restored) && !m.text.is_empty() && !m.attach_only() {
            if let Some(t) = m.rise_began().filter(|t| *t > now - HEAD_SYNC_SEC) {
                return LoadGate { hold: false, delay: t - now };
            }
            if m.rise_fresh() || m.rise_waiting() {
                return LoadGate { hold: true, delay: 0.0 };
            }
        }
        let delay = if self.heads.wave > 0 && vh > 0.0 { f64::from((top / vh).clamp(0.0, 1.0) * CASCADE) } else { 0.0 };
        LoadGate { hold: false, delay }
    }

    /// 这条消息带不带头像与名字：前一条（正在收起删除的不算）是同一个角色发的就不带。
    /// 写了不显示名字（`<no_name>`）的回复算另一个人在说话
    pub(in crate::view) fn head_solo(&self, i: usize) -> bool {
        let m = &self.messages[i];
        !self.messages[..i].iter().rev().find(|p| p.collapse.is_none()).is_some_and(|p| p.role == m.role && p.nameless == m.nameless && p.speaker == m.speaker)
    }
}

impl HeadFrame {
    /// 说这条消息的群聊成员
    fn member(&self, m: &Message) -> Option<&(u64, Str, Option<Rc<ArtSet>>)> {
        (m.role == Role::Assistant && m.speaker != 0).then(|| self.members.iter().find(|f| f.0 == m.speaker)).flatten()
    }

    /// 这条消息上方的名字与头像：群聊成员的，或设置里（这个对话的角色卡）的
    fn face(&self, m: &Message) -> (&Str, Option<&Rc<ArtSet>>) {
        match self.member(m) {
            Some((_, name, art)) => (name, art.as_ref()),
            None => (&self.names[slot(m.role)], self.arts[slot(m.role)].as_ref()),
        }
    }
}

/// 一条消息的头像行这一帧的样子（见 step_head）
#[derive(Clone, Copy)]
pub(in crate::view) struct HeadPose {
    /// 行高：对齐到设备像素的，与舍掉的零头（正文与后面的消息按它补上。带着小数的话正文的框按亚像素挪、字却按整像素行画，
    /// 展开收起时字在框里一颤一颤的）
    h: f32,
    pub(in crate::view) rem: f32,
    /// 展开 / 收起途中这一行还不够高：裁在行内，不压到下面的正文
    clipped: bool,
    /// 接连发的消息收起头像行时随高度一起淡掉
    fade: f32,
    /// 入场开始的时刻与此刻（视图时钟）；还没开始、正在退场时没有
    enter: Option<(f64, f64)>,
    /// 正在退场：头像、名字此刻的进度
    out: Option<(f32, f32)>,
    /// 接连发的消息收起头像行时飘走了多久（秒）
    gone: Option<f32>,
    /// 还等着正文的第一个字排上
    waits: bool,
}

/// 一条消息上方的头像行推进一步：高度随开关展开 / 收起，头像与名字各自入场 / 退场。不随动画改变正文的布局。
/// solo 见 head_solo；不带的完全收起后返回 None
pub(in crate::view) fn step_head(m: &mut Message, now: f64, h: &HeadFrame, gate: LoadGate, solo: bool, pending: &mut bool) -> Option<HeadPose> {
    let art = h.face(m).1;
    let look = art.map(|a| a.look);
    // 第一次排时直接定下来；之后变了才展开 / 收起（正在收起删除的保持原样，跟着整条一起收）
    let target = if solo { 1.0 } else { 0.0 };
    let fold = m.head.solo.get_or_insert(Tween::rest(target, HEIGHT_EASE));
    if m.collapse.is_none() && fold.target() != target {
        if solo {
            // 飘走途中又要带上：从头入场
            if m.head.gone.take().is_some() {
                m.head.at = None;
            }
            fold.retarget(target, now, OPEN_SEC, 0.0);
        } else {
            // 头像、名字已经出来了的先飘走，高度晚一点收（见 LEAVE_HOLD）；还没出来的直接收
            let shown = m.head.at.is_some_and(|at| at <= now) && fold.value(now) >= 1.0;
            m.head.gone = shown.then_some(now);
            fold.retarget(target, now, CLOSE_SEC, if shown { LEAVE_HOLD } else { 0.0 });
        }
    }
    let rows = fold.value(now).clamp(0.0, 1.0);
    let still = fold.done(now);
    *pending |= !still;
    if rows <= 0.0 && fold.target() <= 0.0 {
        // 收起了：下次再带上头像时从头入场
        m.head.at = None;
        m.head.gone = None;
        return None;
    }
    let shown = fold.target() > 0.0;
    // 头像还在读入或重画：先不开始，画好了再用新图入场
    if h.on && !gate.hold && (h.ready[slot(m.role)] || h.member(m).is_some_and(|f| f.2.is_some())) && shown {
        match m.head.at {
            None => {
                m.head.at = Some(now + gate.delay);
                m.head.look = look;
            }
            // 换了头像：入场已经放完的重播一次；还在放的直接换上新图接着放，不从头再来。只换了形状的不重播，圆角自己过渡
            Some(at) if m.head.look != look => {
                let same_image = m.head.look.map(|l| l.0) == look.map(|l| l.0);
                if now >= at + ENTER_SEC && !same_image {
                    m.head.at = Some(now);
                }
                m.head.look = look;
            }
            Some(_) => {}
        }
    }
    // 名字比头像晚一个错峰间隔出发（关闭时一起退）
    let out = (!h.on).then(|| (progress(m.head.at, false, h.since, now, 0.0), progress(m.head.at, false, h.since, now, NAME_LAG)));
    *pending |= out.is_some_and(|(a, n)| a > 0.0 || n > 0.0);
    let k = h.k * rows;
    let full = k * HEAD_BLOCK;
    let height = h.snap.round_len(full);
    let gone = m.head.gone.map(|at| (now - at).max(0.0) as f32);
    Some(HeadPose {
        h: height,
        // 只有展开 / 收起途中要补：停着时补上的话，比例不是整数时每行都舍掉一点（34 逻辑像素在 1.331 倍是 45.25 设备像素），
        // 后面的消息一条条攒着往下挪，停在半像素上发虚；页面缩放一开头头像行改按目标比例取整，零头一下子冒出来，整列跳一截
        rem: if still { 0.0 } else { full - height },
        // 飘走的不裁：往上飘出这一行，高度收起时已经淡得看不见了
        clipped: k < 1.0 && gone.is_none(),
        gone,
        fade: rows,
        enter: m.head.at.filter(|_| h.on).map(|at| (at, now)),
        out,
        waits: h.on && m.head.at.is_none() && shown && m.rise_began().is_none(),
    })
}

/// 头像行写进表里
pub(in crate::view) fn head(ui: &mut Ui<World>, h: &HeadFrame, p: &HeadPose, m: &Message, resync: &Rc<Cell<bool>>) {
    let side = usize::from(m.role == Role::User);
    let frame = block().w_full().fixed().h(p.h);
    let frame = ui.styled(if p.clipped { frame.hidden() } else { frame });
    if p.waits {
        // 正文的第一个字排上了（排上的那一帧表没有重写）：叫醒
        let (unstarted, resync) = (m.rise_watch(), resync.clone());
        ui.watch(move |_| {
            if unstarted() {
                return Watch::Still;
            }
            resync.set(true);
            Watch::Rewrite
        });
    }
    // 抽屉里的条目：从外侧滑进来、同时淡入（助手那边自左侧，用户那边自右侧）。重播的换一个键，从头入场
    let outer = if side == 1 { ITEM_SHIFT } else { -ITEM_SHIFT };
    let slide = |ui: &mut Ui<World>, key: u64, v: f32, lag: f64, f: &mut dyn FnMut(&mut Ui<World>)| {
        let (skin, at) = match p.enter {
            Some((at, _)) if p.gone.is_some() => (&LEAVES, at.to_bits()),
            Some((at, _)) => (&SLIDES, at.to_bits()),
            None => (&STAYS, 0),
        };
        ui.node(skin, key ^ at << 1, |ui| {
            if let Some(e) = p.gone.map(|t| leave_progress(t, lag)) {
                ui.shift(0.0, -LEAVE_RISE * e);
                ui.opacity(1.0 - e);
                ui.haze(LEAVE_BLUR * e);
                f(ui);
                return;
            }
            match p.enter {
                Some((at, now)) if now < at + ENTER_SEC => ui.come(outer, 0.0, 0.0, (at + lag - now).max(0.0) as f32),
                Some(_) => {}
                None => {
                    ui.shift(outer * (1.0 - v), 0.0);
                    ui.opacity(v);
                }
            }
            f(ui);
        });
    };
    let (face_v, name_v) = p.out.unwrap_or_default();
    ui.node(frame, 0, |ui| {
        ui.node(&ROW[side], 0, |ui| {
            ui.opacity(p.fade);
            // 名字先画、头像盖在上面（晚出发的名字滑过头像底下）：两边都靠外侧排，用户那边头像在右，助手那边反过来
            // 飘走时名字先走、头像跟上：入场倒过来
            let (name_lag, face_lag) = if p.gone.is_some() { (0.0, NAME_LAG) } else { (NAME_LAG, 0.0) };
            if !m.nameless {
                let (name, ink) = (h.face(m).0, ui.ink(h.color));
                slide(ui, 0, name_v, name_lag, &mut |ui| ui.text_ink(&PLAIN, &NAME, name, ink));
            }
            let (art, shape) = (h.face(m).1.cloned(), h.shape);
            let wall = silky_flat::ease::secs(silky_flat::now());
            if morphing(art.as_ref(), wall) {
                ui.again();
            }
            // 字的糊由引擎按 haze 画，头像是自己画的图：同样糊开
            let blur = p.gone.map_or(0.0, |t| LEAVE_BLUR * leave_progress(t, face_lag));
            slide(ui, 1, face_v, face_lag, &mut |ui| {
                let art = art.clone();
                ui.draw(&FACE, 0, move |d, w| paint_avatar_blurred(w, d.bounds, d.exact, art.as_ref(), shape, wall, blur));
            });
        });
    });
}

static PLAIN: Skin = block();
/// 助手的头像在左、用户的在右
static ROW: [Skin; 2] = {
    const R: Skin = row().pin(0.0, 0.0, ANY, 0.0).h(AVATAR).center().gap(NAME_GAP).end();
    [R.reversed(), R]
};
static SLIDES: Skin = block().fixed().slide(SLIDE_SEC, Curve::new(DRAWER_EASE.x1, DRAWER_EASE.y1, DRAWER_EASE.x2, DRAWER_EASE.y2));
static STAYS: Skin = block().fixed();
static LEAVES: Skin = block().fixed().hazy();
static FACE: Skin = block().size(AVATAR, AVATAR).fixed();
static NAME: Type = ty(NAME_SIZE, Ink::NONE).line(NAME_LINE).bold().family(2).single();

/// 头像（lag 0）或名字（lag NAME_LAG）此刻入场的进度 0..1（已按抽屉的曲线缓动，不透明度与位移共用）。
/// 打开时从 at + lag 起沿 DRAWER_EASE 走 SLIDE_SEC；关闭后与抽屉收起一样：从关闭那一刻的值出发、没有延迟，
/// 沿同一条曲线回到 0，时长按要走的距离缩短（见 tween.rs）。头像和名字一起退
fn progress(at: Option<f64>, on: bool, since: f64, now: f64, lag: f64) -> f32 {
    let Some(at) = at else { return 0.0 };
    let d = f64::from(SLIDE_SEC);
    let open = |t: f64| DRAWER_EASE.eval(((t - at - lag) / d).clamp(0.0, 1.0) as f32).clamp(0.0, 1.0);
    if on {
        return open(now);
    }
    let from = open(since);
    if from <= 0.0 {
        return 0.0;
    }
    let t = ((now - since).max(0.0) / (d * f64::from(from))).min(1.0) as f32;
    (from * (1.0 - DRAWER_EASE.eval(t).clamp(0.0, 1.0))).max(0.0)
}

/// 飘走了 t 秒、晚出发 lag 秒的那一个此刻的进度 0..1（先快后慢，同发出去的附件卡片）
fn leave_progress(t: f32, lag: f64) -> f32 {
    Curve::EASE_OUT.eval(((t - lag as f32) / LEAVE_SEC).clamp(0.0, 1.0)).clamp(0.0, 1.0)
}

/// progress 打开时的反函数：值为 v 时已走过的时间比例（退到一半又打开，从此刻的值接着走）
fn unease(v: f32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        if DRAWER_EASE.eval(mid) < v { lo = mid } else { hi = mid }
    }
    hi
}

#[cfg(test)]
mod tests {
    use super::{display_name, name_config, progress, unease, AVATAR, ENTER_SEC, HEAD_BELOW, NAME_GAP, NAME_LAG, NAME_LINE, NAME_MAX_CHARS, NAME_SIZE, SLIDE_SEC};
    use crate::data::store::ProfileSettings;
    use crate::text::message::Role;

    /// 打开：沿抽屉的曲线走到 1，名字晚一步；关闭：从此刻的值单调退回 0，不先跳到落定
    #[test]
    fn progress_slides_in_and_out_like_the_drawer() {
        assert_eq!(progress(None, true, 0.0, 5.0, 0.0), 0.0);
        let mut last = -1.0;
        for i in 0..=70 {
            let v = progress(Some(0.0), true, 0.0, f64::from(i) * 0.01, 0.0);
            assert!(v >= last && (0.0..=1.0).contains(&v));
            last = v;
        }
        assert_eq!(progress(Some(0.0), true, 0.0, f64::from(SLIDE_SEC), 0.0), 1.0);
        assert!(progress(Some(0.0), true, 0.0, 0.15, 0.0) > 0.6, "前段迅速");
        assert!(progress(Some(0.0), true, 0.0, 0.15, NAME_LAG) < progress(Some(0.0), true, 0.0, 0.15, 0.0));
        assert_eq!(progress(Some(0.0), true, 0.0, ENTER_SEC, NAME_LAG), 1.0);
        let mid = progress(Some(0.0), true, 0.0, 0.1, 0.0);
        assert!((progress(Some(0.0), false, 0.1, 0.1, 0.0) - mid).abs() < 1e-5, "反向不跳变");
        let mut last = 2.0;
        for i in 0..=70 {
            let v = progress(Some(0.0), false, 0.1, 0.1 + f64::from(i) * 0.01, 0.0);
            assert!(v <= last);
            last = v;
        }
        assert_eq!(last, 0.0);
        // 退到一半又打开：由此刻的值反推出发时刻，接着走不跳
        let at = 1.0 - f64::from(unease(0.4) * SLIDE_SEC);
        assert!((progress(Some(at), true, 0.0, 1.0, 0.0) - 0.4).abs() < 1e-3);
    }

    /// 名字的逐字入场（视觉小说名牌沿用）位移收在头像行之内
    /// 接连发的消息收起头像行：头像、名字先飘走，高度晚 LEAVE_HOLD 才收；飘走途中不裁，收完一起清掉
    #[test]
    fn folding_floats_the_head_away_before_closing() {
        use super::{step_head, HeadFrame, LEAVE_HOLD, LEAVE_SEC};
        let mut m = crate::text::message::Message::restored(1, Role::Assistant, "hi");
        let h = HeadFrame::test(1.0);
        let gate = crate::view::chat::render::LoadGate { hold: false, delay: 0.0 };
        let mut pending = false;
        let full = step_head(&mut m, 0.0, &h, gate, true, &mut pending).unwrap();
        assert!(m.head.at.is_some() && full.gone.is_none());
        let t0 = 2.0;
        step_head(&mut m, t0, &h, gate, true, &mut pending);
        let p = step_head(&mut m, t0, &h, gate, false, &mut pending).unwrap();
        assert_eq!(p.gone, Some(0.0));
        let mid = step_head(&mut m, t0 + f64::from(LEAVE_HOLD) * 0.9, &h, gate, false, &mut pending).unwrap();
        assert_eq!(mid.h, full.h, "飘走的头一段高度不动");
        assert!(!mid.clipped, "飘走时不裁");
        let late = step_head(&mut m, t0 + f64::from(LEAVE_HOLD + LEAVE_SEC * 0.5), &h, gate, false, &mut pending).unwrap();
        assert!(late.h < full.h, "飘到一半高度已经在收");
        assert!(step_head(&mut m, t0 + 3.0, &h, gate, false, &mut pending).is_none());
        assert!(m.head.at.is_none() && m.head.gone.is_none(), "收完：下次再带上时从头入场");
    }

    #[test]
    fn name_config_stays_inside_head_row() {
        let c = name_config();
        assert!(-c.shift_em * NAME_SIZE <= NAME_GAP);
        assert!(c.rise_em * NAME_SIZE <= (AVATAR - NAME_LINE) * 0.5 + HEAD_BELOW);
    }

    #[test]
    fn names_fall_back_to_defaults() {
        let mut p = ProfileSettings::default();
        assert_eq!(display_name(&p, Role::Assistant).as_ref(), "Silky");
        p.user_name = "  小\u{7}明 \n".into();
        assert_eq!(display_name(&p, Role::User).as_ref(), "小明");
        p.bot_name = "x".repeat(100);
        assert_eq!(display_name(&p, Role::Assistant).chars().count(), NAME_MAX_CHARS);
    }
}
