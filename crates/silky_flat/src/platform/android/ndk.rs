//! The handful of NDK C APIs the backend needs, declared by hand.
//!
//! All of them exist since API level 29, the minimum this backend supports.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};

use jni_sys::{JNIEnv, jobject};

#[repr(C)]
pub(crate) struct ANativeWindow {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct ALooper {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct AChoreographer {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct ASystemFontIterator {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct AFont {
    _private: [u8; 0],
}

pub(crate) type ALooper_callbackFunc =
    Option<unsafe extern "C" fn(fd: c_int, events: c_int, data: *mut c_void) -> c_int>;

pub(crate) type AChoreographer_frameCallback64 =
    Option<unsafe extern "C" fn(frame_time_nanos: i64, data: *mut c_void)>;

pub(crate) const ALOOPER_POLL_CALLBACK: c_int = -2;
pub(crate) const ALOOPER_EVENT_INPUT: c_int = 1 << 0;

pub(crate) const ANDROID_LOG_VERBOSE: c_int = 2;
pub(crate) const ANDROID_LOG_DEBUG: c_int = 3;
pub(crate) const ANDROID_LOG_INFO: c_int = 4;
pub(crate) const ANDROID_LOG_WARN: c_int = 5;
pub(crate) const ANDROID_LOG_ERROR: c_int = 6;

#[link(name = "android")]
unsafe extern "C" {
    pub(crate) fn ANativeWindow_fromSurface(env: *mut JNIEnv, surface: jobject) -> *mut ANativeWindow;
    pub(crate) fn ANativeWindow_release(pane: *mut ANativeWindow);
    pub(crate) fn ANativeWindow_getWidth(pane: *mut ANativeWindow) -> i32;
    pub(crate) fn ANativeWindow_getHeight(pane: *mut ANativeWindow) -> i32;

    pub(crate) fn ALooper_forThread() -> *mut ALooper;
    pub(crate) fn ALooper_acquire(looper: *mut ALooper);
    pub(crate) fn ALooper_addFd(
        looper: *mut ALooper,
        fd: c_int,
        ident: c_int,
        events: c_int,
        callback: ALooper_callbackFunc,
        data: *mut c_void,
    ) -> c_int;

    pub(crate) fn AChoreographer_getInstance() -> *mut AChoreographer;
    pub(crate) fn AChoreographer_postFrameCallback64(
        choreographer: *mut AChoreographer,
        callback: AChoreographer_frameCallback64,
        data: *mut c_void,
    );
    pub(crate) fn AChoreographer_postFrameCallbackDelayed64(
        choreographer: *mut AChoreographer,
        callback: AChoreographer_frameCallback64,
        data: *mut c_void,
        delay_millis: u32,
    );

    pub(crate) fn ASystemFontIterator_open() -> *mut ASystemFontIterator;
    pub(crate) fn ASystemFontIterator_next(iterator: *mut ASystemFontIterator) -> *mut AFont;
    pub(crate) fn ASystemFontIterator_close(iterator: *mut ASystemFontIterator);
    pub(crate) fn AFont_getFontFilePath(font: *const AFont) -> *const c_char;
    pub(crate) fn AFont_close(font: *mut AFont);
}

#[link(name = "log")]
unsafe extern "C" {
    pub(crate) fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// `PROP_VALUE_MAX` from `<sys/system_properties.h>`.
pub(crate) const PROP_VALUE_MAX: usize = 92;

unsafe extern "C" {
    /// Part of bionic's libc.
    pub(crate) fn __system_property_get(name: *const c_char, value: *mut c_char) -> c_int;
}

/// Reads an Android system property; `None` when unset or empty.
pub(crate) fn system_property(name: &std::ffi::CStr) -> Option<String> {
    let mut value = [0 as c_char; PROP_VALUE_MAX];
    // SAFETY: `value` has the PROP_VALUE_MAX bytes the function may write.
    let len = unsafe { __system_property_get(name.as_ptr(), value.as_mut_ptr()) };
    if len <= 0 {
        return None;
    }
    // SAFETY: the function NUL-terminates what it writes.
    let value = unsafe { std::ffi::CStr::from_ptr(value.as_ptr()) };
    Some(value.to_string_lossy().into_owned())
}
