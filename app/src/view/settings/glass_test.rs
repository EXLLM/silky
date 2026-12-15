//! 玻璃材质页面：离屏窗口里开、关；每个滑杆按下拖动、每个开关点击都改到设置（按排好的文字找位置，走真的鼠标输入）；
//! 落定之后不再要帧。store 用 Store::blank：没有 API 密钥、写盘的路径都是 None，不碰用户的数据

use std::time::Duration;

use silky_flat::platform::headless::Headless;

use super::*;
use crate::data::store::Store;
use crate::gpu::glass_supported;
use crate::view::ChatRoot;

/// 面板是窄窗口（占下半部分）或宽窗口（靠右）两种排法，各测一次。
const WIDE: (f32, f32) = (1000.0, 840.0);
const NARROW: (f32, f32) = (600.0, 900.0);

struct Test {
    h: Headless,
    dims: (f32, f32),
}

impl Test {
    fn new(dims: (f32, f32)) -> Self {
        let h = Headless::launch(Size::new(Px(dims.0), Px(dims.1)), 1.0, Duration::from_millis(8), |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let root = ChatRoot::with_store(Store::blank(Vec::new()), fx);
                let screen = root.screen();
                (root, screen)
            })
            .expect("开离屏窗口");
        });
        Self { h, dims }
    }

    fn run(&self, ms: u64) {
        self.h.run_for(Duration::from_millis(ms));
    }

    /// 走到安静为止（没有再要帧）：动画都落定了
    fn settle(&self) -> bool {
        let quiet = self.h.settle(Duration::from_millis(300), Duration::from_secs(12));
        quiet && !self.h.frame_pending()
    }

    fn with_page<R>(&self, f: impl FnOnce(&mut GlassPage, &mut Fx<World>) -> R) -> R {
        self.h.act(|w: &mut World, fx| f(&mut w.glass_page, fx))
    }

    fn look<R>(&self, f: impl FnOnce(&GlassPage) -> R) -> R {
        self.h.look(|w: &World| f(&w.glass_page))
    }

    fn glass(&self) -> GlassSettings {
        self.h.look(|w: &World| w.store.settings.glass)
    }

    /// 页面还在滑动（抽屉的动画没走完）
    fn animating(&self) -> bool {
        self.h.look(|w: &World| {
            let p = &w.glass_page;
            p.drawer.sliding(crate::motion::spring::now())
        })
    }

    /// 等动画走完（最多 10 秒）
    fn wait(&self) {
        let start = std::time::Instant::now();
        while self.animating() && start.elapsed() < Duration::from_secs(10) {
            self.run(30);
        }
        assert!(!self.animating(), "动画走不完");
    }

    /// 同设置里点“玻璃材质”：根打开页面、把焦点交给它
    fn open(&self) {
        self.h.act(|w: &mut World, fx| w.open_glass(fx));
        self.wait();
    }

    fn close(&self) {
        self.h.act(|w: &mut World, fx| w.close_glass(fx));
        self.wait();
    }

    fn visible(&self) -> bool {
        self.h.look(|w: &World| w.glass_page.visible())
    }

    fn covered(&self) -> bool {
        self.h.look(|w: &World| w.glass_page.covered())
    }

    /// 这一页里写着 text 的所有字的排好的位置（自上而下）
    fn texts(&self, text: &str) -> Vec<Rect<f32>> {
        let mut hits: Vec<Rect<f32>> = self.h.look(|w: &World| {
            let e = w.glass_page.flat.engine().borrow();
            e.rows().iter().enumerate().filter_map(|(i, row)| {
                if e.text_of(i) != text {
                    return None;
                }
                let [x, y, w, h] = e.seen(row.id)?;
                Some(Rect::new(Point::new(x, y), Size::new(w, h)))
            }).collect()
        });
        hits.sort_by(|a, b| f32::from(a.y).total_cmp(&f32::from(b.y)));
        hits
    }

    /// 找到第 nth 个文字，必要时把控件滚到面板中间。
    fn text_at(&self, text: &str, nth: usize) -> Rect<f32> {
        let locate = || *self.texts(text).get(nth).unwrap_or_else(|| panic!("页面上没有这一行的字：{text}（第 {nth} 个）"));
        let b = locate();
        let moved = self.with_page(|p, _| {
            let area = p.scroll.area();
            if b.y >= area.top().0 + 10.0 && b.y + 45.0 <= area.bottom().0 {
                return false;
            }
            let y = p.scroll.pos() + b.y - area.center().y.0;
            p.scroll.jump(y, p.scroll.view().content(), area.height.0);
            true
        });
        if moved {
            assert!(self.settle(), "滚到「{text}」后落定");
            return locate();
        }
        b
    }

    /// 最下面的那一个（“设置”在表面的名字里也有，统一光源的“设置”在最下面）
    fn text_last(&self, text: &str) -> Rect<f32> {
        self.text_at(text, self.texts(text).len().saturating_sub(1))
    }

    /// 左键按一下（按下、松开都在这一点）
    fn click(&self, x: f32, y: f32) {
        self.h.click(x, y);
        self.run(120);
    }

    /// 按住左键从 from 拖到 to 再松开（同真实的拖动：按下、挪动、松开各一次）
    fn drag(&self, from: (f32, f32), to: (f32, f32)) {
        self.h.mouse_move(from.0, from.1);
        self.h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at: Point::new(Px(from.0), Px(from.1)), mods: Mods::default(), clicks: 1 }));
        self.run(16);
        self.h.input(RawInput::PointerMove(PointerMove { at: Point::new(Px(to.0), Px(to.1)), held: Some(Button::Left), mods: Mods::default() }));
        self.run(16);
        self.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: Point::new(Px(to.0), Px(to.1)), mods: Mods::default(), clicks: 1 }));
        self.run(120);
    }

    /// 内容的右缘（面板的内边距之内）：开关的中心、滑块轨道的右端都在这里
    fn content_right(&self) -> f32 {
        self.dims.0 - PANEL_INSET - PANEL_PAD
    }

    /// 写着 label 的滑块（nth 个）的轨道上、离左端 f（0..1）的一点：轨道在名字的下面，左端与名字对齐
    fn track_at(&self, label: &str, nth: usize, f: f32) -> (f32, f32) {
        let b = self.text_at(label, nth);
        let (left, right) = (f32::from(b.x), self.content_right());
        (left + (right - left) * f, f32::from(b.y) + SLIDER_TRACK_DY)
    }

    /// 点一下界面上的名字（点它展开、收起这一块的通用参数）
    fn click_name(&self, name: &str) {
        let b = self.text_at(name, 0);
        self.click(f32::from(b.x) + 4.0, f32::from(b.y) + f32::from(b.height) * 0.5);
    }

    fn flip_toggle(&self, label: &str, nth: usize, read: impl Fn(&GlassSettings) -> bool) {
        let b = self.text_at(label, nth);
        self.flip_at(label, b, read);
    }

    /// 同 flip_toggle，取最下面的那一个
    fn flip_toggle_last(&self, label: &str, read: impl Fn(&GlassSettings) -> bool) {
        let b = self.text_last(label);
        self.flip_at(label, b, read);
    }

    fn flip_at(&self, label: &str, b: Rect<f32>, read: impl Fn(&GlassSettings) -> bool) {
        let before = read(&self.glass());
        let (x, y) = (self.content_right() - TOGGLE_HALF_W, f32::from(b.y) + f32::from(b.height) * 0.5);
        self.click(x, y);
        assert_ne!(read(&self.glass()), before, "点开关「{label}」没改到设置");
    }
}

/// 开关的一半宽（开关 34 宽）
const TOGGLE_HALF_W: f32 = 17.0;
/// 名字的字的顶到轨道上的一点：名字一行约 19 高、轨道在它下面 2 的间隙，轨道 20 高（点按的范围）
const SLIDER_TRACK_DY: f32 = 28.0;

/// 滑块（第 i 个）的参数在设置里的值（surface 为展开的那一块，只对通用参数有用）
fn value(g: &GlassSettings, i: usize, at: Surface) -> f32 {
    (SLIDERS[i].get)(g, at)
}

/// 拖动滑块第 i 个：拖到轨道的 f（0..1）处，设置里的值得跟着走到那里
fn drag_slider(t: &Test, i: usize, at: Surface, nth: usize, f: f32) {
    let s = &SLIDERS[i];
    let before = value(&t.glass(), i, at);
    let from = t.track_at(&tr(s.label), nth, 0.5);
    let to = t.track_at(&tr(s.label), nth, f);
    t.drag(from, to);
    let after = value(&t.glass(), i, at);
    let want = s.range.0 + (s.range.1 - s.range.0) * f;
    assert!(
        (after - want).abs() <= (s.range.1 - s.range.0) * 0.06 + s.step,
        "滑块「{}」拖到 {f:.2} 处，设置里是 {after}（原来 {before}，应当接近 {want}）",
        s.label
    );
}

/// 一个滑块的按下拖动：从中间拖到离原来远的一边，设置得改到那里
fn drag_away(t: &Test, i: usize, at: Surface, nth: usize) {
    let s = &SLIDERS[i];
    let mid = (value(&t.glass(), i, at) - s.range.0) / (s.range.1 - s.range.0);
    let f = if mid < 0.5 { 0.9 } else { 0.1 };
    drag_slider(t, i, at, nth, f);
}

#[test]
fn a_decoded_picture_updates_the_preview() {
    let t = Test::new((420.0, 360.0));
    t.open();
    assert!(t.settle());
    let (_, _, before) = t.h.screenshot().expect("没有预览图的画面");
    let image = image::RgbaImage::from_pixel(24, 24, image::Rgba([172, 55, 91, 255]));
    t.with_page(|p, fx| p.image.set_decoded("preview-fixture.png".into(), std::sync::Arc::new(image.into()), fx));
    t.run(1000);
    assert!(t.settle(), "预览图要落定");
    let (_, _, after) = t.h.screenshot().expect("有预览图的画面");
    assert!(t.look(|p| p.picture.is_some()));
    assert_ne!(before, after);
    assert_eq!(t.h.verify(0).expect("同一时刻重绘").0, 0);
}

fn exercise(dims: (f32, f32)) {
    let t = Test::new(dims);
    assert!(!t.visible(), "没开之前不在窗口里");
    t.open();
    assert!(t.visible() && t.covered(), "开了：页面盖住了整窗");
    assert!(t.settle(), "开着、动画走完之后不再要帧");

    // 总开关：默认是关的，打开才有玻璃（拖动滑块两种情况都要能改到设置）
    t.flip_toggle("启用", 0, |g| g.enabled);
    t.flip_toggle("高光（光照方向的光源）", 0, |g| g.highlight);
    t.flip_toggle("流体（指针划过、按下时玻璃的水面泛起涟漪）", 0, |g| g.fluid);
    t.flip_toggle("对话管理", 0, |g| g.lights[0].on);
    t.flip_toggle_last("设置", |g| g.lights[1].on);

    // 各块的滑块：除了通用参数（它们要先展开一块，见下面），每一个都能拖到另一边
    for i in 0..SLIDERS.len() {
        if (GLOBAL_SLIDERS..TUNE_SLIDERS).contains(&i) {
            continue;
        }
        // 两个“强度”、两个“位置”：自上而下第几个（统一光源的两块各一对）
        let nth = if (LIGHT_SLIDERS..LIGHT_SLIDERS + 4).contains(&i) { (i - LIGHT_SLIDERS) / 2 } else { 0 };
        drag_away(&t, i, Surface::Panel, nth);
    }
    assert!(t.settle(), "拖完之后落定，不再要帧");

    // 每一块的通用参数：点开它的名字，投影开关与六个滑块都能改到这一块的设置
    for s in Surface::ALL {
        let name = tr(s.label());
        t.click_name(name);
        assert!(t.settle(), "展开「{name}」之后落定");
        t.flip_toggle("投影开关", 0, |g| g.surfaces.tune(s).shadow_on);
        for i in GLOBAL_SLIDERS..TUNE_SLIDERS {
            drag_away(&t, i, s, 0);
        }
        // 收起来，下一块再展开
        t.click_name(name);
        assert!(t.settle(), "收起「{name}」之后落定");
    }

    // 关掉：页面收走，落定
    t.close();
    assert!(!t.visible(), "收完了页面不在窗口里");
    assert!(t.settle(), "收走之后不再要帧");
}

#[test]
fn narrow_glass_shapes_capture_touch_and_drag_vertically() {
    let t = Test::new(NARROW);
    if !glass_supported() {
        return;
    }
    t.open();
    t.flip_toggle("启用", 0, |g| g.enabled);
    assert!(t.settle());
    let (w, h, _) = t.look(|p| p.room);
    let bounds = |i: usize| t.look(|p| shape_box(stage_of(w, h), i, p.shapes[i], w));
    for i in 0..SHAPES.len() {
        let b = bounds(i);
        assert!(t.h.touch_holds(Point::new(b.x + b.width * 0.5, b.y + b.height * 0.5)));
    }
    assert!(!t.h.touch_holds(Point::new(Px(w * 0.5), Px(h * 0.75))));
    let b = bounds(0);
    let (x, y) = ((b.x + b.width * 0.5).0, (b.y + b.height * 0.5).0);
    t.drag((x, y), (x, y + 80.0));
    assert!((bounds(0).y.0 - b.y.0 - 80.0).abs() < 2.0);
    assert!(t.look(|p| p.drag.is_none()));
}

/// 按住一块玻璃拖到别处：它跟着光标走（整块留在舞台里），松手就停在那里
#[test]
fn shapes_follow_the_pointer() {
    let t = Test::new(WIDE);
    if !glass_supported() {
        // 这台（离屏）设备不能画玻璃：没有拖动的那几块，不测
        return;
    }
    t.open();
    t.flip_toggle("启用", 0, |g| g.enabled);
    assert!(t.settle());
    let (w, h, _) = t.look(|p| p.room);
    let stage = stage_of(w, h);
    let center = |p: &GlassPage, i: usize| {
        let b = shape_box(stage, i, p.shapes[i], w);
        (f32::from(b.x + b.width * 0.5), f32::from(b.y + b.height * 0.5))
    };
    let before = t.look(|p| center(p, 0));
    t.drag(before, (before.0 + 120.0, before.1 + 60.0));
    let after = t.look(|p| center(p, 0));
    assert!((after.0 - (before.0 + 120.0)).abs() < 2.0 && (after.1 - (before.1 + 60.0)).abs() < 2.0, "玻璃没跟着光标走：{before:?} → {after:?}");
    assert!(t.settle(), "松手之后落定");
}

#[test]
fn wide_page_opens_drags_toggles_and_settles() {
    exercise(WIDE);
}

#[test]
fn narrow_page_opens_drags_toggles_and_settles() {
    exercise(NARROW);
}

/// 开了滑块物理：拖过头时圆点贴着卡片的边框（不越过、压扁），松手后弹回轨道里、来回撞几下停在原处
#[test]
fn slider_physics_overshoots_and_settles() {
    use crate::view::widgets::knob;
    let t = Test::new(WIDE);
    t.open();
    // 界面的外观每帧跟着设置走（见 theme::set_look），改设置里的
    t.h.act(|w: &mut World, _| w.store.settings.page.slider_physics = true);
    assert!(t.settle());
    let i = (0..SLIDERS.len()).find(|i| !(GLOBAL_SLIDERS..TUNE_SLIDERS).contains(i) && !(LIGHT_SLIDERS..LIGHT_SLIDERS + 4).contains(i)).unwrap();
    let id = 0x1_0000 | i as u64;
    let label = tr(SLIDERS[i].label);
    let (from, to) = (t.track_at(label, 0, 0.5), t.track_at(label, 0, 1.6));
    let pose = || t.h.look(|_: &World| knob::pose(id, 1.0).map(|p| (p.shift, p.press)));
    let shift = || pose().map(|p| p.0);
    t.h.mouse_move(from.0, from.1);
    t.h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at: Point::new(Px(from.0), Px(from.1)), mods: Mods::default(), clicks: 1 }));
    t.run(16);
    t.h.input(RawInput::PointerMove(PointerMove { at: Point::new(Px(to.0), Px(to.1)), held: Some(Button::Left), mods: Mods::default() }));
    t.run(300);
    let (held, press) = pose().expect("拖着时圆点有状态");
    assert!((held - knob::ROOM).abs() < 0.01 && press > 3.0, "拖过头 {}px，圆点该贴着边框、压着：{held} {press}", to.0 - t.content_right());
    t.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: Point::new(Px(to.0), Px(to.1)), mods: Mods::default(), clicks: 1 }));
    let mut inside = 0.0f32;
    for _ in 0..200 {
        t.run(8);
        match shift() {
            Some(s) => inside = inside.min(s),
            None => break,
        }
    }
    assert!(inside < -3.0, "松手后要弹回轨道里：最远 {inside}");
    assert!(shift().is_none(), "回弹停稳");
    assert!(t.settle(), "停稳之后不再要帧");
}
