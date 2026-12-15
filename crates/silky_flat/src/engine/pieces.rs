//! 画的时候的各段：裁切、嵌入、字的形状与位置；画字要的 Words 与几个小工具函数。

use std::rc::Rc;

use crate::ease::secs;
use crate::flat::*;
use crate::*;
use smallvec::SmallVec;

use crate::frame::*;
use crate::frame::Frame;
use crate::motion::*;
use crate::style::*;
use crate::text::{Shaped, TextEngine};
use crate::mix;
use crate::ui::STRIP_SOFT_ENTRY;

use super::*;

impl<A: 'static> Engine<A> {
    /// 一点都看不见的：裁没了的滚动区域、滚出去的条目，从上到下
    fn unseen(&self) -> SmallVec<[Unseen; 16]> {
        let l = self.layer.borrow();
        let s = self.scale;
        let mut out: SmallVec<[Unseen; 16]> = SmallVec::new();
        let mut rows: SmallVec<[(u32, bool); 64]> = self.scroll_rows.iter().map(|&i| (i, false)).chain(self.reveal_rows.iter().map(|r| (r.0, true))).collect();
        rows.sort_unstable();
        for (i, item) in rows {
            if out.last().is_some_and(|o| i < o.rows[1]) {
                continue;
            }
            let i = i as usize;
            let at = self.slot[i] as usize;
            let clip = self.s.tied[at][1] as usize;
            if clip == 0 {
                continue;
            }
            let c = l.resolved_clip(clip).rect;
            let gone = c[2] <= c[0] || c[3] <= c[1] || item && {
                let [x, y, w, h] = self.placed(i, &l);
                let m = SPILL * s;
                x + w + m <= c[0] || x - m >= c[2] || y + h + m <= c[1] || y - m >= c[3]
            };
            if gone {
                out.push(Unseen { rows: [i as u32, i as u32 + self.cur.rows[i].len], insts: self.inner_span(i, false) });
            }
        }
        out
    }

    pub(crate) fn pieces(&self) -> SmallVec<[Piece; 8]> {
        let total = self.layer.borrow().insts.len() as u32;
        let unseen = self.unseen();
        let hidden = |i: u32| unseen.get(unseen.partition_point(|u| u.rows[1] <= i)).is_some_and(|u| i >= u.rows[0]);
        let mut cuts: SmallVec<[u32; 64]> = self.special.iter().copied().filter(|&i| self.cuts(i as usize)).chain(self.blurred.iter().copied()).chain(self.proses.iter().copied().filter(|&i| self.wording(i as usize))).collect();
        // 内嵌的平表看不见也照画：焦点、按键还要找得到它
        cuts.retain(|i| self.cur.rows[*i as usize].is(flag::EMBEDDED) || !hidden(*i));
        cuts.sort_unstable();
        let mut out = SmallVec::new();
        // 一段图元，去掉看不见的
        let insts = |out: &mut SmallVec<[Piece; 8]>, mut a: u32, b: u32| {
            let first = unseen.partition_point(|u| u.insts.1 <= a);
            for &Unseen { insts: (x, y), .. } in &unseen[first..] {
                if x >= b { break; }
                if y <= a || x == y {
                    continue;
                }
                if x > a {
                    out.push(Piece::Insts(a..x));
                }
                a = y;
            }
            if b > a {
                out.push(Piece::Insts(a..b));
            }
        };
        let mut at = 0u32;
        for i in cuts {
            let (a, n) = self.s.span[self.slot[i as usize] as usize];
            let r = &self.cur.rows[i as usize];
            let (keep, piece) = if r.prose() {
                (0, Piece::Prose(i))
            } else if r.is(flag::DRAW) {
                (n, Piece::Draw(i))
            } else if r.is(flag::EMBEDDED) {
                (n, Piece::Embedded(i))
            } else if r.is(flag::SWAP) {
                (0, Piece::Swap(i))
            } else {
                (0, Piece::Blurred(i))
            };
            if a + keep > at {
                insts(&mut out, at, a + keep);
            }
            out.push(piece);
            at = at.max(a + n);
        }
        if total > at {
            insts(&mut out, at, total);
        }
        out
    }

    /// 内嵌着另一张平表的行
    pub(crate) fn embedded(&self) -> impl Iterator<Item = u32> + '_ {
        self.special.iter().copied().filter(|&i| self.cur.rows[i as usize].is(flag::EMBEDDED))
    }

    fn cuts(&self, i: usize) -> bool {
        let r = &self.cur.rows[i];
        if !r.is(flag::SWAP) {
            return true;
        }
        self.total(i).blur > 0.05 || self.s.live[self.slot[i] as usize].as_ref().and_then(|l| l.swap.as_ref()).is_some_and(|s| s.since.is_some() || !s.old.is_empty())
    }

    /// 一行此刻画在哪（逻辑像素）、多透明、裁在哪、多糊
    pub(crate) fn now_at(&self, i: usize) -> (Rect<Px>, f32, Option<Cut>, f32) {
        let l = self.layer.borrow();
        let n = &l.nodes[self.slot[i] as usize];
        let s = self.scale;
        // 停稳的亮条就是那个按钮的框
        let r = &self.cur.rows[i];
        let on = if r.is(flag::BAR) {
            let revealing = r.extra & STRIP_SOFT_ENTRY != 0 && self.bars.get(&self.slot[i]).is_some_and(|b| b.presence(self.now, true) < 1.0);
            self.resting_on(i).filter(|_| !revealing)
        } else {
            Some(i)
        };
        let b = match on {
            // 从逻辑像素算起，不经设备像素换算来回：自定义绘制拿到的框不带换算的零头
            Some(k) => {
                let at = self.slot[k] as usize;
                let (o, m, d) = (self.s.out[at], self.s.moved[at], self.total(k).d);
                let x = |o: f32, m: f64, d: f32| Px((f64::from(o) + m + f64::from(d)) as f32);
                Rect::new(Point::new(x(o.x, m.x, d[0]), x(o.y, m.y, d[1])), Size::new(Px(o.width), Px(o.height)))
            }
            None => {
                let d = l.shift(n);
                Rect::new(Point::new(Px((n.rect[0] + d[0]) / s), Px((n.rect[1] + d[1]) / s)), Size::new(Px(n.rect[2] / s), Px(n.rect[3] / s)))
            }
        };
        // 只是占着、此刻什么都没裁的不算
        let clip = (n.clip > 0.0).then(|| l.resolved_clip(n.clip as usize)).filter(|FlatClip { rect: c, .. }| c[0] > -FAR || c[2] < FAR || c[1] > -FAR || c[3] < FAR).map(|FlatClip { rect: c, edge }| Cut {
            bounds: Rect::spanning(Point::new(Px(c[0] / s), Px(c[1] / s)), Point::new(Px(c[2] / s), Px(c[3] / s))),
            edge: edge.map(|v| Px(v / s)),
        });
        (b, l.opacity(n), clip, self.total(i).blur)
    }

    /// 一行用的哪一块裁切区
    pub(crate) fn clip_of(&self, i: usize) -> u32 {
        self.layer.borrow().nodes[self.slot[i] as usize].clip as u32
    }

    /// 一行此刻挪开的距离（滚动、动画、伸缩途中补的零头）里不到一个设备像素的零头（逻辑像素）
    pub(crate) fn part(&self, i: usize) -> Point<Px> {
        let (a, n) = (self.total(i).d, self.drift.get(self.slot[i] as usize).copied().unwrap_or([0.0; 2]));
        let d = [a[0] + n[0], a[1] + n[1]];
        let f = |v: f32| {
            let k = (v * self.scale).round() / self.scale;
            if (v - k).abs() < 1e-3 { 0.0 } else { v - k }
        };
        Point::new(Px(f(d[0])), Px(f(d[1])))
    }

    /// 内表接着向里排时用的未取整位置、位移与尺寸。
    pub(crate) fn exact(&self, i: usize) -> (Point<f64>, Point<f64>, Size<f32>) {
        let at = self.slot[i] as usize;
        let (m, d) = (self.s.moved[at], self.total(i).d);
        (self.s.rest[at], Point::new(m.x + f64::from(d[0]), m.y + f64::from(d[1])), self.s.rel[at].size())
    }

    /// 一行没取整到像素的大小
    pub(crate) fn exact_size(&self, i: usize) -> Size<Px> {
        let s = self.s.rel[self.slot[i] as usize].size();
        Size::new(Px(s.width), Px(s.height))
    }

    /// 一行的字：排好的、字样、各段颜色、此刻的字色，以及换字、流光的状态
    pub(crate) fn words(&self, i: usize) -> Option<Words<'_>> {
        let at = self.slot[i] as usize;
        let r = &self.cur.rows[i];
        let sh = self.s.shaped[at].as_ref()?.1.clone();
        let l = self.s.live[at].as_deref();
        Some(Words {
            ty: r.ty()?,
            shown: self.shown(r, self.slot[i]),
            own: owns(r.style()),
            row_ink: r.ink(),
            swap: l.and_then(|l| l.swap.as_deref()),
            shimmer: l.and_then(|l| l.shimmer),
            shaped: sh,
            width: self.s.rel[at].width,
            te: &self.te,
            palette: &self.mem.palette,
        })
    }

    /// 应用自己画的一行：此刻的样子，整块的不透明度，裁在哪
    pub(crate) fn drawn(&self, i: usize) -> (Drawn, f32, Option<Cut>) {
        let (bounds, opacity, clip, _) = self.now_at(i);
        let r = &self.cur.rows[i];
        let (radius, alpha) = match self.bars.get(&self.slot[i]).filter(|_| r.is(flag::BAR)) {
            Some(b) => {
                let radius = b.rect[4].value(self.now, BAR_OMEGA, EPS_PX).max(0.0) / self.scale;
                (radius.min(bounds.width.0.min(bounds.height.0) * 0.5), b.presence(self.now, r.extra & STRIP_SOFT_ENTRY != 0))
            }
            None => (r.style().paint.radius, 1.0),
        };
        let (rest, moved, exact) = self.exact(i);
        let exact = Rect::new(Point::new(Px((rest.x + moved.x) as f32), Px((rest.y + moved.y) as f32)), Size::new(Px(exact.width), Px(exact.height)));
        (Drawn { bounds, exact, fill: self.shown(r, self.slot[i]).fill, radius, alpha }, opacity, clip)
    }

    /// 一行自己画的要知道的各个按钮（见 Ui::draw_seats）：父节点里的，位置与不透明度相对这一行。
    /// 静止的位置也带着这一行此刻的位移（外面整块挪了，拿到的框已经挪了）：只去掉按钮自己的动。
    /// 以前静止的位置不带外面的位移，外面往下挪半行以上时，按静止位置数第几行的全错一行
    pub(crate) fn seats(&self, i: usize) -> Vec<Seat> {
        if self.cur.seats.binary_search(&(i as u32)).is_err() {
            return Vec::new();
        }
        let p = self.cur.parent[i] as usize;
        let own = self.total(i);
        let base = own.opacity.max(1e-4);
        let at = |c: usize, d: [f32; 2]| {
            let (o, m) = (self.s.out[self.slot[c] as usize], self.s.moved[self.slot[c] as usize]);
            let x = |o: f32, m: f64, d: f32| Px((f64::from(o) + m + f64::from(d)) as f32);
            Rect::new(Point::new(x(o.x, m.x, d[0]), x(o.y, m.y, d[1])), Size::new(Px(o.width), Px(o.height)))
        };
        let cells = (p + 1..p + self.cur.rows[p].len as usize).filter(|&c| self.cur.rows[c].is(flag::CELL));
        cells.map(|c| (c, self.total(c))).map(|(c, t)| Seat { rest: at(c, own.d), at: at(c, t.d), opacity: t.opacity / base }).collect()
    }

    /// 还没显示过、头一次要显示时先按收着的样子写了一遍：之后的变化照常走动画
    pub(crate) fn begun(&mut self) {
        self.first = false;
    }

    /// 隔了一阵没显示、又要显示了：下一次写直接到位，没有入场；亮条落回选中的
    pub fn restart(&mut self) {
        self.cur.pose_epoch = 0;
        self.first = true;
        for g in std::mem::take(&mut self.ghosts) {
            self.bury(g);
        }
        for at in self.live.drain(..) {
            self.s.queued[at as usize] = false;
        }
        for i in 0..self.slot.len() {
            let at = self.slot[i] as usize;
            let live = self.s.live[at].take();
            // 伸缩的高度变化由 set_heights 处理。换字被打断时，按新字的自然尺寸重新量这一行。
            if live.as_ref().and_then(|l| l.swap.as_ref()).is_some_and(|s| s.resize.is_some()) {
                self.dirty_up(i);
            }
            // 滚进视口的入场另有打开、收起（见 entrance），不从头来
            let entry = live.and_then(|l| l.entry);
            self.s.live[at] = entry.map(|e| Box::new(Live { entry: Some(e), ..Live::default() }));
            if entry.is_some_and(|e| !e.done(self.now)) {
                self.queue_live(at as u32);
            }
            self.s.stale[at] = true;
        }
        (self.any_l, self.any_p, self.relist, self.all_due) = (true, true, true, true);
        self.mem.folding.clear();
        self.spare.extend(self.bars.values().map(|b| b.cut).filter(|&c| c != 0));
        self.bars.clear();
        self.mouse = None;
        self.pressed = None;
        self.dragged = None;
        self.drag_held = false;
        self.drag_by = None;
        self.hovered.clear();
    }
}

/// 画字要的
pub(crate) struct Words<'a> {
    pub ty: &'static Type,
    pub shown: Look,
    /// 颜色用 shown 的（会过渡的）
    pub own: bool,
    pub row_ink: Ink,
    pub swap: Option<&'a Swap>,
    pub shimmer: Option<Shimmer>,
    pub shaped: Rc<Shaped>,
    /// 排出来多宽（没取整到像素）
    pub width: f32,
    pub te: &'a TextEngine,
    pub palette: &'a [Hsl],
}

/// 一行字、图标的颜色
pub(super) fn ink_of(r: &Row) -> Ink {
    if r.ink() != Ink::NONE { r.ink() } else { r.ty().map_or(Ink::NONE, |t| t.ink) }
}

/// 会过渡的：外观表里有自己的几条
pub(super) fn owns(s: &Skin) -> bool {
    s.moves.look > 0.0 || s.moves.hover.is_some() || s.moves.press.is_some()
}

/// 换外观不必重发图元：阴影的层数、是不是渐变（渐变的描边另画一层）都没变
pub(super) fn same_shape(a: &Paint, b: &Paint) -> bool {
    let plain = a.fill2 == Ink::NONE && b.fill2 == Ink::NONE;
    let alike = (a.fill2 == Ink::NONE) == (b.fill2 == Ink::NONE) && (a.border == [0.0; 4]) == (b.border == [0.0; 4]);
    a.shadows.len() == b.shadows.len() && a.visible() == b.visible() && (plain || alike)
}

/// 秒换成 Instant（silky_flat 的 Fade 按 Instant 求值）
pub(super) fn instant_of(now: f64) -> std::time::Instant {
    static BASE: std::sync::OnceLock<(std::time::Instant, f64)> = std::sync::OnceLock::new();
    let (t, s) = *BASE.get_or_init(|| {
        let t = std::time::Instant::now();
        (t, secs(t))
    });
    if now >= s { t + std::time::Duration::from_secs_f64(now - s) } else { t.checked_sub(std::time::Duration::from_secs_f64(s - now)).unwrap_or(t) }
}

pub(crate) fn shaped_of<A>(slot: &mut Option<(u64, Rc<Shaped>)>, r: &Row, row: u32, f: &Frame<A>, te: &mut TextEngine) -> Rc<Shaped> {
    let key = mix(r.text, r.tstyle);
    if let Some((k, s)) = slot
        && *k == key
    {
        return s.clone();
    }
    let sh = te.shape(key, f.text(row as usize), r.ty().expect("有字就有字样"), f.spans(row as usize));
    *slot = Some((key, sh.clone()));
    sh
}

