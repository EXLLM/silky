//! 输入行：在离屏窗口里点、打字、输入法组字、Tab、失焦，看内容、事件与画面

use std::time::Duration;

use crate::platform::headless::Headless;
use crate::*;

use crate::edit::Edit;
use crate::engine::Engine;
use crate::field::EditLook;
use crate::table::{Flat, FlatView};
use crate::rise::CharRiseConfig;
use crate::style::*;
use crate::ui::Ui;

static T: Type = ty(13.5, Ink(1)).line(18.0).single();
static PAGE: Skin = col().w_full().pad(10.0).gap(6.0).fill(Ink(3));
static FIELD: Skin = row().center().w_full().h(38.0).pad_r(12.0).border(1.0, Ink(2));
static AREA: Skin = row().center().grow().min_w(0.0).h_full().hidden().cursor(CursorKind::Text);
static VIEW: [Skin; 2] = {
    const V: Skin = row().center().grow().min_w(0.0).h_full().margin_l(12.0);
    [V, V.hidden()]
};
static LINE: Skin = block().grow().min_w(0.0).h(18.0);

struct Root {
    flat: Flat<Root>,
    second: Flat<Root>,
    outer: Flat<Root>,
    other: FocusKey,
    edits: Vec<Edit>,
    log: Vec<String>,
    shown: usize,
    show_table: bool,
    show_second: bool,
}

fn look() -> EditLook {
    EditLook {
        hint: Ink(2),
        selected: Ink(4),
        line: Ink(4),
        caret: |_, fade| Hsl { a: fade, ..hex_rgb(0x2563eb).into() },
        blink: Some(0.5),
        rise: CharRiseConfig { duration: 0.2, ..CharRiseConfig::default() },
        veil: (0.2, Curve::EASE_OUT),
        spin: (0.2, Curve::EASE_OUT),
        ..EditLook::new(&T, &VIEW, &LINE)
    }
}

fn setup(e: &mut Engine<Root>, _: &Root) {
    e.set_palette(&[0x202020, 0x888888, 0xffffff, 0x2563eb].map(|c| hex_rgb(c).into()));
}

fn page(r: &Root, ui: &mut Ui<Root>) {
    ui.node(&PAGE, 0, |ui| {
        for (i, e) in r.edits.iter().enumerate().take(r.shown) {
            ui.node(&FIELD, i as u64, |ui| {
                ui.edit(&AREA, 0, e, "提示", &look(), move |r: &mut Root| r.edits.get_mut(i), |ui| {
                    ui.on_change(move |r, _| r.log.push(format!("改{i}")));
                    ui.on_submit(move |r, _| r.log.push(format!("交{i}")));
                    ui.on_blur(move |r, _| r.log.push(format!("离{i}")));
                });
            });
        }
    });
}

fn fixture(r: &Root, ui: &mut Ui<Root>) {
    static PAGE: Skin = col().full();
    static SHEET: Skin = block().w_full().h(200.0);
    static HALF: Skin = block().w_full().h(100.0);
    static OTHER: Skin = block().size(100.0, 60.0);
    ui.node(&PAGE, 0, |ui| {
        if r.show_table { ui.view(if r.show_second { &HALF } else { &SHEET }, 1, &r.flat); }
        if r.show_second { ui.view(&HALF, 3, &r.second); }
        ui.node(&OTHER, 2, |ui| ui.on_down(|r, fx| fx.pane().focus(&r.other)));
    });
}

struct Test {
    h: Headless,
}

impl Test {
    fn new(edits: Vec<Edit>) -> Self {
        Self::make(edits, false)
    }

    /// fills：字按会滚动的画
    fn make(edits: Vec<Edit>, fills: bool) -> Self {
        let h = Headless::launch(Size::new(Px(240.0), Px(260.0)), 1.0, Duration::from_millis(8), move |rt| {
            rt.open(PaneOptions { background: hex_rgb(0xffffff), ..PaneOptions::default() }, |fx| {
                let ts = fx.typesetter().clone();
                let shown = edits.len();
                let outer = FlatView::filling(&ts, |_, _| {}, fixture);
                let root = Root {
                    flat: if fills { FlatView::filling(&ts, setup, page) } else { FlatView::new(&ts, setup, page) },
                    second: FlatView::new(&ts, setup, page),
                    outer: outer.clone(),
                    other: FocusKey::new(),
                    edits,
                    log: Vec::new(),
                    shown,
                    show_table: true,
                    show_second: false,
                };
                (root, Screen::new(outer))
            })
            .expect("开离屏窗口");
        });
        let t = Self { h };
        t.rest();
        t
    }

    /// 等动画放完（光标一直在闪，不等它安静下来）
    fn rest(&self) {
        self.h.run_for(Duration::from_millis(700));
    }
    fn with<R>(&self, f: impl FnOnce(&mut Root) -> R) -> R {
        self.h.act(|r: &mut Root, _| f(r))
    }
    fn text(&self, i: usize) -> String {
        self.with(|r| r.edits[i].text.clone())
    }
    fn log(&self) -> Vec<String> {
        self.with(|r| std::mem::take(&mut r.log))
    }
    fn press(&self, x: f32, i: usize) {
        self.h.click(x, 10.0 + 19.0 + i as f32 * 44.0);
        self.h.run_for(Duration::from_millis(40));
    }
    fn typed(&self, s: &str) {
        for c in s.chars() {
            let s = c.to_string();
            self.h.key(&s, Some(&s));
        }
        self.h.run_for(Duration::from_millis(30));
    }
    fn key(&self, key: &str, control: bool) {
        let chord = Chord { mods: Mods { ctrl: control, ..Mods::default() }, key: key.into(), text: None };
        self.h.input(RawInput::KeyDown(KeyDown { chord: chord }));
        self.h.run_for(Duration::from_millis(30));
    }
    fn tab(&self, back: bool) -> bool {
        let r = self.h.act(|r: &mut Root, fx| {
            let flat = r.flat.clone();
            flat.tab(back, r, fx)
        });
        self.h.run_for(Duration::from_millis(30));
        r
    }
    fn ime<R>(&self, f: impl FnOnce(&mut dyn ImeTarget) -> R) -> R {
        let result = self.h.with_ime(f).expect("有输入法接收者");
        self.h.run_for(Duration::from_millis(30));
        result
    }
    fn shot(&self) -> Option<(u32, Vec<u8>)> {
        self.h.screenshot().ok().map(|(w, _, d)| (w, d))
    }
}

/// 两张图在一块里差得超过 2 级的像素数
fn diff(a: &(u32, Vec<u8>), b: &(u32, Vec<u8>), [x0, y0, x1, y1]: [u32; 4]) -> usize {
    let w = a.0;
    (y0..y1).flat_map(|y| (x0..x1).map(move |x| ((y * w + x) * 4) as usize)).filter(|&i| (0..3).any(|k| a.1[i + k].abs_diff(b.1[i + k]) > 2)).count()
}

/// 有显卡时才跑
macro_rules! gpu_or_return {
    ($t:ident) => {
        if $t.shot().is_none() {
            eprintln!("没有显卡，跳过");
            return;
        }
    };
}

#[test]
fn typing_goes_where_it_was_clicked() {
    let _one = crate::check::gpu();
    let t = Test::new(vec![Edit::line("abc"), Edit::line(""), Edit::secret("sk-1")]);
    gpu_or_return!(t);
    // 没点过：按键无处可去
    t.typed("z");
    assert_eq!(t.text(0), "abc");
    t.press(200.0, 0);
    t.typed("de");
    assert_eq!(t.text(0), "abcde");
    assert_eq!(t.log(), ["改0", "改0"]);
    // 点在开头：插在前面
    t.press(23.0, 0);
    t.typed("x");
    assert_eq!(t.text(0), "xabcde");
    t.log();
    // 换到另一个：前一个失焦
    t.press(60.0, 1);
    assert_eq!(t.log(), ["离0"]);
    t.typed("q w");
    assert_eq!(t.text(1), "q w", "空格打得进去");
    t.key("enter", false);
    assert_eq!(t.log(), ["改1", "改1", "改1", "交1"]);
    // 撤销、全选、退格
    t.key("a", true);
    t.key("backspace", false);
    assert_eq!(t.text(1), "");
    t.key("z", true);
    assert_eq!(t.text(1), "q w");
    t.log();
    // 点到别处（别的焦点）：失焦，按键不再进来
    t.h.click(50.0, 230.0);
    t.h.run_for(Duration::from_millis(40));
    assert_eq!(t.log(), ["离1"]);
    t.typed("n");
    assert_eq!(t.text(1), "q w");
}

#[test]
fn tab_walks_the_fields_in_order() {
    let _one = crate::check::gpu();
    let t = Test::new(vec![Edit::line("a"), Edit::line("b"), Edit::line("c")]);
    gpu_or_return!(t);
    let tab = |back: bool| t.tab(back);
    assert!(tab(false));
    t.typed("1");
    tab(false);
    t.typed("2");
    tab(true);
    tab(true);
    t.typed("3");
    assert_eq!((t.text(0), t.text(1), t.text(2)), ("a1".into(), "b2".into(), "c3".into()));
    // 正在编辑的没了：按键无处可去，再按 Tab 从头来
    t.with(|r| r.shown = 2);
    t.rest();
    t.typed("x");
    assert_eq!(t.text(2), "c3");
    tab(false);
    t.typed("4");
    assert_eq!(t.text(0), "a14");
}

#[test]
fn composing_is_not_content_until_it_ends() {
    let _one = crate::check::gpu();
    let t = Test::new(vec![Edit::line("好"), Edit::secret("sk-😀abc")]);
    gpu_or_return!(t);
    t.press(200.0, 0);
    t.ime(|h| h.apply(ImeEdit::Preedit { range: None, text: "ni hao", cursor: Some(6..6) }));
    assert_eq!(t.text(0), "好nihao", "拼音的分隔空格去掉");
    assert!(t.log().is_empty(), "组字途中不算改");
    assert_eq!(t.ime(|h| h.state().and_then(|s| s.preedit)), Some(1..6));
    // 组字中按键归输入法
    t.key("backspace", false);
    assert_eq!(t.text(0), "好nihao");
    t.ime(|h| h.apply(ImeEdit::Commit { range: None, text: "你好" }));
    assert_eq!(t.text(0), "好你好");
    assert_eq!(t.log(), ["改0"]);
    // 候选框跟着字走
    let at = |r: std::ops::Range<usize>| t.ime(|h| h.rect_of(r)).expect("在编辑");
    assert!(at(0..0).left() < at(1..1).left() && at(1..1).left() < at(3..3).left());
    assert_eq!(at(0..3).height, Px(18.0));
    // 密文：输入法读到的是圆点，把圆点写回来的还是原文
    t.press(200.0, 1);
    let (adjusted, read) = t.ime(|h| h.text(0..20)).expect("在编辑");
    assert_eq!(read, "•".repeat(8));
    assert_eq!(adjusted, 0..8);
    t.ime(|h| h.apply(ImeEdit::Preedit { range: Some(3..5), text: "••", cursor: None }));
    assert_eq!(t.text(1), "sk-😀abc");
    // 密文不给复制
    t.ime(|h| h.apply(ImeEdit::EndPreedit));
    t.key("a", true);
    t.key("x", true);
    assert_eq!(t.text(1), "sk-😀abc");
}

#[test]
fn a_resting_line_looks_the_same_drawn_either_way() {
    let _one = crate::check::gpu();
    for (text, fills) in ["hello 你好 wörld", "", "a very long line that does not fit into the narrow field at all"].into_iter().flat_map(|t| [(t, false), (t, true)]) {
        let t = Test::make(vec![Edit::line(text), Edit::line("x")], fills);
        gpu_or_return!(t);
        let field = [14, 12, 236, 46];
        let still = t.shot().expect("有图");
        // 聚焦之后逐字画：除了光标，一个像素都不差
        t.press(200.0, 0);
        t.rest();
        // 光标正亮着的时候
        t.key("end", false);
        t.h.run_for(Duration::from_millis(120));
        let live = t.shot().expect("有图");
        let n = diff(&still, &live, field);
        // 光标两个像素宽，横跨最多三列
        assert!(n <= 3 * 18, "「{text}」差 {n} 个像素");
        assert!(n > 0, "看得见光标");
        // 移开焦点又变回去
        t.press(200.0, 1);
        t.rest();
        assert_eq!(diff(&still, &t.shot().expect("有图"), field), 0, "「{text}」");
    }
}

#[test]
fn still_lines_need_no_frames() {
    let _one = crate::check::gpu();
    let t = Test::new(vec![Edit::line("abc"), Edit::line(""), Edit::secret("k")]);
    gpu_or_return!(t);
    assert!(t.h.settle(Duration::from_millis(100), Duration::from_secs(2)), "没有在编辑的就不再要帧");
    // 在编辑的：光标闪着，两次翻相位之间不要帧
    t.press(200.0, 0);
    t.rest();
    let frames = t.h.run_for(Duration::from_millis(1000));
    assert!(frames > 2 && frames < 110, "{frames}");
    // 程序写入：直接落定
    t.with(|r| assert!(r.edits[1].put("settled")));
    t.rest();
    assert_eq!(t.text(1), "settled");
    assert!(t.log().iter().all(|l| l != "改1"), "程序写的不算改");
}

#[test]
fn platform_ime_event_trace() {
    let _one = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let t = Test::new(vec![Edit::line("A"), Edit::line("B")]);
        gpu_or_return!(t);
        let mut trace = Vec::new();
        t.press(200.0, 0);
        let received = t.h.with_ime(|h| h.apply(ImeEdit::Preedit { range: None, text: "ni", cursor: Some(2..2) })).is_some();
        trace.push(format!("输入行甲组字: {received}, {}", t.text(0)));
        t.key("backspace", false);
        trace.push(format!("组字中退格: {}", t.text(0)));
        t.h.click(50.0, 230.0);
        let late = t.h.with_ime(|h| h.apply(ImeEdit::Commit { range: None, text: "迟到" })).is_some();
        trace.push(format!("切到外部焦点后迟到输入: {late}, {}", t.text(0)));
        t.h.run_for(Duration::from_millis(40));
        trace.push(format!("动作: {}", t.log().join(",")));
        t.press(200.0, 1);
        let received = t.h.with_ime(|h| h.apply(ImeEdit::Commit { range: None, text: "乙" })).is_some();
        trace.push(format!("输入行乙提交: {received}, {}", t.text(1)));
        trace.push(format!("动作: {}", t.log().join(",")));
        let (different, _) = t.h.verify(0).expect("比较画面");
        trace.push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.join("\n") + "\n", include_str!("../../../testdata/event-traces/platform-ime.txt"));
    });
}

#[test]
fn refocusing_after_preedit_without_end_accepts_keys() {
    let _one = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let t = Test::new(vec![Edit::line("A"), Edit::line("B")]);
        gpu_or_return!(t);
        t.press(200.0, 0);
        t.ime(|h| h.apply(ImeEdit::Preedit { range: None, text: "ni", cursor: Some(2..2) }));
        t.press(200.0, 1);
        assert!(t.with(|r| r.edits[0].preedit.is_none()));
        t.press(200.0, 0);
        t.key("a", true);
        t.typed("Z");
        assert_eq!(t.text(0), "Z");
    });
}

#[test]
fn detached_composing_table_blurs() {
    let _one = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let t = Test::new(vec![Edit::line("A")]);
        gpu_or_return!(t);
        t.press(200.0, 0);
        assert!(t.h.with_ime(|h| h.apply(ImeEdit::Preedit { range: None, text: "ni", cursor: Some(2..2) })).is_some());
        t.with(|r| r.show_table = false);
        t.h.run_for(Duration::from_millis(40));
        t.h.act(|r: &mut Root, fx| fx.pane().focus(&r.other));
        t.h.run_for(Duration::from_millis(40));
        assert_eq!(t.log(), ["离0"]);
    });
}

#[test]
fn selection_outside_event_trace() {
    let _one = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let t = Test::new(vec![Edit::line("abcdef")]);
        gpu_or_return!(t);
        t.h.mouse_move(23.0, 29.0);
        t.h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at: Point::new(Px(23.0), Px(29.0)), mods: Mods::default(), clicks: 1 }));
        let outside = Point::new(Px(230.0), Px(230.0));
        t.h.input(RawInput::PointerMove(PointerMove { at: outside, held: Some(Button::Left), mods: Mods::default() }));
        t.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: outside, mods: Mods::default(), clicks: 1 }));
        let selection = t.with(|r| r.edits[0].selection_range());
        let mut trace = vec![format!("输入行拖出后选区: {selection:?}")];
        t.h.run_for(Duration::from_millis(40));
        t.typed("x");
        trace.push(format!("输入替换选区: {}", t.text(0)));
        trace.push(format!("动作: {}", t.log().join(",")));
        let (different, _) = t.h.verify(0).unwrap();
        trace.push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.join("\n") + "\n", include_str!("../../../testdata/event-traces/selection.txt"));
    });
}

#[test]
fn late_ime_between_distinct_tables_event_trace() {
    let _one = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let t = Test::new(vec![Edit::line("A")]);
        gpu_or_return!(t);
        t.with(|r| r.show_second = true);
        t.rest();
        t.h.click(200.0, 29.0);
        t.h.run_for(Duration::from_millis(40));
        let first = t.h.with_ime(|h| h.apply(ImeEdit::Preedit { range: None, text: "ni", cursor: Some(2..2) })).is_some();
        t.h.click(200.0, 129.0);
        let late = t.h.with_ime(|h| h.apply(ImeEdit::Commit { range: None, text: "迟到" })).is_some();
        let mut trace = vec![format!("甲表组字: {first}"), format!("转乙表未出帧迟到输入: {late}, {}", t.text(0))];
        t.h.run_for(Duration::from_millis(40));
        let second = t.h.with_ime(|h| h.apply(ImeEdit::Commit { range: None, text: "乙" })).is_some();
        trace.push(format!("乙表发布后输入: {second}, {}", t.text(0)));
        trace.push(format!("动作: {}", t.log().join(",")));
        t.h.run_for(Duration::from_millis(200));
        let (different, _) = t.h.verify(0).unwrap();
        trace.push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.join("\n") + "\n", include_str!("../../../testdata/event-traces/distinct-ime.txt"));
    });
}

#[test]
fn tab_between_tables_event_trace() {
    let _one = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let t = Test::new(vec![Edit::line("A")]);
        gpu_or_return!(t);
        t.with(|r| r.show_second = true);
        t.h.act(|r: &mut Root, _| r.outer.rule(None, r.other.clone(), |r, e, fx| {
            if e.chord.key != "tab" {
                return false;
            }
            r.log.push("根规则 Tab".into());
            let second = r.second.clone();
            second.tab(false, r, fx);
            true
        }));
        t.rest();
        t.h.click(200.0, 29.0);
        t.h.run_for(Duration::from_millis(40));
        t.h.key("tab", None);
        t.h.run_for(Duration::from_millis(40));
        let second = t.h.with_ime(|h| h.apply(ImeEdit::Commit { range: None, text: "乙" })).is_some();
        let mut trace = vec![format!("Tab 后输入: {second}, {}", t.text(0)), format!("动作: {}", t.log().join(","))];
        t.h.run_for(Duration::from_millis(200));
        let (different, _) = t.h.verify(0).unwrap();
        trace.push(format!("增量画面与完整画面不同像素: {different}"));
        assert_eq!(trace.join("\n") + "\n", include_str!("../../../testdata/event-traces/tab.txt"));
    });
}

#[test]
fn composing_key_reaches_outer_rule_event_trace() {
    let _one = crate::check::gpu();
    Headless::with_virtual_time(|| {
        let t = Test::new(vec![Edit::line("A")]);
        gpu_or_return!(t);
        t.h.act(|r: &mut Root, _| r.outer.rule(None, r.other.clone(), |r, e, _| {
            if e.chord.key == "backspace" { r.log.push("根规则退格".into()); }
            false
        }));
        t.rest();
        t.press(200.0, 0);
        assert!(t.h.with_ime(|h| h.apply(ImeEdit::Preedit { range: None, text: "ni", cursor: Some(2..2) })).is_some());
        t.h.key("backspace", None);
        let trace = format!("组字文字: {}\n动作: {}\n", t.text(0), t.log().join(","));
        assert_eq!(trace, include_str!("../../../testdata/event-traces/composing-key.txt"));
    });
}
