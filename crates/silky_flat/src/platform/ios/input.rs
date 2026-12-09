//! UIKit 的触摸与硬件键盘按键换成界面的输入事件

use std::time::Instant;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_foundation::NSSet;
use objc2_ui_kit::{UIEvent, UIKey, UIKeyModifierFlags, UIPress, UITouch, UIView};

use super::platform::state;
use super::text_input;
use super::view::SilkyView;
use super::pane::request_frame;
use crate::geometry::*;
use crate::gestures::TouchAction;
use crate::input::{KeyDown, Chord, Mods, Button, PointerUp, RawInput};

fn location(touch: &UITouch, view: &UIView) -> Point<Px> {
    let location = touch.locationInView(Some(view));
    Point::new(Px(location.x as f32), Px(location.y as f32))
}

/// 触点交给手势识别（点击、滚动、长按），识别出的鼠标 / 滚轮事件再交给界面
pub(crate) fn touches(view: &SilkyView, touches: &NSSet<UITouch>, _event: Option<&UIEvent>, action: TouchAction) {
    let Some(pane) = state().and_then(|state| state.pane()) else {
        return;
    };
    let now = Instant::now();
    let mut tapped = false;
    for touch in touches.iter() {
        let id = Retained::as_ptr(&touch) as u64;
        let position = location(&touch, view);
        pane.state.borrow_mut().pointer = position;
        let mut events = pane.gestures.borrow_mut().touch(action, id, position, now);
        // 按在按住不放的元素上（长按拿起来的按钮）：不等点按 / 长按的判定，此刻就按下
        if action == TouchAction::Down && pane.with_handler(|h| h.touch_holds(position)).unwrap_or(false) {
            events.extend(pane.gestures.borrow_mut().hold(id));
        }
        tapped |= events.iter().any(|e| matches!(e, RawInput::PointerUp(PointerUp { button: Button::Left, .. })));
        for e in events {
            pane.dispatch(e);
        }
    }
    // 手指按着没动：等长按，每帧检查一次
    if pane.gestures.borrow().pending_since().is_some() {
        request_frame();
    }
    // 点了一下聚焦着的输入框：用户收起过键盘的话再弹出来（焦点没变，界面不会再告诉平台）
    if tapped && pane.text.borrow().active {
        text_input::request_keyboard(true);
    }
}

fn mods_of(flags: UIKeyModifierFlags) -> Mods {
    Mods {
        ctrl: flags.contains(UIKeyModifierFlags::Control),
        alt: flags.contains(UIKeyModifierFlags::Alternate),
        shift: flags.contains(UIKeyModifierFlags::Shift),
        meta: flags.contains(UIKeyModifierFlags::Command),
        fn_key: false,
    }
}

/// 按键的名字，由 USB HID 用途码得出
fn key_name(hid_usage: isize) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
    const FUNCTION_KEYS: [&str; 12] = ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12"];
    Some(match hid_usage {
        0x04..=0x1d => LETTERS[(hid_usage - 0x04) as usize],
        0x1e..=0x27 => DIGITS[(hid_usage - 0x1e) as usize],
        0x3a..=0x45 => FUNCTION_KEYS[(hid_usage - 0x3a) as usize],
        0x28 | 0x58 => "enter",
        0x29 => "escape",
        0x2a => "backspace",
        0x2b => "tab",
        0x2c => "space",
        0x2d => "-",
        0x2e => "=",
        0x2f => "[",
        0x30 => "]",
        0x31 => "\\",
        0x33 => ";",
        0x34 => "'",
        0x35 => "`",
        0x36 => ",",
        0x37 => ".",
        0x38 => "/",
        0x49 => "insert",
        0x4a => "home",
        0x4b => "pageup",
        0x4c => "delete",
        0x4d => "end",
        0x4e => "pagedown",
        0x4f => "right",
        0x50 => "left",
        0x51 => "down",
        0x52 => "up",
        _ => return None,
    })
}

fn is_modifier(hid_usage: isize) -> bool {
    (0xe0..=0xe7).contains(&hid_usage) || hid_usage == 0x39
}

fn chord_of(key: &UIKey) -> Option<Chord> {
    let mods = mods_of(key.modifierFlags());
    let hid_usage = key.keyCode().0;
    let typed = key.characters().to_string();
    let key_name = match key_name(hid_usage) {
        Some(name) => name.to_string(),
        None => {
            let unmodified = key.charactersIgnoringModifiers().to_string().to_lowercase();
            if unmodified.is_empty() {
                return None;
            }
            unmodified
        }
    };
    let text = match key_name.as_str() {
        "enter" => Some("\n".to_string()),
        "tab" => Some("\t".to_string()),
        "space" => Some(" ".to_string()),
        _ => Some(typed).filter(|t| !t.is_empty() && !t.chars().any(char::is_control)),
    }
    .filter(|_| !mods.ctrl && !mods.meta);
    Some(Chord { mods, key: key_name, text })
}

/// 转发硬件键盘的按键。返回界面是否全部处理了；没处理的交回 UIKit，
/// 可打印的键与输入法组字由它经文字输入协议送来
pub(crate) fn presses(mtm: MainThreadMarker, presses: &NSSet<UIPress>, down: bool) -> bool {
    let Some(pane) = state().and_then(|state| state.pane()) else {
        return false;
    };
    // 组字期间键盘归输入法
    if text_input::marked_range().is_some() {
        return false;
    }
    let mut consumed = true;
    for press in presses.iter() {
        let Some(key) = press.key(mtm) else {
            consumed = false;
            continue;
        };
        let mods = mods_of(key.modifierFlags());
        let changed = std::mem::replace(&mut pane.state.borrow_mut().modifiers, mods) != mods;
        if changed {
            pane.dispatch(RawInput::Mods(mods));
        }
        if is_modifier(key.keyCode().0) {
            consumed = false;
            continue;
        }
        let Some(chord) = chord_of(&key) else {
            consumed = false;
            continue;
        };
        // 输入框聚焦时，可打印的字符交给 UIKit 走文字输入（与软键盘同一条路，输入法组字也从这里开始），
        // 界面只处理快捷键与功能键。没有输入框时全部交给界面（比如空格翻页）
        let typing = pane.text.borrow().active;
        if down && typing && chord.text.is_some() && !matches!(chord.key.as_str(), "enter" | "tab") {
            consumed = false;
            continue;
        }
        let handled = if down {
            pane.dispatch(RawInput::KeyDown(KeyDown { chord }))
        } else {
            false
        };
        consumed &= handled;
    }
    consumed
}
