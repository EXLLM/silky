use crate::{Rect, RuleAt, Typeface, FontId, GlyphId, Hsl, Point, Px, Size, RunStyle, TextBlock};
use smallvec::SmallVec;
use std::cell::Cell;
use std::{
    cell::{OnceCell, RefCell},
    ops::Range,
    rc::Rc,
};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::rise::{
    config::{CharRiseConfig, StaggerMode},
    constants::{BLUR_DECAY_EXP, FINISH_EPS, SETTLE_DEVICE_PX, SIGMA_MIN},
    easing::EasingLut,
};

/// 入场风格：配置与由它派生的缓动表、落定截止点。字号、缩放比、配置不变时跨帧复用
#[derive(Clone)]
pub struct Style {
    pub cfg: CharRiseConfig,
    pub lut: Rc<EasingLut>,
    /// 线性进度到达此值即视为落定，切换为静态绘制
    pub cutoff: f32,
    /// 入场开始后多久落定（秒）
    pub settle: f32,
}

impl Style {
    pub fn new(cfg: CharRiseConfig, font_size: f32, scale_factor: f32) -> Self {
        let cutoff = completion_cutoff(&cfg, font_size, scale_factor);
        Self {
            lut: EasingLut::shared(cfg.easing),
            cutoff,
            settle: (cutoff * cfg.duration).max(FINISH_EPS),
            cfg,
        }
    }

    /// 同样的配置共用一份：算截止点要几百次贝塞尔求值，每片叶子各算一遍的话，打开一条上百片叶子的长回复、
    /// 滚动时每片新进视口的叶子都要来一次。实际只用到寥寥几种（正文、各级标题、代码、输入框……）
    pub fn shared(cfg: CharRiseConfig, font_size: f32, scale_factor: f32) -> Rc<Self> {
        let key: StyleKey = (font_size.to_bits(), scale_factor.to_bits(), cfg);
        STYLES.with_borrow_mut(|cache| {
            if let Some((_, style)) = cache.iter().find(|(k, _)| *k == key) {
                return style.clone();
            }
            let style = Rc::new(Self::new(cfg, font_size, scale_factor));
            if cache.len() >= STYLE_CACHE {
                cache.remove(0);
            }
            cache.push((key, style.clone()));
            style
        })
    }
}

/// 缓存的样式最多保留这么多种
const STYLE_CACHE: usize = 32;

/// (字号的位, 缩放比的位, 配置)
pub type StyleKey = (u32, u32, CharRiseConfig);

thread_local! {
    static STYLES: RefCell<Vec<(StyleKey, Rc<Style>)>> = const { RefCell::new(Vec::new()) };
}


#[inline]
pub fn wrap_for(width: Px) -> Option<Px> {
    (width > Px(0.0)).then_some(width)
}

pub fn completion_cutoff(cfg: &CharRiseConfig, font_size: f32, scale_factor: f32) -> f32 {
    let tol = SETTLE_DEVICE_PX / scale_factor.max(0.5);
    let mut eps: f32 = 0.05;

    // 位移为二维 (shift, rise)：只按竖直分量求截止点时，水平 1.8em 的残余位移在切换为静态绘制时会跳格
    let move_px = cfg.shift_em.hypot(cfg.rise_em) * font_size;
    if move_px > 0.0 {
        eps = eps.min(tol / move_px);
    }
    let scale_px = (1.0 - cfg.scale_from).abs() * font_size;
    if scale_px > 0.0 {
        eps = eps.min(tol / scale_px);
    }
    // 模糊 σ = blur_from·(1-e)^BLUR_DECAY_EXP，σ 跌破阈值时 1-e 需小于 (阈值/blur_from)^(1/BLUR_DECAY_EXP)
    if cfg.blur_from > 0.0 {
        eps = eps.min((0.5 * SIGMA_MIN / cfg.blur_from).powf(1.0 / BLUR_DECAY_EXP));
    }
    let eps = eps.max(1e-4);

    // 二分里每一步又要二分求解贝塞尔。同一条曲线、同样的容差算过一次就记住：叶子每帧都要建一次样式，界面上的曲线就那么几条
    let key = (cfg.easing, eps);
    let hit = CUTOFF.with(|c| c.get().filter(|(k, _)| *k == key).map(|(_, v)| v));
    let settled = hit.unwrap_or_else(|| {
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..24 {
            let m = 0.5 * (lo + hi);
            if cfg.easing.eval(m) >= 1.0 - eps { hi = m } else { lo = m }
        }
        CUTOFF.with(|c| c.set(Some((key, hi))));
        hi
    });
    settled.max(cfg.opacity_stop)
}

thread_local! {
    /// 上一次算出的（曲线，容差）→ 落定点
    static CUTOFF: Cell<Option<((super::easing::Bezier, f32), f32)>> = const { Cell::new(None) };
}

/// 字素在入场动画里的角色
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// 有墨迹的字：滑入、去模糊
    Ink,
    /// 行内空白（空格、制表符、全角空格……）：没有墨迹。EachUnit 下与字一样占一个错峰位，
    /// 只占错峰位，不画任何东西
    Space,
    /// 换行与零宽字符（ZWSP、ZWJ、方向标记、BOM、变体选择符……）：看不见、不占宽度，
    /// 不占错峰位、不建字槽、光标不跟随，没有任何入场 / 退场动画
    Silent,
}

/// 默认可忽略（Default_Ignorable_Code_Point）与其余零宽格式字符：单独成一个字素时什么都不画
#[inline]
fn is_zero_width(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}'
        | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

/// 换行类字符（含 CR、分页、行 / 段分隔符）与其余控制字符：同样不画、不占位
#[inline]
fn is_break_or_control(c: char) -> bool {
    (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}')
}

#[inline]
pub fn unit_of(g: &str) -> Unit {
    let b = g.as_bytes();
    if let [c] = b {
        // ASCII 快路径：绝大多数字素走这里
        return match c {
            b' ' | b'\t' => Unit::Space,
            0..=0x1F | 0x7F => Unit::Silent,
            _ => Unit::Ink,
        };
    }
    // 控制字符（含换行）总是单独成一个字素（UAX#29 GB4/GB5，CR LF 除外），所以遇到第一个有墨迹的字符就可以下结论
    let mut space = false;
    for c in g.chars() {
        if is_break_or_control(c) {
            return Unit::Silent;
        }
        if is_zero_width(c) {
            continue;
        }
        if !c.is_whitespace() {
            return Unit::Ink;
        }
        space = true;
    }
    if space { Unit::Space } else { Unit::Silent }
}

/// text[..at] 里占序号的字素数；total 为整段的序号数（与 text 同步的调度表长度）。
/// at 落在后半段且在字素边界上时从尾部数：长文末尾打字、光标停在末尾时，逐帧的光标跟随与逐次按键的编辑定位
/// 都只切分 at 之后的一小段（64KB 的回复整段切分一次要过上万个字素）。不在字素边界上时两段分开数与整段数不一致，照常从头数
pub fn ordinals_before(text: &str, at: usize, total: usize, mode: StaggerMode) -> usize {
    let at = at.min(text.len());
    let from_tail = at * 2 > text.len()
        && text.is_char_boundary(at)
        && matches!(GraphemeCursor::new(at, text.len(), true).is_boundary(text, 0), Ok(true));
    if from_tail {
        total.saturating_sub(ordinals_in(&text[at..], mode))
    } else {
        ordinals_in(&text[..at], mode)
    }
}

/// 这个字素是否占一个错峰序号：有墨迹的字总是占；空格只在 EachUnit 下占；换行与零宽字符从不占。
/// 调度表、光标跟随、字素对齐、退场、密文虚化都按它数序号，必须同一口径
#[inline]
pub fn takes_ordinal(g: &str, mode: StaggerMode) -> bool {
    match unit_of(g) {
        Unit::Ink => true,
        Unit::Space => mode == StaggerMode::EachUnit,
        Unit::Silent => false,
    }
}

pub fn ordinals_in(text: &str, mode: StaggerMode) -> usize {
    text.graphemes(true).filter(|g| takes_ordinal(g, mode)).count()
}

fn count_ordinals(lines: &[TextBlock], mode: StaggerMode) -> usize {
    lines.iter().map(|l| ordinals_in(l.text.as_ref(), mode)).sum()
}

/// 切分一行字素，逐个记录 (行内字节偏移, 角色（不占序号的记为 Silent）, 错峰序号)，返回本行占用的序号数
fn segment_line(
    text: &str,
    mode: StaggerMode,
    ord_begin: u32,
    out: &mut Vec<(usize, Unit, u32)>,
) -> u32 {
    out.clear();
    let mut ordinal = ord_begin;
    for (byte, g) in text.grapheme_indices(true) {
        let unit = if takes_ordinal(g, mode) { unit_of(g) } else { Unit::Silent };
        out.push((byte, unit, ordinal));
        if unit != Unit::Silent {
            ordinal += 1;
        }
    }
    ordinal - ord_begin
}

/// 上一版布局的逐行文本与序号数。流式追加只改动末尾一两行，其余行文本不变，
/// 重建时直接沿用计数，省掉整条消息的字素切分（UAX#29 切分比逐字节比较慢一两个数量级）
struct PrevLines<'a> {
    lines: &'a [TextBlock],
    info: &'a [LineInfo],
}

impl PrevLines<'_> {
    #[inline]
    fn ords(&self, li: usize, text: &str) -> Option<u32> {
        let line = self.lines.get(li)?;
        let info = self.info.get(li)?;
        (line.text.as_ref() == text).then_some(info.ords)
    }
}

#[derive(Clone, Copy)]
pub struct GlyphInst {
    pub x: Px,
    pub y: Px,
    pub font_id: FontId,
    pub id: GlyphId,
    pub emoji: bool,
}

/// Layout::capture 取下的一个字素
pub struct Captured {
    /// 相对区间起点的字节偏移
    pub off: usize,
    /// 相对区间起点的错峰序号
    pub ord: u32,
    pub slot: Slot,
    /// x 相对字槽左缘
    pub glyphs: SmallVec<[GlyphInst; 2]>,
    pub ch: char,
}

#[derive(Clone, Copy)]
pub struct Slot {
    pub x: Px,
    pub row_top: Px,
    pub advance: Px,
    pub baseline: Px,
    pub glyph_start: u32,
    pub glyph_end: u32,
    pub ordinal: u32,
    /// 空格的字槽：没有字形（glyph_start == glyph_end），只占错峰位，不画任何东西
    pub space: bool,
    pub t0: f64,
    /// 颜色：Layout::palette 的下标，0 为默认颜色（Arranged::color）
    pub tint: u16,
}

/// 富文本（RunStyle 不止一段）的逐字颜色与行内底色。整形后的 TextBlock 不对外暴露各段颜色，
/// 静态绘制（line.paint）自己会按段着色，入场中逐字绘制时要靠这里查到每个字的颜色
#[derive(Default)]
pub struct Tints {
    /// (起始字节, 调色板下标)，按起始字节升序；空表示全文同一颜色
    starts: Vec<(usize, u16)>,
    /// 下标 0 占位（默认颜色）
    palette: Vec<Hsl>,
    /// 带底色的字节区间（行内代码）
    backgrounds: Vec<(usize, usize, Hsl)>,
    /// 带删除线的字节区间
    strikes: Vec<(usize, usize, Hsl)>,
}

impl Tints {
    pub fn from_runs(runs: &[RunStyle], default: Hsl) -> Self {
        let mut t = Self { palette: vec![default], ..Self::default() };
        if runs.len() <= 1 && runs.first().is_none_or(|r| r.deco.back.is_none() && r.deco.rule.is_none_or(|l| l.at != RuleAt::Through)) {
            return t;
        }
        let mut at = 0usize;
        for r in runs {
            let tint = if r.color == default {
                0
            } else {
                match t.palette.iter().position(|c| *c == r.color) {
                    Some(i) => i as u16,
                    None => {
                        t.palette.push(r.color);
                        (t.palette.len() - 1) as u16
                    }
                }
            };
            if t.starts.last().is_none_or(|l| l.1 != tint) {
                t.starts.push((at, tint));
            }
            if let Some(bg) = r.deco.back {
                t.backgrounds.push((at, at + r.len, bg));
            }
            if let Some(line) = r.deco.rule.filter(|l| l.at == RuleAt::Through) {
                t.strikes.push((at, at + r.len, line.color.unwrap_or(r.color)));
            }
            at += r.len;
        }
        if t.starts.iter().all(|s| s.1 == 0) {
            t.starts.clear();
        }
        t
    }

    #[inline]
    fn tint_at(&self, byte: usize) -> u16 {
        if self.starts.is_empty() {
            return 0;
        }
        let i = self.starts.partition_point(|s| s.0 <= byte);
        self.starts[i.saturating_sub(1)].1
    }
}

/// 行内代码的底色块比字宽出多少（px）；紧挨着别的字时收窄到这么多
const BG_PAD: f32 = 3.0;
const BG_PAD_TIGHT: f32 = 1.0;

/// 行内代码的底色块（相对元素原点）。入场中按区间第一个字的出场时刻淡入
pub struct BgRect {
    pub bounds: Rect<Px>,
    pub color: Hsl,
    /// 第一个字的出场时刻（与调度表同一时间轴）；非动画排版为负无穷
    pub t0: f64,
    /// 这一块覆盖的字的序号：色块只铺到已经开始入场的字（见 paint::paint_backgrounds）
    pub ordinal: u32,
    pub ord_end: u32,
}

pub struct LineInfo {
    pub top: Px,
    pub height: Px,
    pub slots: Range<usize>,
    pub t_min: f64,
    /// 本行最后一个字落定的时刻
    pub t_end: f64,
    /// 本行占用的错峰序号数，仅在 Layout::ords_mode 为 Some 时有效
    pub ords: u32,
}

pub struct Layout {
    pub lines: Vec<TextBlock>,
    pub info: Vec<LineInfo>,
    pub slots: Vec<Slot>,
    pub glyphs: Vec<GlyphInst>,
    pub end_time: f64,
    pub animated: bool,
    /// 有字还没轮到（时刻为 +∞，见 Schedule::gated）：end_time 不算它们，但也不能按“全部落定”画
    pub pending: bool,
    /// 与测量闭包同口径的整段尺寸（宽取各行 size 的最大值，高为各行之和）及其折行宽度
    size: Size<Px>,
    wrap_width: Option<Px>,
    /// 不折行时的尺寸：各行未折行宽度的最大值、逻辑行数 × 行高
    natural_width: Px,
    unwrapped_height: Px,
    /// info[*].ords 是按哪种错峰模式统计的；None 表示未统计（非动画构建或槽位超限中途退出）
    ords_mode: Option<StaggerMode>,
    /// 字槽颜色的调色板（下标 0 为默认颜色，不用）
    pub palette: Vec<Hsl>,
    pub backgrounds: Vec<BgRect>,
    pub strikes: Vec<BgRect>,
    /// 全文逐字的字槽：有选中渐变时逐字着色要用（入场完毕的行平时没有字槽）。第一次用到才取
    full: OnceCell<Rc<FullSlots>>,
    /// 每条视觉行的行顶和调度序号，包含已落定、没有字槽的行
    row_ordinals: OnceCell<Vec<(Px, Range<usize>)>>,
}

/// Layout::full_slots 的结果：字槽（文档顺序）与它们的字形
pub struct FullSlots {
    pub slots: Vec<Slot>,
    pub glyphs: Vec<GlyphInst>,
}

#[derive(Default)]
pub struct Schedule {
    pub times: Vec<f64>,
    /// 按行放行（见 text::LoadFeed）：新字先记成 +∞（还没轮到），露出来的行才排进加载的波里。
    /// 这时时刻表不再单调：往回翻时下面的行可能先排上
    pub gated: bool,
}

/// 新字之间的错峰间隔与压缩下限
#[inline]
pub fn stagger_of(cfg: &CharRiseConfig) -> (f64, f64) {
    let floor = f64::from(cfg.min_stagger).max(0.0);
    (f64::from(cfg.stagger).max(floor), floor)
}

impl Schedule {
    /// 第 ord 个字开始入场的时刻。reverse 时时刻表倒过来分给各字，起止时刻不变（见 CharRiseConfig::reverse）
    pub fn time_of(&self, ord: usize, reverse: bool) -> Option<f64> {
        let ord = if reverse { self.times.len().checked_sub(ord + 1)? } else { ord };
        self.times.get(ord).copied()
    }

    pub fn truncate(&mut self, n: usize) {
        self.times.truncate(n);
    }

    /// 恢复原版 28ms 严格等距字素波浪，积压超 1.4s 时在 horizon 均匀重排
    #[cfg(test)]
    pub fn sync(&mut self, n: usize, now: f64, cfg: &CharRiseConfig) {
        self.sync_after(n, now, cfg, f64::NEG_INFINITY);
    }

    /// 同 sync，新字最早从 floor 开始：Markdown 的各片叶子接力入场，后一片的新字排在前一片最后一个字之后
    pub fn sync_after(&mut self, n: usize, now: f64, cfg: &CharRiseConfig, floor_at: f64) {
        let have = self.times.len();
        if n <= have {
            self.truncate(n);
            return;
        }
        if self.gated {
            self.times.resize(n, f64::INFINITY);
            return;
        }

        let (stagger, floor) = stagger_of(cfg);
        let horizon = now + f64::from(cfg.max_total_delay).max(0.0);
        let add = n - have;
        // 积压上限（输入框）：还在排队的字连同新字，最晚在 now + max_backlog 开始，见 CharRiseConfig::max_backlog
        let latest = now + f64::from(cfg.max_backlog).max(0.0);
        for t in &mut self.times {
            *t = t.min(latest);
        }

        let mut t = self.times.last().map_or(now, |&last| last + stagger).max(floor_at).clamp(now, latest.max(now));
        t = self.join_burst(t, now, cfg);
        let step = if t + (add as f64 - 1.0) * stagger > horizon {
            ((horizon - t) / add as f64).clamp(floor, stagger)
        } else {
            stagger
        };

        self.times.reserve(add);
        for _ in 0..add {
            self.times.push(t);
            t += step;
        }
        self.catch_up(now, horizon, stagger, floor);
    }

    /// 新字的起始时刻：上一个字刚开始不到 burst_gap 时跟它同时开始。比的是整团第一个字的时刻（一团的时刻都相同），
    /// 所以一团最长 burst_gap，连续打字不会把后面的字一直并进一个早就走完的动画里
    fn join_burst(&self, t: f64, now: f64, cfg: &CharRiseConfig) -> f64 {
        match self.times.last() {
            Some(&last) if cfg.burst_gap > 0.0 && now - last < f64::from(cfg.burst_gap) => last,
            _ => t,
        }
    }

    fn catch_up(&mut self, now: f64, horizon: f64, stagger: f64, floor: f64) {
        let Some(&last) = self.times.last() else { return };
        if last <= horizon {
            return;
        }
        let first = self.times.partition_point(|&t| t <= now);
        let pending = self.times.len() - first;
        if pending == 0 {
            return;
        }
        let start = self.times[first].clamp(now, horizon.max(now));
        let step = if pending > 1 {
            ((horizon - start) / (pending - 1) as f64).clamp(floor, stagger)
        } else {
            stagger
        };
        let mut t = start;
        for slot in &mut self.times[first..] {
            let v = slot.min(t);
            *slot = v;
            t = v + step;
        }
    }

    /// 中段编辑：保留前 keep 个序号的时刻，原先紧随其后的 old_mid 个换成 mid，其余（后缀）原样保留。
    /// mid 中 Some 沿用已有的时刻（输入法预编辑里已经出现过的字），None 的新字重新排期。
    /// 输入框里在中间插字 / 删字时，后面已入场的字不重播动画，只有新字入场。
    /// 新字紧接前文仍在飞行中的字排队（与 sync 同口径），保持连续打字的波浪节奏
    pub fn splice_with(
        &mut self,
        keep: usize,
        old_mid: usize,
        mid: &[Option<f64>],
        now: f64,
        cfg: &CharRiseConfig,
    ) {
        let have = self.times.len();
        let keep = keep.min(have);
        let cut = (keep + old_mid).min(have);
        let tail = self.times.split_off(cut);
        self.truncate(keep);

        let added = mid.iter().filter(|m| m.is_none()).count();
        let (stagger, floor) = stagger_of(cfg);
        let horizon = now + f64::from(cfg.max_total_delay).max(0.0);
        // 积压上限：前文还在排队的字连同新字，最晚在 now + max_backlog 开始
        let latest = now + f64::from(cfg.max_backlog).max(0.0);
        if added > 0 {
            for t in &mut self.times {
                *t = t.min(latest);
            }
        }
        let mut t = self.times.last().map_or(now, |&last| last + stagger).clamp(now, latest.max(now));
        t = self.join_burst(t, now, cfg);
        let step = if added > 1 && t + (added as f64 - 1.0) * stagger > horizon {
            ((horizon - t) / (added as f64 - 1.0)).clamp(floor, stagger)
        } else {
            stagger
        };
        self.times.reserve(mid.len() + tail.len());
        for m in mid {
            match *m {
                Some(old) => self.times.push(old),
                None => {
                    self.times.push(t);
                    t += step;
                }
            }
        }
        self.times.extend(tail);
    }

    pub fn mark_done(&mut self, n: usize, now: f64, cfg: &CharRiseConfig) {
        let past = now - f64::from(cfg.duration) - 1.0;
        self.times.clear();
        self.times.resize(n, past);
    }
}

#[derive(Clone, PartialEq)]
pub struct LayoutKey {
    pub font: Typeface,
    pub font_size: Px,
    pub line_height: Px,
    pub width: Px,
    pub shape_cfg: (StaggerMode, usize),
    /// 富文本各段样式的签名：文字不变、样式变了也要重新整形
    pub runs_sig: u64,
    /// 默认文字颜色。落定的字由整形结果（TextBlock）直接绘制，颜色在整形时就写进去了：
    /// 颜色变了（输入框进出视觉小说页面时换成浅色字）不重建的话，旧字一直是旧颜色，下次打字重建时才一下子变过来
    pub color: Hsl,
}

impl Layout {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        mut lines: Vec<TextBlock>,
        key: &LayoutKey,
        style: &Style,
        schedule: &mut Schedule,
        now: f64,
        animate: bool,
        mut prev: Option<Rc<Layout>>,
        tints: &Tints,
        floor_at: f64,
    ) -> Self {
        let line_height = key.line_height;
        let cfg = &style.cfg;
        let mode = cfg.stagger_mode;
        for line in &mut lines {
            line.set_block_width(key.width);
        }

        // 上一版只读借用其逐行文本与计数，用于跳过未变化行；
        // 槽位与字形缓冲仅在无其他持有者（本帧测量闭包可能还拿着一份）时接管复用
        let (mut slots, mut glyphs) = prev
            .as_mut()
            .and_then(Rc::get_mut)
            .map(|p| (std::mem::take(&mut p.slots), std::mem::take(&mut p.glyphs)))
            .unwrap_or_default();
        slots.clear();
        glyphs.clear();
        if slots.capacity() > 8192 {
            slots.shrink_to(1024);
        }
        if glyphs.capacity() > 16384 {
            glyphs.shrink_to(2048);
        }

        let mut info = Vec::with_capacity(lines.len());
        let mut top = Px(0.0);
        let (mut width, mut natural_width, mut unwrapped_height) = (Px(0.0), Px(0.0), Px(0.0));
        for line in &lines {
            let s = line.size(line_height);
            info.push(LineInfo {
                top,
                height: s.height,
                slots: 0..0,
                t_min: f64::NEG_INFINITY,
                t_end: f64::NEG_INFINITY,
                ords: 0,
            });
            top += s.height;
            width = width.max(s.width);
            natural_width = natural_width.max(line.shape.width);
            unwrapped_height += line_height;
        }
        let wrap_width = lines.first().and_then(|l| l.width);

        let mut layout = Layout {
            lines,
            info,
            slots,
            glyphs,
            end_time: 0.0,
            animated: false,
            pending: false,
            size: Size::new(width, top),
            wrap_width,
            natural_width,
            unwrapped_height,
            ords_mode: None,
            palette: tints.palette.clone(),
            backgrounds: Vec::new(),
            strikes: Vec::new(),
            full: OnceCell::new(),
            row_ordinals: OnceCell::new(),
        };
        layout.backgrounds = layout.background_rects(&tints.backgrounds, key, mode, false);
        layout.strikes = layout.background_rects(&tints.strikes, key, mode, true);

        if !animate {
            let n = count_ordinals(&layout.lines, mode);
            schedule.mark_done(n, now, cfg);
            return layout;
        }

        let settle = f64::from(style.settle);
        let prev = prev
            .as_deref()
            .filter(|p| p.ords_mode == Some(mode))
            .map(|p| PrevLines { lines: &p.lines, info: &p.info });
        // 跳过已放完的行时看的是各字实际的时刻（见 time_of）
        let flipped: Vec<f64> = if cfg.reverse { schedule.times.iter().rev().copied().collect() } else { Vec::new() };
        let times = if cfg.reverse { &flipped } else { &schedule.times };
        let ordinals = layout.collect_slots(line_height, mode, cfg.max_slots, times, now - settle, prev.as_ref(), tints);
        let Some(ordinals) = ordinals else {
            layout.clear_slots();
            let n = count_ordinals(&layout.lines, mode);
            schedule.mark_done(n, now, cfg);
            return layout;
        };
        layout.ords_mode = Some(mode);

        schedule.sync_after(ordinals as usize, now, cfg, floor_at);
        layout.retime(schedule, style, now);
        layout
    }

    /// 只改尚未入场的时刻时，复用分行、字槽、字形和装饰。
    pub(super) fn retime(&mut self, schedule: &Schedule, style: &Style, now: f64) {
        let cfg = &style.cfg;
        let settle = f64::from(style.settle);
        for bg in self.backgrounds.iter_mut().chain(&mut self.strikes) {
            bg.t0 = schedule.time_of(bg.ordinal as usize, cfg.reverse).unwrap_or(now);
        }
        if self.slots.is_empty() {
            return;
        }

        let mut t_end = f64::NEG_INFINITY;
        let mut pending = false;
        for li in 0..self.info.len() {
            let range = self.info[li].slots.clone();
            if range.is_empty() {
                continue;
            }
            let (mut lo, mut hi, mut waits) = (f64::INFINITY, f64::NEG_INFINITY, false);
            for slot in &mut self.slots[range] {
                slot.t0 = schedule.time_of(slot.ordinal as usize, cfg.reverse).unwrap_or(now);
                lo = lo.min(slot.t0);
                if slot.t0.is_finite() {
                    hi = hi.max(slot.t0 + settle);
                } else {
                    waits = true;
                }
            }
            pending |= waits;
            self.info[li].t_min = lo;
            // 还有字没轮到的行不算画完：逐字画，没轮到的不画
            self.info[li].t_end = if waits { f64::INFINITY } else { hi };
            t_end = t_end.max(hi);
        }
        self.end_time = t_end;
        self.pending = pending;
        self.animated = true;
    }

    /// 此刻（排版时间轴）所有的字都落定了：可以整行静态绘制
    pub fn settled_at(&self, t: f64) -> bool {
        !self.animated || (t >= self.end_time && !self.pending)
    }

    pub fn row_ordinals(&self, line_height: Px, mode: StaggerMode) -> &[(Px, Range<usize>)] {
        if self.ords_mode != Some(mode) {
            return &[];
        }
        self.row_ordinals.get_or_init(|| {
            let mut rows = Vec::new();
            let mut ordinal = 0;
            for (line, info) in self.lines.iter().zip(&self.info) {
                let mut units = line.text.as_ref().grapheme_indices(true).peekable();
                for (row, (_, _, _, end)) in line.spans().into_iter().enumerate() {
                    let start = ordinal;
                    while let Some((_, g)) = units.next_if(|&(at, _)| at < end) {
                        ordinal += usize::from(takes_ordinal(g, mode));
                    }
                    if start != ordinal {
                        rows.push((info.top + line_height * row as f32, start..ordinal));
                    }
                }
            }
            rows
        })
    }

    /// 字节位置 at 此刻的排版位置：(行内 x，所在视觉行的顶边)，与 Slot::x / row_top 同一坐标系
    pub fn position_of(&self, at: usize, line_height: Px) -> Option<(Px, Px)> {
        let mut start = 0usize;
        for (line, info) in self.lines.iter().zip(&self.info) {
            let end = start + line.text.len();
            if at <= end {
                let p = line.point_at(at.checked_sub(start)?, line_height)?;
                return Some((p.x, info.top + p.y));
            }
            start = end + 1;
        }
        None
    }

    /// 字节位置 at 所在的段落含从右到左的文字
    pub fn bidi_at(&self, at: usize) -> bool {
        let mut start = 0usize;
        for line in &self.lines {
            let end = start + line.text.len();
            if at <= end {
                return line.is_bidi();
            }
            start = end + 1;
        }
        false
    }

    pub fn full_slots(&self, line_height: Px, mode: StaggerMode) -> Rc<FullSlots> {
        self.full
            .get_or_init(|| {
                let (mut slots, mut glyphs) = (Vec::new(), Vec::new());
                self.visit_captured(0, usize::MAX, line_height, mode, |c| {
                    let start = glyphs.len() as u32;
                    glyphs.extend(c.glyphs.iter().map(|g| GlyphInst { x: c.slot.x + g.x, ..*g }));
                    slots.push(Slot { glyph_start: start, glyph_end: glyphs.len() as u32, ordinal: c.ord, ..c.slot });
                });
                Rc::new(FullSlots { slots, glyphs })
            })
            .clone()
    }

    /// 字节区间 [a, b) 内各可见字素此刻的字槽（行内 x、行顶、宽、基线）与字形，删除时据此留下退场的副本。
    /// 返回 (字素相对 a 的字节偏移, 字槽, 字形（x 相对字槽左缘）, 字素首字符)
    pub fn capture(&self, a: usize, b: usize, line_height: Px, mode: StaggerMode) -> Vec<Captured> {
        let mut out = Vec::new();
        self.visit_captured(a, b, line_height, mode, |c| out.push(c));
        out
    }

    fn visit_captured(&self, a: usize, b: usize, line_height: Px, mode: StaggerMode, mut visit: impl FnMut(Captured)) {
        let mut start = 0usize;
        let mut ord = 0u32;
        let mut placed = Vec::new();
        for (line, info) in self.lines.iter().zip(&self.info) {
            let text = line.text.as_ref();
            let end = start + text.len();
            if end < a {
                start = end + 1;
                continue;
            }
            if start >= b {
                break;
            }
            let ul = &line.shape;
            let baseline = (line_height - ul.ascent - ul.descent) * 0.5 + ul.ascent;
            // 按字形顺序走一遍，记下每个字形所在的视觉行与行内 x（与 collect_slots 同样处理软折行）
            placed.clear();
            let mut row = 0usize;
            for (k, glyph) in ul.stamps.iter().enumerate() {
                if line.rows.get(row + 1).is_some_and(|r| r.glyph == k) {
                    row += 1;
                }
                let g = GlyphInst {
                    x: line.visual_x(k).unwrap_or(glyph.at.x - line.rows[row].x),
                    y: glyph.at.y,
                    font_id: ul.font_of(glyph),
                    id: glyph.glyph,
                    emoji: glyph.emoji,
                };
                placed.push((glyph.byte, row, g));
            }
            // 只留下落在删除区间里的字形：长行里删几个字时，逐字归属不必每次扫一遍整行
            let (lo, hi) = (a.saturating_sub(start), b - start);
            placed.retain(|p| p.0 >= lo && p.0 < hi);
            // 从左到右的文字字形按字节位置排好序，取每个字素的字形不必扫一遍整行
            let sorted = placed.windows(2).all(|w| w[0].0 <= w[1].0);
            // 区间之前的字素不必切分：从区间起点开始（不在字素边界上时退回整行，与逐个跳过的结果一致）
            let from = a.saturating_sub(start).min(text.len());
            let on_boundary = text.is_char_boundary(from)
                && matches!(GraphemeCursor::new(from, text.len(), true).is_boundary(text, 0), Ok(true));
            let from = if on_boundary { from } else { 0 };
            for (relative, g) in text[from..].grapheme_indices(true) {
                let off = from + relative;
                let at = start + off;
                if at >= b {
                    break;
                }
                if at < a || !takes_ordinal(g, mode) {
                    continue;
                }
                let space = unit_of(g) == Unit::Space;
                let next = off + g.len();
                let this_ord = ord;
                ord += 1;
                let mine: SmallVec<[(usize, usize, GlyphInst); 2]> = if sorted {
                    let i = placed.partition_point(|p| p.0 < off);
                    placed[i..].iter().take_while(|p| p.0 < next).copied().collect()
                } else {
                    placed.iter().filter(|p| p.0 >= off && p.0 < next).copied().collect()
                };
                let Some(&(_, row, first)) = mine.first() else { continue };
                let slot = Slot {
                    x: first.x,
                    row_top: info.top + line_height * row as f32,
                    // 未折行坐标连续：两端之差就是字宽，折行处也成立
                    advance: (ul.x_at(next) - ul.x_at(off)).max(Px(0.0)),
                    baseline,
                    glyph_start: 0,
                    glyph_end: 0,
                    ordinal: 0,
                    space,
                    t0: 0.0,
                    tint: 0,
                };
                // 空格只留位置与宽度，不带字形
                let glyphs = if space {
                    SmallVec::new()
                } else {
                    mine.iter().map(|p| GlyphInst { x: p.2.x - first.x, ..p.2 }).collect()
                };
                visit(Captured { off: at - a, ord: this_ord, slot, glyphs, ch: g.chars().next().unwrap_or(' ') });
            }
            start = end + 1;
        }
    }

    /// 排版后最长一行的宽度
    pub fn content_width(&self) -> Px {
        self.size.width
    }

    /// 按测量宽度 wrap 重新整形时，若结果可由本布局确定，返回测量闭包应报告的尺寸：
    /// 不限宽或宽度容得下最长行时不会折行，尺寸只取决于逻辑行；否则折行宽度须与本布局一致
    pub fn measure_hit(&self, wrap: Option<Px>) -> Option<Size<Px>> {
        if wrap.is_none_or(|w| w >= self.natural_width) {
            Some(Size::new(self.natural_width, self.unwrapped_height))
        } else if wrap == self.wrap_width {
            Some(self.size)
        } else {
            None
        }
    }

    /// 带底色（strike 时为删除线）的区间逐行切成矩形（软折行处断开），并记下各自覆盖的字的序号
    fn background_rects(&self, spans: &[(usize, usize, Hsl)], key: &LayoutKey, mode: StaggerMode, strike: bool) -> Vec<BgRect> {
        if spans.is_empty() {
            return Vec::new();
        }
        let lh = key.line_height;
        let h = if strike { Px(1.0) } else { (key.font_size * 1.32).min(lh) };
        // 删除线的竖直位置：字身中间，比行的正中略低（字的重心在基线上方，行高的留白上下各半）
        let drop = if strike { key.font_size * 0.04 } else { Px(0.0) };
        let mut out = Vec::new();
        let (mut start, mut ord_begin) = (0usize, 0u32);
        // 区间按位置排好序：每行从落在它里面的第一段开始。一段文字里可能有上千段行内代码，
        // 每段都从行首数字素、每行都把所有区间走一遍的话，几十 KB 的回复第一帧能卡住两秒
        let mut first = 0usize;
        for (line, info) in self.lines.iter().zip(&self.info) {
            let text = line.text.as_ref();
            let end = start + text.len();
            first += spans[first..].partition_point(|s| s.1 <= start);
            // 接着上一段往后数（这一行里已经数到的字节位置、字素数）
            let (mut counted_to, mut counted) = (0usize, 0u32);
            for &(a, b, color) in &spans[first..] {
                if a >= end {
                    break;
                }
                let (a, b) = (a.max(start), b.min(end));
                if a >= b {
                    continue;
                }
                let (la, lb) = (a - start, b - start);
                let ul = &line.shape;
                counted += ordinals_in(&text[counted_to..la], mode) as u32;
                counted_to = la;
                let ordinal = ord_begin + counted;
                // 含从右到左的文字：同一视觉行里可能分成不连续的几块，不能逐字往右并
                if line.is_bidi() {
                    for (row, x0, x1) in line.range_rects(la, lb) {
                        let top = info.top + lh * row as f32 + (lh - h) * 0.5 + drop;
                        let pad = if strike { Px(0.0) } else { Px(BG_PAD) };
                        out.push(BgRect {
                            bounds: Rect::spanning(Point::new(x0 - pad, top), Point::new(x1 + pad, top + h)),
                            color,
                            t0: f64::NEG_INFINITY,
                            ordinal,
                            ord_end: ordinal,
                        });
                    }
                    continue;
                }
                // 逐字素取位置，同一视觉行的相邻字并成一块。各块只管自己这段字：折到下一行的那块等它自己的字开始才出现
                let mut cur: Option<(Px, Px, Px, usize, usize)> = None; // (行内 y, 左, 右, 字节范围)
                let mut prev_byte = la;
                let mut prev_ord = ordinal;
                let mut push = |r: (Px, Px, Px, usize, usize), out: &mut Vec<BgRect>| {
                    let top = info.top + r.0 + (lh - h) * 0.5 + drop;
                    prev_ord += ordinals_in(&text[prev_byte..r.3], mode) as u32;
                    let first = prev_ord;
                    let span_ords = ordinals_in(&text[r.3..r.4], mode) as u32;
                    prev_ord += span_ords;
                    prev_byte = r.4;
                    // 色块比字宽出一点，版面却没有为它留位置：紧挨着别的字时不往外伸，不然盖到邻字上
                    let clear = |c: Option<char>| c.is_none_or(char::is_whitespace);
                    let pad = |c: Option<char>| match (strike, clear(c)) {
                        (true, _) => Px(0.0),
                        (false, true) => Px(BG_PAD),
                        (false, false) => Px(BG_PAD_TIGHT),
                    };
                    let (left, right) = (pad(text[..r.3].chars().next_back()), pad(text[r.4..].chars().next()));
                    out.push(BgRect {
                        bounds: Rect::spanning(Point::new(r.1 - left, top), Point::new(r.2 + right, top + h)),
                        color,
                        t0: f64::NEG_INFINITY,
                        ordinal: first,
                        ord_end: first + span_ords,
                    });
                };
                for (gi, g) in text[la..lb].grapheme_indices(true) {
                    let (ga, gb) = (la + gi, la + gi + g.len());
                    let Some(p) = line.point_at(ga, lh) else { continue };
                    let w = (ul.x_at(gb) - ul.x_at(ga)).max(Px(0.0));
                    match &mut cur {
                        Some(c) if c.0 == p.y => {
                            c.2 = p.x + w;
                            c.4 = gb;
                        }
                        _ => {
                            if let Some(c) = cur.take() {
                                push(c, &mut out);
                            }
                            cur = Some((p.y, p.x, p.x + w, ga, gb));
                        }
                    }
                }
                if let Some(c) = cur {
                    push(c, &mut out);
                }
            }
            ord_begin += ordinals_in(text, mode) as u32;
            start = end + 1;
        }
        out
    }

    fn clear_slots(&mut self) {
        self.slots.clear();
        self.glyphs.clear();
        for i in &mut self.info {
            i.slots = 0..0;
            i.t_min = f64::NEG_INFINITY;
            i.t_end = f64::NEG_INFINITY;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_slots(
        &mut self,
        line_height: Px,
        stagger_mode: StaggerMode,
        max_slots: usize,
        times: &[f64],
        deadline: f64,
        prev: Option<&PrevLines<'_>>,
        tints: &Tints,
    ) -> Option<u32> {
        let Layout { lines, info, slots, glyphs, .. } = self;
        let mut graphemes: Vec<(usize, Unit, u32)> = Vec::new();
        let mut ordinal = 0u32;
        let mut line_start = 0usize;

        for (li, line) in lines.iter().enumerate() {
            let slot_begin = slots.len();
            let ord_begin = ordinal;
            let text = line.text.as_ref();
            let base = line_start;
            line_start += text.len() + 1;

            // 已入场完毕的行只需要序号数，不需要字素明细：能沿用上一版计数就不切分
            let reused = prev.and_then(|p| p.ords(li, text));
            let ords = match reused {
                Some(n) => n,
                None => segment_line(text, stagger_mode, ord_begin, &mut graphemes),
            };
            ordinal = ord_begin + ords;
            info[li].ords = ords;

            // 中段插字（Schedule::splice）后时刻不再单调：行尾的字早已入场，行中可能还有新字，
            // 只看行尾会把整行误判为已完成、新字直接静态弹出。先看行尾快速排除仍在飞行的行
            let line_done = ords == 0
                || times.get(ord_begin as usize..ordinal as usize).is_some_and(|ts| {
                    ts.last().is_some_and(|&t| t <= deadline) && ts.iter().all(|&t| t <= deadline)
                });
            if line_done {
                info[li].slots = slot_begin..slot_begin;
                continue;
            }
            if reused.is_some() {
                segment_line(text, stagger_mode, ord_begin, &mut graphemes);
            }

            let ul = &line.shape;
            let baseline = (line_height - ul.ascent - ul.descent) * 0.5 + ul.ascent;
            let mut row = 0usize;
            let mut open: Option<(usize, usize, Px)> = None;

            for (k, glyph) in ul.stamps.iter().enumerate() {
                let ux = glyph.at.x;
                let wrapped = line.rows.get(row + 1).is_some_and(|r| r.glyph == k);
                if wrapped {
                    row += 1;
                }

                // 字槽、字形的 x 是实际画的位置，宽度仍取逻辑坐标之差
                let vx = line.visual_x(k).unwrap_or(ux - line.rows[row].x);
                let gi = graphemes
                    .partition_point(|g| g.0 <= glyph.byte)
                    .saturating_sub(1);
                let (_, unit, ord) = graphemes.get(gi).copied().unwrap_or((0, Unit::Silent, 0));
                let continues =
                    !wrapped && unit != Unit::Silent && matches!(open, Some((_, ogi, _)) if ogi == gi);

                if !continues {
                    if let Some((si, _, oux)) = open.take() {
                        slots[si].advance = (ux - oux).max(Px(0.0));
                    }
                    // 不占序号的字素（换行、零宽字符，EachVisible 下的空白）不建字槽：静止时照常由整行绘制
                    if unit == Unit::Silent {
                        continue;
                    }
                    if slots.len() >= max_slots {
                        return None;
                    }
                    let g0 = glyphs.len() as u32;
                    let space = unit == Unit::Space;
                    slots.push(Slot {
                        x: vx,
                        row_top: info[li].top + line_height * row as f32,
                        advance: Px(0.0),
                        baseline,
                        glyph_start: g0,
                        glyph_end: g0,
                        ordinal: ord,
                        space,
                        t0: 0.0,
                        tint: tints.tint_at(base + glyph.byte),
                    });
                    open = Some((slots.len() - 1, gi, ux));
                }
                // 空格的字槽只记位置与宽度，不收字形
                if unit == Unit::Space {
                    continue;
                }

                glyphs.push(GlyphInst {
                    x: vx,
                    y: glyph.at.y,
                    font_id: ul.font_of(glyph),
                    id: glyph.glyph,
                    emoji: glyph.emoji,
                });
                if let Some((si, _, _)) = open {
                    slots[si].glyph_end = glyphs.len() as u32;
                }
            }
            if let Some((si, _, oux)) = open.take() {
                slots[si].advance = (ul.width - oux).max(Px(0.0));
            }
            info[li].slots = slot_begin..slots.len();
        }
        Some(ordinal)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::rise::text::common_suffix_len;

    /// 同样的配置共用一份，不同的各算各的
    #[test]
    fn styles_with_the_same_config_are_shared() {
        let cfg = CharRiseConfig::default();
        let a = Style::shared(cfg, 15.0, 1.0);
        assert!(Rc::ptr_eq(&a, &Style::shared(cfg, 15.0, 1.0)));
        assert!(!Rc::ptr_eq(&a, &Style::shared(cfg, 16.0, 1.0)));
        assert!(!Rc::ptr_eq(&a, &Style::shared(cfg, 15.0, 2.0)));
        assert!(!Rc::ptr_eq(&a, &Style::shared(CharRiseConfig::loading(), 15.0, 1.0)));
        let fresh = Style::new(cfg, 15.0, 1.0);
        assert_eq!((a.cutoff, a.settle), (fresh.cutoff, fresh.settle));
        // 再多也不会一直涨
        for i in 0..200 {
            let _ = Style::shared(cfg, 10.0 + i as f32, 1.0);
        }
        assert!(STYLES.with_borrow(Vec::len) <= STYLE_CACHE);
    }

    /// 中段插字只给新字排期，前后已入场的字保留原时刻
    #[test]
    fn splice_keeps_head_and_tail() {
        let cfg = CharRiseConfig::default();
        let stagger = f64::from(cfg.stagger);
        let mut s = Schedule { times: vec![0.0, 0.1, 0.2, 0.3], gated: false };
        s.splice_with(2, 0, &[None; 3], 5.0, &cfg);
        assert_eq!(s.times.len(), 7);
        assert_eq!(&s.times[..2], &[0.0, 0.1]);
        assert_eq!(&s.times[5..], &[0.2, 0.3]);
        for (k, &t) in s.times[2..5].iter().enumerate() {
            assert!((t - (5.0 + k as f64 * stagger)).abs() < 1e-9, "新字 {k} 排期 {t}");
        }
    }

    /// 往回滚的倒着扫：最后一个字最先开始，起止时刻不变
    #[test]
    fn reverse_sweep_starts_from_the_last_char() {
        let s = Schedule { times: vec![0.0, 0.1, 0.2], gated: false };
        assert_eq!(s.time_of(0, true), Some(0.2));
        assert_eq!(s.time_of(2, true), Some(0.0));
        assert_eq!(s.time_of(2, false), Some(0.2));
        assert_eq!(s.time_of(3, true), None);
    }

    /// 长文的加载波浪压缩在 max_total_delay 内扫完，不被默认的错峰下限拖长
    #[test]
    fn loading_wave_fits_horizon() {
        let cfg = CharRiseConfig::loading();
        let mut s = Schedule::default();
        s.sync(3000, 0.0, &cfg);
        let last = *s.times.last().unwrap();
        assert!(last <= f64::from(cfg.max_total_delay) + 1e-9, "最后一个字 {last}s 才开始");
    }

    /// 在末尾追加（打字的常见情形）同样受积压上限约束
    #[test]
    fn appended_typing_backlog_is_capped() {
        let cfg = CharRiseConfig { max_backlog: 0.0, ..CharRiseConfig::default() };
        let stagger = f64::from(cfg.stagger);
        let mut s = Schedule { times: vec![5.0, 5.0 + stagger], gated: false };
        s.sync(3, 5.005, &cfg);
        assert_eq!(s.times[1..], [5.005; 2]);
    }

    /// 打字快过错峰间隔：默认新字排在前一个字之后，设了积压上限的输入框里新字此刻就开始入场，
    /// 还在排队的字一并提前；一次插入多个字（粘贴）之间仍按 stagger 错峰
    #[test]
    fn typing_backlog_is_capped() {
        let queued = CharRiseConfig::default();
        let stagger = f64::from(queued.stagger);
        let mut s = Schedule::default();
        s.splice_with(0, 0, &[None], 5.0, &queued);
        s.splice_with(1, 0, &[None], 5.005, &queued);
        assert!((s.times[1] - (5.0 + stagger)).abs() < 1e-9, "默认排队");

        let capped = CharRiseConfig { max_backlog: 0.0, ..queued };
        let mut s = Schedule { times: vec![5.0, 5.0 + stagger, 5.0 + 2.0 * stagger], gated: false };
        s.splice_with(3, 0, &[None], 5.005, &capped);
        assert_eq!(s.times[1..], [5.005; 3], "积压的字连同新字此刻开始");
        s.splice_with(4, 0, &[None; 2], 5.01, &capped);
        assert!((s.times[5] - (5.01 + stagger)).abs() < 1e-9, "粘贴的一串字之间仍错峰");
    }

    /// 打字快过错峰间隔：字像常规速度的流式输出一样隔 stagger 出发，不并成一团；再快也只排到 max_backlog
    #[test]
    fn fast_typing_keeps_the_stream_rhythm() {
        let cfg = CharRiseConfig { max_backlog: 0.12, ..CharRiseConfig::default() };
        let stagger = f64::from(cfg.stagger);
        let mut s = Schedule::default();
        for i in 0..4 {
            s.splice_with(i, 0, &[None], 1.0 + i as f64 * 0.005, &cfg);
        }
        for w in s.times.windows(2) {
            assert!((w[1] - w[0] - stagger).abs() < 1e-9, "{:?}", s.times);
        }
        for i in 4..40 {
            s.splice_with(i, 0, &[None], 1.0 + i as f64 * 0.005, &cfg);
        }
        assert!(s.times[39] <= 1.0 + 39.0 * 0.005 + 0.12 + 1e-9, "积压封顶");
        assert!(s.times.windows(2).all(|w| w[1] > w[0]), "{:?}", s.times);
    }

    /// 中段删字：后面的字保留原时刻，不重播
    /// 间隔极短的几个字同时开始（一团），隔得久了另起一团；一团最长 burst_gap，不随连续打字一直延长
    #[test]
    fn close_chars_start_together() {
        let cfg = CharRiseConfig { stagger: 0.0, min_stagger: 0.0, max_backlog: 0.0, burst_gap: 0.08, ..CharRiseConfig::default() };
        let mut s = Schedule::default();
        s.sync(1, 1.0, &cfg);
        s.sync(2, 1.03, &cfg);
        s.sync(4, 1.06, &cfg);
        assert_eq!(s.times, [1.0; 4]);
        s.sync(5, 1.09, &cfg);
        assert_eq!(s.times[4], 1.09, "离这一团开始已超过 burst_gap");
        s.splice_with(5, 0, &[None], 1.12, &cfg);
        assert_eq!(s.times[5], 1.09);
    }

    #[test]
    fn splice_delete_keeps_tail() {
        let cfg = CharRiseConfig::default();
        let mut s = Schedule { times: vec![0.0, 0.1, 0.2, 0.3], gated: false };
        s.splice_with(1, 1, &[], 5.0, &cfg);
        assert_eq!(s.times, vec![0.0, 0.2, 0.3]);
    }

    fn follow_in(mode: StaggerMode, text: &str, cursor: usize, times: &[f64], elapsed: f64) -> Option<Vec<(usize, f32)>> {
        let cfg = CharRiseConfig { duration: 0.5, stagger_mode: mode, ..CharRiseConfig::default() };
        let mut st = Style::new(cfg, 15.0, 1.0);
        st.cutoff = 0.9;
        crate::rise::text::follow_chain(text, cursor, times, elapsed, &st).map(|c| c.into_vec())
    }

    /// 空白不占序号（EachVisible）时的光标跟随
    fn follow(text: &str, cursor: usize, times: &[f64], elapsed: f64) -> Option<Vec<(usize, f32)>> {
        follow_in(StaggerMode::EachVisible, text, cursor, times, elapsed)
    }

    /// 字素分类：空白（含全角空格、不换行空格）是空格；零宽字符与换行、控制字符静默；
    /// 带零宽连接符的 emoji、带组合音标的字母仍是有墨迹的字
    #[test]
    fn grapheme_units() {
        for g in [" ", "\t", "\u{3000}", "\u{00A0}", "\u{2009}"] {
            assert_eq!(unit_of(g), Unit::Space, "{g:?}");
        }
        for g in ["\u{200B}", "\u{200C}", "\u{200D}", "\u{2060}", "\u{FEFF}", "\u{200E}", "\u{00AD}", "\n", "\r\n", "\r", "\u{2028}", "\u{7}"] {
            assert_eq!(unit_of(g), Unit::Silent, "{g:?}");
        }
        for g in ["a", "你", "👨\u{200D}👩\u{200D}👧", "e\u{301}", "❤\u{FE0F}", "a\u{200C}"] {
            assert_eq!(unit_of(g), Unit::Ink, "{g:?}");
        }
    }

    /// 从尾部数与从头数的结果一致：任意字符边界（含落在字素中间的）上都与 ordinals_in(&text[..at]) 相同
    #[test]
    fn ordinals_before_matches_prefix_count() {
        let text = "ab c\u{200B}d e\u{301}f  👨\u{200D}👩\u{200D}👧 x\r\ny 中\u{3000}文\t🇨🇳🇯🇵 end";
        for mode in [StaggerMode::EachUnit, StaggerMode::EachVisible] {
            let total = ordinals_in(text, mode);
            for at in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
                assert_eq!(ordinals_before(text, at, total, mode), ordinals_in(&text[..at], mode), "{mode:?} at={at}");
            }
        }
    }

    /// 零宽空格在任何模式下都不占序号：前后的字照常紧接着错峰，不为它空等一拍
    #[test]
    fn zero_width_takes_no_ordinal() {
        for mode in [StaggerMode::EachUnit, StaggerMode::EachVisible] {
            assert_eq!(ordinals_in("a\u{200B}b", mode), 2);
            assert_eq!(ordinals_in("\u{200B}\u{FEFF}\u{2060}", mode), 0);
        }
        assert_eq!(ordinals_in("a b", StaggerMode::EachUnit), 3, "空格占一个错峰位");
        assert_eq!(ordinals_in("a b", StaggerMode::EachVisible), 2);
        // 光标停在零宽空格后面：它没有入场，光标跟着前面的 a
        let c = follow_in(StaggerMode::EachUnit, "a\u{200B}", 4, &[1.0], 1.1).unwrap();
        assert_eq!(c[0].0, 4);
        assert!((c[0].1 - 0.2).abs() < 1e-4, "取的是 a 的进度");
        assert_eq!(follow_in(StaggerMode::EachUnit, "a\u{200B}", 4, &[0.0], 5.0), None, "a 落定后光标不再为零宽空格动");
    }

    /// EachUnit：空格有自己的入场，光标贴着它前进；前面仍在飞的字一并列出
    #[test]
    fn caret_follows_typed_space() {
        let c = follow_in(StaggerMode::EachUnit, "ab ", 3, &[0.0, 0.0, 1.0], 1.1).unwrap();
        assert_eq!(c[0].0, 3);
        assert!((c[0].1 - 0.2).abs() < 1e-4, "取的是空格自己的进度");
        assert_eq!(c[1], (2, 0.9), "b 已落定，链在此结束");
        // 空格已落定、后面没有别的字：光标按逻辑位置
        assert_eq!(follow_in(StaggerMode::EachUnit, "ab ", 3, &[0.0, 0.0, 0.0], 5.0), None);
    }

    /// 光标紧前的字仍在滑入：首项贴着光标本身；前一个字仍在飞行时一并列出，供取最右者
    #[test]
    fn caret_follows_last_typed_char() {
        let c = follow("ab", 2, &[0.0, 1.0], 1.1).unwrap();
        assert_eq!(c[0].0, 2);
        assert!((c[0].1 - 0.2).abs() < 1e-4);
        assert_eq!(c[1], (1, 0.9), "a 已落定，链在此结束");
        // 空白随前一个字移动：b 之后的空格不单独成项
        assert_eq!(follow("ab ", 3, &[0.0, 1.0], 1.1).unwrap()[0].0, 3);
        // 本帧刚输入（起始时刻恰为 now）算作已出发
        assert_eq!(follow("ab", 2, &[0.0, 1.0], 1.0).unwrap()[0], (2, 0.0));
    }

    /// 连续快速输入：多个字同时在飞，按从后往前列出，每项延伸到后一个字的起点
    #[test]
    fn caret_chain_lists_in_flight_chars() {
        let c = follow("a b", 3, &[1.0, 1.1], 1.2).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].0, 3);
        assert_eq!(c[1].0, 2, "a 连同其后的空格延伸到 b 的起点");
        assert!(c[1].1 > c[0].1);
    }

    /// 粘贴时后面的字还没出发：首项停在最后一个已出发的字后面
    #[test]
    fn caret_waits_for_pending_wave() {
        let c = follow("abcd", 4, &[0.0, 0.03, 0.06, 0.09], 0.04).unwrap();
        assert_eq!(c[0].0, 2);
        assert_eq!(follow("abcd", 4, &[0.5, 0.6, 0.7, 0.8], 0.1).unwrap(), vec![(0, 0.9)]);
    }

    /// 全部落定、或只隔着换行时，光标按逻辑位置绘制
    #[test]
    fn caret_settled_or_after_newline_uses_logical_position() {
        assert_eq!(follow("ab", 2, &[0.0, 0.1], 5.0), None);
        assert_eq!(follow("ab\n", 3, &[0.0, 1.0], 1.1), None);
        assert_eq!(follow("你好", 2, &[0.0, 1.0], 1.1), None, "非字符边界");
    }

    /// 后缀切点落在多字节字符中间时退回字符边界
    #[test]
    fn suffix_respects_char_boundary() {
        assert_eq!(common_suffix_len("ab你好", "ax你好"), "你好".len());
        assert_eq!(common_suffix_len("é", "è"), 0);
        assert_eq!(common_suffix_len("", "abc"), 0);
    }
}
