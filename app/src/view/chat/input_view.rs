//! 聊天输入框：编辑提示条、附件条、外框（玻璃、描边、辉光）与里面几行可编辑的字；视觉小说页面里往上拉伸成对白框（见 vn_box.rs）。
//! 单独的一块，画在自己的一块平表里：光标闪烁、打字、辉光只重画这一块，消息列表（ChatView）的表照旧不往下走。
//! 按键挂在根视图上（桌面端焦点跟踪在整个窗口），由根视图转进来（见 key）；回车发送、Esc 取消流式、翻页经 chat 回到 ChatView

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use silky_flat::ease::secs;
use silky_flat::rise::easing::Bezier;
use silky_flat::rise::select::SelectTint;
use silky_flat::rise::CharRiseConfig;
use silky_flat::*;

use super::attach_card::{self, CARD_H};
use super::turn::{todo_done, AgentChip, Answer, Choice, Phase, QuestionCard};
use crate::ai::agent::{Ask, Mark, TodoItem, TodoStatus};
use crate::consts::*;
use crate::data::store::{Attachment, GlassSettings, Store, Surface};
use crate::gpu::{paint_glass_bar, paint_glass_fill, paint_glass_ring, GlassLook};
use crate::i18n::{tr, trf};
use crate::motion::spring::{Damping, Spring};
use crate::text::flash::CopyFlash;
use crate::theme::{caret_color, current_theme, glow_color, look, Theme};
use crate::util::{alpha_linear, mix, smootherstep};
use crate::view::debug::render_stats;
use crate::view::widgets::ink::{ACCENT, TEXT};
use crate::view::widgets::kit::{star, PLAIN};
use crate::view::vn::vn_box::{Room, Scene, VnBox, HIDDEN};
use crate::view::vn::VnLine;
use crate::view::widgets::blur::{glass_of, text_sigma};
use crate::view::widgets::caret::paint_bar;
use crate::view::widgets::depth::paint_blob;
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::widgets::thumbs::{self, Thumbs};
use crate::view::{ChatRoot, ChatView, World};
use crate::MOBILE;

/// 输入文字的入场：与流式输出同一套 RiseText，但只做水平滑入——不上升、不缩放（缩放会让字形绕行中心上下移动），
/// 自左侧 INPUT_RISE_SHIFT_EM 处淡入并轻度去模糊，ease-out-cubic 平滑落位。
/// 删除的字倒放同一段动画：原路滑回左侧、重新模糊、淡出，退到前一个字身后。
/// 退格删除时光标贴着退场的字的右缘往回走，最后约 1px 内减速、平稳贴靠到删除处，
/// 不先一步跳过去、把还没退回的字留在光标右边（见 RiseCache::exit_tip）
const INPUT_RISE_SHIFT_EM: f32 = -1.2;
/// 输入文字的模糊只顺着滑入方向拖开，竖直方向只留一点柔化（见 CharRiseConfig::blur_aspect）
const INPUT_BLUR_ASPECT: f32 = 0.2;

/// 打字快过错峰间隔时，新字最多比此刻晚这么久（秒）出发
const INPUT_BACKLOG: f32 = 0.12;
/// 一次插入一长串字时入场波浪最长多久（秒）
const INPUT_MAX_WAVE: f32 = 0.45;
/// 一次删掉一长串字时退场波浪最长多久（秒）：删除的节奏不跟着入场压缩
const INPUT_EXIT_WAVE: f32 = 1.4;

/// 编辑消息时输入框上方的提示条：高度（含与输入框的间距）与出现 / 收起的过渡
const EDIT_BAR_H: f32 = 34.0;
const EDIT_CHIP_H: f32 = 26.0;
/// 附件条一行的高度（卡片 + 下边距 8）
const ATTACH_BAR_H: f32 = CARD_H + 8.0;
/// 附件条像一层抽屉，从输入框的上缘拉出来、推回去：条的高度与卡片的滑动走同一条曲线（侧边抽屉的 --ease）
const ATTACH_DRAWER_SEC: f32 = 0.5;
/// 附件条已经拉开时新加的卡片自己从输入框里滑上来，一次加了几张时一张接一张
const CHIP_STAGGER: f32 = 0.05;
/// 附件条刚拉开时卡片跟着上缘出来，自己再从下面浮上来这么一点、由淡变实：上缘先到，卡片轻轻贴上去
const CHIP_FOLLOW_RISE: f32 = 10.0;
/// 拿掉的附件卡片推回输入框里的时长（滑到输入框上缘底下，被它裁掉）
const CHIP_LEAVE_SEC: f32 = 0.42;
const CHIP_TUCK: f32 = 8.0;
/// 发出去的附件卡片往上飘走、淡出，像是被送上去
const CHIP_SENT_SEC: f32 = 0.5;
const CHIP_SENT_RISE: f32 = 14.0;
/// 发出去以后附件条先留着这么久（占飘走时长的比例）再收起：输入面板外面裁着，附件条一收面板上缘就往下走，
/// 飘到一半的卡片会被拦腰切掉。到这时卡片已经淡得差不多了
const CHIP_SENT_HOLD: f32 = 0.45;
/// 输入框上方附件缩略图的长边（设备像素）与最多留几张
const THUMB_EDGE: u32 = 160;
const MAX_THUMBS: usize = 24;

pub(super) const EDIT_BAR_DUR: f32 = 0.32;
pub(super) const EDIT_BAR_EASE: Bezier = Bezier { x1: 0.22, y1: 1.0, x2: 0.36, y2: 1.0 };
/// 输入区最多显示的高度（8 行），再多就在框里滚动
const INPUT_MAX_H: f32 = INPUT_LINE_HEIGHT * 8.0 + 2.0 * INPUT_PAD_Y;
/// 输入框随文字变长、折行、被删短时拉伸 / 收缩的弹簧：临界阻尼，约 0.4s 到位，中途再变也接着当前的速度走
const INPUT_BOX_OMEGA: f32 = 14.0;
/// 外框的圆角
const RADIUS: f32 = 16.0;

/// 设置按钮悬在输入框上时辉光多亮的那一截（见 bar_drag.rs）
const DROP_GLOW: f32 = 0.6;

/// 辉光全亮时玻璃投影减弱的比例
const GLASS_SHADOW_YIELD: f32 = 0.85;
/// 玻璃输入框辉光的浓度倍数
const GLASS_GLOW_BOOST: f32 = 1.8;
/// 辉光从淡雾开始显现，贴边时也保留一部分模糊半径
const GLOW_BLUR_FLOOR: f32 = 0.3;

pub(in crate::view) fn input_rise_config() -> CharRiseConfig {
    crate::theme::typing_rise(CharRiseConfig {
        duration: 0.55,
        shift_em: INPUT_RISE_SHIFT_EM,
        rise_em: 0.0,
        scale_from: 1.0,
        blur_from: 4.0,
        blur_aspect: INPUT_BLUR_ASPECT,
        easing: Bezier { x1: 0.33, y1: 1.0, x2: 0.68, y2: 1.0 },
        clip_behind: true,
        min_travel_em: 0.0,
        exit_anim: true,
        // 打得快、输入法上屏一串字时一个接一个出发（间隔见 typing_rise），和常规速度的流式输出一样。
        // 再快也只排这么久：跟手；粘贴的长文压缩在 max_total_delay 内扫完，不让看得见的最后几行空等
        max_backlog: INPUT_BACKLOG,
        max_total_delay: INPUT_MAX_WAVE,
        exit_max_delay: Some(INPUT_EXIT_WAVE),
        min_stagger: 0.0,
        ..CharRiseConfig::default()
    })
}

/// 刚拿掉、刚发出去的附件卡片：拿掉的推回输入框里，发出去的在原处往上飘、淡出、化开，后面的卡片同时滑过来补上。
/// 画在附件条的裁切之外（附件条这时可能正收起）：拿掉的跟着输入框上缘，被它裁掉；发出去的按离输入面板下缘的距离定位，
/// 面板上缘随附件条收起往下走，卡片不跟着沉
struct LeavingChip {
    att: Attachment,
    thumb: Option<std::sync::Arc<Bitmap>>,
    /// 从输入面板的左下角（发出去的）、输入框的左上角（拿掉的）算起
    left: f32,
    bottom: f32,
    w: f32,
    at: f64,
    sent: bool,
}

impl LeavingChip {
    fn secs(&self) -> f32 {
        if self.sent { CHIP_SENT_SEC } else { CHIP_LEAVE_SEC }
    }
    fn key(&self) -> u64 {
        chip_key(&self.att) ^ self.at.to_bits()
    }
}

/// 附件标签的标识：按副本的路径（每个都不同），前面插进来、删掉一个时其余的标签认得出自己，滑到新位置
fn chip_key(a: &Attachment) -> u64 {
    hash(&a.path) | 1
}

/// 辉光：聚焦时亮起，打字、发送时闪一下；设置按钮悬在输入框上时再亮一截，表示松手就收下。画的时候才走到此刻
struct Lit {
    /// 按时间求值
    spring: Spring,
    drop: f32,
}

impl Lit {
    fn at(&mut self, pane: &mut Pane) -> f32 {
        let now = secs(silky_flat::now());
        if !self.spring.settled(now) {
            pane.request_frame();
        }
        (self.spring.value(now) + DROP_GLOW * self.drop).clamp(0.0, 1.6)
    }

    /// 闪一下：速度加 dv
    fn kick(&mut self, dv: f32) {
        self.spring.kick(dv, secs(silky_flat::now()));
    }
}

pub(crate) struct InputView {
    pub(in crate::view) flat: Flat<World>,
    pub(in crate::view) focus: FocusKey,
    ui_family: Str,
    input: Edit,
    /// 已经算进辉光的键入次数（见 Edit::typed）
    typed: u32,
    scroll: Rc<EditScroll>,
    lit: Rc<RefCell<Lit>>,
    /// 抽屉打开时的虚化程度（0..1），由根视图逐帧设置，见 depth.rs
    pub(super) blur: f32,
    /// 抽屉开着或正在开合、输入框整个随之淡出淡入（在根视图交给显卡的层里，见 depth::text_fade）时，输入框此刻淡掉了多少
    covered: Option<f32>,
    /// 正在编辑的消息与开始编辑前输入框里没发出去的内容（结束编辑时放回去）
    pub(super) editing: Option<(u64, String)>,
    /// 本地 agent 那一条最后显示的内容：没有了以后收起途中还显示它
    agent_last: RefCell<Option<AgentChip>>,
    /// 展开了详情的那一条（AgentChip::id）；0 为都收着
    agent_open: u64,
    /// 请对方选的表格最后显示的内容：选完了以后收起途中还显示它
    question_last: RefCell<Option<QuestionCard>>,
    /// 任务清单最后显示的内容，以及展开了没有
    todo_last: RefCell<Option<Rc<[TodoItem]>>>,
    todo_open: bool,
    /// 视觉小说页面：输入框换成深色半透明的样式，再往上拉伸成输入输出共用的对白框，见 vn_box.rs
    vn: RefCell<VnBox>,
    /// 窗口多高（视觉小说页面的对白框按它定高）
    window_h: f32,
    /// 页面缩放途中对白框里的字按几成宽分行（见 zoom.rs 的 ZoomFrame::wrap）：整个缩放按最窄时的宽度分一次行，不是每档都重新分
    zoom_wrap: f32,
    /// 液态玻璃的设置（根视图逐帧设置）：开着时外框画成液态玻璃，不铺底色
    glass: GlassSettings,
    /// 外框、整个输入面板此刻的窗口坐标，附件条拉开到多高、里面有多高（每次摆好后写入，见 Ui::spot）
    frame: Rc<Cell<Rect<Px>>>,
    panel: Rc<Cell<Rect<Px>>>,
    bar: Rc<Cell<[f32; 2]>>,
    /// 下一条消息带的附件（新加的排在前面）
    attachments: Vec<Attachment>,
    /// 附件标签此刻的位置（按 chip_key）：拿掉一个时它在原处淡出
    chip_at: Rc<RefCell<HashMap<u64, Rect<Px>>>>,
    leaving: Vec<LeavingChip>,
    /// 加进来的附件卡片：是那一批的第几张，附件条当时是否已经拉开
    chip_in: HashMap<u64, (usize, bool)>,
    /// 附件的缩略图（图片、视频的首帧，见 thumbs.rs）
    thumbs: Thumbs,
    /// 添加附件的失败原因
    attach_error: Option<Str>,
    /// 快捷回复那一排下面的一行字：斜杠命令的结果、出错的原因（见 quick_bar.rs）
    pub(super) quick_note: Option<Str>,
    /// 打出斜杠时上方的命令菜单（见 slash_menu.rs）
    pub(super) slash: super::slash_menu::SlashMenu,
    /// 正在选文件或复制进附件目录：这时不再弹第二个选择框
    attaching: bool,
    /// 等选择框的结果、在后台复制文件的任务
    _attach_pick: Option<Task<()>>,
    _attach_copy: Option<Task<()>>,
}

/// 缩略图在世界里的位置与此刻的时钟（见 thumbs::load）
fn thumbs_of(w: &mut World) -> Option<(&mut Thumbs, f64)> {
    Some((&mut w.input.thumbs, secs(silky_flat::now())))
}

impl InputView {
    /// 输入框与消息用同一套上限：从记录里的设置取
    pub(in crate::view) fn new(ui_family: Str, store: &Store, fx: &mut Fx<World>) -> Self {
        let mut input = Edit::lines();
        let input_bytes = store.settings.message_limit.input_bytes();
        input.set_limits(input_bytes, input_bytes);
        let ts = fx.typesetter().clone();
        let flat = crate::view::widgets::block(ui_family.clone(), {
            let ts = ts.clone();
            move |w: &World, ui: &mut Ui<World>| {
                let todo = w.chat.todo().filter(|t| !todo_done(t));
                view(&w.input, w.chat.agent_chip(), w.chat.question(), todo, &w.store.settings.quick, &ts, ui)
            }
        }, &ts);
        flat.reside(&input);
        let focus = flat.focus_key();
        Self {
            flat,
            focus,
            ui_family,
            input,
            typed: 0,
            scroll: Rc::default(),
            lit: Rc::new(RefCell::new(Lit { spring: Spring::rest(0.0, GLOW_OMEGA, Damping::Fixed(GLOW_ZETA), 0.02), drop: 0.0 })),
            blur: 0.0,
            covered: None,
            editing: None,
            agent_last: RefCell::new(None),
            agent_open: 0,
            question_last: RefCell::new(None),
            todo_last: RefCell::new(None),
            todo_open: false,
            vn: RefCell::new(VnBox::new()),
            window_h: 0.0,
            zoom_wrap: 1.0,
            glass: GlassSettings::default(),
            frame: Rc::default(),
            panel: Rc::default(),
            bar: Rc::default(),
            attachments: Vec::new(),
            chip_at: Rc::default(),
            leaving: Vec::new(),
            chip_in: HashMap::new(),
            thumbs: Thumbs::new(THUMB_EDGE, MAX_THUMBS),
            attach_error: None,
            quick_note: None,
            slash: Default::default(),
            attaching: false,
            _attach_pick: None,
            _attach_copy: None,
        }
    }

    /// 输入框外框此刻的窗口坐标（上一次摆好的位置）；还没摆过时为 None
    pub(in crate::view) fn frame(&self) -> Option<Rect<Px>> {
        let b = self.frame.get();
        (b.width > Px(0.0) && b.height > Px(0.0)).then_some(b)
    }

    #[cfg(test)]
    pub(in crate::view) fn scroll_front(&self) -> Option<Point<Px>> {
        self.scroll.front()
    }

    /// 视觉小说页面里输入的字露出来了没有、重放过几回
    #[cfg(test)]
    pub(in crate::view) fn vn_input(&self) -> (bool, u32) {
        let vn = self.vn.borrow();
        (vn.input_shown(), vn.reveals())
    }

    /// 输入框里有字，或正在组字
    pub(in crate::view) fn typing(&self) -> bool {
        !self.input.text.is_empty() || self.input.preedit.is_some()
    }

    /// 设置按钮悬在输入框上的程度：辉光随之亮起
    pub(in crate::view) fn set_drop(&mut self, k: f32) {
        let k = if k < 1e-3 { 0.0 } else { k.min(1.0) };
        self.lit.borrow_mut().drop = k;
    }

    /// 设置按钮融进输入框之后：弹出选文件的对话框，选中的文件成为下一条消息的附件
    pub(in crate::view) fn pick_attachments(&mut self, fx: &mut Fx<World>) {
        if std::mem::replace(&mut self.attaching, true) {
            return;
        }
        let picked = fx.pick(Pick::Files, tr("添加附件"));
        let post = fx.post();
        self._attach_pick = Some(fx.spawn(async move {
            let r = picked.await;
            post.send(move |w: &mut World, fx| match r {
                Ok(Some(paths)) if !paths.is_empty() => w.input.import_attachments(paths, fx),
                Err(e) => {
                    w.input.attaching = false;
                    w.input.attach_error = Some(trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]).into());
                }
                _ => w.input.attaching = false,
            });
        }));
    }

    /// 在后台把选中的文件复制进附件目录，成功的排进附件条，失败的原因写在附件条上
    fn import_attachments(&mut self, paths: Vec<std::path::PathBuf>, fx: &mut Fx<World>) {
        let job = fx.bg(async move { paths.iter().map(|p| crate::data::attach::import(p)).collect::<Vec<_>>() });
        let post = fx.post();
        self._attach_copy = Some(fx.spawn(async move {
            let results = job.await;
            post.send(move |w: &mut World, fx| {
                w.input.attaching = false;
                let mut errors = Vec::new();
                let mut fresh = Vec::new();
                for r in results {
                    match r {
                        Ok(a) => fresh.push(a),
                        Err(e) => errors.push(e),
                    }
                }
                w.chat.prefetch_thumbs(&fresh, fx);
                w.input.add_attachments(fresh, fx);
                w.input.attach_error = (!errors.is_empty()).then(|| errors.join(tr("；")).into());
            });
        }));
    }

    /// 新加的排在最前面：原来的标签往后滑，给它们让出位置；新的从输入框里滑出来
    pub(super) fn add_attachments(&mut self, fresh: Vec<Attachment>, fx: &mut Fx<World>) {
        let open = !self.attachments.is_empty() && self.bar.get()[0] > ATTACH_BAR_H * 0.5;
        for (k, a) in fresh.iter().enumerate() {
            self.chip_in.insert(chip_key(a), (k, open));
            self.thumbs.get(&a.path, a.kind);
        }
        self.attachments.splice(0..0, fresh);
        // 要、还没有的缩略图交给后台
        let wants = self.thumbs.take_wants();
        thumbs::load(fx, wants, THUMB_EDGE, thumbs_of);
    }

    /// 附件卡片在原处留一个影子，位置按上一次摆好的。走完了放掉
    fn leave_ghost(&mut self, a: &Attachment, sent: bool, fx: &mut Fx<World>) {
        let key = chip_key(a);
        self.chip_in.remove(&key);
        let (Some(b), Some(frame)) = (self.chip_at.borrow_mut().remove(&key), self.frame()) else { return;
        };
        let panel = self.panel.get();
        let from = if sent { Point::new(panel.left(), panel.bottom()) } else { frame.at() };
        let g = LeavingChip {
            att: a.clone(),
            thumb: self.thumbs.ready(&a.path).cloned(),
            left: f32::from(b.left() - from.x),
            bottom: f32::from(from.y - b.bottom()),
            w: f32::from(b.width),
            at: secs(silky_flat::now()),
            sent,
        };
        let (path, wait) = (a.path.clone(), Duration::from_secs_f32(g.secs() + 0.05));
        self.leaving.push(g);
        let post = fx.post();
        fx.spawn(async move {
            silky_flat::Timer::after(wait).await;
            post.send(move |w: &mut World, fx| {
                let i = &mut w.input;
                let now = secs(silky_flat::now());
                i.leaving.retain(|g| now - g.at < f64::from(g.secs()));
                if !i.attachments.iter().any(|a| a.path == path) && !i.leaving.iter().any(|g| g.att.path == path) {
                    i.thumbs.forget(&path, fx);
                }
            });
        })
        .detach();
    }

    /// 还没发出去的附件拿掉：副本也删掉（在后台），没有别的地方用它
    fn remove_attachment(&mut self, key: u64, chat: &mut ChatView, fx: &mut Fx<World>) {
        let Some(i) = self.attachments.iter().position(|a| chip_key(a) == key) else { return;
        };
        let a = self.attachments.remove(i);
        // 在原处留一个影子，后面的卡片滑过来补上
        self.leave_ghost(&a, false, fx);
        let path = a.path.clone();
        chat.forget_thumb(&path, fx);
        fx.bg(async move {
            let _ = std::fs::remove_file(&path);
        })
        .detach();
    }

    /// 编辑一条消息：输入框换成它的内容（与打字同一套逐字入场），上方出现提示条。回车改写那条消息，Esc 取消。
    /// 回复可以比输入框的上限长：编辑期间上限放宽到消息上限，否则长回复载入后一个字也打不进去
    pub(in crate::view) fn begin_edit(&mut self, id: u64, text: &str, reply: bool, store: &Store) {
        let draft = match self.editing.take() {
            Some((_, draft)) => draft,
            None => self.input.text.clone(),
        };
        self.editing = Some((id, draft));
        self.apply_input_limit(reply, store);
        self.input.stream(text);
    }

    /// 快捷回复下面那一行字；None 收起
    pub(in crate::view) fn set_note(&mut self, note: Option<Str>) {
        self.quick_note = note;
    }

    /// 程序写好的一句（代写、快捷回复）放进输入框，用打字特效写出
    pub(in crate::view) fn put_draft(&mut self, text: &str) {
        self.input.stream(text);
    }

    /// 输入框里此刻的字
    pub(super) fn draft(&self) -> &str {
        &self.input.text
    }

    /// 补全成这一句（命令菜单），光标在末尾
    pub(super) fn fill_draft(&mut self, text: &str) {
        self.input.put(text);
    }

    /// 清空（命令菜单里直接执行的命令）
    pub(super) fn clear_draft(&mut self) {
        self.input.send();
    }

    /// 输入框的大小上限按当前设置：普通输入时默认与当前上限相同，编辑回复时当前上限放宽到消息上限
    fn apply_input_limit(&mut self, reply: bool, store: &Store) {
        let limit = &store.settings.message_limit;
        let (input, message) = (limit.input_bytes(), limit.message_bytes());
        if reply {
            self.input.set_limits(input.min(message), message);
        } else {
            self.input.set_limits(input, input);
        }
    }

    /// 退出编辑：放回开始编辑前没发出去的内容（被换下的文字倒放打字动画退场）
    pub(in crate::view) fn cancel_edit(&mut self, chat: &mut ChatView, store: &Store) {
        let Some((_, draft)) = self.editing.take() else { return;
        };
        self.apply_input_limit(false, store);
        self.input.reset_to(&draft);
        chat.end_edit();
    }

    /// 抽屉打开时输入框自己画的虚化程度（有背景虚化时为 0，见 depth.rs）。
    /// 对话页上模糊开着时，输入框与消息一起整个淡出（见 depth::text_fade），不再画虚化的色块：
    /// 淡出由根视图包在按抽屉进度求值的层里（见 depth::DrawerCurve），这里不用逐帧重画
    pub(in crate::view) fn set_blur(&mut self, b: f32) {
        let clean = |v: f32| if v < 1e-3 { 0.0 } else { v.min(1.0) };
        self.blur = if crate::view::widgets::depth::text_fade(1.0) > 0.0 { 0.0 } else { clean(crate::view::widgets::depth::veil(b)) };
    }

    /// 抽屉盖住对话页的情形（见 covered），由根视图逐帧设置
    pub(in crate::view) fn set_covered(&mut self, covered: Option<f32>) {
        self.covered = covered;
    }

    pub(in crate::view) fn set_glass(&mut self, g: GlassSettings) {
        self.glass = g;
    }

    /// 视觉小说页面的进度，由根视图逐帧设置：cover 为帘幕盖住输入框的程度（换深色样式），
    /// open 为往上拉伸成对白框的程度，line 为对白框里此刻的那一句，h 为窗口多高
    pub(in crate::view) fn set_vn(&mut self, cover: f32, open: f32, line: Option<VnLine>, h: f32) {
        let vn = self.vn.get_mut();
        // 平时输入区有多高：对白框从这里拉伸出来
        let rest = self.scroll.view().height.0;
        if vn.open == 0.0 && rest > 1.0 {
            vn.rest_h = rest;
        }
        self.window_h = h;
        vn.set(cover, open, line);
    }

    /// 页面缩放这一帧按几成宽分行（None 为照常），由根视图逐帧设置
    pub(in crate::view) fn set_zoom_wrap(&mut self, wrap: Option<f32>) {
        self.zoom_wrap = wrap.unwrap_or(1.0).clamp(0.05, 1.0);
    }

    /// 滚动对白（指针在舞台上也算）
    pub(in crate::view) fn wheel_vn(&mut self, e: &WheelInput) {
        if !self.typing() {
            self.vn.get_mut().wheel(e);
        }
    }

    /// 回车发送：先清理输入框自己的状态，再把文本交给 ChatView::send 追加消息、发起回复。place 为输入的字此刻在窗口里的哪
    fn submit(&mut self, place: Option<Rect<Px>>, chat: &mut ChatView, store: &mut Store, fx: &mut Fx<World>) {
        if self.input.text.trim().is_empty() && (self.attachments.is_empty() || self.editing.is_some()) {
            return;
        }
        // 只带附件、没写字：消息总要有文字才算内容
        if self.input.text.trim().is_empty() {
            self.input.reset_to(crate::text::message::ONLY_ATTACHMENTS);
        }
        // 视觉小说页面里，发出去的文字从输入框里整段向上飘走：按上一帧的排版记下位置，留一份副本
        let (frame, view) = (self.frame.get(), self.scroll.view());
        if let Some(b) = place.filter(|_| self.vn.get_mut().active()) {
            self.vn.get_mut().send_off(&self.input.text, b, view, frame, secs(silky_flat::now()));
        }
        // 发送时清空不是删除：不给整段文字留退场副本
        let owned = self.input.send();
        if owned.is_empty() {
            return;
        }
        self.lit.borrow_mut().kick(GLOW_KICK_SEND);
        match self.editing.take() {
            // 编辑：改写那条消息，输入框放回开始编辑前没发出去的内容
            Some((id, draft)) => {
                self.apply_input_limit(false, store);
                if !draft.is_empty() {
                    self.input.stream(&draft);
                }
                chat.submit_edit(id, owned, store, fx);
            }
            // AI 在等对方选方案：输入框就是表格的最后一行“其他方案”，写的话作为回答交回去，附件留着
            None if chat.question().is_some() && owned != crate::text::message::ONLY_ATTACHMENTS => {
                chat.answer_question(Choice::Other(owned), store, fx)
            }
            // 斜杠命令：不发出去，交给根视图执行（附件留着）
            None if self.attachments.is_empty() && crate::ai::slash::is_script(&owned) => {
                self.quick_note = None;
                fx.later(move |w, fx| w.run_script(&owned, fx));
            }
            None => {
                self.quick_note = None;
                let attachments = std::mem::take(&mut self.attachments);
                // 附件跟着消息发出去：卡片在原处往上飘走，附件条随之收起
                for a in &attachments {
                    self.leave_ghost(a, true, fx);
                }
                self.attach_error = None;
                chat.send(owned, attachments, store, fx);
            }
        }
    }

    /// 一个按键（根视图转进来）。返回是否被输入框用掉了（组字中的按键都算）
    pub(in crate::view) fn key(w: &mut World, e: &KeyDown, fx: &mut Fx<World>) -> bool {
        if w.input.input.preedit.is_some() {
            return true;
        }
        let flat = w.input.flat.clone();
        let cmd = if cfg!(target_os = "macos") { e.chord.mods.meta } else { e.chord.mods.ctrl };
        if let Some(used) = super::slash_menu::key(w, e.chord.key.as_str(), e.chord.mods.shift, fx) {
            return used;
        }
        let ChatRoot { input: i, chat, store, .. } = w;
        let handled = match e.chord.key.as_str() {
            "escape" => {
                let editing = i.editing.is_some();
                i.cancel_edit(chat, store);
                editing || chat.cancel_stream(store, fx)
            }
            "enter" if !e.chord.mods.shift => {
                let place = flat.edit_place(&i.input);
                // 编辑时回车优先改写（submit_edit 内部会取消流）；否则回复期间按回车直接停止（默认关）
                let stops = i.editing.is_none() && store.settings.page.enter_stop;
                if !(stops && chat.cancel_stream(store, fx)) {
                    i.submit(place, chat, store, fx);
                }
                true
            }
            // Ctrl+U 添加附件，Ctrl+T 停止回复
            "u" if cmd => {
                i.pick_attachments(fx);
                true
            }
            "t" if cmd => chat.cancel_stream(store, fx),
            "pageup" | "pagedown" => {
                chat.scroll_page(if e.chord.key == "pageup" { 1.0 } else { -1.0 });
                true
            }
            _ => return flat.key(e, w, fx),
        };
        handled
    }
}

impl Flash for CopyFlash {
    fn running(&self, now: f64) -> bool {
        CopyFlash::running(self, now)
    }
    fn tint(&self, now: f64, text: &str, under: Option<SelectTint>) -> Option<SelectTint> {
        self.tint_text(now, text, current_theme().copied, under)
    }
}

/// 复制的字逐字变色
pub(in crate::view) fn flash(text: &str, r: Range<usize>, now: f64) -> Rc<dyn Flash> {
    Rc::new(CopyFlash::for_text(text, r, now))
}

#[cfg(test)]
impl InputView {
    pub(super) fn text(&self) -> &str {
        &self.input.text
    }
    pub(super) fn put(&mut self, s: &str) {
        self.input.put(s);
    }
    pub(super) fn bar_at(&self) -> [f32; 2] {
        self.bar.get()
    }
    /// 附件条此刻拉开多高
    pub(super) fn bar_height(&self) -> f32 {
        self.frame.get().top().0 - self.panel.get().top().0 - CHAT_BLEED
    }
    pub(super) fn chips_at(&self) -> Vec<Rect<Px>> {
        self.chip_at.borrow().values().copied().collect()
    }
    pub(super) fn ghosts(&self) -> usize {
        self.leaving.len()
    }
}

// —— 写 ——

#[allow(clippy::too_many_arguments)]
fn view(
    v: &InputView,
    agent: Option<AgentChip>,
    question: Option<QuestionCard>,
    todo: Option<Rc<[TodoItem]>>,
    quick: &crate::data::store::QuickSettings,
    ts: &Typesetter,
    ui: &mut Ui<World>,
) {
    let asking = question.is_some();
    render_stats::count_input();
    let now = secs(silky_flat::now());
    let mut vn = v.vn.borrow_mut();
    // 对话页铺着天空时已经是深色底的样式，视觉小说页面直接沿用，开关页面时框和字都不换样子
    let on_sky = crate::theme::chat_on_sky();
    let theme = current_theme().on_backdrop(if on_sky { 1.0 } else { vn.cover });
    {
        let mut lit = v.lit.borrow_mut();
        let page = look();
        let always = page.input_glow && page.input_glow_always;
        let goal = f32::from(u8::from(ui.editing(&v.input) || always));
        match v.covered {
            // 抽屉开合时焦点跟着换手，输入框整个随抽屉淡出、淡入（显卡上的层按时间求值）：辉光不再自己淡，停在原处跟着一起淡，
            // 不然它为了这一下逐帧重画这一块。完全看不见了才落到目标上
            Some(f) if f >= 0.999 => lit.spring.snap(goal),
            Some(_) => {
                let here = lit.spring.value(now);
                lit.spring.snap(here);
            }
            None => lit.spring.aim(goal, now),
        }
    }
    ui.node(&PANEL, 0, |ui| {
        let out = v.panel.clone();
        ui.spot(move |s| {
            out.set(s.at);
            false
        });
        todo_card(v, todo, &theme, ui);
        question_card(v, question, &theme, ui);
        agent_chip(v, agent, &theme, ui);
        edit_chip(v, &theme, ui);
        super::slash_menu::write(v, &v.input.text, ui);
        super::quick_bar::write(v.blur, v.editing.is_some(), quick, v.quick_note.as_ref(), &theme, ui);
        attach_bar(v, &theme, now, ui);
        // 拿掉的附件卡片滑到输入框上缘底下：由一层下缘贴着它的裁切接住
        ui.node(&EDGE, 1, |ui| {
            if v.leaving.iter().any(|g| !g.sent) {
                ui.node(&TUCK, 0, |ui| {
                    for g in v.leaving.iter().filter(|g| !g.sent) {
                        let card = ui.styled(TUCKED.abs_low(g.left, g.bottom).w(g.w));
                        ui.node(card, g.key(), |ui| {
                            // 多走一小段：曲线的尾巴很长，刚好走到线上的话卡片上缘会贴着输入框留一道细边好一会儿
                            ui.come(0.0, 0.0, 1.0, 0.0);
                            ui.shift(0.0, (g.bottom + CARD_H).max(0.0) + CHIP_TUCK);
                            ui.opacity(0.5);
                            ghost(g, &theme, ui);
                        });
                    }
                });
            }
        });
        frame(v, &mut vn, &theme, on_sky, now, asking, ts, ui);
        for g in v.leaving.iter().filter(|g| g.sent) {
            let card = ui.styled(SENT.abs_low(g.left, g.bottom).w(g.w));
            ui.node(card, g.key(), |ui| {
                ui.come(0.0, 0.0, 1.0, 0.0);
                ui.shift(0.0, -CHIP_SENT_RISE);
                ui.opacity(0.0);
                ghost(g, &theme, ui);
            });
        }
    });
}

/// 编辑提示条：自下方滑出、淡入，高度随之展开（输入框整体随之上移）
fn edit_chip(v: &InputView, theme: &Theme, ui: &mut Ui<World>) {
    let (on, page) = (v.editing.is_some(), look());
    let (bg, accent, muted) = (ui.ink(mix(theme.panel, theme.accent, 0.08)), ui.ink(theme.accent), ui.ink(theme.muted));
    ui.fold(&EDIT_FOLD, 1, on, |ui| {
        ui.node(&EDIT_SLOT, 0, |ui| {
            ui.opacity(1.0 - v.blur);
            ui.node(&EDIT_ROW, 0, |ui| {
                ui.come(0.0, 8.0, 0.0, 0.0);
                ui.shift(0.0, if on { 0.0 } else { 8.0 });
                ui.opacity(f32::from(u8::from(on)));
                let pill = if page.hollow { &PILL } else { ui.styled(PILL.fill(bg)) };
                ui.node(pill, 0, |ui| {
                    ui.text_ink(&PLAIN, &CHIP_TITLE, tr("编辑消息"), accent);
                    ui.text_ink(&PLAIN, &CHIP_HINT, if MOBILE { tr("回车改写") } else { tr("回车改写 · Esc 取消") }, muted);
                    let shown = icon_shown(Icon::Close);
                    ui.node(&CHIP_CLOSE[usize::from(shown)], 1, |ui| {
                        ui.keeps_focus();
                        ui.on_press(|w, _| w.input.cancel_edit(&mut w.chat, &w.store));
                        let ink = if page.bright_bar && page.blue_ink { accent } else { muted };
                        if shown {
                            ui.node(&STAR_BOX, 0, |ui| star(ui, &STAR_PART, ink));
                        } else {
                            ui.text_ink(&PLAIN, &LABEL, tr("取消"), ink);
                        }
                    });
                });
            });
        });
    });
}

/// 本地 agent 的一条（见 turn.rs 的 agent_chip）：等对方确认的调用带着允许、总是允许、拒绝几个按钮，
/// 审核 AI 在看的、正在执行的、子代理只说在做什么。与编辑提示条同一种样子，铺满一行（命令可能很长，放不下的用省略号）；
/// 点“详情”在上面展开完整的命令、要写的内容、修改的前后对照。收起途中还显示最后的内容
fn agent_chip(v: &InputView, chip: Option<AgentChip>, theme: &Theme, ui: &mut Ui<World>) {
    let (on, page) = (chip.is_some(), look());
    let mut last = v.agent_last.borrow_mut();
    if chip.is_some() {
        *last = chip;
    }
    let (bg, accent, muted, text, danger) = (ui.ink(mix(theme.panel, theme.accent, 0.08)), ui.ink(theme.accent), ui.ink(theme.muted), ui.ink(theme.text), ui.ink(theme.danger));
    let has_detail = |c: &AgentChip| !c.detail.is_empty() || c.unsure.is_some();
    let open = on && last.as_ref().is_some_and(|c| c.id == v.agent_open && has_detail(c));
    ui.fold(&DETAIL_FOLD, 4, open, |ui| {
        let Some(c) = last.as_ref() else { return };
        let card = if page.hollow { &DETAIL_CARD } else { ui.styled(DETAIL_CARD.fill(bg)) };
        ui.node(&DETAIL_SLOT, 0, |ui| {
            ui.opacity(1.0 - v.blur);
            ui.node(card, 0, |ui| {
                if let Some(r) = &c.unsure {
                    ui.text_ink(&PLAIN, &DETAIL_NOTE, &trf("审核 AI 拿不准：{}", &[r]), muted);
                }
                if !c.by.is_empty() {
                    ui.text_ink(&PLAIN, &DETAIL_NOTE, &trf("来自子代理「{}」", &[&c.by]), muted);
                }
                for (i, (mark, line)) in c.detail.iter().enumerate() {
                    let (prefix, ink) = match mark {
                        Mark::Del => ("- ", danger),
                        Mark::Add => ("+ ", accent),
                        Mark::Note => ("", muted),
                        Mark::Plain => ("", text),
                    };
                    ui.node(&PLAIN, i as u64, |ui| ui.text_ink(&PLAIN, &DETAIL_LINE, &format!("{prefix}{line}"), ink));
                }
                match c.rule.as_deref() {
                    Some(h) if c.phase == Phase::Ask(Ask::Fetch) => {
                        ui.text_ink(&PLAIN, &DETAIL_NOTE, &trf("“总是允许”：这个对话里访问 {} 上的网页都不再问", &[&h]), muted)
                    }
                    Some("") => ui.text_ink(&PLAIN, &DETAIL_NOTE, tr("“总是允许”：这个对话里在工作目录内写入、修改文件都不再问"), muted),
                    Some(p) => ui.text_ink(&PLAIN, &DETAIL_NOTE, &trf("“总是允许”：这个对话里以 {} 开头的简单命令都不再问", &[&p]), muted),
                    None => {}
                }
            });
        });
    });
    ui.fold(&EDIT_FOLD, 3, on, |ui| {
        let Some(c) = last.as_ref() else { return };
        ui.node(&EDIT_SLOT, 0, |ui| {
            ui.opacity(1.0 - v.blur);
            ui.node(&AGENT_ROW, 0, |ui| {
                ui.come(0.0, 8.0, 0.0, 0.0);
                ui.shift(0.0, if on { 0.0 } else { 8.0 });
                ui.opacity(f32::from(u8::from(on)));
                let pill = if page.hollow { &AGENT_PILL } else { ui.styled(AGENT_PILL.fill(bg)) };
                ui.node(pill, 0, |ui| {
                    let title = match c.phase {
                        Phase::Ask(Ask::Run) => tr("AI 想运行命令"),
                        Phase::Ask(Ask::Write) => tr("AI 想写入文件"),
                        Phase::Ask(Ask::Edit) => tr("AI 想修改文件"),
                        Phase::Ask(Ask::Fetch) => tr("AI 想访问网页"),
                        Phase::Review => tr("AI 审核中"),
                        Phase::Run => tr("Agent 执行中"),
                        Phase::Sub => tr("子代理"),
                    };
                    ui.text_ink(&PLAIN, &CHIP_TITLE, title, accent);
                    let shown = if c.phase == Phase::Sub { format!("{} · {}", c.by, c.text) } else { c.text.to_string() };
                    ui.node(&AGENT_DETAIL, 1, |ui| ui.text_ink(&PLAIN, &AGENT_TEXT, &shown, text));
                    if c.more > 0 {
                        ui.text_ink(&PLAIN, &LABEL, &format!("+{}", c.more), muted);
                    }
                    if has_detail(c) {
                        let id = c.id;
                        ui.node(&CHIP_CLOSE[0], 2, |ui| {
                            ui.keeps_focus();
                            ui.on_press(move |w, _| {
                                let v = &mut w.input;
                                v.agent_open = if v.agent_open == id { 0 } else { id };
                            });
                            ui.text_ink(&PLAIN, &LABEL, if open { tr("收起") } else { tr("详情") }, muted);
                        });
                    }
                    if !matches!(c.phase, Phase::Ask(_)) {
                        return;
                    }
                    let always = c.rule.is_some().then_some((tr("总是允许"), Answer::Always));
                    let answers = [Some((tr("允许"), Answer::Allow)), always, Some((tr("拒绝"), Answer::Deny))];
                    for (k, (label, answer)) in answers.into_iter().enumerate().filter_map(|(k, a)| Some((k, a?))) {
                        ui.node(&CHIP_CLOSE[0], 3 + k as u64, |ui| {
                            ui.keeps_focus();
                            ui.on_press(move |w, fx| {
                                let ChatRoot { chat, store, .. } = w;
                                chat.answer_agent(answer, store, fx);
                            });
                            ui.text_ink(&PLAIN, &LABEL, label, if answer == Answer::Deny { muted } else { accent });
                        });
                    }
                });
            });
        });
    });
}

/// 任务清单（AI 用 todo 写的，还没做完时显示）：收着时一行，进度和正在做的那项；点开列出每一项，点“清除”不再显示
fn todo_card(v: &InputView, todo: Option<Rc<[TodoItem]>>, theme: &Theme, ui: &mut Ui<World>) {
    let (on, page) = (todo.is_some(), look());
    let mut last = v.todo_last.borrow_mut();
    if todo.is_some() {
        *last = todo;
    }
    let (bg, accent, muted, text) = (ui.ink(mix(theme.panel, theme.accent, 0.08)), ui.ink(theme.accent), ui.ink(theme.muted), ui.ink(theme.text));
    let open = on && v.todo_open;
    ui.fold(&DETAIL_FOLD, 6, open, |ui| {
        let Some(items) = last.as_ref() else { return };
        let card = if page.hollow { &DETAIL_CARD } else { ui.styled(DETAIL_CARD.fill(bg)) };
        ui.node(&DETAIL_SLOT, 0, |ui| {
            ui.opacity(1.0 - v.blur);
            ui.node(card, 0, |ui| {
                for (i, t) in items.iter().enumerate() {
                    let (mark, ink) = match t.status {
                        TodoStatus::Completed => ("✓", muted),
                        TodoStatus::InProgress => ("›", accent),
                        TodoStatus::Pending => ("·", text),
                    };
                    ui.node(&TODO_ROW, i as u64, |ui| {
                        ui.node(&TODO_MARK, 0, |ui| ui.text_ink(&PLAIN, &TODO_TEXT, mark, ink));
                        ui.node(&Q_CELL, 1, |ui| ui.text_ink(&PLAIN, &TODO_TEXT, &t.content, ink));
                    });
                }
            });
        });
    });
    ui.fold(&EDIT_FOLD, 7, on, |ui| {
        let Some(items) = last.as_ref() else { return };
        let done = items.iter().filter(|t| t.status == TodoStatus::Completed).count();
        let doing = items.iter().find(|t| t.status == TodoStatus::InProgress).or_else(|| items.iter().find(|t| t.status == TodoStatus::Pending));
        ui.node(&EDIT_SLOT, 0, |ui| {
            ui.opacity(1.0 - v.blur);
            ui.node(&AGENT_ROW, 0, |ui| {
                ui.come(0.0, 8.0, 0.0, 0.0);
                ui.shift(0.0, if on { 0.0 } else { 8.0 });
                ui.opacity(f32::from(u8::from(on)));
                let pill = if page.hollow { &AGENT_PILL } else { ui.styled(AGENT_PILL.fill(bg)) };
                ui.node(pill, 0, |ui| {
                    ui.text_ink(&PLAIN, &CHIP_TITLE, &trf("任务清单 {}/{}", &[&done, &items.len()]), accent);
                    let now = doing.map_or("", |t| t.content.as_str());
                    ui.node(&AGENT_DETAIL, 1, |ui| ui.text_ink(&PLAIN, &AGENT_TEXT, now, text));
                    ui.node(&CHIP_CLOSE[0], 2, |ui| {
                        ui.keeps_focus();
                        ui.on_press(|w, _| w.input.todo_open = !w.input.todo_open);
                        ui.text_ink(&PLAIN, &LABEL, if open { tr("收起") } else { tr("展开") }, muted);
                    });
                    // 不想再看到这份清单（AI 半路改了主意、事情不做了）：清掉，AI 也会知道
                    ui.node(&CHIP_CLOSE[0], 3, |ui| {
                        ui.keeps_focus();
                        ui.on_press(|w, _| {
                            w.input.todo_open = false;
                            w.chat.clear_todo(&mut w.store);
                        });
                        ui.text_ink(&PLAIN, &LABEL, tr("清除"), muted);
                    });
                });
            });
        });
    });
}

/// AI 请对方选方案（ask）：一张表格，点一行就是选了它；最后一行“其他方案”就是下面的输入框，写了回车提交。
/// 选完了收起，收起途中还显示最后的内容
fn question_card(v: &InputView, question: Option<QuestionCard>, theme: &Theme, ui: &mut Ui<World>) {
    let (on, page) = (question.is_some(), look());
    let mut last = v.question_last.borrow_mut();
    if question.is_some() {
        *last = question;
    }
    let (bg, row_bg, accent, muted, text) =
        (ui.ink(mix(theme.panel, theme.accent, 0.08)), ui.ink(mix(theme.panel, theme.accent, 0.16)), ui.ink(theme.accent), ui.ink(theme.muted), ui.ink(theme.text));
    ui.fold(&DETAIL_FOLD, 5, on, |ui| {
        let Some(q) = last.as_ref() else { return };
        let card = if page.hollow { &Q_CARD } else { ui.styled(Q_CARD.fill(bg)) };
        let cols = q.rows.iter().map(|r| r.len()).chain([q.columns.len()]).max().unwrap_or(1);
        ui.node(&DETAIL_SLOT, 0, |ui| {
            ui.opacity(1.0 - v.blur);
            ui.node(card, q.id, |ui| {
                ui.node(&Q_HEAD, 0, |ui| {
                    ui.text_ink(&PLAIN, &CHIP_TITLE, tr("AI 请你选"), accent);
                    if q.more > 0 {
                        ui.text_ink(&PLAIN, &LABEL, &trf("后面还有 {} 个问题", &[&q.more]), muted);
                    }
                });
                ui.node(&PLAIN, 1, |ui| ui.text_ink(&PLAIN, &Q_QUESTION, &q.question, text));
                if !q.columns.is_empty() {
                    ui.node(&Q_ROW, 2, |ui| {
                        for k in 0..cols {
                            let head = q.columns.get(k).map_or("", |c| c.as_ref());
                            ui.node(&Q_CELL, k as u64, |ui| ui.text_ink(&PLAIN, &Q_HEAD_TEXT, head, muted));
                        }
                    });
                }
                for (i, row) in q.rows.iter().enumerate() {
                    let skin = if page.hollow { &Q_OPTION } else { ui.styled(Q_OPTION.fill(row_bg)) };
                    ui.node(skin, 10 + i as u64, |ui| {
                        ui.keeps_focus();
                        ui.on_press(move |w, fx| {
                            let ChatRoot { chat, store, .. } = w;
                            chat.answer_question(Choice::Row(i), store, fx);
                        });
                        for k in 0..cols {
                            let cell = row.get(k).map_or("", |c| c.as_ref());
                            let (ty, ink) = if k == 0 { (&Q_NAME, accent) } else { (&Q_TEXT, text) };
                            ui.node(&Q_CELL, k as u64, |ui| ui.text_ink(&PLAIN, ty, cell, ink));
                        }
                    });
                }
                ui.node(&Q_ROW, 1000, |ui| {
                    ui.node(&Q_CELL, 0, |ui| ui.text_ink(&PLAIN, &Q_NAME, tr("其他方案"), muted));
                    ui.node(&Q_OTHER, 1, |ui| ui.text_ink(&PLAIN, &Q_TEXT, tr("在下面的输入框里写，回车提交"), muted));
                });
            });
        });
    });
}

/// 输入框上方的附件条：要发的附件（一张张卡片：缩略图、文件名、种类与大小，见 attach_card.rs）、添加失败的原因
fn attach_bar(v: &InputView, theme: &Theme, now: f64, ui: &mut Ui<World>) {
    // 发出去以后条先留着一会儿（见 CHIP_SENT_HOLD）
    let held = v.leaving.iter().filter(|g| g.sent).map(|g| g.at + f64::from(CHIP_SENT_SEC * CHIP_SENT_HOLD)).fold(0.0, f64::max);
    let sending = now < held;
    if sending {
        ui.until(held);
    }
    let has = !v.attachments.is_empty() || v.attach_error.is_some();
    ui.fold(&ATTACH_FOLD, 2, has || sending, |ui| {
        let out = v.bar.clone();
        ui.spot(move |s| {
            out.set([s.at.height.0, out.get()[1]]);
            false
        });
        if !has {
            let room = ui.styled(block().h(v.bar.get()[1]));
            ui.leaf(room, 1);
            return;
        }
        ui.node(&ATTACH_ROW, 0, |ui| {
            let out = v.bar.clone();
            ui.spot(move |s| {
                out.set([out.get()[0], s.at.height.0]);
                false
            });
            for a in &v.attachments {
                let key = chip_key(a);
                // 外层占着卡片就位的格子：前面插进来、删掉了一个时从原处滑到新位置；
                // 刚添加的卡片在里面从输入框里滑上来（位移不进排版，滑动不会被当成换了格子）
                ui.node(&CHIP_SLOT, key, |ui| {
                    let at = v.chip_at.clone();
                    ui.spot(move |s| {
                        at.borrow_mut().insert(key, s.at);
                        false
                    });
                    ui.node(&CHIP_CARD, 1, |ui| {
                        if let Some(&(k, open)) = v.chip_in.get(&key) {
                            let delay = CHIP_STAGGER * k as f32;
                            if open { ui.come(0.0, ATTACH_BAR_H, 0.4, delay) } else { ui.come(0.0, CHIP_FOLLOW_RISE, 0.0, delay) }
                        }
                        let muted = ui.ink(theme.muted);
                        attach_card::write(ui, theme, a, v.thumbs.get(&a.path, a.kind), true, None, |ui| {
                            remove_button(ui, muted, move |w: &mut World, fx| w.input.remove_attachment(key, &mut w.chat, fx));
                        });
                    });
                });
            }
            if let Some(e) = &v.attach_error {
                ui.swap(&ERROR, &ERROR_TEXT, e, false);
            }
        });
    });
}

/// 附件卡片右端的移除按钮
fn remove_button(ui: &mut Ui<World>, ink: Ink, f: impl Fn(&mut World, &mut Fx<'_, World>) + Copy + 'static) {
    ui.node(&REMOVE[usize::from(icon_shown(Icon::Close))], 0, |ui| {
        ui.keeps_focus();
        ui.on_press(f);
        remove_glyph(ui, ink);
    });
}

fn remove_glyph(ui: &mut Ui<World>, ink: Ink) {
    if icon_shown(Icon::Close) {
        ui.icon(&REMOVE_ICON, Icon::Close as u32, ink);
    } else {
        ui.text_ink(&PLAIN, &LABEL, tr("移除"), ink);
    }
}

/// 走着的影子：只有样子
fn ghost(g: &LeavingChip, theme: &Theme, ui: &mut Ui<World>) {
    let thumb = g.thumb.clone().map_or(thumbs::Thumb::Broken, |t| thumbs::Thumb::Ready(t, f64::NEG_INFINITY));
    let muted = ui.ink(theme.muted);
    attach_card::write(ui, theme, &g.att, thumb, true, None, |ui| ui.node(&GHOST_END, 0, |ui| remove_glyph(ui, muted)));
}

/// 外框与里面的一切
#[allow(clippy::too_many_arguments)]
fn frame(v: &InputView, vn: &mut VnBox, theme: &Theme, on_sky: bool, now: f64, asking: bool, ts: &Typesetter, ui: &mut Ui<World>) {
    let (page, theme, blur) = (look(), *theme, v.blur);
    // 玻璃：外框画成玻璃（视觉小说页面里按深色底着色，对话页铺着天空时沿用对话页的样子），不再铺底色；描边淡一些，玻璃的亮边就是轮廓。
    // 深色外观的框本来就是深色的
    let dark = if theme.dark { 1.0 } else if on_sky { 0.0 } else { vn.cover };
    // 框里的字按主题的正文颜色：背后的画面暗、和字一样深的地方（编辑一条长回复时满框都是字），玻璃局部压光托住字（见 GlassLook::ink）。
    // 视觉小说页面里框是深色的，不用
    let glass = glass_of(&v.glass, Surface::Input).map(|g| g.dark(dark)).map(|g| if vn.cover < 0.5 { g.ink(theme.text) } else { g });
    let ring = GlassLook::of(&v.glass, Surface::Border).filter(|_| page.input_border);
    // 输入框边框由它自己的开关决定，不跟描边与分隔线走。边框选了玻璃就画成一圈玻璃，颜色随辉光从边线色变成强调色，不画描边
    let stroked = page.input_border && GlassLook::of(&v.glass, Surface::Border).is_none();
    let typing = v.typing();
    vn.advance(typing, &v.ui_family, now, ts);
    // 到点了（对白飘完了等等）由输入框自己再写一遍：输入的字露出来、攒下的字重放，不等根视图
    ui.until(vn.busy(now));
    let scene = Scene { window_h: v.window_h, veil: blur, theme, width: v.frame.get().width.0, family: &v.ui_family };
    ui.node(&FRAME, 2, |ui| {
        // 下面的 Scene 按上一帧的宽度排：宽度变了再写一遍
        let out = v.frame.clone();
        ui.spot(move |s| out.replace(s.at).width != s.at.width);
        let lit = v.lit.clone();
        ui.draw(&COVER, 0, move |d, w| {
            // 设置按钮悬在输入框上：辉光在聚焦的基础上再亮一截，表示松手就收下
            let glow = lit.borrow_mut().at(w);
            // 玻璃投影在辉光亮起时逐渐退淡，两端平缓衔接，掠过全亮的位置也不会折一下
            let on = if page.input_glow { smootherstep(glow) } else { 0.0 };
            let b = d.bounds;
            if blur > 0.0 {
                paint_blob(w, b, alpha_linear(theme.input_bd, 0.6 * blur), Px(RADIUS));
            }
            if let Some(g) = glass {
                let g = g.shadow((0.6 + 0.4 * dark) * (1.0 - GLASS_SHADOW_YIELD * on));
                w.with_opacity(1.0 - blur, |w| paint_glass_fill(w, g, b, RADIUS));
            }
            let edge = mix(theme.input_bd, theme.accent, (glow * 0.7).min(1.0));
            if let Some(g) = ring {
                paint_glass_ring(w, g.tint(edge), b, RADIUS, 1.0);
            }
            w.with_opacity(1.0 - blur, |w| {
                let line = if stroked { 1.0 } else { 0.0 };
                let (fill, stroke) = match glass {
                    Some(_) => (hsl(0.0, 0.0, 0.0, 0.0), alpha_linear(edge, (0.3 + 0.2 * dark + glow).min(1.0))),
                    None => (theme.input_bg, alpha_linear(theme.input_bd, 0.85 + glow * 0.15)),
                };
                w.draw_slab(Slab { rect: b, radii: Radii::all(Px(RADIUS)), fill: fill.into(), rim: Insets::all(Px(line)), rim_color: stroke });
            });
        });
        // 视觉小说页面里外框由对白区撑开，输入区叠在对白上
        ui.node(&BOX[usize::from(stroked)], 1, |ui| {
            ui.opacity(1.0 - blur);
            if page.input_glow {
                let lit = v.lit.clone();
                ui.draw(&COVER, 2, move |d, w| {
                    let glow = lit.borrow_mut().at(w);
                    if glow <= 0.0 {
                        return;
                    }
                    let size = glow * page.glow_size;
                    let soft = page.glow_size * (GLOW_BLUR_FLOOR + (1.0 - GLOW_BLUR_FLOOR) * glow);
                    let halo = Shade {
                        // 玻璃是透明的，边缘还有折射的亮边，同样的浓度比实色底上弱：加浓一些
                        color: glow_color(&theme, if glass.is_some() { glow * GLASS_GLOW_BOOST } else { glow }),
                        dx: Px(0.0),
                        dy: Px(0.0),
                        blur: Px(12.0 * soft),
                        spread: Px(size),
                    };
                    w.draw_shades_outside(d.bounds, Radii::all(Px(RADIUS)), &[halo]);
                });
            }
            let room = vn.section(&scene, &v.input, ui);
            let replay = vn.reveals();
            write_input(v, &theme, room, replay, if asking { tr("写别的方案，回车提交") } else { "" }, ui);
        });
        // 名牌骑在外框的上缘，画在外框之后
        vn.plate(&scene, ui);
        vn.sent(&scene, ui);
    });
}

/// 输入区：几行可编辑的字。room 是视觉小说页面里它的位置、高度、不透明度
fn write_input(v: &InputView, theme: &Theme, room: Option<Room>, replay: u32, hint: &str, ui: &mut Ui<World>) {
    let page = look();
    let theme = *theme;
    let (lit, glass) = (v.lit.clone(), GlassLook::of(&v.glass, Surface::Caret));
    // 光标：玻璃或细线
    let caret = move |w: &mut Pane, bar: Rect<Px>, a: f32| match glass {
        Some(g) => paint_glass_bar(w, g, bar, theme.caret, a * look().caret_opacity),
        None => {
            let glow = lit.borrow_mut().at(w);
            paint_bar(w, bar.at(), bar.height, caret_color(&theme, glow, a));
        }
    };
    let spec = EditLook {
        ink: ui.ink(theme.text),
        selected: ui.ink(theme.selected),
        line: ui.ink(theme.accent),
        blink: page.caret.then_some(page.caret_blink),
        // 光标头一次滑出时那团晕的颜色（光标本身由上面的 caret 画）
        caret: |glow, fade| caret_color(&current_theme(), glow, fade),
        rise: input_rise_config(),
        blur: text_sigma(),
        send: true,
        flash: Some(flash),
        // 对白飘完、输入的字露出来时：这期间打的字入场早就在看不见时放完了，从头按打字特效再写一遍
        replay,
        // 对白框里也与聊天输入框一样大（对白也是这么大）：字与光标都一样
        ..EditLook::new(&WORDS, &BODY, &PLAIN)
    };
    let lines = |ui: &mut Ui<World>, skin: &'static Skin, key: u64, most: f32, room: Option<Room>| {
        let area = Area { scroll: v.scroll.clone(), room: most, caret: Some(Rc::new(caret)), picked: None };
        ui.edit_lines(skin, key, &v.input, hint, &spec, area, |w: &mut World| Some(&mut w.input.input), |ui| {
            if let Some(r) = room {
                // 没在打字时也照样画（不画的话发送后打下的第一个字没有入场）：叠在对白上，只是看不见
                ui.opacity(r.alpha.clamp(0.0, 1.0).max(HIDDEN));
            }
            ui.on_change(|w, _| {
                let v = &mut w.input;
                if std::mem::replace(&mut v.typed, v.input.typed()) != v.input.typed() {
                    v.lit.borrow_mut().kick(GLOW_KICK_TYPE);
                }
            });
        });
    };
    match room {
        // 叠在对白上、不动：字与聊天输入框里一样平着滑进来
        Some(r) => {
            // 页面缩放途中按最窄时的宽度分行（右边空出一点），整个缩放只换一次行，换行的字滑过去（见 rise::text::Glide）
            let skin = ui.styled(block().abs(0.0, r.top).w_part(v.zoom_wrap).h(r.h).scrolls().cursor(CursorKind::Text));
            let most = (r.h - 2.0 * INPUT_PAD_Y).max(WORDS.line_height());
            lines(ui, skin, 1, most, Some(r));
        }
        None => lines(ui, &INPUT, 0, INPUT_MAX_H - 2.0 * INPUT_PAD_Y, None),
    }
}

// —— 样式 ——

const EASE: Curve = Curve::new(EDIT_BAR_EASE.x1, EDIT_BAR_EASE.y1, EDIT_BAR_EASE.x2, EDIT_BAR_EASE.y2);

static COVER: Skin = silky_flat::cover();
static PANEL: Skin = col().w_full().pad(CHAT_BLEED);
static EDIT_FOLD: Skin = block().hidden().smooth_on(EDIT_BAR_DUR, EASE).snapped().clear();
static EDIT_SLOT: Skin = block().h(EDIT_BAR_H);
static EDIT_ROW: Skin = row().h(EDIT_CHIP_H).slide(EDIT_BAR_DUR, EASE);
static PILL: Skin = row().h_full().pad_l(10.0).pad_r(4.0).center().gap(6.0).round(ROUND);
static CHIP_TITLE: Type = ty(12.5, ACCENT).line(16.0).medium();
static CHIP_HINT: Type = ty(12.5, TEXT).line(16.0);
static CHIP_CLOSE: [Skin; 2] = {
    const C: Skin = row().round(ROUND).center().middle().pointer();
    [C.h(20.0).pad_xy(5.0, 0.0), C.size(20.0, 20.0)]
};
static AGENT_ROW: Skin = row().w_full().h(EDIT_CHIP_H).slide(EDIT_BAR_DUR, EASE);
static AGENT_PILL: Skin = row().grow().min_w(0.0).h_full().pad_l(10.0).pad_r(4.0).center().gap(6.0).round(ROUND);
static AGENT_DETAIL: Skin = block().grow().min_w(0.0);
static AGENT_TEXT: Type = ty(12.5, TEXT).line(16.0).ellipsis();
static DETAIL_FOLD: Skin = block().hidden().smooth_on(EDIT_BAR_DUR, EASE).snapped().clear();
static DETAIL_SLOT: Skin = block().pad_b(6.0);
static DETAIL_CARD: Skin = col().w_full().pad_xy(10.0, 8.0).gap(2.0).round(12.0).slide(EDIT_BAR_DUR, EASE);
static DETAIL_LINE: Type = ty(12.0, TEXT).line(16.0).ellipsis();
static DETAIL_NOTE: Type = ty(11.5, TEXT).line(15.0);
static TODO_ROW: Skin = row().w_full().gap(6.0).start();
static TODO_MARK: Skin = block().w(12.0).fixed();
static TODO_TEXT: Type = ty(12.5, TEXT).line(17.0);
static Q_CARD: Skin = col().w_full().pad_xy(10.0, 8.0).gap(4.0).round(12.0).slide(EDIT_BAR_DUR, EASE);
static Q_HEAD: Skin = row().w_full().gap(8.0).center();
static Q_QUESTION: Type = ty(13.0, TEXT).line(18.0).medium();
static Q_ROW: Skin = row().w_full().gap(10.0).pad_xy(8.0, 4.0).start();
static Q_OPTION: Skin = row().w_full().gap(10.0).pad_xy(8.0, 6.0).round(8.0).start().pointer();
/// 各列一样宽
static Q_CELL: Skin = block().grow().min_w(0.0);
/// “其他方案”那一行的说明占掉其余几列
static Q_OTHER: Skin = block().share(0.0, 3.0).min_w(0.0);
static Q_HEAD_TEXT: Type = ty(11.5, TEXT).line(15.0);
static Q_NAME: Type = ty(12.5, ACCENT).line(17.0).medium();
static Q_TEXT: Type = ty(12.5, TEXT).line(17.0);
static STAR_BOX: Skin = block().size(12.0, 12.0).fixed();
static STAR_PART: Skin = block().size(12.0, 12.0);
static LABEL: Type = ty(12.0, TEXT).line(16.0).single();

static ATTACH_FOLD: Skin = block().hidden().smooth_on(ATTACH_DRAWER_SEC, EASE).snapped().clear();
static ATTACH_ROW: Skin = row().wrap().gap(6.0).pad_b(8.0);
static CHIP_SLOT: Skin = row().min_w(0.0).glide(1.0);
static CHIP_CARD: Skin = row().min_w(0.0).slide(ATTACH_DRAWER_SEC, EASE);
static ERROR: Skin = block().w_full().appear();
static ERROR_TEXT: Type = ty(12.0, crate::view::widgets::ink::DANGER);
static REMOVE: [Skin; 2] = {
    const C: Skin = row().fixed().round(ROUND).center().middle().pointer();
    [C.h(22.0).pad_xy(5.5, 0.0), C.size(22.0, 22.0)]
};
static REMOVE_ICON: Skin = block().size(11.0, 11.0).fixed();
static GHOST_END: Skin = row().size(22.0, 22.0).fixed().center().middle();
static EDGE: Skin = block().h(0.0).fixed();
/// 够高就行：只裁下缘
static TUCK: Skin = block().abs_low(0.0, 0.0).w_full().h(400.0).hidden();
const TUCKED: Skin = row().slide(CHIP_LEAVE_SEC, EASE);
const SENT: Skin = row().slide(CHIP_SENT_SEC, Curve::EASE_OUT).blurs(silky_flat::fx::APPEAR_BLUR);

static FRAME: Skin = block();
static BOX: [Skin; 2] = {
    const B: Skin = col().w_full();
    [B, B.border(1.0, Ink::NONE)]
};
static INPUT: Skin = block().w_full().max_h(INPUT_MAX_H).scrolls().springs(INPUT_BOX_OMEGA).cursor(CursorKind::Text);
static BODY: [Skin; 2] = [block().pad_xy(INPUT_PAD_X, INPUT_PAD_Y); 2];
pub(in crate::view) static WORDS: Type = ty(INPUT_TEXT_SIZE, TEXT).line(INPUT_LINE_HEIGHT);
