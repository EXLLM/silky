//! 复制后的变色、朗读到哪亮到哪：算出各字此刻的变色程度（SelectTint），由 RiseText 绘制时混合

use std::ops::Range;
use std::rc::Rc;

use silky_flat::rise::config::StaggerMode;
use silky_flat::rise::select::SelectTint;
use silky_flat::rise::{ordinals_before, ordinals_in};
use silky_flat::Hsl;

/// 输入框与设置里的文本框都按这个模式排入场，序号与字槽对得上
const MODE: StaggerMode = StaggerMode::EachUnit;

/// 复制后的变色：被复制的字按流式输出过快时的节奏（错峰压缩，整段在 FLASH_SWEEP 内都出发）逐字重新入场，
/// 入场的模糊、位移、淡入都照 RiseText 自己的入场配置，换上复制色；停 FLASH_HOLD 后按同样的先后变回原来的颜色——
/// 变回去也是由虚到实：原来颜色的字从模糊、透明显出来，复制色在底下淡去（见 paint.rs 的 paint_tinted）。
/// 只记开始的时刻与被复制的范围 [from, from + total)（单位由调用方定：输入框按字的序号，回复按字节），
/// 各段文字（Markdown 的每片叶子）按自己在全文里的位置取各字的进度。
///
/// 朗读时（read）同一套动画跟着读到的位置走：读到哪个字，哪个字就换上复制色入场；读完（或停下）后停 READ_HOLD，
/// 再自开头往后依次变回去。读到的位置按音频播了多久折算（见 ReadFront）
#[derive(Clone, Debug)]
pub(crate) struct CopyFlash {
    at: f64,
    from: f32,
    total: f32,
    step: f32,
    read: Option<Rc<ReadFront>>,
}

const FLASH_SWEEP: f32 = 0.36;
const FLASH_STAGGER: f32 = 0.012;
const FLASH_HOLD: f32 = 0.9;
/// 变回原色（由虚到实）的时长
const FLASH_BACK: f32 = 0.6;
/// 读完之后停多久再变回去
const READ_HOLD: f32 = 1.2;
/// 接着上次停下的地方读：读过的那一段多久扫到停下的位置
const RESUME_SWEEP: f32 = 0.45;

/// 朗读读到了哪：按音频已经播出去的时长占全长的比例，折算成被朗读那一段里的位置。
/// 全长在音频收完之前不知道，先按文字估一个（见 crate::media::audio::estimate_secs），收到的比估的长时按收到的算；
/// 位置只往前走。各字开始变色的时刻按位置走过它的那一刻算（逐帧记下的轨迹里插值）
#[derive(Debug)]
pub(crate) struct ReadFront {
    progress: std::sync::Arc<crate::media::audio::Progress>,
    /// 按文字估的朗读时长（秒）
    est: f32,
    /// 接着上次停下的地方读：这次的音频从全文的这一成开始（见 resumed）
    base: f32,
    /// (时刻, 读到的位置)：位置从 0 数到 total
    track: std::cell::RefCell<Vec<(f64, f32)>>,
    /// 读完（或停下）的时刻
    fin: std::cell::Cell<Option<f64>>,
}

impl ReadFront {
    pub(crate) fn new(progress: std::sync::Arc<crate::media::audio::Progress>, est: f32) -> Self {
        Self { progress, est: est.max(0.5), base: 0.0, track: std::cell::RefCell::default(), fin: std::cell::Cell::new(None) }
    }

    /// 从全文的 base 成处接着读（est 为剩下那段的估计时长，total 为全文的长度）：读过的那一段在 RESUME_SWEEP 内
    /// 从头快速变色到停下的位置（像加载一样一路扫过去），之后跟着这次的音频往后走
    pub(crate) fn resumed(progress: std::sync::Arc<crate::media::audio::Progress>, est: f32, base: f32, now: f64, total: f32) -> Self {
        let base = if base.is_finite() { base.clamp(0.0, 1.0) } else { 0.0 };
        let f = Self { base, ..Self::new(progress, est) };
        if base > 0.0 {
            f.track.borrow_mut().extend([(now, 0.0), (now + f64::from(RESUME_SWEEP), base * total)]);
        }
        f
    }

    /// 此刻读到了全文的几成
    pub(crate) fn fraction(&self) -> f32 {
        let p = &self.progress;
        let played = p.played_secs();
        let total = p.total_secs().unwrap_or_else(|| self.est.max(p.received_secs()));
        let rest = if total <= 0.0 { 0.0 } else { (played / total).clamp(0.0, 1.0) };
        self.base + (1.0 - self.base) * rest
    }

    /// 记下此刻读到的位置（total 为被朗读那一段的长度）。只往前走，一帧只记一次
    fn sample(&self, now: f64, total: f32) {
        if self.fin.get().is_some() {
            return;
        }
        let pos = self.fraction() * total;
        let mut t = self.track.borrow_mut();
        match t.last() {
            Some(&(at, _)) if at >= now => {}
            Some(&(_, last)) if pos <= last => {}
            _ => t.push((now, pos)),
        }
    }

    /// 读完或停下：读完的话剩下的字一起亮起来（音频的输出有一点延迟，播完时位置往往还差一点）
    pub(crate) fn finish(&self, now: f64, total: f32) {
        if self.fin.get().is_some() {
            return;
        }
        if self.progress.complete() {
            let mut t = self.track.borrow_mut();
            if t.last().is_none_or(|l| l.1 < total) {
                t.push((now, total));
            }
        }
        self.fin.set(Some(now));
    }

    /// 读到位置 p（0..total）的时刻；还没读到为 None
    fn reached(&self, p: f32) -> Option<f64> {
        let t = self.track.borrow();
        let i = t.partition_point(|s| s.1 < p);
        let &(t1, p1) = t.get(i)?;
        Some(match i.checked_sub(1).map(|j| t[j]) {
            Some((t0, p0)) if p1 > p0 => t0 + (t1 - t0) * f64::from((p - p0) / (p1 - p0)),
            _ => t1,
        })
    }
}

impl CopyFlash {
    /// 从 now 开始；units_per_char 为一个字大约占几个单位（按字节计时取 3 左右），用来定错峰的间隔
    pub(crate) fn new(now: f64, from: usize, total: usize, units_per_char: f32) -> Self {
        let total = total.max(1) as f32;
        Self { at: now, from: from as f32, total, step: (FLASH_STAGGER / units_per_char.max(1e-3)).min(FLASH_SWEEP / total), read: None }
    }

    /// 朗读这一段：跟着 front 读到的位置变色
    pub(crate) fn reading(now: f64, total: usize, units_per_char: f32, front: Rc<ReadFront>) -> Self {
        Self { read: Some(front), ..Self::new(now, 0, total, units_per_char) }
    }

    pub(crate) fn front(&self) -> Option<&Rc<ReadFront>> {
        self.read.as_ref()
    }

    /// 朗读的这一段长度（与 ReadFront 的位置同一个单位）
    pub(crate) fn span(&self) -> f32 {
        self.total
    }

    /// 输入框、文本框里复制了 bytes 这一段：范围按字的序号算（与 SelectFade 同一套序号）
    pub(crate) fn for_text(text: &str, bytes: Range<usize>, now: f64) -> Self {
        let total = ordinals_in(text, MODE);
        let (from, to) = (ordinals_before(text, bytes.start, total, MODE), ordinals_before(text, bytes.end, total, MODE));
        Self::new(now, from, to.saturating_sub(from), 1.0)
    }

    /// 输入框、文本框的一帧：整段文字按序号取进度，叠在选中渐变之上
    pub(crate) fn tint_text(&self, now: f64, text: &str, color: Hsl, under: Option<SelectTint>) -> Option<SelectTint> {
        if !self.running(now) {
            return under;
        }
        self.tint(now, ordinals_in(text, MODE), |i| i as f32, color, under)
    }

    /// 最后一个字也变回原色的时刻（朗读还没结束时为无穷远）
    pub(crate) fn end(&self) -> f64 {
        let sweep = f64::from(self.step * self.total + FLASH_BACK);
        match &self.read {
            Some(r) => r.fin.get().map_or(f64::INFINITY, |f| f + f64::from(READ_HOLD) + sweep),
            None => self.at + f64::from(FLASH_HOLD) + sweep,
        }
    }

    pub(crate) fn running(&self, now: f64) -> bool {
        now < self.end()
    }

    /// 位置 p 上的字此刻的 (变色程度, 重新入场走了多久, 变回去的进度)。不在范围里（或还没读到）的为 (0, -1, 0)
    fn at_pos(&self, p: f32, now: f64) -> (f32, f32, f32) {
        if p < self.from || p >= self.from + self.total {
            return (0.0, -1.0, 0.0);
        }
        let order = self.step * (p - self.from);
        let (local, back) = match &self.read {
            None => {
                let local = (now - self.at) as f32 - order;
                (local, (local - FLASH_HOLD) / FLASH_BACK)
            }
            Some(r) => {
                let Some(t) = r.reached(p - self.from) else { return (0.0, -1.0, 0.0);
                };
                let back = r.fin.get().map_or(-1.0, |f| (now - f) as f32 - READ_HOLD - order);
                ((now - t) as f32, back / FLASH_BACK)
            }
        };
        // 变回去的那段颜色由 paint 交叉淡化（back），这里就算原来的颜色
        let k = if local <= 0.0 || back > 0.0 { 0.0 } else { 1.0 };
        (k, local, back)
    }

    /// 一段文字（n 个错峰序号，第 i 个字在 pos(i)）此刻的变色状态，叠在它原有的选中渐变 under 之上。走完了返回 under
    pub(crate) fn tint(&self, now: f64, n: usize, pos: impl Fn(usize) -> f32, color: Hsl, under: Option<SelectTint>) -> Option<SelectTint> {
        if !self.running(now) || n == 0 {
            return under;
        }
        if let Some(r) = &self.read {
            r.sample(now, self.total);
        }
        let mut amounts = Vec::with_capacity(n);
        let mut rise = Vec::with_capacity(n);
        let mut back = Vec::with_capacity(n);
        for i in 0..n {
            let (k, local, b) = self.at_pos(pos(i), now);
            let below = under.as_ref().and_then(|u| u.amounts.get(i).copied()).unwrap_or(0.0);
            amounts.push(k.max(below));
            rise.push(local);
            back.push(b);
        }
        Some(SelectTint { amounts: amounts.into(), color, removed: under.and_then(|u| u.removed), rise: Some(rise.into()), back: Some(back.into()), wave: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 复制变色：逐字出发、整段在 FLASH_SWEEP 内都出发，停一会儿再变回去，最后不再有着色；范围外的字不变
    #[test]
    fn copy_flash_sweeps_holds_and_returns() {
        let f = CopyFlash::new(10.0, 10, 1000, 1.0);
        let blue = silky_flat::hsl(0.6, 0.8, 0.5, 1.0);
        let pos = |i: usize| i as f32;
        let t = f.tint(10.0 + f64::from(FLASH_SWEEP) * 0.5, 1020, pos, blue, None).unwrap();
        assert!(t.amounts[10] == 1.0 && t.amounts[1009] == 0.0, "前面的字先变色");
        assert!(t.amounts[5] == 0.0 && t.amounts[1015] == 0.0, "范围外不变");
        let t = f.tint(10.0 + f64::from(FLASH_SWEEP + 0.01), 1020, pos, blue, None).unwrap();
        assert!(t.amounts[10..1010].iter().all(|a| *a == 1.0), "整段都出发了");
        assert!(f.tint(f.end() + 0.01, 1020, pos, blue, None).is_none());
        // 变回去时颜色交给 paint 由虚到实地交叉淡化：back 在 0..1 之间
        let mid = f.tint(f.end() - f64::from(FLASH_BACK) * 0.5, 1020, pos, blue, None).unwrap();
        let b = mid.back.as_ref().unwrap()[1009];
        assert!(b > 0.0 && b < 1.0 && mid.amounts[1009] == 0.0, "{b}");
        assert!(mid.back.as_ref().unwrap()[5] <= 0.0, "范围外不变");
    }

    /// 朗读：读到哪亮到哪，读完停一会儿再依次变回去
    #[test]
    fn reading_flash_follows_the_front() {
        let progress = std::sync::Arc::new(crate::media::audio::Progress::default());
        progress.set_rate(10);
        progress.set_total(100);
        let front = Rc::new(ReadFront::new(progress.clone(), 10.0));
        let f = CopyFlash::reading(0.0, 100, 1.0, front.clone());
        let blue = silky_flat::hsl(0.6, 0.8, 0.5, 1.0);
        let pos = |i: usize| i as f32;
        progress.add_played(50);
        let t = f.tint(1.0, 100, pos, blue, None).unwrap();
        let rise = t.rise.as_ref().unwrap();
        assert!(rise[10] >= 0.0 && rise[60] < 0.0, "读到一半：前一半出发了，后一半没有");
        let t = f.tint(2.0, 100, pos, blue, None).unwrap();
        assert!(t.amounts[10] == 1.0 && t.amounts[60] == 0.0);
        assert!(f.running(1e6), "没读完一直开着");
        progress.add_played(50);
        progress.mark_complete();
        front.finish(3.0, f.span());
        let t = f.tint(3.5, 100, pos, blue, None).unwrap();
        assert!(t.amounts[99] == 1.0, "读完了剩下的字一起亮起");
        assert!(f.running(3.0 + f64::from(READ_HOLD)) && !f.running(f.end() + 0.01));
        let t = f.tint(f.end() - 0.01, 100, pos, blue, None).unwrap();
        assert!(t.back.as_ref().unwrap()[0] >= 1.0 && t.back.as_ref().unwrap()[99] > 0.0, "读完停一会儿再自开头往后变回去");
    }

    /// 接着停下的地方读：读过的那一段在 RESUME_SWEEP 内扫到停下的位置，之后跟着这次的音频走；读到的比例从停下处算起
    #[test]
    fn resumed_reading_sweeps_to_the_pause_then_follows() {
        let progress = std::sync::Arc::new(crate::media::audio::Progress::default());
        progress.set_rate(10);
        progress.set_total(100);
        let front = Rc::new(ReadFront::resumed(progress.clone(), 10.0, 0.4, 0.0, 100.0));
        let f = CopyFlash::reading(0.0, 100, 1.0, front.clone());
        let blue = silky_flat::hsl(0.6, 0.8, 0.5, 1.0);
        let pos = |i: usize| i as f32;
        let t = f.tint(f64::from(RESUME_SWEEP) * 0.5, 100, pos, blue, None).unwrap();
        let rise = t.rise.as_ref().unwrap();
        assert!(rise[5] >= 0.0 && rise[35] < 0.0, "扫到一半：前面的出发了，靠近停下处的还没有");
        let t = f.tint(f64::from(RESUME_SWEEP) + 0.5, 100, pos, blue, None).unwrap();
        assert!(t.amounts[39] == 1.0 && t.amounts[45] == 0.0, "扫到停下的地方就停住，等音频");
        progress.add_played(50);
        assert!((front.fraction() - 0.7).abs() < 1e-4, "{}", front.fraction());
        let t = f.tint(2.0, 100, pos, blue, None).unwrap();
        assert!(t.rise.as_ref().unwrap()[65] >= 0.0 && t.rise.as_ref().unwrap()[75] < 0.0);
    }
}
