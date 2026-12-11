//! 列表：列表项与它的符号。

use std::ops::Range;

use silky_flat::*;
use silky_flat::{block, row, ROUND};

use crate::text::markdown::Item;
use crate::util::alpha_linear;
use crate::view::chat::md_motion::*;
use crate::view::widgets::icons::Icon;

use super::*;

impl Md<'_> {
    /// whole 的高度取整到设备像素（顶层列表的项，见 culled）
    #[allow(clippy::too_many_arguments)]
    pub(super) fn item(&mut self, ui: &mut Pen, key: u64, it: &Item, number: Option<u64>, fg: Hsl, depth: usize, whole: bool, f: impl FnOnce(&mut Pen)) {
        let from = self.next_leaf;
        let leaves = from..from + count_leaves(&it.blocks);
        let (w, pad) = match (it.task, number) {
            (Some(_), _) => (24.0, 1.0),
            (None, Some(n)) => (12.0 + 8.0 * n.to_string().len() as f32, 0.0),
            (None, None) => (20.0, 4.0),
        };
        // 符号绝对定位在左侧留白里，正文是普通的块：不用“符号 + flex_1 正文”的横排。
        // 横排在多层嵌套的列表里会让布局计算按几种不同的宽度反复探测每片叶子（缓存槽互相挤掉），
        // 三四层嵌套时一帧要测两万次、十几毫秒，整页掉到刷新率的一半以下
        let s = block().min_h(self.body.1).pad_l(w);
        let s = ui.styled(if whole { s.whole() } else { s });
        let mark = ui.styled(row().abs(0.0, 0.0).w(w).pad_l(pad));
        ui.node(s, key, |ui| {
            f(ui);
            ui.node(mark, 0, |ui| self.marker(ui, it.task, number, depth, leaves));
            ui.node(&ITEM_BLOCKS, 1, |ui| self.blocks(ui, &it.blocks, fg, depth + 1));
        });
    }

    /// 列表的符号跟正文的字走同一段路（位移、缩放都一样），看上去是这一行的第一个字
    pub(super) fn marker(&self, ui: &mut Pen, task: Option<bool>, number: Option<u64>, depth: usize, leaves: Range<usize>) {
        let en = self.enter(ui, leaves.clone(), 0.0);
        let (theme, cfg, text) = (self.theme, &self.cfg, self.body);
        let (dx, dy) = en.offset(cfg, text.0);
        let k = en.scale(cfg);
        match (task, number) {
            (Some(done), _) => {
                // 已完成的随后显出对勾，带一圈渐褪的强调色光晕
                let check = self.enter(ui, leaves, CHECK_DELAY);
                let edge = 7.5 * (1.0 - k);
                let tick = 12.0 * check.scale(cfg);
                let slot = ui.styled(block().size(15.0, 15.0).margin_t((text.1 - 15.0) * 0.5));
                ui.node(slot, 0, |ui| {
                    ui.shift(dx, dy);
                    if !en.visible() {
                        return;
                    }
                    let face = row().pin(edge, edge, edge, edge).round(4.0).center().middle();
                    let (accent, bd) = (theme.accent, theme.input_bd);
                    if !en.done() || (done && !check.done()) {
                        let s = ui.styled(face);
                        ui.draw(s, 0, move |d, w| {
                            let shadow = if done { check.glow(accent, 0.6, CHECK_GLOW) } else { en.haze_shadow(bd, MARK_SIGMA) };
                            w.draw_shades(d.bounds, Radii::all(Px(4.0)), &shadow);
                        });
                    }
                    if done {
                        let (ink, mark) = (ui.ink(alpha_linear(accent, accent.a * en.o)), ui.ink(alpha_linear(theme.user_fg, theme.user_fg.a * check.o)));
                        let s = ui.styled(face.fill(ink));
                        ui.node(s, 1, |ui| {
                            if check.visible() && tick > 0.5 {
                                let s = ui.styled(block().size(tick, tick).fixed());
                                ui.icon(s, Icon::Check as u32, mark);
                            }
                        });
                    } else {
                        let ink = ui.ink(alpha_linear(bd, bd.a * en.o));
                        let s = ui.styled(face.border(1.0, ink));
                        ui.leaf(s, 1);
                    }
                });
            }
            (None, Some(n)) => ui.node(&PLAIN, 0, |ui| {
                // 序号的模糊墨迹随之收拢
                ui.shift(dx, dy);
                let ink = theme.head;
                if !en.done() {
                    ui.draw(&SMUDGE, 0, move |d, w| {
                        w.draw_shades(d.bounds, Radii::all(Px(0.0)), &en.glow(ink, 0.3, MARK_SIGMA * 1.4 * (1.0 - en.e) + 1.0))
                    });
                }
                let ink = ui.ink(alpha_linear(ink, ink.a * en.o));
                ui.text_ink(&PLAIN, if text == THINK_BODY { &THINK_NUMBER } else { &NUMBER }, &format!("{n}."), ink);
            }),
            (None, None) => {
                // 实心圆点 → 空心圆 → 小方块，随嵌套层级轮换。从一团光斑里收拢成形
                let edge = 3.0 * (1.0 - k);
                let slot = ui.styled(block().size(6.0, 6.0).margin_t((text.1 - 6.0) * 0.5));
                let ink = theme.head;
                ui.node(slot, 0, |ui| {
                    ui.shift(dx, dy);
                    if !en.visible() {
                        return;
                    }
                    let round = if depth % 3 == 2 { 1.0 } else { ROUND };
                    let dot = block().pin(edge, edge, edge, edge).round(round);
                    if !en.done() {
                        let s = ui.styled(dot);
                        ui.draw(s, 0, move |d, w| {
                            let r = round.min(f32::from(d.bounds.height) * 0.5);
                            w.draw_shades(d.bounds, Radii::all(Px(r)), &en.haze_shadow(ink, MARK_SIGMA));
                        });
                    }
                    let ink = ui.ink(alpha_linear(ink, ink.a * en.o));
                    let s = ui.styled(if depth % 3 == 1 { dot.border(1.0, ink) } else { dot.fill(ink) });
                    ui.leaf(s, 1);
                });
            }
        }
    }
}
