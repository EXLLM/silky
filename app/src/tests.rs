use std::time::{Duration, Instant};

use silky_flat::{ease::secs, hsl, TouchPhase};

use crate::consts::*;
use crate::motion::scroll::{Scroll, ScrollMode};
use crate::text::height_index::{measure_budget, HeightIndex, Seg};
use crate::text::message::{Message, Role, BOX_PAD};
use crate::theme::{caret_color, glow_color, Theme};
use crate::util::{grapheme_prefix, sanitize_text, squeeze_preedit};
use silky_flat::Edit;

/// 推进一帧（16ms）
fn tick(m: &mut Message, t: &mut Instant) {
    *t += Duration::from_millis(16);
    m.advance(0.016, *t);
}

fn run(m: &mut Message, from: Instant, ms: u64) -> Instant {
    let mut t = from;
    for _ in 0..(ms / 8) {
        t += Duration::from_millis(8);
        m.advance(0.008, t);
    }
    t
}

#[test]
fn p0_1_message_prepare_zero_shown_returns_transparent_highlight() {
    let mut m = Message::streaming(1, Role::Assistant);
    m.push("Hello, World!", Instant::now());
    m.shown = 0.0;
    let hl = m.prepare(hsl(0.0, 0.0, 0.0, 1.0));
    assert!(!hl.is_empty());
    assert_eq!(hl[0].0, 0..m.text.len());
    assert_eq!(hl[0].1.a, 0.0);
}

#[test]
fn p0_2_truncation_always_sets_done() {
    let mut m = Message::streaming(1, Role::Assistant);
    let huge_chunk = "x".repeat(DEFAULT_MESSAGE_BYTES + 512);
    m.push(&huge_chunk, Instant::now());
    assert!(m.done);
    assert!(m.text.ends_with(TRUNC_MARK));
    assert!(m.text.len() <= DEFAULT_MESSAGE_BYTES);
}

#[test]
fn p1_6_height_index_conservation() {
    let mut idx = HeightIndex::new();
    let msgs = vec![
        Message::completed(1, Role::User, "Msg 1"),
        Message::completed(2, Role::Assistant, "Msg 2 long response line\nline 2"),
        Message::completed(3, Role::User, "Msg 3"),
    ];
    idx.sync(&msgs, 0, &[], 1, 0.0, false);

    let mut plan = Vec::new();
    idx.plan_keep(0.0, 1000.0, 0.0, 1000.0, &[], &mut plan);

    let mut total_calc = PAD_PX * 2.0 - GAP_PX;
    for seg in &plan {
        total_calc += GAP_PX;
        match *seg {
            Seg::Show(idx_m) => total_calc += idx.h[idx_m],
            Seg::Skip(h) => total_calc += h,
            Seg::Measure(_) => {}
        }
    }
    assert!((total_calc - idx.total_height()).abs() < 1.0);
}

#[test]
fn scroll_moved_enters_drag_and_times_out_to_fling() {
    let mut s = Scroll::new();
    s.observe(2000.0, 500.0);
    let now = Instant::now();

    s.pan(15.0, TouchPhase::Moved);
    assert_eq!(s.mode, ScrollMode::Drag);

    s.step(0.016, now + Duration::from_millis(200));
    assert_eq!(s.mode, ScrollMode::Fling);
}

#[test]
fn scroll_ignores_non_finite_pan_deltas() {
    let t0 = Instant::now();
    let mut s = settled_scroll(t0);
    let mut t = t0;
    for dy in [f32::NAN, 12.0, f32::INFINITY, f32::NEG_INFINITY] {
        t += Duration::from_millis(10);
        s.pan_at(dy, TouchPhase::Moved, t);
    }
    assert!(s.pos.is_finite() && s.vel.is_finite(), "{} {}", s.pos, s.vel);
    for _ in 0..200 {
        t += Duration::from_millis(16);
        s.step(0.016, t);
    }
    assert!(s.offset_px().is_finite() && s.idle(), "之后照常停稳");
}

#[test]
fn input_undo_and_redo_symmetry() {
    let mut s = Edit::new();
    s.insert("first");
    s.insert(" second");
    assert_eq!(s.text, "first second");

    assert!(s.undo());
    assert_eq!(s.text, "first");

    assert!(s.redo());
    assert_eq!(s.text, "first second");
}

#[test]
fn snap_grapheme_wide_cluster() {
    let mut s = Edit::new();
    s.insert("A 👨‍👩‍👧‍👦 B");
    let start = 2;
    let end = 27;

    assert_eq!(s.snap_grapheme(start), start);
    assert_eq!(s.snap_grapheme(start + 2), start);
    assert_eq!(s.snap_grapheme(end - 2), end);
}

#[test]
fn s1_stalled_stream_fades_fully_then_resumes_without_pop() {
    let fg = hsl(0.0, 0.0, 0.0, 1.0);
    let mut m = Message::streaming(1, Role::Assistant);
    let t0 = Instant::now();
    m.push("hello", t0);
    let t = run(&mut m, t0, 5000);

    assert!(m.quiet());
    assert!(!m.finalized);
    assert!(m.prepare(fg).is_empty());

    let old = m.text.len();
    m.push(" world", t);
    assert!(!m.quiet());
    let hl = m.prepare(fg);
    assert!(hl.iter().all(|(r, _)| r.start >= old));
    assert!(hl.iter().any(|(r, s)| r.end == m.text.len() && s.a == 0.0));
}

#[test]
fn waiting_for_first_chunk_needs_no_frames() {
    let mut m = Message::streaming(1, Role::Assistant);
    let t0 = Instant::now();
    let t = run(&mut m, t0, 2000);
    assert!(m.quiet(), "入场动画结束后，等待首字期间不再请求动画帧");
    assert_eq!(m.shown, 0.0);
    m.push("hi", t);
    assert!(!m.quiet(), "首字到达立即恢复逐帧推进");
}

#[test]
fn m3_crlf_split_across_chunks() {
    let mut m = Message::streaming(1, Role::Assistant);
    let t = Instant::now();
    m.push("a\r", t);
    m.push("\nb", t);
    assert_eq!(m.text, "a\nb");
}

#[test]
fn m3_untrusted_controls_and_bidi_stripped() {
    let mut m = Message::streaming(1, Role::Assistant);
    m.push("x\u{0}\u{1b}\u{202E}y\tz", Instant::now());
    assert_eq!(m.text, "xy\tz");
}

#[test]
fn m1_huge_paste_is_bounded() {
    let mut s = Edit::new();
    s.insert(&"x".repeat(10_000_000));
    assert_eq!(s.text.len(), DEFAULT_INPUT_BYTES);
}

#[test]
fn m1_custom_message_limit_is_honored() {
    let mut m = Message::streaming_with_limit(1, Role::Assistant, 128);
    m.push(&"x".repeat(4096), Instant::now());
    assert!(m.done);
    assert!(m.text.ends_with(TRUNC_MARK));
    assert!(m.text.len() <= 128, "{}", m.text.len());
    // 从记录恢复的长回复也按设置的上限截断
    let r = Message::restored_with_limit(2, Role::Assistant, "y".repeat(4096), 128);
    assert!(r.text.len() <= 128, "{}", r.text.len());
    assert_eq!(Message::completed(3, Role::User, "hi").text, "hi");
}

#[test]
fn m1_input_limits_track_settings() {
    let mut s = Edit::new();
    s.set_limits(64, 64);
    s.insert(&"z".repeat(1024));
    assert_eq!(s.text.len(), 64);
    // 编辑一条长回复:当前上限放宽到消息上限
    s.set_limits(64, 4096);
    s.take();
    s.insert(&"z".repeat(4096));
    assert_eq!(s.text.len(), 4096);
    // 消息上限比输入上限还小时按更小的那个截断
    let mut s = Edit::new();
    s.set_limits(32, 16);
    s.insert(&"z".repeat(1024));
    assert_eq!(s.text.len(), 32, "默认上限不低于 1 且当前上限不低于默认");
    // 配置成 0 也至少留 1 字节,不至于一个字都打不进去
    let mut s = Edit::new();
    s.set_limits(0, 0);
    s.insert("z");
    assert_eq!(s.text, "z");
}

#[test]
fn m1_editing_a_long_reply_still_accepts_typing() {
    // 回复比输入框的上限长：载入编辑后照样能打字，上限放宽到消息上限
    let long = "字".repeat(DEFAULT_INPUT_BYTES / 3 + 100);
    let mut s = Edit::new();
    s.reset_to(&long);
    s.insert("x");
    assert_eq!(s.text.len(), long.len(), "默认上限下打不进去");
    s.set_max_bytes(DEFAULT_MESSAGE_BYTES);
    s.insert("x");
    assert_eq!(s.text.len(), long.len() + 1);
    s.insert(&"y".repeat(DEFAULT_MESSAGE_BYTES));
    assert_eq!(s.text.len(), DEFAULT_MESSAGE_BYTES, "放宽后仍有上限");
    s.set_max_bytes(0);
    s.take();
    s.insert(&"z".repeat(DEFAULT_MESSAGE_BYTES));
    assert_eq!(s.text.len(), DEFAULT_INPUT_BYTES, "上限不会低于输入框的默认值");
}

#[test]
fn m2_undo_coalesces_typing_by_word() {
    let mut s = Edit::new();
    for c in ["a", "b", "c", " ", "d"] { s.insert(c); }
    assert!(s.undo()); assert_eq!(s.text, "abc ");
    assert!(s.undo()); assert_eq!(s.text, "abc");
    assert!(s.undo()); assert_eq!(s.text, "");
    assert!(!s.undo());
}

#[test]
fn m2_noop_edit_not_recorded() {
    let mut s = Edit::new();
    s.backspace();
    assert!(!s.undo());
}

#[test]
fn m4_snap_long_zalgo_cluster() {
    let mut s = Edit::new();
    let cluster: String = std::iter::once('e').chain(std::iter::repeat_n('\u{0301}', 60)).collect();
    s.insert(&format!("A{cluster}B"));
    let end = 1 + cluster.len();
    assert_eq!(s.snap_grapheme(3), 1);
    assert_eq!(s.snap_grapheme(end - 2), end);
}

#[test]
fn util_sanitize_and_prefix() {
    assert!(matches!(sanitize_text("plain", true), std::borrow::Cow::Borrowed(_)));
    assert_eq!(sanitize_text("a\r\nb\rc", false), "a\nb\nc");
    assert_eq!(grapheme_prefix("ab👨‍👩‍👧", 5), "ab");
}

#[test]
fn p0_done_after_full_fade_still_finalizes() {
    let mut m = Message::streaming(1, Role::Assistant);
    let t0 = Instant::now();
    m.push("hello", t0);
    let t = run(&mut m, t0, 5000);
    assert!(m.quiet() && !m.finalized);
    m.mark_done();
    m.advance(0.016, t + Duration::from_millis(16));
    assert!(m.finalized);
    assert!(m.off.is_empty());
}

#[test]
fn height_index_remove_keeps_measured_heights() {
    let mut idx = HeightIndex::new();
    let msgs = vec![
        Message::completed(1, Role::User, "Msg 1"),
        Message::completed(2, Role::Assistant, "Msg 2"),
        Message::completed(3, Role::User, "Msg 3"),
    ];
    idx.sync(&msgs, 0, &[], 1, 0.0, false);
    let h1 = idx.h[1];
    let h2 = idx.h[2];
    idx.remove_sorted(&[0]);
    assert_eq!(idx.h.len(), 2);
    assert_eq!(idx.h[0], h1);
    assert_eq!(idx.h[1], h2);
    assert_eq!(idx.top[0], PAD_PX as f64);
    assert_eq!(idx.top[1], PAD_PX as f64 + h1 as f64 + GAP_PX as f64);
}

#[test]
fn sanitize_strips_lrm_and_line_separator() {
    assert_eq!(sanitize_text("a\u{200F}b\u{2028}c", true), "ab\nc");
    assert_eq!(sanitize_text("a\u{FEFF}b", false), "ab");
}

#[test]
fn caret_color_matches_glow_tint_and_contrast() {
    let t = Theme::default();
    let c = caret_color(&t, 1.0, 1.0);
    let g = glow_color(&t, 1.0);
    assert_eq!((c.h, c.s, c.l), (g.h, g.s, g.l));
    assert!(c.a > g.a && c.a < 0.6);
}

#[test]
fn hold_pauses_bottom_follow_and_resumes_it() {
    let t0 = Instant::now();
    let mut s = settled_scroll(t0);
    let mut t = t0;
    let mut run = |s: &mut Scroll, frames: usize| {
        for _ in 0..frames {
            t += Duration::from_micros(8333);
            s.observe(20_044.0, 500.0);
            s.step(1.0 / 120.0, t);
        }
    };
    let at = s.offset_px();
    s.set_hold(true);
    run(&mut s, 120);
    assert!((s.offset_px() - at).abs() < 0.01, "暂停时内容变高，视口原地不动");
    s.set_hold(false);
    run(&mut s, 240);
    assert!((s.offset_px() - s.max()).abs() < 0.5, "恢复后回到底部继续吸附");

    // 暂停期间用户自己滚动过：恢复时不再拉回底部
    s.set_hold(true);
    s.wheel_lines(2.0);
    s.set_hold(false);
    run(&mut s, 240);
    assert!(s.offset_px() < s.max() - 50.0);
}

#[test]
fn bounce_back_overshoot_settles_without_dead_stop() {
    let mut s = Scroll::new();
    s.observe(2000.0, 500.0);
    let t0 = Instant::now();
    for _ in 0..300 {
        s.step(0.016, t0);
    }
    let max = s.max();

    s.wheel_lines(-2.0);
    assert_eq!(s.mode, ScrollMode::Glide);

    for _ in 0..120 {
        s.step(0.016, t0);
    }
    assert!((s.pos - max).abs() < 1.0);
    assert_eq!(s.mode, ScrollMode::Follow);
}
#[test]
fn ime_composition_is_one_undo_step_per_commit() {
    let mut s = Edit::new();
    s.insert("ab");
    let r = s.splice_marked(2..2, "n");
    let r = s.splice_marked(r, "ni");
    let r = s.splice_marked(r, "nih");
    assert!(!s.undo(), "组合中不可撤销");
    let w = s.splice(r, "你好");
    s.finish_edit(w.end);

    let r = s.splice_marked(s.cursor..s.cursor, "s");
    let _ = s.splice_marked(r, "sj");
    s.unmark();
    assert_eq!(s.text, "ab你好sj");

    assert!(s.undo());
    assert_eq!(s.text, "ab你好");
    assert!(s.undo());
    assert_eq!(s.text, "ab");
}

#[test]
fn momentum_into_edge_bounces_immediately() {
    let mut s = Scroll::new();
    s.observe(2000.0, 500.0);
    let t0 = Instant::now();
    for _ in 0..300 { s.step(0.016, t0); }

    // macOS：手指 8ms 一个事件，抬手后系统惯性接着以无 Started 的 Moved 到达
    let ev = Duration::from_millis(8);
    let mut t = t0;
    s.pan_at(0.0, TouchPhase::Started, t);
    for _ in 0..5 {
        t += ev;
        s.pan_at(200.0, TouchPhase::Moved, t);
    }
    s.pan_at(0.0, TouchPhase::Ended, t);
    assert_eq!(s.mode, ScrollMode::Fling);
    let v_release = s.vel;
    assert!(v_release < -0.9 * MAX_FLING_VEL, "{v_release}");

    t += ev;
    s.pan_at(1.0, TouchPhase::Moved, t);
    assert_eq!(s.mode, ScrollMode::Drag);
    assert!(s.vel * v_release > 0.0 && s.vel.abs() > 0.5 * v_release.abs(), "惯性接管时不得清零速度");

    for _ in 0..40 {
        if s.mode != ScrollMode::Drag { break; }
        t += ev;
        s.pan_at(200.0, TouchPhase::Moved, t);
    }
    assert_eq!(s.mode, ScrollMode::Fling, "惯性撞边后应立即交给回弹");
    let p = s.pos;
    t += ev;
    s.pan_at(200.0, TouchPhase::Moved, t);
    assert_eq!(s.pos, p, "撞边后的剩余惯性事件应被忽略");

    for _ in 0..400 {
        t += ev;
        s.step(0.008, t); }
    assert!(s.pos.abs() < 0.5);
}

#[test]
fn anchor_shift_near_bottom_keeps_glide() {
    let mut s = Scroll::new();
    s.observe(2000.0, 500.0);
    let t0 = Instant::now();
    for _ in 0..300 { s.step(0.016, t0); }
    s.wheel_lines(1.0);
    for _ in 0..100 { s.step(0.016, t0); }
    assert!((s.pos - 1440.0).abs() < 0.5);

    s.shift(100.0);
    s.observe(2100.0, 500.0);
    for _ in 0..100 { s.step(0.016, t0); }
    assert_eq!(s.mode, ScrollMode::Glide);
    assert!((s.pos - 1540.0).abs() < 0.5);
}

#[test]
fn anchor_shift_in_follow_mode_is_motionless() {
    let mut s = Scroll::new();
    s.observe(2000.0, 500.0);
    let t0 = Instant::now();
    for _ in 0..300 { s.step(0.016, t0); }
    s.shift(100.0);
    s.observe(2100.0, 500.0);
    for _ in 0..30 {
        s.step(0.016, t0);
        assert!((s.pos - 1600.0).abs() < 0.05);
    }
}

#[test]
fn fast_fling_into_edge_never_hits_hard_wall() {
    let mut s = Scroll::new();
    s.observe(3000.0, 500.0);
    let t0 = Instant::now();
    for _ in 0..300 { s.step(0.016, t0); }
    let max = s.max();
    s.pos = max - 50.0;
    s.vel = MAX_FLING_VEL;
    s.mode = ScrollMode::Fling;
    let mut peak = 0.0f32;
    for _ in 0..240 {
        s.step(1.0 / 60.0, t0);
        peak = peak.max(s.pos - max);
    }
    assert!(peak <= BOUNCE_REACH + 0.5, "外冲峰值 {peak} 超出 BOUNCE_REACH");
    assert!((s.pos - max).abs() < 0.5 && s.mode == ScrollMode::Follow);
}

#[test]
fn overscroll_drag_round_trip_has_no_hysteresis() {
    let mut s = Scroll::new();
    s.observe(2000.0, 500.0);
    let t0 = Instant::now();
    for _ in 0..300 { s.step(0.016, t0); }
    let start = s.pos;
    s.pan(0.0, TouchPhase::Started);
    for _ in 0..8 { s.pan(-75.0, TouchPhase::Moved); }
    assert!(s.pos > start + 50.0);
    for _ in 0..8 { s.pan(75.0, TouchPhase::Moved); }
    assert!((s.pos - start).abs() < 1e-2, "往返残留 {}", s.pos - start);
}

#[test]
fn viscous_bounce_returns_monotonically_without_overshoot() {
    for v0 in [1500.0f32, 4000.0, MAX_FLING_VEL] {
        let mut s = Scroll::new();
        s.observe(3000.0, 500.0);
        let t0 = Instant::now();
        for _ in 0..300 { s.step(0.016, t0); }
        let max = s.max();
        s.pos = max - 60.0;
        s.vel = v0;
        s.mode = ScrollMode::Fling;
        let (mut peak, mut prev, mut past_peak) = (f32::MIN, f32::MIN, false);
        for _ in 0..120 {
            s.step(1.0 / 120.0, t0);
            let o = s.offset_px() - max;
            if o < prev { past_peak = true; }
            if past_peak {
                assert!(o <= prev + 1e-3, "折返段出现回荡：{prev} -> {o}");
                assert!(o >= -1e-3, "折返冲过边界：{o}");
            }
            peak = peak.max(o);
            prev = o;
        }
        assert!(peak > 0.0 && s.mode == ScrollMode::Follow && (s.pos - max).abs() < 1e-3);
    }
}

#[test]
fn outward_phase_is_ease_out() {
    for v0 in [2000.0f32, 5000.0, MAX_FLING_VEL] {
        let mut s = Scroll::new();
        s.observe(3000.0, 500.0);
        let t0 = Instant::now();
        for _ in 0..300 { s.step(0.016, t0); }
        let max = s.max();
        s.pos = max;
        s.vel = v0;
        s.mode = ScrollMode::Fling;
        let (mut prev, mut prev_step, mut frames) = (0.0f32, f32::MAX, 0);
        loop {
            s.step(1.0 / 120.0, t0);
            let o = s.offset_px() - max;
            let step = o - prev;
            if step <= 0.0 { break; }
            assert!(step <= prev_step + 1e-3, "外冲段屏幕速度应单调递减：{prev_step} -> {step}");
            prev_step = step;
            prev = o;
            frames += 1;
        }
        assert!((10..=20).contains(&frames), "外冲段应持续约 0.08~0.17s，实际 {frames} 帧");
    }
}

#[test]
fn ime_cancel_with_empty_preedit_ends_composition() {
    let mut s = Edit::new();
    s.insert("ab");
    let r = s.splice_marked(2..2, "n");
    let r = s.splice_marked(r, "ni");
    let _ = s.splice_marked(r, "");
    assert_eq!(s.text, "ab");
    assert!(s.preedit.is_none());
    assert!(s.undo(), "预编辑被清空后组合态必须结束，撤销不应被拒绝");
    assert_eq!(s.text, "");
}

/// 停在底部、可向上滚动足够远的滚动状态
fn settled_scroll(t0: Instant) -> Scroll {
    let mut s = Scroll::new();
    s.observe(20_000.0, 500.0);
    for _ in 0..300 { s.step(0.016, t0); }
    s
}

/// 以 10ms 节奏发送 Moved（Wayland 触控板：无 Started / Ended），返回最后一个事件时刻与松手前速度
fn swipe_unphased(s: &mut Scroll, t0: Instant, n: u32, dy: f32) -> (Instant, f32) {
    let mut t = t0;
    for _ in 0..n {
        t += Duration::from_millis(10);
        s.pan_at(dy, TouchPhase::Moved, t);
    }
    (t, s.vel)
}

#[test]
fn unphased_release_is_detected_quickly_and_keeps_momentum() {
    let t0 = Instant::now();
    let mut s = settled_scroll(t0);
    s.pan_at(0.0, TouchPhase::Moved, t0);
    let (last, v) = swipe_unphased(&mut s, t0, 20, 20.0);
    assert_eq!(s.mode, ScrollMode::Drag);
    assert!(v < -1000.0, "松手前速度应接近 -2000px/s，实际 {v}");

    // 一个正常事件间隔内不得误判抬手
    s.step(0.008, last + Duration::from_millis(20));
    assert_eq!(s.mode, ScrollMode::Drag);

    // 断流约 4 个事件间隔即判定抬手，且保留大部分速度（旧实现要等 150ms、只剩约一成）
    s.step(0.008, last + Duration::from_millis(45));
    assert_eq!(s.mode, ScrollMode::Fling);
    assert!(s.vel < 0.5 * v, "抬手后速度 {} 相对松手前 {v} 衰减过多", s.vel);
}

#[test]
fn unphased_false_release_resumes_drag_with_velocity() {
    let t0 = Instant::now();
    let mut s = settled_scroll(t0);
    s.pan_at(0.0, TouchPhase::Moved, t0);
    let (last, _) = swipe_unphased(&mut s, t0, 20, 20.0);
    s.step(0.008, last + Duration::from_millis(45));
    assert_eq!(s.mode, ScrollMode::Fling);
    let v = s.vel;
    assert!(v < -500.0);

    // 合成器卡顿造成的断流：事件很快恢复，应视为同一手势继续，不清零速度
    s.pan_at(20.0, TouchPhase::Moved, last + Duration::from_millis(55));
    assert_eq!(s.mode, ScrollMode::Drag);
    assert!(s.vel < 0.5 * v);
}

/// 安卓的触屏：120Hz 采样、60Hz 出帧，每帧把攒下的两个触点在同一刻交过来（事件时刻相差 8ms）。
/// 速度按事件时刻拟合：松手时内容的速度就是手指的速度。以前按处理的时刻做逐步平均，这里算出约两倍
#[test]
fn batched_touch_samples_fling_at_finger_speed() {
    for real_times in [true, false] {
        let t0 = Instant::now();
        let mut s = settled_scroll(t0);
        s.pan_at(0.0, TouchPhase::Started, t0);
        let frame = Duration::from_micros(16_667);
        let mut last = t0;
        for f in 1..=12u32 {
            let shown = t0 + frame * f;
            for j in [1u32, 2] {
                // 两个采样：发生在 shown − 8ms 与 shown；平台给了时间戳时按时间戳，否则按处理它的时刻（几乎同一刻）
                let at = if real_times { shown - frame / 2 * (2 - j) } else { shown + Duration::from_micros(u64::from(j) * 20) };
                s.pan_at(15.0, TouchPhase::Moved, at);
                last = at;
            }
        }
        s.pan_at(0.0, TouchPhase::Ended, last);
        // 手指每 8.33ms 走 15px：1800px/s，内容往反方向走
        assert_eq!(s.mode, ScrollMode::Fling);
        assert!((s.vel + 1800.0).abs() < 40.0, "按{}算：松手速度 {}", if real_times { "事件时刻" } else { "处理时刻" }, s.vel);
    }
}

#[test]
fn phased_platform_keeps_fixed_release_timeout() {
    let t0 = Instant::now();
    let mut s = settled_scroll(t0);
    s.pan_at(0.0, TouchPhase::Started, t0);
    let (last, _) = swipe_unphased(&mut s, t0, 20, 20.0);
    // 有 Ended 的平台（macOS）以 Ended 为准，50ms 停顿不应被当成抬手
    s.step(0.008, last + Duration::from_millis(50));
    assert_eq!(s.mode, ScrollMode::Drag);
    s.step(0.008, last + Duration::from_millis(160));
    assert_eq!(s.mode, ScrollMode::Fling);
}

/// 拼音预编辑的音节分隔空格被去掉，输入法给的选区随之左移；全空格的预编辑原样保留
#[test]
fn squeeze_preedit_drops_syllable_spaces() {
    assert_eq!(squeeze_preedit("ni hao s h", Some(10..10)), ("nihaosh".into(), Some(7..7)));
    assert_eq!(squeeze_preedit("你好shi jie", Some(3..5)), ("你好shijie".into(), Some(3..5)));
    assert_eq!(squeeze_preedit("ni hao", Some(3..3)).1, Some(2..2), "光标在空格后");
    assert_eq!(squeeze_preedit("nihao", None), ("nihao".into(), None));
    assert_eq!(squeeze_preedit("  ", None).0, "  ");
}

/// 回复对话框：第一次量到尺寸时直接就位，之后追着排版走；到位前算在动，收完且到位后交还给排版
#[test]
fn reply_box_follows_measured_size() {
    let mut t = Instant::now();
    let mut m = Message::streaming(1, Role::Assistant);
    assert!(m.box_anim.is_some());
    m.box_natural.set((100.0, 48.0));
    tick(&mut m, &mut t);
    let (b, at) = (m.box_anim.unwrap(), secs(t));
    assert_eq!((b.w.value(at), b.h.value(at)), (100.0, 48.0), "不从 0 长出来");

    m.box_natural.set((300.0, 72.0));
    tick(&mut m, &mut t);
    let (b, at) = (m.box_anim.unwrap(), secs(t));
    assert!(b.w.value(at) > 100.0 && b.w.value(at) < 300.0 && b.h.value(at) > 48.0 && b.h.value(at) < 72.0, "平滑拉伸，不一步到位");
    assert!(!m.quiet(), "框还在动");

    m.mark_done();
    m.finalize();
    run(&mut m, t, 1500);
    assert!(m.box_anim.is_none(), "到位后不再需要动画");
}

/// 流式输出快时字在排队：框跟着已开始入场的字走，不按已到达的全部文字一下撑开；只增不减；字都出来了再到排版尺寸
#[test]
fn reply_box_follows_revealed_text() {
    let mut t = Instant::now();
    let mut m = Message::streaming(1, Role::Assistant);
    m.box_natural.set((100.0, 48.0));
    tick(&mut m, &mut t);

    m.box_natural.set((800.0, 600.0));
    let pend = |m: &Message, r: f32, b: f32| {
        m.box_reveal.reset();
        m.box_reveal.note(r, b);
        m.box_reveal.mark_pending();
    };
    for _ in 0..200 {
        pend(&m, 300.0, 100.0);
        tick(&mut m, &mut t);
    }
    let (b, at) = (m.box_anim.unwrap(), secs(t));
    assert!((b.w.value(at) - (300.0 + BOX_PAD.0)).abs() < 1.0 && (b.h.value(at) - (100.0 + BOX_PAD.1)).abs() < 1.0, "{} {}", b.w.value(at), b.h.value(at));

    for _ in 0..30 {
        pend(&m, 200.0, 50.0);
        tick(&mut m, &mut t);
    }
    assert!(m.box_anim.unwrap().h.goal() >= 100.0 + BOX_PAD.1, "只增不减");

    for _ in 0..200 {
        m.box_reveal.reset();
        tick(&mut m, &mut t);
    }
    let (b, at) = (m.box_anim.unwrap(), secs(t));
    assert_eq!((b.w.value(at), b.h.value(at)), (800.0, 600.0), "都开始入场后到排版尺寸");
}

/// 给正在升起的字多留的一截只画不占位：占位的高度一直是排版尺寸，字落定后这一截收回，消息的高度不变
#[test]
fn reply_box_ink_room_is_drawn_not_laid_out() {
    let mut t = Instant::now();
    let mut m = Message::streaming(1, Role::Assistant);
    m.box_natural.set((300.0, 72.0));
    tick(&mut m, &mut t);
    for _ in 0..60 {
        m.box_reveal.note_ink(72.0 - BOX_PAD.1 + 7.0);
        tick(&mut m, &mut t);
    }
    let (b, at) = (m.box_anim.unwrap(), secs(t));
    assert_eq!(b.h.value(at), 72.0, "占位不因升起的字变高");
    assert!((b.ink.value(at) - 7.0).abs() < 0.1, "{}", b.ink.value(at));
    m.mark_done();
    m.finalize();
    let mut last = b.ink.value(at);
    for _ in 0..30 {
        tick(&mut m, &mut t);
        let Some(b) = m.box_anim else { break };
        let at = secs(t);
        assert_eq!(b.h.value(at), 72.0);
        assert!(b.ink.value(at) <= last + 1e-4, "只收不弹");
        last = b.ink.value(at);
    }
    run(&mut m, t, 600);
    assert!(m.box_anim.is_none(), "收回后交还给排版");
}

/// 恢复的消息没有对话框动画；编辑后从改之前的尺寸过渡
#[test]
fn restored_reply_box_is_static_until_resized() {
    let mut t = Instant::now();
    let mut m = Message::restored(1, Role::Assistant, "hi");
    assert!(m.box_anim.is_none() && m.quiet());
    m.resize_box_from((200.0, 80.0));
    m.box_natural.set((200.0, 120.0));
    tick(&mut m, &mut t);
    assert!(!m.quiet());
    let h = m.box_anim.unwrap().h.value(secs(t));
    assert!(h > 80.0 && h < 120.0);
}

/// 收起的高度对齐到设备像素，后面的消息逐帧整像素移动
#[test]
fn collapse_extent_is_pixel_aligned() {
    let mut m = Message::restored(1, Role::Assistant, "hi");
    m.measured.set((1, 123.0));
    assert!(m.begin_collapse(1, 0.0));
    let c = m.collapse.unwrap();
    // 收到 0.37 左右的那一刻
    let now = crate::motion::spring::now();
    let at = (0..1000).map(|k| now + f64::from(k) * 1e-3).find(|&t| c.k.value(t) <= 0.37).unwrap();
    let (h, _) = c.extent(2.0, at);
    assert_eq!(h * 2.0, (h * 2.0).round());
}

/// 排版用的高度加上舍掉的零头（后面的消息按它补上）逐帧连续：弹簧的尾巴上也不一像素一像素地跳
#[test]
fn collapse_remainder_keeps_the_close_up_continuous() {
    let mut m = Message::restored(1, Role::Assistant, "hi");
    m.measured.set((1, 123.0));
    assert!(m.begin_collapse(1, 0.0));
    let c = m.collapse.unwrap();
    let now = crate::motion::spring::now();
    let took = |t: f64| {
        let (h, mb) = c.extent(1.0, t);
        h + mb + c.rem(1.0, t)
    };
    let (mut prev, mut fractional) = (took(now), 0);
    for k in 1..=60 {
        let v = took(now + f64::from(k) / 60.0);
        assert!(v <= prev + 1e-4, "只收不长：{prev} → {v}");
        fractional += usize::from(prev - v > 0.01 && (prev - v).fract() > 0.01 && (prev - v).fract() < 0.99);
        prev = v;
    }
    assert!(fractional > 20, "按整像素走的话每帧只挪整数个像素：{fractional}");
    assert!((0..60).all(|k| c.rem(1.0, now + f64::from(k) / 60.0).abs() <= 0.5));
}

/// 删除：先往自己那一侧滑出去，滑了一阵后面的才补上来；重试换掉的不滑
#[test]
fn deleted_message_slides_out_then_closes_up() {
    let mut m = Message::restored(1, Role::User, "hi");
    m.measured.set((1, 60.0));
    assert!(m.begin_collapse(1, 1.0));
    let c = m.collapse.unwrap();
    let (at, side) = c.leave.unwrap();
    assert_eq!(side, 1.0, "提问往右");
    assert_eq!(c.extent(1.0, at + 0.1).0, 60.0, "滑出的头一段高度不动");
    let (_, p) = c.leaving(at + f64::from(crate::text::message::LEAVE_SEC) * 0.5).unwrap();
    assert!((p - 0.5).abs() < 1e-3, "{p}");
    assert!(c.extent(1.0, at + f64::from(crate::text::message::LEAVE_SEC)).0 < 60.0, "滑完之前后面的已经开始补上来");
    let mut r = Message::restored(2, Role::Assistant, "hi");
    r.measured.set((1, 60.0));
    assert!(r.begin_collapse(1, 0.0));
    assert!(r.collapse.unwrap().leaving(at).is_none());
}

/// 输入框长高时，吸附底部的消息当帧跟着上移，不留缝也不靠弹簧追；用户翻到上面时不动
#[test]
fn viewport_change_keeps_bottom_pinned() {
    let t = Instant::now();
    let mut s = Scroll::new();
    s.observe(1000.0, 600.0);
    for i in 0..400 {
        s.step(0.016, t + Duration::from_millis(16 * i));
    }
    assert_eq!(s.pos, 400.0);
    s.viewport_changed(600.0, 576.0, 1000.0, false);
    s.observe(1000.0, 576.0);
    s.step(0.016, t + Duration::from_secs(7));
    assert_eq!(s.pos, 424.0, "当帧到位");

    s.wheel_lines(4.0);
    for i in 0..200 {
        s.step(0.016, t + Duration::from_secs(8) + Duration::from_millis(16 * i));
    }
    let up = s.pos;
    s.viewport_changed(576.0, 600.0, 1000.0, false);
    assert_eq!(s.pos, up, "翻到上面看时位置不变");
}

/// 贴底时拉出工具栏：内容变高，位置一动不动；收回后接着吸附底部，同样不动
#[test]
fn hold_keeps_list_still_while_toolbar_opens_and_closes() {
    let t = Instant::now();
    let mut s = Scroll::new();
    s.observe(1000.0, 600.0);
    for i in 0..400 {
        s.step(0.016, t + Duration::from_millis(16 * i));
    }
    let base = s.pos;
    let later = t + Duration::from_secs(7);
    s.set_hold(true);
    let mut frame = 0;
    for h in (0..=46).chain((0..=46).rev()) {
        s.observe(1000.0 + h as f32, 600.0);
        s.step(0.016, later + Duration::from_millis(16 * frame));
        frame += 1;
        assert_eq!(s.pos, base);
    }
    s.set_hold(false);
    s.step(0.016, later + Duration::from_millis(16 * frame));
    assert_eq!((s.mode, s.pos), (ScrollMode::Follow, base));
}

/// 暂停吸附期间内容变矮：贴着上限下来，不越界回弹，恢复后继续吸附
#[test]
fn hold_slides_down_with_shrinking_content() {
    let t = Instant::now();
    let mut s = Scroll::new();
    s.observe(1000.0, 600.0);
    for i in 0..400 {
        s.step(0.016, t + Duration::from_millis(16 * i));
    }
    s.set_hold(true);
    s.observe(950.0, 600.0);
    let mut prev = s.pos;
    for i in 0..120 {
        s.step(0.016, t + Duration::from_secs(7) + Duration::from_millis(16 * i));
        assert!(s.pos <= prev + 1e-3, "一路往下，不回弹");
        assert!(s.pos <= s.max() + 1.0, "不越界（目标对齐到像素，差不到一格）");
        prev = s.pos;
    }
    assert_eq!(s.pos, 350.0);
    s.set_hold(false);
    assert_eq!(s.mode, ScrollMode::Follow);
}

#[test]
fn restored_reply_hides_tool_tags_but_keeps_them_for_the_model() {
    let raw = "<state char=\"A\" show=\"fear\"/>\n你好。<waiting_time>5000";
    let m = Message::restored(1, Role::Assistant, raw);
    assert_eq!(m.text, "你好。");
    assert_eq!(m.history_text(), raw);
    assert_eq!(m.stage_tags().len(), 1);
    // 提问里写的标记是用户自己的话
    let q = Message::restored(2, Role::User, "<no_action> 是什么？");
    assert_eq!(q.text, "<no_action> 是什么？");
}

#[test]
fn tool_tag_stays_out_of_the_text_and_leading_blanks_do_not_count() {
    let now = std::time::Instant::now();
    let mut m = Message::streaming(1, Role::Assistant);
    m.push("<state char=\"A\" show=\"fear\"/>\n", now);
    assert!(m.text.is_empty(), "只有标记的回复不算有内容");
    m.push_tool(&crate::ai::tools::Tool::Wait(5000, true));
    m.push("你好", now);
    assert_eq!(m.text, "你好");
    assert_eq!(m.history_text(), "<state char=\"A\" show=\"fear\"/>\n<waiting_time_start>5000<waiting_time_end>你好");
}

#[test]
fn hidden_context_survives_saving_and_silent_replies_still_set_the_stage() {
    let mut m = Message::completed(1, Role::User, "你好");
    m.push_hidden(Role::Assistant, "<state char=\"A\" show=\"fear\"/><no_action>".to_owned());
    m.push_hidden(Role::User, "[系统通知] 等满了".to_owned());
    assert_eq!(m.hidden_tags[0].show, "fear");
    let mut back = Message::completed(2, Role::User, "你好");
    back.restore_hidden(m.stored_hidden());
    assert_eq!(back.hidden, m.hidden);
    assert_eq!(back.hidden_tags, m.hidden_tags);
    // 旧记录没有这一项
    let old: crate::data::store::StoredMsg = serde_json::from_str(r#"{"role":"user","text":"x"}"#).unwrap();
    assert!(old.hidden.is_empty());
    assert!(!serde_json::to_string(&old).unwrap().contains("hidden"));
    assert!(old.timers.is_empty());
    assert!(!serde_json::to_string(&old).unwrap().contains("timers"));
}

#[test]
fn stage_tools_and_no_name_survive_saving() {
    use crate::ai::stage::TagKind;
    use crate::ai::tools::Tool;
    let now = std::time::Instant::now();
    let mut m = Message::streaming(1, Role::Assistant);
    m.push_tool(&Tool::NoName);
    m.push_tool(&Tool::Offstage("？？？".into()));
    m.push("喂！", now);
    m.push_tool(&Tool::Silent("A=怒".into()));
    assert!(m.nameless);
    let kinds = |m: &Message| m.stage_tags().iter().map(|t| t.kind).collect::<Vec<_>>();
    assert_eq!(kinds(&m), [TagKind::Offstage, TagKind::Quiet]);
    let back = Message::restored(2, Role::Assistant, m.history_text());
    assert_eq!(back.text, "喂！");
    assert!(back.nameless);
    assert_eq!(kinds(&back), kinds(&m));
    assert_eq!(back.history_text(), m.history_text());
}

#[test]
fn hidden_replies_keep_stage_tools() {
    use crate::ai::stage::TagKind;
    let mut m = Message::completed(1, Role::User, "你好");
    m.push_hidden(Role::Assistant, "<exit_stage_start>A<exit_stage_end>".to_owned());
    assert_eq!(m.hidden_tags[0].kind, TagKind::Exit);
    m.timers.push(crate::data::store::StoredTimer { due: 1, text: "x".into() });
    m.clear_hidden();
    assert!(m.hidden_tags.is_empty() && m.timers.is_empty(), "重新回答时定时提醒也作废");
}

/// 连着转滚轮时速度不随每一格一鼓一鼓地脉动（125ms 一格）；只转一格仍然跟手
#[test]
fn wheel_run_keeps_speed_even_and_a_single_notch_stays_quick() {
    let mut s = Scroll::top_anchored();
    s.observe(200_000.0, 500.0);
    let mut t = Instant::now();
    let dt = 1.0 / 60.0;
    // 上限弹簧先走到位
    for _ in 0..240 {
        t += Duration::from_secs_f32(dt);
        s.step(dt, t);
    }
    let mut deltas = Vec::new();
    for notch in 0..24 {
        s.wheel_lines_at(-1.0, t);
        for _ in 0..8 {
            t += Duration::from_secs_f32(dt);
            let before = s.offset_px();
            s.step(dt, t);
            if notch >= 16 {
                deltas.push(s.offset_px() - before);
            }
        }
    }
    let (lo, hi) = deltas.iter().fold((f32::MAX, f32::MIN), |(a, b), &d| (a.min(d), b.max(d)));
    let mean = deltas.iter().sum::<f32>() / deltas.len() as f32;
    assert!((hi - lo) / mean < 0.35, "速度脉动太大：{lo} ~ {hi}，平均 {mean}");

    let mut s = Scroll::top_anchored();
    s.observe(10_000.0, 500.0);
    let mut t = Instant::now();
    // 上限弹簧先走到位
    for _ in 0..240 {
        t += Duration::from_secs_f32(dt);
        s.step(dt, t);
    }
    s.wheel_lines_at(-1.0, t);
    for _ in 0..12 {
        t += Duration::from_secs_f32(dt);
        s.step(dt, t);
    }
    assert!(s.offset_px() > LINE_HEIGHT * 2.5 * 0.8, "第一格 0.2 秒内基本到位：{}", s.offset_px());
}

/// 高度未知、不在视口里的消息单独量，不进流：流的总高不变
#[test]
fn unknown_messages_outside_the_view_are_measured_out_of_flow() {
    let mut idx = HeightIndex::new();
    let msgs: Vec<Message> = (0..40).map(|i| Message::completed(i, Role::User, "x")).collect();
    idx.sync(&msgs, 40, &[], 1, 0.0, false);
    let total = idx.total_height();
    let mut plan = Vec::new();
    idx.plan_keep(total - 300.0, total, total - 600.0, total, &[], &mut plan);
    assert!(plan.iter().any(|s| matches!(s, Seg::Measure(_))), "{plan:?}");
    let shown = plan.iter().filter(|s| matches!(s, Seg::Show(_))).count();
    assert!(shown < 10, "视口外的不进流：{plan:?}");
    let mut flow = PAD_PX * 2.0 - GAP_PX;
    for seg in &plan {
        match *seg {
            Seg::Show(i) => flow += GAP_PX + idx.h[i],
            Seg::Skip(h) => flow += GAP_PX + h,
            Seg::Measure(_) => {}
        }
    }
    assert!((flow - total).abs() < 1.0, "流的总高不变：{flow} / {total}");
}

/// 视口之外还没量的消息：plan 里排了几条
fn measured_at_once(idx: &HeightIndex, msgs: &[Message]) -> usize {
    let total = idx.total_height();
    let mut plan = Vec::new();
    idx.plan_keep(total * 2.0, total * 2.0, total * 2.0, total * 2.0, &[], &mut plan);
    assert_eq!(msgs.len(), idx.h.len());
    plan.iter().filter(|s| matches!(s, Seg::Measure(_))).count()
}

/// 补测按字节算：几条长回复就占满一帧，打开长对话时不会连着十几帧都赶不上刷新；短消息照样一次量好几条
#[test]
fn offscreen_measuring_is_limited_by_bytes() {
    let long: Vec<Message> = (0..40).map(|i| Message::completed(i, Role::Assistant, "汉".repeat(2000))).collect();
    let mut idx = HeightIndex::new();
    idx.set_frame_limits(6000, 800.0);
    idx.sync(&long, 40, &[], 1, 0.0, false);
    assert_eq!(measured_at_once(&idx, &long), 1, "一条就超出预算");

    let short: Vec<Message> = (0..40).map(|i| Message::completed(i, Role::User, "x")).collect();
    let mut idx = HeightIndex::new();
    idx.set_frame_limits(6000, 800.0);
    idx.sync(&short, 40, &[], 1, 0.0, false);
    assert_eq!(measured_at_once(&idx, &short), 8, "短消息还是按条数封顶");
}

/// 再长的消息也要量得到，不然这条永远是估计值
#[test]
fn a_message_longer_than_the_budget_is_still_measured() {
    let msgs: Vec<Message> = (0..3).map(|i| Message::completed(i, Role::Assistant, "x".repeat(100_000))).collect();
    let mut idx = HeightIndex::new();
    idx.set_frame_limits(1024, 800.0);
    idx.sync(&msgs, 3, &[], 1, 0.0, false);
    assert_eq!(measured_at_once(&idx, &msgs), 1);
}

#[test]
fn the_measure_budget_follows_the_refresh_rate() {
    let bytes = |hz: f32| measure_budget(Some(Duration::from_secs_f32(1.0 / hz)));
    assert!(bytes(60.0) > bytes(144.0), "刷新越慢，一帧能做的越多");
    assert!((2_000..4_000).contains(&bytes(144.0)), "{}", bytes(144.0));
    assert_eq!(bytes(1000.0), bytes(500.0), "再快也留一点");
    assert!(bytes(1000.0) > 0);
    assert_eq!(measure_budget(None), measure_budget(Some(Duration::from_secs_f32(0.0167))));
}

/// 没量过的消息按文字量估高：长回复不会被当成两行，第一帧也就不会以为视口里放得下十几条
#[test]
fn unmeasured_heights_follow_the_amount_of_text() {
    let msgs = vec![
        Message::completed(0, Role::User, "短"),
        Message::completed(1, Role::Assistant, "汉".repeat(3000)),
        Message::completed(2, Role::Assistant, "一行\n".repeat(50)),
    ];
    let mut idx = HeightIndex::new();
    idx.set_frame_limits(usize::MAX, 800.0);
    idx.sync(&msgs, 3, &[], 1, 0.0, false);
    assert_eq!(idx.h[0], EST_MSG_H);
    assert!(idx.h[1] > 15.0 * LINE_HEIGHT, "{}", idx.h[1]);
    assert!(idx.h[2] >= 50.0 * LINE_HEIGHT, "每个换行至少一行：{}", idx.h[2]);

    let mut unknown_width = HeightIndex::new();
    unknown_width.sync(&msgs, 3, &[], 1, 0.0, false);
    assert!(unknown_width.h.iter().all(|h| *h == EST_MSG_H), "还没排过版时不知道宽度");
}

#[test]
fn bench_499_messages_search_and_render() {
    let mut idx = HeightIndex::new();
    let mut msgs: Vec<Message> = (0..499).map(|i| {
        let content = if i % 2 == 0 {
            format!("这是第 {i} 条用户提问：请详细分析一下系统的性能和排版逻辑。")
        } else {
            format!("这是第 {i} 条助手回复：\n\n```rust\nfn calculate() -> usize {{\n    42\n}}\n```\n这里包含了详细的代码块和列表说明：\n- 第一点说明\n- 第二点分析\n- 性能优化策略")
        };
        let role = if i % 2 == 0 { Role::User } else { Role::Assistant };
        Message::completed(i as u64, role, &content)
    }).collect();

    // 预热并同步高度索引
    idx.sync(&msgs, 499, &[], 1, 0.0, false);
    let total = idx.total_height();

    // 1. 测试高度索引前缀和累加与同步耗时 (sync / reflow)
    let iters = 10_000;
    let t0 = Instant::now();
    for _ in 0..iters {
        let mut test_idx = HeightIndex::new();
        test_idx.sync(&msgs, 499, &[], 1, 0.0, false);
    }
    let sync_time = t0.elapsed() / iters;

    // 2. 测试消息二分查找到可视化计划 (plan_keep：包含 lower_bound + partition_point 二分查找出视口内消息并生成 Seg 流)
    let vh = 900.0f32; // 常见视口高度
    let offset_px = total * 0.7; // 模拟在 70% 滚动位置
    let margin = vh;
    let mut plan = Vec::new();

    let iters = 50_000;
    let t1 = Instant::now();
    for _ in 0..iters {
        idx.plan_keep(
            offset_px - margin,
            offset_px + vh + margin,
            offset_px - 2.0 * margin,
            offset_px + vh + 2.0 * margin,
            &[],
            &mut plan,
        );
    }
    let plan_time = t1.elapsed() / iters;

    // 3. 测试视口内消息文本排版与折行 (Typesetter::paragraphs)
    let ts = silky_flat::Typesetter::new(silky_flat::FontSources::default());
    let font_run = silky_flat::RunStyle {
        len: 0,
        font: silky_flat::Typeface::ui(),
        color: silky_flat::Hsl::default(),
        deco: Default::default(),
    };
    let wrap_w = Some(silky_flat::Px(800.0));

    let t2 = Instant::now();
    let iters_m = 500;
    for _ in 0..iters_m {
        for seg in &plan {
            if let Seg::Show(i) | Seg::Measure(i) = *seg {
                let m = &mut msgs[i];
                let mut run = font_run.clone();
                run.len = m.text.len();
                let _ = ts.paragraphs(m.shared_text(), silky_flat::Px(15.0), &[run], silky_flat::Fold::width(wrap_w));
            }
        }
    }
    let layout_time = t2.elapsed() / iters_m;

    let shown_count = plan.iter().filter(|s| matches!(s, Seg::Show(_))).count();
    let measure_count = plan.iter().filter(|s| matches!(s, Seg::Measure(_))).count();
    let skip_count = plan.iter().filter(|s| matches!(s, Seg::Skip(_))).count();

    println!("\n==========================================");
    println!("【实测结果 - 499条消息二分查找与排版耗时】");
    println!("==========================================");
    println!("总消息数: 499 条");
    println!("视口参数: 高度={vh}px, 滚动位置={offset_px:.1}px, 列表总高={total:.1}px");
    println!("二分查找命中: Show={shown_count}条, Measure={measure_count}条, Skip={skip_count}段");
    println!("------------------------------------------");
    println!("1. HeightIndex 二分查找与裁剪计划 (plan_keep): {:.3} µs ({:.6} ms)", plan_time.as_nanos() as f64 / 1000.0, plan_time.as_secs_f64() * 1000.0);
    println!("2. 视口内命中消息真实文本整形与折行 (cosmic-text + wrap): {:.3} µs ({:.4} ms)", layout_time.as_nanos() as f64 / 1000.0, layout_time.as_secs_f64() * 1000.0);
    println!("3. 完整索引构建与前缀和更新 (sync/reflow 499条): {:.3} µs ({:.4} ms)", sync_time.as_nanos() as f64 / 1000.0, sync_time.as_secs_f64() * 1000.0);
    println!("------------------------------------------");
    let total_frame_pipeline = plan_time + layout_time;
    println!("单帧视口二分裁剪 + 排版渲染总耗时: {:.3} µs ({:.4} ms)", total_frame_pipeline.as_nanos() as f64 / 1000.0, total_frame_pipeline.as_secs_f64() * 1000.0);
    println!("==========================================\n");
}

/// 模型陷进重复时一条回复能写出上百万个视觉小说标记：只留最新的一批，视觉小说页面不用每帧都过一遍
#[test]
fn stage_tags_per_message_are_limited() {
    let tag = |i: usize| format!("<state char=\"A\" show=\"{i}\"/>");
    let flood: String = (0..5000).map(tag).collect();
    let newest = |m: &Message| m.stage_tags().last().map(|t| t.show.clone());

    let mut live = Message::streaming(1, Role::Assistant);
    live.push(&flood, Instant::now());
    let completed = Message::completed(2, Role::Assistant, flood.clone());
    let mut hidden = Message::completed(3, Role::User, "问");
    hidden.push_hidden(Role::Assistant, flood);
    for n in [live.stage_tags().len(), completed.stage_tags().len(), hidden.hidden_tags.len()] {
        assert!(n <= 2048, "留下了 {n} 个");
    }
    assert_eq!(newest(&live).as_deref(), Some("4999"), "最新的标记说了算");
    assert_eq!(newest(&completed).as_deref(), Some("4999"));
    assert_eq!(hidden.hidden_tags.last().map(|t| t.show.as_str()), Some("4999"));
}

/// AI 写什么都有可能：随机拼出来的回复走一遍解析、标记过滤、流式写入。可以显示得不好看，不能崩溃（发布版 panic 直接退出），
/// 切成几段到达的结果也要和一次到齐的一样。平时跑几千轮；SILKY_FUZZ_ROUNDS 可以加大，SILKY_FUZZ_SEED 换一组随机数
#[test]
fn random_replies_never_crash() {
    use crate::ai::tools::{Piece, ToolFilter};
    const TOKENS: &[&str] = &[
        "*", "**", "_", "`", "```", "~~~", "[", "]", "(", ")", "<", ">", "&", "&amp;", "\\", "~", "~~", "|", "|-|", "\n", "\n\n", "\r", "\r\n", "\t", " ", "  ", "    ",
        "# ", "- ", "1. ", "> ", "- [ ] ", "---", "===", "<think>", "</think>", "<thinking>", "</thinking>", "<THINK>", "a", "b c", "中文", "字", "é", "e\u{301}", "👨‍👩‍👧‍👦", "🇨🇳",
        "\u{202e}", "\u{200d}", "\u{feff}", "\u{0}", "\u{7f}", "\u{85}", "\u{2028}", "ש", "مرحبا", "[a](b)", "![a](b)", "http://x", "<div>", "<!--", "-->", "<?", "$", ":", "=", "\"", "'",
        "<state ", "<state char=\"A\" show=\"B\"/>", "</state>", "<no_name>", "<no_action/>", "<send_start>", "<send_end>", "<waiting_time_start>", "<waiting_time_end>", "5000",
        "<waiting_time>", "</waiting_time>", "<Remind_yourself_start>", "<Remind_yourself_end>", "<enter_stage_start>", "<enter_stage_end>", "<exit_stage_start>", "<exit_stage_end>",
        "<speak_offstage_start>", "<speak_offstage_end>", "<switch_state_silently_start>", "<switch_state_silently_end>",
    ];
    let env = |key: &str, default: u64| std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    let mut seed = env("SILKY_FUZZ_SEED", 0x1234_5678_9abc).max(1);
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let merged = |pieces: Vec<Piece>| {
        let mut out: Vec<Piece> = Vec::new();
        for p in pieces {
            match (out.last_mut(), p) {
                (Some(Piece::Text(a)), Piece::Text(b)) => a.push_str(&b),
                (_, p) => out.push(p),
            }
        }
        out
    };
    for _ in 0..env("SILKY_FUZZ_ROUNDS", 3000) {
        let s: String = (0..1 + below(60)).map(|_| TOKENS[below(TOKENS.len())]).collect();
        let mut cuts: Vec<usize> = (0..1 + below(8)).map(|_| below(s.len() + 1)).filter(|&i| s.is_char_boundary(i)).collect();
        cuts.push(s.len());
        cuts.sort_unstable();
        cuts.dedup();

        for doc in [crate::text::markdown::parse(&s), crate::text::markdown::parse_live(&s)] {
            doc.plain_text();
            doc.for_each_leaf(|l| {
                for sp in &l.spans {
                    assert!(sp.start <= sp.end && l.text.is_char_boundary(sp.start as usize) && l.text.is_char_boundary(sp.end as usize), "{s:?}");
                }
            });
        }
        crate::text::markdown::stabilize(&s);
        crate::text::markdown::strip_think(&s);
        crate::ai::stage::strip(&s);
        crate::ai::stage::parse_pick(&s, true);
        sanitize_text(&s, true);
        for budget in [0, 1, 2, 3, 5, 8, 13, 100] {
            grapheme_prefix(&s, budget);
            crate::util::precut(&s, budget);
        }
        for units in [0, 1, 2, 3, 7, 50, 1000] {
            assert!(s.is_char_boundary(crate::util::utf16_to_utf8_in_str(&s, units)), "{s:?}");
        }

        let now = Instant::now();
        let mut filter = ToolFilter::default();
        let mut pieces = Vec::new();
        let mut stage = crate::ai::stage::TagFilter::default();
        let (mut shown, mut tags) = (String::new(), Vec::new());
        let mut live = Message::streaming(1, Role::Assistant);
        let mut last = 0;
        for &cut in &cuts {
            pieces.extend(filter.feed(&s[last..cut]));
            shown.push_str(&stage.feed(&s[last..cut], &mut tags));
            live.push(&s[last..cut], now);
            live.markdown();
            live.advance(0.016, now);
            last = cut;
        }
        pieces.extend(filter.finish());
        shown.push_str(&stage.finish());
        assert_eq!((shown, tags), crate::ai::stage::strip(&s), "视觉小说标记：{s:?} 切在 {cuts:?}");
        live.flush_stage(now);
        live.finalize();
        live.markdown();
        live.plain_text();
        live.history_text();
        Message::completed(2, Role::Assistant, s.clone()).history_text();

        let mut whole = ToolFilter::default();
        let mut one = whole.feed(&s);
        one.extend(whole.finish());
        assert_eq!(merged(pieces), merged(one), "{s:?} 切在 {cuts:?}");
    }
}

/// 设置里能把工具的写法改成任何字：互为前缀的、几个工具撞成同一个的、中文的、开头结尾相同的。
/// AI 照着写、也会写错，切成几段到达的结果仍要和一次到齐的一样，而且不能崩溃、不能卡住
#[test]
fn custom_tool_syntax_never_crashes() {
    use std::collections::BTreeMap;

    use crate::ai::tools::{Piece, Syntax, ToolFilter, SPECS};
    use crate::data::store::ToolTags;
    const MARKS: &[&str] = &["<s>", "<s", "<S>", "<sx>", "[", "]", "[[", "]]", "【等】", "【", "】", "#", "##", "@", "<<", ">>", "<a/>", "  <b>  ", "é", "𝄞"];
    const TEXT: &[&str] = &["a", " ", "\n", "123", "0", "99999999999999999999999999999999999", "中", "```", "`", "<think>", "</think>", "<", ">", "/", "=", "、"];
    let (rounds, mut below) = fuzz_rng("SILKY_FUZZ_ROUNDS", 1500);
    let merged = |pieces: Vec<Piece>| {
        let mut out: Vec<Piece> = Vec::new();
        for p in pieces {
            match (out.last_mut(), p) {
                (Some(Piece::Text(a)), Piece::Text(b)) => a.push_str(&b),
                (_, p) => out.push(p),
            }
        }
        out
    };
    for _ in 0..rounds / 10 {
        let mut custom = BTreeMap::new();
        for spec in &SPECS {
            if below(3) == 0 {
                let pick = |n: usize| {
                    if n < MARKS.len() { MARKS[n].to_owned() } else { String::new()
                    }
                };
                custom.insert(spec.key.to_owned(), ToolTags { off: below(8) == 0, start: pick(below(MARKS.len() + 2)), end: pick(below(MARKS.len() + 2)) });
            }
        }
        let syntax = || Syntax::new(&custom);
        for _ in 0..10 {
            let s: String = (0..1 + below(40))
                .map(|_| match below(3) {
                    0 => MARKS[below(MARKS.len())],
                    1 => SPECS[below(SPECS.len())].start,
                    _ => TEXT[below(TEXT.len())],
                })
                .collect();
            let mut cuts: Vec<usize> = (0..1 + below(8)).map(|_| below(s.len() + 1)).filter(|&i| s.is_char_boundary(i)).collect();
            cuts.push(s.len());
            cuts.sort_unstable();
            cuts.dedup();
            let mut filter = ToolFilter::new(syntax());
            let mut pieces = Vec::new();
            let mut last = 0;
            for &cut in &cuts {
                pieces.extend(filter.feed(&s[last..cut]));
                last = cut;
            }
            pieces.extend(filter.finish());
            let mut whole = ToolFilter::new(syntax());
            let mut one = whole.feed(&s);
            one.extend(whole.finish());
            let text: String = one.iter().filter_map(|p| if let Piece::Text(t) = p { Some(t.as_str()) } else { None }).collect();
            assert!(text.len() <= s.len(), "正文不会比原文长：{s:?}");
            assert_eq!(merged(pieces), merged(one), "{custom:?}\n{s:?} 切在 {cuts:?}");
            syntax().localize(&s);
        }
    }
}

pub(crate) fn fuzz_rng(key: &str, default: u64) -> (u64, impl FnMut(usize) -> usize) {
    let env = |key: &str, default: u64| std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    let mut seed = env("SILKY_FUZZ_SEED", 0x1234_5678_9abc).max(1);
    let below = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    (env(key, default), below)
}

fn assert_input_consistent(s: &Edit, t16: usize, t8: usize, ctx: &str) {
    let t = &s.text;
    assert!(s.cursor <= t.len() && t.is_char_boundary(s.cursor), "光标 {} 落在字符中间：{t:?}（{ctx}）", s.cursor);
    assert!(s.anchor <= t.len() && t.is_char_boundary(s.anchor), "锚点 {} 落在字符中间：{t:?}（{ctx}）", s.anchor);
    if let Some(r) = &s.preedit {
        assert!(r.start <= r.end && r.end <= t.len() && t.is_char_boundary(r.start) && t.is_char_boundary(r.end), "组字区 {r:?}：{t:?}（{ctx}）");
    }
    assert!(!t.contains('\r') && !t.contains('\u{feff}'), "没洗干净：{t:?}（{ctx}）");
    // 与逐字符数出来的结果对照（带缓存的实现顺着光标来回走）
    let mut units = 0;
    let mut naive = t.len();
    for (i, c) in t.char_indices() {
        if units + c.len_utf16() > t16 {
            naive = i;
            break;
        }
        units += c.len_utf16();
    }
    assert_eq!(s.byte_at_utf16(t16), naive, "byte_at_utf16({t16})：{t:?}（{ctx}）");
    let b = t.floor_char_boundary(t8);
    assert_eq!(s.utf16_at(b), t[..b].encode_utf16().count(), "utf16_at({b})：{t:?}（{ctx}）");
    assert_eq!(s.byte_span(&s.utf16_span(&(b..b))), b..b, "往返：{t:?}（{ctx}）");
}

/// 随机的编辑序列：按键、粘贴、输入法组字与上屏、撤销重做穿插着来。光标、选区、组字区永远落在字符边界上，
/// UTF-16 偏移与逐字符数的一致，撤销再重做回到原样。组字途中只走界面允许的路径（按键被拦下）
#[test]
fn random_edits_keep_the_input_consistent() {
    const TOKENS: &[&str] = &[
        "a", "b", "word", "hello world", " ", "  ", "\n", "\n\n", "\r\n", "\t", "中", "中文字", "。", "é", "e\u{301}", "\u{301}", "\u{200d}", "👨‍👩‍👧‍👦", "🇨🇳", "😀", "ש", "مرحبا", "\u{feff}", "\u{85}", "\u{2028}", "",
    ];
    let (rounds, mut below) = fuzz_rng("SILKY_FUZZ_ROUNDS", 300);
    for _ in 0..rounds {
        let mut s = Edit::new();
        let mut log: Vec<String> = Vec::new();
        for _ in 0..160 {
            let tok = TOKENS[below(TOKENS.len())];
            let (t16, t8, extend) = (below(s.text.len() + 4), below(s.text.len() + 4), below(2) == 0);
            let u16len = s.text.encode_utf16().count();
            let ur = {
                let (a, b) = (below(u16len + 2), below(u16len + 2));
                a.min(b)..a.max(b)
            };
            let op = below(30);
            log.push(format!("{op}:{tok:?}"));
            if s.preedit.is_some() {
                match op % 6 {
                    0 => s.unmark(),
                    1 | 2 => {
                        let r = s.ime_target(None);
                        let w = s.splice_marked(r, tok);
                        let at = (w.start + below(w.len() + 1)).min(w.end);
                        s.set_selection_chars(at, at);
                    }
                    3 => {
                        let r = s.ime_target(None);
                        let w = s.splice(r, tok);
                        s.finish_edit(w.end);
                    }
                    4 => {
                        let r = s.ime_target(Some(ur));
                        let w = s.splice(r, tok);
                        s.finish_edit(w.end);
                    }
                    _ => {
                        let r = s.byte_span(&ur);
                        s.set_selection_chars(r.start, r.end);
                    }
                }
            } else {
                match op {
                    0..=4 => s.insert(tok),
                    5 => s.backspace(),
                    6 => s.delete(),
                    7 => s.delete_word_left(),
                    8 => s.delete_word_right(),
                    9 => s.delete_to_line_start(),
                    10 => s.move_left(extend),
                    11 => s.move_right(extend),
                    12 => s.move_word_left(extend),
                    13 => s.move_word_right(extend),
                    14 => s.move_vertical(if extend { -1 } else { 1 }, below(2) == 0, None),
                    15 => s.home(extend),
                    16 => s.end(extend),
                    17 => s.home_doc(extend),
                    18 => s.end_doc(extend),
                    19 => s.select_all(),
                    20 => s.set_cursor(t8, extend),
                    21 => {
                        s.delete_selection();
                    }
                    22 => {
                        let before = s.text.clone();
                        if s.undo() {
                            let (t, c, a) = (s.text.clone(), s.cursor, s.anchor);
                            assert_ne!(t, before, "撤销没有改变内容（{log:?}）");
                            assert!(s.redo());
                            assert_eq!(s.text, before, "撤销再重做回到原样（{log:?}）");
                            assert!(s.undo());
                            assert_eq!((s.text.as_str(), s.cursor, s.anchor), (t.as_str(), c, a), "重做再撤销回到原样（{log:?}）");
                        }
                    }
                    23 => {
                        s.redo();
                    }
                    24 | 25 => {
                        let r = s.ime_target(if extend { Some(ur) } else { None });
                        let w = s.splice_marked(r, tok);
                        let at = (w.start + below(w.len() + 1)).min(w.end);
                        s.set_selection_chars(at, w.end);
                    }
                    26 => {
                        let r = s.ime_target(Some(ur));
                        let w = s.splice(r, tok);
                        s.finish_edit(w.end);
                    }
                    27 => s.reset_to(&sanitize_text(tok, false)),
                    28 => {
                        let r = s.byte_span(&ur);
                        s.set_selection_chars(r.start, r.end);
                    }
                    _ => {
                        s.take();
                    }
                }
            }
            assert_input_consistent(&s, t16, t8, &log.join(" "));
        }
    }
}

/// 高度索引与一份老实的数组对照：删除、截头、改高度之后每一条的位置与总高都对得上
#[test]
fn height_index_matches_a_plain_model() {
    let (rounds, mut below) = fuzz_rng("SILKY_FUZZ_ROUNDS", 300);
    let plain = |h: &[f32]| {
        let mut y = PAD_PX as f64;
        let tops: Vec<f64> = h.iter().map(|&v| { let t = y; y += v as f64 + GAP_PX as f64; t }).collect();
        tops
    };
    for _ in 0..rounds {
        let n = below(40);
        let mut model: Vec<f32> = (0..n).map(|_| 1.0 + below(800) as f32).collect();
        let mut idx = HeightIndex::new();
        idx.h = model.clone();
        idx.top = vec![0.0; n];
        idx.set_all_known_for_test(n);
        idx.reflow_for_test();
        for _ in 0..30 {
            match below(3) {
                0 if !model.is_empty() => {
                    let k = below(model.len() + 2);
                    idx.remove_front(k);
                    model.drain(..k.min(model.len()));
                }
                1 if !model.is_empty() => {
                    let mut del: Vec<usize> = (0..1 + below(5)).map(|_| below(model.len() + 2)).collect();
                    del.sort_unstable();
                    idx.remove_sorted(&del);
                    let mut i = 0;
                    model.retain(|_| { i += 1; !del.contains(&(i - 1)) });
                }
                _ => {}
            }
            assert_eq!(idx.h, model);
            let tops = plain(&model);
            for (i, t) in tops.iter().enumerate() {
                assert!((idx.top_at(i) as f64 - t).abs() < 0.01, "第 {i} 条的位置 {} ≠ {t}", idx.top_at(i));
            }
            let total = tops.last().map_or(0.0, |t| *t as f32 + *model.last().unwrap() + PAD_PX);
            assert!((idx.total_height() - total).abs() < 0.01);
        }
    }
}

/// 页面缩放途中（set_free）静止位置不对齐到设备像素，落定后照常对齐
#[test]
fn scroll_stays_unsnapped_while_free() {
    let mut s = Scroll::new();
    s.set_scale(1.5);
    s.set_free(true);
    s.jump(100.3, 5000.0, 800.0);
    assert_eq!(s.offset_px(), 100.3);
    s.set_free(false);
    s.jump(100.3, 5000.0, 800.0);
    assert!((s.offset_px() * 1.5 - (s.offset_px() * 1.5).round()).abs() < 1e-3, "停在设备像素上：{}", s.offset_px());
}

/// 十几万像素的长对话：位置的 f32 分辨率比弹簧收尾的一步还粗，这一步被舍入吃掉，位置停在离目标几个刻度的地方、速度却不归零。
/// 永远算不上到位的话，窗口一直满帧空转。各种刷新率、各种位置都要在有限的时间里停下
#[test]
fn scroll_settles_at_any_position_of_a_very_long_conversation() {
    let (rounds, mut next) = fuzz_rng("SILKY_FUZZ_ROUNDS", 3000);
    for hz in [60usize, 120, 144, 240, 360] {
        let dt = 1.0 / hz as f32;
        for _ in 0..rounds {
            let content = 140_000.0 + next(800_000) as f32;
            let start = next(content as usize - 1000) as f32;
            let mut s = Scroll::new();
            s.set_scale(1.0);
            s.jump(start, content, 800.0);
            let mut at = Instant::now();
            s.wheel_lines_at(1.0 + next(40) as f32 / 8.0 * if next(2) == 0 { 1.0 } else { -1.0 }, at);
            let mut frames = 0;
            while !s.idle() {
                at += Duration::from_secs_f32(dt);
                s.step(dt, at);
                frames += 1;
                assert!(frames < hz * 12, "{hz}Hz 下一直停不下来：{} -> {}，速度 {}", s.pos, s.target, s.vel);
            }
        }
    }
}

/// 贴底时内容变高：上限弹簧与跟随的位置在十几万像素处同样要停得下来
/// 气泡的底、头像行等着正文的第一个字：一个字都没排上时只是等着，不要帧；保留区里没播过的消息再多，静止的窗口也不空转
#[test]
fn surfaces_wait_for_the_first_character_without_asking_for_frames() {
    for role in [Role::User, Role::Assistant] {
        let m = Message::completed(1, role, "你好");
        assert!(m.rise_began().is_none() && m.rise_watch()(), "还没排上：一直等");
    }
}

/// 贴底跟着匀速长高的内容走：帧率不同，位置差不出半个像素（以前 60Hz 与 240Hz 差好几个像素，掉一帧就顿一下）
#[test]
fn following_growing_content_does_not_depend_on_the_frame_rate() {
    let run = |hz: u32| {
        let mut s = Scroll::new();
        let mut t = Instant::now();
        s.pin_bottom(2000.0, 800.0);
        let dt = 1.0 / hz as f32;
        // 内容每秒长高 480 px，按 1/30 秒一截一截地长（行距那样的台阶，各帧率都整除）
        for k in 0..hz {
            let grown = ((k * 30 / hz) as f32) * 16.0;
            t += Duration::from_secs_f32(dt);
            s.observe(2000.0 + grown, 800.0);
            s.step(dt, t);
        }
        (s.offset_px(), s.max())
    };
    let (a, m) = run(60);
    for hz in [120, 240] {
        let (b, n) = run(hz);
        assert!((m - n).abs() < 0.5, "上限弹簧：60Hz {m} / {hz}Hz {n}");
        assert!((a - b).abs() < 1.0, "60Hz {a} / {hz}Hz {b}");
    }
}

#[test]
fn following_settles_at_the_bottom_of_a_very_long_conversation() {
    let (rounds, mut next) = fuzz_rng("SILKY_FUZZ_ROUNDS", 3000);
    for hz in [60usize, 144, 240] {
        let dt = 1.0 / hz as f32;
        for _ in 0..rounds {
            let content = 140_000.0 + next(800_000) as f32;
            let mut s = Scroll::new();
            s.set_scale(1.0);
            s.pin_bottom(content, 800.0);
            let grown = content + 1.0 + next(400) as f32;
            let mut at = Instant::now();
            let mut frames = 0;
            s.observe(grown, 800.0);
            while !s.idle() {
                at += Duration::from_secs_f32(dt);
                s.observe(grown, 800.0);
                s.step(dt, at);
                frames += 1;
                assert!(frames < hz * 12, "{hz}Hz 下一直停不下来：{} ，上限 {}", s.pos, s.max());
            }
        }
    }
}

/// 一段 1ms 一步的滚动：屏幕上的位置
fn trace(s: &mut Scroll, t: &mut Instant, steps: usize) -> Vec<f32> {
    (0..steps)
        .map(|_| {
            *t += Duration::from_millis(1);
            s.step(0.001, *t);
            s.offset_px()
        })
        .collect()
}

/// 相邻采样的加速度（px/s²，1ms 一步）
fn accels(p: &[f32]) -> Vec<f32> {
    p.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]) * 1e6).collect()
}

/// 回弹到顶时加速度连续：折返段（三阶）从外冲段到顶时的加速度接着走，不再一下子换成 −ω²·越界
#[test]
fn bounce_turns_around_without_an_acceleration_jump() {
    for v0 in [1500.0f32, 4000.0] {
        // 上限只有 300px：位置的 f32 精度够按 1ms 的二阶差分看加速度（几千像素处的舍入就有几百 px/s²）
        let mut s = Scroll::new();
        s.observe(800.0, 500.0);
        let mut t = Instant::now();
        for _ in 0..300 { s.step(0.016, t); }
        let max = s.max();
        s.pos = max;
        s.vel = v0;
        s.mode = ScrollMode::Fling;
        // 外冲 130ms，折返 0.6～0.75s（与原来二阶 ω=11 的折返用时相差不到 10ms）
        let p = trace(&mut s, &mut t, 1000);
        let peak = p.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert!(peak > 20 && peak < 300, "v0 {v0}: 峰值在 {peak}ms");
        let a = accels(&p);
        // 峰值前后各 5ms 内相邻两步的加速度差：二阶的折返段在这里一步跳 ω²·屏幕越界（几千 px/s²）
        let jump = a[peak - 5..peak + 5].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(jump < 400.0, "v0 {v0}: 到顶处加速度一步跳了 {jump} px/s²");
        assert!((s.pos - max).abs() < 0.5, "v0 {v0}: 停在边界上 {}", s.pos - max);
    }
}

/// 只转一格：冲过目标不到一格就停住，比临界阻尼的落地时间短。
#[test]
fn a_single_wheel_notch_settles_sooner_with_an_unseen_overshoot() {
    let mut s = Scroll::top_anchored();
    s.observe(10_000.0, 500.0);
    let mut t = Instant::now();
    for _ in 0..240 {
        t += Duration::from_millis(16);
        s.step(0.016, t);
    }
    let start = s.offset_px();
    s.wheel_lines_at(-1.0, t);
    let goal = start + LINE_HEIGHT * 2.5;
    let p = trace(&mut s, &mut t, 600);
    let past = p.iter().map(|x| x - goal).fold(0.0f32, f32::max);
    assert!(past <= UNSEEN_PX + 1e-3, "冲过目标 {past}px");
    let settled = p.iter().rposition(|x| (x - goal).abs() > 1e-3).map_or(0, |i| i + 1);
    assert!(settled <= 215, "{settled}ms 才停稳");
    assert!(s.still());
}
/// 缩放为 1 时看不出来的一格（逻辑像素）
const UNSEEN_PX: f32 = crate::motion::spring::UNSEEN;

/// 连着转滚轮：还在动时又来一格，加速度不跳（三阶接着走），二阶的一步跳 ω²·一格
#[test]
fn a_wheel_notch_while_moving_keeps_acceleration() {
    let mut s = Scroll::top_anchored();
    s.observe(100_000.0, 500.0);
    let mut t = Instant::now();
    for _ in 0..240 {
        t += Duration::from_millis(16);
        s.step(0.016, t);
    }
    s.wheel_lines_at(-1.0, t);
    let mut p = trace(&mut s, &mut t, 40);
    s.wheel_lines_at(-1.0, t);
    p.extend(trace(&mut s, &mut t, 40));
    let a = accels(&p);
    // 第二格落在第 40 步之后：那里相邻两步的加速度差
    let jump = a[35..45].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(jump < 1500.0, "换目标处加速度一步跳了 {jump} px/s²（二阶约 {}）", 12.0 * 12.0 * 60.0);
    // 两格都走完，停在整格上
    p.extend(trace(&mut s, &mut t, 1500));
    assert!(s.still() && (s.offset_px() - LINE_HEIGHT * 5.0).abs() < 1e-3, "{}", s.offset_px());
}

#[test]
fn wheel_over_edge_matches_at_common_times_and_after_a_stall() {
    let t0 = Instant::now();
    let at = |secs| t0 + Duration::from_secs_f64(secs);
    for (start, lines) in [(0.0, 1.0), (350.0, -1.0)] {
        let start_motion = || {
            let mut s = Scroll::top_anchored();
    s.jump(start, 850.0, 500.0);
            s.step(0.0, t0);
            s.wheel_lines_at(lines, t0);
            s
        };
        let mut stalled = start_motion();
        stalled.step(0.1, at(0.1));
        let mut regular = start_motion();
        for frame in 1..=6 {
            regular.step(1.0 / 60.0, at(f64::from(frame) / 60.0));
        }
        assert!((regular.offset_px() - stalled.offset_px()).abs() < 0.01);
        assert!((regular.vel - stalled.vel).abs() < 0.1);

        let run = |hz| {
            let mut s = start_motion();
            (1..=hz)
                .filter_map(|frame| {
                    let now = at(f64::from(frame) / f64::from(hz));
                    s.step(1.0 / hz as f32, now);
                    (frame % (hz / 12) == 0).then(|| (s.offset_px(), s.vel))
                })
                .collect::<Vec<_>>()
        };
        let base = run(60);
        for hz in [120, 144, 240] {
            for ((x, v), (other_x, other_v)) in base.iter().copied().zip(run(hz)) {
                assert!((x - other_x).abs() < 0.01, "{hz}Hz: {x} vs {other_x}");
                assert!((v - other_v).abs() < 0.1, "{hz}Hz: {v} vs {other_v}");
            }
        }
    }
}

#[test]
fn wheel_events_between_frames_cut_at_their_timestamps() {
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let run = |render_between_events| {
        let mut s = Scroll::top_anchored();
        s.jump(100.0, 850.0, 500.0);
        s.step(0.0, t0);
        s.wheel_lines_at(-1.0, at(3));
        if render_between_events {
            s.step(0.010, at(10));
        }
        s.wheel_lines_at(-1.0, at(17));
        s.step(if render_between_events { 0.020 } else { 0.030 }, at(30));
        (s.offset_px(), s.vel, s.target)
    };
    let (x, v, goal) = run(false);
    let (other_x, other_v, other_goal) = run(true);
    assert!((x - other_x).abs() < 0.001);
    assert!((v - other_v).abs() < 0.01);
    assert_eq!(goal, other_goal);
}

#[test]
fn fling_hands_off_to_pixel_alignment_inside_a_long_frame() {
    let t0 = Instant::now();
    let start_motion = || {
        let mut s = Scroll::top_anchored();
        s.jump(123.0, 850.0, 500.0);
        s.mode = ScrollMode::Fling;
        s.vel = 80.0;
        s
    };
    let mut stalled = start_motion();
    stalled.step(0.6, t0 + Duration::from_millis(600));
    let mut regular = start_motion();
    for frame in 1..=36 {
        regular.step(1.0 / 60.0, t0 + Duration::from_secs_f64(f64::from(frame) / 60.0));
    }
    assert_eq!((stalled.mode, regular.mode), (ScrollMode::Glide, ScrollMode::Glide));
    assert!((stalled.offset_px() - regular.offset_px()).abs() < 0.001);
    assert!((stalled.vel - regular.vel).abs() < 0.01);
}

#[test]
fn fling_hits_a_moving_boundary_even_if_it_is_inside_again_at_frame_end() {
    let t0 = Instant::now();
    let run = |frames, duration| {
        let mut s = Scroll::top_anchored();
        s.jump(330.0, 850.0, 500.0);
        s.mode = ScrollMode::Fling;
        s.vel = 600.0;
        let dt = duration / f64::from(frames);
        for k in 1..=frames {
        let t = f64::from(k) * dt;
            s.observe(850.0 + (240.0 * t) as f32, 500.0);
            s.step(dt as f32, t0 + Duration::from_secs_f64(t));
        }
        (s.offset_px(), s.vel, s.max())
    };
    for duration in [0.5, 1.0] {
        let (long, v_long, edge) = run(1, duration);
        if duration == 0.5 {
        assert!(long > edge, "回弹中仍随边界移动：{long}，边界 {edge}");
        } else {
            assert!(long < edge, "收尾后应脱离向外移动的边界：{long}，边界 {edge}");
        }
        for hz in [60, 120, 240] {
            let (short, v_short, other_edge) = run((f64::from(hz) * duration) as i32, duration);
            assert_eq!(edge, other_edge);
            assert!(
                (long - short).abs() < 0.01 && (v_long - v_short).abs() < 0.1,
                "{duration}s {hz}Hz: ({long}, {v_long}) vs ({short}, {v_short})"
            );
    }
    }
}

#[test]
fn glide_meets_a_receding_boundary_at_the_same_time_in_a_long_frame() {
    let t0 = Instant::now();
    let run = |frames| {
        let mut s = Scroll::top_anchored();
        s.jump(340.0, 850.0, 500.0);
        s.vel = 800.0;
        s.target = 370.0;
        let dt = 0.25 / f64::from(frames);
        for k in 1..=frames {
            let t = f64::from(k) * dt;
            s.observe(850.0 + (240.0 * t) as f32, 500.0);
    s.step(dt as f32, t0 + Duration::from_secs_f64(t));
        }
        assert_eq!(s.mode, ScrollMode::Fling, "滑行应在边界追上目标前接触");
        (s.offset_px(), s.vel)
    };
    let (long, v_long) = run(1);
    for frames in [15, 30, 60] {
        let (short, v_short) = run(frames);
        assert!(
            (long - short).abs() < 0.01 && (v_long - v_short).abs() < 0.1,
            "{frames} frames: ({long}, {v_long}) vs ({short}, {v_short})"
        );
    }
}

#[test]
fn shrinking_layout_clamps_after_friction_has_already_stopped() {
    let t0 = Instant::now();
    for frames in [1, 240] {
        let mut s = Scroll::top_anchored();
        s.jump(700.0, 1500.0, 500.0);
        s.mode = ScrollMode::Fling;
        s.vel = -10.0;
        let dt = 1.0 / f64::from(frames);
        for k in 1..=frames {
            let t = f64::from(k) * dt;
            s.observe(1500.0 - (480.0 * t) as f32, 500.0);
            s.step(dt as f32, t0 + Duration::from_secs_f64(t));
        }
        assert_eq!((s.offset_px(), s.vel), (520.0, 0.0));
        assert!(s.still());
    }
}

#[test]
fn moving_boundary_does_not_replan_an_in_range_glide_early() {
    let t0 = Instant::now();
    for frames in [1, 240] {
        let mut s = Scroll::top_anchored();
        s.jump(450.0, 1500.0, 500.0);
        s.vel = -1200.0;
        s.target = 750.0;
        let dt = 1.0 / f64::from(frames);
        for k in 1..=frames {
            let t = f64::from(k) * dt;
            s.observe(1500.0 - (480.0 * t) as f32, 500.0);
            s.step(dt as f32, t0 + Duration::from_secs_f64(t));
        }
        assert_eq!((s.offset_px(), s.vel), (520.0, 0.0));
    }
}

#[test]
fn glide_respects_the_overshoot_budget_after_a_fast_handoff() {
    let t0 = Instant::now();
    let mut s = Scroll::top_anchored();
    s.jump(100.0, 850.0, 500.0);
            s.vel = 600.0;
    s.target = 110.0;
    let mut peak = s.pos;
    for ms in 1..=400 { s.step(0.001, t0 + Duration::from_millis(ms));
        peak = peak.max(s.pos);
    }
    assert!(peak <= 110.0 + UNSEEN_PX + 0.0001, "实际峰值 {peak}");
    assert!(s.still());
}

#[test]
fn newly_grown_content_is_scrollable_before_bottom_follow_catches_up() {
    let t0 = Instant::now();
    let mut s = Scroll::new();
    s.pin_bottom(850.0, 500.0);
    s.observe(950.0, 500.0);
    s.step(1.0 / 60.0, t0);
    assert_eq!(s.max(), 450.0);
        assert!(s.pos < 400.0, "画面仍平滑跟随：{}", s.pos);
    s.wheel_lines_at(-1.0, t0);
    assert!((s.target - s.pos - 60.0).abs() < 0.01, "新增区域应仍在滚动范围内");
}

/// 60Hz 的触控板、144Hz 的屏幕：拖动时每帧挪的距离一样多（按帧的时刻在手指的轨迹上取，见 VelocityTracker::resample），
/// 画最新事件的话一帧挪两格、一帧不动；手停下时不往回跳
#[test]
fn drag_frames_move_evenly_when_events_and_frames_differ() {
    let mut s = settled_scroll(Instant::now());
    let t0 = Instant::now();
    let (ev, fr) = (1.0 / 60.0, 1.0 / 144.0);
    let at = |x: f64| t0 + Duration::from_secs_f64(x);
    s.pan_at(0.0, TouchPhase::Started, t0);
    let (mut next_ev, mut shown) = (ev, Vec::new());
    for f in 1..100 {
        let t = f64::from(f) * fr;
        while next_ev <= t && next_ev < 0.5 {
            // 往上拖：手指每个事件挪 15px（900px/s）
            s.pan_at(15.0, TouchPhase::Moved, at(next_ev));
            next_ev += ev;
        }
        s.step(fr as f32, at(t));
        shown.push(s.offset_px());
    }
    let steps: Vec<f32> = shown.windows(2).map(|w| w[0] - w[1]).collect();
    let even = &steps[20..60];
    let want = (900.0 * fr) as f32;
    for d in even {
        assert!((d - want).abs() < 0.1 * want, "一帧挪了 {d}，应为 {want}");
    }
    // 0.5 秒后手停下（事件不再来）：画面停住，不往回退
    assert!(steps[75..].iter().all(|d| *d >= -1e-3), "停下后往回退：{:?}", &steps[70..]);
}
