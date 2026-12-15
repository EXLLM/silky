//! 几行的输入：在离屏窗口里打字、折行、点选、滚动，看内容、框多高、画面

use std::rc::Rc;
use std::time::Duration;

use crate::platform::headless::Headless;
use crate::*;

use crate::edit::Edit;
use crate::engine::Engine;
use crate::field::EditLook;
use crate::table::{Flat, FlatView};
use crate::lines::{Area, EditScroll};
use crate::rise::CharRiseConfig;
use crate::style::*;
use crate::ui::Ui;

const LH: f32 = 18.0;
const PAD: f32 = 6.0;
const MAX: f32 = LH * 3.0 + PAD * 2.0;
static T: Type = ty(14.0, Ink(1)).line(LH);
static PAGE: Skin = col().w_full().pad(10.0).fill(Ink(2));
static BOX: Skin = block().scrolls().springs(14.0).max_h(MAX).cursor(CursorKind::Text);
static BODY: [Skin; 2] = [block().pad(PAD); 2];
static WORDS: Skin = block();
static UNDER: Skin = block().h(20.0);

struct Root {
    flat: Flat<Root>,
    edit: Edit,
    scroll: Rc<EditScroll>,
    sent: Vec<String>,
}

fn setup(e: &mut Engine<Root>, _: &Root) {
    e.set_palette(&[0x202020, 0xffffff, 0x2563eb].map(|c| hex_rgb(c).into()));
}

fn page(r: &Root, ui: &mut Ui<Root>) {
    let look = EditLook {
        selected: Ink(3),
        line: Ink(3),
        blink: Some(0.5),
        send: true,
        rise: CharRiseConfig { duration: 0.2, exit_anim: true, ..CharRiseConfig::default() },
        ..EditLook::new(&T, &BODY, &WORDS)
    };
    ui.node(&PAGE, 0, |ui| {
        let area = Area { scroll: r.scroll.clone(), room: MAX - 2.0 * PAD, caret: None, picked: None };
        ui.edit_lines(&BOX, 0, &r.edit, "", &look, area, |r: &mut Root| Some(&mut r.edit), |ui| {
            ui.on_submit(|r, _| {
                let s = r.edit.send();
                r.sent.push(s);
            });
        });
        ui.node(&UNDER, 1, |ui| ui.leads_to(&r.edit));
    });
}

fn fixture(r: &Root, ui: &mut Ui<Root>) {
    static PAGE: Skin = block().w_full().h(260.0);
    static FIELD: Skin = block().w_full();
    ui.node(&PAGE, 0, |ui| ui.view_fit(&FIELD, 1, &r.flat));
}

struct Test {
    h: Headless,
}

impl Test {
    fn new(text: &str) -> Self {
        let text = text.to_owned();
        let h = Headless::launch(Size::new(Px(240.0), Px(260.0)), 1.0, Duration::from_millis(8), move |rt| {
            rt.open(PaneOptions { background: hex_rgb(0xffffff), ..PaneOptions::default() }, |fx| {
                let mut edit = Edit::lines();
                edit.put(&text);
                let flat = FlatView::new(fx.typesetter(), setup, page);
                flat.reside(&edit);
                let focus = flat.focus_key();
                fx.pane().focus(&focus);
                let outer = FlatView::new(fx.typesetter(), |_, _| {}, fixture);
                outer.rule(Some(focus), FocusKey::new(), |r: &mut Root, e, fx| {
                    let flat = r.flat.clone();
                    flat.key(e, r, fx)
                });
                (Root { flat, edit, scroll: Rc::default(), sent: Vec::new() }, Screen::new(outer))
            })
            .expect("开离屏窗口");
        });
        let t = Self { h };
        t.rest();
        t
    }
    fn rest(&self) {
        self.h.run_for(Duration::from_millis(1200));
    }
    fn with<R>(&self, f: impl FnOnce(&mut Root) -> R) -> R {
        self.h.act(|r: &mut Root, _| f(r))
    }
    fn typed(&self, s: &str) {
        for c in s.chars() {
            let s = c.to_string();
            self.h.key(&s, Some(&s));
        }
        self.h.run_for(Duration::from_millis(16));
    }
    fn key(&self, key: &str, control: bool, shift: bool) {
        let chord = Chord { mods: Mods { ctrl: control, shift, ..Mods::default() }, key: key.into(), text: None };
        self.h.input(RawInput::KeyDown(KeyDown { chord: chord }));
        self.h.run_for(Duration::from_millis(16));
    }
    fn text(&self) -> String {
        self.with(|r| r.edit.text.clone())
    }
    fn tall(&self) -> f32 {
        self.with(|r| r.scroll.view().height.0)
    }
    fn shot(&self) -> Option<(u32, Vec<u8>)> {
        self.h.screenshot().ok().map(|(w, _, d)| (w, d))
    }
}

#[test]
fn the_box_grows_by_lines_and_then_scrolls() {
    let _one = crate::check::gpu();
    let t = Test::new("");
    assert_eq!(t.tall(), LH + 2.0 * PAD, "空着也有一行高");
    t.typed("ab");
    t.key("enter", false, true);
    assert!(t.tall() < LH * 1.6 + 2.0 * PAD, "不一下跳一行：{}", t.tall());
    t.typed("cd");
    t.rest();
    assert_eq!((t.text().as_str(), t.tall()), ("ab\ncd", LH * 2.0 + 2.0 * PAD));
    for _ in 0..3 {
        t.key("enter", false, true);
    }
    t.rest();
    assert_eq!(t.tall(), MAX, "到顶就不再长高");
    assert_eq!(t.with(|r| r.scroll.pos()), LH * 2.0, "光标那一行露出来");
    // 上移到第一行：滑回去
    for _ in 0..4 {
        t.key("up", false, false);
    }
    t.rest();
    assert_eq!(t.with(|r| (r.scroll.pos(), r.edit.cursor)), (0.0, 0));
    t.key("down", false, false);
    assert_eq!(t.with(|r| r.edit.cursor), 3);
    // 删掉几行：框收回去
    t.key("a", true, false);
    t.key("backspace", false, false);
    assert!(t.tall() > MAX - LH, "退场的字退完之前不收：{}", t.tall());
    t.rest();
    assert_eq!(t.tall(), LH + 2.0 * PAD);
    // 回车发出去
    t.typed("hi");
    t.key("enter", false, false);
    t.rest();
    assert_eq!(t.with(|r| (r.sent.clone(), r.edit.text.clone())), (vec!["hi".to_owned()], String::new()));
}

#[test]
fn a_long_line_wraps_and_a_click_lands_on_the_right_row() {
    let _one = crate::check::gpu();
    let t = Test::new("");
    t.typed("aaaa bbbb cccc dddd eeee ffff gggg hhhh");
    t.rest();
    assert_eq!(t.tall(), LH * 2.0 + 2.0 * PAD);
    let n = t.text().len();
    t.h.click(18.0, 10.0 + PAD + LH * 0.5);
    assert!(t.with(|r| r.edit.cursor) <= 1);
    t.h.click(18.0, 10.0 + PAD + LH * 1.5);
    let second = t.with(|r| r.edit.cursor);
    assert!(second > 15 && second < n, "{second}");
    // 上下移动按画出来的行，不按换行符
    t.key("up", false, false);
    assert!(t.with(|r| r.edit.cursor) <= 2);
    t.key("down", false, false);
    assert!(t.with(|r| r.edit.cursor).abs_diff(second) <= 1);
    // 输入法问位置：第二行的在下面
    let at = |r: std::ops::Range<usize>| {
        t.h.with_ime(|h| h.rect_of(r)).flatten().expect("在编辑")
    };
    assert_eq!(at(n..n).top() - at(0..0).top(), Px(LH));
    assert_eq!(at(0..0).at(), Point::new(Px(10.0 + PAD), Px(10.0 + PAD)));
    // 失焦再点下面空着的：接着编辑，光标不动
    t.key("end", true, false);
    t.h.click(100.0, 10.0 + LH * 2.0 + 2.0 * PAD + 10.0);
    t.typed("!");
    assert!(t.text().ends_with("hhhh!"));
}

#[test]
fn wheel_scrolls_and_typing_comes_back_to_the_caret() {
    let _one = crate::check::gpu();
    // 真实时间里，首次建管线可能消耗掉大半段滚动动画的等待时间。
    Headless::with_virtual_time(|| {
        let t = Test::new("1\n2\n3\n4\n5\n6");
        assert_eq!(t.tall(), MAX);
        let wheel = |dy: f32| {
            t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(100.0), Px(30.0)), delta: WheelDelta::Px(Point::new(Px(0.0), Px(dy))), mods: Mods::default(), phase: TouchPhase::Moved, finger: None }));
            t.h.run_for(Duration::from_millis(40));
        };
        assert_eq!(t.with(|r| r.scroll.pos()), LH * 3.0, "写进来之后光标在末尾");
        wheel(300.0);
        assert_eq!(t.with(|r| r.scroll.pos()), 0.0);
        wheel(-30.0);
        assert_eq!(t.with(|r| r.scroll.pos()), 30.0);
        wheel(-300.0);
        assert_eq!(t.with(|r| r.scroll.pos()), LH * 3.0, "到底为止");
        wheel(300.0);
        t.typed("7");
        t.rest();
        assert_eq!(t.with(|r| r.scroll.pos()), LH * 3.0, "打字时光标那一行露出来");
    });
}

#[test]
fn resting_lines_look_the_same_drawn_either_way() {
    let _one = crate::check::gpu();
    for text in ["hello 你好 wörld\nand a second line that wraps over the narrow box", "x"] {
        let t = Test::new(text);
        let Some(_) = t.shot() else {
            eprintln!("没有显卡，跳过");
            return;
        };
        t.key("end", true, false);
        t.h.run_for(Duration::from_millis(120));
        let live = t.shot().expect("有图");
        // 窗口不在前台：换成普通的字
        t.h.act(|_: &mut Root, fx| fx.pane().blur());
        t.rest();
        let still = t.shot().expect("有图");
        let n = live.1.chunks(4).zip(still.1.chunks(4)).filter(|(a, b)| (0..3).any(|k| a[k].abs_diff(b[k]) > 2)).count();
        assert!(n > 0 && n <= 3 * 18, "「{text}」差 {n} 个像素");
    }
}

// —— 只能看的：Edit::viewer 配 view_lines ——

/// 只能看的一块：字、滚动都在这里，焦点是这块里的平表
struct Seen {
    flat: Flat<Seen>,
    edit: Edit,
    scroll: Rc<EditScroll>,
}

fn setup_seen(e: &mut Engine<Seen>, _: &Seen) {
    e.set_palette(&[0x202020, 0xffffff, 0x2563eb].map(|c| hex_rgb(c).into()));
}

fn seen_page(r: &Seen, ui: &mut Ui<Seen>) {
    let look = EditLook { rise: CharRiseConfig { duration: 0.2, exit_anim: true, ..CharRiseConfig::default() }, ..EditLook::new(&T, &BODY, &WORDS) };
    ui.node(&PAGE, 0, |ui| {
        ui.view_lines(&BOX, 0, &r.edit, &look, r.scroll.clone(), None, |r: &mut Seen| Some(&mut r.edit));
    });
}

struct SeenTest {
    h: Headless,
}

impl SeenTest {
    fn new(text: &str) -> Self {
        let text = text.to_owned();
        let h = Headless::launch(Size::new(Px(240.0), Px(260.0)), 1.0, Duration::from_millis(8), move |rt| {
            rt.open(PaneOptions { background: hex_rgb(0xffffff), ..PaneOptions::default() }, |fx| {
                let flat = FlatView::filling(fx.typesetter(), setup_seen, seen_page);
                (Seen { flat: flat.clone(), edit: Edit::viewer(&text), scroll: Rc::default() }, Screen::new(flat))
            })
            .expect("开离屏窗口");
        });
        Self { h }
    }
    fn run(&self, ms: u64) {
        self.h.run_for(Duration::from_millis(ms));
    }
    fn rest(&self) {
        self.run(1500);
    }
    fn with<R>(&self, f: impl FnOnce(&mut Seen) -> R) -> R {
        self.h.act(|r: &mut Seen, _| f(r))
    }
    fn flat(&self) -> Flat<Seen> {
        self.h.look(|r: &Seen| r.flat.clone())
    }
    fn focus(&self) {
        let id = self.with(|r| r.edit.id());
        self.h.act(|r: &mut Seen, fx| {
            let flat = r.flat.clone();
            flat.focus_edit(id, r, fx);
        });
        self.run(40);
    }
    fn typed(&self, s: &str) {
        for c in s.chars() {
            let s = c.to_string();
            self.h.key(&s, Some(&s));
        }
        self.run(16);
    }
    fn key(&self, key: &str, control: bool) {
        let chord = Chord { mods: Mods { ctrl: control, ..Mods::default() }, key: key.into(), text: None };
        self.h.input(RawInput::KeyDown(KeyDown { chord: chord }));
        self.run(16);
    }
    fn text(&self) -> String {
        self.with(|r| r.edit.text.clone())
    }
    /// 窗口里此刻接不接输入法（经窗口问，与平台一样）
    fn accepts(&self) -> bool {
        self.h.with_ime(|h| h.state().is_some_and(|s| s.editable)).unwrap_or(false)
    }
    fn moving(&self) -> bool {
        self.flat().engine().borrow().moving()
    }
    fn shot(&self) -> Option<(u32, Vec<u8>)> {
        self.h.screenshot().ok().map(|(w, _, d)| (w, d))
    }
}

/// 差得超过 2 级的像素数
fn diff_count(a: &(u32, Vec<u8>), b: &(u32, Vec<u8>)) -> usize {
    a.1.as_chunks::<4>().0.iter().zip(b.1.as_chunks::<4>().0).filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 2)).count()
}

#[test]
fn a_viewer_plays_its_entrance_and_takes_no_typing() {
    let _one = crate::check::gpu();
    let t = SeenTest::new("第一行 hello\n第二行");
    t.run(16);
    let Some(early) = t.shot() else {
        eprintln!("没有显卡，跳过");
        return;
    };
    assert!(t.moving(), "头几帧还在逐字入场，不是落定的样子");
    t.rest();
    assert!(!t.moving(), "放完了就停下来");
    let late = t.shot().expect("有图");
    assert!(diff_count(&early, &late) > 0, "入场途中的画面与落定的不一样");
    // 键入、回车、退格、粘贴、剪切都不改字；输入法不接（ImeState::editable 为假）
    let before = t.text();
    t.focus();
    assert!(!t.accepts(), "只能看的不接输入法");
    t.typed("abc");
    t.key("enter", false);
    t.key("backspace", false);
    t.key("v", true);
    t.key("x", true);
    t.rest();
    assert_eq!(t.text(), before, "只能看的字改不了");
    assert!(!t.accepts(), "有选中也不接");
    // 全选与复制照常：复制的是全部
    t.key("a", true);
    assert!(t.with(|r| r.edit.selection_range()).is_some(), "Ctrl+A 选中");
    assert_eq!(t.with(|r| r.edit.copy_out().to_owned()), before, "选中了复制的就是选中的");
}

#[test]
fn copy_out_gives_the_selection_or_the_whole_text() {
    let mut e = Edit::viewer("hello 你好\n第二行");
    assert_eq!(e.copy_out(), "hello 你好\n第二行", "没选中时复制全部");
    // "hello " 6 个字节，之后的 "你好" 6 个字节
    e.set_selection_chars(6, 12);
    assert_eq!(e.copy_out(), "你好");
    e.set_selection_chars(12, 12);
    assert_eq!(e.copy_out(), "hello 你好\n第二行", "选区为空也是全部");
    assert_eq!(e.copies().0, 3, "复制过三次");
    assert!(e.copies().1.is_empty() || e.copies().1.end <= e.text.len());
}
