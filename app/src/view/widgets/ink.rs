//! 调色板：样式里的颜色都是这里的编号，换主题、改页面自定义只换这张表

use silky_flat::Ink;
use silky_flat::{hex_rgb, hsl, Hsl};

use super::field::{FOCUS_BORDER_TINT, FOCUS_GLOW_CORE, FOCUS_GLOW_HALO};
use crate::theme::{bright_fill, current_theme, look, pick_fill, pick_ink, selected_bg_fill, Theme};
use crate::util::{alpha_linear, mix};
use crate::view::widgets::slide_bar::row_weight;

macro_rules! inks {
    ($($(#[$m:meta])* $name:ident = |$t:ident| $e:expr;)*) => {
        /// 编号，0 是透明
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum At {
            _CLEAR,
            $($name),*
        }
        $($(#[$m])* pub(in crate::view) const $name: Ink = Ink(At::$name as u16);)*
        const COUNT: usize = [$(stringify!($name)),*].len();

        /// 此刻的调色板（第 0 种透明的不算）
        pub(super) fn palette() -> [Hsl; COUNT] {
            let t = &current_theme();
            [$({ let $t = t; $e }),*]
        }
    };
}

fn black(a: f32) -> Hsl {
    hsl(0.0, 0.0, 0.0, a)
}

fn shade(c: Hsl, d: f32) -> Hsl {
    hsl(c.h, c.s, (c.l + d).clamp(0.0, 1.0), c.a)
}

/// 钮子是一颗亮的小圆柱：不跟着深色主题变暗，否则在深色的轨道上看不出高低
fn cap(t: &Theme) -> Hsl {
    mix(t.panel, hsl(0.0, 0.0, 1.0, 1.0), 0.85)
}

inks! {
    TEXT = |t| t.text;
    MUTED = |t| t.muted;
    /// 不能点的按钮上的字
    MUTED_FAINT = |t| alpha_linear(t.muted, 0.55);
    /// 玻璃上次要的字
    TEXT_SOFT = |t| alpha_linear(t.text, 0.62);
    HEAD = |t| t.head;
    LINE = |t| t.line;
    /// 顶栏按钮按下的底：天空铺在对话页上时跟着顶栏的配色（见 ChatRoot::top_bar_look）
    BAR_DOWN = |t| if crate::theme::chat_on_sky() { t.on_box(crate::theme::sky_ink(), 1.0).line } else { t.line };
    ACCENT = |t| t.accent;
    DANGER = |t| t.danger;
    GREEN = |_t| hex_rgb(0x16a34a).into();
    WHITE = |_t| hsl(0.0, 0.0, 1.0, 1.0);
    BLACK = |_t| black(1.0);
    /// 缩略图上的小标签、删除按钮的底
    TAG = |_t| black(0.55);
    DISC = |_t| black(0.45);
    /// 黑底上的字：说明、出错
    PALE = |_t| hsl(0.0, 0.0, 1.0, 0.5);
    ROSE = |_t| hex_rgb(0xfca5a5).into();
    PANEL = |t| t.panel;
    /// 不透出底下的面板
    SOLID = |t| Hsl { a: 1.0, ..t.panel };
    /// 整页的底（工作台）
    BG = |t| Hsl { a: 1.0, ..t.bg };
    /// 对话抽屉的“新建对话”按钮
    NEW_CHAT = |t| alpha_linear(t.new_chat, look().new_chat_alpha);
    /// 强调色、警示色按钮上的字
    USER_FG = |t| t.user_fg;
    /// 浮着的卡片的影子：远的、贴着的
    CARD_FAR = |_t| hsl(222.0 / 360.0, 0.47, 0.11, 0.16);
    CARD_NEAR = |_t| black(0.06);
    /// 选取复制的卡片的影子、次要按钮的描边
    PICKER_SHADE = |_t| hsl(222.0 / 360.0, 0.47, 0.11, 0.18);
    BUTTON_EDGE = |t| alpha_linear(t.line, t.line.a.max(0.6));
    /// 输入框：底、边、聚焦的边、选中的字、外面一圈辉光的两层
    FIELD_BG = |t| t.input_bg;
    FIELD_EDGE = |t| t.input_bd;
    FIELD_EDGE_ON = |t| mix(t.input_bd, t.accent, FOCUS_BORDER_TINT);
    SELECTED = |t| t.selected;
    FIELD_GLOW_HALO = |t| alpha_linear(t.glow, FOCUS_GLOW_HALO.1 * look().glow_strength);
    FIELD_GLOW_CORE = |t| alpha_linear(t.glow, FOCUS_GLOW_CORE.1 * look().glow_strength);
    /// 滑块圆点的边与影子（平时、按住）
    KNOB_RIM = |t| alpha_linear(t.input_bd, 0.9);
    SLIDE_SHADOW = |_t| black(0.14);
    SLIDE_SHADOW_HELD = |_t| black(0.22);
    /// 卡片里浅一点的分隔线
    LINE_SOFT = |t| mix(t.line, t.panel, 0.2);
    /// 看不见的底：要从它渐变过去的
    CLEAR = |_t| hsl(0.0, 0.0, 0.0, 0.0);
    /// 输入框、选择框、卡片的底与边
    FIELD = |t| t.input_bg;
    EDGE = |t| t.input_bd;
    /// 小标签的底
    CHIP = |t| t.hover;
    /// 按下的底
    PRESSED = |t| alpha_linear(t.accent, 0.13);
    /// 状态圆点泛开的光晕
    RING = |t| alpha_linear(t.accent, 0.32);
    /// 移动亮条与它的影子，选择条里影子淡一半
    BRIGHT = |t| bright_fill(t, 1.0);
    BAR_SHADOW = |_t| black(0.3);
    SEG_SHADOW = |_t| black(0.15);
    /// 选中背景（灰条），选中的字
    MARKED = |t| selected_bg_fill(t);
    CHOSEN = |t| mix(t.text, t.accent, row_weight(true));
    CHOSEN_HEAD = |t| mix(t.head, t.accent, row_weight(true));
    CHOSEN_MUTED = |t| mix(t.muted, t.accent, row_weight(true));
    /// 选中的芯片的底与字
    PICK = |t| pick_fill(t);
    PICK_INK = |t| pick_ink(t);
    /// 视觉小说页面右上角按钮的字、底、按下、描边，玻璃的按下
    VN_INK = |_t| hex_rgb(0xf1f5f9).into();
    VN_BUTTON_BG = |_t| black(0.35);
    VN_BUTTON_DOWN = |_t| black(0.7);
    VN_BUTTON_EDGE = |_t| hsl(0.0, 0.0, 1.0, 0.16);
    VN_GLASS_DOWN = |_t| hsl(0.0, 0.0, 1.0, 0.22);
    /// 开关：关、开时的底色，轨道是凹下去的一道槽（上缘背光发暗、下缘受光）
    OFF_HI = |t| shade(t.input_bd, -0.1);
    OFF_LO = |t| shade(t.input_bd, 0.05);
    OFF_EDGE = |t| shade(t.input_bd, -0.14);
    ON_HI = |t| shade(t.accent, -0.1);
    ON_LO = |t| shade(t.accent, 0.05);
    ON_EDGE = |t| shade(t.accent, -0.14);
    KNOB_HI = |t| cap(t);
    KNOB_LO = |t| shade(cap(t), -0.11);
    KNOB_EDGE = |_t| black(0.1);
    KNOB_NEAR = |_t| black(0.32);
    KNOB_FAR = |_t| black(0.2);
}
