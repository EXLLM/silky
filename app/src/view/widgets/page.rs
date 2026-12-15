//! 平表界面的建法：占满的一页（page）与按内容定高的一块（block），都配好界面字体与图标

use std::sync::Arc;

use silky_flat::{Engine, Flat, FlatView, Str, Typesetter, Ui};

use super::ink;

/// 占满给的地方、里面自己滚的一块平表界面：view 写表，ui_family 是界面字体
pub(in crate::view) fn page<A: 'static>(ui_family: Str, view: impl Fn(&A, &mut Ui<A>) + 'static, ts: &Arc<Typesetter>) -> Flat<A> {
    ready(FlatView::filling(ts, setup, view), ui_family)
}

/// 移动端只为设置面板的视口附近准备字形，滚动时用着色器插值。
pub(in crate::view) fn settings_page<A: 'static>(ui_family: Str, view: impl Fn(&A, &mut Ui<A>) + 'static, ts: &Arc<Typesetter>) -> Flat<A> {
    if crate::MOBILE {
        ready(FlatView::filling_interpolated(ts, setup, view), ui_family)
    } else {
        page(ui_family, view, ts)
    }
}

/// 同 page，按内容定高
pub(in crate::view) fn block<A: 'static>(ui_family: Str, view: impl Fn(&A, &mut Ui<A>) + 'static, ts: &Arc<Typesetter>) -> Flat<A> {
    ready(FlatView::new(ts, setup, view), ui_family)
}

fn ready<A: 'static>(flat: Flat<A>, ui_family: Str) -> Flat<A> {
    {
        let mut engine = flat.engine().borrow_mut();
        engine.set_fonts(&[ui_family]);
        engine.set_icons(crate::view::widgets::icons::icon_path);
    }
    flat
}

/// 每次写之前：调色板跟上主题、页面自定义
pub(super) fn setup<A: 'static>(engine: &mut Engine<A>, _: &A) {
    engine.set_palette(&ink::palette());
}
