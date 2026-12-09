//! 系统通知（UserNotifications）：点按通知回到应用。
//!
//! 第一次请求权限时系统弹框问用户，之后系统记着回答，再请求不会再弹；没同意时发出的通知被系统丢掉。
//! 应用在前台时系统默认不显示通知，通知中心的代理让它照常显示：什么时候发由应用决定

use std::cell::OnceCell;
use std::sync::atomic::{AtomicU64, Ordering};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, ProtocolObject};
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{NSError, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

define_class!(
    // SAFETY: NSObject 对子类没有额外要求。系统不保证在哪个线程调代理，所以不限线程；方法里只调完成回调
    #[unsafe(super(NSObject))]
    #[name = "SilkyNotificationDelegate"]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }
    }
);

impl NotificationDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: NSObject 的 init
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    /// 通知中心只弱引用代理：在这里留着
    static DELEGATE: OnceCell<Retained<NotificationDelegate>> = const { OnceCell::new() };
}

fn center() -> Retained<UNUserNotificationCenter> {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    DELEGATE.with(|cell| {
        let delegate = cell.get_or_init(NotificationDelegate::new);
        center.setDelegate(Some(ProtocolObject::from_ref(&**delegate)));
    });
    center
}

pub(crate) fn request_permission() {
    let done = RcBlock::new(|granted: Bool, _: *mut NSError| {
        if !granted.as_bool() {
            log::info!("没有通知权限");
        }
    });
    center().requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &done);
}

pub(crate) fn post(title: &str, body: &str) {
    /// 每条一个标识符：新的不顶掉还没看的旧的
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    let id = NSString::from_str(&format!("silky-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed)));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
    center().addNotificationRequest_withCompletionHandler(&request, None);
}
