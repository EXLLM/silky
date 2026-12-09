//! 自定义着色器：界面运行时（silky_flat）的渲染器可以把一段 wgpu 绘制代码放进场景（Pane::draw_custom），
//! 在它的绘制顺序上调用（silky_flat::renderer::CustomDraw）。这里是用到它的几处：
//! - rig：2D Rig 人物整个在显卡上画（形变后的网格、遮罩、混合），见 silky_rig 的 gpu.rs；
//! - backdrop：抽屉遮罩底下的背景虚化（CSS 的 backdrop-filter），模糊见 gauss；
//! - blit：把离屏纹理按矩形贴进窗口；
//! - msg_mist：只模糊消息、不模糊底下的背景图；
//! - glass：玻璃，液态玻璃是底下的画面按玻璃的形状折射、色散、加高光与投影，毛玻璃是模糊后透出来；
//! - sky：天空背景，以及它照到人物和页面上的光影，见 silky_sky；
//! - relight：背景图按估出的深度打光、投影（view/settings/bg_light.rs）；
//! - video：视频背景，播放线程解出的帧换进贴图贴满（见 video.rs）。
//!
//! 逐字入场的模糊不在这里：模糊的字形要从字形贴图集里取，是渲染器自己的图元（Pane::draw_glyph_moving）

mod backdrop;
mod blit;
pub(crate) mod fluid;
mod gauss;
mod glass;
mod glass_optics;
pub(crate) mod ink;
mod msg_mist;
pub(crate) mod pace;
mod polar_optics;
pub(crate) mod polar_touch;
mod relight;
mod rig;
mod sky;
mod video;

use std::sync::Arc;

use silky_flat::{wgpu, Hsl, Pane, Px, Rect, Point, Size, Srgba};

use crate::consts::CARET_W;

use crate::data::store::{GlassSettings, GlassTune, Material, Surface};

pub(crate) use backdrop::Backdrop;
pub(crate) use glass::{GlassDraw, GlassShape, GlassSlice, Slices, GLASS_MARGIN};
pub(crate) use msg_mist::MsgMist;
pub(crate) use relight::{RelightDraw, RelightHost};
pub(crate) use rig::{RigDraw, STAGE_MARGIN};
pub(crate) use sky::{replay_every as sky_replay_every, ActorLighting, LitActor, LitPicture, PageLightDraw, SkyHost, SpriteArt};
pub(crate) use video::{VideoDraw, VideoHost};

/// 第一帧就要用的管线（输入框上方的雾）、打开抽屉时要用的玻璃：显卡一连上就在后台线程建好，不在画的时候临时编译
pub(crate) fn warm_up(device: &Arc<wgpu::Device>, target: wgpu::TextureFormat, scratch: wgpu::TextureFormat) {
    silky_flat::renderer::both(|| gauss::warm_up(device, scratch), || silky_flat::renderer::both(|| blit::warm_up(device, target), || glass::warm_up(device, target)));
}

/// 玻璃能不能画：要拷贝窗口画面（部分 GL 环境不行，见 silky_flat::renderer::backdrop_supported），
/// 不能时调用方照旧画实色的底
pub(crate) fn glass_supported() -> bool {
    silky_flat::renderer::backdrop_supported()
}

/// 一块玻璃的样子
#[derive(Clone, Copy)]
pub(crate) struct GlassLook {
    settings: GlassSettings,
    tune: GlassTune,
    material: Material,
    dark: f32,
    shadow: f32,
    tint: Option<([f32; 3], f32)>,
    /// 玻璃上的字的颜色：液态玻璃按它保证易读（见 GlassDraw::ink）
    ink: Option<[f32; 3]>,
    /// 玻璃和页面之间盖着随抽屉进度变化的遮罩时，按它逐帧求揭掉多少（见 unveil_with）
    unveil_by: Option<crate::view::widgets::depth::DrawerCurve>,
    /// 不起涟漪（见 fluid::register）
    still: bool,
}

impl GlassLook {
    /// 这块界面此刻的玻璃；总开关关了、它选的是实色、这台设备画不了时为 None，调用方照旧画实色的底
    pub(crate) fn of(settings: &GlassSettings, surface: Surface) -> Option<Self> {
        Self::with(&settings.lit(surface), settings.surfaces.tune(surface), settings.surfaces.get(surface))
    }

    /// 指定材质与通用参数的玻璃（头像边框这类不在 Surface 里的用它）
    pub(crate) fn with(settings: &GlassSettings, tune: GlassTune, material: Material) -> Option<Self> {
        // 底色的深浅默认按此刻的外观，铺在对话框这类自己有颜色的东西上时调用方再按它定（见 dark）
        let dark = if crate::theme::dark() { 1.0 } else { 0.0 };
        // 液态、光学开着偏振时画成偏振的那种
        let material = settings.effective(material);
        (settings.enabled && material != Material::Solid && glass_supported()).then_some(Self { settings: *settings, tune, material, dark, shadow: 1.0, tint: None, ink: None, unveil_by: None, still: false })
    }

    /// 模糊的框（页面自定义 → 模糊）：透出的画面按 sigma（逻辑像素）模糊。与液态玻璃的总开关无关，只看这一块的材质：
    /// 毛玻璃用 sigma 作模糊，液态玻璃用 sigma 作磨砂（先模糊再折射），实色的框换成毛玻璃
    pub(crate) fn blurred(settings: &GlassSettings, surface: Surface, sigma: f32) -> Option<Self> {
        let material = match settings.surfaces.get(surface) {
            Material::Solid => Material::Frost,
            m => m,
        };
        let (frost, blur) = match material {
            m if m.clear() => (sigma, settings.blur),
            _ => (settings.frost, sigma),
        };
        let s = GlassSettings { enabled: true, frost, blur, ..settings.lit(surface) };
        Self::with(&s, settings.surfaces.tune(surface), material)
    }

    /// 液态玻璃：纯透明，它上面的字按页面的颜色取，不按对话框的颜色
    pub(crate) fn clear(&self) -> bool {
        self.material.clear()
    }

    /// 玻璃所在的底色有多深（0..1，见 GlassDraw）
    pub(crate) fn dark(self, k: f32) -> Self {
        Self { dark: k, ..self }
    }

    /// 同一次绘制里几块形状的融合半径（逻辑像素），不按设置里的（消息框分裂出的水滴，见 view/chat/render/goo.rs）
    pub(crate) fn merge(self, k: f32) -> Self {
        Self { settings: GlassSettings { merge: k.max(0.0), ..self.settings }, ..self }
    }

    /// 从这块玻璃的样子渐渐变成 to 的（消息框分裂出的水滴流开成工具栏时，见 view/chat/render/parts.rs 的 BarFill）：
    /// 着色在 OKLab 里按预乘的浓度插值（浓的那头的颜色占得多，中途不发灰），字色、深浅、投影、各块自己的透明度与着色浓度、
    /// 光照方向与高光强度按 m（0..1）插值；材质与其余参数过半时换成 to 的——材质不同时调用方改成两层淡变（见 same_material）
    pub(crate) fn toward(self, to: &Self, m: f32) -> Self {
        let m = m.clamp(0.0, 1.0);
        let lerp = |a: f32, b: f32| a + (b - a) * m;
        let rgb = |a: [f32; 3], b: [f32; 3]| [lerp(a[0], b[0]), lerp(a[1], b[1]), lerp(a[2], b[2])];
        // 没有着色的那头当作同一个颜色、浓度为 0
        let tint = match (self.tint, to.tint) {
            (None, None) => None,
            (a, b) => {
                let (a, b) = (a.or(b.map(|(c, _)| (c, 0.0))), b.or(a.map(|(c, _)| (c, 0.0))));
                let hsl = |(c, k): ([f32; 3], f32)| silky_flat::Hsl::from(Srgba { r: c[0], g: c[1], b: c[2], a: k });
                let c = Srgba::from(silky_flat::mix_oklab(hsl(a.unwrap()), hsl(b.unwrap()), m));
                Some(([c.r, c.g, c.b], c.a))
            }
        };
        let ink = match (self.ink, to.ink) {
            (Some(a), Some(b)) => Some(rgb(a, b)),
            (a, b) => if m < 0.5 { a } else { b },
        };
        let base = if m < 0.5 { self } else { *to };
        // 投影开关折进投影强度里：一头关着时从 0 渐渐长出来
        let on = |t: &GlassTune| f32::from(u8::from(t.shadow_on));
        let (a, b) = (&self.tune, &to.tune);
        let tune = GlassTune {
            opacity: lerp(a.opacity, b.opacity),
            veil: lerp(a.veil, b.veil),
            shadow_on: a.shadow_on || b.shadow_on,
            shadow: lerp(a.shadow * on(a), b.shadow * on(b)),
            ..base.tune
        };
        let shadow = lerp(self.shadow * on(a), to.shadow * on(b));
        // 光照方向走近的那边
        let turn = (to.settings.light - self.settings.light + 540.0).rem_euclid(360.0) - 180.0;
        let settings = GlassSettings { light: self.settings.light + turn * m, specular: lerp(self.settings.specular, to.settings.specular), ..base.settings };
        Self { settings, tune, tint, ink, dark: lerp(self.dark, to.dark), shadow, ..base }
    }

    /// 着色的颜色在 OKLab 里往 to 的走 m，浓度不变（一头没有着色时不动）：样子只往 to 走几成、颜色却要整个换过去时用（见 BarFill）
    pub(crate) fn hue_toward(self, to: &Self, m: f32) -> Self {
        let tint = match (self.tint, to.tint) {
            (Some((a, k)), Some((b, _))) => {
                let hsl = |c: [f32; 3]| silky_flat::Hsl::from(Srgba { r: c[0], g: c[1], b: c[2], a: 1.0 });
                let c = Srgba::from(silky_flat::mix_oklab(hsl(a), hsl(b), m));
                Some(([c.r, c.g, c.b], k))
            }
            (a, _) => a,
        };
        Self { tint, ..self }
    }

    /// 两块玻璃是同一种材质（toward 能连续地插值过去）
    pub(crate) fn same_material(&self, other: &Self) -> bool {
        self.material == other.material
    }

    /// 这块玻璃大约盖住底下的几成（各块自己的透明度）：与别的层叠着淡变时用（见 BarFill）
    pub(crate) fn cover(&self) -> f32 {
        self.tune.opacity.clamp(0.0, 1.0)
    }

    /// 投影强度的倍数
    pub(crate) fn shadow(self, k: f32) -> Self {
        Self { shadow: k, ..self }
    }

    /// 不起水波涟漪（对话管理的项目水波涟漪关着时）
    pub(crate) fn still(self, on: bool) -> Self {
        Self { still: on, ..self }
    }

    /// 玻璃和页面之间盖着遮罩时（抽屉底下的景深，见 Depth::unveil）：透明的玻璃透出遮罩底下的页面。
    /// 毛玻璃透出遮罩之后的画面。遮罩跟随抽屉的进度曲线，重放场景时也按时间求值。
    pub(crate) fn unveil_with(self, curve: crate::view::widgets::depth::DrawerCurve) -> Self {
        Self { unveil_by: if self.material.clear() { Some(curve) } else { self.unveil_by }, ..self }
    }

    /// 玻璃上放着这种颜色的字：液态玻璃在透出的画面与它太接近的地方局部压光
    pub(crate) fn ink(self, c: silky_flat::Hsl) -> Self {
        let c = Srgba::from(c);
        Self { ink: Some([c.r, c.g, c.b]), ..self }
    }

    /// 按这个颜色着色（对话框的颜色），它的透明度折进着色的浓度
    pub(crate) fn tint(self, c: silky_flat::Hsl) -> Self {
        let c = Srgba::from(c);
        Self { tint: Some(([c.r, c.g, c.b], c.a)), ..self }
    }
}

/// 在 paint 阶段画几块玻璃，outer 是它们连同四周 GLASS_MARGIN 的范围
pub(crate) fn paint_glass(pane: &mut Pane, look: GlassLook, outer: Rect<Px>, shapes: Vec<GlassShape>) {
    // 光学玻璃的投影、焦散按布光落得更远（低的柔光箱往背光那边拖二百多个像素）：图层按它的影响范围铺开（见 glass::optic_reach）
    let outer = if matches!(look.material, Material::Optic | Material::Polar) { optic_outer(&look.settings.seen_as(look.material), outer, &shapes) } else { outer };
    let polar = look.material.polarized();
    let draw = GlassDraw::new(look.settings, look.tune, look.dark, shapes, pane.scale_factor()).material(look.material).tint(look.tint).ink(look.ink).shadow(look.shadow).unveil_by(look.unveil_by).still(look.still);
    pane.draw_custom(outer, Arc::new(draw));
    fluid::keep_frames(pane);
    if polar {
        polar_touch::keep_frames(pane);
    }
}

/// 光学玻璃的图层：outer 与各块形状按影响范围伸出去的那块合起来
fn optic_outer(settings: &GlassSettings, outer: Rect<Px>, shapes: &[GlassShape]) -> Rect<Px> {
    let Some(bounds) = shapes.iter().map(|g| g.bounds).reduce(|a, b| a.union(&b)) else { return outer;
    };
    let [l, t, r, b] = glass::optic_reach(settings, shapes);
    let reach = Rect::new(Point::new(bounds.x - Px(l), bounds.y - Px(t)), Size::new(bounds.width + Px(l + r), bounds.height + Px(t + b)));
    outer.union(&reach)
}

/// 在 paint 阶段画 rect 上的几块玻璃，图层四周各伸出 GLASS_MARGIN（投影与折射要用到外面的画面）
pub(crate) fn paint_glass_over(pane: &mut Pane, look: GlassLook, rect: Rect<Px>, shapes: impl FnOnce(Rect<Px>) -> Vec<GlassShape>) {
    let m = Px(GLASS_MARGIN);
    let outer = Rect::new(Point::new(rect.x - m, rect.y - m), Size::new(rect.width + m * 2.0, rect.height + m * 2.0));
    paint_glass(pane, look, outer, shapes(rect));
}

/// 在 paint 阶段铺一块玻璃（圆角矩形 rect，上面要放文字）：四周留出投影与折射的空间
pub(crate) fn paint_glass_fill(pane: &mut Pane, look: GlassLook, rect: Rect<Px>, radius: f32) {
    let m = Px(GLASS_MARGIN);
    let outer = Rect::new(Point::new(rect.x - m, rect.y - m), Size::new(rect.width + m * 2.0, rect.height + m * 2.0));
    let inner = Rect::new(Point::new(outer.x + m, outer.y + m), Size::new(outer.width - m * 2.0, outer.height - m * 2.0));
    paint_glass(pane, look, outer, vec![GlassShape::new(inner, radius).legible(1.0)]);
}

/// 一块玻璃切成几条画在 area 里（见 GlassSlice）：slices 按画出这一帧之后过了多久求（见 Slices）
pub(crate) fn paint_glass_slices(pane: &mut Pane, look: GlassLook, area: Rect<Px>, shape: GlassShape, slices: Slices) {
    let draw = GlassDraw::new(look.settings, look.tune, look.dark, vec![shape], pane.scale_factor()).material(look.material).tint(look.tint).ink(look.ink).shadow(look.shadow).unveil_by(look.unveil_by).still(look.still).slices(slices);
    pane.draw_custom(area, Arc::new(draw));
    fluid::keep_frames(pane);
}

/// 一圈玻璃边框：沿圆角矩形 rect 的轮廓，宽 width（逻辑像素）。颜色用 GlassLook::tint 设。没有投影，否则框里会压暗
pub(crate) fn paint_glass_ring(pane: &mut Pane, look: GlassLook, rect: Rect<Px>, radius: f32, width: f32) {
    let m = Px(GLASS_MARGIN);
    let outer = Rect::new(Point::new(rect.x - m, rect.y - m), Size::new(rect.width + m * 2.0, rect.height + m * 2.0));
    paint_glass(pane, look.shadow(0.0), outer, vec![GlassShape::new(rect, radius).ring(width)]);
}

/// 在 paint 阶段直接画一块玻璃（圆角矩形 rect，圆角 radius，倒角 bevel 倍）：颜色 color 着色到底（不看它的透明度），
/// alpha 为此刻的不透明度（闪烁、光标透明度之类）。玻璃的图层按矩形四周各伸出 GLASS_MARGIN 铺出来
pub(crate) fn paint_glass_rect(pane: &mut Pane, look: GlassLook, rect: Rect<Px>, radius: f32, bevel: f32, color: Hsl, alpha: f32) {
    let m = Px(GLASS_MARGIN);
    let outer = Rect::new(Point::new(rect.x - m, rect.y - m), Size::new(rect.width + m * 2.0, rect.height + m * 2.0));
    let c = Srgba::from(Hsl { a: 1.0, ..color });
    let draw = GlassDraw::new(look.settings, look.tune, look.dark, vec![GlassShape::new(rect, radius).bevel(bevel)], pane.scale_factor())
        .material(look.material)
        // 颜色的透明度是着色的浓淡：调成 0 是不着色的透明玻璃，玻璃本身照样在（显不显、多显由 alpha 管）
        .tint(Some(([c.r, c.g, c.b], color.a.clamp(0.0, 1.0))))
        .shadow(0.0)
        .unveil_by(look.unveil_by).still(look.still)
        .alpha(alpha);
    pane.draw_custom(outer, Arc::new(draw));
    fluid::keep_frames(pane);
}

/// 一根玻璃光标（见 view/widgets/caret.rs）：细线的圆头，倒角收小，免得整根都在倒角里
pub(crate) fn paint_glass_bar(pane: &mut Pane, look: GlassLook, bar: Rect<Px>, color: Hsl, alpha: f32) {
    paint_glass_rect(pane, look, bar, CARET_W * 0.5, 0.25, color, alpha);
}

/// 一段可以画在指定区域的自定义绘制。
#[derive(Clone)]
pub(crate) struct Custom(Arc<dyn silky_flat::renderer::CustomDraw>);

impl Custom {
    pub(crate) fn new(draw: Arc<dyn silky_flat::renderer::CustomDraw>) -> Self {
        Self(draw)
    }

    /// 在 paint 阶段直接画在 b 上
    pub(crate) fn paint(&self, b: Rect<Px>, pane: &mut Pane) {
        pane.draw_custom(b, self.0.clone());
    }
}
