//! 增量求解：随机改动后与全新重建逐位比，以及只重算改过的部分。

use crate::*;

use crate::layout_types::*;
use crate::engine::Engine;
use crate::frame::flag;
use crate::style::*;
use crate::ui::{Rest, Ui};

use super::*;

/// 增量 == 全新重建（排版、节点表、裁切、图元逐位）。规模由 SILKY_FUZZ 乘大
#[test]
fn incremental_equals_fresh() {
    let many = std::env::var("SILKY_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(1usize);
    let ts = typesetter();
    let (mut inc, mut full, mut checks) = (0u64, 0u64, 0);
    for n in 0..60 * many {
        let mut r = Rng::seeded(n as u64 + 77);
        let mut next = 0;
        let mut root = tree(&mut r, 0, &mut next);
        let mut s = Stage::new(ts.clone(), 1.5, [500.0, 400.0]);
        s.show(0.0, true, |ui| view(&root, ui));
        for step in 0..40 {
            let total = count(&root);
            for _ in 0..1 + r.next(3) {
                let mut k = r.next(total);
                let kind = r.next(9);
                let fresh = (kind == 4).then(|| tree(&mut r, 3, &mut next));
                let at_root = k == 0;
                let Some(t) = pick(&mut root, &mut k) else { continue };
                match kind {
                    0 => {
                        t.flat.l = style(&mut r);
                        if at_root {
                            t.flat.l.display = Display::Flex;
                            t.flat.l.position = Position::Relative;
                        }
                    }
                    1 | 2 => {
                        if let Some(x) = &mut t.text {
                            x.0 = words(&mut r);
                        }
                    }
                    3 => t.flat.paint = paint(&mut r),
                    4 if t.text.is_none() => {
                        let i = r.next(t.kids.len() + 1);
                        t.kids.insert(i, fresh.expect("造了"));
                    }
                    5 if !t.kids.is_empty() => {
                        let i = r.next(t.kids.len());
                        t.kids.remove(i);
                    }
                    6 if t.kids.len() > 1 => {
                        let (i, j) = (r.next(t.kids.len()), r.next(t.kids.len()));
                        t.kids.swap(i, j);
                    }
                    7 => t.num = [r.next(9) as f32, r.next(9) as f32 * 0.5],
                    8 if r.next(6) == 0 => s.vp = [300.0 + r.next(400) as f32, 400.0],
                    _ => {}
                }
            }
            let c0 = s.e.computed;
            let now = f64::from(step) * 0.1;
            s.show(now, true, |ui| view(&root, ui));
            inc += s.e.computed - c0;
            let mut f = Stage::new(ts.clone(), 1.5, s.vp);
            f.g = std::mem::take(&mut s.g);
            f.show(now, true, |ui| view(&root, ui));
            s.g = std::mem::take(&mut f.g);
            full += f.e.computed;
            checks += 1;
            if let Some(why) = differ(&s.e, &f.e) {
                panic!("第 {n} 棵第 {step} 步：{why}");
            }
        }
    }
    println!("{checks} 次对照都一样，增量求解 {inc}，重来 {full}（{:.1}%）", inc as f64 / full as f64 * 100.0);
}

pub(super) static LIT: Paint = Paint { fill: Ink(2), ..Paint::NONE };
pub(super) static DIM: Paint = Paint { fill: Ink(1), opacity: 0.6, ..Paint::NONE };
pub(super) static GREY: Skin = block().abs(0.0, 0.0).fill(Ink(2));
pub(super) static NOTE: Skin = block();
pub(super) static NOTE_TY: Type = ty(11.0, Ink(1));

pub(super) fn moves(r: &mut Rng) -> Moves {
    let some = |r: &mut Rng, n: usize, v: f32| if r.next(n) == 0 { v } else { 0.0 };
    Moves {
        look: some(r, 4, 0.28),
        hover: [None, None, Some(&LIT), Some(&DIM)][r.next(4)],
        press: [None, None, None, Some(&DIM)][r.next(4)],
        shift: some(r, 3, 0.3),
        glide: some(r, 3, 0.4),
        grow: some(r, 5, 0.35),
        enter: some(r, 3, 0.3),
        exit: some(r, 3, 0.3),
        arrive: r.next(6) == 0,
        by_size: r.next(8) == 0,
        unfold: r.next(8) == 0,
        spring: some(r, 2, 14.0),
        down_only: r.next(3) == 0,
        clear: r.next(4) == 0,
        blur: some(r, 4, 3.0),
        ..Moves::NONE
    }
}

pub(super) fn lively(r: &mut Rng, t: &mut T) {
    t.flat.moves = moves(r);
    t.flat.scroll = r.next(7) == 0 && !t.kids.is_empty();
    t.flat.clip |= t.flat.scroll;
    t.flat.fade = if t.flat.scroll && r.next(2) == 0 { 24.0 } else { 0.0 };
    t.flat.paint.opacity = if r.next(6) == 0 { 0.5 } else { 1.0 };
    t.kids.iter_mut().for_each(|k| lively(r, k));
}

pub(super) fn lively_view(t: &T, cell: bool, ui: &mut Ui<()>) {
    let st = ui.styled(t.flat);
    match &t.text {
        Some((s, ty)) => ui.text_key(st, ty, s, t.key),
        None => ui.node(st, t.key, |ui| {
            ui.shift(t.num[0], t.num[1]);
            if t.num[1] > 3.0 {
                ui.opacity(0.4);
            }
            if t.key.is_multiple_of(4) {
                ui.come(0.0, t.num[0], 0.4, 0.05);
            }
            ui.on_press(|(), _| {});
            let bar = t.key.is_multiple_of(3) && !t.kids.is_empty();
            if bar && t.key.is_multiple_of(5) {
                // 等高的行：灰条会滑、亮条只听应用的，都跟着所在的行走
                let rest = Rest { at: Some(t.num[0] as usize % 4), pitch: 18.0, tall: 15.0, kicks: t.num[1] as u8, still: true, ..Rest::default() };
                ui.mark(&GREY, Rest { slides: true, ..rest });
                ui.bar(&GREY, Rest { driven: true, ..rest });
            } else if bar {
                ui.bar(&GREY, t.key.is_multiple_of(2).then_some(0));
            }
            if cell {
                ui.cell(4.0);
                ui.text_tint(&NOTE, &NOTE_TY, "字", Ink(2));
            }
            t.kids.iter().for_each(|k| lively_view(k, bar, ui));
        }),
    }
}

/// 只算动过的 == 全部重算：入场、退场、滑动、伸缩、滚动、悬停途中的每一帧，逐位。规模由 SILKY_FUZZ 乘大
#[test]
fn only_what_moved_is_recomputed() {
    let many = std::env::var("SILKY_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(1usize);
    let ts = typesetter();
    let (mut frames, mut moving) = (0, 0);
    for n in 0..80 * many {
        let mut r = Rng::seeded(n as u64 + 4000);
        let mut next = 0;
        let mut root = tree(&mut r, 0, &mut next);
        lively(&mut r, &mut root);
        let mut s = Stage::new(ts.clone(), 1.5, [500.0, 400.0]);
        let mut now = 0.0;
        s.show(now, true, |ui| lively_view(&root, false, ui));
        for step in 0..80 {
            now += [0.0, 0.016, 0.016, 0.05, 0.3][r.next(5)];
            let at = Point::new(r.next(750) as f32, r.next(600) as f32);
            match r.next(8) {
                0..=2 => {
                    let mut k = r.next(count(&root));
                    let kind = r.next(8);
                    let mut fresh = tree(&mut r, 3, &mut next);
                    lively(&mut r, &mut fresh);
                    let Some(t) = pick(&mut root, &mut k) else { continue };
                    match kind {
                        0 if step > 0 => {
                            t.flat.moves = moves(&mut r);
                        }
                        1 => t.flat.paint = paint(&mut r),
                        2 | 3 => t.num = [r.next(9) as f32, r.next(9) as f32 * 0.5],
                        4 if t.text.is_none() => {
                            let i = r.next(t.kids.len() + 1);
                            t.kids.insert(i, fresh);
                        }
                        5 if !t.kids.is_empty() => {
                            let i = r.next(t.kids.len());
                            t.kids.remove(i);
                        }
                        6 if t.kids.len() > 1 => {
                            let (i, j) = (r.next(t.kids.len()), r.next(t.kids.len()));
                            t.kids.swap(i, j);
                        }
                        7 => t.flat.clip = !t.flat.clip,
                        _ => t.flat.paint.opacity = [1.0, 0.7][r.next(2)],
                    }
                    let instant = r.next(5) == 0;
                    s.show(now, instant, |ui| lively_view(&root, false, ui));
                }
                3 => drop(s.e.hover(Some(at), now)),
                4 => drop(s.e.press(at, now)),
                5 => drop(s.e.release_at(Some(at), now)),
                6 => {
                    let id = s.e.rows()[r.next(s.e.rows().len())].id;
                    s.e.scroll_by(id, r.next(80) as f32 - 30.0);
                }
                _ if r.next(30) == 0 => s.e.restart(),
                _ => {}
            }
            moving += usize::from(s.step(now));
            frames += 1;
            // 隔几帧才对一次：漏算的会留到后面，全部重算一遍就补上了
            if r.next(4) != 0 {
                continue;
            }
            // 各行此刻在哪、多透明、裁在哪、染成什么；占没占一组不论
            let seen = |e: &Engine<()>| {
                let l = e.layer.borrow();
                let one = |i: usize| {
                    let n = &l.nodes[e.slot_of(i) as usize];
                    (n.rect, l.shift(n), l.opacity(n), l.clips[n.clip as usize], l.clips[n.ink as usize])
                };
                ((0..e.rows().len()).map(one).collect::<Vec<_>>(), l.paints.clone())
            };
            let part = seen(&s.e);
            s.e.recompute();
            let whole = seen(&s.e);
            for (i, (a, b)) in part.0.iter().zip(&whole.0).enumerate() {
                // 亮条停在另一组的按钮上时，位置、不透明度是两组相减、相除得来的，带着零头
                let mut a = *a;
                let near = |x: &[f32], y: &[f32], eps: f32| x.iter().zip(y).all(|(x, y)| (x - y).abs() < eps);
                if s.e.rows()[i].is(flag::BAR) && near(&a.0, &b.0, 2e-3) && near(&a.1, &b.1, 2e-3) && near(&[a.2], &[b.2], 1e-5) {
                    (a.0, a.1, a.2) = (b.0, b.1, b.2);
                }
                // 染色的深浅按亮条离得多远算
                if near(&a.4.rect, &b.4.rect, 1e-5) && near(&a.4.edge, &b.4.edge, 1e-5) {
                    a.4 = b.4;
                }
                assert_eq!(a, *b, "第 {n} 棵第 {step} 步第 {i} 行");
            }
            assert!(part.1 == whole.1, "第 {n} 棵第 {step} 步：外观");
        }
    }
    println!("{frames} 帧都一样，{moving} 帧在动");
}
