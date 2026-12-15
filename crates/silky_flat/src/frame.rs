//! 一张平表：行，以及行带着的字、事件、内嵌的平表。写表的笔 [`Ui`] 在 ui.rs

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use crate::*;
use smallvec::SmallVec;

use crate::edit::Edit;
use crate::rise::{Arranged, RiseText};
use crate::style::*;

/// 行的记号（Row::flags 的低 16 位；高 16 位是颜色的编号，0 为用样式里的）
pub(crate) mod flag {
    /// 收得到鼠标：有事件、光标样子、悬停或按下的外观
    pub const HIT: u32 = 1;
    /// 挡住排在前面的：它们既不算悬停，也收不到鼠标
    pub const BLOCK: u32 = 1 << 1;
    /// 图标（extra 是编号）
    pub const ICON: u32 = 1 << 2;
    /// 应用自己画的（extra 是 Frame::draws 里的编号）
    pub const DRAW: u32 = 1 << 3;
    /// 内嵌的平表（extra 是 Frame::tables 里的编号）
    pub const EMBEDDED: u32 = 1 << 4;
    /// 字变了时旧字飘走、新字升起
    pub const SWAP: u32 = 1 << 5;
    /// 字上反复扫过流光（提亮的字色，见 motion.rs 的 lift）
    pub const SHIMMER: u32 = 1 << 6;
    /// 图标一直转
    pub const SPIN: u32 = 1 << 7;
    /// 向外泛开的光晕
    pub const PULSE: u32 = 1 << 8;
    /// 收着的折叠块
    pub const CLOSED: u32 = 1 << 9;
    /// 有移动亮条的栏、栏里的按钮（圆角是 num[3]）
    pub const BAR: u32 = 1 << 10;
    pub const CELL: u32 = 1 << 11;
    /// 停在选中的按钮上的亮条：不跟光标，换了直接落过去
    pub const MARK: u32 = 1 << 12;
    /// 亮条、按钮归另一组
    pub const ALT: u32 = 1 << 13;
    /// 点它不挪走焦点
    pub const KEEP: u32 = 1 << 14;
    /// 字跟着会滑的灰条染色（染成的颜色是 extra，见 Ui::text_tint）
    pub const TINT: u32 = 1 << 15;
    pub const INK_SHIFT: u32 = 16;
}

/// 一行就是一个节点。全是定长的数，按字节比
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub struct Row {
    pub id: u64,
    /// 内容的散列（字与各段样式），0 没有字
    pub text: u64,
    pub(crate) style: u64,
    pub(crate) tstyle: u64,
    /// 整块挪多少（x、y）、少了多少不透明度、另用（入场的延迟、亮条的圆角、图标转了几圈、从多远处走过来）
    pub num: [f32; 4],
    /// 子树行数（含自己）
    pub len: u32,
    pub flags: u32,
    pub extra: u64,
}

impl Row {
    #[inline]
    pub(crate) fn style(&self) -> &'static Skin {
        // SAFETY: 只由 Ui 写入，指向 'static 的样式，或指向这一张、上一张表的样式内存（两张交替用，比的时候都还在）
        unsafe { &*(self.style as *const Skin) }
    }
    #[inline]
    pub(crate) fn ty(&self) -> Option<&'static Type> {
        // SAFETY: 只由 Ui 写入 'static 的字样
        (self.tstyle != 0).then(|| unsafe { &*(self.tstyle as *const Type) })
    }
    #[inline]
    pub(crate) fn ink(&self) -> Ink {
        Ink((self.flags >> flag::INK_SHIFT) as u16)
    }
    #[inline]
    pub(crate) fn is(&self, f: u32) -> bool {
        self.flags & f != 0
    }
    /// Frame::draws 里的编号。亮条还用最高两位记回弹、撞墙选项
    pub(crate) fn draw_index(&self) -> usize {
        ((self.extra & !(crate::ui::STRIP_BOUNCE | crate::ui::STRIP_HITS | crate::ui::STRIP_LINK | crate::ui::STRIP_DRAWER | crate::ui::STRIP_SOFT_ENTRY)) >> 32) as usize
    }
    /// 有字要排。按内容定高的内嵌界面也量，但不是字
    #[inline]
    pub(crate) fn worded(&self) -> bool {
        self.text != 0 && !self.is(flag::EMBEDDED)
    }
    /// 一段逐字入场的字（见 Ui::prose）
    #[inline]
    pub(crate) fn prose(&self) -> bool {
        self.is(flag::DRAW) && self.text != 0 && self.tstyle == 0
    }
    /// 上下缘渐隐多高（见 Ui::veil）
    pub(crate) fn veil(&self) -> Option<[f32; 2]> {
        let st = self.style();
        (st.clip && !st.scroll && self.extra != 0 && self.flags & (flag::DRAW | flag::ICON | flag::BAR | flag::EMBEDDED) == 0)
            .then(|| [f32::from_bits(self.extra as u32), f32::from_bits((self.extra >> 32) as u32)])
    }
}

/// 一段字的样式
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Span {
    pub len: u32,
    pub ty: &'static Type,
}

/// 一行上登记的事件
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum On {
    Press,
    /// 按下的那一刻
    Down,
    /// 光标进来、离开
    Hover,
    /// 按住了拖
    Drag,
    /// 滚动的区域被滚了
    Scroll,
    /// 右键（触屏上是长按）
    Context,
    /// 按在这一块外面
    Outside,
    /// 输入行的内容变了、回车、失去焦点
    Change,
    Submit,
    Blur,
}

/// 按字节放在表里的闭包怎么调：参数是闭包的地址、应用状态、上下文、附带的值（悬停是 1 / 0，拖动见 Drag）
pub(crate) type Thunk<A> = unsafe fn(*const u8, &mut A, &mut Fx<'_, A>, u64);

/// 按住了拖：光标在节点里的哪（按节点的宽高算，左上角是 (0, 0)、右下角是 (1, 1)，拖出去了会超出）
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Drag {
    pub at: Point<f32>,
    pub phase: DragPhase,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DragPhase {
    Start,
    Move,
    End,
}

impl Drag {
    /// 装进事件附带的值：x 是完整的，y 舍掉最低两位放阶段
    pub(crate) fn pack(self) -> u64 {
        let phase = self.phase as u32;
        u64::from(self.at.x.to_bits()) | u64::from(self.at.y.to_bits() & !3 | phase) << 32
    }
    pub(crate) fn unpack(v: u64) -> Self {
        let y = (v >> 32) as u32;
        let phase = match y & 3 {
            0 => DragPhase::Start,
            1 => DragPhase::Move,
            _ => DragPhase::End,
        };
        Self { at: Point::new(f32::from_bits(v as u32), f32::from_bits(y & !3)), phase }
    }
}

/// 一块滚动的区域怎么滚（滚轮、惯性、越界回弹）由应用定，引擎只按它给的偏移挪内容。
///
/// 滚动每帧在 CPU 上走一遍 step、改写节点的偏移，没有像别的动画那样做成一层交给显卡按时刻求值、场景不变时走重放：
/// 滑行、回弹本来是闭式曲线，做得到，但每帧在这里花的只有约 0.04ms（app 的 root_test::frame_costs，release，
/// 长对话里滚 153 帧，最多 0.25ms），拖动跟手时每个事件都变、本来就省不了。多一层的复杂换不来看得见的差别
pub trait Scroller {
    /// 排好了：视口此刻在窗口里的范围、内容多高（逻辑像素）
    fn measured(&self, view: Rect<Px>, content: f32);
    /// 走到 now：滚了多少（逻辑像素，向下为正）、还在不在动
    fn step(&self, now: Instant, scale: f32) -> (f32, bool);
    /// 滚轮。返回 false 时让给外面的
    fn wheel(&self, e: &WheelInput) -> bool;
    /// 横着滚：量的是内容多宽，偏移是横的
    fn sideways(&self) -> bool {
        false
    }
    /// 内容里从 top 到 bottom（逻辑像素）要看得见：在视口外就滚过去（Tab 切到那里）
    fn reveal(&self, _top: f32, _bottom: f32) {}
}

/// 滚动区域里的条目（样式写了 reveal 的）怎么入场：滚进视口时淡入、走到位，完全滚出去就复位，再滚回来重新入场
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Entry {
    pub secs: f32,
    pub curve: Curve,
    /// 打开时头一个等多久、相邻两个错开多久
    pub delay: f32,
    pub stagger: f32,
    /// 滚动途中排队最多等多久
    pub lag: f32,
    /// 从多远处过来
    pub shift: f32,
}

/// 一行输入：哪一行，是哪个 Edit，怎么从应用状态里取出来
pub(crate) struct EditUse<A: 'static> {
    pub row: u32,
    /// 字在哪一行上
    pub seat: u32,
    pub id: u64,
    pub at: u32,
    pub len: u32,
    pub call: Getter<A>,
}

pub(crate) type Getter<A> = unsafe fn(*const u8, &mut A) -> Option<&mut Edit>;

/// 怎么取出一个 Edit：闭包的字节拷了一份，表换了也还在
pub(crate) struct Get<A: 'static> {
    bytes: Box<[std::mem::MaybeUninit<u128>]>,
    call: Getter<A>,
}

impl<A> Get<A> {
    pub fn get<'x>(&self, a: &'x mut A) -> Option<&'x mut Edit> {
        // SAFETY: 同 Fire::run
        unsafe { (self.call)(self.bytes.as_ptr().cast(), a) }
    }
}

pub(crate) struct Act<A: 'static> {
    pub row: u32,
    pub on: On,
    pub len: u32,
    pub at: u32,
    pub call: Thunk<A>,
}

impl<A> Clone for Act<A> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<A> Copy for Act<A> {}

/// 一段要跑的事件：闭包的字节拷了一份，表换了也还在
pub struct Fire<A: 'static> {
    bytes: smallvec::SmallVec<[std::mem::MaybeUninit<u128>; 2]>,
    call: Thunk<A>,
    arg: u64,
}

impl<A> Fire<A> {
    /// 同一件事，附带的值换成 arg
    pub(crate) fn with(&self, arg: u64) -> Self {
        Self { bytes: self.bytes.clone(), call: self.call, arg }
    }

    pub fn run(&self, a: &mut A, fx: &mut Fx<'_, A>) {
        // SAFETY: bytes 是登记时按同一个闭包类型写下的字节（对齐 16），闭包是 Copy 的
        unsafe { (self.call)(self.bytes.as_ptr().cast(), a, fx, self.arg) }
    }
}

/// 应用自己画的一块此刻的样子
#[derive(Clone, Copy, Debug)]
pub struct Drawn {
    pub bounds: Rect<Px>,
    /// 没取整到像素的：里面还要再分的从它算起，边才与直接排版出来的一样
    pub exact: Rect<Px>,
    /// 样式里的底色（过渡途中的是此刻的颜色）：引擎自己不画它
    pub fill: Hsl,
    /// 圆角；亮条的跟着指着的按钮
    pub radius: f32,
    /// 亮条显现的程度，别的都是 1。整块的不透明度另算（Pane::opacity）
    pub alpha: f32,
}

/// 栏里的一个按钮此刻的样子（见 Ui::draw_seats）：静止时在哪（带着画它的那一行此刻的位移）、此刻在哪、多透明
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Seat {
    pub rest: Rect<Px>,
    pub at: Rect<Px>,
    pub opacity: f32,
}

/// 一段逐字入场的字（见 Ui::prose）
pub(crate) struct Prose {
    pub text: RefCell<RiseText>,
    /// 它的动画时间轴上的此刻
    pub time: Rc<Cell<f64>>,
    /// 这一帧排好的，等着画
    pub placed: RefCell<Option<Arranged>>,
}

/// 一行摆在哪：静止时的、此刻的（含动画、滚动），都是窗口坐标
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spot {
    pub rest: Rect<Px>,
    pub at: Rect<Px>,
}

/// 见 Ui::cue
pub(crate) struct Cue {
    pub row: u32,
    pub ask: Rc<dyn Fn(&Spot) -> bool>,
    pub take: Rc<dyn Fn() -> bool>,
    pub asked: Cell<bool>,
}

/// 见 Ui::watch
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Watch {
    Still,
    /// 还在动，要下一帧
    Moving,
    /// 表要重写
    Rewrite,
}

/// 应用自己画的一块（玻璃……），用 Pane 的绘制接口画
pub(crate) type Draw = Rc<dyn Fn(&Drawn, &[Seat], &mut Pane)>;
/// 按内容定高的内嵌界面：在哪一行、给它多宽时它多大、告诉它外面是谁（它高矮变了外面要重新排）
pub(crate) struct Fit {
    pub row: u32,
    /// 按给的宽度量多大；第二个为 true 时要伸缩途中没对齐到像素的大小（见 Engine::unsnapped）
    pub gauge: Rc<dyn Fn(Option<f32>, bool) -> Size<f32>>,
    pub tell: Rc<dyn Fn(TickHandle)>,
}

/// 一次写出来的东西。两份交替用，稳定之后不再分配
pub(crate) struct Frame<A: 'static> {
    pub pose_epoch: u64,
    pub pose_groups: Vec<u32>,
    pub rows: Vec<Row>,
    pub parent: Vec<u32>,
    pub tref: Vec<(u32, u32)>,
    pub bytes: String,
    pub spans: Vec<Span>,
    /// (行, spans 里从哪开始, 几段)
    pub sref: Vec<(u32, u32, u32)>,
    pub acts: Vec<Act<A>>,
    pub edits: Vec<EditUse<A>>,
    /// 按在哪一行上就是要编辑哪一个（见 Ui::leads_to）
    pub leads: Vec<(u32, u64)>,
    pub bump: Vec<std::mem::MaybeUninit<u128>>,
    /// 装箱：行里存的是它的地址，加长时不能挪
    #[allow(clippy::vec_box)]
    pub styles: Vec<Box<Skin>>,
    pub styles_used: usize,
    /// 读过的排版结果（哪个节点，读到的值）：排完对不上就再写一遍
    pub reads: Vec<(u64, [f32; 2])>,
    pub lists: Vec<ListUse>,
    pub draws: Vec<Draw>,
    /// 要知道栏里各个按钮在哪的（见 Ui::draw_seats）
    pub seats: Vec<u32>,
    pub tables: Vec<crate::table::TableView<A>>,
    pub fits: Vec<Fit>,
    /// 触屏上一碰就算按下的行（见 Ui::holds）
    pub holds: Vec<u32>,
    pub proses: Vec<Prose>,
    /// 与各段字一起按先后排队的（见 Ui::cue）：哪一行、登记、兑现，这一帧登记了没有
    pub cues: Vec<Cue>,
    /// 各段字都排好之后做的（见 Ui::after_prose）
    pub afters: Vec<Rc<dyn Fn()>>,
    /// 要知道摆在哪的行；返回 true 要再写一遍
    #[allow(clippy::type_complexity)]
    pub spots: Vec<(u32, Rc<dyn Fn(&Spot) -> bool>)>,
    pub watches: Vec<Rc<dyn Fn(f64) -> Watch>>,
    #[allow(clippy::vec_box)]
    pub shadows: Vec<Box<[Shadow; 2]>>,
    pub shadows_used: usize,
    pub scrollers: Vec<Rc<dyn Scroller>>,
    /// 哪一行（滚动的区域）里的条目会入场，此刻开着没有，第几轮（见 Ui::entrance_round）
    pub entries: Vec<(u32, bool, Entry, u64)>,
    /// 刚出现时从别处走来的（见 Ui::come）
    pub comes: Vec<Come>,
    /// 按曲线挪开、淡化的（见 Ui::sweep），从哪一刻算起
    pub sweeps: Vec<Sweep>,
    pub swept: Vec<(u32, u32)>,
    /// 引擎每帧按曲线挪开、淡化的（见 Ui::swing），按行排好
    pub swings: Vec<Swing>,
    /// 只建了一段的等高行：在哪个滚动区域里、从多高到多高、总共多高
    pub windows: Vec<(u32, f32, f32, f32)>,
    /// 到这时为止一直要下一帧
    pub until: f64,
    /// 下一帧再写一遍
    pub again: bool,
}

/// 一行刚出现时从哪走来：挪开的 x、y，少了的不透明度，等多少秒
#[derive(Clone, Copy)]
pub(crate) struct Come {
    pub row: u32,
    pub from: [f32; 3],
    pub delay: f32,
}

pub(crate) struct Sweep {
    pub row: u32,
    pub motion: Motion,
    pub born: f64,
}

/// 引擎每帧求值的一块（见 Ui::swing）
pub(crate) struct Swing {
    pub row: u32,
    pub motion: Motion,
    pub born: f64,
    /// 已经按落定的样子摆过了
    pub rested: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ListUse {
    pub id: u64,
    pub from: u32,
    pub to: u32,
    pub first_row: u32,
}

impl<A> Default for Frame<A> {
    fn default() -> Self {
        Self {
            pose_epoch: 0,
            pose_groups: Vec::new(),
            rows: Vec::new(),
            parent: Vec::new(),
            tref: Vec::new(),
            bytes: String::new(),
            spans: Vec::new(),
            sref: Vec::new(),
            acts: Vec::new(),
            edits: Vec::new(),
            leads: Vec::new(),
            bump: Vec::new(),
            styles: Vec::new(),
            styles_used: 0,
            reads: Vec::new(),
            lists: Vec::new(),
            draws: Vec::new(),
            seats: Vec::new(),
            tables: Vec::new(),
            fits: Vec::new(),
            holds: Vec::new(),
            proses: Vec::new(),
            cues: Vec::new(),
            afters: Vec::new(),
            spots: Vec::new(),
            watches: Vec::new(),
            shadows: Vec::new(),
            shadows_used: 0,
            scrollers: Vec::new(),
            entries: Vec::new(),
            comes: Vec::new(),
            sweeps: Vec::new(),
            swept: Vec::new(),
            swings: Vec::new(),
            windows: Vec::new(),
            until: 0.0,
            again: false,
        }
    }
}

impl<A> Frame<A> {
    pub fn clear(&mut self) {
        self.pose_epoch = 0;
        self.pose_groups.clear();
        self.rows.clear();
        self.parent.clear();
        self.tref.clear();
        self.bytes.clear();
        self.spans.clear();
        self.sref.clear();
        self.acts.clear();
        self.edits.clear();
        self.leads.clear();
        self.bump.clear();
        self.styles_used = 0;
        self.reads.clear();
        self.lists.clear();
        self.draws.clear();
        self.seats.clear();
        self.tables.clear();
        self.fits.clear();
        self.holds.clear();
        self.proses.clear();
        self.cues.clear();
        self.afters.clear();
        self.spots.clear();
        self.watches.clear();
        self.shadows_used = 0;
        self.scrollers.clear();
        self.entries.clear();
        self.comes.clear();
        self.sweeps.clear();
        self.swept.clear();
        self.swings.clear();
        self.windows.clear();
        self.until = 0.0;
        self.again = false;
    }

    /// 一行的字
    pub fn text(&self, row: usize) -> &str {
        let (a, n) = self.tref[row];
        &self.bytes[a as usize..(a + n) as usize]
    }

    /// 一行的字各段的样式（只有一种的是空的）
    pub fn spans(&self, row: usize) -> &[Span] {
        self.sref.binary_search_by_key(&(row as u32), |x| x.0).map_or(&[][..], |k| {
            let (_, at, n) = self.sref[k];
            &self.spans[at as usize..(at + n) as usize]
        })
    }

    /// 闭包按字节放进这一张表的内存，返回放在哪
    pub fn keep<F: Copy + 'static>(&mut self, f: F) -> u32 {
        const { assert!(align_of::<F>() <= 16, "闭包带的东西对齐太大") };
        let at = self.bump.len();
        self.bump.resize(at + size_of::<F>().div_ceil(16), std::mem::MaybeUninit::uninit());
        // SAFETY: 刚留出来的地方够大，Vec<u128> 对齐 16
        unsafe { self.bump.as_mut_ptr().add(at).cast::<F>().write(f) };
        at as u32
    }

    /// row 上登记的 on 这种事件
    pub fn act(&self, row: u32, on: On) -> Option<&Act<A>> {
        self.acts.binary_search_by_key(&(row, on), |a| (a.row, a.on)).ok().map(|k| &self.acts[k])
    }

    /// 一行在哪几层 sweep 里，由外到里
    pub fn swept(&self, row: u32) -> SmallVec<[usize; 4]> {
        let on = |s: &Sweep| s.row <= row && row < s.row + self.rows[s.row as usize].len;
        (0..self.sweeps.len()).filter(|&k| on(&self.sweeps[k])).collect()
    }

    pub fn is_swept(&self, row: u32) -> bool {
        let k = self.swept.partition_point(|&(start, _)| start <= row);
        k > 0 && row < self.swept[k - 1].1
    }

    /// 第 row 行自己按曲线走的（见 Ui::swing）
    pub fn swing_of(&self, row: u32) -> Option<&Swing> {
        self.swings.binary_search_by_key(&row, |s| s.row).ok().map(|k| &self.swings[k])
    }

    /// 从 row 起的一块里没有引擎自己画的
    pub fn only_drawn(&self, row: u32) -> bool {
        let end = row + self.rows[row as usize].len;
        self.rows[row as usize..end as usize].iter().all(|r| {
            let p = &r.style().paint;
            r.is(flag::DRAW | flag::EMBEDDED) || (r.tstyle == 0 && !r.is(flag::ICON | flag::BAR) && p.fill == Ink(0) && p.stroke == Ink(0) && p.shadows.is_empty())
        })
    }

    /// 怎么取出 e 那个 Edit
    pub fn getter(&self, e: &EditUse<A>) -> Get<A> {
        Get { bytes: self.bump[e.at as usize..(e.at + e.len) as usize].into(), call: e.call }
    }

    /// 取出来稍后跑：闭包的字节拷一份
    pub fn fire(&self, a: &Act<A>, arg: u64) -> Fire<A> {
        let end = a.at + a.len;
        Fire { bytes: smallvec::SmallVec::from_slice(&self.bump[a.at as usize..end as usize]), call: a.call, arg }
    }
}
