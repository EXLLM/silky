//! 消息的多功能栏（复制 / 选取 / 编辑 / 重试回答 / 开对话分支 / 朗读 / 删除 / 结束阅读）：在一条消息上按住鼠标往下拽，工具栏从消息底下滑出来。
//! 手势与对话记录的拖动删除（swipe.rs）同一套思路，只是方向朝下：
//! - 没拽过门限时工具栏贴着区域底边、沿先慢后快的曲线跟手，起步有阻力；
//! - 拽过门限就不再跟手（见 Reveal）：工具栏区域以临界阻尼平稳撑开，后面的消息被柔和地推开、不回弹；
//!   工具栏自消息底下一路滑出，带着速度越过停靠位置几 px，再一口气退回落定（见 Phase::Settle）；
//! - 松手时已经弹开就停在那里，否则平稳收回；在打开着的消息上再按住往上推，就把它收回去；
//!   松手看的是“照这个速度会落到哪”（同 swipe.rs 的 projected）：没拽到门限、但正往下一甩松手，照样弹开；弹开了又往回一甩，就收回去；
//! - 换到另一条消息时，原来那条的工具栏平稳收回，不会一下子消失。
//!
//! 样子是水滴分裂：往下拽时消息的气泡跟着鼓起来（swell），底边鼓出一颗水滴，与气泡融成一体（fuse，见 render/goo.rs）；
//! 过了门限水滴往下落、连着颈挂在停靠位置，大气泡弹回原样（轻轻晃一下）；接着水滴横着流开成一排按钮（spread），
//! 流开的同时颈往里缩、断开，颜色由气泡的渐渐变成工具栏的。
//! 收起时按入场倒过来的次序走（只倒次序、不倒放：倒放的弹簧收尾是加速冲到底，后面的消息会一下撞停）：
//! 一排按钮先缩回一颗水滴（远端的字先淡掉、颜色退回气泡的），颈重新连上；连上了水滴才往上被吸回气泡里，
//! 气泡吞下它时轻轻鼓一下（入场分裂时弹回的那一下倒过来），后面的消息这时才被拉回去（见 Reveal::close、RETRACT_AT）。拽着往上推时也先缩回水滴再收。
//! 点一个按钮：别的按钮很快淡掉，一排的远端收到它身上、带着它滑回锚定那头（水滴冒出来的地方，紧挨着消息；远端拖在后面一点，像卷尺收回），
//! 它的字换成“……中”并扫过流光（同设置里“测试 → 测试中…”），过一会儿才执行（见 PRESS_HOLD）；做完了字再换回原来的，停一下才收起（见 DONE_HOLD）。
//!
//! 工具栏占在消息下方的布局里（推开后面的消息），区域高度就是拉出的程度、从不越过 BAR_H：
//! 回弹只发生在工具栏自身的滑动上，后面的整列消息不跟着上下晃。弹簧按时间求值（见 silky_flat 的 segment.rs），每帧按这一帧的时刻取值。
//!
//! 静止的字形竖直方向只按整像素栅格化：几 px 的回弹若按指数曲线爬回去，
//! 文字会在峰值停住一两百毫秒、再每隔 50~80ms 跳 1px，看上去就是落位时一顿一顿的卡。
//! 所以排版按对齐到设备像素的形态（RevealState::snapped），舍掉的零头在绘制时补上：
//! 后面被推开的消息、工具栏连同里面的字按 1/4 像素连续地走，不再每帧 1、3、1、2 px 地跳。
//! 末段临界阻尼接五次落地曲线（Spring::landing），位置、速度和加速度连续，恰好停在目标上；
//! 越界回弹是一次过峰的欠阻尼摆动

use std::time::Instant;

use silky_flat::VelocityTracker;

use crate::consts::HAND_OMEGA;
use crate::i18n::tr;
use crate::motion::spring::{Damping, Spring, SMOOTH_RATIO};
use crate::view::chat::swipe::projected;

/// 工具栏区域完全拉出时的高度（px）：工具栏到位时离消息底边 PILL_TOP，自身高 PILL_H，下面再留一点
pub(crate) const BAR_H: f32 = 48.0;
/// 工具栏（一排按钮）的高度，与到位时顶边离消息底边的距离
pub(crate) const PILL_H: f32 = 36.0;
pub(crate) const PILL_TOP: f32 = 6.0;
/// 往下拽过这么远（px）就直接弹开
const SNAP_AT: f32 = 64.0;
/// 到门限之前工具栏沿 SNAP_VIS·u² 拉出（u = 拽动距离 / SNAP_AT）：起步几乎不动，越往后越快
const SNAP_VIS: f32 = 30.0;
/// 弹开后手指退回到门限的这个比例以内，恢复跟手（与门限错开，在门限附近抖动时不会来回切换）
const UNSNAP_AT: f32 = 0.55;
/// 按下后竖直移动超过这个距离才算拽动
const DRAG_SLOP: f32 = 4.0;
/// 弹开后区域撑开：临界阻尼，约 0.25s 撑开到九成，不过冲（后面的消息只被推开一次，不回弹）
const AREA_OMEGA: f32 = 16.0;
/// 滑出：临界阻尼的弹簧瞄准停靠位置再往下 SLIDE_AIM 处，带着速度越过停靠位置（约 0.2s），随后交给 Settle。
/// 区域撑开得比工具栏滑出略快，工具栏始终是滑进已经让出的空间里，几乎不越过区域底边（越过的部分见 SLIDE_ROOM）
const SLIDE_OMEGA: f32 = 12.0;
const SLIDE_AIM: f32 = 16.0;
/// 越过停靠位置后的回弹：欠阻尼弹簧接过越过时的速度，外冲约 0.08s 到峰值（4~5px），再约 0.2s 退回停靠位置。
/// 峰值处不停顿，退回途中逐帧都在走；ζ 让退回后的反向越界只有峰值的约 5%（不到半个像素，对齐后看不出来）
const SETTLE_OMEGA: f32 = 14.0;
const SETTLE_ZETA: f32 = 0.68;
/// 回弹的余波不再超出这么多（px）就落到停靠位置：已在半个设备像素以内，对齐到像素后画面不再变化，不必再出帧
const SETTLE_SNAP: f32 = 0.2;
/// 工具栏的裁剪框比区域往下多出这么多：回弹时工具栏略越过区域底边、伸进消息间隙，不被切掉
pub(crate) const SLIDE_ROOM: f32 = 10.0;
/// 落定门限（px）
const SLIDE_EPS: f32 = 0.05;
/// 区域与贴边跟随开始接入落地曲线的距离（px）。
/// 字只能整像素移动时这里补的是 60px/s 的最低速度（每帧 1px），减速到一半就变成匀速、到底猛地停住；后来按 1/4 像素绘制，降到 20px/s，
/// 仍是匀速到底一下停住。现在速度连续地降到 0
const SETTLE_LAND: f32 = 4.0;
/// 收回：区域与工具栏同以临界阻尼平稳合上、不过冲
const CLOSE_OMEGA: f32 = 15.0;
/// 气泡分裂：拽到门限时大气泡鼓到 swell = 1（几 px 见绘制）；颈断开后欠阻尼弹回，回弹一次、略瘪一点再落定
const SWELL_OMEGA: f32 = 15.0;
const SWELL_ZETA: f32 = 0.42;
/// 水滴与气泡融在一起的程度：开始流开时以临界阻尼松开，收起、拽回时重新融上
const FUSE_OMEGA: f32 = 16.0;
/// 水滴横着流开：弹开后等 SPREAD_DELAY（水滴落到停靠位置、连着颈挂住）才开始，略过一点再收回整宽；
/// 收回时先缩回一颗再缩回大气泡底下（拽着往上推时缩得慢一点，跟手）
const SPREAD_DELAY: f64 = 0.2;
const SPREAD_FOLD_OMEGA: f32 = 26.0;
const SPREAD_OMEGA: f32 = 13.0;
const SPREAD_ZETA: f32 = 0.72;
/// 收起时一排按钮缩回水滴：临界阻尼，约 0.16s 缩到 RETRACT_AT（颈连上），约 0.28s 缩成一颗，与入场流开（约 0.26s 流到整宽）一样快、不回弹。
/// 以前取 22（快出七成），按钮一下子全没了，颜色也一闪就退回去，看上去不像入场倒过来
const SPREAD_CLOSE_OMEGA: f32 = 17.0;
/// 缩回到这里颈已经重新连上（见 render/goo.rs 的 bond），水滴开始往上被吸回气泡、区域开始合上
const RETRACT_AT: f32 = 0.25;
/// 气泡吞下水滴时鼓起的峰值（同 swell，1 是拽到门限时那么鼓）与快慢：临界阻尼的一记冲量，约 1/SWALLOW_OMEGA 秒到峰值，正是水滴吸进去一半的时候
const SWALLOW: f32 = 0.4;
const SWALLOW_OMEGA: f32 = 10.0;
/// 流开到这一点时颈已经断开：之后一排按钮的底交给工具栏自己画（有自己的样子时，见 render/parts.rs 的 toolbar），颜色从这里开始过渡
pub(crate) const HAND_AT: f32 = 0.4;
/// 颜色、透明度从气泡的过渡到工具栏的：不跟流开的弹簧走（那样一百毫秒就换完、中段最陡，像闪了一下），
/// 颈断开的那一刻才起步，按三阶临界阻尼慢慢过去——起步时速度、加速度都是 0，比形状晚一点落定，像颜色在水里化开。
/// ω 取停稳时间同二阶 9.0 的（到九成五约 0.5s）
const TINT_OMEGA: f32 = 9.0 * SMOOTH_RATIO;
/// 点下按钮后过这么久才执行：别的按钮收起、底收到它身上、带着它滑到锚定那头（紧挨着消息，见 render/goo.rs 的 glide），字换成“……中”扫过一遍流光。
/// 滑过一整排要的时间比原地缩拢的 0.46s 长一点
pub(crate) const PRESS_HOLD: f32 = 0.56;
/// 做完以后字从“……中”换回原来的（同“测试中… → 测试”），等它升起落定再收起
pub(crate) const DONE_HOLD: f32 = 0.6;

/// 工具栏上的操作
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MsgAction {
    Copy,
    Select,
    Edit,
    Retry,
    /// 接着这条回复往下写（最后一条是回复时才显示）
    Continue,
    Branch,
    /// 隐藏 / 取消隐藏：不发给 AI
    Hide,
    Speak,
    Delete,
    /// 结束阅读：停下朗读、不留进度（朗读中或停在半路时才显示）。放在最后：不显示时滑动亮条不必跨过它
    End,
}

impl MsgAction {
    /// 按枚举的顺序：工具栏按 `a as usize` 取各自可不可用
    pub(crate) const ALL: [Self; 10] = [Self::Copy, Self::Select, Self::Edit, Self::Retry, Self::Continue, Self::Branch, Self::Hide, Self::Speak, Self::Delete, Self::End];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Edit => tr("编辑"),
            Self::Delete => tr("删除"),
            Self::Retry => tr("重试"),
            Self::Continue => tr("继续生成"),
            Self::Hide => tr("隐藏"),
            Self::Branch => tr("分支"),
            Self::Speak => tr("朗读"),
            Self::Copy => tr("复制"),
            Self::Select => tr("选取"),
            Self::End => tr("结束阅读"),
        }
    }
}

/// 一条消息工具栏此刻的形态
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RevealState {
    /// 工具栏区域的高度（px，0..=BAR_H）
    pub(crate) area: f32,
    /// 工具栏相对停靠位置的竖直偏移（px）：-BAR_H 时整个藏在消息底下，0 为到位，回弹时略大于 0
    pub(crate) offset: f32,
    /// 大气泡鼓起的程度：拽到门限时 1，分裂后弹回时略小于 0
    pub(crate) swell: f32,
    /// 小气泡横着展开的程度：0 是一颗圆的，1 是整排按钮
    pub(crate) spread: f32,
    /// 水滴与气泡融在一起的程度：1 连着（拽着、收回时），0 分开
    pub(crate) fuse: f32,
    /// 颜色离工具栏自己的样子有几成（0 是气泡的）：颈断开后才起步，见 TINT_OMEGA
    pub(crate) tint: f32,
    /// 点下的按钮与点下后过了几成 PRESS_HOLD（0..1）
    pub(crate) press: Option<(MsgAction, f32)>,
    /// 点下时定好的两样字：进行中（“……中”）与做完后换回的（点下前那个按钮上的字，朗读 / 停止不会跟着做完后的状态变）
    pub(crate) words: [&'static str; 2],
}

impl RevealState {
    /// 对齐到设备像素（scale 为窗口缩放比）。文字竖直方向本来就按整像素绘制，图标与按钮底色却是亚像素的：
    /// 慢速段两者各走各的，同一个按钮里图标在滑、文字在跳。整排对齐后一起整像素移动；
    /// 区域高度也对齐，后面被推开的消息（气泡与文字）同样整像素移动
    pub(crate) fn snapped(self, scale: f32) -> Self {
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let snap = |v: f32| (v * s).round() / s;
        Self { area: snap(self.area), offset: snap(self.offset), ..self }
    }
}

/// 没有露出：区域为 0，工具栏整个藏在消息底下
impl Default for RevealState {
    fn default() -> Self {
        Self { area: 0.0, offset: -BAR_H, swell: 0.0, spread: 0.0, fuse: 1.0, tint: 0.0, press: None, words: [""; 2] }
    }
}

/// 工具栏的滑动所处的阶段
#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// 贴着区域底边（跟手、收回）：与区域同一组弹簧参数，目标相差 BAR_H
    Track,
    /// 滑向停靠位置，带着速度越过它
    Glide,
    /// 越过停靠位置之后：欠阻尼弹簧外冲、折返、落定
    Settle,
}

/// 工具栏的竖直滑动（相对停靠位置的偏移，px），按时间求值
#[derive(Clone, Copy)]
struct Slide {
    s: Spring,
    phase: Phase,
    /// 滑出途中越过停靠位置的时刻（Glide 时）：之后换成 Settle 那一段，按越过那一刻的位置、速度接着走
    cross: f64,
}

impl Slide {
    fn hidden() -> Self {
        Self { s: Self::tracking(-BAR_H, HAND_OMEGA), phase: Phase::Track, cross: f64::INFINITY }
    }

    /// 贴着区域底边的弹簧，收尾接入落地曲线。
    fn tracking(at: f32, omega: f32) -> Spring {
        Spring::rest(at, omega, Damping::Critical, SLIDE_EPS).landing(SETTLE_LAND)
    }

    /// t 时刻的这一段：滑出越过了停靠位置就换成回弹那一段
    fn at(&self, t: f64) -> Self {
        if self.phase != Phase::Glide || t < self.cross {
            return *self;
        }
        let (x, v) = self.s.at(self.cross);
        let mut s = Spring::rest(0.0, SETTLE_OMEGA, Damping::Fixed(SETTLE_ZETA), SETTLE_SNAP);
        s.launch(x, v, 0.0, self.cross);
        Self { s, phase: Phase::Settle, cross: f64::INFINITY }
    }

    /// 贴着区域底边：区域目标为 h 时工具栏的目标是 h − BAR_H
    fn track(&mut self, target: f32, omega: f32, t: f64) {
        *self = self.at(t);
        if self.phase == Phase::Track {
            self.s.tune(omega, Damping::Critical, t);
            self.s.aim(target, t);
            return;
        }
        let (x, v) = self.s.at(t);
        let mut s = Self::tracking(target, omega);
        s.launch(x, v, 0.0, t);
        *self = Self { s, phase: Phase::Track, cross: f64::INFINITY };
    }

    /// 滑出并落位。已经在滑出途中就沿用此刻的阶段：松手、再次拽过门限都不会让落位重新来过。
    /// 先以临界阻尼朝停靠位置再往下 SLIDE_AIM 处滑，越过停靠位置的时刻这时就定下（临界阻尼朝 SLIDE_AIM 单调前进，只越过一次）
    fn open(&mut self, t: f64) {
        *self = self.at(t);
        if self.phase != Phase::Track {
            return;
        }
        let (x, v) = self.s.at(t);
        if x < 0.0 {
            let mut s = Spring::rest(SLIDE_AIM, SLIDE_OMEGA, Damping::Critical, SLIDE_EPS);
            s.launch(x, v, 0.0, t);
            let mut step = 1.0 / f64::from(SLIDE_OMEGA);
            while s.value(t + step) < 0.0 && step < 8.0 {
                step *= 2.0;
            }
            let (mut lo, mut hi) = (t, t + step);
            for _ in 0..40 {
                let mid = 0.5 * (lo + hi);
                if s.value(mid) < 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            *self = Self { s, phase: Phase::Glide, cross: hi };
        } else {
            let mut s = Spring::rest(0.0, SETTLE_OMEGA, Damping::Fixed(SETTLE_ZETA), SETTLE_SNAP);
            s.launch(x, v, 0.0, t);
            *self = Self { s, phase: Phase::Settle, cross: f64::INFINITY };
        }
    }

    fn settled(&self, t: f64) -> bool {
        let me = self.at(t);
        me.phase != Phase::Glide && me.s.settled(t)
    }

    fn value(&self, t: f64) -> f32 {
        self.at(t).s.value(t)
    }
}

/// 工具栏的展开 / 收回：区域高度（布局，推开后面的消息）与工具栏的滑动各走各的弹簧；
/// 大气泡鼓起、小气泡横着展开另有两条（只管样子，不占布局）
#[derive(Clone, Copy)]
struct Reveal {
    area: Spring,
    slide: Slide,
    swell: Spring,
    spread: Spring,
    fuse: Spring,
    tint: Spring,
    /// 展开要等到这个时刻才开始（颈断开之后）
    spread_at: Option<f64>,
    /// 收起时缩回水滴、颈连上之后，到这个时刻才往上收（见 RETRACT_AT）
    retract_at: Option<f64>,
    /// 点下的按钮与点下的时刻
    press: Option<(MsgAction, f64)>,
    words: [&'static str; 2],
}

impl Reveal {
    fn new() -> Self {
        Self {
            area: Spring::rest(0.0, HAND_OMEGA, Damping::Critical, 0.05).landing(SETTLE_LAND),
            slide: Slide::hidden(),
            swell: Spring::rest(0.0, HAND_OMEGA, Damping::Critical, 0.002),
            spread: Spring::rest(0.0, SPREAD_OMEGA, Damping::Fixed(SPREAD_ZETA), 0.002),
            fuse: Spring::rest(1.0, FUSE_OMEGA, Damping::Critical, 0.002),
            tint: Spring::rest(0.0, TINT_OMEGA, Damping::Smooth, 0.002),
            spread_at: None,
            retract_at: None,
            press: None,
            words: [""; 2],
        }
    }

    fn set_area(&mut self, target: f32, omega: f32, t: f64) {
        self.area.tune(omega, Damping::Critical, t);
        self.area.aim(target, t);
    }

    /// 跟手：区域按拽动程度拉出，工具栏贴着区域底边；大气泡按拽到门限的几成鼓起（u）
    fn follow(&mut self, h: f32, u: f32, t: f64) {
        self.set_area(h, HAND_OMEGA, t);
        self.slide.track(h - BAR_H, HAND_OMEGA, t);
        self.swell.tune(HAND_OMEGA, Damping::Critical, t);
        self.swell.aim(u.clamp(0.0, 1.0), t);
        self.fuse.tune(HAND_OMEGA, Damping::Critical, t);
        self.fuse.aim(1.0, t);
        // 打开着又被往回推：一排按钮先缩回一颗水滴，不带着整排收
        self.spread_at = None;
        self.retract_at = None;
        if self.spread.goal() != 0.0 {
            self.spread.tune(SPREAD_FOLD_OMEGA, Damping::Critical, t);
            self.spread.aim(0.0, t);
        }
        self.fade_tint(SPREAD_FOLD_OMEGA, t);
        self.press = None;
    }

    /// 弹开：沿用此刻的速度，不额外加初速，拽过门限的那一刻没有突兀的一顿。
    /// 颈断开：大气泡欠阻尼地弹回原样，小气泡等一下再横着展开
    fn open(&mut self, t: f64) {
        self.set_area(BAR_H, AREA_OMEGA, t);
        self.slide.open(t);
        self.press = None;
        self.retract_at = None;
        if self.swell.goal() != 0.0 || self.swell.value(t) > 0.01 {
            self.swell.tune(SWELL_OMEGA, Damping::Fixed(SWELL_ZETA), t);
            self.swell.aim(0.0, t);
        }
        if self.spread.goal() < 1.0 && self.spread_at.is_none() {
            self.spread_at = Some(t + SPREAD_DELAY);
        }
    }

    /// 收起：先缩回一颗水滴、重新连上（区域与水滴的位置这时不动），缩到 RETRACT_AT 才往上收。
    /// 本来就是一颗（没流开、拽着没过门限）就直接收
    fn close(&mut self, t: f64) {
        self.fuse.tune(SPREAD_CLOSE_OMEGA, Damping::Critical, t);
        self.fuse.aim(1.0, t);
        self.spread_at = None;
        self.fade_tint(SPREAD_CLOSE_OMEGA, t);
        if self.spread.value(t) <= RETRACT_AT {
            self.spread.tune(SPREAD_CLOSE_OMEGA, Damping::Critical, t);
            self.spread.aim(0.0, t);
            self.retract(t);
            return;
        }
        if self.spread.goal() != 0.0 || self.retract_at.is_none() && self.area.goal() > 0.0 {
            self.spread.tune(SPREAD_CLOSE_OMEGA, Damping::Critical, t);
            self.spread.aim(0.0, t);
            // 缩到 RETRACT_AT 的时刻：弹簧按时间求值，先找出来（同 tick 里找颈断开的时刻）
            let at = (1..=600).map(|i| t + f64::from(i) * 0.001).find(|&s| self.spread.value(s) <= RETRACT_AT).unwrap_or(t);
            self.retract_at = Some(at);
        }
    }

    /// 水滴往上被吸回气泡、区域合上；水滴露在外面的话，气泡吞下它时轻轻鼓一下
    fn retract(&mut self, t: f64) {
        self.retract_at = None;
        let gulp = self.area.goal() > 0.0 && self.slide.value(t) > -BAR_H * 0.5 && self.swell.value(t) < SWALLOW * 0.5;
        self.set_area(0.0, CLOSE_OMEGA, t);
        self.slide.track(-BAR_H, CLOSE_OMEGA, t);
        if gulp {
            self.swell.tune(SWALLOW_OMEGA, Damping::Critical, t);
            self.swell.aim(0.0, t);
            self.swell.kick(SWALLOW * SWALLOW_OMEGA * std::f32::consts::E, t);
        } else {
            self.swell.tune(CLOSE_OMEGA, Damping::Critical, t);
            self.swell.aim(0.0, t);
        }
    }

    /// 缩回一颗水滴时颜色退回气泡的：同缩回一样快（缩回到颈连上之前必须退完，见 render/goo.rs 的 tint_mix，那边按流开的程度兜着）
    fn fade_tint(&mut self, omega: f32, t: f64) {
        if self.tint.goal() != 0.0 {
            self.tint.tune(omega, Damping::Critical, t);
            self.tint.aim(0.0, t);
        }
    }

    /// 到了展开的时刻：水滴开始横着流开，同时与气泡松开；到了收起往上收的时刻就收
    fn tick(&mut self, t: f64) {
        if let Some(at) = self.retract_at.filter(|at| t >= *at) {
            self.retract(at);
        }
        if let Some(at) = self.spread_at.filter(|at| t >= *at) {
            self.spread_at = None;
            self.fuse.tune(FUSE_OMEGA, Damping::Critical, at);
            self.fuse.aim(0.0, at);
            self.spread.tune(SPREAD_OMEGA, Damping::Fixed(SPREAD_ZETA), at);
            self.spread.aim(1.0, at);
            // 颈断开的时刻（流开到 HAND_AT）：弹簧按时间求值，先找出来，颜色从那一刻起步，交接时一点不跳
            let hand = (1..=600).map(|i| at + f64::from(i) * 0.001).find(|&s| self.spread.value(s) >= HAND_AT).unwrap_or(at);
            self.tint.tune(TINT_OMEGA, Damping::Smooth, hand);
            self.tint.aim(1.0, hand);
        }
    }

    fn snap_shut(&mut self) {
        *self = Self::new();
    }

    fn settled(&self, t: f64) -> bool {
        self.area.settled(t) && self.slide.settled(t) && self.swell.settled(t) && self.spread.settled(t) && self.fuse.settled(t) && self.tint.settled(t) && self.spread_at.is_none() && self.retract_at.is_none() && self.press.is_none_or(|p| t - p.1 >= f64::from(PRESS_HOLD))
    }

    /// 露出了一点（或正要露出）
    fn visible(&self, t: f64) -> bool {
        self.area.value(t) > 0.05 || self.area.goal() > 0.0
    }

    fn state(&self, t: f64) -> RevealState {
        RevealState {
            area: self.area.value(t).clamp(0.0, BAR_H),
            offset: self.slide.value(t).max(-BAR_H),
            swell: self.swell.value(t).clamp(-0.5, 1.2),
            spread: self.spread.value(t).clamp(0.0, 1.15),
            fuse: self.fuse.value(t).clamp(0.0, 1.0),
            tint: self.tint.value(t).clamp(0.0, 1.0),
            press: self.press.map(|(a, at)| (a, ((t - at) as f32 / PRESS_HOLD).clamp(0.0, 1.0))),
            words: self.words,
        }
    }
}

pub(crate) struct MsgActions {
    /// 拽动中、或工具栏打开着的消息
    id: Option<u64>,
    press_y: f32,
    /// 按下时工具栏已经打开：拽动距离从门限算起，往下拽保持打开，往上推才收回
    press_base: f32,
    dragging: bool,
    moved: bool,
    snapped: bool,
    open: bool,
    reveal: Reveal,
    /// 被换下、正在收回的工具栏
    leaving: Vec<(u64, Reveal)>,
    /// 上一帧的动画时间：形态都按它取
    at: f64,
    /// 光标（手指）竖直的速度与此刻的拽动距离（含 press_base）：松手时据此判断是不是甩了一下
    track: VelocityTracker,
    reach: f32,
}

impl MsgActions {
    pub(crate) fn new() -> Self {
        Self {
            id: None,
            press_y: 0.0,
            press_base: 0.0,
            dragging: false,
            moved: false,
            snapped: false,
            open: false,
            reveal: Reveal::new(),
            leaving: Vec::new(),
            at: f64::NEG_INFINITY,
            track: VelocityTracker::new(),
            reach: 0.0,
        }
    }

    /// 换到另一条消息：原来那条的工具栏从此刻的形态平稳收回；换到的这条若正在收回，从它此刻的形态接着来
    fn retarget(&mut self, id: u64) {
        if self.id == Some(id) {
            return;
        }
        let resumed = self.leaving.iter().position(|l| l.0 == id).map(|k| self.leaving.remove(k).1);
        let t = self.now();
        if let Some(old) = self.id.filter(|_| self.reveal.visible(t)) {
            let mut r = self.reveal;
            r.close(t);
            self.leaving.push((old, r));
        }
        match resumed {
            Some(r) => self.reveal = r,
            None => self.reveal.snap_shut(),
        }
        self.open = false;
        self.id = Some(id);
    }

    /// 在一条消息上按下：可能开始拽动
    pub(crate) fn press(&mut self, id: u64, y: f32) {
        self.press_at(id, y, silky_flat::input_time());
    }

    fn press_at(&mut self, id: u64, y: f32, at: Instant) {
        self.retarget(id);
        self.press_y = y;
        self.press_base = if self.open { SNAP_AT } else { 0.0 };
        self.reach = self.press_base;
        self.snapped = self.open;
        self.dragging = true;
        self.moved = false;
        self.open = false;
        self.track.reset();
        self.track.add(at, y);
    }

    pub(crate) fn dragging(&self) -> bool {
        self.dragging
    }

    /// 拽动中：只响应向下。没过门限时沿先慢后快的曲线跟手，过了门限按顺序展开
    pub(crate) fn drag_to(&mut self, y: f32) {
        self.drag_to_at(y, silky_flat::input_time());
    }

    fn drag_to_at(&mut self, y: f32, at: Instant) {
        if !self.dragging {
            return;
        }
        self.track.add(at, y);
        let raw = y - self.press_y;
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
        let t = self.now();
        if self.snapped {
            self.reveal.open(t);
        } else {
            let u = r / SNAP_AT;
            self.reveal.follow(SNAP_VIS * u * u, u, t);
        }
    }

    /// 换目标的时刻：此刻，不早于上一帧（事件的时刻比上一帧还早时，从上一帧画出来的样子接着走）
    fn now(&self) -> f64 {
        crate::motion::spring::now().max(self.at)
    }

    /// 松手：已经弹开（或照此刻的速度会过门限）就停住，否则收回。没拽动过的点按：工具栏开着就收起
    pub(crate) fn release(&mut self) {
        self.release_at(silky_flat::input_time());
    }

    fn release_at(&mut self, at: Instant) {
        if !std::mem::take(&mut self.dragging) {
            return;
        }
        let snapped = std::mem::take(&mut self.snapped);
        let r = projected(self.reach, self.track.velocity_at(at));
        self.open = self.moved && if snapped { r >= SNAP_AT * UNSNAP_AT } else { r >= SNAP_AT };
        self.snapped = false;
        let t = self.now();
        if self.open {
            self.reveal.open(t);
        } else {
            self.reveal.close(t);
        }
    }

    /// 直接打开 / 收起某条消息的工具栏（右键）
    pub(crate) fn toggle(&mut self, id: u64) {
        if self.id == Some(id) && self.open {
            self.close();
            return;
        }
        self.retarget(id);
        self.dragging = false;
        self.open = true;
        let t = self.now();
        self.reveal.open(t);
    }

    pub(crate) fn close(&mut self) {
        self.dragging = false;
        self.snapped = false;
        self.open = false;
        let t = self.now();
        self.reveal.close(t);
    }

    /// 工具栏开着（或正被拽着）
    pub(crate) fn active(&self) -> bool {
        self.open || self.dragging
    }

    /// 工具栏停留打开着
    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// 某条消息工具栏此刻的形态；没有露出时 area 为 0
    pub(crate) fn reveal_of(&self, id: u64) -> RevealState {
        if self.id == Some(id) {
            self.reveal.state(self.at)
        } else {
            self.leaving.iter().find(|l| l.0 == id).map_or_else(RevealState::default, |l| l.1.state(self.at))
        }
    }

    /// 工具栏的按钮是否可点：打开后即可点（不必等下滑落定），拉出途中、收回途中、点下一个之后不响应
    pub(crate) fn live(&self, id: u64) -> bool {
        self.open && self.id == Some(id) && self.reveal.press.is_none()
    }

    /// 点下工具栏上的一个按钮：别的收起、字换成 words[0]（“……中”），过 PRESS_HOLD 再执行、换回 words[1]（见 ChatView::press_action）。点不了时返回 false
    pub(crate) fn press_button(&mut self, id: u64, a: MsgAction, words: [&'static str; 2]) -> bool {
        if !self.live(id) {
            return false;
        }
        let t = self.now();
        self.reveal.press = Some((a, t));
        self.reveal.words = words;
        true
    }

    /// 这条消息的工具栏还停在点下 a 之后（没被拽走、没换到别的消息）
    pub(crate) fn pressing(&self, id: u64, a: MsgAction) -> bool {
        self.open && self.id == Some(id) && self.reveal.press.is_some_and(|p| p.0 == a)
    }

    /// 此刻露出了工具栏（或正被拽着、正在收回）的消息
    /// 从此刻起还要多久收完（秒；区域合到不到 1px）：点下后要拿走消息的操作（删除、重试、分支）等它收完再做，收起的动画不被打断
    pub(crate) fn closing_for(&self) -> f32 {
        let t0 = self.now();
        let mut r = self.reveal;
        (1..=150).map(|i| f64::from(i) * 0.01).find(|&dt| {
            r.tick(t0 + dt);
            r.retract_at.is_none() && r.area.goal() == 0.0 && r.area.value(t0 + dt) < 1.0
        }).unwrap_or(1.5) as f32
    }

    pub(crate) fn engaged(&self) -> impl Iterator<Item = u64> + '_ {
        let cur = self.id.filter(|_| self.dragging || self.open || self.reveal.visible(self.at));
        cur.into_iter().chain(self.leaving.iter().map(|l| l.0))
    }

    pub(crate) fn animating(&self) -> bool {
        !self.reveal.settled(self.at) || !self.leaving.is_empty()
    }

    /// 推进到 now，返回是否还需要下一帧
    pub(crate) fn step(&mut self, now: Instant) -> bool {
        // 跟手时的目标是手指在这一帧时刻的位置，从上一帧起换（手指是上一帧之后挪过去的）；过没过门限仍按事件判断
        let prev = self.at;
        self.at = self.at.max(silky_flat::ease::secs(now));
        let t = self.at;
        let from = crate::motion::spring::since(prev, t);
        if self.dragging && self.moved && !self.snapped {
            if let Some(y) = self.track.resample(now) {
                let r = (self.press_base + y - self.press_y).max(0.0);
                if r < SNAP_AT {
                    let u = r / SNAP_AT;
                    self.reveal.follow(SNAP_VIS * u * u, u, from);
                }
            }
        }
        self.reveal.tick(t);
        for l in &mut self.leaving {
            l.1.tick(t);
        }
        self.leaving.retain(|l| !l.1.settled(t));
        self.animating()
    }
}

#[cfg(test)]
mod tests {
    use super::{MsgAction, MsgActions, RevealState, BAR_H, HAND_AT, PILL_H, PILL_TOP, PRESS_HOLD, SLIDE_ROOM, SNAP_AT};
    use std::time::{Duration, Instant};

    const FRAME: f32 = 1.0 / 120.0;

    /// 逐帧推进，返回每一帧的形态
    fn run(a: &mut MsgActions, t: &mut Instant, frames: usize) -> Vec<RevealState> {
        (0..frames)
            .map(|_| {
                *t += Duration::from_micros(8333);
                a.step(*t);
                a.reveal_of(1)
            })
            .collect()
    }

    #[test]
    fn short_drag_follows_with_resistance_and_retracts() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.press(1, 100.0);
        a.drag_to(100.0 + SNAP_AT * 0.5);
        run(&mut a, &mut t, 120);
        let half = a.reveal_of(1);
        assert!(half.area > 1.0 && half.area < SNAP_AT * 0.5 * 0.4, "起步明显慢于手指：{half:?}");
        assert!((half.offset - (half.area - BAR_H)).abs() < 0.1, "没过门限：工具栏贴着区域底边跟手 {half:?}");
        a.release();
        run(&mut a, &mut t, 240);
        assert_eq!(a.reveal_of(1).area, 0.0, "没过门限：收回");
        assert!(!a.active() && !a.animating());
    }

    /// 区域以临界阻尼撑开、从不越过 BAR_H、只增不减（后面的消息不回弹）；
    /// 工具栏从消息底下滑出，越过停靠位置几 px 后一口气退回落定，反向越界不到半个像素（对齐像素后看不出来）
    #[test]
    fn opening_slides_out_with_a_soft_bounce() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        let frames = run(&mut a, &mut t, 240);
        for w in frames.windows(2) {
            assert!(w[1].area >= w[0].area - 1e-4 && w[1].area <= BAR_H, "区域只增不减、不越过 BAR_H");
        }
        // 工具栏几乎总是滑进已经让出的空间：越过区域底边的部分有裁剪框的余量兜着
        for s in &frames {
            assert!(PILL_TOP + s.offset + PILL_H <= s.area + SLIDE_ROOM, "工具栏被裁剪框切掉：{s:?}");
        }

        let cross = frames.iter().position(|s| s.offset >= 0.0).unwrap();
        let (peak_i, peak) = frames.iter().enumerate().fold((0, f32::MIN), |m, (i, s)| if s.offset > m.1 { (i, s.offset) } else { m });
        let cross_t = cross as f32 * FRAME;
        assert!(cross_t > 0.15 && cross_t < 0.3, "滑到停靠位置用时 {cross_t}s");
        assert!(peak > 3.0 && peak < 7.0, "看得见、但柔和的越界：{peak}px");
        let rise = (peak_i - cross) as f32 * FRAME;
        assert!(rise > 0.05 && rise < 0.15, "越界段冲到峰值用时 {rise}s");
        // 峰值之后单调退回到最低点；反向越界不到半个像素
        let low_i = peak_i + frames[peak_i..].iter().enumerate().fold((0, f32::MAX), |m, (i, s)| if s.offset < m.1 { (i, s.offset) } else { m }).0;
        for w in frames[peak_i..=low_i].windows(2) {
            assert!(w[1].offset <= w[0].offset + 1e-4, "{:?} → {:?}", w[0], w[1]);
        }
        assert!(frames[low_i].offset > -0.5, "反向越界 {:?}", frames[low_i]);
        let back = peak_i + frames[peak_i..].iter().position(|s| s.offset < 0.5).unwrap();
        let back_t = (back - peak_i) as f32 * FRAME;
        assert!(back_t > 0.12 && back_t < 0.3, "从峰值退回停靠位置用时 {back_t}s");
        assert!(!a.animating(), "落定后不再请求动画帧");
        let last = frames.last().unwrap();
        assert!(last.offset == 0.0 && (last.area - BAR_H).abs() < 0.1);
        assert!(a.live(1));

        // 平滑：露出来之后逐帧位移的变化量有界，切换阶段（越过停靠位置）的那一帧也没有突跳。
        // 起步那一下弹簧的加速度最大，但那时工具栏还整个藏在消息底下
        let shown = frames.iter().position(|s| s.offset > -(PILL_TOP + PILL_H)).unwrap();
        for w in frames[shown..].windows(3) {
            let (d1, d2) = (w[1].offset - w[0].offset, w[2].offset - w[1].offset);
            assert!((d2 - d1).abs() < 0.35, "滑动的速度突变：{d1} → {d2}");
        }
    }

    /// 落位不卡顿：工具栏在峰值与退回途中不能长时间停在同一个像素上（旧版在峰值停 150ms，再每隔 50→66→84ms 跳 1px）。
    /// 区域（后面的消息跟着它走，零头按 1/4 像素补上）逐帧都在走、一路减速到快停下才落定，不在最后匀速冲到底再急停
    #[test]
    fn settling_moves_every_few_frames_without_late_pixel_steps() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        let raw: Vec<RevealState> = (0..90)
            .map(|_| {
                t += Duration::from_micros(16_667);
                a.step(t);
                a.reveal_of(1)
            })
            .collect();
        let frames: Vec<RevealState> = raw.iter().map(|s| s.snapped(1.0)).collect();
        let changes = |f: &dyn Fn(&RevealState) -> f32| -> Vec<usize> {
            frames.windows(2).enumerate().filter(|(_, w)| f(&w[1]) != f(&w[0])).map(|(i, _)| i + 1).collect()
        };
        let pill = changes(&|s| s.offset);
        let pill_end = *pill.last().unwrap();
        for w in pill.windows(2) {
            assert!(w[1] - w[0] <= 3, "工具栏在同一个像素上停了 {} 帧（第 {} 帧起）", w[1] - w[0], w[0]);
        }
        assert!(pill_end as f32 / 60.0 < 0.55, "工具栏 {:.2}s 才落定", pill_end as f32 / 60.0);
        assert_area_glides(std::iter::once(0.0).chain(raw.iter().map(|s| s.area)), "撑开");
        assert!(!a.animating());
    }

    /// 收回同样不在最后几个像素上爬行：后面的消息被拉回原位时（一排按钮缩回水滴之后）一路逐帧在走
    #[test]
    fn closing_does_not_crawl() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        run(&mut a, &mut t, 240);
        a.close();
        let areas: Vec<f32> = (0..90)
            .map(|_| {
                t += Duration::from_micros(16_667);
                a.step(t);
                a.reveal_of(1).area
            })
            .collect();
        let from = areas.iter().position(|&x| x < BAR_H).unwrap();
        assert!(from as f32 / 60.0 < 0.2, "缩回水滴后很快开始收：{:.2}s", from as f32 / 60.0);
        assert_area_glides(std::iter::once(BAR_H).chain(areas[from..].iter().copied()), "收回");
        assert!(!a.animating());
    }

    /// 收起按入场倒过来的次序：先缩回一颗水滴（这时区域与水滴的位置不动）、颈重新连上，再往上被吸回气泡，气泡吞下它时轻轻鼓一下再落回原样
    #[test]
    fn closing_folds_into_a_drop_then_is_swallowed() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        run(&mut a, &mut t, 240);
        a.close();
        let frames = run(&mut a, &mut t, 180);
        let moved = frames.iter().position(|s| s.area < BAR_H - 0.01).unwrap();
        assert!(moved > 4, "先缩回、不马上收：第 {moved} 帧就动了");
        assert!(frames[..moved].iter().all(|s| s.offset == 0.0), "缩回时水滴停在原位");
        let at = frames[moved];
        assert!(at.spread < 0.3 && at.fuse > 0.6, "连上了才往上收：{at:?}");
        let peak = frames.iter().map(|s| s.swell).fold(f32::MIN, f32::max);
        assert!(peak > 0.3 && peak < 0.5, "吞下时鼓一下：{peak}");
        let top = frames.iter().position(|s| s.swell == peak).unwrap();
        assert!(top > moved && frames[top].offset < -BAR_H * 0.25, "水滴吸进去一截时最鼓：{:?}", frames[top]);
        assert!(frames.iter().all(|s| s.swell > -0.01), "不瘪");
        let last = frames.last().unwrap();
        assert!(last.area == 0.0 && last.swell.abs() < 0.01 && last.spread < 0.01, "{last:?}");
        // 逐帧连续：各量每帧的变化有界，换段（缩到 RETRACT_AT、开始往上收）的那一帧也不跳
        for w in frames.windows(2) {
            assert!((w[1].spread - w[0].spread).abs() < 0.12 && (w[1].offset - w[0].offset).abs() < 2.5 && (w[1].swell - w[0].swell).abs() < 0.12, "{:?} → {:?}", w[0], w[1]);
        }
    }

    /// 60Hz 逐帧的区域高度：一路单调地走到头，中途不停；0.5s 内到位（最后不到 0.1s 是不到半个像素的减速）；最后几帧减速到每帧不到 0.6px，不是匀速冲到底再急停
    fn assert_area_glides(areas: impl Iterator<Item = f32>, what: &str) {
        let v: Vec<f32> = areas.collect();
        let end = v.iter().rposition(|&x| x != *v.last().unwrap()).map_or(0, |k| k + 1);
        let dir = (v[end] - v[0]).signum();
        for k in 1..=end {
            let step = (v[k] - v[k - 1]) * dir;
            assert!(step > 0.0, "{what}：第 {k} 帧停住了（{:?}）", &v[..=end]);
        }
        assert!(end as f32 / 60.0 < 0.5, "{what}：{:.2}s 才到位", end as f32 / 60.0);
        let last = (v[end] - v[end - 1]).abs().max((v[end - 1] - v[end - 2]).abs());
        assert!(last < 0.6, "{what}：末两帧每帧还走 {last}px，到位时急停（{:?}）", &v[end.saturating_sub(6)..=end]);
    }

    #[test]
    fn dragging_past_threshold_opens_without_velocity_kick() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.press(1, 0.0);
        for k in 1..=20 {
            a.drag_to(SNAP_AT * 0.95 * k as f32 / 20.0);
            run(&mut a, &mut t, 2);
        }
        let before = a.reveal_of(1);
        a.drag_to(SNAP_AT + 2.0);
        let frames = run(&mut a, &mut t, 240);
        assert!(frames[0].area - before.area < 1.5 && frames[0].offset - before.offset < 1.5, "拽过门限的那一刻没有猛地一冲");
        // 拽着不放时继续往下拽：落位不会被重新开始
        a.drag_to(SNAP_AT + 30.0);
        a.release();
        run(&mut a, &mut t, 60);
        let s = a.reveal_of(1);
        assert!(a.live(1) && (s.area - BAR_H).abs() < 0.1 && s.offset == 0.0, "松手后停住：{s:?}");
    }

    /// 反复拉：打开着的一排按钮被往回推时先缩回一颗水滴、重新连上气泡；再拽过门限，又从挂着的水滴流开，不跳过水滴
    #[test]
    fn pushing_an_open_bar_back_folds_it_into_a_drop_again() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        let opening = run(&mut a, &mut t, 240);
        let open = a.reveal_of(1);
        assert!(open.spread > 0.99 && open.fuse < 0.01, "流开、与气泡分开：{open:?}");
        // 流开之前水滴连着气泡挂着
        let spread_from = opening.iter().position(|s| s.spread > 0.01).unwrap();
        assert!(opening[..spread_from].iter().all(|s| s.fuse > 0.99), "流开之前一直连着");
        assert!(opening[spread_from].offset > -2.0, "落到停靠位置附近才流开");

        a.press(1, 200.0);
        a.drag_to(200.0 - SNAP_AT * 0.6);
        run(&mut a, &mut t, 30);
        let held = a.reveal_of(1);
        assert!(held.spread < 0.05 && held.fuse > 0.9, "往回推：缩回一颗水滴、连上气泡 {held:?}");
        a.drag_to(200.0 + SNAP_AT * 0.2);
        let again = run(&mut a, &mut t, 240);
        let first = again.iter().position(|s| s.spread > 0.01).unwrap();
        assert!(again[..first].iter().all(|s| s.fuse > 0.99) && again.last().unwrap().spread > 0.99, "再拽开：又从水滴流开");
    }

    #[test]
    fn pushing_up_on_an_open_bar_closes_it_and_other_message_retracts_smoothly() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        run(&mut a, &mut t, 240);
        a.press(1, 200.0);
        a.drag_to(220.0);
        a.release();
        let frames = run(&mut a, &mut t, 60);
        assert!(a.live(1), "开着时往下拽：保持打开");
        assert!(frames.iter().all(|s| s.offset.abs() < 0.05), "保持打开时不重播落位");
        a.press(1, 200.0);
        a.drag_to(200.0 - SNAP_AT * 0.6);
        a.release();
        run(&mut a, &mut t, 240);
        assert_eq!(a.reveal_of(1).area, 0.0, "往上推过一半：收回");

        a.toggle(1);
        run(&mut a, &mut t, 240);
        // 换到另一条消息：原来那条从此刻的形态平稳收回，工具栏贴着区域底边一起缩回消息底下
        a.press(2, 0.0);
        assert!((a.reveal_of(1).area - BAR_H).abs() < 0.1);
        let mut prev = a.reveal_of(1);
        let mut moving = 0;
        for _ in 0..120 {
            run(&mut a, &mut t, 1);
            let v = a.reveal_of(1);
            assert!(v.area <= prev.area + 1e-3 && v.offset <= prev.offset + 1e-3, "{prev:?} → {v:?}");
            assert!((v.offset - (v.area - BAR_H)).abs() < 0.5, "收回时工具栏贴着区域底边：{v:?}");
            moving += usize::from(v.area < prev.area - 0.01);
            prev = v;
        }
        assert!(moving > 8 && a.reveal_of(1).area == 0.0, "{moving}");
        // 点按（没拽动）不打开
        a.release();
        assert!(!a.live(2));
    }

    /// 收回途中又打开：从此刻的位置与速度掉头滑出，没有跳变
    #[test]
    fn reopening_mid_close_turns_around_smoothly() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        run(&mut a, &mut t, 240);
        a.close();
        run(&mut a, &mut t, 24);
        let before = a.reveal_of(1);
        assert!(before.offset < -1.0);
        a.toggle(1);
        let frames = run(&mut a, &mut t, 240);
        assert!((frames[0].offset - before.offset).abs() < 2.0);
        let last = frames.last().unwrap();
        assert!(a.live(1) && last.offset == 0.0 && (last.area - BAR_H).abs() < 0.1);
    }

    /// 没拽到门限、但往下甩了一下松手：照样弹开；同样的距离慢慢拽过去松手：收回
    #[test]
    fn a_flick_down_opens_short_of_the_threshold() {
        for (secs, open) in [(0.05_f32, true), (0.6, false)] {
            let t0 = Instant::now();
            let mut a = MsgActions::new();
            a.press_at(1, 100.0, t0);
            let n = (secs * 1000.0) as u32;
            let mut t = t0;
            for k in 1..=n {
                t = t0 + Duration::from_millis(u64::from(k));
                a.drag_to_at(100.0 + SNAP_AT * 0.6 * k as f32 / n as f32, t);
            }
            a.release_at(t);
            assert_eq!(a.is_open(), open, "用 {secs}s 拽过去松手");
            let last = *run(&mut a, &mut t, 120).last().unwrap();
            assert_eq!(last.area > 0.0, open, "{last:?}");
        }
    }

    /// 气泡分裂：拽着时大气泡跟着鼓起来、小气泡还是一颗；过了门限大气泡弹回（略瘪一下再落定），小气泡横着展开成整排；收回时先缩回一颗
    #[test]
    fn the_bubble_swells_then_splits_and_the_pill_spreads() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.press(1, 100.0);
        a.drag_to(100.0 + SNAP_AT * 0.8);
        let pulled = *run(&mut a, &mut t, 60).last().unwrap();
        assert!(pulled.swell > 0.6 && pulled.spread == 0.0, "拽着：鼓起、还没展开 {pulled:?}");
        a.drag_to(100.0 + SNAP_AT * 1.2);
        let frames = run(&mut a, &mut t, 180);
        assert!(frames.iter().any(|s| s.swell < -0.01), "颈断开后大气泡弹回时略瘪一下");
        assert!(frames[..4].iter().all(|s| s.spread < 0.05), "颈断开后等一下才展开");
        let open = *frames.last().unwrap();
        assert!(open.swell.abs() < 0.01 && (open.spread - 1.0).abs() < 0.01, "落定：原样、整排 {open:?}");
        a.release();
        a.close();
        let closing = run(&mut a, &mut t, 240);
        let k = closing.iter().position(|s| s.spread < 0.05).expect("缩回一颗");
        assert!(closing[k].offset > -BAR_H * 0.7, "先缩回一颗，再缩回大气泡底下 {:?}", closing[k]);
        assert_eq!(closing.last().unwrap().area, 0.0);
    }

    /// 颜色在颈断开的那一刻才起步（之前一直是气泡的），轻轻起步、比形状慢地换过去，每帧变得不多；收起时退回去
    #[test]
    fn the_colour_starts_at_the_split_and_eases_over() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        let frames = run(&mut a, &mut t, 180);
        let hand = frames.iter().position(|s| s.spread >= HAND_AT).unwrap();
        assert!(frames[..=hand].iter().all(|s| s.tint < 0.01), "断开之前还是气泡的颜色");
        let at = |k: f32| frames.iter().position(|s| s.tint >= k).unwrap();
        let (lo, hi) = (at(0.1), at(0.9));
        assert!(at(0.02) > hand, "断开的那一刻轻轻起步");
        assert!((hi - lo) as f32 * FRAME > 0.25, "一成到九成用了 {}s", (hi - lo) as f32 * FRAME);
        assert!(frames.windows(2).all(|w| w[1].tint >= w[0].tint && w[1].tint - w[0].tint < 0.04), "单调、每帧不跳");
        assert!(frames.last().unwrap().tint > 0.99);
        a.close();
        assert!(run(&mut a, &mut t, 240).last().unwrap().tint < 0.01);
    }

    /// 点下按钮：别的按钮不再可点，过 PRESS_HOLD 进度走满；再打开时重新可点
    #[test]
    fn pressing_a_button_holds_then_reopens_clean() {
        let mut a = MsgActions::new();
        let mut t = silky_flat::now();
        a.toggle(1);
        run(&mut a, &mut t, 120);
        assert!(a.press_button(1, MsgAction::Copy, ["复制中…", "复制"]));
        assert!(a.pressing(1, MsgAction::Copy));
        assert!(!a.live(1) && !a.press_button(1, MsgAction::Delete, ["删除中…", "删除"]), "点下一个之后别的点不了");
        let frames = run(&mut a, &mut t, (PRESS_HOLD * 120.0) as usize + 2);
        assert_eq!(frames.last().unwrap().press, Some((MsgAction::Copy, 1.0)));
        assert_eq!(frames.last().unwrap().words, ["复制中…", "复制"]);
        a.close();
        assert!(!a.pressing(1, MsgAction::Copy), "收起了就不再算停在点下之后");
        run(&mut a, &mut t, 240);
        a.toggle(1);
        assert!(a.live(1) && a.reveal_of(1).press.is_none(), "再打开时是新的");
    }
}
