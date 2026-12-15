//! `UITextInput`：视图的文字输入方法（见 view.rs）由焦点输入框的 [`ImeTarget`] 回答。
//! 两边的下标都是 UTF-16 码元，原样传递。
//!
//! 不是 UIKit 自己做的改动都要经它装上的 `UITextInputDelegate` 告诉它；应用改了文字，
//! 靠每帧之后对比快照发现

use std::hash::{Hash, Hasher};
use std::ops::Range;

use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_ui_kit::{
    UIReturnKeyType, UITextAutocapitalizationType, UITextAutocorrectionType, UITextInput, UITextInputDelegate, UITextSpellCheckingType,
};

use super::platform::state;
use super::view::InputTraits;
use super::pane::WindowInner;
use crate::geometry::*;
use crate::input::{KeyDown, Chord, Mods, RawInput};
use crate::platform::{CapMode, ImeEdit, ImeTarget, EnterKey, ImeConfig, ImeState};

#[derive(Default)]
pub(crate) struct TextSession {
    /// 焦点元素接受文字输入
    pub(crate) active: bool,
    /// UIKit 上次看到的样子
    reported: Option<Snapshot>,
    /// 这次会话已按输入框的要求配置过键盘
    configured: bool,
    config: Option<ImeConfig>,
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    selection: Range<usize>,
    marked: Option<Range<usize>>,
    len: usize,
    text_key: Option<(u64, u64, bool)>,
    fingerprint: u64,
}

fn with_handler<R>(f: impl FnOnce(&mut dyn ImeTarget) -> R) -> Option<R> {
    state()?.pane()?.with_ime(f)
}

fn text_len(handler: &mut dyn ImeTarget) -> usize {
    handler.state().map_or(0, |s| s.len)
}

/// UIKit 交回来的范围可能已过时（文字变短了）：夹到文字之内
fn clamp(range: Range<usize>, len: usize) -> Range<usize> {
    range.start.min(len)..range.end.min(len)
}

fn snapshot(handler: &mut dyn ImeTarget, state: ImeState, previous: Option<&Snapshot>) -> Snapshot {
    let selection = state.selection();
    let len = state.len;
    let text_key = handler.text_key();
    let fingerprint = match previous {
        Some(prev) if text_key.is_some() && prev.text_key == text_key && prev.selection == selection => prev.fingerprint,
        _ => {
            let start = selection.start.saturating_sub(64);
            let end = selection.end.saturating_add(64).min(len).max(start);
            let around = handler.text(start..end).map(|t| t.1).unwrap_or_default();
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (start, around).hash(&mut hasher);
            hasher.finish()
        }
    };
    Snapshot { selection, marked: state.preedit, len, text_key, fingerprint }
}

/// 记下 UIKit 发起的改动之后的状态，免得再回报给它
fn acknowledge() {
    let Some(pane) = state().and_then(|state| state.pane()) else {
        return;
    };
    let current = pane.with_ime(|h| h.state().map(|s| snapshot(h, s, None))).flatten();
    pane.text.borrow_mut().reported = current;
}

pub(crate) fn len() -> usize {
    with_handler(text_len).unwrap_or(0)
}

pub(crate) fn has_text() -> bool {
    len() > 0
}

pub(crate) fn text(range: Range<usize>) -> Option<String> {
    with_handler(|handler| {
        let range = clamp(range, text_len(handler));
        handler.text(range).map(|t| t.1)
    })
    .flatten()
}

pub(crate) fn selection() -> Option<Range<usize>> {
    with_handler(|handler| handler.state().map(|s| s.selection())).flatten()
}

pub(crate) fn marked_range() -> Option<Range<usize>> {
    with_handler(|handler| handler.state().and_then(|s| s.preedit)).flatten()
}

pub(crate) fn replace(range: Range<usize>, text: &str) {
    with_handler(|handler| {
        let range = clamp(range, text_len(handler));
        handler.apply(ImeEdit::Commit { range: Some(range), text });
    });
    acknowledge();
}

pub(crate) fn set_selection(range: Range<usize>) {
    with_handler(|handler| {
        let range = clamp(range, text_len(handler));
        handler.apply(ImeEdit::Select(range));
    });
    acknowledge();
}

pub(crate) fn set_marked_text(text: &str, selected: Range<usize>) {
    with_handler(|handler| {
        if text.is_empty() {
            // 删光了组字：清掉组字区（空的预编辑同时结束组字，见 Edit::splice_marked）
            handler.apply(ImeEdit::Preedit { range: None, text: "", cursor: None });
        } else {
            // 相对组字文字；UIKit 用 NSNotFound 表示“没有”
            let selected = clamp(selected, text.encode_utf16().count());
            handler.apply(ImeEdit::Preedit { range: None, text, cursor: Some(selected) });
        }
    });
    acknowledge();
}

pub(crate) fn unmark() {
    with_handler(|handler| handler.apply(ImeEdit::EndPreedit));
    acknowledge();
}

/// 发一次合成的按键；返回界面是否处理了
fn press_key(key: &str) -> bool {
    let Some(pane) = state().and_then(|state| state.pane()) else {
        return false;
    };
    let chord = Chord { mods: Mods::default(), key: key.to_string(), text: None };
    pane.dispatch(RawInput::KeyDown(KeyDown { chord }))
}

/// `insertText:`。软键盘的回车以换行送来：与桌面一样先当回车键交给界面
pub(crate) fn insert_text(text: &str) {
    if text == "\n" && marked_range().is_none() && press_key("enter") {
        acknowledge();
        return;
    }
    with_handler(|handler| handler.apply(ImeEdit::Commit { range: None, text }));
    acknowledge();
}

/// `deleteBackward`：先当退格键交给界面，界面不处理再直接删文字
pub(crate) fn delete_backward() {
    if marked_range().is_none() && press_key("backspace") {
        acknowledge();
        return;
    }
    with_handler(|handler| {
        let Some(selection) = handler.state().map(|s| s.selection()) else {
            return;
        };
        if selection.start < selection.end {
            handler.apply(ImeEdit::Commit { range: Some(selection), text: "" });
            return;
        }
        if selection.start == 0 {
            return;
        }
        // 删一个码位，代理对不拆开
        let start = selection.start.saturating_sub(2);
        let before = handler.text(start..selection.start).map(|t| t.1).unwrap_or_default();
        // 输入框可能把范围扩到整个字符，最后一个字可能比光标前取到的长
        let units = before.chars().next_back().map_or(1, char::len_utf16);
        handler.apply(ImeEdit::Commit { range: Some(selection.start.saturating_sub(units)..selection.start), text: "" });
    });
    acknowledge();
}

pub(crate) fn rect_for_range(range: Range<usize>) -> CGRect {
    match with_handler(|handler| handler.rect_of(range)).flatten() {
        Some(b) => CGRect {
            origin: CGPoint { x: f32::from(b.x) as f64, y: f32::from(b.y) as f64 },
            size: CGSize { width: f32::from(b.width) as f64, height: f32::from(b.height) as f64 },
        },
        None => CGRect::default(),
    }
}

pub(crate) fn index_for_point(position: CGPoint) -> Option<usize> {
    let position = Point::new(Px(position.x as f32), Px(position.y as f32));
    with_handler(|handler| handler.offset_at(position)).flatten()
}

/// 让视图（弹出键盘）或视图控制器（收起键盘）当第一响应者。放到主队列的下一轮：
/// 当第一响应者会让 UIKit 立刻查询文字输入，而在界面的更新里拿不到输入框
pub(crate) fn request_keyboard(show: bool) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let Some(state) = state() else { return };
        if show {
            if let Some(view) = state.view() {
                if !view.isFirstResponder() {
                    view.becomeFirstResponder();
                }
            }
        } else if let Some(controller) = state.view_controller() {
            controller.becomeFirstResponder();
        }
    });
}

/// 输入框聚焦 / 失焦（画帧途中调用：只记下状态，键盘的弹出收起放到下一轮）
pub(crate) fn set_active(pane: &WindowInner, active: bool) {
    {
        let mut text = pane.text.borrow_mut();
        if text.active == active {
            return;
        }
        text.active = active;
        text.reported = None;
        text.configured = false;
    }
    request_keyboard(active);
}

pub(crate) fn apply_configuration(pane: &WindowInner, configuration: &ImeConfig) {
    {
        let mut text = pane.text.borrow_mut();
        if text.config.as_ref() == Some(configuration) {
            return;
        }
        text.config = Some(*configuration);
    }
    let traits = InputTraits {
        autocorrection: if configuration.correct { UITextAutocorrectionType::Yes } else { UITextAutocorrectionType::No },
        autocapitalization: match configuration.caps {
            CapMode::Off => UITextAutocapitalizationType::None,
            CapMode::Words => UITextAutocapitalizationType::Words,
            CapMode::Sentences => UITextAutocapitalizationType::Sentences,
            CapMode::All => UITextAutocapitalizationType::AllCharacters,
        },
        spell_checking: if configuration.suggest { UITextSpellCheckingType::Yes } else { UITextSpellCheckingType::No },
        return_key: match configuration.enter {
            EnterKey::Default => UIReturnKeyType::Default,
            EnterKey::Done => UIReturnKeyType::Done,
            EnterKey::Go => UIReturnKeyType::Go,
            EnterKey::Next => UIReturnKeyType::Next,
            EnterKey::Search => UIReturnKeyType::Search,
            EnterKey::Send => UIReturnKeyType::Send,
        },
    };
    let Some(view) = state().and_then(|state| state.view()) else {
        return;
    };
    view.set_traits(traits);
    // 键盘接上时读取特性；已经接上了就让它重新读
    dispatch2::DispatchQueue::main().exec_async(|| {
        if let Some(view) = state().and_then(|state| state.view()) {
            if view.isFirstResponder() {
                view.reloadInputViews();
            }
        }
    });
}

/// 每帧之后调用（不在界面的更新里）
pub(crate) fn sync_after_frame(pane: &WindowInner) {
    let previous = {
        let text = pane.text.borrow();
        if !text.active {
            return;
        }
        text.reported.clone()
    };
    let Some((config, current)) = pane.with_ime(|h| {
        let state = h.state();
        let config = state.as_ref().map_or_else(ImeConfig::default, |s| s.config);
        (config, state.map(|s| snapshot(h, s, previous.as_ref())))
    }) else {
        return;
    };
    // 新的输入会话：按输入框的配置准备键盘。
    if !pane.text.borrow().configured {
        pane.text.borrow_mut().configured = true;
        apply_configuration(pane, &config);
    }
    let Some(current) = current else {
        return;
    };
    if previous.as_ref() == Some(&current) {
        return;
    }
    pane.text.borrow_mut().reported = Some(current.clone());
    let Some(previous) = previous else {
        return;
    };
    let Some(view) = state().and_then(|state| state.view()) else {
        return;
    };
    let Some(delegate) = view.current_input_delegate() else {
        return;
    };
    let text_input = ProtocolObject::<dyn UITextInput>::from_ref(&*view);
    let content_changed = previous.len != current.len || (previous.selection == current.selection && previous.fingerprint != current.fingerprint);
    if content_changed {
        delegate.textWillChange(Some(text_input));
        delegate.textDidChange(Some(text_input));
    } else {
        delegate.selectionWillChange(Some(text_input));
        delegate.selectionDidChange(Some(text_input));
    }
}
