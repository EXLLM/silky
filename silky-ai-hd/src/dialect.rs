//! 各家聊天接口的差别：请求发到哪、怎么鉴权，流式响应怎么解，以及原生工具调用怎样交给 UI。
//! 四种写法：OpenAI Chat Completions（多数服务商与中转都兼容它，解码的快路径在 sse.rs）、
//! OpenAI Responses、Anthropic Messages、Gemini generateContent（这三种在这里解）。
//!
//! 原生工具调用与要原样传回的东西（思考签名、加密的推理内容、reasoning_content）不是正文：
//! 它们以“帧”夹在字节环的正文中间。帧以 NUL 开头和结尾，中间是一个 JSON 对象（正文里的 NUL 一律去掉）：
//! - `{"call":{"id":…,"name":…,"args":"JSON 文本"}}`：一次写完整了的调用，出现在它在回复里的位置；
//! - `{"record":{…}}`：流结束前的最后一帧，这条回复下次要按该接口的格式原样传回时用的内容（各接口的格式见 `Wire::end`）。
//!
//! UI 侧用 `FrameSplit` 把帧和正文分开。

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde_json::{Map, Value, json};

use crate::sse::{FeedStatus, SseItem, truncate_chars};

/// Anthropic 接口要求的版本头
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// 帧的边界
pub const FRAME: char = '\0';

const MAX_UPSTREAM_ERR_MSG: usize = 512;

/// 聊天接口的写法
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Dialect {
    /// OpenAI Chat Completions：`{base}/chat/completions`，Bearer 鉴权
    #[default]
    Chat,
    /// OpenAI Responses：`{base}/responses`，Bearer 鉴权
    Responses,
    /// Anthropic Messages：`{base}/messages`，`x-api-key` 鉴权
    Anthropic,
    /// Gemini：`{base}/models/{model}:streamGenerateContent?alt=sse`，`x-goog-api-key` 鉴权
    Gemini,
}

impl Dialect {
    /// 聊天接口的路径（含查询串）。base：API 根路径；model 只有 Gemini 写在路径里
    pub fn chat_path(self, base: &str, model: &str) -> String {
        match self {
            Self::Chat => format!("{base}/chat/completions"),
            Self::Responses => format!("{base}/responses"),
            Self::Anthropic => format!("{base}/messages"),
            Self::Gemini => format!("{base}/models/{model}:streamGenerateContent?alt=sse"),
        }
    }
}

/// 帧的 JSON 文本
fn frame_call(id: &str, name: &str, args: &str) -> String {
    json!({ "call": { "id": id, "name": name, "args": args } }).to_string()
}

/// UI 侧从字节环读出来的一段：正文，或者一帧
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Text(String),
    /// 一次原生工具调用：id、函数名、参数（JSON 文本）
    Call { id: String, name: String, args: String },
    /// 这条回复的原生记录（见模块说明）
    Record(Value),
    /// 接口报的这次请求用了多少 token
    Usage(Tokens),
}

/// 一次请求用了多少 token：输入（含命中缓存的）、输出（含思考）、输入里命中缓存的
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

/// 各家的 usage 写法：OpenAI / DeepSeek 的 prompt_tokens、Anthropic 与 Responses 的 input_tokens、Gemini 的 usageMetadata。
/// 没写的字段为 None：Anthropic 分两次报（message_start 报输入，message_delta 报输出），后一次不能把前一次的清掉
fn read_usage(u: &Value) -> [Option<u64>; 3] {
    let n = |path: &str| u.pointer(path).and_then(Value::as_u64);
    let first = |paths: &[&str]| paths.iter().find_map(|p| n(p));
    let cached = first(&["/prompt_tokens_details/cached_tokens", "/prompt_cache_hit_tokens", "/input_tokens_details/cached_tokens", "/cache_read_input_tokens", "/cachedContentTokenCount"]);
    // Anthropic 的 input_tokens 不含读写缓存的那部分，加回去才是整个输入
    let input = match (n("/input_tokens"), n("/cache_read_input_tokens"), n("/cache_creation_input_tokens")) {
        (Some(i), r, c) if r.is_some() || c.is_some() => Some(i + r.unwrap_or(0) + c.unwrap_or(0)),
        _ => first(&["/prompt_tokens", "/input_tokens", "/promptTokenCount"]),
    };
    let output = match (n("/candidatesTokenCount"), n("/thoughtsTokenCount")) {
        (Some(c), t) => Some(c + t.unwrap_or(0)),
        (None, Some(t)) => Some(t),
        _ => first(&["/completion_tokens", "/output_tokens"]),
    };
    [input, output, cached]
}

/// usage 帧的 JSON 文本
pub(crate) fn frame_usage(t: Tokens) -> String {
    json!({ "usage": { "in": t.input, "out": t.output, "cached": t.cached } }).to_string()
}

/// 把 `ChatStream::drain` 读出来的文字拆成正文与帧。帧可能跨两次 drain，没读完的留着
#[derive(Default)]
pub struct FrameSplit {
    /// 正在读的帧（已经见过开头的 NUL）
    open: Option<String>,
}

impl FrameSplit {
    pub fn push(&mut self, mut s: &str, out: &mut Vec<Piece>) {
        while !s.is_empty() {
            if let Some(buf) = &mut self.open {
                match s.find(FRAME) {
                    Some(i) => {
                        buf.push_str(&s[..i]);
                        let raw = std::mem::take(buf);
                        self.open = None;
                        if let Some(p) = parse_frame(&raw) {
                            out.push(p);
                        }
                        s = &s[i + 1..];
                    }
                    None => {
                        buf.push_str(s);
                        return;
                    }
                }
                continue;
            }
            match s.find(FRAME) {
                Some(i) => {
                    if i > 0 {
                        push_text(out, &s[..i]);
                    }
                    self.open = Some(String::new());
                    s = &s[i + 1..];
                }
                None => {
                    push_text(out, s);
                    return;
                }
            }
        }
    }
}

fn push_text(out: &mut Vec<Piece>, s: &str) {
    if let Some(Piece::Text(t)) = out.last_mut() {
        t.push_str(s);
    } else {
        out.push(Piece::Text(s.to_owned()));
    }
}

fn parse_frame(raw: &str) -> Option<Piece> {
    let mut v: Value = serde_json::from_str(raw).ok()?;
    if let Some(r) = v.get_mut("record") {
        return Some(Piece::Record(r.take()));
    }
    if let Some(u) = v.get("usage") {
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        return Some(Piece::Usage(Tokens { input: n("in"), output: n("out"), cached: n("cached") }));
    }
    let c = v.get("call")?;
    let s = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    Some(Piece::Call { id: s("id"), name: s("name"), args: s("args") })
}

/// 正在拼的一次调用（Chat Completions 按 index 分片下发参数）
#[derive(Default)]
struct PartCall {
    index: u64,
    id: String,
    name: String,
    args: String,
    /// Gemini 的 OpenAI 兼容接口在调用上带的 extra_content（思考签名），原样传回
    extra: Option<Value>,
}

/// Chat Completions 流里一次调用的一片
#[derive(serde::Deserialize, Default)]
pub(crate) struct CallDelta {
    #[serde(default)]
    index: Option<u64>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FnDelta>,
    #[serde(default)]
    extra_content: Option<Value>,
}

#[derive(serde::Deserialize, Default)]
struct FnDelta {
    #[serde(default)]
    name: Option<String>,
    /// 多数接口给字符串；个别（智谱的文档）写成对象，照 JSON 文本收
    #[serde(default)]
    arguments: Option<Value>,
}

/// 一次回复的解码状态：拼调用、攒原生记录。Chat Completions 的正文与思考走 sse.rs 的快路径，只把调用交到这里
#[derive(Default)]
pub(crate) struct Wire {
    pub(crate) dialect: Dialect,
    /// 要不要攒原生记录（请求带了工具时要：下次按原生调用传回去）
    pub(crate) record: bool,
    reasoning: String,
    /// Chat Completions：OpenRouter 的 reasoning_details，攒成完整的一份（见 `chat_details`）
    details: Vec<Value>,
    calls: Vec<PartCall>,
    /// Anthropic 的 content 块、Gemini 的 parts、Responses 的 output 条目：原样攒着
    blocks: Vec<Value>,
    /// Anthropic：各块的 index 对应 blocks 里的位置，tool_use 块的参数另外拼
    open: Vec<(u64, usize, String)>,
    /// Gemini：见过 finishReason（它的流没有结束标记，读到头时据此判断有没有被截断）
    saw_finish: bool,
    /// 接口报的用量：流结束时作为一帧交出去（见 `end`）
    usage: Option<Tokens>,
    /// 没给 id 的调用（Gemini）编号用
    serial: u32,
    stamp: u64,
}

impl Wire {
    pub(crate) fn new(dialect: Dialect, record: bool) -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        Self { dialect, record, stamp, ..Self::default() }
    }

    /// Chat Completions 的思考片段（record 时才攒）
    pub(crate) fn chat_reasoning(&mut self, s: &str) {
        if self.record {
            self.reasoning.push_str(s);
        }
    }

    /// Chat Completions 的 reasoning_details（OpenRouter）片段。文档只说“按顺序拼起来”，没写怎么对齐分片：
    /// 这里取同一个 index、同一类型的，把 text / summary / data / signature 拼到已有的那一条上；
    /// 没有 index 或对不上的就追加。攒好的原样放进记录，下次传回时不改顺序、不改内容
    pub(crate) fn chat_details(&mut self, items: Vec<Value>) {
        if !self.record {
            return;
        }
        for it in items {
            let Some(obj) = it.as_object() else { continue };
            let at = obj.get("index").and_then(Value::as_u64).and_then(|i| {
                self.details.iter().position(|d| d.get("index").and_then(Value::as_u64) == Some(i) && d.get("type") == obj.get("type"))
            });
            let Some(at) = at else {
                self.details.push(it);
                continue;
            };
            let have = self.details[at].as_object_mut().expect("只收对象");
            for (k, v) in obj {
                match (k.as_str(), v) {
                    ("text" | "summary" | "data" | "signature", Value::String(s)) => match have.get_mut(k) {
                        Some(Value::String(old)) => old.push_str(s),
                        _ => {
                            have.insert(k.clone(), v.clone());
                        }
                    },
                    _ => {
                        if have.get(k).is_none_or(Value::is_null) {
                            have.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
    }

    /// Chat Completions 一次调用的一片：按 index 拼起来，流结束时整个交出去
    pub(crate) fn chat_call(&mut self, d: CallDelta) {
        let index = d.index.unwrap_or(self.calls.len() as u64);
        let pos = match self.calls.iter().position(|c| c.index == index) {
            Some(p) => p,
            None => {
                self.calls.push(PartCall { index, ..PartCall::default() });
                self.calls.len() - 1
            }
        };
        let c = &mut self.calls[pos];
        // 字符串 "null" 不是 id（Mistral 的校验明确拒绝它；SDK 的默认值也是它）：当作没给
        if let Some(id) = d.id.filter(|s| !s.is_empty() && s != "null")
            && c.id.is_empty()
        {
            c.id = id;
        }
        if let Some(f) = d.function {
            // 有的接口每片都重发完整的名字，有的只在第一片给：已经有了就不再接
            if let Some(n) = f.name.filter(|s| !s.is_empty())
                && c.name.is_empty()
            {
                c.name = n;
            }
            match f.arguments {
                Some(Value::String(s)) => c.args.push_str(&s),
                Some(Value::Null) | None => {}
                Some(v) => c.args.push_str(&v.to_string()),
            }
        }
        if d.extra_content.is_some() {
            c.extra = d.extra_content;
        }
    }

    /// 记下事件里的 usage（各家写法见 read_usage）。后到的字段盖掉先到的，没写的留着
    pub(crate) fn note_usage(&mut self, u: &Value) {
        let [input, output, cached] = read_usage(u);
        if input.is_none() && output.is_none() {
            return;
        }
        let t = self.usage.get_or_insert_default();
        t.input = input.unwrap_or(t.input);
        t.output = output.unwrap_or(t.output);
        t.cached = cached.unwrap_or(t.cached);
    }

    fn fresh_id(&mut self) -> String {
        self.serial += 1;
        format!("call_{:x}_{}", self.stamp, self.serial)
    }

    /// 流正常结束：交出还没交的调用（Chat Completions）与原生记录。返回 false 表示消费者已离线
    pub(crate) fn end(&mut self, on_item: &mut impl FnMut(SseItem<'_>) -> bool) -> bool {
        if let Some(t) = self.usage.take()
            && !on_item(SseItem::Frame(&frame_usage(t)))
        {
            return false;
        }
        let mut record = Map::new();
        if self.dialect == Dialect::Chat {
            let calls = std::mem::take(&mut self.calls);
            let mut list = Vec::with_capacity(calls.len());
            for mut c in calls {
                if c.name.is_empty() {
                    continue;
                }
                if c.id.is_empty() {
                    c.id = self.fresh_id();
                }
                if c.args.trim().is_empty() {
                    c.args = "{}".to_owned();
                }
                if !on_item(SseItem::Frame(&frame_call(&c.id, &c.name, &c.args))) {
                    return false;
                }
                let mut v = json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.args } });
                if let Some(e) = c.extra {
                    v["extra_content"] = e;
                }
                list.push(v);
            }
            if !self.reasoning.is_empty() {
                record.insert("reasoning_content".into(), Value::String(std::mem::take(&mut self.reasoning)));
            }
            if !self.details.is_empty() {
                record.insert("reasoning_details".into(), Value::Array(std::mem::take(&mut self.details)));
            }
            if !list.is_empty() {
                record.insert("tool_calls".into(), Value::Array(list));
            }
        } else {
            let key = match self.dialect {
                Dialect::Anthropic => "content",
                Dialect::Gemini => "parts",
                _ => "output",
            };
            if !self.blocks.is_empty() {
                record.insert(key.into(), Value::Array(std::mem::take(&mut self.blocks)));
            }
        }
        if !self.record || record.is_empty() {
            return true;
        }
        on_item(SseItem::Frame(&json!({ "record": record }).to_string()))
    }

    /// 读到头了、没见过结束标记：Gemini 见过 finishReason 就算正常结束
    pub(crate) fn ended_by_eof(&self) -> bool {
        self.dialect == Dialect::Gemini && self.saw_finish
    }

    /// Chat Completions 以外的一个 SSE 事件
    pub(crate) fn event(&mut self, data: &[u8], on_item: &mut impl FnMut(SseItem<'_>) -> bool) -> anyhow::Result<FeedStatus> {
        if data.trim_ascii() == b"[DONE]" {
            return Ok(if self.end(on_item) { FeedStatus::Done } else { FeedStatus::Stopped });
        }
        let v: Value = serde_json::from_slice(data).with_context(|| {
            let preview = &data[..data.len().min(200)];
            format!("SSE 载荷非合法 JSON: {:?}", String::from_utf8_lossy(preview))
        })?;
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            bail!("上游返回业务错误: {}", truncate_chars(&err_message(err), MAX_UPSTREAM_ERR_MSG));
        }
        let alive = match self.dialect {
            Dialect::Anthropic => match self.anthropic(v, on_item)? {
                Some(st) => return Ok(st),
                None => true,
            },
            Dialect::Gemini => self.gemini(v, on_item)?,
            Dialect::Responses => match self.responses(v, on_item)? {
                Some(st) => return Ok(st),
                None => true,
            },
            Dialect::Chat => unreachable!("Chat Completions 走 sse.rs 的快路径"),
        };
        Ok(if alive { FeedStatus::NeedMore } else { FeedStatus::Stopped })
    }

    /// Anthropic：content_block_start / delta / stop 拼出各块，message_stop 结束
    fn anthropic(&mut self, v: Value, on_item: &mut impl FnMut(SseItem<'_>) -> bool) -> anyhow::Result<Option<FeedStatus>> {
        let ty = v.get("type").and_then(Value::as_str).unwrap_or_default();
        let index = v.get("index").and_then(Value::as_u64).unwrap_or(0);
        let stopped = Some(FeedStatus::Stopped);
        match ty {
            "message_start" => {
                if let Some(u) = v.pointer("/message/usage") {
                    self.note_usage(u);
                }
            }
            "message_delta" => {
                if let Some(u) = v.get("usage") {
                    self.note_usage(u);
                }
            }
            "content_block_start" => {
                let mut block = v.get("content_block").cloned().unwrap_or(Value::Null);
                if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                    block["input"] = json!({});
                }
                self.blocks.push(block);
                self.open.push((index, self.blocks.len() - 1, String::new()));
            }
            "content_block_delta" => {
                let Some(&mut (_, at, ref mut args)) = self.open.iter_mut().find(|o| o.0 == index) else { return Ok(None) };
                let d = v.get("delta").unwrap_or(&Value::Null);
                let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or_default();
                let block = &mut self.blocks[at];
                match d.get("type").and_then(Value::as_str).unwrap_or_default() {
                    "text_delta" => {
                        append(block, "text", s("text"));
                        if !on_item(SseItem::Content(s("text"))) {
                            return Ok(stopped);
                        }
                    }
                    "thinking_delta" => {
                        append(block, "thinking", s("thinking"));
                        if !on_item(SseItem::Reasoning(s("thinking"))) {
                            return Ok(stopped);
                        }
                    }
                    "signature_delta" => append(block, "signature", s("signature")),
                    "input_json_delta" => args.push_str(s("partial_json")),
                    _ => {}
                }
            }
            "content_block_stop" => {
                let Some(pos) = self.open.iter().position(|o| o.0 == index) else { return Ok(None) };
                let (_, at, args) = self.open.swap_remove(pos);
                let block = &mut self.blocks[at];
                if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                    let args = if args.trim().is_empty() { "{}".to_owned() } else { args };
                    block["input"] = serde_json::from_str(&args).unwrap_or_else(|_| json!({}));
                    let id = block.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                    let name = block.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                    if !on_item(SseItem::Frame(&frame_call(&id, &name, &args))) {
                        return Ok(stopped);
                    }
                }
            }
            "message_stop" => return Ok(Some(if self.end(on_item) { FeedStatus::Done } else { FeedStatus::Stopped })),
            _ => {}
        }
        Ok(None)
    }

    /// Gemini：每个事件是一段完整的响应，parts 里是正文、思考（thought）与调用（functionCall）
    fn gemini(&mut self, v: Value, on_item: &mut impl FnMut(SseItem<'_>) -> bool) -> anyhow::Result<bool> {
        // 每个事件都带着到此为止的累计用量
        if let Some(u) = v.get("usageMetadata") {
            self.note_usage(u);
        }
        let Some(cand) = v.pointer("/candidates/0") else {
            if let Some(reason) = v.pointer("/promptFeedback/blockReason").and_then(Value::as_str) {
                bail!("请求被拦截：{reason}");
            }
            return Ok(true);
        };
        if cand.get("finishReason").and_then(Value::as_str).is_some_and(|r| !r.is_empty()) {
            self.saw_finish = true;
        }
        let parts = cand.pointer("/content/parts").and_then(Value::as_array).cloned().unwrap_or_default();
        for mut part in parts {
            if let Some(fc) = part.get_mut("functionCall") {
                let given = fc.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned);
                let name = fc.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                let args = fc.get("args").map_or_else(|| "{}".to_owned(), Value::to_string);
                let id = match given {
                    Some(id) => id,
                    // 编出来的 id 只给 UI 认调用：记在私有的 `_id` 里，传回去时去掉，functionResponse 也不带 id
                    None => {
                        let id = self.fresh_id();
                        part["_id"] = Value::String(id.clone());
                        id
                    }
                };
                if !on_item(SseItem::Frame(&frame_call(&id, &name, &args))) {
                    return Ok(false);
                }
                self.blocks.push(part);
                continue;
            }
            let thought = part.get("thought").and_then(Value::as_bool).unwrap_or(false);
            if let Some(t) = part.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                let item = if thought { SseItem::Reasoning(t) } else { SseItem::Content(t) };
                if !on_item(item) {
                    return Ok(false);
                }
            }
            // 相邻、都不带签名、思考与否相同的文字并成一段（不能把带签名的和不带的并起来）
            if let Some(last) = self.blocks.last_mut()
                && plain_text(last).is_some_and(|f| f == thought)
                && plain_text(&part).is_some_and(|f| f == thought)
            {
                let t = part.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
                append(last, "text", &t);
                continue;
            }
            self.blocks.push(part);
        }
        Ok(true)
    }

    /// Responses：output_text / reasoning 的增量是正文与思考，output_item.done 交出整条（调用、推理、消息），response.completed 结束
    fn responses(&mut self, v: Value, on_item: &mut impl FnMut(SseItem<'_>) -> bool) -> anyhow::Result<Option<FeedStatus>> {
        let ty = v.get("type").and_then(Value::as_str).unwrap_or_default();
        let delta = || v.get("delta").and_then(Value::as_str).unwrap_or_default();
        let stopped = Some(FeedStatus::Stopped);
        match ty {
            "response.output_text.delta" => {
                if !on_item(SseItem::Content(delta())) {
                    return Ok(stopped);
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if !on_item(SseItem::Reasoning(delta())) {
                    return Ok(stopped);
                }
            }
            "response.output_item.done" => {
                let Some(item) = v.get("item") else { return Ok(None) };
                if item.get("type").and_then(Value::as_str) == Some("function_call") {
                    let s = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or_default();
                    let args = if s("arguments").trim().is_empty() { "{}" } else { s("arguments") };
                    if !on_item(SseItem::Frame(&frame_call(s("call_id"), s("name"), args))) {
                        return Ok(stopped);
                    }
                }
                self.blocks.push(item.clone());
            }
            "response.completed" | "response.incomplete" => {
                if let Some(u) = v.pointer("/response/usage") {
                    self.note_usage(u);
                }
                return Ok(Some(if self.end(on_item) { FeedStatus::Done } else { FeedStatus::Stopped }));
            }
            "response.failed" => {
                let err = v.pointer("/response/error").map_or_else(|| "未知上游错误".to_owned(), err_message);
                bail!("上游返回业务错误: {}", truncate_chars(&err, MAX_UPSTREAM_ERR_MSG));
            }
            _ => {}
        }
        Ok(None)
    }
}

/// 只有文字（可能还有 thought 标志）、没有签名的 Gemini part：返回它是不是思考
fn plain_text(part: &Value) -> Option<bool> {
    let o = part.as_object()?;
    o.contains_key("text").then_some(())?;
    o.keys().all(|k| k == "text" || k == "thought").then(|| o.get("thought").and_then(Value::as_bool).unwrap_or(false))
}

fn append(block: &mut Value, key: &str, s: &str) {
    if s.is_empty() {
        return;
    }
    match block.get_mut(key) {
        Some(Value::String(t)) => t.push_str(s),
        _ => block[key] = Value::String(s.to_owned()),
    }
}

fn err_message(err: &Value) -> String {
    match err {
        Value::Object(map) => map.get("message").and_then(Value::as_str).unwrap_or("未知上游错误").to_owned(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}
