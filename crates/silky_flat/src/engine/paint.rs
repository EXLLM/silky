//! 外观与发图元：算出每行现在的样子，只发变了的图元。

use std::rc::Rc;

use bytemuck::Zeroable;
use crate::flat::*;
use crate::*;
use smallvec::SmallVec;

use crate::frame::*;
use crate::motion::*;
use crate::paints::{self, Paints, WHITE};
use crate::slots::Rested;
use crate::style::*;
use crate::text::{Face, Glyphs, Laid};
use crate::ui::{STRIP_DRIVEN, STRIP_LINK, STRIP_PICK};

use super::*;

pub(super) fn solid_linked_bar(r: &Row) -> bool {
    !TOUCH && r.is(flag::BAR) && r.flags & (flag::DRAW | flag::MARK) == 0 && r.extra & (STRIP_LINK | STRIP_DRIVEN | STRIP_PICK) == STRIP_LINK
}

impl<A: 'static> Engine<A> {
    pub(super) fn shadow_count(&self, r: &Row) -> usize {
        if solid_linked_bar(r) { self.linked_shadows } else { r.style().paint.shadows.len() }
    }

    /// 亮条的投影参数用逻辑像素存，交接途中改缩放时也沿用同一进度。
    pub(super) fn bar_shadow(&self, r: &Row, turn: Option<&BarShadowTurn>, index: usize) -> Option<FlatPaint> {
        let shadow = r.style().paint.shadows.get(index).map(|s| {
            paints::shadow_entry(s, 0.0, paints::color(&self.mem.palette, s.ink), 1.0)
        });
        match turn {
            Some(turn) => turn.paint(index, shadow, self.now),
            None => shadow,
        }
    }

    /// 一个节点此刻看上去的外观
    /// 此刻自己的样子：换外观的过渡走到哪，不含悬停、按下
    pub(super) fn base_look(&self, r: &Row, at: u32) -> Look {
        match self.s.live[at as usize].as_deref().and_then(|l| l.turn) {
            Some(t) => t.at(self.now),
            None => paints::look(&self.mem.palette, &r.style().paint, ink_of(r)),
        }
    }

    pub(super) fn shown(&self, r: &Row, at: u32) -> Look {
        let st = r.style();
        let l = self.s.live[at as usize].as_deref();
        let mut look = self.base_look(r, at);
        let t = instant_of(self.now);
        for (p, f) in [(st.moves.hover, l.and_then(|l| l.hover)), (st.moves.press, l.and_then(|l| l.press))] {
            if let (Some(p), Some(f)) = (p, f) {
                let k = f.value(t);
                if k > 0.0 {
                    let to = Look { ink: look.ink, ..paints::look(&self.mem.palette, p, Ink::NONE) };
                    look = look.mix(&to, k);
                }
            }
        }
        look
    }

    /// 自己的几条外观写进外观表：底、各层阴影、字色
    pub(super) fn write_own(&mut self, i: usize) {
        let at = self.slot[i];
        let (base, n) = self.s.own[at as usize];
        if n == 0 {
            return;
        }
        let r = self.cur.rows[i];
        let look = self.shown(&r, at);
        let p = &r.style().paint;
        let mut layer = self.layer.borrow_mut();
        let mut changed = layer.set_paint(base, paints::box_entry(p, &look, self.scale));
        for k in 0..n as usize - 2 {
            let shadow = p.shadows.get(k).map_or_else(FlatPaint::zeroed, |s| {
                paints::shadow_entry(s, p.radius, paints::color(&self.mem.palette, s.ink), self.scale)
            });
            changed |= layer.set_paint(base + 1 + k as u32, shadow);
        }
        let ink = self.sweep_entry(&r, at).unwrap_or_else(|| paints::ink_entry(look.ink));
        changed |= layer.set_paint(base + n - 1, ink);
        if changed {
            layer.touch(at, self.s.span[at as usize]);
        }
    }

    /// 墨染途中的字色：新颜色按阅读顺序扫过去。每个字在阅读序里的位置 s = (行号·宽 + 字的中线) / (行数·宽)，
    /// 锋面 front 从 0 走到 1 + soft，锋面后 soft 那一段软边里在 OKLab 里从旧色走到新色。
    /// 逐字的颜色由着色器算（shaders.wgsl 的 swept）；这条外观的 fill 是整体走到一半的颜色，给同一节点里不认墨染的图标用。
    /// 悬停、按下着的照旧整体过渡
    fn sweep_entry(&self, r: &Row, at: u32) -> Option<FlatPaint> {
        let l = self.s.live[at as usize].as_deref()?;
        if !r.style().moves.sweep || l.hover.is_some() || l.press.is_some() {
            return None;
        }
        let (t, ty) = (l.turn?, r.ty()?);
        if t.from.ink == t.to.ink {
            return None;
        }
        let (w, lh) = (self.s.out[at as usize].width.max(1.0), ty.line_height());
        let rows = (self.s.out[at as usize].height / lh).round().max(1.0);
        let soft = (SWEEP_SOFT * ty.size / (rows * w)).min(1.0);
        let k = t.progress(self.now);
        Some(FlatPaint {
            fill: paints::rgba(mix_oklab(t.from.ink, t.to.ink, k)),
            fill2: paints::rgba(t.from.ink),
            stroke: paints::rgba(t.to.ink),
            border: [w * self.scale, lh * self.scale, rows, 0.0],
            radii: [0.0; 4],
            gradient: [k * (1.0 + soft), soft, 0.0, 1.0],
        })
    }

    /// 一行的图元接到 out 后面
    fn emit(&mut self, i: usize, g: &mut dyn Glyphs, out: &mut Vec<FlatInst>) {
        self.emitted += 1;
        let at = self.slot[i] as usize;
        let r = self.cur.rows[i];
        let st = r.style();
        let p = &st.paint;
        self.s.stale[at] = false;
        let node = at as u32;
        let layer = self.layer.clone();
        let mut layer = layer.borrow_mut();
        let table = &mut *layer;
        // 会过渡的用自己的几条
        let own = owns(st) || r.is(flag::BAR);
        let shadows = self.shadow_count(&r);
        let n = shadows as u32 + 2;
        if own && self.s.own[at].1 != n || !own && self.s.own[at].1 > 0 {
            self.paints.release(self.s.own[at]);
            self.s.own[at] = if own { (self.paints.own(&mut table.paints, n), n) } else { (0, 0) };
        }
        let base = self.s.own[at].0;
        for k in 0..shadows {
            let id = if own { base + 1 + k as u32 } else { self.paints.of_shadow(table, &self.mem.palette, &p.shadows[k], p.radius, self.scale) };
            out.push(FlatInst::cover(node, flat_kind::SHADOW, id));
        }
        let lined = p.border.iter().any(|w| *w > 0.0) && p.stroke != Ink::NONE;
        if r.is(flag::DRAW) {
        } else if own || p.fill != Ink::NONE || p.fill2 != Ink::NONE || lined {
            let id = if own { base } else { self.paints.of_box(table, &self.mem.palette, p, self.scale) };
            if p.fill2 != Ink::NONE {
                out.push(FlatInst::cover(node, flat_kind::GRADIENT, id));
                if lined {
                    out.push(FlatInst::cover(node, flat_kind::BORDER, id));
                }
            } else if !own || p.visible() || st.moves.hover.is_some() || st.moves.press.is_some() || r.is(flag::BAR) {
                out.push(FlatInst::cover(node, flat_kind::BOX, id));
            }
        }
        if r.is(flag::ICON) {
            let id = if own { base + n - 1 } else { self.paints.of_ink(table, &self.mem.palette, r.ink()) };
            out.push(FlatInst::cover(node, flat_kind::PATH, id));
        }
        if r.worded() && !r.is(flag::DRAW) && !self.s.text_clipped[at] {
            let w = self.s.out[at].width;
            let sh = shaped_of(&mut self.s.shaped[at], &r, i as u32, &self.cur, &mut self.te);
            // 正在换的字：框途中比新字窄，按新字自己的宽度排
            let swapping = self.s.live[at].as_ref().and_then(|l| l.swap.as_ref()).filter(|s| r.is(flag::SWAP) && s.resize.is_some());
            let laid = swapping.map_or_else(|| sh.fit(self.s.rel[at].width, &self.te), |s| sh.laid(s.wrap, &self.te));
            let t = r.ty().expect("有字就有字样");
            let run = laid.run(g, self.scale, self.phased, self.glyph_zoom, t.into(), &sh.inks, w);
            for k in &run.insts {
                let ink = (k.style & 0xffff) as u16;
                let id = if k.kind() == flat_kind::COLOR && ink == 0 {
                    WHITE
                } else if own {
                    base + n - 1
                } else {
                    let ink = if r.ink() != Ink::NONE { r.ink() } else { Ink(ink) };
                    self.paints.of_ink(table, &self.mem.palette, ink)
                };
                out.push(FlatInst { node, style: k.style & !0xffff | id, ..*k });
            }
            self.s.run[at] = Some(run);
        }
        drop(layer);
        if own {
            self.write_own(i);
        }
        if r.prose() {
            self.emit_prose(i, g, out);
        }
    }

    /// 落定了的一段逐字入场的字：行内的底色、字、删除线
    fn emit_prose(&mut self, i: usize, g: &mut dyn Glyphs, out: &mut Vec<FlatInst>) {
        let at = self.slot[i] as usize;
        let Some(m) = self.s.prose[at].as_ref().and_then(|m| m.rest.as_ref()) else { return };
        let (layout, laid) = (m.layout.clone(), m.laid.clone());
        let p = &self.cur.proses[(self.cur.rows[i].extra >> 32) as usize];
        let (inks, face) = {
            let text = p.text.borrow();
            (text.inks(), Face { size: text.font_size.0, lh: text.line_height.0, align: TextAlign::Left })
        };
        let inks: SmallVec<[(u32, Ink); 1]> = inks.into_iter().map(|(n, c)| (n, self.mem.ink(c))).collect();
        let (node, s) = (at as u32, self.scale);
        let layer = self.layer.clone();
        let mut layer = layer.borrow_mut();
        let table = &mut *layer;
        let mut block = |paints: &mut Paints, mem: &mut Memory, rect: [f32; 4], c: Hsl, round: f32| {
            let p = Paint { fill: mem.ink(c), radius: round, ..Paint::NONE };
            let id = paints.of_box(table, &mem.palette, &p, s);
            out.push(FlatInst { rect, ..FlatInst::cover(node, flat_kind::BOX, id) });
        };
        for b in &layout.backgrounds {
            let r = b.bounds;
            block(&mut self.paints, &mut self.mem, [r.x.0 * s, r.y.0 * s, r.width.0 * s, r.height.0 * s], b.color, CHIP_ROUND);
        }
        laid.glide_at(self.now);
        let run = laid.run(g, s, self.phased, self.glyph_zoom, face, &inks, self.s.rel[at].width);
        for (n, k) in run.insts.iter().enumerate() {
            let ink = (k.style & 0xffff) as u16;
            let color = k.kind() == flat_kind::COLOR && ink == 0;
            let id = match run.fades.get(n).copied().filter(|f| *f < u8::MAX) {
                // 换了折法、换行的字正淡入淡出（见 Laid::glide_from）：按量化后的不透明度复用或分配临时表项，不污染调色板
                Some(f) => self.paints.of_faded(&mut layer, &self.mem.palette, Ink(if color { 0 } else { ink }), f),
                None if color => WHITE,
                None => self.paints.of_ink(&mut layer, &self.mem.palette, Ink(ink)),
            };
            out.push(FlatInst { node, style: k.style & !0xffff | id, ..*k });
        }
        let table = &mut *layer;
        for b in &layout.strikes {
            let r = b.bounds;
            let p = Paint { fill: self.mem.ink(b.color), ..Paint::NONE };
            let id = self.paints.of_box(table, &self.mem.palette, &p, s);
            out.push(FlatInst { rect: [r.x.0 * s, (r.y.0 * s).round(), r.width.0 * s, r.height.0 * s], ..FlatInst::cover(node, flat_kind::BOX, id) });
        }
    }

    /// 位置都定了：各段逐字入场的字走到此刻，落定了的当普通的字，别的这一帧自己画
    pub(crate) fn place_proses(&mut self, pane: &mut Pane) {
        let mut cue = 0;
        // 页面缩放途中先按估计的高度排一遍、量完再排一遍（见 table.rs 的 solve_table）：按头一遍的位置把露着的一片当成滚出去了复位，
        // 它就一直等着重新加载（落在输入框上方渐隐的那截里时永远等不到）。缩放途中不复位（连同落定后高度还在伸缩的那一小段，见 Pane::holds_rewinds），之后照常
        let zooming = pane.holds_rewinds();
        for k in 0..=self.proses.len() {
            let i = self.proses.get(k).map_or(usize::MAX, |i| *i as usize);
            while let Some(c) = self.cur.cues.get(cue).filter(|c| (c.row as usize) < i) {
                c.asked.set((c.ask)(&self.spot(c.row as usize)));
                cue += 1;
            }
            if i == usize::MAX {
                break;
            }
            let at = self.slot[i] as usize;
            let r = self.cur.rows[i];
            let (seen, _, clip, blur) = self.now_at(i);
            let sz = self.s.rel[at].size();
            let b = Rect::new(seen.at(), Size::new(Px(sz.width), Px(sz.height)));
            let mut m = self.s.prose[at].take().unwrap_or_default();
            let p = &self.cur.proses[(r.extra >> 32) as usize];
            p.placed.take();
            let mut text = p.text.borrow_mut();
            text.set_time(p.time.get());
            let plain = text.plain() && blur <= 0.05;
            let moves = text.moves();
            let edges = (b.top(), b.bottom());
            let (edge, gone) = if m.rest.is_some() && m.moves == moves && m.edges == edges {
                (false, false)
            } else {
                text.out_of_sight(b)
            };
            m.moves = moves;
            m.edges = edges;
            let fresh = text.cache().is_none_or(|c| c.is_fresh());
            // 露着一截的（上下缘在视口外）平时走逐字的那条路，好按行复位；缩放途中不复位（见 rewind_rows），照落定的字画，重新分行时一样滑
            let edge = edge && !zooming;
            if m.rest.is_some() && m.hash == r.text && m.width == sz.width && plain && !edge && !fresh {
                // 换了折法的字还在滑过来：每帧重画
                if m.rest.as_ref().is_some_and(|r| r.laid.gliding()) {
                    self.s.stale[at] = true;
                    self.any_p = true;
                    pane.request_frame();
                }
                self.s.prose[at] = Some(m);
                continue;
            }
            // 宽度变了（重新分行），或者旧的折法还在滑：新排出来的接着滑（见 Laid::glide_from）
            let rewrap = m.hash == r.text && (m.width != sz.width || m.rest.as_ref().is_some_and(|r| r.laid.gliding()));
            let old_w = m.width;
            (m.hash, m.width) = (r.text, sz.width);
            let old = m.rest.take();
            let was = old.is_some();
            if gone && !zooming {
                // 整片滚出去了：回到「没轮到」，滚回来时从头入场
                if let Some(c) = text.cache().filter(|_| !fresh) {
                    c.rewind();
                }
            } else {
                let placed = text.place_gauged(b, clip.map(|c| c.bounds), &mut m.gauge, pane);
                if plain && !edge && placed.done() {
                    let layout = placed.layout.clone();
                    let laid = Laid::of(&layout.lines, sz);
                    // 页面缩放重新分行（连同落定后高度还在伸缩的那一小段）：字从原来那行滑到新的位置
                    if let (true, true, Some(o)) = (zooming, rewrap, &old) {
                        let face = Face { size: text.font_size.0, lh: text.line_height.0, align: TextAlign::Left };
                        laid.glide_from(&o.laid, face, (old_w, sz.width), self.now);
                    }
                    m.rest = Some(Rested { laid: Rc::new(laid), layout });
                } else {
                    p.placed.replace(Some(placed));
                }
            }
            drop(text);
            if was || m.rest.is_some() {
                self.s.stale[at] = true;
                self.any_p = true;
            }
            self.s.prose[at] = Some(m);
        }
        for f in &self.cur.afters {
            f();
        }
    }

    fn spot(&self, i: usize) -> Spot {
        let at = self.slot[i] as usize;
        let (o, m) = (self.s.out[at], self.s.moved[at]);
        let x = |o: f32, m: f64| Px((f64::from(o) + m) as f32);
        let rest = Rect::new(Point::new(x(o.x, m.x), x(o.y, m.y)), Size::new(Px(o.width), Px(o.height)));
        Spot { rest, at: self.now_at(i).0 }
    }

    /// 摆在哪告诉要知道的；有要再写一遍的
    pub(crate) fn tell_spots(&mut self) {
        let mut again = false;
        for (row, f) in &self.cur.spots {
            again |= f(&self.spot(*row as usize));
        }
        self.cur.again |= again;
    }

    /// 都登记完了：排队的兑现
    pub(crate) fn take_cues(&mut self, pane: &mut Pane) {
        let mut again = false;
        for c in &self.cur.cues {
            again |= c.asked.take() && (c.take)();
        }
        for &i in &self.proses {
            let prose = &self.cur.proses[(self.cur.rows[i as usize].extra >> 32) as usize];
            if let Some(placed) = prose.placed.borrow_mut().as_mut() {
                prose.text.borrow().redeem(placed, pane);
            }
        }
        self.cur.again |= again;
    }

    /// 图元要重发
    pub(crate) fn unpainted(&self) -> bool {
        self.any_p
    }

    /// 上次问过之后设备像素比变过（页面缩放），并且摆好之后有要再写一遍的（量出的高度之类，见 tell_spots）
    pub(crate) fn take_rescaled(&mut self) -> bool {
        std::mem::take(&mut self.rescaled) && self.cur.again
    }

    /// 这一段字此刻自己画（还没落定）
    pub(super) fn wording(&self, i: usize) -> bool {
        self.s.prose[self.slot[i] as usize].as_ref().is_none_or(|m| m.rest.is_none())
    }

    /// 整页滚动时，只为裁切区附近的标签准备位图。保留行的排版，
    /// 滚到视口附近便当帧补上字；面板整体滑入时裁切区和文字一起移动。
    pub(crate) fn paint_visible_text(&mut self, g: &mut dyn Glyphs) {
        self.position_nodes();
        {
            let layer = self.layer.borrow();
            for &label in &self.labels {
                let i = label as usize;
                let row = &self.cur.rows[i];
                let at = self.slot[i] as usize;
                let node = &layer.nodes[at];
                let pad = (24.0 + row.ty().map_or(0.0, |ty| ty.size)) * self.scale;
                let top = node.rect[1] + layer.shift(node)[1];
                let clipped = node.clip > 0.0 && !self.cur.is_swept(i as u32) && {
                    let cut = layer.resolved_clip(node.clip as usize).rect;
                    top - pad >= cut[3] || top + node.rect[3] + pad <= cut[1]
                };
                if std::mem::replace(&mut self.s.text_clipped[at], clipped) != clipped {
                    self.s.stale[at] = true;
                    self.any_p = true;
                }
            }
        }
        self.paint(g);
        self.finish_nodes();
    }

    /// 把变了的图元发出来
    pub fn paint(&mut self, g: &mut dyn Glyphs) {
        // 缩放、相位或图集代次变化时，换字标签和已落定的正文也要重新取块。
        if g.generation() != self.generation {
            self.generation = g.generation();
            for &i in self.labels.iter().chain(&self.proses) {
                let at = self.slot[i as usize] as usize;
                if self.s.text_clipped[at] || (self.cur.rows[i as usize].prose() && self.wording(i as usize)) {
                    continue;
                }
                self.s.run[at] = None;
                self.s.stale[at] = true;
                self.any_p = true;
            }
        }
        if !self.any_p && !self.relist {
            if std::mem::take(&mut self.paths_due) {
                self.paths();
            }
            return;
        }
        let n = self.cur.rows.len();
        let mut fresh = std::mem::take(&mut self.next);
        fresh.clear();
        let layer = self.layer.clone();
        if !self.relist {
            // 行没增删：变了的各自重发，个数没变就地换掉，个数变了的从那里起挪尾巴
            let mut patches: SmallVec<[(u32, u32, u32); 16]> = SmallVec::new();
            let mut resized = 0;
            for i in 0..n {
                let at = self.slot[i] as usize;
                if !self.s.stale[at] {
                    continue;
                }
                let from = fresh.len() as u32;
                self.emit(i, g, &mut fresh);
                let len = fresh.len() as u32 - from;
                resized += usize::from(len != self.s.span[at].1);
                patches.push((i as u32, from, len));
            }
            let mut layer = layer.borrow_mut();
            let same = resized == 0;
            if !same {
                layer.redo();
            }
            // 多段变长时把结果接到临时缓冲的补丁之后，旧段和新段各读一遍。
            let merge = resized > 1;
            let prefix = fresh.len();
            let mut cursor = 0;
            let mut by = 0i64;
            let mut done = 0usize;
            for &(i, from, len) in &patches {
                if !same {
                    // 前面的改动累计挪了多少：两处改动之间的行跟着挪
                    for k in done..i as usize {
                        let sp = &mut self.s.span[self.slot[k] as usize];
                        sp.0 = (i64::from(sp.0) + by) as u32;
                    }
                }
                let sp = &mut self.s.span[self.slot[i as usize] as usize];
                let old = sp.0 as usize;
                sp.0 = (i64::from(sp.0) + by) as u32;
                let (a, was) = *sp;
                sp.1 = len;
                if merge {
                    fresh.extend_from_slice(&layer.insts[cursor..old]);
                    fresh.extend_from_within(from as usize..(from + len) as usize);
                    cursor = old + was as usize;
                    by += i64::from(len) - i64::from(was);
                    done = i as usize + 1;
                    continue;
                }
                let new = &fresh[from as usize..(from + len) as usize];
                if was == len {
                    layer.insts[a as usize..(a + was) as usize].copy_from_slice(new);
                    layer.touch(self.slot[i as usize], (a, len));
                    layer.patched(a, a + len);
                } else {
                    layer.insts.splice(a as usize..(a + was) as usize, new.iter().copied());
                    by += i64::from(len) - i64::from(was);
                }
                done = i as usize + 1;
            }
            if merge {
                fresh.extend_from_slice(&layer.insts[cursor..]);
                fresh.drain(..prefix);
                std::mem::swap(&mut fresh, &mut layer.insts);
            }
            if !same {
                for at in self.slot[done..n].iter().chain(self.ghosts.iter().flat_map(|g| &g.slots)) {
                    let sp = &mut self.s.span[*at as usize];
                    sp.0 = (i64::from(sp.0) + by) as u32;
                }
            }
        } else {
            // 行有增删：没变的整段拷过来，变了的重发
            let old = std::mem::take(&mut layer.borrow_mut().insts);
            let (mut a, mut b) = (0u32, 0u32);
            for i in 0..n {
                let at = self.slot[i] as usize;
                if self.s.stale[at] {
                    if b > a {
                        fresh.extend_from_slice(&old[a as usize..b as usize]);
                        (a, b) = (0, 0);
                    }
                    let from = fresh.len() as u32;
                    self.emit(i, g, &mut fresh);
                    self.s.span[at] = (from, fresh.len() as u32 - from);
                } else {
                    let (x, len) = self.s.span[at];
                    let to = fresh.len() as u32 + (b - a);
                    self.s.span[at] = (to, len);
                    if len == 0 {
                        continue;
                    }
                    if x == b && b > a {
                        b += len;
                    } else {
                        if b > a {
                            fresh.extend_from_slice(&old[a as usize..b as usize]);
                        }
                        (a, b) = (x, x + len);
                        self.s.span[at] = (fresh.len() as u32, len);
                    }
                }
            }
            if b > a {
                fresh.extend_from_slice(&old[a as usize..b as usize]);
            }
            for g in &self.ghosts {
                let mut to = fresh.len() as u32;
                for at in &g.slots {
                    let sp = &mut self.s.span[*at as usize];
                    sp.0 = to;
                    to += sp.1;
                }
                fresh.extend_from_slice(&g.insts);
            }
            let mut layer = layer.borrow_mut();
            layer.insts = std::mem::replace(&mut fresh, old);
            layer.redo();
        }
        self.next = fresh;
        (self.any_p, self.relist, self.paths_due) = (false, false, false);
        self.paths();
    }

    /// 图标的路径：摆在节点静止的位置上（在动的由节点表挪）
    fn paths(&mut self) {
        let s = self.scale;
        let layer = self.layer.clone();
        let mut layer = layer.borrow_mut();
        layer.paths.clear();
        // 连续缩放可能产生大量只用一次的精确尺寸，保留本帧正在使用的路径。
        if self.icon_cache.len() > 1024.max(self.icons.len() * 2) {
            let active: crate::FastMap<_, _> = self.icons.iter().map(|&j| {
                let width = self.s.rel[self.slot[j as usize] as usize].width;
                ((self.cur.rows[j as usize].extra as u32, width.to_bits()), ())
            }).collect();
            self.icon_cache.retain(|k, _| active.contains_key(&(k.0, k.1)));
        }
        for k in 0..self.icons.len() {
            let i = self.icons[k] as usize;
            let at = self.slot[i] as usize;
            let (a, n) = self.s.span[at];
            if n == 0 {
                continue;
            }
            let inst = a + n - 1;
            let o = self.s.out[at];
            // 图标按写的大小画，不按取整到像素的框
            let side = self.s.rel[at].width;
            let icon_id = self.cur.rows[i].extra as u32;
            let side_bits = side.to_bits();
            let make = self.icon_of;
            let l = self.s.live[at].as_ref();
            let (turns, dynamic) = match (l.and_then(|l| l.spin), l.and_then(|l| l.tilt)) {
                (Some(s), _) => (s.turns.fract(), true),
                (_, Some(t)) => (t.value(self.now), true),
                _ => (self.cur.rows[i].num[3], false),
            };
            let turned;
            let (path, hash) = if turns == 0.0 || dynamic {
                let (path, hash) = self.icon_cache.entry((icon_id, side_bits, 0)).or_insert_with(|| {
                    let p = make(icon_id, side);
                    let h = p.hash;
                    (p, h)
                });
                if turns == 0.0 {
                    (&*path, *hash)
                } else {
                    let c = Px(side * 0.5);
                    turned = path.rotated(Point::new(c, c), (turns * std::f32::consts::TAU).sin_cos());
                    let h = turned.hash;
                    (&turned, h)
                }
            } else {
                let key = (icon_id, side_bits, turns.to_bits());
                if !self.icon_cache.contains_key(&key) {
                    let base = self.icon_cache.entry((icon_id, side_bits, 0)).or_insert_with(|| {
                        let p = make(icon_id, side);
                        let h = p.hash;
                        (p, h)
                    });
                    let c = Px(side * 0.5);
                    let rot = base.0.rotated(Point::new(c, c), (turns * std::f32::consts::TAU).sin_cos());
                    let h = rot.hash;
                    self.icon_cache.insert(key, (rot, h));
                }
                let (p, h) = &self.icon_cache[&key];
                (p, *h)
            };
            let b = path.bounds().offset(Point::new(Px(o.x), Px(o.y))).scale(s);
            let (x0, y0) = (b.x.floor() - 1.0, b.y.floor() - 1.0);
            let (x1, y1) = ((b.x + b.width).ceil() + 1.0, (b.y + b.height).ceil() + 1.0);
            let rect = [x0 - o.x * s, y0 - o.y * s, x1 - x0, y1 - y0];
            let Some(g) = layer.insts.get_mut(inst as usize) else { continue };
            if g.rect != rect {
                g.rect = rect;
                layer.touch(at as u32, (inst, 1));
                layer.patched(inst, inst + 1);
            }
            layer.paths.push(FlatPath {
                edges: path.edges().clone(),
                hash,
                origin: [o.x, o.y],
                scale: s,
                bounds: [x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32],
                inst,
            });
        }
    }
}
