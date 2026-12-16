//! 左侧对话记录抽屉：新建对话、切换到历史对话、按标题与内容搜索、改名、删除（删到回收站，设置里才彻底删掉，见 trash_settings.rs）。
//! 光标所在 / 当前对话由滑动亮条标示，当前对话另有灰条；“新建对话”按钮与亮条同款。
//! 编辑：按住一行向右拖，固定大小的编辑卡片像抽屉一样从抽屉右缘底下拉出（见 swipe.rs）。卡片上先是“删除 / 取消 / 编辑”，
//! 点编辑时这一页的内容收起，改标题的那一页自上而下展开。
//!
//! 两块平表（见 view/widgets）：抽屉的内容由 panel 写，编辑卡片由 cards 写（它伸出抽屉、浮在遮罩上，根视图另外摆）。
//! 滚动、行的入场、亮条与灰条的滑动、标题跟着灰条染色都由引擎走，拖动和删除补位时逐帧更新行的位移

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use silky_flat::*;
use silky_flat::{block, col, row, ty, DragPhase, Flat, Ink, Rest, Seat, Shadow, Skin, Type, Ui};
use smallvec::SmallVec;

use super::pull::{self, Pull};
use super::swipe::{Card, Swipe};
use crate::data::store::{now_ms, Conversation, Store, Surface};
use crate::gpu::{paint_glass_fill, paint_glass_rect, paint_glass_slices, GlassLook, GlassShape, GlassSlice};
use crate::i18n::{tr, trf};
use crate::motion::spring::{smooth_or_critical, Spring};
use crate::theme::{bar_glass, bright_fill, current_theme, look, selected_bg_fill, selected_bg_glass};
use crate::util::{mix, smootherstep};
use crate::view::widgets::{
    self,
    ink::*,
    kit::{entry, Kit, FILL, PLAIN},
};
use crate::view::settings::settings_panel::PANEL_PAD;
use crate::view::widgets::drawer::{DRAWER_EASE, ITEM_DELAY0, ITEM_DELAY_STEP, ITEM_DUR, ITEM_SHIFT};
use crate::view::widgets::panel_scroll::{PanelScroll, ScrollView};
use crate::view::widgets::slide_bar::{highlight_target, keep_hover};
use crate::view::World;
use crate::view::widgets::icons::Icon;

const ROW_H: f32 = 58.0;
/// rounded_lg
const ROW_RADIUS: f32 = 8.0;
/// 列表的水平内边距
const LIST_PAD: f32 = PANEL_PAD - 8.0;
/// 行紧挨着时整列那块玻璃的投影：第一行、最后一行的切片往外多留这么多给它
const LIST_SHADOW: f32 = 40.0;
/// 列表上下缘的渐隐高度：滚动中的行在标题下面淡出，不被一刀切开。到头时那一侧不渐隐。
/// 与整列玻璃的投影一样高：原先只渐隐 14px，投影在列表两侧那 40px 宽的灰边到裁切处戛然而止，看上去是一条横穿抽屉的分割线
const EDGE_FADE: f32 = LIST_SHADOW;
/// 滚动途中排队入场最多等多久：滚到哪、哪里的行马上接着入场
const LIST_LAG: f32 = 0.15;
/// 删除时先把这一行拉出右缘，再收拢留下的空位。用较软的弹簧减缓起步。
const EXIT_OMEGA: f32 = 9.0;
const REFLOW_OMEGA: f32 = 10.5;
/// 行与行之间的间距（页面自定义里的“对话行的间距”，关掉时为 0，行紧挨着）
fn row_gap() -> f32 {
    let p = look();
    if p.history_gap_on { p.history_gap } else { 0.0 }
}

/// 相邻两行顶部的间距
fn row_pitch() -> f32 {
    ROW_H + row_gap()
}

/// 编辑卡片的尺寸、圆角、内边距，与它拉出后离开抽屉右缘的距离
const CARD_W: f32 = 300.0;
const CARD_H: f32 = 164.0;
const CARD_RADIUS: f32 = 14.0;
const CARD_PAD: f32 = 16.0;
const CARD_GAP: f32 = 12.0;
/// 卡片与窗口边缘至少留出的距离
const CARD_MARGIN: f32 = 8.0;
/// 编辑卡片换页：这一页的内容收起多久，改标题的那一页每一项展开多久、一项比一项晚多久（秒）
const PAGE_OUT: f32 = 0.14;
const PAGE_IN: f32 = 0.28;
const PAGE_STEP: f32 = 0.05;
/// 换页时收起的往上缩多少、展开的从多高落下来（px）
const PAGE_LIFT: f32 = 8.0;
/// 拖动删除中：光标离开正在拖的那一行的上下缘超过这么远才算移开；移进别的行要离它的上下缘至少这么远。
/// 横着划时手抖一下不会离开或换行
const GRIP_SLACK: f32 = 12.0;
const GRIP_INSET: f32 = 10.0;

/// 相对时间：一个月内说“几分钟前 / 昨天 / 几天前”，更早的给出日期（UTC）
pub(crate) fn relative_time(then_ms: u64, now_ms: u64) -> String {
    let secs = now_ms.saturating_sub(then_ms) / 1000;
    match secs {
        0..60 => tr("刚刚").into(),
        60..3600 => trf("{} 分钟前", &[&(secs / 60)]),
        3600..86400 => trf("{} 小时前", &[&(secs / 3600)]),
        86400..172800 => tr("昨天").into(),
        172800..2592000 => trf("{} 天前", &[&(secs / 86400)]),
        _ => {
            let (y, m, d) = civil_from_days((then_ms / 86_400_000) as i64);
            format!("{y}-{m:02}-{d:02}")
        }
    }
}

/// 自 1970-01-01 起的天数 → 公历年月日（Howard Hinnant 的 civil_from_days）
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// 渐隐带里切出的细条的高度（px）
const FADE_STRIP: f32 = 4.0;

/// 自定义绘制（玻璃）不吃 soft_edges，仍按硬裁切：整列玻璃的切片在上下渐隐带里再切成细条，
/// 每条的不透明度乘上它在渐隐带里的位置，玻璃连同投影与列表里的字一起淡出。
/// top 为 (全透明处, 不透明处)，bottom 为 (不透明处, 全透明处)，与 Pane::with_soft_edges 同一口径
fn fade_slices(slices: impl Iterator<Item = GlassSlice>, top: (f32, f32), bottom: (f32, f32)) -> Vec<GlassSlice> {
    // a..b 之间从 0 走到 1；区间为空的一侧不渐变（裁切框外的部分本来就裁掉了）
    let ramp = |y: f32, (a, b): (f32, f32), empty: f32| {
        if b > a { ((y - a) / (b - a)).clamp(0.0, 1.0) } else { empty
        }
    };
    let fade = |y: f32| ramp(y, top, 1.0) * (1.0 - ramp(y, bottom, 0.0));
    let mut out = Vec::new();
    for sl in slices {
        let mut cuts: SmallVec<[f32; 32]> = SmallVec::new();
        cuts.push(sl.top);
        for (a, b) in [top, bottom] {
            let mut y = a;
            while b > a && y < b {
                cuts.push(y);
                y += FADE_STRIP;
            }
            cuts.push(b);
        }
        cuts.push(sl.bottom);
        cuts.retain(|y| *y >= sl.top && *y <= sl.bottom);
        cuts.sort_by(f32::total_cmp);
        cuts.dedup();
        for w in cuts.windows(2) {
            let k = fade(0.5 * (w[0] + w[1]));
            if k > 0.0 {
                out.push(GlassSlice { top: w[0], bottom: w[1], alpha: sl.alpha * k, ..sl });
            }
        }
    }
    out
}

/// 整列玻璃按行切片时，相邻两行的不透明度不同（逐行入场、滚动时新露出的行在排队）：原先每行一个台阶，
/// 玻璃和两侧的投影在行与行之间一截一截地断开，还没入场的行那里玻璃戛然而止。这里把不透明度不同的相邻两行之间
/// （前一行中线到后一行中线）切成细条，不透明度沿竖直方向线性过渡，玻璃与投影都是渐隐的。
/// rows 为 (行号, 水平位移, 不透明度)，按行号排列；cut(i) 为第 i 行切片的上缘（cut(n) 为最后一行的下缘），
/// mid(i) 为第 i 行的中线，row_h 为行高
fn smooth_slices(rows: &[(usize, f32, f32)], cut: impl Fn(usize) -> f32, mid: impl Fn(usize) -> f32, row_h: f32) -> Vec<GlassSlice> {
    let alpha_of = |i: usize| rows.iter().find(|r| r.0 == i).map(|r| r.2);
    let mut out = Vec::new();
    for &(i, dx, alpha) in rows {
        let (top, bottom, mid) = (cut(i), cut(i + 1), mid(i));
        if bottom <= top {
            continue;
        }
        // 中线以上与上一行过渡、以下与下一行过渡；没有画出来的相邻行（视口外）按同样的不透明度算
        let up = i.checked_sub(1).and_then(alpha_of).unwrap_or(alpha);
        let down = alpha_of(i + 1).unwrap_or(alpha);
        let at = |y: f32| {
            if y < mid {
                let k = ((mid - y) / row_h).clamp(0.0, 0.5);
                alpha + (up - alpha) * k
            } else {
                let k = ((y - mid) / row_h).clamp(0.0, 0.5);
                alpha + (down - alpha) * k
            }
        };
        if (up - alpha).abs() < 0.01 && (down - alpha).abs() < 0.01 {
            out.push(GlassSlice { top, bottom, dx, alpha });
            continue;
        }
        let mut y = top;
        while y < bottom {
            let next = (y + FADE_STRIP).min(bottom);
            let a = at(0.5 * (y + next));
            if a > 0.0 {
                out.push(GlassSlice { top: y, bottom: next, dx, alpha: a });
            }
            y = next;
        }
    }
    out
}

/// 确认卡片能用的地方：根视图按此刻的窗口与抽屉给出
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct CardRoom {
    pub(crate) pane: (f32, f32),
    /// 抽屉完全展开时的右缘。按它判断抽屉右侧放不放得下：抽屉开合途中不会在两种滑法之间跳来跳去
    pub(crate) panel: f32,
}

impl CardRoom {
    fn card_w(&self) -> f32 {
        CARD_W.min(self.pane.0 - 2.0 * CARD_MARGIN)
    }

    /// 抽屉右侧放得下：从抽屉右缘底下拉出来。放不下（窄窗口、手机）时改从窗口右缘滑入
    pub(crate) fn beside(&self) -> bool {
        self.panel + CARD_GAP + self.card_w() + CARD_MARGIN <= self.pane.0
    }
}

/// 已经进回收站的对话行。先滑出右缘，再逐步收拢它留下的空位。
struct ExitingRow {
    id: u64,
    index: usize,
    title: Str,
    sub: String,
    warn: f32,
    motion: DeleteMotion,
}

struct DeleteMotion {
    slide: Spring,
    reflow: Spring,
}

impl DeleteMotion {
    fn new(from: f32, width: f32, now: f64) -> Self {
        let (damping, omega) = smooth_or_critical(EXIT_OMEGA);
        let mut slide = Spring::rest(from, omega, damping, 0.05).landing(40.0);
        slide.aim(width.max(from), now);

        // 横向收尾停稳后，才让下面的行由静止开始上移。收尾平滑接到零速度和零加速度。
        let (damping, omega) = smooth_or_critical(REFLOW_OMEGA);
        let mut reflow = Spring::rest(0.0, omega, damping, 0.001).landing(0.16);
        reflow.aim(1.0, slide.settle().max(now));
        Self { slide, reflow }
    }

    fn x(&self, now: f64, width: f32) -> f32 {
        if self.slide.settled(now) { self.slide.goal().max(width) } else { self.slide.value(now) }
    }
}

/// 平表仍按等高行排版，高亮条沿用原来的行号。收拢的距离同时用于位移、命中和玻璃切片。
#[derive(Clone)]
struct RowSpacing {
    pitch: f32,
    folds: SmallVec<[(usize, f32); 4]>,
}

impl RowSpacing {
    fn new(exiting: &[ExitingRow], now: f64) -> Self {
        let pitch = row_pitch();
        let folds = exiting.iter().filter_map(|row| {
            let closed = row.motion.reflow.value(now);
            (closed > 0.0).then_some((row.index, closed * pitch))
        }).collect();
        Self { pitch, folds }
    }

    fn shift(&self, i: usize) -> f32 {
        self.folds.iter().take_while(|&&(at, _)| at < i).map(|&(_, amount)| amount).sum()
    }

    fn top(&self, i: usize) -> f32 {
        i as f32 * self.pitch - self.shift(i)
    }

    /// 把动画中的内容坐标还原到等高的位置，再判断是否落在行内。
    fn at(&self, mut y: f32, inset: f32) -> Option<usize> {
        for &(i, amount) in &self.folds {
            if y < (i + 1) as f32 * self.pitch - amount {
                break;
            }
            y += amount;
        }
        let i = (y / self.pitch).floor();
        let within = y - i * self.pitch;
        (i >= 0.0 && within >= inset && within <= ROW_H - inset).then_some(i as usize)
    }
}

/// 把记录中的行号映射到还保留退场行的列表里。
fn visible_index(index: usize, exiting: &[ExitingRow]) -> usize {
    let mut i = index;
    for row in exiting {
        if row.index > i {
            break;
        }
        i += 1;
    }
    i
}

pub(crate) struct HistoryPanel {
    pub(crate) flat: Flat<World>,
    /// 编辑卡片的界面：根视图把它放在抽屉右缘（或整个窗口）的裁剪区里
    pub(crate) cards: Flat<World>,
    scroll: PanelScroll,
    /// 抽屉开着（收起途中为假）
    shown: bool,
    /// 当前对话
    current: Option<u64>,
    /// 光标（或 ↑↓ 键）最后指向的对话；None 表示还没指向过，亮条停在当前对话上
    hover: Option<u64>,
    /// 向右拖动编辑：拖动中的行与编辑卡片。写表时按时刻推进
    swipe: RefCell<Swipe>,
    exiting: RefCell<Vec<ExitingRow>>,
    /// 编辑卡片上的改名框：卡片拉出来时填上那个对话此刻的标题
    pub(super) rename: Edit,
    /// 改名框填的是哪个对话的；None 为下次拉出时重新填
    rename_for: Option<u64>,
    /// 点了“编辑”的时刻（秒，动画时钟）：卡片换成改标题的那一页；None 为“删除 / 取消 / 编辑”那一页
    editing: Option<f64>,
    /// 点选回弹过几次
    kicks: u8,
    /// 重新打开过几次：亮条、灰条直接落到位
    snap: Cell<u16>,
    /// 换过几批内容（换了项目）：列表从头入场
    batch: u64,
    /// 这一批不等打开抽屉时的那段延迟
    prompt: bool,
    room: CardRoom,
    /// 搜索框：标题与内容
    pub(super) search: Edit,
    /// 上拉搜索（开关开着时）：长按“新建对话”拖到顶上展开搜索框，见 pull.rs
    pub(super) pull: RefCell<Pull>,
}

impl HistoryPanel {
    pub(crate) fn new(ui_family: Str, fx: &mut Fx<World>) -> Self {
        let ts = fx.typesetter().clone();
        Self {
            flat: widgets::page(ui_family.clone(), panel, &ts),
            cards: widgets::page(ui_family, cards, &ts),
            scroll: PanelScroll::new(),
            shown: false,
            current: None,
            hover: None,
            swipe: RefCell::new(Swipe::new()),
            exiting: RefCell::new(Vec::new()),
            rename: Edit::line(""),
            rename_for: None,
            editing: None,
            kicks: 0,
            snap: Cell::new(0),
            batch: 0,
            prompt: false,
            room: CardRoom::default(),
            search: Edit::line(""),
            pull: RefCell::new(Pull::new()),
        }
    }

    // —— 搜索 ——

    /// 搜索框、改名框里正在打字：抽屉的按键（↑↓、回车）交给输入框
    pub(crate) fn typing(&self, pane: &Pane) -> bool {
        self.flat.focus_key().is_focused(pane) || self.renaming(pane)
    }

    /// 焦点在编辑卡片上（改名框）
    pub(crate) fn renaming(&self, pane: &Pane) -> bool {
        self.cards.focus_key().is_focused(pane)
    }

    pub(super) fn searched(w: &mut World, _: &mut Fx<World>) {
        let text = w.history.search.text.clone();
        w.store.set_filter(&text);
        w.history.exiting.get_mut().clear();
        w.history.scroll.jump_top();
        w.history.hover = None;
    }

    /// 打开抽屉时调用：亮条直接落在当前对话上，不从上次光标停留的位置滑过来
    pub(crate) fn on_open(&mut self) {
        let searching = !self.search.text.is_empty();
        self.pull.get_mut().reset(searching);
        self.exiting.get_mut().clear();
        self.hover = None;
        self.snap.set(self.snap.get().wrapping_add(1));
        self.prompt = false;
    }

    /// 根视图逐帧告知抽屉开合、当前对话
    #[cfg(test)]
    pub(crate) fn current(&self) -> Option<u64> {
        self.current
    }

    pub(crate) fn sync(&mut self, shown: bool, current: Option<u64>) {
        (self.shown, self.current) = (shown, current);
    }

    pub(crate) fn set_room(&mut self, room: CardRoom) {
        self.room = room;
    }

    /// 设置里换了项目（选项目的芯片在设置里，见 scope_settings.rs）：列表回到顶上，看得见的行马上自上而下依次落下
    pub(crate) fn scope_changed(&mut self) {
        self.exiting.get_mut().clear();
        self.scroll.jump_top();
        self.batch += 1;
        self.prompt = true;
        self.hover = None;
    }

    /// 亮条、灰条缩一下再弹回（点开了 at 那一行）
    pub(crate) fn picked(&mut self) {
        self.kicks = self.kicks.wrapping_add(1);
        self.forget_hover();
    }

    pub(crate) fn forget_hover(&mut self) {
        self.hover = None;
    }

    fn open(&mut self, id: u64, fx: &mut Fx<World>) {
        self.picked();
        fx.later(move |w, fx| w.switch_to(id, fx));
    }

    // —— 拖动删除 ——

    /// 有确认卡片停留着等确认
    pub(crate) fn asking(&self) -> bool {
        self.swipe.borrow().is_open()
    }

    /// 屏上有确认卡片（含推回途中的）
    pub(crate) fn cards_shown(&self) -> bool {
        self.swipe.borrow().cards().next().is_some()
    }

    /// 收起确认卡片，返回原来有没有
    pub(crate) fn close_card(&mut self) -> bool {
        let was = self.asking();
        self.swipe.get_mut().close();
        was
    }

    /// 卡片推回抽屉，返回它是哪个对话的。推回途中保持此刻这一页（下次拉出来时才回到第一页，见 sync_rename）
    fn done(&mut self) -> Option<u64> {
        self.swipe.get_mut().confirm()
    }

    /// 保存改名（改标题那一页上回车、点“保存”）
    pub(crate) fn save(&mut self, fx: &mut Fx<World>) {
        if self.editing.is_none() {
            return;
        }
        if let Some(id) = self.done() {
            let name = self.rename.text.clone();
            fx.later(move |w, fx| w.history_rename(id, &name, fx));
        }
    }

    /// 点“删除”：放进回收站，卡片推回抽屉
    fn delete(&mut self, fx: &mut Fx<World>) {
        if let Some(id) = self.done() {
            fx.later(move |w, fx| w.history_delete(id, fx));
        }
    }

    pub(in crate::view) fn animate_delete(&mut self, id: u64, store: &Store) {
        let Some(index) = store.position(id) else { return };
        let Some(c) = store.get(id) else { return };
        let width = f32::from(self.scroll.area().width);
        if !self.shown || width <= 0.0 {
            return;
        }
        let swipe = self.swipe.get_mut();
        let motion = DeleteMotion::new(swipe.offset(id), width, crate::motion::spring::now());
        let exiting = self.exiting.get_mut();
        let index = visible_index(index, exiting);
        let at = exiting.partition_point(|row| row.index < index);
        exiting.insert(at, ExitingRow { id, index, title: c.shown_title(), sub: subtitle(store, c, now_ms()), warn: swipe.progress_of(id), motion });
        if self.hover == Some(id) {
            self.hover = None;
        }
    }

    fn step_exits(&self, store: &Store, now: f64) -> (bool, bool) {
        let mut exiting = self.exiting.borrow_mut();
        let mut removed = 0;
        exiting.retain_mut(|row| {
            if row.motion.reflow.settled(now) || store.get(row.id).is_some() {
                removed += 1;
                return false;
            }
            row.index -= removed;
            true
        });
        let compacted = removed > 0;
        if compacted {
            self.snap.set(self.snap.get().wrapping_add(1));
        }
        (!exiting.is_empty(), compacted)
    }

    /// 点“编辑”：这一页收起，改标题的那一页展开，改名框聚焦、全选
    fn edit(w: &mut World, fx: &mut Fx<World>) {
        let h = &mut w.history;
        if !h.asking() || h.editing.is_some() {
            return;
        }
        h.editing = Some(silky_flat::ease::secs(silky_flat::now()));
        h.rename.select_all();
        let (cards, id) = (h.cards.clone(), h.rename.id());
        cards.focus_edit(id, w, fx);
    }

    /// 卡片开着时按回车：第一页是“编辑”，改标题那一页是“保存”
    pub(crate) fn enter(w: &mut World, fx: &mut Fx<World>) {
        if w.history.editing.is_some() {
            w.history.save(fx);
        } else {
            Self::edit(w, fx);
        }
    }

    fn rename_submit(w: &mut World, fx: &mut Fx<World>) {
        w.history.save(fx);
    }

    /// 卡片换了对话、或重新拉出来（fresh）：改名框填上那个对话此刻的标题，卡片回到第一页
    fn sync_rename(&mut self, store: &Store, fresh: bool) {
        let id = self.swipe.get_mut().id;
        if fresh || id != self.rename_for {
            self.rename_for = id;
            self.editing = None;
            let title = id.and_then(|id| store.get(id)).map(|c| c.shown_title().to_string()).unwrap_or_default();
            self.rename.reset_to(&title);
        }
    }

    /// 按住一行横着拖：拖动只作用于光标所在的那一行，移开就不再跟手，移进另一行再划就换成拖那一行
    fn drag(&mut self, id: u64, phase: DragPhase, at: Point<Px>, store: &Store) {
        let x = f32::from(at.x);
        match phase {
            DragPhase::Start => {
                let Some(title) = store.get(id).map(|c| c.shown_title()) else { return;
                };
                let fresh = !self.asking();
                self.swipe.get_mut().press(id, title, x);
                self.sync_rename(store, fresh);
            }
            DragPhase::Move => {
                let row = self.grip_row(at, store);
                self.swipe.get_mut().drag_over(row, x);
                self.sync_rename(store, false);
            }
            DragPhase::End => self.swipe.get_mut().release(),
        }
    }

    /// 拖动删除中光标所在的行（pos 为窗口坐标）。正在拖的那一行上下各放宽 GRIP_SLACK，横向不限：
    /// 拖出抽屉、划过遮罩也还算在它上面。别的行要落进行内 GRIP_INSET 以内、且光标在列表区域里才算移了过去
    fn grip_row(&self, pos: Point<Px>, store: &Store) -> Option<(u64, Str)> {
        let area = self.scroll.area();
        let y = f32::from(pos.y - area.y) + self.scroll.pos();
        let swipe = self.swipe.borrow();
        let exiting = self.exiting.borrow();
        let spacing = RowSpacing::new(&exiting, crate::motion::spring::now());
        if let Some((id, i)) = swipe.id.and_then(|id| Some((id, store.position(id)?))) {
            let top = spacing.top(visible_index(i, &exiting));
            if (top - GRIP_SLACK..=top + ROW_H + GRIP_SLACK).contains(&y) {
                return Some((id, swipe.title.clone()));
            }
        }
        if !area.contains(&pos) {
            return None;
        }
        let i = spacing.at(y, GRIP_INSET)?;
        let at = exiting.partition_point(|row| row.index < i);
        if exiting.get(at).is_some_and(|row| row.index == i) {
            return None;
        }
        let c = store.nth(i - at)?;
        Some((c.id, c.shown_title()))
    }

    /// 点了一行：这次按压拖动过的不算
    fn click(&mut self, id: u64, fx: &mut Fx<World>) {
        if self.swipe.get_mut().take_click() {
            self.open(id, fx);
        }
    }

    /// 弹簧推进到此刻，记下各张卡片的行此刻在窗口里的哪。返回还在动
    fn step(&self, store: &Store) -> bool {
        let mut swipe = self.swipe.borrow_mut();
        let moving = swipe.step(silky_flat::now());
        let (top, off) = (f32::from(self.scroll.area().y), self.scroll.pos());
        let exiting = self.exiting.borrow();
        let spacing = RowSpacing::new(&exiting, crate::motion::spring::now());
        swipe.locate(|id| {
            let i = store.position(id).map(|i| visible_index(i, &exiting))
                .or_else(|| exiting.iter().find(|row| row.id == id).map(|row| row.index))?;
            Some(top + spacing.top(i) + ROW_H * 0.5 - off)
        });
        moving
    }

    // —— 键盘、亮条 ——

    /// 键盘操作的对象：光标或 ↑↓ 键最后指向的对话；没有指向（或它已被删除）时为当前对话；都不在列表里时为 None
    fn target(&self, store: &Store) -> Option<usize> {
        let at = |id: u64| store.position(id);
        self.hover.and_then(at).or_else(|| self.current.and_then(at))
    }

    /// 键盘移动亮条、打开删除卡片时让那一行露出来
    fn reveal(&mut self, i: usize) {
        let spacing = RowSpacing::new(self.exiting.get_mut(), crate::motion::spring::now());
        let top = spacing.top(i);
        self.scroll.reveal(top - 4.0, top + spacing.pitch + 4.0);
    }

    /// 抽屉的键盘操作：↑↓ 移动高亮（与光标指向等价），回车打开高亮所在的对话
    pub(crate) fn key(&mut self, key: &str, store: &Store, fx: &mut Fx<World>) {
        let n = store.len();
        if n == 0 {
            return;
        }
        let at = self.target(store);
        let next = match key {
            "enter" => {
                if let Some(id) = at.and_then(|i| store.nth(i).map(|c| c.id)) {
                    self.open(id, fx);
                }
                return;
            }
            "up" => at.map_or(n - 1, |i| i.saturating_sub(1)),
            _ => at.map_or(0, |i| (i + 1).min(n - 1)),
        };
        self.hover = store.nth(next).map(|c| c.id);
        let i = visible_index(next, self.exiting.get_mut());
        self.reveal(i);
    }

    /// 光标移出后亮条留在最后指向的行上；不画亮条时才在移出时取消（↑↓ 键已经把高亮移到别的行时不动）
    fn hover(&mut self, id: u64, on: bool) {
        let to = if on { Some(id) } else { None };
        if self.hover != to && (on || self.hover == Some(id) && !keep_hover()) {
            self.hover = to;
        }
    }

    /// 标题、按钮这些随抽屉错峰入场的条目：自左侧滑入并淡入，收起时同时退场
    #[track_caller]
    fn item(&self, ui: &mut Ui<World>, i: usize, f: impl FnOnce(&mut Ui<World>)) {
        self.item_in(ui, i, &SLIDE_IN, f);
    }

    /// 同 item，外面那一层用 skin（要写 SLIDE_IN 那样的 slide）
    #[track_caller]
    pub(super) fn item_in(&self, ui: &mut Ui<World>, i: usize, skin: &'static Skin, f: impl FnOnce(&mut Ui<World>)) {
        ui.node(skin, i as u64, |ui| {
            if self.shown {
                ui.delay(ITEM_DELAY0 + ITEM_DELAY_STEP * i as f32);
            } else {
                ui.shift(-ITEM_SHIFT, 0.0);
                ui.opacity(0.0);
            }
            f(ui);
        });
    }
}

// —— 抽屉里的内容 ——

fn panel(w: &World, ui: &mut Ui<World>) {
    let (h, store) = (&w.history, &w.store);
    let page = look();
    let frame = crate::motion::spring::now();
    let (exiting, compacted) = h.step_exits(store, frame);
    if h.step(store) || exiting {
        ui.again();
    }
    // 上拉搜索开着时“新建对话”能拖、搜索框收在它里面（见 pull.rs）
    let pull = page.history_pull_search.then(|| {
        let now = silky_flat::ease::secs(silky_flat::now());
        let mut p = h.pull.borrow_mut();
        if p.step(now, true, !h.search.text.is_empty() || !store.filter().is_empty()) {
            ui.again();
        }
        (p.pose(now), p.geo.clone())
    });
    if pull.is_none() {
        h.pull.borrow_mut().step(0.0, false, false);
    }
    // 让位开着时，按钮往下拉多少，下面的搜索框与列表就往下让多少
    let room = pull.as_ref().filter(|_| page.history_pull_room).map_or(0.0, |(p, _)| p.below());
    // 列表先写、标题区后写（PANEL_COL 是倒排的列，排出来标题区仍在上面）：标题区画在列表上面。
    // 反过来的话列表的玻璃把“新建对话”拖动时浮起的投影当成背景折射、模糊进来，第一行整条忽然压暗
    ui.node(&PANEL_COL, 0, |ui| {
        ui.node(&LIST_AREA, 1, |ui| {
            if room > 0.0 {
                ui.shift(0.0, room);
            }
            list(h, store, frame, compacted, ui);
        });
        ui.node(&HEAD_COL, 0, |ui| {
            if let Some((_, geo)) = &pull {
                pull::spot_head(geo, ui);
            }
            h.item(ui, 0, |ui| {
                ui.node(&TITLES, 0, |ui| {
                    if let Some((p, _)) = &pull {
                        ui.opacity(p.title);
                    }
                    ui.text(&PLAIN, &TITLE, tr("对话"));
                    let count = if !store.filter().is_empty() {
                        trf("搜到 {} 个对话", &[&store.len()])
                    } else {
                        let n = store.len();
                        if n == 0 { tr("还没有保存的对话").to_owned() } else { trf("共 {} 个对话，自动保存在本机", &[&n])
                        }
                    };
                    ui.text(&PLAIN, &COUNT, &count);
                });
            });
            h.item(ui, 1, |ui| {
                // 与滑动亮条同款：浅蓝底、柔和投影、强调色文字。不画亮条时只有文字。
                // 底色是页面自定义里的“新建对话颜色”，玻璃时由玻璃决定；与亮条无关，关掉亮条也照常画
                let glass = GlassLook::of(&store.settings.glass, Surface::NewChat);
                if let Some((p, geo)) = &pull {
                    pull::new_chat(geo, p, glass, &page, ui);
                    return;
                }
                ui.node(&NEW_CHAT_BOX[if glass.is_some() { 0 } else { 1 + usize::from(page.bright_bar) }], 0, |ui| {
                    ui.on_press(|_, fx| fx.later(|w, fx| w.new_chat(fx)));
                    if let Some(g) = glass {
                        ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, ROW_RADIUS));
                    }
                    let lit = page.bright_bar && page.blue_ink;
                    ui.swap_recolor(&PLAIN, &NEW_CHAT_TEXT[usize::from(lit)], tr("新建对话"), lit);
                });
            });
            if let Some((p, geo)) = &pull {
                // 收着时整块不写，不占标题区的一份间距
                if p.open > 0.001 || p.opened {
                    pull::search(h, geo, p, room, &Kit::now(), ui);
                }
            } else {
            h.item(ui, 2, |ui| {
                // 搜索框
                let kit = Kit::now();
                ui.node(&SEARCH_ROW, 0, |ui| {
                    ui.node(&FILL, 0, |ui| {
                        kit.field(
                            ui,
                            0,
                            &h.search,
                            tr("搜索标题和内容"),
                            |w: &mut World| Some(&mut w.history.search),
                            |ui| ui.on_change(HistoryPanel::searched),
                        );
                    });
                });
            });
            }
        });
    });
}

fn list(h: &HistoryPanel, store: &Store, frame: f64, compacted: bool, ui: &mut Ui<World>) {
    let page = look();
    let exiting = h.exiting.borrow();
    let n = store.len() + exiting.len();
    let spacing = RowSpacing::new(&exiting, frame);
    // 项目水波涟漪关着时，行、亮条、选中背景的玻璃都不起涟漪
    let still = !page.history_ripple;
    let glass = GlassLook::of(&store.settings.glass, Surface::Conversation).map(|g| g.still(still));
    // 行间距为 0 时行紧挨着：整列是一块玻璃（一个大圆角），每行只是它的一条切片，跟着行滑入、淡入、拖动。
    // 各行不是各自一块玻璃，所以行之间没有亮边、投影，也不会透过模糊看到上一行。逐行滑入关掉时各行同时入场。
    // 一定要共用一块形状与背景：拼成几块相邻的玻璃的话，接缝处各自的边缘抗锯齿叠出一道白缝
    let merged = row_gap() <= 0.0;
    // 对话行和背景合并：行不再有自己的玻璃，直接落在抽屉的玻璃上，亮条也不画边与投影
    let blend = page.history_blend;
    if let Some(g) = glass.filter(|_| merged && n > 0 && !blend) {
        let scroll = h.scroll.view();
        let spacing = spacing.clone();
        ui.draw_seats(&COVER, 0, move |d, seats, w| list_glass(w, g, d.bounds, &scroll, seats, n, &spacing));
    }
    let row_glass = glass.filter(|_| !merged && !blend);
    let bars = Bars { bar: bar_glass().filter(|_| !blend).map(|g| g.still(still)), mark: selected_bg_glass().filter(|_| !blend).map(|g| g.still(still)), shadow: !blend };

    ui.scroller(&LIST, h.batch, h.scroll.driver(), |ui| {
        // 卡片跟着行走：有卡片时挂个监听，滚动算改过世界，下一帧卡片的表跟着重写
        if h.cards_shown() {
            ui.on_scroll(|_, _| {});
        }
        let mut e = entry(page.history_entry, 1.0, LIST_LAG);
        // 第一行直接用设置里的等待时间，切换项目时立即显示。
        if h.prompt {
            e.delay = 0.0;
        }
        ui.entrance(h.shown, e);
        if n == 0 {
            ui.node(&CONTENT, 0, |ui| {
                h.item(ui, 3, |ui| {
                    ui.node(&EMPTY, 0, |ui| {
                        ui.icon(&EMPTY_ICON, Icon::Chat as u32, LINE);
                        let empty = if store.filter().is_empty() {
                            tr("发送第一条消息后，对话会出现在这里")
                        } else {
                            tr("没有找到相关的对话")
                        };
                        ui.text(&PLAIN, &EMPTY_TEXT, empty);
                    });
                });
            });
            return;
        }
        let content = ui.styled(CONTENT.h((spacing.top(n) - row_gap()).max(0.0) + PANEL_PAD));
        ui.node(content, 1, |ui| {
            // 玻璃合成一整块、又关了逐行滑入时各行同时随抽屉入场，其余的滚进视口时才入场，滚出后复位
            let rows = |outer, ui: &mut Ui<World>| rows(h, store, bars, row_glass, outer, &spacing, frame, compacted, ui);
            if merged && !page.history_row_slide {
                h.item(ui, 2, |ui| rows(&ROW_STILL, ui));
            } else {
                ui.node(&PLAIN, 3, |ui| rows(&ROW_REVEAL, ui));
            }
        });
    });
}

/// 亮条、灰条的玻璃，实色的亮条要不要投影
#[derive(Clone, Copy)]
struct Bars {
    bar: Option<GlassLook>,
    mark: Option<GlassLook>,
    shadow: bool,
}

/// 灰条、亮条与看得见的各行
#[allow(clippy::too_many_arguments)]
fn rows(h: &HistoryPanel, store: &Store, bars: Bars, glass: Option<GlassLook>, outer: &'static Skin, spacing: &RowSpacing, frame: f64, compacted: bool, ui: &mut Ui<World>) {
    let page = look();
    let t = current_theme();
    let exiting = h.exiting.borrow();
    let (n, pitch) = (store.len() + exiting.len(), spacing.pitch);
    let position = |id| store.position(id).map(|i| visible_index(i, &exiting));
    let selected = h.current.and_then(position);
    let hovered = h.hover.and_then(position);
    let swipe = h.swipe.borrow();
    let tall = ui.styled(block().h(spacing.top(n)));
    ui.node(tall, 0, |ui| {
        let rest = |at| Rest { at, pitch, tall: ROW_H, snap: h.snap.get(), still: true, kicks: h.kicks, ..Rest::default() };
        // 换了当前对话：灰条从旧的一项滑到新的一项，标题跟着它变蓝。灰条关掉也照滑，只是看不见
        let mark = Rest { slides: true, ..rest(selected) };
        let paint = bars.mark.filter(|_| page.gray_bar).map(|g| move |d: &Drawn, w: &mut Pane| {
            paint_glass_rect(w, g, d.bounds, ROW_RADIUS, 1.0, selected_bg_fill(&current_theme()), d.alpha)
        });
        ui.mark_with(if paint.is_some() { &STRIP_GLASS } else { &MARK[usize::from(page.gray_bar)] }, mark, paint);
        if page.bright_bar {
            // 行号收拢时亮条已经在正确的视觉位置，接到新的行号时无需再展开。
            let bar = Rest { driven: true, drawer: !compacted, soft_entry: true, ..rest(highlight_target(hovered, selected)) };
            let paint = bars.bar.map(|g| move |d: &Drawn, w: &mut Pane| {
                paint_glass_rect(w, g, d.bounds, ROW_RADIUS, 1.0, bright_fill(&current_theme(), 1.0), d.alpha)
            });
            ui.bar_with(if paint.is_some() { &STRIP_GLASS } else { &BAR[usize::from(bars.shadow)] }, bar, paint);
        }
        let mut seen = ui.in_view(n, pitch);
        seen.end = (seen.end + spacing.folds.len()).min(n);
        let now = now_ms();
        let from = exiting.partition_point(|row| row.index < seen.start);
        let to = exiting.partition_point(|row| row.index < seen.end);
        let mut leaving = exiting[from..to].iter().peekable();
        let mut live = store.rows(seen.start - from..seen.end - to);
        let at = ui.styled(ROWS.abs(0.0, pitch * seen.start as f32).w_full().gap(row_gap()));
        ui.node(at, 1, |ui| {
            for i in seen {
                let gone = leaving.next_if(|row| row.index == i);
                let (id, title, sub, warn, dx) = if let Some(row) = gone {
                    let x = row.motion.x(frame, f32::from(h.scroll.area().width));
                    (row.id, row.title.clone(), row.sub.clone(), row.warn, x)
                } else {
                    let Some((_, c)) = live.next() else { continue };
                    (c.id, c.shown_title(), subtitle(store, c, now), swipe.progress_of(c.id), swipe.offset(c.id))
                };
                // 向右拖动删除：行跟着位移，标题随确认卡片展开渐变成警示色（被换下、正在推回的行也一样）
                ui.node(outer, id, |ui| {
                    ui.node(if gone.is_some() { &ROW_EXIT } else { &ROW }, 0, |ui| {
                        ui.cell(ROW_RADIUS);
                        ui.shift(dx, -spacing.shift(i));
                        if gone.is_none() {
                            ui.on_hover(move |w, fx, on| {
                                w.history.hover(id, on);
                                fx.rewrite_only(&w.history.flat);
                            });
                            ui.on_drag(move |w, fx, d| {
                                let at = fx.pane().pointer();
                                w.history.drag(id, d.phase, at, &w.store);
                            });
                            ui.on_press(move |w, fx| w.history.click(id, fx));
                        }
                        // 行的玻璃不画倒角：没有折射的边，亮边与高光都不出现，行与抽屉的背景融在一起（选中的只看亮条）
                        if let Some(g) = glass {
                            ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, ROW_RADIUS));
                        }
                        ui.node(&ROW_LINES, 1, |ui| {
                            if warn > 0.0 {
                                let on = page.blue_ink && h.current == Some(id);
                                let ink = ui.ink(mix(if on { t.accent } else { t.text }, t.danger, warn));
                                ui.text_ink(&PLAIN, &ROW_TITLE, &title, ink);
                            } else if page.blue_ink {
                                // 当前对话的标题是蓝色：换了当前对话，旧的一行的蓝字飘走、换成黑字升起，新的一行反过来（字不变也照样换一遍）。光标碰到的行不变色
                                let on = h.current == Some(id);
                                ui.swap_recolor(&PLAIN, &ROW_TITLES[usize::from(on)], &title, on);
                            } else {
                                ui.text(&PLAIN, &ROW_TITLE, &title);
                            }
                            ui.text(&PLAIN, &ROW_SUB, &sub);
                        });
                });
            });
            }
        });
    });
}

/// 整列合成的一块玻璃：各行是它的切片，跟着行入场、拖动
fn list_glass(w: &mut Pane, g: GlassLook, b: Rect<Px>, scroll: &ScrollView, seats: &[Seat], n: usize, spacing: &RowSpacing) {
    let (off, content) = (scroll.pos(), scroll.content());
    let vh = f32::from(b.height);
    // 整列玻璃的投影伸出第一行上面 LIST_SHADOW：裁切框往上多留出投影露在外面的那一截，
    // 没滚动时投影完整，滚过 LIST_SHADOW 之后才与列表齐平、交给渐隐。裁在列表顶边的话，投影在列表两侧的灰边
    // 到这里戛然而止，抽屉上横着一道分割线
    let lift = (LIST_SHADOW - off).clamp(0.0, LIST_SHADOW);
    let (y0, y1) = (f32::from(b.top()), f32::from(b.bottom()));
    let fade = ((y0, y0 + off.clamp(0.0, EDGE_FADE)), (y1 - (content - vh - off).clamp(0.0, EDGE_FADE), y1));
    let top = y0 - off;
    let list = Rect::new(Point::new(b.x + Px(LIST_PAD), Px(top)), Size::new(b.width - Px(LIST_PAD * 2.0), Px(spacing.top(n))));
    let shape = GlassShape::new(list, ROW_RADIUS).legible(1.0);
    let rows: SmallVec<[(usize, f32, f32); 32]> = seats
        .iter()
        .map(|s| {
            // 静止的位置不含滚动：从列表顶上数起
            let i = ((f32::from(s.rest.y) - y0) / ROW_H).round().max(0.0) as usize;
            (i, f32::from(s.at.x - s.rest.x), s.opacity.max(0.0))
        })
        .collect();
    let cut = |i: usize| {
        let y = top + spacing.top(i);
        if i == 0 { y - LIST_SHADOW } else if i == n { y + LIST_SHADOW } else { y }
    };
    let slices = smooth_slices(&rows, cut, |i| top + (spacing.top(i) + spacing.top(i + 1)) * 0.5, ROW_H);
    let slices = fade_slices(slices.into_iter(), fade.0, fade.1);
    let area = Rect::new(Point::new(b.x, b.y - Px(lift)), Size::new(b.width, b.height + Px(lift)));
    w.with_clip(area, |w| paint_glass_slices(w, g, area, shape, Arc::new(move |_| slices.clone())));
}

/// 行下面那一行小字：时间与消息数（搜索时是内容里搜到的那一段），看全部对话时前面标出项目、角色
fn subtitle(store: &Store, c: &Conversation, now: u64) -> String {
    let project = store.settings.project(c.meta.project).filter(|_| store.scope() == 0).map(|p| p.name.as_str());
    let owner: SmallVec<[&str; 2]> = [project, store.settings.character(c.meta.character).map(|p| p.name.as_str())].into_iter().flatten().collect();
    let mut sub = match store.snippet(c) {
        Some(hit) => hit,
        None => trf("{} · {} 条消息", &[&(relative_time(c.updated, now)), &c.messages.len()]),
    };
    if !owner.is_empty() {
        sub = format!("{} · {sub}", owner.join(" · "));
    }
    sub
}

// —— 编辑卡片 ——

/// 屏上所有的编辑卡片：拖动中 / 停留中的一张，加上随被换下的行一起收回的。卡片固定大小，像抽屉一样从对话抽屉的右缘底下拉出来，
/// 拉出的程度与被拖动那一行的位移同步；竖直方向与那一行居中，超出抽屉、浮在遮罩之上。
/// 还没拉出的部分裁在抽屉右缘，看上去是从面板底下滑出来的。
/// 先是“删除 / 取消 / 编辑”那一页；点了编辑，这一页的内容收起，改标题的那一页一项接一项自上而下展开
fn cards(w: &World, ui: &mut Ui<World>) {
    let (h, store) = (&w.history, &w.store);
    let moving = h.step(store);
    let swipe = h.swipe.borrow();
    let now = silky_flat::ease::secs(silky_flat::now());
    let exiting = h.exiting.borrow();
    // 换页途中逐帧写
    let flip = h.editing.map(|t| (now - t) as f32);
    if moving || (swipe.cards().next().is_some() && (h.scroll.moving() || !exiting.is_empty()))
        || flip.is_some_and(|t| t < PAGE_OUT + PAGE_IN + 3.0 * PAGE_STEP) {
        ui.again();
    }
    let glass = GlassLook::of(&store.settings.glass, Surface::Card);
    let lines = usize::from(look().lines);
    let kit = Kit::now();
    let (room, w) = (h.room, h.room.card_w());
    let stamp = now_ms();
    ui.node(&LAYER, 0, |ui| {
        for c in swipe.cards() {
            let y = (c.y - CARD_H * 0.5).clamp(CARD_MARGIN, (room.pane.1 - CARD_MARGIN - CARD_H).max(CARD_MARGIN));
            // 收起时整张卡片藏在抽屉右缘底下（或窗口右缘之外），随进度滑出
            let x = if room.beside() { (w + CARD_GAP) * c.progress - w } else { room.pane.0 - (w + CARD_MARGIN) * c.progress };
            let skin = ui.styled(CARD[usize::from(glass.is_some())][lines].abs(x, y).size(w, CARD_H));
            // 改标题那一页只属于停留着的那一张；收回途中的保持它收回时的样子
            let flip = flip.filter(|_| c.live || h.rename_for == Some(c.id));
            ui.node(skin, c.id, |ui| {
                ui.block();
                // 投影由玻璃画：阴影铺在底下、内部不挖空，透明的卡片会把它整片透出来
                if let Some(g) = glass {
                    ui.draw(&CARD_GLASS[lines], 0, move |d, w| paint_glass_fill(w, g, d.bounds, CARD_RADIUS));
                }
                let live = usize::from(c.live);
                match flip {
                    // 这一页收起：往上缩、淡掉
                    Some(t) if t >= PAGE_OUT => edit_page(h, &c, t - PAGE_OUT, glass, lines, live, &kit, ui),
                    _ => {
                        let gone = flip.map_or(0.0, |t| smootherstep(t / PAGE_OUT));
                        let sub = store.get(c.id).map(|conv| subtitle(store, conv, stamp));
                        let sub = sub.as_deref().or_else(|| exiting.iter().find(|row| row.id == c.id).map(|row| row.sub.as_str()));
                        menu_page(&c, sub.unwrap_or_default(), gone, glass, lines, live, ui);
                    }
                }
            });
        }
    });
}

/// 第一页：标题、时间与说明，下面“删除 / 取消 / 编辑”。gone 为收起的程度
fn menu_page(c: &Card, sub: &str, gone: f32, glass: Option<GlassLook>, lines: usize, live: usize, ui: &mut Ui<World>) {
    let t = current_theme();
    ui.node(&CARD_PAGE, 1, |ui| {
        ui.opacity(1.0 - gone);
        ui.shift(0.0, -PAGE_LIFT * gone);
        ui.node(&CARD_LINES, 0, |ui| {
            ui.text(&PLAIN, &CARD_TITLE, &c.title);
            ui.text(&PLAIN, &CARD_NOTE, sub);
            ui.text(&PLAIN, &CARD_NOTE, tr("删除的对话先放进回收站，可在设置里恢复"));
        });
        ui.leaf(&FILL, 1);
        ui.node(&CARD_BUTTONS, 2, |ui| {
            ui.node(&CANCEL[lines][live], 0, |ui| {
                if c.live {
                    ui.on_press(|w, fx| w.history.delete(fx));
                }
                ui.text(&PLAIN, &BUTTON_TEXT[2], tr("删除"));
            });
            ui.leaf(&FILL, 1);
            ui.node(&CANCEL[lines][live], 2, |ui| {
                if c.live {
                    ui.on_press(|w, fx| {
                        w.close_history_card(fx);
                    });
                }
                ui.text(&PLAIN, &BUTTON_TEXT[0], tr("取消"));
            });
            ui.node(&SAVE[usize::from(glass.is_some())][live], 3, |ui| {
                if c.live {
                    ui.on_press(HistoryPanel::edit);
                }
                if let Some(g) = glass {
                    ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g.tint(t.accent), d.bounds, BUTTON_RADIUS));
                }
                ui.text(&PLAIN, &BUTTON_TEXT[1], tr("编辑"));
            });
        });
    });
}

/// 改标题那一页：标题、改名框、说明、“取消 / 保存”，一项接一项自上而下展开。t 为展开开始后过了多久
#[allow(clippy::too_many_arguments)]
fn edit_page(h: &HistoryPanel, c: &Card, t: f32, glass: Option<GlassLook>, lines: usize, live: usize, kit: &Kit, ui: &mut Ui<World>) {
    let theme = current_theme();
    // 第 k 项此刻展开到几成：从上面落下来、淡入
    let unfold = |ui: &mut Ui<World>, k: usize| {
        let p = DRAWER_EASE.eval(((t - PAGE_STEP * k as f32) / PAGE_IN).clamp(0.0, 1.0));
        ui.opacity(p);
        ui.shift(0.0, -PAGE_LIFT * (1.0 - p));
    };
    ui.node(&CARD_PAGE, 2, |ui| {
        ui.node(&CARD_LINES, 0, |ui| {
            ui.node(&PLAIN, 0, |ui| {
                unfold(ui, 0);
                ui.text(&PLAIN, &CARD_TITLE, tr("编辑标题"));
            });
            ui.node(&PLAIN, 1, |ui| {
                unfold(ui, 1);
                // 改名框只跟着停留的那一张；收回途中的显示它的标题
                if c.live {
                    kit.field(ui, 0, &h.rename, tr("留空按第一条消息取名"), |w: &mut World| Some(&mut w.history.rename), |ui| {
                        ui.on_submit(HistoryPanel::rename_submit);
                    });
                } else {
                    ui.text(&PLAIN, &CARD_NAME, &c.title);
                }
            });
            ui.node(&PLAIN, 2, |ui| {
                unfold(ui, 2);
                ui.text(&PLAIN, &CARD_NOTE, tr("回车保存，留空恢复自动取的标题"));
            });
        });
        ui.leaf(&FILL, 1);
        ui.node(&CARD_BUTTONS, 2, |ui| {
            unfold(ui, 3);
            ui.leaf(&FILL, 0);
            ui.node(&CANCEL[lines][live], 1, |ui| {
                if c.live {
                    ui.on_press(|w, fx| {
                        w.close_history_card(fx);
                    });
                }
                ui.text(&PLAIN, &BUTTON_TEXT[0], tr("取消"));
            });
            ui.node(&SAVE[usize::from(glass.is_some())][live], 2, |ui| {
                if c.live {
                    ui.on_press(|w, fx| w.history.save(fx));
                }
                if let Some(g) = glass {
                    ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g.tint(theme.accent), d.bounds, BUTTON_RADIUS));
                }
                ui.text(&PLAIN, &BUTTON_TEXT[1], tr("保存"));
            });
        });
    });
}

// —— 样式 ——

const EASE: Curve = Curve::new(DRAWER_EASE.x1, DRAWER_EASE.y1, DRAWER_EASE.x2, DRAWER_EASE.y2);

static COVER: Skin = silky_flat::cover();
pub(super) static SLIDE_IN: Skin = block().slide(ITEM_DUR, EASE);
static PANEL_COL: Skin = col().full().pad_t(PANEL_PAD).reversed();
static HEAD_COL: Skin = col().pad_xy(PANEL_PAD, 0.0).pad_b(14.0).gap(18.0);
static TITLES: Skin = col().gap(4.0);
static TITLE: Type = ty(20.0, TEXT).semibold();
static COUNT: Type = ty(12.0, MUTED);
static SEARCH_ROW: Skin = row().center().gap(8.0);
static NEW_CHAT_BOX: [Skin; 3] = {
    const B: Skin = row().h(40.0).round(ROW_RADIUS).center().middle().gap(8.0).pointer();
    [B, B.fill(NEW_CHAT), B.fill(NEW_CHAT).shadows(&[Shadow { ink: BAR_SHADOW, dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false }])]
};
static NEW_CHAT_TEXT: [Type; 2] = [ty(13.5, TEXT).medium(), ty(13.5, ACCENT).medium()];

static LIST_AREA: Skin = block().grow().min_h(0.0);
static LIST: Skin = silky_flat::cover().scrolls().fades(EDGE_FADE);
const CONTENT: Skin = block().pad_xy(LIST_PAD, 0.0);
static EMPTY: Skin = col().pad_t(48.0).center().gap(12.0);
static EMPTY_ICON: Skin = block().size(30.0, 30.0).fixed();
static EMPTY_TEXT: Type = ty(12.5, MUTED);

const STRIP: Skin = silky_flat::cover().round(ROW_RADIUS);
static STRIP_GLASS: Skin = STRIP;
static MARK: [Skin; 2] = [STRIP, STRIP.fill(MARKED)];
static BAR: [Skin; 2] = [STRIP.fill(BRIGHT), STRIP.fill(BRIGHT).shadows(&[Shadow { ink: BAR_SHADOW, dx: 0.0, dy: 2.0, blur: 4.0, spread: 0.0, outer: false }])];

const ROWS: Skin = col();
static ROW_STILL: Skin = block().fixed();
static ROW_REVEAL: Skin = block().fixed().reveal();
static ROW_EXIT: Skin = row().h(ROW_H).pad_xy(12.0, 0.0).round(ROW_RADIUS).center().gap(12.0);
static ROW: Skin = ROW_EXIT.pointer();
static ROW_LINES: Skin = col().grow().min_w(0.0).gap(3.0);
const ROW_TITLE_TYPE: Type = ty(13.5, TEXT).ellipsis();
static ROW_TITLE: Type = ROW_TITLE_TYPE;
/// 平常的、当前对话的（蓝色）
static ROW_TITLES: [Type; 2] = [ROW_TITLE_TYPE, ROW_TITLE_TYPE.ink(ACCENT)];
static ROW_SUB: Type = ty(11.5, MUTED);

static LAYER: Skin = block().full();
static CARD: [[Skin; 2]; 2] = {
    const C: Skin = col().between().pad(CARD_PAD).round(CARD_RADIUS);
    const F: Skin = C.fill(PANEL).shadows(&[
        Shadow { ink: CARD_FAR, dx: 0.0, dy: 10.0, blur: 14.0, spread: 0.0, outer: false },
        Shadow { ink: CARD_NEAR, dx: 0.0, dy: 1.0, blur: 1.5, spread: 0.0, outer: false },
    ]);
    [[F, F.border(1.0, LINE)], [C, C.border(1.0, Ink::NONE)]]
};
/// 玻璃与卡片的外轮廓重合
static CARD_GLASS: [Skin; 2] = [block().inset(0.0), block().inset(-1.0)];
/// 卡片的一页：上面几行字，底下一排按钮
static CARD_PAGE: Skin = col().grow().w_full().min_h(0.0);
static CARD_LINES: Skin = col().gap(6.0);
static CARD_TITLE: Type = ty(17.0, TEXT).line(22.0).semibold().ellipsis();
static CARD_NAME: Type = ty(12.0, MUTED).line(17.0).ellipsis();
static CARD_NOTE: Type = ty(12.0, MUTED).line(17.0).ellipsis();
static CARD_BUTTONS: Skin = row().center().gap(8.0);
const BUTTON_RADIUS: f32 = 8.0;
const BUTTON: Skin = row().h(34.0).pad_xy(16.0, 0.0).round(BUTTON_RADIUS).center().middle();
static CANCEL: [[Skin; 2]; 2] = [[BUTTON, BUTTON.pointer()], [BUTTON.border(1.0, LINE), BUTTON.border(1.0, LINE).pointer()]];
static SAVE: [[Skin; 2]; 2] = [[BUTTON.fill(ACCENT), BUTTON.fill(ACCENT).pointer()], [BUTTON, BUTTON.pointer()]];
static BUTTON_TEXT: [Type; 3] = [ty(13.0, TEXT).line(18.0).medium(), ty(13.0, USER_FG).line(18.0).medium(), ty(13.0, DANGER).line(18.0).medium()];

#[cfg(test)]
#[path = "history_panel_test.rs"]
mod tests;

