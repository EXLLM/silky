//! 随机的界面树：随机数、样式与文字的抽取、树的生成与视图。

use crate::*;

use crate::layout_types::*;
use crate::solve::Layout;
use crate::style::*;
use crate::ui::Ui;

/// xorshift
pub struct Rng(pub(super) u64);

impl Rng {
    pub(super) fn seeded(n: u64) -> Self {
        let mut r = Rng(n.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..4 {
            r.next(10);
        }
        r
    }
    pub(super) fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % n.max(1) as u64) as usize
    }
}

pub(super) static T1: Type = ty(13.0, Ink(1)).line(18.0);
pub(super) static T2: Type = ty(12.0, Ink(2)).line(16.0).semibold().single();

pub(super) struct T {
    pub(super) key: u64,
    pub(super) flat: Skin,
    pub(super) text: Option<(String, &'static Type)>,
    pub(super) num: [f32; 2],
    pub(super) kids: Vec<T>,
}

pub(super) fn skin(l: Layout, paint: Paint, clip: bool) -> Skin {
    Skin { l, paint, clip, ..block() }
}

pub(super) fn len(r: &mut Rng) -> Extent {
    match r.next(5) {
        0 | 1 => Extent::Auto,
        2 => Extent::Ratio([0.0, 0.25, 0.5, 1.0][r.next(4)]),
        _ => Px(r.next(120) as f32 * 0.75).into(),
    }
}

pub(super) fn def(r: &mut Rng) -> f32 {
    match r.next(4) {
        0 | 1 => 0.0,
        _ => r.next(20) as f32 * 0.5,
    }
}

pub(super) fn style(r: &mut Rng) -> Layout {
    let mut s = Layout {
        display: match r.next(11) {
            0..=2 => Display::Block,
            _ => Display::Flex,
        },
        ..Layout::BASE
    };
    if r.next(8) == 0 {
        s.position = Position::Absolute;
        for e in [&mut s.inset.left, &mut s.inset.top, &mut s.inset.right, &mut s.inset.bottom] {
            *e = len(r);
        }
    } else if r.next(10) == 0 {
        s.inset.left = Px(r.next(9) as f32 - 4.0).into();
        s.inset.top = Px(r.next(9) as f32 * 0.3).into();
    }
    s.size = Size::new(len(r), len(r));
    if r.next(4) == 0 {
        s.min_size = Size::new(len(r), len(r));
    }
    if r.next(4) == 0 {
        s.max_size = Size::new(len(r), len(r));
    }
    if r.next(20) == 0 {
        s.aspect_ratio = Some(1.5);
    }
    if r.next(3) == 0 {
        s.margin = Insets { top: len(r), right: len(r), bottom: len(r), left: len(r) };
    }
    if r.next(3) == 0 {
        s.padding = Insets { top: def(r), right: def(r), bottom: def(r), left: def(r) };
    }
    s.gap = Size::new(def(r), def(r));
    s.direction = [FlexDirection::Row, FlexDirection::Column, FlexDirection::RowReverse, FlexDirection::ColumnReverse][if r.next(5) == 0 { 2 + r.next(2) } else { r.next(2) }];
    s.wrap = if r.next(5) == 0 { FlexWrap::Wrap } else { FlexWrap::NoWrap };
    let al = [AlignItems::Start, AlignItems::End, AlignItems::Center, AlignItems::Stretch];
    let ju = [JustifyContent::Start, JustifyContent::End, JustifyContent::Center, JustifyContent::SpaceBetween];
    if r.next(2) == 0 {
        s.align_items = Some(al[r.next(4)]);
    }
    if r.next(2) == 0 {
        s.justify = Some(ju[r.next(4)]);
    }
    s.grow = [0.0, 0.0, 1.0, 2.0, 0.4][r.next(5)];
    s.shrink = [1.0, 1.0, 0.0, 2.0][r.next(4)];
    if r.next(4) == 0 {
        s.basis = len(r);
    }
    s.whole_height = r.next(12) == 0;
    if r.next(5) == 0 {
        s.overflow = Point::new(Overflow::Hidden, Overflow::Hidden);
    }
    s
}

pub(super) static SHADOW: [Shadow; 1] = [Shadow { ink: Ink(3), dx: 0.0, dy: 1.0, blur: 2.0, spread: 0.0, outer: false }];

pub(super) fn paint(r: &mut Rng) -> Paint {
    Paint {
        fill: Ink(r.next(4) as u16),
        fill2: Ink(if r.next(6) == 0 { 2 } else { 0 }),
        stroke: Ink(r.next(3) as u16),
        border: [r.next(2) as f32; 4],
        radius: r.next(3) as f32,
        shadows: if r.next(3) == 0 { &SHADOW } else { &[] },
        ..Paint::NONE
    }
}

pub(super) fn words(r: &mut Rng) -> String {
    const W: [&str; 12] = ["silky", "flat", "table", "a", "layout", "of", "rows", "motion", "springs", "text", "the", "engine"];
    let mut s = (0..1 + r.next(14)).map(|_| W[r.next(12)]).collect::<Vec<_>>().join(" ");
    if r.next(5) == 0 {
        s.push_str(" 中文混排");
    }
    s
}

pub(super) fn tree(r: &mut Rng, depth: usize, next: &mut u64) -> T {
    *next += 1;
    let key = *next;
    let text = (depth > 0 && r.next(4) == 0).then(|| (words(r), if r.next(3) == 0 { &T2 } else { &T1 }));
    let kids = if text.is_some() || depth >= 5 { 0 } else if depth == 0 { 2 + r.next(4) } else { r.next(5) };
    let mut style = style(r);
    if depth == 0 {
        style.display = Display::Flex;
        style.position = Position::Relative;
    }
    let flat = skin(style, paint(r), r.next(8) == 0);
    let mut t = T { key, flat, text, num: [0.0; 2], kids: Vec::new() };
    for _ in 0..kids {
        t.kids.push(tree(r, depth + 1, next));
    }
    t
}

pub(super) fn view(t: &T, ui: &mut Ui<()>) {
    let st = ui.styled(t.flat);
    match &t.text {
        Some((s, ty)) => ui.text_key(st, ty, s, t.key),
        None => ui.node(st, t.key, |ui| {
            ui.shift(t.num[0], t.num[1]);
            for k in &t.kids {
                view(k, ui);
            }
        }),
    }
}

pub(super) fn pick<'a>(t: &'a mut T, n: &mut usize) -> Option<&'a mut T> {
    if *n == 0 {
        return Some(t);
    }
    *n -= 1;
    t.kids.iter_mut().find_map(|k| pick(k, n))
}

pub(super) fn count(t: &T) -> usize {
    1 + t.kids.iter().map(count).sum::<usize>()
}
