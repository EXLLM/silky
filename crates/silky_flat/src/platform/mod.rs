//! 平台层：事件循环、窗口、剪贴板、文件选择框。桌面端（Linux / Windows / macOS）建在 winit 上，
//! Android 与 iOS 各自直接用系统接口（见 android/、ios/）。

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use anyhow::Result;
use futures::channel::oneshot;

use crate::executor::Wake;
use crate::geometry::*;
use crate::input::RawInput;
use crate::renderer::WindowTarget;
use crate::input::CursorKind;
use crate::typeset::FontSources;
use crate::{Pick, Str};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) mod desktop;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod headless;

#[cfg(target_os = "android")]
pub mod android;

#[cfg(target_os = "ios")]
pub mod ios;

pub(crate) mod url_policy;

/// 系统状态栏图标与文字的颜色
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusBarStyle {
    /// 跟随系统的浅色 / 深色外观
    #[default]
    Automatic,
    /// 深色图标，用于浅色背景
    DarkContent,
    /// 浅色图标，用于深色背景
    LightContent,
}

/// 设置状态栏样式（只有移动端有状态栏）
pub fn set_status_bar_style(style: StatusBarStyle) {
    #[cfg(target_os = "android")]
    android::set_status_bar_style(style);
    #[cfg(target_os = "ios")]
    ios::set_status_bar_style(style);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let _ = style;
}

/// 请求发系统通知的权限（Android 13 起、iOS 都要用户同意）。弹框只能在前台弹，要在用户操作时调用；
/// 系统记着回答，之后再调不会再问。桌面端不需要权限，什么都不做
pub fn request_notification_permission() {
    #[cfg(target_os = "android")]
    android::request_notification_permission();
    #[cfg(target_os = "ios")]
    ios::request_notification_permission();
}

/// 该省着用电：手机开着省电模式（iOS 的低电量模式）、或者热到系统开始限频。桌面端总是 false
pub fn power_saving() -> bool {
    #[cfg(target_os = "android")]
    return android::power_saving();
    #[cfg(target_os = "ios")]
    return ios::power_saving();
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    false
}

/// 发一条系统通知，点按回到应用；没有权限时什么都不发。只有移动端实现，桌面端由应用交给系统命令发
pub fn post_notification(title: &str, body: &str) {
    #[cfg(target_os = "android")]
    android::post_notification(title, body);
    #[cfg(target_os = "ios")]
    ios::post_notification(title, body);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let _ = (title, body);
}

/// 交给存在一格里的回调（窗口的事件处理器、唤醒、切到后台）：回调里可能再调到平台（请求下一帧、换回调），
/// 所以不借着那一格，先取出来，跑完放回去；跑的期间换上了新的就留新的。格子空着（还没设，或正在跑）时为 None
pub(crate) fn call_slot<T: ?Sized, R>(slot: &std::cell::RefCell<Option<Box<T>>>, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let mut held = slot.borrow_mut().take()?;
    let r = f(&mut held);
    let mut slot = slot.borrow_mut();
    if slot.is_none() {
        *slot = Some(held);
    }
    Some(r)
}

/// 界面要的深浅色（同 CSS 的 color-scheme）：跟随系统，或定成浅色、深色
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ColorScheme {
    #[default]
    System,
    Light,
    Dark,
}

impl ColorScheme {
    /// 定成了深色为 Some(true)，跟随系统为 None
    pub fn forced_dark(self) -> Option<bool> {
        match self {
            Self::System => None,
            Self::Light => Some(false),
            Self::Dark => Some(true),
        }
    }
}

/// 系统的浅色 / 深色外观：0 读不到，1 浅色，2 深色
static SYSTEM_DARK: AtomicU8 = AtomicU8::new(0);

/// 系统外观此刻是不是深色；这个平台读不到时为 None。变了时窗口会重画一帧（见 PaneEvents::theme_changed），
/// 界面在 render 里取它就跟得上
pub fn system_dark() -> Option<bool> {
    match SYSTEM_DARK.load(Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// 平台层报告系统外观，返回是否变了
pub(crate) fn report_system_dark(dark: Option<bool>) -> bool {
    let v = match dark {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    SYSTEM_DARK.swap(v, Ordering::Relaxed) != v
}

/// 打开窗口的选项
#[derive(Clone, Debug)]
pub struct PaneOptions {
    pub title: Option<Str>,
    pub app_id: Option<String>,
    /// 初始尺寸（逻辑像素）
    pub size: Option<Size<Px>>,
    pub min_size: Option<Size<Px>>,
    /// 窗口底色（清屏色）
    pub background: crate::Srgba,
}

impl Default for PaneOptions {
    fn default() -> Self {
        Self { title: None, app_id: None, size: None, min_size: None, background: crate::hex_rgb(0xffffff) }
    }
}

/// 软键盘的首字母大写方式
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CapMode {
    Off,
    Words,
    #[default]
    Sentences,
    All,
}

/// 软键盘回车键的含义
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EnterKey {
    #[default]
    Default,
    Send,
    Done,
    Go,
    Search,
    Next,
}

/// 输入框希望软键盘怎样工作
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImeConfig {
    pub correct: bool,
    pub caps: CapMode,
    pub suggest: bool,
    pub enter: EnterKey,
    /// 内容是密钥之类的敏感信息：不让输入法记忆、联想
    pub secret: bool,
    /// 可以换行。单行的输入框（Android）软键盘的回车键显示成 enter 的动作，不出换行键
    pub multiline: bool,
}

impl Default for ImeConfig {
    fn default() -> Self {
        Self { correct: true, caps: CapMode::Sentences, suggest: true, enter: EnterKey::Default, secret: false, multiline: true }
    }
}

/// 焦点输入框此刻的样子，交给输入法。位置一律按 UTF-16 码元计（各平台的输入法都这么数）
#[derive(Clone, Debug, PartialEq)]
pub struct ImeState {
    /// 选区固定的一端与光标那一端（光标可以在前）
    pub anchor: usize,
    pub caret: usize,
    /// 正在组字的一段
    pub preedit: Option<Range<usize>>,
    /// 全文多长
    pub len: usize,
    pub config: ImeConfig,
    /// 能打字（只读、定住的输入框为 false）
    pub editable: bool,
    /// 输入框在窗口里的范围（逻辑像素）：移动端据此判断一次点按是不是点在输入框上
    pub field: Rect<Px>,
}

impl ImeState {
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
}

/// 输入法对焦点输入框做的一次修改。range 为 None 时改的是组字段，没有组字段就是选区
#[derive(Clone, Debug)]
pub enum ImeEdit<'a> {
    /// 换成 text 上屏
    Commit { range: Option<Range<usize>>, text: &'a str },
    /// 换成 text 并标成组字段；cursor 是组字段里的选区（相对 text），None 落在末尾
    Preedit { range: Option<Range<usize>>, text: &'a str, cursor: Option<Range<usize>> },
    /// 组字段原样上屏
    EndPreedit,
    Select(Range<usize>),
}

/// 输入法看、改焦点输入框的接口：先拿 state 看，改都走 apply
pub trait ImeTarget {
    /// 没有在编辑时为 None
    fn state(&mut self) -> Option<ImeState>;
    /// range 里的文字（超出全文的截掉）与实际给出的区间。密文给等长的圆点
    fn text(&mut self, range: Range<usize>) -> Option<(Range<usize>, String)>;
    /// range 在窗口里占的矩形
    fn rect_of(&mut self, range: Range<usize>) -> Option<Rect<Px>>;
    /// 窗口里的点落在第几个码元前
    fn offset_at(&mut self, point: Point<Px>) -> Option<usize>;
    fn apply(&mut self, edit: ImeEdit<'_>);
    /// 文本内容的版本标识 `(目标 id, text_version, is_secret)`：未变时平台可跳过文本切片与哈希
    #[doc(hidden)]
    fn text_key(&mut self) -> Option<(u64, u64, bool)> {
        None
    }
}

/// 平台窗口把事件交给界面的接口（由 Pane 实现）
pub trait PaneEvents {
    /// 该出下一帧了（垂直同步、或平台要求重画）
    fn frame(&mut self);
    /// 返回是否被处理了（没处理的按键，平台可以再交给输入法 / 系统）
    fn input(&mut self, event: RawInput) -> bool;
    /// 触屏：手指按在这里时要不要不等手势判定、直接当鼠标按住（见 TouchReader::hold）
    fn touch_holds(&mut self, _position: Point<Px>) -> bool {
        false
    }
    /// 内容区尺寸（逻辑像素）与缩放比变了
    fn resize(&mut self, size: Size<Px>, scale_factor: f32);
    fn active(&mut self, active: bool);
    /// 用户要关窗：返回 false 阻止
    fn should_close(&mut self) -> bool;
    fn closed(&mut self);
    /// 用焦点输入框的输入法接口做一件事；没有焦点输入框时不调用 f
    fn with_ime(&mut self, f: &mut dyn FnMut(&mut dyn ImeTarget));
    /// 系统界面（状态栏、刘海、软键盘）遮住的四边
    fn insets(&mut self, insets: Insets<Px>);
    /// 绘制表面换了（移动端的 Surface 重建）：渲染器要重新创建
    fn surface_changed(&mut self);
    /// 系统外观（浅色 / 深色）变了：重画一帧
    fn theme_changed(&mut self) {}
}

pub trait NativePane {
    /// 窗口背后是否透出来（合成器按窗口内容的 alpha 混合）
    fn set_transparent(&self, _on: bool) {}
    /// 渲染器用的句柄；表面还没准备好时为 None（Android 的 Surface 还没创建）
    fn target(&self) -> Option<Arc<dyn WindowTarget>>;
    /// 没有表面，画到离屏的图上（见 headless.rs）
    fn offscreen(&self) -> bool {
        false
    }
    /// 内容区尺寸（逻辑像素）
    fn logical_size(&self) -> Size<Px>;
    /// 设备像素尺寸
    fn device_size(&self) -> [u32; 2];
    fn scale_factor(&self) -> f32;
    fn insets(&self) -> Insets<Px> {
        Insets::default()
    }
    fn is_active(&self) -> bool;
    /// 请平台在下一个合适的时刻（一般是垂直同步）调用 frame
    fn request_frame(&self);
    /// 渲染器马上要呈现一帧（只在真的呈现时调用）。Wayland 在这里登记帧回调：
    /// 登记了却没有提交画面的话，混成器永远不回调，winit 会一直扣着后面的重画请求
    fn pre_present(&self) {}
    fn frame_interval(&self) -> Option<Duration>;
    fn set_cursor(&self, cursor: CursorKind);
    /// 输入框聚焦 / 失焦，以及候选框该出现的位置（窗口坐标）
    fn update_ime(&self, enabled: bool, area: Option<Rect<Px>>);
    fn set_title(&self, title: &str);
    fn set_handler(&self, handler: Box<dyn PaneEvents>);
}

pub trait Platform {
    /// 进入事件循环；on_launch 在可以开窗口时调用一次。桌面端不返回（退出时结束进程）
    fn run(&self, on_launch: Box<dyn FnOnce()>);
    fn quit(&self);
    /// 叫醒事件循环去跑前台任务
    fn waker(&self) -> Wake;
    /// 事件循环醒来时调用：跑前台任务（平台在设置回调时把它交过来）
    fn set_on_wake(&self, f: Box<dyn FnMut()>);
    /// 系统要结束进程、不再经过界面自己退出的那条路时调用（macOS 的 ⌘Q、注销关机），回调返回后进程就没了
    fn set_on_terminate(&self, _f: Box<dyn FnMut()>) {}
    /// 移动端切到了后台：之后系统随时可能冻结、杀掉进程，不会再有回调
    fn set_on_background(&self, _f: Box<dyn FnMut()>) {}
    fn open_pane(&self, options: &PaneOptions) -> Result<Box<dyn NativePane>>;
    fn font_sources(&self) -> FontSources;
    fn gpu_backends(&self) -> wgpu::Backends;
    /// 帧由平台的垂直同步回调驱动（移动端、Wayland）：交换链优先 Mailbox，不靠 get_current_texture 阻塞定节奏
    fn prefers_mailbox(&self) -> bool {
        false
    }
    /// 要了一帧以后总要等到下一次垂直同步的回调才画（安卓的 Choreographer、iOS 的 CADisplayLink）：隔着定时器的帧
    /// 要提前半个周期要（见 Pane 的 paced_next）。Wayland 不算：帧回调只在上一帧的回调还没到时才拦着，
    /// 隔了一阵再要的那一帧当场就画，提前半个周期要就是提前半个周期画，天空的 33 ms 成了 25 ms，一会儿停一个周期、一会儿两个
    fn frames_wait_for_vsync(&self) -> bool {
        false
    }
    /// 帧回调到得比垂直同步晚（合成器画完自己的一帧才发），赶不上时要提前画（见 Pane 的 AheadPacing）
    fn late_frame_callback(&self) -> bool {
        false
    }
    fn clipboard_text(&self) -> Option<String>;
    fn set_clipboard_text(&self, text: String);
    fn open_url(&self, url: &str);
    /// 用系统的默认程序打开本地文件。调用方自己保证这是可以交给系统的文件（不可信的内容只给看的类型，见 Rt::open_file）。
    /// 手机上没有对应的做法，什么也不做，返回 false
    fn open_file(&self, _path: &std::path::Path) -> bool {
        false
    }
    fn pick(&self, what: Pick, title: Str) -> crate::PathPick;
    /// 把应用写在自己目录里的文件交到用户看得到的地方（Android 的“下载”），返回给用户看的位置。
    /// 桌面端文件本来就写在下载目录里，iOS 写在“文件”应用能看到的文稿目录里：什么也不做，返回 None
    fn export_file(&self, _path: &std::path::Path, _name: &str, _subdir: &str) -> crate::Picked<String> {
        let (tx, rx) = oneshot::channel();
        tx.send(Ok(None)).ok();
        rx.into()
    }
    /// 界面用的深浅色：系统画的那些东西（标题栏、文字菜单、启动时的底色）跟着换
    fn set_color_scheme(&self, _scheme: ColorScheme) {}
}

/// 当前平台
pub(crate) fn current() -> std::rc::Rc<dyn Platform> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        std::rc::Rc::new(desktop::DesktopPlatform::new())
    }
    #[cfg(target_os = "android")]
    {
        android::platform()
    }
    #[cfg(target_os = "ios")]
    {
        ios::platform()
    }
}
