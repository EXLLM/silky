//! 整形的结果：字体与字形编号、字体来源、排好的字形、一行的形状与折行、装饰、按书写方向分好的视觉行。

use std::hash::Hash;
use std::sync::Arc;

use cosmic_text::skrifa::instance::Location;
use cosmic_text::fontdb;
use parking_lot::Mutex;
use smallvec::SmallVec;
use unicode_bidi::ParagraphBidiInfo;

use crate::geometry::*;
use crate::font::Slant;
use crate::Hsl;

use super::*;

/// 字体（某个字体文件里的某个字面，加上可变字体的字重）
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub struct FontId(pub usize);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct GlyphId(pub u32);

/// 平台画 emoji 的回调：（字体文件的数据，字形号，设备像素字号）→ 位图（非预乘 RGBA）。COLRv1 矢量 emoji（渐变、变换）自己不画，交给系统（见 glyph_color.rs）。
/// 字体数据就是 FontSources::data 里给的那份（同一个地址），平台按它认出是哪个文件；认不出、画不了时为 None
pub type EmojiRasterizer = Arc<dyn Fn(&[u8], u32, f32) -> Option<RasterizedGlyph> + Send + Sync>;

/// 平台给的字体来源
#[derive(Default)]
pub struct FontSources {
    /// 扫描这些目录（不填、也没有 data 时扫系统默认位置）
    pub dirs: Vec<std::path::PathBuf>,
    /// 额外加载的字体文件内容（可以是内存映射的系统字体，不复制）
    pub data: Vec<Arc<dyn AsRef<[u8]> + Send + Sync>>,
    /// 系统 emoji 字体是只有 COLRv1 的矢量字体时，由平台画（见 EmojiRasterizer）
    pub emoji_rasterizer: Option<EmojiRasterizer>,
    /// 汉字（连同假名、谚文、全角标点）用的字体族（按顺序取第一个装了的，都没装就找一个字全的）。
    /// 不填时交给 cosmic-text 回退，见 State::cjk_of
    pub cjk_candidates: Vec<String>,
    /// 界面字体的候选族名（按顺序取第一个装了的）
    pub ui_candidates: Vec<String>,
    /// 候选里一个都没装时才去问的备选（Linux 上要启动一次 fc-match，十几毫秒，绝大多数机器用不上）
    pub ui_fallback: Option<Box<dyn FnOnce() -> Vec<String> + Send>>,
    /// 区域设置（影响中日韩字形的回退选择），如 "zh-CN"
    pub locale: Option<String>,
}

pub(super) struct FontInfo {
    pub(super) db_id: fontdb::ID,
    pub(super) weight: fontdb::Weight,
    pub(super) family: String,
    pub(super) style: Slant,
    pub(super) emoji: bool,
    /// 只有 COLRv1 彩色字形（没有位图）：交给平台画
    pub(super) colr_only: bool,
    /// 字体数据与字面序号（栅格化时现建 skrifa 的 FontRef，不到 1µs）
    pub(super) font: Option<Arc<cosmic_text::Font>>,
    pub(super) index: u32,
    /// 字重对应的可变字体坐标，与 cosmic-text 整形用的同一个（skrifa 按 avar 归一化），轮廓与字宽对得上
    pub(super) location: Location,
    /// 可变字体：轮廓普遍互相重叠（笔画各是一个轮廓），一律按并集栅格化
    pub(super) variable: bool,
    /// 以 em 为单位
    pub(super) ascent: f32,
    pub(super) descent: f32,
}

/// 一行（不折行）里排好的一个字形
#[derive(Clone, Copy, Debug)]
pub struct Stamp {
    pub glyph: GlyphId,
    /// 相对行首、基线上的位置
    pub at: Point<Px>,
    /// 在文本中的字节位置
    pub byte: usize,
    /// 用哪个字体：LineShape::faces 的下标
    pub face: u16,
    pub emoji: bool,
}

/// 含从右到左文字的行里的一个字簇（按字节位置排序）。pen 是逻辑坐标（不含字形自身的偏移），折行后据此按行重排
#[derive(Clone, Copy, Debug)]
pub(super) struct Cluster {
    pub(super) index: usize,
    pub(super) pen: Px,
    /// 这个字簇的第一个字形（stamps 的下标）
    pub(super) first_glyph: usize,
}

/// 整形后的一行。字形平铺在 stamps 里，按逻辑顺序（字节位置）排列，at.x 是把它们依次排开的逻辑坐标：折行只看这个坐标。
/// 含从右到左文字的段落实际画在哪由 TextBlock 按行重排（见 VisualLines），纯从左到右的行两者一致
#[derive(Clone, Debug, Default)]
pub struct LineShape {
    pub size: Px,
    pub width: Px,
    pub ascent: Px,
    pub descent: Px,
    pub len: usize,
    pub stamps: Vec<Stamp>,
    /// 这一行用到的字体，Stamp::face 指向这里
    pub faces: SmallVec<[FontId; 2]>,
    /// 只有含从右到左文字的行才有
    pub(super) clusters: Vec<Cluster>,
    /// 分段整形的各段在哪结束、到那里排了多宽（见 State::shape_segmented）
    pub(super) cuts: Vec<(usize, Px)>,
    /// 按宽度折行的结果
    pub(super) wraps: WrapMemo,
}

/// 一行按某个宽度折好的结果。折行要走一遍断行算法（几万字的段落要好几毫秒），而排版没变的行每帧都要问一次，
/// 窗口宽度又难得一变：跟着整形结果一起留着
#[derive(Clone, Debug)]
pub(super) struct Wrapped {
    pub(super) width: u32,
    pub(super) rows: SmallVec<[RowStart; 1]>,
    pub(super) visual: Option<Arc<VisualLines>>,
}

/// 内联两个宽度，最多留最近四个宽度（测量、落定时的宽度常常不同）
#[derive(Debug, Default)]
pub(super) struct WrapMemo(pub(super) Mutex<SmallVec<[Wrapped; 2]>>);

impl Clone for WrapMemo {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.0.lock().clone()))
    }
}

impl LineShape {
    pub fn font_of(&self, s: &Stamp) -> FontId {
        self.faces[usize::from(s.face)]
    }

    /// 离 x 最近的字形边界（字节位置）：x 右边的第一个字形与它前一个谁近取谁。附加符号带着负的偏移，x 不一定单调，不能二分
    pub(super) fn nearest_byte(&self, x: Px) -> usize {
        let k = self.stamps.iter().position(|g| g.at.x >= x).unwrap_or(self.stamps.len());
        let (before, before_x) = if k == 0 { (0, Px(0.0)) } else { (self.stamps[k - 1].byte, self.stamps[k - 1].at.x) };
        let (after, after_x) = self.stamps.get(k).map_or((self.len, self.width), |g| (g.byte, g.at.x));
        if after_x - x < x - before_x { after } else { before }
    }

    /// 字节位置 index 处的逻辑 x（行尾之后为行宽）
    pub fn x_at(&self, index: usize) -> Px {
        if !self.clusters.is_empty() {
            let i = self.clusters.partition_point(|c| c.index < index);
            return self.clusters.get(i).map_or(self.width, |c| c.pen);
        }
        // 字形按字节位置排好序（见 State::shape）：二分。逐字取位置（行内代码的底色、入场的字槽）时一行要问上千次
        let k = self.stamps.partition_point(|g| g.byte < index);
        self.stamps.get(k).map_or(self.width, |g| g.at.x)
    }

    /// 留在缓存里的占用，以一个字形（24 字节）为单位。不能只数字形：缓存键还带着整段文字（流式输出时每个版本一份）
    pub(super) fn cache_cost(&self) -> usize {
        self.stamps.len() + self.faces.len() * 4 + self.len / 24 + 8
    }
}

/// 折行后的一行从哪开始：第几个字形、字节位置、逻辑 x。第 0 行从 (0, 0, 0) 开始
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct RowStart {
    pub glyph: usize,
    pub byte: usize,
    pub x: Px,
}

/// 一行的几段装饰。放在行结构里内联：绝大多数行只有一两段，内联得多的话每一行（不管有没有样式）都要多占几 KB，
/// 每次排版还要在内存里搬一遍，几万行的回复第一帧内存就会涨上百 MB
pub type InkRuns = SmallVec<[InkRun; 2]>;

/// 一段颜色、装饰一致的文字（长度按字节）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkRun {
    pub len: u32,
    pub color: Hsl,
    pub deco: crate::Deco,
}

/// 折行后一行里方向一致的一段（字节区间与实际画在哪）
#[derive(Clone, Copy, Debug)]
pub(super) struct Segment {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) left: Px,
    pub(super) right: Px,
    pub(super) rtl: bool,
}

impl Segment {
    /// 字节位置 index 的前缘
    pub(super) fn edge(&self, l: &LineShape, index: usize) -> Px {
        let d = l.x_at(index) - l.x_at(self.start);
        if self.rtl { self.right - d } else { self.left + d }
    }
}

/// 折行后的一行
#[derive(Clone, Debug, Default)]
pub(super) struct VisualRow {
    /// 去掉挂在行外的空白后的左右缘
    pub(super) left: Px,
    pub(super) right: Px,
    /// 从左到右排好
    pub(super) segments: SmallVec<[Segment; 3]>,
}

/// 含从右到左文字的段落按行重排（UAX #9 的 L1、L2）后的样子。坐标相对段落自身的宽度（最宽一行）：
/// 从右到左的段落各行靠右。折行用的逻辑坐标不变，所以折行、字节区间这些都与从左到右的文字同一套
#[derive(Debug)]
pub(super) struct VisualLines {
    pub(super) rtl: bool,
    pub(super) width: Px,
    pub(super) rows: Vec<VisualRow>,
    /// 每个字形（stamps 的下标）在所在行里的 x
    pub(super) glyph_x: Vec<Px>,
}

impl VisualLines {
    /// 第 row 行里 x 处最近的字簇边界
    pub(super) fn index_at(&self, l: &LineShape, row: usize, x: Px, last_row: bool, si: usize, ei: usize) -> usize {
        let segs = &self.rows[row].segments;
        let Some(s) = segs.iter().find(|s| x < s.right).or(segs.last()) else { return si };
        let target = l.x_at(s.start) + if s.rtl { s.right - x } else { x - s.left };
        let lo = l.clusters.partition_point(|c| c.index < s.start);
        let hi = lo + l.clusters[lo..].partition_point(|c| c.index < s.end);
        let i = lo + l.clusters[lo..hi].partition_point(|c| c.pen <= target);
        let before = if i > lo { (l.clusters[i - 1].index, l.clusters[i - 1].pen) } else { (s.start, l.x_at(s.start)) };
        let after = if i < hi { (l.clusters[i].index, l.clusters[i].pen) } else { (s.end, l.x_at(s.end)) };
        let idx = if after.1 - target < target - before.1 { after.0 } else { before.0 };
        // 这一段的终点属于下一段（或下一行）的前缘，那在别的地方：除了段落末尾都留在最后一个字前面
        if idx == s.end && !(last_row && s.end == ei) && hi > lo {
            return l.clusters[hi - 1].index;
        }
        idx
    }

    pub(super) fn new(l: &LineShape, starts: &[RowStart], text: &str) -> Option<Arc<Self>> {
        if l.clusters.is_empty() || text.len() != l.len {
            return None;
        }
        let clean = single_paragraph(text);
        let info = ParagraphBidiInfo::new(&clean, None);
        let rtl = info.paragraph_level.is_rtl();
        let logical = logical_rows(l, starts);
        // 从右到左的段落里，行尾的空白排到最左边：挂在行外，不占靠右对齐的宽度
        let hanging = |si: usize, ei: usize| -> Px {
            if rtl { l.x_at(ei) - l.x_at(si + text[si..ei].trim_end().len()) } else { Px(0.0) }
        };
        let ink = |si: usize, ei: usize| l.x_at(ei) - l.x_at(si) - hanging(si, ei);
        let width = logical.iter().fold(Px(0.0), |w, &(_, _, si, ei)| w.max(ink(si, ei)));
        let mut glyph_x = vec![Px(0.0); l.stamps.len()];
        let mut rows = Vec::with_capacity(logical.len());
        for &(_, _, si, ei) in &logical {
            if si >= ei {
                rows.push(VisualRow::default());
                continue;
            }
            let (ink_w, hang) = (ink(si, ei), hanging(si, ei));
            let left = if rtl { width - ink_w } else { Px(0.0) };
            let mut x = left - hang;
            let mut segments = SmallVec::new();
            let (levels, runs) = info.visual_runs(si..ei);
            for run in runs {
                let (pa, pb) = (l.x_at(run.start), l.x_at(run.end));
                let seg_rtl = levels[run.start].is_rtl();
                let lo = l.clusters.partition_point(|c| c.index < run.start);
                let hi = lo + l.clusters[lo..].partition_point(|c| c.index < run.end);
                for i in lo..hi {
                    let c = l.clusters[i];
                    let next = l.clusters.get(i + 1);
                    // 字簇整体镜像，簇内字形（已是从左到右的顺序）保持相对位置
                    let at = if seg_rtl { x + pb - next.map_or(l.width, |n| n.pen) } else { x + c.pen - pa };
                    for k in c.first_glyph..next.map_or(l.stamps.len(), |n| n.first_glyph) {
                        glyph_x[k] = at + l.stamps[k].at.x - c.pen;
                    }
                }
                let right = x + pb - pa;
                segments.push(Segment { start: run.start, end: run.end, left: x, right, rtl: seg_rtl });
                x = right;
            }
            rows.push(VisualRow { left, right: left + ink_w, segments });
        }
        Some(Arc::new(Self { rtl, width, rows, glyph_x }))
    }
}

/// 每一折行的（逻辑起始 x，逻辑结束 x，起始字节，结束字节）
pub(super) fn logical_rows(l: &LineShape, starts: &[RowStart]) -> SmallVec<[(Px, Px, usize, usize); 4]> {
    let ends = starts.iter().skip(1).map(|n| (n.x, n.byte)).chain([(l.width, l.len)]);
    starts.iter().zip(ends).map(|(s, (ex, eb))| (s.x, ex, s.byte, eb)).collect()
}
