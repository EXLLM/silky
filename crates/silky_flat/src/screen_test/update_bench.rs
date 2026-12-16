//! cargo test --release -p silky_flat --lib compare_update_paths -- --ignored --nocapture
//! 另设 SILKY_FRAME_STATS=1 可分段计时。驱动插桩会改变整帧耗时。
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Path { Rewrite, Split, Patch, Both }

impl Path {
    fn split(self) -> bool { matches!(self, Self::Split | Self::Both) }
    fn patch(self) -> bool { matches!(self, Self::Patch | Self::Both) }
}

struct Scene {
    child: Flat<Scene>,
    path: Path,
    rows: usize,
    x: f32,
    handle: Cell<Option<PoseHandle>>,
    writes: Cell<usize>,
    clicks: usize,
    paused: Cell<bool>,
}

static PAGE: Skin = col().full();
static DOT: Skin = block().abs(0.0, 0.0).size(2.0, 2.0).fill(Ink(1));
static BUTTON: Skin = block().size(24.0, 24.0).fill(Ink(1));
static LAYER: Skin = block().abs(0.0, 0.0).size(128.0, 32.0);

fn background(s: &Scene, ui: &mut Pen<Scene>) {
    for i in 0..s.rows {
        ui.node(&DOT, 10 + i as u64, |ui| {
            ui.shift(3.0 * (i % 128) as f32, 40.0 + 3.0 * (i / 128) as f32);
        });
    }
}

fn root(s: &Scene, ui: &mut Pen<Scene>) {
    ui.node(&PAGE, 0, |ui| {
        if s.path.split() { background(s, ui); }
        ui.view(if s.path.split() { &LAYER } else { &PAGE }, 1, &s.child);
    });
}

fn child(s: &Scene, ui: &mut Pen<Scene>) {
    s.writes.set(s.writes.get() + 1);
    ui.node(&PAGE, 0, |ui| {
        if !s.path.split() { background(s, ui); }
        ui.node(&BUTTON, 1, |ui| {
            ui.shift(s.x, 0.0);
            s.handle.set(Some(ui.bind_pose()));
            ui.on_press(|w, _| w.clicks += 1);
        });
    });
}

fn palette(e: &mut Engine<Scene>, _: &Scene) {
    e.set_palette(&[hex_rgb(0xff0000).into()]);
}

fn run(path: Path, rows: usize) -> Vec<u8> {
    let h = Headless::launch(Size::new(Px(384.0), Px(160.0)), 1.0, Duration::from_millis(5), move |rt| {
        rt.open(PaneOptions::default(), |fx| {
            let table = FlatView::filling(fx.typesetter(), palette, child);
            let engine = Rc::downgrade(table.engine());
            table.stepping(move |s, ticking, _| {
                if !ticking || s.paused.get() { return Step { rewrite: false, more: true }; }
                s.x = 60.0 - s.x;
                if path.patch() {
                    let u = PoseUpdate { handle: s.handle.get().unwrap(), shift: [s.x, 0.0], opacity: 1.0 };
                    assert!(engine.upgrade().unwrap().borrow_mut().try_update_poses(&[u]));
                }
                Step { rewrite: !path.patch(), more: true }
            });
            let s = Scene { child: table, path, rows, x: 0.0, handle: Cell::new(None), writes: Cell::new(0), clicks: 0, paused: Cell::new(false) };
            (s, Screen::new(FlatView::filling(fx.typesetter(), palette, root)))
        }).unwrap();
    });
    for _ in 0..21 { h.force_frame(); }
    h.screenshot().expect("需要离屏设备");
    let detailed = std::env::var_os("SILKY_FRAME_STATS").is_some();
    if detailed { let _ = h.take_stats(); }
    let mut samples = Vec::with_capacity(200);
    h.look(|s: &Scene| s.writes.set(0));
    for _ in 0..200 {
        let t = std::time::Instant::now();
        h.force_frame();
        samples.push(t.elapsed().as_nanos());
    }
    samples.sort_unstable();
    let writes = h.look(|s: &Scene| s.writes.get());
    eprintln!("{rows} {path:?} writes={writes} p50={}ns p95={}ns", samples[99], samples[189]);
    assert_eq!(writes, if path.patch() { 0 } else { 200 });
    if detailed { eprintln!("{}", h.take_stats()); }
    // 另采样，避免计时插桩影响上面的整帧分位数。
    let stats = crate::profile::measure_writes(|| {
        for _ in 0..50 { h.force_frame(); }
    });
    eprintln!("rows/frame={}", stats.rows / 50);
    assert_eq!(stats.rows, if path.patch() { 0 } else if path.split() { 100 } else { 50 * (rows + 2) });
    let mut pixels = Vec::new();
    for _ in 0..2 {
        let x = h.look(|s: &Scene| s.x);
        let (w, _, data) = h.screenshot().unwrap();
        let at = (10 * w as usize + x as usize + 10) * 4;
        assert_eq!(&data[at..at+3], &[255, 0, 0]);
        if rows > 0 {
            let dot = ((40 + 3 * ((rows - 1) / 128)) * w as usize + 3 * ((rows - 1) % 128)) * 4;
            assert_eq!(&data[dot..dot + 3], &[255, 0, 0]);
        }
        h.look(|s: &Scene| s.paused.set(true));
        assert_eq!(h.verify(0).unwrap().0, 0);
        pixels.extend(data);
        h.look(|s: &Scene| s.paused.set(false));
        h.force_frame();
        assert_ne!(x, h.look(|s: &Scene| s.x));
    }
    h.look(|s: &Scene| s.paused.set(true));
    let x = h.look(|s: &Scene| s.x);
    h.click(70.0 - x, 10.0);
    assert_eq!(h.look(|s: &Scene| s.clicks), 0);
    h.click(h.look(|s: &Scene| s.x) + 10.0, 10.0);
    assert_eq!(h.look(|s: &Scene| s.clicks), 1);
    pixels
}

#[test]
#[ignore = "离屏性能对照"]
fn compare_update_paths() {
    let _gpu = crate::check::gpu();
    Headless::with_virtual_time(|| {
        for rows in [0, 256, 4096] {
            let reference = run(Path::Rewrite, rows);
            for path in [Path::Split, Path::Patch, Path::Both] {
                assert!(reference == run(path, rows), "{path:?} 像素不同");
            }
        }
    });
}

use crate::renderer::present_bench::{Mode, counts, simulate};

struct Moving {
    size: [f32; 2],
    frame: usize,
    handle: Cell<Option<PoseHandle>>,
    paused: Cell<bool>,
}

impl Moving {
    fn pose(&self) -> ([f32; 2], f32) {
        let x = (self.frame * 23) % 400;
        ([if self.size[0] < 1920.0 { x as f32 } else { 0.0 }, 0.0], 0.33 + (self.frame % 7) as f32 * 0.09)
    }
}

fn moving(s: &Moving, ui: &mut Pen<Moving>) {
    ui.node(&PAGE, 0, |ui| {
        for i in 0..4096 {
            ui.node(&DOT, 10 + i as u64, |ui| {
                ui.shift(14.0 * (i % 128) as f32, 40.0 + 31.0 * (i / 128) as f32);
            });
        }
        let skin = ui.styled(block().abs(0.0, 0.0).size(s.size[0], s.size[1]).fill(Ink(2)));
        ui.node(skin, 1, |ui| {
            let ([x, y], opacity) = s.pose();
            ui.shift(x, y);
            ui.opacity(opacity);
            s.handle.set(Some(ui.bind_pose()));
        });
    });
}

fn present_run(size: [f32; 2], mode: Mode, reference: &mut Vec<Vec<u8>>) {
    let h = Headless::launch(Size::new(Px(1920.0), Px(1080.0)), 1.0, Duration::from_millis(5), move |rt| {
        rt.open(PaneOptions::default(), |fx| {
            let table = FlatView::filling(fx.typesetter(), |e, _| e.set_palette(&[hex_rgb(0x124578).into(), hex_rgb(0xe1a46c).into()]), moving);
            let engine = Rc::downgrade(table.engine());
            table.stepping(move |s, ticking, _| {
                if ticking && !s.paused.get() {
                    s.frame += 1;
                    let (shift, opacity) = s.pose();
                    let u = PoseUpdate { handle: s.handle.get().unwrap(), shift, opacity };
                    assert!(engine.upgrade().unwrap().borrow_mut().try_update_poses(&[u]));
                }
                Step { rewrite: false, more: true }
            });
            (Moving { size, frame: 0, handle: Cell::new(None), paused: Cell::new(false) }, Screen::new(table))
        }).unwrap();
    });
    // 必须连续比较多于一轮的图像。每帧都 verify 会整屏刷新，盖掉缺历史的错误。
    for i in 0..8 {
        h.force_frame();
        let (_, _, pixels) = h.screenshot().unwrap();
        if mode == Mode::Full {
            if i > 0 { assert!(reference[i - 1] != pixels); }
            reference.push(pixels);
        } else {
            assert!(reference[i] == pixels, "{mode:?} frame={i}");
        }
    }
    let (device, _) = crate::renderer::current_gpu().unwrap();
    let wait = || { device.poll(wgpu::PollType::wait_indefinitely()).unwrap(); };
    for _ in 0..12 { h.force_frame(); }
    wait();
    let before = counts();
    let start = h.look(|s: &Moving| s.frame);
    let mut samples = Vec::new();
    for _ in 0..15 {
        let now = std::time::Instant::now();
        for _ in 0..8 { h.force_frame(); }
        wait();
        samples.push(now.elapsed().as_nanos() / 8);
    }
    let after = counts();
    assert_eq!(after.0 - before.0, 120);
    assert_eq!(h.look(|s: &Moving| s.frame) - start, 120);
    samples.sort_unstable();
    eprintln!("present {:?} {size:?} {mode:?} px/frame={} ns/frame={} samples={samples:?}", device.adapter_info().name, (after.1 - before.1) / 120, samples[7]);
    h.look(|s: &Moving| s.paused.set(true));
    assert_eq!(h.verify(0).unwrap().0, 0);
    h.resize(Size::new(Px(863.0), Px(613.0)), 1.0);
    for _ in 0..4 { h.force_frame(); }
    assert_eq!(h.screenshot().unwrap().0, 863);
    assert_eq!(h.verify(0).unwrap().0, 0);
}

#[test]
#[ignore = "三缓冲离屏呈现对照"]
fn compare_present_paths() {
    let _gpu = crate::check::gpu();
    Headless::with_virtual_time(|| {
        for size in [[24.0, 24.0], [800.0, 540.0], [1920.0, 1080.0]] {
            let mut reference = Vec::new();
            for mode in [Mode::Full, Mode::Copy, Mode::Repair, Mode::Merge] {
                simulate(mode, || present_run(size, mode, &mut reference));
            }
        }
    });
}
