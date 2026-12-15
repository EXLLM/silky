//! 触摸手势识别（移动端共用）：原始触点 → 界面能直接用的输入。
//!
//! - 点按：手指在 TouchTuning::slop 以内抬起，合成一次鼠标按下 + 抬起（连点计数），点击、聚焦、文字选择照常工作；
//! - 拖动：超过 slop 就是平移，按主方向锁轴，变成带阶段的滚轮事件（Started / Moved / Ended），
//!   第一步把阈值内走过的距离一并补上，内容跟上手指；抬手后的惯性由界面自己的滚动物理接管；
//! - 长按：按住 TouchTuning::hold 不动，合成一次右键（与桌面端右键打开消息工具栏对应）；
//! - 按住不放的元素（`TouchDrag::Hold`，比如长按拿起来的按钮）：平台在手指按下时问窗口（Pane::touch_holds），
//!   是的话调 hold 把这次手势整个交给它——按下就是鼠标按下，移动是按住拖动，抬起是松开，不再判定点按、平移、长按；
//! - 第二根手指按下时结束当前手势，两根手指转动变成旋转（Twist，Started / Moved / Ended：转过的角，两指的中点），
//!   分开、并拢同时是捏合（Pinch：这一下放大的倍数，两指的中点，阶段与旋转一起走），
//!   第三根手指不管；两根里抬起一根就结束，剩下那根不再起手势；
//! - 手指全部离开时补一次光标移出：触屏没有悬停，不然点过的按钮一直带着悬停的底色。
//!
//! 滚轮事件的位置固定在手势起点：内容跟着手指走时，命中的仍是开始拖动的那个滚动容器。
//! 手指此刻的位置另带在 finger 里：滑块这类按住拖的元素由窗口换回鼠标拖动（见 Pane::touch_drag）

use std::time::{Duration, Instant};

use smallvec::SmallVec;

use crate::geometry::*;
use crate::input::*;

/// 触屏手势的门槛。Android 按系统设置给（ViewConfiguration，见 bridge.rs 的 on_touch_tuning），
/// 别的平台用 Android 的出厂值
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchTuning {
    /// 手指挪出这么远（逻辑像素）就不是点按了
    pub slop: f32,
    /// 按住这么久不动算长按
    pub hold: Duration,
    /// 两次点按隔得不超过这么久、这么远（逻辑像素）算连点
    pub repeat_gap: Duration,
    pub repeat_reach: f32,
}

impl TouchTuning {
    /// Android 的出厂值：touchSlop 8dp、长按 400ms、双击 300ms、双击范围 100dp
    pub const DEFAULT: TouchTuning = TouchTuning { slop: 8.0, hold: Duration::from_millis(400), repeat_gap: Duration::from_millis(300), repeat_reach: 100.0 };
}

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static TUNING_SLOP: AtomicU32 = AtomicU32::new(TouchTuning::DEFAULT.slop.to_bits());
static TUNING_HOLD_NANOS: AtomicU64 = AtomicU64::new(TouchTuning::DEFAULT.hold.as_nanos() as u64);
static TUNING_REPEAT_GAP_NANOS: AtomicU64 = AtomicU64::new(TouchTuning::DEFAULT.repeat_gap.as_nanos() as u64);
static TUNING_REPEAT_REACH: AtomicU32 = AtomicU32::new(TouchTuning::DEFAULT.repeat_reach.to_bits());

/// 此刻的手势门槛
pub fn tuning() -> TouchTuning {
    TouchTuning {
        slop: f32::from_bits(TUNING_SLOP.load(Ordering::Relaxed)),
        hold: Duration::from_nanos(TUNING_HOLD_NANOS.load(Ordering::Relaxed)),
        repeat_gap: Duration::from_nanos(TUNING_REPEAT_GAP_NANOS.load(Ordering::Relaxed)),
        repeat_reach: f32::from_bits(TUNING_REPEAT_REACH.load(Ordering::Relaxed)),
    }
}

/// 平台读到系统设置后换掉门槛（之后的手势按新的判定）
pub fn set_tuning(t: TouchTuning) {
    TUNING_SLOP.store(t.slop.to_bits(), Ordering::Relaxed);
    TUNING_HOLD_NANOS.store(t.hold.as_nanos() as u64, Ordering::Relaxed);
    TUNING_REPEAT_GAP_NANOS.store(t.repeat_gap.as_nanos() as u64, Ordering::Relaxed);
    TUNING_REPEAT_REACH.store(t.repeat_reach.to_bits(), Ordering::Relaxed);
}

/// 一个触点事件换出来的输入：点按最多 4 个（移到、按下、抬起、移出）
pub type Events = SmallVec<[RawInput; 4]>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TouchAction {
    Down,
    Move,
    Up,
    Lost,
}

#[derive(Clone, Copy, Debug)]
enum State {
    Free,
    /// 还可能是点按或长按
    Undecided { id: u64, start: Point<Px>, at: Instant },
    /// 平移：起点、上一次的位置、锁定的方向
    Sliding { id: u64, start: Point<Px>, last: Point<Px>, axis: Axis },
    /// 按住不放的元素（见 hold）：last 是手指上一次的位置
    Held { id: u64, last: Point<Px> },
    /// 两根手指：各自的 id 与上一次的位置
    Twist { a: u64, b: u64, pa: Point<Px>, pb: Point<Px> },
    /// 长按已经触发，或旋转结束后：等所有手指离开
    Spent,
}

pub struct TouchReader {
    state: State,
    fingers: SmallVec<[u64; 4]>,
    /// 每根手指此刻在哪（第二根手指按下时要知道第一根的位置）
    at: SmallVec<[(u64, Point<Px>); 4]>,
    last_tap: Option<(Instant, Point<Px>, usize)>,
}

impl Default for TouchReader {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchReader {
    pub fn new() -> Self {
        Self { state: State::Free, fingers: SmallVec::new(), at: SmallVec::new(), last_tap: None }
    }

    /// 是否还在等长按（平台据此在 tuning().hold 之后调用 poll）
    pub fn pending_since(&self) -> Option<Instant> {
        match self.state {
            State::Undecided { at, .. } => Some(at),
            _ => None,
        }
    }

    /// 刚按下的手指落在按住不放的元素上（平台在 Start 之后、窗口确认了才调）：这次手势不再等判定，
    /// 此刻就在按下处按下鼠标左键，之后的移动、抬起原样交给窗口
    pub fn hold(&mut self, id: u64) -> Events {
        let mut out = SmallVec::new();
        if let State::Undecided { id: pid, start, .. } = self.state
            && pid == id
        {
            let m = Mods::default();
            out.push(RawInput::PointerDown(PointerDown { button: Button::Left, at: start, mods: m, clicks: 1 }));
            self.state = State::Held { id, last: start };
        }
        out
    }

    /// 一个触点事件，返回要交给窗口的输入
    pub fn touch(&mut self, action: TouchAction, id: u64, pos: Point<Px>, now: Instant) -> Events {
        let mut out = SmallVec::new();
        match self.at.iter_mut().find(|(f, _)| *f == id) {
            Some((_, p)) => *p = pos,
            None if action == TouchAction::Down => self.at.push((id, pos)),
            None => {}
        }
        match action {
            TouchAction::Down => {
                if !self.fingers.contains(&id) {
                    self.fingers.push(id);
                }
                if self.fingers.len() == 1 {
                    self.state = State::Undecided { id, start: pos, at: now };
                    // 光标移到手指下：悬停与命中测试按这里算
                    out.push(RawInput::PointerMove(PointerMove { at: pos, held: None, mods: Mods::default() }));
                } else if matches!(self.state, State::Held { .. }) {
                    // 按住拖着时别的手指碰到屏幕：不打断，仍跟着第一根手指
                } else if self.fingers.len() == 2 && !matches!(self.state, State::Spent) {
                    self.end_pan(&mut out);
                    let a = self.fingers[0];
                    let pa = self.at.iter().find(|(f, _)| *f == a).map_or(pos, |(_, p)| *p);
                    out.push(twist(pa, pos, 0.0, TouchPhase::Started));
                    out.push(pinch(pa, pos, 1.0, TouchPhase::Started));
                    self.state = State::Twist { a, b: id, pa, pb: pos };
                } else if !matches!(self.state, State::Twist { .. }) {
                    self.end_pan(&mut out);
                    self.state = State::Spent;
                }
            }
            TouchAction::Move => match self.state {
                State::Undecided { id: pid, start, .. } if pid == id => {
                    let d = pos - start;
                    if d.magnitude() > tuning().slop {
                        let axis = if d.x.abs() > d.y.abs() { Axis::Horizontal } else { Axis::Vertical };
                        out.push(scroll(start, Point::new(Px(0.0), Px(0.0)), TouchPhase::Started, pos));
                        out.push(scroll(start, lock(d, axis), TouchPhase::Moved, pos));
                        self.state = State::Sliding { id, start, last: pos, axis };
                    }
                }
                State::Sliding { id: pid, start, last, axis } if pid == id => {
                    let d = lock(pos - last, axis);
                    // 锁定方向上没动也要报：跟手拖动的元素（见 Pane::touch_drag）两个方向都跟
                    if d != Point::default() || pos != last {
                        out.push(scroll(start, d, TouchPhase::Moved, pos));
                    }
                    self.state = State::Sliding { id, start, last: pos, axis };
                }
                State::Held { id: pid, last } if pid == id => {
                    if pos != last {
                        out.push(RawInput::PointerMove(PointerMove { at: pos, held: Some(Button::Left), mods: Mods::default() }));
                    }
                    self.state = State::Held { id, last: pos };
                }
                State::Twist { a, b, pa, pb } if id == a || id == b => {
                    let (na, nb) = if id == a { (pos, pb) } else { (pa, pos) };
                    let turn = angle(na, nb) - angle(pa, pb);
                    // 跨过 ±π 时按短的那边转
                    let turn = (turn + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
                    if turn != 0.0 {
                        out.push(twist(na, nb, turn, TouchPhase::Moved));
                    }
                    let (d0, d1) = ((pb - pa).magnitude(), (nb - na).magnitude());
                    if d0 > 0.0 && d1 > 0.0 && d1 != d0 {
                        out.push(pinch(na, nb, d1 / d0, TouchPhase::Moved));
                    }
                    self.state = State::Twist { a, b, pa: na, pb: nb };
                }
                _ => {}
            },
            TouchAction::Up | TouchAction::Lost => {
                self.fingers.retain(|f| *f != id);
                self.at.retain(|(f, _)| *f != id);
                match self.state {
                    State::Twist { a, b, pa, pb } if id == a || id == b => {
                        let phase = if action == TouchAction::Up { TouchPhase::Ended } else { TouchPhase::Cancelled };
                        out.push(twist(pa, pb, 0.0, phase));
                        out.push(pinch(pa, pb, 1.0, phase));
                        self.state = if self.fingers.is_empty() { State::Free } else { State::Spent };
                    }
                    State::Undecided { id: pid, start, .. } if pid == id && action == TouchAction::Up => {
                        let tune = tuning();
                        let count = match self.last_tap {
                            Some((t, p, n)) if now - t < tune.repeat_gap && (pos - p).magnitude() < tune.repeat_reach => n + 1,
                            _ => 1,
                        };
                        self.last_tap = Some((now, start, count));
                        click(&mut out, start, Button::Left, count);
                        self.state = State::Free;
                    }
                    State::Sliding { id: pid, .. } if pid == id => {
                        self.end_pan(&mut out);
                        self.state = State::Free;
                    }
                    State::Held { id: pid, .. } if pid == id => {
                        // 系统收走了这次触摸（Cancel）：在窗口外松开，不算点在了哪个元素上
                        let at = if action == TouchAction::Up { pos } else { Point::new(Px(-1.0e4), Px(-1.0e4)) };
                        out.push(RawInput::PointerUp(PointerUp { button: Button::Left, at: at, mods: Mods::default(), clicks: 1 }));
                        self.state = if self.fingers.is_empty() { State::Free } else { State::Spent };
                    }
                    _ if self.fingers.is_empty() => self.state = State::Free,
                    _ => {}
                }
                if self.fingers.is_empty() {
                    out.push(RawInput::PointerLeave(PointerLeave { at: pos }));
                }
            }
        }
        out
    }

    /// 定时检查长按：按住不动够久了就合成一次右键
    pub fn poll(&mut self, now: Instant) -> Events {
        let mut out = SmallVec::new();
        if let State::Undecided { start, at, .. } = self.state
            && now - at >= tuning().hold
        {
            click(&mut out, start, Button::Right, 1);
            self.state = State::Spent;
        }
        out
    }

    fn end_pan(&mut self, out: &mut Events) {
        if let State::Sliding { start, last, .. } = self.state {
            out.push(scroll(start, Point::new(Px(0.0), Px(0.0)), TouchPhase::Ended, last));
        }
    }
}

fn lock(d: Point<Px>, axis: Axis) -> Point<Px> {
    match axis {
        Axis::Horizontal => Point::new(d.x, Px(0.0)),
        Axis::Vertical => Point::new(Px(0.0), d.y),
    }
}

fn scroll(at: Point<Px>, delta: Point<Px>, phase: TouchPhase, finger: Point<Px>) -> RawInput {
    RawInput::Wheel(WheelInput { at: at, delta: WheelDelta::Px(delta), mods: Mods::default(), phase: phase, finger: Some(finger) })
}

/// 两指连线在屏幕上的方向角（逆时针为正：屏幕的 y 朝下）
fn angle(a: Point<Px>, b: Point<Px>) -> f32 {
    f32::from(a.y - b.y).atan2(f32::from(b.x - a.x))
}

fn twist(a: Point<Px>, b: Point<Px>, angle: f32, phase: TouchPhase) -> RawInput {
    RawInput::Twist(TwistInput { at: Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5), angle, phase })
}

fn pinch(a: Point<Px>, b: Point<Px>, scale: f32, phase: TouchPhase) -> RawInput {
    RawInput::Pinch(PinchInput { at: Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5), scale, phase })
}

fn click(out: &mut Events, at: Point<Px>, button: Button, count: usize) {
    let m = Mods::default();
    out.push(RawInput::PointerMove(PointerMove { at: at, held: None, mods: m }));
    out.push(RawInput::PointerDown(PointerDown { button, at: at, mods: m, clicks: count }));
    out.push(RawInput::PointerUp(PointerUp { button, at: at, mods: m, clicks: count }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(v: &[RawInput]) -> Vec<&'static str> {
        v.iter()
            .map(|e| match e {
                RawInput::PointerMove(_) => "move",
                RawInput::PointerDown(_) => "down",
                RawInput::PointerUp(_) => "up",
                RawInput::PointerLeave(_) => "exit",
                RawInput::Wheel(s) => match s.phase {
                    TouchPhase::Started => "pan-start",
                    TouchPhase::Moved => "pan",
                    TouchPhase::Ended => "pan-end",
                    TouchPhase::Cancelled => "pan-cancel",
                },
                _ => "other",
            })
            .collect()
    }

    /// 两根手指：第二根按下开始旋转，逆时针转 90° 报 +π/2（屏幕的 y 朝下），抬起一根结束，剩下那根不再起手势
    #[test]
    fn two_fingers_twist() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        g.touch(TouchAction::Down, 1, Point::new(Px(100.0), Px(100.0)), t);
        let out = g.touch(TouchAction::Down, 2, Point::new(Px(140.0), Px(100.0)), t);
        assert!(matches!(&out[..], [RawInput::Twist(TwistInput { phase: TouchPhase::Started, .. }), RawInput::Pinch(PinchInput { phase: TouchPhase::Started, .. })]));
        // 第二根手指绕第一根转到正上方（两指间距不变：不报捏合）：逆时针 90°
        let out = g.touch(TouchAction::Move, 2, Point::new(Px(100.0), Px(60.0)), t);
        let [RawInput::Twist(e)] = &out[..] else { panic!("{out:?}") };
        assert!((e.angle - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "{}", e.angle);
        assert_eq!(e.at, Point::new(Px(100.0), Px(80.0)));
        let out = g.touch(TouchAction::Up, 2, Point::new(Px(100.0), Px(60.0)), t);
        assert!(matches!(&out[..], [RawInput::Twist(TwistInput { phase: TouchPhase::Ended, .. }), RawInput::Pinch(PinchInput { phase: TouchPhase::Ended, .. })]));
        assert!(g.touch(TouchAction::Move, 1, Point::new(Px(150.0), Px(100.0)), t).is_empty());
        assert_eq!(kinds(&g.touch(TouchAction::Up, 1, Point::new(Px(150.0), Px(100.0)), t)), ["exit"]);
    }

    /// 两根手指分开：报这一下放大的倍数，位置是两指的中点
    #[test]
    fn two_fingers_pinch() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        g.touch(TouchAction::Down, 1, Point::new(Px(100.0), Px(100.0)), t);
        g.touch(TouchAction::Down, 2, Point::new(Px(140.0), Px(100.0)), t);
        let out = g.touch(TouchAction::Move, 2, Point::new(Px(160.0), Px(100.0)), t);
        let [RawInput::Pinch(e)] = &out[..] else { panic!("{out:?}") };
        assert!((e.scale - 1.5).abs() < 1e-5, "{}", e.scale);
        assert_eq!(e.at, Point::new(Px(130.0), Px(100.0)));
    }

    #[test]
    fn tap_becomes_click() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        let p = Point::new(Px(10.0), Px(10.0));
        g.touch(TouchAction::Down, 1, p, t);
        g.touch(TouchAction::Move, 1, Point::new(Px(13.0), Px(12.0)), t);
        let out = g.touch(TouchAction::Up, 1, Point::new(Px(13.0), Px(12.0)), t + Duration::from_millis(80));
        assert_eq!(kinds(&out), ["move", "down", "up", "exit"]);
    }

    #[test]
    fn drag_becomes_axis_locked_scroll_with_slop_carried() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        g.touch(TouchAction::Down, 1, Point::new(Px(100.0), Px(100.0)), t);
        let out = g.touch(TouchAction::Move, 1, Point::new(Px(103.0), Px(80.0)), t);
        assert_eq!(kinds(&out), ["pan-start", "pan"]);
        let RawInput::Wheel(s) = &out[1] else { unreachable!() };
        assert_eq!(s.delta, WheelDelta::Px(Point::new(Px(0.0), Px(-20.0))), "竖直锁轴，阈值内的位移补上");
        let out = g.touch(TouchAction::Move, 1, Point::new(Px(110.0), Px(70.0)), t);
        let RawInput::Wheel(s) = &out[0] else { unreachable!() };
        assert_eq!(s.delta, WheelDelta::Px(Point::new(Px(0.0), Px(-10.0))));
        let out = g.touch(TouchAction::Up, 1, Point::new(Px(110.0), Px(70.0)), t);
        assert_eq!(kinds(&out), ["pan-end", "exit"]);
    }

    #[test]
    fn long_press_becomes_right_click_and_release_does_nothing() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        g.touch(TouchAction::Down, 1, Point::new(Px(5.0), Px(5.0)), t);
        assert!(g.poll(t + Duration::from_millis(100)).is_empty());
        let out = g.poll(t + tuning().hold);
        assert!(matches!(out[1], RawInput::PointerDown(PointerDown { button: Button::Right, .. })));
        assert_eq!(kinds(&g.touch(TouchAction::Up, 1, Point::new(Px(5.0), Px(5.0)), t + tuning().hold * 2)), ["exit"], "只清掉悬停");
    }

    #[test]
    fn hold_presses_at_once_and_follows_the_finger() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        let p = Point::new(Px(20.0), Px(20.0));
        assert_eq!(kinds(&g.touch(TouchAction::Down, 1, p, t)), ["move"]);
        assert_eq!(kinds(&g.hold(1)), ["down"]);
        assert!(g.pending_since().is_none(), "不再等长按");
        assert!(g.poll(t + tuning().hold * 2).is_empty(), "按住多久都不合成右键");
        let out = g.touch(TouchAction::Move, 1, Point::new(Px(200.0), Px(300.0)), t + tuning().hold * 2);
        let [RawInput::PointerMove(m)] = &out[..] else { panic!("{:?}", kinds(&out)) };
        assert!(m.dragging(), "移动是按住拖动，不是平移");
        let out = g.touch(TouchAction::Up, 1, Point::new(Px(200.0), Px(300.0)), t + tuning().hold * 3);
        let [RawInput::PointerUp(u), RawInput::PointerLeave(_)] = &out[..] else { panic!("{:?}", kinds(&out)) };
        assert_eq!(u.at, Point::new(Px(200.0), Px(300.0)));
    }

    #[test]
    fn quick_hold_is_down_then_up() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        let p = Point::new(Px(20.0), Px(20.0));
        g.touch(TouchAction::Down, 1, p, t);
        g.hold(1);
        assert_eq!(kinds(&g.touch(TouchAction::Up, 1, p, t + Duration::from_millis(60))), ["up", "exit"]);
        // 下一次普通的点按照常
        g.touch(TouchAction::Down, 2, p, t + Duration::from_millis(600));
        assert_eq!(kinds(&g.touch(TouchAction::Up, 2, p, t + Duration::from_millis(650))), ["move", "down", "up", "exit"]);
    }

    #[test]
    fn cancelled_hold_releases_outside() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        let p = Point::new(Px(20.0), Px(20.0));
        g.touch(TouchAction::Down, 1, p, t);
        g.hold(1);
        let out = g.touch(TouchAction::Lost, 1, p, t);
        let [RawInput::PointerUp(u), RawInput::PointerLeave(_)] = &out[..] else { panic!("{:?}", kinds(&out)) };
        assert!(u.at.x < Px(-1000.0), "系统收走的触摸不算点在原处");
    }

    #[test]
    fn hold_ignores_second_finger_and_late_calls() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        let p = Point::new(Px(20.0), Px(20.0));
        g.touch(TouchAction::Down, 1, p, t);
        g.hold(1);
        assert!(g.touch(TouchAction::Down, 2, Point::new(Px(90.0), Px(90.0)), t).is_empty(), "第二根手指不打断");
        assert!(g.hold(2).is_empty());
        assert_eq!(kinds(&g.touch(TouchAction::Move, 1, Point::new(Px(30.0), Px(40.0)), t)), ["move"]);
        assert!(g.touch(TouchAction::Up, 2, Point::new(Px(90.0), Px(90.0)), t).is_empty());
        assert_eq!(kinds(&g.touch(TouchAction::Up, 1, Point::new(Px(30.0), Px(40.0)), t)), ["up", "exit"]);
        // 已经在平移的手势不能再换成按住
        g.touch(TouchAction::Down, 3, p, t);
        g.touch(TouchAction::Move, 3, Point::new(Px(20.0), Px(60.0)), t);
        assert!(g.hold(3).is_empty());
    }

    #[test]
    fn double_tap_counts() {
        let mut g = TouchReader::new();
        let t = Instant::now();
        let p = Point::new(Px(50.0), Px(50.0));
        g.touch(TouchAction::Down, 1, p, t);
        g.touch(TouchAction::Up, 1, p, t);
        g.touch(TouchAction::Down, 2, p, t + Duration::from_millis(150));
        let out = g.touch(TouchAction::Up, 2, p, t + Duration::from_millis(200));
        assert!(matches!(out[1], RawInput::PointerDown(PointerDown { clicks: 2, .. })));
    }
}
