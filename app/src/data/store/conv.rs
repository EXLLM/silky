//! 对话记录的数据结构：消息、附件、工具调用记录、对话元信息与标题。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::i18n::{t, tr};
use crate::util::sanitize_text;

use super::*;

/// 标题取首条用户消息的前若干字素
pub(super) const TITLE_CHARS: usize = 28;

/// 附件的种类
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum AttachKind {
    #[serde(rename = "image")]
    Image,
    #[serde(rename = "video")]
    Video,
    #[serde(rename = "audio")]
    Audio,
    #[serde(rename = "text")]
    Text,
    #[default]
    #[serde(rename = "file", other)]
    File,
}

impl AttachKind {
    /// 附件的类别：发给 AI 的说明里用原文，界面上显示时再过 tr
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Image => t("图片"),
            Self::Video => t("视频"),
            Self::Audio => t("音频"),
            Self::Text => t("文本"),
            Self::File => t("文件"),
        }
    }
}

/// 消息上的一个附件。文件复制进数据目录（见 attach.rs）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct Attachment {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) mime: String,
    pub(crate) kind: AttachKind,
    pub(crate) size: u64,
    /// 文本附件的内容，或识别模型给出的描述
    pub(crate) note: String,
    /// AI 生成的图片、视频：生成时用的描述（不是生成的为空）。显示在回复下方，发给 AI 时作为程序的通知附上（见 view/chat/media_gen.rs）
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) gen: String,
    /// 图片的像素尺寸（生成的图片才记，排版时先按比例留出位置）；0 为不知道
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) w: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) h: u32,
}

pub(super) fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// 对话前面部分的总结：covered 条之前的消息不再发原文
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct ConvSummary {
    pub(crate) text: String,
    /// 总结到第几条（从整个对话的开头数）
    pub(crate) covered: usize,
    pub(crate) at: u64,
}

/// 对话所属的项目、角色与它的总结
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct ConvMeta {
    pub(crate) project: u64,
    pub(crate) character: u64,
    /// 群聊（GroupCard 的 id）；0 为单人对话
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub(crate) group: u64,
    pub(crate) summary: Option<ConvSummary>,
    /// 裁判开着的群聊里，每个成员各自的总结：只总结 TA 感知到的（见 view/chat/group.rs）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) views: Vec<MemberView>,
    /// 这个对话的作者注释（SillyTavern 的 Author's Note）
    #[serde(skip_serializing_if = "AuthorNote::is_empty")]
    pub(crate) note: AuthorNote,
    /// 这个对话的对话变量（{{setvar}}、{{getvar}}、/setvar，见 ai/macros.rs）
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) vars: std::collections::BTreeMap<String, String>,
    /// 带定时效果（粘滞、冷却）的世界树节点上次触发时对话有几条消息（见 ai/world.rs）
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) timed: std::collections::BTreeMap<u64, u32>,
}

/// 作者注释的默认深度，同 SillyTavern
pub(crate) const AUTHOR_NOTE_DEPTH: u32 = 4;

/// 作者注释：插进对话记录，后面还有 depth 条消息，以 role 的口吻；每 every 条消息插一次（0 为不插）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct AuthorNote {
    pub(crate) text: String,
    pub(crate) depth: u32,
    pub(crate) role: crate::data::store::PresetRole,
    pub(crate) every: u32,
}

impl Default for AuthorNote {
    fn default() -> Self {
        Self { text: String::new(), depth: AUTHOR_NOTE_DEPTH, role: crate::data::store::PresetRole::System, every: 1 }
    }
}

impl AuthorNote {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// 对话里已经有 count 条消息时，这次请求插不插：SillyTavern 按对话长度对 every 取余
    pub(crate) fn due(&self, count: usize) -> bool {
        !self.text.trim().is_empty() && self.every > 0 && count % self.every as usize == 0
    }
}

/// 一个群聊成员自己的总结
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct MemberView {
    /// 角色卡 id
    pub(crate) who: u64,
    pub(crate) summary: ConvSummary,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StoredRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct StoredMsg {
    pub(crate) role: StoredRole,
    pub(crate) text: Arc<str>,
    /// 群聊里说这句话的角色卡；0 为用户，或单人对话里的 AI
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(crate) speaker: u64,
    /// 裁判开着的群聊里，成员们对这条消息感知到多少；None 为没判过
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) heard: Option<Perception>,
    /// 紧跟在这条消息后面、不显示的上下文（见 view/chat/turn.rs）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) hidden: Vec<HiddenMsg>,
    /// 还没响的定时提醒（见 view/chat/turn.rs）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) timers: Vec<StoredTimer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attachments: Vec<Attachment>,
    /// 这条回复联网搜索找到的网页（回复上方那行说明点开后列出来）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sources: Vec<WebSource>,
    /// 这条回复调用过的本地工具（回复底下一行一行列出来，见 view/chat/calls.rs）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) calls: Vec<CallLog>,
    /// 回复、各段思考用了多久
    #[serde(default, skip_serializing_if = "Took::is_empty")]
    pub(crate) took: Took,
    /// 隐藏：留在对话记录里、照常显示，但不发给 AI，世界树也不在它里面找关键词（SillyTavern 的 /hide）
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) ghost: bool,
}

pub(super) fn is_false(v: &bool) -> bool {
    !*v
}

/// 一条回复用了多久（毫秒，0 为不知道）：从对话记录恢复时也显示得出来
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Took {
    /// 从发出请求到这条回复写完
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub(crate) reply_ms: u64,
    /// 各段思考过程，按出现的顺序
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) think_ms: Vec<u64>,
}

impl Took {
    pub(crate) fn is_empty(&self) -> bool {
        self.reply_ms == 0 && self.think_ms.is_empty()
    }
}

pub(super) fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// 本地工具调用的一条记录
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct CallLog {
    /// 工具名
    pub(crate) tool: String,
    /// 做了什么：命令、路径、任务说明
    pub(crate) what: String,
    pub(crate) outcome: CallOutcome,
    /// 谁放行的、结果的开头几行或拒绝的理由
    pub(crate) detail: String,
    /// 子代理的任务说明；空为主 AI 自己调用的
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) by: String,
    /// 执行了多久（毫秒）；0 为不知道（旧的记录、没有放行的）
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub(crate) ms: u64,
    /// 写文件、改文件：加了几行、删了几行，与逐行对照（格式见 ai/diff.rs）
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) added: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) removed: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) diff: String,
    /// 完整的命令（what 只有一行）；不是命令、或命令只有一行的为空
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) cmd: String,
    /// 结果的开头与结尾几十行：那一行点开后列出来（写文件、改文件看对照，不记）
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) out: String,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CallOutcome {
    #[default]
    Done,
    Failed,
    Denied,
}

/// 联网搜索找到的一个网页
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub(crate) struct WebSource {
    pub(crate) title: String,
    pub(crate) url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) snippet: String,
}

/// AI 给自己定的一次提醒
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct StoredTimer {
    /// 到点的时刻，Unix 毫秒：关掉程序再打开也还算数
    pub(crate) due: u64,
    pub(crate) text: String,
}

/// 只给 AI 看的一条上下文：它没有说出声的回复（只有工具标记）、程序发给它的通知
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct HiddenMsg {
    pub(crate) role: StoredRole,
    pub(crate) text: Arc<str>,
    /// 原生调用的结果：调用的 id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) call: Option<String>,
    /// 回复的原生记录（见 ai/native.rs）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) native: Option<Arc<Value>>,
    /// 群聊里这条上下文属于哪个成员（角色卡 id）：只发给 TA。0 为单人对话
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(crate) by: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Conversation {
    pub(crate) id: u64,
    pub(crate) title: String,
    /// Unix 毫秒
    pub(crate) created: u64,
    pub(crate) updated: u64,
    #[serde(default)]
    pub(crate) model: String,
    pub(crate) messages: Vec<StoredMsg>,
    #[serde(default, flatten)]
    pub(crate) meta: ConvMeta,
    #[serde(default, flatten)]
    pub(crate) mark: ConvMark,
}

/// 对话记录里对这个对话的标注：改过的名字、放进回收站的时刻
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct ConvMark {
    /// 用户起的名字；空为按第一条消息自动取
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) name: String,
    /// 放进回收站的时刻（Unix 毫秒）；0 为没放进去。回收站里的只在设置的回收站里看得到，那里才能彻底删掉
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub(crate) trashed: u64,
}

/// 还没有用户消息的对话的标题。存进文件的是中文原文（数据不随界面语言变），显示时再翻译（见 Conversation::shown_title）
pub(super) const UNTITLED: &str = t("新对话");

impl Conversation {
    /// 对话记录里显示的标题
    pub(crate) fn shown_title(&self) -> silky_flat::Str {
        if !self.mark.name.trim().is_empty() {
            return self.mark.name.clone().into();
        }
        if self.title == UNTITLED { tr(UNTITLED).into() } else { self.title.clone().into() }
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// 首条用户消息压成一行、截断，作为对话标题。去掉控制字符与双向控制符：
/// 对话文件可能被手动编辑过，标题原样显示在对话记录里，双向控制符能让它显示成另一段文字
pub(crate) fn title_from(messages: &[StoredMsg]) -> String {
    let Some(first) = messages.iter().find(|m| m.role == StoredRole::User) else {
        return UNTITLED.into();
    };
    // 压成一行时只拼到够用为止：原实现把整条消息（可长达配置的消息大小上限）的每个词都收集起来再拼接，
    // 每次保存、启动时每个对话都要来一遍，最后只留前 TITLE_CHARS 个字素。
    // 拼出的前缀多于 TITLE_CHARS 个字素后，前 TITLE_CHARS 个的边界不会再随后文改变（字素规则只往回看）
    let clean = sanitize_text(&first.text, true);
    let mut line = String::new();
    for w in clean.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(w);
        if line.graphemes(true).nth(TITLE_CHARS).is_some() {
            break;
        }
    }
    // 按字素截断：按 char 截会把组合音标、ZWJ 连起来的 emoji 从中间切开
    let mut graphemes = line.graphemes(true);
    let mut out: String = graphemes.by_ref().take(TITLE_CHARS).collect();
    if graphemes.next().is_some() {
        out.push('…');
    }
    if out.is_empty() { UNTITLED.into() } else { out }
}
