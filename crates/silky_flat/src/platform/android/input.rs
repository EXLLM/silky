//! Android 的触摸、鼠标、按键事件 → 界面的输入。触摸走手势识别（gestures.rs）

use std::time::{Duration, Instant};

use super::keys;
use super::platform::{self, java};
use super::pane::WindowInner;
use crate::geometry::*;
use crate::gestures::TouchAction;
use crate::input::*;

// SilkyView.java 编码的触摸动作
const TOUCH_START: i32 = 0;
const TOUCH_MOVE: i32 = 1;
const TOUCH_END: i32 = 2;
const TOUCH_CANCEL: i32 = 3;

// SilkyView.java 编码的鼠标动作
const MOUSE_DOWN: i32 = 0;
const MOUSE_UP: i32 = 1;
const MOUSE_MOVE: i32 = 2;
const MOUSE_SCROLL: i32 = 3;
const MOUSE_EXIT: i32 = 4;

// MotionEvent.BUTTON_*
const BUTTON_PRIMARY: i32 = 1;
const BUTTON_SECONDARY: i32 = 2;
const BUTTON_TERTIARY: i32 = 4;
const BUTTON_BACK: i32 = 8;
const BUTTON_FORWARD: i32 = 16;

const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(400);
/// 点在输入框外面这么近（逻辑像素，输入框外框的内边距）也算点了输入框
const TAP_SLOP: f32 = 24.0;

/// 触点的时间戳（MotionEvent 的 getEventTime / getHistoricalEventTime，SystemClock.uptimeMillis 的时间轴，就是 CLOCK_MONOTONIC，
/// 换成纳秒）换成 Instant：按此刻两条时间轴的差往回推。一帧里攒下的几个触点各有各的时刻，速度按它们算（见 velocity.rs）；
/// 拿不到、或者离谱（比此刻还晚、早了一秒以上）时用此刻
pub(crate) fn event_instant(nanos: i64) -> Instant {
    let now = Instant::now();
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: ts 是有效的可写 timespec
    if nanos <= 0 || unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return now;
    }
    let age = (ts.tv_sec as i64).saturating_mul(1_000_000_000).saturating_add(ts.tv_nsec as i64).saturating_sub(nanos);
    if !(0..1_000_000_000).contains(&age) {
        return now;
    }
    now.checked_sub(Duration::from_nanos(age as u64)).unwrap_or(now)
}

pub(crate) fn touch(pane: &WindowInner, action: i32, pointer_id: i32, position: Point<Px>, _pressure: f32, at: Instant) -> bool {
    let action = match action {
        TOUCH_START => TouchAction::Down,
        TOUCH_MOVE => TouchAction::Move,
        TOUCH_END => TouchAction::Up,
        TOUCH_CANCEL => TouchAction::Lost,
        _ => return false,
    };
    pane.state.borrow_mut().pointer = position;
    let mut events = pane.gestures.borrow_mut().touch(action, pointer_id as u64, position, at);
    // 按在按住不放的元素上（长按拿起来的按钮）：不等点按 / 长按的判定，此刻就按下
    if action == TouchAction::Down && pane.with_handler(|h| h.touch_holds(position)).unwrap_or(false) {
        events.extend(pane.gestures.borrow_mut().hold(pointer_id as u64));
    }
    let tapped = events.iter().find_map(|e| match e {
        RawInput::PointerUp(PointerUp { button: Button::Left, at: position, .. }) => Some(*position),
        _ => None,
    });
    // 点按之前就聚焦着的输入框的范围：点的是它（或紧挨着的内边距）才算“点了输入框”
    let field = tapped.filter(|_| pane.ime.borrow().active).and_then(|_| pane.with_ime(|h| h.state().map(|s| s.field)).flatten());
    crate::frame_clock::with_input_time(at, || {
        for e in events {
            pane.dispatch(e);
        }
    });
    if let Some(since) = pane.gestures.borrow().pending_since() {
        if let Some(s) = platform::state() {
            s.schedule_long_press(since);
        }
    }
    // 点了一下聚焦着的输入框：用户收起过软键盘的话再弹出来（焦点没变，界面不会再告诉平台）。
    // 只看点在输入框上的：点工具栏按钮、代码块的“下载”这类拦下了按下事件（输入框没失焦）的按钮时，收起的键盘不该又弹出来
    let on_field = tapped.zip(field).is_some_and(|(p, b)| b.grow(Px(TAP_SLOP)).contains(&p));
    if on_field && pane.ime.borrow().active {
        if let Some(java) = java() {
            java.show_soft_keyboard();
        }
    }
    true
}

/// 长按（手势识别合成的右键）落在聚焦着的输入框上：弹出系统的浮动工具栏（剪切 / 复制 / 粘贴 / 全选），
/// 有选区时浮在选区上，没有时浮在手指处。点了的项与输入法的上下文菜单走同一条路（ime::perform_context_menu_action）。
/// 要在界面的更新之外调用（要读输入框）
pub(crate) fn text_menu_after(pane: &WindowInner, events: &[RawInput]) {
    let Some(p) = events.iter().find_map(|e| match e {
        RawInput::PointerDown(PointerDown { button: Button::Right, at: position, .. }) => Some(*position),
        _ => None,
    }) else {
        return;
    };
    if !pane.ime.borrow().active {
        return;
    }
    let found = pane
        .with_ime(|h| {
            let s = h.state()?;
            let sel = Some(s.selection()).filter(|r| !r.is_empty());
            let area = sel.clone().and_then(|r| h.rect_of(r));
            Some((s.field, sel.is_some(), area))
        })
        .flatten();
    let Some((field, selection, area)) = found else { return };
    if !field.grow(Px(TAP_SLOP)).contains(&p) {
        return;
    }
    let area = area.unwrap_or_else(|| Rect::new(Point::new(p.x, p.y - Px(12.0)), Size::new(Px(1.0), Px(24.0))));
    let d = pane.state.borrow().density;
    if let Some(java) = java() {
        java.show_text_menu([f32::from(area.left()) * d, f32::from(area.top()) * d, f32::from(area.right()) * d, f32::from(area.bottom()) * d], selection);
    }
}

fn mouse_button(button: i32) -> Option<Button> {
    match button {
        BUTTON_PRIMARY => Some(Button::Left),
        BUTTON_SECONDARY => Some(Button::Right),
        BUTTON_TERTIARY => Some(Button::Middle),
        BUTTON_BACK => Some(Button::Back),
        BUTTON_FORWARD => Some(Button::Forward),
        _ => None,
    }
}

fn pressed_button(button_state: i32) -> Option<Button> {
    [BUTTON_PRIMARY, BUTTON_SECONDARY, BUTTON_TERTIARY].into_iter().find(|bit| button_state & bit != 0).and_then(mouse_button)
}

/// 接在设备上的鼠标 / 触控板
pub(crate) fn mouse(pane: &WindowInner, action: i32, position: Point<Px>, button: i32, meta_state: i32, scroll: Point<f32>) -> bool {
    let mods = keys::mods_of(meta_state);
    let input = {
        let mut state = pane.state.borrow_mut();
        state.pointer = position;
        state.modifiers = mods;
        match action {
            MOUSE_DOWN => {
                let Some(button) = mouse_button(button) else { return false };
                let now = Instant::now();
                let clicks = match pane.last_click.get() {
                    Some((b, p, at, n)) if b == button && now.duration_since(at) < MULTI_CLICK_INTERVAL && (position - p).magnitude() < 4.0 => n + 1,
                    _ => 1,
                };
                pane.last_click.set(Some((button, position, now, clicks)));
                RawInput::PointerDown(PointerDown { button, at: position, mods, clicks })
            }
            MOUSE_UP => {
                let Some(button) = mouse_button(button) else { return false };
                let clicks = pane.last_click.get().map_or(1, |c| c.3);
                RawInput::PointerUp(PointerUp { button, at: position, mods, clicks })
            }
            MOUSE_MOVE => RawInput::PointerMove(PointerMove { at: position, held: pressed_button(button), mods }),
            // AXIS_VSCROLL 在滚轮朝远离用户的方向转时为正，也就是界面里向上滚的方向
            MOUSE_SCROLL => RawInput::Wheel(WheelInput {
                at: position,
                delta: WheelDelta::Lines(Point::new(-scroll.x, scroll.y)),
                mods,
                phase: TouchPhase::Moved,
                finger: None,
            }),
            MOUSE_EXIT => RawInput::PointerLeave(PointerLeave { at: position }),
            _ => return false,
        }
    };
    pane.dispatch(input);
    true
}

fn is_modifier_key(key_code: i32) -> bool {
    // SHIFT_LEFT/RIGHT、ALT_LEFT/RIGHT、CTRL_LEFT/RIGHT、META_LEFT/RIGHT、CAPS_LOCK、FUNCTION
    matches!(key_code, 57 | 58 | 59 | 60 | 113 | 114 | 117 | 118 | 115 | 119)
}

/// 返回按键是否被处理。没处理的交回 Android，音量等系统按键照常工作。
/// 带字符的按键界面没拦下时由窗口交给输入框（见 Pane::feed）
pub(crate) fn key(pane: &WindowInner, action: i32, key_code: i32, unicode_char: i32, meta_state: i32) -> bool {
    let mods = keys::mods_of(meta_state);
    let changed = std::mem::replace(&mut pane.state.borrow_mut().modifiers, mods) != mods;
    if changed {
        pane.dispatch(RawInput::Mods(mods));
    }
    if is_modifier_key(key_code) {
        return false;
    }
    let Some(chord) = keys::chord_of(key_code, unicode_char, meta_state) else {
        return false;
    };
    if action != 0 {
        return false;
    }
    pane.dispatch(RawInput::KeyDown(KeyDown { chord: chord }))
}

pub(crate) fn logical_point(x: f32, y: f32, density: f32) -> Point<Px> {
    Point::new(Px(x / density), Px(y / density))
}
