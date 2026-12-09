//! 对话记录里向右拖动编辑：按住一行向右拖，行沿一条先慢后快的曲线跟着手指走——起步有明显的阻力，越拖越快；
//! 一张固定大小的编辑卡片同时像抽屉一样从对话抽屉的右缘底下被拉出来，拉出的程度与行的位移同步。
//! 拖过门限就不再跟手：行带着此刻的速度自己滑到底，卡片完整拉出；还按着时退回到门限的一半左右，又恢复跟手。
//! 松手时已经到底就停在那里等着改名、删除或取消，否则行与卡片一起平稳地推回原位。
//! 松手看的是“照这个速度会落到哪”（`projected`）：没拖到门限、但正往右一甩松手，照样滑到底；到了底又往回一甩松手，就收回去
//! 拖开一行后又按住（或点开）另一行：被换下的那一行带着此刻的位移从右往左平稳推回，卡片随它收回抽屉，
//! 不会一下子跳回原位；它还没推回时又被按住，就从此刻的位置接着拖。
//! 拖动只作用于光标所在的那一行：不松手竖直移开时它不再跟手（已过门限就停在底部等待确认，否则推回原位），
//! 移回来从此刻的位置接着拖；移进另一行再往右划，拖动就交给那一行，上一行连同拉出的卡片一起推回。
//! 弹簧按时间求值（见 silky_flat 的 segment.rs），每帧按这一帧的时刻取值，不随渲染时刻的抖动忽快忽慢。
//! 卡片伸出抽屉、浮在遮罩之上，位置跟着那一行（见 history_panel.rs）。
//! 由引擎的拖动驱动（按下 / 移动 / 松开）：触屏上在行上横着划也是它，按在还没入场的行上等看得清了才开头

use std::time::Instant;

use silky_flat::{Str, VelocityTracker};

use crate::consts::HAND_OMEGA;
use crate::motion::spring::{Damping, Spring};

/// 到底时行的位移（px）：卡片完整拉出，行停在这里等待确认
pub(crate) const SWIPE_END: f32 = 104.0;
/// 手指拖过这么远（px）就直接到底
const SNAP_AT: f32 = 112.0;
/// 到底之前行沿 SNAP_VIS·u² 走（u = 拖动距离 / SNAP_AT）：起步几乎不动，越往后越快，
/// 到门限时行的速度约是手指的 1.1 倍，正好顺势滑到底
const SNAP_VIS: f32 = 62.0;
/// 到底后手指退回到门限的这个比例以内，恢复跟手（与门限错开，在门限附近抖动时不会来回切换）
const UNSNAP_AT: f32 = 0.55;
/// 按下后横向移动超过这个距离才算拖动；拖动过的这次按压松手时不再打开对话
const DRAG_SLOP: f32 = 4.0;
/// 目标一下子跳开时（退回门限内恢复跟手、移回这一行、从推回途中接着拖）放慢追赶，不一下子弹过去：
/// 离目标 CATCH_GAP 以外按 CATCH_OMEGA，越近越硬，到 HAND_GAP 以内正好是 HAND_OMEGA，从此照常跟手。
/// 只看这一次是不是跳开，不看落后多少：手指拖得快时行本来就落后 2v/ω，以前一过 CATCH_GAP 刚度当场掉到 1/25，
/// 行在拉出卡片的途中顿一下，落后在门限附近时还逐帧来回切
const CATCH_OMEGA: f32 = 18.0;
const CATCH_GAP: f32 = 18.0;
const HAND_GAP: f32 = 2.0;
/// 滑到底：临界阻尼，接着拖动时的速度滑过去，不过冲
const OPEN_OMEGA: f32 = 16.0;
/// 推回原位：临界阻尼，抽屉一样平稳合上
const CLOSE_OMEGA: f32 = 15.0;
/// 同时在推回途中的行最多保留几行：更早的直接落回原位（只有极快地连续换行才会碰到）
const MAX_LEAVING: usize = 3;
/// 松手时按“再顺着这个速度走这么久（秒）会到哪”判断：甩一下就算拖到了（同 iOS 的投影：松手的速度 × 减速的时间常数）
const PROJECT_SEC: f32 = 0.12;
/// 手指（光标）的速度至少这么快（px/s）才按甩出去算：慢慢挪着松手只看位置
const FLICK_VEL: f32 = 400.0;

/// 松手时手指在 r（拖动距离），速度 v（px/s）：照这个速度会落到哪
pub(crate) fn projected(r: f32, v: f32) -> f32 {
    if v.abs() >= FLICK_VEL { r + v * PROJECT_SEC } else { r }
}

/// 还没追上手指时的角频率：离目标 gap 远，CATCH_GAP 以外是 CATCH_OMEGA，到 HAND_GAP 连续地升到 HAND_OMEGA
fn catch_omega(gap: f32) -> f32 {
    let k = ((CATCH_GAP - gap) / (CATCH_GAP - HAND_GAP)).clamp(0.0, 1.0);
    CATCH_OMEGA + (HAND_OMEGA - CATCH_OMEGA) * k * k * (3.0 - 2.0 * k)
}

/// 被换下、正在推回原位的一行，卡片随它一起收回
struct Leaving {
    id: u64,
    title: Str,
    dx: Spring,
    /// 这一行的中线此刻在窗口里多高：对话删掉后卡片推回的途中停在最后的地方
    y: Option<f32>,
}

/// 屏上的一张编辑卡片：拖动中 / 停留中的那一张，或随被换下的行收回的
pub(crate) struct Card {
    pub(crate) id: u64,
    pub(crate) title: Str,
    /// 那一行的中线在窗口里多高
    pub(crate) y: f32,
    /// 拉出的程度（0..1）
    pub(crate) progress: f32,
    /// 停留拉出、等待确认：只有这一张响应按钮
    pub(crate) live: bool,
}

pub(crate) struct Swipe {
    /// 拖动中、或卡片所属的对话
    pub(crate) id: Option<u64>,
    /// 卡片上显示的对话标题：对话删掉后，卡片推回的那段动画里仍要显示
    pub(crate) title: Str,
    press_x: f32,
    /// 按下时这一行已经到底（卡片开着时再按住它）：拖动距离从门限算起，往右拖保持到底，往回拖才收起
    press_base: f32,
    dragging: bool,
    /// 本次按压已经拖动过：松手时的点击不再打开对话
    moved: bool,
    /// 拖动中光标还在这一行上（竖直方向）：移开后行不再跟手
    attached: bool,
    /// 拖动中光标移进的另一行，与在那一行上往右划的起点（光标在它上面时最靠左的位置）
    pending: Option<(u64, Str, f32)>,
    /// 拖动中已经过了门限、正在（或已经）滑到底
    snapped: bool,
    /// 卡片停留拉出、等待确认
    open: bool,
    /// 行的位移；卡片拉出的程度就是它与 SWIPE_END 之比，两者始终同步
    dx: Spring,
    /// 位移已经贴着手指走（按 HAND_OMEGA 跟手）；别的目标（滑到底、推回、换行）接手后为 false，追上之前按 catch_omega 放慢
    hand: bool,
    /// 上一帧的动画时间：位移都按它取
    at: f64,
    /// 同 Leaving::y
    y: Option<f32>,
    /// 被换下、正在推回原位的行
    leaving: Vec<Leaving>,
    /// 手指（光标）横向的速度：按事件发生的时刻拟合（见 silky_flat 的 velocity.rs），松手时据此判断是不是甩了一下
    track: VelocityTracker,
    /// 此刻的拖动距离（含 press_base）
    reach: f32,
}

impl Swipe {
    pub(crate) fn new() -> Self {
        Self {
            id: None,
            title: Str::default(),
            press_x: 0.0,
            press_base: 0.0,
            dragging: false,
            moved: false,
            attached: false,
            pending: None,
            snapped: false,
            open: false,
            dx: Spring::rest(0.0, HAND_OMEGA, Damping::Critical, 0.05),
            hand: false,
            at: f64::NEG_INFINITY,
            y: None,
            leaving: Vec::new(),
            track: VelocityTracker::new(),
            reach: 0.0,
        }
    }

    /// 换到另一行：上一行带着此刻的位移平稳推回原位、卡片随之收回；
    /// 换到的这一行若正在推回途中，从它此刻的位置接着来
    fn retarget_row(&mut self, id: u64, title: Str) {
        if self.id != Some(id) {
            let resumed = self.leaving.iter().position(|l| l.id == id).map(|k| self.leaving.remove(k));
            let t = self.now();
            if let Some(old) = self.id.filter(|_| self.dx.value(t) > 0.05 || self.dx.goal() > 0.0) {
                let mut dx = self.dx;
                dx.tune(CLOSE_OMEGA, Damping::Critical, t);
                dx.aim(0.0, t);
                if self.leaving.len() >= MAX_LEAVING {
                    self.leaving.remove(0);
                }
                self.leaving.push(Leaving { id: old, title: std::mem::take(&mut self.title), dx, y: self.y.take() });
            }
            self.hand = false;
            match resumed {
                Some(l) => {
                    self.dx = l.dx;
                    self.y = l.y;
                }
                None => {
                    self.dx.snap(0.0);
                    self.y = None;
                }
            }
            self.open = false;
        }
        self.id = Some(id);
        self.title = title;
    }

    /// 在某一行按下：可能开始拖动
    pub(crate) fn press(&mut self, id: u64, title: Str, x: f32) {
        self.press_at(id, title, x, silky_flat::input_time());
    }

    fn press_at(&mut self, id: u64, title: Str, x: f32, at: Instant) {
        self.retarget_row(id, title);
        self.press_x = x;
        self.press_base = if self.open { SNAP_AT } else { 0.0 };
        self.reach = self.press_base;
        self.snapped = self.open;
        self.dragging = true;
        self.moved = false;
        self.attached = true;
        self.pending = None;
        self.open = false;
        self.track.reset();
        self.track.add(at, x);
    }

    /// 拖动中鼠标移动：row 为光标此刻所在的行（竖直方向，含离开 / 换行的容差，见 history_panel.rs 的 grip_row）。
    /// 光标还在拖动的那一行上：照常跟手；竖直移开：不再跟手，已过门限就停在底部等待确认，否则推回原位；
    /// 移回来：像重新按下一样从此刻的位置起算；移进另一行：在那一行上往右划过 DRAG_SLOP 才把拖动交给它
    /// （光标只是路过、或松手时还没划，上一行的卡片照旧开着），起点是光标在它上面时最靠左的位置
    pub(crate) fn drag_over(&mut self, row: Option<(u64, Str)>, x: f32) {
        if !self.dragging {
            return;
        }
        let Some((id, title)) = row else {
            self.pending = None;
            self.detach();
            return;
        };
        if self.id == Some(id) {
            self.pending = None;
            if !self.attached {
                self.attached = true;
                self.press_x = x;
                self.press_base = if self.open { SNAP_AT } else { 0.0 };
                self.snapped = self.open;
                self.open = false;
                self.track.reset();
            }
            self.drag_to(x);
            return;
        }
        self.detach();
        let start = match &mut self.pending {
            Some(p) if p.0 == id => {
                p.2 = p.2.min(x);
                p.2
            }
            _ => {
                self.pending = Some((id, title, x));
                x
            }
        };
        if x - start > DRAG_SLOP {
            if let Some((id, title, start)) = self.pending.take() {
                self.retarget_row(id, title);
                self.attached = true;
                self.moved = true;
                self.press_x = start;
                self.press_base = 0.0;
                self.snapped = false;
                self.track.reset();
                self.drag_to(x);
            }
        }
    }

    /// 光标竖直离开了拖动中的那一行：行不再跟手。拖动过就按松手处理（已过门限停在底部，否则推回）；
    /// 还没横着拖过（按住后直接移开，不算点击），回到按下前的样子
    fn detach(&mut self) {
        if std::mem::replace(&mut self.attached, false) {
            self.open = if self.moved { std::mem::take(&mut self.snapped) } else { self.press_base > 0.0 };
            self.settle();
        }
    }

    /// 拖动中：只响应向右。没过门限时行沿先慢后快的曲线跟手，过了门限直接滑到底
    pub(crate) fn drag_to(&mut self, x: f32) {
        self.drag_to_at(x, silky_flat::input_time());
    }

    fn drag_to_at(&mut self, x: f32, at: Instant) {
        if !self.dragging || !self.attached {
            return;
        }
        self.track.add(at, x);
        let raw = x - self.press_x;
        if !self.moved && raw.abs() <= DRAG_SLOP {
            return;
        }
        self.moved = true;
        let r = (self.press_base + raw).max(0.0);
        self.reach = r;
        if r >= SNAP_AT {
            self.snapped = true;
        } else if r < SNAP_AT * UNSNAP_AT {
            self.snapped = false;
        }
        if self.snapped {
            let t = self.now();
            self.hand = false;
            self.dx.tune(OPEN_OMEGA, Damping::Critical, t);
            self.dx.aim(SWIPE_END, t);
        } else {
            self.follow(r, self.now());
        }
    }

    /// 跟手：拖动距离为 r 时行的目标，从 t 时刻起换
    fn follow(&mut self, r: f32, t: f64) {
        let u = r / SNAP_AT;
        let vis = SNAP_VIS * u * u;
        let gap = (vis - self.dx.value(t)).abs();
        self.hand |= gap <= HAND_GAP;
        self.dx.tune(if self.hand { HAND_OMEGA } else { catch_omega(gap) }, Damping::Critical, t);
        self.dx.aim(vis, t);
    }

    /// 换目标的时刻：此刻，不早于上一帧（事件的时刻比上一帧还早时，从上一帧画出来的样子接着走）
    fn now(&self) -> f64 {
        crate::motion::spring::now().max(self.at)
    }

    /// 松手：已经到底就停住等待确认，否则推回原位（光标早已移开那一行时，移开时已经这样处理过）
    pub(crate) fn release(&mut self) {
        self.release_at(silky_flat::input_time());
    }

    /// 松手：按照此刻的速度会落到哪判断（projected）。没到门限但正往右甩：滑到底；到了底又正往回甩、照这样会退回门限的一半以内：收回去
    fn release_at(&mut self, at: Instant) {
        if !std::mem::take(&mut self.dragging) {
            return;
        }
        self.pending = None;
        if self.attached {
            let snapped = std::mem::take(&mut self.snapped);
            let r = projected(self.reach, self.track.velocity_at(at));
            self.open = self.moved && if snapped { r >= SNAP_AT * UNSNAP_AT } else { r >= SNAP_AT };
            self.settle();
        }
    }

    /// 停住（滑到底）或推回原位
    fn settle(&mut self) {
        self.snapped = false;
        self.hand = false;
        let (omega, to) = if self.open { (OPEN_OMEGA, SWIPE_END) } else { (CLOSE_OMEGA, 0.0) };
        let t = self.now();
        self.dx.tune(omega, Damping::Critical, t);
        self.dx.aim(to, t);
    }

    /// 行的点击是否照常打开对话：本次按压拖动过就吞掉这次点击
    pub(crate) fn take_click(&mut self) -> bool {
        !std::mem::take(&mut self.moved)
    }

    /// 直接打开某一行的编辑卡片：行滑到底，卡片随之拉出（测试用，界面上只靠拖动打开）
    #[cfg(test)]
    pub(crate) fn open_card(&mut self, id: u64, title: Str) {
        self.retarget_row(id, title);
        self.dragging = false;
        self.pending = None;
        self.open = true;
        self.settle();
    }

    pub(crate) fn close(&mut self) {
        self.dragging = false;
        self.pending = None;
        self.open = false;
        self.settle();
    }

    /// 卡片上的事办完了（改名保存、确认删除）：返回卡片所属的对话，卡片推回抽屉
    pub(crate) fn confirm(&mut self) -> Option<u64> {
        if !self.open {
            return None;
        }
        self.open = false;
        self.settle();
        self.id
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// 卡片是否还在屏上（含推回动画）
    #[cfg(test)]
    pub(crate) fn card_visible(&self) -> bool {
        self.dx.value(self.at) > 0.05 || self.dx.goal() > 0.0 || !self.leaving.is_empty()
    }

    /// 拖动中 / 停留中那一行的卡片拉出的程度（0..1），与行的位移同步
    #[cfg(test)]
    pub(crate) fn card_progress(&self) -> f32 {
        (self.dx.value(self.at) / SWIPE_END).clamp(0.0, 1.0)
    }

    /// 某一行此刻的位移弹簧：拖动中 / 停留中的，或正在推回的
    fn spring_of(&self, id: u64) -> Option<&Spring> {
        if self.id == Some(id) {
            return Some(&self.dx);
        }
        self.leaving.iter().find(|l| l.id == id).map(|l| &l.dx)
    }

    /// 某一行此刻的水平位移
    pub(crate) fn offset(&self, id: u64) -> f32 {
        self.spring_of(id).map_or(0.0, |s| s.value(self.at).max(0.0))
    }

    /// 某一行的卡片拉出的程度（0..1）：行的图标随它渐变成警示色
    pub(crate) fn progress_of(&self, id: u64) -> f32 {
        self.spring_of(id).map_or(0.0, |s| (s.value(self.at) / SWIPE_END).clamp(0.0, 1.0))
    }

    /// 各张卡片的行此刻的中线在哪（y 按对话求）。行没有了的（对话删掉了）停在最后的地方
    pub(crate) fn locate(&mut self, y: impl Fn(u64) -> Option<f32>) {
        if let Some(id) = self.id {
            self.y = y(id).or(self.y);
        }
        for l in &mut self.leaving {
            l.y = y(l.id).or(l.y);
        }
    }

    /// 屏上的编辑卡片：先画推回中的，最后画拖动中 / 停留中的那一张（叠在最上面）。行的位置还没量到时不画
    pub(crate) fn cards(&self) -> impl Iterator<Item = Card> + '_ {
        let card = |id: u64, title: &Str, y: Option<f32>, dx: &Spring, live: bool| {
            let progress = (dx.value(self.at) / SWIPE_END).clamp(0.0, 1.0);
            y.filter(|_| progress > 1e-3).map(|y| Card { id, title: title.clone(), y, progress, live })
        };
        self.leaving
            .iter()
            .filter_map(move |l| card(l.id, &l.title, l.y, &l.dx, false))
            .chain(self.id.and_then(|id| card(id, &self.title, self.y, &self.dx, self.open)))
    }

    /// 推进到 now，返回是否还需要下一帧
    pub(crate) fn step(&mut self, now: Instant) -> bool {
        // 跟手时的目标是手指在这一帧时刻的位置，从上一帧起换（手指是上一帧之后挪过去的）；过没过门限仍按事件判断
        let prev = self.at;
        self.at = self.at.max(silky_flat::ease::secs(now));
        let from = crate::motion::spring::since(prev, self.at);
        if self.dragging && self.attached && self.moved && !self.snapped {
            if let Some(x) = self.track.resample(now) {
                let r = (self.press_base + x - self.press_x).max(0.0);
                if r < SNAP_AT {
                    self.follow(r, from);
                }
            }
        }
        // 拖动中没有新的位移时不必逐帧重绘：鼠标一动根视图就会重绘，窗口级监听随之续上
        let t = self.at;
        self.leaving.retain(|l| !l.dx.settled(t));
        !(self.dx.settled(t) && self.leaving.is_empty())
    }
}

#[cfg(test)]
#[path = "swipe_test.rs"]
mod tests;
