//! 几何类型：逻辑像素（Px），点、尺寸、矩形、四边、四角，
//! 以及布局用的长度（Extent / Room）

use std::fmt::Debug;
use std::ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Neg, Sub, SubAssign};

use smallvec::SmallVec;

/// 逻辑像素（与缩放无关）
#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(transparent)]
pub struct Px(pub f32);

impl Px {
    #[inline]
    pub fn as_f32(self) -> f32 {
        self.0
    }
    #[inline]
    pub fn floor(self) -> Self {
        Self(self.0.floor())
    }
    #[inline]
    pub fn ceil(self) -> Self {
        Self(self.0.ceil())
    }
    #[inline]
    pub fn round(self) -> Self {
        Self(self.0.round())
    }
    #[inline]
    pub fn abs(self) -> Self {
        Self(self.0.abs())
    }
    #[inline]
    pub fn signum(self) -> f32 {
        self.0.signum()
    }
    #[inline]
    pub fn min(self, o: Self) -> Self {
        Self(self.0.min(o.0))
    }
    #[inline]
    pub fn max(self, o: Self) -> Self {
        Self(self.0.max(o.0))
    }
    #[inline]
    pub fn clamp(self, lo: Self, hi: Self) -> Self {
        // 不用 f32::clamp：布局算出来的上下界可能反过来或是 NaN，它会直接 panic。反过来时取 hi
        Self(self.0.max(lo.0).min(hi.0))
    }
    #[inline]
    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }
    /// 换算成设备像素
    #[inline]
    pub fn scale(self, factor: f32) -> f32 {
        self.0 * factor
    }
}

/// 相等、大小、哈希三者一致：+0 与 −0 是同一个值（== 本来就这么看）。NaN 不是几何量，只保证排得出顺序
impl Eq for Px {}
impl PartialOrd for Px {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Px {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.partial_cmp(&other.0).unwrap_or_else(|| self.0.total_cmp(&other.0))
    }
}
impl std::hash::Hash for Px {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // 加 0 把 −0 变成 +0
        (self.0 + 0.0).to_bits().hash(state);
    }
}

impl std::fmt::Display for Px {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}px", self.0)
    }
}

macro_rules! scalar_ops {
    ($t:ident) => {
        impl Add for $t {
            type Output = $t;
            #[inline]
            fn add(self, o: $t) -> $t {
                $t(self.0 + o.0)
            }
        }
        impl Sub for $t {
            type Output = $t;
            #[inline]
            fn sub(self, o: $t) -> $t {
                $t(self.0 - o.0)
            }
        }
        impl Neg for $t {
            type Output = $t;
            #[inline]
            fn neg(self) -> $t {
                $t(-self.0)
            }
        }
        impl Mul<f32> for $t {
            type Output = $t;
            #[inline]
            fn mul(self, o: f32) -> $t {
                $t(self.0 * o)
            }
        }
        impl Mul<$t> for f32 {
            type Output = $t;
            #[inline]
            fn mul(self, o: $t) -> $t {
                $t(self * o.0)
            }
        }
        impl Mul<$t> for $t {
            type Output = $t;
            #[inline]
            fn mul(self, o: $t) -> $t {
                $t(self.0 * o.0)
            }
        }
        impl Div<f32> for $t {
            type Output = $t;
            #[inline]
            fn div(self, o: f32) -> $t {
                $t(self.0 / o)
            }
        }
        impl Div<$t> for $t {
            type Output = f32;
            #[inline]
            fn div(self, o: $t) -> f32 {
                self.0 / o.0
            }
        }
        impl AddAssign for $t {
            #[inline]
            fn add_assign(&mut self, o: $t) {
                self.0 += o.0;
            }
        }
        impl SubAssign for $t {
            #[inline]
            fn sub_assign(&mut self, o: $t) {
                self.0 -= o.0;
            }
        }
        impl MulAssign<f32> for $t {
            #[inline]
            fn mul_assign(&mut self, o: f32) {
                self.0 *= o;
            }
        }
        impl DivAssign<f32> for $t {
            #[inline]
            fn div_assign(&mut self, o: f32) {
                self.0 /= o;
            }
        }
        impl From<f32> for $t {
            #[inline]
            fn from(v: f32) -> $t {
                $t(v)
            }
        }
        impl From<$t> for f32 {
            #[inline]
            fn from(v: $t) -> f32 {
                v.0
            }
        }
        impl From<$t> for f64 {
            #[inline]
            fn from(v: $t) -> f64 {
                v.0 as f64
            }
        }
        impl std::iter::Sum for $t {
            fn sum<I: Iterator<Item = $t>>(iter: I) -> $t {
                iter.fold($t(0.0), |a, b| a + b)
            }
        }
    };
}

scalar_ops!(Px);

/// 与 f32 一样能做加减乘除的标量
pub trait Scalar: Copy + Default + Debug + PartialOrd + Add<Output = Self> + Sub<Output = Self> {}
impl<T: Copy + Default + Debug + PartialOrd + Add<Output = T> + Sub<Output = T>> Scalar for T {}

#[inline]
fn pmin<T: PartialOrd>(a: T, b: T) -> T {
    if b < a {
        b
    } else {
        a
    }
}
#[inline]
fn pmax<T: PartialOrd>(a: T, b: T) -> T {
    if b > a {
        b
    } else {
        a
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct Point<T> {
    pub x: T,
    pub y: T,
}

impl<T> Point<T> {
    pub const fn new(x: T, y: T) -> Self {
        Self { x, y }
    }
    pub fn map<U>(self, f: impl Fn(T) -> U) -> Point<U> {
        Point { x: f(self.x), y: f(self.y) }
    }
}

impl<T: Scalar> Point<T> {
    pub fn max(&self, o: &Self) -> Self {
        Point::new(pmax(self.x, o.x), pmax(self.y, o.y))
    }
    pub fn min(&self, o: &Self) -> Self {
        Point::new(pmin(self.x, o.x), pmin(self.y, o.y))
    }
}

impl Point<Px> {
    pub fn scale(&self, f: f32) -> Point<f32> {
        Point::new(self.x.scale(f), self.y.scale(f))
    }
    /// 到原点的距离
    pub fn magnitude(&self) -> f32 {
        (self.x.0 * self.x.0 + self.y.0 * self.y.0).sqrt()
    }
}

impl<T: Add<Output = T>> Add for Point<T> {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Point::new(self.x + o.x, self.y + o.y)
    }
}
impl<T: Sub<Output = T>> Sub for Point<T> {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Point::new(self.x - o.x, self.y - o.y)
    }
}
impl<T: Neg<Output = T>> Neg for Point<T> {
    type Output = Self;
    fn neg(self) -> Self {
        Point::new(-self.x, -self.y)
    }
}
impl<T: Mul<f32, Output = T>> Mul<f32> for Point<T> {
    type Output = Self;
    fn mul(self, o: f32) -> Self {
        Point::new(self.x * o, self.y * o)
    }
}
impl<T: Div<f32, Output = T>> Div<f32> for Point<T> {
    type Output = Self;
    fn div(self, o: f32) -> Self {
        Point::new(self.x / o, self.y / o)
    }
}
impl<T: AddAssign> AddAssign for Point<T> {
    fn add_assign(&mut self, o: Self) {
        self.x += o.x;
        self.y += o.y;
    }
}
impl<T: SubAssign> SubAssign for Point<T> {
    fn sub_assign(&mut self, o: Self) {
        self.x -= o.x;
        self.y -= o.y;
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct Size<T> {
    pub width: T,
    pub height: T,
}

impl<T> Size<T> {
    pub const fn new(width: T, height: T) -> Self {
        Self { width, height }
    }
    pub fn map<U>(self, f: impl Fn(T) -> U) -> Size<U> {
        Size { width: f(self.width), height: f(self.height) }
    }
}

impl Size<Px> {
    pub fn scale(&self, f: f32) -> Size<f32> {
        Size::new(self.width.scale(f), self.height.scale(f))
    }
}

impl<T: Mul<f32, Output = T>> Mul<f32> for Size<T> {
    type Output = Self;
    fn mul(self, o: f32) -> Self {
        Size::new(self.width * o, self.height * o)
    }
}
impl<T: Div<f32, Output = T>> Div<f32> for Size<T> {
    type Output = Self;
    fn div(self, o: f32) -> Self {
        Size::new(self.width / o, self.height / o)
    }
}
impl<T: Add<Output = T>> Add for Size<T> {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Size::new(self.width + o.width, self.height + o.height)
    }
}
impl<T: Sub<Output = T>> Sub for Size<T> {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Size::new(self.width - o.width, self.height - o.height)
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct Rect<T> {
    pub x: T,
    pub y: T,
    pub width: T,
    pub height: T,
}

impl<T: Scalar> Rect<T> {
    pub const fn new(origin: Point<T>, size: Size<T>) -> Self {
        Self { x: origin.x, y: origin.y, width: size.width, height: size.height }
    }
    /// 左上角
    pub fn at(&self) -> Point<T> {
        Point::new(self.x, self.y)
    }
    /// 尺寸
    pub fn size(&self) -> Size<T> {
        Size::new(self.width, self.height)
    }
    pub fn spanning(a: Point<T>, b: Point<T>) -> Self {
        Self { x: a.x, y: a.y, width: b.x - a.x, height: b.y - a.y }
    }
    #[inline]
    pub fn left(&self) -> T {
        self.x
    }
    #[inline]
    pub fn top(&self) -> T {
        self.y
    }
    #[inline]
    pub fn right(&self) -> T {
        self.x + self.width
    }
    #[inline]
    pub fn bottom(&self) -> T {
        self.y + self.height
    }
    pub fn bottom_right(&self) -> Point<T> {
        Point::new(self.right(), self.bottom())
    }
    pub fn contains(&self, p: &Point<T>) -> bool {
        p.x >= self.left() && p.x < self.right() && p.y >= self.top() && p.y < self.bottom()
    }
    pub fn intersects(&self, o: &Self) -> bool {
        self.left() < o.right() && o.left() < self.right() && self.top() < o.bottom() && o.top() < self.bottom()
    }
    /// 交集；不相交时尺寸为零
    pub fn intersect(&self, o: &Self) -> Self {
        let a = self.at().max(&o.at());
        let b = Point::new(pmin(self.right(), o.right()), pmin(self.bottom(), o.bottom()));
        let b = b.max(&a);
        Self::spanning(a, b)
    }
    pub fn union(&self, o: &Self) -> Self {
        let a = self.at().min(&o.at());
        let b = Point::new(pmax(self.right(), o.right()), pmax(self.bottom(), o.bottom()));
        Self::spanning(a, b)
    }
    pub fn is_empty(&self) -> bool {
        !(self.width > T::default()) || !(self.height > T::default())
    }
}

impl<T: Scalar + Mul<f32, Output = T> + Div<f32, Output = T>> Rect<T> {
    pub fn center(&self) -> Point<T> {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
    pub fn around(center: Point<T>, sz: Size<T>) -> Self {
        Self::new(Point::new(center.x - sz.width / 2.0, center.y - sz.height / 2.0), sz)
    }
    /// 四边各向外扩 amount
    pub fn grow(&self, amount: T) -> Self {
        Self {
            x: self.x - amount,
            y: self.y - amount,
            width: self.width + amount * 2.0,
            height: self.height + amount * 2.0,
        }
    }
    /// 四边各向内缩 amount
    pub fn inset(&self, amount: T) -> Self {
        Self {
            x: self.x + amount,
            y: self.y + amount,
            width: self.width - amount * 2.0,
            height: self.height - amount * 2.0,
        }
    }
}

impl Rect<Px> {
    pub fn scale(&self, f: f32) -> Rect<f32> {
        Rect { x: self.x.scale(f), y: self.y.scale(f), width: self.width.scale(f), height: self.height.scale(f) }
    }
    pub fn offset(&self, d: Point<Px>) -> Self {
        Self { x: self.x + d.x, y: self.y + d.y, width: self.width, height: self.height }
    }
}

impl<T: Add<Output = T> + Copy> Add<Point<T>> for Rect<T> {
    type Output = Self;
    fn add(self, d: Point<T>) -> Self {
        Self { x: self.x + d.x, y: self.y + d.y, width: self.width, height: self.height }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct Insets<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T: Copy> Insets<T> {
    pub fn all(v: T) -> Self {
        Self { top: v, right: v, bottom: v, left: v }
    }
    pub fn map<U>(&self, f: impl Fn(&T) -> U) -> Insets<U> {
        Insets { top: f(&self.top), right: f(&self.right), bottom: f(&self.bottom), left: f(&self.left) }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct Radii<T> {
    pub top_left: T,
    pub top_right: T,
    pub bottom_right: T,
    pub bottom_left: T,
}

impl<T: Copy> Radii<T> {
    pub fn all(v: T) -> Self {
        Self { top_left: v, top_right: v, bottom_right: v, bottom_left: v }
    }
    pub fn map<U>(&self, f: impl Fn(&T) -> U) -> Radii<U> {
        Radii {
            top_left: f(&self.top_left),
            top_right: f(&self.top_right),
            bottom_right: f(&self.bottom_right),
            bottom_left: f(&self.bottom_left),
        }
    }
}

impl Radii<Px> {
    /// 圆角半径不超过矩形短边的一半
    pub fn clamped_to(self, s: Size<Px>) -> Self {
        let m = s.width.min(s.height) / 2.0;
        self.map(|r| (*r).min(m).max(Px(0.0)))
    }
}

impl From<Px> for Radii<Px> {
    fn from(v: Px) -> Self {
        Radii::all(v)
    }
}

/// 一段 [a, a + len)（逻辑像素）对齐到设备像素：两头各自取整。keep_len 或不到一个设备像素时只对齐起点、长度不变（见 LayoutEngine::place）
pub(crate) fn snap_span(a: f32, len: f32, scale: f32, keep_len: bool) -> (f32, f32) {
    let (a, len) = snap_wide(f64::from(a), len, scale, keep_len);
    (a as f32, len)
}

pub(crate) fn snap_wide(a: f64, len: f32, scale: f32, keep_len: bool) -> (f64, f32) {
    let (s, l) = (f64::from(scale), f64::from(len));
    let a0 = round_edge(a * s);
    if keep_len || !(l * s >= 1.0) {
        return (a0 / s, len);
    }
    let a1 = round_edge((a + l) * s);
    (a0 / s, ((a1 - a0).max(1.0) / s) as f32)
}

/// 怎么对齐到设备像素：几张网格（比例）按权重混着对齐，剩下的权重不对齐。平时是此刻比例的那一张（权重 1）；
/// 页面缩放途中（见 Pane::set_zoom）由起点、终点两张网格按缩放走了几成交接，起止各自正好对齐、途中连续。
/// 应用里眼下不交接（缩放途中 FREE，落定一帧对齐；理由见 silky-chat 的 view/zoom.rs 开头与 HANDOFF），没人 set_snap 时与没有它一样
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Snap {
    /// (权重, 比例)：权重为 0 的不用
    terms: [(f32, f32); 3],
    /// 长度（整块凑整、伸缩的高度）按哪几张网格、多少权重取整：平时同 terms。缩放交接时另给（见 with_lens）
    lens: [(f32, f32); 3],
    /// 按各张网格的比例时边会在哪（照这一路随比例怎么挪往前、往后推，见 span_at）对齐，不按此刻的位置：
    /// 缩放途中随比例挪的边（钉住焦点的平移、靠右排的）零头不随它一帧帧进进舍舍
    ahead: bool,
}

impl Snap {
    /// 不对齐
    pub const FREE: Snap = Snap { terms: [(0.0, 1.0); 3], lens: [(0.0, 1.0); 3], ahead: false };

    /// 对齐到比例 scale 的设备像素
    pub fn grid(scale: f32) -> Self {
        let terms = [(1.0, scale), (0.0, 1.0), (0.0, 1.0)];
        Snap { terms, lens: terms, ahead: false }
    }

    /// 各张网格按权重；权重和超过 1 的按比例缩到 1，多出的项丢掉最轻的
    pub fn mix(terms: &[(f32, f32)]) -> Self {
        let mut t: SmallVec<[(f32, f32); 6]> = terms.iter().copied().filter(|&(w, s)| w > 1e-6 && s > 0.0).collect();
        t.sort_by(|a, b| b.0.total_cmp(&a.0));
        t.truncate(3);
        let sum: f32 = t.iter().map(|x| x.0).sum();
        let mut out = Snap::FREE;
        for (k, &(w, s)) in t.iter().enumerate() {
            out.terms[k] = (if sum > 1.0 { w / sum } else { w }, s);
        }
        out.lens = out.terms;
        out
    }

    /// 页面缩放的交接：这一段从比例 s0 起步（那时画的是 from），要去 t，此刻 s。
    /// 摆放按 p = (s − s0) / (t − s0) 把 from 换成 t 的网格（p 与各边走过的距离成正比，起止各自正好对齐）；
    /// 长度按 q = p·t / s 交接，逻辑位置 = A + q·B 时各边的设备像素位置随比例成直线，按边推的位置（ahead）就推得准
    pub fn handoff(s0: f32, from: Snap, s: f32, t: f32) -> Self {
        let p = if (t - s0).abs() < 1e-6 { 1.0 } else { ((s - s0) / (t - s0)).clamp(0.0, 1.0) };
        let q = (p * t / s).clamp(0.0, 1.0);
        let blend = |w: f32, base: Snap| {
            let mut terms: SmallVec<[(f32, f32); 4]> = base.terms().map(|(x, g)| (x * (1.0 - w), g)).collect();
            terms.push((w, t));
            Snap::mix(&terms)
        };
        blend(p, from).with_lens(blend(q, from.lens())).ahead()
    }

    /// 长度按另一组网格、权重取整（见 lens）
    pub fn with_lens(self, lens: Snap) -> Self {
        Snap { lens: lens.terms, ..self }
    }

    /// 长度取整用的那组（见 lens）
    pub fn lens(&self) -> Snap {
        Snap { terms: self.lens, lens: self.lens, ahead: false }
    }

    /// 见 ahead
    pub fn ahead(self) -> Self {
        Snap { ahead: true, ..self }
    }

    pub fn is_ahead(&self) -> bool {
        self.ahead
    }

    pub fn terms(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        self.terms.iter().copied().filter(|t| t.0 > 0.0)
    }

    /// 只有一张网格、权重 1：(比例)
    pub fn whole_grid(&self) -> Option<f32> {
        (self.terms[0].0 >= 1.0 && self.terms[1].0 == 0.0).then_some(self.terms[0].1)
    }

    pub fn is_free(&self) -> bool {
        self.terms().next().is_none()
    }

    /// 同 snap_wide：各张网格各自对齐两头，再按权重混
    pub fn span(&self, a: f64, len: f32, keep_len: bool) -> (f64, f32) {
        if let Some(s) = self.whole_grid() {
            return snap_wide(a, len, s, keep_len);
        }
        let (mut a0, mut a1, mut rest) = (0.0f64, 0.0f64, 1.0f64);
        for (w, s) in self.terms() {
            let (x, l) = snap_wide(a, len, s, keep_len);
            a0 += f64::from(w) * x;
            a1 += f64::from(w) * (x + f64::from(l));
            rest -= f64::from(w);
        }
        let (x, y) = (a0 + rest * a, a1 + rest * (a + f64::from(len)));
        (x, (y - x) as f32)
    }

    /// 同 span，此刻的比例 s 下两头的设备像素位置随比例挪得多快（k，d(位置 × s) / ds）已知：
    /// 每张网格按它的比例 g 时两头会在哪（a·s + k·(g − s)）取整，零头（设备像素）按权重补到此刻的位置上。
    /// 位置随比例线性地挪（缩放钉住焦点、按视口宽度排、高度按 lens 交接着凑整都是）时推出的是同一个位置、零头不变；
    /// 到了 g 那一帧就是 g 下的取整
    pub fn span_at(&self, a: f64, len: f32, keep_len: bool, s: f32, k: [f64; 2]) -> (f64, f32) {
        if !self.ahead || self.whole_grid().is_some_and(|g| g == s) {
            return self.span(a, len, keep_len);
        }
        let (s, l) = (f64::from(s), f64::from(len));
        let (xa, xb) = (a * s, (a + l) * s);
        let (mut da, mut db) = (0.0f64, 0.0f64);
        for (w, g) in self.terms() {
            let gd = f64::from(g);
            let (pa, pb) = (xa + k[0] * (gd - s), xb + k[1] * (gd - s));
            let (x, n) = snap_wide(pa / gd, ((pb - pa) / gd) as f32, g, keep_len);
            da += f64::from(w) * (x * gd - pa);
            db += f64::from(w) * ((x + f64::from(n)) * gd - pb);
        }
        let (x, y) = (a + da / s, a + l + db / s);
        (x, (y - x) as f32)
    }

    /// 同 edge，随比例挪得多快 k 已知（见 span_at）
    pub fn edge_at(&self, v: f64, s: f32, k: f64) -> f64 {
        self.span_at(v, 0.0, true, s, [k, k]).0
    }

    /// 一个长度按各张网格取整（f），再按权重混（用 lens 那组）
    fn len_with(&self, h: f32, f: impl Fn(f32, f32) -> f32) -> f32 {
        let l = self.lens();
        if let Some(s) = l.whole_grid() {
            return f(h, s);
        }
        let mut rest = 1.0;
        let mut out = 0.0;
        for (w, s) in l.terms() {
            out += w * f(h, s);
            rest -= w;
        }
        out + rest * h
    }

    /// 长度四舍五入到设备像素
    pub fn round_len(&self, h: f32) -> f32 {
        self.len_with(h, |h, s| (h * s).round() / s)
    }

    /// 长度凑整到设备像素（往上，见 Style::whole）
    pub fn ceil_len(&self, h: f32) -> f32 {
        self.len_with(h, |h, s| (h * s - 1.0 / 64.0).ceil() / s)
    }

    /// 一个位置对齐（同 round_edge，逻辑像素）
    pub fn edge(&self, v: f64) -> f64 {
        self.span(v, 0.0, true).0
    }
}

/// 取整到设备像素，整体平移整数个像素时结果跟着平移：正好半个像素的一律往下。f32::round 是背离 0 的，
/// 滚动时同一行从窗口里走到窗口上缘之外（坐标变负）、或者原点带着浮点误差，半个像素就一会儿往上一会儿往下，行与行之间抽动一个像素。
/// 离半个像素不到 1/64 的都算正好（单独对齐的框按 f32 的窗口坐标算，滚得很远时误差有这么大）。
/// 引擎排的节点和 Pane 自己对齐的框都用这一份：两边差一点，半个像素处就会差出一像素
pub(crate) fn round_edge(v: f64) -> f64 {
    (v + 0.5 + 1.0 / 64.0).floor()
}

/// 水平 / 竖直
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_clamp_tolerates_inverted_and_nan_bounds() {
        assert_eq!(Px(5.0).clamp(Px(0.0), Px(3.0)), Px(3.0));
        assert_eq!(Px(-1.0).clamp(Px(0.0), Px(3.0)), Px(0.0));
        assert_eq!(Px(1.0).clamp(Px(4.0), Px(2.0)), Px(2.0));
        assert_eq!(Px(1.0).clamp(Px(f32::NAN), Px(0.5)), Px(0.5));
        assert_eq!(Px(f32::NAN).clamp(Px(0.0), Px(2.0)), Px(0.0));
    }

    #[test]
    fn signed_zeros_are_one_value() {
        use std::hash::BuildHasher;
        let h = std::collections::hash_map::RandomState::new();
        assert_eq!(Px(0.0), Px(-0.0));
        assert_eq!(Px(0.0).cmp(&Px(-0.0)), std::cmp::Ordering::Equal);
        assert_eq!(h.hash_one(Px(0.0)), h.hash_one(Px(-0.0)));
        assert!(Px(-1.0) < Px(-0.0) && Px(0.0) < Px(1.0));
    }

    #[test]
    fn intersect_disjoint_is_empty() {
        let a = Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(10.0), Px(10.0)));
        let b = Rect::new(Point::new(Px(20.0), Px(0.0)), Size::new(Px(10.0), Px(10.0)));
        assert!(a.intersect(&b).is_empty());
        assert!(!a.intersects(&b));
    }
}
