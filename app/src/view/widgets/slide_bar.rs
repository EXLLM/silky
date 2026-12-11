//! 亮条的画法与点选的回弹（`Press`）：点下就开始，绕自身中心缩一下再弹回，不变色、不虚化。
//! 滑动的位置由引擎自己走（silky_flat 的 Ui::bar、mark）。
//!
//! 页面自定义里亮条、灰条、文字变蓝各有开关。关掉亮条时它的位置只跟着光标，移开后就地淡出（`highlight_target`）。
//! 文字变蓝只标当前选中（确认了的）那一项，不跟光标与亮条走（`row_weight`）

use std::cell::Cell;
use std::time::Instant;

use silky_flat::*;

use crate::theme::look;
use crate::util::{alpha_linear, smootherstep};

/// 点选回弹（见 Press）：先用 BOUNCE_IN 秒平滑地缩到 1 - BOUNCE_DEPTH，再按欠阻尼弹簧弹回（过冲一次、约 2%）
const BOUNCE_IN: f32 = 0.1;
const BOUNCE_DEPTH: f32 = 0.08;
const BOUNCE_OMEGA: f32 = 20.0;
const BOUNCE_ZETA: f32 = 0.4;
/// 从 t0 到 now 过了几秒
fn since(now: Instant, t0: Instant) -> f32 {
    now.saturating_duration_since(t0).as_secs_f32()
}

/// 点选回弹此刻的缩放比；回弹结束（振幅不足半个像素）返回 None。
/// 缩入段以 smootherstep 收尾、速度为 0，弹回段从静止出发，两段衔接处速度连续
fn bounce_scale(t: f32) -> Option<f32> {
    if !t.is_finite() {
        return None;
    }
    if t < BOUNCE_IN {
        return Some(1.0 - BOUNCE_DEPTH * smootherstep(t.max(0.0) / BOUNCE_IN));
    }
    let t = t - BOUNCE_IN;
    if (-BOUNCE_ZETA * BOUNCE_OMEGA * t).exp() < 0.02 {
        return None;
    }
    Some(1.0 + crate::motion::spring::respond(-BOUNCE_DEPTH, 0.0, BOUNCE_OMEGA, BOUNCE_ZETA, t).0)
}

/// 一次点选回弹：被点中的项与点中的时刻，点下就开始。设置里的协议、模型、搜索、入口、头像形状与对话记录共用
pub(crate) struct Press {
    at: Instant,
}

impl Press {
    pub(crate) fn new() -> Self {
        Self { at: silky_flat::now() }
    }

    /// 被点中的项此刻的缩放比；回弹已结束返回 None
    pub(crate) fn scale(&self, now: Instant) -> Option<f32> {
        bounce_scale(since(now, self.at))
    }
}

/// 亮条的目标：画亮条时是光标所在项，否则当前选中项；不画亮条时只跟着光标
/// 光标离开一项时亮条留不留在那里：亮条开着时留在光标最后指过的项。触屏上手指抬起就没有光标了，
/// 留着就是一条不跟任何东西走的亮条，回到选中项
pub(crate) fn keep_hover() -> bool {
    look().bright_bar && !crate::MOBILE
}

pub(crate) fn highlight_target(hover: Option<usize>, current: Option<usize>) -> Option<usize> {
    if look().bright_bar { hover.or(current) } else { hover }
}

/// 一行文字与图标变蓝的程度：只有当前选中的那一项是蓝色，光标碰到的项不变色
pub(crate) fn row_weight(on: bool) -> f32 {
    if on && look().blue_ink { 1.0 } else { 0.0 }
}

/// 设置里换选中项时勾的交叉淡化的时长（MarkFade）
const MARK_FADE_SEC: f32 = 0.32;

/// 设置里的单选换了选中项时新旧两项的交叉淡化进度：模型列表里新的那一项的勾一笔画出来、旧的那一项的勾同时淡掉。
/// 灰条另外从旧的一项滑到新的一项（见 Kit::list_mark）。来回快点时从此刻的进度接着走
pub(crate) struct MarkFade {
    cur: Cell<Option<usize>>,
    old: Cell<Option<usize>>,
    /// 换选中项的时刻、换之前新旧两项各自的进度（快点时从这里接着走）
    at: Cell<Option<(Instant, f32, f32)>>,
    seen: Cell<bool>,
}

impl MarkFade {
    pub(crate) fn new() -> Self {
        Self { cur: Cell::new(None), old: Cell::new(None), at: Cell::new(None), seen: Cell::new(false) }
    }

    /// 每帧绘制时对照当前选中项：第一次只记下，不播放
    pub(crate) fn sync(&self, current: Option<usize>, now: Instant) {
        if !self.seen.replace(true) {
            self.cur.set(current);
            return;
        }
        if current == self.cur.get() {
            return;
        }
        let [(_, a_new), (_, a_old)] = self.marks(now);
        // 换回刚离开的那一项：它从此刻的进度接着回来
        let (from_new, from_old) = if current.is_some() && current == self.old.get() { (a_old, a_new) } else { (0.0, a_new) };
        self.old.set(self.cur.get());
        self.cur.set(current);
        self.at.set(Some((now, from_new, from_old)));
    }

    fn t(&self, now: Instant) -> Option<(f32, f32, f32)> {
        self.at.get().map(|(at, a, b)| (since(now, at), a, b))
    }

    /// [(新的选中项, 进度), (旧的选中项, 进度)]
    pub(crate) fn marks(&self, now: Instant) -> [(Option<usize>, f32); 2] {
        match self.t(now) {
            Some((t, from_new, from_old)) if t < MARK_FADE_SEC => {
                let k = smootherstep(t / MARK_FADE_SEC);
                [(self.cur.get(), from_new + (1.0 - from_new) * k), (self.old.get(), from_old * (1.0 - k))]
            }
            _ => [(self.cur.get(), 1.0), (None, 0.0)],
        }
    }

    pub(crate) fn animating(&self, now: Instant) -> bool {
        self.t(now).is_some_and(|(t, ..)| t < MARK_FADE_SEC)
    }
}

/// 画一块亮条（按矩形）：玻璃或实色。实色时 color 的透明度与 alpha（滑动的淡入淡出）相乘；
/// 玻璃时 alpha 是玻璃显现的程度，color 的透明度只是着色的浓淡（见 paint_glass_rect）：亮条的透明度调成 0 时玻璃亮条照样看得见，
/// 以前两者相乘，透明度为 0 的玻璃亮条整个不画，工具栏上光标移到按钮上什么也看不到
pub(crate) fn paint_bright_rect(pane: &mut Pane, r: Rect<Px>, radius: f32, color: Hsl, alpha: f32, glass: Option<crate::gpu::GlassLook>) {
    if alpha <= 0.004 || r.width <= Px(0.0) || r.height <= Px(0.0) {
        return;
    }
    match glass {
        Some(g) => crate::gpu::paint_glass_rect(pane, g, r, radius, 1.0, color, alpha),
        None => pane.draw_slab(Slab::new(r).fill(alpha_linear(color, color.a * alpha)).radii(Radii::all(Px(radius)))),
    }
}

#[cfg(test)]
mod tests {
    use super::bounce_scale;

    /// 点选回弹：缩进去、弹回时略微过冲一次，然后结束
    #[test]
    fn bounce_dips_then_springs_back_and_ends() {
        assert_eq!(bounce_scale(0.0), Some(1.0));
        let low = bounce_scale(0.1).unwrap();
        assert!(low < 0.93, "缩进去：{low}");
        let over = (0..60).filter_map(|k| bounce_scale(0.1 + k as f32 / 120.0)).fold(0.0_f32, f32::max);
        assert!(over > 1.0 && over < 1.04, "弹回时略微过冲：{over}");
        assert_eq!(bounce_scale(2.0), None, "回弹结束");
        assert_eq!(bounce_scale(f32::NAN), None);
    }
}
