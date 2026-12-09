//! 样式：都是常量，写在页面的最后（`static CARD: Skin = col().gap(10.0).pad(14.0)…`），每行直接引用自己的样式。
//! 颜色是调色板里的编号（Ink），换主题只换调色板，不动任何一行

use crate::*;

use crate::layout_types::*;
use crate::solve::Layout;

/// 颜色的编号：应用的调色板里的第几个（见 Engine::set_palette），0 是透明。这一帧才算得出的颜色用 Ui::ink
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Ink(pub u16);

impl Ink {
    pub const NONE: Ink = Ink(0);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shadow {
    pub ink: Ink,
    pub dx: f32,
    pub dy: f32,
    /// 高斯的 σ
    pub blur: f32,
    pub spread: f32,
    /// 只画元素外面的部分（元素是透明的）
    pub outer: bool,
}

/// 外观
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Paint {
    pub fill: Ink,
    /// 渐变的终点色（0 是纯色）、角度（度，0 朝上、90 朝右）
    pub fill2: Ink,
    pub angle: f32,
    pub stroke: Ink,
    /// 描边宽度：上、右、下、左
    pub border: [f32; 4],
    /// 圆角半径（四角相同）
    pub radius: f32,
    pub shadows: &'static [Shadow],
    pub opacity: f32,
}

impl Paint {
    pub const NONE: Paint = Paint { fill: Ink::NONE, fill2: Ink::NONE, angle: 0.0, stroke: Ink::NONE, border: [0.0; 4], radius: 0.0, shadows: &[], opacity: 1.0 };

    pub(crate) fn visible(&self) -> bool {
        self.fill != Ink::NONE || self.fill2 != Ink::NONE || self.stroke != Ink::NONE || !self.shadows.is_empty()
    }
}

/// 动起来的样子。都是 0 时改了就直接到位
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Moves {
    /// 外观（底色、描边、字色、不透明度）变了，用多少秒过渡
    pub look: f32,
    pub look_curve: Curve,
    /// 字色变了按墨染过渡：新颜色在 OKLab 里按阅读顺序从字里扫过去（见 engine/paint.rs 的 sweep_entry）。
    /// 时长、曲线按字的长度自己定，不用 look 的
    pub sweep: bool,
    /// 悬停、按下时的外观
    pub hover: Option<&'static Paint>,
    pub press: Option<&'static Paint>,
    /// Ui::shift、opacity 给的位移、不透明度变了，用多少秒走过去（delay 是先等多久）
    pub shift: f32,
    pub shift_curve: Curve,
    /// 在父节点里的位置变了，从原处滑过去
    pub glide: f32,
    /// 高度跟着内容平滑伸缩（要是块级的容器）
    pub grow: f32,
    pub grow_curve: Curve,
    /// 弹簧伸缩（临界阻尼，1/s），不走 grow 的时长与曲线；0 为不用。down_only 的只有变矮才走，变高马上到位
    pub spring: f32,
    pub down_only: bool,
    /// 收放的途中里面不跟着淡
    pub clear: bool,
    /// 途中的高度不对齐到像素，停下时就是内容自己的高度（框在别的内容中间，对齐了下面的会差一个像素）
    pub grow_exact: bool,
    /// 途中仍对齐像素，落定后按内容的自然高度排。
    pub grow_natural: bool,
    /// 刚出现时淡入升起
    pub enter: f32,
    /// 删掉时留着淡出多少秒
    pub exit: f32,
    /// 滚进视口时入场的条目（见 Ui::entrance）：自己，或排在里面的各个子节点
    pub reveal: bool,
    pub reveal_kids: bool,
    /// 刚出现时从 Ui::arrive 给的地方走过来（样式要写 slide）
    pub arrive: bool,
    /// Ui::shift、arrive 给的是自己宽高的几倍
    pub by_size: bool,
    /// Ui::opacity 少掉的部分里，里面的字按它糊（σ）
    pub blur: f32,
    /// 高度平滑伸缩的：刚出现时从 0 长出来
    pub unfold: bool,
    /// 整块一起出现（换了一页）：里面的不各自淡入升起、不从 0 长出来
    pub quiet: bool,
    /// 里面的字糊多少由 Ui::haze 给
    pub hazy: bool,
    /// Ui::shift 的横向变了，照 slide 的时长曲线走，只是到终点那头不刹车：撞上去（不越过），弹回、停稳（见 motion::ShiftHit）
    pub hits: bool,
}

impl Moves {
    pub const NONE: Moves = Moves {
        look: 0.0,
        look_curve: Curve::EASE_OUT,
        sweep: false,
        hover: None,
        press: None,
        shift: 0.0,
        shift_curve: Curve::EASE_OUT,
        glide: 0.0,
        grow: 0.0,
        grow_curve: Curve::EASE_OUT,
        spring: 0.0,
        down_only: false,
        clear: false,
        grow_exact: false,
        grow_natural: false,
        enter: 0.0,
        exit: 0.0,
        reveal: false,
        reveal_kids: false,
        arrive: false,
        by_size: false,
        blur: 0.0,
        unfold: false,
        quiet: false,
        hazy: false,
        hits: false,
    };
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Skin {
    pub l: Layout,
    pub paint: Paint,
    pub moves: Moves,
    /// 裁掉超出的子孙
    pub clip: bool,
    /// 只裁上下
    pub tall_clip: bool,
    /// 子孙可以在里面滚动（第一个子节点是内容，见 Ui::scroller）
    pub scroll: bool,
    /// 滚动的视口上下缘渐隐多高：到头的那一侧不渐隐
    pub fade: f32,
    pub cursor: CursorKind,
}

/// 满圆角
pub const ROUND: f32 = 9999.0;

const fn len(v: f32) -> Extent {
    Extent::Px(Px(v))
}

const fn part(v: f32) -> Extent {
    Extent::Ratio(v)
}

const FULL: Extent = Extent::Ratio(1.0);

const fn opt(v: f32) -> Extent {
    if v.is_nan() { Extent::Auto } else { len(v) }
}

/// 绝对定位的四边里不写的那一边
pub const ANY: f32 = f32::NAN;

/// 块：子节点自上而下排，横向撑满
pub const fn block() -> Skin {
    Skin { l: Layout::BASE, paint: Paint::NONE, moves: Moves::NONE, clip: false, tall_clip: false, scroll: false, fade: 0.0, cursor: CursorKind::Arrow }
}

/// 横排
pub const fn row() -> Skin {
    let mut s = block();
    s.l.display = Display::Flex;
    s
}

/// 竖排
pub const fn col() -> Skin {
    let mut s = row();
    s.l.direction = FlexDirection::Column;
    s
}

/// 铺满父节点（绝对定位）
pub const fn cover() -> Skin {
    let mut s = block();
    s.l.position = Position::Absolute;
    s.l.inset = Insets { top: len(0.0), right: Extent::Auto, bottom: Extent::Auto, left: len(0.0) };
    s.full()
}

macro_rules! set {
    ($($(#[$m:meta])* $name:ident($($arg:ident : $ty:ty),*) |$s:ident| $body:block)*) => {
        impl Skin {
            $($(#[$m])* pub const fn $name(mut self, $($arg: $ty),*) -> Self {
                let $s = &mut self;
                $body
                self
            })*
        }
    };
}

set! {
    w(v: f32) |s| { s.l.size.width = len(v); }
    h(v: f32) |s| { s.l.size.height = len(v); }
    size(w: f32, h: f32) |s| { s.l.size = Size { width: len(w), height: len(h) }; }
    w_full() |s| { s.l.size.width = FULL; }
    h_full() |s| { s.l.size.height = FULL; }
    /// 占父节点宽度的多少、从左边多少处起
    w_part(k: f32) |s| { s.l.size.width = part(k); }
    left_part(k: f32) |s| { s.l.inset.left = part(k); }
    aspect(v: f32) |s| { s.l.aspect_ratio = Some(v); }
    full() |s| { s.l.size = Size { width: FULL, height: FULL }; }
    min_w(v: f32) |s| { s.l.min_size.width = len(v); }
    min_h(v: f32) |s| { s.l.min_size.height = len(v); }
    max_w(v: f32) |s| { s.l.max_size.width = len(v); }
    max_h(v: f32) |s| { s.l.max_size.height = len(v); }
    pad(v: f32) |s| { s.l.padding = Insets { top: v, right: v, bottom: v, left: v }; }
    pad_xy(x: f32, y: f32) |s| { s.l.padding = Insets { top: y, right: x, bottom: y, left: x }; }
    pad_t(v: f32) |s| { s.l.padding.top = v; }
    pad_r(v: f32) |s| { s.l.padding.right = v; }
    pad_l(v: f32) |s| { s.l.padding.left = v; }
    pad_b(v: f32) |s| { s.l.padding.bottom = v; }
    margin_t(v: f32) |s| { s.l.margin.top = len(v); }
    margin_l(v: f32) |s| { s.l.margin.left = len(v); }
    margin_b(v: f32) |s| { s.l.margin.bottom = len(v); }
    margin_r(v: f32) |s| { s.l.margin.right = len(v); }
    gap(v: f32) |s| { s.l.gap = Size { width: v, height: v }; }
    /// flex: 1 1 0
    grow() |s| { (s.l.grow, s.l.shrink, s.l.basis) = (1.0, 1.0, Extent::Ratio(0.0)); }
    /// 不伸不缩
    fixed() |s| { (s.l.grow, s.l.shrink) = (0.0, 0.0); }
    /// 基准 basis，多出来的按 k 分，不够了收缩
    share(basis: f32, k: f32) |s| { (s.l.grow, s.l.shrink, s.l.basis) = (k, 1.0, len(basis)); }
    max_full() |s| { s.l.max_size.width = FULL; }
    /// 高度向上取整到设备像素
    whole() |s| { s.l.whole_height = true; }
    /// 从后往前排
    reversed() |s| { s.l.direction = match s.l.direction { FlexDirection::Column => FlexDirection::ColumnReverse, _ => FlexDirection::RowReverse }; }
    trail() |s| { s.l.align_items = Some(AlignItems::End); }
    center() |s| { s.l.align_items = Some(AlignItems::Center); }
    start() |s| { s.l.align_items = Some(AlignItems::Start); }
    middle() |s| { s.l.justify = Some(JustifyContent::Center); }
    end() |s| { s.l.justify = Some(JustifyContent::End); }
    between() |s| { s.l.justify = Some(JustifyContent::SpaceBetween); }
    wrap() |s| { s.l.wrap = FlexWrap::Wrap; }
    /// 放不下时折行，各行项数尽量一样多
    wrap_even() |s| { s.l.wrap = FlexWrap::Balance; }
    abs_right(right: f32, top: f32) |s| {
        s.l.position = Position::Absolute;
        s.l.inset.right = len(right);
        s.l.inset.top = len(top);
    }
    abs_low(left: f32, bottom: f32) |s| {
        s.l.position = Position::Absolute;
        s.l.inset.left = len(left);
        s.l.inset.bottom = len(bottom);
    }
    abs(left: f32, top: f32) |s| {
        s.l.position = Position::Absolute;
        s.l.inset.left = len(left);
        s.l.inset.top = len(top);
    }
    /// 绝对定位，上、右、下、左各离父节点的内缘多少（ANY 不写）
    pin(t: f32, r: f32, b: f32, l: f32) |s| {
        s.l.position = Position::Absolute;
        s.l.inset = Insets { top: opt(t), right: opt(r), bottom: opt(b), left: opt(l) };
    }
    /// 绝对定位，四边离父节点的内缘 v（负的是往外伸）
    inset(v: f32) |s| {
        s.l.position = Position::Absolute;
        s.l.inset = Insets { top: len(v), right: len(v), bottom: len(v), left: len(v) };
    }
    hidden() |s| {
        s.clip = true;
        s.l.overflow = Point { x: Overflow::Hidden, y: Overflow::Hidden };
    }
    /// 只裁上下
    hidden_y() |s| {
        (s.clip, s.tall_clip) = (true, true);
        s.l.overflow.y = Overflow::Hidden;
    }
    fill(ink: Ink) |s| { s.paint.fill = ink; }
    /// 自上而下（180 度）之类的渐变
    gradient(angle: f32, from: Ink, to: Ink) |s| { (s.paint.angle, s.paint.fill, s.paint.fill2) = (angle, from, to); }
    /// 描边：占排版的地方
    border(v: f32, ink: Ink) |s| {
        s.l.border = Insets { top: v, right: v, bottom: v, left: v };
        s.paint.border = [v; 4];
        s.paint.stroke = ink;
    }
    border_t(v: f32, ink: Ink) |s| {
        s.l.border.top = v;
        s.paint.border[0] = v;
        s.paint.stroke = ink;
    }
    round(v: f32) |s| { s.paint.radius = v; }
    shadows(v: &'static [Shadow]) |s| { s.paint.shadows = v; }
    opacity(v: f32) |s| { s.paint.opacity = v; }
    cursor(v: CursorKind) |s| { s.cursor = v; }
    pointer() |s| { s.cursor = CursorKind::Hand; }
    /// 外观变化过渡
    ease(secs: f32) |s| { s.moves.look = secs; }
    ease_on(secs: f32, curve: Curve) |s| { (s.moves.look, s.moves.look_curve) = (secs, curve); }
    /// 字色按墨染过渡（要同时写 ease）
    sweep() |s| { s.moves.sweep = true; }
    hover(p: &'static Paint) |s| { s.moves.hover = Some(p); }
    press(p: &'static Paint) |s| { s.moves.press = Some(p); }
    slide(secs: f32, curve: Curve) |s| { (s.moves.shift, s.moves.shift_curve) = (secs, curve); }
    glide(secs: f32) |s| { s.moves.glide = secs; }
    /// 横向挪动撞上终点再弹回（见 Moves::hits）
    hits() |s| { s.moves.hits = true; }
    smooth() |s| { s.moves.grow = crate::fx::GROW; }
    smooth_natural() |s| { s.moves.grow = crate::fx::GROW; s.moves.grow_natural = true; }
    smooth_on(secs: f32, curve: Curve) |s| { (s.moves.grow, s.moves.grow_curve, s.moves.grow_exact) = (secs, curve, true); }
    /// 高度用弹簧跟着内容
    springs(omega: f32) |s| { (s.moves.grow, s.moves.spring) = (1.0, omega); }
    /// 变高马上到位，变矮用弹簧收回去
    springs_down(omega: f32) |s| { (s.moves.grow, s.moves.spring, s.moves.down_only) = (1.0, omega, true); }
    clear() |s| { s.moves.clear = true; }
    hazy() |s| { s.moves.hazy = true; }
    blurs(sigma: f32) |s| { s.moves.blur = sigma; }
    /// 伸缩的高度途中、停下都对齐到像素
    snapped() |s| { s.moves.grow_exact = false; }
    appear() |s| { s.moves.enter = crate::fx::APPEAR; }
    exit(secs: f32) |s| { s.moves.exit = secs; }
    reveal() |s| { s.moves.reveal = true; }
    reveal_kids() |s| { s.moves.reveal_kids = true; }
    arrives() |s| { s.moves.arrive = true; }
    by_size() |s| { s.moves.by_size = true; }
    unfolds() |s| { s.moves.unfold = true; }
    quiet() |s| { s.moves.quiet = true; }
    fades(v: f32) |s| { s.fade = v; }
    /// 滚动的视口：裁掉超出的
    scrolls() |s| {
        s.scroll = true;
        s.clip = true;
        s.l.overflow = Point { x: Overflow::Hidden, y: Overflow::Hidden };
    }
}

/// 折行的规矩
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Wrap {
    #[default]
    Wrap,
    /// 一行到底
    Line,
    /// 一行，放不下的换成省略号
    Ellipsis,
}

/// 不写行高的字：行高是字号的 1.5 倍（正文常用的行距）。不按字体量：各平台界面字体不同，排版要一样
pub const DEFAULT_LINE: f32 = 1.5;

/// 字样
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Type {
    pub size: f32,
    /// 行高，0 是字号的 DEFAULT_LINE（1.5）倍
    pub line: f32,
    pub weight: f32,
    pub italic: bool,
    /// 第几种字体（见 Engine::set_fonts），0 是界面字体
    pub family: u8,
    pub ink: Ink,
    pub wrap: Wrap,
    pub align: TextAlign,
    /// 最多折几次，0 不限
    pub clamp: u8,
}

/// 字样：字号、颜色（其余的接着写：`.line(17.0).medium()`）
pub const fn ty(size: f32, ink: Ink) -> Type {
    Type { size, line: 0.0, weight: 400.0, italic: false, family: 0, ink, wrap: Wrap::Wrap, align: TextAlign::Left, clamp: 0 }
}

impl Type {
    pub const fn line(mut self, v: f32) -> Self {
        self.line = v;
        self
    }
    pub const fn medium(mut self) -> Self {
        self.weight = 500.0;
        self
    }
    pub const fn semibold(mut self) -> Self {
        self.weight = 600.0;
        self
    }
    pub const fn bold(mut self) -> Self {
        self.weight = 700.0;
        self
    }
    pub const fn ink(mut self, ink: Ink) -> Self {
        self.ink = ink;
        self
    }
    pub const fn single(mut self) -> Self {
        self.wrap = Wrap::Line;
        self
    }
    pub const fn clamp(mut self, n: u8) -> Self {
        self.clamp = n;
        self
    }
    pub const fn family(mut self, family: u8) -> Self {
        self.family = family;
        self
    }
    pub const fn ellipsis(mut self) -> Self {
        self.wrap = Wrap::Ellipsis;
        self
    }

    /// 排版要用的那部分（颜色不算）
    pub(crate) fn shape(&self) -> Type {
        Type { ink: Ink::NONE, ..*self }
    }

    /// 行高（逻辑像素）：没写的按 DEFAULT_LINE
    pub fn line_height(&self) -> f32 {
        if self.line > 0.0 { self.line } else { self.size * DEFAULT_LINE }
    }
}
