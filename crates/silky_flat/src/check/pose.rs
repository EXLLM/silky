use super::stage::{Stage, differ, typesetter};
use crate::{Curve, Ink, PoseHandle, PoseUpdate, Skin, Ui, block, col};

static ROOT: Skin = col().w_full();
static CELL: Skin = block().h(8.0).fill(Ink(1));

fn stage() -> Stage {
    Stage::new(typesetter(), 1.0, [400.0, 300.0])
}

fn update(handle: PoseHandle, x: f32) -> PoseUpdate {
    PoseUpdate { handle, shift: [x, -x], opacity: 1.0 - x * 0.25 }
}

#[test]
fn pose_batches_reject_stale_and_unsupported_handles_atomically() {
    static MOVING: Skin = CELL.slide(0.2, Curve::LINEAR);
    let bind = |s: &mut Stage| {
        let mut handles = Vec::new();
        s.show(0.0, true, |ui| {
            handles.clear();
            ui.node(&ROOT, 0, |ui| {
                handles.push(ui.bind_pose());
                for (key, skin) in [&CELL, &MOVING].into_iter().enumerate() {
                    ui.node(skin, key as u64, |ui| handles.push(ui.bind_pose()));
                }
            });
        });
        handles
    };
    let mut s = stage();
    let foreign = bind(&mut stage())[1];
    let old = bind(&mut s)[1];
    let h = bind(&mut s);
    let good = update(h[1], 1.0);
    for bad in [update(old, 1.0), update(foreign, 1.0), update(h[0], 1.0), update(h[2], 1.0),
        PoseUpdate { opacity: 1.1, ..good }, PoseUpdate { shift: [f32::NAN, 0.0], ..good }] {
        assert!(!s.e.try_update_poses(&[good, bad]));
        assert_eq!(s.e.rows()[1].num, [0.0; 4]);
    }
    assert!(s.e.try_update_poses(&[good, update(h[1], 2.0)]));
    s.step(0.0);
    assert_eq!(s.e.rows()[1].num, [2.0, -2.0, 0.5, 0.0]);
    s.e.restart();
    assert!(!s.e.try_update_poses(&[good]));
    let renewed = bind(&mut s)[1];
    assert!(s.e.try_update_poses(&[update(renewed, 1.0)]));
    s.show(0.0, true, |ui| ui.leaf(&CELL, 20));
    assert!(!s.e.try_update_poses(&[update(renewed, 2.0)]));
}

fn view(ui: &mut Ui<()>, n: usize, stride: usize, x: f32, mut handles: Option<&mut Vec<PoseHandle>>) {
    ui.node(&ROOT, 0, |ui| {
        for i in 0..n {
            ui.node(&CELL, i as u64, |ui| {
                if i % stride == 0 {
                    ui.shift(x, -x);
                    ui.opacity(1.0 - x * 0.25);
                    if let Some(h) = &mut handles {
                        h.push(ui.bind_pose());
                    }
                }
            });
        }
    });
}

fn compare(n: usize, k: usize, bench: bool) {
    let (mut full, mut bound) = (stage(), stage());
    let stride = n / k;
    let mut handles = Vec::new();
    full.show(0.0, true, |ui| view(ui, n, stride, 0.0, None));
    bound.show(0.0, true, |ui| {
        handles.clear();
        view(ui, n, stride, 0.0, Some(&mut handles));
    });
    full.e.begun();
    bound.e.begun();
    assert_eq!(handles.len(), k);
    let mut batch = Vec::with_capacity(k);
    let mut run = |s: &mut Stage, direct: bool, x: f32| {
        s.e.layer.borrow_mut().dirt.clear();
        if direct {
            batch.clear();
            batch.extend(handles.iter().map(|&h| update(h, x)));
            assert!(s.e.try_update_poses(&batch));
            s.step(0.0);
        } else {
            s.show(0.0, true, |ui| view(ui, n, stride, x, None));
        }
    };
    for x in [1.0, 4.0, 0.0, 0.5, 2.0] {
        run(&mut full, false, x);
        run(&mut bound, true, x);
        assert_eq!(differ(&full.e, &bound.e), None);
    }
    if !bench {
        return;
    }
    let mut times = [[0u128; 15]; 2];
    for round in 0..15 {
        for turn in 0..2 {
            let j = (round + turn) % 2;
            let s = if j == 0 { &mut full } else { &mut bound };
            let count = (32768 / if j == 0 { n } else { k }).clamp(8, 4096);
            let start = std::time::Instant::now();
            for frame in 0..count {
                run(s, j == 1, std::hint::black_box((frame % 2) as f32));
            }
            times[j][round] = start.elapsed().as_nanos() / count as u128;
        }
    }
    assert_eq!(differ(&full.e, &bound.e), None);
    let [a, b] = times.map(|mut t| { t.sort_unstable(); t[7] });
    println!("rows={n} changed={k} full={a}ns bound={b}ns");
}

#[test]
fn bound_poses_match_full_write() {
    for k in [1, 16, 64, 256] {
        compare(256, k, false);
    }
}

#[test]
#[ignore = "完整写表与实际位移绑定，含批次填充和校验"]
fn pose_binding_probe() {
    for n in [64, 1024, 16384] {
        for k in [1, n / 16, n] {
            compare(n, k, true);
        }
    }
}

#[test]
fn rejected_slide_uses_normal_animation() {
    static MOVING: Skin = CELL.slide(1.0, Curve::LINEAR);
    let mut s = stage();
    let handle = std::cell::Cell::new(None);
    let handle_ref = &handle;
    let draw = |x| move |ui: &mut Ui<()>| {
        ui.node(&ROOT, 0, |ui| ui.node(&MOVING, 1, |ui| {
            ui.shift(x, 0.0);
            handle_ref.set(Some(ui.bind_pose()));
        }));
    };
    s.show(0.0, true, draw(0.0));
    s.e.begun();
    let u = PoseUpdate { handle: handle.get().unwrap(), shift: [20.0, 0.0], opacity: 1.0 };
    if !s.e.try_update_poses(&[u]) {
        s.show(0.0, false, draw(20.0));
    }
    assert!(s.step(0.5));
    let slot = s.e.slot_of(1) as usize;
    let x = s.e.layer.borrow().nodes[slot].shift[0];
    assert!((x - 10.0).abs() < 0.01, "{x}");
    assert!(!s.step(1.5));
    assert_eq!(s.e.layer.borrow().nodes[slot].shift[0], 20.0);
}

#[test]
fn nested_group_bindings_match_rewrite_and_detach() {
    static OUTER: Skin = block().size(120.0, 40.0).hidden();
    static INNER: Skin = block().size(150.0, 32.0).hidden();
    let draw = |s: &mut Stage, bind: bool, x: f32, y: f32| {
        let mut handles = Vec::new();
        s.show(0.0, true, |ui| {
            handles.clear();
            ui.node(&OUTER, 0, |ui| {
                ui.shift(x, -x);
                ui.opacity(1.0 - x * 0.25);
                ui.node(&INNER, 1, |ui| {
                    ui.shift(y, -y);
                    ui.opacity(1.0 - y * 0.25);
                    if bind {
                        handles.push(ui.bind_group_pose());
                    }
                    ui.leaf(&CELL, 2);
                });
                if bind {
                    handles.push(ui.bind_group_pose());
                }
                ui.leaf(&CELL, 3);
            });
        });
        handles
    };
    let (mut full, mut bound) = (stage(), stage());
    draw(&mut bound, false, 0.0, 0.0);
    let handles = draw(&mut bound, true, 0.0, 0.0);
    let group = |s: &Stage, i| s.e.layer.borrow().nodes[s.e.slot_of(i) as usize].group;
    let groups = [group(&bound, 0), group(&bound, 1)];
    assert_ne!(groups[0], 0.0);
    assert_ne!(groups[1], 0.0);
    assert_ne!(groups[0], groups[1]);
    let before = (bound.e.computed, bound.e.emitted);
    for (x, y) in [(2.0, 0.0), (1.0, 1.0), (0.0, 2.0), (4.0, 1.0), (0.0, 0.0)] {
        draw(&mut full, false, x, y);
        bound.e.layer.borrow_mut().dirt.clear();
        assert!(bound.e.try_update_poses(&[update(handles[0], y), update(handles[1], x)]));
        bound.step(0.0);
        assert_eq!(differ(&full.e, &bound.e), None);
        assert_eq!([group(&bound, 0), group(&bound, 1)], groups);
        assert_eq!(before, (bound.e.computed, bound.e.emitted));
        let layer = bound.e.layer.borrow();
        assert!(layer.dirt.nodes.is_empty() && layer.dirt.insts.is_empty());
        assert!(!layer.dirt.runs.is_empty());
    }
    draw(&mut bound, false, 0.0, 0.0);
    assert_eq!(group(&bound, 2), 0.0);
    assert!(!bound.e.try_update_poses(&[update(handles[1], 1.0)]));
    assert_eq!(differ(&full.e, &bound.e), None);
}

#[test]
#[ignore = "移动整组，对比重写、单个变换组和多组裁切"]
fn group_pose_probe() {
    static CLIP: Skin = block().h(8.0).hidden();
    for n in [64usize, 1024, 16384] {
        for clips in [false, true] {
            let (mut full, mut bound) = (stage(), stage());
            let handle = std::cell::Cell::new(None);
            let draw = |s: &mut Stage, bind: bool, x: f32| {
                s.show(0.0, true, |ui| ui.node(&ROOT, 0, |ui| {
                    ui.shift(x, -x);
                    ui.opacity(1.0 - x * 0.25);
                    if bind {
                        handle.set(Some(ui.bind_group_pose()));
                    }
                    for i in 0..n {
                        ui.node(if clips { &CLIP } else { &CELL }, i as u64, |ui| {
                            if clips {
                                ui.leaf(&CELL, 0);
                            }
                        });
                    }
                }));
            };
            draw(&mut full, false, 0.0);
            draw(&mut bound, true, 0.0);
            let handle = handle.get().unwrap();
            let mut times = [[0u128; 11]; 2];
            for round in 0..11 {
                for turn in 0..2 {
                    let j = (round + turn) % 2;
                    let count = if j == 1 && !clips { 4096 } else { (16384 / n).max(6) };
                    let s = if j == 0 { &mut full } else { &mut bound };
                    let start = std::time::Instant::now();
                    for frame in 0..count {
                        s.e.layer.borrow_mut().dirt.clear();
                        let x = std::hint::black_box(1.0 + (frame % 2) as f32);
                        if j == 0 {
                            draw(s, false, x);
                        } else {
                            assert!(s.e.try_update_poses(&[update(handle, x)]));
                            s.step(0.0);
                        }
                    }
                    times[j][round] = start.elapsed().as_nanos() / count as u128;
                }
            }
            assert_eq!(differ(&full.e, &bound.e), None);
            let [a, b] = times.map(|mut t| { t.sort_unstable(); t[5] });
            println!("items={n} clips={clips} full={a}ns group={b}ns");
        }
    }
}

#[test]
fn local_clips_follow_one_group_record() {
    static CLIP: Skin = block().h(8.25).hidden();
    static OUTER: Skin = ROOT.hidden();
    let draw = |s: &mut Stage, bind: bool, outer: bool, x: f32| {
        let mut handle = None;
        s.show(0.0, true, |ui| {
            ui.node(if outer { &OUTER } else { &ROOT }, 0, |ui| {
                ui.shift(x, -x);
                ui.opacity(1.0 - x * 0.25);
                if bind {
                    handle = Some(ui.bind_group_pose());
                }
                for i in 0..128 {
                    ui.node(&CLIP, i, |ui| {
                        ui.leaf(&CELL, 0);
                        ui.leaf(&CELL, 1);
                    });
                }
            });
        });
        handle
    };
    let make = || Stage::new(typesetter(), 1.5, [400.0, 300.0]);
    let (mut full, mut bound) = (make(), make());
    for outer in [false, true, false] {
        let handle = draw(&mut bound, true, outer, 0.0).unwrap();
        for x in [0.375, 1.33333, 2.75, 0.0] {
            draw(&mut full, false, outer, x);
            bound.e.layer.borrow_mut().dirt.clear();
            assert!(bound.e.try_update_poses(&[update(handle, x)]));
            bound.step(0.0);
            assert_eq!(differ(&full.e, &bound.e), None);
            let layer = bound.e.layer.borrow();
            if !outer {
                assert_eq!(layer.dirt.clips.len(), 1);
                assert_eq!(layer.dirt.runs.len(), 1);
                assert!(layer.dirt.nodes.is_empty());
            } else {
                assert!(layer.dirt.clips.len() > 1);
            }
        }
    }
}
