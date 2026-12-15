//! ChatRoot：整个应用的世界，持有各个面板与共用的记录；构造、退出前收尾，以及启动时选定界面用的字体族。

use chat::{bar_drag, profile};
use debug::hud;
use settings::{bg_light, glass_settings, studio};
use std::cell::RefCell;
use std::rc::Rc;
use widgets::blur;

use silky_flat::*;

use crate::ai::backend::Backend;
use crate::data::store::{Settings, Store};

use crate::data::store::BgPage;
use chat::avatars::Avatars;
use chat::history_panel::HistoryPanel;
use chat::input_view::InputView;
use chat::page_slide::PageSlide;
use chat::picker::Picker;
use debug::render_stats::RenderStats;
use settings::bg_settings::Backgrounds;
use settings::settings_panel::SettingsPanel;
use vn::vn_cast::Cast;
use vn::{Backdrop, Vn};
use widgets::drawer::Drawers;

use super::*;
use crate::view::chat_view::*;

/// 整个应用的世界：每张表都是 `Flat<World>`，事件处理拿着它的 `&mut`
pub(crate) type World = ChatRoot;

/// 窗口根视图，只做拼装：消息列表（ChatView）、输入框（InputView）各自是世界里的一块。
/// 每一帧世界改过就重写各张表，没变的块不往下走
pub(crate) struct ChatRoot {
    pub(crate) focus: FocusKey,
    pub(crate) chat: ChatView,
    pub(crate) input: InputView,
    pub(in crate::view) stats: RenderStats,
    /// 顶栏的帧率等读数，见 hud.rs
    pub(in crate::view) hud: hud::Hud,
    /// 对话记录与设置：各面板共用这一份
    pub(crate) store: Store,
    /// 头像的贴图：消息列表（各页共用）与设置面板里的预览共用
    pub(crate) avatars: Avatars,
    pub(in crate::view) backend: Rc<Backend>,
    /// 左侧对话记录、右侧设置两个抽屉的动画状态
    pub(in crate::view) drawers: Drawers,
    /// 抽屉打开期间持有焦点：让输入框失焦，键盘与输入法不再写进聊天输入框
    pub(in crate::view) drawer_focus: FocusKey,
    pub(crate) settings: SettingsPanel,
    /// 这一帧顺带把设置面板不可见地画一遍（见 ChatRoot::warm_settings）
    pub(in crate::view) warm_settings: bool,
    /// 同上，对话抽屉（见 ChatRoot::warm_history）
    pub(in crate::view) warm_history: bool,
    /// 顶栏的对话、设置按钮上一帧画在哪里：抽屉开着或正在收起时遮罩盖着它们，点在那里照样开合（见 ChatRoot::bar_button_at）
    pub(in crate::view) bar_buttons: Rc<[std::cell::Cell<Option<Rect<Px>>>; 2]>,
    /// 液态玻璃页面：从设置里点进去，盖在整个窗口上（见 glass_settings.rs）
    pub(crate) glass_page: glass_settings::GlassPage,
    /// AI 工作台：项目、角色、提示词等，同样盖在整个窗口上（见 studio.rs）
    pub(crate) studio: studio::Studio,
    /// 选取复制、文件预览：盖在窗口上的一张卡片
    pub(crate) picker: Picker,
    /// 本地 agent 改过的文件：右边逐行对照（见 diff_view.rs）
    pub(crate) diff: chat::diff_view::DiffPanel,
    /// 左侧抽屉的内容（见 history_panel.rs），与它的删除确认卡片
    pub(crate) history: HistoryPanel,
    /// 切换对话的整页滑动，持有正被顶出窗口的旧页
    pub(in crate::view) slide: PageSlide,
    /// 页面背景模糊的开关过渡
    pub(in crate::view) page_blur: blur::PageBlur,
    /// 页面缩放（见 zoom.rs）
    pub(in crate::view) zoom: super::zoom::PageZoom,
    /// 正在朗读的消息与接收朗读进展的任务
    pub(in crate::view) speaking: Option<(u64, Task<()>)>,
    /// 朗读停在半路：哪条消息、停在全文的几成（再点“朗读”从那里接着读，“结束阅读”丢掉）
    pub(in crate::view) read_resume: Option<(u64, f32)>,
    /// 视觉小说页面的开合（见 vn.rs）
    pub(in crate::view) vn: Vn,
    /// 视觉小说的背景图，与设置面板里的预览共用
    pub(crate) backdrop: Backdrop,
    /// 对话页、设置、对话管理的背景图，与设置面板里的预览共用
    pub(crate) backgrounds: Backgrounds,
    /// 视觉小说的人物形象，与设置面板里的缩略图共用（见 vn_cast.rs）
    pub(crate) cast: Cast,
    /// 天空背景（见 gpu/sky.rs）
    pub(in crate::view) sky: std::sync::Arc<crate::gpu::SkyHost>,
    /// 背景图的光影：估深度（与设置面板共用，见 bg_light.rs）、显卡上的受光图（gpu/relight.rs）
    pub(crate) bg_light: bg_light::BgLight,
    pub(in crate::view) relight: std::sync::Arc<crate::gpu::RelightHost>,
    /// 各页面背景图上的光影从什么时候开始淡入（图静止下来、深度也有了的那一刻）
    pub(in crate::view) light_from: std::cell::Cell<[Option<std::time::Instant>; BgPage::ALL.len()]>,
    /// 这一帧舞台上有动态角色在演：窗口已经逐帧重放，天空不用再要帧
    pub(in crate::view) cast_live: bool,
    /// 舞台上画着人物（页面收起后放掉一次舞台用的图）
    pub(in crate::view) cast_on_stage: bool,
    pub(in crate::view) cast_unload: Option<Task<()>>,
    /// 状态栏图标此刻是浅色（深色外观，或视觉小说的帘幕盖着状态栏）；还没交代过时为 None
    pub(in crate::view) status_light: Option<bool>,
    /// 把顶栏的设置按钮拖进输入框添加附件（见 bar_drag.rs）
    /// 窗口级的指针监听也要改它（见 ChatRoot::pointer_hook），所以是一格 RefCell
    pub(in crate::view) bar_drag: RefCell<bar_drag::BarDrag>,
    /// 设置按钮融进输入框后，等一会儿再弹出选文件的对话框
    pub(in crate::view) attach_wait: Option<Task<()>>,
    /// 整个窗口的表（见 shell.rs），顶栏、视觉小说页面的按钮各自一块（它们随主界面的平移逐帧走）
    pub(crate) flat: silky_flat::Flat<World>,
    pub(in crate::view) bar_flat: silky_flat::Flat<World>,
    pub(in crate::view) vn_flat: silky_flat::Flat<World>,
    /// 这一帧的样子
    pub(in crate::view) shell: Option<shell::Shell>,
    /// 根准备上一次交给别的表的（见 root::Fed）
    pub(in crate::view) fed: super::root::Fed,
}

/// 把默认的虚拟字体名 system-ui 解析成本机实际可用的字体族名（文字系统按平台的候选列表选定），启动时只做一次，
/// 之后各处的文字都直接写这个族名
pub(in crate::view) fn resolve_ui_family(ts: &Typesetter) -> Str {
    let id = ts.match_font(&Typeface::ui());
    ts.font_of(id)
        .map_or_else(|| UI_FAMILY.into(), |f| f.family)
}

/// 可以放心交给 font_id 探测的字体族：本机装了的，或已经解析成功的界面字体。
/// font_id 在字体缺失时悄悄回退到界面字体，单看解析结果分不出字体是否真的装了，所以先按已安装的族名筛一遍
/// （Android 的系统字体只有 Roboto 与按脚本拆开的 Noto，常见的编程字体一个都没有）
pub(in crate::view) struct Installed<'a> {
    pub(in crate::view) names: Vec<String>,
    pub(in crate::view) ui: &'a Str,
}

impl<'a> Installed<'a> {
    pub(in crate::view) fn new(ts: &Typesetter, ui: &'a Str) -> Self {
        Self { names: ts.families(), ui }
    }

    pub(in crate::view) fn has(&self, family: &str) -> bool {
        family == self.ui.as_ref() || self.names.iter().any(|n| n.eq_ignore_ascii_case(family))
    }
}

/// 粗体用的字体族。可变字体按 wght 轴取粗体；只装了 Regular 的静态字体请求粗体会落回常规体，加粗、标题就和正文一样细。
/// 界面字体没有真正的粗体时，换一个有粗体字形的族（同时覆盖中文与拉丁字母的 Noto Sans CJK 优先）
pub(in crate::view) fn resolve_bold_family(ts: &Typesetter, fonts: &Installed) -> Str {
    const CANDIDATES: [&str; 6] =
        ["Noto Sans CJK SC", "Noto Sans SC", "Source Han Sans SC", "Noto Sans", "Cantarell", "DejaVu Sans"];
    let has_bold = |family: &str| {
        if !fonts.has(family) {
            return false;
        }
        let regular = ts.match_font(&typeface(Str::from(family.to_owned())));
        let bold = ts.match_font(&Typeface { weight: Weight::BOLD, ..typeface(Str::from(family.to_owned())) });
        regular != bold && ts.font_of(bold).is_some_and(|f| f.family.eq_ignore_ascii_case(family))
    };
    let ui = fonts.ui;
    if has_bold(ui) {
        return ui.clone();
    }
    CANDIDATES.iter().find(|c| has_bold(c)).map_or_else(|| ui.clone(), |c| Str::from(*c))
}

/// 等宽字体：按常见的编程字体依次找，第一个真正装了的（解析结果就是它本身，而不是回退字体）。都没有时用界面字体。
/// 后面几个是各系统自带的：Windows 的 Consolas、Android 的 Droid Sans Mono、iOS 也有的 Courier New。
/// 原先手机上一个也找不到，代码块用界面字体排，缩进对不齐
pub(in crate::view) fn resolve_mono_family(ts: &Typesetter, fonts: &Installed) -> Str {
    const CANDIDATES: [&str; 12] = [
        "JetBrains Mono",
        "SF Mono",
        "Menlo",
        "Cascadia Code",
        "Fira Code",
        "Source Code Pro",
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Noto Sans Mono",
        "Consolas",
        "Droid Sans Mono",
        "Courier New",
    ];
    CANDIDATES
        .iter()
        .filter(|name| fonts.has(name))
        .find_map(|name| {
            let id = ts.match_font(&typeface(*name));
            ts.font_of(id).filter(|f| f.family.eq_ignore_ascii_case(name)).map(|f| f.family)
        })
        .unwrap_or_else(|| fonts.ui.clone())
}

impl ChatRoot {
    pub(crate) fn new(fx: &mut Fx<Self>) -> Self {
        let mut store = Store::load();
        let welcome = store.create_welcome();
        let mut root = Self::with_store(store, fx);
        if let Some(id) = welcome {
            root.chat.load_conversation(id, &mut root.store, &mut root.avatars, fx);
        }
        root
    }

    /// 记录与设置用 store 里的
    pub(in crate::view) fn with_store(store: Store, fx: &mut Fx<Self>) -> Self {
        let ts = fx.typesetter().clone();
        let ui_family = resolve_ui_family(&ts);
        let fonts = Installed::new(&ts, &ui_family);
        let mono_family = resolve_mono_family(&ts, &fonts);
        let bold_family = resolve_bold_family(&ts, &fonts);
        let backend = Rc::new(Backend::new());
        backend.prewarm(&store.settings);
        let profile = store.settings.profile.clone();
        let mut avatars = Avatars::new(&profile, fx);
        let heads = profile::Heads::new(&profile);
        let mut chat = ChatView::new(fresh_chat(), ui_family.clone(), mono_family.clone(), bold_family.clone(), backend.clone(), heads);
        chat.enter_fresh(&store, &mut avatars, fx);
        let input = InputView::new(ui_family.clone(), &store, fx);
        let backdrop = Backdrop::crossfading(&store.settings.vn.background, fx);
        let bg_paths = store.settings.backgrounds.clone();
        let backgrounds: Backgrounds = BgPage::ALL.map(|p| Backdrop::sliding(bg_paths.path(p), fx));
        let settings = SettingsPanel::new(ui_family.clone(), backend.clone(), &store, fx);
        let history = HistoryPanel::new(ui_family.clone(), fx);
        let picker = Picker::new(ui_family.clone(), fx);
        let diff = chat::diff_view::DiffPanel::new(chat.fonts(), &ts);
        let glass_page = glass_settings::GlassPage::new(ui_family.clone(), fx);
        let studio = studio::Studio::new(ui_family.clone(), backend.clone(), &store, fx);
        let focus = input.focus.clone();
        // 关闭窗口就退出（世界随运行时存活，没有窗口的话也就没有界面了）。
        // 不管怎么退出（关窗、macOS 的 ⌘Q），收尾都在 on_quit 里做一次
        fx.pane().on_close_request(move |_, rt| {
            rt.post::<Self>().send(|_, fx| fx.quit());
            true
        });
        fx.on_quit(|w: &mut Self, fx| w.save_before_exit(fx));
        // 本地 agent 放到后台的命令结束了：AI 闲着时把结果交给它（见 turn.rs 的 ring_timers，正在回复时等这一轮结束）
        let post = fx.post();
        fx.spawn(async move {
            loop {
                crate::ai::agent::job_ended().await;
                post.send(|w: &mut Self, fx| w.chat.ring_timers(&mut w.store, fx));
            }
        })
        .detach();
        // 移动端切到后台：几秒后进程被冻结（iOS 挂起），之后随时可能被杀掉、不再有任何回调。
        // 回复只在结束时落盘，正在流式输出的这一条先按已收到的存一份；不停下它，回到前台接着收，收完照常再存
        fx.on_background(|w: &mut Self, _| {
            w.chat.save_now(&mut w.store);
            w.store.write_now();
        });
        {
            // 两侧错开预热，手机上只在前台做，避免恢复时集中补画。
            let post = fx.post();
            fx.spawn(async move {
                silky_flat::Timer::after(WARM_SETTINGS_AFTER).await;
                post.send(|w: &mut Self, fx| {
                    w.warm_settings = !crate::MOBILE || fx.pane().is_active();
                });
                silky_flat::Timer::after(WARM_HISTORY_AFTER).await;
                post.send(|w: &mut Self, fx| {
                    w.warm_history = !crate::MOBILE || fx.pane().is_active();
                });
            })
            .detach();
        }
        let page_look = store.settings.page;
        let drawer_focus = FocusKey::new();
        let [flat, bar_flat, vn_flat] = [shell::view, shell::bar, shell::vn_buttons].map(|f: fn(&Self, &mut silky_flat::Ui<Self>)| super::widgets::page(ui_family.clone(), f, &ts));
        let keys = (!crate::MOBILE).then(|| focus.clone());
        flat.rule(keys, drawer_focus.clone(), Self::on_key);
        let mut root = Self {
            focus,
            chat,
            input,
            stats: RenderStats::from_env(),
            hud: hud::Hud::new(),
            store,
            avatars,
            backend: backend.clone(),
            drawers: Drawers::new(),
            drawer_focus,
            settings,
            warm_settings: false,
            warm_history: false,
            bar_buttons: Rc::default(),
            glass_page,
            studio,
            picker,
            diff,
            history,
            slide: PageSlide::new(),
            page_blur: blur::PageBlur::new(&page_look),
            zoom: super::zoom::PageZoom::new(page_look.zoom),
            speaking: None,
            read_resume: None,
            vn: Vn::new(),
            backdrop,
            backgrounds,
            cast: Cast::default(),
            cast_on_stage: false,
            sky: crate::gpu::SkyHost::new(),
            bg_light: bg_light::BgLight::new(),
            relight: crate::gpu::RelightHost::new(),
            light_from: std::cell::Cell::default(),
            cast_live: false,
            cast_unload: None,
            status_light: None,
            bar_drag: RefCell::new(bar_drag::BarDrag::new()),
            attach_wait: None,
            flat,
            bar_flat,
            vn_flat,
            shell: None,
            fed: Default::default(),
        };
        // 启动时连接设置里已添加的 MCP 服务器，会话随后常驻在网络线程里
        root.settings.connect_all_mcp(&root.store, fx);
        root
    }

    /// 按编号找聊天页：主页，或翻页时正滑出去的旧页（表与事件处理都带着自己那一页的编号）
    pub(crate) fn chat_by_id(&self, id: u64) -> Option<&ChatView> {
        if self.chat.id == id { Some(&self.chat) } else { self.slide.find(id) }
    }

    pub(crate) fn chat_by_id_mut(&mut self, id: u64) -> Option<&mut ChatView> {
        if self.chat.id == id { Some(&mut self.chat) } else { self.slide.find_mut(id) }
    }

    /// 聊天页连同记录一起借出：聊天页的操作大多要存记录
    pub(crate) fn chat_with_store(&mut self, id: u64) -> Option<(&mut ChatView, &mut Store)> {
        let Self { chat, slide, store, .. } = self;
        let chat = if chat.id == id { Some(chat) } else { slide.find_mut(id) };
        chat.map(|c| (c, store))
    }
}

impl ChatRoot {
    /// 滑块每次移动都预览，松手时保存。长拖动或手势中断时也会定期保存最近的值。
    pub(in crate::view) fn drag_appearance<T: Clone + PartialEq>(
        store: &mut Store,
        fx: &Fx<Self>,
        phase: DragPhase,
        section: impl FnOnce(&mut Settings) -> &mut T,
        edit: impl FnOnce(&mut T),
    ) {
        if phase == DragPhase::End {
            store.save_staged_settings();
        } else if store.stage_section(section, edit) {
            let post = fx.post();
            fx.spawn(async move {
                Timer::after(std::time::Duration::from_millis(500)).await;
                post.send(|w: &mut Self, _| w.store.save_staged_settings());
            }).detach();
        }
    }

    /// 退出前收尾：回复还在流式输出时，已收到的部分先定稿保存（回复只在结束时落盘，不先保存就只留下了提问）；
    /// 再等排队中的写盘完成。可重复调用
    pub(in crate::view) fn save_before_exit(&mut self, fx: &mut Fx<Self>) {
        self.chat.cancel_stream(&mut self.store, fx);
        // 本地 agent 放到后台的命令（开发服务器之类）不留在程序外面
        crate::ai::agent::stop_jobs();
        self.store.flush(std::time::Duration::from_secs(2));
    }
}
