//! 背景图的光影（见 view/settings/bg_light.rs、silky_sky 的 relight.rs）：盖在背景图上面，按受光图乘上去。
//!
//! - [`RelightHost`]：一个窗口一份，按深度图记着 silky_sky 的 Relight（深度纹理、受光图、管线）；
//! - [`RelightDraw`]：每帧新建的一次绘制，灯变了时 prepare 里重画受光图

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use silky_flat::renderer::{same_kind, CustomDraw, DrawContext, PrepareContext, PrimitiveInfo};
use silky_flat::wgpu;
use silky_sky::{cover_uv, Lamp, Relight, RelightLook, RelightPaint};

use crate::view::DepthMap;

/// 同时留着几张图的受光图
const KEEP: usize = 4;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

type PaintKey = [u32; 7];

fn paint_key(info: &PrimitiveInfo) -> PaintKey {
    let b = info.bounds;
    let [x, y, w, h, o] = [b.x, b.y, b.width, b.height, info.opacity].map(f32::to_bits);
    [x, y, w, h, o, info.viewport[0], info.viewport[1]]
}

/// 这次贴图用哪一份参数。显示框变了（窗口改大小、页面平移、淡入淡出）就是新的一份；满了换掉最久没用的那份，原地换：
/// 删掉最前面的再追加的话，后面的下标都往前挪了一格，这一帧已经写好参数的那次贴图画的时候按新下标取到别人的参数，
/// 受光图贴错地方（错位的一块暗影、亮块）
fn pick_slot(slots: &mut Vec<(PaintKey, u64)>, key: PaintKey, frame: u64, max: usize) -> usize {
    let slot = match slots.iter().position(|(k, _)| *k == key) {
        Some(s) => s,
        None if slots.len() < max => {
            slots.push((key, frame));
            slots.len() - 1
        }
        None => {
            let oldest = slots.iter().enumerate().min_by_key(|(_, (_, used))| *used).map_or(0, |(i, _)| i);
            slots[oldest].0 = key;
            oldest
        }
    };
    slots[slot].1 = frame;
    slot
}

struct Entry {
    depth: Arc<DepthMap>,
    device: Arc<wgpu::Device>,
    relight: Relight,
    stage: bool,
    /// 几次贴图各占的那一份参数（下标就是 Relight 里参数的位置，不挪）：显示框与最后一次用到它的那一帧
    slots: Vec<(PaintKey, u64)>,
}

#[derive(Default)]
pub(crate) struct RelightHost {
    entries: Mutex<Vec<Entry>>,
    pub(crate) lamp: Arc<LampHost>,
}

impl RelightHost {
    pub(crate) fn new() -> Arc<Self> {
        Arc::default()
    }
}

/// 舞台背景与人物共用的灯和当帧覆盖图。
#[derive(Default)]
pub(crate) struct LampHost {
    /// 灯、人物原画的明暗保留几成与眼睛里的反光有几成
    look: Mutex<Option<(RelightLook, [f32; 2])>>,
    gpu: Mutex<Option<(Arc<wgpu::Device>, Lamp)>>,
}

impl LampHost {
    pub(crate) fn set(&self, look: RelightLook, keep: f32, eyes: f32) {
        *lock(&self.look) = Some((look, [keep, eyes]));
    }

    pub(super) fn prepare<R>(&self, cx: &mut PrepareContext<'_>, f: impl FnOnce(&mut PrepareContext<'_>, &Lamp, RelightLook, [f32; 2]) -> R) -> Option<R> {
        let (look, keep) = (*lock(&self.look))?;
        let mut gpu = lock(&self.gpu);
        if gpu.as_ref().is_none_or(|(device, _)| !Arc::ptr_eq(device, cx.device)) {
            *gpu = Some((cx.device.clone(), Lamp::new(cx.device, cx.queue)));
        }
        let (_, lamp) = gpu.as_mut()?;
        lamp.set(&look, cx.info.viewport);
        Some(f(cx, lamp, look, keep))
    }

    pub(super) fn with_lamp<R>(&self, device: &Arc<wgpu::Device>, f: impl FnOnce(&Lamp) -> R) -> Option<R> {
        let gpu = lock(&self.gpu);
        let (_, lamp) = gpu.as_ref().filter(|(d, _)| Arc::ptr_eq(d, device))?;
        Some(f(lamp))
    }
}

/// 一次绘制：depth 这张图的光影，灯 look，圆角 radius（设备像素），不透明度 alpha（淡入）
pub(crate) struct RelightDraw {
    host: Arc<RelightHost>,
    depth: Arc<DepthMap>,
    look: RelightLook,
    radius: f32,
    alpha: f32,
    stage: bool,
}

impl RelightDraw {
    pub(crate) fn new(host: Arc<RelightHost>, depth: Arc<DepthMap>, look: RelightLook, radius: f32, alpha: f32) -> Self {
        Self { host, depth, look, radius, alpha, stage: false }
    }

    pub(crate) fn on_stage(mut self) -> Self {
        self.stage = true;
        self
    }
}

impl CustomDraw for RelightDraw {
    fn label(&self) -> [&'static str; 3] {
        ["relight.prep", "relight.backdrop", "relight.draw"]
    }

    fn prepare(&self, cx: &mut PrepareContext<'_>) {
        // 所有图元先 prepare，之后才 draw。这里绑定覆盖图，人物稍后写入同一张纹理。
        let mask = if self.stage && self.look.shadow > 0.0 && self.look.strength > 0.0 {
            self.host.lamp.prepare(cx, |cx, lamp, _, _| {
                lamp.begin_frame(cx.encoder, cx.frame, cx.info.viewport);
                lamp.shadow_mask(cx.frame)
            }).flatten()
        } else {
            None
        };
        let mut entries = lock(&self.host.entries);
        // 显卡换了（重置）的、没人再用的图都不要了
        entries.retain(|e| Arc::ptr_eq(&e.device, cx.device) && (Arc::ptr_eq(&e.depth, &self.depth) || Arc::strong_count(&e.depth) > 1));
        let i = match entries.iter().position(|e| e.stage == self.stage && Arc::ptr_eq(&e.depth, &self.depth)) {
            Some(i) => i,
            None => {
                if entries.len() >= KEEP {
                    entries.remove(0);
                }
                let d = &self.depth;
                let relight = Relight::with_depth(cx.device, cx.queue, &d.relight);
                entries.push(Entry { depth: d.clone(), device: cx.device.clone(), relight, stage: self.stage, slots: Vec::new() });
                entries.len() - 1
            }
        };
        let e = &mut entries[i];
        e.relight.update(cx.device, cx.queue, cx.encoder, &self.look);
        e.relight.set_actors(cx.device, mask.as_ref());
        let info = cx.info;
        let key = paint_key(&info);
        let slot = pick_slot(&mut e.slots, key, cx.frame, Relight::SLOTS as usize);
        let b = info.bounds;
        let rect = [b.x, b.y, b.width, b.height];
        let [w, h] = e.relight.size().map(|v| v as f32);
        let paint = RelightPaint { rect, uv: cover_uv([w, h], [rect[2], rect[3]]), viewport: info.viewport.map(|v| v as f32), opacity: self.alpha * info.opacity, radius: self.radius, actors: f32::from(mask.is_some()) };
        e.relight.paint(cx.device, cx.queue, info.target_format, slot as u32, &paint);
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        let entries = lock(&self.host.entries);
        let key = paint_key(&cx.info);
        let Some(e) = entries.iter().find(|e| e.stage == self.stage && Arc::ptr_eq(&e.depth, &self.depth)) else { return;
        };
        let Some(slot) = e.slots.iter().position(|(k, _)| *k == key) else { return;
        };
        e.relight.draw(cx.pass, slot as u32);
    }

    fn unchanged(&self, last: &dyn CustomDraw, _elapsed: f64) -> bool {
        same_kind::<Self>(last).is_some_and(|l| {
            // 人物移动时，影子也会改到人物矩形以外的背景。
            self.stage == l.stage && !(self.stage && self.look.shadow > 0.0 && self.look.strength > 0.0)
                && Arc::ptr_eq(&l.depth, &self.depth) && Arc::ptr_eq(&l.host, &self.host)
                && (l.look, l.radius, l.alpha) == (self.look, self.radius, self.alpha)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::pick_slot;

    /// 满了以后来了新的显示框：换掉最久没用的那份，别的下标一个都不动（这一帧先写好参数的那次贴图还取得到自己的）
    #[test]
    fn a_new_paint_never_moves_the_others() {
        let key = |n: u32| [n; 7];
        let mut slots = Vec::new();
        for n in 0..4 {
            assert_eq!(pick_slot(&mut slots, key(n), u64::from(n), 4), n as usize);
        }
        // 第 9 帧：先贴 3 号，再来一个新的
        assert_eq!(pick_slot(&mut slots, key(3), 9, 4), 3);
        let fresh = pick_slot(&mut slots, key(7), 9, 4);
        assert_eq!(fresh, 0, "换掉最久没用的 0 号");
        assert_eq!(slots.iter().position(|(k, _)| *k == key(3)), Some(3), "3 号还在原处");
        assert_eq!(pick_slot(&mut slots, key(8), 9, 4), 1, "再来一个换掉 1 号，不碰这一帧用过的");
    }
}
