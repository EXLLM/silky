//! 滚动的内容放在跟着外面的值走的层里（见 src/motion.rs 的 Motion::live）：滚动途中只重放、不重画，
//! 画出来的与同一位置整个重画的一样。没有可用的显卡（无头的 CI）时跳过

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use silky_flat::platform::headless::Headless;
use silky_flat::Ui as Pen;
use silky_flat::*;

// 同 check::stage::gpu，避免 Vulkan 加载器并发创建和释放实例。
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

const SCALE: f32 = 1.5;
/// 重画一次之后，往前、往后各能滚多远不用再重画
const AHEAD: f32 = 120.0;

/// 滚到哪了、每帧滚多少、层按哪里画的、备好的范围
#[derive(Default)]
struct Wheel {
    off: Cell<f32>,
    step: Cell<f32>,
    frames: Cell<u32>,
    base: Cell<f32>,
    lo: Cell<f32>,
    hi: Cell<f32>,
}

struct List {
    wheel: Rc<Wheel>,
    renders: Rc<Cell<u32>>,
    /// 放进层里；false 为照旧在 CPU 上按此刻的位置画（对照用）
    live: Rc<Cell<bool>>,
    pressed: Rc<Cell<Option<f32>>>,
}

/// 滚动区在窗口里的范围
fn clip() -> Rect<Px> {
    Rect::new(Point::new(Px(10.0), Px(20.0)), Size::new(Px(360.0), Px(260.0)))
}

static PAGE: Skin = block().full();
static VIEWPORT: Skin = block().abs(10.0, 20.0).size(360.0, 260.0).hidden();
static ROWS: Skin = block().inset(0.0);

fn setup(_: &mut Engine<List>, _: &List) {}

/// 根准备：滚着的时候登记重放（登记在根上：按下只重画表，不打断重放）。滚出备好的范围或停下，重放返回 false，
/// 根准备再跑一遍；它说改过世界，各表跟着重写（换一个起点）
fn prepare(w: &mut List, fx: &mut Fx<List>) -> bool {
    if w.wheel.frames.get() > 0 {
        let wheel = w.wheel.clone();
        fx.pane().replay_frames(move |_| {
            wheel.frames.set(wheel.frames.get().saturating_sub(1));
            wheel.off.set(wheel.off.get() + wheel.step.get());
            wheel.frames.get() > 0 && (wheel.lo.get()..=wheel.hi.get()).contains(&wheel.off.get())
        });
    }
    true
}

/// 每写一遍（起步、滚出备好的范围、停下、按下）算一次层的起点；中间的帧只重放
fn rows(w: &List, ui: &mut Pen<List>) {
    w.renders.set(w.renders.get() + 1);
    let wheel = w.wheel.clone();
    let off = wheel.off.get();
    let base = (off * SCALE).round() / SCALE;
    let (lo, hi) = (off - AHEAD, off + AHEAD);
    wheel.base.set(base);
    wheel.lo.set(lo);
    wheel.hi.set(hi);
    let moving = wheel.frames.get() > 0;
    let follow = wheel.clone();
    let motion = Motion::live(w.live.get() && moving, [0.0, base - hi, 0.0, base - lo], move || Point::new(Px(0.0), Px(base - follow.off.get())));
    ui.node(&PAGE, 0, |ui| {
        ui.node(&VIEWPORT, 0, |ui| {
            ui.veil(24.0, 18.0);
            ui.sweep(motion);
            ui.draw(&ROWS, 0, move |at, pane| {
                let top = at.bounds.at();
                let y = top.y - Px(base);
                for i in 0..60 {
                    let origin = Point::new(top.x, y + Px(33.0 * i as f32));
                    if i % 3 == 0 {
                        let rect = pane.snap_rect(Rect::new(origin, Size::new(at.bounds.width, Px(33.0))));
                        pane.draw_slab(Slab::new(rect).fill(hex_rgb(0xdde6f5)).radii(Px(7.0)).rim(Px(1.0)).rim_color(hex_rgb(0x335577)));
                    }
                    let text = format!("第 {i} 行：滚动途中的字 The quick brown fox {i}");
                    let run = RunStyle::new(text.len(), Typeface::ui(), hex_rgb(0x202020).into());
                    let fs = Px(13.0 + (i % 4) as f32);
                    let mut lines = pane.typesetter().paragraphs(text.into(), fs, &[run], Fold::NONE);
                    if let Some(line) = lines.pop() {
                        let at = origin + Point::new(Px(12.0), Px(0.0));
                        let height = fs * 1.3;
                        line.draw(at, height, pane);
                    }
                }
            });
        });
    });
}

struct Ui {
    h: Headless,
    wheel: Rc<Wheel>,
    renders: Rc<Cell<u32>>,
    live: Rc<Cell<bool>>,
    pressed: Rc<Cell<Option<f32>>>,
}

fn ui() -> Option<Ui> {
    let (wheel, renders, live) = (Rc::new(Wheel::default()), Rc::new(Cell::new(0)), Rc::new(Cell::new(true)));
    let pressed = Rc::new(Cell::new(None));
    let h = Headless::launch(Size::new(Px(400.0), Px(320.0)), SCALE, Duration::from_millis(5), {
        let (wheel, renders, live, pressed) = (wheel.clone(), renders.clone(), live.clone(), pressed.clone());
        move |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let table = FlatView::filling(fx.typesetter(), setup, rows);
                // 按下：监听里按画的时候记下的位置算
                let screen = Screen::new(table).preparing(prepare).input_hook(|event, list: &mut List, _| {
                    if let RawInput::PointerDown(e) = event
                        && e.button == Button::Left
                        && clip().contains(&e.at)
                    {
                        list.pressed.set(Some(list.wheel.off.get() - list.wheel.base.get()));
                    }
                    Hooked::Pass
                });
                (List { wheel, renders, live, pressed }, screen)
            }).expect("离屏的窗口");
        }
    });
    let ui = Ui { h, wheel, renders, live, pressed };
    ui.h.settle(Duration::from_millis(200), Duration::from_secs(5));
    ui.h.screenshot().ok()?;
    ui.renders.set(0);
    Some(ui)
}

impl Ui {
    /// 从此刻起每帧滚 step，滚 n 帧
    fn scroll(&self, step: f32, n: u32) {
        self.wheel.step.set(step);
        self.wheel.frames.set(n);
        self.h.act(|_: &mut List, _| {});
        self.h.pump();
    }
}

/// 滚动途中不重画：只有起步、滚出备好的范围、停下时各画一次
#[test]
fn scrolling_replays_until_the_prepared_range_runs_out() {
    let _gpu = GPU.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(ui) = ui() else { return };
    ui.scroll(1.3, 160);
    let mut frames = 0;
    while ui.h.frame_pending() && frames < 400 {
        ui.h.pump();
        ui.h.frame();
        frames += 1;
    }
    assert!(frames >= 160, "{frames}");
    assert!((ui.wheel.off.get() - 160.0 * 1.3).abs() < 1e-2, "每帧只推进一次：{}", ui.wheel.off.get());
    // 208 px，每重画一次能走 120 px：起步、出界一次、停下
    assert!(ui.renders.get() <= 4, "重画了 {} 次", ui.renders.get());
    assert!(!ui.h.layers_moving());
}

/// 滚动途中每一帧都与同一位置整个重画的一样：字按 1/4 像素走，框的边、软裁切也对得上
#[test]
fn a_scrolled_frame_is_the_redrawn_frame() {
    let _gpu = GPU.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(ui) = ui() else { return };
    for (step, n) in [(0.37, 9), (2.9, 14), (-1.13, 11), (0.08, 6)] {
        ui.scroll(step, 1000);
        for _ in 0..n {
            ui.h.pump();
            ui.h.frame();
        }
        assert!(ui.h.layers_moving());
        ui.live.set(false);
        let (diff, r) = ui.h.verify(2).expect("对照");
        ui.live.set(true);
        assert_eq!(diff, 0, "滚到 {} 时差 {diff} 个像素：{r:?}", ui.wheel.off.get());
        ui.wheel.frames.set(0);
        ui.h.settle(Duration::from_millis(30), Duration::from_millis(600));
    }
}

/// 滚动途中按下鼠标：监听里按画的时候记下的位置算，先把层落到此刻的位置；之后接着滚
#[test]
fn pressing_lands_the_scrolled_layer_first() {
    let _gpu = GPU.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(ui) = ui() else { return };
    ui.scroll(2.3, 1000);
    for _ in 0..12 {
        ui.h.pump();
        ui.h.frame();
    }
    ui.renders.set(0);
    ui.h.click(100.0, 100.0);
    let d = ui.pressed.get().expect("按到了");
    assert!(d.abs() <= 0.5 / SCALE + 1e-3, "按下时层还挪开着 {d}");
    assert_eq!(ui.renders.get(), 1);
    let at = ui.wheel.off.get();
    for _ in 0..5 {
        ui.h.pump();
        assert!(ui.h.frame(), "接着滚");
    }
    assert!((ui.wheel.off.get() - at - 5.0 * 2.3).abs() < 1e-2, "每帧照常推进一次：{}", ui.wheel.off.get() - at);
    ui.live.set(false);
    assert_eq!(ui.h.verify(2).expect("对照").0, 0);
}
