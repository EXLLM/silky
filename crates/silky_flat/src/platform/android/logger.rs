//! Routes `log` records, panics, and stdout/stderr to logcat.

use std::ffi::{CStr, CString, c_int};
use std::io::{BufRead, BufReader};
use std::os::fd::FromRawFd;

use super::ndk;

const TAG: &CStr = c"silky";
/// logcat truncates entries around 4 KiB; split longer messages.
const MAX_CHUNK: usize = 3800;

struct AndroidLogger;

static LOGGER: AndroidLogger = AndroidLogger;

fn write(priority: c_int, tag: &CStr, message: &str) {
    let mut rest = message;
    while !rest.is_empty() {
        let mut end = rest.len().min(MAX_CHUNK);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (chunk, tail) = rest.split_at(end);
        rest = tail;
        let text = CString::new(chunk)
            .or_else(|_| CString::new(chunk.replace('\0', "\u{FFFD}")))
            .unwrap_or_default();
        // SAFETY: both pointers are valid NUL-terminated strings for the call.
        unsafe { ndk::__android_log_write(priority, tag.as_ptr(), text.as_ptr()) };
    }
}

impl log::Log for AndroidLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        // The GPU stack logs every shader statement at debug level, which would
        // flood logcat and slow startup.
        let target = metadata.target();
        let max = if target.starts_with("naga") || target.starts_with("wgpu") || target.starts_with("cosmic_text") {
            log::Level::Warn
        } else {
            log::Level::Trace
        };
        metadata.level() <= log::max_level() && metadata.level() <= max
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let priority = match record.level() {
            log::Level::Error => ndk::ANDROID_LOG_ERROR,
            log::Level::Warn => ndk::ANDROID_LOG_WARN,
            log::Level::Info => ndk::ANDROID_LOG_INFO,
            log::Level::Debug => ndk::ANDROID_LOG_DEBUG,
            log::Level::Trace => ndk::ANDROID_LOG_VERBOSE,
        };
        write(priority, TAG, &format!("[{}] {}", record.target(), record.args()));
    }

    fn flush(&self) {}
}

pub(crate) fn init() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(if cfg!(debug_assertions) {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Info
        });
    }

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        write(ndk::ANDROID_LOG_ERROR, TAG, &format!("{info}\n{backtrace}"));
        previous(info);
    }));

    redirect_stdio();
}

/// Without this, `println!`/`eprintln!` output vanishes: Android connects the
/// standard streams of app processes to /dev/null.
fn redirect_stdio() {
    let mut fds = [0 as c_int; 2];
    // SAFETY: `fds` has room for the two descriptors pipe(2) writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    let [read_fd, write_fd] = fds;
    // SAFETY: duplicating a valid descriptor over the standard streams.
    unsafe {
        libc::dup2(write_fd, libc::STDOUT_FILENO);
        libc::dup2(write_fd, libc::STDERR_FILENO);
        libc::close(write_fd);
    }
    let spawned = std::thread::Builder::new()
        .name("stdio-logcat".into())
        .spawn(move || {
            // SAFETY: `read_fd` is the read end of the pipe, owned only by this thread.
            let file = unsafe { std::fs::File::from_raw_fd(read_fd) };
            for line in BufReader::new(file).lines() {
                let Ok(line) = line else { break };
                write(ndk::ANDROID_LOG_INFO, c"stdout", &line);
            }
        });
    if spawned.is_err() {
        // SAFETY: the thread that would have owned it was never started.
        unsafe { libc::close(read_fd) };
    }
}
