//! 入场、折叠与收起的动画参数与值：Collapse、Entry（位移与淡入）、BoxAnim（气泡的形状）。

use crate::consts::*;
use crate::motion::spring::{smooth_or_critical, Damping, Spring};
use crate::util::snap_px;

use super::*;

pub(super) const STALL_SEC: f32 = 0.4;
/// 一条回复最多留多少个视觉小说标记（留最新的）：模型陷进重复时能写出上百万个，视觉小说页面每帧都要把它们过一遍。
/// 画面只看每个人物最新的一个，实际的回复远到不了
pub(super) const MAX_STAGE_TAGS: usize = 512;
/// 收起动画：临界阻尼，约 0.4s 收完
pub(super) const COLLAPSE_OMEGA: f32 = 15.0;
/// 删除时整条先往自己那一侧滑出去（提问往右、回复往左），滑了 LEAVE_HOLD 秒后面的消息才开始补上来：
/// 滑出与补位接着走、不各等各的，整段约 0.6s
pub(crate) const LEAVE_SEC: f32 = 0.34;
pub(super) const LEAVE_HOLD: f32 = 0.22;
/// 滑出去时字越来越糊，滑完时的 σ（px）
pub(crate) const LEAVE_BLUR: f32 = 4.0;
/// 入场：从下方 ENTRY_RISE、侧边 ENTRY_SIDE 处带着一点弹性落位（欠阻尼），同时淡入。
/// 二阶：只从静止走一次、中途不换目标，三阶的好处用不上，只剩起步晚
pub(super) const ENTRY_RISE: f32 = 32.0;
pub(super) const ENTRY_SIDE: f32 = 24.0;
pub(super) const ENTRY_OMEGA: f32 = 14.0;
pub(super) const ENTRY_FADE_OMEGA: f32 = 16.0;
/// 回复对话框的内边距（左右, 上下）
pub(crate) const BOX_PAD: (f32, f32) = (16.0, 12.0);
/// 回复对话框追赶排版尺寸的弹簧：临界阻尼，约 0.2s 到位
pub(super) const REPLY_BOX_OMEGA: f32 = 26.0;

/// 删除、或被重试 / 编辑替换掉的消息先收起再移除：高度与不透明度一起收到 0。
/// 消息之间的固定间隔（GAP_PX）也一并收掉：剩余量 k 从 1 到 0，占用的总高度 = k·(from_h + GAP_PX)，
/// 高度先收到 0，再把它上方的间隔也收掉（绘制时缩小上边距，见 render.rs），移除的那一刻后面的消息不会再跳一下
#[derive(Clone, Copy)]
pub(crate) struct Collapse {
    /// 开始收起时的高度（含下方的工具栏）
    pub(crate) from_h: f32,
    /// 剩余量，按时间求值
    pub(crate) k: Spring,
    /// 删除时先滑出去：开始的时刻、往哪边（1 往右、-1 往左）。重试、编辑换掉的后文不滑，直接收
    pub(crate) leave: Option<(f64, f32)>,
}

impl Collapse {
    /// now 时滑出去的那一侧与进度（0..=1，线性）；不滑的为 None
    pub(crate) fn leaving(&self, now: f64) -> Option<(f32, f32)> {
        self.leave.map(|(at, side)| (side, (((now - at) as f32) / LEAVE_SEC).clamp(0.0, 1.0)))
    }

    /// now 时的 (元素高度, 间隔的缩减量)：缩减量在 -GAP_PX..=0 之间，高度收到 0 之后才开始缩。对齐到设备像素（排版用），
    /// 舍掉的零头见 rem
    pub(crate) fn extent(&self, scale: f32, now: f64) -> (f32, f32) {
        let e = snap_px(self.raw(now), scale);
        (e.max(0.0), e.min(0.0))
    }

    /// extent 对齐到设备像素时舍掉的零头：后面的消息按它补上（见 Seat::fine），连续地补位。
    /// 只按整像素排的话弹簧的尾巴上每帧挪不到一像素，后面的消息隔几帧才跳一格
    pub(crate) fn rem(&self, scale: f32, now: f64) -> f32 {
        let raw = self.raw(now);
        raw - snap_px(raw, scale)
    }

    fn raw(&self, now: f64) -> f32 {
        self.k.value(now).clamp(0.0, 1.0) * (self.from_h + GAP_PX) - GAP_PX
    }

    pub(crate) fn done(&self, now: f64) -> bool {
        self.k.settled(now)
    }
}

/// 消息入场的位移与淡入：按时间求值，绘制时整条消息交给引擎每帧摆（见 Ui::swing），入场途中消息列表不用重写
#[derive(Clone, Copy)]
pub(crate) struct Entry {
    pub(crate) x: Spring,
    pub(crate) y: Spring,
    /// 不透明度
    pub(crate) k: Spring,
}

impl Entry {
    /// 已经落位的
    pub(crate) const DONE: Self = Self {
        x: Spring::rest(0.0, ENTRY_OMEGA, Damping::Fixed(0.92), 0.02),
        y: Spring::rest(0.0, ENTRY_OMEGA, Damping::Fixed(0.88), 0.02),
        k: Spring::rest(1.0, ENTRY_FADE_OMEGA, Damping::Critical, 0.001),
    };

    /// now 时从下方、side 那一侧开始入场
    pub(super) fn start(side: f32, now: f64) -> Self {
        let mut e = Self {
            x: Spring::rest(side, ENTRY_OMEGA, Damping::Fixed(0.92), 0.02),
            y: Spring::rest(ENTRY_RISE, ENTRY_OMEGA, Damping::Fixed(0.88), 0.02),
            k: Spring::rest(0.0, ENTRY_FADE_OMEGA, Damping::Critical, 0.001),
        };
        e.x.aim(0.0, now);
        e.y.aim(0.0, now);
        e.k.aim(1.0, now);
        e
    }

    /// 都落定的时刻
    pub(crate) fn settle(&self) -> f64 {
        self.x.settle().max(self.y.settle()).max(self.k.settle())
    }

    pub(crate) fn settled(&self, now: f64) -> bool {
        now >= self.settle()
    }

    /// now 时的位移与不透明度
    pub(crate) fn pose(&self, now: f64) -> silky_flat::Pose {
        silky_flat::Pose::new(self.x.value(now), self.y.value(now), self.k.value(now).clamp(0.0, 1.0))
    }

    /// 从 now 起交给引擎每帧求值的一层（见 Ui::swing）；落定了为 None
    pub(crate) fn motion(&self, now: f64) -> Option<silky_flat::Motion> {
        let e = *self;
        (!self.settled(now)).then(|| silky_flat::Motion::new(self.settle() - now, move |t| e.pose(now + t)))
    }
}

/// 回复对话框的尺寸动画。文字的排版不受它影响（折行仍按消息的宽度上限，文字一到就排好），
/// 框的宽高用临界阻尼的弹簧追着排版量出的尺寸走：流式输出时第一行变长、折到下一行，框都是平滑拉伸，不一格一格地跳。
/// 收完、框也到位后丢掉，之后框直接跟着排版走（改变窗口大小时没有延迟）
/// 一条不显示的上下文：AI 没说出声的回复（只有工具标记）、程序发给它的通知、回复的原生记录
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hidden {
    pub(crate) role: Role,
    pub(crate) text: std::sync::Arc<str>,
    /// 这条通知是哪次原生调用的结果（调用的 id，见 ai/native.rs）
    pub(crate) call: Option<String>,
    /// 回复的原生记录（见 ai/native.rs 的 wrap_record）：正文为空，跟在那条回复后面
    pub(crate) native: Option<std::sync::Arc<serde_json::Value>>,
    /// 群聊里这条上下文属于哪个成员（角色卡 id）：只发给 TA（见 view/chat/group.rs）。0 为单人对话
    pub(crate) by: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct BoxAnim {
    pub(crate) w: Spring,
    pub(crate) h: Spring,
    /// 框底下为正在升起的字多留的一截（px）：只画、不占位。放完后这一截收回去时后面的消息与滚动都不动，
    /// 只有框的下沿按亚像素收回。占位的话收回要按整像素重排，贴底时整列跟着一像素一像素地往下颠
    pub(crate) ink: Spring,
    /// 字走到的高度：只增不减
    pub(super) reach: f32,
    /// 还没量过：第一次量到时直接就位，不从 0 长出来
    pub(super) fresh: bool,
}

impl BoxAnim {
    pub(super) fn new(w: f32, h: f32, fresh: bool) -> Self {
        // 宽、高三阶：一行行长高时框的边加速度连续，不随每一行一顿一顿的（停稳的时间与 REPLY_BOX_OMEGA 的二阶相同，见 silky_flat::spring::smooth_or_critical）。
        // 下面多画的那截（ink）照旧二阶：它要跟住正在升起的字，起步不能慢
        let (damping, edge) = smooth_or_critical(REPLY_BOX_OMEGA);
        let side = |v: f32| Spring::rest(v, edge, damping, 0.25);
        Self { w: side(w), h: side(h), ink: Spring::rest(0.0, REPLY_BOX_OMEGA, Damping::Critical, 0.02), reach: h, fresh }
    }

    /// 上面的思考过程收起，让出了 d 高：框“只增不减”记下的高度也退回这么多，框底下不空着一截。
    /// 退多了也不要紧：已开始入场的字的范围照样撑着框（见 step）
    pub(super) fn give_back(&mut self, d: f32) {
        self.reach = (self.reach - d).max(0.0);
    }

    pub(super) fn settled(&self, natural: (f32, f32), now: f64) -> bool {
        // 还没有内容可量（等待首字、设置里关掉了对话框）：没有什么要动的
        natural.1 <= 0.0
            || (!self.fresh
                && [self.w, self.h, self.ink].iter().all(|s| s.settled(now))
                && self.w.goal() == natural.0
                && self.h.goal() == natural.1
                && self.ink.goal() == 0.0)
    }

    /// natural 为排版尺寸，shown 为已开始入场的字占的尺寸（None 为都开始了）：框跟着字走，只增不减，不超过排版尺寸。
    /// ink 为正在升起的字此刻要的高度：字从落点下方升上来，这期间框往下多画一截（BoxAnim::ink），字落定后收回去。
    /// 目标每帧都在变：每帧换一次目标（没变的不切段），从上一帧的时刻 from 起算：这一帧量出来的尺寸是上一帧之后变的
    pub(super) fn step(&mut self, natural: (f32, f32), shown: Option<(f32, f32)>, ink: Option<f32>, from: f64) {
        if natural.1 <= 0.0 {
            return;
        }
        if std::mem::take(&mut self.fresh) {
            self.w.snap(natural.0);
            self.h.snap(natural.1);
            self.reach = natural.1;
            return;
        }
        let (w, h) = shown.map_or(natural, |(w, h)| (w.max(self.w.goal()).min(natural.0), h.max(self.reach).min(natural.1)));
        self.reach = h;
        self.w.aim(w, from);
        self.h.aim(h, from);
        self.ink.aim(ink.map_or(0.0, |i| (i - h).max(0.0)), from);
    }
}
