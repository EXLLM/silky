//! AI 工作台：盖满窗口的一页（滑入方式与设置抽屉相同），放写起来长的内容与接 AI 的设置。
//! 一页一个主题：项目、角色卡、提示词（全局 / 局部 / 内置都显示在这里）、对话预设（兼容 SillyTavern）、技能、世界树、全局记忆、上下文总结、用户信息、
//! API 配置与模型参数、多模态与识别模型、通知与文件。
//! 列表型的页面是“上面一排标签选一项，下面编辑这一项”，所以输入框是固定的几个，换一项时把内容换进去。
//! 所有更改即时写入 Store，下一次请求生效。
//!
//! 整页是一块平表（见 view/widgets）：数据在这里（Studio），画在 pages.rs，样式与小部件在 parts.rs，
//! 数据的读写在 state.rs。输入框是 Edit，按键、光标、选区都归引擎。

mod extra;
mod pages;
mod parts;
mod preset_state;
pub(super) mod roleplay;
mod state;
#[cfg(test)]
mod studio_test;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use silky_flat::*;
use silky_flat::{Edit, EditScroll, Flat, Step};
use stream_pipe::client::ModelInfo;

use crate::ai::backend::Backend;
use crate::ai::prompt::Source;
use crate::data::store::{Store, PARAMS};
use crate::i18n::tr;
use crate::motion::spring::now;
use crate::view::widgets;
use crate::view::widgets::kit::Act;
use crate::view::widgets::drawer::Drawer;
use crate::view::widgets::panel_scroll::PanelScroll;
use crate::view::World;
use crate::MOBILE;
use state::RecogFields;

/// 按钮做完之后结果（“已删除”这些）留多久再换回原来的字
const ACT_SHOWN: std::time::Duration = std::time::Duration::from_millis(1400);
/// 多行输入框的最多字节数（提示词写长了也放得下）
const MAX_AREA_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Projects,
    Characters,
    Groups,
    Prompts,
    Presets,
    Skills,
    World,
    Memory,
    Summary,
    Me,
    Model,
    Media,
    Output,
    Regex,
    Quick,
    Usage,
    Backup,
}

impl Tab {
    const ALL: [Self; 17] = [Self::Projects, Self::Characters, Self::Groups,
        Self::Prompts, Self::Presets,
        Self::Regex, Self::Quick, Self::Skills, Self::World, Self::Memory, Self::Summary, Self::Me, Self::Model, Self::Media, Self::Output,
        Self::Usage,
        Self::Backup,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Projects => tr("项目"),
            Self::Characters => tr("角色卡"),
            Self::Groups => tr("群聊"),
            Self::Prompts => tr("提示词"),
            Self::Presets => tr("预设"),
            Self::Skills => tr("技能"),
            Self::World => tr("世界树"),
            Self::Memory => tr("全局记忆"),
            Self::Summary => tr("上下文总结"),
            Self::Me => tr("我的信息"),
            Self::Model => tr("API 与模型"),
            Self::Media => tr("多模态"),
            Self::Output => tr("通知与文件"),
            Self::Regex => tr("正则脚本"),
            Self::Quick => tr("快捷回复"),
            Self::Usage => tr("用量统计"),
            Self::Backup => tr("备份与还原"),
        }
    }
}

pub(crate) struct Studio {
    backend: Rc<Backend>,
    /// 键盘的焦点：就是整块界面的焦点（打开时交给它，见 root.rs）
    pub(crate) focus: FocusKey,
    /// 整块界面。根视图按 Tab 时交给平表切换输入框。
    pub(crate) flat: Flat<World>,
    drawer: Drawer,
    /// 窗口的宽、高与缩放，手机上顶上让出的高（每帧由 step 记下）
    room: (f32, f32, f32),
    top: f32,
    tab: Tab,
    scroll: PanelScroll,
    /// 各页选中的条目
    project: u64,
    character: u64,
    group: u64,
    prompt: u64,
    world: u64,
    memory: u64,
    profile: u64,
    /// 预设页选中的预设与条目，技能页选中的技能
    preset: u64,
    entry: u64,
    skill: u64,
    /// 快捷回复页选中的那一个
    quick: u64,
    /// 预设的名称、条目插进对话的深度、技能的用途（条目与技能的名称、正文用下面共用的几个框）
    preset_name: Edit,
    depth: Edit,
    desc: Edit,
    /// 预设、技能导入导出的结果
    preset_note: Option<Str>,
    preset_task: Option<Task<()>>,
    /// 名称、关键词、正文：几个页面共用，换一项时把内容换进去
    name: Edit,
    keys: Edit,
    body: Edit,
    body_scroll: Rc<EditScroll>,
    /// 提示词页上正在改的那一段：只有一个编辑框，编辑时嵌在那一段的位置上
    prompt_area: Edit,
    prompt_scroll: Rc<EditScroll>,
    editing: Option<Source>,
    /// 提示词页：false 按类别分开显示，true 全部提示词连成一列
    prompt_all: bool,
    /// 提示词导入导出的结果，显示在按钮下面
    io_note: Option<Str>,
    io_task: Option<Task<()>>,
    /// 项目背景图：导入中、出错的原因、选文件与导入的任务
    bg_busy: bool,
    bg_note: Option<Str>,
    bg_task: Option<Task<()>>,
    greeting: Edit,
    greeting_scroll: Rc<EditScroll>,
    /// 角色卡的备选开场白，一条一个框；角色备注（深度用上面的 depth）
    alts: Vec<(Edit, Rc<EditScroll>)>,
    note: Edit,
    note_scroll: Rc<EditScroll>,
    /// 角色卡的作者、版本、标签、群聊里多爱说话，作者备注；角色卡页按哪个标签筛
    cmeta: [Edit; 4],
    cnotes: Edit,
    cnotes_scroll: Rc<EditScroll>,
    tag_filter: Option<String>,
    /// 世界树节点的次要关键词、触发概率（插进对话的深度用上面的 depth）
    keys2: Edit,
    chance: Edit,
    /// 世界树节点的扫描深度、粘滞、冷却、延迟、分组权重，分组名；世界树的扫描深度、递归轮数、预算
    wnum: [Edit; 5],
    wgroup: Edit,
    wopt: [Edit; 3],
    user_info: Edit,
    user_scroll: Rc<EditScroll>,
    /// 我的信息页：名字（正在用的身份的名字）
    user_name: Edit,
    /// 当前对话的作者注释：打开工作台时从对话里拿一份（见 roleplay.rs），改了写回对话。深度用上面的 depth
    chat_note: crate::data::store::AuthorNote,
    note_text: Edit,
    note_text_scroll: Rc<EditScroll>,
    note_every: Edit,
    api_url: Edit,
    api_key: Edit,
    api_model: Edit,
    params: Vec<Edit>,
    extra: Edit,
    extra_scroll: Rc<EditScroll>,
    /// 另外认的思考标签
    think_tag: Edit,
    summary_every: Edit,
    summary_project: Edit,
    summary_keep: Edit,
    summary_model: Edit,
    message_max: Edit,
    message_kb: Edit,
    input_kb: Edit,
    context_kb: Edit,
    native_edge: Edit,
    native_keep: Edit,
    native_mb: Edit,
    recog: [RecogFields; 3],
    voice: Edit,
    /// 群聊：对方说一句之后 AI 们最多连着说几条
    max_run: Edit,
    metas: HashMap<String, ModelInfo>,
    fetching: bool,
    fetch_error: Option<Str>,
    fetch_task: Option<Task<()>>,
    avatar_error: Option<Str>,
    avatar_task: Option<Task<()>>,
    /// 导入聊天记录的结果
    import_note: Option<Str>,
    import_task: Option<Task<()>>,
    /// 各按钮按下后的状态（见 state.rs 的 act），按按钮的键
    acts: HashMap<Str, (Act, Instant)>,
    act_tasks: HashMap<Str, Task<()>>,
    /// 刚新建的项目、角色、标签、行：它头一帧按收着画，之后展开（见 pages.rs 的 born_open）
    born: Option<u64>,
    born_seen: Cell<bool>,
    /// 正则脚本页：选中的脚本，查找、去掉的文字、深度，试一试的样例（名称、替换用上面共用的框）
    regex: u64,
    find: Edit,
    trim: Edit,
    trim_scroll: Rc<EditScroll>,
    min_depth: Edit,
    max_depth: Edit,
    sample: Edit,
    sample_scroll: Rc<EditScroll>,
    /// 用量统计页：看哪一段（见 extra.rs 的 RANGES），清空按过一次，各模型价格的输入框（模型、输入、输出、缓存）
    usage_range: usize,
    usage_clear_armed: bool,
    prices: Vec<[Edit; 4]>,
    /// 备份页：导出的结果，选好了等确认的备份文件，还原的结果
    backup_note: Option<Str>,
    backup_task: Option<Task<()>>,
    restore_from: Option<std::path::PathBuf>,
    restore_note: Option<Str>,
}

/// 多行的输入框：编辑内容留在 Edit 里，最多这么多字节
fn area_edit(text: &str) -> Edit {
    let mut e = Edit::lines();
    e.set_max_bytes(MAX_AREA_BYTES);
    e.put(text);
    e
}

fn single(text: &str) -> Edit {
    Edit::line(text)
}

impl Studio {
    pub(crate) fn new(ui_family: Str, backend: Rc<Backend>, store: &Store, fx: &mut Fx<World>) -> Self {
        let flat = widgets::settings_page(ui_family, pages::view, fx.typesetter());
        flat.stepping(step);
        let focus = flat.focus_key();
        let recog = || RecogFields { url: single(""), key: Edit::secret(""), model: single(""), prompt: single("") };
        let params = PARAMS.iter().map(|_| single("")).collect();
        let mut this = Self {
            focus,
            flat,
            drawer: Drawer::new(),
            room: (0.0, 0.0, 1.0),
            top: 0.0,
            tab: Tab::Projects,
            scroll: PanelScroll::new(),
            project: 0,
            character: 0,
            group: 0,
            prompt: 0,
            world: 0,
            memory: 0,
            profile: 0,
            preset: 0,
            entry: 0,
            skill: 0,
            quick: 0,
            preset_name: single(""),
            depth: single(""),
            desc: single(""),
            preset_note: None,
            preset_task: None,
            name: single(""),
            keys: single(""),
            body: area_edit(""),
            body_scroll: Rc::default(),
            prompt_area: area_edit(""),
            prompt_scroll: Rc::default(),
            editing: None,
            prompt_all: false,
            io_note: None,
            io_task: None,
            bg_busy: false,
            bg_note: None,
            bg_task: None,
            greeting: area_edit(""),
            greeting_scroll: Rc::default(),
            alts: Vec::new(),
            note: area_edit(""),
            note_scroll: Rc::default(),
            cmeta: std::array::from_fn(|_| single("")),
            cnotes: area_edit(""),
            cnotes_scroll: Rc::default(),
            tag_filter: None,
            keys2: single(""),
            chance: single(""),
            wnum: std::array::from_fn(|_| single("")),
            wgroup: single(""),
            wopt: std::array::from_fn(|_| single("")),
            user_info: area_edit(""),
            user_scroll: Rc::default(),
            user_name: single(""),
            chat_note: Default::default(),
            note_text: area_edit(""),
            note_text_scroll: Rc::default(),
            note_every: single(""),
            api_url: single(""),
            api_key: Edit::secret(""),
            api_model: single(""),
            params,
            extra: area_edit(""),
            extra_scroll: Rc::default(),
            think_tag: single(""),
            summary_every: single(""),
            summary_project: single(""),
            summary_keep: single(""),
            summary_model: single(""),
            message_max: single(""),
            message_kb: single(""),
            input_kb: single(""),
            context_kb: single(""),
            native_edge: single(""),
            native_keep: single(""),
            native_mb: single(""),
            recog: [recog(), recog(), recog()],
            voice: single(""),
            max_run: single(""),
            metas: HashMap::new(),
            fetching: false,
            fetch_error: None,
            fetch_task: None,
            avatar_error: None,
            avatar_task: None,
            import_note: None,
            import_task: None,
            acts: HashMap::new(),
            act_tasks: HashMap::new(),
            born: None,
            born_seen: Cell::new(false),
            regex: 0,
            find: single(""),
            trim: area_edit(""),
            trim_scroll: Rc::default(),
            min_depth: single(""),
            max_depth: single(""),
            sample: area_edit(""),
            sample_scroll: Rc::default(),
            usage_range: 2,
            usage_clear_armed: false,
            prices: Vec::new(),
            backup_note: None,
            backup_task: None,
            restore_from: None,
            restore_note: None,
            backend,
        };
        this.load_fields(store);
        this
    }

    pub(crate) fn visible(&self) -> bool {
        self.drawer.shown(now())
    }

    pub(crate) fn covered(&self) -> bool {
        self.drawer.is_open() && self.progress() >= 1.0
    }

    /// 滑入滑出的进度（0 收起，1 盖满），按此刻求值
    pub(crate) fn progress(&self) -> f32 {
        self.drawer.progress(now())
    }

    /// 滑入滑出的平移（从窗口右边外面到盖满，width 是窗口宽）：按展开的位置排版，平移交给显卡按曲线逐帧求值，
    /// 与抽屉一样连续地走、不逐帧对齐像素（对齐了的话尾巴上一帧挪一像素、一帧不动，看着抖），这一页也不跟着逐帧重写
    pub(crate) fn slide(&self, width: f32) -> Motion {
        let tween = self.drawer.panel_tween();
        crate::view::widgets::tween::motion(now(), tween.end(), move |t| Pose::new((1.0 - tween.value(t)) * width, 0.0, 1.0))
    }

    pub(crate) fn open(&mut self, tab: Tab, store: &Store, fx: &mut Fx<World>) {
        self.drawer.set_open(true, now());
        // 隔了一阵没显示：重置引擎里的动画状态（见 Engine::restart）
        self.flat.restart();
        self.set_tab(tab, store, fx);
    }

    pub(crate) fn close(&mut self) {
        self.drawer.set_open(false, now());
    }

    /// 根视图每帧推进一次滑入滑出，返回是否还要下一帧
    pub(crate) fn tick(&mut self) -> bool {
        self.drawer.sliding(now())
    }
}

/// 每一帧写之前：记下窗口的大小与缩放，手机上顶上让出的高。变了就重写
fn step(w: &mut World, _: bool, fx: &mut Fx<World>) -> Step {
    let s = &mut w.studio;
    let pane = fx.pane();
    let v = pane.view_size();
    let room = (f32::from(v.width), f32::from(v.height), pane.scale_factor());
    let top = if MOBILE { f32::from(pane.visible_rect().top().max(Px(0.0))) } else { 0.0 };
    let (was_room, was_top) = (std::mem::replace(&mut s.room, room), std::mem::replace(&mut s.top, top));
    let rewrite = was_room != room || was_top != top;
    Step { rewrite, more: false }
}
