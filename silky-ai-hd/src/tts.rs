//! 语音合成：OpenAI 兼容的 `POST {base}/audio/speech`（OpenAI、Azure 兼容层、Kokoro-FastAPI、edge-tts 网关等）。
//!
//! 默认请求 `pcm`（24 kHz、16 位、单声道的裸采样）：边下边播，首段音频到达约 0.15s 后就开始出声，
//! 不必等整段音频下载、解码完。字节由网络线程直接写进无锁 SPSC 字节环（`NetClient::stream_body`），
//! 播放端在音频回调里从环上取样，中间没有锁、没有逐块分配；环满时网络侧停止读取，背压经 TCP 窗口一路传回服务端。
//! 服务端不支持 pcm 时（返回 mp3 / wav / ogg 等），播放端按 Content-Type 改为收完整段再解码

use std::time::Duration;

use anyhow::bail;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde_json::json;

use crate::{
    client::{HttpJob, HttpReply, Wire},
    net::{ApiKey, NetTarget},
};

/// 裸 PCM 的采样率（OpenAI 的 pcm 格式固定为 24 kHz、s16le、单声道）
pub const PCM_RATE: u32 = 24_000;
/// 单次朗读的文字上限（OpenAI 为 4096 字符）
pub const MAX_INPUT_CHARS: usize = 4096;
/// 合成请求从发出到响应头的时限：合成长文本时首包可能要等几秒
const TTS_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// 转写一段长音频可能要等几分钟才有响应
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// 音频格式：由响应的 Content-Type 判断
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioKind {
    /// 24 kHz s16le 单声道裸采样，可以边收边播
    Pcm,
    /// 带封装的格式（mp3、wav、ogg、flac、aac），收完整段再解码
    Encoded,
}

pub fn audio_kind(headers: &HeaderMap, requested_pcm: bool) -> AudioKind {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .unwrap_or_default();
    match ct.as_str() {
        "audio/pcm" | "audio/l16" | "audio/x-pcm" | "audio/raw" => AudioKind::Pcm,
        // OpenAI 对 pcm 返回 application/octet-stream 或不带 Content-Type
        "" | "application/octet-stream" if requested_pcm => AudioKind::Pcm,
        _ => AudioKind::Encoded,
    }
}

/// `NetClient::stream_body` 返回的响应头接收端
pub type StreamHead = tokio::sync::oneshot::Receiver<anyhow::Result<(StatusCode, HeaderMap)>>;

/// 阻塞等待响应头（在音频线程这类普通线程上调用，不能在异步运行时里调用），返回音频格式
pub fn wait_audio_kind(head: StreamHead, requested_pcm: bool) -> Result<AudioKind, String> {
    match head.blocking_recv() {
        Ok(Ok((_, h))) => Ok(audio_kind(&h, requested_pcm)),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err("网络线程已退出".into()),
    }
}

/// 组装一次朗读请求。base 为 OpenAI 兼容的 API 根地址（与聊天的 API 地址同样的写法），也接受完整的 `…/audio/speech`
pub fn speech_job(base: &str, key: &str, model: &str, voice: &str, input: &str, pcm: bool, wire: Wire) -> anyhow::Result<HttpJob> {
    let input = input.trim();
    if input.is_empty() {
        bail!("没有可朗读的文字");
    }
    let input: String = input.chars().take(MAX_INPUT_CHARS).collect();
    let (mut target, path) = if base.trim_end_matches('/').ends_with("/audio/speech") {
        NetTarget::endpoint(base)?
    } else {
        let t = NetTarget::from_url(base)?;
        let p = format!("{}/audio/speech", t.base_path);
        (t, p)
    };
    target.timeouts.response_header = TTS_HEADER_TIMEOUT;
    let mut headers = vec![(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))];
    if !key.trim().is_empty() {
        headers.push((header::AUTHORIZATION, ApiKey::new(key)?.bearer()?));
    }
    let model = if model.trim().is_empty() { "tts-1" } else { model.trim() };
    let voice = if voice.trim().is_empty() { "alloy" } else { voice.trim() };
    let body = json!({
        "model": model,
        "input": input,
        "voice": voice,
        "response_format": if pcm { "pcm" } else { "mp3" },
    });
    let wire = if target.tls { wire } else { Wire::H1 };
    Ok(HttpJob {
        target,
        wire,
        method: Method::POST,
        path,
        headers,
        body: Some(Bytes::from(serde_json::to_vec(&body).expect("JSON 序列化不会失败"))),
        timeout: Duration::from_secs(10 * 60),
        max_body: crate::net::MAX_PLAIN_BODY,
    })
}

/// 语音转写（OpenAI 兼容的 `/audio/transcriptions`，multipart 表单）
pub fn transcribe_job(base: &str, key: &str, model: &str, file_name: &str, mime: &str, audio: &[u8], wire: Wire) -> anyhow::Result<HttpJob> {
    let (mut target, path) = if base.trim_end_matches('/').ends_with("/audio/transcriptions") {
        NetTarget::endpoint(base)?
    } else {
        let t = NetTarget::from_url(base)?;
        let p = format!("{}/audio/transcriptions", t.base_path);
        (t, p)
    };
    target.timeouts.response_header = TRANSCRIBE_TIMEOUT;
    target.timeouts.stream_idle = TRANSCRIBE_TIMEOUT;
    const BOUNDARY: &str = "----silky-form-7d3f1c9a";
    // 文件名在表单头里：引号与换行会把表单切开
    let name: String = file_name.chars().filter(|c| !matches!(c, '"' | '\r' | '\n' | '\\')).collect();
    let mut body = Vec::with_capacity(audio.len() + 512);
    let model = if model.trim().is_empty() { "whisper-1" } else { model.trim() };
    body.extend_from_slice(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n").as_bytes());
    body.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let mut headers = vec![(header::CONTENT_TYPE, HeaderValue::from_str(&format!("multipart/form-data; boundary={BOUNDARY}"))?)];
    if !key.trim().is_empty() {
        headers.push((header::AUTHORIZATION, ApiKey::new(key)?.bearer()?));
    }
    let wire = if target.tls { wire } else { Wire::H1 };
    Ok(HttpJob { target, wire, method: Method::POST, path, headers, body: Some(body.into()), timeout: TRANSCRIBE_TIMEOUT, max_body: crate::net::MAX_PLAIN_BODY })
}

/// 取出转写结果
pub fn parse_transcript(reply: &HttpReply) -> anyhow::Result<String> {
    if !reply.status.is_success() {
        bail!("转写失败：HTTP {}：{}", reply.status.as_u16(), String::from_utf8_lossy(&reply.body[..reply.body.len().min(200)]));
    }
    let v: serde_json::Value = serde_json::from_slice(&reply.body)?;
    v.get("text").and_then(|t| t.as_str()).map(str::to_owned).ok_or_else(|| anyhow::anyhow!("转写结果里没有 text"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn transcribe_form_is_well_formed() {
        let job = super::transcribe_job("https://api.openai.com/v1", "k", "", "a\"b\r\n.mp3", "audio/mpeg", b"XY", super::Wire::H2).unwrap();
        assert_eq!(job.path, "/v1/audio/transcriptions");
        let body = String::from_utf8(job.body.unwrap().to_vec()).unwrap();
        assert!(body.contains("name=\"model\"\r\n\r\nwhisper-1\r\n"), "{body}");
        assert!(body.contains("filename=\"ab.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nXY\r\n"), "{body}");
    }

    use super::*;

    #[test]
    fn builds_openai_compatible_request() {
        let j = speech_job("https://api.openai.com/v1", "sk", "", "", "你好", true, Wire::H2).unwrap();
        assert_eq!((j.method, j.path.as_str(), j.wire), (Method::POST, "/v1/audio/speech", Wire::H2));
        let v: serde_json::Value = serde_json::from_slice(j.body.as_ref().unwrap()).unwrap();
        assert_eq!((v["model"].as_str(), v["voice"].as_str(), v["response_format"].as_str()), (Some("tts-1"), Some("alloy"), Some("pcm")));
        let j = speech_job("http://127.0.0.1:8880/v1/audio/speech", "", "kokoro", "af", "hi", false, Wire::H3).unwrap();
        assert_eq!((j.path.as_str(), j.wire), ("/v1/audio/speech", Wire::H1));
        assert!(j.headers.iter().all(|(k, _)| k != header::AUTHORIZATION), "本地服务可以不带 Key");
        assert!(speech_job("https://x", "k", "", "", "  ", true, Wire::H1).is_err());
    }

    #[test]
    fn detects_audio_kind() {
        let mut h = HeaderMap::new();
        assert_eq!(audio_kind(&h, true), AudioKind::Pcm);
        assert_eq!(audio_kind(&h, false), AudioKind::Encoded);
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/mpeg"));
        assert_eq!(audio_kind(&h, true), AudioKind::Encoded, "服务端不支持 pcm、退回 mp3");
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/pcm; rate=24000"));
        assert_eq!(audio_kind(&h, true), AudioKind::Pcm);
    }
}
