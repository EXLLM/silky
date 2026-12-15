//! 动：时间过去时推进各种动画（滑动、条、弹簧、滚动条）。

use std::rc::Rc;

use crate::flat::*;
use crate::*;
use smallvec::SmallVec;

use crate::frame::*;
use crate::fx::press_bounce;
use crate::reflect::Reflect;
use crate::ui::{STRIP_BOUNCE, STRIP_DRAWER, STRIP_DRIVEN, STRIP_FADES, STRIP_HITS, STRIP_HOME, STRIP_KICKS, STRIP_LINK, STRIP_PICK, STRIP_SLIDES, STRIP_SOFT_ENTRY};

use super::*;
use super::paint::solid_linked_bar;

impl<A: 'static> Engine<A> {
    /// 时间走到 now：推进动画
    pub fn tick(&mut self, now: f64) -> Tick {
        self.now = now;
        let mut out = Tick::default();
        // 回调也可能重新排入本帧尚未处理的槽，先清掉整批标记。
        std::mem::swap(&mut self.live, &mut self.ticking);
        for &at in &self.ticking {
            self.s.queued[at as usize] = false;
        }
        for k in 0..self.ticking.len() {
            let at = self.ticking[k];
            let i = self.row_of.get(at as usize).copied().unwrap_or(u32::MAX);
            let Some(mut l) = self.s.live[at as usize].take() else { continue };
            if i == u32::MAX {
                self.s.live[at as usize] = Some(l);
                continue;
            }
            self.due(at);
            let i = i as usize;
            let mut moving = false;
            let mut own = false;
            if let Some(t) = &l.turn {
                own = true;
                if t.done(now) {
                    l.turn = None;
                } else {
                    moving = true;
                }
            }
            for f in [&mut l.hover, &mut l.press] {
                if let Some(x) = f {
                    own = true;
                    if !x.done(instant_of(now)) {
                        moving = true;
                    } else if x.target() == 0.0 {
                        *f = None;
                    }
                }
            }
            if let Some(go) = &l.shift {
                if go.iter().all(|t| t.done(now)) {
                    l.shift = None;
                } else {
                    moving = true;
                }
            }
            if let Some(h) = &l.hit {
                if h.done(now) {
                    l.hit = None;
                } else {
                    moving = true;
                }
            }
            if let Some((x, y)) = &l.glide {
                if x.done(now) && y.done(now) {
                    l.glide = None;
                } else {
                    moving = true;
                }
            }
            if let Some((t, delay)) = l.born {
                if now - t >= f64::from(delay + self.cur.rows[i].style().moves.enter) {
                    l.born = None;
                } else {
                    moving = true;
                }
            }
            if let Some(g) = &l.grow {
                if g.done(now) {
                    if self.cur.rows[i].is(flag::CLOSED) && self.mem.folding.remove(&self.cur.rows[i].id).is_some() {
                        out.rewrite = true;
                    }
                } else {
                    moving = true;
                }
                out.solve = true;
            }
            if let Some(sw) = &mut l.swap {
                let sized = sw.resize.is_some();
                sw.settle(now);
                sw.asked.clear();
                moving |= sw.moving(now);
                if sized {
                    // 停稳了换回按框折行
                    self.s.stale[at as usize] |= sw.resize.is_none();
                    self.any_p |= sw.resize.is_none();
                    out.solve = true;
                    self.s.live[at as usize] = Some(l);
                    self.dirty_up(i);
                    l = self.s.live[at as usize].take().unwrap_or_default();
                }
            }
            if let Some(s) = &l.shimmer {
                if s.over(now) {
                    l.shimmer = None;
                } else {
                    moving = true;
                }
            }
            if let Some(s) = &mut l.spin {
                s.step(now);
                if s.still() {
                    l.spin = None;
                } else {
                    moving = true;
                }
                self.s.stale[at as usize] = true;
                self.any_p = true;
            }
            if let Some(e) = &l.entry {
                // 入场完了，亮条才认它里面的按钮
                self.bars_due |= e.done(now);
                moving |= !e.done(now);
            }
            if let Some(t) = &l.tilt {
                if t.done(now) {
                    l.tilt = None;
                } else {
                    moving = true;
                }
                self.s.stale[at as usize] = true;
                self.any_p = true;
            }
            self.s.live[at as usize] = Some(l);
            if own {
                self.write_own(i);
            }
            if moving {
                out.more = true;
                self.queue_live(at);
            }
        }
        self.ticking.clear();
        // 按曲线走的：走完之前每帧重摆，走完再按落定的样子摆一次
        for k in 0..self.cur.swings.len() {
            let s = &mut self.cur.swings[k];
            let moving = now - s.born < s.motion.settle();
            if !moving && std::mem::replace(&mut s.rested, true) {
                continue;
            }
            let at = self.slot[s.row as usize];
            self.due(at);
            out.more |= moving;
        }
        if out.solve {
            self.set_heights();
            out.solve = self.any_l;
        }
        let before = self.ghosts.len();
        let mut k = 0;
        while k < self.ghosts.len() {
            if now - self.ghosts[k].start >= f64::from(self.ghosts[k].secs) {
                let g = self.ghosts.swap_remove(k);
                self.bury(g);
            } else {
                k += 1;
            }
        }
        if self.ghosts.len() != before {
            (self.relist, self.any_p) = (true, true);
        }
        out.more |= !self.ghosts.is_empty() | self.bars_moving() | self.pulse_visible | self.scrolling | (now < self.cur.until) | self.cur.again;
        out.rewrite |= self.cur.again;
        if self.cur.until > 0.0 && now >= self.cur.until {
            self.cur.until = 0.0;
            out.rewrite = true;
        }
        for w in &self.cur.watches {
            match w(now) {
                Watch::Still => {}
                Watch::Moving => out.more = true,
                Watch::Rewrite => out.rewrite = true,
            }
        }
        // 输入行停稳了：换成普通的一行字
        out.rewrite |= self.mem.edits.values().any(|e| e.borrow().again);
        out
    }

    /// 退场的走完了
    pub(super) fn bury(&mut self, g: Ghost) {
        self.spare.extend((g.clip != 0).then_some(g.clip));
        for at in g.slots {
            self.release(at);
        }
    }

    /// 内嵌的界面自己高矮变了的，这一行与祖先重新排
    pub(crate) fn refit(&mut self) {
        for k in 0..self.cur.fits.len() {
            let f = &self.cur.fits[k];
            let row = f.row as usize;
            let id = self.cur.rows[row].id;
            let Some(&(w, was, exact)) = self.fitted.get(&id) else { continue };
            if (f.gauge)(w, false) != was || (f.gauge)(w, true) != exact {
                self.dirty_up(row);
            }
        }
    }

    /// 还有在动的
    pub fn moving(&self) -> bool {
        !self.live.is_empty() || !self.ghosts.is_empty() || self.cur.swings.iter().any(|s| !s.rested) || self.bars_moving() || self.pulse_visible || self.any_l || self.scrolling || self.now < self.cur.until || self.cur.again || self.cur.watches.iter().any(|w| w(self.now) != Watch::Still)
    }

    pub(crate) fn scrolling(&self) -> bool {
        self.scrolling
    }

    /// 滚到了没建出来的行：要再写一遍
    pub(crate) fn uncovered(&self) -> bool {
        self.uncovered
    }

    pub(super) fn bars_moving(&self) -> bool {
        self.bars.values().any(|b| b.moving(self.now))
    }

    /// 移动亮条：指向光标碰着的按钮（或选中的）。只看还在动的、栏里有东西挪了的、光标在上面的；all 为全部
    pub(super) fn step_bars(&mut self, all: bool) {
        let now = self.now;
        // 大片挪了位置就不挨个找了
        let all = all || self.strayed.len() > 512;
        if !all {
            self.strayed.sort_unstable();
        }
        for k in 0..self.bar_rows.len() {
            let i = self.bar_rows[k];
            let at = self.slot[i as usize];
            let panel = self.cur.parent[i as usize];
            if panel == u32::MAX {
                continue;
            }
            let inside = self.mouse.filter(|p| self.hit(panel as usize, *p)).is_some();
            let strayed = || {
                let k = self.strayed.partition_point(|&r| r < panel);
                self.strayed.get(k).is_some_and(|&r| r < panel + self.cur.rows[panel as usize].len)
            };
            // 写了 link 还亮着的每帧都看一遍：等光标的（LINK_HOLD）到了要收，滚动途中留在原处的、光标已经不在它框里的停下来也要收
            let lit = |b: &Bar| b.vis.to > 0.0 && (b.hold != 0.0 || b.rect[Bar::DRAWER].to == 0.0 || self.cur.rows[i as usize].extra & (STRIP_LINK | STRIP_DRAWER) != 0);
            if !all && self.bars.get(&at).is_none_or(|b| !b.moving(now) && !b.over && !lit(b)) && !inside && !strayed() {
                continue;
            }
            let area = self.screen(panel as usize);
            let end = panel + self.cur.rows[panel as usize].len;
            // 栏里的按钮：不在更里面的另一栏里
            let mut cells: SmallVec<[(u32, [f32; 4]); 8]> = SmallVec::new();
            let mut c = panel + 1;
            while c < end {
                let r = &self.cur.rows[c as usize];
                if c != i && self.panels[c as usize] {
                    c += r.len;
                    continue;
                }
                if r.is(flag::CELL) && r.is(flag::ALT) == self.cur.rows[i as usize].is(flag::ALT) {
                    cells.push((c, self.screen(c as usize)));
                }
                c += 1;
            }
            let row = self.cur.rows[i as usize];
            // 0 只跟光标；n + 1 为没有光标时停在第 n 个按钮上
            let pick = row.extra & STRIP_PICK;
            let pitch = row.num[3] * self.scale;
            let chosen = match pick.checked_sub(1) {
                Some(n) if pitch > 0.0 => {
                    let y = area[1] + n as f32 * pitch;
                    cells.iter().find(|c| (c.1[1] - y).abs() < 1.0).copied().or(Some((u32::MAX, [area[0], y, area[2], pitch])))
                }
                Some(n) => cells.get(n as usize).copied(),
                None => None,
            };
            let driven = row.extra & STRIP_DRIVEN != 0;
            let linked = row.extra & STRIP_LINK != 0 && pick == 0 && !driven && !row.is(flag::MARK) && !TOUCH;
            let soft_entry = row.extra & STRIP_SOFT_ENTRY != 0;
            // 明确指定抽屉时保留展开方向，也可以同时启用柔和的显隐。
            let drawer = linked && !soft_entry || row.extra & STRIP_DRAWER != 0 && !row.is(flag::MARK);
            let tall = if row.num[1] > 0.0 { row.num[1] * self.scale } else { pitch };
            let mut bar = self.bars.remove(&at);
            let previous_kicks = bar.as_ref().map(|b| b.kicks);
            let mut bar = bar.take().unwrap_or_default();
            // 抽屉式的离开时往下滑出去（见下），滑完了才算不亮
            if drawer && bar.vis.to > 0.0 && bar.rect[Bar::DRAWER].to == 0.0 && bar.rect[Bar::DRAWER].eval(now, BAR_OMEGA).0 < 0.5 {
                bar.hide();
            }
            let changed = bar.seen && bar.chosen != pick;
            // 触屏没有悬停：只在按住、回弹途中亮。选择条按下就滑向手指下的那一格（手指落下时光标就移到了那里，见 gestures.rs），
            // 不等松手：松手时字开始换色，条已经到了；手指一滚动、抬起就回到选中的
            let cursor = match (TOUCH, pick) {
                (false, _) => self.mouse,
                (true, 0) => bar.press.map(|(_, p)| Point::new(p.x + area[0], p.y + area[1])),
                (true, _) => self.mouse.filter(|_| !self.scrolling),
            };
            // 裁掉的（滚动的列表里看不见的行）不算碰着
            let over = cursor.filter(|p| !row.is(flag::MARK) && row.extra & STRIP_DRIVEN == 0 && self.hit(panel as usize, *p));
            let touched = over.and_then(|p| cells.iter().find(|c| self.hit(c.0 as usize, p) && !self.coming_in(c.0, panel)));
            let target = match (touched, chosen) {
                // 正在滚：内容在停着的光标底下滑过去，亮条不一路追，停下来再看指着谁
                _ if self.scrolling && bar.seen && !row.is(flag::MARK) && !driven && !(TOUCH && pick != 0) => None,
                (Some(t), _) => Some(Some(*t)),
                (None, Some(c)) if !bar.seen || bar.chosen != pick || row.is(flag::MARK) || ((TOUCH || row.extra & STRIP_HOME != 0) && over.is_none()) => Some(Some(c)),
                // 光标在空隙间、选择条里光标移开：留在原处
                (None, Some(_)) => None,
                // 一行行淡出的亮条：光标落在两行之间的空隙里也留在原处，划过行间不先淡出再亮起
                (None, None) if row.extra & STRIP_FADES != 0 && over.is_some_and(|p| bridged(&cells, p, GAP_BRIDGE * self.scale)) => None,
                // 指着的按钮没有了的不留
                (None, None) if over.is_some() && row.extra & STRIP_FADES == 0 && (pitch > 0.0 || !bar.seen || self.pointed(i as usize, &bar).is_some()) => None,
                (None, None) => Some(None),
            };
            // 等高的行按行高算，不取整到像素：一行行的边正好接上
            let target = target.map(|t| {
                t.map(|(c, r)| {
                    if pitch > 0.0 {
                        let n = ((r[1] - area[1]) / pitch).round();
                        (u32::MAX, c, [area[0], area[1] + n * pitch, area[2], tall])
                    } else {
                        (c, c, r)
                    }
                })
            });
            match target {
                Some(Some((on, c, r))) => {
                    let radius = self.cur.rows.get(c as usize).map_or(row.style().paint.radius, |c| c.num[3]);
                    let to = [r[0] - area[0], r[1] - area[1], r[2], r[3], radius * self.scale];
                    let jumps = row.is(flag::MARK) && row.extra & STRIP_SLIDES == 0;
                    let faded = bar.vis.eval(now, BAR_VIS).0 < 0.02 && bar.vis.to == 0.0;
                    // 同一框里淡掉了、光标一直没离开这一框：从淡掉的地方一边亮起一边滑过来，不在新的地方重新亮起
                    let stayed = faded && bar.seen && bar.over && inside && pick == 0 && !jumps && bar.snap == row.num[0];
                    let mut fresh = !bar.seen || jumps || bar.snap != row.num[0] || (faded && !stayed);
                    // 交接（Rest::link）：自己领头。要重新亮起的，从别处还亮着（同一框里的也可以是刚淡掉）的那条此刻的样子接着滑过来
                    bar.hold = 0.0;
                    // 正跟着别的条走的又被指着（光标划过去又折回来）：两条本来就叠在一起，掉个头——它改跟着自己，还是一条
                    let led = if linked { bar.relay.take() } else { None };
                    if let Some(lead) = led.filter(|l| self.bars.get(l).is_some_and(|l| l.relay.is_none())) {
                        (fresh, bar.flying) = (false, true);
                        bar.shadow = self.bar_shadow_turn(lead, &row);
                        self.hand_over(lead, at, false);
                    } else if linked && (fresh || stayed) && let Some((from, off, same)) = self.donor(i, area, r, &bar, stayed) {
                        let d = &self.bars[&from];
                        for (k, c) in bar.rect.iter_mut().enumerate() {
                            *c = d.rect[k].shifted(if k < 2 { off[k] } else { 0.0 });
                        }
                        (bar.slide, bar.full) = (d.slide, d.full);
                        if d.hit.is_some() {
                            let (x, v) = d.left(now);
                            bar.rect[0].launch(x + off[0], x + off[0], v, now);
                        }
                        bar.hit = None;
                        if d.vis.eval(now, BAR_VIS).0 > bar.vis.eval(now, BAR_VIS).0 {
                            bar.vis = d.vis;
                        }
                        (fresh, bar.seen, bar.flying) = (false, true, !same);
                        bar.shadow = self.bar_shadow_turn(from, &row);
                        self.hand_over(from, at, same);
                    }
                    if linked {
                        self.quell(i, at);
                    }
                    // 滑块物理（Rest::hits）：只有去最边上那一格的照原来的弹簧走，只是范围变大、撞上那头折回（见 reflect::Reflect）；
                    // 中间的照不开物理一样滑过去（不冲过头）。途中换了目标从此刻的位置、速度接着走
                    let hits = !fresh && row.extra & STRIP_HITS != 0;
                    let edge = |e: Option<&(u32, [f32; 4])>| cells.len() > 1 && e.is_some_and(|e| e.0 == c);
                    let wall = match () {
                        _ if !hits => 0.0,
                        _ if edge(cells.first()) => -1.0,
                        _ if edge(cells.last()) => 1.0,
                        _ => 0.0,
                    };
                    let (old, (x, v)) = (bar.rect[0].to, bar.left(now));
                    if fresh {
                        bar.hit = None;
                    } else if wall != 0.0 && to[0] != old {
                        let from = match bar.hit {
                            Some(h) => h.at(now),
                            None => bar.rect[0].motion(now, BAR_OMEGA),
                        };
                        let (reach, rest) = (HIT_REACH * self.scale, HIT_REST * self.scale);
                        bar.hit = Some(Reflect::new(from, to[0], now, crate::spring::rebound_ratio(), reach, rest, Glide::new));
                    } else if wall == 0.0 && bar.hit.take().is_some() {
                        bar.rect[0].launch(old, x, v, now);
                    }
                    for (k, (s, v)) in bar.rect.iter_mut().zip(to).enumerate() {
                        if fresh || k == 0 && bar.hit.is_some() {
                            s.snap(v);
                        } else {
                            s.glide(v, now, BAR_OMEGA);
                        }
                    }
                    // 入场（Rest::drawer，写了 link 的也是）：没有条可接的像抽屉一样从这一行的顶上往下抽出来（高从 0 长到整行），不在原地淡入
                    if fresh && drawer {
                        bar.rect[Bar::DRAWER].snap(0.0);
                        bar.rect[Bar::DRAWER].glide(to[Bar::DRAWER], now, BAR_OMEGA);
                    }
                    // 从没有高的地方（刚出现、滑出去了又在这一框里亮起）长出来的照抽屉画，不压扁
                    if drawer && bar.slide == Slide::Off && bar.rect[Bar::DRAWER].eval(now, BAR_OMEGA).0 < 0.5 && to[Bar::DRAWER] > 0.0 {
                        (bar.slide, bar.full) = (Slide::In, to[Bar::DRAWER]);
                    }
                    if drawer || !bar.seen && chosen.is_some() {
                        bar.vis.snap(1.0);
                    } else {
                        bar.vis.aim(1.0, now, BAR_VIS);
                    }
                    bar.seen = true;
                    bar.snap = row.num[0];
                    bar.chosen = pick;
                    bar.cell = self.slot.get(on as usize).map_or(0, |at| at + 1);
                }
                // 交接途中跟着别的条走的不自己淡出（见 relay_bars）
                // 写了 link 的光标离开时先在原处亮一会儿（LINK_HOLD）：光标穿过框与框之间的空隙、小标题落到别的框里时还亮着，接得上交接。
                // 光标走远了（LINK_REACH 外）、离开窗口的当场收。抽屉式的不淡出：底边不动、往下滑出去（见 Bar::tuck）
                Some(None) if bar.relay.is_none() => {
                    // 目标消失时忘掉选中的行号；同一行号回来时也要重新亮起。
                    bar.chosen = 0;
                    let near = linked && bar.vis.to > 0.0 && cursor.is_some_and(|p| {
                        let (x, y) = (area[0] + bar.left(now).0 + bar.rect[2].to * 0.5, area[1] + bar.rect[1].eval(now, BAR_OMEGA).0 + bar.rect[3].to * 0.5);
                        (p.x - x).hypot(p.y - y) < LINK_REACH * self.scale
                    });
                    if near && bar.hold == 0.0 {
                        bar.hold = now + f64::from(LINK_HOLD);
                    }
                    if (!near || now >= bar.hold) && drawer {
                        bar.tuck(now);
                    } else if !near || now >= bar.hold {
                        bar.vis.aim(0.0, now, BAR_VIS);
                    }
                }
                _ => {}
            }
            let kicks = row.extra >> STRIP_KICKS & 3;
            let kicked = previous_kicks.is_some_and(|old| old != kicks) || (row.extra & STRIP_BOUNCE != 0 && changed);
            if kicked && let Some(n) = pick.checked_sub(1).filter(|_| bar.seen) {
                if pitch > 0.0 {
                    bar.press = Some((now, Point::new(area[2] * 0.5, n as f32 * pitch + tall * 0.5)));
                } else if let Some((_, r)) = chosen {
                    bar.press = Some((now, Point::new(r[0] + r[2] * 0.5 - area[0], r[1] + r[3] * 0.5 - area[1])));
                }
            }
            bar.kicks = kicks;
            if bar.press.is_some_and(|(t, _)| press_bounce((now - t) as f32).is_none()) {
                bar.press = None;
            }
            if bar.shadow.as_ref().is_some_and(|s| s.done(now)) {
                bar.shadow = None;
            }
            (bar.live, bar.over) = (true, inside);
            self.bars.insert(at, bar);
        }
        self.relay_bars();
    }

    fn bar_shadow_turn(&self, from: u32, to: &Row) -> Option<Rc<BarShadowTurn>> {
        let source = self.cur.rows.get(*self.row_of.get(from as usize)? as usize)?;
        if !(solid_linked_bar(source) && solid_linked_bar(to)) {
            return None;
        }
        let donor = self.bars.get(&from)?;
        let from: SmallVec<[_; 2]> = (0..self.linked_shadows).filter_map(|i| self.bar_shadow(source, donor.shadow.as_deref(), i)).collect();
        let to = (0..self.linked_shadows).filter_map(|i| self.bar_shadow(to, None, i));
        from.iter().copied().ne(to).then(|| Rc::new(BarShadowTurn { from, start: self.now }))
    }

    /// 交接给第 i 行（栏在 area，要去屏幕上的 to）的条从哪条接手：同一层滚动里只跟光标、写了 link、自己没在跟着别人走的条，
    /// 还亮着的取最亮的；同一框里的另一组刚淡掉的也算（光标在框里划到另一组的按钮上，见 stayed），都淡了取最近淡掉的。
    /// 别的框里隔得太远（LINK_REACH）的不接：一路滑过大半页太拖。返回它的槽、它的坐标换到这一条的要加多少、是不是同一框
    fn donor(&self, i: u32, area: [f32; 4], to: [f32; 4], mine: &Bar, stayed: bool) -> Option<(u32, [f32; 2], bool)> {
        let now = self.now;
        let panel = self.cur.parent[i as usize];
        let scroll = self.scroller_of(i);
        let reach = LINK_REACH * self.scale;
        let mut best: Option<(u32, [f32; 2], bool, f32, f64)> = None;
        for &j in &self.bar_rows {
            let r = &self.cur.rows[j as usize];
            let (from, p) = (self.slot[j as usize], self.cur.parent[j as usize]);
            if j == i || p == u32::MAX || r.extra & STRIP_LINK == 0 || r.extra & (STRIP_PICK | STRIP_DRIVEN) != 0 || r.is(flag::MARK) || self.scroller_of(j) != scroll {
                continue;
            }
            let Some(d) = self.bars.get(&from).filter(|d| d.seen && d.relay.is_none()) else { continue };
            let same = p == panel;
            let vis = d.vis.eval(now, BAR_VIS).0;
            if vis < LINK_VIS && !same {
                continue;
            }
            let o = self.screen(p as usize);
            let off = [o[0] - area[0], o[1] - area[1]];
            if !same {
                let (x, y) = (d.left(now).0 + o[0], d.rect[1].eval(now, BAR_OMEGA).0 + o[1]);
                let (w, h) = (d.rect[2].eval(now, BAR_OMEGA).0, d.rect[3].eval(now, BAR_OMEGA).0);
                let gap = ((x + w * 0.5) - (to[0] + to[2] * 0.5)).hypot((y + h * 0.5) - (to[1] + to[3] * 0.5));
                if gap > reach {
                    continue;
                }
            }
            let since = d.vis.since();
            if best.is_none_or(|b| vis > b.3 + 1e-3 || ((vis - b.3).abs() <= 1e-3 && since > b.4)) {
                best = Some((from, off, same, vis, since));
            }
        }
        let (from, off, same, vis, since) = best?;
        // 自己也是刚在这一框里淡掉的、比它淡得晚：从自己淡掉的地方接着走
        if stayed && vis < LINK_VIS && mine.vis.since() >= since {
            return None;
        }
        Some((from, off, same))
    }

    /// 第 i 行（槽 at）的条亮起：同一层滚动里别的写了 link、还亮着、没在跟着走的条当场往下滑出去，不等 LINK_HOLD——
    /// 同一时刻只亮一条（没交接上的：隔得太远、自己还没收完就又亮起，见 donor）
    fn quell(&mut self, i: u32, at: u32) {
        let (now, scroll) = (self.now, self.scroller_of(i));
        for k in 0..self.bar_rows.len() {
            let j = self.bar_rows[k];
            let (r, from) = (&self.cur.rows[j as usize], self.slot[j as usize]);
            if from == at || r.extra & STRIP_LINK == 0 || r.extra & (STRIP_PICK | STRIP_DRIVEN) != 0 || r.is(flag::MARK) || self.scroller_of(j) != scroll {
                continue;
            }
            if let Some(b) = self.bars.get_mut(&from).filter(|b| b.relay.is_none() && b.vis.to > 0.0 && b.rect[Bar::DRAWER].to != 0.0) {
                if r.extra & STRIP_SOFT_ENTRY != 0 {
                    b.vis.aim(0.0, now, BAR_VIS);
                } else {
                    b.tuck(now);
                }
                (b.hold, b.live) = (now, true);
            }
        }
    }

    /// 外面最近的滚动区域（没有的是 u32::MAX）。只在同一层滚动里交接：两个框跟着同一层滚，交接途中不会错开
    fn scroller_of(&self, i: u32) -> u32 {
        let mut p = self.cur.parent[i as usize];
        while p != u32::MAX && !self.cur.rows[p as usize].style().scroll {
            p = self.cur.parent[p as usize];
        }
        p
    }

    /// 槽 from 的条把亮条交给槽 to 的：同一框里的就地收起（由 to 接着画），别的框里的跟着 to 走；原来跟着 from 走的改跟 to
    fn hand_over(&mut self, from: u32, to: u32, same: bool) {
        for b in self.bars.values_mut() {
            if b.relay == Some(from) {
                b.relay = Some(to);
            }
        }
        if let Some(d) = self.bars.get_mut(&from) {
            if same {
                d.hide();
                (d.relay, d.flying) = (None, false);
            } else {
                (d.relay, d.flying) = (Some(to), true);
            }
            (d.press, d.hold) = (None, 0.0);
            d.live = true;
        }
    }

    /// 交接途中跟着走的条：照着领头的那条此刻的样子（换到自己框里的坐标）画，两条在屏幕上是同一条弹簧；领头的停稳了就收起。
    /// 一个框套着另一个（卡片里的一排芯片）：里面那个框整个在外面那个里，两条都画就在里面叠成两层，只让外面的画——
    /// 跟着走的在里面就当场收起，领头的在里面就先藏着（veil），到了再由它接着画
    fn relay_bars(&mut self) {
        let now = self.now;
        let veiled: SmallVec<[u32; 4]> = self.bars.iter().filter(|(_, b)| b.veil).map(|(&at, _)| at).collect();
        for at in veiled {
            if let Some(b) = self.bars.get_mut(&at) {
                (b.veil, b.live) = (false, true);
            }
        }
        for k in 0..self.bar_rows.len() {
            let i = self.bar_rows[k] as usize;
            let at = self.slot[i];
            let Some(lead) = self.bars.get(&at).and_then(|b| b.relay) else { continue };
            let panel = self.cur.parent[i];
            let host = self
                .row_of
                .get(lead as usize)
                .copied()
                .filter(|&j| j != u32::MAX)
                .map(|j| self.cur.parent[j as usize])
                .filter(|&p| p != u32::MAX && panel != u32::MAX);
            let l = self.bars.get(&lead).filter(|l| l.relay.is_none() && l.moving(now)).map(|l| {
                (l.rect, l.vis, l.slide, l.full, l.hit.is_some().then(|| l.left(now)), l.shadow.clone())
            });
            let inside = |a: u32, b: u32| a > b && a < b + self.cur.rows[b as usize].len;
            let (inner, outer) = host.map_or((false, false), |h| (inside(panel, h), inside(h, panel)));
            let off = host.filter(|_| !inner).map(|p| {
                let (o, a) = (self.screen(p as usize), self.screen(panel as usize));
                [o[0] - a[0], o[1] - a[1]]
            });
            let Some(b) = self.bars.get_mut(&at) else { continue };
            b.live = true;
            match (l, off) {
                (Some((l_rect, l_vis, l_slide, l_full, l_left, l_shadow)), Some(off)) => {
                    for (k, c) in b.rect.iter_mut().enumerate() {
                        *c = l_rect[k].shifted(if k < 2 { off[k] } else { 0.0 });
                    }
                    (b.slide, b.full) = (l_slide, l_full);
                    if let Some((x, v)) = l_left {
                        b.rect[0].launch(x + off[0], x + off[0], v, now);
                    }
                    (b.vis, b.press, b.hit, b.flying) = (l_vis, None, None, true);
                    b.shadow = l_shadow;
                    if outer && let Some(l) = self.bars.get_mut(&lead) {
                        (l.veil, l.live) = (true, true);
                    }
                }
                _ => {
                    b.hide();
                    (b.relay, b.flying, b.hold) = (None, false, 0.0);
                }
            }
        }
    }

    /// row（在 top 里）还在入场，或在入场的条目里
    fn coming_in(&self, row: u32, top: u32) -> bool {
        let mut i = row;
        while i != top && i != u32::MAX {
            if self.items[i as usize] && self.s.live[self.slot[i as usize] as usize].as_ref().and_then(|l| l.entry).is_some_and(|e| !e.done(self.now)) {
                return true;
            }
            i = self.cur.parent[i as usize];
        }
        false
    }

    /// 一行此刻在屏幕上的矩形（设备像素，含动画）
    pub(super) fn screen(&self, row: usize) -> [f32; 4] {
        self.placed(row, &self.layer.borrow())
    }

    pub(super) fn placed(&self, row: usize, l: &FlatLayer) -> [f32; 4] {
        let Some(n) = l.nodes.get(self.slot[row] as usize) else { return [0.0; 4] };
        let d = l.shift(n);
        [n.rect[0] + d[0], n.rect[1] + d[1], n.rect[2], n.rect[3]]
    }
}

/// 行间多宽的空隙算还在一栏的行之间（逻辑像素）
const GAP_BRIDGE: f32 = 24.0;
/// 交接（Rest::link）：别的框里的条至少还有多亮才接手、两条隔着多远以内（逻辑像素，条的中心到要去的按钮的中心）
const LINK_VIS: f32 = 0.3;
const LINK_REACH: f32 = 420.0;
/// 交接：光标离开写了 link 的条之后它在原处再亮多久（秒），等光标穿过框与框之间的空隙
const LINK_HOLD: f32 = 0.35;

/// 光标落在两个按钮之间的空隙里：上下（或左右）各挨着一个，隔着都不到 gap，另一个方向上光标在按钮的范围里
fn bridged(cells: &[(u32, [f32; 4])], p: Point<f32>, gap: f32) -> bool {
    let side = |axis: usize, before: bool| {
        let (along, across) = if axis == 1 { (p.y, p.x) } else { (p.x, p.y) };
        let o = 1 - axis;
        cells.iter().any(|(_, r)| {
            let (lo, hi) = (r[axis], r[axis] + r[axis + 2]);
            across >= r[o] && across < r[o] + r[o + 2] && if before { along >= hi && along - hi < gap } else { along < lo && lo - along < gap }
        })
    };
    (0..2).any(|axis| side(axis, true) && side(axis, false))
}

#[cfg(test)]
mod tests {
    use super::bridged;
    use crate::Point;

    /// 两行之间的空隙算在行之间；行外、隔得太远、只挨着一行的不算
    #[test]
    fn gap_between_rows_is_bridged() {
        let rows = [(1, [0.0, 0.0, 100.0, 40.0]), (2, [0.0, 54.0, 100.0, 40.0]), (3, [0.0, 200.0, 100.0, 40.0])];
        assert!(bridged(&rows, Point::new(50.0, 47.0), 24.0));
        assert!(!bridged(&rows, Point::new(150.0, 47.0), 24.0), "行的左右范围之外");
        assert!(!bridged(&rows, Point::new(50.0, 140.0), 24.0), "离两行都远");
        assert!(!bridged(&rows, Point::new(50.0, 100.0), 24.0), "只挨着上面一行");
        let chips = [(1, [0.0, 0.0, 40.0, 30.0]), (2, [48.0, 0.0, 40.0, 30.0])];
        assert!(bridged(&chips, Point::new(44.0, 15.0), 24.0), "左右挨着的两格之间");
    }
}
