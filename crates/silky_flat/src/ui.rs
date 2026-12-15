//! 写表的笔。视图拿到的状态是只读的：写表的时候改不了它。
//! 事件是 Copy 闭包，按字节放在这张表的内存里，不装箱：只能带编号、布尔这类值，带不了字符串、引用计数，也带不了视图里的借用

use std::cell::{Cell, RefCell};
use std::hash::BuildHasher;
use std::rc::Rc;

use bytemuck::Zeroable;
use crate::*;
use smallvec::SmallVec;

use crate::layout_types::*;
use crate::engine::{ListMem, Memory};
use crate::frame::*;
use crate::frame::Frame;
use crate::rise::RiseText;
use crate::style::*;
use crate::mix;

pub struct Ui<'f, A: 'static> {
    pub(crate) f: &'f mut Frame<A>,
    pub(crate) mem: &'f mut Memory,
    pub(crate) stack: SmallVec<[(u32, u64); 24]>,
    /// 外面的各个滚动区域
    pub(crate) scrolls: SmallVec<[(u32, u64); 4]>,
}

/// 亮条、灰条没有光标碰着时停在哪
#[derive(Clone, Copy, Default, Debug)]
pub struct Rest {
    /// 停在第几个按钮上（选择条）；None 的光标离开就淡出
    pub at: Option<usize>,
    /// 等高的行，每行多高：那一行没建出来也知道在哪（虚拟列表）。0 按建出来的按钮数
    pub pitch: f32,
    /// 点中了才回弹（选择条一直是这样）；否则按下就回弹
    pub on_click: bool,
    /// 变了就直接落过去，不滑
    pub snap: u16,
    /// 没碰着按钮就淡出，不留在原处（否则要离开整栏才淡出）。光标在挨着的两个按钮之间的空隙里不算没碰着，留在原处
    pub fades: bool,
    /// 按下、点中都不回弹
    pub still: bool,
    /// 光标离开就回到停着的地方（选择条），不留在最后碰过的那个上
    pub home: bool,
    /// 另一组按钮的（见 Ui::cell_alt）：一栏里有两条各管各的亮条
    pub alt: bool,
    /// 条多高（等高的行之间有空隙的），0 是整个 pitch
    pub tall: f32,
    /// 只听 at 的，不看光标：at 变了就滑过去。跟着所在的行走：行在入场、挪开时条一起淡、一起挪
    pub driven: bool,
    /// 灰条换了选中的滑过去，也跟着所在的行走（等高的行）
    pub slides: bool,
    /// 变了就在 at 那一行上回弹一次
    pub kicks: u8,
    /// 换了选中的（at 变了）就回弹一次：条一边滑过去一边整个往里缩、再弹开（同 kicks，不用应用记次数，不等高的按钮也行）
    pub bounce: bool,
    /// 撞墙：滑到最边上那一格时不刹车，带着速度撞上栏的一头，贴着那头压扁、弹回，来回几下停稳（见 spring::Rebound）
    pub hits: bool,
    /// 交接：光标从一条亮条那里移到另一条（同一层滚动里、别的框，或同一框里的另一组）时，新的从旧的此刻的样子接着滑过来，
    /// 两条在屏幕上跑同一条弹簧、各画一段（上面的框的连着框下的空隙），看上去是一条亮条飞过框与框之间的空隙。只对只跟光标的条（at 为 None）起作用。
    /// 写了 link 的也照 drawer 那样出现、离开
    pub link: bool,
    /// 抽屉：亮起时从那一行的顶上往下抽出来（高从 0 长到整行），离开时底边不动、往下滑出去，不淡入淡出
    pub drawer: bool,
    /// 短距离滑入、舒展并淡入，退场反过来。与 drawer 同用时保留抽屉的展开方向，透明度随展开程度变化。
    pub soft_entry: bool,
}

impl From<Option<usize>> for Rest {
    fn from(at: Option<usize>) -> Self {
        Self { at, ..Self::default() }
    }
}

impl From<usize> for Rest {
    fn from(at: usize) -> Self {
        Some(at).into()
    }
}

/// Row::extra 的低 32 位：低 24 位是停在第几个（加一），往上是记号
pub(crate) const STRIP_PICK: u64 = 0xff_ffff;
pub(crate) const STRIP_ON_CLICK: u64 = 1 << 31;
pub(crate) const STRIP_FADES: u64 = 1 << 30;
pub(crate) const STRIP_STILL: u64 = 1 << 29;
pub(crate) const STRIP_HOME: u64 = 1 << 28;
pub(crate) const STRIP_DRIVEN: u64 = 1 << 27;
pub(crate) const STRIP_SLIDES: u64 = 1 << 26;
/// 回弹过几次（两位，见 Rest::kicks）
pub(crate) const STRIP_KICKS: u32 = 24;
/// 见 Rest::bounce。最高位留给亮条回弹，其余高位可以存绘制编号
pub(crate) const STRIP_BOUNCE: u64 = 1 << 63;
/// 见 Rest::hits
pub(crate) const STRIP_HITS: u64 = 1 << 62;
/// 见 Rest::link
pub(crate) const STRIP_LINK: u64 = 1 << 61;
/// 见 Rest::drawer
pub(crate) const STRIP_DRAWER: u64 = 1 << 60;
/// 见 Rest::soft_entry
pub(crate) const STRIP_SOFT_ENTRY: u64 = 1 << 59;

/// Row::extra：换字的头一次出现也升起来；图标的角度由应用逐帧定
pub(crate) const SWAP_IN: u64 = 1 << 32;
/// Row::extra：只换了颜色的换字，每个字走得慢（见 Ui::swap_recolor）
pub(crate) const SWAP_SLOW: u64 = 1 << 33;
/// Row::extra：换字是引擎按全局的文字效果替应用加的（见 text_fx.rs）：换得太勤（拖滑块时的数值、计时）就不动
pub(crate) const SWAP_FX: u64 = 1 << 34;
/// Row::extra：重新露出来时（滚进视口的条目入场、新出现）按全局的文字效果重新加载
pub(crate) const SWAP_RELOAD: u64 = 1 << 35;
/// Row::extra：换字锁死成旧字飘走、新字升起，不看全局的文字效果（见 Ui::swap_locked）
pub(crate) const SWAP_LOCK: u64 = 1 << 36;
pub(crate) const ICON_HELD: u64 = 1 << 50;

pub fn hash(s: &str) -> u64 {
    foldhash::fast::FixedState::with_seed(3).hash_one(s)
}

impl<A: 'static> Ui<'_, A> {
    #[inline]
    #[track_caller]
    pub(crate) fn open(&mut self, st: &'static Skin, key: u64) -> u64 {
        let loc = std::ptr::from_ref(std::panic::Location::caller()) as u64;
        let (parent, pid) = self.stack.last().copied().unwrap_or((u32::MAX, 0));
        let id = mix(pid, loc.wrapping_mul(0x9ddf_ea08_eb38_2d69) ^ key) | 1;
        let i = self.f.rows.len() as u32;
        let hit = st.cursor != CursorKind::Arrow || st.moves.hover.is_some() || st.moves.press.is_some();
        self.f.rows.push(Row { id, style: std::ptr::from_ref(st) as u64, flags: if hit { flag::HIT } else { 0 }, ..Row::zeroed() });
        self.f.parent.push(parent);
        self.f.tref.push((0, 0));
        self.stack.push((i, id));
        id
    }
    #[inline]
    pub(crate) fn close(&mut self) {
        let (i, _) = self.stack.pop().expect("open 过");
        self.f.rows[i as usize].len = self.f.rows.len() as u32 - i;
    }
    #[inline]
    pub(crate) fn top(&mut self) -> &mut Row {
        let i = self.stack.last().map_or(0, |s| s.0);
        &mut self.f.rows[i as usize]
    }

    /// 一个有子节点的节点。同一处写出的几个兄弟要给不同的 key
    #[inline]
    #[track_caller]
    pub fn node<R>(&mut self, st: &'static Skin, key: u64, f: impl FnOnce(&mut Self) -> R) -> R {
        self.open(st, key);
        let r = f(self);
        self.close();
        r
    }
    #[inline]
    #[track_caller]
    pub fn leaf(&mut self, st: &'static Skin, key: u64) {
        self.open(st, key);
        self.close();
    }

    #[track_caller]
    fn put(&mut self, st: &'static Skin, t: &'static Type, s: &str, spans: &[Span], key: u64, f: impl FnOnce(&mut Row)) {
        self.open(st, key);
        let at = self.f.bytes.len() as u32;
        self.f.bytes.push_str(s);
        let i = self.f.rows.len() - 1;
        self.f.tref[i] = (at, s.len() as u32);
        let mut h = foldhash::fast::FixedState::with_seed(7).hash_one(s.as_bytes());
        if !spans.is_empty() {
            let from = self.f.spans.len() as u32;
            self.f.spans.extend_from_slice(spans);
            self.f.sref.push((i as u32, from, spans.len() as u32));
            for sp in spans {
                h = mix(h, u64::from(sp.len) ^ (std::ptr::from_ref(sp.ty) as u64).rotate_left(17));
            }
        }
        let r = &mut self.f.rows[i];
        r.text = h | 1;
        r.tstyle = std::ptr::from_ref(t) as u64;
        f(r);
        // 全局的文字效果开着：一段字（不分段着色、不跟着灰条染色、不是自己画的）都当换字的字，重新露出来时重新加载。
        // extra 别有用处的（自己画的字在高位记着绘制编号）不碰
        let plain = r.extra == 0 || r.is(flag::SWAP);
        if spans.is_empty() && plain && r.flags & (flag::TINT | flag::DRAW) == 0 && crate::text_fx::text_fx().on() {
            if !r.is(flag::SWAP) {
                r.flags |= flag::SWAP;
                r.extra |= SWAP_FX;
            }
            r.extra |= SWAP_RELOAD;
        }
        self.close();
    }

    /// 一段字
    #[inline]
    #[track_caller]
    pub fn text(&mut self, st: &'static Skin, t: &'static Type, s: &str) {
        self.put(st, t, s, &[], 0, |_| {});
    }
    #[inline]
    #[track_caller]
    pub fn text_key(&mut self, st: &'static Skin, t: &'static Type, s: &str, key: u64) {
        self.put(st, t, s, &[], key, |_| {});
    }
    /// 换一种颜色的字（这一帧才定的，如渐变途中）
    #[inline]
    #[track_caller]
    pub fn text_ink(&mut self, st: &'static Skin, t: &'static Type, s: &str, ink: Ink) {
        self.put(st, t, s, &[], 0, |r| r.flags |= u32::from(ink.0) << flag::INK_SHIFT);
    }
    /// 跟着选中的条染色的字（一栏里等高的行，行是 cell，栏里有会滑的灰条，见 Rest::slides）：
    /// 灰条正对着这一行时整个是 to，滑过去的途中按远近渐变
    #[inline]
    #[track_caller]
    pub fn text_tint(&mut self, st: &'static Skin, t: &'static Type, s: &str, to: Ink) {
        self.put(st, t, s, &[], 0, |r| {
            r.flags |= flag::TINT;
            r.extra = u64::from(to.0);
        });
    }
    /// 几种样式的字
    #[track_caller]
    pub fn rich(&mut self, st: &'static Skin, t: &'static Type, s: &str, spans: &[Span], key: u64) {
        self.put(st, t, s, spans, key, |_| {});
    }
    /// 会过渡的字：内容变了时按全局的文字效果换（见 text_fx.rs：旧字飘走、新字升起或按加载波进来），占的大小也平滑过去。
    /// shimmer 时字上反复扫过一道流光（字色本身提亮，见 motion.rs 的 lift）；流光的总开关关着时不扫（见 set_shimmer）
    #[track_caller]
    pub fn swap(&mut self, st: &'static Skin, t: &'static Type, s: &str, shimmer: bool) {
        self.put(st, t, s, &[], 0, |r| {
            r.flags |= flag::SWAP;
            if shimmer && crate::text_fx::shimmer() {
                r.flags |= flag::SHIMMER;
            }
        });
    }

    /// 同 swap，换一种颜色（这一帧才定的）
    #[track_caller]
    pub fn swap_ink(&mut self, st: &'static Skin, t: &'static Type, s: &str, ink: Ink, shimmer: bool) {
        self.swap(st, t, s, shimmer);
        if let Some(r) = self.f.rows.last_mut() {
            r.flags |= u32::from(ink.0) << flag::INK_SHIFT;
        }
    }

    /// 同 swap，字跟着 tie 走：tie 变了时字没变也照样旧的飘走、新的升起（跟着上面的选择一起换的几行字）
    #[track_caller]
    pub fn swap_tied(&mut self, st: &'static Skin, t: &'static Type, s: &str, tie: u64) {
        self.swap(st, t, s, false);
        if let Some(r) = self.f.rows.last_mut() {
            r.text = mix(r.text, tie) | 1;
        }
    }

    /// 换颜色的字（选中、取消选中）：on 变了时字没变也照样按全局的文字效果换（旧色的飘走、新色的升起，每个字走得比 swap 慢），
    /// 全局的文字效果关着时只换颜色。
    /// t 是此刻的字样（颜色在里面）；样式不要写 ease，新字一升起就是新颜色
    #[track_caller]
    pub fn swap_recolor(&mut self, st: &'static Skin, t: &'static Type, s: &str, on: bool) {
        self.swap_tied(st, t, s, u64::from(on));
        if let Some(r) = self.f.rows.last_mut() {
            r.extra |= SWAP_SLOW;
        }
    }

    /// 同 swap，换字锁死成旧字飘走、新字升起：全局的文字效果关着、换成加载波也照样这样换（按钮上的“测试 → 测试中… → 测试”）
    #[track_caller]
    pub fn swap_locked(&mut self, st: &'static Skin, t: &'static Type, s: &str, shimmer: bool) {
        self.swap(st, t, s, shimmer);
        if let Some(r) = self.f.rows.last_mut() {
            r.extra |= SWAP_LOCK;
        }
    }

    /// 同 swap，头一次出现时字也按全局的文字效果进来
    #[track_caller]
    pub fn swap_in(&mut self, st: &'static Skin, t: &'static Type, s: &str, shimmer: bool) {
        self.swap(st, t, s, shimmer);
        if let Some(r) = self.f.rows.last_mut() {
            r.extra |= SWAP_IN;
        }
    }

    /// 图标（编号由应用定，见 Engine::set_icons），大小是节点的大小
    #[track_caller]
    pub fn icon(&mut self, st: &'static Skin, icon: u32, ink: Ink) {
        self.icon_spin(st, icon, ink, None, 0);
    }
    /// 转了 turns 圈的图标（折叠的箭头）：改了就转过去
    #[track_caller]
    pub fn icon_turned(&mut self, st: &'static Skin, icon: u32, ink: Ink, turns: f32) {
        self.open(st, 0);
        let r = self.top();
        r.extra = u64::from(icon);
        r.flags |= flag::ICON | u32::from(ink.0) << flag::INK_SHIFT;
        r.num[3] = turns;
        self.close();
    }
    /// 此刻转到 turns 圈的图标：怎么转由应用逐帧定
    #[track_caller]
    pub fn icon_at(&mut self, st: &'static Skin, icon: u32, ink: Ink, turns: f32) {
        self.open(st, 0);
        let r = self.top();
        r.extra = u64::from(icon) | ICON_HELD;
        r.flags |= flag::ICON | u32::from(ink.0) << flag::INK_SHIFT;
        r.num[3] = turns;
        self.close();
    }
    /// 会转的图标：busy 时匀速转，停下时减速停回原来的朝向。kicks 变了的至少转满一圈（点一下刷新）
    #[track_caller]
    pub fn icon_spin(&mut self, st: &'static Skin, icon: u32, ink: Ink, busy: Option<bool>, kicks: u32) {
        self.open(st, 0);
        let r = self.top();
        r.extra = u64::from(icon) | u64::from(busy == Some(true)) << 32 | u64::from(kicks & 0xffff) << 33;
        r.flags |= flag::ICON | u32::from(ink.0) << flag::INK_SHIFT | if busy.is_some() { flag::SPIN } else { 0 };
        self.close();
    }

    /// 应用自己画的一块（玻璃……）
    #[track_caller]
    pub fn draw(&mut self, st: &'static Skin, key: u64, f: impl Fn(&Drawn, &mut Pane) + 'static) {
        self.open(st, key);
        self.drawn(f);
        self.close();
    }

    /// 同 draw，另给父节点里各个按钮（cell）此刻的样子，按写的先后：一整块的底要跟着里面一行行的入场、拖动走
    #[track_caller]
    pub fn draw_seats(&mut self, st: &'static Skin, key: u64, f: impl Fn(&Drawn, &[Seat], &mut Pane) + 'static) {
        self.open(st, key);
        self.f.seats.push(self.f.rows.len() as u32 - 1);
        self.drawn_with(f);
        self.close();
    }
    /// 当前节点由 f 画（extra 的高 32 位）
    fn drawn(&mut self, f: impl Fn(&Drawn, &mut Pane) + 'static) {
        self.drawn_with(move |d, _, w| f(d, w));
    }
    fn drawn_with(&mut self, f: impl Fn(&Drawn, &[Seat], &mut Pane) + 'static) {
        self.add_draw(Rc::new(f));
    }

    fn add_draw(&mut self, draw: Draw) {
        let at = self.f.draws.len() as u64;
        self.f.draws.push(draw);
        let r = self.top();
        r.flags |= flag::DRAW;
        r.extra |= at << 32;
    }
    /// 一段应用自己画的字：排版照普通的字，画由 f
    #[track_caller]
    pub fn text_drawn(&mut self, st: &'static Skin, t: &'static Type, s: &str, f: impl Fn(&Drawn, &mut Pane) + 'static) {
        let at = self.f.draws.len() as u64;
        self.f.draws.push(Rc::new(move |d: &Drawn, _: &[Seat], w: &mut Pane| f(d, w)));
        self.put(st, t, s, &[], 0, |r| {
            r.flags |= flag::DRAW;
            r.extra |= at << 32;
        });
    }
    /// 一段逐字入场的字（要 with_cache）：排版、每一帧的推进都归引擎，时间轴上的此刻从 time 取。
    /// 都落定了就是普通的字，不再逐帧画
    #[track_caller]
    pub fn prose(&mut self, st: &'static Skin, key: u64, text: RiseText, time: &Rc<Cell<f64>>) {
        debug_assert!(text.cache().is_some());
        self.open(st, key);
        let at = self.f.proses.len() as u64;
        let r = self.top();
        r.flags |= flag::DRAW;
        r.text = text.shape_hash() | 1;
        r.extra = at << 32 | u64::from(text.ink_hash());
        self.f.proses.push(Prose { text: RefCell::new(text), time: time.clone(), placed: RefCell::new(None) });
        self.close();
    }
    /// 当前节点与各段字（prose）一起按行的先后排队：每一帧轮到它时问 ask（位置已经定了），登记了的（返回 true）
    /// 等都登记完、开始画的时候兑现；take 返回 true 要再写一遍
    pub fn cue(&mut self, ask: impl Fn(&Spot) -> bool + 'static, take: impl Fn() -> bool + 'static) {
        let row = self.stack.last().map_or(0, |s| s.0);
        self.f.cues.push(Cue { row, ask: Rc::new(ask), take: Rc::new(take), asked: Cell::new(false) });
    }
    /// 各段字（prose）这一帧都推进、排好之后做的
    pub fn after_prose(&mut self, f: impl Fn() + 'static) {
        self.f.afters.push(Rc::new(f));
    }
    fn link(&mut self, flat: &crate::Flat<A>) {
        let at = self.f.tables.len() as u64;
        self.f.tables.push(crate::table::TableView { view: flat.clone() });
        let r = self.top();
        r.flags |= flag::EMBEDDED;
        r.extra = at;
    }

    /// 内嵌另一块平表界面
    #[track_caller]
    pub fn view(&mut self, st: &'static Skin, key: u64, flat: &crate::Flat<A>) {
        self.open(st, key);
        self.link(flat);
        self.close();
    }

    /// 内嵌一块按内容定高的平表界面（FlatView::new 建的）：宽由样式、父节点定，它高矮变了外面跟着排
    #[track_caller]
    pub fn view_fit(&mut self, st: &'static Skin, key: u64, flat: &crate::Flat<A>) {
        let (engine, fit) = flat.fit();
        let id = self.open(st, key);
        self.link(flat);
        self.top().text = id;
        let row = self.f.rows.len() as u32 - 1;
        let tell = fit.clone();
        self.f.fits.push(Fit {
            row,
            gauge: Rc::new(move |w, exact| {
                let avail = w.map_or(Room::Max, |w| Room::Exact(Px(w)));
                let mut e = engine.borrow_mut();
                let s = e.solve(Size::new(avail, Room::Max));
                if exact {
                    return e.unsnapped().unwrap_or(s);
                }
                let exact = e.unsnapped().map(|s| s.height);
                fit.set(fit.get().map(|f| crate::table::Fitted { avail, tall: s.height, exact, ..f }));
                s
            }),
            tell: Rc::new(move |outer| {
                let old = tell.get();
                tell.set(Some(crate::table::Fitted { outer, ..old.unwrap_or(crate::table::Fitted { outer, avail: Room::Max, tall: 0.0, exact: None }) }));
            }),
        });
        self.close();
    }

    /// 收放的一块：收起时高度平滑地收到 0。收起的途中内容还在，收完就不建了
    #[track_caller]
    pub fn fold(&mut self, st: &'static Skin, key: u64, open: bool, f: impl FnOnce(&mut Self)) {
        let id = self.open(st, key);
        if open {
            self.mem.folding.insert(id, true);
        } else {
            self.top().flags |= flag::CLOSED;
        }
        if open || self.mem.folding.contains_key(&id) {
            f(self);
        }
        self.close();
    }

    // —— 当前节点 ——

    /// 点一下（按下、松开都在上面）做什么
    #[inline]
    pub fn on_press<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        unsafe fn call<A, F: Fn(&mut A, &mut Fx<'_, A>)>(p: *const u8, a: &mut A, fx: &mut Fx<'_, A>, _: u64) {
            // SAFETY: p 指向 Frame::keep 按同一个 F 写下的字节
            unsafe { (*p.cast::<F>())(a, fx) }
        }
        self.act(On::Press, f, call::<A, F>);
    }
    /// 按下的那一刻（左键），光标底下最里面登记了的接
    pub fn on_down<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        self.on_plain(On::Down, f);
    }
    /// 光标进来（true）、离开（false）
    #[inline]
    pub fn on_hover<F: Fn(&mut A, &mut Fx<'_, A>, bool) + Copy + 'static>(&mut self, f: F) {
        unsafe fn call<A, F: Fn(&mut A, &mut Fx<'_, A>, bool)>(p: *const u8, a: &mut A, fx: &mut Fx<'_, A>, on: u64) {
            // SAFETY: p 指向 Frame::keep 按同一个 F 写下的字节
            unsafe { (*p.cast::<F>())(a, fx, on != 0) }
        }
        self.act(On::Hover, f, call::<A, F>);
    }
    /// 右键（触屏上是长按），光标底下最里面登记了的接
    pub fn on_context<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        self.on_plain(On::Context, f);
    }
    /// 按在当前节点（连同里面的）外面，不管那里是什么
    pub fn on_outside<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        self.on_plain(On::Outside, f);
    }
    /// 滚动的区域被滚了（当前节点是它）
    #[inline]
    pub fn on_scroll<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, f: F) {
        self.on_plain(On::Scroll, f);
    }
    /// 按住了拖：按下时、每次挪动、松开时各一次（还要点的另写 on_press，它在松开那次之后）。
    /// 按在还没入场到看得清的东西上：等看得清了，从光标那时的位置开头
    #[inline]
    pub fn on_drag<F: Fn(&mut A, &mut Fx<'_, A>, Drag) + Copy + 'static>(&mut self, f: F) {
        unsafe fn call<A, F: Fn(&mut A, &mut Fx<'_, A>, Drag)>(p: *const u8, a: &mut A, fx: &mut Fx<'_, A>, v: u64) {
            // SAFETY: p 指向 Frame::keep 按同一个 F 写下的字节
            unsafe { (*p.cast::<F>())(a, fx, Drag::unpack(v)) }
        }
        self.act(On::Drag, f, call::<A, F>);
    }
    pub(crate) fn on_edit<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, on: On, f: F) {
        self.on_plain(on, f);
    }
    fn on_plain<F: Fn(&mut A, &mut Fx<'_, A>) + Copy + 'static>(&mut self, on: On, f: F) {
        unsafe fn call<A, F: Fn(&mut A, &mut Fx<'_, A>)>(p: *const u8, a: &mut A, fx: &mut Fx<'_, A>, _: u64) {
            // SAFETY: p 指向 Frame::keep 按同一个 F 写下的字节
            unsafe { (*p.cast::<F>())(a, fx) }
        }
        self.act(on, f, call::<A, F>);
    }
    fn act<F: Copy + 'static>(&mut self, on: On, f: F, call: Thunk<A>) {
        let row = self.stack.last().map_or(0, |s| s.0);
        let at = self.f.keep(f);
        self.f.acts.push(Act { row, on, len: size_of::<F>().div_ceil(16) as u32, at, call });
        self.top().flags |= flag::HIT;
    }
    /// 触屏上手指一碰就算按下，按住不放也不当成长按（右键）：要自己跟踪的长按
    pub fn holds(&mut self) {
        let row = self.stack.last().map_or(0, |s| s.0);
        self.f.holds.push(row);
        self.top().flags |= flag::HIT;
    }
    /// 点它不挪走焦点（输入框里的按钮）
    pub fn keeps_focus(&mut self) {
        self.top().flags |= flag::KEEP;
    }
    /// 按在这里就是要编辑 e（光标还在原来的地方）
    pub fn leads_to(&mut self, e: &crate::Edit) {
        let row = self.stack.last().map_or(0, |s| s.0);
        self.f.leads.push((row, e.id()));
        self.top().flags |= flag::HIT;
    }
    /// 挡住排在前面的、底下别的东西：它们既不算悬停，也收不到鼠标
    pub fn block(&mut self) {
        self.top().flags |= flag::HIT | flag::BLOCK;
    }
    /// 整块挪多少（不影响排版）。样式写了 slide 的，改了就走过去
    #[inline]
    pub fn shift(&mut self, dx: f32, dy: f32) {
        let n = &mut self.top().num;
        n[0] = dx;
        n[1] = dy;
    }
    /// 整块多透明
    #[inline]
    pub fn opacity(&mut self, v: f32) {
        self.top().num[2] = 1.0 - v;
    }
    /// 入场（样式写了 appear 的）、走过去（样式写了 slide 的）晚多少秒
    pub fn delay(&mut self, secs: f32) {
        self.top().num[3] = secs;
    }
    /// 刚出现时从右边 dx 处走过来（样式写了 arrives 的）
    pub fn arrive(&mut self, dx: f32) {
        self.top().num[3] = dx;
    }
    /// 刚出现时从这里走到位（样式要写 slide）：挪开 (dx, dy)、opacity 不透明，先等 delay 秒
    pub fn come(&mut self, dx: f32, dy: f32, opacity: f32, delay: f32) {
        if let Some(&(row, _)) = self.stack.last() {
            self.f.comes.push(Come { row, from: [dx, dy, 1.0 - opacity], delay });
        }
    }
    /// 整块按曲线逐帧挪开、淡化（从写的这一刻算起），途中不重写、不重画。里面只能是自己画的与内嵌的
    pub fn sweep(&mut self, motion: Motion) {
        let (row, born) = (self.stack.last().map_or(0, |s| s.0), self.mem.now);
        self.f.sweeps.push(Sweep { row, motion, born });
    }
    /// 整块按曲线逐帧挪开、淡化（从写的这一刻算起），途中不重写：引擎每帧求一次值，只改这一块所在那一组的姿态
    /// （一条记录，里面的节点一个都不用改，见 flat.rs 的 FlatClip::pose）。里面什么都可以有；
    /// sweep 交给显卡上的层、连画都不用，但里面只能是自己画的与内嵌的
    pub fn swing(&mut self, motion: Motion) {
        let (row, born) = (self.stack.last().map_or(0, |s| s.0), self.mem.now);
        self.f.swings.push(Swing { row, motion, born, rested: false });
    }
    /// 里面的字糊多少（样式写了 hazy 的）
    pub fn haze(&mut self, sigma: f32) {
        self.top().num[3] = sigma;
    }
    /// 裁切的一块（样式写了 hidden）上下缘渐隐多高
    pub fn veil(&mut self, top: f32, bottom: f32) {
        self.top().extra = u64::from(top.max(0.0).to_bits()) | u64::from(bottom.max(0.0).to_bits()) << 32;
    }
    /// 每一帧摆好之后知道当前节点在哪。返回 true 要再写一遍
    pub fn spot(&mut self, f: impl Fn(&Spot) -> bool + 'static) {
        let row = self.stack.last().map_or(0, |s| s.0);
        self.f.spots.push((row, Rc::new(f)));
    }
    /// 每一帧问一遍：还在不在动、要不要重写
    pub fn watch(&mut self, f: impl Fn(f64) -> Watch + 'static) {
        self.f.watches.push(Rc::new(f));
    }
    /// 下一帧再写一遍：应用状态自己按时间在走（弹簧）
    pub fn again(&mut self) {
        self.f.again = true;
    }
    /// 到 t（秒，见 crate::ease::secs）为止每一帧都要画：应用自己画的东西还在按时间变。到了再写一遍
    pub fn until(&mut self, t: f64) {
        self.f.until = self.f.until.max(t);
    }
    /// 向外一圈圈泛开的光晕：节点自己的矩形一遍遍放大、淡掉
    pub fn pulse(&mut self) {
        self.top().flags |= flag::PULSE;
    }
    /// 栏里的一个按钮，参与移动亮条（见 bar），圆角 radius
    pub fn cell(&mut self, radius: f32) {
        let r = self.top();
        r.flags |= flag::CELL;
        r.num[3] = radius;
    }
    /// 同 cell，归另一组亮条（Rest::alt）
    pub fn cell_alt(&mut self, radius: f32) {
        self.cell(radius);
        self.top().flags |= flag::ALT;
    }
    /// 当前节点是一栏：里面的按钮（cell）共用一条移动亮条。放在底色之后、内容之前，st 是亮条的外观（位置由引擎定）。
    /// 光标碰到哪个按钮亮条就滑到哪；没碰过时停在哪、点了怎么回弹见 Rest
    #[track_caller]
    pub fn bar(&mut self, st: &'static Skin, rest: impl Into<Rest>) {
        self.open(st, 0);
        self.strip(flag::BAR, rest.into());
        self.close();
    }
    /// 同 bar，条由 f 画（玻璃）
    #[track_caller]
    pub fn bar_drawn(&mut self, st: &'static Skin, rest: impl Into<Rest>, f: impl Fn(&Drawn, &mut Pane) + 'static) {
        self.bar_with(st, rest, Some(f));
    }
    /// 同 bar，可交给 f 绘制。在同一处切换画法会保留亮条的动画
    #[track_caller]
    pub fn bar_with(&mut self, st: &'static Skin, rest: impl Into<Rest>, paint: Option<impl Fn(&Drawn, &mut Pane) + 'static>) {
        self.open(st, 0);
        self.strip(flag::BAR, rest.into());
        if let Some(f) = paint {
            self.drawn(f);
        }
        self.close();
    }
    /// 选中的那个按钮底下的条：不跟光标，换了直接落过去；点它时与亮条一起回弹
    #[track_caller]
    pub fn mark(&mut self, st: &'static Skin, chosen: impl Into<Rest>) {
        self.open(st, 1);
        self.strip(flag::BAR | flag::MARK, chosen.into());
        self.close();
    }
    /// 同 mark，条由 f 画（玻璃）
    #[track_caller]
    pub fn mark_drawn(&mut self, st: &'static Skin, chosen: impl Into<Rest>, f: impl Fn(&Drawn, &mut Pane) + 'static) {
        self.mark_with(st, chosen, Some(f));
    }
    /// 同 mark，可交给 f 绘制。在同一处切换画法会保留灰条的动画
    #[track_caller]
    pub fn mark_with(&mut self, st: &'static Skin, chosen: impl Into<Rest>, paint: Option<impl Fn(&Drawn, &mut Pane) + 'static>) {
        self.open(st, 1);
        self.strip(flag::BAR | flag::MARK, chosen.into());
        if let Some(f) = paint {
            self.drawn(f);
        }
        self.close();
    }
    fn strip(&mut self, flags: u32, rest: Rest) {
        let r = self.top();
        r.flags |= flags;
        let marks = [(rest.on_click, STRIP_ON_CLICK), (rest.fades, STRIP_FADES), (rest.still, STRIP_STILL), (rest.home, STRIP_HOME), (rest.driven, STRIP_DRIVEN), (rest.slides, STRIP_SLIDES), (rest.bounce, STRIP_BOUNCE), (rest.hits, STRIP_HITS), (rest.link, STRIP_LINK), (rest.drawer, STRIP_DRAWER), (rest.soft_entry, STRIP_SOFT_ENTRY)];
        let base = rest.at.map_or(0, |c| c as u64 + 1) | u64::from(rest.kicks & 3) << STRIP_KICKS;
        r.extra = marks.iter().fold(base, |v, (on, bit)| if *on { v | bit } else { v });
        if rest.alt {
            r.flags |= flag::ALT;
        }
        r.num[0] = f32::from(rest.snap);
        r.num[1] = rest.tall;
        r.num[3] = rest.pitch;
    }
    pub fn id(&self) -> u64 {
        self.stack.last().map_or(0, |s| s.1)
    }

    // —— 这一帧才定的 ——

    /// 这一帧才算得出的样式
    pub fn styled(&mut self, s: Skin) -> &'static Skin {
        let k = self.f.styles_used;
        self.f.styles_used += 1;
        if k == self.f.styles.len() {
            self.f.styles.push(Box::new(s));
        } else {
            *self.f.styles[k] = s;
        }
        // SAFETY: 装箱的样式地址不变，活过这一张与下一张表（两张交替用），之后没有行再指着它
        unsafe { &*std::ptr::from_ref::<Skin>(&self.f.styles[k]) }
    }
    /// 这一帧才算得出的阴影（最多两层）。逐帧在变的不要用它，自己画
    pub fn shadows(&mut self, s: &[Shadow]) -> &'static [Shadow] {
        let k = self.f.shadows_used;
        self.f.shadows_used += 1;
        if k == self.f.shadows.len() {
            self.f.shadows.push(Box::new([Shadow { ink: Ink::NONE, dx: 0.0, dy: 0.0, blur: 0.0, spread: 0.0, outer: false }; 2]));
        }
        let to = &mut self.f.shadows[k][..s.len().min(2)];
        to.copy_from_slice(&s[..to.len()]);
        // SAFETY: 同 styled
        unsafe { &*std::ptr::from_ref::<[Shadow]>(to) }
    }
    /// 这一帧才算得出的颜色
    pub fn ink(&mut self, c: Hsl) -> Ink {
        self.mem.ink(c)
    }
    /// 读某个节点排好的大小（终点，不含动画）。排完和读到的不一样，会自动再写一遍，最多两遍
    pub fn size_of(&mut self, id: u64) -> [f32; 2] {
        let v = self.mem.size.get(&id).copied().unwrap_or_default();
        self.f.reads.push((id, v));
        v
    }
    /// 按键取 id（不看写在哪）：先读后写的节点用
    pub fn peek_id(&self, key: u64) -> u64 {
        mix(self.stack.last().map_or(0, |s| s.1), key) | 1
    }
    /// id 是 peek_id 那个的叶子
    pub fn leaf_peeked(&mut self, st: &'static Skin, key: u64) {
        let id = self.peek_id(key);
        self.open(st, key);
        self.top().id = id;
        self.close();
    }

    /// 滚动的区域（样式写 scrolls）：f 写的第一个节点是内容，怎么滚由 s 定
    #[track_caller]
    pub fn scroller<R>(&mut self, st: &'static Skin, key: u64, s: Rc<dyn Scroller>, f: impl FnOnce(&mut Self) -> R) -> R {
        let id = self.open(st, key);
        let at = self.f.scrollers.len() as u64;
        self.f.scrollers.push(s);
        self.top().extra = at;
        self.scrolls.push((self.f.rows.len() as u32 - 1, id));
        let r = f(self);
        self.scrolls.pop();
        self.close();
        r
    }
    /// 外面最近的滚动区域里的条目（样式写了 reveal、reveal_kids 的）滚进视口才入场。open 为假时全部原地淡出
    pub fn entrance(&mut self, open: bool, e: Entry) {
        self.entrance_round(open, e, 0);
    }
    /// 同 entrance，round 变了（换了一页内容）就像刚打开一样，看得见的条目从上往下重新排一波
    pub fn entrance_round(&mut self, open: bool, e: Entry, round: u64) {
        if let Some(&(row, _)) = self.scrolls.last() {
            self.f.entries.push((row, open, e, round));
        }
    }
    /// 外面最近的滚动区域里，n 行等高的内容此刻要建哪几行（上下各多一屏）
    pub fn in_view(&mut self, n: usize, pitch: f32) -> std::ops::Range<usize> {
        let Some(&(row, id)) = self.scrolls.last() else { return 0..n };
        let h = self.size_of(id)[1];
        let y = self.mem.scroll.get(&id).map_or(0.0, |s| s[1]);
        let from = (((y - h) / pitch).floor().max(0.0) as usize).min(n);
        let to = (((y + 2.0 * h) / pitch).ceil().max(0.0) as usize).clamp(from, n);
        let total = n as f32 * pitch;
        self.f.windows.push((row, from as f32 * pitch, if to == n { f32::INFINITY } else { to as f32 * pitch }, total));
        from..to
    }

    /// 只建看得见的行
    #[track_caller]
    pub fn list(&mut self, view: &'static Skin, inner: &'static Skin, n: usize, est: f32, over: f32, mut each: impl FnMut(&mut Self, usize)) {
        let id = self.open(view, 0);
        let seen = self.mem.size.get(&id).copied().unwrap_or_default();
        self.f.reads.push((id, seen));
        let y = self.mem.scroll.get(&id).map_or(0.0, |s| s[1]);
        let m = self.mem.lists.entry(id).or_insert_with(|| ListMem::new(n, est));
        if m.len() != n {
            *m = ListMem::new(n, est);
        }
        let from = m.at((y - over).max(0.0));
        let to = (m.at(y + seen[1] + over) + 1).min(n);
        let (top, bottom) = (m.sum(from), m.sum(n) - m.sum(to));
        let spacer = |h: f32| row().h(h).fixed();
        let (top, bottom) = (self.styled(spacer(top)), self.styled(spacer(bottom)));
        self.open(inner, 0);
        self.leaf(top, 1);
        let first_row = self.f.rows.len() as u32;
        for i in from..to {
            each(self, i);
        }
        self.leaf(bottom, 2);
        self.close();
        self.f.lists.push(ListUse { id, from: from as u32, to: to as u32, first_row });
        self.close();
    }
}
