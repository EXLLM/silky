//! 像素对照：不同尺寸与缩放下的平表，包含文字、阴影、图标与裁切。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use crate::platform::headless::Headless;
use crate::*;

use crate::engine::Engine;
use crate::table::{Flat, FlatView, Step};
use crate::rise::{RiseCache, RiseText};
use crate::style::{Ink, Shadow, *};
use crate::ui::Ui;

const COLORS: [u32; 8] = [0x202020, 0x888888, 0x2563eb, 0xe5e7eb, 0xffffff, 0xdc2626, 0x16a34a, 0x111111];

fn c(i: u16) -> Hsl {
    hex_rgb(COLORS[usize::from(i) - 1]).into()
}

fn star(_: u32, size: f32) -> Path {
    let mut b = Sketch::new();
    let p = |k: usize| {
        let (r, a) = (if k % 2 == 0 { 0.5 } else { 0.22 }, k as f32 * std::f32::consts::PI / 5.0);
        Point::new(Px(size * (0.5 + r * a.sin())), Px(size * (0.5 - r * a.cos())))
    };
    b.move_to(p(0));
    for k in 1..10 {
        b.line_to(p(k));
    }
    b.close();
    b.fill(FillRule::EvenOdd).expect("星形")
}

const TEXT: &str = "为 AI 检索优化，返回干净的正文摘要；Key 以 tvly- 开头。The quick brown fox jumps over the lazy dog";

static SHADOWS: [Shadow; 2] = [
    Shadow { ink: Ink(8), dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false },
    Shadow { ink: Ink(3), dx: 1.0, dy: 0.0, blur: 9.0, spread: 2.0, outer: false },
];

static PAGE: Skin = col().w_full().pad(13.0).gap(9.5).fill(Ink(5));
static CARD: Skin = col().gap(10.0).pad(14.0).round(8.0).border(1.0, Ink(4)).fill(Ink(5)).shadows(&SHADOWS);
static LINE: Skin = row().center().gap(7.0);
static WIDE: Skin = row().center().between();
static DOT: Skin = block().size(8.0, 8.0).round(ROUND).fill(Ink(7)).fixed();
static PILL: Skin = row().center().h(26.0).pad_xy(12.0, 0.0).round(ROUND).border(1.0, Ink(2)).fixed();
static TRACK: Skin = block().size(34.0, 20.0).round(ROUND).gradient(180.0, Ink(3), Ink(7)).border(1.0, Ink(8)).fixed();
static KNOB: Skin = block().abs(1.0, 1.0).size(16.0, 16.0).round(ROUND).fill(Ink(5)).shadows(&SHADOWS);
static CUT: Skin = block().h(30.0).hidden().round(6.0).fill(Ink(4));
static BIG: Skin = block().size(300.0, 60.0).margin_t(-11.0).fill(Ink(6)).round(20.0);
static HALF: Skin = row().gap(4.0).opacity(0.37);
static CHIPS: Skin = row().wrap().gap(4.0);
static CHIP: Skin = block().pad_xy(7.0, 2.0).round(5.0).fill(Ink(4));
static FILL: Skin = block().grow().min_w(0.0);
static STAR: Skin = block().size(15.0, 15.0).fixed();
static TEXT_BOX: Skin = block();
static T_HEAD: Type = ty(12.5, Ink(1)).medium();
static T_HINT: Type = ty(11.5, Ink(2)).line(16.0);
static T_NAME: Type = ty(13.0, Ink(1)).semibold().ellipsis();
static T_BIG: Type = ty(21.0, Ink(3)).line(30.0);

const RICH: &str = "逐字入场的字 rich text：行内 code_here(x) 与删除线 struck out，还有加粗 bold 的，要折到第二行去";

/// 一段逐字入场的字：行内底色、删除线、加粗、各段颜色
fn rich(cache: &RiseCache) -> RiseText {
    let font = Typeface::ui();
    let cut = |a: &str, b: &str| RICH.find(b).expect("在里面") - RICH.find(a).expect("在里面");
    let lens = [cut("逐", "code"), "code_here(x)".len(), cut(" 与", "struck"), "struck out".len(), cut("，还有", "bold"), "bold".len()];
    let rest = RICH.len() - lens.iter().sum::<usize>();
    let run = |len: usize, color: Hsl| RunStyle::new(len, font.clone(), color);
    let runs = [
        run(lens[0], c(1)),
        RunStyle { deco: Deco { back: Some(c(4)), rule: None }, ..run(lens[1], c(3)) },
        run(lens[2], c(1)),
        RunStyle { deco: Deco { back: None, rule: Some(Rule { at: RuleAt::Through, width: Px(1.0), color: Some(c(6)) }) }, ..run(lens[3], c(6)) },
        run(lens[4], c(1)),
        RunStyle { font: Typeface { weight: Weight::BOLD, ..font.clone() }, ..run(lens[5], c(7)) },
        run(rest, c(1)),
    ];
    RiseText::new(RICH, font.clone(), Px(15.0), Px(24.0), c(1)).rich(runs.into(), 1).with_cache(cache.clone())
}

fn page(root: &Root, ui: &mut Ui<Root>) {
    ui.node(&PAGE, 0, |ui| {
        ui.prose(&TEXT_BOX, 0, rich(&root.cache), &root.time);
        ui.node(&CARD, 0, |ui| {
            ui.node(&WIDE, 0, |ui| {
                ui.node(&LINE, 0, |ui| {
                    ui.icon(&STAR, 0, Ink(1));
                    ui.text(&TEXT_BOX, &T_HEAD, "联网搜索 Search");
                });
                ui.node(&TRACK, 0, |ui| ui.leaf(&KNOB, 0));
            });
            ui.text(&TEXT_BOX, &T_HINT, TEXT);
            ui.node(&LINE, 1, |ui| {
                ui.leaf(&DOT, 0);
                ui.node(&FILL, 0, |ui| ui.text(&TEXT_BOX, &T_NAME, TEXT));
                ui.node(&PILL, 0, |ui| ui.text(&TEXT_BOX, &T_HINT, "测试"));
            });
        });
        ui.node(&CUT, 0, |ui| ui.leaf(&BIG, 0));
        ui.node(&HALF, 0, |ui| {
            ui.node(&CHIP, 0, |ui| ui.text(&TEXT_BOX, &T_BIG, "Half 半透明"));
            ui.icon(&STAR, 0, Ink(6));
        });
        ui.node(&CHIPS, 0, |ui| {
            for k in 0..14u64 {
                ui.node(&CHIP, k, |ui| ui.text(&TEXT_BOX, &T_HINT, &format!("tool_name_{k}")));
            }
        });
    });
}

struct Root {
    flat: Flat<Root>,
    cache: RiseCache,
    /// 走一帧过十秒：入场一帧就放完
    time: Rc<Cell<f64>>,
}

impl Root {
    fn new(fx: &mut Fx<Self>) -> Self {
        let setup = |e: &mut Engine<Root>, _: &Root| {
            e.set_palette(&COLORS.map(|c| hex_rgb(c).into()));
            e.set_icons(star);
        };
        let flat = FlatView::new(fx.typesetter(), setup, page);
        flat.stepping(|r, _, _| {
            r.time.set(r.time.get() + 10.0);
            Step { rewrite: false, more: false }
        });
        Self { flat, cache: RiseCache::default(), time: Rc::default() }
    }
}

fn fixture(r: &Root, ui: &mut Ui<Root>) {
    static PAGE: Skin = col().w_full().h(480.0);
    static BG: Skin = block().inset(0.0);
    static INNER: Skin = col().w_full().pad_xy(7.3, 0.0);
    static TOP: Skin = block().h(10.4);
    static BODY: Skin = block().w_full();
    ui.node(&PAGE, 0, |ui| {
        ui.draw(&BG, 0, |at, pane| pane.draw_slab(Slab::new(at.bounds).fill(hex_rgb(0xf8fafc))));
        ui.node(&INNER, 1, |ui| {
            ui.draw(&TOP, 0, |at, pane| pane.draw_slab(Slab::new(at.bounds).fill(c(3))));
            ui.view_fit(&BODY, 1, &r.flat);
        });
    });
}

fn shot(scale: f32, w: f32) -> Option<(u32, u32, Vec<u8>)> {
    let _one = crate::check::gpu();
    let h = Headless::launch(Size::new(Px(w), Px(480.0)), scale, Duration::from_millis(8), move |rt| {
        rt.open(PaneOptions::default(), |fx| {
            let root = Root::new(fx);
            let outer = FlatView::new(fx.typesetter(), |_, _| {}, fixture);
            (root, crate::Screen::new(outer))
        }).expect("开离屏窗口");
    });
    h.run_for(Duration::from_millis(400));
    h.screenshot().ok()
}

#[test]
fn flat_page_pictures() {
    let Some(dir) = std::env::var_os("SILKY_GOLD").map(std::path::PathBuf::from) else { return };
    for (scale, width) in [(1.0, 420.0), (1.0, 377.0), (1.25, 420.0), (1.5, 401.0), (2.0, 420.0), (3.0, 390.0)] {
        let (w, h, rgba) = shot(scale, width).expect("平表离屏画面");
        let name = format!("flat-page-{scale}-{width}.png");
        let gold = image_crate::open(dir.join(&name)).unwrap_or_else(|e| panic!("{name}：{e}")).into_rgba8();
        assert_eq!(gold.dimensions(), (w, h), "{name}");
        let different = rgba.as_chunks::<4>().0.iter().zip(gold.as_raw().as_chunks::<4>().0).filter(|(a, b)| a != b).count();
        println!("{name}：{different} 个不同的像素");
        assert_eq!(different, 0, "{name}");
    }
}
