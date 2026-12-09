//! Settings：整个设置文件，各部分的总表。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::i18n::Language;

use super::*;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Settings {
    pub(crate) api_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
    /// 上次成功拉取的模型列表，打开设置时先展示它，再在后台刷新
    pub(crate) models: Vec<String>,
    pub(crate) protocol: Protocol,
    /// API 地址是 Unix 套接字的路径（本机的模型服务）：只走 HTTP/1.1，开着时传输协议锁在 HTTP/1.1
    pub(crate) uds: bool,
    /// 聊天接口的写法
    pub(crate) api_kind: ApiKind,
    /// 工具走原生调用还是标记
    pub(crate) tool_mode: ToolMode,
    pub(crate) search: SearchSettings,
    pub(crate) tts: TtsSettings,
    /// 生成图片与视频
    pub(crate) media_gen: GenSettings,
    pub(crate) mcp: Vec<McpServerConfig>,
    pub(crate) agent: AgentSettings,
    pub(crate) vn: VnSettings,
    pub(crate) profile: ProfileSettings,
    pub(crate) glass: GlassSettings,
    /// 回复显示在对话框里（与提问的气泡相对）；关掉时回复直接铺在页面上
    pub(crate) reply_box: bool,
    /// 提问显示在对话框（气泡）里；关掉时提问直接铺在页面上，仍然靠右
    pub(crate) user_box: bool,
    /// 页面自定义
    pub(crate) page: PageSettings,
    /// 工具调用：回复里的工具标记生效，发给 AI 的提示词里写明用法（见 tools.rs）。关掉时标记不执行，提示词里也不提（默认开）
    pub(crate) tool_calls: bool,
    /// 工具的写法与单独的开关，只记改过的工具（键见 tools.rs 的 SPECS）
    pub(crate) tool_format: BTreeMap<String, ToolTags>,
    pub(crate) bot_style: BoxStyle,
    pub(crate) user_style: BoxStyle,
    /// 深色外观下两种对话框的颜色（见 Settings::bubble）
    pub(crate) bot_style_dark: BoxStyle,
    pub(crate) user_style_dark: BoxStyle,
    pub(crate) backgrounds: BackgroundSettings,
    /// 保存的多套 API 配置（当前用的那套同时写在上面的 api_url 等字段里，见 Store::update_settings）
    pub(crate) api_profiles: Vec<ApiProfile>,
    /// 当前用的配置；0 为不属于任何保存的配置
    pub(crate) active_api: u64,
    /// 调节后端模型参数
    pub(crate) params: ModelParams,
    /// 全局提示词：每个对话都带上
    pub(crate) prompts: Vec<GlobalPrompt>,
    /// 用户填写的自己的信息：AI 看得到
    pub(crate) user_info: String,
    /// 保存的用户身份（正在用的那个同时写在 profile 与 user_info 里，见 mirror_persona）
    pub(crate) personas: Vec<Persona>,
    /// 正在用的身份；0 为不属于任何保存的身份
    pub(crate) active_persona: u64,
    /// 项目：几个对话共用一份提示词，总结互通
    pub(crate) projects: Vec<Project>,
    pub(crate) characters: Vec<CharacterCard>,
    /// 群聊
    pub(crate) groups: Vec<GroupCard>,
    /// 对话抽屉里选中的项目与角色，新对话归入它们；0 为不选
    pub(crate) current_project: u64,
    pub(crate) current_character: u64,
    /// 选中的群：新对话是这个群的群聊（与 current_character 二选一）
    pub(crate) current_group: u64,
    /// 世界树
    pub(crate) world: Vec<WorldEntry>,
    pub(crate) world_opts: WorldOptions,
    /// 全局变量（{{setglobalvar}}、/setglobalvar，见 ai/macros.rs）：所有对话共用
    pub(crate) global_vars: BTreeMap<String, String>,
    pub(crate) quick: QuickSettings,
    /// 另外认的思考标签名（写 reasoning 就认 <reasoning>…</reasoning>）：模型把思考写在正文里时按它拆出来
    /// （SillyTavern 的 Reasoning Formatting）。<think>、<thinking> 总是认
    pub(crate) think_tag: String,
    /// 对话预设（兼容 SillyTavern）；active_preset 为 0 时不用预设，提示词照程序自己的排法
    pub(crate) presets: Vec<ChatPreset>,
    pub(crate) active_preset: u64,
    /// 技能
    pub(crate) skills: Vec<Skill>,
    pub(crate) memory: MemorySettings,
    pub(crate) message_limit: MessageLimitSettings,
    pub(crate) summary: SummarySettings,
    pub(crate) notify: NotifySettings,
    pub(crate) media: MediaSettings,
    /// 改过的内置提示词文字，键见 prompt::BuiltinKey；没有的键用程序自带的。识别图片、视频、音频不在这里，存在 media 里
    pub(crate) builtin_text: BTreeMap<String, String>,
    /// 发给 AI 的提示词总开关：关着时 AI 什么提示词都不带，只看到对话消息
    pub(crate) prompts_on: bool,
    /// 界面语言（见 i18n）：只换界面上的字，发给 AI 的提示词与已存的数据不变
    pub(crate) language: Language,
    /// 各模型的价格与币种符号：用量统计按它算花了多少钱（见 data/usage.rs）
    pub(crate) prices: Vec<ModelPrice>,
    pub(crate) currency: String,
    /// 正则脚本，按顺序套用
    pub(crate) regex: Vec<RegexScript>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            api_url: DEFAULT_API_URL.into(),
            api_key: String::new(),
            model: String::new(),
            models: Vec::new(),
            protocol: Protocol::default(),
            uds: false,
            api_kind: ApiKind::default(),
            tool_mode: ToolMode::default(),
            search: SearchSettings::default(),
            tts: TtsSettings::default(),
            media_gen: GenSettings::default(),
            mcp: Vec::new(),
            agent: AgentSettings::default(),
            vn: VnSettings::default(),
            profile: ProfileSettings::default(),
            glass: GlassSettings::default(),
            reply_box: true,
            user_box: true,
            page: PageSettings::default(),
            tool_calls: true,
            tool_format: BTreeMap::new(),
            bot_style: BoxStyle { hue: 0.0, sat: 0.0, light: 1.0, alpha: 0.24 },
            user_style: BoxStyle { hue: 221.21213, sat: 0.8319328, light: 0.53333336, alpha: 0.51 },
            bot_style_dark: BoxStyle::of(silky_flat::hex_rgb(0x1e222a).into()),
            user_style_dark: BoxStyle { hue: 227.0, sat: 0.8319328, light: 0.53333336, alpha: 1.0 },
            backgrounds: BackgroundSettings::default(),
            api_profiles: Vec::new(),
            active_api: 0,
            params: ModelParams::default(),
            prompts: Vec::new(),
            user_info: String::new(),
            personas: Vec::new(),
            active_persona: 0,
            projects: Vec::new(),
            characters: Vec::new(),
            groups: Vec::new(),
            current_project: 0,
            current_character: 0,
            current_group: 0,
            world: Vec::new(),
            world_opts: WorldOptions::default(),
            global_vars: BTreeMap::new(),
            quick: QuickSettings::default(),
            think_tag: String::new(),
            presets: Vec::new(),
            active_preset: 0,
            skills: Vec::new(),
            memory: MemorySettings::default(),
            message_limit: MessageLimitSettings::default(),
            summary: SummarySettings::default(),
            notify: NotifySettings::default(),
            media: MediaSettings::default(),
            builtin_text: BTreeMap::new(),
            prompts_on: false,
            language: Language::default(),
            prices: Vec::new(),
            currency: "$".into(),
            regex: Vec::new(),
        }
    }
}

/// 手写 Debug：API Key 不进日志、断言失败信息与崩溃输出
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("api_url", &self.api_url)
            .field("api_key", &if self.api_key.is_empty() { "" } else { "***" })
            .field("model", &self.model)
            .field("models", &self.models.len())
            .field("protocol", &self.protocol)
            .field("uds", &self.uds)
            .field("search", &(self.search.enabled, self.search.provider, !self.search.key.is_empty()))
            .field("tts", &(&self.tts.url, &self.tts.model, &self.tts.voice, !self.tts.key.is_empty()))
            .field("media_gen", &[&self.media_gen.image, &self.media_gen.video].map(|g| (g.enabled, &g.url, &g.model, !g.key.is_empty())))
            .field("mcp", &self.mcp.iter().map(|m| &m.name).collect::<Vec<_>>())
            .field("agent", &self.agent)
            .field("vn", &self.vn)
            .field("profile", &self.profile)
            .field("glass", &self.glass)
            .field("reply_box", &self.reply_box)
            .field("page", &self.page)
            .field("user_box", &self.user_box)
            .field("bot_style", &self.bot_style)
            .field("user_style", &self.user_style)
            .field("bot_style_dark", &self.bot_style_dark)
            .field("user_style_dark", &self.user_style_dark)
            .field("backgrounds", &self.backgrounds)
            .field("api_profiles", &self.api_profiles.len())
            .field("projects", &self.projects.len())
            .field("characters", &self.characters.len())
            .field("groups", &self.groups.len())
            .field("presets", &self.presets.len())
            .field("active_preset", &self.active_preset)
            .field("skills", &self.skills.len())
            .finish()
    }
}

impl Settings {
    /// 这种外观下的对话框颜色：bot 为 AI 回复，否则为用户提问
    pub(crate) fn bubble(&self, bot: bool, dark: bool) -> BoxStyle {
        match (bot, dark) {
            (true, false) => self.bot_style,
            (false, false) => self.user_style,
            (true, true) => self.bot_style_dark,
            (false, true) => self.user_style_dark,
        }
    }

    pub(crate) fn bubble_mut(&mut self, bot: bool, dark: bool) -> &mut BoxStyle {
        match (bot, dark) {
            (true, false) => &mut self.bot_style,
            (false, false) => &mut self.user_style,
            (true, true) => &mut self.bot_style_dark,
            (false, true) => &mut self.user_style_dark,
        }
    }

    pub(crate) fn configured(&self) -> bool {
        !self.api_url.trim().is_empty() && !self.api_key.trim().is_empty()
    }

    pub(crate) fn project(&self, id: u64) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// 正在用的预设
    pub(crate) fn preset(&self) -> Option<&ChatPreset> {
        (self.active_preset != 0).then(|| self.presets.iter().find(|p| p.id == self.active_preset)).flatten()
    }

    /// 项目 project 里这一页的背景图：项目有自己的背景、并且铺在这一页时用它，否则用设置里的
    pub(crate) fn bg_path(&self, project: u64, page: BgPage) -> &str {
        match self.project(project) {
            Some(p) if page == BgPage::Chat && !p.background.is_empty() && p.bg_on.chat() => &p.background,
            _ => self.backgrounds.path(page),
        }
    }

    /// 项目 project 里视觉小说舞台的背景图
    pub(crate) fn vn_bg_path(&self, project: u64) -> &str {
        match self.project(project) {
            Some(p) if !p.background.is_empty() && p.bg_on.vn() => &p.background,
            _ => &self.vn.background,
        }
    }

    /// 项目 project 里视觉小说的人物焦点：项目选过的用它，否则用设置里的
    pub(crate) fn vn_focus(&self, project: u64) -> VnFocus {
        self.project(project).and_then(|p| p.vn_focus).unwrap_or(self.vn.focus)
    }

    pub(crate) fn character(&self, id: u64) -> Option<&CharacterCard> {
        self.characters.iter().find(|c| c.id == id)
    }

    pub(crate) fn group(&self, id: u64) -> Option<&GroupCard> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// 选中这个群、准备开始新群聊：成员的人物形象都登场
    pub(crate) fn start_with_group(&mut self, id: u64) {
        self.current_group = id;
        self.current_character = 0;
        let casts: Vec<u64> = self.group(id).map_or(Vec::new(), |g| g.members.iter().filter_map(|&m| self.character(m)).map(|c| c.cast).collect());
        for v in self.vn.characters.iter_mut().filter(|v| casts.contains(&v.id)) {
            v.on_stage = true;
        }
    }

    /// 选中这个角色、准备和 TA 开始新对话：TA 的人物形象（视觉小说里的人物）登场
    pub(crate) fn start_with_character(&mut self, id: u64) {
        self.current_character = id;
        self.current_group = 0;
        let cast = self.character(id).map_or(0, |c| c.cast);
        if let Some(v) = self.vn.characters.iter_mut().find(|v| v.id == cast) {
            v.on_stage = true;
        }
    }

    /// 连接的设置改过之后，把它们写回当前用的那套配置：配置里记的始终是最新的
    pub(in crate::data) fn mirror_profile(&mut self) {
        let (url, key, protocol, model, params) = (self.api_url.clone(), self.api_key.clone(), self.protocol, self.model.clone(), self.params.clone());
        let (api_kind, tool_mode, uds) = (self.api_kind, self.tool_mode, self.uds);
        if let Some(p) = self.api_profiles.iter_mut().find(|p| p.id == self.active_api) {
            (p.url, p.key, p.protocol, p.model, p.params) = (url, key, protocol, model, params);
            (p.api_kind, p.tool_mode, p.uds) = (api_kind, tool_mode, uds);
        }
    }

    /// 名字、头像、我的信息改过之后写回正在用的身份
    pub(in crate::data) fn mirror_persona(&mut self) {
        let (name, avatar, info) = (self.profile.user_name.clone(), self.profile.user_avatar.clone(), self.user_info.clone());
        if let Some(p) = self.personas.iter_mut().find(|p| p.id == self.active_persona) {
            (p.name, p.avatar, p.info) = (name, avatar, info);
        }
    }

    /// 换成一个保存的身份
    pub(crate) fn use_persona(&mut self, id: u64) {
        let Some(p) = self.personas.iter().find(|p| p.id == id).cloned() else { return;
        };
        (self.profile.user_name, self.profile.user_avatar, self.user_info) = (p.name, p.avatar, p.info);
        self.active_persona = id;
    }

    /// 聊天的 API 地址，按 uds 换成 Unix 套接字的写法（见 backend::socket_url）
    pub(crate) fn chat_url(&self) -> String {
        crate::ai::backend::socket_url(&self.api_url, self.uds)
    }

    /// 换成一套保存的配置
    pub(crate) fn use_profile(&mut self, id: u64) {
        let Some(p) = self.api_profiles.iter().find(|p| p.id == id).cloned() else { return;
        };
        self.api_url = p.url;
        self.api_key = p.key;
        self.protocol = p.protocol;
        self.uds = p.uds;
        self.model = p.model;
        self.params = p.params;
        self.api_kind = p.api_kind;
        self.tool_mode = p.tool_mode;
        self.models.clear();
        self.active_api = id;
    }
}
