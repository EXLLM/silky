//! 按时间求值的弹簧：从 t0 时刻的位置、速度（三阶的还有加速度）出发、朝一个匀速走的目标去的一段精确解，
//! 值只取决于此刻离 t0 多久。换目标、推一下、挪一下都在那一刻切开另起一段：位置、速度连续，三阶的加速度也连续。
//!
//! 以前 app 的弹簧每帧推进一步，一步最多走 DT_MAX：卡了 200ms 之后比按时间求值的显卡层（见 sway.rs）落后 133ms，
//! 重放的帧里没人推进它，还得按 last_replay 补。按时间求值就没有这些：帧来得早晚、卡了多久都只影响在哪采样，
//! 与显卡层走同一条时间轴（ease::secs）。
//!
//! 停稳的时刻在切段时就算好（[`Spring::settle`]）：之后的值恰好是目标、速度为 0，不用每帧比门限。
//! 位移在相邻两个速度为零的时刻之间单调，最后一个之后单调地收向 0：先找出最后一个离目标还不到门限的极值，
//! 再在它与下一个极值之间求穿过门限的时刻（安全化的牛顿法）。临界、过阻尼、三阶至多两个极值，直接解出来；
//! 欠阻尼的极值隔 π/q 一个、一个比一个小，挨个看到不超过门限为止。
//!
//! 每帧都在变目标的（跟着长高的内容、贴底跟随、跟手）每帧 [`Spring::track`] 一次：目标此刻在哪、往哪边走多快，
//! 同样是切段，两帧之间目标按那个速度往前走（以前按“上一步里从哪走到哪”算，晚半步）

use crate::spring::{past_target64, peak64, respond3_64, respond64, unseen_zeta};

/// 阻尼的取法
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Damping {
    /// 临界阻尼
    Critical,
    /// 固定的阻尼比
    Fixed(f32),
    /// 每次换目标时按当时的位移和速度求阻尼，使过冲留在指定范围内（见 unseen_zeta）。
    Unseen(f32),
    /// 三阶临界阻尼（见 respond3）：换目标时加速度也连续。停稳的时间与 ω 的二阶相同时 ω 要乘 SMOOTH_RATIO
    Smooth,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Landing {
    start: f64,
    duration: f64,
    control: [f64; 3],
}

impl Landing {
    fn new(start: f64, d: f64, v: f64, a: f64, w: f64) -> Option<Self> {
        let side = d.signum();
        let (distance, speed, brake) = (d.abs(), -v * side, a * side);
        if distance == 0.0 || speed < 0.0 || (speed == 0.0 && brake > 0.0) {
            return None;
        }

        // 五次 Bézier 的后三个控制点都是 0。令前三个按距离递减，
        // 则导数在整个区间都朝目标，且首尾的位置、速度、加速度由控制点确定。
        let mut duration = if speed > 0.0 { 2.0 * distance / speed } else { 2.0 / w };
        // 过阻尼用来接住高速交接时，慢根可能极慢。进入落地范围后按自然频率限制尾长。
        duration = duration.min(4.0 / w);
        if brake > 0.0 {
            duration = duration.min(4.0 * speed / brake);
        } else if brake < 0.0 {
            duration = duration.min((4.0 * distance / -brake).sqrt());
        }
        if !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        let p1 = d + duration * v / 5.0;
        let p2 = d + 2.0 * duration * v / 5.0 + duration * duration * a / 20.0;
        Some(Self { start, duration, control: [d, p1, p2] })
    }

    fn at(&self, t: f64) -> (f64, f64, f64) {
        let u = ((t - self.start) / self.duration).clamp(0.0, 1.0);
        let r = 1.0 - u;
        let [a, b, c] = self.control;
        let x = r.powi(3) * (a * r * r + 5.0 * b * u * r + 10.0 * c * u * u);
        let v = 5.0 * r * r * ((b - a) * r * r + 4.0 * (c - b) * u * r - 6.0 * c * u * u) / self.duration;
        let acc = 20.0 * r * ((c - 2.0 * b + a) * r * r + 3.0 * (b - 2.0 * c) * u * r + 3.0 * c * u * u)
            / self.duration.powi(2);
        (x, v, acc)
    }

    fn velocity_turns(&self) -> [f64; 2] {
        let [p0, p1, p2] = self.control;
        let (a, b, c) = (p2 - 2.0 * p1 + p0, 3.0 * (p1 - 2.0 * p2), 3.0 * p2);
        quadratic_roots(a - b + c, b - 2.0 * a, a).map(|u| {
            if (0.0..1.0).contains(&u) { self.start + u * self.duration } else { f64::NAN }
        })
    }
}

/// 一段按时间求值的弹簧。位置都是相对 t0 时的平衡位置（目标减去追匀速目标的滞后）
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spring {
    t0: f64,
    /// t0 时离平衡位置多远、相对目标的速度、加速度（只有三阶的用）
    d0: f64,
    u0: f64,
    a0: f64,
    /// t0 时的目标与它每秒走多远
    goal: f64,
    rate: f64,
    /// 追匀速的目标时落后多少：二阶 2ζ·rate/ω，三阶 3·rate/ω
    lag: f64,
    w: f64,
    damping: Damping,
    /// 此刻用的阻尼比（Unseen 的在切段时定下）
    z: f64,
    /// 离目标多近算停稳
    eps: f64,
    /// 收尾落地的距离，0 为不落地（见 landing）
    land: f64,
    /// 停稳的时刻（与 t0 同一条时间轴）；目标还在走时为 ∞
    end: f64,
    touch: Option<Landing>,
}

impl Spring {
    /// 停在 x
    pub const fn rest(x: f32, w: f32, damping: Damping, eps: f32) -> Self {
        let z = match damping {
            Damping::Fixed(z) => z as f64,
            _ => 1.0,
        };
        Self {
            t0: 0.0,
            d0: 0.0,
            u0: 0.0,
            a0: 0.0,
            goal: x as f64,
            rate: 0.0,
            lag: 0.0,
            w: w as f64,
            damping,
            z,
            eps: eps as f64,
            land: 0.0,
            end: f64::NEG_INFINITY,
            touch: None,
        }
    }

    /// 收尾用单调五次曲线接续弹簧的位置、速度与加速度，在有限时间内停到 (目标, 0, 0)。
    /// 欠阻尼保持原有衰减曲线。
    #[must_use]
    pub const fn landing(self, land: f32) -> Self {
        Self { land: land as f64, ..self }
    }

    /// t 时刻的位置与速度
    pub fn at(&self, t: f64) -> (f32, f32) {
        let (x, v, _) = self.state(t);
        (x as f32, v as f32)
    }

    /// 以 f64 读取位置、速度与加速度，供亚像素碰撞求根使用。
    pub fn sample(&self, t: f64) -> (f64, f64, f64) {
        self.state(t)
    }

    /// 把区间拆成速度单调的各段，返回每段的结束时刻，包含 to。
    pub fn velocity_intervals(&self, from: f64, to: f64) -> impl Iterator<Item = f64> + '_ {
        let (d, v, a) = (self.d0, self.u0, self.free(0.0).2);
        let w = self.w;
        let jerk = if self.damping == Damping::Smooth {
            -3.0 * w * (a + w * v) - w.powi(3) * d
        } else {
            -2.0 * self.z * w * a - w * w * v
        };
        let end = self.end.clamp(from, to);
        let free_end = match self.touch {
            Some(tail) => (self.t0 + tail.start).clamp(from, end),
            None if self.end == end => end.next_down().max(from),
            None => end,
        };
        let tail_turns = self.touch.map_or([f64::NAN; 2], |tail| tail.velocity_turns());
        self.turns_from(v, a, jerk)
            .map(|t| self.t0 + t)
            .take_while(move |&t| free_end > from && t < free_end)
            .filter(move |&t| t > from)
            .chain([free_end].into_iter().filter(move |&t| t > from && t < end))
            .chain(tail_turns.into_iter().map(|t| self.t0 + t).filter(move |&t| t > free_end && t < end))
            .chain([end].into_iter().filter(move |&t| t > from && t < to))
            .chain(std::iter::once(to))
    }

    /// 平移整条轨迹，保留速度、相对位移与各段的时间。
    pub fn translate(&mut self, dx: f32) {
        self.goal += f64::from(dx);
    }

    pub fn value(&self, t: f64) -> f32 {
        self.state(t).0 as f32
    }

    pub fn velocity(&self, t: f64) -> f32 {
        self.state(t).1 as f32
    }

    /// t 时刻的加速度：与速度反号即在减速
    pub fn accel(&self, t: f64) -> f32 {
        self.state(t).2 as f32
    }

    /// 检查固定目标的轨迹是否会越过允许的距离。若从目标出发，则检查初始运动方向的峰值。
    pub fn exceeds_overshoot(&self, budget: f32) -> bool {
        let (d, v, a) = (self.d0, self.u0, self.a0);
        if self.damping != Damping::Smooth {
            return past_target64(d, v, self.w, self.z) > f64::from(budget);
        }
        let side = if d != 0.0 { -d.signum() } else if v != 0.0 { v.signum() } else { a.signum() };
        self.turns().any(|t| self.free(t).0 * side > f64::from(budget))
    }

    /// 正朝着的目标（目标在走的，是切段那一刻的）
    pub fn goal(&self) -> f32 {
        self.goal as f32
    }

    /// t 时刻的目标
    pub fn target(&self, t: f64) -> f32 {
        (self.goal + self.rate * (t - self.t0).max(0.0)) as f32
    }

    pub fn omega(&self) -> f32 {
        self.w as f32
    }

    /// 这一段的阻尼比（三阶的为 1）
    pub fn zeta(&self) -> f32 {
        self.z as f32
    }

    pub fn damping(&self) -> Damping {
        self.damping
    }

    /// 停稳的时刻：之后恰好在目标上、速度为 0。目标还在走时为 ∞，停着的为 −∞
    pub fn settle(&self) -> f64 {
        self.end
    }

    pub fn settled(&self, t: f64) -> bool {
        t >= self.end
    }

    /// 在 t 时刻换目标
    pub fn aim(&mut self, goal: f32, t: f64) {
        self.track(goal, 0.0, t);
    }

    /// 目标 t 时刻在 goal、每秒走 rate：每帧都在变目标的每帧调一次
    pub fn track(&mut self, goal: f32, rate: f32, t: f64) {
        let (goal, rate) = (f64::from(goal), f64::from(rate));
        if rate == self.rate && goal == self.goal + self.rate * (t - self.t0) {
            return;
        }
        self.cut(t, goal, rate, 0.0, 0.0);
    }

    /// 在 t 时刻推一下：速度加 dv
    pub fn kick(&mut self, dv: f32, t: f64) {
        let goal = self.goal + self.rate * (t - self.t0).max(0.0);
        self.cut(t, goal, self.rate, 0.0, dv.into());
    }

    /// 在 t 时刻往旁边挪开 dx，速度不变
    pub fn push(&mut self, dx: f32, t: f64) {
        let goal = self.goal + self.rate * (t - self.t0).max(0.0);
        self.cut(t, goal, self.rate, dx.into(), 0.0);
    }

    /// 从 t 时刻起换角频率与阻尼（位置、速度接着走）
    pub fn tune(&mut self, w: f32, damping: Damping, t: f64) {
        if f64::from(w) == self.w && damping == self.damping {
            return;
        }
        let (x, v, a) = self.state(t);
        let goal = self.goal + self.rate * (t - self.t0).max(0.0);
        (self.w, self.damping) = (w.into(), damping);
        self.start(t, x, v, a, goal, self.rate);
    }

    /// 从 t 时刻的这个状态接着走（外面另有物理接管过一阵：拖动、越界回弹），目标不变。三阶的还接着加速度 a
    pub fn launch(&mut self, x: f32, v: f32, a: f32, t: f64) {
        let goal = self.goal + self.rate * (t - self.t0).max(0.0);
        self.start(t, x.into(), v.into(), a.into(), goal, self.rate);
    }

    /// 直接停在 x
    pub fn snap(&mut self, x: f32) {
        *self = Self { land: self.land, ..Self::rest(x, self.w as f32, self.damping, self.eps as f32) };
    }

    /// t 时刻的位置、速度、加速度
    fn state(&self, t: f64) -> (f64, f64, f64) {
        let tau = (t - self.t0).max(0.0);
        if t >= self.end {
            return (self.goal + self.rate * tau, self.rate, 0.0);
        }
        let (d, u, a) = if let Some(tail) = self.touch.filter(|tail| tau >= tail.start) {
            tail.at(tau)
        } else {
            self.free(tau)
        };
        (self.goal + self.rate * tau - self.lag + d, self.rate + u, a)
    }

    /// 不落地时离 t0 tau 秒的位移、相对速度、加速度
    fn free(&self, tau: f64) -> (f64, f64, f64) {
        let w = self.w;
        if self.damping == Damping::Smooth {
            return respond3_64(self.d0, self.u0, self.a0, w, tau);
        }
        let (d, u) = respond64(self.d0, self.u0, w, self.z, tau);
        (d, u, -w * w * d - 2.0 * self.z * w * u)
    }

    /// 在 t 时刻切开：目标换成 goal（每秒走 rate），位置挪开 dx、速度加 dv
    fn cut(&mut self, t: f64, goal: f64, rate: f64, dx: f64, dv: f64) {
        let (x, v, a) = self.state(t);
        self.start(t, x + dx, v + dv, a, goal, rate);
    }

    /// 从 t 时刻的 (x, v, a) 起一段，定下阻尼比与停稳的时刻
    fn start(&mut self, t: f64, x: f64, v: f64, a: f64, goal: f64, rate: f64) {
        let w = self.w;
        let z = match self.damping {
            Damping::Fixed(z) => f64::from(z),
            Damping::Unseen(unseen) if rate == 0.0 => f64::from(unseen_zeta((x - goal) as f32, v as f32, w as f32, unseen)),
            _ => 1.0,
        };
        let smooth = self.damping == Damping::Smooth;
        let lag = if smooth { 3.0 } else { 2.0 * z } * rate / w;
        (self.t0, self.goal, self.rate, self.z) = (t, goal, rate, z);
        self.touch = None;
        let ok = [x, v, a, goal, rate, lag].iter().all(|n| n.is_finite());
        // 没有回复力（ω ≤ 0）或没有阻尼（ζ ≤ 0）的弹簧永远停不下来：这种参数、算坏了的状态直接落到目标
        if !(ok && w.is_finite() && w > 0.0 && z.is_finite() && z > 0.0) {
            let goal = if goal.is_finite() { goal } else { 0.0 };
            (self.goal, self.rate, self.lag, self.d0, self.u0, self.a0, self.end) = (goal, 0.0, 0.0, 0.0, 0.0, 0.0, t);
            return;
        }
        (self.lag, self.d0, self.u0, self.a0) = (lag, x - (goal - lag), v - rate, if smooth { a } else { 0.0 });
        self.end = if rate != 0.0 {
            f64::INFINITY
        } else if self.d0 == 0.0 && self.u0 == 0.0 && self.a0 == 0.0 {
            t
        } else if self.land > 0.0 && (smooth || z >= 1.0) {
            t + self.touch_down()
        } else {
            t + self.cross(self.eps.max(1e-9))
        };
    }

    /// 速度为零的时刻（离 t0 多久，从小到大）：位移在相邻两个之间单调，最后一个之后单调地收向 0
    fn turns(&self) -> impl Iterator<Item = f64> {
        self.turns_from(self.d0, self.u0, self.a0)
    }

    fn turns_from(&self, d: f64, u: f64, a: f64) -> impl Iterator<Item = f64> {
        let (w, z) = (self.w, self.z);
        let mut few: [f64; 2] = [f64::NAN; 2];
        let mut period = None;
        if self.damping == Damping::Smooth {
            // x′ = e^{−ωt}·(−ωC·t² + (2C − ωB)·t + (B − ωA))
            let (b, c) = (u + w * d, 0.5 * (a + 2.0 * w * u + w * w * d));
            few = quadratic_roots(-w * c, 2.0 * c - w * b, b - w * d);
        } else if z >= 1.0 {
            few[0] = peak64(d, u, w, z).unwrap_or(f64::NAN);
        } else {
            let (a, q) = (z * w, w * ((1.0 - z) * (1.0 + z)).sqrt());
            let half = std::f64::consts::PI / q;
            let mut t = (q * u).atan2(a * u + w * w * d) / q;
            while t <= 0.0 {
                t += half;
            }
            few[0] = t;
            period = Some(half);
        }
        if few[0] > few[1] {
            few.swap(0, 1);
        }
        let first = few.into_iter().filter(|t| t.is_finite() && *t > 0.0);
        // 欠阻尼的一直有下去（调用的只取到不超过门限为止），π/q 一个
        let more = period.into_iter().flat_map(move |h| (1..).map(move |k| few[0] + f64::from(k) * h));
        first.chain(more)
    }

    /// 位移最后一次离目标不到 thr 的时刻（离 t0 多久）：之后一直在 thr 以内
    fn cross(&self, thr: f64) -> f64 {
        let x = |t: f64| self.free(t).0;
        // 最后一个还超出 thr 的极值（0 时刻也算）、它后面的那个极值
        let mut lo = (self.d0.abs() >= thr).then_some(0.0);
        let mut hi = f64::INFINITY;
        let under = self.damping != Damping::Smooth && self.z < 1.0;
        if under {
            // 相邻极值相隔 π/q，绝对值每次乘 exp(−ζωπ/q)。从第一个极值直接跳到最后一个超限峰。
            let first = self.turns().next().unwrap();
            let amplitude = x(first).abs();
            hi = first;
            if amplitude >= thr {
                let half = std::f64::consts::PI / (self.w * ((1.0 - self.z) * (1.0 + self.z)).sqrt());
                let n = ((amplitude / thr).ln() / (self.z * self.w * half)).floor();
                let mut peak = first + n * half;
                // 对数恰好落在整数附近时，按实际峰值修正一格。
                if n > 0.0 && x(peak).abs() < thr {
                    peak -= half;
                } else if x(peak + half).abs() >= thr {
                    peak += half;
                }
                lo = Some(peak);
                hi = peak + half;
            }
        } else {
            for t in self.turns() {
                if x(t).abs() >= thr {
                    (lo, hi) = (Some(t), f64::INFINITY);
                } else if lo.is_some() && hi.is_infinite() {
                    hi = t;
                }
            }
        }
        let Some(lo) = lo else { return 0.0 };
        let side = x(lo).signum();
        // 最后一个极值之后：往后倍增，找到已经进了门限的时刻
        if hi.is_infinite() {
            let mut step = 1.0 / self.w;
            hi = lo + step;
            for _ in 0..64 {
                if x(hi) * side < thr {
                    break;
                }
                step *= 2.0;
                hi = lo + step;
            }
        }
        // f = side·x − thr 从 ≥ 0 单调地降到 < 0：牛顿法，出了括号就二分
        let (mut a, mut b) = (lo, hi);
        let mut t = 0.5 * (a + b);
        for _ in 0..60 {
            let (d, u, _) = self.free(t);
            let f = d * side - thr;
            if f >= 0.0 {
                a = t;
            } else {
                b = t;
            }
            if b - a <= 1e-9 + 4.0 * f64::EPSILON * b {
                break;
            }
            let n = t - f / (u * side);
            t = if n > a && n < b { n } else { 0.5 * (a + b) };
        }
        b
    }

    /// 在弹簧的末段接上落地曲线，返回离 t0 多久停稳。
    fn touch_down(&mut self) -> f64 {
        // 等到最后一个转向之后再接管，否则可能把一次折返提前截断。
        let enter = self.cross(self.land).max(self.turns().last().unwrap_or(0.0));
        let landable = |t: f64| {
            let (d, u, a) = self.free(t);
            d != 0.0 && -d * u > 0.0 && a * u <= 0.0
        };
        let mut t = enter;
        if !landable(t) {
            // 原本就在范围里时保留弹簧的起步和加速段，再求开始减速的时刻。
            let near = self.cross(self.eps.max(1e-9));
            let step = 0.25 / self.w;
            let mut prev = t;
            for _ in 0..128 {
                if t >= near || landable(t) {
                    break;
                }
                (prev, t) = (t, (t + step).min(near));
            }
            if landable(t) {
                for _ in 0..30 {
                    let mid = 0.5 * (prev + t);
                    if landable(mid) {
                        t = mid;
                    } else {
                        prev = mid;
                    }
                }
            }
        }
        let (d, u, a) = self.free(t);
        self.touch = Landing::new(t, d, u, a, self.w);
        self.touch.map_or_else(|| self.cross(self.eps.max(1e-9)), |tail| tail.start + tail.duration)
    }
}

fn quadratic_roots(a: f64, b: f64, c: f64) -> [f64; 2] {
    if a == 0.0 || a.abs() < 1e-12 * (b.abs() + c.abs()) {
        return [if b == 0.0 { f64::NAN } else { -c / b }, f64::NAN];
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return [f64::NAN; 2];
    }
    // 由根的乘积求较小根，避免两个接近的数相减。
    let r = -0.5 * (b + disc.sqrt().copysign(b));
    if r == 0.0 {
        return [0.0, f64::NAN];
    }
    let (x, y) = (r / a, c / r);
    [x.min(y), x.max(y)]
}

#[cfg(test)]
mod tests {
    use super::{Damping, Spring};
    use crate::spring::{respond, respond3, SMOOTH_RATIO, UNSEEN};

    /// 与逐帧推进的闭式一致，换目标时位置、速度连续
    #[test]
    fn aiming_matches_the_stepped_closed_form() {
        for (damping, z) in [(Damping::Critical, 1.0_f32), (Damping::Fixed(0.68), 0.68), (Damping::Fixed(2.83), 2.83)] {
            let mut s = Spring::rest(0.0, 14.0, damping, 0.01);
            s.aim(200.0, 1.0);
            s.kick(-300.0, 1.0);
            let (mut x, mut v) = (-200.0_f32, -300.0_f32);
            for k in 1..=30 {
                (x, v) = respond(x, v, 14.0, z, 1.0 / 60.0);
                let t = 1.0 + f64::from(k) / 60.0;
                let (sx, sv) = s.at(t);
                assert!((sx - 200.0 - x).abs() < 1e-3 && (sv - v).abs() < 1e-2, "{damping:?} {k}: {sx} vs {}", x + 200.0);
            }
            let t = 1.3;
            let (x0, v0) = s.at(t);
            s.aim(-50.0, t);
            assert_eq!(s.at(t), (x0, v0), "{damping:?}：换目标那一刻位置、速度不变");
            assert_eq!(s.at(t + 10.0), (-50.0, 0.0));
        }
    }

    #[test]
    fn weak_damping_finds_the_last_peak_beyond_the_old_iteration_limit() {
        let mut s = Spring::rest(0.0, 10.0, Damping::Fixed(1e-6), 0.01);
        s.launch(1.0, 0.0, 0.0, 0.0);
        let half = std::f64::consts::PI / (s.w * (1.0 - s.z * s.z).sqrt());
        let n = (-s.eps.ln() / (s.z * s.w * half)).floor();
        assert!(n > 100_000.0);
        assert!((n * half..(n + 1.0) * half).contains(&s.settle()));
        assert!((s.free(s.settle()).0.abs() - s.eps).abs() < 1e-10);
    }

    /// 停稳的时刻：之后一直在门限以内（恰好在目标上），之前最后一次还在门限外
    #[test]
    fn settle_time_is_the_last_time_outside_eps() {
        let cases = [
            (Damping::Critical, 24.0_f32, -60.0_f32, 0.0_f32),
            (Damping::Critical, 24.0, 0.0, 1500.0),
            (Damping::Critical, 24.0, -60.0, -1500.0),
            (Damping::Fixed(0.5), 14.0, -200.0, 300.0),
            (Damping::Fixed(0.88), 14.0, 32.0, 0.0),
            (Damping::Fixed(0.92), 14.0, 24.0, 0.0),
            (Damping::Fixed(0.15), 20.0, 10.0, 0.0),
            (Damping::Fixed(2.83), 30.0, -100.0, 50.0),
            (Damping::Fixed(1.0005), 16.0, 500.0, 0.0),
            (Damping::Smooth, 26.0 * SMOOTH_RATIO, -24.0, 0.0),
            (Damping::Smooth, 26.0 * SMOOTH_RATIO, -24.0, 900.0),
            (Damping::Unseen(UNSEEN), 24.0, -60.0, 0.0),
        ];
        for (damping, w, d, v) in cases {
            for eps in [0.25_f32, 0.01] {
                let mut s = Spring::rest(-d, w, damping, eps);
                s.launch(0.0, v, 0.0, 2.0);
                let end = s.settle();
                // 停稳那一刻恰好离目标 eps，之后再没出去过
                let at = |t: f64| s.free(t - 2.0).0.abs() as f32;
                assert!((at(end) - eps).abs() < 1e-3 * eps, "{damping:?} d={d} v={v} eps={eps}: 停在 {}", at(end));
                let late = (1..30_000).map(|k| at(end + f64::from(k) * 1e-4)).fold(0.0_f32, f32::max);
                assert!(late < eps, "{damping:?} d={d} v={v} eps={eps}: 停稳之后又到了 {late}");
                assert_eq!(s.at(end + 1e-9), (-d, 0.0));
            }
        }
        let mut s = Spring::rest(5.0, 14.0, Damping::Critical, 0.1);
        assert!(s.settled(0.0), "停着的");
        s.aim(5.0, 3.0);
        assert!(s.settled(3.0), "目标没变不起段");
    }

    /// 落地：接入和停稳处的位置、速度、加速度都连续。
    #[test]
    fn landing_matches_kinematics_and_is_monotone() {
        for damping in [Damping::Critical, Damping::Fixed(1.4), Damping::Smooth] {
            let plain = {
                let mut s = Spring::rest(0.0, 24.0, damping, 0.01);
                s.aim(60.0, 0.0);
                s
            };
            let mut s = Spring::rest(0.0, 24.0, damping, 0.01).landing(8.0);
            s.aim(60.0, 0.0);
            let tail = s.touch.expect("应接上落地曲线");
            assert!(s.settle() < plain.settle(), "{damping:?}：{} vs {}", s.settle(), plain.settle());
            let (d, v, a) = s.free(tail.start);
            let (x, speed, acc) = tail.at(tail.start);
            assert!((x - d).abs() < 1e-9 && (speed - v).abs() < 1e-9 && (acc - a).abs() < 1e-8);
            let (_, speed, acc) = s.sample(s.settle() - 1e-7);
            assert!(speed.abs() < 1e-6 && acc.abs() < 0.1, "{damping:?}: {speed}, {acc}");
            let (mut last, mut t) = (s.at(0.0), 0.0);
            while t < s.settle() {
                t += 1e-4;
                let now = s.at(t);
                assert!(now.0 >= last.0 && now.0 <= 60.0 && now.1 >= 0.0, "{damping:?} t={t}：{last:?} → {now:?}");
                last = now;
            }
            assert!(last.1.abs() < 1.0, "{damping:?}：落地前 {} px/s", last.1);
            assert_eq!(s.sample(s.settle()), (60.0, 0.0, 0.0));
        }
        // 欠阻尼的不落地
        let mut s = Spring::rest(0.0, 24.0, Damping::Fixed(0.7), 0.01).landing(8.0);
        s.aim(60.0, 0.0);
        assert!(s.touch.is_none());
    }

    #[test]
    fn overshoot_budget_survives_a_fast_retarget() {
        for (x, v, limit) in [(10.0, -600.0, 0.25), (-0.1, 9000.0, 0.25), (0.0, 700.0, 0.25), (1.0, -1500.0, 0.0)] {
            let mut s = Spring::rest(0.0, 24.0, Damping::Unseen(limit), 1e-6).landing(8.0);
            s.launch(x, v, 0.0, 0.0);
            assert!(s.zeta() > 1.0 && !s.exceeds_overshoot(limit + 1e-6));
            assert!(s.settle() < 0.5, "{x}, {v}: {}s 才停稳", s.settle());
            assert_eq!(s.at(0.0), (x, v));
            let side: f32 = if x == 0.0 { v.signum() } else { -x.signum() };
            let actual = (0..30_000).map(|t| s.value(f64::from(t) * 1e-5) * side).fold(0.0, f32::max);
            assert!(actual <= limit + 1e-5, "{x}, {v}: {actual} > {limit}");
        }
    }

    /// 跟匀速的目标：稳态滞后 2ζu/ω（三阶 3u/ω），每帧 track 一次与帧率无关
    #[test]
    fn tracking_a_moving_goal_is_frame_rate_independent() {
        for damping in [Damping::Critical, Damping::Smooth] {
            let speed = 600.0_f32;
            let run = |hz: u32| {
                let mut s = Spring::rest(0.0, 16.0, damping, 0.01);
                for k in 0..=hz {
                    let t = f64::from(k) / f64::from(hz);
                    s.track(speed * t as f32, speed, t);
                }
                s.at(1.0)
            };
            let (x, v) = run(960);
            let lag = if damping == Damping::Smooth { 3.0 } else { 2.0 } * speed / 16.0;
            assert!((speed - lag - x).abs() < 0.5, "{damping:?}：{x}");
            assert!((v - speed).abs() < 1.0);
            for hz in [30, 60, 144] {
                assert!((run(hz).0 - x).abs() < 1e-3, "{damping:?} {hz}Hz");
            }
            let mut s = Spring::rest(0.0, 16.0, damping, 0.01);
            s.track(0.0, speed, 0.0);
            assert!(s.settle().is_infinite(), "目标还在走就不算停");
            s.track(speed, 0.0, 1.0);
            assert!(s.settle() > 1.0 && s.settle() < 2.0);
        }
    }

    /// 三阶换目标时加速度连续，与逐帧的 respond3 一致
    #[test]
    fn smooth_keeps_acceleration_across_a_retarget() {
        let w = 26.0 * SMOOTH_RATIO;
        let mut s = Spring::rest(0.0, w, Damping::Smooth, 0.25);
        s.aim(24.0, 0.0);
        let t = 0.05;
        let a = s.accel(t);
        s.aim(48.0, t);
        assert!((s.accel(t) - a).abs() < 1e-3, "换目标那一刻加速度不变");
        let (x, v, a) = respond3(-24.0, 0.0, 0.0, w, 0.05);
        let (x, v, a) = respond3(x + 24.0 - 48.0, v, a, w, 0.03);
        let (sx, sv) = s.at(0.08);
        assert!((sx - 48.0 - x).abs() < 1e-3 && (sv - v).abs() < 1e-2 && (s.accel(0.08) - a).abs() < 0.5);
    }

    /// 看不出来的过冲：越过目标不超过给的量，比临界阻尼停得早
    #[test]
    fn unseen_overshoots_by_less_than_the_allowance() {
        let mut s = Spring::rest(0.0, 24.0, Damping::Unseen(UNSEEN), UNSEEN);
        s.aim(60.0, 0.0);
        assert!(s.zeta() < 1.0);
        let far = (0..20000).map(|k| s.value(f64::from(k) * 1e-4)).fold(0.0_f32, f32::max);
        assert!(far <= 60.0 + UNSEEN + 1e-3, "冲到 {far}");
        let mut c = Spring::rest(0.0, 24.0, Damping::Critical, UNSEEN);
        c.aim(60.0, 0.0);
        assert!(s.settle() < c.settle());
    }

    /// 推一下、挪开：速度、位置照加，停稳的时刻跟着重算；坏参数直接落到目标
    #[test]
    fn kicks_pushes_and_bad_parameters() {
        let mut s = Spring::rest(1.0, 16.0, Damping::Critical, 1e-3);
        s.kick(-20.0, 0.5);
        assert_eq!(s.velocity(0.5), -20.0);
        assert!(s.value(0.55) < 1.0 && !s.settled(0.55) && s.settle().is_finite());
        s.push(10.0, 1.0);
        assert!((s.value(1.0) - 11.0).abs() < 0.05);
        assert_eq!(s.value(10.0), 1.0);
        for (w, damping) in [(0.0_f32, Damping::Critical), (-3.0, Damping::Critical), (14.0, Damping::Fixed(0.0)), (f32::NAN, Damping::Critical)] {
            let mut s = Spring::rest(0.0, w, damping, 0.01);
            s.aim(50.0, 1.0);
            assert!(s.settled(1.0) && s.value(1.0) == 50.0, "ω={w} {damping:?}");
        }
    }
}
