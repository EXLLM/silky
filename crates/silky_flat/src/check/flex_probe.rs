use super::{Stage, typesetter};
use crate::style::*;
use crate::{Px, Size, Room};

#[test]
#[ignore = "手动测量连续改变视口宽度时的 solve"]
fn flex_probe() {
    static ROOT: Skin = row().w_full().h(20.0);
    static FLEX: Skin = block().share(20.0, 1.0).min_w(0.0);
    static FIXED: Skin = block().w(20.0).fixed();
    static CAP: Skin = FLEX.max_w(24.0);
    static COLUMN: Skin = col().w_full();
    static WRAP: Skin = row().w_full().wrap();
    static BOX: Skin = block().size(12.0, 10.0);
    static LINE: Skin = row().h(20.0);
    for n in [4, 32, 512] {
        for (name, width) in [("fixed", 30), ("grow", 30), ("shrink", 12), ("cap", 30), ("nested", 30), ("column", 1), ("wrap", 4), ("text", 1)] {
            let mut s = Stage::new(typesetter(), 1.0, [400.0, 300.0]);
            s.show(0.0, true, |ui| {
                let root = match name {
                    "column" | "text" => &COLUMN,
                    "wrap" => &WRAP,
                    _ => &ROOT,
                };
                ui.node(root, 0, |ui| {
                    for i in 1..=n {
                        match name {
                            "text" => ui.node(&LINE, i, |ui| ui.text(&FLEX, &super::random::T1, "Silky text example")),
                            "column" => ui.node(&LINE, i, |ui| ui.node(&BOX, 1, |_| {})),
                            "nested" => ui.node(&FLEX, i, |ui| ui.node(&BOX, 1, |_| {})),
                            "wrap" => ui.node(&BOX, i, |_| {}),
                            _ => {
                                let skin = match name {
                                    "fixed" => &FIXED,
                                    "cap" if i % 2 == 0 => &CAP,
                                    _ => &FLEX,
                                };
                                ui.node(skin, i, |_| {});
                            }
                        }
                    }
                });
            });
            let count = (if name == "text" { 2048 } else { 32768 }) / n;
            let mut samples = [0; 11];
            for sample in &mut samples {
                let start = std::time::Instant::now();
                for i in 0..count {
                    let w = (n * width + 160 * u64::from(width == 1) + i % 2) as f32;
                    let size = s.e.solve(Size::new(Room::Exact(Px(w)), Room::Exact(Px(300.0))));
                    assert_eq!(size.width, w);
                }
                *sample = start.elapsed().as_nanos() / count as u128;
            }
            samples.sort_unstable();
            println!("{n:3} {name:6} {} ns", samples[5]);
        }
    }
}

#[test]
fn flex_redistributes_after_successive_limits() {
    static ROOT: Skin = row().w_full().h(20.0);
    static A: Skin = block().share(20.0, 1.0).min_w(16.0).max_w(24.0);
    static B: Skin = block().share(20.0, 1.0).min_w(9.0).max_w(31.0);
    static C: Skin = block().share(20.0, 1.0).min_w(0.0);
    let mut s = Stage::new(typesetter(), 1.0, [90.0, 20.0]);
    for (width, expected) in [(90.0, [24.0, 31.0, 35.0]), (30.0, [16.0, 9.0, 5.0]), (60.0, [20.0; 3])] {
        s.vp[0] = width;
        s.show(0.0, true, |ui| {
            ui.node(&ROOT, 0, |ui| {
                ui.node(&A, 1, |_| {});
                ui.node(&B, 2, |_| {});
                ui.node(&C, 3, |_| {});
            });
        });
        assert_eq!(s.e.rows().len(), 4);
        for (row, want) in s.e.rows()[1..].iter().zip(expected) {
            assert_eq!(s.e.seen(row.id).unwrap()[2], want);
        }
    }
}

#[test]
fn leaf_size_survives_block_flex_block() {
    static BLOCK: Skin = block().size(120.0, 40.0);
    static ROW: Skin = row().size(120.0, 40.0);
    static CHILD: Skin = block().size(20.0, 10.0).grow().min_w(0.0);
    let mut s = Stage::new(typesetter(), 1.0, [120.0, 40.0]);
    for (root, expected) in [(&BLOCK, 20.0), (&ROW, 120.0), (&BLOCK, 20.0)] {
        s.show(0.0, true, |ui| ui.node(root, 0, |ui| ui.node(&CHILD, 1, |_| {})));
        assert_eq!(s.e.seen(s.e.rows()[1].id).unwrap()[2], expected);
    }
}

#[test]
#[ignore = "同一工具链和字体环境下手动对比两个版本的输出矩形摘要"]
fn compare_geometry_probe() {
    use super::random::*;
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    for seed in 0..1000 {
        let mut rng = Rng::seeded(9999 + seed);
        let root = tree(&mut rng, 0, &mut 0);
        let mut s = Stage::new(typesetter(), 1.5, [400.0, 300.0]);
        for w in [320.25, 510.0, 112.5, 320.25] {
            s.vp[0] = w;
            s.show(0.0, true, |ui| view(&root, ui));
            for i in 0..s.e.rows().len() {
                let r = s.e.out(i);
                [r.x, r.y, r.width, r.height].map(f32::to_bits).hash(&mut hash);
            }
        }
    }
    println!("digest {}", hash.finish());
}

#[test]
#[ignore = "视口改变或切换样式时，写表与求解合计"]
fn rewrite_probe() {
    static ROOT: Skin = row().w_full().h(20.0);
    static A: Skin = block().share(20.0, 1.0).min_w(0.0);
    static B: Skin = block().share(21.0, 1.0).min_w(0.0);
    for n in [4, 32, 512] {
        for name in ["stable", "replace", "mixed"] {
            let mut s = Stage::new(typesetter(), 1.0, [400.0, 300.0]);
            let mut samples = [0; 11];
            let count = 32768 / n;
            for sample in &mut samples {
                let start = std::time::Instant::now();
                for k in 0..count {
                    s.e.write(0.0, true, |ui| ui.node(&ROOT, 0, |ui| {
                        for i in 1..=n {
                            let change = name == "replace" || (name == "mixed" && i == n);
                            ui.leaf(if change && k % 2 == 1 { &B } else { &A }, i);
                        }
                    }));
                    let w = (n * 30 + k % 2) as f32;
                    assert_eq!(s.e.solve(Size::new(Room::Exact(Px(w)), Room::Exact(Px(300.0)))).width, w);
                }
                *sample = start.elapsed().as_nanos() / count as u128;
            }
            samples.sort_unstable();
            println!("{n:3} {name:7} {} ns", samples[5]);
        }
    }
}

#[test]
fn uniform_rows_match_general_flex() {
    static ROOT: Skin = row().w_full().h(17.5).gap(1.3).pad(0.25);
    static SHARED: Skin = block().share(11.23, 1.0).min_w(0.0);
    static FIXED: Skin = block().w(6.7).fixed();
    // 冗余的交叉轴下限使对照组强制进入通用路径。
    static SHARED_REF: Skin = SHARED.min_h(0.0);
    static FIXED_REF: Skin = FIXED.min_h(0.0);
    static LIMIT: Skin = SHARED.max_w(20.0);
    let stage = || Stage::new(typesetter(), 1.5, [400.0, 300.0]);
    let (mut a, mut b) = (stage(), stage());
    for n in [1, 4, 37, 129] {
        for (skin, reference) in [(&SHARED, &SHARED_REF), (&FIXED, &FIXED_REF)] {
            for w in [0.0, 24.5, 5000.25, 301.0, 45.2] {
                for (s, style) in [(&mut a, skin), (&mut b, reference)] {
                    s.vp[0] = w;
                    s.show(0.0, true, |ui| ui.node(&ROOT, 0, |ui| {
                        for i in 1..=n {
                            ui.leaf(if i == n && w == 301.0 { &LIMIT } else { style }, i);
                        }
                    }));
                }
                assert_eq!(super::differ(&a.e, &b.e), None, "n={n}, w={w}");
            }
        }
    }
}

#[test]
fn stack_animation_matches_two_pass() {
    static STACK: Skin = col().w(300.0).gap(1.3);
    static REFERENCE: Skin = STACK.min_h(0.0);
    static FOLD: Skin = block().smooth();
    static BODY: Skin = block().h(122.6);
    static CELL: Skin = block().h(12.7);
    for scale in [1.0, 1.5, 3.0] {
        let stage = || Stage::new(typesetter(), scale, [400.0, 1000.0]);
        let (mut a, mut b) = (stage(), stage());
        for (start, open) in [(0.0, false), (1.0, true), (1.1, false), (2.0, true)] {
            for (s, root) in [(&mut a, &STACK), (&mut b, &REFERENCE)] {
                s.show(start, start == 0.0, |ui| ui.node(root, 0, |ui| {
                    ui.leaf(&CELL, 1);
                    ui.fold(&FOLD, 2, open, |ui| ui.leaf(&BODY, 0));
                    for i in 3..40 {
                        ui.leaf(&CELL, i);
                    }
                }));
            }
            for frame in 1..=if start == 1.0 { 11 } else { 80 } {
                let now = start + frame as f64 / 120.0;
                a.step(now);
                b.step(now);
                assert_eq!(a.e.unsnapped(), b.e.unsnapped(), "scale={scale} t={now}");
                assert_eq!(super::differ(&a.e, &b.e), None, "scale={scale} t={now}");
                for i in 0..a.e.rows().len() {
                    assert_eq!(a.e.part(i), b.e.part(i), "scale={scale} t={now} row={i}");
                }
            }
        }
    }
}

#[test]
#[ignore = "混排与列表连续变宽，以及逐帧追加文字或改变一行高度"]
fn flow_probe() {
    static ROW: Skin = row().w_full().h(32.0).gap(2.0);
    static COL: Skin = col().w_full().gap(2.0);
    static BUTTON: Skin = block().w(16.0).fixed();
    static INPUT: Skin = block().grow().min_w(0.0);
    static SHARE: Skin = block().share(12.5, 1.0).min_w(0.0);
    static CELL: Skin = block().h(24.0);
    static TALL: Skin = block().h(31.5);
    static LABEL: Skin = block();
    let words = "Silky layout, 中文换行 ".repeat(8);
    let ends: Vec<_> = words.char_indices().map(|(i, _)| i).collect();
    for n in [3, 32, 512] {
        for name in ["one", "shares", "list", "update", "stream", "fresh"] {
            let mut s = Stage::new(typesetter(), 1.0, [400.0, 300.0]);
            let rewrite = matches!(name, "update" | "stream" | "fresh");
            let count = if matches!(name, "stream" | "fresh") { 128 } else { 32768 / n };
            let mut samples = [0; 11];
            for (round, sample) in samples.iter_mut().enumerate() {
                let unique = format!("{n:03}{round:02} {words}");
                let start = std::time::Instant::now();
                for k in 0..count {
                    if k == 0 || rewrite {
                        s.e.write(0.0, true, |ui| {
                            let root = if matches!(name, "one" | "shares") { &ROW } else { &COL };
                            ui.node(root, 0, |ui| {
                                for i in 1..=n {
                                    match name {
                                        "fresh" if i == n => ui.text(&LABEL, &super::random::T1, &unique[..6 + ends[k as usize]]),
                                        "stream" if i == n => ui.text(&LABEL, &super::random::T1, &words[..ends[k as usize]]),
                                        "one" => ui.leaf(if i == n / 2 + 1 { &INPUT } else { &BUTTON }, i),
                                        "shares" => ui.leaf(if i % 2 == 0 { &SHARE } else { &BUTTON }, i),
                                        "update" if i == n / 2 && k % 2 == 1 => ui.leaf(&TALL, i),
                                        _ => ui.leaf(&CELL, i),
                                    }
                                }
                            });
                        });
                    }
                    let w = if rewrite { 320.0 } else { (n * 24 + k % 2) as f32 };
                    assert_eq!(s.e.solve(Size::new(Room::Exact(Px(w)), Room::Exact(Px(300.0)))).width, w);
                }
                *sample = start.elapsed().as_nanos() / count as u128;
            }
            samples.sort_unstable();
            println!("{n:3} {name:7} {} ns", samples[5]);
        }
    }
}

#[test]
fn mixed_layout_matches_general_during_resize_and_edits() {
    static ROW: Skin = row().w_full().h(32.0).gap(1.3).pad(0.25);
    static COL: Skin = col().w_full().gap(2.7).pad(1.25);
    static FIX: Skin = block().w(16.1).fixed();
    static FLEX: Skin = block().share(23.7, 1.0).min_w(0.0);
    static ZERO: Skin = block().grow().min_w(0.0);
    static CELL: Skin = block().h(13.7);
    static LABEL: Skin = block();
    static INNER: Skin = row().h(28.1);
    static LIMIT: Skin = FLEX.max_w(60.0);
    static FIX_REF: Skin = FIX.min_h(0.0);
    static CELL_REF: Skin = CELL.min_h(0.0);
    let stage = || Stage::new(typesetter(), 1.5, [400.0, 300.0]);
    let (mut a, mut b) = (stage(), stage());
    for step in 0..100 {
        let w = [0.0, 17.0, 40.5, 75.0, 112.3, 310.8, 800.0][step % 7];
        let text = ["Silky", "中文换行 mixed words", "אבג", ""][step % 4];
        for (s, reference) in [(&mut a, false), (&mut b, true)] {
            s.vp[0] = w;
            s.show(0.0, true, |ui| {
                let column = step % 20 >= 10;
                ui.node(if column { &COL } else { &ROW }, 0, |ui| {
                    if column {
                        ui.leaf(if reference { &CELL_REF } else { &CELL }, 1);
                        ui.text_key(&LABEL, &super::random::T1, text, 2);
                        ui.node(&INNER, 3, |ui| ui.text(&FLEX, &super::random::T1, text));
                        if step % 3 != 0 {
                            ui.leaf(&CELL, 4);
                        }
                    } else {
                        ui.leaf(if reference { &FIX_REF } else { &FIX }, 1);
                        ui.text_key(if step % 3 == 0 { &ZERO } else { &FLEX }, &super::random::T1, text, 2);
                        if step % 2 == 0 {
                            ui.leaf(if step % 6 == 0 { &LIMIT } else { &FLEX }, 3);
                        }
                        ui.leaf(&FIX, 4);
                    }
                });
            });
        }
        assert_eq!(super::differ(&a.e, &b.e), None, "step={step} w={w}");
    }
}

#[test]
#[ignore = "批量位移动画与兄弟重排，单线程 release 下比较中位耗时"]
fn queue_probe() {
    static ROOT: Skin = col().w_full();
    static CELL: Skin = block().h(12.0).slide(1.0, crate::Curve::LINEAR);
    for n in [32u64, 512, 4096, 16384] {
        for mode in ["tick", "duplicate", "unique"] {
            let mut s = Stage::new(typesetter(), 1.0, [400.0, 300.0]);
            let write = |s: &mut Stage, flip: bool| {
                s.e.write(0.0, false, |ui| {
                    ui.node(&ROOT, 0, |ui| {
                        for i in 1..=n {
                            let key = match mode {
                                "tick" => i,
                                _ if i == 1 && flip => n + 1,
                                "duplicate" => 1,
                                _ => i,
                            };
                            ui.node(&CELL, key, |ui| {
                                if mode == "tick" && flip {
                                    ui.shift(20.0, 0.0);
                                }
                            });
                        }
                    });
                });
            };
            write(&mut s, false);
            s.e.begun();
            write(&mut s, true);
            let mut samples = [0; 31];
            for (k, sample) in samples.iter_mut().enumerate() {
                let start = std::time::Instant::now();
                if mode == "tick" {
                    assert!(s.e.tick((k + 1) as f64 / 100.0).more);
                } else {
                    write(&mut s, k % 2 != 0);
                }
                *sample = start.elapsed().as_nanos();
            }
            samples[3..].sort_unstable();
            println!("{n:5} {mode:9} {} ns", samples[17]);
        }
    }
}

#[test]
#[ignore = "固定拓扑的普通叶子位移，比较重写与按槽更新"]
fn sparse_shift_probe() {
    use super::stage::differ;
    use crate::ui::Ui;
    static ROOT: Skin = col().w_full();
    static CELL: Skin = block().h(8.0).fill(crate::Ink(1));
    for n in [64usize, 1024, 16384] {
        for changed in [1, n / 16, n] {
            let view = |x: f32| move |ui: &mut Ui<()>| {
                ui.node(&ROOT, 0, |ui| {
                    for i in 0..n {
                        ui.node(&CELL, i as u64, |ui| {
                            if i % (n / changed) == 0 {
                                ui.shift(x, 0.0);
                            }
                        });
                    }
                });
            };
            let init = || {
                let mut s = Stage::new(typesetter(), 1.0, [400.0, 300.0]);
                s.show(0.0, true, view(0.0));
                s.e.begun();
                s
            };
            let (mut full, mut patch) = (init(), init());
            let slots: Vec<_> = (0..n).step_by(n / changed).map(|i| patch.e.slot_of(i + 1)).collect();
            let update = |s: &mut Stage, direct: bool, x: f32| {
                s.e.layer.borrow_mut().dirt.clear();
                if direct {
                    for &at in &slots {
                        s.e.probe_shift_leaf(at, x);
                    }
                    s.step(0.0);
                } else {
                    s.show(0.0, true, view(x));
                }
            };
            for x in [1.0, -0.25, 0.0, 2.0] {
                update(&mut full, false, x);
                update(&mut patch, true, x);
                assert_eq!(differ(&full.e, &patch.e), None);
            }
            for base in [0.0, 1.0] {
                let mut times = [[0u128; 15]; 2];
                let count = (32768 / n).max(8);
                for round in 0..15 {
                    for k in 0..2 {
                        let j = (round + k) % 2;
                        let s = if j == 0 { &mut full } else { &mut patch };
                        let start = std::time::Instant::now();
                        for frame in 0..count {
                            update(s, j == 1, std::hint::black_box(base + (frame % 2) as f32));
                        }
                        times[j][round] = start.elapsed().as_nanos() / count as u128;
                    }
                }
                let [a, b] = times.map(|mut t| { t.sort_unstable(); t[7] });
                assert_eq!(differ(&full.e, &patch.e), None);
                println!("rows={n} changed={changed} base={base} full={a}ns patch={b}ns");
            }
        }
    }
}
