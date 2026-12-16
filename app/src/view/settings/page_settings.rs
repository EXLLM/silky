//! 页面自定义：设置里点进去的一页，放界面的外观与动画。页面与设置抽屉同一套抽屉动画（见 drawer.rs）从右边滑进来，卡片错峰入场；改动立刻反映在抽屉和底下的界面上。
//!
//! 开关与滑块都写在 SECTIONS 这张表里，一张卡片一个 Section，卡片在页面上的次序见 PAGES；颜色的滑块与对话框的颜色同一套（见 box_settings.rs）

use std::time::{Duration, Instant};

use silky_flat::*;
use silky_flat::{block, col, row, ty, Drag, DragPhase, Skin, Type, Ui, ROUND};

use super::box_settings::{box_card, channel, default_style, Channel, Who};
use super::profile_settings::profile_card;
use super::settings_panel::{SettingsPanel, PANEL_PAD};
use super::vn_settings::vn_card;
use crate::data::store::{AvatarBorder, BgPage, PageColors, PageSettings, SkyScene, Store};
use crate::i18n::{t, tr, trc};
use crate::theme::dark;
use crate::view::widgets::{ink::*, kit::*};
use crate::view::widgets::drawer::PANEL_DUR;
use crate::view::widgets::icons::{icon_bit, icon_shown, Icon};
use crate::view::widgets::panel_scroll::PanelScroll;
use crate::view::World;

/// 一张卡片里的行（颜色的行）的亮条的圆角
const ROW_RADIUS: f32 = 10.0;

struct Switch {
    label: &'static str,
    hint: &'static str,
    get: fn(&PageSettings) -> bool,
    set: fn(&mut PageSettings, bool),
}

struct Param {
    label: &'static str,
    range: (f32, f32),
    step: f32,
    digits: usize,
    unit: &'static str,
    /// 所属的开关关着时这个滑块不显示
    shown: fn(&PageSettings) -> bool,
    get: fn(&PageSettings) -> f32,
    set: fn(&mut PageSettings, f32),
}

struct Section {
    title: &'static str,
    icon: Icon,
    note: Option<&'static str>,
    /// 平时收着，点标题展开（开关太多的卡片）
    fold: bool,
    switches: &'static [Switch],
    params: &'static [Param],
    reset: fn(&mut PageSettings),
}

/// 一组逐字入场的滑块
macro_rules! motion_params {
    ($g:ident) => {
        motion_params!($g, |p| p.$g.on)
    };
    ($g:ident, $stagger_shown:expr) => {
        &[
            Param { label: t("时长（越短越快）"), range: (0.02, 2.5), step: 0.01, digits: 2, unit: "s", shown: |p| p.$g.on, get: |p| p.$g.duration, set: |p, v| p.$g.duration = v },
            Param { label: t("字与字的间隔（越短越快）"), range: (0.0, 0.12), step: 0.001, digits: 3, unit: "s", shown: $stagger_shown, get: |p| p.$g.stagger, set: |p, v| p.$g.stagger = v },
            Param { label: t("起始位置·水平（负值在左）"), range: (-5.0, 5.0), step: 0.05, digits: 2, unit: "em", shown: |p| p.$g.on, get: |p| p.$g.shift, set: |p, v| p.$g.shift = v },
            Param { label: t("起始位置·竖直（负值在上）"), range: (-5.0, 5.0), step: 0.05, digits: 2, unit: "em", shown: |p| p.$g.on, get: |p| p.$g.rise, set: |p, v| p.$g.rise = v },
            Param { label: t("起始大小"), range: (0.1, 2.0), step: 0.01, digits: 2, unit: "", shown: |p| p.$g.on, get: |p| p.$g.scale, set: |p, v| p.$g.scale = v },
            Param { label: t("模糊度"), range: (0.0, 30.0), step: 0.1, digits: 1, unit: "px", shown: |p| p.$g.on, get: |p| p.$g.blur, set: |p, v| p.$g.blur = v },
            Param { label: t("起始不透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.$g.on, get: |p| p.$g.opacity_from, set: |p, v| p.$g.opacity_from = v },
            Param { label: t("显示完全的时机（占时长的比例）"), range: (0.05, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.$g.on, get: |p| p.$g.opacity_stop, set: |p, v| p.$g.opacity_stop = v },
        ]
    };
}

/// 一组条目滚进视口时的入场参数
macro_rules! entry_params {
    ($g:ident) => {
        &[
            Param { label: t("加载速度（越大越快）"), range: (0.25, 4.0), step: 0.05, digits: 2, unit: "×", shown: |_| true, get: |p| p.$g.speed, set: |p, v| p.$g.speed = v },
            Param { label: t("时长（越短越快）"), range: (0.05, 2.0), step: 0.01, digits: 2, unit: "s", shown: |_| true, get: |p| p.$g.duration, set: |p, v| p.$g.duration = v },
            Param { label: t("第一条开始前等待"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "s", shown: |_| true, get: |p| p.$g.delay, set: |p, v| p.$g.delay = v },
            Param { label: t("相邻两条错开的间隔"), range: (0.0, 0.3), step: 0.005, digits: 3, unit: "s", shown: |_| true, get: |p| p.$g.stagger, set: |p, v| p.$g.stagger = v },
        ]
    };
}

/// 一种图标的显示开关
macro_rules! icon_switch {
    ($kind:expr, $label:expr, $hint:expr) => {
        Switch {
            label: $label,
            hint: $hint,
            get: |p| p.hidden_icons & icon_bit($kind) == 0,
            set: |p, on| {
                if on { p.hidden_icons &= !icon_bit($kind) } else { p.hidden_icons |= icon_bit($kind)
                }
            },
        }
    };
}

static SECTIONS: [Section; 27] = [
    Section {
        title: t("界面显示"),
        icon: Icon::Sliders,
        note: None,
        fold: false,
        switches: &[
            Switch { label: t("亮条"), hint: t("光标所在项的亮条，碰到按键时变白"), get: |p| p.bright_bar, set: |p, v| p.bright_bar = v },
            Switch { label: t("选中背景"), hint: t("当前选中项底下的灰条（选中背景），颜色、透明度与玻璃在下面的“选中背景”里调"), get: |p| p.gray_bar, set: |p, v| p.gray_bar = v },
            Switch { label: t("文字与图标变蓝"), hint: t("当前选中项的文字和图标变蓝，光标碰到的项不变色"), get: |p| p.blue_ink, set: |p, v| p.blue_ink = v },
            Switch { label: t("描边与分隔线"), hint: t("卡片、抽屉、对话框的浅色边线和卡片里的分隔线"), get: |p| p.lines, set: |p, v| p.lines = v },
            Switch { label: t("输入框边框"), hint: t("聊天输入框的边框，玻璃输入框是一圈玻璃边框"), get: |p| p.input_border, set: |p, v| p.input_border = v },
            Switch { label: t("镂空"), hint: t("设置里的输入框、缩略图和编辑提示条不铺底色，透出背景"), get: |p| p.hollow, set: |p, v| p.hollow = v },
            Switch { label: t("镂空开关"), hint: t("开关不铺底色，只画一圈描边，滑块也是空心的"), get: |p| p.hollow_switch, set: |p, v| p.hollow_switch = v },
            Switch { label: t("参数背景"), hint: t("参数滑块的轨道底色，关掉后只剩变色的那一段"), get: |p| p.param_bg, set: |p, v| p.param_bg = v },
            Switch { label: t("滑块物理"), hint: t("开关、选择条、参数滑块碰到边框就弹回，来回撞几下吸回原位；速度与回弹幅度在下面调"), get: |p| p.slider_physics, set: |p, v| p.slider_physics = v },
            Switch { label: t("控件用玻璃"), hint: t("开关的底色与滑块、参数滑块的轨道与圆点换成玻璃，材质跟着卡片的设置"), get: |p| p.control_glass, set: |p, v| p.control_glass = v },
            Switch { label: t("帧率显示"), hint: t("顶栏中间的帧率、刷新率和消息数"), get: |p| p.hud, set: |p, v| p.hud = v },
            Switch { label: t("流光"), hint: t("进行中的字（测试中…、删除中…、用时）上反复扫过一道亮一点的光。关掉后只换字"), get: |p| p.shimmer, set: |p, v| p.shimmer = v },
        ],
        params: &[
            Param { label: t("物理速度（越大越快）"), range: (0.3, 3.0), step: 0.05, digits: 2, unit: "×", shown: |p| p.slider_physics, get: |p| p.physics_speed, set: |p, v| p.physics_speed = v },
            Param { label: t("回弹幅度（越大弹得越多）"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.slider_physics, get: |p| p.physics_bounce, set: |p, v| p.physics_bounce = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.physics_speed, p.physics_bounce) = (d.physics_speed, d.physics_bounce);
            (p.bright_bar, p.gray_bar, p.blue_ink) = (d.bright_bar, d.gray_bar, d.blue_ink);
            (p.lines, p.input_border, p.hollow, p.hud, p.shimmer) = (d.lines, d.input_border, d.hollow, d.hud, d.shimmer);
            (p.hollow_switch, p.param_bg, p.control_glass, p.slider_physics) = (d.hollow_switch, d.param_bg, d.control_glass, d.slider_physics);
        },
    },
    Section {
        title: t("亮条"),
        icon: Icon::Spark,
        note: Some(t("亮条的开关在上面的“界面显示”里，颜色在下面。亮条是玻璃时材质跟着设置里对话管理的亮条")),
        fold: false,
        switches: &[Switch { label: t("亮条用玻璃"), hint: t("亮条换成玻璃，对话管理、设置、模型列表和工具栏里的小亮条都是。关掉则是实色的底"), get: |p| p.bar_glass, set: |p, v| p.bar_glass = v }],
        params: &[Param { label: t("亮条透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.bright_bar, get: |p| p.bar_alpha, set: |p, v| p.bar_alpha = v }],
        reset: |p| {
            let d = PageSettings::default();
            (p.bar_alpha, p.bar_glass) = (d.bar_alpha, d.bar_glass);
        },
    },
    Section {
        title: t("辉光与光标"),
        icon: Icon::Spark,
        note: Some(t("辉光的颜色在上面的“颜色”里，光标的颜色在下面")),
        fold: false,
        switches: &[
            Switch { label: t("输入框辉光"), hint: t("输入框外面的一圈辉光，玻璃输入框也一样"), get: |p| p.input_glow, set: |p, v| p.input_glow = v },
            Switch { label: t("辉光常亮"), hint: t("开启输入框辉光后，打开此项可让未聚焦的输入框也亮起"), get: |p| p.input_glow_always, set: |p, v| p.input_glow_always = v },
            Switch { label: t("光标"), hint: t("输入框里闪烁的光标。关掉后只是不画，打字与输入法照常"), get: |p| p.caret, set: |p, v| p.caret = v },
        ],
        params: &[
            Param { label: t("辉光浓度"), range: (0.2, 5.0), step: 0.05, digits: 2, unit: "×", shown: |p| p.input_glow, get: |p| p.glow_strength, set: |p, v| p.glow_strength = v },
            Param { label: t("辉光大小"), range: (0.3, 4.0), step: 0.05, digits: 2, unit: "×", shown: |p| p.input_glow, get: |p| p.glow_size, set: |p, v| p.glow_size = v },
            Param { label: t("光标透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.caret, get: |p| p.caret_opacity, set: |p, v| p.caret_opacity = v },
            Param { label: t("光标闪烁间隔"), range: (0.1, 2.0), step: 0.01, digits: 2, unit: "s", shown: |p| p.caret, get: |p| p.caret_blink, set: |p, v| p.caret_blink = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            p.input_glow_always = d.input_glow_always;
            (p.input_glow, p.glow_strength, p.glow_size) = (d.input_glow, d.glow_strength, d.glow_size);
            (p.caret, p.caret_opacity, p.caret_blink) = (d.caret, d.caret_opacity, d.caret_blink);
        },
    },
    Section {
        title: t("透明度"),
        icon: Icon::Drop,
        note: Some(t("100% 为完全不透明")),
        fold: false,
        switches: &[],
        params: &[
            Param { label: t("页面不透明度（透出窗口背后的桌面）"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.page_alpha, set: |p, v| p.page_alpha = v },
            Param { label: t("背景图不透明度（透出页面底色）"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.bg_alpha, set: |p, v| p.bg_alpha = v },
            Param { label: t("抽屉不透明度（抽屉没开玻璃时）"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.panel_alpha, set: |p, v| p.panel_alpha = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.page_alpha, p.bg_alpha, p.panel_alpha) = (d.page_alpha, d.bg_alpha, d.panel_alpha);
        },
    },
    Section {
        title: t("图片"),
        icon: Icon::Image,
        note: Some(t("页面与抽屉的背景图。盖色用来让文字不融进图里，没开玻璃时生效，颜色在下面")),
        fold: false,
        switches: &[Switch { label: t("图上盖一层颜色"), hint: t("没开玻璃时，对话管理和设置的背景图上盖一层颜色，文字更清楚"), get: |p| p.image_veil, set: |p, v| p.image_veil = v }],
        params: &[
            Param { label: t("盖色透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.image_veil, get: |p| p.image_veil_alpha, set: |p, v| p.image_veil_alpha = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.image_veil, p.image_veil_alpha) = (d.image_veil, d.image_veil_alpha);
        },
    },
    Section {
        title: t("背景模糊"),
        icon: Icon::Image,
        note: Some(t("打开抽屉时底下画面的变化。没有背景图的普通对话页模糊成灰色的排版")),
        fold: false,
        switches: &[
            Switch { label: t("普通对话页模糊"), hint: t("关掉后底下的对话保持清晰，只有遮罩"), get: |p| p.chat_blur, set: |p, v| p.chat_blur = v },
            Switch { label: t("视觉小说模糊"), hint: t("关掉后舞台与人物保持清晰，只有遮罩"), get: |p| p.vn_blur, set: |p, v| p.vn_blur = v },
            Switch { label: t("抽屉顶开消息"), hint: t("打开设置、对话管理时，消息跟着抽屉的边一起滑开，让出位置"), get: |p| p.drawer_push, set: |p, v| p.drawer_push = v },
        ],
        params: &[
            Param { label: t("普通对话页模糊强度"), range: (1.0, 60.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.chat_blur, get: |p| p.chat_blur_sigma, set: |p, v| p.chat_blur_sigma = v },
            Param { label: t("视觉小说模糊强度"), range: (1.0, 60.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.vn_blur, get: |p| p.vn_blur_sigma, set: |p, v| p.vn_blur_sigma = v },
            Param { label: t("遮罩浓度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.scrim, set: |p, v| p.scrim = v },
            Param { label: t("主界面压暗"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.dim, set: |p, v| p.dim = v },
            Param { label: t("主界面平移距离"), range: (0.0, 100.0), step: 1.0, digits: 0, unit: "px", shown: |_| true, get: |p| p.shift, set: |p, v| p.shift = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.chat_blur, p.vn_blur, p.chat_blur_sigma, p.vn_blur_sigma) = (d.chat_blur, d.vn_blur, d.chat_blur_sigma, d.vn_blur_sigma);
            (p.scrim, p.dim, p.shift, p.drawer_push) = (d.scrim, d.dim, d.shift, d.drawer_push);
        },
    },
    Section {
        title: t("流式传输"),
        icon: Icon::Wave,
        note: None,
        fold: false,
        switches: &[
            Switch { label: t("流式传输"), hint: t("回复一边生成一边发过来。关掉后等模型生成完一次显示，中转站不支持流式时可以关掉"), get: |p| p.streaming, set: |p, v| p.streaming = v },
            Switch { label: t("流式输出动画"), hint: t("回复里每个字的入场，视觉小说的对白也用它。关掉后字一到就直接显示"), get: |p| p.stream.on, set: |p, v| p.stream.on = v },
            Switch {
                label: t("回复时按回车停止"),
                hint: t("AI 回复期间，在输入框按回车停止当前回复；没有回复时仍正常发送，Shift+回车始终换行"),
                get: |p| p.enter_stop,
                set: |p, v| p.enter_stop = v,
            },
        ],
        params: motion_params!(stream),
        reset: |p| {
            let d = PageSettings::default();
            (p.streaming, p.stream, p.enter_stop) = (d.streaming, d.stream, d.enter_stop);
        },
    },
    Section {
        title: t("文本过快动画"),
        icon: Icon::Retry,
        note: Some(t("回复到得比逐字入场快时，积压的字压缩间隔、一齐滑入，跟上到达的速度")),
        fold: false,
        switches: &[Switch { label: t("文本过快动画"), hint: t("关掉后不压缩，字一直按上面的间隔排队，回复很快时显示会落后于到达"), get: |p| p.fast.on, set: |p, v| p.fast.on = v }],
        params: &[
            Param { label: t("积压的字最晚多久全部出发"), range: (0.05, 6.0), step: 0.05, digits: 2, unit: "s", shown: |p| p.fast.on, get: |p| p.fast.max_delay, set: |p, v| p.fast.max_delay = v },
            Param { label: t("压缩后的最小间隔"), range: (0.0, 0.03), step: 0.0002, digits: 4, unit: "s", shown: |p| p.fast.on, get: |p| p.fast.min_stagger, set: |p, v| p.fast.min_stagger = v },
            Param { label: t("合并成一团同时滑入的时间窗"), range: (0.0, 0.3), step: 0.005, digits: 3, unit: "s", shown: |p| p.fast.on, get: |p| p.fast.burst, set: |p, v| p.fast.burst = v },
        ],
        reset: |p| p.fast = PageSettings::default().fast,
    },
    Section {
        title: t("输入动画"),
        icon: Icon::Edit,
        note: Some(t("聊天输入框和设置里的输入框，新打的字如何出现。打得快时字与字的间隔跟流式输出一样")),
        fold: false,
        switches: &[Switch { label: t("输入动画"), hint: t("关掉后新字直接显示"), get: |p| p.typing.on, set: |p, v| p.typing.on = v }],
        params: motion_params!(typing, |_| false),
        reset: |p| p.typing = PageSettings::default().typing,
    },
    Section {
        title: t("对话加载"),
        icon: Icon::Retry,
        note: Some(t("打开对话管理里的对话时，恢复的消息逐字出现。刚发出的提问也用它")),
        fold: false,
        switches: &[Switch { label: t("对话加载动画"), hint: t("关掉后打开对话时消息直接显示"), get: |p| p.load.on, set: |p, v| p.load.on = v }],
        params: motion_params!(load),
        reset: |p| p.load = PageSettings::default().load,
    },
    Section {
        title: t("删除动画"),
        icon: Icon::Trash,
        note: Some(t("删除的字把输入动画原路倒放回去，所以路线和模糊跟着输入动画的参数走")),
        fold: false,
        switches: &[Switch { label: t("删除动画"), hint: t("关掉后删除的字立刻消失"), get: |p| p.delete.on, set: |p, v| p.delete.on = v }],
        params: &[
            Param { label: t("倒放速度"), range: (0.1, 5.0), step: 0.05, digits: 2, unit: "×", shown: |p| p.delete.on, get: |p| p.delete.speed, set: |p, v| p.delete.speed = v },
            Param { label: t("一次删多个字时的间隔"), range: (0.0, 0.12), step: 0.001, digits: 3, unit: "s", shown: |p| p.delete.on, get: |p| p.delete.stagger, set: |p, v| p.delete.stagger = v },
        ],
        reset: |p| p.delete = PageSettings::default().delete,
    },
    Section {
        title: t("图标显示"),
        icon: Icon::Image,
        note: Some(t("关掉的图标不占位，旁边的文字补上来。只有图标的按钮换成文字，功能还在")),
        fold: true,
        switches: &[
            Switch {
                label: t("显示按钮"),
                hint: t("主页面上的设置、对话管理和视觉小说的退出按钮。关掉后用 Ctrl+D 开关设置、Ctrl+A 开关对话管理、Esc 退出视觉小说（手机上始终显示）"),
                get: |p| p.main_buttons,
                set: |p, v| p.main_buttons = v,
            },
            icon_switch!(Icon::Menu, t("菜单"), t("顶栏打开对话管理的按钮（换成“对话”）")),
            icon_switch!(Icon::Sliders, t("调节"), t("顶栏和视觉小说里打开设置的按钮（换成“设置”），设置里的页面自定义")),
            icon_switch!(Icon::Close, t("关闭"), t("关闭抽屉、移除的叉（换成文字）；取消编辑、关掉设置、退出视觉小说的星星也随它")),
            icon_switch!(Icon::Refresh, t("刷新"), t("刷新模型列表、重连 MCP（换成文字）")),
            icon_switch!(Icon::Trash, t("删除"), t("视觉小说设置里的删除")),
            icon_switch!(Icon::Check, t("对勾"), t("模型列表里当前模型的勾（Markdown 任务列表的勾不受影响）")),
            icon_switch!(Icon::Spark, t("思考"), t("思考过程胶囊里的星")),
            icon_switch!(Icon::ChevronRight, t("右箭头"), t("进入下一层、展开思考过程")),
            icon_switch!(Icon::ChevronLeft, t("左箭头"), t("返回上一层")),
            icon_switch!(Icon::Globe, t("地球"), t("联网搜索的标题和回复上方的提示")),
            icon_switch!(Icon::Wrench, t("扳手"), t("API 配置、MCP 服务器的标题")),
            icon_switch!(Icon::Folder, t("文件夹"), t("项目的标题")),
            icon_switch!(Icon::Wave, t("声波"), t("语音合成的标题")),
            icon_switch!(Icon::Image, t("图片"), t("背景图片、视觉小说的标题")),
            icon_switch!(Icon::User, t("人像"), t("头像与名字的标题")),
            icon_switch!(Icon::Drop, t("水滴"), t("玻璃材质的标题")),
            icon_switch!(Icon::Download, t("下载"), t("代码块、生成的图片视频旁的下载与保存")),
            icon_switch!(Icon::Open, t("预览"), t("代码块里网页、SVG、PDF、图片旁的预览")),
            icon_switch!(Icon::Terminal, t("终端"), t("回复底下本地 Agent 运行命令的那一行")),
        ],
        params: &[],
        reset: |p| (p.main_buttons, p.hidden_icons) = (true, 0),
    },
    Section {
        title: t("头像边框"),
        icon: Icon::User,
        note: Some(t("边框画在头像的外缘，颜色在下面。液态玻璃边框是玻璃的一圈，颜色即玻璃的着色")),
        fold: false,
        switches: &[
            Switch {
                label: t("显示边框"),
                hint: t("头像外缘的一圈"),
                get: |p| p.avatar_border != AvatarBorder::Off,
                set: |p, v| p.avatar_border = if !v { AvatarBorder::Off } else if p.avatar_border == AvatarBorder::Off { AvatarBorder::Line } else { p.avatar_border },
            },
            Switch {
                label: t("液态玻璃边框"),
                hint: t("边框换成液态玻璃的一圈。关掉则是一道实线"),
                get: |p| p.avatar_border == AvatarBorder::Glass,
                set: |p, v| p.avatar_border = if v { AvatarBorder::Glass } else if p.avatar_border == AvatarBorder::Off { AvatarBorder::Off } else { AvatarBorder::Line },
            },
        ],
        params: &[
            Param { label: t("边框宽度"), range: (0.5, 6.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.avatar_border != AvatarBorder::Off, get: |p| p.avatar_border_width, set: |p, v| p.avatar_border_width = v },
            Param { label: t("边框透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.avatar_border != AvatarBorder::Off, get: |p| p.avatar_border_opacity, set: |p, v| p.avatar_border_opacity = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.avatar_border, p.avatar_border_width, p.avatar_border_opacity) = (d.avatar_border, d.avatar_border_width, d.avatar_border_opacity);
        },
    },
    Section {
        title: t("对话管理"),
        icon: Icon::Chat,
        note: Some(t("对话行的边框、间距、水波涟漪与加载。对话行和背景合并时行没有边框；间距开着时行与行之间留出空隙，关掉时行与行紧挨着")),
        fold: false,
        switches: &[
            Switch { label: t("对话行和背景合并"), hint: t("对话行去掉玻璃和边框，直接落在抽屉的背景上，亮条也没有边和投影；关掉时保留原来的边框"), get: |p| p.history_blend, set: |p, v| p.history_blend = v },
            Switch { label: t("对话行的间距"), hint: t("开着时行与行之间留出空隙，间距在下面调"), get: |p| p.history_gap_on, set: |p, v| p.history_gap_on = v },
            Switch { label: t("逐行滑入"), hint: t("间距关闭时生效：开着时每一行单独滑入、滑完合成一块；关掉时整列一起入场"), get: |p| p.history_row_slide, set: |p, v| p.history_row_slide = v },
            Switch { label: t("上拉搜索"), hint: t("搜索框平时收在“新建对话”里：长按“新建对话”半秒，它浮起来变成可以拖动的，往上拖到顶撞一下弹回，或者往下拉得够深再松手让它弹到顶，搜索框就从它里面展开。搜索框空着时点开别处又收回去。关掉时搜索框一直在按钮下面"), get: |p| p.history_pull_search, set: |p, v| p.history_pull_search = v },
            Switch { label: t("拖动时列表让位"), hint: t("上拉搜索开着时生效：往下拉“新建对话”，下面的搜索框和对话列表跟着往下让出位置，松手一起回去。关掉时按钮直接盖在列表上"), get: |p| p.history_pull_room, set: |p, v| p.history_pull_room = v },
            Switch { label: t("水波涟漪"), hint: t("光标划过、按下对话行时玻璃上起水波涟漪（玻璃材质里的流体开着时）。关掉后对话行、亮条与选中背景的玻璃是静的"), get: |p| p.history_ripple, set: |p, v| p.history_ripple = v },
        ],
        params: &[
            Param { label: t("间距"), range: (0.0, 16.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.history_gap_on, get: |p| p.history_gap, set: |p, v| p.history_gap = v },
            Param { label: t("新建对话透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.new_chat_alpha, set: |p, v| p.new_chat_alpha = v },
            Param { label: t("加载速度（越大越快）"), range: (0.25, 4.0), step: 0.05, digits: 2, unit: "×", shown: |_| true, get: |p| p.history_entry.speed, set: |p, v| p.history_entry.speed = v },
            Param { label: t("对话入场时长（越短越快）"), range: (0.05, 2.0), step: 0.01, digits: 2, unit: "s", shown: |_| true, get: |p| p.history_entry.duration, set: |p, v| p.history_entry.duration = v },
            Param { label: t("第一行开始前等待"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "s", shown: |_| true, get: |p| p.history_entry.delay, set: |p, v| p.history_entry.delay = v },
            Param { label: t("相邻两行错开的间隔"), range: (0.0, 0.3), step: 0.005, digits: 3, unit: "s", shown: |_| true, get: |p| p.history_entry.stagger, set: |p, v| p.history_entry.stagger = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.history_blend, p.history_gap_on, p.history_gap, p.history_row_slide) = (d.history_blend, d.history_gap_on, d.history_gap, d.history_row_slide);
            (p.new_chat_alpha, p.history_entry, p.history_ripple, p.history_pull_search) = (d.new_chat_alpha, d.history_entry, d.history_ripple, d.history_pull_search);
            p.history_pull_room = d.history_pull_room;
        },
    },
    Section {
        title: t("模糊"),
        icon: Icon::Drop,
        note: Some(t("页面背景图直接模糊；对话框、输入框与设置里的输入框换成毛玻璃，透出的画面模糊；框里的文字也可以模糊。与上面的“背景模糊”（抽屉打开时的遮罩）不是一回事")),
        fold: false,
        switches: &[
            Switch { label: t("页面背景模糊"), hint: t("对话页的背景图直接模糊，不必打开抽屉"), get: |p| p.blur_bg, set: |p, v| p.blur_bg = v },
            Switch { label: t("对话框模糊"), hint: t("提问与回复的对话框换成毛玻璃，透出的背景模糊"), get: |p| p.blur_dialog, set: |p, v| p.blur_dialog = v },
            Switch { label: t("输入框模糊"), hint: t("聊天输入框换成毛玻璃（液态玻璃时先模糊再折射）"), get: |p| p.blur_input, set: |p, v| p.blur_input = v },
            Switch { label: t("其他输入框模糊"), hint: t("设置里的输入框换成毛玻璃"), get: |p| p.blur_field, set: |p, v| p.blur_field = v },
            Switch { label: t("框里文字模糊"), hint: t("对话框、输入框、设置输入框里的文字也模糊"), get: |p| p.blur_text, set: |p, v| p.blur_text = v },
            Switch { label: t("输入框周围模糊"), hint: t("从输入框上方渐渐变糊，一直到窗口底边，消息和背景一起模糊"), get: |p| p.blur_mist, set: |p, v| p.blur_mist = v },
            Switch { label: t("输入框周围消息模糊"), hint: t("只模糊滑到输入框旁边的消息，背景不模糊。和上一项各管各的"), get: |p| p.blur_mist_msg, set: |p, v| p.blur_mist_msg = v },
        ],
        params: &[
            Param { label: t("页面背景模糊强度"), range: (1.0, 60.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.blur_bg, get: |p| p.blur_bg_sigma, set: |p, v| p.blur_bg_sigma = v },
            Param { label: t("对话框模糊强度"), range: (0.0, 24.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.blur_dialog, get: |p| p.blur_dialog_sigma, set: |p, v| p.blur_dialog_sigma = v },
            Param { label: t("输入框模糊强度"), range: (0.0, 24.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.blur_input, get: |p| p.blur_input_sigma, set: |p, v| p.blur_input_sigma = v },
            Param { label: t("其他输入框模糊强度"), range: (0.0, 24.0), step: 0.5, digits: 1, unit: "px", shown: |p| p.blur_field, get: |p| p.blur_field_sigma, set: |p, v| p.blur_field_sigma = v },
            Param { label: t("框里文字模糊强度"), range: (0.1, 6.0), step: 0.1, digits: 1, unit: "px", shown: |p| p.blur_text, get: |p| p.blur_text_sigma, set: |p, v| p.blur_text_sigma = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.blur_bg, p.blur_bg_sigma) = (d.blur_bg, d.blur_bg_sigma);
            (p.blur_dialog, p.blur_dialog_sigma) = (d.blur_dialog, d.blur_dialog_sigma);
            (p.blur_input, p.blur_input_sigma) = (d.blur_input, d.blur_input_sigma);
            (p.blur_field, p.blur_field_sigma) = (d.blur_field, d.blur_field_sigma);
            (p.blur_text, p.blur_text_sigma) = (d.blur_text, d.blur_text_sigma);
            (p.blur_mist, p.blur_mist_msg) = (d.blur_mist, d.blur_mist_msg);
        },
    },
    Section {
        title: t("工具栏"),
        icon: Icon::Sliders,
        note: Some(t("消息下方的多功能栏。背景默认透明；玻璃设置里“消息工具栏”换成玻璃时，下面的颜色与透明度给玻璃着色。光标所在的按钮底下是一个小圆形亮条，形状与亮条相同，玻璃跟着上面的“亮条用玻璃”。颜色在下面")),
        fold: false,
        switches: &[Switch {
            label: t("和消息框同参数"),
            hint: t("工具栏的颜色、透明度与玻璃跟着它所在的消息框（提问或回复对话框）走，下面的背景透明度与颜色不再生效"),
            get: |p| p.toolbar_match_box,
            set: |p, v| p.toolbar_match_box = v,
        }],
        params: &[
            Param { label: t("工具栏背景透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| !p.toolbar_match_box, get: |p| p.toolbar_alpha, set: |p, v| p.toolbar_alpha = v },
            Param { label: t("小亮条透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.bright_bar, get: |p| p.toolbar_bar_alpha, set: |p, v| p.toolbar_bar_alpha = v },
            Param { label: t("按钮字号"), range: (9.0, 20.0), step: 0.5, digits: 1, unit: "px", shown: |_| true, get: |p| p.toolbar_text, set: |p, v| p.toolbar_text = v },
            Param { label: t("按钮间距"), range: (0.0, 16.0), step: 0.5, digits: 1, unit: "px", shown: |_| true, get: |p| p.toolbar_gap, set: |p, v| p.toolbar_gap = v },
            Param { label: t("玻璃投影"), range: (0.0, 2.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.toolbar_shadow, set: |p, v| p.toolbar_shadow = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.toolbar_alpha, p.toolbar_bar_alpha, p.toolbar_match_box) = (d.toolbar_alpha, d.toolbar_bar_alpha, d.toolbar_match_box);
            (p.toolbar_text, p.toolbar_gap, p.toolbar_shadow) = (d.toolbar_text, d.toolbar_gap, d.toolbar_shadow);
        },
    },
    Section {
        title: t("统一强调色"),
        icon: Icon::Drop,
        note: Some(t("开着时，亮条、新建对话、辉光、光标、头像边框、图片盖色、选中文字与工具栏的颜色都跟着强调色，它们的颜色滑块收起；透明度仍在各自的卡片里单独调。关掉后这些颜色各自可调")),
        fold: false,
        switches: &[Switch { label: t("统一强调色"), hint: t("颜色跟着强调色走，颜色滑块收起"), get: |p| p.unified_accent, set: |p, v| p.unified_accent = v }],
        params: &[],
        reset: |p| p.unified_accent = PageSettings::default().unified_accent,
    },
    Section {
        title: t("设置选项加载"),
        icon: Icon::Sliders,
        note: Some(t("设置抽屉里的选项滚进视口时依次落下：加载速度（整体快慢的倍数）、时长、第一条开始的等待与相邻两条的错开间隔")),
        fold: false,
        switches: &[],
        params: entry_params!(option_entry),
        reset: |p| p.option_entry = PageSettings::default().option_entry,
    },
    Section {
        title: t("天空"),
        icon: Icon::Spark,
        note: Some(t("实时算出来的天空：大气散射、云、雨、星空、极光和水面。光会照到视觉小说的人物身上，也落在页面上：太阳在身后时人物是逆光的，气泡和人物会挡住光束、投下影子。盖过这两个页面的背景图")),
        fold: false,
        switches: &[
            Switch { label: t("视觉小说页面"), hint: t("舞台的背景换成天空，人物跟着天空受光"), get: |p| p.sky_vn, set: |p, v| p.sky_vn = v },
            Switch { label: t("普通对话页面"), hint: t("对话页的背景换成天空，消息和气泡跟着受光"), get: |p| p.sky_chat, set: |p, v| p.sky_chat = v },
        ],
        params: &[
            Param { label: t("人物受光"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_actor, set: |p, v| p.sky_actor = v },
            Param { label: t("人物阴影"), range: (0.0, 1.3), step: 0.01, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_actor_shadow, set: |p, v| p.sky_actor_shadow = v },
            Param { label: t("保留立绘上画的明暗"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_actor_keep, set: |p, v| p.sky_actor_keep = v },
            Param { label: t("眼睛里映出的天光"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_actor_eyes, set: |p, v| p.sky_actor_eyes = v },
            Param { label: t("光束"), range: (0.0, 2.0), step: 0.01, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_rays, set: |p, v| p.sky_rays = v },
            Param { label: t("投影"), range: (0.0, 2.0), step: 0.01, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_shadow, set: |p, v| p.sky_shadow = v },
            Param { label: t("页面受光"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_page, set: |p, v| p.sky_page = v },
            Param { label: t("流动速度（0 为静止）"), range: (0.0, 8.0), step: 0.05, digits: 2, unit: "", shown: sky_on, get: |p| p.sky_speed, set: |p, v| p.sky_speed = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.sky_vn, p.sky_chat) = (d.sky_vn, d.sky_chat);
            (p.sky_actor, p.sky_actor_shadow, p.sky_actor_keep, p.sky_actor_eyes) = (d.sky_actor, d.sky_actor_shadow, d.sky_actor_keep, d.sky_actor_eyes);
            (p.sky_rays, p.sky_shadow, p.sky_page, p.sky_speed) = (d.sky_rays, d.sky_shadow, d.sky_page, d.sky_speed);
        },
    },
    Section {
        title: t("选中背景"),
        icon: Icon::Spark,
        note: Some(t("选中背景是当前选中项底下的灰条，开关在“界面显示”里，颜色在下面")),
        fold: false,
        switches: &[Switch { label: t("选中背景用玻璃"), hint: t("选中背景换成玻璃，材质跟着对话管理的亮条。关掉则是实色"), get: |p| p.selected_bg_glass, set: |p, v| p.selected_bg_glass = v }],
        params: &[Param { label: t("透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.gray_bar, get: |p| p.selected_bg_alpha, set: |p, v| p.selected_bg_alpha = v }],
        reset: |p| {
            let d = PageSettings::default();
            (p.selected_bg_alpha, p.selected_bg_glass) = (d.selected_bg_alpha, d.selected_bg_glass);
        },
    },
    Section {
        title: t("背景光影"),
        icon: Icon::Image,
        note: Some(t("按背景图里东西的远近（在本机估出深度）给它打一盏灯：朝着光的面亮起来，背光的面暗下去，近处的东西在旁边投下柔和的影子。天空、远景原样。第一次要自己导入深度模型（应用不下载），每张图估一次深度（一两秒）后存起来")),
        fold: false,
        switches: &[Switch { label: t("背景光影"), hint: t("给页面的背景图打光、投影"), get: |p| p.relight, set: |p, v| p.relight = v }],
        params: &[
            Param { label: t("光的方向（0 右、90 上、180 左）"), range: (0.0, 360.0), step: 1.0, digits: 0, unit: "°", shown: |p| p.relight, get: |p| p.relight_azimuth, set: |p, v| p.relight_azimuth = v },
            Param { label: t("光的高度（越低影子越长）"), range: (5.0, 90.0), step: 1.0, digits: 0, unit: "°", shown: |p| p.relight, get: |p| p.relight_elevation, set: |p, v| p.relight_elevation = v },
            Param { label: t("冷暖（负值偏冷）"), range: (-1.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.relight, get: |p| p.relight_warmth, set: |p, v| p.relight_warmth = v },
            Param { label: t("明暗强度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.relight, get: |p| p.relight_strength, set: |p, v| p.relight_strength = v },
            Param { label: t("投影"), range: (0.0, 2.0), step: 0.01, digits: 2, unit: "", shown: |p| p.relight, get: |p| p.relight_shadow, set: |p, v| p.relight_shadow = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.relight_azimuth, p.relight_elevation, p.relight_warmth, p.relight_strength, p.relight_shadow) = (d.relight_azimuth, d.relight_elevation, d.relight_warmth, d.relight_strength, d.relight_shadow);
        },
    },    Section {
        title: t("选取消息"),
        icon: Icon::Chat,
        note: Some(t("消息工具栏里的“选取”：卡片里的正文逐字出现，参数与上面的对话加载同一套、单独调。卡片里的滚动也与消息列表同一套：滚轮平滑滑动，触控板跟手带惯性，滚过头有橡皮筋回弹")),
        fold: false,
        switches: &[Switch { label: t("选取加载动画"), hint: t("关掉后选取卡片里的字直接显示"), get: |p| p.pick.on, set: |p, v| p.pick.on = v }],
        params: motion_params!(pick),
        reset: |p| p.pick = PageSettings::default().pick,
    },
    Section {
        title: t("帧率"),
        icon: Icon::Sliders,
        note: Some(t("默认跟着显示器的刷新率（垂直同步）。限制帧率时按填的数字封顶，可以高于显示器的刷新率；解锁帧率则完全不限制")),
        fold: false,
        switches: &[
            Switch { label: t("限制帧率"), hint: t("按下面填的帧率封顶，不再跟着垂直同步"), get: |p| p.fps_cap_on, set: |p, v| p.fps_cap_on = v },
            Switch { label: t("解锁帧率"), hint: t("完全不限制帧率：画完一帧马上画下一帧，比显示器的刷新率还高"), get: |p| p.fps_unlock, set: |p, v| p.fps_unlock = v },
        ],
        params: &[],
        reset: |p| {
            let d = PageSettings::default();
            (p.fps_cap_on, p.fps_cap, p.fps_unlock) = (d.fps_cap_on, d.fps_cap, d.fps_unlock);
        },
    },
    Section {
        title: t("附件卡片"),
        icon: Icon::File,
        note: Some(t("输入框上方要发的文件、消息里带着的文件。材质（实色、毛玻璃、液态）和玻璃的参数在玻璃设置的“附件卡片”里；换成玻璃时下面的颜色与透明度给玻璃着色")),
        fold: false,
        switches: &[],
        params: &[Param { label: t("背景透明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |_| true, get: |p| p.attach_alpha, set: |p, v| p.attach_alpha = v }],
        reset: |p| p.attach_alpha = PageSettings::default().attach_alpha,
    },
    Section {
        title: t("选中强调色"),
        icon: Icon::Drop,
        note: Some(t("管理角色、选取文字和 AI 工作台里选中的项：底下铺一层强调色，文字也可以跟着变成强调色。强调色在“颜色”里调")),
        fold: false,
        switches: &[
            Switch { label: t("选中项强调色"), hint: t("选中的项底下铺一层强调色"), get: |p| p.pick_accent, set: |p, v| p.pick_accent = v },
            Switch { label: t("选中项文字变色"), hint: t("选中的项的文字和图标变成强调色"), get: |p| p.pick_accent_ink, set: |p, v| p.pick_accent_ink = v },
        ],
        params: &[Param { label: t("强调色浓度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", shown: |p| p.pick_accent, get: |p| p.pick_accent_alpha, set: |p, v| p.pick_accent_alpha = v }],
        reset: |p| {
            let d = PageSettings::default();
            (p.pick_accent, p.pick_accent_alpha, p.pick_accent_ink) = (d.pick_accent, d.pick_accent_alpha, d.pick_accent_ink);
        },
    },
    Section {
        title: t("大气光学"),
        icon: Icon::Spark,
        note: Some(t("卷云里冰晶折出的晕与弧、片晶的幻日、云上的虹彩、曙暮光线、夜光云与余晖。只在天空打开时有效，每一项单独开关。晕与弧是把光线一条条追过六棱柱冰晶算出来的：下面调冰晶的多少（1 倍为这一幕原本的量；这一幕原本没有的冰晶，调过 1 倍才加进来）、形状和晃动，改了在后台重算，不到一秒")),
        fold: true,
        switches: &[
            Switch { label: t("22° 晕"), hint: t("冰晶随机取向折出的一圈白晕，离太阳约 22°"), get: |p| p.optics_halo22, set: |p, v| p.optics_halo22 = v },
            Switch { label: t("46° 晕"), hint: t("离太阳约 46° 的一圈大晕，比 22° 晕淡、大"), get: |p| p.optics_halo46, set: |p, v| p.optics_halo46 = v },
            Switch { label: t("上下切弧与外接晕"), hint: t("柱状冰晶折出的弧：在晕的上下相切，太阳高过 29° 左右时还有外接晕"), get: |p| p.optics_arcs, set: |p, v| p.optics_arcs = v },
            Switch { label: t("帕里弧"), hint: t("晕顶上方一点的弧，通常在太阳或月亮高 20° 到 30° 时才看得见"), get: |p| p.optics_parry, set: |p, v| p.optics_parry = v },
            Switch { label: t("彩虹"), hint: t("阳光从身后照在雨幕上：主虹、外面淡一些的副虹、两道之间暗的天，主虹里侧还有几道附属虹"), get: |p| p.optics_rainbow, set: |p, v| p.optics_rainbow = v },
            Switch { label: t("地影与金星带"), hint: t("太阳刚落下时背着它看：地平线上灰蓝的地球影子，上面一条粉色的带子"), get: |p| p.optics_earth_shadow, set: |p, v| p.optics_earth_shadow = v },
            Switch { label: t("海市蜃楼"), hint: t("暖海面上的下蜃景：海平线附近倒过来的天，远处的岛浮起来、底下挂着倒影，落日和倒影连成 Ω 形"), get: |p| p.optics_mirage, set: |p, v| p.optics_mirage = v },
            Switch { label: t("光柱"), hint: t("太阳贴着地平线时，晃动的片晶把太阳反射成一道竖直的光"), get: |p| p.optics_pillar, set: |p, v| p.optics_pillar = v },
            Switch { label: t("华"), hint: t("薄云里的水滴围着太阳或月亮的彩环，紧挨光源发蓝白"), get: |p| p.optics_corona, set: |p, v| p.optics_corona = v },
            Switch { label: t("幻日"), hint: t("太阳两侧同高度的亮点，红边朝着太阳"), get: |p| p.optics_sundog, set: |p, v| p.optics_sundog = v },
            Switch { label: t("幻日环"), hint: t("太阳高度上绕天一圈的白环"), get: |p| p.optics_sundog_ring, set: |p, v| p.optics_sundog_ring = v },
            Switch { label: t("环天顶弧"), hint: t("绕天顶的彩弧，太阳低于 32° 时出现"), get: |p| p.optics_zenith_arc, set: |p, v| p.optics_zenith_arc = v },
            Switch { label: t("环地平弧"), hint: t("贴着地平线的彩弧，太阳高于 58° 时出现"), get: |p| p.optics_horizon_arc, set: |p, v| p.optics_horizon_arc = v },
            Switch { label: t("120° 幻日"), hint: t("幻日环上离太阳 120° 的两个白色亮点：片晶里在两个柱面上各反射一次"), get: |p| p.optics_sundog120, set: |p, v| p.optics_sundog120 = v },
            Switch { label: t("上下侧弧"), hint: t("柱状冰晶的底面进、柱面出折出的彩弧，在 46° 晕附近，常被当成 46° 晕"), get: |p| p.optics_lateral, set: |p, v| p.optics_lateral = v },
            Switch { label: t("云上虹彩"), hint: t("太阳附近又薄又匀的云里衍射出的淡粉、浅绿"), get: |p| p.optics_iridescence, set: |p, v| p.optics_iridescence = v },
            Switch { label: t("曙暮光线"), hint: t("地平线外的云挡住阳光，在天上投下的一道道影子；背着太阳那边收拢成反曙暮晖"), get: |p| p.optics_twilight_rays, set: |p, v| p.optics_twilight_rays = v },
            Switch { label: t("夜光云"), hint: t("夜里高空冰晶云在暗天里发出的蓝白光"), get: |p| p.optics_noctilucent, set: |p, v| p.optics_noctilucent = v },
            Switch { label: t("余晖"), hint: t("夜里太阳在地平线下时，朝它那一边低空的一层淡光"), get: |p| p.optics_afterglow, set: |p, v| p.optics_afterglow = v },
        ],
        params: &[
            Param { label: t("随机取向的冰晶（22° 晕、46° 晕）"), range: (0.0, 4.0), step: 0.05, digits: 2, unit: "×", shown: sky_on, get: |p| p.ice_random, set: |p, v| p.ice_random = v },
            Param { label: t("片晶（幻日、幻日环、环天顶弧、环地平弧）"), range: (0.0, 4.0), step: 0.05, digits: 2, unit: "×", shown: sky_on, get: |p| p.ice_plate, set: |p, v| p.ice_plate = v },
            Param { label: t("柱晶（切弧、外接晕、侧弧）"), range: (0.0, 4.0), step: 0.05, digits: 2, unit: "×", shown: sky_on, get: |p| p.ice_column, set: |p, v| p.ice_column = v },
            Param { label: t("帕里取向的柱晶（帕里弧）"), range: (0.0, 4.0), step: 0.05, digits: 2, unit: "×", shown: sky_on, get: |p| p.ice_parry, set: |p, v| p.ice_parry = v },
            Param { label: t("晃动的大片晶（光柱）"), range: (0.0, 4.0), step: 0.05, digits: 2, unit: "×", shown: sky_on, get: |p| p.ice_pillar, set: |p, v| p.ice_pillar = v },
            Param { label: t("片晶厚度（高 ÷ 宽，太薄时太阳一高幻日就没了）"), range: (0.05, 1.5), step: 0.05, digits: 2, unit: "", shown: sky_on, get: |p| p.ice_plate_ratio, set: |p, v| p.ice_plate_ratio = v },
            Param { label: t("片晶晃动（越大幻日越宽、越淡）"), range: (0.0, 5.0), step: 0.1, digits: 1, unit: "°", shown: sky_on, get: |p| p.ice_plate_tilt, set: |p, v| p.ice_plate_tilt = v },
            Param { label: t("柱晶长度（高 ÷ 宽）"), range: (1.0, 5.0), step: 0.1, digits: 1, unit: "", shown: sky_on, get: |p| p.ice_column_ratio, set: |p, v| p.ice_column_ratio = v },
            Param { label: t("柱晶晃动（越大切弧越宽、越淡）"), range: (0.0, 5.0), step: 0.1, digits: 1, unit: "°", shown: sky_on, get: |p| p.ice_column_tilt, set: |p, v| p.ice_column_tilt = v },
            Param { label: t("帕里取向绕轴偏转"), range: (0.0, 10.0), step: 0.1, digits: 1, unit: "°", shown: sky_on, get: |p| p.ice_parry_spin, set: |p, v| p.ice_parry_spin = v },
            Param { label: t("光柱片晶晃动（越大光柱越长）"), range: (0.5, 10.0), step: 0.1, digits: 1, unit: "°", shown: sky_on, get: |p| p.ice_pillar_tilt, set: |p, v| p.ice_pillar_tilt = v },
        ],
        reset: |p| {
            let d = PageSettings::default();
            (p.optics_sundog120, p.optics_lateral) = (d.optics_sundog120, d.optics_lateral);
            (p.ice_random, p.ice_plate, p.ice_column, p.ice_parry, p.ice_pillar) = (d.ice_random, d.ice_plate, d.ice_column, d.ice_parry, d.ice_pillar);
            (p.ice_plate_ratio, p.ice_plate_tilt, p.ice_column_ratio, p.ice_column_tilt, p.ice_parry_spin, p.ice_pillar_tilt) =
                (d.ice_plate_ratio, d.ice_plate_tilt, d.ice_column_ratio, d.ice_column_tilt, d.ice_parry_spin, d.ice_pillar_tilt);
            (p.optics_halo22, p.optics_halo46, p.optics_arcs, p.optics_sundog, p.optics_sundog_ring) = (d.optics_halo22, d.optics_halo46, d.optics_arcs, d.optics_sundog, d.optics_sundog_ring);
            (p.optics_parry, p.optics_corona, p.optics_pillar, p.optics_rainbow, p.optics_earth_shadow, p.optics_mirage) = (d.optics_parry, d.optics_corona, d.optics_pillar, d.optics_rainbow, d.optics_earth_shadow, d.optics_mirage);
            (p.optics_zenith_arc, p.optics_horizon_arc, p.optics_iridescence, p.optics_twilight_rays, p.optics_noctilucent, p.optics_afterglow) =
                (d.optics_zenith_arc, d.optics_horizon_arc, d.optics_iridescence, d.optics_twilight_rays, d.optics_noctilucent, d.optics_afterglow);
        },
    },
    Section {
        title: t("运动模糊与残影"),
        icon: Icon::Wave,
        note: Some(t("强度调到 0 可单独关闭。两项合计超过 100% 时按比例分配。半强度速度越低，慢速滑动时效果越明显。")),
        fold: false,
        switches: &[
            Switch { label: t("动作模糊（含残影）"), hint: t("抽屉滑动和列表滚动时，沿运动轨迹留下逐渐消散的残影"), get: |p| p.motion_blur, set: |p, v| p.motion_blur = v },
        ],
        params: &[
            Param { label: t("模糊强度"), range: (0.0, 100.0), step: 1.0, digits: 0, unit: "%", shown: |p| p.motion_blur, get: |p| p.motion_blur_params.blur as f32, set: |p, v| p.motion_blur_params.blur = f64::from(v) },
            Param { label: t("曝光时间"), range: (4.0, 40.0), step: 1.0, digits: 0, unit: " ms", shown: |p| p.motion_blur, get: |p| p.motion_blur_params.exposure_ms as f32, set: |p, v| p.motion_blur_params.exposure_ms = f64::from(v) },
            Param { label: t("残影强度"), range: (0.0, 100.0), step: 1.0, digits: 0, unit: "%", shown: |p| p.motion_blur, get: |p| p.motion_blur_params.trail as f32, set: |p, v| p.motion_blur_params.trail = f64::from(v) },
            Param { label: t("残影时长"), range: (24.0, 160.0), step: 2.0, digits: 0, unit: " ms", shown: |p| p.motion_blur, get: |p| p.motion_blur_params.trail_ms as f32, set: |p, v| p.motion_blur_params.trail_ms = f64::from(v) },
            Param { label: t("半强度速度"), range: (50.0, 800.0), step: 10.0, digits: 0, unit: " px/s", shown: |p| p.motion_blur, get: |p| p.motion_blur_params.half_speed as f32, set: |p, v| p.motion_blur_params.half_speed = f64::from(v) },
        ],
        reset: |p| {
            p.motion_blur = false;
            p.motion_blur_params = Default::default();
        },
    },
];

const MOTION_SECTION: usize = 26;

/// “帧率”“附件卡片”“选中强调色”在 SECTIONS 里的位置
const FPS_SECTION: usize = 22;
const ATTACH_SECTION: usize = 23;
const PICK_ACCENT_SECTION: usize = 24;
/// “大气光学”在 SECTIONS 里的位置：显示在“天空”的后面
const OPTICS_SECTION: usize = 25;
/// 附件卡片的颜色在 COLORS 里的位置：放在“附件卡片”里
const ATTACH_COLOR: usize = 19;

/// 天空选项之间的间距；名字两侧至少要留出的空白，留不出就换成每行四格（见 render_sky_chips）
const SKY_CHIP_GAP: f32 = 6.0;
const SKY_CHIP_INSET: f32 = 6.0;

fn sky_on(p: &PageSettings) -> bool {
    p.sky != SkyScene::Off
}

/// 页面自定义里的颜色，顺序同 PageColors::get
const COLORS: [(&str, &str); PageColors::COUNT] = [
    (t("页面背景"), t("对话页的底色")),
    (t("抽屉与面板背景"), t("设置、对话管理和输入框的底色")),
    (t("字体颜色"), t("消息和设置里的文字，可以调透明度")),
    (t("图标与标题"), t("按钮图标、卡片标题")),
    (t("说明文字"), t("提示、时间这些次要文字")),
    (t("强调色"), t("变蓝的文字和图标、亮条、滑块、选区")),
    (t("灰条与悬停"), t("灰条和悬停的底色，思考过程胶囊、代码块的浅灰底")),
    (t("线条"), t("描边、分隔线和滑块的轨道")),
    (t("辉光颜色"), t("输入框的辉光，没改过时跟着强调色")),
    (t("打字光标颜色"), t("文字光标，没改过时跟着强调色")),
    (t("头像边框颜色"), t("头像外缘的边框，没改过时跟着强调色")),
    (t("亮条颜色"), t("光标所在项的亮条，没改过时是面板色与强调色的混合")),
    (t("图片盖色"), t("背景图上盖的一层颜色，防止文字融进图里，没改过时跟着面板色")),
    (t("选中文字颜色"), t("选中文字和阅读动画变成的颜色，可以调透明度，没改过时是默认的蓝")),
    (t("新建对话颜色"), t("对话管理里“新建对话”的底色，没改过时是面板与强调色的混合")),
    (t("工具栏颜色"), t("消息下方工具栏的底色，透明度在下面的“工具栏”里调；工具栏换成玻璃时给玻璃着色")),
    (t("工具栏亮条颜色"), t("工具栏里光标所在按钮底下的小圆形亮条，没改过时是悬停底色与强调色的混合")),
    (t("选中背景颜色"), t("当前选中项底下的灰条（选中背景），透明度与玻璃在“选中背景”里调，没改过时是灰条的颜色")),
    (t("复制变色颜色"), t("复制之后文字逐字变成的颜色，可以调透明度，没改过时跟着强调色（蓝）")),
    (t("附件卡片颜色"), t("附件卡片的底色，透明度在“附件卡片”里调，没改过时是面板色里掺一点强调色")),
];

/// 颜色只调色相、饱和度、明度：页面的底色半透明时透出的是窗口背后，没有意义
const COLOR_CHANNELS: [Channel; 3] = [Channel::Hue, Channel::Sat, Channel::Light];
/// 字体颜色多一个不透明度：文字变淡，透出底下的画面
const TEXT_CHANNELS: [Channel; 4] = [Channel::Hue, Channel::Sat, Channel::Light, Channel::Alpha];
/// 选中文字颜色在 COLORS 里的位置：和亮条颜色一样多一个透明度
const SELECTED_COLOR: usize = 13;
const COPIED_COLOR: usize = 18;
/// 字体颜色在 COLORS 里的位置
const TEXT_COLOR: usize = 2;
/// 打字光标的颜色在 COLORS 里的位置：它放在“辉光与光标”里，不在“颜色”卡片里
const CARET_COLOR: usize = 9;
/// “新建对话”的颜色在 COLORS 里的位置：放在“对话管理”里
const NEW_CHAT_COLOR: usize = 14;
/// 工具栏底色、工具栏小亮条的颜色在 COLORS 里的位置：放在“工具栏”里
const TOOLBAR_COLOR: usize = 15;
const TOOLBAR_BAR_COLOR: usize = 16;
/// 选中背景（灰条）的颜色在 COLORS 里的位置：放在“选中背景”里
const SELECTED_BG_COLOR: usize = 17;
/// “选中背景”在 SECTIONS 里的位置：紧跟在“亮条”的后面
const SELECTED_SECTION: usize = 19;
/// 辉光颜色在 COLORS 里的位置：统一强调色开着时收起
const GLOW_COLOR: usize = 8;
/// 工具栏所在卡片的编号（见 SECTIONS）
const TOOLBAR_SECTION: usize = 15;
/// 统一强调色所在的卡片：放在颜色卡片的上面
const UNIFIED_SECTION: usize = 16;
/// 头像边框的颜色在 COLORS 里的位置：放在“头像边框”里
const AVATAR_COLOR: usize = 10;
/// 亮条的颜色在 COLORS 里的位置：放在“亮条”里
const BAR_COLOR: usize = 11;
/// 图片盖色在 COLORS 里的位置：放在“图片”里
const IMAGE_COLOR: usize = 12;
/// “亮条”在 SECTIONS 里的位置
const BAR_SECTION: usize = 1;
/// “辉光与光标”在 SECTIONS 里的位置
const CARET_SECTION: usize = 2;
/// “图片”在 SECTIONS 里的位置
const IMAGE_SECTION: usize = 4;
/// “头像边框”在 SECTIONS 里的位置：它紧跟在头像与名字的后面
const AVATAR_SECTION: usize = 12;
/// “对话管理”那张卡片
const HISTORY_SECTION: usize = 13;
/// “设置选项加载”那张卡片，放在“动画”里
const OPTION_ENTRY_SECTION: usize = 17;
/// “天空”在 SECTIONS 里的位置
const SKY_SECTION: usize = 18;
/// “背景光影”在 SECTIONS 里的位置：显示在天空的后面
const RELIGHT_SECTION: usize = 20;
/// “选取消息”在 SECTIONS 里的位置：显示在“对话加载”的后面
const PICK_SECTION: usize = 21;

/// 自己收起滑块的那几种颜色放在别的卡片里，不在“颜色”卡片里
const ELSEWHERE: [usize; 9] = [CARET_COLOR, AVATAR_COLOR, BAR_COLOR, IMAGE_COLOR, NEW_CHAT_COLOR, TOOLBAR_COLOR, TOOLBAR_BAR_COLOR, SELECTED_BG_COLOR, ATTACH_COLOR];
/// “颜色”卡片里跟着统一强调色收起的
const FOLLOWING: [usize; 3] = [GLOW_COLOR, SELECTED_COLOR, COPIED_COLOR];

/// 页面上的一张卡片
enum Card {
    Section(usize),
    Colors,
    Boxes,
    Profile,
    Vn,
}

/// 页面自上而下：各组的小标题与卡片
static PAGES: [(&str, &[Card]); 5] = [
    (
        t("界面"),
        &[
            Card::Section(0),
            Card::Section(UNIFIED_SECTION),
            Card::Colors,
            Card::Section(3),
            Card::Section(BAR_SECTION),
            Card::Section(SELECTED_SECTION),
            Card::Section(PICK_ACCENT_SECTION),
            Card::Section(TOOLBAR_SECTION),
            Card::Section(ATTACH_SECTION),
            Card::Section(CARET_SECTION),
            Card::Section(11),
            Card::Section(FPS_SECTION),
        ],
    ),
    (t("对话"), &[Card::Boxes, Card::Profile, Card::Section(AVATAR_SECTION), Card::Section(HISTORY_SECTION)]),
    (
        t("动画"),
        &[
            Card::Section(MOTION_SECTION),
            Card::Section(6),
            Card::Section(7),
            Card::Section(9),
            Card::Section(PICK_SECTION),
            Card::Section(8),
            Card::Section(10),
            Card::Section(OPTION_ENTRY_SECTION),
        ],
    ),
    (
        t("背景与模糊"),
        &[Card::Section(SKY_SECTION), Card::Section(OPTICS_SECTION), Card::Section(RELIGHT_SECTION), Card::Section(IMAGE_SECTION), Card::Section(5), Card::Section(14)],
    ),
    (t("视觉小说"), &[Card::Vn]),
];

pub(crate) struct PageUi {
    open: bool,
    /// 点进来的是回收站（见 trash_settings.rs），不是页面自定义
    pub(super) trash: bool,
    /// 写在界面里（收起途中也算）：里面的行多，平时不写
    shown: bool,
    /// 收起的滑走要放到这一刻，之后才从界面里拿掉（由设置抽屉的每帧一步查，见 settings_panel.rs 的 step）
    closing: Option<Instant>,
    pub(in crate::view) scroll: PanelScroll,
    /// 展开着滑块的颜色
    color_open: Option<usize>,
    /// 收着的卡片里展开了的（SECTIONS 里的序号）：每张卡片各记各的，展开一张不带着别的一起开
    fold_open: Vec<usize>,
    /// 正在拖的滑块：(卡片, 第几个)
    drag: Option<(usize, usize)>,
}

impl PageUi {
    pub(crate) fn new() -> Self {
        Self { open: false, trash: false, shown: false, closing: None, scroll: PanelScroll::new(), color_open: None, fold_open: Vec::new(), drag: None }
    }

    fn toggle_fold(&mut self, s: usize) {
        match self.fold_open.iter().position(|&x| x == s) {
            Some(i) => {
                self.fold_open.swap_remove(i);
            }
            None => self.fold_open.push(s),
        }
    }

    pub(super) fn shown(&self) -> bool {
        self.shown
    }

    /// 还在等滑走放完
    pub(super) fn closing(&self) -> bool {
        self.closing.is_some()
    }

    /// 滑走放完了：从界面里拿掉。返回是不是刚拿掉
    pub(super) fn close_due(&mut self) -> bool {
        if self.closing.is_some_and(|at| silky_flat::now() >= at) {
            self.closing = None;
            self.shown = false;
            return true;
        }
        false
    }
}

impl SettingsPanel {
    pub(crate) fn page_open(&self) -> bool {
        self.page_ui.open
    }

    /// 滑走：收完了才从界面里拿掉
    pub(crate) fn close_page(&mut self) {
        self.page_ui.open = false;
        self.page_ui.closing = Some(silky_flat::now() + Duration::from_secs_f32(PANEL_DUR + 0.1));
    }

    /// 抽屉重新打开：回到关上之前最后看的那一页。页面自定义开着就还开着、停在原来的滚动位置；没开着就是设置本身
    pub(in crate::view) fn page_on_open(&mut self, fx: &mut Fx<World>) {
        self.page_ui.shown = self.page_ui.open;
        self.page_ui.closing = None;
        if self.page_ui.shown && !self.page_ui.trash {
            fx.later(|w, fx| Self::sync_vn_fields(w, true, fx));
        }
    }

    /// 从设置里的入口打开
    pub(in crate::view) fn open_page(&mut self, fx: &mut Fx<World>) {
        self.page_ui.trash = false;
        self.page_ui.open = true;
        self.page_ui.shown = true;
        self.page_ui.closing = None;
        self.page_ui.scroll.jump_top();
        fx.later(|w, fx| Self::sync_vn_fields(w, true, fx));
    }

    /// 从设置里的入口打开回收站：与页面自定义同一种滑进来的整页
    pub(in crate::view) fn open_trash(&mut self) {
        self.page_ui.trash = true;
        self.page_ui.open = true;
        self.page_ui.shown = true;
        self.page_ui.closing = None;
        self.page_ui.scroll.jump_top();
        self.trash_ui = Default::default();
    }

    fn update_page(store: &mut Store, f: impl FnOnce(&mut PageSettings)) {
        store.update_section(|st| &mut st.page, f);
    }

    fn drag_param(&mut self, section: usize, i: usize, d: Drag, store: &mut Store, fx: &Fx<World>) {
        self.page_ui.drag = (d.phase != DragPhase::End).then_some((section, i));
        World::drag_appearance(store, fx, d.phase, |st| &mut st.page, |p| {
            let param = &SECTIONS[section].params[i];
            let (lo, hi) = param.range;
            let v = (((lo + (hi - lo) * d.at.x.clamp(0.0, 1.0)) / param.step).round() * param.step).clamp(lo, hi);
            (param.set)(p, v);
        });
    }

    fn reset_section(&mut self, s: usize, store: &mut Store) {
        Self::update_page(store, SECTIONS[s].reset);
        if s == FPS_SECTION {
            let n = store.settings.page.fps_cap.to_string();
            self.fps_field.put(&n);
        }
    }
}

// —— 界面 ——

/// 按界面、对话、动画、背景与模糊、视觉小说分组
pub(super) fn page(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    ui.node(&PAGE, 0, |ui| {
        ui.node(&BACK, 0, |ui| {
            ui.on_press(|w, _| w.settings.close_page());
            if icon_shown(Icon::ChevronLeft) {
                ui.icon(&BACK_ICON, Icon::ChevronLeft as u32, HEAD);
            }
            ui.text(&PLAIN, &BACK_TEXT, tr("页面自定义"));
        });
        let mut key = 0;
        for (title, cards) in &PAGES {
            ui.text_key(&GROUP, &GROUP_TITLE, tr(title), key);
            for card in *cards {
                key += 1;
                match card {
                    Card::Section(s) => section(w, *s, ui, kit, key),
                    Card::Colors => colors(w, ui, kit, key),
                    Card::Boxes => box_card(w, ui, kit, key),
                    Card::Profile => profile_card(w, ui, kit, key),
                    Card::Vn => vn_card(w, ui, kit, key),
                }
            }
        }
    });
}

fn section(w: &World, s: usize, ui: &mut Ui<World>, kit: &Kit, key: u64) {
    let p = &w.settings;
    let look = &w.store.settings.page;
    let sec = &SECTIONS[s];
    let mut reset = *look;
    (sec.reset)(&mut reset);
    let reset_key = format!("page-reset-{s}");
    let open = !sec.fold || p.page_ui.fold_open.contains(&s);
    kit.page_card(ui, key, &PAGE_CARD_14, |ui| {
        if !sec.switches.is_empty() {
            kit.row_bar(ui, false);
        }
        ui.node(&HEAD_ROW, 0, |ui| {
            ui.node(if sec.fold { &FOLDS } else { &PLAIN }, 0, |ui| {
                if sec.fold {
                    ui.on_press(move |w, _| w.settings.page_ui.toggle_fold(s));
                }
                kit.section(ui, sec.icon, tr(sec.title));
                if sec.fold {
                    kit.chevron(ui, open);
                }
            });
            let (label, act) = p.resets.act(&reset_key);
            kit.pop_pill(ui, 1, reset != *look || p.resets.shown(&reset_key), label, act, move |w, fx| {
                super::reset_act::reset(w, super::reset_act::settings_home, format!("page-reset-{s}"), fx, move |w, _| w.settings.reset_section(s, &mut w.store))
            });
        });
        if let Some(note) = sec.note {
            ui.text(&PLAIN, &GUIDE, tr(note));
        }
        if s == SKY_SECTION {
            ui.node(&SKY, 0, |ui| sky_chips(p, look.sky, ui, kit));
        }
        let switches = |ui: &mut Ui<World>| {
            for (j, sw) in sec.switches.iter().enumerate() {
                kit.switch_row(ui, j as u64, tr(sw.label), tr(sw.hint), (sw.get)(look), move |w, _| {
                    let sw = &SECTIONS[s].switches[j];
                    SettingsPanel::update_page(&mut w.store, |p| (sw.set)(p, !(sw.get)(p)));
                });
            }
        };
        if sec.fold {
            // 箭头转过去，开关一行行跟着折叠展开、收起
            ui.fold(&FOLD_14, 0, open, |ui| ui.node(&FOLDED_14, 0, switches));
        } else {
            switches(ui);
        }
        // 进展的那行在开关底下随开关展开、收起：写在开关上面、一下子出现的话，刚点的开关被顶开
        if s == RELIGHT_SECTION {
            let status = relight_status(w);
            ui.fold(&FOLD_14, 0x100, look.relight && status.is_some(), |ui| {
                ui.node(&FOLDED_14, 0, |ui| {
                    if let Some(status) = status {
                        relight_row(&status, ui, kit);
                    }
                });
            });
        }
        // 滑块随开关原地展开、收起：不一定紧挨着开关，后面的行被连续地推开
        for (i, param) in sec.params.iter().enumerate() {
            ui.fold(&FOLD_14, 1 + i as u64, (param.shown)(look), |ui| ui.node(&FOLDED_14, 0, |ui| slider(p, s, i, look, ui, kit)));
        }
        if s == FPS_SECTION {
            fps(p, look, ui, kit);
        }
        // 统一强调色开着时，跟着强调色的颜色收起
        let follow: &[usize] = match s {
            BAR_SECTION => &[BAR_COLOR],
            CARET_SECTION => &[CARET_COLOR],
            IMAGE_SECTION => &[IMAGE_COLOR],
            AVATAR_SECTION => &[AVATAR_COLOR],
            HISTORY_SECTION => &[NEW_CHAT_COLOR],
            TOOLBAR_SECTION => &[TOOLBAR_COLOR, TOOLBAR_BAR_COLOR],
            SELECTED_SECTION => &[SELECTED_BG_COLOR],
            ATTACH_SECTION => &[ATTACH_COLOR],
            _ => &[],
        };
        for &i in follow {
            accent_color(p, i, look, ui, kit);
        }
    });
}

fn slider(p: &SettingsPanel, s: usize, i: usize, look: &PageSettings, ui: &mut Ui<World>, kit: &Kit) {
    let param = &SECTIONS[s].params[i];
    let v = (param.get)(look);
    let at = ((v - param.range.0) / (param.range.1 - param.range.0)).clamp(0.0, 1.0);
    let value = format!("{v:.*}{}", param.digits, param.unit);
    let slide = Slide {
        id: 0x2_0000 | (s as u64) << 8 | i as u64,
        label: tr(param.label), value: &value, at, held: p.page_ui.drag == Some((s, i)), glass: kit.control_glass() };
    kit.slider(ui, 0, &slide, |ui| kit.groove(ui, at), move |w, fx, d| w.settings.drag_param(s, i, d, &mut w.store, fx));
}

/// 帧率：限制开着（没解锁）时填一个数字，旁边一句提示；解锁时只留提示
fn fps(p: &SettingsPanel, look: &PageSettings, ui: &mut Ui<World>, kit: &Kit) {
    let open = look.fps_cap_on && !look.fps_unlock;
    ui.fold(&FOLD_14, 0, open || look.fps_unlock, |ui| {
        ui.node(&FOLDED_14, 0, |ui| {
            ui.node(&FPS_ROW, 0, |ui| {
                if open {
                    ui.node(&FPS_FIELD, 0, |ui| {
                        ui.node(&FPS_BOX, 0, |ui| {
                            kit.field(ui, 0, &p.fps_field, "144", |w: &mut World| Some(&mut w.settings.fps_field), |ui| {
                                ui.on_change(|w, _| w.settings.fps_changed(&mut w.store));
                                ui.on_submit(|w, _| w.settings.fps_done(&w.store));
                                ui.on_blur(|w, _| w.settings.fps_done(&w.store));
                            });
                        });
                        ui.text(&PLAIN, &FPS_UNIT, "FPS");
                    });
                }
                ui.node(&FILL, 1, |ui| {
                    ui.text(&PLAIN, &HINT, tr("不推荐把帧率调得比显示器的刷新率还高：多出来的帧显示器显示不出来，只会多占显卡、更耗电发热"));
                });
            });
        });
    });
}

/// 背景光影的进展：缺深度模型时提示用户自己导入（不下载），估深度失败时可以重试。都好了时没有这一行（None）
fn relight_status(w: &World) -> Option<super::bg_light::LightStatus> {
    let paths = &w.store.settings.backgrounds;
    let all: Vec<&str> = BgPage::ALL.iter().map(|&p| paths.path(p)).collect();
    // 视频背景不打光（见 root 的 light_look）：只看图片
    let is_video = |p: &&str| crate::media::video::is_video(std::path::Path::new(p));
    let images: Vec<&str> = all.iter().copied().filter(|p| !is_video(p)).collect();
    if images.iter().all(|p| p.is_empty()) && all.iter().any(is_video) {
        Some(super::bg_light::LightStatus { text: tr("视频背景不打光影：光影只照在背景图片上").into(), error: false, import: false, busy: false })
    } else {
        w.bg_light.status(&images)
    }
}

fn relight_row(status: &super::bg_light::LightStatus, ui: &mut Ui<World>, kit: &Kit) {
    ui.node(&ROW, 1, |ui| {
        ui.node(&FILL, 0, |ui| ui.text(&PLAIN, if status.error { &WARN } else { &GUIDE }, &status.text));
        if status.import {
            let label = if status.busy { tr("导入中…") } else { tr("导入模型") };
            kit.pill(ui, label, if status.busy { Act::Busy } else { Act::Idle }, |w, fx| w.bg_light.pick_model(fx));
        } else if status.error {
            kit.pill(ui, tr("重试"), Act::Idle, |w, _| w.bg_light.retry());
        }
    });
}

/// 选哪一幕天空。各格平分一行；最长的名字（英文的 Starry night）在平分的格子里放不下时改成每行四格
fn sky_chips(p: &SettingsPanel, picked: SkyScene, ui: &mut Ui<World>, kit: &Kit) {
    let scenes = [
        (trc("开关", "关闭"), SkyScene::Off),
        (tr("晴天"), SkyScene::Clear),
        (tr("阴雨"), SkyScene::Rain),
        (tr("日落"), SkyScene::Sunset),
        (tr("星空"), SkyScene::Stars),
        (tr("极光"), SkyScene::Aurora),
        (tr("森林"), SkyScene::Forest),
        (tr("雨后"), SkyScene::AfterRain),
        (tr("黄昏"), SkyScene::Dusk),
    ];
    let ts = &p.ts;
    let font = typeface(Str::from(ts.ui_family()));
    let widest = scenes
        .iter()
        .map(|&(label, _)| {
            let run = RunStyle::new(label.len(), font.clone(), Hsl::default());
            f32::from(ts.width_of(label, Px(12.0), run))
        })
        .fold(0.0, f32::max);
    let id = ui.id();
    let row_w = ui.size_of(id)[0];
    // 一行放不下时每行八格，再放不下四格
    let fits = |n: usize| row_w <= 0.0 || (row_w - SKY_CHIP_GAP * (n as f32 - 1.0)) / n as f32 >= widest + 2.0 * SKY_CHIP_INSET;
    let per_row = [scenes.len(), 8, 4].into_iter().find(|&n| fits(n)).unwrap_or(4);
    kit.wide_marks(ui, scenes.iter().position(|(_, s)| *s == picked));
    for (r, chunk) in scenes.chunks(per_row).enumerate() {
        ui.node(&SKY_ROW, r as u64, |ui| {
            for (i, &(label, scene)) in chunk.iter().enumerate() {
                kit.wide_chip(ui, i as u64, label, picked == scene, move |w, _| {
                    SettingsPanel::update_page(&mut w.store, |p| p.sky = scene)
                });
            }
            // 最后一行不满时补上空格子，各行的格子一样宽
            for i in chunk.len()..per_row {
                ui.leaf(&SKY_BLANK, i as u64);
            }
        });
    }
}

fn colors(w: &World, ui: &mut Ui<World>, kit: &Kit, key: u64) {
    let p = &w.settings;
    let look = &w.store.settings.page;
    kit.page_card(ui, key, &PAGE_CARD_14, |ui| {
        kit.row_bar(ui, true);
        kit.section(ui, Icon::Drop, tr("颜色"));
        ui.text(&PLAIN, &GUIDE, if dark() {
            tr("浅色、深色外观各有一套颜色，这里调的是深色的。页面、面板和字体的颜色，点一项展开滑块。对话框的颜色在下面的“对话框”里")
        } else {
            tr("浅色、深色外观各有一套颜色，这里调的是浅色的。页面、面板和字体的颜色，点一项展开滑块。对话框的颜色在下面的“对话框”里")
        });
        for i in (0..PageColors::COUNT).filter(|i| !ELSEWHERE.contains(i)) {
            if FOLLOWING.contains(&i) {
                accent_color(p, i, look, ui, kit);
            } else {
                color(p, i, look, ui, kit);
            }
        }
    });
}

/// 统一强调色开着时收起的一种颜色：开关一拨原地展开、收起
fn accent_color(p: &SettingsPanel, i: usize, look: &PageSettings, ui: &mut Ui<World>, kit: &Kit) {
    ui.fold(&FOLD_14, 100 + i as u64, !look.unified_accent, |ui| ui.node(&FOLDED_14, 0, |ui| color(p, i, look, ui, kit)));
}

/// 一种颜色：一行名字和色块，点开是它的滑块
fn color(p: &SettingsPanel, i: usize, look: &PageSettings, ui: &mut Ui<World>, kit: &Kit) {
    let who = Who::Page(i);
    let style = look.palette(dark()).get(i);
    let open = p.page_ui.color_open == Some(i);
    ui.node(&STACK, i as u64, |ui| {
        ui.node(&COLOR_ROW, 0, |ui| {
            ui.cell_alt(ROW_RADIUS);
            ui.on_press(move |w, _| {
                let ui = &mut w.settings.page_ui;
                ui.color_open = if ui.color_open == Some(i) { None } else { Some(i) };
            });
            named(ui, tr(COLORS[i].0), tr(COLORS[i].1));
            let ink = ui.ink(style.color());
            let swatch = ui.styled(SWATCH.fill(ink));
            ui.leaf(swatch, 1);
        });
        // 点开：滑块折叠展开；换一种颜色时上一种的滑块同时收起
        ui.fold(&FOLD_8, 1, open, |ui| {
            ui.node(&FOLDED_8, 0, |ui| {
                let channels: &[Channel] = if [TEXT_COLOR, BAR_COLOR, SELECTED_COLOR, TOOLBAR_BAR_COLOR].contains(&i) { &TEXT_CHANNELS } else { &COLOR_CHANNELS };
                for &c in channels {
                    channel(p, who, c, &style, ui, kit);
                }
                let key = format!("page-color-reset-{i}");
                let (label, act) = p.resets.act(&key);
                kit.pop_pill_line(ui, 0, style != default_style(who) || p.resets.shown(&key), 8, label, act, move |w, fx| {
                    super::reset_act::reset(w, super::reset_act::settings_home, format!("page-color-reset-{i}"), fx, move |w, _| SettingsPanel::update_style(who, |s| *s = default_style(who), &mut w.store))
                });
            });
        });
    });
}

pub(super) static PAGE: Skin = col().pad(PANEL_PAD).gap(14.0);
static PRESSED_ROW: silky_flat::Paint = silky_flat::Paint { fill: PRESSED, ..silky_flat::Paint::NONE };
pub(super) static BACK: Skin = row().center().gap(4.0).h(32.0).pad_r(10.0).round(8.0).pointer().press(&PRESSED_ROW).reveal();
pub(super) static BACK_ICON: Skin = block().size(18.0, 18.0).fixed();
pub(super) static BACK_TEXT: Type = ty(15.0, TEXT).semibold();
static HEAD_ROW: Skin = row().center().between().h(26.0);
static FOLDS: Skin = row().center().gap(6.0).pointer();
static SKY: Skin = col().gap(SKY_CHIP_GAP);
static SKY_ROW: Skin = row().gap(SKY_CHIP_GAP);
static SKY_BLANK: Skin = block().grow();
static FPS_ROW: Skin = row().center().gap(12.0).pad_xy(10.0, 0.0);
static FPS_FIELD: Skin = row().fixed().center().gap(6.0);
static FPS_BOX: Skin = block().w(84.0);
static FPS_UNIT: Type = ty(12.0, TEXT);
static COLOR_ROW: Skin = row().center().between().gap(14.0).pad_xy(10.0, 5.0).pointer();
const SWATCH: Skin = block().fixed().size(22.0, 22.0).round(ROUND).border(1.0, EDGE);

#[test]
fn motion_blur_card_keeps_values_until_reset() {
    let card = &SECTIONS[MOTION_SECTION];
    let mut p = PageSettings::default();
    let switch = &card.switches[0];
    assert!(card.params.iter().all(|param| !(param.shown)(&p)));
    (switch.set)(&mut p, true);
    for (param, value) in card.params.iter().zip([0., 32., 75., 150., 280.]) {
        assert!((param.shown)(&p));
        (param.set)(&mut p, value);
    }
    (switch.set)(&mut p, false);
    (switch.set)(&mut p, true);
    assert_eq!(p.motion_blur_params, MotionBlur { blur: 0., exposure_ms: 32., trail: 75., trail_ms: 150., half_speed: 280. });
    (card.reset)(&mut p);
    assert_eq!(p, PageSettings::default());
}
