//! 样式：正文 Markdown 用到的各种 Skin 与字。

use silky_flat::{block, col, row, ty, Ink, Skin, Type, ANY, ROUND};

use crate::view::widgets::ink::{HEAD, MUTED, PRESSED};

use super::*;

pub(super) static PLAIN: Skin = block();
pub(super) const COVER: Skin = silky_flat::cover();
pub(super) static FULL: Skin = block().w_full();
pub(super) static DOC: Skin = col().gap(BLOCK_GAP).w_full().max_full();
/// 顶层的一段
pub(super) static UNIT: Skin = col().whole();
/// 页面缩放重新分行、消息的高度还在伸缩时（见 Md::glide）：上面的段多出、少掉一行，这一段滑到新的位置
pub(super) static UNIT_GLIDE: Skin = UNIT.glide(1.0);
pub(super) static BLOCKS: Skin = col().gap(BLOCK_GAP);
pub(super) static LIST: Skin = col().gap(ITEM_GAP);
pub(super) static ITEM_BLOCKS: Skin = col().gap(ITEM_GAP);
pub(super) static HEADING: [Skin; 3] = [block(), block().margin_t(2.0), block().margin_t(6.0)];
pub(super) static QUOTE: Skin = block().pad_l(15.0);
pub(super) const QUOTE_LINE: Skin = block().pin(0.0, ANY, 0.0, 0.0).w(3.0);
pub(super) static RULE: Skin = block().w_full().h(1.0).margin_t(4.0).margin_b(4.0);
/// 序号的墨迹
pub(super) static SMUDGE: Skin = block().pin(5.0, 2.0, 5.0, 0.0);
pub(super) static NUMBER: Type = ty(BODY.0, HEAD).line(BODY.1);
pub(super) static THINK_NUMBER: Type = ty(THINK_BODY.0, HEAD).line(THINK_BODY.1);
pub(super) static TABLE_ROW: Skin = row().w_full();
pub(super) static SIDE: Skin = block().w_full().scrolls();

pub(super) static CODE_BOX: Skin = col().w_full().pad_xy(12.0, 10.0).gap(4.0);
pub(super) static CODE_HEAD: Skin = row().h(CODE_HEAD_H).center().gap(8.0);
pub(super) static CODE_LABEL: Skin = block().grow().min_w(0.0).hidden();
pub(super) static CODE_NAME: Type = ty(11.0, MUTED).line(CODE_HEAD_H).ellipsis();
pub(super) static CODE_BUTTONS: Skin = row().fixed().center().margin_r(-CODE_SAVE_PAD);
pub(super) static CODE_PRESSED: silky_flat::Paint = silky_flat::Paint { fill: PRESSED, radius: ROUND, ..silky_flat::Paint::NONE };
/// 比头一行高，上下各伸出 CODE_SAVE_RISE
pub(super) static CODE_BUTTON: Skin = row().fixed().h(CODE_HEAD_H + CODE_SAVE_RISE * 2.0 - 2.0).pad_xy(CODE_SAVE_PAD, 0.0).center().gap(4.0).round(ROUND).pointer().press(&CODE_PRESSED);

pub(super) static THINK_HEAD: Skin = row().fixed().margin_b(THINK_HEAD_GAP).center().gap(6.0).pointer();
pub(super) static THINK_WORDS: Skin = row().center().gap(6.0).hazy();
pub(super) static THINK_TEXT: Type = ty(12.5, Ink::NONE).line(THINK_HEAD_H).single();
pub(super) static THINK_TIME: Skin = block().fixed().ease(silky_flat::fx::TRANSITION);
pub(super) static LETTERS: Skin = row();
pub(super) static STAR: Skin = block().size(THINK_STAR, THINK_STAR).fixed();
pub(super) static TURN: Skin = block().size(13.0, 13.0).fixed();
/// 思考的内容：缩进到标题文字的起点
pub(super) const THINK_BOX: Skin = col().abs(THINK_INDENT, 0.0).pad_b(THINK_PAD_B).gap(BLOCK_GAP).hazy();
