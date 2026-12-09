//! 弹簧的闭式解：按时间求值的弹簧段（[`Spring`]，见 segment.rs）、motion.rs 的 Spin、各处的回弹都用这一套。
//! 都是精确解，帧间隔多长都稳定，帧率多少都是同一条曲线。里面按 f64 算，f32 的接口只是换算

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub use crate::segment::{Damping, Spring};

/// 阻尼振子 x″ + 2ζω·x′ + ω²·x = 0 从位移 d、速度 v 出发经过 t 秒后的 (位移, 速度)。精确解：帧间隔多长都稳定。
/// 三种阻尼统一写成 x = d·C + (v + ζωd)·S、x′ = v·C − (ζωv + ω²d)·S，q² = ω²(1 − ζ²)：
/// 欠阻尼 C = e^{−ζωt}·cos qt、S = e^{−ζωt}·sin(qt)/q；临界 C = e^{−ωt}、S = t·e^{−ωt}；
/// 过阻尼（s = √−q²）C = e^{r₁t}·(1 + e^{−2st})/2、S = e^{r₁t}·(1 − e^{−2st})/(2s)，慢根 r₁ = s − ζω = −ω²/(ζω + s)。
/// 三段在 ζ = 1 两侧连续，ζ 离 1 多近都照常算：以前 |ζ − 1| < 1e-3 一律当临界，那一段相对误差到 4e-4；
/// 过阻尼的 c₁e^{r₁t} + c₂e^{r₂t} 写法在 ζ 略大于 1 时两项大数相消（1e-5），这里两指数之差走 exp_m1，慢根也不靠相近的数相减
#[inline]
pub fn respond(d: f32, v: f32, w: f32, z: f32, t: f32) -> (f32, f32) {
    let (x, nv) = respond64(d.into(), v.into(), w.into(), z.into(), t.into());
    (x as f32, nv as f32)
}

/// 同 respond，按 f64 算
#[inline]
pub(crate) fn respond64(d: f64, v: f64, w: f64, z: f64, t: f64) -> (f64, f64) {
    let q2 = w * w * (1.0 - z) * (1.0 + z);
    if q2 == 0.0 {
        let c = v + w * d;
        let e = (-w * t).exp();
        return ((d + c * t) * e, (v - w * c * t) * e);
    }
    let a = z * w;
    let (c, s) = if q2 > 0.0 {
        let q = q2.sqrt();
        let e = (-a * t).exp();
        let (sn, cs) = (q * t).sin_cos();
        (e * cs, e * sn / q)
    } else {
        let s = (-q2).sqrt();
        let e = (-w * w / (a + s) * t).exp();
        let m = -(-2.0 * s * t).exp_m1();
        (e * (1.0 - 0.5 * m), e * m / (2.0 * s))
    };
    (d * c + (v + a * d) * s, v * c - (a * v + w * w * d) * s)
}

/// 阻尼系统（ζ ≥ 1）从位移 d、速度 v 出发，速度第一次归零的时刻；速度不会归零时为 None。
/// 由 respond 的 x′ = v·C − (ζωv + ω²d)·S = 0 得 tanh(st) = s·v / (ζωv + ω²d)，即 t* = artanh(s·y) / s，y = v / (ζωv + ω²d)；
/// s → 0（临界）时趋于 y = v / (ω(v + ωd))，s·y 很小时按级数 y·(1 + (sy)²/3) 算，临界与过阻尼不分两套公式。
/// 以前的 ln(−c₂r₂ / (c₁r₁)) / (r₁ − r₂) 在 ζ 略大于 1 时分子分母都是相消出来的
#[inline]
pub fn peak_time(d: f32, v: f32, w: f32, z: f32) -> Option<f32> {
    peak64(d.into(), v.into(), w.into(), z.into()).map(|t| t as f32)
}

/// 同 peak_time，按 f64 算
#[inline]
pub(crate) fn peak64(d: f64, v: f64, w: f64, z: f64) -> Option<f64> {
    let s = w * ((z - 1.0) * (z + 1.0)).sqrt();
    let y = v / (z * w * v + w * w * d);
    let u = s * y;
    let t = if u.abs() > 0.9 {
        // c - s·v 中的 (ζω - s) 用慢根的稳定形式计算。高阻尼时，
        // 直接求 atanh(s·v/c) 会把接近 1 的参数舍成 1。
        let r = z * w + s;
        let fast = w * w * d + r * v;
        let slow = w * w * (d + v / r);
        if slow == 0.0 || slow.is_sign_negative() != fast.is_sign_negative() {
            return None;
        }
        (fast.abs().ln() - slow.abs().ln()) / (2.0 * s)
    } else if u.abs() < 1e-3 {
        y * (1.0 + u * u / 3.0)
    } else {
        u.atanh() / s
    };
    (t.is_finite() && t >= 0.0).then_some(t)
}

/// 三阶临界阻尼 (D + ω)³x = 0 从位移 d、速度 v、加速度 a 出发经过 t 秒后的 (位移, 速度, 加速度)。
/// x = (A + Bt + Ct²)e^{−ωt}，A = d，B = v + ωd，C = (a + 2ωv + ω²d)/2：与二阶一样是精确解，帧率多少都是同一条曲线。
/// 目标跳变时位移、速度、加速度都连续，只有加加速度跳：二阶的弹簧此时加速度一下子跳 ω²·跳变量
/// （滚轮一格 3.5 万 px/s²），连续转滚轮、框一行行长高时一顿一顿的。
/// 从静止出发时加速度从 0 长起来，起步比二阶慢：停稳时间相同（ω₃ ≈ 1.25ω₂）时开始动晚 7～19ms，
/// 所以只给不是手直接触发的、或者已经在动的
#[inline]
pub fn respond3(d: f32, v: f32, a: f32, w: f32, t: f32) -> (f32, f32, f32) {
    let (x, nv, na) = respond3_64(d.into(), v.into(), a.into(), w.into(), t.into());
    (x as f32, nv as f32, na as f32)
}

/// 同 respond3，按 f64 算
#[inline]
pub(crate) fn respond3_64(d: f64, v: f64, a: f64, w: f64, t: f64) -> (f64, f64, f64) {
    let (b, c) = (v + w * d, 0.5 * (a + 2.0 * w * v + w * w * d));
    let e = (-w * t).exp();
    let p = d + (b + c * t) * t;
    let dp = b + 2.0 * c * t;
    ((p * e), (dp - w * p) * e, (2.0 * c - 2.0 * w * dp + w * w * p) * e)
}

/// 三阶与二阶停稳时间相同时角频率之比：(D + ω₃)³ 与 (D + ω₂)² 从静止走一格滚轮（60px）、长一行（24px）、
/// 回弹（60px）收到 ¼px 以内的用时相同，ω₃/ω₂ 在 1.22～1.27 之间
pub const SMOOTH_RATIO: f32 = 1.245;

/// 设置里选的是不是三阶（app 每帧从设置里同步过来）。默认三阶
static THIRD: AtomicBool = AtomicBool::new(true);

pub fn set_third_order(on: bool) {
    THIRD.store(on, Ordering::Relaxed);
}

pub fn third_order() -> bool {
    THIRD.load(Ordering::Relaxed)
}

/// 三阶的弹簧用 ω·SMOOTH_RATIO，停稳的时间与二阶的 ω 相同；二阶就用原来的 ω、临界阻尼
pub fn order_for(third: bool, omega: f32) -> (Damping, f32) {
    if third {
        (Damping::Smooth, omega * SMOOTH_RATIO)
    } else {
        (Damping::Critical, omega)
    }
}

/// 这一处此刻用的（阻尼, ω）：按设置里选的阶数。
///
/// 哪里用三阶、哪里用二阶：
/// - 三阶给“走到一半就会换目标、又不是手直接拖着的”：框随内容一行行长高（回复框、思考过程、来源卡片、输入框）、
///   编辑框跟着光标滚、光标跟着打字滑、滚动途中又滚一格、回弹折返。二阶在换目标那一刻加速度跳 ω²·跳变量，
///   连着换目标就一顿一顿的；三阶的加速度连续。模拟流式长高（每 60～120ms 长 24px，停稳都是 253ms）：
///   逐帧位移的三阶差分峰值 60Hz 从 2.23px 降到 1.21px，120Hz 从 0.67px 降到 0.24px，已和 ±0.5ms 的帧时刻抖动（0.25px）一样大
/// - 二阶给手直接拖着的、只开合一次的：跟手（swipe、拖动）、贴底、入场、折叠、淡入淡出。三阶从静止起步加速度从 0 长起来，
///   开始动晚 7～19ms（上面的模拟里到 5% 从 13.6ms 变成 24.8ms），追匀速目标的滞后从 2v/ω 变成 3v/ω；
///   不会中途换目标的没有可换的，跟手的多出来的滞后看得出来。贴底追的目标（max_s）已经被一个二阶平滑过，两级串起来加速度本来就连续
///
/// 为什么不用四阶、五阶：同一个模拟里四阶起步到 5% 要 34.6ms、五阶 43.2ms，每升一阶又慢 10ms，追匀速目标的滞后也再长 10ms；
/// 换来的顿感 120Hz 下从 0.24px 降到 0.14px，已在帧时刻抖动（约 0.2px）以下看不出来，60Hz 下也只从 1.21px 降到 0.89px（少 26%）。
/// 二阶换三阶是减半、且降到噪声里，再往上只剩代价
pub fn smooth_or_critical(omega: f32) -> (Damping, f32) {
    order_for(third_order(), omega)
}

/// 看不出来的过冲（设备像素）：滚动的字形竖直方向按 ¼ 设备像素摆放，过冲不到一格就看不见（见 unseen_zeta）
pub const UNSEEN: f32 = 0.25;

/// 让弹簧从位移 d、速度 v 出发、越过目标不超过 unseen（与 d 同一单位）的阻尼比（不小于 0.5）。
/// 临界阻尼的尾巴是指数爬行，欠一点阻尼、让它冲过去不到一格再回来，停稳要快得多：
/// ω=24 走 60px 从 254ms（临界 + 落地）到 207ms，600px 从 359ms 到 295ms，前半程几乎一样。
/// 冲出去多远取决于出发时的速度：从静止出发有闭式 ζ = L/√(π² + L²)（L = ln(D/unseen)），
/// 带着 1500px/s 朝目标走时按它取会冲出 1.5px，所以按此刻的 (d, v) 二分，过冲用 past_target 的闭式求
pub fn unseen_zeta(d: f32, v: f32, w: f32, unseen: f32) -> f32 {
    if !(d.is_finite() && v.is_finite() && w.is_finite() && w > 0.0 && unseen.is_finite() && unseen >= 0.0) {
        return 1.0;
    }
    if unseen == 0.0 {
        if d == 0.0 {
            return if v == 0.0 { 1.0 } else { f32::INFINITY };
        }
        // 快根的绝对值至少为朝目标的初速度 / 距离，慢模态系数才不会反号。
        let speed_ratio = (-f64::from(v) / f64::from(d) / f64::from(w)).max(1.0);
        let z = (speed_ratio + speed_ratio.recip()) * 0.5;
        let rounded = z as f32;
        return if f64::from(rounded) < z { rounded.next_up() } else { rounded };
    }
    let exceeds = |z| past_target64(d.into(), v.into(), w.into(), f64::from(z)) > f64::from(unseen);
    let (mut lo, mut hi) = (0.5_f32, 1.0_f32);
    if exceeds(hi) {
        while exceeds(hi) && hi < f32::MAX {
            (lo, hi) = (hi, (hi * 2.0).min(f32::MAX));
        }
        if exceeds(hi) {
            return f32::INFINITY;
        }
    } else if d.abs() <= 4.0 * unseen {
        return 1.0;
    } else if !exceeds(lo) {
        return lo;
    }
    for _ in 0..32 {
        let mid = lo + 0.5 * (hi - lo);
        if mid == lo || mid == hi {
            break;
        }
        if exceeds(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// 从位移 d、速度 v 出发，越过目标最远到哪。若从目标出发，返回第一次离开目标的峰值。
/// 欠阻尼：速度为零的时刻 tan(qt) = qv / (ζωv + ω²d)，相隔 π/q，振幅一次比一次小，看前两个就够
/// （起步朝外走的，第一个是掉头，第二个才是越过）；临界与过阻尼至多有一个峰值。
pub fn past_target(d: f32, v: f32, w: f32, z: f32) -> f32 {
    past_target64(d.into(), v.into(), w.into(), z.into()) as f32
}

pub(crate) fn past_target64(d: f64, v: f64, w: f64, z: f64) -> f64 {
    let side = if d == 0.0 { v.signum() } else { -d.signum() };
    if z >= 1.0 {
        return peak64(d, v, w, z).map_or(0.0, |t| (respond64(d, v, w, z, t).0 * side).max(0.0));
    }
    let a = z * w;
    let q = w * ((1.0 - z) * (1.0 + z)).sqrt();
    let half = std::f64::consts::PI / q;
    let t = (q * v).atan2(a * v + w * w * d).rem_euclid(std::f64::consts::PI) / q;
    [t, t + half].into_iter().map(|t| respond64(d, v, w, z, t).0 * side).fold(0.0, f64::max)
}

/// 滑块物理的手感（app 从设置里同步）：速度是 ω 的倍数，回弹 0..1 越大阻尼越小、弹得越多。存成 f32 的位
static REBOUND_SPEED: AtomicU32 = AtomicU32::new(0x3f80_0000);
static REBOUND_BOUNCE: AtomicU32 = AtomicU32::new(0x3f19_999a);

pub fn set_rebound_feel(speed: f32, bounce: f32) {
    REBOUND_SPEED.store(speed.to_bits(), Ordering::Relaxed);
    REBOUND_BOUNCE.store(bounce.to_bits(), Ordering::Relaxed);
}

/// 开关、选择条撞头折回的比例（见 reflect::Reflect）：设置里回弹 0..1 的 0.75 倍
pub fn rebound_ratio() -> f32 {
    f32::from_bits(REBOUND_BOUNCE.load(Ordering::Relaxed)).clamp(0.0, 1.0) * 0.75
}

/// 滑块物理（选择条的条、开关的圆点、参数滑块的圆点）共用的两根弹簧：(墙里, 墙外)，各是 (ω, ζ)。
/// 墙里是吸过去的那根：ω 20 乘速度；墙外硬 4.5 倍。两边阻尼相同，回弹 0.6（默认）时 ζ 0.36，一次比一次弱到约三成
pub fn rebound_springs() -> ((f32, f32), (f32, f32)) {
    let speed = f32::from_bits(REBOUND_SPEED.load(Ordering::Relaxed)).clamp(0.2, 4.0);
    let bounce = f32::from_bits(REBOUND_BOUNCE.load(Ordering::Relaxed)).clamp(0.0, 1.0);
    let (w, z) = (20.0 * speed, 0.75 - 0.65 * bounce);
    ((w, z), (w * 4.5, z))
}

/// 撞墙回弹：平衡位置就在墙上，墙里一侧是软弹簧（吸回原位），压进墙里一侧是硬弹簧（墙有弹性）。
/// 从墙里带着速度撞上去：压进墙一点、被顶回来，越过平衡位置再被吸回去、又撞一下，一下比一下弱，摆不到 rest 就停在墙上。
/// 位移 u 朝墙里为正。每穿过墙一次换一段（Hop），段内是 respond 的精确解，值只由时间决定。存成定长数组，可以 Copy
#[derive(Clone, Copy, Debug)]
pub struct Rebound {
    hops: [Hop; REBOUND_HOPS],
    len: u8,
    end: f64,
    soft: (f32, f32),
    hard: (f32, f32),
}

#[derive(Clone, Copy, Debug, Default)]
struct Hop {
    t0: f64,
    u: f32,
    v: f32,
    hard: bool,
}

/// 至多撞几段
const REBOUND_HOPS: usize = 14;

impl Rebound {
    /// t 时刻在 u、速度 v（朝墙为正）；soft、hard 是墙里、墙外弹簧的 (ω, ζ)，ζ < 1。已经停着的为 None
    pub fn new(u: f32, v: f32, t: f64, soft: (f32, f32), hard: (f32, f32), rest: f32) -> Option<Self> {
        if !(u.is_finite() && v.is_finite()) || u.abs() < rest && v.abs() < rest * soft.0 {
            return None;
        }
        let mut me = Self { hops: [Hop::default(); REBOUND_HOPS], len: 0, end: t, soft, hard };
        let (mut u, mut v, mut t0) = (u, v, t);
        while (me.len as usize) < REBOUND_HOPS {
            let hard = u > 0.0 || u == 0.0 && v > 0.0;
            let (w, z) = me.spring(hard);
            me.hops[me.len as usize] = Hop { t0, u, v, hard };
            me.len += 1;
            let tau = cross_zero(u, v, w, z);
            v = respond(u, v, w, z, tau).1;
            (u, t0) = (0.0, t0 + f64::from(tau));
            // 下一段摆得最远也就 |v|/ω：看不出了，停在墙上
            if v.abs() / me.spring(v > 0.0).0 < rest {
                break;
            }
        }
        me.end = t0;
        Some(me)
    }

    /// t 时刻的位移与速度（朝墙为正）；停了之后是 (0, 0)
    pub fn at(&self, t: f64) -> (f32, f32) {
        if t >= self.end {
            return (0.0, 0.0);
        }
        let hops = &self.hops[..self.len as usize];
        let h = hops.iter().rev().find(|h| h.t0 <= t).unwrap_or(&hops[0]);
        let (w, z) = self.spring(h.hard);
        respond(h.u, h.v, w, z, (t - h.t0) as f32)
    }

    /// 停在墙上的时刻
    pub fn end(&self) -> f64 {
        self.end
    }

    fn spring(&self, hard: bool) -> (f32, f32) {
        if hard { self.hard } else { self.soft }
    }
}

/// 欠阻尼振子从 (u, v) 出发下一次穿过 0 的时刻：x = e^{−ζωt}·(u·cos qt + B·sin qt)，B = (v + ζωu)/q，
/// 零点 qt ≡ atan2(−u, B) (mod π)。从 0 出发的那个零点是起点自己，取下一个
fn cross_zero(u: f32, v: f32, w: f32, z: f32) -> f32 {
    let q = w * (1.0 - z * z).sqrt();
    let th = (-u).atan2((v + z * w * u) / q).rem_euclid(std::f32::consts::PI);
    (if th < 1e-5 { std::f32::consts::PI } else { th }) / q
}

#[cfg(test)]
mod tests {
    use super::{cross_zero, Rebound, order_for, past_target, peak_time, respond, respond3, unseen_zeta, Damping, SMOOTH_RATIO, UNSEEN};

    #[test]
    fn order_picks_damping_and_scales_omega_only_for_third() {
        assert_eq!(order_for(true, 26.0), (Damping::Smooth, 26.0 * SMOOTH_RATIO));
        assert_eq!(order_for(false, 26.0), (Damping::Critical, 26.0));
    }


    /// f64 的教科书解：欠阻尼 / 临界 / 过阻尼各一套。f64 里 ζ 离 1 再近相消也只丢到 1e-10 量级，够当 f32 的参照
    fn reference(d: f64, v: f64, w: f64, z: f64, t: f64) -> (f64, f64) {
        if z == 1.0 {
            let (c, e) = (v + w * d, (-w * t).exp());
            ((d + c * t) * e, (v - w * c * t) * e)
        } else if z < 1.0 {
            let wd = w * (1.0 - z * z).sqrt();
            let e = (-z * w * t).exp();
            let (s, co) = (wd * t).sin_cos();
            let b = (v + z * w * d) / wd;
            (
                e * (d * co + b * s),
                e * (-z * w * (d * co + b * s) + wd * (-d * s + b * co)),
            )
        } else {
            let s = w * (z * z - 1.0).sqrt();
            let (r1, r2) = (-z * w + s, -z * w - s);
            let c1 = (v - r2 * d) / (r1 - r2);
            let c2 = d - c1;
            let (e1, e2) = ((r1 * t).exp(), (r2 * t).exp());
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        }
    }

    const ZETAS: [f32; 15] = [
        0.05, 0.5, 0.68, 0.88, 0.999, 0.9995, 0.99999, 1.0, 1.000_001, 1.0005, 1.0011, 1.01, 1.5,
        2.83, 50.0,
    ];

    #[test]
    fn respond_matches_reference_on_both_sides_of_critical() {
        for z in ZETAS {
            for w in [4.941_f32, 14.0, 26.0, 40.0] {
                for dt in [1.0_f32 / 240.0, 1.0 / 144.0, 1.0 / 60.0, 1.0 / 15.0, 0.5] {
                    for (d, v) in [
                        (100.0_f32, 0.0_f32),
                        (0.0, 1000.0),
                        (-50.0, 3000.0),
                        (1.0, -10.0),
                    ] {
                        let (x, nv) = respond(d, v, w, z, dt);
                        let (rx, rv) = reference(d.into(), v.into(), w.into(), z.into(), dt.into());
                        // 量纲：位置按初始位移与这一步能走的距离取大，速度按初始速度与 ω·位移 取大
                        let ps = f64::from(d.abs().max(v.abs() * dt));
                        let vs = f64::from(v.abs().max(w * d.abs()));
                        assert!(
                            (f64::from(x) - rx).abs() <= 2e-6 * ps,
                            "ζ={z} ω={w} dt={dt} d={d} v={v}: x {x} vs {rx}"
                        );
                        assert!(
                            (f64::from(nv) - rv).abs() <= 2e-6 * vs,
                            "ζ={z} ω={w} dt={dt} d={d} v={v}: v {nv} vs {rv}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn peak_time_is_where_velocity_turns() {
        for z in [1.0_f32, 1.000_001, 1.0005, 1.01, 2.83] {
            for w in [4.941_f32, 11.0, 30.0] {
                for (d, v) in [(0.0_f32, 800.0_f32), (12.0, 300.0), (-2.0, 2000.0)] {
                    let t = peak_time(d, v, w, z)
                        .unwrap_or_else(|| panic!("ζ={z} ω={w} d={d} v={v}: 没有峰值"));
                    let (x, nv) = respond(d, v, w, z, t);
                    assert!(
                        nv.abs() < 1e-3 * v,
                        "ζ={z} ω={w} d={d} v={v}: 峰值处速度 {nv}"
                    );
                    for k in [0.97_f32, 1.03] {
                        assert!(
                            respond(d, v, w, z, t * k).0 <= x + 1e-4,
                            "ζ={z} ω={w} d={d} v={v}: t*={t} 不是最高点"
                        );
                    }
                }
            }
        }
        // 已经朝目标回走、或停着不动：没有外冲的峰值
        assert_eq!(peak_time(10.0, -50.0, 11.0, 1.0), None);
        assert_eq!(peak_time(10.0, -50.0, 4.941, 2.83), None);
        assert_eq!(peak_time(10.0, 0.0, 4.941, 2.83), Some(0.0));
    }

    /// 三阶的闭式解与逐小步数值积分一致：x‴ = −3ωx″ − 3ω²x′ − ω³x
    #[test]
    fn respond3_matches_integration() {
        for (d, v, a) in [(100.0_f64, 0.0, 0.0), (0.0, 1000.0, 0.0), (-50.0, 3000.0, -20000.0), (24.0, -100.0, 5000.0)] {
            for w in [13.6_f64, 29.9, 32.9] {
                let (mut x, mut xv, mut xa) = (d, v, a);
                let h = 1e-6;
                for _ in 0..(0.1 / h) as usize {
                    // 半隐式的小步：步长 1µs 时误差远小于 f32 的精度
                    let j = -3.0 * w * xa - 3.0 * w * w * xv - w * w * w * x;
                    xa += j * h;
                    xv += xa * h;
                    x += xv * h;
                }
                let (rx, rv, ra) = respond3(d as f32, v as f32, a as f32, w as f32, 0.1);
                let scale = d.abs().max(v.abs() * 0.1).max(a.abs() * 0.01).max(1.0);
                assert!((f64::from(rx) - x).abs() < 1e-3 * scale, "ω={w} ({d},{v},{a}): x {rx} vs {x}");
                assert!((f64::from(rv) - xv).abs() < 1e-3 * scale * w, "ω={w}: v {rv} vs {xv}");
                assert!((f64::from(ra) - xa).abs() < 2e-3 * scale * w * w, "ω={w}: a {ra} vs {xa}");
            }
        }
    }

    /// 看不出来的过冲：按此刻的速度二分出的 ζ 冲过目标恰好不超过 ¼px，比临界阻尼停得早
    #[test]
    fn unseen_zeta_overshoots_less_than_a_quarter_pixel() {
        for (d, v) in [(-60.0_f32, 0.0_f32), (-600.0, 0.0), (-60.0, 800.0), (-60.0, 1500.0), (-60.0, -400.0), (30.0, 0.0)] {
            let z = unseen_zeta(d, v, 24.0, UNSEEN);
            let past = past_target(d, v, 24.0, z);
            assert!(past <= UNSEEN + 1e-3, "d={d} v={v}: ζ={z} 冲过 {past}");
            if z < 1.0 && z > 0.5 {
                assert!(past > UNSEEN * 0.9, "d={d} v={v}: ζ={z} 还可以再小（{past}）");
            }
            // 逐帧走一遍：越过目标的最远处与闭式一致
            let (mut x, mut xv) = (d, v);
            let mut far = 0.0_f32;
            for _ in 0..1200 {
                (x, xv) = respond(x, xv, 24.0, z, 1.0 / 1200.0);
                far = far.max(x * -d.signum());
            }
            assert!((far - past).abs() < 0.02, "d={d} v={v}: 逐帧 {far} vs 闭式 {past}");
        }
        // 从静止出发的闭式 ζ = L/√(π² + L²)
        let l = (60.0_f32 / UNSEEN).ln();
        assert!((unseen_zeta(-60.0, 0.0, 24.0, UNSEEN) - l / (std::f32::consts::PI.powi(2) + l * l).sqrt()).abs() < 2e-3);
        assert_eq!(unseen_zeta(-0.5, 0.0, 24.0, UNSEEN), 1.0, "不到四格的照旧临界");
    }

    const SOFT: (f32, f32) = (30.0, 0.24);
    const HARD: (f32, f32) = (62.0, 0.42);

    #[test]
    fn rebound_crossings_land_on_zero() {
        for &(u, v, hard) in &[(20.0, 0.0, true), (0.0, -500.0, false), (0.0, 300.0, true), (-5.0, -100.0, false), (3.0, 400.0, true)] {
            let (w, z) = if hard { HARD } else { SOFT };
            let tau = cross_zero(u, v, w, z);
            assert!(tau > 0.0 && tau < 1.0, "{u} {v}: {tau}");
            assert!(respond(u, v, w, z, tau).0.abs() < 1e-3, "{u} {v}");
            let side = if u != 0.0 { u.signum() } else { v.signum() };
            for i in 1..20 {
                let y = respond(u, v, w, z, tau * i as f32 / 20.0).0;
                assert!(y == 0.0 || y.signum() == side, "{u} {v}: {i}/20 处 {y}");
            }
        }
    }

    /// 从墙外 20 松手、从墙里 -80 以 0 速度出发：都来回撞几下，一下比一下小，连续，最后停在墙上
    #[test]
    fn rebound_bounces_smaller_and_settles() {
        for (u0, t0) in [(20.0, 10.0), (-80.0, 3.0)] {
            let r = Rebound::new(u0, 0.0, t0, SOFT, HARD, 0.3).expect("要动");
            assert!(r.end() - t0 < 1.6, "停得太慢：{}s", r.end() - t0);
            let (mut peaks, mut peak, mut side, mut last) = (vec![], 0.0f32, u0.signum(), u0);
            let mut t = t0;
            while t < r.end() {
                let x = r.at(t).0;
                assert!((x - last).abs() < 2.0, "{t}: {last} → {x}");
                if x != 0.0 && x.signum() != side {
                    peaks.push(peak);
                    (peak, side) = (0.0, x.signum());
                }
                (peak, last) = (peak.max(x.abs()), x);
                t += 0.0005;
            }
            assert!(peaks.len() >= 3, "{peaks:?}");
            assert!(peaks.windows(2).all(|p| p[1] < p[0]), "一下比一下小：{peaks:?}");
            assert_eq!(r.at(r.end() + 0.01), (0.0, 0.0));
        }
        assert!(Rebound::new(0.0, 0.0, 0.0, SOFT, HARD, 0.3).is_none());
    }
}
