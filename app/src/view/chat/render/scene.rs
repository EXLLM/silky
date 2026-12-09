//! 写表：整列的 view、每条消息的 message 与它的正文内容。

use std::rc::Rc;

use silky_flat::rise::CharRiseConfig;
use silky_flat::*;
use silky_flat::{block, col, DragPhase, Skin, Watch};

use crate::consts::*;
use crate::data::store::{GenSettings, PageSettings};
use crate::text::height_index::Seg;
use crate::text::markdown::Block;
use crate::text::message::{MdView, Message, Role, LEAVE_BLUR};
use crate::theme::{glow_color, look, Theme};
use crate::util::{alpha_linear, smootherstep, snap_px};
use crate::view::chat::load_front::{LoadFront, SURFACE_LEAD};
use crate::view::chat::md_motion::Enter;
use crate::view::chat::md_render::{wants_full_width, Fonts};
use crate::view::chat::profile;
use crate::view::widgets::blur::text_sigma;
use crate::view::{debug::render_stats, ChatView, World};
use crate::MOBILE;

use super::pace::Seat;
use super::*;

/// 写一遍用到的东西
pub(super) struct Scene<'a> {
    pub(super) c: &'a ChatView,
    pub(super) s: &'a Sheet,
    pub(super) theme: &'a Theme,
    pub(super) look: BoxLook,
    pub(super) page: PageSettings,
    pub(super) gen: &'a GenSettings,
    pub(super) fonts: Fonts,
    /// 本地 agent 开着：回复底下显示用了多久
    pub(super) agent: bool,
    /// 右边正对照着哪条回复的第几次调用改的文件
    pub(super) viewing: Option<(u64, usize)>,
}

impl Scene<'_> {
    /// 消息的宽度上限：消息列表宽度的几成（还不知道多宽时没有）。用像素不用百分比：排版先行测量高度的那一轮还不知道父级宽度，
    /// 正文按整列宽度量一遍、再按实际宽度量一遍，两种宽度轮流挤掉每片叶子的测量缓存
    pub(super) fn share(&self, skin: Skin, k: f32, whole: bool) -> Skin {
        match self.s.list_w {
            Some(w) if whole => skin.w(w * k),
            Some(w) => skin.max_w(w * k),
            None if whole => skin.w_full(),
            None => skin.max_full(),
        }
    }
}

/// 气泡、对话框这层底跟着第一个字一起入场（滚出视口后复位，见 retire）
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Surf {
    Rest,
    /// 还不知道什么时候开始：先不显示
    Wait,
    /// 再等这么多秒开始
    Go(f32),
}

impl Surf {
    pub(super) fn of(m: &Message, has: bool, now: f64) -> Self {
        match m.surface_elapsed(now) {
            Some(t) if has && !Enter::at(t, &CharRiseConfig::loading()).done() => {
                // 字排在登记的那一帧之后 SURFACE_LEAD 才开始：框提前这么多出来，字落在已经浮现的框里
                m.rise_began().map_or(Self::Wait, |t0| Self::Go((t0 - SURFACE_LEAD - now).max(0.0) as f32))
            }
            _ => Self::Rest,
        }
    }

    /// 还没排上：排上了就重写
    pub(super) fn watch(self, ui: &mut Pen, m: &Message) {
        if self == Self::Wait {
            let unstarted = m.rise_watch();
            ui.watch(move |_| if unstarted() { Watch::Still } else { Watch::Rewrite });
        }
    }

    pub(super) fn waits(self) -> usize {
        usize::from(self == Self::Wait)
    }

    /// 当前节点淡入、从下方 dy 处升上来
    pub(super) fn pose(self, ui: &mut Pen, dy: f32, o: f32) {
        match self {
            Self::Rest => {}
            Self::Wait => {
                ui.shift(0.0, dy);
                ui.opacity(o);
            }
            Self::Go(delay) => {
                ui.delay(delay);
                ui.come(0.0, dy, o, delay);
            }
        }
    }
}

pub(super) fn view(w: &World, id: u64, ui: &mut Pen) {
    let Some(c) = w.chat_by_id(id) else { return };
    render_stats::count_chat();
    let st = &w.store.settings;
    let s = &c.sheet;
    let theme = crate::theme::current_theme();
    let sc = Scene { c, s, theme: &theme, look: BoxLook::new(&theme, st), page: look(), gen: &st.media_gen, fonts: c.fonts(), agent: st.agent.enabled, viewing: w.diff.viewing(id) };
    // 消息区铺到窗口顶上，内容从顶栏底下滑过去、渐隐成透明：在顶栏下缘硬裁的话，背景透得出来时文字被拦腰切开，就是一条分割线。
    // 下缘同理：消息一直铺到输入框的上缘，贴底时最后一条的底边正好在渐隐开始处（列表的下内边距），滚动时越靠近输入框越淡、越糊
    // （雾见 depth::input_mist），消失在输入框上方，看不到切口。视口（滚动的计算、列表的起点）仍从顶栏下面算，到顶时第一条消息不进顶栏。
    // 只裁竖直方向：切换对话时旧页滑到窗口之外才消失，见 page_slide.rs
    c.begin_frames();
    ui.node(&AREA, 0, |ui| {
        ui.veil(TOP_FADE, s.bottom_fade);
        ui.scroller(&LIST_VIEW, 0, c.seat.clone(), |ui| {
            let cid = c.id;
            ui.on_scroll(move |w, _| {
                if let Some(c) = w.chat_by_id_mut(cid) {
                    c.take_wheels();
                }
            });
            ui.node(&LIST, 0, |ui| {
                ui.shift(s.slide, 0.0);
                for (k, (seg, seat)) in s.segs.iter().enumerate() {
                    let seat = seat.and_then(|at| s.seats.get(at));
                    match (seg, seat) {
                        (Seg::Skip(h), _) => {
                            let gap = ui.styled(block().w_full().fixed().margin_t(GAP_PX + h.min(0.0)).h(h.max(0.0)));
                            ui.leaf(gap, k as u64);
                        }
                        // 与流里的消息同宽，排在远离视口的地方：不占位、也画不出来
                        (Seg::Measure(_), Some(seat)) => {
                            ui.node(&MEASURE, c.messages.get(seat.i).map_or(0, |m| m.id), |ui| message(ui, &sc, seat))
                        }
                        (Seg::Show(_), Some(seat)) => message(ui, &sc, seat),
                        _ => {}
                    }
                }
            });
        });
    });
    // 写到的、还没有缩略图的：下一步去后台解码
    if c.media.thumbs.wanting() {
        ui.again();
    }
}

pub(super) fn message(ui: &mut Pen, sc: &Scene, seat: &Seat) {
    let (c, s) = (sc.c, sc.s);
    let Some(m) = c.messages.get(seat.i) else { return;
    };
    let (id, is_user) = (m.id, m.role == Role::User);
    let now = crate::motion::spring::now();
    // 收起中：高度收到 0，消息间隔由负的下边距吃掉（见 message.rs 的 Collapse）。内容比高度先淡完（高度收到三成时已经看不见）：
    // 一起收的话最后那段是半透明的字被框底一行行切掉
    let collapse = m.collapse.map(|c| {
        (c.extent(s.scale, now), smootherstep(((c.k.value(now) - COLLAPSE_FADE_END) / (1.0 - COLLAPSE_FADE_END)).clamp(0.0, 1.0)))
    });
    let (bias, alpha) = match collapse {
        Some(((_, mb), k)) => (mb, k),
        None => (0.0, 1.0),
    };
    // 删除：整条先往自己那一侧滑出去，越滑越快、一边淡掉、字一边糊开（后面的消息稍后补上来，见 Collapse::leaving）。
    // 滑一整个列表宽：窄列表居中时旁边是空的页面，淡完了也就看不见了
    let (dx, alpha, haze) = match m.collapse.and_then(|c| c.leaving(now)) {
        Some((side, p)) => (side * s.list_w.unwrap_or(LEAVE_FALLBACK) * p * p, alpha * (1.0 - smootherstep(p)), LEAVE_BLUR * smootherstep(p)),
        None => (0.0, alpha, 0.0),
    };
    // 消息之间的间隔是每条消息自己的上边距（列表不用 gap）：收起到最后把这段间隔也收掉，全程不出现负边距。
    // 高度取整到设备像素：消息滚出保留区、换成按量出的高度留的空白时，后面的内容分毫不动（量出的就是排版的）
    let skin = match collapse {
        Some(((h, _), _)) => ui.styled(MESSAGE.margin_t(GAP_PX + bias).h(h).hidden().hazy()),
        None if s.smooth => &MESSAGE_ROW_SMOOTH,
        None => &MESSAGE_ROW,
    };
    let feed = c.load_front.clone();
    ui.node(skin, id, |ui| {
        ui.shift(dx, seat.fine);
        // 隐藏了的（不发给 AI）淡一些
        ui.opacity(if m.ghost { alpha * GHOST_ALPHA } else { alpha });
        if haze > 0.0 {
            ui.haze(haze);
        }
        // 入场的位移与淡入按时间求值，交给引擎每帧摆：入场途中消息列表不用重写
        if let Some(entry) = m.entry.motion(crate::motion::spring::now()) {
            ui.swing(entry);
        }
        // 记下这条消息此刻在窗口里的哪：设置按钮丢上去中断回复时找落点（见 interrupt.rs）。量高度的那份摆在别处，不记
        if !seat.measuring {
            let at = c.msg_at.clone();
            ui.spot(move |s| {
                at.borrow_mut().insert(id, s.at);
                false
            });
        }
        let (measured, resync, gen) = (m.measured.clone(), c.resync.clone(), c.layout_gen);
        ui.spot(move |s| {
            let h = f32::from(s.rest.height) + bias;
            let old = measured.get();
            let moved = old.0 != gen || (old.1 - h).abs() > 0.1;
            if moved {
                measured.set((gen, h));
                resync.set(true);
            }
            moved
        });
        // 工具栏打开着：点在这条消息（连同伸出消息边缘的按钮）之外就收起
        if c.chrome && c.actions.live(id) {
            let cid = c.id;
            ui.on_outside(move |w, _| {
                if let Some(c) = w.chat_by_id_mut(cid).filter(|c| !c.actions.dragging()) {
                    c.close_actions();
                }
            });
        }
        if let (Some(pose), Some(h)) = (&seat.head, &s.head) {
            profile::head(ui, h, pose, m, &c.resync);
        }
        // 头像行对齐到设备像素时舍掉的零头：正文按它补上（见 step_head）
        let rem = seat.head.map_or(0.0, |h| h.rem);
        // 竖排、按 align 靠左 / 靠右：横排里内容宽度要先按内容量一遍（flex 基准），每片叶子又多测几次
        ui.node(&BODY_COL[usize::from(is_user)][usize::from(collapse.is_some())], 1, |ui| {
            ui.shift(0.0, rem);
            // 提问带的附件在气泡上方，回复上的在正文下方
            if is_user {
                attachments(ui, sc, m);
            }
            content(ui, sc, seat, m, &feed);
            crate::view::chat::media_gen::write(ui, c.id, sc.theme, &c.media, &c.saves, sc.gen, m, s.list_w, &c.time);
            if !is_user {
                attachments(ui, sc, m);
            }
        });
        if seat.snapped.area > 0.05 {
            ui.node(&TOOL_SHIFT, 2, |ui| {
                ui.shift(0.0, rem);
                toolbar(ui, sc, seat, m, &feed);
            });
        }
    });
}

/// 在消息上按住往下拽：拉出多功能栏（见 msg_actions.rs）；右键（触屏上是长按）直接打开 / 收起。
/// 触屏的左键按下要等到手指抬起才送来、紧跟着就是抬起，拽不了，不接
pub(super) fn grab(ui: &mut Pen, c: &ChatView, m: &Message) {
    if !c.chrome || m.collapse.is_some() {
        return;
    }
    let (id, cid) = (m.id, c.id);
    if !MOBILE {
        ui.on_drag(move |w, fx, d| {
            let y = f32::from(fx.pane().pointer().y);
            let Some(c) = w.chat_by_id_mut(cid) else { return;
            };
            match d.phase {
                DragPhase::Start => c.actions.press(id, y),
                DragPhase::Move => c.actions.drag_to(y),
                DragPhase::End => c.actions.release(),
            }
        });
    }
    ui.on_context(move |w, _| {
        if let Some(c) = w.chat_by_id_mut(cid) {
            c.actions.toggle(id);
        }
    });
}

/// 正在编辑的消息外面的提醒：与输入框同款的辉光，画在外框外面、不占布局（有底色时底色只铺在里面）。
/// 从消息的边上亮起，一边变亮一边向外展开成完整的一圈
pub(super) fn edit_ring(ui: &mut Pen, sc: &Scene, m: &Message, inset: (f32, f32), radius: f32, fill: bool) {
    let k = sc.c.edit_glow(m.id);
    if k <= 0.0 {
        return;
    }
    let ring = look().glow_size;
    let at = block().pin(-inset.1 * k, -inset.0 * k, -inset.1 * k, -inset.0 * k).round(radius);
    if fill {
        let ink = ui.ink(alpha_linear(sc.theme.accent, 0.05 * k));
        let s = ui.styled(at.fill(ink));
        ui.leaf(s, 90);
    }
    let color = glow_color(sc.theme, k);
    let s = ui.styled(at);
    ui.draw(s, 91, move |d, w| {
        let glow = Shade { color, dx: Px(0.0), dy: Px(0.0), blur: Px(12.0 * ring * (0.3 + 0.7 * k)), spread: Px(ring * k) };
        w.draw_shades_outside(d.bounds, Radii::all(Px(radius)), &[glow]);
    });
}

pub(super) fn shown_md(m: &Message) -> Option<&MdView> {
    (m.role == Role::Assistant && !m.error && !m.text.is_empty()).then(|| m.md_view()).flatten()
}

pub(super) fn content(ui: &mut Pen, sc: &Scene, seat: &Seat, m: &Message, feed: &Rc<LoadFront>) {
    let (c, s, look) = (sc.c, sc.s, &sc.look);
    let is_user = m.role == Role::User;
    // 只有生成的图片、视频的回复（标记之外什么都没说）：不画空的对话框，图直接在下面
    if (!is_user && m.text.is_empty() && m.has_media()) || m.attach_only() {
        return;
    }
    // 对话框关掉时文字直接铺在页面上，用页面上的颜色
    let fg = if is_user {
        if look.user_box { look.user_fg } else { look.page_fg }
    } else if m.error {
        sc.theme.danger
    } else if look.reply_box {
        look.bot_fg
    } else {
        look.page_fg
    };
    let md = shown_md(m);
    let wide = md.is_some_and(|md| wants_full_width(&md.doc));
    // 回复到现在只有思考过程：对话框先不出现
    let only_think = m.note.is_none() && md.is_some_and(|md| md.doc.blocks.iter().all(|b| matches!(b, Block::Think { .. })));
    let collapsing = m.collapse.is_some();
    let now = crate::motion::spring::now();
    if only_think && !look.reply_box {
        ui.node(&PLAIN, 0, |ui| {
            grab(ui, c, m);
            body(ui, sc, seat, m, fg, feed);
            calls_strip(ui, sc, seat, m, fg, feed);
        });
    } else if is_user && !look.user_box {
        // 提问对话框关掉：文字直接铺在页面上，仍然靠右
        let s = ui.styled(sc.share(col().pad_xy(0.0, 4.0).trail(), 0.78, false));
        ui.node(s, 1, |ui| {
            grab(ui, c, m);
            edit_ring(ui, sc, m, (10.0, 2.0), 12.0, true);
            note(ui, sc, seat, m, sc.look.page_fg);
            body(ui, sc, seat, m, fg, feed);
        });
    } else if is_user {
        let outer = sc.share(col().trail(), 0.78, false);
        let outer = ui.styled(if collapsing { outer.h_full().min_h(0.0) } else { outer });
        let surf = Surf::of(m, true, now);
        ui.node(outer, 2, |ui| {
            grab(ui, c, m);
            surf.watch(ui, m);
            // 群聊裁判的判定：写在气泡上方，用页面上的颜色
            note(ui, sc, seat, m, sc.look.page_fg);
            let skins = &RISING[usize::from(collapsing)][surf.waits()];
            ui.node(&skins[0], 0, |ui| {
                surf.pose(ui, 0.0, 0.0);
                ui.node(&skins[1], 0, |ui| {
                    surf.pose(ui, SURFACE_SHIFT, 1.0);
                    bubble(ui, sc, seat, m, fg, feed);
                });
            });
        });
    } else if look.reply_box {
        // 回复对话框：框是垫在内容底下的一层，宽高由弹簧追着排版量出的尺寸走（见 message.rs 的 BoxAnim）；
        // 外层按此刻框的高度占位，后面的消息与滚动都跟着平滑移动。文字仍按宽度上限折行，不随框的动画重排。
        // 给正在升起的字多留的一截（BoxAnim::ink）只画不占位：放完收回时只有框的下沿按亚像素收回，别的都不动
        let frame = m.box_anim.map(|b| (snap_px(b.w.value(now), s.scale), snap_px(b.h.value(now), s.scale)));
        let mut outer = sc.share(col().start(), 0.88, wide);
        // 收起时框的下边缘跟着消息一起往上收，圆角与描边一直完整，里面的内容被裁掉
        if collapsing {
            outer = outer.h_full().min_h(0.0).hidden();
        } else if let Some((_, h)) = frame.filter(|f| f.1 > 0.0) {
            outer = outer.h(h);
        }
        let outer = ui.styled(outer);
        let surf = Surf::of(m, true, now);
        ui.node(outer, 3, |ui| {
            grab(ui, c, m);
            surf.watch(ui, m);
            // 与提问气泡同样入场：框淡入、连同里面的字从下方 SURFACE_SHIFT 处升上来
            ui.node(&FADING[surf.waits()], 0, |ui| {
                surf.pose(ui, 0.0, 0.0);
                ui.node(&LIFTING[surf.waits()], 0, |ui| {
                    surf.pose(ui, SURFACE_SHIFT, 1.0);
                    let ink = m.box_anim.map_or(0.0, |b| b.ink.value(now).max(0.0));
                    panel_bg(ui, sc, frame, if collapsing { 0.0 } else { ink }, seat.bar.swell, split_of(sc, seat, m, false), fg);
                });
            });
            edit_ring(ui, sc, m, (3.0, 3.0), 19.0, false);
            ui.node(&LIFT[usize::from(wide)][surf.waits()], 1, |ui| {
                surf.pose(ui, SURFACE_SHIFT, 1.0);
                ui.node(&PANEL[usize::from(wide)], 1, |ui| {
                    if let Some(s) = text_sigma() {
                        ui.haze(s);
                    }
                    box_probe(ui, c, m);
                    note(ui, sc, seat, m, fg);
                    body(ui, sc, seat, m, fg, feed);
                    calls_strip(ui, sc, seat, m, fg, feed);
                });
            });
        });
    } else {
        // 没有对话框时同样按已开始入场的字占位：后面的消息与滚动跟着字走，不跑到还没出现的字前面去
        let frame = m.box_anim.map(|b| snap_px(b.h.value(now), s.scale)).filter(|h| *h > 0.0 && !collapsing);
        let outer = sc.share(col().start(), 0.88, wide);
        let outer = ui.styled(match frame {
            Some(h) => outer.h(h),
            None => outer,
        });
        ui.node(outer, 4, |ui| {
            grab(ui, c, m);
            edit_ring(ui, sc, m, (10.0, 2.0), 12.0, true);
            ui.node(&BARE[usize::from(wide)], 1, |ui| {
                box_probe(ui, c, m);
                note(ui, sc, seat, m, fg);
                body(ui, sc, seat, m, fg, feed);
                calls_strip(ui, sc, seat, m, fg, feed);
            });
        });
    }
}
