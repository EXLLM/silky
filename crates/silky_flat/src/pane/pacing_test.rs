//! 帧节奏的测试。

use super::*;

#[test]
fn two_misses_switch_to_rendering_ahead() {
    let t = Duration::from_micros(6944);
    let mut at = Instant::now();
    let mut p = AheadPacing::new();
    let mut step = |p: &mut AheadPacing, gap: Duration, chained: bool| {
        at += gap;
        p.begin(at, chained, true, Some(t))
    };
    assert!(!step(&mut p, t, false), "一串帧的第一帧直接呈现");
    for _ in 0..200 {
        assert!(!step(&mut p, t, true), "没掉帧时不切换");
    }
    assert!(!step(&mut p, t * 2, true), "偶尔一次不算");
    for _ in 0..MISS_WINDOW {
        assert!(!step(&mut p, t, true));
    }
    assert!(!step(&mut p, t * 2, true), "隔得够远的两次也不算");
    assert!(step(&mut p, t * 2, true), "连着赶不上就切换");
    assert!(step(&mut p, t, true), "切换之后一直提前画");
    assert!(step(&mut p, t, false), "还在提前画的那一阵里：新一串帧的头一帧也提前画，第二帧不必中途切换");
    assert!(step(&mut p, t, true), "动画接着动画：不用再掉帧");
    assert!(!step(&mut p, AHEAD_HOLD * 2, false), "停了足够久：回到现画");
    assert!(!step(&mut p, t, true));
}

#[test]
fn hidden_windows_and_unknown_refresh_do_not_switch() {
    let t = Duration::from_micros(16_667);
    let mut at = Instant::now();
    let mut p = AheadPacing::new();
    for _ in 0..8 {
        at += t * 30;
        assert!(!p.begin(at, true, true, Some(t)), "窗口被遮住：隔得再久也不是一帧画得慢");
    }
    let mut p = AheadPacing::new();
    for _ in 0..8 {
        at += t * 2;
        assert!(!p.begin(at, true, true, None), "不靠帧回调定节奏的平台");
    }
}

/// 动画停下以后天空（定时器隔一阵重放）一直在出帧：这些帧不算动画，停够了照样回到现画，下一串帧的头一帧直接呈现
#[test]
fn paced_replays_do_not_keep_rendering_ahead() {
    let t = Duration::from_micros(16_667);
    let mut at = Instant::now();
    let mut p = AheadPacing::new();
    for gap in [t, t * 2, t * 2] {
        at += gap;
        p.begin(at, true, true, Some(t));
    }
    at += t;
    assert!(p.begin(at, true, true, Some(t)), "掉了两次帧：提前画");
    for _ in 0..200 {
        at += Duration::from_millis(34);
        assert!(!p.begin(at, false, false, Some(t)), "定时器重放的帧照常现画");
    }
    at += t;
    assert!(!p.begin(at, false, true, Some(t)), "离上一帧动画已经好几秒：回到现画");
    at += t;
    assert!(!p.begin(at, true, true, Some(t)));
}

/// 由垂直同步回调驱动：从回调到达（这一帧开始）算起、提前半个周期要，等来的正是 n 个周期之后的那次回调，
/// 与这一帧画了多久无关；要的间隔按周期取整
#[test]
fn paced_frames_land_on_the_intended_vsync() {
    let p = Duration::from_nanos(16_666_667);
    let v0 = Instant::now();
    let late = Duration::from_micros(300);
    let began = v0 + late;
    let cases = [(p * 2, 2u32), (Duration::from_millis(32), 2), (Duration::from_secs_f64(1.0 / 24.0), 2), (Duration::from_millis(5), 1)];
    for (every, n) in cases {
        let (at, due) = paced_next(every, began, None, Some(p), true);
        assert!(at > v0 + p * (n - 1) + late && at < v0 + p * n, "{every:?}：要帧的时刻落在第 {n} 次回调前的那个周期里");
        assert_eq!(due, began + p * n);
    }
    // 144Hz 屏上 30 帧的视频：按四个周期，不拉长到五个、跳过视频帧
    let fast = Duration::from_nanos(6_944_444);
    let (_, due) = paced_next(Duration::from_secs_f64(1.0 / 30.0), began, None, Some(fast), true);
    assert_eq!(due, began + fast * 4);
}

/// 不靠回调的平台：接着上一次定下的时刻走，定时器、事件循环每次晚到一点也不累积；落后太多就从这一帧重新算
#[test]
fn paced_frames_keep_a_steady_grid_without_vsync_callbacks() {
    let p = Duration::from_nanos(16_666_667);
    let every = Duration::from_millis(32);
    let t0 = Instant::now();
    let (mut at, mut due) = paced_next(every, t0, None, Some(p), false);
    assert_eq!((at, due), (t0 + p * 2, t0 + p * 2));
    for k in 2..200u32 {
        // 定时器到了 0.6 ms 之后才开始画
        let began = at + Duration::from_micros(600);
        (at, due) = paced_next(every, began, Some(due), Some(p), false);
        assert_eq!(due, t0 + p * (2 * k), "第 {k} 帧");
    }
    let began = due + p * 3;
    let (_, next) = paced_next(every, began, Some(due), Some(p), false);
    assert_eq!(next, began + p * 2, "卡了一下：从这一帧重新算");
    let (at, _) = paced_next(every, t0, None, None, false);
    assert_eq!(at, t0 + every, "不知道刷新周期：照要的间隔");
}
