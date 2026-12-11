//! 视觉小说页面上的人物：每个登场的人物站一个形象（立绘或 2D Rig），在背景之上、对白框之后，底边对齐。
//!
//! - 显示哪个形象：按对话里最近的视觉小说标记选（见 stage.rs）；
//! - 动画都用设置抽屉那条曲线（DRAWER_EASE）：登场像抽屉一样从近的一侧画面外滑进站位，几个人一起登场时错峰出发，
//!   退场原路滑出画面外，有人进出时其他人滑到新站位；
//!   换形象时新形象自外侧滑入、旧的往里侧滑出并淡掉（抽屉条目的位移），整个人同时轻轻一跳；
//!   焦点之外的人物缓缓暗下去，回到焦点时亮回来，焦点上的人物不变（谁是焦点见 stage.rs）；
//! - 立绘：与背景图同一个思路，读入时做成一份预乘、带 mipmap 的贴图（只留不透明的那一块），舞台与缩略图共用，
//!   各按自己的显示框在显卡上缩放（预乘：缩小时透明边缘不发黑），窗口改大小、换站位都不用重做；
//!   本机有深度模型时（背景光影下载的那份）读好之后在后台估一次深度，按前后分层充气（silky_sky 的 sprite.rs），受光时用分好层的形体；
//!   读好之后还在后台去掉画上的明暗（silky_sky 的 delight.rs），受光时按设置里保留几成与原画混合；
//! - 2D Rig：模型实例在 UI 线程上推进动作、物理与形变（一帧约 0.05ms），每次绘制把这一刻的姿势交给显卡画
//!   （见 src/gpu 与 silky_rig 的 gpu.rs），跟着屏幕刷新出帧。页面收起（不再取帧）时自然停下；
//! - 设置里的缩略图共用同一份读入的数据，2D Rig 的缩略图是静止姿势的一帧。
//!
//! 由 Cast 实体统一管理：根视图（帘幕两片各画一份，按同一套坐标拼成一整面）与设置面板共用

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use image::{DynamicImage, RgbaImage};
use silky_flat::*;
use silky_rig::GpuRenderer;
use silky_rig::{Model, Puppet};

use crate::ai::stage::{dimmed, Focus};
use crate::data::cast_import::ImportedForm;
use crate::data::store::{FormKind, VnCharacter};
use crate::gpu::{ActorLighting, LitPicture, RigDraw, SpriteArt, STAGE_MARGIN};
use crate::i18n::tr;
use crate::util::smootherstep;
use crate::view::widgets::drawer::{DRAWER_EASE, ITEM_DELAY_STEP, PANEL_DUR};
use crate::view::widgets::tween::Tween;
use crate::view::World;

/// 换形象：人物始终不透明，不淡入淡出。整个人先往下一沉 DIP px（SWAP_AT 秒），沉到底换成新形象，
/// 随即跳到 HOP px 高（RISE 秒）、落下时多沉 SETTLE px（FALL 秒），再回到原位（SETTLE_DUR 秒），见 switch_dy；共 SWITCH 秒
const SWAP_AT: f32 = 0.08;
const DIP: f32 = 16.0;
const HOP: f32 = 12.0;
const SETTLE: f32 = 3.0;
const RISE: f32 = 0.16;
const FALL: f32 = 0.16;
const SETTLE_DUR: f32 = 0.12;
const SWITCH: f32 = SWAP_AT + RISE + FALL + SETTLE_DUR;
/// 登场、退场：不透明地从画面边缘外整个滑进来 / 滑出去，与设置抽屉同一条曲线与时长
const ENTER_DUR: f32 = PANEL_DUR;
/// 几个人一起登场（打开页面时）：按站位从左到右错峰出发，与抽屉里的条目一样
const ENTER_STAGGER: f32 = ITEM_DELAY_STEP;
/// 滑到画面外时多走的距离
const EDGE_MARGIN: f32 = 24.0;
/// 有人登场、退场时其他人被挤到新站位
const MOVE_DUR: f32 = PANEL_DUR;
/// 焦点之外的人物的明暗（乘在颜色上）、亮暗之间过渡的时长
const FOCUS_SHADE: f32 = 0.8;
const FOCUS_DUR: f32 = PANEL_DUR;
/// 设置里的缩略图读好、第一次显示时的淡入（舞台上的人物不淡入）
const FADE_IN: f32 = 0.35;
/// 长时间没有帧通常是窗口挂起，恢复时从停住的姿势接着演。
const RIG_PAUSE_GAP: Duration = Duration::from_secs(1);
/// 人物的高度与头顶的位置（占主界面高度的比例）
const STAND_H: f32 = 1.12;
const STAND_TOP: f32 = 0.05;

/// 立绘只留不透明的那一块，四周再留这么宽的透明边（占长边的比例，至少 PAD_MIN 像素）：缩小取样、受光时求轮廓都有透明的邻居可取
const PAD: f32 = 0.01;
const PAD_MIN: u32 = 8;

/// 一张立绘：读入时做好的一份贴图，舞台、缩略图都用它
#[derive(Clone)]
pub(crate) struct Picture {
    size: (u32, u32),
    /// 不透明部分（连同透明边）；整张都透明时为 None
    crop: Option<Crop>,
    /// 按天空受光的画法：天空开着时才建
    lit: Arc<Mutex<Option<Arc<LitPicture>>>>,
    /// 按深度分好层的形体（后台算好放进来，见 layer_later）；没有深度模型、分不出层时一直空着，受光时整体充气
    layers: Arc<OnceLock<Arc<silky_sky::SpriteShape>>>,
    /// 去掉画上明暗的那一块与它的材质图（与 crop 同样大小；后台算好放进来，见 delight_later）
    delit: Arc<OnceLock<Arc<SpriteArt>>>,
}

#[derive(Clone)]
struct Crop {
    /// 在整张图里的位置与尺寸（像素）
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// 预乘 alpha 的 RGBA，带 mipmap（见 Bitmap::mipmapped）
    image: Arc<Bitmap>,
}

impl Picture {
    /// 解码好的立绘做成贴图：只留不透明的那一块（连同一圈透明边），预乘 alpha。缩放交给显卡（见 Bitmap::mipmapped）
    fn new(src: &DynamicImage) -> Self {
        let rgba = src.to_rgba8();
        let (w, h) = rgba.dimensions();
        let (lit, layers, delit) = (Arc::default(), Arc::default(), Arc::default());
        let Some((x0, y0, x1, y1)) = opaque_bounds(&rgba) else { return Self { size: (w, h), crop: None, lit, layers, delit };
        };
        let pad = ((w.max(h) as f32 * PAD) as u32).max(PAD_MIN);
        let (x0, y0, x1, y1) = (x0.saturating_sub(pad), y0.saturating_sub(pad), (x1 + pad).min(w), (y1 + pad).min(h));
        let (cw, ch) = (x1 - x0, y1 - y0);
        let mut buf = Vec::with_capacity((cw * ch * 4) as usize);
        for y in y0..y1 {
            let at = ((y * w + x0) * 4) as usize;
            for p in rgba.as_raw()[at..at + (cw * 4) as usize].as_chunks::<4>().0 {
                let a = u32::from(p[3]);
                let k = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
                buf.extend_from_slice(&[k(p[0]), k(p[1]), k(p[2]), p[3]]);
            }
        }
        let crop = RgbaImage::from_raw(cw, ch, buf).map(|frame| Crop { x: x0, y: y0, w: cw, h: ch, image: Arc::new(Bitmap::new(frame).mipmapped()) });
        Self { size: (w, h), crop, lit, layers, delit }
    }

    fn aspect(&self) -> f32 {
        self.size.0 as f32 / self.size.1.max(1) as f32
    }

    /// 不透明的那一块铺满整张图对应 w×h（逻辑像素）时的位置与大小
    fn crop_rect(&self, c: &Crop, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (sw, sh) = (self.size.0.max(1) as f32, self.size.1.max(1) as f32);
        (w * c.x as f32 / sw, h * c.y as f32 / sh, w * c.w as f32 / sw, h * c.h as f32 / sh)
    }

    /// 在 paint 阶段铺满 b，按这片天空受光
    fn paint_lit(&self, b: Rect<Px>, lighting: &ActorLighting, shade: f32, pane: &mut Pane) {
        let Some(c) = &self.crop else { return };
        let mut lit = self.lit.lock().unwrap_or_else(PoisonError::into_inner);
        if lit.as_ref().is_none_or(|draw| draw.lighting() != lighting) {
            *lit = Some(Arc::new(LitPicture::new(lighting.clone(), c.image.clone(), self.layers.clone(), self.delit.clone())));
        }
        let draw = lit.as_ref().expect("立绘已准备受光");
        draw.set_shade(shade);
        let at = self.place(c, b, pane);
        pane.draw_custom(at, draw.clone());
    }

    /// 显示框 b 里不透明那一块画在哪：按 b 取整到设备像素的位置摆好、取整（边落在像素上，尺寸不变），
    /// 再把 b 带的亚像素位移加回去。静止的人物 b 在整像素上，与以前一样清晰；走动时整张图跟着亚像素平移，
    /// 慢下来的最后几个像素不会一个像素停两帧地跳（尺寸不变，贴图不重新取样）
    fn place(&self, c: &Crop, b: Rect<Px>, pane: &Pane) -> Rect<Px> {
        let o = pane.snap_rect(b).at();
        let at = pane.snap_rect(self.crop_at(c, Rect::new(o, b.size())));
        Rect::new(Point::new(at.x + (b.x - o.x), at.y + (b.y - o.y)), at.size())
    }

    fn crop_at(&self, c: &Crop, b: Rect<Px>) -> Rect<Px> {
        let (x, y, w, h) = self.crop_rect(c, f32::from(b.width), f32::from(b.height));
        Rect::new(Point::new(b.x + Px(x), b.y + Px(y)), Size::new(Px(w), Px(h)))
    }

    /// 在 paint 阶段直接铺满 b
    fn paint(&self, b: Rect<Px>, shade: f32, pane: &mut Pane) {
        let Some(c) = &self.crop else { return };
        let at = self.place(c, b, pane);
        pane.draw_image(at, Radii::all(Px(0.0)), c.image.clone(), [0.0, 0.0, 1.0, 1.0], shade);
    }
}

/// 在后台给立绘分层（见模块说明）：path 为立绘文件，深度图存在它旁边。算好了放进 pic 的 layers，再画一帧换上
fn layer_later(pic: &Picture, path: PathBuf, fx: &mut Fx<World>) {
    let Some(c) = pic.crop.clone() else { return };
    let layers = pic.layers.clone();
    let job = fx.bg(async move { sprite_layers(&path, &c) });
    let post = fx.post();
    fx.spawn(async move {
        if let Some(shape) = job.await {
            let _ = layers.set(Arc::new(shape));
            post.send(|_: &mut World, _| {});
        }
    })
    .detach();
}

/// 在后台去掉立绘上画的明暗（见模块说明）。算好了放进 pic 的 delit，再画一帧换上
fn delight_later(pic: &Picture, fx: &mut Fx<World>) {
    let Some(c) = pic.crop.clone() else { return };
    let delit = pic.delit.clone();
    let job = fx.bg(async move { sprite_delit(&c) });
    let post = fx.post();
    fx.spawn(async move {
        if let Some(px) = job.await {
            let _ = delit.set(Arc::new(px));
            post.send(|_: &mut World, _| {});
        }
    })
    .detach();
}

/// 后台线程里：去掉画上明暗的那一块（预乘 alpha 的 RGBA）与按它认的材质图。贴图是预乘的，先还原成直的 RGBA 交给 delight
fn sprite_delit(c: &Crop) -> Option<SpriteArt> {
    let bytes = Some(c.image.pixels()).filter(|b| b.len() >= (c.w * c.h * 4) as usize)?;
    let px = &bytes.as_chunks::<4>().0[..(c.w * c.h) as usize];
    let straight: Vec<[u8; 4]> = px
        .iter()
        .map(|p| {
            let a = u32::from(p[3]);
            let un = |v: u8| (u32::from(v) * 255 + a / 2).checked_div(a).map_or(0, |q| q.min(255) as u8);
            [un(p[0]), un(p[1]), un(p[2]), p[3]]
        })
        .collect();
    let out = silky_sky::delight(&straight, c.w, c.h);
    let albedo = out.iter()
            .flat_map(|p| {
                let a = u32::from(p[3]);
                let k = |v: u8| ((u32::from(v) * a + 127) / 255) as u8;
                [k(p[0]), k(p[1]), k(p[2]), p[3]]
            })
            .collect();
    let materials = silky_sky::sprite_materials(&out).into_flattened();
    Some(SpriteArt { albedo, materials })
}

/// 后台线程里：立绘的深度（没有深度模型时为 None）、按它分好层的形体。只分出一层的不要（按原来的整体充气）
fn sprite_layers(path: &std::path::Path, c: &Crop) -> Option<silky_sky::SpriteShape> {
    let bytes = Some(c.image.pixels()).filter(|b| b.len() >= (c.w * c.h * 4) as usize)?;
    let px = &bytes.as_chunks::<4>().0[..(c.w * c.h) as usize];
    let alpha: Vec<f32> = px.iter().map(|p| f32::from(p[3]) / 255.0).collect();
    // 预乘的 RGBA 铺在中灰上给深度模型（透明处是一片平的灰，不当成什么东西）
    let gray = |v: u8, a: u8| (u32::from(v) + (255 - u32::from(a)) * 128 / 255).min(255) as u8;
    let rgb: Vec<u8> = px.iter().flat_map(|p| [gray(p[0], p[3]), gray(p[1], p[3]), gray(p[2], p[3])]).collect();
    let depth = match crate::view::settings::bg_light::sprite_depth(path, c.w, c.h, rgb) {
        Ok(d) => d?,
        Err(e) => {
            eprintln!("立绘估深度失败（{}）：{e}", path.display());
            return None;
        }
    };
    let shape = silky_sky::sprite_shape(&alpha, c.w, c.h, &depth.values, depth.width, depth.height);
    (shape.layers > 1).then_some(shape)
}

/// 不透明像素的范围（左、上、右、下，右下不含）；全透明时为 None
fn opaque_bounds(img: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = img.dimensions();
    let row = |y: u32| &img.as_raw()[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
    let y0 = (0..h).find(|&y| row(y).as_chunks::<4>().0.iter().any(|p| p[3] > 0))?;
    let y1 = (y0..h).rev().find(|&y| row(y).as_chunks::<4>().0.iter().any(|p| p[3] > 0))? + 1;
    let (mut x0, mut x1) = (w, 0);
    for y in y0..y1 {
        let r = row(y).as_chunks::<4>().0;
        if let Some(first) = r.iter().position(|p| p[3] > 0) {
            x0 = x0.min(first as u32);
            x1 = x1.max(r.iter().rposition(|p| p[3] > 0).unwrap_or(first) as u32 + 1);
        }
    }
    Some((x0, y0, x1, y1))
}

/// 一个形象此刻的样子：贴图（立绘），或交给显卡画的 2D Rig
#[derive(Clone)]
pub(crate) enum Look {
    Picture(Picture),
    Gpu(crate::gpu::Custom),
}

impl Look {
    /// 在 paint 阶段直接铺满 b
    pub(crate) fn paint(&self, b: Rect<Px>, pane: &mut Pane) {
        match self {
            // 缩略图不走动：照旧整个取整到像素（亚像素位移只给舞台上的人物，见 paint_cast）
            Look::Picture(p) => p.paint(pane.snap_rect(b), 1.0, pane),
            Look::Gpu(c) => c.paint(b, pane),
        }
    }

    /// 同 paint，调暗到 shade。2D Rig 的明暗在绘制上（RigDraw::set_shade），这里不用管。
    fn paint_shaded(&self, b: Rect<Px>, shade: f32, lighting: Option<&ActorLighting>, pane: &mut Pane) {
        match (self, lighting) {
            (Look::Picture(p), Some(lighting)) if lighting.ready() => p.paint_lit(b, lighting, shade, pane),
            (Look::Picture(p), _) => p.paint(b, shade, pane),
            (Look::Gpu(c), _) => c.paint(b, pane),
        }
    }
}

/// 放掉一张立绘的贴图（这一帧还在画的话渲染器留到没人画了再放）
fn drop_image(pic: Picture, fx: &mut Fx<World>) {
    if let Some(c) = pic.crop {
        fx.free_image(c.image);
    }
}

/// 两份显示用的拷贝：舞台上、设置里的缩略图
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Use {
    Stage = 0,
    Thumb = 1,
}

struct Shown {
    size: (u32, u32),
    image: Look,
    /// 第一次准备好的时刻（淡入从这里算；只是换了尺寸的不重新淡入）
    at: Instant,
}

#[derive(Default)]
struct Slot {
    have: Option<Shown>,
}

impl Slot {
    fn put(&mut self, size: (u32, u32), image: Look) {
        let at = self.have.as_ref().map_or_else(silky_flat::now, |x| x.at);
        self.have = Some(Shown { size, image, at });
    }

    fn get(&self) -> Option<(Look, f32)> {
        let x = self.have.as_ref()?;
        Some((x.image.clone(), smootherstep(silky_flat::now().saturating_duration_since(x.at).as_secs_f32() / FADE_IN)))
    }

    /// 不再显示这一份。立绘的贴图在形象里留着（舞台与缩略图共用，没人画了渲染器过一会儿自己放掉，形象删掉时一起放，见 Cast::remove）
    fn release(&mut self) {
        self.have = None;
    }
}


/// 2D Rig 的播放时间，取自界面已经校正过的呈现时刻。
#[derive(Default)]
struct RigClock {
    last: Option<Instant>,
}

impl RigClock {
    /// 这一帧推进多少秒（第一帧为 0）
    fn tick(&mut self, now: Instant) -> f32 {
        if self.last.is_some_and(|last| now <= last) {
            return 0.0;
        }
        self.last.replace(now)
            .map(|last| now.duration_since(last))
            .filter(|&gap| gap < RIG_PAUSE_GAP)
            .map_or(0.0, |gap| gap.as_secs_f32())
    }

    /// 停下：下次从静止接着演，不补这段时间的动作。返回之前是否在走
    fn stop(&mut self) -> bool {
        self.last.take().is_some()
    }
}

enum Source {
    Loading,
    Failed(Str),
    /// 立绘：读入时做好的贴图，舞台与缩略图共用
    Image(Picture),
    Rig(RigCast),
}

struct RigCast {
    model: Arc<Model>,
    /// 显卡上的资源（贴图、网格、离屏纹理），第一次画时才建；舞台与缩略图共用
    gpu: Arc<GpuRenderer>,
    /// 舞台上演的部分。界面没变、只有人物在动的帧（见 Cast::tick_stage）与缩略图取图都只借到只读的世界，所以放在一格 RefCell 里
    run: RefCell<Run>,
}

#[derive(Default)]
struct Run {
    /// 舞台上演的实例（第一次上台时建）
    puppet: Option<Box<Puppet>>,
    clock: RigClock,
    /// 舞台上的这一次绘制：一直是同一个，每帧换姿势
    stage: Option<Arc<RigDraw>>,
}

impl RigCast {
    fn new(model: Arc<Model>) -> Self {
        Self::with_gpu(model.clone(), Arc::new(GpuRenderer::new(model)))
    }

    fn with_gpu(model: Arc<Model>, gpu: Arc<GpuRenderer>) -> Self {
        Self { gpu, model, run: RefCell::default() }
    }

    /// 动作推进一帧，新的姿势换进舞台上的绘制；还没有绘制时建一个（返回 Some）
    fn advance(&self, now: Instant) -> Option<Arc<RigDraw>> {
        let mut run = self.run.borrow_mut();
        let run = &mut *run;
        let dt = run.clock.tick(now);
        if dt == 0.0 && run.stage.is_some() {
            return None;
        }
        let p = run.puppet.get_or_insert_with(|| Box::new(Puppet::new(&self.model)));
        p.update_stage(&self.model, dt);
        let frame = p.gpu_frame(&self.model);
        if let Some(draw) = &run.stage {
            draw.set_frame(frame);
            return None;
        }
        let draw = Arc::new(RigDraw::new(self.gpu.clone(), Use::Stage as usize, frame).with_margin(STAGE_MARGIN));
        run.stage = Some(draw.clone());
        Some(draw)
    }

    /// 舞台上的这一次绘制（上过台才有）
    fn staged(&self) -> Option<Arc<RigDraw>> {
        self.run.borrow().stage.clone()
    }

    /// 离开舞台：停下，实例留着，下次接着演。舞台用的离屏纹理放掉（高分屏上连遮罩层能有上百 MB），贴图留着，再上台不用重新上传
    fn stop(&self) {
        let mut run = self.run.borrow_mut();
        run.stage = None;
        if run.clock.stop() {
            self.gpu.release_target(Use::Stage as usize);
        }
    }
}

struct Asset {
    kind: FormKind,
    path: String,
    source: Source,
    /// 缩略图取图时世界是只读的（见 Cast::image），所以各放在一格 RefCell 里
    slots: [RefCell<Slot>; 2],
    _load: Option<Task<()>>,
}

/// 舞台上的一个人物：显示的形象、站位，与登场 / 退场、换形象的过渡
struct Actor {
    form: u64,
    prev: Option<u64>,
    /// 新形象第一次画出来的时刻（Cast 的时钟）：换形象的过渡从这里开始（还没准备好时先留着旧的）
    at: Option<f64>,
    /// 站位中心（占主界面宽度的比例）：有人登场、退场时滑到新站位
    x: Tween,
    /// 在场的程度：登场 0→1，退场 1→0
    presence: Tween,
    /// 明暗：不是焦点时暗下去
    shade: Tween,
    /// 登场 / 退场走哪一侧：-1 左、1 右（离得近的那一侧）
    side: f32,
    leaving: bool,
}

/// 人物在舞台上的大小：头顶离上缘一点，腰腿往下没进对白框后面、超出画面下缘（视觉小说的惯常取景）；
/// 画面太窄时整体缩小，头顶仍对齐。只看形象与画面，不看台上有几个人：别人登场、退场时只挪站位，不改大小
fn stand_size(aspect: f32, w: f32, h: f32) -> (f32, f32) {
    let hh = (h * STAND_H).min(w * 1.15 / aspect.max(0.05));
    (hh * aspect, hh)
}

/// 换形象开始后 t 秒的竖直位移（px，向下为正）：0 → 沉下 DIP → 跳到 -HOP → 落下 SETTLE → 0。
/// 每段都按 smoothstep 走，两头速度为 0（都是极值，本来就停一下），段与段之间速度连续，起落没有顿挫。
/// 只平移、不缩放：立绘画的时候宽高取整到像素（见 paint_cast），尺寸逐帧变化的话整张贴图每帧换一个尺寸重新取样，
/// 头发这类细线条跟着闪，位置与高度各自取整时脚底、头顶还会来回跳一个像素
fn switch_dy(t: f32) -> f32 {
    const KEYS: [(f32, f32); 5] = [(0.0, 0.0), (SWAP_AT, DIP), (SWAP_AT + RISE, -HOP), (SWAP_AT + RISE + FALL, SETTLE), (SWITCH, 0.0)];
    for k in KEYS.windows(2) {
        let ((t0, y0), (t1, y1)) = (k[0], k[1]);
        if t < t1 {
            let u = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            return y0 + (y1 - y0) * u * u * (3.0 - 2.0 * u);
        }
    }
    0.0
}

/// 舞台上的一张图：位置在主界面坐标里。人物总是不透明的（登场、换形象都不淡入淡出）
pub(crate) struct Sprite {
    pub(crate) image: Look,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
    /// 走位、登场、换形象时的位移（逻辑像素）：不取整，按亚像素画（见 paint_cast）；x、y 是静止时的位置
    pub(crate) shift: [f32; 2],
    pub(crate) shade: f32,
}

/// 这一帧的舞台
pub(crate) struct StageFrame {
    pub(crate) sprites: Vec<Sprite>,
    /// 舞台上有东西在走位、淡入：下一帧要整个重画
    pub(crate) moving: bool,
    /// 有 2D Rig 在演：只有它在动时不必重建界面（见 Cast::tick_stage）
    pub(crate) live: bool,
}

pub(crate) enum FormStatus {
    Loading,
    Failed(Str),
    Ready,
}

pub(crate) struct Cast {
    assets: HashMap<u64, Asset>,
    actors: HashMap<u64, Actor>,
    /// 舞台动画的时间原点
    epoch: Instant,
    /// 这一轮 stage 里有 2D Rig 在演：逐帧跟着垂直同步重绘，换帧不靠定时器唤醒。
    /// 后台几个线程在画的时候 UI 线程的定时器常常醒晚，赶不上那次刷新，帧率跟不满
    rig_live: Cell<bool>,
    lighting: Option<ActorLighting>,
    /// 这一帧登场名单里图还没好的形象（还在读、还在缩放、放掉后重做）：等图好了才开始登场
    unready: Vec<u64>,
}

impl Default for Cast {
    fn default() -> Self {
        Self { assets: HashMap::new(), actors: HashMap::new(), epoch: silky_flat::now(), rig_live: Cell::new(false), lighting: None, unready: Vec::new() }
    }
}

impl Cast {
    /// 与设置对齐：新出现的形象在后台读入，删掉的放掉
    pub(crate) fn sync(&mut self, chars: &[VnCharacter], fx: &mut Fx<World>) {
        let mut keep = Vec::new();
        for c in chars {
            for f in &c.forms {
                keep.push(f.id);
                let stale = self.assets.get(&f.id).is_some_and(|a| a.path != f.path || a.kind != f.kind);
                if stale {
                    self.remove(f.id, fx);
                }
                if !self.assets.contains_key(&f.id) {
                    self.load(f.id, f.kind, f.path.clone(), None, fx);
                }
            }
        }
        let gone: Vec<u64> = self.assets.keys().copied().filter(|id| !keep.contains(id)).collect();
        for id in gone {
            self.remove(id, fx);
        }
        self.actors.retain(|id, _| chars.iter().any(|c| c.id == *id));
    }

    fn remove(&mut self, id: u64, fx: &mut Fx<World>) {
        if let Some(Asset { source: Source::Image(p), .. }) = self.assets.remove(&id) {
            drop_image(p, fx);
        }
    }

    /// 在后台读入（立绘 decoded 有现成解码好的原图时直接用，刚导入的）
    fn load(&mut self, id: u64, kind: FormKind, path: String, decoded: Option<Arc<DynamicImage>>, fx: &mut Fx<World>) {
        let p = PathBuf::from(&path);
        let job = fx.bg(async move {
            match kind {
                FormKind::Image => decoded.map_or_else(|| crate::media::backdrop::load(&p), Ok).map(|img| (Some(Picture::new(&img)), None)),
                FormKind::Rig => Model::load(&p).map(|m| {
                    let model = Arc::new(m);
                    let gpu = Arc::new(GpuRenderer::new(model.clone()));
                    // 贴图趁这时传上去：放到第一次上台的那一帧里传，帘幕拉开时正好卡一下
                    if let Some((device, queue)) = silky_flat::renderer::current_gpu() {
                        gpu.warm(&device, &queue);
                    }
                    (None, Some((model, gpu)))
                }),
            }
        });
        let post = fx.post();
        let file = PathBuf::from(&path);
        let task = fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, fx| {
                if let Some(a) = w.cast.assets.get_mut(&id) {
                    a.source = match r {
                        Ok((Some(pic), _)) => {
                            delight_later(&pic, fx);
                            layer_later(&pic, file, fx);
                            Source::Image(pic)
                        }
                        Ok((_, Some((model, gpu)))) => Source::Rig(RigCast::with_gpu(model, gpu)),
                        Ok(_) => Source::Failed(tr("读取失败").into()),
                        Err(e) => Source::Failed(crate::view::settings::services_panel::one_line(&crate::data::cast_import::rig_error(e))),
                    };
                }
            });
        });
        self.assets.insert(id, Asset { kind, path, source: Source::Loading, slots: Default::default(), _load: Some(task) });
    }

    /// 形象都放掉。sync 时再读
    pub(crate) fn unload(&mut self, fx: &mut Fx<World>) {
        let ids: Vec<u64> = self.assets.keys().copied().collect();
        for id in ids {
            self.remove(id, fx);
        }
        self.actors.clear();
    }

    /// 刚导入、已经读好的形象直接用上，不必再读一遍
    pub(crate) fn insert_imported(&mut self, id: u64, imp: &ImportedForm, fx: &mut Fx<World>) {
        let source = match (&imp.image, &imp.model) {
            // 立绘还要在后台做成贴图
            (Some(img), _) => {
                self.remove(id, fx);
                self.load(id, imp.kind, imp.path.to_string_lossy().into_owned(), Some(img.clone()), fx);
                return;
            }
            (_, Some(m)) => Source::Rig(RigCast::new(m.clone())),
            _ => return,
        };
        self.remove(id, fx);
        self.assets.insert(
            id,
            Asset { kind: imp.kind, path: imp.path.to_string_lossy().into_owned(), source, slots: Default::default(), _load: None },
        );
    }

    pub(crate) fn status(&self, id: u64) -> FormStatus {
        match self.assets.get(&id).map(|a| &a.source) {
            None | Some(Source::Loading) => FormStatus::Loading,
            Some(Source::Failed(e)) => FormStatus::Failed(e.clone()),
            _ => FormStatus::Ready,
        }
    }

    /// 形象的宽高比（宽 / 高）；还没读好时为 None
    pub(crate) fn aspect(&self, id: u64) -> Option<f32> {
        match &self.assets.get(&id)?.source {
            Source::Image(p) => Some(p.aspect()),
            Source::Rig(l) => Some(l.model.aspect()),
            _ => None,
        }
    }

    /// 形象显示在 w×h 设备像素里的样子：立绘是读入时做好的那份贴图（任意尺寸都用它，缩放在显卡上做），
    /// 2D Rig 在舞台上每次取图都推动下一帧（缩略图只画一帧静止姿势）。返回图与淡入进度。
    /// 只借 &self：设置里的缩略图在自绘闭包里取（那里只有只读的世界，见 Rt::world）
    pub(crate) fn image(&self, id: u64, u: Use, w: u32, h: u32) -> Option<(Look, f32)> {
        let (w, h) = (w.clamp(1, 8192), h.clamp(1, 8192));
        let a = self.assets.get(&id)?;
        let mut slot = a.slots[u as usize].borrow_mut();
        let fresh = slot.have.as_ref().is_some_and(|x| x.size == (w, h));
        match &a.source {
            Source::Image(p) if slot.have.is_none() => slot.put((w, h), Look::Picture(p.clone())),
            Source::Rig(l) if u == Use::Stage => {
                self.rig_live.set(true);
                // 跟着每次绘制推进一帧（这次绘制下一次刷新上屏），交给显卡画
                let now = silky_flat::now();
                let draw = l.advance(now).or_else(|| l.staged().filter(|_| !fresh));
                if let Some(draw) = draw {
                    slot.put((w, h), Look::Gpu(crate::gpu::Custom::new(draw)));
                }
                crate::view::debug::render_stats::rig_swapped(now, Duration::ZERO);
            }
            // 缩略图：新建一个实例画一帧静止姿势（显卡画的话在这一次绘制里就画好）
            Source::Rig(l) if !fresh => {
                let mut p = Puppet::new(&l.model);
                p.update(&l.model, 0.0);
                let draw = RigDraw::new(l.gpu.clone(), Use::Thumb as usize, p.gpu_frame(&l.model));
                slot.put((w, h), Look::Gpu(crate::gpu::Custom::new(Arc::new(draw))));
            }
            _ => {}
        }
        slot.get()
    }

    /// 界面没变、只有人物在动的一帧（见 Pane::replay_frames）：舞台上的 2D Rig 各推进一帧。已经没有人在演时返回 false
    pub(crate) fn tick_stage(&self) -> bool {
        let now = silky_flat::now();
        let mut live = false;
        for a in self.assets.values() {
            if let Source::Rig(l) = &a.source {
                if l.staged().is_some() {
                    l.advance(now);
                    live = true;
                }
            }
        }
        if live {
            crate::view::debug::render_stats::rig_swapped(now, Duration::ZERO);
        }
        live
    }

    /// 舞台上不再显示的形象：放掉舞台那一份（2D Rig 停下，实例留着，下次接着演）
    fn release_stage(&mut self, keep: &[u64]) {
        for (id, a) in &mut self.assets {
            if keep.contains(id) {
                continue;
            }
            let slot = a.slots[Use::Stage as usize].get_mut();
            if slot.have.is_some() {
                slot.release();
            }
            if let Source::Rig(l) = &a.source {
                l.stop();
            }
        }
    }

    /// 页面收起：舞台上的图都放掉，人物下次打开时重新登场
    pub(crate) fn release_all_stage(&mut self) {
        self.actors.clear();
        self.release_stage(&[]);
    }

    /// 舞台动画的时间：这一帧的时刻（见 silky_flat 的 frame_clock.rs），不是此刻的真实时间。
    /// 按真实时间算的话，帧开始得早一点晚一点、排版花多花少都带进位移里，登场滑进来时步子一大一小，人物看着在抖
    fn now(&self) -> f64 {
        silky_flat::now().saturating_duration_since(self.epoch).as_secs_f64()
    }

    /// 与这一帧的登场名单对齐：新来的从画面外滑进来，不在名单里的滑出去，其余的滑到新站位、换形象
    fn direct(&mut self, picks: &[(u64, u64, bool)], enter: f32, now: f64) {
        let n = picks.len().max(1) as f32;
        // 这一帧里已经出发了几个：同时登场的按站位错峰
        let mut entering = 0;
        for (i, &(char_id, form, quiet)) in picks.iter().enumerate() {
            let x = (i as f32 + 0.5) / n;
            let a = self.actors.entry(char_id).or_insert_with(|| Actor {
                form,
                prev: None,
                at: None,
                x: Tween::rest(x, DRAWER_EASE),
                presence: Tween::rest(0.0, DRAWER_EASE),
                shade: Tween::rest(1.0, DRAWER_EASE),
                side: if x < 0.5 { -1.0 } else { 1.0 },
                leaving: false,
            });
            if a.leaving {
                a.leaving = false;
            }
            // 被挤到别处：从此刻的位置以完整时长滑过去（retarget 会按“距离”缩短时长，这里的距离只是宽度的几分之一），
            // 正在滑时接着此刻的速度
            if (a.x.target() - x).abs() > 1e-4 {
                a.x.redirect(x, now, MOVE_DUR, 0.0);
            }
            // 页面已经完全遮住（收起途中对白框先退完了）：看不见的这段退场不用走完。
            // 这时又打开的话从画面外重新登场，不是从退到一半的地方冒出来
            if enter <= 0.0 && a.presence.target() < 0.5 {
                a.presence = Tween::rest(0.0, DRAWER_EASE);
            }
            // 登场：图好了就从近的一侧画面外滑进站位（抽屉的曲线与时长），图还没好时先不出现，等图好了再滑进来。
            // 退到一半又被叫回来的从此刻的位置原路滑回去（与抽屉中途反向一样，时长按走过的比例缩短）
            if a.presence.target() < 0.5 && enter > 0.0 && !self.unready.contains(&form) {
                if a.presence.value(now) < 1e-3 {
                    a.side = if x < 0.5 { -1.0 } else { 1.0 };
                    a.presence.jump(0.0, 1.0, now, ENTER_DUR, ENTER_STAGGER * entering as f32);
                    entering += 1;
                } else {
                    a.presence.retarget(1.0, now, ENTER_DUR, 0.0);
                }
            }
            if a.form != form && quiet {
                // 悄悄换：没有过渡，也不跳
                a.form = form;
                a.prev = None;
                a.at = None;
            } else if a.form != form {
                // 正在换的时候又换了：从此刻画着的那个换过去（还在下蹲时画的是旧形象）
                let swapped = a.at.is_some_and(|t| (now - t) as f32 >= SWAP_AT);
                a.prev = if a.prev.is_some() && !swapped { a.prev } else { Some(a.form) };
                a.form = form;
                // 还没换完又换回去：新旧是同一个形象，不能画两份（2D Rig 一帧还会推进两次）
                a.prev = a.prev.filter(|p| *p != form);
                a.at = None;
            }
        }
        for (id, a) in &mut self.actors {
            if !a.leaving && !picks.iter().any(|p| p.0 == *id) {
                a.leaving = true;
                a.side = if a.x.value(now) < 0.5 { -1.0 } else { 1.0 };
                a.presence.retarget(0.0, now, ENTER_DUR, 0.0);
            }
        }
        self.actors.retain(|_, a| !(a.leaving && a.presence.done(now)));
    }

    /// 焦点变了：不再是焦点的人物暗下去，成为焦点的亮回来。还没走进画面的人物直接就是该有的亮度，不用再演一遍
    fn light(&mut self, chars: &[VnCharacter], focus: &Focus, now: f64) {
        for (id, a) in &mut self.actors {
            let dark = chars.iter().find(|c| c.id == *id).is_some_and(|c| dimmed(focus, c));
            let to = if dark { FOCUS_SHADE } else { 1.0 };
            if a.shade.target() == to {
                continue;
            }
            if a.presence.value(now) < 1e-3 {
                a.shade = Tween::rest(to, DRAWER_EASE);
            } else {
                a.shade.retarget(to, now, FOCUS_DUR, 0.0);
            }
        }
    }

    /// 这个形象的 2D Rig 此刻的明暗（立绘的在 Sprite 上）与受光
    fn shade_form(&self, id: u64, shade: f32) {
        if let Some(Source::Rig(l)) = self.assets.get(&id).map(|a| &a.source) {
            if let Some(draw) = l.staged() {
                draw.set_shade(shade);
                draw.set_lighting(self.lighting.as_ref());
            }
        }
    }

    /// 舞台此刻的光源：2D Rig 按它受光，None 为原样
    pub(crate) fn set_lighting(&mut self, lighting: Option<ActorLighting>) {
        self.lighting = lighting;
    }

    /// 这一帧舞台上的图。picks 为 (人物 id, 该显示的形象 id)，按站位从左到右；chars 与 focus 决定谁变暗；w × h 为主界面大小（逻辑像素），
    /// sf 为缩放比，enter 为页面入场进度（0..1）。返回图与是否还需要下一帧（在动、淡入、换形象、2D Rig 在演）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stage(&mut self, picks: &[(u64, u64, bool)], chars: &[VnCharacter], focus: &Focus, w: f32, h: f32, sf: f32, enter: f32) -> StageFrame {
        let now = self.now();
        self.rig_live.set(false);
        let ready = |c: &Self, form: u64| c.assets.get(&form).is_some_and(|a| a.slots[Use::Stage as usize].borrow().have.is_some());
        let unready = picks.iter().map(|p| p.1).filter(|&form| !ready(self, form)).collect();
        self.unready = unready;
        self.direct(picks, enter, now);
        self.light(chars, focus, now);
        let mut sprites = Vec::new();
        let mut moving = false;
        let mut used = Vec::new();
        // 退场中的画在最底下，其余按站位
        let mut order: Vec<u64> = self.actors.iter().filter(|(_, a)| a.leaving).map(|(id, _)| *id).collect();
        order.extend(picks.iter().map(|p| p.0));
        for char_id in order {
            let a = &self.actors[&char_id];
            let (form, prev, at, side) = (a.form, a.prev, a.at, a.side);
            let (xc, xt) = (a.x.value(now) * w, a.x.target() * w);
            let presence = a.presence.value(now).clamp(0.0, 1.0);
            let shade = a.shade.value(now).clamp(0.0, 1.0);
            moving |= !a.x.done(now) || !a.presence.done(now) || !a.shade.done(now);

            // 换形象：不透明，沉到底时换图，随后一跳（见 switch_dy）。新形象还没准备好时先留着旧的、不动
            let t = at.map_or(0.0, |t| ((now - t) as f32).max(0.0));
            let hop = if at.is_some() { switch_dy(t) } else { 0.0 };
            let swapped = prev.is_none() || at.is_some_and(|_| t >= SWAP_AT);
            let rise = (1.0 - enter) * 20.0;

            let mut draw = |c: &mut Self, id: u64, sprites: &mut Vec<Sprite>| -> bool {
                let Some(aspect) = c.aspect(id) else { return false;
                };
                let (sw, sh) = stand_size(aspect, w, h);
                let (pw, ph) = ((sw * sf).round() as u32, (sh * sf).round() as u32);
                // 取过图就算在场上，还没画好第一帧也是：否则正在画的那一帧被当成没人要、作废重来
                used.push(id);
                let Some((image, _)) = c.image(id, Use::Stage, pw, ph) else { return false;
                };
                c.shade_form(id, shade);
                // 登场、退场：不透明地从画面边缘外整个滑进来 / 滑出去，人物没有半透明的时候。
                // 页面的入场进度只决定什么时候开始登场（见 direct）
                let off = if side < 0.0 { -(xc + sw * 0.5 + EDGE_MARGIN) } else { w - (xc - sw * 0.5) + EDGE_MARGIN };
                if presence > 1e-3 {
                    sprites.push(Sprite {
                        image,
                        x: xt - sw * 0.5,
                        y: h * STAND_TOP,
                        shift: [xc - xt + (1.0 - presence) * off, rise + hop],
                        w: sw,
                        h: sh,
                        shade,
                    });
                }
                true
            };
            // 新形象照常取图（准备好了才开始换），换图之前先不放上台
            let mut next = Vec::new();
            let shown = self.aspect(form).is_some() && draw(self, form, &mut next);
            let held = !swapped && prev.is_some_and(|p| draw(self, p, &mut sprites));
            if !held {
                sprites.append(&mut next);
            }
            let a = self.actors.get_mut(&char_id).unwrap();
            if shown && a.at.is_none() && a.prev.is_some() {
                a.at = Some(now);
                moving = true;
            }
            if a.at.is_some_and(|t| now - t < f64::from(SWITCH)) {
                moving = true;
            } else if a.prev.is_some() && a.at.is_some() {
                a.prev = None;
            }
        }
        self.release_stage(&used);
        StageFrame { sprites, moving, live: self.rig_live.get() }
    }
}

/// 舞台上的人物，按主界面坐标摆放：d 是这一层此刻的样子，top 为它在主界面里的上缘，dx 为主界面的水平平移（反向抵消，人物与背景一起不动）
pub(crate) fn paint_cast(sprites: &[Sprite], d: &silky_flat::Drawn, top: f32, dx: f32, lighting: Option<&ActorLighting>, pane: &mut Pane) {
    let sf = pane.scale_factor();
    let snap = |v: f32| (v * sf).round() / sf;
    for s in sprites {
        // 贴图的四条边落在小数像素上时各自按像素采样：位置、宽高都带小数时，宽高逐帧在相邻整数间跳，
        // 贴图跟着反复重新缩放，人物看起来在抖。先把宽高取整，再按中心放置取整，滑动时只是整体平移。
        // 取整按主界面坐标做、之后才减去这一层的偏移：抽屉开合时主界面平移小数个像素（dx），
        // 先减再取整的话人物在窗口里落在小数位置上，随 dx 来回跳一个像素，与垫在底下那一面也对不齐
        // 2D Rig 自己按亚像素位置画（见 gpu/rig.rs），不取整：取整的话滑到末尾慢下来时一个像素一个像素地跳。立绘也一样：只取整静止的位置，位移（shift）不取整。
        // 这一层的上缘（top，帘幕下面那一片落下途中带小数）取整到哪里，位移就从哪里补起，宽高也取整到设备像素。
        // 否则帘幕的几片算出的显示框差着半个像素、一个像素，同一帧里人物要画好几遍。
        // 显示框四周再放大一圈（STAGE_MARGIN）：动作伸出取景范围的部分也画得出来
        let b = if let Look::Gpu(_) = s.image {
            let [ml, mt, mr, mb] = STAGE_MARGIN;
            let (x, y) = (s.x + s.shift[0] - s.w * ml - dx, s.y + s.shift[1] - s.h * mt - snap(top));
            Rect::new(d.bounds.at() + Point::new(Px(x), Px(y)), Size::new(Px(snap(s.w * (1.0 + ml + mr))), Px(snap(s.h * (1.0 + mt + mb)))))
        } else {
            let (w, h) = (snap(s.w).max(1.0 / sf), snap(s.h).max(1.0 / sf));
            // 静止的位置取整，走动的位移按亚像素加上（见 Picture::place）
            let (x, y) = (snap(s.x + (s.w - w) * 0.5) - dx + s.shift[0], snap(s.y + (s.h - h) * 0.5) - top + s.shift[1]);
            Rect::new(d.exact.at() + Point::new(Px(x), Px(y)), Size::new(Px(w), Px(h)))
        };
        s.image.paint_shaded(b, s.shade, lighting, pane);
    }
}

#[cfg(test)]
mod tests {
    use super::{stand_size, switch_dy, Asset, Cast, DynamicImage, Look, Picture, RigClock, RgbaImage, Source, DIP, ENTER_DUR, HOP, RISE, SWAP_AT, SWITCH, ENTER_STAGGER, FOCUS_DUR, FOCUS_SHADE, MOVE_DUR, PAD_MIN, STAND_H};
    use crate::ai::stage::{parse_focus, Focus};
    use crate::data::store::VnCharacter;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn rig_clock_keeps_playback_time_at_low_and_variable_frame_rates() {
        for cadence in [[18, 18, 18], [65, 67, 18], [9, 23, 150]] {
            let mut clock = RigClock::default();
            let mut at = Instant::now();
            assert_eq!(clock.tick(at), 0.0);
            let mut total = 0.0;
            for ms in cadence.into_iter().cycle().take(300) {
                at += Duration::from_millis(ms);
                total += f64::from(clock.tick(at));
                assert_eq!(clock.tick(at), 0.0);
            }
            assert!((total - cadence.iter().sum::<u64>() as f64 / 10.0).abs() < 1e-5);
        }
    }

    #[test]
    fn rig_clock_drops_time_while_off_stage_or_suspended() {
        let mut clock = RigClock::default();
        let start = Instant::now();
        let after_gap = start + Duration::from_secs(3);
        assert_eq!(clock.tick(start), 0.0);
        assert_eq!(clock.tick(after_gap), 0.0);
        assert!((clock.tick(after_gap + Duration::from_millis(20)) - 0.02).abs() < 1e-6);
        assert!(clock.stop());
        assert_eq!(clock.tick(after_gap + Duration::from_millis(80)), 0.0);
    }

    #[test]
    fn stand_size_keeps_aspect_and_follows_only_the_window() {
        // 画面够宽：高度顶到上限；画面窄：按宽度整体缩小
        let (w, h) = stand_size(0.5, 1000.0, 800.0);
        assert_eq!(h, 800.0 * STAND_H);
        assert!((w / h - 0.5).abs() < 1e-5);
        let (w, h) = stand_size(1.0, 500.0, 800.0);
        assert!(h < 800.0 * STAND_H);
        assert!((w / h - 1.0).abs() < 1e-5);
    }

    #[test]
    fn actors_slide_in_and_out() {
        let mut c = Cast::default();
        // 页面还在落帘（入场进度 0）：先不登场
        c.direct(&[(1, 10, false)], 0.0, 0.0);
        assert_eq!(c.actors[&1].presence.target(), 0.0);
        c.direct(&[(1, 10, false)], 0.5, 0.1);
        let a = &c.actors[&1];
        assert_eq!((a.presence.target(), a.presence.value(0.1)), (1.0, 0.0), "从画面外滑进来");
        assert_eq!(a.side, 1.0, "站在正中：从右边进来");
        assert!(a.presence.value(0.1 + f64::from(ENTER_DUR) * 0.3) > 0.8, "抽屉的曲线前段迅速");
        assert_eq!(a.presence.value(0.1 + f64::from(ENTER_DUR)), 1.0);

        // 第二个人登场：第一个人以完整时长挤到左半边，第二个人从右边滑进来
        let t = 2.0;
        c.direct(&[(1, 10, false), (2, 20, false)], 1.0, t);
        assert!((c.actors[&1].x.value(t) - 0.5).abs() < 1e-4, "不跳变");
        assert!(c.actors[&1].x.value(t + f64::from(MOVE_DUR) * 0.5) > 0.25);
        assert_eq!(c.actors[&1].x.value(t + f64::from(MOVE_DUR)), 0.25);
        assert_eq!((c.actors[&2].presence.value(t), c.actors[&2].side), (0.0, 1.0));
        assert_eq!(c.actors[&2].presence.value(t + f64::from(ENTER_DUR)), 1.0, "只有一个人登场：不用等");

        // 第一个人退场：往左边滑出去，滑完才移走
        let t = 4.0;
        c.direct(&[(2, 20, false)], 1.0, t);
        assert!(c.actors[&1].leaving && c.actors[&1].side == -1.0);
        c.direct(&[(2, 20, false)], 1.0, t + f64::from(ENTER_DUR) * 0.5);
        assert!(c.actors.contains_key(&1));
        c.direct(&[(2, 20, false)], 1.0, t + f64::from(ENTER_DUR) + 0.01);
        assert!(!c.actors.contains_key(&1));
    }

    /// 打开页面时几个人一起登场：像抽屉里的条目那样按站位从左到右错峰出发，各自从近的一侧进来
    #[test]
    fn entering_together_staggers() {
        let mut c = Cast::default();
        c.direct(&[(1, 10, false), (2, 20, false)], 0.3, 0.0);
        let (a, b) = (&c.actors[&1], &c.actors[&2]);
        assert_eq!((a.side, b.side), (-1.0, 1.0));
        let half = f64::from(ENTER_STAGGER) * 0.5;
        assert!(a.presence.value(half) > 0.0 && b.presence.value(half) == 0.0, "第二个人晚一步出发");
        let end = f64::from(ENTER_DUR + ENTER_STAGGER);
        assert!(a.presence.value(end) == 1.0 && b.presence.value(end) == 1.0);
    }

    /// 图还没好：先不出现，好了再滑进来
    #[test]
    fn entrance_waits_for_the_image() {
        let mut c = Cast { unready: vec![10], ..Cast::default() };
        c.direct(&[(1, 10, false)], 1.0, 0.0);
        c.direct(&[(1, 10, false)], 1.0, 5.0);
        assert_eq!(c.actors[&1].presence.target(), 0.0, "图没好，不登场");
        c.unready.clear();
        c.direct(&[(1, 10, false)], 1.0, 6.0);
        assert_eq!(c.actors[&1].presence.value(6.0), 0.0, "图好了才从画面外出发");
        assert_eq!(c.actors[&1].presence.value(6.0 + f64::from(ENTER_DUR)), 1.0);
    }

    /// 打断：退场到一半又叫回来，从此刻的位置原路滑回去，不跳；退完了再登场，又从画面外滑进来
    #[test]
    fn calling_back_reverses_without_a_jump() {
        let mut c = Cast::default();
        let picks = [(1, 10, false)];
        c.direct(&picks, 0.5, 0.0);
        let t = 2.0;
        c.direct(&[], 0.5, t);
        assert!(c.actors[&1].leaving);
        let mid = c.actors[&1].presence.value(t + 0.1);
        assert!(mid > 0.0 && mid < 1.0);
        c.direct(&picks, 0.5, t + 0.1);
        let a = &c.actors[&1];
        assert!(!a.leaving);
        assert!((a.presence.value(t + 0.1) - mid).abs() < 1e-6, "反向不跳变");
        assert_eq!(a.presence.value(t + 0.1 + f64::from(ENTER_DUR) * f64::from(1.0 - mid) + 1e-3), 1.0, "时长按走过的比例缩短");

        let t = 4.0;
        c.direct(&[], 0.5, t);
        c.direct(&[], 0.5, t + f64::from(ENTER_DUR) + 0.01);
        assert!(!c.actors.contains_key(&1));
        c.direct(&picks, 0.5, t + 1.0);
        assert_eq!(c.actors[&1].presence.value(t + 1.0), 0.0);
        assert_eq!(c.actors[&1].presence.value(t + 1.0 + f64::from(ENTER_DUR)), 1.0);
    }

    /// 焦点变化：暗下去、亮回来都是渐变，中途反悔从此刻的亮度接着走；刚登场的人物不用演
    #[test]
    fn focus_fades_and_reverses_without_a_jump() {
        let chars = |id: u64, name: &str| VnCharacter { id, name: name.into(), on_stage: true, forms: Vec::new() };
        let chars = [chars(1, "A"), chars(2, "B")];
        let mut c = Cast::default();
        c.direct(&[(1, 10, false), (2, 20, false)], 1.0, 0.0);
        c.light(&chars, &Focus::Off, 0.0);
        assert_eq!(c.actors[&2].shade.target(), 1.0, "关掉焦点：都不变暗");
        c.actors.get_mut(&2).unwrap().presence = super::Tween::rest(1.0, super::DRAWER_EASE);
        c.actors.get_mut(&1).unwrap().presence = super::Tween::rest(1.0, super::DRAWER_EASE);

        c.light(&chars, &parse_focus("A"), 1.0);
        assert_eq!((c.actors[&1].shade.target(), c.actors[&2].shade.target()), (1.0, FOCUS_SHADE), "焦点不变，其余变暗");
        assert_eq!(c.actors[&2].shade.value(1.0), 1.0, "不跳变");
        let mid = 1.0 + f64::from(FOCUS_DUR) * 0.15;
        let half = c.actors[&2].shade.value(mid);
        assert!(half < 1.0 && half > FOCUS_SHADE);
        c.light(&chars, &parse_focus("A、B"), mid);
        assert!((c.actors[&2].shade.value(mid) - half).abs() < 1e-4, "中途反悔不跳变");
        assert_eq!(c.actors[&2].shade.target(), 1.0, "两个人都是焦点");

        // 无焦点（焦点在用户身上也是）：全都暗下去；还没走进画面的直接就位
        c.direct(&[(1, 10, false), (2, 20, false), (3, 30, false)], 0.0, 9.0);
        let all = [chars[0].clone(), chars[1].clone(), VnCharacter { id: 3, name: "C".into(), on_stage: true, forms: Vec::new() }];
        c.light(&all, &parse_focus("用户"), 9.0);
        assert_eq!(c.actors[&3].shade.value(9.0), FOCUS_SHADE);
        assert_eq!(c.actors[&1].shade.target(), FOCUS_SHADE);
    }

    /// 换到别的形象、没换完又换回来：旧形象不留在 prev 里，同一个形象不画两份
    #[test]
    fn switching_back_does_not_show_the_form_twice() {
        let mut c = Cast::default();
        c.direct(&[(1, 10, false)], 1.0, 0.0);
        c.direct(&[(1, 20, false)], 1.0, 1.0);
        assert_eq!((c.actors[&1].form, c.actors[&1].prev), (20, Some(10)));
        c.direct(&[(1, 10, false)], 1.0, 1.01);
        assert_eq!((c.actors[&1].form, c.actors[&1].prev), (10, None));
    }

    /// 悄悄换形象：不留旧形象、不跳；正在换的途中悄悄换也一样
    #[test]
    fn quiet_switch_has_no_transition() {
        let mut c = Cast::default();
        c.direct(&[(1, 10, false)], 1.0, 0.0);
        c.direct(&[(1, 20, true)], 1.0, 1.0);
        assert_eq!((c.actors[&1].form, c.actors[&1].prev, c.actors[&1].at), (20, None, None));
        c.direct(&[(1, 30, false)], 1.0, 2.0);
        assert_eq!(c.actors[&1].prev, Some(20));
        c.direct(&[(1, 40, true)], 1.0, 2.01);
        assert_eq!((c.actors[&1].form, c.actors[&1].prev), (40, None));
    }

    /// 立绘只留不透明的那一块（连同一圈透明边），预乘 alpha；整张透明的什么都不留
    #[test]
    fn picture_keeps_the_opaque_part_premultiplied() {
        let (w, h) = (500u32, 700u32);
        // 只有 (50, 60) 起 100×100 不透明，像素值编码自己的坐标；再放一个半透明的点
        let mut src = RgbaImage::new(w, h);
        for y in 0..100 {
            for x in 0..100 {
                src.put_pixel(50 + x, 60 + y, image::Rgba([x as u8, y as u8, 200, 255]));
            }
        }
        src.put_pixel(149, 159, image::Rgba([200, 100, 50, 128]));
        let pic = Picture::new(&DynamicImage::ImageRgba8(src));
        assert_eq!(pic.size, (w, h));
        let c = pic.crop.as_ref().expect("有不透明的部分");
        let pad = PAD_MIN.max((700.0 * super::PAD) as u32);
        assert_eq!((c.x, c.y, c.w, c.h), (50 - pad, 60 - pad, 100 + 2 * pad, 100 + 2 * pad));
        assert!(c.image.is_mipmapped());
        let px = c.image.pixels();
        let at = |x: u32, y: u32| &px[(((y - c.y) * c.w + x - c.x) * 4) as usize..][..4];
        assert_eq!(at(50 + 37, 60 + 52), &[37, 52, 200, 255], "RGBA");
        assert_eq!(at(149, 159), &[100, 50, 25, 128], "预乘");
        assert_eq!(at(c.x, c.y), &[0, 0, 0, 0], "四周的透明边");

        let blank = Picture::new(&DynamicImage::ImageRgba8(RgbaImage::new(30, 40)));
        assert!(blank.crop.is_none());
        assert_eq!(blank.aspect(), 0.75);
        // 不透明的贴着边：透明边在那一侧没有
        let edge = Picture::new(&DynamicImage::ImageRgba8(RgbaImage::from_pixel(20, 10, image::Rgba([1, 2, 3, 255]))));
        let c = edge.crop.as_ref().unwrap();
        assert_eq!((c.x, c.y, c.w, c.h), (0, 0, 20, 10));
    }

    /// 换形象的起落：从原位开始、回到原位，沉到底（换图的那一刻）最低、跳到最高为 -HOP；
    /// 按 60fps 取样时相邻两帧的速度变化不超过一个小量（段与段之间没有顿挫），整个过程只有这四个转折
    #[test]
    fn switch_dy_is_smooth_and_hits_its_keys() {
        assert_eq!(switch_dy(0.0), 0.0);
        assert_eq!(switch_dy(SWITCH), 0.0);
        assert!((switch_dy(SWAP_AT) - DIP).abs() < 1e-3);
        assert!((switch_dy(SWAP_AT + RISE) + HOP).abs() < 1e-3);
        let dt = 1.0 / 60.0;
        let ys: Vec<f32> = (0..=(SWITCH / dt) as usize + 1).map(|i| switch_dy(i as f32 * dt)).collect();
        let v: Vec<f32> = ys.windows(2).map(|w| w[1] - w[0]).collect();
        let jerk = v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jerk < 3.5, "相邻两帧的速度差 {jerk}px");
        let turns = v.windows(2).filter(|w| w[0] * w[1] < 0.0).count();
        assert!(turns <= 3, "往返次数 {turns}");
    }

    /// 录形象切换的时间表（只在设置了 SILKY_STATE_REC=<输出目录>、SILKY_STATE_IMG=<两张立绘所在目录> 时跑）：
    /// 真实时间里按 60fps 调 stage：0s 用 fear 登场、2.5s 换成 love、4.5s 换回 fear、6s 退场、7.5s 再登场，每一帧舞台上每张图的静止位置、尺寸、位移写进
    /// <输出目录>/sprites.csv，供 scripts/state_rec.py 把两张图按同一份几何叠出来录成视频
    #[test]
    fn record_form_switch_timeline() {
        let (Some(out), Some(img)) = (std::env::var_os("SILKY_STATE_REC"), std::env::var_os("SILKY_STATE_IMG")) else { return };
        let (out, img) = (PathBuf::from(out), PathBuf::from(img));
        std::fs::create_dir_all(&out).unwrap();
        let load = |name: &str| Source::Image(Picture::new(&image::open(img.join(name)).unwrap()));
        let form = |path: &str, source| Asset { kind: crate::data::store::FormKind::Image, path: path.into(), source, slots: Default::default(), _load: None };
        let mut c = Cast::default();
        c.assets.insert(10, form("fear.png", load("fear.png")));
        c.assets.insert(20, form("love.png", load("love.png")));
        let chars = [VnCharacter { id: 1, name: "A".into(), on_stage: true, forms: Vec::new() }];
        // 指针对上号：每个形象的贴图只有一份，舞台上的那张认得出是哪个形象
        let key = |c: &Cast| -> Vec<(*const (), u64)> {
            [10, 20].iter().filter_map(|&id| match &c.assets[&id].source {
                Source::Image(p) => p.crop.as_ref().map(|cr| (Arc::as_ptr(&cr.image).cast::<()>(), id)),
                _ => None,
            }).collect()
        };
        let ids = key(&c);
        let (frames, fps) = (19 * 30, 60.0);
        let start = Instant::now();
        c.epoch = start;
        let mut csv = String::from("frame,t,form,x,y,w,h,shade,dx,dy\n");
        for f in 0..frames {
            let ts = f as f64 / fps;
            if let Some(rest) = Duration::from_secs_f64(ts).checked_sub(start.elapsed()) {
                std::thread::sleep(rest);
            }
            let want = if (2.5..4.5).contains(&ts) { 20 } else { 10 };
            let picks = if (6.0..7.5).contains(&ts) { Vec::new() } else { vec![(1, want, false)] };
            let frame = c.stage(&picks, &chars, &Focus::Off, 1280.0, 720.0, 1.0, 1.0);
            for s in &frame.sprites {
                let which = match &s.image {
                    Look::Picture(p) => p.crop.as_ref().and_then(|cr| ids.iter().find(|(ptr, _)| *ptr == Arc::as_ptr(&cr.image).cast::<()>()).map(|x| x.1)),
                    _ => None,
                };
                csv += &format!("{f},{ts:.4},{},{:.2},{:.2},{:.2},{:.2},{:.4},{:.3},{:.3}\n", which.unwrap_or(0), s.x, s.y, s.w, s.h, s.shade, s.shift[0], s.shift[1]);
            }
            if frame.sprites.is_empty() {
                csv += &format!("{f},{ts:.4},0,0,0,0,0,0,0,0\n");
            }
        }
        std::fs::write(out.join("sprites.csv"), csv).unwrap();
    }
}
