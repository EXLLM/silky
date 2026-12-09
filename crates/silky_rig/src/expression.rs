//! 表情：.exp3.json。一个表情是一组参数的改动（加、乘或直接设成某个值），
//! 叠在动作之上；换表情时旧的淡出、新的淡入（与动作的切换相同的缓动）。

use serde_json::Value;

use crate::rig::Rig;

/// 一个表情改动的参数个数上限（实际的不过几十个）
const MAX_PARAMS: usize = 1024;
/// 同时在淡入淡出的表情个数上限：不停地换表情时旧的还没淡完
const MAX_ACTIVE: usize = 8;
const DEFAULT_FADE: f32 = 1.0;
const MAX_FADE: f32 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Calc {
    Add,
    Multiply,
    Set,
}

#[derive(Clone, Debug)]
pub(crate) struct Expression {
    fade_in: f32,
    fade_out: f32,
    params: Vec<(usize, Calc, f32)>,
}

fn secs(v: Option<f64>) -> f32 {
    v.map(|x| x as f32).filter(|x| x.is_finite() && *x >= 0.0).map_or(DEFAULT_FADE, |x| x.min(MAX_FADE))
}

impl Expression {
    /// .exp3.json：Parameters / Id / Value / Blend，淡入淡出以秒计
    pub(crate) fn parse(v: &Value, rig: &Rig) -> Self {
        let num = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64).map(|x| x as f32).filter(|x| x.is_finite());
        let params = v
            .get("Parameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_PARAMS)
            .filter_map(|p| {
                let i = rig.param(p.get("Id")?.as_str()?)?;
                let calc = match p.get("Blend").and_then(Value::as_str) {
                    Some("Multiply") => Calc::Multiply,
                    Some("Overwrite") => Calc::Set,
                    _ => Calc::Add,
                };
                Some((i, calc, num(p, "Value").unwrap_or(if calc == Calc::Multiply { 1.0 } else { 0.0 })))
            })
            .collect();
        Self { fade_in: secs(v.get("FadeInTime").and_then(Value::as_f64)), fade_out: secs(v.get("FadeOutTime").and_then(Value::as_f64)), params }
    }

    fn apply(&self, weight: f32, params: &mut [f32], min: &[f32], max: &[f32]) {
        for &(p, calc, v) in &self.params {
            let cur = params[p];
            let out = match calc {
                Calc::Add => cur + v * weight,
                Calc::Multiply => cur * (1.0 + (v - 1.0) * weight),
                Calc::Set => cur * (1.0 - weight) + v * weight,
            };
            if out.is_finite() {
                params[p] = out.clamp(min[p], max[p]);
            }
        }
    }
}

fn ease(x: f32) -> f32 {
    0.5 - 0.5 * (x.clamp(0.0, 1.0) * std::f32::consts::PI).cos()
}

struct Active {
    expression: usize,
    elapsed: f32,
    /// 开始淡出时的 elapsed
    leaving: Option<f32>,
}

/// 正在用的表情（含淡出中的）
#[derive(Default)]
pub(crate) struct Expressions {
    active: Vec<Active>,
}

impl Clone for Expressions {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Expressions {
    /// 换成第 i 个表情（None 为不要表情）：在用的都开始淡出
    pub(crate) fn start(&mut self, i: Option<usize>, list: &[(String, Expression)]) {
        if i.is_some() && self.active.last().is_some_and(|a| Some(a.expression) == i && a.leaving.is_none()) {
            return;
        }
        for a in &mut self.active {
            a.leaving.get_or_insert(a.elapsed);
        }
        if let Some(i) = i.filter(|&i| i < list.len()) {
            if self.active.len() >= MAX_ACTIVE {
                self.active.remove(0);
            }
            self.active.push(Active { expression: i, elapsed: 0.0, leaving: None });
        }
    }

    pub(crate) fn update(&mut self, list: &[(String, Expression)], dt: f32, params: &mut [f32], min: &[f32], max: &[f32]) {
        self.active.retain_mut(|a| {
            let Some((_, e)) = list.get(a.expression) else { return false };
            a.elapsed += dt;
            let fade_in = if e.fade_in > 0.0 { ease(a.elapsed / e.fade_in) } else { 1.0 };
            let fade_out = match a.leaving {
                Some(t) if e.fade_out > 0.0 => 1.0 - ease((a.elapsed - t) / e.fade_out),
                Some(_) => 0.0,
                None => 1.0,
            };
            let w = fade_in * fade_out;
            if w > 0.0 {
                e.apply(w, params, min, max);
            }
            a.leaving.is_none() || w > 0.0
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rig() -> Rig {
        Rig::for_test(&[("A", -10.0, 10.0), ("B", -10.0, 10.0), ("C", -10.0, 10.0)], &[])
    }

    #[test]
    fn expressions_parse_and_blend() {
        let rig = rig();
        let e = Expression::parse(&serde_json::from_str(r#"{"Type":"Expression","FadeInTime":0,"Parameters":[{"Id":"A","Value":2,"Blend":"Add"},{"Id":"B","Value":0.5,"Blend":"Multiply"},{"Id":"C","Value":3,"Blend":"Overwrite"},{"Id":"没有","Value":1}]}"#).unwrap(), &rig);
        assert_eq!(e.fade_in, 0.0);
        let mut p = [1.0f32, 4.0, 1.0];
        e.apply(1.0, &mut p, &[-10.0; 3], &[10.0; 3]);
        assert_eq!(p, [3.0, 2.0, 3.0]);
    }

    #[test]
    fn switching_fades_the_old_one_out() {
        let rig = rig();
        let list = vec![
            ("a".to_owned(), Expression::parse(&serde_json::from_str(r#"{"FadeInTime":0.5,"FadeOutTime":0.5,"Parameters":[{"Id":"A","Value":4}]}"#).unwrap(), &rig)),
            ("b".to_owned(), Expression::parse(&serde_json::from_str(r#"{"FadeInTime":0.5,"FadeOutTime":0.5,"Parameters":[{"Id":"B","Value":4}]}"#).unwrap(), &rig)),
        ];
        let mut x = Expressions::default();
        let run = |x: &mut Expressions, secs: f32| {
            let mut p = [0f32; 3];
            for _ in 0..(secs * 60.0) as usize {
                p = [0.0; 3];
                x.update(&list, 1.0 / 60.0, &mut p, &[-10.0; 3], &[10.0; 3]);
            }
            p
        };
        x.start(Some(0), &list);
        assert_eq!(run(&mut x, 1.0)[0], 4.0);
        x.start(Some(1), &list);
        let p = run(&mut x, 0.25);
        assert!(p[0] > 0.0 && p[0] < 4.0 && p[1] > 0.0 && p[1] < 4.0, "{p:?}");
        let p = run(&mut x, 1.0);
        assert_eq!((p[0], p[1]), (0.0, 4.0));
        assert_eq!(x.active.len(), 1);
        x.start(None, &list);
        assert_eq!(run(&mut x, 1.0), [0.0; 3]);
        assert!(x.active.is_empty());
    }
}
