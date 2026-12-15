//! 写、比：新的一帧写进表，跟上一帧逐行比，记下进场、退场与变了的行。

use bytemuck::Zeroable;
use crate::flat::*;
use crate::fx::GROW;
use crate::*;
use smallvec::SmallVec;

use crate::layout_types::*;
use crate::frame::*;
use crate::frame::Frame;
use crate::motion::*;
use crate::reflect::{Aim, HIT_BEYOND};
use crate::paints::self;
use crate::slots::Acc;
use crate::style::*;
use crate::FastMap;
use crate::text_fx::{text_fx, TextFx, FX_BURST};
use crate::ui::{Ui, ICON_HELD, SWAP_FX, SWAP_IN, SWAP_LOCK, SWAP_RELOAD, SWAP_SLOW};

use super::*;
use super::paint::solid_linked_bar;

impl<A: 'static> Engine<A> {
    /// 状态变了：整个重写一遍。instant 时改动直接到位，不打断别的正在动的
    pub fn write(&mut self, now: f64, instant: bool, view: impl FnOnce(&mut Ui<A>)) {
        self.now = now;
        self.spare_inks();
        std::mem::swap(&mut self.prev, &mut self.cur);
        self.cur.clear();
        self.mem.now = now;
        for e in self.mem.edits.values() {
            e.borrow_mut().seen = false;
        }
        {
            let mut ui = Ui { f: &mut self.cur, mem: &mut self.mem, stack: SmallVec::new(), scrolls: SmallVec::new() };
            view(&mut ui);
        }
        // 最近离场的列表保留滚动位置和测量。历史过多时只留下当前表需要的项。
        if self.mem.lists.len() > 64.max(self.cur.lists.len() * 2)
            || self.mem.size.len() > 2048.max(self.cur.reads.len() * 2)
            || self.mem.scroll.len() > 2048.max(self.scroll_rows.len() * 2)
            || self.mem.folding.len() > 2048
        {
            let mut active: FastMap<_, _> = self.cur.rows.iter().map(|r| (r.id, ())).collect();
            active.extend(self.cur.reads.iter().map(|&(id, _)| (id, ())));
            self.mem.size.retain(|id, _| active.contains_key(id));
            self.mem.scroll.retain(|id, _| active.contains_key(id));
            self.mem.folding.retain(|id, _| active.contains_key(id));
            active.clear();
            active.extend(self.cur.lists.iter().map(|l| (l.id, ())));
            self.mem.lists.retain(|id, _| active.contains_key(id));
        }
        self.mem.edits.retain(|_, e| e.borrow().seen);
        self.cur.acts.sort_by_key(|a| (a.row, a.on));
        crate::profile::wrote(&self.cur, &self.prev);
        self.cur.comes.sort_by_key(|c| c.row);
        self.cur.swings.sort_by_key(|s| s.row);
        // 保持原来的绘制顺序，另存按起点排序的区间最大终点。
        for s in &self.cur.sweeps {
            self.cur.swept.push((s.row, s.row + self.cur.rows[s.row as usize].len));
        }
        self.cur.swept.sort_unstable();
        let mut end = 0;
        for (_, hi) in &mut self.cur.swept {
            end = end.max(*hi);
            *hi = end;
        }
        self.cur.pose_groups.sort_unstable();
        self.cur.pose_groups.dedup();
        // 绑定关系独立于 Row 内容，绑定或解绑时即使整表相同也要更新分组。
        self.regroup |= self.cur.pose_groups != self.prev.pose_groups;
        self.te.end();
        self.run = (i64::MIN, 0);
        let reused = self.reuse_rows();
        if !reused {
            self.reindex();
        }
        for &i in &self.bar_rows {
            let at = self.slot[i as usize] as usize;
            let (_, paints) = self.s.own[at];
            if paints != 0 && paints as usize != 2 + self.shadow_count(&self.cur.rows[i as usize]) {
                self.s.stale[at] = true;
                self.any_p = true;
            }
        }
        self.swung(reused);
        for k in 0..self.turned.len() {
            let (at, from) = self.turned[k];
            let i = self.row_of[at as usize];
            if i == u32::MAX {
                continue;
            }
            let Moves { look: mut secs, look_curve: mut curve, sweep, .. } = self.cur.rows[i as usize].style().moves;
            if !instant && secs > 0.0 {
                let r = &self.cur.rows[i as usize];
                let to = paints::look(&self.mem.palette, &r.style().paint, ink_of(r));
                // 墨染按长度定时长；两头缓、中间匀，糊得最厉害的时候正在半路
                if sweep && to.ink != from.ink && let Some(t) = r.ty() {
                    let sz = self.s.out[at as usize].size();
                    let rows = (sz.height / t.line_height()).round().max(1.0);
                    secs = (SWEEP_BASE + rows * sz.width / SWEEP_SPEED).min(SWEEP_MAX);
                    curve = Curve::EASE_IN_OUT;
                }
                let old = self.s.live[at as usize].as_ref().and_then(|l| l.turn);
                self.live_mut(at).turn = Turn::toward(old.as_ref(), from, to, now, secs, curve);
            }
            self.write_own(i as usize);
        }
        self.turned.clear();
        self.follow_rows(now, instant);
        (self.bars_due, self.laid) = (true, true);
        if self.mouse.is_some() || !self.hovered.is_empty() {
            self.hover_due = true;
        }
    }

    /// 行完全相同或只有少数位移、透明度改变时，保留槽号和按行分类的索引。
    /// 闭包、事件、文字表仍是本帧的。确认整表符合条件后才能产生动画等副作用。
    fn reuse_rows(&mut self) -> bool {
        let (a, b) = (&self.cur, &self.prev);
        if a.rows.is_empty() || a.rows.len() != b.rows.len()
            || !a.entries.iter().map(|e| e.0).eq(b.entries.iter().map(|e| e.0)) {
            return false;
        }
        // 把相同前缀留在 run，末行文字或样式变化时 diff 不再比较一遍。
        let mut i = self.same_until(0, 0);
        let prefix = self.run;
        let mut edits = SmallVec::<[usize; 16]>::new();
        while i < self.cur.rows.len() {
            let (x, y) = (&self.cur.rows[i], &self.prev.rows[i]);
            // num[3] 参与模糊等分类。密集变化交还常规差分，限制试探成本。
            let same_base = x.id == y.id
                && x.text == y.text
                && x.tstyle == y.tstyle
                && x.len == y.len
                && x.flags == y.flags
                && x.extra == y.extra
                && (x.style == y.style || *x.style() == *y.style());
            if edits.len() == edits.inline_size() || x.num[3].to_bits() != y.num[3].to_bits() || !same_base {
                self.run = prefix;
                return false;
            }
            edits.push(i);
            i = self.same_until(i + 1, i + 1);
        }
        for i in edits {
            let (x, y) = (self.cur.rows[i], self.prev.rows[i]);
            if !Self::row_same(&x, &y) {
                self.changed(i, &x, &y, self.slot[i]);
            }
        }
        true
    }

    fn reindex(&mut self) {
        std::mem::swap(&mut self.prev_slot, &mut self.slot);
        self.linked_shadows = 0;
        self.icons.clear();
        self.special.clear();
        self.grows.clear();
        self.bar_rows.clear();
        self.tints.clear();
        self.scroll_rows.clear();
        self.pulse_rows.clear();
        self.hit_rows.clear();
        self.proses.clear();
        (self.blurs, self.hazes) = (false, false);
        for (i, r) in self.cur.rows.iter().enumerate() {
            if r.is(flag::PULSE) {
                self.pulse_rows.push(i as u32);
            }
            if r.is(flag::HIT) {
                self.hit_rows.push(i as u32);
            }
            if r.is(flag::TINT) {
                self.tints.push(i as u32);
            }
            if r.prose() {
                self.proses.push(i as u32);
            } else if r.flags & (flag::ICON | flag::DRAW | flag::EMBEDDED | flag::SWAP | flag::BAR) != 0 {
                if r.is(flag::ICON) {
                    self.icons.push(i as u32);
                }
                if r.flags & (flag::DRAW | flag::EMBEDDED | flag::SWAP) != 0 {
                    self.special.push(i as u32);
                }
                if r.is(flag::BAR) {
                    self.bar_rows.push(i as u32);
                    if solid_linked_bar(r) {
                        self.linked_shadows = self.linked_shadows.max(r.style().paint.shadows.len());
                    }
                }
            }
            let st = r.style();
            if st.moves.grow > 0.0 {
                self.grows.push(i as u32);
            }
            self.blurs |= st.moves.blur > 0.0;
            self.hazes |= st.moves.hazy && r.num[3] > 0.0;
            if st.scroll {
                self.scroll_rows.push(i as u32);
            }
        }
        self.panels.clear();
        self.owner.clear();
        if !self.bar_rows.is_empty() {
            self.panels.resize(self.cur.rows.len(), false);
            for &i in &self.bar_rows {
                if let Some(v) = self.panels.get_mut(self.cur.parent[i as usize] as usize) {
                    *v = true;
                }
            }
            for &p in &self.cur.parent {
                let owner = if p == u32::MAX || self.panels[p as usize] { p } else { self.owner[p as usize] };
                self.owner.push(owner);
            }
        }
        if !self.fitted.is_empty() || !self.waves.is_empty() {
            let mut active = FastMap::default();
            for f in &self.cur.fits {
                active.insert(self.cur.rows[f.row as usize].id, ());
            }
            self.fitted.retain(|id, _| active.contains_key(id));
            active.clear();
            for &(row, ..) in &self.cur.entries {
                active.insert(self.cur.rows[row as usize].id, ());
            }
            self.waves.retain(|id, _| active.contains_key(id));
        }
        self.find_items();
        self.diff();
        self.ghost_index.clear();
        self.row_of.clear();
        self.row_of.resize(self.s.len(), u32::MAX);
        for (i, &at) in self.slot.iter().enumerate() {
            self.row_of[at as usize] = i as u32;
        }
        self.id_row_valid = false;
        self.pulse_visible = !self.pulse_rows.is_empty();
        self.labels.clear();
        self.worded_rows.clear();
        for (i, r) in self.cur.rows.iter().enumerate() {
            if r.worded() && !r.is(flag::DRAW) {
                self.labels.push(i as u32);
            }
            if r.worded() && r.flags & (flag::SWAP | flag::DRAW) == 0 {
                self.worded_rows.push(i as u32);
            }
        }
    }

    /// 写完：按曲线走的各块按此刻重摆；哪些行按曲线走换了，就重新分组（按曲线走的自己占一组）
    fn swung(&mut self, reused: bool) {
        let slots = |f: &Frame<A>, slot: &[u32]| f.swings.iter().map(|s| slot.get(s.row as usize).copied().unwrap_or(u32::MAX)).collect::<SmallVec<[u32; 8]>>();
        let now = slots(&self.cur, &self.slot);
        self.regroup |= now != slots(&self.prev, if reused { &self.slot } else { &self.prev_slot });
        for at in now {
            self.due(at);
        }
    }

    /// 哪些行是会入场的条目：从写了 entrance 的滚动区域往里找，更里面的滚动区域不算
    fn find_items(&mut self) {
        self.reveal_rows.clear();
        self.reveal_end.clear();
        let was = std::mem::take(&mut self.items);
        self.items.resize(self.cur.rows.len(), false);
        for k in 0..self.cur.entries.len() {
            let scroll = self.cur.entries[k].0;
            let end = scroll + self.cur.rows[scroll as usize].len;
            let mut i = scroll + 1;
            while i < end {
                let r = &self.cur.rows[i as usize];
                let st = r.style();
                if st.scroll {
                    i += r.len;
                    continue;
                }
                let p = self.cur.parent[i as usize];
                let kid = p > scroll && self.cur.rows[p as usize].style().moves.reveal_kids && st.l.position != Position::Absolute;
                if kid || st.moves.reveal {
                    self.reveal_rows.push((i, scroll));
                    self.items[i as usize] = true;
                }
                i += 1;
            }
            self.reveal_end.push(self.reveal_rows.len());
        }
        self.regroup |= self.items != was;
    }

    /// 每次写完：流光、转的图标、位移跟上这一行写的
    fn follow_rows(&mut self, now: f64, instant: bool) {
        for k in 0..self.special.len() {
            let i = self.special[k] as usize;
            let r = self.cur.rows[i];
            if !r.is(flag::SWAP) {
                continue;
            }
            let at = self.slot[i];
            let on = r.is(flag::SHIMMER);
            if on || self.s.live[at as usize].as_ref().is_some_and(|l| l.shimmer.is_some()) {
                let l = self.live_mut(at);
                l.shimmer.get_or_insert_with(|| Shimmer::new(now)).turn(on, now);
            }
        }
        for k in 0..self.icons.len() {
            let i = self.icons[k] as usize;
            let r = self.cur.rows[i];
            if r.is(flag::SPIN) {
                let busy = r.extra >> 32 & 1 != 0;
                let at = self.slot[i];
                if busy || self.s.live[at as usize].as_ref().is_some_and(|l| l.spin.is_some()) {
                    self.live_mut(at).spin.get_or_insert_with(Spin::default).set(busy, now);
                }
            }
        }
        let _ = instant;
    }

    /// 这一帧重算这个节点
    pub(super) fn due(&mut self, at: u32) {
        if !std::mem::replace(&mut self.s.due[at as usize], true) {
            self.dues.push(at);
        }
    }

    /// 高度会伸缩的一行，里面排得不一样了：裁多少、淡多少跟着内容的高度
    pub(super) fn due_fold(&mut self, row: u32) {
        if row != u32::MAX && self.cur.rows[row as usize].style().moves.grow > 0.0 {
            self.due(self.slot[row as usize]);
        }
    }

    pub(super) fn queue_live(&mut self, at: u32) {
        if !std::mem::replace(&mut self.s.queued[at as usize], true) {
            self.live.push(at);
        }
    }

    pub(super) fn live_mut(&mut self, at: u32) -> &mut Live {
        self.due(at);
        self.queue_live(at);
        self.s.live[at as usize].get_or_insert_with(Box::default)
    }

    #[inline]
    fn row_same(x: &Row, y: &Row) -> bool {
        if bytemuck::cast_ref::<Row, [u64; 8]>(x) == bytemuck::cast_ref::<Row, [u64; 8]>(y) {
            return true;
        }
        x.id == y.id
            && x.text == y.text
            && x.tstyle == y.tstyle
            && x.num.map(f32::to_bits) == y.num.map(f32::to_bits)
            && x.len == y.len
            && x.flags == y.flags
            && x.extra == y.extra
            && x.style != y.style
            && *x.style() == *y.style()
    }

    /// cur[c..] 与 prev[p..] 从 c 起连续相同到哪（不含）。按 c - p 记住上次比到的地方，一遍下来总共只比一轮
    #[inline]
    fn same_until(&mut self, c: usize, p: usize) -> usize {
        let delta = c as i64 - p as i64;
        if self.run.0 == delta && c <= self.run.1 {
            return self.run.1;
        }
        let (a, b) = (&self.cur.rows[c..], &self.prev.rows[p..]);
        let n = a.len().min(b.len());
        let k = a[..n].iter().zip(&b[..n]).position(|(x, y)| !Self::row_same(x, y)).unwrap_or(n);
        self.run = (delta, c + k);
        c + k
    }

    fn diff(&mut self) {
        let n = self.cur.rows.len();
        self.slot.clear();
        self.slot.resize(n, u32::MAX);
        self.ldirty.clear();
        self.ldirty.resize(n, LayoutDirty::Clean);
        let pn = self.prev.rows.len();
        if n == 0 {
            if pn > 0 {
                self.exit(0);
            }
            return;
        }
        if pn > 0 && self.prev.rows[0].id == self.cur.rows[0].id {
            self.pair(0, 0);
        } else {
            self.enter(0);
            if pn > 0 {
                self.exit(0);
            }
        }
        if self.any_l {
            for i in (0..n).rev() {
                let dirty = self.ldirty[i];
                if dirty != LayoutDirty::Clean {
                    let l = &self.cur.rows[i].style().l;
                    self.column_wrap |= l.display == Display::Flex && l.wrap != FlexWrap::NoWrap && !matches!(l.direction, FlexDirection::Row | FlexDirection::RowReverse);
                    let p = self.cur.parent[i];
                    if p != u32::MAX {
                        self.ldirty[p as usize] = self.ldirty[p as usize].max(dirty);
                    }
                    let at = self.slot[i] as usize;
                    if dirty == LayoutDirty::Recompile {
                        self.s.plan[at] = crate::solve::Plan::compile(&self.cur.rows, &self.slot, &self.s.plan, i);
                    }
                    self.s.forget_layout(at);
                }
            }
        }
    }

    fn pair(&mut self, c: usize, p: usize) {
        let len = self.cur.rows[c].len as usize;
        if self.same_until(c, p) >= c + len {
            self.slot[c..c + len].copy_from_slice(&self.prev_slot[p..p + len]);
            return;
        }
        let at = self.prev_slot[p];
        self.slot[c] = at;
        let (a, b) = (self.cur.rows[c], self.prev.rows[p]);
        if a != b {
            self.changed(c, &a, &b, at);
        }
        if len == 1 && b.len == 1 {
            return;
        }
        self.kids(c, p);
    }

    /// 同一个节点，这一行变了
    fn changed(&mut self, c: usize, a: &Row, b: &Row, at: u32) {
        let (sa, sb) = (a.style(), b.style());
        let same_style = a.style == b.style || sa == sb;
        let same_type = a.tstyle == b.tstyle || a.ty() == b.ty();
        let (ka, kb) = (a.ty().map(|t| t.shape()), b.ty().map(|t| t.shape()));
        self.due(at);
        // 从不动变成会带着里面的动，或反过来
        let style_regroup = !same_style && (a.len > 1 || b.len > 1 || sa.clip != sb.clip);
        self.regroup |= style_regroup || a.flags != b.flags || (sa.clip && a.extra != b.extra) || (a.len > 1 && b.len > 1
            && (0..3).any(|k| (a.num[k] == 0.0) != (b.num[k] == 0.0)));
        let text = a.text != b.text || ka != kb;
        let recompile = (!same_style && sa.l != sb.l) || (a.text == 0) != (b.text == 0);
        if text || recompile || a.is(flag::CLOSED) != b.is(flag::CLOSED) {
            self.ldirty[c] = if recompile { LayoutDirty::Recompile } else { LayoutDirty::Measure };
            self.any_l = true;
            self.due_fold(self.cur.parent[c]);
        }
        let slot = at as usize;
        // 这一帧旧字换下、新字进来了：新字一进来就是新颜色，不再另外从旧颜色过渡
        let mut swapped = false;
        if text {
            self.s.stale[slot] = true;
            self.any_p = true;
            // 换字都按全局的文字效果（应用写的 Ui::swap、换选中的 swap_recolor 也一样）：关着时直接换；
            // 引擎替应用加的换字换得太勤（拖滑块时的数值、计时）也不动，接着上一次的走完
            // 锁死的（按钮上的字）不管全局怎么设都是旧字飘走、新字升起
            let fx = if b.extra & SWAP_LOCK != 0 { TextFx { swap: true, wave: false, ..text_fx() } } else { text_fx() };
            let burst = |l: Option<&Box<Live>>| l.and_then(|l| l.swap.as_ref()).and_then(|s| s.changed).is_some_and(|t| self.now - t < FX_BURST);
            let still = !fx.on() || (b.extra & SWAP_FX != 0 && burst(self.s.live[slot].as_ref()));
            if a.is(flag::SWAP) && a.text != b.text && !still {
                // 换下来的字：整形好的还留在槽里
                let old = self.s.shaped[slot].take();
                if let (Some((_, sh)), Some(t)) = (old, b.ty()) {
                    let ink = paints::color(&self.mem.palette, ink_of(b));
                    let now = self.now;
                    let sw = self.live_mut(at).swap.get_or_insert_with(Box::default);
                    sw.change(sh, t, ink, now, a.extra & SWAP_SLOW != 0);
                    // 开着加载波：新字按加载波进来；没开换字时旧字直接没了，不飘走
                    if fx.wave {
                        sw.wave = Some(fx.params);
                    }
                    if !fx.swap {
                        sw.old.clear();
                    }
                    swapped = true;
                }
            } else if still && a.text != b.text {
                if let Some(sw) = self.s.live[slot].as_mut().and_then(|l| l.swap.as_mut()) {
                    sw.changed = Some(self.now);
                }
            }
            // 换了字样又换了颜色的，外观也变了
        }
        if (!same_type && ka == kb) || text {
            self.s.shaped[slot] = None;
        }
        let look = (!same_style && sa.paint != sb.paint) || !same_type || a.ink() != b.ink();
        if look || (!same_style && sa.moves != sb.moves) {
            if !swapped && self.s.own[slot].1 > 0 && owns(sa) && same_shape(&sa.paint, &sb.paint) {
                // 不含悬停、按下：那两层画的时候另外叠在 Turn 上面，算进 from 会叠两遍，换外观那一帧跳一下
                let from = self.base_look(b, at);
                self.turned.push((at, from));
            } else {
                self.s.stale[slot] = true;
                self.any_p = true;
            }
        }
        if a.flags & (flag::ICON | flag::DRAW) != b.flags & (flag::ICON | flag::DRAW) || (a.is(flag::ICON) && a.extra as u32 != b.extra as u32) {
            self.s.stale[slot] = true;
            self.any_p = true;
        }
        // 换了颜色
        if a.prose() && a.extra as u32 != b.extra as u32 {
            self.s.stale[slot] = true;
            self.any_p = true;
        }
        if a.is(flag::SPIN) && a.extra >> 33 != b.extra >> 33 {
            let now = self.now;
            self.live_mut(at).spin.get_or_insert_with(Spin::default).kick(now);
        }
        if a.is(flag::ICON) && a.num[3] != b.num[3] {
            self.s.stale[slot] = true;
            self.any_p = true;
            if !self.first && a.extra & ICON_HELD == 0 {
                let (now, to) = (self.now, a.num[3]);
                let l = self.live_mut(at);
                let mut t = l.tilt.unwrap_or(Track::rest(b.num[3]));
                t.redirect(to, now, GROW, 0.0, Curve::EASE_OUT);
                l.tilt = Some(t);
            }
        }
        // 位移、不透明度
        if a.num[..3] != b.num[..3] && sa.moves.shift > 0.0 && !self.first {
            let (now, m) = (self.now, sa.moves);
            let delay = if m.arrive || a.is(flag::CELL) { 0.0 } else { a.num[3] };
            let l = self.live_mut(at);
            let mut go = l.shift.unwrap_or([b.num[0], b.num[1], b.num[2]].map(Track::rest));
            // 撞向终点的（Moves::hits）：从此刻的位置、速度起，照原来的时长曲线走，只是范围变大、撞上那头折回（见 reflect::Reflect）。
            // 时长照原来的按路程占全程多少缩放（和原来一样快）；折回之后走回那头的照折回去的时长
            if m.hits && a.num[0] != b.num[0] {
                let from = match l.hit.filter(|h| !h.done(now)) {
                    Some(h) => h.at(now),
                    None => (go[0].value(now), go[0].velocity(now), go[0].acceleration(now)),
                };
                let (span, dur, curve) = ((a.num[0] - b.num[0]).abs(), m.shift, m.shift_curve);
                let make = |g: Aim| {
                    let part = ((g.to - g.from.0).abs() / span).min(1.0 + HIT_BEYOND);
                    let dur = if g.back > 0.0 { g.back * g.stretch } else { dur * part };
                    Track::launch_with(g.from.0, g.from.1, g.from.2, g.to, g.at, dur, if g.first { delay } else { 0.0 }, curve)
                };
                l.hit = Some(ShiftHit::new(from, a.num[0], now, crate::spring::rebound_ratio(), f32::INFINITY, 0.2, make));
            } else if a.num[0] != b.num[0] {
                l.hit = None;
            }
            let hit = l.hit.is_some();
            for (k, t) in go.iter_mut().enumerate() {
                if k == 0 && hit {
                    *t = Track::rest(a.num[0]);
                    continue;
                }
                // 途中折返的，时长按剩下的路程占全程多少缩短
                let (to, was) = (a.num[k], b.num[k]);
                let part = ((to - t.value(now)).abs() / (to - was).abs().max(1e-3)).min(1.0);
                t.redirect(to, now, m.shift * part, delay, m.shift_curve);
            }
            l.shift = Some(go);
        } else if a.num[..3] != b.num[..3]
            && let Some(l) = self.s.live[slot].as_mut()
        {
            l.shift = None;
        }
    }

    fn kids(&mut self, cp: usize, pp: usize) {
        let (mut c, ce) = (cp + 1, cp + self.cur.rows[cp].len as usize);
        let (mut p, pe) = (pp + 1, pp + self.prev.rows[pp].len as usize);
        // 先按先后对齐
        while c < ce && p < pe && self.cur.rows[c].id == self.prev.rows[p].id {
            self.pair(c, p);
            c += self.cur.rows[c].len as usize;
            p += self.prev.rows[p].len as usize;
        }
        if c >= ce && p >= pe {
            return;
        }
        // 对不上了：剩下的按 id 找（重了 id 的按先后配）
        self.ldirty[cp] = LayoutDirty::Recompile;
        self.any_l = true;
        (self.relist, self.regroup) = (true, true);
        self.due_fold(cp as u32);
        let mut left: FastMap<u64, SmallVec<[u32; 1]>> = FastMap::default();
        let mut duplicates = false;
        let mut k = p;
        while k < pe {
            let queue = left.entry(self.prev.rows[k].id).or_default();
            duplicates |= !queue.is_empty();
            queue.push(k as u32);
            k += self.prev.rows[k].len as usize;
        }
        // 反转一次，从尾部按旧顺序取，避免重复键每次移除队首都搬动整段。
        if duplicates {
            for queue in left.values_mut() {
                queue.reverse();
            }
        }
        while c < ce {
            let id = self.cur.rows[c].id;
            let found = left.get_mut(&id).and_then(SmallVec::pop);
            match found {
                Some(p) => self.pair(c, p as usize),
                None => self.enter(c),
            }
            c += self.cur.rows[c].len as usize;
        }
        let mut k = p;
        while k < pe {
            let len = self.prev.rows[k].len as usize;
            // 同键未匹配的行必为后缀，从第一条剩余行开始都退场。
            if left.get(&self.prev.rows[k].id).and_then(|v| v.last()).is_some_and(|&first| first <= k as u32) {
                self.exit(k);
            }
            k += len;
        }
    }

    fn enter(&mut self, c: usize) {
        let len = self.cur.rows[c].len as usize;
        (self.relist, self.regroup) = (true, true);
        (self.any_l, self.any_p) = (true, true);
        // 正在退场的回来了：接着它的槽，从此刻的位置继续
        let id = self.cur.rows[c].id;
        // 单次差分内按需建索引。重复键仍取最前面的，交换删除后同步尾项的位置。
        let found = if self.ghost_index.is_empty() && self.ghosts.len() < 32 {
            self.ghosts.iter().position(|g| g.rows[0].id == id)
        } else {
            if self.ghost_index.is_empty() {
                self.ghost_index.extend(self.ghosts.iter().enumerate().map(|(i, g)| (g.rows[0].id, i)));
            }
            self.ghost_index.range((id, 0)..=(id, usize::MAX)).next().map(|&(_, i)| i)
        };
        let mut back = found.map(|i| {
            let g = self.ghosts.swap_remove(i);
            if self.ghost_index.remove(&(id, i)) && i < self.ghosts.len() {
                let moved = self.ghosts[i].rows[0].id;
                self.ghost_index.remove(&(moved, self.ghosts.len()));
                self.ghost_index.insert((moved, i));
            }
            g
        });
        let mut map: FastMap<u64, usize> = back
            .as_ref()
            .map(|g| g.rows.iter().enumerate().map(|(idx, r)| (r.id, idx)).collect())
            .unwrap_or_default();
        let quiet = self.cur.rows[c].style().moves.quiet;
        for i in c..c + len {
            let r = self.cur.rows[i];
            let at = match back.as_mut().and_then(|g| map.remove(&r.id).map(|idx| (g, idx))) {
                Some((g, idx)) => {
                    let at = g.slots[idx];
                    g.slots[idx] = u32::MAX;
                    self.s.forget_layout(at as usize);
                    self.s.stale[at as usize] = true;
                    if let Some(l) = self.s.live[at as usize].as_mut() {
                        l.born = None;
                    }
                    at
                }
                None => {
                    let at = self.s.alloc(r.id);
                    let m = r.style().moves;
                    if m.unfold && quiet {
                        self.s.live[at as usize].get_or_insert_with(Box::default).quiet = true;
                    }
                    if m.enter > 0.0 && !self.first && !quiet {
                        let now = self.now;
                        self.live_mut(at).born = Some((now, r.num[3]));
                    }
                    if r.is(flag::SWAP) && r.extra & (SWAP_IN | SWAP_RELOAD) != 0 && !self.first && !quiet {
                        // 新出现的字（展开、换页、新加的一行、头一次出现也升起的换字）按全局的文字效果进来，关着时直接出现
                        let (now, fx) = (self.now, text_fx());
                        if fx.on() {
                            self.live_mut(at).swap.get_or_insert_with(Box::default).reload(now, fx.wave.then_some(fx.params));
                        }
                    }
                    if m.arrive && m.shift > 0.0 && !self.first {
                        let mut x = Track::rest(0.0);
                        x.jump(r.num[0] + r.num[3], r.num[0], self.now, m.shift, 0.0, m.shift_curve);
                        self.live_mut(at).shift = Some([x, Track::rest(r.num[1]), Track::rest(r.num[2])]);
                    }
                    if m.shift > 0.0
                        && !self.first
                        && let Ok(k) = self.cur.comes.binary_search_by_key(&(i as u32), |c| c.row)
                    {
                        let c = self.cur.comes[k];
                        let now = self.now;
                        self.live_mut(at).shift = Some(std::array::from_fn(|n| {
                            let mut t = Track::rest(c.from[n]);
                            t.jump(c.from[n], r.num[n], now, m.shift, c.delay, m.shift_curve);
                            t
                        }));
                    }
                    at
                }
            };
            self.slot[i] = at;
            self.ldirty[i] = LayoutDirty::Recompile;
            self.due(at);
        }
        if let Some(g) = back {
            self.spare.extend((g.clip != 0).then_some(g.clip));
            for s in g.slots {
                if s != u32::MAX {
                    self.release(s);
                }
            }
        }
    }

    fn exit(&mut self, p: usize) {
        let len = self.prev.rows[p].len as usize;
        (self.relist, self.regroup) = (true, true);
        (self.any_l, self.any_p) = (true, true);
        let secs = self.prev.rows[p].style().moves.exit;
        if secs > 0.0 && !self.first {
            let slots = self.prev_slot[p..p + len].to_vec();
            let layer = self.layer.clone();
            let mut layer = layer.borrow_mut();
            let mut insts = Vec::new();
            for &at in &slots {
                let (a, n) = self.s.span[at as usize];
                insts.extend_from_slice(layer.insts.get(a as usize..(a + n) as usize).unwrap_or(&[]));
            }
            // 停在此刻的位置上：外面的组、裁切区之后可能没有了，都算进自己这里
            let outer = layer.nodes.get(slots[0] as usize).map_or(0, |n| n.clip as u32);
            let own = self.s.recs[slots[0] as usize].cut;
            let clip = if outer == 0 || outer == own { 0 } else { self.record(&mut layer) };
            if clip != 0 {
                let c = layer.resolved_clip(outer as usize);
                layer.set_clip(clip, c);
            }
            let mut from = Vec::with_capacity(len);
            for &at in &slots {
                let Some(n) = layer.nodes.get(at as usize).copied() else {
                    from.push(1.0);
                    continue;
                };
                let opacity = layer.opacity(&n);
                from.push(opacity);
                let inner = if clip != 0 && n.clip as u32 == outer { clip as f32 } else { n.clip };
                let still = FlatNode { shift: layer.shift(&n), opacity, clip: inner, group: 0.0, ..n };
                layer.set_node(at, still, self.s.span[at as usize]);
            }
            drop(layer);
            if !self.ghost_index.is_empty() {
                self.ghost_index.insert((self.prev.rows[p].id, self.ghosts.len()));
            }
            self.ghosts.push(Ghost { rows: self.prev.rows[p..p + len].to_vec(), slots, from, start: self.now, secs, insts, clip });
            return;
        }
        for k in p..p + len {
            self.release(self.prev_slot[k]);
        }
    }

    /// 裁切表里的一条
    pub(super) fn record(&mut self, layer: &mut FlatLayer) -> u32 {
        self.spare.pop().unwrap_or_else(|| {
            layer.clips.push(FlatClip::zeroed());
            self.poses.push(Acc::STILL);
            self.stir.push(false);
            layer.clips.len() as u32 - 1
        })
    }

    pub(super) fn release(&mut self, at: u32) {
        let i = at as usize;
        self.paints.release(std::mem::take(&mut self.s.own[i]));
        self.s.live[i] = None;
        self.s.shaped[i] = None;
        self.s.run[i] = None;
        self.s.prose[i] = None;
        if let Some(b) = self.bars.remove(&at).filter(|b| b.cut != 0) {
            self.spare.push(b.cut);
        }
        let r = std::mem::take(&mut self.s.recs[i]);
        self.spare.extend([r.group, r.inner, r.cut, r.tint].into_iter().filter(|r| *r != 0));
        self.s.free.push(at);
    }
}

// 仅用于固定拓扑、无动画的普通叶子实验。槽号只在两次结构更新之间有效。
#[cfg(test)]
impl Engine<()> {
    pub(crate) fn probe_shift_leaf(&mut self, at: u32, dx: f32) {
        let i = self.row_of[at as usize] as usize;
        let row = &mut self.cur.rows[i];
        assert_eq!(row.len, 1);
        assert_eq!(row.style().moves.shift, 0.0);
        row.num[0] = dx;
        self.due(at);
    }
}
