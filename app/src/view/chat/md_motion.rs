//! Markdown 块级装饰的入场动画：文字由 RiseText 逐字由虚到实地浮现，这里管的是文字之外的那些块——
//! 代码块的底板、引用的竖线、列表的符号与勾选框、表格的网格、分隔线。
//!
//! 每个装饰都以所在块第一个字开始入场的时刻为起点（RiseCache::span），而且就按那个字的入场走：
//! 同一条缓动、同一段时长、同一个“不透明度先到”的比例（都取自 CharRiseConfig，流式与加载各是各的），
//! 列表符号还和字一样走同一段位移、同一个缩放。这样一个块的文字和装饰看上去是同一个动作，
//! 流式输出时随接力的逐字波浪依次出现，打开对话时随自上而下的加载波浪扫过，滚回视口不会重播。
//! 由虚到实：元素没有 filter，模糊画面用同色的高斯阴影近似（与 depth.rs 的景深虚化同一个办法）——
//! 阴影的 σ 随入场收到 0、浓度渐褪，清晰的本体同时淡入，两者此消彼长，整体墨量不变，最后只剩清晰的装饰。
//!
//! | 块 | 入场 |
//! |---|---|
//! | 代码块 | 底板从一团柔和的灰雾中凝实，四边略向外舒展；语言标签自左侧淡入 |
//! | 引用 | 竖线自上而下生长，生长时带一道强调色的辉光，长成后褪成淡淡的正文颜色 |
//! | 无序列表 | 圆点（空心圆、小方块）像一个字一样滑入、放大、由虚到实 |
//! | 有序列表 | 序号像一个字一样滑入 |
//! | 任务列表 | 勾选框像一个字一样滑入，已完成的随后显出对勾，带一圈渐褪的强调色光晕 |
//! | 表格 | 随各行的第一个字一行行展开：外框的下缘跟着往下走，横线自左向右划出，竖线自上而下长出，对话框跟着外框走 |
//! | 分隔线 | 自左向右划出，线头带一点辉光 |
//!
//! 代码、表格里的文字只在排版需要时收敛动作幅度（见 md_render.rs 的 tuned）

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use silky_flat::*;

use crate::util::{alpha_linear, snap_px};
use silky_flat::rise::constants::BLUR_DECAY_EXP;
use silky_flat::rise::{CharRiseConfig, Reveal};

/// 代码块：底板的起始模糊 σ、四边舒展的距离（px，水平 / 竖直）
pub(in crate::view) const CODE_SIGMA: f32 = 6.0;
pub(in crate::view) const CODE_SPREAD: (f32, f32) = (10.0, 5.0);
/// 代码块的语言标签：比底板晚这么久、自左侧这么远滑入
pub(in crate::view) const LABEL_DELAY: f32 = 0.08;
pub(in crate::view) const LABEL_SHIFT: f32 = 8.0;
/// 引用：竖线辉光的 σ
pub(in crate::view) const QUOTE_GLOW: f32 = 6.0;
/// 列表符号：起始光斑的 σ
pub(in crate::view) const MARK_SIGMA: f32 = 3.0;
/// 任务列表：对勾比框晚这么久显出
pub(in crate::view) const CHECK_DELAY: f32 = 0.12;
pub(in crate::view) const CHECK_GLOW: f32 = 7.0;
/// 表格：外框的起始模糊 σ、圆角
const TABLE_SIGMA: f32 = 5.0;
const TABLE_RADIUS: f32 = 8.0;
/// 表格的颜色都是正文颜色叠在背景上的一层薄纱，浓度分别是：线条、表身、表头。
/// 贴近背景又不等于背景：看得出是一张表，不抢文字
const TABLE_LINE: f32 = 0.13;
const TABLE_FILL: f32 = 0.025;
const TABLE_HEAD: f32 = 0.055;
/// 分隔线：线头辉光的 σ
pub(in crate::view) const RULE_GLOW: f32 = 4.0;

/// 一个装饰此刻的入场进度
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::view) struct Enter {
    /// 位置、尺寸、模糊的进度（已缓动，0..1）
    pub(in crate::view) e: f32,
    /// 不透明度（比位置先到 1）
    pub(in crate::view) o: f32,
}

impl Enter {
    pub(in crate::view) const DONE: Self = Self { e: 1.0, o: 1.0 };
    pub(in crate::view) const HIDDEN: Self = Self { e: 0.0, o: 0.0 };

    /// 开始后 t 秒（t ≤ 0 为还没开始），与 cfg 的一个字同样地入场
    pub(in crate::view) fn at(t: f32, cfg: &CharRiseConfig) -> Self {
        if !(t > 0.0) {
            return Self::HIDDEN;
        }
        let p = if cfg.duration > 0.0 { (t / cfg.duration).min(1.0) } else { 1.0 };
        if p >= 1.0 {
            return Self::DONE;
        }
        Self { e: cfg.easing.eval(p), o: cfg.opacity_at(cfg.easing.eval((p / cfg.opacity_stop).min(1.0))) }
    }

    /// 一个字号 size 的字此刻相对落定位置的位移（px）：装饰跟着字走同一段路
    pub(in crate::view) fn offset(&self, cfg: &CharRiseConfig, size: f32) -> (f32, f32) {
        (cfg.shift_em * size * (1.0 - self.e), cfg.rise_em * size * (1.0 - self.e))
    }

    /// 此刻的缩放比（与字相同）
    pub(in crate::view) fn scale(&self, cfg: &CharRiseConfig) -> f32 {
        cfg.scale_from + (1.0 - cfg.scale_from) * self.e
    }

    pub(in crate::view) fn done(&self) -> bool {
        self.e >= 1.0 && self.o >= 1.0
    }

    pub(in crate::view) fn visible(&self) -> bool {
        self.o > 0.0
    }

    /// 由虚到实的模糊 σ：从 sigma0 收到 0
    pub(in crate::view) fn sigma(&self, sigma0: f32) -> f32 {
        sigma0 * (1.0 - self.e).max(0.0).powf(BLUR_DECAY_EXP)
    }

    /// 本体之下那层同色高斯模糊（还在入场时）：浓度随入场褪去，σ 收到 0
    pub(in crate::view) fn haze_shadow(&self, color: Hsl, sigma0: f32) -> Vec<Shade> {
        let a = color.a * self.o * (1.0 - self.e);
        if self.done() || a <= 1.0 / 255.0 {
            return Vec::new();
        }
        vec![Shade {
            color: alpha_linear(color, a), dx: Px(0.0), dy: Px(0.0), blur: Px(self.sigma(sigma0).max(0.5)), spread: Px(0.0) }]
    }

    /// 入场途中的辉光（强调色），落定后褪尽
    pub(in crate::view) fn glow(&self, color: Hsl, strength: f32, sigma: f32) -> Vec<Shade> {
        let a = color.a * strength * self.o * (1.0 - self.e);
        if self.done() || a <= 1.0 / 255.0 {
            return Vec::new();
        }
        vec![Shade {
            color: alpha_linear(color, a), dx: Px(0.0), dy: Px(0.0), blur: Px(sigma), spread: Px(0.0) }]
    }
}

/// 由虚到实的色块：清晰的底色按 e 淡入，同色的高斯阴影按 1 − e 褪去、σ 收到 0，此消彼长，整体墨量不变（见模块说明）
pub(in crate::view) fn paint_haze(pane: &mut Pane, b: Rect<Px>, color: Hsl, radius: f32, sigma0: f32, en: Enter) {
    pane.draw_shades(b, Radii::all(Px(radius)), &en.haze_shadow(color, sigma0));
    pane.draw_slab(Slab::new(b).fill(alpha_linear(color, color.a * en.o * en.e)).radii(Px(radius)));
}

/// 四边各向内收（水平, 竖直）
pub(in crate::view) fn inset(b: Rect<Px>, (x, y): (f32, f32)) -> Rect<Px> {
    Rect::spanning(b.at() + Point::new(Px(x), Px(y)), b.bottom_right() - Point::new(Px(x), Px(y)))
}

/// 表格各行、各条竖线排在哪（窗口坐标里静止的位置），排好之后才知道
#[derive(Default)]
pub(in crate::view) struct TableSeats {
    /// 表格的左上角
    pub(in crate::view) origin: Cell<(f32, f32)>,
    /// 各行的上下边
    pub(in crate::view) rows: RefCell<Vec<(f32, f32)>>,
    /// 各条竖线（表头各格的右缘）：各列宽度按内容分，不是等分。没量到时按等分
    pub(in crate::view) edges: RefCell<Vec<f32>>,
}

/// 表格的外框、底色与线条：各行的文字已经各自入场，这里跟着各行的入场一笔画完
pub(in crate::view) struct TableDeco {
    /// 各行此刻的入场进度
    pub(in crate::view) rows: Vec<Enter>,
    pub(in crate::view) seats: Rc<TableSeats>,
    pub(in crate::view) cols: usize,
    pub(in crate::view) ink: Hsl,
    /// 对话框的下缘跟着外框走，见 Reveal
    pub(in crate::view) reveal: Option<Rc<Reveal>>,
}

impl TableDeco {
    pub(in crate::view) fn paint(&self, b: Rect<Px>, pane: &mut Pane) {
        let (x0, y0) = self.seats.origin.get();
        // 量的是静止的位置，画在此刻的位置上
        let (dx, dy) = (f32::from(b.left()) - x0, f32::from(b.top()) - y0);
        let spans: Vec<(f32, f32)> = self.seats.rows.borrow().iter().map(|s| (s.0 + dy, s.1 + dy)).collect();
        let edges = self.seats.edges.borrow();
        let scale = pane.scale_factor();
        // 竖直方向按静止位置对齐：整条消息带着零头平移时（工具栏推开、入场），线条与字一起连续地走，
        // 不按窗口的整像素一格格跳（字按 1/4 像素走，两者错开，看上去线在字旁边抖）
        let shift = f32::from(pane.glyph_shift());
        let snap = |v: f32| snap_px(v, scale);
        let snap_y = |v: f32| snap_px(v - shift, scale) + shift;
        let (left, top, right) = (f32::from(b.left()), f32::from(b.top()), f32::from(b.right()));
        let w = right - left;
        // 外框走到哪：已经开始的行里最靠下的那一条边。行高不一样时不会倒退，各行开始的时刻是从上到下的
        let rows = || self.rows.iter().zip(spans.iter());
        let reach = rows().filter(|(en, _)| en.visible()).map(|(en, s)| s.0 + (s.1 - s.0) * en.e).fold(top, f32::max);
        let bottom = if self.rows.iter().all(Enter::done) { f32::from(b.bottom()) } else { reach };
        if bottom <= top {
            return;
        }
        if let Some(r) = &self.reveal {
            r.note(right, bottom);
        }
        let shade = |k: f32, o: f32| alpha_linear(self.ink, self.ink.a * k * o);
        let frame = Rect::spanning(Point::new(Px(left), Px(snap_y(top))), Point::new(Px(right), Px(snap_y(bottom))));
        // 第一道笔画：外框与表头自左向右展开
        let lead = self.rows.iter().fold(Enter::HIDDEN, |a, en| Enter { e: a.e.max(en.e), o: a.o.max(en.o) });
        pane.draw_shades(frame, Radii::all(Px(TABLE_RADIUS)), &lead.haze_shadow(shade(TABLE_LINE, 1.0), TABLE_SIGMA));
        let open = Rect::spanning(frame.at(), Point::new(Px(snap(left + w * lead.e)), frame.bottom()));
        pane.with_clip(open, |pane| {
            pane.draw_slab(Slab::new(frame).fill(shade(TABLE_FILL, lead.o)).radii(Px(TABLE_RADIUS)));
            if let (Some(en), Some(&(t, b))) = (self.rows.first(), spans.first()) {
                let head = Rect::spanning(frame.at(), Point::new(Px(right), Px(snap_y(t + (b - t) * en.e)).min(frame.bottom())));
                let corners = Radii { top_left: Px(TABLE_RADIUS), top_right: Px(TABLE_RADIUS), ..Radii::all(Px(0.0)) };
                pane.draw_slab(Slab::new(head).fill(shade(TABLE_HEAD, en.o)).radii(corners));
            }
            pane.draw_slab(Slab::new(frame).rim(Px(1.0)).rim_color(shade(TABLE_LINE, lead.o)).radii(Px(TABLE_RADIUS)));
        });
        // 各行的线条随该行展开：行首的横线自左向右划出，格间的竖线自上而下长出
        for (r, (en, &(t, b))) in rows().enumerate() {
            if !en.visible() {
                continue;
            }
            let (y, color) = (snap_y(t), shade(TABLE_LINE, en.o));
            if r > 0 {
                pane.draw_slab(Slab::new(Rect::new(Point::new(Px(left), Px(y)), Size::new(Px(snap(w * en.e)), Px(1.0)))).fill(color));
            }
            let h = snap((b - t) * en.e);
            for c in 1..self.cols {
                let x = snap(edges.get(c - 1).copied().filter(|x| x.is_finite()).map_or(left + w * c as f32 / self.cols as f32, |x| x + dx));
                pane.draw_slab(Slab::new(Rect::new(Point::new(Px(x), Px(y)), Size::new(Px(1.0), Px(h)))).fill(color));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Enter;
    use silky_flat::rise::CharRiseConfig;

    #[test]
    fn enter_runs_from_hidden_to_done() {
        let cfg = CharRiseConfig::default();
        let d = cfg.duration;
        assert_eq!(Enter::at(-0.1, &cfg), Enter::HIDDEN);
        assert_eq!(Enter::at(0.0, &cfg), Enter::HIDDEN);
        assert_eq!(Enter::at(d, &cfg), Enter::DONE);
        assert_eq!(Enter::at(f32::INFINITY, &cfg), Enter::DONE);
        let mut prev = Enter::HIDDEN;
        for i in 1..80 {
            let en = Enter::at(i as f32 * 0.01, &cfg);
            assert!(en.e >= prev.e && en.o >= prev.o, "单调：{prev:?} → {en:?}");
            assert!(en.o >= en.e - 1e-3, "不透明度先到");
            if en.o >= 0.5 && prev.o < 0.5 {
                assert!(en.sigma(1.0) > 0.7, "半透明时还明显是糊的：{en:?}");
            }
            assert!(en.sigma(10.0) <= prev.sigma(10.0) + 1e-4, "模糊只减不增");
            prev = en;
        }
        assert!(Enter::DONE.haze_shadow(silky_flat::Hsl::BLACK, 10.0).is_empty(), "落定后不再画模糊层");
    }

    /// 与同一配置的一个字步调一致：不透明度、位移、缩放都是字的那条曲线
    #[test]
    fn enter_matches_a_char() {
        for cfg in [CharRiseConfig::default(), CharRiseConfig::loading()] {
            let t = cfg.duration * 0.2;
            let en = Enter::at(t, &cfg);
            let e = cfg.easing.eval(0.2);
            assert!((en.e - e).abs() < 1e-5);
            assert!((en.o - cfg.easing.eval(0.2 / cfg.opacity_stop)).abs() < 1e-5);
            let (dx, dy) = en.offset(&cfg, 15.0);
            assert!((dx - cfg.shift_em * 15.0 * (1.0 - e)).abs() < 1e-4 && (dy - cfg.rise_em * 15.0 * (1.0 - e)).abs() < 1e-4);
            assert!((en.scale(&cfg) - (cfg.scale_from + (1.0 - cfg.scale_from) * e)).abs() < 1e-5);
        }
    }
}
