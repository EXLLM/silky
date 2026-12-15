//! 入场：看见才进来、离开再重来、长列表只建近处的行，以及翻页与自适应高度。

use std::cell::RefCell;
use std::rc::Rc;

use crate::*;

use crate::frame::{flag, Drag, DragPhase};
use crate::style::*;
use crate::ui::{Rest, Ui};

use super::*;

#[test]
fn items_come_in_when_seen_and_start_over_after_leaving() {
    let mut s = stage();
    let driver = Rc::new(Fixed::default());
    let view = |open: bool| {
        let d = driver.clone();
        move |ui: &mut Ui<()>| {
            ui.scroller(&VIEW, 0, d.clone(), |ui| {
                ui.entrance(open, SLOW);
                ui.node(&TALL, 0, |ui| {
                    for k in 0..10 {
                        ui.leaf(&ITEM, k);
                    }
                });
            });
        }
    };
    s.show(0.0, false, view(false));
    assert!((2..12).all(|r| opacity(&s, r) == 0.0), "还没打开：都看不见");
    s.show(1.0, false, view(true));
    assert_eq!(opacity(&s, 2), 0.0);
    // 打开的那一波：等 delay，一个接一个，自上而下落下
    s.step(1.35);
    let (a, b) = (opacity(&s, 2), opacity(&s, 3));
    assert!((a - 0.5).abs() < 0.02 && (b - 0.4).abs() < 0.02, "{a} {b}");
    assert!(y(&s, s.e.rows()[2].id) < 0.0, "从上面落下来");
    let mut t = 1.35;
    while s.step(t) {
        t += 0.016;
    }
    assert!((2..5).all(|r| opacity(&s, r) == 1.0));
    assert!((5..12).all(|r| opacity(&s, r) == 0.0), "没滚到的还没入场");
    assert!(!s.e.moving(), "停下了就不要帧");
    // 往下滚：从下缘露出来的自下而上浮起；滚出去的复位
    driver.y.set(330.0);
    s.step(5.0);
    assert!(s.step(5.1));
    assert!(opacity(&s, 5) > 0.0 && opacity(&s, 5) < 1.0);
    let rest = 3.0 * 110.0 - 330.0;
    assert!(y(&s, s.e.rows()[5].id) > rest, "从下面浮上来");
    let mut t = 5.1;
    while s.step(t) {
        t += 0.016;
    }
    assert_eq!(opacity(&s, 2), 0.0, "完全滚出去的复位");
    // 滚回来再入场一遍
    driver.y.set(0.0);
    s.step(9.0);
    assert!(s.step(9.2));
    let [low, high] = [4, 2].map(|r| opacity(&s, r));
    assert!(high > 0.0 && high < low && low < 1.0, "靠近上缘的先露出来、先动：{high} {low}");
    let mut t = 9.2;
    while s.step(t) {
        t += 0.016;
    }
    // 关上：原地一起淡出
    s.show(20.0, false, view(false));
    s.step(20.25);
    assert!((opacity(&s, 2) - 0.5).abs() < 0.02 && (opacity(&s, 4) - 0.5).abs() < 0.02);
    assert_eq!(y(&s, s.e.rows()[2].id), 0.0, "不挪");
    // 没淡完又打开：从此刻的样子接着回来
    s.show(20.25, false, view(true));
    assert!((opacity(&s, 2) - 0.5).abs() < 0.02);
    let mut t = 20.25;
    while s.step(t) {
        t += 0.016;
    }
    assert_eq!(opacity(&s, 2), 1.0);
}

#[test]
fn rows_of_a_card_come_in_one_by_one_but_not_its_backing() {
    let mut s = stage();
    let driver = Rc::new(Fixed::default());
    let d = driver.clone();
    s.show(0.0, false, move |ui: &mut Ui<()>| {
        ui.scroller(&VIEW, 0, d.clone(), |ui| {
            ui.entrance(true, SLOW);
            ui.node(&TALL, 0, |ui| {
                ui.node(&KIDS, 0, |ui| {
                    ui.leaf(&BACKED, 0);
                    ui.leaf(&PART, 1);
                    ui.leaf(&PART, 2);
                });
            });
        });
    });
    s.step(0.4);
    let [card, back, one, two] = [2, 3, 4, 5].map(|r| opacity(&s, r));
    assert!(card > 0.0 && back == card, "铺在底下的跟着卡片：{card} {back}");
    assert!(one < card && two < one, "里面的行各自排在后面，叠在卡片的进度上：{card} {one} {two}");
    let mut t = 0.4;
    while s.step(t) {
        t += 0.016;
    }
    assert!((2..6).all(|r| opacity(&s, r) == 1.0));
}

#[test]
fn long_lists_build_only_the_rows_near_the_view() {
    let mut s = stage();
    let driver = Rc::new(Fixed::default());
    let built = Rc::new(RefCell::new(0..0));
    let (d, b) = (driver.clone(), built.clone());
    let view = move |ui: &mut Ui<()>| {
        ui.scroller(&VIEW, 0, d.clone(), |ui| {
            let content = ui.styled(block().h(1000.0 * 20.0));
            ui.node(content, 0, |ui| {
                let rows = ui.in_view(1000, 20.0);
                *b.borrow_mut() = rows.clone();
                let at = ui.styled(block().w_full().abs(0.0, rows.start as f32 * 20.0));
                ui.node(at, 0, |ui| {
                    for i in rows {
                        ui.leaf(&PART, i as u64);
                    }
                });
            });
        });
    };
    s.show(0.0, false, &view);
    assert_eq!(*built.borrow(), 0..30, "看得见的 15 行，往下多一屏");
    driver.y.set(200.0);
    s.step(0.1);
    assert!(!s.e.uncovered(), "还在建好的里面");
    driver.y.set(5000.0);
    s.step(0.2);
    assert!(s.e.uncovered(), "滚过头了");
    s.show(0.2, false, &view);
    assert_eq!(*built.borrow(), 235..280);
    assert!(!s.e.uncovered());
    driver.y.set(1000.0 * 20.0 - 300.0);
    s.step(0.3);
    s.show(0.3, false, &view);
    assert!(!s.e.uncovered(), "到底了下面没有行也算盖住");
}

#[test]
fn dragging_reports_where_in_the_node_until_released() {
    thread_local!(static GOT: RefCell<Vec<Drag>> = const { RefCell::new(Vec::new()) });
    static TRACK: Skin = block().abs(100.0, 50.0).size(200.0, 20.0);
    let mut s = stage();
    s.show(0.0, false, |ui| {
        ui.node(&ROOT, 0, |ui| {
            ui.node(&TRACK, 0, |ui| ui.on_drag(|_, _, d| GOT.with_borrow_mut(|g| g.push(d))));
        });
    });
    let (hit, fire) = s.e.press(Point::new(150.0, 60.0), 0.0);
    assert!(hit && fire.is_some() && s.e.dragging());
    assert!(s.e.drag(Point::new(500.0, 0.0), DragPhase::Move).is_some(), "拖出去了也跟着");
    assert!(s.e.drag(Point::new(120.0, 60.0), DragPhase::End).is_some());
    assert!(!s.e.dragging() && s.e.drag(Point::new(0.0, 0.0), DragPhase::Move).is_none());
    let (hit, fire) = s.e.press(Point::new(10.0, 10.0), 0.0);
    assert!(!hit && fire.is_none(), "按在别处不算");
    // 装进去、拆出来一样
    for d in [
        Drag { at: Point::new(0.25, 0.5), phase: DragPhase::Start },
        Drag { at: Point::new(-3.5, 1.0 / 3.0), phase: DragPhase::Move },
        Drag { at: Point::new(1.0e6, -0.1), phase: DragPhase::End },
    ] {
        let back = Drag::unpack(d.pack());
        assert_eq!((back.at.x, back.phase), (d.at.x, d.phase));
        assert!((back.at.y - d.at.y).abs() <= d.at.y.abs() * 1e-6);
    }
}

#[test]
fn unfolding_rows_grow_from_nothing_unless_they_come_with_a_whole_page() {
    static NEW: Skin = block().smooth().unfolds();
    static WHOLE: Skin = col().quiet();
    let mut s = stage();
    let view = |n: u64, page: bool| {
        move |ui: &mut Ui<()>| {
            ui.node(&ROOT, 0, |ui| {
                for k in 0..n {
                    ui.node(&NEW, k, |ui| ui.leaf(&LINE, 0));
                }
                if page {
                    ui.node(&WHOLE, 100, |ui| ui.node(&NEW, 0, |ui| ui.leaf(&LINE, 0)));
                }
            });
        }
    };
    let h = |s: &Stage, row: usize| s.e.out(row).height;
    s.show(0.0, false, view(1, false));
    assert_eq!(h(&s, 1), 20.0, "头一次写出来的直接到位");
    s.show(1.0, false, view(2, false));
    s.step(1.0);
    assert_eq!(h(&s, 3), 0.0, "后来添的从 0 起");
    s.step(1.1);
    assert!(h(&s, 3) > 0.0 && h(&s, 3) < 20.0);
    let mut t = 1.1;
    while s.step(t) {
        t += 0.016;
    }
    assert_eq!(h(&s, 3), 20.0);
    s.show(5.0, false, view(2, true));
    s.step(5.0);
    assert_eq!(h(&s, 6), 20.0, "整页一起出现的不从 0 长");
}

#[test]
fn pages_slide_in_and_turn_back_in_the_time_they_have_left() {
    static WIDE: Skin = block().size(400.0, 100.0);
    static SHEET: Skin = cover().by_size().slide(1.0, Curve::LINEAR).arrives();
    let mut s = stage();
    let view = |sheet: Option<bool>| {
        move |ui: &mut Ui<()>| {
            ui.node(&WIDE, 0, |ui| {
                if let Some(open) = sheet {
                    ui.node(&SHEET, 1, |ui| {
                        ui.shift(if open { 0.0 } else { 1.0 }, 0.0);
                        ui.arrive(1.0);
                    });
                }
            });
        }
    };
    let x = |s: &Stage| s.e.seen(s.e.rows()[1].id).expect("在")[0];
    s.show(0.0, false, view(None));
    s.show(1.0, false, view(Some(true)));
    assert_eq!(x(&s), 400.0, "从整个宽度之外进来");
    s.step(1.25);
    assert!((x(&s) - 300.0).abs() < 0.5);
    // 走了四分之一就折返：只用四分之一的时间回去
    s.show(1.25, false, view(Some(false)));
    assert!((x(&s) - 300.0).abs() < 0.5, "不跳");
    s.step(1.52);
    assert!((x(&s) - 400.0).abs() < 0.5, "{}", x(&s));
    let computed = s.e.computed;
    s.e.restart();
    s.show(9.0, false, view(Some(true)));
    assert_eq!(x(&s), 0.0, "重新打开直接到位");
    assert_eq!(s.e.computed, computed, "沿用尺寸没变的布局缓存");
}

/// 竖排里按内容定宽的框（回复对话框）装着按百分比撑满、各格按基准分宽的表格：框量出的高度等于表格摆好后的高度。
/// 原来先量高度时宽度还没定，表格各格挤在基准宽度里折出更多行，框比表格高出一截（silky-bug.md 第 2 条）
#[test]
fn fit_box_is_as_tall_as_the_table_inside() {
    static PANEL: Skin = col().fixed().min_w(120.0).max_full().pad_xy(16.0, 12.0).start();
    static OUTER: Skin = col().start().w(512.0 * 0.88);
    static BOX: Skin = block().max_full();
    static DOC: Skin = col().gap(12.0).w_full().max_full();
    static FRAME: Skin = col().w_full();
    static LINE: Skin = block().h(0.0).w(900.0).max_full();
    static ROW: Skin = row().w_full();
    static C1: Skin = row().pad_xy(10.0, 8.0).min_w(40.0).share(40.0, 1.0);
    static C2: Skin = row().pad_xy(10.0, 8.0).min_w(80.0).share(80.0, 6.0);
    static C3: Skin = row().pad_xy(10.0, 8.0).min_w(40.0).share(40.0, 1.0);
    let cells = ["甲", "一段会折行的说明文字，比较长的那种 a long description that wraps", "1.25"];
    let mut s = Stage::new(typesetter(), 1.0, [560.0, 1600.0]);
    s.show(0.0, true, |ui| {
        ui.node(&OUTER, 0, |ui| {
            ui.node(&PANEL, 1, |ui| {
                ui.node(&BOX, 2, |ui| {
                    ui.node(&DOC, 3, |ui| {
                        ui.node(&FRAME, 4, |ui| {
                            ui.leaf(&LINE, 5);
                            for r in 0..3u64 {
                                ui.node(&ROW, 10 + r, |ui| {
                                    for (c, sk) in [&C1, &C2, &C3].into_iter().enumerate() {
                                        ui.node(sk, c as u64, |ui| ui.text(&FOLD, &T1, cells[c]));
                                    }
                                });
                            }
                        });
                    });
                });
            });
        });
    });
    let rows = s.e.rows();
    let [panel, boxed, doc] = [1, 2, 3].map(|k| s.e.seen(rows[k].id).expect("看得见"));
    assert_eq!(boxed[3], doc[3], "框与表格一样高：{boxed:?} / {doc:?}");
    assert_eq!(panel[3], doc[3] + 24.0, "对话框只多出上下内边距");
    assert_eq!(boxed[2], 419.0, "表格撑满对话框的内容宽度");
}

/// 等高列表跨屏跳转的 CPU 开销。用 --ignored --nocapture 单独跑。
#[test]
#[ignore]
fn compare_list_layout_cost() {
    for n in [1000, 10000] {
        for (windowed, rewrite) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut s = stage();
            let driver = Rc::new(Fixed::default());
            let view = |ui: &mut Ui<()>| {
                ui.scroller(&VIEW, 0, driver.clone(), |ui| {
                    let content = ui.styled(block().h(n as f32 * 40.0));
                    ui.node(content, 0, |ui| {
                        let rows = if windowed { ui.in_view(n, 40.0) } else { 0..n };
                        let at = ui.styled(block().w_full().abs(0.0, rows.start as f32 * 40.0));
                        ui.node(at, 0, |ui| {
                            for i in rows {
                                ui.leaf(&PART, i as u64);
                            }
                        });
                    });
                });
            };
            s.show(0.0, false, view);
            let mut samples = Vec::new();
            for i in 1..=110 {
                let now = i as f64 * 0.1;
                driver.y.set(if i % 2 == 0 { 5000.0 } else { 12000.0 });
                let start = std::time::Instant::now();
                s.step(now);
                if rewrite || s.e.uncovered() {
                    s.show(now, false, view);
                }
                let elapsed = start.elapsed().as_nanos();
                assert!(!s.e.uncovered());
                if i > 10 {
                    samples.push(elapsed);
                }
            }
            samples.sort_unstable();
            println!("n={n} windowed={windowed} rewrite={rewrite} rows={} p50={}ns p95={}ns", s.e.rows().len(), samples[49], samples[94]);
        }
    }
}

#[test]
fn clipped_pulse_stops_and_resumes_with_scroll() {
    let mut s = stage();
    let driver = Rc::new(Fixed::default());
    s.show(0.0, false, |ui| {
        ui.scroller(&VIEW, 0, driver.clone(), |ui| {
            ui.node(&TALL, 0, |ui| {
                for k in 0..10 {
                    ui.node(&ITEM, k, |ui| {
                        if k == 9 {
                            ui.pulse();
                        }
                    });
                }
            });
        });
    });
    assert!(!s.step(1.0));
    driver.y.set(800.0);
    s.step(2.0);
    assert!(s.e.moving() && s.step(2.1));
    driver.y.set(0.0);
    s.step(3.0);
    assert!(!s.e.moving() && !s.step(3.1));
}

#[test]
fn many_ghosts_reuse_swapped_slots_and_duplicate_keys() {
    let mut s = stage();
    let list = |show| move |ui: &mut Ui<()>| {
        ui.node(&ROOT, 0, |ui| {
            ui.leaf(&LINE, 1);
            if show {
                for i in 0..80 {
                    ui.leaf(&GONE, i / 2);
                }
            }
        });
    };
    s.show(0.0, false, list(true));
    let mut slots: Vec<_> = (2..82).map(|i| s.e.slot_of(i)).collect();
    s.show(1.0, false, list(false));
    assert_eq!(s.e.ghosts(), 80);
    s.show(1.1, false, list(true));
    assert_eq!(s.e.ghosts(), 0);
    let mut restored: Vec<_> = (2..82).map(|i| s.e.slot_of(i)).collect();
    slots.sort_unstable();
    restored.sort_unstable();
    assert_eq!(slots, restored);
}
