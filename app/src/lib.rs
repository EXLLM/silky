use silky_flat::*;

mod ai;
mod consts;
mod data;
mod gpu;
mod i18n;
mod media;
mod motion;
mod shared;
mod text;
mod theme;
mod util;
mod view;

#[cfg(test)]
mod tests;

use view::ChatRoot;

/// 是否运行在触屏移动端：决定是否避让安全区/软键盘、启动时是否自动聚焦输入框
pub(crate) const MOBILE: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// 窗口空闲了：分配器把攒着的空闲页还给系统（程序不再分配、释放时它自己不会去做）
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn collect_heap() {
    // mimalloc 这个 crate 没有导出它（要开 extended 特性，多拉一个依赖）；库是静态链接进来的，符号一定在
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }
    // SAFETY: mi_collect 没有前置条件，任何时候都可以调用
    unsafe { mi_collect(true) };
}

/// 打开主窗口。桌面端与移动端共用，平台差异只在窗口选项与启动聚焦上
pub fn launch(rt: &mut Rt) {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    silky_flat::renderer::on_idle_trim(collect_heap);
    silky_flat::renderer::on_device_ready(gpu::warm_up);
    // 设置里的语言是“跟随系统”时按它选；设置在 Store::load 里读入后再定下当前语言
    i18n::set_system_locale(&rt.typesetter().locale());
    // 各处只在动画进行时才请求下一帧，静止时不出帧；光标在窗口失焦时熄灭、不再闪烁，也不出帧
    let options = PaneOptions {
        title: (!MOBILE).then(|| "Silky Chat".into()),
        app_id: Some("silky-ai-chat".into()),
        min_size: (!MOBILE).then(|| Size::new(Px(460.0), Px(360.0))),
        background: theme::current_theme().bg.into(),
        ..Default::default()
    };

    let window_res = rt.open(options, |fx| {
        let root = ChatRoot::new(fx);
        // 移动端聚焦即弹出软键盘，启动时不抢焦点，等用户点输入框
        if !MOBILE {
            fx.pane().focus(&root.focus);
        }
        let screen = root.screen();
        (root, screen)
    });

    // 状态栏图标的深浅由根视图按外观定（见 root.rs 的 status_light）
    if let Err(e) = window_res {
        eprintln!("failed to open window: {e:#}");
        rt.quit();
    }
}
