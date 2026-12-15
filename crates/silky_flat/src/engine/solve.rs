//! 排、摆：求解尺寸与位置，把结果摆上去并起动画。

use crate::fx::GLIDE;
use crate::*;
use smallvec::SmallVec;

use crate::layout_types::*;
use crate::frame::*;
use crate::motion::*;
use crate::rise::Gauge;
use crate::solve::*;

use super::*;

impl<A: 'static> Engine<A> {
    /// 在给的空间里排，返回整块的大小。没变的直接沿用
    pub fn solve(&mut self, avail: Size<Room>) -> Size<f32> {
        if self.cur.rows.is_empty() {
            return Size::new(0.0, 0.0);
        }
        let bits = [avail.width, avail.height].map(|a| match a {
            Room::Exact(p) => p.0.to_bits(),
            Room::Min => u32::MAX,
            Room::Max => u32::MAX - 1,
        });
        if self.avail != Some(bits) {
            self.avail = Some(bits);
            self.any_l = true;
        }
        if !self.any_l {
            return self.s.rel[self.slot[0] as usize].size();
        }
        crate::profile::solved();
        let _time = crate::profile::span(None, crate::profile::Pass::Solve);
        self.set_heights();
        // 伸缩、换字途中：先按没对齐到像素的高度排一遍记下各行，再按对齐的排。两遍差出来的是对齐舍掉的零头
        // 让各行挪了多少、高了多少，不管怎么排（靠下、居中、有占满剩余的）都对；画的时候补上（见 spread_ease）
        let swaps = self.swaps_resizing();
        let out = if !swaps && !self.fit_ease && let Some(out) = self.stack_animation(avail) {
            out
        } else if self.ease.is_empty() && !swaps && !self.fit_ease {
            self.gaps.clear();
            self.exact_root = None;
            self.pass(avail, true, false)
        } else {
            self.unround(true, swaps);
            let x = self.pass(avail, false, false);
            self.unround(false, swaps);
            self.gaps.clear();
            self.recorded.resize(self.s.rel.len(), false);
            let out = self.pass(avail, true, true);
            self.exact_root = ((x.width - out.width).abs() >= 1e-3 || (x.height - out.height).abs() >= 1e-3).then_some(x);
            // 只比较第二遍写过的槽（包括缓存命中但被父级重新定位的行）。
            self.gaps.retain_mut(|(at, d)| {
                let i = *at as usize;
                self.recorded[i] = false;
                let a = self.s.rel[i];
                *d = [d[0] - a.x, d[1] - a.y, d[2] - a.height].map(|v| if v.abs() < 1e-3 { 0.0 } else { v });
                i != 0 && *d != [0.0; 3]
            });
            out
        };
        self.any_l = false;
        self.need_settle = true;
        out
    }

    /// 自然高度的简单竖排：单个块的伸缩不影响兄弟的尺寸。只排对齐的一遍，
    /// 精确位置沿主轴累加。块内部必须与它的高度无关，否则仍用双遍。
    fn stack_animation(&mut self, avail: Size<Room>) -> Option<Size<f32>> {
        let &[(row, exact)] = self.ease.as_slice() else { return None };
        let root = self.slot[0] as usize;
        let i = row as usize;
        if !self.s.plan[root].stack() || !self.s.height[root].is_nan() || self.cur.parent[i] != 0
            || self.cur.rows[i].style().moves.down_only || !exact.is_finite() || exact < 0.0 {
            return None;
        }
        let rows = &self.cur.rows;
        let end = i + rows[i].len as usize;
        for child in &rows[i + 1..end] {
            let l = &child.style().l;
            if child.len != 1 || !matches!(l.size.height, Extent::Px(_))
                || *l != (Layout { size: l.size, ..Layout::BASE }) {
                return None;
            }
        }
        let gap = rows[0].style().l.gap.height;
        let out = self.pass(avail, true, false);
        self.gaps.clear();
        self.recorded.resize(self.s.rel.len(), false);
        let mut j = 1;
        let (mut y, mut sum, mut count) = (0.0, 0.0, 0usize);
        while j < self.cur.rows.len() {
            let at = self.slot[j];
            let rect = self.s.rel[at as usize];
            let h = if j == i { exact } else { rect.height };
            if count != 0 {
                y += gap;
            }
            let delta = |v: f32| if v.abs() < 1e-3 { 0.0 } else { v };
            let d = [0.0, delta(y - rect.y), delta(h - rect.height)];
            if d != [0.0; 3] {
                self.gaps.push((at, d));
            }
            y += h;
            sum += h;
            count += 1;
            j += self.cur.rows[j].len as usize;
        }
        // 同通用路径：容器高度最后一次加总间隙，位置则逐项加间隙。
        let height = sum + gap * (count - 1) as f32;
        self.exact_root = ((height - out.height).abs() >= 1e-3).then_some(Size::new(out.width, height));
        // 表头占槽 0，根本身也有绘制矩形，和双遍一样补上它的高度差。
        if self.exact_root.is_some() {
            self.gaps.push((root as u32, [0.0, 0.0, height - out.height]));
        }
        Some(out)
    }

    /// 整块按伸缩途中没对齐到像素的高度排出来有多大；没在伸缩、两样一样的为 None。
    /// 外面按内容定高地嵌着这一块时用它：外面的也按零头补（见 solve）
    pub(crate) fn unsnapped(&self) -> Option<Size<f32>> {
        self.exact_root
    }

    /// 伸缩的高度按没对齐的（exact）、对齐到像素的排；换字途中的、内嵌的重新量
    fn unround(&mut self, exact: bool, swaps: bool) {
        for k in 0..self.ease.len() {
            let (i, h) = self.ease[k];
            let at = self.slot[i as usize] as usize;
            self.s.height[at] = if exact { h } else { self.snap().round_len(h) };
            self.dirty_up(i as usize);
        }
        for k in 0..self.cur.fits.len() {
            self.dirty_up(self.cur.fits[k].row as usize);
        }
        if swaps {
            for k in 0..self.special.len() {
                let i = self.special[k] as usize;
                let at = self.slot[i] as usize;
                if self.cur.rows[i].is(flag::SWAP)
                    && self.s.live[at].as_ref().and_then(|l| l.swap.as_ref()).is_some_and(|s| s.resize.is_some())
                {
                    self.dirty_up(i);
                }
            }
        }
    }

    /// 有正在换字、框的大小还在过渡的
    fn swaps_resizing(&self) -> bool {
        self.special.iter().any(|&i| {
            let at = self.slot[i as usize] as usize;
            self.cur.rows[i as usize].is(flag::SWAP) && self.s.live[at].as_ref().and_then(|l| l.swap.as_ref()).is_some_and(|s| s.resize.is_some())
        })
    }

    /// 排一遍。snap：按对齐到像素的排（换字途中的高度、内嵌的界面），否则按没对齐的
    fn pass(&mut self, avail: Size<Room>, snap: bool, record: bool) -> Size<f32> {
        let mut fit_ease = false;
        let grid = self.snap();
        let Self { cur, slot, s, te, pool, computed, scale, column_wrap, now, fitted, .. } = self;
        let mut shaped = std::mem::take(&mut s.shaped);
        let mut live = std::mem::take(&mut s.live);
        let mut prose = std::mem::take(&mut s.prose);
        let mut measure = |row: u32, known: Size<Option<f32>>, avail: Size<Room>| -> Size<f32> {
            let width = known.width.or(match avail.width {
                Room::Exact(w) => Some(w.0),
                Room::Min => Some(0.0),
                Room::Max => None,
            });
            let at = slot[row as usize] as usize;
            let r = &cur.rows[row as usize];
            if r.is(flag::EMBEDDED) {
                let Ok(k) = cur.fits.binary_search_by_key(&row, |f| f.row) else { return Size::new(0.0, 0.0) };
                let fit = &cur.fits[k];
                let (s, x) = ((fit.gauge)(width, false), (fit.gauge)(width, true));
                fitted.insert(r.id, (width, s, x));
                fit_ease |= s != x;
                return if snap { s } else { x };
            }
            if r.prose() {
                let m = prose[at].get_or_insert_with(Box::default);
                if m.hash != r.text {
                    (m.hash, m.gauge) = (r.text, Gauge::default());
                    m.rest = None;
                }
                let text = cur.proses[(r.extra >> 32) as usize].text.borrow();
                let s = text.measure(Size::new(known.width.map(Px), known.height.map(Px)), avail, &mut m.gauge, &te.ts);
                return Size::new(s.width.0, s.height.0);
            }
            let sh = shaped_of(&mut shaped[at], r, row, cur, te);
            let width = if known.width.is_none() && matches!(avail.width, Room::Min) { Some(sh.least_width(te)) } else { width };
            // 正在换的字：大小还在从旧的过去
            match live[at].as_mut().and_then(|l| l.swap.as_mut()) {
                Some(sw) if r.is(flag::SWAP) => {
                    let sz = sw.measure(width, || sh.laid(width, te).size, *now);
                    if snap && sw.resize.is_some() { Size::new(sz.width, (sz.height * *scale).round() / *scale) } else { sz }
                }
                _ => sh.laid(width, te).size,
            }
        };
        // 整块的高度照 Engine::snap 凑整（页面缩放途中不凑或交接着凑，同 place）：比例每帧在变，按此刻的凑出来的高度一帧一变
        let original = record.then_some(OriginalRects { recorded: &mut self.recorded, entries: &mut self.gaps });
        let mut solver = Solver { original, rows: &cur.rows, slot, s, measure: &mut measure, snap: grid, column_wrap: *column_wrap, item_pool: pool, computed };
        let out = solver.root(RowIx(0), avail);
        s.shaped = shaped;
        s.live = live;
        s.prose = prose;
        if snap {
            self.fit_ease = fit_ease;
        }
        out
    }

    /// 高度正在平滑伸缩的：此刻多高。途中按设备像素排，舍掉的零头记下来，画的时候补上（见 spread_ease）：
    /// 不补的话下面的行一格一格地跳，到了尾巴上一帧挪一像素、一帧不动，看着抖
    pub(super) fn set_heights(&mut self) {
        let (now, snap) = (self.now, self.snap());
        let scale = snap.whole_grid().unwrap_or(self.scale);
        let mut ease: SmallVec<[(u32, f32); 8]> = SmallVec::new();
        for k in 0..self.grows.len() {
            let i = self.grows[k] as usize;
            let at = self.slot[i] as usize;
            let closed = self.cur.rows[i].is(flag::CLOSED);
            let moves = &self.cur.rows[i].style().moves;
            let g = self.s.live[at].as_ref().and_then(|l| l.grow);
            let h = match g {
                Some(g) if !g.done(now) => {
                    // 停下时对齐到像素的，离终点不到两个设备像素时把对齐差的那点零头慢慢并进来，停下那一帧不跳
                    let snaps = !(moves.grow_exact || ((g.inner || moves.grow_natural) && !closed));
                    let (v, to) = (g.value(now), g.target());
                    let off = if snaps { snap.round_len(to) - to } else { 0.0 };
                    let exact = v + off * (1.0 - (to - v).abs() * scale * 0.5).clamp(0.0, 1.0);
                    // 页面缩放途中照 Engine::snap（同 place）：按此刻的比例取整的话，高度的零头一会儿进一会儿舍，下面的一帧帧来回跳
                    let h = snap.round_len(exact);
                    if exact != h {
                        ease.push((i as u32, exact));
                    }
                    h
                }
                Some(g) if moves.grow_exact => {
                    if closed { g.value(now) } else { f32::NAN }
                }
                Some(g) if !((g.inner || moves.grow_natural) && !closed) => snap.round_len(g.value(now)),
                None if closed => 0.0,
                _ => f32::NAN,
            };
            if self.s.height[at].to_bits() != h.to_bits() && !(self.s.height[at].is_nan() && h.is_nan()) {
                self.s.height[at] = h;
                self.dirty_up(i);
            }
        }
        // 只是零头变了：排版用缓存，重摆一遍
        if self.ease[..] != ease[..] {
            self.ease.clear();
            self.ease.extend_from_slice(&ease);
            self.any_l = true;
        }
    }

    /// 零头补到画面上（见 solve）：差出来的位置记进 moved（里面的跟着走），高度加到节点的矩形、裁切区上
    fn spread_ease(&mut self) {
        let n = self.s.len();
        self.nudge.resize(n, [0.0; 2]);
        self.drift.resize(n, [0.0; 2]);
        self.stretch.resize(n, 0.0);
        // 新旧两批都要连同祖先重摆。只变了零头的行可能命中布局缓存。
        for at in self.spread.iter().copied().chain(self.gaps.iter().map(|g| g.0)) {
            let mut i = self.row_of.get(at as usize).copied().unwrap_or(u32::MAX);
            while i != u32::MAX && !std::mem::replace(&mut self.s.touched[self.slot[i as usize] as usize], true) {
                i = self.cur.parent[i as usize];
            }
        }
        // 按槽直接比较新旧高度，避免每行都在上一帧的列表里查找。
        // 第二遍排版的标记已清空，借来区分仍在动画中的槽和本帧退出的槽。
        for k in 0..self.gaps.len() {
            let (at, [dx, dy, dh]) = self.gaps[k];
            let i = at as usize;
            self.recorded[i] = true;
            self.nudge[i] = [dx, dy];
            if std::mem::replace(&mut self.stretch[i], dh) != dh {
                self.due(at);
            }
        }
        for k in 0..self.spread.len() {
            let at = self.spread[k];
            let i = at as usize;
            if !self.recorded[i] {
                self.nudge[i] = [0.0; 2];
                if std::mem::replace(&mut self.stretch[i], 0.0) != 0.0 {
                    self.due(at);
                }
            }
        }
        self.spread.clear();
        for &(at, _) in &self.gaps {
            self.recorded[at as usize] = false;
            self.spread.push(at);
        }
    }

    /// 这一行与它的祖先要重新排
    pub(super) fn dirty_up(&mut self, row: usize) {
        self.any_l = true;
        let mut i = row as u32;
        while i != u32::MAX {
            self.s.forget_layout(self.slot[i as usize] as usize);
            i = self.cur.parent[i as usize];
        }
    }

    /// 排完之后：摆好位置（origin 是整块的静止位置，moved 是外面的相对定位平移），起该起的动画。
    /// 返回读到的排版结果对不对得上：对不上的要再写一遍
    pub fn settle(&mut self, origin: Point<f64>, moved: Point<f64>, instant: bool) -> bool {
        let shifted = self.origin != (origin, moved);
        self.origin = (origin, moved);
        if !self.any_l && !self.need_settle && !shifted {
            self.first = false;
            return false;
        }
        self.need_settle = false;
        self.spread_ease();
        self.place(shifted);
        self.laid = true;
        if !instant && !self.first {
            self.glides();
        }
        self.settle_heights();
        self.settle_swaps();
        self.any_l = false;
        self.first = false;
        // 头一次量到高度的：定下的高度对齐到设备像素，与自然排出来的差着零头，下一帧按定下的再排一遍（同 silky_flat）
        if !self.grows.is_empty() {
            self.set_heights();
        }
        // 排版动过的行：字可能换了折法
        for k in 0..self.moved.len() {
            let (i, was) = self.moved[k];
            let at = self.slot[i as usize] as usize;
            if self.cur.rows[i as usize].worded() && was.width != self.s.out[at].width {
                self.s.stale[at] = true;
                self.any_p = true;
            }
        }
        self.stale_reads()
    }

    fn place(&mut self, shifted: bool) {
        let n = self.cur.rows.len();
        self.moved.clear();
        let scale = self.scale;
        // 照 Engine::snap 对齐：页面缩放途中按此刻的比例各块各自取整的话，零头一会儿进一会儿舍，块与块之间来回抖一像素
        // （字本来就按小数位置重新取样着画，见 GlyphZoom）。对齐的方式变了都重新摆（见 Engine::set_snap）
        let snap = self.snap();
        let n_slots = self.s.len();
        self.pace.resize(n_slots, [f64::NAN; 4]);
        self.paced.resize(n_slots, [f64::NAN; 5]);
        let (origin, by0) = self.origin;
        // 零头一层层补上又抵掉（外面的往上、里面的往下）剩下的浮点误差：离整设备像素不到千分之一的就是整的
        let grid = |v: f64| {
            let k = v * f64::from(scale);
            if (k - k.round()).abs() < 1e-3 { k.round() / f64::from(scale) } else { v }
        };
        let mut i = 0usize;
        while i < n {
            let at = self.slot[i] as usize;
            let p = self.cur.parent[i];
            let (o, by) = (self.s.rel[at].at(), self.s.shift[at]);
            let (pr, pm) = if p == u32::MAX {
                (origin, by0)
            } else {
                let ps = self.slot[p as usize] as usize;
                (self.s.rest[ps], self.s.moved[ps])
            };
            let rest = Point::new(pr.x + f64::from(o.x - by.x), pr.y + f64::from(o.y - by.y));
            let [nx, ny] = self.nudge.get(at).copied().unwrap_or([0.0; 2]);
            let moved = Point::new(grid(pm.x + f64::from(by.x + nx)), grid(pm.y + f64::from(by.y + ny)));
            let pd = if p == u32::MAX { [0.0; 2] } else { self.drift.get(self.slot[p as usize] as usize).copied().unwrap_or([0.0; 2]) };
            if let Some(d) = self.drift.get_mut(at) {
                *d = [pd[0] + nx, pd[1] + ny];
            }
            if self.s.placed[at] && !self.s.touched[at] && !shifted && self.s.rest[at] == rest && self.s.moved[at] == moved {
                i += self.cur.rows[i].len as usize;
                continue;
            }
            let sz = self.s.rel[at].size();
            let keep = self.cur.rows[i].worded();
            // 四条边随比例挪得多快：比例变了就按与上次的差算，没变就照旧；头一回当它不随比例挪（逻辑位置不变）。
            // 缩放途中各边的设备像素位置随比例是直线（见 Snap::handoff），一阶差商就推得准，也不放大浮点误差
            let sd = f64::from(scale);
            let edges = [rest.x * sd, rest.y * sd, (rest.x + f64::from(sz.width)) * sd, (rest.y + f64::from(sz.height)) * sd];
            let last = self.paced[at];
            if (last[4] - sd).abs() > 1e-6 {
                self.pace[at] = core::array::from_fn(|k| (edges[k] - last[k]) / (sd - last[4]));
            }
            if self.pace[at][0].is_nan() {
                self.pace[at] = [rest.x, rest.y, rest.x + f64::from(sz.width), rest.y + f64::from(sz.height)];
            }
            self.paced[at] = [edges[0], edges[1], edges[2], edges[3], sd];
            let k = self.pace[at];
            let ((x, w), (y, h)) = (snap.span_at(rest.x, sz.width, keep, scale, [k[0], k[2]]), snap.span_at(rest.y, sz.height, keep, scale, [k[1], k[3]]));
            let out = Rect::new(Point::new(x as f32, y as f32), Size::new(w, h));
            let was = std::mem::replace(&mut self.s.out[at], out);
            let placed = std::mem::replace(&mut self.s.placed[at], true);
            self.s.touched[at] = false;
            self.s.rest[at] = rest;
            if !placed || was != out || self.s.moved[at] != moved {
                self.s.moved[at] = moved;
                self.due(at as u32);
                self.due_fold(p);
                self.paths_due |= self.cur.rows[i].is(flag::ICON);
            }
            if placed && was != out {
                self.moved.push((i as u32, was));
            }
            i += 1;
        }
    }

    /// 在父节点里的位置变了的，从原处滑过去（父节点自己挪动不算）
    fn glides(&mut self) {
        for k in 0..self.moved.len() {
            let (i, was) = self.moved[k];
            if self.cur.rows[i as usize].style().moves.glide == 0.0 {
                continue;
            }
            let at = self.slot[i as usize];
            let now_at = self.s.out[at as usize].at();
            let p = self.cur.parent[i as usize];
            let dp = if p == u32::MAX { Point::new(0.0, 0.0) } else { self.parent_shift(p) };
            let d = Point::new(was.x - now_at.x + dp.x, was.y - now_at.y + dp.y);
            if d.x.abs() > 0.5 || d.y.abs() > 0.5 {
                let t = self.now;
                let l = self.live_mut(at);
                let (x, y) = l.glide.unwrap_or((Track::rest(0.0), Track::rest(0.0)));
                let go = |k: &Track, by: f32| k.carried(k.value(t) + by, 0.0, t, GLIDE, 0.0, Curve::EASE_OUT);
                l.glide = Some((go(&x, d.x), go(&y, d.y)));
            }
        }
    }

    /// 父节点这次挪了多少
    fn parent_shift(&self, p: u32) -> Point<f32> {
        match self.moved.binary_search_by_key(&p, |m| m.0) {
            Ok(k) => {
                let was = self.moved[k].1;
                let now = self.s.out[self.slot[p as usize] as usize].at();
                Point::new(now.x - was.x, now.y - was.y)
            }
            Err(_) => Point::new(0.0, 0.0),
        }
    }

    /// 高度跟着内容伸缩的：量内容此刻的自然高度，要变就从此刻的高度过渡过去。由里到外
    fn settle_heights(&mut self) {
        // 先序表倒着走，最近的活动行若不在本子树中，更远的也不在。
        let mut nearest = usize::MAX;
        for k in (0..self.grows.len()).rev() {
            let i = self.grows[k] as usize;
            let at = self.slot[i] as usize;
            let r = self.cur.rows[i];
            let me = self.s.out[at];
            let l = &r.style().l;
            let mut bottom = me.y;
            let mut c = i + 1;
            while c < i + r.len as usize {
                let cs = &self.cur.rows[c].style().l;
                if cs.position != Position::Absolute {
                    let slot = self.slot[c] as usize;
                    // 弹簧伸缩的按没对齐到像素的算：对齐后的高度随摆在哪差一个像素，长高又收回来就不是原来的高度了
                    let b = if r.style().moves.spring > 0.0 { self.s.rel[slot] + me.at() } else { self.s.out[slot] };
                    bottom = bottom.max(b.y + b.height);
                }
                c += self.cur.rows[c].len as usize;
            }
            let content = (bottom - me.y + l.padding.bottom + l.border.bottom).max(0.0);
            let closed = r.is(flag::CLOSED);
            let natural = if closed { 0.0 } else { clamp_opt(content, res(l.min_size.height, None), res(l.max_size.height, None)) };
            let now = self.now;
            let px_dev = 1.0 / self.scale.max(0.01) + 1e-3;
            let was = self.s.live[at].as_ref().and_then(|l| l.grow);
            let inside = nearest < i + r.len as usize;
            let follow = was.is_some_and(|g| g.inner && g.done(now)) && !closed;
            let mut g = match was {
                _ if follow => Grow::rest(natural),
                None if r.style().moves.unfold && !self.first && !self.s.live[at].as_ref().is_some_and(|l| l.quiet) => {
                    let mut g = Grow::rest(0.0);
                    g.toward(natural, now, &r.style().moves);
                    g
                }
                None if !closed && r.style().moves.spring == 0.0 && (natural - me.height).abs() <= px_dev => Grow::rest(me.height),
                None => Grow::rest(natural),
                Some(mut g) => {
                    if (g.target() - natural).abs() > px_dev {
                        g.toward(natural, now, &r.style().moves);
                    }
                    g
                }
            };
            g.inner = inside;
            if !g.done(now) || inside {
                nearest = i;
            }
            let same = was.is_some_and(|w| w.same(&g));
            if !same {
                if g.done(now) {
                    self.due(at as u32);
                    self.s.live[at].get_or_insert_with(Box::default).grow = Some(g);
                } else {
                    self.live_mut(at as u32).grow = Some(g);
                }
            }
        }
    }

    /// 换字的记下排出来多大
    fn settle_swaps(&mut self) {
        for k in 0..self.special.len() {
            let i = self.special[k] as usize;
            if self.cur.rows[i].is(flag::SWAP) {
                let at = self.slot[i] as usize;
                let sz = self.s.out[at].size();
                self.s.live[at].get_or_insert_with(Box::default).swap.get_or_insert_with(Box::default).settled(sz);
            }
        }
    }

    fn stale_reads(&mut self) -> bool {
        let mut stale = false;
        for k in 0..self.cur.lists.len() {
            let l = self.cur.lists[k];
            let m = self.mem.lists.get_mut(&l.id).expect("写的时候建过");
            let mut i = l.first_row as usize;
            for n in l.from..l.to {
                let h = self.s.rel[self.slot[i] as usize].height;
                stale |= m.set(n as usize, h);
                i += self.cur.rows[i].len as usize;
            }
        }
        if !self.cur.reads.is_empty() && !self.id_row_valid {
            self.id_row.clear();
            for (i, r) in self.cur.rows.iter().enumerate() {
                self.id_row.entry(r.id).or_insert(i as u32);
            }
            self.id_row_valid = true;
        }
        for k in 0..self.cur.reads.len() {
            let (id, was) = self.cur.reads[k];
            let Some(&i) = self.id_row.get(&id) else { continue };
            let o = self.s.out[self.slot[i as usize] as usize].size();
            let now = [o.width, o.height];
            if (now[0] - was[0]).abs() > 0.5 || (now[1] - was[1]).abs() > 0.5 {
                self.mem.size.insert(id, now);
                stale = true;
            }
        }
        stale
    }
}
