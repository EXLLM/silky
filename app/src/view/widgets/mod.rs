//! 各页共用的控件与动效：输入框、光标、滑动亮条、滚动区域、入场、抽屉曲线、图标、模糊与景深，调色板与控件套件（ink、kit），平表界面的建法（page）。
//! 不认识具体的设置项或消息。

pub(in crate::view) mod field;
pub(in crate::view) mod ink;
pub(in crate::view) mod kit;
pub(in crate::view) mod knob;
pub(in crate::view) mod page;

pub(in crate::view) use page::{block, page, settings_page};

pub(super) mod blur;
pub(super) mod caret;
pub(crate) mod depth;
pub(super) mod drawer;
pub(super) mod icons;
pub(super) mod motion;
pub(super) mod panel_scroll;
pub(super) mod scroll_reveal;
pub(super) mod slide_bar;
pub(crate) mod thumbs;
pub(crate) mod tween;
