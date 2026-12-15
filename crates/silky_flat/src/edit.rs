//! 文字的编辑模型：光标、选区、撤销、组字、字素与词的边界。不管显示

use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{Mods, Point};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::strs::{grapheme_prefix, precut, sanitize_text};

/// 一次最多写多少字节，没另外设的话
pub const DEFAULT_INPUT_BYTES: usize = 16 * 1024;
const UNDO_LIMIT: usize = 64;
const HISTORY_BYTES: usize = 4 * 1024 * 1024;
const UNDO_MERGE_WINDOW: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EditKind {
    Typing,
    Deleting,
    Compose,
    Other,
}

struct UndoRecord {
    // 以原文替换当前区间。双端缓冲让连续退格和向前删除都能摊销常数时间追加。
    range: Range<usize>,
    text: VecDeque<u8>,
    cursor: usize,
    anchor: usize,
}

#[inline]
fn utf16_len(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| (b as i8) >= -0x40).count()
        + bytes.iter().filter(|&&b| b >= 0xF0).count()
}

pub struct Edit {
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
    pub desired_x: Option<f32>,
    pub preedit: Option<Range<usize>>,
    utf_cache: Cell<(usize, usize)>,
    utf_total: Cell<Option<usize>>,
    pub text_version: u64,
    /// 普通输入的字节上限；编辑回复时 max_bytes 可临时改用消息上限
    default_max_bytes: usize,
    /// 只限制之后的编辑，不截断已经载入的文本
    max_bytes: usize,
    undo_stack: VecDeque<UndoRecord>,
    redo_stack: VecDeque<UndoRecord>,
    last_edit: Option<(EditKind, usize, Instant)>,
    composing: bool,
    /// 认得出是哪一个：引擎按它留显示状态、认焦点
    id: u64,
    /// 几行的：收换行、折行显示
    lines: bool,
    /// 密文：显示时虚化，不给复制，输入法读到的是圆点
    secret: bool,
    /// 密文此刻显示明文
    reveal: bool,
    /// 应用已经知道的文本版本（见 take_news）
    told: u64,
    /// 程序写过几次、整段写出过几次（见 put、stream）
    settled: u32,
    streamed: u32,
    /// 键入、输入法上屏过几次
    typed: u32,
    /// 只能看：能选、能复制，改不了
    fixed: bool,
    /// 复制过几次（见 copy_out），最近一次是哪一段
    copies: u32,
    copied: Range<usize>,
}

/// 排好的几行：上下移动光标要问
pub trait Rows {
    fn line_height(&self) -> f32;
    /// 字节位置在哪（y 为那一行的顶）
    fn place(&self, at: usize) -> Option<Point<f32>>;
    /// 离这一点最近的字节位置
    fn index(&self, p: Point<f32>) -> usize;
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// 粘贴进单行：换行与制表符折成空格，首尾空白去掉
pub fn single_line(s: &str) -> String {
    flatten_line(s.trim())
}

/// 键入与输入法上屏的文字：只把换行、制表符等控制字符折成空格，不去首尾空白。
/// 空格键本身就是一段 " "，按粘贴那样修剪就成了空串：打不出空格，有选区时还会把选区删掉
pub fn flatten_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// 输入法写回的 new_text 正好是 text 这一段的圆点时换回原文；别的内容原样
pub fn unmasked<'a>(text: &'a str, range: &Range<usize>, new_text: &'a str) -> &'a str {
    match text.get(range.clone()) {
        Some(old) if !old.is_empty() && new_text.chars().all(|c| c == '•') && new_text.chars().count() == old.encode_utf16().count() => old,
        _ => new_text,
    }
}

impl Default for Edit {
    fn default() -> Self {
        Self::new()
    }
}

impl Edit {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            anchor: 0,
            desired_x: None,
            preedit: None,
            utf_cache: Cell::new((0, 0)),
            utf_total: Cell::new(None),
            text_version: 0,
            default_max_bytes: DEFAULT_INPUT_BYTES,
            max_bytes: DEFAULT_INPUT_BYTES,
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            last_edit: None,
            composing: false,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            lines: false,
            secret: false,
            reveal: false,
            told: 0,
            settled: 0,
            streamed: 0,
            typed: 0,
            fixed: false,
            copies: 0,
            copied: 0..0,
        }
    }

    /// 一行：先写好 text
    pub fn line(text: &str) -> Self {
        let mut e = Self::new();
        e.put(text);
        e
    }

    /// 几行的
    pub fn lines() -> Self {
        Self { lines: true, ..Self::new() }
    }

    /// 几行只能看的，头一次显示时逐字入场
    pub fn viewer(text: &str) -> Self {
        let mut e = Self { fixed: true, ..Self::lines() };
        e.max_bytes = text.len();
        e.reset_to(text);
        e.told = e.text_version;
        e
    }

    /// 一行密文
    pub fn secret(text: &str) -> Self {
        Self { secret: true, ..Self::line(text) }
    }

    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn is_secret(&self) -> bool {
        self.secret
    }
    pub fn revealed(&self) -> bool {
        self.reveal
    }
    /// 正虚化着
    pub fn masked(&self) -> bool {
        self.secret && !self.reveal
    }
    pub fn toggle_reveal(&mut self) {
        self.reveal = !self.reveal;
    }
    pub(crate) fn is_fixed(&self) -> bool {
        self.fixed
    }
    /// 拿走选中的字（没选中时全部）去复制，显示上那一段变色
    pub fn copy_out(&mut self) -> &str {
        let r = self.selection_range().filter(|r| !r.is_empty()).unwrap_or(0..self.text.len());
        self.copies = self.copies.wrapping_add(1);
        self.copied = r.clone();
        self.text.get(r).unwrap_or_default()
    }
    pub(crate) fn copies(&self) -> (u32, &Range<usize>) {
        (self.copies, &self.copied)
    }
    pub(crate) fn many(&self) -> bool {
        self.lines
    }
    /// 键入、输入法上屏过几次（删除、粘贴不算）
    pub fn typed(&self) -> u32 {
        self.typed
    }
    pub(crate) fn count_typed(&mut self) {
        self.typed = self.typed.wrapping_add(1);
    }
    pub(crate) fn settled(&self) -> u32 {
        self.settled
    }
    pub(crate) fn streamed(&self) -> u32 {
        self.streamed
    }

    fn tidy<'a>(&self, s: &'a str) -> std::borrow::Cow<'a, str> {
        if self.lines || (s.trim() == s && !s.chars().any(char::is_control)) {
            std::borrow::Cow::Borrowed(s)
        } else {
            std::borrow::Cow::Owned(single_line(s))
        }
    }

    /// 发出去：取走内容（首尾空白去掉），不播放退场
    pub fn send(&mut self) -> String {
        let out = self.take();
        self.told = self.text_version;
        self.settled = self.settled.wrapping_add(1);
        out
    }

    /// 程序写入一行（载入设置）：直接以落定的样子出现，不算应用不知道的变化。换行与控制字符折成空格。真变了返回 true
    pub fn put(&mut self, s: &str) -> bool {
        let s = self.tidy(s);
        let changed = self.text != s;
        if changed {
            self.reset_to(&s);
            self.told = self.text_version;
            self.settled = self.settled.wrapping_add(1);
        }
        changed
    }

    /// 程序写入，整段用打字特效自左向右错峰写出
    pub fn stream(&mut self, s: &str) -> bool {
        let s = self.tidy(s);
        let changed = self.text != s;
        if changed {
            self.reset_to(&s);
            self.told = self.text_version;
            self.streamed = self.streamed.wrapping_add(1);
        }
        changed
    }

    /// 有没有应用还不知道的变化，问过就算知道了。组字途中不问（拼音不是内容）：组字结束时一起算，
    /// 不管它是上屏、原样结束还是随失焦结束
    pub(crate) fn take_news(&mut self) -> bool {
        std::mem::replace(&mut self.told, self.text_version) != self.text_version
    }

    #[inline]
    fn break_undo_merge(&mut self) {
        if !self.composing {
            self.last_edit = None;
        }
    }

    fn invalidate_text(&mut self, from: usize) {
        self.utf_total.set(None);
        if self.utf_cache.get().0 > from {
            self.utf_cache.set((0, 0));
        }
        self.text_version = self.text_version.wrapping_add(1);
    }

    fn record_undo(&mut self, kind: EditKind, start: usize, end: usize, inserted: usize, now: Instant) {
        self.redo_stack.clear();
        let recent =
            |k: EditKind, t: Instant| k == kind && now.duration_since(t) < UNDO_MERGE_WINDOW;
        let mergeable = match kind {
            EditKind::Other => false,
            EditKind::Compose => matches!(self.last_edit, Some((EditKind::Compose, _, _))),
            EditKind::Typing => {
                !self.has_selection()
                    && self
                        .last_edit
                        .is_some_and(|(k, pos, t)| recent(k, t) && pos == start)
            }
            EditKind::Deleting => {
                !self.has_selection()
                    && self
                        .last_edit
                        .is_some_and(|(k, pos, t)| recent(k, t) && (pos == end || pos == start))
            }
        };
        if mergeable && let Some(prev) = self.undo_stack.back_mut() {
            // 新旧编辑范围的并集。IME 也可以把预编辑区扩展到原范围外。
            let left = start.min(prev.range.start);
            let right = end.max(prev.range.end);
            for &byte in self.text.as_bytes()[left..prev.range.start].iter().rev() {
                prev.text.push_front(byte);
            }
            prev.text.extend(&self.text.as_bytes()[prev.range.end..right]);
            prev.range = left..right - (end - start) + inserted;
        } else {
            self.undo_stack.push_back(UndoRecord {
                range: start..start + inserted,
                text: self.text.as_bytes()[start..end].to_vec().into(),
                cursor: self.cursor,
                anchor: self.anchor,
            });
        }
        Self::trim_history(&mut self.undo_stack);
    }

    // 始终允许撤销最近一次操作，即使它本身超过预算。
    fn trim_history(stack: &mut VecDeque<UndoRecord>) {
        let mut bytes = 0;
        let keep = stack.iter().rev().take(UNDO_LIMIT).take_while(|r| {
            bytes += r.text.capacity();
            bytes <= HISTORY_BYTES
        }).count().max(1);
        stack.drain(..stack.len().saturating_sub(keep));
    }

    pub fn undo(&mut self) -> bool {
        if self.composing {
            return false;
        }
        while let Some(mut prev) = self.undo_stack.pop_back() {
            if self.text.as_bytes().get(prev.range.clone()) == Some(prev.text.make_contiguous()) {
                continue;
            }
            let Some(inverse) = self.restore(prev) else { return false };
            self.redo_stack.push_back(inverse);
            Self::trim_history(&mut self.redo_stack);
            return true;
        }
        false
    }

    pub fn redo(&mut self) -> bool {
        if self.composing {
            return false;
        }
        let Some(next) = self.redo_stack.pop_back() else { return false };
        let Some(inverse) = self.restore(next) else { return false };
        self.undo_stack.push_back(inverse);
        Self::trim_history(&mut self.undo_stack);
        true
    }

    fn restore(&mut self, mut r: UndoRecord) -> Option<UndoRecord> {
        let start = r.range.start;
        let inverse = UndoRecord {
            range: start..start + r.text.len(),
            text: self.text.get(r.range.clone())?.as_bytes().to_vec().into(),
            cursor: self.cursor,
            anchor: self.anchor,
        };
        self.text.replace_range(r.range, std::str::from_utf8(r.text.make_contiguous()).ok()?);
        self.cursor = r.cursor.min(self.text.len());
        self.anchor = r.anchor.min(self.text.len());
        self.preedit = None;
        self.composing = false;
        self.desired_x = None;
        self.last_edit = None;
        self.invalidate_text(start);
        Some(inverse)
    }

    fn prev_grapheme(&self, at: usize) -> usize {
        let at = self.text.floor_char_boundary(at);
        GraphemeCursor::new(at, self.text.len(), true)
            .prev_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    fn next_grapheme(&self, at: usize) -> usize {
        let at = self.text.floor_char_boundary(at);
        GraphemeCursor::new(at, self.text.len(), true)
            .next_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(self.text.len())
    }

    pub fn snap_grapheme(&self, at: usize) -> usize {
        let text = self.text.as_str();
        let at = text.floor_char_boundary(at);
        if at == 0 || at >= text.len() {
            return at;
        }
        let mut cur = GraphemeCursor::new(at, text.len(), true);
        if matches!(cur.is_boundary(text, 0), Ok(true)) {
            return at;
        }
        let prev = cur.prev_boundary(text, 0).ok().flatten().unwrap_or(0);
        cur.set_cursor(at);
        let next = cur
            .next_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(text.len());
        if at - prev <= next - at {
            prev
        } else {
            next
        }
    }

    #[inline]
    pub fn set_cursor(&mut self, cursor: usize, extend: bool) {
        self.break_undo_merge();
        let c = self.snap_grapheme(cursor);
        self.cursor = c;
        if !extend {
            self.anchor = c;
        }
        self.desired_x = None;
    }

    #[inline]
    pub fn set_selection_chars(&mut self, anchor: usize, cursor: usize) {
        self.break_undo_merge();
        self.anchor = self.snap_grapheme(anchor);
        self.cursor = self.snap_grapheme(cursor);
        self.desired_x = None;
    }

    #[inline]
    pub fn selection_range(&self) -> Option<Range<usize>> {
        (self.cursor != self.anchor)
            .then(|| self.cursor.min(self.anchor)..self.cursor.max(self.anchor))
    }

    #[inline]
    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    #[inline]
    fn collapse_selection(&mut self) {
        self.anchor = self.cursor;
    }

    pub fn select_all(&mut self) {
        if self.composing {
            return;
        }
        self.last_edit = None;
        self.anchor = 0;
        self.cursor = self.text.len();
        self.desired_x = None;
    }

    #[inline]
    fn utf_anchor(&self) -> (usize, usize) {
        let (c8, c16) = self.utf_cache.get();
        if self.text.is_char_boundary(c8) {
            (c8, c16)
        } else {
            (0, 0)
        }
    }

    pub fn byte_at_utf16(&self, t16: usize) -> usize {
        let text = self.text.as_str();
        let b = text.as_bytes();
        let (c8, c16) = self.utf_anchor();

        let (mut u8o, mut u16c);
        if t16 < c16 && c16 - t16 <= t16 {
            u8o = c8;
            u16c = c16;
            let ascii = b[..u8o]
                .iter()
                .rev()
                .take(c16 - t16)
                .take_while(|x| x.is_ascii())
                .count();
            u8o -= ascii;
            u16c -= ascii;
            for ch in text[..u8o].chars().rev() {
                if u16c <= t16 {
                    break;
                }
                u16c -= ch.len_utf16();
                u8o -= ch.len_utf8();
            }
        } else {
            (u8o, u16c) = if t16 >= c16 { (c8, c16) } else { (0, 0) };
            let ascii = b[u8o..]
                .iter()
                .take(t16.saturating_sub(u16c))
                .take_while(|x| x.is_ascii())
                .count();
            u8o += ascii;
            u16c += ascii;
            for ch in text[u8o..].chars() {
                let w = ch.len_utf16();
                if u16c + w > t16 {
                    break;
                }
                u16c += w;
                u8o += ch.len_utf8();
            }
        }

        self.utf_cache.set((u8o, u16c));
        u8o
    }

    pub fn utf16_at(&self, t8: usize) -> usize {
        let t8 = self.text.floor_char_boundary(t8);
        if t8 == self.text.len() && let Some(total) = self.utf_total.get() {
            return total;
        }
        let (c8, c16) = self.utf_anchor();
        let b = self.text.as_bytes();

        let u16o = if t8 >= c8 {
            c16 + utf16_len(&b[c8..t8])
        } else if c8 - t8 <= t8 {
            c16.saturating_sub(utf16_len(&b[t8..c8]))
        } else {
            utf16_len(&b[..t8])
        };

        if t8 == self.text.len() {
            self.utf_total.set(Some(u16o));
        } else {
            self.utf_cache.set((t8, u16o));
        }
        u16o
    }

    pub fn utf16_span(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_at(r.start)..self.utf16_at(r.end)
    }

    pub fn byte_span(&self, r: &Range<usize>) -> Range<usize> {
        self.byte_at_utf16(r.start)..self.byte_at_utf16(r.end)
    }

    /// 输入法要写入的范围（字节）：它自己指定的（UTF-16），否则是预编辑区、选区，都没有时是光标处
    pub fn ime_target(&self, r: Option<Range<usize>>) -> Range<usize> {
        r.map(|x| self.byte_span(&x))
            .or_else(|| self.preedit.clone())
            .or_else(|| self.selection_range())
            .unwrap_or(self.cursor..self.cursor)
    }

    pub fn splice(&mut self, r: Range<usize>, s: &str) -> Range<usize> {
        let raw_start = r.start.min(r.end);
        let raw_end = r.start.max(r.end);
        let start = self.text.floor_char_boundary(raw_start);
        let end = self.text.floor_char_boundary(raw_end).max(start);
        let budget = self.max_bytes.saturating_sub(self.text.len() - (end - start));

        let (s, _) = precut(s, budget);
        let normalized = sanitize_text(s, false);
        let slice = if normalized.len() > budget {
            grapheme_prefix(&normalized, budget)
        } else {
            &normalized
        };

        if &self.text[start..end] == slice {
            return start..end;
        }

        let single_grapheme = if slice.is_ascii() {
            slice.len() == 1 && slice != "\n" && slice != "\r"
        } else {
            !slice.chars().any(|c| c == '\n' || c == '\r')
                && slice.graphemes(true).nth(1).is_none()
        };

        let kind = if self.composing {
            EditKind::Compose
        } else if slice.is_empty() {
            EditKind::Deleting
        } else if start == end && single_grapheme && !slice.starts_with(char::is_whitespace) {
            EditKind::Typing
        } else {
            EditKind::Other
        };

        let now = Instant::now();
        self.record_undo(kind, start, end, slice.len(), now);
        let total = self.utf_total.get().map(|n| n - utf16_len(&self.text.as_bytes()[start..end]) + utf16_len(slice.as_bytes()));

        self.text.replace_range(start..end, slice);
        let new_end = start + slice.len();
        self.last_edit = Some((kind, new_end, now));
        self.invalidate_text(start);
        self.utf_total.set(total);
        start..new_end
    }

    /// IME 预编辑写入：进入组合态，整段组合的所有中间态（拼音、候选切换）合并为同一个撤销步。
    /// 预编辑被清空（Esc 取消组合、删光拼音）即视为组合结束：并非所有平台都会随后调用
    /// ImeEdit::EndPreedit，若仍停留在组合态，撤销 / 重做 / 全选会一直被拒绝，直到下一次组合提交
    pub fn splice_marked(&mut self, r: Range<usize>, s: &str) -> Range<usize> {
        if !self.composing {
            self.composing = true;
            self.last_edit = None;
        }
        let w = self.splice(r, s);
        if w.is_empty() {
            self.unmark();
        } else {
            self.preedit = Some(w.clone());
        }
        w
    }

    /// 结束组合（提交或放弃）：退出组合态，并切断与下一段输入的撤销合并
    pub fn unmark(&mut self) {
        self.preedit = None;
        if std::mem::take(&mut self.composing) {
            self.last_edit = None;
        }
    }

    #[inline]
    pub fn finish_edit(&mut self, cursor: usize) {
        let c = self.snap_grapheme(cursor);
        self.cursor = c;
        self.anchor = c;
        self.desired_x = None;
        self.unmark();
    }

    pub fn insert(&mut self, s: &str) {
        let r = self.selection_range().unwrap_or(self.cursor..self.cursor);
        let w = self.splice(r, s);
        self.finish_edit(w.end);
    }

    /// UAX#29 WB3a 换行符后必断词，仅扫描当前行，扫描量由 O(前缀长度) 降为 O(行长)
    fn prev_word(&self, at: usize) -> usize {
        let at = self.text.floor_char_boundary(at);
        let head = &self.text[..at];
        let content_end = head.trim_end().len();
        let line_start = head[..content_end].rfind('\n').map_or(0, |i| i + 1);
        head[line_start..]
            .split_word_bound_indices()
            .rev()
            .find(|(_, w)| !w.trim().is_empty())
            .map_or(0, |(i, _)| line_start + i)
    }

    /// UAX#29 WB3b 换行符前必断词，仅扫描到当前行尾
    fn next_word(&self, at: usize) -> usize {
        let at = self.text.floor_char_boundary(at);
        let tail = &self.text[at..];
        let lead_ws = tail.len() - tail.trim_start().len();
        let line_end = tail[lead_ws..]
            .find('\n')
            .map_or(tail.len(), |i| lead_ws + i);
        tail[..line_end]
            .split_word_bound_indices()
            .find(|(_, w)| !w.trim().is_empty())
            .map_or(self.text.len(), |(i, w)| at + i + w.len())
    }

    fn line_bounds_at(&self, at: usize) -> (usize, usize) {
        let at = self.text.floor_char_boundary(at);
        let start = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = self.text[at..].find('\n').map_or(self.text.len(), |i| at + i);
        (start, end)
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some(r) = self.selection_range() else {
            return false;
        };
        let start = r.start;
        self.splice(r, "");
        self.finish_edit(start);
        self.last_edit = None;
        true
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        let c = self.text.floor_char_boundary(self.cursor);
        if c == 0 {
            return;
        }
        let p = self.prev_grapheme(c);
        self.splice(p..c, "");
        self.finish_edit(p);
    }

    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        let c = self.text.floor_char_boundary(self.cursor);
        let n = self.next_grapheme(c);
        if n == c {
            return;
        }
        self.splice(c..n, "");
        self.finish_edit(c);
    }

    pub fn delete_to_line_start(&mut self) {
        if self.delete_selection() {
            return;
        }
        let (s, _) = self.line_bounds_at(self.cursor);
        if self.cursor > s {
            self.splice(s..self.cursor, "");
            self.finish_edit(s);
        }
    }

    pub fn delete_word_left(&mut self) {
        if self.delete_selection() {
            return;
        }
        let p = self.prev_word(self.cursor);
        if p < self.cursor {
            self.splice(p..self.cursor, "");
            self.finish_edit(p);
        }
    }

    pub fn delete_word_right(&mut self) {
        if self.delete_selection() {
            return;
        }
        let n = self.next_word(self.cursor);
        if n > self.cursor {
            let c = self.cursor;
            self.splice(c..n, "");
            self.finish_edit(c);
        }
    }

    fn move_with(
        &mut self,
        extend: bool,
        collapse_to_end: bool,
        f: impl Fn(&Self, usize) -> usize,
        from_sel: bool,
    ) {
        self.break_undo_merge();
        self.desired_x = None;
        if extend {
            self.cursor = f(self, self.cursor);
            return;
        }
        if let Some(r) = self.selection_range() {
            let edge = if collapse_to_end { r.end } else { r.start };
            self.cursor = if from_sel { f(self, edge) } else { edge };
        } else {
            self.cursor = f(self, self.cursor);
        }
        self.collapse_selection();
    }

    pub fn move_left(&mut self, extend: bool) {
        self.move_with(extend, false, Self::prev_grapheme, false);
    }
    pub fn move_right(&mut self, extend: bool) {
        self.move_with(extend, true, Self::next_grapheme, false);
    }
    pub fn move_word_left(&mut self, extend: bool) {
        self.move_with(extend, false, Self::prev_word, true);
    }
    pub fn move_word_right(&mut self, extend: bool) {
        self.move_with(extend, true, Self::next_word, true);
    }

    pub fn move_vertical(&mut self, dir: i8, extend: bool, rows: Option<&dyn Rows>) {
        self.break_undo_merge();
        if !extend {
            if let Some(r) = self.selection_range() {
                self.cursor = if dir < 0 { r.start } else { r.end };
                self.collapse_selection();
            }
        }

        if let Some(rows) = rows {
            let lh = rows.line_height();
            if let Some(pos) = rows.place(self.cursor) {
                let x = self.desired_x.unwrap_or(pos.x);
                self.desired_x = Some(x);
                let y = if dir < 0 { pos.y - lh * 0.5 } else { pos.y + lh * 1.5 };
                let new_byte = rows.index(Point::new(x, y)).min(self.text.len());
                self.cursor = self.snap_grapheme(new_byte);
                if !extend {
                    self.collapse_selection();
                }
                return;
            }
        }

        self.desired_x = None;

        fn col_offset(line: &str, col: usize) -> usize {
            line.grapheme_indices(true)
                .nth(col)
                .map_or(line.len(), |(i, _)| i)
        }

        let cur = self.text.floor_char_boundary(self.cursor);
        let (cur_start, cur_end) = self.line_bounds_at(cur);
        let cur_col = self.text[cur_start..cur].graphemes(true).count();
        self.cursor = if dir < 0 {
            if cur_start == 0 {
                0
            } else {
                let (prev_start, prev_end) = self.line_bounds_at(cur_start - 1);
                prev_start + col_offset(&self.text[prev_start..prev_end], cur_col)
            }
        } else if cur_end >= self.text.len() {
            self.text.len()
        } else {
            let (next_start, next_end) = self.line_bounds_at(cur_end + 1);
            next_start + col_offset(&self.text[next_start..next_end], cur_col)
        };
        if !extend {
            self.collapse_selection();
        }
    }

    #[inline]
    fn jump_to(&mut self, pos: usize, extend: bool) {
        self.break_undo_merge();
        self.desired_x = None;
        self.cursor = pos;
        if !extend {
            self.collapse_selection();
        }
    }

    pub fn home(&mut self, extend: bool) {
        let p = self.line_bounds_at(self.cursor).0;
        self.jump_to(p, extend);
    }

    pub fn end(&mut self, extend: bool) {
        let p = self.line_bounds_at(self.cursor).1;
        self.jump_to(p, extend);
    }

    pub fn home_doc(&mut self, extend: bool) {
        self.jump_to(0, extend);
    }

    pub fn end_doc(&mut self, extend: bool) {
        let p = self.text.len();
        self.jump_to(p, extend);
    }

    /// 聊天输入框与设置里的单行框共用的按键：删除、左右移动、全选、撤销重做。返回这个键是否归这里管
    pub fn edit_key(&mut self, key: &str, m: &Mods) -> bool {
        let macos = cfg!(target_os = "macos");
        let cmd = if macos { m.meta } else { m.ctrl };
        let word = if macos { m.alt } else { cmd };
        let shift = m.shift;
        match key {
            "backspace" if macos && cmd => self.delete_to_line_start(),
            "backspace" if word => self.delete_word_left(),
            "backspace" => self.backspace(),
            "delete" if word => self.delete_word_right(),
            "delete" => self.delete(),
            "left" if macos && cmd => self.home(shift),
            "right" if macos && cmd => self.end(shift),
            "left" if word => self.move_word_left(shift),
            "right" if word => self.move_word_right(shift),
            "left" => self.move_left(shift),
            "right" => self.move_right(shift),
            "a" if cmd => self.select_all(),
            "z" if cmd && shift => {
                self.redo();
            }
            "y" if cmd && !macos => {
                self.redo();
            }
            "z" if cmd => {
                self.undo();
            }
            _ => return false,
        }
        true
    }

    /// 换一个字节上限（不小于 DEFAULT_INPUT_BYTES）。只影响之后的编辑，已有的文本不截断
    pub fn set_max_bytes(&mut self, n: usize) {
        self.max_bytes = n.max(self.default_max_bytes);
    }

    /// 设置独立的默认上限与当前上限。编辑回复时当前上限可放宽，普通输入时两者相同；
    /// 上限至少 1 字节，避免配置成 0 后一个字也打不进去
    pub fn set_limits(&mut self, default_bytes: usize, current_bytes: usize) {
        self.default_max_bytes = default_bytes.max(1);
        self.max_bytes = current_bytes.max(self.default_max_bytes);
    }

    /// 以程序方式整体替换内容（如载入设置），光标移到末尾，撤销历史清空
    pub fn reset_to(&mut self, s: &str) {
        self.clear();
        self.text.push_str(s);
        self.cursor = self.text.len();
        self.anchor = self.cursor;
        self.invalidate_text(0);
    }

    pub fn take(&mut self) -> String {
        let out = self.text.trim().to_owned();
        self.clear();
        self.invalidate_text(0);
        out
    }

    /// 清空文本与光标、组字、撤销历史
    fn clear(&mut self) {
        self.cursor = 0;
        self.anchor = 0;
        self.preedit = None;
        self.composing = false;
        self.desired_x = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit = None;
        self.text.clear();
        if self.text.capacity() > 4096 {
            self.text.shrink_to(1024);
        }
    }
}
#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn merged_deletes_and_expanding_preedit_round_trip() {
        let mut e = Edit::new();
        e.reset_to("a中😀bc");
        e.set_cursor(8, false);
        e.backspace();
        e.delete();
        e.backspace();
        assert_eq!(e.text, "ac");
        assert!(e.undo());
        assert_eq!((&*e.text, e.cursor), ("a中😀bc", 8));
        assert!(e.redo());
        assert_eq!(e.text, "ac");
        e.splice_marked(1..1, "xy");
        e.splice_marked(0..4, "测试");
        e.unmark();
        assert!(e.undo());
        assert_eq!(e.text, "ac");
        assert!(e.redo());
        assert_eq!(e.text, "测试");
    }

    #[test]
    fn sparse_edits_keep_only_deltas_and_preserve_utf16_offsets() {
        let mut e = Edit::new();
        assert_eq!(e.undo_stack.capacity() + e.redo_stack.capacity() + e.text.capacity(), 0);
        e.set_max_bytes(300_000);
        e.reset_to(&"中".repeat(80_000));
        for _ in 0..UNDO_LIMIT {
            e.set_cursor(3, false);
            e.insert("😀");
            assert_eq!(e.utf16_at(3), 1);
            assert_eq!(e.utf16_at(e.text.len()), e.text.encode_utf16().count());
        }
        assert_eq!(e.undo_stack.iter().map(|r| r.text.capacity()).sum::<usize>(), 0);
        for _ in 0..UNDO_LIMIT {
            assert!(e.undo());
        }
        assert_eq!(e.utf16_at(e.text.len()), 80_000);
        assert!(!e.undo());
    }
}
