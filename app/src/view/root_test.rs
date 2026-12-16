//! 窗口根视图 ChatRoot：整窗的截图基线，与几项非截图的检查。
//!
//! 截图只取落定后的画面。SILKY_GOLD 为目录，SILKY_GOLD_SAVE 设了就存，没设就逐像素比较。
//! 检查：不设 SILKY_GOLD 时跑。

use std::time::Duration;

use silky_flat::platform::headless::Headless;
use silky_flat::*;

use super::settings::studio::Tab;
use super::{ChatRoot, ChatView};
use crate::data::store::{Appearance, ConvMeta, Conversation, Settings, Store, StoredMsg, StoredRole};

const W: f32 = 900.0;
const H: f32 = 640.0;

fn said(role: StoredRole, text: &str) -> StoredMsg {
    StoredMsg { role, text: text.into(),
        speaker: 0,
        heard: None, hidden: Vec::new(), timers: Vec::new(), attachments: Vec::new(), sources: Vec::new(), calls: Vec::new(), took: Default::default(), ghost: false }
}

/// 两个对话：第一个几条消息，第二个一句话。时间写死，历史抽屉里的文字每遍都一样
fn conversations() -> Vec<Conversation> {
    let long = vec![
        said(StoredRole::User, "你好，第一句"),
        said(StoredRole::Assistant, "你好！有什么可以帮你的？\n\n- 第一项\n- 第二项 with `code`"),
        said(StoredRole::User, "讲讲 Rust 的所有权，要折到下一行去：The quick brown fox jumps over the lazy dog."),
        said(StoredRole::Assistant, "所有权规定每个值只有一个拥有者，离开作用域时被释放。\n\n```rust\nlet a = String::from(\"x\");\nlet b = a;\n```"),
    ];
    let short = vec![said(StoredRole::User, "一句话"), said(StoredRole::Assistant, "好的。")];
    let conv = |id: u64, title: &str, updated: u64, messages: Vec<StoredMsg>| Conversation {
        id,
        title: title.into(),
        created: 1_700_000_000_000,
        updated,
        model: String::new(),
        messages,
        meta: ConvMeta::default(),
        mark: Default::default(),
    };
    vec![conv(7, "第一个对话", 1_700_000_300_000, long), conv(8, "短对话", 1_700_000_200_000, short)]
}

/// 经根切换对话（对话抽屉里点一行就是这条路）
fn switch_to(r: &mut ChatRoot, id: u64, fx: &mut Fx<ChatRoot>) {
    r.switch_to(id, fx);
}

/// 聊天页直接换对话，不经过根（回复的任务就是这样改聊天的）
fn load(r: &mut ChatRoot, id: u64, fx: &mut Fx<ChatRoot>) {
    let ChatRoot { chat, store, avatars, .. } = r;
    chat.load_conversation(id, store, avatars, fx);
}

fn mouse(t: &Test, down: bool, x: f32, y: f32) {
    let position = Point::new(Px(x), Px(y));
    let e = if down {
        RawInput::PointerDown(PointerDown { button: Button::Left, at: position, mods: Mods::default(), clicks: 1 })
    } else {
        RawInput::PointerUp(PointerUp { button: Button::Left, at: position, mods: Mods::default(), clicks: 1 })
    };
    t.h.input(e);
}

fn mouse_move_pressed(t: &Test, x: f32, y: f32) {
    t.h.input(RawInput::PointerMove(PointerMove { at: Point::new(Px(x), Px(y)), held: Some(Button::Left), mods: Mods::default() }));
}

pub(super) struct Test {
    h: Headless,
    dims: (f32, f32),
}

impl Test {
    /// 同 msg_test 的 Test::new，只是根视图是整个 ChatRoot。store 用 Store::blank：没有 API 密钥、没有 MCP 服务器，写盘的路径都是 None
    fn new(scale: f32, dims: (f32, f32), tune: impl FnOnce(&mut Settings) + 'static) -> Self {
        Self::with_conversations(scale, dims, tune, conversations())
    }

    fn with_conversations(scale: f32, dims: (f32, f32), tune: impl FnOnce(&mut Settings) + 'static, data: Vec<Conversation>) -> Self {
        let h = Headless::launch(Size::new(Px(dims.0), Px(dims.1)), scale, Duration::from_millis(8), move |rt| {
            rt.open(PaneOptions::default(), move |fx| {
                let mut store = Store::blank(data);
                tune(&mut store.settings);
                let root = ChatRoot::with_store(store, fx);
                let screen = root.screen();
                (root, screen)
            })
            .expect("开离屏窗口");
        });
        let t = Self { h, dims };
        t.root_do(|r, fx| load(r, 7, fx));
        // 键盘要有焦点才送得进窗口（同 input_test 的 focus）：开始时焦点在聊天输入框上
        t.root_do(|r, fx| {
            let f = r.input.focus.clone();
            fx.pane().focus(&f);
        });
        t.settle();
        t
    }

    /// 在窗口里做事（要 Pane 的：抽屉、焦点、工作台）。算改过世界
    fn root_do<R>(&self, f: impl FnOnce(&mut ChatRoot, &mut Fx<ChatRoot>) -> R) -> R {
        self.h.act(f)
    }

    /// 直接改聊天，不经过根（回复的任务就是这样改的）
    fn chat_do<R>(&self, f: impl FnOnce(&mut ChatView, &mut Store, &mut Fx<ChatRoot>) -> R) -> R {
        self.root_do(|r, fx| f(&mut r.chat, &mut r.store, fx))
    }

    /// 只读地看世界
    fn look<R>(&self, f: impl FnOnce(&ChatRoot) -> R) -> R {
        self.h.look(f)
    }

    fn run(&self, ms: u64) {
        self.h.run_for(Duration::from_millis(ms));
    }

    /// 落定：先跑 1.5 秒，再等到安静下来
    fn settle(&self) {
        self.run(1500);
        let _ = self.h.settle(Duration::from_millis(300), Duration::from_secs(4));
    }

    /// 一个键：control 为真就是 Ctrl+键
    fn press(&self, key: &str, control: bool, typed: Option<&str>) {
        let chord = Chord { mods: Mods { ctrl: control, ..Mods::default() }, key: key.to_owned(), text: typed.map(str::to_owned) };
        self.h.input(RawInput::KeyDown(KeyDown { chord }));
    }

    fn shot(&self) -> Option<(u32, Vec<u8>)> {
        self.h.screenshot().ok().map(|(w, _, d)| (w, d))
    }

    /// 左抽屉、右抽屉、视觉小说、工作台、玻璃页面：开着没有
    fn open_now(&self) -> [bool; 5] {
        self.look(|r| [r.drawers.left.is_open(), r.drawers.right.is_open(), r.vn.is_open(), r.studio.visible(), r.glass_page.visible()])
    }

    /// 顶栏按钮（0 对话、1 设置）上一帧画在的中心，逻辑像素
    fn bar_center(&self, i: usize) -> (f32, f32) {
        self.look(|r| {
            let b = r.bar_buttons[i].get().expect("顶栏按钮画过了");
            (f32::from(b.x) + f32::from(b.width) / 2.0, f32::from(b.y) + f32::from(b.height) / 2.0)
        })
    }
}

/// 拍下来的画面，名字带前缀
#[derive(Default)]
struct Cap {
    on: bool,
    prefix: String,
    pics: Vec<(String, u32, Vec<u8>)>,
}

impl Cap {
    fn snap(&mut self, t: &Test, state: &str) {
        if !self.on {
            return;
        }
        let (w, d) = t.shot().expect("根视图离屏画面");
        self.pics.push((format!("{}-{state}", self.prefix), w, d));
    }
}

fn timed(t: &Test, cap: &mut Cap, state: &str, trigger: impl FnOnce(&Test)) {
    trigger(t);
    t.settle();
    cap.snap(t, state);
}

/// 走完一遍所有要拍的状态。每一步都是落定之后的样子
fn walk(t: &Test, cap: &mut Cap) {
    cap.snap(t, "plain");
    timed(t, cap, "right-open", |t| t.press("d", true, None));
    timed(t, cap, "right-close", |t| t.press("escape", false, None));
    timed(t, cap, "left-open", |t| t.press("a", true, None));
    timed(t, cap, "left-close", |t| t.press("a", true, None));

    t.root_do(|r, fx| r.open_studio(Tab::Projects, fx));
    t.settle();
    cap.snap(t, "studio");
    t.press("escape", false, None);
    t.settle();

    t.root_do(|r, fx| r.glass_page.open(fx));
    t.settle();
    cap.snap(t, "glass");
    t.press("escape", false, None);
    t.settle();

    t.press("j", true, None);
    t.settle();
    t.press("d", true, None);
    t.settle();
    cap.snap(t, "vn-right-open");
    t.press("escape", false, None);
    t.settle();
    timed(t, cap, "vn-close", |t| t.press("j", true, None));

    timed(t, cap, "switch", |t| t.root_do(|r, fx| switch_to(r, 8, fx)));

    // 按住顶栏的设置按钮不放：300 毫秒、900 毫秒（过了 HOLD_SEC，拿起来了）之后；挪到窗口中间；在中间松手后 100、300 毫秒
    let (x, y) = t.bar_center(1);
    let (mx, my) = (t.dims.0 / 2.0, t.dims.1 / 2.0);
    t.h.mouse_move(x, y);
    mouse(t, true, x, y);
    t.run(300);
    t.run(600);
    mouse_move_pressed(t, mx, my);
    t.run(100);
    mouse(t, false, mx, my);
    t.run(100);
    t.run(200);
    t.settle();
}

fn one_run(scale: f32, dims: (f32, f32), prefix: &str, tune: fn(&mut Settings)) -> Vec<(String, u32, Vec<u8>)> {
    let t = Test::new(scale, dims, move |s| {
        tune(s);
        // 光标保持亮着，截图不取它的闪烁相位。
        s.page.caret = false;
    });
    let mut cap = Cap { on: true, prefix: prefix.to_owned(), ..Cap::default() };
    walk(&t, &mut cap);
    cap.pics
}

fn plain(_: &mut Settings) {}
fn dark(s: &mut Settings) {
    s.page.appearance = Appearance::Dark;
}
fn no_lines(s: &mut Settings) {
    s.page.lines = false;
}
fn push(s: &mut Settings) {
    s.page.drawer_push = true;
}

#[test]
fn light_chat_surfaces_stand_out_at_wide_and_narrow_widths() {
    for dims in [(W, H), (420.0, 720.0)] {
        Headless::with_virtual_time(|| {
            let t = Test::new(1.0, dims, |s| {
                s.page.appearance = Appearance::Light;
                s.page.caret = false;
            });
            let (composer, reply) = t.look(|r| {
                let composer = r.input.frame().expect("输入框已布局").center();
                let reply = &r.chat.messages[1];
                let (x, y) = reply.box_origin.get();
                let (_, h) = reply.box_natural.get();
                (composer, Point::new(Px(x + 8.0), Px(y + h / 2.0)))
            });
            let (w, rgba) = t.shot().expect("浅色对话截图");
            let pixel = |p: Point<Px>| {
                let i = (p.y.0 as usize * w as usize + p.x.0 as usize) * 4;
                [rgba[i], rgba[i + 1], rgba[i + 2]]
            };
            for (node, point, minimum) in [("输入框", composer, 4), ("回复框", reply, 4)] {
                let fill = pixel(point);
                let page = pixel(Point::new(Px(2.0), point.y));
                assert!(fill.into_iter().zip(page).any(|(a, b)| a.abs_diff(b) >= minimum), "{dims:?}：{node} {fill:?} 与页面 {page:?} 太接近");
            }
        });
    }
}

#[test]
fn root_pictures() {
    use super::gold_test as gold;
    if !gold::enabled() {
        return;
    }
    let matrix: [(&str, (f32, f32), f32, fn(&mut Settings)); 7] = [
        ("default", (W, H), 1.0, plain),
        ("default", (W, H), 1.25, plain),
        ("default", (W, H), 1.5, plain),
        ("narrow", (420.0, 720.0), 1.0, plain),
        ("dark", (W, H), 1.0, dark),
        ("nolines", (W, H), 1.0, no_lines),
        ("push", (W, H), 1.0, push),
    ];
    let mut failures = Vec::new();
    for (variant, dims, scale, tune) in matrix {
        let prefix = format!("root-still-{variant}-{}x{}-s{scale}", dims.0 as u32, dims.1 as u32);
        for (name, w, rgba) in one_run(scale, dims, &prefix, tune) {
            if let Err(error) = gold::check_picture(&name, &(w, rgba)) {
                println!("{error}");
                failures.push(error);
            }
        }
    }
    assert!(failures.is_empty(), "{} 张与基准不一致", failures.len());
}

#[test]
fn root_vn_picture() {
    use super::gold_test as gold;
    if !gold::enabled() {
        return;
    }
    let t = Test::new(1.25, (W, H), |s| s.page.caret = false);
    t.press("j", true, None);
    t.settle();
    assert!(t.open_now()[2]);
    let shot = t.shot().expect("对白区离屏画面");
    assert_eq!(t.h.verify(0).expect("对白区离屏画面").0, 0);
    gold::picture("root-vn-rest-s1.25", &shot);
}

#[test]
fn ready_backgrounds_and_depth_update_the_root_picture() {
    use crate::data::store::BgPage;
    use std::sync::Arc;

    const CHAT: &str = "testdata/unused-root-background-fixture.png";
    const CURTAIN: &str = "testdata/unused-curtain-background-fixture.png";
    let t = Test::new(1.0, (W, H), |s| {
        s.page.caret = false;
        s.page.sky_chat = false;
        s.page.sky_vn = false;
        s.page.bg_alpha = 1.0;
        s.page.relight = true;
        s.page.relight_strength = 1.0;
        s.backgrounds.chat = CHAT.into();
        s.vn.background = CURTAIN.into();
    });
    let image = |color| Arc::new(image::RgbaImage::from_pixel(36, 24, image::Rgba(color)).into());
    t.root_do(|r, fx| {
        r.bg_light.fixture_depth(CHAT, false);
        r.backgrounds[BgPage::Chat as usize].set_decoded(CHAT.into(), image([50, 95, 139, 255]), fx);
    });
    t.settle();
    if silky_flat::renderer::float_targets_supported() {
        let before = t.shot().expect("未打光的背景");
        t.root_do(|r, _| r.bg_light.fixture_depth(CHAT, true));
        t.settle();
        let after = t.shot().expect("打光后的背景");
        assert_ne!(before.1, after.1);
        assert_eq!(t.h.verify(0).expect("同一时刻重绘背景").0, 0);
    }

    t.press("j", true, None);
    t.settle();
    assert!(t.open_now()[2]);
    let before = t.shot().expect("纯色帘幕");
    t.root_do(|r, fx| r.backdrop.set_decoded(CURTAIN.into(), image([184, 25, 67, 255]), fx));
    t.settle();
    let after = t.shot().expect("有背景图的帘幕");
    assert_ne!(before.1, after.1);
    assert_eq!(t.h.verify(0).expect("同一时刻重绘帘幕").0, 0);
}

#[test]
fn vn_lamp_lights_a_sprite_and_clears_its_shadow_on_exit() {
    use crate::data::cast_import::ImportedForm;
    use crate::data::store::{FormKind, VnCharacter, VnFocus, VnForm};
    use std::sync::Arc;

    const BG: &str = "test-vn-lamp-background.png";
    // 立绘的深度图存在立绘旁边（<图>.cast-depth.png）：放进临时目录，不写进当前目录
    let actor = std::env::temp_dir().join(format!("silky-vn-lamp-actor-{}.png", std::process::id()));
    let t = Test::new(1.0, (W, H), |s| {
        s.page.sky_chat = false;
        s.page.sky_vn = false;
        s.page.relight = true;
        s.page.relight_strength = 1.0;
        s.page.relight_shadow = 1.0;
        s.page.relight_azimuth = 0.0;
        s.page.relight_elevation = 23.0;
        s.vn.background = BG.into();
        s.vn.focus = VnFocus::Off;
    });
    if !silky_flat::renderer::float_targets_supported() {
        return;
    }
    t.root_do(|r, fx| {
        let wall = image::RgbaImage::from_pixel(36, 24, image::Rgba([170, 170, 170, 255]));
        r.backdrop.set_decoded(BG.into(), Arc::new(wall.into()), fx);
        r.bg_light.fixture_depth(BG, true);
    });
    t.press("j", true, None);
    t.settle();
    let (_, empty) = t.shot().expect("静态背景");
    t.root_do(|r, fx| {
        let form = VnForm { id: 91, state: "站立".into(), kind: FormKind::Image, path: actor.to_string_lossy().into_owned() };
        let sprite = image::RgbaImage::from_pixel(48, 180, image::Rgba([190, 148, 125, 255]));
        let imp = ImportedForm { kind: form.kind, path: actor.clone(), state: form.state.clone(), image: Some(Arc::new(sprite.into())), model: None };
        r.store.settings.vn.characters.push(VnCharacter { id: 90, name: "测试演员".into(), on_stage: true, forms: vec![form] });
        r.cast.insert_imported(91, &imp, fx);
    });
    t.settle();
    let (width, lit) = t.shot().expect("人物与投影");
    let region_changed = |a: &[u8], b: &[u8], x0: usize, x1: usize| {
        (130..350).any(|y| (x0..x1).any(|x| {
            let i = (y * width as usize + x) * 4;
            a[i..i + 3].iter().zip(&b[i..i + 3]).any(|(a, b)| a.abs_diff(*b) > 2)
        }))
    };
    assert!(region_changed(&empty, &lit, 100, 340), "人物左侧的背景应接收到来自右侧灯光的投影");

    t.root_do(|r, _| r.store.settings.page.relight_azimuth = 180.0);
    t.settle();
    let (_, opposite) = t.shot().expect("灯光换向");
    assert!(region_changed(&lit, &opposite, 365, 535), "人物的受光应跟随背景灯换向");

    t.root_do(|r, _| {
        r.store.settings.page.relight_azimuth = 0.0;
        r.store.settings.vn.characters[0].on_stage = false;
    });
    t.settle();
    let (_, exited) = t.shot().expect("人物退场后的背景");
    assert!(!region_changed(&empty, &exited, 100, 340), "人物退场后应清掉上一帧的投影");
    let mut depth = actor.into_os_string();
    depth.push(".cast-depth.png");
    let _ = std::fs::remove_file(depth);
}

#[test]
fn vn_background_change_keeps_the_stage_bright_while_loading_and_fading() {
    use std::sync::Arc;

    Headless::with_virtual_time(|| {
        let t = Test::new(1.0, (W, H), plain);
        let set_background = |key: &'static str, color| {
            t.root_do(|r, fx| {
                r.store.settings.vn.background = key.into();
                let image = image::RgbaImage::from_pixel(36, 24, image::Rgba(color));
                r.backdrop.set_decoded(key.into(), Arc::new(image.into()), fx);
            });
        };
        let pixel = || {
            let (w, image) = t.shot().expect("帘幕画面");
            let i = ((100 * w + 50) * 4) as usize;
            <[u8; 4]>::try_from(&image[i..i + 4]).unwrap()
        };
        set_background("test-vn-red.png", [200, 180, 30, 255]);
        t.press("j", true, None);
        t.settle();
        let old = pixel();
        assert!(old[1] > 160 && old[0] > old[2]);

        set_background("test-vn-blue.png", [30, 180, 200, 255]);
        t.h.force_frame();
        assert_eq!(pixel(), old, "新背景准备期间保持旧画面");
        for _ in 0..60 {
            t.run(8);
            assert!(pixel()[1] >= old[1] - 2, "交叉淡化中没有露出黑底");
        }
        t.settle();
        let new = pixel();
        assert!(new[1] > 160 && new[2] > new[0]);
    });
}

/// 聊天自己换了对话（不经过根的切换），对话抽屉照样跟上（根每帧开头把聊天此刻的对话告诉它）；
/// 根切过一次对话（split_off_page）以后，抽屉仍跟着新页
#[test]
fn history_follows_chat_without_root() {
    Headless::with_virtual_time(|| {
        let t = Test::with_conversations(1.0, (W, H), plain, conversations());
        t.press("a", true, None);
        t.run(1200);
        let current = |t: &Test| t.look(|r| r.history.current());
        t.root_do(|r, fx| load(r, 8, fx));
        t.run(100);
        assert_eq!(current(&t), Some(8), "聊天自己换的对话");
        t.root_do(|r, fx| switch_to(r, 7, fx));
        t.run(100);
        assert_eq!(current(&t), Some(7), "经根切换");
        t.root_do(|r, fx| load(r, 8, fx));
        t.run(100);
        assert_eq!(current(&t), Some(8), "切换后新页换的对话");
    });
}

#[test]
fn frame_costs() {
    use crate::text::message::{Message, Role};

    if std::env::var_os("SILKY_FRAME_STATS").is_none() {
        return;
    }
    let counts = std::env::var_os("SILKY_FRAME_COUNTS").is_some();
    let sample = |name: &str, long: bool, focused: bool, act: &dyn Fn(&Test)| {
        Headless::with_virtual_time(|| {
            let mut data = conversations();
            if long {
                let messages = data[0].messages.clone();
                data[0].messages = (0..30).flat_map(|_| messages.clone()).collect();
            }
            // SILKY_FRAME_SCALE：按这个缩放比测（默认 1）
            let scale = std::env::var("SILKY_FRAME_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
            let t = Test::with_conversations(scale, (W, H), own_look, data);
            if !focused {
                t.root_do(|_, fx| fx.pane().blur());
                t.settle();
            }
            t.h.take_stats();
            if counts {
                let w = silky_flat::profile::measure_writes(|| act(&t));
                println!("[{name}] 表 {} · 行 {} · 排版 {} · 根准备 {}", w.tables, w.rows, w.solves, w.root_prepares);
                for ((name, id), r) in w.by_table {
                    let total = (r.changed + r.identical + r.unknown).max(1) as f64;
                    let lo = r.identical as f64 / total;
                    let hi = (r.identical + r.unknown) as f64 / total;
                    let mid = (r.identical + r.same_picture) as f64 / total;
                    println!("  {name} #{id} · 变 {} · 同 {} · 未知 {}（画面没变 {}） · 白写 {:.1}–{:.1}%，算上画面没变至少 {:.1}%",
                        r.changed, r.identical, r.unknown, r.same_picture, lo * 100.0, hi * 100.0, mid * 100.0);
                    let phases = silky_flat::profile::PASSES.iter().zip(r.passes).zip(r.times).filter(|((_, n), _)| *n != 0)
                        .map(|((phase, n), time)| format!("{phase} {n}/{:.0}µs", time.as_secs_f64() * 1e6)).collect::<Vec<_>>();
                    println!("    {}", phases.join(" · "));
                }
            } else {
                act(&t);
                println!("[{name}]");
            }
            print!("{}\n", t.h.take_stats());
        });
    };

    sample("idle", false, false, &|t| t.run(500));
    sample("scroll", true, false, &|t| {
        t.h.mouse_move(500.0, 320.0);
        for _ in 0..10 {
            t.h.wheel(500.0, 320.0, 42.0);
            t.run(32);
        }
        t.run(900);
    });
    sample("stream", true, false, &|t| {
        let id = 10001;
        let index = t.chat_do(|c, _, _| {
            c.messages.push(Message::streaming(id, Role::Assistant));
            c.messages.len() - 1
        });
        for k in 0..12 {
            let text = format!("第 {k} 段，流式输出。");
            t.chat_do(|c, store, fx| assert!(c.push_reply(index, id, &text, store, fx)));
            t.run(48);
        }
        t.chat_do(|c, store, fx| c.end_reply(index, id, None, store, fx));
        t.run(900);
    });
    sample("drawer", false, true, &|t| {
        t.press("d", true, None);
        t.run(1200);
        t.press("escape", false, None);
        t.run(1200);
    });
    // 换深浅外观：无头窗口做不了扩散，走整体渐变（每帧整套配色都在变）
    sample("theme", true, false, &|t| {
        t.root_do(|r, fx| {
            r.store.settings.page.appearance = Appearance::Dark;
            fx.pane().request_frame();
        });
        t.run(900);
    });
    // 同上，设置抽屉开着（平时就是在设置里换的）
    sample("theme_settings", true, true, &|t| {
        t.press("d", true, None);
        t.run(1500);
        t.h.take_stats();
        t.root_do(|r, fx| {
            r.store.settings.page.appearance = Appearance::Dark;
            fx.pane().request_frame();
        });
        t.run(1200);
    });
    sample("typing", false, true, &|t| {
        for _ in 0..20 {
            t.press("a", false, Some("a"));
            t.run(48);
        }
        t.run(300);
    });
    // 长对话里打字打到输入框换行：输入框长高的那一段消息区每帧都在变矮
    sample("wrap", true, true, &|t| {
        for _ in 0..60 {
            t.press("字", false, Some("字"));
            t.run(48);
        }
        t.run(300);
    });
    // 长对话里往下拽出最后一条回复的工具栏、松手停住，再收起
    sample("toolbar", true, false, &|t| {
        let id = t.chat_do(|c, _, _| c.messages.iter().rev().find(|m| m.role == Role::Assistant).map(|m| m.id).unwrap());
        t.chat_do(|c, _, _| c.actions.press(id, 300.0));
        for k in 1..=20 {
            t.chat_do(|c, _, _| c.actions.drag_to(300.0 + 4.0 * k as f32));
            t.run(16);
        }
        t.chat_do(|c, _, _| c.actions.release());
        t.run(900);
        t.chat_do(|c, _, _| c.close_actions());
        t.run(900);
    });
    // 长对话里删掉倒数第二条：滑出去、后面的补上来
    sample("delete", true, false, &|t| {
        let id = t.chat_do(|c, _, _| c.messages[c.messages.len() - 2].id);
        t.chat_do(|c, store, fx| c.delete_message(id, store, fx));
        t.run(1500);
    });
}

/// 缩放的代价：长回复的长对话里改宽度、改缩放比、两样一起改（缩放一档）、逐帧改（缩放动画）。
/// 每项先报改完头两帧（16ms），再报之后到落定。SILKY_FRAME_STATS 设了才跑；SILKY_FRAME_SCALE 为起始缩放比，
/// SILKY_ZOOM_ONLY 只跑这一项，SILKY_ZOOM_COUNTS 设了按表列出头两帧各阶段的耗时（字形栅格算在「摆放」里）
#[test]
fn zoom_costs() {
    if std::env::var_os("SILKY_FRAME_STATS").is_none() {
        return;
    }
    let s0: f32 = std::env::var("SILKY_FRAME_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    // SILKY_ZOOM_TEXT：mixed（默认，中英混排）、han（只有汉字）、latin（只有英文）
    let mode = std::env::var("SILKY_ZOOM_TEXT").unwrap_or_default();
    let (han_part, latin_part) = ("所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。", "The borrow checker enforces these rules at compile time, so no garbage collector is needed. ");
    let para = match mode.as_str() {
        "han" => han_part.to_owned(),
        "latin" => latin_part.to_owned(),
        _ => format!("{han_part}{latin_part}"),
    };
    let para = para.as_str();
    let reply = {
        let mut s = String::new();
        // 正文的汉字各段不同（常用区里跳着取），一屏的字形数接近真实的回复，不是几十个字反复出现
        let words = ["quiet", "Rust", "borrow", "lifetime", "Vector", "zebra", "jumping", "fox", "query", "Kernel", "matrix", "yield",
            "glyph", "WAVE", "oxygen", "brisk", "Thermal", "visible", "dozen", "plaque", "Ajax", "nymph", "vex", "fjord"];
        let han = |k: u32| match mode.as_str() {
            "latin" => (0..16).map(|i| words[((k * 7 + i * 5) % words.len() as u32) as usize]).collect::<Vec<_>>().join(" ") + ". ",
            _ => (0..80).filter_map(|i| char::from_u32(0x4E00 + (k * 997 + i * 131) % 0x3000)).collect::<String>(),
        };
        for k in 0..40 {
            s.push_str(&format!("第 {k} 段：{}{}\n\n", han(k), para));
        }
        for k in 0..10 {
            s.push_str(&format!("- 第 {k} 项：{para}\n"));
        }
        s.push_str("\n```rust\nlet a = String::from(\"x\");\nlet b = a;\n```\n");
        s
    };
    let data = || {
        let mut data = conversations();
        data[0].messages = (0..20).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问：{para}")), said(StoredRole::Assistant, &reply)]).collect();
        data
    };
    let sample = |name: &str, act: &dyn Fn(&Test)| {
        if std::env::var("SILKY_ZOOM_ONLY").is_ok_and(|o| o != name) {
            return;
        }
        Headless::with_virtual_time(|| {
            let t = Test::with_conversations(s0, (W, H), |_| {}, data());
            t.root_do(|_, fx| fx.pane().blur());
            t.settle();
            t.h.take_stats();
            if std::env::var_os("SILKY_ZOOM_COUNTS").is_some() {
                let w = silky_flat::profile::measure_writes(|| {
                    act(&t);
                    t.run(16);
                });
                println!("[{name}] 表 {} · 行 {} · 排版 {} · 根准备 {}", w.tables, w.rows, w.solves, w.root_prepares);
                for ((table, id), r) in w.by_table {
                    let phases = silky_flat::profile::PASSES.iter().zip(r.passes).zip(r.times).filter(|((_, n), _)| *n != 0)
                        .map(|((phase, n), time)| format!("{phase} {n}/{:.0}µs", time.as_secs_f64() * 1e6)).collect::<Vec<_>>();
                    println!("  {table} #{id} · 变 {} · {}", r.changed, phases.join(" · "));
                }
            } else {
                act(&t);
                t.run(16);
            }
            println!("[{name}] 头两帧\n{}", t.h.take_stats());
            // 之后一直走到连着 200ms 没有出帧（最多 5 秒）：动画放了多久
            let (mut at, mut last) = (0u64, 0u64);
            while at < 5000 && at - last < 200 {
                at += 50;
                if t.h.run_for(Duration::from_millis(50)) != 0 {
                    last = at;
                }
            }
            println!("[{name}] 之后，{last}ms 落定\n{}", t.h.take_stats());
        });
    };
    let zoom = |t: &Test, z: f32| t.h.resize(Size::new(Px(W / z), Px(H / z)), s0 * z);
    sample("idle", &|_| {});
    sample("resize_w", &|t| t.h.resize(Size::new(Px(W * 0.9), Px(H)), s0));
    sample("resize_narrow", &|t| t.h.resize(Size::new(Px(W * 0.6), Px(H)), s0));
    // 拖窗口边：每帧窄 12 像素，共 30 帧
    sample("resize_drag", &|t| {
        for k in 1..=30 {
            t.h.resize(Size::new(Px(W - 12.0 * k as f32), Px(H)), s0);
            t.run(8);
        }
    });
    sample("rescale", &|t| t.h.resize(Size::new(Px(W), Px(H)), s0 * 1.1));
    sample("zoom_step", &|t| zoom(t, 1.1));
    sample("zoom_anim", &|t| {
        for k in 1..=24 {
            zoom(t, 1.0 + 0.25 * k as f32 / 24.0);
            t.run(8);
        }
        println!("[zoom_anim] 24 帧动画\n{}", t.h.take_stats());
    });
    // 真的页面缩放（view/zoom.rs）：Ctrl + = 一下（放大 10%，弹簧约 0.2 秒），Ctrl + 滚轮连滚三格；平衡、激进、精确各一遍
    use crate::data::store::ZoomMode;
    for (mode, tag) in [(ZoomMode::Balanced, "bal"), (ZoomMode::Aggressive, "agg"), (ZoomMode::Exact, "exact")] {
        let set = move |t: &Test| t.root_do(|r, _| r.store.settings.page.zoom_mode = mode);
        // 测量时窗口失了焦（见上面的 blur），按键不进来：直接按一下
        sample(&format!("page_key_{tag}"), &move |t| {
            set(t);
            t.root_do(|r, fx| {
                r.zoom.key(1);
                fx.pane().request_frame();
            });
        });
        sample(&format!("page_wheel_{tag}"), &move |t| {
            set(t);
            for _ in 0..3 {
                t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(H * 0.5)), delta: WheelDelta::Lines(Point::new(0.0, 1.0)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
                t.run(40);
            }
        });
    }
}

/// SILKY_FRAME_LOOK 指向一份 settings.json 时，frame_costs 用它的外观（页面自定义、玻璃、背景图），别的照旧
fn own_look(s: &mut Settings) {
    let Some(path) = std::env::var_os("SILKY_FRAME_LOOK") else { return };
    let own: Settings = serde_json::from_slice(&std::fs::read(path).expect("读外观")).expect("解外观");
    (s.page, s.glass, s.backgrounds, s.reply_box, s.user_box) = (own.page, own.glass, own.backgrounds, own.reply_box, own.user_box);
    (s.bot_style, s.user_style, s.bot_style_dark, s.user_style_dark, s.vn) = (own.bot_style, own.user_style, own.bot_style_dark, own.user_style_dark, own.vn);
}

/// 检查：不设 SILKY_GOLD 时跑
fn checks_on() -> bool {
    std::env::var("SILKY_GOLD").is_err()
}

/// (1) 走完所有状态、落定之后，连续一秒没有帧要画
#[test]
fn idle_after_everything_settles() {
    if !checks_on() {
        return;
    }
    let t = Test::new(1.0, (W, H), |_| {});
    walk(&t, &mut Cap::default());
    assert!(t.h.settle(Duration::from_millis(400), Duration::from_secs(5)), "先落定");
    for _ in 0..100 {
        t.h.pump();
        assert!(!t.h.frame_pending(), "落定后又要了一帧");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 页面缩放（view/zoom.rs）：Ctrl + = 放大一档、Ctrl + 0 还原，窗口的设备像素比跟着变，落定后字回到精确取法、倍数存进设置
#[test]
fn page_zoom_keys() {
    if !checks_on() {
        return;
    }
    let t = Test::new(1.0, (W, H), |_| {});
    t.settle();
    t.press("=", true, None);
    t.settle();
    let (zoom, scale, glyphs, saved) = t.root_do(|r, fx| (fx.pane().zoom(), fx.pane().scale_factor(), fx.pane().glyph_zoom(), r.store.settings.page.zoom));
    assert!((zoom - 1.1).abs() < 1e-3, "Ctrl + = 放大到 1.1：{zoom}");
    assert!((scale - 1.1).abs() < 1e-3, "设备像素比跟着变：{scale}");
    assert_eq!(glyphs, GlyphZoom::Exact, "落定后字按精确字号取");
    assert!((saved - 1.1).abs() < 1e-3, "倍数存进设置：{saved}");
    t.press("0", true, None);
    t.settle();
    let zoom = t.root_do(|_, fx| fx.pane().zoom());
    assert!((zoom - 1.0).abs() < 1e-4, "Ctrl + 0 还原：{zoom}");
}

/// 页面缩放的精确档：缩放途中字每帧按此刻的字号取（GlyphZoom::Fine），落定后回到 Exact
#[test]
fn page_zoom_exact_mode() {
    if !checks_on() {
        return;
    }
    use crate::data::store::ZoomMode;
    let t = Test::new(1.0, (W, H), |_| {});
    t.settle();
    t.root_do(|r, _| r.store.settings.page.zoom_mode = ZoomMode::Exact);
    t.press("=", true, None);
    t.run(3);
    let glyphs = t.root_do(|_, fx| fx.pane().glyph_zoom());
    assert!(matches!(glyphs, GlyphZoom::Fine { target } if (target - 1.1).abs() < 1e-3), "缩放途中按此刻的字号取、以终点为准：{glyphs:?}");
    t.settle();
    let (zoom, glyphs) = t.root_do(|_, fx| (fx.pane().zoom(), fx.pane().glyph_zoom()));
    assert!((zoom - 1.1).abs() < 1e-3, "{zoom}");
    assert_eq!(glyphs, GlyphZoom::Exact, "落定后字按精确字号取");
}

/// 精确档接连掉帧：这一次缩放剩下的部分退回激进的梯子，停下之后下一次缩放又是精确
#[test]
fn page_zoom_exact_falls_back_when_frames_slip() {
    use crate::data::store::ZoomMode;
    use crate::view::zoom::PageZoom;
    let budget = Some(Duration::from_micros(8333));
    let mut z = PageZoom::new(1.0);
    let mut now = std::time::Instant::now();
    let mut step = |z: &mut PageZoom, ms: u64| {
        now += Duration::from_millis(ms);
        z.tick(now, 1.0, ZoomMode::Exact, budget)
    };
    step(&mut z, 8);
    z.key(1);
    assert!(matches!(step(&mut z, 8).glyphs, GlyphZoom::Fine { .. }), "按时出帧：精确");
    assert!(matches!(step(&mut z, 20).glyphs, GlyphZoom::Fine { .. }), "只慢了一帧：还是精确");
    assert!(matches!(step(&mut z, 8).glyphs, GlyphZoom::Fine { .. }));
    step(&mut z, 20);
    let f = step(&mut z, 20);
    assert!(matches!(f.glyphs, GlyphZoom::Ladder { steps: 24, .. }), "接连两帧来不及：退回激进 {:?}", f.glyphs);
    assert!(matches!(step(&mut z, 8).glyphs, GlyphZoom::Ladder { steps: 24, .. }), "这一次缩放剩下的部分都按激进");
    let mut f = step(&mut z, 8);
    for _ in 0..200 {
        if !f.moving {
            break;
        }
        f = step(&mut z, 8);
    }
    assert!(!f.moving && f.glyphs == GlyphZoom::Exact, "停下：{:?}", f.glyphs);
    z.key(1);
    assert!(matches!(step(&mut z, 8).glyphs, GlyphZoom::Fine { .. }), "下一次缩放又是精确");
}

/// 停了很久之后开始缩放：第一帧只走一帧的工夫（不按上一次走到现在的那么久算，弹簧不会一下子走掉一大截）
#[test]
fn page_zoom_first_frame_after_idle_is_one_frame() {
    use crate::data::store::ZoomMode;
    use crate::view::zoom::PageZoom;
    let budget = Some(Duration::from_micros(8333));
    let mut z = PageZoom::new(1.0);
    let t0 = std::time::Instant::now();
    z.tick(t0, 1.0, ZoomMode::Aggressive, budget);
    z.key(1);
    let first = z.tick(t0 + Duration::from_secs(5), 1.0, ZoomMode::Aggressive, budget).zoom;
    let mut fresh = PageZoom::new(1.0);
    fresh.key(1);
    let one = fresh.tick(t0, 1.0, ZoomMode::Aggressive, budget).zoom;
    assert!(first > 1.0 && (first - one).abs() < 1e-6, "第一帧按一帧走：{first}，一帧是 {one}");
    assert!(first < 1.02, "一帧不该走掉一成里的一大半：{first}");
}

/// 页面缩放途中逐帧重新排版、上面的消息逐条量出新高度：看得见的段不复位、不重播入场
/// （最后一个字的时刻不变；段的上几行滚出顶上时第一个字的时刻会变，不看它）
#[test]
fn page_zoom_keeps_visible_text() {
    if !checks_on() {
        return;
    }
    Headless::with_virtual_time(|| {
        let para = "所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。The borrow checker enforces these rules at compile time.";
        let reply: String = (0..40).map(|k| format!("第 {k} 段：{para}\n\n")).collect();
        let mut data = conversations();
        data[0].messages = (0..20).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &reply)]).collect();
        let t = Test::with_conversations(1.0, (W, H), |_| {}, data);
        t.settle();
        let ends = |t: &Test| t.look(|r| {
            let md = r.chat.messages.last().and_then(crate::text::message::Message::md_view).expect("最后一条是回复");
            md.caches.iter().map(|c| c.span().map(|s| s.1)).collect::<Vec<_>>()
        });
        let before = ends(&t);
        assert!(before.iter().filter(|s| s.is_some()).count() >= 3, "视口里应有放过入场的段：{before:?}");
        for _ in 0..3 {
            t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(H * 0.5)), delta: WheelDelta::Lines(Point::new(0.0, 1.0)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
            t.run(40);
        }
        t.settle();
        let zoom = t.root_do(|_, fx| fx.pane().zoom());
        assert!((zoom - 1.1f32.powi(3)).abs() < 1e-3, "三格放大到 1.331：{zoom}");
        let after = ends(&t);
        let replayed: Vec<usize> = before.iter().zip(&after).enumerate()
            .filter(|(_, (a, b))| a.is_some() && b.is_some() && a != b).map(|(k, _)| k).collect();
        assert!(replayed.is_empty(), "这些段复位后重播了入场：{replayed:?}\n前 {before:?}\n后 {after:?}");
    });
}

/// (2) Ctrl+A 开左抽屉，Ctrl+D 开右抽屉，Esc 收起
#[test]
fn keys_open_and_close_drawers() {
    if !checks_on() {
        return;
    }
    let t = Test::new(1.0, (W, H), |_| {});
    t.press("a", true, None);
    t.settle();
    assert_eq!(t.open_now(), [true, false, false, false, false], "Ctrl+A：左抽屉开");
    t.press("escape", false, None);
    t.settle();
    assert_eq!(t.open_now(), [false; 5], "Esc：收起");
    t.press("d", true, None);
    t.settle();
    assert_eq!(t.open_now(), [false, true, false, false, false], "Ctrl+D：右抽屉开");
    t.press("escape", false, None);
    t.settle();
    assert_eq!(t.open_now(), [false; 5], "Esc：收起");
}

/// (3) 点抽屉外面变暗的地方收起：左抽屉开着点右边，右抽屉开着点左边
#[test]
fn click_on_dim_area_closes_drawer() {
    if !checks_on() {
        return;
    }
    let t = Test::new(1.0, (W, H), |_| {});
    t.press("a", true, None);
    t.settle();
    t.h.click(W - 20.0, H / 2.0);
    t.settle();
    assert_eq!(t.open_now()[0], false, "左抽屉开着，点右边变暗处：收起");

    t.press("d", true, None);
    t.settle();
    t.h.click(20.0, H / 2.0);
    t.settle();
    assert_eq!(t.open_now()[1], false, "右抽屉开着，点左边变暗处：收起");
}

/// (4) 没有抽屉时打字进聊天输入框，抽屉开着时不进。截图比较：没有抽屉时打的字改了画面；抽屉开着时打的字画面一个像素都不动。
/// 输入框的文字读不到（InputView::text 只在 chat 模块里可见），只能从画面看；光标闪烁只动一小块，一长串字的差远超过它
#[test]
fn typing_goes_to_input_only_without_drawers() {
    if !checks_on() {
        return;
    }
    let t = Test::new(1.0, (W, H), |_| {});
    let Some(before) = t.shot() else {
        println!("没有显卡，跳过画面部分");
        return;
    };
    for c in "xxxxxxxxxxxxxxxxxxxxxxxx".chars() {
        t.press(&c.to_string(), false, Some(&c.to_string()));
    }
    t.settle();
    let after = t.shot().expect("还能画");
    let (n, _, _) = super::gold_test::difference(before.0, &before.1, &after.1, 2);
    assert!(n > 100, "没有抽屉：打的字没进输入框（只有 {n} 个像素不同）");

    t.press("d", true, None);
    t.settle();
    let open = t.shot().expect("还能画");
    for c in "yyyyyyyyyyyyyyyyyyyyyyyy".chars() {
        t.press(&c.to_string(), false, Some(&c.to_string()));
    }
    t.settle();
    let typed = t.shot().expect("还能画");
    let (n, _, _) = super::gold_test::difference(open.0, &open.1, &typed.1, 2);
    assert_eq!(n, 0, "抽屉开着：打的字不该进输入框，画面却动了 {n} 个像素");
}

/// (5) 点顶栏的按钮开抽屉：对话开左边，设置开右边
#[test]
fn top_bar_buttons_open_drawers() {
    if !checks_on() {
        return;
    }
    let t = Test::new(1.0, (W, H), |_| {});
    let (x, y) = t.bar_center(0);
    t.h.click(x, y);
    t.settle();
    assert_eq!(t.open_now(), [true, false, false, false, false], "点对话按钮：左抽屉开");
    t.press("escape", false, None);
    t.settle();
    t.look(|r| assert!(r.shell.as_ref().is_some_and(|s| s.overlay.is_none()), "收起后要移除遮罩的命中区域"));
    let (x, y) = t.bar_center(1);
    t.h.click(x, y);
    t.settle();
    assert_eq!(t.open_now(), [false, true, false, false, false], "点设置按钮：右抽屉开");
}

/// (6) Ctrl+J 开视觉小说页面，Esc 退出
#[test]
fn ctrl_j_opens_and_escape_closes_vn() {
    if !checks_on() {
        return;
    }
    let t = Test::new(1.0, (W, H), |_| {});
    t.press("j", true, None);
    t.settle();
    assert_eq!(t.open_now()[2], true, "Ctrl+J：视觉小说开");
    t.press("escape", false, None);
    t.settle();
    assert_eq!(t.open_now()[2], false, "Esc：视觉小说收起");
}

/// 限制帧率开着时打开解锁帧率：帧率卡片里的输入框拿掉、提示换掉，平表的增量上传要跟得上（曾在 flat.rs 的“有改动没记下来”上崩掉）
#[test]
fn unlocking_fps_with_cap_on_keeps_flat_tables_in_sync() {
    let t = Test::new(1.0, (W, H), |s| (s.page.fps_cap_on, s.page.fps_unlock) = (true, false));
    let (x, y) = t.bar_center(1);
    t.h.click(x, y);
    t.settle();
    t.root_do(|r, fx| r.settings.open_page(fx));
    t.settle();
    // 帧率是第一页最后一张卡片
    t.root_do(|r, _| {
        let s = &mut r.settings.page_ui.scroll;
        let (content, viewport) = (s.view().content(), s.area().height.0);
        s.jump(content, content, viewport);
    });
    t.settle();
    for unlock in [true, false, true] {
        t.root_do(|r, _| r.store.update_settings(|st| st.page.fps_unlock = unlock));
        t.settle();
    }
}

#[test]
fn panel_event_trace() {
    Headless::with_virtual_time(|| {
        let t = Test::new(1.0, (W, H), |s| s.page.caret = false);
        let mut trace = String::new();
        // 记下此刻的状态，以及事件发出后有没有要帧（任何一段拿着世界跑的活都算改过世界，下一帧总要重写）
        let mut snap = |name: &str| {
            let pending = t.h.frame_pending();
            let state = t.root_do(|r, fx| {
                (r.chat.conv_id, r.glass_page.visible(), r.studio.visible(), r.picker.is_open(), r.focus.is_focused(fx.pane()))
            });
            trace.push_str(&format!("{name}: chat={:?} glass={} studio={} picker={} focus={} frame={}\n", state.0, state.1, state.2, state.3, state.4, pending));
        };
        t.root_do(|r, fx| r.open_glass(fx));
        snap("settings open glass");
        t.settle();
        t.root_do(|r, fx| r.close_glass(fx));
        snap("glass close");
        t.settle();
        t.root_do(|r, fx| r.open_studio(Tab::Projects, fx));
        snap("settings open studio");
        t.settle();
        t.root_do(|r, fx| r.close_studio(fx));
        snap("studio close");
        t.settle();
        t.root_do(|r, fx| r.switch_to(8, fx));
        snap("history open");
        // 旧页还在滑出去、没落定：从它身上发事件（旧页不画顶栏，发出去的事件根收不到）
        t.root_do(|r, fx| {
            let (ghost, _) = r.slide.ghosts_mut().next().expect("切换对话后旧页在屏上");
            ghost.to_root(fx, |w, fx| w.switch_to(7, fx));
        });
        snap("ghost open ignored");
        t.settle();
        t.root_do(|r, fx| r.chat.to_root(fx, |w, fx| w.switch_to(7, fx)));
        snap("current open");
        t.settle();
        t.root_do(|r, fx| r.chat.to_root(fx, |w, fx| w.pick_text("选中", fx)));
        snap("chat select");
        t.settle();
        t.root_do(|r, fx| r.picker.close(fx));
        snap("picker close");
        t.settle();
        assert_eq!(trace, include_str!("../../../testdata/event-traces/panels.txt"));
    });
    bar_drag_event_trace();
}

fn bar_drag_event_trace() {
    Headless::with_virtual_time(|| {
        let t = Test::new(1.0, (W, H), |s| { s.page.caret = false; s.glass.fluid = true; });
        let (x, y) = t.bar_center(1);
        let (ix, iy) = t.look(|r| {
            let b = r.input.frame().expect("输入框已摆放");
            (f32::from(b.center().x), f32::from(b.center().y))
        });
        super::root::root_hook_trace(true);
        t.h.mouse_move(x, y);
        mouse(&t, true, x, y);
        assert!(t.look(|r| r.bar_drag.borrow().tracking()));
        t.run(900);
        mouse_move_pressed(&t, ix, iy);
        assert!(t.look(|r| r.bar_drag.borrow().tracking()));
        mouse(&t, false, ix, iy);
        let state = t.root_do(|r, fx| {
            (r.bar_drag.borrow().tracking(), r.attach_wait.is_some(), r.focus.is_focused(fx.pane()), r.drawers.any_open())
        });
        assert_eq!(state, (false, true, true, false));
        let trace = super::root::root_hook_trace(false).join("\n") + "\n";
        assert_eq!(trace, include_str!("../../../testdata/event-traces/root-hooks.txt"));

        super::root::root_hook_trace(true);
        t.h.wheel(ix, iy, 20.0);
        t.h.input(RawInput::PointerLeave(PointerLeave { at: Point::new(Px(ix), Px(iy)) }));
        assert_eq!(super::root::root_hook_trace(false), ["fluid wheel", "fluid exit"]);
    });
}

/// (8) 回复还在写时把设置按钮拖到它上面松手：中断这一轮回复（流、命令都停），字上泛开一道波，走完后画面复原
#[test]
fn dropping_settings_on_a_live_reply_interrupts_it() {
    if !checks_on() {
        return;
    }
    use crate::text::message::{Message, Role};
    Headless::with_virtual_time(|| {
        let t = Test::new(1.0, (W, H), |s| s.page.caret = false);
        let id = 10001;
        t.chat_do(|c, store, fx| {
            c.messages.push(Message::streaming(id, Role::Assistant));
            let index = c.messages.len() - 1;
            let text = "中断之前写到这里。".repeat(4);
            assert!(c.push_reply(index, id, &text, store, fx));
            // 流还开着：一个永远不完的任务
            c.stream_task = Some(fx.spawn(std::future::pending::<()>()));
        });
        t.run(1500);
        let reply = t.look(|r| r.chat.stop_frame()).expect("回复在写，能丢上去中断");
        let (rx, ry) = (f32::from(reply.center().x), f32::from(reply.center().y));
        let (x, y) = t.bar_center(1);
        t.h.mouse_move(x, y);
        mouse(&t, true, x, y);
        t.run(900);
        mouse_move_pressed(&t, rx, ry);
        t.run(200);
        mouse(&t, false, rx, ry);
        t.look(|r| {
            let c = &r.chat;
            assert!(!c.can_stop(), "这一轮停了");
            assert!(c.stream_task.is_none());
            assert!(c.messages.iter().find(|m| m.id == id).is_some_and(|m| m.done), "回复收下了");
            assert!(c.stop_wave.is_some());
            assert!(!r.drawers.any_open(), "不打开设置");
        });
        // 波走到一半（那一块已经化完）：字糊开、变色，和走完之后的画面不一样
        t.run(450);
        assert!(t.look(|r| r.chat.wave_on(id).is_some()));
        let mid = t.shot();
        t.settle();
        assert!(t.look(|r| r.chat.wave_on(id).is_none() && r.chat.stop_wave.is_none()), "波走完就丢掉");
        let end = t.shot();
        // 只比回复那一块：顶栏上新的设置按钮还在滑进来
        let rows = |w: u32, d: &[u8]| -> Vec<u8> {
            let (top, bottom) = (f32::from(reply.top()).max(0.0) as usize, (f32::from(reply.bottom()) as usize).min(H as usize));
            d[top * w as usize * 4..bottom * w as usize * 4].to_vec()
        };
        if let (Some((w, a)), Some((_, b))) = (mid, end) {
            assert!(rows(w, &a) != rows(w, &b), "波走过的地方画面要变");
            let again = t.shot().unwrap().1;
            assert_eq!(rows(w, &b), rows(w, &again), "走完之后画面静止");
        }
    });
}

#[test]
fn zz_repro_root_vn_wrap() {
    let dir = "/tmp/claude-1000/-home-user-silky/c8b73635-e32c-4a6b-87b0-6722081bea43/scratchpad/nl";
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let t = Test::new(2.0, (770.0, 580.0), |_| {});
    t.press("j", true, None);
    t.settle();
    let save = |t: &Test, name: &str| {
        let (w, d) = t.shot().unwrap();
        let h = d.len() as u32 / 4 / w;
        image::save_buffer(format!("{dir}/{name}.png"), &d, w, h, image::ExtendedColorType::Rgba8).unwrap();
    };
    let shift_enter = |t: &Test| {
        let chord = Chord { mods: Mods { shift: true, ..Mods::default() }, key: "enter".into(), text: None };
        t.h.input(RawInput::KeyDown(KeyDown { chord }));
    };
    for _ in 0..9 { for c in ["第", "一"] { t.press(c, false, Some(c)); t.run(30); } shift_enter(&t); t.run(30); }
    t.run(800);
    save(&t, "0-long");
    t.press("enter", false, None);
    t.run(1500);
    save(&t, "a-sent");
    t.settle();
    save(&t, "a-sent-settled");
    for c in ["你", "好"] { t.press(c, false, Some(c)); t.run(100); }
    t.run(1000);
    save(&t, "b-typed");
    shift_enter(&t);
    for ms in [16u64, 100, 400, 1000] { t.run(ms); save(&t, &format!("c{ms:04}")); }
    t.press("呀", false, Some("呀"));
    for ms in [16u64, 400, 1000] { t.run(ms); save(&t, &format!("d{ms:04}")); }
    shift_enter(&t);
    shift_enter(&t);
    for ms in [16u64, 400, 1000] { t.run(ms); save(&t, &format!("e{ms:04}")); }
}

/// 页面缩放途中（停在历史中间），光标底下那一点每帧都画在光标处：量出的高度换了代也照样并进来，
/// 不是一帧帧连乘出来的估计、落定时一下子换成真高度猛跳。头像每帧都在（不按缩放比分格，见 avatars.rs），格子不越攒越多
#[test]
fn page_zoom_holds_focal_and_avatars() {
    if !checks_on() {
        return;
    }
    Headless::with_virtual_time(|| {
        let para = "所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。The borrow checker enforces these rules at compile time.";
        let reply: String = (0..6).map(|k| format!("第 {k} 段：{para}\n\n")).collect();
        let mut data = conversations();
        data[0].messages = (0..20).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &reply)]).collect();
        let t = Test::with_conversations(1.0, (W, H), |_| {}, data);
        t.settle();
        // 贴底时列表跟着底边走、不对准光标：停到历史中间
        t.root_do(|r, fx| {
            let c = &mut r.chat;
            let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
            c.scroll.borrow_mut().jump(total * 0.5, total, vh);
            fx.pane().request_frame();
        });
        t.settle();
        let fy = H * 0.5;
        let probe = |t: &Test| t.look(|r| {
            let c = &r.chat;
            let n = c.hidx.h.len();
            (c.scroll.borrow().offset_px(), c.shared.area.get()[1], c.hidx.h.clone(), (0..n).map(|i| c.hidx.top_at(i)).collect::<Vec<_>>(), r.avatars.slots_for_test())
        });
        // 画出来的：那条消息这一帧排在窗口里的哪（逻辑像素，见 ChatView::msg_at）
        let drawn = |t: &Test, j: usize| t.look(|r| r.chat.msg_at.borrow().get(&r.chat.messages[j].id).map(|b| f32::from(b.top())));
        let (off, top, h, tops, slots) = probe(&t);
        assert!(slots.0 > 0 && slots.0 == slots.1, "头像行开着、都画好了：{slots:?}");
        let y = off + fy - top;
        let j = (0..h.len()).rev().find(|&i| tops[i] <= y).expect("光标底下有消息");
        let f = (y - tops[j]) / h[j];
        // 画出来的上缘与列表里记的上缘差多少（消息的上边距之类）：缩放途中不该变。变了就是这一帧按估计的高度排、画，下一帧才挪回去，一跳一跳
        let lead = drawn(&t, j).expect("光标底下那条画着") - (top + tops[j] - off);
        for dir in [-1.0f32, 1.0] {
            for _ in 0..3 {
                t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(fy)), delta: WheelDelta::Lines(Point::new(0.0, dir)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
            }
            for frame in 0..40 {
                t.run(16);
                let z = t.root_do(|_, fx| fx.pane().zoom());
                let (off, top, h, tops, now) = probe(&t);
                let sy = (top + tops[j] + f * h[j] - off) * z;
                assert!((sy - fy).abs() < 1.0, "第 {frame} 帧（倍数 {z}）光标底下那一点跑到了 {sy}（光标在 {fy}）");
                let shown = drawn(&t, j).expect("光标底下那条画着") - (top + tops[j] - off);
                // 各条消息的高度取整到设备像素，零头攒起来差一两像素；按估计排的那种差十几像素
                assert!(((shown - lead) * z).abs() < 2.5, "第 {frame} 帧（倍数 {z}）画出来的与列表里记的差了 {} 设备像素", (shown - lead) * z);
                assert!(now.1 == slots.1 && now.0 <= slots.0, "第 {frame} 帧（倍数 {z}）头像的格子：缩放前 {slots:?}，此刻 {now:?}");
            }
            t.settle();
        }
    });
}

/// 页面缩放途中（停在历史中间，放大到 3 倍）光标底下那条消息的字一直在：一帧推进两遍时的平移不算滚动的方向（方向一翻，
/// 还没轮到的行就复位重排），先按估计的高度排的那一遍也不把露着的字当成滚出去了复位
#[test]
fn page_zoom_keeps_text_loaded() {
    if !checks_on() {
        return;
    }
    Headless::with_virtual_time(|| {
        let para = "所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。The borrow checker enforces these rules at compile time.";
        let code = "```rust\nlet a = String::from(\"x\");\nlet b = a;\nprintln!(\"{b}\");\n```";
        let reply = |k: usize| -> String { (0..(k % 4 + 1)).map(|j| if j == 1 { format!("{code}\n\n") } else { format!("第 {j} 段：{para}\n\n") }).collect() };
        let mut data = conversations();
        data[0].messages = (0..20).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &reply(k))]).collect();
        let t = Test::with_conversations(1.0, (W, H), |_| {}, data);
        t.settle();
        t.root_do(|r, fx| {
            let c = &mut r.chat;
            let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
            c.scroll.borrow_mut().jump(total * 0.5, total, vh);
            fx.pane().request_frame();
        });
        t.settle();
        let fy = H * 0.5;
        let j = t.look(|r| {
            let c = &r.chat;
            let y = c.scroll.borrow().offset_px() + fy - c.shared.area.get()[1];
            (0..c.hidx.h.len()).rev().find(|&i| c.hidx.top_at(i) <= y).expect("光标底下有消息")
        });
        let turns = |t: &Test| t.look(|r| silky_flat::rise::LoadFeed::direction_revision(&*r.chat.load_front));
        let before = turns(&t);
        for k in 0..60 {
            if k % 3 == 0 && k < 36 {
                t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(fy)), delta: WheelDelta::Lines(Point::new(0.0, 1.0)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
            }
            t.run(16);
            let z = t.root_do(|_, fx| fx.pane().zoom());
            let (fresh, waiting) = t.look(|r| (r.chat.messages[j].rise_fresh(), r.chat.messages[j].rise_waiting()));
            assert!(!fresh && !waiting, "第 {k} 帧（倍数 {z}）光标底下那条的字没了：fresh {fresh} waiting {waiting}");
        }
        assert_eq!(before, turns(&t), "缩放途中加载的波换了方向");
    });
}

/// 页面缩放途中消息不随每一帧的宽度一行行地跳：分行的宽度定在这一次缩放里最窄的那个（放大按终点、缩小按起点），
/// 重新分行时多出、少掉的那几行用弹簧伸缩（落定时缩小的那一次也一样）。看着的消息高度的变化分摊在好几帧里，分行的宽度不超出窗口
#[test]
fn page_zoom_heights_glide() {
    if !checks_on() {
        return;
    }
    Headless::with_virtual_time(|| {
        let para = "所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。The borrow checker enforces these rules at compile time.";
        let reply: String = (0..6).map(|k| format!("第 {k} 段：{para}\n\n")).collect();
        let mut data = conversations();
        data[0].messages = (0..20).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &reply)]).collect();
        let t = Test::with_conversations(1.0, (W, H), |_| {}, data);
        t.settle();
        t.root_do(|r, fx| {
            let c = &mut r.chat;
            let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
            c.scroll.borrow_mut().jump(total * 0.5, total, vh);
            fx.pane().request_frame();
        });
        t.settle();
        let fy = H * 0.5;
        // 视口里量过的消息：编号与高度
        let probe = |t: &Test| t.look(|r| {
            let c = &r.chat;
            let (off, vh) = (c.scroll.borrow().offset_px(), c.shared.viewport.get().1);
            (0..c.hidx.h.len())
                .filter(|&i| c.hidx.top_at(i) < off + vh && c.hidx.top_at(i) + c.hidx.h[i] > off && c.messages[i].measured_height(c.layout_gen).is_some())
                .map(|i| (c.messages[i].id, c.hidx.h[i]))
                .collect::<Vec<_>>()
        });
        let mut rewrapped = 0usize;
        for dir in [1.0f32, -1.0] {
            for _ in 0..3 {
                t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(fy)), delta: WheelDelta::Lines(Point::new(0.0, dir)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
            }
            // 每条消息：每帧高度变了多少（连着两帧都在视口里的），变过的范围
            let mut steps: Vec<(u64, f32, f32, f32)> = Vec::new();
            let mut last = probe(&t);
            let mut widths = Vec::new();
            for frame in 0..80 {
                t.run(16);
                let (z, wrap, zooming, vw) = t.root_do(|r, fx| (fx.pane().zoom(), r.chat.wrap, r.chat.zooming, r.chat.shared.viewport.get().0));
                assert!(wrap <= 1.0, "第 {frame} 帧（倍数 {z}）分行的宽度超出了窗口：{wrap}");
                // 按多宽分行（逻辑像素）
                if zooming && !widths.iter().any(|w: &f32| (w - vw * wrap).abs() < 0.05) {
                    widths.push(vw * wrap);
                }
                let now = probe(&t);
                for &(id, h) in &now {
                    let Some(&(_, h0)) = last.iter().find(|(i, _)| *i == id) else { continue };
                    match steps.iter_mut().find(|s| s.0 == id) {
                        Some(s) => (s.1, s.2, s.3) = (s.1.max((h - h0).abs()), s.2.min(h), s.3.max(h)),
                        None => steps.push((id, (h - h0).abs(), h0.min(h), h0.max(h))),
                    }
                }
                last = now;
            }
            // 缩放开头那一帧（消息的高度还没有弹簧）按此刻的宽度，之后一直是同一个
            assert!(widths.len() <= 2, "缩放途中分行的宽度变了好几次：{widths:?}");
            for (id, step, lo, hi) in steps.into_iter().filter(|s| s.3 - s.2 > 4.0) {
                rewrapped += 1;
                assert!(step < 0.35 * (hi - lo), "消息 {id} 的高度一帧就跳了 {step}（整个缩放里在 {lo}..{hi} 之间）");
            }
        }
        assert!(rewrapped > 0, "缩放时没有消息重新分行，这个测试没测到什么");
    });
}

/// 捏合没有终点：分行的宽度按档往窄里取，手指一路放大时隔一档才重新分一次行，不是每动一下都分；松手后按此刻的宽度
#[test]
fn pinch_wraps_in_steps() {
    use super::zoom::PageZoom;
    let mut z = PageZoom::new(1.0);
    let (at, mut now) = (Point::new(100.0, 100.0), std::time::Instant::now());
    let mode = crate::data::store::ZoomMode::Aggressive;
    z.pinch(1.0, TouchPhase::Started, at, now);
    let mut widths: Vec<f32> = Vec::new();
    for _ in 0..20 {
        now += std::time::Duration::from_millis(16);
        z.pinch(1.02, TouchPhase::Moved, at, now);
        let f = z.tick(now, 1.0, mode, None);
        let wrap = f.wrap.expect("捏着时按几成分行");
        assert!(wrap <= 1.0, "分行的宽度超出了窗口：{wrap}");
        // 按多宽分行：此刻逻辑宽度（1 / 倍数）的 wrap 成
        let w = wrap / f.zoom;
        if !widths.iter().any(|v| (v - w).abs() < 1e-4) {
            widths.push(w);
        }
    }
    assert!(widths.len() <= 6, "放大了 1.02^20 倍，分行的宽度变了 {} 次：{widths:?}", widths.len());
    z.pinch(1.0, TouchPhase::Ended, at, now);
    now += std::time::Duration::from_millis(16);
    assert!(z.tick(now, 1.0, mode, None).wrap.is_none(), "松手后按此刻的宽度分行");
}


/// 页面缩放（滚轮放大、缩小，停在历史中间，都是不重新分行的短消息）画出来的样子，按截图量：每帧各个提问气泡的上缘
/// 与对准中心的理想位置差了多少（一帧之内的差）、慢的那几帧（理想一帧挪不到 2 像素）有几帧超过 0.3 像素、落定后还挪不挪，
/// 停下后上缘离整像素多远（发不发虚）。修掉过的几处：按取整到设备像素的宽度比估高度（整列高度每帧一起差零点几、几十条攒成几像素）、
/// 停着时也补头像行舍掉的零头（1.331 倍时后面的消息一条条往下挪，停在半像素上；缩放一开头整列跳 1.1 像素）、
/// 锚点补偿后停着的滚动偏移带着零头（落定后一像素一像素地来回跳）。量截图不量 msg_at（Engine::spot）：那是排版告诉的位置，
/// 不是画出来的像素（画的时候还加滚动、零头）；也找不到消息对应的引擎行（行号按调用处散列）。只量窗口中间的气泡：贴边的被渐隐、裁切吃掉一截。
/// 只覆盖从 1 倍起滚轮缩放、停在历史中间、不换行的短消息（没覆盖的见 zoom.rs 开头）。看数字：
/// cargo test -p silky-chat page_zoom_snap_stats -- --nocapture
#[test]
fn page_zoom_snap_stats() {
    if !checks_on() {
        return;
    }
    Headless::with_virtual_time(|| {
        let mut data = conversations();
        data[0].messages = (0..30).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &format!("好的，第 {k} 条。"))]).collect();
        let t = Test::with_conversations(1.0, (W, H), |_| {}, data);
        t.settle();
        t.root_do(|r, fx| {
            let c = &mut r.chat;
            let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
            c.scroll.borrow_mut().jump(total * 0.5 + 0.37, total, vh);
            fx.pane().request_frame();
        });
        t.settle();
        let fy = H * 0.5;
        // 窗口里各个提问气泡画出来的上缘（设备像素）：气泡顶上几行没有字，边上那几行被气泡盖住了几成，加起来就是上缘落在零点几像素处
        let tops = |t: &Test| -> Vec<f32> {
            let Some((w, d)) = t.shot() else { return Vec::new() };
            let (w, h) = (w as usize, d.len() / 4 / w as usize);
            let red = |x: usize, y: usize| f32::from(d[(y * w + x) * 4]);
            let solid = |y: usize| -> Vec<usize> {
                (w / 2..w).filter(|&x| { let i = (y * w + x) * 4; d[i] < 150 && d[i + 1] > 160 && d[i + 1] < 185 && d[i + 2] > 230 }).collect()
            };
            let mut out = Vec::new();
            let mut y = 5;
            while y < h {
                let row = solid(y);
                if row.len() < 20 {
                    y += 1;
                    continue;
                }
                let x = (row[0] + row[row.len() - 1]) / 2;
                let (bg, body) = (red(x, y - 4), red(x, y + 2));
                let cover: f32 = (y - 3..=y).map(|k| ((bg - red(x, k)) / (bg - body).max(1.0)).clamp(0.0, 1.0)).sum();
                // 贴着上下边的会被渐隐、裁切吃掉一截，量到的不是它的边
                if y > 90 && y + 90 < h {
                    out.push(y as f32 + 1.0 - cover);
                }
                while y < h && solid(y).len() >= 20 {
                    y += 1;
                }
            }
            out
        };
        let off_grid = |t: &Test| tops(t).iter().map(|y| (y - y.round()).abs()).fold(0.0f32, f32::max);
        let before = off_grid(&t);
        println!("交接 {}；缩放前离整像素最多 {before:.3}", super::zoom::HANDOFF);
        assert!(before < 0.1, "缩放前气泡的边在整像素上（{before}）");
        for dir in [1.0f32, -1.0] {
            let way = if dir > 0.0 { "放大" } else { "缩小" };
            for _ in 0..3 {
                t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(fy)), delta: WheelDelta::Lines(Point::new(0.0, dir)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
            }
            let (mut last, mut z0) = (tops(&t), t.root_do(|_, fx| fx.pane().scale_factor()));
            assert!(!last.is_empty(), "窗口里量得到气泡");
            let (mut slow, mut worst, mut back, mut landing) = (Vec::new(), 0.0f32, 0usize, 0.0f32);
            for frame in 0..60 {
                t.run(16);
                let (now, z, moving) = (tops(&t), t.root_do(|_, fx| fx.pane().scale_factor()), t.root_do(|_, fx| fx.pane().glyph_zoom() != GlyphZoom::Exact || fx.pane().snap_by().is_some()));
                for &y0 in &last {
                    let ideal = (y0 - fy) * (z / z0 - 1.0);
                    let Some(&y) = now.iter().min_by(|a, b| (*a - y0 - ideal).abs().total_cmp(&(*b - y0 - ideal).abs())).filter(|&&y| (y - y0 - ideal).abs() < 6.0) else { continue };
                    let (d, e) = (y - y0, (y - y0 - ideal).abs());
                    worst = worst.max(e);
                    back += usize::from(d * (y0 - fy) * dir < -0.05);
                    if ideal.abs() < 2.0 && e > 0.3 {
                        slow.push(frame);
                    }
                    if !moving && z == z0 {
                        landing = landing.max(e);
                    }
                }
                (last, z0) = (now, z);
            }
            t.settle();
            slow.dedup();
            let after = off_grid(&t);
            println!("{way}：最大差 {worst:.3}，倒着走 {back}，落定后最大差 {landing:.3}，慢的帧里超过 0.3 的帧 {slow:?}，停下后离整像素最多 {after:.3}");
            if !super::zoom::HANDOFF {
                assert!(worst < 0.6, "{way}：一帧之内离对准中心的位置最多差 {worst} 像素");
                assert!(slow.len() <= 1, "{way}：慢的帧里超过 0.3 像素的帧 {slow:?}（落定那一帧对齐，最多一帧）");
                assert!(landing < 0.1, "{way}：落定后还挪了 {landing} 像素");
                assert!(after < 0.1, "{way}：停下后气泡的边离整像素 {after}（停在半像素上发虚）");
            }
        }
    });
}

/// 页面缩放途中不重新分行的消息（提问）高度不抖：比例每帧在变，整块凑整设备像素（whole）、头像行对齐、
/// 弹簧伸缩的高度取整都按此刻的比例做的话，高度一帧帧差一两像素，整列消息跟着上下抖。
/// 不交接时缩放途中高度不变；按起点、终点两张网格交接（silky_flat 的 Snap::handoff）时只从起点的凑整单调地挪到终点的，一共不到一个设备像素
#[test]
fn page_zoom_heights_hold_still() {
    if !checks_on() {
        return;
    }
    Headless::with_virtual_time(|| {
        use crate::data::store::ZoomMode;
        let para = "所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。The borrow checker enforces these rules at compile time.";
        let reply: String = (0..6).map(|k| format!("第 {k} 段：{para}\n\n")).collect();
        let mut data = conversations();
        data[0].messages = (0..20).flat_map(|k| [said(StoredRole::User, &format!("第 {k} 问")), said(StoredRole::Assistant, &reply)]).collect();
        let t = Test::with_conversations(1.0, (W, H), |_| {}, data);
        for mode in [ZoomMode::Exact, ZoomMode::Aggressive] {
            t.root_do(|r, _| r.store.settings.page.zoom_mode = mode);
            t.settle();
            t.root_do(|r, fx| {
                let c = &mut r.chat;
                let (total, vh) = (c.hidx.total_height(), c.shared.viewport.get().1);
                c.scroll.borrow_mut().jump(total * 0.5, total, vh);
                fx.pane().request_frame();
            });
            t.settle();
            // 视口里各条提问此刻量出的高度
            let asks = |t: &Test| t.look(|r| {
                let c = &r.chat;
                let (off, vh) = (c.scroll.borrow().offset_px(), c.shared.viewport.get().1);
                (0..c.hidx.h.len())
                    .filter(|&i| c.messages[i].role == crate::text::message::Role::User && c.hidx.top_at(i) < off + vh && c.hidx.top_at(i) + c.hidx.h[i] > off)
                    .map(|i| (c.messages[i].id, c.messages[i].measured.get().1))
                    .collect::<Vec<_>>()
            });
            for way in [-1.0f32, 1.0] {
                for _ in 0..3 {
                    t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(H * 0.5)), delta: WheelDelta::Lines(Point::new(0.0, way)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
                }
                t.run(16);
                let first = asks(&t);
                assert!(!first.is_empty(), "视口里有提问");
                // 每条提问：上一帧的高度、挪的方向、走过的范围（设备像素）
                let mut seen: Vec<(u64, f32, f32, f32, f32)> = first.iter().map(|&(id, h)| (id, h, 0.0, h, h)).collect();
                for frame in 0..40 {
                    t.run(16);
                    let (z, scale, moving) = t.root_do(|_, fx| (fx.pane().zoom(), fx.pane().scale_factor(), fx.pane().glyph_zoom() != GlyphZoom::Exact || fx.pane().snap_by().is_some()));
                    // 不交接时（见 zoom.rs 的 HANDOFF）落定那一帧起照常凑整到设备像素，差不到一个设备像素
                    if !moving {
                        break;
                    }
                    for (id, h) in asks(&t) {
                        let Some(e) = seen.iter_mut().find(|e| e.0 == id) else { continue };
                        let d = h - e.1;
                        assert!(d.abs() * scale < 0.25, "{mode:?} 第 {frame} 帧（倍数 {z}）提问 {id} 的高度一帧变了 {} 设备像素", d * scale);
                        if d.abs() > 1e-4 {
                            assert!(e.2 * d >= 0.0, "{mode:?} 第 {frame} 帧（倍数 {z}）提问 {id} 的高度来回挪：{} → {h}", e.1);
                            e.2 = d.signum();
                        }
                        (e.1, e.3, e.4) = (h, e.3.min(h), e.4.max(h));
                        assert!((e.4 - e.3) * scale < 1.05, "{mode:?} 第 {frame} 帧（倍数 {z}）提问 {id} 的高度挪了 {} 设备像素", (e.4 - e.3) * scale);
                    }
                }
                t.settle();
            }
        }
    });
}

/// 视觉小说页面里页面缩放：对白框上方没有接缝的横线（两片帘幕的接缝不取整到像素时露出底下的对话页），
/// 输入的字放不下换行时滑过去（换行的字淡出淡入，有好几帧介于两种折法之间），不是一帧就跳到新的一行
#[test]
fn vn_zoom_has_no_seam_and_rewraps_smoothly() {
    if !checks_on() {
        return;
    }
    Headless::with_virtual_time(|| {
        let t = Test::new(1.0, (W, H), |_| {});
        t.press("j", true, None);
        t.settle();
        let s = "所有权规定每个值只有一个拥有者离开作用域时被释放借用让别处暂时用它而不拿走所有权规定每个值只有";
        for c in s.chars() {
            let c = c.to_string();
            t.press(&c, false, Some(&c));
            t.run(16);
        }
        t.settle();
        let gray = |d: &[u8], w: u32, x: usize, y: usize| -> u32 { let i = (y * w as usize + x) * 4; u32::from(d[i]) + u32::from(d[i + 1]) + u32::from(d[i + 2]) };
        for _ in 0..3 {
            t.h.input(RawInput::Wheel(WheelInput { at: Point::new(Px(W * 0.5), Px(H * 0.5)), delta: WheelDelta::Lines(Point::new(0.0, 1.0)), mods: Mods { ctrl: true, ..Mods::default() }, phase: TouchPhase::Moved, finger: None }));
        }
        // 第二行左边那一段的亮度：换行时从 0 渐渐长到满
        let mut second = Vec::new();
        for frame in 0..40 {
            t.run(16);
            let (w, d) = t.shot().expect("离屏画面");
            let h = d.len() / 4 / w as usize;
            // 框上缘：中线上从上往下第一处不是纯黑的
            let top = (0..h).find(|&y| gray(&d, w, W as usize / 2, y) > 15 && gray(&d, w, W as usize / 2, y + 2) > 15).expect("对白框");
            for y in top.saturating_sub(40)..top.saturating_sub(3) {
                let lit = (0..W as usize).step_by(7).filter(|&x| gray(&d, w, x, y) > 60).count();
                assert!(lit < 20, "第 {frame} 帧框上方 {y} 处有一道横线（框上缘在 {top}）");
            }
            let row = (top + 42..top + 60).flat_map(|y| (30..140).map(move |x| (x, y))).filter(|&(x, y)| gray(&d, w, x, y) > 200).count();
            second.push(row);
        }
        let full = *second.iter().max().unwrap_or(&0);
        assert!(full > 0, "放大后没有换行，这个测试没测到什么：{second:?}");
        // 缩放第一帧就按最窄时的宽度换了行：换下去的字刚开始滑进来，还很淡；之后几帧渐渐清楚
        assert!(second[0] < full / 4, "换行一帧就跳过去了：{second:?}");
        assert!(second[..8].iter().any(|&n| n > full / 8 && n < full / 2), "换下去的字没有渐渐滑进来：{second:?}");
    });
}

/// 同一虚拟帧时刻对照开关效果，避免截图耗时影响动画进度。
#[test]
#[ignore = "需要 GPU，设置 SILKY_MOTION_FRAMES 可保存中间帧"]
fn motion_blur_drawer_preview() {
    let capture = |enabled| Headless::with_virtual_time(|| {
        let t = Test::new(1.0, (W, H), move |s| s.page.motion_blur = enabled);
        let mut shots = Vec::new();
        for (side, key) in [("left", "a"), ("right", "d")] {
            t.press(key, true, None);
            let dir = std::env::var("SILKY_MOTION_FRAMES").ok();
            let frames = if dir.is_some() { 100 } else { 36 };
            for i in 0..frames {
                t.run(8);
                let compare = i < 36 && i % 3 == 2;
                if !compare && dir.is_none() { continue; }
                let (w, d) = t.shot().expect("抽屉离屏画面");
                if let Some(dir) = &dir {
                    let h = d.len() as u32 / (w * 4);
                    image::save_buffer(format!("{dir}/{side}-{enabled}-{i}.png"), &d, w, h, image::ExtendedColorType::Rgba8).unwrap();
                }
                if compare { shots.push(d); }
            }
            t.settle();
            assert!(t.open_now()[usize::from(side == "right")]);
            t.press("escape", false, None);
            t.settle();
            assert!(!t.h.frame_pending());
        }
        shots
    });
    let (off, on) = (capture(false), capture(true));
    for (i, (a, b)) in off.iter().zip(on).enumerate() {
        let changed = a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(x, y)| x[0].abs_diff(y[0]) > 8).count();
        eprintln!("frame {i}: {changed} pixels changed");
        if i % 12 == 4 { assert!(changed > 1000); }
    }
}
