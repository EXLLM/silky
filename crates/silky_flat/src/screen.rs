//! 屏保存窗口里每张表的绘制产物、依赖与嵌入位置。窗口负责时钟、平台输入和提交场景。

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use smallvec::SmallVec;

use crate::renderer::profile::{Lap, Phase};
use crate::*;

use crate::table::{FlatView, Placed, Released, Rule, TableView};
use crate::{FastMap, Flat};

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Placement {
    pub rest: Point<f64>,
    pub moved: Point<f64>,
    pub size: Size<f32>,
    pub offset: Point<Px>,
}

/// 窗口级指针监听（[`Screen::input_hook`]）看过一个事件之后
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hooked {
    /// 没动世界，事件接着交给各张表
    Pass,
    /// 改了世界，事件接着交给各张表
    Changed,
    /// 改了世界，事件到此为止
    Taken,
}

impl Hooked {
    pub fn changed(changed: bool) -> Self {
        if changed { Self::Changed } else { Self::Pass }
    }
}

/// 窗口经它驱动屏：要不要帧、更新与绘制，输入、悬停、焦点与输入法。
/// 窗口不随世界的类型变，屏随它变：这是两者之间唯一的一处擦除
pub(crate) trait Drive {
    fn needs_frame(&self) -> bool;
    fn needs_surface(&self, id: TickHandle) -> bool;
    fn frame(&mut self, full: bool, pane: &mut Pane, app: &mut Rt);
    fn event(&mut self, event: &RawInput, pane: &mut Pane, app: &mut Rt) -> bool;
    fn rehover(&mut self, pane: &Pane) -> (CursorKind, bool);
    fn touch_target(&self, at: Point<Px>, accept: &dyn Fn(TouchDrag) -> bool, pane: &Pane) -> bool;
    fn focus_changed(&mut self, pane: &mut Pane, app: &mut Rt);
    fn has_input(&self, focus: FocusKey) -> bool;
    fn with_ime(&mut self, pane: &mut Pane, app: &mut Rt, f: &mut dyn FnMut(&mut dyn ImeTarget));
    fn images_uploaded(&mut self);
}

#[derive(Clone, Copy)]
pub(crate) enum HitRegion {
    Table(InputArea),
    Wall(InputArea),
    Drag(InputArea, TouchDrag),
}

impl HitRegion {
    fn area(self) -> InputArea {
        match self {
            Self::Table(area) | Self::Wall(area) | Self::Drag(area, _) => area,
        }
    }
}

pub(crate) struct PaintInput<A: 'static> {
    pub focus: FocusKey,
    pub keys: SmallVec<[KeyLayer<A>; 2]>,
    pub default_focus: Option<FocusKey>,
    pub cursor: CursorKind,
    pub ime: Option<Rect<Px>>,
    /// 登记了点在外面的事件
    pub outside: bool,
}

pub(crate) struct KeyLayer<A: 'static> {
    focus: Option<FocusKey>,
    key: Option<KeyAction<A>>,
}

impl<A: 'static> Clone for KeyLayer<A> {
    fn clone(&self) -> Self {
        Self { focus: self.focus, key: self.key.clone() }
    }
}

impl<A: 'static> KeyLayer<A> {
    pub(crate) fn focus(id: FocusKey) -> Self {
        Self { focus: Some(id), key: None }
    }

    pub(crate) fn edit(id: FocusKey) -> Self {
        Self { focus: Some(id), key: Some(KeyAction::Edit) }
    }

    pub(crate) fn rule(focus: Option<FocusKey>, rule: Rc<Rule<A>>) -> Self {
        Self { focus, key: Some(KeyAction::Rule(rule)) }
    }
}

enum KeyAction<A: 'static> {
    Edit,
    Rule(Rc<Rule<A>>),
}

impl<A: 'static> Clone for KeyAction<A> {
    fn clone(&self) -> Self {
        match self {
            Self::Edit => Self::Edit,
            Self::Rule(rule) => Self::Rule(rule.clone()),
        }
    }
}

#[derive(Clone, Copy)]
struct KeyAt(TickHandle, usize);

#[derive(Default)]
struct InputFrame {
    hit_order: Vec<(TickHandle, Range<usize>)>,
    /// 各张表，按画的先后
    paint_order: Vec<TickHandle>,
    /// 其中登记了点在外面的事件的
    outside: Vec<TickHandle>,
    key_targets: FastMap<FocusKey, KeyAt>,
    ime: Option<(FocusKey, TickHandle, Rect<Px>)>,
}

impl InputFrame {
    fn clear_emit(&mut self) {
        self.paint_order.clear();
        self.outside.clear();
        self.key_targets.clear();
        self.ime = None;
    }

    fn clear(&mut self) {
        self.hit_order.clear();
        self.paint_order.clear();
        self.outside.clear();
        self.key_targets.clear();
        self.ime = None;
    }
}

type FocusPath<A> = SmallVec<[(FocusKey, Option<std::rc::Weak<FlatView<A>>>); 8]>;
type InputHook = Box<dyn Fn(&RawInput, &mut Pane, &mut Rt) -> bool>;


struct Child {
    id: TickHandle,
    regions: usize,
    scope: PaintScope,
    at: Option<Placement>,
}

type Pending = Rc<RefCell<FastMap<u64, ()>>>;

struct Mounted<A: 'static> {
    // 挂载销毁时回调一起失效。FlatView 只持有弱引用。
    _notify: Rc<dyn Fn()>,
    table: TableView<A>,
    out: Surface,
    /// 写表时世界的代数
    seen: u64,
    drawn: u64,
    visible: u64,
    depth: u32,
    dirty: bool,
    wrote: bool,
    hover: bool,
    need_place: bool,
    need_paint: bool,
    at: Option<Placement>,
    pre_scope: Option<PaintScope>,
    paint_scope: Option<PaintScope>,
    placed: Option<Placed>,
    last_pieces: SmallVec<[crate::engine::Piece; 8]>,
    last_paths: bool,
    parent: Option<TickHandle>,
    regions: Vec<HitRegion>,
    input: Option<PaintInput<A>>,
    fits: Vec<TickHandle>,
    placed_children: Vec<Child>,
    painted_children: Vec<Child>,
    /// 上一帧画出来的样子（只在离屏计量时记，见 profile::painted）
    picture: Option<u64>,
}

impl<A: 'static> Mounted<A> {
    fn new(table: TableView<A>, id: TickHandle, depth: u32, parent: Option<TickHandle>, pending: &Pending) -> Self {
        let queue = pending.clone();
        let notify: Rc<dyn Fn()> = Rc::new(move || { queue.borrow_mut().insert(id.number(), ()); });
        table.view.watch_mount(&notify);
        Self {
            _notify: notify,
            table, out: Surface::new(id), seen: 0,
            drawn: 0, visible: 0, depth, dirty: true, wrote: true, hover: false, need_place: true, need_paint: true, at: None,
            pre_scope: None, paint_scope: None, placed: None, last_pieces: SmallVec::new(), last_paths: false, parent, regions: Vec::new(), input: None, fits: Vec::new(), placed_children: Vec::new(), painted_children: Vec::new(),
            picture: None,
        }
    }

    /// 写过之后世界改过，或这张表自己要重写
    fn changed(&self) -> bool {
        self.seen != crate::run::epoch() || self.table.stale()
    }

    fn urgent(&self) -> bool {
        self.dirty || self.hover || self.out.needs_frame() || self.table.repaint_pending() || self.changed()
    }
}

type Prepare = Box<dyn Fn(&mut Pane, &mut Rt)>;

struct RootPrepare {
    run: Prepare,
    out: Surface,
    seen: u64,
}

/// 一个窗口的一组平表。
pub struct Screen<A: 'static> {
    root: TickHandle,
    tables: FastMap<u64, Rc<RefCell<Mounted<A>>>>,
    order: Vec<(u32, u64)>,
    order_dirty: bool,
    pending: Pending,
    epoch: u64,
    top: Option<RootPrepare>,
    hook: Option<InputHook>,
    input: InputFrame,
    hovered: SmallVec<[TickHandle; 8]>,
    /// 按着没放的表（见 TableView::holds），按画的先后：挪动、抬起先给它们
    held: SmallVec<[TickHandle; 2]>,
    notified_focus: FocusPath<A>,
    frame: u64,
}

impl<A: 'static> Screen<A> {
    pub fn new(flat: Flat<A>) -> Self {
        let root = TickHandle::for_surface(2);
        let table = TableView { view: flat };
        let mut tables = FastMap::default();
        let pending = Pending::default();
        tables.insert(root.number(), Rc::new(RefCell::new(Mounted::new(table, root, 0, None, &pending))));
        Self { root, tables, pending, epoch: 0, order: Vec::new(), order_dirty: true, top: None, hook: None, input: InputFrame::default(), hovered: SmallVec::new(), held: SmallVec::new(), notified_focus: SmallVec::new(), frame: 0 }
    }

    /// 根视图需要在写表前推进应用自己的状态时，在这里登记。世界改过后的下一帧跑；返回 true 是它又改了别的表要读的，各张表照新的写。
    /// 只有它自己算出来、某几张表才读的（窗口根的摆放），交给那几张表的 FlatView::rewrite，不必返回 true
    pub fn preparing(mut self, prepare: fn(&mut A, &mut Fx<A>) -> bool) -> Self {
        let run = Box::new(move |pane: &mut Pane, rt: &mut Rt| {
            if rt.enter_still(Some(pane), prepare) == Some(true) {
                rt.touch();
            }
        });
        self.top = Some(RootPrepare { run, out: Surface::new(TickHandle::for_surface(1)), seen: 0 });
        self
    }

    /// 每个指针事件先过一遍 hook（表之前），见 [`Hooked`]
    pub fn input_hook(mut self, hook: impl Fn(&RawInput, &mut A, &mut Fx<A>) -> Hooked + 'static) -> Self {
        self.hook = Some(Box::new(move |event, pane, rt| {
            let hooked = rt.enter_still(Some(pane), |w, fx| hook(event, w, fx)).unwrap_or(Hooked::Pass);
            if hooked != Hooked::Pass {
                rt.touch();
            }
            hooked == Hooked::Taken
        }));
        self
    }

    fn mount(&mut self, parent: TickHandle, depth: u32, row: u64, table: TableView<A>) -> TickHandle {
        let id = TickHandle::for_surface(crate::mix(crate::mix(parent.number(), row), table.key()).max(3));
        self.tables.entry(id.number()).or_insert_with(|| {
            self.order_dirty = true;
            Rc::new(RefCell::new(Mounted::new(table, id, depth, Some(parent), &self.pending)))
        });
        id
    }

    fn prepare(&mut self, id: TickHandle, full: bool, pane: &mut Pane, app: &mut Rt) {
        let node_rc = self.tables[&id.number()].clone();
        let node = &mut *node_rc.borrow_mut();
        let _time = crate::profile::span(Some(node.table.profile_tag()), crate::profile::Pass::Prepare);
        let tick = pane.take_surface_tick(id);
        let changed = node.changed();
        if node.drawn == self.frame {
            node.need_place |= tick.is_some();
            return;
        }
        if !(full || tick.is_some() || node.dirty || node.out.needs_frame() || node.table.repaint_pending() || changed) {
            return;
        }
        // 只有绘制闭包的输入变了，且没有应用时钟要推进。跳过 tick，保留先前的布局和重放记录。
        if !full && tick.is_none() && !node.dirty && !changed && !node.out.needs_frame()
            && node.table.repaint_pending() && !node.table.has_step()
        {
            node.need_paint |= node.table.take_repaint();
            node.drawn = self.frame;
            return;
        }
        let ticking = !full && !node.dirty && !changed && tick.unwrap_or(true);
        let wrote = pane.record_surface(&mut node.out, Recording::Prepare, ticking, |pane| node.table.prepare(pane, app));
        if wrote {
            node.seen = crate::run::epoch();
        }
        let need_place = wrote || full || node.dirty || changed || node.table.needs_place();
        node.need_paint |= node.table.take_repaint();
        node.drawn = self.frame;
        node.wrote |= wrote || full || node.dirty || changed;
        node.dirty = false;
        node.need_place |= need_place;
    }

    fn place(&mut self, id: TickHandle, outer: Placement, pane: &mut Pane, app: &mut Rt, placed_any: &mut bool) {
        self.prepare(id, false, pane, app);
        let node_rc = self.tables[&id.number()].clone();
        let node = &mut *node_rc.borrow_mut();
        node.visible = self.frame;
        node.hover = false;
        let scope = pane.paint_scope();
        let layout_changed = node.at != Some(outer) || node.pre_scope.as_ref() != Some(&scope);
        if node.need_place || layout_changed {
            *placed_any = true;
            let _time = crate::profile::span(Some(node.table.profile_tag()), crate::profile::Pass::Place);
            let at = node.table.placement(outer);
            let mut children = Children::new(self, id, node.depth);
            children.regions = std::mem::take(&mut node.regions);
            children.regions.clear();
            let placed = pane.record_surface(&mut node.out, Recording::Place, false, |pane| node.table.place(at, &mut children, pane, app));
            let (pieces, paths, dynamic) = node.table.paint_state();
            let same_place = !node.wrote
                && !layout_changed
                && !dynamic
                && node.placed.as_ref().is_some_and(|prev| prev.same_layout(&placed))
                && node.last_pieces == pieces
                && node.last_paths == paths;
            node.fits = children.fits;
            node.placed_children = children.links;
            node.regions = children.regions;
            node.placed = Some(placed);
            node.last_pieces = pieces;
            node.last_paths = paths;
            node.wrote = false;
            node.need_place = false;
            node.need_paint |= !same_place;
            node.pre_scope = Some(scope);
            node.at = Some(outer);
        } else {
            for &fit in &node.fits {
                self.tables[&fit.number()].borrow_mut().visible = self.frame;
            }
            for child in &node.placed_children {
                pane.in_paint_scope(&child.scope, |pane| {
                    self.place(child.id, child.at.expect("已摆放的平表"), pane, app, placed_any);
                });
            }
        }
    }

    fn paint(&mut self, id: TickHandle, pane: &mut Pane, app: &mut Rt) {
        let node_rc = self.tables[&id.number()].clone();
        let node = &mut *node_rc.borrow_mut();
        let scope = pane.paint_scope();
        if node.need_paint || node.paint_scope.as_ref() != Some(&scope) {
            let _time = crate::profile::span(Some(node.table.profile_tag()), crate::profile::Pass::Paint);
            let replace = !node.need_paint;
            let hovered = self.hovered.contains(&id);
            let mut children = Children::new(self, id, node.depth);
            let input = pane.record_surface(&mut node.out, Recording::Paint, false, |pane| {
                node.table.paint(node.placed.as_ref().expect("已摆放的平表"), &node.last_pieces, replace, hovered, &mut children, pane, app)
            });
            node.input = Some(input);
            node.painted_children = children.links;
            node.need_paint = false;
            node.paint_scope = Some(scope);
        } else {
            for child in &node.painted_children {
                pane.in_paint_scope(&child.scope, |pane| self.paint(child.id, pane, app));
            }
        }
    }

    fn hits(&self, id: TickHandle, input: &mut InputFrame) {
        let node = self.tables[&id.number()].borrow();
        let mut from = 0;
        for child in &node.placed_children {
            if from < child.regions {
                input.hit_order.push((id, from..child.regions));
            }
            self.hits(child.id, input);
            from = child.regions;
        }
        if from < node.regions.len() {
            input.hit_order.push((id, from..node.regions.len()));
        }
    }

    fn emit(&self, id: TickHandle, out: &mut WindowFrame, input: &mut InputFrame) {
        let node = self.tables[&id.number()].borrow();
        let _time = crate::profile::span(Some(node.table.profile_tag()), crate::profile::Pass::Compose);
        let paint = node.input.as_ref().expect("已画的平表");
        input.paint_order.push(id);
        if paint.outside {
            input.outside.push(id);
        }
        for (i, key) in paint.keys.iter().enumerate() {
            if let Some(focus) = key.focus {
                input.key_targets.insert(focus, KeyAt(id, i));
            }
        }
        let mut children = node.painted_children.iter();
        out.add_paint(&node.out, |out| {
            let child = children.next().expect("留的位置与画的子表一一对应");
            self.emit(child.id, out, input);
        });
        out.finish_surface(&node.out);
        if let Some(bounds) = paint.ime {
            input.ime = Some((paint.focus, id, bounds));
        }
    }

    fn hit_at(&self, at: Point<Px>, pane: &Pane, mut visit: impl FnMut(TickHandle, HitRegion) -> bool) -> bool {
        for (id, span) in self.input.hit_order.iter().rev() {
            let node = self.tables[&id.number()].borrow();
            let regions = &node.regions[span.clone()];
            for &region in regions.iter().rev() {
                if !region.area().on_screen(pane).contains(&at) {
                    continue;
                }
                if matches!(region, HitRegion::Wall(_)) {
                    return false;
                }
                if visit(*id, region) {
                    return true;
                }
            }
        }
        false
    }

    fn key_path(&self, focus: FocusKey) -> impl Iterator<Item = (TickHandle, KeyLayer<A>)> + '_ {
        let mut next = self.input.key_targets.get(&focus).copied();
        std::iter::from_fn(move || {
            let KeyAt(id, i) = next?;
            let node = self.tables[&id.number()].borrow();
            next = i.checked_sub(1).map(|i| KeyAt(id, i)).or_else(|| self.outer_key(node.parent));
            Some((id, node.input.as_ref().expect("已画的平表").keys[i].clone()))
        })
    }

    fn outer_key(&self, mut parent: Option<TickHandle>) -> Option<KeyAt> {
        while let Some(id) = parent {
            let node = self.tables[&id.number()].borrow();
            let len = node.input.as_ref().map_or(0, |p| p.keys.len());
            if len != 0 {
                return Some(KeyAt(id, len - 1));
            }
            parent = node.parent;
        }
        None
    }

    fn dispatch_pointer(&self, event: &RawInput, pane: &mut Pane, app: &mut Rt) -> bool {
        let mut released: SmallVec<[(TickHandle, Released<A>); 4]> = SmallVec::new();
        if let Some(hook) = &self.hook
            && pane.dispatch_from(self.root, |pane| hook(event, pane, app))
        {
            return true;
        }
        // 由外往里：按下先问登记了点在外面的，挪动、抬起先问按着的
        let first: &[TickHandle] = match event {
            RawInput::PointerDown(_) => &self.input.outside,
            RawInput::PointerUp(_) | RawInput::PointerMove(_) => &self.held,
            _ => &[],
        };
        for &id in first {
            let Some(node_rc) = self.tables.get(&id.number()) else { continue };
            let node = node_rc.borrow();
            let hit = self.hovered.contains(&id);
            let (taken, release) = pane.dispatch_from(id, |pane| node.table.capture_pointer(event, hit, id, pane, app));
            if let Some(release) = release {
                released.push((id, release));
            }
            if taken {
                return true;
            }
        }
        if matches!(event, RawInput::PointerUp(_)) {
            for (id, release) in released.into_iter().rev() {
                if pane.dispatch_from(id, |pane| release.run(pane, app)) {
                    return true;
                }
            }
            return false;
        }
        if matches!(event, RawInput::PointerLeave(_)) {
            return false;
        }
        for &id in self.input.paint_order.iter().rev() {
            let node = self.tables[&id.number()].borrow();
            let hit = self.hovered.contains(&id);
            // 挪动也问光标刚离开的：它们的悬停要撤掉
            if hit || matches!(event, RawInput::PointerMove(_)) && node.table.pointer_in() {
                let paint = node.input.as_ref().expect("已画的平表");
                if pane.dispatch_from(id, |pane| node.table.bubble_pointer(event, hit, id, paint, pane, app)) {
                    return true;
                }
            }
        }
        false
    }

    fn blur_target(&self, focus: FocusKey) -> Option<std::rc::Weak<FlatView<A>>> {
        for &id in &self.input.paint_order {
            let node = self.tables[&id.number()].borrow();
            if node.input.as_ref().is_some_and(|p| p.focus == focus) {
                return Some(node.table.blur_target());
            }
        }
        None
    }
}

pub(crate) struct Children<'a, A: 'static> {
    screen: &'a mut Screen<A>,
    parent: TickHandle,
    depth: u32,
    fits: Vec<TickHandle>,
    links: Vec<Child>,
    regions: Vec<HitRegion>,
}

impl<'a, A: 'static> Children<'a, A> {
    fn new(screen: &'a mut Screen<A>, parent: TickHandle, depth: u32) -> Self {
        Self { screen, parent, depth: depth + 1, fits: Vec::new(), links: Vec::new(), regions: Vec::new() }
    }

    pub(crate) fn fit(&mut self, row: u64, table: TableView<A>, pane: &mut Pane, app: &mut Rt) {
        let id = self.screen.mount(self.parent, self.depth, row, table);
        self.screen.prepare(id, false, pane, app);
        self.screen.tables[&id.number()].borrow_mut().visible = self.screen.frame;
        if !self.fits.contains(&id) {
            self.fits.push(id);
        }
    }

    pub(crate) fn region(&mut self, region: HitRegion) {
        self.regions.push(region);
    }

    pub(crate) fn place(&mut self, row: u64, table: TableView<A>, at: Placement, pane: &mut Pane, app: &mut Rt) -> TickHandle {
        let id = self.screen.mount(self.parent, self.depth, row, table);
        self.links.push(Child { id, at: Some(at), regions: self.regions.len(), scope: pane.paint_scope() });
        let mut placed = false;
        self.screen.place(id, at, pane, app, &mut placed);
        id
    }

    pub(crate) fn paint(&mut self, id: TickHandle, pane: &mut Pane, app: &mut Rt) {
        pane.leave_child_slot();
        self.links.push(Child { id, at: None, regions: 0, scope: pane.paint_scope() });
        self.screen.paint(id, pane, app);
    }
}

impl<A: 'static> Drive for Screen<A> {
    fn needs_frame(&self) -> bool {
        self.top.as_ref().is_some_and(|t| t.seen != crate::run::epoch() || t.out.needs_frame())
            || self.epoch != crate::run::epoch()
            || self.pending.borrow().keys().any(|id| self.tables.get(id).is_some_and(|t| t.borrow().urgent()))
    }

    fn needs_surface(&self, id: TickHandle) -> bool {
        if id.number() == 1 {
            return self.top.as_ref().is_none_or(|t| t.out.needs_frame() || t.seen != crate::run::epoch());
        }
        self.tables.get(&id.number()).is_none_or(|table| table.borrow().urgent())
    }

    fn frame(&mut self, full: bool, pane: &mut Pane, app: &mut Rt) {
        let mut timing = Lap::start();
        let first = self.frame == 0;
        self.frame = pane.frame_number();
        let tick = pane.take_surface_tick(TickHandle::for_surface(1));
        if let Some(top) = &mut self.top
            && (first || full || tick.is_some() || top.out.needs_frame() || top.seen != crate::run::epoch())
        {
            crate::profile::root_prepared();
            pane.record_surface(&mut top.out, Recording::Prepare, false, |pane| (top.run)(pane, app));
            top.seen = crate::run::epoch();
        }
        let full = pane.take_full() | full;
        let vp = pane.view_size();
        let outer = Placement { rest: Point::default(), moved: Point::default(), size: Size::new(vp.width.0, vp.height.0), offset: Point::default() };
        let epoch = crate::run::epoch();
        let global = first || full || self.epoch != epoch;
        self.epoch = epoch;
        let mut work = SmallVec::<[(u32, u64); 8]>::new();
        if global {
            self.pending.borrow_mut().clear();
            if std::mem::take(&mut self.order_dirty) {
                self.order.clear();
                self.order.extend(self.tables.iter().filter(|(_, t)| t.borrow().depth > 0).map(|(&id, t)| (t.borrow().depth, id)));
                self.order.sort_unstable();
            }
            self.prepare(self.root, full, pane, app);
            for i in 0..self.order.len() {
                let id = self.order[i].1;
                self.prepare(TickHandle::for_surface(id), full, pane, app);
            }
        } else {
            // 先取快照，准备期间新来的请求留给本帧摆放或下一帧。
            let mut pending = self.pending.borrow_mut();
            pending.extend(pane.pending_ticks().map(|id| (id, ())));
            for (id, _) in pending.drain() {
                if let Some(node) = self.tables.get(&id) {
                    work.push((node.borrow().depth, id));
                }
            }
            drop(pending);
            work.sort_unstable();
            for &(_, id) in &work {
                self.prepare(TickHandle::for_surface(id), false, pane, app);
            }
        }
        timing.lap(Phase::Build);
        // 只画叶表时沿用上次的作用域。子表测量可能刚刚要求重排父表，不能漏掉。
        let direct = !global && work.len() == 1 && self.epoch == crate::run::epoch() && self.pending.borrow().is_empty()
            && pane.pending_ticks().next().is_none()
            && {
                let root = self.tables[&self.root.number()].borrow();
                root.at == Some(outer) && root.pre_scope.as_ref() == Some(&pane.paint_scope())
            }
            && work.iter().all(|&(_, id)| {
                let n = self.tables[&id].borrow();
                !n.need_place && n.paint_scope.is_some() && n.painted_children.is_empty() && n.placed_children.is_empty()
            });
        let mut placed_any = false;
        if direct {
            timing.lap(Phase::Layout);
            for &(_, id) in &work {
                let node = self.tables[&id].clone();
                let mut n = node.borrow_mut();
                n.hover = false;
                let paint = n.need_paint.then(|| n.paint_scope.clone().unwrap());
                drop(n);
                if let Some(scope) = paint {
                    pane.in_paint_scope(&scope, |pane| self.paint(TickHandle::for_surface(id), pane, app));
                }
                if node.borrow().out.needs_frame() {
                    self.pending.borrow_mut().insert(id, ());
                }
            }
        } else {
            self.place(self.root, outer, pane, app, &mut placed_any);
            timing.lap(Phase::Layout);
            self.paint(self.root, pane, app);
        }

        let mut out = pane.begin_window_frame();
        if let Some(top) = &self.top {
            out.add_paint(&top.out, |_| {});
        }
        let mut input = std::mem::take(&mut self.input);
        if placed_any || input.hit_order.is_empty() {
            input.clear();
            self.hits(self.root, &mut input);
        } else {
            input.clear_emit();
        }
        self.emit(self.root, &mut out, &mut input);
        self.input = input;
        if let Some(top) = &self.top {
            out.finish_surface(&top.out);
        }
        if crate::profile::measuring() {
            for node_rc in self.tables.values() {
                let mut node = node_rc.borrow_mut();
                if !direct && node.visible != self.frame {
                    continue;
                }
                let picture = node.out.fingerprint();
                crate::profile::painted(node.table.profile_tag(), node.picture == Some(picture));
                node.picture = Some(picture);
            }
        }
        if !direct {
            self.tables.retain(|&id, n| {
                let n = n.borrow();
                if n.visible == self.frame {
                    if n.urgent() { self.pending.borrow_mut().insert(id, ()); }
                    true
                } else {
                    self.order_dirty = true;
                    pane.release_surface(&n.out);
                    false
                }
            });
        }
        pane.retain_surface_ticks(|id| self.tables.contains_key(&id.number()) || (id.number() == 1 && self.top.is_some()));
        pane.submit_frame(out);
        timing.lap(Phase::Paint);
    }

    fn event(&mut self, event: &RawInput, pane: &mut Pane, app: &mut Rt) -> bool {
        match event {
            RawInput::KeyDown(event) => {
                let Some(focus) = pane.focused() else { return false };
                for (id, layer) in self.key_path(focus) {
                    let Some(key) = &layer.key else { continue };
                    let took = pane.dispatch_from(id, |pane| match key {
                        KeyAction::Edit => self.tables[&id.number()].borrow().table.edit_key(event, pane, app),
                        KeyAction::Rule(rule) => rule.key(event, pane, app),
                    });
                    if took {
                        return true;
                    }
                }
                false
            }
            RawInput::Mods(_) => false,
            _ => {
                let taken = self.dispatch_pointer(event, pane, app);
                match event {
                    RawInput::PointerDown(_) => {
                        let tables = &self.tables;
                        self.held = self.input.paint_order.iter().copied().filter(|id| tables.get(&id.number()).is_some_and(|n| n.borrow().table.holds())).collect();
                    }
                    _ if !self.held.is_empty() => {
                        let tables = &self.tables;
                        self.held.retain(|id| tables.get(&id.number()).is_some_and(|n| n.borrow().table.holds()));
                    }
                    _ => {}
                }
                taken
            }
        }
    }

    fn rehover(&mut self, pane: &Pane) -> (CursorKind, bool) {
        let mut hovered = SmallVec::new();
        self.hit_at(pane.pointer(), pane, |id, region| {
            if matches!(region, HitRegion::Table(_)) {
                hovered.push(id);
            }
            false
        });
        let cursor = self.input.paint_order.iter().rev().find_map(|id| {
            if !hovered.contains(id) {
                return None;
            }
            let node = self.tables[&id.number()].borrow();
            let style = node.input.as_ref()?.cursor;
            (style != CursorKind::Arrow).then_some(style)
        }).unwrap_or_default();
        let mut any = false;
        if hovered != self.hovered {
            let old = std::mem::replace(&mut self.hovered, hovered);
            for id in old.iter().chain(&self.hovered) {
                if old.contains(id) != self.hovered.contains(id) && let Some(node_rc) = self.tables.get(&id.number()) {
                    let mut node = node_rc.borrow_mut();
                    node.need_paint = true;
                    node.hover = true;
                    self.pending.borrow_mut().insert(id.number(), ());
                    any = true;
                }
            }
        }
        (cursor, any)
    }

    fn touch_target(&self, at: Point<Px>, accept: &dyn Fn(TouchDrag) -> bool, pane: &Pane) -> bool {
        self.hit_at(at, pane, |_, region| matches!(region, HitRegion::Drag(_, kind) if accept(kind)))
    }

    fn focus_changed(&mut self, pane: &mut Pane, app: &mut Rt) {
        let mut path: SmallVec<[FocusKey; 8]> = SmallVec::new();
        if let Some(focus) = pane.focused() {
            path.push(focus);
            path.extend(self.key_path(focus).skip(1).filter_map(|(_, layer)| layer.focus));
        }
        if self.notified_focus.iter().map(|(id, _)| *id).eq(path.iter().copied()) {
            if self.notified_focus.iter().any(|(_, target)| target.is_none()) {
                let mut same = std::mem::take(&mut self.notified_focus);
                for (id, target) in &mut same {
                    if target.is_none() {
                        *target = self.blur_target(*id);
                    }
                }
                self.notified_focus = same;
            }
            return;
        }
        let mut old = std::mem::take(&mut self.notified_focus);
        for &id in &path {
            let kept = old.iter_mut().find(|(previous, _)| *previous == id).and_then(|(_, target)| target.take());
            let target = kept.or_else(|| self.blur_target(id));
            self.notified_focus.push((id, target));
        }
        for (id, target) in old {
            if !path.contains(&id) && let Some(target) = target {
                crate::table::blur(&target, pane, app);
            }
        }
    }

    fn has_input(&self, focus: FocusKey) -> bool {
        self.input.ime.is_some_and(|(id, _, _)| id == focus)
    }

    fn with_ime(&mut self, pane: &mut Pane, app: &mut Rt, f: &mut dyn FnMut(&mut dyn ImeTarget)) {
        if let Some((focus, owner, bounds)) = self.input.ime
            && pane.focused() == Some(focus)
        {
            self.tables[&owner.number()].borrow().table.with_ime(bounds, pane, app, f);
        }
    }

    fn images_uploaded(&mut self) {
        for node in self.tables.values() {
            node.borrow_mut().out.images_uploaded();
        }
    }
}
