//! text.rs 的测试。

use crate::{Px, Rect, Hsl, Size, Str, Fold};
use smallvec::SmallVec;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::rise::config::{CharRiseConfig, StaggerMode};
use crate::rise::layout::{ordinals_in, stagger_of, Layout, LayoutKey, Schedule, Slot, Style, Tints};

use super::*;

#[test]
fn pinyin_before_matching_suffix_keeps_the_suffix_settled() {
    let cfg = CharRiseConfig::default();
    let mut schedule = Schedule { times: vec![-2.0, -2.0], gated: false };
    let mut recent = None;
    track_edit(&mut schedule, &mut recent, false, true, "ni", "nni", Some(1), 0.0, &cfg);
    assert_eq!(schedule.times, [0.0, -2.0, -2.0]);
    track_edit(&mut schedule, &mut recent, true, true, "nni", "nini", Some(2), 0.2, &cfg);
    assert_eq!(schedule.times, [0.0, 0.2, -2.0, -2.0]);
}

#[test]
fn inserted_text_moves_its_same_line_suffix_with_the_caret() {
    let ts = crate::Typesetter::new(crate::FontSources::default());
    let font = crate::font::Typeface::ui();
    let rise = RiseText::new("aXbc\nnext", font.clone(), Px(16.0), Px(24.0), Hsl::default()).caret(2);
    let mode = rise.config.stagger_mode;
    let key = LayoutKey {
        font, font_size: rise.font_size, line_height: rise.line_height, width: Px(200.0),
        shape_cfg: (mode, rise.config.max_slots), runs_sig: 0, color: rise.color,
    };
    let cache = leaf_state(0.0, vec![-2.0, 0.0, -2.0, -2.0, -2.0, -2.0, -2.0, -2.0]);
    {
        let mut guard = cache.0.borrow_mut();
        let state = guard.as_mut().unwrap();
        state.text = rise.text.clone();
        state.insertion_end = Some(2);
        let lines = ts.paragraphs(rise.text.clone(), rise.font_size, &rise.runs(), Fold::width(Some(key.width)));
        state.layout = Some(Rc::new(Layout::build(lines, &key, &state.style, &mut state.schedule, 0.0, true, None, &Tints::default(), f64::NEG_INFINITY)));
        state.key = Some(key);
    }

    let pose = |elapsed| {
        let (front, right) = cache.caret_follow(2, elapsed, rise.font_size).unwrap();
        let guard = cache.0.borrow();
        let state = guard.as_ref().unwrap();
        let layout = state.layout.as_ref().unwrap();
        let mut pre = rise.arranged(layout.clone(), state.style.clone(), elapsed);
        pre.insertion_tail = rise.insertion_tail(state, elapsed);
        let slot = |ord| layout.slots.iter().find(|s| s.ordinal == ord).unwrap();
        assert_eq!(pre.insertion_shift(slot(0)), Px(0.0));
        assert_eq!(pre.insertion_shift(slot(1)), Px(0.0));
        let dx = pre.insertion_shift(slot(2));
        assert!(dx < Px(0.0));
        assert_eq!(pre.insertion_shift(slot(3)), dx);
        let (end, _) = layout.position_of(2, rise.line_height).unwrap();
        let edge = end + dx;
        assert_eq!(edge, Px(right.clamp(0.0, front.x)));
        let (_, next_row) = layout.position_of(5, rise.line_height).unwrap();
        assert_eq!(pre.insertion_shift(&Slot { row_top: next_row, ..*slot(2) }), Px(0.0));
        edge
    };
    assert!(cache.settled(0.0));
    assert!(!cache.composing_before_text(0.0));
    cache.0.borrow_mut().as_mut().unwrap().composing = true;
    assert!(cache.composing_before_text(0.0));
    assert!(cache.composing_before_text(0.3));
    assert!(!cache.composing_before_text(2.0));
    assert!(pose(0.3) > pose(0.0));
    assert!(rise.insertion_tail(cache.0.borrow().as_ref().unwrap(), 2.0).is_none());
}

#[test]
fn settled_rows_can_reenter_after_their_animation_slots_are_dropped() {
    struct Clip(Cell<u64>);
    impl LoadFeed for Clip {
        fn visible(&self, top: f32, _: f32) -> bool { top >= 24.0 }
        fn gone(&self, _: f32, bottom: f32) -> bool { bottom <= 24.0 }
        fn request(&self, n: usize, _: (f32, f32)) -> Ticket { Ticket { frame: 1, at: n } }
        fn resolve(&self, _: Ticket) -> Option<(f64, f64)> { None }
        fn direction_revision(&self) -> u64 { self.0.get() }
    }

    let ts = crate::Typesetter::new(crate::FontSources::default());
    let font = crate::font::Typeface::ui();
    let feed = Rc::new(Clip(Cell::new(0)));
    let rise = RiseText::new("office\nsecond", font.clone(), Px(16.0), Px(24.0), Hsl::default()).feed(feed.clone());
    let mode = rise.config.stagger_mode;
    let cache = leaf_state(0.0, vec![0.0; 12]);
    let mut guard = cache.0.borrow_mut();
    let state = guard.as_mut().unwrap();
    state.schedule.gated = true;
    let key = LayoutKey {
        font, font_size: rise.font_size, line_height: rise.line_height,
        width: Px(200.0),
        shape_cfg: (mode, rise.config.max_slots), runs_sig: 0, color: rise.color,
    };
    let lines = ts.paragraphs(rise.text.clone(), rise.font_size, &rise.runs(), Fold::width(Some(key.width)));
    let layout = Layout::build(lines, &key, &state.style, &mut state.schedule, 2.0, true, None, &Tints::default(), f64::NEG_INFINITY);
    assert!(layout.slots.is_empty());
    let bounds = Rect::new(crate::Point::new(Px(0.0), Px(0.0)), Size::new(Px(200.0), Px(48.0)));
    assert!(rise.rewind_rows(state, &layout, bounds, 2.0, false));
    assert_eq!(&state.schedule.times[..6], &[f64::INFINITY; 6]);
    assert_eq!(&state.schedule.times[6..], &[0.0; 6]);
    assert!(rise.request_rows(state, &layout, bounds, None).is_empty());

    let scrolled = Rect::new(crate::Point::new(Px(0.0), Px(24.0)), bounds.size());
    assert_eq!(rise.request_rows(state, &layout, scrolled, None), vec![(Ticket { frame: 1, at: 6 }, 0..6)]);
    let clip = Rect::new(crate::Point::new(Px(0.0), Px(48.0)), bounds.size());
    assert!(rise.request_rows(state, &layout, scrolled, Some(clip)).is_empty());

    state.schedule.times[..6].fill(1.9);
    state.schedule.times[6..].fill(3.0);
    feed.0.set(1);
    assert!(rise.rewind_rows(state, &layout, scrolled, 2.0, false));
    assert_eq!(&state.schedule.times[..6], &[1.9; 6], "换向时已经开始的行继续播放");
    assert_eq!(&state.schedule.times[6..], &[f64::INFINITY; 6], "还没开始的行重新登记");
    assert!(rise.rewind_rows(state, &layout, bounds, 2.0, false));
    assert_eq!(&state.schedule.times[..6], &[f64::INFINITY; 6], "播放中的行离屏后也复位");
}

/// 连续删除：之前还在退场的字从此刻的进度接着倒放，至多再用 EXIT_RUSH 秒退完；已经快退完的不受影响
#[test]
fn rushed_exit_finishes_soon_without_jumping() {
    let st = Style::new(CharRiseConfig { duration: 0.55, ..CharRiseConfig::default() }, 15.0, 1.0);
    let slot = Slot {
        x: Px(0.0), row_top: Px(0.0), advance: Px(8.0), baseline: Px(12.0),
        glyph_start: 0, glyph_end: 0, ordinal: 0, space: false, t0: 0.0,
        tint: 0,
    };
    let mut x = Exit { anchor: 0, slot, glyphs: SmallVec::new(), t: 1.0, p0: st.cutoff, rate: 1.0, ch: 'a', born: 1.0, ink: None };
    let el = 1.05;
    let before = x.progress(el, &st);
    x.rush(el, &st);
    assert!((x.progress(el, &st) - before).abs() < 1e-6, "催快那一刻形态不跳");
    assert!(x.progress(el + f64::from(EXIT_RUSH) + 1e-3, &st) <= 0.0, "EXIT_RUSH 内退完");

    let mut late = Exit { t: 0.0, ..x.clone() };
    late.rate = 1.0;
    late.p0 = st.cutoff;
    let el = f64::from(st.cutoff * st.cfg.duration - EXIT_RUSH * 0.5);
    let p = late.progress(el, &st);
    late.rush(el, &st);
    assert_eq!((late.rate, late.progress(el, &st)), (1.0, p), "剩下的路本来就短，照原速");
}

/// 输入法重新切分拼音（插入音节分隔符）时，已出现过的字母沿用原时刻，只有新字母重新排期
#[test]
fn ime_resegmentation_keeps_seen_letters() {
    let m = match_graphemes("nihaom", 6, "ni'hao'ma", StaggerMode::EachVisible);
    assert_eq!(m, vec![Some(0), Some(1), None, Some(2), Some(3), Some(4), None, Some(5), None]);
}

/// 空格分隔符不参与入场，不占对齐位置
#[test]
fn ime_spaces_are_ignored() {
    let m = match_graphemes("nihao", 5, "ni hao m", StaggerMode::EachVisible);
    assert_eq!(m, vec![Some(0), Some(1), Some(2), Some(3), Some(4), None]);
}

/// 模拟一帧排版：track_edit 之后按新文本的序号数补齐调度表（Layout::build 里的 sync）
struct Track {
    schedule: Schedule,
    recent: Option<Removed>,
    composing: bool,
    text: String,
}

impl Track {
    fn new() -> Self {
        Self { schedule: Schedule::default(), recent: None, composing: false, text: String::new() }
    }

    fn frame(&mut self, text: &str, compose: bool, el: f64) {
        let cfg = CharRiseConfig::default();
        track_edit(&mut self.schedule, &mut self.recent, self.composing, compose, &self.text, text, None, el, &cfg);
        self.schedule.sync(ordinals_in(text, cfg.stagger_mode), el, &cfg);
        self.composing = compose;
        self.text = text.to_owned();
    }
}

/// 流式输出的 Markdown 标记到齐时中间换了一段（[链接](... 的方括号消失）：留下来的字保留入场时刻，不重播；
/// 有光标的输入框里替换照旧按新字入场
#[test]
fn display_text_keeps_times_through_markup_changes() {
    let cfg = CharRiseConfig::default();
    let mut t = Track::new();
    t.frame("见 [文档]", false, 0.0);
    let before = t.schedule.times.clone();
    t.frame("见 文档", false, 1.0);
    assert_eq!(t.schedule.times, [before[0], before[1], before[3], before[4]], "方括号让出位置，“文档”两个字照旧");

    let (mut schedule, mut recent) = (Schedule::default(), None);
    schedule.sync(ordinals_in("见 [文档]", cfg.stagger_mode), 0.0, &cfg);
    track_edit(&mut schedule, &mut recent, false, false, "见 [文档]", "见 文档", Some(4), 1.0, &cfg);
    schedule.sync(ordinals_in("见 文档", cfg.stagger_mode), 1.0, &cfg);
    assert!(schedule.times[2] >= 1.0 && schedule.times[3] >= 1.0, "输入框里的替换是新打的字：{:?}", schedule.times);
}

/// 回车上屏：输入法先清空预编辑（一帧），下一帧再插入同样的拼音，已出现过的字母不重播
#[test]
fn ime_commit_after_clear_keeps_times() {
    let mut t = Track::new();
    t.frame("ab ", false, 0.0);
    t.frame("ab n", true, 1.0);
    t.frame("ab ni", true, 1.2);
    t.frame("ab nihao", true, 1.5);
    let before = t.schedule.times.clone();
    t.frame("ab ", false, 2.0);
    t.frame("ab nihao", false, 2.016);
    assert_eq!(t.schedule.times, before);
}

/// 回车上屏：提交文本直接替换带分隔符的预编辑（同一帧），已出现过的字母不重播，
/// 只有被去掉的分隔空格让出它的错峰位
#[test]
fn ime_commit_replacing_preedit_keeps_times() {
    let mut t = Track::new();
    t.frame("x", false, 0.0);
    t.frame("xni hao", true, 1.0);
    let mut before = t.schedule.times.clone();
    before.remove(3);
    t.frame("xnihao", false, 2.0);
    assert_eq!(t.schedule.times, before);
}

/// 输入法预编辑里的分隔空格（EachUnit 下占序号）同样参与对齐：重新切分时已经出现过的空格不重播
#[test]
fn ime_separator_space_keeps_time() {
    let m = match_graphemes("ni hao", 6, "ni hao m", StaggerMode::EachUnit);
    assert_eq!(m, vec![Some(0), Some(1), Some(2), Some(3), Some(4), Some(5), None, None]);
}

/// 零宽字符不参与对齐，也不占序号
#[test]
fn zero_width_is_ignored_in_matching() {
    let m = match_graphemes("ab", 2, "a\u{200B}b", StaggerMode::EachUnit);
    assert_eq!(m, vec![Some(0), Some(1)]);
}

/// 删掉零宽空格前面的字：零宽空格不占序号，调度表只少了被删的那个字
#[test]
fn delete_before_zero_width() {
    let mut t = Track::new();
    t.frame("ab\u{200B}", false, 0.0);
    assert_eq!(t.schedule.times.len(), 2, "零宽空格不占序号");
    let e = track_edit(&mut t.schedule, &mut t.recent, false, false, "ab\u{200B}", "a\u{200B}", None, 1.0, &CharRiseConfig::default());
    assert_eq!((e.pl, e.old_len, e.new_len), (1, 1, 0));
    assert_eq!(t.schedule.times.len(), 1);
}

/// hold 跨帧保持：每帧起点跟着走；放行时从此刻起播；已经开始的不受 hold 影响
#[test]
fn hold_keeps_waiting_until_released() {
    let (mut start, mut waiting) = (1.0, false);
    for now in [1.0, 1.016, 1.033, 5.0] {
        (start, waiting) = gate_start(start, waiting, true, now, 0.1);
        assert!(waiting && (start - (now + 0.1)).abs() < 1e-9, "t={now} 仍在等");
    }
    (start, waiting) = gate_start(start, waiting, false, 9.0, 0.1);
    assert!(!waiting && (start - 9.1).abs() < 1e-9, "被裁掉好几秒后放行，从此刻起播");
    let (s2, w2) = gate_start(start, waiting, true, 10.0, 0.1);
    assert!(!w2 && s2 == start, "已经开始的不再被 hold 拉回");
}

/// 纯删除记下删除位置与长度，供退场副本使用
#[test]
fn delete_reports_edit_range() {
    let cfg = CharRiseConfig::default();
    let (mut schedule, mut recent) = (Schedule::default(), None);
    schedule.sync(4, 0.0, &cfg);
    let e = track_edit(&mut schedule, &mut recent, false, false, "abcd", "ab", None, 1.0, &cfg);
    assert_eq!((e.pl, e.old_len, e.new_len), (2, 2, 0));
    assert_eq!(recent.as_ref().map(|r| r.times.len()), Some(2), "被删的字的入场时刻留给退场副本");
}

/// 一串相同的字里删掉前面的：前后缀比较会认成删了最后一个，光标才知道真正的位置
#[test]
fn caret_locates_edit_among_repeats() {
    assert_eq!(edit_span("aaaa", "aaa", Some(0)), (0, 3));
    assert_eq!(edit_span("aaaa", "aaa", Some(1)), (1, 2));
    assert_eq!(edit_span("aaaa", "aaa", None), (3, 0));
    assert_eq!(edit_span("abcabc", "abc", Some(0)), (0, 3));
    assert_eq!(edit_span("aaa", "aaaa", Some(1)), (0, 3), "光标在插入的字后面");
    assert_eq!(edit_span("哈哈哈", "哈哈", Some(3)), (3, 3));
    assert_eq!(edit_span("abcd", "ab", Some(1)), (2, 0), "光标对不上这次编辑时照旧");
    assert_eq!(edit_span("abcd", "axd", Some(2)), (1, 1), "替换不靠光标");
}

/// 预编辑被清空（留下退场副本）、紧接着按原样写回：报告为找回，副本据此撤掉
#[test]
fn ime_rewrite_after_clear_is_recalled() {
    let cfg = CharRiseConfig::default();
    let (mut schedule, mut recent) = (Schedule::default(), None);
    schedule.sync(2, 0.0, &cfg);
    let e = track_edit(&mut schedule, &mut recent, true, false, "ni", "", None, 1.0, &cfg);
    assert!(!e.recalled && e.old_len == 2 && e.new_len == 0);
    let e = track_edit(&mut schedule, &mut recent, false, false, "", "ni", None, 1.016, &cfg);
    assert!(e.recalled, "写回的字找回了入场时刻");
    let e = track_edit(&mut schedule, &mut recent, false, false, "ni", "nix", None, 1.05, &cfg);
    assert!(!e.recalled, "普通追加不算");
}

/// 普通编辑：删掉一个字母马上重打，新字照常入场
#[test]
fn plain_retype_animates_again() {
    let mut t = Track::new();
    t.frame("ab", false, 0.0);
    t.frame("a", false, 1.0);
    t.frame("ab", false, 1.05);
    assert!(t.schedule.times[1] >= 1.05);
}

/// 时刻表与旧片段对不上时不做对齐（全部视为新字）
#[test]
fn mismatched_times_disable_matching() {
    assert_eq!(match_graphemes("ab", 1, "ab", StaggerMode::EachVisible), vec![None, None]);
}

fn leaf_state(start: f64, times: Vec<f64>) -> RiseCache {
    let cfg = CharRiseConfig::default();
    let state = RiseState {
        start,
        schedule: Schedule { times, gated: false },
        direction: 0,
        text: Str::default(),
        style: Rc::new(Style::new(cfg, 15.0, 1.0)),
        style_key: None,
        key: None,
        layout: None,
        recent: None,
        composing: false,
        exits: Vec::new(),
        exit_before: None,
        insertion_end: None,
        waiting: false,
        glide: None,
        reflow: None,
    };
    RiseCache(Rc::new(RefCell::new(Some(state))))
}

fn abs_times(c: &RiseCache) -> Vec<f64> {
    let g = c.0.borrow();
    let s = g.as_ref().unwrap();
    s.schedule.times.iter().map(|t| s.start + t).collect()
}

/// 前一段还按 28ms 排着队，后到的标题被接力挤进剩下的一点时间：等距排开后整条回复是一道均匀的波浪，
/// 只在换段处多停一下；起点不变、终点不晚于原来，已经开始的字不动
#[test]
fn squeezed_leaf_is_spread_across_the_reply() {
    let cfg = CharRiseConfig::default();
    let now = 10.0;
    // 段落：两个字已开始，后面 10 个字每 28ms 一个
    let para: Vec<f64> = (0..12).map(|i| now - 0.05 + 0.028 * i as f64).collect();
    // 标题：12 个字挤在 10ms 里
    let tail = para[11] + 0.028;
    let head: Vec<f64> = (0..12).map(|i| tail + 0.0008 * i as f64).collect();
    let (a, b) = (leaf_state(2.0, para.iter().map(|t| t - 2.0).collect()), leaf_state(5.0, head.iter().map(|t| t - 5.0).collect()));
    RiseCache::even_out(&[a.clone(), b.clone()], now, &cfg);
    let all: Vec<f64> = abs_times(&a).into_iter().chain(abs_times(&b)).collect();
    assert_eq!(&all[..2], &para[..2], "已经开始的字不动");
    let pending = &all[2..];
    let mut gaps: Vec<f64> = pending.windows(2).map(|w| w[1] - w[0]).collect();
    // 段落的最后一个字到标题的第一个字：换段
    let turn = gaps.remove(9);
    let (lo, hi) = gaps.iter().fold((f64::INFINITY, 0.0f64), |(l, h), &g| (l.min(g), h.max(g)));
    assert!(hi - lo < 1e-9 && hi <= 0.028 + 1e-9, "等距：{gaps:?}");
    assert!(turn > hi + 0.02, "换段处停一下：{turn} vs {hi}");
    assert!((pending[0] - para[2]).abs() < 1e-9 && pending[pending.len() - 1] <= head[11] + 1e-9);
    assert!(a.0.borrow().as_ref().unwrap().key.is_none() && b.0.borrow().as_ref().unwrap().key.is_none(), "改了时刻的叶子重新排版");
}

/// 没有积压（各段都按原速 28ms 一个字排着）：换段处不停，仍是一道连贯的逐字波浪
#[test]
fn unsqueezed_reply_has_no_segment_pause() {
    let cfg = CharRiseConfig::default();
    let (st, _) = stagger_of(&cfg);
    let now = 0.0;
    let a = leaf_state(0.0, (0..10).map(|i| 0.01 + st * i as f64).collect());
    let b = leaf_state(0.0, (10..20).map(|i| 0.01 + st * i as f64).collect());
    let before: Vec<f64> = abs_times(&a).into_iter().chain(abs_times(&b)).collect();
    RiseCache::even_out(&[a.clone(), b.clone()], now, &cfg);
    let after: Vec<f64> = abs_times(&a).into_iter().chain(abs_times(&b)).collect();
    assert!(before.iter().zip(&after).all(|(x, y)| (x - y).abs() < 1e-9), "{after:?}");
}

/// 压得越狠停得越久，最长 SEGMENT_PAUSE·入场时长；轻微的积压只停一点
#[test]
fn segment_pause_grows_with_the_squeeze() {
    let cfg = CharRiseConfig::default();
    let (stagger, floor) = stagger_of(&cfg);
    let d = f64::from(cfg.duration);
    // 两段各 100 个字：原速要 5.5 秒
    let m = 199;
    let pause = |span: f64| segment_pause(m, span, 1, stagger, floor, d);
    assert_eq!(pause(m as f64 * stagger), 0.0);
    let (mild, hard) = (pause(4.5), pause(1.4));
    assert!(mild > 0.0 && mild < 0.05, "{mild}");
    assert!(hard > 0.15 && hard <= SEGMENT_PAUSE * d + 1e-12, "{hard}");
    assert!(pause(0.3) <= SEGMENT_PAUSE * d + 1e-12);
    // 挤到压缩下限就不停了
    assert_eq!(pause(floor * m as f64), 0.0);
    // 几个字的短段（表格单元格）：停顿不超过它们按原速出完的一半
    let short = segment_pause(19, 0.02, 4, stagger, floor, d);
    assert!(short > 0.0 && short <= SEGMENT_PAUSE_SHARE * 19.0 * stagger / 4.0 + 1e-12, "{short}");
}

/// 排好的时刻表随着字陆续开始、逐帧重算，停顿与间隔都不变（不会离换段越近停得越短），终点不晚于 horizon
#[test]
fn segment_pause_is_stable_as_letters_start() {
    let cfg = CharRiseConfig::default();
    // 两段挤在 1.2 秒里（接力排进 max_total_delay 之内的样子）
    let a = leaf_state(0.0, (0..120).map(|i| 0.001 + 0.006 * i as f64).collect());
    let b = leaf_state(0.0, (0..80).map(|i| 0.72 + 0.006 * i as f64).collect());
    let caches = [a.clone(), b.clone()];
    RiseCache::even_out(&caches, 0.0, &cfg);
    let planned: Vec<f64> = abs_times(&a).into_iter().chain(abs_times(&b)).collect();
    let turn = planned[120] - planned[119];
    assert!(turn > 0.15 && *planned.last().unwrap() <= f64::from(cfg.max_total_delay) + 1e-9, "{turn}");
    for frame in 1..=90 {
        RiseCache::even_out(&caches, frame as f64 / 60.0, &cfg);
        let now: Vec<f64> = abs_times(&a).into_iter().chain(abs_times(&b)).collect();
        assert!(planned.iter().zip(&now).all(|(x, y)| (x - y).abs() < 1e-9), "第 {frame} 帧时刻变了");
    }
}

/// 前一段的字都已开始、刚到的一段被压缩：它的第一个字离前一段最后一个字也隔开同样的停顿
#[test]
fn segment_pause_after_a_started_leaf() {
    let cfg = CharRiseConfig::default();
    let now = 1.0;
    // 前一段最后一个字 5ms 前开始；新的一段 200 个字接力排在 28ms 之后，挤在剩下的时间里
    let prev_end = now - 0.005;
    let a = leaf_state(0.0, (0..30).map(|i| prev_end - 0.004 * (29 - i) as f64).collect());
    let b = leaf_state(0.0, (0..200).map(|i| prev_end + 0.028 + 0.006 * i as f64).collect());
    RiseCache::even_out(&[a.clone(), b.clone()], now, &cfg);
    let times = abs_times(&b);
    let gap = times[0] - prev_end;
    assert!(gap > 0.1, "{gap}");
    assert!(*times.last().unwrap() <= now + f64::from(cfg.max_total_delay) + 1e-9);
    // 没压缩的话不挪：照旧接在前一段 28ms 之后
    let (st, _) = stagger_of(&cfg);
    let c = leaf_state(0.0, (0..3).map(|i| prev_end + st * (i + 1) as f64).collect());
    let a2 = leaf_state(0.0, vec![prev_end]);
    RiseCache::even_out(&[a2, c.clone()], now, &cfg);
    assert!((abs_times(&c)[0] - (prev_end + st)).abs() < 1e-9);
}

/// 积压超出 max_total_delay：终点收回到 horizon，与单段纯文本的追赶一致
#[test]
fn rescheduling_reuses_geometry_and_updates_slot_times() {
    let ts = crate::Typesetter::new(crate::FontSources::default());
    let cfg = CharRiseConfig::default();
    let cache = leaf_state(0., vec![0.01, 0.11, 0.12, 0.13]);
    let font = crate::font::Typeface::ui();
    let rise = RiseText::new("abcd", font.clone(), Px(16.), Px(24.), Hsl::default());
    let key = LayoutKey {
        font, font_size: rise.font_size, line_height: rise.line_height, width: Px(200.),
        shape_cfg: (cfg.stagger_mode, cfg.max_slots), runs_sig: 0, color: rise.color,
    };
    let original = {
        let mut guard = cache.0.borrow_mut();
        let s = guard.as_mut().unwrap();
        let lines = ts.paragraphs(rise.text.clone(), rise.font_size, &rise.runs(), Fold::width(Some(key.width)));
        let layout = Rc::new(Layout::build(lines, &key, &s.style, &mut s.schedule, 0., true, None, &Tints::default(), f64::NEG_INFINITY));
        let ptr = Rc::as_ptr(&layout);
        s.layout = Some(layout);
        s.key = Some(key);
        ptr
    };
    RiseCache::even_out(std::slice::from_ref(&cache), 0., &cfg);
    let guard = cache.0.borrow();
    let s = guard.as_ref().unwrap();
    let layout = s.layout.as_ref().unwrap();
    assert!(s.key.is_some());
    assert_eq!(original, Rc::as_ptr(layout));
    assert_ne!(s.schedule.times[1], 0.11);
    assert_eq!(layout.slots.len(), 4);
    for slot in &layout.slots {
        assert_eq!(slot.t0, s.schedule.times[slot.ordinal as usize]);
    }
}

#[test]
fn even_out_respects_the_horizon() {
    let cfg = CharRiseConfig::default();
    let now = 0.0;
    let a = leaf_state(0.0, (0..40).map(|i| 0.01 + 0.028 * i as f64).collect());
    let b = leaf_state(0.0, (0..40).map(|i| 1.2 + 0.028 * i as f64).collect());
    RiseCache::even_out(&[a.clone(), b.clone()], now, &cfg);
    let last = *abs_times(&b).last().unwrap();
    assert!((last - f64::from(cfg.max_total_delay)).abs() < 1e-9, "{last}");
}

#[test]
fn existing_letters_slide_down_on_enter_and_soft_wrap() {
    let ts = crate::Typesetter::new(crate::FontSources::default());
    let font = crate::font::Typeface::ui();
    let lh = Px(24.0);
    let cfg = CharRiseConfig::default();
    let build = |text: &'static str, width: Px| {
        let rise = RiseText::new(text, font.clone(), Px(16.0), lh, Hsl::default());
        let key = LayoutKey {
            font: font.clone(), font_size: rise.font_size, line_height: lh, width,
            shape_cfg: (cfg.stagger_mode, cfg.max_slots), runs_sig: 0, color: rise.color,
        };
        let lines = ts.paragraphs(rise.text.clone(), rise.font_size, &rise.runs(), Fold::width(Some(width)));
        Layout::build(lines, &key, &Style::new(cfg, 16.0, 1.0), &mut Schedule::default(), 0.0, true, None, &Tints::default(), f64::NEG_INFINITY)
    };
    let wide = Px(200.0);
    let old = build("abcd", wide);
    let split = build("ab\ncd", wide);
    let r = glide::Reflow::between(&old, &split, None, 4, 2..2, lh, &cfg, 0.0).unwrap();
    assert_eq!(r.offset(1, 0.0).y, Px(0.0));
    assert_eq!(r.offset(2, 0.0).y, -lh);
    let half = f64::from(crate::fx::GLIDE) * 0.5;
    let y = r.offset(2, half).y;
    assert!(y > -lh && y < Px(0.0));
    let next = build("ab\ncdx", wide);
    let resumed = glide::Reflow::between(&split, &next, Some(&r), 4, 4..5, lh, &cfg, half).unwrap();
    assert_eq!(resumed.offset(2, half).y, y);
    assert!(!resumed.active(half * 2.0));
    assert_eq!(resumed.offset(2, half * 2.0).y, Px(0.0));

    let narrow = old.lines[0].size(lh).width + Px(0.1);
    let wrap = build("xabcd", narrow);
    let r = glide::Reflow::between(&old, &wrap, None, 4, 0..1, lh, &cfg, 0.0).unwrap();
    assert_eq!(r.offset(0, 0.0).y, Px(0.0));
    assert_eq!(r.offset(4, 0.0).y, -lh);
}
