//! 物理（physics3.json）：每条设置是一串质点（第一个跟着输入走，后面的依次用定长的绳子连着），
//! 输入参数（头部角度、身体位置等）归一化后合成为根的平移与整体的倾斜，质点受重力（随倾斜转向）、惯性与风摆动，
//! 再把某一节相对上一节的位置或角度写回输出参数（头发、衣摆、饰物的摇晃）。
//!
//! 物理数值积分：按文件里的帧率（没写就 60）固定步长推进，输入按剩余时间插值，
//! 输出在相邻两步之间插值；后面的设置能读到前面设置这一步写的输出（链式的物理）。
//! 开始时先按静止时的重力方向把各节摆好（预热稳定处理），不从一根竖直的绳子甩下来

use serde_json::Value;

use crate::rig::Rig;

/// 输入、输出的权重以 100 为满
const MAX_WEIGHT: f32 = 100.0;
/// 根的水平位移小于“归一化范围的最大值 × 这个比例”时当作 0（防抖阈值），静止时不抖
const MOVEMENT_THRESHOLD: f32 = 0.001;
/// 重力转向时绳子跟着转的比例的倒数（官方的空气阻力）
const AIR_RESISTANCE: f32 = 5.0;
/// 官方框架里 delay 的换算：每秒相当于 30 个“物理帧”
const DELAY_SCALE: f32 = 30.0;
/// 一次 update 最多补这么多秒，落后更多的丢掉
const MAX_DELTA: f32 = 5.0;
/// 一帧最多走这么多步（帧率很高的物理配上卡了一下的帧）
const MAX_STEPS: u32 = 64;
const DEFAULT_FPS: f32 = 60.0;
/// 设置、质点、输入输出的个数上限：实际的模型不过几十条设置、几百个质点
const MAX_SETTINGS: usize = 1024;
const MAX_TOTAL_ITEMS: usize = 1 << 14;
/// 配置里的数的范围：json 里的 1e300 换成 f32 是无穷大
const MAX_SETUP_VALUE: f32 = 1e6;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    X,
    Y,
    Angle,
}

#[derive(Clone)]
struct Input {
    param: usize,
    kind: Kind,
    /// weight / MAX_WEIGHT
    weight: f32,
    reflect: bool,
}

#[derive(Clone)]
struct Output {
    param: usize,
    kind: Kind,
    vertex: usize,
    scale: f32,
    weight: f32,
    reflect: bool,
}

#[derive(Clone, Copy, Default)]
struct Particle {
    pos: [f32; 2],
    last_pos: [f32; 2],
    velocity: [f32; 2],
    last_gravity: [f32; 2],
    mobility: f32,
    delay: f32,
    acceleration: f32,
    radius: f32,
}

#[derive(Clone, Copy)]
struct Range {
    min: f32,
    max: f32,
    default: f32,
}

#[derive(Clone)]
struct Setting {
    inputs: Vec<Input>,
    outputs: Vec<Output>,
    particles: Vec<Particle>,
    position: Range,
    angle: Range,
    /// 上一步、这一步各输出的值：写参数时在两者之间插值
    prev: Vec<f32>,
    cur: Vec<f32>,
}

#[derive(Clone)]
pub(crate) struct Physics3 {
    settings: Vec<Setting>,
    /// 一步的时长：文件里 Meta.Fps 的倒数（没写才是 60）。官方的积分（delay × dt × 30、每步乘一次 mobility）随步长变，
    /// 模型是照着它的帧率调的，所以步长定死、不跟着显示的帧率走；update 收任意的 dt，攒够整步就走，
    /// 输入在步与步之间插值、输出按余量插值，并不要求调用方按固定的间隔来
    step: f32,
    /// 上一步之后过了多久（不到一步）
    remain: f32,
    /// 各参数上一步时的输入值（输入在两步之间插值）
    last_input: Vec<f32>,
    scratch: Vec<f32>,
    started: bool,
}

fn num(v: &Value, key: &str, default: f32) -> f32 {
    v.get(key).and_then(Value::as_f64).map(|x| x as f32).filter(|x| x.is_finite()).map_or(default, |x| x.clamp(-MAX_SETUP_VALUE, MAX_SETUP_VALUE))
}

fn rotate([x, y]: [f32; 2], rad: f32) -> [f32; 2] {
    let (s, c) = rad.sin_cos();
    [c * x - s * y, s * x + c * y]
}

/// from 转到 to 的角度（弧度，-π..π）
fn angle_between(from: [f32; 2], to: [f32; 2]) -> f32 {
    let mut r = to[1].atan2(to[0]) - from[1].atan2(from[0]);
    while r < -std::f32::consts::PI {
        r += std::f32::consts::TAU;
    }
    while r > std::f32::consts::PI {
        r -= std::f32::consts::TAU;
    }
    r
}

fn normalize([x, y]: [f32; 2]) -> [f32; 2] {
    let len = (x * x + y * y).sqrt();
    if len > 0.0 && len.is_finite() { [x / len, y / len] } else { [0.0, 0.0] }
}

/// 参数值按它的范围映射到归一化范围：中点对着 default，两侧各自线性。reflect 为假时取反（官方的约定）
fn normalized(value: f32, min: f32, max: f32, r: Range, reflect: bool) -> f32 {
    let (lo, hi) = (min.min(max), min.max(max));
    let value = value.clamp(lo, hi);
    let (nlo, nhi) = (r.min.min(r.max), r.min.max(r.max));
    let mid = lo + (hi - lo) * 0.5;
    let d = value - mid;
    let out = if d > 0.0 && hi > mid {
        d * (nhi - r.default) / (hi - mid) + r.default
    } else if d < 0.0 && lo < mid {
        d * (nlo - r.default) / (lo - mid) + r.default
    } else {
        r.default
    };
    if reflect { out } else { -out }
}

impl Setting {
    /// 由输入参数算出根的平移与倾斜（度）
    fn drive(&self, params: &[f32], min: &[f32], max: &[f32]) -> ([f32; 2], f32) {
        let (mut t, mut angle) = ([0f32; 2], 0f32);
        for i in &self.inputs {
            let r = if i.kind == Kind::Angle { self.angle } else { self.position };
            let v = normalized(params[i.param], min[i.param], max[i.param], r, i.reflect) * i.weight;
            match i.kind {
                Kind::X => t[0] += v,
                Kind::Y => t[1] += v,
                Kind::Angle => angle += v,
            }
        }
        (rotate(t, (-angle).to_radians()), angle)
    }

    /// 走一步（官方的 UpdateParticles）
    fn advance(&mut self, root: [f32; 2], angle: f32, dt: f32) {
        let threshold = MOVEMENT_THRESHOLD * self.position.max;
        let gravity = normalize({
            let (s, c) = angle.to_radians().sin_cos();
            [s, c]
        });
        let Some(first) = self.particles.first_mut() else { return };
        first.pos = root;
        for i in 1..self.particles.len() {
            let prev = self.particles[i - 1].pos;
            let p = &mut self.particles[i];
            let force = [gravity[0] * p.acceleration, gravity[1] * p.acceleration];
            p.last_pos = p.pos;
            let delay = p.delay * dt * DELAY_SCALE;
            let dir = rotate([p.pos[0] - prev[0], p.pos[1] - prev[1]], angle_between(p.last_gravity, gravity) / AIR_RESISTANCE);
            let moved = [prev[0] + dir[0] + p.velocity[0] * delay + force[0] * delay * delay, prev[1] + dir[1] + p.velocity[1] * delay + force[1] * delay * delay];
            let n = normalize([moved[0] - prev[0], moved[1] - prev[1]]);
            p.pos = [prev[0] + n[0] * p.radius, prev[1] + n[1] * p.radius];
            if p.pos[0].abs() < threshold {
                p.pos[0] = 0.0;
            }
            if delay != 0.0 {
                p.velocity = [(p.pos[0] - p.last_pos[0]) / delay * p.mobility, (p.pos[1] - p.last_pos[1]) / delay * p.mobility];
            }
            p.last_gravity = gravity;
        }
    }

    /// 静止时的样子：每节都顺着重力（随倾斜转向）垂下，速度为 0
    fn settle(&mut self, root: [f32; 2], angle: f32) {
        let gravity = normalize({
            let (s, c) = angle.to_radians().sin_cos();
            [s, c]
        });
        let Some(first) = self.particles.first_mut() else { return };
        first.pos = root;
        first.last_pos = root;
        first.last_gravity = gravity;
        for i in 1..self.particles.len() {
            let prev = self.particles[i - 1].pos;
            let p = &mut self.particles[i];
            let dir = if p.acceleration < 0.0 { [-gravity[0], -gravity[1]] } else { gravity };
            p.pos = [prev[0] + dir[0] * p.radius, prev[1] + dir[1] * p.radius];
            p.last_pos = p.pos;
            p.velocity = [0.0; 2];
            p.last_gravity = gravity;
        }
    }

    /// 各输出此刻的值（官方的 GetOutput*：平移取这一节相对上一节的位置，角度取这一节相对上一节的转向）
    fn measure(&mut self) {
        for (k, o) in self.outputs.iter().enumerate() {
            let ps = &self.particles;
            let v = if o.vertex >= 1 && o.vertex < ps.len() {
                let d = [ps[o.vertex].pos[0] - ps[o.vertex - 1].pos[0], ps[o.vertex].pos[1] - ps[o.vertex - 1].pos[1]];
                let raw = match o.kind {
                    Kind::X => d[0],
                    Kind::Y => d[1],
                    Kind::Angle => {
                        let parent = if o.vertex >= 2 { [ps[o.vertex - 1].pos[0] - ps[o.vertex - 2].pos[0], ps[o.vertex - 1].pos[1] - ps[o.vertex - 2].pos[1]] } else { [0.0, 1.0] };
                        angle_between(parent, d)
                    }
                };
                if o.reflect { -raw } else { raw }
            } else {
                0.0
            };
            self.cur[k] = if v.is_finite() { v } else { 0.0 };
        }
    }
}

/// 输出写进参数：乘上比例、夹到参数范围，再按权重与原值混合
fn write(param: &mut f32, value: f32, o: &Output, min: f32, max: f32) {
    let v = (value * o.scale).clamp(min, max);
    if !v.is_finite() {
        return;
    }
    *param = if o.weight >= 1.0 { v } else { *param * (1.0 - o.weight) + v * o.weight };
}

impl Physics3 {
    pub(crate) fn parse(json: &Value, rig: &Rig) -> Self {
        let fps = json.get("Meta").map_or(0.0, |m| num(m, "Fps", 0.0));
        let step = 1.0 / if fps > 0.0 { fps.clamp(1.0, 240.0) } else { DEFAULT_FPS };
        let mut left = MAX_TOTAL_ITEMS;
        let mut settings = Vec::new();
        let param = |v: &Value, key: &str| v.get(key).and_then(|t| t.get("Id")).and_then(Value::as_str).and_then(|id| rig.param(id));
        let kind = |v: &Value| match v.get("Type").and_then(Value::as_str) {
            Some("X") => Some(Kind::X),
            Some("Y") => Some(Kind::Y),
            Some("Angle") => Some(Kind::Angle),
            _ => None,
        };
        let flag = |v: &Value, key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
        for s in json.get("PhysicsSettings").and_then(Value::as_array).into_iter().flatten().take(MAX_SETTINGS) {
            let list = |key: &str| s.get(key).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            let (ins, outs, verts) = (list("Input"), list("Output"), list("Vertices"));
            let n = ins.len() + outs.len() + verts.len();
            let Some(rest) = left.checked_sub(n) else { break };
            left = rest;
            let inputs = ins.iter().filter_map(|i| Some(Input { param: param(i, "Source")?, kind: kind(i)?, weight: num(i, "Weight", 0.0) / MAX_WEIGHT, reflect: flag(i, "Reflect") })).collect();
            let outputs: Vec<Output> = outs
                .iter()
                .filter_map(|o| {
                    let vertex = o.get("VertexIndex").and_then(Value::as_u64).map_or(0, |v| v.min(usize::MAX as u64) as usize);
                    Some(Output { param: param(o, "Destination")?, kind: kind(o)?, vertex, scale: num(o, "Scale", 1.0), weight: (num(o, "Weight", 0.0) / MAX_WEIGHT).max(0.0), reflect: flag(o, "Reflect") })
                })
                .collect();
            let particles = verts
                .iter()
                .map(|v| Particle {
                    mobility: num(v, "Mobility", 1.0),
                    delay: num(v, "Delay", 1.0),
                    acceleration: num(v, "Acceleration", 1.0),
                    radius: num(v, "Radius", 0.0),
                    last_gravity: [0.0, 1.0],
                    ..Particle::default()
                })
                .collect();
            let norm = s.get("Normalization").unwrap_or(&Value::Null);
            let range = |key: &str, d: Range| {
                let r = norm.get(key).unwrap_or(&Value::Null);
                Range { min: num(r, "Minimum", d.min), max: num(r, "Maximum", d.max), default: num(r, "Default", d.default) }
            };
            let n_out = outputs.len();
            settings.push(Setting {
                inputs,
                outputs,
                particles,
                position: range("Position", Range { min: -10.0, max: 10.0, default: 0.0 }),
                angle: range("Angle", Range { min: -10.0, max: 10.0, default: 0.0 }),
                prev: vec![0.0; n_out],
                cur: vec![0.0; n_out],
            });
        }
        Self { settings, step, remain: 0.0, last_input: Vec::new(), scratch: Vec::new(), started: false }
    }

    /// 推进 dt 秒：凑够整步就走，输入按剩余时间插值；最后按不足一步的余量插值写出输出
    pub(crate) fn update(&mut self, params: &mut [f32], min: &[f32], max: &[f32], dt: f32) {
        if !std::mem::replace(&mut self.started, true) || self.last_input.len() != params.len() {
            self.last_input = params.to_vec();
            self.scratch = params.to_vec();
            self.remain = 0.0;
            for s in &mut self.settings {
                let (root, angle) = s.drive(&self.scratch, min, max);
                s.settle(root, angle);
                s.measure();
                s.prev.clone_from(&s.cur);
                for (o, &v) in s.outputs.iter().zip(&s.cur) {
                    write(&mut self.scratch[o.param], v, o, min[o.param], max[o.param]);
                }
            }
        } else {
            self.remain = (self.remain + dt.max(0.0)).min(MAX_DELTA);
            let mut n = 0;
            while self.remain >= self.step {
                if n == MAX_STEPS {
                    self.remain = 0.0;
                    break;
                }
                // 这一步的输入：上一步的输入向这一帧的参数走一段（还剩几步就走几分之一）
                let w = self.step / self.remain;
                for ((s, last), &p) in self.scratch.iter_mut().zip(&mut self.last_input).zip(params.iter()) {
                    *s = *last * (1.0 - w) + p * w;
                    *last = *s;
                }
                for s in &mut self.settings {
                    s.prev.clone_from(&s.cur);
                    let (root, angle) = s.drive(&self.scratch, min, max);
                    s.advance(root, angle, self.step);
                    s.measure();
                    // 写进这一步的输入：后面的设置读得到（头发带动发梢之类的链式物理）
                    for (o, &v) in s.outputs.iter().zip(&s.cur) {
                        write(&mut self.scratch[o.param], v, o, min[o.param], max[o.param]);
                    }
                    // 算不出数了就重新就位，否则从此一直是 NaN
                    if s.particles.iter().any(|p| !(p.pos[0].is_finite() && p.pos[1].is_finite())) {
                        let (root, angle) = s.drive(params, min, max);
                        s.settle(root, angle);
                    }
                }
                self.remain -= self.step;
                n += 1;
            }
        }
        let k = (self.remain / self.step).clamp(0.0, 1.0);
        for s in &self.settings {
            for ((o, &a), &b) in s.outputs.iter().zip(&s.prev).zip(&s.cur) {
                write(&mut params[o.param], a + (b - a) * k, o, min[o.param], max[o.param]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rig() -> Rig {
        Rig::for_test(&[("In", -30.0, 30.0), ("Out", -30.0, 30.0), ("Tail", -30.0, 30.0)], &[])
    }

    const ONE: &str = r#"{"Meta":{"Fps":60},"PhysicsSettings":[{
        "Input":[{"Source":{"Id":"In"},"Weight":100,"Type":"X","Reflect":false}],
        "Output":[{"Destination":{"Id":"Out"},"VertexIndex":1,"Scale":30,"Weight":100,"Type":"Angle","Reflect":false}],
        "Vertices":[{"Position":{"X":0,"Y":0},"Mobility":1,"Delay":1,"Acceleration":1,"Radius":0},
                    {"Position":{"X":0,"Y":10},"Mobility":0.95,"Delay":0.9,"Acceleration":1.5,"Radius":10}],
        "Normalization":{"Position":{"Minimum":-10,"Default":0,"Maximum":10},"Angle":{"Minimum":-10,"Default":0,"Maximum":10}}}]}"#;

    /// 静止时输出为 0；输入突然移动时绳子摆起来，之后又慢慢停回去
    #[test]
    fn a_pendulum_swings_and_settles() {
        let rig = rig();
        let mut p = Physics3::parse(&serde_json::from_str(ONE).unwrap(), &rig);
        let (min, max) = ([-30.0f32; 2], [30.0f32; 2]);
        let mut params = [0f32, 0.0];
        p.update(&mut params, &min, &max, 0.0);
        assert!(params[1].abs() < 1e-4, "{}", params[1]);
        let mut peak = 0f32;
        for f in 0..600 {
            params[0] = if f < 300 { 30.0 } else { 0.0 };
            p.update(&mut params, &min, &max, 1.0 / 60.0);
            assert!(params[1].is_finite());
            if f < 300 {
                peak = peak.max(params[1].abs());
            }
        }
        assert!(peak > 1.0, "摆起来了：{peak}");
        assert!(params[1].abs() < peak * 0.5, "停下来了：{}", params[1]);
    }

    #[test]
    fn chained_settings_start_at_their_driven_rest_pose() {
        let mut json: Value = serde_json::from_str(ONE).unwrap();
        let settings = json["PhysicsSettings"].as_array_mut().unwrap();
        let mut head = settings[0].clone();
        head["Input"][0]["Type"] = "Angle".into();
        let mut tail = head.clone();
        tail["Input"][0]["Source"]["Id"] = "Out".into();
        tail["Output"][0]["Destination"]["Id"] = "Tail".into();
        *settings = vec![head, tail];
        let mut physics = Physics3::parse(&json, &rig());
        let (min, max) = ([-30.0; 3], [30.0; 3]);
        let mut params = [30.0, 0.0, 0.0];
        physics.update(&mut params, &min, &max, 0.0);
        let rest = params[2];
        assert!(rest.abs() > 0.5, "下游首帧应读到上游的输出");
        for _ in 0..120 {
            params = [30.0, 0.0, 0.0];
            physics.update(&mut params, &min, &max, 1.0 / 60.0);
            assert!((params[2] - rest).abs() < 1e-3, "输入静止时下游不应甩动");
        }
    }

    /// 荒唐的配置：输出永远是有限的数
    #[test]
    fn absurd_settings_stay_finite() {
        let rig = rig();
        let json = ONE.replace("\"Delay\":0.9", "\"Delay\":1e30").replace("\"Radius\":10", "\"Radius\":1e300");
        let mut p = Physics3::parse(&serde_json::from_str(&json).unwrap(), &rig);
        let (min, max) = ([-30.0f32; 2], [30.0f32; 2]);
        let mut params = [0f32, 0.0];
        for f in 0..200 {
            params[0] = if f % 20 < 10 { 30.0 } else { -30.0 };
            p.update(&mut params, &min, &max, 1.0 / 60.0);
            assert!(params[1].is_finite());
        }
    }
}
