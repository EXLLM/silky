//! 画面上的控件：Stage 与它的按钮、滚轮，以及按钮与滑块的样式。

use std::rc::Rc;
use std::time::Instant;

use silky_flat::*;
use silky_flat::{block, cover, row, ty, Paint, Scroller, Skin, Type, Ui, ANY, ROUND};

use crate::data::store::Surface;
use crate::gpu::{paint_glass_over, GlassLook, GlassShape};
use crate::i18n::tr;
use crate::theme::look;
use crate::view::widgets::ink::*;
use crate::view::widgets::kit::PLAIN;
use crate::view::vn::vn_cast::{paint_cast, Sprite};
use crate::view::widgets::drawer::Side;
use crate::view::widgets::icons::{buttons_shown, icon_shown, paint_star, Icon};
use crate::view::ChatRoot;

use super::*;

/// 视觉小说页面这一帧的样子
pub(in crate::view) struct Stage {
    pub(super) f: VnFrame,
    pub(super) area: VnArea,
    /// 主界面此刻的平移
    pub(super) dx: f32,
    pub(super) open: bool,
    /// 内容要自己淡出多少（见 depth::veil）
    pub(super) blur: f32,
    /// 设置抽屉的进度
    pub(super) settings: f32,
    pub(super) scenery: Option<Scenery>,
    pub(super) cast: Rc<[Sprite]>,
}

/// 一层纯色、一层渐变
pub(super) fn wash(ui: &mut Ui<ChatRoot>, st: &'static Skin, key: u64, c: impl Into<Fill>) {
    let c = c.into();
    ui.draw(st, key, move |d, w| w.draw_slab(Slab::new(d.bounds).fill(c)));
}

impl Stage {
    /// 一片帘幕：at 是它的框，背景图左上角在它的 place + drift，人物按主界面坐标里它的上缘 cut、反向抵消的平移 dx 摆。
    /// place 是不动的那部分，走排版（对齐到像素）；drift 是逐帧在动的那部分（视差、反向抵消主界面的平移），用 shift 挪、不取整：
    /// 都走排版的话背景图一像素一像素地跳，人物与主界面的平移却是连续的，两者之间差着不到一像素来回抖
    pub(super) fn curtain(&self, ui: &mut Ui<ChatRoot>, at: Skin, (left, top): (f32, f32), drift: (f32, f32), cut: f32, dx: f32) {
        let at = ui.styled(at.hidden());
        ui.node(at, 1, |ui| {
            wash(ui, &COVER, 0, black());
            if let Some(scenery) = self.scenery.clone() {
                let st = ui.styled(block().abs(left, top).size(self.area.w, self.area.h));
                let sky = scenery.sky().map(|s| s.background());
                ui.node(st, 1, |ui| {
                    ui.shift(drift.0, drift.1);
                    ui.draw(&COVER, 0, move |d, w| scenery.paint(sky.as_ref(), d.bounds, w));
                });
            }
            if !self.cast.is_empty() {
                let (cast, lighting) = (self.cast.clone(), self.scenery.as_ref().and_then(Scenery::lighting));
                ui.draw(&COVER, 2, move |d, w| paint_cast(&cast, d, cut, dx, lighting.as_ref(), w));
            }
        });
    }

    /// 帘幕铺满了：输入框底下那一片可以往上多盖一点（见 shell.rs 的 STITCH）
    pub(in crate::view) fn down(&self) -> bool {
        self.f.p >= 1.0
    }

    /// 帘幕下缘的投影，at 定它在哪
    pub(super) fn edge(&self, ui: &mut Ui<ChatRoot>, at: Skin) {
        let a = self.f.edge();
        if a > 0.002 {
            let at = ui.styled(at.w_full().h(EDGE_H));
            wash(ui, at, 2, Fill::linear(180.0, [(hsl(0.0, 0.0, 0.0, a), 0.0), (hsl(0.0, 0.0, 0.0, 0.0), 1.0)]));
        }
    }

    /// 垫在主界面底下、不随它平移的一整面帘幕，按窗口坐标画。抽屉打开时主界面背离抽屉平移（见 depth.rs），
    /// 窗口另一侧空出的那一条原本露出窗口的浅色底，在黑色帘幕旁边就是一道刺眼的白边；
    /// 移动端主界面让开的状态栏、导航栏也靠这一面盖住（人物的腿同样要接着画下去）。
    /// 主界面里两片帘幕的背景图都反向抵消平移（dx），与这一面严丝合缝：抽屉开合时背景图不动，只有对白框与输入框随主界面平移。
    /// 变暗层只铺露出来的地方：主界面里那两片也各有一层，叠上去消息区就暗两遍
    pub(in crate::view) fn stage(&self, ui: &mut Ui<ChatRoot>) {
        let (f, area) = (self.f, self.area);
        let shifted = self.dx.abs() > 0.01;
        if !shifted && !area.has_strips() {
            return;
        }
        let c = f.p * area.h;
        ui.node(&COVER, 2, |ui| {
            if shifted {
                wash(ui, &COVER, 0, f.dim());
            } else {
                for (k, (l, t, w, h)) in area.strips().enumerate() {
                    let st = ui.styled(block().abs(l, t).size(w, h));
                    wash(ui, st, 8 + k as u64, f.dim());
                }
            }
            self.curtain(ui, block().abs(0.0, 0.0).w_full().h(c), (0.0, 0.0), (0.0, f.image_top(area.h)), -area.top(), -area.left());
            self.edge(ui, block().abs(0.0, c));
        });
    }

    /// 消息区里的那一片：变暗层、帘幕、下缘投影（对白框与按钮另画）
    pub(in crate::view) fn upper(&self, ui: &mut Ui<ChatRoot>) {
        let (f, area) = (self.f, self.area);
        let c = area.curtain(f);
        wash(ui, &COVER, 0, f.dim());
        self.curtain(ui, block().abs(0.0, 0.0).w_full().h(c.max(0.0)), (-area.left(), -area.top()), (-self.dx, f.image_top(area.h)), 0.0, self.dx);
        self.edge(ui, block().abs(0.0, c));
    }

    /// 输入框底下的那一片。这一块的下缘就是主界面的下缘：帘幕片按“下缘落在 c 处”定位，高度取整个主界面，
    /// 不必知道输入框有多高，就与消息区里那一片对齐成一整面
    pub(in crate::view) fn lower(&self, ui: &mut Ui<ChatRoot>) {
        let (f, area) = (self.f, self.area);
        let (c, h) = (area.curtain(f), area.main_h);
        wash(ui, &COVER, 0, f.dim());
        // 这一片的上缘在主界面的 c − h 处：place 里减掉它，c 的零头与框的位置抵掉，剩下的对齐到像素
        self.curtain(ui, block().abs_low(0.0, h - c).w_full().h(h), (-area.left(), -area.top() - (c - h)), (-self.dx, f.image_top(area.h)), c - h, self.dx);
        self.edge(ui, block().abs_low(0.0, h - c - EDGE_H));
    }
}

/// 消息区里那一片上面的：打开着就挡住底下的对话页（关闭途中放开，卷回时就能点到），右上角是设置、退出两个按钮
pub(in crate::view) fn buttons(s: &Stage, r: &ChatRoot, ui: &mut Ui<ChatRoot>) {
    if s.open {
        // 手指在舞台上拖也滚对白：放不下的长对白不必非得按在框里
        ui.scroller(&GROUND, 0, r.vn.wheels.clone(), |ui| {
            ui.block();
            ui.on_scroll(|w, _| {
                for e in w.vn.wheels.0.take() {
                    w.input.wheel_vn(&e);
                }
            });
            ui.leaf(&PLAIN, 0);
        });
    }
    let k = s.f.content;
    // 抽屉一出来就淡掉，否则它们留在抽屉的液态玻璃底下，被折射、压光成一片黑影
    if k <= 0.002 || s.settings >= SETTINGS_HIDE || !buttons_shown() {
        return;
    }
    let alpha = (k * (1.0 - s.blur) * (1.0 - s.settings / SETTINGS_HIDE)).clamp(0.0, 1.0);
    let rise = (1.0 - k) * RISE;
    // 玻璃：两枚按钮是两滴挨着的玻璃，按“融合”半径连在一起
    let glass = GlassLook::of(&r.store.settings.glass, Surface::VnButtons).map(|g| g.dark(1.0).shadow(0.7));
    let at = ui.styled(row().pin(10.0, 12.0, ANY, ANY).gap(VN_BUTTON_GAP));
    // 按钮底下有玻璃：不铺底色，按下时叠一层淡淡的白（听页面自定义的亮条开关），光标碰到时不变。按钮不是选项，图标不变蓝
    let (glassy, bars, lines) = (usize::from(glass.is_some()), usize::from(look().bright_bar), usize::from(look().lines));
    ui.node(at, 1, |ui| {
        ui.opacity(alpha);
        // 升起的那一段用 shift：写进 pin 就一像素一像素地跳，玻璃、图标跟着抖
        ui.shift(0.0, -rise * 0.5);
        if let Some(g) = glass {
            ui.draw(&COVER, 0, move |d, w| {
                paint_glass_over(w, g, d.bounds, |b| {
                    (0..2)
                        .map(|i| {
                            let at = Point::new(b.x + Px(i as f32 * (VN_BUTTON + VN_BUTTON_GAP)), b.y);
                            GlassShape::new(Rect::new(at, Size::new(Px(VN_BUTTON), Px(VN_BUTTON))), VN_BUTTON * 0.5).legible(0.6)
                        })
                        .collect()
                });
            });
        }
        for (i, kind) in [Icon::Sliders, Icon::Close].into_iter().enumerate() {
            let base = BUTTON[glassy][lines][bars];
            let st = ui.styled(if icon_shown(kind) { base.size(VN_BUTTON, VN_BUTTON) } else { base.h(VN_BUTTON).pad_xy(VN_BUTTON * 0.25, 0.0) });
            ui.node(st, 1 + i as u64, |ui| {
                if i == 0 {
                    ui.on_press(|w, fx| w.open_drawer(Side::Right, fx));
                } else {
                    ui.on_press(|w, fx| w.close_vn(fx));
                }
                match (icon_shown(kind), i) {
                    (false, _) => ui.text(&PLAIN, &LABEL, if i == 0 { tr("设置") } else { tr("关闭") }),
                    (true, 0) => ui.icon(&SLIDERS, kind as u32, VN_INK),
                    (true, _) => ui.draw(&STAR, 0, |d, w| paint_star(w, d.bounds.at(), 13.0, ink(), 0.0)),
                }
            });
        }
    });
}

/// 舞台上滚轮滚的是对白：攒着，等事件里取（见 buttons）
#[derive(Default)]
pub(crate) struct Wheels(pub(super) std::cell::RefCell<Vec<WheelInput>>);

impl Scroller for Wheels {
    fn measured(&self, _: Rect<Px>, _: f32) {}

    fn step(&self, _: Instant, _: f32) -> (f32, bool) {
        (0.0, false)
    }

    fn wheel(&self, e: &WheelInput) -> bool {
        self.0.borrow_mut().push(e.clone());
        true
    }
}

pub(super) static COVER: Skin = cover();
pub(super) static GROUND: Skin = cover().scrolls();
pub(super) const BUTTON: [[[Skin; 2]; 2]; 2] = {
    const B: Skin = row().fixed().round(ROUND).center().middle().pointer();
    const DARK: Skin = B.fill(VN_BUTTON_BG);
    const fn pressed(s: Skin, p: &'static Paint) -> [Skin; 2] {
        [s, s.press(p)]
    }
    static DOWN: Paint = Paint { fill: VN_BUTTON_DOWN, ..DARK.paint };
    static DOWN_LINE: Paint = Paint { fill: VN_BUTTON_DOWN, ..DARK.border(1.0, VN_BUTTON_EDGE).paint };
    static GLASS_DOWN: Paint = Paint { fill: VN_GLASS_DOWN, ..B.paint };
    [[pressed(DARK, &DOWN), pressed(DARK.border(1.0, VN_BUTTON_EDGE), &DOWN_LINE)], [pressed(B, &GLASS_DOWN), pressed(B, &GLASS_DOWN)]]
};
pub(super) static SLIDERS: Skin = block().size(16.0, 16.0).fixed();
pub(super) static STAR: Skin = block().size(13.0, 13.0).fixed();
pub(super) static LABEL: Type = ty(12.0, VN_INK).line(16.0).single();
