//! 抽屉里可滚动的区域（对话记录列表、设置面板、模型列表）：与消息列表同一套滚动物理（scroll.rs）。
//! 滚轮按临界阻尼弹簧滑动，触控板跟手并带惯性，越界有橡皮筋阻力与两段式黏滞回弹，静止位置对齐设备像素。
//! 平表交来视口与内容的尺寸，每帧用滚动物理算出来的偏移平移内容。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use silky_flat::*;

use crate::motion::scroll::Scroll;

pub(crate) struct ScrollView(Rc<Body>);

impl ScrollView {
    /// 此刻滚到哪
    pub(crate) fn pos(&self) -> f32 {
        self.0.pos.get()
    }

    /// 内容多高
    pub(crate) fn content(&self) -> f32 {
        self.0.content.get()
    }
}

pub(crate) struct PanelScroll {
    body: Rc<Body>,
}

/// 滚动的状态，由平表推进。
struct Body {
    scroll: RefCell<Scroll>,
    viewport: Rc<Cell<f32>>,
    /// 视口在窗口里的范围（逻辑像素：x、y、宽、高），见 fluid::slide
    area: Rc<Cell<[f32; 4]>>,
    content: Rc<Cell<f32>>,
    /// 此刻的偏移，没有对齐
    pos: Cell<f32>,
    /// 内容放得下时把滚轮让给外面的滚动区域
    yields: bool,
}

impl Body {
    /// 走到 wall（同一时刻再调不走）
    fn advance(&self, wall: Instant) {
        let mut s = self.scroll.borrow_mut();
        s.observe(self.content.get(), self.viewport.get());
        s.step_to(wall);
        let pos = s.offset_px();
        let before = self.pos.replace(pos);
        // 告诉水面内容挪了多少：内容从停着的光标底下滑过去，与光标自己划过去一样起涟漪（见 fluid::slide）
        crate::gpu::fluid::slide(before - pos, self.area.get());
    }

    fn still(&self) -> bool {
        self.scroll.borrow().still()
    }

    /// 内容放得下、也没在越界回弹
    fn passive(&self) -> bool {
        self.content.get() <= self.viewport.get() + 0.5 && self.scroll.borrow().idle()
    }

    /// 内容里从 top 到 bottom 在视口外：平滑地滚到刚好露出来
    fn glide_into_view(&self, top: f32, bottom: f32) {
        let (vh, off) = (self.viewport.get(), self.pos.get());
        if vh <= 0.0 {
            return;
        }
        if top < off {
            self.scroll.borrow_mut().glide_to(top);
        } else if bottom > off + vh {
            self.scroll.borrow_mut().glide_to(bottom - vh);
        }
    }
}

/// Tab 切到的输入框离视口边缘至少这么远
const REVEAL_MARGIN: f32 = 28.0;

/// 平表里的滚动区域（见 silky_flat 的 Scroller）：尺寸由引擎直接给，逐帧按它算好的偏移挪内容
impl silky_flat::Scroller for Body {
    fn measured(&self, view: Rect<Px>, content: f32) {
        self.viewport.set(f32::from(view.height));
        self.content.set(content);
        self.area.set([f32::from(view.x), f32::from(view.y), f32::from(view.width), f32::from(view.height)]);
    }

    fn step(&self, now: Instant, scale: f32) -> (f32, bool) {
        self.scroll.borrow_mut().set_scale(scale.max(0.5));
        self.advance(now);
        let s = self.scroll.borrow();
        self.pos.set(s.offset_px());
        (s.offset_px(), !s.still())
    }

    fn wheel(&self, e: &WheelInput) -> bool {
        if self.yields && self.passive() {
            return false;
        }
        self.scroll.borrow_mut().wheel(e);
        true
    }

    fn reveal(&self, top: f32, bottom: f32) {
        self.glide_into_view(top - REVEAL_MARGIN, bottom + REVEAL_MARGIN);
    }
}

impl PanelScroll {
    pub(crate) fn new() -> Self {
        Self::from(Scroll::top_anchored(), false)
    }

    /// 嵌在别的滚动区域里的列表：放得下时把滚轮让给外面的
    pub(crate) fn nested() -> Self {
        Self::from(Scroll::top_anchored(), true)
    }

    /// 给新引擎用的（见 silky_flat 的 Ui::scroller）
    pub(crate) fn driver(&self) -> Rc<dyn silky_flat::Scroller> {
        self.body.clone()
    }

    /// 此刻滚到哪
    pub(crate) fn pos(&self) -> f32 {
        self.body.pos.get()
    }

    /// 视口在窗口里的范围
    pub(crate) fn area(&self) -> Rect<Px> {
        let [x, y, w, h] = self.body.area.get();
        Rect::new(Point::new(Px(x), Px(y)), Size::new(Px(w), Px(h)))
    }

    /// 还在滚
    pub(crate) fn moving(&self) -> bool {
        !self.body.still()
    }

    /// 自己画的东西跟着滚动要知道的
    pub(crate) fn view(&self) -> ScrollView {
        ScrollView(self.body.clone())
    }

    fn from(scroll: Scroll, yields: bool) -> Self {
        let body = Body {
            scroll: RefCell::new(scroll),
            viewport: Rc::default(),
            area: Rc::default(),
            content: Rc::default(),
            pos: Cell::new(0.0),
            yields,
        };
        Self { body: Rc::new(body) }
    }

    /// 吸附底部的滚动（视觉小说的对白框）：与消息列表一样跟随新增的内容，往上滚开后停在原处
    pub(crate) fn bottom_anchored() -> Self {
        Self::from(Scroll::new(), false)
    }

    /// 回到吸附底部
    pub(crate) fn stick_bottom(&mut self) {
        self.body.scroll.borrow_mut().stick_bottom();
    }

    /// 滚轮或触控板 / 触屏平移。
    pub(crate) fn wheel(&mut self, ev: &WheelInput) {
        self.body.scroll.borrow_mut().wheel(ev);
    }

    #[cfg(test)]
    fn passive(&self) -> bool {
        self.body.passive()
    }

    /// 尺寸已知的列表（固定行高的虚拟列表）直接给出内容与视口高度，不用测量层
    pub(crate) fn set_extent(&self, content: f32, viewport: f32) {
        self.body.content.set(content);
        self.body.viewport.set(viewport);
    }

    /// 让内容里 [top, bottom] 这一段露在视口内：已经完整可见就不动，否则平滑滚到刚好露出的位置
    pub(crate) fn reveal(&mut self, top: f32, bottom: f32) {
        self.body.glide_into_view(top, bottom);
    }

    /// 内容整体换了：直接落到 pos（按新的内容高度夹紧），不播放过渡
    pub(crate) fn jump(&mut self, pos: f32, content: f32, viewport: f32) {
        self.set_extent(content, viewport);
        let mut s = self.body.scroll.borrow_mut();
        s.jump(pos, content, viewport);
        self.body.pos.set(s.offset_snapped());
    }

    /// 回到顶部（筛选词变了，列表换成新的结果）
    pub(crate) fn jump_top(&mut self) {
        self.jump(0.0, self.body.content.get(), self.body.viewport.get());
    }
}

#[cfg(test)]
mod tests {
    use super::PanelScroll;
    use crate::motion::scroll::Scroll;
    use std::time::{Duration, Instant};

    fn run(s: &mut Scroll, t0: Instant, secs: f32) -> Instant {
        let mut t = t0;
        for _ in 0..(secs * 120.0) as usize {
            t += Duration::from_micros(8333);
            s.observe(1000.0, 300.0);
            s.step(1.0 / 120.0, t);
        }
        t
    }

    #[test]
    fn top_anchored_starts_at_top_and_never_sticks_to_bottom() {
        let mut s = Scroll::top_anchored();
        let t = run(&mut s, silky_flat::now(), 1.0);
        assert_eq!(s.offset_px(), 0.0, "内容测量到之后仍停在顶部，不追随底部");
        // 滚到底：停在底部，越界后回弹到上限
        for _ in 0..30 {
            s.wheel_lines(-3.0);
        }
        let t = run(&mut s, t, 2.0);
        assert!((s.offset_px() - 700.0).abs() < 0.5, "到底回弹停在上限：{}", s.offset_px());
        assert!(s.idle());
        // 停在底部时内容变短：底边当帧跟上，不越界、不回弹（打开设置时获取失败的那一行收起又展开，整页曾一缩一回）
        let mut t2 = t;
        for _ in 0..240 {
            t2 += Duration::from_micros(8333);
            s.observe(800.0, 300.0);
            s.step(1.0 / 120.0, t2);
            assert!(s.offset_px() <= 500.0 + 1e-3, "没有越界：{}", s.offset_px());
        }
        assert!((s.offset_px() - 500.0).abs() < 0.5);
        s.glide_to(100.0);
        for _ in 0..240 {
            t2 += Duration::from_micros(8333);
            s.observe(1200.0, 300.0);
            s.step(1.0 / 120.0, t2);
        }
        assert!((s.offset_px() - 100.0).abs() < 0.5, "内容变长时位置不动：{}", s.offset_px());
    }

    #[test]
    fn jump_lands_without_transition() {
        let mut p = PanelScroll::new();
        p.jump(250.0, 1000.0, 300.0);
        assert_eq!(p.pos(), 250.0);
        p.jump(900.0, 1000.0, 300.0);
        assert_eq!(p.pos(), 700.0, "按新的上限夹紧");
        assert!(!p.passive());
        p.set_extent(200.0, 300.0);
        p.jump_top();
        assert!(p.passive(), "放得下时把滚轮让给外层");
    }
}
