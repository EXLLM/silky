//! 动画、退场、读排版的规矩：移动、淡出、新行入场、折叠、换字、重复键。

use std::cell::RefCell;
use std::rc::Rc;

use crate::*;

use crate::style::*;
use crate::ui::Ui;

use super::*;

pub(super) static ROOT: Skin = col().gap(8.0).w(300.0);
pub(super) static LINE: Skin = row().h(20.0).fill(Ink(1)).glide(0.4);
pub(super) static GONE: Skin = row().h(20.0).fill(Ink(1)).exit(0.3);
pub(super) static FRESH: Skin = row().h(20.0).fill(Ink(1)).appear();
pub(super) static FADED: Skin = row().h(20.0).fill(Ink(1)).ease(0.28);
pub(super) static FADED_ON: Skin = row().h(20.0).fill(Ink(3)).ease(0.28);
pub(super) static KNOB: Skin = row().size(16.0, 16.0).fill(Ink(2)).slide(0.3, Curve::EASE_IN_OUT);
pub(super) static FOLD: Skin = block().smooth();

pub(super) fn stage() -> Stage {
    Stage::new(typesetter(), 1.0, [400.0, 300.0])
}

pub(super) fn id(s: &Stage, f: impl Fn(&crate::Row) -> bool) -> u64 {
    s.e.rows().iter().find(|r| f(r)).expect("有这一行").id
}

pub(super) fn y(s: &Stage, id: u64) -> f32 {
    s.e.seen(id).expect("在")[1]
}

#[test]
fn ellipsis_keeps_original_paragraph_inks() {
    use crate::frame::Span;
    use crate::text::TextEngine;
    static A: Type = ty(14., Ink(1)).ellipsis();
    static B: Type = ty(14., Ink(2)).bold();
    static C: Type = ty(14., Ink(3));
    let mut te = TextEngine::new(typesetter());
    let text = "aaaaaaaaaaaaaaaaaa\nbbbbbbbbbbbbbbbbbb\nc";
    let spans = [Span { len: 19, ty: &A }, Span { len: 19, ty: &B }, Span { len: 1, ty: &C }];
    let shaped = te.shape(1, text, &A, &spans);
    let laid = shaped.laid(Some(42.), &te);
    assert_eq!(laid.lines.len(), 3);
    assert!(laid.lines[..2].iter().all(|l| l.text.ends_with('…')));
    let mut colors = Vec::new();
    laid.glyphs((&A).into(), &shaped.inks, 42., |g| colors.push(g.ink));
    colors.dedup();
    assert_eq!(colors, [Ink(1), Ink(2), Ink(3)]);
}

#[test]
fn multiple_resized_text_rows_match_fresh_paint() {
    static LABEL: Skin = block().h(20.);
    static T: Type = ty(13., Ink(1)).single();
    let mut s = stage();
    for (k, words) in [["a", "unchanged", "b"], ["longer", "unchanged", "long"], ["x", "unchanged", "yy"]].iter().enumerate() {
        let view = |ui: &mut Ui<()>| ui.node(&ROOT, 0, |ui| {
            for w in words { ui.text(&LABEL, &T, w); }
        });
        s.show(k as f64, true, view);
        let mut reference = stage();
        reference.g.seen.clone_from(&s.g.seen);
        reference.show(k as f64, true, view);
        for i in 0..4 {
            assert_eq!(s.e.span(i), reference.e.span(i));
        }
        assert_eq!(s.e.layer.borrow().insts, reference.e.layer.borrow().insts);
    }
}

#[test]
fn relative_inset_moves_only_the_target() {
    let mut s = stage();
    s.show(0.0, true, |ui| {
        let mut shifted = LINE;
        shifted.l.inset.left = Px(17.0).into();
        shifted.l.inset.top = Px(9.0).into();
        let shifted = ui.styled(shifted);
        ui.node(&ROOT, 0, |ui| {
            ui.leaf(shifted, 1);
            ui.leaf(&LINE, 2);
        });
    });
    let first = s.e.seen(s.e.rows()[1].id).unwrap();
    assert_eq!(&first[..2], &[17.0, 9.0]);
    assert_eq!(y(&s, s.e.rows()[2].id), 28.0);
}

#[test]
fn moved_rows_glide_from_where_they_were() {
    let mut s = stage();
    let list = |on: bool| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                if on {
                    ui.leaf(&LINE, 1);
                }
                ui.leaf(&LINE, 2);
            });
        }
    };
    s.show(0.0, false, list(false));
    let b = s.e.rows()[1].id;
    assert_eq!(y(&s, b), 0.0);
    s.show(1.0, false, list(true));
    assert!(y(&s, b).abs() < 0.01, "排版一下子挪了 28，看上去还在原处");
    assert!(s.step(1.1));
    let mid = y(&s, b);
    assert!(mid > 1.0 && mid < 28.0);
    // 途中又挪回去：位置接得上
    s.show(1.1, false, list(false));
    assert!((y(&s, b) - mid).abs() < 0.01);
    let mut t = 1.1;
    while s.step(t) {
        t += 0.016;
    }
    assert_eq!(y(&s, b), 0.0);
    // 直接到位的改动不起动画
    s.show(5.0, true, list(true));
    assert_eq!(y(&s, b), 28.0);
}

#[test]
fn bars_keep_sliding_when_their_material_changes() {
    static SOLID: Skin = cover().fill(Ink(1));
    static GLASS: Skin = cover();
    let mut s = stage();
    let view = |glass: bool, at| move |ui: &mut Ui<()>| {
        ui.node(&ROOT, 0, |ui| {
            let skin = if glass { &GLASS } else { &SOLID };
            let paint = glass.then_some(|_: &Drawn, _: &mut Pane| {});
            ui.mark_with(skin, Rest { at: Some(at), slides: true, ..Rest::default() }, paint);
            ui.bar_with(skin, Rest { at: Some(at), driven: true, ..Rest::default() }, paint);
            for i in 0..2 {
                ui.node(&LINE, i, |ui| ui.cell(4.0));
            }
        });
    };
    let top = |s: &Stage| [1, 2].map(|i| s.e.drawn(i).0.bounds.top().0);
    s.show(0.0, false, view(false, 0));
    assert_eq!(top(&s), [0.0; 2]);
    s.show(1.0, false, view(true, 1));
    assert_eq!(top(&s), [0.0; 2]);
    s.step(1.08);
    let midway = top(&s);
    assert!(midway.iter().all(|&y| y > 0.0 && y < 28.0), "{midway:?}");
    s.show(1.08, false, view(false, 1));
    assert_eq!(top(&s), midway);
    s.step(2.0);
    assert_eq!(top(&s), [28.0; 2]);
}

/// 外面整块往下挪（抽屉里拉“新建对话”时列表让位）：各按钮静止的位置跟着画它的框一起挪，按它数第几行不错位
#[test]
fn seats_rest_where_the_drawing_row_is_now() {
    static COVER: Skin = cover();
    let mut s = stage();
    let view = |dy: f32| move |ui: &mut Ui<()>| {
        ui.node(&ROOT, 0, |ui| {
            ui.shift(0.0, dy);
            ui.draw_seats(&COVER, 0, |_, _, _| {});
            for i in 0..3 {
                ui.node(&LINE, i + 1, |ui| ui.cell(4.0));
            }
        });
    };
    for dy in [0.0, 40.0] {
        s.show(0.0, true, view(dy));
        let top = s.e.drawn(1).0.bounds.top().0;
        assert_eq!(top, dy);
        let rows: Vec<f32> = s.e.seats(1).iter().map(|c| c.rest.top().0 - top).collect();
        assert_eq!(rows, [0.0, 28.0, 56.0], "挪了 {dy}");
        assert!(s.e.seats(1).iter().all(|c| c.at == c.rest));
    }
}

#[test]
fn drawn_bar_bounces_only_when_requested() {
    static GLASS: Skin = cover();
    for bounce in [false, true] {
        let mut s = stage();
        let view = |at, kicks| move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                for i in 0..2 {
                    ui.draw(&GLASS, i, |_, _| {});
                }
                let rest = Rest { at: Some(at), pitch: 28.0, tall: 20.0, driven: true, still: true, kicks, bounce, ..Rest::default() };
                ui.bar_drawn(&GLASS, rest, |_, _| {});
                for i in 0..2 {
                    ui.node(&LINE, i, |ui| ui.cell(4.0));
                }
            });
        };
        let width = |s: &Stage| s.e.drawn(3).0.bounds.width.0;
        s.show(0.0, false, view(0, 2));
        assert_eq!(s.e.rows()[3].draw_index(), 2);
        s.step(0.1);
        let full = width(&s);
        assert_eq!(full, 300.0);
        s.show(1.0, false, view(1, 2));
        s.step(1.1);
        assert_eq!(width(&s) < full, bounce);
        s.step(2.0);
        assert_eq!(width(&s), full);
        s.show(2.0, false, view(1, 3));
        s.step(2.1);
        assert!(width(&s) < full, "点选回弹");
    }
}

/// 设备像素比变了（页面缩放）：停着的亮条还盖着它那一格。条存的是设备像素，光标不在栏里、停在两格之间的空隙里时条留在原处（不重新瞄），
/// 不跟着换的话就停在原来那么多设备像素上，比例不对。等高的行（pitch）的条不贴着按钮画，最容易露出来
#[test]
fn resting_bar_follows_a_scale_change() {
    static GLASS: Skin = cover();
    for (pitch, gap) in [(0.0, false), (0.0, true), (28.0, false), (28.0, true)] {
        let mut s = stage();
        let view = move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                ui.bar_drawn(&GLASS, Rest { at: Some(1), pitch, tall: 20.0, ..Rest::default() }, |_, _| {});
                for i in 0..2 {
                    ui.node(&LINE, i, |ui| ui.cell(4.0));
                }
            });
        };
        // 光标在两格之间的空隙里（逻辑 y = 24），或者不在这一块里
        let cursor = |scale: f32| gap.then(|| Point::new(100.0 * scale, 24.0 * scale));
        let bounds = |s: &Stage| s.e.drawn(1).0.bounds;
        s.show(0.0, false, view);
        s.e.hover(cursor(1.0), 1.0);
        s.step(2.0);
        let rest = bounds(&s);
        assert_eq!((rest.top().0, rest.width.0, rest.height.0), (28.0, 300.0, 20.0), "{pitch} {gap}");
        for (k, scale) in [1.5f32, 1.25, 0.8].into_iter().enumerate() {
            let t = 3.0 + k as f64;
            s.e.set_scale(scale, false);
            s.e.hover(cursor(scale), t);
            s.show(t, false, view);
            s.step(t + 0.5);
            let b = bounds(&s);
            let near = |a: f32, b: f32| (a - b).abs() < 0.5 / scale;
            assert!(near(b.top().0, 28.0) && near(b.width.0, 300.0) && near(b.height.0, 20.0), "{pitch} {gap} {scale}: {b:?}");
        }
    }
}

/// 滑块物理（Rest::hits）的亮条：滑到中间那一格和不开物理一模一样（不冲过头），只有最边上那一格撞上那头、折回来
#[test]
fn hitting_bar_bounces_only_at_the_edge() {
    static STRIP: Skin = row().w(300.0);
    static CELL: Skin = row().size(100.0, 20.0);
    static SOLID: Skin = cover().fill(Ink(1));
    let run = |hits: bool, to: usize| {
        let mut s = stage();
        let view = move |at| move |ui: &mut Ui<()>| {
            ui.node(&STRIP, 0, |ui| {
                ui.bar_with(&SOLID, Rest { at: Some(at), driven: true, hits, ..Rest::default() }, None::<fn(&Drawn, &mut Pane)>);
                for i in 0..3 {
                    ui.node(&CELL, i, |ui| ui.cell(4.0));
                }
            });
        };
        s.show(0.0, false, view(0));
        s.step(0.5);
        s.show(1.0, false, view(to));
        (1..120).map(|k| {
            s.step(1.0 + k as f64 * 0.01);
            let b = s.e.drawn(1).0.bounds;
            (b.left().0, b.width.0)
        }).collect::<Vec<_>>()
    };
    let plain = run(false, 1);
    assert_eq!(run(true, 1), plain, "中间那一格照不开物理走");
    assert!(plain.iter().all(|&(x, _)| x <= 100.0 + 1e-3), "{plain:?}");
    let edge = run(true, 2);
    assert!(edge.iter().all(|&(x, w)| x + w <= 300.0 + 1e-3), "不越过右头");
    let hit = edge.iter().position(|&(x, _)| x >= 199.0).expect("撞上那头");
    assert!(edge[hit..].iter().any(|&(x, _)| x < 198.0), "撞完折回来");
    assert_eq!(edge.last(), Some(&(200.0, 100.0)));
}

/// 亮条露出来的那一块（裁掉的不算）：左、上、宽、高，与显现的程度（含藏着的）
fn shown(s: &Stage, i: usize) -> (f32, f32, f32, f32, f32) {
    let (d, o, cut) = s.e.drawn(i);
    let b = d.bounds;
    let (mut l, mut t, mut r, mut u) = (b.left().0, b.top().0, b.right().0, b.bottom().0);
    if let Some(c) = cut {
        (l, t, r, u) = (l.max(c.bounds.left().0), t.max(c.bounds.top().0), r.min(c.bounds.right().0), u.min(c.bounds.bottom().0));
    }
    (l, t, (r - l).max(0.0), (u - t).max(0.0), d.alpha * o)
}

/// 交接（Rest::link）：光标从一个框的按钮移到另一个框的，新框的条从旧框的条此刻的地方滑过来，不在新的地方重新亮起；
/// 旧框的条跟着同一条弹簧走，两条屏幕上叠在一起、各画一段：上面那条画到下面的框顶为止（连着空隙），下面那条从框顶起，连起来是一条飞过空隙；停稳后旧的收起。不写 link 的照旧在新的地方亮起
#[test]
fn linked_bars_hand_over_across_panels() {
    static PAGE: Skin = col().gap(40.0).w(300.0);
    // 平滑伸缩的框各自占一个裁切区（设置里的卡片）：照样交接
    static PANEL: Skin = col().gap(8.0).w(300.0).smooth();
    static GLASS: Skin = cover();
    for link in [true, false] {
        let mut s = stage();
        let view = move |ui: &mut Ui<()>| {
            ui.node(&PAGE, 0, |ui| {
                for p in 0..2 {
                    ui.node(&PANEL, 1 + p, |ui| {
                        ui.bar_drawn(&GLASS, Rest { link, ..Rest::default() }, |_, _| {});
                        for i in 0..2 {
                            ui.node(&LINE, i, |ui| ui.cell(4.0));
                        }
                    });
                }
            });
        };
        // 第一个框在 0..48，第二个在 88..136；两条亮条是第 2、6 行
        let bar = |s: &Stage, i: usize| {
            let (d, _, cut) = s.e.drawn(i);
            (d.bounds.top().0, d.alpha, cut.map(|c| (c.bounds.top().0, c.bounds.bottom().0)))
        };
        s.show(0.0, false, view);
        s.e.hover(Some(Point::new(100.0, 10.0)), 0.0);
        s.step(1.0);
        assert_eq!(bar(&s, 2).0, 0.0);
        // 先在两个框之间的空隙里停一下（光标划过去要时间）：旧的条还亮着
        s.e.hover(Some(Point::new(100.0, 68.0)), 1.0);
        s.step(1.0);
        s.step(1.25);
        if link {
            assert!(bar(&s, 2).1 > 0.99, "在空隙里还亮着：{:?}", bar(&s, 2));
        }
        s.e.hover(Some(Point::new(100.0, 120.0)), 1.25);
        s.step(1.25);
        let (top, alpha, _) = bar(&s, 6);
        if !link {
            assert_eq!(top, 116.0, "不交接的在新的地方亮起");
            continue;
        }
        assert!(top.abs() < 0.5 && alpha > 0.9, "从旧的地方接着走：{top} {alpha}");
        s.step(1.33);
        let (a, b) = (bar(&s, 2), bar(&s, 6));
        assert!(a.0 > 1.0 && a.0 < 116.0 && (a.0 - b.0).abs() < 0.01, "途中两条叠在一起：{a:?} {b:?}");
        assert!(a.1 > 0.9 && b.1 > 0.9, "途中都亮着：{a:?} {b:?}");
        let (ca, cb) = (a.2.unwrap(), b.2.unwrap());
        assert!(ca.0 <= 0.0 && ca.1 == 88.0 && cb.0 == 88.0 && cb.1 >= 136.0, "上面的画到下面的框顶，下面的从框顶起：{ca:?} {cb:?}");
        s.step(3.0);
        let (a, b) = (bar(&s, 2), bar(&s, 6));
        assert_eq!((b.0, b.1, b.2), (116.0, 1.0, None), "停稳了不再裁");
        assert_eq!(a.1, 0.0, "旧的收起");
        // 离开整页：亮一会儿（LINK_HOLD）再淡出
        s.e.hover(None, 3.0);
        s.step(3.0);
        s.step(4.0);
        assert_eq!(bar(&s, 6).1, 0.0, "离开窗口就淡掉");
        s.e.hover(Some(Point::new(100.0, 120.0)), 5.0);
        s.step(5.0);
        s.e.hover(Some(Point::new(390.0, 290.0)), 6.0);
        s.step(6.2);
        assert!(bar(&s, 6).1 > 0.99, "光标在附近：先亮着");
        s.step(6.5);
        s.step(7.0);
        assert_eq!(bar(&s, 6).1, 0.0, "过了一会儿淡掉");
    }
}

/// 设置首页那样：滚动区域里一个个隔开的大框（框里有边距、框外有小标题），光标从下面一个框里的按钮穿过空隙划到上面一个框里的
#[test]
fn linked_bars_hand_over_between_framed_items() {
    static VIEW: Skin = cover().scrolls().by_size();
    static COLUMN: Skin = col().gap(16.0).w(300.0).pad(12.0);
    static TITLE: Skin = row().h(18.0);
    static ITEM: Skin = block().reveal();
    static FRAME: Skin = block().round(8.0).pad(4.0).border(1.0, Ink(1));
    static ROWS: Skin = col();
    static ROW: Skin = row().h(40.0).fixed().pointer();
    static SOLID: Skin = cover().fill(Ink(2));
    let driver = Rc::new(Fixed::default());
    let mut s = stage();
    let view = |d: Rc<Fixed>| move |ui: &mut Ui<()>| {
        ui.scroller(&VIEW, 0, d.clone(), |ui| {
            ui.node(&COLUMN, 0, |ui| {
                for (b, n) in [(0u64, 1u64), (1, 2)] {
                    ui.leaf(&TITLE, 10 + b);
                    ui.node(&ITEM, 20 + b, |ui| {
                        ui.node(&FRAME, 0, |ui| {
                            ui.node(&ROWS, 1, |ui| {
                                ui.bar_with(&SOLID, Rest { on_click: true, link: true, ..Rest::default() }, None::<fn(&Drawn, &mut Pane)>);
                                for i in 0..n {
                                    ui.node(&ROW, i, |ui| ui.cell(8.0));
                                }
                            });
                        });
                    });
                }
            });
        });
    };
    s.show(0.0, false, view(driver.clone()));
    let bars: Vec<usize> = s.e.rows().iter().enumerate().filter(|(_, r)| r.is(crate::frame::flag::BAR)).map(|(i, _)| i).collect();
    let cells: Vec<f32> = s.e.rows().iter().filter(|r| r.is(crate::frame::flag::CELL)).map(|r| s.e.seen(r.id).unwrap()[1]).collect();
    let seen = |s: &Stage, i: usize| {
        let at = s.e.slot_of(i);
        let n = s.e.layer.borrow().nodes[at as usize];
        (n.rect[1], s.e.layer.borrow().opacity(&n))
    };
    // 下面那个框的第一行，再穿过空隙到上面那个框
    s.e.hover(Some(Point::new(100.0, cells[1] + 20.0)), 0.0);
    s.step(1.0);
    for k in 0..6 {
        let t = 1.0 + k as f64 * 0.03;
        s.e.hover(Some(Point::new(100.0, cells[1] - 10.0 - k as f32 * 10.0)), t);
        s.step(t);
    }
    s.e.hover(Some(Point::new(100.0, cells[0] + 20.0)), 1.2);
    s.step(1.2);
    let (a, b) = (seen(&s, bars[0]), seen(&s, bars[1]));
    assert!((a.0 - b.0).abs() < 0.5 && (a.0 - cells[1]).abs() < 1.0, "接着从下面那一行滑上来：{a:?} {b:?} {cells:?}");
    s.step(3.0);
    let (a, b) = (seen(&s, bars[0]), seen(&s, bars[1]));
    assert!((a.0 - cells[0]).abs() < 0.5 && a.1 > 0.99 && b.1 == 0.0, "停稳：上面的亮着、下面的收起：{a:?} {b:?}");
}

/// 框套框（卡片里的一排芯片）：外框的条滑进里面的框时只有外框那条画（里面那条先藏着，不叠成两层），到了再由里面那条接着画
#[test]
fn linked_bars_nested_draw_once() {
    static OUTER: Skin = col().gap(8.0).w(300.0);
    static INNER: Skin = col().gap(8.0).w(300.0).smooth();
    static GLASS: Skin = cover();
    let mut s = stage();
    let view = |ui: &mut Ui<()>| {
        ui.node(&OUTER, 0, |ui| {
            ui.bar_drawn(&GLASS, Rest { link: true, ..Rest::default() }, |_, _| {});
            ui.node(&LINE, 1, |ui| ui.cell(4.0));
            ui.node(&INNER, 2, |ui| {
                ui.bar_drawn(&GLASS, Rest { link: true, ..Rest::default() }, |_, _| {});
                for i in 0..2 {
                    ui.node(&LINE, i, |ui| ui.cell(4.0));
                }
            });
        });
    };
    // 外框的按钮在 0，里面的框在 28..76、按钮在 28、56；两条亮条是第 1、4 行
    let bar = |s: &Stage, i: usize| {
        let (d, opacity, _) = s.e.drawn(i);
        (d.bounds.top().0, d.alpha * opacity)
    };
    s.show(0.0, false, view);
    s.e.hover(Some(Point::new(100.0, 10.0)), 0.0);
    s.step(1.0);
    s.e.hover(Some(Point::new(100.0, 60.0)), 1.0);
    s.step(1.0);
    s.step(1.08);
    let (a, b) = (bar(&s, 1), bar(&s, 4));
    assert!(a.0 > 1.0 && a.0 < 56.0 && a.1 > 0.9, "外框那条画着滑过去：{a:?}");
    assert_eq!(b.1, 0.0, "里面那条藏着：{b:?}");
    s.step(3.0);
    s.step(3.1);
    assert_eq!((bar(&s, 1).1, bar(&s, 4)), (0.0, (56.0, 1.0)));
}

/// 同一框里：一行行淡出的亮条淡掉之后光标没离开这一框、又碰到另一行，从淡掉的地方滑过去；
/// 划到同一框里另一组的按钮上（“恢复默认”），写了 link 的从这一组的条接着滑过去，这一组的就地收起（不两条叠着画）
#[test]
fn linked_bars_slide_within_a_panel() {
    static PANEL: Skin = col().gap(8.0).w(300.0);
    static NOTE: Skin = row().h(60.0);
    static GLASS: Skin = cover();
    let mut s = stage();
    let view = |ui: &mut Ui<()>| {
        ui.node(&PANEL, 0, |ui| {
            ui.bar_drawn(&GLASS, Rest { link: true, ..Rest::default() }, |_, _| {});
            ui.bar_drawn(&GLASS, Rest { link: true, fades: true, alt: true, ..Rest::default() }, |_, _| {});
            ui.node(&LINE, 1, |ui| ui.cell_alt(4.0));
            ui.leaf(&NOTE, 2);
            ui.node(&LINE, 3, |ui| ui.cell_alt(4.0));
            ui.node(&LINE, 4, |ui| ui.cell(4.0));
        });
    };
    // 行在 0、96（中间隔着 60 高的说明）、124；两条亮条是第 1（按钮）、2（一行行）行
    let bar = |s: &Stage, i: usize| {
        let v = shown(s, i);
        (v.1, v.4)
    };
    s.show(0.0, false, view);
    s.e.hover(Some(Point::new(100.0, 10.0)), 0.0);
    s.step(1.0);
    assert_eq!(bar(&s, 2).0, 0.0);
    // 说明上：亮一会儿（LINK_HOLD）再往下滑出去
    s.e.hover(Some(Point::new(100.0, 55.0)), 1.0);
    s.step(1.2);
    assert_eq!(bar(&s, 2).1, 1.0);
    s.step(1.5);
    s.step(2.0);
    assert_eq!(bar(&s, 2).1, 0.0);
    s.e.hover(Some(Point::new(100.0, 100.0)), 2.0);
    s.step(2.0);
    // 从滑出去的地方（旧那一行的底边）接着滑过去
    assert!((bar(&s, 2).0 - 20.0).abs() < 0.5, "从滑出去的地方滑过去：{:?}", bar(&s, 2));
    s.step(2.08);
    let mid = bar(&s, 2);
    assert!(mid.0 > 21.0 && mid.0 < 96.0 && mid.1 > 0.0, "{mid:?}");
    s.step(3.0);
    assert_eq!(bar(&s, 2), (96.0, 1.0));
    // 划到另一组的按钮上
    s.e.hover(Some(Point::new(100.0, 130.0)), 3.0);
    s.step(3.0);
    let (a, b) = (bar(&s, 1), bar(&s, 2));
    assert!((a.0 - 96.0).abs() < 0.5 && a.1 > 0.9 && b.1 == 0.0, "接着滑、旧的就地收起：{a:?} {b:?}");
    s.step(3.08);
    let mid = bar(&s, 1);
    assert!(mid.0 > 97.0 && mid.0 < 124.0, "{mid:?}");
    s.step(4.0);
    assert_eq!(bar(&s, 1), (124.0, 1.0));
}

/// 同一时刻只亮一条：光标从一个框交接到另一个框、又马上回到原来那个框（原来那条还没收起，不用再接），
/// 另一个框的条不在原处亮着等光标（LINK_HOLD）：收回，或者跟着回来的那条一起走，两条不在两处一起亮
#[test]
fn linked_bars_light_one_at_a_time() {
    static PAGE: Skin = col().gap(40.0).w(300.0);
    static PANEL: Skin = col().gap(8.0).w(300.0).smooth();
    static GLASS: Skin = cover();
    let mut s = stage();
    let view = |ui: &mut Ui<()>| {
        ui.node(&PAGE, 0, |ui| {
            for p in 0..2 {
                ui.node(&PANEL, 1 + p, |ui| {
                    ui.bar_drawn(&GLASS, Rest { link: true, ..Rest::default() }, |_, _| {});
                    for i in 0..2 {
                        ui.node(&LINE, i, |ui| ui.cell(4.0));
                    }
                });
            }
        });
    };
    // 第一个框在 0..48，第二个在 88..136；两条亮条是第 2、6 行
    let bar = |s: &Stage, i: usize| {
        let v = shown(s, i);
        (v.1, v.3, v.4)
    };
    s.show(0.0, false, view);
    s.e.hover(Some(Point::new(100.0, 10.0)), 0.0);
    s.step(1.0);
    // 到空隙里等着，等到第一条开始收回再划到第二个框：第二条接过来
    s.e.hover(Some(Point::new(100.0, 68.0)), 1.0);
    s.step(1.0);
    s.step(1.4);
    s.e.hover(Some(Point::new(100.0, 120.0)), 1.42);
    s.step(1.42);
    // 马上回到第一个框
    s.e.hover(Some(Point::new(100.0, 10.0)), 1.45);
    s.step(1.45);
    s.step(1.7);
    let (a, b) = (bar(&s, 2), bar(&s, 6));
    assert!(b.1 < 2.0 || b.2 == 0.0 || (a.0 - b.0).abs() < 0.5, "第二个框的条已经收了，或跟着第一条叠在一起：{a:?} {b:?}");
    s.step(3.0);
    let (a, b) = (bar(&s, 2), bar(&s, 6));
    assert_eq!((a, b.2), ((0.0, 20.0, 1.0), 0.0), "停稳：只亮第一条");
}

/// 乱划（设置里一排排的芯片那样，几个框）：不管光标怎么走，停稳了的地方不会有两条全亮的条。
/// 跟着别的条走的停稳了也画在领头的那里，不画回自己原来的按钮上（见 resting_on）
#[test]
fn linked_bars_never_rest_two_at_once() {
    static PAGE: Skin = col().gap(30.0).w(300.0);
    static PICKS: Skin = row().wrap().gap(6.0).w(300.0);
    static CHIPS: [Skin; 2] = [row().size(90.0, 28.0).pointer(), row().size(130.0, 28.0).pointer()];
    static GLASS: Skin = cover();
    let view = |ui: &mut Ui<()>| {
        ui.node(&PAGE, 0, |ui| {
            for p in 0..3u64 {
                ui.node(&PICKS, 1 + p, |ui| {
                    ui.bar_drawn(&GLASS, Rest { link: true, ..Rest::default() }, |_, _| {});
                    for i in 0..(2 + p) {
                        ui.node(&CHIPS[(i % 2) as usize], i, |ui| ui.cell(14.0));
                    }
                });
            }
        });
    };
    for k in 0..20u64 {
        let mut s = stage();
        s.show(0.0, false, view);
        let bars: Vec<usize> = s.e.rows().iter().enumerate().filter(|(_, r)| r.is(crate::frame::flag::BAR)).map(|(i, _)| i).collect();
        let mut seed = 7 + k * 7919;
        let mut rand = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f32 / (1u64 << 31) as f32
        };
        let (mut t, mut p, mut run) = (0.0f64, Some(Point::new(40.0, 10.0)), 0);
        for frame in 0..6000 {
            t += 1.0 / 60.0;
            let r = rand();
            if r < 0.15 {
                p = Some(Point::new(rand() * 320.0, rand() * 260.0));
            } else if r < 0.17 {
                p = None;
            } else if r < 0.5 && let Some(q) = p {
                p = Some(Point::new((q.x + (rand() - 0.5) * 40.0).clamp(0.0, 320.0), (q.y + (rand() - 0.5) * 40.0).clamp(0.0, 260.0)));
            }
            s.e.hover(p, t);
            s.step(t);
            let full: Vec<(f32, f32)> = bars.iter().filter_map(|&i| {
                let (l, t, _, h, a) = shown(&s, i);
                (a > 0.99 && h > 25.0).then_some((l, t))
            }).collect();
            let apart = full.iter().any(|a| full.iter().any(|b| (a.0 - b.0).abs() > 1.0 || (a.1 - b.1).abs() > 1.0));
            run = if apart { run + 1 } else { 0 };
            // 新的亮起、旧的收回的头几帧两条都还差不多满高
            assert!(run < 8, "{k} 第 {frame} 帧：两条全亮的条在两处 {full:?}，光标 {p:?}");
        }
    }
}

/// 入场（Rest::link）：没有条可接的像抽屉一样从那一行的顶上往下抽出来，顶边一开始就在那一行的顶上、高从 0 长到整行，
/// 一亮起就是全亮（不淡入）；离开时底边不动、往下滑出去（不淡出）。不写 link、写了 drawer 的（对话管理那样应用指着哪一行的）也一样
#[test]
fn drawer_bar_slides_in_and_out_downward() {
    static PANEL: Skin = col().gap(8.0).w(300.0);
    static GLASS: Skin = cover();
    for (driven, soft) in [(false, false), (true, false), (true, true)] {
        let mut s = stage();
        let view = move |at: Option<usize>| move |ui: &mut Ui<()>| {
            ui.node(&PANEL, 0, |ui| {
                let rest = if driven { Rest { at, driven: true, drawer: true, soft_entry: soft, ..Rest::default() } } else { Rest { link: true, ..Rest::default() } };
                ui.bar_drawn(&GLASS, rest, |_, _| {});
                for i in 0..2 {
                    ui.node(&LINE, i, |ui| ui.cell(4.0));
                }
            });
        };
        let bar = |s: &Stage| {
            let v = shown(s, 1);
            (v.1, v.3, v.4)
        };
        // 抽屉途中条本身不压扁（玻璃的条压扁了会一闪一闪地亮），只是裁掉一截
        let whole = |s: &Stage| s.e.drawn(1).0.bounds.height.0;
        s.show(0.0, false, view(None));
        s.show(0.0, false, view(Some(1)));
        s.e.hover(Some(Point::new(100.0, 38.0)), 0.0);
        s.step(0.0);
        s.step(0.04);
        let (top, h, alpha) = bar(&s);
        assert!(top == 28.0 && h > 0.0 && h < 18.0, "{driven} 从顶上往下抽出来：{top} {h}");
        assert!(if soft { alpha > 0.0 && alpha < 0.5 } else { alpha > 0.99 });
        assert_eq!(whole(&s), 20.0, "{driven} 不压扁");
        assert!((s.e.drawn(1).0.bounds.bottom().0 - 28.0 - h).abs() < 0.5, "{driven} 条的底边贴着露出来的底边");
        s.step(0.08);
        assert!(bar(&s).1 > h, "{driven} 一直往下长：{:?}", bar(&s));
        if soft {
            assert!(bar(&s).2 > alpha);
        }
        s.step(2.0);
        assert_eq!(bar(&s), (28.0, 20.0, 1.0), "{driven}");
        // 离开：底边不动、顶边往下赶上去，一直全亮，滑完了才不亮
        s.show(3.0, false, view(None));
        s.e.hover(None, 3.0);
        s.step(3.0);
        s.step(3.04);
        let (top, h, alpha) = bar(&s);
        assert!(top > 28.5 && (top + h - 48.0).abs() < 0.5 && h > 2.0, "{driven} 往下滑出去：{:?}", bar(&s));
        assert!(if soft { alpha > 0.0 && alpha < 1.0 } else { alpha > 0.99 });
        assert_eq!((whole(&s), s.e.drawn(1).0.bounds.top().0), (20.0, top), "{driven} 不压扁，条的顶边贴着露出来的顶边");
        s.step(3.08);
        assert!(bar(&s).0 > top && (bar(&s).0 + bar(&s).1 - 48.0).abs() < 0.5, "{driven} 一直往下：{:?}", bar(&s));
        if soft {
            assert!(bar(&s).2 < alpha);
        }
        s.step(4.0);
        assert_eq!(bar(&s).2, 0.0, "{driven} 滑完了");
    }
}

#[test]
fn driven_bar_reappears_when_its_target_returns() {
    static SOLID: Skin = cover().fill(Ink(2));
    for drawer in [false, true] {
        for returned_at in [1.2, 2.0] {
            let mut s = stage();
            let view = |at| move |ui: &mut Ui<()>| {
                ui.node(&ROOT, 0, |ui| {
                    ui.bar(&SOLID, Rest { at, driven: true, drawer, ..Rest::default() });
                    for i in 0..2 {
                        ui.node(&LINE, i, |ui| ui.cell(4.0));
                    }
                });
            };
            s.show(0.0, false, view(Some(0)));
            s.step(0.8);
            s.show(1.0, false, view(Some(1)));
            s.step(1.08);
            assert!((0.0..28.0).contains(&shown(&s, 1).1));

            s.show(1.1, false, view(None));
            s.step(returned_at);
            s.show(returned_at, false, view(Some(1)));
            s.step(4.0);
            assert_eq!(shown(&s, 1), (0.0, 28.0, 300.0, 20.0, 1.0), "drawer={drawer}, returned_at={returned_at}");
        }
    }
}

#[test]
fn drawer_bar_uncovers_its_shadow_before_it_settles() {
    static PANEL: Skin = col().gap(8.0).w(300.0);
    static BAR: Skin = cover().fill(Ink(1)).shadows(&[Shadow { ink: Ink(2), dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false }]);
    let mut s = stage();
    s.show(0.0, false, |ui| {
        ui.node(&PANEL, 0, |ui| {
            ui.bar(&BAR, Rest { drawer: true, ..Rest::default() });
            ui.node(&LINE, 0, |ui| ui.cell(4.0));
            ui.node(&LINE, 1, |ui| ui.cell(4.0));
        });
    });
    s.e.hover(Some(Point::new(100.0, 38.0)), 0.0);
    s.step(0.0);
    s.step(0.04);
    assert_eq!(s.e.drawn(1).2.unwrap().bounds.top(), Px(28.0));
    let uncovered = (6..125).any(|frame| {
        s.step(f64::from(frame) * 0.008);
        let (d, _, clip) = s.e.drawn(1);
        clip.is_some_and(|c| d.bounds.top() - c.bounds.top() > Px(10.0) && c.bounds.bottom() - d.bounds.bottom() > Px(12.0))
    });
    assert!(uncovered, "上下两边的投影应在落定前露出");
    s.step(1.0);
    assert!(s.e.drawn(1).2.is_none());

    s.e.hover(None, 1.0);
    s.step(1.0);
    let (d, _, clip) = s.e.drawn(1);
    assert!(clip.unwrap().bounds.bottom() - d.bounds.bottom() > Px(12.0), "收起的第一帧保留原有投影");
    s.step(1.2);
    let (d, _, clip) = s.e.drawn(1);
    assert!(clip.unwrap().bounds.bottom() < d.bounds.bottom(), "收起时投影随亮条一起裁掉");
}

#[test]
fn linked_bar_shadow_follows_the_handoff_and_reverses_without_a_jump() {
    use crate::flat::flat_kind;

    static SHADOWED: Skin = cover().fill(Ink(1)).shadows(&[Shadow { ink: Ink(2), dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: true }]);
    static PLAIN: Skin = cover().fill(Ink(1));
    for nested in [false, true] {
        let mut s = stage();
        let rest = Rest { link: true, soft_entry: true, ..Rest::default() };
        s.show(0.0, false, |ui| {
            ui.node(&ROOT, 0, |ui| {
                ui.bar(&SHADOWED, rest);
                if nested {
                    ui.node(&LINE, 0, |ui| ui.cell(4.0));
                    ui.node(&ROOT, 1, |ui| {
                        ui.bar(&PLAIN, rest);
                        ui.node(&LINE, 0, |ui| ui.cell(4.0));
                    });
                } else {
                    ui.bar(&PLAIN, Rest { alt: true, ..rest });
                    ui.node(&LINE, 0, |ui| ui.cell(4.0));
                    ui.node(&LINE, 1, |ui| ui.cell_alt(4.0));
                }
            });
        });
        let alpha = |s: &Stage, row| {
            let layer = s.e.layer.borrow();
            let slot = s.e.slot_of(row);
            let inst = layer.insts.iter().find(|i| i.node == slot && i.kind() == flat_kind::SHADOW).unwrap();
            layer.paints[inst.paint() as usize].fill[3]
        };
        let hover = |s: &mut Stage, y, now| {
            s.e.hover(Some(Point::new(100.0, y)), now);
            s.step(now);
        };
        let destination = if nested { 4 } else { 2 };
        hover(&mut s, 10.0, 0.0);
        s.step(0.8);
        let full = alpha(&s, 1);
        assert!(full > 0.0);
        hover(&mut s, 38.0, 1.0);
        assert_eq!(alpha(&s, destination), full);
        s.step(1.1);
        assert!((full * 0.8..full).contains(&alpha(&s, destination)), "起步时只淡掉少量阴影");
        s.step(1.18);
        let mid = alpha(&s, destination);
        assert!((mid - full * 0.5).abs() < 1e-5);
        if nested {
            assert_eq!(alpha(&s, 1), mid, "交接时可见的外框画同一份阴影");
        }
        hover(&mut s, 10.0, 1.18);
        assert_eq!(alpha(&s, 1), mid);
        s.step(2.0);
        assert_eq!(alpha(&s, 1), full);
        hover(&mut s, 38.0, 3.0);
        s.step(3.32);
        let tail = alpha(&s, destination);
        assert!(tail > 0.0 && tail < full * 0.03, "收尾时只剩很淡的阴影");
        s.step(3.36);
        assert_eq!(alpha(&s, destination), 0.0);
    }
}

#[test]
fn soft_linked_bar_unfolds_and_keeps_its_current_shape_on_handoff() {
    static PAGE: Skin = col().w(300.0).gap(30.0);
    static PANEL: Skin = col().w_full().pad(20.0).hidden();
    static SHADOWED: Skin = cover().fill(Ink(1)).shadows(&[Shadow { ink: Ink(2), dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false }]);
    for drawn in [false, true] {
        let mut s = stage();
        s.show(0.0, false, |ui| {
            ui.node(&PAGE, 0, |ui| {
                for i in 0..2 {
                    ui.node(&PANEL, i, |ui| {
                        let rest = Rest { link: true, soft_entry: true, ..Rest::default() };
                        ui.bar_with(&SHADOWED, rest, drawn.then_some(|_: &Drawn, _: &mut Pane| {}));
                        ui.node(&LINE, 0, |ui| ui.cell(8.0));
                    });
                }
            });
        });
        let (first, second) = (2, 5);
        let opacity = |s: &Stage, i| {
            let (bar, node_opacity, _) = s.e.drawn(i);
            if drawn { bar.alpha * node_opacity } else { node_opacity }
        };
        let hover = |s: &mut Stage, y: f32, t| {
            s.e.hover(Some(Point::new(100.0, y)), t);
            s.step(t);
        };
        hover(&mut s, 30.0, 0.0);
        assert_eq!(opacity(&s, first), 0.0);
        s.step(0.04);
        let early = s.e.drawn(first).0.bounds;
        assert!(opacity(&s, first) < 0.2);
        s.step(0.08);
        let (bar, _, cut) = s.e.drawn(first);
        let entering = opacity(&s, first);
        assert!((0.3..0.9).contains(&entering));
        assert!(bar.bounds.height > early.height && bar.bounds.height < Px(20.0));
        assert!(bar.bounds.width > early.width && bar.bounds.width < Px(260.0));
        assert!((15.0..20.0).contains(&bar.bounds.top().0));
        let clip = cut.expect("亮条由面板裁切").bounds;
        assert_eq!((clip.top().0, clip.bottom().0), (0.0, 60.0));

        hover(&mut s, 120.0, 0.08);
        // 交给下一条时仍沿用原来的亮度，之后一起走到终点。
        assert!((opacity(&s, second) - entering).abs() < 0.01);
        let transferred = s.e.drawn(second).0.bounds;
        assert!((transferred.top() - bar.bounds.top()).abs() < Px(0.01));
        assert_eq!(transferred.size(), bar.bounds.size());
        s.step(1.0);
        assert_eq!(opacity(&s, second), 1.0);
        assert_eq!(s.e.drawn(second).0.bounds.height, Px(20.0));
        s.e.hover(None, 1.0);
        s.step(1.0);
        s.step(1.04);
        let fading = opacity(&s, second);
        let fading_bounds = s.e.drawn(second).0.bounds;
        assert!((0.0..1.0).contains(&fading));
        hover(&mut s, 120.0, 1.04);
        assert!((opacity(&s, second) - fading).abs() < 0.01);
        assert_eq!(s.e.drawn(second).0.bounds, fading_bounds);
    }
}

#[test]
fn removed_rows_fade_out_and_can_come_back() {
    let mut s = stage();
    let list = |on: bool| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                ui.leaf(&LINE, 1);
                if on {
                    ui.node(&GONE, 2, |ui| ui.text(&FOLD, &T1, "hello"));
                }
            });
        }
    };
    s.show(0.0, false, list(true));
    let slot = s.e.slot_of(2);
    let shaped = s.e.shaped();
    let n = s.e.layer.borrow().insts.len();
    s.show(1.0, false, list(false));
    assert_eq!(s.e.ghosts(), 1);
    assert_eq!(s.e.layer.borrow().insts.len(), n, "退场的还画着");
    s.step(1.15);
    let half = s.e.layer.borrow().nodes[slot as usize].opacity;
    assert!(half > 0.2 && half < 0.8, "{half}");
    s.show(1.15, false, list(true));
    assert_eq!((s.e.ghosts(), s.e.slot_of(2)), (0, slot), "接着原来的槽");
    assert_eq!(s.e.shaped(), shaped, "字不用重新整形");
    s.show(2.0, false, list(false));
    s.step(2.5);
    assert_eq!(s.e.ghosts(), 0);
    assert_eq!(s.e.layer.borrow().insts.len(), 1);
}

#[test]
fn new_rows_rise_in_but_not_on_the_first_frame() {
    let mut s = stage();
    let list = |on: bool| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                ui.leaf(&FRESH, 1);
                if on {
                    ui.leaf(&FRESH, 2);
                }
            });
        }
    };
    s.show(0.0, false, list(false));
    assert_eq!(s.e.layer.borrow().nodes[s.e.slot_of(1) as usize].opacity, 1.0, "本来就在的不入场");
    s.show(1.0, false, list(true));
    let k = s.e.slot_of(2) as usize;
    assert_eq!(s.e.layer.borrow().nodes[k].opacity, 0.0);
    let mut t = 1.0;
    while s.step(t) {
        t += 0.016;
    }
    let l = s.e.layer.borrow();
    assert_eq!((l.nodes[k].opacity, l.nodes[k].shift), (1.0, [0.0; 2]));
}

#[test]
fn colours_turn_without_touching_instances() {
    let mut s = stage();
    let box_ = |on: bool| move |ui: &mut Ui<()>| ui.node(&ROOT, 0, |ui| ui.leaf(if on { &FADED_ON } else { &FADED }, 1));
    s.show(0.0, false, box_(false));
    let before = s.e.layer.borrow().insts.clone();
    let emitted = s.e.emitted;
    let fill = |s: &Stage| {
        let l = s.e.layer.borrow();
        l.paints[l.insts[0].paint() as usize].fill
    };
    let from = fill(&s);
    s.show(1.0, false, box_(true));
    assert_eq!(fill(&s), from, "从旧的颜色起");
    s.step(1.1);
    let mid = fill(&s);
    assert!(mid != from);
    s.step(2.0);
    assert_eq!(fill(&s), Srgba::from(Hsl::from(hex_rgb(PALETTE[2]))).to_array());
    assert_eq!(s.e.layer.borrow().insts, before, "图元一个没动");
    assert_eq!(s.e.emitted, emitted);
}

#[test]
fn a_knob_slides_by_its_curve_and_only_the_node_table_moves() {
    let mut s = stage();
    let knob = |on: bool| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                ui.node(&KNOB, 1, |ui| ui.shift(if on { 14.0 } else { 0.0 }, 0.0));
            });
        }
    };
    s.show(0.0, false, knob(false));
    let (computed, emitted) = (s.e.computed, s.e.emitted);
    let at = s.e.rows()[1].id;
    s.show(1.0, false, knob(true));
    assert_eq!(s.e.seen(at).expect("在")[0], 0.0);
    s.step(1.15);
    let mid = s.e.seen(at).expect("在")[0];
    assert!((mid - 7.0).abs() < 0.2, "半程在中间：{mid}");
    s.step(1.4);
    assert_eq!(s.e.seen(at).expect("在")[0], 14.0);
    assert_eq!((s.e.computed, s.e.emitted), (computed, emitted), "不排版、不发图元");
}

/// 按时间求值的一块（Ui::swing）：里面引擎自己画的底色、字一起挪，只改组的姿态，不排版、不发图元、不重写
#[test]
fn a_swinging_block_moves_its_content_without_rewriting() {
    use crate::spring::{Damping, Spring};
    static CARD: Skin = col().w(200.0);
    let mut s = stage();
    let mut fall = Spring::rest(32.0, 14.0, Damping::Fixed(0.88), 0.02);
    fall.aim(0.0, 1.0);
    let motion = Motion::new(fall.settle() - 1.0, move |t| Pose::new(0.0, fall.value(1.0 + t), 1.0));
    s.show(1.0, false, |ui: &mut Ui<()>| {
        ui.node(&ROOT, 0, |ui| {
            ui.node(&CARD, 1, |ui| {
                ui.swing(motion.clone());
                ui.leaf(&LINE, 2);
            });
        });
    });
    let line = s.e.rows()[2].id;
    let (computed, emitted) = (s.e.computed, s.e.emitted);
    assert!((y(&s, line) - 32.0).abs() < 0.01, "从下面 32 处开始：{}", y(&s, line));
    assert!(s.step(1.1));
    let mid = y(&s, line);
    assert!((mid - fall.value(1.1)).abs() < 0.01, "按弹簧此刻的值：{mid} vs {}", fall.value(1.1));
    let mut t = 1.1;
    while s.step(t) {
        t += 0.016;
    }
    assert_eq!(y(&s, line), 0.0, "落定");
    assert!(t < fall.settle() + 0.05, "落定就不再要帧");
    assert_eq!((s.e.computed, s.e.emitted), (computed, emitted), "不排版、不发图元");
}

#[test]
fn sprung_boxes_follow_their_content_and_stop_at_the_cap() {
    static BOX: Skin = block().hidden().springs(14.0).max_h(50.0);
    static DOWN: Skin = block().springs_down(14.0);
    let mut s = stage();
    let view = |n: u64| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| ui.node(&BOX, 0, |ui| ui.node(&DOWN, 0, |ui| (0..n).for_each(|k| ui.leaf(&LINE, k)))));
        }
    };
    let h = |s: &Stage, i: usize| s.e.out(i).height;
    let run = |s: &mut Stage, mut t: f64| {
        while s.step(t) {
            t += 0.016;
        }
    };
    s.show(0.0, false, view(1));
    assert_eq!((h(&s, 1), h(&s, 2)), (20.0, 20.0), "头一次就是内容的高度");
    s.show(1.0, false, view(2));
    assert_eq!((h(&s, 1), h(&s, 2)), (20.0, 40.0), "里面马上长高，框从原来的高度起");
    // 默认三阶：从静止起步比二阶晚（50ms 时才长了 1px），隔 80ms 再看（三阶约 23px，二阶约 26px）
    s.step(1.08);
    assert!(h(&s, 1) > 21.0 && h(&s, 1) < 39.0, "{}", h(&s, 1));
    run(&mut s, 1.1);
    assert_eq!(h(&s, 1), 40.0);
    s.show(3.0, false, view(5));
    run(&mut s, 3.0);
    assert_eq!((h(&s, 1), h(&s, 2)), (50.0, 100.0), "到顶为止");
    // 变矮：里面慢慢收，框到了不够高的时候跟着收
    s.show(5.0, false, view(1));
    assert_eq!((h(&s, 1), h(&s, 2)), (50.0, 100.0));
    s.step(5.05);
    assert!(h(&s, 2) < 99.0 && h(&s, 2) > 30.0, "{}", h(&s, 2));
    run(&mut s, 5.1);
    assert_eq!((h(&s, 1), h(&s, 2)), (20.0, 20.0));
}

#[test]
fn new_rows_come_in_from_where_they_are_told() {
    static CARD: Skin = row().h(20.0).fill(Ink(1)).slide(0.5, Curve::LINEAR);
    let mut s = stage();
    let view = |n: u64| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                for k in 0..n {
                    ui.node(&CARD, k, |ui| ui.come(0.0, 48.0, 0.4, 0.1 * k as f32));
                }
            });
        }
    };
    s.show(0.0, false, view(1));
    let first = s.e.rows()[1].id;
    assert_eq!(y(&s, first), 0.0, "一开始就有的不走");
    s.show(1.0, false, view(2));
    let new = s.e.rows()[2].id;
    s.step(1.05);
    assert_eq!(y(&s, new), 28.0 + 48.0, "还在等");
    s.step(1.35);
    let mid = y(&s, new);
    assert!((mid - 28.0 - 24.0).abs() < 1.0, "{mid}");
    let mut t = 1.4;
    while s.step(t) {
        t += 0.016;
    }
    assert_eq!((y(&s, new), y(&s, first)), (28.0, 0.0));
}

#[test]
fn folds_grow_and_shrink_smoothly_and_drop_their_content_when_closed() {
    let mut s = stage();
    let fold = |open: bool| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                ui.fold(&FOLD, 1, open, |ui| ui.leaf(&LINE, 1));
                ui.leaf(&LINE, 2);
            });
        }
    };
    s.show(0.0, false, fold(false));
    assert_eq!(s.e.rows().len(), 3, "收着就不建内容");
    let h = |s: &Stage| s.e.out(1).height;
    assert_eq!(h(&s), 0.0);
    s.show(1.0, false, fold(true));
    assert_eq!(h(&s), 0.0, "从 0 起");
    s.step(1.1);
    let mid = h(&s);
    assert!(mid > 0.0 && mid < 20.0, "{mid}");
    let mut t = 1.1;
    while s.step(t) {
        t += 0.016;
    }
    assert_eq!(h(&s), 20.0);
    s.show(5.0, false, fold(false));
    assert_eq!(s.e.rows().len(), 4, "收的途中内容还在");
    let mut t = 5.0;
    let mut rewrite = false;
    while t < 7.0 {
        rewrite |= s.e.tick(t).rewrite;
        s.step(t);
        t += 0.016;
    }
    assert!(rewrite, "收完要求重写一遍");
    s.show(7.0, false, fold(false));
    assert_eq!(s.e.rows().len(), 3);
    assert_eq!(h(&s), 0.0);
}

#[test]
fn growing_heights_move_what_follows_by_sub_pixels() {
    // 途中按像素排、零头补到画面上：下面的行每帧挪的一帧比一帧少（缓出），不再一格一格地跳；
    // 被撑高的底框与下面的行之间的距离不变；停下时都在整像素上
    static CARD: Skin = col().fill(Ink(1)).pad(6.0);
    static TOP: Skin = row().h(20.0);
    static IN: Skin = block().h(122.6);
    static BELOW: Skin = row().h(20.0).fill(Ink(1));
    for scale in [1.0f32, 1.5] {
        let mut s = Stage::new(typesetter(), scale, [400.0, 400.0]);
        let v = |open: bool| {
            move |ui: &mut Ui<()>| {
                ui.node(&ROOT, 0, |ui| {
                    ui.node(&CARD, 0, |ui| {
                        ui.leaf(&TOP, 0);
                        ui.fold(&FOLD, 1, open, |ui| ui.leaf(&IN, 0));
                    });
                    ui.leaf(&BELOW, 2);
                });
            }
        };
        let seen = |s: &Stage, row: usize| s.e.seen(s.e.rows()[row].id).unwrap();
        for (from, open) in [(1.0, true), (3.0, false)] {
            s.show(from - 1.0, false, v(!open));
            s.show(from, false, v(open));
            let below = s.e.rows().len() - 1;
            let mut t = from;
            let mut ys = vec![];
            loop {
                let more = s.step(t);
                let (card, line) = (seen(&s, 1), seen(&s, below));
                assert!((line[1] - (card[1] + card[3]) - 8.0 * scale).abs() < 1e-3, "{scale} {t}: {card:?} {line:?}");
                // 自己画的东西按静止的位置对齐到像素，零头交给 part 连续地走
                let (at, part) = (s.e.now_at(below).0.y.0, s.e.part(below).y.0);
                let k = (at - part) * scale;
                assert!((k - k.round()).abs() < 1e-3, "{scale} {t}: {at} {part}");
                ys.push(line[1]);
                if !more {
                    break;
                }
                t += 1.0 / 60.0;
            }
            let steps: Vec<f32> = ys.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
            assert!(steps.iter().any(|d| d.fract() > 0.01), "{scale}: 途中有零头 {ys:?}");
            // 头一帧起步，之后缓出：一帧比一帧挪得少
            for w in steps[1..].windows(2) {
                assert!(w[1] <= w[0] + 1e-3, "{scale} {open}: {ys:?}");
            }
            let end = *ys.last().unwrap();
            assert_eq!(end, end.round(), "{scale}: 停在整像素上");
        }
    }
}

#[test]
fn growing_heights_at_the_bottom_push_upward_by_sub_pixels() {
    // 靠下排的：长高的往上顶，下面的不动，自己的上缘照样一帧比一帧挪得少
    static BOTTOM: Skin = col().w(300.0).h(300.0).end();
    static IN: Skin = block().h(122.6);
    static BELOW: Skin = row().h(20.0).fill(Ink(1));
    let mut s = Stage::new(typesetter(), 1.0, [400.0, 400.0]);
    let v = |open: bool| {
        move |ui: &mut Ui<()>| {
            ui.node(&BOTTOM, 0, |ui| {
                ui.fold(&FOLD, 1, open, |ui| ui.leaf(&IN, 0));
                ui.leaf(&BELOW, 2);
            });
        }
    };
    s.show(0.0, false, v(false));
    s.show(1.0, false, v(true));
    let seen = |s: &Stage, row: usize| s.e.seen(s.e.rows()[row].id).unwrap();
    let below = s.e.rows().len() - 1;
    let mut t = 1.0;
    let mut tops = vec![];
    loop {
        let more = s.step(t);
        assert_eq!(seen(&s, below)[1], 280.0, "{t}");
        let fold = seen(&s, 1);
        assert!((fold[1] + fold[3] - 280.0).abs() < 1e-3, "{t}: {fold:?}");
        tops.push(fold[1]);
        if !more {
            break;
        }
        t += 1.0 / 60.0;
    }
    let steps: Vec<f32> = tops.windows(2).map(|w| w[0] - w[1]).collect();
    assert!(steps.iter().any(|d| d.fract() > 0.01), "{tops:?}");
    for w in steps[1..].windows(2) {
        assert!(w[1] <= w[0] + 1e-3, "{tops:?}");
    }
}

#[test]
fn size_reads_settle_in_the_same_frame_and_never_loop() {
    let mut s = stage();
    let read = |text: &'static str, seen: Rc<RefCell<f32>>| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                let id = ui.peek_id(9);
                let w = ui.size_of(id)[0];
                *seen.borrow_mut() = w;
                let st = ui.styled(row().h(10.0).w(text.len() as f32 * 10.0));
                ui.leaf_peeked(st, 9);
            });
        }
    };
    let seen: Rc<RefCell<f32>> = Rc::default();
    assert_eq!(s.show(0.0, false, read("abc", seen.clone())), 2);
    assert_eq!(*seen.borrow(), 30.0, "同一帧里读到的就是排好的");
    assert_eq!(s.show(1.0, false, read("abc", seen.clone())), 1, "没变只写一遍");
    assert_eq!(s.show(2.0, false, read("abcdef", seen.clone())), 2);
    // 自己和自己打架的：最多三遍就停
    let mut n = 0;
    let passes = s.show(3.0, false, |ui| {
        n += 1;
        ui.node(&ROOT, 0, |ui| {
            let id = ui.peek_id(9);
            let w = ui.size_of(id)[0];
            let st = ui.styled(row().h(10.0).w(if w > 50.0 { 10.0 } else { 100.0 }));
            ui.leaf_peeked(st, 9);
        });
    });
    assert_eq!((passes, n), (3, 3));
}

#[test]
fn resting_swap_refreshes_on_scale_phase_and_atlas_changes() {
    static WORD: Skin = block();
    let mut s = stage();
    static DOWN: Paint = Paint { fill: Ink(1), ..Paint::NONE };
    static BUTTON: Skin = row().size(120.0, 32.0).pointer().press(&DOWN);
    s.show(0.0, false, |ui| ui.node(&BUTTON, 0, |ui| ui.swap(&WORD, &T2, "Hold", false)));
    assert!(s.e.press(Point::new(5.0, 5.0), 0.01).0);
    for (scale, phased) in [(1.5, false), (1.5, true), (0.96, true)] {
        s.g.seen.clear();
        s.e.set_scale(scale, phased);
        s.step(0.1);
        assert!(!s.g.seen.is_empty());
        for key in s.g.seen.keys() {
            assert_eq!(key.size_bits, (T2.size * scale).to_bits());
            assert_eq!(key.sub_y != 0, phased);
        }
    }
    s.g.seen.clear();
    s.g.generation += 1;
    s.step(1.2);
    assert!(!s.g.seen.is_empty());
    s.g.seen.clear();
    s.step(1.3);
    assert!(s.g.seen.is_empty());
}

#[test]
fn swapped_text_keeps_the_old_words_until_they_have_left() {
    static WORD: Skin = block();
    // 换字跟着全局的文字效果：开着换字（每个测试一个线程，这里改的只管这个测试）
    crate::text_fx::set_text_fx(crate::text_fx::TextFx { swap: true, ..Default::default() });
    let mut s = stage();
    let word = |t: &'static str| move |ui: &mut Ui<()>| ui.node(&ROOT, 0, |ui| ui.swap(&WORD, &T2, t, false));
    s.show(0.0, false, word("测试"));
    let w0 = s.e.out(1).width;
    assert_eq!(s.e.pieces().len(), 1, "没在换的时候就是普通的字");
    s.show(1.0, false, word("测试中…"));
    assert!((s.e.out(1).width - w0).abs() < 0.01 || s.e.out(1).width == 300.0, "框从旧的大小起");
    assert!(s.e.pieces().iter().any(|p| matches!(p, crate::engine::Piece::Swap(_))));
    let mut t = 1.0;
    while s.step(t) {
        t += 0.016;
    }
    assert!(t < 2.5, "{t}");
    assert_eq!(s.e.pieces().len(), 1, "换完又是普通的字");
}

/// 全局的文字效果关着：应用写的换字也直接换，不留旧字
#[test]
fn swapped_text_is_plain_when_text_fx_is_off() {
    static WORD: Skin = block();
    let mut s = stage();
    let word = |t: &'static str| move |ui: &mut Ui<()>| ui.node(&ROOT, 0, |ui| ui.swap(&WORD, &T2, t, false));
    s.show(0.0, false, word("测试"));
    s.show(1.0, false, word("测试中…"));
    assert!(!s.e.pieces().iter().any(|p| matches!(p, crate::engine::Piece::Swap(_))));
}

/// 锁死的换字（按钮上的字）全局文本动画关着也照样旧字飘走、新字升起
#[test]
fn locked_swap_ignores_text_fx() {
    static WORD: Skin = block();
    let mut s = stage();
    let word = |t: &'static str| move |ui: &mut Ui<()>| ui.node(&ROOT, 0, |ui| ui.swap_locked(&WORD, &T2, t, false));
    s.show(0.0, false, word("测试"));
    s.show(1.0, false, word("测试中…"));
    assert!(s.e.pieces().iter().any(|p| matches!(p, crate::engine::Piece::Swap(_))));
}

/// 折行的字换字途中照父元素的宽度折行，不冲出去；换完按框重新折
#[test]
fn swapped_text_wraps_at_the_width_it_was_measured_in() {
    static WORD: Skin = block();
    static BOX: Skin = block();
    const LONG: &str = "自建的元搜索引擎，无需 Key：填实例地址，并在其设置里开启 json 格式，这一段要折成好几行才放得下";
    let mut s = stage();
    let word = |t: &'static str| move |ui: &mut Ui<()>| ui.node(&ROOT, 0, |ui| ui.node(&BOX, 0, |ui| ui.swap(&WORD, &T1, t, false)));
    s.show(0.0, false, word("短的"));
    let (one, w) = (s.e.out(2).height, s.e.out(2).width);
    s.show(1.0, false, word(LONG));
    let mut t = 1.0;
    loop {
        t += 0.016;
        let more = s.step(t);
        let sw = s.e.words(2).and_then(|w| w.swap.map(|s| (s.resize.is_some(), s.wrap)));
        if let Some((true, wrap)) = sw {
            assert!(wrap.is_some_and(|v| v <= w + 0.5), "途中按 {wrap:?} 折行，框宽 {w}");
        }
        if !more {
            break;
        }
    }
    assert!(s.e.out(2).height > one * 1.5, "换完是几行高");
    let (first, n) = s.e.span(2);
    let layer = s.e.layer.borrow();
    let right = layer.insts[first as usize..(first + n) as usize].iter().map(|i| i.rect[0] + i.rect[2]).fold(0.0, f32::max);
    assert!(right <= w + 2.0, "换完的字也折在框里：{right} / {w}");
}

#[test]
fn reopening_during_a_text_resize_uses_the_new_text_size() {
    static WORD: Skin = block();
    const LONG: &str = "换过的文字需要在设置抽屉里按它的自然高度折行，这一段足够长，重新打开之后必须显示完整的内容";
    let word = |t: &'static str| move |ui: &mut Ui<()>| ui.node(&ROOT, 0, |ui| ui.swap(&WORD, &T1, t, false));
    crate::text_fx::set_text_fx(crate::text_fx::TextFx { swap: true, ..Default::default() });
    let mut s = stage();
    s.show(0.0, false, word("一行"));
    s.show(1.0, false, word(LONG));
    s.step(1.05);
    assert!(s.e.words(1).and_then(|w| w.swap).is_some_and(|sw| sw.resize.is_some()));

    let mut fresh = stage();
    fresh.show(1.06, false, word(LONG));
    s.e.restart();
    s.show(1.06, false, word(LONG));
    assert_eq!(s.e.out(1), fresh.e.out(1));
}

#[test]
fn duplicate_keys_pair_in_order_and_nothing_leaks() {
    let mut s = stage();
    let many = |n: usize| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                for _ in 0..n {
                    ui.leaf(&LINE, 1);
                }
            });
        }
    };
    s.show(0.0, true, many(4));
    for k in [1, 5, 0, 3, 4] {
        s.show(1.0, true, many(k));
        assert_eq!(s.e.rows().len(), k + 1);
        assert_eq!(s.e.layer.borrow().insts.len(), k);
    }
    let _ = id(&s, |_| true);
}

#[test]
fn shrunk_text_keeps_its_longest_word_whole() {
    // 选择条的样子：等分的两格（flex: 1 1 0），左边一个词比一半还宽
    static NARROW: Skin = row().w(100.0);
    static CELL: Skin = col().grow();
    let mut s = stage();
    s.show(0.0, true, |ui: &mut Ui<()>| {
        ui.node(&NARROW, 0, |ui| {
            ui.node(&CELL, 1, |ui| ui.text(&FOLD, &super::random::T1, "Completions"));
            ui.node(&CELL, 2, |ui| ui.text(&FOLD, &super::random::T1, "W"));
        })
    });
    let [_, _, w, h] = s.e.seen(s.e.rows()[1].id).expect("在");
    assert!(w > 70.0, "收缩到最长的词为止，不从词中间断开：宽 {w}");
    assert!(h < 20.0, "一个词只占一行：高 {h}");
}

#[test]
fn even_wrap_spreads_items_over_the_same_number_of_lines() {
    static WRAP: [Skin; 2] = [row().w(200.0).wrap(), row().w(200.0).wrap_even()];
    static ITEM: Skin = row().grow().min_w(60.0).h(20.0);
    let rows_of = |even: bool| {
        let mut s = stage();
        s.show(0.0, true, move |ui: &mut Ui<()>| ui.node(&WRAP[usize::from(even)], 0, |ui| (0..7).for_each(|i| ui.leaf(&ITEM, i))));
        (1..8).map(|k| y(&s, s.e.rows()[k].id) / 20.0).collect::<Vec<_>>()
    };
    assert_eq!(rows_of(false), [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0], "依次排满：三、三、一");
    assert_eq!(rows_of(true), [0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0], "行数不变，摊成三、二、二");
}

/// 120 Hz 展开/收起，下方是整棵子树或多个直接兄弟。只计时动画帧。
#[test]
#[ignore]
fn fold_frame_cost() {
    static BODY: Skin = block().h(122.6);
    static CELL: Skin = block().h(1.0);
    for (count, direct) in [(0, false), (1000, false), (10000, false), (1000, true), (4000, true)] {
        let mut s = Stage::new(typesetter(), 1.5, [400.0, 400.0]);
        let view = |open| move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                ui.fold(&FOLD, 1, open, |ui| ui.leaf(&BODY, 0));
                let cells = |ui: &mut Ui<()>| {
                    for i in 0..count {
                        ui.leaf(&CELL, i + 2);
                    }
                };
                if direct { cells(ui) } else { ui.node(&NOTE, 2, cells) }
            });
        };
        s.show(0.0, true, view(false));
        let mut samples = Vec::new();
        for k in 1..=32 {
            s.show(k as f64, false, view(k % 2 == 1));
            for frame in 1..=20 {
                let before = s.e.computed;
                let start = std::time::Instant::now();
                s.step(k as f64 + frame as f64 / 120.0);
                let elapsed = start.elapsed().as_nanos();
                if k > 2 && s.e.computed != before {
                    samples.push(elapsed);
                }
            }
        }
        samples.sort_unstable();
        let n = samples.len();
        println!("cells={count} direct={direct} frames={n} p50={}ns p95={}ns", samples[n / 2], samples[n * 95 / 100]);
    }
}

#[test]
fn folded_siblings_keep_spacing_and_clear_subpixel_offsets() {
    static BODY: Skin = block().h(122.6);
    static CELL: Skin = block().h(12.0);
    let mut s = Stage::new(typesetter(), 1.5, [400.0, 1000.0]);
    let view = |open| move |ui: &mut Ui<()>| {
        ui.node(&ROOT, 0, |ui| {
            ui.fold(&FOLD, 1, open, |ui| ui.leaf(&BODY, 0));
            for key in 2..34 {
                ui.leaf(&CELL, key);
            }
        });
    };
    s.show(0.0, true, view(false));
    for (start, open) in [(1.0, true), (3.0, false), (5.0, true)] {
        s.show(start, false, view(open));
        let mut fractional = false;
        for frame in 1..=120 {
            s.step(start + frame as f64 / 120.0);
            let end = s.e.rows().len();
            let y = |i: usize| s.e.seen(s.e.rows()[i].id).unwrap()[1];
            let first = y(end - 32);
            fractional |= (first - first.round()).abs() > 0.01;
            for i in end - 32..end {
                assert!((y(i) - first - (i + 32 - end) as f32 * 30.0).abs() < 1e-3);
                if frame == 120 {
                    assert_eq!(s.e.part(i).y.0, 0.0);
                }
            }
        }
        assert!(fractional);
    }
}

#[test]
fn reordered_duplicates_keep_fifo_slots() {
    static ROOT: Skin = col();
    static CELL: Skin = block().h(10.0);
    let mut s = Stage::new(typesetter(), 1.0, [400.0, 300.0]);
    let write = |s: &mut Stage, keys: &[u64]| {
        s.e.write(0.0, true, |ui| {
            ui.node(&ROOT, 0, |ui| {
                for &key in keys {
                    ui.leaf(&CELL, key);
                }
            });
        });
        (1..=keys.len()).map(|i| s.e.slot_of(i)).collect::<Vec<_>>()
    };
    let old = write(&mut s, &[1, 2, 1, 3, 2, 1]);
    let new = write(&mut s, &[2, 1, 2, 3]);
    assert_eq!(new, [old[1], old[0], old[4], old[3]]);
    let more = write(&mut s, &[1, 2, 1, 2, 3, 1]);
    assert_eq!([more[0], more[1], more[3], more[4]], [old[0], old[1], old[4], old[3]]);
    assert_ne!(more[2], more[5]);
}

#[test]
fn restart_and_recycle_during_shift() {
    static ROOT: Skin = col();
    static CELL: Skin = block().h(10.0).slide(1.0, crate::Curve::LINEAR);
    let mut s = Stage::new(typesetter(), 1.0, [400.0, 300.0]);
    let write = |s: &mut Stage, dx: Option<f32>| {
        s.e.write(0.0, false, |ui| {
            ui.node(&ROOT, 0, |ui| {
                if let Some(x) = dx {
                    ui.node(&CELL, 1, |ui| ui.shift(x, 0.0));
                }
            });
        });
    };
    write(&mut s, Some(0.0));
    s.e.begun();
    let slot = s.e.slot_of(1);
    write(&mut s, Some(10.0));
    write(&mut s, None);
    write(&mut s, Some(0.0));
    assert_eq!(s.e.slot_of(1), slot);
    write(&mut s, Some(20.0));
    assert!(s.e.tick(0.1).more);
    s.e.restart();
    assert!(!s.e.tick(0.2).more);
    s.e.begun();
    write(&mut s, Some(30.0));
    assert!(s.e.tick(0.3).more);
    assert!(!s.e.tick(2.0).more);
}

#[test]
fn sparse_pose_edits_and_reindex_match_fresh() {
    static CELL: Skin = block().h(10.0).fill(Ink(1));
    static ALT: Skin = block().h(12.0).fill(Ink(2));
    let mut s = stage();
    // 交替走复用、超过内联容量、末行样式变动、容器分组改变与重排。
    for (step, (changed, group, alt, rotate)) in [
        (0, false, false, false), (1, false, false, false), (1, true, false, false),
        (16, true, false, false), (0, true, false, false), (17, true, false, false),
        (16, false, true, false), (1, false, true, true), (0, false, true, true),
        (1, true, true, true), (0, false, false, false),
    ].into_iter().enumerate() {
        let view = |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                if group {
                    ui.shift(2.0, -3.0);
                    ui.opacity(0.75);
                }
                for i in 0..24 {
                    let key = if rotate { (i + 1) % 24 } else { i };
                    ui.node(if alt && i == 23 { &ALT } else { &CELL }, key, |ui| {
                        if i < changed {
                            ui.shift(1.5, 0.0);
                            ui.opacity(0.5);
                        }
                    });
                }
            });
        };
        let mut fresh = stage();
        fresh.show(0.0, true, view);
        s.show(0.0, true, view);
        assert_eq!(super::stage::differ(&s.e, &fresh.e), None, "step {step}");
    }
}
