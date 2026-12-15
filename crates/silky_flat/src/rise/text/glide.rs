//! 页面缩放时同一段字重新分行（输入框里的字）：各字从原来的地方滑到新的位置，与消息正文同一套走法（见 text.rs 的 Laid::glide_from）。
//! 换了行的字不斜着横穿整段：原来那行的一份顺着读的方向滑出去、淡掉，新的一行里的一份从另一头滑进来、淡入。
//! 落定的字不留逐字的字槽（整行画），所以按排好的行逐个字形对，不按字槽

use std::rc::Rc;

use crate::rise::layout::Layout;
use crate::text::{Face, Laid};
use crate::{Px, Size, TextAlign};

/// 换了折法的字正滑过来：新的折法（带着各字形从哪来）与按多宽排的
#[derive(Clone)]
pub(crate) struct Glide {
    pub laid: Rc<Laid>,
    pub width: f32,
}

impl Glide {
    /// 同一段字从 old（按 old_w 排的）换成 new 的折法：各字形从 old 此刻画在的地方滑过去（was 还在滑的从它此刻的位置）。
    /// 折法没变（宽度只差一点零头）时 was 接着滑；字形对不上或都没挪就不滑
    pub fn between(old: &Layout, old_w: f32, was: Option<&Glide>, new: &Layout, new_w: f32, face: Face, now: f64) -> Option<Glide> {
        let fresh = |l: &Layout| Rc::new(Laid::of(&l.lines, Size::new(0.0, 0.0)));
        let (from, from_w) = match was {
            Some(g) => (g.laid.clone(), g.width),
            None => (fresh(old), old_w),
        };
        let laid = fresh(new);
        laid.glide_from(&from, face, (from_w, new_w), now);
        laid.gliding().then_some(Glide { laid, width: new_w })
    }

    /// 走到 now：还差几成滑到（0 为到了）
    pub fn left(&self, now: f64) -> f32 {
        self.laid.glide_at(now)
    }
}

/// 按字号、行高的字样（左对齐：输入框里的字）
pub(crate) fn face(size: Px, line: Px) -> Face {
    Face { size: size.as_f32(), lh: line.as_f32(), align: TextAlign::Left }
}

/// 编辑使旧字换行时保留原位置。每个字单独记起点，连续打字不重启已经在走的动画。
#[derive(Clone, Copy)]
struct Move {
    from: crate::Point<Px>,
    start: f64,
}

impl Move {
    fn at(self, now: f64) -> crate::Point<Px> {
        let t = ((now - self.start) as f32 / crate::fx::GLIDE).clamp(0.0, 1.0);
        let left = 1.0 - crate::Curve::EASE_OUT.eval(t);
        crate::Point::new(self.from.x * left, self.from.y * left)
    }
}

#[derive(Clone)]
pub(crate) struct Reflow {
    moves: Rc<Vec<Option<Move>>>,
    until: f64,
}

impl Reflow {
    pub fn active(&self, now: f64) -> bool {
        now < self.until
    }

    pub fn offset(&self, ord: usize, now: f64) -> crate::Point<Px> {
        self.moves.get(ord).copied().flatten().map(|m| m.at(now)).unwrap_or_default()
    }

    // 前缀按原序号匹配，后缀从末尾对齐。新字只走原有的入场动画。
    pub fn between(old: &Layout, new: &Layout, was: Option<&Self>, old_count: usize, changed: std::ops::Range<usize>,
                   lh: Px, cfg: &crate::rise::config::CharRiseConfig, now: f64) -> Option<Self> {
        let count = |l: &Layout| l.info.iter().map(|i| i.ords as usize).sum::<usize>();
        let (a, b) = (old_count, count(new));
        if a == 0 || b == 0 || a.max(b) > cfg.max_slots || changed.end > b {
            return None;
        }
        let before = old.full_slots(lh, cfg.stagger_mode);
        let after = new.full_slots(lh, cfg.stagger_mode);
        let mut moves = vec![None; b];
        let mut until = now;
        let mut prev = before.slots.iter().peekable();
        for slot in &after.slots {
            let i = slot.ordinal as usize;
            if changed.contains(&i) || i >= b {
                continue;
            }
            let j = if i < changed.start { i } else { a.checked_sub(b - i)? };
            while prev.next_if(|s| (s.ordinal as usize) < j).is_some() {}
            let Some(p) = prev.peek().filter(|s| s.ordinal as usize == j) else { continue };
            let running = was.and_then(|w| w.moves.get(j)).copied().flatten()
                .filter(|m| now - m.start < f64::from(crate::fx::GLIDE));
            let m = if p.row_top != slot.row_top {
                let d = running.map(|m| m.at(now)).unwrap_or_default();
                Move { from: crate::Point::new(p.x + d.x - slot.x, p.row_top + d.y - slot.row_top), start: now }
            } else if let Some(m) = running {
                m
            } else {
                continue;
            };
            until = until.max(m.start + f64::from(crate::fx::GLIDE));
            moves[i] = Some(m);
        }
        (until > now).then(|| Self { moves: Rc::new(moves), until })
    }
}
