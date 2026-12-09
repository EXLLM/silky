//! 窗口状态的读写：尺寸与缩放、标题、背景与透明、刷新与重放的请求、每帧回调、关闭。

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::geometry::*;
use crate::input::*;
use crate::typeset::Typesetter;
use crate::*;

use super::*;

impl Pane {
    pub fn scale_factor(&self) -> f32 {
        self.scale
    }

    pub fn view_size(&self) -> Size<Px> {
        self.viewport
    }

    pub fn rect(&self) -> Rect<Px> {
        Rect::new(Point::default(), self.viewport)
    }

    /// 页面缩放的倍数（见 set_zoom）
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// 页面缩放：窗口里的一切按 zoom 倍画（与 Chromium 的页面缩放同一种做法：并进设备像素比）。
    /// scale_factor 变成平台的乘 zoom，view_size 变成平台的除以 zoom，所以界面在更窄、更矮的逻辑视口里重新排版，
    /// 字按放大后的设备像素字号重新栅格化，是清楚的，不是把画好的图放大。输入的位置、输入法的位置在平台与界面之间换算。
    /// 改了的下一帧整个重排重画
    pub fn set_zoom(&mut self, zoom: f32) {
        let zoom = if zoom.is_finite() { zoom.clamp(0.25, 8.0) } else { 1.0 };
        if zoom != self.zoom {
            // 当场换算：在帧里（准备画之前）改的，这一帧就按新的排
            self.zoom = zoom;
            let logical = self.platform.logical_size();
            self.viewport = Size::new(logical.width / zoom, logical.height / zoom);
            self.scale = self.platform.scale_factor() * zoom;
            self.redraw_all();
        }
    }

    /// 缩放途中字形怎么取（见 GlyphZoom）：缩放的一方每帧告诉窗口，落定了设回 Exact
    pub fn set_glyph_zoom(&mut self, g: crate::text::GlyphZoom) {
        if g != self.glyph_zoom {
            self.glyph_zoom = g;
            self.redraw_all();
        }
    }

    pub fn glyph_zoom(&self) -> crate::text::GlyphZoom {
        self.glyph_zoom
    }

    /// 页面缩放途中怎么对齐到设备像素（见 Snap）：缩放的一方每帧告诉窗口，落定了设回 None
    pub fn set_snap(&mut self, s: Option<Snap>) {
        if s != self.snap_by {
            self.snap_by = s;
            self.redraw_all();
        }
    }

    /// 此刻怎么对齐到设备像素：给了的照给的；没给的静止时对齐到此刻的比例，缩放途中不对齐（同 Engine::snap）
    pub fn snap(&self) -> Snap {
        match self.snap_by {
            Some(s) => s,
            None if self.glyph_zoom != crate::text::GlyphZoom::Exact => Snap::FREE,
            None => Snap::grid(self.scale),
        }
    }

    /// 给 Engine::set_snap 的：没给的照字形的取法定
    pub fn snap_by(&self) -> Option<Snap> {
        self.snap_by
    }

    /// 内容的位置还在平滑地挪（页面缩放落定后，重新分行的高度还在用弹簧伸缩）：逐字入场的字暂不因滚出视口复位。
    /// 设的一方每帧告诉窗口，挪完了设回 false
    pub fn set_hold_rewinds(&mut self, on: bool) {
        self.hold_rewinds = on;
    }

    /// 逐字入场的字此刻不因滚出视口复位：页面缩放途中（位置可能是按估计的高度排的，见 table.rs 的 solve_table），或 set_hold_rewinds
    pub fn holds_rewinds(&self) -> bool {
        self.hold_rewinds || !matches!(self.glyph_zoom, crate::text::GlyphZoom::Exact)
    }

    /// 窗口里不被系统界面（状态栏、刘海、导航条、软键盘）挡住的区域
    pub fn visible_rect(&self) -> Rect<Px> {
        let z = self.zoom;
        let i = self.insets.map(|v| *v / z);
        Rect::new(Point::new(i.left, i.top), Size::new((self.viewport.width - i.left - i.right).max(Px(0.0)), (self.viewport.height - i.top - i.bottom).max(Px(0.0))))
    }

    /// 这一帧紧接着上一帧：上一帧画完时就已经要求再画一帧（动画进行中）。为假时这一帧是空闲之后由事件唤醒的，
    /// 与上一帧之间隔多久都不是掉帧。帧率读数只该统计相连的帧
    pub fn frame_chained(&self) -> bool {
        self.chained
    }

    /// 显示器的刷新间隔
    pub fn frame_interval(&self) -> Option<Duration> {
        self.refresh
    }

    /// 窗口背后是否透出来：底色换成全透明，界面画出来的 alpha 交给合成器混合
    pub fn set_transparent(&mut self, on: bool) {
        if self.transparent == on {
            return;
        }
        self.transparent = on;
        self.platform.set_transparent(on);
        if let Some(r) = self.renderer.as_mut() {
            r.set_transparent(on);
        }
        self.redraw_all();
    }

    /// 窗口底色（清屏色，界面没盖住的地方）：换浅色 / 深色外观时跟着换
    pub fn set_background(&mut self, color: Srgba) {
        if self.opaque_clear == color {
            return;
        }
        self.opaque_clear = color;
        self.redraw_all();
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn pointer(&self) -> Point<Px> {
        self.pointer
    }

    pub fn mods(&self) -> Mods {
        self.modifiers
    }

    pub fn typesetter(&self) -> &Arc<Typesetter> {
        &self.typeset
    }

    pub fn set_title(&mut self, title: &str) {
        self.platform.set_title(title);
    }

    /// 下一帧整个重画：所有表都重来。知道变的是什么时不用它（改过世界之后屏逐表比较，只送变了的；request_frame 只重画正在派发的那张表）
    pub fn redraw_all(&mut self) {
        // 已经脏了也再请求一次（平台自己去重）：请求过的那一帧要是没送到（处理器正忙、渲染器没建好），
        // 只在“由净变脏”时请求的话，之后就再也没有人请求，窗口停在最后一帧
        self.full = true;
        self.request_update();
    }

    /// 有表要重画：出一帧
    pub(crate) fn request_update(&mut self) {
        if !self.drawing {
            self.platform.request_frame();
        }
    }

    /// 动画、状态变了：下一帧再画。正在画或正在派发的监听属于哪个表，就只重画它；说不清时整个重画
    pub fn request_frame(&mut self) {
        if let Some(s) = self.surface.as_mut() {
            s.next = true;
        } else if self.dispatching != 0 {
            self.dirty_owner(self.dispatching);
            self.request_update();
        } else {
            self.redraw_all();
        }
    }

    /// 要一帧，但不重画任何表：登记过重放（见 replay_frames）时重放一帧，没登记过时什么也不画。
    /// 只有自定义绘制在变的时候（比如事件只扰动了显卡上的流体）用它
    pub fn request_replay(&mut self) {
        if !self.drawing {
            self.platform.request_frame();
        }
    }

    /// 画面上动的只有自定义绘制时用它代替 request_frame（准备或绘制时调用）：下一帧不重画登记它的表，
    /// 场景交给渲染器再画一遍，tick 负责把新内容换进自定义绘制。视觉小说页面开着的时候人物一直在动，别的东西都没变。
    /// 这期间别处的变化照常只重画相干的表；登记它的表自己重画了，这一次登记随之作废，重画时再登记。
    /// 几处都登记时各自的 tick 都跑，返回 false 的只重画登记它的那个表
    pub fn replay_frames(&mut self, tick: impl FnMut(&mut Rt) -> bool + 'static) {
        self.push_replay(Pace::Every, Box::new(tick));
    }

    /// 同 replay_frames，但隔 every 才重放一帧：动得慢的背景（天空、视频）不用跟着屏幕刷新率走。
    /// 这期间有别的动画在走时照常逐帧画，自定义绘制在 prepare 里自己按时间更新。
    /// 几处都登记时取最短的间隔；已经有逐帧重放的照旧逐帧
    pub fn replay_frames_every(&mut self, every: Duration, tick: impl FnMut(&mut Rt) -> bool + 'static) {
        self.push_replay(Pace::After(every), Box::new(tick));
    }

    /// 之后每出一帧（不管什么原因）调用一次 tick，自己不要帧；返回 false 时登记它的表重画。帧率读数这类跟着帧走的东西用：
    /// 画面上动的是别的表时，登记它的表自己不会重画
    /// tick 的参数：这一帧紧接着上一帧（见 frame_chained）
    pub fn on_each_frame(&mut self, mut tick: impl FnMut(bool, &mut Rt) -> bool + 'static) {
        let chained = self.chained_now.clone();
        self.push_replay(Pace::Ride, Box::new(move |rt| tick(chained.get(), rt)));
    }

    /// 这一张表只需推进自己的动画，之前读取的状态仍有效。
    pub fn only_ticking(&mut self) -> bool {
        self.surface.as_ref().is_some_and(|s| s.ticking)
    }

    /// 正在画的表，之后给 tick 用
    pub fn tick_handle(&mut self) -> TickHandle {
        self.surface.as_ref().map_or(TickHandle(0), |s| s.id)
    }

    /// 那个表下一帧重画，只因为它自己的动画（见 only_ticking）：悬停、按下这类只动画面的
    pub fn tick(&mut self, h: TickHandle) {
        if h.0 != 0 {
            self.surface_ticks.entry(h.0).or_insert(true);
        }
        self.request_update();
    }

    pub(super) fn push_replay(&mut self, pace: Pace, tick: ReplayTick) {
        if let Some(s) = self.surface.as_mut() {
            s.paint.replay[s.stage as usize].push((Rc::new(std::cell::RefCell::new(tick)), pace));
        }
    }

    pub fn on_close_request(&mut self, f: impl FnMut(&mut Pane, &mut Rt) -> bool + 'static) {
        self.should_close.push(Box::new(f));
    }

    /// 本帧画完（进入下一帧之前）运行
    pub fn defer_after_paint(&mut self, f: impl FnOnce(&mut Pane, &mut Rt) + 'static) {
        self.after_paint.push(Box::new(f));
    }
}
