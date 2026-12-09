//! 模型列表，以及不进对话的请求（总结、识别等）与其中的组请求。

use std::future::Future;

use serde_json::{Map, Value};
use stream_pipe::client::{ChatJob, ChatStream, ModelInfo};

use crate::ai::native::{self, ToolSpec};
use crate::data::store::{ApiKind, Protocol};
use crate::data::usage;
use crate::i18n::tr;

use super::*;

impl Backend {
    /// 经所选协议拉取模型列表：所选协议在当前网络下不可用时，在设置页就能看到错误，而不是等到发消息
    pub(crate) fn list_models(
        &self,
        url: &str,
        key: &str,
        protocol: Protocol,
        kind: ApiKind,
    ) -> impl Future<Output = Result<Vec<String>, String>> + 'static {
        let rx = self.client.as_ref().map_err(Clone::clone).and_then(|client| {
            let (target, wire, _) = chat_target(url, protocol, kind, "")?;
            Ok(client.list_models_via(target, key_for(key)?, wire))
        });
        async move {
            let models = rx?.await.map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}"))?;
            Ok(models.into_iter().map(|m| m.id).collect())
        }
    }

    /// 同 list_models，带上服务端给出的模型参数（上下文长度、输出上限、支持的参数、默认值）
    pub(crate) fn model_infos(
        &self,
        url: &str,
        key: &str,
        protocol: Protocol,
        kind: ApiKind,
    ) -> impl Future<Output = Result<Vec<ModelInfo>, String>> + 'static {
        let rx = self.client.as_ref().map_err(Clone::clone).and_then(|client| {
            let (target, wire, _) = chat_target(url, protocol, kind, "")?;
            Ok(client.list_models_via(target, key_for(key)?, wire))
        });
        async move { rx?.await.map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}")) }
    }

    /// 发一段不进对话的请求，等它写完。总结、识别图片用它。走流式：长回复也不会被等待响应头的时限判成失败
    pub(crate) fn complete(&self, ep: Endpoint, messages: Vec<Value>) -> impl Future<Output = Result<String, String>> + 'static {
        let guess = guess_values(&messages);
        let model = ep.model.clone();
        let started = self.start_reply(&ep, messages, &[], false);
        async move {
            let (stream, chat) = started?;
            // 不带工具：调用与原生记录不会出现，只留正文。不属于哪个对话：记在后台请求名下
            let r = read_reply(stream, &chat).await?;
            usage::record(0, &model, r.usage, (guess, usage::guess_tokens(&r.text)));
            Ok(r.text)
        }
    }

    /// 同 complete，但带着工具发（子代理走原生调用时用）：正文、原生调用、原生记录分开返回。
    /// keep_thinking：前面的消息没有改动时，思考块原样传回（见 native.rs 的 Request）
    pub(crate) fn complete_native(
        &self,
        ep: Endpoint,
        messages: Vec<Value>,
        tools: Vec<ToolSpec>,
        keep_thinking: bool,
    ) -> impl Future<Output = Result<NativeReply, String>> + 'static {
        let guess = guess_values(&messages);
        let model = ep.model.clone();
        let started = self.start_reply(&ep, messages, &tools, keep_thinking);
        async move {
            let (stream, chat) = started?;
            let r = read_reply(stream, &chat).await?;
            usage::record(0, &model, r.usage, (guess, usage::guess_tokens(&r.text)));
            Ok(r)
        }
    }

    /// complete 与 complete_native 共用：组请求、发出去。带工具时攒原生记录（思考模式下的 reasoning_content 得传回去）
    pub(super) fn start_reply(&self, ep: &Endpoint, messages: Vec<Value>, tools: &[ToolSpec], keep_thinking: bool) -> Result<(ChatStream, Chat), String> {
        let client = self.client.as_ref().map_err(Clone::clone)?;
        if ep.model.is_empty() {
            return Err(tr("还没有填写模型").to_owned());
        }
        let (mut target, wire, chat) = chat_target(&ep.url, ep.protocol, ep.kind, &ep.model)?;
        target.record = !tools.is_empty();
        // 本机的识别服务常常不要 Key，请求头里总得写点什么
        let key = key_for(if ep.key.is_empty() { NO_KEY } else { &ep.key })?;
        let body = native::body(native::Request {
            dialect: chat.dialect,
            vendor: chat.vendor,
            model: &ep.model,
            messages,
            tools,
            params: Map::new(),
            stream: true,
            keep_thinking,
        });
        Ok((client.stream_chat(ChatJob { target, key, body, wire }), chat))
    }
}
