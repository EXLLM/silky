//! 模型列表走完整的设置抽屉与鼠标命中，模型来自内存里的设置。

use std::time::Duration;

use silky_flat::platform::headless::Headless;

use super::*;
use crate::view::ChatRoot;

fn model(i: usize) -> String {
    format!("test-model-{i:02}")
}

fn row_at(h: &Headless, i: usize) -> Option<(f32, f32)> {
    let name = model(i);
    h.look(|w: &ChatRoot| {
        let p = &w.settings;
        let engine = p.flat.engine().borrow();
        engine.rows().iter().enumerate().find_map(|(i, row)| {
            if engine.text_of(i) != name {
                return None;
            }
            let [x, y, w, h] = engine.seen(row.id)?;
            let center = (x + w * 0.5, y + h * 0.5);
            (w > 0.0 && h > 0.0 && p.model_scroll.area().contains(&Point::new(Px(center.0), Px(center.1)))).then_some(center)
        })
    })
}

fn settle(h: &Headless, stage: &str) {
    // 关闭时焦点回到聊天输入框，光标会闪到 CARET_IDLE。
    let limit = Duration::from_secs_f64(silky_flat::CARET_IDLE + 4.0);
    assert!(h.settle(Duration::from_millis(400), limit), "{stage}后应落定并停止要帧");
}

#[test]
fn opens_selects_scrolls_closes_and_settles() {
    let h = Headless::launch(Size::new(Px(900.0), Px(1300.0)), 1.0, Duration::from_millis(8), |rt| {
        rt.open(PaneOptions::default(), |fx| {
            let mut store = Store::blank(Vec::new());
            store.settings.models = (0..24).map(model).collect();
            store.settings.model = model(0);
            let root = ChatRoot::with_store(store, fx);
            let screen = root.screen();
            (root, screen)
        })
        .expect("开离屏窗口");
    });
    h.run_for(Duration::from_secs(2));
    assert!(!h.look(|w: &ChatRoot| w.drawers.right.is_open()));
    let settings = h.look(|w: &ChatRoot| w.bar_buttons[1].get().expect("顶栏画好了").center());
    h.click(settings.x.0, settings.y.0);
    settle(&h, "打开");
    if crate::view::gold_test::enabled() {
        let (w, _, rgba) = h.screenshot().expect("模型列表离屏画面");
        crate::view::gold_test::picture("picker-open", &(w, rgba));
    }
    assert!(h.look(|w: &ChatRoot| w.drawers.right.is_open()));

    let (x, y) = row_at(&h, 2).expect("能看见前面的模型");
    h.click(x, y);
    settle(&h, "选中前面的模型");
    assert_eq!(h.look(|w: &ChatRoot| w.store.settings.model.clone()), model(2));
    assert_eq!(h.look(|w: &ChatRoot| w.settings.filter.text.clone()), model(2));

    let before = h.look(|w: &ChatRoot| w.settings.model_scroll.pos());
    h.wheel(x, y, -10.0 * MODEL_ROW_H);
    settle(&h, "滚动");
    if crate::view::gold_test::enabled() {
        let (w, _, rgba) = h.screenshot().expect("模型列表离屏画面");
        crate::view::gold_test::picture("picker-scrolled", &(w, rgba));
    }
    assert!(h.look(|w: &ChatRoot| w.settings.model_scroll.pos()) > before + MODEL_ROW_H, "滚的是模型列表");
    let (x, y) = row_at(&h, 12).expect("滚动后能看见后面的模型");
    h.click(x, y);
    settle(&h, "选中后面的模型");
    assert_eq!(h.look(|w: &ChatRoot| w.store.settings.model.clone()), model(12));

    h.key("escape", None);
    settle(&h, "关闭");
    h.look(|w: &ChatRoot| {
        assert!(!w.drawers.right.is_open());
        assert!(w.shell.as_ref().is_some_and(|s| s.overlay.is_none()));
    });
    assert!(!h.frame_pending());
}
