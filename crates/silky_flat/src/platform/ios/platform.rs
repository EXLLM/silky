//! iOS 进程级的状态与 Platform 实现。全部在 UIKit 与界面共用的主线程上

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{ClassType, MainThreadMarker, msg_send};
use objc2_foundation::{NSLocale, NSString, NSURL};
use objc2_ui_kit::{UIApplication, UIBackgroundTaskIdentifier, UIPasteboard, UIScreen, UITraitEnvironment, UIUserInterfaceStyle, UIWindow};

use super::app::SilkyAppDelegate;
use super::display_link::DisplayLink;
use super::view::{SilkyView, SilkyViewController};
use super::pane::{IosWindow, WindowInner};
use crate::executor::Wake as WakeFn;
use crate::platform::url_policy::is_openable_url;
use crate::platform::{call_slot, ColorScheme, Platform, NativePane, StatusBarStyle, PaneOptions};
use crate::typeset::FontSources;
use crate::{Pick, Str};

thread_local! {
    static STATE: RefCell<Option<Rc<IosState>>> = const { RefCell::new(None) };
    static ON_WAKE: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

pub(crate) fn state() -> Option<Rc<IosState>> {
    STATE.with(|state| state.borrow().clone())
}

/// 应用所处的阶段（场景代理报告）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    /// 可见、即将可以交互
    Foreground,
    /// 可见并可以交互
    Active,
    /// 可见但不接收输入（来电、控制中心盖着）
    Inactive,
    /// 不可见
    Fill,
}

/// 场景连上时建好的 UIKit 对象
pub(crate) struct Host {
    pub(crate) ui_window: Retained<UIWindow>,
    pub(crate) view_controller: Retained<SilkyViewController>,
    pub(crate) view: Retained<SilkyView>,
}

pub(crate) struct IosState {
    pub(crate) mtm: MainThreadMarker,
    pending_launch: RefCell<Option<Box<dyn FnOnce()>>>,
    pub(crate) host: RefCell<Option<Host>>,
    pub(crate) pane: RefCell<Option<Rc<WindowInner>>>,
    display_link: RefCell<Option<DisplayLink>>,
    pub(crate) lifecycle: Cell<Lifecycle>,
    pub(crate) status_bar_style: Cell<StatusBarStyle>,
    /// 界面定下的深浅色（见 Platform::set_color_scheme，None 为跟随系统）
    appearance: Cell<Option<bool>>,
    /// 切到后台时调用（见 Platform::set_on_background）
    on_background: RefCell<Option<Box<dyn FnMut()>>>,
    /// 进后台时向系统要的一段运行时间（约 30 秒）：正在写的回复能写完、发出通知，不在切走的那一刻就被挂起
    background_task: Cell<Option<UIBackgroundTaskIdentifier>>,
}

fn interface_style(dark: Option<bool>) -> UIUserInterfaceStyle {
    match dark {
        None => UIUserInterfaceStyle::Unspecified,
        Some(false) => UIUserInterfaceStyle::Light,
        Some(true) => UIUserInterfaceStyle::Dark,
    }
}

impl IosState {
    fn new(mtm: MainThreadMarker) -> Rc<Self> {
        Rc::new(Self {
            mtm,
            pending_launch: RefCell::new(None),
            host: RefCell::new(None),
            pane: RefCell::new(None),
            display_link: RefCell::new(None),
            lifecycle: Cell::new(Lifecycle::Foreground),
            status_bar_style: Cell::new(StatusBarStyle::Automatic),
            appearance: Cell::new(None),
            on_background: RefCell::new(None),
            background_task: Cell::new(None),
        })
    }

    pub(crate) fn pane(&self) -> Option<Rc<WindowInner>> {
        self.pane.borrow().clone()
    }

    pub(crate) fn view(&self) -> Option<Retained<SilkyView>> {
        self.host.borrow().as_ref().map(|host| host.view.clone())
    }

    pub(crate) fn view_controller(&self) -> Option<Retained<SilkyViewController>> {
        self.host.borrow().as_ref().map(|host| host.view_controller.clone())
    }

    /// UIKit 给了窗口（场景连上，或没有场景时的启动），场景重连时还会再来一次
    pub(crate) fn host_ready(&self, host: Host) {
        host.ui_window.setOverrideUserInterfaceStyle(interface_style(self.appearance.get()));
        *self.host.borrow_mut() = Some(host);
        self.trait_changed();
        if self.display_link.borrow().is_none() {
            *self.display_link.borrow_mut() = Some(DisplayLink::new(self.mtm));
        }
        let launch = self.pending_launch.borrow_mut().take();
        match launch {
            Some(launch) => launch(),
            // 重连的场景把已有的界面放进新的 UIWindow
            None => self.request_frame(),
        }
    }

    /// 系统外观可能变了（视图控制器的 traitCollectionDidChange）。读屏幕的：窗口定了外观时它自己的特征是定下的那个
    pub(crate) fn trait_changed(&self) {
        // SAFETY: 主线程上读一个枚举属性
        let style = self.host.borrow().as_ref().map(|host| unsafe { host.ui_window.screen().traitCollection().userInterfaceStyle() });
        let dark = match style {
            Some(UIUserInterfaceStyle::Dark) => Some(true),
            Some(UIUserInterfaceStyle::Light) => Some(false),
            _ => None,
        };
        if crate::platform::report_system_dark(dark)
            && let Some(pane) = self.pane()
        {
            pane.with_handler(|h| h.theme_changed());
        }
    }

    pub(crate) fn request_frame(&self) {
        if let Some(link) = self.display_link.borrow().as_ref() {
            link.request_frame();
        }
    }

    /// 连续出帧时不反复暂停 CADisplayLink，画完没有后续请求再停下。
    pub(crate) fn on_vsync(&self) {
        if let Some(link) = self.display_link.borrow().as_ref() {
            link.begin_frame();
        }
        if let Some(pane) = self.pane() {
            pane.run_frame();
        }
        if let Some(link) = self.display_link.borrow().as_ref() {
            link.end_frame();
        }
    }

    pub(crate) fn set_lifecycle(&self, phase: Lifecycle) {
        if self.lifecycle.replace(phase) == phase {
            return;
        }
        if let Some(pane) = self.pane() {
            pane.lifecycle_changed(phase);
        }
        if phase == Lifecycle::Fill {
            self.begin_background_task();
        } else {
            self.end_background_task();
        }
        // 进了后台几秒就被挂起，之后系统随时可能杀掉进程，不会再有回调（applicationWillTerminate 基本等不到）
        if phase == Lifecycle::Fill {
            call_slot(&self.on_background, |f| f());
        }
    }

    fn begin_background_task(&self) {
        if self.background_task.get().is_some() {
            return;
        }
        // 时间到了必须交还，否则系统直接杀掉进程
        let expired = RcBlock::new(|| {
            if let Some(state) = state() {
                state.end_background_task();
            }
        });
        let id = UIApplication::sharedApplication(self.mtm).beginBackgroundTaskWithExpirationHandler(Some(&expired));
        self.background_task.set(Some(id));
    }

    fn end_background_task(&self) {
        if let Some(id) = self.background_task.take() {
            UIApplication::sharedApplication(self.mtm).endBackgroundTask(id);
        }
    }

    pub(crate) fn memory_warning(&self) {
        log::warn!("系统内存紧张");
    }

    pub(crate) fn open_urls(&self, urls: Vec<String>) {
        log::info!("收到 {} 个要打开的网址（应用还没有处理它们）", urls.len());
    }
}

/// 主队列上的回调排着、还没跑：一串唤醒只排一次
static WAKE_PENDING: AtomicBool = AtomicBool::new(false);

/// 跑前台任务（见 call_slot）
fn run_on_wake() {
    WAKE_PENDING.store(false, Ordering::Release);
    ON_WAKE.with(|w| call_slot(w, |f| f()));
}

/// 系统的首选语言（BCP 47，如 zh-Hans-CN）：决定 CJK 字形的回退顺序
fn preferred_language() -> Option<String> {
    let languages = NSLocale::preferredLanguages();
    languages.iter().next().map(|l| l.to_string())
}

/// 汉字用的字体族，系统语言对应的那个排最前（同一个汉字在中日韩的写法不同）。
/// 不给的话汉字交给回退：cosmic-text 在 iOS 上用的是 Linux 的回退表（全是 Noto 的名字），一个也找不到，
/// 汉字就落到字体库里随便哪个有汉字的字体上（冬青黑体、韩文字体），同一段话里字形混杂
fn cjk_candidates(language: &str) -> Vec<String> {
    let tag = language.replace('_', "-").to_ascii_lowercase();
    let first = if tag.starts_with("ja") {
        "Hiragino Sans"
    } else if tag.starts_with("ko") {
        "Apple SD Gothic Neo"
    } else if tag.starts_with("zh") && (tag.contains("-hk") || tag.contains("-mo")) {
        "PingFang HK"
    } else if tag.starts_with("zh") && (tag.contains("-tw") || tag.contains("-hant")) {
        "PingFang TC"
    } else {
        "PingFang SC"
    };
    std::iter::once(first).chain(["PingFang SC", "PingFang TC", "PingFang HK", "Hiragino Sans"]).map(String::from).collect()
}

pub struct IosPlatform {
    state: Rc<IosState>,
}

impl IosPlatform {
    /// 只能在主线程上调用
    pub fn new() -> Self {
        let mtm = MainThreadMarker::new().expect("iOS 平台只能在主线程上创建");
        let state = state().unwrap_or_else(|| {
            let state = IosState::new(mtm);
            STATE.with(|slot| *slot.borrow_mut() = Some(state.clone()));
            state
        });
        Self { state }
    }
}

impl Default for IosPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl Platform for IosPlatform {
    fn run(&self, on_launch: Box<dyn FnOnce()>) {
        *self.state.pending_launch.borrow_mut() = Some(on_launch);
        let delegate = NSString::from_class(SilkyAppDelegate::class());
        UIApplication::main(None, Some(&delegate), self.state.mtm);
    }

    fn quit(&self) {
        // iOS 应用不能自己退出
        log::warn!("iOS 应用不能以程序退出");
    }

    fn waker(&self) -> WakeFn {
        Arc::new(|| {
            if !WAKE_PENDING.swap(true, Ordering::AcqRel) {
                dispatch2::DispatchQueue::main().exec_async(run_on_wake);
            }
        })
    }

    fn set_on_wake(&self, f: Box<dyn FnMut()>) {
        ON_WAKE.with(|w| *w.borrow_mut() = Some(f));
    }

    fn set_on_background(&self, f: Box<dyn FnMut()>) {
        *self.state.on_background.borrow_mut() = Some(f);
    }

    /// 窗口的 overrideUserInterfaceStyle：系统的编辑菜单、键盘跟着换
    fn set_color_scheme(&self, scheme: ColorScheme) {
        let dark = scheme.forced_dark();
        if self.state.appearance.replace(dark) == dark {
            return;
        }
        if let Some(host) = self.state.host.borrow().as_ref() {
            host.ui_window.setOverrideUserInterfaceStyle(interface_style(dark));
        }
        // 换回跟随系统：重读一次
        self.state.trait_changed();
    }

    fn open_pane(&self, _options: &PaneOptions) -> Result<Box<dyn NativePane>> {
        if self.state.pane.borrow().is_some() {
            return Err(anyhow!("iOS 只有一个全屏窗口，已经开过了"));
        }
        let view = self.state.view().ok_or_else(|| anyhow!("UIKit 还没有给窗口：在启动回调里开窗口"))?;
        let inner = WindowInner::new(&view, self.state.lifecycle.get());
        *self.state.pane.borrow_mut() = Some(inner.clone());
        self.state.request_frame();
        Ok(Box::new(IosWindow::new(inner)))
    }

    fn font_sources(&self) -> FontSources {
        FontSources {
            // 系统字体目录在沙盒里可读；fontdb 递归读子目录（Core、CoreUI、LanguageSupport……）
            dirs: vec![PathBuf::from("/System/Library/Fonts")],
            data: Vec::new(),
            emoji_rasterizer: None,
            cjk_candidates: cjk_candidates(preferred_language().as_deref().unwrap_or_default()),
            ui_candidates: [".SF UI Text", ".SF UI", "SF Pro Text", "SF Pro", "Helvetica Neue", "PingFang SC"].map(String::from).to_vec(),
            ui_fallback: None,
            locale: preferred_language(),
        }
    }

    fn gpu_backends(&self) -> wgpu::Backends {
        wgpu::Backends::METAL
    }

    fn prefers_mailbox(&self) -> bool {
        true
    }

    fn frames_wait_for_vsync(&self) -> bool {
        true
    }

    fn clipboard_text(&self) -> Option<String> {
        let pasteboard = UIPasteboard::generalPasteboard();
        // SAFETY: `string` 返回可空的 NSString
        let string: Option<Retained<NSString>> = unsafe { msg_send![&pasteboard, string] };
        string.map(|string| string.to_string())
    }

    fn set_clipboard_text(&self, text: String) {
        {
            let pasteboard = UIPasteboard::generalPasteboard();
            let text = NSString::from_str(&text);
            // SAFETY: `setString:` 接受可空的 NSString
            let _: () = unsafe { msg_send![&pasteboard, setString: &*text] };
        }
    }

    fn open_url(&self, url: &str) {
        // 网址可能来自不可信的内容、带着令牌：与 Android 一样先检查，也不写进日志
        if !is_openable_url(url) {
            log::warn!("拒绝打开不允许或格式不对的网址");
            return;
        }
        let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
            log::warn!("网址格式不对，打不开");
            return;
        };
        let application = UIApplication::sharedApplication(self.state.mtm);
        // SAFETY: `openURL:options:completionHandler:` 接受空的选项字典与 nil 的完成回调
        unsafe {
            let options = objc2_foundation::NSDictionary::<NSString, objc2::runtime::AnyObject>::new();
            let _: () = msg_send![&application, openURL: &*url, options: &*options, completionHandler: std::ptr::null::<objc2::runtime::AnyObject>()];
        }
    }

    /// 系统的文档选择框：选中的文件是导入进应用临时目录的副本，文件夹整个复制一份（见 picker.rs）
    fn pick(&self, what: Pick, _title: Str) -> crate::PathPick {
        match what {
            Pick::Folder => super::picker::pick_folder(),
            _ => super::picker::pick_files(&[], what == Pick::Files),
        }
        .into()
    }
}

/// 刷新间隔：屏幕的最高刷新率（ProMotion 屏在 Info.plist 允许时是 120 Hz）
pub(crate) fn frame_interval(mtm: MainThreadMarker) -> Option<Duration> {
    #[allow(deprecated)]
    let fps = UIScreen::mainScreen(mtm).maximumFramesPerSecond();
    (fps > 0).then(|| Duration::from_secs_f64(1.0 / fps as f64))
}
