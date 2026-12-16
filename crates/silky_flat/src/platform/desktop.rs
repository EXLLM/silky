//! 桌面平台（Linux 的 Wayland / X11、Windows、macOS）：winit 的事件循环与窗口。
//!
//! winit 只在事件回调里给出 ActiveEventLoop，开窗口要用它：回调期间把它的指针放在线程局部里，
//! 界面在回调里（启动、事件处理、前台任务）调用 open_pane 时取用

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use futures::channel::oneshot;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition};
use winit::event::{ElementState, Ime, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, WindowAttributes, WindowId as WinitId};

use super::*;
use crate::gestures::{tuning, TouchReader, TouchAction};
use crate::input::*;

enum UserEvent {
    Wake,
    /// 测试用的注入输入（见 spawn_injector）
    Inject(String),
    /// 读到的系统外观（Linux 上由 read_color_scheme 在后台线程读）
    #[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
    Appearance(Option<bool>),
}

thread_local! {
    static ACTIVE: Cell<*const ActiveEventLoop> = const { Cell::new(std::ptr::null()) };
}

/// 在事件回调里：把 ActiveEventLoop 交给 open_pane 用
fn with_active<R>(el: &ActiveEventLoop, f: impl FnOnce() -> R) -> R {
    /// 回调里 panic 往外展开时也要换回去：留着的话 ACTIVE 指向已经不在的 ActiveEventLoop，之后 open_pane 解引用悬空指针
    struct Restore(*const ActiveEventLoop);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.with(|a| a.set(self.0));
        }
    }
    let _restore = Restore(ACTIVE.with(|a| a.replace(el as *const _)));
    f()
}

fn theme_of(dark: bool) -> winit::window::Theme {
    if dark { winit::window::Theme::Dark } else { winit::window::Theme::Light }
}

/// 上一次点击：时刻、位置、按键、连击次数
type LastClick = (Instant, Point<Px>, Button, usize);

struct WindowState {
    pane: Arc<winit::window::Window>,
    handler: RefCell<Option<Box<dyn PaneEvents>>>,
    cursor: Cell<Point<Px>>,
    modifiers: Cell<Mods>,
    pressed: Cell<Option<Button>>,
    last_click: Cell<Option<LastClick>>,
    active: Cell<bool>,
    ime_enabled: Cell<bool>,
    /// 正在组字（输入法有预编辑）
    composing: Cell<bool>,
    frame_pending: Cell<bool>,
    /// 触屏（触屏笔记本、平板模式；Windows 上的笔也报成触摸）：与移动端同一套手势识别
    gestures: RefCell<TouchReader>,
    /// 上一次查到的刷新周期与查的时刻（见 frame_interval）。窗口挪动、换缩放时清掉重查
    refresh: Cell<Option<(Instant, Option<Duration>)>>,
    /// 最小化了（Windows 报 0×0 的尺寸）
    minimized: Cell<bool>,
    /// 整个被挡住了（macOS 报 Occluded：最小化进程序坞、在别的桌面空间、被别的窗口盖满）
    occluded: Cell<bool>,
}

impl WindowState {
    fn scale(&self) -> f32 {
        self.pane.scale_factor() as f32
    }

    /// 看不见：这期间不画（见 RedrawRequested）
    fn hidden(&self) -> bool {
        self.minimized.get() || self.occluded.get()
    }

    // 隐藏期间的重画可能被系统丢弃，恢复时即使尺寸没变也要重新登记。
    fn resume_drawing(&self) {
        self.frame_pending.set(true);
        self.pane.request_redraw();
    }

    /// 把此刻的内容区尺寸交给界面（界面随之重排、重画）
    fn report_size(&self) {
        let s = self.pane.inner_size();
        let scale = self.scale();
        self.with_handler(|h| h.resize(Size::new(Px(s.width as f32 / scale), Px(s.height as f32 / scale)), scale));
    }

    fn with_handler<R>(&self, f: impl FnOnce(&mut dyn PaneEvents) -> R) -> Option<R> {
        call_slot(&self.handler, |h| f(h))
    }
}

#[derive(Default)]
struct Shared {
    /// 唯一的窗口（run.rs 的 Rt::open 只开一个）
    window: RefCell<Option<Rc<WindowState>>>,
    on_launch: RefCell<Option<Box<dyn FnOnce()>>>,
    on_wake: RefCell<Option<Box<dyn FnMut()>>>,
    quit: Cell<bool>,
    clipboard: RefCell<Option<arboard::Clipboard>>,
    /// 界面定下的深浅色（见 Platform::set_color_scheme，None 为跟随系统），新开的窗口也按它
    appearance: Cell<Option<bool>>,
    /// 系统要结束进程时调用（见 Platform::set_on_terminate）
    on_terminate: RefCell<Option<Box<dyn FnMut()>>>,
}

pub(crate) struct DesktopPlatform {
    event_loop: RefCell<Option<EventLoop<UserEvent>>>,
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
    shared: Rc<Shared>,
    wayland: bool,
}

/// 事件循环跑在 Wayland 上：帧由合成器的帧回调驱动（见 NativePane::pre_present）
#[cfg(target_os = "linux")]
fn on_wayland(el: &EventLoop<UserEvent>) -> bool {
    use winit::platform::wayland::EventLoopExtWayland;
    el.is_wayland()
}

#[cfg(not(target_os = "linux"))]
fn on_wayland(_el: &EventLoop<UserEvent>) -> bool {
    false
}

impl DesktopPlatform {
    pub(crate) fn new() -> Self {
        let event_loop = EventLoop::<UserEvent>::with_user_event().build().expect("无法创建事件循环");
        let proxy = Arc::new(Mutex::new(event_loop.create_proxy()));
        if let Some(path) = std::env::var_os("SILKY_INJECT") {
            spawn_injector(PathBuf::from(path), proxy.clone());
        }
        let wayland = on_wayland(&event_loop);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        read_color_scheme(proxy.clone());
        Self { event_loop: RefCell::new(Some(event_loop)), proxy, shared: Rc::default(), wayland }
    }
}

/// Linux 的系统外观：winit 在 X11 上读不到、Wayland 上只报窗口装饰自己的主题，问桌面门户（xdg-desktop-portal）的
/// org.freedesktop.appearance color-scheme（0 没有偏好，1 深色，2 浅色）。不为它引入 D-Bus 依赖，交给系统自带的 gdbus / busctl，
/// 在后台线程里跑；都没有、门户不在时报“读不到”。启动时读一次，之后窗口每次拿到焦点再读（在系统设置里换了外观，切回来就跟上）
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn read_color_scheme(proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    static LAST_CHECK: Mutex<Option<Instant>> = Mutex::new(None);
    const MIN_INTERVAL: Duration = Duration::from_secs(5);

    {
        let mut last = LAST_CHECK.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if last.is_some_and(|t| now.saturating_duration_since(t) < MIN_INTERVAL) {
            return;
        }
        if IN_FLIGHT.swap(true, Ordering::AcqRel) {
            return;
        }
        *last = Some(now);
    }

    if std::thread::Builder::new()
        .name("silky_color_scheme".into())
        .spawn(move || {
            let dark = portal_color_scheme();
            IN_FLIGHT.store(false, Ordering::Release);
            let _ = proxy.lock().unwrap_or_else(PoisonError::into_inner).send_event(UserEvent::Appearance(dark));
        })
        .is_err()
    {
        IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn portal_color_scheme() -> Option<bool> {
    use std::process::{Command, Stdio};
    const KEY: [&str; 2] = ["org.freedesktop.appearance", "color-scheme"];
    let gdbus = || {
        Command::new("gdbus")
            .args(["call", "--session", "--timeout", "2", "--dest", "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop", "--method", "org.freedesktop.portal.Settings.ReadOne"])
            .args(KEY)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
    };
    let busctl = || {
        Command::new("busctl")
            .args(["--user", "--timeout=2", "call", "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings", "ReadOne", "ss"])
            .args(KEY)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
    };
    let out = [gdbus, busctl].iter().find_map(|run| run().ok().filter(|o| o.status.success()))?;
    color_scheme_of(&String::from_utf8_lossy(&out.stdout))
}

/// gdbus 打出 `(<uint32 1>,)`，busctl 打出 `v u 1`：取最后一个数
#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
fn color_scheme_of(out: &str) -> Option<bool> {
    // 2 浅色；0 用户没选，也按浅色
    let n = out.split(|c: char| !c.is_ascii_digit()).rfind(|w| !w.is_empty())?;
    Some(n == "1")
}

/// winit 报告的窗口外观（Windows、macOS 跟着系统）。Linux 上不用它，见 read_color_scheme
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn winit_dark(theme: Option<winit::window::Theme>) -> Option<bool> {
    theme.map(|t| t == winit::window::Theme::Dark)
}

struct Runner {
    shared: Rc<Shared>,
    #[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
}

impl Runner {
    /// 系统外观变了：所有窗口重画
    fn appearance(&self, dark: Option<bool>) {
        if report_system_dark(dark) {
            let w = self.shared.window.borrow().clone();
            if let Some(w) = w {
                w.with_handler(|h| h.theme_changed());
            }
        }
    }

    fn wake(&self) {
        call_slot(&self.shared.on_wake, |f| f());
    }

    fn pane(&self, id: WinitId) -> Option<Rc<WindowState>> {
        self.shared.window.borrow().clone().filter(|w| w.pane.id() == id)
    }
}

fn mods_of(m: ModifiersState) -> Mods {
    Mods { ctrl: m.control_key(), alt: m.alt_key(), shift: m.shift_key(), meta: m.super_key(), fn_key: false }
}

fn button_of(b: winit::event::MouseButton) -> Option<Button> {
    Some(match b {
        winit::event::MouseButton::Left => Button::Left,
        winit::event::MouseButton::Right => Button::Right,
        winit::event::MouseButton::Middle => Button::Middle,
        winit::event::MouseButton::Back => Button::Back,
        winit::event::MouseButton::Forward => Button::Forward,
        winit::event::MouseButton::Other(_) => return None,
    })
}

/// 键名（与界面里按键处理的写法一致：小写）
fn key_name(key: &Key) -> Option<String> {
    Some(match key {
        Key::Named(n) => match n {
            NamedKey::Enter => "enter",
            NamedKey::Escape => "escape",
            NamedKey::Backspace => "backspace",
            NamedKey::Delete => "delete",
            NamedKey::Tab => "tab",
            NamedKey::Space => "space",
            NamedKey::ArrowLeft => "left",
            NamedKey::ArrowRight => "right",
            NamedKey::ArrowUp => "up",
            NamedKey::ArrowDown => "down",
            NamedKey::Home => "home",
            NamedKey::End => "end",
            NamedKey::PageUp => "pageup",
            NamedKey::PageDown => "pagedown",
            NamedKey::Insert => "insert",
            NamedKey::F1 => "f1",
            NamedKey::F2 => "f2",
            NamedKey::F3 => "f3",
            NamedKey::F4 => "f4",
            NamedKey::F5 => "f5",
            NamedKey::F6 => "f6",
            NamedKey::F7 => "f7",
            NamedKey::F8 => "f8",
            NamedKey::F9 => "f9",
            NamedKey::F10 => "f10",
            NamedKey::F11 => "f11",
            NamedKey::F12 => "f12",
            NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super | NamedKey::Meta | NamedKey::CapsLock => return None,
            _ => return None,
        }
        .to_owned(),
        Key::Character(c) => c.to_lowercase(),
        _ => return None,
    })
}

fn cursor_icon(c: CursorKind) -> CursorIcon {
    match c {
        CursorKind::Arrow => CursorIcon::Default,
        CursorKind::Hand => CursorIcon::Pointer,
        CursorKind::Text => CursorIcon::Text,
        CursorKind::Grabbing => CursorIcon::Grabbing,
        CursorKind::Grab => CursorIcon::Grab,
        CursorKind::ResizeX => CursorIcon::EwResize,
        CursorKind::ResizeY => CursorIcon::NsResize,
        CursorKind::Forbidden => CursorIcon::NotAllowed,
    }
}

/// 滚轮一格算几行。winit 报告的是格数，系统的滚动设置要自己换算（Linux 与 Windows 都按每格 3 行）；
/// macOS 报告的已是系统算好的行数
const WHEEL_LINES: f32 = if cfg!(target_os = "macos") { 1.0 } else { 3.0 };
/// Linux 上触控板的滚动距离放大这么多（Wayland 报告的距离按原样滚动太慢）
const PIXEL_SCROLL: f32 = if cfg!(target_os = "linux") { 3.0 } else { 1.0 };

fn scroll_delta(delta: MouseScrollDelta, scale: f32) -> WheelDelta {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => WheelDelta::Lines(Point::new(x * WHEEL_LINES, y * WHEEL_LINES)),
        MouseScrollDelta::PixelDelta(p) => {
            let k = PIXEL_SCROLL / scale;
            WheelDelta::Px(Point::new(Px(p.x as f32 * k), Px(p.y as f32 * k)))
        }
    }
}

/// 字节偏移换成 UTF-16 偏移。偏移来自输入法，不保证落在字符边界上：落在字符中间时往前取边界，不能切字符串时 panic
fn utf8_to_utf16(s: &str, byte: usize) -> usize {
    s[..s.floor_char_boundary(byte)].encode_utf16().count()
}

impl ApplicationHandler<UserEvent> for Runner {
    fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
        if cause == StartCause::Init
            && let Some(f) = self.shared.on_launch.borrow_mut().take()
        {
            with_active(el, f);
        }
    }

    fn resumed(&mut self, _el: &ActiveEventLoop) {}

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Wake => with_active(el, || self.wake()),
            UserEvent::Inject(line) => with_active(el, || self.inject(&line)),
            UserEvent::Appearance(dark) => with_active(el, || self.appearance(dark)),
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WinitId, event: WindowEvent) {
        let Some(w) = self.pane(id) else { return };
        with_active(el, || self.handle_window_event(&w, event));
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        with_active(el, || self.wake());
        let long_press = with_active(el, || self.poll_gestures());
        if self.shared.quit.get() {
            el.exit();
        } else {
            el.set_control_flow(long_press.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        }
    }

    /// 事件循环要结束了。界面自己退出（关掉最后一个窗口）时收尾已经做过，这里再叫一次什么也不做；
    /// macOS 的 ⌘Q、程序坞里的“退出”、注销关机走的是 applicationWillTerminate：不经过关窗口那条路，
    /// 这里返回之后 AppKit 直接结束进程，界面的收尾（定稿流式中的回复、等写盘）只能在这里做
    fn exiting(&mut self, el: &ActiveEventLoop) {
        let f = self.shared.on_terminate.borrow_mut().take();
        if let Some(mut f) = f {
            with_active(el, || f());
        }
    }
}

/// Windows 把触摸、笔再合成一份鼠标消息（WM_LBUTTONDOWN、WM_MOUSEMOVE……）：触摸已经按 WindowEvent::Touch 走手势识别，
/// 这份再按鼠标处理的话一次点按算两次、平移变成按住拖。正在派发的消息带着合成的签名（MI_WP_SIGNATURE）就是这种
#[cfg(windows)]
fn mouse_from_touch() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetMessageExtraInfo() -> isize;
    }
    const SIGNATURE_MASK: usize = 0xFFFF_FF00;
    const MI_WP_SIGNATURE: usize = 0xFF51_5700;
    // SAFETY: 没有参数，只读当前线程正在处理的消息的附加信息
    (unsafe { GetMessageExtraInfo() } as usize & SIGNATURE_MASK) == MI_WP_SIGNATURE
}

#[cfg(not(windows))]
fn mouse_from_touch() -> bool {
    false
}

impl Runner {
    /// 等长按的手势：时间到了就合成；返回最早还要等到什么时候
    fn poll_gestures(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let w = self.shared.window.borrow().clone()?;
        let events = w.gestures.borrow_mut().poll(now);
        for e in events {
            w.with_handler(|h| h.input(e));
        }
        let since = w.gestures.borrow().pending_since()?;
        Some(since + tuning().hold)
    }

    /// 一个触点：交给手势识别，识别出的鼠标 / 滚轮事件交给界面（同移动端，见 gestures.rs）
    fn touch(w: &WindowState, action: TouchAction, id: u64, p: Point<Px>) {
        let mut events = w.gestures.borrow_mut().touch(action, id, p, Instant::now());
        if action == TouchAction::Down && w.with_handler(|h| h.touch_holds(p)).unwrap_or(false) {
            events.extend(w.gestures.borrow_mut().hold(id));
        }
        for e in events {
            w.with_handler(|h| h.input(e));
        }
    }

    /// 一行注入命令（逻辑像素）：move x y | down x y [right] | up x y [right] | click x y | wheel x y dy [dx] | key name [ctrl] [shift] [alt]
    fn inject(&mut self, line: &str) {
        let Some(w) = self.shared.window.borrow().clone() else { return };
        let mut it = line.split_whitespace();
        let cmd = it.next().unwrap_or("");
        let mut num = || it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let (x, y) = (num(), num());
        let p = Point::new(Px(x), Px(y));
        let m = w.modifiers.get();
        let button = if line.contains("right") { Button::Right } else { Button::Left };
        let send = |e: RawInput| {
            w.with_handler(|h| h.input(e));
        };
        match cmd {
            "move" => {
                w.cursor.set(p);
                send(RawInput::PointerMove(PointerMove { at: p, held: w.pressed.get(), mods: m }));
            }
            "down" => {
                w.cursor.set(p);
                w.pressed.set(Some(button));
                send(RawInput::PointerDown(PointerDown { button, at: p, mods: m, clicks: 1 }));
            }
            "up" => {
                w.cursor.set(p);
                w.pressed.set(None);
                send(RawInput::PointerUp(PointerUp { button, at: p, mods: m, clicks: 1 }));
            }
            "click" => {
                w.cursor.set(p);
                send(RawInput::PointerMove(PointerMove { at: p, held: None, mods: m }));
                send(RawInput::PointerDown(PointerDown { button, at: p, mods: m, clicks: 1 }));
                send(RawInput::PointerUp(PointerUp { button, at: p, mods: m, clicks: 1 }));
            }
            "wheel" => {
                let dy = line.split_whitespace().nth(3).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                let dx = line.split_whitespace().nth(4).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                w.cursor.set(p);
                send(RawInput::Wheel(WheelInput { at: p, delta: scroll_delta(MouseScrollDelta::LineDelta(dx, dy), 1.0), mods: m, phase: TouchPhase::Moved, finger: None }));
            }
            "key" => {
                let mut words = line.split_whitespace().skip(1);
                let Some(key) = words.next() else { return };
                let mut mods = m;
                for word in words {
                    match word {
                        "ctrl" => mods.ctrl = true,
                        "shift" => mods.shift = true,
                        "alt" => mods.alt = true,
                        _ => {}
                    }
                }
                // 与真的按键一样：空格键的名字是 space，打出来的字是 " "
                let typed = if key == "space" { " " } else { key };
                let text = (typed.chars().count() == 1 && !mods.ctrl && !mods.alt).then(|| typed.to_owned());
                let chord = Chord { mods, key: key.to_owned(), text };
                send(RawInput::KeyDown(KeyDown { chord }));
            }
            _ => log::warn!("看不懂的注入命令：{line}"),
        }
    }

    fn handle_window_event(&mut self, w: &Rc<WindowState>, event: WindowEvent) {
        let scale = w.scale();
        let logical = |p: PhysicalPosition<f64>| Point::new(Px(p.x as f32 / scale), Px(p.y as f32 / scale));
        match event {
            WindowEvent::RedrawRequested => {
                // 帧回调（pre_present_notify）等真的呈现时再登记，见 DesktopWindow::pre_present。
                // winit 在每次 configure（焦点、切工作区、挂起……）后都会送来一次重画，界面没变时这一帧什么也不画：
                // 先登记了帧回调的话，没有提交就等不到回调，之后所有重画请求都被 winit 扣下，窗口就此卡死
                w.frame_pending.set(false);
                // 看不见时不画：Windows 上最小化的窗口照样收到重画，呈现却不再按垂直同步等，动画一直跑就是空转；
                // macOS 上被挡住的窗口取交换链图像要等上一秒（界面线程跟着卡住）。界面这期间积下的变化
                // 留在 dirty 里，重新看得见时（见 report_size）一起画
                if w.hidden() {
                    return;
                }
                w.with_handler(|h| h.frame());
            }
            // 拖动窗口时 Moved 高频触发，由 frame_interval 的 2 秒 RECHECK 间隔刷新即可，避免每像素清缓存触发 EnumDisplaySettingsExW
            WindowEvent::Moved(_) => {}
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                w.refresh.set(None);
                let s = w.pane.inner_size();
                // Windows 最小化时报 0×0：不能交给界面，整棵树按零宽排一遍（每个字折成一行），还原时再排回来，
                // 滚动位置、高度过渡都跟着乱。还原时会再报真的尺寸
                let was_minimized = w.minimized.replace(s.width == 0 || s.height == 0);
                if !w.minimized.get() {
                    w.report_size();
                    if was_minimized && !w.hidden() {
                        w.resume_drawing();
                    }
                }
            }
            #[cfg(target_os = "macos")]
            WindowEvent::Occluded(occluded) => {
                if w.occluded.replace(occluded) && !occluded {
                    w.report_size();
                    w.resume_drawing();
                }
            }
            WindowEvent::Focused(f) => {
                if !f && w.pressed.take().is_some() {
                    let event = PointerMove { at: w.cursor.get(), held: None, mods: w.modifiers.get() };
                    w.with_handler(|h| h.input(RawInput::PointerMove(event)));
                }
                w.active.set(f);
                w.with_handler(|h| h.active(f));
                #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                if f {
                    read_color_scheme(self.proxy.clone());
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            WindowEvent::ThemeChanged(theme) => {
                // 界面自己定了外观时，窗口报的是定下的那个，不是系统的
                if self.shared.appearance.get().is_none() {
                    self.appearance(winit_dark(Some(theme)));
                }
            }
            WindowEvent::CloseRequested => {
                if w.with_handler(|h| h.should_close()).unwrap_or(true) {
                    w.with_handler(|h| h.closed());
                    *self.shared.window.borrow_mut() = None;
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                let m = mods_of(m.state());
                w.modifiers.set(m);
                w.with_handler(|h| h.input(RawInput::Mods(m)));
            }
            WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. } if mouse_from_touch() => {}
            WindowEvent::Touch(t) => {
                let action = match t.phase {
                    winit::event::TouchPhase::Started => TouchAction::Down,
                    winit::event::TouchPhase::Moved => TouchAction::Move,
                    winit::event::TouchPhase::Ended => TouchAction::Up,
                    winit::event::TouchPhase::Cancelled => TouchAction::Lost,
                };
                Self::touch(w, action, t.id, logical(t.location));
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = logical(position);
                w.cursor.set(p);
                w.with_handler(|h| h.input(RawInput::PointerMove(PointerMove { at: p, held: w.pressed.get(), mods: w.modifiers.get() })));
            }
            WindowEvent::CursorLeft { .. } => {
                let p = w.cursor.get();
                w.with_handler(|h| h.input(RawInput::PointerLeave(PointerLeave { at: p })));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let Some(button) = button_of(button) else { return };
                let p = w.cursor.get();
                let m = w.modifiers.get();
                match state {
                    ElementState::Pressed => {
                        // 连击：0.5 秒内、离上次按下不远、同一个键
                        let now = Instant::now();
                        let count = match w.last_click.get() {
                            Some((t, at, b, n)) if b == button && now - t < Duration::from_millis(500) && (p - at).magnitude() < 5.0 => n + 1,
                            _ => 1,
                        };
                        w.last_click.set(Some((now, p, button, count)));
                        w.pressed.set(Some(button));
                        w.with_handler(|h| h.input(RawInput::PointerDown(PointerDown { button, at: p, mods: m, clicks: count })));
                    }
                    ElementState::Released => {
                        w.pressed.set(None);
                        let count = w.last_click.get().map_or(1, |c| c.3);
                        w.with_handler(|h| h.input(RawInput::PointerUp(PointerUp { button, at: p, mods: m, clicks: count })));
                    }
                }
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                let delta = scroll_delta(delta, scale);
                let phase = match phase {
                    winit::event::TouchPhase::Started => TouchPhase::Started,
                    winit::event::TouchPhase::Moved => TouchPhase::Moved,
                    winit::event::TouchPhase::Ended => TouchPhase::Ended,
                    winit::event::TouchPhase::Cancelled => TouchPhase::Cancelled,
                };
                let p = w.cursor.get();
                w.with_handler(|h| h.input(RawInput::Wheel(WheelInput { at: p, delta, mods: w.modifiers.get(), phase, finger: None })));
            }
            // 触控板的旋转（只有 macOS 有）：逆时针为正，单位是度
            WindowEvent::RotationGesture { delta, phase, .. } => {
                let phase = match phase {
                    winit::event::TouchPhase::Started => TouchPhase::Started,
                    winit::event::TouchPhase::Moved => TouchPhase::Moved,
                    winit::event::TouchPhase::Ended => TouchPhase::Ended,
                    winit::event::TouchPhase::Cancelled => TouchPhase::Cancelled,
                };
                let p = w.cursor.get();
                w.with_handler(|h| h.input(RawInput::Twist(TwistInput { at: p, angle: delta.to_radians(), phase })));
            }
            // 触控板的捏合（macOS）：delta 是这一下放大的比例减 1
            WindowEvent::PinchGesture { delta, phase, .. } => {
                let phase = match phase {
                    winit::event::TouchPhase::Started => TouchPhase::Started,
                    winit::event::TouchPhase::Moved => TouchPhase::Moved,
                    winit::event::TouchPhase::Ended => TouchPhase::Ended,
                    winit::event::TouchPhase::Cancelled => TouchPhase::Cancelled,
                };
                let p = w.cursor.get();
                let scale = (1.0 + delta as f32).max(0.05);
                w.with_handler(|h| h.input(RawInput::Pinch(PinchInput { at: p, scale, phase })));
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                let Some(key) = key_name(&event.logical_key) else { return };
                let m = w.modifiers.get();
                // 组字中的按键交给输入法；抬键没人要
                if w.composing.get() || event.state == ElementState::Released {
                    return;
                }
                let text = event.text.as_ref().map(|t| t.to_string()).filter(|t| !t.chars().any(char::is_control));
                let chord = Chord { mods: m, key, text };
                w.with_handler(|h| h.input(RawInput::KeyDown(KeyDown { chord })));
            }
            WindowEvent::Ime(ime) => match ime {
                Ime::Enabled => {}
                Ime::Preedit(text, cursor) => {
                    w.composing.set(!text.is_empty());
                    let sel = cursor.map(|(a, b)| utf8_to_utf16(&text, a)..utf8_to_utf16(&text, b));
                    w.with_handler(|h| {
                        h.with_ime(&mut |ih| {
                            if text.is_empty() {
                                // 预编辑被清空：删掉组字区
                                if ih.state().is_some_and(|s| s.preedit.is_some()) {
                                    ih.apply(ImeEdit::Preedit { range: None, text: "", cursor: None });
                                }
                            } else {
                                ih.apply(ImeEdit::Preedit { range: None, text: &text, cursor: sel.clone() });
                            }
                        })
                    });
                }
                Ime::Commit(text) => {
                    w.composing.set(false);
                    w.with_handler(|h| h.with_ime(&mut |ih| ih.apply(ImeEdit::Commit { range: None, text: &text })));
                }
                Ime::Disabled => {
                    w.composing.set(false);
                    w.with_handler(|h| h.with_ime(&mut |ih| ih.apply(ImeEdit::EndPreedit)));
                }
            },
            _ => {}
        }
    }
}

struct DesktopWindow {
    state: Rc<WindowState>,
}

impl NativePane for DesktopWindow {
    fn set_transparent(&self, on: bool) {
        self.state.pane.set_transparent(on);
    }

    fn target(&self) -> Option<Arc<dyn WindowTarget>> {
        Some(self.state.pane.clone())
    }

    fn logical_size(&self) -> Size<Px> {
        let s = self.state.pane.inner_size();
        let k = self.state.scale();
        Size::new(Px(s.width as f32 / k), Px(s.height as f32 / k))
    }

    fn device_size(&self) -> [u32; 2] {
        let s = self.state.pane.inner_size();
        [s.width.max(1), s.height.max(1)]
    }

    fn scale_factor(&self) -> f32 {
        self.state.scale()
    }

    fn is_active(&self) -> bool {
        self.state.active.get()
    }

    fn request_frame(&self) {
        if !self.state.frame_pending.replace(true) {
            self.state.pane.request_redraw();
        }
    }

    fn pre_present(&self) {
        self.state.pane.pre_present_notify();
    }

    /// 每帧都要用，查一次却不便宜：Windows 上是 MonitorFromWindow + GetMonitorInfo + EnumDisplaySettingsExW，
    /// 后者要进显卡驱动，显卡正忙时一次就是几毫秒（X11 上 winit 自己缓存了，Wayland 上本来就便宜）。
    /// 记下来隔一阵再查；窗口挪到别的显示器、换了缩放时清掉，下一帧重查
    fn frame_interval(&self) -> Option<Duration> {
        const RECHECK: Duration = Duration::from_secs(2);
        let now = Instant::now();
        if let Some((at, r)) = self.state.refresh.get()
            && now.saturating_duration_since(at) < RECHECK
        {
            return r;
        }
        let mhz = self.state.pane.current_monitor().and_then(|m| m.refresh_rate_millihertz());
        let r = mhz.filter(|&m| m > 0).map(|m| Duration::from_secs_f64(1000.0 / f64::from(m)));
        self.state.refresh.set(Some((now, r)));
        r
    }

    fn set_cursor(&self, cursor: CursorKind) {
        self.state.pane.set_cursor(cursor_icon(cursor));
    }

    fn update_ime(&self, enabled: bool, area: Option<Rect<Px>>) {
        if enabled != self.state.ime_enabled.replace(enabled) {
            self.state.pane.set_ime_allowed(enabled);
            if !enabled {
                self.state.composing.set(false);
            }
        }
        if let (true, Some(a)) = (enabled, area) {
            self.state.pane.set_ime_cursor_area(
                LogicalPosition::new(f64::from(a.x.0), f64::from(a.y.0)),
                LogicalSize::new(f64::from(a.width.0.max(1.0)), f64::from(a.height.0.max(1.0))),
            );
        }
    }

    fn set_title(&self, title: &str) {
        self.state.pane.set_title(title);
    }

    fn set_handler(&self, handler: Box<dyn PaneEvents>) {
        *self.state.handler.borrow_mut() = Some(handler);
    }
}

/// 界面字体：先 IBM Plex Sans，再按下面列表的顺序回退
fn ui_candidates() -> Vec<String> {
    ["IBM Plex Sans", "Helvetica", "Segoe UI", "Ubuntu", "Adwaita Sans", "Cantarell", "Noto Sans", "DejaVu Sans", "Arial"].map(String::from).to_vec()
}

/// 上面都没装时：fontconfig 配置的默认无衬线字体
fn ui_fallback() -> Vec<String> {
    let mut out = Vec::new();
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    if let Ok(o) = std::process::Command::new("fc-match").args(["-f", "%{family[0]}", "sans-serif"]).output() {
        let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
        if !s.is_empty() {
            out.push(s);
        }
    }
    out.extend(["Inter", "Liberation Sans", "Helvetica Neue"].map(String::from));
    out
}

pub(super) fn font_sources() -> FontSources {
    FontSources { ui_candidates: ui_candidates(), ui_fallback: Some(Box::new(ui_fallback)), ..Default::default() }
}

impl Platform for DesktopPlatform {
    /// 帧回调已经按刷新定好节奏，FIFO 再由驱动节流一次就成了两道闸门。显示器断开重连（窗口换过输出）之后两道闸门错开半拍，
    /// 帧间隔锁在 33 / 17ms 交替（60Hz 屏上 40fps），重建交换链也回不来，只有新开窗口才好。所以 Wayland 上用 Mailbox，别改回 FIFO
    fn prefers_mailbox(&self) -> bool {
        self.wayland
    }

    fn late_frame_callback(&self) -> bool {
        self.wayland
    }

    fn run(&self, on_launch: Box<dyn FnOnce()>) {
        *self.shared.on_launch.borrow_mut() = Some(on_launch);
        let Some(el) = self.event_loop.borrow_mut().take() else { return };
        let mut runner = Runner { shared: self.shared.clone(), proxy: self.proxy.clone() };
        if let Err(e) = el.run_app(&mut runner) {
            log::error!("事件循环出错：{e}");
        }
        // 窗口都已关闭：直接结束进程（不等后台线程）
        crate::pane::leak_gpu_at_exit();
        std::process::exit(0);
    }

    fn quit(&self) {
        self.shared.quit.set(true);
        let _ = self.proxy.lock().unwrap_or_else(PoisonError::into_inner).send_event(UserEvent::Wake);
    }

    fn waker(&self) -> Wake {
        let proxy = self.proxy.clone();
        Arc::new(move || {
            let _ = proxy.lock().unwrap_or_else(PoisonError::into_inner).send_event(UserEvent::Wake);
        })
    }

    fn set_on_wake(&self, f: Box<dyn FnMut()>) {
        *self.shared.on_wake.borrow_mut() = Some(f);
    }

    fn set_on_terminate(&self, f: Box<dyn FnMut()>) {
        *self.shared.on_terminate.borrow_mut() = Some(f);
    }

    /// 窗口的主题：Windows 的标题栏、macOS 的窗口外观、Wayland 上 winit 自己画的装饰跟着换
    fn set_color_scheme(&self, scheme: ColorScheme) {
        let dark = scheme.forced_dark();
        if self.shared.appearance.replace(dark) == dark {
            return;
        }
        if let Some(w) = self.shared.window.borrow().as_ref() {
            w.pane.set_theme(dark.map(theme_of));
            // 换回跟随系统：重读一次系统的（定着外观时窗口报的不是系统的）
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            if dark.is_none() {
                report_system_dark(winit_dark(w.pane.theme()));
            }
        }
    }

    fn open_pane(&self, options: &PaneOptions) -> Result<Box<dyn NativePane>> {
        let el = ACTIVE.with(Cell::get);
        if el.is_null() {
            return Err(anyhow!("只能在事件循环里开窗口"));
        }
        // SAFETY: 指针只在 with_active 包住的事件回调期间非空，指向那次回调的 ActiveEventLoop
        let el = unsafe { &*el };
        let sz = options.size.unwrap_or(Size::new(Px(1024.0), Px(720.0)));
        let mut attrs = WindowAttributes::default()
            .with_title(options.title.as_ref().map_or("", |t| t.as_str()))
            // X11 只能在创建时选带 alpha 的 visual；平时按不透明呈现，见 Pane::set_transparent
            .with_transparent(true)
            .with_inner_size(LogicalSize::new(f64::from(sz.width.0), f64::from(sz.height.0)));
        if let Some(m) = options.min_size {
            attrs = attrs.with_min_inner_size(LogicalSize::new(f64::from(m.width.0), f64::from(m.height.0)));
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if let Some(app_id) = &options.app_id {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtWayland::with_name(attrs, app_id, app_id);
            attrs = WindowAttributesExtX11::with_name(attrs, app_id, app_id);
        }
        let attrs = attrs.with_theme(self.shared.appearance.get().map(theme_of));
        let pane = Arc::new(el.create_window(attrs).map_err(|e| anyhow!("创建窗口失败：{e}"))?);
        pane.set_transparent(false);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        if self.shared.appearance.get().is_none() {
            report_system_dark(winit_dark(pane.theme()));
        }
        let state = Rc::new(WindowState {
            pane: pane.clone(),
            handler: RefCell::new(None),
            cursor: Cell::new(Point::new(Px(-1.0e4), Px(-1.0e4))),
            modifiers: Cell::new(Mods::default()),
            pressed: Cell::new(None),
            last_click: Cell::new(None),
            active: Cell::new(true),
            ime_enabled: Cell::new(false),
            composing: Cell::new(false),
            frame_pending: Cell::new(false),
            gestures: RefCell::new(TouchReader::new()),
            refresh: Cell::new(None),
            minimized: Cell::new(false),
            occluded: Cell::new(false),
        });
        pane.set_ime_allowed(false);
        *self.shared.window.borrow_mut() = Some(state.clone());
        Ok(Box::new(DesktopWindow { state }))
    }

    fn font_sources(&self) -> FontSources {
        font_sources()
    }

    fn gpu_backends(&self) -> wgpu::Backends {
        if cfg!(target_os = "macos") {
            wgpu::Backends::METAL
        } else if cfg!(target_os = "windows") {
            wgpu::Backends::DX12 | wgpu::Backends::VULKAN
        } else {
            wgpu::Backends::VULKAN | wgpu::Backends::GL
        }
    }

    fn clipboard_text(&self) -> Option<String> {
        let mut cb = self.shared.clipboard.borrow_mut();
        if cb.is_none() {
            *cb = arboard::Clipboard::new().ok();
        }
        cb.as_mut()?.get_text().ok()
    }

    fn set_clipboard_text(&self, text: String) {
        let mut cb = self.shared.clipboard.borrow_mut();
        if cb.is_none() {
            *cb = arboard::Clipboard::new().ok();
        }
        if let Some(cb) = cb.as_mut() {
            let _ = cb.set_text(text);
        }
    }

    fn open_url(&self, url: &str) {
        // 网址可能来自不可信的内容：本地文件交给系统打开时可能直接运行（可执行文件、.desktop、Windows 的快捷方式）
        if !super::url_policy::is_openable_url(url) {
            log::warn!("拒绝打开这个网址（协议不允许）");
            return;
        }
        let _ = open::that_detached(url);
    }

    fn open_file(&self, path: &std::path::Path) -> bool {
        open::that_detached(path).is_ok()
    }

    fn pick(&self, what: Pick, title: Str) -> crate::PathPick {
        let (tx, rx) = oneshot::channel();
        // macOS：rfd 的同步对话框不管从哪个线程调都会派回主线程跑 runModal，选文件期间事件循环停住，整个界面冻住
        // （动画停、窗口不重画）。异步的那一种挂在窗口上弹出（sheet），主线程照常跑，这条线程等它的结果
        #[cfg(target_os = "macos")]
        let spawned = std::thread::Builder::new().name("silky_file_dialog".into()).spawn(move || {
            let d = rfd::AsyncFileDialog::new().set_title(title.as_str());
            let paths = |v: Option<Vec<rfd::FileHandle>>| v.map(|v| v.into_iter().map(|h| h.path().to_path_buf()).collect::<Vec<_>>());
            let picked = match what {
                Pick::Folder => paths(crate::executor::block_on(d.pick_folder()).map(|h| vec![h])),
                Pick::Files => paths(crate::executor::block_on(d.pick_files())),
                Pick::File => paths(crate::executor::block_on(d.pick_file()).map(|h| vec![h])),
            };
            let _ = tx.send(Ok(picked));
        });
        #[cfg(not(target_os = "macos"))]
        let spawned = std::thread::Builder::new().name("silky_file_dialog".into()).spawn(move || {
            let d = rfd::FileDialog::new().set_title(title.as_str());
            let picked = match what {
                Pick::Folder => d.pick_folder().map(|p| vec![p]),
                Pick::Files => d.pick_files(),
                Pick::File => d.pick_file().map(|p| vec![p]),
            };
            let _ = tx.send(Ok(picked));
        });
        if let Err(e) = spawned {
            log::error!("无法打开文件选择框：{e}");
        }
        rx.into()
    }
}

/// 测试钩子：从命名管道（或普通文件）逐行读注入命令，交给事件循环。只在设置了 SILKY_INJECT 时启用，
/// 让自动化测试不必移动真实的鼠标也能走完整的命中测试与事件分发
fn spawn_injector(path: PathBuf, proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>) {
    use std::io::BufRead;
    let _ = std::thread::Builder::new().name("silky_inject".into()).spawn(move || loop {
        let Ok(f) = std::fs::File::open(&path) else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        // 普通文件只读一遍：管道读完可以再打开等下一个写者，普通文件这样循环的话会一遍遍重放，占满一个核，界面也跟着卡死
        let once = f.metadata().is_ok_and(|m| m.is_file());
        for line in std::io::BufReader::new(f).lines().map_while(std::result::Result::ok) {
            if !line.trim().is_empty() {
                let _ = proxy.lock().unwrap_or_else(PoisonError::into_inner).send_event(UserEvent::Inject(line));
            }
        }
        if once {
            break;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_scheme_from_gdbus_and_busctl() {
        assert_eq!(color_scheme_of("(<uint32 1>,)\n"), Some(true), "uint32 里的 32 不算");
        assert_eq!(color_scheme_of("(<<uint32 2>>,)\n"), Some(false));
        assert_eq!(color_scheme_of("v u 1\n"), Some(true));
        assert_eq!(color_scheme_of("v u 0\n"), Some(false), "没有偏好按浅色");
        assert_eq!(color_scheme_of(""), None);
    }

    #[test]
    fn preedit_offsets_inside_a_character_do_not_panic() {
        assert_eq!(utf8_to_utf16("a你b", 1), 1);
        assert_eq!(utf8_to_utf16("a你b", 2), 1, "落在“你”中间");
        assert_eq!(utf8_to_utf16("a你b", 4), 2);
        assert_eq!(utf8_to_utf16("a你b", 99), 3);
        assert_eq!(utf8_to_utf16("😀", 4), 2);
    }

    /// 滚轮一格按 3 行滚；触控板的距离换算成逻辑像素
    #[cfg(target_os = "linux")]
    #[test]
    fn wheel_notch_scrolls_three_lines() {
        assert_eq!(scroll_delta(MouseScrollDelta::LineDelta(0.0, -1.0), 2.0), WheelDelta::Lines(Point::new(0.0, -3.0)));
        let p = winit::dpi::PhysicalPosition::new(0.0, 8.0);
        assert_eq!(scroll_delta(MouseScrollDelta::PixelDelta(p), 2.0), WheelDelta::Px(Point::new(Px(0.0), Px(12.0))));
    }
}
