//! 各项功能的开关与参数：智能体、记忆、消息条数、总结、通知、语音识别、媒体。

use serde::{Deserialize, Serialize};

use super::*;
use crate::data::store::*;

/// 本地 agent 运行命令、写入和修改文件前怎么放行（见 view/chat/turn.rs 的 start_agent）
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AgentMode {
    /// 每次都问对方
    #[default]
    Ask,
    /// 另一个 AI 看过再放行；它拿不准、出错时还是问对方（见 ai/review.rs）
    Review,
    /// 不问，直接执行
    Full,
}

/// 本地 agent：AI 在这台电脑上运行命令、读写文件（见 ai/agent.rs）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(from = "AgentSaved")]
pub(crate) struct AgentSettings {
    /// 默认关
    pub(crate) enabled: bool,
    pub(crate) mode: AgentMode,
    /// 工作目录：命令在这里运行，相对路径按它算。留空为主目录
    pub(crate) workdir: String,
    /// 审核用的 API 配置（api_profiles 的 id）；0 为聊天当前用的那套
    pub(crate) reviewer: u64,
    /// 子代理用的 API 配置；0 为聊天当前用的那套
    pub(crate) sub_api: u64,
    /// 手机上的 Linux 环境从哪儿下（系统包与之后装的软件包，见 ai/linux.rs）
    pub(crate) mirror: crate::ai::linux::Mirror,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self { enabled: false, mode: AgentMode::Review, workdir: String::new(), reviewer: 0, sub_api: 0, mirror: Default::default() }
    }
}

/// 读设置时的样子：旧版只有一个“先问我”的开关（confirm），关着的换成无限制
#[derive(Deserialize)]
#[serde(default)]
pub(super) struct AgentSaved {
    enabled: bool,
    mode: Option<AgentMode>,
    confirm: Option<bool>,
    workdir: String,
    reviewer: u64,
    sub_api: u64,
    mirror: crate::ai::linux::Mirror,
}

impl Default for AgentSaved {
    fn default() -> Self {
        let d = AgentSettings::default();
        Self { enabled: d.enabled, mode: None, confirm: None, workdir: d.workdir, reviewer: 0, sub_api: 0, mirror: d.mirror }
    }
}

impl From<AgentSaved> for AgentSettings {
    fn from(s: AgentSaved) -> Self {
        let mode = s.mode.unwrap_or(if s.confirm == Some(false) { AgentMode::Full } else { AgentMode::Ask });
        Self { enabled: s.enabled, mode, workdir: s.workdir, reviewer: s.reviewer, sub_api: s.sub_api, mirror: s.mirror }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct MemorySettings {
    pub(crate) enabled: bool,
    /// 总结对话时顺带记下值得长期记住的事
    pub(crate) auto: bool,
    pub(crate) items: Vec<MemoryItem>,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self { enabled: true, auto: true, items: Vec::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct MessageLimitSettings {
    pub(crate) enabled: bool,
    /// 消息列表最多保留多少条；较早的消息仍在对话记录里完整保存
    pub(crate) max_messages: u32,
    /// 单条消息正文的大小上限（KB）
    pub(crate) max_message_kb: u32,
    /// 聊天输入框的大小上限（KB）
    pub(crate) max_input_kb: u32,
    /// 发送给模型的历史上下文正文累计上限（KB）
    pub(crate) max_context_kb: u32,
}

impl Default for MessageLimitSettings {
    fn default() -> Self {
        Self { enabled: false, max_messages: 400, max_message_kb: 64, max_input_kb: 16, max_context_kb: 256 }
    }
}

impl MessageLimitSettings {
    /// 一次提问与回复要同时留在列表里，因此上限至少是两条；关闭时不限条数
    pub(crate) fn get(&self) -> Option<usize> {
        self.enabled.then(|| self.max_messages.max(2) as usize)
    }

    pub(crate) fn message_bytes(&self) -> usize {
        (self.max_message_kb.max(1) as usize).saturating_mul(1024)
    }

    pub(crate) fn input_bytes(&self) -> usize {
        (self.max_input_kb.max(1) as usize).saturating_mul(1024)
    }

    pub(crate) fn context_bytes(&self) -> usize {
        (self.max_context_kb.max(1) as usize).saturating_mul(1024)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct SummarySettings {
    pub(crate) enabled: bool,
    /// 普通对话积累多少条没总结的消息后总结一次
    pub(crate) every: u32,
    /// 项目里的对话更勤：总结要给同项目的其他对话看
    pub(crate) project_every: u32,
    /// 最近多少条消息不总结，原文留在上下文里
    pub(crate) keep: u32,
    /// 用哪个模型总结；留空用当前模型
    pub(crate) model: String,
}

impl Default for SummarySettings {
    fn default() -> Self {
        Self { enabled: false, every: 24, project_every: 6, keep: 6, model: String::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct NotifySettings {
    pub(crate) enabled: bool,
    /// 只在窗口不在前台时通知
    pub(crate) background_only: bool,
    /// 通知里带上回复的开头
    pub(crate) preview: bool,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self { enabled: true, background_only: true, preview: false }
    }
}

/// 音频识别走哪种接口
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum RecognizeApi {
    /// `/audio/transcriptions`
    #[serde(rename = "transcribe")]
    Transcribe,
    /// 聊天接口（消息里带上媒体）。无法识别的值同样回落到这里
    #[default]
    #[serde(rename = "chat", other)]
    Chat,
}

/// 一个识别模型：先由它把图片、视频、音频变成文字，再交给聊天模型。地址与 Key 留空沿用聊天的
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Recognizer {
    pub(crate) enabled: bool,
    pub(crate) url: String,
    pub(crate) key: String,
    pub(crate) model: String,
    /// 交给识别模型的要求；留空用默认的（见 prompt::recognize_prompt）
    pub(crate) prompt: String,
    pub(crate) api: RecognizeApi,
}

impl Default for Recognizer {
    fn default() -> Self {
        Self {
            enabled: true,
            url: String::new(),
            key: String::new(),
            model: String::new(),
            prompt: String::new(),
            api: RecognizeApi::default(),
        }
    }
}

/// 原生多模态：聊天模型直接收媒体，不经过识别模型传话
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct NativeMedia {
    pub(crate) enabled: bool,
    pub(crate) image: bool,
    pub(crate) video: bool,
    pub(crate) audio: bool,
    /// 图片清晰度：auto / low / high
    pub(crate) detail: String,
    /// 发送前把图片缩到长边不超过这么多像素；0 为不缩
    pub(crate) max_edge: u32,
    /// 只有最近这么多条带附件的消息发原件，更早的只留文字
    pub(crate) keep: u32,
    /// 单个附件发原件的大小上限（MB）
    pub(crate) max_mb: u32,
}

impl Default for NativeMedia {
    fn default() -> Self {
        Self { enabled: true, image: true, video: false, audio: false, detail: "high".into(), max_edge: 1568, keep: 4, max_mb: 20 }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct MediaSettings {
    pub(crate) native: NativeMedia,
    pub(crate) image: Recognizer,
    pub(crate) video: Recognizer,
    pub(crate) audio: Recognizer,
}

impl MediaSettings {
    pub(crate) fn recognizer(&self, k: AttachKind) -> Option<&Recognizer> {
        match k {
            AttachKind::Image => Some(&self.image),
            AttachKind::Video => Some(&self.video),
            AttachKind::Audio => Some(&self.audio),
            AttachKind::Text | AttachKind::File => None,
        }
    }

    /// 这种附件聊天模型直接收
    pub(crate) fn native_for(&self, k: AttachKind) -> bool {
        let n = &self.native;
        n.enabled
            && match k {
                AttachKind::Image => n.image,
                AttachKind::Video => n.video,
                AttachKind::Audio => n.audio,
                AttachKind::Text | AttachKind::File => false,
            }
    }
}
