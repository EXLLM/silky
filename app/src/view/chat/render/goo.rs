//! 消息框连同从它底下分裂出来的水滴（工具栏的底）画成一体：几块圆角矩形按三次多项式光滑并集融在一起（与 glass.wgsl 的 scene 同一个式子）。
//! - 玻璃：几块形状放进同一次玻璃绘制，融合半径按此刻融在一起的程度定（GlassLook::merge）；
//! - 实色：按同一个距离场描出轮廓（Path::from_field）。只描底下那一截（框再高也只取样几十行），上面照旧画圆角矩形，
//!   两者在一条对齐设备像素的横线上接上，接缝两边的覆盖率正好互补。
//!
//! 拽着时水滴从气泡底边鼓出来（还在气泡里的部分看不见），融着往下落，落定后连着颈挂在气泡底下；
//! 横着流开成一排按钮的底时（中途略扁一点，像一滩水铺开）颈往里缩、断开（bond），点下按钮时远端收到它身上、带着它滑回锚定那头（收短时略鼓）；
//! 收起时按入场倒过来的次序走：缩回一颗水滴就重新连上，连上了才被吸回气泡里（气泡吞下它时轻轻鼓一下，见 msg_actions.rs 的 Reveal::close）。
//! 工具栏有自己的样子时，流开到 HAND_AT 以后（已经与气泡分开）交给工具栏画，颜色、透明度从气泡的渐渐过渡过去（见 tint_mix 与 toolbar 的 BarFill）

use std::f32::consts::PI;

use silky_flat::*;

use crate::gpu::{paint_glass, paint_glass_fill, GlassLook, GlassShape, GLASS_MARGIN};
use crate::text::message::BarSpot;
use crate::util::smootherstep;
use crate::view::chat::msg_actions::{RevealState, BAR_H, HAND_AT, PILL_H};

use super::pace::{Pen, DROP_MERGE, NECK_W, PILL_OVER, SWELL_PX};

/// 点下按钮时还没换完颜色的话，按点下后的进度（几成 PRESS_HOLD）在这么久里换完
const PRESS_TINT: f32 = 0.6;
/// 水滴不是正圆：宽是高的这么多倍，圆角是高的这么多（流开到一半时变成两头全圆的长条）
const DROP_WIDE: f32 = 1.3;
const DROP_ROUND: f32 = 0.4;
/// 颈从框的底边往里伸进去多少（px）：与框融着，接缝看不出来
const NECK_ROOT: f32 = 10.0;
/// 实色按距离场描的那一截从框底往上多高（px）开始：盖得住鼓起来的底边与还没冒出来的水滴
const CUT_ABOVE: f32 = PILL_H + 8.0;
/// 水滴藏回框里的最后这么多 px（工具栏的竖直滑动离藏好还差多少）里融合退完（见 hidden_merge）
const HIDE_PX: f32 = 12.0;

/// 一块圆角矩形
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Blob {
    rect: Rect<Px>,
    radius: f32,
}

impl Blob {
    fn new(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Self {
        Self { rect: Rect::new(Point::new(Px(x), Px(y)), Size::new(Px(w.max(0.0)), Px(h.max(0.0)))), radius }
    }

    pub(super) fn parts(&self) -> (Rect<Px>, f32) {
        (self.rect, self.radius)
    }

    fn bottom(&self) -> f32 {
        f32::from(self.rect.y + self.rect.height)
    }

    /// 到它的边的有符号距离（里面为负）
    fn distance(&self, x: f32, y: f32) -> f32 {
        let (hw, hh) = (f32::from(self.rect.width) * 0.5, f32::from(self.rect.height) * 0.5);
        let (cx, cy) = (f32::from(self.rect.x) + hw, f32::from(self.rect.y) + hh);
        let r = self.radius.min(hw).min(hh).max(0.0);
        let (qx, qy) = ((x - cx).abs() - hw + r, (y - cy).abs() - hh + r);
        // 不用 hypot：它防溢出，慢好几倍，这里的数都是几百像素
        let (ox, oy) = (qx.max(0.0), qy.max(0.0));
        (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
    }
}

/// 消息框分出水滴要知道的：工具栏摆在哪、此刻的形态、锚在哪头，以及一排按钮的底归不归框画
#[derive(Clone)]
pub(super) struct Split {
    pub(super) spot: std::rc::Rc<BarSpot>,
    pub(super) st: RevealState,
    pub(super) user: bool,
    /// 展开以后的一排按钮的底也由框画（工具栏没有自己的颜色、取的是框的）
    pub(super) pill: bool,
}

/// 消息框与水滴此刻的样子
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Goo {
    /// 消息框（鼓起来之后的）
    body: Blob,
    /// 水滴（或一排按钮的底）
    drop: Option<Blob>,
    /// 水滴与框之间的颈
    neck: Option<Blob>,
    merge: f32,
}

// 与 glass_field.wgsl 的 blend3 使用相同的运算顺序。
fn blend3(mut distances: [f32; 3], k: f32) -> f32 {
    distances.sort_unstable_by(f32::total_cmp);
    let [a, b, c] = distances;
    let u = (k - (b - a)).max(0.0) / k;
    let v = (k - (c - a)).max(0.0) / k;
    a - k * (2.0 * u * u * u + v * v * v * (2.0 * (1.0 - u) + v)) / 12.0
}

impl Goo {
    /// base 是框没鼓起来时的样子
    pub(super) fn new(base: Rect<Px>, radius: f32, swell: f32, split: Option<&Split>) -> Self {
        let body = match swell_rect(base, swell) {
            Some((r, radius)) => Blob { rect: r, radius },
            None => Blob { rect: base, radius },
        };
        let mut goo = Self { body, drop: None, neck: None, merge: 0.0 };
        let Some(s) = split.filter(|s| s.pill || !handed_over(&s.st)) else { return goo };
        let (Some(bar), Some(under)) = (s.spot.bar.get(), s.spot.under.get()) else { return goo };
        let off = Point::new(base.x - under.x, base.y - under.y);
        let (drop, neck) = drop_shape(Some(&body), bar + off, s.spot.pressed.get().map(|p| p + off), &s.st, s.user);
        (goo.drop, goo.neck, goo.merge) = (Some(drop), neck, DROP_MERGE * bond(&s.st) * hidden_merge(&s.st));
        goo
    }

    /// 与 glass_field.wgsl 的 scene 一致，三块时对三个距离一起融合。
    fn distance(&self, x: f32, y: f32) -> f32 {
        let k = self.merge.max(1e-3) * 1.5;
        let mut d = self.body.distance(x, y);
        if let (Some(drop), Some(neck)) = (&self.drop, &self.neck) {
            return blend3([d, drop.distance(x, y), neck.distance(x, y)], k);
        }
        for b in self.drop.iter().chain(self.neck.iter()) {
            let a = b.distance(x, y);
            let s = (k - (a - d).abs()).max(0.0) / k;
            d = a.min(d) - k * s * s * s / 6.0;
        }
        d
    }

    fn bounds(&self) -> Rect<Px> {
        self.drop.iter().chain(self.neck.iter()).fold(self.body.rect, |a, b| a.union(&b.rect))
    }

    /// 画成玻璃
    pub(super) fn paint_glass(&self, w: &mut Pane, look: GlassLook) {
        if self.drop.is_none() {
            paint_glass_fill(w, look, self.body.rect, self.body.radius);
            return;
        }
        let (all, m) = (self.bounds(), Px(GLASS_MARGIN));
        let outer = Rect::new(Point::new(all.x - m, all.y - m), Size::new(all.width + m * 2.0, all.height + m * 2.0));
        let mut shapes = vec![GlassShape::new(self.body.rect, self.body.radius).legible(1.0)];
        shapes.extend(self.drop.map(|b| GlassShape::new(b.rect, b.radius).legible(1.0)));
        shapes.extend(self.neck.map(|b| GlassShape::new(b.rect, b.radius)));
        paint_glass(w, look.merge(self.merge), outer, shapes);
    }

    /// 画成实色
    pub(super) fn paint_solid(&self, w: &mut Pane, color: Hsl) {
        let body = self.body;
        let slab = |w: &mut Pane| w.draw_slab(Slab::new(body.rect).fill(color).radii(Radii::all(Px(body.radius))));
        if self.drop.is_none() {
            slab(w);
            return;
        }
        let s = w.scale_factor().max(0.5);
        let top = f32::from(body.rect.y);
        let cut = ((body.bottom() - CUT_ABOVE).max(top + body.radius) * s).floor() / s;
        let (x0, x1) = (f32::from(body.rect.x) - 2.0, f32::from(body.rect.x + body.rect.width) + 2.0);
        let clip = |x: f32, y: f32, r: f32, b: f32| Rect::new(Point::new(Px(x), Px(y)), Size::new(Px((r - x).max(0.0)), Px((b - y).max(0.0))));
        w.with_clip(clip(x0, top - 2.0, x1, cut), slab);
        let all = self.bounds();
        let bottom = f32::from(all.y + all.height) + 2.0;
        // 水滴与颈的融合横着够不到的地方（光滑并集只在离它们 7/6 个融合半径以内改变符号）轮廓就是框自己的圆角矩形：照样画框，
        // 距离场只描水滴底下那一段。接缝在设备像素上、两边各自裁好，覆盖率互补；框很宽时取样少一大半（拽着时每帧都要描）
        let reach = self.merge * 1.5 * 7.0 / 6.0 + 2.0;
        let parts = || self.drop.iter().chain(self.neck.iter()).map(|b| (f32::from(b.rect.x), f32::from(b.rect.x + b.rect.width)));
        let lo = (((parts().map(|p| p.0).fold(f32::INFINITY, f32::min) - reach) * s).floor() / s).max(f32::from(all.x) - 2.0);
        let hi = (((parts().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max) + reach) * s).ceil() / s).min(f32::from(all.x + all.width) + 2.0);
        if lo > x0 {
            w.with_clip(clip(x0, cut, lo, bottom), slab);
        }
        if hi < x1 {
            w.with_clip(clip(hi, cut, x1, bottom), slab);
        }
        let area = clip(lo - 2.0, cut - 1.0, hi + 2.0, bottom);
        let path = Path::from_field(area, 1.0, |x, y| self.distance(x, y).max(cut - y));
        w.with_clip(clip(lo, cut - 2.0, hi, bottom), |w| w.draw_path(path, color));
    }
}

impl Split {
    /// 在消息框（画框的那一层）上记下它摆在哪，与工具栏的位置同一次摆放
    pub(super) fn watch(&self, ui: &mut Pen) {
        let spot = self.spot.clone();
        ui.spot(move |s| {
            spot.under.set(Some(s.at.at()));
            false
        });
    }
}

/// 一排按钮的底交给工具栏画了（流开到颈断开了）。点下按钮后收起时也一样：缩回到 HAND_AT 交回气泡画，颜色这时已退回气泡的（见 tint_mix）
pub(super) fn handed_over(st: &RevealState) -> bool {
    st.spread > HAND_AT
}

/// 水滴与气泡连着的程度：fuse 之外，流开时颈往里缩，流开到 HAND_AT 断开；缩回一颗时重新连上
fn bond(st: &RevealState) -> f32 {
    st.fuse * (1.0 - smootherstep((st.spread / HAND_AT).clamp(0.0, 1.0)))
}

/// 水滴藏在框里时还融着的几成：藏着的水滴贴着框的侧边（落点夹在框里只留 2px），融着就把框边顶出几 px；
/// 区域合上（不到半个像素）时水滴不再画，所以吸回去的最后 HIDE_PX 里融合跟着退完，框边慢慢收平，不在那一帧一下弹回
fn hidden_merge(st: &RevealState) -> f32 {
    smootherstep(((BAR_H + st.offset) / HIDE_PX).clamp(0.0, 1.0))
}

/// 工具栏有自己的样子时，此刻离它有几成（0 是气泡的样子）。展开时由颜色自己的弹簧定（颈断开才起步，比形状慢，见 RevealState::tint）；
/// 缩回时还要按流开的程度兜着：缩回到 HAND_AT、交回气泡画的那一刻必须正好是气泡的颜色，退色铺满整段缩回，不挤在最后几帧。
/// 点下按钮时还没换完的话接着平滑地换完，不一下跳过去；点下后收起时同样按流开的程度兜着退回去
pub(super) fn tint_mix(st: &RevealState) -> f32 {
    let spread = smootherstep((st.spread - HAND_AT) / (1.0 - HAND_AT));
    let m = st.tint.min(spread);
    st.press.map_or(m, |p| m.max(smootherstep(p.1 / PRESS_TINT).min(spread)))
}

/// 水滴（一排按钮的底）与颈此刻的样子。body 是消息框（鼓起来之后的；不知道时不夹住冒出来的地方、没有颈），
/// bar 是整排按钮不含竖直滑动的框，pressed 是点下的那个按钮的框
pub(super) fn drop_shape(body: Option<&Blob>, bar: Rect<Px>, pressed: Option<Rect<Px>>, st: &RevealState, user: bool) -> (Blob, Option<Blob>) {
    let r0 = PILL_H * 0.5;
    let (x0, y0, full) = (f32::from(bar.x), f32::from(bar.y), f32::from(bar.width).max(PILL_H * DROP_WIDE));
    let anchor = if user { x0 + full } else { x0 };
    let dock = if user { anchor - r0 * DROP_WIDE } else { anchor + r0 * DROP_WIDE };
    // 冒出来的程度：还藏在框里时小，落到停靠位置时是整颗
    let e = smootherstep((1.0 + st.offset / BAR_H).clamp(0.0, 1.0));
    let r = r0 * (0.38 + 0.62 * e);
    let hw = r * DROP_WIDE;
    let mut cy = y0 + st.offset + r0;
    let mut cx = dock;
    if let Some(b) = body {
        // 从框的底边冒出来：落点夹在框里（窄的框在正中），冒出来以后才挪到锚定的那头
        let (bx, bw) = (f32::from(b.rect.x), f32::from(b.rect.width));
        let (lo, hi) = (bx + hw + 2.0, bx + bw - hw - 2.0);
        let from = if lo <= hi { dock.clamp(lo, hi) } else { bx + bw * 0.5 };
        cx = from + (dock - from) * e;
        cy = cy.max(f32::from(b.rect.y) + r + 2.0);
    }
    // 横着流开：从锚定那头的一颗开始，略过整宽的那一点只往外鼓几 px；铺到一半时最扁，两头渐渐变圆
    let s = st.spread.max(0.0);
    let wide = 2.0 * hw + (full - 2.0 * r0 * DROP_WIDE).max(0.0) * s.min(1.0) + (s - 1.0).max(0.0) * PILL_OVER;
    let mut h = 2.0 * r * (1.0 - 0.1 * (PI * s.min(1.0)).sin());
    let mut x = if user { cx + hw - wide } else { cx - hw };
    let mut width = wide;
    // 点下按钮：远端收到它身上（留 PRESS_PAD），再拖在它后面、跟着它滑到锚定那头（紧挨着消息，见 glide_to）；
    // 贴着消息的那头不动，整条像卷尺收回水滴里。收得越短越鼓（水聚起来），到头时落回原高。
    // 收起时随展开的程度直接缩回锚定那头的一颗（不先退回半排的宽度）
    if let (Some((_, k)), Some(p)) = (st.press, pressed) {
        let (pe, held) = (smootherstep((k / PRESS_GATHER).min(1.0)), (s / 0.9).min(1.0));
        let reach = glide_to(bar, p, user);
        let (near, far) = if user { (x + width, x) } else { (x, x + width) };
        let edge = if user { f32::from(p.x) - PRESS_PAD } else { f32::from(p.x + p.width) + PRESS_PAD };
        let goal = edge + reach;
        let now = far + (edge + reach * glide(k, true) - far) * pe;
        let gathered = if (goal - far).abs() > 0.5 { ((now - far) / (goal - far)).clamp(0.0, 1.0) } else { pe };
        let (px, pw) = if user { (now, near - now) } else { (near, now - near) };
        let (x1, w1) = (cx - hw, 2.0 * hw);
        x = x1 + (px - x1) * held;
        width = w1 + (pw - w1) * held;
        h *= 1.0 + 0.12 * (PI * gathered).sin() * held;
    }
    let round = DROP_ROUND + (0.5 - DROP_ROUND) * smootherstep((s / 0.5).clamp(0.0, 1.0));
    let drop = Blob::new(x, cy - h * 0.5, width, h, h * round);
    // 颈：连着的时候挂着水滴，流开时往里缩细、断开
    let neck = body.and_then(|b| {
        let tie = ((bond(st) - 0.3) / 0.7).clamp(0.0, 1.0);
        let gap = (cy - r) - b.bottom();
        let nw = 2.0 * r * NECK_W * tie.powf(0.7) * (1.0 - 0.35 * smootherstep((gap / 12.0).clamp(0.0, 1.0)));
        let root = b.bottom() - NECK_ROOT;
        (nw >= 1.5 && cy > root + 1.0).then(|| Blob::new(cx - nw * 0.5, root, nw, cy - root, nw * 0.5))
    });
    (drop, neck)
}

/// 点下的按钮滑到头时离锚定那头的边多远（px），与收拢后的底左右各留的一样
const PRESS_PAD: f32 = 3.0;
/// 点下后底的远端在这几成 PRESS_HOLD 里收到按钮身上
const PRESS_GATHER: f32 = 0.45;
/// 点下的按钮从这几成 PRESS_HOLD 起往锚定那头滑，滑 PRESS_GLIDE 成；底的远端晚 PRESS_LAG 成跟上（拖在后面的一截尾巴）。
/// 最后一成多停在锚定那头，“……中”的流光扫完再收起
const PRESS_LEAVE: f32 = 0.06;
const PRESS_GLIDE: f32 = 0.74;
const PRESS_LAG: f32 = 0.09;

/// 点下的按钮要往锚定那头（水滴冒出来的地方，紧挨着消息）挪多远（px）：挪到头时它的边离那头 PRESS_PAD。
/// bar 是整排按钮的框，pressed 是那个按钮没挪时的框（两个是同一次摆放的，滚动着也对得上）
pub(super) fn glide_to(bar: Rect<Px>, pressed: Rect<Px>, user: bool) -> f32 {
    let full = f32::from(bar.width).max(PILL_H * DROP_WIDE);
    if user {
        f32::from(bar.x) + full - PRESS_PAD - f32::from(pressed.x + pressed.width)
    } else {
        f32::from(bar.x) + PRESS_PAD - f32::from(pressed.x)
    }
}

/// 点下后过了 k（几成 PRESS_HOLD）滑了几成：lag 为 true 时是拖在后面的底的远端
pub(super) fn glide(k: f32, lag: bool) -> f32 {
    let start = PRESS_LEAVE + if lag { PRESS_LAG } else { 0.0 };
    smootherstep(((k - start) / PRESS_GLIDE).clamp(0.0, 1.0))
}

/// 大气泡鼓起来的框：拽着时整个往外鼓 SWELL_PX，冒出水滴的底边多鼓一点；弹回时略瘪的那一下不画（框缩不进去）
pub(super) fn swell_rect(b: Rect<Px>, swell: f32) -> Option<(Rect<Px>, f32)> {
    let s = swell.max(0.0) * SWELL_PX;
    (s > 0.05).then(|| (Rect::new(Point::new(b.x - Px(s), b.y - Px(s)), Size::new(b.width + Px(s * 2.0), b.height + Px(s * 2.6))), 16.0 + s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_distances_match_the_integrated_minimum() {
        // 独立参考值：把三个均匀变量的生存函数相乘，在各断点间用辛普森精确积三次式。
        for b in 0..=16 {
            for c in b..=20 {
                let (b, c) = (b as f64 / 16.0, c as f64 / 16.0);
                let survival = |t: f64| (1.0 - t) * (1.0 + b - t).min(1.0) * (1.0 + c - t).min(1.0);
                let mut expected = -0.5;
                for pair in [0.0, b, c.min(1.0), 1.0].windows(2) {
                    let (l, r) = (pair[0], pair[1]);
                    expected += (r - l) * (survival(l) + 4.0 * survival((l + r) * 0.5) + survival(r)) / 6.0;
                }
                let (a, b, c) = (-3.0, 8.0 * b as f32 - 3.0, 8.0 * c as f32 - 3.0);
                for d in [[a, b, c], [a, c, b], [b, a, c], [b, c, a], [c, a, b], [c, b, a]] {
                    assert!((blend3(d, 8.0) - (8.0 * expected as f32 - 3.0)).abs() < 1e-6, "{d:?}");
                }
            }
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect<Px> {
        Rect::new(Point::new(Px(x), Px(y)), Size::new(Px(w), Px(h)))
    }

    /// 拽着时水滴从框底下冒出来、与框融成一体；落定以后是一颗分开的水滴，停在锚定那头
    #[test]
    fn the_drop_buds_from_the_box_and_falls_free() {
        let body = Blob { rect: rect(100.0, 0.0, 200.0, 60.0), radius: 16.0 };
        let bar = rect(60.0, 66.0, 240.0, PILL_H);
        let pulled = RevealState { area: 20.0, offset: -18.0, swell: 1.0, spread: 0.0, fuse: 1.0, tint: 0.0, press: None, words: [""; 2] };
        let (drop, neck) = drop_shape(Some(&body), bar, None, &pulled, true);
        assert!(neck.is_some(), "拽着时连着一截颈");
        let goo = Goo { body, drop: Some(drop), neck, merge: DROP_MERGE };
        let mid = f32::from(drop.rect.x + drop.rect.width * 0.5);
        assert!(goo.distance(mid, body.bottom() + 1.0) < 0.0, "框底与水滴之间是连着的");

        let docked = RevealState { area: BAR_H, offset: 0.0, swell: 0.0, spread: 0.0, fuse: 1.0, tint: 0.0, press: None, words: [""; 2] };
        let (drop, neck) = drop_shape(Some(&body), bar, None, &docked, true);
        assert!(neck.is_some(), "落定以后还连着颈挂着");
        assert_eq!(drop.rect, rect(300.0 - PILL_H * DROP_WIDE, 66.0, PILL_H * DROP_WIDE, PILL_H), "落在锚定那头的一颗整的，宽一点");
        assert!(drop.radius < PILL_H * 0.5 - 2.0, "不是正圆");

        let spreading = RevealState { spread: HAND_AT, ..docked };
        let (drop, neck) = drop_shape(Some(&body), bar, None, &spreading, true);
        assert!(neck.is_none(), "流开到 HAND_AT 时颈断了");
        let goo = Goo { body, drop: Some(drop), neck, merge: DROP_MERGE * bond(&spreading) };
        assert!(goo.distance(300.0 - PILL_H * 0.5, body.bottom() + 3.0) > 0.0, "框底与水滴之间分开了");
        assert_eq!(tint_mix(&spreading), 0.0, "断开的那一刻还是气泡的颜色");
        let folding = RevealState { spread: HAND_AT + 0.05, tint: 1.0, ..docked };
        assert!(tint_mix(&folding) < 0.02, "缩回到快连上时颜色已经差不多退回气泡的：{}", tint_mix(&folding));
    }

    /// 流开到整宽时就是整排按钮的框；铺到一半时略扁
    #[test]
    fn the_drop_spreads_into_the_bar() {
        let bar = rect(60.0, 66.0, 240.0, PILL_H);
        let st = RevealState { area: BAR_H, offset: 0.0, swell: 0.0, spread: 1.0, fuse: 0.0, tint: 1.0, press: None, words: [""; 2] };
        let full = drop_shape(None, bar, None, &st, false).0.rect;
        assert!([full.x - bar.x, full.y - bar.y, full.width - bar.width, full.height - bar.height].iter().all(|d| f32::from(*d).abs() < 1e-3), "{full:?}");
        let half = drop_shape(None, bar, None, &RevealState { spread: 0.5, ..st }, false).0;
        assert!(f32::from(half.rect.height) < PILL_H - 2.0 && half.rect.x == bar.x);
    }

    /// 点下远处的按钮：贴着消息的那头一直不动，远端一路往那头收（不回头），最后正好包着挪到那头的按钮
    #[test]
    fn a_pressed_button_glides_next_to_the_message() {
        let bar = rect(60.0, 66.0, 240.0, PILL_H);
        let pressed = rect(80.0, 66.0, 50.0, PILL_H);
        assert_eq!(glide_to(bar, pressed, true), 300.0 - PRESS_PAD - 130.0);
        let at = |k: f32| {
            let st = RevealState { area: BAR_H, offset: 0.0, swell: 0.0, spread: 1.0, fuse: 0.0, tint: 1.0, press: Some((crate::view::chat::msg_actions::MsgAction::Copy, k)), words: [""; 2] };
            drop_shape(None, bar, Some(pressed), &st, true).0.rect
        };
        let mut last = f32::from(at(0.0).x);
        for i in 1..=100 {
            let r = at(i as f32 / 100.0);
            assert!((f32::from(r.x + r.width) - 300.0).abs() < 1e-3, "贴着消息的那头不动：{r:?}");
            assert!(f32::from(r.x) >= last - 1e-3, "远端不往回走");
            last = f32::from(r.x);
        }
        let end = at(1.0);
        assert!((f32::from(end.x) - (300.0 - 50.0 - 2.0 * PRESS_PAD)).abs() < 1e-3, "{end:?}");
        assert!((f32::from(end.height) - PILL_H).abs() < 1e-3, "到头时落回原高");
        assert_eq!(glide(1.0, false), 1.0);
        assert!(glide(0.5, true) < glide(0.5, false), "远端拖在后面");
        // 点下后收起：缩回到 HAND_AT 交回气泡画的那一刻，颜色正好退回气泡的
        let st = RevealState { area: BAR_H, offset: 0.0, swell: 0.0, spread: HAND_AT, fuse: 1.0, tint: 1.0, press: Some((crate::view::chat::msg_actions::MsgAction::Copy, 1.0)), words: [""; 2] };
        assert!(!handed_over(&st) && tint_mix(&st) == 0.0);
        assert_eq!(tint_mix(&RevealState { spread: 1.0, ..st }), 1.0);
    }

    /// 吸回框里、区域快合上（水滴下一帧就不画了）时，框的轮廓已经与没有水滴时一样，不会一下弹回；收的途中框边是慢慢收平的
    #[test]
    fn the_swallowed_drop_leaves_the_outline_flat() {
        let base = rect(100.0, 0.0, 200.0, 44.0);
        let spot = std::rc::Rc::new(BarSpot::default());
        spot.bar.set(Some(rect(60.0, 50.0, 240.0, PILL_H)));
        spot.under.set(Some(Point::new(base.x, base.y)));
        let at = |offset: f32| {
            let st = RevealState { area: BAR_H + offset, offset, swell: 0.0, spread: 0.0, fuse: 1.0, tint: 0.0, press: None, words: [""; 2] };
            Goo::new(base, 16.0, 0.0, Some(&Split { spot: spot.clone(), st, user: true, pill: false }))
        };
        let plain = Goo::new(base, 16.0, 0.0, None);
        // 框右侧（水滴贴着的那边）往外鼓了多少
        let bulge = |g: &Goo| (0..=44).map(|y| plain.distance(301.0, y as f32) - g.distance(301.0, y as f32)).fold(0.0f32, f32::max);
        assert!(bulge(&at(-BAR_H + 0.5)) < 0.01, "最后一帧：{}", bulge(&at(-BAR_H + 0.5)));
        let mut last = bulge(&at(-BAR_H + HIDE_PX));
        for i in 1..=24 {
            let b = bulge(&at(-BAR_H + HIDE_PX * (1.0 - i as f32 / 24.0)));
            assert!(b <= last + 1e-4 && last - b < 0.6, "一帧收平太多：{last} → {b}");
            last = b;
        }
    }

    /// 实色描出来的轮廓与圆角矩形在接缝处接得上：接缝那一行里外都对
    #[test]
    fn the_solid_outline_meets_the_box_at_the_cut() {
        let body = Blob { rect: rect(0.0, 0.0, 120.0, 100.0), radius: 16.0 };
        let goo = Goo { body, drop: Some(Blob { rect: rect(80.0, 108.0, 36.0, 36.0), radius: 18.0 }), neck: None, merge: 0.0 };
        let cut = 100.0 - CUT_ABOVE;
        let area = rect(-2.0, cut - 1.0, 124.0, 150.0 - cut);
        let path = Path::from_field(area, 1.0, |x, y| goo.distance(x, y).max(cut - y));
        let b = path.bounds();
        assert!((f32::from(b.y) - cut).abs() < 1e-3, "从接缝开始：{b:?}");
        assert!((f32::from(b.y + b.height) - 144.0).abs() < 0.5 && f32::from(b.x).abs() < 0.5);
    }
}
