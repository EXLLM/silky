//! 手指、鼠标拖动的速度：按事件发生的时刻，对最近一小段轨迹做最小二乘拟合（同 Android / Flutter 的 VelocityTracker）。
//!
//! 以前滚动按“这一步的位移 ÷ 离上一个事件多久”再做指数平均。事件常常是一批一批处理的：安卓每帧把这一帧里攒下的
//! 两三个触点一起交过来（Java 那边还特意带上了每个采样的时刻），桌面上画一帧的时候鼠标事件也在排队。同一批事件几乎
//! 同一时刻处理，间隔按 1ms 算，那一步的速度就被算大十几倍；混进平均里，120Hz 的触屏、60Hz 的屏幕上松手时的速度
//! 约是手指的两倍，内容一松手就比手指快一倍地甩出去。指数平均本身还落后于正在加速的手指。
//!
//! 这里每个采样按它发生的时刻记下（平台给了时间戳就用时间戳，见 frame_clock 的 input_time），同一批里不分先后的
//! 只留最后的位置；速度取最近 HORIZON 秒（停顿超过 STOP_GAP 的更早那段不算）拟合的二次曲线在最新采样处的斜率：
//! 匀速时就是那个速度，甩动时正在加速的那一下也跟得上

use std::time::Instant;

/// 只看最近这么久（秒）
const HORIZON: f64 = 0.1;
/// 两个采样隔得比这还久（秒）：之前停过，更早的那段不算进来
const STOP_GAP: f64 = 0.04;
/// 离上一个采样不到这么久（秒）的：同一批里处理的事件，只更新位置
const SAME_TIME: f64 = 5e-4;
/// 最多留这么多个采样：1000Hz 的鼠标在 HORIZON 里有一百来个，留 64 个也够拟合
const CAP: usize = 64;

#[derive(Clone, Debug)]
pub struct VelocityTracker {
    /// 采样时刻（秒，从 origin 起）与位置；环形，最新的在 (head + len - 1) % CAP
    t: [f64; CAP],
    x: [f32; CAP],
    head: usize,
    len: usize,
    origin: Option<Instant>,
}

impl Default for VelocityTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl VelocityTracker {
    pub const fn new() -> Self {
        Self { t: [0.0; CAP], x: [0.0; CAP], head: 0, len: 0, origin: None }
    }

    /// 从头记（新的一次按下 / 拖动）
    pub fn reset(&mut self) {
        self.len = 0;
        self.head = 0;
        self.origin = None;
    }

    fn secs(&mut self, at: Instant) -> f64 {
        let o = *self.origin.get_or_insert(at);
        if at >= o { at.duration_since(o).as_secs_f64() } else { -o.duration_since(at).as_secs_f64() }
    }

    #[inline]
    fn idx(&self, k: usize) -> usize {
        (self.head + k) % CAP
    }

    /// 在 at 时刻位置是 x
    pub fn add(&mut self, at: Instant, x: f32) {
        if !x.is_finite() {
            return;
        }
        let t = self.secs(at);
        if self.len > 0 {
            let last = self.idx(self.len - 1);
            if t <= self.t[last] + SAME_TIME {
                self.x[last] = x;
                return;
            }
        }
        if self.len == CAP {
            self.head = (self.head + 1) % CAP;
            self.len -= 1;
        }
        let i = self.idx(self.len);
        self.t[i] = t;
        self.x[i] = x;
        self.len += 1;
    }

    /// 最新那个采样的时刻
    pub fn newest(&self) -> Option<Instant> {
        let o = self.origin?;
        (self.len > 0).then(|| {
            let t = self.t[self.idx(self.len - 1)];
            if t >= 0.0 { o + std::time::Duration::from_secs_f64(t) } else { o - std::time::Duration::from_secs_f64(-t) }
        })
    }

    /// 采样够不够算速度（最近一段里至少两个）
    pub fn ready(&self) -> bool {
        self.pane().1 >= 2
    }

    /// 参与拟合的采样：从最新的往回数，(最早那个的序号, 个数)
    fn pane(&self) -> (usize, usize) {
        if self.len == 0 {
            return (0, 0);
        }
        let newest = self.t[self.idx(self.len - 1)];
        let mut n = 1;
        while n < self.len {
            let (a, b) = (self.t[self.idx(self.len - 1 - n)], self.t[self.idx(self.len - n)]);
            if newest - a > HORIZON || b - a > STOP_GAP {
                break;
            }
            n += 1;
        }
        (self.len - n, n)
    }

    /// 最新采样处的速度（单位 / 秒）。只有一个采样时为 0
    pub fn velocity(&self) -> f32 {
        let (first, n) = self.pane();
        if n < 2 {
            return 0.0;
        }
        let last = self.idx(self.len - 1);
        let (t0, x0) = (self.t[last], f64::from(self.x[last]));
        // 时间按 HORIZON 归一到 [-1, 0]、位置相对最新的采样：正规方程的系数都在 1 左右，f64 里解得稳
        let at = |k: usize| {
            let i = self.idx(first + k);
            ((self.t[i] - t0) / HORIZON, f64::from(self.x[i]) - x0)
        };
        if n == 2 {
            let (u, y) = at(0);
            return (y / u / HORIZON) as f32;
        }
        let (mut s1, mut s2, mut s3, mut s4, mut y0, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for k in 0..n {
            let (u, y) = at(k);
            let u2 = u * u;
            s1 += u;
            s2 += u2;
            s3 += u2 * u;
            s4 += u2 * u2;
            y0 += y;
            y1 += u * y;
            y2 += u2 * y;
        }
        let s0 = n as f64;
        // 二次：[s0 s1 s2; s1 s2 s3; s2 s3 s4]·(a, b, c) = (y0, y1, y2)，克拉默法则只解 b
        let det = s0 * (s2 * s4 - s3 * s3) - s1 * (s1 * s4 - s3 * s2) + s2 * (s1 * s3 - s2 * s2);
        let span = (at(0).0).abs();
        // 采样挤在很短的一段里（det 随跨度的六次方变小）：二次项定不准，退回直线拟合
        if n >= 3 && det.abs() > 1e-9 * s0 * s0 * s0 && span > 0.05 {
            let db = s0 * (y1 * s4 - s3 * y2) - y0 * (s1 * s4 - s3 * s2) + s2 * (s1 * y2 - y1 * s2);
            return (db / det / HORIZON) as f32;
        }
        let den = s0 * s2 - s1 * s1;
        if den.abs() < 1e-12 {
            return 0.0;
        }
        ((s0 * y1 - s1 * y0) / den / HORIZON) as f32
    }

    /// 此刻（now）的速度：最新的采样已经过去 STOP_GAP 以上（手停下了、只是还没抬起）为 0
    pub fn velocity_at(&self, now: Instant) -> f32 {
        match self.newest() {
            Some(t) if now.saturating_duration_since(t).as_secs_f64() <= STOP_GAP => self.velocity(),
            _ => 0.0,
        }
    }

    /// 画在 at 这一帧的位置：按事件的时刻对最近 RESAMPLE_FIT 秒拟合一条直线，取 at 往前半个事件间隔处的值，
    /// 往最新采样之后最多推半个间隔（同 Android 的触点重采样）。没有采样时为 None。
    ///
    /// 直接画最新事件的位置的话，事件与帧不同频（60Hz 的触控板、144Hz 的屏幕；125Hz 的鼠标、144Hz 的屏幕）时
    /// 有的帧里来了两个事件、有的一个也没有，每帧挪的距离忽大忽小：900px/s 匀速拖动时帧间位移的变异系数
    /// 35%～118%，看上去一顿一顿的。按帧的时刻在轨迹上取值后是 3%～4%，离手指的平均滞后与画最新事件时相同。
    /// 手突然停下（事件不再来）时停在最后一次往前推出去的地方、不往回跳：最新事件本来就比手指停下的地方落后
    /// 不到一个间隔，推出去的这半个间隔正好补上，停下的位置离手指更近（60Hz 事件时差 0.1px，画最新事件差 8px）
    pub fn resample(&self, at: Instant) -> Option<f32> {
        let o = self.origin?;
        if self.len == 0 {
            return None;
        }
        let last = self.idx(self.len - 1);
        let (tn, xn) = (self.t[last], self.x[last]);
        let (first, n) = self.pane();
        // 拟合用的：最近 RESAMPLE_FIT 秒里的（停顿之前的不算）
        // 时间有序，拟合窗口是环形缓冲区的后缀。两遍直接读取，不分配临时 Vec。
        let end = first + n;
        let mut begin = end - 1;
        while begin > first && tn - self.t[self.idx(begin - 1)] <= RESAMPLE_FIT {
            begin -= 1;
        }
        let count = end - begin;
        if count < 2 {
            return Some(xn);
        }
        let fit = (begin..end).map(|k| {
            let i = self.idx(k);
            (self.t[i] - tn, f64::from(self.x[i]))
        });
        let gaps = (count - 1).min(4);
        let gap = (tn - self.t[self.idx(end - 1 - gaps)]) / gaps as f64;
        let now = if at >= o { at.duration_since(o).as_secs_f64() } else { -o.duration_since(at).as_secs_f64() };
        let h = (now - tn - 0.5 * gap).clamp(-RESAMPLE_FIT, 0.5 * gap);
        let m = count as f64;
        let (st, sx) = fit.clone().fold((0.0, 0.0), |(a, b), (t, x)| (a + t, b + x));
        let (mt, mx) = (st / m, sx / m);
        let (stt, stx) = fit.clone().fold((0.0, 0.0), |(a, b), (t, x)| (a + (t - mt) * (t - mt), b + (t - mt) * (x - mx)));
        if stt <= 1e-12 {
            return Some(xn);
        }
        let slope = stx / stt;
        Some((mx + slope * (h - mt)) as f32)
    }
}

/// 重采样拟合的时长（秒）：比事件间隔长得多，压得住噪声；又短得跟得上手指的加减速
const RESAMPLE_FIT: f64 = 0.04;

#[cfg(test)]
mod tests {
    use super::VelocityTracker;
    use std::time::{Duration, Instant};

    fn at(t0: Instant, s: f64) -> Instant {
        t0 + Duration::from_secs_f64(s)
    }

    #[test]
    fn constant_speed_is_exact() {
        let t0 = Instant::now();
        for hz in [60.0, 120.0, 240.0, 1000.0] {
            let mut v = VelocityTracker::new();
            for k in 0..40 {
                let s = f64::from(k) / hz;
                v.add(at(t0, s), (1500.0 * s) as f32);
            }
            assert!((v.velocity() - 1500.0).abs() < 1.0, "{hz}Hz: {}", v.velocity());
        }
    }

    /// 一批里几乎同时处理的采样（安卓一帧交过来两三个、桌面画帧时排队的鼠标事件）按处理时刻记的话：
    /// 只留每批最后的位置，速度仍是真实的速度（以前的逐步平均在这里算出约两倍）
    #[test]
    fn batched_samples_do_not_inflate_speed() {
        let t0 = Instant::now();
        let mut v = VelocityTracker::new();
        let frame = 1.0 / 60.0;
        for f in 0..12 {
            let s = f64::from(f) * frame;
            // 这一帧里的两个触点（120Hz）在同一刻处理
            for (j, us) in [(0.5, 3), (1.0, 40)] {
                v.add(at(t0, s) + Duration::from_micros(us), (900.0 * (s - frame * (1.0 - j))) as f32);
            }
        }
        assert!((v.velocity() - 900.0).abs() < 10.0, "{}", v.velocity());
    }

    /// 甩动是在加速的：二次拟合在最新处的斜率跟得上，直线拟合会落后一截
    #[test]
    fn accelerating_flick_is_tracked_at_its_latest_speed() {
        let t0 = Instant::now();
        let mut v = VelocityTracker::new();
        // x = a·t²/2，a = 30000px/s²，在 0.12s 时速度 3600px/s
        for k in 0..=15 {
            let s = f64::from(k) * 0.008;
            v.add(at(t0, s), (15000.0 * s * s) as f32);
        }
        assert!((v.velocity() - 3600.0).abs() < 20.0, "{}", v.velocity());
    }

    #[test]
    fn noise_stays_small_and_a_pause_resets() {
        let t0 = Instant::now();
        let mut v = VelocityTracker::new();
        // 整像素量化的 1000Hz 鼠标，800px/s
        for k in 0..200 {
            let s = f64::from(k) * 0.001;
            v.add(at(t0, s), (800.0 * s).round() as f32);
        }
        assert!((v.velocity() - 800.0).abs() < 40.0, "{}", v.velocity());
        // 停了 60ms 再动一下：之前那段不算
        v.add(at(t0, 0.26), 160.0);
        assert_eq!(v.velocity(), 0.0, "停顿之后只有一个采样");
        assert_eq!(v.velocity_at(at(t0, 0.31)), 0.0, "最新采样已经过去好久");
        v.add(at(t0, 0.27), 162.0);
        assert!((v.velocity() - 200.0).abs() < 1e-2, "{}", v.velocity());
    }

    /// 60Hz 的事件、144Hz 的帧：按帧的时刻取的位置每帧挪得一样多，画最新事件的一帧挪两格、一帧不动
    #[test]
    fn resampled_frames_move_evenly() {
        let t0 = Instant::now();
        let mut v = VelocityTracker::new();
        let (ev, fr) = (1.0 / 60.0, 1.0 / 144.0);
        let mut steps = Vec::new();
        let mut last = None;
        let mut next_ev = 0.0;
        for f in 0..100 {
            let s = 0.2 + f64::from(f) * fr;
            while next_ev <= s {
                v.add(at(t0, next_ev), (900.0 * next_ev) as f32);
                next_ev += ev;
            }
            let x = v.resample(at(t0, s)).unwrap();
            if let Some(l) = last {
                steps.push(x - l);
            }
            last = Some(x);
        }
        let want = (900.0 * fr) as f32;
        for d in steps {
            assert!((d - want).abs() < 0.05 * want, "一帧挪了 {d}，应为 {want}");
        }
    }

    /// 手停下（事件不再来）：停在往前推半个间隔的地方，之后一直不动、不往回跳
    #[test]
    fn resample_holds_after_the_last_event() {
        let t0 = Instant::now();
        let mut v = VelocityTracker::new();
        for k in 0..20 {
            let s = f64::from(k) / 120.0;
            v.add(at(t0, s), (600.0 * s) as f32);
        }
        let tn = 19.0 / 120.0;
        let held = v.resample(at(t0, tn + 0.01)).unwrap();
        assert!((held - (600.0 * (tn + 0.5 / 120.0)) as f32).abs() < 0.01, "{held}");
        for later in [0.02, 0.05, 0.5] {
            assert_eq!(v.resample(at(t0, tn + later)).unwrap(), held);
        }
        assert_eq!(VelocityTracker::new().resample(t0), None);
        let mut one = VelocityTracker::new();
        one.add(t0, 7.0);
        assert_eq!(one.resample(at(t0, 0.1)), Some(7.0));
    }
}
