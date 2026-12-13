//! 没有窗口的平台：界面画到离屏的图上，事件由调用方直接注入、帧由调用方一帧一帧地要。
//!
//! 用来量耗时（app/examples/bench.rs）和做整窗的回归测试（增量画出来的与从头重建画出来的逐像素对照），不碰显示服务器。
//! 定时器和动画默认按真实时间走，成本测试可以按固定时间驱动。

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use futures::channel::oneshot;

use super::*;
use crate::run::RtCell;
use crate::executor::LocalExecutor;
use crate::input::*;
use crate::{Fx, Post, Rt};

struct VirtualClock {
    now: Instant,
    next_frame: Instant,
    timers: Vec<(Instant, Box<dyn FnOnce()>)>,
}

thread_local! {
    static CLOCK: RefCell<Option<VirtualClock>> = const { RefCell::new(None) };
}

pub(crate) fn virtual_time() -> Option<Instant> {
    CLOCK.with_borrow(|clock| clock.as_ref().map(|clock| clock.now))
}

pub(crate) fn virtual_timer(at: Instant, wake: impl FnOnce() + 'static) {
    CLOCK.with_borrow_mut(|clock| clock.as_mut().expect("需要离屏虚拟时钟").timers.push((at, Box::new(wake))));
}

struct State {
    size: Cell<Size<Px>>,
    scale: Cell<f32>,
    refresh: Cell<Duration>,
    handler: RefCell<Option<Box<dyn PaneEvents>>>,
    frame_pending: Cell<bool>,
    cursor: Cell<CursorKind>,
}

impl State {
    fn with_handler<R>(&self, f: impl FnOnce(&mut dyn PaneEvents) -> R) -> Option<R> {
        call_slot(&self.handler, |h| f(h))
    }
}

struct HeadlessWindow(Rc<State>);

impl NativePane for HeadlessWindow {
    fn target(&self) -> Option<Arc<dyn WindowTarget>> {
        None
    }
    fn offscreen(&self) -> bool {
        true
    }
    fn logical_size(&self) -> Size<Px> {
        self.0.size.get()
    }
    fn device_size(&self) -> [u32; 2] {
        let (s, k) = (self.0.size.get(), self.0.scale.get());
        [(s.width.0 * k).round().max(1.0) as u32, (s.height.0 * k).round().max(1.0) as u32]
    }
    fn scale_factor(&self) -> f32 {
        self.0.scale.get()
    }
    fn is_active(&self) -> bool {
        true
    }
    fn request_frame(&self) {
        self.0.frame_pending.set(true);
    }
    fn frame_interval(&self) -> Option<Duration> {
        Some(self.0.refresh.get())
    }
    fn set_cursor(&self, cursor: CursorKind) {
        self.0.cursor.set(cursor);
    }
    fn update_ime(&self, _enabled: bool, _area: Option<Rect<Px>>) {}
    fn set_title(&self, _title: &str) {}
    fn set_handler(&self, handler: Box<dyn PaneEvents>) {
        *self.0.handler.borrow_mut() = Some(handler);
    }
}

struct HeadlessPlatform {
    state: Rc<State>,
    clipboard: RefCell<Option<String>>,
}

impl Platform for HeadlessPlatform {
    fn run(&self, on_launch: Box<dyn FnOnce()>) {
        on_launch();
    }
    fn quit(&self) {}
    /// 没有事件循环可叫醒：前台任务由 pump 跑
    fn waker(&self) -> Wake {
        Arc::new(|| {})
    }
    fn set_on_wake(&self, _f: Box<dyn FnMut()>) {}
    fn open_pane(&self, _options: &PaneOptions) -> Result<Box<dyn NativePane>> {
        Ok(Box::new(HeadlessWindow(self.state.clone())))
    }
    fn font_sources(&self) -> FontSources {
        super::desktop::font_sources()
    }
    fn gpu_backends(&self) -> wgpu::Backends {
        wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY)
    }
    fn clipboard_text(&self) -> Option<String> {
        self.clipboard.borrow().clone()
    }
    fn set_clipboard_text(&self, text: String) {
        *self.clipboard.borrow_mut() = Some(text);
    }
    fn open_url(&self, _url: &str) {}
    fn open_file(&self, _path: &Path) -> bool {
        false
    }
    fn pick(&self, _what: Pick, _title: Str) -> crate::PathPick {
        let (tx, rx) = oneshot::channel();
        tx.send(Ok(None)).ok();
        rx.into()
    }
}

/// 一个没有窗口的应用。析构时不退出进程
pub struct Headless {
    app: Rc<RtCell>,
    fg: LocalExecutor,
    state: Rc<State>,
}

/// 显卡放在线程局部里，留到线程退出时再放的话 wgpu 那边的线程局部已经没了，会 panic
impl Drop for Headless {
    fn drop(&mut self) {
        crate::pane::release_gpu();
    }
}

impl Headless {
    /// 本线程内按固定时间驱动离屏窗口和前台定时器。不要跨这次调用保留窗口或任务。
    pub fn with_virtual_time<R>(f: impl FnOnce() -> R) -> R {
        struct ResetClock(Option<Instant>);
        impl Drop for ResetClock {
            fn drop(&mut self) {
                CLOCK.set(None);
                crate::frame_clock::replace_last_replay(self.0);
            }
        }
        assert!(virtual_time().is_none(), "离屏虚拟时钟不能重入");
        let now = crate::ease::epoch();
        CLOCK.set(Some(VirtualClock { now, next_frame: now, timers: Vec::new() }));
        let _reset = ResetClock(crate::frame_clock::replace_last_replay(None));
        f()
    }

    fn advance_to(&self, until: Instant) {
        self.pump();
        loop {
            let due = CLOCK.with_borrow_mut(|clock| {
                let clock = clock.as_mut().expect("需要离屏虚拟时钟");
                let next = clock.timers.iter().enumerate().filter(|(_, (at, _))| *at <= until).min_by_key(|(_, (at, _))| *at);
                if let Some((i, (at, _))) = next {
                    clock.now = clock.now.max(*at);
                    Some(clock.timers.remove(i).1)
                } else {
                    clock.now = until;
                    None
                }
            });
            let Some(wake) = due else { return };
            wake();
            self.pump();
        }
    }

    fn run_virtual(&self, until: Instant) -> u32 {
        let period = self.state.refresh.get();
        let mut frames = 0;
        loop {
            let next = CLOCK.with_borrow_mut(|clock| {
                let clock = clock.as_mut().expect("需要离屏虚拟时钟");
                let at = clock.next_frame;
                if at < until {
                    clock.next_frame += period;
                    Some(at)
                } else {
                    None
                }
            });
            let Some(at) = next else { break };
            self.advance_to(at);
            frames += u32::from(self.frame());
        }
        self.advance_to(until);
        frames
    }

    /// 启动：launch 里照常 open_pane（只开一个）。size 为逻辑像素
    pub fn launch(size: Size<Px>, scale: f32, refresh: Duration, launch: impl FnOnce(&mut Rt)) -> Self {
        let state = Rc::new(State {
            size: Cell::new(size),
            scale: Cell::new(scale),
            refresh: Cell::new(refresh),
            handler: RefCell::new(None),
            frame_pending: Cell::new(false),
            cursor: Cell::new(CursorKind::Arrow),
        });
        let platform = Rc::new(HeadlessPlatform { state: state.clone(), clipboard: RefCell::new(None) });
        let app = Rt::new_cell(platform.clone());
        let fg = app.borrow().local().clone();
        fg.set_wake(platform.waker());
        app.borrow_mut().update(None, |rt, _| launch(rt));
        Self { app, fg, state }
    }

    /// 跑前台任务
    pub fn pump(&self) {
        self.fg.run_pending();
    }

    pub fn update<R>(&self, f: impl FnOnce(&mut Rt) -> R) -> R {
        self.app.borrow_mut().update(None, |rt, _| f(rt))
    }

    /// 借出窗口、拿着世界跑一段
    pub fn act<W: 'static, R>(&self, f: impl FnOnce(&mut W, &mut Fx<W>) -> R) -> R {
        self.app.borrow_mut().act(f).expect("世界还在、没被占用")
    }

    /// 只读地看世界
    pub fn look<W: 'static, R>(&self, f: impl FnOnce(&W) -> R) -> R {
        f(self.app.borrow().world().expect("世界还在、没被占用"))
    }

    pub fn post<W: 'static>(&self) -> Post<W> {
        self.app.borrow().post()
    }

    /// 界面要了下一帧
    pub fn frame_pending(&self) -> bool {
        self.state.frame_pending.get()
    }

    /// 出一帧（要过的话），返回出没出
    pub fn frame(&self) -> bool {
        if !self.state.frame_pending.replace(false) {
            return false;
        }
        self.state.with_handler(|h| h.frame());
        true
    }

    /// 不管要没要过，都出一帧
    pub fn force_frame(&self) {
        self.state.frame_pending.set(true);
        self.frame();
    }

    /// 与移动端按下时一样，检查触点是否直接开始按住拖动。
    pub fn touch_holds(&self, at: Point<Px>) -> bool {
        self.state.with_handler(|h| h.touch_holds(at)).unwrap_or(false)
    }

    pub fn input(&self, event: RawInput) {
        self.state.with_handler(|h| h.input(event));
    }

    /// 通过平台窗口访问当前焦点的输入法处理器。
    pub fn with_ime<R>(&self, f: impl FnOnce(&mut dyn ImeTarget) -> R) -> Option<R> {
        let mut f = Some(f);
        let mut result = None;
        self.state.with_handler(|h| h.with_ime(&mut |input| {
            result = Some(f.take().expect("输入法处理器只能调用一次")(input));
        }));
        result
    }

    pub fn mouse_move(&self, x: f32, y: f32) {
        self.input(RawInput::PointerMove(PointerMove { at: Point::new(Px(x), Px(y)), held: None, mods: Mods::default() }));
    }

    pub fn click(&self, x: f32, y: f32) {
        self.mouse_move(x, y);
        let p = Point::new(Px(x), Px(y));
        self.input(RawInput::PointerDown(PointerDown { button: Button::Left, at: p, mods: Mods::default(), clicks: 1 }));
        self.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: p, mods: Mods::default(), clicks: 1 }));
    }

    pub fn wheel(&self, x: f32, y: f32, dy: f32) {
        self.input(RawInput::Wheel(WheelInput {
            at: Point::new(Px(x), Px(y)),
            delta: WheelDelta::Px(Point::new(Px(0.0), Px(dy))),
            mods: Mods::default(),
            phase: TouchPhase::Moved,
            finger: None,
        }));
    }

    pub fn key(&self, key: &str, typed: Option<&str>) {
        let chord = Chord { mods: Mods::default(), key: key.to_owned(), text: typed.map(str::to_owned) };
        self.input(RawInput::KeyDown(KeyDown { chord }));
    }

    pub fn resize(&self, size: Size<Px>, scale: f32) {
        self.state.size.set(size);
        self.state.scale.set(scale);
        self.state.with_handler(|h| h.resize(size, scale));
    }

    /// 按刷新周期一帧一帧地走 d 这么久：到点的帧（要了的话）出一帧，其余时间跑前台任务。返回出了几帧
    pub fn run_for(&self, d: Duration) -> u32 {
        if let Some(now) = virtual_time() {
            return self.run_virtual(now + d);
        }
        let (start, period) = (Instant::now(), self.state.refresh.get());
        let mut next = start;
        let mut frames = 0;
        while start.elapsed() < d {
            self.pump();
            if Instant::now() >= next {
                frames += u32::from(self.frame());
                next = (next + period).max(Instant::now() - period);
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        frames
    }

    /// 走到 quiet 这么久没有再要帧为止（最多 max）。返回是不是安静下来了
    pub fn settle(&self, quiet: Duration, max: Duration) -> bool {
        if let Some(start) = virtual_time() {
            let (mut at, mut last) = (start, start);
            while at < start + max {
                at += self.state.refresh.get();
                if self.run_virtual(at) != 0 {
                    last = at;
                }
                if at - last >= quiet {
                    return true;
                }
            }
            return false;
        }
        let start = Instant::now();
        let mut last = start;
        while start.elapsed() < max {
            self.pump();
            if self.frame() {
                last = Instant::now();
            }
            if last.elapsed() > quiet {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    /// 最后一帧的画面：（宽, 高, RGBA）
    pub fn screenshot(&self) -> Result<(u32, u32, Vec<u8>)> {
        let (w, h, mut data) = self.app.borrow_mut().in_pane(|w, _| w.read_offscreen())?.ok_or_else(|| anyhow!("还没画过"))?;
        for p in data.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        Ok((w, h, data))
    }

    /// 有动画层还没落定：这时整个重画会把层的动画从当下重新起头，与接着放的本来就差一点，不能拿来对照
    pub fn layers_moving(&self) -> bool {
        self.app.borrow_mut().in_pane(|w, _| w.layers_moving()).unwrap_or(false)
    }

    /// 有按时间求值的动画层还没落定（滚动的层不算：它整个重画也还在那个位置，正好拿来对照）
    pub fn timed_layers_moving(&self) -> bool {
        self.app.borrow_mut().in_pane(|w, _| w.timed_layers_moving()).unwrap_or(false)
    }

    /// 此刻的画面与同一时刻从头整个重画的相比：差得超过 tolerance（8 位色阶）的像素数，与它们的范围 (x0, y0, x1, y1)。
    /// 增量画出来的该与整个重画的一样，不一样说明有片段该重画没重画
    pub fn verify(&self, tolerance: u8) -> Result<(usize, [u32; 4])> {
        let (w, _, a) = self.screenshot()?;
        crate::frame_clock::freeze(crate::frame_clock::last_replay());
        // 悬停这类要两帧才落定的，第二遍也画上
        for _ in 0..2 {
            self.app.borrow_mut().in_pane(|w, _| w.repaint_all())?;
            self.force_frame();
        }
        crate::frame_clock::freeze(None);
        let (_, _, b) = self.screenshot()?;
        let (mut n, mut r) = (0, [u32::MAX, u32::MAX, 0, 0]);
        for (i, (p, q)) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).enumerate() {
            if p.iter().zip(q).any(|(x, y)| x.abs_diff(*y) > tolerance) {
                n += 1;
                let (x, y) = (i as u32 % w, i as u32 / w);
                r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
            }
        }
        Ok((n, r))
    }

    /// 这段时间各阶段的耗时（要设 SILKY_FRAME_STATS），读完清零
    pub fn take_stats(&self) -> String {
        crate::renderer::profile::take()
    }

    pub fn cursor(&self) -> CursorKind {
        self.state.cursor.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FlatView, Ink, Screen, Skin, Timer, Type, Ui, block, col, hex_rgb, ty, wall_now};

    #[test]
    fn surface_rebuild_repaints_retained_glyphs() -> Result<()> {
        fn page(added: &bool, ui: &mut Ui<bool>) {
            static PAGE: Skin = col().full();
            static LABEL: Skin = block();
            static TEXT: Type = ty(24.0, Ink(1));
            ui.node(&PAGE, 0, |ui| {
                ui.node(&LABEL, 1, |ui| ui.text(&LABEL, &TEXT, "Preset import settings"));
                if *added {
                    ui.node(&LABEL, 2, |ui| ui.text(&LABEL, &TEXT, "WWW zzz KGP 79042"));
                }
            });
        }

        let _gpu = crate::check::gpu();
        let h = Headless::launch(Size::new(Px(340.0), Px(120.0)), 2.0, Duration::from_millis(16), |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let table = FlatView::filling(fx.typesetter(), |e, _: &bool| e.set_palette(&[hex_rgb(0x00ff00).into()]), page);
                (false, Screen::new(table))
            }).expect("离屏窗口");
        });
        let first_label = || {
            let (width, _, mut pixels) = h.screenshot()?;
            pixels.truncate(width as usize * 4 * 52);
            Ok::<_, anyhow::Error>(pixels)
        };
        h.force_frame();
        let before = first_label()?;
        assert!(before.chunks_exact(4).any(|p| p[1] > p[0] && p[1] > p[2]), "首行文字应可见");

        h.state.with_handler(|events| events.surface_changed()).expect("窗口事件处理器");
        h.force_frame();
        assert!(first_label()? == before, "重建表面后首行文字应保持一致");

        h.act(|added: &mut bool, _| *added = true);
        h.force_frame();
        assert!(first_label()? == before, "上传新字形后首行文字应保持一致");
        Ok(())
    }

    #[test]
    fn virtual_time_runs_timers_without_requesting_frames() {
        Headless::with_virtual_time(|| {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let start = wall_now();
            let ms = Duration::from_millis;
            let h = Headless::launch(Size::new(Px(10.0), Px(10.0)), 1.0, ms(8), |app| {
                for delay in [19, 3, 11] {
                    let seen = seen.clone();
                    app.local().spawn(async move {
                        Timer::after(ms(delay)).await;
                        seen.borrow_mut().push(wall_now() - start);
                    }).detach();
                }
            });
            assert_eq!(h.run_for(ms(8)), 0);
            assert_eq!(*seen.borrow(), [ms(3)]);
            assert_eq!(h.run_for(ms(12)), 0);
            assert_eq!(*seen.borrow(), [ms(3), ms(11), ms(19)]);
            assert_eq!(wall_now() - start, ms(20));
        });
    }
}
