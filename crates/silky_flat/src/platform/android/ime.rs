//! Android 输入法。
//!
//! Java 的 `InputConnection` 将编辑命令交给当前焦点的 [`ImeTarget`]。
//! 输入框自身的文字就是编辑缓冲，两边的索引都使用 UTF-16 码元。
//!
//! 每次编辑都要通过 `InputMethodManager.updateSelection` 同步选区。
//! 应用造成的变化在帧后同步，例如发送消息清空输入框。
//! 如果变化使当前组字失效，像 `TextView.setText` 一样重新开始输入会话。
//!
//! Java 在连接关闭和新会话开始时结束组字（见 [`start_session`]）。
//! 失焦后旧处理器可能已经取不到，下一次开始时也要检查残留的组字状态。

use std::hash::{Hash, Hasher};
use std::ops::Range;

use crate::input::{KeyDown, Chord, Mods, RawInput};
use crate::platform::{CapMode, ImeEdit, ImeTarget, EnterKey, ImeConfig, ImeState};

use super::java::JavaBridge;
use super::platform::java;
use super::pane::WindowInner;

// android.text.InputType
const TYPE_CLASS_TEXT: i32 = 0x1;
const TYPE_TEXT_FLAG_CAP_CHARACTERS: i32 = 0x1000;
const TYPE_TEXT_FLAG_CAP_WORDS: i32 = 0x2000;
const TYPE_TEXT_FLAG_CAP_SENTENCES: i32 = 0x4000;
const TYPE_TEXT_FLAG_AUTO_CORRECT: i32 = 0x8000;
const TYPE_TEXT_FLAG_MULTI_LINE: i32 = 0x20000;
const TYPE_TEXT_FLAG_NO_SUGGESTIONS: i32 = 0x80000;
const TYPE_TEXT_VARIATION_VISIBLE_PASSWORD: i32 = 0x90;

// android.view.inputmethod.EditorInfo
const IME_ACTION_NONE: i32 = 1;
const IME_ACTION_GO: i32 = 2;
const IME_ACTION_SEARCH: i32 = 3;
const IME_ACTION_SEND: i32 = 4;
const IME_ACTION_NEXT: i32 = 5;
const IME_ACTION_DONE: i32 = 6;
const IME_ACTION_PREVIOUS: i32 = 7;
const IME_FLAG_NO_FULLSCREEN: i32 = 0x2000000;
const IME_FLAG_NO_EXTRACT_UI: i32 = 0x10000000;
const IME_FLAG_NO_ENTER_ACTION: i32 = 0x40000000;
const IME_FLAG_NO_PERSONALIZED_LEARNING: i32 = 0x1000000;

// android.R.id context menu actions.
const ID_SELECT_ALL: i32 = 0x0102001f;
const ID_CUT: i32 = 0x01020020;
const ID_COPY: i32 = 0x01020021;
const ID_PASTE: i32 = 0x01020022;

#[derive(Default)]
pub(crate) struct ImeSession {
    /// The focused element accepts text input.
    pub(crate) active: bool,
    batch_depth: u32,
    /// What the input method was last told.
    reported: Option<Snapshot>,
    config: Option<(i32, i32)>,
}

impl ImeSession {
    /// 输入会话开始或结束：输入法知道的状态作废
    pub(crate) fn reset(&mut self) {
        self.reported = None;
        self.batch_depth = 0;
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    selection: Range<usize>,
    composing: Option<Range<usize>>,
    len: usize,
    text_key: Option<(u64, u64, bool)>,
    /// Hash of the text around the selection.
    fingerprint: u64,
}

/// An input method's `(start, end)` as an ordered range within the text.
/// Input methods are third-party apps and may send any offsets.
fn clamped_range(start: i32, end: i32, len: usize) -> Range<usize> {
    let clamp = |offset: i32| (offset.max(0) as usize).min(len);
    let (start, end) = (clamp(start), clamp(end));
    start.min(end)..start.max(end)
}

fn text_len(handler: &mut dyn ImeTarget) -> usize {
    handler.state().map_or(0, |s| s.len)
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
    Snapshot {
        selection,
        composing: state.preedit,
        len,
        text_key,
        fingerprint,
    }
}

fn report(snapshot: &Snapshot) {
    log::debug!("updateSelection({:?}, composing {:?})", snapshot.selection, snapshot.composing);
    let Some(java) = java() else { return };
    let (comp_start, comp_end) = snapshot
        .composing
        .as_ref()
        .map_or((-1, -1), |c| (c.start as i32, c.end as i32));
    java.update_selection(
        snapshot.selection.start as i32,
        snapshot.selection.end as i32,
        comp_start,
        comp_end,
    );
}

/// Tells the input method about the state its own command produced.
fn after_ime_edit(pane: &WindowInner) {
    if pane.ime.borrow().batch_depth > 0 {
        return;
    }
    let Some(Some(current)) = pane.with_ime(|h| h.state().map(|s| snapshot(h, s, None))) else {
        return;
    };
    let mut ime = pane.ime.borrow_mut();
    if ime.reported.as_ref() != Some(&current) {
        report(&current);
    }
    ime.reported = Some(current);
}

/// Called after every frame, outside of silky_flat updates, to forward changes the
/// application made to the focused text.
pub(crate) fn sync_after_frame(pane: &WindowInner) {
    let previous = {
        let ime = pane.ime.borrow();
        if !ime.active || ime.batch_depth > 0 {
            return;
        }
        ime.reported.clone()
    };
    // 切换焦点输入框时会话不断，键盘配置和编辑快照一起取。
    let Some((config, current)) = pane.with_ime(|h| {
        let state = h.state();
        let config = state.as_ref().map_or_else(ImeConfig::default, |s| s.config);
        (config, state.map(|s| snapshot(h, s, previous.as_ref())))
    }) else {
        return;
    };
    apply_configuration(pane, &config);
    let Some(current) = current else { return };
    let mut ime = pane.ime.borrow_mut();
    match &ime.reported {
        Some(previous) if *previous == current => return,
        Some(previous) => {
            let content_changed = previous.len != current.len
                || (previous.selection == current.selection
                    && previous.fingerprint != current.fingerprint);
            let invalidates_input_method = content_changed
                && (previous.composing.is_some() || (current.len == 0 && previous.len > 0));
            if invalidates_input_method {
                log::debug!("restartInput: the application changed the text");
                if let Some(java) = java() {
                    java.restart_input();
                }
            } else {
                report(&current);
            }
        }
        None => report(&current),
    }
    ime.reported = Some(current);
}

pub(crate) fn apply_configuration(pane: &WindowInner, configuration: &ImeConfig) {
    let mut input_type = TYPE_CLASS_TEXT;
    if configuration.multiline {
        input_type |= TYPE_TEXT_FLAG_MULTI_LINE;
    }
    if configuration.correct {
        input_type |= TYPE_TEXT_FLAG_AUTO_CORRECT;
    }
    if !configuration.suggest {
        input_type |= TYPE_TEXT_FLAG_NO_SUGGESTIONS;
    }
    input_type |= match configuration.caps {
        CapMode::Off => 0,
        CapMode::Words => TYPE_TEXT_FLAG_CAP_WORDS,
        CapMode::Sentences => TYPE_TEXT_FLAG_CAP_SENTENCES,
        CapMode::All => TYPE_TEXT_FLAG_CAP_CHARACTERS,
    };
    let action = match configuration.enter {
        EnterKey::Default => IME_ACTION_NONE | IME_FLAG_NO_ENTER_ACTION,
        EnterKey::Done => IME_ACTION_DONE,
        EnterKey::Go => IME_ACTION_GO,
        EnterKey::Next => IME_ACTION_NEXT,
        EnterKey::Search => IME_ACTION_SEARCH,
        EnterKey::Send => IME_ACTION_SEND,
    };
    let mut ime_options = action | IME_FLAG_NO_FULLSCREEN | IME_FLAG_NO_EXTRACT_UI;
    if configuration.secret {
        // 可见密码：输入法不联想、不进个人词库。字段自己决定显示明文还是虚化
        input_type = TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_VISIBLE_PASSWORD | TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        ime_options |= IME_FLAG_NO_PERSONALIZED_LEARNING;
    }
    let config = (input_type, ime_options);
    let mut ime = pane.ime.borrow_mut();
    if ime.config != Some(config) {
        ime.config = Some(config);
        if let Some(java) = java() {
            java.set_input_config(input_type, ime_options);
        }
    }
}

/// `newCursorPosition` from `commitText`/`setComposingText` as an offset into
/// the inserted text: positive values count from its end (1 = just after it),
/// zero and negative ones from its start.
fn cursor_in_inserted(new_cursor_position: i32, inserted_len: usize) -> isize {
    if new_cursor_position > 0 {
        inserted_len as isize + new_cursor_position as isize - 1
    } else {
        new_cursor_position as isize
    }
}

pub(crate) fn commit_text(pane: &WindowInner, text: &str, new_cursor_position: i32) {
    pane.with_ime(|handler| {
        let start = handler.state().map_or(0, |s| s.preedit.clone().unwrap_or_else(|| s.selection()).start);
        handler.apply(ImeEdit::Commit { range: None, text });
        if new_cursor_position != 1 {
            let len = text.encode_utf16().count();
            let offset = cursor_in_inserted(new_cursor_position, len);
            let cursor = (start as isize + offset).clamp(0, text_len(handler) as isize) as usize;
            handler.apply(ImeEdit::Select(cursor..cursor));
        }
    });
    after_ime_edit(pane);
}

pub(crate) fn set_composing_text(pane: &WindowInner, text: &str, new_cursor_position: i32) {
    pane.with_ime(|handler| {
        if text.is_empty() {
            // 删光了组字：清掉组字区（空的预编辑同时结束组字，见 Edit::splice_marked）
            handler.apply(ImeEdit::Preedit { range: None, text: "", cursor: None });
            return;
        }
        let len = text.encode_utf16().count();
        let cursor = cursor_in_inserted(new_cursor_position, len).clamp(0, len as isize) as usize;
        handler.apply(ImeEdit::Preedit { range: None, text, cursor: Some(cursor..cursor) });
        // Only 0 (its start) and 1 (its end) keep the cursor inside the
        // composition; 2 already means one code unit past its end.
        if !(0..=1).contains(&new_cursor_position) {
            // The cursor lands outside the composition.
            if let Some(marked) = handler.state().and_then(|s| s.preedit) {
                let offset = cursor_in_inserted(new_cursor_position, len);
                let cursor = (marked.start as isize + offset).clamp(0, text_len(handler) as isize) as usize;
                handler.apply(ImeEdit::Select(cursor..cursor));
            }
        }
    });
    after_ime_edit(pane);
}

pub(crate) fn set_composing_region(pane: &WindowInner, start: i32, end: i32) {
    pane.with_ime(|handler| {
        let range = clamped_range(start, end, text_len(handler));
        if range.is_empty() {
            handler.apply(ImeEdit::EndPreedit);
            return;
        }
        let selection = handler.state().map(|s| s.selection());
        let Some((range, text)) = handler.text(range.clone()) else {
            return;
        };
        let len = text.encode_utf16().count();
        let relative = selection.clone().map(|sel| {
            sel.start.saturating_sub(range.start).min(len)..sel.end.saturating_sub(range.start).min(len)
        });
        handler.apply(ImeEdit::Preedit { range: Some(range), text: &text, cursor: relative });
        // Marking a region must not move the caret, even when it lies outside it.
        if let Some(selection) = selection {
            handler.apply(ImeEdit::Select(selection));
        }
    });
    after_ime_edit(pane);
}

pub(crate) fn finish_composing_text(pane: &WindowInner) {
    pane.with_ime(|handler| {
        if handler.state().and_then(|s| s.preedit).is_some() {
            handler.apply(ImeEdit::EndPreedit);
        }
    });
    after_ime_edit(pane);
}

pub(crate) fn delete_surrounding_text(pane: &WindowInner, before: i32, after: i32) {
    pane.with_ime(|handler| {
        let Some(selection) = handler.state().map(|s| s.selection()) else {
            return;
        };
        let len = text_len(handler);
        let (before, after) = (before.max(0) as usize, after.max(0) as usize);
        if after > 0 && selection.end < len {
            let end = selection.end.saturating_add(after).min(len);
            handler.apply(ImeEdit::Commit { range: Some(selection.end..end), text: "" });
        }
        let start = selection.start.saturating_sub(before);
        if start < selection.start {
            handler.apply(ImeEdit::Commit { range: Some(start..selection.start), text: "" });
        }
        // Deleting moves the caret to the edit; keep the original selection.
        let shifted = start..start + (selection.end - selection.start);
        handler.apply(ImeEdit::Select(shifted));
    });
    after_ime_edit(pane);
}

pub(crate) fn set_selection(pane: &WindowInner, start: i32, end: i32) {
    pane.with_ime(|handler| {
        // A backward selection (anchor after the cursor) still covers start..end.
        let range = clamped_range(start, end, text_len(handler));
        handler.apply(ImeEdit::Select(range));
    });
    after_ime_edit(pane);
}

pub(crate) fn begin_batch_edit(pane: &WindowInner) {
    let mut ime = pane.ime.borrow_mut();
    ime.batch_depth = ime.batch_depth.saturating_add(1);
}

pub(crate) fn end_batch_edit(pane: &WindowInner) {
    let done = {
        let mut ime = pane.ime.borrow_mut();
        ime.batch_depth = ime.batch_depth.saturating_sub(1);
        ime.batch_depth == 0
    };
    if done {
        after_ime_edit(pane);
    }
}

/// `[selection start, selection end, composing start, composing end, length]`,
/// with -1 for no composition.
fn encode_state(selection: &Range<usize>, composing: Option<&Range<usize>>, len: usize) -> [i32; 5] {
    let (comp_start, comp_end) = composing.map_or((-1, -1), |c| (c.start as i32, c.end as i32));
    [selection.start as i32, selection.end as i32, comp_start, comp_end, len as i32]
}

/// The editor state for the input method's queries (`getTextBeforeCursor`
/// and the like), which arrive several times per keystroke; see
/// [`encode_state`]. `None` without a focused text input.
///
/// Answering a query tells the input method nothing it tracks: it follows the
/// selection through `updateSelection` alone. So this leaves `reported` alone,
/// or a query between an application edit and the next frame would suppress
/// the update that edit needs.
pub(crate) fn state(pane: &WindowInner) -> Option<[i32; 5]> {
    pane
        .with_ime(|handler| {
            let s = handler.state()?;
            let selection = s.selection();
            let len = s.len.min(i32::MAX as usize) as i32;
            Some(encode_state(&selection, s.preedit.as_ref(), len))
        })
        .flatten()
}

/// Starts an input session (`onCreateInputConnection`): a composition left
/// over from the previous session ends, its text kept, and the state returned
/// is the session's initial selection, which the input method now knows.
pub(crate) fn start_session(pane: &WindowInner) -> Option<[i32; 5]> {
    let snapshot = pane
        .with_ime(|handler| {
            let mut state = handler.state()?;
            if state.preedit.is_some() {
                handler.apply(ImeEdit::EndPreedit);
                state = handler.state()?;
            }
            Some(snapshot(handler, state))
        })
        .flatten()?;
    let mut ime = pane.ime.borrow_mut();
    ime.batch_depth = 0;
    ime.reported = Some(snapshot.clone());
    Some(encode_state(&snapshot.selection, snapshot.composing.as_ref(), snapshot.len))
}

/// Hands text input to the shell of a recreated Activity, which starts with
/// it off and the default configuration.
pub(crate) fn activity_recreated(pane: &WindowInner, java: &JavaBridge) {
    let mut ime = pane.ime.borrow_mut();
    ime.reported = None;
    ime.batch_depth = 0;
    if let Some((input_type, ime_options)) = ime.config {
        java.set_input_config(input_type, ime_options);
    }
    if ime.active {
        java.restore_text_input();
    }
}

pub(crate) fn text(pane: &WindowInner, start: i32, end: i32) -> Option<String> {
    pane
        .with_ime(|handler| {
            let range = clamped_range(start, end, text_len(handler));
            handler.text(range).map(|t| t.1)
        })
        .flatten()
}

/// Sends a synthesized key press, as for an input method's action key.
pub(crate) fn press_key(pane: &WindowInner, key: &str, mods: Mods) {
    let chord = Chord {
        mods,
        key: key.to_string(),
        text: None,
    };
    pane.dispatch(RawInput::KeyDown(KeyDown { chord }));
}

pub(crate) fn perform_editor_action(pane: &WindowInner, action: i32) {
    match action {
        IME_ACTION_NEXT => press_key(pane, "tab", Mods::default()),
        IME_ACTION_PREVIOUS => press_key(pane, "tab", Mods::shift()),
        _ => press_key(pane, "enter", Mods::default()),
    }
}

pub(crate) fn perform_context_menu_action(pane: &WindowInner, id: i32) -> bool {
    let key = match id {
        ID_SELECT_ALL => "a",
        ID_CUT => "x",
        ID_COPY => "c",
        ID_PASTE => "v",
        _ => return false,
    };
    press_key(pane, key, Mods::ctrl());
    true
}
