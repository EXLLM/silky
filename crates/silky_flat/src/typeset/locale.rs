//! 系统语言与界面语言：决定中日韩字形的选择。

/// 系统语言。显式设了 LC_ALL（命令行里临时换语言）就按它；Windows、macOS 上再问系统的界面语言：
/// 从资源管理器、访达、程序坞打开的程序没有 LANG，只看环境变量的话中文系统上也当成 en-US，
/// “跟随系统”的界面语言就成了英文
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(super) fn sys_locale() -> Option<String> {
    let env = |key: &str| {
        std::env::var(key)
            .ok()
            .filter(|s| !s.is_empty() && s != "C" && s != "POSIX")
            .map(|s| s.split('.').next().unwrap_or("en_US").replace('_', "-"))
    };
    env("LC_ALL").or_else(ui_language).or_else(|| env("LC_CTYPE")).or_else(|| env("LANG"))
}

/// Windows 的界面语言（用户首选的第一个，如 `zh-CN`）
#[cfg(windows)]
pub(super) fn ui_language() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, buffer: *mut u16, len: *mut u32) -> i32;
    }
    const MUI_LANGUAGE_NAME: u32 = 0x8;
    let (mut count, mut len) = (0u32, 0u32);
    // SAFETY: 缓冲为空时只回报需要多长（以 u16 计，含结尾的两个 0）
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, std::ptr::null_mut(), &mut len) } == 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: buf 正好 len 个 u16
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    let first = buf.split(|&c| c == 0).next()?;
    (!first.is_empty()).then(|| String::from_utf16_lossy(first))
}

/// macOS 的首选语言（系统设置里排第一的，如 `zh-Hans-CN`）
#[cfg(target_os = "macos")]
pub(super) fn ui_language() -> Option<String> {
    use std::ffi::{CStr, c_char, c_void};
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFStringGetCString(string: *const c_void, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFRelease(object: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    let mut buf = [0 as c_char; 64];
    // SAFETY: Copy 来的数组归这里，用完 CFRelease；从它取出的字符串归数组（Get 规则），不另释放。
    // CFStringGetCString 最多写 buf.len() 个字节（含结尾的 0），装不下时返回 0
    let ok = unsafe {
        let langs = CFLocaleCopyPreferredLanguages();
        if langs.is_null() {
            return None;
        }
        let first = if CFArrayGetCount(langs) > 0 { CFArrayGetValueAtIndex(langs, 0) } else { std::ptr::null() };
        let ok = !first.is_null() && CFStringGetCString(first, buf.as_mut_ptr(), buf.len() as isize, UTF8) != 0;
        CFRelease(langs);
        ok
    };
    // SAFETY: 成功时 buf 里是以 0 结尾的字符串
    ok.then(|| unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned()).filter(|s| !s.is_empty())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "android", target_os = "ios")))]
pub(super) fn ui_language() -> Option<String> {
    None
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(super) fn sys_locale() -> Option<String> {
    None
}
