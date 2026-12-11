//! vn 的测试：对白的拆分、画面的区域。

use super::{flatten, VnArea, VnFrame};
use crate::text::markdown::parse;
use silky_flat::{Insets, Px, Size};

#[test]
fn dialogue_text_flattens_lists_and_tables() {
    let doc = parse("# 标题\n\n段落 **粗**\n\n- 甲\n- 乙\n\n3. 三\n4. 四\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n> 引用");
    let mut s = String::new();
    flatten(&doc.blocks, &mut s);
    assert_eq!(s, "标题\n段落 粗\n• 甲\n• 乙\n3. 三\n4. 四\na  ·  b\n1  ·  2\n引用");
}

#[test]
fn curtain_image_never_exposes_a_gap_below_it() {
    // 背景图的下缘始终不高于帘幕下缘：视差只让图从上方落下，帘幕里不会露出图外的黑边
    let h = 800.0;
    for i in 0..=20 {
        let f = VnFrame { p: i as f32 / 20.0, content: 0.0 };
        assert!(f.image_top(h) + h >= f.p * h - 1e-3);
        assert!(f.image_top(h) <= 0.0);
    }
    assert_eq!(VnFrame { p: 1.0, content: 1.0 }.image_top(h), 0.0, "铺满时就位");
    assert_eq!(VnFrame { p: 1.0, content: 1.0 }.edge(), 0.0, "落地后没有下缘投影");
    assert_eq!(VnFrame { p: 0.0, content: 0.0 }.edge(), 0.0);
}

#[test]
fn curtain_covers_the_bars_the_main_area_leaves_out() {
    // 手机：状态栏 40、导航栏 24。铺满时帘幕下缘越过主界面下缘，背景图从状态栏顶上开始
    let safe = Insets { top: Px(40.0), bottom: Px(24.0), left: Px(0.0), right: Px(0.0) };
    let area = VnArea::new(Size::new(Px(400.0), Px(864.0)), safe, 800.0);
    let full = VnFrame { p: 1.0, content: 1.0 };
    assert_eq!(area.curtain(full), 824.0);
    assert_eq!(area.strips().collect::<Vec<_>>(), [(0.0, 0.0, 400.0, 40.0), (0.0, 840.0, 400.0, 24.0)]);
    // 桌面端没有留白：主界面坐标就是窗口坐标，也用不着垫底的那一面
    let plain = VnArea::new(Size::new(Px(800.0), Px(600.0)), Insets::default(), 600.0);
    assert_eq!(plain.curtain(VnFrame { p: 0.5, content: 0.0 }), 300.0);
    assert!(!plain.has_strips());
}

#[test]
fn input_restyles_only_while_the_curtain_crosses_it() {
    let at = |p: f32| VnFrame { p, content: 0.0 }.input_cover(p * 800.0, 800.0, 100.0);
    assert_eq!(at(0.85), 0.0, "下缘还没到输入框");
    assert!(at(0.94) > 0.0 && at(0.94) < 1.0);
    assert_eq!(at(1.0), 1.0);
    assert_eq!(VnFrame { p: 1.0, content: 0.0 }.input_cover(800.0, 800.0, 0.0), 1.0, "还没量到时也能铺满");
}

#[test]
fn vn_button_shape_radius_matches_button_size() {
    assert_eq!(super::VN_BUTTON * 0.5, 17.0);
}
