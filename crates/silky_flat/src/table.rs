//! 一张平表的宿主状态、位置、图元与交互。每张表的事件由屏按行次序挂接。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use crate::ease::secs;
use crate::*;
use smallvec::SmallVec;

use crate::layout_types::*;
use crate::engine::{Cut, Engine, Hit, Piece, Words, SPILL};
use crate::frame::{DragPhase, Fire};
use crate::motion::{band, lift, GlyphPose, Lay};
use crate::text_fx::WordPose;
use crate::paints;
use crate::screen::{Children, HitRegion, KeyLayer, PaintInput, Placement};
use crate::style::{Ink, Type};
use crate::text::{At, Laid};
use crate::ui::Ui;

/// 一块平表界面：画的是世界 A 的一部分
pub struct FlatView<A: 'static> {
    id: u64,
    engine: Rc<RefCell<Engine<A>>>,
    view: Box<dyn Fn(&A, &mut Ui<A>)>,
    /// 每次写之前：调色板、字体、图标
    setup: fn(&mut Engine<A>, &A),
    cursor: Cell<CursorKind>,
    down: Cell<bool>,
    /// 每一帧写之前应用自己先走一步
    step: RefCell<Option<StepFn<A>>>,
    /// 占满给的地方（里面自己滚），不按内容定高
    fill: bool,
    clip_text: Cell<bool>,
    interpolate_text: bool,
    /// 写过至少一遍
    written: Cell<bool>,
    /// 世界没改也要照新的写一遍（见 rewrite）
    stale: Cell<bool>,
    repaint: Cell<bool>,
    mounts: RefCell<SmallVec<[std::rc::Weak<dyn Fn()>; 1]>>,
    /// 焦点在这一块里：按键、输入法归正在编辑的那一行（见 typing.rs）
    pub(crate) focus: FocusKey,
    /// 按内容定高地嵌在另一块里（见 Ui::view_fit）
    fit: Rc<Cell<Option<Fitted>>>,
    /// 整个窗口的焦点与按键（见 rule）
    keys: RefCell<Option<Keys<A>>>,
    /// 一直在编辑的（见 reside）
    pub(crate) resident: Cell<Option<u64>>,
    /// 正按着拖选
    pub(crate) selecting: Cell<bool>,
    /// 光标翻相位的定时、定在什么时候
    pub(crate) waker: RefCell<Option<Task<()>>>,
    pub(crate) woken: Cell<Option<f64>>,
}

/// 嵌着它的那一块、上次给的宽、量出来多高（伸缩途中没对齐到像素的有多高）
#[derive(Clone, Copy)]
pub(crate) struct Fitted {
    pub outer: TickHandle,
    pub avail: Room,
    pub tall: f32,
    pub exact: Option<f32>,
}

/// 没有被里面用掉的按键：返回 true 是用掉了，不再往外传
pub type KeyFn<A> = fn(&mut A, &KeyDown, &mut Fx<A>) -> bool;

struct Keys<A: 'static> {
    focus: Option<FocusKey>,
    inner: FocusKey,
    rule: Rc<Rule<A>>,
}

pub(crate) struct Rule<A: 'static> {
    run: KeyFn<A>,
}

impl<A: 'static> Rule<A> {
    /// 规则用掉了这个键时返回 true。放过去的按键不算改过世界
    pub(crate) fn key(&self, event: &KeyDown, pane: &mut Pane, rt: &mut Rt) -> bool {
        let took = rt.enter_still(Some(pane), |w, fx| (self.run)(w, event, fx)) == Some(true);
        if took {
            rt.touch();
        }
        took
    }
}

/// 应用自己走了一步（时钟、弹簧）之后
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Step {
    /// 表要重写
    pub rewrite: bool,
    /// 还要下一帧
    pub more: bool,
}

/// 应用自己的一步。第二个参数：这一帧只是因为上一帧还要下一帧（读过的都没变）
pub type StepFn<A> = Rc<dyn Fn(&mut A, bool, &mut Fx<A>) -> Step>;

/// 平表句柄，窗口根用 Screen 挂接，内表用 Ui::view 挂接。
pub type Flat<A> = Rc<FlatView<A>>;

impl<A: 'static> FlatView<A> {
    pub fn new(ts: &Arc<Typesetter>, setup: fn(&mut Engine<A>, &A), view: impl Fn(&A, &mut Ui<A>) + 'static) -> Flat<A> {
        Self::make(ts, setup, Box::new(view), false, false)
    }

    /// 占满给的地方：里面自己滚，字按会滚动的画
    pub fn filling(ts: &Arc<Typesetter>, setup: fn(&mut Engine<A>, &A), view: impl Fn(&A, &mut Ui<A>) + 'static) -> Flat<A> {
        Self::make(ts, setup, Box::new(view), true, false)
    }

    /// 占满给的地方；文字滚动时由着色器插值，只缓存一个竖直相位。
    pub fn filling_interpolated(ts: &Arc<Typesetter>, setup: fn(&mut Engine<A>, &A), view: impl Fn(&A, &mut Ui<A>) + 'static) -> Flat<A> {
        Self::make(ts, setup, Box::new(view), true, true)
    }

    fn make(ts: &Arc<Typesetter>, setup: fn(&mut Engine<A>, &A), view: Box<dyn Fn(&A, &mut Ui<A>)>, fill: bool, interpolate_text: bool) -> Flat<A> {
        thread_local! {
            static NEXT: Cell<u64> = const { Cell::new(1) };
        }
        Rc::new(FlatView {
            id: NEXT.replace(NEXT.get() + 1),
            engine: Rc::new(RefCell::new(Engine::new(ts.clone()))),
            view,
            setup,
            cursor: Cell::new(CursorKind::Arrow),
            down: Cell::new(false),
            step: RefCell::new(None),
            fill,
            clip_text: Cell::new(interpolate_text),
            interpolate_text,
            written: Cell::new(false),
            stale: Cell::new(false),
            repaint: Cell::new(false),
            mounts: RefCell::default(),
            focus: FocusKey::new(),
            fit: Rc::default(),
            keys: RefCell::new(None),
            resident: Cell::new(None),
            selecting: Cell::new(false),
            waker: RefCell::new(None),
            woken: Cell::new(None),
        })
    }

    fn text_phases(&self, pane: &Pane) -> bool {
        !self.interpolate_text && (self.fill || pane.text_phases())
    }

    fn with_text_phases<R>(&self, pane: &mut Pane, draw: impl FnOnce(&mut Pane) -> R) -> R {
        pane.with_text_phases_exact(self.text_phases(pane), draw)
    }

    /// 只在裁切区附近准备文字的位图。
    pub fn prepare_visible_text_only(&self) {
        self.clip_text.set(true);
    }

    /// 每一帧写之前应用自己先走一步（视图是只读的，逐帧推进的状态在这里走）
    pub fn stepping(&self, f: impl Fn(&mut A, bool, &mut Fx<A>) -> Step + 'static) {
        *self.step.borrow_mut() = Some(Rc::new(f));
    }

    /// 这一块是整个窗口：里面没用掉的按键交给 f。点在哪儿（没被里面拦下）焦点都归 focus（触屏上不给：点别处是收起软键盘）；
    /// inner 是另一个在这一块里的焦点，它拿着时里面谁都不在编辑
    pub fn rule(&self, focus: Option<FocusKey>, inner: FocusKey, f: KeyFn<A>) {
        *self.keys.borrow_mut() = Some(Keys { focus, inner, rule: Rc::new(Rule { run: f }) });
    }

    pub(crate) fn fit(&self) -> (Rc<RefCell<Engine<A>>>, Rc<Cell<Option<Fitted>>>) {
        (self.engine.clone(), self.fit.clone())
    }

    pub fn engine(&self) -> &Rc<RefCell<Engine<A>>> {
        &self.engine
    }

    /// 按内容定高地嵌着（Ui::view_fit）、正在伸缩：没对齐到像素的高度比排版用的高出多少（逻辑像素，可为负）。
    /// 外面按它补零头（见 Engine::unsnapped），同一块里别的东西要跟着它连续地走时读它；停着时为 0
    pub fn unsnapped_extra(&self) -> f32 {
        self.fit.get().and_then(|f| f.exact.map(|e| e - f.tall)).unwrap_or(0.0)
    }

    /// 下一帧照新的写一遍，世界不必改过：根准备算出来、只有这一块读的东西变了时用，别的表不跟着重写
    pub fn rewrite(&self) {
        if !self.stale.replace(true) { self.notify_mounts(); }
    }

    /// 在 stepping 中标记本表重新绘制，例如 Ui::draw 读取的共享颜色或缩放改变。
    /// 复用原来的布局、命中区域和绘制闭包。结构或闭包捕获的值改变时请用 rewrite。
    /// 与 rewrite 一样，不单独唤醒窗口。
    pub fn repaint(&self) {
        if !self.repaint.replace(true) { self.notify_mounts(); }
    }

    pub(crate) fn watch_mount(&self, notify: &Rc<dyn Fn()>) {
        let mut mounts = self.mounts.borrow_mut();
        mounts.retain(|m| m.strong_count() != 0);
        mounts.push(Rc::downgrade(notify));
    }

    fn notify_mounts(&self) {
        for notify in self.mounts.borrow().iter().filter_map(std::rc::Weak::upgrade) {
            notify();
        }
    }

    /// 隔了一阵没显示、又要显示了（见 Engine::restart）
    pub fn restart(&self) {
        self.engine.borrow_mut().restart();
    }

    /// 头一次要显示之前：先照此刻（还收着）的样子写一遍，之后打开的变化照常走动画
    pub fn prime(&self, w: &A) {
        if !self.written.replace(true) {
            self.write(secs(crate::now()), true, w);
            self.engine.borrow_mut().begun();
        }
    }

    /// 写一遍表
    fn write(&self, now: f64, instant: bool, w: &A) {
        let mut e = self.engine.borrow_mut();
        (self.setup)(&mut e, w);
        let view = &self.view;
        let _time = crate::profile::span(Some((std::any::type_name::<A>(), self.id)), crate::profile::Pass::Write);
        e.write(now, instant, |ui| view(w, ui));
    }

    /// 照运行时里的世界写一遍（世界正被拿着时不写）
    fn write_now(&self, now: f64, rt: &Rt) {
        if let Some(w) = rt.world::<A>() {
            self.write(now, false, w);
        }
    }
}

/// 屏上挂着的一块：屏经它写表、摆放、绘制、分发输入
pub(crate) struct TableView<A: 'static> {
    pub(crate) view: Flat<A>,
}

impl<A: 'static> Clone for TableView<A> {
    fn clone(&self) -> Self {
        Self { view: self.view.clone() }
    }
}

pub(crate) struct Placed {
    pub(crate) own_area: InputArea,
    children: Vec<(u32, TickHandle)>,
    sways: Vec<Sway>,
}

impl Placed {
    pub(crate) fn same_layout(&self, other: &Self) -> bool {
        self.sways.is_empty() && other.sways.is_empty() && self.own_area == other.own_area && self.children == other.children
    }
}

impl<A: 'static> TableView<A> {
    fn paint_nodes(&self, e: &mut Engine<A>, pane: &mut Pane) {
        if self.view.clip_text.get() {
            e.paint_visible_text(pane);
        } else {
            e.paint(pane);
            e.nodes();
        }
    }

    fn solve_table(&self, place: Placement, pane: &mut Pane, rt: &mut Rt, mut fits: impl FnMut(&mut Pane, &mut Rt)) {
        let now = secs(crate::now());
        let view = &self.view;
        let (engine, fill) = (view.engine.clone(), view.fill);
        let height = if fill { Room::Exact(Px(place.size.height)) } else { Room::Max };
        // 设备像素比这一帧变了（页面缩放），摆好之后又量出了要再写一遍的（消息的高度之类）：当帧就用上——应用再走一步、再写、再排一遍。
        // 不然这一帧画的是按估计排的，下一帧量出来再挪回去，缩放途中每帧都这样一跳一跳
        for round in 0..2 {
            // 按内容定高的先写好自己的表，排的时候才量得出
            for pass in 0..4 {
                fits(pane, rt);
                engine.borrow_mut().refit();
                let mut e = engine.borrow_mut();
                e.set_scale(pane.scale_factor(), view.text_phases(pane));
                e.set_glyph_zoom(pane.glyph_zoom());
                e.set_snap(pane.snap_by());
                e.solve(Size::new(Room::Exact(Px(place.size.width)), height));
                let stale = e.settle(place.rest, place.moved, false);
                if !stale {
                    self.paint_nodes(&mut e, pane);
                }
                // 读到的和排好的对不上、滚到了没建的行：再写一遍
                if !(stale || e.uncovered()) || pass == 3 {
                    if stale {
                        self.paint_nodes(&mut e, pane);
                    }
                    break;
                }
                drop(e);
                self.view.write_now(now, rt);
            }
            let redo = {
                let mut e = engine.borrow_mut();
                e.place_proses(pane);
                if e.unpainted() {
                    e.paint(pane);
                }
                e.tell_spots();
                e.take_rescaled() && round == 0
            };
            if !redo {
                break;
            }
            let step = self.view.step.borrow().clone();
            let Some(step) = step.and_then(|f| rt.enter_still(Some(pane), |w, fx| f(w, false, fx))) else { break };
            if step.more {
                pane.request_frame();
            }
            if !step.rewrite {
                break;
            }
            self.view.write_now(now, rt);
        }
    }

    fn fit_height(&self, pane: &mut Pane) {
        let view = &self.view;
        if let Some(f) = view.fit.get()
            && ({
                let mut e = view.engine.borrow_mut();
                e.solve(Size::new(f.avail, Room::Max)).height != f.tall || e.unsnapped().map(|s| s.height) != f.exact
            })
        {
            pane.tick(f.outer);
        }
    }

    /// 自己这一块的命中区域。
    fn own_area(&self, bounds: Rect<Px>, sub: &mut Children<'_, A>, pane: &Pane) -> InputArea {
        let area = pane.input_area(bounds);
        sub.region(HitRegion::Table(area));
        for (bounds, kind) in self.view.engine.borrow().drag_areas() {
            sub.region(HitRegion::Drag(pane.input_area(bounds), kind));
        }
        area
    }

    fn update_table(&self, pane: &mut Pane, rt: &mut Rt) -> bool {
        let now = secs(crate::now());
        let (engine, written) = {
            let v = &self.view;
            (v.engine.clone(), v.written.replace(true))
        };
        let active = self.view.focus.is_focused(pane) && pane.is_active();
        let stale = self.view.stale.take();
        let ticking = written && pane.only_ticking() && !stale;
        // 应用那一步改的是自己的状态：不当作读过它，也不通知谁
        let step = self.view.step.borrow().clone();
        let step = step.and_then(|f| rt.enter_still(Some(pane), |w, fx| f(w, ticking, fx)));
        if step.is_some_and(|s| s.more) {
            pane.request_frame();
        }
        let rewrite = {
            let mut e = engine.borrow_mut();
            e.keep_scale(pane.scale_factor());
            e.set_glyph_zoom(pane.glyph_zoom());
            e.set_snap(pane.snap_by());
            let r = e.set_active(active) | e.tick(now).rewrite | step.is_some_and(|s| s.rewrite);
            if e.moving() {
                pane.request_frame();
            }
            r
        };
        // 只是动画走了一帧：读过的都没变，表不用重写
        let wrote = !ticking || rewrite;
        if wrote {
            self.view.write_now(now, rt);
        }
        wrote
    }

    fn paint_table(&self, placed: &Placed, pieces: &[crate::engine::Piece], hovered: bool, pane: &mut Pane, rt: &mut Rt, sub: &mut Children<'_, A>) -> PaintInput<A> {
        let view = &self.view;
        let focus = view.focus;
        let mut keys = SmallVec::new();
        let mut default_focus = None;
        if view.resident.get().is_some() {
            if cfg!(any(target_os = "android", target_os = "ios")) {
                keys.push(KeyLayer::focus(focus));
            }
        } else if let Some(rule) = &*view.keys.borrow() {
            default_focus = rule.focus.clone();
            keys.push(KeyLayer::rule(rule.focus, rule.rule.clone()));
            keys.push(KeyLayer::focus(rule.inner));
        } else {
            keys.push(KeyLayer::edit(focus));
        }
        let cursor = view.cursor.get();
        let ime = self.paint_pieces(placed, pieces, hovered, pane, rt, sub);
        let outside = view.engine.borrow().has_outside();
        PaintInput { focus, keys, default_focus, cursor, ime, outside }
    }

    fn paint_pieces(&self, placed: &Placed, pieces: &[crate::engine::Piece], hovered: bool, pane: &mut Pane, rt: &mut Rt, sub: &mut Children<'_, A>) -> Option<Rect<Px>> {
        let Placed { own_area, children, sways } = placed;
        let tick = pane.tick_handle();
        let view = &self.view;
        let engine = view.engine.clone();
        let (layer, paths) = {
            let e = engine.borrow();
            let l = e.layer.clone();
            let paths = !l.borrow().paths.is_empty();
            (l, paths)
        };
        engine.borrow_mut().take_cues(pane);
        // 头一段之前也要把表头填好：只有自定义绘制的块也可能在动
        pane.draw_flat(&layer, 0..0, FlatAux::None);
        for p in pieces {
            match p.clone() {
                Piece::Insts(r) => pane.draw_flat(&layer, r, if paths { FlatAux::Paths } else { FlatAux::None }),
                Piece::Draw(i) => {
                    let drawn = {
                        let e = engine.borrow();
                        let (at, opacity, clip) = e.drawn(i as usize);
                        let f = e.frame();
                        let far = f.sweeps.is_empty() && clip.is_some_and(|c| !c.bounds.intersects(&at.bounds.inset(Px(-SPILL))));
                        (opacity > 0.0 && !far).then(|| {
                            let (chain, clip) = swept(&e, sways, i, clip);
                            (
                                at,
                                f.draws[f.rows[i as usize].draw_index()].clone(),
                                opacity,
                                e.part(i as usize),
                                e.now_at(i as usize).3,
                                chain,
                                clip,
                                e.seats(i as usize),
                            )
                        })
                    };
                    if let Some((mut at, draw, opacity, part, blur, chain, clip, seats)) = drawn {
                        let off = chain.iter().fold(Point::default(), |o, c| o + sways[c.0].offset());
                        (at.bounds, at.exact) = (at.bounds + off, at.exact + off);
                        paint_swept(sways, &chain, pane, &mut |pane| {
                            with(pane, opacity, clip, |pane| view.with_text_phases(pane, |pane| off_grid(pane, part, |pane| pane.with_text_blur((blur > 0.05).then_some(blur), |pane| {
                                let _time = crate::profile::span(None, crate::profile::Pass::Draw);
                                draw(&at, &seats, pane);
                            }))));
                        });
                    }
                }
                Piece::Prose(i) => {
                    let (b, opacity, clip, blur, part, placed) = {
                        let e = engine.borrow();
                        let (b, opacity, clip, blur) = e.now_at(i as usize);
                        let f = e.frame();
                        let p = &f.proses[(f.rows[i as usize].extra >> 32) as usize];
                        let placed = p.placed.take().map(|x| (p.text.borrow().clone(), x));
                        (Rect::new(b.at(), e.exact_size(i as usize)), opacity, clip, blur, e.part(i as usize), placed)
                    };
                    // 看不见的也走一遍：它登记的、汇总的外面等着
                    let Some((mut text, mut placed)) = placed else { continue };
                    let draw = |pane: &mut Pane| with(pane, opacity, clip, |pane| view.with_text_phases(pane, |pane| off_grid(pane, part, |pane| text.draw(b, &mut placed, pane))));
                    pane.with_text_blur((blur > 0.05).then_some(blur), draw);
                }
                Piece::Embedded(i) => {
                    if let Some(&(_, id)) = children.iter().find(|g| g.0 == i) {
                        let (opacity, part, chain, clip) = {
                            let e = engine.borrow();
                            let (_, opacity, clip, _) = e.now_at(i as usize);
                            let part = e.part(i as usize);
                            let (chain, clip) = swept(&e, sways, i, clip);
                            (opacity, part, chain, clip)
                        };
                        paint_swept(sways, &chain, pane, &mut |pane| {
                            with(pane, opacity, clip, |pane| view.with_text_phases(pane, |pane| off_grid(pane, part, |pane| sub.paint(id, pane, rt))));
                        });
                    }
                }
                Piece::Blurred(i) | Piece::Swap(i) => {
                    let e = engine.borrow();
                    let (b, opacity, clip, blur) = e.now_at(i as usize);
                    // 同 Prose：字形带着离整像素的零头连续地走，不然框在滑、字一格一格地跳
                    if opacity > 0.0 && let Some(w) = e.words(i as usize) {
                        let part = e.part(i as usize);
                        with(pane, opacity, clip, |pane| view.with_text_phases(pane, |pane| off_grid(pane, part, |pane| words(pane, &w, b, blur, e.now))));
                    }
                }
            }
        }
        // 内容在光标底下挪了、换了：悬停跟上。滚着的时候不跟，停下来再看
        let mouse = pane.pointer();
        let at = (hovered && own_area.on_screen(pane).contains(&mouse)).then(|| device(mouse, pane));
        let (stale_hover, raw_ime, wake, moving) = {
            let e = engine.borrow();
            (!e.scrolling() && e.hover_stale(at), e.typing_at(), e.wake(), e.moving())
        };
        if stale_hover {
            let hit = engine.borrow_mut().hover(at, secs(crate::now()));
            if !hit.fires.is_empty() || hit.cursor != self.view.cursor.get() {
                let view = self.view.clone();
                pane.defer_after_paint(move |pane, rt| {
                    apply(&view, tick, hit, pane, rt);
                });
            }
        }
        let ime = raw_ime.filter(|_| self.view.focus.is_focused(pane));
        if self.view.woken.replace(wake) != wake {
            let view = self.view.clone();
            pane.defer_after_paint(move |_, rt| crate::typing::sleep_until(&view, wake, tick, rt));
        }
        if moving {
            pane.request_frame();
        }
        ime
    }
}

impl<A: 'static> TableView<A> {
    pub(crate) fn key(&self) -> u64 {
        self.view.id
    }

    pub(crate) fn profile_tag(&self) -> crate::profile::TableTag {
        (std::any::type_name::<A>(), self.key())
    }

    pub(crate) fn has_step(&self) -> bool {
        self.view.step.borrow().is_some()
    }

    pub(crate) fn repaint_pending(&self) -> bool {
        self.view.repaint.get()
    }

    pub(crate) fn take_repaint(&self) -> bool {
        self.view.repaint.take()
    }

    pub(crate) fn stale(&self) -> bool {
        self.view.stale.get()
    }

    pub(crate) fn prepare(&self, pane: &mut Pane, rt: &mut Rt) -> bool {
        let wrote = self.update_table(pane, rt);
        self.fit_height(pane);
        wrote
    }

    pub(crate) fn needs_place(&self) -> bool {
        self.view.engine.borrow().needs_place()
    }

    pub(crate) fn paint_state(&self) -> (SmallVec<[crate::engine::Piece; 8]>, bool, bool) {
        let e = self.view.engine.borrow();
        let pieces = e.pieces();
        let paths = !e.layer.borrow().paths.is_empty();
        let dynamic = pieces.iter().any(|p| !matches!(p, crate::engine::Piece::Insts(_) | crate::engine::Piece::Embedded(_)))
            || e.has_cues()
            || e.hover_due()
            || e.typing_at().is_some();
        (pieces, paths, dynamic)
    }

    pub(crate) fn placement(&self, outer: Placement) -> Placement {
        let view = &self.view;
        if view.fill {
            return outer;
        }
        let width = Room::Exact(Px(outer.size.width));
        let height = view.engine.borrow_mut().solve(Size::new(width, Room::Max)).height;
        Placement { size: Size::new(outer.size.width, height), ..outer }
    }

    pub(crate) fn place(&self, place: Placement, sub: &mut Children<'_, A>, pane: &mut Pane, rt: &mut Rt) -> Placed {
        let engine = self.view.engine.clone();
        let off = place.offset;
        let place = Placement {
            moved: Point::new(place.moved.x + f64::from(off.x.0), place.moved.y + f64::from(off.y.0)),
            ..place
        };
        self.solve_table(place, pane, rt, |pane, rt| {
            let fits: SmallVec<[_; 2]> = {
                let e = engine.borrow();
                let f = e.frame();
                f.fits.iter().map(|fit| {
                    let row = &f.rows[fit.row as usize];
                    (row.id, f.tables[row.extra as usize].clone(), fit.tell.clone())
                }).collect()
            };
            let outer = pane.tick_handle();
            for (row, table, tell) in fits {
                tell(outer);
                sub.fit(row, table, pane, rt);
            }
        });
        let sways = open_sways(&engine.borrow(), secs(crate::now()), pane);
        let rows: Vec<_> = {
            let e = engine.borrow();
            let f = e.frame();
            e.embedded().map(|i| {
                let row = &f.rows[i as usize];
                (i, row.id, f.tables[row.extra as usize].clone())
            }).collect()
        };
        let blockers = engine.borrow().blockers();
        let mut walls = blockers.iter().peekable();
        let bounds = pane.snap_placement(place.rest, place.moved, place.size);
        let mut mine = None;
        let mut wall_up_to = |i: u32, sub: &mut Children<'_, A>, pane: &mut Pane| {
            while let Some((row, area)) = walls.next_if(|w| w.0 < i) {
                let chain = engine.borrow().frame().swept(*row);
                in_sways(&sways, &chain, pane, &mut |pane| {
                    sub.region(HitRegion::Wall(pane.input_area(*area)));
                });
            }
            if walls.peek().is_none() && mine.is_none() {
                mine = Some(self.own_area(bounds, sub, pane));
            }
        };
        let mut children = Vec::with_capacity(rows.len());
        for (i, row, table) in rows {
            wall_up_to(i, sub, pane);
            let (rest, moved, size) = engine.borrow().exact(i as usize);
            let moved = Point::new(moved.x - f64::from(off.x.0), moved.y - f64::from(off.y.0));
            let part = engine.borrow().part(i as usize);
            let chain = engine.borrow().frame().swept(i);
            let offset = chain.iter().fold(off, |offset, &layer| offset + sways[layer].offset());
            in_sways(&sways, &chain, pane, &mut |pane| {
                self.view.with_text_phases(pane, |pane| {
                    off_grid(pane, part, |pane| {
                        let id = sub.place(row, table.clone(), Placement { rest, moved, size, offset }, pane, rt);
                        children.push((i, id));
                    });
                });
            });
        }
        wall_up_to(u32::MAX, sub, pane);
        Placed { own_area: mine.expect("表的命中区域已保存"), children, sways }
    }

    pub(crate) fn paint(&self, placed: &Placed, pieces: &[crate::engine::Piece], replace: bool, hovered: bool, sub: &mut Children<'_, A>, pane: &mut Pane, rt: &mut Rt) -> PaintInput<A> {
        if replace {
            self.view.engine.borrow_mut().place_proses(pane);
        }
        self.paint_table(placed, pieces, hovered, pane, rt, sub)
    }

    /// 由外往里先看一遍指针事件：点在外面、拖动、抬起。返回有没有拦下，与抬起时等着跑的
    pub(crate) fn capture_pointer(&self, event: &RawInput, hit: bool, tick: TickHandle, pane: &mut Pane, rt: &mut Rt) -> (bool, Option<Released<A>>) {
        let view = &self.view;
        let mut taken = false;
        match event {
            RawInput::PointerDown(e) => {
                let engine = view.engine.clone();
                let fires = engine.borrow().outside(device(e.at, pane));
                for fire in fires {
                    taken |= run(fire, pane, rt);
                }
            }
            RawInput::PointerMove(e) => {
                if e.held != Some(Button::Left) && view.down.replace(false) {
                    view.engine.borrow_mut().release_at(None, secs(crate::now()));
                    pane.tick(tick);
                }
                if view.selecting.get() {
                    rt.enter(Some(pane), |w, fx| view.drag_select(e, w, fx));
                }
                if view.engine.borrow().dragging() {
                    // 也处理在窗口外松开、没有抬起事件的情况。
                    let phase = if e.held == Some(Button::Left) { DragPhase::Move } else { DragPhase::End };
                    let engine = view.engine.clone();
                    let fire = engine.borrow_mut().drag(device(e.at, pane), phase);
                    if let Some(fire) = fire {
                        taken |= run(fire, pane, rt);
                    }
                }
            }
            RawInput::PointerUp(e) if e.button == Button::Left => {
                view.selecting.set(false);
                if view.down.replace(false) {
                    let p = hit.then(|| device(e.at, pane));
                    let engine = view.engine.clone();
                    let dragged = engine.borrow_mut().drag(device(e.at, pane), DragPhase::End);
                    let clicked = engine.borrow_mut().release_at(p, secs(crate::now()));
                    pane.tick(tick);
                    if dragged.is_some() || clicked.is_some() {
                        return (false, Some(Released { dragged, clicked }));
                    }
                }
            }
            _ => {}
        }
        (taken, None)
    }

    /// 由里往外再看一遍：悬停、按下、滚轮。返回有没有拦下
    pub(crate) fn bubble_pointer(&self, event: &RawInput, hit: bool, tick: TickHandle, paint: &PaintInput<A>, pane: &mut Pane, rt: &mut Rt) -> bool {
        let view = &self.view;
        match event {
            RawInput::PointerMove(e) => hover(view, tick, hit.then_some(e.at), pane, rt),
            RawInput::PointerDown(e) if hit => {
                let mut taken = false;
                if e.button == Button::Left {
                    taken = self.press(e, tick, pane, rt);
                } else if e.button == Button::Right {
                    let engine = view.engine.clone();
                    let fire = engine.borrow_mut().context(device(e.at, pane), secs(crate::now()));
                    if let Some(fire) = fire {
                        run(fire, pane, rt);
                        taken = true;
                    }
                }
                if !taken && let Some(focus) = &paint.default_focus {
                    pane.focus_unless_held(focus);
                }
                taken
            }
            RawInput::Wheel(e) if hit => {
                let (took, fire) = view.engine.borrow().wheel(device(e.at, pane), e);
                if took {
                    pane.tick(tick);
                }
                let stopped = fire.is_some_and(|fire| run(fire, pane, rt));
                took || stopped
            }
            _ => false,
        }
    }

    /// 正在编辑的那一行用掉了这个键时返回 true。组字中的按键这一块不动，也不拦着外面的规则
    pub(crate) fn edit_key(&self, e: &KeyDown, pane: &mut Pane, app: &mut Rt) -> bool {
        let took = app.enter_still(Some(pane), |w, fx| !self.view.composing(w) && self.view.key(e, w, fx)) == Some(true);
        if took {
            app.touch();
        }
        took
    }

    /// 按着没放：按下了、在拖、在拖选。挪动、抬起要先问它
    pub(crate) fn holds(&self) -> bool {
        let view = &self.view;
        view.down.get() || view.selecting.get() || view.engine.borrow().dragging()
    }

    /// 光标在不在这张表里（上次看悬停时）
    pub(crate) fn pointer_in(&self) -> bool {
        self.view.engine.borrow().pointer_in()
    }

    /// 焦点离开这一块时要告诉谁（见 blur）
    pub(crate) fn blur_target(&self) -> std::rc::Weak<FlatView<A>> {
        Rc::downgrade(&self.view)
    }

    pub(crate) fn with_ime(&self, bounds: Rect<Px>, pane: &mut Pane, app: &mut Rt, f: &mut dyn FnMut(&mut dyn ImeTarget)) {
        crate::typing::with_ime(&self.view, bounds, pane, app, f);
    }
}

/// 抬起时要跑的：等各块都按下面的顺序看过这次抬起，再由里往外跑
pub(crate) struct Released<A: 'static> {
    dragged: Option<Fire<A>>,
    clicked: Option<Fire<A>>,
}

impl<A: 'static> Released<A> {
    /// 返回有没有拦下
    pub(crate) fn run(self, pane: &mut Pane, app: &mut Rt) -> bool {
        let Self { dragged, clicked } = self;
        let mut taken = false;
        for fire in dragged.into_iter().chain(clicked) {
            taken |= run(fire, pane, app);
        }
        taken
    }
}

/// 焦点离开了 view 那一块
pub(crate) fn blur<A: 'static>(view: &std::rc::Weak<FlatView<A>>, pane: &mut Pane, app: &mut Rt) {
    if let Some(view) = view.upgrade() {
        app.enter(Some(pane), |w, fx| view.edit_focus(None, w, fx));
    }
}

/// 打开各层曲线：外面的在前
fn open_sways<A: 'static>(e: &Engine<A>, now: f64, pane: &mut Pane) -> Vec<Sway> {
    let mut out: Vec<Sway> = Vec::new();
    for (k, s) in e.sweeps().iter().enumerate() {
        debug_assert!(e.frame().only_drawn(s.row), "按曲线走的一块里只能是自己画的与内嵌的");
        let outer: SmallVec<[usize; 4]> = e.frame().swept(s.row).into_iter().filter(|j| *j != k).collect();
        let motion = s.motion.after(now - s.born);
        let mut made = None;
        in_sways(&out, &outer, pane, &mut |pane| made = Some(Sway::open(motion.clone(), pane)));
        out.extend(made);
    }
    out
}

/// 在 chain 这几层曲线里摆放
fn in_sways(sways: &[Sway], chain: &[usize], pane: &mut Pane, f: &mut dyn FnMut(&mut Pane)) {
    match chain {
        [] => f(pane),
        [k, rest @ ..] => sways[*k].place_in(pane, |pane| in_sways(sways, rest, pane, f)),
    }
}

/// 一层曲线、进它之前裁在哪
type Level = (usize, Option<Cut>);

/// 第 i 行在哪几层曲线里，最里面那一层里面再裁在哪。曲线外面的裁切不跟着走，里面的跟着走
fn swept<A: 'static>(e: &Engine<A>, sways: &[Sway], i: u32, clip: Option<Cut>) -> (SmallVec<[Level; 2]>, Option<Cut>) {
    let mut out: SmallVec<[Level; 2]> = SmallVec::new();
    let chain = e.frame().swept(i);
    let (mut at, mut off) = (None, Point::default());
    // 与外面那一层的裁切是同一个：在外面已经裁过了
    let inner = |row: u32, cut: Option<Cut>, at: &mut Option<u32>, off: Point<Px>| {
        let id = e.clip_of(row as usize);
        let same = at.replace(id) == Some(id);
        cut.filter(|_| !same).map(|c| Cut { bounds: Rect::new(c.bounds.at() + off, c.bounds.size()), ..c })
    };
    for k in chain {
        let row = e.sweeps()[k].row;
        let cut = e.now_at(row as usize).2;
        out.push((k, inner(row, cut, &mut at, off)));
        off = off + sways[k].offset();
    }
    let clip = inner(i, clip, &mut at, off);
    (out, clip)
}

fn paint_swept(sways: &[Sway], chain: &[Level], pane: &mut Pane, f: &mut dyn FnMut(&mut Pane)) {
    match chain {
        [] => f(pane),
        [(k, cut), rest @ ..] => with(pane, 1.0, *cut, |pane| sways[*k].draw_in(pane, |pane| paint_swept(sways, rest, pane, f))),
    }
}

/// 在不透明度、裁切区里画
fn with(pane: &mut Pane, opacity: f32, clip: Option<Cut>, f: impl FnOnce(&mut Pane)) {
    pane.with_opacity(opacity, |pane| match clip {
        Some(c) => pane.with_clip(c.bounds, |pane| match c.edge {
            [a, b, x, y] if b > a || y > x => pane.with_soft_edges((a, b), (x, y), f),
            _ => f(pane),
        }),
        None => f(pane),
    });
}

/// 里面的内容此刻离整像素差着 part（滚动、动画途中）：自己对齐到像素的东西按静止的位置对齐，跟着连续地走
fn off_grid<R>(pane: &mut Pane, part: Point<Px>, f: impl FnOnce(&mut Pane) -> R) -> R {
    pane.with_motion_x(part.x, |pane| pane.with_glyph_shift(part.y, f))
}

/// 画一段正在换的字，或模糊着的字（入场途中）
fn words(pane: &mut Pane, w: &Words<'_>, b: Rect<Px>, blur: f32, now: f64) {
    let fs = w.ty.size;
    let span = b.width.0.max(1.0);
    let shine = w.shimmer.map(|s| s.at(now)).filter(|(k, ..)| *k > 0.001);
    let tint = |c: Hsl, x: f32| match shine {
        Some((k, center, half)) => crate::fx::mix_color(c, Hsl { a: c.a, ..lift(c) }, band((x / span).clamp(0.0, 1.0), center, half) * k),
        None => c,
    };
    // 按阅读顺序排在第几个字号宽：上面一行整行排完才轮到下一行（加载波，见 text_fx.rs）
    let lh = w.ty.line_height().max(1.0);
    let line = |pane: &mut Pane, laid: &Laid, t: &Type, inks: &[(u32, Ink)], color: &dyn Fn(Ink) -> Hsl, pose: &dyn Fn(f32, f32) -> GlyphPose| {
        laid.glyphs(t.into(), inks, b.width.0, |g| {
            let order = ((g.y / lh).floor().max(0.0) * span + g.x) / fs.max(1.0);
            let Some(p) = pose((g.x / span).clamp(0.0, 1.0), order) else { return };
            glyph(pane, &g, b.at(), fs, tint(color(g.ink), g.x), p, blur);
        });
    };
    if let Some(s) = w.swap {
        for o in &s.old {
            let laid = match o.lay {
                Lay::Fit(x) if x > 0.0 => o.shaped.fit(x, w.te),
                Lay::Fit(_) => o.shaped.fit(w.width, w.te),
                Lay::Wrap(x) => o.shaped.laid(x, w.te),
            };
            line(pane, &laid, o.ty, &o.shaped.inks, &|_| o.ink, &|f, _| o.pose(now, f, fs));
        }
    }
    let laid = match w.swap {
        Some(s) if s.resize.is_some() => w.shaped.laid(s.wrap, w.te),
        _ => w.shaped.fit(w.width, w.te),
    };
    let color = |i: Ink| {
        if w.own {
            w.shown.ink
        } else {
            paints::color(w.palette, if w.row_ink != Ink::NONE { w.row_ink } else { i })
        }
    };
    line(pane, &laid, w.ty, &w.shaped.inks, &color, &|f, order| w.swap.map_or(Some(WordPose::REST), |s| s.enter_pose(now, f, order, fs)));
}

/// 一个运动中的字形：落定时与普通的字逐像素一致。缩放绕字形原点，挪动、缩放都在字形块里做（draw_glyph_moving）
#[allow(clippy::too_many_arguments)]
fn glyph(pane: &mut Pane, g: &At, o: Point<Px>, fs: f32, color: Hsl, p: WordPose, blur: f32) {
    if p.alpha <= 0.004 {
        return;
    }
    let at = Point::new(o.x + Px(g.x), o.y + Px(g.y));
    let sigma = p.sigma.max(blur);
    let still = WordPose { sigma, ..p }.is_rest(pane.scale_factor());
    let blur = SpriteBlur { sigma: Point::new(Px(sigma), Px(sigma)), gain: 1.0, fade: None };
    let offset = Point::new(Px(p.dx), Px(p.dy));
    let glyph = Glyph { font: g.font, id: g.glyph, size: Px(fs), ink: None };
    if g.emoji {
        pane.with_opacity(p.alpha, |pane| {
            if still {
                pane.draw_glyph(at, glyph)
            } else {
                pane.draw_glyph_moving(at, offset, p.scale, glyph, blur)
            }
        })
    } else if color.a > 0.0 {
        if still {
            pane.draw_glyph(at, Glyph { ink: Some(color), ..glyph })
        } else {
            pane.draw_glyph_moving(at, offset, p.scale, Glyph { ink: Some(color.mul_alpha(p.alpha)), ..glyph }, blur)
        }
    }
}

impl<A: 'static> TableView<A> {
    /// 按下：返回有没有拦下（留着焦点的、编辑框、挡住下面的，或事件里拦了）
    fn press(&self, e: &PointerDown, tick: TickHandle, pane: &mut Pane, rt: &mut Rt) -> bool {
        let view = &self.view;
        let engine = view.engine.clone();
        let (hit, fire) = engine.borrow_mut().press(device(e.at, pane), secs(crate::now()));
        view.down.set(hit);
        let mut taken = false;
        if engine.borrow().keeps_focus() {
            pane.hold_focus();
            taken = true;
        }
        let down = engine.borrow().downed();
        if let Some(fire) = down {
            taken |= run(fire, pane, rt);
        }
        let edit = engine.borrow().edit_under();
        if let Some((id, text)) = edit {
            rt.enter(Some(pane), |w, fx| if text { view.press_edit(id, e, w, fx) } else { view.take_focus(id, w, fx) });
            taken = true;
        }
        if let Some(fire) = fire {
            taken |= run(fire, pane, rt);
        }
        pane.tick(tick);
        taken || engine.borrow().blocked()
    }
}

fn device(p: Point<Px>, pane: &Pane) -> Point<f32> {
    let s = pane.scale_factor();
    Point::new(p.x.0 * s, p.y.0 * s)
}

/// 光标在 at：悬停变了的跑事件、重画
fn hover<A: 'static>(view: &Flat<A>, tick: TickHandle, at: Option<Point<Px>>, pane: &mut Pane, rt: &mut Rt) -> bool {
    let p = at.map(|p| device(p, pane));
    let engine = view.engine.clone();
    let hit = engine.borrow_mut().hover(p, secs(crate::now()));
    apply(view, tick, hit, pane, rt)
}

/// 悬停变了：换光标、跑事件、重画。返回事件里有没有拦下
fn apply<A: 'static>(view: &Flat<A>, tick: TickHandle, hit: Hit<A>, pane: &mut Pane, rt: &mut Rt) -> bool {
    let turned = view.cursor.replace(hit.cursor) != hit.cursor;
    let mut taken = false;
    for f in hit.fires {
        taken |= run(f, pane, rt);
    }
    if hit.changed || turned {
        pane.tick(tick);
    }
    taken
}

/// 跑一个事件，未指定局部更新时算改过世界。返回它有没有拦下正在派发的事件（[`Fx::stop`]）
fn run<A: 'static>(f: Fire<A>, pane: &mut Pane, rt: &mut Rt) -> bool {
    let Some((local, taken)) = rt.enter_taking(Some(pane), |w, fx| {
        f.run(w, fx);
        fx.local
    }) else { return false };
    if !local { rt.touch(); }
    taken
}
