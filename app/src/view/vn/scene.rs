//! 一场戏的状态：Vn 本体、每帧的样子（VnFrame）与区域（VnArea）、等待图片的时限。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use silky_flat::*;

use crate::motion::spring::now;
use crate::util::smootherstep;
use crate::view::widgets::drawer::DRAWER_EASE;
use crate::view::widgets::tween::Tween;

use super::*;

/// 视觉小说页面的开合状态
pub(crate) struct Vn {
    pub(super) open: bool,
    /// 帘幕下缘的位置（0 = 收在顶端，1 = 铺满）
    pub(super) curtain: Tween,
    /// 对白框与按钮的入场进度
    pub(super) content: Tween,
    /// 对白框里的那一句（上一帧的结果，消息没变就原样复用）
    pub(super) line: Option<VnLine>,
    /// 输入框那一块的高度（摆放时回写）：输入框换样式的进度跟着帘幕下缘越过它的程度走
    pub(super) input_h: Rc<Cell<f32>>,
    /// 消息区的高度（摆放时回写）与对白框展开期间冻结的值：输入框往上拉伸时消息区逐帧变矮，
    /// 消息列表（帘幕后面看不见）不必跟着逐帧重排，按展开前的高度留着
    pub(super) chat_h: Rc<Cell<f32>>,
    pub(super) chat_freeze: Option<f32>,
    /// 打开了、帘幕还没开始落：背景图还在后台解码（这张图所在的页面没打开过就一直不解码，见 Backdrop），
    /// 先等它做好，否则帘幕落下来的是一整块黑，图过一会儿才浮出来。(推迟多久, 从什么时候开始等)
    pub(super) pending: Option<(f32, Instant)>,
    /// 舞台上滚过的滚轮（见 buttons）
    pub(super) wheels: Rc<Wheels>,
}

/// 帘幕最多等背景图这么久（秒）：再大的图也不让 Ctrl+J 像没反应一样
pub(super) const IMAGE_WAIT: f32 = 1.2;

/// 一帧的进度
#[derive(Clone, Copy, Debug)]
pub(crate) struct VnFrame {
    /// 帘幕（已缓动）
    pub(crate) p: f32,
    /// 对白框与按钮（已缓动）
    pub(crate) content: f32,
}

impl VnFrame {
    /// 底下对话页被推开的距离
    pub(crate) fn push(&self) -> f32 {
        PUSH * self.p
    }

    /// 帘幕下缘投影的强度：落下途中最明显，起落两端淡掉
    pub(super) fn edge(&self) -> f32 {
        EDGE_ALPHA * smootherstep(((1.0 - self.p) * 5.0).min(1.0)) * (self.p * 8.0).min(1.0)
    }

    pub(super) fn dim(&self) -> Hsl {
        hsl(0.0, 0.0, 0.0, PUSH_DIM * self.p)
    }

    /// 背景图此刻的上缘（主界面坐标）：带视差地落下来
    pub(super) fn image_top(&self, h: f32) -> f32 {
        -(1.0 - self.p) * PARALLAX * h
    }

    /// 帘幕盖住输入框那一块的程度：落下时盖过它才换成深色，卷回时一露出来就换回去。
    /// c 为帘幕下缘（主界面坐标），h 为主界面高度，input_h 为输入框那一块的高度
    pub(crate) fn input_cover(&self, c: f32, h: f32, input_h: f32) -> f32 {
        let ih = if input_h > 1.0 { input_h.min(h) } else { INPUT_H_GUESS };
        smootherstep((c - (h - ih)) / ih)
    }
}

/// 帘幕铺在哪：帘幕与背景图按整个窗口算，移动端连状态栏、导航栏、刘海那几条一起盖住。
/// 消息区、输入框两片画在主界面里，这里记下主界面在窗口中的位置，换算成主界面坐标
#[derive(Clone, Copy)]
pub(crate) struct VnArea {
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) main_h: f32,
    pub(super) safe: Insets<Px>,
}

impl VnArea {
    pub(crate) fn new(viewport: Size<Px>, safe: Insets<Px>, main_h: f32) -> Self {
        Self { w: f32::from(viewport.width), h: f32::from(viewport.height), main_h, safe }
    }

    pub(super) fn left(&self) -> f32 {
        f32::from(self.safe.left)
    }

    pub(super) fn top(&self) -> f32 {
        f32::from(self.safe.top)
    }

    /// 帘幕下缘（主界面坐标）。还在状态栏里时为负
    pub(crate) fn curtain(&self, f: VnFrame) -> f32 {
        f.p * self.h - self.top()
    }

    /// 主界面四周让出来的几条（窗口坐标：左、上、宽、高），只有垫在底下的那一面能盖到
    pub(super) fn strips(&self) -> impl Iterator<Item = (f32, f32, f32, f32)> {
        let (l, t) = (self.left(), self.top());
        let (r, b) = (f32::from(self.safe.right), f32::from(self.safe.bottom));
        [(0.0, 0.0, self.w, t), (0.0, self.h - b, self.w, b), (0.0, t, l, self.main_h), (self.w - r, t, r, self.main_h)]
            .into_iter()
            .filter(|s| s.2 > 0.0 && s.3 > 0.0)
    }

    pub(crate) fn has_strips(&self) -> bool {
        self.strips().next().is_some()
    }
}

impl Vn {
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            curtain: Tween::rest(0.0, CURTAIN_EASE),
            content: Tween::rest(0.0, DRAWER_EASE),
            line: None,
            input_h: Rc::default(),
            chat_h: Rc::default(),
            chat_freeze: None,
            wheels: Rc::default(),
            pending: None,
        }
    }

    /// 铺满消息区的测量层
    /// 记下消息区（i 为 0）、输入框那一块（1）多高
    pub(crate) fn gauge(&self, i: usize) -> impl Fn(&silky_flat::Spot) -> bool + 'static {
        let cell = if i == 0 { self.chat_h.clone() } else { self.input_h.clone() };
        move |s| {
            cell.set(f32::from(s.rest.height));
            false
        }
    }

    /// 消息列表此刻该用的高度：对白框展开期间（及收起途中）冻结在展开前的高度，None 为照常铺满消息区
    pub(crate) fn chat_height(&mut self, f: Option<VnFrame>) -> Option<f32> {
        match f.filter(|f| f.content > 0.0) {
            Some(_) => {
                let h = self.chat_h.get();
                (h > 1.0).then(|| *self.chat_freeze.get_or_insert(h))
            }
            None => self.chat_freeze.take().and(None),
        }
    }

    pub(crate) fn input_h(&self) -> f32 {
        self.input_h.get()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// 打开时整体推迟 delay 秒；关闭时先收对白框，帘幕稍后卷回。中途反向从当前位置出发（见 tween.rs）
    pub(crate) fn set_open(&mut self, open: bool, delay: f32) {
        if self.open == open {
            return;
        }
        self.open = open;
        let now = now();
        if open {
            // 帘幕还收在顶上时先等背景图（见 release）；落到一半又打开的接着落
            if self.curtain.value(now) <= 1e-4 {
                self.pending = Some((delay, silky_flat::now()));
                return;
            }
            self.drop_curtain(delay);
        } else if self.pending.take().is_some() {
            // 还在等图就反悔了：帘幕根本没动过
        } else {
            // 对白框还没浮起（落帘途中就反悔）时帘幕立即卷回，不必等它
            let wait = if self.content.value(now) > 0.01 { CONTENT_OUT * 0.5 } else { 0.0 };
            self.content.retarget(0.0, now, CONTENT_OUT, 0.0);
            self.curtain.retarget(0.0, now, CURTAIN_DUR, wait);
        }
    }

    pub(super) fn drop_curtain(&mut self, delay: f32) {
        let now = now();
        self.curtain.retarget(1.0, now, CURTAIN_DUR, delay);
        self.content.retarget(1.0, now, CONTENT_DUR, delay + CONTENT_DELAY);
    }

    /// 还在等背景图时每帧问一次：图做好了（ready）、或者等够了，帘幕开始落。等的这段推迟（delay）照样算，
    /// 从抽屉过来时抽屉收起的那段已经等过了，就不再等。返回是否还在等
    pub(crate) fn release(&mut self, ready: bool) -> bool {
        let Some((delay, since)) = self.pending else { return false;
        };
        let waited = since.elapsed().as_secs_f32();
        if ready || waited >= IMAGE_WAIT {
            self.pending = None;
            self.drop_curtain((delay - waited).max(0.0));
            return false;
        }
        true
    }

    pub(crate) fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn animating(&self) -> bool {
        let now = now();
        !self.curtain.done(now) || !self.content.done(now)
    }

    /// 每帧调用：动画期间请求下一帧。完全收起时返回 None（不绘制）
    pub(crate) fn frame(&mut self, pane: &mut Pane) -> Option<VnFrame> {
        if self.animating() {
            pane.request_frame();
        }
        let now = now();
        let f = VnFrame { p: self.curtain.value(now).clamp(0.0, 1.0), content: self.content.value(now).clamp(0.0, 1.0) };
        (self.open || f.p > 1e-4).then_some(f)
    }
}
