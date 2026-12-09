//! 部件切换（pose3.json）：同一组里的部件（比如两套手臂）同时只显示一个，由动作里部件不透明度的曲线选中，
//! 切换时选中的渐显、其余随之渐隐，并带着各自的联动部件

use std::collections::HashMap;

use serde_json::Value;

use crate::rig::{Id, Rig};

/// 部件切换的总项数上限（连同联动部件）：每帧都要过一遍
const MAX_POSE_ENTRIES: usize = 1 << 12;

/// 一组互斥的部件，各自带着联动部件
#[derive(Clone)]
struct Group {
    parts: Vec<(Id, Option<usize>, Vec<usize>)>,
}

#[derive(Clone)]
pub(crate) struct PartSwitch {
    groups: Vec<Group>,
    /// 选中的部件渐显所用的时间（秒）
    fade: f32,
}

impl PartSwitch {
    /// pose3.json：Groups 里每组是一个数组，每项有 Id、Link，可以写 FadeInTime
    pub(crate) fn parse(json: &Value, rig: &mut Rig) -> Self {
        let fade = json.get("FadeInTime").and_then(Value::as_f64).map(|s| s as f32).filter(|s| s.is_finite() && *s >= 0.0).map_or(0.5, |s| s.min(60.0));
        let mut groups = Vec::new();
        let mut left = MAX_POSE_ENTRIES;
        for g in json.get("Groups").and_then(Value::as_array).into_iter().flatten() {
            let mut parts = Vec::new();
            for p in g.as_array().into_iter().flatten() {
                let Some(name) = p.get("Id").and_then(Value::as_str) else { continue };
                let Some(rest) = left.checked_sub(1) else { break };
                left = rest;
                let id = rig.ids.get(name);
                let index = rig.part_of(id);
                let links: Vec<usize> = p
                    .get("Link")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|l| l.as_str())
                    .filter_map(|l| {
                        let id = rig.ids.get(l);
                        rig.part_of(id)
                    })
                    .take(left)
                    .collect();
                left -= links.len();
                parts.push((id, index, links));
            }
            if !parts.is_empty() {
                groups.push(Group { parts });
            }
        }
        Self { groups, fade }
    }

    /// 开始时：每组只留第一个
    pub(crate) fn init(&self, opacity: &mut [f32]) {
        for g in &self.groups {
            for (k, (_, index, _)) in g.parts.iter().enumerate() {
                if let Some(i) = *index {
                    opacity[i] = if k == 0 { 1.0 } else { 0.0 };
                }
            }
        }
    }

    pub(crate) fn update(&self, visible: &HashMap<Id, f32>, opacity: &mut [f32], dt: f32) {
        const PHI: f32 = 0.5;
        const MAX_BACK: f32 = 0.15;
        for g in &self.groups {
            let mut shown = None;
            let mut shown_opacity = 1.0f32;
            for (k, (id, index, _)) in g.parts.iter().enumerate() {
                if visible.get(id).copied().unwrap_or(0.0) != 0.0 {
                    shown = Some(k);
                    if let Some(i) = *index {
                        shown_opacity = if self.fade > 0.0 { (opacity[i] + dt / self.fade).min(1.0) } else { 1.0 };
                    }
                    break;
                }
            }
            let shown = shown.unwrap_or_else(|| {
                shown_opacity = 1.0;
                0
            });
            for (k, (_, index, _)) in g.parts.iter().enumerate() {
                let Some(i) = *index else { continue };
                if k == shown {
                    opacity[i] = shown_opacity;
                } else {
                    let mut a = if shown_opacity < PHI {
                        shown_opacity * (PHI - 1.0) / PHI + 1.0
                    } else {
                        (1.0 - shown_opacity) * PHI / (1.0 - PHI)
                    };
                    let back = (1.0 - a) * (1.0 - shown_opacity);
                    if back > MAX_BACK {
                        a = 1.0 - MAX_BACK / (1.0 - shown_opacity);
                    }
                    opacity[i] = opacity[i].min(a);
                }
            }
            for (_, index, links) in &g.parts {
                if let Some(i) = *index {
                    let v = opacity[i];
                    for &l in links {
                        opacity[l] = v;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 部件切换的总数有上限，每帧不必过几十万个部件
    #[test]
    fn pose_size_is_limited() {
        let part = r#"{"Id":"A","Link":["B","B"]},"#.repeat(MAX_POSE_ENTRIES);
        let json = format!(r#"{{"Groups":[[{}{{"Id":"A"}}]]}}"#, part);
        let mut r = Rig::for_test(&[], &["A", "B"]);
        let pose = PartSwitch::parse(&serde_json::from_str(&json).unwrap(), &mut r);
        let total: usize = pose.groups.iter().flat_map(|g| &g.parts).map(|p| 1 + p.2.len()).sum();
        assert_eq!(total, MAX_POSE_ENTRIES);
    }

    /// 每组开始时只留第一个；动作选中别的之后，选中的渐显、原来的渐隐，联动部件跟着
    #[test]
    fn the_chosen_part_fades_in() {
        let json = r#"{"FadeInTime":0.5,"Groups":[[{"Id":"A","Link":["C"]},{"Id":"B"}]]}"#;
        let mut r = Rig::for_test(&[], &["A", "B", "C"]);
        let pose = PartSwitch::parse(&serde_json::from_str(json).unwrap(), &mut r);
        let mut opacity = [0.5, 0.5, 0.5];
        pose.init(&mut opacity);
        assert_eq!(opacity[..2], [1.0, 0.0]);
        let b = r.ids.find("B").unwrap();
        let visible = HashMap::from([(b, 1.0)]);
        for _ in 0..60 {
            pose.update(&visible, &mut opacity, 1.0 / 60.0);
        }
        assert_eq!(opacity, [0.0, 1.0, 0.0]);
    }
}
