//! 选中文字的颜色渐变：选中的字渐变成蓝色；取消选择时自选区末尾向开头依次渐变回原来的颜色。
//!
//! 每个字（按错峰序号）各有一段独立的渐变，选区变化时只有进出选区的字重新起步，都从此刻的颜色出发、接着此刻变色的速度
//! （四次，见 ease.rs），拖选来回移动、取消到一半又选中都不会跳色，也不会先停一下再往回变。这里只算各字的选中程度，颜色由 RiseText 绘制时混合（见 paint.rs）

use std::ops::Range;
use std::rc::Rc;

use crate::Hsl;

use super::config::StaggerMode;
use super::layout::{ordinals_before, ordinals_in};
use crate::ease::{Curve, Track};
use crate::rise::smootherstep;

/// 输入框与设置里的文本框都按这个模式排入场，序号与字槽对得上
const MODE: StaggerMode = StaggerMode::EachUnit;
/// 单个字渐变成蓝色、渐变回去的时长
const FADE_IN: f32 = 0.2;
const FADE_OUT: f32 = 0.28;
/// 相邻两个字起步的间隔；字多时压缩，整段在 SWEEP 秒内都起步
const STAGGER: f32 = 0.016;
const SWEEP: f32 = 0.32;

/// 一个字的渐变：形状与 smootherstep 相近（中点斜率同为 1.875）、两头都静止的 cubic-bezier。
/// 以前就是 smootherstep，可它只能从静止起步：变到一半反过来时先停住、再往回加速，颜色在那一顿
const EASE: Curve = Curve::new(0.47, 0.0, 0.53, 1.0);

#[derive(Clone, Copy)]
struct Fade {
    k: Track,
    /// 朝哪变、什么时候起步（排队用）
    to: f32,
    at: f64,
}

impl Fade {
    const OFF: Self = Self { k: Track::rest(0.0), to: 0.0, at: 0.0 };

    fn value(&self, now: f64) -> f32 {
        // 折回时顺着惯性可能略过一点端点：选中程度不外推
        self.k.value(now).clamp(0.0, 1.0)
    }
}

/// 交给 RiseText 绘制的一帧选中状态
#[derive(Clone)]
pub struct SelectTint {
    /// 各字（按错峰序号）的选中程度
    pub amounts: Rc<[f32]>,
    /// 选中的字的颜色
    pub color: Hsl,
    /// 本帧文本刚变化时，变化之前各字的选中程度：删掉的字带着此刻的颜色退场
    pub removed: Option<Rc<[f32]>>,
    /// 复制变色：各字（按错峰序号）重新入场已走了多久（秒，没轮到为负）。
    /// 走在入场动画里的字按 RiseText 自己的入场形态（模糊、位移、淡入）换上新颜色，原来的颜色在底下淡出
    pub rise: Option<Rc<[f32]>>,
    /// 复制变色变回去的进度（按错峰序号，0..1，没轮到为 0 以下）：原来的颜色由虚到实地显出来（同入场的模糊与淡入，不位移），
    /// 复制色在底下淡去
    pub back: Option<Rc<[f32]>>,
    /// 中断时扫过的波（见 Wave）：按字在窗口里的位置取进度，与序号无关
    pub wave: Option<Wave>,
}

/// 中断时扫过文字的一道波：自波源 (x, y)（窗口坐标）往上下两头同时漫开，扫到的字先糊开、换上 color，
/// 再由虚到实地清晰回来，颜色随后褪回原来的。t 为波出发后走了多久（秒，没出发为负）
#[derive(Clone, Copy, Debug)]
pub struct Wave {
    pub x: f32,
    pub y: f32,
    pub t: f32,
    pub color: Hsl,
}

impl Wave {
    /// 波前走多快（px/s）
    pub const SPEED: f32 = 1100.0;
    /// 横向的距离打这个折扣：同一行的字差不多一起被扫到，主要是往上、往下漫
    const ACROSS: f32 = 0.45;
    /// 糊开、清晰回来的时长
    const BLUR_IN: f32 = 0.16;
    const BLUR_OUT: f32 = 0.55;
    /// 换上颜色的时长、停多久、褪回去的时长
    const TINT_IN: f32 = 0.24;
    const TINT_HOLD: f32 = 0.7;
    const TINT_OUT: f32 = 0.6;
    /// 一个字从被扫到到完全复原要多久
    pub const LIFE: f32 = Self::TINT_HOLD + Self::TINT_OUT;

    /// 离波源 reach 像素远的地方：一个字从被扫到起完全复原的时刻（相对出发）
    pub fn end_at(reach: f32) -> f32 {
        reach.max(0.0) / Self::SPEED + Self::LIFE
    }

    /// 中心在 (x, y) 的字此刻 (糊到几分, 变色几分)，都在 0..1
    pub fn at(&self, x: f32, y: f32) -> (f32, f32) {
        let d = ((x - self.x) * Self::ACROSS).hypot(y - self.y);
        let l = self.t - d / Self::SPEED;
        if l <= 0.0 || l >= Self::LIFE {
            return (0.0, 0.0);
        }
        let blur = smootherstep((l / Self::BLUR_IN).min(1.0)) * (1.0 - smootherstep(((l - Self::BLUR_IN) / Self::BLUR_OUT).clamp(0.0, 1.0)));
        let tint = smootherstep((l / Self::TINT_IN).min(1.0)) * (1.0 - smootherstep(((l - Self::TINT_HOLD) / Self::TINT_OUT).clamp(0.0, 1.0)));
        (blur, tint)
    }
}

#[derive(Default)]
pub struct SelectFade {
    fades: Vec<Fade>,
    /// 上次的选区（字节）与它对应的序号区间
    bytes: Option<Range<usize>>,
    range: Range<usize>,
    version: u64,
    /// 所有渐变都走完的时刻
    until: f64,
    /// 当前仍有排队等待起步（at > now）的索引包络区间，避免 start 全量扫描 fades
    queued: Range<usize>,
    removed: Option<Rc<[f32]>>,
    /// 静止时不必逐帧重新取值
    settled: Option<Rc<[f32]>>,
    /// 动画期间复用的选中程度切片缓冲
    scratch: Option<Rc<[f32]>>,
}

fn values(fades: &[Fade], now: f64) -> Rc<[f32]> {
    fades.iter().map(|f| f.value(now)).collect()
}

impl SelectFade {
    /// 每帧调用：对照此刻的文本与选区，进出选区的字开始渐变。selection 为字节区间
    pub fn sync(&mut self, text: &str, selection: Option<Range<usize>>, version: u64, now: f64) {
        self.removed = None;
        if version != self.version {
            self.version = version;
            // 字都换了位置：之前的渐变作废，删掉的字由 removed 带走颜色
            self.removed = self.fades.iter().any(|f| f.to > 0.0 || f.value(now) > 0.0).then(|| values(&self.fades, now));
            self.fades.clear();
            self.settled = None;
            self.scratch = None;
            self.queued = 0..0;
            self.bytes = None;
            self.range = 0..0;
        }
        let selection = selection.filter(|r| !r.is_empty());
        if selection == self.bytes {
            return;
        }
        let total = if self.fades.is_empty() { ordinals_in(text, MODE) } else { self.fades.len() };
        let to_ordinal = |at: usize| ordinals_before(text, at.min(text.len()), total, MODE);
        let new = selection.as_ref().map_or(0..0, |r| to_ordinal(r.start)..to_ordinal(r.end));
        let forward = match (&self.bytes, &selection) {
            // 往回拖：新选中的字自光标往回依次变蓝
            (Some(a), Some(b)) => a.start == b.start,
            _ => true,
        };
        if self.fades.len() != total {
            self.fades.resize(total, Fade::OFF);
        }
        let old = std::mem::replace(&mut self.range, new.clone());
        self.bytes = selection;
        self.settled = None;
        // 离开选区的字：每一段都自末尾向开头恢复
        for r in [old.start..old.end.min(new.start), old.start.max(new.end)..old.end] {
            if !r.is_empty() {
                self.start(r, 0.0, FADE_OUT, false, now);
            }
        }
        for r in [new.start..new.end.min(old.start), new.start.max(old.end)..new.end] {
            if !r.is_empty() {
                self.start(r, 1.0, FADE_IN, forward, now);
            }
        }
    }

    /// r 里的字朝 to 渐变，依次起步：forward 自开头往后，否则自末尾往前。
    ///
    /// 排在它们前面、朝同一个颜色去却还没起步的字（之前几次同向拖动排下的）与它们合成一队，从队头重新等距排开。
    /// 拖着选的时候越过换行（或一下跨过一串标点）会一次多出一大段，这一段按 SWEEP 错开、还在排队；
    /// 鼠标接着动一下只多一两个字，各排各的话这一两个字马上变色，抢在前面还没轮到的字之前，颜色就跳着走了
    fn start(&mut self, r: Range<usize>, to: f32, dur: f32, forward: bool, now: f64) {
        if now >= self.until {
            self.queued = 0..0;
        }
        let len = self.fades.len();
        let scan_start = self.queued.start.min(r.start);
        let scan_end = self.queued.end.min(len).max(r.end);
        let waiting = |f: &Fade| f.to == to && f.at > now;
        let mut head_at: Option<f64> = None;
        let mut wait_count = 0usize;
        if forward {
            for i in scan_start..r.start {
                if waiting(&self.fades[i]) {
                    head_at.get_or_insert(self.fades[i].at);
                    wait_count += 1;
                }
            }
        } else {
            for i in (r.end..scan_end).rev() {
                if waiting(&self.fades[i]) {
                    head_at.get_or_insert(self.fades[i].at);
                    wait_count += 1;
                }
            }
        }
        let total = wait_count + r.len();
        if total == 0 {
            return;
        }
        let head = head_at.unwrap_or(now).max(now);
        let step = STAGGER.min(SWEEP / total as f32);
        let mut order = 0usize;
        let r_start = r.start;
        let r_end = r.end;
        if forward {
            for i in scan_start..r_start {
                if waiting(&self.fades[i]) {
                    let at = head + f64::from(step * order as f32);
                    order += 1;
                    let f = self.fades[i];
                    self.fades[i] = Fade { k: f.k.carried(f.value(now), to, now, dur, (at - now) as f32, EASE), to, at };
                    self.until = self.until.max(at + f64::from(dur));
                }
            }
            for i in r {
                let at = head + f64::from(step * order as f32);
                order += 1;
                let f = self.fades[i];
                self.fades[i] = Fade { k: f.k.carried(f.value(now), to, now, dur, (at - now) as f32, EASE), to, at };
                self.until = self.until.max(at + f64::from(dur));
            }
        } else {
            for i in (r_end..scan_end).rev() {
                if waiting(&self.fades[i]) {
                    let at = head + f64::from(step * order as f32);
                    order += 1;
                    let f = self.fades[i];
                    self.fades[i] = Fade { k: f.k.carried(f.value(now), to, now, dur, (at - now) as f32, EASE), to, at };
                    self.until = self.until.max(at + f64::from(dur));
                }
            }
            for i in r.rev() {
                let at = head + f64::from(step * order as f32);
                order += 1;
                let f = self.fades[i];
                self.fades[i] = Fade { k: f.k.carried(f.value(now), to, now, dur, (at - now) as f32, EASE), to, at };
                self.until = self.until.max(at + f64::from(dur));
            }
        }
        if self.queued.is_empty() {
            self.queued = r_start..r_end;
        } else {
            self.queued.start = self.queued.start.min(r_start);
            self.queued.end = self.queued.end.max(r_end);
        }
    }

    pub fn animating(&self, now: f64) -> bool {
        now < self.until
    }

    /// 这一帧的选中状态；没有字处于选中或渐变中时为 None，RiseText 按整行绘制
    pub fn tint(&mut self, now: f64, color: Hsl) -> Option<SelectTint> {
        let amounts = if self.animating(now) {
            if let Some(slice) = self.scratch.as_mut().and_then(Rc::get_mut).filter(|s| s.len() == self.fades.len()) {
                for (dst, f) in slice.iter_mut().zip(&self.fades) {
                    *dst = f.value(now);
                }
                Rc::clone(self.scratch.as_ref().unwrap())
            } else {
                let v = values(&self.fades, now);
                self.scratch = Some(Rc::clone(&v));
                v
            }
        } else {
            self.settled.get_or_insert_with(|| values(&self.fades, now)).clone()
        };
        if !amounts.iter().any(|a| *a > 0.0) && self.removed.is_none() {
            return None;
        }
        Some(SelectTint { amounts, color, removed: self.removed.clone(), rise: None, back: None, wave: None })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn amounts(s: &mut SelectFade, now: f64) -> Vec<f32> {
        s.tint(now, Hsl::default()).map_or_else(Vec::new, |t| t.amounts.to_vec())
    }

    #[test]
    fn selected_text_fades_in_then_settles() {
        let mut s = SelectFade::default();
        s.sync("hello", Some(1..4), 1, 10.0);
        assert!(s.animating(10.0));
        assert!(amounts(&mut s, 10.0).is_empty(), "第一帧还是原来的颜色，不跳变");
        s.sync("hello", Some(1..4), 1, 11.0);
        assert!(!s.animating(11.0));
        assert_eq!(amounts(&mut s, 11.0), [0.0, 1.0, 1.0, 1.0, 0.0]);
    }

    #[test]
    fn deselect_restores_from_end_to_start() {
        let mut s = SelectFade::default();
        s.sync("abcdef", Some(0..6), 1, 0.0);
        s.sync("abcdef", None, 1, 5.0);
        let a = amounts(&mut s, 5.0 + f64::from(FADE_OUT) * 0.5);
        assert!(a.windows(2).all(|w| w[0] >= w[1]), "末尾先恢复：{a:?}");
        assert!(a[5] < a[0], "{a:?}");
        s.sync("abcdef", None, 1, 7.0);
        assert!(s.tint(7.0, Hsl::default()).is_none(), "恢复完不再逐字绘制");
    }

    #[test]
    fn dragging_only_touches_characters_that_changed() {
        let mut s = SelectFade::default();
        s.sync("abcdef", Some(0..3), 1, 0.0);
        s.sync("abcdef", Some(0..5), 1, 5.0);
        let a = amounts(&mut s, 5.0);
        assert_eq!(&a[..3], &[1.0; 3], "原本选中的字不重播");
        assert_eq!(&a[3..], &[0.0; 3]);
        // 收回一段：只有这段开始恢复，而且仍然自末尾向开头
        s.sync("abcdef", Some(0..2), 1, 10.0);
        let a = amounts(&mut s, 10.0 + f64::from(FADE_OUT) * 0.5);
        assert_eq!(&a[..2], &[1.0; 2]);
        assert!(a[4] <= a[3] && a[3] <= a[2] && a[4] < a[2], "{a:?}");
    }

    #[test]
    fn interrupted_fade_continues_from_current_colour() {
        let mut s = SelectFade::default();
        s.sync("a", Some(0..1), 1, 0.0);
        let mid = amounts(&mut s, f64::from(FADE_IN) * 0.5)[0];
        s.sync("a", None, 1, f64::from(FADE_IN) * 0.5);
        assert!((amounts(&mut s, f64::from(FADE_IN) * 0.5)[0] - mid).abs() < 1e-5);
    }

    #[test]
    fn edit_hands_colours_to_exiting_glyphs_once() {
        let mut s = SelectFade::default();
        s.sync("abc", Some(0..3), 1, 0.0);
        s.sync("", None, 2, 5.0);
        let t = s.tint(5.0, Hsl::default()).expect("这一帧要把颜色交给退场的字");
        assert_eq!(t.removed.as_deref(), Some(&[1.0, 1.0, 1.0][..]));
        s.sync("", None, 2, 5.1);
        assert!(s.tint(5.1, Hsl::default()).is_none());
    }

    /// 拖选越过换行时一下多出一整行，还在排队；接着多出的字排在它后面，不抢先变色
    #[test]
    fn dragging_on_keeps_queued_characters_in_order() {
        let text = "a".repeat(60);
        let mut s = SelectFade::default();
        s.sync(&text, Some(0..2), 1, 0.0);
        s.sync(&text, Some(0..40), 1, 1.0);
        s.sync(&text, Some(0..42), 1, 1.02);
        let at: Vec<f64> = s.fades[2..42].iter().map(|f| f.at).collect();
        assert!(at.windows(2).all(|w| w[0] <= w[1]), "按顺序起步：{at:?}");
        assert!(at[0] >= 1.0 && at[0] <= 1.02 + 1e-9, "队头不往后推：{}", at[0]);
        assert!(*at.last().unwrap() <= 1.02 + f64::from(SWEEP) + 1e-6, "整队仍在 SWEEP 内起步");
        // 往回拖（选区起点在动）：新选中的字自光标往回，接着排在前面还没轮到的字之后
        let mut s = SelectFade::default();
        s.sync(&text, Some(58..60), 1, 0.0);
        s.sync(&text, Some(20..60), 1, 1.0);
        s.sync(&text, Some(18..60), 1, 1.02);
        let at: Vec<f64> = s.fades[18..58].iter().map(|f| f.at).collect();
        assert!(at.windows(2).all(|w| w[0] >= w[1]), "自后往前起步：{at:?}");
        // 收回选区也一样：一次收回一大段之后再收一点，后收回的字排在后面
        let mut s = SelectFade::default();
        s.sync(&text, Some(0..60), 1, 0.0);
        s.sync(&text, Some(0..20), 1, 5.0);
        s.sync(&text, Some(0..18), 1, 5.02);
        let at: Vec<f64> = s.fades[18..60].iter().map(|f| f.at).collect();
        assert!(at.windows(2).all(|w| w[0] >= w[1]), "自末尾向开头恢复：{at:?}");
    }

    #[test]
    fn multibyte_ranges_map_to_ordinals() {
        let mut s = SelectFade::default();
        s.sync("你好吗", Some(3..6), 1, 0.0);
        s.sync("你好吗", Some(3..6), 1, 5.0);
        assert_eq!(amounts(&mut s, 5.0), [0.0, 1.0, 0.0]);
    }

    /// 中断的波：往上、往下同样快地漫开，扫到的字先糊开、变色，再清晰回来、褪回原色；同一行的字差不多一起
    #[test]
    fn wave_spreads_up_and_down_alike_then_clears() {
        let blue = crate::hsl(0.6, 0.8, 0.5, 1.0);
        let w = |t: f32| Wave { x: 100.0, y: 500.0, t, color: blue };
        let near = Wave::SPEED * 0.1;
        assert_eq!(w(0.0).at(100.0, 500.0), (0.0, 0.0), "还没出发");
        let (up, down) = (w(0.2).at(100.0, 500.0 - near), w(0.2).at(100.0, 500.0 + near));
        assert!(up.0 > 0.0 && up.1 > 0.0 && (up.0 - down.0).abs() < 1e-6 && (up.1 - down.1).abs() < 1e-6, "上下同时：{up:?} {down:?}");
        assert_eq!(w(0.2).at(100.0, 500.0 + Wave::SPEED * 0.3), (0.0, 0.0), "远处还没扫到");
        let side = w(0.2).at(100.0 + near, 500.0);
        assert!(side.0 > up.0 || side.1 > up.1, "横着扫得快一些：{side:?} {up:?}");
        let (b, k) = w(Wave::TINT_HOLD).at(100.0, 500.0);
        assert!(b < 0.05 && k > 0.99, "糊开的已清晰回来，颜色还停着：{b} {k}");
        assert_eq!(w(Wave::end_at(0.0)).at(100.0, 500.0), (0.0, 0.0), "复原");
        assert!(Wave::end_at(Wave::SPEED) > Wave::LIFE + 0.99);
    }
}
