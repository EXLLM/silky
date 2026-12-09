//! 输入事件：键盘、指针（鼠标与触屏）、滚轮（含触摸板 / 触屏的滚动阶段）

use crate::geometry::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Button {
    Left,
    Right,
    Middle,
    /// 鼠标侧键：后退、前进
    Back,
    Forward,
}

/// 按住的修饰键
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// macOS 的 ⌘、其他平台的 Super
    pub meta: bool,
    pub fn_key: bool,
}

impl Mods {
    pub fn shift() -> Self {
        Self { shift: true, ..Self::default() }
    }

    pub fn ctrl() -> Self {
        Self { ctrl: true, ..Self::default() }
    }

    /// 按下的修饰键都在 other 里
    pub fn within(&self, other: &Mods) -> bool {
        (!self.ctrl || other.ctrl)
            && (!self.alt || other.alt)
            && (!self.shift || other.shift)
            && (!self.meta || other.meta)
            && (!self.fn_key || other.fn_key)
    }

    /// 快捷键用的命令键：macOS 上是 ⌘，其他是 Ctrl
    pub fn command(&self) -> bool {
        if cfg!(target_os = "macos") {
            self.meta
        } else {
            self.ctrl
        }
    }
    pub fn any(&self) -> bool {
        self.ctrl || self.alt || self.shift || self.meta || self.fn_key
    }
}

/// 一次按键：key 为小写的键名（"a"、"enter"、"left"、"pageup"……），text 为它输入的字符
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Chord {
    pub mods: Mods,
    pub key: String,
    pub text: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct KeyDown {
    pub chord: Chord,
}

#[derive(Clone, Debug)]
pub struct PointerDown {
    pub button: Button,
    pub at: Point<Px>,
    pub mods: Mods,
    /// 连击次数：1 单击，2 双击……
    pub clicks: usize,
}

#[derive(Clone, Debug)]
pub struct PointerUp {
    pub button: Button,
    pub at: Point<Px>,
    pub mods: Mods,
    pub clicks: usize,
}

#[derive(Clone, Debug, Default)]
pub struct PointerMove {
    pub at: Point<Px>,
    pub held: Option<Button>,
    pub mods: Mods,
}

impl PointerMove {
    /// 按着键移动
    pub fn dragging(&self) -> bool {
        self.held.is_some()
    }
}

#[derive(Clone, Debug, Default)]
pub struct PointerLeave {
    pub at: Point<Px>,
}

/// 滚动阶段：触摸板与触屏有开始、移动、结束；滚轮每一格都是 Moved
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TouchPhase {
    Started,
    #[default]
    Moved,
    Ended,
    Cancelled,
}

/// 滚动量：精确的像素（触摸板、触屏），或滚轮的行数
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum WheelDelta {
    Px(Point<Px>),
    Lines(Point<f32>),
}

impl Default for WheelDelta {
    fn default() -> Self {
        WheelDelta::Px(Point::default())
    }
}

impl WheelDelta {
    /// 换成像素，一行按 line 算
    pub fn in_px(&self, line: Px) -> Point<Px> {
        match *self {
            WheelDelta::Px(p) => p,
            WheelDelta::Lines(l) => Point::new(line * l.x, line * l.y),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct WheelInput {
    pub at: Point<Px>,
    pub delta: WheelDelta,
    pub mods: Mods,
    pub phase: TouchPhase,
    /// 触屏平移时手指此刻的位置（at 固定在手势起点、delta 已锁轴）；其他来源为 None
    pub finger: Option<Point<Px>>,
}

/// 旋转手势：触屏两根手指转动、触控板的旋转（macOS、iOS）。at 为两指的中点（触控板为光标），
/// angle 为这一下转过的角（弧度，屏幕上逆时针为正），阶段同滚动
#[derive(Clone, Debug, Default)]
pub struct TwistInput {
    pub at: Point<Px>,
    pub angle: f32,
    pub phase: TouchPhase,
}

/// 捏合手势：触屏两根手指分开、并拢，触控板的捏合（macOS）。at 为两指的中点（触控板为光标），
/// scale 为这一下相对上一下放大了多少倍（分开大于 1），阶段同滚动
#[derive(Clone, Debug)]
pub struct PinchInput {
    pub at: Point<Px>,
    pub scale: f32,
    pub phase: TouchPhase,
}

/// 平台送来的输入
#[derive(Clone, Debug)]
pub enum RawInput {
    KeyDown(KeyDown),
    Mods(Mods),
    PointerDown(PointerDown),
    PointerUp(PointerUp),
    PointerMove(PointerMove),
    PointerLeave(PointerLeave),
    Wheel(WheelInput),
    /// 只交给窗口级的监听（Screen::input_hook），界面元素不收
    Twist(TwistInput),
    /// 同 Twist，只交给窗口级的监听
    Pinch(PinchInput),
}

impl RawInput {
    /// 窗口按 zoom 倍放大（见 Pane::set_zoom）：平台给的位置、像素滚动量除以它，就是界面里的逻辑像素
    pub(crate) fn unzoomed(self, zoom: f32) -> Self {
        if zoom == 1.0 {
            return self;
        }
        let p = |p: Point<Px>| Point::new(p.x / zoom, p.y / zoom);
        match self {
            RawInput::PointerDown(e) => RawInput::PointerDown(PointerDown { at: p(e.at), ..e }),
            RawInput::PointerUp(e) => RawInput::PointerUp(PointerUp { at: p(e.at), ..e }),
            RawInput::PointerMove(e) => RawInput::PointerMove(PointerMove { at: p(e.at), ..e }),
            RawInput::PointerLeave(e) => RawInput::PointerLeave(PointerLeave { at: p(e.at) }),
            RawInput::Wheel(e) => RawInput::Wheel(WheelInput {
                at: p(e.at),
                delta: match e.delta {
                    WheelDelta::Px(d) => WheelDelta::Px(p(d)),
                    lines => lines,
                },
                finger: e.finger.map(p),
                ..e
            }),
            RawInput::Twist(e) => RawInput::Twist(TwistInput { at: p(e.at), ..e }),
            RawInput::Pinch(e) => RawInput::Pinch(PinchInput { at: p(e.at), ..e }),
            other => other,
        }
    }

    pub(crate) fn at(&self) -> Option<Point<Px>> {
        match self {
            RawInput::PointerDown(e) => Some(e.at),
            RawInput::PointerUp(e) => Some(e.at),
            RawInput::PointerMove(e) => Some(e.at),
            RawInput::PointerLeave(e) => Some(e.at),
            RawInput::Wheel(e) => Some(e.at),
            _ => None,
        }
    }
}

/// 鼠标指针的样子
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CursorKind {
    #[default]
    Arrow,
    Hand,
    Text,
    Grabbing,
    Grab,
    ResizeX,
    ResizeY,
    Forbidden,
}
