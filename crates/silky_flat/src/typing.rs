//! 谁正在编辑：焦点、按键、鼠标点选、输入法。改的都是应用状态里的 Edit

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use crate::ease::secs;
use crate::*;

use crate::edit::{flatten_line, single_line, unmasked, Edit, Rows};
use crate::engine::Engine;
use crate::field::Show;
use crate::frame::{flag, Fire, Get, On};
use crate::table::FlatView;
use crate::strs::{squeeze_preedit, utf16_to_utf8_in_str};

/// 触屏的系统输入法自己管组字：失焦后它拿不到输入框，组字由这里结束
const TOUCH: bool = cfg!(any(target_os = "android", target_os = "ios"));
/// 输入法读取密文时交出的占位字符
const MASK: &str = "•";

impl<A: 'static> Engine<A> {
    /// 正在编辑的，要在这一张表里
    fn target(&self) -> Option<(Get<A>, Rc<RefCell<Show>>)> {
        let id = self.mem.focus?;
        let f = self.frame();
        let e = f.edits.iter().find(|e| e.id == id)?;
        Some((f.getter(e), self.mem.edits.get(&id)?.clone()))
    }

    /// 正在编辑的那一行上登记的事件
    fn edit_fire(&self, on: On) -> Option<Fire<A>> {
        let id = self.mem.focus?;
        let f = self.frame();
        let row = f.edits.iter().find(|e| e.id == id)?.row;
        f.act(row, on).map(|a| f.fire(a, 0))
    }

    /// 按在哪个输入上（按下之后问）；true 是按在字上，光标要挪到那里
    pub(crate) fn edit_under(&self) -> Option<(u64, bool)> {
        let on = self.hovered_rows();
        let f = self.frame();
        on.into_iter().find_map(|i| {
            let text = f.edits.iter().find(|e| e.row == i).map(|e| (e.id, true));
            text.or_else(|| f.leads.iter().find(|l| l.0 == i).map(|l| (l.1, false)))
        })
    }

    /// 按在不挪走焦点的东西上（按下之后问）
    pub(crate) fn keeps_focus(&self) -> bool {
        self.hovered_rows().into_iter().any(|i| self.frame().rows[i as usize].is(flag::KEEP))
    }

    /// 窗口在前台、焦点在这一块里。变了的要重写
    pub(crate) fn set_active(&mut self, active: bool) -> bool {
        std::mem::replace(&mut self.mem.active, active) != active
    }

    /// 光标下一次翻相位的时刻
    pub(crate) fn wake(&self) -> Option<f64> {
        let id = self.mem.focus.filter(|_| self.mem.active)?;
        self.mem.edits.get(&id)?.borrow().wake
    }

    /// 输入法要知道的：那一行此刻在哪。没有在编辑的不接输入法
    pub(crate) fn typing_at(&self) -> Option<Rect<Px>> {
        let (_, show) = self.target().filter(|(_, s)| !s.borrow().fixed)?;
        let rect = show.borrow().rect;
        Some(rect)
    }

    /// 输入的字此刻在哪（没算横向滚动）、没取整的宽度
    pub(crate) fn edit_rect(&self, id: u64) -> Option<(Rect<Px>, f32)> {
        let e = self.frame().edits.iter().find(|e| e.id == id)?;
        let row = e.seat as usize;
        Some((self.now_at(row).0, self.exact(row).2.width))
    }

    /// 看得见的输入行，从上到下
    fn edit_order(&self) -> Vec<(u64, usize)> {
        let f = self.frame();
        let shown = |row: u32| {
            let mut i = row;
            while i != u32::MAX {
                if f.rows[i as usize].is(flag::CLOSED) {
                    return false;
                }
                i = f.parent[i as usize];
            }
            let out = self.out(row as usize);
            out.width > 0.0 && out.height > 0.0
        };
        f.edits.iter().filter(|e| shown(e.row)).map(|e| (e.id, e.row as usize)).collect()
    }
}

impl<A: 'static> FlatView<A> {
    fn engine_ref(&self) -> std::cell::Ref<'_, Engine<A>> {
        self.engine().borrow()
    }

    /// 换一处编辑（None 为都不编辑）。窗口的焦点另外给
    pub(crate) fn edit_focus(&self, id: Option<u64>, w: &mut A, fx: &mut Fx<A>) {
        if self.engine_ref().mem.focus == id {
            return;
        }
        // 一直在编辑的：失焦只是不亮着
        let stays = self.resident.get().is_some();
        let mut ended = false;
        // 桌面不把失焦当作提交。原组字区变成普通选区，另一张表接手同一
        // Edit 时，接下来的提交仍能替换它；若没有后续事件，按键也不再被拦。
        self.with(w, |e, _| {
            if let Some(range) = e.preedit.clone() {
                e.unmark();
                if TOUCH {
                    ended = e.take_news();
                } else {
                    e.set_selection_chars(range.start, range.end);
                }
            }
        });
        let change = ended.then(|| self.engine_ref().edit_fire(On::Change)).flatten();
        let blur = self.engine_ref().edit_fire(On::Blur);
        self.selecting.set(false);
        if !stays {
            self.engine().borrow_mut().mem.focus = id;
            self.locate(id);
        }
        for f in change.into_iter().chain(blur) {
            self.fire(f, w, fx);
        }
        fx.pane().ime_moved();
    }

    /// 停稳的没有逐帧记下它在哪：点选、候选框马上要用
    fn locate(&self, id: Option<u64>) {
        let e = self.engine_ref();
        if let Some(id) = id
            && let Some((rect, width)) = e.edit_rect(id)
            && let Some(show) = e.mem.edits.get(&id)
        {
            let mut s = show.borrow_mut();
            s.rect = rect;
            if s.area.is_some() && s.wrap != Some(width) {
                (s.wrap, s.para) = (Some(width), None);
            }
        }
    }

    /// 这一块里只有 e 可编辑，一直就是在编辑它：焦点在这一块上就亮着。按键由外面转进来（见 key），不自己听
    pub fn reside(&self, e: &Edit) {
        self.resident.set(Some(e.id()));
        self.engine().borrow_mut().mem.focus = Some(e.id());
    }

    /// 键盘的焦点
    pub fn focus_key(&self) -> FocusKey {
        self.focus.clone()
    }

    /// 输入 e 的字此刻在窗口里的哪
    pub fn edit_place(&self, e: &Edit) -> Option<Rect<Px>> {
        self.engine_ref().edit_rect(e.id()).map(|r| r.0)
    }

    /// 开始编辑 id 那一个（见 Edit::id）：光标就在原来的地方
    pub fn focus_edit(&self, id: u64, w: &mut A, fx: &mut Fx<A>) {
        self.take_focus(id, w, fx);
    }

    pub(crate) fn take_focus(&self, id: u64, w: &mut A, fx: &mut Fx<A>) {
        fx.pane().focus(&self.focus);
        self.edit_focus(Some(id), w, fx);
    }

    /// Tab 切到下一处（back 为上一处）编辑，滚到看得见。没有输入行时返回 false
    pub fn tab(&self, back: bool, w: &mut A, fx: &mut Fx<A>) -> bool {
        let (order, now) = {
            let e = self.engine_ref();
            (e.edit_order(), e.mem.focus.filter(|_| self.focus.is_focused(fx.pane())))
        };
        let n = order.len();
        if n == 0 {
            return false;
        }
        let at = order.iter().position(|(id, _)| Some(*id) == now);
        let next = match (at, back) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        let (id, row) = order[next];
        self.take_focus(id, w, fx);
        self.engine_ref().reveal(row);
        true
    }

    /// 改、看正在编辑的
    fn with<R>(&self, w: &mut A, f: impl FnOnce(&mut Edit, &mut Show) -> R) -> Option<R> {
        let (get, show) = self.engine_ref().target()?;
        get.get(w).map(|e| f(e, &mut show.borrow_mut()))
    }

    /// 改正在编辑的：光标亮起、重画，内容变了的（done 为真）跑事件。f 返回 None 是没有动它
    fn change<R>(&self, done: bool, w: &mut A, fx: &mut Fx<A>, f: impl FnOnce(&mut Edit, &mut Show) -> Option<R>) -> Option<R> {
        let (get, show) = self.engine_ref().target()?;
        let (r, news) = {
            let e = get.get(w)?;
            let mut s = show.borrow_mut();
            let r = f(e, &mut s)?;
            s.kick(secs(crate::now()));
            (r, done && e.take_news())
        };
        fx.pane().ime_moved();
        if news {
            let fire = self.engine_ref().edit_fire(On::Change);
            if let Some(f) = fire {
                self.fire(f, w, fx);
            }
        }
        Some(r)
    }

    fn fire(&self, f: Fire<A>, w: &mut A, fx: &mut Fx<A>) {
        f.run(w, fx);
    }

    /// 正在编辑的那一行在组字（这时的按键归输入法）
    pub(crate) fn composing(&self, w: &mut A) -> bool {
        self.with(w, |e, _| e.preedit.is_some()).unwrap_or(false)
    }

    /// 一个按键。返回用掉了没有（组字中的按键归输入法，也算用掉）
    pub fn key(&self, e: &KeyDown, w: &mut A, fx: &mut Fx<A>) -> bool {
        let ks = &e.chord;
        let m = ks.mods;
        let cmd = if cfg!(target_os = "macos") { m.meta } else { m.ctrl };
        let ts = fx.typesetter().clone();
        let state = self.with(w, |e, s| {
            let up = matches!(ks.key.as_str(), "up" | "down");
            let lr = matches!(ks.key.as_str(), "left" | "right");
            let rows = (up && e.many() && s.fresh(e)).then(|| s.shaped(&ts));
            (e.preedit.is_some(), e.masked(), lr && s.rtl_at(e.cursor, &ts), e.many(), s.look.send, rows, e.is_fixed())
        });
        let Some((composing, masked, rtl, many, send, rows, fixed)) = state else { return false };
        if composing {
            return true;
        }
        // 只能看的：移动光标、选、复制，别的都交给上层
        if fixed && !matches!((ks.key.as_str(), cmd), ("up" | "down" | "left" | "right" | "home" | "end", _) | ("a" | "c", true)) {
            return false;
        }
        // 从右到左的文字里，往左走是逻辑上的往后
        let key = match (ks.key.as_str(), rtl) {
            ("left", true) => "right",
            ("right", true) => "left",
            (k, _) => k,
        };
        if key == "enter" && (!many || send && !m.shift) {
            let fire = self.engine_ref().edit_fire(On::Submit);
            if let Some(f) = fire {
                self.fire(f, w, fx);
            }
            return true;
        }
        let pasted = (cmd && key == "v").then(|| fx.clipboard_text()).flatten();
        let mut copied = None;
        // 虚化状态不允许复制，与系统密码框一致
        let copy = |e: &Edit| if masked { None } else { e.selection_range() };
        let macos = cfg!(target_os = "macos");
        let handled = self.change(true, w, fx, |e, s| {
            match key {
                "home" | "up" if !many => e.home(m.shift),
                "end" | "down" if !many => e.end(m.shift),
                "up" if macos && cmd => e.home_doc(m.shift),
                "down" if macos && cmd => e.end_doc(m.shift),
                "up" | "down" => e.move_vertical(if key == "up" { -1 } else { 1 }, m.shift, rows.as_deref().map(|r| r as &dyn Rows)),
                "home" if cmd => e.home_doc(m.shift),
                "end" if cmd => e.end_doc(m.shift),
                "home" => e.home(m.shift),
                "end" => e.end(m.shift),
                "enter" => e.insert("\n"),
                "c" | "x" if cmd => {
                    let r = copy(e);
                    copied = r.clone().map(|r| e.text[r].to_owned());
                    s.copied(e, r);
                    if key == "x" && copied.is_some() {
                        e.delete_selection();
                    }
                }
                "v" if cmd => {
                    if let Some(t) = &pasted {
                        if many { e.insert(t) } else { e.insert(&single_line(t)) }
                    }
                }
                // Esc、Tab 等交给上层
                key => return e.edit_key(key, &m).then_some(()),
            }
            Some(())
        });
        if let Some(t) = copied {
            fx.set_clipboard_text(t);
        }
        handled.is_some()
    }

    /// 按在输入行 id 上
    pub(crate) fn press_edit(&self, id: u64, e: &PointerDown, w: &mut A, fx: &mut Fx<A>) {
        self.take_focus(id, w, fx);
        self.locate(Some(id));
        let ts = fx.typesetter().clone();
        let started = self.change(false, w, fx, |ed, s| {
            if ed.preedit.is_some() {
                return Some(false);
            }
            if e.clicks >= 2 && !ed.many() {
                ed.select_all();
                return Some(false);
            }
            let at = s.index_at(e.at, &ts).min(ed.text.len());
            ed.set_cursor(at, e.mods.shift);
            Some(true)
        });
        self.selecting.set(started == Some(true));
    }

    /// 按着拖选
    pub(crate) fn drag_select(&self, e: &PointerMove, w: &mut A, fx: &mut Fx<A>) {
        if e.held != Some(Button::Left) {
            self.selecting.set(false);
            return;
        }
        let ts = fx.typesetter().clone();
        self.change(false, w, fx, |ed, s| {
            if ed.preedit.is_some() {
                return None;
            }
            let at = s.index_at(e.at, &ts).min(ed.text.len());
            ed.set_cursor(at, true);
            Some(())
        });
    }

}

/// 光标下一次翻相位时叫醒：这一块重写
pub(crate) fn sleep_until<A: 'static>(view: &Flat<A>, t: Option<f64>, tick: TickHandle, rt: &mut Rt) {
    let Some(t) = t else {
        view.waker.take();
        return;
    };
    let wait = std::time::Duration::from_secs_f64((t - secs(crate::wall_now())).clamp(0.0, 60.0));
    let (me, link) = (Rc::downgrade(view), rt.link());
    *view.waker.borrow_mut() = Some(rt.local().spawn(async move {
        crate::executor::Timer::after(wait).await;
        if let Some(v) = me.upgrade() {
            v.woken.set(None);
        }
        let _ = link.in_pane(|pane, _| pane.rewrite(tick));
    }));
}

impl<A: 'static> FlatView<A> {
    fn ime_state(&self, field: Rect<Px>, w: &mut A) -> Option<ImeState> {
        let editable = self.engine_ref().typing_at().is_some();
        let send = self.with(w, |_, s| s.look.send)?;
        self.with(w, |e, _| {
            let many = e.many();
            ImeState {
                anchor: e.utf16_at(e.anchor),
                caret: e.utf16_at(e.cursor),
                preedit: e.preedit.as_ref().map(|r| e.utf16_span(r)),
                len: e.utf16_at(e.text.len()),
                config: ImeConfig {
                    correct: many,
                    caps: if many { CapMode::Sentences } else { CapMode::Off },
                    suggest: many,
                    // 发出去的：软键盘的回车键显示为“发送”，按下时以 enter 键送达
                    enter: match (many, send) {
                        (_, true) => EnterKey::Send,
                        (true, _) => EnterKey::Default,
                        _ => EnterKey::Done,
                    },
                    secret: e.is_secret(),
                    multiline: many,
                },
                editable,
                field,
            }
        })
    }

    fn ime_text(&self, r: Range<usize>, w: &mut A) -> Option<(Range<usize>, String)> {
        self.with(w, |e, _| {
            let ur = e.byte_span(&r);
            let r16 = e.utf16_span(&ur);
            // 密文（切到明文显示时也一样）不把真实内容交给输入法：移动端键盘会读取光标前后的文字做联想、
            // 学习乃至云端同步，密钥会因此流出。按 UTF-16 等长换成圆点（• 占一个码元），偏移仍与平台一致
            let text = if e.is_secret() { Some(MASK.repeat(r16.len())) } else { e.text.get(ur).map(str::to_owned) };
            text.map(|t| (r16, t))
        })
        .flatten()
    }

    fn ime_rect(&self, r: Range<usize>, w: &mut A, fx: &mut Fx<A>) -> Option<Rect<Px>> {
        let ts = fx.typesetter().clone();
        self.with(w, |e, s| {
            let r = e.byte_span(&r);
            s.place_of(r, &ts)
        })
    }

    fn ime_offset(&self, p: Point<Px>, w: &mut A, fx: &mut Fx<A>) -> Option<usize> {
        let ts = fx.typesetter().clone();
        self.with(w, |e, s| {
            let at = e.snap_grapheme(s.index_at(p, &ts).min(e.text.len()));
            e.utf16_at(at)
        })
    }

    fn ime_apply(&self, edit: ImeEdit<'_>, w: &mut A, fx: &mut Fx<A>) {
        match edit {
            ImeEdit::Commit { range, text } => self.change(true, w, fx, |e, _| Some(e.type_text(range, text))),
            ImeEdit::Preedit { range, text, cursor } => self.change(false, w, fx, |e, _| Some(e.compose(range, text, cursor))),
            ImeEdit::EndPreedit => self.change(true, w, fx, |e, _| Some(e.unmark())),
            ImeEdit::Select(r) => self.change(false, w, fx, |e, _| {
                let r = e.byte_span(&r);
                e.set_selection_chars(r.start, r.end);
                Some(())
            }),
        };
    }
}

/// 把平表的输入法接口连同窗口与 Rt 一起交给平台
pub(crate) fn with_ime<A: 'static>(view: &Flat<A>, bounds: Rect<Px>, pane: &mut Pane, rt: &mut Rt, f: &mut dyn FnMut(&mut dyn ImeTarget)) {
    f(&mut Input { view, bounds, pane, rt });
}

struct Input<'a, A: 'static> {
    view: &'a Flat<A>,
    bounds: Rect<Px>,
    pane: &'a mut Pane,
    rt: &'a mut Rt,
}

impl<A: 'static> Input<'_, A> {
    /// 输入法改的：算改过世界
    fn edit<R: Default>(&mut self, f: impl FnOnce(&FlatView<A>, &mut A, &mut Fx<A>) -> R) -> R {
        let view = self.view;
        self.rt.enter(Some(self.pane), |w, fx| f(view, w, fx)).unwrap_or_default()
    }

    /// 输入法问的（每帧都问）：不算改过
    fn look<R: Default>(&mut self, f: impl FnOnce(&FlatView<A>, &mut A, &mut Fx<A>) -> R) -> R {
        let view = self.view;
        self.rt.enter_still(Some(self.pane), |w, fx| f(view, w, fx)).unwrap_or_default()
    }
}

impl<A: 'static> ImeTarget for Input<'_, A> {
    fn state(&mut self) -> Option<ImeState> {
        let b = self.bounds;
        self.look(|v, w, _| v.ime_state(b, w))
    }
    fn text(&mut self, r: Range<usize>) -> Option<(Range<usize>, String)> {
        self.look(|v, w, _| v.ime_text(r, w))
    }
    fn rect_of(&mut self, r: Range<usize>) -> Option<Rect<Px>> {
        self.look(|v, w, fx| v.ime_rect(r, w, fx))
    }
    fn offset_at(&mut self, p: Point<Px>) -> Option<usize> {
        self.look(|v, w, fx| v.ime_offset(p, w, fx))
    }
    fn apply(&mut self, edit: ImeEdit<'_>) {
        self.edit(|v, w, fx| v.ime_apply(edit, w, fx))
    }
    fn text_key(&mut self) -> Option<(u64, u64, bool)> {
        self.look(|v, w, _| v.with(w, |e, _| (e.id(), e.text_version, e.is_secret())))
    }
}

impl Edit {
    /// 输入法上屏、键入的一段。上屏就是组字结束（各平台的 commit / insertText 都是这个意思）
    pub(crate) fn type_text(&mut self, r: Option<Range<usize>>, new_text: &str) {
        let r = self.ime_target(r);
        let w = if self.many() { self.splice(r, new_text) } else { self.splice(r, &flatten_line(new_text)) };
        self.unmark();
        self.finish_edit(w.end);
        self.count_typed();
    }

    /// 输入法组字中的一段
    pub(crate) fn compose(&mut self, r: Option<Range<usize>>, new_text: &str, new_sel: Option<Range<usize>>) {
        let named = r.is_some();
        let r = self.ime_target(r);
        // 把已有的一段标成组字区（Android 的 setComposingRegion）：文字是从 ImeTarget::text 读回去的，密文读到的是圆点，不能写回去
        let new_text = if named && self.is_secret() { unmasked(&self.text, &r, new_text).to_owned() } else { new_text.to_owned() };
        // 拼音的分隔空格去掉（见 squeeze_preedit），选区随之左移；
        // 控制字符都是单个 UTF-16 码元，折成空格后 new_sel 的偏移不变
        let (new_text, new_sel) = if TOUCH { (new_text.as_str().into(), new_sel) } else { squeeze_preedit(&new_text, new_sel) };
        let w = if self.many() { self.splice_marked(r, &new_text) } else { self.splice_marked(r, &flatten_line(&new_text)) };
        let (start, end) = (w.start, w.end);
        let ws = &self.text[w];
        let (a, c) = new_sel.map_or((ws.len(), ws.len()), |s| (utf16_to_utf8_in_str(ws, s.start), utf16_to_utf8_in_str(ws, s.end)));
        self.set_selection_chars((start + a).min(end), (start + c).min(end));
    }
}
