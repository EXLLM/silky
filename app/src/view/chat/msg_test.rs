//! 聊天消息：离屏窗口里放一段对话，看内容与位置。
//! 静止的画面可以存下来对照：SILKY_GOLD 为目录，SILKY_GOLD_SAVE 设了就存，没设就比

use std::time::Duration;

use silky_flat::platform::headless::Headless;
use silky_flat::*;

use crate::data::store::{AttachKind, Attachment, ConvMeta, Conversation, PageSettings, Settings, Store, StoredMsg, StoredRole, WebSource};
use crate::text::message::{Message, Role};
use crate::theme::{current_theme, look};
use crate::view::chat::md_render::SideScroll;
use crate::view::chat::msg_actions::{MsgAction, BAR_H};
use crate::view::chat::profile::Heads;
use crate::view::{fresh_chat, fresh_id, ChatRoot, ChatView, World};

const W: f32 = 560.0;
const H: f32 = 720.0;

/// 同一进程里几个离屏窗口并排画，动画的时间与画面会互相挤（见 think_grows 之类的测试），这里排队跑
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) struct Test {
    pub(super) h: Headless,
    _serial: std::sync::MutexGuard<'static, ()>,
}

fn said(role: StoredRole, text: &str) -> StoredMsg {
    StoredMsg { role, text: text.into(),
        speaker: 0,
        heard: None,
        hidden: Vec::new(), timers: Vec::new(), attachments: Vec::new(), sources: Vec::new(), calls: Vec::new(), took: Default::default(), ghost: false }
}

impl Test {
    pub(super) fn new(scale: f32, size_: (f32, f32), messages: Vec<StoredMsg>, tune: impl FnOnce(&mut Settings) + 'static) -> Self {
        Self::with_refresh(scale, size_, messages, Duration::from_millis(8), tune)
    }

    /// 世界是整个 ChatRoot，窗口里只放聊天页的消息区（不经根的外壳：消息区铺满整个窗口，与基准图的摆法一致）
    fn with_refresh(scale: f32, size_: (f32, f32), messages: Vec<StoredMsg>, refresh: Duration, tune: impl FnOnce(&mut Settings) + 'static) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let h = Headless::launch(Size::new(Px(size_.0), Px(size_.1)), scale, refresh, move |rt| {
            rt.open(PaneOptions { background: Srgba::from(current_theme().bg), ..PaneOptions::default() }, |fx| {
                let conv = Conversation { id: 7, title: String::new(), created: 0, updated: 0, model: String::new(), messages, meta: ConvMeta::default(),
                    mark: Default::default(),
                };
                let mut store = Store::blank(vec![conv]);
                tune(&mut store.settings);
                let mut w = ChatRoot::with_store(store, fx);
                // 等宽、粗体也用界面字体：基准图不随本机装了哪些字体变
                let f: Str = UI_FAMILY.into();
                let heads = Heads::new(&w.store.settings.profile);
                w.chat = ChatView::new(fresh_chat(), f.clone(), f.clone(), f, w.backend.clone(), heads);
                let ChatRoot { chat, store, avatars, .. } = &mut w;
                chat.load_conversation(7, store, avatars, fx);
                let screen = Screen::new(w.chat.table(fx));
                (w, screen)
            })
            .expect("开离屏窗口");
        });
        let t = Self { h, _serial: serial };
        t.run(3500);
        t
    }
    pub(super) fn run(&self, ms: u64) {
        self.h.run_for(Duration::from_millis(ms));
    }
    /// 拿着聊天页、记录与窗口做事（聊天页的操作大多要存记录）。算改过世界
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut ChatView, &mut Store, &mut Fx<World>) -> R) -> R {
        self.h.act(|w: &mut World, fx| f(&mut w.chat, &mut w.store, fx))
    }
    /// 只读地看聊天页
    pub(super) fn look<R>(&self, f: impl FnOnce(&ChatView) -> R) -> R {
        self.h.look(|w: &World| f(&w.chat))
    }
    /// 滚到内容的几成处（0 顶，1 底）
    fn scroll(&self, k: f32) {
        self.with(|c, _, _| {
            let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
            let y = ((total - vh).max(0.0) * k).round();
            c.scroll.borrow_mut().jump(y, total, vh);
        });
        self.run(3000);
    }
    fn shot(&self) -> Option<(u32, Vec<u8>)> {
        self.h.screenshot().ok().map(|(w, _, d)| (w, d))
    }
    /// 选取卡片：开着时它放的字
    fn picked(&self) -> Option<String> {
        self.h.look(|w: &World| w.picker.is_open().then(|| w.picker.text().to_owned()))
    }
    /// 文件预览：开着时它的文件名
    fn previewed(&self) -> Option<String> {
        self.h.look(|w: &World| w.picker.is_open().then(|| w.picker.preview_name().map(str::to_owned)).flatten())
    }
}

const MD: &str = "# 一级标题 Heading\n开头一段 **粗体 bold**、*斜体 italic*、`inline_code()`、~~删除 strike~~、[链接](https://example.com)，这一段要折到下一行去：The quick brown fox jumps over the lazy dog and runs away again.\n\n## 二级标题\n- 第一项\n- 第二项 with `code`\n  - 里面一层\n    - 再里面 **重点**\n- [x] 做完了\n- [ ] 还没做\n\n1. 序号一\n2. 序号二，很长很长的一项要折行：Lorem ipsum dolor sit amet, consectetur adipiscing elit.\n10. 序号十\n\n> 引用的一段，里面有 `x = 1`\n>\n> 第二段引用\n\n### 三级标题\n```rust\nfn main() {\n    println!(\"你好, world\");\n\n    let x = 1 + 2; // 注释\n}\n```\n\n---\n\n| 列一 | 说明 | 数 |\n|:---|:--:|---:|\n| 甲 | 一段会折行的说明文字，比较长的那种 | 1.25 |\n| 乙 | **短** | 300 |\n\n公式 $x^2 + y^2 = z^2$ 收尾。";
const WIDE: &str = "| 名称 | 类型 | 生态成熟度 | 启动时间 | 包体积 | 上手难度 | 社区活跃 | 适合场景 |\n|---|---|---|---|---|---|---|---|\n| Webpack | 打包器 | 非常成熟 | 很慢 | 中 | 高 | 稳定 | 大型项目、历史包袱重的老项目 |\n| Vite | 构建工具 | 成熟 | 极快 | 小 | 低 | 很活跃 | 新项目 |\n\n后面一段。";

fn files(names: &[(&str, AttachKind)]) -> Vec<Attachment> {
    names.iter().enumerate().map(|(k, (n, kind))| Attachment { name: (*n).into(), path: format!("/nowhere/{k}"), kind: *kind, size: 1536 << (k * 4), ..Attachment::default() }).collect()
}

fn chat() -> Vec<StoredMsg> {
    let mut att = said(StoredRole::User, "看看这几个文件");
    att.attachments = files(&[("报告终稿.pdf", AttachKind::File), ("a.zip", AttachKind::File), ("一个名字特别特别特别特别特别长的说明文件.md", AttachKind::Text)]);
    let mut web = said(StoredRole::Assistant, "查到了：答案是 **42**。");
    web.sources = vec![
        WebSource { title: "第一个网页 The first page".into(), url: "https://www.example.com/a/b?c".into(), snippet: "一段很长的摘要，说明这个网页在讲什么，通常会超过一行，于是要折到第二行去，再长就截掉：Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore.".into() },
        WebSource { title: String::new(), url: "http://b.org/".into(), snippet: String::new() },
    ];
    let mut drawn = said(StoredRole::Assistant, "");
    drawn.attachments = vec![Attachment { name: "生成的视频.mp4".into(), path: "/nowhere/v.mp4".into(), kind: AttachKind::Video, gen: "一只猫".into(), ..Attachment::default() }];
    vec![
        said(StoredRole::User, "你好，第一句"),
        said(StoredRole::Assistant, "短回复。"),
        said(StoredRole::User, "换行\n第二行 hello wörld，很长很长的一句要自动折到下一行去：The quick brown fox jumps over the lazy dog."),
        said(StoredRole::Assistant, MD),
        att,
        said(StoredRole::Assistant, "<think>先想一想：\n\n- 甲\n- 乙\n\n再想一想，这一段比较长，要折到下一行：Lorem ipsum dolor sit amet, consectetur.</think>想好了，这样回答。\n\n第二段。"),
        web,
        said(StoredRole::User, "再来一个表"),
        said(StoredRole::Assistant, WIDE),
        drawn,
        said(StoredRole::User, "最后一句"),
        said(StoredRole::Assistant, "好。"),
    ]
}

fn gold(t: &Test, name: &str, failures: &mut Vec<String>) {
    let shot = t.shot().expect("消息离屏画面");
    if let Err(error) = crate::view::gold_test::check_picture(&format!("msg-{name}"), &shot) {
        println!("{error}");
        failures.push(error);
    }
}

/// 默认的、深色描边的
fn looks() -> [(f32, bool, PageSettings); 3] {
    let plain = look();
    let mut full = plain;
    full.lines = true;
    [(1.0, false, plain), (1.25, true, full), (1.5, false, full)]
}

#[test]
fn looks_like_the_saved_pictures() {
    if std::env::var("SILKY_GOLD").is_err() {
        return;
    }
    let was = look();
    let mut failures = Vec::new();
    for (scale, dark, page) in looks() {
        crate::theme::set_look(page, dark);
        let name = |s: &str| format!("{scale}-{s}");
        {
            let t = Test::new(scale, (W, H), chat(), |_| {});
            for k in 0..6 {
                t.scroll(k as f32 * 0.2);
                gold(&t, &name(&format!("boxes-{k}")), &mut failures);
            }
            // 思考过程、参考网页展开；拉出一条的工具栏
            t.scroll(0.6);
            t.with(|c, _, _| {
                let (think, web) = (c.messages[5].id, c.messages[6].id);
                c.toggle_think(think, 0);
                c.toggle_sources(web);
            });
            t.run(4000);
            // 保留工具栏样本前的滚动。展开来源后的冻结图在固定刷新周期下对照。
            t.scroll(0.6);
            t.scroll(0.8);
            t.scroll(1.0);
            t.with(|c, _, _| {
                let id = c.messages[8].id;
                c.actions.toggle(id);
                c.editing = Some(c.messages[10].id);
            });
            t.run(3000);
            if scale == 1.0 {
                gold(&t, &name("tools"), &mut failures);
            }
        }
        {
            let t = Test::new(scale, (420.0, H), chat(), |s| {
                (s.reply_box, s.user_box) = (false, false);
                s.profile.show = false;
            });
            for k in 0..6 {
                t.scroll(k as f32 * 0.2);
                gold(&t, &name(&format!("plain-{k}")), &mut failures);
            }
        }
    }
    crate::theme::set_look(was, false);
    assert!(failures.is_empty(), "{} 张与基准不一致", failures.len());
}

#[test]
fn expanded_message_geometry() {
    struct Sample {
        heights: Vec<f32>,
        offset: f32,
        shot: (u32, Vec<u8>),
    }
    let full = std::env::var_os("SILKY_MESSAGE_GEOMETRY").is_some();
    let periods: &[u64] = if full { &[8, 11, 16] } else { &[8, 11] };
    let was = look();
    for (scale, dark, page) in looks() {
        if scale != 1.25 && !full {
            continue;
        }
        crate::theme::set_look(page, dark);
        let mut reference: Option<Vec<Sample>> = None;
        for &period in periods {
            let pictures = Headless::with_virtual_time(|| {
                let t = Test::with_refresh(scale, (W, H), chat(), Duration::from_millis(period), |_| {});
                for k in 0..6 {
                    t.scroll(k as f32 * 0.2);
                }
                t.scroll(0.6);
                t.with(|c, _, _| {
                    let (think, web) = (c.messages[5].id, c.messages[6].id);
                    c.toggle_think(think, 0);
                    c.toggle_sources(web);
                });
                t.run(4000);
                let mut pictures = Vec::with_capacity(2);
                for scroll in [0.6, 0.8] {
                    t.scroll(scroll);
                    assert!(t.h.settle(Duration::from_millis(200), Duration::from_secs(2)));
                    let (heights, offset) = t.look(|c| (c.hidx.h.clone(), c.scroll.borrow().offset_px()));
                    let shot = t.shot().expect("落定画面");
                    if scale == 1.25 && crate::view::gold_test::enabled() {
                        let name = format!("msg-{scale}-open-{scroll}");
                        crate::view::gold_test::check_picture(&name, &shot).unwrap_or_else(|error| panic!("{error}"));
                    }
                    pictures.push(Sample { heights, offset, shot });
                }
                assert_eq!(t.h.verify(0).expect("同一时刻重绘").0, 0, "s{scale}，{period} ms");
                pictures
            });
            if let Some(reference) = &reference {
                for (actual, expected) in pictures.iter().zip(reference) {
                    assert_eq!(actual.heights, expected.heights, "s{scale}，{period} ms");
                    assert_eq!(actual.offset, expected.offset, "s{scale}，{period} ms");
                    assert_eq!(actual.shot.0, expected.shot.0);
                    let d = crate::view::gold_test::difference(actual.shot.0, &actual.shot.1, &expected.shot.1, 0);
                    assert_eq!(d.0, 0, "s{scale}，{period} ms，{d:?}");
                }
            } else {
                reference = Some(pictures);
            }
        }
    }
    crate::theme::set_look(was, false);
}

#[test]
fn a_loaded_avatar_updates_the_message_picture() {
    let messages = vec![said(StoredRole::User, "换头像后，这条消息也要更新。")];
    let t = Test::new(1.25, (W, H), messages, |s| s.profile.show = true);
    assert!(t.h.settle(Duration::from_millis(200), Duration::from_secs(3)));
    let before = t.shot().expect("默认头像的画面");
    let image = image::RgbaImage::from_pixel(24, 24, image::Rgba([217, 24, 67, 255]));
    t.h.act(|w: &mut World, _| w.avatars.set_decoded(Role::User, "avatar-fixture.png".into(), std::sync::Arc::new(image.into())));
    t.run(1000);
    assert!(t.h.settle(Duration::from_millis(200), Duration::from_secs(3)));
    let after = t.shot().expect("换过头像的画面");
    let colored = |shot: &(u32, Vec<u8>)| shot.1.chunks_exact(4).filter(|p| p[0] > 180 && p[1] < 45 && p[2] < 90).count();
    assert!(colored(&after) > colored(&before) + 20, "头像已经画入消息列表");
    assert_eq!(t.h.verify(0).expect("同一时刻重绘").0, 0);
}

/// 屏幕上含这段字、露在消息区里的那一行（逻辑像素，缩放为 1）。只有标题、说明这类短字在这里找得到，正文另按位置找
fn rect(t: &Test, needle: &str) -> Option<[f32; 4]> {
    t.look(|c| {
        let [ax, ay, aw, ah] = c.shared.area.get();
        let e = c.flat.as_ref()?.engine().borrow();
        let i = (0..e.rows().len()).find(|&i| e.text_of(i).contains(needle))?;
        let r @ [x, y, w, h] = e.seen(e.rows()[i].id)?;
        (h > 0.5 && y + h > ay && y < ay + ah && x + w > ax && x < ax + aw).then_some(r)
    })
}

/// 那一行的中心
fn at(t: &Test, needle: &str) -> (f32, f32) {
    let [x, y, w, h] = rect(t, needle).unwrap_or_else(|| panic!("屏幕上没有「{needle}」"));
    (x + w / 2.0, y + h / 2.0)
}

/// 第 i 条消息在屏幕上的上缘与高度（滚动、消息区的顶边都算进去）
fn frame_of(t: &Test, i: usize) -> (f32, f32) {
    t.look(|c| {
        let ay = c.shared.area.get()[1];
        (ay + c.hidx.top_at(i) - c.scroll.borrow().offset_px(), c.messages[i].measured.get().1)
    })
}

/// 第 i 条消息里，离上缘 from_top、横坐标为 x 的一点（落在气泡的字上；工具栏打开后消息变高，所以从上算）
fn in_msg(t: &Test, i: usize, x: f32, from_top: f32) -> (f32, f32) {
    (x, frame_of(t, i).0 + from_top)
}

/// 第 i 条消息的高度：展开、收起思考过程与网页列表时它跟着变
fn height(t: &Test, i: usize) -> f32 {
    frame_of(t, i).1
}

/// 第 i 条消息滚到视口顶上，等落定
fn show(t: &Test, i: usize) {
    t.with(|c, _, _| {
        let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
        c.scroll.borrow_mut().jump((c.hidx.top_at(i) - 8.0).max(0.0), total, vh);
    });
    t.run(3000);
}

/// 长消息的工具栏在正文底下，打开后把它滚到视口内。
fn show_toolbar(t: &Test, i: usize) {
    t.with(|c, _, _| {
        let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
        c.scroll.borrow_mut().jump(c.hidx.top_at(i + 1) - vh * 0.5, total, vh);
    });
    t.run(800);
}

/// 鼠标键按下或松开
fn tap(t: &Test, b: Button, down: bool, x: f32, y: f32) {
    let (position, mods) = (Point::new(Px(x), Px(y)), Mods::default());
    let e = if down {
        RawInput::PointerDown(PointerDown { button: b, at: position, mods, clicks: 1 })
    } else {
        RawInput::PointerUp(PointerUp { button: b, at: position, mods, clicks: 1 })
    };
    t.h.input(e);
    t.run(16);
}

/// 按着左键挪到 (x, y)
fn drag_to(t: &Test, x: f32, y: f32) {
    t.h.input(RawInput::PointerMove(PointerMove { at: Point::new(Px(x), Px(y)), held: Some(Button::Left), mods: Mods::default() }));
    t.run(16);
}

/// 第 i 条消息的工具栏：打开着（可点）、露出的高度
fn bar(t: &Test, i: usize) -> (bool, f32) {
    t.look(|c| {
        let id = c.messages[i].id;
        (c.actions.live(id), c.actions.reveal_of(id).area)
    })
}

/// 两条短回复的气泡里（用户那条在右，助手那条在左）
const USER_AT: f32 = 470.0;
const REPLY_AT: f32 = 70.0;
const BUBBLE_AT: f32 = 57.0;
/// 宽表格里 Webpack 那一行离消息上缘的距离（表头在它上面）
const TABLE_AT: f32 = 125.0;

/// 按住往下拽过门限松手：工具栏拉出来，停住；再按住往上推过一半松手：收回去
#[test]
fn drag_toolbar() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 0);
    let (x, y) = in_msg(&t, 1, REPLY_AT, BUBBLE_AT);
    t.h.mouse_move(x, y);
    tap(&t, Button::Left, true, x, y);
    // 往下 80px，过了 SNAP_AT（64px）
    for k in 1..=20 {
        drag_to(&t, x, y + 4.0 * k as f32);
    }
    tap(&t, Button::Left, false, x, y + 80.0);
    t.run(800);
    let (live, area) = bar(&t, 1);
    assert!(live && (area - BAR_H).abs() < 0.5, "拽过门限松手：工具栏打开着 {area}");

    // 在打开着的消息上往上推 60px：收回
    let (x, y) = in_msg(&t, 1, REPLY_AT, BUBBLE_AT);
    tap(&t, Button::Left, true, x, y);
    for k in 1..=20 {
        drag_to(&t, x, y - 3.0 * k as f32);
    }
    tap(&t, Button::Left, false, x, y - 60.0);
    t.run(800);
    assert_eq!(bar(&t, 1), (false, 0.0), "往上推过一半：收回");
}

/// 右键切换工具栏：第一下打开，第二下收起
#[test]
fn right_click_toolbar() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 0);
    let (x, y) = in_msg(&t, 1, REPLY_AT, BUBBLE_AT);
    t.h.mouse_move(x, y);
    tap(&t, Button::Right, true, x, y);
    tap(&t, Button::Right, false, x, y);
    t.run(800);
    let (live, area) = bar(&t, 1);
    assert!(live && (area - BAR_H).abs() < 0.5, "右键：打开 {area}");
    tap(&t, Button::Right, true, x, y);
    tap(&t, Button::Right, false, x, y);
    t.run(800);
    assert_eq!(bar(&t, 1), (false, 0.0), "再右键：收起");
}

/// 点在消息外面（点了上面那条提问）：工具栏收起
#[test]
fn click_outside_closes_toolbar() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 0);
    let (x, y) = in_msg(&t, 1, REPLY_AT, BUBBLE_AT);
    t.h.mouse_move(x, y);
    tap(&t, Button::Right, true, x, y);
    tap(&t, Button::Right, false, x, y);
    t.run(800);
    assert!(bar(&t, 1).0, "先打开");
    let (x, y) = in_msg(&t, 0, USER_AT, BUBBLE_AT);
    t.h.click(x, y);
    t.run(800);
    assert_eq!(bar(&t, 1), (false, 0.0), "点在外面：收起");
}

/// 工具栏的复制：内容进剪贴板，工具栏先收起
#[test]
fn copy_button() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 0);
    let (x, y) = in_msg(&t, 1, REPLY_AT, BUBBLE_AT);
    t.h.mouse_move(x, y);
    tap(&t, Button::Right, true, x, y);
    tap(&t, Button::Right, false, x, y);
    t.run(800);
    t.h.act(|_: &mut World, fx| fx.set_clipboard_text("旧内容".into()));
    let (x, y) = at(&t, "复制");
    t.h.click(x, y);
    // 点下后按钮先换字、扫过流光，过 PRESS_HOLD 才执行
    t.run(800);
    let got = t.h.act(|_: &mut World, fx| fx.clipboard_text());
    assert_eq!(got.as_deref(), Some("短回复。"));
    assert_eq!(bar(&t, 1).0, false, "点了按钮：工具栏收起");
}

/// 思考过程的标题行点开、点回去收起：高度随时间一路长开、再落回原来的高度（不是一下子跳过去）
#[test]
fn think_grows_and_shrinks_over_time() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 5);
    let closed = height(&t, 5);
    let (x, y) = at(&t, "思考过程");
    t.h.click(x, y);
    let opening: Vec<f32> = (0..40).map(|_| { t.run(20); height(&t, 5) }).collect();
    let open = *opening.last().expect("采过样");
    assert!(open > closed + 30.0, "点标题：展开，消息变高 {closed} → {open}");
    assert!(opening.iter().any(|h| *h > closed + 2.0 && *h < open - 2.0), "展开途中停在过半开的高度：{opening:?}");

    let (x, y) = at(&t, "思考过程");
    t.h.click(x, y);
    let closing: Vec<f32> = (0..40).map(|_| { t.run(20); height(&t, 5) }).collect();
    assert!(closing.iter().any(|h| *h > closed + 2.0 && *h < open - 2.0), "收起途中也有过渡：{closing:?}");
    assert!((height(&t, 5) - closed).abs() < 1.0, "再点：收起回原来的高度 {closed}，实际 {}", height(&t, 5));
}

/// 参考网页的说明点开列出网页、点回去收起（看消息的高度：展开时它长出来）
#[test]
fn sources_list_opens_and_closes() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 6);
    let closed = height(&t, 6);
    let (x, y) = at(&t, "条参考");
    t.h.click(x, y);
    t.run(1500);
    assert!(height(&t, 6) > closed + 30.0, "点说明：列出网页，消息变高 {closed} → {}", height(&t, 6));
    let (x, y) = at(&t, "条参考");
    t.h.click(x, y);
    t.run(1500);
    // 收起后比原来多 1px 上下（列表的取整），不计较
    assert!((height(&t, 6) - closed).abs() < 2.0, "再点：收起，{closed} → {}", height(&t, 6));
}

/// 落定之后滚轮向下：位置确实动了，动了不少（滚轮的每一下都生效）
#[test]
fn wheel_scroll_moves_the_list() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 0);
    assert!(t.h.settle(Duration::from_millis(400), Duration::from_secs(5)), "先落定");
    let [x, y, w, h] = t.look(|c| c.shared.area.get());
    let (px_x, px_y) = (x + w / 2.0, y + h / 2.0);
    let before = t.look(|c| c.scroll.borrow().offset_px());
    for k in 0..120 {
        if k % 4 == 0 {
            t.h.wheel(px_x, px_y, -40.0);
        }
        t.h.pump();
        std::thread::sleep(Duration::from_millis(8));
    }
    t.run(1000);
    let after = t.look(|c| c.scroll.borrow().offset_px());
    assert!(after - before > 100.0, "滚轮向下，位置没动：{before} → {after}");
}

#[test]
fn reopened_project_messages_reveal_from_top_to_bottom() {
    Headless::with_virtual_time(|| {
        let messages = (0..48).map(|i| said(StoredRole::User, &format!("记录 {i}"))).collect();
        let t = Test::with_refresh(1.0, (W, 620.0), messages, Duration::from_millis(4), |settings| {
            settings.profile.show = false;
            settings.user_box = false;
        });
        t.h.act(|w: &mut World, fx| {
            let ChatRoot { chat, store, avatars, .. } = w;
            store.settings.projects.push(crate::data::store::Project { id: 1, ..Default::default() });
            store.settings.current_project = 1;
            store.update_meta(7, |meta| meta.project = 1);
            store.set_scope(1);
            chat.load_conversation(7, store, avatars, fx);
        });
        t.run(2400);
        let times = t.look(|c| {
            assert_eq!(c.project, 1);
            let offset = c.scroll.borrow().offset_px();
            let vh = c.shared.viewport.get().1;
            c.messages.iter().enumerate().filter_map(|(i, m)| {
                let top = c.hidx.top_at(i) - offset;
                let bottom = top + c.hidx.h[i];
                (top >= 0.0 && bottom <= vh).then(|| (i, m.rise_began().expect("可见消息应已排期")))
            }).collect::<Vec<_>>()
        });
        assert!(times.len() >= 3, "{times:?}");
        assert!(times.windows(2).all(|pair| pair[0].1 < pair[1].1), "{times:?}");
    });
}

#[test]
fn newly_visible_messages_refresh_in_both_scroll_directions() {
    Headless::with_virtual_time(|| {
        let messages = (0..64).map(|i| said(StoredRole::User, &format!("记录 {i}"))).collect();
        let t = Test::new(1.0, (W, 420.0), messages, |settings| {
            settings.profile.show = false;
            settings.user_box = false;
        });
        let [x, y, w, h] = t.look(|c| c.shared.area.get());
        let at = Point::new(Px(x + w * 0.5), Px(y + h * 0.5));

        for dy in [1200.0_f32, -540.0] {
            let (previous_pos, previous_time) = t.look(|c| (c.scroll.borrow().offset_px(), crate::motion::spring::now()));
            for (phase, dy) in [(TouchPhase::Started, 0.0), (TouchPhase::Moved, dy)] {
                t.h.input(RawInput::Wheel(WheelInput {
                    at,
                    phase,
                    delta: WheelDelta::Px(Point::new(Px(0.0), Px(dy))),
                    mods: Mods::default(),
                    finger: None,
                }));
            }
            t.run(96);
            let times = t.look(|c| {
                let offset = c.scroll.borrow().offset_px();
                assert!((offset - previous_pos) * dy < 0.0);
                let vh = c.shared.viewport.get().1;
                c.messages
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| {
                        let top = c.hidx.top_at(i) - offset;
                        let bottom = top + c.hidx.h[i];
                        (top >= 24.0 && bottom <= vh - 24.0).then(|| {
                            let started = m.rise_began().unwrap_or_else(|| panic!("消息 {i} 可见却没有排期"));
                            assert!(started >= previous_time, "消息 {i} 沿用了上次的排期");
                            started
                        })
                    })
                    .collect::<Vec<_>>()
            });
            assert!(times.len() >= 3, "{times:?}");
            assert!(times.windows(2).all(|pair| if dy > 0.0 { pair[0] > pair[1] } else { pair[0] < pair[1] }), "{times:?}");
        }
    });
}

/// 回复对话框里的正文：框不比内容高（表格曾让长回复末尾多出 63px 空白，silky-bug.md 第 2 条）；
/// 有代码块、表格、分隔线、引用的回复整框铺满，这些块撑满框的内容宽度（曾窄 6px，第 1 条）
#[test]
fn reply_box_fits_its_content() {
    let mut parts: Vec<&str> = MD.split("\n\n").collect();
    parts.push(MD);
    for text in parts {
        let t = Test::new(1.0, (W, 1600.0), vec![said(StoredRole::User, "问"), said(StoredRole::Assistant, text)], |_| {});
        let natural = t.look(|c| c.messages[1].box_natural.get());
        let [boxed, doc] = t.look(|c| {
            let e = c.flat.as_ref().expect("消息表").engine().borrow();
            let rows = e.rows();
            // 框的内容层（PANEL）的尺寸就是 box_probe 量出的；它的最后一个孩子是正文盒，正文盒里是排好的 Markdown
            let panel = (0..rows.len())
                .filter(|&i| e.seen(rows[i].id).is_some_and(|r| (r[2] - natural.0).abs() < 0.01 && (r[3] - natural.1).abs() < 0.01))
                .last()
                .expect("对话框的内容层");
            let (mut k, end, mut last) = (panel + 1, panel + rows[panel].len as usize, panel + 1);
            while k < end {
                last = k;
                k += rows[k].len as usize;
            }
            [last, last + 1].map(|i| e.seen(rows[i].id).expect("正文看得见"))
        });
        let head: String = text.chars().take(12).collect();
        assert_eq!(boxed[3], doc[3], "「{head}」正文盒与排好的内容一样高");
        let md = crate::text::markdown::parse(text);
        if crate::view::chat::md_render::wants_full_width(&md) {
            assert_eq!(boxed[2], natural.0 - 2.0 * crate::text::message::BOX_PAD.0, "「{head}」铺满框的内容宽度");
        }
    }
}

/// 同一段滚动：绝大多数帧不整个重写列表，只挪位置
#[test]
fn wheel_scroll_frames_only_move() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 0);
    assert!(t.h.settle(Duration::from_millis(400), Duration::from_secs(5)), "先落定");
    let [x, y, w, h] = t.look(|c| c.shared.area.get());
    let (px_x, px_y) = (x + w / 2.0, y + h / 2.0);
    let mut last = t.look(|c| c.last_full);
    let (mut frames, mut rewrites) = (0, 0);
    for k in 0..120 {
        if k % 4 == 0 {
            t.h.wheel(px_x, px_y, -40.0);
        }
        t.h.pump();
        if t.h.frame() {
            frames += 1;
            let now = t.look(|c| c.last_full);
            if now != last {
                rewrites += 1;
                last = now;
            }
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    assert!(frames >= 20 && rewrites * 2 < frames, "{frames} 帧里有 {rewrites} 帧整个重写");
}

#[test]
fn touch_pan_samples_reuse_the_message_table() {
    Headless::with_virtual_time(|| {
        let messages = (0..48).map(|i| said(StoredRole::User, &format!("消息 {i}"))).collect();
        let t = Test::new(1.0, (320.0, H), messages, |s| s.profile.show = false);
        t.scroll(0.5);
        let [x, y, w, h] = t.look(|c| c.shared.area.get());
        let at = Point::new(Px(x + w * 0.5), Px(y + h * 0.5));
        let pan = |phase, dy| {
            t.h.input(RawInput::Wheel(WheelInput {
                at, phase, delta: WheelDelta::Px(Point::new(Px(0.0), Px(dy))), mods: Mods::default(), finger: Some(at),
            }));
            t.run(8);
        };
        let before = t.look(|c| c.scroll.borrow().offset_px());
        pan(TouchPhase::Started, 0.0);
        let mut last = t.look(|c| c.last_full);
        let mut rewrites = 0;
        for _ in 0..32 {
            pan(TouchPhase::Moved, -2.0);
            let next = t.look(|c| c.last_full);
            rewrites += usize::from(next != last);
            last = next;
        }
        assert!(t.look(|c| c.scroll.borrow().offset_px()) > before + 40.0);
        assert!(rewrites < 8, "32 次触摸滚动重写了 {rewrites} 次");
        pan(TouchPhase::Ended, 0.0);
    });
}

/// 流式输出：一段段追加，结束后不再流式、内容完整，然后安静下来
#[test]
fn streaming_reply() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    let id = fresh_id();
    let i = t.with(|c, _, _| {
        c.messages.push(Message::streaming(id, Role::Assistant));
        c.messages.len() - 1
    });
    let mut full = String::new();
    for k in 0..5 {
        let chunk = format!("第{k}段，流式输出的内容。");
        full.push_str(&chunk);
        assert!(t.with(|c, store, fx| c.push_reply(i, id, &chunk, store, fx)), "还在流式输出");
        t.run(100);
    }
    let (len, done) = t.look(|c| (c.messages[i].text.len(), c.messages[i].done));
    assert!(len == full.len() && !done, "一段段长出来：{len} / {}", full.len());
    t.with(|c, store, fx| c.end_reply(i, id, None, store, fx));
    t.run(1000);
    let (text, done) = t.look(|c| (c.messages[i].text.clone(), c.messages[i].done));
    assert!(done && text == full, "结束了：内容完整，不再流式");
    assert!(t.h.settle(Duration::from_millis(400), Duration::from_secs(5)), "结束后安静下来");
}

/// 落定之后不再要帧：连续一秒都没有人要
#[test]
fn idle_asks_for_no_frames() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    assert!(t.h.settle(Duration::from_millis(400), Duration::from_secs(5)), "先落定");
    for _ in 0..100 {
        t.h.pump();
        assert!(!t.h.frame_pending(), "落定后又要了一帧");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 分出一页：不 panic，剩下的页照样能画
#[test]
fn split_page() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    let before = t.shot().expect("画过");
    let old = t.with(|c, store, fx| c.split_off_page(store, fx));
    assert!(old.is_some(), "有消息，分得出去");
    t.run(1000);
    let after = t.shot().expect("还能画");
    assert!(after.1 != before.1, "剩下的是空的新页，画面换了");
    assert!(t.look(|c| c.messages.is_empty()));
}

/// 横着滚的表格的位置：Scroller::step 只是夹到范围里再读出来
fn side_x(side: &SideScroll) -> f32 {
    silky_flat::Scroller::step(side, std::time::Instant::now(), 1.0).0
}

/// 按住 Shift 的滚轮（触控板的横划）
fn shift_wheel(t: &Test, x: f32, y: f32, dy: f32) {
    t.h.input(RawInput::Wheel(WheelInput {
        at: Point::new(Px(x), Px(y)),
        delta: WheelDelta::Px(Point::new(Px(0.0), Px(dy))),
        mods: Mods { shift: true, ..Mods::default() },
        phase: TouchPhase::Moved,
        finger: None,
    }));
    t.run(16);
}

/// 宽表格：按住 Shift 滚轮表格横着滚，滚到头为止；不按 Shift 的滚轮照常滚消息列表。
/// （按住拖横着滚只在手机上有，桌面上不做）
#[test]
fn table_scrolls_sideways_with_shift_wheel() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 8);
    let side = t.look(|c| c.messages[8].md_view().and_then(|md| md.sides.borrow().values().next().cloned())).expect("有横着滚的表");
    let before = side_x(&side);
    let (x, y) = (W * 0.5, frame_of(&t, 8).0 + TABLE_AT);
    shift_wheel(&t, x, y, -60.0);
    t.run(1000);
    let after = side_x(&side);
    assert!(after - before > 30.0, "按住 Shift 向下滚，表格应当横着动：{before} → {after}");
    for _ in 0..30 {
        shift_wheel(&t, x, y, -200.0);
    }
    t.run(1000);
    let end = side_x(&side);
    for _ in 0..5 {
        shift_wheel(&t, x, y, -200.0);
    }
    t.run(1000);
    assert!((side_x(&side) - end).abs() < 0.5, "到头为止：再滚也不动了（{end}）");

    // 列表往下已经到底了（这条消息后面没多少），往上滚：不按 Shift 的竖向滚轮照常滚列表
    let (list_before, scroll_before) = (t.look(|c| c.scroll.borrow().offset_px()), side_x(&side));
    plain_wheel(&t, x, y, 200.0);
    t.run(1000);
    assert!(t.look(|c| c.scroll.borrow().offset_px()) < list_before - 10.0, "不按 Shift：消息列表照常往上滚");
    assert!((side_x(&side) - scroll_before).abs() < 0.5, "不按 Shift：表格不横着滚");
}

/// 不按 Shift 的竖向滚轮
fn plain_wheel(t: &Test, x: f32, y: f32, dy: f32) {
    t.h.wheel(x, y, dy);
    t.run(16);
}

/// 工具栏的复制（整条消息，带代码块）：剪贴板里是原文，代码块的内容与围栏都在
#[test]
fn copy_keeps_the_code_block() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 3);
    let (x, y) = in_msg(&t, 3, 100.0, 40.0);
    t.h.mouse_move(x, y);
    tap(&t, Button::Right, true, x, y);
    tap(&t, Button::Right, false, x, y);
    t.run(800);
    assert!(bar(&t, 3).0, "右键打开了长消息的工具栏");
    show_toolbar(&t, 3);
    t.h.act(|_: &mut World, fx| fx.set_clipboard_text("旧内容".into()));
    let (x, y) = at(&t, "复制");
    t.h.click(x, y);
    // 点下后按钮先换字、扫过流光，过 PRESS_HOLD 才执行
    t.run(800);
    let got = t.h.act(|_: &mut World, fx| fx.clipboard_text());
    assert_eq!(got.as_deref(), Some(MD), "复制下来的是整条的原文");
}

#[test]
fn narrow_toolbar_scrolls_sideways_and_keeps_delete_feedback() {
    Headless::with_virtual_time(|| {
        let t = Test::new(1.0, (320.0, H), vec![said(StoredRole::User, "问题"), said(StoredRole::Assistant, "回复")], |_| {});
        let swipe = |(x, y), dx| {
            let start = Point::new(Px(x), Px(y));
            for (phase, delta) in [(TouchPhase::Started, 0.0), (TouchPhase::Moved, dx), (TouchPhase::Ended, 0.0)] {
                t.h.input(RawInput::Wheel(WheelInput {
                    at: start, phase, delta: WheelDelta::Px(Point::new(Px(delta), Px(0.0))), mods: Mods::default(), finger: Some(start),
                }));
                t.run(16);
            }
        };
        t.with(|c, _, _| c.actions.toggle(c.messages[0].id));
        t.run(1500);
        assert!(rect(&t, "复制").is_none());
        swipe(at(&t, "删除"), 280.0);
        assert!(rect(&t, "复制").is_some());

        let id = t.with(|c, _, _| {
            let id = c.messages[1].id;
            c.actions.toggle(id);
            id
        });
        t.run(1500);
        assert!(rect(&t, "删除").is_none());
        let before = t.look(|c| c.scroll.borrow().offset_px());
        swipe(at(&t, "复制"), -280.0);
        assert_eq!(t.look(|c| c.scroll.borrow().offset_px()), before);
        let (x, y) = at(&t, "删除");
        t.h.click(x, y);
        t.run(160);
        assert!(rect(&t, "删除中…").is_some());
        t.run(3200);
        assert!(t.look(|c| c.index_of(id).is_none()));
    });
}

/// 工具栏的按钮：光划到哪个按钮，哪个按钮的字就变色；移开工具栏就熄灭。光只是路过消息不会把工具栏拉出来
#[test]
fn toolbar_buttons_light_up_under_the_pointer() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 0);
    let id = t.look(|c| c.messages[1].id);
    let (x, y) = in_msg(&t, 1, REPLY_AT, BUBBLE_AT);
    t.h.mouse_move(x, y);
    t.run(300);
    assert!(!bar(&t, 1).0, "光只是路过：工具栏不开");
    tap(&t, Button::Right, true, x, y);
    tap(&t, Button::Right, false, x, y);
    t.run(800);
    assert!(bar(&t, 1).0, "右键打开了");

    let (bx, by) = at(&t, "删除");
    t.h.mouse_move(bx, by);
    t.run(100);
    assert_eq!(t.look(|c| c.action_hover), Some((id, MsgAction::Delete)), "划到删除上：亮起");
    assert!(bar(&t, 1).0, "划过按钮不收起");

    let (ox, oy) = in_msg(&t, 0, USER_AT, BUBBLE_AT);
    t.h.mouse_move(ox, oy);
    t.run(100);
    assert_eq!(t.look(|c| c.action_hover), None, "移出工具栏：熄灭");
    assert!(bar(&t, 1).0, "移开不收起，收起要点外面或再右键");
}

#[test]
fn reply_color_stays_and_highlight_clears_when_toolbar_is_clicked() {
    Headless::with_virtual_time(|| {
        let mut page = PageSettings::default();
        page.bar_glass = false;
        page.colors.toolbar_bar = crate::data::store::BoxStyle::of(hex_rgb(0xff00ff).into());
        crate::theme::set_look(page, false);
        let t = Test::new(1.0, (W, H), chat(), |_| {});
        show(&t, 0);
        let reply_fill = || {
            let (x, y) = t.look(|c| c.messages[1].box_origin.get());
            let (w, pixels) = t.shot().expect("回复框截图");
            let i = ((y as usize + 14) * w as usize + x as usize + 8) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        };
        let highlight_pixels = || {
            let (_, pixels) = t.shot().expect("亮条截图");
            pixels.chunks_exact(4).filter(|p| p[0] > 235 && p[1] < 175 && p[2] > 235).count()
        };
        let before = reply_fill();
        let (x, y) = in_msg(&t, 1, REPLY_AT, BUBBLE_AT);
        tap(&t, Button::Right, true, x, y);
        tap(&t, Button::Right, false, x, y);
        t.run(900);
        let opened = reply_fill();
        assert!(before.into_iter().zip(opened).all(|(a, b)| a.abs_diff(b) <= 2), "展开前后回复框底色 {before:?} → {opened:?}");

        let (x, y) = at(&t, "复制");
        t.h.mouse_move(x, y);
        t.run(32);
        let entering = highlight_pixels();
        t.run(300);
        let ready = highlight_pixels();
        assert!(entering < ready && ready > 0, "亮条从局部展开 {entering} → {ready}");

        t.h.click(x, y);
        t.run(48);
        let fading = highlight_pixels();
        assert!(fading < ready, "点下后亮条开始淡出 {ready} → {fading}");
        t.run(80);
        assert_eq!(highlight_pixels(), 0, "淡出结束后亮条消失");
        let clicked = reply_fill();
        assert!(opened.into_iter().zip(clicked).all(|(a, b)| a.abs_diff(b) <= 2), "点下前后回复框底色 {opened:?} → {clicked:?}");
        t.run(2200);
        assert_eq!(highlight_pixels(), 0, "工具栏收完后亮条消失");
    });
}

/// 附件卡片：能看的（PDF、文本）点开就去读；别的（zip）点了没有反应。读不到的文件在消息上注明
#[test]
fn attachment_cards_open_only_what_can_be_viewed() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 4);
    let note = |t: &Test| t.look(|c| c.messages[4].note.as_ref().map(|s| s.to_string()));

    let (x, y) = at(&t, "a.zip");
    t.h.click(x, y);
    t.run(1000);
    assert_eq!(note(&t), None, "zip 点了没反应");

    let (x, y) = at(&t, "报告终稿.pdf");
    t.h.click(x, y);
    t.run(1000);
    assert!(note(&t).is_some_and(|n| n.starts_with("打不开")), "PDF 点开去读，文件不在就注明：{:?}", note(&t));
    assert!(t.previewed().is_none(), "没读到就不预览");
}

/// 附件卡片点开一份真的文件：交给预览（事件里带着文件名）
#[test]
fn attachment_opens_a_preview_of_the_file() {
    let path = std::env::temp_dir().join(format!("silky-msg-test-{}.md", std::process::id()));
    std::fs::write(&path, "# 预览\n").expect("写得下");
    let mut q = said(StoredRole::User, "看看这个");
    q.attachments = vec![Attachment { name: "说明.md".into(), path: path.display().to_string(), kind: AttachKind::Text, size: 8, ..Attachment::default() }];
    let t = Test::new(1.0, (W, H), vec![q], |_| {});
    show(&t, 0);
    let (x, y) = at(&t, "说明.md");
    t.h.click(x, y);
    t.run(1000);
    let previewed = t.previewed();
    std::fs::remove_file(&path).ok();
    assert_eq!(previewed.as_deref(), Some("说明.md"), "交给了预览卡片");
}

/// 长消息选取：工具栏的“选取”把整条正文交给选取卡片（表格、代码块都在里面）
#[test]
fn select_hands_the_whole_long_reply_over() {
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    show(&t, 3);
    let (x, y) = in_msg(&t, 3, 100.0, 40.0);
    t.h.mouse_move(x, y);
    tap(&t, Button::Right, true, x, y);
    tap(&t, Button::Right, false, x, y);
    t.run(800);
    assert!(bar(&t, 3).0, "右键打开了长消息的工具栏");
    show_toolbar(&t, 3);
    let (x, y) = at(&t, "选取");
    t.h.click(x, y);
    // 点下后按钮先换字、扫过流光，过 PRESS_HOLD 才执行
    t.run(800);
    let want = t.with(|c, _, _| c.messages[3].select_text());
    assert!(want.contains("println!") && want.contains("1.25") && want.contains("一级标题"), "选取的文字是整条：{want}");
    assert_eq!(t.picked(), Some(want), "交给了选取卡片");
    assert!(!bar(&t, 3).0, "选取之后工具栏收起");
}

/// 代码块里一行很长：折行，尾巴在气泡里看得见（代码块没有横着滚）
#[test]
fn long_code_line_wraps_inside_the_bubble() {
    let long = format!("let v = [{}END];", "1, ".repeat(60));
    let msgs = vec![said(StoredRole::User, "写个数组"), said(StoredRole::Assistant, &format!("```rust\n{long}\n```"))];
    let t = Test::new(1.0, (W, H), msgs, |_| {});
    show(&t, 1);
    // 正文没有按字找的行（rect 只找得到标题、说明），按位置：这一条消息竖着占的那一段里，所有露出的行都不出列
    let (top, h) = frame_of(&t, 1);
    let right = t.look(|c| {
        let e = c.flat.as_ref().expect("有平表").engine().borrow();
        (0..e.rows().len()).filter_map(|i| e.seen(e.rows()[i].id)).filter(|r| r[2] > 0.5 && r[1] >= top && r[1] + r[3] <= top + h + 0.5).map(|r| r[0] + r[2]).fold(f32::MIN, f32::max)
    });
    assert!(right <= 536.5, "代码没伸出列：右缘 {right}");
    assert!(h > 80.0, "一行很长，折成了好几行：消息高 {h}");
}


/// 新消息入场的那半秒消息列表重写了几遍表（render_stats 的 chat）：入场按时间求值、交给引擎每帧摆（见 Ui::swing），
/// 只有排它、量它与落定时的那几遍，入场途中不逐帧重写
#[test]
fn an_entering_message_does_not_rewrite_the_list() {
    use crate::view::debug::render_stats::chat_writes_here;
    let t = Test::new(1.0, (W, H), chat(), |_| {});
    t.h.settle(Duration::from_millis(300), Duration::from_secs(5));
    t.with(|c, _, _| c.messages.push(Message::completed(fresh_id(), Role::User, "先热一遍")));
    t.h.settle(Duration::from_millis(300), Duration::from_secs(5));
    let before = chat_writes_here();
    t.with(|c, _, _| c.messages.push(Message::completed(fresh_id(), Role::User, "新的一句")));
    let frames = t.h.run_for(Duration::from_millis(700));
    let writes = chat_writes_here() - before;
    assert!(writes <= 6, "只有排版、量高度与落定时的那几遍：{writes} 遍 / {frames} 帧");
}

#[test]
fn saving_shares_unchanged_text_and_todo_scans_only_the_newest() {
    let (s, e) = crate::ai::tools::AGENT_TAGS;
                let mut msgs = chat();
    msgs[3].text = format!("{s}todo {{\"todos\": [{{\"content\": \"Old\", \"status\": \"pending\"}}]}}{e}").into();
    let t = Test::new(1.0, (W, H), msgs, |_| {});
    t.with(|c, store, _| {
        c.persist(store);
        let before: Vec<std::sync::Arc<str>> = store.get(7).unwrap().messages.iter().map(|m| m.text.clone()).collect();
            c.messages.last_mut().unwrap().text.push_str("（改过）");
                c.persist(store);
        let after = &store.get(7).unwrap().messages;
        let n = after.len();
    assert!(after[..n - 1].iter().zip(&before).all(|(a, b)| std::sync::Arc::ptr_eq(&a.text, b)), "没变的原文与上次存的共用一份");
        assert!(!std::sync::Arc::ptr_eq(&after[n - 1].text, &before[n - 1]) && after[n - 1].text.ends_with("（改过）"));

        // 更早的消息里的清单：最后一条一直在变也照样找得到；最后一条里清掉了就没有
        assert_eq!(c.todo().map(|t| t.len()), Some(1));
    let last = c.messages.iter_mut().rev().find(|m| crate::view::usable(m)).unwrap();
        last.push_hidden_entry(crate::text::message::Hidden {
            role: Role::User,
            text: "流式的一段".into(),
            call: None,
            native: None,
            by: 0,
        });
        assert_eq!(c.todo().map(|t| t.len()), Some(1));
        let last = c.messages.iter_mut().rev().find(|m| crate::view::usable(m)).unwrap();
        last.push_hidden_entry(crate::text::message::Hidden { role: Role::User,
            text: crate::ai::agent::TODO_CLEARED.into(),
            call: None,
            native: None,
            by: 0,
        });
    assert_eq!(c.todo().map(|t| t.len()), None);
});
}

/// 换宽度后上面的消息逐条量出新高度，锚点补偿每帧挪动滚动位置：看得见的段不复位、不重播入场
/// （曾把这一挪当成滚过去了，视口里的段被判到视口外，字消失后从头加载）
#[test]
fn reflow_keeps_visible_text() {
    Headless::with_virtual_time(|| {
        let para = "所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。The borrow checker enforces these rules at compile time.";
        let reply: String = (0..40).map(|k| format!("第 {k} 段：{para}\n\n")).collect();
        let messages = (0..20).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &reply)]).collect();
        let t = Test::new(1.0, (W, H), messages, |_| {});
        let spans = |t: &Test| t.look(|c| {
            let md = c.messages.last().and_then(Message::md_view).expect("最后一条是回复");
            // 最后一个字的时刻：段的上几行滚出顶上复位时第一个字的时刻会变，最后一个变了才是整段重播
            md.caches.iter().map(|c| c.span().map(|s| s.1)).collect::<Vec<_>>()
        });
        let before = spans(&t);
        assert!(before.iter().filter(|s| s.is_some()).count() >= 3, "视口里应有放过入场的段：{before:?}");
        t.h.resize(Size::new(Px(W * 0.85), Px(H)), 1.0);
        t.run(1500);
        let after = spans(&t);
        let replayed: Vec<usize> = before.iter().zip(&after).enumerate()
            .filter(|(_, (a, b))| a.is_some() && b.is_some() && a != b).map(|(k, _)| k).collect();
        assert!(replayed.is_empty(), "这些段复位后重播了入场：{replayed:?}\n前 {before:?}\n后 {after:?}");
    });
}

/// 第 1..=3 条消息此刻在屏幕上的上缘（含位移）
fn tops(t: &Test) -> Vec<f32> {
    t.look(|c| {
        let at = c.msg_at.borrow();
        c.messages[1..].iter().filter_map(|m| at.get(&m.id)).map(|r| f32::from(r.top())).collect()
    })
}

/// 连着几条一样的回复，打开第一条的工具栏：第二条往下让出工具栏的高度，后面的不多空出一截
#[test]
fn toolbar_pushes_the_next_same_reply_down() {
    let line = "还没有配置 API Key：点击右上角的设置按钮";
    for (name, msgs) in [
        ("相同", vec![said(StoredRole::User, "问"), said(StoredRole::Assistant, line), said(StoredRole::Assistant, line), said(StoredRole::Assistant, line)]),
        ("不同", vec![said(StoredRole::User, "问"), said(StoredRole::Assistant, &format!("{line}甲")), said(StoredRole::Assistant, &format!("{line}乙")), said(StoredRole::Assistant, &format!("{line}丙"))]),
    ] {
        let t = Test::new(1.0, (W, H), msgs, |_| {});
        t.with(|c, _, _| c.messages.iter_mut().filter(|m| m.role == Role::Assistant).for_each(|m| m.error = true));
        t.run(800);
        let before = tops(&t);
        t.with(|c, _, _| {
            let id = c.messages[1].id;
            c.actions.toggle(id);
        });
        t.run(1200);
        let after = tops(&t);
        assert_eq!(after.len(), 3, "{name}");
        let d: Vec<f32> = (0..3).map(|k| after[k] - before[k]).collect();
        assert!(d[1] - d[0] > BAR_H - 1.0 && (d[2] - d[1]).abs() < 1.0, "{name}: 第二条让出工具栏的高度、第三条跟着它挪 {d:?}");
    }
}


/// 删掉一条：后面的消息逐帧连续地补上来，弹簧的尾巴上也不隔几帧跳一整像素
#[test]
fn messages_below_a_deleted_one_close_up_continuously() {
    let msgs = vec![said(StoredRole::User, "问一"), said(StoredRole::Assistant, "答一"), said(StoredRole::User, "问二"), said(StoredRole::Assistant, "答二")];
    let t = Test::new(1.0, (W, H), msgs, |_| {});
    let (gone, last) = t.look(|c| (c.messages[1].id, c.messages[3].id));
    let top = |t: &Test| t.look(|c| c.msg_at.borrow().get(&last).map(|r| f32::from(r.top())).unwrap());
    t.with(|c, s, fx| c.delete_message(gone, s, fx));
    let mut ys = vec![top(&t)];
    for _ in 0..90 {
        t.run(8);
        ys.push(top(&t));
    }
    let moved: Vec<usize> = (1..ys.len()).filter(|&k| (ys[k] - ys[k - 1]).abs() > 1e-3).collect();
    let (first, last) = (moved[0], *moved.last().unwrap());
    assert!(ys.windows(2).all(|w| w[1] <= w[0] + 1e-3), "只往上补：{ys:?}");
    // 按整像素排的话弹簧的尾巴上隔几帧才挪一像素，中间几帧原地不动
    let stalls = (first..=last).filter(|k| !moved.contains(k)).count();
    assert!(last - first > 30 && stalls == 0, "补位途中有 {stalls} 帧没动：{ys:?}");
}

/// 停在最底下删掉倒数第二条（下面那条回复的头像行跟着收起）：上面的消息逐帧连续地往下补，最后一条的底边原地不动
#[test]
fn pinned_list_closes_up_continuously_from_above() {
    let msgs = (0..12).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &format!("第 {k} 答，长一点的回复"))]).collect();
    let t = Test::new(1.0, (W, H), msgs, |_| {});
    let (gone, above, last) = t.look(|c| { let n = c.messages.len(); (c.messages[n - 2].id, c.messages[n - 3].id, c.messages[n - 1].id) });
    let top = |t: &Test, id: u64| t.look(|c| c.msg_at.borrow().get(&id).map(|r| f32::from(r.top())).unwrap());
    let bottom = t.look(|c| f32::from(c.msg_at.borrow()[&last].bottom()));
    t.with(|c, s, fx| c.delete_message(gone, s, fx));
    let mut ys = vec![top(&t, above)];
    for _ in 0..90 {
        t.run(8);
        ys.push(top(&t, above));
        let body = t.look(|c| c.msg_at.borrow()[&last].bottom());
        // 框的下沿：头像行舍掉的零头由正文补上（见 HeadPose::rem），消息这一格的下沿与它差不到一像素
        assert!((f32::from(body) - bottom).abs() < 1.0, "最后一条的底边原地不动：{} → {}", bottom, f32::from(body));
    }
    let moved: Vec<usize> = (1..ys.len()).filter(|&k| (ys[k] - ys[k - 1]).abs() > 1e-3).collect();
    let (first, last) = (moved[0], *moved.last().unwrap());
    assert!(ys.windows(2).all(|w| w[1] >= w[0] - 1e-3), "只往下补：{ys:?}");
    let stalls = (first..=last).filter(|k| !moved.contains(k)).count();
    assert!(last - first > 30 && stalls == 0, "补位途中有 {stalls} 帧没动：{ys:?}");
}

/// 离屏 120 Hz，记录每个有出帧的刷新周期在主机上的耗时（不含等待 GPU 完成）。
#[test]
#[ignore]
fn streaming_frame_cost() {
    Headless::with_virtual_time(|| {
        let period = Duration::from_secs_f64(1.0 / 120.0);
        let t = Test::with_refresh(1.0, (W, H), chat(), period, |_| {});
        let id = fresh_id();
        let i = t.with(|c, _, _| {
            c.messages.push(Message::streaming(id, Role::Assistant));
            c.messages.len() - 1
        });
        let mut samples = Vec::new();
        let mut expected = String::new();
        for frame in 0..360 {
            let start = std::time::Instant::now();
            if frame % 12 == 0 {
                let chunk = ["一段**说明**。\n\n", "- 示例\n\n", "```rs\n", "f();\n", "```\n\n"][frame / 12 % 5];
                assert!(t.with(|c, store, fx| c.push_reply(i, id, chunk, store, fx)));
                expected.push_str(chunk);
            }
            if t.h.run_for(period) == 1 && frame >= 60 {
                samples.push(start.elapsed());
            }
        }
        assert_eq!(t.look(|c| c.messages[i].text.clone()), expected);
        samples.sort_unstable();
        let n = samples.len();
        assert!(n > 0);
        let over = samples.iter().filter(|&&d| d > period).count();
        println!("frames={n} p50={:?} p95={:?} over_budget={over}", samples[n / 2], samples[n * 95 / 100]);
    });
}
