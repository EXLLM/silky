//! swipe.rs 的测试。

use super::{Swipe, SNAP_AT, SNAP_VIS, SWIPE_END, UNSNAP_AT};
use silky_flat::Str;
use std::time::{Duration, Instant};

/// 一帧帧走 2 秒：从上一次推进到的时刻接着走（测试里推进的时刻比此刻还晚）
    fn settle(s: &mut Swipe) {
        let mut t = silky_flat::now();
        while silky_flat::ease::secs(t) < s.at {
            t += Duration::from_micros(8333);
        }
        for _ in 0..240 {
            t += Duration::from_micros(8333);
            s.step(t);
        }
    }

    #[test]
    fn drag_eases_in_slow_then_fast() {
        let mut s = Swipe::new();
        s.press(1, "a".into(), 0.0);
        let mut at = |r: f32| {
            s.drag_to(r);
            settle(&mut s);
            s.offset(1)
        };
        let (a, b, c) = (at(SNAP_AT * 0.25), at(SNAP_AT * 0.5), at(SNAP_AT * 0.75));
        assert!(a < SNAP_AT * 0.25 * 0.3, "起步明显慢于手指：{a}");
        assert!(b - a < c - b, "越拖越快：{a} {b} {c}");
        assert!((c - SNAP_VIS * 0.5625).abs() < 0.1);
    }

    #[test]
    fn short_drag_springs_back_and_past_threshold_goes_to_the_end() {
        let mut s = Swipe::new();
        s.press(1, "a".into(), 100.0);
        s.drag_to(100.0 + SNAP_AT * 0.8);
        s.release();
        settle(&mut s);
        assert!(!s.is_open() && !s.card_visible(), "没到门限：行与卡片推回原位");
        assert!(!s.take_click(), "拖动过的按压不再触发点击");

        s.press(1, "a".into(), 100.0);
        s.drag_to(100.0 + SNAP_AT + 1.0);
        settle(&mut s);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1, "过了门限不等松手就滑到底");
        s.drag_to(100.0 + SNAP_AT * 2.0);
        settle(&mut s);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1, "到底后不再跟手");
        s.release();
        settle(&mut s);
        assert!(s.is_open() && (s.card_progress() - 1.0).abs() < 1e-3, "松手后停在底部，卡片完整拉出");
        assert_eq!(s.confirm(), Some(1));
        settle(&mut s);
        assert!(!s.card_visible());
    }

    #[test]
    fn dragging_back_inside_the_threshold_cancels() {
        let mut s = Swipe::new();
        s.press(1, "a".into(), 0.0);
        s.drag_to(SNAP_AT + 10.0);
        s.drag_to(SNAP_AT * 0.7);
        settle(&mut s);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1, "门限附近的回退不取消");
        s.drag_to(SNAP_AT * 0.3);
        s.release();
        settle(&mut s);
        assert!(!s.is_open() && s.offset(1) == 0.0, "退回门限一半以内松手：收起");
    }

    #[test]
    fn pressing_an_open_row_keeps_it_open_unless_dragged_back() {
        let mut s = Swipe::new();
        s.open_card(4, "d".into());
        settle(&mut s);
        s.press(4, "d".into(), 50.0);
        s.drag_to(80.0);
        s.release();
        settle(&mut s);
        assert!(s.is_open(), "开着时再往右拖：保持到底");
        s.press(4, "d".into(), 50.0);
        s.drag_to(50.0 - SNAP_AT * 0.6);
        s.release();
        settle(&mut s);
        assert!(!s.is_open() && !s.card_visible(), "往回拖过一半：收起");
    }

    #[test]
    fn switching_rows_pushes_the_old_one_back_smoothly() {
        let mut s = Swipe::new();
        let mut t = silky_flat::now();
        let mut adv = |s: &mut Swipe, frames: usize| {
            for _ in 0..frames {
                t += Duration::from_micros(8333);
                s.step(t);
            }
        };
        s.open_card(1, "a".into());
        adv(&mut s, 240);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1);
        // 卡片开着时按住另一行：旧行不跳回原位，而是从此刻的位移开始往回推
        s.press(2, "b".into(), 0.0);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1, "按下的那一刻旧行还在原处");
        let (mut prev, mut moving) = (s.offset(1), 0);
        for _ in 0..240 {
            adv(&mut s, 1);
            let x = s.offset(1);
            assert!(x <= prev + 1e-3, "单调推回：{prev} → {x}");
            moving += usize::from(x < prev - 0.01);
            prev = x;
        }
        assert!(moving > 10, "推回是一段连续的动画，不是一两帧跳过去：{moving}");
        assert_eq!(s.offset(1), 0.0);
        assert!(!s.is_open() && s.take_click(), "没拖动过：照常打开对话");

        // 推回途中又按住它：从此刻的位置接着来
        s.open_card(1, "a".into());
        adv(&mut s, 240);
        s.press(2, "b".into(), 0.0);
        adv(&mut s, 6);
        let mid = s.offset(1);
        assert!(mid > 1.0 && mid < SWIPE_END, "{mid}");
        s.press(1, "a".into(), 0.0);
        assert!((s.offset(1) - mid).abs() < 1e-3, "不从 0 重来");
    }

    #[test]
    fn moving_onto_another_row_and_swiping_drags_that_row() {
        let mut s = Swipe::new();
        let row = |id: u64| Some((id, Str::from(format!("r{id}"))));
        s.press(1, "r1".into(), 100.0);
        s.drag_over(row(1), 100.0 + SNAP_AT + 10.0);
        settle(&mut s);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1);
        // 不松手移到第二行：只是路过时第一行的卡片照旧开着，横着动也不再拖第一行
        s.drag_over(row(2), 240.0);
        s.drag_over(row(2), 150.0);
        settle(&mut s);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1, "移开后第一行停在底部，不跟着往回拖");
        assert_eq!(s.offset(2), 0.0);
        // 在第二行上往右划：拖动交给第二行，起点是光标在它上面时最靠左的位置；第一行连同卡片推回
        s.drag_over(row(2), 150.0 + SNAP_AT + 5.0);
        settle(&mut s);
        assert_eq!(s.offset(1), 0.0, "被换下的第一行推回原位");
        assert!((s.offset(2) - SWIPE_END).abs() < 0.1, "第二行跟着划到底：{}", s.offset(2));
        s.release();
        settle(&mut s);
        assert!(s.is_open());
        assert_eq!(s.confirm(), Some(2), "确认删除的是光标所在的第二行");
    }

    #[test]
    fn leaving_the_row_stops_following_and_coming_back_resumes() {
        let mut s = Swipe::new();
        let row = |id: u64| Some((id, Str::from("a")));
        s.press(1, "a".into(), 0.0);
        s.drag_over(row(1), SNAP_AT * 0.8);
        s.drag_over(None, SNAP_AT * 0.9);
        s.drag_over(None, SNAP_AT * 3.0);
        settle(&mut s);
        assert!(!s.is_open() && s.offset(1) == 0.0, "没过门限就移开：推回，之后横着动不再拖它");
        s.drag_over(row(1), 300.0);
        s.drag_over(row(1), 300.0 + SNAP_AT + 1.0);
        settle(&mut s);
        assert!((s.offset(1) - SWIPE_END).abs() < 0.1, "移回来从此刻的位置接着拖");
        // 过了门限后移开再松手：停在底部等待确认
        s.drag_over(None, 0.0);
        s.release();
        settle(&mut s);
        assert!(s.is_open() && !s.take_click());
        // 按住开着的一行、没横着拖就移开（不算点击）：卡片照旧开着
        s.press(1, "a".into(), 0.0);
        s.drag_over(row(2), 2.0);
        s.release();
        settle(&mut s);
        assert!(s.is_open(), "按下后直接移开：开着的卡片保持");
        // 划开后移到另一行、没在那一行上划就松手：卡片仍开着
        s.close();
        settle(&mut s);
        s.press(3, "c".into(), 0.0);
        s.drag_over(row(3), SNAP_AT + 1.0);
        s.drag_over(row(4), SNAP_AT + 1.0);
        s.release();
        settle(&mut s);
        assert!(s.is_open() && (s.offset(3) - SWIPE_END).abs() < 0.1);
        assert_eq!(s.offset(4), 0.0);
    }

    #[test]
    fn tiny_motion_is_still_a_click_and_left_drag_does_nothing() {
        let mut s = Swipe::new();
        s.press(2, "b".into(), 50.0);
        s.drag_to(53.0);
        s.release();
        assert!(s.take_click());
        s.press(2, "b".into(), 50.0);
        s.drag_to(-100.0);
        s.release();
        settle(&mut s);
        assert!(!s.is_open() && s.offset(2) == 0.0);
    }

    /// 手势状态机：什么顺序的按下、移动、松手、换行都不能让位移变成 NaN，或者越过行程
    #[test]
    fn random_gestures_stay_in_range() {
        use crate::view::chat::msg_actions::{MsgActions, BAR_H};
        let (rounds, mut below) = crate::tests::fuzz_rng("SILKY_FUZZ_ROUNDS", 200);
        for _ in 0..rounds {
            let mut t = silky_flat::now();
            let (mut sw, mut ma) = (Swipe::new(), MsgActions::new());
            for _ in 0..300 {
                let (id, x) = (below(4) as u64, below(600) as f32 - 100.0);
                match below(10) {
                    0 => sw.press(id, "t".into(), x),
                    1 => sw.drag_to(x),
                    2 => sw.drag_over(if below(3) == 0 { None } else { Some((id, "t".into())) }, x),
                    3 => sw.release(),
                    4 => sw.close(),
                    5 => sw.open_card(id, "t".into()),
                    6 => { sw.confirm(); }
                    _ => {}
                }
                match below(7) {
                    0 => ma.press(id, x),
                    1 => ma.drag_to(x),
                    2 => ma.release(),
                    3 => ma.toggle(id),
                    4 => ma.close(),
                    _ => {}
                }
                t += Duration::from_micros(4000 + below(30_000) as u64);
                sw.step(t);
                ma.step(t);
                for id in 0..4 {
                    let d = sw.offset(id);
                    assert!(d.is_finite() && (0.0..=SWIPE_END + 1.0).contains(&d), "行的位移 {d}");
                    let p = sw.progress_of(id);
                    assert!((0.0..=1.0).contains(&p));
                    let r = ma.reveal_of(id);
                    assert!(r.area.is_finite() && (0.0..=BAR_H).contains(&r.area) && r.offset.is_finite() && r.offset >= -BAR_H, "{r:?}");
                }
                assert!(ma.engaged().count() <= 16 && sw.cards().count() <= 5, "收回中的行不能越积越多");
            }
            // 松手、收起后一切归位，不再要帧
            sw.release();
            sw.close();
            ma.release();
            ma.close();
            for _ in 0..600 {
                t += Duration::from_millis(16);
                sw.step(t);
                ma.step(t);
            }
            assert!(!ma.animating(), "工具栏停不下来");
            assert!(!sw.step(t + Duration::from_millis(16)), "拖动删除停不下来");
            for id in 0..4 {
                // 落定门限以内就算收起（界面按 area > 0.05 判断有没有露出）
                assert!(sw.offset(id) < 0.05 && ma.reveal_of(id).area < 0.05, "第 {id} 行：位移 {}，工具栏 {:?}，有卡片 {}", sw.offset(id), ma.reveal_of(id), sw.cards().count());
            }
        }
    }

    /// 匀速快拖（1000Hz 的鼠标、120Hz 的帧）到门限之前：目标先慢后快，行只会越走越快。
    /// 以前落后一过 CATCH_GAP 角频率就从 HAND_OMEGA 掉到 CATCH_OMEGA，行在拉出卡片的途中顿一下
    #[test]
    fn fast_drag_never_stalls_before_the_threshold() {
        for speed in [600.0_f32, 1000.0, 1600.0] {
            let t0 = Instant::now();
            let mut s = Swipe::new();
            s.press_at(1, "a".into(), 0.0, t0);
            let (mut last, mut step) = (0.0_f32, 0.0_f32);
            for k in 1..1000u64 {
                let t = t0 + Duration::from_millis(k);
                let x = speed * k as f32 / 1000.0;
                if x >= SNAP_AT * 0.97 {
                    break;
                }
                s.drag_to_at(x, t);
                if k % 8 == 0 {
                    s.step(t);
                    let d = s.offset(1);
                    if d > 1.0 {
                        assert!(d - last >= step * 0.9, "{speed}px/s，{k}ms：这一帧走了 {}，上一帧 {step}", d - last);
                    }
                    (step, last) = (d - last, d);
                }
            }
        }
    }

    /// 光标从 x0 匀速拖到 x1（用时 secs，1000Hz 的鼠标），在 x1 松手
    fn stroke(s: &mut Swipe, x0: f32, x1: f32, secs: f32, t0: Instant) -> Instant {
        let n = (secs * 1000.0) as u32;
        let mut t = t0;
        for k in 1..=n {
            t = t0 + Duration::from_millis(u64::from(k));
            s.drag_to_at(x0 + (x1 - x0) * k as f32 / n as f32, t);
        }
        s.release_at(t);
        t
    }

    /// 没拖到门限、但往右甩了一下松手：照样滑到底。同样的距离慢慢拖过去松手：推回原位。
    /// 到了底又往回一甩：收回去；往回慢慢挪一点再松手：还停在底
    #[test]
    fn a_flick_counts_by_where_it_would_land() {
        let t0 = Instant::now();
        let reach = SNAP_AT * 0.6;
        for (secs, open) in [(0.05_f32, true), (0.6, false)] {
            let mut s = Swipe::new();
            s.press_at(1, "a".into(), 100.0, t0);
            stroke(&mut s, 100.0, 100.0 + reach, secs, t0);
            settle(&mut s);
            assert_eq!(s.is_open(), open, "{reach}px 用 {secs}s 拖过去松手");
        }
        for (secs, open) in [(0.04_f32, false), (0.6, true)] {
            let mut s = Swipe::new();
            s.press_at(1, "a".into(), 100.0, t0);
            let t1 = stroke(&mut s, 100.0, 100.0 + SNAP_AT * 1.2, 0.3, t0);
            settle(&mut s);
            assert!(s.is_open());
            let t2 = t1 + Duration::from_secs(1);
            s.press_at(1, "a".into(), 300.0, t2);
            // 往回挪到门限的 (UNSNAP_AT + 0.05) 处：还没退过恢复跟手的那条线
            stroke(&mut s, 300.0, 300.0 - SNAP_AT * (1.0 - UNSNAP_AT - 0.05), secs, t2);
            settle(&mut s);
            assert_eq!(s.is_open(), open, "到底之后往回用 {secs}s 挪过去松手");
        }
    }
