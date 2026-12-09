//! Markdown 视图：正文解析的缓存、各段的排版尺寸，以及工具标记的修剪。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::ai::stage::StageTag;
use crate::text::markdown::{self, Doc};
use silky_flat::rise::RiseCache;

use super::*;

/// 一条回复的 Markdown：文本或定稿状态变了才重新解析（流式输出时每到一段解析一次，不是每帧）
pub(crate) struct MdView {
    pub(crate) doc: Rc<Doc>,
    /// 解析时的 (文本长度, 是否已收完, 正则规则版本)
    pub(super) src: (usize, bool, u64),
    /// 按文档顺序，第 i 片叶子的入场动画状态。只增不减：结构临时变化（表格成形前后）时叶子序号会挪动，
    /// 旧状态留着不碍事，RiseText 按文字差异接着用
    pub(crate) caches: Vec<RiseCache>,
    pub(crate) sizes: Rc<RefCell<MdSizes>>,
    /// 各段思维链的思考过程（按出现顺序）。只增不减：流式输出时后面再想一段，就多一张，从展开着开始
    pub(crate) thinks: Vec<ThinkCard>,
    /// 横着滚的表格（按第一片叶子）各自滚到哪
    pub(crate) sides: RefCell<HashMap<usize, Rc<crate::view::SideScroll>>>,
    /// 流式输出时已经定型的段落不再重新解析（见 markdown::LiveCache）
    pub(super) live: markdown::LiveCache,
}

impl MdView {
    /// 所有思考过程的标题行都还没轮到入场
    pub(super) fn heads_fresh(&self) -> bool {
        self.thinks.iter().all(|t| t.head_at.get().is_nan())
    }
}

/// 超过上限时丢掉最旧的，留下 MAX_STAGE_TAGS 个。攒到两倍才丢一次：均摊下来每个标记只挪动一次
pub(super) fn trim_tags(tags: &mut Vec<StageTag>) {
    if tags.len() > MAX_STAGE_TAGS * 2 {
        tags.drain(..tags.len() - MAX_STAGE_TAGS);
    }
}
