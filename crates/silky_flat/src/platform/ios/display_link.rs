//! `CADisplayLink` 按垂直同步出帧，界面没东西要画时暂停

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink, CAFrameRateRange};
use objc2_ui_kit::UIScreen;

use super::platform::state;

define_class!(
    // SAFETY: NSObject 对子类没有要求；没有 Drop
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct DisplayLinkTarget;

    impl DisplayLinkTarget {
        #[unsafe(method(step:))]
        fn step(&self, link: &CADisplayLink) {
            if let Some(state) = state() {
                // timestamp 是这次垂直同步的时刻（CACurrentMediaTime 的时间轴）：按此刻两条时间轴的差换成 Instant
                let now = std::time::Instant::now();
                let age = CACurrentMediaTime() - link.timestamp();
                let at = (0.0..1.0).contains(&age).then(|| now.checked_sub(std::time::Duration::from_secs_f64(age))).flatten();
                match at {
                    Some(t) => crate::frame_clock::with_vsync(t, || state.on_vsync()),
                    None => state.on_vsync(),
                }
            }
        }
    }

    unsafe impl NSObjectProtocol for DisplayLinkTarget {}
);

pub(crate) struct DisplayLink {
    link: Retained<CADisplayLink>,
    _target: Retained<DisplayLinkTarget>,
    requested: Cell<bool>,
}

impl DisplayLink {
    pub(crate) fn new(mtm: MainThreadMarker) -> Self {
        // SAFETY: NSObject 的指定初始化方法
        let target: Retained<DisplayLinkTarget> = unsafe { msg_send![DisplayLinkTarget::alloc(mtm), init] };
        // SAFETY: `step:` 在上面定义，签名与 CADisplayLink 的调用一致
        let link = unsafe { CADisplayLink::displayLinkWithTarget_selector(&target, sel!(step:)) };
        // ProMotion 屏在 Info.plist 写了 `CADisableMinimumFrameDurationOnPhone` 时最高 120 Hz
        #[allow(deprecated)]
        let max = UIScreen::mainScreen(mtm).maximumFramesPerSecond() as f32;
        link.setPreferredFrameRateRange(CAFrameRateRange {
            minimum: 30.0_f32.min(max),
            maximum: max,
            preferred: max,
        });
        link.setPaused(true);
        // SAFETY: 主线程的 run loop；用 common modes，UIKit 跟踪触摸时帧也不停
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        Self { link, _target: target, requested: Cell::new(false) }
    }

    pub(crate) fn request_frame(&self) {
        if !self.requested.replace(true) && self.link.isPaused() {
            self.link.setPaused(false);
        }
    }

    pub(crate) fn begin_frame(&self) {
        self.requested.set(false);
    }

    pub(crate) fn end_frame(&self) {
        if !self.requested.get() {
            self.link.setPaused(true);
        }
    }
}

impl Drop for DisplayLink {
    fn drop(&mut self) {
        // 链接持有目标：invalidate 打破这个环
        self.link.invalidate();
    }
}
