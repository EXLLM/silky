//! 叶子：逐字入场的一段字与它的富文本各段；代码块的头。

use std::rc::Rc;

use silky_flat::rise::{ordinals_in, RiseText};
use silky_flat::*;

use crate::text::markdown::{style, Leaf};
use crate::util::{alpha_linear, mix};
use crate::view::chat::md_motion::*;
use crate::view::widgets::motion::{save_button, SaveSlot};

use super::*;

impl Md<'_> {
    /// 代码块的头一行：左边是文件名（没写文件名时是语言，太长时截掉），右边是“预览”（网页、SVG、PDF、图片才有）与“下载”。
    /// 文件名、要不要先解 base64 按信息串取（见 outfile::code_file）。
    /// 按钮的点按区比这一行高，伸进代码块的上内边距里：手指点得中，又不把代码往下推。
    /// 点下去按钮上的字和图标跟着状态走（下载：“保存中…”扫着流光、箭头一遍遍落进托盘，存好了画出对勾；
    /// 预览：“打开中…”、箭头一遍遍从框里探出去，打开了画出对勾），过一会儿换回来
    pub(super) fn code_head(&self, ui: &mut Pen, lang: &Str, from: usize) {
        use crate::data::outfile::{code_file, preview_of, Preview};
        let l = self.enter(ui, from..from + 1, LABEL_DELAY);
        let file = code_file(lang);
        let (id, cid) = (self.msg_id, self.chat);
        let muted = ui.ink(self.theme.muted);
        // 网页、PDF 交给浏览器（手机上交不出去，不给这个按钮）；base64 的图片在应用里看
        let preview = preview_of(&file).filter(|p| *p == Preview::Image || !crate::MOBILE);
        ui.node(&CODE_HEAD, 2, |ui| {
            ui.shift(-LABEL_SHIFT * (1.0 - l.e), 0.0);
            ui.opacity(l.o);
            ui.node(&CODE_LABEL, 0, |ui| ui.text_ink(&PLAIN, &CODE_NAME, &file.label, muted));
            // 右边伸进代码块的内边距，字与代码的右缘对齐
            ui.node(&CODE_BUTTONS, 1, |ui| {
                if preview.is_some() {
                    ui.node(&CODE_BUTTON, 0, |ui| {
                        if l.visible() {
                            ui.on_press(move |w, fx| {
                                if let Some(c) = w.chat_by_id_mut(cid) {
                                    c.preview_block(id, from, fx);
                                }
                            });
                        }
                        save_button(ui, SaveSlot::Preview(id, from), self.saves.state(SaveSlot::Preview(id, from)), self.theme, self.theme.muted);
                    });
                }
                ui.node(&CODE_BUTTON, 1, |ui| {
                    if l.visible() {
                        ui.on_press(move |w, fx| {
                            if let Some(c) = w.chat_by_id_mut(cid) {
                                c.save_block(id, from, fx);
                            }
                        });
                    }
                    save_button(ui, SaveSlot::Code(id, from), self.saves.state(SaveSlot::Code(id, from)), self.theme, self.theme.muted);
                });
            });
        });
    }

    /// 一片叶子：动画状态取文档顺序上的第 i 个缓存，行内样式（粗体、斜体、行内代码、链接、删除线）是各段 RunStyle
    #[allow(clippy::too_many_arguments)]
    pub(super) fn leaf(&mut self, ui: &mut Pen, key: u64, leaf: &Leaf, (size, lh): (f32, f32), weight: Weight, color: Hsl, kind: Kind) {
        let code_block = kind == Kind::Code;
        let i = self.next_leaf;
        self.next_leaf += 1;
        let before = self.bytes_before;
        self.bytes_before += leaf.text.len();
        let base = if code_block {
            self.fonts.mono.clone()
        } else if weight.0 >= Weight::SEMIBOLD.0 {
            Typeface { weight, ..self.fonts.bold.clone() }
        } else {
            self.fonts.ui.clone()
        };
        let loads = self.loading || self.unfold;
        let cfg = tuned(self.cfg, kind, loads);
        let mut t = RiseText::new(leaf.text.clone(), base.clone(), Px(size), Px(lh), color)
            .with_config(cfg)
            .at_time(self.now)
            .with_cache(self.caches.get(i).cloned().unwrap_or_default())
            .hold(self.hold)
            .start_delay(self.delay)
            .frozen(self.frozen)
            .reveal(self.reveal.clone());
        if loads {
            // 加载（恢复的消息、滚回来重播的段、展开的思考过程）按行放行：露出来的行按阅读顺序排进一道波（见 load_front.rs），
            // 段落、表格、代码块、思考过程都是同一个速度，后面的不赶在前面之前；一大段只露出上面几行时，下面的行等滚到了再加载
            t = t.feed(self.front.clone());
        } else {
            t = t.chain(self.chain.clone());
        }
        if !leaf.spans.is_empty() && !code_block {
            t = t.rich(self.runs(leaf, &base, color), leaf.sig());
        }
        let mut tint = None;
        if let Some((flash, ink)) = self.flash.as_ref().filter(|(f, _)| f.running(self.now)) {
            let n = ordinals_in(&leaf.text, cfg.stagger_mode);
            let k = leaf.text.len() as f32 / n.max(1) as f32;
            tint = flash.tint(self.now, n, |i| before as f32 + i as f32 * k, *ink, None);
            ui.again();
        }
        if let Some(w) = self.wave {
            tint = Some(with_wave(tint, w));
            ui.again();
        }
        if tint.is_some() {
            t = t.select_tint(tint);
        }
        ui.prose(&PLAIN, key, t, self.time);
    }

    /// 叶子的各段 RunStyle：没有样式的部分用基础字体与颜色
    pub(super) fn runs(&self, leaf: &Leaf, base: &Typeface, color: Hsl) -> Rc<[RunStyle]> {
        let theme = self.theme;
        let plain = |len: usize| RunStyle {
            len,
            font: base.clone(),
            color,
            deco: Default::default(),
        };
        let mut runs = Vec::with_capacity(leaf.spans.len() * 2 + 1);
        let mut at = 0usize;
        for s in &leaf.spans {
            let (a, b) = (s.start as usize, s.end as usize);
            if a > at {
                runs.push(plain(a - at));
            }
            let st = s.style;
            let code = st & style::CODE != 0;
            let mut font = if code {
                Typeface { weight: base.weight, ..self.fonts.mono.clone() }
            } else if st & style::BOLD != 0 {
                Typeface { style: base.style, ..self.fonts.bold.clone() }
            } else {
                base.clone()
            };
            if st & style::ITALIC != 0 {
                font.style = Slant::Italic;
            }
            let fg = if code {
                mix(color, theme.accent, CODE_INK)
            } else if st & style::LINK != 0 {
                mix(color, theme.accent, LINK_INK)
            } else if st & style::MATH != 0 {
                mix(color, theme.accent, MATH_INK)
            } else {
                color
            };
            runs.push(RunStyle {
                len: b - a,
                font,
                color: fg,
                deco: Deco {
                    back: code.then_some(alpha_linear(color, color.a * CODE_CHIP)),
                    rule: (st & style::STRIKE != 0).then_some(Rule { at: RuleAt::Through, width: Px(1.0), color: Some(fg) }),
                },
            });
            at = b;
        }
        if at < leaf.text.len() {
            runs.push(plain(leaf.text.len() - at));
        }
        runs.into()
    }
}
