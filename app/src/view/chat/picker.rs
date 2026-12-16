//! 选取复制、文件预览：盖在整个窗口上的一张卡片。像设置抽屉那样弹出（见 drawer.rs）：卡片自右侧滑进来，底下的界面随之虚化、变暗，
//! 卡片里的标题、正文、按钮错峰滑入、淡入；收起时同一条曲线退回右侧，条目一齐退场。来回切换从此刻的位置接着走。
//! 玻璃开着时卡片是一块玻璃（与删除确认卡片同一种材质），关着时是主题的面板色。预览图片时没有卡片：图直接浮在虚化的界面上

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use silky_flat::*;
use silky_flat::{block, col, row, ty, DragPhase, Edit, EditLook, Flat, Ink, Shadow, Skin, Step, Type, Ui, ROUND};

use super::input_view::flash;
use crate::data::outfile;
use crate::data::store::Surface;
use crate::gpu::{paint_glass_fill, GlassLook};
use crate::i18n::{tr, trf};
use crate::motion::spring::now;
use crate::theme::{current_theme, look, pick_fill, pick_rise};
use crate::util::snap_px;
use crate::view::widgets::{self, ink::*, kit::PLAIN};
use crate::view::settings::services_panel::hold_busy;
use crate::view::widgets::depth::overlay_backdrop;
use crate::view::widgets::drawer::{Drawer, ITEM_SHIFT};
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::widgets::panel_scroll::PanelScroll;
use crate::view::widgets::slide_bar::Press;
use crate::view::World;

/// 卡片的圆角与内边距
const RADIUS: f32 = 20.0;
const PAD: f32 = 20.0;
/// 预览图片时图离窗口边缘至少多远、底下说明条那一行占多高
const LIGHTBOX_MARGIN: f32 = 32.0;
const LIGHTBOX_CAPTION: f32 = 54.0;
/// 预览的图片、说明条入场时自下而上浮起的距离
const LIGHTBOX_RISE: f32 = 22.0;
const IMAGE_RADIUS: f32 = 14.0;
/// 说明条、按钮的高
const CAPTION_H: f32 = 40.0;
const BUTTON_H: f32 = 34.0;

/// 卡片是文件的预览时多出来的东西
struct Preview {
    name: Str,
    /// 图片画出来的样子（按卡片的大小做好）
    image: Option<Arc<Bitmap>>,
    /// 能交给浏览器预览的内容（网页、SVG、PDF）
    web: Option<Arc<Vec<u8>>>,
    /// 交给浏览器之后的结果
    note: Option<Str>,
    /// 正在存临时拷贝、交给浏览器：按钮换成“正在打开…”
    opening: bool,
    /// 图片还在后台解码：卡片里先空着，不显示文字区
    decoding: bool,
    _task: Option<Task<()>>,
}

pub(crate) struct Picker {
    pub(crate) flat: Flat<World>,
    drawer: Drawer,
    text: Edit,
    /// 与消息列表同一套滚动物理（见 panel_scroll.rs）
    scroll: PanelScroll,
    preview: Option<Preview>,
    /// 丢掉的预览图：下一步（见 step）交给 fx 放掉贴图
    trash: Vec<Arc<Bitmap>>,
    /// 复制按钮点下去的内缩回弹（同亮条点选的回弹）
    press: Option<Press>,
    button_scale: Rc<Cell<f32>>,
    sliding: bool,
    /// 屏上有东西（含收起途中的）
    shown: bool,
    /// 窗口的宽高与缩放
    room: (f32, f32, f32),
}

impl Picker {
    pub(crate) fn new(ui_family: Str, fx: &mut Fx<World>) -> Self {
        let flat = widgets::page(ui_family, view, fx.typesetter());
        flat.stepping(step);
        Self {
            flat,
            drawer: Drawer::new(),
            text: Edit::viewer(""),
            scroll: PanelScroll::new(),
            preview: None,
            trash: Vec::new(),
            press: None,
            button_scale: Rc::new(Cell::new(1.0)),
            sliding: false,
            shown: false,
            room: (0.0, 0.0, 1.0),
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.drawer.is_open()
    }

    fn set(&mut self, open: bool) {
        self.drawer.set_open(open, now());
        self.shown |= open;
    }

    /// 把 text 放在卡片上，可以拖选、全选
    pub(crate) fn open(&mut self, text: &str) {
        self.drop_preview();
        self.text = Edit::viewer(text);
        self.scroll = PanelScroll::new();
        self.set(true);
    }

    /// 键盘给卡片：方向键、全选、复制
    pub(crate) fn focus(&self, fx: &mut Fx<World>) {
        fx.later(|w, fx| {
            let (flat, id) = (w.picker.flat.clone(), w.picker.text.id());
            flat.focus_edit(id, w, fx);
        });
    }

    /// 预览回复里输出的文件：顶上是文件名。图片直接画出来，其余的按文字显示源码（不是文字的说一声）；
    /// 网页、SVG、PDF 多一个按钮，存一份临时拷贝交给系统的浏览器打开（应用里没有网页引擎）
    pub(crate) fn open_file(&mut self, name: &str, bytes: &[u8], fx: &mut Fx<World>) {
        let v = fx.pane().view_size();
        let sf = fx.pane().scale_factor();
        // 图片不放在卡片里：除去离窗口边缘的留白和底下的说明条，剩下的都给图
        let room = |v: Px, off: f32| ((f32::from(v) - 2.0 * LIGHTBOX_MARGIN - off).max(64.0) * sf) as u32;
        let (bw, bh) = (room(v.width, 0.0), room(v.height, LIGHTBOX_CAPTION));
        let is_image = outfile::is_image(name);
        let text = if is_image {
            String::new()
        } else {
            match std::str::from_utf8(bytes) {
                Ok(t) => t.to_owned(),
                Err(_) => trf("（不是文字，{} 字节，这里显示不了，可以保存下来用别的程序打开）", &[&bytes.len()]),
            }
        };
        self.open(&text);
        let web = outfile::web_viewable(name).then(|| Arc::new(bytes.to_vec()));
        // 图片在后台解码：几千像素的图在界面线程上解要上百毫秒，卡片滑进来的那一下就顿住。卡片先滑进来，图解好了再由糊变清地显出来
        let task = is_image.then(|| {
            let bytes = bytes.to_vec();
            let job = fx.bg(async move { crate::media::backdrop::fit_bytes(&bytes, bw, bh) });
            let post = fx.post();
            fx.spawn(async move {
                let r = job.await;
                post.send(move |w: &mut World, _| {
                    let Some(p) = w.picker.preview.as_mut() else { return;
                    };
                    p.decoding = false;
                    match r {
                        Ok(image) => p.image = Some(Arc::new(image)),
                        Err(e) => p.note = Some(trf("（这张图片显示不了：{}）", &[&e]).into()),
                    }
                });
            })
        });
        self.preview = Some(Preview { name: name.to_owned().into(), image: None, web, note: None, opening: false, decoding: is_image, _task: task });
    }

    /// 丢掉预览里画出来的图（贴图要在这一轮更新结束后放掉：先存着，下一步交给 fx，见 step）
    fn drop_preview(&mut self) {
        if let Some(image) = self.preview.take().and_then(|p| p.image) {
            self.trash.push(image);
        }
    }

    /// 预览的网页交给系统的浏览器：存一份临时拷贝（见 outfile::write_preview），打开它
    fn open_in_browser(&mut self, fx: &mut Fx<World>) {
        let Some(p) = self.preview.as_mut().filter(|p| !p.opening) else { return;
        };
        let (Some(bytes), Some(dir)) = (p.web.clone(), crate::data::store::preview_dir()) else { return;
        };
        let name = p.name.to_string();
        let job = fx.bg(async move { outfile::write_preview(&dir, &name, &bytes, crate::data::store::now_ms()) });
        p.note = None;
        p.opening = true;
        let started = Instant::now();
        let post = fx.post();
        p._task = Some(fx.spawn(async move {
            let r = job.await;
            // 写一份临时拷贝只要几毫秒：等“正在打开…”完整升起再换成结果
            hold_busy(started).await;
            post.send(move |w: &mut World, fx| {
                let note: Str = match r {
                    Ok(path) if fx.open_file(&path) => tr("已在浏览器中打开").into(),
                    Ok(_) => tr("这台设备上打不开，可以保存下来再看").into(),
                    Err(e) => trf("打不开：{}", &[&e]).into(),
                };
                if let Some(p) = w.picker.preview.as_mut() {
                    p.note = Some(note);
                    p.opening = false;
                }
            });
        }));
    }

    /// 收起：按抽屉的动画退场，退完才丢掉里面的（见 step）。退场途中不再接按键和点击，可以马上再打开
    pub(crate) fn close(&mut self, fx: &mut Fx<World>) {
        self.set(false);
        fx.later(|w, fx| w.picker_closed(fx));
    }

    /// 复制选中的字（没选中时全部）：卡片不收起，复制的字逐字变色
    fn copy(&mut self, fx: &mut Fx<World>) {
        let t = self.text.copy_out().to_owned();
        fx.set_clipboard_text(t);
    }
}

#[cfg(test)]
impl Picker {
    /// 卡片上放着的字
    pub(crate) fn text(&self) -> &str {
        &self.text.text
    }

    /// 文件预览的文件名（卡片放的是选取的字时为 None）
    pub(crate) fn preview_name(&self) -> Option<&str> {
        self.preview.as_ref().map(|p| p.name.as_ref())
    }
}

/// 每一帧：开合的时钟走一步，退完场丢掉里面的
fn step(w: &mut World, _: bool, fx: &mut Fx<World>) -> Step {
    let p = &mut w.picker;
    let wall = silky_flat::now();
    for image in p.trash.drain(..) {
        fx.free_image(image);
    }
    let v = fx.pane().view_size();
    let room = (f32::from(v.width), f32::from(v.height), fx.pane().scale_factor());
    let mut rewrite = std::mem::replace(&mut p.room, room) != room;
    let now = now();
    // 卡片只用前两组。落定那一帧仍要写入终值。
    let sliding = !p.drawer.panel_tween().done(now) || !p.drawer.item_tween(0).done(now) || !p.drawer.item_tween(1).done(now);
    let was_sliding = std::mem::replace(&mut p.sliding, sliding);
    rewrite |= sliding || was_sliding;
    if p.shown && !p.drawer.is_open() && !sliding {
        p.shown = false;
        p.drop_preview();
        p.text = Edit::viewer("");
        for image in p.trash.drain(..) {
            fx.free_image(image);
        }
        rewrite = true;
    }
    let scale = p.press.as_ref().and_then(|x| x.scale(wall));
    if scale.is_none() {
        p.press = None;
    }
    let scale = scale.unwrap_or(1.0);
    if p.button_scale.replace(scale) != scale {
        p.flat.repaint();
    }
    Step { rewrite, more: sliding || p.press.is_some() }
}

fn view(w: &World, ui: &mut Ui<World>) {
    let p = &w.picker;
    if !p.shown {
        return;
    }
    let now = now();
    let (k, open) = (p.drawer.progress(now), p.drawer.is_open());
    // 底下的界面随卡片滑入渐渐虚化、变暗（与抽屉同一套）；不能虚化时只压暗
    let backdrop = overlay_backdrop(k, p.room.2);
    let scrim = if backdrop.is_some() { Ink(0) } else { ui.ink(hsl(0.0, 0.0, 0.0, 0.35 * k)) };
    let scrim = ui.styled(SCRIM.fill(scrim));
    let g = GlassLook::of(&w.store.settings.glass, Surface::Card).map(|g| g.ink(current_theme().text));
    // 次要的字（字数、提示、关闭按钮）：玻璃透着底下的界面，主题的次要文字色在上面太淡，改从正文色调淡
    let faint = usize::from(g.is_some());
    let items = [p.drawer.item(0, now), p.drawer.item(1, now)];
    ui.node(scrim, 0, |ui| {
        if open {
            ui.block();
            ui.on_drag(|w, fx, d| {
                if d.phase == DragPhase::Start {
                    w.picker.close(fx);
                }
            });
        }
        if let Some(b) = backdrop {
            ui.draw(&COVER, 0, move |d, w| b.paint(d.bounds, w));
        }
        match p.preview.as_ref().filter(|x| x.image.is_some() || x.decoding) {
            Some(x) => lightbox(p, x, g, faint, items, ui),
            None => card(p, g, faint, k, items, ui),
        }
    });
}

/// 圆形的关闭按钮（卡片右上角、图片说明条的右端）
fn close_button(ui: &mut Ui<World>, faint: usize) {
    ui.node(&CLOSE, 9, |ui| {
        ui.on_press(|w, fx| w.picker.close(fx));
        if icon_shown(Icon::Close) {
            ui.icon(&CLOSE_ICON, Icon::Close as u32, CLOSE_TEXT[faint].ink);
        } else {
            ui.text(&PLAIN, &CLOSE_TEXT[faint], tr("关闭"));
        }
    });
}

/// 预览图片：不铺卡片，图浮在虚化的界面上，底下一条小小的说明条（文件名、关闭）。随进度自下而上浮起、淡入
fn lightbox(p: &Picker, x: &Preview, glass: Option<GlassLook>, faint: usize, items: [f32; 2], ui: &mut Ui<World>) {
    let (vw, _, sf) = p.room;
    let rise = |ui: &mut Ui<World>, v: f32| {
        ui.shift(0.0, snap_px(LIGHTBOX_RISE * (1.0 - v), sf));
        ui.opacity(v.clamp(0.0, 1.0));
    };
    ui.node(&LIGHTBOX, 1, |ui| {
        if let Some(image) = x.image.clone() {
            let s = image.size();
            let skin = ui.styled(block().size(s.width as f32 / sf, s.height as f32 / sf).appear());
            ui.node(&PLAIN, 0, |ui| {
                rise(ui, items[0]);
                ui.node(skin, 0, |ui| {
                    ui.delay(0.08);
                    ui.on_press(|_, _| {});
                    ui.draw(&COVER, 0, move |d, w| {
                        w.draw_image(d.bounds, Radii::all(Px(IMAGE_RADIUS)), image.clone(), [0.0, 0.0, 1.0, 1.0], 1.0);
                    });
                });
            });
        }
        let lines = usize::from(look().lines);
        let skin = ui.styled(CAPTION[usize::from(glass.is_some())][lines].max_w((vw - 48.0).max(120.0)));
        ui.node(skin, 1, |ui| {
            rise(ui, items[1]);
            ui.on_press(|_, _| {});
            if let Some(g) = glass {
                ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, CAPTION_H * 0.5));
            }
            ui.node(&NAME_BOX, 1, |ui| ui.text(&PLAIN, &NAME, &x.name));
            if let Some(n) = &x.note {
                ui.text(&FIXED, &SMALL[faint], n);
            }
            close_button(ui, faint);
        });
    });
}

fn card(p: &Picker, glass: Option<GlassLook>, faint: usize, k: f32, items: [f32; 2], ui: &mut Ui<World>) {
    let (vw, vh, sf) = p.room;
    let (w, h) = ((vw - 32.0).min(640.0), (vh - 64.0).min(540.0));
    // 卡片左缘到窗口右缘的距离：k = 0 时整张卡片在窗口外
    let travel = (vw + w) * 0.5;
    let (theme, lines) = (current_theme(), usize::from(look().lines));
    let skin = ui.styled(CARD[usize::from(glass.is_some())][lines].size(w, h));
    let item = |ui: &mut Ui<World>, v: f32| {
        ui.shift((1.0 - v) * ITEM_SHIFT, 0.0);
        ui.opacity(v.clamp(0.0, 1.0));
    };
    ui.node(skin, 1, |ui| {
        ui.shift(snap_px(travel * (1.0 - k), sf), 0.0);
        ui.on_press(|_, _| {});
        if let Some(g) = glass {
            ui.draw(&CARD_GLASS[lines], 0, move |d, w| paint_glass_fill(w, g, d.bounds, RADIUS));
        }
        ui.node(&HEAD_ROW, 1, |ui| {
            item(ui, items[0]);
            ui.node(&TITLES, 0, |ui| {
                // 标题：预览时是文件名，选取时是“选取文字”；下面一行小字是有多少字
                ui.text(&PLAIN, &TITLE, p.preview.as_ref().map_or(tr("选取文字"), |x| &x.name));
                ui.text(&PLAIN, &COUNT[faint], &trf("共 {} 字", &[&p.text.text.chars().count()]));
            });
            close_button(ui, faint);
        });
        // 正文不另铺一层底：和卡片的底连成一体
        ui.node(&BODY, 2, |ui| {
            item(ui, items[0]);
            if p.preview.as_ref().is_none_or(|x| !x.decoding) {
                let spec = EditLook { selected: ui.ink(theme.selected), rise: pick_rise(), flash: Some(flash), ..EditLook::new(&WORDS, &WORDS_BOX, &PLAIN) };
                // 选中的那几行底下铺一层强调色（页面自定义的“选中强调色”）
                let fill_ = pick_fill(&theme);
                let picked = look().pick_accent.then(|| -> Rc<dyn Fn(&mut Pane, Rect<Px>)> { Rc::new(move |w, b| w.draw_slab(Slab::new(b).fill(fill_).radii(Px(4.0)))) });
                ui.view_lines(&READER, 0, &p.text, &spec, p.scroll.driver(), picked, |w: &mut World| Some(&mut w.picker.text));
            }
        });
        ui.node(&FOOT, 3, |ui| {
            item(ui, items[1]);
            foot(p, glass, faint, ui);
        });
    });
}

/// 底下一行：提示与按钮
fn foot(p: &Picker, glass: Option<GlassLook>, faint: usize, ui: &mut Ui<World>) {
    let theme = current_theme();
    let picked = p.text.selection_range().filter(|r| !r.is_empty()).and_then(|r| p.text.text.get(r)).map(|t| t.chars().count());
    // 左下角：选中了多少字，或预览的结果（打开浏览器成功与否）
    let hint = match (p.preview.as_ref().and_then(|x| x.note.clone()), picked) {
        (Some(n), _) => n,
        (None, Some(n)) => trf("已选 {} 字", &[&n]).into(),
        _ => Str::default(),
    };
    ui.node(&HINT_BOX, 0, |ui| ui.swap_in(&PLAIN, &SMALL[faint], &hint, false));
    // 主按钮按强调色着色（玻璃开着时是着色的玻璃），次要按钮只描一圈。光标碰到、按下时底色不变；
    // 复制按钮点下去时底（实色或玻璃）绕中心缩进去再弹回，同亮条点选的回弹
    if let Some(x) = p.preview.as_ref().filter(|x| x.web.is_some()) {
        let label = if x.opening { &SECOND_BUSY[faint] } else { &SECOND_TEXT };
        ui.node(&SECOND[usize::from(look().lines)], 1, |ui| {
            ui.on_press(|w, fx| w.picker.open_in_browser(fx));
            ui.swap(&PLAIN, label, if x.opening { tr("正在打开…") } else { tr("在浏览器中预览") }, false);
        });
    }
    ui.node(&SECOND[0], 2, |ui| {
        ui.on_drag(|w, fx, d| {
            if d.phase == DragPhase::Start {
                w.picker.press = Some(Press::new());
            }
            fx.repaint_only(&w.picker.flat);
        });
        ui.on_press(|w, fx| w.picker.copy(fx));
        let tint = glass.map(|g| g.tint(theme.accent));
        let scale = p.button_scale.clone();
        ui.draw(&COVER, 0, move |d, w| {
            let k = scale.get();
            let inset = |v: Px| v * ((1.0 - k) * 0.5);
            let b = Rect::new(d.bounds.at() + Point::new(inset(d.bounds.width), inset(d.bounds.height)), d.bounds.size() * k);
            match tint {
                Some(g) => paint_glass_fill(w, g, b, BUTTON_H * 0.5),
                None => w.draw_slab(Slab::new(b).fill(theme.accent).radii(Radii::all(Px(f32::MAX)).clamped_to(b.size()))),
            }
        });
        let label = if picked.is_some() { tr("复制选中") } else { tr("全部复制") };
        ui.swap(&PLAIN, &MAIN_TEXT, label, false);
    });
}

// —— 样式 ——

static COVER: Skin = silky_flat::cover();
static FIXED: Skin = block().fixed();
const SCRIM: Skin = row().full().center().middle();

static LIGHTBOX: Skin = col().center().gap(14.0);
const CAPTION: [[Skin; 2]; 2] = {
    const C: Skin = row().h(CAPTION_H).pad_l(16.0).pad_r(5.0).round(ROUND).center().gap(10.0);
    const F: Skin = C.fill(PANEL);
    [[F, F.border(1.0, LINE)], [C, C]]
};
static NAME_BOX: Skin = block().grow().min_w(0.0);
static NAME: Type = ty(13.0, TEXT).medium().ellipsis();
/// 玻璃上的另一种
static SMALL: [Type; 2] = [ty(12.0, MUTED), ty(12.0, TEXT_SOFT)];
static CLOSE: Skin = row().size(30.0, 30.0).fixed().round(ROUND).center().middle().pointer();
static CLOSE_ICON: Skin = block().size(13.0, 13.0).fixed();
static CLOSE_TEXT: [Type; 2] = [ty(12.0, MUTED).line(16.0).single(), ty(12.0, TEXT_SOFT).line(16.0).single()];

const CARD: [[Skin; 2]; 2] = {
    const C: Skin = col().round(RADIUS).gap(14.0);
    const F: Skin = C.fill(SOLID).shadows(&[Shadow { ink: PICKER_SHADE, dx: 0.0, dy: 12.0, blur: 36.0, spread: 0.0, outer: false }]);
    [[F, F.border(1.0, LINE)], [C, C]]
};
/// 玻璃与卡片的外轮廓重合
static CARD_GLASS: [Skin; 2] = [block().inset(0.0), block().inset(-1.0)];
static HEAD_ROW: Skin = row().pad_xy(PAD, 0.0).pad_t(PAD).center().gap(12.0);
static TITLES: Skin = col().grow().min_w(0.0).gap(1.0);
static TITLE: Type = ty(15.0, TEXT).line(20.0).semibold().ellipsis();
static COUNT: [Type; 2] = [ty(12.0, MUTED).line(16.0), ty(12.0, TEXT_SOFT).line(16.0)];
static BODY: Skin = col().grow().min_h(0.0).margin_l(PAD - 8.0).margin_r(PAD - 8.0);
static READER: Skin = block().grow().min_h(0.0).scrolls().cursor(CursorKind::Text);
static WORDS_BOX: [Skin; 2] = [block().pad(10.0); 2];
static WORDS: Type = ty(13.5, TEXT).line(20.0);
static FOOT: Skin = row().pad_xy(PAD, 0.0).pad_b(PAD - 2.0).center().gap(8.0);
static HINT_BOX: Skin = block().grow().min_w(0.0);
static SECOND: [Skin; 2] = {
    const B: Skin = row().h(BUTTON_H).pad_xy(16.0, 0.0).fixed().round(ROUND).center().middle().pointer();
    [B, B.border(1.0, BUTTON_EDGE)]
};
static MAIN_TEXT: Type = BUTTON_TEXT;
static SECOND_TEXT: Type = BUTTON_TEXT.ink(TEXT);
static SECOND_BUSY: [Type; 2] = [BUTTON_TEXT.ink(MUTED), BUTTON_TEXT.ink(TEXT_SOFT)];
const BUTTON_TEXT: Type = ty(13.0, WHITE).medium();

#[cfg(test)]
#[test]
fn copy_bounce_repaints_without_rewriting() {
    use crate::data::store::Store;
    use silky_flat::platform::headless::Headless;
    use std::time::Duration;
    Headless::with_virtual_time(|| {
        let h = Headless::launch(Size::new(Px(720.), Px(640.)), 1., Duration::from_millis(16), |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let mut w = World::with_store(Store::blank(Vec::new()), fx);
                w.picker.open("测试回弹");
                let screen = Screen::new(w.picker.flat.clone());
                (w, screen)
            }).unwrap();
        });
        let ms = Duration::from_millis;
        h.run_for(ms(1600));
        let Some((_, _, rest)) = h.screenshot().ok() else { return };
        let at = h.look(|w: &World| {
            let e = w.picker.flat.engine().borrow();
            let row = e.rows().iter().enumerate().find(|(i, _)| e.text_of(*i) == tr("全部复制")).unwrap().1;
            let [x, y, width, height] = e.seen(row.id).unwrap();
            Point::new(Px(x + width * 0.5), Px(y + height * 0.5))
        });
        let down = silky_flat::profile::measure_writes(|| {
            h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at, mods: Mods::default(), clicks: 1 }));
            h.run_for(ms(32));
        });
        assert_eq!(down.tables, 0);
        let stats = silky_flat::profile::measure_writes(|| { h.run_for(ms(64)); });
        assert_eq!(stats.tables, 0);
        assert!(h.look(|w: &World| w.picker.button_scale.get()) < 0.95);
        assert!(h.screenshot().unwrap().2 != rest);
        assert_eq!(h.verify(0).unwrap().0, 0);
        h.run_for(ms(700));
        assert!(h.look(|w: &World| w.picker.press.is_none() && w.picker.button_scale.get() == 1.0));
        assert!(h.screenshot().unwrap().2 == rest);
    });
}
