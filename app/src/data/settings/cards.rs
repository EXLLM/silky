//! 用户资料与内容：头像、全局提示词、项目、角色卡、群聊、感知、世界书、对话预设、技能、价格、正则、记忆。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::i18n::tr;

use super::*;

/// 头像的形状
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub(crate) enum AvatarShape {
    /// 圆角方形
    #[serde(rename = "rounded")]
    Rounded,
    /// 无法识别的值同样回落到圆形（serde 要求 other 写在最后一个变体上）
    #[default]
    #[serde(rename = "circle", other)]
    Circle,
}

/// 消息上方的头像与名字。名字留空用默认名（见 view/chat/profile.rs），头像留空用内置的默认头像
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ProfileSettings {
    /// 显示头像与名字
    pub(crate) show: bool,
    pub(crate) shape: AvatarShape,
    pub(crate) user_name: String,
    /// 导入后复制到数据目录里的头像（见 avatar.rs）；空串为默认头像
    pub(crate) user_avatar: String,
    pub(crate) bot_name: String,
    pub(crate) bot_avatar: String,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            show: true,
            shape: AvatarShape::default(),
            user_name: String::new(),
            user_avatar: String::new(),
            bot_name: String::new(),
            bot_avatar: String::new(),
        }
    }
}

/// 一条全局提示词
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct GlobalPrompt {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) text: String,
    pub(crate) off: bool,
}

/// 项目：一组对话共用的提示词；各对话的总结互相看得到（见 prompt.rs）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct Project {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) prompt: String,
    /// 这个项目自己的背景图（导入后复制到数据目录里，见 backdrop.rs）；空串用设置里的背景。铺在哪些页面见 bg_on
    pub(crate) background: String,
    pub(crate) bg_on: ProjectBg,
    /// 这个项目里视觉小说的人物焦点；None 跟着设置里的
    pub(crate) vn_focus: Option<VnFocus>,
}

/// 项目背景图铺在哪些页面
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProjectBg {
    /// 只铺在普通对话页
    Chat,
    /// 只铺在视觉小说的舞台
    Vn,
    /// 两处都铺；无法识别的值同样回落到这里（serde 要求 other 写在最后一个变体上）
    #[default]
    #[serde(other)]
    Both,
}

impl ProjectBg {
    pub(crate) const ALL: [Self; 3] = [Self::Both, Self::Chat, Self::Vn];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Both => tr("对话页和视觉小说"),
            Self::Chat => tr("只铺对话页"),
            Self::Vn => tr("只铺视觉小说"),
        }
    }

    pub(super) fn chat(self) -> bool {
        self != Self::Vn
    }

    pub(super) fn vn(self) -> bool {
        self != Self::Chat
    }
}

/// 开场白怎么来
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum GreetingMode {
    /// 用角色卡里写好的
    #[serde(rename = "custom")]
    Custom,
    /// 没有开场白
    #[serde(rename = "none")]
    None,
    /// AI 自己说（默认）。无法识别的值同样回落到这里（serde 要求 other 写在最后一个变体上）
    #[default]
    #[serde(rename = "ai", other)]
    Ai,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct CharacterCard {
    pub(crate) id: u64,
    pub(crate) name: String,
    /// 导入后复制到数据目录里的头像（见 avatar.rs）；空串沿用设置里的头像
    pub(crate) avatar: String,
    /// 只在这个角色的对话里注入的提示词
    pub(crate) prompt: String,
    pub(crate) greeting_mode: GreetingMode,
    pub(crate) greeting: String,
    /// 备选开场白（SillyTavern 的 alternate_greetings）
    pub(crate) greetings: Vec<String>,
    /// 新对话从开场白与备选开场白里随机挑一条；关着时总用 greeting
    pub(crate) random_greeting: bool,
    /// 角色备注（SillyTavern 的 depth_prompt）：插进对话记录，后面还有 note_depth 条消息（None 为 NOTE_DEPTH），以 note_role 的口吻
    pub(crate) note: String,
    pub(crate) note_depth: Option<u32>,
    pub(crate) note_role: PresetRole,
    /// 朗读这个角色的回复用的音色；空串沿用设置里的
    pub(crate) voice: String,
    /// 人物形象：视觉小说里的哪个人物（VnCharacter 的 id，0 为没有）。和 TA 开始对话时那个人物登场
    pub(crate) cast: u64,
    /// 和这个角色对话时用的用户身份（Persona 的 id，0 为不换）：SillyTavern 的“锁定身份到角色”
    pub(crate) persona: u64,
    /// 角色卡的作者、版本、作者备注（给人看的，不发给 AI）、标签
    pub(crate) creator: String,
    pub(crate) version: String,
    pub(crate) creator_notes: String,
    pub(crate) tags: Vec<String>,
    /// 收藏：角色卡页上排在前面
    pub(crate) fav: bool,
    /// 群聊里多爱说话（0..=1，SillyTavern 的 talkativeness）；None 为 0.5
    pub(crate) talkativeness: Option<f32>,
    /// 导入的卡里 Silky 用不上的扩展字段，导出时原样写回去
    #[serde(skip_serializing_if = "Value::is_null")]
    pub(crate) extensions: Value,
}

/// 一个用户身份（SillyTavern 的 Persona）：名字、头像、描述。正在用的那个同时写在 profile.user_name、
/// profile.user_avatar、user_info 里（见 Settings::mirror_persona），别处照旧读那几个字段
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct Persona {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) avatar: String,
    pub(crate) info: String,
}

/// 角色备注默认插在哪：同 SillyTavern，后面还有 4 条消息
pub(crate) const NOTE_DEPTH: u32 = 4;

impl CharacterCard {
    /// 这次新对话用的开场白：随机挑时 seed 决定是哪一条（空的不算）
    pub(crate) fn pick_greeting(&self, seed: u64) -> &str {
        if !self.random_greeting {
            return self.greeting.trim();
        }
        let all: Vec<&str> = std::iter::once(&self.greeting).chain(&self.greetings).map(|g| g.trim()).filter(|g| !g.is_empty()).collect();
        if all.is_empty() { "" } else { all[(seed % all.len() as u64) as usize] }
    }

    pub(crate) fn note_depth(&self) -> u32 {
        self.note_depth.unwrap_or(NOTE_DEPTH)
    }
}

/// 群里的气氛（见 view/chat/group.rs）
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum GroupMode {
    /// 多人角色扮演：各自只演自己的人物，场景里的言行
    #[serde(rename = "scene")]
    Scene,
    /// 像聊天软件里的群：消息短，说不说看自己。无法识别的值同样回落到这里（serde 要求 other 写在最后一个变体上）
    #[default]
    #[serde(rename = "chat", other)]
    Chat,
}

/// 一条消息之后怎么问各个成员
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum GroupPace {
    /// 一个一个问：有人开口，其余的人看到这句再决定
    #[serde(rename = "sequential")]
    Sequential,
    /// 同时问所有人，想说话的依次播出来；下一轮每个人都看得到这一轮同时说的话
    #[default]
    #[serde(rename = "parallel", other)]
    Parallel,
}

/// 成员看得到哪些消息
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum GroupSight {
    /// 裁判模型推理每条消息谁感知到了、感知到多少（见 ai/judge.rs）
    #[serde(rename = "judge")]
    Judge,
    /// 都看得到
    #[default]
    #[serde(rename = "all", other)]
    All,
}

/// 群：几张角色卡，各是一个 AI，各自决定说不说话
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct GroupCard {
    pub(crate) id: u64,
    pub(crate) name: String,
    /// 角色卡的 id，按加入的先后
    pub(crate) members: Vec<u64>,
    pub(crate) mode: GroupMode,
    pub(crate) pace: GroupPace,
    pub(crate) sight: GroupSight,
    /// 裁判用的 API 配置（api_profiles 的 id）；0 为聊天当前用的那套
    pub(crate) judge_api: u64,
    /// 场景说明：多人物模式写进每个成员的提示词，也交给裁判
    pub(crate) scene: String,
    /// 对方说一句之后，AI 们最多连着说几条；0 用模式的默认值
    pub(crate) max_run: u32,
}

impl GroupMode {
    /// 换模式时发言方式与可见性跟着换成这个模式的默认值
    pub(crate) fn defaults(self) -> (GroupPace, GroupSight) {
        match self {
            Self::Chat => (GroupPace::Parallel, GroupSight::All),
            Self::Scene => (GroupPace::Sequential, GroupSight::Judge),
        }
    }
}

impl GroupCard {
    /// 对方说一句之后，AI 们最多连着说几条
    pub(crate) fn run_limit(&self) -> u32 {
        match (self.max_run, self.mode) {
            (0, GroupMode::Chat) => 8,
            (0, GroupMode::Scene) => 6,
            (n, _) => n.min(64),
        }
    }
}

/// 裁判判定的一个成员对一条消息感知到多少（见 ai/judge.rs）
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Sense {
    Part,
    None,
    /// 全部感知到；无法识别的值同样回落到这里（serde 要求 other 写在最后一个变体上）
    #[default]
    #[serde(other)]
    All,
}

/// 一个成员对一条消息的感知
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct Heard {
    /// 角色卡 id
    pub(crate) who: u64,
    pub(crate) get: Sense,
    /// 只感知到一部分时，TA 实际得到的内容
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) part: String,
    /// 裁判的理由
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) why: String,
}

/// 裁判对一条消息的判定
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct Perception {
    /// 各成员的感知；不在这里的成员算全部感知到（裁判漏判、请求失败）
    pub(crate) heard: Vec<Heard>,
    /// 判完这条消息后的现场记录：下一次交给裁判
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) scene: String,
}

impl Perception {
    /// 这个成员对这条消息的感知
    pub(crate) fn of(&self, who: u64) -> Option<&Heard> {
        self.heard.iter().find(|h| h.who == who && h.get != Sense::All)
    }
}

/// 一个关键词：SillyTavern 的世界书里一个条目可以带好几条，也可以是 /表达式/ 写的正则（见 ai/world.rs）
fn keys_field<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(t) => crate::ai::prompt::split_keys(&t).map(str::to_owned).collect(),
        Value::Array(a) => a.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    })
}

/// 世界树的一个节点：提到关键词时注入。子节点触发时祖先一并注入，关掉的节点整棵子树都不生效
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct WorldEntry {
    pub(crate) id: u64,
    /// 父节点；0 为根
    pub(crate) parent: u64,
    pub(crate) name: String,
    /// 关键词，界面上一行填写、逗号或顿号隔开；导入的照原样一条一条存
    #[serde(deserialize_with = "keys_field")]
    pub(crate) keys: Vec<String>,
    pub(crate) text: String,
    pub(crate) off: bool,
    /// 常驻：不用提到也注入
    pub(crate) constant: bool,
    /// 只在和这个角色的对话里生效，连同整棵子树；0 为所有对话
    pub(crate) character: u64,
    /// 次要关键词：写了的话，关键词提到之后还要按 logic 看它们（SillyTavern 的 secondary_keys）
    #[serde(deserialize_with = "keys_field")]
    pub(crate) keys2: Vec<String>,
    pub(crate) logic: KeyLogic,
    /// 插进对话记录，后面还有 depth 条消息，以 role 的口吻；None 和别的世界设定放在一起
    pub(crate) depth: Option<u32>,
    pub(crate) role: PresetRole,
    /// 触发的概率（百分比）；None 为 100
    pub(crate) chance: Option<u8>,
    pub(crate) case_sensitive: bool,
    /// 全词匹配：关键词两头是字母、数字时，前后不能紧挨着别的字母、数字
    pub(crate) whole_word: bool,
    /// 关键词在最近几条消息里找；None 用世界树的设置（WorldOptions::scan_depth）
    pub(crate) scan_depth: Option<u32>,
    /// 递归：别的节点的内容提到它的关键词时不算触发（exclude_recursion）
    pub(crate) no_recurse: bool,
    /// 递归：它的内容不再去触发别的节点（prevent_recursion）
    pub(crate) stop_recurse: bool,
    /// 不占世界树的预算
    pub(crate) ignore_budget: bool,
    /// 定时效果（按对话里距触发处过去了多少条消息）：还没过 sticky 条的照常注入；过了之后 cooldown 条之内不触发；
    /// 对话不到 delay 条时不触发
    pub(crate) sticky: u32,
    pub(crate) cooldown: u32,
    pub(crate) delay: u32,
    /// 分组：同一组里一次只注入一个。group_override 的优先（按树的顺序取第一个），否则按权重（None 为 100）随机挑
    pub(crate) group: String,
    pub(crate) group_weight: Option<u32>,
    pub(crate) group_override: bool,
}

/// 快捷回复（SillyTavern 的 Quick Replies）：输入框上方的一排按钮
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct QuickSettings {
    /// 在输入框上方显示
    pub(crate) on: bool,
    pub(crate) items: Vec<QuickReply>,
}

impl Default for QuickSettings {
    fn default() -> Self {
        Self { on: true, items: Vec::new() }
    }
}

/// 一个快捷回复：按钮上的字，点了发的内容。以斜杠开头的是命令（见 ai/slash.rs）；insert 的放进输入框，不直接发
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct QuickReply {
    pub(crate) id: u64,
    pub(crate) label: String,
    pub(crate) text: String,
    pub(crate) insert: bool,
}

/// 世界树的全局设置
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct WorldOptions {
    /// 关键词在最近几条消息里找
    pub(crate) scan_depth: u32,
    /// 递归：注入的内容里提到的关键词接着触发别的节点
    pub(crate) recursive: bool,
    /// 递归最多几轮；0 为不限（程序里最多 MAX_RECURSION 轮）
    pub(crate) max_recursion: u32,
    /// 世界设定最多注入多少字；0 为不限
    pub(crate) budget: u32,
}

impl Default for WorldOptions {
    fn default() -> Self {
        Self { scan_depth: 6, recursive: true, max_recursion: 0, budget: 0 }
    }
}

/// 次要关键词怎么算（同 SillyTavern 的 selectiveLogic）
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeyLogic {
    /// 提到任意一个
    #[default]
    AndAny,
    /// 没有全部提到
    NotAll,
    /// 一个都没提到
    NotAny,
    /// 全部提到
    AndAll,
}

impl KeyLogic {
    pub(crate) const ALL: [Self; 4] = [Self::AndAny, Self::NotAll, Self::NotAny, Self::AndAll];
}

/// 预设条目以谁的口吻发出
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PresetRole {
    #[default]
    System,
    User,
    Assistant,
}

/// 预设条目放在哪里：按条目顺序排在对话前后，还是插进对话里离末尾 depth 条消息的位置
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PresetPlace {
    #[default]
    Relative,
    InChat,
}

/// 预设的一个条目（SillyTavern 的 prompt 加上它在 prompt_order 里的开关）。条目在列表里的先后就是发送的先后
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct PresetEntry {
    pub(crate) id: u64,
    /// SillyTavern 里的 identifier：main、chatHistory、charDescription 这些认得出的会换成程序里对应的内容
    pub(crate) identifier: String,
    pub(crate) name: String,
    pub(crate) role: PresetRole,
    pub(crate) content: String,
    pub(crate) on: bool,
    /// 占位条目：内容由程序填（角色卡、世界树、对话记录…），自己没有文字
    pub(crate) marker: bool,
    pub(crate) system_prompt: bool,
    pub(crate) place: PresetPlace,
    pub(crate) depth: u32,
    pub(crate) order: i32,
    pub(crate) forbid_overrides: bool,
    /// 文件里认不得的字段，导出时原样写回
    pub(crate) extra: serde_json::Map<String, Value>,
}

/// 一套对话预设（兼容 SillyTavern 的 Chat Completion 预设）：一列条目，加上采样参数
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct ChatPreset {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) entries: Vec<PresetEntry>,
    /// 预设里的采样参数；填了的盖过“API 与模型”里的
    pub(crate) params: ModelParams,
    pub(crate) use_params: bool,
    /// 文件顶层认不得的字段，导出时原样写回
    pub(crate) extra: serde_json::Map<String, Value>,
}

/// 一项技能（与 Claude 的 SKILL.md 同一种写法）：平时只把名字和说明告诉 AI，
/// 对方写 /名字 或提到关键词时（常驻的一直）把全文放进提示词
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct Skill {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) description: String,
    /// 关键词，逗号或顿号隔开
    pub(crate) keys: String,
    pub(crate) body: String,
    pub(crate) off: bool,
    pub(crate) always: bool,
    /// 从哪个目录导入的（技能附带的脚本、参考文件在那里；本地 agent 开着时 AI 能去读）
    pub(crate) dir: String,
}

/// 一个模型的价格（每百万 token 多少钱，币种见 Settings::currency）。model 可以只写开头：deepseek 管所有 deepseek-…
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct ModelPrice {
    pub(crate) model: String,
    pub(crate) input: f64,
    pub(crate) output: f64,
    /// 命中缓存的输入；0 按普通输入算
    pub(crate) cached: f64,
}

/// 一条正则脚本（兼容 SillyTavern 的 regex 扩展，导入导出见 data/regex_io.rs，套用见 text/regex_script.rs）。
/// 不改存下的原文：显示与发给 AI 时各套一遍
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct RegexScript {
    pub(crate) id: u64,
    pub(crate) name: String,
    /// `/pattern/flags` 或者直接写的正则（没有 g 只换第一处）
    pub(crate) find: String,
    /// 换成什么：$1、{{match}}、{{user}}、{{char}}
    pub(crate) replace: String,
    /// 从匹配到的文字里先去掉这些，再填进 {{match}}
    pub(crate) trim: Vec<String>,
    /// 套用在用户的消息上、AI 的回复上
    pub(crate) user: bool,
    pub(crate) ai: bool,
    /// 只改显示（SillyTavern 的 markdownOnly）、只改发给 AI 的（promptOnly）；都不勾两边都改
    pub(crate) display_only: bool,
    pub(crate) prompt_only: bool,
    pub(crate) off: bool,
    /// 只套用在倒数第 min..=max 条消息上（0 是最后一条）；只看发给 AI 的那一遍
    pub(crate) min_depth: Option<u32>,
    pub(crate) max_depth: Option<u32>,
    /// 只在和这个角色的对话里用；0 为所有对话
    pub(crate) character: u64,
}

/// AI 记住的一件事，所有对话都看得到
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub(crate) struct MemoryItem {
    pub(crate) id: u64,
    pub(crate) text: String,
    pub(crate) at: u64,
}
