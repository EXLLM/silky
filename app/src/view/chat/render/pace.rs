//! 每帧先走的 pace：哪些消息要画、载入与回收；消息框的样子与列表的座位（滚动在座位里、排好版之后走）。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use silky_flat::rise::CharRiseConfig;
use silky_flat::rise::RiseCache;
use silky_flat::*;
use silky_flat::{Flat, Scroller, Step, Ui};

use crate::consts::*;
use crate::data::store::{AttachKind, GlassSettings, Settings, Store, Surface};
use crate::motion::scroll::{Scroll, ScrollMode};
use crate::shared::ViewSharedState;
use crate::text::height_index::{measure_budget, Seg};
use crate::text::message::{Message, Role, ThinkFrame};
use crate::theme::Theme;
use crate::view::chat::avatars::Avatars;
use crate::view::chat::md_motion::Enter;
use crate::view::chat::md_render::{Fonts, CULL_MARGIN, RIDE_MARGIN, THINK_PAD_B};
use crate::view::chat::msg_actions::RevealState;
use crate::view::chat::profile::{self, HeadFrame, HeadPose};
use crate::view::chat::sources::SourcesFrame;
use crate::view::widgets::scroll_reveal::{reveals, TRIGGER_PX};
use crate::view::widgets::thumbs::Thumb;
use crate::view::{ChatRoot, ChatView, World};

use super::*;

/// 抽屉虚化超过这个程度时内容基本看不见：还没开始的加载动画先等着，抽屉收起时再播
pub(in crate::view) const LOAD_HOLD_BLUR: f32 = 0.95;
/// 打开对话后的这么多帧里出现的消息参与自上而下的错开（头一两帧高度还是估计值，多留几帧）。
/// 之后滚动进视口的消息立即开始加载，不再按位置推迟
pub(in crate::view) const LOAD_WAVE_FRAMES: u8 = 4;

/// 消息正文的加载动画何时开始：hold 时先不开始（看不见），delay 为开始前再等的时间
#[derive(Clone, Copy)]
pub(in crate::view) struct LoadGate {
    pub(in crate::view) hold: bool,
    pub(in crate::view) delay: f64,
}

/// 刚发出的提问带着的附件：时长、从下方多远处升上来、相邻两个错开多久；附件先出来，文字晚 ATTACH_LEAD
pub(super) const ATTACH_IN_SEC: f32 = 0.6;
pub(super) const ATTACH_IN_RISE: f32 = 18.0;
pub(super) const ATTACH_IN_STAGGER: f32 = 0.07;
pub(super) const ATTACH_LEAD: f64 = 0.3;

/// 思考过程展开时的宽度，还不知道消息列表多宽时用（只有头一帧）
pub(super) const THINK_FALLBACK_W: f32 = 480.0;
/// 思考过程的字：正文颜色往次要文字的颜色退这么多
pub(super) const THINK_INK: f32 = 0.5;
/// 回复对话框的最小宽度：等待首字时是一个小框，文字到了再拉伸开
pub(super) const BOX_MIN_W: f32 = 56.0;
/// 视口宽度变化小于这个比例时，换宽度后各消息仍按旧的高度估计（见 update_layout_gen）
pub(super) const RESCALE_MIN: f32 = 0.12;
/// 多功能栏的按钮：图标 + 文字，光标停上去时铺一层药丸形的底色。一排按钮不另加底板与投影（没有外框）
pub(super) const ACTION_H: f32 = 30.0;
/// 按钮左右内边距。整排往外挪出这么多：首个（用户消息是末个）按钮的图标与消息的文字边缘对齐，悬停底色伸到外面
pub(super) const BTN_PAD: f32 = 10.0;
/// 消息区上、下缘的渐隐高度：上缘盖过顶栏，内容到顶栏下面才开始变淡
pub(super) const TOP_FADE: f32 = TOP_BAR_H + 8.0;
pub(in crate::view) const BOTTOM_FADE: f32 = CHAT_BLEED + PAD_PX;
/// 工具栏伸进下缘的留白时：只渐隐最后这一点，不把工具栏也淡掉
pub(super) const BOTTOM_FADE_BAR: f32 = 16.0;
/// 气泡入场时离就位处的竖直距离
pub(super) const SURFACE_SHIFT: f32 = 12.0;
/// 工具栏随加载动画入场：从下方这么远升上来（px）、起始模糊（px），排进加载的波时当作这么多个字
pub(super) const TOOLBAR_RISE: f32 = 6.0;
pub(super) const TOOLBAR_BLUR: f32 = 4.0;
pub(super) const TOOLBAR_CHARS: usize = 6;
/// 水滴分裂（见 msg_actions.rs、goo.rs）：大气泡拽到门限时往外鼓多少（px）；水滴与气泡连着时的融合半径（px）、颈最粗时占水滴直径的几成；
/// 水滴展开略过整宽时每多 1 往外鼓多少（px）；按钮跟着展开出来时从锚定那头滑过来的距离与起始模糊（px）
pub(super) const SWELL_PX: f32 = 3.0;
pub(super) const DROP_MERGE: f32 = 18.0;
pub(super) const NECK_W: f32 = 0.6;
pub(super) const PILL_OVER: f32 = 40.0;
pub(super) const ACTION_SLIDE: f32 = 10.0;
pub(super) const ACTION_HAZE: f32 = 3.0;

/// 收起的消息高度收到这个比例时内容已经淡完
pub(super) const COLLAPSE_FADE_END: f32 = 0.3;
/// 删除滑出去的距离：还不知道列表多宽时用它
pub(super) const LEAVE_FALLBACK: f32 = 480.0;
/// 隐藏了的消息（不发给 AI）画得多淡
pub(super) const GHOST_ALPHA: f32 = 0.45;
/// 只量高度的消息排在这么远的地方（见 Seg::Measure）
pub(super) const MEASURE_Y: f32 = -1_000_000.0;

/// 两种对话框此刻的样子（设置里调的，见 box_settings.rs）
#[derive(Clone, Copy)]
pub(super) struct BoxLook {
    /// 回复、提问各自显示在对话框里（设置里的开关）
    pub(super) reply_box: bool,
    pub(super) user_box: bool,
    pub(super) bot_bg: Hsl,
    pub(super) user_bg: Hsl,
    /// 对话框里的文字颜色，按框的深浅自动取
    pub(super) bot_fg: Hsl,
    pub(super) user_fg: Hsl,
    /// 回复对话框里的 Markdown 配色
    pub(super) md: Theme,
    /// 文字直接铺在页面上时的颜色与 Markdown 配色
    pub(super) page_fg: Hsl,
    pub(super) page_md: Theme,
    /// 两种对话框的深色程度（玻璃按它决定怎么保证文字可读）
    pub(super) bot_dark: f32,
    pub(super) user_dark: f32,
    pub(super) glass: GlassSettings,
}

impl BoxLook {
    pub(super) fn new(theme: &Theme, st: &Settings) -> Self {
        // 统一强调色开着：对话框跟着主题走（回复用面板色，提问用强调色），透明度仍用对话框设置里的
        let (bot_bg, user_bg) = if crate::theme::look().unified_accent {
            (crate::util::alpha_linear(theme.panel, st.bubble(true, theme.dark).alpha), crate::util::alpha_linear(theme.accent, st.bubble(false, theme.dark).alpha))
        } else {
            (st.bubble(true, theme.dark).color(), st.bubble(false, theme.dark).color())
        };
        // 透明的液态玻璃透出的是页面，字按页面的颜色取，不按对话框的颜色
        let clear = |s| crate::view::widgets::blur::glass_of(&st.glass, s).is_some_and(|g| g.clear());
        let (page_fg, page_k) = if crate::theme::chat_on_sky() { (crate::theme::sky_ink(), 1.0) } else { (theme.bot_fg, if theme.dark { 1.0 } else { 0.0 }) };
        let on = |bg, s| {
            if clear(s) { (page_fg, page_k) } else { theme.ink_on(bg)
            }
        };
        let (bot_fg, k) = on(bot_bg, Surface::Reply);
        let (user_fg, user_dark) = on(user_bg, Surface::User);
        let page_md = if page_k > 0.0 { theme.on_box(page_fg, page_k) } else { *theme };
        Self { reply_box: st.reply_box, user_box: st.user_box, bot_bg, user_bg, bot_fg, user_fg, md: theme.on_box(bot_fg, k), page_fg, page_md, bot_dark: k, user_dark, glass: st.glass }
    }
}

/// 工具栏玻璃上的字的颜色：和消息框同参数时按那个框里的字取，否则按工具栏按钮的颜色
pub(super) fn fg_ink(theme: &Theme, match_box: bool, is_user: bool, look: &BoxLook) -> Hsl {
    if !match_box {
        theme.head
    } else if is_user {
        look.user_fg
    } else {
        look.bot_fg
    }
}

/// 滚动不重写表能到哪（见 ChatView::ride_frame）：位置在 (lo, hi) 里
pub(in crate::view) struct Riding {
    pub(super) lo: f32,
    pub(super) hi: f32,
    /// 滚到这些位置时第几条消息（或它的头像行）整个看不见了：复位它，再滚回来就要重写。(位置, 从上缘出去, 第几条)
    pub(super) outs: Vec<(f32, bool, usize)>,
}

impl Default for Riding {
    fn default() -> Self {
        Self { lo: f32::NEG_INFINITY, hi: f32::INFINITY, outs: Vec::new() }
    }
}


/// 光标停在哪一行说明、哪一张思考过程的标题、哪一次本地工具调用上
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::view) enum Hot {
    Think(u64, usize),
    Note(u64),
    Call(u64, usize),
}

/// 排好版之后滚动怎么落：照常走，还是贴到底
#[derive(Clone, Copy, PartialEq)]
pub(in crate::view) enum Land {
    Step,
    /// 刚打开对话，高度量完之前贴在底部（见 Scroll::pin_bottom）
    Open,
    /// 宽度刚变过、吸附着底部：重新分行后当帧落到底（见 Scroll::reflowed）
    Reflow,
}

thread_local! {
    /// 消息区的高度跟着变的输入框那一块（视觉小说页面里消息区定高，不跟）：见 ListSeat::step
    static INPUT_FIT: RefCell<std::rc::Weak<FlatView<World>>> = RefCell::new(std::rc::Weak::new());
}

/// 每帧由根告诉：消息区此刻的高度跟着哪一块输入框变（None 为不跟）
pub(in crate::view) fn follow_input(input: Option<&Flat<World>>) {
    INPUT_FIT.with(|c| *c.borrow_mut() = input.map_or_else(std::rc::Weak::new, Rc::downgrade));
}

/// 消息列表的滚动：排好版、量出这一帧的内容高度之后才走（排版之前 ChatView 只按估计的高度看一眼，见 ChatView::ahead）
pub(in crate::view) struct ListSeat {
    pub(super) shared: Rc<ViewSharedState>,
    pub(super) scroll: Rc<RefCell<Scroll>>,
    /// 走之前的样子：同一时刻又排了一遍（量出的高度变了）时从它重走
    pub(super) base: RefCell<Option<(Instant, Scroll, f32)>>,
    /// 此刻滚到哪（没有对齐）
    pub(super) pos: Rc<Cell<f32>>,
    /// 上一帧画出来的位置：内容挪了多少要告诉水面（见 fluid::slide）
    pub(super) shown: Cell<f32>,
    pub(in crate::view) land: Cell<Land>,
    /// 取消编辑刚过：输入框收回去带来的视口变化黏滞地弹一下（见 Scroll::viewport_changed）
    pub(super) bounce: Cell<bool>,
    /// 上一帧的视口高度：变了就让贴底的滚动位置同步
    pub(super) last_vh: Cell<f32>,
    pub(super) view: Cell<Rect<Px>>,
    pub(super) content: Cell<f32>,
    /// 尺寸变了：要整个推进一遍
    pub(super) turned: Cell<bool>,
    /// 整列排版时舍掉的零头之和（工具栏区域、头像行、收起中的高度，见 Seat::fine）：内容实际比排出来的高这么多
    pub(super) fold: Cell<f32>,
    pub(super) wheels: RefCell<Vec<(WheelInput, Instant)>>,
}

impl ListSeat {
    pub(in crate::view) fn new(shared: Rc<ViewSharedState>, pos: Rc<Cell<f32>>, scroll: Rc<RefCell<Scroll>>) -> Self {
        Self {
            shared,
            scroll,
            base: RefCell::new(None),
            pos,
            shown: Cell::new(0.0),
            land: Cell::new(Land::Step),
            bounce: Cell::new(false),
            last_vh: Cell::new(0.0),
            view: Cell::default(),
            content: Cell::new(0.0),
            turned: Cell::new(false),
            fold: Cell::new(0.0),
            wheels: RefCell::default(),
        }
    }

    /// 消息区在窗口里的上缘与高度（连顶栏底下、输入框底下的两截）
    pub(in crate::view::chat) fn clip(&self) -> (f32, f32) {
        let v = self.view.get();
        (f32::from(v.top()), f32::from(v.height))
    }

    pub(in crate::view::chat) fn pos(&self) -> f32 {
        self.pos.get()
    }
}

impl Scroller for ListSeat {
    fn measured(&self, view: Rect<Px>, content: f32) {
        self.view.set(view);
        self.content.set(content);
        // 视口（滚动的计算、列表的起点）从顶栏下面算，不算伸到输入框底下的那一截
        let v = ((f32::from(view.width) * 100.0).round() / 100.0, ((f32::from(view.height) - CHAT_BLEED - TOP_BAR_H).max(0.0) * 100.0).round() / 100.0);
        let s = &self.shared;
        let moved = s.viewport.replace(v) != v;
        // 停在顶栏按钮、输入框上的光标碰不到滑过的消息
        s.area.set([f32::from(view.left()), f32::from(view.top()) + TOP_BAR_H, v.0, v.1]);
        let h = content - TOP_BAR_H;
        if moved | ((s.content_h.replace(h) - h).abs() > 0.5) {
            self.turned.set(true);
        }
    }

    fn step(&self, now: Instant, scale: f32) -> (f32, bool) {
        let mut s = self.scroll.borrow_mut();
        {
            // 同一时刻又排了一遍：从走之前接着走，按这一遍量出的高度
            let mut base = self.base.borrow_mut();
            match &*base {
                Some((at, b, vh)) if *at == now => {
                    *s = b.clone();
                    self.last_vh.set(*vh);
                }
                _ => *base = Some((now, s.clone(), self.last_vh.get())),
            }
        }
        s.set_scale(scale.max(0.5));
        let (_, vh) = self.shared.viewport.get();
        let h = self.shared.content_h.get().max(0.0);
        let last = self.last_vh.replace(vh);
        if last > 0.0 && vh != last {
            s.viewport_changed(last, vh, h, self.bounce.get());
        }
        match self.land.get() {
            Land::Open => s.pin_bottom(h, vh),
            Land::Reflow => {
                s.observe(h, vh);
                s.reflowed();
            }
            Land::Step => s.observe(h, vh),
        }
        s.step_to(now);
        // 输入框伸缩途中，排版用对齐到像素的高度、画的时候补上零头（见 FlatView::unsnapped_extra），视口跟着它一格一格地变。
        // 贴底的列表也补上同样的零头：消息与输入框一起连续地走，字按 1/4 像素的相位画，不每帧整像素地跳
        let extra = if s.pinned() && s.max() > 0.0 { INPUT_FIT.with(|c| c.borrow().upgrade().map_or(0.0, |f| f.unsnapped_extra())) } else { 0.0 };
        // 停在最底下时有消息在伸缩（删除、头像行收起、工具栏收回）：滚动位置顶着上限一起走，同样补上排版舍掉的零头
        // （后面的消息已按它补上，见 Seat::fine），上面的消息连续地补位，不一像素一像素地跳，最底下的原地不动
        let fold = if s.max() > 0.0 && s.offset_px() >= s.max() - 0.01 { self.fold.get() } else { 0.0 };
        let pos = s.drawn() + extra + fold;
        self.pos.set(pos);
        // 告诉水面内容挪了多少：内容从停着的光标底下滑过去，与光标自己划过去一样起涟漪（见 fluid::slide）
        crate::gpu::fluid::slide(self.shown.replace(pos) - pos, self.shared.area.get());
        (pos, !s.still() || self.turned.get())
    }

    fn wheel(&self, e: &WheelInput) -> bool {
        self.wheels.borrow_mut().push((e.clone(), silky_flat::input_time()));
        true
    }
}

/// 这一帧要写的一条消息
pub(in crate::view) struct Seat {
    pub(super) i: usize,
    /// 这条消息的上缘在列表里的位置（与滚动位置同一坐标）
    pub(super) top: f32,
    /// 排在视口外只量高度
    pub(super) measuring: bool,
    /// 滚出视口的段可以复位（编辑、朗读占着的消息不行）
    pub(super) replay: bool,
    pub(super) gate: LoadGate,
    pub(super) head: Option<HeadPose>,
    /// 工具栏此刻的形态（没对齐的、对齐到设备像素排版用的），区域高度为 0 时不显示
    pub(super) bar: RevealState,
    pub(super) snapped: RevealState,
    /// 上面各条的工具栏区域、头像行、收起中的高度对齐时舍掉的零头之和：后面的消息按它补齐，连续地走，不一格一格地跳
    pub(super) fine: f32,
    pub(super) thinks: Vec<ThinkFrame>,
    pub(super) sources: Option<SourcesFrame>,
    /// 回复底下各次调用的结果展开到哪（见 calls.rs）
    pub(super) calls: Vec<Option<SourcesFrame>>,
}

/// 这一帧整列的样子
#[derive(Default)]
pub(in crate::view) struct Sheet {
    pub(super) segs: Vec<(Seg, Option<usize>)>,
    pub(super) seats: Vec<Seat>,
    pub(super) scroll: f32,
    pub(super) cull: (f32, f32),
    pub(super) scale: f32,
    pub(super) list_w: Option<f32>,
    /// 消息的高度用弹簧跟着内容（页面缩放重新分行时，见 advance）
    pub(super) smooth: bool,
    pub(super) bottom_fade: f32,
    pub(super) slide: f32,
    pub(super) head: Option<HeadFrame>,
}

pub(super) type Pen<'f> = Ui<'f, World>;

/// 消息区在窗口里的一块平表。滚动、入场中的字只在引擎里走
pub(in crate::view) fn flat(c: &ChatView, ts: &Arc<Typesetter>) -> Flat<World> {
    let id = c.id;
    let flat = crate::view::widgets::page(c.ui_family.clone(), move |w: &World, ui: &mut Pen| view(w, id, ui), ts);
    let fonts = [c.ui_family.clone(), c.mono_family.clone(), c.bold_family.clone()];
    flat.engine().borrow_mut().set_fonts(&fonts);
    // 这一页的表逐帧走一步：按编号找页（主页或滑出去的旧页）
    flat.stepping(move |w: &mut World, ticking, fx| {
        let ChatRoot { chat, slide, store, avatars, .. } = w;
        let page = if chat.id == id { Some(chat) } else { slide.find_mut(id) };
        page.map_or(Step { rewrite: false, more: false }, |c| c.pace(ticking, store, avatars, fx))
    });
    flat
}

impl ChatView {
    pub(in crate::view) fn fonts(&self) -> Fonts {
        let ui = typeface(self.ui_family.clone());
        Fonts {
            mono: Typeface { family: self.mono_family.clone(), ..ui.clone() },
            bold: Typeface { family: self.bold_family.clone(), weight: Weight::BOLD, ..ui.clone() },
            ui,
        }
    }

    pub(in crate::view::chat) fn set_hot(&mut self, h: Hot, on: bool) {
        self.hot = if on { Some(h) } else { self.hot.filter(|x| *x != h) };
    }

    /// 滚轮、触控板：已经在滚的下一帧就跟上，不用整个推进
    pub(super) fn take_wheels(&mut self) {
        let mut s = self.scroll.borrow_mut();
        for (e, at) in self.seat.wheels.take() {
            s.wheel_at(&e, at);
        }
    }

    /// 每一帧写表之前推进一步。动的只有滚动、各自走的字时，只推进时钟与滚动的物理，表不用重写
    pub(in crate::view) fn pace(&mut self, ticking: bool, store: &Store, avatars: &mut Avatars, fx: &mut Fx<World>) -> Step {
        let wall = silky_flat::now();
        self.load_thumbs(fx);
        let turned = self.seat.turned.take() | self.resync.take();
        if ticking && !turned && !self.stale {
            if self.riding {
                if self.ride_frame(wall) {
                    return Step { rewrite: false, more: true };
                }
            } else if self.scroll.borrow().still() {
                self.ride(wall);
                return Step { rewrite: false, more: false };
            }
        }
        self.advance(wall, store, avatars, fx);
        Step { rewrite: true, more: self.stale || self.riding }
    }

    /// 整个推进一遍：消息、弹簧、滚动，定下这一帧要写哪些消息、各是什么样子
    pub(super) fn advance(&mut self, wall: Instant, store: &Store, avatars: &mut Avatars, fx: &mut Fx<World>) {
        let scale = fx.pane().scale_factor();
        {
            let mut s = self.scroll.borrow_mut();
            s.set_scale(scale.max(0.5));
            s.set_free(self.zooming);
            s.set_zoom_snap(fx.pane().snap_by(), self.zoom_focal);
        }
        // 同一时刻又推进了一遍（页面缩放：量出的高度当帧再排一遍，见 silky_flat 的 solve_table）：这一遍会挪滚动位置，
        // 列表的滚动从此刻的接着走，不退回上一遍走之前的（见 ListSeat::step）
        self.seat.base.replace(None);
        // 页面缩放途中及落定后一小段，消息的高度用弹簧跟着内容；分行的宽度定在这一次缩放里最窄的那个（见 ZoomFrame::wrap）。
        // 只在一次缩放开头、每一格滚轮（放大）、落定（缩小）时重新分行，多出、少掉的那一行平滑地伸缩，后面的消息跟着平滑地挪
        if self.zooming {
            self.smooth_until = Some(wall + crate::view::chat_view::REWRAP_HOLD);
        }
        let smooth = self.smooth_until.is_some_and(|t| wall < t);
        self.wrap = if std::mem::replace(&mut self.smooth_rows, smooth) { self.zoom_wrap.unwrap_or(1.0) } else { 1.0 };
        // 伸缩途中贴底的那条下面几行会暂时被挤到视口外，不当成滚出去了复位（挤回来时不重播入场）
        fx.pane().set_hold_rewinds(smooth);
        let busy = self.tick(wall);
        self.settle_wave();
        let now = crate::motion::spring::now();
        let (_, vh) = self.shared.viewport.get();
        let gen = self.update_layout_gen(fx.pane());

        // 锚点按上一帧画出来的位置找：看着的那条在原处不动
        let prev_plan = std::mem::take(&mut self.plan);
        self.hidx.set_frame_limits(measure_budget(fx.pane().frame_interval()), self.wrap_vw() - 2.0 * PAD_PX);
        let focal = self.focal_in_view(scale);
        let raw_shift = self.hidx.sync(&self.messages, self.active_from, &prev_plan, gen, self.scroll.borrow().offset_px() + focal.unwrap_or(0.0), focal.is_some());
        // 锚点补偿当帧全额生效。重放帧使用同一坐标系，避免把这次平移再当成边界运动。
        if raw_shift != 0.0 {
            self.shift_scroll(raw_shift);
        }
        self.hold_zoom_anchor(focal);
        // 刚打开对话：高度量完之前一直贴在底部（用户滚动过就不管了）
        let mut land = Land::Step;
        if self.open_pin {
            let mut s = self.scroll.borrow_mut();
            if s.mode == ScrollMode::Follow {
                self.seen_h = self.hidx.total_height();
                s.pin_bottom(self.seen_h, vh);
                land = Land::Open;
            }
            self.open_pin = s.mode == ScrollMode::Follow && self.hidx.measuring(&self.messages);
        }
        // 静止位置已由 Scroll 对齐到设备像素，运动中保持连续
        let mut seen = self.ahead(wall);
        // 宽度刚变过、贴着底部：排完版会当帧落到底（见 ListSeat::step 的 Land::Reflow），排哪几条也按落到底的位置挑。
        // 按没落的挑的话，量出的高度一下子把滚动位置推过了底（页面缩放时当帧又排一遍），最后一条整个被当成滚出去了、复位重播
        if wall < self.reflow_until {
            seen.reflowed();
        }
        let offset = seen.offset_px();
        // 刚打开对话时只排视口里的：上下多留的这一段是给滚动备着的，这时还用不上，却要在同一帧里多整形一屏的字
        let margin = if self.open_pin { 0.0 } else { (vh * 0.5).max(300.0) };
        // 复用上一帧的 plan 缓冲，避免每帧分配
        let mut plan = std::mem::take(&mut self.plan_scratch);
        self.hidx.plan_keep(offset - margin, offset + vh + margin, offset - 2.0 * margin, offset + vh + 2.0 * margin, &prev_plan, &mut plan);

        let locked = self.editing.or(self.speaking);
        Self::release_offscreen(&mut self.messages, locked, &prev_plan, &plan, now);
        self.sweep_release(&plan, now);
        // 工具栏收起后按钮没有了，收不到“离开”：悬停状态在这里作废
        if self.action_hover.is_some_and(|(id, _)| !self.actions.live(id)) {
            self.action_hover = None;
        }

        let mut measuring = false;
        let mut moving = false;
        self.head_pending = false;
        let head = self.head_frame(scale, store, avatars, fx);
        let hold_blur = self.blur > LOAD_HOLD_BLUR;
        // 贴底时，估高变成实测高度可能让更早的消息进入视口。等视口内的消息都量过后再一起排期。
        let hold_load = hold_blur || self.open_pin && plan.iter().any(|seg| {
            matches!(*seg, Seg::Show(i) if self.messages[i].measured_height(gen).is_none())
        });
        let list_w = Some(self.wrap_vw() - 2.0 * PAD_PX).filter(|w| *w > 0.0);
        // 这一帧要开始加载的消息先都登记好：波从哪开始要看全部（头像行的时机要用）
        self.pos.set(offset);
        self.begin_front();
        // 正在滚时往前多排一截，滚完之前表不用重写（见 pace）。身后只留平时也留的那点：掉头时很快重写一次、换到另一头，
        // 两头都多排的话每次重写都贵一半
        let scrolling = !seen.still();
        let ahead = margin.clamp(CULL_MARGIN, RIDE_MARGIN);
        let cull = match (scrolling, self.heading > 0.0) {
            (false, _) => (CULL_MARGIN, CULL_MARGIN),
            (true, true) => (CULL_MARGIN, ahead),
            (true, false) => (ahead, CULL_MARGIN),
        };
        for seg in &plan {
            if let Seg::Show(i) = *seg {
                self.update_replay(i, offset, vh, gen, now);
                self.load_gate(i, offset, vh, gen, hold_load);
            }
        }
        let mut riding = Riding::default();
        let mut sheet = Sheet { scroll: offset, cull, scale, list_w, smooth: self.smooth_rows, ..std::mem::take(&mut self.sheet) };
        sheet.segs.clear();
        sheet.seats.clear();
        let mut fine = 0.0;
        for seg in &plan {
            let (i, gate, measure) = match *seg {
                Seg::Show(i) => {
                    measuring |= self.messages[i].measured_height(gen).is_none();
                    let gate = self.load_gate(i, offset, vh, gen, hold_load);
                    self.message_edges(i, gate.hold, offset, vh, &mut riding);
                    (i, gate, false)
                }
                // 流式输出中的回复照常入场，滚回来时不从头播
                Seg::Measure(i) => {
                    measuring = true;
                    (i, LoadGate { hold: self.messages[i].finalized, delay: 0.0 }, true)
                }
                Seg::Skip(_) => {
                    sheet.segs.push((*seg, None));
                    continue;
                }
            };
            let head = head.as_ref().and_then(|h| {
                let gate = if measure { gate } else { self.head_gate(i, offset, vh, gen, gate, hold_load, now) };
                let solo = self.head_solo(i);
                profile::step_head(&mut self.messages[i], now, h, gate, solo, &mut self.head_pending)
            });
            let bar = self.actions.reveal_of(self.messages[i].id);
            let snapped = bar.snapped(scale);
            let (thinks, sources, calls) = self.step_message(i, now, snapped.area, &mut moving);
            let fold = self.messages[i].collapse.map_or(0.0, |c| c.rem(scale, now));
            let below = bar.area - snapped.area + head.map_or(0.0, |h| h.rem) + fold;
            sheet.segs.push((*seg, Some(sheet.seats.len())));
            let fine_here = if measure { 0.0 } else { fine };
            sheet.seats.push(Seat { i, top: self.hidx.top_at(i), measuring: measure, replay: !measure && !self.replay_locked(i), gate, head, bar, snapped, fine: fine_here, thinks, sources, calls });
            if !measure {
                fine += below;
            }
        }
        self.seat.fold.set(fine);

        // 抽屉盖着时“刚打开”的几帧不倒数
        let waving = self.load_wave > 0 && !hold_blur;
        if waving {
            self.load_wave -= 1;
        }
        self.step_head_wave(hold_blur);
        // 高度还在伸缩的这一段每帧都推进：到点了才收得回弹簧和 hold_rewinds
        let others = self.needs_animation(busy) || measuring || moving || waving || self.smooth_rows;
        // 宽度刚变过、贴着底部：重新分行后的高度排好版才量出来，排好之后当帧落到底
        let reflow = wall < self.reflow_until && seen.pinned();
        if reflow && land == Land::Step {
            land = Land::Reflow;
        }
        // 动的只有滚动：之后的帧只看滚动走到哪
        self.riding = scrolling && !others && !reflow;
        let room = |cull: f32| (margin.min(cull) - 16.0).max(0.0);
        (riding.lo, riding.hi) = (riding.lo.max(offset - room(cull.0)), riding.hi.min(offset + room(cull.1)));
        self.ride_range = riding;
        self.stale = others || (!self.riding && !seen.idle()) || reflow;
        self.seat.land.set(land);
        self.seat.bounce.set(wall < self.cancel_bounce_until);
        self.plan = plan;
        self.plan_scratch = prev_plan;

        // 最后一条消息的工具栏：往下伸进输入框上方的留白，这样它不必把列表顶上去。下面没有别的内容，放开裁剪不会多露出什么
        let last = self.messages.iter().rev().find(|m| m.collapse.is_none()).map(|m| m.id);
        sheet.bottom_fade = if self.actions.engaged().any(|id| Some(id) == last) { BOTTOM_FADE_BAR } else { BOTTOM_FADE };
        // 两页之间不画分界（阴影或边线）：新页与旧页像同一张长卷一样衔接。抽屉顶开的距离由根视图整块交给按进度求值的层
        sheet.slide = self.slide * (self.shared.viewport.get().0 + crate::view::chat::page_slide::PAGE_GAP);
        sheet.head = head;
        self.sheet = sheet;
    }

    /// 消息按多宽分行（逻辑像素，连同列表左右的内边距）：页面缩放途中按 wrap 收窄，见 advance
    fn wrap_vw(&self) -> f32 {
        self.shared.viewport.get().0 * self.wrap
    }

    /// 加载动画的波这一帧开头
    pub(in crate::view) fn begin_front(&self) {
        let (pos, vh, area) = (self.pos.get(), self.shared.viewport.get().1, self.shared.area.get());
        self.time.set(crate::motion::spring::now());
        // 贴底位置由排版调整，入场方向保持从上到下。
        let reverse = self.scroll.borrow().mode != ScrollMode::Follow && self.heading < 0.0;
        self.load_front.begin(crate::motion::spring::now(), pos, vh, (area[1], area[1] + area[3]), reverse);
        self.load_front.set_zooming(self.zooming);
    }

    /// 一条要写的消息这一帧推进一步：解析、复制变色、说明、思考过程、参考网页、调用的结果
    pub(super) fn step_message(&mut self, i: usize, now: f64, bar_h: f32, moving: &mut bool) -> (Vec<ThinkFrame>, Option<SourcesFrame>, Vec<Option<SourcesFrame>>) {
        let media = &self.media;
        let m = &mut self.messages[i];
        m.box_reveal.reset();
        // 气泡、对话框这层底放完了
        if m.surface_elapsed(now).is_some_and(|t| Enter::at(t, &CharRiseConfig::loading()).done()) {
            m.surface_enters = false;
        }
        // 复制变色：走完就丢掉
        if m.flash.as_ref().is_some_and(|f| !f.running(now)) {
            m.flash = None;
        }
        // 说明没了以后再留一会儿，字在收起途中淡掉
        let wall = silky_flat::now();
        match (&m.note, &mut m.note_last) {
            (Some(n), last) => *last = Some((n.clone(), None)),
            (None, Some((_, gone @ None))) => *gone = Some(wall),
            (None, Some((_, Some(at)))) if wall.saturating_duration_since(*at).as_secs_f32() > silky_flat::fx::GROW + 0.05 => {
                m.note_last = None
            }
            _ => {}
        }
        // 刚发出的附件：图都解好了才开始入场。解好之前画出来的是一块空框，接着又按图的比例变了样子
        if m.attach_in.is_some_and(f64::is_nan) {
            let media_of = |a: &&crate::data::store::Attachment| a.gen.is_empty() && matches!(a.kind, AttachKind::Image | AttachKind::Video);
            if m.attachments.iter().filter(media_of).all(|a| !matches!(media.thumbs.get(&a.path, a.kind), Thumb::Loading)) {
                m.attach_in = Some(now);
            }
        }
        // 工具栏关着：复位时记下的“等着重新加载”作废，下次拉出来走它自己的滑出动画
        if bar_h <= 0.05 && m.toolbar_at.get().is_nan() {
            m.toolbar_at.set(f64::NEG_INFINITY);
        }
        // 联网搜索的网页；没有的话是群聊裁判对各成员的判定
        let rows = if m.sources.is_empty() { m.perceived.len() } else { m.sources.len() };
        let sources = (rows > 0 && m.note.is_some()).then(|| m.sources_card.frame(rows, now));
        *moving |= sources.is_some_and(|s| s.moving);
        let calls = m.strip.frames(&m.calls, now);
        *moving |= calls.iter().flatten().any(|f| f.moving);
        let mut thinks = Vec::new();
        if let Some(md) = m.markdown() {
            let opens = md.doc.blocks.iter().filter_map(|b| match b {
                crate::text::markdown::Block::Think { open, .. } => Some(*open),
                _ => None,
            });
            thinks.extend(md.thinks.iter().zip(opens).map(|(card, open)| card.frame(open, THINK_PAD_B, now)));
            *moving |= thinks.iter().any(|f| f.moving);
        } else {
            m.text_ready();
        }
        (thinks, sources, calls)
    }

    /// 只有滚动在走的一帧。停下了、滚出了备好的范围时返回 false，当帧整个推进
    pub(super) fn ride_frame(&mut self, wall: Instant) -> bool {
        let ahead = self.ride(wall);
        let (pos, vh, gen) = (self.pos.get(), self.shared.viewport.get().1, self.layout_gen);
        let mut r = std::mem::take(&mut self.ride_range);
        let mut k = 0;
        while k < r.outs.len() {
            let (edge, above, i) = r.outs[k];
            if !(if above { pos >= edge } else { pos <= edge }) {
                k += 1;
                continue;
            }
            r.outs.swap_remove(k);
            if i < self.messages.len() {
                self.update_replay(i, pos, vh, gen, crate::motion::spring::now());
            }
            if above { r.lo = r.lo.max(edge) } else { r.hi = r.hi.min(edge) }
        }
        let on = !ahead.still() && r.lo < pos && pos < r.hi;
        self.ride_range = r;
        on
    }

    /// 展开 / 收起一条回复的思考过程
    pub(in crate::view) fn toggle_think(&mut self, id: u64, idx: usize) {
        let now = crate::motion::spring::now();
        if let Some(md) = self.messages.iter().find(|m| m.id == id).and_then(Message::md_view) {
            if md.thinks.get(idx).is_some_and(|t| t.toggle(now)) {
                // 展开：这一段思考内容的字复位，按展开的那道波从头入场（见 ThinkWave）
                let leaves = md.doc.think_leaves(idx).unwrap_or_default();
                md.caches.get(leaves).into_iter().flatten().for_each(RiseCache::rewind);
            }
        }
    }

    /// 一条消息本帧的重播状态：放完入场的流式回复、发出去的提问从此也按加载动画走；完全滚出视口（连顶栏底下渐隐的那截也过了）的复位。
    /// 复位后的文字再滚进来时，露出来的行按位置与滚动方向重新加载（见 load_front.rs）
    pub(super) fn update_replay(&mut self, i: usize, offset_px: f32, vh: f32, gen: u64, now: f64) {
        let top = self.hidx.top_at(i) - offset_px;
        let h = self.hidx.h.get(i).copied().unwrap_or(EST_MSG_H);
        let locked = self.replay_locked(i);
        let m = &mut self.messages[i];
        if !m.finalized || m.collapse.is_some() || m.measured_height(gen).is_none() {
            return;
        }
        if !m.restored && m.rise_settled(now) {
            m.restored = true;
        }
        if m.restored && !locked && (top + h <= -TOP_BAR_H || top >= vh + CHAT_BLEED) {
            m.rewind_rise();
        } else if m.restored && !locked && top + profile::HEAD_BLOCK <= -TOP_BAR_H {
            // 只是头像行整个滚出去了（正文还有一截在视口里）：放完的入场回到“没开始”，滚回来时与重新加载的那几行正文一起再入场
            if m.head.at.is_some_and(|at| now >= at + profile::ENTER_SEC) {
                m.head.at = None;
            }
        }
    }

    /// 这条消息对滚动不重写的限制：滚回来、露够了要重写（头像行、气泡、正文从头入场），滚出去的不急，只把状态复位（见 ride_frame）
    pub(super) fn message_edges(&self, i: usize, held: bool, offset: f32, vh: f32, r: &mut Riding) {
        let top = self.hidx.top_at(i);
        let h = self.hidx.h.get(i).copied().unwrap_or(EST_MSG_H);
        // 上缘：整条、头像行各自滚到这里就看不见了
        for edge in [top + h + TOP_BAR_H, top + profile::HEAD_BLOCK + TOP_BAR_H] {
            if offset < edge { r.outs.push((edge, true, i)) } else { r.lo = r.lo.max(edge) }
        }
        // 头像行从上缘露出来
        if offset > top + profile::AVATAR {
            r.lo = r.lo.max(top + profile::AVATAR);
        }
        // 下缘：渐隐的那截里还隐约看得见，出了它才算看不见（同 LoadFront::gone）；头像行露进视口才开始
        let edge = top - vh - CHAT_BLEED;
        if offset > edge { r.outs.push((edge, false, i)) } else { r.hi = r.hi.min(edge) }
        if offset < top - vh {
            r.hi = r.hi.min(top - vh);
        }
        if held {
            let need = TRIGGER_PX.min(h * 0.5);
            let (a, b) = (top - vh + need, top + h - need);
            if offset < a { r.hi = r.hi.min(a) }
            if offset > b { r.lo = r.lo.max(b) }
        }
    }

    /// 正在编辑、正在朗读的消息不复位：滚回来时还是原样。工具栏开着的照样复位，滚回来时正文与工具栏一起重新加载
    /// （以前也算在这里，滚出去再滚回来的这条消息一动不动地直接出现，与旁边重新加载的消息对不上）
    pub(super) fn replay_locked(&self, i: usize) -> bool {
        let id = self.messages[i].id;
        // 页面缩放重新分行、高度还在伸缩时（smooth_rows），长回复下面的段会暂时被挤到视口外、被裁掉：不复位，挤回来时不重播入场
        self.editing == Some(id) || self.speaking == Some(id) || self.smooth_rows
    }

    /// 加载动画的开始时机。只管还没开始的：抽屉的虚化盖着、或整条还在视口之外（保留区里预先排版的）时先不开始，
    /// 等看得见了再播——打开对话、收起抽屉、往回翻到更早的消息，看到的文字都是加载进来的。
    /// 开始的先后由波前决定（见 load_front.rs）
    pub(super) fn load_gate(&self, i: usize, offset_px: f32, vh: f32, gen: u64, hold: bool) -> LoadGate {
        let m = &self.messages[i];
        // 流式回复有自己的逐字入场，不参与
        let loads = m.role == Role::User || m.restored;
        // 只有附件的提问不画文字，没有要等的
        if !loads || m.attach_only() || (!m.rise_fresh() && !m.rise_waiting()) {
            return LoadGate { hold: false, delay: 0.0 };
        }
        // 刚发出的提问带着附件：附件先出来，文字隔一会儿（附件还在等缩略图时一起等）。
        // 文字按行排进加载的波里，延迟对它不管用，只能先拦着；附件这时正在入场，帧一直有
        if m.attach_in.is_some_and(|t| t.is_nan() || crate::motion::spring::now() < t + ATTACH_LEAD) {
            return LoadGate { hold: true, delay: 0.0 };
        }
        // 还没量过高度的消息位置只是估计（刚打开对话的头一帧全是估计值），看不出它在不在视口里：先等一帧
        if hold || m.measured_height(gen).is_none() {
            return LoadGate { hold: true, delay: 0.0 };
        }
        let top = self.hidx.top_at(i) - offset_px;
        let h = self.hidx.h.get(i).copied().unwrap_or(EST_MSG_H);
        if !reveals(top, h, vh) {
            return LoadGate { hold: false, delay: 0.0 };
        }
        let (doc_top, doc_bottom) = (top + offset_px, top + offset_px + h);
        // 文字按行放行，各自排进波里（见 load_front.rs）；这里只给头像行估一个开始的时刻
        if m.rise_fresh() {
            self.load_front.note(doc_top, doc_bottom);
        }
        LoadGate { hold, delay: self.load_front.delay(doc_top) }
    }

    pub(super) fn update_layout_gen(&mut self, pane: &mut Pane) -> u64 {
        let vw_raw = self.wrap_vw();
        if vw_raw <= 0.0 { return self.layout_gen; }
        let sf = pane.scale_factor().max(0.5);
        let vw = (vw_raw * sf).round() / sf;
        let sf_changed = (sf - self.layout_sf).abs() > 1e-3;

        if self.layout_w < 0.0 {
            (self.layout_w, self.layout_raw) = (vw, vw_raw);
            self.pending_w = vw;
            self.layout_sf = sf;
        } else if sf_changed {
            // 页面缩放（见 view/zoom.rs）：逻辑视口跟着变窄、变宽，各消息高度按宽度之比估计；
            // 列表对准缩放的中心——它底下那一点在缩放前后停在屏幕上同一处
            // 按取整之前的宽度比：缩放途中分行的宽度定着不动（见 ZoomFrame::wrap），取整到此刻设备像素的零头却一帧帧在变，
            // 拿它估的话整列消息的高度每帧一起差上零点零几，几十条攒成几像素，内容坐标里的位置跟着乱跳（滚动位置再抵回来）
            let old = self.layout_raw;
            let k = if old > 2.0 * PAD_PX && vw_raw > 2.0 * PAD_PX { (old - 2.0 * PAD_PX) / (vw_raw - 2.0 * PAD_PX) } else { 1.0 };
            let (f0, f1) = (self.focal_in_view(self.layout_sf).unwrap_or(0.0), self.focal_in_view(sf).unwrap_or(0.0));
            // 先把上一帧量出的真高度并进来，再按比例估：缩放时每帧都换代，不先并的话量出的高度换了代就作废，
            // 整个缩放途中看着的那几条都是一帧帧连乘出来的估计（宽度比管不着不折行的短段落，越估越离谱），
            // 落定那一帧才一下子换成真高度，列表猛跳一截
            let y = self.scroll.borrow().offset_px() + f0;
            let d = self.hidx.sync(&self.messages, self.active_from, &self.plan, self.layout_gen, y, self.zoom_focal.is_some());
            if d != 0.0 {
                self.shift_scroll(d);
            }
            let y = self.scroll.borrow().offset_px() + f0;
            self.rescaled(k, y, f0 - f1);
            (self.layout_w, self.layout_raw) = (vw, vw_raw);
            self.pending_w = vw;
            self.layout_sf = sf;
            self.layout_gen = self.layout_gen.wrapping_add(1).max(1);
        } else if (vw - self.layout_w).abs() > 1.0 {
            if (vw - self.pending_w).abs() <= 0.51 {
                let old = self.layout_w;
                let k = if old > 2.0 * PAD_PX && vw > 2.0 * PAD_PX {
                    (old - 2.0 * PAD_PX) / (vw - 2.0 * PAD_PX)
                } else {
                    1.0
                };
                // 宽度只变了一点（拖窗口边时每帧几个像素）：大多数消息分行不变，旧高度就是最好的估计。
                // 按宽度比例缩放的话，代码块、表格、短行这些不随宽度变的也一起变高变矮，下一帧量出真高度再落回去，
                // 拖动期间每一步整列消息都上下跳十几像素
                let k = if (k - 1.0).abs() < RESCALE_MIN { 1.0 } else { k };
                let y = self.scroll.borrow().offset_px();
                self.rescaled(k, y, 0.0);
                (self.layout_w, self.layout_raw) = (vw, vw_raw);
                self.layout_sf = sf;
                self.layout_gen = self.layout_gen.wrapping_add(1).max(1);
            } else {
                self.pending_w = vw;
                pane.request_frame();
            }
        } else {
            self.pending_w = vw;
        }
        self.layout_gen
    }

    /// 各消息高度按 k 重新估计，滚动位置跟着列表里 y 那一点所在的消息挪（见 HeightIndex::rescale），再多挪 extra
    fn rescaled(&mut self, k: f32, y: f32, extra: f32) {
        let d = self.hidx.rescale(k, y) + extra;
        if d != 0.0 {
            self.shift_scroll(d);
        }
    }

    /// 锚点补偿：滚动位置连同内容一起平移 d。这一帧走到哪（pos）也跟着挪，这一挪不算滚动的方向（见 ChatView::ahead）
    fn shift_scroll(&mut self, d: f32) {
        self.scroll.borrow_mut().shift(d);
        self.seen_h = (self.seen_h + d).max(0.0);
        self.pos.set(self.pos.get() + d);
    }

    /// 页面缩放途中把缩放开始时中心底下那一点（zoom_anchor）摆回中心底下。上面各步的锚点补偿每遍都从此刻的滚动位置重新找那一点，
    /// 滚动位置每遍又对齐到设备像素，舍掉的零头就一遍遍攒下来，缩放一次中心底下的内容溜开好几像素；这里按定下的那一点摆，不攒。
    /// 贴着底部时列表跟着底边走，不对准中心
    fn hold_zoom_anchor(&mut self, focal: Option<f32>) {
        let n = self.hidx.h.len().min(self.messages.len());
        let Some(fy) = focal.filter(|_| n > 0 && !self.scroll.borrow().pinned()) else {
            self.zoom_anchor = None;
            return;
        };
        let at = self.zoom_anchor.and_then(|(id, f)| self.index_of(id).filter(|&i| i < n).map(|i| (i, f)));
        let Some((i, f)) = at else {
            let y = self.scroll.borrow().offset_px() + fy;
            let i = (0..n).rev().find(|&i| self.hidx.top_at(i) <= y).unwrap_or(0);
            let f = (y - self.hidx.top_at(i)) / self.hidx.h[i].max(1.0);
            self.zoom_anchor = Some((self.messages[i].id, f));
            return;
        };
        // 落定后还对准中心的那一会儿（上面的消息量出真高度）也照原样挪：滚动位置带着零头没关系，画的偏移对齐到设备像素（见 Scroll::drawn）。
        // 只挪整像素的话剩下的零头留给滚动自己的滑动，一帧帧溜过半像素再被拽回来，整列上下跳一像素
        let d = self.hidx.top_at(i) + f * self.hidx.h[i] - fy - self.scroll.borrow().offset_px();
        if d.abs() > 1e-3 {
            self.shift_scroll(d);
        }
    }

    /// 页面缩放的中心在消息视口里的位置（逻辑像素，按设备像素比 sf 换算）；没在缩放时为 None
    fn focal_in_view(&self, sf: f32) -> Option<f32> {
        let (top, vh) = (self.shared.area.get()[1], self.shared.viewport.get().1);
        self.zoom_focal.filter(|_| sf > 0.0).map(|y| (y / sf - top).clamp(0.0, vh.max(0.0)))
    }

    /// 上一帧绘制、本帧已离开保留区的消息：释放其排版缓存（字形、槽位、分行）。
    /// 缓存随消息存活，不释放时 400 条历史会一直攥着全部整形结果。
    /// 按加载动画走的直接复位，滚回视口时重播；其余的（还在流式输出、正放着入场）只释放放完的。两份 plan 都按下标升序
    pub(super) fn release_offscreen(messages: &mut [Message], locked: Option<u64>, prev: &[Seg], next: &[Seg], now: f64) {
        let shown = |s: &Seg| match *s {
            Seg::Show(i) => Some(i),
            Seg::Skip(_) | Seg::Measure(_) => None,
        };
        let mut keep = next.iter().filter_map(shown).peekable();
        for i in prev.iter().filter_map(shown) {
            while keep.next_if(|&k| k < i).is_some() {}
            if keep.peek() == Some(&i) {
                continue;
            }
            if let Some(m) = messages.get_mut(i) {
                Self::retire(m, locked, now);
            }
        }
    }

    pub(super) fn retire(m: &mut Message, locked: Option<u64>, now: f64) {
        if m.restored && m.finalized && m.collapse.is_none() && locked != Some(m.id) {
            m.rewind_rise();
        } else {
            m.release_rise(now);
        }
    }

    /// release_offscreen 只看“上一帧在、本帧不在”的消息：离开时入场动画还没播完的释放不了，
    /// 之后又不会再出现在 prev plan 里，排版缓存会一直攥到滚回视口为止。
    /// 每帧轮询一条不在本帧 plan 中的消息补做释放，摊销 O(1)
    pub(super) fn sweep_release(&mut self, plan: &[Seg], now: f64) {
        let n = self.messages.len();
        if n == 0 {
            return;
        }
        let i = self.release_cursor % n;
        self.release_cursor = i + 1;
        if !plan.contains(&Seg::Show(i)) && !plan.contains(&Seg::Measure(i)) && !self.replay_locked(i) {
            Self::retire(&mut self.messages[i], None, now);
        }
    }

    /// 顶栏读数（见 hud.rs）：流式回复还没显示出来的字数、消息数
    pub(in crate::view) fn hud_info(&self) -> (f32, usize) {
        let backlog = self.messages.last().map_or(0.0, |m| if m.finalized { 0.0 } else { (m.unit_count() as f32 - m.shown).max(0.0) });
        (backlog, self.messages.len())
    }
}
