//! 鼠标与滚动：悬停、按下、拖动、点击、命中测试、滚轮。

use crate::ease::secs;
use crate::flat::FlatLayer;
use crate::fx::{Fade, HOVER_IN, HOVER_OUT, PRESS_IN, PRESS_OUT};
use crate::*;
use smallvec::SmallVec;

use crate::frame::*;
use crate::ui::{STRIP_FADES, STRIP_HOME, STRIP_STILL};

use super::*;

impl<A: 'static> Engine<A> {
    /// 光标在 p（设备像素；None 为不在这一块里）：悬停的是哪些
    pub fn hover(&mut self, p: Option<Point<f32>>, now: f64) -> Hit<A> {
        self.now = now;
        let moved = self.mouse != p;
        self.mouse = p;
        self.hover_due = false;
        let mut on: SmallVec<[u32; 8]> = SmallVec::new();
        let mut cursor = CursorKind::Arrow;
        if let Some(p) = p {
            let l = self.layer.borrow();
            let sweep_now = if self.cur.sweeps.is_empty() { 0.0 } else { secs(crate::now()) };
            let mut floor = 0usize;
            for &i in self.hit_rows.iter().rev() {
                let i = i as usize;
                let r = &self.cur.rows[i];
                if (i < floor && !self.contains_row(i, floor)) || !self.hit_in(&l, sweep_now, i, p) {
                    continue;
                }
                on.push(self.slot[i]);
                if cursor == CursorKind::Arrow {
                    cursor = r.style().cursor;
                }
                if r.is(flag::BLOCK) && floor == 0 {
                    floor = i;
                }
            }
        }
        let was = std::mem::replace(&mut self.hovered, on);
        let mut fires = SmallVec::new();
        let mut changed = false;
        let t = instant_of(now);
        // 离开的（原来在、现在不在）与进来的（现在在、原来不在）
        let left: SmallVec<[u32; 8]> = was.iter().copied().filter(|at| !self.hovered.contains(at)).collect();
        let entered: SmallVec<[u32; 8]> = self.hovered.iter().copied().filter(|at| !was.contains(at)).collect();
        for (list, to) in [(left, 0u64), (entered, 1)] {
            for at in list {
                let i = self.row_of.get(at as usize).copied().unwrap_or(u32::MAX);
                if i == u32::MAX {
                    continue;
                }
                if self.cur.rows[i as usize].style().moves.hover.is_some() {
                    let secs = if to == 1 { HOVER_IN } else { HOVER_OUT };
                    self.live_mut(at).hover.get_or_insert(Fade::rest(0.0)).retarget(to as f32, t, secs);
                    changed = true;
                }
                if let Some(a) = self.cur.act(i, On::Hover) {
                    fires.push(self.cur.fire(a, to));
                }
            }
        }
        if moved && !self.bar_rows.is_empty() {
            if self.all_due {
                // 节点表还是上次排的（比如设备像素比刚变，各按钮还在旧的设备像素上）：等下一次摆节点时再看指着谁
                self.bars_due = true;
                changed = true;
            } else {
                self.step_bars(false);
                changed |= self.bars_moving();
            }
        }
        Hit { fires, changed, cursor }
    }

    /// 上次看过之后有东西挪过、光标动过：悬停要再看一遍
    pub(crate) fn hover_stale(&self, p: Option<Point<f32>>) -> bool {
        self.hover_due || self.mouse != p
    }

    /// 按下：记下按着的是哪个。按在能拖的上面时是拖动的开头
    pub fn press(&mut self, p: Point<f32>, now: f64) -> (bool, Option<Fire<A>>) {
        self.hover(Some(p), now);
        let t = instant_of(now);
        let hit = self.hovered.iter().copied().find(|&at| {
            let i = self.row_of[at as usize];
            self.cur.act(i, On::Press).is_some() || self.cur.act(i, On::Drag).is_some() || self.cur.rows[i as usize].style().moves.press.is_some()
        });
        self.pressed = hit;
        self.dragged = hit.filter(|&at| self.cur.act(self.row_of[at as usize], On::Drag).is_some());
        if let Some(at) = hit
            && self.cur.rows[self.row_of[at as usize] as usize].style().moves.press.is_some()
        {
            self.live_mut(at).press.get_or_insert(Fade::rest(0.0)).retarget(1.0, t, PRESS_IN);
        }
        self.bounce_bars(p, now, false);
        self.drag_held = self.dragged.is_some_and(|at| self.arriving(at));
        (hit.is_some(), self.drag(p, DragPhase::Start))
    }

    /// 按下的那一刻要跑的（按下之后问）
    pub(crate) fn downed(&self) -> Option<Fire<A>> {
        self.hovered_rows().into_iter().find_map(|i| self.cur.act(i, On::Down)).map(|a| self.cur.fire(a, 0))
    }

    pub fn dragging(&self) -> bool {
        self.dragged.is_some()
    }

    /// 光标还在这张表里（上次看悬停时）：离开时要再看一遍
    pub(crate) fn pointer_in(&self) -> bool {
        self.mouse.is_some()
    }

    /// 登记了点在外面的事件（见 Ui::on_outside）
    pub(crate) fn has_outside(&self) -> bool {
        self.cur.acts.iter().any(|a| a.on == On::Outside)
    }

    /// 按着拖到 p：要跑的事件。End 之后就松开了
    pub fn drag(&mut self, p: Point<f32>, phase: DragPhase) -> Option<Fire<A>> {
        let at = self.dragged?;
        let mut phase = phase;
        if phase == DragPhase::End {
            self.dragged = None;
        }
        if self.drag_held {
            if phase != DragPhase::Move || self.arriving(at) {
                return None;
            }
            self.drag_held = false;
            phase = DragPhase::Start;
        }
        let row = self.row_of.get(at as usize).copied().filter(|&i| i != u32::MAX);
        let mut k = Point::new(0.0, 0.0);
        if let Some(i) = row
            && let Some(a) = self.cur.act(i, On::Drag)
        {
            let r = self.screen(i as usize);
            let part = |v: f32, o: f32, w: f32| if w > 0.0 { (v - o) / w } else { 0.0 };
            k = Point::new(part(p.x, r[0], r[2]), part(p.y, r[1], r[3]));
            self.drag_by = Some(self.cur.fire(a, 0));
        }
        let arg = Drag { at: k, phase }.pack();
        let by = self.drag_by.as_ref().map(|f| f.with(arg));
        if phase == DragPhase::End {
            self.drag_by = None;
        }
        by
    }

    /// 还没入场到看得清
    fn arriving(&self, at: u32) -> bool {
        let mut i = self.row_of.get(at as usize).copied().unwrap_or(u32::MAX);
        while i != u32::MAX {
            let entry = self.s.live[self.slot[i as usize] as usize].as_ref().and_then(|l| l.entry);
            if self.items[i as usize] && entry.is_some_and(|e| e.alpha.value(self.now) < DRAG_SEEN) {
                return true;
            }
            i = self.cur.parent[i as usize];
        }
        false
    }

    /// 能拖的各行此刻的范围（逻辑像素，裁掉看不见的）：触屏上在它们上面横着划是拖，不是滚动
    pub(crate) fn drag_areas(&self) -> SmallVec<[(Rect<Px>, TouchDrag); 8]> {
        let rows = self.cur.acts.iter().filter(|a| a.on == On::Drag).map(|a| (a.row, TouchDrag::Horizontal)).chain(self.cur.holds.iter().map(|&i| (i, TouchDrag::Hold)));
        let shown = rows.map(|(i, kind)| {
            let (b, _, clip, _) = self.now_at(i as usize);
            (clip.map_or(b, |c| b.intersect(&c.bounds)), kind)
        });
        shown.filter(|(b, _)| b.width.0 > 0.0 && b.height.0 > 0.0).collect()
    }

    /// 挡住底下别的东西的各行此刻的范围
    pub(crate) fn blockers(&self) -> SmallVec<[(u32, Rect<Px>); 4]> {
        let rows = self.hit_rows.iter().filter(|&&i| self.cur.rows[i as usize].is(flag::BLOCK)).map(|&i| (i, self.now_at(i as usize)));
        rows.map(|(i, (b, _, clip, _))| (i, clip.map_or(b, |c| b.intersect(&c.bounds)))).filter(|(_, b)| b.width.0 > 0.0 && b.height.0 > 0.0).collect()
    }

    /// 窗口里 p 处（设备像素）对第 i 行来说在哪：按曲线挪开的（见 Ui::sweep）挪回来
    fn unswept_at(&self, i: usize, p: Point<f32>, now: f64) -> Point<f32> {
        if self.cur.sweeps.is_empty() {
            return p;
        }
        let row = i as u32;
        let mut out = p;
        for s in &self.cur.sweeps {
            if s.row <= row && row < s.row + self.cur.rows[s.row as usize].len {
                let o = s.motion.pose(now - s.born).offset;
                out.x -= o.x.0 * self.scale;
                out.y -= o.y.0 * self.scale;
            }
        }
        out
    }

    /// 按曲线挪开的各行
    pub(crate) fn sweeps(&self) -> &[Sweep] {
        &self.cur.sweeps
    }

    /// 光标在一个挡住底下的东西上
    pub(crate) fn blocked(&self) -> bool {
        self.hovered_rows().iter().any(|&i| self.cur.rows[i as usize].is(flag::BLOCK))
    }

    /// 光标底下的各行，从里到外
    pub(crate) fn hovered_rows(&self) -> SmallVec<[u32; 8]> {
        self.hovered.iter().filter_map(|&at| self.row_of.get(at as usize).copied()).filter(|&i| i != u32::MAX).collect()
    }

    /// 一行在视口外（或只露出一部分）时，把它外面的滚动区域平滑地滚到刚好露出它
    pub(crate) fn reveal(&self, row: usize) {
        let mut i = self.cur.parent[row];
        while i != u32::MAX {
            let r = &self.cur.rows[i as usize];
            if r.style().scroll {
                // 静止的位置，入场、别处的动画不算
                let content = self.slot[i as usize + 1] as usize;
                let at = self.slot[row] as usize;
                let y = |at: usize| (f64::from(self.s.out[at].y) + self.s.moved[at].y) as f32;
                let top = y(at) - y(content);
                if let Some(s) = self.cur.scrollers.get(r.extra as usize) {
                    s.reveal(top, top + self.s.out[at].height);
                }
                return;
            }
            i = self.cur.parent[i as usize];
        }
    }

    /// 按在 p：按在外面的那些要跑的事件
    pub(crate) fn outside(&self, p: Point<f32>) -> SmallVec<[Fire<A>; 2]> {
        let out = self.cur.acts.iter().filter(|a| a.on == On::Outside && !(a.row..a.row + self.cur.rows[a.row as usize].len).any(|i| self.hit(i as usize, p)));
        out.map(|a| self.cur.fire(a, 0)).collect()
    }

    /// 在 p 按了右键：最里面登记了的接
    pub fn context(&mut self, p: Point<f32>, now: f64) -> Option<Fire<A>> {
        self.hover(Some(p), now);
        self.hovered_rows().iter().find_map(|&i| self.cur.act(i, On::Context)).map(|a| self.cur.fire(a, 0))
    }

    /// 滚轮：光标底下最里面的滚动区域接，它不接就往外让。接了的，另有它登记的事件
    pub fn wheel(&self, p: Point<f32>, e: &WheelInput) -> (bool, Option<Fire<A>>) {
        let took = self.scroll_rows.iter().rev().find(|&&i| self.hit(i as usize, p) && self.cur.scrollers.get(self.cur.rows[i as usize].extra as usize).is_some_and(|s| s.wheel(e)));
        (took.is_some(), took.and_then(|&i| self.cur.act(i, On::Scroll)).map(|a| self.cur.fire(a, 0)))
    }

    /// 点在 p：栏的亮条回弹。选择条的要等点中了才回弹（picked），灰条这时才落到那一个上
    fn bounce_bars(&mut self, p: Point<f32>, now: f64, picked: bool) {
        for k in 0..self.bar_rows.len() {
            let i = self.bar_rows[k];
            // 选择条、写了点中才回弹的，等点中
            let extra = self.cur.rows[i as usize].extra & 0xffff_ffff;
            if extra & STRIP_STILL != 0 || (extra & !(STRIP_FADES | STRIP_HOME) > 0) != picked {
                continue;
            }
            let area = self.screen(self.cur.parent[i as usize] as usize);
            if p.x >= area[0] && p.y >= area[1] && p.x < area[0] + area[2] && p.y < area[1] + area[3] {
                let at = self.slot[i as usize];
                self.bars.entry(at).or_default().press = Some((now, Point::new(p.x - area[0], p.y - area[1])));
            }
        }
    }

    /// 松开：还在按下的那个上面就是点了它
    pub fn release_at(&mut self, p: Option<Point<f32>>, now: f64) -> Option<Fire<A>> {
        self.now = now;
        let at = self.pressed.take()?;
        let i = *self.row_of.get(at as usize)?;
        if i == u32::MAX {
            return None;
        }
        if self.cur.rows[i as usize].style().moves.press.is_some() {
            self.live_mut(at).press.get_or_insert(Fade::rest(1.0)).retarget(0.0, instant_of(now), PRESS_OUT);
        }
        let p = p.filter(|p| self.hit(i as usize, *p))?;
        if self.cur.rows[i as usize].is(flag::CELL) {
            self.bounce_bars(p, now, true);
        }
        let a = self.cur.act(i, On::Press)?;
        Some(self.cur.fire(a, 0))
    }

    /// 一行上登记的点击（测试、驱动用）
    pub fn click(&self, row: usize) -> Option<Fire<A>> {
        let mut i = row as u32;
        while i != u32::MAX {
            if let Some(a) = self.cur.act(i, On::Press) {
                return Some(self.cur.fire(a, 0));
            }
            i = self.cur.parent[i as usize];
        }
        None
    }

    fn contains_row(&self, outer: usize, i: usize) -> bool {
        i > outer && i < outer + self.cur.rows[outer].len as usize
    }

    /// 设备像素的点落在一行此刻的范围里
    pub(super) fn hit(&self, i: usize, p: Point<f32>) -> bool {
        let now = if self.cur.sweeps.is_empty() { 0.0 } else { secs(crate::now()) };
        self.hit_in(&self.layer.borrow(), now, i, p)
    }

    fn hit_in(&self, l: &FlatLayer, sweep_now: f64, i: usize, p: Point<f32>) -> bool {
        let p = self.unswept_at(i, p, sweep_now);
        let Some(n) = l.nodes.get(self.slot[i] as usize) else { return false };
        let d = l.shift(n);
        let (x, y) = (n.rect[0] + d[0], n.rect[1] + d[1]);
        let inside = p.x >= x && p.y >= y && p.x < x + n.rect[2] && p.y < y + n.rect[3];
        let clip = (n.clip > 0.0).then(|| l.resolved_clip(n.clip as usize));
        inside && clip.is_none_or(|c| p.x >= c.rect[0] && p.y >= c.rect[1] && p.x < c.rect[2] && p.y < c.rect[3])
    }

    /// 滚动一块（样式写了 scroll 的，第一个子节点是内容）：只改节点表。列表盖不住时返回 true，要重写
    pub fn scroll_by(&mut self, id: u64, dy: f32) -> bool {
        let Some(i) = self.cur.rows.iter().position(|r| r.id == id) else { return false };
        let at = self.slot[i] as usize;
        let view = self.s.out[at].height;
        let content = self.slot.get(i + 1).map_or(0.0, |&c| self.s.out[c as usize].height);
        let y = (self.s.scroll[at][1] + dy).clamp(0.0, (content - view).max(0.0));
        self.s.scroll[at][1] = y;
        self.due(at as u32);
        self.mem.scroll.insert(id, [0.0, y]);
        let Some(l) = self.cur.lists.iter().find(|l| l.id == id).copied() else { return false };
        let m = &self.mem.lists[&id];
        let (a, b, n) = (m.at(y) as u32, (m.at(y + view) + 1) as u32, m.len() as u32);
        let (mid, was) = ((a + b) / 2, (l.from + l.to) / 2);
        let edge = l.from == 0 && a <= was || l.to == n;
        a < l.from || b.min(n) > l.to || (!edge && mid.abs_diff(was) >= 4)
    }
}
