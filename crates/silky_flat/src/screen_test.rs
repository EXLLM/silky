//! 多表同屏时的依赖、重排和事件。离屏窗口与应用走同一条路径。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::platform::headless::Headless;
use crate::*;

use crate::{block, col, Engine, Flat, FlatView, Ink, Paint, Screen, Skin, Ui as Pen};

struct Leaf {
    count: Rc<Cell<u32>>,
    color: u32,
    height: f32,
    hover: bool,
    /// 取另一片叶子（下标）的颜色
    reads: Option<usize>,
    replay: Option<Rc<Cell<u32>>>,
    trace: Option<Rc<RefCell<Vec<String>>>>,
    name: &'static str,
    propagation: u8,
    press: Option<fn(&mut Root, &mut Fx<Root>)>,
    scroll: Option<Rc<TraceScroll>>,
}

fn colors(e: &mut Engine<Root>, _: &Root) {
    e.set_palette(&[hex_rgb(0x00ff00).into()]);
}

fn leaf(i: usize, w: &Root, ui: &mut Pen<Root>) {
    let l = &w.leaves[i];
    l.count.set(l.count.get() + 1);
    let color: Hsl = hex_rgb(l.reads.map_or(l.color, |j| w.leaves[j].color)).into();
    let ink = ui.ink(color);
    let skin = block().w(100.0).h(l.height).fill(ink);
    let skin = if l.hover { skin.hover(&HOVER).cursor(CursorKind::Text) } else { skin };
    let skin = if l.scroll.is_some() { skin.scrolls() } else { skin };
    let skin = ui.styled(skin);
    let body = |ui: &mut Pen<Root>| {
        if let Some(press) = l.press { ui.on_press(press); }
        if l.trace.is_some() {
            ui.on_hover(move |w, _, on| {
                let l = &w.leaves[i];
                l.trace.as_ref().unwrap().borrow_mut().push(format!("{} 悬停 {on}", l.name));
            });
            ui.on_down(move |w, fx| {
                let l = &w.leaves[i];
                l.trace.as_ref().unwrap().borrow_mut().push(format!("{} 按下", l.name));
                if l.propagation == 1 { fx.pane().hold_focus(); }
                if l.propagation == 2 { fx.stop(); }
            });
            ui.on_press(move |w, fx| {
                let l = &w.leaves[i];
                l.trace.as_ref().unwrap().borrow_mut().push(format!("{} 点击", l.name));
                if l.propagation == 3 { fx.stop(); }
            });
            ui.on_outside(move |w, _| {
                let l = &w.leaves[i];
                l.trace.as_ref().unwrap().borrow_mut().push(format!("{} 外按", l.name));
            });
            ui.on_context(move |w, _| {
                let l = &w.leaves[i];
                l.trace.as_ref().unwrap().borrow_mut().push(format!("{} 右键", l.name));
            });
            ui.on_drag(move |w, _, d| {
                let l = &w.leaves[i];
                l.trace.as_ref().unwrap().borrow_mut().push(format!("{} 拖动 {:?}", l.name, d.phase));
            });
        }
        if let Some(left) = &l.replay {
            let left = left.clone();
            ui.draw(&REPLAY, 0, move |_, pane| {
                if left.get() > 0 {
                    let left = left.clone();
                    pane.replay_frames(move |_| {
                        left.set(left.get() - 1);
                        left.get() > 0
                    });
                }
            });
        }
        if l.scroll.is_some() { ui.leaf(&TALL_SCROLL_CONTENT, 100); }
    };
    if let Some(scroll) = &l.scroll { ui.scroller(skin, 0, scroll.clone(), body); } else { ui.node(skin, 0, body); }
}

static HOVER: Paint = Paint { fill: Ink(1), ..Paint::NONE };
static REPLAY: Skin = block().inset(0.0);
static TALL_SCROLL_CONTENT: Skin = block().h(200.0);

struct TraceScroll {
    name: &'static str,
    trace: Rc<RefCell<Vec<String>>>,
    takes: Cell<bool>,
}

impl crate::Scroller for TraceScroll {
    fn measured(&self, _: Rect<Px>, _: f32) {}
    fn step(&self, _: std::time::Instant, _: f32) -> (f32, bool) { (0.0, false) }
    fn wheel(&self, _: &WheelInput) -> bool {
        self.trace.borrow_mut().push(format!("{} 滚轮 {}", self.name, self.takes.get()));
        self.takes.get()
    }
}

struct Root {
    count: Rc<Cell<u32>>,
    leaves: Vec<Leaf>,
    tables: Vec<Flat<Root>>,
    show: usize,
    trace: Option<Rc<RefCell<Vec<String>>>>,
    drag_trace: bool,
    overlay: bool,
    scroll: Option<Rc<TraceScroll>>,
}

fn root(r: &Root, ui: &mut Pen<Root>) {
    static PAGE: Skin = col().full();
    static SCROLL_PAGE: Skin = col().full().scrolls();
    static CELL: Skin = block().w(100.0);
    static COVER: Skin = block().abs(0.0, 0.0).size(85.0, 45.0);
    r.count.set(r.count.get() + 1);
    let body = |ui: &mut Pen<Root>| {
        if r.trace.is_some() {
            ui.on_down(|r, _| r.trace.as_ref().unwrap().borrow_mut().push("根表 按下".into()));
        }
        if r.drag_trace { ui.on_drag(|r, _, d| r.trace.as_ref().unwrap().borrow_mut().push(format!("根表 拖动 {:?}", d.phase))); }
        for (i, flat) in r.tables.iter().enumerate().take(r.show) {
            ui.view_fit(&CELL, i as u64, flat);
        }
        if r.overlay {
            ui.node(&COVER, 99, |ui| {
                ui.block();
                ui.on_down(|r, _| r.trace.as_ref().unwrap().borrow_mut().push("挡板 按下".into()));
            });
        }
    };
    if let Some(scroll) = &r.scroll { ui.scroller(&SCROLL_PAGE, 0, scroll.clone(), body); } else { ui.node(&PAGE, 0, body); }
}

struct Ui {
    h: Headless,
    counts: Vec<Rc<Cell<u32>>>,
    table: Flat<Root>,
    focus: FocusKey,
    other: FocusKey,
    _gpu: std::sync::MutexGuard<'static, ()>,
}

fn ui(tweak: impl Fn(&mut Vec<Leaf>) + 'static) -> Option<Ui> {
    let _gpu = crate::check::gpu();
    let counts: Vec<Rc<Cell<u32>>> = (0..4).map(|_| Rc::default()).collect();
    let made = Rc::new(RefCell::new(None));
    let h = Headless::launch(Size::new(Px(300.0), Px(300.0)), 1.0, Duration::from_millis(5), {
        let (counts, made) = (counts.clone(), made.clone());
        move |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let ts = fx.typesetter().clone();
                let mut leaves: Vec<Leaf> = [0xff0000, 0x00aaff, 0x8800ff].into_iter().zip(&counts[1..]).enumerate().map(|(i, (color, n))| {
                    Leaf { count: n.clone(), color, height: 50.0, hover: false, reads: None, replay: None, trace: None, name: ["甲表", "乙表", "丙表"][i], propagation: 0, press: None, scroll: None }
                }).collect();
                tweak(&mut leaves);
                let tables = (0..leaves.len()).map(|i| FlatView::new(&ts, colors, move |w: &Root, ui: &mut Pen<Root>| leaf(i, w, ui))).collect();
                let world = Root { count: counts[0].clone(), leaves, tables, show: 3, trace: None, drag_trace: false, overlay: false, scroll: None };
                let table = FlatView::filling(&ts, |_, _| {}, root);
                let (focus, other) = (FocusKey::new(), FocusKey::new());
                *made.borrow_mut() = Some((table.clone(), focus, other));
                (world, Screen::new(table))
            }).expect("离屏的窗口");
        }
    });
    let (table, focus, other) = made.borrow_mut().take()?;
    let ui = Ui { h, counts, table, focus, other, _gpu };
    ui.h.settle(Duration::from_millis(200), Duration::from_secs(5));
    ui.h.screenshot().ok()?;
    ui.take();
    Some(ui)
}

#[test]
fn pointer_event_trace() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let out = trace.clone();
        let Some(ui) = ui(move |leaves| {
            for leaf in leaves.iter_mut() { leaf.trace = Some(out.clone()); }
            leaves[1].hover = true;
        }) else { return };
        let step = |s: &str| trace.borrow_mut().push(format!("-- {s} --"));
        step("移入甲表");
        ui.h.mouse_move(50.0, 25.0);
        ui.h.run_for(Duration::from_millis(30));
        step("移入乙表");
        ui.h.mouse_move(50.0, 75.0);
        ui.h.run_for(Duration::from_millis(30));
        trace.borrow_mut().push(format!("光标 {:?}", ui.h.cursor()));
        step("乙表拖出并松开");
        let at = Point::new(Px(50.0), Px(75.0));
        ui.h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at: at, mods: Mods::default(), clicks: 1 }));
        let outside = Point::new(Px(220.0), Px(220.0));
        ui.h.input(RawInput::PointerMove(PointerMove { at: outside, held: Some(Button::Left), mods: Mods::default() }));
        ui.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: outside, mods: Mods::default(), clicks: 1 }));
        ui.h.run_for(Duration::from_millis(30));
        trace.borrow_mut().push(format!("光标 {:?}", ui.h.cursor()));
        step("甲表点击与右键");
        ui.h.click(50.0, 25.0);
        ui.h.input(RawInput::PointerDown(PointerDown { button: Button::Right, at: Point::new(Px(50.0), Px(25.0)), mods: Mods::default(), clicks: 1 }));
        ui.h.run_for(Duration::from_millis(30));
        let (different, _) = ui.h.verify(0).unwrap();
        trace.borrow_mut().push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.borrow().join("\n") + "\n", include_str!("../../../testdata/event-traces/pointer.txt"));
    });
}

#[test]
fn replay_click_event_trace() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let left = Rc::new(Cell::new(0));
        let (out, replay) = (trace.clone(), left.clone());
        let Some(ui) = ui(move |leaves| {
            leaves[1].trace = Some(out.clone());
            leaves[1].replay = Some(replay.clone());
        }) else { return };
        left.set(10);
        ui.h.act(|_: &mut Root, _| {});
        ui.h.frame();
        trace.borrow_mut().push(format!("重放中: {}", left.get() > 0));
        ui.h.click(50.0, 75.0);
        trace.borrow_mut().push(format!("更新后帧待出: {}", ui.h.frame_pending()));
        ui.h.run_for(Duration::from_millis(100));
        let (different, _) = ui.h.verify(0).unwrap();
        trace.borrow_mut().push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.borrow().join("\n") + "\n", include_str!("../../../testdata/event-traces/replay.txt"));
    });
}

#[test]
fn propagation_event_trace() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let out = trace.clone();
        let Some(ui) = ui(move |leaves| {
            leaves[0].trace = Some(out.clone());
            leaves[0].propagation = 1;
            leaves[1].trace = Some(out.clone());
            leaves[1].propagation = 2;
        }) else { return };
        ui.h.act(|root: &mut Root, _| root.trace = Some(trace.clone()));
        ui.settle();
        trace.borrow_mut().clear();
        trace.borrow_mut().push("-- 阻止默认 --".into());
        ui.h.click(50.0, 25.0);
        trace.borrow_mut().push("-- 停止传播 --".into());
        ui.h.click(50.0, 75.0);
        assert_eq!(trace.borrow().join("\n") + "\n", include_str!("../../../testdata/event-traces/propagation.txt"));
    });
}

#[test]
fn held_focus_stays_but_plain_click_focuses_rule() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let out = trace.clone();
        let Some(ui) = ui(move |leaves| {
            leaves[0].trace = Some(out.clone());
            leaves[0].propagation = 1;
        }) else { return };
        ui.h.act(|_: &mut Root, _| ui.table.rule(Some(ui.focus.clone()), ui.other.clone(), |_, _, _| false));
        ui.settle();
        ui.h.act(|_: &mut Root, fx| fx.pane().focus(&ui.other));
        ui.h.click(50.0, 25.0);
        assert!(ui.h.act(|_: &mut Root, fx| ui.other.is_focused(fx.pane())));
        ui.h.click(50.0, 75.0);
        assert!(ui.h.act(|_: &mut Root, fx| ui.focus.is_focused(fx.pane())));
    });
}

#[test]
fn intercepted_release_does_not_leak_an_action_to_the_next_release() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let out = trace.clone();
        let Some(ui) = ui(move |leaves| {
            leaves[0].trace = Some(out.clone());
            leaves[0].propagation = 3;
        }) else { return };
        ui.h.act(|root: &mut Root, _| { root.trace = Some(trace.clone()); root.drag_trace = true; });
        ui.settle();
        trace.borrow_mut().clear();
        ui.h.click(50.0, 25.0);
        assert!(trace.borrow().iter().any(|s| s == "甲表 点击"));
        assert!(!trace.borrow().iter().any(|s| s == "根表 拖动 End"));
        trace.borrow_mut().clear();
        ui.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: Point::new(Px(200.0), Px(200.0)), mods: Mods::default(), clicks: 1 }));
        assert!(!trace.borrow().iter().any(|s| s == "根表 拖动 End"));
    });
}

#[test]
fn cover_event_trace() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let out = trace.clone();
        let Some(ui) = ui(move |leaves| leaves[0].trace = Some(out.clone())) else { return };
        ui.h.act(|root: &mut Root, _| { root.trace = Some(trace.clone()); root.overlay = true; });
        ui.settle();
        trace.borrow_mut().clear();
        ui.h.click(50.0, 25.0);
        let (different, _) = ui.h.verify(0).unwrap();
        trace.borrow_mut().push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.borrow().join("\n") + "\n", include_str!("../../../testdata/event-traces/cover.txt"));
    });
}

/// 里外两张表都按着：挪动、抬起两张都收到；拖着时按一下右键，左键的拖动接着走
#[test]
fn missing_pointer_up_cancels_the_press() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let out = trace.clone();
        let Some(ui) = ui(move |leaves| leaves[1].trace = Some(out.clone())) else { return };
        let at = Point::new(Px(50.0), Px(75.0));
        let mods = Mods::default();
        ui.h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at, mods, clicks: 1 }));
        ui.h.input(RawInput::PointerMove(PointerMove { at, held: None, mods }));
        ui.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at, mods, clicks: 1 }));
        assert!(trace.borrow().iter().any(|s| s.contains("按下")));
        assert!(!trace.borrow().iter().any(|s| s.contains("点击")));
        ui.h.click(50.0, 75.0);
        assert_eq!(trace.borrow().iter().filter(|s| s.contains("点击")).count(), 1);
    });
}

#[test]
fn held_tables_event_trace() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let out = trace.clone();
        let Some(ui) = ui(move |leaves| leaves[1].trace = Some(out.clone())) else { return };
        ui.h.act(|root: &mut Root, _| { root.trace = Some(trace.clone()); root.drag_trace = true; });
        ui.settle();
        trace.borrow_mut().clear();
        let step = |s: &str| trace.borrow_mut().push(format!("-- {s} --"));
        let at = |x: f32, y: f32| Point::new(Px(x), Px(y));
        let held = |p: Point<Px>| RawInput::PointerMove(PointerMove { at: p, held: Some(Button::Left), mods: Mods::default() });
        step("按下乙表");
        ui.h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at: at(50.0, 75.0), mods: Mods::default(), clicks: 1 }));
        ui.h.input(held(at(60.0, 90.0)));
        step("拖着按右键");
        ui.h.input(RawInput::PointerDown(PointerDown { button: Button::Right, at: at(60.0, 90.0), mods: Mods::default(), clicks: 1 }));
        ui.h.input(RawInput::PointerUp(PointerUp { button: Button::Right, at: at(60.0, 90.0), mods: Mods::default(), clicks: 1 }));
        step("拖出去再松开");
        ui.h.input(held(at(250.0, 250.0)));
        ui.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: at(250.0, 250.0), mods: Mods::default(), clicks: 1 }));
        step("松开以后再挪");
        ui.h.input(RawInput::PointerMove(PointerMove { at: at(50.0, 75.0), held: None, mods: Mods::default() }));
        ui.h.run_for(Duration::from_millis(30));
        let (different, _) = ui.h.verify(0).unwrap();
        trace.borrow_mut().push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.borrow().join("\n") + "\n", include_str!("../../../testdata/event-traces/held.txt"));
    });
}

#[test]
fn nested_wheel_event_trace() {
    Headless::with_virtual_time(|| {
        let trace = Rc::new(RefCell::new(Vec::new()));
        let inner = Rc::new(TraceScroll { name: "内表", trace: trace.clone(), takes: Cell::new(false) });
        let outer = Rc::new(TraceScroll { name: "根表", trace: trace.clone(), takes: Cell::new(true) });
        let child = inner.clone();
        let Some(ui) = ui(move |leaves| leaves[0].scroll = Some(child.clone())) else { return };
        ui.h.act(|root: &mut Root, _| root.scroll = Some(outer.clone()));
        ui.settle();
        trace.borrow_mut().clear();
        ui.h.mouse_move(50.0, 25.0);
        ui.h.wheel(50.0, 25.0, -20.0);
        inner.takes.set(true);
        ui.h.wheel(50.0, 25.0, -20.0);
        let (different, _) = ui.h.verify(0).unwrap();
        trace.borrow_mut().push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.borrow().join("\n") + "\n", include_str!("../../../testdata/event-traces/wheel.txt"));
    });
}

impl Ui {
    fn settle(&self) {
        self.h.settle(Duration::from_millis(30), Duration::from_millis(600));
    }

    /// 上次问到现在各 render 了几次：根、a、b、c
    fn take(&self) -> Vec<u32> {
        self.counts.iter().map(|c| c.replace(0)).collect()
    }

    fn edit(&self, i: usize, f: impl FnOnce(&mut Leaf)) {
        self.h.act(|r: &mut Root, _| f(&mut r.leaves[i]));
        self.settle();
    }

    fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        let (w, _, data) = self.h.screenshot().unwrap();
        let at = (y * w as usize + x) * 4;
        [data[at], data[at + 1], data[at + 2]]
    }

    /// 与整个重画的逐像素一样
    fn check(&self) {
        let (n, area) = self.h.verify(0).unwrap();
        assert_eq!(n, 0, "与整个重画的不一样：{area:?}");
    }
}

#[test]
fn a_change_rewrites_each_table_once() {
    // 世界改过，挂着的表各重写一遍；没变的与上一遍比出来一样，画面不动
    let Some(ui) = ui(|_| {}) else { return };
    ui.edit(1, |l| l.color = 0x123456);
    assert_eq!(ui.take(), [1, 1, 1, 1]);
    assert_eq!(ui.pixel(50, 75), [0x12, 0x34, 0x56]);
    assert_eq!(ui.pixel(50, 25), [0xff, 0, 0]);
    ui.check();
}

#[test]
fn a_leaf_reading_another_follows_it() {
    // 没有记读取这回事：c 先不读，后来读 a，a 变了它就跟着变；不读了就不跟
    let Some(ui) = ui(|_| {}) else { return };
    ui.edit(0, |l| l.color = 0x111111);
    assert_eq!(ui.take(), [1, 1, 1, 1]);
    assert_eq!(ui.pixel(50, 125), [0x88, 0, 0xff]);
    ui.edit(2, |l| l.reads = Some(0));
    ui.take();
    ui.edit(0, |l| l.color = 0x222222);
    assert_eq!(ui.take(), [1, 1, 1, 1]);
    assert_eq!(ui.pixel(50, 125), [0x22; 3]);
    ui.edit(2, |l| l.reads = None);
    ui.take();
    ui.edit(0, |l| l.color = 0x333333);
    assert_eq!(ui.take(), [1, 1, 1, 1]);
    assert_eq!(ui.pixel(50, 125), [0x88, 0, 0xff], "不再读了就不跟");
    ui.check();
}

#[test]
fn a_resized_table_moves_its_siblings() {
    let Some(ui) = ui(|_| {}) else { return };
    ui.edit(0, |l| l.height = 80.0);
    assert_eq!(ui.take(), [1, 1, 1, 1]);
    assert_eq!(ui.pixel(50, 70), [0xff, 0, 0]);
    assert_eq!(ui.pixel(50, 100), [0, 0xaa, 0xff]);
    assert_eq!(ui.pixel(50, 150), [0x88, 0, 0xff]);
    ui.check();
}

#[test]
fn hovering_updates_only_its_table() {
    let Some(ui) = ui(|l| l[1].hover = true) else { return };
    ui.h.mouse_move(50.0, 25.0);
    ui.settle();
    assert_eq!(ui.take(), [0; 4], "没有悬停样式的不重画");
    ui.h.mouse_move(50.0, 75.0);
    ui.settle();
    assert_eq!(ui.take(), [0; 4], "悬停只改外观表");
    assert_eq!(ui.pixel(50, 75), [0, 0xff, 0]);
    ui.h.mouse_move(52.0, 76.0);
    ui.settle();
    assert_eq!(ui.take(), [0; 4], "还在它上面");
    ui.check();
    ui.take();
    ui.h.mouse_move(250.0, 250.0);
    ui.settle();
    assert_eq!(ui.take(), [0; 4]);
    assert_eq!(ui.pixel(50, 75), [0, 0xaa, 0xff]);
    // 光标不动、色块挪到光标底下：也要亮起来
    ui.h.mouse_move(50.0, 120.0);
    ui.settle();
    ui.edit(0, |l| l.height = 100.0);
    assert_eq!(ui.pixel(50, 120), [0, 0xff, 0]);
    ui.check();
}

#[test]
fn idle_windows_draw_nothing() {
    let Some(ui) = ui(|_| {}) else { return };
    for k in 0..20 {
        ui.h.mouse_move(10.0 + k as f32, 200.0);
        ui.h.pump();
        assert!(!ui.h.frame() || ui.take() == [0; 4]);
    }
    assert_eq!(ui.take(), [0; 4]);
    ui.h.update(|rt| rt.redraw_window());
    ui.settle();
    assert!(ui.take().iter().all(|n| *n >= 1), "外观变了全部重画");
}

/// 重放（自定义绘制自己在动）期间不重写任何表，结束时只重写登记它的那个
#[test]
fn replays_do_not_render_until_they_end() {
    let left = Rc::new(Cell::new(0));
    let l = left.clone();
    let Some(ui) = ui(move |v| v[1].replay = Some(l.clone())) else { return };
    left.set(10);
    ui.edit(1, |_| {});
    assert_eq!(left.get(), 0, "一帧接一帧放完了");
    assert_eq!(ui.take(), [1, 1, 2, 1], "开头各一次，结束时再重画登记它的那个");
    ui.check();
}


#[test]
fn detaching_a_table_removes_its_output() {
    let Some(ui) = ui(|_| {}) else { return };
    ui.edit(2, |l| l.color = 0x010203);
    ui.take();
    let show = |k| {
        ui.h.act(|r: &mut Root, _| r.show = k);
        ui.settle();
    };
    show(2);
    assert_eq!(ui.take()[0], 1, "根按新的 show 写一遍");
    assert_eq!(ui.pixel(50, 125), [0xff; 3]);
    ui.check();
    show(3);
    assert_eq!(ui.pixel(50, 125), [1, 2, 3]);
    ui.check();
}

/// 根准备里缩放（Pane::set_zoom，页面缩放就是这样）：这一帧就按新的视口画、各表按新的宽度排。
/// 以前这一帧还裁在旧的视口里，缩小时右边、下边一条画不出来，下一帧才补上（缩放途中每帧都缺一条）
#[test]
fn zoom_set_in_root_prepare_draws_the_whole_window_that_frame() {
    struct Zoomed {
        zoom: f32,
    }
    fn page(_: &Zoomed, ui: &mut Pen<Zoomed>) {
        let ink = ui.ink(hex_rgb(0xff0000).into());
        let skin = ui.styled(block().full().fill(ink));
        ui.leaf(skin, 0);
    }
    fn prepare(w: &mut Zoomed, fx: &mut Fx<Zoomed>) -> bool {
        fx.pane().set_zoom(w.zoom);
        false
    }
    let _gpu = crate::check::gpu();
    let h = Headless::launch(Size::new(Px(300.0), Px(300.0)), 1.0, Duration::from_millis(5), |rt| {
        rt.open(PaneOptions::default(), |fx| {
            let table = FlatView::filling(fx.typesetter(), |_, _| {}, page);
            (Zoomed { zoom: 1.0 }, Screen::new(table).preparing(prepare))
        })
        .expect("离屏的窗口");
    });
    h.settle(Duration::from_millis(50), Duration::from_secs(5));
    let Ok(_) = h.screenshot() else { return };
    let pixel = |x: usize, y: usize| {
        let (w, _, data) = h.screenshot().unwrap();
        let at = (y * w as usize + x) * 4;
        [data[at], data[at + 1], data[at + 2]]
    };
    assert_eq!(pixel(290, 290), [0xff, 0, 0]);
    h.act(|w: &mut Zoomed, _| w.zoom = 0.5);
    h.force_frame();
    assert_eq!(pixel(290, 290), [0xff, 0, 0], "缩小的那一帧右下角也画到了");
    assert_eq!(pixel(10, 10), [0xff, 0, 0]);
}

#[test]
fn bound_leaf_moves_without_rewrite_and_keeps_hit_area() {
    check_bound_hit(false, false);
}

#[test]
fn bound_group_moves_clipped_child_without_rewrite() {
    check_bound_hit(true, false);
}

#[test]
fn local_clip_matches_full_rewrite_and_hit_area() {
    check_bound_hit(true, true);
}

fn check_bound_hit(group: bool, local: bool) {
    struct Demo {
        group: bool,
        local: bool,
        bind: bool,
        handle: Cell<Option<PoseHandle>>,
        writes: Cell<u32>,
        dx: f32,
        clicks: u32,
    }
    fn view(w: &Demo, ui: &mut Pen<Demo>) {
        static ROOT: Skin = col().full();
        static CELL: Skin = block().size(24.0, 24.0).fill(Ink(1));
        static GROUP: Skin = block().size(16.0, 24.0).hidden();
        w.writes.set(w.writes.get() + 1);
        ui.node(&ROOT, 0, |ui| {
            if w.group {
                if w.local {
                    ui.shift(w.dx, 0.0);
                    if w.bind {
                        w.handle.set(Some(ui.bind_group_pose()));
                    }
                }
                ui.node(&GROUP, 1, |ui| {
                    if !w.local {
                        ui.shift(w.dx, 0.0);
                        w.handle.set(Some(ui.bind_group_pose()));
                    }
                    ui.node(&CELL, 2, |ui| ui.on_press(|w, _| w.clicks += 1));
                });
            } else {
                ui.node(&CELL, 1, |ui| {
                    ui.shift(w.dx, 0.0);
                    ui.on_press(|w, _| w.clicks += 1);
                    w.handle.set(Some(ui.bind_pose()));
                });
            }
        });
    }
    let _gpu = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let h = Headless::launch(Size::new(Px(120.0), Px(60.0)), 1.0, Duration::from_millis(5), move |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let table = FlatView::filling(fx.typesetter(), |e, _| e.set_palette(&[hex_rgb(0xff0000).into()]), view);
                let engine = Rc::downgrade(table.engine());
                table.stepping(move |w, ticking, _| {
                    if ticking && w.dx == 0.0 {
                        w.dx = 60.0;
                        let u = PoseUpdate { handle: w.handle.get().unwrap(), shift: [w.dx, 0.0], opacity: 1.0 };
                        let ok = engine.upgrade().unwrap().borrow_mut().try_update_poses(&[u]);
                        return Step { rewrite: !ok, more: false };
                    }
                    Step { rewrite: false, more: w.dx == 0.0 }
                });
                (Demo { group, local, bind: true, handle: Cell::new(None), writes: Cell::new(0), dx: 0.0, clicks: 0 }, Screen::new(table))
            }).expect("离屏窗口");
        });
        h.run_for(Duration::from_millis(80));
        let Ok((w, _, pixels)) = h.screenshot() else { eprintln!("无离屏设备，跳过像素对照"); return };
        assert_eq!(h.look(|d: &Demo| (d.dx, d.writes.get())), (60.0, 1));
        let pixel = |x: usize| {
            let i = (10 * w as usize + x) * 4;
            &pixels[i..i + 3]
        };
        assert_eq!(pixel(10), [255, 255, 255]);
        assert_eq!(pixel(70), [255, 0, 0]);
        if group {
            assert_eq!(pixel(80), [255, 255, 255]);
            h.click(80.0, 10.0);
            assert_eq!(h.look(|d: &Demo| d.clicks), 0);
        }
        h.click(10.0, 10.0);
        assert_eq!(h.look(|d: &Demo| d.clicks), 0);
        h.click(70.0, 10.0);
        assert_eq!(h.look(|d: &Demo| d.clicks), 1);
        if local {
            h.act(|d: &mut Demo, _| d.bind = false);
            h.force_frame();
            assert!(h.look(|d: &Demo| d.writes.get()) > 1);
            assert!(h.screenshot().unwrap().2 == pixels, "解除绑定后像素应完全相同");
        }
    });
}

#[cfg(test)]
mod update_bench;

#[test]
fn repaint_only_records_the_requested_table_once() {
    Headless::with_virtual_time(|| {
        let Some(ui) = ui(|_| {}) else { return };
        let child = ui.h.look(|w: &Root| w.tables[1].clone());
        child.repaint();
        child.repaint();
        let cost = crate::profile::measure_writes(|| ui.h.force_frame());
        assert_eq!(ui.take(), [0; 4]);
        assert_eq!(cost.solves, 0);
        let paints = |s: &crate::profile::Writes| s.by_table.values().map(|t| t.passes[4]).sum::<usize>();
        assert_eq!(paints(&cost), 1);
        assert_eq!(paints(&crate::profile::measure_writes(|| ui.h.force_frame())), 0);
        child.repaint();
        child.rewrite();
        ui.h.force_frame();
        assert_eq!(ui.take(), [0, 0, 1, 0]);
        ui.check();
    });
}

#[test]
fn pointer_updates_are_scoped_to_one_callback() {
    Headless::with_virtual_time(|| {
        let Some(ui) = ui(|leaves| {
            leaves[2].reads = Some(0);
            leaves[0].press = Some(|w, fx| {
                w.leaves[0].color = 0x123456;
                fx.rewrite_only(&w.tables[0]);
                fx.rewrite_only(&w.tables[2]);
                fx.stop();
            });
            leaves[1].press = Some(|w, fx| {
                fx.repaint_only(&w.tables[1]);
                fx.later(|w, _| w.leaves[0].color = 0xabcdef);
            });
        }) else { return };
        let epoch = crate::run::epoch();
        ui.h.click(50., 25.);
        ui.settle();
        assert_eq!(crate::run::epoch(), epoch);
        assert_eq!(ui.take(), [0, 1, 0, 1]);
        assert_eq!(ui.pixel(50, 125), [0x12, 0x34, 0x56]);
        ui.check();
        ui.take();
        ui.h.click(50., 75.);
        ui.settle();
        assert_eq!(ui.take(), [1; 4]);
        assert_eq!(ui.pixel(50, 125), [0xab, 0xcd, 0xef]);
        ui.check();
    });
}

#[test]
fn a_single_repaint_prepares_one_of_many_tables() {
    struct Grid(Vec<Flat<Grid>>);
    static PAGE: Skin = col().full();
    static ROW: Skin = block().size(64., 2.);
    fn grid(g: &Grid, ui: &mut Pen<Grid>) {
        ui.node(&PAGE, 0, |ui| {
            for (i, row) in g.0.iter().enumerate() { ui.view(&ROW, i as u64, row); }
        });
    }
    let _gpu = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let h = Headless::launch(Size::new(Px(96.), Px(300.)), 1., Duration::from_millis(8), |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let ts = fx.typesetter();
                let rows = (0..128).map(|_| FlatView::filling(ts, |_, _| {}, |_, ui| ui.leaf(&ROW, 0))).collect();
                (Grid(rows), Screen::new(FlatView::filling(ts, |_, _| {}, grid)))
            }).unwrap();
        });
        h.run_for(Duration::from_millis(200));
        if h.screenshot().is_err() { return; }
        let row = h.look(|g: &Grid| g.0[67].clone());
        for _ in 0..3 {
            row.repaint();
            let stats = crate::profile::measure_writes(|| h.force_frame());
            let visits = |i: usize| stats.by_table.values().map(|t| t.passes[i]).sum::<usize>();
            assert_eq!(visits(0), 1);
            assert_eq!(visits(3), 0);
            assert_eq!(visits(4), 1);
            assert_eq!(visits(6), 129);
        }
        let stats = crate::profile::measure_writes(|| {
            h.act(|_: &mut Grid, _| {});
            h.force_frame();
        });
        assert_eq!(stats.tables, 129);
        assert_eq!(h.verify(0).unwrap().0, 0);
    });
}
