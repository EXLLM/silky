//! 动作（.motion3.json）、动作的淡入淡出切换、自动眨眼。
//!
//! 每条曲线采样成逐帧的值（部件不透明度的曲线交给 switch.rs 的 PartSwitch 切换部件）。播放时按帧插值写参数，
//! 权重随淡入淡出变化：新动作开始时正在播的动作开始淡出，两者交叉过渡

use serde_json::Value;

use crate::rig::{Id, Rig};

/// 单个动作文件的大小上限
pub(crate) const MAX_MOTION_BYTES: usize = 16 << 20;
/// 淡入淡出时长的上限（秒）
const MAX_FADE: f32 = 60.0;
/// 一个动作的曲线条数上限：实际的动作每个参数一条，几百条。同一个参数写上一百万行时每帧都要逐条写一遍
const MAX_CURVES: usize = 4096;
/// 帧率的范围：太大太小都会让时长、速度差算出无穷大
const FPS_RANGE: (f32, f32) = (0.1, 1000.0);
/// 曲线上的值的范围（写进参数时还要按参数的范围夹）。接近 f32 上限的值相减就是无穷大，再乘 0 得 NaN，
/// 写进参数之后不会自己消失，物理也跟着永远算不出数
const MAX_CURVE_VALUE: f32 = 1e6;
/// .motion3.json 的曲线按这个帧率采样成逐帧的值（播放时帧间线性插值）
const SAMPLE_FPS: f32 = 60.0;
/// .motion3.json 采样后的总个数上限（全部曲线加起来），超过就降低采样的帧率
const MAX_SAMPLES: usize = 1 << 22;
/// .motion3.json 的时长上限（秒）
const MAX_DURATION: f32 = 3600.0;
/// 同时在播（含淡出中）的动作数上限：极短的动作配很长的淡出时，每帧都接上一个新的，旧的又迟迟不走
const MAX_ENTRIES: usize = 32;
/// 首尾相接的动作从头再播时，接缝处参数的位置连续、速度却常常突变（作者在开头做了缓入，结尾还在动）：
/// 接缝之后这么多秒里叠加一个逐渐消失的偏移，参数先按结尾的速度接着走一点再平滑地并回去
const SEAM_BLEND: f32 = 0.5;
/// 每条曲线首尾两帧相差不超过参数量程的这个比例，才算首尾相接
const SEAM_MATCH: f32 = 0.01;

#[derive(Clone, Copy, Debug)]
enum Target {
    Param(usize),
    Visible(Id),
}

#[derive(Clone, Debug)]
struct Curve {
    target: Target,
    values: Vec<f32>,
    /// 接缝处的速度差（结尾的速度 − 开头的速度，每秒）
    kink: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct Motion {
    curves: Vec<Curve>,
    fps: f32,
    duration: f32,
    pub(crate) fade_in: f32,
    pub(crate) fade_out: f32,
    looped: bool,
    /// 每条曲线首尾两帧都一样：可以原地从头接着播
    seamless: bool,
}

impl Motion {
    /// 曲线都读好之后：时长、能不能原地从头接着播、接缝处的速度差
    fn finish(&mut self, rig: &Rig) {
        let m = self;
        let frames = m.curves.iter().map(|c| c.values.len()).max().unwrap_or(0);
        m.duration = if frames > 1 { (frames - 1) as f32 / m.fps } else { 0.0 };
        // 空的循环动作永远不算播完，待机动作就再也接不上了
        m.looped &= m.duration > 0.0;
        let fps = m.fps;
        m.seamless = m.duration > 0.0
            && m.curves.iter().all(|c| {
                let tol = match c.target {
                    Target::Param(p) => (rig.params[p].max - rig.params[p].min).abs() * SEAM_MATCH,
                    Target::Visible(_) => 0.0,
                };
                (c.values[c.values.len() - 1] - c.values[0]).abs() <= tol
            });
        for c in &mut m.curves {
            let v = &c.values;
            let n = v.len();
            // 比整个动作短的曲线停在最后一个值上，结尾速度为 0
            let end = if n == frames && n >= 2 { (v[n - 1] - v[n - 2]) * fps } else { 0.0 };
            let start = if n >= 2 { (v[1] - v[0]) * fps } else { 0.0 };
            c.kink = end - start;
        }
    }

    /// 解析 .motion3.json：每条曲线是一串分段（线性、贝塞尔、阶梯、反阶梯），
    /// 按 SAMPLE_FPS 采样成逐帧的值。Target 为 Model 的曲线（眨眼、口型的权重）不用
    pub(crate) fn parse3(v: &Value, rig: &mut Rig) -> Self {
        let meta = v.get("Meta").unwrap_or(&Value::Null);
        let num = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64).map(|x| x as f32).filter(|x| x.is_finite());
        let restricted = meta.get("AreBeziersRestricted").and_then(Value::as_bool).unwrap_or(false);
        let mut m = Motion { curves: Vec::new(), fps: SAMPLE_FPS, duration: 0.0, fade_in: 1.0, fade_out: 1.0, looped: false, seamless: false };
        if let Some(s) = num(meta, "FadeInTime").filter(|s| *s >= 0.0) {
            m.fade_in = s.min(MAX_FADE);
        }
        if let Some(s) = num(meta, "FadeOutTime").filter(|s| *s >= 0.0) {
            m.fade_out = s.min(MAX_FADE);
        }
        let mut curves = Vec::new();
        for c in v.get("Curves").and_then(Value::as_array).into_iter().flatten().take(MAX_CURVES) {
            let Some(id) = c.get("Id").and_then(Value::as_str) else { continue };
            let target = match c.get("Target").and_then(Value::as_str) {
                Some("Parameter") => match rig.param(id) {
                    Some(i) => Target::Param(i),
                    None => continue,
                },
                Some("PartOpacity") => Target::Visible(rig.ids.get(id)),
                _ => continue,
            };
            // 读的时候就夹住：接近 f32 上限的两个值相减是无穷大，采样时再乘 0 就是 NaN
            let seg: Vec<f32> = c.get("Segments").and_then(Value::as_array).into_iter().flatten().map(|x| x.as_f64().map_or(f32::NAN, |x| (x as f32).clamp(-MAX_CURVE_VALUE, MAX_CURVE_VALUE))).collect();
            if let Some(curve) = Segments::parse(&seg, restricted) {
                curves.push((target, curve));
            }
        }
        // 时长：Meta 里写的，没写就是最后一个点
        let end = curves.iter().map(|(_, c)| c.end()).fold(0.0f32, f32::max);
        let duration = num(meta, "Duration").filter(|d| *d > 0.0).unwrap_or(end).min(MAX_DURATION);
        // 采样的总量有上限：几百条曲线乘上很长的时长，逐帧存下来能有几百 MB
        let mut fps = SAMPLE_FPS;
        while duration * fps * curves.len() as f32 > MAX_SAMPLES as f32 && fps > 1.0 {
            fps *= 0.5;
        }
        let frames = (duration * fps).ceil().max(0.0) as usize + 1;
        if frames > 1 {
            m.fps = ((frames - 1) as f32 / duration).clamp(FPS_RANGE.0, FPS_RANGE.1);
        }
        for (target, c) in curves {
            let values = (0..frames).map(|k| c.eval(k as f32 / m.fps).clamp(-MAX_CURVE_VALUE, MAX_CURVE_VALUE)).collect();
            m.curves.push(Curve { target, values, kink: 0.0 });
        }
        m.finish(rig);
        m
    }

    /// 在 t 秒处以 weight 的权重写入参数。seam 为离上一次从头接着播过了多久（没有接过为 None）
    fn apply(&self, t: f32, weight: f32, out: &mut Output, seam: Option<f32>) {
        // 只有一帧的动作（摆一个姿势、切换部件）时长是 0，那一帧照样要写：参数留在 saved 里、部件切换留在 Puppet 里
        let t = if self.looped { t % self.duration } else { t.min(self.duration) };
        let frame = t * self.fps;
        let i0 = frame as usize;
        let f = frame - i0 as f32;
        // 接缝后的偏移 s·(1 − s/T)²：起点为 0、起点的速度正好补上速度差，到 T 时偏移与速度都回到 0
        let bend = seam.filter(|s| *s < SEAM_BLEND).map_or(0.0, |s| s * (1.0 - s / SEAM_BLEND).powi(2));
        for c in &self.curves {
            let n = c.values.len();
            match c.target {
                Target::Param(p) => {
                    let v = if i0 + 1 < n {
                        c.values[i0] + (c.values[i0 + 1] - c.values[i0]) * f
                    } else {
                        c.values[i0.min(n - 1)]
                    };
                    out.blend(p, v + c.kink * bend, weight);
                }
                // 部件开关只看是不是 0，不插值（与官方相同）：插值的话 0→1 提前一帧打开，接缝的偏移还会把 0 推成非 0
                Target::Visible(part) => out.visible.push((part, c.values[i0.min(n - 1)])),
            }
        }
    }
}

/// .motion3.json 的一条曲线：起点之后的一串分段，每段的终点是下一段的起点
struct Segments {
    start: (f32, f32),
    segs: Vec<Seg>,
    /// 贝塞尔曲线的控制点受限（不超出两端的时间）：按时间的比例直接当参数取点（官方也这样近似）
    restricted: bool,
}

enum Seg {
    Linear((f32, f32)),
    Bezier((f32, f32), (f32, f32), (f32, f32)),
    /// 停在起点的值，到终点才跳过去
    Stepped((f32, f32)),
    /// 一开始就跳到终点的值
    InverseStepped((f32, f32)),
}

impl Seg {
    fn end(&self) -> (f32, f32) {
        match *self {
            Seg::Linear(p) | Seg::Stepped(p) | Seg::InverseStepped(p) | Seg::Bezier(_, _, p) => p,
        }
    }
}

impl Segments {
    fn parse(s: &[f32], restricted: bool) -> Option<Self> {
        if s.len() < 2 || s.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let pt = |i: usize| Some((*s.get(i)?, *s.get(i + 1)?));
        let mut segs = Vec::new();
        let mut i = 2;
        while i < s.len() {
            let (seg, step) = match s[i] as i32 {
                0 => (Seg::Linear(pt(i + 1)?), 3),
                1 => (Seg::Bezier(pt(i + 1)?, pt(i + 3)?, pt(i + 5)?), 7),
                2 => (Seg::Stepped(pt(i + 1)?), 3),
                3 => (Seg::InverseStepped(pt(i + 1)?), 3),
                _ => return None,
            };
            segs.push(seg);
            i += step;
        }
        Some(Self { start: (s[0], s[1]), segs, restricted })
    }

    fn end(&self) -> f32 {
        self.segs.last().map_or(self.start.0, |s| s.end().0)
    }

    /// t 秒处的值：落在终点比 t 晚的第一段里；所有段之后停在最后一个点上
    fn eval(&self, t: f32) -> f32 {
        let mut from = self.start;
        for seg in &self.segs {
            let to = seg.end();
            if to.0 > t {
                let k = |a: f32, b: f32| if b > a { ((t - a) / (b - a)).clamp(0.0, 1.0) } else { 1.0 };
                return match *seg {
                    Seg::Linear(p) => from.1 + (p.1 - from.1) * k(from.0, p.0),
                    Seg::Stepped(_) => from.1,
                    Seg::InverseStepped(p) => p.1,
                    Seg::Bezier(c1, c2, p) => {
                        let at = |u: f32, a: f32, b: f32, c: f32, d: f32| {
                            let v = 1.0 - u;
                            v * v * v * a + 3.0 * v * v * u * b + 3.0 * v * u * u * c + u * u * u * d
                        };
                        let u = if self.restricted {
                            k(from.0, p.0)
                        } else {
                            // 控制点可以超出两端的时间：按时间二分出曲线参数（时间随参数单调时就是精确解）
                            let (mut lo, mut hi) = (0.0f32, 1.0f32);
                            for _ in 0..24 {
                                let mid = 0.5 * (lo + hi);
                                if at(mid, from.0, c1.0, c2.0, p.0) < t { lo = mid } else { hi = mid }
                            }
                            0.5 * (lo + hi)
                        };
                        at(u, from.1, c1.1, c2.1, p.1)
                    }
                };
            }
            from = to;
        }
        from.1
    }
}

/// 动作写参数的去处
pub(crate) struct Output<'a> {
    pub(crate) params: &'a mut [f32],
    pub(crate) min: &'a [f32],
    pub(crate) max: &'a [f32],
    pub(crate) visible: &'a mut Vec<(Id, f32)>,
}

impl Output<'_> {
    pub(crate) fn blend(&mut self, p: usize, v: f32, weight: f32) {
        if weight <= 0.0 {
            return;
        }
        let cur = self.params[p];
        let v = if weight >= 1.0 { v } else { cur * (1.0 - weight) + v * weight };
        self.params[p] = v.clamp(self.min[p], self.max[p]);
    }
}

fn ease(x: f32) -> f32 {
    if x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        0.5 - 0.5 * (x * std::f32::consts::PI).cos()
    }
}

struct Entry {
    motion: usize,
    elapsed: f32,
    fade_in: f32,
    fade_out: f32,
    /// 开始淡出时定下的结束时刻（相对 elapsed）
    end: Option<f32>,
    /// 播到头时原地从头接着播（见 Player::repeat）
    again: bool,
    /// 已经从头接着播过：elapsed 即离接缝的时间
    seamed: bool,
}

/// 正在播放的动作：新动作开始时，正在播的都开始淡出
#[derive(Default)]
pub(crate) struct Player {
    entries: Vec<Entry>,
    /// 播过动作了
    used: bool,
}

impl Player {
    /// 开始播一个动作。第一个动作直接到位，不从默认姿势淡入：淡入期间头部等参数被一路拽过去，物理一开场就猛甩
    pub(crate) fn start(&mut self, motion: usize, m: &Motion) {
        for e in &mut self.entries {
            let end = e.elapsed + e.fade_out;
            e.end = Some(e.end.map_or(end, |x| x.min(end)));
            // 淡出中的不再从头接着播（结束时刻按 elapsed 算，回绕会让它重新显形）
            e.again = false;
        }
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.remove(0);
        }
        let fade_in = if std::mem::replace(&mut self.used, true) { m.fade_in } else { 0.0 };
        self.entries.push(Entry { motion, elapsed: 0.0, fade_in, fade_out: m.fade_out, end: None, again: false, seamed: false });
    }

    /// 接下来要播的正是在播的这个，且它首尾相接、已经完全淡入：不另起一个交叉过渡（两段对不齐的动作叠在一起，
    /// 参数被额外地拽一把），播到头时原地从头接着播。返回是否这样接上了
    pub(crate) fn repeat(&mut self, motion: usize, motions: &[Motion]) -> bool {
        match self.entries.last_mut() {
            Some(e) if e.motion == motion && e.end.is_none() && e.elapsed >= e.fade_in && motions[motion].seamless => {
                e.again = true;
                true
            }
            _ => false,
        }
    }

    /// 该接上下一个动作了：没有在播的，或者最新的那个快播完了（剩下的不超过它的淡出时长）。
    /// 提前接上，新旧两个动作交叉过渡；等播完才接的话参数先停在最后一帧、再从静止淡入新动作，
    /// 动作在接缝处骤停一下（待机动作每轮一次的抽动）。至多提前到动作的一半，过短的动作不会一帧接一个
    pub(crate) fn wants_next(&self, motions: &[Motion]) -> bool {
        let Some(e) = self.entries.last() else { return true };
        let m = &motions[e.motion];
        e.end.is_none() && !e.again && !m.looped && m.duration - e.elapsed <= e.fade_out.min(m.duration * 0.5)
    }

    /// 推进 dt 秒并写参数
    pub(crate) fn update(&mut self, motions: &[Motion], dt: f32, out: &mut Output) {
        self.entries.retain_mut(|e| {
            e.elapsed += dt;
            let m = &motions[e.motion];
            // 循环的动作没有尽头：elapsed 留在两轮之内，播上几天 f32 也不丢精度。淡入完之前不折返，淡出按 elapsed 算结束时刻
            if m.looped && e.end.is_none() && e.elapsed >= e.fade_in && e.elapsed >= m.duration * 2.0 {
                e.fade_in = 0.0;
                e.elapsed = m.duration + e.elapsed % m.duration;
            }
            if e.again && e.elapsed >= m.duration {
                // 已经完全淡入，从头接着播时不再淡入
                e.elapsed -= m.duration;
                (e.again, e.seamed, e.fade_in) = (false, true, 0.0);
            }
            let seam = if m.looped { (e.elapsed >= m.duration).then(|| e.elapsed % m.duration) } else { e.seamed.then_some(e.elapsed) };
            let fade_in = if e.fade_in > 0.0 { ease(e.elapsed / e.fade_in) } else { 1.0 };
            let (fade_out, gone) = match e.end {
                Some(end) if e.fade_out > 0.0 => {
                    let left = (end - e.elapsed) / e.fade_out;
                    (ease(left), left <= 0.0)
                }
                Some(end) => (1.0, e.elapsed >= end),
                None => (1.0, false),
            };
            m.apply(e.elapsed, (fade_in * fade_out).clamp(0.0, 1.0), out, seam);
            // 淡出中的播完了也留到淡出结束（停在最后一帧），权重不会从半途直接掉到 0
            !gone && (m.looped || e.end.is_some() || e.elapsed <= m.duration)
        });
    }
}

/// 自动眨眼：每隔几秒闭眼再睁开。乘在动作给出的睁眼程度上，动作里的闭眼照样生效
pub(crate) struct Blink {
    eyes: Vec<usize>,
    /// 当前阶段已过的秒数与阶段（0 等待 1 闭眼中 2 闭着 3 睁眼中）
    t: f32,
    phase: u8,
    next: f32,
    seed: u32,
}

const BLINK_CLOSING: f32 = 0.1;
const BLINK_CLOSED: f32 = 0.05;
const BLINK_OPENING: f32 = 0.15;

impl Blink {
    /// eyes 为睁眼程度的参数
    pub(crate) fn new(eyes: Vec<usize>, seed: u32) -> Self {
        let mut b = Self { eyes, t: 0.0, phase: 0, next: 0.0, seed: seed | 1 };
        b.next = 1.0 + b.rand() * 3.0;
        b
    }

    fn rand(&mut self) -> f32 {
        // xorshift：只用于眨眼间隔
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed >> 8) as f32 / (1u32 << 24) as f32
    }

    pub(crate) fn update(&mut self, dt: f32, params: &mut [f32], min: &[f32]) {
        self.t += dt;
        let open = match self.phase {
            0 => {
                if self.t >= self.next {
                    self.phase = 1;
                    self.t = 0.0;
                }
                1.0
            }
            1 => {
                let v = 1.0 - self.t / BLINK_CLOSING;
                if v <= 0.0 {
                    self.phase = 2;
                    self.t = 0.0;
                }
                v.max(0.0)
            }
            2 => {
                if self.t >= BLINK_CLOSED {
                    self.phase = 3;
                    self.t = 0.0;
                }
                0.0
            }
            _ => {
                let v = self.t / BLINK_OPENING;
                if v >= 1.0 {
                    self.phase = 0;
                    self.t = 0.0;
                    self.next = 2.5 + self.rand() * 4.0;
                }
                v.min(1.0)
            }
        };
        for &p in &self.eyes {
            params[p] = (params[p] * open).max(min[p]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_keep_a_bounded_number_of_entries() {
        let m = Motion { curves: Vec::new(), fps: 30.0, duration: 0.0, fade_in: 0.0, fade_out: 1e9, looped: false, seamless: false };
        let mut p = Player::default();
        for _ in 0..1000 {
            p.start(0, &m);
        }
        assert_eq!(p.entries.len(), MAX_ENTRIES);
    }

    fn test_rig(params: &[(&str, f32, f32)]) -> Rig {
        Rig::for_test(params, &[])
    }

    /// .motion3.json：curves 为 (目标, Id, Segments)
    fn motion3(rig: &mut Rig, meta: &str, curves: &[(&str, &str, &[f32])]) -> Motion {
        let curves: Vec<String> = curves.iter().map(|(target, id, seg)| format!(r#"{{"Target":"{target}","Id":"{id}","Segments":{seg:?}}}"#)).collect();
        Motion::parse3(&serde_json::from_str(&format!(r#"{{"Version":3,"Meta":{{{meta}}},"Curves":[{}]}}"#, curves.join(","))).unwrap(), rig)
    }

    /// 循环播放（.motion3.json 的 Loop 不用：由播放的人决定）
    fn looped(mut m: Motion, rig: &Rig) -> Motion {
        m.looped = true;
        m.finish(rig);
        m
    }

    /// 极端的时长与值：写进参数的永远是有限的数（NaN 进了参数不会自己消失，物理也跟着废掉）
    #[test]
    fn extreme_motions_never_write_nan() {
        let mut rig = test_rig(&[("P", -10.0, 10.0)]);
        let cases: [(&str, &[f32]); 3] = [
            (r#""Duration":3e38"#, &[0.0, 3e38, 0.0, 1e-30, -3e38, 0.0, 2e-30, 3e38]),
            (r#""Duration":1e-30"#, &[0.0, 3e38, 0.0, 1e-30, -3e38]),
            (r#""Duration":0.1"#, &[0.0, 3e38, 0.0, 0.03, -3e38, 0.0, 0.06, 3e38, 0.0, 0.1, -3e38]),
        ];
        for (meta, seg) in cases {
            let m = looped(motion3(&mut rig, meta, &[("Parameter", "P", seg)]), &rig);
            assert!(m.duration.is_finite() && m.curves[0].kink.is_finite(), "{meta}");
            let motions = [m];
            let mut p = Player::default();
            p.start(0, &motions[0]);
            let (mut params, mut visible) = ([0f32], Vec::new());
            for _ in 0..200 {
                if p.wants_next(&motions) && !p.repeat(0, &motions) {
                    p.start(0, &motions[0]);
                }
                let mut out = Output { params: &mut params, min: &[-10.0], max: &[10.0], visible: &mut visible };
                p.update(&motions, 0.017, &mut out);
                assert!(params[0].is_finite(), "{meta}");
            }
        }
    }

    /// 重复的曲线不能无限堆
    #[test]
    fn curve_count_is_limited() {
        let mut rig = test_rig(&[("P", 0.0, 1.0)]);
        let seg: &[f32] = &[0.0, 0.0, 0.0, 1.0, 1.0];
        let m = motion3(&mut rig, r#""Duration":1"#, &vec![("Parameter", "P", seg); MAX_CURVES + 10]);
        assert_eq!(m.curves.len(), MAX_CURVES);
    }

    /// 循环的动作播很久：elapsed 不一直涨；空的循环动作不占着位置，待机动作接得上
    #[test]
    fn looped_motions_stay_bounded_and_empty_ones_do_not_loop() {
        let mut rig = test_rig(&[("P", 0.0, 1.0)]);
        let wave = motion3(&mut rig, r#""Duration":2"#, &[("Parameter", "P", &[0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 2.0, 0.0])]);
        let empty = motion3(&mut rig, "", &[]);
        let motions = [looped(wave, &rig), looped(empty, &rig)];
        assert!(motions[0].looped && !motions[1].looped);
        let mut p = Player::default();
        p.start(0, &motions[0]);
        let (mut params, mut visible) = ([0f32], Vec::new());
        for _ in 0..100_000 {
            let mut out = Output { params: &mut params, min: &[0.0], max: &[1.0], visible: &mut visible };
            p.update(&motions, 0.1, &mut out);
        }
        assert!(p.entries[0].elapsed <= motions[0].duration * 2.0 + 0.1, "{}", p.entries[0].elapsed);
    }

    /// 只有一个点的动作：照样写参数、切换部件（淡入为 0 时完全到位）
    #[test]
    fn single_frame_motions_are_applied() {
        let mut rig = test_rig(&[("P", 0.0, 1.0)]);
        let motions = [motion3(&mut rig, r#""FadeInTime":0"#, &[("Parameter", "P", &[0.0, 0.5]), ("PartOpacity", "A", &[0.0, 1.0])])];
        let part = rig.ids.find("A").unwrap();
        let mut p = Player::default();
        p.start(0, &motions[0]);
        let (mut params, mut visible) = ([0f32], Vec::new());
        let mut out = Output { params: &mut params, min: &[0.0], max: &[1.0], visible: &mut visible };
        p.update(&motions, 0.016, &mut out);
        assert_eq!(params[0], 0.5);
        assert_eq!(visible, [(part, 1.0)]);
    }

    /// 部件开关不插值：两帧之间停在前一帧的值上，接缝的偏移也不会把 0 推成非 0
    #[test]
    fn visibility_curves_are_not_interpolated_or_bent() {
        let mut rig = test_rig(&[("P", 0.0, 1.0)]);
        let m = motion3(&mut rig, r#""Duration":0.4"#, &[("PartOpacity", "A", &[0.0, 0.0, 2.0, 0.2, 1.0, 2.0, 0.3, 0.0, 0.0, 0.4, 0.0])]);
        let visible_at = |t: f32, seam: Option<f32>| {
            let (mut params, mut visible) = ([0f32], Vec::new());
            m.apply(t, 1.0, &mut Output { params: &mut params, min: &[0.0], max: &[1.0], visible: &mut visible }, seam);
            visible[0].1
        };
        assert_eq!(visible_at(0.19, None), 0.0, "还没到 0.2 秒");
        assert_eq!(visible_at(0.25, None), 1.0);
        assert_eq!(visible_at(0.05, Some(0.1)), 0.0, "接缝之后同样是 0");
    }

    #[test]
    fn easing_is_clamped_and_symmetric() {
        assert_eq!(ease(-1.0), 0.0);
        assert_eq!(ease(2.0), 1.0);
        assert!((ease(0.5) - 0.5).abs() < 1e-6);
    }
}
