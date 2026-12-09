//! 请求与回复的数据：常量、上下文消息、请求与端点、请求体的组装、原生调用的历史、附件的图片、流式回复读完。

use std::borrow::Cow;
use std::time::Duration;

use bytes::Bytes;
use serde_json::{json, Value};
use stream_pipe::client::{ChatStream, StreamState, Wire};
use stream_pipe::dialect::{Dialect, FrameSplit, Piece, Tokens};
use stream_pipe::net::NetTarget;

use crate::ai::native::{self, ToolSpec, Vendor};
use crate::ai::preset::Layout;
use crate::data::store::{ApiKind, AttachKind, Attachment, MediaSettings, NativeMedia, Protocol, Recognizer, Settings, ToolMode};
use crate::data::{attach, usage};
use crate::text::markdown::strip_think;
use crate::text::message::Role;

use super::*;

/// 联网搜索取前几条结果
pub(super) const SEARCH_COUNT: usize = 5;

/// 不走对话的请求（总结、识别）的回复上限：模型陷进重复时不必一直等
pub(super) const MAX_COMPLETION_BYTES: usize = 1 << 20;
pub(super) const NO_KEY: &str = "none";
/// 交给识别模型的文件上限（MB）
pub(super) const MAX_RECOGNIZE_MB: u32 = 64;
/// 下载 Linux 系统包（只有 Android 用）：最大多少、最长多久（几十 MB，慢的网络上要几分钟）
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(super) const DOWNLOAD_MAX: usize = 512 << 20;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(super) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// 上下文里的一条消息
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CtxMsg {
    pub(crate) role: Role,
    pub(crate) text: String,
    /// 聊天模型直接收的媒体（原生多模态）
    pub(crate) media: Vec<Attachment>,
    /// 这条通知是哪次原生调用的结果（调用的 id）
    pub(crate) call: Option<String>,
    /// assistant 的原生记录（见 native.rs 的 wrap_record）：这条回复按原生调用传回时用
    pub(crate) native: Option<std::sync::Arc<Value>>,
}

impl CtxMsg {
    pub(crate) fn new(role: Role, text: String) -> Self {
        Self { role, text, media: Vec::new(), call: None, native: None }
    }
}

/// 发请求之前要先识别的一个附件
pub(crate) struct RecognizeJob {
    /// 附件在哪条消息上（消息 id、第几个），结果记回去
    pub(crate) msg: u64,
    pub(crate) index: usize,
    /// 这条消息在 history 里的位置，结果接在它的文字后面
    pub(crate) at: usize,
    pub(crate) att: Attachment,
}

pub(crate) struct ReplyRequest {
    pub(crate) settings: Settings,
    /// 按时间顺序，最后一条是本次的用户消息
    pub(crate) history: Vec<CtxMsg>,
    /// 拼好的提示词（见 prompt.rs），各是一条 system 消息
    pub(crate) system: Vec<String>,
    /// 用了对话预设时排好的提示词（见 preset.rs）：对话记录前后的、插进对话记录的。没用预设时是空的
    pub(crate) layout: Layout,
    pub(crate) recognize: Vec<RecognizeJob>,
    /// 走原生调用时随请求发出的工具；空的走标记
    pub(crate) tools: Vec<ToolSpec>,
    /// 本地 agent 与 MCP 标记的写法（开头, 结尾）：原生记录里有调用时，正文里对应的标记去掉
    pub(crate) call_tags: Vec<(String, String)>,
    /// 这一轮工具循环里 system 与工具一直没变（Anthropic 的思考块只在前缀没变时传回，见 native.rs）
    pub(crate) same_prefix: bool,
}

/// 一次不走对话的请求（总结、识别、审核、子代理）发到哪里
#[derive(Clone)]
pub(crate) struct Endpoint {
    pub(super) url: String,
    pub(super) key: String,
    pub(super) model: String,
    pub(super) protocol: Protocol,
    pub(super) kind: ApiKind,
    /// 工具走原生调用还是标记（子代理用，见 native()）
    pub(super) tool_mode: ToolMode,
}

impl Endpoint {
    /// 聊天用的接口。model 留空用当前模型
    pub(crate) fn chat(s: &Settings, model: &str) -> Self {
        let model = if model.trim().is_empty() { s.model.trim() } else { model.trim() };
        Self {
            url: s.chat_url(),
            key: s.api_key.trim().to_owned(),
            model: model.to_owned(),
            protocol: s.protocol,
            kind: s.api_kind,
            tool_mode: s.tool_mode,
        }
    }

    /// 保存的一套 API 配置（id 见 Settings::api_profiles）；0 或已经删掉了的用聊天当前那套
    pub(crate) fn profile(s: &Settings, id: u64) -> Self {
        match s.api_profiles.iter().find(|p| id != 0 && p.id == id) {
            Some(p) => Self {
                url: socket_url(&p.url, p.uds),
                key: p.key.trim().to_owned(),
                model: p.model.trim().to_owned(),
                protocol: p.protocol,
                kind: p.api_kind,
                tool_mode: p.tool_mode,
            },
            None => Self::chat(s, ""),
        }
    }

    /// 识别模型：地址留空时地址、Key 都沿用聊天的
    pub(super) fn recognizer(s: &Settings, r: &Recognizer) -> Self {
        let own_url = !r.url.trim().is_empty();
        let url = if own_url { r.url.trim().to_owned() } else { s.chat_url() };
        let key = if !own_url && r.key.trim().is_empty() { s.api_key.trim() } else { r.key.trim() };
        // 识别模型自己填了地址时按地址认写法，沿用聊天的地址时也沿用聊天的写法
        let kind = if own_url { ApiKind::Auto } else { s.api_kind };
        // 识别不带工具
        Self { url, key: key.to_owned(), model: r.model.trim().to_owned(), protocol: s.protocol, kind, tool_mode: ToolMode::Markup }
    }

    /// 这套接口带工具时走不走原生调用（同 native::native_for，按这套接口的地址认）
    pub(crate) fn native(&self) -> bool {
        let Ok(t) = NetTarget::from_url(&self.url) else { return false;
        };
        native::native_tools(self.tool_mode, native::dialect_for(self.kind, &t.host, &t.base_path), native::vendor_of(&t.host))
    }
}

/// 媒体在请求里的写法：OpenAI 的 image_url、input_audio，以及通义、智谱、豆包等用的 video_url
pub(super) fn media_part(a: &Attachment, e: &attach::Encoded, detail: &str) -> Value {
    let url = format!("data:{};base64,{}", e.mime, e.data);
    match a.kind {
        AttachKind::Video => json!({ "type": "video_url", "video_url": { "url": url } }),
        AttachKind::Audio => {
            let format = match e.mime.as_str() {
                "audio/wav" => "wav",
                "audio/ogg" => "ogg",
                "audio/flac" => "flac",
                "audio/mp4" => "m4a",
                _ => "mp3",
            };
            json!({ "type": "input_audio", "input_audio": { "data": e.data, "format": format } })
        }
        _ if matches!(detail, "low" | "high") => {
            json!({ "type": "image_url", "image_url": { "url": url, "detail": detail } })
        }
        _ => json!({ "type": "image_url", "image_url": { "url": url } }),
    }
}

/// 一条消息在请求体里的样子：没有媒体时 content 是字符串（所有接口都认），有媒体时是多段。
/// 读不了的媒体换成一句说明：一个文件不该让整条对话发不出去
pub(super) fn message_json(m: &CtxMsg, native: &NativeMedia) -> Value {
    let role = role_str(m.role);
    if m.media.is_empty() {
        return json!({ "role": role, "content": m.text });
    }
    let mut text = m.text.clone();
    let mut parts = Vec::with_capacity(m.media.len() + 1);
    for a in &m.media {
        match attach::encode(a, native) {
            Ok(e) => parts.push(media_part(a, &e, &native.detail)),
            Err(e) => {
                text.push_str(&format!("\n\n[附件没有发送：{e}]"));
            }
        }
    }
    parts.insert(0, json!({ "type": "text", "text": text }));
    json!({ "role": role, "content": parts })
}

/// 组装请求体。有媒体时要读文件、编 base64，在后台线程调用。chat：这套接口的写法、服务商与指纹（见 Chat）
pub(super) fn reply_body(req: &ReplyRequest, context: Option<&str>, chat: &Chat) -> Bytes {
    let s = &req.settings;
    let max = s.message_limit.context_bytes();
    let folded = fold_context(&req.history, max);
    let (task, kept) = trim_context(&folded, max);
    // 折过、裁过：前面的消息变了，Anthropic 的思考块签名对不上
    let cut = matches!(folded, Cow::Owned(_)) || task.is_some() || kept.len() < folded.len();
    let mut values: Vec<Value> =
        req.system.iter().map(String::as_str).chain(context).map(|c| json!({ "role": "system", "content": c })).collect();
    let head_at = values.len();
    if req.tools.is_empty() {
        let mut msgs = merge_runs((task, kept));
        attach_images(&mut msgs, &s.media);
        values.extend(msgs.iter().map(|m| message_json(m, &s.media.native)));
    } else {
        let mut msgs: Vec<Cow<'_, CtxMsg>> = task.into_iter().chain(kept).map(Cow::Borrowed).collect();
        attach_images(&mut msgs, &s.media);
        values.extend(native_history(&msgs, &req.call_tags, &chat.by, &s.media.native));
    }
    place_layout(&mut values, head_at, &req.layout);
    native::body(native::Request {
        dialect: chat.dialect,
        vendor: chat.vendor,
        model: s.model.trim(),
        messages: values,
        tools: &req.tools,
        params: s.params.to_map(),
        stream: s.page.streaming,
        keep_thinking: req.same_prefix && !cut,
    })
}

/// 正文里去掉原生调用换成的标记（starts/ends 是本地 agent 与 MCP 的写法）：调用另外按原生的写法发
pub(super) fn strip_calls(text: &str, tags: &[(String, String)]) -> String {
    let mut out = text.to_owned();
    for (start, end) in tags {
        let mut from = 0;
        while let Some(i) = out[from..].find(start.as_str()).map(|i| from + i) {
            let Some(j) = out[i + start.len()..].find(end.as_str()).map(|j| i + start.len() + j + end.len()) else { break;
            };
            out.replace_range(i..j, "");
            from = i;
        }
    }
    out.trim().to_owned()
}

/// 走原生调用时的上下文（Chat Completions 的写法，native.rs 再换成目标接口的）：
/// 同一方连着的几条并成一条；回复带原生记录的，其中的调用写成 tool_calls，紧跟着的通知里是这些调用结果的写成 tool 消息，
/// 每个调用都要有结果（没有的补一句）。别的通知照旧是 user 消息。by：这套接口的指纹，记录是它写的才原样传回
pub(super) fn native_history(msgs: &[Cow<'_, CtxMsg>], tags: &[(String, String)], by: &str, media: &NativeMedia) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut i = 0;
    // 上一条回复里还没有结果的调用：(id, 函数名)
    let mut open: Vec<(String, String)> = Vec::new();
    let close = |out: &mut Vec<Value>, open: &mut Vec<(String, String)>| {
        for (id, name) in open.drain(..) {
            out.push(json!({ "role": "tool", "tool_call_id": id, "name": name, "content": "(no result: the call did not run)" }));
        }
    };
    while i < msgs.len() {
        let role = msgs[i].role;
        let run: Vec<&CtxMsg> = msgs[i..].iter().take_while(|m| m.role == role).map(|m| &**m).collect();
        i += run.len();
        if role == Role::Assistant {
            close(&mut out, &mut open);
            let rec = run.iter().rev().find_map(|m| m.native.as_deref());
            let calls = rec.map(native::record_calls).unwrap_or_default();
            let text: Vec<&str> = run.iter().map(|m| m.text.as_str()).filter(|t| !t.is_empty()).collect();
            let text = text.join("\n");
            let text = if calls.is_empty() { text } else { strip_calls(&text, tags) };
            let mut m = json!({ "role": "assistant", "content": text });
            if !calls.is_empty() {
                let list: Vec<Value> = calls
                    .iter()
                    .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": if c.args.is_empty() { "{}" } else { c.args.as_str() } } }))
                    .collect();
                m["tool_calls"] = Value::Array(list);
                open = calls.into_iter().map(|c| (c.id, c.name)).collect();
            }
            if let Some(rec) = rec {
                if rec["by"] == by {
                    // 同一套 Chat Completions 接口：调用原样传回（Gemini 的兼容接口在调用上带着思考签名 extra_content）
                    if let Some(list) = rec["v"]["tool_calls"].as_array().filter(|_| rec["d"] == "chat") {
                        m["tool_calls"] = Value::Array(list.clone());
                    }
                    m["_native"] = rec.clone();
                }
                if let Some(r) = native::record_reasoning(rec) {
                    m["_reasoning"] = Value::String(r);
                }
            }
            out.push(m);
            continue;
        }
        // 用户这边：先是上一条回复里那些调用的结果，再是别的
        let mut rest = CtxMsg::new(Role::User, String::new());
        for m in run {
            let hit = m.call.as_ref().and_then(|id| open.iter().position(|(o, _)| o == id));
            match hit {
                Some(k) => {
                    let (id, name) = open.remove(k);
                    out.push(json!({ "role": "tool", "tool_call_id": id, "name": name, "content": m.text }));
                    rest.media.extend(m.media.iter().cloned());
                }
                None => {
                    if !rest.text.is_empty() {
                        rest.text.push('\n');
                    }
                    rest.text.push_str(&m.text);
                    rest.media.extend(m.media.iter().cloned());
                }
            }
        }
        close(&mut out, &mut open);
        if !rest.text.is_empty() || !rest.media.is_empty() {
            out.push(message_json(&rest, media));
        }
    }
    close(&mut out, &mut open);
    out
}

/// 一套聊天接口：写法、服务商、指纹（原生记录只在同一个指纹下原样传回）
#[derive(Clone)]
pub(crate) struct Chat {
    pub(crate) dialect: Dialect,
    pub(crate) vendor: Vendor,
    pub(crate) by: String,
}

/// 聊天接口的连接目标：在 target_for 之上定下写法、补全根路径、Gemini 把模型写进路径
pub(crate) fn chat_target(url: &str, protocol: Protocol, kind: ApiKind, model: &str) -> Result<(NetTarget, Wire, Chat), String> {
    let (mut target, wire) = target_for(url, protocol)?;
    let dialect = native::dialect_for(kind, &target.host, &target.base_path);
    target.base_path = native::fix_base_path(dialect, url, &target.base_path);
    target.dialect = dialect;
    target.model = model.trim().to_owned();
    let vendor = native::vendor_of(&target.host);
    let by = native::fingerprint(dialect, &target.host, model.trim());
    Ok((target, wire, Chat { dialect, vendor, by }))
}

/// 本地工具结果里的图片记号（read 读到图片、fetch 拿回图片，见 agent.rs 的 IMAGE_MARK）换成图片本身：
/// 最近几张（同附件，按 native.keep）作为这条消息的媒体发出去，更早的、模型不收图片的只留一句说明。
/// 在折叠、裁剪之后做：折起来的旧结果里已经没有记号了。
/// 网页、命令输出里也可能写着记号，能发出去的只有真是图片的文件：等于 AI 自己用 read 看了它，read 本来就不用确认
pub(super) fn attach_images(msgs: &mut [Cow<'_, CtxMsg>], media: &MediaSettings) {
    let (open, close) = crate::ai::agent::IMAGE_MARK;
    let see = media.native_for(AttachKind::Image);
    let mut left = media.native.keep as usize;
    for m in msgs.iter_mut().rev() {
        if m.role != Role::User || !m.text.contains(open) {
            continue;
        }
        let m = m.to_mut();
        // 记号的位置与路径
        let mut marks = Vec::new();
        let mut from = 0;
        while let Some(i) = m.text[from..].find(open).map(|i| from + i) {
            let Some(j) = m.text[i + open.len()..].find(close).map(|j| i + open.len() + j) else { break;
            };
            marks.push((i, j + close.len(), m.text[i + open.len()..j].to_owned()));
            from = j + close.len();
        }
        let mut found = Vec::with_capacity(marks.len());
        for (i, end, path) in marks.into_iter().rev() {
            let format = std::fs::File::open(&path).ok().and_then(|mut f| {
                let mut head = [0u8; 32];
                let n = std::io::Read::read(&mut f, &mut head).ok()?;
                image::guess_format(&head[..n]).ok()
            });
            let line = match format.and_then(|f| f.to_mime_type().starts_with("image/").then_some(f)) {
                None => format!("[image {path}: not sent, it is no longer an image file]"),
                Some(_) if !see => format!("[image {path}: not sent, the model is not set up to accept images (Settings → media input)]"),
                Some(_) if left == 0 => format!("[image {path}: no longer attached; read it again to look at it]"),
                Some(f) => {
                    left -= 1;
                    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
                    let name = std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
                    found.push(Attachment { name, path: path.clone(), mime: f.to_mime_type().to_owned(), kind: AttachKind::Image, size, ..Attachment::default() });
                    format!("[image {path}: attached]")
                }
            };
            m.text.replace_range(i..end, &line);
        }
        found.reverse();
        m.media.extend(found);
    }
}

/// 子代理的上下文（JSON 消息）里的图片记号同样换成图片（见 attach_images）
pub(crate) fn attach_image_values(msgs: &mut [Value], media: &MediaSettings) {
    let open = crate::ai::agent::IMAGE_MARK.0;
    let mut ctx: Vec<Cow<'_, CtxMsg>> = msgs
        .iter()
        .map(|v| {
            let text = v["content"].as_str().filter(|t| v["role"] == "user" && t.contains(open)).unwrap_or_default();
            Cow::Owned(CtxMsg::new(Role::User, text.to_owned()))
        })
        .collect();
    attach_images(&mut ctx, media);
    for (v, m) in msgs.iter_mut().zip(ctx) {
        if !m.text.is_empty() {
            *v = message_json(&m, &media.native);
        }
    }
}

/// 带工具的一次不进对话的回复（子代理）：正文、原生调用、原生记录（同 native::wrap_record，没有时为 None）
pub(crate) struct NativeReply {
    pub(crate) text: String,
    pub(crate) calls: Vec<native::NativeCall>,
    pub(crate) record: Option<Value>,
    /// 接口报的用量；没报为 None
    pub(crate) usage: Option<Tokens>,
}

/// 按字数估一段请求的输入 token：只数文字，图片、音频的 base64 不算（见 data/usage.rs 的 guess_tokens）
pub(super) fn guess_values(v: &[Value]) -> u64 {
    pub(super) fn walk(v: &Value) -> u64 {
        match v {
            Value::String(s) if s.starts_with("data:") => 0,
            Value::String(s) => usage::guess_tokens(s),
            Value::Array(a) => a.iter().map(walk).sum(),
            Value::Object(o) => o.values().map(walk).sum(),
            _ => 0,
        }
    }
    v.iter().map(walk).sum()
}

/// 一次聊天请求的输入按字数估多少 token
pub(super) fn guess_request(req: &ReplyRequest) -> u64 {
    req.system.iter().map(|s| usage::guess_tokens(s)).sum::<u64>() + req.history.iter().map(|m| usage::guess_tokens(&m.text)).sum::<u64>()
}

/// 把一段流式回复读完。超过 MAX_COMPLETION_BYTES 就停下，留下已经收到的（模型陷进重复时不必一直等）
pub(super) async fn read_reply(mut stream: ChatStream, chat: &Chat) -> Result<NativeReply, String> {
    let (mut text, mut calls, mut record, mut usage) = (String::new(), Vec::new(), None, None);
    let (mut split, mut buf, mut pieces) = (FrameSplit::default(), String::new(), Vec::new());
    loop {
        let state = stream.drain(&mut buf);
        split.push(&std::mem::take(&mut buf), &mut pieces);
        for p in pieces.drain(..) {
            match p {
                Piece::Text(t) => text.push_str(&t),
                Piece::Call { id, name, args } => calls.push(native::NativeCall { id, name, args }),
                Piece::Record(v) => record = Some(native::wrap_record(chat.dialect, &chat.by, v)),
                Piece::Usage(t) => usage = Some(t),
            }
        }
        if let StreamState::Finished(err) = state {
            if let Some(e) = err {
                return Err(e.to_string());
            }
            break;
        }
        if text.len() > MAX_COMPLETION_BYTES {
            break;
        }
        if stream.arm() {
            stream.wait().await;
        }
    }
    Ok(NativeReply { text: strip_think(&text).trim().to_owned(), calls, record, usage })
}
