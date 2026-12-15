//! Android 进程级的状态与 Platform 实现。
//!
//! 界面跑在 Android 的 UI 线程上：bridge.rs 里的 JNI 入口经线程局部变量拿到这里的状态，
//! 所以这些状态都是单线程的（Rc / RefCell），只有 Java 桥会被别的线程用到

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use futures::channel::oneshot;
use parking_lot::RwLock;
use raw_window_handle::{
    AndroidDisplayHandle, AndroidNdkWindowHandle, DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WindowHandle,
};

use super::java::JavaBridge;
use super::looper::{self, Wake};
use super::ndk;
use super::pane::{AndroidWindow, WindowInner};
use super::{fonts, ime};
use crate::executor::Wake as WakeFn;
use crate::geometry::*;
use crate::platform::url_policy::is_openable_url;
use crate::platform::{call_slot, ColorScheme, Platform, NativePane, StatusBarStyle, PaneOptions};
use crate::typeset::FontSources;
use crate::{Pick, Str};

thread_local! {
    static STATE: RefCell<Option<Rc<AndroidState>>> = const { RefCell::new(None) };
}

/// Java 壳，任何线程都能用：全局引用与方法号在所有线程上有效，Java 方法自己转到 UI 线程
static JAVA: RwLock<Option<Arc<JavaBridge>>> = RwLock::new(None);

// SAFETY: JavaBridge 只持有一个 JNI 全局引用与方法号，JNI 规范允许任何已附加的线程使用
unsafe impl Send for JavaBridge {}
// SAFETY: 同上；JavaBridge 没有内部可变性
unsafe impl Sync for JavaBridge {}

pub(crate) fn java() -> Option<Arc<JavaBridge>> {
    JAVA.read().clone()
}

pub(crate) fn set_java(bridge: Option<JavaBridge>) {
    *JAVA.write() = bridge.map(Arc::new);
}

/// 应用要的状态栏样式（传给 Java 的编码）。重建的 Activity 从壳的默认值开始，所以记在这里
static STATUS_BAR_STYLE: AtomicI32 = AtomicI32::new(0);
/// 交给系统的深浅色（见 set_color_scheme）：-1 还没交代过
static NIGHT_MODE: AtomicI32 = AtomicI32::new(-1);

/// 应用定了深浅色：Activity 报来的 uiMode 是定下的那个，不是系统的
pub(crate) fn night_forced() -> bool {
    matches!(NIGHT_MODE.load(Ordering::Relaxed), 1 | 2)
}

pub fn set_status_bar_style(style: StatusBarStyle) {
    let code = match style {
        StatusBarStyle::Automatic => 0,
        StatusBarStyle::DarkContent => 1,
        StatusBarStyle::LightContent => 2,
    };
    STATUS_BAR_STYLE.store(code, Ordering::Relaxed);
    if let Some(java) = java() {
        java.set_status_bar_style(code);
    }
}

pub fn request_notification_permission() {
    if let Some(java) = java() {
        java.request_notification_permission();
    }
}

/// 省电模式开着，或者机身已经热到系统开始限频（THERMAL_STATUS_MODERATE 及以上）
pub fn power_saving() -> bool {
    java().is_some_and(|java| {
        let s = java.power_state();
        s & 1 != 0 || (s >> 8) >= 2
    })
}

pub fn post_notification(title: &str, body: &str) {
    if let Some(java) = java() {
        java.post_notification(title, body);
    }
}

/// 前台服务的开关：开着时应用切到后台也不会被系统杀掉（长任务开始时开、全部结束时关）。title、text 是常驻通知上的字
pub fn keep_alive(on: bool, title: &str, text: &str) {
    if let Some(java) = java() {
        java.set_keep_alive(on, title, text);
    }
}

/// `Context.getFilesDir()`，第一个 Activity 创建时读一次
static FILES_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 应用的私有存储目录（Android 应用进程没有可写的家目录）
pub fn files_dir() -> Option<&'static Path> {
    FILES_DIR.get().map(PathBuf::as_path)
}

pub(crate) fn set_files_dir(dir: PathBuf) {
    FILES_DIR.set(dir).ok();
}

/// 安装时解压出来的 .so 所在的目录，第一个 Activity 创建时读一次
static NATIVE_LIB_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 应用唯一能执行文件的地方（Android 10 起）：随 APK 带的小程序以 lib*.so 的名字放在这里
pub fn native_lib_dir() -> Option<&'static Path> {
    NATIVE_LIB_DIR.get().map(PathBuf::as_path)
}

pub(crate) fn set_native_lib_dir(dir: PathBuf) {
    NATIVE_LIB_DIR.set(dir).ok();
}

/// 共享存储的根目录，有“所有文件访问”时才有：启动时和每次回到前台时重读（对方可能刚在系统设置里改过）
static SHARED: RwLock<Option<PathBuf>> = RwLock::new(None);

/// 可以直接按路径读写的手机存储（`/storage/emulated/0`）；没有“所有文件访问”时为 None
pub fn shared_storage() -> Option<PathBuf> {
    SHARED.read().clone()
}

pub(crate) fn refresh_shared_storage() {
    *SHARED.write() = java().and_then(|java| java.shared_path()).map(PathBuf::from);
}

/// 打开系统设置里给这个应用开“所有文件访问”的那一页（Android 10 上是存储权限的弹框）
pub fn request_all_files_access() {
    if let Some(java) = java() {
        java.request_all_files_access();
    }
}

/// 系统的文件夹选择框，返回文件夹本身的路径（不复制）。要有“所有文件访问”才读写得了；
/// 只认手机存储里的文件夹，网盘之类的报错
pub fn pick_folder_path() -> crate::PathPick {
    super::picker::pick_folder_path().into()
}

/// 系统的文件选择框（ACTION_OPEN_DOCUMENT）：按 MIME 类型过滤（空为不过滤），选中的文件复制进缓存目录
pub fn pick_files(mime_types: &[&str], multiple: bool) -> crate::PathPick {
    super::picker::pick(mime_types, multiple).into()
}

/// 系统的文件夹选择框（ACTION_OPEN_DOCUMENT_TREE）：整个文件夹复制进缓存目录，返回那一份的路径
pub fn pick_folder() -> crate::PathPick {
    super::picker::pick_folder().into()
}

pub(crate) fn state() -> Option<Rc<AndroidState>> {
    STATE.with(|state| state.borrow().clone())
}

pub(crate) fn set_state(state: Rc<AndroidState>) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

/// 应用的生命周期阶段
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Lifecycle {
    Foreground,
    Active,
    Inactive,
    Fill,
}

/// Activity 报告的设备属性
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeviceConfig {
    /// `DisplayMetrics.density`：每个逻辑像素对应的物理像素
    pub(crate) density: f32,
    pub(crate) dark: bool,
    pub(crate) refresh_rate: f32,
    pub(crate) screen_width: i32,
    pub(crate) screen_height: i32,
}

/// 从 SurfaceView 的 Surface 取来的 ANativeWindow
pub(crate) struct NativeSurface {
    pane: NonNull<ndk::ANativeWindow>,
}

impl NativeSurface {
    /// # Safety
    /// `pane` 必须来自 `ANativeWindow_fromSurface`（它取得了一个引用）
    pub(crate) unsafe fn from_acquired(pane: NonNull<ndk::ANativeWindow>) -> Self {
        Self { pane }
    }

    pub(crate) fn raw(&self) -> RawAndroidWindow {
        RawAndroidWindow(self.pane.cast())
    }

    pub(crate) fn size(&self) -> Size<i32> {
        // SAFETY: 持有引用期间窗口一直有效
        unsafe {
            Size::new(
                ndk::ANativeWindow_getWidth(self.pane.as_ptr()).max(1),
                ndk::ANativeWindow_getHeight(self.pane.as_ptr()).max(1),
            )
        }
    }
}

impl Drop for NativeSurface {
    fn drop(&mut self) {
        // SAFETY: 释放 ANativeWindow_fromSurface 取得的引用
        unsafe { ndk::ANativeWindow_release(self.pane.as_ptr()) };
    }
}

/// wgpu 用来建绘制表面的原始句柄
#[derive(Clone, Debug)]
pub(crate) struct RawAndroidWindow(NonNull<c_void>);

// SAFETY: ANativeWindow 指针可以在任何线程上用；wgpu 只是把它交给表面的构造函数
unsafe impl Send for RawAndroidWindow {}
// SAFETY: 同上
unsafe impl Sync for RawAndroidWindow {}

impl HasWindowHandle for RawAndroidWindow {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(self.0));
        // SAFETY: 平台在释放 ANativeWindow 之前先放掉了所有用它建的表面（见 surface_destroyed）
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for RawAndroidWindow {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Android(AndroidDisplayHandle::new());
        // SAFETY: Android 没有需要比它活得久的显示连接
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

pub(crate) struct AndroidState {
    pub(crate) device: Cell<DeviceConfig>,
    pub(crate) surface: RefCell<Option<NativeSurface>>,
    pending_launch: RefCell<Option<Box<dyn FnOnce()>>>,
    pub(crate) pane: RefCell<Option<Rc<WindowInner>>>,
    choreographer: Cell<*mut ndk::AChoreographer>,
    vsync_pending: Cell<bool>,
    long_press_pending: Cell<bool>,
    pub(crate) lifecycle: Cell<Lifecycle>,
    pub(crate) window_focused: Cell<bool>,
    /// Java 送来的最近一次四边留白（物理像素）：安全区 LTRB，然后是软键盘 LTRB
    pub(crate) insets_px: Cell<[i32; 8]>,
    wake: Arc<Wake>,
    locale: String,
    /// 切到后台时调用（见 Platform::set_on_background）
    on_background: RefCell<Option<Box<dyn FnMut()>>>,
}

impl AndroidState {
    /// 在 UI 线程上、Activity.onCreate 时调用
    pub(crate) fn new(device: DeviceConfig, locale: &str) -> Result<Rc<Self>> {
        let wake = looper::install()?;
        // SAFETY: 在有 looper 的 UI 线程上
        let choreographer = unsafe { ndk::AChoreographer_getInstance() };
        anyhow::ensure!(!choreographer.is_null(), "AChoreographer unavailable");
        Ok(Rc::new(Self {
            device: Cell::new(device),
            surface: RefCell::new(None),
            pending_launch: RefCell::new(None),
            pane: RefCell::new(None),
            choreographer: Cell::new(choreographer),
            vsync_pending: Cell::new(false),
            long_press_pending: Cell::new(false),
            lifecycle: Cell::new(Lifecycle::Foreground),
            window_focused: Cell::new(true),
            insets_px: Cell::new([0; 8]),
            wake,
            locale: locale.to_owned(),
            on_background: RefCell::new(None),
        }))
    }

    pub(crate) fn pane(&self) -> Option<Rc<WindowInner>> {
        self.pane.borrow().clone()
    }

    /// 请 Choreographer 在下一个垂直同步回调。用 Java 的 Choreographer（见 SilkyActivity.requestFrame）：
    /// 它先派发这次垂直同步攒下的触点，再跑帧回调，每一帧都画到手指最新的位置。NDK 的 AChoreographer 是另一个
    /// 垂直同步的接收者，回调落在触点之前还是之后全凭运气，拖着的内容一帧不动、下一帧走两步，看上去就是掉帧。
    /// 还没有 Activity（或已经销毁）时才用 NDK 的
    pub(crate) fn request_vsync(&self) {
        if self.vsync_pending.replace(true) {
            return;
        }
        if let Some(java) = java() {
            java.request_frame();
            return;
        }
        // SAFETY: choreographer 属于这个（UI）线程
        unsafe { ndk::AChoreographer_postFrameCallback64(self.choreographer.get(), Some(on_vsync), std::ptr::null_mut()) };
    }

    /// 垂直同步的回调到了：frame_time_nanos 是这次垂直同步的时刻（CLOCK_MONOTONIC，与触点的时间戳同一条时间轴）
    pub(crate) fn vsync(&self, frame_time_nanos: i64) {
        self.vsync_pending.set(false);
        crate::frame_clock::with_vsync(super::input::event_instant(frame_time_nanos), || self.run_frame());
    }

    /// 手指在 since 按下：到 since + 长按时长时检查一次长按。已经排着一次更早的检查时不再排，那次到了会按这次的时刻再排
    pub(crate) fn schedule_long_press(&self, since: Instant) {
        if self.long_press_pending.replace(true) {
            return;
        }
        // 向上取整到毫秒：早到一点点的话 poll 判定还没到时间，又得再排一次
        let left = (since + crate::gestures::tuning().hold).saturating_duration_since(Instant::now());
        let ms = left.as_micros().div_ceil(1000) as u32;
        // SAFETY: 同上
        unsafe { ndk::AChoreographer_postFrameCallbackDelayed64(self.choreographer.get(), Some(on_long_press), std::ptr::null_mut(), ms) };
    }

    /// 画一帧；画完（不在界面的更新里了）再把输入框的变化告诉输入法
    pub(crate) fn run_frame(&self) {
        let Some(pane) = self.pane() else { return };
        if self.surface.borrow().is_none() {
            return;
        }
        pane.with_handler(|h| h.frame());
        ime::sync_after_frame(&pane);
    }

    /// 应用代码与绘制表面都准备好了才启动
    fn try_launch(&self) {
        if self.surface.borrow().is_none() {
            return;
        }
        let Some(launch) = self.pending_launch.borrow_mut().take() else { return };
        launch();
    }

    /// SurfaceView 建好（或重建）了表面
    pub(crate) fn surface_created(&self, surface: NativeSurface) {
        // 换掉旧表面之前先让渲染器放掉它
        if let Some(pane) = self.pane() {
            pane.with_handler(|h| h.surface_changed());
        }
        *self.surface.borrow_mut() = Some(surface);
        if let Some(pane) = self.pane() {
            pane.surface_resized();
            self.request_vsync();
        } else {
            self.try_launch();
        }
    }

    pub(crate) fn surface_changed(&self, _size: Size<i32>) {
        if let Some(pane) = self.pane() {
            pane.surface_resized();
            self.request_vsync();
        }
    }

    pub(crate) fn surface_destroyed(&self) {
        if let Some(pane) = self.pane() {
            pane.with_handler(|h| h.surface_changed());
        }
        self.surface.borrow_mut().take();
    }

    pub(crate) fn set_lifecycle(&self, phase: Lifecycle) {
        if self.lifecycle.replace(phase) == phase {
            return;
        }
        if let Some(pane) = self.pane() {
            pane.lifecycle_changed(phase, self.window_focused.get());
        }
        if phase == Lifecycle::Active {
            refresh_shared_storage();
        }
        // onStop 之后进程是“缓存”的：几秒后被冻结，内存一紧就被杀掉，不会再有回调
        if phase == Lifecycle::Fill {
            call_slot(&self.on_background, |f| f());
        }
    }

    pub(crate) fn set_window_focused(&self, focused: bool) {
        self.window_focused.set(focused);
        if let Some(pane) = self.pane() {
            pane.lifecycle_changed(self.lifecycle.get(), focused);
        }
    }

    pub(crate) fn configuration_changed(&self, device: DeviceConfig) {
        let previous = self.device.replace(device);
        let appearance = !night_forced() && crate::platform::report_system_dark(Some(device.dark));
        if let Some(pane) = self.pane() {
            if appearance {
                pane.with_handler(|h| h.theme_changed());
            }
            if previous.density != device.density {
                pane.surface_resized();
                pane.insets_changed(self.insets_px.get(), device.density);
            }
        }
    }

    pub(crate) fn memory_warning(&self) {
        log::warn!("系统内存紧张");
    }

    pub(crate) fn set_insets(&self, insets: [i32; 8]) {
        self.insets_px.set(insets);
        if let Some(pane) = self.pane() {
            pane.insets_changed(insets, self.device.get().density);
        }
    }

    /// 进程还在、Activity 被销毁又重建：新壳从默认状态开始，把之前交代过的再交代一遍。
    /// 不然聚焦着的输入框拿不到输入连接，键盘打字没有去处
    pub(crate) fn activity_recreated(&self) {
        self.vsync_pending.set(false);
        let Some(java) = java() else { return };
        java.set_status_bar_style(STATUS_BAR_STYLE.load(Ordering::Relaxed));
        if let Some(pane) = self.pane() {
            ime::activity_recreated(&pane, &java);
        }
    }
}

/// 用哪些 wgpu 后端。`debug.silky.backend` 系统属性（vulkan / gl）可以指定；
/// 模拟器默认 GLES：模拟器的 Vulkan 转译层（gfxstream）曾让模拟器宿主进程崩溃，GLES 转译成熟得多
pub(crate) fn preferred_backends() -> wgpu::Backends {
    match ndk::system_property(c"debug.silky.backend").as_deref() {
        Some("vulkan") => return wgpu::Backends::VULKAN,
        Some("gl" | "gles" | "opengl") => return wgpu::Backends::GL,
        _ => {}
    }
    let is_emulator = ndk::system_property(c"ro.kernel.qemu").as_deref() == Some("1")
        || ndk::system_property(c"ro.boot.qemu").as_deref() == Some("1")
        || ndk::system_property(c"ro.hardware").is_some_and(|h| h.contains("ranchu") || h.contains("goldfish"));
    if is_emulator { wgpu::Backends::GL } else { wgpu::Backends::VULKAN | wgpu::Backends::GL }
}

unsafe extern "C" fn on_vsync(frame_time_nanos: i64, _data: *mut c_void) {
    if let Some(state) = state() {
        state.vsync(frame_time_nanos);
    }
}

unsafe extern "C" fn on_long_press(_frame_time_nanos: i64, _data: *mut c_void) {
    if let Some(state) = state() {
        state.long_press_pending.set(false);
        if let Some(pane) = state.pane() {
            pane.poll_gestures(Instant::now());
        }
    }
}

pub struct AndroidPlatform {
    state: Rc<AndroidState>,
}

impl AndroidPlatform {
    /// 在 Activity.onCreate 之后、UI 线程上调用（应用的入口就是在那里运行的）
    pub fn new() -> Self {
        let state = state().expect("crate::platform::android：从 android_main! 给的入口里创建应用");
        Self { state }
    }
}

impl Default for AndroidPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl Platform for AndroidPlatform {
    fn run(&self, on_launch: Box<dyn FnOnce()>) {
        // 事件循环归 Activity：这里只记下启动回调，等绘制表面准备好就运行，然后立即返回
        *self.state.pending_launch.borrow_mut() = Some(on_launch);
        self.state.try_launch();
    }

    fn quit(&self) {
        if let Some(java) = java() {
            java.quit();
        }
    }

    fn waker(&self) -> WakeFn {
        let wake = self.state.wake.clone();
        Arc::new(move || wake.signal())
    }

    fn set_on_wake(&self, f: Box<dyn FnMut()>) {
        looper::set_on_wake(f);
    }

    fn set_on_background(&self, f: Box<dyn FnMut()>) {
        *self.state.on_background.borrow_mut() = Some(f);
    }

    /// Android 12 起按应用设深浅色（UiModeManager.setApplicationNightMode）：系统的文字菜单、启动时的底色跟着换，
    /// 系统记着它，下次启动一开始就是对的。之后 Activity 报来的 uiMode 是定下的那个
    fn set_color_scheme(&self, scheme: ColorScheme) {
        let mode = match scheme {
            ColorScheme::System => 0,
            ColorScheme::Light => 1,
            ColorScheme::Dark => 2,
        };
        if NIGHT_MODE.swap(mode, Ordering::Relaxed) != mode
            && let Some(java) = java()
        {
            java.set_night_mode(mode);
        }
    }

    fn open_pane(&self, _options: &PaneOptions) -> Result<Box<dyn NativePane>> {
        if self.state.pane.borrow().is_some() {
            return Err(anyhow!("Android 只有一个全屏窗口，已经开过了"));
        }
        let inner = WindowInner::new(self.state.device.get(), self.state.insets_px.get(), self.state.lifecycle.get(), self.state.window_focused.get());
        *self.state.pane.borrow_mut() = Some(inner.clone());
        self.state.request_vsync();
        Ok(Box::new(AndroidWindow::new(inner)))
    }

    fn font_sources(&self) -> FontSources {
        fonts::sources(&self.state.locale)
    }

    fn gpu_backends(&self) -> wgpu::Backends {
        preferred_backends()
    }

    fn prefers_mailbox(&self) -> bool {
        // 帧由 Choreographer 驱动，不靠 get_current_texture 阻塞来定节奏；Mailbox 也免得系统拆表面时卡住
        true
    }

    fn frames_wait_for_vsync(&self) -> bool {
        true
    }

    fn clipboard_text(&self) -> Option<String> {
        java()?.clipboard_text()
    }

    fn set_clipboard_text(&self, text: String) {
        if let Some(java) = java() {
            java.set_clipboard_text(&text);
        }
    }

    fn open_url(&self, url: &str) {
        if !is_openable_url(url) {
            log::warn!("拒绝打开不允许或格式不对的网址");
            return;
        }
        if let Some(java) = java() {
            java.open_url(url);
        }
    }

    /// 系统的文档选择框：不能选目录；选中的文件是复制在应用缓存里的副本（见 picker.rs）
    fn pick(&self, what: Pick, _title: Str) -> crate::PathPick {
        if what == Pick::Folder {
            let (tx, rx) = oneshot::channel();
            tx.send(Err(anyhow!("Android 没有目录选择框"))).ok();
            return rx.into();
        }
        super::picker::pick(&[], what == Pick::Files).into()
    }

    /// 写进 MediaStore 的“下载”集合（Download/subdir），文件管理器与别的应用看得到；不需要存储权限（API 29 起）
    fn export_file(&self, path: &std::path::Path, name: &str, subdir: &str) -> crate::Picked<String> {
        super::picker::export(path, name, subdir).into()
    }
}

/// 刷新间隔
pub(crate) fn frame_interval(device: DeviceConfig) -> Option<Duration> {
    (device.refresh_rate > 1.0).then(|| Duration::from_secs_f32(1.0 / device.refresh_rate))
}
