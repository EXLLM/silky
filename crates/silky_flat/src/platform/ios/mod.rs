//! iOS 平台：UIKit 负责生命周期、窗口与输入，`CAMetalLayer` 背板的 UIView 承载 wgpu（Metal）渲染，
//! GCD 主队列跑前台任务，`CADisplayLink` 驱动帧。
//!
//! 应用的 Info.plist 要声明 `UIApplicationSceneManifest`（`UIApplicationSupportsMultipleScenes` 为 false）
//! 与 `CADisableMinimumFrameDurationOnPhone`，见 mobile/ios/Info.plist

mod app;
mod display_link;
mod input;
mod notify;
mod picker;
mod platform;
mod text_input;
mod view;
mod pane;

use std::rc::Rc;

pub use platform::IosPlatform;

use crate::platform::StatusBarStyle;

pub(crate) fn platform() -> Rc<dyn crate::platform::Platform> {
    init_logging();
    Rc::new(IosPlatform::new())
}

/// `log` 的记录写到标准错误：Xcode 的控制台与 `simctl launch --console-pty` 都看得到
fn init_logging() {
    struct StderrLogger;

    impl log::Log for StderrLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::max_level()
        }

        fn log(&self, record: &log::Record) {
            if self.enabled(record.metadata()) {
                eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
            }
        }

        fn flush(&self) {}
    }

    static LOGGER: StderrLogger = StderrLogger;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(if cfg!(debug_assertions) { log::LevelFilter::Info } else { log::LevelFilter::Warn });
    }
}

/// 进入 `UIApplicationMain`，永不返回
pub fn run(on_launch: impl FnOnce(&mut crate::Rt) + 'static) {
    crate::launch(on_launch);
}

pub fn request_notification_permission() {
    notify::request_permission();
}

pub fn post_notification(title: &str, body: &str) {
    notify::post(title, body);
}

/// 系统的文件选择框：按统一类型标识过滤（"public.image"，空为不过滤），选中的文件是导入进应用临时目录的副本
pub fn pick_files(types: &[&str], multiple: bool) -> crate::PathPick {
    picker::pick_files(types, multiple).into()
}

/// 低电量模式开着，或者机身热到了 Serious 及以上（系统已经在限频）
pub fn power_saving() -> bool {
    let info = objc2_foundation::NSProcessInfo::processInfo();
    info.isLowPowerModeEnabled() || info.thermalState().0 >= objc2_foundation::NSProcessInfoThermalState::Serious.0
}

pub fn set_status_bar_style(style: StatusBarStyle) {
    if let Some(state) = platform::state() {
        state.status_bar_style.set(style);
        if let Some(controller) = state.view_controller() {
            controller.setNeedsStatusBarAppearanceUpdate();
        }
    }
}
