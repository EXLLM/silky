//! 块结构的数据：常量与行内样式位，Leaf、Block、Doc 与它们的查询（叶子、代码、思考块、纯文字）。

use std::ops::Range;

use silky_flat::Str;

/// 引用、列表、列表项最多嵌套这么多层，更深的内容并进这一层。回复来自服务端，不可信：
/// 几十 KB 的 `>>>>…` 就能嵌套上万层，块树的遍历、渲染与释放都是递归的，会把栈撑爆、整个程序崩溃，
/// 而且这条回复已经存进对话记录，之后每次打开都会再崩一次
pub(super) const MAX_NEST: usize = 16;
/// 一条回复最多拆成多少块（叶子、分隔线）：每一块都要单独排版、记入场状态。回复上限 64 KB，正常文字平均每块几十字节，
/// 到不了这个数；一串 `a\n\n` 或者一张上万格的表却能拆出几万块，第一帧全部排版，内存涨几百 MB（手机上直接被杀掉）。
/// 超出的部分不再解析，原样并成一段文字：不丢内容，只是不再有格式
pub(super) const MAX_PIECES: usize = 4096;
/// 补齐行内标记时最多跟踪这么多个还没收尾的标记：正常文字远到不了，超出的大概率是成串的符号，不再补齐
pub(super) const MAX_OPEN_MARKS: usize = 64;

/// 行内样式位
pub(crate) mod style {
    pub(crate) const BOLD: u8 = 1;
    pub(crate) const ITALIC: u8 = 2;
    pub(crate) const CODE: u8 = 4;
    pub(crate) const LINK: u8 = 8;
    pub(crate) const STRIKE: u8 = 16;
    /// 数学公式（已换成 Unicode 文字，见 math.rs）
    pub(crate) const MATH: u8 = 32;
}

/// 叶子文字里带样式的一段（字节区间）。没有样式的部分不记
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) style: u8,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Leaf {
    pub(crate) text: Str,
    /// 按位置排列、互不重叠
    pub(crate) spans: Vec<Span>,
}

impl Leaf {
    /// 样式签名（FNV-1a）：排版缓存键的一部分。文字不变、样式变了（例如收尾的 `**` 到达）也要重新整形
    pub(crate) fn sig(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for s in &self.spans {
            for b in s.start.to_le_bytes().into_iter().chain(s.end.to_le_bytes()).chain([s.style]) {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Block {
    Para(Leaf),
    Heading(u8, Leaf),
    /// lang 是开头那行的整个信息串（语言，后面可能跟着文件名，见 outfile::code_file）
    Code { lang: Str, leaf: Leaf },
    Quote(Vec<Block>),
    /// start 为有序列表的起始编号，无序列表为 None
    List { start: Option<u64>, items: Vec<Item> },
    Rule,
    /// rows[0] 是表头
    Table { aligns: Vec<Align>, rows: Vec<Vec<Leaf>> },
    /// 思维链。open：结束标记还没到，模型还在思考
    Think { blocks: Vec<Block>, open: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    /// 任务列表的勾选状态
    pub(crate) task: Option<bool>,
    pub(crate) blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Doc {
    pub(crate) blocks: Vec<Block>,
}

pub(super) fn visit<'a>(blocks: &'a [Block], f: &mut impl FnMut(&'a Leaf)) {
    for b in blocks {
        match b {
            Block::Para(l) | Block::Heading(_, l) | Block::Code { leaf: l, .. } => f(l),
            Block::Quote(v) | Block::Think { blocks: v, .. } => visit(v, f),
            Block::List { items, .. } => items.iter().for_each(|it| visit(&it.blocks, f)),
            Block::Rule => {}
            Block::Table { rows, .. } => rows.iter().flatten().for_each(&mut *f),
        }
    }
}

/// 按文档顺序访问 blocks 里的每一片叶子
pub(crate) fn for_each_leaf_in<'a>(blocks: &'a [Block], mut f: impl FnMut(&'a Leaf)) {
    visit(blocks, &mut f);
}

impl Doc {
    /// 按文档顺序访问每一片叶子（与渲染时的顺序一致，叶子的序号即入场动画缓存的下标）
    pub(crate) fn for_each_leaf<'a>(&'a self, mut f: impl FnMut(&'a Leaf)) {
        visit(&self.blocks, &mut f);
    }

    pub(crate) fn leaf_count(&self) -> usize {
        let mut n = 0;
        self.for_each_leaf(|_| n += 1);
        n
    }

    /// 第 leaf 片叶子是代码块的话：它的信息串与代码
    pub(crate) fn code_at(&self, leaf: usize) -> Option<(&Str, &Str)> {
        fn find<'a>(blocks: &'a [Block], left: &mut usize) -> Option<(&'a Str, &'a Str)> {
            blocks.iter().find_map(|b| match b {
                Block::Code { lang, leaf } if *left == 0 => Some((lang, &leaf.text)),
                Block::Quote(inner) | Block::Think { blocks: inner, .. } => find(inner, left),
                Block::List { items, .. } => items.iter().find_map(|it| find(&it.blocks, left)),
                _ => {
                    let mut n = 0;
                    for_each_leaf_in(std::slice::from_ref(b), |_| n += 1);
                    // 过了：后面再没有第 0 片
                    *left = left.checked_sub(n).unwrap_or(usize::MAX);
                    None
                }
            })
        }
        find(&self.blocks, &mut { leaf })
    }

    /// 第几段思维链（按出现顺序）所在的顶层块序号
    pub(crate) fn think_blocks(&self) -> impl Iterator<Item = usize> + '_ {
        self.blocks.iter().enumerate().filter(|(_, b)| matches!(b, Block::Think { .. })).map(|(i, _)| i)
    }

    /// 有几段思维链
    pub(crate) fn think_count(&self) -> usize {
        self.think_blocks().count()
    }

    /// 模型还在思考（思维链的结束标记还没到）
    #[cfg(test)]
    pub(crate) fn thinking(&self) -> bool {
        self.blocks.iter().any(|b| matches!(b, Block::Think { open: true, .. }))
    }

    /// 第 idx 段思维链的叶子序号区间（与 for_each_leaf 的序号一致）
    pub(crate) fn think_leaves(&self, idx: usize) -> Option<Range<usize>> {
        let at = self.think_blocks().nth(idx)?;
        let mut from = 0;
        for_each_leaf_in(&self.blocks[..at], |_| from += 1);
        let mut n = 0;
        for_each_leaf_in(&self.blocks[at..=at], |_| n += 1);
        Some(from..from + n)
    }

    /// 去掉标记后的纯文字（朗读用），叶子之间换行。思维链不读
    pub(crate) fn plain_text(&self) -> String {
        self.text_where(false)
    }

    /// 思维链去掉标记后的纯文字（选取、复制只有思考过程的回复用），叶子之间换行，几段思考之间空一行
    pub(crate) fn think_text(&self) -> String {
        self.text_where(true)
    }

    /// 选取卡片里的文字：按原文的顺序，思考过程与正文之间空一行
    pub(crate) fn select_text(&self) -> String {
        let mut out = String::new();
        let mut last_think: Option<bool> = None;
        for b in &self.blocks {
            let think = matches!(b, Block::Think { .. });
            let text = Self::leaves_text(std::slice::from_ref(b));
            if text.trim().is_empty() {
                continue;
            }
            if let Some(was) = last_think {
                out.push_str(if was || think { "\n\n" } else { "\n" });
            }
            out.push_str(&text);
            last_think = Some(think);
        }
        out
    }

    /// 思维链与正文各自的叶子字节数（与正文绘制使用的叶子偏移同一单位）
    pub(crate) fn leaf_bytes(&self) -> (usize, usize) {
        let (mut think, mut body) = (0, 0);
        for b in &self.blocks {
            let n = if matches!(b, Block::Think { .. }) { &mut think } else { &mut body };
            for_each_leaf_in(std::slice::from_ref(b), |l| *n += l.text.len());
        }
        (think, body)
    }

    /// 思维链（think 为 true）或正文的文字。几段之间：正文叶子之间换行，思考过程之间空一行
    pub(super) fn text_where(&self, think: bool) -> String {
        let mut out = String::new();
        for b in self.blocks.iter().filter(|b| matches!(b, Block::Think { .. }) == think) {
            let text = Self::leaves_text(std::slice::from_ref(b));
            if text.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str(if think { "\n\n" } else { "\n" });
            }
            out.push_str(&text);
        }
        out
    }

    pub(super) fn leaves_text(blocks: &[Block]) -> String {
        let mut out = String::new();
        for_each_leaf_in(blocks, |l| {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&l.text);
        });
        out
    }
}

/// 思维链留在原文里出现的位置：想一段、写一段、再想一段，每段思考就显示在它开始的地方
pub(super) fn in_order(blocks: Vec<Block>) -> Doc {
    Doc { blocks }
}
