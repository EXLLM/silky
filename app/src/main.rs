// Windows 上按图形界面程序链接：不然从资源管理器、开始菜单打开时，旁边还会多开一个黑色的控制台窗口，关掉它程序也跟着退出。
// 调试构建留着控制台看日志（eprintln 在没有控制台时什么也不写，不会出错）
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// 这个进程不用透明大页。系统设成 always 时，碰一个字节就驻留整整 2 MB：界面的小块分配很稀疏，
/// 匿名内存实测从 70 MB 降到 54 MB，帧耗时不变。mimalloc 的 no_thp 特性只是不再主动 madvise，挡不住 always
#[cfg(target_os = "linux")]
fn disable_transparent_huge_pages() {
    use std::ffi::{c_int, c_ulong};
    const PR_SET_THP_DISABLE: c_int = 41;
    unsafe extern "C" {
        fn prctl(option: c_int, ...) -> c_int;
    }
    // 可变参数按 man 2 prctl 的约定是 unsigned long（32 位系统上不是 u64）
    let (on, unused): (c_ulong, c_ulong) = (1, 0);
    // SAFETY: 这个选项只设置进程的一个标记，四个参数按 man 2 prctl 的约定传 1、0、0、0；失败（老内核）也不影响运行
    unsafe { prctl(PR_SET_THP_DISABLE, on, unused, unused, unused) };
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn main() {
    #[cfg(target_os = "linux")]
    disable_transparent_huge_pages();
    // 关掉窗口时世界自己收尾、退出（见 ChatRoot::with_store 的 on_close_request）
    silky_flat::launch(silky_chat::launch);
}

/// iOS：进入 UIApplicationMain，永不返回
#[cfg(target_os = "ios")]
fn main() {
    silky_flat::platform::ios::run(silky_chat::launch);
}

/// Android 的入口在 mobile/android（cdylib，由 Java 端 System.loadLibrary 加载），
/// 这里只是让 bin 目标在 Android 上也能编译
#[cfg(target_os = "android")]
fn main() {}
