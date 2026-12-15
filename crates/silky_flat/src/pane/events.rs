//! 事件：平台窗口的事件回到 Rt 里的窗口（Handler），触摸拖动与输入的分发。

use crate::geometry::*;
use crate::input::*;
use crate::platform::{ImeEdit, ImeTarget, PaneEvents};
use crate::*;

use super::*;

/// 平台窗口的事件回到 Rt 里的这个窗口
pub(super) struct Handler {
    pub(super) link: crate::run::Link,
}

impl Handler {
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut Pane, &mut Rt) -> R) -> Option<R> {
        self.link.in_pane(f).ok()
    }
}

impl PaneEvents for Handler {
    fn frame(&mut self) {
        self.with(|w, rt| w.draw(rt));
    }

    fn input(&mut self, event: RawInput) -> bool {
        self.with(|w, rt| w.feed(event.unzoomed(w.zoom), rt)).unwrap_or(false)
    }

    fn touch_holds(&mut self, position: Point<Px>) -> bool {
        self.with(|w, _| w.touch_holds(Point::new(position.x / w.zoom, position.y / w.zoom))).unwrap_or(false)
    }

    fn resize(&mut self, size: Size<Px>, scale: f32) {
        self.with(|w, _| {
            let viewport = Size::new(size.width / w.zoom, size.height / w.zoom);
            let scale = scale * w.zoom;
            let configured = w.renderer.as_mut().is_some_and(|r| r.resize(w.platform.device_size()));
            if !configured && w.viewport == viewport && w.scale == scale { return; }
            w.viewport = viewport;
            w.scale = scale;
            w.pacing = AheadPacing::new();
            w.redraw_all();
        });
    }

    fn active(&mut self, active: bool) {
        self.with(|w, _| {
            if w.active == active { return; }
            w.active = active;
            w.redraw_all();
        });
    }

    fn should_close(&mut self) -> bool {
        self.with(|w, rt| {
            let mut listeners = std::mem::take(&mut w.should_close);
            let mut close = true;
            for l in &mut listeners {
                close &= l(w, rt);
            }
            w.should_close = listeners;
            close
        })
        .unwrap_or(true)
    }

    fn closed(&mut self) {
        self.with(|w, _| {
            w.removed = true;
            w.renderer = None;
        });
    }

    fn with_ime(&mut self, f: &mut dyn FnMut(&mut dyn ImeTarget)) {
        self.with(|w, rt| {
            let zoom = w.zoom;
            w.with_ime(rt, &mut |h| f(&mut Zoomed { h, zoom }));
        });
    }

    fn insets(&mut self, insets: Insets<Px>) {
        self.with(|w, _| {
            if w.insets == insets { return; }
            w.insets = insets;
            w.redraw_all();
        });
    }

    fn surface_changed(&mut self) {
        self.with(|w, _| {
            w.renderer = None;
            w.redraw_all();
        });
    }

    fn theme_changed(&mut self) {
        self.with(|w, _| w.redraw_all());
    }
}

impl Pane {
    /// 触屏上按下要等手势判定（见 gestures.rs），拖动只会变成平移，靠鼠标按下 + 移动的元素收不到。
    /// 第一步看出方向后，若起点在登记过的元素上：结束这次滚动，换成在起点按下、跟着手指移动、抬手时松开。
    /// 返回 true 表示这个事件已经换掉了
    pub(super) fn touch_drag(&mut self, e: &WheelInput, finger: Point<Px>, rt: &mut Rt) -> bool {
        match e.phase {
            TouchPhase::Started => {
                self.touch_pan = TouchPan::Started;
                false
            }
            TouchPhase::Moved => {
                if self.touch_pan == TouchPan::Started {
                    let d = e.delta.in_px(Px(20.0));
                    let drags = self.screen.as_ref().is_some_and(|root| {
                        root.touch_target(e.at, &|drag| drag == TouchDrag::Any || drag == TouchDrag::Horizontal && d.x != Px(0.0), self)
                    });
                    self.touch_pan = if drags { TouchPan::Dragging } else { TouchPan::Scrolling };
                    if drags {
                        let m = e.mods;
                        let at = e.at;
                        self.feed(RawInput::Wheel(WheelInput { phase: TouchPhase::Ended, delta: WheelDelta::Px(Point::default()), finger: None, ..e.clone() }), rt);
                        self.feed(RawInput::PointerMove(PointerMove { at: at, held: None, mods: m }), rt);
                        self.feed(RawInput::PointerDown(PointerDown { button: Button::Left, at: at, mods: m, clicks: 1 }), rt);
                    }
                }
                if self.touch_pan != TouchPan::Dragging {
                    // 只在另一个方向上动了：对滚动来说这一步不存在
                    return e.delta.in_px(Px(20.0)) == Point::default();
                }
                self.feed(RawInput::PointerMove(PointerMove { at: finger, held: Some(Button::Left), mods: e.mods }), rt);
                true
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let dragging = std::mem::take(&mut self.touch_pan) == TouchPan::Dragging;
                if dragging {
                    self.feed(RawInput::PointerUp(PointerUp { button: Button::Left, at: finger, mods: e.mods, clicks: 1 }), rt);
                }
                dragging
            }
        }
    }

    /// 手指按在 p 处：落在按住不放的元素（TouchDrag::Hold）上时，平台把这次手势整个换成鼠标按住（见 TouchReader::hold）
    pub(crate) fn touch_holds(&self, p: Point<Px>) -> bool {
        self.screen.as_ref().is_some_and(|root| root.touch_target(p, &|drag| drag == TouchDrag::Hold, self))
    }

    pub(crate) fn feed(&mut self, event: RawInput, rt: &mut Rt) -> bool {
        if let RawInput::Wheel(e) = &event
            && let Some(finger) = e.finger
            && self.touch_drag(e, finger, rt)
        {
            return true;
        }
        if let Some(p) = event.at() {
            self.pointer = p;
        }
        match &event {
            RawInput::PointerDown(e) => {
                self.pressed_button = Some(e.button);
                self.modifiers = e.mods;
            }
            RawInput::PointerUp(e) => {
                self.pressed_button = None;
                self.modifiers = e.mods;
            }
            RawInput::PointerMove(e) => self.modifiers = e.mods,
            RawInput::Wheel(e) => self.modifiers = e.mods,
            RawInput::Mods(m) => self.modifiers = *m,
            RawInput::PointerLeave(_) => self.pointer = Point::new(Px(-1.0e4), Px(-1.0e4)),
            _ => {}
        }
        let landed = if matches!(event, RawInput::PointerDown(_)) {
            self.land_live(rt)
        } else {
            false
        };
        if event.at().is_some() && !landed {
            // 悬停样式跟着变：只重画问过的表
            if self.rehover() {
                self.request_update();
            }
        }
        self.focus_held = false;
        let mut handled = self.with_root(|root, pane| root.event(&event, pane, rt)).unwrap_or(false);
        if !handled
            && let RawInput::KeyDown(e) = &event
            && let Some(text) = e.chord.text.as_ref().filter(|_| !e.chord.mods.ctrl && !e.chord.mods.meta)
        {
            self.with_ime(rt, &mut |h| {
                h.apply(ImeEdit::Commit { range: None, text });
                handled = true;
            });
            self.ime_dirty |= handled;
        }
        handled
    }

    /// 按下之前，让正在滚动的内容就地落下：画它们的表按此刻的位置重画一遍（不呈现）。监听里常按画的时候记下的位置算
    /// 点在第几行、哪个字上，层挪开之后那些位置都差着一截
    pub(super) fn land_live(&mut self, rt: &mut Rt) -> bool {
        let owners = self.motion.displaced(self.scale);
        if owners.is_empty() || self.drawing || self.renderer.is_none() {
            return false;
        }
        for id in owners {
            self.dirty_owner(id);
        }
        let _clock = crate::frame_clock::enter(self.frame_time);
        self.frame_number += 1;
        self.update_scene(rt);
        self.uploaded = false;
        self.landed = true;
        self.platform.request_frame();
        true
    }
}

/// 输入法从平台那边看输入框：窗口按 zoom 倍放大着（见 Pane::set_zoom），位置在平台的坐标与界面的逻辑像素之间换算
struct Zoomed<'a> {
    h: &'a mut dyn ImeTarget,
    zoom: f32,
}

impl ImeTarget for Zoomed<'_> {
    fn state(&mut self) -> Option<crate::platform::ImeState> {
        self.h.state()
    }
    fn text(&mut self, range: std::ops::Range<usize>) -> Option<(std::ops::Range<usize>, String)> {
        self.h.text(range)
    }
    fn rect_of(&mut self, range: std::ops::Range<usize>) -> Option<Rect<Px>> {
        let z = self.zoom;
        self.h.rect_of(range).map(|r| Rect::new(Point::new(r.x * z, r.y * z), Size::new(r.width * z, r.height * z)))
    }
    fn offset_at(&mut self, point: Point<Px>) -> Option<usize> {
        self.h.offset_at(Point::new(point.x / self.zoom, point.y / self.zoom))
    }
    fn apply(&mut self, edit: ImeEdit<'_>) {
        self.h.apply(edit)
    }
    fn text_key(&mut self) -> Option<(u64, u64, bool)> {
        self.h.text_key()
    }
}
