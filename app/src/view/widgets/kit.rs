//! 控件。都是写几行表的函数，没有自己的状态：滑块走到哪、亮条在哪、字换到哪一半都由引擎按行记着

use std::sync::Arc;

use silky_flat::*;
use silky_flat::{Bitmap, Curve, Fx, Pane, Px, Radii, Rect};

use super::ink::*;
use super::knob;
use crate::data::store::{EntryMotion, PageSettings, Surface};
use crate::gpu::{paint_glass_fill, paint_glass_rect, GlassLook};
use crate::i18n::tr;
use crate::theme::{bar_glass, bright_fill, control_glass, current_theme, glass, look, selected_bg_fill, selected_bg_glass};
use crate::view::settings::services_panel::Probe;
use crate::view::widgets::blur::glass_of;
use crate::view::widgets::drawer::DRAWER_EASE;
use crate::view::widgets::icons::{icon_shown, Icon, STAR};
use crate::view::widgets::slide_bar::paint_bright_rect;

/// 一段自己不带样式的字
pub(in crate::view) static PLAIN: Skin = block();
/// 横排里占满剩下的地方
pub(in crate::view) static FILL: Skin = block().grow().min_w(0.0);

/// 按钮上的事到哪一步
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view) enum Act {
    Idle,
    Busy,
    /// 刚做完
    Done,
}

/// 写表时用到的外观开关，每次写取一份
pub(in crate::view) struct Kit {
    page: PageSettings,
    control: Option<GlassLook>,
    card: Option<GlassLook>,
    field: Option<GlassLook>,
    bar: Option<GlassLook>,
    mark: Option<GlassLook>,
}

impl Kit {
    pub(in crate::view) fn now() -> Self {
        let g = glass();
        Self {
            page: look(),
            control: control_glass(),
            card: glass_of(&g, Surface::Card).map(|g| g.ink(current_theme().text)),
            field: glass_of(&g, Surface::SettingsInput),
            bar: bar_glass(),
            mark: selected_bg_glass(),
        }
    }

    pub(super) fn field_glass(&self) -> Option<GlassLook> {
        self.field
    }

    pub(in crate::view) fn lines(&self) -> usize {
        usize::from(self.page.lines)
    }

    /// 整块是一张卡片，内容变高变矮时平滑地伸缩
    #[track_caller]
    pub(in crate::view) fn card<A: 'static>(&self, ui: &mut Ui<A>, f: impl FnOnce(&mut Ui<A>)) {
        ui.node(&CARD_BOX, 0, |ui| self.panel(ui, &CARD, f));
    }

    /// 卡片（CARD、CARD_LOOSE）：常驻边框；选了玻璃时底换成玻璃。里面的按钮共用一条移动亮条
    #[track_caller]
    pub(in crate::view) fn panel<A: 'static>(&self, ui: &mut Ui<A>, skin: &'static [Skin; 2], f: impl FnOnce(&mut Ui<A>)) {
        ui.node(&skin[usize::from(self.card.is_some())], 0, |ui| {
            if let Some(g) = self.card {
                ui.draw(&CARD_GLASS, 0, move |d, w| paint_glass_fill(w, g, d.bounds, 8.0));
            }
            self.hover_bar(ui);
            f(ui);
        });
    }

    /// 长页面里的卡片（PAGE_CARD、PAGE_CARD_14）：卡片与里面的每一行滚进视口时各自入场，内容变高变矮时平滑伸缩
    #[track_caller]
    pub(in crate::view) fn page_card<A: 'static>(&self, ui: &mut Ui<A>, key: u64, skin: &'static [Skin; 2], f: impl FnOnce(&mut Ui<A>)) {
        ui.node(&CARD_BOX, key, |ui| self.panel(ui, skin, f));
    }

    /// 一行行（cell_alt）的亮条：光标所在的那一行亮起，换一行就滑过去，离开就淡出。bounce 的点下去往里缩一下再弹回。
    /// 与卡片里按钮的亮条、别的框里只跟光标的亮条交接（Rest::link）：划到“恢复默认”、划进下一个框都是一条亮条滑过去
    #[track_caller]
    pub(in crate::view) fn row_bar<A: 'static>(&self, ui: &mut Ui<A>, bounce: bool) {
        if !self.page.bright_bar {
            return;
        }
        let rest = Rest { fades: true, still: !bounce, alt: true, link: true, soft_entry: true, ..Rest::default() };
        ui.bar_with(if self.bar.is_some() { &BAR_GLASS } else { &ROW_BAR }, rest, self.bar.map(bright));
    }

    /// 当前这一块是一栏：光标碰到哪个按钮（cell），亮条就滑到哪；从别的框划过来的接着滑进来（Rest::link）
    #[track_caller]
    pub(in crate::view) fn hover_bar<A: 'static>(&self, ui: &mut Ui<A>) {
        if !self.page.bright_bar {
            return;
        }
        ui.bar_with(if self.bar.is_some() { &BAR_GLASS } else { &BAR }, Rest { link: true, soft_entry: true, ..Rest::default() }, self.bar.map(bright));
    }

    /// 小标题：图标与字
    #[track_caller]
    pub(in crate::view) fn section<A: 'static>(&self, ui: &mut Ui<A>, icon: Icon, title: &str) {
        ui.node(&SECTION, 0, |ui| {
            if icon_shown(icon) {
                ui.icon(&SECTION_ICON, icon as u32, HEAD);
            }
            ui.text(&PLAIN, &SECTION_TITLE, title);
        });
    }

    /// 开关。滑块的进度由引擎走
    #[track_caller]
    pub(in crate::view) fn toggle<A: 'static>(&self, ui: &mut Ui<A>, on: bool, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let i = usize::from(on);
        // 镂空的只画一圈描边（滑块也是空心的）；控件用玻璃时底色与滑块都是玻璃
        let control = if self.page.hollow_switch { None } else { self.control };
        let (track, knob) = match (self.page.hollow_switch, control) {
            (true, _) => (&TRACK_HOLLOW[i], &KNOB_HOLLOW[i]),
            (_, Some(_)) => (&TRACK_GLASS, &KNOB_GLASS),
            _ => (&TRACK[i], &KNOB[self.lines()]),
        };
        // 滑块物理：圆点照不开物理的 300ms 曲线走，只是到那一头不刹车，撞上再弹回（见 Moves::hits）
        let knob = if self.page.slider_physics { ui.styled(knob.hits()) } else { knob };
        ui.node(track, 0, |ui| {
            ui.on_press(f);
            if let Some(g) = control {
                ui.draw(&TRACK_TINT[i], 0, move |d, w| paint_glass_fill(w, g.tint(d.fill), d.bounds, TOGGLE_H * 0.5));
            }
            ui.node(knob, 1, |ui| {
                ui.shift(if on { TOGGLE_W - TOGGLE_H } else { 0.0 }, 0.0);
                if let Some(g) = control {
                    ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, KNOB_D * 0.5));
                }
            });
        });
    }

    /// 横排选择条：items 是各项的字，选中的是 current
    #[track_caller]
    pub(in crate::view) fn segments<A: 'static>(&self, ui: &mut Ui<A>, items: &[&str], current: usize, f: impl Fn(&mut A, &mut Fx<'_, A>, usize) + Copy + 'static) {
        self.segments_in(ui, &SEG_TRACK, items, current.into(), f);
    }

    /// 矮一点的横排选择条：光标离开就回到选中的
    #[track_caller]
    pub(in crate::view) fn segments_low<A: 'static>(&self, ui: &mut Ui<A>, items: &[&str], current: usize, f: impl Fn(&mut A, &mut Fx<'_, A>, usize) + Copy + 'static) {
        self.segments_in(ui, &SEG_LOW, items, current.into(), f);
    }

    #[track_caller]
    fn segments_in<A: 'static>(&self, ui: &mut Ui<A>, track: &'static Skin, items: &[&str], rest: Rest, f: impl Fn(&mut A, &mut Fx<'_, A>, usize) + Copy + 'static) {
        let current = rest.at.unwrap_or(0);
        self.framed(ui, &SEG_FRAME, |ui| {
            ui.node(track, 1, |ui| {
                self.seg_bars(ui, &SEG_BAR, rest);
                for (i, s) in items.iter().enumerate() {
                    ui.node(&SEG, 2 + i as u64, |ui| {
                        ui.cell(SEG_RADIUS);
                        ui.on_press(move |a, fx| f(a, fx, i));
                        ui.swap_recolor(&PLAIN, &SEG_TEXT[usize::from(i == current)], s, i == current);
                    });
                }
            });
        });
    }

    /// 横排选择条，每项两行字（传输协议、外观、语言）
    #[track_caller]
    pub(in crate::view) fn segments_two<A: 'static>(&self, ui: &mut Ui<A>, items: &[(&str, &str)], current: usize, f: impl Fn(&mut A, &mut Fx<'_, A>, usize) + Copy + 'static) {
        self.framed(ui, &SELECT, |ui| {
            ui.node(&SEG_TALL, 1, |ui| {
                self.seg_bars(ui, &LIST_BAR, current.into());
                for (i, (title, sub)) in items.iter().enumerate() {
                    let on = usize::from(i == current);
                    ui.node(&SEG_TWO, 2 + i as u64, |ui| {
                        ui.cell(SEG_RADIUS);
                        ui.on_press(move |a, fx| f(a, fx, i));
                        ui.node(&SEG_LINES, 0, |ui| {
                            ui.swap_recolor(&PLAIN, &SEG_TITLE[on], title, on == 1);
                            ui.swap_recolor(&PLAIN, &SEG_SUB[on], sub, on == 1);
                        });
                    });
                }
            });
        });
    }

    /// 选择条只画一个滑块：亮条跟随光标，离开后回到选中项。关闭亮条时用灰条指示选中项。
    fn seg_bars<A: 'static>(&self, ui: &mut Ui<A>, bar: &'static Skin, rest: Rest) {
        let rest = Rest { hits: self.page.slider_physics, ..rest };
        let paint = |g| move |d: &Drawn, w: &mut Pane| paint_glass_fill(w, g, d.bounds, SEG_RADIUS);
        if self.page.bright_bar {
            let rest = Rest { home: true, ..rest };
            ui.bar_with(if self.bar.is_some() { &BAR_GLASS } else { bar }, rest, self.bar.map(paint));
        } else if self.page.gray_bar {
            let rest = Rest { slides: true, ..rest };
            ui.mark_with(if self.mark.is_some() { &BAR_GLASS } else { &SEG_MARK }, rest, self.mark.map(paint));
        }
    }

    /// 带底的框（选择条、列表）：选了玻璃时底换成玻璃
    #[track_caller]
    pub(in crate::view) fn framed<A: 'static>(&self, ui: &mut Ui<A>, skin: &'static [Skin; 2], f: impl FnOnce(&mut Ui<A>)) {
        ui.node(&skin[usize::from(self.field.is_some())], 0, |ui| {
            if let Some(g) = self.field {
                ui.draw(&CARD_GLASS, 0, move |d, w| paint_glass_fill(w, g, d.bounds, 8.0));
            }
            f(ui);
        });
    }

    /// 入口列表：每行图标、名字、可选的状态，右边一个箭头。没有选中的，亮条只跟着光标
    #[track_caller]
    pub(in crate::view) fn nav<A: 'static>(&self, ui: &mut Ui<A>, rows: &[(Icon, &str, Option<&str>)], f: impl Fn(&mut A, &mut Fx<'_, A>, usize) + Copy + 'static) {
        self.framed(ui, &SELECT, |ui| {
            ui.node(&NAV_ROWS, 1, |ui| {
                self.list_bar(ui, Rest { on_click: true, ..Rest::default() });
                for (i, (icon, title, status)) in rows.iter().enumerate() {
                    ui.node(&NAV_ROW, i as u64, |ui| {
                        ui.cell(SEG_RADIUS);
                        ui.on_press(move |a, fx| f(a, fx, i));
                        if icon_shown(*icon) {
                            ui.icon(&NAV_ICON, *icon as u32, HEAD);
                        }
                        ui.node(&FILL, 0, |ui| ui.text(&PLAIN, &NAV_TITLE, title));
                        if let Some(s) = status {
                            ui.text(&FIXED, &NAV_STATUS, s);
                        }
                        if icon_shown(Icon::ChevronRight) {
                            ui.icon(&NAV_ICON, Icon::ChevronRight as u32, MUTED);
                        }
                    });
                }
            });
        });
    }

    /// 多选列表的每一行独立显示选中背景。
    pub(in crate::view) fn row_selection<A: 'static>(&self, ui: &mut Ui<A>, on: bool) {
        if !self.page.gray_bar {
            return;
        }
        const BG: Skin = cover().round(8.0).ease(0.22);
        static STATES: [Skin; 2] = [BG.fill(CLEAR), BG.fill(WHITE)];
        let glass = self.mark;
        ui.draw(&STATES[usize::from(on)], 2, move |d, pane| {
            let a = d.fill.a.clamp(0.0, 1.0);
            if a > 0.0 {
                let mut color = selected_bg_fill(&current_theme());
                if let Some(g) = glass {
                    paint_glass_rect(pane, g, d.bounds, d.radius, 1.0, color, a);
                } else {
                    color.a *= a;
                    pane.draw_slab(Slab::new(d.bounds).radii(Px(d.radius)).fill(color));
                }
            }
        });
    }

    /// 列表里的灰条：停在第几行，换了选中的滑过去
    pub(in crate::view) fn list_mark<A: 'static>(&self, ui: &mut Ui<A>, rest: Rest) {
        if self.page.gray_bar && rest.at.is_some() {
            let rest = Rest { slides: true, ..rest };
            let paint = self.mark.map(|g| move |d: &Drawn, w: &mut Pane| {
                paint_glass_rect(w, g, d.bounds, SEG_RADIUS, 1.0, selected_bg_fill(&current_theme()), 1.0)
            });
            ui.mark_with(if paint.is_some() { &LIST_GLASS } else { &LIST_MARK }, rest, paint);
        }
    }

    /// 芯片底下的灰条（选中背景）：跟着“选中背景”开关与玻璃，圆角跟着芯片
    fn chip_gray<A: 'static>(&self, ui: &mut Ui<A>, rest: Rest) {
        if self.page.gray_bar {
            let paint = self.mark.map(|g| move |d: &Drawn, w: &mut Pane| {
                paint_glass_rect(w, g, d.bounds, d.radius, 1.0, selected_bg_fill(&current_theme()), 1.0)
            });
            ui.mark_with(if paint.is_some() { &BAR_GLASS } else { &WIDE_MARK }, rest, paint);
        }
    }

    /// 列表里的亮条。只跟光标的（入口列表）与别的框交接（Rest::link），有选中项的照旧
    pub(in crate::view) fn list_bar<A: 'static>(&self, ui: &mut Ui<A>, rest: Rest) {
        if self.page.bright_bar {
            ui.bar_with(if self.bar.is_some() { &LIST_GLASS } else { &LIST_BAR }, Rest { link: true, soft_entry: true, ..rest }, self.bar.map(bright));
        }
    }

    /// 一排单选的芯片（里面写 chip）：选中的那个底下的底色是一条条，换了选中的就从旧的滑到新的（与对话管理的灰条一样），
    /// 光标碰到哪个亮条滑到哪个。at 是选中的那个在这一排的按钮里排第几（芯片、按钮都算，按写的先后），None 是都没选
    #[track_caller]
    pub(in crate::view) fn chips<A: 'static>(&self, ui: &mut Ui<A>, skin: &'static Skin, key: u64, at: Option<usize>, f: impl FnOnce(&mut Ui<A>)) {
        self.picks(ui, skin, key, &CHIP_MARK, at, f);
    }

    /// 一排平分的芯片（里面写 wide_chip），选中的底色同上会滑
    #[track_caller]
    pub(in crate::view) fn wide_chips<A: 'static>(&self, ui: &mut Ui<A>, skin: &'static Skin, key: u64, at: Option<usize>, f: impl FnOnce(&mut Ui<A>)) {
        ui.node(skin, key, |ui| {
            self.wide_marks(ui, at);
            f(ui);
        });
    }

    /// 同 wide_chips，亮条与选中的底色写在当前这一块里（平分的芯片分了几行的，整块是一栏）
    #[track_caller]
    pub(in crate::view) fn wide_marks<A: 'static>(&self, ui: &mut Ui<A>, at: Option<usize>) {
        self.marks(ui, None, at);
    }

    /// 选中项强调色开着时底色是那层强调色，关着时是选中背景（灰条）
    #[track_caller]
    fn picks<A: 'static>(&self, ui: &mut Ui<A>, skin: &'static Skin, key: u64, mark: &'static Skin, at: Option<usize>, f: impl FnOnce(&mut Ui<A>)) {
        ui.node(skin, key, |ui| {
            self.marks(ui, Some(mark).filter(|_| self.page.pick_accent), at);
            f(ui);
        });
    }

    /// 选中的底色压在亮条上面：光标碰着选中的那个时还是选中的颜色。mark 为 None 时是选中背景（灰条）
    #[track_caller]
    fn marks<A: 'static>(&self, ui: &mut Ui<A>, mark: Option<&'static Skin>, at: Option<usize>) {
        self.hover_bar(ui);
        let rest = Rest { at, slides: true, ..Rest::default() };
        match mark {
            Some(skin) => ui.mark(skin, rest),
            None => self.chip_gray(ui, rest),
        }
    }

    /// 单选的一排（chips）里的一个芯片：选中的换字色，底色是那一排共用的会滑的条；没选的描一圈线。名字太长的截断。
    /// 排里的位置变了（选中的字变粗、名字变长，换了行）就滑过去
    #[track_caller]
    pub(in crate::view) fn chip<A: 'static>(&self, ui: &mut Ui<A>, key: u64, label: &str, on: bool, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let skin = if on { &CHIP_RIDE } else { &CHIP_OFF[self.lines()] };
        ui.node(skin, key, |ui| {
            ui.cell(14.0);
            ui.on_press(f);
            ui.swap_recolor(&CHIP_NAME, &CHIP_NAMES[usize::from(on)], label, on);
        });
    }

    /// 能选好几个的芯片（群成员、要装的工具）：选中的自己铺底色
    #[track_caller]
    pub(in crate::view) fn chip_lit<A: 'static>(&self, ui: &mut Ui<A>, key: u64, label: &str, on: bool, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let skin = if on { &CHIP_ON } else { &CHIP_OFF[self.lines()] };
        ui.node(skin, key, |ui| {
            ui.cell(14.0);
            ui.on_press(f);
            ui.swap_recolor(&CHIP_NAME, &CHIP_NAMES[usize::from(on)], label, on);
        });
    }

    /// 一排平分的芯片（wide_chips）里的一个：选中的字加粗变色，底色是那一排共用的会滑的条
    #[track_caller]
    pub(in crate::view) fn wide_chip<A: 'static>(&self, ui: &mut Ui<A>, key: u64, label: &str, on: bool, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let skin = if on { &WIDE_RIDE } else { &WIDE_OFF[self.lines()] };
        ui.node(skin, key, |ui| {
            ui.cell(14.0);
            ui.on_press(f);
            ui.swap_recolor(&WIDE_NAME, &WIDE_NAMES[usize::from(on)], label, on);
        });
    }

    /// 一行开关：名字、说明，右边一个开关
    #[track_caller]
    pub(in crate::view) fn switch_row<A: 'static>(&self, ui: &mut Ui<A>, key: u64, label: &str, hint: &str, on: bool, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        ui.node(&SWITCH_ROW, key, |ui| {
            ui.cell_alt(ROW_RADIUS);
            named(ui, label, hint);
            self.toggle(ui, on, f);
        });
    }

    /// 滑块：名字与此刻的值，底下一条轨道（groove 画）。拖到哪见 silky_flat 的 Drag。
    /// 开了滑块物理的，圆点能拖过两头、撞头、松手回弹（见 knob.rs），值照旧停在两头
    #[track_caller]
    pub(in crate::view) fn slider<A: 'static>(&self, ui: &mut Ui<A>, key: u64, s: &Slide<'_>, groove: impl FnOnce(&mut Ui<A>), f: impl Fn(&mut A, &mut Fx<'_, A>, Drag) + Copy + 'static) {
        let held = usize::from(s.held);
        let (id, physics) = (s.id, self.page.slider_physics);
        ui.node(&SLIDER, key, |ui| {
            ui.node(&SLIDER_HEAD, 0, |ui| {
                ui.text(&PLAIN, &SUB, s.label);
                ui.text(&FIXED, &SLIDER_VALUE[held], s.value);
            });
            ui.node(&SLIDER_TRACK, 1, |ui| {
                let pose = if physics {
                    ui.on_drag(move |w, fx, d| {
                        knob::drag(id, d);
                        f(w, fx, d);
                    });
                    ui.spot(move |at| {
                        knob::measure(id, f32::from(at.rest.width));
                        false
                    });
                    knob::pose(id, s.at)
                } else {
                    ui.on_drag(f);
                    None
                };
                groove(ui);
                let (shift, knob) = match pose {
                    Some(p) => {
                        if p.moving {
                            ui.again();
                        }
                        // 贴着边框还往外的横向压扁，竖向撑开一点
                        let sq = KNOB_SQUASH * (p.press / (knob::REACH - knob::ROOM)).min(1.0);
                        let (w, h) = (SLIDER_D - sq, SLIDER_D + sq * 0.6);
                        (p.shift, SLIDER_KNOB.abs(0.0, (SLIDER_H - h) * 0.5).margin_l(-w * 0.5).size(w, h))
                    }
                    None => (0.0, SLIDER_KNOB),
                };
                let knob = ui.styled(knob.left_part(s.at));
                let glass = self.control.filter(|_| s.glass);
                let face = ui.styled(SLIDER_FACE[held].fill(if s.glass { Ink::NONE } else { PANEL }));
                ui.node(knob, 2, |ui| {
                    if shift != 0.0 {
                        ui.shift(shift, 0.0);
                    }
                    ui.leaf(&SLIDER_SHADOW[0][held], 0);
                    ui.leaf(&SLIDER_SHADOW[1][held], 1);
                    ui.node(face, 2, |ui| {
                        if let Some(g) = glass {
                            ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, SLIDER_D * 0.5));
                        }
                    });
                });
            });
        });
    }

    /// 参数滑块的轨道：到 at 为止铺强调色
    pub(in crate::view) fn groove<A: 'static>(&self, ui: &mut Ui<A>, at: f32) {
        let bg = self.page.param_bg;
        let glass = self.control.filter(|_| bg);
        ui.node(&GROOVE[usize::from(bg && self.control.is_none())], 0, |ui| {
            if let Some(g) = glass {
                ui.draw(&GROOVE_TINT, 0, move |d, w| paint_glass_fill(w, g.tint(d.fill), d.bounds, GROOVE_H * 0.5));
            }
            let filled = ui.styled(GROOVE_FILL.w_part(at));
            ui.leaf(filled, 1);
        });
    }

    pub(in crate::view) fn control_glass(&self) -> bool {
        self.control.is_some()
    }

    /// 小号描边按钮。换字（测试 → 测试中… → 测试）时旧字飘走、新字升起（锁死的，不看全局文本动画），宽度跟着平滑变；进行中时字上扫着流光
    #[track_caller]
    pub(in crate::view) fn pill<A: 'static>(&self, ui: &mut Ui<A>, label: &str, act: Act, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        ui.node(&PILL[self.lines()], 0, |ui| {
            ui.cell(13.0);
            ui.on_press(f);
            ui.swap_locked(&PILL_LABEL, &PILL_TEXT[act as usize], label, act == Act::Busy);
        });
    }

    /// 时有时无的小号按钮（“恢复默认”）放在一行里：出现时从下面升起、由糊变清地淡入，拿掉时原地淡出（引擎的 appear / exit），
    /// 拿掉的途中再出现的从此刻的样子接着回来
    #[track_caller]
    pub(in crate::view) fn pop_pill<A: 'static>(&self, ui: &mut Ui<A>, key: u64, shown: bool, label: &str, act: Act, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        if shown {
            ui.node(&POP, key, |ui| self.pill(ui, label, act, f));
        }
    }

    /// 同 pop_pill，按钮独占一行、在列里与上面隔着列间距 gap（8、10 或 16）：那一行的高度跟着展开、收起，下面的不跳
    #[track_caller]
    pub(in crate::view) fn pop_pill_line<A: 'static>(&self, ui: &mut Ui<A>, key: u64, shown: bool, gap: u8, label: &str, act: Act, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let (fold, folded) = match gap {
            8 => (&FOLD_8, &FOLDED_8),
            16 => (&FOLD_16, &FOLDED_16),
            _ => (&FOLD, &FOLDED),
        };
        ui.fold(fold, key, shown, |ui| {
            ui.node(folded, 0, |ui| {
                ui.node(&POP_LINE, 0, |ui| ui.node(&POP, 0, |ui| self.pill(ui, label, act, f)));
            });
        });
    }

    /// 状态行与右边的测试按钮
    #[track_caller]
    pub(in crate::view) fn test_row<A: 'static>(&self, ui: &mut Ui<A>, p: &Probe, idle: &str, label: &str, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        ui.node(&ROW, 0, |ui| {
            ui.node(&FILL, 0, |ui| self.status(ui, p, idle));
            self.pill(ui, label, if *p == Probe::Running { Act::Busy } else { Act::Idle }, f);
        });
    }

    /// 折叠的箭头
    #[track_caller]
    pub(in crate::view) fn chevron<A: 'static>(&self, ui: &mut Ui<A>, open: bool) {
        if icon_shown(Icon::ChevronRight) {
            ui.icon_turned(&CHEVRON, Icon::ChevronRight as u32, MUTED, if open { 0.25 } else { 0.0 });
        }
    }

    /// 只有图标的按钮；图标关掉时换成字。busy 有值的会转
    #[track_caller]
    pub(in crate::view) fn icon_button<A: 'static>(&self, ui: &mut Ui<A>, icon: Icon, label: &str, busy: Option<bool>, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let shown = icon_shown(icon);
        ui.node(&ICON_BUTTON[usize::from(shown)], 0, |ui| {
            ui.on_press(f);
            if shown {
                ui.icon_spin(&BUTTON_ICON, icon as u32, HEAD, busy, 0);
            } else {
                ui.text(&PLAIN, &BUTTON_TEXT, label);
            }
        });
    }

    /// 大一号的：刷新。点一下至少转一圈，kicks 是点过几下
    #[track_caller]
    pub(in crate::view) fn refresh<A: 'static>(&self, ui: &mut Ui<A>, busy: bool, kicks: u32, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let shown = icon_shown(Icon::Refresh);
        ui.node(&REFRESH[usize::from(shown)], 0, |ui| {
            ui.on_press(f);
            if shown {
                ui.icon_spin(&REFRESH_ICON, Icon::Refresh as u32, HEAD, Some(busy), kicks);
            } else {
                ui.text(&PLAIN, &BUTTON_TEXT, tr("刷新"));
            }
        });
    }

    /// 关闭：一颗实心星；“叉”的图标关掉时换成字
    #[track_caller]
    pub(in crate::view) fn close<A: 'static>(&self, ui: &mut Ui<A>, f: impl Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static) {
        let shown = icon_shown(Icon::Close);
        ui.node(&CLOSE[usize::from(shown)], 0, |ui| {
            ui.on_press(f);
            if shown {
                ui.node(&CLOSE_STAR, 0, |ui| star(ui, &STAR_PART, HEAD));
            } else {
                ui.text(&PLAIN, &BUTTON_TEXT, tr("关闭"));
            }
        });
    }

    /// 状态行：圆点 + 文字。连接中圆点泛着光晕、文字扫着流光；结果回来时圆点渐变成结果的颜色，文字换成结果
    #[track_caller]
    pub(in crate::view) fn status<A: 'static>(&self, ui: &mut Ui<A>, p: &Probe, idle: &str) {
        let (i, text) = match p {
            Probe::Idle => (0, idle),
            Probe::Running => (1, tr("连接中…")),
            Probe::Ok(t) => (2, t.as_ref()),
            Probe::Failed(t) => (3, t.as_ref()),
        };
        let running = i == 1;
        ui.node(&STATUS, 0, |ui| {
            ui.node(&DOT_BOX, 0, |ui| {
                ui.node(&DOT[i], 0, |ui| {
                    ui.node(&DOT_RING[usize::from(running)], 0, |ui| {
                        if running {
                            ui.pulse();
                        }
                    });
                });
            });
            ui.node(&FILL, 1, |ui| {
                ui.swap(&STATUS_LABEL, &STATUS_TEXT[i], text, running);
            });
        });
    }
}

/// 条目滚进视口时的入场：m 是页面自定义里的参数，间隔按 pace 缩短，滚动途中排队最多等 lag 秒
pub(in crate::view) fn entry(m: EntryMotion, pace: f32, lag: f32) -> Entry {
    let m = m.paced();
    let e = DRAWER_EASE;
    Entry { secs: m.duration, curve: Curve::new(e.x1, e.y1, e.x2, e.y2), delay: m.delay, stagger: m.stagger * pace, lag, shift: ENTRY_SHIFT }
}

/// 铺满当前节点的一颗实心五角星，part 是它的大小
#[track_caller]
pub(in crate::view) fn star<A: 'static>(ui: &mut Ui<A>, part: &'static Skin, ink: Ink) {
    for (k, n) in STAR.into_iter().enumerate() {
        ui.node(&COVER, k as u64, |ui| ui.icon(part, n, ink));
    }
}

/// 名字与底下一行说明，占满横排里剩下的地方
pub(in crate::view) fn named<A: 'static>(ui: &mut Ui<A>, label: &str, hint: &str) {
    ui.node(&NAMED, 0, |ui| {
        ui.text(&PLAIN, &ITEM, label);
        ui.text(&PLAIN, &HINT, hint);
    });
}

/// 一个滑块
pub(in crate::view) struct Slide<'a> {
    /// 这个滑块在整个界面里的编号，滑块物理按它记圆点的状态（见 knob.rs）
    pub id: u64,
    pub label: &'a str,
    pub value: &'a str,
    /// 在轨道的哪（0..1）
    pub at: f32,
    /// 正按着拖
    pub held: bool,
    /// 圆点跟着“控件用玻璃”
    pub glass: bool,
}

/// 图按 cover 铺满 b（多出的部分居中裁掉），圆角 radius：按 uv 只取露出来的那一块画在 b 上，圆角就是 b 的
pub(in crate::view) fn paint_cover(w: &mut Pane, image: Arc<Bitmap>, b: Rect<Px>, radius: f32, alpha: f32) {
    let sz = image.size();
    let uv = cover_uv([sz.width as f32, sz.height as f32], [b.width.0, b.height.0]);
    let corners = Radii::all(Px(radius)).clamped_to(b.size());
    w.with_opacity(alpha, |w| {
        w.draw_image(b, corners, image, uv, 1.0);
    });
}

/// 玻璃的移动亮条
fn bright(g: GlassLook) -> impl Fn(&Drawn, &mut Pane) {
    move |d, w| paint_bright_rect(w, d.bounds, d.radius, bright_fill(&current_theme(), 1.0), d.alpha, Some(g))
}

// —— 样式 ——

/// 外观变化的过渡（silky_flat 的 transition）
const EASE: f32 = silky_flat::fx::TRANSITION;
const TOGGLE_W: f32 = 34.0;
const TOGGLE_H: f32 = 20.0;
const KNOB_D: f32 = TOGGLE_H - 4.0;
const SEG_RADIUS: f32 = 6.0;
/// 入场时条目离就位处的竖直距离
const ENTRY_SHIFT: f32 = 26.0;

static COVER: Skin = cover();

static CARD_BOX: Skin = block().w_full().smooth();
const CARD_BASE: Skin = col().gap(10.0).pad(14.0).round(8.0);
pub(in crate::view) static CARD: [Skin; 2] = [CARD_BASE.border(1.0, EDGE), CARD_BASE.border(1.0, Ink::NONE)];
pub(in crate::view) static CARD_LOOSE: [Skin; 2] = [CARD_BASE.gap(16.0).border(1.0, EDGE), CARD_BASE.gap(16.0).border(1.0, Ink::NONE)];
/// 长页面里的卡片（见 Kit::page_card）
pub(in crate::view) static PAGE_CARD: [Skin; 2] = [PAGE_BASE.border(1.0, EDGE), PAGE_BASE.border(1.0, Ink::NONE)];
pub(in crate::view) static PAGE_CARD_14: [Skin; 2] = [PAGE_BASE.gap(14.0).border(1.0, EDGE), PAGE_BASE.gap(14.0).border(1.0, Ink::NONE)];
const PAGE_BASE: Skin = CARD_BASE.reveal().reveal_kids();
/// 玻璃与卡片的外轮廓重合：从内缘往外补上一像素的边
static CARD_GLASS: Skin = block().inset(-1.0);

static BAR: Skin = cover().fill(BRIGHT).shadows(&[Shadow { ink: BAR_SHADOW, dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: true }]);
static BAR_GLASS: Skin = cover();

static ROW_BAR: Skin = cover().fill(BRIGHT);
const ROW_RADIUS: f32 = 10.0;
static SWITCH_ROW: Skin = row().center().between().gap(14.0).pad_xy(10.0, 5.0);
static NAMED: Skin = col().grow().min_w(0.0).gap(3.0);

const GROOVE_H: f32 = 6.0;
const SLIDER_H: f32 = 20.0;
const SLIDER_D: f32 = 15.0;
static SLIDER: Skin = col().gap(2.0);
static SLIDER_HEAD: Skin = row().center().between().gap(8.0);
static SLIDER_VALUE: [Type; 2] = [ty(11.5, TEXT), ty(11.5, ACCENT)];
static SLIDER_TRACK: Skin = block().h(SLIDER_H).pointer();
static GROOVE: [Skin; 2] = {
    const G: Skin = block().abs(0.0, (SLIDER_H - GROOVE_H) * 0.5).w_full().h(GROOVE_H).round(ROUND);
    [G, G.fill(LINE)]
};
static GROOVE_TINT: Skin = cover().fill(LINE);
const GROOVE_FILL: Skin = block().abs(0.0, 0.0).h_full().round(ROUND).fill(ACCENT);
/// 圆点贴着边框时至多压扁多少（px）
const KNOB_SQUASH: f32 = 4.0;
const SLIDER_KNOB: Skin = block().abs(0.0, (SLIDER_H - SLIDER_D) * 0.5).margin_l(-SLIDER_D * 0.5).size(SLIDER_D, SLIDER_D);
const SLIDER_FACE: [Skin; 2] = [cover().round(ROUND).border(1.0, KNOB_RIM), cover().round(ROUND).border(1.0, ACCENT)];
/// 松手和按下的两层投影随不透明度交替显现，快速反向时接着当前进度走。
static SLIDER_SHADOW: [[Skin; 2]; 2] = {
    const S: Skin = cover().round(ROUND).ease_on(0.18, Curve::EASE_IN_OUT);
    const REST: Skin = S.shadows(&[Shadow { ink: SLIDE_SHADOW, dx: 0.0, dy: 1.0, blur: 2.0, spread: 0.0, outer: false }]);
    const HELD: Skin = S.shadows(&[Shadow { ink: SLIDE_SHADOW_HELD, dx: 0.0, dy: 1.0, blur: 4.0, spread: 0.0, outer: false }]);
    [[REST, REST.opacity(0.0)], [HELD.opacity(0.0), HELD]]
};

static SECTION: Skin = row().center().gap(7.0);
static SECTION_ICON: Skin = block().size(15.0, 15.0).fixed();
static SECTION_TITLE: Type = ty(12.5, HEAD).medium();

// 滑块走完全程 300ms：起步柔和、中段顺畅、尾段平稳减速
const TOGGLE_SEC: f32 = 0.30;
const TOGGLE_EASE: Curve = Curve::new(0.25, 0.1, 0.25, 1.0);
const TRACK_BASE: Skin = row().size(TOGGLE_W, TOGGLE_H).fixed().round(ROUND).pointer();
static TRACK: [Skin; 2] = [
    TRACK_BASE.gradient(180.0, OFF_HI, OFF_LO).border(1.0, OFF_EDGE).ease_on(TOGGLE_SEC, TOGGLE_EASE),
    TRACK_BASE.gradient(180.0, ON_HI, ON_LO).border(1.0, ON_EDGE).ease_on(TOGGLE_SEC, TOGGLE_EASE),
];
static TRACK_HOLLOW: [Skin; 2] = [TRACK_BASE.border(1.0, EDGE).ease_on(TOGGLE_SEC, TOGGLE_EASE), TRACK_BASE.border(1.0, ACCENT).ease_on(TOGGLE_SEC, TOGGLE_EASE)];
static TRACK_GLASS: Skin = TRACK_BASE;
static TRACK_TINT: [Skin; 2] = [cover().fill(EDGE).ease_on(TOGGLE_SEC, TOGGLE_EASE), cover().fill(ACCENT).ease_on(TOGGLE_SEC, TOGGLE_EASE)];
const KNOB_SHADOWS: &[Shadow] = &[
    Shadow { ink: KNOB_NEAR, dx: 0.0, dy: 1.0, blur: 1.0, spread: 0.0, outer: false },
    Shadow { ink: KNOB_FAR, dx: 0.0, dy: 2.5, blur: 3.0, spread: 0.0, outer: false },
];
/// 描边占了一像素，定位从它里面算
const KNOB_BASE: Skin = block().size(KNOB_D, KNOB_D).round(ROUND).abs(1.0, 1.0).slide(TOGGLE_SEC, TOGGLE_EASE);
static KNOB: [Skin; 2] = {
    const K: Skin = KNOB_BASE.gradient(180.0, KNOB_HI, KNOB_LO).shadows(KNOB_SHADOWS);
    [K, K.border(1.0, KNOB_EDGE)]
};
static KNOB_HOLLOW: [Skin; 2] = [KNOB_BASE.border(1.0, EDGE).ease_on(TOGGLE_SEC, TOGGLE_EASE), KNOB_BASE.border(1.0, ACCENT).ease_on(TOGGLE_SEC, TOGGLE_EASE)];
static KNOB_GLASS: Skin = KNOB_BASE.abs(2.0, 2.0).shadows(KNOB_SHADOWS);

static SEG_FRAME: [Skin; 2] = {
    const F: Skin = block().round(8.0).pad(3.0);
    [F.border(1.0, EDGE).fill(PANEL), F.border(1.0, Ink::NONE)]
};
/// 选择框：传输协议、模型列表、入口列表
pub(in crate::view) static SELECT: [Skin; 2] = {
    const F: Skin = block().round(8.0).pad(4.0);
    [F.border(1.0, EDGE).fill(PANEL), F.border(1.0, Ink::NONE)]
};
static SEG_TRACK: Skin = row().h(34.0);
static SEG_LOW: Skin = row().h(30.0);
/// 每项两行字的选择条：窄屏上放不下时折成两排，各排项数摊匀（每项至少放得下最长的那个词）
static SEG_TALL: Skin = row().wrap_even();
static SEG_TWO: Skin = row().grow().min_h(48.0).pad_xy(5.0, 3.0).center().middle().pointer();
static SEG_LINES: Skin = col().center().gap(1.0);
static SEG_TITLE: [Type; 2] = [ty(13.0, TEXT).medium(), ty(13.0, CHOSEN).medium()];
static SEG_SUB: [Type; 2] = [ty(11.0, MUTED), ty(11.0, CHOSEN_MUTED)];
static SEG_MARK: Skin = cover().fill(MARKED);
static SEG_BAR: Skin = cover().fill(BRIGHT).shadows(&[Shadow { ink: SEG_SHADOW, dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false }]);
static SEG: Skin = row().grow().h_full().center().middle().pointer();
static SEG_TEXT: [Type; 2] = [ty(12.5, TEXT), ty(12.5, CHOSEN)];

static NAV_ROWS: Skin = col();
static NAV_ROW: Skin = row().h(40.0).fixed().pad_xy(12.0, 0.0).center().gap(7.0).pointer();
static NAV_ICON: Skin = block().size(15.0, 15.0).fixed();
static NAV_TITLE: Type = ty(12.5, HEAD).medium().ellipsis();
static NAV_STATUS: Type = ty(11.5, MUTED);
static FIXED: Skin = block().fixed();
static LIST_MARK: Skin = cover().round(SEG_RADIUS).fill(MARKED);
static LIST_BAR: Skin = cover().round(SEG_RADIUS).fill(BRIGHT).shadows(&[Shadow { ink: BAR_SHADOW, dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false }]);
static LIST_GLASS: Skin = cover().round(SEG_RADIUS);

const CHIP_BASE: Skin = row().h(28.0).pad_xy(12.0, 0.0).max_w(150.0).round(ROUND).center().hidden().pointer().ease(EASE).glide(1.0);
static CHIP_ON: Skin = CHIP_BASE.fill(PICK);
static CHIP_RIDE: Skin = CHIP_BASE.fill(CLEAR);
/// 单选的一排里选中的底色（圆角跟着芯片）
static CHIP_MARK: Skin = cover().fill(PICK);
static CHIP_OFF: [Skin; 2] = [CHIP_BASE.fill(CLEAR), CHIP_BASE.fill(CLEAR).border(1.0, LINE)];
/// 选中、取消时换颜色：字不变也照样按全局文本动画换（swap_recolor），所以不写 ease
static CHIP_NAME: Skin = block().min_w(0.0);
static CHIP_NAMES: [Type; 2] = [ty(12.5, TEXT).ellipsis(), ty(12.5, PICK_INK).medium().ellipsis()];

const WIDE: Skin = row().grow().h(28.0).round(ROUND).center().middle().ease(EASE).pointer();
static WIDE_RIDE: Skin = WIDE.fill(CLEAR);
static WIDE_MARK: Skin = cover().fill(MARKED);
static WIDE_OFF: [Skin; 2] = [WIDE.fill(CLEAR), WIDE.fill(CLEAR).border(1.0, LINE)];
static WIDE_NAME: Skin = block();
static WIDE_NAMES: [Type; 2] = [ty(12.0, TEXT).single(), ty(12.0, CHOSEN).semibold().single()];

static PILL: [Skin; 2] = {
    const P: Skin = row().fixed().h(26.0).pad_xy(12.0, 0.0).round(ROUND).center().pointer();
    [P, P.border(1.0, LINE)]
};
static PILL_LABEL: Skin = block().ease(EASE);
static PILL_TEXT: [Type; 3] = [ty(12.0, TEXT), ty(12.0, MUTED), ty(12.0, ACCENT)];
static CHEVRON: Skin = block().size(13.0, 13.0).fixed();

static PRESS: Paint = Paint { fill: PRESSED, ..Paint::NONE };
static ICON_BUTTON: [Skin; 2] = {
    const B: Skin = row().fixed().round(6.0).center().middle().pointer().press(&PRESS);
    [B.h(26.0).pad_xy(6.5, 0.0), B.size(26.0, 26.0)]
};
static BUTTON_ICON: Skin = block().size(14.0, 14.0).fixed();
const ROUND_BUTTON: Skin = row().fixed().round(6.0).center().middle().pointer().press(&PRESS);
static REFRESH: [Skin; 2] = [ROUND_BUTTON.h(28.0).pad_xy(7.0, 0.0), ROUND_BUTTON.size(28.0, 28.0)];
static REFRESH_ICON: Skin = block().size(16.0, 16.0).fixed();
static CLOSE: [Skin; 2] = [ROUND_BUTTON.h(32.0).pad_xy(8.0, 0.0), ROUND_BUTTON.size(32.0, 32.0)];
static CLOSE_STAR: Skin = block().size(15.0, 15.0).fixed();
static STAR_PART: Skin = block().size(15.0, 15.0);
static BUTTON_TEXT: Type = ty(12.0, HEAD).line(16.0).single();

static STATUS: Skin = row().start().gap(7.0).min_w(0.0);
static DOT_BOX: Skin = block().fixed().margin_t(4.5);
pub(in crate::view) static DOT: [Skin; 4] = {
    const D: Skin = block().fixed().size(8.0, 8.0).round(ROUND).ease(EASE);
    [D.fill(MUTED), D.fill(ACCENT), D.fill(GREEN), D.fill(DANGER)]
};
pub(in crate::view) static DOT_RING: [Skin; 2] = {
    const R: Skin = cover().round(ROUND).fill(RING).ease(EASE);
    [R.opacity(0.0), R]
};
static STATUS_LABEL: Skin = block().ease(EASE);
/// 连接中用浅一点的字
static STATUS_TEXT: [Type; 4] = {
    const T: Type = ty(12.0, HEAD).line(17.0);
    [T, T.ink(MUTED), T, T.ink(DANGER)]
};

// 各页共用的排法

pub(in crate::view) static SPREAD: Skin = row().center().between();
pub(in crate::view) static SIDE: Skin = row().center().gap(8.0);
pub(in crate::view) static ROW: Skin = row().center().gap(10.0);
pub(in crate::view) static HALVES: Skin = row().gap(10.0);
pub(in crate::view) static HALF: Skin = col().grow().min_w(0.0).gap(6.0);
/// 收起时高度为 0，仍占一份列间距：往上挪回这一份，内容上面再空出来
pub(in crate::view) static FOLD: Skin = block().margin_t(-10.0).smooth();
pub(in crate::view) static FOLDED: Skin = col().gap(10.0).pad_t(10.0);
/// 同上，列间距 8 的
pub(in crate::view) static FOLD_8: Skin = block().margin_t(-8.0).smooth();
pub(in crate::view) static FOLDED_8: Skin = col().gap(8.0).pad_t(8.0);
/// 同上，列间距 16 的
pub(in crate::view) static FOLD_16: Skin = block().margin_t(-16.0).smooth();
pub(in crate::view) static FOLDED_16: Skin = col().gap(16.0).pad_t(16.0);
/// 时有时无的按钮（见 Kit::pop_pill）：拿掉时淡出多久
const POP_EXIT: f32 = 0.26;
static POP: Skin = block().appear().exit(POP_EXIT);
static POP_LINE: Skin = row();
/// 同上，列间距 14 的
pub(in crate::view) static FOLD_14: Skin = block().margin_t(-14.0).smooth();
pub(in crate::view) static FOLDED_14: Skin = col().gap(14.0).pad_t(14.0);
/// 卡片里的一道分隔线
pub(in crate::view) static RULE: Skin = block().h(1.0).fill(LINE);
/// 一组设置的小标题
pub(in crate::view) static GROUP: Skin = block().margin_t(6.0).reveal();
/// 一项设置：小标签、控件、说明自上而下
pub(in crate::view) static STACK: Skin = col().gap(8.0);
pub(in crate::view) static APPEAR: Skin = block().appear();

// 各页共用的字样

/// 一组设置的小标题
pub(in crate::view) static GROUP_TITLE: Type = ty(12.0, MUTED).line(16.0).semibold();
/// 一项设置的小标签
pub(in crate::view) static LABEL: Type = ty(12.5, HEAD).medium();

pub(in crate::view) static SUB: Type = ty(11.5, MUTED);
pub(in crate::view) static HINT: Type = ty(11.5, MUTED).line(16.0);
pub(in crate::view) static NOTE: Type = ty(12.0, MUTED);
pub(in crate::view) static GUIDE: Type = ty(12.0, MUTED).line(17.0);
pub(in crate::view) static ITEM: Type = ty(12.5, TEXT);
pub(in crate::view) static WARN: Type = ty(12.0, DANGER).line(17.0);

pub(in crate::view) static CHIPS: Skin = row().wrap().gap(4.0);
pub(in crate::view) static CHIP_SKIN: Skin = block().pad_xy(7.0, 2.0).round(5.0).fill(CHIP).appear();
pub(in crate::view) static CHIP_MORE: Skin = block().pad_xy(4.0, 2.0);
pub(in crate::view) static CHIP_TEXT: Type = ty(11.0, HEAD);
pub(in crate::view) static CHIP_MORE_TEXT: Type = ty(11.0, MUTED);
