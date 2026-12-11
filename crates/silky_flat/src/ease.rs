//! 可打断的过渡：缓动曲线（CSS 的 cubic-bezier）与按时间求值的一段过渡（Track）。
//!
//! 浏览器的 transition 中途改目标时从当前值重新起一条缓动：位置接上了，速度却当场换成新曲线的起始速度。
//! 抽屉往外滑到一半点关闭，上一帧还以 1700px/s 往外走，下一帧就以 2700px/s 往回走，像撞在一堵墙上；
//! 悬停淡出到一半又移回来，亮度的变化也是这样硬折回去。弹簧没有这个问题（状态里带着速度），按时长走的过渡都有。
//!
//! 这里改目标时按此刻的速度改新那段曲线的起始控制点（y1 = 起始斜率 × x1），终点那个控制点不动，尾段照旧是设计的样子：
//! - 正背着新目标走得快：起始斜率就是此刻的速度，曲线先顺着惯性再走一小段、平滑地折返，然后按原来的尾段落定。速度连续，
//!   也不像“叠一个衰减的偏移”（游戏动画的 inertialization）那样先被拽住、再加速追回去甩过头；
//! - 停着或走得很慢：照旧是设计的起步（缓出曲线一起步就有速度，那是“一点就走”）。两者之间按已有速度占设计起步速度的比例
//!   平滑过渡（设计的起步冲量按 (1 − r)² 收缩），不会因为差一点没停稳就换成另一种手感；
//! - 正朝新目标走（排版又把元素往同一边挪、流式输出时内容一行行变高）：同样按比例只补一点冲量，不再每改一次目标就被踢一下；
//!   比设计的起步还快时保留下来，但起始控制点不高过 1（与终点控制点 1 一起保证不越过目标）。
//!
//!
//! 只改 y1 时加速度还是当场换掉：抽屉一打开就点关闭，那一帧加速度从约 −23 跳到约 −370 满程/s²。所以接着上一段改目标
//! （Track::carried）时 y 升成四次（x 还是设计的三次），多出的那个控制点让起步的加速度接上一半（ACCEL_CARRY），
//! 与速度一样按已有速度的比例接。全接住时跳变没了，可顺着惯性往外多走的距离差不多翻倍；接一半跳变减半，
//! 多走四成左右，整段的峰值加速度多半还低一些。只给了速度的起步（Track::launch：松手扔出去）不知道加速度，照旧是三次。设置里可以关掉接加速度（set_accel_carry），关掉后改目标只接速度，与原来的三次一样。
//!
//! 哪里用四次、哪里用三次：凡是会走到一半改目标的都走 Track 的 retarget / redirect / carried，改目标时是四次
//! （外观的 Turn、换字的框大小、选区的颜色、键盘留白、条目的入场与收起、抽屉、悬停、按下都是）；
//! 从静止起步、不会被打断的照旧是设计的三次，两者在不被打断时逐位相同，所以四次只在改目标那一刻起作用。
//! 只知道速度、不知道加速度的（Track::launch：松手扔出去，手上的加速度是噪声）是三次。
//!
//! 为什么不升成五次、再把加加速度（jerk）也接上：多一个控制点能让起步的 jerk 连续，可代价与四次同一个方向，
//! 顺着惯性往外多走的距离还要再长；接一半加速度已经多走四成，再接 jerk 是在已经多出来的那截上再加。
//! 换来的又看不出来：会被打断的多是颜色、透明度和几十像素的位移，按弹簧那边同样的模拟（见 spring::smooth_or_critical），
//! 加速度接上之后剩下的顿感 120Hz 下已和 ±0.5ms 的帧时刻抖动一样大，再接 jerk 只是在噪声里往下压。
//!
//! 不被打断（从静止起步）时曲线一点没改，与原来的过渡逐位相同。延迟起步的一段（打开抽屉时条目依次入场）
//! 在延迟里先把惯性刹住（速度、加速度都连续地降到 0），再从静止按设计起步

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 时间轴的零点比进程里第一次换算早这么多。帧的时刻在一帧开头就定了，比这一帧里头一回换算还早一点：
/// 零点就取头一回换算的那一刻的话，头一帧的时刻是负的，停着的过渡（Track::rest，终点在 0）在那一帧里看着还没走完
const EPOCH_LEAD: Duration = Duration::from_secs(60);

/// Instant 换成 Track 的时间轴（秒，从零点起；更早的时刻为负）
pub fn secs(t: Instant) -> f64 {
    let e = epoch();
    if t >= e { t.duration_since(e).as_secs_f64() } else { -e.duration_since(t).as_secs_f64() }
}

pub(crate) fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(|| {
        let now = Instant::now();
        now.checked_sub(EPOCH_LEAD).unwrap_or(now)
    })
}

/// CSS 的 cubic-bezier(x1, y1, x2, y2)：起点 (0, 0)、终点 (1, 1)，x 是时间进度，y 是值的进度
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

/// x 控制点为 1/3、2/3 时 x(s) = s：曲线就是 y 的三次多项式，不用反解
const THIRD: f32 = 1.0 / 3.0;
const TWO_THIRDS: f32 = 2.0 / 3.0;
/// 改过的起始控制点的范围：再陡的起步也有个限度（速度是有限的，只防非有限值与极端参数）
const Y1_MIN: f32 = -64.0;

thread_local! {
    static ACCEL_CARRY_ON: Cell<bool> = const { Cell::new(true) };
}

/// 改目标时起步接不接加速度（见模块说明）。开着是四次，关掉只接速度，曲线与原来的三次一样。由设置里的开关决定，默认开
pub fn set_accel_carry(on: bool) {
    ACCEL_CARRY_ON.set(on);
}
/// 延迟里刹住惯性最多用这么久
const BRAKE_MAX: f32 = 0.12;
/// 接着上一段改目标时，起步的加速度从三次曲线自己的起步加速度往此刻的加速度挪这么多（见模块说明）
const ACCEL_CARRY: f32 = 0.5;

impl Curve {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// 1 − (1 − t)³：快起、慢慢落定
    pub const EASE_OUT: Self = Self::new(THIRD, 1.0, TWO_THIRDS, 1.0);
    /// 3t² − 2t³：两头慢、中间快
    pub const EASE_IN_OUT: Self = Self::new(THIRD, 0.0, TWO_THIRDS, 1.0);
    pub const LINEAR: Self = Self::new(THIRD, THIRD, TWO_THIRDS, TWO_THIRDS);

    /// x 控制点夹到 [0, 1]（x 才单调、可反解），y 控制点夹到有限的范围
    #[must_use]
    pub fn sanitized(self) -> Self {
        let cx = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        let cy = |v: f32| if v.is_finite() { v.clamp(Y1_MIN, -Y1_MIN) } else { 0.0 };
        Self { x1: cx(self.x1), y1: cy(self.y1), x2: cx(self.x2), y2: cy(self.y2) }
    }

    #[inline]
    fn sample(a: f32, b: f32, u: f32) -> f32 {
        let m = 1.0 - u;
        3.0 * m * m * u * a + 3.0 * m * u * u * b + u * u * u
    }

    /// d/du：3(1−u)²a + 6(1−u)u(b−a) + 3u²(1−b)
    #[inline]
    fn sample_d(a: f32, b: f32, u: f32) -> f32 {
        let m = 1.0 - u;
        3.0 * m * m * a + 6.0 * m * u * (b - a) + 3.0 * u * u * (1.0 - b)
    }

    /// d²/du²：6(1−u)(b−2a) + 6u(1−2b+a)
    #[inline]
    fn sample_dd(a: f32, b: f32, u: f32) -> f32 {
        6.0 * (1.0 - u) * (b - 2.0 * a) + 6.0 * u * (1.0 - 2.0 * b + a)
    }

    #[inline]
    fn linear_x(self) -> bool {
        self.x1 == THIRD && self.x2 == TWO_THIRDS
    }

    /// 时间进度 t（0 < t < 1）对应的曲线参数 u：x(u) = t 在 [0, 1] 上的根（x1、x2 在 [0, 1] 里时 x 单调）。
    /// 带括号的牛顿法：每一步先用 x(u) 的符号收紧括号，牛顿步落在括号外、或切线太平（x1 = 0 的起点、x2 = 1 的终点）时改二分，
    /// 所以平坦的退化端点也稳。一般三五步就到 f32 的精度；以前固定二分 24 步，每帧要对几百个动画值各做一遍
    fn param(self, t: f32) -> f32 {
        if self.linear_x() {
            return t;
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        let mut u = t;
        for _ in 0..32 {
            let f = Self::sample(self.x1, self.x2, u) - t;
            if f == 0.0 {
                return u;
            }
            if f < 0.0 {
                lo = u;
            } else {
                hi = u;
            }
            let d = Self::sample_d(self.x1, self.x2, u);
            let newton = u - f / d;
            let next = if d > 1e-6 && newton > lo && newton < hi { newton } else { 0.5 * (lo + hi) };
            // 步子小到 f32 分不出（或括号已经合拢）就停
            if (next - u).abs() <= f32::EPSILON * 0.5 || hi - lo <= f32::EPSILON {
                return next;
            }
            u = next;
        }
        u
    }

    /// 时间进度 t 处的值进度；t ≤ 0 为 0，t ≥ 1 为 1
    pub fn eval(self, t: f32) -> f32 {
        Shape::plain(self).eval(t)
    }

    /// 时间进度 t 处的斜率 dy/dt（值进度 / 时间进度）
    pub fn slope(self, t: f32) -> f32 {
        Shape::plain(self).slope(t)
    }

    /// 起步的斜率 y1 / x1；x1 = 0 的曲线起步的斜率不归 y1 管（改不了起步），为 None
    pub fn start_slope(self) -> Option<f32> {
        (self.x1 > 0.0).then(|| self.y1 / self.x1)
    }

    /// 这条曲线带着起始斜率 m（此刻的速度换算到新那段的值进度 / 时间进度，正为朝着目标）起步时用的曲线，规则见模块说明。
    /// 停着（m = 0）时原样返回
    #[must_use]
    pub fn launched(self, m: f32) -> Self {
        let Some(sd) = self.start_slope() else { return self };
        if !m.is_finite() || m == 0.0 {
            return self;
        }
        // 已有的速度（不论朝哪边）占设计起步速度的比例 r：设计的起步冲量按 (1 − r)² 收缩，r ≥ 1 时完全接住速度
        let r = if sd != 0.0 { (m.abs() / sd.abs()).min(1.0) } else { 1.0 };
        let slope = m + sd * (1.0 - r) * (1.0 - r);
        // 朝目标走时起始控制点不高过 max(y1, 1)：与终点控制点 1 一起，值进度一路不超过 1，不越过目标
        let slope = if m > 0.0 { slope.min(self.y1.max(1.0) / self.x1) } else { slope };
        Self { y1: (slope * self.x1).clamp(Y1_MIN, -Y1_MIN), ..self }
    }
}

impl Curve {
    /// 起步斜率正好是 m 的这条曲线（终点控制点不动）：拿在手里的东西松手时用。launched 在走得比设计的起步慢时
    /// 还留着一部分设计的起步冲量（点一下开关就该“一点就走”）；扔出去的东西速度一点也不能跳，停着松手就从静止加速起步。
    /// 朝目标走时起始控制点不高过 1（与终点控制点 1 一起保证不越过目标），比这还快的只接到设计的起步速度
    #[must_use]
    pub fn starting_at(self, m: f32) -> Self {
        if !(self.x1 > 0.0) || !m.is_finite() {
            return self;
        }
        Self { y1: (m * self.x1).clamp(Y1_MIN, 1.0_f32.max(self.y1)), ..self }
    }
}

/// Track 一段实际走的曲线：x 就是设计的曲线的 x（同一个求参），y 是三次，或接着上一段改目标时升成的四次
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    curve: Curve,
    /// 四次 y 的三个中间控制点（两端为 0、1）；None 时 y 就是 curve 的三次
    quartic: Option<[f32; 3]>,
}

impl Shape {
    const fn plain(curve: Curve) -> Self {
        Self { curve, quartic: None }
    }

    /// 起始斜率 m 同 Curve::launched；alpha 是此刻的加速度换算到新那段的 d²y/dt²（值进度 / 时间进度²），不知道时为 None。
    /// 三次升阶成四次（q1 = 3y1/4，q3 = (1 + 3y2)/4：起步斜率、终点切线不变），q2 定起步的加速度
    fn launched(curve: Curve, m: f32, alpha: Option<f32>) -> Self {
        let cubic = curve.launched(m);
        let (Some(alpha), Some(sd)) = (alpha.filter(|a| a.is_finite()), curve.start_slope()) else { return Self::plain(cubic) };
        if !ACCEL_CARRY_ON.get() || !m.is_finite() || m == 0.0 {
            return Self::plain(cubic);
        }
        // 与 launched 同一个比例：停着时一点不接（设计的起步本来就是速度、加速度一起跳），走得比设计的起步快时接满 ACCEL_CARRY
        let r = if sd != 0.0 { (m.abs() / sd.abs()).min(1.0) } else { 1.0 };
        let w = ACCEL_CARRY * (1.0 - (1.0 - r) * (1.0 - r));
        let Curve { x1, y1, x2, y2 } = cubic;
        // 起点处 d²y/dt² = (y″x′ − y′x″) / x′³；三次的 y′ = 3y1、y″ = 6(y2 − 2y1)，四次的 y′ = 4q1、y″ = 12(q2 − 2q1)
        let (xd, xdd) = (3.0 * x1, 6.0 * (x2 - 2.0 * x1));
        let x3 = xd * xd * xd;
        let own = (6.0 * (y2 - 2.0 * y1) * xd - 3.0 * y1 * xdd) / x3;
        let want = own + w * (alpha - own);
        let q1 = 0.75 * y1;
        let q2 = (want * x3 + 3.0 * y1 * xdd) / (12.0 * xd) + 2.0 * q1;
        // 不高过 max(升阶的 q2, 1)：其余控制点也不高过 1 时值进度一路不超过 1，不会因为接加速度越过目标
        let lift = 0.5 * (y1 + y2);
        let q2 = if q2.is_finite() { q2.clamp(Y1_MIN, lift.max(1.0)) } else { lift };
        Self { curve: cubic, quartic: Some([q1, q2, 0.25 + 0.75 * y2]) }
    }

    /// y 与它对 u 的一、二阶导数
    #[inline]
    fn y(&self, u: f32) -> (f32, f32, f32) {
        let Some([a, b, c]) = self.quartic else {
            let (a, b) = (self.curve.y1, self.curve.y2);
            return (Curve::sample(a, b, u), Curve::sample_d(a, b, u), Curve::sample_dd(a, b, u));
        };
        let m = 1.0 - u;
        let y = 4.0 * m * m * m * u * a + 6.0 * m * m * u * u * b + 4.0 * m * u * u * u * c + u * u * u * u;
        let yd = 4.0 * (m * m * m * a + 3.0 * m * m * u * (b - a) + 3.0 * m * u * u * (c - b) + u * u * u * (1.0 - c));
        let ydd = 12.0 * (m * m * (b - 2.0 * a) + 2.0 * m * u * (c - 2.0 * b + a) + u * u * (1.0 - 2.0 * c + b));
        (y, yd, ydd)
    }

    fn eval(&self, t: f32) -> f32 {
        if !(t > 0.0) {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        self.y(self.curve.param(t)).0
    }

    /// 求导的参数：x1 = 0 或 x2 = 1 的端点处 x′(u) = 0（切线竖直），离端点挪一点，取极限附近的值
    fn param_d(&self, t: f32) -> (f32, f32) {
        let c = self.curve;
        let u = if t >= 1.0 { 1.0 } else if t > 0.0 { c.param(t) } else { 0.0 };
        let xd = Curve::sample_d(c.x1, c.x2, u);
        if xd > 1e-6 {
            return (u, xd);
        }
        let u = u.clamp(1e-4, 1.0 - 1e-4);
        (u, Curve::sample_d(c.x1, c.x2, u).max(1e-6))
    }

    /// dy/dt
    fn slope(&self, t: f32) -> f32 {
        let (u, xd) = self.param_d(t);
        self.y(u).1 / xd
    }

    /// d²y/dt²
    fn accel(&self, t: f32) -> f32 {
        let (u, xd) = self.param_d(t);
        let (_, yd, ydd) = self.y(u);
        (ydd * xd - yd * Curve::sample_dd(self.curve.x1, self.curve.x2, u)) / (xd * xd * xd)
    }
}

/// 刹车的形状 b(s) = s − s³ + s⁴/2：b′(0) = 1、b′(1) = 0，两端加速度都为 0，b(1) = 1/2。返回 b、b′、b″
#[inline]
fn brake(s: f32) -> (f32, f32, f32) {
    let s = s.clamp(0.0, 1.0);
    let s2 = s * s;
    (s - s2 * s + 0.5 * s2 * s2, (1.0 - s) * (1.0 - s) * (1.0 + 2.0 * s), -6.0 * s * (1.0 - s))
}

/// 一段按时间求值的过渡：from 到 to，起点 start（秒，调用方自己的时间轴），先等 delay 秒，再按曲线走 dur 秒。
/// 值只取决于此刻距起点的时间（帧来得早晚只影响采样，交给显卡逐帧求值时也一样），改目标时速度连续（见模块说明）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    from: f32,
    to: f32,
    start: f64,
    delay: f32,
    dur: f32,
    /// 这一段的曲线：设计的曲线，起步按起步时的速度（与加速度）改过（见 Shape::launched）
    shape: Shape,
    /// 延迟里刹住的惯性：起步那一刻的速度（单位 / 秒）与刹住用的秒数。刹住之后停在 from
    brake_v: f32,
    brake_t: f32,
    /// 起步时带着速度
    moving: bool,
}

impl Track {
    pub const fn rest(v: f32) -> Self {
        Self { from: v, to: v, start: 0.0, delay: 0.0, dur: 0.0, shape: Shape::plain(Curve::LINEAR), brake_v: 0.0, brake_t: 0.0, moving: false }
    }

    /// 从 from 出发、此刻速度为 vel（单位 / 秒）地起步，走满 dur 秒到 to。不知道加速度（松手扔出去），曲线是三次
    pub fn launch(from: f32, vel: f32, to: f32, now: f64, dur: f32, delay: f32, curve: Curve) -> Self {
        Self::start(from, vel, None, to, now, dur, delay, curve)
    }

    /// 从 from 出发、此刻速度为 vel、加速度为 acc（单位 / 秒、单位 / 秒²，外面从别的形状换算过来的）地起步，走满 dur 秒到 to。
    /// 与 carried 一样接一部分加速度，是四次
    #[allow(clippy::too_many_arguments)]
    pub fn launch_with(from: f32, vel: f32, acc: f32, to: f32, now: f64, dur: f32, delay: f32, curve: Curve) -> Self {
        Self::start(from, vel, Some(acc), to, now, dur, delay, curve)
    }

    /// 从 from 出发、带着这一段此刻的速度与（一部分）加速度走满 dur 秒到 to。from 一般就是此刻的值；
    /// 坐标整体换了（新的一页顶进来、父节点挪了）时是换算过的位置
    #[must_use]
    pub fn carried(&self, from: f32, to: f32, now: f64, dur: f32, delay: f32, curve: Curve) -> Self {
        Self::start(from, self.velocity(now), Some(self.acceleration(now)), to, now, dur, delay, curve)
    }

    /// 其余的构造都落到这里
    #[allow(clippy::too_many_arguments)]
    fn start(from: f32, vel: f32, acc: Option<f32>, to: f32, now: f64, dur: f32, delay: f32, curve: Curve) -> Self {
        let vel = if vel.is_finite() { vel } else { 0.0 };
        if !(dur > 0.0) {
            return Self::rest(to);
        }
        // 延迟里先刹住：停下的位置是新那段的起点，之后从静止按设计起步
        let (brake_v, brake_t) = if delay > 0.0 && vel != 0.0 { (vel, delay.min(BRAKE_MAX)) } else { (0.0, 0.0) };
        let from = from + 0.5 * brake_v * brake_t;
        if (to - from).abs() < 1e-4 && brake_t == 0.0 {
            return Self::rest(to);
        }
        let curve = curve.sanitized();
        let shape = if brake_t > 0.0 || vel == 0.0 || to == from {
            Shape::plain(curve)
        } else {
            let span = to - from;
            Shape::launched(curve, vel * dur / span, acc.map(|a| a * dur * dur / span))
        };
        Self { from, to, start: now, delay: delay.max(0.0), dur, shape, brake_v, brake_t, moving: vel != 0.0 }
    }

    /// 从此刻的值走向 to：时长按剩余距离（满程为 1）缩短（CSS transitions 的 reversing shortening），起步接住此刻的速度与加速度
    pub fn retarget(&mut self, to: f32, now: f64, dur: f32, delay: f32, curve: Curve) {
        let p = self.value(now);
        *self = self.carried(p, to, now, dur * (to - p).abs().min(1.0), delay, curve);
    }

    /// 从此刻的值走向 to，走满时长，起步接住此刻的速度与加速度（目标连续地变：跟着内容的高度、换了位置的元素）
    pub fn redirect(&mut self, to: f32, now: f64, dur: f32, delay: f32, curve: Curve) {
        *self = self.carried(self.value(now), to, now, dur, delay, curve);
    }

    /// 从 from 静止起步、走满时长到 to（位置本来就是重新给的，比如从画面外进来）
    pub fn jump(&mut self, from: f32, to: f32, now: f64, dur: f32, delay: f32, curve: Curve) {
        *self = Self::launch(from, 0.0, to, now, dur, delay, curve);
    }

    /// 起步之后过了 e 秒、还没开始按曲线走时的值、速度与加速度（延迟里刹车）
    #[inline]
    fn held(&self, e: f32) -> (f32, f32, f32) {
        if self.brake_t > 0.0 && e < self.brake_t {
            let (b, db, ddb) = brake(e / self.brake_t);
            let p0 = self.from - 0.5 * self.brake_v * self.brake_t;
            (p0 + self.brake_v * self.brake_t * b, self.brake_v * db, self.brake_v * ddb / self.brake_t)
        } else {
            (self.from, 0.0, 0.0)
        }
    }

    pub fn value(&self, now: f64) -> f32 {
        if self.dur <= 0.0 {
            return self.to;
        }
        let e = (now - self.start) as f32;
        if e >= self.delay + self.dur {
            return self.to;
        }
        let t = (e - self.delay) / self.dur;
        if t <= 0.0 {
            return self.held(e.max(0.0)).0;
        }
        if t >= 1.0 {
            return self.to;
        }
        self.from + (self.to - self.from) * self.shape.eval(t)
    }

    /// 此刻的速度（单位 / 秒）
    pub fn velocity(&self, now: f64) -> f32 {
        let e = (now - self.start) as f32;
        if self.dur <= 0.0 || e >= self.delay + self.dur {
            return 0.0;
        }
        let t = (e - self.delay) / self.dur;
        if t <= 0.0 {
            return if e >= 0.0 { self.held(e).1 } else { 0.0 };
        }
        if t >= 1.0 {
            return 0.0;
        }
        (self.to - self.from) * self.shape.slope(t) / self.dur
    }

    /// 此刻的加速度（单位 / 秒²）
    pub fn acceleration(&self, now: f64) -> f32 {
        let e = (now - self.start) as f32;
        if self.dur <= 0.0 || e >= self.delay + self.dur {
            return 0.0;
        }
        let t = (e - self.delay) / self.dur;
        if t <= 0.0 {
            return if e >= 0.0 { self.held(e).2 } else { 0.0 };
        }
        if t >= 1.0 {
            return 0.0;
        }
        (self.to - self.from) * self.shape.accel(t) / (self.dur * self.dur)
    }

    /// 正在走向（或已停在）的值
    pub fn target(&self) -> f32 {
        self.to
    }

    /// 起步时停下来的位置（延迟里刹住之后），即曲线的起点
    pub fn origin(&self) -> f32 {
        self.from
    }

    /// 走完的时刻（同 start 的时间轴）
    pub fn end(&self) -> f64 {
        self.start + f64::from(self.delay + self.dur.max(0.0))
    }

    pub fn done(&self, now: f64) -> bool {
        now >= self.end()
    }

    /// 离走完还有多久（秒），已经走完为 0
    pub fn remaining(&self, now: f64) -> f32 {
        ((self.end() - now) as f32).max(0.0)
    }

    /// 起步时带着速度：起止相同也不算没动
    pub fn launched_moving(&self) -> bool {
        self.moving
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAWER: Curve = Curve::new(0.22, 1.0, 0.36, 1.0);

    /// 有限差分的速度：改目标前后各取一点
    fn fd(t: &Track, at: f64) -> f32 {
        let h = 1e-4;
        (t.value(at + h) - t.value(at - h)) / (2.0 * h) as f32
    }

    #[test]
    fn polynomial_curves_match_their_closed_forms() {
        for i in 0..=200 {
            let t = i as f32 / 200.0;
            assert!((Curve::EASE_OUT.eval(t) - crate::fx::ease_out(t)).abs() < 1e-6, "{t}");
            assert!((Curve::EASE_IN_OUT.eval(t) - crate::fx::ease_in_out(t)).abs() < 1e-6, "{t}");
            assert!((Curve::LINEAR.eval(t) - t).abs() < 1e-6, "{t}");
            if t < 1.0 {
                assert!((Curve::EASE_OUT.slope(t) - 3.0 * (1.0 - t) * (1.0 - t)).abs() < 1e-4, "{t}");
            }
        }
    }

    /// 求参与 f64 的精确解对照：随机曲线（含 x1 = 0、x2 = 1 的平坦端点，起步陡的 y1），误差不超过 f32 本身的精度，
    /// 不比原来固定二分 24 步差
    #[test]
    fn param_matches_an_f64_reference() {
        let sample = |a: f64, b: f64, u: f64| 3.0 * (1.0 - u) * (1.0 - u) * u * a + 3.0 * (1.0 - u) * u * u * b + u * u * u;
        let exact = |c: Curve, t: f32| {
            let (a, b, t) = (f64::from(c.x1), f64::from(c.x2), f64::from(t));
            let (mut lo, mut hi) = (0.0f64, 1.0f64);
            for _ in 0..80 {
                let u = 0.5 * (lo + hi);
                if sample(a, b, u) < t { lo = u } else { hi = u }
            }
            sample(f64::from(c.y1), f64::from(c.y2), 0.5 * (lo + hi))
        };
        let bisect24 = |c: Curve, t: f32| {
            let (mut lo, mut hi) = (0.0f32, 1.0f32);
            for _ in 0..24 {
                let u = 0.5 * (lo + hi);
                if Curve::sample(c.x1, c.x2, u) < t { lo = u } else { hi = u }
            }
            Curve::sample(c.y1, c.y2, 0.5 * (lo + hi))
        };
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        let (mut worst_new, mut worst_old) = (0.0f64, 0.0f64);
        for k in 0..4000 {
            let pick = |r: f32| match k % 5 {
                0 => 0.0,
                1 => 1.0,
                _ => r,
            };
            let c = Curve::new(pick(rnd()), rnd() * 8.0 - 4.0, if k % 7 == 0 { 1.0 } else { rnd() }, rnd() * 2.0 - 0.5);
            let t = rnd().clamp(1e-6, 1.0 - 1e-6);
            let scale = f64::from(c.y1.abs().max(c.y2.abs()).max(1.0));
            let reference = exact(c, t);
            worst_new = worst_new.max((f64::from(c.eval(t)) - reference).abs() / scale);
            worst_old = worst_old.max((f64::from(bisect24(c, t)) - reference).abs() / scale);
        }
        assert!(worst_new < 2e-6, "牛顿 {worst_new:e}，原来的二分 {worst_old:e}");
        assert!(worst_new <= worst_old * 2.0, "牛顿 {worst_new:e}，原来的二分 {worst_old:e}");
    }

    #[test]
    fn bezier_slope_matches_finite_differences() {
        for i in 1..100 {
            let t = i as f32 / 100.0;
            let h = 1e-3;
            let fd = (DRAWER.eval(t + h) - DRAWER.eval(t - h)) / (2.0 * h);
            assert!((DRAWER.slope(t) - fd).abs() < 2e-2 * fd.abs().max(1.0), "t={t}: {} vs {fd}", DRAWER.slope(t));
        }
        assert!((DRAWER.start_slope().unwrap() - 1.0 / 0.22).abs() < 1e-5);
    }

    #[test]
    fn an_uninterrupted_track_is_the_plain_curve() {
        let mut t = Track::rest(0.0);
        t.retarget(1.0, 2.0, 0.7, 0.0, DRAWER);
        for i in 0..=80 {
            let at = 2.0 + f64::from(i) * 0.01;
            let want = DRAWER.eval(((at - 2.0) as f32) / 0.7);
            assert_eq!(t.value(at), want, "{at}");
        }
        assert_eq!(t.end(), 2.0 + f64::from(0.7_f32));
    }

    /// 抽屉滑到一半点关闭：快的时候速度连续；以前（CSS）那一下从往外 ~4 满程/秒变成往回 ~6.5 满程/秒
    #[test]
    fn reversing_a_fast_track_keeps_its_velocity() {
        for at in [0.02, 0.05, 0.1] {
            let mut t = Track::rest(0.0);
            t.retarget(1.0, 0.0, 0.7, 0.0, DRAWER);
            let (p, v) = (t.value(at), t.velocity(at));
            assert!((fd(&t, at) - v).abs() < 0.05 * v, "解析速度与差分对得上：{v} vs {}", fd(&t, at));
            t.retarget(0.0, at, 0.7, 0.0, DRAWER);
            assert_eq!(t.value(at), p, "位置连续");
            let after = t.velocity(at + 1e-6);
            // 背向速度比设计的起步慢一些时还留一点设计的起步，这里只要求跳变远小于 CSS 的
            let css = -p / (0.7 * p) / 0.22;
            assert!((after - v).abs() < 0.2 * (css - v).abs(), "at {at}: {v} → {after}（CSS 会到 {css}）");
            // 先顺着惯性走一小段再回来，回到 0，不越过
            let peak = (0..200).map(|k| t.value(at + f64::from(k) * 0.002)).fold(f32::MIN, f32::max);
            assert!(peak > p && peak < p + 0.1, "at {at}: 峰 {peak}，起点 {p}");
            assert!(t.done(t.end()) && t.value(t.end()) == 0.0);
            let lowest = (0..400).map(|k| t.value(at + f64::from(k) * 0.002)).fold(f32::MAX, f32::min);
            assert!(lowest >= 0.0, "不越过目标：{lowest}");
        }
    }

    /// 几乎停稳（缓出曲线的尾巴）时改目标：和从静止起步差不多，不会因为差一点没停稳就变成慢吞吞地起步
    #[test]
    fn reversing_a_crawling_track_keeps_the_designed_start() {
        let mut t = Track::rest(0.0);
        t.retarget(1.0, 0.0, 0.7, 0.0, DRAWER);
        let at = 0.55;
        t.retarget(0.0, at, 0.7, 0.0, DRAWER);
        let mut rest = Track::rest(t.origin());
        rest.retarget(0.0, at, 0.7, 0.0, DRAWER);
        let (a, b) = (t.velocity(at + 1e-4), rest.velocity(at + 1e-4));
        assert!(a < 0.0 && a <= 0.9 * b, "{a} vs 静止起步 {b}");
    }

    /// 背向速度在 0 附近时手感连续：速度稍大一点，起步只差一点
    #[test]
    fn the_start_changes_smoothly_with_the_opposing_speed() {
        let mut prev: Option<f32> = None;
        for k in 0..=40 {
            let v = k as f32 * 0.2;
            let t = Track::launch(0.5, v, 0.0, 0.0, 0.35, 0.0, DRAWER);
            let s = t.velocity(1e-5);
            if let Some(p) = prev {
                assert!((s - p).abs() < 1.5, "v {v}: {p} → {s}");
            }
            prev = Some(s);
        }
    }

    /// 朝目标走得比设计的起步还快：保留速度，但不越过目标
    #[test]
    fn chasing_a_target_never_overshoots_it() {
        for (v, to) in [(30.0_f32, 10.0_f32), (300.0, 10.0), (3.0, 1.0)] {
            let t = Track::launch(0.0, v, to, 0.0, 0.36, 0.0, Curve::EASE_IN_OUT);
            let peak = (0..=400).map(|k| t.value(f64::from(k) * 0.001)).fold(f32::MIN, f32::max);
            assert!(peak <= to + 1e-4, "v {v}: {peak} > {to}");
            assert!(t.velocity(1e-6) > 0.0);
        }
        // 慢于设计的起步：只补一点冲量，起步不比原来慢、不比设计的快
        let t = Track::launch(0.0, 20.0, 10.0, 0.0, 0.36, 0.0, Curve::EASE_OUT);
        let v = t.velocity(1e-6);
        assert!((20.0..3.0 * 10.0 / 0.36).contains(&v), "{v}");
    }

    /// 延迟起步：延迟里速度、位置连续地刹住，然后从静止按设计起步
    #[test]
    fn a_delayed_start_brakes_first() {
        let t = Track::launch(0.4, -3.0, 1.0, 0.0, 0.42, 0.3, DRAWER);
        assert!((t.value(0.0) - 0.4).abs() < 1e-6);
        assert!((t.velocity(0.0) + 3.0).abs() < 1e-5);
        assert!((fd(&t, 0.03) - t.velocity(0.03)).abs() < 0.05);
        let stop = t.value(0.2);
        assert!((stop - (0.4 - 0.5 * 3.0 * BRAKE_MAX)).abs() < 1e-5, "{stop}");
        assert_eq!(t.velocity(0.25), 0.0);
        assert_eq!(t.value(0.29), stop);
        assert_eq!(t.origin(), stop);
        assert!(t.value(0.35) > stop);
        assert_eq!(t.value(t.end()), 1.0);
        assert_eq!(t.end(), f64::from(0.3_f32 + 0.42));
    }

    /// 解析的加速度与速度的差分对得上：从静止起步的三次、改过目标的四次、延迟里的刹车
    #[test]
    fn acceleration_matches_finite_differences() {
        let mut t = Track::rest(0.0);
        t.retarget(1.0, 0.0, 0.7, 0.0, DRAWER);
        let reversed = t.carried(t.value(0.05), 0.0, 0.05, 0.7, 0.0, DRAWER);
        let braking = Track::launch(0.4, -3.0, 1.0, 0.0, 0.42, 0.3, DRAWER);
        for (track, from, to) in [(t, 0.01, 0.6), (reversed, 0.06, 0.4), (braking, 0.01, 0.11)] {
            for i in 0..=40 {
                let at = from + (to - from) * f64::from(i) / 40.0;
                let h = 1e-4;
                let fd = (track.velocity(at + h) - track.velocity(at - h)) / (2.0 * h) as f32;
                let a = track.acceleration(at);
                assert!((a - fd).abs() < 0.02 * fd.abs().max(10.0), "{at}: {a} vs {fd}");
            }
        }
    }

    /// 抽屉一打开就点关闭：位置、速度连续，加速度的跳变大约是只改 y1 的三次的一半（走得越接近设计的起步速度越接近一半）
    #[test]
    fn reversing_carries_half_the_acceleration() {
        for at in [0.03, 0.08] {
            let mut t = Track::rest(0.0);
            t.retarget(1.0, 0.0, 0.7, 0.0, DRAWER);
            let (p, v, a) = (t.value(at), t.velocity(at), t.acceleration(at));
            let cubic = Track::launch(p, v, 0.0, at, 0.7 * p, 0.0, DRAWER);
            t.retarget(0.0, at, 0.7, 0.0, DRAWER);
            assert_eq!(t.value(at), p);
            // 正好在起点时还算没起步（值、速度、加速度取起步前的），取刚起步的一点
            let after = at + 1e-6;
            assert!((t.velocity(after) - cubic.velocity(after)).abs() < 1e-3 * v.abs(), "起步速度与三次相同");
            let (jump, cubic_jump) = (t.acceleration(after) - a, cubic.acceleration(after) - a);
            assert!(cubic_jump.abs() > 50.0, "{cubic_jump}");
            let ratio = jump / cubic_jump;
            assert!((1.0 - ACCEL_CARRY..0.6).contains(&ratio), "{jump} vs 三次 {cubic_jump}");
            assert_eq!(t.value(t.end()), 0.0);
        }
    }

    /// 设置里关掉（三次）：改目标只接速度，加速度与只给了速度的 launch 逐位相同（原来的曲线）
    #[test]
    fn switching_the_carry_off_is_the_plain_cubic() {
        set_accel_carry(false);
        let mut t = Track::rest(0.0);
        t.retarget(1.0, 0.0, 0.7, 0.0, DRAWER);
        let at = 0.05;
        let (p, v) = (t.value(at), t.velocity(at));
        t.retarget(0.0, at, 0.7, 0.0, DRAWER);
        let cubic = Track::launch(p, v, 0.0, at, 0.7 * p, 0.0, DRAWER);
        for k in 1..=20 {
            let when = at + f64::from(k) * 0.01;
            assert_eq!(t.value(when), cubic.value(when), "{when}");
            assert_eq!(t.acceleration(when), cubic.acceleration(when), "{when}");
        }
        set_accel_carry(true);
    }

    /// 接着加速度改目标也不越过目标：往前追一个挪近了的目标、正走着就折回
    #[test]
    fn carrying_never_overshoots() {
        for curve in [DRAWER, Curve::EASE_OUT, Curve::EASE_IN_OUT, Curve::new(0.4, 0.0, 0.2, 1.0)] {
            for k in 1..20 {
                let at = f64::from(k) * 0.02;
                for to in [0.3_f32, 0.8, 1.2, -0.5] {
                    let mut t = Track::rest(0.0);
                    t.retarget(1.0, 0.0, 0.4, 0.0, curve);
                    let from = t.value(at);
                    t.redirect(to, at, 0.4, 0.0, curve);
                    let ahead = |x: f32| (x - to) * (to - from).signum();
                    let worst = (0..=400).map(|i| ahead(t.value(at + f64::from(i) * 0.001))).fold(f32::MIN, f32::max);
                    assert!(worst <= 1e-5, "{curve:?} at {at} → {to}：越过 {worst}");
                }
            }
        }
    }

    #[test]
    fn degenerate_inputs_land() {
        let t = Track::launch(0.3, f32::NAN, 0.3, 0.0, 0.5, 0.0, DRAWER);
        assert_eq!((t.value(0.1), t.velocity(0.1)), (0.3, 0.0));
        let t = Track::launch(0.0, 1.0, 5.0, 0.0, 0.0, 0.0, DRAWER);
        assert_eq!(t.value(0.0), 5.0);
        let t = Track::launch(0.0, 0.0, 1.0, 0.0, 0.5, 0.0, Curve::new(0.0, 0.0, 1.0, 1.0));
        assert!((t.value(0.25) - 0.5).abs() < 1e-3, "x1 = 0 的曲线照常走");
    }
}
