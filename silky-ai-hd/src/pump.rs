//! 把 SSE 解码结果路由进 SPSC 环：处理思考/正文分段、溢出暂存与输出上限。

use anyhow::{bail, ensure};
use serde_json::Value;

use crate::{
    dialect::{Dialect, FRAME},
    spsc::BytesProducer,
    sse::{FeedStatus, SseDecoder, SseItem, truncate_chars},
};

/// 单次响应向 UI 输出的上限。上游（或中间人）可无限推流，而 UI 侧会把全部文本留在内存中。
pub const MAX_RESPONSE_BYTES: usize = 32 << 20;

struct Emitter {
    overflow: Vec<u8>,
    emitted: usize,
    limit: usize,
    exceeded: bool,
    show_reasoning: bool,
    in_reasoning: bool,
}

impl Emitter {
    /// 原实现先累计再判断，超限那一帧（最多约 1MB 的单个事件）仍会被整块送进 UI；
    /// 现在在上限处按字符边界截断，送达的字节数严格不超过 `limit`。
    #[inline]
    fn emit(&mut self, prod: &mut BytesProducer, s: &str) {
        if self.exceeded {
            return;
        }
        let room = self.limit - self.emitted;
        let s = if s.len() > room {
            self.exceeded = true;
            truncate_chars(s, room)
        } else {
            s
        };
        self.emitted += s.len();
        let b = s.as_bytes();
        let n = if self.overflow.is_empty() {
            prod.write(b)
        } else {
            0
        };
        if n < b.len() {
            self.overflow.extend_from_slice(&b[n..]);
        }
    }

    /// 返回 false 让解码器尽早停下：消费者已离线，或输出超限。
    #[inline]
    fn route(&mut self, prod: &mut BytesProducer, item: SseItem<'_>) -> bool {
        match item {
            SseItem::Reasoning(t) if self.show_reasoning => {
                if !self.in_reasoning {
                    self.emit(prod, "[思考] ");
                    self.in_reasoning = true;
                }
                self.emit(prod, t);
            }
            SseItem::Reasoning(_) => {}
            SseItem::Content(t) => {
                if self.in_reasoning {
                    self.emit(prod, "\n\n");
                    self.in_reasoning = false;
                }
                // NUL 是帧的边界（见 dialect.rs），正文里的去掉
                if t.contains(FRAME) {
                    self.emit(prod, &t.replace(FRAME, ""));
                } else {
                    self.emit(prod, t);
                }
            }
            SseItem::Frame(f) => {
                let mut buf = String::with_capacity(f.len() + 2);
                buf.push(FRAME);
                buf.push_str(f);
                buf.push(FRAME);
                self.emit(prod, &buf);
            }
        }
        !self.exceeded && prod.consumer_alive()
    }

    fn check_limit(&self) -> anyhow::Result<()> {
        ensure!(
            !self.exceeded,
            "响应体积超过上限 ({} 字节)，已中止",
            self.limit
        );
        Ok(())
    }
}

/// 响应的开头决定它是哪种：SSE 逐行以字段名或注释开头，非流式的响应（`"stream": false`）是一个 JSON 对象
enum Body {
    /// 还只见过空白
    Unknown,
    Sse,
    Whole(Vec<u8>),
}

pub struct SsePump {
    decoder: SseDecoder,
    em: Emitter,
    body: Body,
}

impl SsePump {
    pub fn new(show_reasoning: bool) -> Self {
        Self::with_limit(show_reasoning, MAX_RESPONSE_BYTES)
    }

    pub fn with_limit(show_reasoning: bool, limit: usize) -> Self {
        Self::build(SseDecoder::new(), show_reasoning, limit)
    }

    /// 按某种接口解（见 dialect.rs）。record：攒原生记录
    pub fn for_dialect(dialect: Dialect, record: bool, show_reasoning: bool) -> Self {
        Self::build(SseDecoder::with_dialect(dialect, record), show_reasoning, MAX_RESPONSE_BYTES)
    }

    fn build(decoder: SseDecoder, show_reasoning: bool, limit: usize) -> Self {
        Self {
            decoder,
            body: Body::Unknown,
            em: Emitter {
                overflow: Vec::new(),
                emitted: 0,
                limit,
                exceeded: false,
                show_reasoning,
                in_reasoning: false,
            },
        }
    }

    pub fn feed(&mut self, prod: &mut BytesProducer, chunk: &[u8]) -> anyhow::Result<FeedStatus> {
        if matches!(self.body, Body::Unknown) {
            let rest = chunk.strip_prefix(b"\xef\xbb\xbf").unwrap_or(chunk).trim_ascii_start();
            match rest.first() {
                Some(b'{') => self.body = Body::Whole(Vec::new()),
                Some(_) => self.body = Body::Sse,
                None => return Ok(FeedStatus::NeedMore),
            }
        }
        if let Body::Whole(buf) = &mut self.body {
            ensure!(buf.len() + chunk.len() <= self.em.limit, "响应体积超过上限 ({} 字节)，已中止", self.em.limit);
            buf.extend_from_slice(chunk);
            return Ok(FeedStatus::NeedMore);
        }
        let em = &mut self.em;
        let status = self.decoder.feed(chunk, |item| em.route(prod, item))?;
        self.em.check_limit()?;
        Ok(status)
    }

    pub fn finish(&mut self, prod: &mut BytesProducer) -> anyhow::Result<FeedStatus> {
        if let Body::Whole(buf) = &mut self.body {
            let buf = std::mem::take(buf);
            self.emit_whole(prod, &buf)?;
            self.em.check_limit()?;
            return Ok(FeedStatus::Done);
        }
        let em = &mut self.em;
        let status = self.decoder.finish(|item| em.route(prod, item))?;
        self.em.check_limit()?;
        Ok(status)
    }

    /// 非流式的响应：`choices[0].message` 里的思考与正文，走和流式一样的路由
    fn emit_whole(&mut self, prod: &mut BytesProducer, body: &[u8]) -> anyhow::Result<()> {
        let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
        let v: Value = serde_json::from_slice(body).map_err(|e| anyhow::anyhow!("响应不是合法的 JSON：{e}"))?;
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            let msg = err.get("message").and_then(Value::as_str).map_or_else(|| err.to_string(), str::to_owned);
            bail!("上游返回错误：{msg}");
        }
        let Some(message) = v.pointer("/choices/0/message") else {
            bail!("响应里没有 choices[0].message");
        };
        let text = |key: &str| message.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
        if let Some(r) = text("reasoning_content").or_else(|| text("reasoning")) {
            self.em.route(prod, SseItem::Reasoning(r));
        }
        if let Some(c) = text("content") {
            self.em.route(prod, SseItem::Content(c));
        }
        if let Some(u) = v.get("usage") {
            let mut wire = crate::dialect::Wire::default();
            wire.note_usage(u);
            wire.end(&mut |item| self.em.route(prod, item));
        }
        Ok(())
    }

    #[must_use = "返回 false 表示消费者已离线，调用方应中止推流"]
    pub async fn flush(&mut self, prod: &mut BytesProducer) -> bool {
        if !self.em.overflow.is_empty() {
            let mut buf = std::mem::take(&mut self.em.overflow);
            let ok = prod.write_all(&buf).await;
            buf.clear();
            self.em.overflow = buf;
            if !ok {
                return false;
            }
        }
        prod.publish();
        prod.consumer_alive()
    }

    /// 解码一段输入（`None` 表示上游 EOF）并把产出送达消费者，返回 (解码状态, 消费者是否在线)。
    /// 解码出错时也会先 flush：同一块输入中错误之前已解出的文本不会被丢弃。
    pub async fn step(
        &mut self,
        prod: &mut BytesProducer,
        chunk: Option<&[u8]>,
    ) -> anyhow::Result<(FeedStatus, bool)> {
        let res = match chunk {
            Some(c) => self.feed(prod, c),
            None => self.finish(prod),
        };
        let alive = self.flush(prod).await;
        Ok((res?, alive))
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::spsc::{RING_CAP, byte_spsc_channel};

    /// `"stream": false` 的响应：等到结束才一次送出；是 SSE 的照旧逐行解析，服务端不理会这个参数时也能用
    #[test]
    fn whole_json_body_is_emitted_at_finish() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let mut pump = SsePump::new(false);
        let body = br#" {"choices":[{"message":{"role":"assistant","content":"\u4f60\u597d"}}]}"#;
        let (a, b) = body.split_at(9);
        assert_eq!(pump.feed(&mut p, a).unwrap(), FeedStatus::NeedMore);
        assert_eq!(pump.feed(&mut p, b).unwrap(), FeedStatus::NeedMore);
        assert_eq!(pump.finish(&mut p).unwrap(), FeedStatus::Done);
        p.publish();
        assert_eq!(drain(&mut c), "你好".as_bytes());
    }

    #[test]
    fn whole_json_error_is_reported() {
        let (mut p, _c) = byte_spsc_channel(|| {});
        let mut pump = SsePump::new(false);
        pump.feed(&mut p, br#"{"error":{"message":"nope"}}"#).unwrap();
        assert_eq!(pump.finish(&mut p).unwrap_err().to_string(), "上游返回错误：nope");
    }

    /// 带 BOM 的非流式响应：开头已经认出是 JSON，解析时也要跳过 BOM
    #[test]
    fn whole_json_body_may_start_with_bom() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let mut pump = SsePump::new(false);
        pump.feed(&mut p, b"\xef\xbb\xbf{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}").unwrap();
        assert_eq!(pump.finish(&mut p).unwrap(), FeedStatus::Done);
        p.publish();
        assert_eq!(drain(&mut c), b"ok");
    }

    fn drain(c: &mut crate::spsc::BytesConsumer) -> Vec<u8> {
        let mut out = Vec::new();
        c.with_readable(|a, b, _| {
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            (a.len() + b.len(), ())
        });
        out
    }

    #[test]
    fn pump_enforces_output_limit_exactly() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let mut pump = SsePump::with_limit(false, 100);
        let ev = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{}\"}}}}]}}\n\n",
            "x".repeat(60)
        );
        assert_eq!(
            pump.feed(&mut p, ev.as_bytes()).unwrap(),
            FeedStatus::NeedMore
        );
        let err = pump.feed(&mut p, ev.as_bytes()).unwrap_err();
        assert!(err.to_string().contains("上限"));
        p.publish();
        assert_eq!(drain(&mut c).len(), 100, "送达字节数应恰好等于上限");
    }

    #[test]
    fn limit_cut_respects_char_boundary() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let mut pump = SsePump::with_limit(false, 4);
        let ev = "data: {\"choices\":[{\"delta\":{\"content\":\"中文字\"}}]}\n\n";
        assert!(pump.feed(&mut p, ev.as_bytes()).is_err());
        p.publish();
        assert_eq!(drain(&mut c), "中".as_bytes());
    }

    #[test]
    fn pump_stops_when_consumer_gone() {
        let (mut p, c) = byte_spsc_channel(|| {});
        drop(c);
        let mut pump = SsePump::new(false);
        let s = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n\
                  data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n";
        assert_eq!(pump.feed(&mut p, s).unwrap(), FeedStatus::Stopped);
    }

    #[test]
    fn reasoning_then_content_layout() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let mut pump = SsePump::new(true);
        let s = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"想\"}}]}\n\n\
                 data: {\"choices\":[{\"delta\":{\"content\":\"答\"}}]}\n\n";
        pump.feed(&mut p, s.as_bytes()).unwrap();
        p.publish();
        assert_eq!(String::from_utf8(drain(&mut c)).unwrap(), "[思考] 想\n\n答");
    }

    #[test]
    fn pump_step_delivers_text_before_error() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        // 先把环填满，使后续 token 只能进入 overflow。
        assert_eq!(p.write(&vec![b'.'; RING_CAP]), RING_CAP);
        let producer = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let s = b"data: {\"choices\":[{\"delta\":{\"content\":\"kept\"}}]}\n\n\
                      data: {\"error\":{\"message\":\"boom\"}}\n\n";
            let mut pump = SsePump::new(false);
            let err = rt.block_on(pump.step(&mut p, Some(s))).unwrap_err();
            p.finish();
            err.to_string()
        });
        let mut out = Vec::new();
        loop {
            let fin = c.with_readable(|a, b, fin| {
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                (a.len() + b.len(), fin)
            });
            if fin {
                break;
            }
            thread::yield_now();
        }
        assert!(producer.join().unwrap().contains("boom"));
        assert!(out.ends_with(b"kept"), "出错前已解码的文本不应丢失");
    }
}
