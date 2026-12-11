//! 设置抽屉里的“对话框”卡片：回复、提问两种对话框各自的开关、颜色（色相、饱和度、明度）与透明度。更改即时写入 Store。
//! 滑块的轨道直接画出拖到各处会得到的颜色；文字颜色按对话框的深浅自动取深色或浅色（见 theme::text_on）

use silky_flat::*;
use silky_flat::{block, cover, row, ty, Drag, DragPhase, Ink, Skin, Ui};

use super::settings_panel::SettingsPanel;
use crate::data::store::{BoxStyle, Settings, Store};
use crate::i18n::tr;
use crate::theme::{current_theme, dark};
use crate::util::{alpha_linear, snap_px};
use crate::view::widgets::{ink::*, kit::*};
use crate::view::World;
use crate::view::widgets::icons::Icon;

const TRACK_H: f32 = 6.0;
/// 轨道上渐变的分段数
const TRACK_STEPS: usize = 48;

/// 这些滑块调的是谁：卡片里自上而下的回复、提问，以及页面自定义里的第几种颜色
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view) enum Who {
    Bot,
    User,
    Page(usize),
}

/// 对话框的一项可调参数
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view) enum Channel {
    Hue,
    Sat,
    Light,
    Alpha,
}

const CHANNELS: [Channel; 4] = [Channel::Hue, Channel::Sat, Channel::Light, Channel::Alpha];

impl Channel {
    fn label(self) -> &'static str {
        match self {
            Self::Hue => tr("色相"),
            Self::Sat => tr("饱和度"),
            Self::Light => tr("明度"),
            Self::Alpha => tr("不透明度"),
        }
    }

    /// 取值，归一到 0..1
    fn get(self, s: &BoxStyle) -> f32 {
        match self {
            Self::Hue => s.hue / 360.0,
            Self::Sat => s.sat,
            Self::Light => s.light,
            Self::Alpha => s.alpha,
        }
    }

    fn set(self, s: &mut BoxStyle, k: f32) {
        match self {
            Self::Hue => s.hue = (k * 360.0).round(),
            Self::Sat => s.sat = (k * 100.0).round() / 100.0,
            Self::Light => s.light = (k * 100.0).round() / 100.0,
            Self::Alpha => s.alpha = (k * 100.0).round() / 100.0,
        }
    }

    fn value(self, s: &BoxStyle) -> String {
        match self {
            Self::Hue => format!("{:.0}°", s.hue),
            _ => format!("{:.0}%", self.get(s) * 100.0),
        }
    }

    /// 把这一项拖到 k 时对话框的颜色（画轨道用）。色相、饱和度、明度的轨道不带透明度，颜色看得清
    fn sample(self, s: &BoxStyle, k: f32) -> Hsl {
        let mut v = *s;
        self.set(&mut v, k);
        if self != Self::Alpha {
            v.alpha = 1.0;
            // 明度在两头时色相、饱和度看不出来：这两条轨道按中等明度画
            if self != Self::Light {
                v.light = v.light.clamp(0.35, 0.7);
            }
            if self == Self::Hue {
                v.sat = v.sat.max(0.6);
            }
        }
        v.color()
    }
}

/// 调的是此刻外观（浅色 / 深色）的那一套颜色
fn style_of(st: &Settings, who: Who) -> BoxStyle {
    let dark = dark();
    match who {
        Who::Bot => st.bubble(true, dark),
        Who::User => st.bubble(false, dark),
        Who::Page(i) => st.page.palette(dark).get(i),
    }
}

fn style_mut(st: &mut Settings, who: Who) -> &mut BoxStyle {
    let dark = dark();
    match who {
        Who::Bot => st.bubble_mut(true, dark),
        Who::User => st.bubble_mut(false, dark),
        Who::Page(i) => st.page.palette_mut(dark).get_mut(i),
    }
}

pub(in crate::view) fn default_style(who: Who) -> BoxStyle {
    let d = Settings::default();
    style_of(&d, who)
}

#[derive(Default)]
pub(crate) struct BoxUi {
    /// 正在拖的滑块
    drag: Option<(Who, Channel)>,
}

fn who_index(who: Who) -> usize {
    match who {
        Who::Bot => 0,
        Who::User => 1,
        Who::Page(i) => 2 + i,
    }
}

/// 轨道：铺一条分隔线色的底（透明度那条透出它），再按段画出渐变，两头是圆的
fn paint_track(b: Rect<Px>, base: Hsl, sample: impl Fn(f32) -> Hsl, scale: f32, pane: &mut Pane) {
    let (x0, w, y, h) = (f32::from(b.left()), f32::from(b.width), f32::from(b.top()), f32::from(b.height));
    let at = |x: f32, r: f32| Rect::spanning(Point::new(Px(x), Px(y)), Point::new(Px(r), Px(y + h)));
    let r = Px(h * 0.5);
    pane.draw_slab(Slab::new(at(x0, x0 + w)).fill(base).radii(r));
    pane.draw_slab(Slab::new(at(x0, x0 + h)).fill(sample(0.0)).radii(r));
    pane.draw_slab(Slab::new(at(x0 + w - h, x0 + w)).fill(sample(1.0)).radii(r));
    let inner = (w - h).max(0.0);
    for i in 0..TRACK_STEPS {
        let l = snap_px(x0 + h * 0.5 + inner * i as f32 / TRACK_STEPS as f32, scale);
        let e = snap_px(x0 + h * 0.5 + inner * (i + 1) as f32 / TRACK_STEPS as f32, scale);
        if e > l {
            pane.draw_slab(Slab::new(at(l, e)).fill(sample((i as f32 + 0.5) / TRACK_STEPS as f32)));
        }
    }
}

impl SettingsPanel {
    fn toggle_user_box(store: &mut Store) {
        store.update_settings(|st| st.user_box = !st.user_box);
    }

    pub(in crate::view) fn update_style(who: Who, f: impl FnOnce(&mut BoxStyle), store: &mut Store) {
        store.update_section(|st| style_mut(st, who), f);
    }

    fn drag_channel(&mut self, who: Who, c: Channel, d: Drag, store: &mut Store, fx: &Fx<World>) {
        self.box_ui.drag = (d.phase != DragPhase::End).then_some((who, c));
        World::drag_appearance(store, fx, d.phase, |st| style_mut(st, who), |s| c.set(s, d.at.x.clamp(0.0, 1.0)));
    }
}

/// 一项的滑块：轨道直接画出拖到各处会得到的颜色
pub(super) fn channel(p: &SettingsPanel, who: Who, c: Channel, style: &BoxStyle, ui: &mut Ui<World>, kit: &Kit) {
    let style = *style;
    let s = Slide {
        id: 0x3_0000 | (who_index(who) as u64) << 8 | c as u64,
        label: c.label(), value: &c.value(&style), at: c.get(&style).clamp(0.0, 1.0), held: p.box_ui.drag == Some((who, c)), glass: false };
    let groove = |ui: &mut Ui<World>| {
        ui.draw(&TRACK, 0, move |d, w| {
            let b = d.bounds;
            let bar = Rect::new(Point::new(b.left(), b.top() + (b.height - Px(TRACK_H)) * 0.5), Size::new(b.width, Px(TRACK_H)));
            let scale = w.scale_factor();
            paint_track(bar, d.fill, |t| c.sample(&style, t), scale, w);
        });
    };
    kit.slider(ui, c as u64, &s, groove, move |w, fx, d| w.settings.drag_channel(who, c, d, &mut w.store, fx));
}

/// 一种对话框的颜色：一小块预览、四个滑块
fn box_style(p: &SettingsPanel, who: Who, st: &Settings, ui: &mut Ui<World>, kit: &Kit) {
    let style = style_of(st, who);
    let (title, sample) = match who {
        Who::Bot => (tr("AI 回复的颜色"), tr("AI 的回复")),
        // 页面自定义里的颜色有自己的一行（见 page_settings.rs），不走这里
        Who::User | Who::Page(_) => (tr("用户提问的颜色"), tr("你的提问")),
    };
    let theme = current_theme();
    let bg = style.color();
    let (fg, _) = theme.ink_on(bg);
    let border = if who == Who::Bot { alpha_linear(theme.input_bd, 0.85 * style.alpha) } else { Hsl::CLEAR };
    ui.node(&STACK, who_index(who) as u64, |ui| {
        ui.node(&TITLE_ROW, 0, |ui| {
            ui.text(&PLAIN, &ITEM, title);
            let (bg, border, fg) = (ui.ink(bg), ui.ink(border), ui.ink(fg));
            let skin = BUBBLE.fill(bg);
            let skin = ui.styled(if kit.lines() == 1 { skin.border(1.0, border) } else { skin });
            ui.node(skin, 1, |ui| ui.text_ink(&PLAIN, &BUBBLE_TEXT, sample, fg));
        });
        for c in CHANNELS {
            channel(p, who, c, &style, ui, kit);
        }
        let key = format!("box-reset-{}", who_index(who));
        let (label, act) = p.resets.act(&key);
        kit.pop_pill_line(ui, 1, style != default_style(who) || p.resets.shown(&key), 8, label, act, move |w, fx| {
            super::reset_act::reset(w, super::reset_act::settings_home, format!("box-reset-{}", who_index(who)), fx, move |w, _| SettingsPanel::update_style(who, |s| *s = default_style(who), &mut w.store))
        });
    });
}

pub(super) fn box_card(w: &World, ui: &mut Ui<World>, kit: &Kit, key: u64) {
    let (p, st) = (&w.settings, &w.store.settings);
    kit.page_card(ui, key, &PAGE_CARD, |ui| {
        kit.section(ui, Icon::Edit, tr("对话框"));
        ui.node(&SPREAD, 0, |ui| {
            ui.text(&PLAIN, &ITEM, tr("AI 回复显示在对话框里"));
            kit.toggle(ui, st.reply_box, |w, _| SettingsPanel::toggle_reply_box(&mut w.store));
        });
        ui.node(&SPREAD, 1, |ui| {
            ui.text(&PLAIN, &ITEM, tr("用户提问显示在对话框里"));
            kit.toggle(ui, st.user_box, |w, _| SettingsPanel::toggle_user_box(&mut w.store));
        });
        ui.text(&PLAIN, &HINT, tr("对话框随文字变长、换行平滑拉伸，删除时连框一起收起。关掉后文字直接铺在页面上。文字颜色按对话框的深浅自动选择"));
        for who in [Who::Bot, Who::User] {
            if kit.lines() == 1 {
                ui.leaf(&DIVIDER, who_index(who) as u64);
            }
            box_style(p, who, st, ui, kit);
        }
    });
}

static TRACK: Skin = cover().fill(LINE);
static TITLE_ROW: Skin = row().center().between().gap(8.0);
const BUBBLE: Skin = block().fixed().pad_xy(12.0, 5.0).round(16.0);
static BUBBLE_TEXT: silky_flat::Type = ty(12.5, Ink::NONE).line(17.0);
static DIVIDER: Skin = block().h(1.0).fill(LINE_SOFT);
