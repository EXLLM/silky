//! 滑块物理的撞头（开关的圆点 Moves::hits、选择条的条 Rest::hits）：不另起一种速度，照原来的运动走，只是走的范围变大。
//! 终点放在那头外一段（按这一程的路程乘 HIT_BEYOND，至多 reach），拉长到和原来一样快；走过那头的部分照镜子折回来、乘回弹 e，
//! 所以撞上去的速度、折回去的减速都是原来那条曲线的。折回去停下之后再照原来的运动走回那头（同样放到外面一点），一次比一次小，
//! 折回不到 rest 的那一程就照原来的运动直接停在那头。位置只由时间决定，画出来不越过那头

use crate::ease::Track;

/// 一段原来的运动：位置只由时间决定
pub(crate) trait Motion: Copy {
    /// t 时刻的位置、速度、加速度
    fn at(&self, t: f64) -> (f32, f32, f32);
    /// 停稳的时刻
    fn end(&self) -> f64;
}

impl Motion for Track {
    fn at(&self, t: f64) -> (f32, f32, f32) {
        (self.value(t), self.velocity(t), self.acceleration(t))
    }
    fn end(&self) -> f64 {
        Track::end(self)
    }
}

/// 终点放在那头外这一程路程的多少
pub(crate) const HIT_BEYOND: f32 = 0.3;
/// 至多来回几程
const LEGS: usize = 6;

/// 起一程原来的运动要的：从 from（位置、速度、加速度）在 at 时刻起步走向 to；
/// stretch 是这一程比原来的路程长了几倍（照原来的速度走，时长跟着拉长、弹簧的 ω 跟着除），first 是头一程（带着延迟），
/// 离终点不到 rest 就算这一程停了（弹簧的尾巴不等，下一程接着此刻的位置、速度走）；
/// back 是上一程折回去走了多久（头一程为 0）：走回那头的照它定时长，一去一回一样慢，不按路程缩成一闪
#[derive(Clone, Copy, Debug)]
pub(crate) struct Aim {
    pub from: (f32, f32, f32),
    pub to: f32,
    pub at: f64,
    pub stretch: f32,
    pub first: bool,
    pub rest: f32,
    pub back: f32,
}

#[derive(Clone, Copy)]
struct Leg<M> {
    path: M,
    start: f64,
    /// 走过那头的时刻，之后照镜子折回；最后一程没有
    cross: f64,
}

#[derive(Clone, Copy)]
pub(crate) struct Reflect<M: Motion> {
    pub to: f32,
    side: f32,
    e: f32,
    legs: [Option<Leg<M>>; LEGS],
}

impl<M: Motion> Reflect<M> {
    /// 从 from 起走向那头 to；e 是回弹（折回的比例），reach 是放到那头外至多多远，折回不到 rest 就不再弹
    pub(crate) fn new(from: (f32, f32, f32), to: f32, now: f64, e: f32, reach: f32, rest: f32, make: impl Fn(Aim) -> M) -> Self {
        let side = if to >= from.0 { 1.0 } else { -1.0 };
        let e = e.clamp(0.0, 0.95);
        let mut legs = [None; LEGS];
        let (mut s, mut start, mut back) = (from, now, 0.0);
        for (k, slot) in legs.iter_mut().enumerate() {
            let dist = (to - s.0) * side;
            let beyond = (dist * HIT_BEYOND).min(reach);
            let first = k == 0;
            if k + 1 == LEGS || dist <= 0.0 || beyond * e < rest {
                let path = make(Aim { from: s, to, at: start, stretch: 1.0, first, rest: 0.0, back });
                *slot = Some(Leg { path, start, cross: f64::INFINITY });
                break;
            }
            let path = make(Aim { from: s, to: to + side * beyond, at: start, stretch: (dist + beyond) / dist, first, rest, back });
            let cross = crossing(&path, to, side, start);
            let leg = Leg { path, start, cross };
            *slot = Some(leg);
            // 折回去（差不多）停在那头里 e·beyond：下一程从那一刻的样子接着走
            back = (path.end() - cross.min(path.end())) as f32;
            start = path.end();
            s = leg.at(start, to, e);
        }
        Self { to, side, e, legs }
    }

    /// t 时刻的位置、速度、加速度；停了就在那头上
    pub(crate) fn at(&self, t: f64) -> (f32, f32, f32) {
        if self.done(t) {
            return (self.to, 0.0, 0.0);
        }
        let leg = self.legs.iter().flatten().rev().find(|l| l.start <= t).or(self.legs[0].as_ref()).expect("至少一程");
        let (x, v, a) = leg.at(t, self.to, self.e);
        // 最后一程停在那头：弹簧拖的尾巴也不越过去
        if (x - self.to) * self.side > 0.0 { (self.to, 0.0, 0.0) } else { (x, v, a) }
    }

    /// 停在那头的时刻
    pub(crate) fn end(&self) -> f64 {
        self.legs.iter().flatten().last().map_or(0.0, |l| l.path.end())
    }

    pub(crate) fn done(&self, now: f64) -> bool {
        now >= self.end()
    }
}

impl<M: Motion> Leg<M> {
    /// t 时刻：走过那头之后照镜子折回、乘 e
    fn at(&self, t: f64, to: f32, e: f32) -> (f32, f32, f32) {
        let (x, v, a) = self.path.at(t);
        if t < self.cross { (x, v, a) } else { (to - e * (x - to), -e * v, -e * a) }
    }
}

/// path 走过 to（朝 side）的时刻：先按毫秒找，再二分；走不到的为无穷
fn crossing<M: Motion>(path: &M, to: f32, side: f32, start: f64) -> f64 {
    let past = |t: f64| (path.at(t).0 - to) * side >= 0.0;
    let end = path.end();
    let mut hi = start;
    while !past(hi) {
        if hi >= end {
            return f64::INFINITY;
        }
        hi += 1e-3;
    }
    let mut lo = (hi - 1e-3).max(start);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if past(mid) { hi = mid } else { lo = mid }
    }
    hi
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ease::Curve;

    const EASE: Curve = Curve::new(0.25, 0.1, 0.25, 1.0);

    /// 开关那样的：14px 走 0.3 秒，时长按路程缩放；走回那头的照折回去的时长
    fn switch(a: Aim) -> Track {
        let dur = if a.back > 0.0 { a.back * a.stretch } else { 0.3 * (a.to - a.from.0).abs() / 14.0 };
        Track::launch_with(a.from.0, a.from.1, a.from.2, a.to, a.at, dur, 0.0, EASE)
    }

    /// 撞上那头之前和不开物理的一样快，画出来不越过那头，折回来一下、最后停在那头
    #[test]
    fn same_speed_hits_and_settles() {
        let r = Reflect::new((0.0, 0.0, 0.0), 14.0, 0.0, 0.45, f32::INFINITY, 0.2, switch);
        let plain = Track::launch(0.0, 0.0, 14.0, 0.0, 0.3, 0.0, EASE);
        let (mut fast, mut fast_plain, mut back, mut reached) = (0.0f32, 0.0f32, 0.0f32, false);
        let mut t = 0.0;
        while !r.done(t) {
            let (x, v, _) = r.at(t);
            assert!(x <= 14.0 + 1e-4, "{t}: 越过了 {x}");
            fast = fast.max(v);
            fast_plain = fast_plain.max(plain.velocity(t));
            reached |= t >= r.legs[0].unwrap().cross;
            if reached {
                back = back.max(14.0 - x);
            }
            t += 0.0005;
        }
        assert!((fast / fast_plain - 1.0).abs() < 0.03, "最快和不开物理一样：{fast} {fast_plain}");
        assert!(reached && back > 1.0, "撞上去、折回来看得出：{back}");
        assert_eq!(r.at(r.end() + 0.01).0, 14.0);
        assert!(r.end() < 1.0, "{}", r.end());
    }

    /// 折回的那一下是原来曲线的尾巴照镜子：撞上那一刻速度反过来乘 e，位置接得上
    #[test]
    fn bounce_mirrors_the_curve() {
        let r = Reflect::new((0.0, 0.0, 0.0), 14.0, 0.0, 0.5, f32::INFINITY, 0.2, switch);
        let c = r.legs[0].unwrap().cross;
        let (before, after) = (r.at(c - 1e-6), r.at(c + 1e-6));
        assert!((before.0 - after.0).abs() < 1e-3);
        assert!(before.1 > 10.0 && (after.1 + 0.5 * before.1).abs() < 0.5, "{before:?} → {after:?}");
    }

    /// 回弹为 0：撞上那头就停住，不折回
    #[test]
    fn no_bounce_stops_at_the_end() {
        let r = Reflect::new((0.0, 0.0, 0.0), 14.0, 0.0, 0.0, f32::INFINITY, 0.2, switch);
        let mut t = 0.0;
        while t < 0.6 {
            assert!(r.at(t).0 <= 14.0 + 1e-4);
            t += 0.001;
        }
        assert_eq!(r.at(0.6).0, 14.0);
    }

    /// 往左走的同样
    #[test]
    fn left_mirrors_right() {
        let (r, l) = (Reflect::new((0.0, 0.0, 0.0), 14.0, 0.0, 0.45, f32::INFINITY, 0.2, switch), Reflect::new((14.0, 0.0, 0.0), 0.0, 0.0, 0.45, f32::INFINITY, 0.2, switch));
        for i in 0..100 {
            let t = f64::from(i) * 0.008;
            assert!((r.at(t).0 + l.at(t).0 - 14.0).abs() < 1e-3, "{t}");
        }
    }
}
