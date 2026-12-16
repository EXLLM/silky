//! 页面自定义：头像边框、回复框样式、背景、配色、各种动效与弹簧。

use serde::{Deserialize, Serialize};

use crate::i18n::tr;

use super::*;

/// 头像的边框：一道线，或液态玻璃的一圈。颜色与宽度在页面自定义里
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AvatarBorder {
    Line,
    Glass,
    /// 没有边框；无法识别的值同样回落到没有（serde 要求 other 写在最后一个变体上）
    #[default]
    #[serde(other)]
    Off,
}

/// 一种对话框的颜色与透明度：按色相（度）、饱和度、明度存，明度到头时色相也不丢
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct BoxStyle {
    pub(crate) hue: f32,
    pub(crate) sat: f32,
    pub(crate) light: f32,
    pub(crate) alpha: f32,
}

impl Default for BoxStyle {
    fn default() -> Self {
        Self::of(silky_flat::hex_rgb(0xffffff).into())
    }
}

impl BoxStyle {
    pub(crate) fn of(c: silky_flat::Hsl) -> Self {
        Self { hue: c.h * 360.0, sat: c.s, light: c.l, alpha: c.a }
    }

    /// 手改过的配置文件里可能是离谱的值、NaN：取色时夹进范围
    pub(crate) fn color(self) -> silky_flat::Hsl {
        let unit = |v: f32, fb: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { fb };
        silky_flat::hsl(unit(self.hue / 360.0, 0.0), unit(self.sat, 0.0), unit(self.light, 1.0), unit(self.alpha, 1.0))
    }
}

/// 可以设背景图的页面
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BgPage {
    Chat,
    Settings,
    History,
}

impl BgPage {
    pub(crate) const ALL: [Self; 3] = [Self::Chat, Self::Settings, Self::History];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Chat => tr("普通对话页面"),
            Self::Settings => tr("设置"),
            Self::History => tr("对话管理"),
        }
    }
}

/// 各页面导入后复制到数据目录里的背景图（见 backdrop.rs）；空串为没有背景图
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub(crate) struct BackgroundSettings {
    pub(crate) chat: String,
    pub(crate) settings: String,
    pub(crate) history: String,
}

impl BackgroundSettings {
    pub(crate) fn path(&self, page: BgPage) -> &str {
        match page {
            BgPage::Chat => &self.chat,
            BgPage::Settings => &self.settings,
            BgPage::History => &self.history,
        }
    }

    pub(crate) fn path_mut(&mut self, page: BgPage) -> &mut String {
        match page {
            BgPage::Chat => &mut self.chat,
            BgPage::Settings => &mut self.settings,
            BgPage::History => &mut self.history,
        }
    }
}

/// 页面自定义里的配色。默认值就是 Theme::default，用法见 theme::themed
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct PageColors {
    pub(crate) bg: BoxStyle,
    pub(crate) panel: BoxStyle,
    pub(crate) text: BoxStyle,
    pub(crate) head: BoxStyle,
    pub(crate) muted: BoxStyle,
    pub(crate) accent: BoxStyle,
    pub(crate) hover: BoxStyle,
    pub(crate) line: BoxStyle,
    /// 默认跟着强调色，改过之后才独立（见 theme::themed）
    pub(crate) glow: BoxStyle,
    pub(crate) caret: BoxStyle,
    /// 头像的边框颜色，没改过时跟着强调色
    pub(crate) avatar_border: BoxStyle,
    /// 亮条的颜色，没改过时是面板与强调色的混合（见 theme::themed）
    pub(crate) bar: BoxStyle,
    /// 图片上盖的一层颜色（防止文字融进图里），没改过时跟着面板色
    pub(crate) image: BoxStyle,
    /// 选中文字的颜色（选中与阅读动画里变成的颜色，可调透明度），没改过时是 Theme::default 的选中色
    pub(crate) selected: BoxStyle,
    /// 对话管理里“新建对话”的底色，没改过时是面板与强调色的混合（见 theme::themed）
    pub(crate) new_chat: BoxStyle,
    /// 消息工具栏的底色（透明度在 PageSettings::toolbar_alpha，没开玻璃时才画）
    pub(crate) toolbar: BoxStyle,
    /// 工具栏里光标所在按钮底下的小圆形亮条的颜色，没改过时是悬停底色与强调色的混合（见 theme::themed）
    pub(crate) toolbar_bar: BoxStyle,
    /// 选中项底下的灰条（选中背景）的颜色，没改过时是灰条与悬停的底色（见 theme::themed）
    pub(crate) selected_bg: BoxStyle,
    /// 复制后文字变成的颜色（见 text/flash.rs），没改过时跟着强调色（蓝）
    pub(crate) copied: BoxStyle,
    /// 附件卡片的底色（透明度在 PageSettings::attach_alpha），没改过时是面板色里掺一点强调色
    pub(crate) attach: BoxStyle,
}

impl Default for PageColors {
    fn default() -> Self {
        Self::of(&crate::theme::Theme::light())
    }
}

impl PageColors {
    /// 深色外观的默认配色
    pub(crate) fn dark() -> Self {
        Self::of(&crate::theme::Theme::dark())
    }

    fn of(t: &crate::theme::Theme) -> Self {
        Self {
            bg: BoxStyle::of(t.bg),
            panel: BoxStyle::of(t.panel),
            text: BoxStyle::of(t.text),
            head: BoxStyle::of(t.head),
            muted: BoxStyle::of(t.muted),
            accent: BoxStyle::of(t.accent),
            hover: BoxStyle::of(t.hover),
            line: BoxStyle::of(t.line),
            glow: BoxStyle::of(t.glow),
            caret: BoxStyle::of(t.caret),
            avatar_border: BoxStyle::of(t.accent),
            bar: BoxStyle::of(t.bar),
            image: BoxStyle::of(t.image),
            selected: BoxStyle::of(t.selected),
            new_chat: BoxStyle::of(t.new_chat),
            toolbar: BoxStyle::of(t.toolbar),
            toolbar_bar: BoxStyle::of(t.toolbar_bar),
            selected_bg: BoxStyle::of(t.hover),
            copied: BoxStyle::of(t.copied),
            attach: BoxStyle::of(t.attach),
        }
    }

    pub(crate) const COUNT: usize = 20;

    pub(crate) fn get(&self, i: usize) -> BoxStyle {
        [self.bg, self.panel, self.text, self.head, self.muted, self.accent, self.hover, self.line, self.glow, self.caret, self.avatar_border, self.bar, self.image, self.selected, self.new_chat, self.toolbar, self.toolbar_bar, self.selected_bg, self.copied, self.attach][i]
    }

    pub(crate) fn get_mut(&mut self, i: usize) -> &mut BoxStyle {
        match i {
            0 => &mut self.bg,
            1 => &mut self.panel,
            2 => &mut self.text,
            3 => &mut self.head,
            4 => &mut self.muted,
            5 => &mut self.accent,
            6 => &mut self.hover,
            7 => &mut self.line,
            8 => &mut self.glow,
            9 => &mut self.caret,
            10 => &mut self.avatar_border,
            11 => &mut self.bar,
            12 => &mut self.image,
            13 => &mut self.selected,
            14 => &mut self.new_chat,
            15 => &mut self.toolbar,
            16 => &mut self.toolbar_bar,
            17 => &mut self.selected_bg,
            18 => &mut self.copied,
            _ => &mut self.attach,
        }
    }
}

/// 一种逐字入场的参数（见 theme::stream_rise 等）。默认值是流式输出的那一组
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct RiseMotion {
    pub(crate) on: bool,
    /// 一个字走完入场的时长（秒）
    pub(crate) duration: f32,
    /// 相邻两个字出发的间隔（秒）
    pub(crate) stagger: f32,
    /// 起始位置（em）：水平，负值在左；竖直，正值在下
    pub(crate) shift: f32,
    pub(crate) rise: f32,
    pub(crate) scale: f32,
    /// 起始模糊 σ（px）
    pub(crate) blur: f32,
    /// 走到入场的这个比例时完全不透明
    pub(crate) opacity_stop: f32,
    pub(crate) opacity_from: f32,
}

impl Default for RiseMotion {
    fn default() -> Self {
        Self { on: true, duration: 0.8, stagger: 0.028, shift: -1.8, rise: 1.5, scale: 0.7, blur: 10.5, opacity_stop: 0.40, opacity_from: 0.0 }
    }
}

/// 流式输出过快：积压的字压缩错峰、一齐滑入
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct FastMotion {
    pub(crate) on: bool,
    /// 积压的字最晚这么久之后全部出发（秒）
    pub(crate) max_delay: f32,
    /// 压缩后相邻两个字的间隔下限（秒）
    pub(crate) min_stagger: f32,
    /// 离上一个字出发不到这么久的字跟它同时出发（秒）
    pub(crate) burst: f32,
}

impl Default for FastMotion {
    fn default() -> Self {
        Self { on: false, max_delay: 1.4, min_stagger: 0.0008, burst: 0.0 }
    }
}

/// 删除文字时倒放入场
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct DeleteMotion {
    pub(crate) on: bool,
    /// 倒放速度相对入场的倍数
    pub(crate) speed: f32,
    /// 一次删掉多个字时相邻两个字的间隔（秒）
    pub(crate) stagger: f32,
}

impl Default for DeleteMotion {
    fn default() -> Self {
        Self { on: true, speed: 1.0, stagger: 0.028 }
    }
}

/// 条目滚进视口时的入场（见 view/widgets/scroll_reveal.rs）：自上而下依次落下的时长与错开间隔。第一行在面板滑动初段入场
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct EntryMotion {
    /// 单个条目入场的时长（秒）
    pub(crate) duration: f32,
    /// 第一个条目开始前等的时间（秒）
    pub(crate) delay: f32,
    /// 相邻两个条目错开的间隔（秒）
    pub(crate) stagger: f32,
    /// 加载速度的倍数：上面三个时间都除以它，越大越快
    pub(crate) speed: f32,
}

impl Default for EntryMotion {
    fn default() -> Self {
        Self { duration: 0.6, delay: 0.08, stagger: 0.07, speed: 1.0 }
    }
}

impl PageSettings {
    /// 交给 silky_flat 的全局文字效果：加载波的样子取“对话加载动画”那一组（同消息滚回视口时的重新加载），关掉它时用默认的那一组
    pub(crate) fn text_fx(&self) -> silky_flat::TextFx {
        let (wave, swap) = match self.text_reload {
            TextReload::Off => (false, false),
            TextReload::Wave => (true, false),
            TextReload::Swap => (false, true),
            TextReload::Mix => (true, true),
        };
        let l = if self.load.on { self.load } else { PageSettings::default().load };
        let params = silky_flat::TextWave { secs: l.duration, stagger: l.stagger, rise: l.rise, blur: l.blur, opaque_at: l.opacity_stop, from: l.opacity_from, ..Default::default() };
        silky_flat::TextFx { wave, swap, params }
    }
}

impl EntryMotion {
    /// 设置抽屉里的选项：紧跟着展开的线落下来，第一项几乎不等、相邻两项挨得近（原来与对话记录同一组，一屏落完要一秒多）
    pub(crate) const OPTION: Self = Self { duration: 0.6, delay: 0.95, stagger: 0.07, speed: 1.0 };

    fn normalized(self) -> Self {
        let d = Self::default();
        let cl = |v: f32, (lo, hi): (f32, f32), fb: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { fb
            }
        };
        Self {
            duration: cl(self.duration, (0.05, 2.0), d.duration),
            delay: cl(self.delay, (0.0, 1.0), d.delay),
            stagger: cl(self.stagger, (0.0, 0.3), d.stagger),
            speed: cl(self.speed, (0.25, 4.0), d.speed),
        }
    }

    /// 按加载速度折算之后的时长、等待与间隔（speed 为 1）
    pub(crate) fn paced(self) -> Self {
        let k = 1.0 / self.speed.max(0.01);
        Self { duration: self.duration * k, delay: self.delay * k, stagger: self.stagger * k, speed: 1.0 }
    }
}

/// 界面的浅色 / 深色
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum Appearance {
    #[serde(rename = "light")]
    Light,
    #[serde(rename = "dark")]
    Dark,
    /// 跟着系统（读不到系统的外观时按浅色）。无法识别的值同样回落到这里
    #[default]
    #[serde(rename = "system", other)]
    System,
}

impl Appearance {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }
}

/// 弹簧的阶数（设置 → 动画）：三阶换目标时加速度连续，不顿；二阶起步立刻动，换目标时加速度会跳一下。
/// 只影响会走到一半换目标、又不是手直接拖着的弹簧：回弹折返、连续滚滚轮、各种框随内容长高、光标滑动、编辑框跟着光标滚
/// （哪些用、为什么不用更高阶的，见 silky_flat::spring::smooth_or_critical）
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum SpringOrder {
    #[serde(rename = "second")]
    Second,
    /// 无法识别的值同样回落到三阶（与原来一样）
    #[default]
    #[serde(rename = "third", other)]
    Third,
}

impl SpringOrder {
    pub(crate) const ALL: [Self; 2] = [Self::Third, Self::Second];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Third => 0,
            Self::Second => 1,
        }
    }
}

/// 全局文本动画（设置 → 动画）：界面上的文字（设置、对话管理、抽屉、按钮、选择条、模型列表）重新露出来、换字、换选中时怎么动，见 silky_flat 的 text_fx.rs。
/// 加载波同消息滚回视口时的重新加载（参数用“对话加载动画”那一组）；换字同“测试 → 测试中…”；混合：旧字飘走、新字按加载波进来；关闭：直接换。
/// 名字与存的键（text_reload）沿用以前的“文字重新加载”
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum TextReload {
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "swap")]
    Swap,
    #[serde(rename = "mix")]
    Mix,
    /// 无法识别的值回落到加载波（默认）
    #[default]
    #[serde(rename = "wave", other)]
    Wave,
}

impl TextReload {
    pub(crate) const ALL: [Self; 4] = [Self::Wave, Self::Swap, Self::Mix, Self::Off];

    pub(crate) fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }
}

/// 页面缩放途中的字（设置 → 动画）：两种只是代价不同，缩放的样子（跟手、对准缩放的中心、每帧重新排版）一样，
/// 落定后的字也一样。平衡：字号按 2^(1/4) 一档栅格化、缩放着画；激进：按 2^(1/24) 一档（离此刻的字号不到 3%），换档更勤。
/// 换档时一屏的字都分给几个线程栅格化。精确：每一帧都按此刻的字号、此刻不取整的位置栅格化（GlyphZoom::Fine），
/// 缩放中的字与停在那个倍数上的一样；接连掉帧时这一次缩放剩下的部分退回激进（见 view/zoom.rs）。
/// 几种都不改帧率：改帧率上限要重新配置交换链，缩放开始、结束时各卡一下。
/// 自动：手机开着省电模式、或者热到系统开始限频时平衡，别的时候激进。
/// 为什么不按轮廓在显卡上画，见 silky_flat 的 atlas.rs 开头
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum ZoomMode {
    #[serde(rename = "balanced")]
    Balanced,
    #[serde(rename = "aggressive")]
    Aggressive,
    #[serde(rename = "exact")]
    Exact,
    /// 无法识别的值回落到自动（默认）
    #[default]
    #[serde(rename = "auto", other)]
    Auto,
}

impl ZoomMode {
    pub(crate) const ALL: [Self; 4] = [Self::Auto, Self::Balanced, Self::Aggressive, Self::Exact];

    pub(crate) fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    /// 此刻按哪一种走：自动换成平衡或激进
    pub(crate) fn resolve(self) -> Self {
        match self {
            ZoomMode::Auto if silky_flat::platform::power_saving() => ZoomMode::Balanced,
            ZoomMode::Auto => ZoomMode::Aggressive,
            m => m,
        }
    }
}

/// 改目标曲线（设置 → 动画，弹簧阶数下面）：中途改目标（抽屉开到一半点关闭、折叠快速来回点）时起步怎样接上此刻的运动。
/// 三次是原来的曲线，只接速度；四次起步还接上加速度，不再“推”一下。只影响打断之后的那一段，从静止起步的过渡不变
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum RetargetCurve {
    #[serde(rename = "cubic")]
    Cubic,
    /// 无法识别的值回落到四次（默认）
    #[default]
    #[serde(rename = "quartic", other)]
    Quartic,
}

impl RetargetCurve {
    pub(crate) const ALL: [Self; 2] = [Self::Quartic, Self::Cubic];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Quartic => 0,
            Self::Cubic => 1,
        }
    }
}

// 渲染器不依赖 serde，配置缺项时沿用渲染器的默认值。
#[derive(Serialize, Deserialize)]
#[serde(remote = "silky_flat::MotionBlur", default = "silky_flat::MotionBlur::default")]
struct BlurParams {
    blur: f64,
    exposure_ms: f64,
    trail: f64,
    trail_ms: f64,
    half_speed: f64,
}

/// 页面自定义：界面的外观与动画（设置 → 页面自定义）
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct PageSettings {
    /// 光标所在项的亮条、悬停时变白的底色
    pub(crate) bright_bar: bool,
    /// 当前选中项的灰条
    pub(crate) gray_bar: bool,
    /// 光标所在项（没有亮条时还有当前选中项）的文字与图标变蓝
    pub(crate) blue_ink: bool,
    /// 卡片、抽屉、对话框的浅色描边与分隔线
    pub(crate) lines: bool,
    /// 输入框的边框（没开玻璃时是描边，开玻璃时是一圈玻璃边框）
    pub(crate) input_border: bool,
    /// 镂空：设置里的输入框、缩略图、编辑提示条不铺底色
    pub(crate) hollow: bool,
    /// 输入框外面的一圈辉光（聊天输入框与设置里的输入框）
    pub(crate) input_glow: bool,
    /// 开启辉光后，未聚焦时也保持亮起
    pub(crate) input_glow_always: bool,
    /// 没开玻璃时，对话管理与设置的背景图上盖一层淡白
    pub(crate) image_veil: bool,
    /// 抽屉打开时模糊底下的画面：普通对话页、视觉小说
    pub(crate) chat_blur: bool,
    pub(crate) vn_blur: bool,
    /// 模糊强度（高斯 σ，px）
    pub(crate) chat_blur_sigma: f32,
    pub(crate) vn_blur_sigma: f32,
    /// 抽屉打开时的遮罩不透明度、主界面压暗的程度、主界面背离抽屉平移的距离（px）
    pub(crate) scrim: f32,
    pub(crate) dim: f32,
    pub(crate) shift: f32,
    /// 抽屉滑进来时把消息列表顶开（见 root.rs）
    pub(crate) drawer_push: bool,
    pub(crate) motion_blur: bool,
    #[serde(with = "BlurParams")]
    pub(crate) motion_blur_params: silky_flat::MotionBlur,
    /// 浅色 / 深色 / 跟随系统；两种外观各一套颜色，页面自定义里调的是此刻用着的那一套（见 palette）
    pub(crate) appearance: Appearance,
    /// 弹簧的阶数（见 SpringOrder）
    pub(crate) spring_order: SpringOrder,
    /// 改目标曲线（见 RetargetCurve）
    pub(crate) retarget_curve: RetargetCurve,
    /// 全局文本动画（见 TextReload）
    pub(crate) text_reload: TextReload,
    /// 页面缩放的倍数（Ctrl + 滚轮、捏合，见 view/zoom.rs）：下次打开还是这么大
    pub(crate) zoom: f32,
    /// 缩放途中的字怎么画（见 ZoomMode）
    pub(crate) zoom_mode: ZoomMode,
    pub(crate) colors: PageColors,
    pub(crate) dark_colors: PageColors,
    /// 请求是否走流式传输；关掉时等模型生成完一次收到
    pub(crate) streaming: bool,
    /// AI 回复期间，在输入框按回车直接停止当前回复；没有回复时回车照常发送（默认关）
    pub(crate) enter_stop: bool,
    pub(crate) stream: RiseMotion,
    pub(crate) fast: FastMotion,
    /// 输入框里新打的字
    pub(crate) typing: RiseMotion,
    pub(crate) delete: DeleteMotion,
    /// 顶栏的帧率读数
    pub(crate) hud: bool,
    /// 进行中的字（测试中…、删除中…、用时）上反复扫过的流光
    pub(crate) shimmer: bool,
    /// 辉光的浓度与大小（倍数）
    pub(crate) glow_strength: f32,
    pub(crate) glow_size: f32,
    /// 光标要不要画；光标的透明度（0..1）与亮灭一次的间隔（秒）
    pub(crate) caret: bool,
    pub(crate) caret_opacity: f32,
    pub(crate) caret_blink: f32,
    /// 头像的边框（颜色在 colors.avatar_border）与宽度（逻辑像素）
    pub(crate) avatar_border: AvatarBorder,
    pub(crate) avatar_border_width: f32,
    /// 头像边框的透明度（0..1）
    pub(crate) avatar_border_opacity: f32,
    /// 对话管理：对话行和背景合并（没有玻璃和边框，见 history_panel）
    pub(crate) history_blend: bool,
    /// 对话管理：行与行之间的间距开关与间距（逻辑像素）
    pub(crate) history_gap_on: bool,
    pub(crate) history_gap: f32,
    /// 对话管理：间距关闭时，行逐行滑入（关掉则整列作为一块一起入场，见 history_panel）
    pub(crate) history_row_slide: bool,
    /// 对话管理：长按“新建对话”拖到顶上展开搜索框（见 history_panel 的 pull.rs）；关掉时搜索框一直在按钮下面
    pub(crate) history_pull_search: bool,
    /// 对话管理：上拉搜索开着时，往下拉“新建对话”，下面的搜索框与对话列表跟着往下让开（关掉时按钮盖在列表上，原来的样子）
    pub(crate) history_pull_room: bool,
    /// 对话管理的项目（对话行）随指针起水波涟漪（玻璃材质里的流体开着时，见 gpu/fluid.rs）。关掉时行、亮条、选中背景的玻璃是静的
    pub(crate) history_ripple: bool,
    /// 对话管理里对话行的入场参数（逐行滑入时生效）
    pub(crate) history_entry: EntryMotion,
    /// 设置选项滚进视口时的入场参数
    pub(crate) option_entry: EntryMotion,
    /// 对话加载：打开对话管理里的对话时，恢复的消息逐字出现的动画（见 theme::load_rise）
    pub(crate) load: RiseMotion,
    /// 选取消息：消息的“选取”卡片打开时正文逐字出现的动画（见 theme::pick_rise）。默认与对话加载一样
    pub(crate) pick: RiseMotion,
    /// 页面的不透明度（透出窗口背后）、背景图的不透明度（透出页面底色）、没开玻璃时抽屉的不透明度
    pub(crate) page_alpha: f32,
    pub(crate) bg_alpha: f32,
    pub(crate) panel_alpha: f32,
    /// 亮条的不透明度（颜色在 colors.bar）；亮条是否换成玻璃（材质跟着对话管理的亮条，见 theme::bar_glass）
    pub(crate) bar_alpha: f32,
    pub(crate) bar_glass: bool,
    /// 对话管理里“新建对话”的底色不透明度（颜色在 colors.new_chat）
    pub(crate) new_chat_alpha: f32,
    /// 统一强调色：开着时各页面的颜色都跟着强调色，它们的颜色滑块隐藏；关掉后各自的颜色可调（透明度始终单独可调）
    pub(crate) unified_accent: bool,
    /// 消息工具栏的底色不透明度（颜色在 colors.toolbar）、工具栏里小亮条的不透明度（颜色在 colors.toolbar_bar）
    pub(crate) toolbar_alpha: f32,
    pub(crate) toolbar_bar_alpha: f32,
    /// 选中背景（灰条）的不透明度（颜色在 colors.selected_bg）；是否换成玻璃
    pub(crate) selected_bg_alpha: f32,
    pub(crate) selected_bg_glass: bool,
    /// 控件用玻璃：开关的底色与滑块、参数滑块的轨道与圆点
    pub(crate) control_glass: bool,
    /// 滑块物理：圆点能拖过两头（橡皮筋），撞头压进去再弹回，松手后来回撞几下吸回原位
    pub(crate) slider_physics: bool,
    /// 滑块物理的速度（弹簧 ω 的倍数）与回弹（0..1，越大弹得越多），见 silky_flat::spring::rebound_springs
    pub(crate) physics_speed: f32,
    pub(crate) physics_bounce: f32,
    /// 镂空开关：开关不铺底色，只画一圈描边，滑块也是空心的
    pub(crate) hollow_switch: bool,
    /// 参数背景：参数滑块的轨道底色，关掉后只剩变色的那一段
    pub(crate) param_bg: bool,
    /// 图片上盖的那层颜色的不透明度（颜色在 colors.image），开关在 image_veil
    pub(crate) image_veil_alpha: f32,
    /// 模糊（见 view/widgets/blur.rs）：页面背景图直接模糊；对话框、输入框、其他输入框换成毛玻璃；框里的文字模糊。各自的 σ 按逻辑像素
    pub(crate) blur_bg: bool,
    pub(crate) blur_bg_sigma: f32,
    pub(crate) blur_dialog: bool,
    pub(crate) blur_dialog_sigma: f32,
    pub(crate) blur_input: bool,
    pub(crate) blur_input_sigma: f32,
    pub(crate) blur_field: bool,
    pub(crate) blur_field_sigma: f32,
    pub(crate) blur_text: bool,
    pub(crate) blur_text_sigma: f32,
    /// 输入框周围模糊：一直铺到窗口底边，消息和背景图一起糊（见 depth::input_mist）
    pub(crate) blur_mist: bool,
    /// 输入框周围消息模糊：只糊消息，背景图不动（见 gpu::msg_mist）
    pub(crate) blur_mist_msg: bool,
    /// 天空背景（见 gpu/sky.rs）：哪一幕、铺在哪些页面上，照到人物和页面上的光影各有多强，云和极光走得多快
    pub(crate) sky: SkyScene,
    pub(crate) sky_vn: bool,
    pub(crate) sky_chat: bool,
    pub(crate) sky_actor: f32,
    pub(crate) sky_actor_shadow: f32,
    /// 立绘上画好的明暗保留几成（0 全去掉、按天空的光重新照，1 原画；见 silky_sky 的 delight.rs）
    pub(crate) sky_actor_keep: f32,
    /// 眼睛里真实的反光（角膜映出的天、太阳）有几成，0 关掉（见 silky_sky 的 actor.wgsl）
    pub(crate) sky_actor_eyes: f32,
    pub(crate) sky_rays: f32,
    pub(crate) sky_shadow: f32,
    pub(crate) sky_page: f32,
    pub(crate) sky_speed: f32,
    /// 大气光学现象，逐项开关（设置 → 大气光学）：晕与弧、幻日、虹彩、曙暮光线、夜光云与余晖
    pub(crate) optics_halo22: bool,
    pub(crate) optics_halo46: bool,
    pub(crate) optics_arcs: bool,
    pub(crate) optics_sundog: bool,
    pub(crate) optics_sundog_ring: bool,
    pub(crate) optics_zenith_arc: bool,
    pub(crate) optics_horizon_arc: bool,
    pub(crate) optics_iridescence: bool,
    pub(crate) optics_twilight_rays: bool,
    pub(crate) optics_noctilucent: bool,
    pub(crate) optics_afterglow: bool,
    pub(crate) optics_parry: bool,
    pub(crate) optics_corona: bool,
    pub(crate) optics_pillar: bool,
    pub(crate) optics_rainbow: bool,
    pub(crate) optics_earth_shadow: bool,
    pub(crate) optics_mirage: bool,
    pub(crate) optics_sundog120: bool,
    pub(crate) optics_lateral: bool,
    /// 卷云里的冰晶（silky_sky 的 ice.rs，设置 → 大气光学）：随机取向的、片晶、柱晶、帕里取向的柱晶、光柱的大片晶各是这一幕原本的几倍；
    /// 片晶、柱晶的高与宽之比，片晶、柱晶、光柱片晶晃动的标准差（度），帕里取向绕轴转偏多少（度）
    pub(crate) ice_random: f32,
    pub(crate) ice_plate: f32,
    pub(crate) ice_column: f32,
    pub(crate) ice_parry: f32,
    pub(crate) ice_pillar: f32,
    pub(crate) ice_plate_ratio: f32,
    pub(crate) ice_plate_tilt: f32,
    pub(crate) ice_column_ratio: f32,
    pub(crate) ice_column_tilt: f32,
    pub(crate) ice_parry_spin: f32,
    pub(crate) ice_pillar_tilt: f32,
    /// 背景图的光影（见 view/settings/bg_light.rs、silky_sky 的 relight.rs）：按估出来的深度给页面背景图打一盏灯。
    /// 方位：光从画面的哪个方向来（度，0 右、90 上）；高度：光与画面的夹角（度，越小影子越长）；冷暖 -1..1；强度 0..1；投影 0..2
    pub(crate) relight: bool,
    pub(crate) relight_azimuth: f32,
    pub(crate) relight_elevation: f32,
    pub(crate) relight_warmth: f32,
    pub(crate) relight_strength: f32,
    pub(crate) relight_shadow: f32,
    /// 帧率：限制开着时按 fps_cap 封顶（可以高于显示器的刷新率），解锁时完全不限；都关着时跟着垂直同步（见 silky_flat 的 frame_limit.rs）
    pub(crate) fps_cap_on: bool,
    pub(crate) fps_cap: u32,
    pub(crate) fps_unlock: bool,
    /// 消息工具栏：跟着消息框（提问 / 回复对话框）的颜色、透明度与玻璃走；按钮的字号、按钮之间的间距、工具栏玻璃的投影
    pub(crate) toolbar_match_box: bool,
    pub(crate) toolbar_text: f32,
    pub(crate) toolbar_gap: f32,
    pub(crate) toolbar_shadow: f32,
    /// 附件卡片（输入框上方与消息里的文件）的底色不透明度，颜色在 colors.attach；材质与玻璃参数在玻璃设置的“附件卡片”里
    pub(crate) attach_alpha: f32,
    /// 管理角色、选取文字、AI 工作台里选中项的强调：开关、浓度（强调色铺在选中项底下的不透明度）、文字是否跟着变成强调色
    pub(crate) pick_accent: bool,
    pub(crate) pick_accent_alpha: f32,
    pub(crate) pick_accent_ink: bool,
    /// 主页面上的设置、对话管理、退出视觉小说按钮；关掉后只靠快捷键（Ctrl+D、Ctrl+A、Esc），手机上始终显示
    pub(crate) main_buttons: bool,
    /// 关掉显示的图标，一个图标占一位（见 view/widgets/icons.rs 的 icon_bit）
    pub(crate) hidden_icons: u32,
    /// 旧配置里灰条、亮条共用一个开关，开着时文字跟着亮条变蓝，关掉时只有文字变蓝。只读不写，见 loaded
    #[serde(rename = "bars", skip_serializing)]
    legacy_bars: Option<bool>,
}

impl Default for PageSettings {
    fn default() -> Self {
        Self {
            bright_bar: true,
            gray_bar: false,
            blue_ink: true,
            lines: false,
            input_border: false,
            hollow: true,
            input_glow: true,
            input_glow_always: false,
            image_veil: false,
            chat_blur: false,
            vn_blur: false,
            chat_blur_sigma: 1.0,
            vn_blur_sigma: 1.0,
            scrim: 0.0,
            dim: 0.0,
            shift: 70.0,
            drawer_push: true,
            motion_blur: false,
            motion_blur_params: Default::default(),
            appearance: Appearance::default(),
            spring_order: SpringOrder::default(),
            retarget_curve: RetargetCurve::default(),
            text_reload: TextReload::default(),
            zoom: 1.0,
            zoom_mode: ZoomMode::Exact,
            colors: PageColors {
                bg: BoxStyle { hue: 214.2857, sat: 0.3043478, light: 0.95490193, alpha: 1.0 },
                panel: BoxStyle { hue: 0.0, sat: 0.0, light: 1.0, alpha: 1.0 },
                line: BoxStyle { hue: 212.0, sat: 0.26315796, light: 0.88823533, alpha: 1.0 },
                head: BoxStyle { hue: 215.38463, sat: 0.16317993, light: 0.46862745, alpha: 1.0 },
                muted: BoxStyle { hue: 214.2857, sat: 0.15283847, light: 0.5509804, alpha: 1.0 },
                accent: BoxStyle { hue: 221.0, sat: 0.83, light: 0.53, alpha: 1.0 },
                hover: BoxStyle { hue: 212.72726, sat: 0.31428573, light: 0.9313725, alpha: 1.0 },
                glow: BoxStyle { hue: 221.0, sat: 0.83, light: 0.53, alpha: 1.0 },
                caret: BoxStyle { hue: 221.0, sat: 0.83, light: 0.53, alpha: 1.0 },
                avatar_border: BoxStyle { hue: 221.0, sat: 0.83, light: 0.53, alpha: 1.0 },
                bar: BoxStyle { hue: 221.0, sat: 0.83, light: 0.9436, alpha: 1.0 },
                image: BoxStyle { hue: 0.0, sat: 0.0, light: 1.0, alpha: 1.0 },
                selected: BoxStyle { hue: 221.0, sat: 0.83, light: 0.53, alpha: 1.0 },
                new_chat: BoxStyle { hue: 221.0, sat: 0.83, light: 0.9436, alpha: 1.0 },
                toolbar: BoxStyle { hue: 0.0, sat: 0.0, light: 1.0, alpha: 1.0 },
                toolbar_bar: BoxStyle { hue: 218.9026, sat: 0.5861495, light: 0.87518036, alpha: 1.0 },
                selected_bg: BoxStyle { hue: 212.0, sat: 0.30612254, light: 0.9039216, alpha: 1.0 },
                copied: BoxStyle { hue: 221.0, sat: 0.83, light: 0.53, alpha: 1.0 },
                attach: BoxStyle { hue: 221.0, sat: 0.83, light: 0.9718, alpha: 1.0 },
                text: BoxStyle { hue: 222.22221, sat: 0.47368425, light: 0.11176471, alpha: 1.0 },
            },
            dark_colors: PageColors::dark(),
            streaming: true,
            enter_stop: false,
            stream: RiseMotion::default(),
            fast: FastMotion { on: true, ..FastMotion::default() },
            typing: RiseMotion { duration: 0.55, stagger: 0.0, shift: -1.2, rise: 0.0, scale: 1.0, blur: 4.0, ..RiseMotion::default() },
            delete: DeleteMotion::default(),
            hud: false,
            shimmer: true,
            glow_strength: 1.0,
            glow_size: 1.0,
            caret: true,
            caret_opacity: 1.0,
            caret_blink: crate::consts::CARET_BLINK_MS as f32 / 1000.0,
            avatar_border: AvatarBorder::Off,
            avatar_border_width: 1.5,
            avatar_border_opacity: 1.0,
            history_blend: false,
            history_gap_on: false,
            history_gap: 4.0,
            history_row_slide: true,
            history_pull_search: true,
            history_pull_room: true,
            history_ripple: true,
            history_entry: EntryMotion::default(),
            option_entry: EntryMotion::OPTION,
            // 与原来的加载动画（CharRiseConfig::loading）一致
            load: RiseMotion { duration: 0.7, stagger: 0.008, shift: 0.0, rise: 0.32, scale: 1.0, blur: 7.0, opacity_stop: 0.55, ..RiseMotion::default() },
            pick: RiseMotion { duration: 0.7, stagger: 0.008, shift: 0.0, rise: 0.32, scale: 1.0, blur: 7.0, opacity_stop: 0.55, ..RiseMotion::default() },
            page_alpha: 1.0,
            bg_alpha: 1.0,
            panel_alpha: 1.0,
            bar_alpha: 1.0,
            bar_glass: true,
            new_chat_alpha: 1.0,
            // 关着时各页面的颜色照旧可调，已存的自定义颜色不会被盖掉
            unified_accent: false,
            toolbar_alpha: 0.0,
            toolbar_bar_alpha: 1.0,
            selected_bg_alpha: 1.0,
            selected_bg_glass: true,
            control_glass: false,
            slider_physics: true,
            physics_speed: 1.0,
            physics_bounce: 0.6,
            hollow_switch: false,
            param_bg: false,
            // 与原来写死的 PANEL_BG_VEIL 一致
            image_veil_alpha: 0.72,
            blur_bg: true,
            blur_bg_sigma: 1.0,
            blur_dialog: false,
            blur_dialog_sigma: 8.0,
            blur_input: false,
            blur_input_sigma: 8.0,
            blur_field: false,
            blur_field_sigma: 8.0,
            blur_text: false,
            blur_text_sigma: 1.0,
            blur_mist: false,
            blur_mist_msg: false,
            sky: SkyScene::Off,
            sky_vn: true,
            sky_chat: true,
            sky_actor: 1.0,
            sky_actor_shadow: 1.3,
            sky_actor_keep: 0.3,
            sky_actor_eyes: 1.0,
            sky_rays: 2.0,
            sky_shadow: 0.0,
            sky_page: 1.0,
            sky_speed: 8.0,
            optics_halo22: true,
            optics_halo46: true,
            optics_arcs: true,
            optics_sundog: true,
            optics_sundog_ring: true,
            optics_zenith_arc: true,
            optics_horizon_arc: true,
            optics_iridescence: true,
            optics_twilight_rays: true,
            optics_noctilucent: true,
            optics_afterglow: true,
            optics_parry: true,
            optics_corona: true,
            optics_pillar: true,
            optics_rainbow: true,
            optics_earth_shadow: true,
            optics_mirage: true,
            optics_sundog120: true,
            optics_lateral: true,
            ice_random: 1.3,
            ice_plate: 1.45,
            ice_column: 1.0,
            ice_parry: 1.0,
            ice_pillar: 1.0,
            ice_plate_ratio: 0.5,
            ice_plate_tilt: 0.8,
            ice_column_ratio: 2.0,
            ice_column_tilt: 0.8,
            ice_parry_spin: 1.5,
            ice_pillar_tilt: 3.0,
            relight: false,
            relight_azimuth: 360.0,
            relight_elevation: 90.0,
            relight_warmth: 1.0,
            relight_strength: 1.0,
            relight_shadow: 2.0,
            fps_cap_on: false,
            fps_cap: 60,
            fps_unlock: false,
            toolbar_match_box: false,
            toolbar_text: 12.5,
            toolbar_gap: 2.0,
            toolbar_shadow: 0.0,
            attach_alpha: 1.0,
            pick_accent: true,
            pick_accent_alpha: 0.14,
            pick_accent_ink: true,
            main_buttons: true,
            hidden_icons: 0,
            legacy_bars: None,
        }
    }
}

impl PageSettings {
    /// 这种外观的那一套颜色
    pub(crate) fn palette(&self, dark: bool) -> &PageColors {
        if dark { &self.dark_colors } else { &self.colors }
    }

    pub(crate) fn palette_mut(&mut self, dark: bool) -> &mut PageColors {
        if dark { &mut self.dark_colors } else { &mut self.colors }
    }

    /// 从配置文件读到之后：换算旧开关，手改过的配置文件里可能是离谱的值、NaN
    pub(in crate::data) fn loaded(mut self) -> Self {
        if let Some(bars) = self.legacy_bars.take() {
            self.bright_bar = bars;
            self.gray_bar = bars;
            self.blue_ink = true;
        }
        let d = Self::default();
        let cl = |v: f32, lo: f32, hi: f32, fb: f32| if v.is_finite() { v.clamp(lo, hi) } else { fb };
        self.motion_blur_params = self.motion_blur_params.bounded();
        self.chat_blur_sigma = cl(self.chat_blur_sigma, 1.0, 60.0, d.chat_blur_sigma);
        self.vn_blur_sigma = cl(self.vn_blur_sigma, 1.0, 60.0, d.vn_blur_sigma);
        self.physics_speed = cl(self.physics_speed, 0.3, 3.0, d.physics_speed);
        self.physics_bounce = cl(self.physics_bounce, 0.0, 1.0, d.physics_bounce);
        self.scrim = cl(self.scrim, 0.0, 1.0, d.scrim);
        self.dim = cl(self.dim, 0.0, 1.0, d.dim);
        // 上限不超过切换对话时两页之间多留的距离（见 page_slide.rs 的 PAGE_GAP）
        self.shift = cl(self.shift, 0.0, 100.0, d.shift);
        self.glow_strength = cl(self.glow_strength, 0.0, 6.0, d.glow_strength);
        self.glow_size = cl(self.glow_size, 0.1, 6.0, d.glow_size);
        self.caret_opacity = cl(self.caret_opacity, 0.0, 1.0, d.caret_opacity);
        self.caret_blink = cl(self.caret_blink, 0.05, 5.0, d.caret_blink);
        self.avatar_border_width = cl(self.avatar_border_width, 0.5, 6.0, d.avatar_border_width);
        self.avatar_border_opacity = cl(self.avatar_border_opacity, 0.0, 1.0, d.avatar_border_opacity);
        self.history_gap = cl(self.history_gap, 0.0, 16.0, d.history_gap);
        self.history_entry = self.history_entry.normalized();
        self.option_entry = self.option_entry.normalized();
        self.page_alpha = cl(self.page_alpha, 0.0, 1.0, d.page_alpha);
        self.bg_alpha = cl(self.bg_alpha, 0.0, 1.0, d.bg_alpha);
        self.panel_alpha = cl(self.panel_alpha, 0.0, 1.0, d.panel_alpha);
        self.bar_alpha = cl(self.bar_alpha, 0.0, 1.0, d.bar_alpha);
        self.new_chat_alpha = cl(self.new_chat_alpha, 0.0, 1.0, d.new_chat_alpha);
        self.toolbar_alpha = cl(self.toolbar_alpha, 0.0, 1.0, d.toolbar_alpha);
        self.toolbar_bar_alpha = cl(self.toolbar_bar_alpha, 0.0, 1.0, d.toolbar_bar_alpha);
        self.selected_bg_alpha = cl(self.selected_bg_alpha, 0.0, 1.0, d.selected_bg_alpha);
        self.image_veil_alpha = cl(self.image_veil_alpha, 0.0, 1.0, d.image_veil_alpha);
        self.sky_actor = cl(self.sky_actor, 0.0, 1.0, d.sky_actor);
        self.sky_actor_shadow = cl(self.sky_actor_shadow, 0.0, 1.3, d.sky_actor_shadow);
        self.sky_actor_keep = cl(self.sky_actor_keep, 0.0, 1.0, d.sky_actor_keep);
        self.sky_actor_eyes = cl(self.sky_actor_eyes, 0.0, 1.0, d.sky_actor_eyes);
        self.sky_rays = cl(self.sky_rays, 0.0, 2.0, d.sky_rays);
        self.sky_shadow = cl(self.sky_shadow, 0.0, 2.0, d.sky_shadow);
        self.sky_page = cl(self.sky_page, 0.0, 1.0, d.sky_page);
        self.sky_speed = cl(self.sky_speed, 0.0, 8.0, d.sky_speed);
        self.relight_azimuth = cl(self.relight_azimuth, 0.0, 360.0, d.relight_azimuth);
        self.relight_elevation = cl(self.relight_elevation, 5.0, 90.0, d.relight_elevation);
        self.relight_warmth = cl(self.relight_warmth, -1.0, 1.0, d.relight_warmth);
        self.relight_strength = cl(self.relight_strength, 0.0, 1.0, d.relight_strength);
        self.relight_shadow = cl(self.relight_shadow, 0.0, 2.0, d.relight_shadow);
        self.blur_bg_sigma = cl(self.blur_bg_sigma, 1.0, 60.0, d.blur_bg_sigma);
        self.blur_dialog_sigma = cl(self.blur_dialog_sigma, 0.0, 24.0, d.blur_dialog_sigma);
        self.blur_input_sigma = cl(self.blur_input_sigma, 0.0, 24.0, d.blur_input_sigma);
        self.blur_field_sigma = cl(self.blur_field_sigma, 0.0, 24.0, d.blur_field_sigma);
        self.blur_text_sigma = cl(self.blur_text_sigma, 0.1, 6.0, d.blur_text_sigma);
        self.fps_cap = self.fps_cap.clamp(silky_flat::FRAME_CAP_RANGE.0, silky_flat::FRAME_CAP_RANGE.1);
        self.toolbar_text = cl(self.toolbar_text, 9.0, 20.0, d.toolbar_text);
        self.toolbar_gap = cl(self.toolbar_gap, 0.0, 16.0, d.toolbar_gap);
        self.toolbar_shadow = cl(self.toolbar_shadow, 0.0, 2.0, d.toolbar_shadow);
        self.attach_alpha = cl(self.attach_alpha, 0.0, 1.0, d.attach_alpha);
        self.pick_accent_alpha = cl(self.pick_accent_alpha, 0.0, 1.0, d.pick_accent_alpha);
        self
    }

    /// 交给界面运行时的帧率上限：解锁优先于限制
    pub(crate) fn frame_limit(&self) -> silky_flat::FrameLimit {
        if self.fps_unlock {
            silky_flat::FrameLimit::Unlocked
        } else if self.fps_cap_on {
            silky_flat::FrameLimit::Cap(self.fps_cap)
        } else {
            silky_flat::FrameLimit::Vsync
        }
    }
}

#[cfg(test)]
mod spring_order_tests {
    use super::*;

    #[test]
    fn motion_blur_is_opt_in_and_persists() {
        let old: PageSettings = serde_json::from_str("{}").unwrap();
        assert!(!old.motion_blur);
        assert_eq!(old.motion_blur_params, silky_flat::MotionBlur::default());
        let custom: PageSettings = serde_json::from_str(r#"{"motion_blur_params":{"blur":0,"trail":65,"trail_ms":5000}}"#).unwrap();
        let params = custom.loaded().motion_blur_params;
        assert_eq!((params.blur, params.trail, params.trail_ms, params.exposure_ms), (0., 65., 160., 18.));
        let saved = serde_json::to_string(&PageSettings { motion_blur: true, motion_blur_params: params, ..old }).unwrap();
        let loaded = serde_json::from_str::<PageSettings>(&saved).unwrap();
        assert!(loaded.motion_blur);
        assert_eq!(loaded.motion_blur_params, params);
    }

    /// 老的设置文件没有这一项、或写了认不出的值：都是三阶（与没有这个设置时一样）；二阶能读回来
    #[test]
    fn spring_order_defaults_to_third_and_reads_back_second() {
        assert_eq!(serde_json::from_str::<SpringOrder>("\"second\"").unwrap(), SpringOrder::Second);
        assert_eq!(serde_json::from_str::<SpringOrder>("\"third\"").unwrap(), SpringOrder::Third);
        assert_eq!(serde_json::from_str::<SpringOrder>("\"bogus\"").unwrap(), SpringOrder::Third);
        let page: PageSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(page.spring_order, SpringOrder::Third);
        let page: PageSettings = serde_json::from_str(&serde_json::to_string(&PageSettings { spring_order: SpringOrder::Second, ..PageSettings::default() }).unwrap()).unwrap();
        assert_eq!(page.spring_order, SpringOrder::Second);
    }

    /// 老的设置文件没有这一项：是四次；写了三次能读回来
    #[test]
    fn retarget_curve_defaults_to_quartic_and_reads_back_cubic() {
        assert_eq!(serde_json::from_str::<RetargetCurve>("\"cubic\"").unwrap(), RetargetCurve::Cubic);
        assert_eq!(serde_json::from_str::<RetargetCurve>("\"bogus\"").unwrap(), RetargetCurve::Quartic);
        let page: PageSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(page.retarget_curve, RetargetCurve::Quartic);
        let page: PageSettings = serde_json::from_str(&serde_json::to_string(&PageSettings { retarget_curve: RetargetCurve::Cubic, ..PageSettings::default() }).unwrap()).unwrap();
        assert_eq!(page.retarget_curve, RetargetCurve::Cubic);
    }
}
