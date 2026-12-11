use std::cell::Cell;

use silky_flat::*;

use crate::consts::{CARET_GLOW_CEIL, CARET_GLOW_FLOOR, CARET_TINT_BOOST, GLOW_ALPHA};
use crate::data::store::{Appearance, BoxStyle, GlassSettings, PageColors, PageSettings, RiseMotion, Surface};
use crate::gpu::GlassLook;
use crate::util::{alpha_linear, mix, smootherstep};
use silky_flat::rise::CharRiseConfig;

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub(crate) bg: Hsl,
    pub(crate) panel: Hsl,
    pub(crate) line: Hsl,
    pub(crate) head: Hsl,
    pub(crate) user_fg: Hsl,
    pub(crate) bot_fg: Hsl,
    pub(crate) input_bg: Hsl,
    pub(crate) input_bd: Hsl,
    pub(crate) text: Hsl,
    pub(crate) accent: Hsl,
    pub(crate) selection: Hsl,
    /// 选中的文字变成的颜色（见 silky_flat 的 rise/select.rs）
    pub(crate) selected: Hsl,
    pub(crate) danger: Hsl,
    /// 次要文字（说明、时间）
    pub(crate) muted: Hsl,
    /// 悬停 / 选中行的底色，思考过程胶囊、代码块的浅灰底
    pub(crate) hover: Hsl,
    /// 输入框的辉光与文字光标
    pub(crate) glow: Hsl,
    pub(crate) caret: Hsl,
    /// 亮条的底色（不含透明度，见 bright_fill）
    pub(crate) bar: Hsl,
    /// 对话管理里“新建对话”的底色（不含透明度，见 history_panel）
    pub(crate) new_chat: Hsl,
    /// 图片上盖的一层颜色（不含透明度，见 root.rs 的图片遮罩）
    pub(crate) image: Hsl,
    /// 消息工具栏的底色（不含透明度）
    pub(crate) toolbar: Hsl,
    /// 工具栏里光标所在按钮底下的小圆形亮条（不含透明度）
    pub(crate) toolbar_bar: Hsl,
    /// 头像的边框（不含透明度，见 profile.rs）
    pub(crate) avatar: Hsl,
    /// 选中项底下的灰条（选中背景）的颜色（不含透明度，见 selected_bg_fill）
    pub(crate) selected_bg: Hsl,
    /// 复制后文字变成的颜色（见 text/flash.rs）
    pub(crate) copied: Hsl,
    /// 附件卡片的底色（不含透明度，见 attach_card.rs）
    pub(crate) attach: Hsl,
    /// 深色外观
    pub(crate) dark: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

impl Theme {
    /// 浅色外观的默认配色
    pub(crate) fn light() -> Self {
        let blue = hsl(221.0 / 360.0, 0.83, 0.53, 1.0);
        Self {
            bg: hex_rgb(0xffffff).into(),
            panel: hex_rgb(0xffffff).into(),
            line: hex_rgb(0xe2e8f0).into(),
            head: hex_rgb(0x64748b).into(),
            user_fg: hex_rgb(0xffffff).into(),
            bot_fg: hex_rgb(0x0f172a).into(),
            input_bg: hex_rgb(0xe9edf2).into(),
            input_bd: hex_rgb(0xd4dae2).into(),
            text: hex_rgb(0x0f172a).into(),
            accent: blue,
            selection: hsl(221.0 / 360.0, 0.83, 0.53, 0.30),
            selected: blue,
            danger: hex_rgb(0xdc2626).into(),
            muted: hex_rgb(0x94a3b8).into(),
            hover: hex_rgb(0xf1f5f9).into(),
            glow: blue,
            caret: blue,
            bar: mix(hex_rgb(0xffffff).into(), blue, 0.08),
            new_chat: mix(hex_rgb(0xffffff).into(), blue, 0.08),
            image: hex_rgb(0xffffff).into(),
            toolbar: hex_rgb(0xffffff).into(),
            toolbar_bar: mix(hex_rgb(0xf1f5f9).into(), blue, 0.10),
            avatar: blue,
            selected_bg: hex_rgb(0xf1f5f9).into(),
            copied: blue,
            attach: mix(hex_rgb(0xffffff).into(), blue, 0.06),
            dark: false,
        }
    }

    /// 深色外观的默认配色：与浅色同一组石板灰，蓝色提亮一些，深底上才看得清
    pub(crate) fn dark() -> Self {
        let blue = hsl(217.0 / 360.0, 0.91, 0.60, 1.0);
        let (panel, hover): (Hsl, Hsl) = (hex_rgb(0x181b21).into(), hex_rgb(0x22262e).into());
        Self {
            bg: hex_rgb(0x111318).into(),
            panel,
            line: hex_rgb(0x2a2f38).into(),
            head: hex_rgb(0x94a3b8).into(),
            user_fg: hex_rgb(0xffffff).into(),
            bot_fg: hex_rgb(0xe2e8f0).into(),
            input_bg: hex_rgb(0x20242b).into(),
            input_bd: hex_rgb(0x363b44).into(),
            text: hex_rgb(0xe2e8f0).into(),
            accent: blue,
            selection: hsl(217.0 / 360.0, 0.91, 0.60, 0.35),
            selected: blue,
            danger: hex_rgb(0xf87171).into(),
            muted: hex_rgb(0x64748b).into(),
            hover,
            glow: blue,
            caret: blue,
            bar: mix(panel, blue, 0.12),
            new_chat: mix(panel, blue, 0.12),
            image: panel,
            toolbar: hex_rgb(0x1e222a).into(),
            toolbar_bar: mix(hover, blue, 0.14),
            avatar: blue,
            selected_bg: hover,
            copied: blue,
            attach: mix(panel, blue, 0.06),
            dark: true,
        }
    }

    /// 铺在 bg 上看得清的文字颜色与浅色文字的比重（见 text_on）。深色的字取浅色外观的正文色，浅色的字取深色外观的
    pub(crate) fn ink_on(&self, bg: Hsl) -> (Hsl, f32) {
        let (dark_ink, light_ink) = if self.dark { (Self::light().text, self.text) } else { (self.text, self.user_fg) };
        text_on(bg, self.bg, dark_ink, light_ink)
    }

    /// 回复对话框里的 Markdown：fg 为正文颜色，k 为对话框的深色程度（见 text_on）。深色的框里分隔线、底板、次要文字都换成浅色的，
    /// 浅色的框里换成深色的。此刻外观的那一头用自己的颜色（可能调过），另一头用固定的一组
    pub(crate) fn on_box(self, fg: Hsl, k: f32) -> Self {
        let on_dark = Self {
            head: hex_rgb(0xcbd5e1).into(),
            muted: hex_rgb(0xa8b3c4).into(),
            line: hsl(0.0, 0.0, 1.0, 0.2),
            hover: hsl(0.0, 0.0, 1.0, 0.1),
            input_bd: hsl(0.0, 0.0, 1.0, 0.35),
            ..self
        };
        let (lo, hi) = if self.dark { (Self::light(), self) } else { (self, on_dark) };
        Self {
            text: fg,
            head: mix(lo.head, hi.head, k),
            muted: mix(lo.muted, hi.muted, k),
            line: mix(lo.line, hi.line, k),
            hover: mix(lo.hover, hi.hover, k),
            input_bd: mix(lo.input_bd, hi.input_bd, k),
            ..self
        }
    }

    /// 视觉小说页面上的输入框（背后是纯黑或图片）：k = 0 原样，1 = 深色半透明底、浅色描边与文字
    pub(crate) fn on_backdrop(self, k: f32) -> Self {
        if k <= 0.0 {
            return self;
        }
        let glass = Srgba { r: 14.0 / 255.0, g: 14.0 / 255.0, b: 22.0 / 255.0, a: 0.62 };
        Self {
            input_bg: mix(self.input_bg, glass.into(), k),
            // 描边不透明：输入框绘制时会按辉光重设描边的 alpha
            input_bd: mix(self.input_bd, hex_rgb(0x3b3f52).into(), k),
            text: mix(self.text, hex_rgb(0xf1f5f9).into(), k),
            // 深色底上的蓝要亮一些才看得清
            selected: mix(self.selected, hex_rgb(0x8ab4ff).into(), k),
            ..self
        }
    }
}

/// 对话页的背景是天空：直接铺在页面上的字和图标（名字、顶栏、没有对话框的正文）要用浅色，这几幕的天都压得住浅色的字
pub(crate) fn chat_on_sky() -> bool {
    let p = look();
    p.sky != crate::data::store::SkyScene::Off && p.sky_chat && silky_flat::renderer::float_targets_supported()
}

/// 天空上的字
pub(crate) fn sky_ink() -> Hsl {
    hex_rgb(0xf1f5f9).into()
}

/// 铺在 bg 上看得清的文字颜色与浅色文字的比重（1 为 light）。半透明的 bg 按铺在页面底色 under 上算，
/// 深浅相近的一小段区间内两色渐变，拖滑块时文字不会一下子翻过去
pub(crate) fn text_on(bg: Hsl, under: Hsl, dark: Hsl, light: Hsl) -> (Hsl, f32) {
    let (c, u) = (Srgba::from(bg), Srgba::from(under));
    let channel = |v: f32, w: f32| {
        let v = v * c.a + w * (1.0 - c.a);
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let luminance = 0.2126 * channel(c.r, u.r) + 0.7152 * channel(c.g, u.g) + 0.0722 * channel(c.b, u.b);
    let k = smootherstep(((0.24 - luminance) / 0.08).clamp(0.0, 1.0));
    (mix(dark, light, k), k)
}

#[inline(always)]
pub(crate) fn glow_color(theme: &Theme, intensity: f32) -> Hsl {
    alpha_linear(theme.glow, GLOW_ALPHA * intensity.max(0.0) * look().glow_strength)
}

/// 页面自定义的配色换算成主题：边线这些没有单独滑块的颜色，默认时保持原样，改过后跟着最接近的那一项。
/// 统一强调色开着时，跟着强调色的那些颜色不看页面上存的值，一律由强调色算出
fn themed(p: &PageSettings, dark: bool) -> Theme {
    let (c, d, dc) = if dark { (&p.dark_colors, Theme::dark(), PageColors::dark()) } else { (&p.colors, Theme::light(), PageColors::default()) };
    // 没改过的亮条、新建对话的底色：面板色里掺多少强调色（深底上要多掺一些才看得出）
    let tint = if dark { 0.12 } else { 0.08 };
    let keep = |v: BoxStyle, dv: BoxStyle| !p.unified_accent && v != dv;
    let (line, hover, accent, text, panel) = (c.line.color(), c.hover.color(), c.accent.color(), c.text.color(), c.panel.color());
    // 浅色设置有自己的默认分隔线，与早期配置的调色板默认值不同。
    let default_line = c.line == dc.line || (!dark && c.line == PageSettings::default().colors.line);
    Theme {
        bg: c.bg.color(),
        panel,
        line,
        head: c.head.color(),
        bot_fg: text,
        // 默认输入框与页面、面板拉开色差；改过面板色时输入框仍跟着它。
        input_bg: if c.panel == dc.panel { d.input_bg } else { panel },
        input_bd: if default_line { d.input_bd } else { line },
        text,
        accent,
        selection: Hsl { a: d.selection.a, ..accent },
        selected: if keep(c.selected, dc.selected) { c.selected.color() } else { accent },
        muted: c.muted.color(),
        hover,
        glow: if keep(c.glow, dc.glow) { c.glow.color() } else { accent },
        caret: if keep(c.caret, dc.caret) { c.caret.color() } else { accent },
        bar: if keep(c.bar, dc.bar) { c.bar.color() } else { mix(panel, accent, tint) },
        new_chat: if keep(c.new_chat, dc.new_chat) { c.new_chat.color() } else { mix(panel, accent, tint) },
        image: if keep(c.image, dc.image) { c.image.color() } else { panel },
        toolbar: if keep(c.toolbar, dc.toolbar) { c.toolbar.color() } else { panel },
        toolbar_bar: if keep(c.toolbar_bar, dc.toolbar_bar) { c.toolbar_bar.color() } else { mix(hover, accent, tint + 0.02) },
        avatar: if keep(c.avatar_border, dc.avatar_border) { c.avatar_border.color() } else { accent },
        selected_bg: if keep(c.selected_bg, dc.selected_bg) { c.selected_bg.color() } else { hover },
        copied: if keep(c.copied, dc.copied) { c.copied.color() } else { accent },
        attach: if keep(c.attach, dc.attach) { c.attach.color() } else { mix(panel, accent, 0.06) },
        ..d
    }
}

/// 亮条的底色，不透明度乘上页面自定义里的亮条透明度。alpha 是动画的进度
pub(crate) fn bright_fill(theme: &Theme, alpha: f32) -> Hsl {
    alpha_linear(theme.bar, alpha * look().bar_alpha)
}

/// 同一种颜色深一截：色相、饱和度不变，亮度往下压 dl；半透明的也补上一截不透明度（盖上去才显得更深，不是更淡）
fn deepen(c: Hsl, dl: f32) -> Hsl {
    hsl(c.h, c.s, (c.l - dl).max(0.0), c.a + (1.0 - c.a) * 0.4)
}

/// 拖进输入框的设置按钮：颜色比输入框深一截，也更不透明（见 bar_drag.rs）
pub(crate) fn input_deep(theme: &Theme) -> Hsl {
    let c = deepen(theme.input_bg, 0.1);
    alpha_linear(c, c.a.max(0.7))
}

/// 亮条是玻璃时的材质：页面自定义里“亮条玻璃”打开、玻璃总开关开着且对话管理的亮条不是实色时为 Some，否则画实色的底
pub(crate) fn bar_glass() -> Option<GlassLook> {
    if look().bar_glass { GlassLook::of(&glass(), Surface::BarShine) } else { None }
}

/// 管理角色、AI 工作台、选取文字里选中项的底色与文字颜色（页面自定义的“选中强调色”）：开着时底下铺一层强调色，
/// 关着时是原来的灰底；文字按开关变成强调色或保持正文色
pub(crate) fn pick_fill(theme: &Theme) -> Hsl {
    let p = look();
    if p.pick_accent { alpha_linear(theme.accent, p.pick_accent_alpha) } else { theme.hover }
}

pub(crate) fn pick_ink(theme: &Theme) -> Hsl {
    if look().pick_accent_ink { theme.accent } else { theme.text }
}

/// 选中背景（灰条）的颜色，乘上页面自定义里的选中背景透明度
pub(crate) fn selected_bg_fill(theme: &Theme) -> Hsl {
    alpha_linear(theme.selected_bg, look().selected_bg_alpha)
}

/// 选中背景是玻璃时的材质：页面自定义里“选中背景用玻璃”打开且玻璃总开关开着，否则为 None（画实色）
pub(crate) fn selected_bg_glass() -> Option<GlassLook> {
    if look().selected_bg_glass { GlassLook::of(&glass(), Surface::BarShine) } else { None }
}

/// 控件（开关的底色与滑块、参数滑块的轨道与圆点）是玻璃时的材质：页面自定义里“控件用玻璃”打开且玻璃总开关开着
pub(crate) fn control_glass() -> Option<GlassLook> {
    if look().control_glass { GlassLook::of(&glass(), Surface::Card) } else { None }
}

thread_local! {
    /// 页面自定义。用到的地方散落在各面板里，根视图逐帧同步到这里，不逐个传
    static LOOK: Cell<PageSettings> = Cell::new(PageSettings::default());
    /// 按页面自定义的配色算好的主题，各视图 render 开头取一份
    static THEME: Cell<Theme> = Cell::new(themed(&PageSettings::default(), false));
    /// 玻璃的设置。设置输入框这类没有 store 可读的地方从这里取，根视图逐帧同步
    static GLASS: Cell<GlassSettings> = Cell::new(GlassSettings::default());
}

pub(crate) fn set_glass(glass: GlassSettings) {
    GLASS.with(|g| g.set(glass));
}

pub(crate) fn glass() -> GlassSettings {
    GLASS.with(Cell::get)
}

/// 页面自定义与此刻的外观（见 resolve_dark）。根视图逐帧调用；配色变了当场换上，没有过渡动画
pub(crate) fn set_look(look: PageSettings, dark: bool) {
    let old = LOOK.with(Cell::get);
    if old.palette(dark) != look.palette(dark) || old.unified_accent != look.unified_accent || current_theme().dark != dark {
        THEME.with(|t| t.set(themed(&look, dark)));
    }
    // 全局的文字效果（设置 → 动画 → 全局文本动画）：写表时按它给字加标记，改了的那一帧各张表都在重写
    let fx = look.text_fx();
    if silky_flat::text_fx() != fx {
        silky_flat::set_text_fx(fx);
    }
    silky_flat::set_shimmer(look.shimmer);
    LOOK.with(|l| l.set(look));
}

/// 外观此刻是不是深色：跟随系统时问平台，读不到按浅色
pub(crate) fn resolve_dark(appearance: Appearance) -> bool {
    match appearance {
        Appearance::Light => false,
        Appearance::Dark => true,
        Appearance::System => silky_flat::platform::system_dark().unwrap_or(false),
    }
}

/// 此刻是深色外观（根视图逐帧定下，见 set_look）
pub(crate) fn dark() -> bool {
    current_theme().dark
}

pub(crate) fn current_theme() -> Theme {
    THEME.with(Cell::get)
}

pub(crate) fn look() -> PageSettings {
    LOOK.with(Cell::get)
}

/// 不进任何动画积压的上限（CharRiseConfig 允许的最大值）：关掉文本过快动画时字一直按原来的间隔排队
const NO_COMPRESS: f32 = 60.0;

impl RiseMotion {
    /// 把这组参数铺到 base 上。关掉时字一到就显示，只留一个很短的时长，调度与 Markdown 装饰走同一条路
    fn apply(self, base: CharRiseConfig) -> CharRiseConfig {
        if !self.on {
            return CharRiseConfig {
                duration: 0.001,
                stagger: 0.0,
                min_stagger: 0.0,
                max_total_delay: 0.0,
                shift_em: 0.0,
                rise_em: 0.0,
                scale_from: 1.0,
                blur_from: 0.0,
                blur_reach: 0.0,
                opacity_from: 1.0,
                ..base
            };
        }
        CharRiseConfig {
            duration: self.duration,
            stagger: self.stagger,
            shift_em: self.shift,
            rise_em: self.rise,
            scale_from: self.scale,
            blur_from: self.blur,
            // 晕的上限（见 paint::motion_at）跟着模糊度走，否则往上拖滑块看不出变化
            blur_reach: if base.blur_from > 0.0 { base.blur_reach * self.blur / base.blur_from } else { base.blur_reach },
            opacity_stop: self.opacity_stop,
            opacity_from: self.opacity_from,
            ..base
        }
    }
}

/// 流式到达的文字
pub(crate) fn stream_rise() -> CharRiseConfig {
    let p = look();
    let cfg = p.stream.apply(CharRiseConfig::default());
    if !p.stream.on {
        cfg
    } else if p.fast.on {
        CharRiseConfig { max_total_delay: p.fast.max_delay, min_stagger: p.fast.min_stagger, burst_gap: p.fast.burst, ..cfg }
    } else {
        CharRiseConfig { max_total_delay: NO_COMPRESS, ..cfg }
    }
}

/// 对话加载：打开对话管理里的对话时，恢复的消息逐字出现（原来的加载动画，现在按页面自定义的参数走）
/// 文本过快时的那一套：流式输出的参数，积压的字总按“文本过快动画”压缩错峰、一齐滑入。
/// 回复底下的调用、右边的改动对照一下子就是一大段，都按它出来（与对话共用页面自定义里的参数）
pub(crate) fn fast_rise() -> CharRiseConfig {
    let p = look();
    let cfg = p.stream.apply(CharRiseConfig::default());
    if !p.stream.on {
        return cfg;
    }
    CharRiseConfig { max_total_delay: p.fast.max_delay, min_stagger: p.fast.min_stagger, burst_gap: p.fast.burst, ..cfg }
}

/// 改动里加上的行、+N 的颜色：深色外观上提亮一些
pub(crate) fn added_ink(t: &Theme) -> Hsl {
    if t.dark { hex_rgb(0x4ade80).into() } else { hex_rgb(0x16a34a).into() }
}

pub(crate) fn load_rise() -> CharRiseConfig {
    look().load.apply(CharRiseConfig::loading())
}

/// 选取消息：选取卡片里的正文逐字出现，与对话加载同一套参数，单独调
pub(crate) fn pick_rise() -> CharRiseConfig {
    look().pick.apply(CharRiseConfig::loading())
}

/// 给文字的编辑加上删除动画的参数（退场时是否倒放、倒放多快）
pub(crate) fn with_delete(cfg: CharRiseConfig) -> CharRiseConfig {
    let d = look().delete;
    CharRiseConfig { exit_anim: d.on, exit_speed: d.speed, exit_stagger: d.stagger, ..cfg }
}

/// 输入框里新打的字。关掉输入动画时只是新字不入场，删除动画仍按原来的路线倒放。
/// 字与字的间隔取流式输出的：打得快时字像常规速度的流式输出那样一个接一个出发
pub(crate) fn typing_rise(base: CharRiseConfig) -> CharRiseConfig {
    let p = look();
    with_delete(if p.typing.on { CharRiseConfig { stagger: p.stream.stagger, ..p.typing.apply(base) } } else { CharRiseConfig { instant_enter: true, ..base } })
}

/// 描边此刻的宽度（逻辑像素）
pub(crate) fn hairline_width() -> f32 {
    if look().lines { 1.0 } else { 0.0 }
}

/// 光标颜色计算：与输入框辉光共用 accent 色相与明度，乘以 CARET_TINT_BOOST 确保 2px 细线对比度
#[inline]
pub(crate) fn caret_color(theme: &Theme, glow: f32, fade: f32) -> Hsl {
    let glow = if glow.is_finite() {
        glow.clamp(CARET_GLOW_FLOOR, CARET_GLOW_CEIL)
    } else {
        1.0
    };
    let fade = if fade.is_finite() { fade.clamp(0.0, 1.0) } else { 0.0 };
    alpha_linear(theme.caret, (GLOW_ALPHA * CARET_TINT_BOOST * glow * fade * look().caret_opacity).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_light_palette_is_applied_on_startup_and_after_switching() {
        let p = PageSettings::default();
        let check_light = || {
            let t = current_theme();
            assert_eq!(t.bg, p.colors.bg.color());
            assert_eq!(t.input_bg, Theme::light().input_bg);
            assert_eq!(t.input_bd, Theme::light().input_bd);
            assert_ne!(t.input_bg, t.bg);
            assert_ne!(t.input_bg, t.panel);
        };
        set_look(p, false);
        check_light();
        set_look(p, true);
        assert_eq!(current_theme().input_bg, Theme::dark().input_bg);
        assert_ne!(current_theme().input_bg, current_theme().bg);
        set_look(p, false);
        check_light();
    }

    #[test]
    fn input_fill_respects_custom_panel_colours() {
        let mut p = PageSettings::default();
        for dark in [false, true] {
            let panel = BoxStyle::of(hex_rgb(0x8da7c2).into());
            p.palette_mut(dark).panel = panel;
            assert_eq!(themed(&p, dark).input_bg, panel.color());
        }
    }

    /// 默认的两种对话框：配色与原来完全一样
    #[test]
    fn default_boxes_keep_original_text_colours() {
        let t = Theme::default();
        let d = crate::data::store::Settings::default();
        assert_eq!(t.ink_on(d.user_style.color()), (t.text, 0.0));
        assert_eq!(t.ink_on(d.bot_style.color()), (t.bot_fg, 0.0));
    }

    /// 深色外观的两种默认对话框都是浅色的字；没调过的配色算出来就是 Theme::dark
    #[test]
    fn dark_defaults_are_light_on_dark() {
        let t = themed(&PageSettings::default(), true);
        let d = crate::data::store::Settings::default();
        assert!(t.dark);
        assert_eq!((t.bg, t.text, t.input_bg, t.input_bd, t.bar), (Theme::dark().bg, Theme::dark().text, Theme::dark().input_bg, Theme::dark().input_bd, Theme::dark().bar));
        assert_eq!(t.ink_on(d.bubble(true, true).color()), (t.text, 1.0));
        assert_eq!(t.ink_on(d.bubble(false, true).color()).1, 1.0);
        // 浅色的框：深色的字，Markdown 的次要颜色换成浅色外观的
        let white = hex_rgb(0xffffff).into();
        let (fg, k) = t.ink_on(white);
        assert_eq!((fg, k), (Theme::light().text, 0.0));
        assert_eq!(t.on_box(fg, k).muted, Theme::light().muted);
        assert_eq!(t.on_box(t.text, 1.0).muted, t.muted, "深色的框保持深色外观自己的颜色");
    }

    /// 两套配色各调各的
    #[test]
    fn palettes_are_separate() {
        let mut p = PageSettings::default();
        p.palette_mut(true).accent = crate::data::store::BoxStyle::of(hex_rgb(0x00ff00).into());
        assert_eq!(themed(&p, false).accent, Theme::light().accent);
        assert_eq!(themed(&p, true).accent, hex_rgb(0x00ff00).into());
    }

    /// 统一强调色开着时改过的颜色不再生效，跟着强调色；关掉后照旧用自己的颜色
    #[test]
    fn unified_accent_overrides_customised_colours() {
        let mut p = PageSettings::default();
        p.colors.glow = crate::data::store::BoxStyle::of(hex_rgb(0x00ff00).into());
        assert_ne!(themed(&p, false).glow, themed(&p, false).accent);
        p.unified_accent = true;
        assert_eq!(themed(&p, false).glow, themed(&p, false).accent);
    }

    #[test]
    fn text_follows_box_darkness_and_transparency() {
        let t = Theme::default();
        let black = hsl(0.0, 0.0, 0.0, 1.0);
        assert_eq!(t.ink_on(black).1, 1.0);
        // 全透明的黑框：实际看到的是白色页面
        assert_eq!(t.ink_on(alpha_linear(black, 0.0)).1, 0.0);
        // 深色外观下全透明的白框：看到的是深色页面
        assert_eq!(Theme::dark().ink_on(alpha_linear(hex_rgb(0xffffff).into(), 0.0)).1, 1.0);
    }
}
