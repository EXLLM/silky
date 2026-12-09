//! 应用代理与场景代理。
//!
//! 应用代理给每个场景会话一份指定 [`SilkySceneDelegate`] 的配置，所以 Info.plist 只要有
//! `UIApplicationSceneManifest`（`UIApplicationSupportsMultipleScenes` 为 false）。没有场景清单时，启动时直接建窗口

use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class};
use objc2_foundation::{NSBundle, NSDictionary, NSObjectProtocol, NSSet, NSString};
use objc2_ui_kit::{
    UIApplication, UIApplicationDelegate, UIApplicationLaunchOptionsKey, UIOpenURLContext,
    UIResponder, UIScene, UISceneConfiguration, UISceneConnectionOptions, UISceneDelegate,
    UISceneSession, UIWindow, UIWindowScene, UIWindowSceneDelegate,
};

use super::platform::{Host, Lifecycle, state};
use super::view::{SilkyView, SilkyViewController};

/// 只读一次：每个生命周期回调都要问，而 Info.plist 不会变
fn uses_scenes() -> bool {
    static USES_SCENES: OnceLock<bool> = OnceLock::new();
    *USES_SCENES.get_or_init(|| {
        let key = NSString::from_str("UIApplicationSceneManifest");
        NSBundle::mainBundle().objectForInfoDictionaryKey(&key).is_some()
    })
}

/// 把界面的视图控制器与视图放进 `ui_window` 并显示。
///
/// UIKit 可能为了回收内存断开后台的场景、之后再连一个新的：新场景拿回原来的视图，
/// 因为开着的窗口一直画在那个视图的图层里
fn attach(ui_window: Retained<UIWindow>, mtm: MainThreadMarker) {
    let Some(state) = state() else { return };
    let previous = state.host.borrow_mut().take();
    let (view_controller, view) = match previous {
        Some(previous) => {
            previous.ui_window.setRootViewController(None);
            (previous.view_controller, previous.view)
        }
        None => {
            let view_controller = SilkyViewController::new(mtm);
            let view = SilkyView::new(mtm, ui_window.bounds());
            view_controller.setView(Some(&view));
            (view_controller, view)
        }
    };
    ui_window.setRootViewController(Some(&view_controller));
    ui_window.makeKeyAndVisible();
    view_controller.becomeFirstResponder();
    state.host_ready(Host {
        ui_window,
        view_controller,
        view,
    });
}

fn open_url_contexts(contexts: &NSSet<UIOpenURLContext>) {
    let urls: Vec<String> = contexts
        .iter()
        .filter_map(|context| context.URL().absoluteString())
        .map(|url| url.to_string())
        .collect();
    if !urls.is_empty()
        && let Some(state) = state()
    {
        state.open_urls(urls);
    }
}

define_class!(
    // SAFETY: NSObject 对子类没有要求；没有 Drop
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SilkyAppDelegate"]
    pub(crate) struct SilkyAppDelegate;

    unsafe impl NSObjectProtocol for SilkyAppDelegate {}

    unsafe impl UIApplicationDelegate for SilkyAppDelegate {
        #[unsafe(method(application:didFinishLaunchingWithOptions:))]
        fn did_finish_launching(
            &self,
            _application: &UIApplication,
            _options: Option<&NSDictionary<UIApplicationLaunchOptionsKey, AnyObject>>,
        ) -> bool {
            if !uses_scenes() {
                let mtm = self.mtm();
                #[allow(deprecated)]
                let bounds = objc2_ui_kit::UIScreen::mainScreen(mtm).bounds();
                #[allow(deprecated)]
                let ui_window = UIWindow::initWithFrame(UIWindow::alloc(mtm), bounds);
                attach(ui_window, mtm);
            }
            true
        }

        #[unsafe(method_id(application:configurationForConnectingSceneSession:options:))]
        fn configuration_for_scene(
            &self,
            _application: &UIApplication,
            session: &UISceneSession,
            _options: &UISceneConnectionOptions,
        ) -> Retained<UISceneConfiguration> {
            let configuration = UISceneConfiguration::configurationWithName_sessionRole(
                Some(&NSString::from_str("Silky")),
                &session.role(),
                self.mtm(),
            );
            // SAFETY: SilkySceneDelegate 是实现了 UIWindowSceneDelegate 的 UIResponder
            unsafe { configuration.setDelegateClass(Some(SilkySceneDelegate::class())) };
            configuration
        }

        #[unsafe(method(applicationDidReceiveMemoryWarning:))]
        fn did_receive_memory_warning(&self, _application: &UIApplication) {
            if let Some(state) = state() {
                state.memory_warning();
            }
        }

        // 没有场景时的生命周期
        #[unsafe(method(applicationDidBecomeActive:))]
        fn did_become_active(&self, _application: &UIApplication) {
            if !uses_scenes()
                && let Some(state) = state()
            {
                state.set_lifecycle(Lifecycle::Active);
            }
        }

        #[unsafe(method(applicationWillResignActive:))]
        fn will_resign_active(&self, _application: &UIApplication) {
            if !uses_scenes()
                && let Some(state) = state()
            {
                state.set_lifecycle(Lifecycle::Inactive);
            }
        }

        #[unsafe(method(applicationDidEnterBackground:))]
        fn did_enter_background(&self, _application: &UIApplication) {
            if !uses_scenes()
                && let Some(state) = state()
            {
                state.set_lifecycle(Lifecycle::Fill);
            }
        }

        #[unsafe(method(applicationWillEnterForeground:))]
        fn will_enter_foreground(&self, _application: &UIApplication) {
            if !uses_scenes()
                && let Some(state) = state()
            {
                state.set_lifecycle(Lifecycle::Foreground);
            }
        }
    }
);

define_class!(
    // SAFETY: UIResponder 对子类没有要求；没有 Drop
    #[unsafe(super(UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SilkySceneDelegate"]
    pub(crate) struct SilkySceneDelegate;

    unsafe impl NSObjectProtocol for SilkySceneDelegate {}

    unsafe impl UISceneDelegate for SilkySceneDelegate {
        #[unsafe(method(scene:willConnectToSession:options:))]
        fn will_connect(&self, scene: &UIScene, _session: &UISceneSession, options: &UISceneConnectionOptions) {
            let Some(window_scene) = scene.downcast_ref::<UIWindowScene>() else {
                return;
            };
            let mtm = self.mtm();
            let ui_window = UIWindow::initWithWindowScene(UIWindow::alloc(mtm), window_scene);
            attach(ui_window, mtm);
            open_url_contexts(&options.URLContexts());
        }

        #[unsafe(method(sceneDidBecomeActive:))]
        fn did_become_active(&self, _scene: &UIScene) {
            if let Some(state) = state() {
                state.set_lifecycle(Lifecycle::Active);
            }
        }

        #[unsafe(method(sceneWillResignActive:))]
        fn will_resign_active(&self, _scene: &UIScene) {
            if let Some(state) = state() {
                state.set_lifecycle(Lifecycle::Inactive);
            }
        }

        #[unsafe(method(sceneDidEnterBackground:))]
        fn did_enter_background(&self, _scene: &UIScene) {
            if let Some(state) = state() {
                state.set_lifecycle(Lifecycle::Fill);
            }
        }

        #[unsafe(method(sceneWillEnterForeground:))]
        fn will_enter_foreground(&self, _scene: &UIScene) {
            if let Some(state) = state() {
                state.set_lifecycle(Lifecycle::Foreground);
            }
        }

        #[unsafe(method(scene:openURLContexts:))]
        fn open_url_contexts(&self, _scene: &UIScene, contexts: &NSSet<UIOpenURLContext>) {
            open_url_contexts(contexts);
        }
    }

    unsafe impl UIWindowSceneDelegate for SilkySceneDelegate {
        #[unsafe(method_id(window))]
        fn window(&self) -> Option<Retained<UIWindow>> {
            state().and_then(|state| state.host.borrow().as_ref().map(|host| host.ui_window.clone()))
        }

        #[unsafe(method(setWindow:))]
        fn set_window(&self, _window: Option<&UIWindow>) {}
    }
);
