//! 右侧设置抽屉：API 地址、API Key、传输协议、模型（自动获取 + 筛选 / 自定义）。
//! 所有更改即时写入 Store。模型列表在这些时候自动拉取：每次打开抽屉、Key 停止输入片刻后、
//! 地址编辑完成（回车或离开输入框）时、切换协议时。
//! 地址不在“停止输入片刻后”拉取：拉取要带上 API Key，逐字输入途中停顿一下，Key 就会发给
//! `api.deepseek.co` 这类只打了一半、恰好可以解析的主机名（常被抢注做钓鱼）。
//! 协议与模型列表的“光标所在 / 当前选中”由滑动亮条标示，当前选中项另有灰条。点选时亮条、灰条往内缩一下再回弹；
//! 选中的模型名在筛选框里自左向右逐字写出（与打字同一套入场，光标跟着写出的字前进）。筛选框里是选中后写进去的模型名时不筛选，
//! 列表照常完整显示，用户改动后才恢复筛选。
//! 刷新按钮点一下至少转满一圈，获取模型列表期间持续旋转，结束后减速停在整圈上。
//! 整个面板与模型列表的滚动都与消息列表同一套物理（见 panel_scroll.rs）；模型列表固定行高，只建视口附近的行。
//!
//! 整个抽屉是一块平表（见 view/widgets），drawer 写表：设置本身在 main_page，各张卡片在各自的文件里
//! （services_panel.rs、tool_settings.rs、gen_settings.rs、bg_settings.rs、scope_settings.rs），页面自定义在 page_settings.rs

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use silky_flat::*;
use silky_flat::{block, col, cover, row, ty, Edit, Flat, Rest, Skin, Type, Ui};

use super::bg_settings::BgUi;
use super::box_settings::BoxUi;
use super::page_settings::PageUi;
use super::profile_settings::ProfileUi;
use super::services_panel::{hold_busy, Services};
use super::tool_settings::ToolUi;
use super::vn_settings::{tile_place, VnUi};
use crate::ai::backend::{exposes_key, is_cleartext, socket_url, Backend};
use crate::data::store::{ApiKind, Appearance, BgPage, Protocol, RetargetCurve, SpringOrder, Store, TextReload, ToolMode, ZoomMode};
use crate::i18n::{t, tr, trc, trf, Language};
use crate::theme::look;
use crate::util::{alpha_linear, sanitize_text};
use crate::view::chat::avatars::ArtSet;
use crate::view::widgets::{self, ink::*, kit::*};
use crate::view::vn::vn_cast::Use;
use crate::view::widgets::drawer::{DRAWER_EASE, PANEL_DUR};
use crate::view::widgets::icons::{paint_check, Icon};
use crate::view::widgets::panel_scroll::PanelScroll;
use crate::view::widgets::slide_bar::MarkFade;
use crate::view::{zoom, World};

/// 停止输入多久后自动拉取模型列表
const FETCH_DEBOUNCE: Duration = Duration::from_millis(700);
/// 服务端返回的模型列表的上限：条数与单个名称的字节数
const MAX_MODELS: usize = 2000;
const MAX_MODEL_BYTES: usize = 200;
/// 拉取失败的提示最多显示的字符数
const MAX_ERROR_CHARS: usize = 300;
const MODEL_ROW_H: f32 = 34.0;
const MODEL_ROWS_VISIBLE: usize = 7;
pub(crate) const PANEL_PAD: f32 = 24.0;
/// AI 工作台的入口：图标、名字、点进去的那一页
const STUDIO_ROWS: [(Icon, &str, super::studio::Tab); 6] = [
    (Icon::Wrench, t("API 配置与模型参数"), super::studio::Tab::Model),
    (Icon::Folder, t("项目"), super::studio::Tab::Projects),
    (Icon::User, t("角色卡"), super::studio::Tab::Characters),
    (Icon::Edit, t("提示词"), super::studio::Tab::Prompts),
    (Icon::Spark, t("世界树、记忆与总结"), super::studio::Tab::World),
    (Icon::Image, t("多模态与识别模型"), super::studio::Tab::Media),
];

/// 外观选项的名字与副标题。副标题一直是固定的字：选了、换了都不换字（换成系统此刻的外观会变宽、折行）
fn appearance_label(a: Appearance) -> (&'static str, &'static str) {
    match a {
        Appearance::System => (tr("跟随系统"), tr("随系统切换")),
        Appearance::Light => (tr("浅色"), tr("亮底深字")),
        Appearance::Dark => (tr("深色"), tr("暗底浅字")),
    }
}

/// 协议选项的标题与副标题
/// 弹簧阶数的标题与副标题（分段控件上的两个按钮）
fn spring_order_label(o: SpringOrder) -> (&'static str, &'static str) {
    match o {
        SpringOrder::Third => (tr("三阶"), tr("加速度连续")),
        SpringOrder::Second => (tr("二阶"), tr("起步立刻动")),
    }
}

/// 选了哪一种时，下面说明用到的地方与各自的代价
fn spring_order_hint(o: SpringOrder) -> &'static str {
    match o {
        SpringOrder::Third => tr("三阶（默认）：回弹折返、滚动途中又滚一格、消息框与思考过程随内容长高、来源卡片展开、输入框长高、光标滑动、编辑框跟着光标滚。这些地方换目标时加速度都连续，不顿；从静止起步慢 7～19ms。手指跟随、贴底、入场一直是二阶，不受这里影响"),
        SpringOrder::Second => tr("二阶：上面这些地方改用二阶，马上起步，但换目标时加速度会跳一下，连续滚动、连续长高时可能一顿一顿。手指跟随、贴底、入场一直是二阶，不受这里影响"),
    }
}

/// 改目标曲线的标题与副标题（分段控件上的两个按钮）
fn retarget_curve_label(c: RetargetCurve) -> (&'static str, &'static str) {
    match c {
        RetargetCurve::Quartic => (tr("四次"), tr("接上加速度")),
        RetargetCurve::Cubic => (tr("三次"), tr("只接速度")),
    }
}

/// 选了哪一种时，下面说明用到的地方与各自的代价
fn retarget_curve_hint(c: RetargetCurve) -> &'static str {
    match c {
        RetargetCurve::Quartic => tr("四次（默认）：中途改目标时起步也接上此刻的加速度，不再“推”一下；代价是顺着惯性往外多走的距离增加约四成，曲线也不再是标准的 CSS 三次"),
        RetargetCurve::Cubic => tr("三次：中途改目标只接上速度，加速度会突变一下，抽屉开到一半点关闭时会“推”一下。与 CSS 的 cubic-bezier 一致"),
    }
}

/// 全局文本动画的几种（分段控件上的按钮）
fn text_reload_label(m: TextReload) -> &'static str {
    match m {
        TextReload::Wave => tr("加载波"),
        TextReload::Swap => tr("换字"),
        TextReload::Mix => tr("混合"),
        TextReload::Off => trc("开关", "关闭"),
    }
}

/// 缩放途中的字的几种（分段控件上的按钮）
fn zoom_mode_label(m: ZoomMode) -> &'static str {
    match m {
        ZoomMode::Auto => tr("自动"),
        ZoomMode::Balanced => tr("平衡"),
        ZoomMode::Aggressive => tr("激进"),
        ZoomMode::Exact => tr("精确"),
    }
}

/// 选了哪一种时，下面说明代价
fn zoom_mode_hint(m: ZoomMode) -> &'static str {
    match m {
        ZoomMode::Auto => tr("自动（默认）：手机开着省电模式、或者热到系统开始限频时按平衡，别的时候按激进"),
        ZoomMode::Balanced => tr("平衡：缩放途中字号每变 19% 才重新栅格化一次，中间缩放着画，省电；缩放停下时字和平时一样清楚"),
        ZoomMode::Aggressive => tr("激进：缩放途中字号每变 3% 就重新栅格化一次、分给几个线程做，缩放中的字几乎和停下时一样；更费电"),
        ZoomMode::Exact => tr("精确：缩放途中每一帧都按此刻的字号和位置重新栅格化，缩放中的字和停下时一样清楚；最费电，来不及出帧时这一次缩放剩下的部分按激进"),
    }
}

/// 选了哪一种时，下面说明它在哪些地方、怎么动
fn text_reload_hint(m: TextReload) -> &'static str {
    match m {
        TextReload::Wave => tr("加载波（默认）：界面上的文字（设置、对话管理、抽屉、按钮、选择条、模型列表、芯片）重新露出来（滚进视口、打开抽屉、展开）、换了字、换了选中时，新字一个字接一个地升起、由虚到实，同消息滚回视口时的重新加载；样子跟着“页面自定义 → 对话加载动画”"),
        TextReload::Swap => tr("换字：重新露出来、换了字、换了选中时旧字飘走、新字升起，同“测试 → 测试中…”。拖滑块时一直在变的数值不动"),
        TextReload::Mix => tr("混合：重新露出来按加载波；换了字、换了选中时旧字飘走，新字按加载波一个字接一个地进来"),
        TextReload::Off => tr("关闭：界面上的文字都不加动画，换了直接换、选中只换颜色（消息正文、视觉小说台词的动画按它们自己的设置）"),
    }
}

fn protocol_label(p: Protocol) -> (&'static str, &'static str) {
    match p {
        Protocol::H3 => ("HTTP/3", "QUIC"),
        Protocol::H2 => ("HTTP/2", "TCP"),
        Protocol::H1 => ("HTTP/1.1", "SSE"),
    }
}

/// 接口写法选项的标题与副标题
fn api_kind_label(k: ApiKind) -> (&'static str, &'static str) {
    match k {
        ApiKind::Auto => (tr("自动"), tr("按地址")),
        ApiKind::Chat => ("Chat", "Completions"),
        ApiKind::Responses => ("OpenAI", "Responses"),
        ApiKind::Anthropic => ("Anthropic", "Messages"),
        ApiKind::Gemini => ("Gemini", "Google"),
    }
}

/// 工具调用选项的标题与副标题
fn tool_mode_label(m: ToolMode) -> (&'static str, &'static str) {
    match m {
        ToolMode::Auto => (tr("自动"), tr("认得的服务商用原生")),
        ToolMode::Native => (tr("原生"), "function calling"),
        ToolMode::Markup => (tr("标记"), tr("回复里写标记")),
    }
}

/// 模型列表来自服务端，不可信：名称会原样显示、存进设置、再随请求发回去。
/// 含控制字符或双向控制符（可让名称显示成另一个名字）、为空、超长的名称直接丢弃——改写过的名字服务端也不认；
/// 去掉重复项（列表行以名称区分，重复会让高亮与选中标记落在两行上），并限制总条数
fn clean_models(raw: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    raw.into_iter()
        .filter(|m| {
            let t = m.trim();
            !t.is_empty()
                && t.len() <= MAX_MODEL_BYTES
                && !t.contains(['\n', '\t'])
                && matches!(sanitize_text(t, true), Cow::Borrowed(_))
        })
        .map(|m| m.trim().to_owned())
        .filter(|m| seen.insert(m.clone()))
        .take(MAX_MODELS)
        .collect()
}

/// 拉取失败的提示可能夹带服务端返回的内容：去掉控制字符与双向控制符、压成一行并截断
fn clean_error(e: &str) -> String {
    let flat = sanitize_text(e, true).split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(MAX_ERROR_CHARS) {
        Some((at, _)) => format!("{}…", &flat[..at]),
        None => flat,
    }
}

fn protocol_hint(p: Protocol) -> &'static str {
    match p {
        Protocol::H3 => tr("QUIC 直连：握手最快，弱网与切换网络时更稳；走 UDP、不经代理，UDP 被拦截的网络无法使用"),
        Protocol::H2 => tr("TLS + HTTP/2：一条连接多路复用，头部压缩；可经 http / socks5 代理"),
        Protocol::H1 => tr("HTTP/1.1 长连接推送（SSE）：兼容性最好，支持明文 http 地址与代理"),
    }
}

fn api_kind_hint(k: ApiKind) -> &'static str {
    match k {
        ApiKind::Auto => tr("按 API 地址认：Anthropic 官方与各家的 /anthropic 兼容地址走 Messages，Gemini 官方地址走 generateContent，OpenAI 官方走 Responses，其余按 Chat Completions"),
        ApiKind::Chat => tr("OpenAI Chat Completions 及兼容它的接口：DeepSeek、Kimi、智谱、通义与多数中转"),
        ApiKind::Responses => tr("OpenAI Responses：新的 GPT 模型要用它调用工具，推理内容以加密形式传回"),
        ApiKind::Anthropic => tr("Anthropic Messages：Claude，以及 DeepSeek、Kimi、通义等的 Anthropic 兼容地址"),
        ApiKind::Gemini => tr("Gemini generateContent：思考签名原样传回"),
    }
}

fn tool_mode_hint(m: ToolMode) -> &'static str {
    match m {
        ToolMode::Auto => tr("本地 Agent 与 MCP 的工具：认得出的服务商（OpenAI、Claude、Gemini、DeepSeek、Kimi、智谱、通义、Mistral、OpenRouter）走接口原生的函数调用，中转与本机模型走回复里的标记"),
        ToolMode::Native => tr("总是走接口原生的函数调用：接口不支持时请求会失败"),
        ToolMode::Markup => tr("总是写回复里的标记：什么模型都能用，参数的 JSON 没有接口约束"),
    }
}

/// 筛选结果缓存的键：（筛选框文本版本，是否在显示选中的模型名，模型列表版本）
type ListKey = (u64, bool, u64);

#[derive(Clone, PartialEq, Debug)]
enum Fetch {
    Idle,
    Loading,
    Done(usize),
    Failed(String),
}

/// 设置里的预览图：背景、人物形象、头像都要在界面之外读入（要世界的可变借用），每一帧由 step 取来放在这里，写表时只读
#[derive(Default)]
pub(in crate::view) struct Previews {
    /// 视觉小说背景图与它的淡入进度
    pub(in crate::view) vn: Option<(Arc<Bitmap>, f32)>,
    /// 各页背景图此刻的样子（换图途中见 BgFrame::Swap）
    pub(in crate::view) bg: [Option<crate::view::vn::BgFrame>; BgPage::ALL.len()],
    /// 人物形象的缩略图，按形象的编号
    pub(in crate::view) thumbs: HashMap<u64, Thumb>,
    /// 助手与用户的头像（按 avatar::slot 的顺序）
    pub(in crate::view) faces: [Option<Rc<ArtSet>>; 2],
}

/// 一个形象的缩略图：取图时的尺寸（设备像素）、图与淡入进度
pub(in crate::view) struct Thumb {
    size: (u32, u32),
    pub(in crate::view) look: crate::view::vn::vn_cast::Look,
    pub(in crate::view) fade: f32,
}

pub(crate) struct SettingsPanel {
    pub(in crate::view) backend: Rc<Backend>,
    /// 联网搜索、语音合成、MCP（见 services_panel.rs）
    pub(in crate::view) svc: Services,
    /// 生成图片与视频（见 gen_settings.rs）
    pub(in crate::view) gen_ui: super::gen_settings::GenUi,
    /// 背景卡片的状态（见 bg_settings.rs）
    pub(in crate::view) bg_ui: BgUi,
    /// 对话框卡片的状态（见 box_settings.rs）
    pub(in crate::view) box_ui: BoxUi,
    /// 视觉小说卡片的状态（见 vn_settings.rs）
    pub(in crate::view) vn_ui: VnUi,
    /// 头像与名字卡片的状态（见 profile_settings.rs）
    pub(in crate::view) profile_ui: ProfileUi,
    /// 预览图（背景、人物形象、头像都与世界里别处共用，见 Previews）
    pub(in crate::view) previews: Previews,
    /// 排版量字用（页面自定义里天空一栏要量字的宽）
    pub(in crate::view) ts: Arc<Typesetter>,
    url: Edit,
    key: Edit,
    filter: Edit,
    /// 页面自定义里“帧率”的数字（见 page_settings.rs）
    pub(in crate::view) fps_field: Edit,
    fetch: Fetch,
    fetch_task: Option<Task<()>>,
    debounce: Option<Task<()>>,
    /// 地址改过、还没用新地址拉取过模型列表
    url_dirty: bool,
    /// 整个抽屉的界面
    pub(in crate::view) flat: Flat<World>,
    /// 抽屉开着（收起途中为假：各条目原地淡出）
    shown: bool,
    /// 整个面板的滚动
    scroll: PanelScroll,
    /// 模型列表的滚动
    model_scroll: PanelScroll,
    pub(in crate::view) page_ui: PageUi,
    /// 回收站里选中了哪些、“清空回收站”点过一次没有（见 trash_settings.rs）
    pub(in crate::view) trash_ui: super::trash_settings::TrashUi,
    /// 工具格式的卡片（见 tool_settings.rs）
    pub(in crate::view) tool_ui: ToolUi,
    /// 筛选框里是选中后写进去的模型名（而不是用户输入的筛选词）：此时不筛选，列表完整显示。
    /// 用户一改动筛选框就恢复为筛选词
    filter_shows_model: bool,
    /// 换了模型时勾的交叉淡化（见 MarkFade）
    model_mark: Rc<MarkFade>,
    /// 列表在选中项周围展开了几次（见 show_in_filter）：亮条直接落过去
    model_snap: u16,
    /// 模型列表取回过几次新的：刚取回的行淡入升起
    fetched: u64,
    /// 点过几下刷新
    refreshes: u32,
    /// 最近一次获取失败的原因：重新获取、改对了地址时错误这一行收起，收起途中还显示它
    last_fetch_error: Str,
    /// 筛选结果缓存：不必每次写界面都把整个模型列表复制、逐个转小写再筛一遍。键为（筛选框文本版本，是否在显示选中的模型名，模型列表版本）
    list_cache: RefCell<Option<(ListKey, Rc<Vec<String>>)>>,
    /// 模型列表版本：拉取成功、写入新列表时递增
    models_gen: u64,
    /// 这次获取是打开抽屉时的后台刷新（见 on_open）：刷新图标不转，手上有上次的列表时状态照旧显示它
    background_fetch: bool,
    /// 后台刷新开始前界面上显示的结果：刷新期间状态、空列表的说明与失败原因照旧按它显示，结果回来再换。
    /// 否则上次获取失败时，失败原因那一行在打开抽屉时先收起、几百毫秒后又展开，面板跟着一缩一伸，
    /// 停在最底部时看上去就是整页回弹了一下
    shown_before: Option<Fetch>,
    /// 各处“恢复默认”按钮走到哪一步（见 reset_act.rs）
    pub(in crate::view) resets: super::reset_act::Resets,
    /// 正拖着缩放比例的滑块：拖到的倍数（松手才缩放过去，见 zoom_scale）
    zoom_drag: Option<f32>,
}

#[cfg(test)]
#[path = "picker_test.rs"]
mod picker_test;

impl SettingsPanel {
    pub(crate) fn new(ui_family: Str, backend: Rc<Backend>, store: &Store, fx: &mut Fx<World>) -> Self {
        let s = &store.settings;
        let profile_ui = ProfileUi::new(&s.profile);
        let tool_ui = ToolUi::new(&s.tool_format);
        let (url, key, filter) = (Edit::line(&s.api_url), Edit::secret(&s.api_key), Edit::line(""));
        let fps_field = Edit::line(&s.page.fps_cap.to_string());
        let svc = Services::new(s);
        let gen_ui = super::gen_settings::GenUi::new(s);

        let ts = fx.typesetter().clone();
        let flat = widgets::settings_page(ui_family, drawer, &ts);
        flat.prepare_visible_text_only();
        flat.stepping(step);
        Self {
            resets: super::reset_act::Resets::default(),
            backend,
            svc,
            gen_ui,
            bg_ui: BgUi::default(),
            box_ui: BoxUi::default(),
            vn_ui: VnUi::new(),
            profile_ui,
            previews: Previews::default(),
            ts,
            url,
            key,
            filter,
            fps_field,
            fetch: Fetch::Idle,
            fetch_task: None,
            debounce: None,
            url_dirty: false,
            flat,
            shown: false,
            scroll: PanelScroll::new(),
            model_scroll: PanelScroll::nested(),
            page_ui: PageUi::new(),
            trash_ui: Default::default(),
            tool_ui,
            filter_shows_model: false,
            model_mark: Rc::new(MarkFade::new()),
            model_snap: 0,
            fetched: 0,
            refreshes: 0,
            last_fetch_error: Str::default(),
            list_cache: RefCell::new(None),
            models_gen: 0,
            background_fetch: false,
            shown_before: None,
            zoom_drag: None,
        }
    }

    /// 别处改了地址或 Key（工作台）：输入框跟上
    pub(crate) fn sync_credentials(&mut self, store: &Store, _: &mut Fx<World>) {
        let s = &store.settings;
        self.url.put(&s.api_url);
        self.key.put(&s.api_key);
    }

    /// 换了一套 API 配置：模型列表重新拉
    pub(crate) fn refetch_models(&mut self, store: &Store, fx: &mut Fx<World>) {
        self.models_gen += 1;
        self.fetch_models(store, fx);
    }

    fn save_credentials(&mut self, store: &mut Store) {
        let url = self.url.text.trim().to_owned();
        let key = self.key.text.trim().to_owned();
        store.update_settings(|st| {
            st.api_url = url;
            st.api_key = key;
        });
    }

    fn url_changed(&mut self, store: &mut Store) {
        self.save_credentials(store);
        // 正在等待的 Key 防抖拉取作废：它会把 Key 发往半截地址
        self.debounce = None;
        self.cancel_fetch();
        self.url_dirty = true;
    }

    fn key_changed(&mut self, store: &mut Store, fx: &mut Fx<World>) {
        self.save_credentials(store);
        self.cancel_fetch();
        fx.later(|w, _| w.credentials_changed());
        // Key 只会发往已经填好的地址：停止输入片刻后再拉取，不为每个按键发请求
        let post = fx.post();
        self.debounce = Some(fx.spawn(async move {
            silky_flat::Timer::after(FETCH_DEBOUNCE).await;
            post.send(|w: &mut World, fx| {
                if !w.settings.url_dirty {
                    w.settings.fetch_models(&w.store, fx);
                }
            });
        }));
    }

    fn filter_changed(&mut self) {
        self.filter_shows_model = false;
        self.model_scroll.jump_top();
    }

    /// 列表里恰好只剩一个匹配时选它，否则把输入当作自定义模型名；筛选框随后显示选中的模型
    fn pick_typed(&mut self, store: &mut Store) {
        let typed = self.filter.text.trim().to_owned();
        if !typed.is_empty() {
            let hits = self.filtered(store);
            let pick = if hits.len() == 1 { hits[0].clone() } else { typed };
            self.select_model(pick.clone(), store);
            self.show_in_filter(&pick, store);
        }
    }

    /// 填的数字随打随存（夹进范围）
    pub(super) fn fps_changed(&mut self, store: &mut Store) {
        if let Ok(n) = self.fps_field.text.trim().parse::<u32>() {
            let n = n.clamp(silky_flat::FRAME_CAP_RANGE.0, silky_flat::FRAME_CAP_RANGE.1);
            store.update_settings(|st| st.page.fps_cap = n);
        }
    }

    /// 填完了：框里换回实际用的值（填了范围外的、不是数字的）
    pub(super) fn fps_done(&mut self, store: &Store) {
        let n = store.settings.page.fps_cap.to_string();
        if self.fps_field.text.trim() != n {
            self.fps_field.put(&n);
        }
    }

    /// 地址编辑完成：按新地址预热连接并拉取模型列表
    fn commit_url(&mut self, store: &Store, fx: &mut Fx<World>) {
        fx.later(|w, _| w.credentials_changed());
        self.fetch_models(store, fx);
    }

    /// 抽屉打开时调用：亮条直接落在当前选项上；已配置就在后台刷新一次模型列表（先显示上次缓存的列表）
    pub(crate) fn on_open(&mut self, store: &Store, fx: &mut Fx<World>) {
        self.flat.restart();
        self.page_on_open(fx);
        self.services_on_open(store);
        if store.settings.configured() && self.fetch != Fetch::Loading {
            let before = self.fetch.clone();
            self.fetch_models(store, fx);
            self.background_fetch = true;
            self.shown_before = Some(before);
        }
    }

    /// 抽屉开合（根视图在抽屉动画期间逐帧告知）：收起时各条目原地淡出，打开时视口里的条目依次入场
    pub(crate) fn set_drawer_open(&mut self, open: bool) {
        self.shown = open;
    }

    fn select_protocol(&mut self, p: Protocol, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.protocol = p) {
            // 按新协议预热连接，并立即用它拉一次模型列表：协议在当前网络下不可用时马上就能看到
            fx.later(|w, _| w.credentials_changed());
            self.fetch_models(store, fx);
        }
    }

    /// 开 Unix 套接字：传输协议定为 HTTP/1.1（那一项随之收起）
    fn select_uds(&mut self, on: bool, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| {
            st.uds = on;
            if on {
                st.protocol = Protocol::H1;
            }
        }) {
            fx.later(|w, _| w.credentials_changed());
            self.fetch_models(store, fx);
        }
    }

    fn select_api_kind(&mut self, k: ApiKind, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.api_kind = k) {
            // 写法变了：按新写法预热连接，并立即用它拉一次模型列表
            fx.later(|w, _| w.credentials_changed());
            self.fetch_models(store, fx);
        }
    }

    /// 工具调用方式只影响之后的请求，不用重新拉模型列表
    fn select_tool_mode(m: ToolMode, store: &mut Store) {
        store.update_settings(|st| st.tool_mode = m);
    }

    /// 换界面语言：文字在这一帧整树换成新语言（见 i18n）
    fn select_language(l: Language, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.language = l) {
            // 不看 Store 的视图（对话记录抽屉、各个整页）也要重画
            fx.redraw_all();
        }
    }

    /// 换外观：整个界面在下一帧换成那一套颜色
    pub(in crate::view) fn select_spring_order(o: SpringOrder, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.page.spring_order = o) {
            fx.redraw_all();
        }
    }

    /// 拖缩放比例的滑块：按对数取倍数、取整到 5%；拖着时只记下，松手才缩放过去
    fn drag_zoom(w: &mut World, d: Drag) {
        if d.phase == DragPhase::End {
            if let Some(v) = w.settings.zoom_drag.take() {
                w.zoom.set(v);
            }
            return;
        }
        let v = zoom::MIN * ((zoom::MAX / zoom::MIN).ln() * d.at.x.clamp(0.0, 1.0)).exp();
        w.settings.zoom_drag = Some(((v * 20.0).round() / 20.0).clamp(zoom::MIN, zoom::MAX));
    }

    pub(in crate::view) fn select_zoom_mode(m: ZoomMode, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.page.zoom_mode = m) {
            fx.redraw_all();
        }
    }

    pub(in crate::view) fn select_text_reload(m: TextReload, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.page.text_reload = m) {
            fx.redraw_all();
        }
    }

    pub(in crate::view) fn select_retarget_curve(c: RetargetCurve, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.page.retarget_curve = c) {
            fx.redraw_all();
        }
    }

    pub(in crate::view) fn select_appearance(a: Appearance, store: &mut Store, fx: &mut Fx<World>) {
        if store.update_settings(|st| st.page.appearance = a) {
            fx.redraw_all();
        }
    }

    /// 地址或 Key 变了：进行中的拉取属于旧凭据，结果不能再写进模型列表（换服务商时会把旧列表与
    /// 自动选中的旧模型存进设置），释放任务即取消请求
    fn cancel_fetch(&mut self) {
        if self.fetch_task.take().is_some() && self.fetch == Fetch::Loading {
            self.fetch = Fetch::Idle;
        }
    }

    /// 界面上显示的获取结果：后台刷新期间仍是刷新前的那份（见 shown_before）
    fn shown_fetch(&self) -> &Fetch {
        match (&self.fetch, &self.shown_before) {
            (Fetch::Loading, Some(before)) if self.background_fetch => before,
            (f, _) => f,
        }
    }

    fn fetch_models(&mut self, store: &Store, fx: &mut Fx<World>) {
        self.background_fetch = false;
        self.shown_before = None;
        self.debounce = None;
        self.url_dirty = false;
        let s = &store.settings;
        if !s.configured() {
            self.fetch = Fetch::Idle;
            self.fetch_task = None;
            return;
        }
        self.fetch = Fetch::Loading;
        let fut = self.backend.list_models(&s.chat_url(), &s.api_key, s.protocol, s.api_kind);
        let started = silky_flat::now();
        let post = fx.post();
        self.fetch_task = Some(fx.spawn(async move {
            let r = fut.await;
            // 连不上的地址几毫秒就失败：“正在获取…”刚升起就被换回“获取失败”，错误那一行也是刚收起又弹出来。
            // 等它完整升起、流光扫过一遍，错误行收完，再换成结果
            hold_busy(started).await;
            post.send(move |w: &mut World, _| w.settings.fetched(r, &mut w.store));
        }));
    }

    /// 模型列表回来了
    fn fetched(&mut self, r: Result<Vec<String>, String>, store: &mut Store) {
        match r {
            Ok(models) => {
                let models = clean_models(models);
                self.fetch = Fetch::Done(models.len());
                // 和手上的列表一样（打开抽屉时的后台刷新多半如此）：行不重新淡入升起
                let same = models == store.settings.models;
                if !same {
                    self.models_gen += 1;
                    self.fetched += 1;
                }
                store.update_settings(|s| {
                    // 还没选模型、或之前选的已不在列表里（换了服务商）时，默认选第一个
                    let keep = !s.model.is_empty() && (models.is_empty() || models.contains(&s.model));
                    if !keep {
                        if let Some(first) = models.first() {
                            s.model.clone_from(first);
                        }
                    }
                    s.models = models;
                });
            }
            Err(e) => {
                let e = clean_error(&e);
                self.last_fetch_error = e.clone().into();
                self.fetch = Fetch::Failed(e);
            }
        }
        self.shown_before = None;
    }

    fn select_model(&mut self, model: String, store: &mut Store) {
        store.update_settings(|st| st.model = model);
    }

    /// 在列表里点选第 i 行：模型名在筛选框里逐字写出
    fn pick_from_list(&mut self, i: usize, store: &mut Store) {
        let Some(model) = self.filtered(store).get(i).cloned() else { return;
        };
        self.select_model(model.clone(), store);
        self.show_in_filter(&model, store);
    }

    /// 把模型名写进筛选框：清掉原有内容，模型名用打字特效自左向右错峰写出。
    /// 列表因此从筛选结果恢复为完整列表时，按选中项保持在原来的屏幕位置换算滚动偏移，
    /// 亮条直接落在它上面：整个列表在选中项周围展开，选中项本身不跳动
    fn show_in_filter(&mut self, model: &str, store: &Store) {
        let before = self.filtered(store);
        self.filter.stream(model);
        self.filter_shows_model = true;
        let after = self.filtered(store);
        let (Some(a), Some(b)) = (before.iter().position(|m| m == model), after.iter().position(|m| m == model)) else {
            return;
        };
        if a != b || before.len() != after.len() {
            let view_h = MODEL_ROW_H * after.len().min(MODEL_ROWS_VISIBLE) as f32;
            let y = self.model_scroll.pos() + (b as f32 - a as f32) * MODEL_ROW_H;
            self.model_scroll.jump(y, MODEL_ROW_H * after.len() as f32, view_h);
            self.model_snap = self.model_snap.wrapping_add(1);
        }
    }

    fn filtered(&self, store: &Store) -> Rc<Vec<String>> {
        let filter = &self.filter;
        let key = (filter.text_version, self.filter_shows_model, self.models_gen);
        if let Some((k, list)) = &*self.list_cache.borrow() {
            if *k == key {
                return list.clone();
            }
        }
        let q = filter.text.trim().to_lowercase();
        let models = &store.settings.models;
        let list = Rc::new(if q.is_empty() || self.filter_shows_model {
            models.clone()
        } else {
            models.iter().filter(|m| m.to_lowercase().contains(&q)).cloned().collect()
        });
        *self.list_cache.borrow_mut() = Some((key, list.clone()));
        list
    }
}

/// 每一帧写之前：把预览用的图取来（要读入的此刻开始读，见 Previews）。变了、还在淡入就重写
fn step(w: &mut World, _: bool, fx: &mut Fx<World>) -> Step {
    if !w.settings.shown {
        return Step { rewrite: false, more: false };
    }
    let sf = fx.pane().scale_factor();
    let World { settings: p, backdrop, backgrounds, cast, avatars, store, .. } = w;
    let (mut rewrite, mut more) = (false, false);
    // 页面自定义里才有的：视觉小说背景、人物形象的缩略图、头像的预览
    if p.page_ui.shown() {
        let vn = backdrop.image(fx);
        let same = match (&p.previews.vn, &vn) {
            (Some((a, x)), Some((b, y))) => Arc::ptr_eq(a, b) && x == y,
            (a, b) => a.is_none() == b.is_none(),
        };
        rewrite |= !same;
        more |= vn.as_ref().is_some_and(|(_, fade)| *fade < 1.0);
        p.previews.vn = vn;
        let mut live = Vec::new();
        for form in store.settings.vn.characters.iter().flat_map(|c| &c.forms) {
            live.push(form.id);
            let Some((tw, th)) = cast.aspect(form.id).map(tile_place) else { continue;
            };
            let size = ((tw * sf).round() as u32, (th * sf).round() as u32);
            let have = p.previews.thumbs.get(&form.id);
            if have.is_some_and(|t| t.size == size && t.fade >= 1.0) {
                continue;
            }
            if let Some((look, fade)) = cast.image(form.id, Use::Thumb, size.0, size.1) {
                more |= fade < 1.0;
                p.previews.thumbs.insert(form.id, Thumb { size, look, fade });
                rewrite = true;
            }
        }
        let before = p.previews.thumbs.len();
        p.previews.thumbs.retain(|id, _| live.contains(id));
        rewrite |= p.previews.thumbs.len() != before;
        let shape = store.settings.profile.shape;
        for role in [crate::text::message::Role::Assistant, crate::text::message::Role::User] {
            let art = avatars.art(role, super::profile_settings::PREVIEW, sf, shape, fx);
            let face = &mut p.previews.faces[crate::media::avatar::slot(role)];
            rewrite |= match (&*face, &art) {
                (Some(a), Some(b)) => !Rc::ptr_eq(a, b),
                (a, b) => a.is_some() != b.is_some(),
            };
            *face = art;
        }
    }
    // 背景卡片里各页背景的缩略图
    for (slot, page) in p.previews.bg.iter_mut().zip(backgrounds.iter_mut()) {
        let frame = page.frame(fx);
        let still = matches!(&frame, Some(crate::view::vn::BgFrame::Still(_, fade)) if *fade >= 1.0);
        let same = match (&*slot, &frame) {
            (None, None) => true,
            (Some(crate::view::vn::BgFrame::Still(a, x)), Some(crate::view::vn::BgFrame::Still(b, y))) => Arc::ptr_eq(a, b) && x == y,
            _ => false,
        };
        rewrite |= !same;
        more |= frame.is_some() && !still;
        *slot = frame;
    }
    // 收起页面自定义：滑走了才从界面里拿掉
    if p.page_ui.close_due() {
        rewrite = true;
    }
    more |= p.page_ui.closing();
    Step { rewrite, more }
}

// —— 界面 ——

/// 整个抽屉：设置本身；点进页面自定义时它从右边滑进来，把设置推向左边（与设置抽屉同一套抽屉动画）
fn drawer(w: &World, ui: &mut Ui<World>) {
    let p = &w.settings;
    let kit = &Kit::now();
    let page = p.page_open();
    ui.node(&DRAWER, 0, |ui| {
        ui.scroller(&MAIN[usize::from(page)], 0, p.scroll.driver(), |ui| {
            ui.shift(if page { -1.0 } else { 0.0 }, 0.0);
            ui.entrance(p.shown, entry(look().option_entry, 1.0, LIST_LAG));
            ui.node(&COLUMN, 0, |ui| main_page(w, ui, kit));
        });
        if p.page_ui.shown() {
            ui.scroller(&PAGE, 1, p.page_ui.scroll.driver(), |ui| {
                ui.shift(if page { 0.0 } else { 1.0 }, 0.0);
                ui.arrive(1.0);
                ui.entrance(page, entry(look().option_entry, ROW_PACE, ROW_LAG));
                if p.page_ui.trash {
                    super::trash_settings::page(w, ui, kit);
                } else {
                    super::page_settings::page(w, ui, kit);
                }
            });
        }
    });
}

/// 一项设置
#[track_caller]
fn item(ui: &mut Ui<World>, skin: &'static Skin, f: impl FnOnce(&mut Ui<World>)) {
    ui.node(skin, 0, f);
}

fn main_page(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let s = &w.store.settings;
    ui.node(&HEADER, 0, |ui| {
        ui.node(&TITLES, 0, |ui| {
            ui.text(&PLAIN, &TITLE, tr("设置"));
            ui.text(&PLAIN, &GUIDE, tr("连接任意 OpenAI 兼容接口，更改即时保存"));
        });
        kit.close(ui, |_, fx| fx.later(|w, fx| w.close_drawers(fx)));
    });

    // 连接：先把模型连上
    ui.text(&GROUP, &GROUP_TITLE, tr("连接"));
    item(ui, &ITEM_SMOOTH, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("API 地址"));
            let hint = if s.uds { "/run/llm.sock" } else { "https://api.deepseek.com" };
            kit.field(ui, 0, &p.url, hint, |w: &mut World| Some(&mut w.settings.url), |ui| {
                ui.on_change(|w, _| w.settings.url_changed(&mut w.store));
                ui.on_submit(|w, fx| w.settings.commit_url(&w.store, fx));
                ui.on_blur(|w, fx| {
                    if w.settings.url_dirty {
                        w.settings.commit_url(&w.store, fx);
                    }
                });
            });
            let guide = if s.uds {
                tr("填套接字文件的绝对路径；接口路径写在 : 后面，如 /run/llm.sock:/v1，未写路径时自动补全 /v1")
            } else {
                tr("可填根地址或带 /v1 的地址，未写路径时自动补全 /v1")
            };
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, guide, false));
            // 明文 http 发往别的机器：Key 会以明文经过网络，提醒一下（局域网里的本地模型服务也会命中，只提示不拦截）
            ui.fold(&FOLD_8, 0, exposes_key(&socket_url(&p.url.text, s.uds)), |ui| {
                ui.node(&FOLDED_8, 0, |ui| ui.text(&PLAIN, &WARN, tr("明文 http 地址：API Key 与对话内容会不加密地发往这台主机，公网服务请改用 https")));
            });
        });
    });
    item(ui, &ITEM_SMOOTH, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, "API Key");
            kit.field(ui, 0, &p.key, "sk-…", |w: &mut World| Some(&mut w.settings.key), |ui| {
                ui.on_change(|w, fx| w.settings.key_changed(&mut w.store, fx));
                ui.on_submit(|w, fx| w.settings.fetch_models(&w.store, fx));
            });
            ui.text(&PLAIN, &GUIDE, tr("只保存在本机的配置文件中，请求时按接口写法放进请求头（Bearer、x-api-key 或 x-goog-api-key）"));
        });
    });
    // 开着 Unix 套接字时只走 HTTP/1.1，没得选：整项收起
    ui.fold(&ITEM_FOLD, 0, !s.uds, |ui| {
        item(ui, &ITEM_FOLDED, |ui| {
            ui.node(&STACK, 0, |ui| {
                ui.text(&PLAIN, &LABEL, tr("传输协议"));
                kit.segments_two(ui, &Protocol::ALL.map(protocol_label), s.protocol.index(), |w, fx, i| w.settings.select_protocol(Protocol::ALL[i], &mut w.store, fx));
                // 换协议时说明换成另一句（长短不一、行数不同）：旧字飘走、新字升起，这一项的高度平滑伸缩
                ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, protocol_hint(s.protocol), false));
                if s.protocol != Protocol::H1 && is_cleartext(&s.api_url) {
                    ui.text(&PLAIN, &GUIDE_ACCENT, tr("当前是明文 http 地址：HTTP/2 与 HTTP/3 都需要 TLS，请求会自动改用 HTTP/1.1"));
                }
            });
        });
    });
    item(ui, &ITEM_SMOOTH, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("Unix 套接字"));
            let items = [(trc("开关", "关闭"), "TCP / QUIC"), (trc("开关", "开启"), "UDS")];
            kit.segments_two(ui, &items, usize::from(s.uds), |w, fx, i| w.settings.select_uds(i == 1, &mut w.store, fx));
            let hint = if s.uds {
                tr("经本机的套接字文件连接本地 LLM 推理服务，不经网络与代理，只走 HTTP/1.1")
            } else {
                tr("经网络连接上面的 API 地址")
            };
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, hint, false));
        });
    });
    item(ui, &ITEM_SMOOTH, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("接口写法"));
            let current = ApiKind::ALL.iter().position(|k| *k == s.api_kind).unwrap_or(0);
            kit.segments_two(ui, &ApiKind::ALL.map(api_kind_label), current, |w, fx, i| {
                    w.settings.select_api_kind(ApiKind::ALL[i], &mut w.store, fx)
                },
            );
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, api_kind_hint(s.api_kind), false));
        });
    });
    item(ui, &ITEM_SMOOTH, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("工具调用"));
            let current = ToolMode::ALL.iter().position(|m| *m == s.tool_mode).unwrap_or(0);
            kit.segments_two(ui, &ToolMode::ALL.map(tool_mode_label), current, |w, _, i| SettingsPanel::select_tool_mode(ToolMode::ALL[i], &mut w.store));
            ui.node(&PLAIN, 0, |ui| {
                ui.swap(&PLAIN, &GUIDE, tool_mode_hint(s.tool_mode), false)
            });
        });
    });
    item(ui, &ITEM, |ui| models(w, ui, kit));

    // AI 工作台：项目、角色、提示词这些写起来长的内容，页面铺满窗口
    ui.text(&GROUP, &GROUP_TITLE, tr("AI 工作台"));
    item(ui, &ITEM, |ui| {
        kit.nav(ui, &STUDIO_ROWS.map(|(icon, title, _)| (icon, tr(title), None)), |_, fx, i| {
            let tab = STUDIO_ROWS[i].2;
            fx.later(move |w, fx| w.open_studio(tab, fx));
        });
    });

    // 角色与项目：对话列表看哪个项目、新对话和哪个角色开始
    ui.text(&GROUP, &GROUP_TITLE, tr("角色与项目"));
    item(ui, &ITEM, |ui| super::scope_settings::scope_card(w, ui, kit));

    // 对话记录里删掉的先进回收站，在这里恢复或彻底删掉
    ui.text(&GROUP, &GROUP_TITLE, tr("对话记录"));
    item(ui, &ITEM, |ui| {
        let n = w.store.trash_len();
        let status = if n == 0 { tr("空").to_owned() } else { trf("{} 个对话", &[&n]) };
        kit.nav(ui, &[(Icon::Trash, tr("回收站"), Some(&status))], |w, _, _| w.settings.open_trash());
    });

    // 外观：最常来调的。先是两个点进去的页面，再是背景图片
    ui.text(&GROUP, &GROUP_TITLE, tr("外观"));
    item(ui, &ITEM, |ui| {
        kit.nav(ui, &[(Icon::Sliders, tr("页面自定义"), None), (Icon::Drop, tr("玻璃材质"), Some(SettingsPanel::glass_status(&w.store)))], |w, fx, i| match i {
            0 => w.settings.open_page(fx),
            _ => fx.later(|w, fx| w.open_glass(fx)),
        });
    });
    item(ui, &ITEM, |ui| {
        ui.node(&STACK, 0, |ui| {
            let current = s.page.appearance;
            ui.text(&PLAIN, &LABEL, tr("浅色与深色"));
            kit.segments_two(ui, &Appearance::ALL.map(appearance_label), current.index(), |w, fx, i| SettingsPanel::select_appearance(Appearance::ALL[i], &mut w.store, fx));
            ui.text(&PLAIN, &GUIDE, tr("浅色、深色各有一套颜色与对话框颜色，在页面自定义里分别调"));
        });
    });
    item(ui, &ITEM, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("语言"));
            kit.segments_two(ui, &Language::ALL.map(Language::label), s.language.index(), |w, fx, i| SettingsPanel::select_language(Language::ALL[i], &mut w.store, fx));
            ui.text(&PLAIN, &GUIDE, tr("只换界面上的文字；发给 AI 的提示词、已存的对话与角色不变"));
        });
    });
    item(ui, &ITEM, |ui| super::bg_settings::bg_card(w, ui, kit));

    // 动画：弹簧的阶数。二阶与三阶的区别只在换目标的那一刻，停稳的时间两种一样
    ui.text(&GROUP, &GROUP_TITLE, tr("动画"));
    item(ui, &ITEM, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("弹簧阶数"));
            kit.segments_two(ui, &SpringOrder::ALL.map(spring_order_label), s.page.spring_order.index(), |w, fx, i| SettingsPanel::select_spring_order(SpringOrder::ALL[i], &mut w.store, fx));
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, spring_order_hint(s.page.spring_order), false));
            ui.text(&PLAIN, &GUIDE, tr("区别在换目标的那一刻：二阶的加速度会跳一下，三阶不会。停稳的时间两种一样，三阶从静止起步慢一点点"));
        });
    });
    item(ui, &ITEM, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("改目标曲线"));
            kit.segments_two(ui, &RetargetCurve::ALL.map(retarget_curve_label), s.page.retarget_curve.index(), |w, fx, i| SettingsPanel::select_retarget_curve(RetargetCurve::ALL[i], &mut w.store, fx));
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, retarget_curve_hint(s.page.retarget_curve), false));
            ui.text(&PLAIN, &GUIDE, tr("只影响中途改目标的过渡：抽屉开到一半点关闭、折叠快速来回点。从静止起步的过渡不变"));
        });
    });
    item(ui, &ITEM, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("全局文本动画"));
            kit.segments(ui, &TextReload::ALL.map(text_reload_label), s.page.text_reload.index(), |w, fx, i| SettingsPanel::select_text_reload(TextReload::ALL[i], &mut w.store, fx));
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, text_reload_hint(s.page.text_reload), false));
        });
    });
    item(ui, &ITEM, |ui| {
        ui.node(&STACK, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("缩放中的字"));
            kit.segments(ui, &ZoomMode::ALL.map(zoom_mode_label), s.page.zoom_mode.index(), |w, fx, i| SettingsPanel::select_zoom_mode(ZoomMode::ALL[i], &mut w.store, fx));
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &GUIDE, zoom_mode_hint(s.page.zoom_mode), false));
            ui.text(&PLAIN, &GUIDE, tr("Ctrl + 滚轮、触控板或两根手指捏合缩放页面，Ctrl + 0 还原。两种只是代价不同，缩放的样子一样"));
        });
    });
    item(ui, &ITEM, |ui| zoom_scale(w, ui, kit));

    // 能力：给 AI 接上的东西
    ui.text(&GROUP, &GROUP_TITLE, tr("能力"));
    item(ui, &ITEM, |ui| super::services_panel::search_card(w, ui, kit));
    item(ui, &ITEM, |ui| super::tool_settings::tool_card(w, ui, kit));
    item(ui, &ITEM, |ui| super::services_panel::mcp_card(w, ui, kit));
    // iOS 不能运行别的程序
    if !cfg!(target_os = "ios") {
        item(ui, &ITEM, |ui| super::services_panel::agent_card(w, ui, kit));
    }
    item(ui, &ITEM, |ui| super::services_panel::tts_card(w, ui, kit));
    item(ui, &ITEM, |ui| super::gen_settings::gen_card(w, ui, kit));
    ui.node(&FOOTER[kit.lines()], 0, |ui| {
        ui.text(&PLAIN, &GUIDE, if crate::MOBILE { tr("提示：回车立即刷新模型列表，点击左侧空白处关闭") } else { tr("提示：Tab 切换输入框，回车立即刷新模型列表，Esc 或点击左侧空白处关闭") });
    });
}

/// 缩放比例：滑块按对数铺（放大一倍、缩小一半走一样长）。拖着时只动滑块上的数，松手才缩放过去：
/// 抽屉自己也跟着缩放，拖着就缩的话轨道在光标底下变长变短，越拖越乱。不是原大时底下出“恢复默认”，回到 100%
fn zoom_scale(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let v = p.zoom_drag.unwrap_or_else(|| w.zoom.goal());
    let at = ((v / zoom::MIN).ln() / (zoom::MAX / zoom::MIN).ln()).clamp(0.0, 1.0);
    let value = format!("{:.0}%", v * 100.0);
    let slide = Slide { id: 0x4_0000, label: tr("缩放比例"), value: &value, at, held: p.zoom_drag.is_some(), glass: kit.control_glass() };
    let (label, act) = p.resets.act("zoom-reset");
    ui.node(&STACK, 0, |ui| {
        // 这一块自己是一栏：“恢复默认”有亮条，与上下的框交接
        kit.hover_bar(ui);
        kit.slider(ui, 0, &slide, |ui| kit.groove(ui, at), |w, _, d| SettingsPanel::drag_zoom(w, d));
        kit.pop_pill_line(ui, 1, (v - 1.0).abs() > 1e-3 || p.resets.shown("zoom-reset"), 8, label, act, |w, fx| {
            super::reset_act::reset(w, super::reset_act::settings_home, "zoom-reset", fx, |w, _| w.zoom.set(1.0))
        });
        ui.text(&PLAIN, &GUIDE, tr("整个窗口放大、缩小的倍数（50%–300%），下次打开还是这么大。Ctrl + 0 也能回到 100%"));
    });
}

/// 模型：状态与刷新、筛选框、列表、获取失败的原因、当前使用的
fn models(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let s = &w.store.settings;
    let list = p.filtered(&w.store);
    let shown = p.shown_fetch();
    // 获取中扫着流光；结果回来时字换过去、颜色渐变过去。后台刷新的结果多半不变，不在“正在获取…”和原来的字之间换来换去
    let quiet = p.background_fetch && !s.models.is_empty();
    let loading = *shown == Fetch::Loading && !quiet;
    let (status, ink) = match shown {
        Fetch::Loading if quiet => (trf("共 {} 个", &[&s.models.len()]), 0),
        Fetch::Loading => (tr("正在获取…").to_owned(), 1),
        Fetch::Done(k) => (trf("共 {} 个", &[&k]), 0),
        Fetch::Failed(_) => (tr("获取失败").to_owned(), 2),
        Fetch::Idle => (String::new(), 0),
    };
    ui.node(&STACK, 0, |ui| {
        ui.node(&MODEL_HEAD, 0, |ui| {
            ui.text(&PLAIN, &LABEL, tr("模型"));
            ui.swap(&MODEL_STATUS, &MODEL_STATES[ink], &status, false);
            ui.leaf(&FILL, 0);
            // 后台刷新时不转
            kit.refresh(ui, p.fetch == Fetch::Loading && !p.background_fetch, p.refreshes, |w, fx| {
                w.settings.refreshes += 1;
                w.settings.fetch_models(&w.store, fx);
            });
        });
        kit.field(ui, 0, &p.filter, tr("搜索模型，或输入名称后回车直接使用"), |w: &mut World| Some(&mut w.settings.filter), |ui| {
            ui.on_change(|w, _| w.settings.filter_changed());
            ui.on_submit(|w, _| w.settings.pick_typed(&mut w.store));
        });
        kit.framed(ui, &SELECT, |ui| {
            // 列表框的高度追着行数（空的时候是两行高的提示）
            ui.node(&MODEL_BOX, 1, |ui| {
                if list.is_empty() {
                    ui.node(&MODEL_EMPTY, 0, |ui| {
                        let msg = p.no_models(shown, &w.store);
                        ui.swap(&PLAIN, &MODEL_NOTE, msg, loading);
                    });
                } else {
                    // 列表铺满框：框伸缩途中亮条还在往新的地方滑，不裁在最后那么高里。框最后多高由空的一块撑
                    let tall = ui.styled(block().h(MODEL_ROW_H * list.len().min(MODEL_ROWS_VISIBLE) as f32));
                    ui.leaf(tall, 0);
                    ui.scroller(&MODEL_VIEW, 1, p.model_scroll.driver(), |ui| model_rows(p, &list, &s.model, ui, kit));
                }
            });
        });
        // 获取失败的原因：失败时平滑地展开、淡入，重新获取、连上了时收起
        ui.fold(&FOLD_8, 0, matches!(shown, Fetch::Failed(_)), |ui| {
            ui.node(&FOLDED_8, 0, |ui| ui.node(&APPEAR, 0, |ui| ui.swap(&PLAIN, &WARN, &p.last_fetch_error, false)));
        });
        ui.node(&MODEL_NOW, 0, |ui| {
            ui.text(&PLAIN, &NOTE, tr("当前使用"));
            // 换了模型：旧名字飘走、新名字升起
            ui.swap(&PLAIN, &MODEL_NAME, if s.model.is_empty() { tr("未选择") } else { &s.model }, false);
        });
    });
}

/// 模型列表的行：灰条在当前模型上，亮条跟着光标；当前模型后面打勾
fn model_rows(p: &SettingsPanel, list: &[String], selected: &str, ui: &mut Ui<World>, kit: &Kit) {
    let n = list.len();
    let cur = list.iter().position(|m| m == selected);
    let now = silky_flat::now();
    p.model_mark.sync(cur, now);
    if p.model_mark.animating(now) {
        ui.until(silky_flat::ease::secs(now) + 0.5);
    }
    let [_, (old, _)] = p.model_mark.marks(now);
    let content = ui.styled(block().h(MODEL_ROW_H * n as f32));
    ui.node(content, 0, |ui| {
        let rest = Rest { at: cur, pitch: MODEL_ROW_H, snap: p.model_snap, ..Rest::default() };
        kit.list_mark(ui, rest);
        kit.list_bar(ui, rest);
        let seen = ui.in_view(n, MODEL_ROW_H);
        let at = ui.styled(MODEL_ROWS.abs(0.0, MODEL_ROW_H * seen.start as f32));
        ui.node(at, 0, |ui| {
            // 刚取回一份新的：一排行淡入升起
            ui.node(&MODEL_FRESH, p.fetched, |ui| {
                ui.delay(0.04);
                for i in seen {
                    let on = cur == Some(i);
                    ui.node(&MODEL_ROW, i as u64, |ui| {
                        ui.cell(MODEL_RADIUS);
                        ui.on_press(move |w, _| w.settings.pick_from_list(i, &mut w.store));
                        ui.node(&FILL, 0, |ui| ui.swap_recolor(&PLAIN, &MODEL_TEXT[usize::from(on)], &list[i], on));
                        // 换了模型：新的那一项的勾一笔画出来，旧的那一项的勾同时淡掉
                        if on || old == Some(i) {
                            let marks = p.model_mark.clone();
                            ui.draw(&MODEL_CHECK[usize::from(on)], 1, move |d, w| {
                                let [(cur, k), (old, a)] = marks.marks(silky_flat::now());
                                let (k, a) = if cur == Some(i) {
                                    (k, 1.0)
                                } else if old == Some(i) {
                                    (1.0, a)
                                } else {
                                    (0.0, 0.0)
                                };
                                paint_check(w, d.bounds.at(), CHECK, alpha_linear(d.fill, d.fill.a * a), k);
                            });
                        }
                    });
                }
            });
        });
    });
}

impl SettingsPanel {
    /// 列表是空的时候说什么
    fn no_models(&self, shown: &Fetch, store: &Store) -> &'static str {
        match shown {
            Fetch::Loading => tr("正在从服务端获取模型列表…"),
            _ if !self.filter_shows_model && !self.filter.text.trim().is_empty() => tr("没有匹配的模型，回车即可直接使用输入的名称"),
            _ if !store.settings.configured() => tr("填写 API 地址与 Key 后会自动获取模型列表"),
            // 改了地址或 Key、旧的拉取已作废，新的还没开始
            Fetch::Idle => tr("地址或 Key 有改动：回车或离开输入框后重新获取模型列表"),
            _ => tr("服务端没有返回模型，可在上方输入模型名称后回车"),
        }
    }
}

/// 抽屉里滚动途中排队入场最多等多久
const LIST_LAG: f32 = 0.15;
/// 页面自定义里每一行也各自入场：一屏有二三十行，间隔按比例缩短，排队多等一会儿
const ROW_PACE: f32 = 0.3;
const ROW_LAG: f32 = 0.35;
const EASE: Curve = Curve::new(DRAWER_EASE.x1, DRAWER_EASE.y1, DRAWER_EASE.x2, DRAWER_EASE.y2);

static DRAWER: Skin = block().full().hidden();
static MAIN: [Skin; 2] = {
    const M: Skin = cover().scrolls().by_size().slide(PANEL_DUR, EASE).ease_on(PANEL_DUR, EASE);
    [M, M.opacity(0.0)]
};
static PAGE: Skin = cover().scrolls().by_size().slide(PANEL_DUR, EASE).arrives().quiet();
const ITEM_GAP: f32 = 22.0;
static COLUMN: Skin = col().pad(PANEL_PAD).gap(ITEM_GAP);
static ITEM: Skin = block().reveal();
/// 会变高变矮的条目（换协议、出现提示）：高度平滑伸缩，下面的条目跟着滑过去
static ITEM_SMOOTH: Skin = block().reveal().smooth();
/// 会整项收起的条目：收起时连同上面的间距一起合上（抵掉 COLUMN 的 gap）
static ITEM_FOLD: Skin = block().margin_t(-ITEM_GAP).smooth();
static ITEM_FOLDED: Skin = block().pad_t(ITEM_GAP).reveal();
static HEADER: Skin = row().start().between().reveal();
static TITLES: Skin = col().gap(4.0);
static TITLE: Type = ty(20.0, TEXT).semibold();
static FOOTER: [Skin; 2] = [block().pad_t(8.0).reveal(), block().pad_t(8.0).border_t(1.0, LINE).reveal()];
static GUIDE_ACCENT: Type = ty(12.0, ACCENT).line(17.0);

const MODEL_RADIUS: f32 = 6.0;
static MODEL_HEAD: Skin = row().center().gap(8.0);
static MODEL_STATUS: Skin = block().ease(silky_flat::fx::TRANSITION);
static MODEL_STATES: [Type; 3] = [ty(12.0, MUTED), ty(12.0, ACCENT), ty(12.0, DANGER)];
static MODEL_BOX: Skin = block().smooth_on(0.38, Curve::new(0.25, 0.8, 0.25, 1.0));
static MODEL_VIEW: Skin = cover().scrolls();
static MODEL_EMPTY: Skin = row().h(MODEL_ROW_H * 2.0).hidden().center().middle().pad_xy(16.0, 0.0);
static MODEL_NOTE: Type = ty(12.0, MUTED);
const MODEL_ROWS: Skin = block().w_full();
static MODEL_FRESH: Skin = col().appear();
static MODEL_ROW: Skin = row().h(MODEL_ROW_H).fixed().pad_xy(10.0, 0.0).center().gap(8.0).pointer();
static MODEL_TEXT: [Type; 2] = [ty(13.0, TEXT).line(18.0).ellipsis(), ty(13.0, CHOSEN).line(18.0).medium().ellipsis()];
const CHECK: f32 = 15.0;
static MODEL_CHECK: [Skin; 2] = [block().size(CHECK, CHECK).fixed().fill(HEAD), block().size(CHECK, CHECK).fixed().fill(CHOSEN_HEAD)];
static MODEL_NOW: Skin = row().gap(4.0);
static MODEL_NAME: Type = ty(12.0, TEXT).medium();

#[cfg(test)]
mod tests {
    use super::{clean_error, clean_models, MAX_ERROR_CHARS, MAX_MODELS, MAX_MODEL_BYTES};

    #[test]
    fn untrusted_model_ids_are_filtered() {
        let raw: Vec<String> = [" gpt-4o ", "gpt-4o", "", "  ", "a\nb", "evil\u{202E}lmth.exe", "bell\u{7}", "deepseek-chat"]
            .into_iter()
            .map(String::from)
            .chain([("x".repeat(MAX_MODEL_BYTES + 1))])
            .collect();
        assert_eq!(clean_models(raw), ["gpt-4o", "deepseek-chat"], "去空白、去重，丢弃换行 / 控制符 / 双向控制符 / 超长的名称");
        let many: Vec<String> = (0..MAX_MODELS + 10).map(|i| format!("m{i}")).collect();
        assert_eq!(clean_models(many).len(), MAX_MODELS);
    }

    #[test]
    fn fetch_error_is_flattened_and_capped() {
        assert_eq!(clean_error("502 bad\n  gateway\u{202E}"), "502 bad gateway");
        let e = clean_error(&"错".repeat(MAX_ERROR_CHARS + 50));
        assert_eq!(e.chars().count(), MAX_ERROR_CHARS + 1);
        assert!(e.ends_with('…'));
    }
}
