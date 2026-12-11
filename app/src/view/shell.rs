//! 整个窗口的一张表：背景、主界面（消息、顶栏、输入框）、视觉小说的帘幕、两侧抽屉与遮罩、盖在最上面的各页。
//! 这里只管摆放与先后，里面各块是各自的平表；每一帧该是什么样由根视图走好（见 root.rs 的 render），记在 Shell 里。
//! 抽屉开合的平移、淡化都按进度曲线求值（见 DrawerCurve）：别的都没变时不重写，逐帧重放到落定

use std::rc::Rc;
use std::time::Instant;

use silky_flat::ease::secs;
use silky_flat::*;
use silky_flat::{block, col, cover, row, ty, Flat, Paint, Skin, Type, Ui, ANY};

use super::chat::bar_drag;
use super::chat::diff_view::DiffSeat;
use super::widgets::{ink::*, kit::PLAIN};
use super::root::{DRAWER_INSET, DRAWER_RADIUS};
use super::settings::bg_settings::paint_frame;
use super::vn::{self, BgFrame, Stage, VideoSrc};
use super::widgets::depth::{self, Depth, DrawerCurve};
use super::widgets::drawer::Side;
use super::widgets::icons::{buttons_shown, icon_shown, Icon};
use super::ChatRoot;
use crate::consts::{CHAT_BLEED, TOP_BAR_H};
use crate::gpu::{paint_glass_fill, paint_glass_over, Custom, GlassLook, GlassShape};
use crate::i18n::tr;
use crate::theme::look;
use crate::util::{alpha_linear, mix};
use crate::MOBILE;

/// 这一帧的样子
pub(super) struct Shell {
    pub wall: Instant,
    /// 走好它的那一刻：下面的曲线从这时算起
    pub born: f64,
    pub scale: f32,
    pub safe: Insets<Px>,
    pub curve: DrawerCurve,
    /// 盖着整个窗口的一页（玻璃、工作台）滑进来时底下背离它的平移、虚化；完全盖住时底下不用画
    pub under: Depth,
    pub covered: bool,
    /// 玻璃页面与它滑入滑出的平移（按曲线求值，见 GlassPage::slide）
    pub glass_page: Option<(Flat<ChatRoot>, Motion)>,
    /// 工作台与它滑入滑出的平移（按曲线求值，见 Studio::slide）
    pub studio: Option<(Flat<ChatRoot>, Motion)>,
    pub chat_bg: Option<Rc<PageBg>>,
    pub chat_blur: Option<Custom>,
    pub stage: Option<Stage>,
    pub page_light: Option<Custom>,
    pub ghosts: Vec<(u64, Flat<ChatRoot>)>,
    pub chat: Flat<ChatRoot>,
    pub chat_layer: Motion,
    pub chat_h: Option<f32>,
    /// 消息被帘幕往下推开多少
    pub push: f32,
    /// 设置按钮此刻的水平位移、不透明度、图标蓝到几分（见 bar_drag.rs）
    pub slot: (f32, f32),
    pub blue: f32,
    pub mist: Option<Custom>,
    pub msg_mist: Option<(Custom, Custom)>,
    /// 抽屉多宽
    pub drawer_w: f32,
    /// 这一帧顺带不可见地画一遍的抽屉
    pub warm: Option<Side>,
    pub overlay: Option<Overlay>,
    /// 右边的改动对照（见 chat/diff_view.rs）；分栏时主界面右边让出它的宽度
    pub diff: Option<DiffSeat>,
    pub split: f32,
}

/// 遮罩与两侧面板
pub(super) struct Overlay {
    pub backdrop: Option<Custom>,
    pub scrim: Hsl,
    pub panels: [Option<Panel>; 2],
    /// 删除确认卡片从这里往右
    pub edge: f32,
}

pub(super) struct Panel {
    pub open: bool,
    pub slide: Motion,
    pub glass: Option<GlassLook>,
    pub bg: Option<Rc<PageBg>>,
    /// 背景图的圆角
    pub radius: f32,
}

/// 页面的背景：天空（与不透明度），或背景图连同视频、光影
pub(super) enum PageBg {
    Sky(Custom, f32),
    Image { frame: BgFrame, radius: f32, alpha: f32, video: Option<(VideoSrc, f32)>, light: Option<Custom> },
}

impl PageBg {
    fn paint(&self, b: Rect<Px>, pane: &mut Pane) {
        match self {
            Self::Sky(sky, fade) => pane.with_opacity(*fade, |w| sky.paint(b, w)),
            Self::Image { frame, radius, alpha, video, light } => {
                paint_frame(pane, frame.clone(), b, *radius, *alpha, true);
                if let Some((v, a)) = video {
                    v.paint(b, *radius, *a, pane);
                }
                if let Some(l) = light {
                    l.paint(b, pane);
                }
            }
        }
    }
}

impl Shell {
    /// 按两侧进度求值的一层，从此刻算起
    fn follow(&self, pose: impl Fn(f32, f32) -> Pose + 'static) -> Motion {
        self.late(&self.curve.motion(pose))
    }

    fn late(&self, m: &Motion) -> Motion {
        m.after(secs(silky_flat::now()) - self.born)
    }
}

type Pen<'f> = Ui<'f, ChatRoot>;

fn paints(ui: &mut Pen, st: &'static Skin, key: u64, c: Custom) {
    ui.draw(st, key, move |d, w| c.paint(d.bounds, w));
}

fn wash(ui: &mut Pen, st: &'static Skin, key: u64, c: Hsl) {
    ui.draw(st, key, move |d, w| w.draw_slab(Slab::new(d.bounds).fill(c)));
}

/// 按曲线走的一层
fn swept(ui: &mut Pen, key: u64, m: Motion, f: impl FnOnce(&mut Pen)) {
    ui.node(&COVER, key, |ui| {
        ui.sweep(m);
        f(ui);
    });
}

pub(super) fn view(r: &ChatRoot, ui: &mut Pen) {
    if let Some(s) = &r.shell {
        window_rows(r, s, ui);
    }
}

fn window_rows(r: &ChatRoot, s: &Shell, ui: &mut Pen) {
    let theme = crate::theme::current_theme();
    let bg = ui.ink(alpha_linear(theme.bg, theme.bg.a * look().page_alpha));
    let root = ui.styled(block().full().fill(bg));
    ui.node(root, 0, |ui| {
        // 桌面端点窗口任意处都聚焦输入框；移动端聚焦即弹出软键盘，只由输入框自己聚焦，点别处收起
        if MOBILE {
            ui.on_down(|_, fx| fx.pane().blur());
        }
        // 玻璃页面完全盖住时，底下的界面（背景虚化、舞台动态角色）不用画
        if !s.covered {
            under(r, s, ui);
        }
        // 拖着走、正融进输入框的设置按钮：盖在主界面的一切之上
        let (bar_theme, bar_glass) = r.top_bar_look();
        r.bar_drag.borrow().write(&bar_theme, bar_glass, s.wall, ui);
        if let Some((p, slide)) = &s.glass_page {
            swept(ui, 2, s.late(slide), |ui| ui.view(&COVER, 0, p));
        }
        if let Some((p, slide)) = &s.studio {
            swept(ui, 3, s.late(slide), |ui| ui.view(&COVER, 0, p));
        }
        ui.view(&COVER, 4, &r.picker.flat);
    });
}

/// 盖着整个窗口的页底下的一切
fn under(r: &ChatRoot, s: &Shell, ui: &mut Pen) {
    ui.node(&COVER, 0, |ui| {
        ui.shift(s.under.dx, 0.0);
        if let Some(bg) = s.chat_bg.clone() {
            ui.draw(&COVER, 0, move |d, w| bg.paint(d.bounds, w));
        }
        if let Some(b) = s.chat_blur.clone() {
            paints(ui, &COVER, 1, b);
        }
        if let Some(stage) = &s.stage {
            stage.stage(ui);
        }
        // 抽屉推开主界面的平移：对齐到像素的头像、开关按静止位置对齐、跟着连续地走。右边的改动对照跟着主界面一起走
        swept(ui, 3, s.follow(|l, r| Pose::new(Depth::new(l, r).dx, 0.0, 1.0)), |ui| {
            main(r, s, ui);
            diff(r, s, ui);
        });
        // 页面上的光影拿此刻的画面与天空比出遮挡（见 silky_sky 的 page.wgsl）：要在压暗之前画。
        // 抽屉展开时随景深淡出，避免平移与淡出期间消息阴影骤然加重
        if let Some(light) = s.page_light.clone() {
            swept(ui, 4, s.follow(|l, r| Pose::new(0.0, 0.0, 1.0 - Depth::new(l, r).p)), |ui| paints(ui, &COVER, 0, light));
        }
        if let Some(o) = &s.overlay {
            // brightness(.85)：铺满整个窗口、不随主界面平移。抽屉是离窗口边缘留有间隙的卡片，
            // 主界面平移后露出的那一条也要一样变暗，否则卡片外侧会透出一道更亮的白边
            swept(ui, 5, s.follow(|l, r| Pose::new(0.0, 0.0, Depth::new(l, r).p)), |ui| wash(ui, &COVER, 0, Depth::full().dim()));
            overlay(r, s, o, ui);
        }
        if let Some(side) = s.warm {
            let st = ui.styled(place(side, s.safe, s.drawer_w));
            ui.node(st, 7, |ui| {
                ui.opacity(0.0);
                content(r, side, ui);
            });
        }
    });
    if s.under.active() {
        ui.node(&COVER, 1, |ui| {
            ui.block();
            let blur = crate::gpu::glass_supported();
            if blur {
                paints(ui, &COVER, 0, depth::backdrop_draw(&s.under, s.scale));
            }
            wash(ui, &COVER, 1, if blur { s.under.dim() } else { s.under.scrim() });
        });
    }
}

/// 主界面始终按窗口原尺寸铺满，抽屉打开时只整体平移（见 depth.rs）：尺寸不变，抽屉动画期间不重新分行，
/// 上下左右也不会空出背景
fn main(r: &ChatRoot, s: &Shell, ui: &mut Pen) {
    let safe = s.safe;
    let st = ui.styled(col().full().pad_t(safe.top.0).pad_r(safe.right.0 + s.split).pad_b(safe.bottom.0).pad_l(safe.left.0));
    ui.node(st, 0, |ui| {
        ui.node(&REGION, 0, |ui| {
            ui.spot(r.vn.gauge(0));
            if let Some((under, _)) = s.msg_mist.clone() {
                paints(ui, &MIST_BAND, 0, under);
            }
            // 视觉小说的帘幕落下时，对话页被往下推开一点：裁在消息区里，不压到输入框上
            // 对白框展开期间按展开前的高度留着（连同裁切区：裁切区变了，消息列表也会重画）
            // 比对话区多出 CHAT_BLEED：消息列表平时不用这一段，工具栏要用时才放开（见 chat/render.rs）
            let clip = match s.chat_h {
                Some(h) => ui.styled(CHAT_CLIP.h(h + CHAT_BLEED)),
                None => &CHAT_CLIP_FREE,
            };
            ui.node(clip, 1, |ui| {
                ui.node(&COVER, 0, |ui| {
                    ui.shift(0.0, s.push);
                    // 被顶走的旧页叠在当前页之下，各自按位置平移消息区
                    for (id, g) in &s.ghosts {
                        swept(ui, *id, s.late(&s.chat_layer), |ui| ui.view(&COVER, 0, g));
                    }
                    swept(ui, 0, s.late(&s.chat_layer), |ui| ui.view(&COVER, 0, &s.chat));
                    swept(ui, 1, s.follow(|l, r| Pose::new(0.0, 0.0, 1.0 - depth::veil(Depth::new(l, r).p))), |ui| {
                        ui.view(&BAR_AT, 0, &r.bar_flat)
                    });
                });
            });
            if let Some((_, over)) = s.msg_mist.clone() {
                paints(ui, &MIST_BAND, 2, over);
            }
            if let Some(stage) = &s.stage {
                ui.node(&COVER_CUT, 3, |ui| {
                    stage.upper(ui);
                    ui.view(&COVER, 9, &r.vn_flat);
                });
            }
        });
        // 输入框画在帘幕之上：视觉小说页面里照常输入
        ui.node(&INPUT, 1, |ui| {
            // 帘幕在输入框底下的那一片先画：输入框周围的模糊盖在它上面
            if let Some(stage) = &s.stage {
                // 往上多盖 STITCH 压住消息区那一片的下缘：页面缩放途中两片的接缝不取整到像素，各自的边只盖住接缝那一像素的一部分，
                // 叠起来露出底下的对话页，成一道横线
                // 帘幕还没落到接缝那里时不多盖：那截没有帘幕，变暗层会叠两遍
                ui.node(if stage.down() { &COVER_STITCH } else { &COVER_CUT }, 0, |ui| stage.lower(ui));
            }
            // 消息渐隐的那段从对话区底边往上 BOTTOM_FADE - CHAT_BLEED 开始
            if let Some(mist) = s.mist.clone() {
                let st = ui.styled(block().pin(CHAT_BLEED - super::chat::render::BOTTOM_FADE, -safe.right.0, -safe.bottom.0, -safe.left.0));
                paints(ui, st, 1, mist);
            }
            ui.node(&INPUT_BOX, 2, |ui| {
                ui.spot(r.vn.gauge(1));
                ui.node(&PLAIN, 0, |ui| {
                    ui.sweep(s.follow(|l, r| Pose::new(0.0, 0.0, 1.0 - depth::text_fade(Depth::new(l, r).p))));
                    ui.view_fit(&PLAIN, 0, &r.input.flat);
                });
            });
        });
    });
}

/// 右边的改动对照：离窗口上下边与右边留出间隙，滑进来、滑出去交给按曲线求值的层
fn diff(r: &ChatRoot, s: &Shell, ui: &mut Pen) {
    let Some(d) = &s.diff else { return };
    let (safe, inset) = (s.safe, super::chat::diff_view::INSET);
    let at = ui.styled(block().pin(safe.top.0 + inset, safe.right.0 + inset, safe.bottom.0 + inset, ANY).w(d.w));
    swept(ui, 9, s.late(&d.slide), |ui| ui.view(at, 0, &r.diff.flat));
}

/// 抽屉卡片的位置：离窗口上下边与外侧边留出间隙（移动端再让开系统栏与刘海）
fn place(side: Side, safe: Insets<Px>, w: f32) -> Skin {
    let (top, bottom) = (safe.top.0 + DRAWER_INSET, safe.bottom.0 + DRAWER_INSET);
    match side {
        Side::Right => block().pin(top, safe.right.0 + DRAWER_INSET, bottom, ANY).w(w),
        Side::Left => block().pin(top, ANY, bottom, safe.left.0 + DRAWER_INSET).w(w),
    }
}

fn content(r: &ChatRoot, side: Side, ui: &mut Pen) {
    match side {
        Side::Right => ui.view(&COVER, 8, &r.settings.flat),
        Side::Left => ui.view(&COVER, 8, &r.history.flat),
    }
}

/// 遮罩、背景虚化与两侧面板。都按完全打开时的样子画，开合的进度交给按曲线求值的层
fn overlay(r: &ChatRoot, s: &Shell, o: &Overlay, ui: &mut Pen) {
    let fade = || s.follow(|l, r| Pose::new(0.0, 0.0, Depth::new(l, r).p));
    ui.node(&COVER, 6, |ui| {
        // 背景虚化（CSS 的 backdrop-filter）画在遮罩之下：模糊的是此前画好的主界面
        if let Some(b) = o.backdrop.clone() {
            swept(ui, 0, fade(), |ui| paints(ui, &COVER, 0, b));
        }
        // rgba(8,8,12,.35) 的遮罩，随抽屉进度淡入；点击空白处关闭
        swept(ui, 1, fade(), |ui| {
            ui.block();
            ui.on_down(|w, fx| {
                let at = fx.pane().pointer();
                // 点在顶栏按钮上：开合那一侧（另一侧随之收起）。编辑卡片开着时，点空白处只收起卡片
                if let Some(side) = w.bar_button_at(at) {
                    w.toggle_drawer(side, fx);
                } else if !w.close_history_card(fx) {
                    w.close_drawers(fx);
                }
            });
            wash(ui, &COVER, 0, o.scrim);
        });
        for (i, side) in [Side::Left, Side::Right].into_iter().enumerate() {
            if let Some(p) = &o.panels[i] {
                panel(r, s, p, side, ui);
            }
        }
        // 编辑卡片从对话抽屉此刻的右缘底下拉出：裁剪区只是定位与裁切用的容器，卡片旁边的空白照常点到遮罩上
        let st = ui.styled(block().pin(0.0, 0.0, 0.0, o.edge).hidden());
        ui.node(st, 2, |ui| ui.view(&COVER, 0, &r.history.cards));
    });
}

fn panel(r: &ChatRoot, s: &Shell, p: &Panel, side: Side, ui: &mut Pen) {
    let theme = crate::theme::current_theme();
    let at = place(side, s.safe, s.drawer_w);
    let key = side as u64 * 2 + 8;
    // 玻璃垫在面板底下一层：面板要裁切内容，玻璃的折射与投影要伸出去。抽屉的背景图垫在玻璃底下，由玻璃透出来
    if let Some(g) = p.glass {
        swept(ui, key, s.late(&p.slide), |ui| {
            let st = ui.styled(at);
            ui.node(st, 0, |ui| {
                if let Some(bg) = p.bg.clone() {
                    ui.draw(&COVER, 0, move |d, w| bg.paint(d.bounds, w));
                }
                ui.draw(&COVER, 1, move |d, w| paint_glass_fill(w, g.shadow(0.0), d.bounds, DRAWER_RADIUS));
            });
        });
    }
    swept(ui, key + 1, s.late(&p.slide), |ui| {
        let line = f32::from(u8::from(look().lines));
        let st = ui.styled(at.border(line, silky_flat::Ink::NONE).hidden());
        ui.node(st, 0, |ui| {
            ui.block();
            // 面板内的点击不落到遮罩，也不让根视图把焦点抢回聊天输入框；点在别处收起编辑卡片
            ui.on_down(|w, fx| {
                if w.history.asking() {
                    w.close_history_card(fx);
                }
                let focus = w.drawer_focus.clone();
                fx.pane().focus_unless_held(&focus);
            });
            // 不加大阴影：整块面板大小的高斯填充是抽屉动画期间最重的绘制（见 depth.rs），浮在遮罩上靠边框与底色区分
            let glassy = p.glass.is_some();
            let (edge, bg) = (if glassy { alpha_linear(theme.input_bd, 0.45) } else { theme.line }, alpha_linear(theme.panel, theme.panel.a * look().panel_alpha));
            let frame = ui.styled(block().inset(-line));
            ui.draw(frame, 0, move |d, w| {
                let bg = if glassy { Hsl::CLEAR } else { bg };
                w.draw_slab(Slab::new(d.bounds).fill(bg).radii(Px(DRAWER_RADIUS)).rim(Px(line)).rim_color(edge));
            });
            if let Some(bg) = p.bg.clone().filter(|_| !glassy) {
                ui.draw(&COVER, 1, move |d, w| bg.paint(d.bounds, w));
                if look().image_veil {
                    let (c, radius) = (alpha_linear(theme.image, look().image_veil_alpha), p.radius);
                    ui.draw(&COVER, 2, move |d, w| w.draw_slab(Slab::new(d.bounds).fill(c).radii(Px(radius))));
                }
            }
            content(r, side, ui);
            // 正在收起的面板不再接点击（里面的按钮不该在滑走的途中被点中），只把点在顶栏按钮上的交给按钮
            if !p.open {
                ui.node(&COVER, 9, |ui| {
                    ui.block();
                    ui.on_down(|w, fx| {
                        if let Some(side) = w.bar_button_at(fx.pane().pointer()) {
                            w.toggle_drawer(side, fx);
                        }
                    });
                });
            }
        });
    });
}

/// 顶栏
pub(super) fn bar(r: &ChatRoot, ui: &mut Pen) {
    if let Some(s) = &r.shell {
        bar_rows(r, s, ui);
    }
}

fn bar_rows(r: &ChatRoot, s: &Shell, ui: &mut Pen) {
    let (theme, glass) = r.top_bar_look();
    let head = ui.ink(theme.head);
    ui.node(&BAR, 0, |ui| {
        if look().hud {
            ui.node(&HUD, 0, |ui| ui.text_ink(&HUD_LINE, &HUD_TEXT, &r.hud.text(), head));
        }
        if !buttons_shown() {
            r.bar_buttons.iter().for_each(|c| c.set(None));
            return;
        }
        for (i, kind, label) in [(0, Icon::Menu, tr("对话")), (1, Icon::Sliders, tr("设置"))] {
            let base = BUTTON[usize::from(look().bright_bar && glass.is_none())];
            let st = ui.styled(if icon_shown(kind) { base.size(BUTTON_D, BUTTON_D) } else { base.h(BUTTON_D).pad_xy(BUTTON_D * 0.25, 0.0) });
            let ink = if i == 1 { ui.ink(mix(theme.head, theme.accent, s.blue)) } else { head };
            ui.node(st, 1 + i as u64, |ui| {
                let cells = r.bar_buttons.clone();
                ui.spot(move |x| {
                    cells[i].set(Some(x.at));
                    false
                });
                if i == 0 {
                    ui.on_press(|w, fx| w.toggle_drawer(Side::Left, fx));
                } else {
                    // 拖进输入框时空着、再从右边滑出一个新的
                    ui.shift(s.slot.0, 0.0);
                    ui.opacity(s.slot.1);
                    // 长按拿起来：拖进输入框添加附件（见 bar_drag.rs）。触屏上手指一碰就算按下，否则要等手势判定，
                    // 按住不放只会被判成长按（右键），拿不起来
                    ui.holds();
                    ui.on_down(|w, fx| {
                        if let Some(home) = w.bar_buttons[1].get() {
                            w.bar_drag.borrow_mut().press(fx.pane().pointer(), home, silky_flat::now());
                        }
                    });
                    // 拖了一圈又在按钮上松手：不打开设置
                    ui.on_press(|w, fx| {
                        if !w.bar_drag.borrow_mut().take_click() {
                            w.toggle_drawer(Side::Right, fx);
                        }
                    });
                }
                // 按钮底下的玻璃：消息滚到顶栏底下时从这里透出来
                if let Some(g) = glass {
                    ui.draw(&COVER, 0, move |d, w| {
                        paint_glass_over(w, g.shadow(0.5), d.bounds, |b| vec![GlassShape::new(b, 8.0).legible(0.6)])
                    });
                }
                if icon_shown(kind) {
                    ui.icon(&bar_drag::ICON, kind as u32, ink);
                } else {
                    ui.text_ink(&PLAIN, &bar_drag::LABEL, label, ink);
                }
            });
        }
    });
}

/// 视觉小说页面上的按钮（见 vn::buttons）
pub(super) fn vn_buttons(r: &ChatRoot, ui: &mut Pen) {
    if let Some(stage) = r.shell.as_ref().and_then(|s| s.stage.as_ref()) {
        ui.node(&COVER, 0, |ui| vn::buttons(stage, r, ui));
    }
}

// —— 样式 ——

static COVER: Skin = cover();
static COVER_CUT: Skin = cover().hidden();
/// 输入框底下那一片帘幕比输入框高出的一截（见 main）。帘幕片按下缘定位，多出来的这截与上面那一片画的是同一处，看不出来
const STITCH: f32 = 2.0;
static COVER_STITCH: Skin = block().pin(-STITCH, 0.0, 0.0, 0.0).hidden();
static REGION: Skin = block().grow().min_h(0.0).w_full();
static MIST_BAND: Skin = block().pin(ANY, 0.0, -CHAT_BLEED, 0.0).h(super::chat::render::BOTTOM_FADE);
const CHAT_CLIP: Skin = block().abs(0.0, 0.0).w_full().hidden_y();
static CHAT_CLIP_FREE: Skin = block().pin(0.0, ANY, -CHAT_BLEED, 0.0).w_full().hidden_y();
static BAR_AT: Skin = block().pin(0.0, 0.0, ANY, 0.0).h(TOP_BAR_H);
static INPUT: Skin = block().w_full();
static INPUT_BOX: Skin = block().w_full().hidden();

const BUTTON_D: f32 = 32.0;
static BAR: Skin = row().full().pad_xy(8.0, 0.0).center().between();
static HUD: Skin = row().pin(0.0, TOP_BAR_H + 56.0, ANY, TOP_BAR_H + 56.0).h_full().center().middle();
static HUD_LINE: Skin = block().hidden();
static HUD_TEXT: Type = ty(12.0, HEAD).single();
const BUTTON: [Skin; 2] = {
    const B: Skin = row().fixed().round(8.0).center().middle().pointer();
    static DOWN: Paint = Paint { fill: BAR_DOWN, ..B.paint };
    [B, B.press(&DOWN)]
};
