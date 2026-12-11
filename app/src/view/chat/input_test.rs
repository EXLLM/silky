//! 聊天输入框：在离屏窗口里打字、编辑、加减附件、拉成对白框，看内容与位置；静止的画面逐像素比基准

use std::time::Duration;

use silky_flat::platform::headless::Headless;
use silky_flat::*;

use super::attach_card;
use super::input_view::*;
use crate::consts::*;
use crate::data::store::{AttachKind, Attachment, Store};
use crate::theme::{current_theme, look};
use crate::view::vn::VnLine;
use crate::view::{ChatRoot, World};

const W: f32 = 520.0;
/// 1.25 倍下各条边不落在半个像素上（那时往哪边取整两种写法都算对）
const H: f32 = 422.0;

/// 世界是整个 ChatRoot，窗口里只放它的输入框（底下垫着底色），不经根的外壳
fn page(w: &World, ui: &mut Ui<World>) {
    use silky_flat::{block, col, Skin};
    static ROOT: Skin = col().w_full().h(H);
    static BG: Skin = block().inset(0.0);
    static SPACE: Skin = block().grow();
    static INPUT: Skin = block().w_full().hidden();
    ui.node(&ROOT, 0, |ui| {
        let bg = current_theme().bg;
        ui.draw(&BG, 2, move |at, pane| pane.draw_slab(Slab::new(at.bounds).fill(bg)));
        ui.leaf(&SPACE, 0);
        ui.view_fit(&INPUT, 1, &w.input.flat);
    });
}

struct Test {
    h: Headless,
}

impl Test {
    fn new(scale: f32) -> Self {
        let h = Headless::launch(Size::new(Px(W), Px(H)), scale, Duration::from_millis(8), |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let root = ChatRoot::with_store(Store::blank(Vec::new()), fx);
                let screen = FlatView::new(fx.typesetter(), |_, _| {}, page);
                screen.rule(Some(root.focus.clone()), FocusKey::new(), |w: &mut World, e, fx| InputView::key(w, e, fx));
                (root, Screen::new(screen))
            })
            .expect("开离屏窗口");
        });
        let t = Self { h };
        t.rest();
        t
    }
    fn rest(&self) {
        self.h.run_for(Duration::from_millis(2000));
    }
    fn run(&self, ms: u64) {
        self.h.run_for(Duration::from_millis(ms));
    }
    /// 拿着输入框、记录与窗口做事。算改过世界
    fn with<R>(&self, f: impl FnOnce(&mut InputView, &Store, &mut Fx<World>) -> R) -> R {
        self.h.act(|w: &mut World, fx| f(&mut w.input, &w.store, fx))
    }
    /// 只读地看输入框
    fn look<R>(&self, f: impl FnOnce(&InputView) -> R) -> R {
        self.h.look(|w: &World| f(&w.input))
    }
    fn focus(&self) {
        self.h.act(|w: &mut World, fx| fx.pane().focus(&w.focus));
        self.run(40);
    }
    fn blur(&self) {
        self.h.act(|_: &mut World, fx| fx.pane().blur());
        self.run(40);
    }
    fn typed(&self, s: &str) {
        for c in s.chars() {
            let s = c.to_string();
            self.h.key(&s, Some(&s));
        }
        self.run(30);
    }
    fn key(&self, key: &str, control: bool, shift: bool) {
        let chord = Chord { mods: Mods { ctrl: control, shift, ..Mods::default() }, key: key.into(), text: None };
        self.h.input(RawInput::KeyDown(KeyDown { chord: chord }));
        self.run(16);
    }
    fn text(&self) -> String {
        self.look(|i| i.text().to_owned())
    }
    /// 外框（上缘、高度）
    fn frame(&self) -> (f32, f32) {
        self.look(|i| i.frame().map_or((0.0, 0.0), |b| (b.top().0, b.height.0)))
    }
    fn shot(&self) -> Option<(u32, Vec<u8>)> {
        self.h.screenshot().ok().map(|(w, _, d)| (w, d))
    }
}

/// 框着一行字有多高（连描边）
fn one_line() -> f32 {
    INPUT_LINE_HEIGHT + 2.0 * INPUT_PAD_Y + if look().input_border { 2.0 } else { 0.0 }
}

fn files(n: usize) -> Vec<Attachment> {
    let names = ["报告终稿.pdf", "a.zip", "一个名字特别特别特别特别长的说明文件.md", "录音.mp3", "没有扩展名"];
    let kinds = [AttachKind::File, AttachKind::File, AttachKind::Text, AttachKind::Audio, AttachKind::File];
    (0..n).map(|k| Attachment { name: names[k].into(), path: format!("/nowhere/{k}"), kind: kinds[k], size: 1536 << (k * 4), ..Attachment::default() }).collect()
}

#[test]
fn the_box_grows_with_the_text_and_clears_on_send() {
    let t = Test::new(1.0);
    t.typed("没有焦点");
    assert_eq!(t.text(), "", "焦点不在这里");
    t.focus();
    t.typed("你好");
    let (top, h) = t.frame();
    assert_eq!((t.text().as_str(), h), ("你好", one_line()));
    for _ in 0..3 {
        t.key("enter", false, true);
    }
    t.rest();
    assert_eq!(t.frame(), (top - 3.0 * INPUT_LINE_HEIGHT, h + 3.0 * INPUT_LINE_HEIGHT), "往上长高");
    for _ in 0..20 {
        t.key("enter", false, true);
    }
    t.rest();
    assert_eq!(t.frame().1, h + 7.0 * INPUT_LINE_HEIGHT, "最多八行");
    t.key("home", true, false);
    t.typed("头");
    assert!(t.text().starts_with("头你好"));
    t.key("enter", false, false);
    t.rest();
    assert_eq!((t.text().as_str(), t.frame()), ("", (top, h)), "发出去就清空、收回去");
    // 空着的回车不发
    t.key("enter", false, false);
    // 点一下外框也聚焦
    t.blur();
    t.h.click(200.0, top + h * 0.5);
    t.run(40);
    t.typed("x");
    assert_eq!(t.text(), "x");
}

#[test]
fn editing_a_message_swaps_the_draft_out_and_back() {
    let t = Test::new(1.0);
    t.focus();
    t.typed("草稿");
    let (top, h) = t.frame();
    t.with(|i, store, _| i.begin_edit(7, "第一行\n第二行", false, store));
    t.rest();
    assert_eq!(t.text(), "第一行\n第二行");
    assert_eq!(t.frame(), (top - INPUT_LINE_HEIGHT, h + INPUT_LINE_HEIGHT));
    t.key("escape", false, false);
    t.run(100);
    assert!(t.frame().1 > h, "退场的字还在，不一下子收回去");
    t.rest();
    assert_eq!((t.text().as_str(), t.frame()), ("草稿", (top, h)));
    t.with(|i, store, _| i.begin_edit(7, "改", false, store));
    t.rest();
    t.key("enter", false, false);
    t.rest();
    assert_eq!(t.text(), "草稿", "改完放回草稿");
}

#[test]
fn attachments_slide_out_of_the_box_and_back() {
    let t = Test::new(1.0);
    let (top, h) = t.frame();
    t.with(|i, _, fx| i.add_attachments(files(2), fx));
    t.run(60);
    let (mid, _) = t.frame();
    assert_eq!(mid, top, "输入框在最下面，条往上拉开，框不动");
    let bar = |t: &Test| t.look(|i| i.bar_at());
    t.rest();
    assert_eq!(bar(&t), [attach_card::CARD_H + 8.0; 2]);
    let chips = t.look(|i| i.chips_at());
    assert_eq!(chips.len(), 2);
    assert!(chips.iter().all(|c| c.bottom().0 == top - 8.0 && c.height.0 == attach_card::CARD_H));
    // 再加一张：排在最前面，原来的滑过去让位
    let was = chips.iter().map(|c| c.left().0).fold(f32::INFINITY, f32::min);
    t.with(|i, _, fx| i.add_attachments(files(4).split_off(3), fx));
    t.run(60);
    assert!(t.look(|i| i.chips_at()).iter().any(|c| c.left().0 > was && c.left().0 < was + 140.0), "还在滑");
    t.rest();
    // 拿掉最前面的：点卡片右端的叉
    let first = t.look(|i| i.chips_at()).into_iter().min_by(|a, b| a.left().partial_cmp(&b.left()).expect("有数")).expect("有卡片");
    t.h.click(first.right().0 - 4.0 - 11.0, first.center().y.0);
    t.run(30);
    assert_eq!(t.look(|i| (i.chips_at().len(), i.ghosts())), (2, 1), "影子还在");
    t.rest();
    assert_eq!(t.look(|i| i.ghosts()), 0);
    // 发出去：条收起
    t.focus();
    t.typed("看看");
    t.key("enter", false, false);
    assert_eq!(t.look(|i| i.ghosts()), 2);
    t.rest();
    t.rest();
    assert_eq!((t.look(|i| i.ghosts()), t.frame()), (0, (top, h)));
    assert!(!t.h.frame_pending() || t.h.run_for(Duration::from_millis(400)) < 60, "静止时只有光标在闪");
}

#[test]
fn it_stretches_into_the_dialogue_box() {
    let t = Test::new(1.0);
    t.focus();
    let (top, h) = t.frame();
    let set = |k: f32| t.with(|i, _, _| i.set_vn(k, k, None, H));
    for k in 0..=20 {
        set(k as f32 / 20.0);
        t.run(16);
    }
    t.rest();
    let (up, tall) = t.frame();
    assert!(up < top - 40.0 && tall > h + 40.0, "{up} {tall}");
    t.typed("你好");
    t.rest();
    assert_eq!(t.text(), "你好");
    assert_eq!(t.frame(), (up, tall), "打字不撑开");
    // 对白框的空处也是输入框
    t.blur();
    t.h.click(300.0, up + tall - 6.0);
    t.run(40);
    t.typed("呀");
    assert_eq!(t.text(), "你好呀");
    t.key("enter", false, false);
    t.run(60);
    assert_eq!(t.text(), "");
    t.rest();
    for k in (0..=20).rev() {
        set(k as f32 / 20.0);
        t.run(16);
    }
    t.rest();
    assert_eq!(t.frame(), (top, h));
}

/// 途中的样子与旧写法的公式比，差不超过一帧。
/// 跑在离屏的虚拟时钟上：时间只随 run 一帧帧走，全量测试时线程被挂起也不影响比较
#[test]
fn it_moves_the_way_it_used_to() {
    Headless::with_virtual_time(|| {
    let t = Test::new(1.0);
    t.focus();
    t.typed("字");
    let (_, h) = t.frame();
    // 框高：临界阻尼的弹簧，ω = 14
    let spring = |s: f32| INPUT_LINE_HEIGHT * (1.0 - (1.0 + 14.0 * s) * (-14.0 * s).exp());
    // 画出来的是前一两帧的时刻
    let near = |v: f32, s: f32, f: &dyn Fn(f32) -> f32, what: &str| {
        let (lo, hi) = (f((s - 0.045).max(0.0)) - 0.6, f(s + 0.002) + 0.6);
        assert!(v >= lo && v <= hi, "{what} {s} 秒：{v}，应在 {lo} 与 {hi} 之间");
    };
    let t0 = silky_flat::wall_now();
    t.key("enter", false, true);
    while silky_flat::wall_now() - t0 < Duration::from_millis(600) {
        t.run(8);
        near(t.frame().1 - h,
                (silky_flat::wall_now() - t0).as_secs_f32(), &spring, "框高");
    }
    t.rest();
    assert_eq!(t.frame().1 - h, INPUT_LINE_HEIGHT);
    t.key("a", true, false);
    t.key("backspace", false, false);
    t.rest();
    // 附件条：0.5 秒，同一条曲线；上缘按它往上走，输入框不动
    let ease = |s: f32| EDIT_BAR_EASE.eval((s / 0.5).clamp(0.0, 1.0));
    t.with(|i, _, fx| i.add_attachments(files(1), fx));
    // 折叠曲线在平表第一次画出附件条时开始，按绘制时刻比较。
    assert!(t.h.frame(), "添加附件要出一帧");
    let start = silky_flat::last_replay().expect("附件条画了第一帧");
    let t1 = silky_flat::wall_now();
    while silky_flat::wall_now() - t1 < Duration::from_millis(600) {
        t.run(8);
        let age = silky_flat::last_replay().unwrap().saturating_duration_since(start).as_secs_f32();
        near(t.look(|i| i.bar_height()), age, &|s| 56.0 * ease(s), "附件条");
    }
    t.rest();
    assert_eq!(t.look(|i| i.bar_height()), 56.0);
    });
}

/// 默认的、描边与辉光都开着的
fn looks() -> [(f32, bool, crate::data::store::PageSettings); 3] {
    let plain = look();
    let mut full = plain;
    (full.lines, full.input_border, full.input_glow) = (true, true, true);
    [(1.0, false, plain), (1.25, true, full), (1.5, false, full)]
}

#[test]
fn input_pictures() {
    use crate::view::gold_test as gold;
    if !gold::enabled() { return; }
    const LONG: &str = "第一行 hello wörld\n这一行很长很长，会在框里自动折到下一行去：The quick brown fox jumps over the lazy dog, again and again\n末行";
    let was = look();
    for (scale, dark, page) in looks() {
        crate::theme::set_look(page, dark);
        for (k, (text, focused, editing, n)) in [("", false, false, 0), (LONG, false, false, 0), (LONG, true, true, 2), ("字", true, false, 5)].into_iter().enumerate() {
            let t = Test::new(scale);
            if editing {
                t.with(|i, store, _| i.begin_edit(1, text, false, store));
            } else if !text.is_empty() {
                t.with(|i, _, _| i.put(text));
            }
            t.with(|i, _, fx| i.add_attachments(files(n), fx));
            if focused {
                t.focus();
            }
            t.rest();
            // 光标正亮着的时候
            if focused {
                t.key("end", true, false);
                t.run(120);
            }
            gold::picture(&format!("input-{scale}-{k}"), &t.shot().expect("输入框离屏画面"));
        }
    }
    crate::theme::set_look(was, false);
}

#[test]
fn dialogue_pictures() {
    use crate::view::gold_test as gold;
    if !gold::enabled() { return; }
    const LONG: &str = "第一句。\n第二句很长很长，要折到下一行：The quick brown fox jumps over the lazy dog, again and again.\n三\n四\n五\n六\n末句。";
    let was = look();
    for (scale, dark, page) in looks() {
        crate::theme::set_look(page, dark);
        for (k, text) in ["只有一句。", LONG].into_iter().enumerate() {
            let t = Test::new(scale);
            let line = VnLine::said(3, "希尔琪", text);
            t.with(|i, _, _| i.set_vn(1.0, 1.0, Some(line), H));
            t.rest();
            t.rest();
            gold::picture(&format!("input-vn-{scale}-{k}"), &t.shot().expect("对白离屏画面"));
        }
    }
    crate::theme::set_look(was, false);
}

/// 视觉小说页面里打下第一个字：对白飘走之后输入的字自己露出来，按打字特效重放一回。到点由输入框自己再写一遍，
/// 不等根视图（这里只在一开始给过一次 set_vn）
#[test]
fn first_char_in_the_dialogue_box_shows_by_itself() {
    let t = Test::new(1.0);
    t.with(|i, _, _| i.set_vn(1.0, 1.0, Some(VnLine::said(3, "希尔琪", "只有一句。")), H));
    t.rest();
    t.focus();
    let blank = t.shot().expect("离屏画面");
    t.h.key("好", Some("好"));
    t.run(100);
    assert_eq!(t.look(InputView::vn_input), (false, 0), "对白还在飘");
    t.run(600);
    assert_eq!(t.look(InputView::vn_input), (true, 1), "飘完了自己露出来");
    t.h.key("呀", Some("呀"));
    t.run(100);
    assert_eq!(t.look(InputView::vn_input), (true, 1), "露出来之后打的照常入场");
    // 删空再打：对白还没开始落回（等删字的退场），输入的字马上出来，不重放（删字的退场不被打断）
    t.key("backspace", false, false);
    t.key("backspace", false, false);
    t.h.key("嗯", Some("嗯"));
    t.run(30);
    assert_eq!(t.look(InputView::vn_input), (true, 1));
    t.key("backspace", false, false);
    t.rest();
    let after = t.shot().expect("离屏画面");
    // 光标、辉光不算
    let off = blank.1.chunks(4).zip(after.1.chunks(4)).filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 8)).count();
    assert!(off < 40, "删空后对白落回原处，与打字前一样：{off} 个像素不同");
}

#[test]
fn zz_repro_vn_wrap() {
    let dir = "/tmp/claude-1000/-home-user-silky/c8b73635-e32c-4a6b-87b0-6722081bea43/scratchpad/wrap";
    std::fs::create_dir_all(dir).unwrap();
    let t = Test::new(1.0);
    t.focus();
    let vn = std::env::var("ZZ_VN").is_ok();
    let line = || Some(VnLine::said(3, "希尔琪", "只有一句。"));
    for k in 0..=20 {
        if vn { t.with(|i, _, _| i.set_vn(k as f32 / 20.0, k as f32 / 20.0, line(), H)); }
        t.run(16);
    }
    t.rest();
    let save = |t: &Test, name: &str| {
        let (w, d) = t.shot().unwrap();
        let h = d.len() as u32 / 4 / w;
        image::save_buffer(format!("{dir}/{name}.png"), &d, w, h, image::ExtendedColorType::Rgba8).unwrap();
    };
    use silky_flat::platform::ImeEdit;
    for k in 0..12 {
        for p in ["z", "zi"] {
            t.h.with_ime(|h| h.apply(ImeEdit::Preedit { range: None, text: p, cursor: None }));
            t.run(60);
        }
        if k >= 8 { save(&t, &format!("c{k:02}-pre")); }
        t.h.with_ime(|h| h.apply(ImeEdit::Commit { range: None, text: "字" }));
        for ms in [8u64, 40, 120] {
            t.run(if ms == 8 { 8 } else { ms - 8 });
            
        }
        t.run(200);
    }
    t.key("enter", false, true);
    for ms in [16u64, 60, 200, 600] { t.run(ms); save(&t, &format!("nl-{ms:03}")); }
    t.h.key("好", Some("好"));
    for ms in [16u64, 60, 200, 600] { t.run(ms); save(&t, &format!("nlc-{ms:03}")); }
}

/// 行尾用输入法打字：拼音比上屏的字长、折到了下一行，上屏后又放得下。框不马上缩回去（接着打多半又折下去，
/// 一高一矮地跳），停一阵才收
#[test]
fn composing_past_the_line_end_does_not_bounce() {
    use silky_flat::platform::ImeEdit;
    let t = Test::new(1.0);
    t.focus();
    // 打到第一行只剩一个汉字多一点
    loop {
        t.h.key("字", Some("字"));
        t.run(60);
        let (f, fr) = (t.look(|i| i.scroll_front()).unwrap(), t.look(|i| i.frame()).unwrap());
        if f.x.0 > fr.right().0 - 50.0 {
            break;
        }
    }
    t.h.key("a", Some("a"));
    t.rest();
    let one = t.frame().1;
    assert_eq!(one, one_line());
    for p in ["z", "zi", "zif", "zifu"] {
        t.h.with_ime(|h| {
            h.apply(ImeEdit::Preedit { range: None, text: p, cursor: None });
        });
        t.run(60);
    }
    t.run(600);
    assert_eq!(t.frame().1, one + INPUT_LINE_HEIGHT, "拼音折到下一行：框长高");
    t.h.with_ime(|h| {
        h.apply(ImeEdit::Commit { range: None, text: "字" });
    });
    t.run(500);
    assert_eq!(t.frame().1, one + INPUT_LINE_HEIGHT, "上屏后放得下了，先不收");
    // 又组字：接着留着
    t.h.with_ime(|h| {
        h.apply(ImeEdit::Preedit { range: None, text: "z", cursor: None });
    });
    t.run(500);
    assert_eq!(t.frame().1, one + INPUT_LINE_HEIGHT);
    t.h.with_ime(|h| {
        h.apply(ImeEdit::Preedit { range: None, text: "", cursor: None });
    });
    t.rest();
    assert_eq!(t.frame().1, one, "停下来才收回去");
}

