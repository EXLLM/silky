use crate::{Glyph, Rect, Px, Point, Size, SpriteBlur, Pane};

use super::layout::BgRect;
use crate::rise::{
    config::CharRiseConfig,
    constants::*,
    select::Wave,
    text::{glide, Arranged},
    layout::{GlyphInst, Layout, Slot, Style},
};
use crate::rise::mix;

/// 模糊采样：Vogel 螺旋盘（黄金角）上的高斯加权点。
///
/// 旧实现按 r = R·√((i+½)/n) 布点、点数 ⌈10σ²⌉ 且上限 64，带来三种残影：
/// - 没有中心点：σ 在 0.3~1.3px 的收尾阶段只有 2~17 个副本，全部偏离原位约 1px，
///   不透明度已满，表现为字形双影 / 三影，直到 σ 跌破阈值才突然变清晰；
/// - σ 较大时点数封顶，间距随 σ 增长到 2~3px，远大于约 1px 的笔画，叠成颗粒状的离散副本；
/// - 点数每帧随 σ 变化，所有点的半径整体重排，雾化纹理逐帧闪动。
///
#[inline]
fn paint_static_slot(
    slot: &Slot,
    glyphs: &[GlyphInst],
    origin: Point<Px>,
    font_size: Px,
    color: crate::Hsl,
    pane: &mut Pane,
) {
    let by = origin.y + slot.row_top + slot.baseline;
    let gl = &glyphs[slot.glyph_start as usize..slot.glyph_end as usize];
    for g in gl {
        let at = Point::new(origin.x + g.x, by + g.y);
        pane.draw_glyph(at, Glyph { font: g.font_id, id: g.id, size: font_size, ink: (!g.emoji).then_some(color) });
    }
}

/// 中断的波扫过时字糊得最开的 σ（字号的几分之几），以及那时淡掉几分
const WAVE_BLUR_EM: f32 = 0.18;
const WAVE_FADE: f32 = 0.2;

/// 中断的波扫到这个字时，原地糊开、换上波的颜色，再清晰回来（不位移、不缩放）。没扫到（或已复原）返回 false，照常画
#[allow(clippy::too_many_arguments)]
fn paint_wave_slot(w: &Wave, layout: &Layout, slot: &Slot, glyphs: &[GlyphInst], pre: &Arranged, o: Point<Px>, margin: Px, pane: &mut Pane) -> bool {
    let (blur, tint) = w.at((o.x + slot.x + slot.advance * 0.5).as_f32(), (o.y + slot.row_top + pre.line_height * 0.5).as_f32());
    if blur <= 0.0 && tint <= 0.0 {
        return false;
    }
    let color = mix(ink_of(layout, slot, pre), w.color, tint);
    let sigma = (WAVE_BLUR_EM * pre.font_size.as_f32()).min(margin.as_f32() / 3.0) * blur;
    if sigma < SIGMA_MIN {
        paint_static_slot(slot, glyphs, o, pre.font_size, color, pane);
    } else {
        let m = Motion { opacity: 1.0 - WAVE_FADE * blur, sq: 1.0, shift: Px(0.0), rise: Px(0.0), sigma, inv_e: blur };
        let gl = &glyphs[slot.glyph_start as usize..slot.glyph_end as usize];
        paint_moving_blurred(pane, &pre.style, slot, gl, &m, o, pre.line_height, pre.font_size, color, None, margin);
    }
    true
}

/// 字槽的颜色：富文本按段着色，否则为默认颜色
#[inline]
pub fn slot_color(layout: &Layout, slot: &Slot, default: crate::Hsl) -> crate::Hsl {
    if slot.tint == 0 {
        default
    } else {
        layout.palette.get(slot.tint as usize).copied().unwrap_or(default)
    }
}

/// 字槽此刻的颜色：在 slot_color 之上按选中程度向选中色渐变
#[inline]
fn ink_of(layout: &Layout, slot: &Slot, pre: &Arranged) -> crate::Hsl {
    let color = slot_color(layout, slot, pre.color);
    match &pre.tint {
        Some(t) => mix(color, t.color, t.amounts.get(slot.ordinal as usize).copied().unwrap_or(0.0)),
        None => color,
    }
}

/// 已落定的字逐字绘制（有选中渐变时取代 line.paint）。row 为只画这一段竖直范围里的字（入场中的段落里已落定的行）
fn paint_tinted(layout: &Layout, pre: &Arranged, bounds: Rect<Px>, row: Option<(Px, Px)>, pane: &mut Pane) {
    let full = layout.full_slots(pre.line_height, pre.style.cfg.stagger_mode);
    let vis = pane.cull_mask();
    let rise = pre.tint.as_ref().and_then(|t| t.rise.as_ref());
    let back = pre.tint.as_ref().and_then(|t| t.back.as_ref());
    let wave = pre.tint.as_ref().and_then(|t| t.wave);
    let d = pre.style.cfg.duration.max(FINISH_EPS);
    let margin = pre.margin();
    let mut slots = full.slots.as_slice();
    if let Some((top, bot)) = row {
        let first = slots.partition_point(|s| s.row_top < top);
        slots = &slots[first..slots.partition_point(|s| s.row_top < bot)];
    } else if pre.reflow.is_none() {
        let top = vis.y - bounds.y - pre.line_height - margin;
        let bot = vis.y + vis.height - bounds.y + margin;
        let first = slots.partition_point(|s| s.row_top < top);
        slots = &slots[first..slots.partition_point(|s| s.row_top <= bot)];
    }
    for slot in slots.iter().filter(|s| !s.space) {
        let o = reflow_origin(pre, slot, bounds.at());
        let y = o.y + slot.row_top;
        if y + pre.line_height + margin < vis.y || y - margin > vis.y + vis.height {
            continue;
        }
        if wave.is_some_and(|w| paint_wave_slot(&w, layout, slot, &full.glyphs, pre, o, margin, pane)) {
            continue;
        }
        // 复制变色变回去：原来颜色的字在原位由虚到实地显出来（入场的模糊与淡入，不位移、不缩放），复制色在底下随它淡去
        if let Some(b) = back.and_then(|b| b.get(slot.ordinal as usize).copied()).filter(|b| *b > 0.0 && *b < 1.0) {
            let copied = pre.tint.as_ref().map_or(pre.color, |t| t.color);
            match motion_at(&pre.style, b, pre.font_size) {
                Phase::Hidden => paint_static_slot(slot, &full.glyphs, o, pre.font_size, copied, pane),
                Phase::Moving(m) => {
                    let m = Motion { sq: 1.0, shift: Px(0.0), rise: Px(0.0), ..m };
                    let mut under = copied;
                    under.a *= 1.0 - m.opacity;
                    if under.a > PAINT_ALPHA_EPS {
                        paint_static_slot(slot, &full.glyphs, o, pre.font_size, under, pane);
                    }
                    let gl = &full.glyphs[slot.glyph_start as usize..slot.glyph_end as usize];
                    paint_moving_blurred(pane, &pre.style, slot, gl, &m, o, pre.line_height, pre.font_size, ink_of(layout, slot, pre), None, margin);
                }
                Phase::Settled => paint_static_slot(slot, &full.glyphs, o, pre.font_size, ink_of(layout, slot, pre), pane),
            }
            continue;
        }
        // 复制变色：这个字正带着新颜色重新入场，原来颜色的字在底下随它显出而淡去
        let local = rise.and_then(|r| r.get(slot.ordinal as usize).copied()).filter(|l| *l > 0.0);
        match local.map(|l| motion_at(&pre.style, l / d, pre.font_size)) {
            Some(Phase::Hidden) => {
                paint_static_slot(slot, &full.glyphs, o, pre.font_size, slot_color(layout, slot, pre.color), pane);
            }
            Some(Phase::Moving(m)) => {
                let mut old = slot_color(layout, slot, pre.color);
                old.a *= 1.0 - m.opacity;
                if old.a > PAINT_ALPHA_EPS {
                    paint_static_slot(slot, &full.glyphs, o, pre.font_size, old, pane);
                }
                let gl = &full.glyphs[slot.glyph_start as usize..slot.glyph_end as usize];
                paint_moving_blurred(pane, &pre.style, slot, gl, &m, o, pre.line_height, pre.font_size, ink_of(layout, slot, pre), None, margin);
            }
            _ => paint_static_slot(slot, &full.glyphs, o, pre.font_size, ink_of(layout, slot, pre), pane),
        }
    }
}

/// 色块、删除线此刻该铺到哪（排版坐标）：已经开始入场的字里最靠右的那个字，按它的进度铺过去。
/// 铺在字前面的话，流式输出时字还在排队，色块先把一整行占满，伸到还没拉开的对话框外面、压到别的字上
fn reach(layout: &Layout, bg: &BgRect, right: Px, t: f64, st: &Style, d: f32) -> Px {
    let from = layout.slots.partition_point(|s| s.ordinal < bg.ordinal);
    let span = layout.slots[from..].iter().take_while(|s| s.ordinal < bg.ord_end);
    let (mut covered, mut any, mut waiting) = (Px(f32::NEG_INFINITY), false, false);
    for s in span {
        any = true;
        let p = (t - s.t0) as f32 / d;
        if p <= 0.0 {
            waiting = true;
        } else {
            covered = covered.max(s.x + s.advance * st.lut.eval(p.min(1.0)));
        }
    }
    if !any || !waiting { right } else { covered.min(right) }
}

/// 行内代码的底色块：画在文字之下，跟着已经开始入场的字往右铺，入场中随区间第一个字的不透明度曲线淡入，并与字一起由虚到实——
/// 同色的高斯阴影随入场褪去、σ 收到 0，清晰的底色同时显出（与 md_motion.rs 的块级装饰同一个办法）
pub fn paint_backgrounds(layout: &Layout, pre: &Arranged, bounds: Rect<Px>, pane: &mut Pane) {
    if layout.backgrounds.is_empty() {
        return;
    }
    let st = &*pre.style;
    let (d, stop) = (st.cfg.duration.max(FINISH_EPS), st.cfg.opacity_stop.max(FINISH_EPS));
    let settled = layout.settled_at(pre.elapsed);
    // 底色块的起始模糊：比字的模糊轻一些（色块大、边缘少，同样的 σ 看上去更糊）
    let sigma0 = st.cfg.blur_from * CODE_BG_BLUR;
    for bg in &layout.backgrounds {
        let (a, e) = if settled || bg.t0 == f64::NEG_INFINITY {
            (1.0, 1.0)
        } else {
            let p = (pre.elapsed - bg.t0) as f32 / d;
            if p <= 0.0 {
                continue;
            }
            (st.lut.eval((p / stop).min(1.0)), st.lut.eval(p.min(1.0)))
        };
        let mut c = bg.color;
        c.a *= a;
        if c.a <= PAINT_ALPHA_EPS {
            continue;
        }
        let mut b = Rect::new(bounds.at() + bg.bounds.at(), bg.bounds.size());
        if !settled {
            b.width = reach(layout, bg, bg.bounds.right(), pre.elapsed, st, d).min(bg.bounds.right()) - bg.bounds.left();
            if b.width <= Px(0.0) {
                continue;
            }
        }
        let haze = c.a * (1.0 - e);
        if haze > PAINT_ALPHA_EPS && sigma0 > 0.0 {
            let mut hc = c;
            hc.a = haze;
            let shade = crate::Shade {
                color: hc,
                dx: Px(0.0), dy: Px(0.0),
                blur: Px((sigma0 * (1.0 - e).powf(BLUR_DECAY_EXP)).max(0.5)),
                spread: Px(0.0),
            };
            pane.draw_shades(b, crate::Radii::all(Px(4.0)), &[shade]);
            c.a *= e;
        }
        pane.draw_slab(crate::Slab::new(b).fill(c).radii(Px(4.0)));
    }
}

/// 删除线：画在文字之上，线头跟着入场的字自左向右划过去
pub fn paint_strikes(layout: &Layout, pre: &Arranged, bounds: Rect<Px>, pane: &mut Pane) {
    if layout.strikes.is_empty() {
        return;
    }
    let st = &*pre.style;
    let d = st.cfg.duration.max(FINISH_EPS);
    let settled = layout.settled_at(pre.elapsed);
    for bg in &layout.strikes {
        let right = if settled { bg.bounds.right() } else { reach(layout, bg, bg.bounds.right(), pre.elapsed, st, d) };
        let w = right - bg.bounds.left();
        if w <= Px(0.0) {
            continue;
        }
        // 1px 的线落在小数像素上会糊成两行浅灰。按静止位置对齐：带着零头平移时（见 Pane::glyph_shift）与字一起连续地走。
        // 只取对齐后的 y：线头还在往右划，x 不对齐；取整与布局同一种（round_edge），f32::round 在坐标变负时半个像素往另一边取
        let x = bounds.x + bg.bounds.left();
        let y = pane.snap_rect(Rect::new(Point::new(x, bounds.y + bg.bounds.top()), Size::new(w, bg.bounds.height))).y;
        let origin = Point::new(x, y);
        pane.draw_slab(crate::Slab::new(Rect::new(origin, Size::new(w, bg.bounds.height))).fill(bg.color));
    }
}

pub fn paint_finished(
    layout: &Layout,
    pre: &Arranged,
    bounds: Rect<Px>,
    pane: &mut Pane,
) {
    if pre.tint.is_some() || pre.reflow.is_some() {
        paint_tinted(layout, pre, bounds, None, pane);
        return;
    }
    let lh = pre.line_height;
    let vis = pane.cull_mask();
    let (top, bot) = (vis.y, vis.y + vis.height);
    for (line, info) in layout.lines.iter().zip(&layout.info) {
        let y0 = bounds.y + info.top;
        if y0 + info.height >= top && y0 <= bot {
            line.draw(Point::new(bounds.x, y0), lh, pane);
        }
    }
}

/// 删除处后面的字贴着正退回去的字的右缘走（见 RiseCache::exit_front）：从一行中间删掉字时，后面的字不一下子跳过去补位，
/// 而是被退场的字的右缘推着、随它平稳地滑回来，与光标同一条路（光标也贴着那条右缘，见 exit_tip）。
/// (row, ax, dx)：删除处所在视觉行的顶边与删除处的 x（排版坐标）、此刻往右偏多少。
/// 这一行删除处右边的部分挖出来按 dx 平移着画（逐字，取全文字槽），别的部分由 body 照常画
pub fn paint_with_tail(
    layout: &Layout,
    pre: &Arranged,
    bounds: Rect<Px>,
    (row, ax, dx): (Px, Px, Px),
    pane: &mut Pane,
    body: impl Fn(&mut Pane),
) {
    let o = bounds.at();
    let (y0, y1) = (o.y + row, o.y + row + pre.line_height);
    let far = Px(1.0e6);
    let (left, right) = (o.x - far, o.x + bounds.width + far);
    for r in [
        Rect::spanning(Point::new(left, o.y - far), Point::new(right, y0)),
        Rect::spanning(Point::new(left, y1), Point::new(right, o.y + bounds.height + far)),
        Rect::spanning(Point::new(left, y0), Point::new(o.x + ax, y1)),
    ] {
        pane.with_clip(r, |pane| body(pane));
    }
    let full = layout.full_slots(pre.line_height, pre.style.cfg.stagger_mode);
    let shifted = Point::new(o.x + dx, o.y);
    for slot in full.slots.iter().filter(|s| !s.space && s.row_top == row && s.x + Px(0.5) >= ax) {
        paint_static_slot(slot, &full.glyphs, shifted, pre.font_size, ink_of(layout, slot, pre), pane);
    }
}

/// 单个字槽此刻的入场形态
#[derive(Clone, Copy)]
pub struct Motion {
    pub opacity: f32,
    /// 缩放比
    pub sq: f32,
    pub shift: Px,
    pub rise: Px,
    pub sigma: f32,
    pub inv_e: f32,
}

#[derive(Clone, Copy)]
pub enum Phase {
    /// 尚未出发（或不透明度仍低于可见阈值）
    Hidden,
    Settled,
    Moving(Motion),
}

/// 按风格 st、线性进度 p（入场时长为单位）求字的形态。退场的字倒放同一条曲线：p 从当前值往回走到 0
pub fn motion_at(st: &Style, p: f32, font_size: Px) -> Phase {
    let cfg = &st.cfg;
    if !(p > 0.0) {
        return Phase::Hidden;
    }
    if p >= st.cutoff {
        return Phase::Settled;
    }
    let lut = &*st.lut;
    let e = lut.eval(p);
    let inv_e = 1.0 - e;
    let opacity = cfg.opacity_at(lut.eval((p / cfg.opacity_stop.max(FINISH_EPS)).min(1.0))).clamp(0.0, 1.0);
    if opacity <= PAINT_ALPHA_EPS {
        return Phase::Hidden;
    }
    let base = font_size.as_f32();
    // 缩放连续变化：运动中的字形按落定字号栅格化一次，缩放交给模糊精灵（见 Pane::draw_glyph_moving），不必分档
    let sq = cfg.scale_from + (1.0 - cfg.scale_from) * e;
    // 模糊按 (1-e)^BLUR_DECAY_EXP 消退，比线性消退保留更久的柔化尾巴；晕的大小再随字号与不透明度封顶（见 BLUR_BODY）
    let sigma = cfg.blur_from * inv_e.powf(BLUR_DECAY_EXP) * sq;
    let sigma = if cfg.blur_reach > 0.0 { (sigma * BLUR_BODY).min(cfg.blur_reach * base * sq * opacity.sqrt()) } else { sigma };
    Phase::Moving(Motion {
        opacity,
        sq,
        shift: Px(cfg.shift_em * base * inv_e),
        rise: Px(cfg.rise_em * base * inv_e),
        sigma,
        inv_e,
    })
}

/// 退场的字此刻的形态：还没轮到它倒放时停在落定状态（清晰、不透明、在原位），按静止的形态画出来；
/// 倒放到头（不可见）时为 None
pub fn exit_motion(st: &Style, p: f32, font_size: Px) -> Option<Motion> {
    match motion_at(st, p, font_size) {
        Phase::Moving(m) => Some(m),
        Phase::Settled => Some(Motion {
            opacity: 1.0,
            sq: 1.0,
            shift: Px(0.0),
            rise: Px(0.0),
            sigma: 0.0,
            inv_e: 0.0,
        }),
        Phase::Hidden => None,
    }
}

/// 字槽在时刻 t 的入场阶段与形态。绘制与摆放（emoji 副本、裁切前缘）共用，保证两处一致
pub fn slot_phase(slot: &Slot, pre: &Arranged) -> Phase {
    let st = &*pre.style;
    let local = (pre.elapsed - slot.t0) as f32;
    if local <= 0.0 {
        return Phase::Hidden;
    }
    let d = st.cfg.duration;
    let p = if d > FINISH_EPS && !st.cfg.instant_enter { local / d } else { f32::INFINITY };
    motion_at(st, p, pre.font_size)
}

/// 入场中字形的绘制原点。CSS transform 从右向左作用：先绕字符中心 scale，再 translate（平移量不随缩放）
#[inline]
pub fn glyph_origin(slot: &Slot, g: &GlyphInst, m: &Motion, o: Point<Px>, lh: Px) -> Point<Px> {
    let center_x = slot.x + slot.advance * 0.5;
    Point::new(o.x + m.shift + center_x + (g.x - center_x) * m.sq, space_baseline(slot, m, o, lh) + g.y * m.sq)
}

/// 字槽此刻的基线（窗口坐标）：绕行中心缩放，再加上竖直位移
#[inline]
pub fn space_baseline(slot: &Slot, m: &Motion, o: Point<Px>, lh: Px) -> Px {
    let origin_local = lh * 0.5;
    o.y + slot.row_top + origin_local + (slot.baseline - origin_local) * m.sq + m.rise
}

/// 字槽此刻视觉右缘（相对 origin）；未出发的字不可见，返回 None
#[inline]
pub fn visual_right(slot: &Slot, phase: Phase) -> Option<Px> {
    match phase {
        Phase::Hidden => None,
        Phase::Settled => Some(slot.x + slot.advance),
        Phase::Moving(m) => {
            let center_x = slot.x + slot.advance * 0.5;
            Some(m.shift + center_x + slot.advance * 0.5 * m.sq)
        }
    }
}

/// clip_behind：每个字槽左侧的裁切线（相对 origin），即同一行中排在它前面的字此刻视觉右缘的最大值；
/// 字宽不足 min_travel_em 时裁切线再左移补足，保证窄字也有可见的滑动距离。
/// 行首的字没有裁切线（None），可以自左侧留白处滑入
/// 空格不算前缘：它没有字身可以“钻出”，空格后面的字照旧从前一个字身后滑出、滑过空格的位置，
pub fn clip_fronts(layout: &Layout, pre: &Arranged) -> Vec<Option<Px>> {
    let min_travel = Px(pre.style.cfg.min_travel_em * pre.font_size.as_f32());
    let mut out = vec![None; layout.slots.len()];
    for (line, info) in layout.lines.iter().zip(&layout.info) {
        // 前一个字在右边甚至别的方向上：“从前一个字身后滑出”无从说起，不裁切
        if line.is_bidi() {
            continue;
        }
        let mut row = None;
        let mut front: Option<Px> = None;
        for si in info.slots.clone() {
            let slot = &layout.slots[si];
            if row != Some(slot.row_top) {
                row = Some(slot.row_top);
                front = None;
            }
            if slot.space {
                continue;
            }
            let dx = pre.insertion_shift(slot);
            out[si] = front.map(|f| f - dx - (min_travel - slot.advance).max(Px(0.0)));
            if let Some(r) = visual_right(slot, slot_phase(slot, pre)) {
                let r = r + dx;
                front = Some(front.map_or(r, |f| f.max(r)));
            }
        }
    }
    out
}

/// 位移、缩放与模糊可能伸出行框的最大距离，用于视口剔除与裁切区域
#[inline]
pub fn motion_margin(cfg: &CharRiseConfig, base: f32) -> Px {
    Px(cfg.rise_em.abs() * base + cfg.shift_em.abs() * base + cfg.blur_from * 3.0 + base * (1.0 - cfg.scale_from).abs())
}

/// 羽化裁切的过渡带 [x0, x1]（窗口坐标）。c 为裁切线，depth 为字身左缘藏在裁切线后面的深度（c − 字身左缘，已露出时为负）。
/// 左端固定在 c − FEATHER_EM/2，右端随 depth 收拢到 c + clamp(depth, 0, FEATHER_EM/2)：
/// - 藏得深（慢速输入时刚从前一个字身后钻出）：与裁切线对称，前一个字身上几乎不落墨，新字的切口也不是一刀硬边；
/// - 快速连续输入时几个字几乎同步滑动，字身只比裁切线靠左 1~2px。对称的过渡带会把每个字左侧约 4px 的笔画调淡，
///   整串字上出现一条条周期性的淡竖纹；右端收拢后过渡带只盖住字身左侧的模糊晕，笔画照常整份绘制。
///
/// 字身左缘贴着裁切线时 depth 本来就小、模糊也已基本消退，慢速输入的入场在最后这一小段才有差别：
/// 左侧笔画不再一直被调淡到落定那一帧才“啪”地变实
pub fn feather_span(c: Px, depth: Px, font_size: Px) -> (Px, Px) {
    let half = Px(FEATHER_EM * font_size.as_f32() * 0.5);
    (c - half, c + depth.clamp(Px(0.0), half))
}


/// 入场中的字：每个字形（emoji 也一样）交给渲染器的模糊精灵（先按两个方向各卷积一遍，再按一个贴图画出来），
/// 是真正的高斯模糊（CSS 的 filter: blur() 就是它）：
/// - σ 多大就模糊多大，不随帧预算截断；
/// - 墨量增益直接乘在模糊后的覆盖度上（再截到 1）；
/// - 羽化裁切的过渡带在着色器里逐像素按 smootherstep 渐显
#[allow(clippy::too_many_arguments)]
fn paint_moving_blurred(
    pane: &mut Pane,
    st: &Style,
    slot: &Slot,
    glyphs: &[GlyphInst],
    m: &Motion,
    o: Point<Px>,
    lh: Px,
    font_size: Px,
    color: crate::Hsl,
    clip: Option<Px>,
    margin: Px,
) {
    let cfg = &st.cfg;
    let mut c = color;
    c.a *= m.opacity;
    if c.a <= PAINT_ALPHA_EPS {
        return;
    }
    let center_x = o.x + m.shift + slot.x + slot.advance * 0.5;
    let half = slot.advance * 0.5 * m.sq;
    // 过渡带随字身藏在裁切线后面的深度收拢，见 feather_span
    let span = clip.map(|c| o.x + c).map(|c| feather_span(c, c - (center_x - half), font_size));
    let sigma = if !cfg.blur || m.sigma < SIGMA_MIN { 0.0 } else { m.sigma };
    let blur = SpriteBlur {
        sigma: Point::new(Px(sigma), Px(sigma * cfg.blur_aspect)),
        gain: 1.0 + cfg.blur_ink_gain * m.inv_e,
        fade: span,
    };
    let draw_glyphs = |pane: &mut Pane| {
        for g in glyphs {
            // 落定时的原点（与 paint_static_slot 一致）与此刻相对它的位移：字形按落定的样子栅格化一次，
            // 位移与缩放不取整地交给精灵，收尾时不会一格一格地跳，落定换成清晰字形时也不跳
            let rest = Point::new(o.x + g.x, o.y + slot.row_top + slot.baseline + g.y);
            let offset = glyph_origin(slot, g, m, o, lh) - rest;
            let glyph = Glyph { font: g.font_id, id: g.id, size: font_size, ink: None };
            if g.emoji {
                // emoji 是彩色贴图，不吃颜色：按元素不透明度淡入
                pane.with_opacity(m.opacity, |pane| {
                    pane.draw_glyph_moving(rest, offset, m.sq, glyph, blur);
                });
            } else {
                pane.draw_glyph_moving(rest, offset, m.sq, Glyph { ink: Some(c), ..glyph }, blur);
            }
        }
    };
    if let Some((x0, _)) = span {
        let top = o.y + slot.row_top - margin;
        let mask = Rect::spanning(Point::new(x0, top), Point::new(Px(1.0e5), top + lh + margin * 2.0));
        pane.with_clip(mask, draw_glyphs);
    } else {
        draw_glyphs(pane);
    }
}

fn reflow_origin(pre: &Arranged, slot: &Slot, o: Point<Px>) -> Point<Px> {
    match &pre.reflow {
        Some(r) => o + r.offset(slot.ordinal as usize, pre.elapsed),
        None => o,
    }
}

pub fn paint_animating(
    layout: &Layout,
    pre: &Arranged,
    bounds: Rect<Px>,
    pane: &mut Pane,
) -> bool {
    let t = pre.elapsed;
    let lh = pre.line_height;
    let o = bounds.at();

    let vis = pane.cull_mask();
    let vis_top = vis.y;
    let vis_bot = vis.y + vis.height;
    let margin = pre.margin();
    let wave = pre.tint.as_ref().and_then(|t| t.wave);

    for (line, info) in layout.lines.iter().zip(&layout.info) {
        let y0 = o.y + info.top;
        if pre.reflow.is_none() && (y0 + info.height + margin < vis_top || y0 - margin > vis_bot) {
            continue;
        }

        if pre.reflow.is_some() && (info.slots.is_empty() || t >= info.t_end) {
            paint_tinted(layout, pre, bounds, Some((info.top, info.top + info.height)), pane);
            continue;
        }
        if info.slots.is_empty() {
            if y0 + info.height >= vis_top && y0 <= vis_bot {
                if pre.tint.is_some() {
                    paint_tinted(layout, pre, bounds, Some((info.top, info.top + info.height)), pane);
                } else {
                    line.draw(Point::new(o.x, y0), lh, pane);
                }
            }
            continue;
        }

        if t >= info.t_end {
            if y0 + info.height >= vis_top && y0 <= vis_bot {
                for si in info.slots.clone() {
                    let slot = &layout.slots[si];
                    if !slot.space && !wave.is_some_and(|w| paint_wave_slot(&w, layout, slot, &layout.glyphs, pre, o, margin, pane)) {
                        paint_static_slot(slot, &layout.glyphs, o, pre.font_size, ink_of(layout, slot, pre), pane);
                    }
                }
            }
            continue;
        }

        if t <= info.t_min {
            continue;
        }

        // 字槽按阅读顺序排，行顶只增不减：只走看得见的几行，几万字的长段落也不用每帧从头过一遍
        let line = &layout.slots[info.slots.clone()];
        let from = info.slots.start + line.partition_point(|s| o.y + s.row_top + lh + margin < vis_top);
        let to = info.slots.start + line.partition_point(|s| o.y + s.row_top - margin <= vis_bot);
        let shown = if pre.reflow.is_some() { info.slots.clone() } else { from..to.max(from) };
        // 先画入场中的字（从后往前），再画已落定的字：窄字补足的那段滑动落在前一个字底下，前面的字始终完整盖在上面
        for si in shown.clone().rev() {
            let slot = &layout.slots[si];
            if slot.space {
                continue;
            }
            let Phase::Moving(m) = slot_phase(slot, pre) else { continue };
            let gl = &layout.glyphs[slot.glyph_start as usize..slot.glyph_end as usize];
            let clip = pre.clips.get(si).copied().flatten();
            let color = ink_of(layout, slot, pre);
            let o = reflow_origin(pre, slot, Point::new(o.x + pre.insertion_shift(slot), o.y));
            paint_moving_blurred(pane, &pre.style, slot, gl, &m, o, lh, pre.font_size, color, clip, margin);
        }
        for si in shown {
            let slot = &layout.slots[si];
            let o = reflow_origin(pre, slot, Point::new(o.x + pre.insertion_shift(slot), o.y));
            if !slot.space && matches!(slot_phase(slot, pre), Phase::Settled) && !wave.is_some_and(|w| paint_wave_slot(&w, layout, slot, &layout.glyphs, pre, o, margin, pane)) {
                paint_static_slot(slot, &layout.glyphs, o, pre.font_size, ink_of(layout, slot, pre), pane);
            }
        }
    }

    pre.elapsed < layout.end_time
}

/// 整段退场（RiseText::leave）：每个字自左向右依次从落定的样子倒放入场动画，间隔不超过 stagger、
/// 整段在 max_total_delay 内都出发；没有裁切。start 为退场开始的时刻（与 elapsed 同一时间轴）。返回是否还有字没退完
pub fn paint_leaving(layout: &Layout, pre: &Arranged, start: f64, bounds: Rect<Px>, pane: &mut Pane) -> bool {
    let st = &*pre.style;
    let cfg = &st.cfg;
    let d = cfg.duration.max(FINISH_EPS);
    let n = layout.slots.iter().filter(|s| !s.space).count();
    let step = if n > 1 { (cfg.max_total_delay / (n - 1) as f32).min(cfg.stagger) } else { 0.0 };
    let (o, lh, margin) = (bounds.at(), pre.line_height, pre.margin());
    let (mut k, mut more) = (0usize, false);
    for slot in layout.slots.iter().filter(|s| !s.space) {
        let t = (pre.elapsed - start) as f32 - step * k as f32;
        k += 1;
        let gl = &layout.glyphs[slot.glyph_start as usize..slot.glyph_end as usize];
        let color = slot_color(layout, slot, pre.color);
        match motion_at(st, st.cutoff - t.max(0.0) / d, pre.font_size) {
            Phase::Hidden => continue,
            Phase::Settled => paint_static_slot(slot, &layout.glyphs, o, pre.font_size, color, pane),
            Phase::Moving(m) => paint_moving_blurred(pane, st, slot, gl, &m, o, lh, pre.font_size, color, None, margin),
        }
        more = true;
    }
    more
}

/// 逐字折起、展开（RiseText::fold）：每个字按 by 给的进度（1 = 原样、0 = 折尽）画 fold 那一套入场此刻的样子，
/// clip_behind 的裁在自己的左缘——折起就是输入框里删掉一个字，展开就是打进一个字。进度为 1 的照常（自己的入场没放完的
/// 照常放），为 0 的不画。返回自己的入场是不是还没放完
pub fn paint_folding(layout: &Layout, pre: &Arranged, fold: &Style, by: &dyn Fn(usize, Rect<Px>) -> f32, bounds: Rect<Px>, pane: &mut Pane) -> bool {
    let (o, lh, fs) = (bounds.at(), pre.line_height, pre.font_size);
    let margin = pre.margin().max(motion_margin(&fold.cfg, fs.as_f32()));
    let vis = pane.cull_mask();
    for (si, slot) in layout.slots.iter().enumerate() {
        let top = o.y + slot.row_top;
        if slot.space || top + lh + margin < vis.y || top - margin > vis.y + vis.height {
            continue;
        }
        let base = slot_phase(slot, pre);
        if matches!(base, Phase::Hidden) {
            continue;
        }
        let p = by(si, Rect::new(Point::new(o.x + slot.x, top), Size::new(slot.advance, lh)));
        let gl = &layout.glyphs[slot.glyph_start as usize..slot.glyph_end as usize];
        let color = ink_of(layout, slot, pre);
        match (motion_at(fold, p * fold.cutoff, fs), base) {
            (Phase::Hidden, _) => {}
            (Phase::Settled, Phase::Moving(m)) => paint_moving_blurred(pane, &pre.style, slot, gl, &m, o, lh, fs, color, pre.clips.get(si).copied().flatten(), margin),
            (Phase::Settled, _) => paint_static_slot(slot, &layout.glyphs, o, fs, color, pane),
            (Phase::Moving(mut m), base) => {
                if let Phase::Moving(b) = base {
                    m.opacity *= b.opacity;
                }
                paint_moving_blurred(pane, fold, slot, gl, &m, o, lh, fs, color, fold.cfg.clip_behind.then_some(slot.x), margin);
            }
        }
    }
    pre.elapsed < layout.end_time
}

/// 页面缩放重新分行：各字形从原来的地方滑到新的位置（见 rise::text::Glide）。换了行的画两份：
/// 往上换的顺着读的方向，原来那份往左滑出去、淡掉，新的从行尾那头滑进来、淡入。按落定的样子画（缩放途中才有）
pub fn paint_gliding(pre: &Arranged, bounds: Rect<Px>, pane: &mut Pane) {
    let Some((laid, width, left)) = pre.glide.clone() else { return };
    let (o, fs, color) = (bounds.at(), pre.font_size, pre.color);
    laid.glided(glide::face(fs, pre.line_height), &[], width, left, |at, fade| {
        if fade == 0 {
            return;
        }
        let ink = crate::Hsl { a: color.a * f32::from(fade) / 255.0, ..color };
        pane.draw_glyph(Point::new(o.x + Px(at.x), o.y + Px(at.y)), Glyph { font: at.font, id: at.glyph, size: fs, ink: (!at.emoji).then_some(ink) });
    });
}

/// 退场中的字（删除时留下的副本）：倒放入场动画，裁切线是删除处此刻的位置，字退回它的身后
pub fn paint_ghosts(pre: &Arranged, bounds: Rect<Px>, pane: &mut Pane) {
    if pre.ghosts.is_empty() {
        return;
    }
    let margin = pre.margin();
    let st = &*pre.style;
    for g in pre.ghosts.iter().filter(|g| !g.slot.space) {
        let Some(m) = exit_motion(st, g.p, pre.font_size) else { continue };
        let clip = st.cfg.clip_behind.then_some(g.clip);
        paint_moving_blurred(
            pane, st, &g.slot, &g.glyphs, &m, bounds.at(), pre.line_height, pre.font_size, g.ink.unwrap_or(pre.color), clip, margin,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 还没轮到倒放的退场字停在落定形态（清晰、不透明、原位）；倒放到头后不再绘制
    #[test]
    fn waiting_exit_is_drawn_at_rest() {
        let st = Style::new(CharRiseConfig::default(), 15.0, 1.0);
        let rest = exit_motion(&st, st.cutoff, Px(15.0)).expect("落定的字照常画出");
        assert_eq!((rest.opacity, rest.sigma, rest.shift), (1.0, 0.0, Px(0.0)));
        assert!(exit_motion(&st, 0.0, Px(15.0)).is_none());
        let mid = exit_motion(&st, st.cutoff * 0.3, Px(15.0)).expect("倒放途中");
        assert!(mid.sigma > 0.0 && mid.shift < Px(0.0), "退场途中重新模糊、往回滑");
    }

    /// 藏得深时过渡带与裁切线对称；同步滑动、字身只比裁切线靠左一点时右端收拢，不再调淡字身左侧的笔画；
    /// 已露出（字身在裁切线右边）时过渡带全在裁切线左侧
    #[test]
    fn feather_follows_depth() {
        let fs = Px(14.0);
        let half = FEATHER_EM * 14.0 * 0.5;
        let c = Px(100.0);
        assert_eq!(feather_span(c, Px(12.0), fs), (c - Px(half), c + Px(half)));
        let (x0, x1) = feather_span(c, Px(1.0), fs);
        assert_eq!((x0, x1), (c - Px(half), c + Px(1.0)));
        assert!(x1 - (c - Px(1.0)) <= Px(2.0), "字身左侧被调淡的宽度不超过 2·depth");
        assert_eq!(feather_span(c, Px(-3.0), fs), (c - Px(half), c));
        let mut prev = feather_span(c, Px(-1.0), fs).1;
        for i in 0..80 {
            let x1 = feather_span(c, Px(i as f32 * 0.1), fs).1;
            assert!(x1 >= prev && x1 - prev <= Px(0.1 + 1e-4), "右端随 depth 连续变化");
            prev = x1;
        }
    }

    /// 晕的大小：起步时字还很淡、晕很小，随不透明度长到约 3.8px（15px 字号），再随入场消退，全程连续
    #[test]
    fn blur_follows_opacity_then_decays() {
        let st = Style::new(CharRiseConfig::default(), 15.0, 1.0);
        let sigma_at = |p: f32| match motion_at(&st, p, Px(15.0)) {
            Phase::Moving(m) => m.sigma,
            _ => 0.0,
        };
        assert!(sigma_at(0.01) < 1.6, "起步：{}", sigma_at(0.01));
        let peak = (1..100).map(|i| sigma_at(i as f32 * 0.01)).fold(0.0, f32::max);
        assert!((3.4..4.4).contains(&peak), "峰值：{peak}");
        let mut prev = sigma_at(0.2);
        for i in 21..100 {
            let s = sigma_at(i as f32 * 0.01);
            assert!(s <= prev + 1e-4, "消退途中不回升");
            prev = s;
        }
        let loading = Style::new(CharRiseConfig::loading(), 15.0, 1.0);
        let Phase::Moving(m) = motion_at(&loading, 0.05, Px(15.0)) else { panic!() };
        assert!(m.sigma > 5.0, "加载动画不封顶：{}", m.sigma);
    }

    /// 缩放随进度连续、只增不减地回到 1（不再分档：缩放交给模糊精灵，不按字号重新栅格化）
    #[test]
    fn scale_is_continuous_and_monotonic() {
        let st = Style::new(CharRiseConfig::default(), 15.0, 1.0);
        let mut prev = 0.0f32;
        for i in 1..2000 {
            let p = i as f32 / 2000.0 * st.cutoff;
            if let Phase::Moving(m) = motion_at(&st, p, Px(15.0)) {
                assert!(m.sq >= prev && (prev == 0.0 || m.sq - prev < 0.01), "p = {p}: {} after {prev}", m.sq);
                prev = m.sq;
            }
        }
        assert!(prev > 0.99);
    }
}
