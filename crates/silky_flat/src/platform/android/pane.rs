//! Android 唯一的全屏窗口

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::ime::ImeSession;
use super::platform::{self, DeviceConfig, Lifecycle};
use crate::geometry::*;
use crate::gestures::TouchReader;
use crate::input::{Mods, Button, RawInput};
use crate::platform::{call_slot, ImeTarget, NativePane, PaneEvents};
use crate::renderer::WindowTarget;
use crate::input::CursorKind;

pub(crate) struct WindowState {
    pub(crate) density: f32,
    pub(crate) insets: Insets<Px>,
    pub(crate) active: bool,
    pub(crate) pointer: Point<Px>,
    pub(crate) modifiers: Mods,
}

pub(crate) struct WindowInner {
    pub(crate) state: RefCell<WindowState>,
    handler: RefCell<Option<Box<dyn PaneEvents>>>,
    pub(crate) ime: RefCell<ImeSession>,
    pub(crate) gestures: RefCell<TouchReader>,
    /// 最近一次鼠标点击（连击计数）
    pub(crate) last_click: Cell<Option<(Button, Point<Px>, Instant, usize)>>,
}

/// 窗口能不能收输入：Activity 在前台、窗口有焦点
fn is_active(phase: Lifecycle, focused: bool) -> bool {
    focused && matches!(phase, Lifecycle::Active | Lifecycle::Foreground)
}

/// 安全区与软键盘两组留白（物理像素），每条边取较大者，换算成逻辑像素
fn logical_insets(px_insets: [i32; 8], density: f32) -> Insets<Px> {
    let [sl, st, sr, sb, il, it, ir, ib] = px_insets;
    let e = |a: i32, b: i32| Px(a.max(b) as f32 / density);
    Insets { top: e(st, it), right: e(sr, ir), bottom: e(sb, ib), left: e(sl, il) }
}

impl WindowInner {
    pub(crate) fn new(device: DeviceConfig, insets_px: [i32; 8], lifecycle: Lifecycle, focused: bool) -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(WindowState {
                density: device.density,
                insets: logical_insets(insets_px, device.density),
                active: is_active(lifecycle, focused),
                pointer: Point::default(),
                modifiers: Mods::default(),
            }),
            handler: RefCell::new(None),
            ime: RefCell::default(),
            gestures: RefCell::new(TouchReader::new()),
            last_click: Cell::new(None),
        })
    }

    /// 交给界面处理（处理器可能再回调平台，不能在借用期间调用）
    pub(crate) fn with_handler<R>(&self, f: impl FnOnce(&mut dyn PaneEvents) -> R) -> Option<R> {
        call_slot(&self.handler, |h| f(h))
    }

    /// 一个输入事件；返回是否被处理
    pub(crate) fn dispatch(&self, input: RawInput) -> bool {
        self.with_handler(|h| h.input(input)).unwrap_or(false)
    }

    /// 用焦点输入框的输入法接口做一件事；没有焦点输入框时为 None。不能在界面的更新里调用
    pub(crate) fn with_ime<R>(&self, f: impl FnOnce(&mut dyn ImeTarget) -> R) -> Option<R> {
        let mut f = Some(f);
        let mut out = None;
        self.with_handler(|h| {
            h.with_ime(&mut |ih| {
                if let Some(f) = f.take() {
                    out = Some(f(ih));
                }
            })
        });
        out
    }

    fn size(&self) -> (Size<Px>, [u32; 2], f32) {
        let density = self.state.borrow().density;
        let device = platform::state()
            .and_then(|s| s.surface.borrow().as_ref().map(|s| s.size()))
            .map_or([1, 1], |s| [s.width.max(1) as u32, s.height.max(1) as u32]);
        (Size::new(Px(device[0] as f32 / density), Px(device[1] as f32 / density)), device, density)
    }

    /// 表面尺寸或像素密度变了
    pub(crate) fn surface_resized(&self) {
        let density = platform::state().map_or(self.state.borrow().density, |s| s.device.get().density);
        self.state.borrow_mut().density = density;
        let (logical, _, density) = self.size();
        self.with_handler(|h| h.resize(logical, density));
    }

    pub(crate) fn insets_changed(&self, px_insets: [i32; 8], density: f32) {
        let insets = logical_insets(px_insets, density);
        {
            let mut state = self.state.borrow_mut();
            if state.insets == insets {
                return;
            }
            state.insets = insets;
        }
        self.with_handler(|h| h.insets(insets));
    }

    pub(crate) fn lifecycle_changed(&self, phase: Lifecycle, focused: bool) {
        let active = is_active(phase, focused);
        let changed = std::mem::replace(&mut self.state.borrow_mut().active, active) != active;
        if changed {
            self.with_handler(|h| h.active(active));
        }
        if phase != Lifecycle::Fill {
            request_vsync();
        }
    }

    /// 等长按的手势：时间到了就检查一次
    pub(crate) fn poll_gestures(&self, now: Instant) {
        let events = self.gestures.borrow_mut().poll(now);
        for e in events.iter().cloned() {
            self.dispatch(e);
        }
        super::input::text_menu_after(self, &events);
        // 早先一次按下排的检查在这次按下还没到时间时到了：按这次按下的时刻再排
        if let Some(since) = self.gestures.borrow().pending_since() {
            if let Some(s) = platform::state() {
                s.schedule_long_press(since);
            }
        }
    }

    /// 返回键：界面不处理时交给系统（退到后台）
    pub(crate) fn back_pressed(&self) -> bool {
        false
    }
}

fn request_vsync() {
    if let Some(state) = platform::state() {
        state.request_vsync();
    }
}

pub(crate) struct AndroidWindow {
    inner: Rc<WindowInner>,
}

impl AndroidWindow {
    pub(crate) fn new(inner: Rc<WindowInner>) -> Self {
        Self { inner }
    }
}

impl Drop for AndroidWindow {
    fn drop(&mut self) {
        if let Some(state) = platform::state() {
            let ours = state.pane.borrow().as_ref().is_some_and(|w| Rc::ptr_eq(w, &self.inner));
            if ours {
                state.pane.borrow_mut().take();
            }
        }
        if let Some(java) = platform::java() {
            java.set_text_input_active(false);
        }
    }
}

impl NativePane for AndroidWindow {
    fn target(&self) -> Option<Arc<dyn WindowTarget>> {
        let state = platform::state()?;
        let raw = state.surface.borrow().as_ref()?.raw();
        Some(Arc::new(raw))
    }

    fn logical_size(&self) -> Size<Px> {
        self.inner.size().0
    }

    fn device_size(&self) -> [u32; 2] {
        self.inner.size().1
    }

    fn scale_factor(&self) -> f32 {
        self.inner.state.borrow().density
    }

    fn insets(&self) -> Insets<Px> {
        self.inner.state.borrow().insets
    }

    fn is_active(&self) -> bool {
        self.inner.state.borrow().active
    }

    fn request_frame(&self) {
        request_vsync();
    }

    fn frame_interval(&self) -> Option<Duration> {
        platform::state().and_then(|s| platform::frame_interval(s.device.get()))
    }

    fn set_cursor(&self, _cursor: CursorKind) {}

    /// 输入框聚焦 / 失焦：打开、关闭输入会话（软键盘随之弹出、收起）。
    /// 在画帧途中被调用，这里不能回头查询输入框（见 ime::sync_after_frame）
    fn update_ime(&self, enabled: bool, _area: Option<Rect<Px>>) {
        let changed = {
            let mut ime = self.inner.ime.borrow_mut();
            let changed = ime.active != enabled;
            ime.active = enabled;
            if changed {
                ime.reset();
            }
            changed
        };
        if changed {
            if let Some(java) = platform::java() {
                java.set_text_input_active(enabled);
            }
        }
    }

    fn set_title(&self, _title: &str) {}

    fn set_handler(&self, handler: Box<dyn PaneEvents>) {
        *self.inner.handler.borrow_mut() = Some(handler);
    }
}
