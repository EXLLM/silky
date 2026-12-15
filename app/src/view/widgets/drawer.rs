//! 抽屉动画：逐帧求值的 CSS transition。
//!
//! 对应的 CSS（--ease 取 cubic-bezier(0.22, 1, 0.36, 1)）：
//! ```css
//! .drawer        { transform: translateX(100%); transition: transform .7s cubic-bezier(.32,.65,.3,1); }
//! .open .drawer  { transform: translateX(0); }
//! .drawer .item  { opacity: 0; transform: translateX(50px);
//!                  transition: opacity .6s var(--ease), transform .6s var(--ease); }
//! .open .drawer .item { opacity: 1; transform: none; }
//! .open .drawer .item:nth-child(n) { transition-delay: .15s + .07s·(n-1); }
//! ```
//! 与浏览器一致的细节：
//! - 中途反向时从当前值出发，时长按已走过的比例缩短（见 tween.rs），来回快速点击不会出现“先等满 0.7s 再动”的迟滞；
//! - 延迟只写在打开态上：打开时条目依次入场，关闭时全部同时退场；
//! - 时间取帧的时刻（silky_flat::now()，按刷新锁过相）而不是墙钟：消除 V-Sync 采样相位抖动，位移逐帧均匀
//!
//! 开合靠显卡按时刻重放（不逐帧重画片段）。改动时留意：
//! - 开合期间 request_frame 会让要它的那个片段每帧重画（设置开着页面自定义时一帧 5–30 ms），抽屉一滑就掉帧。
//!   CPU 上画的动画（刷新图标旋转之类）别在开合时跑：打开设置时后台拉模型列表不转图标、结果没变不改世界
//!   （见 settings_panel 的 background_fetch）。查是谁要的帧：临时在 Pane::redraw_all 里抓 backtrace；
//! - 开、关都从此刻（silky_flat::now）起算：重放期间没有整帧，从上一个整帧起算的话第一帧从过去算起、一下跳到 0.6；
//! - 首次用到才建的管线会卡住界面线程（人物受光建一次 28 ms，已挪到天空的后台线程预建）：登场头一步大跳先查 prepare 里的懒初始化

use std::time::Instant;

use super::tween::Tween;
use crate::motion::spring::now;
use silky_flat::rise::easing::Bezier;

/// --ease：前段迅速、尾段极长的减速，抽屉“滑入后缓缓贴合”
pub(crate) const DRAWER_EASE: Bezier = Bezier { x1: 0.22, y1: 1.0, x2: 0.36, y2: 1.0 };
/// 面板的行程比条目长，降低起步斜率，避免头几帧跨得太远。
const PANEL_EASE: Bezier = Bezier { x1: 0.32, y1: 0.65, x2: 0.30, y2: 1.0 };
pub(crate) const PANEL_DUR: f32 = 0.7;
pub(crate) const ITEM_DUR: f32 = 0.6;
pub(crate) const ITEM_DELAY0: f32 = 0.15;
pub(crate) const ITEM_DELAY_STEP: f32 = 0.07;
/// 条目入场的水平位移（px）
pub(crate) const ITEM_SHIFT: f32 = 50.0;
/// 参与错峰的条目数：更靠后的条目与最后一个同时入场，长列表不至于等很久
const ITEM_SLOTS: usize = 8;

pub(crate) struct Drawer {
    open: bool,
    panel: Tween,
    items: [Tween; ITEM_SLOTS],
}

impl Drawer {
    pub(crate) const fn new() -> Self {
        Self { open: false, panel: Tween::rest(0.0, PANEL_EASE), items: [Tween::rest(0.0, DRAWER_EASE); ITEM_SLOTS] }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn set_open(&mut self, open: bool, now: f64) {
        if self.open == open {
            return;
        }
        self.open = open;
        let to = if open { 1.0 } else { 0.0 };
        self.panel.retarget(to, now, PANEL_DUR, 0.0);
        for (i, it) in self.items.iter_mut().enumerate() {
            let delay = if open { ITEM_DELAY0 + ITEM_DELAY_STEP * i as f32 } else { 0.0 };
            it.retarget(to, now, ITEM_DUR, delay);
        }
    }

    /// 面板进度：0 = 完全收起（translateX(100%)），1 = 完全展开
    pub(crate) fn progress(&self, now: f64) -> f32 {
        self.panel.value(now)
    }

    /// 第 i 个条目的进度（opacity 与位移共用）
    pub(crate) fn item(&self, i: usize, now: f64) -> f32 {
        self.item_tween(i).value(now)
    }

    /// 面板进度的曲线（交给显卡逐帧求值时用，见 tween::motion）
    pub(crate) fn panel_tween(&self) -> Tween {
        self.panel
    }

    /// 第 i 个条目进度的曲线
    pub(crate) fn item_tween(&self, i: usize) -> Tween {
        self.items[i.min(ITEM_SLOTS - 1)]
    }

    pub(crate) fn animating(&self, now: f64) -> bool {
        !self.panel.done(now) || self.items.iter().any(|t| !t.done(now))
    }

    /// 是否需要绘制：打开着，或收起动画还没走完
    pub(crate) fn visible(&self, now: f64) -> bool {
        self.open || self.animating(now)
    }

    /// 只看面板本身还在不在滑：条目交给平表的 entrance 的整页（工作台、玻璃页）用这个，不等用不上的条目曲线
    pub(crate) fn sliding(&self, now: f64) -> bool {
        !self.panel.done(now)
    }

    /// 同 visible，只看面板
    pub(crate) fn shown(&self, now: f64) -> bool {
        self.open || self.sliding(now)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    /// 左侧：对话记录
    Left,
    /// 右侧：设置
    Right,
}

pub(crate) struct Drawers {
    pub(crate) left: Drawer,
    pub(crate) right: Drawer,
}

impl Drawers {
    pub(crate) fn new() -> Self {
        Self { left: Drawer::new(), right: Drawer::new() }
    }

    /// 此刻的动画时间
    pub(crate) fn now(&self) -> f64 {
        now()
    }

    pub(crate) fn get(&self, side: Side) -> &Drawer {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    /// 打开一侧会收起另一侧
    pub(crate) fn set(&mut self, side: Side, open: bool) {
        self.set_at(side, open, silky_flat::now());
    }

    /// 开合从 wall 起算。开合的后半段交给显卡按时刻重放（见 silky_flat 的 motion.rs），没有整帧：
    /// 从上一个整帧起步的话曲线从过去的时刻起，收起的头几十毫秒正是 --ease 最陡的一段，主界面看上去一下就弹回了原位
    fn set_at(&mut self, side: Side, open: bool, wall: Instant) {
        let now = silky_flat::ease::secs(wall);
        if open {
            let other = match side {
                Side::Left => &mut self.right,
                Side::Right => &mut self.left,
            };
            other.set_open(false, now);
        }
        match side {
            Side::Left => self.left.set_open(open, now),
            Side::Right => self.right.set_open(open, now),
        }
    }

    pub(crate) fn close_all(&mut self) {
        self.set(Side::Left, false);
        self.set(Side::Right, false);
    }

    pub(crate) fn any_open(&self) -> bool {
        self.left.open || self.right.open
    }

    pub(crate) fn animating(&self) -> bool {
        let now = now();
        self.left.animating(now) || self.right.animating(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_staggers_items_and_close_is_simultaneous() {
        let mut d = Drawer::new();
        d.set_open(true, 0.0);
        assert_eq!(d.item(0, 0.15), 0.0, "第一个条目延迟 0.15s 才开始");
        assert!(d.item(0, 0.3) > 0.0);
        assert_eq!(d.item(3, 0.3), 0.0, "第四个条目延迟 0.36s");
        assert!((0.12..0.2).contains(&d.progress(0.05)), "首 50ms 平稳起步");
        assert!(d.progress(0.35) > 0.8, "面板曲线前段迅速");
        assert_eq!(d.progress(PANEL_DUR as f64), 1.0);
        assert!(!d.animating(10.0));

        d.set_open(false, 10.0);
        let a = d.item(0, 10.1);
        let b = d.item(5, 10.1);
        assert!(a < 1.0 && (a - b).abs() < 1e-6, "关闭时没有延迟，所有条目同步退场");
        assert!(d.visible(10.3));
        assert!(!d.visible(11.0));
    }

    #[test]
    fn reversal_starts_from_current_value_with_shortened_duration() {
        let mut d = Drawer::new();
        d.set_open(true, 0.0);
        let mid = d.progress(0.1);
        d.set_open(false, 0.1);
        assert!((d.progress(0.1) - mid).abs() < 1e-6, "反向不跳变");
        // 只走了 mid 的距离，收回时长按比例缩短
        assert_eq!(d.progress(0.1 + (PANEL_DUR * mid) as f64 + 1e-3), 0.0);
    }

    /// 打开的后半段由显卡重放、没有整帧：过了很久再收起，收起从此刻起步，第一帧不能一下跳过 --ease 最陡的那一段
    #[test]
    fn closing_after_a_long_idle_starts_from_open() {
        let ms = |n: u64| std::time::Duration::from_millis(n);
        let mut ds = Drawers::new();
        let base = silky_flat::now() + ms(100);
        ds.set_at(Side::Right, true, base);
        ds.set_at(Side::Right, false, base + ms(5000));
        let now = silky_flat::ease::secs(base + ms(5016));
        assert!(ds.right.progress(now) > 0.85, "收起的第一帧只走一帧：{}", ds.right.progress(now));
    }

    #[test]
    fn opening_one_side_closes_the_other() {
        let mut ds = Drawers::new();
        ds.set(Side::Left, true);
        ds.set(Side::Right, true);
        assert!(!ds.left.is_open() && ds.right.is_open());
        ds.close_all();
        assert!(!ds.any_open());
    }
}
