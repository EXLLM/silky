//! 接口原生的工具调用（function calling）与各家接口写法的转换。
//!
//! - 认服务商：按地址认出是哪家（`vendor_of`），决定接口写法（`dialect_for`）与工具走不走原生（`native_tools`）；
//! - 工具的说明：本地 agent 的工具与 MCP 的工具写成 JSON Schema（`ToolSpec`）随请求发出；
//! - 请求体：对话先按 OpenAI Chat Completions 的样子组好（backend.rs：消息、媒体、assistant 的 tool_calls、tool 角色的结果），
//!   再在这里换成目标接口的写法（`body`）：Anthropic Messages、Gemini、OpenAI Responses。
//!   消息上可以带两个私有字段，发出去之前去掉：`_native` 是这条回复原样传回用的原生记录（同一个接口、同一个模型时才带），
//!   `_reasoning` 是它的思考（Chat Completions 的几家要求把 reasoning_content 传回去）。
//!
//! 回复里的原生调用由网络层解成帧（见 stream_pipe 的 dialect.rs），在 view/chat/turn.rs 换成标记交给 ToolFilter：
//! 确认、审核、执行与标记写的调用走同一条路。保存的原文里也是标记，换回原生调用时以原生记录为准（见 backend.rs 的 native_history）。
//!
//! 只有本地 agent 与 MCP 的工具走原生：等待、分条发送、换形象这些要插在正文某一处的工具仍然是标记（为什么见 tools.rs 开头）

use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{json, Map, Value};
use stream_pipe::dialect::Dialect;
use stream_pipe::mcp::McpTool;

use crate::data::store::{ApiKind, ToolMode};

/// 跨接口换过来的 Gemini 调用没有思考签名：文档给的占位值，让它不校验
const GEMINI_SKIP_SIGNATURE: &str = "skip_thought_signature_validator";
/// Anthropic 要求写明回复上限，没填 max_tokens 时用它
const ANTHROPIC_MAX_TOKENS: u64 = 32_000;
/// 函数名的长度上限（OpenAI、智谱、通义都是 64）
const MAX_FN_NAME: usize = 64;

/// 服务商：同一种接口写法下的小差别（参数、要不要传回 reasoning_content）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Vendor {
    OpenAi,
    Anthropic,
    Gemini,
    DeepSeek,
    Kimi,
    Glm,
    Qwen,
    Mistral,
    /// 聚合平台：思考明细（reasoning_details）要原样传回
    OpenRouter,
    /// 中转、本机模型等认不出的
    Other,
}

impl Vendor {
    /// 思考模式下要把 reasoning_content 原样传回去的几家（Chat Completions）
    fn wants_reasoning(self) -> bool {
        matches!(self, Self::DeepSeek | Self::Kimi | Self::Glm | Self::Qwen)
    }

    /// Chat Completions 流式时认得 stream_options.include_usage 的几家
    fn reports_usage(self) -> bool {
        matches!(self, Self::OpenAi | Self::DeepSeek | Self::Kimi | Self::Glm | Self::Qwen | Self::OpenRouter)
    }

    /// tool 消息要带函数名的几家（其余的去掉 name）
    fn keeps_tool_name(self) -> bool {
        matches!(self, Self::Kimi | Self::Mistral)
    }
}

/// 按主机名认服务商
pub(crate) fn vendor_of(host: &str) -> Vendor {
    let h = host.to_ascii_lowercase();
    let is = |d: &str| h == d || h.ends_with(&format!(".{d}"));
    if is("openai.com") {
        Vendor::OpenAi
    } else if is("anthropic.com") {
        Vendor::Anthropic
    } else if is("generativelanguage.googleapis.com") {
        Vendor::Gemini
    } else if is("deepseek.com") {
        Vendor::DeepSeek
    } else if is("moonshot.cn") || is("moonshot.ai") || is("kimi.com") {
        Vendor::Kimi
    } else if is("bigmodel.cn") || is("z.ai") {
        Vendor::Glm
    } else if is("aliyuncs.com") {
        Vendor::Qwen
    } else if is("mistral.ai") {
        // api.mistral.ai、codestral.mistral.ai 等
        Vendor::Mistral
    } else if is("openrouter.ai") {
        Vendor::OpenRouter
    } else {
        Vendor::Other
    }
}

/// 接口写法。自动：Anthropic 官方与各家的 Anthropic 兼容地址（路径里有 /anthropic）走 Messages，
/// Gemini 官方地址走 generateContent（它的 OpenAI 兼容地址 /openai 除外），OpenAI 官方走 Responses
/// （新的旗舰模型在 Chat Completions 上不能调用工具），别的都按 Chat Completions
pub(crate) fn dialect_for(kind: ApiKind, host: &str, base_path: &str) -> Dialect {
    match kind {
        ApiKind::Chat => Dialect::Chat,
        ApiKind::Responses => Dialect::Responses,
        ApiKind::Anthropic => Dialect::Anthropic,
        ApiKind::Gemini => Dialect::Gemini,
        ApiKind::Auto => {
            let path = base_path.to_ascii_lowercase();
            match vendor_of(host) {
                _ if path.split('/').any(|s| s == "anthropic") => Dialect::Anthropic,
                Vendor::Anthropic => Dialect::Anthropic,
                Vendor::Gemini if !path.split('/').any(|s| s == "openai") => Dialect::Gemini,
                Vendor::OpenAi => Dialect::Responses,
                _ => Dialect::Chat,
            }
        }
    }
}

/// 写法定了以后 API 根路径要补的部分：Gemini 是 /v1beta，Anthropic 的兼容地址（如 …/anthropic）后面还有 /v1
pub(crate) fn fix_base_path(dialect: Dialect, url: &str, base: &str) -> String {
    match dialect {
        Dialect::Gemini if !url_has_path(url) => "/v1beta".to_owned(),
        Dialect::Anthropic if !base.ends_with("/v1") => format!("{base}/v1"),
        _ => base.to_owned(),
    }
}

/// 用户填的地址有没有写路径
fn url_has_path(url: &str) -> bool {
    let rest = url.trim().split_once("://").map_or(url.trim(), |(_, r)| r);
    rest.find('/').is_some_and(|i| !rest[i..].trim_matches('/').is_empty())
}

/// 工具走不走原生调用。自动：认得出的服务商用原生，中转与本机模型用标记（它们未必支持，或者流式时支持得不完整）
pub(crate) fn native_tools(mode: ToolMode, dialect: Dialect, vendor: Vendor) -> bool {
    match mode {
        ToolMode::Native => true,
        ToolMode::Markup => false,
        ToolMode::Auto => dialect != Dialect::Chat || vendor != Vendor::Other,
    }
}

/// 聊天用的这套配置，工具走不走原生调用（提示词怎么写、请求带不带工具都看它）
pub(crate) fn native_for(s: &crate::data::store::Settings) -> bool {
    let Ok(t) = stream_pipe::net::NetTarget::from_url(&s.chat_url()) else { return false;
    };
    let dialect = dialect_for(s.api_kind, &t.host, &t.base_path);
    // 文本补全没有原生的函数调用：工具总是走标记
    native_tools(s.tool_mode, dialect, vendor_of(&t.host))
}

/// 这套接口配置的指纹：原生记录只在同一个接口、同一个模型上原样传回（思考签名换了模型就不认）
pub(crate) fn fingerprint(dialect: Dialect, host: &str, model: &str) -> String {
    format!("{}|{host}|{model}", dialect_key(dialect))
}

pub(crate) fn dialect_key(d: Dialect) -> &'static str {
    match d {
        Dialect::Chat => "chat",
        Dialect::Responses => "responses",
        Dialect::Anthropic => "anthropic",
        Dialect::Gemini => "gemini",
    }
}

// —— 工具的说明 ——

/// 随请求发出的一个工具
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToolSpec {
    pub(crate) name: String,
    pub(crate) description: String,
    /// 参数的 JSON Schema（一个 object）
    pub(crate) schema: Value,
}

/// 原生调用的函数名对应哪个工具
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    /// 本地 agent 的工具（名字就是工具名）
    Agent,
    /// MCP 服务器上的工具
    Mcp { server: String, tool: String },
}

/// 这次请求带的工具，以及函数名怎么认回来
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ToolSet {
    pub(crate) specs: Vec<ToolSpec>,
    pub(crate) targets: BTreeMap<String, Target>,
}

impl ToolSet {
    pub(crate) fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    pub(crate) fn add_agent(&mut self, specs: Vec<ToolSpec>) {
        for s in specs {
            self.targets.insert(s.name.clone(), Target::Agent);
            self.specs.push(s);
        }
    }

    /// MCP 的工具：函数名写成 `mcp__服务器__工具`，只留字母、数字、下划线、连字符，超长截断；撞名的加序号
    pub(crate) fn add_mcp(&mut self, servers: &[(String, Vec<McpTool>)]) {
        for (server, tools) in servers {
            for t in tools {
                let base = fn_name(&format!("mcp__{server}__{}", t.name));
                let mut name = base.clone();
                let mut n = 2;
                while self.targets.contains_key(&name) {
                    let tail = format!("_{n}");
                    name = format!("{}{tail}", cut(&base, MAX_FN_NAME - tail.len()));
                    n += 1;
                }
                let schema = if t.schema.is_object() { t.schema.clone() } else { json!({ "type": "object", "properties": {} }) };
                self.targets.insert(name.clone(), Target::Mcp { server: server.clone(), tool: t.name.clone() });
                self.specs.push(ToolSpec { name, description: t.description.clone(), schema });
            }
        }
    }
}

fn cut(s: &str, max: usize) -> &str {
    &s[..s.len().min(max)]
}

/// 合法的函数名：字母、数字、下划线、连字符，至多 64 个
fn fn_name(raw: &str) -> String {
    let s: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    cut(&s, MAX_FN_NAME).to_owned()
}

/// Anthropic 的调用 id 只能有字母、数字、下划线、连字符：别家的 id（Kimi 的 `search:0`）换过去时替换掉，结果那边用同一个函数
pub(crate) fn safe_id(id: &str) -> String {
    let s: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if s.is_empty() { "call".to_owned() } else { s }
}

/// Mistral 的调用 id 是 9 位字母数字（文档示例如 `D681PevKs`；mistral-common 的校验 `^[a-zA-Z0-9]{9}$` 同此，
/// tool 消息的 tool_call_id 也要过它）。合规的原样用；别家的（`call_…`、`search:0`）按 FNV-1a 哈希换成 9 位 base62。
/// 同一个 id 总是换成同一个，调用与结果都经这里换，成对的仍然对得上
pub(crate) fn mistral_id(id: &str) -> String {
    const B62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    if id.len() == 9 && id.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return id.to_owned();
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    // 62^9 远小于 u64 的范围，取模后正好 9 位
    let mut n = h % 62u64.pow(9);
    let mut out = [0u8; 9];
    for slot in out.iter_mut().rev() {
        *slot = B62[(n % 62) as usize];
        n /= 62;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 本地 agent 工具的参数说明（名字、类型、必填、说明）写成 JSON Schema。数组的元素类型说明里写着，这里不细分
pub(crate) fn schema_of(params: &[(&str, &str, bool, String)]) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for (name, ty, req, desc) in params {
        let mut p = json!({ "type": ty, "description": desc });
        if *ty == "array" {
            p["items"] = json!({});
        }
        props.insert((*name).to_owned(), p);
        if *req {
            required.push(Value::String((*name).to_owned()));
        }
    }
    json!({ "type": "object", "properties": props, "required": required })
}

// —— 原生记录 ——

/// 一条回复里的原生调用（换接口、换模型时按它重建调用）
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeCall {
    pub(crate) id: String,
    pub(crate) name: String,
    /// 参数（JSON 文本）
    pub(crate) args: String,
}

/// 保存的原生记录：`{"d": 接口写法, "by": 指纹, "v": 网络层给的记录}`
pub(crate) fn wrap_record(dialect: Dialect, by: &str, v: Value) -> Value {
    json!({ "d": dialect_key(dialect), "by": by, "v": v })
}

/// 记录里的调用，按出现的顺序
pub(crate) fn record_calls(rec: &Value) -> Vec<NativeCall> {
    let v = &rec["v"];
    let s = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let list = |k: &str| v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    match rec["d"].as_str().unwrap_or_default() {
        "chat" => list("tool_calls")
            .iter()
            .map(|c| NativeCall { id: s(c, "id"), name: s(&c["function"], "name"), args: s(&c["function"], "arguments") })
            .collect(),
        "anthropic" => list("content")
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .map(|b| NativeCall { id: s(b, "id"), name: s(b, "name"), args: b["input"].to_string() })
            .collect(),
        "gemini" => list("parts")
            .iter()
            .filter_map(|p| {
                let fc = p.get("functionCall")?;
                let id = fc.get("id").and_then(Value::as_str).or_else(|| p.get("_id").and_then(Value::as_str)).unwrap_or_default();
                Some(NativeCall { id: id.to_owned(), name: s(fc, "name"), args: fc.get("args").map_or_else(|| "{}".to_owned(), Value::to_string) })
            })
            .collect(),
        "responses" => list("output")
            .iter()
            .filter(|i| i["type"] == "function_call")
            .map(|i| NativeCall { id: s(i, "call_id"), name: s(i, "name"), args: s(i, "arguments") })
            .collect(),
        _ => Vec::new(),
    }
}

/// 记录里的思考文字（Chat Completions 的几家要传回 reasoning_content；换接口时只能带上文字）
pub(crate) fn record_reasoning(rec: &Value) -> Option<String> {
    let v = &rec["v"];
    let joined = |items: Vec<&str>| Some(items.concat()).filter(|s| !s.is_empty());
    let list = |k: &str| v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    match rec["d"].as_str().unwrap_or_default() {
        "chat" => v["reasoning_content"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
        "anthropic" => joined(list("content").iter().filter(|b| b["type"] == "thinking").filter_map(|b| b["thinking"].as_str()).collect()),
        "gemini" => joined(list("parts").iter().filter(|p| p["thought"] == true).filter_map(|p| p["text"].as_str()).collect()),
        "responses" => joined(
            list("output")
                .iter()
                .filter(|i| i["type"] == "reasoning")
                .flat_map(|i| i["summary"].as_array().map(Vec::as_slice).unwrap_or_default())
                .filter_map(|s| s["text"].as_str())
                .collect(),
        ),
        _ => None,
    }
}

// —— 请求体 ——

/// 组请求体要的东西：messages 是 Chat Completions 的写法（可带 `_native`、`_reasoning`，见模块说明）
pub(crate) struct Request<'a> {
    pub(crate) dialect: Dialect,
    pub(crate) vendor: Vendor,
    pub(crate) model: &'a str,
    pub(crate) messages: Vec<Value>,
    pub(crate) tools: &'a [ToolSpec],
    pub(crate) params: Map<String, Value>,
    /// Chat Completions 才看：关掉流式时一次拿回整段（带工具时总是流式）
    pub(crate) stream: bool,
    /// Anthropic：当前这一轮工具循环里的思考块原样传回。system、工具或前面的消息改过（折叠、裁剪）时不传：
    /// 前缀对不上，签名校验不过
    pub(crate) keep_thinking: bool,
}

/// 组好请求体
pub(crate) fn body(r: Request<'_>) -> Bytes {
    let v = match r.dialect {
        Dialect::Chat => chat_body(r),
        Dialect::Responses => responses_body(r),
        Dialect::Anthropic => anthropic_body(r),
        Dialect::Gemini => gemini_body(r),
    };
    Bytes::from(serde_json::to_vec(&v).expect("JSON 序列化不会失败"))
}

/// extra 并入顶层，不覆盖已经写好的键（同 stream_pipe 的 chat_body：一个叫 messages 的参数不能把对话换掉）
fn merge_params(top: &mut Map<String, Value>, params: Map<String, Value>) {
    for (k, v) in params {
        top.entry(k).or_insert(v);
    }
}

fn chat_body(r: Request<'_>) -> Value {
    let stream = r.stream || !r.tools.is_empty();
    let messages: Vec<Value> = r
        .messages
        .into_iter()
        .map(|mut m| {
            let Some(o) = m.as_object_mut() else { return m };
            let native = o.remove("_native");
            let reasoning = o.remove("_reasoning");
            let is_assistant = o.get("role").and_then(Value::as_str) == Some("assistant");
            let is_tool = o.get("role").and_then(Value::as_str) == Some("tool");
            // 同一个接口、同一个模型的原生记录才带得上：思考的文字（没有记录时用显示用的那份）
            let rc = native
                .as_ref()
                .and_then(|n| n["v"]["reasoning_content"].as_str().map(str::to_owned))
                .or_else(|| reasoning.and_then(|v| v.as_str().map(str::to_owned)))
                .filter(|s| !s.is_empty());
            if r.vendor.wants_reasoning() && is_assistant {
                if let Some(rc) = &rc {
                    o.insert("reasoning_content".into(), Value::String(rc.clone()));
                }
            }
            // Mistral 的思考模型：整条 assistant 消息（含思考块）要原样传回，删掉思考会明显变差（文档原话）
            if let (Vendor::Mistral, true, Some(rc)) = (r.vendor, is_assistant, &rc) {
                let mut parts = vec![json!({ "type": "thinking", "thinking": [{ "type": "text", "text": rc }], "closed": true })];
                let text = text_of(o.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() {
                    parts.push(json!({ "type": "text", "text": text }));
                }
                o.insert("content".into(), Value::Array(parts));
            }
            // OpenRouter 的思考明细原样传回（顺序与内容都不能改，只从同一个接口、模型的记录里取）
            if r.vendor == Vendor::OpenRouter && is_assistant {
                let details = native.as_ref().filter(|n| n["d"] == "chat").and_then(|n| n["v"]["reasoning_details"].as_array());
                if let Some(rd) = details {
                    o.insert("reasoning_details".into(), Value::Array(rd.clone()));
                }
            }
            // Mistral 的调用 id 有格式要求，调用与结果的 id 一起换，成对的仍然对得上
            if r.vendor == Vendor::Mistral {
                if let Some(list) = o.get_mut("tool_calls").and_then(Value::as_array_mut) {
                    for c in list.iter_mut() {
                        if let Some(id) = c.get("id").and_then(Value::as_str).map(mistral_id) {
                            c["id"] = json!(id);
                        }
                    }
                }
                if let Some(id) = o.get("tool_call_id").and_then(Value::as_str).map(mistral_id) {
                    o.insert("tool_call_id".into(), json!(id));
                }
            }
            if !r.vendor.keeps_tool_name() && is_tool {
                o.remove("name");
            }
            m
        })
        .collect();
    let mut top = Map::new();
    top.insert("model".into(), json!(r.model));
    top.insert("messages".into(), Value::Array(messages));
    top.insert("stream".into(), json!(stream));
    if !r.tools.is_empty() {
        let tools: Vec<Value> = r
            .tools
            .iter()
            .map(|t| {
                let mut f = json!({ "name": t.name, "description": t.description, "parameters": t.schema });
                // Kimi 的 strict 默认开着：这些 schema 有可选参数，过不了严格模式
                if r.vendor == Vendor::Kimi {
                    f["strict"] = json!(false);
                }
                json!({ "type": "function", "function": f })
            })
            .collect();
        top.insert("tools".into(), Value::Array(tools));
        // 智谱流式时不加它就不分片下发调用（百炼上不加根本收不到 tool_calls）
        if r.vendor == Vendor::Glm || r.model.to_ascii_lowercase().starts_with("glm-") {
            top.insert("tool_stream".into(), json!(true));
        }
    }
    // 流式时用量默认不报：这几家认得 stream_options，最后一个事件带上用量（见 data/usage.rs）。
    // 认不出的服务商不加：有的中转、本机模型见到不认识的参数直接拒绝
    if stream && r.vendor.reports_usage() {
        top.insert("stream_options".into(), json!({ "include_usage": true }));
    }
    merge_params(&mut top, r.params);
    Value::Object(top)
}

/// data URL → (mime, base64)
fn data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (mime, data) = rest.split_once(";base64,")?;
    Some((mime, data))
}

/// Chat Completions 一条消息的内容：字符串，或多段（text、image_url、video_url、input_audio）
fn parts_of(content: &Value) -> Vec<Value> {
    match content {
        Value::String(s) if s.is_empty() => Vec::new(),
        Value::String(s) => vec![json!({ "type": "text", "text": s })],
        Value::Array(a) => a.clone(),
        _ => Vec::new(),
    }
}

/// 一段媒体的 (mime, base64)
fn media_of(p: &Value) -> Option<(String, String)> {
    match p["type"].as_str()? {
        "image_url" | "video_url" => {
            let key = p["type"].as_str()?;
            let (mime, data) = data_url(p[key]["url"].as_str()?)?;
            Some((mime.to_owned(), data.to_owned()))
        }
        "input_audio" => {
            let fmt = p["input_audio"]["format"].as_str().unwrap_or("mp3");
            Some((format!("audio/{}", if fmt == "m4a" { "mp4" } else { fmt }), p["input_audio"]["data"].as_str()?.to_owned()))
        }
        _ => None,
    }
}

fn text_of(content: &Value) -> String {
    parts_of(content).iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// Chat Completions 的调用列表
fn calls_of(m: &Value) -> Vec<NativeCall> {
    let s = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    m["tool_calls"]
        .as_array()
        .map(|a| {
            a.iter().map(|c| NativeCall { id: s(c, "id"), name: s(&c["function"], "name"), args: s(&c["function"], "arguments") }).collect()
        })
        .unwrap_or_default()
}

fn args_value(args: &str) -> Value {
    match serde_json::from_str::<Value>(args) {
        Ok(v @ Value::Object(_)) => v,
        _ => json!({}),
    }
}

/// 这条 assistant 消息带的、属于 dialect 的原生记录
fn record_for(m: &Value, dialect: Dialect) -> Option<&Value> {
    m.get("_native").filter(|n| n["d"] == dialect_key(dialect)).map(|n| &n["v"])
}

/// 系统提示词并成一段
fn system_text(messages: &[Value]) -> String {
    messages.iter().filter(|m| m["role"] == "system").map(|m| text_of(&m["content"])).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn anthropic_body(r: Request<'_>) -> Value {
    let system = system_text(&r.messages);
    let mut out: Vec<Value> = Vec::new();
    let push = |out: &mut Vec<Value>, role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        match out.last_mut() {
            Some(last) if last["role"] == role => last["content"].as_array_mut().expect("content 是数组").extend(blocks),
            _ => out.push(json!({ "role": role, "content": blocks })),
        }
    };
    for m in &r.messages {
        match m["role"].as_str().unwrap_or_default() {
            "assistant" => {
                let blocks = match record_for(m, Dialect::Anthropic).and_then(|v| v["content"].as_array()) {
                    Some(b) => b.clone(),
                    None => {
                        let mut b = Vec::new();
                        let text = text_of(&m["content"]);
                        if !text.trim().is_empty() {
                            b.push(json!({ "type": "text", "text": text }));
                        }
                        for c in calls_of(m) {
                            b.push(json!({ "type": "tool_use", "id": safe_id(&c.id), "name": c.name, "input": args_value(&c.args) }));
                        }
                        b
                    }
                };
                push(&mut out, "assistant", blocks);
            }
            "tool" => {
                let id = safe_id(m["tool_call_id"].as_str().unwrap_or_default());
                let text = text_of(&m["content"]);
                let block = json!({ "type": "tool_result", "tool_use_id": id, "content": if text.is_empty() { "(empty)".to_owned() } else { text } });
                // 结果要排在这条 user 消息的最前面
                match out.last_mut() {
                    Some(last) if last["role"] == "user" => {
                        let c = last["content"].as_array_mut().expect("content 是数组");
                        let at = c.iter().take_while(|b| b["type"] == "tool_result").count();
                        c.insert(at, block);
                    }
                    _ => out.push(json!({ "role": "user", "content": [block] })),
                }
            }
            "user" => {
                let blocks = parts_of(&m["content"])
                    .iter()
                    .filter_map(|p| match p["type"].as_str()? {
                        "text" => p["text"].as_str().filter(|t| !t.is_empty()).map(|t| json!({ "type": "text", "text": t })),
                        _ => {
                            let (mime, data) = media_of(p)?;
                            match mime.as_str() {
                                m if m.starts_with("image/") => Some(json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } })),
                                "application/pdf" => Some(json!({ "type": "document", "source": { "type": "base64", "media_type": mime, "data": data } })),
                                _ => Some(json!({ "type": "text", "text": format!("[{mime} attachment not sent: this API does not accept it]") })),
                            }
                        }
                    })
                    .collect();
                push(&mut out, "user", blocks);
            }
            _ => {}
        }
    }
    // 思考块只在当前这一轮工具循环里传回（最后一条不带结果的 user 消息之后）；更早的去掉（文档允许去掉最早的那些）
    let start = out.iter().rposition(|m| m["role"] == "user" && !m["content"].as_array().is_some_and(|c| c.iter().any(|b| b["type"] == "tool_result"))).unwrap_or(0);
    for (i, m) in out.iter_mut().enumerate() {
        if m["role"] != "assistant" || (i > start && r.keep_thinking) {
            continue;
        }
        let c = m["content"].as_array_mut().expect("content 是数组");
        c.retain(|b| !matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")));
        if c.is_empty() {
            c.push(json!({ "type": "text", "text": "…" }));
        }
    }
    let mut top = Map::new();
    top.insert("model".into(), json!(r.model));
    if !system.is_empty() {
        top.insert("system".into(), json!(system));
    }
    top.insert("messages".into(), Value::Array(out));
    top.insert("stream".into(), json!(true));
    if !r.tools.is_empty() {
        let tools: Vec<Value> = r.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.schema })).collect();
        top.insert("tools".into(), Value::Array(tools));
    }
    let mut params = r.params;
    let max = params.remove("max_tokens").and_then(|v| v.as_u64()).unwrap_or(ANTHROPIC_MAX_TOKENS);
    top.insert("max_tokens".into(), json!(max));
    for k in ["presence_penalty", "frequency_penalty", "seed", "reasoning_effort"] {
        params.remove(k);
    }
    merge_params(&mut top, params);
    Value::Object(top)
}

fn gemini_body(r: Request<'_>) -> Value {
    let system = system_text(&r.messages);
    let mut contents: Vec<Value> = Vec::new();
    // 调用 id → 函数名（functionResponse 要写名字）、原来的调用带没带 id
    let mut names: BTreeMap<String, (String, bool)> = BTreeMap::new();
    let push = |out: &mut Vec<Value>, role: &str, parts: Vec<Value>, front: bool| {
        if parts.is_empty() {
            return;
        }
        match out.last_mut() {
            Some(last) if last["role"] == role => {
                let p = last["parts"].as_array_mut().expect("parts 是数组");
                if front {
                    let at = p.iter().take_while(|x| x.get("functionResponse").is_some()).count();
                    for (i, x) in parts.into_iter().enumerate() {
                        p.insert(at + i, x);
                    }
                } else {
                    p.extend(parts);
                }
            }
            _ => out.push(json!({ "role": role, "parts": parts })),
        }
    };
    for m in &r.messages {
        match m["role"].as_str().unwrap_or_default() {
            "assistant" => {
                let parts = match record_for(m, Dialect::Gemini).and_then(|v| v["parts"].as_array()) {
                    Some(p) => p
                        .iter()
                        .map(|p| {
                            let mut p = p.clone();
                            if let Some(fc) = p.get("functionCall") {
                                let id = fc.get("id").and_then(Value::as_str).or_else(|| p.get("_id").and_then(Value::as_str)).unwrap_or_default().to_owned();
                                let name = fc.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                                names.insert(id, (name, fc.get("id").is_some()));
                            }
                            if let Some(o) = p.as_object_mut() {
                                o.remove("_id");
                            }
                            p
                        })
                        .collect(),
                    None => {
                        let mut p = Vec::new();
                        let text = text_of(&m["content"]);
                        if !text.trim().is_empty() {
                            p.push(json!({ "text": text }));
                        }
                        for (i, c) in calls_of(m).into_iter().enumerate() {
                            names.insert(c.id.clone(), (c.name.clone(), false));
                            let mut part = json!({ "functionCall": { "name": c.name, "args": args_value(&c.args) } });
                            // 每一步的第一个调用要带签名；别的接口换过来的没有，用文档给的占位值
                            if i == 0 {
                                part["thoughtSignature"] = json!(GEMINI_SKIP_SIGNATURE);
                            }
                            p.push(part);
                        }
                        p
                    }
                };
                push(&mut contents, "model", parts, false);
            }
            "tool" => {
                let id = m["tool_call_id"].as_str().unwrap_or_default();
                let (name, with_id) = names.get(id).cloned().unwrap_or_else(|| (m["name"].as_str().unwrap_or_default().to_owned(), false));
                let mut fr = json!({ "name": name, "response": { "result": text_of(&m["content"]) } });
                if with_id {
                    fr["id"] = json!(id);
                }
                push(&mut contents, "user", vec![json!({ "functionResponse": fr })], true);
            }
            "user" => {
                let parts = parts_of(&m["content"])
                    .iter()
                    .filter_map(|p| match p["type"].as_str()? {
                        "text" => p["text"].as_str().filter(|t| !t.is_empty()).map(|t| json!({ "text": t })),
                        _ => media_of(p).map(|(mime, data)| json!({ "inlineData": { "mimeType": mime, "data": data } })),
                    })
                    .collect();
                push(&mut contents, "user", parts, false);
            }
            _ => {}
        }
    }
    let mut top = Map::new();
    if !system.is_empty() {
        top.insert("systemInstruction".into(), json!({ "parts": [{ "text": system }] }));
    }
    top.insert("contents".into(), Value::Array(contents));
    if !r.tools.is_empty() {
        let decls: Vec<Value> = r.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "parametersJsonSchema": t.schema })).collect();
        top.insert("tools".into(), json!([{ "functionDeclarations": decls }]));
    }
    // 采样参数放进 generationConfig，名字换成驼峰
    let mut params = r.params;
    let mut gen = Map::new();
    for (from, to) in [
        ("temperature", "temperature"),
        ("top_p", "topP"),
        ("top_k", "topK"),
        ("max_tokens", "maxOutputTokens"),
        ("presence_penalty", "presencePenalty"),
        ("frequency_penalty", "frequencyPenalty"),
        ("seed", "seed"),
    ] {
        if let Some(v) = params.remove(from) {
            gen.insert(to.into(), v);
        }
    }
    if let Some(e) = params.remove("reasoning_effort").and_then(|v| v.as_str().map(str::to_ascii_uppercase)) {
        gen.insert("thinkingConfig".into(), json!({ "thinkingLevel": e }));
    }
    if !gen.is_empty() {
        top.insert("generationConfig".into(), Value::Object(gen));
    }
    merge_params(&mut top, params);
    Value::Object(top)
}

fn responses_body(r: Request<'_>) -> Value {
    let system = system_text(&r.messages);
    let mut input: Vec<Value> = Vec::new();
    for m in &r.messages {
        match m["role"].as_str().unwrap_or_default() {
            "assistant" => match record_for(m, Dialect::Responses).and_then(|v| v["output"].as_array()) {
                Some(items) => input.extend(items.iter().cloned()),
                None => {
                    let text = text_of(&m["content"]);
                    if !text.trim().is_empty() {
                        input.push(json!({ "role": "assistant", "content": text }));
                    }
                    for c in calls_of(m) {
                        input.push(json!({ "type": "function_call", "call_id": c.id, "name": c.name, "arguments": if c.args.is_empty() { "{}".to_owned() } else { c.args } }));
                    }
                }
            },
            "tool" => input.push(json!({ "type": "function_call_output", "call_id": m["tool_call_id"], "output": text_of(&m["content"]) })),
            "user" => {
                let content: Vec<Value> = parts_of(&m["content"])
                    .iter()
                    .filter_map(|p| match p["type"].as_str()? {
                        "text" => p["text"].as_str().filter(|t| !t.is_empty()).map(|t| json!({ "type": "input_text", "text": t })),
                        "image_url" => Some(json!({ "type": "input_image", "image_url": p["image_url"]["url"] })),
                        _ => media_of(p).map(|(mime, _)| json!({ "type": "input_text", "text": format!("[{mime} attachment not sent: this API does not accept it]") })),
                    })
                    .collect();
                if !content.is_empty() {
                    input.push(json!({ "role": "user", "content": content }));
                }
            }
            _ => {}
        }
    }
    let mut top = Map::new();
    top.insert("model".into(), json!(r.model));
    if !system.is_empty() {
        top.insert("instructions".into(), json!(system));
    }
    top.insert("input".into(), Value::Array(input));
    top.insert("stream".into(), json!(true));
    // 不在服务端存对话：推理内容以加密的形式交回来，下次原样传回
    top.insert("store".into(), json!(false));
    top.insert("include".into(), json!(["reasoning.encrypted_content"]));
    if !r.tools.is_empty() {
        let tools: Vec<Value> =
            r.tools.iter().map(|t| json!({ "type": "function", "name": t.name, "description": t.description, "parameters": t.schema, "strict": false })).collect();
        top.insert("tools".into(), Value::Array(tools));
    }
    let mut params = r.params;
    if let Some(v) = params.remove("max_tokens") {
        top.insert("max_output_tokens".into(), v);
    }
    if let Some(e) = params.remove("reasoning_effort") {
        top.insert("reasoning".into(), json!({ "effort": e }));
    }
    for k in ["presence_penalty", "frequency_penalty", "seed", "top_k"] {
        params.remove(k);
    }
    merge_params(&mut top, params);
    Value::Object(top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendors_and_dialects_from_urls() {
        assert_eq!(vendor_of("api.deepseek.com"), Vendor::DeepSeek);
        assert_eq!(vendor_of("ws-1.cn-beijing.maas.aliyuncs.com"), Vendor::Qwen);
        assert_eq!(vendor_of("openai.com.evil.example"), Vendor::Other);
        assert_eq!(dialect_for(ApiKind::Auto, "api.anthropic.com", "/v1"), Dialect::Anthropic);
        assert_eq!(dialect_for(ApiKind::Auto, "api.deepseek.com", "/anthropic"), Dialect::Anthropic);
        assert_eq!(dialect_for(ApiKind::Auto, "generativelanguage.googleapis.com", "/v1beta"), Dialect::Gemini);
        assert_eq!(dialect_for(ApiKind::Auto, "generativelanguage.googleapis.com", "/v1beta/openai"), Dialect::Chat);
        assert_eq!(dialect_for(ApiKind::Auto, "api.openai.com", "/v1"), Dialect::Responses);
        assert_eq!(dialect_for(ApiKind::Auto, "openrouter.ai", "/api/v1"), Dialect::Chat);
        assert_eq!(fix_base_path(Dialect::Gemini, "https://generativelanguage.googleapis.com", "/v1"), "/v1beta");
        assert_eq!(fix_base_path(Dialect::Anthropic, "https://api.deepseek.com/anthropic", "/anthropic"), "/anthropic/v1");
        assert_eq!(fix_base_path(Dialect::Anthropic, "https://api.anthropic.com", "/v1"), "/v1");
    }

    #[test]
    fn mcp_names_are_valid_and_unique() {
        let tool = |n: &str| McpTool { name: n.into(), description: String::new(), schema: json!({ "type": "object" }) };
        let mut set = ToolSet::default();
        set.add_mcp(&[("my fs".into(), vec![tool("read.file"), tool("read_file")])]);
        let names: Vec<&str> = set.specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["mcp__my_fs__read_file", "mcp__my_fs__read_file_2"]);
        assert_eq!(set.targets["mcp__my_fs__read_file_2"], Target::Mcp { server: "my fs".into(), tool: "read_file".into() });
    }

    fn conversation() -> Vec<Value> {
        vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "assistant", "content": "looking", "tool_calls": [
                { "id": "search:0", "type": "function", "function": { "name": "read", "arguments": "{\"file_path\":\"a\"}" } }
            ] }),
            json!({ "role": "tool", "tool_call_id": "search:0", "name": "read", "content": "A" }),
            json!({ "role": "user", "content": "[系统通知] reminder" }),
        ]
    }

    fn req(dialect: Dialect, vendor: Vendor, messages: Vec<Value>) -> Value {
        let tools = [ToolSpec { name: "read".into(), description: "d".into(), schema: json!({ "type": "object" }) }];
        let b = body(Request { dialect, vendor, model: "m", messages, tools: &tools, params: Map::new(), stream: false, keep_thinking: true });
        serde_json::from_slice(&b).unwrap()
    }

    #[test]
    fn anthropic_puts_results_first_and_sanitizes_ids() {
        let v = req(Dialect::Anthropic, Vendor::Anthropic, conversation());
        assert_eq!(v["system"], "sys");
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[1]["content"][1]["id"], "search_0");
        assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(msgs[2]["content"][0]["tool_use_id"], "search_0");
        assert_eq!(msgs[2]["content"][1]["text"], "[系统通知] reminder");
        assert!(v["max_tokens"].as_u64().is_some());
    }

    #[test]
    fn anthropic_drops_thinking_outside_the_current_loop() {
        let rec = |t: &str| json!({ "d": "anthropic", "v": { "content": [{ "type": "thinking", "thinking": t, "signature": "s" }, { "type": "text", "text": "ok" }] } });
        let msgs = vec![
            json!({ "role": "user", "content": "q1" }),
            json!({ "role": "assistant", "content": "ok", "_native": rec("old") }),
            json!({ "role": "user", "content": "q2" }),
            json!({ "role": "assistant", "content": "ok", "_native": rec("new") }),
            json!({ "role": "user", "content": "q3" }),
        ];
        let v = req(Dialect::Anthropic, Vendor::Anthropic, msgs.clone());
        assert_eq!(v["messages"][1]["content"][0]["type"], "text");
        assert_eq!(v["messages"][3]["content"][0]["type"], "text");
        // 当前循环（最后一条 user 之后）没有 assistant：两条都去掉了。换成工具结果收尾时，最近那条保留
        let mut msgs = msgs;
        msgs[3]["_native"]["v"]["content"].as_array_mut().unwrap().push(json!({ "type": "tool_use", "id": "t1", "name": "read", "input": {} }));
        msgs[4] = json!({ "role": "tool", "tool_call_id": "t1", "content": "r" });
        let v = req(Dialect::Anthropic, Vendor::Anthropic, msgs);
        assert_eq!(v["messages"][1]["content"][0]["type"], "text");
        assert_eq!(v["messages"][3]["content"][0]["type"], "thinking");
    }

    #[test]
    fn gemini_names_results_and_signs_foreign_calls() {
        let v = req(Dialect::Gemini, Vendor::Gemini, conversation());
        let c = v["contents"].as_array().unwrap();
        assert_eq!(c[1]["role"], "model");
        assert_eq!(c[1]["parts"][1]["thoughtSignature"], GEMINI_SKIP_SIGNATURE);
        assert_eq!(c[2]["parts"][0]["functionResponse"]["name"], "read");
        assert!(c[2]["parts"][0]["functionResponse"].get("id").is_none());
        assert_eq!(c[2]["parts"][1]["text"], "[系统通知] reminder");
        assert_eq!(v["tools"][0]["functionDeclarations"][0]["name"], "read");
    }

    #[test]
    fn responses_and_chat_shapes() {
        let v = req(Dialect::Responses, Vendor::OpenAi, conversation());
        assert_eq!(v["instructions"], "sys");
        assert_eq!(v["input"][2]["type"], "function_call");
        assert_eq!(v["input"][3]["type"], "function_call_output");
        assert_eq!(v["store"], false);
        let mut msgs = conversation();
        msgs[2]["_reasoning"] = json!("thought");
        let v = req(Dialect::Chat, Vendor::DeepSeek, msgs.clone());
        assert_eq!(v["messages"][2]["reasoning_content"], "thought");
        assert!(v["messages"][3].get("name").is_none());
        assert_eq!(v["stream"], true);
        let v = req(Dialect::Chat, Vendor::Kimi, msgs.clone());
        assert_eq!(v["messages"][3]["name"], "read");
        assert_eq!(v["tools"][0]["function"]["strict"], false);
        let v = req(Dialect::Chat, Vendor::OpenAi, msgs);
        assert!(v["messages"][2].get("reasoning_content").is_none());
        assert!(v["messages"][2].get("_reasoning").is_none());
    }

    #[test]
    fn mistral_and_openrouter_vendors() {
        assert_eq!(vendor_of("api.mistral.ai"), Vendor::Mistral);
        assert_eq!(vendor_of("codestral.mistral.ai"), Vendor::Mistral);
        assert_eq!(vendor_of("mistral.ai.evil.example"), Vendor::Other);
        assert_eq!(vendor_of("openrouter.ai"), Vendor::OpenRouter);
        assert_eq!(dialect_for(ApiKind::Auto, "api.mistral.ai", "/v1"), Dialect::Chat);
        assert_eq!(dialect_for(ApiKind::Auto, "openrouter.ai", "/api/v1"), Dialect::Chat);
        assert!(native_tools(ToolMode::Auto, Dialect::Chat, Vendor::Mistral));
        assert!(native_tools(ToolMode::Auto, Dialect::Chat, Vendor::OpenRouter));
        assert!(!native_tools(ToolMode::Auto, Dialect::Chat, Vendor::Other));
    }

    #[test]
    fn mistral_ids_are_nine_alnum_and_stable() {
        let ok = |s: &str| s.len() == 9 && s.bytes().all(|c| c.is_ascii_alphanumeric());
        // 合规的原样保留
        assert_eq!(mistral_id("D681PevKs"), "D681PevKs");
        // 别家的 id 换成 9 位字母数字；同一个输入总是同一个输出，不同的输入换出不同的
        for raw in ["search:0", "call_1234xyz", "call_abc", "", "null", "a-very-long-tool-call-identifier-from-elsewhere"] {
            let id = mistral_id(raw);
            assert!(ok(&id), "{raw:?} -> {id:?}");
            assert_eq!(id, mistral_id(raw));
        }
        assert_ne!(mistral_id("search:0"), mistral_id("search:1"));
        assert_ne!(mistral_id("call_abc"), mistral_id("call_abd"));
    }

    #[test]
    fn mistral_pairs_match_after_id_mapping_and_keeps_tool_name() {
        let v = req(Dialect::Chat, Vendor::Mistral, conversation());
        let msgs = v["messages"].as_array().unwrap();
        let call_id = msgs[2]["tool_calls"][0]["id"].as_str().unwrap();
        assert!(call_id.len() == 9 && call_id.bytes().all(|c| c.is_ascii_alphanumeric()), "{call_id}");
        assert_ne!(call_id, "search:0");
        assert_eq!(msgs[3]["tool_call_id"], call_id, "调用与结果的 id 要对得上");
        assert_eq!(msgs[3]["name"], "read", "Mistral 的 tool 消息带函数名");
        // 同样的对话换到 OpenAI 写法上：id 不动，名字照旧去掉
        let v = req(Dialect::Chat, Vendor::OpenAi, conversation());
        assert_eq!(v["messages"][2]["tool_calls"][0]["id"], "search:0");
        assert!(v["messages"][3].get("name").is_none());
    }

    #[test]
    fn mistral_replays_thinking_chunks_before_text() {
        let mut msgs = conversation();
        msgs[2]["_reasoning"] = json!("先想");
        let v = req(Dialect::Chat, Vendor::Mistral, msgs.clone());
        let c = &v["messages"][2]["content"];
        assert_eq!(c[0]["type"], "thinking");
        assert_eq!(c[0]["thinking"][0]["text"], "先想");
        assert_eq!(c[1], json!({ "type": "text", "text": "looking" }));
        assert!(v["messages"][2].get("reasoning_content").is_none(), "Mistral 不发 reasoning_content");
        // 没有思考的消息照旧
        let v = req(Dialect::Chat, Vendor::Mistral, conversation());
        assert_eq!(v["messages"][2]["content"], "looking");
    }

    #[test]
    fn openrouter_replays_reasoning_details_only_from_same_endpoint() {
        let details = json!([{ "type": "reasoning.text", "text": "想", "signature": null, "id": "r1", "format": "anthropic-claude-v1", "index": 0 }]);
        let rec = |d: &str| json!({ "d": d, "by": "chat|openrouter.ai|m", "v": { "reasoning_details": details, "tool_calls": [] } });
        let mut msgs = conversation();
        msgs[2]["_native"] = rec("chat");
        msgs[2]["_reasoning"] = json!("想");
        let v = req(Dialect::Chat, Vendor::OpenRouter, msgs.clone());
        assert_eq!(v["messages"][2]["reasoning_details"], details);
        assert!(v["messages"][2].get("reasoning_content").is_none());
        assert!(v["messages"][2].get("_native").is_none());
        // 只有显示用的思考文字（没有同一接口的记录）时不传明细
        let mut msgs = conversation();
        msgs[2]["_reasoning"] = json!("想");
        let v = req(Dialect::Chat, Vendor::OpenRouter, msgs.clone());
        assert!(v["messages"][2].get("reasoning_details").is_none());
        // 别的接口写法的记录不算
        msgs[2]["_native"] = rec("anthropic");
        let v = req(Dialect::Chat, Vendor::OpenRouter, msgs);
        assert!(v["messages"][2].get("reasoning_details").is_none());
    }
}
