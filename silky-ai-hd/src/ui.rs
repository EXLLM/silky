//! UI 侧文本缓冲：增量 UTF-8 校验、行索引（含超长行软折行）与渲染节拍驱动。

use std::str;

use crate::{
    pump::MAX_RESPONSE_BYTES,
    spsc::{BytesConsumer, RING_CAP},
    sse::truncate_chars,
};

/// UI 缓冲自身的上限（纵深防御：不依赖生产端是否守规矩）。留出少量余量给前缀提示等非 SSE 输出。
pub const DEFAULT_MAX_TEXT_BYTES: usize = MAX_RESPONSE_BYTES + (64 << 10);
/// 行索引条目上限。每条 4 字节，上限对应 8MB 索引。
pub const DEFAULT_MAX_LINES: usize = 1 << 21;
// 行偏移以 u32 存储：原先 `Vec<usize>` 遇到全是换行符的输出时，索引体积是文本的 8 倍（32MB 文本 → 256MB 索引）。
const _: () = assert!(DEFAULT_MAX_TEXT_BYTES < u32::MAX as usize);

const MAX_TAIL_CHUNK: usize = 2048;

#[inline(always)]
fn is_soft_break(c: u8) -> bool {
    matches!(
        c,
        b' ' | b'\t' | b',' | b'.' | b';' | b'?' | b'!' | b')' | b']'
    )
}

#[inline(always)]
fn is_cjk_break(s: &[u8]) -> bool {
    matches!(
        s,
        [0xEF, 0xBC, 0x8C | 0x9B | 0x81 | 0x9F | 0x9A | 0x89] | [0xE3, 0x80, 0x81 | 0x82]
    )
}

#[inline]
fn soft_break_end(win: &[u8]) -> Option<usize> {
    let mut i = win.len();
    while i > 0 {
        i -= 1;
        let c = win[i];
        if c < 0x80 {
            if is_soft_break(c) {
                return Some(i + 1);
            }
        } else if i >= 2 && is_cjk_break(&win[i - 2..=i]) {
            return Some(i + 1);
        }
    }
    None
}

#[inline]
fn soft_split(text: &[u8], seg: usize) -> usize {
    let len = text.len();
    if seg >= len {
        return len;
    }
    let limit = (seg + MAX_TAIL_CHUNK).min(len);
    let lo = seg + (limit - seg) / 2;
    if lo < limit
        && let Some(o) = soft_break_end(&text[lo..limit])
    {
        return lo + o;
    }
    let mut s = limit;
    while s < len && (text[s] & 0xC0) == 0x80 {
        s += 1;
    }
    s
}

/// 为 `text[from..]` 追加行起点。达到 `max_lines` 时停止并返回 false。
fn index_lines(text: &[u8], starts: &mut Vec<u32>, from: usize, max_lines: usize) -> bool {
    let push = |starts: &mut Vec<u32>, at: usize| {
        if starts.len() >= max_lines {
            return false;
        }
        debug_assert!(at <= u32::MAX as usize);
        starts.push(at as u32);
        true
    };
    let len = text.len();
    let mut seg = starts.last().map_or(0, |&s| s as usize);
    let mut p = from.min(len);
    loop {
        let nl = memchr::memchr(b'\n', &text[p..]).map(|k| p + k);
        let end = nl.unwrap_or(len);
        while end.saturating_sub(seg) > MAX_TAIL_CHUNK {
            let split = soft_split(text, seg);
            if split >= end || split <= seg {
                break;
            }
            if !push(starts, split) {
                return false;
            }
            seg = split;
        }
        match nl {
            Some(i) => {
                seg = i + 1;
                if !push(starts, seg) {
                    return false;
                }
                p = seg;
            }
            None => return true,
        }
    }
}

fn append_validated(
    text: &mut String,
    pending_utf8: &mut [u8; 4],
    pending_len: &mut usize,
    mut bytes: &[u8],
) {
    while !bytes.is_empty() {
        match str::from_utf8(bytes) {
            Ok(valid) => {
                text.push_str(valid);
                return;
            }
            Err(error) => {
                let valid_len = error.valid_up_to();
                if valid_len > 0 {
                    // SAFETY: valid_up_to 之前的字节已被校验为合法 UTF-8。
                    unsafe {
                        text.push_str(str::from_utf8_unchecked(&bytes[..valid_len]));
                    }
                    bytes = &bytes[valid_len..];
                }

                match error.error_len() {
                    Some(invalid_len) => {
                        text.push('\u{FFFD}');
                        bytes = &bytes[invalid_len..];
                    }
                    None => {
                        debug_assert!(bytes.len() <= 3);
                        pending_utf8[..bytes.len()].copy_from_slice(bytes);
                        *pending_len = bytes.len();
                        return;
                    }
                }
            }
        }
    }
}

pub fn append_bytes(
    text: &mut String,
    pending_utf8: &mut [u8; 4],
    pending_len: &mut usize,
    mut bytes: &[u8],
) {
    while *pending_len != 0 && !bytes.is_empty() {
        let n = *pending_len;
        let mut small = [0u8; 4];
        small[..n].copy_from_slice(&pending_utf8[..n]);
        small[n] = bytes[0];

        *pending_len = 0;
        append_validated(text, pending_utf8, pending_len, &small[..n + 1]);
        bytes = &bytes[1..];
    }

    if *pending_len == 0 && !bytes.is_empty() {
        append_validated(text, pending_utf8, pending_len, bytes);
    }
}

pub struct ChatBuffer {
    consumer: Option<BytesConsumer>,
    text: String,
    starts: Vec<u32>,
    pending_utf8: [u8; 4],
    pending_len: usize,
    error: Option<String>,
    is_done: bool,
    revision: u64,
    max_text: usize,
    max_lines: usize,
}

impl Default for ChatBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatBuffer {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_TEXT_BYTES, DEFAULT_MAX_LINES)
    }

    pub fn with_limits(max_text: usize, max_lines: usize) -> Self {
        assert!(max_text < u32::MAX as usize, "max_text 必须小于 u32::MAX");
        assert!(max_lines >= 1, "max_lines 至少为 1");
        Self {
            consumer: None,
            text: String::with_capacity(RING_CAP),
            starts: vec![0],
            pending_utf8: [0; 4],
            pending_len: 0,
            error: None,
            is_done: false,
            revision: 0,
            max_text,
            max_lines,
        }
    }

    pub fn attach(&mut self, cons: BytesConsumer) {
        self.consumer = Some(cons);
        self.text.clear();
        self.starts.clear();
        self.starts.push(0);
        self.pending_len = 0;
        self.error = None;
        self.is_done = false;
        self.revision += 1;
    }

    #[inline]
    pub fn is_done(&self) -> bool {
        self.is_done || self.consumer.is_none()
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[inline]
    pub fn completed_line_count(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    pub fn get_line(&self, idx: usize) -> Option<&str> {
        let s = *self.starts.get(idx)? as usize;
        let mut e = self
            .starts
            .get(idx + 1)
            .map_or(self.text.len(), |&e| e as usize);
        let bytes = self.text.as_bytes();
        if e > s && bytes[e - 1] == b'\n' {
            e -= 1;
        }
        if e > s && bytes[e - 1] == b'\r' {
            e -= 1;
        }
        Some(&self.text[s..e])
    }

    #[inline]
    pub fn line(&self, idx: usize) -> &str {
        self.get_line(idx).unwrap_or("")
    }

    #[inline]
    pub fn tail_line(&self) -> &str {
        self.line(self.starts.len().saturating_sub(1))
    }

    #[inline]
    pub fn is_idle(&self) -> bool {
        self.consumer.as_ref().is_some_and(BytesConsumer::is_idle)
    }

    pub fn on_vsync_tick(&mut self) -> bool {
        if self.is_done {
            return false;
        }
        let Some(cons) = self.consumer.as_mut() else {
            return false;
        };

        cons.disarm_wake();
        let old_len = self.text.len();
        let (text, pending_utf8, pending_len) = (
            &mut self.text,
            &mut self.pending_utf8,
            &mut self.pending_len,
        );
        let fin = cons.with_readable(|a, b, fin| {
            append_bytes(text, pending_utf8, pending_len, a);
            append_bytes(text, pending_utf8, pending_len, b);
            (a.len() + b.len(), fin)
        });
        if fin && self.pending_len != 0 {
            self.pending_len = 0;
            self.text.push('\u{FFFD}');
        }

        // 单帧最多追加 RING_CAP 字节（非法字节替换为 U+FFFD 时至多 3 倍），越限后立即截回。
        let mut overflow = false;
        if self.text.len() > self.max_text {
            let keep = truncate_chars(&self.text, self.max_text).len();
            self.text.truncate(keep);
            self.pending_len = 0;
            overflow = true;
        }
        let grew = self.text.len() != old_len;
        if grew
            && !index_lines(
                self.text.as_bytes(),
                &mut self.starts,
                old_len,
                self.max_lines,
            )
        {
            overflow = true;
        }

        if overflow {
            self.error = Some(format!(
                "响应超出 UI 缓冲上限（{} 字节 / {} 行），已停止接收",
                self.max_text, self.max_lines
            ));
        } else if fin && let Some(e) = cons.take_error() {
            self.error = Some(e.to_owned());
        }
        let ended = fin || overflow;
        if ended {
            self.is_done = true;
            // 释放消费端：生产端随即看到 consumer_alive() == false 并停止推流。
            self.consumer = None;
        }

        let changed = ended || grew;
        if changed {
            self.revision += 1;
        }
        changed
    }

    #[inline]
    pub fn arm_wake_if_idle(&mut self) -> bool {
        self.consumer.as_mut().is_some_and(|c| c.arm_wake())
    }

    #[inline]
    pub fn disarm_wake(&self) {
        if let Some(c) = self.consumer.as_ref() {
            c.disarm_wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spsc::byte_spsc_channel;

    #[test]
    fn utf8_incomplete_held_and_completed() {
        let (mut prod, cons) = byte_spsc_channel(|| {});
        let mut ui = ChatBuffer::new();
        ui.attach(cons);
        assert_eq!(prod.write(&[0xF0, 0x9F]), 2);
        prod.publish();
        assert!(!ui.on_vsync_tick());
        assert!(ui.is_idle());
        assert_eq!(prod.write(&[0xA4, 0x97]), 2);
        prod.finish();
        assert!(ui.on_vsync_tick());
        assert_eq!(ui.text(), "\u{1F917}");
    }

    #[test]
    fn producer_error_surfaces_in_ui() {
        let (mut p, cons) = byte_spsc_channel(|| {});
        let mut ui = ChatBuffer::new();
        ui.attach(cons);
        let _ = p.write(b"half");
        drop(p);
        assert!(ui.on_vsync_tick());
        assert!(ui.is_done());
        assert_eq!(ui.text(), "half");
        assert!(ui.error().is_some());
    }

    #[test]
    fn soft_split_cjk_keeps_char_boundary() {
        let s: String = "极速，管道，测试。".repeat(200);
        let mut starts = vec![0u32];
        assert!(index_lines(s.as_bytes(), &mut starts, 0, usize::MAX));
        assert!(starts.len() > 1, "应触发软分行");
        for &st in &starts {
            assert!(
                s.is_char_boundary(st as usize),
                "软分行点 {st} 不是字符边界"
            );
        }
    }

    #[test]
    fn lines_split_and_strip_crlf() {
        let (mut p, cons) = byte_spsc_channel(|| {});
        let mut ui = ChatBuffer::new();
        ui.attach(cons);
        let _ = p.write(b"one\r\ntwo\nthr");
        p.finish();
        assert!(ui.on_vsync_tick());
        assert_eq!(ui.completed_line_count(), 2);
        assert_eq!(
            (ui.line(0), ui.line(1), ui.tail_line()),
            ("one", "two", "thr")
        );
        assert!(ui.error().is_none());
    }

    #[test]
    fn text_limit_stops_stream_and_releases_producer() {
        let (mut p, cons) = byte_spsc_channel(|| {});
        let mut ui = ChatBuffer::with_limits(10, 1000);
        ui.attach(cons);
        let _ = p.write("abcdefgh中文".as_bytes());
        p.publish();
        assert!(ui.on_vsync_tick());
        assert!(ui.is_done());
        assert_eq!(ui.text(), "abcdefgh", "截断须落在字符边界上");
        assert!(ui.error().is_some_and(|e| e.contains("上限")));
        assert!(!p.consumer_alive(), "超限后应释放消费端以通知生产端停止");
    }

    #[test]
    fn line_limit_bounds_index_memory() {
        let (mut p, cons) = byte_spsc_channel(|| {});
        let mut ui = ChatBuffer::with_limits(1 << 20, 100);
        ui.attach(cons);
        let _ = p.write(&[b'\n'; 1000]);
        p.publish();
        assert!(ui.on_vsync_tick());
        assert!(ui.is_done());
        assert!(ui.completed_line_count() < 100);
        assert!(ui.error().is_some());
    }
}
