//! SSE 拉流循环（带背压与总时长限制），以及 `Transport` trait。

use std::future::Future;

use anyhow::{anyhow, bail};
use bytes::Bytes;

use crate::pump::SsePump;
use crate::spsc::BytesProducer;
use crate::sse::FeedStatus;

use super::*;

pub(super) enum StreamOutcome {
    Done,
    ConsumerGone,
    Truncated,
}

/// 拉取 SSE 响应体并推给消费者。只有数据真正送进环之后才读下一块，
/// 因此 UI 读得慢时背压会一路传回上游，而不是在本地无限堆积。
///
/// 成功返回前就 `finish` 生产端：调用方随后的收尾（读完分块结束标记以复用连接、TLS close_notify、
/// QUIC 关闭与排空）不再推迟 UI 看到流结束。原实现要等这些做完，结束信号常被拖后 200ms 左右。
pub async fn pump_sse(
    body: &mut impl ResponseBody,
    prod: &mut BytesProducer,
    t: &Timeouts,
    show_reasoning: bool,
) -> anyhow::Result<()> {
    pump_sse_with(body, prod, t, SsePump::new(show_reasoning)).await
}

/// 同 `pump_sse`，按 target 的接口写法解（见 dialect.rs）
pub async fn pump_chat(body: &mut impl ResponseBody, prod: &mut BytesProducer, target: &NetTarget) -> anyhow::Result<()> {
    let pump = SsePump::for_dialect(target.dialect, target.record, target.show_reasoning);
    pump_sse_with(body, prod, &target.timeouts, pump).await
}

async fn pump_sse_with(
    body: &mut impl ResponseBody,
    prod: &mut BytesProducer,
    t: &Timeouts,
    mut pump: SsePump,
) -> anyhow::Result<()> {
    let outcome = 'receive: loop {
        let next = tokio::time::timeout(t.stream_idle, body.next_chunk())
            .await
            .map_err(|_| anyhow!("上游推流空闲超时（超过 {:?} 未收到数据）", t.stream_idle))??;

        let Some(buf) = next else {
            let (status, alive) = pump.step(prod, None).await?;
            break 'receive match status {
                FeedStatus::Done => StreamOutcome::Done,
                FeedStatus::Stopped => StreamOutcome::ConsumerGone,
                FeedStatus::NeedMore if !alive => StreamOutcome::ConsumerGone,
                FeedStatus::NeedMore => StreamOutcome::Truncated,
            };
        };

        for chunk in buf.chunks(FEED_SLICE) {
            let (status, alive) = pump.step(prod, Some(chunk)).await?;
            if !alive {
                break 'receive StreamOutcome::ConsumerGone;
            }
            match status {
                FeedStatus::Done => break 'receive StreamOutcome::Done,
                FeedStatus::Stopped => break 'receive StreamOutcome::ConsumerGone,
                FeedStatus::NeedMore => {}
            }
        }
    };

    match outcome {
        StreamOutcome::Done | StreamOutcome::ConsumerGone => {
            prod.finish();
            Ok(())
        }
        StreamOutcome::Truncated => {
            bail!("上游在 [DONE] 之前中断连接（响应可能被截断）")
        }
    }
}

/// 给“发请求 + 收完整个流”加总时长上限。
pub async fn with_total_deadline<T>(
    t: &Timeouts,
    fut: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(t.stream_total, fut)
        .await
        .map_err(|_| anyhow!("响应总时长超过上限（{:?}），已中止", t.stream_total))?
}

/// 一种具体的传输实现（HTTP/3 或 HTTP/1.1）。
#[allow(async_fn_in_trait)]
pub trait Transport: Send + 'static {
    const NAME: &'static str;
    /// 是否经 `NetTarget::proxy` 连接。HTTP/3 走 UDP，不经 HTTP / SOCKS5 代理
    const SUPPORTS_PROXY: bool = false;

    /// 以内置演示请求体（`PAYLOAD`）发起流式聊天
    async fn stream_chat(
        &self,
        target: &NetTarget,
        key: &ApiKey,
        prod: &mut BytesProducer,
    ) -> anyhow::Result<()> {
        self.stream_chat_body(target, key, Bytes::from_static(PAYLOAD), prod)
            .await
    }

    /// 以指定 JSON 请求体发起流式聊天
    async fn stream_chat_body(
        &self,
        target: &NetTarget,
        key: &ApiKey,
        body: Bytes,
        prod: &mut BytesProducer,
    ) -> anyhow::Result<()>;
}
