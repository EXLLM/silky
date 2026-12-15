//! 几行的输入：折行，跟着光标竖着滚，光标换行时滑过去。内容少时有多高就占多高，再多就在框里滚（框多高由样式定）

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use crate::ease::secs;
use crate::*;
use smallvec::SmallVec;

use crate::edit::{Edit, Rows};
use crate::field::{put_caret, EditLook, Show, CARET_W};
use crate::frame::{flag, Drawn, Scroller};
use crate::spring::{smooth_or_critical, Spring};
use crate::style::*;
use crate::ui::Ui;

/// 跟着光标滑过去的弹簧：约 0.2 秒滑到，中途再换行接着当前的速度走（二阶的 ω；三阶时乘 SMOOTH_RATIO，停稳的时间一样）
const FOLLOW: f32 = 22.0;
/// 组字结束后框留着组字时的高度多久（秒）：拼音比上屏的字长，在行尾折到下一行、上屏后又放得下。
/// 连着打字时下一个拼音多半又折下去，留着就不一高一矮地跳；停下来这么久才收回去
const IME_HOLD: f64 = 0.8;

/// 排好的一段：定位、命中用。坐标从这一段的左上角算起
pub(crate) struct Para {
    pub lines: Vec<TextBlock>,
    pub lh: Px,
    starts: SmallVec<[(usize, Px); 1]>,
    size: Size<Px>,
    soft_wrapped: bool,
}

impl Para {
    pub(crate) fn new(lines: Vec<TextBlock>, lh: Px) -> Self {
        let mut starts = SmallVec::with_capacity(lines.len());
        let mut size = Size::new(Px(0.0), Px(0.0));
        let mut byte = 0;
        let mut soft_wrapped = false;
        for line in &lines {
            starts.push((byte, size.height));
            let s = line.size(lh);
            size.width = size.width.max(s.width);
            size.height += s.height;
            byte += line.len() + 1;
            soft_wrapped |= line.rows.len() > 1;
        }
        Self { lines, lh, starts, size, soft_wrapped }
    }

    fn line_at(&self, index: usize) -> Option<(usize, Px, &TextBlock)> {
        let k = self.starts.partition_point(|&(s, _)| s <= index).checked_sub(1)?;
        let (s, y) = self.starts[k];
        Some((s, y, &self.lines[k]))
    }

    pub fn at(&self, index: usize) -> Point<f32> {
        let Some((s, y, l)) = self.line_at(index) else { return Point::default() };
        l.point_at((index - s).min(l.len()), self.lh)
            .map(|p| Point::new(p.x.0, (y + p.y).0)).unwrap_or_default()
    }

    pub fn height(&self) -> f32 {
        self.size.height.0
    }

    pub fn rtl_at(&self, index: usize) -> bool {
        self.line_at(index).is_some_and(|(s, _, l)| index - s <= l.len() && l.is_rtl_at(index - s))
    }

    /// 字节区间按行拆成矩形：首行从起点到右缘，中间整行，末行从行首到终点
    fn spread(&self, r: &Range<usize>, width: f32) -> SmallVec<[Rect<f32>; 4]> {
        let (a, b) = (self.at(r.start), self.at(r.end));
        let lh = self.lh.0;
        let row = |x0: f32, x1: f32, y: f32| Rect::new(Point::new(x0, y), Size::new((x1 - x0).max(0.0), lh));
        let mut out = SmallVec::new();
        if (b.y - a.y).abs() < 0.5 {
            out.push(row(a.x.min(b.x), a.x.max(b.x), a.y));
            return out;
        }
        out.push(row(a.x, width, a.y));
        let mut y = a.y + lh;
        while y < b.y - 0.5 {
            out.push(row(0.0, width, y));
            y += lh;
        }
        out.push(row(0.0, b.x, b.y));
        out
    }
}

impl Rows for Para {
    fn line_height(&self) -> f32 {
        self.lh.0
    }

    fn place(&self, index: usize) -> Option<Point<f32>> {
        let (s, y, l) = self.line_at(index).filter(|(s, _, l)| index - *s <= l.len())?;
        let p = l.point_at(index - s, self.lh)?;
        Some(Point::new(p.x.0, (y + p.y).0))
    }

    fn index(&self, p: Point<f32>) -> usize {
        let k = self.starts.partition_point(|&(_, y)| y.0 <= p.y).saturating_sub(1);
        let Some(&(s, y)) = self.starts.get(k) else { return 0 };
        let l = &self.lines[k];
        s + l.hit(Point::new(Px(p.x), Px(p.y) - y), self.lh).byte
    }
}

/// 几行的输入怎么滚：光标所在的行出了框就滑过去，滚轮直接滚（以滚轮为准，不拽回来）
pub struct EditScroll {
    to: Cell<Spring>,
    pos: Cell<f32>,
    view: Cell<Rect<Px>>,
    content: Cell<f32>,
    /// 缩放：停下时对齐到设备像素
    scale: Cell<f32>,
    /// 字的末端（见 front）
    front: Cell<Option<Point<Px>>>,
}

impl Default for EditScroll {
    fn default() -> Self {
        Self { to: Cell::new(follow_at(0.0)), pos: Cell::new(0.0), view: Cell::default(), content: Cell::new(0.0), scale: Cell::new(1.0), front: Cell::new(None) }
    }
}

/// 停在 y 的跟随弹簧：差 0.1px 算到位。按设置里的阶数，默认三阶：按住方向键、连着回车时一行接一行地换目标，
/// 与滚动途中又滚一格一样，二阶每换一次加速度跳一下（见 spring::smooth_or_critical）
fn follow_at(y: f32) -> Spring {
    let (damping, w) = smooth_or_critical(FOLLOW);
    Spring::rest(y, w, damping, 0.1)
}

impl EditScroll {
    /// 框此刻在窗口里的范围
    pub fn view(&self) -> Rect<Px> {
        self.view.get()
    }

    pub fn pos(&self) -> f32 {
        self.pos.get()
    }

    /// 字的末端：排好时最后一个字的右缘、那一行的顶（窗口坐标，上一次画的）。打进、删掉一个字马上就到新的位置，
    /// 不等它滑完——跟着它折的东西与这个字同时起步。没有字时为 None
    pub fn front(&self) -> Option<Point<Px>> {
        self.front.get()
    }

    fn most(&self) -> f32 {
        (self.content.get() - self.view.get().height.0).max(0.0)
    }

    fn land(&self, y: f32) {
        self.pos.set(y);
        self.to.set(follow_at(y));
    }

    /// 回到顶上、不滑
    pub(crate) fn reset(&self) {
        self.land(0.0);
    }

    /// 光标那一行（top 为它在字里的上缘）要整行露在 room 高度里，字共 content 高
    fn follow(&self, top: f32, lh: f32, room: f32, content: f32, now: f64) -> bool {
        let mut s = self.to.get();
        let base = s.goal();
        let mut goal = base;
        if top < goal {
            goal = top;
        } else if top + lh > goal + room {
            goal = top + lh - room;
        }
        let goal = goal.clamp(0.0, (content - room).max(0.0));
        if (goal - base).abs() <= 0.5 {
            return false;
        }
        let scale = self.scale.get();
        // 设置里换了阶数：接着此刻的位置、速度、加速度换过去
        let (damping, w) = smooth_or_critical(FOLLOW);
        s.tune(w, damping, now);
        s.aim((goal * scale).round() / scale, now);
        self.to.set(s);
        true
    }
}

impl Scroller for EditScroll {
    fn measured(&self, view: Rect<Px>, content: f32) {
        self.view.set(view);
        self.content.set(content);
    }

    fn step(&self, now: Instant, scale: f32) -> (f32, bool) {
        self.scale.set(scale.max(0.5));
        let (now, s) = (secs(now), self.to.get());
        if s.settled(now) {
            let y = s.goal().clamp(0.0, self.most());
            if y != self.pos.get() || y != s.goal() {
                self.land(y);
            }
            return (y, false);
        }
        // 框还在长高：此刻滚不到那么远
        self.pos.set(s.value(now).clamp(0.0, self.most()));
        (self.pos.get(), true)
    }

    fn wheel(&self, e: &WheelInput) -> bool {
        let was = self.pos.get();
        let y = (was - e.delta.in_px(Px(20.0)).y.0).clamp(0.0, self.most());
        if y == was {
            return false;
        }
        self.land(y);
        true
    }
}

/// 几行的输入：怎么滚，最多露出多高的字，光标怎么画（给它的是光标的框与此刻的亮度；不给就是一根细线），
/// 选中的各行垫什么（画在字底下）
#[derive(Clone, Default)]
pub struct Area {
    pub scroll: Rc<EditScroll>,
    pub room: f32,
    pub caret: Option<Rc<dyn Fn(&mut Pane, Rect<Px>, f32)>>,
    pub picked: Option<Rc<dyn Fn(&mut Pane, Rect<Px>)>>,
}

impl Show {
    /// 复制了 r：那一段变色
    pub(crate) fn copied(&mut self, e: &Edit, r: Option<Range<usize>>) {
        if let (Some(flash), Some(r)) = (self.look.flash, r) {
            self.flash = Some((flash(&e.text, r, secs(crate::now())), e.text_version));
        }
    }

    /// 逐字画几行
    pub(crate) fn draw_lines(&mut self, d: &Drawn, pane: &mut Pane) {
        let Some(area) = self.area.clone() else { return };
        let now = secs(crate::now());
        let look = self.look;
        let [color, muted, selected, accent] = self.inks;
        let (lh, fs) = (self.line_height(), Px(look.ty.size));
        let (o, width) = (d.bounds.at(), d.exact.width.0);
        if self.wrap != Some(width) {
            (self.wrap, self.para) = (Some(width), None);
        }
        self.rect = d.bounds;
        let ts = pane.typesetter().clone();
        let para = self.shaped(&ts);
        let edited = std::mem::take(&mut self.edited);
        let moved = std::mem::take(&mut self.moved);
        let settle = std::mem::take(&mut self.settle);
        let (hint, hint_on) = self.hinting(edited, settle, now);

        let picked = if self.marked.is_none() { self.selection.clone() } else { None };
        self.select.sync(&self.text, picked, self.version, now);
        let mut tint = self.select.tint(now, selected);
        self.flash = self.flash.take().filter(|(f, v)| *v == self.version && f.running(now));
        if let Some((f, _)) = &self.flash {
            tint = f.tint(now, &self.text, tint);
        }
        let mut rise = self.letters(color, settle, now).select_tint(tint);
        let frame = Rect::new(o, Size::new(Px(width), d.bounds.height.max(lh)));
        let mut gauge = if hint_on {
            crate::rise::Gauge::default()
        } else {
            crate::rise::Gauge::with_lines(Some(Px(width)), para.size, para.soft_wrapped, para.clone())
        };
        let mut placed = rise.place_gauged(frame, None, &mut gauge, pane);

        // 光标画在打字动画此刻的位置：贴着正在滑入的字一起前进，而不是先一步跳到终点。滚动跟随、候选框仍用逻辑位置
        let at = para.at(self.cursor);
        let vis = self.follow(now).map(|(p0, x)| Point::new(x.clamp(0.0, p0.x.max(0.0)), p0.y));
        // 删除：光标贴着正往回退的字的右缘，与它一同退到删除处。跨行时先留在还没退完的那一行上
        let vis = match self.trail_exit.then(|| self.rise.exit_tip(self.cursor, now, fs)).flatten() {
            Some((dx, dy)) => Point::new(at.x + dx.0, vis.unwrap_or(at).y + dy.0),
            None => vis.unwrap_or(at),
        };
        let end = self.text.len();
        area.scroll.front.set((end > 0).then(|| para.at(end)).map(|p| o + Point::new(Px(p.x), Px(p.y))));
        let natural = para.height().max(lh.0);
        // 退场的字还没退完、刚组完字（见 ime_hold），先不收矮
        let tall = self.rise.exit_bottom(lh).map_or(0.0, |b| b.0).max(self.ime_hold(natural, now));
        let tall = if tall > natural { tall } else { 0.0 };
        self.again |= std::mem::replace(&mut self.tall, tall) != tall;
        let content = natural.max(tall);
        // 光标出了框：滑过去露出那一行。框正在拉伸时按它要到达的高度算：新的行马上就露出来，不必先滚上去再滚回来
        if moved && self.focused {
            if area.scroll.follow(at.y, lh.0, content.min(area.room), content, now) {
                pane.request_frame();
            }
            pane.ime_moved();
        }
        let alpha = if self.focused { self.blink(now) } else { 0.0 };
        let slide = match look.blink {
            Some(_) => self.caret.slide(at, vis, lh.0, edited, self.focused, self.selection.is_none(), now),
            None => Point::default(),
        };
        let glow = self.glow.value(now);
        let raw = Rect::new(o + Point::new(Px(vis.x + slide.x), Px(vis.y + slide.y)), Size::new(Px(CARET_W), lh));
        let bar = (self.focused && look.blink.is_some()).then(|| self.caret.hop(self.uid, raw, now));
        let enter = self.caret.entering(&look.rise, fs.0, now);

        pane.with_text_blur(look.blur, |pane| {
            if let Some(r) = &self.marked {
                for b in para.spread(r, width) {
                    let at = o + Point::new(Px(b.x), Px(b.y) + lh - Px(2.5));
                    pane.draw_slab(Slab::new(Rect::new(at, Size::new(Px(b.width), Px(1.0)))).fill(accent));
                }
            }
            if let Some((f, r)) = area.picked.as_ref().zip(self.selection.as_ref().filter(|r| !r.is_empty())) {
                for b in para.spread(r, width) {
                    f(pane, Rect::new(o + Point::new(Px(b.x), Px(b.y)), Size::new(Px(b.width), Px(b.height))));
                }
            }
            rise.draw(frame, &mut placed, pane);
            self.draw_hint(o, hint, 1.0, muted, pane);
            if let Some(bar) = bar.filter(|_| alpha > 0.01) {
                let c = (look.caret)(glow, alpha);
                put_caret(pane, bar, enter, c, |pane, bar, m| match &area.caret {
                    Some(f) => f(pane, bar, alpha * m),
                    None => pane.draw_slab(Slab::new(bar).fill(Hsl { a: c.a * m, ..c }).radii(Radii::all(Px(CARET_W * 0.5)))),
                });
            }
        });

        let moving = self.stirring(hint_on, now) || self.flash.is_some() || self.rise.exiting();
        self.rest(moving, pane, now);
        // 留着的高度到点要收：到时候再写一遍
        if let Some((_, until)) = self.ime_peak.filter(|p| p.1.is_finite()) {
            self.wake = Some(self.wake.map_or(until, |w| w.min(until)));
        }
    }

    /// 组字时（含上一次组完、还留着的）排到过的最高，组完后再留 IME_HOLD 秒：这期间内容矮下去不收。
    /// 返回要留着的高度，不留为 0
    fn ime_hold(&mut self, natural: f32, now: f64) -> f32 {
        let held = self.ime_peak.filter(|&(_, until)| now < until).map_or(0.0, |p| p.0);
        self.ime_peak = if self.marked.is_some() {
            Some((held.max(natural), f64::INFINITY))
        } else {
            match self.ime_peak {
                Some((h, until)) if until.is_infinite() => Some((h, now + IME_HOLD)),
                Some((h, until)) if now < until => Some((h, until)),
                _ => None,
            }
        };
        self.ime_peak.map_or(0.0, |p| p.0)
    }
}

impl<A: 'static> Ui<'_, A> {
    /// 几行可以编辑的字。frame 是收鼠标、在里面滚的框（样式写 scrolls），look.view[0] 是框里的内容（留白写在它上），
    /// look.row 是那一段字；另外同 edit
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub fn edit_lines<F>(&mut self, frame: &'static Skin, key: u64, e: &Edit, hint: &str, look: &EditLook, area: Area, get: F, f: impl FnOnce(&mut Self))
    where
        F: for<'x> Fn(&'x mut A) -> Option<&'x mut Edit> + Copy + 'static,
    {
        let scroll = area.scroll.clone();
        self.lines_in(frame, key, scroll, e, hint, look, area, get, f);
    }

    /// 几行只能看的字（见 Edit::viewer）：scroll 是怎么滚，其余同 edit_lines
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub fn view_lines<F>(&mut self, frame: &'static Skin, key: u64, e: &Edit, look: &EditLook, scroll: Rc<dyn Scroller>, picked: Option<Rc<dyn Fn(&mut Pane, Rect<Px>)>>, get: F)
    where
        F: for<'x> Fn(&'x mut A) -> Option<&'x mut Edit> + Copy + 'static,
    {
        self.lines_in(frame, key, scroll, e, "", look, Area { room: f32::INFINITY, picked, ..Area::default() }, get, |_| {});
    }

    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    fn lines_in<F>(&mut self, frame: &'static Skin, key: u64, scroll: Rc<dyn Scroller>, e: &Edit, hint: &str, look: &EditLook, area: Area, get: F, f: impl FnOnce(&mut Self))
    where
        F: for<'x> Fn(&'x mut A) -> Option<&'x mut Edit> + Copy + 'static,
    {
        self.scroller(frame, key, scroll, |ui| {
            let k = ui.edits(e, get);
            ui.top().flags |= flag::HIT;
            f(ui);
            let show = ui.show(e, look);
            show.borrow_mut().area = Some(area);
            let live = ui.sync_show(&show, e, hint, look, 0.0);
            ui.node(&look.view[0], 0, |ui| {
                // 变高马上到位，变矮时慢慢收：滚到底删掉一行，字跟着滑下来，不在那一行没了的那一帧往下跳
                ui.node(&FALLS, 0, |ui| {
                    ui.seat_edit(k);
                    let tall = show.borrow().tall;
                    let row = if tall > 0.0 { ui.styled(look.row.min_h(tall)) } else { look.row };
                    if live {
                        let s = show.clone();
                        ui.text_drawn(row, look.ty, &e.text, move |d, w| s.borrow_mut().draw_lines(d, w));
                    } else {
                        let (s, ink) = if e.text.is_empty() { (hint, look.hint) } else { (&*e.text, look.ink) };
                        ui.text_ink(row, look.ty, s, ink);
                    }
                });
            });
        });
    }
}

static FALLS: Skin = block().springs_down(14.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_follows_the_caret_line() {
        let s = EditScroll::default();
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        s.measured(Rect::new(Point::default(), Size::new(Px(100.0), Px(54.0))), 54.0);
        // 放得下：不滚
        assert!(!s.follow(36.0, 18.0, 54.0, 54.0, secs(t0)));
        // 第四行：滑过去
        s.measured(Rect::new(Point::default(), Size::new(Px(100.0), Px(54.0))), 72.0);
        assert!(s.follow(54.0, 18.0, 54.0, 72.0, secs(t0)));
        let (mid, more) = s.step(at(40), 1.0);
        assert!(more && mid > 1.0 && mid < 18.0, "{mid}");
        assert_eq!(s.step(at(1500), 1.0), (18.0, false));
        // 光标回到第一行
        assert!(s.follow(0.0, 18.0, 54.0, 72.0, secs(at(1500))));
        assert_eq!(s.step(at(3000), 1.0), (0.0, false));
        // 字变短：夹住
        s.follow(54.0, 18.0, 54.0, 72.0, secs(at(3000)));
        s.step(at(4500), 1.0);
        s.measured(Rect::new(Point::default(), Size::new(Px(100.0), Px(54.0))), 60.0);
        assert_eq!(s.step(at(4600), 1.0), (6.0, false));
    }
}
