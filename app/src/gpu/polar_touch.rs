//! 偏振玻璃上的手：
//! - 按压（见 polar.wgsl 的 press_at）：指针按在应力玻璃上，按得越久越用力，按的地方压出一圈圈彩色的条纹，松开后很快退掉。
//!   力随时间的变化在这里按时刻算，画的时候（optic.rs 的 press_row）读此刻的力。这里不管按没按在玻璃上：玻璃自己看按的地方在不在它里面；
//! - 转膜（turn）：触屏两根手指转、触控板的旋转、按住 Alt 滚滚轮，落在偏振玻璃上就转膜（见 view/root.rs）。
//!   要当场知道指针下面有没有偏振玻璃（是的话这次滚轮不再滚页面），所以每块偏振玻璃每帧在 prepare 里报一次它的形状（over）。
//!
//! 指针的事件从根视图的窗口级监听进来（同 fluid::pointer）

use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use silky_flat::{Pane, Point, Px};

use super::fluid::Pointer;
use super::GlassShape;

/// 按住时力按 1 − e^{−t/RISE} 涨上去（秒），松开后按 e^{−t/FALL} 退
const RISE: f32 = 0.45;
const FALL: f32 = 0.12;
/// 力离稳定值不到这么多就算停了（不再要帧）
const SETTLED: f32 = 2e-3;

#[derive(Clone, Copy)]
struct Press {
    /// 按在哪（逻辑像素，窗口坐标）
    at: [f32; 2],
    /// 按下的时刻；松开了是 None
    down: Option<Instant>,
    /// 松开的时刻与那时的力
    up: Option<(Instant, f32)>,
}

static PRESS: Mutex<Press> = Mutex::new(Press { at: [0.0; 2], down: None, up: None });

impl Press {
    fn force(&self, now: Instant) -> f32 {
        if let Some(t) = self.down {
            return 1.0 - (-now.saturating_duration_since(t).as_secs_f32() / RISE).exp();
        }
        self.up.map_or(0.0, |(t, f)| f * (-now.saturating_duration_since(t).as_secs_f32() / FALL).exp())
    }

    /// 力还在变（涨或退）
    fn moving(&self, now: Instant) -> bool {
        let f = self.force(now);
        if self.down.is_some() { f < 1.0 - SETTLED } else { f > SETTLED }
    }
}

/// 指针的事件（逻辑像素，窗口坐标）。on：界面上有会被按出条纹的偏振玻璃（GlassSettings::presses）。返回要不要出帧
pub(crate) fn pointer(kind: Pointer, at: Point<Px>, on: bool) -> bool {
    let mut p = PRESS.lock().unwrap_or_else(PoisonError::into_inner);
    let now = silky_flat::now();
    let at = [f32::from(at.x), f32::from(at.y)];
    match kind {
        Pointer::Down if on => {
            *p = Press { at, down: Some(now), up: None };
            true
        }
        Pointer::Move if p.down.is_some() => {
            p.at = at;
            true
        }
        Pointer::Up if p.down.is_some() => {
            let f = p.force(now);
            *p = Press { at: p.at, down: None, up: Some((now, f)) };
            true
        }
        _ => false,
    }
}

/// 此刻按在哪、多用力（0..1）；没按、已经退完时为 None
pub(crate) fn force() -> Option<([f32; 2], f32)> {
    let p = *PRESS.lock().unwrap_or_else(PoisonError::into_inner);
    let f = p.force(silky_flat::now());
    (f > SETTLED).then_some((p.at, f))
}

fn moving() -> bool {
    PRESS.lock().unwrap_or_else(PoisonError::into_inner).moving(silky_flat::now())
}

/// 力还在涨、在退时逐帧重放（偏振玻璃画的时候登记）
pub(crate) fn keep_frames(pane: &mut Pane) {
    if moving() {
        pane.replay_frames(|_| moving());
    }
}

/// 这一帧画出来的偏振玻璃（逻辑像素，窗口坐标：x、y、宽、高，圆角）。新的一帧第一块报上来时清掉上一帧的
struct Seen {
    frame: u64,
    shapes: Vec<([f32; 4], f32)>,
}

static SEEN: Mutex<Seen> = Mutex::new(Seen { frame: 0, shapes: Vec::new() });

/// 一块偏振玻璃在第 frame 帧画在这里（GlassDraw::prepare，shift 为它这一帧整体挪开的量）
pub(crate) fn seen(frame: u64, shapes: &[GlassShape], shift: [f32; 2]) {
    let mut s = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    if s.frame != frame {
        s.frame = frame;
        s.shapes.clear();
    }
    for g in shapes.iter().filter(|g| g.ring <= 0.0) {
        let b = g.bounds;
        s.shapes.push(([f32::from(b.x) + shift[0], f32::from(b.y) + shift[1], f32::from(b.width), f32::from(b.height)], g.radius));
    }
}

/// at（逻辑像素，窗口坐标）落在最近画出来的哪块偏振玻璃上
pub(crate) fn over(at: Point<Px>) -> bool {
    let (x, y) = (f32::from(at.x), f32::from(at.y));
    SEEN.lock().unwrap_or_else(PoisonError::into_inner).shapes.iter().any(|&([l, t, w, h], radius)| {
        let (hw, hh) = (w * 0.5, h * 0.5);
        let r = radius.min(hw.min(hh));
        let (qx, qy) = ((x - l - hw).abs() - hw + r, (y - t - hh).abs() - hh + r);
        qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r < 0.0
    })
}

/// 两根手指（触控板）的这次旋转是不是落在偏振玻璃上开始的：之后挪出玻璃也接着转
static TWISTING: Mutex<bool> = Mutex::new(false);

/// 旋转手势的一步：开始时看落没落在偏振玻璃上，之后跟着开始时的判断。返回这一步要不要转膜
pub(crate) fn twist(at: Point<Px>, phase: silky_flat::TouchPhase) -> bool {
    let mut t = TWISTING.lock().unwrap_or_else(PoisonError::into_inner);
    match phase {
        silky_flat::TouchPhase::Started => {
            *t = over(at);
            *t
        }
        silky_flat::TouchPhase::Moved => *t,
        _ => std::mem::take(&mut *t),
    }
}

/// 转膜：有顶面那张就转它（两张膜的夹角变），只有底面那张时转底面那张。deg 为屏幕上逆时针转过的角（度），膜的轴按 180° 一圈
pub(crate) fn turn(g: &mut crate::data::store::GlassSettings, deg: f32) {
    if g.film_top {
        g.film_angle = (g.film_angle + deg).rem_euclid(180.0);
    } else if g.film_bottom {
        g.film_base = (g.film_base + deg).rem_euclid(180.0);
    }
}

#[cfg(test)]
mod tests {
    use silky_flat::{Rect, Size, TouchPhase};

    use super::*;
    use crate::data::store::GlassSettings;

    /// 转膜：有顶面那张转它（按 180° 一圈），只有底面那张时转底面那张，都没贴不动
    #[test]
    fn turning_moves_the_top_film_or_else_the_bottom_one() {
        let base = GlassSettings { film_angle: 90.0, ..GlassSettings::default() };
        let mut g = GlassSettings { film_angle: 170.0, ..base };
        turn(&mut g, 15.0);
        assert!((g.film_angle - 5.0).abs() < 1e-4 && g.film_base == 0.0);
        turn(&mut g, -10.0);
        assert!((g.film_angle - 175.0).abs() < 1e-4);
        let mut g = GlassSettings { film_top: false, ..base };
        turn(&mut g, 30.0);
        assert!((g.film_base - 30.0).abs() < 1e-4 && g.film_angle == 90.0);
        let mut g = GlassSettings { film_top: false, film_bottom: false, ..base };
        turn(&mut g, 30.0);
        assert_eq!((g.film_angle, g.film_base), (90.0, 0.0));
    }

    /// 最近一帧画出来的偏振玻璃才算（新的一帧清掉旧的），圆角外面不算；旋转手势按开始时落没落在玻璃上
    #[test]
    fn over_follows_the_latest_frame_and_twists_stick_to_their_start() {
        let card = GlassShape::new(Rect::new(Point::new(Px(100.0), Px(100.0)), Size::new(Px(200.0), Px(80.0))), 20.0);
        seen(10, std::slice::from_ref(&card), [0.0, 0.0]);
        assert!(over(Point::new(Px(150.0), Px(140.0))));
        assert!(!over(Point::new(Px(102.0), Px(102.0))), "圆角外面");
        assert!(!over(Point::new(Px(320.0), Px(140.0))));
        // 下一帧它挪到了右边 300
        seen(11, std::slice::from_ref(&card), [300.0, 0.0]);
        assert!(!over(Point::new(Px(150.0), Px(140.0))) && over(Point::new(Px(450.0), Px(140.0))));
        assert!(twist(Point::new(Px(450.0), Px(140.0)), TouchPhase::Started));
        assert!(twist(Point::new(Px(10.0), Px(10.0)), TouchPhase::Moved), "开始时在玻璃上，挪出去也接着转");
        assert!(twist(Point::new(Px(10.0), Px(10.0)), TouchPhase::Ended));
        assert!(!twist(Point::new(Px(10.0), Px(10.0)), TouchPhase::Started));
        assert!(!twist(Point::new(Px(450.0), Px(140.0)), TouchPhase::Moved));
    }
}
