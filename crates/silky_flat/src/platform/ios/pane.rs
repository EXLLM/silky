//! iOS 唯一的全屏窗口

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSNotification, NSNotificationCenter, NSNumber, NSObjectProtocol, NSValue};
use objc2_ui_kit::{
    NSValueUIGeometryExtensions, UICoordinateSpace, UIKeyboardAnimationDurationUserInfoKey, UIKeyboardFrameEndUserInfoKey,
    UIKeyboardWillChangeFrameNotification, UIKeyboardWillHideNotification,
};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, UiKitWindowHandle, WindowHandle,
};

use super::platform::{self, Lifecycle, state};
use super::text_input::{self, TextSession};
use super::view::SilkyView;
use crate::ease::{secs, Curve, Track};
use crate::geometry::*;
use crate::gestures::TouchReader;
use crate::input::{Mods, RawInput};
use crate::platform::{call_slot, ImeTarget, NativePane, PaneEvents};
use crate::renderer::WindowTarget;
use crate::input::CursorKind;

/// 键盘留白跟着键盘滑动：系统给时长，键盘按弹簧曲线走，缓出跟得上。
/// 滑到一半又变（切到表情键盘、联想栏收起）时接着此刻的速度与加速度改目标（四次，见 ease.rs），不从静止重新缓出
#[derive(Clone, Copy)]
struct KeyboardAnimation {
    k: Track,
}

impl Default for KeyboardAnimation {
    fn default() -> Self {
        Self { k: Track::rest(0.0) }
    }
}

impl KeyboardAnimation {
    /// 此刻键盘盖住的高度，以及动画还在不在进行
    fn value(&self, now: Instant) -> (f32, bool) {
        let t = secs(now);
        (self.k.value(t), !self.k.done(t))
    }

    fn retarget(&mut self, to: f32, now: Instant, duration: Duration) {
        self.k.redirect(to, secs(now), duration.as_secs_f32(), 0.0, Curve::EASE_OUT);
    }
}

pub(crate) struct WindowState {
    pub(crate) size: Size<Px>,
    pub(crate) scale_factor: f32,
    safe_area: Insets<Px>,
    keyboard: KeyboardAnimation,
    /// 此刻键盘盖住的高度（逻辑像素）
    keyboard_overlap: f32,
    pub(crate) active: bool,
    pub(crate) pointer: Point<Px>,
    pub(crate) modifiers: Mods,
}

impl WindowState {
    /// 安全区与键盘两组留白，每条边取较大者
    fn insets(&self) -> Insets<Px> {
        let mut insets = self.safe_area;
        insets.bottom = insets.bottom.max(Px(self.keyboard_overlap));
        insets
    }
}

pub(crate) struct WindowInner {
    pub(crate) state: RefCell<WindowState>,
    handler: RefCell<Option<Box<dyn PaneEvents>>>,
    pub(crate) text: RefCell<TextSession>,
    pub(crate) gestures: RefCell<TouchReader>,
    hold_gen: Cell<u64>,
    hold_target: Cell<Option<Instant>>,
    view: Retained<SilkyView>,
    keyboard_observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

impl WindowInner {
    pub(crate) fn new(view: &SilkyView, lifecycle: Lifecycle) -> Rc<Self> {
        let bounds = view.bounds();
        Rc::new(Self {
            state: RefCell::new(WindowState {
                size: Size::new(Px(bounds.size.width as f32), Px(bounds.size.height as f32)),
                scale_factor: view.contentScaleFactor() as f32,
                safe_area: safe_area(view),
                keyboard: KeyboardAnimation::default(),
                keyboard_overlap: 0.0,
                active: lifecycle == Lifecycle::Active,
                pointer: Point::default(),
                modifiers: Mods::default(),
            }),
            handler: RefCell::new(None),
            text: RefCell::default(),
            gestures: RefCell::new(TouchReader::new()),
            hold_gen: Cell::new(0),
            hold_target: Cell::new(None),
            view: view.retain(),
            keyboard_observers: observe_keyboard(),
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

    pub(crate) fn view_layout_changed(&self, view: &SilkyView) {
        let bounds = view.bounds();
        let new_size = Size::new(Px(bounds.size.width as f32), Px(bounds.size.height as f32));
        let scale = view.contentScaleFactor() as f32;
        {
            let mut state = self.state.borrow_mut();
            if state.size == new_size && state.scale_factor == scale {
                return;
            }
            state.size = new_size;
            state.scale_factor = scale;
        }
        self.with_handler(|h| h.resize(new_size, scale));
        // 新尺寸在 UIKit 显示之前就画好：旋转时不会拉伸上一帧
        self.run_frame();
    }

    pub(crate) fn safe_area_changed(&self, view: &SilkyView) {
        let safe = safe_area(view);
        let insets = {
            let mut state = self.state.borrow_mut();
            if state.safe_area == safe {
                return;
            }
            state.safe_area = safe;
            state.insets()
        };
        self.with_handler(|h| h.insets(insets));
    }

    pub(crate) fn lifecycle_changed(&self, phase: Lifecycle) {
        let active = phase == Lifecycle::Active;
        let changed = std::mem::replace(&mut self.state.borrow_mut().active, active) != active;
        if changed {
            self.with_handler(|h| h.active(active));
        }
        if phase != Lifecycle::Fill {
            request_frame();
        }
    }

    /// 键盘要动了：留白跟着它一起动画
    fn keyboard_will_change(&self, overlap: f32, duration: Duration) {
        let now = Instant::now();
        {
            let mut state = self.state.borrow_mut();
            state.keyboard.retarget(overlap, now, duration);
        }
        request_frame();
    }

    /// 推进键盘留白的动画；返回动画是否还在进行
    fn step_keyboard(&self) -> bool {
        let (changed, animating, insets) = {
            let mut state = self.state.borrow_mut();
            let (value, animating) = state.keyboard.value(Instant::now());
            let changed = state.keyboard_overlap != value;
            state.keyboard_overlap = value;
            (changed, animating, state.insets())
        };
        if changed {
            self.with_handler(|h| h.insets(insets));
        }
        animating
    }

    /// 画一帧；画完（不在界面的更新里了）再把输入框的变化告诉 UIKit
    pub(crate) fn run_frame(&self) {
        let animating = self.step_keyboard();
        self.poll_gestures();
        self.with_handler(|h| h.frame());
        text_input::sync_after_frame(self);
        if animating {
            request_frame();
        } else {
            self.sync_hold_timer();
        }
    }

    /// 按手势等待长按的时刻安排或取消一次性定时器，不在等待期间每帧空转 DisplayLink
    pub(crate) fn sync_hold_timer(&self) {
        let Some(since) = self.gestures.borrow().pending_since() else {
            self.hold_gen.set(self.hold_gen.get().wrapping_add(1));
            self.hold_target.set(None);
            return;
        };
        let deadline = since + crate::gestures::tuning().hold;
        if self.hold_target.get() == Some(deadline) {
            return;
        }
        let gen = self.hold_gen.get().wrapping_add(1);
        self.hold_gen.set(gen);
        self.hold_target.set(Some(deadline));
        let delay = deadline.saturating_duration_since(Instant::now());
        if delay.is_zero() {
            self.hold_target.set(None);
            if self.poll_gestures() {
                request_frame();
            }
            return;
        }
        if let Ok(when) = dispatch2::DispatchTime::try_from(delay) {
            let _ = dispatch2::DispatchQueue::main().after(when, move || {
                let Some(pane) = state().and_then(|s| s.pane()) else { return };
                if pane.hold_gen.get() != gen {
                    return;
                }
                pane.hold_target.set(None);
                if pane.poll_gestures() {
                    request_frame();
                } else {
                    pane.sync_hold_timer();
                }
            });
        }
    }

    /// 等长按的手势；返回是否有事件派出
    fn poll_gestures(&self) -> bool {
        let events = self.gestures.borrow_mut().poll(Instant::now());
        let any = !events.is_empty();
        for e in events {
            self.dispatch(e);
        }
        any
    }
}

impl Drop for WindowInner {
    fn drop(&mut self) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in &self.keyboard_observers {
            // SAFETY: 移除这个窗口自己登记的观察者
            unsafe { center.removeObserver(observer.as_ref()) };
        }
    }
}

fn safe_area(view: &SilkyView) -> Insets<Px> {
    let insets = view.safeAreaInsets();
    Insets { top: Px(insets.top as f32), right: Px(insets.right as f32), bottom: Px(insets.bottom as f32), left: Px(insets.left as f32) }
}

pub(crate) fn request_frame() {
    if let Some(state) = state() {
        state.request_frame();
    }
}

/// 订阅键盘位置的变化。回调只记下目标并请求一帧，由帧去应用（不在 UIKit 的回调里改界面）
fn observe_keyboard() -> Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>> {
    let center = NSNotificationCenter::defaultCenter();
    let handler = RcBlock::new(|notification: NonNull<NSNotification>| {
        // SAFETY: UIKit 传来的通知有效
        let notification = unsafe { notification.as_ref() };
        let Some(state) = state() else { return };
        let (Some(pane), Some(view)) = (state.pane(), state.view()) else {
            return;
        };
        let info = notification.userInfo();
        let duration = info
            .as_ref()
            // SAFETY: 这个键的值是 NSNumber
            .and_then(|info| unsafe { info.objectForKey(UIKeyboardAnimationDurationUserInfoKey) })
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .map_or(0.25, |number| number.doubleValue());
        // SAFETY: UIKit 的常量
        let is_hide = &*notification.name() == unsafe { UIKeyboardWillHideNotification };
        let overlap = if is_hide {
            0.0
        } else {
            info.as_ref()
                // SAFETY: 这个键的值是包着 CGRect 的 NSValue
                .and_then(|info| unsafe { info.objectForKey(UIKeyboardFrameEndUserInfoKey) })
                .and_then(|value| value.downcast::<NSValue>().ok())
                .map_or(0.0, |value| {
                    // SAFETY: NSValue 里是屏幕坐标的 CGRect
                    let frame = unsafe { value.CGRectValue() };
                    // 屏幕坐标与窗口坐标在 iPad 分屏、台前调度下不同
                    let screen = view.window().map(|pane| pane.screen());
                    let frame = match screen {
                        Some(screen) => view.convertRect_fromCoordinateSpace(frame, &screen.coordinateSpace()),
                        None => view.convertRect_fromView(frame, None),
                    };
                    let bounds = view.bounds();
                    (bounds.size.height - frame.origin.y).max(0.0) as f32
                })
        };
        pane.keyboard_will_change(overlap, Duration::from_secs_f64(duration.max(0.0)));
    });
    let mut observers = Vec::new();
    // SAFETY: UIKit 的键盘通知名
    for name in unsafe { [UIKeyboardWillChangeFrameNotification, UIKeyboardWillHideNotification] } {
        // SAFETY: 回调是 'static 的，只碰主线程上的状态；键盘通知在主线程上发出
        let observer = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &handler) };
        observers.push(observer);
    }
    observers
}

/// 渲染器拿的视图句柄。视图归 Host 所有、进程存活期间一直在
#[derive(Debug)]
struct UiKitTarget {
    view: NonNull<c_void>,
}

// SAFETY: 句柄只是个指针；wgpu 只在主线程上（画帧的线程）用它建表面
unsafe impl Send for UiKitTarget {}
// SAFETY: 同上
unsafe impl Sync for UiKitTarget {}

impl HasWindowHandle for UiKitTarget {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::UiKit(UiKitWindowHandle::new(self.view));
        // SAFETY: 视图在进程存活期间一直有效
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for UiKitTarget {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::uikit())
    }
}

pub(crate) struct IosWindow {
    inner: Rc<WindowInner>,
}

impl IosWindow {
    pub(crate) fn new(inner: Rc<WindowInner>) -> Self {
        Self { inner }
    }
}

impl Drop for IosWindow {
    fn drop(&mut self) {
        if let Some(state) = state() {
            let ours = state.pane.borrow().as_ref().is_some_and(|w| Rc::ptr_eq(w, &self.inner));
            if ours {
                state.pane.borrow_mut().take();
            }
        }
    }
}

impl NativePane for IosWindow {
    fn target(&self) -> Option<Arc<dyn WindowTarget>> {
        let view = NonNull::from(&*self.inner.view).cast();
        Some(Arc::new(UiKitTarget { view }))
    }

    fn logical_size(&self) -> Size<Px> {
        self.inner.state.borrow().size
    }

    fn device_size(&self) -> [u32; 2] {
        let state = self.inner.state.borrow();
        let s = state.scale_factor;
        [(f32::from(state.size.width) * s).round().max(1.0) as u32, (f32::from(state.size.height) * s).round().max(1.0) as u32]
    }

    fn scale_factor(&self) -> f32 {
        self.inner.state.borrow().scale_factor
    }

    fn insets(&self) -> Insets<Px> {
        self.inner.state.borrow().insets()
    }

    fn is_active(&self) -> bool {
        self.inner.state.borrow().active
    }

    fn request_frame(&self) {
        request_frame();
    }

    fn frame_interval(&self) -> Option<Duration> {
        state().and_then(|s| platform::frame_interval(s.mtm))
    }

    fn set_cursor(&self, _cursor: CursorKind) {}

    /// 输入框聚焦 / 失焦：在画帧途中被调用，这里不能回头查询输入框（见 text_input::sync_after_frame）
    fn update_ime(&self, enabled: bool, _area: Option<Rect<Px>>) {
        text_input::set_active(&self.inner, enabled);
    }

    fn set_title(&self, _title: &str) {}

    fn set_handler(&self, handler: Box<dyn PaneEvents>) {
        *self.inner.handler.borrow_mut() = Some(handler);
    }
}
