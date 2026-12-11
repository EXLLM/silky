//! 背景虚化：CSS 的 `backdrop-filter: blur()`。画到它时，渲染器把此前画在它底下的那一块拷出来（silky_flat::renderer::custom 的 backdrop），
//! 在这里模糊（gauss.rs），再按不透明度盖回去：抽屉的遮罩底下，清晰画面与模糊画面的交叉淡化（见 view/widgets/depth.rs）。
//! 遮罩的颜色也在这里一并合成：模糊又压暗的画面只剩二三十个灰阶，先量化模糊画面、再叠一层半透明遮罩的话，
//! 两次取整叠出一块块色斑（看上去就是颗粒）。窗口目标是浮点时量化放到呈现那一步（只抖动一次），是 8 位时在这里抖动

use std::sync::{Mutex, PoisonError};

use silky_flat::renderer::{same_kind, BackdropContext, CustomDraw, DrawContext};
use silky_flat::wgpu;

use super::blit::{self, Quad};
use super::gauss;

pub(crate) struct Backdrop {
    /// 模糊的 σ（设备像素）
    sigma: f32,
    /// 盖上去的不透明度
    alpha: f32,
    /// 盖在模糊画面上的遮罩（预乘 alpha）
    tint: [f32; 4],
    /// 不透明度从这块的顶边渐变，往下这么多设备像素处全盖（见 Backdrop::rising）
    rise: Option<f32>,
    /// 只盖在一两块圆角矩形里（见 Mask）
    mask: Option<Mask>,
    group: Mutex<Option<blit::Bound>>,
}

/// 盖在哪里：一两块圆角矩形的并（窗口的设备像素 x、y、宽、高，同一个圆角）。从矩形的边往里 inset 处起整个盖上，
/// 由此往外 feather 内渐渐淡掉：inset 为 0 时往外晕开（Backdrop::masked），与 feather 相等时只在矩形里头、边上不盖
#[derive(Clone, Copy, PartialEq)]
struct Mask {
    rects: [[f32; 4]; 2],
    radius: f32,
    feather: f32,
    inset: f32,
}

impl Backdrop {
    pub(crate) fn new(sigma: f32, alpha: f32, tint: [f32; 4]) -> Self {
        Self { sigma, alpha, tint, rise: None, mask: None, group: Mutex::new(None) }
    }

    /// 自上而下由清晰过渡到模糊：不透明度从这块的顶边缓到往下 rise 个设备像素处
    pub(crate) fn rising(sigma: f32, rise: f32) -> Self {
        Self { rise: Some(rise), ..Self::new(sigma, 1.0, [0.0; 4]) }
    }
}

impl CustomDraw for Backdrop {
    fn label(&self) -> [&'static str; 3] {
        ["backdrop.prep", "backdrop.backdrop", "backdrop.draw"]
    }

    fn backdrop(&self) -> bool {
        true
    }

    fn filter_backdrop(&self, cx: &mut BackdropContext<'_>) {
        let [x, y, w, h] = cx.region;
        let tex = cx.texture.texture();
        let blurred = gauss::blur(cx.device, cx.encoder, cx.uniforms, cx.texture, [w, h], [tex.width(), tex.height()], self.sigma, cx.scratch_format);
        let quad = Quad {
            rect: [x as f32, y as f32, w as f32, h as f32],
            uv: [0.0, 0.0, blurred.uv_max[0], blurred.uv_max[1]],
            viewport: cx.info.viewport.map(|v| v as f32),
            opacity: self.alpha * cx.info.opacity,
            opaque: 1.0,
            bicubic: if blurred.upscaled { 1.0 } else { 0.0 },
            dither: if cx.info.target_format == wgpu::TextureFormat::Rgba16Float { 0.0 } else { 1.0 },
            fade: self.rise.map_or([0.0; 2], |r| [y as f32, y as f32 + r]),
            tint: self.tint.map(|v| v * cx.info.opacity),
            shade: 1.0,
            mask_radius: self.mask.map_or(0.0, |m| m.radius),
            mask_feather: self.mask.map_or(0.0, |m| m.feather),
            mask_inset: self.mask.map_or(0.0, |m| m.inset),
            mask: self.mask.map_or([0.0; 4], |m| shifted(m.rects[0], cx.info.shift)),
            mask2: self.mask.map_or([0.0; 4], |m| shifted(m.rects[1], cx.info.shift)),
        };
        let group = blit::blit(cx.device, cx.info.target_format).bind_frame(cx.uniforms, &blurred.view, quad);
        *self.group.lock().unwrap_or_else(PoisonError::into_inner) = Some(group);
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        if let Some(group) = self.group.lock().unwrap_or_else(PoisonError::into_inner).take() {
            blit::blit(cx.device, cx.info.target_format).draw(cx.pass, &group);
        }
    }

    fn unchanged(&self, last: &dyn CustomDraw, _elapsed: f64) -> bool {
        let look = |b: &Self| (b.sigma, b.alpha, b.tint, b.rise, b.mask);
        same_kind::<Self>(last).is_some_and(|l| look(l) == look(self))
    }
}

/// 遮罩的矩形（窗口的设备像素）跟着所在的动画层挪（见 PrimitiveInfo::shift）；空着的不挪
fn shifted(r: [f32; 4], [dx, dy]: [f32; 2]) -> [f32; 4] {
    if r[2] <= 0.0 || r[3] <= 0.0 {
        return r;
    }
    [r[0] + dx, r[1] + dy, r[2], r[3]]
}
