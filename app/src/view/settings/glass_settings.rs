//! 玻璃材质的设置：设置抽屉里点一条入口进来，整页铺满窗口（平表界面，见 view/widgets），像设置抽屉那样从右边滑进来（同一条曲线、同样的条目错峰），
//! 底下的界面跟着平移、变暗、虚化。页面底下是一整面大背景（默认按 background.html 排的一页，可以导入图片看效果），
//! 上面两块液态玻璃、一块毛玻璃都能上下左右拖，液态玻璃挨近时融在一起；
//! 一侧的面板放开关、预览背景、两种材质的滑块，以及界面上每一块用什么材质。全部界面用同一份参数（见 gpu/glass.rs）。更改即时写入 Store。
//!
//! 导入的图只用来预览：不复制进数据目录、不写进设置，这次运行里记着路径，离开页面就放掉解码结果，下次进来重新读入

use std::sync::Arc;

use silky_flat::*;
use silky_flat::{block, col, cover, row, ty, Drag, DragPhase, Flat, Ink, Paint, Rest, Skin, Step, Type, Ui, ANY};

use super::settings_panel::SettingsPanel;
use crate::data::store::{Crystal, GlassSettings, GlassTune, Material, Store, Surface, UnifiedLight};
use crate::gpu::{glass_supported, paint_glass, paint_glass_fill, GlassLook, GlassShape, GLASS_MARGIN};
use crate::i18n::{t, tr, trf};
use crate::motion::spring::now;
use crate::theme::{current_theme, look};
use crate::util::alpha_linear;
use crate::view::widgets::{self, ink::*, kit::*};
use crate::view::vn::{Backdrop, Source};
use crate::view::widgets::drawer::Drawer;
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::widgets::panel_scroll::PanelScroll;
use crate::view::World;

/// 一个参数的滑块
struct Slider {
    label: &'static str,
    range: (f32, f32),
    /// 取值的台阶
    step: f32,
    /// 显示的小数位数与单位
    digits: usize,
    unit: &'static str,
    /// 通用参数（透明度、着色、投影）按界面取：at 为当前展开的那一块
    get: fn(&GlassSettings, Surface) -> f32,
    set: fn(&mut GlassSettings, Surface, f32),
}

const SLIDERS: [Slider; 30] = [
    Slider { label: t("折射率"), range: GlassSettings::IOR, step: 0.01, digits: 2, unit: "", get: |g, _| g.ior, set: |g, _, v| g.ior = v },
    Slider { label: t("色散（阿贝数，越小越强）"), range: GlassSettings::ABBE, step: 1.0, digits: 0, unit: "", get: |g, _| g.abbe, set: |g, _, v| g.abbe = v },
    Slider { label: t("厚度"), range: GlassSettings::THICKNESS, step: 1.0, digits: 0, unit: "px", get: |g, _| g.thickness, set: |g, _, v| g.thickness = v },
    Slider { label: t("倒角"), range: GlassSettings::BEVEL, step: 1.0, digits: 0, unit: "px", get: |g, _| g.bevel, set: |g, _, v| g.bevel = v },
    Slider { label: t("融合"), range: GlassSettings::MERGE, step: 1.0, digits: 0, unit: "px", get: |g, _| g.merge, set: |g, _, v| g.merge = v },
    Slider { label: t("高光"), range: GlassSettings::SPECULAR, step: 0.01, digits: 2, unit: "", get: |g, _| g.specular, set: |g, _, v| g.specular = v },
    Slider { label: t("光照方向"), range: GlassSettings::LIGHT, step: 1.0, digits: 0, unit: "°", get: |g, _| g.light, set: |g, _, v| g.light = v },
    Slider { label: t("磨砂"), range: GlassSettings::FROST, step: 0.5, digits: 1, unit: "px", get: |g, _| g.frost, set: |g, _, v| g.frost = v },
    Slider { label: t("模糊"), range: GlassSettings::BLUR, step: 0.5, digits: 1, unit: "px", get: |g, _| g.blur, set: |g, _, v| g.blur = v },
    Slider { label: t("饱和度"), range: GlassSettings::SATURATE, step: 0.01, digits: 2, unit: "", get: |g, _| g.saturate, set: |g, _, v| g.saturate = v },
    Slider { label: t("颗粒"), range: GlassSettings::GRAIN, step: 0.01, digits: 2, unit: "", get: |g, _| g.grain, set: |g, _, v| g.grain = v },
    Slider { label: t("透明度"), range: GlassTune::OPACITY, step: 0.01, digits: 2, unit: "", get: |g, s| g.surfaces.tune(s).opacity, set: |g, s, v| g.surfaces.tune_mut(s).opacity = v },
    Slider { label: t("着色浓度"), range: GlassTune::VEIL, step: 0.01, digits: 2, unit: "", get: |g, s| g.surfaces.tune(s).veil, set: |g, s, v| g.surfaces.tune_mut(s).veil = v },
    Slider { label: t("着色颜色：色相"), range: (0.0, 360.0), step: 1.0, digits: 0, unit: "°", get: |g, s| g.surfaces.tune(s).tint_or_white().hue, set: |g, s, v| g.surfaces.tune_mut(s).tint_mut().hue = v },
    Slider { label: t("着色颜色：饱和度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", get: |g, s| g.surfaces.tune(s).tint_or_white().sat, set: |g, s, v| g.surfaces.tune_mut(s).tint_mut().sat = v },
    Slider { label: t("着色颜色：明度"), range: (0.0, 1.0), step: 0.01, digits: 2, unit: "", get: |g, s| g.surfaces.tune(s).tint_or_white().light, set: |g, s, v| g.surfaces.tune_mut(s).tint_mut().light = v },
    Slider { label: t("投影强度（毛玻璃）"), range: GlassTune::SHADOW, step: 0.01, digits: 2, unit: "", get: |g, s| g.surfaces.tune(s).shadow, set: |g, s, v| g.surfaces.tune_mut(s).shadow = v },
    Slider { label: t("强度"), range: UnifiedLight::INTENSITY, step: 0.01, digits: 2, unit: "", get: |g, _| g.lights[0].intensity, set: |g, _, v| g.lights[0].intensity = v },
    Slider { label: t("位置（光源的方向）"), range: UnifiedLight::ANGLE, step: 1.0, digits: 0, unit: "°", get: |g, _| g.lights[0].angle, set: |g, _, v| g.lights[0].angle = v },
    Slider { label: t("强度"), range: UnifiedLight::INTENSITY, step: 0.01, digits: 2, unit: "", get: |g, _| g.lights[1].intensity, set: |g, _, v| g.lights[1].intensity = v },
    Slider { label: t("位置（光源的方向）"), range: UnifiedLight::ANGLE, step: 1.0, digits: 0, unit: "°", get: |g, _| g.lights[1].angle, set: |g, _, v| g.lights[1].angle = v },
    Slider { label: t("波动"), range: GlassSettings::RIPPLE, step: 0.01, digits: 2, unit: "", get: |g, _| g.ripple, set: |g, _, v| g.ripple = v },
    Slider { label: t("黏稠"), range: GlassSettings::VISCOSITY, step: 0.01, digits: 2, unit: "", get: |g, _| g.viscosity, set: |g, _, v| g.viscosity = v },
    Slider { label: t("文字易读性"), range: GlassSettings::CLARITY, step: 0.01, digits: 2, unit: "", get: |g, _| g.clarity, set: |g, _, v| g.clarity = v },
    Slider { label: t("晃动（玻璃挪动时水按惯性荡开）"), range: GlassSettings::SLOSH, step: 0.01, digits: 2, unit: "", get: |g, _| g.slosh, set: |g, _, v| g.slosh = v },
    Slider { label: t("焦散（光穿过玻璃：亮线与暗边）"), range: GlassSettings::CAUSTICS, step: 0.01, digits: 2, unit: "", get: |g, _| g.caustics, set: |g, _, v| g.caustics = v,
    },
    Slider {
        label: t("两张偏振膜的夹角"),
        range: GlassSettings::FILM_ANGLE,
        step: 1.0,
        digits: 0,
        unit: "°",
        get: |g, _| g.film_angle,
        set: |g, _, v| g.film_angle = v,
    },
    Slider {
        label: t("应力（光程差）"),
        range: GlassSettings::STRESS,
        step: 10.0,
        digits: 0,
        unit: "nm",
        get: |g, _| g.stress,
        set: |g, _, v| g.stress = v,
    },
    Slider {
        label: t("旋光（偏振面转过的角，589nm）"),
        range: GlassSettings::ROTATION,
        step: 5.0,
        digits: 0,
        unit: "°",
        get: |g, _| g.rotation,
        set: |g, _, v| g.rotation = v,
    },
    Slider {
        label: t("光轴的方向（第二个像往这边错开）"),
        range: GlassSettings::AXIS,
        step: 1.0,
        digits: 0,
        unit: "°",
        get: |g, _| g.axis,
        set: |g, _, v| g.axis = v,
    },
];
/// 液态玻璃上的字的易读性（见 GlassSettings::clarity），排在液态玻璃那一段的最后
const CLARITY_SLIDER: usize = 23;
/// 液态玻璃的焦散，排在文字易读性之后
const CAUSTICS_SLIDER: usize = 25;
/// 偏振玻璃：两张膜的夹角、应力、石英的旋光、方解石的光轴（见 polar），排在最后
const POLAR_SLIDERS: [usize; 4] = [26, 27, 28, 29];
/// 流体的滑块（波动、黏稠、晃动），流体开关管着它们（见 view）
const FLUID_SLIDERS: [usize; 3] = [21, 22, 24];
/// 统一光源的滑块：对话管理的强度、位置，设置的强度、位置（见 light）
const LIGHT_SLIDERS: usize = 17;
/// SLIDERS 里全局参数的个数，其后是各块玻璃自己的通用参数（见 tune）
const GLOBAL_SLIDERS: usize = 11;
/// 各块玻璃自己的通用参数到这里为止（之后是统一光源、流体）
const TUNE_SLIDERS: usize = LIGHT_SLIDERS;
/// SLIDERS 里液态玻璃的那一段（到磨砂为止），其后是毛玻璃
const LIQUID_SLIDERS: usize = 8;

/// 高光开关管着的滑块（高光、光照方向）：关掉时变淡。开关插在第一个前面
const HIGHLIGHT_SLIDERS: [usize; 2] = [5, 6];

/// SLIDERS[i] 是不是这个滑块
const fn slider_is(i: usize, label: &str) -> bool {
    let (a, b) = (SLIDERS[i].label.as_bytes(), label.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut k = 0;
    while k < a.len() {
        if a[k] != b[k] {
            return false;
        }
        k += 1;
    }
    true
}

// 上面的编号都是 SLIDERS 里的位置：插进、挪动一个滑块而编号没跟着改的话，各段会错开一格、调到别的参数。在这里编译不过
const _: () = assert!(
    slider_is(HIGHLIGHT_SLIDERS[0], "高光")
        && slider_is(HIGHLIGHT_SLIDERS[1], "光照方向")
        && slider_is(LIQUID_SLIDERS - 1, "磨砂")
        && slider_is(LIQUID_SLIDERS, "模糊")
        && slider_is(GLOBAL_SLIDERS - 1, "颗粒")
        && slider_is(GLOBAL_SLIDERS, "透明度")
        && slider_is(TUNE_SLIDERS - 1, "投影强度（毛玻璃）")
        && slider_is(LIGHT_SLIDERS, "强度")
        && slider_is(LIGHT_SLIDERS + 3, "位置（光源的方向）")
        && slider_is(FLUID_SLIDERS[0], "波动")
        && slider_is(FLUID_SLIDERS[1], "黏稠")
        && slider_is(FLUID_SLIDERS[2], "晃动（玻璃挪动时水按惯性荡开）")
        && slider_is(CLARITY_SLIDER, "文字易读性")
        && slider_is(CAUSTICS_SLIDER, "焦散（光穿过玻璃：亮线与暗边）")
        && slider_is(POLAR_SLIDERS[0], "两张偏振膜的夹角")
        && slider_is(POLAR_SLIDERS[1], "应力（光程差）")
        && slider_is(POLAR_SLIDERS[2], "旋光（偏振面转过的角，589nm）")
        && slider_is(POLAR_SLIDERS[3], "光轴的方向（第二个像往这边错开）")
        && POLAR_SLIDERS[3] + 1 == SLIDERS.len()
);

/// 三块玻璃：圆形透镜与胶囊（液态玻璃，圆角是高的一半）、一张毛玻璃卡片（宽、高）；窗口窄时按透镜 124px 缩小（与 liquid-glass.html 相同）
const SHAPES: [(f32, f32); 3] = [(176.0, 176.0), (260.0, 76.0), (240.0, 150.0)];
/// 其中液态玻璃的块数，毛玻璃卡片排在后面
const LIQUID_SHAPES: usize = 2;
const FROST_RADIUS: f32 = 26.0;
const SHAPES_NARROW: f32 = 124.0 / 176.0;
const NARROW_W: f32 = 720.0;
/// 倒角宽度的倍数：透镜的倒角比胶囊宽（与 liquid-glass.html 的 data-bevel 相同）
const SHAPE_BEVEL: [f32; LIQUID_SHAPES] = [2.2, 1.0];
/// 三块玻璃中心的初始位置（占舞台宽高的比例）
const SHAPES_AT: [(f32, f32); 3] = [(0.36, 0.3), (0.6, 0.68), (0.2, 0.72)];
/// 面板的宽度与离窗口边缘的间隙
const PANEL_W: f32 = 340.0;
const PANEL_INSET: f32 = 10.0;
const PANEL_PAD: f32 = 18.0;
const PANEL_RADIUS: f32 = 18.0;
/// 面板里的条目滚进视口时入场（与设置抽屉的主页相同）的等待上限
const LIST_LAG: f32 = 0.15;
/// 滑块的轨道粗细、选择条的圆角
const GROOVE_H: f32 = 4.0;
const SEG_RADIUS: f32 = 6.0;
/// 默认背景的段落（与 background.html 相同）
const SCENE_PARAS: [&str; 4] = [
    t("光从空气进入玻璃时会变慢，并朝法线方向偏折。偏折多少由折射率决定：水约 1.33，常见的冕牌玻璃约 1.52，钻石高达 2.42。"),
    t("液态玻璃的中心几乎是平的，背后的画面原样透过；起作用的是边缘那一圈倒角。曲面让每个像素的法线各不相同，背景因此被逐点拉伸、压缩，甚至翻转。"),
    t("不同波长的光折射率略有差别，这就是色散。阿贝数越低，红光和蓝光分得越开，玻璃边缘就会出现彩色镶边。"),
    t("两块玻璃靠近时，用平滑最小值合并它们的距离场，交界处会长出一道弧形的颈部，像两滴水连在一起。"),
];

/// 正在拖的东西：第几个滑块，或第几块玻璃（按下处离它中心的偏移）
#[derive(Clone, Copy)]
enum Held {
    Slider(usize),
    Shape(usize, (f32, f32)),
}

/// 默认背景用的字体：与 background.html 的三组字体对应，取本机装了的第一个（见 new 里设给引擎的顺序：界面、等宽、宋体、黑体）
#[derive(Clone)]
struct SceneFonts {
    mono: Str,
    serif: Str,
    sans: Str,
}

impl SceneFonts {
    fn pick(ts: &Typesetter) -> Self {
        let names = ts.families();
        let pick = |cands: &[&'static str]| -> Str {
            cands
                .iter()
                .find(|c| names.iter().any(|n| n.eq_ignore_ascii_case(c)))
                .map_or_else(|| ts.ui_family().into(), |c| (*c).into())
        };
        Self {
            mono: pick(&["IBM Plex Mono", "JetBrains Mono", "SF Mono", "Menlo", "Consolas", "Adwaita Mono", "DejaVu Sans Mono", "Droid Sans Mono"]),
            serif: pick(&["Noto Serif SC", "Noto Serif CJK SC", "Source Han Serif SC", "Songti SC", "STSong", "SimSun", "Noto Serif"]),
            sans: pick(&["Noto Sans SC", "Noto Sans CJK SC", "Source Han Sans SC", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei"]),
        }
    }
}

pub(crate) struct GlassPage {
    pub(in crate::view) focus: FocusKey,
    /// 整页的界面：视图写在 view，每一帧 step 先走一步
    pub(in crate::view) flat: Flat<World>,
    /// 滑入滑出与面板条目的错峰，与设置抽屉同一套（见 drawer.rs）
    drawer: Drawer,
    /// 展开了通用参数的那一块玻璃（“用在哪里”里点开）
    open: Option<Surface>,
    scroll: PanelScroll,
    drag: Option<Held>,
    /// 各块玻璃中心在舞台里的位置（占宽高的比例）
    shapes: [(f32, f32); 3],
    /// 窗口的宽高与缩放（每一帧步进时记下，视图与拖动都用它）
    room: (f32, f32, f32),
    /// 导入的图（解码好的）与淡入的进度：每一帧步进时取好，视图只读
    picture: Option<(Arc<Bitmap>, f32)>,
    /// 导入的图还留在 Backdrop 里（收起后放掉）
    lit: bool,
    image: Backdrop,
    image_path: Option<String>,
    picking: bool,
    pick_error: Option<Str>,
    _pick: Option<Task<()>>,
    /// “恢复默认”走到哪一步（见 reset_act.rs）
    pub(in crate::view) resets: super::reset_act::Resets,
}

fn snap(v: f32, s: &Slider) -> f32 {
    let (lo, hi) = s.range;
    ((v / s.step).round() * s.step).clamp(lo, hi)
}

/// 面板的位置：宽窗口靠右，窄窗口占下半部分
fn panel_place(w: f32, h: f32) -> Skin {
    if w < NARROW_W {
        block().pin(ANY, PANEL_INSET, PANEL_INSET, PANEL_INSET).h(h * 0.5 - PANEL_INSET)
    } else {
        block().pin(PANEL_INSET, PANEL_INSET, PANEL_INSET, ANY).w(PANEL_W)
    }
}

/// 窗口 w×h 里玻璃能去的舞台（窗口坐标）：宽窗口面板靠右，窄窗口面板占下半部分
fn stage_of(w: f32, h: f32) -> Rect<Px> {
    let (sw, sh) = if w < NARROW_W { (w, h * 0.5 - PANEL_INSET) } else { (w - PANEL_W - PANEL_INSET * 2.0, h) };
    Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(sw.max(1.0)), Px(sh.max(1.0))))
}

fn shape_size(i: usize, w: f32) -> (f32, f32) {
    let k = if w <= NARROW_W { SHAPES_NARROW } else { 1.0 };
    (SHAPES[i].0 * k, SHAPES[i].1 * k)
}

/// 第 i 块玻璃在舞台里的范围：中心放在 at（占宽高的比例），整块留在舞台里。w 为窗口宽
fn shape_box(stage: Rect<Px>, i: usize, at: (f32, f32), w: f32) -> Rect<Px> {
    let (sw, sh) = shape_size(i, w);
    let (tw, th) = (f32::from(stage.width), f32::from(stage.height));
    let x = (at.0 * tw - sw * 0.5).clamp(0.0, (tw - sw).max(0.0));
    let y = (at.1 * th - sh * 0.5).clamp(0.0, (th - sh).max(0.0));
    Rect::new(Point::new(stage.x + Px(x), stage.y + Px(y)), Size::new(Px(sw), Px(sh)))
}

/// 玻璃的图层（铺满页面、四周各伸出 GLASS_MARGIN）：液态玻璃的两块或毛玻璃的一块，按页面此刻的块位置画。
/// outer 是图层连同四周的范围，里面的范围就是页面
fn paint_layer(win: &mut Pane, look: GlassLook, outer: Rect<Px>, (w, h): (f32, f32), at: [(f32, f32); 3], frost: bool) {
    let m = Px(GLASS_MARGIN);
    let inner = Rect::new(Point::new(outer.x + m, outer.y + m), Size::new(outer.width - m * 2.0, outer.height - m * 2.0));
    let stage = Rect::new(inner.at(), stage_of(w, h).size());
    let shapes = if frost {
        vec![GlassShape::new(shape_box(stage, LIQUID_SHAPES, at[LIQUID_SHAPES], w), FROST_RADIUS)]
    } else {
        (0..LIQUID_SHAPES).map(|i| GlassShape::new(shape_box(stage, i, at[i], w), shape_size(i, w).1 * 0.5).bevel(SHAPE_BEVEL[i])).collect()
    };
    paint_glass(win, look, outer, shapes);
}

/// 一行字（字号 fs、行高 lh）的基线离行框顶部的距离，用来按 background.html 的基线位置排版
fn baseline(lh: f32, fs: f32) -> f32 {
    lh * 0.5 + fs * 0.38
}

/// 默认背景里的参考横线（每 24px）与底部标尺，与 background.html 的 drawScene 相同
fn paint_scene_rules(b: Rect<Px>, rule: Hsl, ink: Hsl, pane: &mut Pane) {
    let (x0, y0) = (f32::from(b.x), f32::from(b.y));
    let (w, h) = (f32::from(b.width), f32::from(b.height));
    let mut y = 24.0;
    while y < h {
        pane.draw_slab(Slab::new(Rect::new(Point::new(Px(x0), Px(y0 + y)), Size::new(Px(w), Px(1.0)))).fill(rule));
        y += 24.0;
    }
    let ry = h - 22.0;
    let mut x = 0.0;
    for i in 0.. {
        if x >= w {
            break;
        }
        let hh = if i % 10 == 0 { 12.0 } else if i % 5 == 0 { 8.0 } else { 4.0 };
        pane.draw_slab(Slab::new(Rect::new(Point::new(Px(x0 + x), Px(y0 + ry - hh)), Size::new(Px(1.0), Px(hh)))).fill(ink));
        x += 10.0;
    }
    pane.draw_slab(Slab::new(Rect::new(Point::new(Px(x0), Px(y0 + ry)), Size::new(Px(w), Px(1.0)))).fill(ink));
}

impl SettingsPanel {
    /// 设置抽屉里玻璃材质入口旁的开关状态（入口见 SettingsPanel::nav）
    pub(crate) fn glass_status(store: &Store) -> &'static str {
        if !glass_supported() {
            tr("不可用")
        } else if store.settings.glass.enabled {
            tr("已开启")
        } else {
            tr("已关闭")
        }
    }
}

impl GlassPage {
    pub(crate) fn new(ui_family: Str, fx: &mut Fx<World>) -> Self {
        let image = Backdrop::new("", fx);
        let focus = FocusKey::new();
        let inner = FocusKey::new();
        let ts = fx.typesetter().clone();
        let flat = widgets::settings_page(ui_family.clone(), view, &ts);
        let fonts = SceneFonts::pick(&ts);
        flat.stepping(step);
        // 键盘归这一页（Esc 由根视图收起）：页面里没有要接的按键
        flat.rule(Some(focus.clone()), inner, |_, _, _| false);
        flat.engine().borrow_mut().set_fonts(&[ui_family, fonts.mono, fonts.serif, fonts.sans]);
        Self {
            focus,
            flat,
            drawer: Drawer::new(),
            open: None,
            scroll: PanelScroll::new(),
            drag: None,
            shapes: SHAPES_AT,
            room: (0.0, 0.0, 1.0),
            picture: None,
            lit: false,
            image,
            image_path: None,
            picking: false,
            pick_error: None,
            _pick: None,
            resets: super::reset_act::Resets::default(),
        }
    }

    /// 画在窗口里（含滑出期间）
    pub(crate) fn visible(&self) -> bool {
        self.drawer.shown(now())
    }

    /// 完全盖住了底下的界面：根视图这时不画它们
    pub(crate) fn covered(&self) -> bool {
        self.drawer.is_open() && self.progress() >= 1.0
    }

    /// 页面此刻滑到哪了：1 为铺满窗口（按此刻求值，不留上一帧的）
    pub(crate) fn progress(&self) -> f32 {
        self.drawer.progress(now())
    }

    /// 滑入滑出的平移（从窗口右边外面到盖满，width 是窗口宽）：与工作台一样按展开的位置排版，平移交给显卡按曲线逐帧求值，
    /// 这一页不跟着逐帧重写
    pub(crate) fn slide(&self, width: f32) -> Motion {
        let tween = self.drawer.panel_tween();
        widgets::tween::motion(now(), tween.end(), move |t| Pose::new((1.0 - tween.value(t)) * width, 0.0, 1.0))
    }

    pub(crate) fn open(&mut self, fx: &mut Fx<World>) {
        self.drawer.set_open(true, now());
        self.drag = None;
        self.pick_error = None;
        self.scroll.jump_top();
        if let Some(p) = self.image_path.clone() {
            self.image.load(&p, fx);
            self.lit = true;
        }
    }

    pub(crate) fn close(&mut self) {
        self.drawer.set_open(false, now());
        self.drag = None;
    }

    /// 根视图每帧推进一次滑入滑出，返回是否还要下一帧。收完了就放掉导入的图的解码结果（下次进来再读入）
    pub(crate) fn tick(&mut self, fx: &mut Fx<World>) -> bool {
        let moving = self.drawer.sliding(now());
        if !self.visible() && std::mem::take(&mut self.lit) {
            self.image.load("", fx);
            self.picture = None;
        }
        moving
    }

    fn update_glass(store: &mut Store, f: impl FnOnce(&mut GlassSettings)) {
        store.update_section(|st| &mut st.glass, f);
    }

    /// 拖动滑块：按轨道上的位置定值（d.at 是轨道内的比例）
    fn drag_slider(&mut self, i: usize, d: Drag, store: &mut Store, fx: &Fx<World>) {
        self.drag = (d.phase != DragPhase::End).then_some(Held::Slider(i));
        World::drag_appearance(store, fx, d.phase, |st| &mut st.glass, |g| {
            let s = &SLIDERS[i];
            let v = snap(s.range.0 + (s.range.1 - s.range.0) * d.at.x.clamp(0.0, 1.0), s);
            let at = self.open.unwrap_or(Surface::Panel);
            if ((s.get)(g, at) - v).abs() > f32::EPSILON {
                (s.set)(g, at, v);
            }
        });
    }

    /// 拖动玻璃：按下时抓住的那一块（离中心的偏移不变），光标滑出它也跟手。整块留在舞台里。
    /// 拖动的事件挂在整页的一层上，d.at 是这一层里的比例，页面的范围就是窗口
    fn drag_shape(&mut self, d: Drag, store: &Store) {
        let (w, h, _) = self.room;
        let p = (d.at.x * w, d.at.y * h);
        match d.phase {
            DragPhase::Start => {
                let stage = stage_of(w, h);
                let enabled = store.settings.glass.enabled && glass_supported();
                self.drag = if enabled {
                    (0..SHAPES.len()).find_map(|i| {
                        let b = shape_box(stage, i, self.shapes[i], w);
                        b.contains(&Point::new(Px(p.0), Px(p.1))).then(|| {
                            let c = (f32::from(b.x + b.width * 0.5), f32::from(b.y + b.height * 0.5));
                            Held::Shape(i, (p.0 - c.0, p.1 - c.1))
                        })
                    })
                } else {
                    None
                };
            }
            DragPhase::Move => {
                if let Some(Held::Shape(i, grab)) = self.drag {
                    self.set_shape_at(i, p, grab);
                }
            }
            DragPhase::End => self.drag = None,
        }
    }

    /// 把第 i 块玻璃拖到光标处（减去按下时离中心的偏移），上下左右都跟手，整块留在舞台里
    fn set_shape_at(&mut self, i: usize, p: (f32, f32), grab: (f32, f32)) {
        let (w, h, _) = self.room;
        let stage = stage_of(w, h);
        let (tw, th) = (f32::from(stage.width), f32::from(stage.height));
        let (sw, sh) = shape_size(i, w);
        let mx = (p.0 - grab.0).clamp(sw * 0.5, (tw - sw * 0.5).max(sw * 0.5));
        let my = (p.1 - grab.1).clamp(sh * 0.5, (th - sh * 0.5).max(sh * 0.5));
        self.shapes[i] = (mx / tw, my / th);
    }

    /// 弹出系统的文件选择框，选中的图铺成预览背景
    fn pick_image(&mut self, fx: &mut Fx<World>) {
        if self.picking {
            return;
        }
        let picked = crate::view::pick_image(tr("预览"), fx);
        self.picking = true;
        self.pick_error = None;
        let post = fx.post();
        self._pick = Some(fx.spawn(async move {
            let r = picked.await;
            post.send(move |w: &mut World, fx| {
                let p = &mut w.glass_page;
                p.picking = false;
                match r {
                    Ok(Some(paths)) => {
                        if let Some(path) = paths.into_iter().next() {
                            let path = path.to_string_lossy().into_owned();
                            p.image.load(&path, fx);
                            p.image_path = Some(path);
                            p.lit = true;
                        }
                    }
                    Err(e) => p.pick_error = Some(trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]).into()),
                    // 取消了选择
                    _ => {}
                }
            });
        }));
    }

    fn clear_image(&mut self, fx: &mut Fx<World>) {
        self.image_path = None;
        self.lit = false;
        self.pick_error = None;
        self.image.load("", fx);
    }

    fn set_material(surface: Option<Surface>, m: Material, store: &mut Store) {
        Self::update_glass(store, |g| match surface {
            Some(s) => g.surfaces.set(s, m),
            None => Surface::ALL.into_iter().for_each(|s| g.surfaces.set(s, m)),
        });
    }

    fn toggle_open(&mut self, s: Surface) {
        self.open = if self.open == Some(s) { None } else { Some(s) };
    }
}

/// 默认背景的配色，与 background.html 的两套一致
#[derive(Clone, Copy)]
struct ScenePalette {
    bg: Hsl,
    rule: Hsl,
    ink: Hsl,
    ink2: Hsl,
    accent: Hsl,
}

impl ScenePalette {
    fn new(dark: bool) -> Self {
        if dark {
            Self { bg: hex_rgb(0x0e1316).into(), rule: alpha_linear(hex_rgb(0xdcecf0).into(), 0.06), ink: hex_rgb(0xe7eef0).into(), ink2: alpha_linear(hex_rgb(0xe7eef0).into(), 0.62), accent: hex_rgb(0x5fd6bd).into() }
        } else {
            Self { bg: hex_rgb(0xe8edef).into(), rule: alpha_linear(hex_rgb(0x10181e).into(), 0.075), ink: hex_rgb(0x0f1519).into(), ink2: alpha_linear(hex_rgb(0x0f1519).into(), 0.66), accent: hex_rgb(0x137563).into() }
        }
    }
}

/// 预览图的淡入由这一块要帧，开合由根视图推进。
fn step(w: &mut World, _: bool, fx: &mut Fx<World>) -> Step {
    let room = {
        let pane = fx.pane();
        let v = pane.view_size();
        (f32::from(v.width), f32::from(v.height), pane.scale_factor())
    };
    let p = &mut w.glass_page;
    let resized = std::mem::replace(&mut p.room, room) != room;
    let picture = if p.visible() { p.image.image(fx) } else { None };
    let changed = match (&p.picture, &picture) {
        (Some((old, a)), Some((new, b))) => !Arc::ptr_eq(old, new) || a != b,
        (old, new) => old.is_some() != new.is_some(),
    };
    p.picture = picture;
    let fading = p.picture.as_ref().is_some_and(|(_, fade)| *fade < 1.0);
    Step { rewrite: resized || changed, more: fading }
}

fn view(world: &World, ui: &mut Ui<World>) {
    let p = &world.glass_page;
    let kit = &Kit::now();
    let g = world.store.settings.glass.normalized();
    let (w, h, _) = p.room;
    let stage = stage_of(w, h);
    // 深浅按主题底色的明度判断
    let dark = current_theme().bg.l < 0.5;
    let palette = ScenePalette::new(dark);
    let scene_dark = if dark { 1.0 } else { 0.0 };
    let enabled = g.enabled && glass_supported();
    let shapes = p.shapes;
    let bg = ui.ink(palette.bg);
    let page = ui.styled(PAGE.fill(bg));
    ui.node(page, 0, |ui| {
        // 挡住底下的一切。滑入滑出的平移由根视图包在按曲线走的层里（见 slide），底下的界面跟着平移、虚化
        ui.block();
        ui.on_press(|_, _| {});
        match &p.picture {
            Some((image, fade)) => {
                let (image, fade) = (image.clone(), *fade);
                ui.draw(&COVER, 1, move |d, win| paint_cover(win, image.clone(), d.bounds, 0.0, fade));
            }
            None => scene(ui, f32::from(stage.width), h, palette),
        }
        // 玻璃：毛玻璃在下，液态（光学）玻璃在上，内容盖在它们上面
        let tuning = g.surfaces.tune(p.open.unwrap_or(Surface::Panel));
        if let Some(l) = GlassLook::with(&g, tuning, Material::Frost) {
            let (l, at) = (l.dark(scene_dark), shapes);
            ui.draw(&GLASS_LAYER, 2, move |d, win| paint_layer(win, l, d.bounds, (w, h), at, true));
        }
        // 透明的那几块：所看的那块界面（没展开时看面板）选了光学玻璃就画它，否则画液态玻璃（开着偏振的画成偏振的，见 GlassLook::with）
        let clear = match g.surfaces.get(p.open.unwrap_or(Surface::Panel)) {
            Material::Optic => Material::Optic,
            _ => Material::Liquid };
        if let Some(l) = GlassLook::with(&g, tuning, clear) {
            let (l, at) = (l.dark(scene_dark), shapes);
            ui.draw(&GLASS_LAYER, 3, move |d, win| paint_layer(win, l, d.bounds, (w, h), at, false));
        }
        // 各块玻璃的拖动：整页一层，按下时找到抓住的那一块（见 drag_shape）
        if enabled {
            ui.node(&DRAG_LAYER, 4, |ui| {
                ui.on_drag(|w, _, d| w.glass_page.drag_shape(d, &w.store));
                let ink2 = ui.ink(palette.ink2);
                for i in 0..SHAPES.len() {
                    let b = shape_box(stage, i, shapes[i], w);
                    let held = matches!(p.drag, Some(Held::Shape(d, _)) if d == i);
                    let cursor = if held { CursorKind::Grabbing } else { CursorKind::Grab };
                    let st = ui.styled(row().abs(f32::from(b.x), f32::from(b.y)).size(f32::from(b.width), f32::from(b.height)).center().middle().cursor(cursor));
                    ui.node(st, 10 + i as u64, |ui| {
                        // 只在玻璃块上接管触摸，竖着拖也跟手，面板仍可滚动。
                        ui.holds();
                        if i == LIQUID_SHAPES {
                            ui.text_ink(&PLAIN, &HANDLE_TEXT, tr("毛玻璃"), ink2);
                        }
                    });
                }
            });
        }
        // 面板：玻璃的垫在底下一层（面板要裁切滚动的内容，玻璃的折射与投影要伸出去），面板自己滚动
        let glass = GlassLook::of(&g, Surface::Panel).map(|l| l.dark(scene_dark));
        let place = panel_place(w, h);
        if let Some(l) = glass {
            let under = ui.styled(place);
            ui.draw(under, 5, move |d, win| paint_glass_fill(win, l, d.bounds, PANEL_RADIUS));
        }
        let theme = current_theme();
        let (fill, edge) = match glass {
            Some(_) => (None, alpha_linear(theme.input_bd, 0.45)),
            None => (Some(theme.panel), theme.line),
        };
        let (fill, edge) = (fill.map_or(Ink::NONE, |c| ui.ink(c)), ui.ink(edge));
        let panel = ui.styled(place.round(PANEL_RADIUS).fill(fill).border(1.0, edge).scrolls());
        ui.scroller(panel, 6, p.scroll.driver(), |ui| {
            ui.entrance(p.drawer.is_open(), entry(look().option_entry, 1.0, LIST_LAG));
            ui.node(&CONTENT, 0, |ui| panel_cards(p, &g, kit, ui));
        });
    });
}

/// 默认背景：按 background.html 排的一页（横线、标题、公式、四段正文与底部标尺），正文在舞台里居中。w 为舞台宽
fn scene(ui: &mut Ui<World>, sw: f32, h: f32, palette: ScenePalette) {
    let ScenePalette { rule, ink: ink_c, ink2: ink2_c, accent: accent_c, .. } = palette;
    // 与网页相同：正文宽 min(宽 − 48, 560)，不足 400px 时用小一号的字
    let small = (sw - 48.0).min(560.0) < 400.0;
    let (fs, lh, fs_f) = if small { (13.0, 23.0, 20.0) } else { (14.5, 26.0, 25.0) };
    let lh_f = (fs_f * 1.36_f32).round();
    let (fs_h, lh_h) = (12.0, 16.0);
    // 网页按基线摆字：标题基线下 28px 是公式的基线，再下 36px 是第一行正文的基线
    let head_h = baseline(lh_h, fs_h) + 28.0 - baseline(lh_f, fs_f);
    let formula_h = baseline(lh_f, fs_f) + 36.0 - baseline(lh, fs);
    let (accent, ink, ink2) = (ui.ink(accent_c), ui.ink(ink_c), ui.ink(ink2_c));
    ui.draw(&COVER, 1000, move |d, win| paint_scene_rules(d.bounds, rule, ink_c, win));
    // 底部标尺的数字：每 100px 一个，超出舞台的不画
    for k in 1..=40 {
        let x = k as f32 * 100.0 + 3.0;
        if x >= sw {
            break;
        }
        let st = ui.styled(block().abs(x, h - 26.0 - 12.0));
        ui.node(st, 2000 + k as u64, |ui| ui.text_ink(&PLAIN, &LABEL_TEXT, &(k * 100).to_string(), ink2));
    }
    let text = ui.styled(col().abs(0.0, 0.0).w(sw).h(h - 32.0).center().middle().pad_xy(24.0, 0.0));
    ui.node(text, 3000, |ui| {
        ui.node(&SCENE_COL, 0, |ui| {
            let head = ui.styled(block().h(head_h));
            ui.node(head, 0, |ui| ui.text_ink(&PLAIN, &HEAD_TEXT, tr("REFRACTION STUDY · 折射研究"), accent));
            let formula = ui.styled(block().h(formula_h));
            ui.node(formula, 1, |ui| ui.text_ink(&PLAIN, &FORMULA[usize::from(small)], "n₁ sin θ₁ = n₂ sin θ₂", ink));
            ui.node(&BODY_COL, 2, |ui| {
                for (i, p) in SCENE_PARAS.into_iter().enumerate() {
                    ui.node(&PLAIN, i as u64, |ui| ui.text_ink(&PLAIN, &BODY[usize::from(small)], tr(p), ink2));
                }
            });
        });
    });
}

/// 面板里的内容：标题与各张卡片
fn panel_cards(p: &GlassPage, g: &GlassSettings, kit: &Kit, ui: &mut Ui<World>) {
    header(g, kit, ui);
    background(p, kit, ui);
    surfaces(p, g, kit, ui);
    liquid(p, g, kit, ui);
    polar(p, g, kit, ui);
    frost(p, g, kit, ui);
    reset(p, kit, ui);
}

/// 标题：返回（左）与启用（右）
fn header(g: &GlassSettings, kit: &Kit, ui: &mut Ui<World>) {
    ui.node(&HEADER, 0, |ui| {
        ui.node(&BACK, 0, |ui| {
            ui.on_press(|_, fx| fx.later(|w, fx| w.close_glass(fx)));
            if icon_shown(Icon::ChevronLeft) {
                ui.icon(&BACK_ICON, Icon::ChevronLeft as u32, HEAD);
            }
            ui.text(&PLAIN, &BACK_TEXT, tr("玻璃材质"));
        });
        ui.node(&SIDE, 1, |ui| {
            ui.text(&PLAIN, &SUB, tr("启用"));
            kit.toggle(ui, g.enabled, |w, _| GlassPage::update_glass(&mut w.store, |g| g.enabled = !g.enabled));
        });
    });
}

/// 一张卡片（不带底、不带边）：dim 时整张淡下去（总开关关着）
fn card(ui: &mut Ui<World>, key: u64, dim: bool, f: impl FnOnce(&mut Ui<World>)) {
    ui.node(&CARD[usize::from(dim)], key, f);
}

/// 小标题（同一个父节点里要给不同的 key）
fn section_head(ui: &mut Ui<World>, key: u64, title: &'static str) {
    ui.text_key(&PLAIN, &SECTION_HEAD, title, key);
}

/// 预览背景：导入的图，或默认的一页；导入、恢复成默认
fn background(p: &GlassPage, kit: &Kit, ui: &mut Ui<World>) {
    let has = p.image_path.is_some();
    let (loading, failed) = match p.image.source() {
        Source::Loading => (true, None),
        Source::Failed(e) => (false, Some(e.clone())),
        _ => (false, None),
    };
    let error = p.pick_error.clone().or(failed);
    let busy = p.picking || loading;
    card(ui, 1, false, |ui| {
        kit.hover_bar(ui);
        ui.node(&SPREAD, 0, |ui| {
            ui.text(&PLAIN, &SUB, if has { tr("预览背景：导入的图片") } else { tr("预览背景：默认") });
            ui.node(&SIDE, 1, |ui| {
                if has {
                    ui.node(&PLAIN, 0, |ui| kit.pill(ui, tr("默认"), Act::Idle, |w, fx| w.glass_page.clear_image(fx)));
                }
                let (label, act) = if busy { (tr("读取中…"), Act::Busy) } else { (tr("导入图片"), Act::Idle) };
                ui.node(&PLAIN, 1, |ui| kit.pill(ui, label, act, |w, fx| w.glass_page.pick_image(fx)));
            });
        });
        if let Some(e) = error {
            ui.text(&PLAIN, &WARN, &e);
        }
    });
}

/// 用在哪里：全部一起换的一行，再是各块（点名字展开它的通用参数），再是统一光源
fn surfaces(p: &GlassPage, g: &GlassSettings, kit: &Kit, ui: &mut Ui<World>) {
    let every = Surface::ALL.map(|s| g.surfaces.get(s));
    let same = every.iter().all(|m| *m == every[0]).then_some(every[0]);
    card(ui, 2, !g.enabled, |ui| {
        kit.hover_bar(ui);
        section_head(ui, 0, tr("用在哪里"));
        material_row(p, kit, ui, 1, tr("全部"), same, None);
        if look().lines {
            ui.leaf(&RULE, 2);
        }
        for (i, s) in Surface::ALL.into_iter().enumerate() {
            let open = p.open == Some(s);
            ui.node(&SURFACE, 10 + i as u64, |ui| {
                material_row(p, kit, ui, 1, s.label(), Some(g.surfaces.get(s)), Some(s));
                // 展开的那一块：它自己的通用参数折叠展开在它的那一行下面；换一块时上一块同时收起
                ui.fold(&FOLD_8, 1, open, |ui| ui.node(&FOLDED_8, 0, |ui| tune(p, g, s, kit, ui)));
            });
        }
        section_head(ui, 20, tr("统一光源"));
        light(p, g, kit, ui, 0, tr("对话管理"), 21);
        light(p, g, kit, ui, 1, tr("设置"), 22);
    });
}

/// 一行：左边是界面的名字（surface 为 Some 时点它展开通用参数，太长时省略），右边四选一的材质。每一项一样宽，各行上下对齐。current 为 None 时（“全部”那一行，各块不一样）哪个都不亮
fn material_row(p: &GlassPage, kit: &Kit, ui: &mut Ui<World>, key: u64, label: &'static str, current: Option<Material>, surface: Option<Surface>) {
    ui.node(&MATERIAL_ROW, key, |ui| {
        match surface {
            Some(s) => {
                let open = p.open == Some(s);
                ui.node(&OPEN_LABEL, 0, |ui| {
                    ui.on_press(move |w, _| w.glass_page.toggle_open(s));
                    ui.swap_recolor(&PLAIN, &ROW_LABEL[usize::from(open)], label, open);
                    kit.chevron(ui, open);
                });
            }
            None => ui.node(&OPEN_LABEL, 0, |ui| ui.text(&PLAIN, &ROW_LABEL[0], label)),
        }
        let at = current.and_then(|m| Material::ALL.iter().position(|x| *x == m));
        ui.node(&MATERIAL_PICKS, 1, |ui| {
            let rest = Rest { at, home: true, ..Rest::default() };
            kit.list_mark(ui, rest);
            kit.list_bar(ui, rest);
            for (i, m) in Material::ALL.into_iter().enumerate() {
                ui.node(&MATERIAL_PICK, i as u64, |ui| {
                    ui.cell(SEG_RADIUS);
                    ui.on_press(move |w, _| GlassPage::set_material(surface, m, &mut w.store));
                    ui.swap_recolor(&PLAIN, &PICK_TEXT[usize::from(at == Some(i))], m.label(), at == Some(i));
                });
            }
        });
    });
}

/// 统一光源的一块：开关（关着时滑块淡掉），再是强度与位置
fn light(p: &GlassPage, g: &GlassSettings, kit: &Kit, ui: &mut Ui<World>, area: usize, title: &'static str, key: u64) {
    let on = g.lights[area].on;
    ui.node(&LIGHT[usize::from(!on)], key, |ui| {
        ui.node(&SPREAD, 0, |ui| {
            ui.text(&PLAIN, &SUB, title);
            kit.toggle(ui, on, move |w, _| GlassPage::update_glass(&mut w.store, |g| g.lights[area].on = !g.lights[area].on));
        });
        slider(p, g, Surface::Panel, kit, ui, LIGHT_SLIDERS + area * 2, false);
        slider(p, g, Surface::Panel, kit, ui, LIGHT_SLIDERS + area * 2 + 1, false);
    });
}

/// 展开的那一块玻璃自己的通用参数：投影开关，再是透明度、着色、投影强度
fn tune(p: &GlassPage, g: &GlassSettings, at: Surface, kit: &Kit, ui: &mut Ui<World>) {
    let on = g.surfaces.tune(at).shadow_on;
    ui.node(&SPREAD, 0, |ui| {
        ui.text(&PLAIN, &SUB, tr("投影开关"));
        kit.toggle(ui, on, move |w, _| {
            GlassPage::update_glass(&mut w.store, |g| {
                let t = g.surfaces.tune_mut(at);
                t.shadow_on = !t.shadow_on;
            })
        });
    });
    ui.node(&TUNE_BOX, 1, |ui| {
        for i in GLOBAL_SLIDERS..TUNE_SLIDERS {
            slider(p, g, at, kit, ui, i, false);
        }
    });
}

/// 液态玻璃：流动的水（流体）、各项折射参数，dim 时（玻璃总开关关着）整段淡下去
fn liquid(p: &GlassPage, g: &GlassSettings, kit: &Kit, ui: &mut Ui<World>) {
    card(ui, 3, !g.enabled, |ui| {
        section_head(ui, 0, tr("液态玻璃"));
        for i in 0..LIQUID_SLIDERS {
            // 高光开关插在第一个高光滑块前面
            if i == HIGHLIGHT_SLIDERS[0] {
                ui.node(&SPREAD, 100, |ui| {
                    ui.text(&PLAIN, &SUB, tr("高光（光照方向的光源）"));
                    kit.toggle(ui, g.highlight, |w, _| GlassPage::update_glass(&mut w.store, |g| g.highlight = !g.highlight));
                });
            }
            let dim = !g.highlight && HIGHLIGHT_SLIDERS.contains(&i);
            slider(p, g, Surface::Panel, kit, ui, i, dim);
        }
        slider(p, g, Surface::Panel, kit, ui, CLARITY_SLIDER, false);
        slider(p, g, Surface::Panel, kit, ui, CAUSTICS_SLIDER, false);
        ui.node(&FLUID, 200, |ui| {
            ui.node(&SPREAD, 0, |ui| {
                ui.text(&PLAIN, &SUB, tr("流体（指针划过、按下时玻璃的水面泛起涟漪）"));
                kit.toggle(ui, g.fluid, |w, _| GlassPage::update_glass(&mut w.store, |g| g.fluid = !g.fluid));
            });
            for i in FLUID_SLIDERS {
                slider(p, g, Surface::Panel, kit, ui, i, !g.fluid);
            }
        });
    });
}

/// 一个开关：标签、开着没有、拨一下改哪一项
type Switch = (&'static str, bool, fn(&mut GlassSettings));

/// 一个开关：标签、开着没有、拨一下改哪一项、淡不淡（这一项对所选的材料不起作用）
type Toggle = (&'static str, bool, fn(&mut GlassSettings), bool);

/// 偏振玻璃：材料（应力玻璃、方解石、石英）、两面的偏振膜、膜的夹角，各材料自己的参数（别的材料的那几项淡掉）。
/// 折射、倒角、焦散这些与光学玻璃共用上面液态玻璃那一段（晶体的折射率、阿贝数按真实的值，不看那两项）
fn polar(p: &GlassPage, g: &GlassSettings, kit: &Kit, ui: &mut Ui<World>) {
    card(ui, 6, !g.enabled, |ui| {
        section_head(ui, 0, tr("偏振玻璃"));
        // 液态、光学玻璃各自开不开偏振：开着时用那种材质的每一块都换成偏振的（材质里不另设一项），下面的参数两种共用
        let switches: [Switch; 2] = [
            (tr("液态玻璃换成偏振的"), g.polar_liquid, |g| g.polar_liquid = !g.polar_liquid),
            (tr("光学玻璃换成偏振的"), g.polar_optic, |g| g.polar_optic = !g.polar_optic),
        ];
        for (i, (label, on, flip)) in switches.into_iter().enumerate() {
            ui.node(&SPREAD, 80 + i as u64, |ui| {
                ui.text(&PLAIN, &SUB, label);
                kit.toggle(ui, on, move |w, _| GlassPage::update_glass(&mut w.store, flip));
            });
        }
        // 两种都没开偏振时下面的参数淡掉
        ui.node(&POLAR_REST[usize::from(!g.polar_liquid && !g.polar_optic)], 90, |ui| {
            ui.node(&MATERIAL_ROW, 90, |ui| {
                ui.node(&OPEN_LABEL, 0, |ui| ui.text(&PLAIN, &ROW_LABEL[0], tr("材料")));
                let at = Crystal::ALL.iter().position(|&c| c == g.crystal);
                ui.node(&PICKS, 1, |ui| {
                    let rest = Rest { at, home: true, ..Rest::default() };
                    kit.list_mark(ui, rest);
                    kit.list_bar(ui, rest);
                    for (i, c) in Crystal::ALL.into_iter().enumerate() {
                        ui.node(&PICK, i as u64, |ui| {
                            ui.cell(SEG_RADIUS);
                            ui.on_press(move |w, _| GlassPage::update_glass(&mut w.store, |g| g.crystal = c));
                            ui.swap_recolor(&PLAIN, &PICK_TEXT[usize::from(at == Some(i))], c.label(), at == Some(i));
                        });
                    }
                });
            });
            let stressed = g.crystal == Crystal::Stressed;
            let toggles: [Toggle; 4] = [
                (tr("底面贴偏振膜"), g.film_bottom, |g| g.film_bottom = !g.film_bottom, false),
                (tr("顶面贴偏振膜"), g.film_top, |g| g.film_top = !g.film_top, false),
                (tr("按住压出条纹"), g.press, |g| g.press = !g.press, !stressed),
                (tr("看天空、水面的偏振"), g.sky_polar, |g| g.sky_polar = !g.sky_polar, false),
            ];
            for (i, (label, on, flip, dim)) in toggles.into_iter().enumerate() {
                ui.node(&SPREAD_DIM[usize::from(dim)], 100 + i as u64, |ui| {
                    ui.text(&PLAIN, &SUB, label);
                    kit.toggle(ui, on, move |w, _| GlassPage::update_glass(&mut w.store, flip));
                });
            }
            slider(p, g, Surface::Panel, kit, ui, POLAR_SLIDERS[0], !(g.film_bottom && g.film_top));
            slider(p, g, Surface::Panel, kit, ui, POLAR_SLIDERS[1], !stressed);
            slider(p, g, Surface::Panel, kit, ui, POLAR_SLIDERS[2], g.crystal != Crystal::Quartz);
            slider(p, g, Surface::Panel, kit, ui, POLAR_SLIDERS[3], g.crystal != Crystal::Calcite);
        });
    });
}

/// 毛玻璃：模糊、饱和度、颗粒
fn frost(p: &GlassPage, g: &GlassSettings, kit: &Kit, ui: &mut Ui<World>) {
    card(ui, 4, !g.enabled, |ui| {
        section_head(ui, 0, tr("毛玻璃"));
        for i in LIQUID_SLIDERS..GLOBAL_SLIDERS {
            slider(p, g, Surface::Panel, kit, ui, i, false);
        }
    });
}

/// 底下的说明与“恢复默认”。说明里写着液态玻璃的各项是怎么起作用的
fn reset(p: &GlassPage, kit: &Kit, ui: &mut Ui<World>) {
    let note = if glass_supported() {
        tr("液态玻璃：底下的画面按折射率与厚度在倒角处折射，按阿贝数分出彩边，迎光一侧带高光；磨砂大于 0 时透出的画面先模糊。毛玻璃：底下的画面模糊后透出来，不折射、没有色散，倒角与高光同液态玻璃（折射率、阿贝数、厚度对它不起作用），盖一层着色，颜色没调过时按界面深浅取白或黑。液态玻璃没调过颜色时是纯透明的，调过颜色后按着色浓度上色。透明度、着色、投影每一块各调各的：点开“用在哪里”里的那一行。对话框的玻璃按对话框的颜色着色。文字易读性：对话框是液态玻璃时，背后的云、亮处让字看不清的地方局部压暗（深色的字则提亮），只压到字与画面的对比度够了为止，画面的细节与颜色都还在；0 为纯透明不管")
    } else {
        tr("这台设备的图形接口不能读取窗口画面，玻璃不可用，界面照旧使用实色底")
    };
    card(ui, 5, false, |ui| {
        kit.hover_bar(ui);
        ui.text(&PLAIN, &HINT, note);
        ui.node(&END, 1, |ui| {
            let (label, act) = p.resets.act("glass-reset");
            ui.node(&PLAIN, 0, |ui| {
                kit.pill(ui, label, act, |w, fx| {
                    super::reset_act::reset(w, super::reset_act::glass_home, "glass-reset", fx, |w, _| {
                        GlassPage::update_glass(&mut w.store, |g| {
                            let enabled = g.enabled;
                            *g = GlassSettings { enabled, ..GlassSettings::default() };
                        })
                    })
                })
            });
        });
    });
}

/// 一个滑块（key 为它在父节点里的编号，与参数编号相同）：dim 时淡下去
fn slider(p: &GlassPage, g: &GlassSettings, at: Surface, kit: &Kit, ui: &mut Ui<World>, i: usize, dim: bool) {
    let s = &SLIDERS[i];
    let v = (s.get)(g, at);
    let k = ((v - s.range.0) / (s.range.1 - s.range.0)).clamp(0.0, 1.0);
    let value = format!("{v:.*}{}", s.digits, s.unit);
    let slide = Slide {
        id: 0x1_0000 | i as u64,
        label: tr(s.label), value: &value, at: k, held: matches!(p.drag, Some(Held::Slider(d)) if d == i), glass: kit.control_glass() };
    ui.node(&DIMMED[usize::from(dim)], i as u64, |ui| {
        kit.slider(ui, i as u64, &slide, |ui| groove(ui, k), move |w, fx, d| w.glass_page.drag_slider(i, d, &mut w.store, fx));
    });
}

/// 滑块的轨道：到 k 为止铺强调色
fn groove(ui: &mut Ui<World>, k: f32) {
    ui.node(&GROOVE, 0, |ui| {
        let filled = ui.styled(GROOVE_FILL.w_part(k));
        ui.leaf(filled, 1);
    });
}

// —— 样式 ——

static COVER: Skin = cover();
/// 玻璃的图层：铺满页面，四周各伸出 GLASS_MARGIN
static GLASS_LAYER: Skin = block().inset(-GLASS_MARGIN);
/// 整页：铺满窗口，盖住底下的界面
static PAGE: Skin = block().full().hidden();
/// 拖动玻璃的一层：铺满页面，里面的玻璃块定位
static DRAG_LAYER: Skin = block().full().abs(0.0, 0.0);
static CONTENT: Skin = col().pad(PANEL_PAD).gap(14.0);
static HEADER: Skin = row().center().between().reveal();
static BACK: Skin = row().center().gap(4.0).h(32.0).pad_r(10.0).round(8.0).pointer().press(&PRESSED_ROW).reveal();
static BACK_ICON: Skin = block().size(18.0, 18.0).fixed();
static BACK_TEXT: Type = ty(15.0, TEXT).semibold();
static PRESSED_ROW: Paint = Paint { fill: PRESSED, ..Paint::NONE };
/// 关着的开关底下的东西淡到多少、淡下去与亮回来的时长（不是一下跳过去）
const DIM: f32 = 0.55;
const DIM_SEC: f32 = 0.32;
const DIM_EASE: Curve = Curve::new(0.33, 0.0, 0.2, 1.0);
/// 能淡下去的一块：[平常, 淡下去]，样子变了按 DIM_SEC 渐变过去
macro_rules! dims {
    ($s:expr) => {{
        const S: Skin = $s.ease_on(DIM_SEC, DIM_EASE);
        [S, S.opacity(DIM)]
    }};
}
/// 一张卡片：入场、滚进视口时整张与里面的每一行各自入场
static CARD: [Skin; 2] = dims!(col().gap(10.0).reveal().reveal_kids());
static DIMMED: [Skin; 2] = dims!(block());
/// 同 kit 的 SPREAD
static SPREAD_DIM: [Skin; 2] = dims!(row().center().between());
static SECTION_HEAD: Type = ty(13.0, TEXT).semibold();
static LIGHT: [Skin; 2] = dims!(col().gap(8.0).pad_l(10.0));
static TUNE_BOX: Skin = col().gap(8.0).pad_l(10.0);
static SURFACE: Skin = col().gap(8.0);
static FLUID: Skin = col().gap(8.0);
/// 偏振玻璃卡片里两个偏振开关下面的那些（都没开时一起淡掉）
static POLAR_REST: [Skin; 2] = dims!(col().gap(10.0));
static MATERIAL_ROW: Skin = row().center().between().gap(6.0);
static OPEN_LABEL: Skin = row().center().gap(3.0).pointer().grow().min_w(0.0);
static ROW_LABEL: [Type; 2] = [ty(11.5, MUTED).line(15.0).ellipsis(), ty(11.5, ACCENT).line(15.0).ellipsis()];
static PICKS: Skin = row().center().gap(2.0);
/// 材质那四项：各行的同一项上下对齐（选中的加粗也不挤动别的）
static MATERIAL_PICKS: Skin = row().center().gap(2.0).fixed();
static MATERIAL_PICK: Skin = row().w(46.0).h(24.0).center().middle().pointer().fixed();
static PICK: Skin = row().h(24.0).pad_xy(8.0, 0.0).center().middle().pointer();
static PICK_TEXT: [Type; 2] = [ty(11.5, HEAD).line(14.0).single(), ty(11.5, CHOSEN).line(14.0).semibold().single()];
static END: Skin = row().end();
/// 滑块的轨道：与 kit 的滑块同一高度，细的一道
static GROOVE: Skin = block().abs(0.0, 8.0).w_full().h(GROOVE_H).round(GROOVE_H * 0.5).fill(LINE);
static GROOVE_FILL: Skin = block().abs(0.0, 0.0).h_full().round(GROOVE_H * 0.5).fill(ACCENT);
static HANDLE_TEXT: Type = ty(12.5, Ink::NONE);
/// 默认背景的样式：字都是等宽、宋体、黑体中的一种（见 SceneFonts，设给引擎的顺序是界面、等宽、宋体、黑体）
const fn centered(t: Type) -> Type {
    Type { align: TextAlign::Center, ..t }
}
static LABEL_TEXT: Type = ty(10.0, Ink::NONE).line(12.0).single().family(1);
static HEAD_TEXT: Type = centered(ty(12.0, Ink::NONE).line(16.0).medium().family(1));
static FORMULA: [Type; 2] = [centered(ty(20.0, Ink::NONE).line(27.0).bold().family(2)), centered(ty(25.0, Ink::NONE).line(34.0).bold().family(2))];
static BODY: [Type; 2] = [ty(13.0, Ink::NONE).line(23.0).family(3), ty(14.5, Ink::NONE).line(26.0).family(3)];
static SCENE_COL: Skin = col().w_full().max_w(560.0);
static BODY_COL: Skin = col().gap(12.0);

#[cfg(test)]
#[path = "glass_test.rs"]
mod glass_test;
