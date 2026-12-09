//! SSE（text/event-stream）增量解码与 OpenAI 兼容聊天事件解析。

use std::{borrow::Cow, fmt, marker::PhantomData};

use anyhow::{Context, bail};

use crate::dialect::{CallDelta, Dialect, Wire};
use serde::{
    Deserialize, Deserializer,
    de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor},
};

const MAX_SSE_LINE: usize = 1 << 20;
const MAX_SSE_EVENT: usize = 1 << 20;
const MAX_UPSTREAM_ERR_MSG: usize = 512;

/// serde 只对“裸” `Cow<'a, str>` 字段做借用优化，`Option<Cow<'a, str>>` 即便标了
/// `#[serde(borrow)]` 也总是 `Cow::Owned`，导致每个 token 一次堆分配。这里手动实现零拷贝借用：
/// 无转义时借用输入缓冲区，含转义时才分配。
fn opt_cow_str<'de: 'a, 'a, D: Deserializer<'de>>(d: D) -> Result<Option<Cow<'a, str>>, D::Error> {
    struct V<'a>(PhantomData<&'a ()>);
    impl<'de: 'a, 'a> Visitor<'de> for V<'a> {
        type Value = Option<Cow<'a, str>>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("字符串或 null")
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            d.deserialize_str(self)
        }
        fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Borrowed(v)))
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v.to_owned())))
        }
        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v)))
        }
    }
    d.deserialize_option(V(PhantomData))
}

/// 同 `opt_cow_str`，但值不是字符串（对象、数组、数字等）时当作缺失而不是报错：
/// 用于各家含义不统一的扩展字段，不能因为它让整条流失败。
fn lenient_cow_str<'de: 'a, 'a, D: Deserializer<'de>>(d: D) -> Result<Option<Cow<'a, str>>, D::Error> {
    struct V<'a>(PhantomData<&'a ()>);
    impl<'de: 'a, 'a> Visitor<'de> for V<'a> {
        type Value = Option<Cow<'a, str>>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("任意 JSON 值")
        }
        fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Borrowed(v)))
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v.to_owned())))
        }
        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v)))
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    d.deserialize_any(V(PhantomData))
}

/// 正文字段：多数是字符串；Mistral 的思考模型给的是分块数组（`thinking` 块与 `text` 块），见 `dispatch`
enum Content<'a> {
    Text(Cow<'a, str>),
    Chunks(Vec<serde_json::Value>),
}

/// 正文可能是字符串，也可能是分块数组：数组原样收下，别让整条流因为它的形状失败
fn opt_content<'de: 'a, 'a, D: Deserializer<'de>>(d: D) -> Result<Option<Content<'a>>, D::Error> {
    struct V<'a>(PhantomData<&'a ()>);
    impl<'de: 'a, 'a> Visitor<'de> for V<'a> {
        type Value = Option<Content<'a>>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("字符串、分块数组或 null")
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            d.deserialize_any(self)
        }
        fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(Content::Text(Cow::Borrowed(v))))
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(Content::Text(Cow::Owned(v.to_owned()))))
        }
        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(Content::Text(Cow::Owned(v))))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut parts = Vec::new();
            while let Some(p) = seq.next_element::<serde_json::Value>()? {
                parts.push(p);
            }
            Ok(Some(Content::Chunks(parts)))
        }
    }
    d.deserialize_option(V(PhantomData))
}

/// OpenRouter 的 reasoning_details：不是数组就当没有（它只用来原样传回，解不了不能让正文失败）
fn lenient_details<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<serde_json::Value>>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Array(a) => Some(a),
        _ => None,
    })
}

#[derive(Deserialize, Default)]
struct Delta<'a> {
    #[serde(borrow, default, deserialize_with = "opt_content")]
    content: Option<Content<'a>>,
    /// DeepSeek 等使用的思考内容字段
    #[serde(borrow, default, deserialize_with = "opt_cow_str")]
    reasoning_content: Option<Cow<'a, str>>,
    /// OpenRouter、Groq 等网关，以及本地 LLM 推理服务使用的同义字段。不能用 serde alias：
    /// 有的网关两个字段同时下发，alias 会因“重复字段”让整个事件解析失败
    #[serde(borrow, default, deserialize_with = "lenient_cow_str")]
    reasoning: Option<Cow<'a, str>>,
    /// 原生工具调用的分片（见 dialect.rs）
    #[serde(default)]
    tool_calls: Option<Vec<CallDelta>>,
    /// OpenRouter 的思考明细（分片下发，原样传回时才用，见 dialect.rs 的 `chat_details`）
    #[serde(default, deserialize_with = "lenient_details")]
    reasoning_details: Option<Vec<serde_json::Value>>,
}

#[derive(Deserialize, Default)]
struct Choice<'a> {
    // 部分兼容实现会在收尾帧发送 `"delta": null`，不应因此判整条流失败。
    #[serde(borrow, default)]
    delta: Option<Delta<'a>>,
}

#[derive(Default)]
struct FirstChoice<'a>(Option<Delta<'a>>);

impl<'de: 'a, 'a> Deserialize<'de> for FirstChoice<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<'a>(PhantomData<&'a ()>);
        impl<'de: 'a, 'a> Visitor<'de> for V<'a> {
            type Value = FirstChoice<'a>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("SSE choices 数组或 null")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let first: Option<Choice<'a>> = seq.next_element()?;
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(FirstChoice(first.and_then(|c| c.delta)))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(FirstChoice(None))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(FirstChoice(None))
            }
        }
        d.deserialize_any(V(PhantomData))
    }
}

#[derive(Deserialize)]
struct ChatEvent<'a> {
    #[serde(borrow, default)]
    choices: FirstChoice<'a>,
    #[serde(default)]
    error: Option<serde_json::Value>,
    /// 用量：stream_options.include_usage 开着时最后一个事件带着（choices 为空）；有的接口不要求也每片都带
    #[serde(default)]
    usage: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseItem<'s> {
    Reasoning(&'s str),
    Content(&'s str),
    /// 原生工具调用或原生记录：一帧的 JSON 文本（见 dialect.rs）
    Frame(&'s str),
}

/// `NeedMore` 出现在 `finish()` 的返回值中时表示“流结束但未见 [DONE]”，即响应被截断。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedStatus {
    NeedMore,
    Done,
    Stopped,
}

pub struct SseDecoder {
    pending_line: Vec<u8>,
    event_data: Vec<u8>,
    discarding_line: bool,
    discarding_event: bool,
    last_was_cr: bool,
    // 记录真实的终态：原先只有 bool，Stopped / 截断之后再调用 feed/finish 会一律谎报 Done。
    finished: Option<FeedStatus>,
    // 规范要求忽略流首的 UTF-8 BOM；否则带 BOM 的首行 `\u{FEFF}data: ...` 字段名不匹配，首个事件被静默丢弃。
    at_stream_start: bool,
    /// 按哪种接口解、原生调用拼到哪了
    wire: Wire,
}

impl Default for SseDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::with_dialect(Dialect::Chat, false)
    }

    /// record：攒原生记录（请求带了工具时）
    pub fn with_dialect(dialect: Dialect, record: bool) -> Self {
        Self {
            pending_line: Vec::with_capacity(8 * 1024),
            event_data: Vec::with_capacity(8 * 1024),
            discarding_line: false,
            discarding_event: false,
            last_was_cr: false,
            finished: None,
            at_stream_start: true,
            wire: Wire::new(dialect, record),
        }
    }

    #[inline]
    pub fn is_done(&self) -> bool {
        self.finished.is_some()
    }

    pub fn feed(
        &mut self,
        mut chunk: &[u8],
        mut on_item: impl FnMut(SseItem<'_>) -> bool,
    ) -> anyhow::Result<FeedStatus> {
        if let Some(st) = self.finished {
            return Ok(st);
        }

        while !chunk.is_empty() {
            if self.last_was_cr {
                self.last_was_cr = false;
                if chunk[0] == b'\n' {
                    chunk = &chunk[1..];
                    continue;
                }
            }

            if self.discarding_line {
                match memchr::memchr2(b'\n', b'\r', chunk) {
                    Some(i) => {
                        self.last_was_cr = chunk[i] == b'\r';
                        chunk = &chunk[i + 1..];
                        self.discarding_line = false;
                    }
                    None => return Ok(FeedStatus::NeedMore),
                }
                continue;
            }

            let Some(i) = memchr::memchr2(b'\n', b'\r', chunk) else {
                if chunk.len() > MAX_SSE_LINE.saturating_sub(self.pending_line.len()) {
                    self.pending_line.clear();
                    self.event_data.clear();
                    self.discarding_line = true;
                    self.discarding_event = true;
                } else {
                    self.pending_line.extend_from_slice(chunk);
                }
                return Ok(FeedStatus::NeedMore);
            };

            let part = &chunk[..i];
            self.last_was_cr = chunk[i] == b'\r';
            chunk = &chunk[i + 1..];

            let line: &[u8] = if self.pending_line.is_empty() {
                if part.len() > MAX_SSE_LINE {
                    self.event_data.clear();
                    self.discarding_event = true;
                    continue;
                }
                part
            } else {
                if part.len() > MAX_SSE_LINE.saturating_sub(self.pending_line.len()) {
                    self.pending_line.clear();
                    self.event_data.clear();
                    self.discarding_event = true;
                    continue;
                }
                self.pending_line.extend_from_slice(part);
                &self.pending_line
            };
            let line = strip_stream_bom(&mut self.at_stream_start, line);

            let status = Self::handle_line(
                &mut self.event_data,
                &mut self.discarding_event,
                &mut self.wire,
                line,
                &mut on_item,
            );
            // 无论成功与否都先清理残行，避免出错后残留数据拼接到下一行。
            self.pending_line.clear();

            match status? {
                st @ (FeedStatus::Done | FeedStatus::Stopped) => {
                    self.finished = Some(st);
                    return Ok(st);
                }
                FeedStatus::NeedMore => {}
            }
        }

        Ok(FeedStatus::NeedMore)
    }

    pub fn finish(
        &mut self,
        mut on_item: impl FnMut(SseItem<'_>) -> bool,
    ) -> anyhow::Result<FeedStatus> {
        if let Some(st) = self.finished {
            return Ok(st);
        }
        let res = self.flush_tail(&mut on_item);
        // 出错同样视为终止，之后不再产出任何条目。
        self.finished = Some(*res.as_ref().unwrap_or(&FeedStatus::Stopped));
        res
    }

    fn flush_tail(
        &mut self,
        on_item: &mut impl FnMut(SseItem<'_>) -> bool,
    ) -> anyhow::Result<FeedStatus> {
        if !self.pending_line.is_empty() && !self.discarding_line {
            let line = std::mem::take(&mut self.pending_line);
            let line = strip_stream_bom(&mut self.at_stream_start, &line);
            let status = Self::handle_line(
                &mut self.event_data,
                &mut self.discarding_event,
                &mut self.wire,
                line,
                on_item,
            )?;
            if status != FeedStatus::NeedMore {
                return Ok(status);
            }
        }
        if !self.event_data.is_empty() && !self.discarding_event {
            let status = Self::dispatch(&self.event_data, &mut self.wire, on_item);
            self.event_data.clear();
            return match status {
                // 流在事件中途结束、JSON 只到一半：这是截断（SSE 规范本就要求丢弃未以空行结束的事件），
                // 交给上层按“未见 [DONE]”报截断，而不是报出误导性的“载荷非合法 JSON”
                Err(e) if e.downcast_ref::<serde_json::Error>().is_some_and(serde_json::Error::is_eof) => {
                    Ok(FeedStatus::NeedMore)
                }
                Ok(FeedStatus::NeedMore) if self.wire.ended_by_eof() => Ok(self.end_by_eof(on_item)),
                other => other,
            };
        }
        if self.wire.ended_by_eof() {
            return Ok(self.end_by_eof(on_item));
        }
        Ok(FeedStatus::NeedMore)
    }

    fn end_by_eof(&mut self, on_item: &mut impl FnMut(SseItem<'_>) -> bool) -> FeedStatus {
        if self.wire.end(on_item) { FeedStatus::Done } else { FeedStatus::Stopped }
    }

    fn handle_line(
        event: &mut Vec<u8>,
        discarding: &mut bool,
        wire: &mut Wire,
        line: &[u8],
        on_item: &mut impl FnMut(SseItem<'_>) -> bool,
    ) -> anyhow::Result<FeedStatus> {
        if line.is_empty() {
            let result = if *discarding || event.is_empty() {
                Ok(FeedStatus::NeedMore)
            } else {
                Self::dispatch(event, wire, on_item)
            };
            event.clear();
            *discarding = false;
            return result;
        }

        if *discarding || line[0] == b':' {
            return Ok(FeedStatus::NeedMore);
        }

        let (field, value) = match memchr::memchr(b':', line) {
            Some(i) => (&line[..i], &line[i + 1..]),
            None => (line, &[][..]),
        };
        if field != b"data" {
            return Ok(FeedStatus::NeedMore);
        }

        let value = value.strip_prefix(b" ").unwrap_or(value);
        let remaining = MAX_SSE_EVENT.saturating_sub(event.len());
        if value.len() >= remaining {
            event.clear();
            *discarding = true;
            return Ok(FeedStatus::NeedMore);
        }

        event.extend_from_slice(value);
        event.push(b'\n');
        Ok(FeedStatus::NeedMore)
    }

    fn dispatch(
        event: &[u8],
        wire: &mut Wire,
        on_item: &mut impl FnMut(SseItem<'_>) -> bool,
    ) -> anyhow::Result<FeedStatus> {
        debug_assert_eq!(
            event.last(),
            Some(&b'\n'),
            "event_data 不变式：非空时必以 '\\n' 结尾"
        );
        let data = &event[..event.len() - 1];

        if data.is_empty() {
            return Ok(FeedStatus::NeedMore);
        }
        if wire.dialect != Dialect::Chat {
            return wire.event(data, on_item);
        }
        if data.trim_ascii() == b"[DONE]" {
            return Ok(if wire.end(on_item) { FeedStatus::Done } else { FeedStatus::Stopped });
        }

        let parsed: ChatEvent<'_> = serde_json::from_slice(data).with_context(|| {
            let preview = &data[..data.len().min(200)];
            format!(
                "SSE 载荷非合法聊天 JSON: {:?}",
                String::from_utf8_lossy(preview)
            )
        })?;

        if let Some(err) = parsed.error {
            let msg = match err {
                serde_json::Value::Object(map) => map
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未知上游错误")
                    .to_string(),
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            };
            bail!(
                "上游返回业务错误: {}",
                truncate_chars(&msg, MAX_UPSTREAM_ERR_MSG)
            );
        }

        if let Some(u) = parsed.usage.as_ref().filter(|u| u.is_object()) {
            wire.note_usage(u);
        }
        if let Some(d) = parsed.choices.0 {
            let reasoning = d
                .reasoning_content
                .filter(|s| !s.is_empty())
                .or_else(|| d.reasoning.filter(|s| !s.is_empty()));
            if let Some(r) = reasoning {
                wire.chat_reasoning(&r);
                if !on_item(SseItem::Reasoning(&r)) {
                    return Ok(FeedStatus::Stopped);
                }
            }
            match d.content {
                Some(Content::Text(c)) if !c.is_empty() => {
                    if !on_item(SseItem::Content(&c)) {
                        return Ok(FeedStatus::Stopped);
                    }
                }
                // Mistral 思考模型：thinking 块是思考，text 块是正文，按到达的先后走
                Some(Content::Chunks(parts)) => {
                    for part in &parts {
                        match part.get("type").and_then(serde_json::Value::as_str) {
                            Some("thinking") => {
                                let t = thinking_text(part);
                                if t.is_empty() {
                                    continue;
                                }
                                wire.chat_reasoning(&t);
                                if !on_item(SseItem::Reasoning(&t)) {
                                    return Ok(FeedStatus::Stopped);
                                }
                            }
                            Some("text") => {
                                if let Some(t) = part.get("text").and_then(serde_json::Value::as_str).filter(|s| !s.is_empty())
                                    && !on_item(SseItem::Content(t))
                                {
                                    return Ok(FeedStatus::Stopped);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            if let Some(items) = d.reasoning_details {
                wire.chat_details(items);
            }
            for call in d.tool_calls.into_iter().flatten() {
                wire.chat_call(call);
            }
        }
        Ok(FeedStatus::NeedMore)
    }
}

/// Mistral 思考块的文字：`thinking` 是 `{"type":"text","text":…}` 的数组，也可能直接是字符串
fn thinking_text(part: &serde_json::Value) -> String {
    match part.get("thinking") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|t| t.get("text").and_then(serde_json::Value::as_str)).collect(),
        _ => String::new(),
    }
}

#[inline]
fn strip_stream_bom<'l>(at_start: &mut bool, line: &'l [u8]) -> &'l [u8] {
    if !std::mem::take(at_start) {
        return line;
    }
    line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line)
}

/// 按字节上限截断，并回退到字符边界。
pub fn truncate_chars(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(chunks: &[&[u8]]) -> Vec<String> {
        let mut d = SseDecoder::new();
        let mut v = Vec::new();
        for &c in chunks {
            d.feed(c, |it| {
                if let SseItem::Content(t) = it {
                    v.push(t.to_owned());
                }
                true
            })
            .unwrap();
        }
        d.finish(|it| {
            if let SseItem::Content(t) = it {
                v.push(t.to_owned());
            }
            true
        })
        .unwrap();
        v
    }

    #[test]
    fn sse_every_split_point() {
        let s =
            b"data: {\"choices\":[{\"delta\":{\"content\":\"a\\nb\"}}]}\r\n\r\ndata: [DONE]\n\n";
        for k in 0..=s.len() {
            let (x, y) = s.split_at(k);
            assert_eq!(collect(&[x, y]), vec!["a\nb"], "split at {k}");
        }
    }

    #[test]
    fn sse_multiline_data_concat() {
        let raw = b"data: {\"choices\":[{\"delta\":{\"content\":\ndata: \"hello\"\ndata: }}]}\n\n";
        let res = collect(&[raw]);
        assert_eq!(res, vec!["hello"]);
    }

    #[test]
    fn sse_eof_without_newline() {
        let raw = b"data: {\"choices\":[{\"delta\":{\"content\":\"final\"}}]}";
        let res = collect(&[raw]);
        assert_eq!(res, vec!["final"]);
    }

    #[test]
    fn sse_eof_mid_event_is_truncation_not_parse_error() {
        let mut d = SseDecoder::new();
        let mut got = Vec::new();
        let s = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"choices\":[{\"del";
        assert_eq!(
            d.feed(s, |it| {
                got.push(format!("{it:?}"));
                true
            })
            .unwrap(),
            FeedStatus::NeedMore
        );
        assert_eq!(d.finish(|_| true).unwrap(), FeedStatus::NeedMore, "应按截断处理");
        assert_eq!(got.len(), 1);
        // 末尾是完整但非法的 JSON、或上游错误事件时仍应报错
        let mut d = SseDecoder::new();
        d.feed(b"data: {\"choices\":]", |_| true).unwrap();
        assert!(d.finish(|_| true).is_err());
        let mut d = SseDecoder::new();
        d.feed(b"data: {\"error\":{\"message\":\"boom\"}}", |_| true).unwrap();
        assert!(d.finish(|_| true).unwrap_err().to_string().contains("boom"));
    }

    #[test]
    fn reasoning_field_variants() {
        let reasoning = |s: &[u8]| {
            let mut d = SseDecoder::new();
            let mut v = Vec::new();
            d.feed(s, |it| {
                if let SseItem::Reasoning(t) = it {
                    v.push(t.to_owned());
                }
                true
            })
            .unwrap();
            v
        };
        // OpenRouter / Groq 风格
        assert_eq!(reasoning(b"data: {\"choices\":[{\"delta\":{\"reasoning\":\"r1\"}}]}\n\n"), ["r1"]);
        // 两个字段同时下发时以 reasoning_content 为准，且不因重复而失败
        assert_eq!(
            reasoning(b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"a\",\"reasoning\":\"a\"}}]}\n\n"),
            ["a"]
        );
        // 非字符串的 reasoning（对象 / 数组 / 数字）被忽略而不是让整条流失败
        assert!(
            reasoning(b"data: {\"choices\":[{\"delta\":{\"reasoning\":{\"x\":[1,{}]},\"content\":\"c\"}}]}\n\n")
                .is_empty()
        );
        assert!(reasoning(b"data: {\"choices\":[{\"delta\":{\"reasoning\":[1],\"content\":\"c\"}}]}\n\n").is_empty());
        assert!(reasoning(b"data: {\"choices\":[{\"delta\":{\"reasoning\":null}}]}\n\n").is_empty());
    }

    #[test]
    fn sse_accepts_escaped_json_key() {
        let s = b"data: {\"choices\":[{\"delta\":{\"con\\u0074ent\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
        assert_eq!(collect(&[s]), vec!["ok"]);
    }

    #[test]
    fn delta_borrows_when_unescaped() {
        let ev: ChatEvent<'_> =
            serde_json::from_slice(br#"{"choices":[{"delta":{"content":"plain"}}]}"#).unwrap();
        let c = ev.choices.0.unwrap().content.unwrap();
        assert!(
            matches!(c, Content::Text(Cow::Borrowed("plain"))),
            "未转义内容应零拷贝借用"
        );

        let ev: ChatEvent<'_> =
            serde_json::from_slice(br#"{"choices":[{"delta":{"content":"a\nb"}}]}"#).unwrap();
        let c = ev.choices.0.unwrap().content.unwrap();
        assert!(matches!(&c, Content::Text(Cow::Owned(s)) if s == "a\nb"));

        let ev: ChatEvent<'_> =
            serde_json::from_slice(br#"{"choices":[{"delta":{"content":null}}]}"#).unwrap();
        assert!(ev.choices.0.unwrap().content.is_none());
    }

    #[test]
    fn sse_null_delta_tolerated() {
        let s = b"data: {\"choices\":[{\"delta\":null,\"finish_reason\":\"stop\"}]}\n\n\
                  data: {\"choices\":[{\"delta\":{\"content\":\"z\"}}]}\n\ndata: [DONE]\n\n";
        assert_eq!(collect(&[s]), vec!["z"]);
    }

    #[test]
    fn upstream_error_message_truncated() {
        let long = "错".repeat(1000);
        let s = format!("data: {{\"error\":{{\"message\":\"{long}\"}}}}\n\n");
        let mut d = SseDecoder::new();
        let e = d.feed(s.as_bytes(), |_| true).unwrap_err().to_string();
        assert!(
            e.len() < MAX_UPSTREAM_ERR_MSG + 64,
            "错误信息未截断: {}",
            e.len()
        );
    }

    #[test]
    fn decoder_terminal_status_is_sticky() {
        let s = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n";
        let mut d = SseDecoder::new();
        assert_eq!(d.feed(s, |_| false).unwrap(), FeedStatus::Stopped);
        assert_eq!(d.finish(|_| true).unwrap(), FeedStatus::Stopped);
        assert_eq!(d.feed(s, |_| true).unwrap(), FeedStatus::Stopped);

        let mut d = SseDecoder::new();
        assert_eq!(d.feed(s, |_| true).unwrap(), FeedStatus::NeedMore);
        assert_eq!(
            d.finish(|_| true).unwrap(),
            FeedStatus::NeedMore,
            "无 [DONE] 应视为截断"
        );
        assert_eq!(d.finish(|_| true).unwrap(), FeedStatus::NeedMore);
    }

    #[test]
    fn sse_bare_cr_line_ending() {
        let s = b"data: {\"choices\":[{\"delta\":{\"content\":\"cr\"}}]}\r\rdata: [DONE]\r\r";
        for k in 0..=s.len() {
            let (x, y) = s.split_at(k);
            assert_eq!(collect(&[x, y]), vec!["cr"], "split at {k}");
        }
    }

    #[test]
    fn sse_done_with_trailing_space() {
        let s = b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\ndata: [DONE] \n\n";
        let mut d = SseDecoder::new();
        let status = d.feed(s, |_| true).unwrap();
        assert!(status == FeedStatus::Done && d.is_done());
    }

    #[test]
    fn sse_leading_bom_ignored() {
        let s = b"\xEF\xBB\xBFdata: {\"choices\":[{\"delta\":{\"content\":\"bom\"}}]}\n\n";
        for k in 0..=s.len() {
            let (x, y) = s.split_at(k);
            assert_eq!(collect(&[x, y]), vec!["bom"], "split at {k}");
        }
        // 只有流首的 BOM 被忽略：流中间带 BOM 的行字段名不是 `data`，应被跳过；
        // 若误剥离，`junk` 会拼进 JSON 导致解析失败。
        let s2 =
            b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\xEF\xBB\xBFdata: junk\n\n";
        assert_eq!(collect(&[s2]), vec!["a"]);
    }

    #[test]
    fn sse_oversized_line_discards_event_only() {
        let mut d = SseDecoder::new();
        let mut v = Vec::new();
        let big = vec![b'x'; MAX_SSE_LINE + 10];
        let mut s = b"data: ".to_vec();
        s.extend_from_slice(&big);
        s.extend_from_slice(b"\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n");
        for ch in s.chunks(4096) {
            d.feed(ch, |it| {
                if let SseItem::Content(t) = it {
                    v.push(t.to_owned());
                }
                true
            })
            .unwrap();
        }
        assert_eq!(v, vec!["ok"]);
    }
}
