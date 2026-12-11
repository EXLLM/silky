//! 响应：发送超时与错误类型，响应体的读取与截断，状态与编码校验。

use std::future::Future;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure};
use bytes::Bytes;
use http::{HeaderMap, StatusCode};
use http::header::{CONTENT_ENCODING, CONTENT_TYPE};

use crate::sse::truncate_chars;

use super::*;

/// 发送请求阶段的失败分类：`Unprocessed` 表示服务器确定没有处理该请求
/// （连接早已失效、H3_REQUEST_REJECTED、GOAWAY 之后的流、复用连接在收到任何响应字节前被关闭），
/// 换一条新连接重发是安全的；其余错误一律不重试，避免非幂等的聊天请求被重复计费。
#[derive(Debug)]
pub enum SendError {
    Unprocessed(anyhow::Error),
    Failed(anyhow::Error),
}

impl From<SendError> for anyhow::Error {
    fn from(e: SendError) -> Self {
        match e {
            SendError::Unprocessed(e) | SendError::Failed(e) => e,
        }
    }
}

/// 在 `t.response_header` 内完成发送请求与读取响应头；超时属于 `Failed`（服务器可能已在处理）
pub async fn within_header_timeout<T>(
    t: &Timeouts,
    fut: impl Future<Output = Result<T, SendError>>,
) -> Result<T, SendError> {
    tokio::time::timeout(t.response_header, fut).await.unwrap_or_else(|_| {
        Err(SendError::Failed(anyhow!(
            "请求发送或等待响应头超时（{:?}）",
            t.response_header
        )))
    })
}

/// 各传输的响应体统一成“拉取下一块”。流控由传输层在读出时自动归还（QUIC 由 quinn 处理，TCP 由内核窗口处理），
/// 因此只要不读，背压就会一路传回上游。
#[allow(async_fn_in_trait)]
pub trait ResponseBody {
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Bytes>>;
}

/// 缺失 Content-Type 时放行，只拒绝明确声明为其他类型的响应。
pub(super) fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

pub fn is_event_stream(headers: &HeaderMap) -> bool {
    headers.get(CONTENT_TYPE).is_none_or(|v| {
        v.to_str()
            .ok()
            .and_then(|s| s.split(';').next())
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
    })
}

/// 尽力读取响应体前 `MAX_ERR_BODY` 字节，用于错误诊断。
pub async fn read_body_prefix(body: &mut impl ResponseBody, within: Duration) -> String {
    let mut out = Vec::new();
    let _ = tokio::time::timeout(within, async {
        while out.len() < MAX_ERR_BODY {
            let Ok(Some(b)) = body.next_chunk().await else {
                break;
            };
            out.extend_from_slice(&b[..b.len().min(MAX_ERR_BODY - out.len())]);
        }
    })
    .await;
    let s = String::from_utf8_lossy(&out);
    truncate_chars(s.trim(), MAX_ERR_BODY).to_owned()
}

/// 读完非流式响应体（受 `MAX_PLAIN_BODY` 与空闲超时约束）
pub async fn read_body_all(body: &mut impl ResponseBody, t: &Timeouts) -> anyhow::Result<Vec<u8>> {
    read_body_max(body, t, MAX_PLAIN_BODY).await
}

/// 同 read_body_all，上限由调用方定
pub async fn read_body_max(body: &mut impl ResponseBody, t: &Timeouts, max: usize) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let next = tokio::time::timeout(t.stream_idle, body.next_chunk())
            .await
            .map_err(|_| anyhow!("读取响应体空闲超时（{:?}）", t.stream_idle))??;
        let Some(b) = next else { return Ok(out) };
        ensure!(
            out.len() + b.len() <= max,
            "响应体超过上限（{max} 字节）"
        );
        out.extend_from_slice(&b);
    }
}

/// 在 `within` 内把响应体读到结尾（至多再读 `max` 字节），返回是否读到了结尾。
///
/// SSE 收到 [DONE] 时，流结束标记（HTTP/1.1 结束块、HTTP/2 END_STREAM、HTTP/3 FIN）通常紧随其后，
/// 甚至还在路上。读到它再释放响应体，请求就以正常完成告终；否则 HTTP/2 / HTTP/3 会以 CANCEL /
/// H3_REQUEST_CANCELLED 中止一条其实已经成功的流（服务器把它记成客户端取消，还要多发一个包）
pub async fn drain_body(body: &mut impl ResponseBody, within: Duration, max: usize) -> bool {
    let drained = tokio::time::timeout(within, async {
        let mut extra = 0;
        while let Some(b) = body.next_chunk().await? {
            extra += b.len();
            ensure!(extra <= max, "剩余正文过多");
        }
        anyhow::Ok(())
    })
    .await;
    matches!(drained, Ok(Ok(())))
}

/// 非 2xx 时带上响应体前缀报错，用于非流式请求
pub async fn check_status(
    status: StatusCode,
    headers: &HeaderMap,
    body: &mut impl ResponseBody,
    t: &Timeouts,
) -> anyhow::Result<()> {
    if !status.is_success() {
        bail!("HTTP {status}：{}", read_body_prefix(body, t.err_body).await);
    }
    // 否则压缩过的 JSON 只会被报成“不是合法 JSON”，附带一串乱码预览
    check_identity_encoding(headers)
}

/// 请求声明了 `Accept-Encoding: identity`，正常应收到原样字节；压缩过的流若当作 SSE 解析只会报出一串乱码错误
pub fn check_identity_encoding(headers: &HeaderMap) -> anyhow::Result<()> {
    for v in headers.get_all(CONTENT_ENCODING) {
        let ok = v.to_str().is_ok_and(|s| {
            s.split(',').all(|c| c.trim().is_empty() || c.trim().eq_ignore_ascii_case("identity"))
        });
        ensure!(ok, "上游返回了未请求的压缩编码（content-encoding: {v:?}），无法解析");
    }
    Ok(())
}

pub async fn check_response(
    status: StatusCode,
    headers: &HeaderMap,
    body: &mut impl ResponseBody,
    t: &Timeouts,
) -> anyhow::Result<()> {
    if !status.is_success() {
        bail!(
            "HTTP {status}：{}",
            read_body_prefix(body, t.err_body).await
        );
    }
    check_identity_encoding(headers)?;
    // 网关/上游有时以 200 返回 JSON 错误体：若当作 SSE 解析会静默丢弃全部内容，
    // 最终只报出误导性的“连接被截断”。JSON 放行：`SsePump` 认得非流式的回复（`"stream": false`），也会报出里面的错误
    if !is_event_stream(headers) && !is_json(headers) {
        let ct = headers.get(CONTENT_TYPE).cloned();
        bail!(
            "上游返回非 SSE 响应（content-type: {ct:?}）：{}",
            read_body_prefix(body, t.err_body).await
        );
    }
    Ok(())
}
