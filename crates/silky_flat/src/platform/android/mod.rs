//! Android 平台：`android/java` 里的 Java 薄壳（scripts/android.sh 把它编进 APK）用 SurfaceView 承载界面，
//! 生命周期、绘制表面、输入与输入法事件都经 JNI 转过来。界面跑在 UI 线程上：ALooper 上挂一个 eventfd 跑前台任务，
//! AChoreographer 驱动帧，wgpu 渲染（真机优先 Vulkan，模拟器默认 GLES）

mod bridge;
mod fonts;
mod ime;
mod input;
mod java;
pub mod jni;
mod keys;
mod logger;
mod looper;
pub(crate) mod ndk;
mod picker;
mod platform;
mod pane;
mod render;

use std::rc::Rc;

pub use bridge::on_load;
pub use render::render_page;
pub use platform::{AndroidPlatform, files_dir, keep_alive, pick_files, native_lib_dir, pick_folder, pick_folder_path, post_notification, power_saving, request_all_files_access, request_notification_permission, set_status_bar_style, shared_storage};

/// 声明 Android 应用的入口：展开成库的 `JNI_OnLoad`，登记本地方法。
/// `$entry` 在第一个 Activity 创建时于 UI 线程上运行，一般就是调用 [`run`]
#[macro_export]
macro_rules! android_main {
    ($entry:path) => {
        #[unsafe(no_mangle)]
        pub extern "system" fn JNI_OnLoad(
            vm: *mut $crate::platform::android::jni::JavaVM,
            _reserved: *mut ::core::ffi::c_void,
        ) -> $crate::platform::android::jni::jint {
            $crate::platform::android::on_load(vm, $entry)
        }
    };
}

pub(crate) fn platform() -> Rc<dyn crate::platform::Platform> {
    Rc::new(AndroidPlatform::new())
}

/// 启动应用：事件循环归 Activity，这里登记好之后就返回，应用在进程存活期间一直在
pub fn run(on_launch: impl FnOnce(&mut crate::Rt) + 'static) {
    crate::launch(on_launch);
}
