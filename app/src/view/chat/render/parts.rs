//! 消息的各部分：气泡、面板底、备注、工具调用条、正文、工具栏、附件。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use smallvec::SmallVec;

use silky_flat::rise::{ordinals_in, CharRiseConfig, LoadFeed, RiseText};
use silky_flat::*;
use silky_flat::{block, row, ty, Rest, Shadow, Type, ANY, ROUND};

use crate::consts::LINE_HEIGHT;
use crate::data::store::{AttachKind, Attachment, Surface};
use crate::gpu::paint_glass_fill;
use crate::i18n::tr;
use crate::text::message::{Message, Role, BOX_PAD};
use crate::theme::{bar_glass, hairline_width, stream_rise, Theme};
use crate::util::{alpha_linear, mix, smootherstep, snap_px};
use crate::view::chat::attach_card;
use crate::view::chat::calls;
use crate::view::chat::load_front::{cue, LoadFront};
use crate::view::chat::md_motion::Enter;
use crate::view::chat::md_render::{wants_full_width, Md, Thinks, BODY};
use crate::view::chat::msg_actions::{MsgAction, BAR_H, PILL_H, PILL_TOP, PRESS_HOLD, SLIDE_ROOM};
use crate::view::chat::sources;
use crate::view::widgets::ink::{DANGER, HEAD, MUTED, MUTED_FAINT};
use crate::view::widgets::blur::{glass_of, text_sigma};
use crate::view::widgets::drawer::DRAWER_EASE;
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::widgets::motion::breathing;
use crate::view::widgets::slide_bar::paint_bright_rect;
use crate::view::ChatView;

use super::goo::{drop_shape, glide, glide_to, handed_over, tint_mix, Goo, Split};
use super::pace::Seat;
use super::*;

/// 提问气泡
pub(super) fn bubble(ui: &mut Pen, sc: &Scene, seat: &Seat, m: &Message, fg: Hsl, feed: &Rc<LoadFront>) {
    let (bg, collapsing) = (sc.look.user_bg, usize::from(m.collapse.is_some()));
    // 玻璃按气泡的颜色着色。投影由玻璃画：气泡的阴影铺在底下、内部不挖空，透明的气泡会把它整片透出来
    let glass = glass_of(&sc.look.glass, Surface::User).map(|g| g.tint(bg).ink(fg).dark(sc.look.user_dark).shadow(0.6));
    // 拽出工具栏时气泡鼓起来、底下分出一颗水滴：框连同水滴由 goo.rs 画成一体
    let (split, swell) = (split_of(sc, seat, m, true), seat.bar.swell);
    let shaped = swell > 0.0 || split.is_some();
    if let Some(s) = &split {
        s.watch(ui);
    }
    let mut skin = BUBBLE[collapsing];
    if glass.is_none() {
        // 由入场下落的速度驱动的惯性阴影：下落时拉伸扩张，落位时收缩吸附。入场途中表不重写，每次画时按此刻求值；
        // 落定的那一刻再写一遍，换成样式里的静止阴影
        let entry = m.entry;
        let now = crate::motion::spring::now();
        let shadow = move |now: f64| {
            let (vy, op) = (entry.y.velocity(now), entry.k.value(now).clamp(0.0, 1.0));
            let speed = vy.abs();
            let a = (0.20 + speed * 0.002).min(0.50) * op * bg.a;
            (alpha_linear(bg, a * 0.5), a, (4.0 + speed * 0.05).min(20.0), (vy * 0.03).clamp(-10.0, 10.0))
        };
        if entry.settled(now) {
            let (color, a, ..) = shadow(now);
            if a > 0.004 {
                let ink = ui.ink(color);
                skin = skin.shadows(ui.shadows(&[Shadow { ink, dx: 0.0, dy: 0.0, blur: 4.0, spread: 0.0, outer: false }]));
            }
        } else {
            ui.until(entry.settle());
            ui.draw(&COVER, 0, move |d, w| {
                let (color, a, blur, dy) = shadow(crate::motion::spring::now());
                if a > 0.004 {
                    let shade = Shade { color, dx: Px(0.0), dy: Px(dy), blur: Px(blur), spread: Px(0.0) };
                    w.draw_shades(d.bounds, Radii::all(Px(16.0)), &[shade]);
                }
            });
        }
        if shaped {
            let split = split.clone();
            ui.draw(&COVER, 3, move |d, w| Goo::new(d.bounds, 16.0, swell, split.as_ref()).paint_solid(w, bg));
        } else {
            skin = skin.fill(ui.ink(bg));
        }
    }
    if let Some(g) = glass {
        ui.draw(&COVER, 1, move |d, w| Goo::new(d.bounds, 16.0, swell, split.as_ref()).paint_glass(w, g));
    }
    edit_ring(ui, sc, m, (3.0, 3.0), 19.0, false);
    let skin = ui.styled(skin);
    ui.node(skin, 2, |ui| {
        if let Some(s) = text_sigma() {
            ui.haze(s);
        }
        body(ui, sc, seat, m, fg, feed);
    });
}

/// 回复对话框的底。frame 为框此刻的宽高（跟着排版走时没有），ink 为底下为正在升起的字多画的一截，
/// swell 为拽出工具栏时鼓起的程度，split 为底下分出的水滴（框连同水滴由 goo.rs 画成一体）
pub(super) fn panel_bg(ui: &mut Pen, sc: &Scene, frame: Option<(f32, f32)>, ink: f32, swell: f32, split: Option<Split>, fg: Hsl) {
    let bg = sc.look.bot_bg;
    if let Some(s) = &split {
        s.watch(ui);
    }
    let skin = block().abs(0.0, 0.0).full().round(16.0);
    let skin = match frame {
        Some((w, _)) if w > 0.0 => skin.w(w),
        _ => skin,
    };
    let mut skin = match frame {
        Some((_, h)) if h > 0.0 && ink > 0.0 => skin.h(h + ink),
        _ => skin,
    };
    // 玻璃按对话框的颜色着色，投影由玻璃画（理由同提问气泡）
    if let Some(g) = glass_of(&sc.look.glass, Surface::Reply).map(|g| g.tint(bg).ink(fg).dark(sc.look.bot_dark).shadow(0.6)) {
        let skin = ui.styled(skin);
        ui.draw(skin, 0, move |d, w| Goo::new(d.bounds, 16.0, swell, split.as_ref()).paint_glass(w, g));
        return;
    }
    let shaped = swell > 0.0 || split.is_some();
    if bg.a > 0.004 {
        let shade = if sc.theme.dark { 0.05 * bg.a } else { (0.45 * bg.a).min(0.11) };
        let ink = ui.ink(hsl(0.0, 0.0, 0.0, shade));
        let shadows = ui.shadows(&[Shadow { ink, dx: 0.0, dy: 1.0, blur: 4.0, spread: 0.0, outer: false }]);
        if shaped {
            // 工具栏分裂时底色改由 Goo 画，阴影仍要在底色下面。
            let under = ui.styled(skin.shadows(shadows));
            ui.leaf(under, 0);
        } else {
            skin = skin.shadows(shadows);
        }
    }
    if shaped {
        let fill = ui.styled(skin);
        ui.draw(fill, 2, move |d, w| Goo::new(d.bounds, 16.0, swell, split.as_ref()).paint_solid(w, bg));
    } else {
        skin = skin.fill(ui.ink(bg));
    }
    if hairline_width() > 0.0 {
        skin = skin.border(1.0, ui.ink(alpha_linear(sc.theme.input_bd, 0.85 * bg.a)));
    }
    let skin = ui.styled(skin);
    ui.leaf(skin, 1);
}

/// 内容排出来多大、在窗口的哪：框的尺寸动画追着它走
pub(super) fn box_probe(ui: &mut Pen, c: &ChatView, m: &Message) {
    let (natural, origin, resync) = (m.box_natural.clone(), m.box_origin.clone(), c.resync.clone());
    ui.spot(move |s| {
        origin.set((f32::from(s.at.left()), f32::from(s.at.top())));
        let v = (f32::from(s.rest.width), f32::from(s.rest.height));
        let moved = natural.replace(v) != v;
        if moved {
            resync.set(true);
        }
        moved
    });
}

/// 回复上方的说明（联网搜索的进展与结果、正在识别附件、文件存到哪了）：第一次出现时字自左向右升起，
/// 换成下一句时旧的飘走；“正在……”的时候字上反复扫过流光、地球图标轻轻呼吸。
/// 有联网搜索找到的网页时可以点开，下面列出那些网页（见 sources.rs）。
/// 出现、换成长短不同的一句、被拿掉时这一块的高度都平滑伸缩
pub(super) fn note(ui: &mut Pen, sc: &Scene, seat: &Seat, m: &Message, fg: Hsl) {
    // 提问上方只有群聊裁判的判定（谁没听到对方的话）
    if m.role == Role::User && m.heard.is_none() {
        return;
    }
    let (c, id, cid) = (sc.c, m.id, sc.c.id);
    let skin = if seat.sources.is_some() { &SOURCES_FOLD } else { &NOTE_FOLD };
    ui.fold(skin, 8, m.note.is_some(), |ui| {
        let Some((text, _)) = &m.note_last else { return;
        };
        // 进行中的说明：中文都以“正在”开头；英文表里进行中的说明一律以省略号结尾（见 i18n/en.rs）
        let busy = text.starts_with("正在") || text.ends_with('…');
        let hot = seat.sources.is_some() && c.hot == Some(Hot::Note(id));
        ui.node(&NOTE[usize::from(seat.sources.is_some())], 0, |ui| {
            if seat.sources.is_some() {
                ui.on_press(move |w, _| {
                    if let Some(c) = w.chat_by_id_mut(cid) {
                        c.toggle_sources(id);
                    }
                });
                ui.on_hover(move |w, _, on| {
                    if let Some(c) = w.chat_by_id_mut(cid) {
                        c.set_hot(Hot::Note(id), on);
                    }
                });
            }
            let icon = if m.heard.is_some() && m.sources.is_empty() {
                // 群聊裁判的判定：谁只感知到一部分、谁没感知到
                Icon::User
            } else if m.sources.is_empty() && !m.calls.is_empty() {
                Icon::File
            } else {
                Icon::Globe
            };
            ui.node(&APPEARS, 0, |ui| breathing(ui, &NOTE_ICON, icon, MUTED, sc.theme.muted, busy));
            ui.swap_in(&PLAIN, &NOTE_TEXT[usize::from(hot)], text, busy);
            if let Some(f) = seat.sources {
                ui.node(&APPEARS, 1, |ui| {
                    if icon_shown(Icon::ChevronRight) {
                        ui.icon_at(&NOTE_TURN, Icon::ChevronRight as u32, MUTED, 0.25 * f.k);
                    }
                });
            }
        });
        if let Some(f) = seat.sources {
            let w = sc.s.list_w.map_or(THINK_FALLBACK_W, |w| w * 0.88) - if sc.look.reply_box { 2.0 * BOX_PAD.0 } else { 0.0 };
            sources::list(ui, cid, sc.theme, m, f, w, fg, &c.time, sc.s.scale);
        }
    });
}

/// 回复底下本地工具的调用与用时（见 calls.rs）
pub(super) fn calls_strip(ui: &mut Pen, sc: &Scene, seat: &Seat, m: &Message, fg: Hsl, feed: &Rc<LoadFront>) {
    if m.role == Role::User || m.error || m.collapse.is_some() {
        return;
    }
    let c = sc.c;
    let w = sc.s.list_w.map_or(THINK_FALLBACK_W, |w| w * 0.88) - if sc.look.reply_box { 2.0 * BOX_PAD.0 } else { 0.0 };
    let st = calls::Strip {
        chat: c.id,
        theme: sc.theme,
        fg,
        fonts: &sc.fonts,
        w,
        now: crate::motion::spring::now(),
        time: &c.time,
        scale: sc.s.scale,
        gate: seat.gate,
        feed,
        folds: &seat.calls,
        hot: match c.hot {
            Some(Hot::Call(id, i)) if id == m.id => Some(i),
            _ => None,
        },
        viewing: sc.viewing.filter(|v| v.0 == m.id).map(|v| v.1),
        reveal: m.box_anim.is_some().then(|| m.box_reveal.clone()),
        foot: sc.agent && !m.text.is_empty(),
    };
    calls::strip(ui, &st, m);
}

/// 消息的文字
pub(super) fn body(ui: &mut Pen, sc: &Scene, seat: &Seat, m: &Message, fg: Hsl, feed: &Rc<LoadFront>) {
    let (c, s, look) = (sc.c, sc.s, &sc.look);
    let is_user = m.role == Role::User;
    let now = crate::motion::spring::now();
    // 最宽到所在的那一列：叶子报的最小内容宽度是最长的那个词（见 RiseText 的测量），按内容收缩的气泡、对话框遇到一长串
    // 没有断行处的字（网址、长串字母数字）会被撑得比列还宽、伸出对话框和窗口；夹住宽度后字按宽度从词中间折行
    if !is_user && m.text.is_empty() {
        // 等待首字：只占一行高度，首字到达时不必再撑开布局；不画任何等待动画，也不为它请求动画帧
        ui.leaf(&WAITING, 9);
        return;
    }
    let flash = m.flash.clone().filter(|f| f.running(now));
    let (think_flash, flash) = if m.flash_think { (flash, None) } else { (None, flash) };
    // 流式输出期间汇总已开始入场的字的范围，框按它拉伸
    let reveal = m.box_anim.is_some().then(|| m.box_reveal.clone());
    // 助手回复按 Markdown 显示（错误提示按原文）
    if let Some(md) = shown_md(m) {
        // 思考过程与正文同在框里（或同在页面上），颜色从同一处调出来，再退后一步
        let md_theme = if look.reply_box { &look.md } else { &look.page_md };
        let ink = mix(if look.reply_box { look.bot_fg } else { look.page_fg }, md_theme.muted, THINK_INK);
        // 回复对话框开着时思维链放在框里面，宽度要让出框的内边距
        let inner = |w: f32| w * 0.88 - if look.reply_box { 2.0 * BOX_PAD.0 } else { 0.0 };
        let thinks = Thinks {
            cards: &md.thinks,
            frames: &seat.thinks,
            theme: Theme { text: ink, ..*md_theme },
            ink,
            width: s.list_w.map_or(THINK_FALLBACK_W - if look.reply_box { 2.0 * BOX_PAD.0 } else { 0.0 }, inner),
            scale: s.scale,
            flash: think_flash.map(|f| (f, sc.theme.copied)),
            hot: match c.hot {
                Some(Hot::Think(id, k)) if id == m.id => Some(k),
                _ => None,
            },
        };
        let mut pen = Md {
            theme: md_theme,
            fonts: &sc.fonts,
            fg,
            now,
            time: &c.time,
            msg_id: m.id,
            chat: c.id,
            saves: &c.saves,
            caches: &md.caches,
            // 流式输出时接力入场；恢复的对话沿用原来的加载动画（设置里的“对话加载”不管它）
            cfg: if m.restored { CharRiseConfig::loading() } else { stream_rise() },
            loading: m.restored,
            hold: seat.gate.hold,
            delay: seat.gate.delay,
            frozen: m.finalized,
            replay: m.restored && m.finalized && seat.replay,
            measuring: seat.measuring,
            glide: s.smooth,
            front: feed,
            next_leaf: 0,
            bytes_before: 0,
            chain: Rc::new(Cell::new(f64::NEG_INFINITY)),
            scroll: s.scroll - seat.top,
            area: &c.seat,
            cull: s.cull,
            reveal,
            body: BODY,
            width: s.list_w.map_or(0.0, inner),
            flash: flash.map(|f| (f, sc.theme.copied)),
            wave: c.wave_on(m.id),
            unfold: false,
            thinks: Some(&thinks),
            next_think: 0,
            think_bytes: 0,
            sides: &md.sides,
        };
        // 对话框开关时正文宽度变了（内边距），已有的高度作废
        let key = (c.layout_gen, s.list_w.unwrap_or(0.0).to_bits() ^ u32::from(look.reply_box));
        // 有代码块、表格、分隔线、引用的回复整框铺满（见 wants_full_width）：正文也铺满，这些块才撑满框的内容宽度
        ui.node(&BODY_BOX[usize::from(wants_full_width(&md.doc))], 9, |ui| pen.doc(ui, &md.doc, &md.sizes, key));
        return;
    }
    // 流式回复：交付已到达全文，节奏完全交由 RiseText 连续 28ms stagger 调度，杜绝分批成团出现。
    // 打开对话时恢复的消息、刚发出的提问：加载动画，每个字原地由模糊到清晰淡入，自上而下扫过整段。
    // 完全滚出视口的行复位，重新露出时按滚动方向排期。
    // 定稿后文本不再变化，frozen 让测量直接复用缓存排版，不再每帧整段重新分行。
    // 恢复的对话沿用原来的加载动画；刚发出的提问用设置里的“对话加载”
    let cfg = if m.restored {
        CharRiseConfig::loading()
    } else if is_user {
        crate::theme::load_rise()
    } else {
        stream_rise()
    };
    let mut tint = flash.and_then(|f| {
        ui.again();
        let n = ordinals_in(&m.text, cfg.stagger_mode);
        let k = m.text.len() as f32 / n.max(1) as f32;
        f.tint(now, n, |i| i as f32 * k, sc.theme.copied, None)
    });
    if let Some(w) = c.wave_on(m.id) {
        ui.again();
        tint = Some(crate::view::chat::md_render::with_wave(tint, w));
    }
    let mut t = RiseText::new(m.text_now(), sc.fonts.ui.clone(), Px(BODY.0), Px(BODY.1), fg)
        .select_tint(tint)
        .with_config(cfg)
        .at_time(now)
        .with_cache(m.rise.clone())
        .hold(seat.gate.hold)
        .start_delay(seat.gate.delay)
        .frozen(m.finalized)
        .reveal(reveal);
    // 加载动画按行放行，整屏露出来的行统一排期（见 load_front.rs）
    if is_user || m.restored {
        t = t.feed(feed.clone() as Rc<dyn LoadFeed>);
    }
    ui.node(&BODY_BOX[0], 9, |ui| ui.prose(&PLAIN, 0, t, &c.time));
}

/// 多功能栏（见 msg_actions.rs）：区域在消息下方撑开（占布局，推开后面的消息），样子是从消息框里分裂出来的一颗水滴：
/// 拽着时它从消息底边鼓出来、与框融着，颈拉细断开后它落到停靠位置、横着流开成一排按钮（形状见 goo.rs，由消息框一起画）。
/// 点下一个按钮：别的淡掉，水滴缩到它身上，它的字换成“……中”扫过流光，过一会儿再执行、字换回原来的，停一下才收起（见 ChatView::press_action）。
/// 裁剪框顶边齐消息底边（小气泡从这里露出来），底边比区域多出 SLIDE_ROOM：回弹越过区域底边的那几 px 伸进消息间隙，不被切掉。
/// 裁剪框是叠在区域上的绝对定位层，不占布局
pub(super) fn toolbar(ui: &mut Pen, sc: &Scene, seat: &Seat, m: &Message, feed: &Rc<LoadFront>) {
    let (c, theme, page) = (sc.c, sc.theme, &sc.page);
    let (id, cid, is_user, now) = (m.id, c.id, m.role == Role::User, crate::motion::spring::now());
    let (area, st) = (seat.snapped.area, seat.bar);
    // 小气泡冒出一点就是实的（它是气泡的一部分），不跟着区域慢慢淡入
    let k = smootherstep((area / (BAR_H * 0.35)).min(1.0));
    // 重新加载（滚出视口复位后滚回来）：工具栏像正文的一行那样排进加载的波，到它时底板、亮条、按钮一起淡入、升起、由虚到实
    let at = m.toolbar_at.get();
    let enter = if at.is_nan() { Enter::HIDDEN } else if at == f64::NEG_INFINITY { Enter::DONE } else { Enter::at((now - at) as f32, &CharRiseConfig::loading()) };
    if at.is_finite() {
        if enter.done() {
            m.toolbar_at.set(f64::NEG_INFINITY);
        } else {
            ui.again();
        }
    }
    // 小气泡的底：页面自定义里给工具栏设了颜色（不透明度大于 0）或玻璃时用它；否则它就是从气泡里分出来的，
    // 取所在的消息框（提问 / 回复对话框）的颜色、透明度与材质。“和消息框同参数”开着时一直取消息框的。
    // 投影按页面自定义里的“玻璃投影”（默认没有：裁剪框切得掉投影的大半）
    let own = own_bar(sc);
    let (surface, base, shows) = if own {
        (Surface::Toolbar, alpha_linear(theme.toolbar, page.toolbar_alpha), true)
    } else if is_user {
        (Surface::User, sc.look.user_bg, sc.look.user_box)
    } else {
        (Surface::Reply, sc.look.bot_bg, sc.look.reply_box)
    };
    let glass = glass_of(&sc.look.glass, surface).filter(|_| shows).map(|g| g.tint(base).ink(fg_ink(theme, !own, is_user, &sc.look)).shadow(page.toolbar_shadow));
    let tint = (shows && glass.is_none() && base.a > 0.0).then_some(base);
    let region = ui.styled(block().w_full().fixed().h(area));
    let clip = block().pin(0.0, -BTN_PAD, ANY, -BTN_PAD).h(area + SLIDE_ROOM).hidden();
    // 有底的时候小气泡从气泡里分出来：整排收回到气泡的边上（没有底时往外挪出 BTN_PAD，首个按钮的字与消息的字对齐）
    let inset = if glass.is_some() || tint.is_some() { BTN_PAD } else { 0.0 };
    let mut bar = row().h(PILL_H).center().gap(page.toolbar_gap).round(ROUND).hazy();
    bar = if is_user { bar.pin(PILL_TOP, inset, ANY, ANY) } else { bar.pin(PILL_TOP, ANY, ANY, inset) };
    if inset > 0.0 {
        bar = bar.pad_xy(3.0, 0.0);
    }
    let bar = ui.styled(bar);
    let live_bar = c.chrome && c.actions.live(id);
    let enabled = MsgAction::ALL.map(|a| c.action_enabled(seat.i, a));
    let (speaking, paused) = (c.speaking == Some(id), c.read_paused == Some(id));
    // 点下的按钮往锚定那头挪多远：按上一次摆放记下的整排与它的框算（排版点下后不变，第一帧还没记下时刚起步、挪 0）
    if st.press.is_none() {
        m.bar_spot.pressed.set(None);
    }
    let reach = match (m.bar_spot.bar.get(), m.bar_spot.pressed.get()) {
        (Some(b), Some(p)) if st.press.is_some() => glide_to(b, p, is_user),
        _ => 0.0,
    };
    // 结束阅读只在用得上时出现；继续生成只在回复上有（不是最后一条时灰着，同别的点不了的按钮）
    let pressed = st.press.map(|(a, _)| a);
    let shown: SmallVec<[MsgAction; 10]> = MsgAction::ALL
        .into_iter()
        .zip(enabled)
        .filter(|&(a, on)| match a {
            MsgAction::End => on || pressed == Some(a),
            MsgAction::Continue => m.role == Role::Assistant,
            _ => true,
        })
        .map(|(a, _)| a)
        .collect();
    // 一排按钮的底：取消息框的样子时由框一起画（见 goo.rs）；工具栏有自己的样子时，流开到与气泡分开以后由这里画
    // （之前那颗水滴还是框的），颜色、透明度从框的渐渐过渡到工具栏的；消息框关掉了的话一直由这里画、一直是工具栏的样子
    let boxed = if is_user { sc.look.user_box } else { sc.look.reply_box };
    let from = if is_user {
        (glass_of(&sc.look.glass, Surface::User).map(|g| g.tint(sc.look.user_bg).ink(sc.look.user_fg).dark(sc.look.user_dark).shadow(0.6)), sc.look.user_bg)
    } else {
        (glass_of(&sc.look.glass, Surface::Reply).map(|g| g.tint(sc.look.bot_bg).ink(sc.look.bot_fg).dark(sc.look.bot_dark).shadow(0.6)), sc.look.bot_bg)
    };
    let from = (from.0, (from.0.is_none() && from.1.a > 0.0).then_some(from.1));
    let fill = (own && (glass.is_some() || tint.is_some()) && (!boxed || handed_over(&st))).then(|| BarFill {
        glass,
        tint,
        // 消息框关掉了：没有可以借的玻璃，一直是工具栏自己的样子
        from: if boxed { from } else { (None, None) },
        mix: if boxed { tint_mix(&st) } else { 1.0 },
        st,
        user: is_user,
        spot: m.bar_spot.clone(),
    });
    let lift = st.offset + TOOLBAR_RISE * (1.0 - enter.e);
    // 流开会略冲过整宽再收回（大于 1 时也在动）；颜色比形状落定得晚，它走完之前也要接着画，否则停在半路、下次重画时一下跳过去
    if st.spread > 0.0 && st.spread != 1.0 || st.press.is_some_and(|p| p.1 < 1.0) || st.fuse > 0.0 && st.fuse < 1.0 || st.tint > 0.0 && st.tint < 1.0 {
        ui.again();
    }
    ui.node(region, 0, |ui| {
        let contents = |ui: &mut Pen| {
            ui.opacity(k * enter.o);
            ui.node(bar, 0, |ui| {
                ui.shift(0.0, lift);
                // 摆好之后记下不含竖直滑动的框：消息框按它画水滴
                let spot = m.bar_spot.clone();
                ui.spot(move |s| {
                    spot.bar.set(Some(Rect::new(Point::new(s.at.x, s.at.y - Px(lift)), s.at.size())));
                    false
                });
                let haze = TOOLBAR_BLUR * (1.0 - enter.e);
                if haze > 0.05 {
                    ui.haze(haze);
                }
                // 移开一个按钮时不放下：按钮之间有空隙，光标划过空隙的那一帧放下的话亮条就往回淡了。离开整个工具栏才放下
                ui.on_hover(move |w, _, on| {
                    if let Some(c) = w.chat_by_id_mut(cid).filter(|c| !on && c.action_hover.is_some_and(|h| h.0 == id)) {
                        c.action_hover = None;
                    }
                });
                if let Some(fill) = fill {
                    ui.draw(&COVER, 0, move |d, w| fill.paint(w, d.bounds, lift));
                }
                // 亮条随展开渐显。按下按钮后保留这条的退场，和按钮自己的执行动画接上。
                if page.bright_bar {
                    const PRESS_FADE: f32 = 0.075;
                    let ready = smootherstep((st.spread - 0.25) / 0.65);
                    let release = st.press.map_or(1.0, |(_, p)| 1.0 - smootherstep(p * PRESS_HOLD / PRESS_FADE));
                    let (color, glass) = (alpha_linear(theme.toolbar_bar, theme.toolbar_bar.a * page.toolbar_bar_alpha), bar_glass());
                    let rest = Rest { home: true, drawer: true, soft_entry: true, ..Rest::default() };
                    ui.bar_drawn(&COVER, rest, move |d, w| {
                        paint_bright_rect(w, d.bounds, d.radius, color, d.alpha * ready * release, glass)
                    });
                }
                let n = shown.len().max(1) as f32;
                for (j, &a) in shown.iter().enumerate() {
                    let on = enabled[a as usize];
                    let live = on && live_bar;
                    let me = st.press.filter(|p| p.0 == a);
                    // 删除一直是红字：只在悬停时变红的话，点下后悬停清掉、字退回普通的颜色，换成“删除中…”时也成了换色、看不到换字
                    let tone = if !on && me.is_none() {
                        2
                    } else if a == MsgAction::Delete {
                        1
                    } else {
                        0
                    };
                    // 进行中是“……中”；做完了（过了 PRESS_HOLD）换回点下前的字，同“测试中… → 测试”
                    let busy = me.is_some_and(|p| p.1 < 1.0);
                    let label = match (a, me) {
                        (_, Some(_)) => st.words[usize::from(!busy)],
                        (MsgAction::Speak, None) if speaking => tr("停止"),
                        (MsgAction::Speak, None) if paused => tr("继续朗读"),
                        (MsgAction::Hide, None) if m.ghost => tr("取消隐藏"),
                        (_, None) => a.label(),
                    };
                    // 横着展开时离锚定的那头近的先出来，从那头滑出半个身位；点下别的按钮时很快淡掉、糊掉（点下的那个要从它们上面滑过去）。
                    // 点下的那个跟着底滑到锚定那头，收起时也就按那头的次序最后淡掉
                    let glided = me.map_or(0.0, |p| glide(p.1, false));
                    let order = (if is_user { n - 1.0 - j as f32 } else { j as f32 }) * (1.0 - glided);
                    // 第 order 个在流开到 (order+0.3)/(n+0.7) 时开始出来、走 1.4/(n+0.7)：最远的那个正好在整宽时出齐
                    // （以前按 n 分，流开到整宽时最远的那个才出来一半，一直是半透明的）
                    let out = smootherstep(((st.spread * (n + 0.7) - order - 0.3) / 1.4).clamp(0.0, 1.0));
                    // 点下的那个收起时：底已经收在它身上，缩回一颗水滴的整段里慢慢淡掉、退回锚定那头，不在最后几帧才一下没了
                    let out = if me.is_some() { smootherstep(((st.spread - 0.05) / 0.6).clamp(0.0, 1.0)) } else { out };
                    let gone = st.press.filter(|p| p.0 != a).map_or(0.0, |p| smootherstep((p.1 / 0.3).min(1.0)));
                    let o = out * (1.0 - gone);
                    let dx = (1.0 - out) * ACTION_SLIDE * if is_user { 1.0 } else { -1.0 } + reach * glided;
                    ui.node(&ACTION[usize::from(live)], a as u64, |ui| {
                        if o < 1.0 {
                            ui.opacity(o);
                            ui.haze(ACTION_HAZE * (1.0 - o));
                        }
                        if dx != 0.0 {
                            ui.shift(dx, 0.0);
                        }
                        // 记下没挪时的框：底按它与滑了几成自己算（见 goo::drop_shape），与这里的挪动同一条曲线
                        if me.is_some() {
                            let spot = m.bar_spot.clone();
                            ui.spot(move |s| {
                                spot.pressed.set(Some(Rect::new(Point::new(s.at.x - Px(dx), s.at.y), s.at.size())));
                                false
                            });
                        }
                        if live {
                            if pressed.is_none() {
                                ui.cell(ACTION_H * 0.5);
                            }
                            ui.on_hover(move |w, _, on| {
                                if let Some(c) = w.chat_by_id_mut(cid).filter(|c| on && c.action_hover != Some((id, a))) {
                                    c.action_hover = Some((id, a));
                                }
                            });
                            let words = [busy_label(a, speaking, m.ghost), label];
                            ui.on_press(move |w, fx| {
                                if let Some(c) = w.chat_by_id_mut(cid) {
                                    c.action_hover = None;
                                    c.press_action(id, a, words, fx);
                                }
                            });
                        }
                        // 悬停变色渐变过去；朗读 ↔ 停止、点下后换成“……中”、做完换回时旧字飘走、新字升起，“……中”上扫过流光。
                        ui.swap_locked(&ACTION_LABEL, action_text(page.toolbar_text, tone), label, busy);
                    });
                }
            });
        };
        let width = c.shared.viewport.get().0;
        if crate::MOBILE || (width > 0.0 && width < 400.0) {
            let scroller = ToolbarScroll {
                spot: m.bar_spot.clone(),
                inset,
                direction: if is_user { -1.0 } else { 1.0 },
                room: Cell::new(0.0),
                live: live_bar && st.spread >= 0.9,
                // 收回或执行按钮时，沿原来的展开/收拢进度退回消息的一端。
                fraction: st.press.map_or(st.spread.clamp(0.0, 1.0), |(_, t)| 1.0 - glide(t, false)),
            };
            let clip = ui.styled(clip.scrolls());
            ui.scroller(clip, 0, Rc::new(scroller), contents);
        } else {
            let clip = ui.styled(clip);
            ui.node(clip, 0, contents);
        }
        // 还没轮到：露出来了才登记（看不见的不登记，滚到了再出来），按它在阅读顺序里的位置开始
        if at.is_nan() && !seat.gate.hold {
            ui.node(&STARTER, 1, |ui| cue(ui, feed, &m.toolbar_at, TOOLBAR_CHARS, None));
        }
    });
}

struct ToolbarScroll {
    spot: Rc<crate::text::message::BarSpot>,
    inset: f32,
    direction: f32,
    room: Cell<f32>,
    live: bool,
    fraction: f32,
}

impl Scroller for ToolbarScroll {
    fn measured(&self, view: Rect<Px>, content: f32) {
        let room = (content + self.inset - f32::from(view.width)).max(0.0);
        self.room.set(room);
        self.spot.scroll.set(self.spot.scroll.get().min(room));
    }

    fn step(&self, _: std::time::Instant, scale: f32) -> (f32, bool) {
        (snap_px(self.direction * self.spot.scroll.get() * self.fraction, scale), false)
    }

    fn wheel(&self, e: &WheelInput) -> bool {
        let delta = e.delta.in_px(Px(LINE_HEIGHT));
        let x = f32::from(delta.x) + if e.mods.shift { f32::from(delta.y) } else { 0.0 };
        if !self.live || self.room.get() == 0.0 || x == 0.0 {
            return false;
        }
        self.spot.scroll.set((self.spot.scroll.get() - x * self.direction).clamp(0.0, self.room.get()));
        true
    }

    fn sideways(&self) -> bool {
        true
    }
}

/// 点下后按钮上的字
fn busy_label(a: MsgAction, speaking: bool, ghost: bool) -> &'static str {
    match a {
        MsgAction::Continue => tr("继续生成中…"),
        MsgAction::Hide if ghost => tr("取消中…"),
        MsgAction::Hide => tr("隐藏中…"),
        MsgAction::Copy => tr("复制中…"),
        MsgAction::Select => tr("选取中…"),
        MsgAction::Edit => tr("编辑中…"),
        MsgAction::Retry => tr("重试中…"),
        MsgAction::Branch => tr("分支中…"),
        MsgAction::Speak if speaking => tr("停止中…"),
        MsgAction::Speak => tr("朗读中…"),
        MsgAction::Delete => tr("删除中…"),
        MsgAction::End => tr("结束中…"),
    }
}

/// 消息有没有拽出工具栏、水滴归不归消息框画（见 goo.rs）：工具栏区域露出来了才有
pub(super) fn split_of(sc: &Scene, seat: &Seat, m: &Message, user: bool) -> Option<Split> {
    (seat.snapped.area > 0.05).then(|| Split { spot: m.bar_spot.clone(), st: seat.bar, user, pill: !own_bar(sc) })
}

/// 页面自定义里给工具栏设了自己的颜色（不透明度大于 0）或玻璃；否则它取所在消息框的样子
fn own_bar(sc: &Scene) -> bool {
    !sc.page.toolbar_match_box && (sc.page.toolbar_alpha > 0.0 || glass_of(&sc.look.glass, Surface::Toolbar).is_some())
}

/// 两头都是同一种材质的玻璃时，浓度、透明度、投影这些从气泡的玻璃往工具栏的只走这么几成：大半还是气泡那块玻璃的质感
/// （液态玻璃的工具栏自己多半没有着色，全换过去就只剩一圈倒角，几乎看不见）。颜色照旧整个换成工具栏自己的配色
const GLASS_KEEP: f32 = 0.3;

/// 工具栏自己画的一排按钮的底（有自己的样子时）：形状与消息框画的水滴同一个（见 goo::drop_shape），交接时不跳；
/// 样子从消息框的（from）按 mix 过渡到工具栏的：同一种材质的玻璃插值玻璃的参数，两头实色在 OKLab 里插值成一块，
/// 否则两层按覆盖补足地交叉淡变（中途不比两头更透）
#[derive(Clone)]
struct BarFill {
    glass: Option<crate::gpu::GlassLook>,
    tint: Option<Hsl>,
    from: (Option<crate::gpu::GlassLook>, Option<Hsl>),
    mix: f32,
    st: crate::view::chat::msg_actions::RevealState,
    user: bool,
    spot: Rc<crate::text::message::BarSpot>,
}

impl BarFill {
    /// b 是整排按钮此刻的框（含竖直滑动 lift）
    fn paint(&self, w: &mut Pane, b: Rect<Px>, lift: f32) {
        let bar = Rect::new(Point::new(b.x, b.y - Px(lift)), b.size());
        // 点下的按钮是同一次摆放时记下的：滚动时整块平移着画的话一起挪过去
        let off = self.spot.bar.get().map_or(Point::default(), |r| Point::new(bar.x - r.x, bar.y - r.y));
        let (drop, _) = drop_shape(None, bar, self.spot.pressed.get().map(|p| p + off), &self.st, self.user);
        let (rect, radius) = drop.parts();
        let paint = |w: &mut Pane, glass: Option<crate::gpu::GlassLook>, tint: Option<Hsl>| {
            if let Some(g) = glass {
                paint_glass_fill(w, g, rect, radius);
            } else if let Some(c) = tint {
                w.draw_slab(Slab::new(rect).fill(c).radii(Radii::all(Px(radius))));
            }
        };
        let m = self.mix;
        match (self.from, (self.glass, self.tint)) {
            // 同一种材质的玻璃：质感只走 GLASS_KEEP（见 GlassLook::toward），颜色整个换成工具栏的配色，只画一块
            ((Some(a), _), (Some(b), _)) if a.same_material(&b) => paint_glass_fill(w, a.toward(&b, m * GLASS_KEEP).hue_toward(&b, m), rect, radius),
            _ if m >= 1.0 => paint(w, self.glass, self.tint),
            _ if m <= 0.0 => paint(w, self.from.0, self.from.1),
            // 两头实色：在 OKLab 里按预乘的透明度插值成一块，中途不发灰、不发暗
            ((None, Some(a)), (None, Some(b))) => paint(w, None, Some(mix_oklab(a, b, m))),
            // 一头玻璃一头实色、两种材质的玻璃：两层叠着淡变。各按 1−m、m 叠的话中途盖得比两头都少（透出底下、暗一下），
            // 底下那层按 (1−m)/(1−m·上层的覆盖) 补足，合起来正好是两头按 m 插值
            _ => {
                let cover = self.glass.map_or(self.tint.map_or(0.0, |c| c.a), |g| g.cover());
                let under = ((1.0 - m) / (1.0 - m * cover).max(1e-3)).min(1.0);
                w.with_opacity(under, |w| paint(w, self.from.0, self.from.1));
                w.with_opacity(m, |w| paint(w, self.glass, self.tint));
            }
        }
    }
}

/// 工具栏按钮的字样：平时、红的、不能点的。字号是页面自定义里的，没几种
pub(super) fn action_text(size: f32, tone: usize) -> &'static Type {
    thread_local! {
        static MADE: RefCell<Vec<(u32, &'static [Type; 3])>> = const { RefCell::new(Vec::new()) };
    }
    MADE.with_borrow_mut(|made| {
        let key = size.to_bits();
        let set = made.iter().find(|x| x.0 == key).map(|x| x.1).unwrap_or_else(|| {
            let t = ty(size, HEAD).line((size * 1.28).round()).single();
            let set: &'static [Type; 3] = Box::leak(Box::new([t, t.ink(DANGER), t.ink(MUTED_FAINT)]));
            made.push((key, set));
            set
        });
        &set[tone]
    })
}

/// 消息带的附件（提问上的在气泡上方，回复上的在下方）：图片、视频画成缩略图（视频是首帧），解好了由虚到实地显出来，
/// 点一下图片放大看、视频交给系统的播放器；别的文件画成卡片（种类的方块、文件名、大小），文字、PDF 点开能看（见 attach_card.rs）。
/// AI 生成的图片、视频另外画在回复下方（见 media_gen.rs）
pub(super) fn attachments(ui: &mut Pen, sc: &Scene, m: &Message) {
    let is_media = |a: &Attachment| matches!(a.kind, AttachKind::Image | AttachKind::Video);
    let mine = || m.attachments.iter().enumerate().filter(|(_, a)| a.gen.is_empty());
    if mine().next().is_none() {
        return;
    }
    let (c, theme, id, cid, is_user) = (sc.c, sc.theme, m.id, sc.c.id, m.role == Role::User);
    let now = crate::motion::spring::now();
    let media_n = mine().filter(|(_, a)| is_media(a)).count();
    // 一张图大一些，几张并排时小一些；窄窗口里按列宽收
    let edge = (if media_n == 1 { 240.0_f32 } else { 150.0 }).min(sc.s.list_w.map_or(240.0, |w| w * 0.42)).max(72.0);
    let side = usize::from(is_user);
    ui.node(&ATTACHED[side], 20 + side as u64, |ui| {
        // 先图片、视频，再别的文件，接着错开入场
        let mut j = 0;
        for media in [true, false] {
            if !mine().any(|(_, a)| is_media(a) == media) {
                continue;
            }
            ui.node(&ATTACH_ROW[side], u64::from(media), |ui| {
                for (k, a) in mine().filter(|(_, a)| is_media(a) == media) {
                    // 第 j 个附件此刻的（往下的位移, 不透明度）
                    let (dy, o) = match m.attach_in {
                        Some(t) if t.is_nan() => (ATTACH_IN_RISE, 0.0),
                        Some(t) => {
                            let x = ((now - t) as f32 - ATTACH_IN_STAGGER * j as f32) / ATTACH_IN_SEC;
                            let p = DRAWER_EASE.eval(x.clamp(0.0, 1.0));
                            if p < 1.0 {
                                ui.again();
                            }
                            (ATTACH_IN_RISE * (1.0 - p), p)
                        }
                        None => (0.0, 1.0),
                    };
                    j += 1;
                    let opens = !matches!(a.kind, AttachKind::File) || crate::data::outfile::web_viewable(&a.name);
                    ui.node(&ATTACH[usize::from(opens)], k as u64, |ui| {
                        ui.shift(0.0, dy);
                        ui.opacity(o);
                        if opens {
                            ui.on_press(move |w, fx| {
                                if let Some(c) = w.chat_by_id_mut(cid) {
                                    c.open_media(id, k, fx);
                                }
                            });
                        }
                        let thumb = c.media.thumbs.get(&a.path, a.kind);
                        if media {
                            let (w, h) = attach_card::media_size(&thumb, edge);
                            attach_card::tile(ui, theme, a, thumb, (w, h, 14.0), Some(&c.time));
                        } else {
                            attach_card::write(ui, theme, a, thumb, false, Some(&c.time), |_| {});
                        }
                    });
                }
            });
        }
    });
}
