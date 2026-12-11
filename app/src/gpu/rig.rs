//! 2D Rig 人物的一次绘制：这一刻的姿势交给 silky_flat 的 wgpu 渲染器，主渲染开始前画进模型自己的离屏纹理
//! （silky_rig::GpuRenderer），轮到它时按显示框贴进窗口。
//!
//! - 超采样：离屏纹理按显示框设备像素的 SUPERSAMPLE 倍画，贴出去时每 2×2 个纹素恰好合成一个像素（双线性采样落在四个纹素的交点上）。
//!   网格没有抗锯齿，一比一画的话发丝、描边、遮罩的边是一级级台阶，人物呼吸、晃动时台阶跟着爬，看上去在抖；
//! - 亚像素位置：显示框落在小数像素上时，小数部分画进离屏纹理（取景框跟着挪），贴图本身对齐整像素，
//!   滑动时人物按亚像素平移，不必每帧重新采样贴图，也不会一个像素一个像素地跳。
//!
//! - 留边：舞台上的人物四周多画一圈（STAGE_MARGIN）。取景范围是静止姿势量出来的，动作、物理让头发、衣摆、道具伸出去的那一截
//!   要是只画到取景范围为止，就被离屏纹理的边切成一条直线；离屏纹理只画窗口里看得见的那部分，多出的边不多花多少
//!
//! 帘幕的几片各画一份同一个人物（见 vn.rs）：同一个 RigDraw 只在第一次准备时画模型，之后只是各贴一次。
//! 舞台上的人物一直用同一个 RigDraw，每帧换一次姿势（set_frame）：只有人物在动时界面不重建，上一帧的场景里抓着的就是它

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use silky_flat::renderer::{CustomDraw, DrawContext, PrepareContext, PrimitiveInfo};
use silky_rig::{GpuFrame, GpuRenderer, Rendered};

use super::blit::{self, Quad};
use super::{ActorLighting, LitActor};

/// 超采样倍数（每个方向）
const SUPERSAMPLE: u32 = 2;
/// 超采样后的离屏纹理超过这么多像素就不超采样（遮罩每层也这么大：高分屏、手机上的大立绘显存与填充开销翻四倍不划算）
const SUPERSAMPLE_MAX_PIXELS: f32 = 6.0e6;
/// 一次绘制留着的贴图绑定上限：帘幕一帧最多两片，留几个就够。缓存的视图（缩略图）会被重放很久，
/// 滚动、抽屉滑动、淡入时显示框与不透明度每帧都在变，不设限的话绑定（各带一个小缓冲）一直涨
const MAX_PAINTS: usize = 8;
/// 舞台上的人物四周多画的一圈：左、上、右、下，占人物显示框宽、高的比例。显示框（元素）按这一圈放大，人物仍画在里面原来的位置
pub(crate) const STAGE_MARGIN: [f32; 4] = [0.15, 0.08, 0.15, 0.04];
/// 显示框的位置取到这么细（每像素几份）再算整像素矩形：帘幕的两片沿不同的路径算出同一个位置，差着浮点误差，
/// 正好落在整数上时一个向下取整到上一个像素，两片的矩形就差了一个像素
const POSITION_STEPS: f32 = 256.0;
/// 受光时形体（Rig 的形体纹理、形体图、自阴影、弯曲法线）在姿势动了多少格以内不重做，只重画颜色和材质图。
/// 舞台上的 Rig 每帧都换姿势（待机动作、眨眼、呼吸、物理），原来每帧整条重做。六个模型各演 60 秒（900 像素高）：
/// 最大位移不到半格（显隐、次序、不透明度也没变）的帧，待机时 15%～92%、说话时 14%～73%；跳过时颜色与受光最多错开半格（约两个显示像素），
/// 贴图时 soft_cells 本来就有约三格的模糊。眨眼、张嘴超过半格，照样当帧重做。
/// 没有做的：
/// - 只重算动过的那块：动过的网格框起来只占人物框的 0～9%，但要往外扩环境遮蔽、身体下方遮挡的范围，再顺着光扫过阴影能投的距离，
///   分层图各级也得跟着局部更新；实测自阴影这一遍的时间远不跟面积成比例（450 像素高的格数是 900 的四分之一，只省三成），省不了多少；
/// - 隔帧重算自阴影：头发摆动时影子落后一帧、一闪一闪；
/// - 两个人物错开一帧重做（压最坏的那一帧）：多一帧的错位，整条重做在 RTX 2060 上每人只有 0.2～0.4 ms，不值
const SHAPE_EPS: f32 = 0.5;

pub(crate) struct RigDraw {
    renderer: Arc<GpuRenderer>,
    /// 用模型的第几个离屏纹理（舞台、缩略图各一个：同一帧里可能都要画）
    slot: usize,
    frame: Mutex<GpuFrame>,
    /// 画好的离屏纹理，连同画它时的取景（见 Placement）：人物滑动时取景变了，姿势没变也要重画
    rendered: Mutex<Option<(Rendered, Placement)>>,
    /// 显示框四周多出来的一圈（见 STAGE_MARGIN），缩略图没有
    margin: [f32; 4],
    /// 这一次绘制的几次贴图各自的绑定（同一份显示框、不透明度只建一次：缓存的视图每帧重放同一个绘制）
    paints: Mutex<Vec<(PaintKey, blit::Bound)>>,
    /// 焦点之外的人物调暗（见 vn_cast.rs），f32 的位
    shade: AtomicU32,
    /// 按舞台的天空或背景图的灯受光
    lit: Mutex<Option<Arc<LitActor>>>,
    /// 换过姿势、还没画（set_frame 置上，prepare 画了清掉）
    posed: AtomicBool,
    /// 上次画形体时的姿势：动得不到 SHAPE_EPS 格就不重做形体
    shaped_at: Mutex<Option<GpuFrame>>,
}

type PaintKey = [u32; 8];

/// 贴图的参数里会变的：显示框、不透明度、明暗，还有窗口大小（换算到裁剪空间要用，缩略图的显示框不变、窗口变了的时候也要重建）
fn key(info: &PrimitiveInfo, shade: u32) -> PaintKey {
    let b = info.bounds;
    let [x, y, w, h, o] = [b.x, b.y, b.width, b.height, info.opacity].map(f32::to_bits);
    [x, y, w, h, o, shade, info.viewport[0], info.viewport[1]]
}

/// 显示框盖住的整像素矩形 (x, y, w, h)，及显示框左上角在其中的小数偏移
fn pixel_box(info: &PrimitiveInfo) -> ([f32; 4], [f32; 2]) {
    let b = info.bounds;
    let snap = |v: f32| (v * POSITION_STEPS).round() / POSITION_STEPS;
    let (x, y) = (snap(b.x), snap(b.y));
    let (w, h) = (b.width.max(1.0), b.height.max(1.0));
    let (ix, iy) = (x.floor(), y.floor());
    ([ix, iy, (x + w).ceil() - ix, (y + h).ceil() - iy], [x - ix, y - iy])
}

/// 一次画进离屏纹理的取景：贴到窗口上的整像素矩形 (x, y, w, h)、人物取景框在纹理里的位置 (x, y, w, h，纹素)、纹理尺寸
#[derive(Clone, Copy, PartialEq, Debug)]
struct Placement {
    /// 未裁切且扣掉留边的角色高度（设备像素）；透射据此换算光程。
    actor_height: f32,
    rect: [f32; 4],
    frame_box: [f32; 4],
    size: [u32; 2],
}

/// 显示框（连同四周多出的 margin）这一帧怎么画：只画窗口里看得见的那块整像素矩形，人物的取景框按显示框扣掉 margin。
/// 纹素的倍数按显示框的尺寸定（不看这一帧的小数位置、露出来多少）：滑动时不在超采样与否之间来回跳。整个在窗口外时为 None
fn placement(info: &PrimitiveInfo, margin: [f32; 4], limit: f32) -> Option<Placement> {
    let (full, [fx, fy]) = pixel_box(info);
    let [vw, vh] = info.viewport.map(|v| v as f32);
    let (x0, y0) = (full[0].max(0.0), full[1].max(0.0));
    let (x1, y1) = ((full[0] + full[2]).min(vw), (full[1] + full[3]).min(vh));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (bw, bh) = (info.bounds.width.max(1.0), info.bounds.height.max(1.0));
    let ss = texel_scale(bw.ceil() + 1.0, bh.ceil() + 1.0, limit);
    let [ml, mt, mr, mb] = margin;
    let (iw, ih) = (bw / (1.0 + ml + mr), bh / (1.0 + mt + mb));
    // 人物取景框左上角离看得见的那块左上角多远（像素）
    let (ox, oy) = (full[0] + fx + iw * ml - x0, full[1] + fy + ih * mt - y0);
    let (w, h) = (x1 - x0, y1 - y0);
    Some(Placement { actor_height: ih, rect: [x0, y0, w, h], frame_box: [ox * ss, oy * ss, iw * ss, ih * ss], size: [(w * ss) as u32, (h * ss) as u32] })
}

/// 离屏纹理的纹素是显示框像素的几倍：一般 SUPERSAMPLE 倍，太大就不超采样。显示框比显卡的纹理上限还大时缩小着画：
/// 纹理尺寸被截断的话画出来的只是人物的左上一块，再被拉伸着贴满显示框
fn texel_scale(pw: f32, ph: f32, limit: f32) -> f32 {
    let n = SUPERSAMPLE as f32;
    if pw * n <= limit && ph * n <= limit && pw * ph * n * n <= SUPERSAMPLE_MAX_PIXELS {
        n
    } else {
        (limit / pw.max(ph)).min(1.0)
    }
}

impl RigDraw {
    pub(crate) fn new(renderer: Arc<GpuRenderer>, slot: usize, frame: GpuFrame) -> Self {
        Self {
            renderer, slot, frame: Mutex::new(frame), rendered: Mutex::new(None), margin: [0.0; 4], paints: Mutex::new(Vec::new()), shade: AtomicU32::new(1.0_f32.to_bits()), lit: Mutex::new(None),
            posed: AtomicBool::new(true), shaped_at: Mutex::new(None),
        }
    }

    /// 显示框四周多出 margin 这一圈（占人物宽、高的比例，见 STAGE_MARGIN）：人物画在扣掉它的那块里，伸出去的部分照样画出来
    pub(crate) fn with_margin(self, margin: [f32; 4]) -> Self {
        Self { margin, ..self }
    }

    /// 明暗：乘在颜色上，1 为原样
    pub(crate) fn set_shade(&self, shade: f32) {
        self.shade.store(shade.to_bits(), Ordering::Relaxed);
    }

    /// 按舞台的光源受光；None 为原样
    pub(crate) fn set_lighting(&self, lighting: Option<&ActorLighting>) {
        let mut lit = self.lit.lock().unwrap_or_else(PoisonError::into_inner);
        if lit.as_ref().map(|l| l.host()) != lighting {
            *lit = lighting.cloned().map(|source| Arc::new(LitActor::new(source)));
        }
    }

    /// 换一个姿势：下一次准备时重新画模型（受光时形体动得够多才重做，见 SHAPE_EPS）
    pub(crate) fn set_frame(&self, frame: GpuFrame) {
        *self.frame.lock().unwrap_or_else(PoisonError::into_inner) = frame;
        self.posed.store(true, Ordering::Relaxed);
    }
}

impl CustomDraw for RigDraw {
    fn label(&self) -> [&'static str; 3] {
        ["rig.prep", "rig.backdrop", "rig.draw"]
    }

    fn prepare(&self, cx: &mut PrepareContext<'_>) {
        let info = cx.info;
        let limit = cx.device.limits().max_texture_dimension_2d as f32;
        let Some(place) = placement(&info, self.margin, limit) else { return;
        };
        let rect = place.rect;
        let mut rendered = self.rendered.lock().unwrap_or_else(PoisonError::into_inner);
        let mut paints = self.paints.lock().unwrap_or_else(PoisonError::into_inner);
        let lit = self.lit.lock().unwrap_or_else(PoisonError::into_inner).clone();
        // 受光时顺带画出每个网格的形体（silky_rig 的 bulk.rs）：刚开始受光时上一帧画的没有形体，重画一次
        let fresh = rendered.as_ref().is_none_or(|(r, p)| !Arc::ptr_eq(&r.device, cx.device) || *p != place || (lit.is_some() && r.shape.is_none()));
        let redraw = self.posed.swap(false, Ordering::Relaxed) || fresh;
        let mut reshape = false;
        if redraw {
            // 设备换了，旧的绑定都作废。只是取景变了的留着：帘幕的另一片这一帧还要贴它，清掉的话那一片这一帧就不见了
            if rendered.as_ref().is_some_and(|(r, _)| !Arc::ptr_eq(&r.device, cx.device)) {
                paints.clear();
            }
            let frame = self.frame.lock().unwrap_or_else(PoisonError::into_inner);
            let mut shaped_at = self.shaped_at.lock().unwrap_or_else(PoisonError::into_inner);
            let [tw, th] = place.size;
            // 形体图的一格有几个纹素（取景框的纹素 / 设备像素是超采样的倍数）
            let cell = silky_sky::shape_cell([rect[2], rect[3]]) * place.frame_box[3] / place.actor_height.max(1.0);
            reshape = lit.is_some()
                && (fresh || shaped_at.as_ref().is_none_or(|base| self.renderer.shape_shift(&frame, base, place.frame_box).is_none_or(|d| d > SHAPE_EPS * cell)));
            *rendered = match (lit.is_some(), reshape) {
                (true, true) => self.renderer.render_shaped_in(cx.device, cx.queue, cx.encoder, self.slot, &frame, tw, th, place.frame_box),
                (true, false) => self.renderer.render_material_in(cx.device, cx.queue, cx.encoder, self.slot, &frame, tw, th, place.frame_box),
                (false, _) => self.renderer.render_in(cx.device, cx.queue, cx.encoder, self.slot, &frame, tw, th, place.frame_box),
            }
            .map(|r| (r, place));
            if reshape || lit.is_none() {
                *shaped_at = reshape.then(|| frame.clone());
            }
        }
        let Some((r, _)) = rendered.as_ref() else { return;
        };
        let shade = self.shade.load(Ordering::Relaxed);
        if lit.is_some_and(|l| {
            l.prepare(cx, &r.view, r.shape.as_ref(), None, r.material.as_ref(), &r.eyes, r.uv_max, reshape, rect, place.actor_height, f32::from_bits(shade))
        }) {
            return;
        }
        let k = key(&info, shade);
        if paints.iter().any(|(pk, _)| *pk == k) {
            return;
        }
        // 帘幕的另一片要是落在别的小数位置上，照样按这张纹理贴（差别不到一个像素）
        let quad = Quad {
            rect,
            uv: [0.0, 0.0, r.uv_max[0], r.uv_max[1]],
            viewport: info.viewport.map(|v| v as f32),
            opacity: info.opacity,
            opaque: 0.0,
            bicubic: 0.0,
            dither: 0.0,
            fade: [0.0; 2],
            tint: [0.0; 4],
            shade: f32::from_bits(shade),
            mask_radius: 0.0,
            mask_feather: 0.0,
            mask_inset: 0.0,
            mask: [0.0; 4],
            mask2: [0.0; 4],
        };
        let group = blit::blit(cx.device, info.target_format).bind(&r.view, quad);
        if paints.len() >= MAX_PAINTS {
            paints.remove(0);
        }
        paints.push((k, group));
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        let lit = self.lit.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if lit.is_some_and(|l| l.draw(cx)) {
            return;
        }
        let k = key(&cx.info, self.shade.load(Ordering::Relaxed));
        let paints = self.paints.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, group)) = paints.iter().find(|(pk, _)| *pk == k) {
            blit::blit(cx.device, cx.info.target_format).draw(cx.pass, group);
        }
    }
}

#[cfg(test)]
mod tests {
    use silky_flat::{wgpu, Rect, Point, Size};

    use super::*;

    fn info(x: f32, y: f32, w: f32, h: f32, viewport: [u32; 2]) -> PrimitiveInfo {
        let bounds = Rect::new(Point::new(x, y), Size::new(w, h));
        PrimitiveInfo { target_format: wgpu::TextureFormat::Rgba8Unorm, viewport, bounds, clip: bounds, opacity: 1.0, shift: [0.0; 2], elapsed: 0.0 }
    }

    /// 帘幕的两片算出来的位置差着浮点误差、又正好落在整数上：矩形不能差出一个像素
    #[test]
    fn float_noise_does_not_change_the_pixel_box() {
        let a = pixel_box(&info(10.0, 45.0, 100.5, 900.5, [1000, 1000]));
        let b = pixel_box(&info(10.0, 44.999_996, 100.5, 900.5, [1000, 1000]));
        assert_eq!(a, b);
        assert_eq!(a.0, [10.0, 45.0, 101.0, 901.0]);
    }

    /// 亚像素位置保留下来
    #[test]
    fn pixel_box_keeps_the_fraction() {
        let (rect, frac) = pixel_box(&info(10.25, 20.5, 100.0, 200.0, [1000, 1000]));
        assert_eq!(rect, [10.0, 20.0, 101.0, 201.0]);
        assert_eq!(frac, [0.25, 0.5]);
    }

    /// 超采样放不下时退到一比一，比显卡的上限还大时缩小：离屏纹理永远放得下整个人物
    #[test]
    fn texture_always_fits_the_limit() {
        assert_eq!(texel_scale(800.0, 1000.0, 8192.0), 2.0);
        assert_eq!(texel_scale(2000.0, 3000.0, 8192.0), 1.0, "超采样后像素太多");
        assert_eq!(texel_scale(1000.0, 3000.0, 4096.0), 1.0);
        let ss = texel_scale(2000.0, 4300.0, 4096.0);
        assert!(ss < 1.0 && 4300.0 * ss <= 4096.0, "{ss}");
    }

    /// 四周多画一圈：人物的取景框扣掉这一圈；露在窗口外的部分不画进离屏纹理，取景框跟着挪
    #[test]
    fn placement_keeps_the_margin_and_clips_to_the_window() {
        let m = [0.15, 0.08, 0.15, 0.04];
        let p = placement(&info(100.25, 50.0, 130.0, 112.0, [1000, 1000]), m, 8192.0).unwrap();
        assert_eq!(p.rect, [100.0, 50.0, 131.0, 112.0]);
        assert_eq!(p.size, [262, 224]);
        let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
        assert!(close(p.frame_box, [(0.25 + 15.0) * 2.0, 8.0 * 2.0, 200.0, 200.0]), "{:?}", p.frame_box);

        let p = placement(&info(-30.0, -20.0, 130.0, 112.0, [1000, 1000]), m, 8192.0).unwrap();
        assert_eq!(p.rect, [0.0, 0.0, 100.0, 92.0]);
        assert!((p.actor_height - 100.0).abs() < 1e-3);
        assert!(close(p.frame_box, [-15.0 * 2.0, -12.0 * 2.0, 200.0, 200.0]), "{:?}", p.frame_box);
        assert!(placement(&info(-200.0, 0.0, 130.0, 112.0, [1000, 1000]), m, 8192.0).is_none(), "整个在窗口外");
    }

    /// 滑动时小数位置在变：超采样的倍数不跟着在 1、2 之间来回跳（取景框的纹素尺寸不变）
    #[test]
    fn supersampling_does_not_flicker_with_the_fraction() {
        // 正好卡在超采样的像素上限附近
        let (w, h) = (1224.0, 1224.0);
        let boxes: Vec<[f32; 4]> = [0.0, 0.3, 0.5, 0.7, 0.99].iter().map(|f| placement(&info(10.0 + f, 10.0, w, h, [4000, 4000]), [0.0; 4], 8192.0).unwrap().frame_box).collect();
        assert!(boxes.iter().all(|b| b[2] == boxes[0][2] && b[3] == boxes[0][3]), "{boxes:?}");
    }

    /// 窗口变了、显示框没变：贴图的参数里有窗口大小，不能沿用旧的绑定
    #[test]
    fn paint_key_follows_the_window_size() {
        assert_ne!(key(&info(1.0, 2.0, 3.0, 4.0, [800, 600]), 0), key(&info(1.0, 2.0, 3.0, 4.0, [800, 700]), 0));
    }
}
