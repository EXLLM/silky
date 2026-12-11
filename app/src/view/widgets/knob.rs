//! 滑块圆点的物理（页面自定义 → 界面显示 → 滑块物理）：轨道里圆点照不开物理一样跟着手，只在两头有物理：拖过两头时圆点被橡皮筋拉着多走一段，
//! 快速撞到头时带着手的速度压进去、再被顶回橡皮筋的位置；松手后被头弹回轨道里，来回撞几下吸回原位。
//! 圆点画出来不越过卡片的边框（ROOM）：再往外拉、往外撞都只是贴着边框压扁，松手时拉了多深就弹多远。
//!
//! 圆点离它的值所在处偏多少（px，往右为正）只由时间决定：拖着时是一段按时间求值的弹簧（silky_flat 的 Spring），
//! 追着橡皮筋拉到的位置；松手后是撞墙回弹（silky_flat 的 Rebound）：头外（压进头里）是硬弹簧，头里是软弹簧，
//! 平衡位置都在头上，像拴在弹簧上的球撞一面有弹性的墙，每撞一次弱一截，摆不到 REST 就停在原处。
//! 控件没有自己的状态（见 kit.rs），这些按滑块的 id 记在这里，停稳就扔掉

use std::cell::RefCell;
use std::collections::HashMap;

use silky_flat::ease::secs;
use silky_flat::spring::{rebound_springs, Damping, Rebound, Spring};
use silky_flat::{wall_now, Drag, DragPhase};

use crate::motion::spring::now;

/// 橡皮筋最多拉出去多远（px）
pub(super) const REACH: f32 = 26.0;
/// 刚拉出头时圆点跟手的比例
const GIVE: f32 = 0.55;
/// 拖着时圆点追橡皮筋那一点的弹簧：撞上头时压得进去，顶回来不猛
const HELD_W: f32 = 30.0;
const HELD_Z: f32 = 0.65;
/// 撞上头时带进去的速度：手速乘 GIVE，至多这么快（px/s）
const HIT_MAX: f32 = 1600.0;
/// 圆点停在头上时离卡片的边框还有多远（px）：卡片内边距 14，减去半个圆点 7.5、描边 1、留 1 的缝。画出来不越过这里
pub(in crate::view) const ROOM: f32 = 4.5;
/// 摆不到这么远（px）就算停了。撞墙回弹的两根弹簧跟着设置里的速度、回弹（见 spring::rebound_springs）
const REST: f32 = 0.3;
/// 松手回弹比选择条、开关的慢、柔：ω 乘 SLOW，阻尼往 1 靠 CALM，头只比轨道里硬 FIRM 倍（头软，顶回来不猛）
const SLOW: f32 = 0.55;
const CALM: f32 = 0.35;
const FIRM: f32 = 2.0;

/// 圆点此刻的样子
pub(in crate::view) struct Pose {
    /// 离值所在处偏多少（px，往右为正），不越过边框
    pub shift: f32,
    /// 越过边框的那一截（px）：画成贴着边框压扁
    pub press: f32,
    /// 还在动：下一帧要再写
    pub moving: bool,
}

struct Knob {
    held: bool,
    /// 拖着时圆点偏多少
    hand: Spring,
    /// 手上一次在哪（px，轨道左端起）、墙上的时间（秒）
    last: (f32, f64),
    /// 手速（px/s）
    speed: f32,
    /// 上一次拖到了头外
    out: bool,
    fall: Option<Fall>,
}

/// 松手之后：哪一头（右 +1、左 −1），回弹的位移朝外为正
#[derive(Clone, Copy)]
struct Fall {
    side: f32,
    bounce: Rebound,
}

thread_local! {
    static KNOBS: RefCell<HashMap<u64, Knob>> = RefCell::new(HashMap::new());
    /// 轨道多宽（px），摆好之后记下：拖动事件里只有比例
    static WIDTHS: RefCell<HashMap<u64, f32>> = RefCell::new(HashMap::new());
}

/// 拉出头 over（px，带方向）时圆点在头外多远：越拉越沉，到不了 REACH
fn rubber(over: f32) -> f32 {
    over.signum() * REACH * (1.0 - 1.0 / (1.0 + GIVE * over.abs() / REACH))
}

/// 轨道摆好了，宽 width
pub(super) fn measure(id: u64, width: f32) {
    WIDTHS.with_borrow_mut(|m| {
        m.insert(id, width);
    });
}

/// 拖动的事件先过这里（再交给滑块自己的）
pub(super) fn drag(id: u64, d: Drag) {
    let width = WIDTHS.with_borrow(|m| m.get(&id).copied()).unwrap_or(0.0);
    if width <= 0.0 {
        return;
    }
    let (t, wall) = (now(), secs(wall_now()));
    let x = d.at.x * width;
    let over = x - x.clamp(0.0, width);
    KNOBS.with_borrow_mut(|m| match d.phase {
        DragPhase::Start => {
            // 圆点照不开物理一样直接到按下的地方（还在回弹的也是）；按在头外的被橡皮筋拉出去一段
            let mut hand = Spring::rest(0.0, HELD_W, Damping::Fixed(HELD_Z), 0.05);
            hand.aim(rubber(over), t);
            m.insert(id, Knob { held: true, hand, last: (x, wall), speed: 0.0, out: over != 0.0, fall: None });
        }
        DragPhase::Move => {
            let Some(k) = m.get_mut(&id) else { return };
            let dt = (wall - k.last.1) as f32;
            if dt > 0.002 {
                let v = (x - k.last.0) / dt;
                k.speed = if dt > 0.1 { v } else { k.speed * 0.4 + v * 0.6 };
                k.last = (x, wall);
            }
            k.hand.aim(rubber(over), t);
            // 撞上头：手往外的速度带进去，压深一点再被顶回来
            if over != 0.0 && !k.out && k.speed * over > 0.0 {
                k.hand.kick((k.speed * GIVE).clamp(-HIT_MAX, HIT_MAX), t);
            }
            k.out = over != 0.0;
        }
        DragPhase::End => {
            let Some(k) = m.get_mut(&id) else { return };
            k.held = false;
            k.fall = Fall::new(k.hand.value(t), k.hand.velocity(t), t);
            if k.fall.is_none() {
                m.remove(&id);
            }
        }
    });
}

/// 此刻圆点偏多少（值在轨道的 at 处，0..1）；没在动的为 None。越过边框的部分夹回来，记成 press
pub(in crate::view) fn pose(id: u64, at: f32) -> Option<Pose> {
    let t = now();
    let width = WIDTHS.with_borrow(|m| m.get(&id).copied()).unwrap_or(0.0);
    let raw = KNOBS.with_borrow_mut(|m| {
        let k = m.get(&id)?;
        if k.held {
            let moving = !k.hand.settled(t);
            return Some((k.shift(t), moving));
        }
        match &k.fall {
            Some(f) if t < f.bounce.end() => Some((f.at(t), true)),
            _ => {
                m.remove(&id);
                None
            }
        }
    });
    raw.map(|(shift, moving)| {
        let x = at.clamp(0.0, 1.0) * width;
        let shown = (x + shift).clamp(-ROOM, width + ROOM) - x;
        Pose { shift: shown, press: (shift - shown).abs(), moving }
    })
}

impl Knob {
    /// 此刻偏多少
    fn shift(&self, t: f64) -> f32 {
        match (self.held, self.fall) {
            (true, _) => self.hand.value(t),
            (false, Some(f)) => f.at(t),
            (false, None) => 0.0,
        }
    }
}

/// 过头回弹的两根弹簧：(轨道里, 头外)，各是 (ω, ζ)
fn springs() -> ((f32, f32), (f32, f32)) {
    let ((w, z), _) = rebound_springs();
    let (w, z) = (w * SLOW, z + (1.0 - z) * CALM);
    ((w, z), (w * FIRM, z))
}

impl Fall {
    /// 从偏 e、速度 v 松手
    fn new(e: f32, v: f32, t: f64) -> Option<Self> {
        let side = if e.abs() > 1e-3 { e.signum() } else { v.signum() };
        let (soft, hard) = springs();
        Rebound::new(e * side, v * side, t, soft, hard, REST).map(|bounce| Self { side, bounce })
    }

    fn at(&self, t: f64) -> f32 {
        self.bounce.at(t).0 * self.side
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rubber_gives_less_and_less() {
        assert_eq!(rubber(0.0), 0.0);
        assert!((rubber(1.0) - GIVE).abs() < 0.02);
        assert!(rubber(-40.0) < 0.0);
        assert!(rubber(1e6) < REACH && rubber(1e6) > REACH * 0.99);
        assert!(rubber(80.0) - rubber(40.0) < rubber(40.0) - rubber(0.0));
    }

    /// 从头外 20px 松手：先弹回轨道里，看得出地撞几下，停在原处
    #[test]
    fn release_springs_back_inside() {
        let f = Fall::new(20.0, 0.0, 10.0).expect("要动");
        let inside = (0..400).map(|i| f.at(10.0 + f64::from(i) * 0.002)).fold(0.0f32, f32::min);
        assert!(inside < -4.0, "弹回轨道里要看得出：{inside}");
        assert_eq!(f.at(f.bounce.end() + 0.01), 0.0);
    }

    #[test]
    fn left_end_mirrors() {
        let (r, l) = (Fall::new(15.0, 0.0, 0.0).unwrap(), Fall::new(-15.0, 0.0, 0.0).unwrap());
        for i in 0..50 {
            let t = f64::from(i) * 0.01;
            assert!((r.at(t) + l.at(t)).abs() < 1e-5);
        }
    }

    /// 轨道里按下、拖动、松手：圆点照不开物理一样待在值所在处，不飞、不冲过头
    #[test]
    fn inside_the_track_follows_the_hand() {
        let id = 0xfeed;
        measure(id, 200.0);
        let at = |x: f32, phase| Drag { at: silky_flat::Point::new(x, 0.5), phase };
        let shift = |v: f32| pose(id, v).map_or(0.0, |p| p.shift);
        drag(id, at(0.2, DragPhase::Start));
        assert_eq!(shift(0.2), 0.0);
        for x in [0.4, 0.7, 0.95, 0.5] {
            drag(id, at(x, DragPhase::Move));
            assert_eq!(shift(x), 0.0);
        }
        drag(id, at(0.5, DragPhase::End));
        assert!(pose(id, 0.5).is_none());
    }

    #[test]
    fn still_release_does_nothing() {
        assert!(Fall::new(0.0, 0.0, 0.0).is_none());
        assert!(Fall::new(0.1, 1.0, 0.0).is_none());
    }
}
