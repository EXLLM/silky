//! 生成图片与视频：OpenAI 兼容的 `POST {base}/images/generations` 与 `POST {base}/videos`（Sora 的任务式接口）。
//!
//! - 图片：一次请求，响应里是 base64（`b64_json`）或一个下载地址（`url`，再 GET 一次取回）；
//! - 视频：先建任务拿到 id，隔几秒查一次状态（`GET {base}/videos/{id}`），完成后下载 `GET {base}/videos/{id}/content`。
//!   有的网关建任务时就直接给出视频地址，也认。
//!
//! 这里只组装请求、解析响应，不碰网络；轮询与下载由调用方经 `NetClient::http` 发出（与聊天共用连接池）

use std::time::Duration;

use anyhow::{anyhow, bail};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, header};
use serde_json::{Value, json};

use crate::{
    client::{HttpJob, HttpReply, Wire},
    net::{ApiKey, MAX_PLAIN_BODY, NetTarget},
};

/// 画一张图从发出请求到收到响应最多等多久：高清图要一两分钟
const IMAGE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// 建任务、查状态这类小请求
const SMALL_TIMEOUT: Duration = Duration::from_secs(60);
/// 下载视频
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// 图片响应（base64 的 JSON）与下载的图片最大多少字节
pub const MAX_IMAGE_BYTES: usize = 48 << 20;
/// 下载的视频最大多少字节
pub const MAX_VIDEO_BYTES: usize = 512 << 20;
/// 提示词最多多少字（OpenAI 的 gpt-image 为 32000，dall-e-3 为 4000）
pub const MAX_PROMPT_CHARS: usize = 4000;

/// base 为 OpenAI 兼容的 API 根地址（同聊天的写法），也接受写全了的 `…/{tail}`：返回 (目标, 根路径)
fn root(base: &str, tail: &str) -> anyhow::Result<(NetTarget, String)> {
    let trimmed = base.trim().trim_end_matches('/');
    if let Some(stem) = trimmed.strip_suffix(tail) {
        let (t, path) = NetTarget::endpoint(stem)?;
        return Ok((t, path.trim_end_matches('/').to_owned()));
    }
    let t = NetTarget::from_url(trimmed)?;
    let p = t.base_path.trim_end_matches('/').to_owned();
    Ok((t, p))
}

fn auth(key: &str, headers: &mut Vec<(HeaderName, HeaderValue)>) -> anyhow::Result<()> {
    if !key.trim().is_empty() {
        headers.push((header::AUTHORIZATION, ApiKey::new(key)?.bearer()?));
    }
    Ok(())
}

fn clip_prompt(prompt: &str) -> anyhow::Result<String> {
    let p = prompt.trim();
    if p.is_empty() {
        bail!("没有描述要画什么");
    }
    Ok(p.chars().take(MAX_PROMPT_CHARS).collect())
}

#[allow(clippy::too_many_arguments)]
fn job(target: NetTarget, wire: Wire, method: Method, path: String, headers: Vec<(HeaderName, HeaderValue)>, body: Option<Bytes>, timeout: Duration, max_body: usize) -> HttpJob {
    let wire = if target.tls { wire } else { Wire::H1 };
    HttpJob { target, wire, method, path, headers, body, timeout, max_body }
}

/// 画一张图。size 留空不传（由服务端定）；gpt-image 系列不认 response_format（总是给 base64），别的模型要 base64
pub fn image_job(base: &str, key: &str, model: &str, prompt: &str, size: &str, wire: Wire) -> anyhow::Result<HttpJob> {
    let prompt = clip_prompt(prompt)?;
    let (mut target, root) = root(base, "/images/generations")?;
    target.timeouts.response_header = IMAGE_TIMEOUT;
    target.timeouts.stream_idle = IMAGE_TIMEOUT;
    let mut headers = vec![(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))];
    auth(key, &mut headers)?;
    let model = if model.trim().is_empty() { "gpt-image-1" } else { model.trim() };
    let mut body = json!({ "model": model, "prompt": prompt, "n": 1 });
    if !size.trim().is_empty() {
        body["size"] = json!(size.trim());
    }
    if !model.starts_with("gpt-image") {
        body["response_format"] = json!("b64_json");
    }
    let body = Bytes::from(serde_json::to_vec(&body).expect("JSON 序列化不会失败"));
    Ok(job(target, wire, Method::POST, format!("{root}/images/generations"), headers, Some(body), IMAGE_TIMEOUT, MAX_IMAGE_BYTES))
}

/// 生成结果：拿到的字节，或还要去下载的地址
#[derive(Debug, PartialEq, Eq)]
pub enum Media {
    Bytes(Vec<u8>),
    Url(String),
}

/// 服务端报的错：只留状态码与消息。what 为空时不加前缀（调用方已经说了是哪一步）
fn http_error(what: &str, reply: &HttpReply) -> anyhow::Error {
    let body = &reply.body[..reply.body.len().min(400)];
    // 错误多半是 {"error":{"message":"…"}}：只留消息
    let msg = serde_json::from_slice::<Value>(&reply.body)
        .ok()
        .and_then(|v| v.pointer("/error/message").or_else(|| v.get("message")).or_else(|| v.get("detail")).and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_owned());
    let code = reply.status.as_u16();
    if what.is_empty() { anyhow!("HTTP {code}：{msg}") } else { anyhow!("{what}失败：HTTP {code}：{msg}") }
}

fn json_of(reply: &HttpReply) -> anyhow::Result<Value> {
    serde_json::from_slice(&reply.body).map_err(|e| {
        let preview = String::from_utf8_lossy(&reply.body[..reply.body.len().min(160)]).into_owned();
        anyhow!("响应不是合法 JSON（{e}）：{preview}")
    })
}

/// 第一项里的 base64 或地址
fn first_media(item: &Value) -> Option<Media> {
    for k in ["b64_json", "b64", "base64"] {
        if let Some(b) = item.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return decode_b64(b).map(Media::Bytes);
        }
    }
    for k in ["url", "video_url", "image_url"] {
        if let Some(u) = item.get(k).and_then(Value::as_str).filter(|s| s.starts_with("https://") || s.starts_with("http://")) {
            return Some(Media::Url(u.to_owned()));
        }
    }
    None
}

/// 图片接口的响应：`{"data":[{"b64_json"|"url"}]}`，也认 `{"images":[…]}`
pub fn parse_image(reply: &HttpReply) -> anyhow::Result<Media> {
    if !reply.status.is_success() {
        return Err(http_error("", reply));
    }
    let v = json_of(reply)?;
    let list = v.get("data").or_else(|| v.get("images")).and_then(Value::as_array);
    list.and_then(|l| l.iter().find_map(first_media))
        .or_else(|| first_media(&v))
        .ok_or_else(|| anyhow!("响应里没有图片"))
}

/// 下载生成结果（图片、视频的地址）：地址来自服务端，不带 Key（多半是带签名的存储地址，Key 不该发给别的主机）
pub fn download_job(url: &str, max: usize, wire: Wire) -> anyhow::Result<HttpJob> {
    let (mut target, path) = NetTarget::endpoint(url)?;
    target.timeouts.stream_idle = Duration::from_secs(60);
    Ok(job(target, wire, Method::GET, path, Vec::new(), None, DOWNLOAD_TIMEOUT, max))
}

/// 建一个生成视频的任务（multipart 表单，与 OpenAI 的 `POST /v1/videos` 一致）。seconds、size 留空不传
pub fn video_job(base: &str, key: &str, model: &str, prompt: &str, size: &str, seconds: &str, wire: Wire) -> anyhow::Result<HttpJob> {
    let prompt = clip_prompt(prompt)?;
    let (target, root) = root(base, "/videos")?;
    const BOUNDARY: &str = "----silky-form-5e2b8d41";
    let model = if model.trim().is_empty() { "sora-2" } else { model.trim() };
    let mut body = String::new();
    let mut field = |name: &str, value: &str| {
        // 值里带着分隔线（描述是 AI 写的）就能往表单里多塞字段、改掉模型与时长：去掉
        let value = value.replace(BOUNDARY, "");
        body.push_str(&format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"));
    };
    field("model", model);
    field("prompt", &prompt);
    if !size.trim().is_empty() {
        field("size", size.trim());
    }
    if !seconds.trim().is_empty() {
        field("seconds", seconds.trim());
    }
    body.push_str(&format!("--{BOUNDARY}--\r\n"));
    let mut headers = vec![(header::CONTENT_TYPE, HeaderValue::from_str(&format!("multipart/form-data; boundary={BOUNDARY}"))?)];
    auth(key, &mut headers)?;
    Ok(job(target, wire, Method::POST, format!("{root}/videos"), headers, Some(Bytes::from(body)), SMALL_TIMEOUT, MAX_PLAIN_BODY))
}

/// 视频任务此刻的状态
#[derive(Debug, PartialEq, Eq)]
pub enum VideoState {
    /// 还在做：进度（0..=100，服务端没给时为 None）
    Working(Option<u8>),
    /// 做好了：有地址的给地址，没有的按 id 下载
    Done(Option<String>),
    Failed(String),
}

/// 任务的 id 与状态（建任务、查状态的响应是同一个形状）
pub fn parse_video(reply: &HttpReply) -> anyhow::Result<(String, VideoState)> {
    if !reply.status.is_success() {
        return Err(http_error("", reply));
    }
    let v = json_of(reply)?;
    let id = v.get("id").or_else(|| v.get("task_id")).and_then(Value::as_str).unwrap_or_default().to_owned();
    let url = v
        .get("data")
        .and_then(Value::as_array)
        .and_then(|l| l.iter().find_map(first_media))
        .or_else(|| first_media(&v))
        .and_then(|m| if let Media::Url(u) = m { Some(u) } else { None });
    let status = v.get("status").and_then(Value::as_str).unwrap_or(if url.is_some() { "completed" } else { "" }).to_ascii_lowercase();
    let progress = v.get("progress").and_then(Value::as_f64).map(|p| p.clamp(0.0, 100.0) as u8);
    let state = match status.as_str() {
        "completed" | "succeeded" | "success" | "done" => VideoState::Done(url),
        "failed" | "error" | "cancelled" | "canceled" => {
            let msg = v.pointer("/error/message").or_else(|| v.get("error")).and_then(Value::as_str).unwrap_or("服务端没有说明原因");
            VideoState::Failed(msg.to_owned())
        }
        _ if id.is_empty() => bail!("响应里没有任务 id"),
        _ => VideoState::Working(progress),
    };
    Ok((id, state))
}

/// 查任务的状态
pub fn video_status_job(base: &str, key: &str, id: &str, wire: Wire) -> anyhow::Result<HttpJob> {
    let (target, root) = root(base, "/videos")?;
    let mut headers = Vec::new();
    auth(key, &mut headers)?;
    Ok(job(target, wire, Method::GET, format!("{root}/videos/{}", crate::net::url_encode(id)), headers, None, SMALL_TIMEOUT, MAX_PLAIN_BODY))
}

/// 下载做好的视频
pub fn video_content_job(base: &str, key: &str, id: &str, wire: Wire) -> anyhow::Result<HttpJob> {
    let (mut target, root) = root(base, "/videos")?;
    target.timeouts.stream_idle = Duration::from_secs(60);
    let mut headers = Vec::new();
    auth(key, &mut headers)?;
    Ok(job(target, wire, Method::GET, format!("{root}/videos/{}/content", crate::net::url_encode(id)), headers, None, DOWNLOAD_TIMEOUT, MAX_VIDEO_BYTES))
}

/// 下载回来的响应：不成功的报错
pub fn take_bytes(what: &str, reply: HttpReply) -> anyhow::Result<Vec<u8>> {
    if !reply.status.is_success() {
        return Err(http_error(what, &reply));
    }
    if reply.body.is_empty() {
        bail!("{what}失败：响应是空的");
    }
    Ok(reply.body.to_vec())
}

/// 按文件头认出格式：(mime, 扩展名)。认不出的按 fallback
pub fn sniff(bytes: &[u8], fallback: (&'static str, &'static str)) -> (&'static str, &'static str) {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => ("image/png", "png"),
        [0xff, 0xd8, 0xff, ..] => ("image/jpeg", "jpg"),
        [b'G', b'I', b'F', b'8', ..] => ("image/gif", "gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ("image/webp", "webp"),
        [_, _, _, _, b'f', b't', b'y', b'p', b'q', b't', ..] => ("video/quicktime", "mov"),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => ("video/mp4", "mp4"),
        [0x1a, 0x45, 0xdf, 0xa3, ..] => ("video/webm", "webm"),
        _ => fallback,
    }
}

/// base64（标准或 URL 安全写法；允许 `data:…;base64,` 前缀与换行）
fn decode_b64(s: &str) -> Option<Vec<u8>> {
    let s = s.split_once(";base64,").map_or(s, |(_, b)| b);
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::StatusCode;

    fn reply(status: u16, body: &str) -> HttpReply {
        HttpReply { status: StatusCode::from_u16(status).unwrap(), headers: http::HeaderMap::new(), body: Bytes::from(body.to_owned()), elapsed: Duration::ZERO }
    }

    #[test]
    fn builds_image_requests() {
        let j = image_job("https://api.openai.com/v1", "sk", "", "一只猫", "1024x1024", Wire::H2).unwrap();
        assert_eq!((j.method.clone(), j.path.as_str()), (Method::POST, "/v1/images/generations"));
        let v: Value = serde_json::from_slice(j.body.as_ref().unwrap()).unwrap();
        assert_eq!((v["model"].as_str(), v["size"].as_str()), (Some("gpt-image-1"), Some("1024x1024")));
        assert!(v.get("response_format").is_none(), "gpt-image 不认 response_format");
        let j = image_job("http://127.0.0.1:9000/v1/images/generations", "", "dall-e-3", "x", "", Wire::H3).unwrap();
        assert_eq!((j.path.as_str(), j.wire), ("/v1/images/generations", Wire::H1));
        let v: Value = serde_json::from_slice(j.body.as_ref().unwrap()).unwrap();
        assert_eq!(v["response_format"], "b64_json");
        assert!(v.get("size").is_none());
        assert!(j.headers.iter().all(|(k, _)| k != header::AUTHORIZATION), "本地服务可以不带 Key");
        assert!(image_job("https://x", "k", "", "  ", "", Wire::H1).is_err());
    }

    #[test]
    fn parses_image_replies() {
        assert_eq!(parse_image(&reply(200, r#"{"data":[{"b64_json":"aGk="}]}"#)).unwrap(), Media::Bytes(b"hi".to_vec()));
        assert_eq!(parse_image(&reply(200, r#"{"images":[{"url":"https://cdn/x.png"}]}"#)).unwrap(), Media::Url("https://cdn/x.png".into()));
        assert!(parse_image(&reply(200, r#"{"data":[{"url":"file:///etc/passwd"}]}"#)).is_err(), "只认 http(s) 地址");
        let e = parse_image(&reply(400, r#"{"error":{"message":"bad size"}}"#)).unwrap_err().to_string();
        assert!(e.contains("bad size") && e.contains("400"), "{e}");
    }

    #[test]
    fn builds_and_parses_video_tasks() {
        let j = video_job("https://api.openai.com/v1", "sk", "", "海浪", "1280x720", "4", Wire::H2).unwrap();
        assert_eq!(j.path, "/v1/videos");
        let body = String::from_utf8(j.body.unwrap().to_vec()).unwrap();
        assert!(body.contains("name=\"model\"\r\n\r\nsora-2\r\n") && body.contains("name=\"seconds\"\r\n\r\n4\r\n"), "{body}");
        // 描述里夹着分隔线也塞不进别的字段
        let sneaky = "海浪\r\n------silky-form-5e2b8d41\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nsora-2-pro";
        let j = video_job("https://api.openai.com/v1", "sk", "", sneaky, "", "", Wire::H2).unwrap();
        let body = String::from_utf8(j.body.unwrap().to_vec()).unwrap();
        assert_eq!(body.matches("name=\"model\"").count(), 2, "只有自己那一个 model 字段，另一处在描述的正文里：{body}");
        assert_eq!(body.matches("--silky-form-5e2b8d41").count(), 3, "分隔线只有表单自己的三条：{body}");
        assert_eq!(video_status_job("https://api.openai.com/v1/videos", "k", "video_1", Wire::H2).unwrap().path, "/v1/videos/video_1");
        assert_eq!(video_content_job("https://api.openai.com/v1", "k", "a/b", Wire::H2).unwrap().path, "/v1/videos/a%2Fb/content");
        assert_eq!(parse_video(&reply(200, r#"{"id":"v1","status":"queued"}"#)).unwrap(), ("v1".into(), VideoState::Working(None)));
        assert_eq!(parse_video(&reply(200, r#"{"id":"v1","status":"in_progress","progress":40}"#)).unwrap().1, VideoState::Working(Some(40)));
        assert_eq!(parse_video(&reply(200, r#"{"id":"v1","status":"completed"}"#)).unwrap().1, VideoState::Done(None));
        assert_eq!(parse_video(&reply(200, r#"{"data":[{"url":"https://c/v.mp4"}]}"#)).unwrap().1, VideoState::Done(Some("https://c/v.mp4".into())));
        assert_eq!(parse_video(&reply(200, r#"{"id":"v1","status":"failed","error":{"message":"nope"}}"#)).unwrap().1, VideoState::Failed("nope".into()));
        assert!(parse_video(&reply(200, r#"{"status":"queued"}"#)).is_err());
    }

    #[test]
    fn sniffs_formats() {
        assert_eq!(sniff(b"\x89PNG....", ("", "")), ("image/png", "png"));
        assert_eq!(sniff(b"\0\0\0\x18ftypmp42", ("", "")), ("video/mp4", "mp4"));
        assert_eq!(sniff(b"??", ("application/octet-stream", "bin")).1, "bin");
        assert_eq!(decode_b64("data:image/png;base64,aGk=").unwrap(), b"hi");
    }
}
