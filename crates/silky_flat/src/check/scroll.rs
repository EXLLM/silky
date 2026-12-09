//! 滚动：滚动只动节点表，不重写其它，以及拖动的位置与滚轮的投递。

use std::rc::Rc;

use crate::*;

use crate::frame::{Entry, Scroller};
use crate::style::*;
use crate::ui::Ui;

use super::*;

/// 给定偏移的滚动
#[derive(Default)]
pub(super) struct Fixed {
    pub(super) y: std::cell::Cell<f32>,
    pub(super) seen: std::cell::Cell<(f32, f32)>,
    pub(super) wheeled: std::cell::Cell<u32>,
    pub(super) takes: std::cell::Cell<bool>,
}

impl Scroller for Fixed {
    fn measured(&self, view: Rect<Px>, content: f32) {
        self.seen.set((view.height.0, content));
    }
    fn step(&self, _: std::time::Instant, _: f32) -> (f32, bool) {
        (self.y.get(), false)
    }
    fn wheel(&self, _: &WheelInput) -> bool {
        self.wheeled.set(self.wheeled.get() + 1);
        self.takes.get()
    }
}

pub(super) static VIEW: Skin = block().full().scrolls();
pub(super) static INNER: Skin = block().h(60.0).scrolls();
pub(super) static TALL: Skin = col().gap(10.0);
pub(super) static ITEM: Skin = row().h(100.0).fill(Ink(1)).reveal();
pub(super) static KIDS: Skin = col().reveal().reveal_kids();
pub(super) static PART: Skin = row().h(40.0).fill(Ink(2));
pub(super) static BACKED: Skin = cover().fill(Ink(3));

pub(super) const SLOW: Entry = Entry { secs: 0.5, curve: Curve::LINEAR, delay: 0.1, stagger: 0.05, lag: 0.2, shift: 20.0 };

pub(super) fn wheel_event() -> WheelInput {
    WheelInput::default()
}

#[test]
fn scrolling_moves_the_node_table_and_nothing_else() {
    let mut s = stage();
    let (outer, inner) = (Rc::new(Fixed::default()), Rc::new(Fixed::default()));
    let (o, i) = (outer.clone(), inner.clone());
    let view = move |ui: &mut Ui<()>| {
        ui.scroller(&VIEW, 0, o.clone(), |ui| {
            ui.node(&TALL, 0, |ui| {
                for k in 0..10 {
                    ui.leaf(&ITEM, k);
                }
                ui.scroller(&INNER, 99, i.clone(), |ui| ui.node(&TALL, 0, |ui| ui.leaf(&ITEM, 1)));
            });
        });
    };
    s.show(0.0, false, &view);
    assert_eq!(outer.seen.get(), (300.0, 10.0 * 110.0 + 60.0), "视口、内容多高直接给出来");
    assert_eq!(inner.seen.get(), (60.0, 100.0));
    let (computed, emitted) = (s.e.computed, s.e.emitted);
    let third = s.e.rows()[4].id;
    assert_eq!(y(&s, third), 220.0);
    outer.y.set(150.5);
    s.step(0.1);
    assert_eq!(y(&s, third), 69.5, "小数的偏移也照走");
    assert_eq!((s.e.computed, s.e.emitted), (computed, emitted), "不排版、不发图元");
    // 滚轮先问最里面的，它不接才往外让
    outer.y.set(1000.0);
    s.step(0.2);
    let at = Point::new(50.0, 110.0);
    outer.takes.set(true);
    assert!(s.e.wheel(at, &wheel_event()).0);
    assert_eq!((inner.wheeled.get(), outer.wheeled.get()), (1, 1));
    inner.takes.set(true);
    assert!(s.e.wheel(at, &wheel_event()).0);
    assert_eq!((inner.wheeled.get(), outer.wheeled.get()), (2, 1));
    assert!(!s.e.wheel(Point::new(5000.0, 5.0), &wheel_event()).0, "不在里面");
}

pub(super) fn opacity(s: &Stage, row: usize) -> f32 {
    let l = s.e.layer.borrow();
    l.opacity(&l.nodes[s.e.slot_of(row) as usize])
}
