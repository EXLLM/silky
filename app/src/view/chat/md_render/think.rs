//! 思考块：外框、左边的竖线与尖端、标题。

use std::rc::Rc;

use silky_flat::rise::{CharRiseConfig, Reveal};
use silky_flat::*;
use silky_flat::{block, col, ANY};

use crate::i18n::{tr, trf};
use crate::text::markdown::Block;
use crate::text::message::{ThinkCard, ThinkFrame};
use crate::util::{alpha_linear, mix, snap_px};
use crate::view::chat::md_motion::*;
use crate::view::chat::render::Hot;
use crate::view::widgets::icons::{icon_shown, Icon};

use super::*;

impl Md<'_> {
    /// 思考过程：回复框最上面、正文之前的一段小字。标题行（星、状态、用时、箭头）下面从星垂下一条细线，
    /// 字缩进排在线的右边，比正文小一号、颜色退后一步：一眼分得出哪段是想的、哪段是答的。
    /// - 思考途中只露出最后几行，新字把旧字往上推，旧字在上缘化开；细线的末端亮着一截强调色，是笔尖
    /// - 写完后自动收起（思考途中手动展开过的不收），状态换成“已思考”时那几个字由虚到实地换上
    /// - 展开：字像打开对话时那样重新入场，与加载同一道按阅读顺序的波（见 load_front.rs），露出的高度跟着已开始的字往下长，
    ///   与回复框跟着输出的字拉伸是同一个办法；收起：露出的高度沿曲线收回标题行，字由实到虚、淡出、往上收，下缘是软的
    /// - 打开对话时标题行随加载的波一起由虚到实地出现
    ///
    /// 内容按展开时的宽度排版。一条回复里可以想好几段：每段各是一张，排在原文里它开始的地方
    pub(super) fn think(&mut self, ui: &mut Pen, key: u64, t: &Thinks, blocks: &[Block], thinking: bool) {
        let idx = self.next_think;
        self.next_think += 1;
        let (card, f) = (&t.cards[idx], t.frames[idx]);
        // 叶子序号、思考过程的字节数从正文那边接过来，写完交回去
        let mut me = Md {
            theme: &t.theme,
            fg: t.ink,
            // 按展开的波入场过的字，波停了也接着用展开的那份配置和时刻（见 ThinkFrame::unfolded）
            cfg: if f.unfolded { unfold_rise() } else { self.cfg },
            replay: false,
            bytes_before: self.think_bytes,
            reveal: Some(card.reveal.clone()),
            body: THINK_BODY,
            width: t.width - THINK_INDENT,
            flash: t.flash.clone(),
            unfold: f.unfolded,
            thinks: None,
            ..self.clone()
        };
        let body_h = snap_px(f.body, t.scale);
        let gap = THINK_GAP + THINK_OPEN_GAP * (body_h / 40.0).min(1.0);
        card.note_height(THINK_HEAD_H + THINK_HEAD_GAP + body_h + gap);
        // 与正文排在同一列里，块间距已经有一份
        let frame = ui.styled(block().fixed().w(t.width).margin_b((gap - BLOCK_GAP).max(0.0)));
        ui.node(frame, key, |ui| {
            ui.opacity(f.appear);
            me.think_head(ui, t, card, &f, idx, thinking, self.reveal.clone());
            let pane = ui.styled(block().fixed().w_full().h(body_h).hidden());
            ui.node(pane, 1, |ui| {
                // 上缘：思考途中溢出多少淡多少。下缘：写着、展开着时新字从这里淡入；收起时整段从这里化开
                let fade = (-f.offset).clamp(0.0, THINK_FADE);
                let entering = f.live.max(if f.waving { 1.0 } else { 0.0 });
                let bottom = (THINK_FADE_B * entering).max(FOLD_FEATHER * (f.fold * 3.0).min(1.0)).min(body_h * 0.6);
                if fade > 0.0 || bottom > 0.0 {
                    ui.veil(fade, bottom);
                }
                let content = ui.styled(THINK_BOX.w(t.width - THINK_INDENT));
                ui.node(content, 0, |ui| {
                    ui.shift(0.0, f.offset - FOLD_LIFT * f.fold);
                    if f.fold > 0.0 {
                        ui.opacity((1.0 - f.fold).powf(FOLD_FADE));
                        ui.haze((FOLD_BLUR * f.fold).max(crate::view::widgets::blur::text_sigma().unwrap_or(0.0)));
                    }
                    let probe = card.content.clone();
                    ui.spot(move |s| {
                        probe.set((f32::from(s.at.top()), f32::from(s.at.height)));
                        false
                    });
                    me.rail(ui, t.scale);
                    if f.rows {
                        let ink = me.fg;
                        me.blocks(ui, blocks, ink, 0);
                    } else {
                        // 收好了不排版，叶子序号照样往后数：后面的叶子接着数
                        me.skip(blocks);
                    }
                });
                me.tip(ui, t.scale, f.live, body_h);
            });
        });
        self.next_leaf = me.next_leaf;
        self.think_bytes = me.bytes_before;
    }

    /// 细线落在星的正下方，到最后一行字为止，末端渐隐
    pub(super) fn rail(&self, ui: &mut Pen, scale: f32) {
        let ink = self.fg;
        let lit = ui.ink(alpha_linear(ink, ink.a * RAIL_INK));
        let clear = ui.ink(alpha_linear(ink, 0.0));
        let x = snap_px(THINK_STAR * 0.5 - 0.5, scale);
        let rail = ui.styled(col().pin(RAIL_TOP, ANY, THINK_PAD_B, x - THINK_INDENT).w(1.0));
        let body = ui.styled(block().grow().min_h(0.0).fill(lit));
        let tail = ui.styled(block().h(RAIL_TAIL).min_h(0.0).gradient(180.0, lit, clear));
        ui.node(rail, u64::MAX, |ui| {
            ui.leaf(body, 0);
            ui.leaf(tail, 1);
        });
    }

    /// 笔尖：思考途中细线末端的一截强调色，跟着新字往下走
    pub(super) fn tip(&self, ui: &mut Pen, scale: f32, live: f32, body_h: f32) {
        if live <= 0.0 || body_h <= 0.0 {
            return;
        }
        let accent = self.theme.accent;
        let x = snap_px(THINK_STAR * 0.5 - 0.5, scale);
        let s = ui.styled(block().pin(ANY, ANY, THINK_PAD_B, x).w(1.0).h(TIP_LEN.min(body_h)));
        ui.draw(s, 1, move |d, w| {
            let halo = Shade {
                color: alpha_linear(accent, accent.a * 0.45 * live),
                dx: Px(0.0),
                dy: Px(0.0),
                blur: Px(TIP_GLOW),
                spread: Px(0.0),
            };
            w.draw_shades(d.bounds, Radii::all(Px(0.0)), &[halo]);
            let lit = alpha_linear(accent, accent.a * live);
            w.draw_slab(Slab::new(d.bounds).fill(Fill::linear(180.0, [(alpha_linear(accent, 0.0), 0.0), (lit, 1.0)])));
        });
    }

    /// 思考过程的标题行：打开对话时随加载的波入场（流式输出的回复一开始就在），状态换成“已思考”时文字再由虚到实地换上
    #[allow(clippy::too_many_arguments)]
    pub(super) fn think_head(&self, ui: &mut Pen, t: &Thinks, card: &ThinkCard, f: &ThinkFrame, idx: usize, thinking: bool, outer: Option<Rc<Reveal>>) {
        let load = CharRiseConfig::loading();
        let at = card.head_at.get();
        let (head, label) = if at.is_nan() {
            (Enter::HIDDEN, Enter::HIDDEN)
        } else {
            (Enter::at((self.now - at) as f32, &load), Enter::at((self.now - at.max(f.label_at)) as f32, &load))
        };
        if !at.is_nan() && !(head.done() && label.done()) {
            ui.again();
        }
        // 还没轮到：露出来了就与正文的行一样排进加载的波（见 load_front.rs），按它在阅读顺序里的位置开始；
        // 看不见的不登记，滚到了再出来，不在视口外悄悄放完
        if at.is_nan() && !self.hold {
            crate::view::chat::load_front::cue(ui, self.front, &card.head_at, HEAD_CHARS, Some(THINK_HEAD_H));
        }
        // 回复框跟着这一张此刻的高度走：思考过程夹在正文中间、排在最后时，框也要为它让出位置
        if let Some(r) = outer.filter(|_| head.o > 0.0) {
            ui.draw(&COVER, 2, move |d, _| r.note(f32::from(d.bounds.right()), f32::from(d.bounds.bottom())));
        }
        let ink = mix(self.fg, self.theme.muted, 0.55);
        let lit = self.theme.accent;
        let hot = t.hot == Some(idx);
        let rise = load.rise_em * 12.5;
        let (id, cid) = (self.msg_id, self.chat);
        let (ink_i, lit_i, time_i) = (ui.ink(ink), ui.ink(lit), ui.ink(if hot { lit } else { ink }));
        ui.node(&THINK_HEAD, 0, |ui| {
            ui.shift(0.0, rise * (1.0 - head.e));
            ui.opacity(head.o);
            ui.on_press(move |w, _| {
                if let Some(c) = w.chat_by_id_mut(cid) {
                    c.toggle_think(id, idx);
                }
            });
            ui.on_hover(move |w, _, on| {
                if let Some(c) = w.chat_by_id_mut(cid) {
                    c.set_hot(Hot::Think(id, idx), on);
                }
            });
            if icon_shown(Icon::Spark) {
                let turns = if thinking { (self.now * 0.3).fract() as f32 } else { 0.0 };
                ui.icon_at(&STAR, Icon::Spark as u32, if thinking { lit_i } else { ink_i }, turns);
            }
            // 入场升起的位移不取整：框与字一起连续地升，收尾不一格格跳
            ui.node(&THINK_WORDS, 1, |ui| {
                ui.shift(0.0, rise * (1.0 - label.e));
                ui.opacity(label.o);
                if !label.done() {
                    ui.haze(label.sigma(HEAD_BLUR));
                }
                if thinking {
                    let text = tr("正在思考");
                    let n = text.chars().count() as f64;
                    // 一道光波自左向右扫过这几个字
                    let at = (self.now / SHIMMER_SEC).fract() * (n + SHIMMER_PAD * 2.0) - SHIMMER_PAD;
                    ui.node(&LETTERS, 0, |ui| {
                        let mut buf = [0u8; 4];
                        for (i, c) in text.chars().enumerate() {
                            let d = (i as f64 - at) as f32 / 1.6;
                            // 分几十档：颜色编号不逐帧新添
                            let k = ((-d * d).exp() * 63.0).round() / 63.0;
                            let ink = ui.ink(mix(ink, lit, k));
                            ui.node(&PLAIN, i as u64, |ui| ui.text_ink(&PLAIN, &THINK_TEXT, c.encode_utf8(&mut buf), ink));
                        }
                    });
                } else {
                    let ink = ui.ink(mix(ink, self.theme.text, 0.35));
                    ui.text_ink(&PLAIN, &THINK_TEXT, if f.secs.is_some() { tr("已思考") } else { tr("思考过程") }, ink);
                }
                // 用时同设置里“测试”的那一套：想着时扫着流光、一秒一秒往上数，换字时旧的飘走、新的升起，宽度跟着平滑变
                if let Some(s) = f.secs.map(|s| s.ceil() as u32) {
                    let time = if s < 60 { trf("{} 秒", &[&s]) } else { trf("{} 分 {} 秒", &[&(s / 60), &(s % 60)]) };
                    ui.node(&THINK_TIME, 2, |ui| ui.swap_ink(&PLAIN, &THINK_TEXT, &time, time_i, thinking));
                }
            });
            if icon_shown(Icon::ChevronRight) {
                ui.icon_at(&TURN, Icon::ChevronRight as u32, ink_i, 0.25 * f.k);
            }
        });
    }
}
