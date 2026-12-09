//! 叫醒 UI 线程：一个登记在 UI 线程 ALooper 上的 eventfd。任何线程往里写一次，
//! ALooper 就在 UI 线程上回调，跑前台任务（Platform::set_on_wake 交过来的回调）

use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::ndk;
use crate::platform::call_slot;

pub(crate) struct Wake {
    fd: c_int,
    /// 已经写过、回调还没读走：一串唤醒只发一次系统调用
    pending: AtomicBool,
}

impl Wake {
    pub(crate) fn signal(&self) {
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let one: u64 = 1;
        // SAFETY: 从一个有效的 u64 向 eventfd 写 8 字节
        unsafe { libc::write(self.fd, (&raw const one).cast(), 8) };
    }

    fn consume(&self) {
        self.pending.store(false, Ordering::Release);
        let mut counter: u64 = 0;
        // SAFETY: 把 eventfd 的计数读进一个有效的 u64
        unsafe { libc::read(self.fd, (&raw mut counter).cast(), 8) };
    }
}

thread_local! {
    static ON_WAKE: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

pub(crate) fn set_on_wake(f: Box<dyn FnMut()>) {
    ON_WAKE.with(|w| *w.borrow_mut() = Some(f));
}

/// 跑前台任务（见 call_slot）
pub(crate) fn run_on_wake() {
    ON_WAKE.with(|w| call_slot(w, |f| f()));
}

unsafe extern "C" fn on_fd(_fd: c_int, _events: c_int, data: *mut c_void) -> c_int {
    // SAFETY: data 是登记时泄漏的 Arc<Wake>，进程存活期间一直有效
    let wake = unsafe { &*data.cast::<Wake>() };
    wake.consume();
    run_on_wake();
    // 1：保持登记
    1
}

/// 在 UI 线程上调用：建 eventfd、登记到它的 ALooper
pub(crate) fn install() -> anyhow::Result<Arc<Wake>> {
    // SAFETY: 建一个非阻塞的 eventfd
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    anyhow::ensure!(fd >= 0, "eventfd failed: {}", std::io::Error::last_os_error());
    let wake = Arc::new(Wake { fd, pending: AtomicBool::new(false) });
    // 回调拿的这一份永不释放
    let data = Arc::into_raw(wake.clone()).cast_mut().cast::<c_void>();
    // SAFETY: 在 UI 线程上调用，它有 looper；fd 与 data 在进程存活期间有效
    let ok = unsafe {
        let looper = ndk::ALooper_forThread();
        if looper.is_null() {
            false
        } else {
            ndk::ALooper_acquire(looper);
            ndk::ALooper_addFd(looper, fd, ndk::ALOOPER_POLL_CALLBACK, ndk::ALOOPER_EVENT_INPUT, Some(on_fd), data) == 1
        }
    };
    anyhow::ensure!(ok, "cannot register with the UI thread's ALooper");
    Ok(wake)
}
