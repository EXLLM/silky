//! 节点表：把摆好的行变成渲染用的节点，连同揭开、折叠、分组、滚动。

use bytemuck::Zeroable;
use crate::flat::*;
use crate::fx::{ease_in_out, ease_out, press_bounce, APPEAR_BLUR, APPEAR_RISE};
use crate::*;
use smallvec::SmallVec;

use crate::layout_types::*;
use crate::frame::*;
use crate::motion::*;
use crate::paints::self;
use crate::slots::Acc;
use crate::style::*;
use crate::ui::{STRIP_BOUNCE, STRIP_DRAWER, STRIP_DRIVEN, STRIP_SLIDES, STRIP_SOFT_ENTRY, SWAP_RELOAD};

use super::*;
use super::paint::solid_linked_bar;

impl<A: 'static> Engine<A> {
    /// 各滚动区域走到此刻
    fn step_scrolls(&mut self) {
        let was = std::mem::take(&mut self.scrolling);
        self.uncovered = false;
        // 内容变高变矮了，下缘的渐隐也要重看
        for k in 0..self.scroll_rows.len() {
            let i = self.scroll_rows[k] as usize;
            if self.laid && self.cur.rows[i].style().fade > 0.0 {
                self.due(self.slot[i]);
            }
        }
        if self.cur.scrollers.is_empty() {
            return;
        }
        let s = self.scale;
        for k in 0..self.scroll_rows.len() {
            let i = self.scroll_rows[k] as usize;
            let Some(driver) = self.cur.scrollers.get(self.cur.rows[i].extra as usize).cloned() else { continue };
            let at = self.slot[i] as usize;
            let (o, m) = (self.s.out[at], self.s.moved[at]);
            let seen = self.screen(i);
            // 还没画过的先按排好的位置
            let origin = if seen[2] > 0.0 { Point::new(Px(seen[0] / s), Px(seen[1] / s)) } else { Point::new(Px(o.x + m.x as f32), Px(o.y + m.y as f32)) };
            let content = self.slot.get(i + 1).filter(|_| self.cur.rows[i].len > 1).map_or(Size::default(), |&c| self.s.out[c as usize].size());
            let side = driver.sideways();
            let content = if side { content.width } else { content.height };
            let round = |v: f32| (v * 100.0).round() / 100.0;
            driver.measured(Rect::new(origin, Size::new(Px(o.width), Px(round(o.height)))), round(content));
            let (y, moving) = driver.step(instant_of(self.now), s);
            self.scrolling |= moving;
            let to = if side { [y, 0.0] } else { [0.0, y] };
            if self.s.scroll[at] != to {
                self.s.scroll[at] = to;
                self.due(at as u32);
                self.mem.scroll.insert(self.cur.rows[i].id, to);
            }
        }
        for &(row, lo, hi, total) in &self.cur.windows {
            let at = self.slot[row as usize] as usize;
            let (y, h) = (self.s.scroll[at][1], self.s.out[at].height);
            self.uncovered |= y.max(0.0) < lo || (y + h).min(total) > hi;
        }
        // 停下来了：亮条、悬停看看光标底下是谁
        if was != self.scrolling {
            (self.bars_due, self.hover_due) = (true, true);
        }
    }

    /// 条目滚进视口时入场、完全滚出去的复位（见 Entry）
    fn step_reveals(&mut self) {
        let now = self.now;
        let laid = std::mem::take(&mut self.laid);
        for k in 0..self.cur.entries.len() {
            let (scroll, open, e, round) = self.cur.entries[k];
            let row = self.cur.rows[scroll as usize];
            if row.len < 2 {
                continue;
            }
            let at = self.slot[scroll as usize] as usize;
            let (vh, off) = (self.s.out[at].height, self.s.scroll[at][1]);
            let content = self.s.out[self.slot[scroll as usize + 1] as usize].y;
            let mut w = self.waves.get(&row.id).copied().unwrap_or(Wave { open: false, opened: now, rank: 0, prev: None, round });
            // 没重写、没重排、没滚、没开合：露出来的还是那些
            if !laid && w.open == open && w.prev == Some(off) && w.round == round {
                continue;
            }
            let turned = std::mem::replace(&mut w.open, open) != open;
            // 换了一轮：当作刚打开，不算滚动（换页时滚回顶上那一下不算）
            let anew = std::mem::replace(&mut w.round, round) != round;
            if (turned || anew) && open {
                (w.opened, w.rank, w.prev) = (now, 0, None);
            }
            let moved = w.prev.replace(off).map_or(0.0, |p| off - p);
            let scrolled = if moved > SCROLL_EPS { 1.0 } else if moved < -SCROLL_EPS { -1.0 } else { 0.0 };
            // 新露出来的：行、槽、方向（1 自下而上浮起、-1 自上而下落下）、上缘
            let mut fresh: SmallVec<[(u32, u32, f32, f32); 16]> = SmallVec::new();
            let mut last = f64::NEG_INFINITY;
            let start = if k == 0 { 0 } else { self.reveal_end[k - 1] };
            for j in start..self.reveal_end[k] {
                let (i, _) = self.reveal_rows[j];
                let at = self.slot[i as usize];
                let o = self.s.out[at as usize];
                let (top, h) = (o.y - content - off, o.height);
                let seen = if h > 0.0 && vh > 0.0 { (top + h).min(vh) - top.max(0.0) } else { 0.0 };
                let has_entry = self.s.live[at as usize].as_ref().is_some_and(|l| l.entry.is_some());
                if !has_entry && seen <= 0.0 {
                    continue;
                }
                if !has_entry {
                    self.due(at);
                }
                let it = self.s.live[at as usize].get_or_insert_with(Box::default).entry.get_or_insert(Entrance::HIDDEN);
                if turned {
                    it.shown = false;
                    if !open {
                        it.alpha.retarget(0.0, now, e.secs, 0.0, e.curve);
                        // 位移不再往回走，但不当场冻住（速度一下子掉到 0）：顺着此刻的速度、加速度滑一段停下。
                        // 缓出的起步斜率是 3，走 v·secs/3 起步就正好是此刻的速度（四次，见 ease.rs）
                        let (x, v, acc) = (it.dy.value(now), it.dy.velocity(now), it.dy.acceleration(now));
                        it.dy = Track::launch_with(x, v, acc, x + v * e.secs / 3.0, now, e.secs, 0.0, Curve::EASE_OUT);
                        self.live_mut(at);
                        continue;
                    }
                }
                if h <= 0.0 || vh <= 0.0 {
                    continue;
                }
                if it.shown {
                    if seen <= 0.0 {
                        *it = Entrance::HIDDEN;
                        self.due(at);
                    } else {
                        last = last.max(it.at);
                    }
                } else if open && seen >= REVEAL_AT.min(h * 0.5) {
                    let dir = if scrolled != 0.0 { scrolled } else if top + h * 0.5 > vh * 0.5 { 1.0 } else { -1.0 };
                    fresh.push((i, at, dir, top));
                }
            }
            if !fresh.is_empty() {
                fresh.sort_by(|a, b| a.3.total_cmp(&b.3));
                let since = now - w.opened;
                if scrolled == 0.0 && since < WAVE_WINDOW {
                    for &(i, at, ..) in &fresh {
                        let delay = e.delay + e.stagger * w.rank as f32 - since as f32;
                        w.rank += 1;
                        self.come_in(i, at, -1.0, &e, delay.clamp(0.0, WAVE_LAG));
                    }
                } else {
                    // 接在视口里还在排队的后面；同一帧露出好几个时先露出来的先动
                    let base = ((last - now) as f32 + e.stagger).max(0.0);
                    let n = fresh.len();
                    for (k, &(i, at, dir, _)) in fresh.iter().enumerate() {
                        let order = if dir > 0.0 { k } else { n - 1 - k };
                        self.come_in(i, at, dir, &e, (base + e.stagger * order as f32).min(e.lag));
                    }
                }
            }
            self.waves.insert(row.id, w);
        }
    }

    /// 第 i 行（槽 at）滚进视口：淡入、从 dir 那边落到原位。全局的文字效果开着时里面的字跟着重新加载（同消息滚回视口时），
    /// 字从条目开始动的那一刻起走，条目淡到一半时头几个字已经在升起了
    fn come_in(&mut self, i: u32, at: u32, dir: f32, e: &Entry, delay: f32) {
        let now = self.now;
        let it = self.live_mut(at).entry.get_or_insert(Entrance::HIDDEN);
        it.shown = true;
        let a = it.alpha.value(now);
        if a > 0.01 {
            // 还没淡出完（收起途中又打开）：从此刻的样子接着回到原位，接着此刻的速度与加速度折回（四次，见 ease.rs）
            let rest = e.secs * (1.0 - a);
            it.alpha.retarget(1.0, now, e.secs, 0.0, e.curve);
            it.dy = it.dy.carried(it.dy.value(now), 0.0, now, rest, 0.0, e.curve);
            it.at = now;
        } else {
            it.alpha.jump(0.0, 1.0, now, e.secs, delay, e.curve);
            it.dy.jump(dir * e.shift, 0.0, now, e.secs, delay, e.curve);
            it.at = now + f64::from(delay);
            self.reload_words(i as usize, now + f64::from(delay));
        }
    }

    /// 第 i 行连同里面要重新加载的字（见 text_fx.rs）从 at 起重新入场
    fn reload_words(&mut self, i: usize, at: f64) {
        let fx = text_fx();
        if !fx.on() {
            return;
        }
        let wave = fx.wave.then_some(fx.params);
        for c in i..i + self.cur.rows[i].len as usize {
            let r = &self.cur.rows[c];
            if r.is(flag::SWAP) && r.extra & SWAP_RELOAD != 0 {
                let slot = self.slot[c];
                self.live_mut(slot).swap.get_or_insert_with(Box::default).reload(at, wave);
            }
        }
    }

    /// 节点表：滚动、动画、排版挪动都只到这里为止。只算这一帧动过的
    pub fn nodes(&mut self) {
        self.position_nodes();
        self.finish_nodes();
    }

    pub(super) fn position_nodes(&mut self) {
        self.step_scrolls();
        self.step_reveals();
        for k in 0..self.pulse_rows.len() {
            self.due(self.slot[self.pulse_rows[k] as usize]);
        }
        let n = self.s.len().max(1);
        {
            let mut layer = self.layer.borrow_mut();
            if layer.nodes.len() < n {
                layer.nodes.resize(n, FlatNode::zeroed());
            }
        }
        if std::mem::take(&mut self.regroup) | self.all_due {
            self.tie();
        }
        self.step_groups();
        self.step_nodes();
        // 滚动和裁切已经更新。保留光晕的最大扩展范围，避免动画缩回时误停。
        self.pulse_visible = self.pulse_rows.iter().any(|&row| {
            let layer = self.layer.borrow();
            let n = &layer.nodes[self.slot[row as usize] as usize];
            if n.clip == 0.0 || self.cur.is_swept(row) {
                return true;
            }
            let [x, y, w, h] = self.placed(row as usize, &layer);
            let [l, t, r, b] = layer.resolved_clip(n.clip as usize).rect;
            let pad = PULSE_GROW * self.scale * 0.5;
            l < r && t < b && x - pad < r && x + w + pad > l && y - pad < b && y + h + pad > t
        });
        self.step_blurred();
    }

    pub(super) fn finish_nodes(&mut self) {
        if !self.bar_rows.is_empty() {
            let all = std::mem::take(&mut self.bars_due);
            // 只是外面整个挪了：光标底下换了谁还是要看。刚停稳的也要再摆一次，落到终点
            let stirred = std::mem::take(&mut self.stirred);
            if all || stirred || self.bars.values().any(|b| b.live || b.moving(self.now)) {
                self.step_bars(all);
                self.bar_nodes();
            }
        }
        self.strayed.clear();
        for r in self.stirs.drain(..) {
            self.stir[r as usize] = false;
        }
        let now = self.now;
        let mut layer = self.layer.borrow_mut();
        for g in &self.ghosts {
            let k = 1.0 - ease_in_out(((now - g.start) as f32 / g.secs).clamp(0.0, 1.0));
            for (&at, from) in g.slots.iter().zip(&g.from) {
                if let Some(n) = layer.nodes.get(at as usize).copied() {
                    layer.set_node(at, FlatNode { opacity: from * k, ..n }, self.s.span[at as usize]);
                }
            }
        }
    }

    /// 节点表全部重算（对照用：与只算动过的应当一样）
    #[cfg(test)]
    pub fn recompute(&mut self) {
        (self.all_due, self.bars_due) = (true, true);
        self.nodes();
    }

    /// 外面的组、裁切区
    fn above(&self, i: usize) -> [u32; 2] {
        let p = self.cur.parent[i];
        if p == u32::MAX {
            return [0, 0];
        }
        let at = self.slot[p as usize] as usize;
        let [group, clip] = self.s.tied[at];
        // 亮条不跟着栏里的内容滚：它的位置已经按内容滚到哪算了
        let inner = if self.cur.rows[i].is(flag::BAR) { 0 } else { self.s.recs[at].inner };
        [if inner != 0 { inner } else { group }, clip]
    }

    /// 会带着里面的一起动的行：自己占一组
    fn carries(&self, i: usize) -> bool {
        let r = &self.cur.rows[i];
        let st = r.style();
        let m = &st.moves;
        let still = st.paint.opacity == 1.0 && r.num[..3] == [0.0; 3] && !r.is(flag::PULSE) && !(m.hazy && r.num[3] > 0.0);
        let faded = |p: Option<&Paint>| p.is_some_and(|p| p.opacity != 1.0);
        let turning = || self.s.live[self.slot[i] as usize].as_ref().and_then(|l| l.turn).is_some_and(|t| t.from.opacity != 1.0 || t.to.opacity != 1.0);
        let swung = || self.cur.swing_of(i as u32).is_some();
        r.len > 1 && (!still || m.glide > 0.0 || m.enter > 0.0 || m.shift > 0.0 || m.grow > 0.0 || self.items[i] || faded(m.hover) || faded(m.press) || turning() || swung())
    }

    // 只提升绑定根下、子项全为普通叶子的硬裁切。嵌套裁切、滚动、渐隐和独立动画仍按窗口坐标求交。
    fn local_cut(&self, i: usize) -> bool {
        let r = &self.cur.rows[i];
        if r.len < 2 || self.cur.parent[i] != 0 || self.cur.pose_groups.first() != Some(&0) {
            return false;
        }
        let st = r.style();
        !st.scroll && !st.tall_clip && st.fade == 0.0 && r.extra == 0
            && st.moves == Moves::NONE && r.flags & !(flag::HIT | flag::BLOCK) == 0
            && self.s.live[self.slot[i] as usize].is_none()
            && self.cur.rows[i + 1..i + r.len as usize].iter().all(|child| {
                child.len == 1 && !child.style().clip && !child.style().scroll
                    && child.style().moves == Moves::NONE && child.flags & !(flag::HIT | flag::BLOCK) == 0
            })
    }

    /// 行变了：定下哪些行占一组、占一个裁切区，各个节点指着哪一组、裁在哪
    fn tie(&mut self) {
        let all = std::mem::take(&mut self.all_due);
        self.bearers.clear();
        let layer = self.layer.clone();
        let mut layer = layer.borrow_mut();
        // 绑定行已按先序排序，和节点一起扫描。未绑定的叶子不增加记录。
        let mut next_group = 0;
        for i in 0..self.cur.rows.len() {
            let at = self.slot[i] as usize;
            let r = &self.cur.rows[i];
            let (st, kids) = (r.style(), r.len > 1);
            let bound = self.cur.pose_groups.get(next_group) == Some(&(i as u32));
            next_group += usize::from(bound);
            let want = [(bound && kids) || self.carries(i), kids && st.scroll, st.clip || (kids && st.moves.grow > 0.0)];
            let mut recs = self.s.recs[at];
            for (rec, want) in [&mut recs.group, &mut recs.inner, &mut recs.cut].into_iter().zip(want) {
                if want && *rec == 0 {
                    *rec = self.record(&mut layer);
                    self.due(at as u32);
                } else if !want && *rec != 0 {
                    self.spare.push(std::mem::take(rec));
                    self.due(at as u32);
                }
            }
            self.s.recs[at] = recs;
            let [group, clip] = self.above(i);
            let local = want == [false, false, true] && group != 0 && clip == 0 && self.local_cut(i);
            if self.s.local_cut[at] != local {
                self.s.local_cut[at] = local;
                self.due(at as u32);
            }
            if !local && want.contains(&true) {
                self.bearers.push(i as u32);
            }
            let tied = [if recs.group != 0 { recs.group } else { group }, if recs.cut != 0 { recs.cut } else { clip }];
            if all || self.s.tied[at] != tied || self.s.over[at] != [group, clip] {
                (self.s.tied[at], self.s.over[at]) = (tied, [group, clip]);
                self.due(at as u32);
            }
        }
    }

    /// 一行自己的动：挪开、淡、糊
    fn motion(&self, i: usize) -> Acc {
        let mut a = Acc::STILL;
        let now = self.now;
        let at = self.slot[i] as usize;
        let r = &self.cur.rows[i];
        let st = r.style();
        let l = self.s.live[at].as_deref();
        // 亮条的位置另算（见 bar_nodes），num[0] 另有用处
        let [sx, sy, gone] = match l.and_then(|l| l.shift) {
            _ if r.is(flag::BAR) => [0.0, 0.0, r.num[2]],
            Some(go) => go.map(|t| t.value(now)),
            None => [r.num[0], r.num[1], r.num[2]],
        };
        let sx = match l.and_then(|l| l.hit) {
            Some(h) if !h.done(now) && !r.is(flag::BAR) => h.at(now).0,
            _ => sx,
        };
        let o = self.s.out[at].size();
        if st.moves.by_size {
            a.d[0] += sx * o.width;
            a.d[1] += sy * o.height;
        } else {
            a.d[0] += sx;
            a.d[1] += sy;
        }
        a.opacity *= (1.0 - gone).clamp(0.0, 1.0);
        if let Some(s) = self.cur.swing_of(i as u32) {
            let p = s.motion.pose(now - s.born);
            a.d[0] += p.offset.x.0;
            a.d[1] += p.offset.y.0;
            a.opacity *= p.opacity;
        }
        a.blur = a.blur.max(st.moves.blur * gone.clamp(0.0, 1.0));
        if st.moves.hazy {
            a.blur = a.blur.max(r.num[3]);
        }
        // 不透明度也跟着外观过渡
        a.opacity *= match l {
            Some(l) if l.turn.is_some() || l.hover.is_some() || l.press.is_some() => {
                let t = instant_of(now);
                let base = l.turn.map_or(st.paint.opacity, |t| t.at(now).opacity);
                let hov = st.moves.hover.zip(l.hover).map_or(base, |(p, f)| base + (p.opacity - base) * f.value(t));
                st.moves.press.zip(l.press).map_or(hov, |(p, f)| hov + (p.opacity - hov) * f.value(t))
            }
            _ => st.paint.opacity,
        };
        if let Some(l) = l {
            if let Some((x, y)) = l.glide {
                a.d[0] += x.value(now);
                a.d[1] += y.value(now);
            }
            if let Some((born, delay)) = l.born {
                let k = ((now - born) as f32 - delay) / st.moves.enter.max(1e-3);
                if k < 1.0 {
                    let e = ease_out(k);
                    a.d[1] += APPEAR_RISE * (1.0 - e);
                    a.opacity *= e;
                    a.blur = a.blur.max(APPEAR_BLUR * (1.0 - e));
                }
            }
        }
        if self.items[i] {
            match l.and_then(|l| l.entry) {
                Some(e) => {
                    a.opacity *= e.alpha.value(now).clamp(0.0, 1.0);
                    a.d[1] += e.dy.value(now);
                }
                None => {
                    a.opacity = 0.0;
                }
            }
        }
        if r.is(flag::PULSE) {
            let k = (now / PULSE_PERIOD).fract() as f32;
            a.opacity *= (1.0 - k) * (1.0 - k);
        }
        if self.folds(i) && !st.moves.clear {
            let content = self.content_height(i);
            if content > 0.5 {
                a.opacity *= ease_in_out((o.height / content).clamp(0.0, 1.0));
            }
        }
        a
    }

    /// 正在收起、收着的
    fn folds(&self, i: usize) -> bool {
        let r = &self.cur.rows[i];
        r.style().moves.grow > 0.0 && (r.is(flag::CLOSED) || self.mem.folding.contains_key(&r.id))
    }

    /// 一行此刻累计的样子
    pub(super) fn total(&self, i: usize) -> Acc {
        let at = self.slot[i] as usize;
        let g = self.poses.get(self.s.tied[at][0] as usize).copied().unwrap_or(Acc::STILL);
        // 占着一组的，自己的动已经在组里
        if self.s.recs[at].group != 0 { g } else { g.then(&self.s.mine[at]) }
    }

    /// 一行连同里面的图元在哪一段；inside 为只要里面的
    pub(super) fn inner_span(&self, i: usize, inside: bool) -> (u32, u32) {
        let last = i + self.cur.rows[i].len as usize - 1;
        let first = if inside { (i + 1).min(last) } else { i };
        let (a, (x, n)) = (self.s.span[self.slot[first] as usize].0, self.s.span[self.slot[last] as usize]);
        (a, x + n)
    }

    fn stir_up(&mut self, rec: u32) {
        self.stirred = true;
        if self.mouse.is_some() || !self.hovered.is_empty() {
            self.hover_due = true;
        }
        if !std::mem::replace(&mut self.stir[rec as usize], true) {
            self.stirs.push(rec);
        }
    }

    /// 第 i 行的一组换成此刻的样子；own 为它自己动了（外面动了的，外面那一组已经算上了）
    fn pose(&mut self, layer: &mut FlatLayer, i: usize, rec: u32, a: Acc, own: bool) {
        let s = self.scale;
        let was = std::mem::replace(&mut self.poses[rec as usize], a);
        let changed = layer.set_group_clip(rec, FlatClip::pose([a.d[0] * s, a.d[1] * s], a.opacity));
        if own {
            // 外面挪了、自己正好又挪回来的，相对外面还是动了
            self.stirred = true;
            if self.mouse.is_some() || !self.hovered.is_empty() {
                self.hover_due = true;
            }
            self.strayed.push(i as u32);
        }
        if changed || was != a {
            if own {
                let at = self.slot[i] as usize;
                layer.shifted(self.inner_span(i, rec == self.s.recs[at].inner), self.s.tied[at][1]);
            }
            self.stir_up(rec);
        }
    }

    /// 动过的、外面的动过的组与裁切区，从外到里
    fn step_groups(&mut self) {
        let layer = self.layer.clone();
        let mut layer = layer.borrow_mut();
        for k in 0..self.bearers.len() {
            let i = self.bearers[k] as usize;
            let at = self.slot[i] as usize;
            let [base, outer] = self.s.over[at];
            let (recs, due) = (self.s.recs[at], self.s.due[at]);
            if due {
                self.s.mine[at] = self.motion(i);
            }
            let mut from = base;
            if recs.group != 0 {
                from = recs.group;
                if due || self.stir[base as usize] {
                    let a = self.poses[base as usize].then(&self.s.mine[at]);
                    self.pose(&mut layer, i, from, a, due);
                }
            }
            if recs.inner != 0 && (due || self.stir[from as usize]) {
                let (mut a, sc) = (self.poses[from as usize], self.s.scroll[at]);
                a.d[0] -= sc[0];
                a.d[1] -= sc[1];
                self.pose(&mut layer, i, recs.inner, a, due);
            }
            if recs.cut != 0 && (due || self.stir[from as usize] || self.stir[outer as usize]) {
                let cut = self.cut(i);
                let c = if outer == 0 {
                    cut
                } else {
                    let o = layer.clips[outer as usize].rect;
                    [cut[0].max(o[0]), cut[1].max(o[1]), cut[2].min(o[2]), cut[3].min(o[3])]
                };
                let mut edge = self.fades(i, cut);
                if outer != 0 {
                    edge = merge_edges(layer.clips[outer as usize].edge, edge);
                }
                if layer.set_group_clip(recs.cut, FlatClip { rect: c, edge }) {
                    if due {
                        layer.shifted(self.inner_span(i, false), recs.cut);
                    }
                    self.stir_up(recs.cut);
                }
            }
        }
    }

    /// 一行自己的裁切区（设备像素）。伸缩的行只在内容超出下缘的途中裁
    fn cut(&self, i: usize) -> [f32; 4] {
        let s = self.scale;
        let at = self.slot[i] as usize;
        let st = self.cur.rows[i].style();
        let (o, m, d) = (self.s.out[at], self.s.moved[at], self.total(i).d);
        let shift = [(d[0] + m.x as f32) * s, (d[1] + m.y as f32) * s];
        let (x, y) = (o.x * s + shift[0], o.y * s + shift[1]);
        // 下缘跟着伸缩途中的零头走（见 spread_ease）
        let tall = o.height + self.stretch.get(at).copied().unwrap_or(0.0);
        let mut cut = if st.clip { [x, y, x + o.width * s, y + tall * s] } else { [-FAR, -FAR, FAR, FAR] };
        if st.tall_clip {
            (cut[0], cut[2]) = (-FAR, FAR);
        }
        if st.moves.grow > 0.0 && !st.clip {
            let g = self.s.live[at].as_ref().and_then(|l| l.grow);
            let growing = g.is_some_and(|g| !g.done(self.now) || (g.value(self.now) - o.height).abs() > 0.5);
            // 高度对齐到像素舍掉的零头不裁
            if growing && self.content_height(i) > o.height + 0.5 {
                cut = [-FAR, -FAR, FAR, y + tall * s];
            }
        }
        cut.map(|v| if (v - v.round()).abs() < 1e-3 { v.round() } else { v })
    }

    /// 滚动的视口上下缘的渐隐：还能往那边滚多少（不超过样式写的）就有多高
    fn fades(&self, i: usize, cut: [f32; 4]) -> [f32; 4] {
        let fade = self.cur.rows[i].style().fade;
        if let Some([a, b]) = self.cur.rows[i].veil() {
            return [cut[1], cut[1] + a * self.scale, cut[3] - b * self.scale, cut[3]];
        }
        if fade <= 0.0 {
            return [0.0; 4];
        }
        let at = self.slot[i] as usize;
        let content = self.slot.get(i + 1).filter(|_| self.cur.rows[i].len > 1).map_or(0.0, |&c| self.s.out[c as usize].height);
        let off = self.s.scroll[at][1];
        let top = off.clamp(0.0, fade) * self.scale;
        let bottom = (content - self.s.out[at].height - off).clamp(0.0, fade) * self.scale;
        [cut[1], cut[1] + top, cut[3] - bottom, cut[3]]
    }

    /// 动过的节点
    fn step_nodes(&mut self) {
        let s = self.scale;
        let now = self.now;
        let dues = std::mem::take(&mut self.dues);
        let layer = self.layer.clone();
        let mut layer = layer.borrow_mut();
        for &at in &dues {
            let slot = at as usize;
            self.s.due[slot] = false;
            let i = self.row_of.get(slot).copied().unwrap_or(u32::MAX);
            if i == u32::MAX {
                continue;
            }
            let i = i as usize;
            let r = &self.cur.rows[i];
            let recs = self.s.recs[slot];
            // 占着一组的，自己的动在组里
            let mine = if recs.group != 0 { Acc::STILL } else { self.motion(i) };
            if recs.group == 0 {
                self.s.mine[slot] = mine;
            }
            if r.is(flag::BAR) {
                self.stirred = true;
                self.strayed.push(i as u32);
                continue;
            }
            let (mut o, m) = (self.s.out[slot], self.s.moved[slot]);
            if r.is(flag::PULSE) {
                let grow = PULSE_GROW * ease_out((now / PULSE_PERIOD).fract() as f32) * 0.5;
                o = Rect::new(Point::new(o.x - grow, o.y - grow), Size::new(o.width + 2.0 * grow, o.height + 2.0 * grow));
            }
            let shift = [(mine.d[0] + m.x as f32) * s, (mine.d[1] + m.y as f32) * s];
            // 被伸缩途中的零头撑着的，画的高度补上零头（见 spread_ease）
            let tall = o.height + self.stretch.get(slot).copied().unwrap_or(0.0);
            let rect = [o.x * s, o.y * s, o.width * s, tall * s];
            let span = self.s.span[slot];
            // 跟着灰条染色的字，染到几分由灰条那边写（见 tint）
            let mut ink = if r.is(flag::TINT) { recs.tint } else { 0 };
            if let Some(sh) = self.s.live[slot].as_ref().and_then(|l| l.shimmer) {
                let (k, c, half) = sh.at(now);
                if k > 0.001 {
                    let col = lift(self.base_look(r, at).ink);
                    if self.s.recs[slot].tint == 0 {
                        self.s.recs[slot].tint = self.record(&mut layer);
                    }
                    ink = self.s.recs[slot].tint;
                    let w = rect[2].max(s);
                    let mut tint = FlatClip::ink(paints::rgba(col), k, rect[0] + c * w, half * w);
                    tint.edge[3] = SHIMMER_DIM;
                    if layer.set_clip(ink, tint) {
                        layer.touch(at, span);
                    }
                }
            }
            let [group, clip] = self.s.tied[slot];
            if self.s.local_cut[slot] && layer.set_group_clip(clip, FlatClip::local(rect, group, shift)) {
                layer.shifted(self.inner_span(i, false), clip);
                self.stir_up(clip);
            }
            let n = FlatNode { rect, shift, opacity: mine.opacity, paint: 0.0, clip: clip as f32, ink: ink as f32, group: group as f32, pad: 0.0 };
            let was = layer.nodes[slot];
            let faded = self.cur.rows[i].is(flag::CELL) && was.opacity != n.opacity;
            if layer.set_node(at, n, span) && (faded || (was.rect, was.shift, was.clip, was.group) != (n.rect, n.shift, n.clip, n.group)) {
                self.stirred = true;
                if self.mouse.is_some() || !self.hovered.is_empty() {
                    self.hover_due = true;
                }
                self.strayed.push(i as u32);
            }
        }
        self.dues = dues;
        self.dues.clear();
    }

    /// 入场途中糊着的字
    fn step_blurred(&mut self) {
        self.blurred.clear();
        if self.hazes || self.blurs {
            for k in 0..self.worded_rows.len() {
                let i = self.worded_rows[k] as usize;
                if self.total(i).blur > 0.05 {
                    self.blurred.push(i as u32);
                }
            }
            return;
        }
        for k in 0..self.live.len() {
            let at = self.live[k];
            if self.s.live[at as usize].as_ref().is_none_or(|l| l.born.is_none()) {
                continue;
            }
            let row = self.row_of.get(at as usize).copied().unwrap_or(u32::MAX) as usize;
            if row >= self.cur.rows.len() {
                continue;
            }
            let end = row + self.cur.rows[row].len as usize;
            for i in row..end {
                let r = self.cur.rows[i];
                if r.worded() && r.flags & (flag::SWAP | flag::DRAW) == 0 && self.total(i).blur > 0.05 {
                    self.blurred.push(i as u32);
                }
            }
        }
        if self.blurred.len() > 1 {
            self.blurred.sort_unstable();
            self.blurred.dedup();
        }
    }

    /// 亮条上次指着的按钮。没有了的（槽可能换了别的行用）为 None
    pub(super) fn pointed(&self, i: usize, bar: &Bar) -> Option<u32> {
        let row = *self.row_of.get((bar.cell as usize).checked_sub(1)?)?;
        let panel = self.cur.parent[i];
        let inside = row > panel && row < panel + self.cur.rows[panel as usize].len;
        (inside && self.cur.rows[row as usize].is(flag::CELL)).then_some(row)
    }

    /// 亮条停稳在哪一行的按钮上（还在滑、正回弹的没有；交接途中跟着别的条走的没有：它画在领头的那里，不在自己原来的按钮上）
    pub(super) fn resting_on_bar(&self, i: usize, bar: &Bar) -> Option<usize> {
        if bar.relay.is_some() {
            return None;
        }
        let row = self.pointed(i, bar)?;
        let still = bar.press.is_none() && bar.rect.iter().all(|c| c.done(self.now, BAR_OMEGA, EPS_PX)) && bar.hit.is_none_or(|h| h.done(self.now));
        still.then_some(row as usize)
    }

    pub(super) fn resting_on(&self, i: usize) -> Option<usize> {
        let bar = self.bars.get(&self.slot[i])?;
        self.resting_on_bar(i, bar)
    }

    /// 移动亮条的节点：相对栏的左上角，点下去绕自身中心回弹；圆角跟着指着的按钮
    fn bar_nodes(&mut self) {
        let now = self.now;
        let layer = self.layer.clone();
        let mut layer = layer.borrow_mut();
        // 交接途中的条：同一次交接的（领头的和跟着它的）在屏幕上是同一条，各画一段，连起来飞过框与框之间的空隙（见 flight_span）
        let mut flights: SmallVec<[(u32, [f32; 4]); 4]> = SmallVec::new();
        for &i in &self.bar_rows {
            let (at, p) = (self.slot[i as usize], self.cur.parent[i as usize]);
            if let Some(b) = self.bars.get(&at).filter(|b| b.flying && b.moving(now) && p != u32::MAX) {
                flights.push((b.relay.unwrap_or(at), self.placed(p as usize, &layer)));
            }
        }
        for k in 0..self.bar_rows.len() {
            let i = self.bar_rows[k] as usize;
            let at = self.slot[i] as usize;
            let p = self.cur.parent[i];
            let Some(mut bar) = self.bars.remove(&(at as u32)) else { continue };
            let moving = bar.moving(now);
            if p == u32::MAX || !(moving || bar.live) {
                self.bars.insert(at as u32, bar);
                continue;
            }
            bar.live = moving;
            if !moving {
                bar.rect.iter_mut().chain([&mut bar.vis]).for_each(|c| c.snap(c.to));
                bar.hit = None;
                bar.flying = false;
                bar.slide = Slide::Off;
            }
            let host = layer.nodes[self.slot[p as usize] as usize];
            let [x, y, w, h, radius] = bar.rect.map(|c| c.value(now, BAR_OMEGA, EPS_PX));
            let x = match bar.hit {
                Some(hit) if moving => hit.at(now).0,
                _ => x,
            };
            // 抽屉途中（见 Slide）：y、h 是露出来的窗口，条整条照 full 那么高画，裁在窗口里
            let window = (moving && bar.slide != Slide::Off).then_some((y, h.max(0.0)));
            let full = bar.full.max(bar.rect[Bar::DRAWER].to);
            let (y, h) = match bar.slide {
                Slide::In if moving => (y + h - full, full),
                Slide::Out if moving => (y, full),
                _ => (y, h),
            };
            let r = self.cur.rows[i];
            let rides = r.extra & (STRIP_DRIVEN | STRIP_SLIDES) != 0;
            let pitch = r.num[3] * self.scale;
            let k = match bar.press {
                // 正对着点的那一行才整个跟着缩
                Some((t, q)) if rides && pitch > 0.0 => press_bounce((now - t) as f32).map_or(1.0, |k| 1.0 - (1.0 - k) * near((y + h * 0.5 - q.y) / pitch)),
                // 不等高的按钮之间换了选中的：滑过去的一路都在缩、弹（光标那一点还不在条上）
                Some((t, _)) if r.extra & STRIP_BOUNCE != 0 => press_bounce((now - t) as f32).unwrap_or(1.0),
                Some((t, q)) if q.x >= x && q.y >= y && q.x < x + w && q.y < y + h => press_bounce((now - t) as f32).unwrap_or(1.0),
                _ => 1.0,
            };
            let mut rect = [host.rect[0] + x + w * (1.0 - k) * 0.5, host.rect[1] + y + h * (1.0 - k) * 0.5, w.max(0.0) * k, h.max(0.0) * k];
            let mut shift = host.shift;
            let [group, clip] = self.s.tied[at];
            let flight = (bar.flying && moving).then(|| {
                let mates: SmallVec<[[f32; 4]; 4]> = flights.iter().filter(|f| f.0 == bar.relay.unwrap_or(at as u32)).map(|f| f.1).collect();
                flight_span(&mates, self.placed(p as usize, &layer))
            });
            if let Some(c) = self.resting_on_bar(i, &bar) {
                let c = layer.nodes[self.slot[c] as usize];
                (rect, shift) = (c.rect, c.shift);
                if c.group as u32 != group {
                    // 按钮在另一组里（自己会动）：换到亮条这一组的坐标里
                    let d = layer.shift(&c);
                    let g = layer.shift(&FlatNode { group: group as f32, ..FlatNode::zeroed() });
                    shift = [d[0] - g[0], d[1] - g[1]];
                }
            }
            let soft = r.extra & STRIP_SOFT_ENTRY != 0;
            let seen = bar.presence(now, soft);
            if soft && r.extra & STRIP_DRAWER == 0 && window.is_none() {
                // 入场和退场共用同一进度。轮廓和投影随亮度一起舒展，反向时从当前的大小和位置接着走。
                let rest = 1.0 - seen;
                let inset_x = rect[2] * 0.04 * rest;
                let inset_y = rect[3] * 0.12 * rest;
                rect[0] += inset_x;
                rect[1] += inset_y - 5.0 * self.scale * rest;
                rect[2] -= 2.0 * inset_x;
                rect[3] -= 2.0 * inset_y;
            }
            let mut ride = 1.0;
            if rides && pitch > 0.0 {
                let a = self.ride(p as usize, r.num[3], y / pitch);
                shift = [shift[0] + a.d[0] * self.scale, shift[1] + a.d[1] * self.scale];
                ride = a.opacity;
                if r.is(flag::MARK) {
                    self.tint(&mut layer, p as usize, r.num[3], y / pitch, seen);
                }
            }
            // 应用自己画的条另拿显现的程度（见 drawn）
            let vis = if bar.veil { 0.0 } else if r.is(flag::DRAW) { 1.0 } else { seen };
            let mut n = FlatNode { rect, shift, opacity: self.s.mine[at].opacity * vis * ride, paint: 0.0, clip: clip as f32, ink: 0.0, group: group as f32, pad: 0.0 };
            let (base, len) = self.s.own[at];
            let shadow_style = solid_linked_bar(&r).then(|| {
                bar.relay.and_then(|lead| self.row_of.get(lead as usize)).and_then(|&i| self.cur.rows.get(i as usize)).filter(|r| solid_linked_bar(r)).copied().unwrap_or(r)
            });
            let radii = [radius.max(0.0).min(rect[2].min(rect[3]) * 0.5); 4];
            let mut changed = false;
            for offset in 0..len.saturating_sub(1) {
                let mut p = layer.paints[(base + offset) as usize];
                if let Some(style) = shadow_style.as_ref().filter(|_| offset > 0) {
                    p = self.bar_shadow(style, bar.shadow.as_deref(), offset as usize - 1).unwrap_or_else(FlatPaint::zeroed);
                    p.fill2 = p.fill2.map(|v| v * self.scale);
                }
                changed |= layer.set_paint(base + offset, FlatPaint { radii, ..p });
            }
            // 交接途中裁在自己那一段里（不裁在自己的框里），抽屉途中再裁在窗口里
            if flight.is_some() || window.is_some() {
                let mut span = flight.unwrap_or([-FAR, -FAR, FAR, FAR]);
                if let Some((top, tall)) = window {
                    let top = layer.shift(&n)[1] + host.rect[1] + top;
                    // 抽屉快展开时逐渐放开投影的范围，收回时反过来。落定后去掉裁切时，投影已经完整露出。
                    let open = near((full - tall).max(0.0) / (3.0 * self.scale));
                    let reach = (1..len.saturating_sub(1)).map(|offset| layer.paints[(base + offset) as usize]).filter(|p| p.fill[3] > 0.0).map(|p| {
                        let [_, dy, sigma, spread] = p.fill2;
                        3.0 * sigma.hypot(1.0 / 12.0_f32.sqrt()) + dy.abs() + spread.max(0.0) + 1.0
                    }).fold(0.0, f32::max);
                    let pad = open * reach;
                    (span[1], span[3]) = (span[1].max(top - pad), span[3].min(top + tall + pad));
                }
                let outer = if flight.is_some() { self.open_clip(i) } else { clip };
                n.clip = self.bar_cut_into(&mut layer, &mut bar.cut, span, outer) as f32;
            }
            let span = self.s.span[at];
            layer.set_node(at as u32, n, span);
            if changed {
                layer.touch(at as u32, span);
            }
            self.bars.insert(at as u32, bar);
        }
    }

    /// 交接途中的条（槽 at）的裁切区：span（屏幕上的 x0, y0, x1, y1），再裁在外面的裁切区 outer 里。头一次要时才占一条
    fn bar_cut_into(&mut self, layer: &mut FlatLayer, bar_cut: &mut u32, span: [f32; 4], outer: u32) -> u32 {
        let mut cut = *bar_cut;
        if cut == 0 {
            cut = self.record(layer);
            *bar_cut = cut;
        }
        let mut c = FlatClip { rect: span, edge: [0.0; 4] };
        if outer != 0 {
            let o = layer.clips[outer as usize];
            c.rect = [c.rect[0].max(o.rect[0]), c.rect[1].max(o.rect[1]), c.rect[2].min(o.rect[2]), c.rect[3].min(o.rect[3])];
            c.edge = o.edge;
        }
        layer.set_clip(cut, c);
        cut
    }

    /// 交接途中的条能画到哪：外面最近那层滚动给里面的裁切区（不裁在自己的框里）；没有滚动的是最外一层的
    fn open_clip(&self, i: usize) -> u32 {
        let mut c = i;
        loop {
            let p = self.cur.parent[c];
            if p == u32::MAX || self.cur.rows[p as usize].style().scroll {
                break;
            }
            c = p as usize;
        }
        self.s.over[self.slot[c] as usize][1]
    }

    /// 栏里的一个按钮是第几行（等高的行，按排好的位置，不含动画）
    fn nth(&self, panel: usize, c: usize, pitch: f32) -> f32 {
        let y = |i: usize| self.s.out[self.slot[i] as usize].y;
        ((y(c) - y(panel)) / pitch).round()
    }

    /// 外面最近的有亮条、灰条的一栏
    fn panel_of(&self, c: usize) -> usize {
        self.owner[c] as usize
    }

    /// 停在 pos（行）的条跟着所在的行挪开多少、多透明：行与行之间按远近分摊
    fn ride(&self, panel: usize, pitch: f32, pos: f32) -> Acc {
        let mut a = Acc::STILL;
        for c in panel + 1..panel + self.cur.rows[panel].len as usize {
            if !self.cur.rows[c].is(flag::CELL) || self.panel_of(c) != panel {
                continue;
            }
            let k = near(pos - self.nth(panel, c, pitch));
            if k > 0.0 {
                // 按钮相对这一栏动了多少：只算中间各层的，外面的动条自己也跟着
                let (mut d, mut opacity) = ([0.0f32; 2], 1.0f32);
                let mut i = c;
                while i != panel {
                    let m = self.s.mine[self.slot[i] as usize];
                    i = self.cur.parent[i] as usize;
                    let sc = if self.cur.rows[i].style().scroll { self.s.scroll[self.slot[i] as usize] } else { [0.0; 2] };
                    d = [d[0] + m.d[0] - sc[0], d[1] + m.d[1] - sc[1]];
                    opacity *= m.opacity;
                }
                a.d[0] += d[0] * k;
                a.d[1] += d[1] * k;
                a.opacity -= (1.0 - opacity) * k;
            }
        }
        a.opacity = a.opacity.clamp(0.0, 1.0);
        a
    }

    /// 灰条停在 pos（行）、亮了 seen：栏里跟着它染色的字
    fn tint(&mut self, layer: &mut FlatLayer, panel: usize, pitch: f32, pos: f32, seen: f32) {
        let end = panel + self.cur.rows[panel].len as usize;
        for k in 0..self.tints.len() {
            let i = self.tints[k] as usize;
            if i <= panel || i >= end {
                continue;
            }
            let mut c = i;
            while c != panel && !self.cur.rows[c].is(flag::CELL) {
                c = self.cur.parent[c] as usize;
            }
            // 更里面的栏里的归它自己的灰条
            if c == panel || self.panel_of(c) != panel {
                continue;
            }
            let amount = near(pos - self.nth(panel, c, pitch)) * seen;
            let at = self.slot[i] as usize;
            if self.s.recs[at].tint == 0 {
                self.s.recs[at].tint = self.record(layer);
            }
            let rec = self.s.recs[at].tint;
            let to = paints::color(&self.mem.palette, Ink(self.cur.rows[i].extra as u16));
            let span = self.s.span[at];
            if layer.set_clip(rec, FlatClip::ink(paints::rgba(to), amount, 0.0, 0.0)) {
                layer.touch(at as u32, span);
            }
            let n = layer.nodes[at];
            layer.set_node(at as u32, FlatNode { ink: rec as f32, ..n }, span);
        }
    }

    fn content_height(&self, i: usize) -> f32 {
        let me = self.s.out[self.slot[i] as usize];
        let mut bottom = me.y;
        let mut c = i + 1;
        let end = i + self.cur.rows[i].len as usize;
        while c < end {
            let cs = &self.cur.rows[c].style().l;
            if cs.position != Position::Absolute {
                let b = self.s.out[self.slot[c] as usize];
                bottom = bottom.max(b.y + b.height);
            }
            c += self.cur.rows[c].len as usize;
        }
        bottom - me.y
    }
}

/// 裁切区往外不限的那一边
const FAR: f32 = 1e6;

/// 同一次交接的几条里栏在 me 的那条画哪一块（屏幕上的 x0, y0, x1, y1；mates 是这几条的栏，含 me，都是 x, y, w, h）。
/// 几个框上下（或左右）排开的：各画自己的框到下一个框为止，框下面的空隙由上面那条画（排在框与框之间的标题压在它上面），
/// 最前面、最后面的往外不限，连起来是一整条飞过空隙。叠在一起的（框套框）只画自己的框
fn flight_span(mates: &[[f32; 4]], me: [f32; 4]) -> [f32; 4] {
    for axis in [1, 0] {
        let mut s: SmallVec<[[f32; 4]; 4]> = mates.iter().copied().collect();
        s.sort_by(|a, b| a[axis].total_cmp(&b[axis]));
        if !s.windows(2).all(|w| w[0][axis] + w[0][axis + 2] <= w[1][axis] + 0.5) {
            continue;
        }
        let Some(k) = s.iter().position(|r| *r == me) else { break };
        let lo = if k == 0 { -FAR } else { s[k][axis] };
        let hi = s.get(k + 1).map_or(FAR, |n| n[axis]);
        return if axis == 1 { [-FAR, lo, FAR, hi] } else { [lo, -FAR, hi, FAR] };
    }
    [me[0], me[1], me[0] + me[2], me[1] + me[3]]
}
