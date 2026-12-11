//! 文字改了以后：退场的字、编辑的范围、新旧字素的对应。

use crate::{Hsl, Px};
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation;

use crate::rise::config::{CharRiseConfig, StaggerMode};
use crate::rise::constants::FINISH_EPS;
use crate::rise::layout::{ordinals_before, ordinals_in, takes_ordinal, GlyphInst, Layout, Schedule, Slot, Style};
use crate::rise::paint::{motion_at, visual_right};

use super::*;

/// 删掉字后整个词（或行尾的字）被拉回了上面的行：退场的字跟着删除处搬过去。留在原处的话，它们孤零零地悬在已经空了的那一行上、
/// 文字中间，光标也跟着停在那里，输入框要等它们退完才收回去。删除处被挤到下面的行时不搬，原处本来就是空的
pub(super) fn rebase_exits(exits: &mut [Exit], old: &Layout, new: &Layout, anchor: usize, lh: Px) {
    if old.bidi_at(anchor) {
        return;
    }
    let (Some(a), Some(b)) = (old.position_of(anchor, lh), new.position_of(anchor, lh)) else { return };
    if b.1 >= a.1 {
        return;
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    for x in exits.iter_mut().filter(|x| x.anchor == anchor) {
        x.slot.x += dx;
        x.slot.row_top += dy;
        for g in &mut x.glyphs {
            g.x += dx;
        }
    }
}

/// 退回到 anchor 的字此刻视觉右缘超出删除处多少：所有退场的字在删除处所在行上的最大值（见 RiseCache::exit_front）
pub(super) fn exit_edge(s: &RiseState, anchor: usize, el: f64, font_size: Px) -> Option<Px> {
    let (ax, row) = s.layout.as_ref()?.position_of(anchor, s.key.as_ref()?.line_height)?;
    let st = &*s.style;
    s.exits
        .iter()
        .filter(|x| x.anchor == anchor && x.slot.row_top == row)
        .filter_map(|x| visual_right(&x.slot, motion_at(st, x.progress(el, st), font_size)))
        .map(|r| r - ax)
        .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
}

/// 贴着退场的字的右缘走的东西（光标、删除处后面的字）相对删除处的位移：edge 为 exit_edge。
/// 字的右缘最后会滑过删除处、藏进前一个字身后，直接取 max(0, edge) 时一下刹停；
/// 这里用 softplus 软夹紧，在最后约 1px 内减速、平稳贴靠到删除处
pub(super) fn soft_edge(edge: Px) -> Px {
    const SOFT: f32 = 1.2;
    let d = f32::from(edge) / SOFT;
    let soft = if d > 20.0 { d } else { d.exp().ln_1p() };
    Px(SOFT * soft)
}

/// 前后缀比较定位不了的编辑：改的是一串相同字符里的一个，或者删掉的片段和后面的文字一样（"abcabc" 删掉前一半），
/// 比较的结果总是落在最靠后的位置，动画就跑到了后面。纯插入 / 纯删除时光标就停在编辑处，按光标定位。
/// 返回 (不变的前缀长度, 不变的后缀长度)
pub(super) fn edit_span(old: &str, new: &str, caret: Option<usize>) -> (usize, usize) {
    let pl = common_prefix_len(old, new);
    let sl = common_suffix_len(&old[pl..], &new[pl..]);
    if pl + sl != old.len() && pl + sl != new.len() {
        return (pl, sl);
    }
    let start = caret.and_then(|c| if new.len() > old.len() { c.checked_sub(new.len() - old.len()) } else { Some(c) });
    let (short, long) = if new.len() > old.len() { (old, new) } else { (new, old) };
    let d = long.len() - short.len();
    match start {
        Some(a) if short.is_char_boundary(a) && long.is_char_boundary(a) && long.is_char_boundary(a + d) && short[..a] == long[..a] && short[a..] == long[a + d..] => {
            (a, short.len() - a)
        }
        _ => (pl, sl),
    }
}

pub(super) struct Removed {
    /// 片段原先所在的字节位置
    pub(super) pos: usize,
    /// 被删时是否是输入法预编辑：只有预编辑被清空后重新写回才找回时刻
    pub(super) composed: bool,
    pub(super) text: String,
    pub(super) times: Vec<f64>,
    /// 删除时刻（与调度表同一时间轴）
    pub(super) at: f64,
}

/// 删除时留下的一个字：位置固定在删除前的地方（排版坐标），倒放入场动画退场
#[derive(Clone)]
pub(super) struct Exit {
    /// 删除处在当前文本中的字节位置（之后的编辑会随之平移）：它此刻的位置就是这个字要退回去的裁切线
    pub(super) anchor: usize,
    pub(super) slot: Slot,
    /// x 为排版坐标（与 slot.x 同一坐标系）
    pub(super) glyphs: SmallVec<[GlyphInst; 2]>,
    /// 倒放开始的时刻（调度表时间轴）
    pub(super) t: f64,
    /// 倒放起点：删除时这个字的入场进度
    pub(super) p0: f32,
    /// 倒放速度（入场速度的倍数）：连续删除时被催快，见 rush
    pub(super) rate: f32,
    pub(super) ch: char,
    /// 删除的时刻：预编辑被清空、紧接着又按原样写回时（见 RECALL_SEC），
    /// 写回的字找回了原来的入场时刻、照常显示，这些副本要撤掉，不与它们叠在一起
    pub(super) born: f64,
    /// 删除时这个字处于选中渐变中：带着那时的颜色退场；None 为文字的默认颜色
    pub(super) ink: Option<Hsl>,
}

/// 连续删除 / 删完接着打字时，之前还在退场的字至多再用这么久（秒）退完
pub(super) const EXIT_RUSH: f32 = 0.08;

impl Exit {
    /// 时刻 el 的进度：从 p0 按入场速度的 rate 倍倒退
    pub(super) fn progress(&self, el: f64, st: &Style) -> f32 {
        let back = ((el - self.t).max(0.0) as f32) * self.rate / st.cfg.duration.max(FINISH_EPS);
        self.p0 - back
    }

    /// 之后又有编辑：从此刻的形态接着倒放，但剩下的路至多再走 EXIT_RUSH 秒。
    /// 每个字倒放时先在原地变糊、最后才滑走，按原速一个个放完，连续删除时删除处后面会拖着一长串还没退掉的字，
    /// 贴着它们走的光标也被拖在后面；删完马上打字时新字又会和还没退掉的字叠在一起。
    /// 催快后只剩最近删的一两个字在退，文字与光标都跟得上手
    pub(super) fn rush(&mut self, el: f64, st: &Style) {
        let p = self.progress(el, st);
        let duration = st.cfg.duration.max(FINISH_EPS);
        let left = (self.t - el).max(0.0) as f32 + p * duration / self.rate;
        if left > EXIT_RUSH {
            self.p0 = p;
            self.t = el;
            self.rate = self.rate.max(p * duration / EXIT_RUSH);
        }
    }
}

/// 一次编辑：前缀 pl 字节不变，旧文本中其后 old_len 字节换成了新文本中的 new_len 字节。
/// recalled：插入的字找回了刚在同一处被清空的预编辑里的入场时刻
#[derive(Clone, Copy)]
pub(super) struct Edit {
    pub(super) pl: usize,
    pub(super) old_len: usize,
    pub(super) new_len: usize,
    pub(super) recalled: bool,
}

/// 退场中的字此刻的绘制数据（摆放时求出、绘制时画）
pub struct Ghost {
    pub slot: Slot,
    pub glyphs: SmallVec<[GlyphInst; 2]>,
    pub p: f32,
    /// 裁切线（排版坐标）：删除处此刻的位置，与排在它左边、仍在退场的字此刻右缘中的最大者
    pub clip: Px,
    pub ink: Option<Hsl>,
}

/// 预编辑被清空后多久内重写回来仍视为同一段（同一次按键的两条输入法事件可能落在相邻两帧）
pub(super) const RECALL_SEC: f64 = 0.3;
/// 字素对齐的规模上限（各自的可见字素数），预编辑远小于此；超出时不做对齐
pub(super) const MATCH_MAX: usize = 256;
/// 一次删掉的字超过这么多就不留退场副本（全选删除长文）：副本按排版逐字取下，太多时卡顿得不偿失
pub(super) const EXIT_MAX: usize = 400;

/// 新片段的每个可见字素若能与旧片段按顺序对齐（最长公共子序列），返回对上的旧字下标，否则为 None。
/// 拼音预编辑在输入过程中会被输入法重新切分（插入 / 挪动音节分隔符、改写中段），
/// 只按前后缀保留时，变化点之后已经出现过的字母会整段重播入场动画。old_n 为旧片段登记的入场时刻数
pub(super) fn match_graphemes(old: &str, old_n: usize, new: &str, mode: StaggerMode) -> Vec<Option<usize>> {
    let a: Vec<&str> = old.graphemes(true).filter(|g| takes_ordinal(g, mode)).collect();
    let b: Vec<&str> = new.graphemes(true).filter(|g| takes_ordinal(g, mode)).collect();
    let mut out = vec![None; b.len()];
    if a.is_empty() || b.is_empty() || a.len() > MATCH_MAX || b.len() > MATCH_MAX || a.len() != old_n {
        return out;
    }
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![0u16; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * (m + 1) + j] = if a[i] == b[j] {
                dp[(i + 1) * (m + 1) + j + 1] + 1
            } else {
                dp[(i + 1) * (m + 1) + j].max(dp[i * (m + 1) + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out[j] = Some(i);
            i += 1;
            j += 1;
        } else if dp[(i + 1) * (m + 1) + j] >= dp[i * (m + 1) + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// 文本变化时维护入场调度表：前后缀不变的字保留时刻，中段按需对齐或重新排期，并记下被删除的片段。
/// was_composing / compose 为上一次与本次排版时是否处于输入法组字中
#[allow(clippy::too_many_arguments)]
pub(super) fn track_edit(
    schedule: &mut Schedule,
    recent: &mut Option<Removed>,
    was_composing: bool,
    compose: bool,
    old: &str,
    new: &str,
    caret: Option<usize>,
    el: f64,
    config: &CharRiseConfig,
) -> Edit {
    let mode = config.stagger_mode;
    let (pl, sl) = edit_span(old, new, caret);
    let (old_mid, new_mid) = (&old[pl..old.len() - sl], &new[pl..new.len() - sl]);
    // 调度表此刻与 old 同步：长文末尾打字时从尾部数，不必每次按键把整段前缀切分一遍
    let keep = ordinals_before(old, pl, schedule.times.len(), mode);
    let old_ords = ordinals_in(old_mid, mode);
    // 组字刚结束的这一帧（回车上屏、选词提交）仍按组字处理：
    // 输入法先清空预编辑、下一帧才插入提交文本，或者直接用提交文本替换预编辑，
    // 此刻都已不在组字态，不对齐的话已经出现过的拼音会整段重播
    let composing = compose || was_composing;
    let removed = (!old_mid.is_empty()).then(|| Removed {
        pos: pl,
        composed: was_composing,
        text: old_mid.to_owned(),
        times: schedule.times.get(keep..keep + old_ords).map(<[f64]>::to_vec).unwrap_or_default(),
        at: el,
    });

    // 对齐来源：组字中（或刚结束）被替换掉的片段；本次是纯插入时，是刚在同一位置被清空的预编辑。
    // 没有光标的文字（流式输出的回复、对白）中间换了一段也对齐：Markdown 的标记到齐时样子会变（[链接](、$x^2$ 收尾时
    // 括号、美元符消失），留下来的字保留入场时刻，只有真正新出现的字入场，不把整段已经显示过的字重播一遍
    let source = if new_mid.is_empty() {
        None
    } else if let Some(r) = removed.as_ref() {
        (composing || caret.is_none()).then_some(r)
    } else {
        recent.as_ref().filter(|r| (r.composed || compose) && r.pos == pl && el - r.at <= RECALL_SEC)
    };
    let recalled = removed.is_none() && source.is_some();
    let mid = source.map(|r| {
        match_graphemes(&r.text, r.times.len(), new_mid, mode)
            .into_iter()
            .map(|i| i.map(|i| r.times[i]))
            .collect::<Vec<_>>()
    });
    let matched = mid.as_ref().is_some_and(|m| m.iter().any(Option::is_some));
    if let Some(mid) = mid.filter(|_| matched) {
        schedule.splice_with(keep, old_ords, &mid, el, config);
    } else if pl < old.len() {
        if sl == 0 {
            schedule.truncate(keep);
        } else {
            let added = vec![None; ordinals_in(new_mid, mode)];
            schedule.splice_with(keep, old_ords, &added, el, config);
        }
    }
    if removed.is_some() {
        *recent = removed;
    }
    Edit { pl, old_len: old_mid.len(), new_len: new_mid.len(), recalled: recalled && matched }
}
