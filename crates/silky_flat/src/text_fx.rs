//! 全局的文字动画（应用按设置定，见 set_text_fx）：普通的一段字（Ui::text 那几种）和应用写的换字（Ui::swap、换选中的 swap_recolor）
//! 都按它动，不用一处处改写法。字重新露出来（滚进视口的条目入场、新出现的字）、换了字、换了选中时：
//! - 加载波（wave）：新字一个字接一个地升起、由虚到实，同消息滚回视口时的重新加载；旧字直接没了；
//! - 换字（swap）：旧字飘走、新字升起；
//! - 两个都开：旧字照换字的样子飘走，新字按加载波进来。
//!
//! 都关着时字都直接换、直接出现

use std::cell::Cell;

/// 加载波每个字的样子：时长（秒）、相邻两个字（按一个字号宽算）错开的间隔（秒）、
/// 从多低升起（字号的倍数）、起始模糊 σ（逻辑像素）、走到几成时完全不透明、起始不透明度、
/// 起始时比落定的字小多少（比例：落定前过冲一点再回来）、起始时往左右错开多少（字号的倍数：相邻的字交替两边，落定时归位）
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TextWave {
    pub secs: f32,
    pub stagger: f32,
    pub rise: f32,
    pub blur: f32,
    pub opaque_at: f32,
    pub from: f32,
    pub shrink: f32,
    pub drift: f32,
}

impl Default for TextWave {
    fn default() -> Self {
        Self { secs: 0.7, stagger: 0.008, rise: 0.32, blur: 7.0, opaque_at: 0.55, from: 0.0, shrink: 0.12, drift: 0.12 }
    }
}

/// 一个字此刻的样子（都已乘上字号）：左右、上下挪多少，缩放多少（1 为原大小，绕字形原点），多透明，多糊
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct WordPose {
    pub dx: f32,
    pub dy: f32,
    pub scale: f32,
    pub alpha: f32,
    pub sigma: f32,
}

impl WordPose {
    /// 落定：与静止的字逐像素一致
    pub(crate) const REST: Self = Self { dx: 0.0, dy: 0.0, scale: 1.0, alpha: 1.0, sigma: 0.0 };

    /// 看得出是静止的字（按普通字画）
    pub(crate) fn is_rest(&self, device_scale: f32) -> bool {
        // σ 小于 0.24 个设备像素时，相邻纹素的高斯权重不足 0.00017。
        // 已经归位的字直接画，省掉尾段逐字的两遍卷积。
        self.alpha >= 0.999 && self.dx.abs() < 0.01 && self.dy.abs() < 0.01 && (self.scale - 1.0).abs() < 0.001 && self.sigma * device_scale < 0.24
    }
}

/// 轻微过冲的缓出（easeOutBack）：走到头前冲过一点再落回来
pub(crate) fn ease_back(t: f32) -> f32 {
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    let u = t.clamp(0.0, 1.0) - 1.0;
    1.0 + C3 * u * u * u + C1 * u * u
}

/// 看着算清楚的模糊 σ（逻辑像素）：haze 在这个尺度上按对数走
const HAZE_SEEN: f32 = 0.12;

/// 由糊到清：起始 σ0、进度 k（0..1）时的 σ。眼睛看清楚程度大致按 σ 的对数，σ 按线性（或缓出）退的话，
/// 看得出的那一截（σ 从半个像素到 0）挤在很短的一下里，像是忽然变清楚；这里在 ln(1 + σ/HAZE_SEEN) 上
/// 按 (1 − k)² 退：大的糊先退得快（那时字还淡），变清楚的那一截摊开，到 k = 1 时速度为 0、正好是 0
pub(crate) fn haze(sigma0: f32, k: f32) -> f32 {
    if sigma0 <= 0.0 {
        return 0.0;
    }
    let k = k.clamp(0.0, 1.0);
    let left = (1.0 - k) * (1.0 - k);
    HAZE_SEEN * ((left * (sigma0 / HAZE_SEEN).ln_1p()).exp() - 1.0)
}

/// 糊到这个 σ（逻辑像素）以下就看得出字的笔画，位移、缩放要在这之前走完（见 settle_at）
const SETTLE_SIGMA: f32 = 0.4;
/// 位移、缩放最早在进度的这一成走完：糊得很轻时不至于一下弹到位
const SETTLE_MIN: f32 = 0.3;

/// 入场的字位移、缩放在进度（0..1）的哪里走完：σ0 糊到 SETTLE_SIGMA 的那一刻；几乎不糊时用 plain（不透明的那一刻）。
/// 不要让位移、缩放跟着整段时长慢慢收尾（以前 1 − (1 − k)³ 一直走到 k = 1）：运动中的字是按精灵采样画的，
/// 剩下不到一个像素的位移、一点点缩放过冲会把一个像素宽的笔画摊成两列半深的像素，字已经不糊、不透明度也满了，
/// 笔画却发灰发软，直到位移小于 0.05 像素才忽然变实——看着像"变清楚以后又变不透明"。
/// 实测（加载波、16px、缩放 1，「書」笔画最深处对落定的字）：350–450ms 时 σ 只剩 0.2–0.08、α = 1，最深处却只有 0.73–0.78，
/// 550ms 才到 0.98；位移取整、不缩放时 315ms 就到 0.96。所以位移、缩放的尾巴要藏在糊里走完
pub(crate) fn settle_at(sigma0: f32, plain: f32) -> f32 {
    if sigma0 <= SETTLE_SIGMA {
        return plain.clamp(SETTLE_MIN, 1.0);
    }
    // haze(σ0, k) = SETTLE_SIGMA 的解
    let left = (SETTLE_SIGMA / HAZE_SEEN).ln_1p() / (sigma0 / HAZE_SEEN).ln_1p();
    (1.0 - left.sqrt()).clamp(SETTLE_MIN, 1.0)
}

/// 相邻的字交替往左右两边错开
pub(crate) fn side(order: f32) -> f32 {
    if (order.max(0.0) as u32) % 2 == 0 { 1.0 } else { -1.0 }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct TextFx {
    pub wave: bool,
    pub swap: bool,
    pub params: TextWave,
}

impl TextFx {
    pub fn on(&self) -> bool {
        self.wave || self.swap
    }
}

/// 一段字的加载波最多排到第几个字号宽：再往后的一齐走，长段落不会拖得很久
pub(crate) const WAVE_CAP: f32 = 80.0;
/// 引擎替应用加上的换字：两次换字隔得比这近（拖滑块时的数值、计时）就直接换，不再一次次飘走、升起
pub(crate) const FX_BURST: f64 = 0.25;

thread_local! {
    static TEXT_FX: Cell<TextFx> = Cell::new(TextFx::default());
    static SHIMMER: Cell<bool> = const { Cell::new(true) };
}

/// 流光的总开关（应用的设置）：关着时 Ui::swap 不给字加流光，正扫着的照常淡掉
pub fn set_shimmer(on: bool) {
    SHIMMER.with(|c| c.set(on));
}

pub fn shimmer() -> bool {
    SHIMMER.with(Cell::get)
}

/// 应用改了设置时调；改完要重写各张表（字的标记在写表时加上）
pub fn set_text_fx(fx: TextFx) {
    TEXT_FX.with(|c| c.set(fx));
}

pub fn text_fx() -> TextFx {
    TEXT_FX.with(Cell::get)
}

impl TextWave {
    /// 第 order 个字号宽处的字此刻的样子（离开始过了 t 秒）：往上升、缩放过冲落定、左右错开归位、由虚到实、由糊到清；fs 为字号
    pub(crate) fn pose(&self, t: f32, order: f32, fs: f32) -> WordPose {
        let k = ((t - self.stagger * order.clamp(0.0, WAVE_CAP)) / self.secs.max(0.01)).clamp(0.0, 1.0);
        // 位移、缩放在糊退干净前走完（settle_at 里写了为什么）
        let m = (k / settle_at(self.blur, self.opaque_at)).min(1.0);
        let e = 1.0 - (1.0 - m).powi(3);
        let o = (k / self.opaque_at.max(0.01)).min(1.0);
        let a = self.from + (1.0 - self.from) * (1.0 - (1.0 - o) * (1.0 - o));
        WordPose {
            dx: side(order) * self.drift * fs * (1.0 - e),
            dy: self.rise * fs * (1.0 - e),
            scale: 1.0 - self.shrink * (1.0 - ease_back(m)),
            alpha: a,
            sigma: haze(self.blur, k),
        }
    }

    /// 整段走完要多久
    pub(crate) fn span(&self) -> f32 {
        self.stagger * WAVE_CAP + self.secs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settled_glyph_uses_device_pixels_for_blur() {
        let p = WordPose { sigma: 0.15, ..WordPose::REST };
        assert!(p.is_rest(1.0));
        assert!(!p.is_rest(2.0));
        assert!(!(WordPose { dy: 0.5, ..p }).is_rest(1.0));
    }

    /// 加载波：开始时看不见、在下面、糊着；走完落定，与静止的字一模一样；后面的字晚出发
    #[test]
    fn wave_starts_hidden_and_lands_still() {
        let w = TextWave::default();
        let p = w.pose(0.0, 0.0, 16.0);
        assert!(p.dy > 4.0 && p.alpha == 0.0 && p.sigma > 6.0 && p.scale < 0.9);
        assert_eq!(w.pose(w.secs, 0.0, 16.0), WordPose::REST);
        assert!(w.pose(0.2, 30.0, 16.0).alpha < w.pose(0.2, 0.0, 16.0).alpha, "后面的字晚出发");
        assert_eq!(w.pose(w.span(), 1e6, 16.0), WordPose::REST, "再长的一段也在 span 里走完");
    }

    /// 糊退到看得出笔画时，位移、缩放已经走完：不留亚像素的尾巴把笔画采样得发灰（见 settle_at）
    #[test]
    fn wave_settles_before_the_haze_clears() {
        for blur in [0.0, 2.0, 7.0, 20.0] {
            let w = TextWave { blur, ..TextWave::default() };
            let ks: Vec<f32> = (0..=700).map(|i| i as f32 / 1000.0).collect();
            for t in ks {
                let p = w.pose(t, 0.0, 16.0);
                if p.sigma < SETTLE_SIGMA && (blur > SETTLE_SIGMA || p.alpha >= 1.0) {
                    assert!(p.dx.abs() < 0.01 && p.dy.abs() < 0.01 && (p.scale - 1.0).abs() * 16.0 < 0.01, "blur {blur} t {t}: {p:?}");
                }
            }
        }
    }

    /// 由糊到清：从 σ0 单调退到 0；最后看得出的那一截（半个像素到 0.05）摊在三成以上的时长里，收尾不忽然变清楚
    #[test]
    fn haze_clears_gradually() {
        for s0 in [1.9, 7.0] {
            assert!((haze(s0, 0.0) - s0).abs() < 1e-4 && haze(s0, 1.0) == 0.0);
            let ks: Vec<f32> = (0..=1000).map(|i| i as f32 / 1000.0).collect();
            assert!(ks.windows(2).all(|w| haze(s0, w[1]) <= haze(s0, w[0]) + 1e-6));
            let at = |s: f32| ks.iter().copied().find(|&k| haze(s0, k) < s).unwrap();
            assert!(at(0.05) - at(0.5) > 0.3, "σ0 {s0}: {} → {}", at(0.5), at(0.05));
            assert!(haze(s0, 0.98) < 0.01, "落定前已经清楚");
        }
    }
}
