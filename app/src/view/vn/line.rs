//! 对白的数据：帘幕与入场的时间常数、一句对白 VnLine、去掉 Markdown 标记的纯文字。

use silky_flat::*;

use crate::text::markdown::Block;
use crate::text::message::Role;
use silky_flat::rise::easing::Bezier;

/// 帘幕的曲线：起步轻、中段快、落地前长长地减速
pub(crate) const CURTAIN_EASE: Bezier = Bezier { x1: 0.65, y1: 0.0, x2: 0.25, y2: 1.0 };
pub(super) const CURTAIN_DUR: f32 = 0.9;
/// 对白框（输入框往上拉伸）与按钮：帘幕越过输入框后展开；退出时先于帘幕收起
pub(super) const CONTENT_DUR: f32 = 0.6;
pub(super) const CONTENT_DELAY: f32 = 0.66;
pub(super) const CONTENT_OUT: f32 = 0.22;
/// 从设置里进入时，等抽屉先收起一点再落帘
pub(crate) const FROM_DRAWER_DELAY: f32 = 0.15;
/// 背景图的视差：帘幕刚开始落下时，图在就位处上方这么多（占高度的比例）
pub(super) const PARALLAX: f32 = 0.12;
/// 底下的对话页被推开的距离（px）与变暗程度
pub(super) const PUSH: f32 = 28.0;
pub(super) const PUSH_DIM: f32 = 0.22;
/// 帘幕下缘的投影
pub(super) const EDGE_H: f32 = 36.0;
pub(super) const EDGE_ALPHA: f32 = 0.3;
/// 背景图准备好后的淡入（秒）
pub(super) const IMAGE_FADE: f32 = 0.35;
/// 右上角按钮浮起的距离
pub(super) const RISE: f32 = 18.0;
/// 还没量到输入框那一块的高度时按这么高算
pub(super) const INPUT_H_GUESS: f32 = 90.0;

pub(super) fn black() -> Hsl {
    hsl(0.0, 0.0, 0.0, 1.0)
}

pub(super) fn ink() -> Hsl {
    hex_rgb(0xf1f5f9).into()
}

/// 对白框里的一句：最新一条消息
#[derive(Clone)]
pub(crate) struct VnLine {
    /// (id, 文本长度, 是否收完, 是否是错误提示)：变了才重新去掉 Markdown 标记
    pub(super) key: (u64, usize, bool, bool),
    pub(in crate::view) role: Role,
    pub(in crate::view) text: Str,
    /// 回复还在等首字
    pub(in crate::view) waiting: bool,
    pub(in crate::view) error: bool,
    /// 回复的名牌：说话的人物（见 vn_dialogue_line）；None 用默认的名字
    pub(in crate::view) speaker: Option<Str>,
    /// 这句话不显示名字：没有名牌
    pub(in crate::view) nameless: bool,
}

impl VnLine {
    /// 收完的一句回复
    #[cfg(test)]
    pub(in crate::view) fn said(id: u64, speaker: &'static str, text: &'static str) -> Self {
        Self { key: (id, text.len(), true, false), role: Role::Assistant, text: text.into(), waiting: false, error: false, speaker: Some(speaker.into()), nameless: false }
    }

    pub(in crate::view) fn key(&self) -> (u64, usize, bool, bool) {
        self.key
    }
}

/// 对白框里的文字：Markdown 去掉标记，块与块之间换行；列表项前加项目符号，表格每行的单元格并成一行
pub(super) fn flatten(blocks: &[Block], out: &mut String) {
    let line = |out: &mut String, text: &str| {
        if !text.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(text);
        }
    };
    for b in blocks {
        match b {
            Block::Para(l) | Block::Heading(_, l) | Block::Code { leaf: l, .. } => line(out, &l.text),
            Block::Quote(v) => flatten(v, out),
            Block::List { start, items } => {
                for (i, it) in items.iter().enumerate() {
                    let mut body = String::new();
                    flatten(&it.blocks, &mut body);
                    let mark = start.map_or_else(|| "• ".to_owned(), |s| format!("{}. ", s + i as u64));
                    line(out, &format!("{mark}{body}"));
                }
            }
            // 对白框只显示说出来的话
            Block::Rule | Block::Think { .. } => {}
            Block::Table { rows, .. } => {
                for row in rows {
                    let cells: Vec<&str> = row.iter().map(|c| c.text.as_ref()).filter(|t| !t.is_empty()).collect();
                    line(out, &cells.join("  ·  "));
                }
            }
        }
    }
}
