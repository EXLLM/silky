//! 接口相关的设置：协议、接口种类、联网搜索、语音合成、生成模型、MCP、工具写法、模型参数与 API 档案。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::i18n::{t, tr, trf};

use crate::data::store::*;

pub(crate) const DEFAULT_API_URL: &str = "https://api.deepseek.com";

/// 传输协议。旧配置文件没有这一项时按 HTTP/1.1（升级前的行为）；无法识别的值同样回落到它
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Protocol {
    #[serde(rename = "h3")]
    H3,
    #[serde(rename = "h2")]
    H2,
    #[default]
    #[serde(rename = "h1", other)]
    H1,
}

impl Protocol {
    pub(crate) const ALL: [Self; 3] = [Self::H3, Self::H2, Self::H1];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::H3 => 0,
            Self::H2 => 1,
            Self::H1 => 2,
        }
    }
}

/// 聊天接口的写法（见 stream_pipe 的 dialect.rs）。自动：按地址认（见 ai/native.rs 的 dialect_for）
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum ApiKind {
    /// OpenAI Chat Completions 及兼容它的接口
    #[serde(rename = "chat")]
    Chat,
    #[serde(rename = "responses")]
    Responses,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
    #[default]
    #[serde(rename = "auto", other)]
    Auto,
}

impl ApiKind {
    pub(crate) const ALL: [Self; 5] = [Self::Auto, Self::Chat, Self::Responses, Self::Anthropic, Self::Gemini];
}

/// 本地 agent 与 MCP 的工具怎么调用：接口原生的 function calling，还是回复里的标记（见 tools.rs 开头）。
/// 自动：认得出的服务商用原生，别的（中转、本机模型）用标记
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum ToolMode {
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "markup")]
    Markup,
    #[default]
    #[serde(rename = "auto", other)]
    Auto,
}

impl ToolMode {
    pub(crate) const ALL: [Self; 3] = [Self::Auto, Self::Native, Self::Markup];
}

/// 联网搜索服务商
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum SearchKind {
    #[serde(rename = "brave")]
    Brave,
    #[default]
    #[serde(rename = "serper")]
    Serper,
    #[serde(rename = "searxng")]
    SearXng,
    /// 无法识别的值同样回落到它（serde 要求 other 写在最后一个变体上）
    #[serde(rename = "tavily", other)]
    Tavily,
}

impl SearchKind {
    pub(crate) const ALL: [Self; 4] = [Self::Tavily, Self::Brave, Self::Serper, Self::SearXng];

    pub(crate) fn index(self) -> usize {
        Self::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct SearchSettings {
    /// 每次提问前先联网搜索，把结果作为参考资料交给模型
    pub(crate) enabled: bool,
    pub(crate) provider: SearchKind,
    /// 留空用服务商的默认地址（SearXNG 必填）
    pub(crate) endpoint: String,
    pub(crate) key: String,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self { enabled: true, provider: SearchKind::default(), endpoint: String::new(), key: String::new() }
    }
}

impl SearchSettings {
    pub(crate) fn configured(&self) -> bool {
        match self.provider {
            SearchKind::SearXng => !self.endpoint.trim().is_empty(),
            _ => !self.key.trim().is_empty(),
        }
    }
}

/// 语音合成（OpenAI 兼容的 /audio/speech）。地址与 Key 留空时沿用聊天的 API 地址与 Key
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct TtsSettings {
    pub(crate) url: String,
    pub(crate) key: String,
    pub(crate) model: String,
    pub(crate) voice: String,
    /// 视觉小说里回复写完后自动朗读（默认开）
    pub(crate) auto_vn: bool,
    /// 普通聊天里回复写完后自动朗读（默认关）
    pub(crate) auto_chat: bool,
}

impl Default for TtsSettings {
    fn default() -> Self {
        Self { url: String::new(), key: String::new(), model: "v4".into(), voice: "default".into(), auto_vn: true, auto_chat: false }
    }
}

/// 生成图片或视频用的一个模型（OpenAI 兼容的 /images/generations、/videos）。地址与 Key 留空时沿用聊天的
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct GenModel {
    pub(crate) enabled: bool,
    pub(crate) url: String,
    pub(crate) key: String,
    /// 留空用 gpt-image-1 / sora-2
    pub(crate) model: String,
    /// 尺寸：图片如 1024x1024，视频如 1280x720；留空由服务端定
    pub(crate) size: String,
    /// 视频的秒数；留空由服务端定（图片不用）
    pub(crate) seconds: String,
    /// 由 AI 决定什么时候生成（写工具标记）；关掉时每条回复都直接配上一张图 / 一段视频
    pub(crate) ai_decides: bool,
}

impl Default for GenModel {
    fn default() -> Self {
        Self { enabled: false, url: String::new(), key: String::new(), model: String::new(), size: String::new(), seconds: String::new(), ai_decides: true }
    }
}

/// 生成图片与视频（见 view/settings/gen_settings.rs）
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct GenSettings {
    pub(crate) image: GenModel,
    pub(crate) video: GenModel,
}

impl Default for GenSettings {
    fn default() -> Self {
        Self { image: GenModel { enabled: true, ..GenModel::default() }, video: GenModel { enabled: true, ..GenModel::default() } }
    }
}

impl GenSettings {
    pub(crate) fn of(&self, k: AttachKind) -> &GenModel {
        if k == AttachKind::Video { &self.video } else { &self.image }
    }

    pub(crate) fn any(&self) -> bool {
        self.image.enabled || self.video.enabled
    }
}

/// 一台 MCP 服务器：一行配置（命令行或 http(s) 地址），见 stream_pipe::mcp::McpSpec::parse
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct McpServerConfig {
    pub(crate) name: String,
    pub(crate) line: String,
    #[serde(default = "enabled_by_default")]
    pub(crate) enabled: bool,
}

pub(super) fn enabled_by_default() -> bool {
    true
}

/// 一个工具改过的写法，空着的用默认写法（见 tools.rs）
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ToolTags {
    pub(crate) off: bool,
    pub(crate) start: String,
    pub(crate) end: String,
}

/// 一个后端参数怎么填
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamKind {
    Float,
    Int,
    Text,
    /// 一段 JSON（logit_bias 这种对象）
    Json,
}

/// 能调的后端参数：键是请求体里的名字
pub(crate) struct ParamSpec {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) kind: ParamKind,
    pub(crate) hint: &'static str,
}

pub(crate) const PARAMS: [ParamSpec; 13] = [
    ParamSpec { key: "temperature", label: t("温度 temperature"), kind: ParamKind::Float, hint: t("0~2，越高越随机") },
    ParamSpec { key: "top_p", label: t("核采样 top_p"), kind: ParamKind::Float, hint: "0~1" },
    ParamSpec { key: "top_k", label: "top_k", kind: ParamKind::Int, hint: t("部分接口支持") },
    ParamSpec { key: "max_tokens", label: t("最大输出 max_tokens"), kind: ParamKind::Int, hint: t("回复最长多少 token") },
    ParamSpec { key: "presence_penalty", label: t("存在惩罚 presence_penalty"), kind: ParamKind::Float, hint: "-2~2" },
    ParamSpec { key: "frequency_penalty", label: t("频率惩罚 frequency_penalty"), kind: ParamKind::Float, hint: "-2~2" },
    ParamSpec { key: "seed", label: t("随机种子 seed"), kind: ParamKind::Int, hint: t("部分接口支持") },
    ParamSpec { key: "reasoning_effort", label: t("思考强度 reasoning_effort"), kind: ParamKind::Text, hint: "low / medium / high" },
    // 下面几个多是本机的模型服务认（KoboldCpp、text-generation-webui、llama.cpp）
    ParamSpec { key: "min_p", label: "min_p", kind: ParamKind::Float, hint: t("0~1，本机模型") },
    ParamSpec { key: "repetition_penalty", label: t("重复惩罚 repetition_penalty"), kind: ParamKind::Float, hint: t("1 为不罚，本机模型") },
    ParamSpec { key: "logit_bias", label: t("词元偏置 logit_bias"), kind: ParamKind::Json, hint: r#"{"1234": -100}"# },
    ParamSpec { key: "guidance_scale", label: t("CFG 强度 guidance_scale"), kind: ParamKind::Float, hint: t("1 为不用，text-generation-webui") },
    ParamSpec { key: "negative_prompt", label: t("CFG 反向提示词 negative_prompt"), kind: ParamKind::Text, hint: t("配合 guidance_scale") },
];

/// 发给后端的模型参数。留空的不发，由服务端按它的默认值
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct ModelParams {
    /// PARAMS 里的键 → 填的文字
    pub(crate) values: BTreeMap<String, String>,
    /// 额外的参数：一个 JSON 对象，并入请求体顶层
    pub(crate) extra: String,
}

impl ModelParams {
    /// 请求体里要加的参数。填错的跳过：一个写错的参数不该让对话发不出去
    pub(crate) fn to_map(&self) -> serde_json::Map<String, Value> {
        let mut out = match serde_json::from_str::<Value>(self.extra.trim()) {
            Ok(Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        for spec in &PARAMS {
            let Some(v) = self.values.get(spec.key).map(|v| v.trim()).filter(|v| !v.is_empty()) else { continue;
            };
            let parsed = match spec.kind {
                ParamKind::Float => v.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::from),
                ParamKind::Int => v.parse::<i64>().ok().map(Value::from),
                ParamKind::Text => Some(Value::from(v)),
                ParamKind::Json => serde_json::from_str::<Value>(v).ok(),
            };
            if let Some(p) = parsed {
                out.insert(spec.key.to_owned(), p);
            }
        }
        out
    }

    pub(crate) fn extra_error(&self) -> Option<String> {
        let t = self.extra.trim();
        if t.is_empty() {
            return None;
        }
        match serde_json::from_str::<Value>(t) {
            Ok(Value::Object(_)) => None,
            Ok(_) => Some(tr("额外参数要写成一个 JSON 对象").to_owned()),
            Err(e) => Some(trf("额外参数不是合法 JSON：{}", &[&e])),
        }
    }
}

/// 保存的一套 API 配置。手写 Debug：Key 不进日志
#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct ApiProfile {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) key: String,
    pub(crate) protocol: Protocol,
    pub(crate) model: String,
    pub(crate) params: ModelParams,
    pub(crate) api_kind: ApiKind,
    pub(crate) tool_mode: ToolMode,
    /// 地址是 Unix 套接字的路径（见 Settings::uds）
    pub(crate) uds: bool,
}

impl std::fmt::Debug for ApiProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiProfile").field("id", &self.id).field("name", &self.name).field("url", &self.url).field("model", &self.model).finish()
    }
}
