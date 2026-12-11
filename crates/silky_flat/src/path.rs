//! 矢量路径：按 SVG 的命令描出轮廓，填充或描边（坐标是逻辑像素、可以是小数）。
//!
//! 构造时把要涂的区域化成它的边界：一圈有向线段，区域里环绕数是 1、外面是 0，重叠的部分（描边的拐角、
//! 交叉的两笔、贴得很近的两条线）已经并成一块。渲染时每个像素按这些边在像素方格里精确地积分出被盖住的面积
//! （renderer/path.wgsl）：抗锯齿是方格滤波的真值，不是多重采样的几档台阶。
//!
//! 全部自己算，不经过三角化：
//! - 曲线按 Wang 公式均匀拆成折线（偏离不超过 CURVE_TOLERANCE），SVG 的弧先换成每段不超过 90° 的三次曲线；
//! - 描边：每条折线两侧各偏移半个线宽，拐角外侧补圆弧（或斜接、斜切），内侧取两条偏移线的交点（交点不在两段上时绕回拐点），
//!   两头补线头。这样得到的轮廓按非零规则正好等于“每段一个矩形 + 外侧的扇形 + 线头”的并集；
//! - 圆头、圆角的多边形按面积相等放顶点（顶点略在圆外），不像顶点放在圆上那样每个像素都偏小；
//! - 并集（union_edges）：按所有顶点的高度把平面切成横条，条里各边若有交点再在交点处切开，次序固定的条里从左往右数环绕数，
//!   只留下“里外”切换的边，同一条边在相邻横条里接起来。交点按直线精确求，不并掉靠得近的顶点。
//!
//! 与逐像素真值（胶囊的并集，按真实几何逐行精确求覆盖率）对照见 tests。

use std::sync::Arc;

use crate::geometry::*;

/// 曲线拆折线的容差（逻辑像素）
const CURVE_TOLERANCE: f64 = 0.005;

type P = [f64; 2];

/// 线头的样式
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineCap {
    #[default]
    Butt,
    Square,
    Round,
}

/// 拐角的样式。Miter 超过 miter_limit 时退成斜切，MiterClip 在 miter_limit 处截平
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineJoin {
    #[default]
    Miter,
    MiterClip,
    Round,
    Bevel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FillRule {
    #[default]
    EvenOdd,
    NonZero,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeOptions {
    pub line_width: f32,
    pub start_cap: LineCap,
    pub end_cap: LineCap,
    pub line_join: LineJoin,
    /// 斜接长度 / 半线宽的上限（与 SVG 的 stroke-miterlimit 同义）
    pub miter_limit: f32,
}

impl Default for StrokeOptions {
    fn default() -> Self {
        Self { line_width: 1.0, start_cap: LineCap::Butt, end_cap: LineCap::Butt, line_join: LineJoin::Miter, miter_limit: 4.0 }
    }
}

impl StrokeOptions {
    pub fn with_line_width(mut self, w: f32) -> Self {
        self.line_width = w;
        self
    }

    pub fn with_line_cap(mut self, cap: LineCap) -> Self {
        (self.start_cap, self.end_cap) = (cap, cap);
        self
    }

    pub fn with_line_join(mut self, join: LineJoin) -> Self {
        self.line_join = join;
        self
    }

    pub fn with_miter_limit(mut self, limit: f32) -> Self {
        self.miter_limit = limit.max(1.0);
        self
    }
}

/// 一条路径要涂的区域，按边界存（见模块注释）
#[derive(Clone, Debug)]
pub struct Path {
    /// 有向线段 (x0, y0, x1, y1)，逻辑像素。往下走的边右边是里面，往上走的左边是里面
    pub(crate) edges: Arc<[[f32; 4]]>,
    pub(crate) bounds: Rect<Px>,
}

impl Path {
    pub fn bounds(&self) -> Rect<Px> {
        self.bounds
    }

    /// 边界（有向线段 x0, y0, x1, y1，逻辑像素）
    pub fn edges(&self) -> &Arc<[[f32; 4]]> {
        &self.edges
    }

    /// 绕 center 转过 (sin, cos) 的同一条路径：只是把边界的端点转过去（区域刚性地转，边界还是它的边界），
    /// 旋转的动画每帧都换角度，不必每帧重新求并集
    pub fn rotated(&self, center: Point<Px>, (sin, cos): (f32, f32)) -> Self {
        let (cx, cy) = (center.x.0, center.y.0);
        let turn = |x: f32, y: f32| {
            let (dx, dy) = (x - cx, y - cy);
            [cx + dx * cos - dy * sin, cy + dx * sin + dy * cos]
        };
        let edges: Arc<[[f32; 4]]> = self.edges.iter().map(|e| {
            let ([x0, y0], [x1, y1]) = (turn(e[0], e[1]), turn(e[2], e[3]));
            [x0, y0, x1, y1]
        }).collect();
        let bounds = edge_bounds(&edges);
        Self { edges, bounds }
    }
}

#[derive(Clone, Copy, Debug)]
enum Seg {
    Line(P),
    Cubic(P, P, P),
}

#[derive(Clone, Debug)]
struct Contour {
    start: P,
    segs: Vec<Seg>,
    closed: bool,
}

/// 先描轮廓，最后 fill 或 stroke 成 Path
#[derive(Default)]
pub struct Sketch {
    contours: Vec<Contour>,
    /// 当前的子路径还开着（move_to 之后、close 之前）
    open: bool,
    pos: P,
}

fn pp(p: Point<Px>) -> P {
    [f64::from(p.x.0), f64::from(p.y.0)]
}

impl Sketch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn move_to(&mut self, p: Point<Px>) {
        let p = pp(p);
        self.contours.push(Contour { start: p, segs: Vec::new(), closed: false });
        (self.open, self.pos) = (true, p);
    }

    /// 没有开着的子路径时（开头，或刚 close 过），像 SVG 一样从当前点接着画
    fn seg(&mut self, s: Seg, to: P) {
        if !self.open {
            self.contours.push(Contour { start: self.pos, segs: Vec::new(), closed: false });
            self.open = true;
        }
        if let Some(c) = self.contours.last_mut() {
            c.segs.push(s);
        }
        self.pos = to;
    }

    pub fn line_to(&mut self, p: Point<Px>) {
        let p = pp(p);
        self.seg(Seg::Line(p), p);
    }

    /// 三次曲线：两个控制点在前、终点在后（同 SVG 的 C）
    pub fn cubic_to(&mut self, ctrl_a: Point<Px>, ctrl_b: Point<Px>, to: Point<Px>) {
        let to = pp(to);
        self.seg(Seg::Cubic(pp(ctrl_a), pp(ctrl_b), to), to);
    }

    /// SVG 的椭圆弧（端点参数化，tilt 是椭圆转过的度数），换成每段不超过 90° 的三次曲线
    pub fn arc_to(&mut self, radii: Point<Px>, tilt: f32, large_arc: bool, sweep: bool, to: Point<Px>) {
        let (p1, p2) = (self.pos, pp(to));
        if p1 == p2 {
            return;
        }
        let (mut rx, mut ry) = (f64::from(radii.x.0).abs(), f64::from(radii.y.0).abs());
        if rx == 0.0 || ry == 0.0 {
            return self.seg(Seg::Line(p2), p2);
        }
        let (sin, cos) = f64::from(tilt).to_radians().sin_cos();
        let (hx, hy) = (0.5 * (p1[0] - p2[0]), 0.5 * (p1[1] - p2[1]));
        let (x1, y1) = (cos * hx + sin * hy, -sin * hx + cos * hy);
        // 半径不够够到终点时等比放大（SVG F.6.6）
        let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
        if lambda > 1.0 {
            (rx, ry) = (rx * lambda.sqrt(), ry * lambda.sqrt());
        }
        let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
        let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
        let k = if den > 0.0 { (num / den).sqrt() } else { 0.0 } * if large_arc == sweep { -1.0 } else { 1.0 };
        let (cx1, cy1) = (k * rx * y1 / ry, -k * ry * x1 / rx);
        let (cx, cy) = (cos * cx1 - sin * cy1 + 0.5 * (p1[0] + p2[0]), sin * cx1 + cos * cy1 + 0.5 * (p1[1] + p2[1]));
        let angle = |ux: f64, uy: f64| uy.atan2(ux);
        let t1 = angle((x1 - cx1) / rx, (y1 - cy1) / ry);
        let mut dt = angle((-x1 - cx1) / rx, (-y1 - cy1) / ry) - t1;
        let tau = std::f64::consts::TAU;
        dt = dt.rem_euclid(tau);
        if !sweep && dt > 0.0 {
            dt -= tau;
        }
        let n = (dt.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
        let step = dt / n as f64;
        let kk = 4.0 / 3.0 * (step / 4.0).tan();
        let map = |u: f64, v: f64| [cx + rx * u * cos - ry * v * sin, cy + rx * u * sin + ry * v * cos];
        for i in 0..n {
            let (a, b) = (t1 + step * i as f64, t1 + step * (i + 1) as f64);
            let (sa, ca) = a.sin_cos();
            let (sb, cb) = b.sin_cos();
            let end = if i + 1 == n { p2 } else { map(cb, sb) };
            self.seg(Seg::Cubic(map(ca - kk * sa, sa + kk * ca), map(cb + kk * sb, sb - kk * cb), end), end);
        }
    }

    pub fn close(&mut self) {
        if self.open
            && let Some(c) = self.contours.last_mut()
        {
            c.closed = true;
            self.pos = c.start;
        }
        self.open = false;
    }

    /// 涂满轮廓围住的区域（按 rule 算里外）
    pub fn fill(self, rule: FillRule) -> anyhow::Result<Path> {
        let polys: Vec<Vec<P>> = self.lines()?.into_iter().map(|(p, _)| p).filter(|p| p.len() >= 3).collect();
        Ok(Path::from_edges(union_edges(&polys, rule).into()))
    }

    /// 沿轮廓描一条线
    pub fn stroke(self, opts: &StrokeOptions) -> anyhow::Result<Path> {
        let mut polys = Vec::new();
        for (pts, closed) in &self.lines()? {
            stroke(pts, *closed, opts, &mut polys);
        }
        Ok(Path::from_edges(union_edges(&polys, FillRule::NonZero).into()))
    }

    fn lines(&self) -> anyhow::Result<Vec<(Vec<P>, bool)>> {
        let finite = |p: &P| p[0].is_finite() && p[1].is_finite();
        let mut lines: Vec<(Vec<P>, bool)> = Vec::with_capacity(self.contours.len());
        for c in &self.contours {
            let pts = flatten(c);
            if !pts.iter().all(finite) {
                anyhow::bail!("路径里有非有限的坐标");
            }
            lines.push((pts, c.closed));
        }
        Ok(lines)
    }
}

/// Path::from_field 一块多少个取样点见方（离轮廓近的再分成四小块，分到 FIELD_LEAF 逐点取样），
/// 与距离场最陡的斜率（光滑并集比真的距离陡一点，留足余量）
const FIELD_BLOCK: usize = 8;
const FIELD_LEAF: usize = 2;
const FIELD_SLOPE: f32 = 1.5;

/// Path::from_field 的取样格点
struct Grid {
    x0: f32,
    y0: f32,
    cell: f32,
    nx: usize,
    ny: usize,
}

impl Grid {
    /// 从 (bi, bj) 起 size 见方的一块格点取样。块里的点离中心不超过半条对角线：中心的值比它（按 FIELD_SLOPE 放大）还远，
    /// 整块都在轮廓的同一侧，全填中心的值（边界上的格子用不到它们）；不然分成四小块再看。最外一圈照常逐点取样、当作外面
    fn fill(&self, v: &mut [f32], f: &impl Fn(f32, f32) -> f32, bi: usize, bj: usize, size: usize) {
        let (w, cell) = (self.nx + 1, self.cell);
        let (i1, j1) = ((bi + size).min(self.nx + 1), (bj + size).min(self.ny + 1));
        if bi >= i1 || bj >= j1 {
            return;
        }
        let at = |i: usize, j: usize| (self.x0 + i as f32 * cell, self.y0 + j as f32 * cell);
        let rim = |i: usize, j: usize| i == 0 || j == 0 || i == self.nx || j == self.ny;
        if size > FIELD_LEAF {
            let mid = |a: usize, b: usize| (a + b - 1) as f32 * 0.5 * cell;
            let c = f(self.x0 + mid(bi, i1), self.y0 + mid(bj, j1));
            if c.is_finite() && c.abs() > size as f32 * cell * std::f32::consts::FRAC_1_SQRT_2 * FIELD_SLOPE {
                for j in bj..j1 {
                    for i in bi..i1 {
                        v[j * w + i] = if rim(i, j) { f(at(i, j).0, at(i, j).1).abs().max(1e-4) } else { c };
                    }
                }
                return;
            }
            let half = size / 2;
            for (di, dj) in [(0, 0), (half, 0), (0, half), (half, half)] {
                self.fill(v, f, bi + di, bj + dj, half);
            }
            return;
        }
        for j in bj..j1 {
            for i in bi..i1 {
                let s = f(at(i, j).0, at(i, j).1);
                v[j * w + i] = if rim(i, j) || !s.is_finite() { s.abs().max(1e-4) } else { s };
            }
        }
    }
}

impl Path {
    fn from_edges(edges: Arc<[[f32; 4]]>) -> Self {
        let bounds = edge_bounds(&edges);
        Path { edges, bounds }
    }

    /// 距离场 f(x, y) 的零等值线围出的区域（f < 0 是里面，逻辑像素）：在 area 里按 cell 见方的格子取样，
    /// 每格按四角的值线性插出一两段边界（marching squares）。光滑并集这类没有解析轮廓的形状（融在一起的几块）用它。
    /// 方向按双线性插值的梯度定（里面总在同一侧），所以每一圈都是闭合、同向的，不必再求并集。
    /// area 最外一圈当作外面：区域伸到 area 外的部分在那里截平。
    /// f 要像距离那样变化（每走 1 变化不超过 FIELD_SLOPE）：离轮廓远的一整块只取中心一点，整块同号，不逐点取样
    pub fn from_field(area: Rect<Px>, cell: f32, f: impl Fn(f32, f32) -> f32) -> Path {
        let cell = cell.max(0.125);
        let (x0, y0) = (area.x.0, area.y.0);
        let nx = (area.width.0 / cell).ceil().max(1.0) as usize;
        let ny = (area.height.0 / cell).ceil().max(1.0) as usize;
        let w = nx + 1;
        let mut v = vec![0.0f32; w * (ny + 1)];
        let grid = Grid { x0, y0, cell, nx, ny };
        for bj in (0..=ny).step_by(FIELD_BLOCK) {
            for bi in (0..=nx).step_by(FIELD_BLOCK) {
                grid.fill(&mut v, &f, bi, bj, FIELD_BLOCK);
            }
        }
        let mut edges = Vec::new();
        for j in 0..ny {
            for i in 0..nx {
                // 四角：左上、右上、右下、左下
                let (a, b, c, d) = (v[j * w + i], v[j * w + i + 1], v[(j + 1) * w + i + 1], v[(j + 1) * w + i]);
                let inside = [a < 0.0, b < 0.0, c < 0.0, d < 0.0];
                if inside.iter().all(|&k| k) || !inside.iter().any(|&k| k) {
                    continue;
                }
                // 四条边（上、右、下、左）上过零的位置，格子里的坐标 (u, v)
                let cut = |p: f32, q: f32| p / (p - q);
                let hits = [
                    (inside[0] != inside[1]).then(|| (cut(a, b), 0.0)),
                    (inside[1] != inside[2]).then(|| (1.0, cut(b, c))),
                    (inside[3] != inside[2]).then(|| (cut(d, c), 1.0)),
                    (inside[0] != inside[3]).then(|| (0.0, cut(a, d))),
                ];
                let mut pairs: [Option<(usize, usize)>; 2] = [None, None];
                if hits.iter().all(Option::is_some) {
                    // 鞍点：按中心的值定哪两角连着。左上与右下同号，中心也同号时它们连着，切开的是右上、左下两角
                    let joined = ((a + b + c + d) * 0.25 < 0.0) == inside[0];
                    pairs = if joined { [Some((0, 1)), Some((2, 3))] } else { [Some((0, 3)), Some((1, 2))] };
                } else {
                    let mut it = (0..4).filter(|&k| hits[k].is_some());
                    pairs[0] = it.next().zip(it.next());
                }
                for (p, q) in pairs.into_iter().flatten() {
                    let ((pu, pv), (qu, qv)) = (hits[p].unwrap_or_default(), hits[q].unwrap_or_default());
                    // 双线性插值在线段中点的梯度（朝外）：里面在前进方向的左侧（屏幕坐标里朝下走时在 −x 那边）
                    let (mu, mv) = ((pu + qu) * 0.5, (pv + qv) * 0.5);
                    let gu = (b - a) * (1.0 - mv) + (c - d) * mv;
                    let gv = (d - a) * (1.0 - mu) + (c - b) * mu;
                    let ((pu, pv), (qu, qv)) = if (qu - pu) * gv - (qv - pv) * gu > 0.0 { ((qu, qv), (pu, pv)) } else { ((pu, pv), (qu, qv)) };
                    let at = |u: f32, t: f32| [x0 + (i as f32 + u) * cell, y0 + (j as f32 + t) * cell];
                    let (s, e) = (at(pu, pv), at(qu, qv));
                    if s != e {
                        edges.push([s[0], s[1], e[0], e[1]]);
                    }
                }
            }
        }
        Path::from_edges(edges.into())
    }
}

fn edge_bounds(edges: &[[f32; 4]]) -> Rect<Px> {
    if edges.is_empty() {
        return Rect::default();
    }
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for e in edges {
        lo = [lo[0].min(e[0]).min(e[2]), lo[1].min(e[1]).min(e[3])];
        hi = [hi[0].max(e[0]).max(e[2]), hi[1].max(e[1]).max(e[3])];
    }
    Rect::spanning(Point::new(Px(lo[0]), Px(lo[1])), Point::new(Px(hi[0]), Px(hi[1])))
}

/// 一个子路径拆成折线（去掉重合的相邻点）。Wang 公式：n 段均匀分，偏离不超过 d(d−1)/8 · max|Δ²P| / n²
fn flatten(c: &Contour) -> Vec<P> {
    let mut out = vec![c.start];
    let mut cur = c.start;
    let lerp = |a: P, b: P, t: f64| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    let dd = |a: P, b: P, c: P| ((a[0] - 2.0 * b[0] + c[0]).powi(2) + (a[1] - 2.0 * b[1] + c[1]).powi(2)).sqrt();
    let count = |k: f64, m: f64| ((k * m / CURVE_TOLERANCE).sqrt().ceil() as usize).clamp(1, 4096);
    let push = |out: &mut Vec<P>, p: P| {
        if out.last().is_none_or(|q| (q[0] - p[0]).abs() + (q[1] - p[1]).abs() > 1e-9) {
            out.push(p);
        }
    };
    for s in &c.segs {
        match *s {
            Seg::Line(p) => {
                push(&mut out, p);
                cur = p;
            }
            Seg::Cubic(c1, c2, p) => {
                let n = count(0.75, dd(cur, c1, c2).max(dd(c1, c2, p)));
                for i in 1..=n {
                    let t = i as f64 / n as f64;
                    let (a, b, c) = (lerp(cur, c1, t), lerp(c1, c2, t), lerp(c2, p, t));
                    push(&mut out, lerp(lerp(a, b, t), lerp(b, c, t), t));
                }
                cur = p;
            }
        }
    }
    if c.closed && out.len() > 1 && out.first() == out.last() {
        out.pop();
    }
    out
}

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn add(a: P, b: P, k: f64) -> P {
    [a[0] + b[0] * k, a[1] + b[1] * k]
}

fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// 绕 c 从方向 a 转到方向 b（单位向量，转过 sweep 弧度，正为 a→b 的旋转方向）的一段圆弧，半径 r，不含两端。
/// 中间的顶点放在略大于 r 的半径上，使折线与两条半径围出的面积正好等于扇形面积
fn arc(out: &mut Vec<P>, c: P, a: P, sweep: f64, r: f64) {
    let max_step = 2.0 * (1.0 - CURVE_TOLERANCE / r).clamp(-1.0, 1.0).acos();
    let k = (sweep.abs() / max_step.max(1e-3)).ceil().max(1.0) as usize;
    if k < 2 {
        return;
    }
    let step = sweep / k as f64;
    let s = step.abs().sin();
    // 扇形面积 ½r²|sweep| = 两头两个三角形 ½·r·rm·sin + 中间 k−2 个 ½·rm²·sin：解 rm
    let (qa, qb, qc) = ((k - 2) as f64 * s, 2.0 * r * s, -r * r * sweep.abs());
    let rm = if qa == 0.0 { -qc / qb } else { (-qb + (qb * qb - 4.0 * qa * qc).sqrt()) / (2.0 * qa) };
    let (sa, ca) = (a[1], a[0]);
    for i in 1..k {
        let (st, ct) = (step * i as f64).sin_cos();
        out.push([c[0] + rm * (ca * ct - sa * st), c[1] + rm * (sa * ct + ca * st)]);
    }
}

/// 一条折线描边后的轮廓（一个或几个闭合多边形，按非零规则并起来就是描边的区域）
fn stroke(pts: &[P], closed: bool, o: &StrokeOptions, out: &mut Vec<Vec<P>>) {
    let r = f64::from(o.line_width) * 0.5;
    if r <= 0.0 || pts.is_empty() {
        return;
    }
    if pts.len() == 1 {
        // 长度为 0 的子路径：圆头画一个圆、方头画一个方块，平头什么也不画
        let p = pts[0];
        let cap = if closed { LineCap::Butt } else { o.start_cap };
        match cap {
            LineCap::Round => {
                let mut poly = vec![[p[0] + r, p[1]]];
                arc(&mut poly, p, [1.0, 0.0], std::f64::consts::PI, r);
                poly.push([p[0] - r, p[1]]);
                arc(&mut poly, p, [-1.0, 0.0], std::f64::consts::PI, r);
                out.push(poly);
            }
            LineCap::Square => out.push(vec![[p[0] - r, p[1] - r], [p[0] + r, p[1] - r], [p[0] + r, p[1] + r], [p[0] - r, p[1] + r]]),
            LineCap::Butt => {}
        }
        return;
    }
    let n = pts.len();
    let segs = if closed { n } else { n - 1 };
    let dir: Vec<P> = (0..segs)
        .map(|i| {
            let d = sub(pts[(i + 1) % n], pts[i]);
            let l = d[0].hypot(d[1]);
            [d[0] / l, d[1] / l]
        })
        .collect();
    let len = |i: usize| {
        let d = sub(pts[(i + 1) % n], pts[i]);
        d[0].hypot(d[1])
    };
    // 法线：方向转 +90°。side = +1 走法线一侧，−1 走另一侧
    let normal = |d: P| [-d[1], d[0]];
    // 第 i 个顶点处的拐角（从第 i−1 段到第 i 段），把这一侧的点接上
    let join = |line: &mut Vec<P>, side: f64, i: usize, prev: usize, next: usize| {
        let (d0, d1, p) = (dir[prev], dir[next], pts[i]);
        let (n0, n1) = (normal(d0), normal(d1));
        let (a, b) = (add(p, n0, side * r), add(p, n1, side * r));
        let (sin, cos) = (cross(d0, d1), dot(d0, d1));
        if sin.abs() < 1e-12 && cos > 0.0 {
            line.push(a);
            return;
        }
        // 往法线一侧拐（sin > 0）时法线一侧是内侧；掉头（sin ≈ 0、cos < 0）时法线一侧算外侧
        let outer = if sin.abs() < 1e-12 { side > 0.0 } else { side * sin < 0.0 };
        if !outer {
            // 两条偏移线的交点：a − t·d0 = b + u·d1，落在两段之内就用它，否则绕回拐点
            let w = sub(b, a);
            let det = cross(d0, d1);
            if det.abs() > 1e-12 {
                let t = -cross(w, d1) / det;
                let u = -cross(w, d0) / det;
                // 只用到两段各一半以内：一段两头的拐角都在内侧时，两边截掉的部分不会交叠
                if t <= 0.0 && -t <= 0.5 * len(prev) && u >= 0.0 && u <= 0.5 * len(next) {
                    line.push(add(a, d0, t));
                    return;
                }
            }
            line.extend([a, p, b]);
            return;
        }
        line.push(a);
        match o.line_join {
            LineJoin::Round => {
                let sweep = sin.atan2(cos);
                let sweep = if sin.abs() < 1e-12 { std::f64::consts::PI * -side } else { sweep };
                arc(line, p, [n0[0] * side, n0[1] * side], sweep, r);
            }
            LineJoin::Miter | LineJoin::MiterClip => {
                let half = ((1.0 + cos) * 0.5).max(0.0).sqrt();
                let limit = f64::from(o.miter_limit);
                let m = [n0[0] + n1[0], n0[1] + n1[1]];
                let ml = m[0].hypot(m[1]);
                if half > 1e-9 && 1.0 / half <= limit && ml > 1e-12 {
                    line.push(add(p, [m[0] / ml, m[1] / ml], side * r / half));
                } else if o.line_join == LineJoin::MiterClip && ml > 1e-12 {
                    // 在离拐点 limit·r 处截平：两条外边延长到那条截线
                    let bis = [side * m[0] / ml, side * m[1] / ml];
                    let reach = limit * r;
                    for (q, d) in [(a, d0), (b, [-d1[0], -d1[1]])] {
                        let along = dot(d, bis);
                        if along > 1e-12 {
                            let t = (reach - dot(sub(q, p), bis)) / along;
                            line.push(add(q, d, t.max(0.0)));
                        }
                    }
                }
            }
            LineJoin::Bevel => {}
        }
        line.push(b);
    };
    let cap = |line: &mut Vec<P>, p: P, d: P, kind: LineCap| {
        // 从 p + r·n 绕到 p − r·n，经过 p + r·d
        let nrm = normal(d);
        match kind {
            LineCap::Butt => {}
            LineCap::Square => line.extend([add(add(p, nrm, r), d, r), add(add(p, nrm, -r), d, r)]),
            LineCap::Round => arc(line, p, nrm, -std::f64::consts::PI, r),
        }
    };
    if closed {
        for side in [1.0, -1.0] {
            let mut line = Vec::with_capacity(n * 2);
            for i in 0..n {
                join(&mut line, side, i, (i + segs - 1) % segs, i);
            }
            if side < 0.0 {
                line.reverse();
            }
            out.push(line);
        }
    } else {
        let mut left = vec![add(pts[0], normal(dir[0]), r)];
        let mut right = vec![add(pts[0], normal(dir[0]), -r)];
        for i in 1..n - 1 {
            join(&mut left, 1.0, i, i - 1, i);
            join(&mut right, -1.0, i, i - 1, i);
        }
        let (last, dl) = (pts[n - 1], dir[segs - 1]);
        left.push(add(last, normal(dl), r));
        right.push(add(last, normal(dl), -r));
        cap(&mut left, last, dl, o.end_cap);
        right.reverse();
        left.extend(right);
        cap(&mut left, pts[0], [-dir[0][0], -dir[0][1]], o.start_cap);
        out.push(left);
    }
}

/// 一条（非水平）边：y0 < y1，dir 为原来的走向（往下 +1）
struct Edge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    dir: i32,
}

impl Edge {
    #[inline]
    fn x_at(&self, y: f64) -> f64 {
        self.x0 + (self.x1 - self.x0) * ((y - self.y0) / (self.y1 - self.y0))
    }
}

/// 横条里的一条边：条的上下沿处的 x
#[derive(Clone, Copy)]
struct Strand {
    e: usize,
    lo: f64,
    hi: f64,
}

/// 多边形按填充规则涂的区域的边界（见模块注释）
fn union_edges(polys: &[Vec<P>], rule: FillRule) -> Vec<[f32; 4]> {
    let mut edges: Vec<Edge> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for poly in polys {
        for (k, &a) in poly.iter().enumerate() {
            let b = poly[(k + 1) % poly.len()];
            ys.push(a[1]);
            if a[1] < b[1] {
                edges.push(Edge { x0: a[0], y0: a[1], x1: b[0], y1: b[1], dir: 1 });
            } else if a[1] > b[1] {
                edges.push(Edge { x0: b[0], y0: b[1], x1: a[0], y1: a[1], dir: -1 });
            }
        }
    }
    edges.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    ys.sort_by(f64::total_cmp);
    ys.dedup();
    let inside = |w: i32| match rule {
        FillRule::NonZero => w != 0,
        FillRule::EvenOdd => w & 1 != 0,
    };
    // 每条边正在接着的那段边界：(起点的 y, 方向 ±1, 现在接到的 y)
    let mut open: Vec<Option<(f64, i32, f64)>> = vec![None; edges.len()];
    let mut out: Vec<[f32; 4]> = Vec::new();
    let emit = |out: &mut Vec<[f32; 4]>, e: &Edge, (from, sign, to): (f64, i32, f64)| {
        let (top, bottom) = ([e.x_at(from), from], [e.x_at(to), to]);
        let (a, b) = if sign > 0 { (top, bottom) } else { (bottom, top) };
        out.push([a[0] as f32, a[1] as f32, b[0] as f32, b[1] as f32]);
    };
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0usize;
    let mut span: Vec<Strand> = Vec::new();
    for w in ys.windows(2) {
        let (mut lo, hi) = (w[0], w[1]);
        while next < edges.len() && edges[next].y0 <= lo {
            active.push(next);
            next += 1;
        }
        active.retain(|&e| {
            let keep = edges[e].y1 > lo;
            if !keep && let Some(f) = open[e].take() {
                emit(&mut out, &edges[e], f);
            }
            keep
        });
        span.clear();
        span.extend(active.iter().map(|&e| Strand { e, lo: edges[e].x_at(lo), hi: edges[e].x_at(hi) }));
        for _ in 0..4 * span.len() + 4 {
            span.sort_by(|a, b| a.lo.total_cmp(&b.lo).then(a.hi.total_cmp(&b.hi)));
            // 下沿次序相反的相邻两条在中间相交：在最早的交点处切开（交点就在上沿的直接换过来）
            let mut cut = hi;
            let mut swapped = true;
            for _ in 0..span.len() {
                if !swapped {
                    break;
                }
                (swapped, cut) = (false, hi);
                for i in 0..span.len().saturating_sub(1) {
                    let (p, q) = (span[i], span[i + 1]);
                    if p.hi > q.hi + 1e-12 {
                        let (d0, d1) = (p.lo - q.lo, p.hi - q.hi);
                        let y = lo + (hi - lo) * (d0 / (d0 - d1));
                        if y <= lo + 1e-12 {
                            span.swap(i, i + 1);
                            swapped = true;
                        } else if y < cut {
                            cut = y;
                        }
                    }
                }
            }
            let last = cut >= hi - 1e-12;
            let mut wn = 0;
            for s in &span {
                let e = &edges[s.e];
                let before = wn;
                wn += e.dir;
                let sign = if inside(before) == inside(wn) { 0 } else if inside(wn) { 1 } else { -1 };
                match open[s.e] {
                    Some((from, sg, to)) if sg == sign && to == lo => open[s.e] = Some((from, sg, cut)),
                    f => {
                        if let Some(f) = f {
                            emit(&mut out, e, f);
                        }
                        open[s.e] = (sign != 0).then_some((lo, sign, cut));
                    }
                }
            }
            if last {
                break;
            }
            lo = cut;
            for s in &mut span {
                s.lo = edges[s.e].x_at(lo);
            }
        }
    }
    for (e, f) in open.iter().enumerate() {
        if let Some(f) = *f {
            emit(&mut out, &edges[e], f);
        }
    }
    out.retain(|e| e[1] != e[3]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 像素 [x0, x0+1]×[y0, y0+1] 里的环绕数积分（与 path.wgsl 的 cover 同一个式子，f64）
    fn coverage(edges: &[[f32; 4]], x0: f64, y0: f64) -> f64 {
        let mut acc = 0.0;
        for e in edges {
            let [ax, ay, bx, by] = e.map(|v| v as f64);
            let (ay, by, ax, bx) = (ay - y0, by - y0, ax - x0, bx - x0);
            let (ys, ye) = (ay.min(by).max(0.0), ay.max(by).min(1.0));
            if ys >= ye {
                continue;
            }
            let x_at = |y: f64| ax + (bx - ax) * (y - ay) / (by - ay);
            let (lo, hi) = (x_at(ys).min(x_at(ye)), x_at(ys).max(x_at(ye)));
            let mean = if hi <= 0.0 {
                0.0
            } else if lo >= 1.0 {
                1.0
            } else if hi - lo < 1e-9 {
                (0.5 * (lo + hi)).clamp(0.0, 1.0)
            } else {
                let (s, t) = (lo.max(0.0), hi.min(1.0));
                (0.5 * (t * t - s * s) + (hi - lo.max(1.0)).max(0.0)) / (hi - lo)
            };
            acc += (ye - ys) * mean * if by > ay { 1.0 } else { -1.0 };
        }
        acc.abs().min(1.0)
    }

    fn stroke(width: f32, draw: impl Fn(&mut Sketch)) -> Path {
        let opts = StrokeOptions::default().with_line_width(width).with_line_cap(LineCap::Round).with_line_join(LineJoin::Round);
        let mut pb = Sketch::new();
        draw(&mut pb);
        pb.stroke(&opts).unwrap()
    }

    #[test]
    fn crossing_strokes_cover_their_union_not_their_sum() {
        // 两笔交叉成 X：中间那一块被两笔都盖住，算一遍
        let x = stroke(2.0, |pb| {
            pb.move_to(Point::new(Px(2.0), Px(2.0)));
            pb.line_to(Point::new(Px(18.0), Px(18.0)));
            pb.move_to(Point::new(Px(18.0), Px(2.0)));
            pb.line_to(Point::new(Px(2.0), Px(18.0)));
        });
        let total: f64 = (0..20).flat_map(|j| (0..20).map(move |i| (i, j))).map(|(i, j)| coverage(&x.edges, i as f64, j as f64)).sum();
        // 两条 16√2 长、2 宽的带子加两头各半个圆，减去中间重叠的正方形（对角 2√2，面积 4）
        let len = 16.0 * 2f64.sqrt();
        let expect = 2.0 * (len * 2.0 + std::f64::consts::PI) - 4.0;
        assert!((total - expect).abs() < 0.05, "面积 {total} 应为 {expect}");
    }

    #[test]
    fn axis_aligned_stroke_edges_are_exact_partial_pixels() {
        // 横线：y 从 10.25 到 11.75（宽 1.5），两头圆头在 x = 4、16 以外
        let h = stroke(1.5, |pb| {
            pb.move_to(Point::new(Px(4.0), Px(11.0)));
            pb.line_to(Point::new(Px(16.0), Px(11.0)));
        });
        assert!((coverage(&h.edges, 9.0, 10.0) - 0.75).abs() < 1e-4);
        assert!((coverage(&h.edges, 9.0, 11.0) - 0.75).abs() < 1e-4);
        assert!(coverage(&h.edges, 9.0, 12.0) < 1e-6);
        assert!(coverage(&h.edges, 9.0, 9.0) < 1e-6);
    }

    #[test]
    fn rotating_a_path_turns_its_area_rigidly() {
        let p = stroke(1.8, |pb| {
            pb.move_to(Point::new(Px(6.0), Px(6.0)));
            pb.line_to(Point::new(Px(14.0), Px(8.0)));
            pb.line_to(Point::new(Px(9.0), Px(15.0)));
        });
        let area = |e: &[[f32; 4]]| -> f64 { (0..24).flat_map(|j| (0..24).map(move |i| (i, j))).map(|(i, j)| coverage(e, i as f64, j as f64)).sum() };
        let turned = p.rotated(Point::new(Px(12.0), Px(12.0)), 1.1f32.sin_cos());
        assert!((area(&p.edges) - area(&turned.edges)).abs() < 1e-3);
    }

    #[test]
    fn self_overlapping_fill_follows_the_fill_rule() {
        // 同一个方向绕两圈的正方形：非零规则下就是一个正方形（奇偶规则下是空的）
        let mut pb = Sketch::new();
        for _ in 0..2 {
            pb.move_to(Point::new(Px(2.0), Px(2.0)));
            pb.line_to(Point::new(Px(10.0), Px(2.0)));
            pb.line_to(Point::new(Px(10.0), Px(10.0)));
            pb.line_to(Point::new(Px(2.0), Px(10.0)));
            pb.close();
        }
        let p = pb.fill(FillRule::NonZero).unwrap();
        assert!((coverage(&p.edges, 5.0, 5.0) - 1.0).abs() < 1e-6);
        assert!((coverage(&p.edges, 1.5, 5.0) - 0.5).abs() < 1e-6);
    }

    /// 真值：圆头圆角的折线描边 = 各段“胶囊”（到线段距离 ≤ r 的点）的并集。每像素 512 条子扫描线，
    /// 每条横线截胶囊得一个区间 = 两头圆的弦 ∪ 中间带子（到直线的距离 ≤ r 且投影落在段内，对 x 都是线性约束），
    /// 各段的区间并起来按列精确算重叠
    fn capsules_truth(pts: &[(f64, f64)], r: f64, x0: i32, y0: i32) -> f64 {
        let sub = 512;
        let mut cov = 0.0;
        for k in 0..sub {
            let y = f64::from(y0) + (k as f64 + 0.5) / sub as f64;
            let mut iv: Vec<(f64, f64)> = Vec::new();
            for w in pts.windows(2) {
                let (a, b) = (w[0], w[1]);
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                for c in [a, b] {
                    let h = r * r - (y - c.1) * (y - c.1);
                    if h >= 0.0 {
                        (lo, hi) = (lo.min(c.0 - h.sqrt()), hi.max(c.0 + h.sqrt()));
                    }
                }
                // 带子：|cross(d, p − a)| ≤ r·|d|，0 ≤ dot(d, p − a) ≤ |d|²，p = (x, y)
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let l = dx.hypot(dy);
                let (mut s0, mut s1) = (f64::NEG_INFINITY, f64::INFINITY);
                let mut clip = |coef: f64, rest: f64, min: f64, max: f64| {
                    // min ≤ coef·x + rest ≤ max
                    if coef.abs() < 1e-15 {
                        if rest < min || rest > max {
                            (s0, s1) = (1.0, 0.0);
                        }
                    } else {
                        let (u, v) = ((min - rest) / coef, (max - rest) / coef);
                        (s0, s1) = (s0.max(u.min(v)), s1.min(u.max(v)));
                    }
                };
                clip(-dy, dx * (y - a.1) + dy * a.0, -r * l, r * l);
                clip(dx, dy * (y - a.1) - dx * a.0, 0.0, l * l);
                if s1 >= s0 {
                    (lo, hi) = (lo.min(s0), hi.max(s1));
                }
                if hi >= lo {
                    iv.push((lo, hi));
                }
            }
            iv.sort_by(|p, q| p.0.total_cmp(&q.0));
            let mut merged: Vec<(f64, f64)> = Vec::new();
            for (s, e) in iv {
                match merged.last_mut() {
                    Some(m) if s <= m.1 => m.1 = m.1.max(e),
                    _ => merged.push((s, e)),
                }
            }
            let (px0, px1) = (f64::from(x0), f64::from(x0) + 1.0);
            cov += merged.iter().map(|&(s, e)| (e.min(px1) - s.max(px0)).max(0.0)).sum::<f64>() / sub as f64;
        }
        cov
    }

    #[test]
    fn round_strokes_match_the_exact_union_of_capsules() {
        // 图标那样的线：交叉、锐角折返、很短的一段、贴得很近的两段，线宽 1.3～2.4
        let cases: [(&[(f64, f64)], f64); 4] = [
            (&[(3.2, 3.7), (16.6, 17.1), (16.9, 3.3), (3.4, 16.8)], 1.3),
            (&[(2.5, 14.0), (10.3, 3.1), (11.0, 3.4), (17.6, 15.2), (4.0, 9.9)], 1.8),
            (&[(4.0, 4.0), (16.0, 4.6), (4.2, 5.9), (15.5, 8.1)], 2.4),
            (&[(3.0, 10.0), (9.7, 10.0), (10.2, 10.45), (17.0, 10.3)], 1.5),
        ];
        for (pts, width) in cases {
            let p = stroke(width as f32, |pb| {
                pb.move_to(Point::new(Px(pts[0].0 as f32), Px(pts[0].1 as f32)));
                for &(x, y) in &pts[1..] {
                    pb.line_to(Point::new(Px(x as f32), Px(y as f32)));
                }
            });
            let (mut worst, mut sum, mut n) = (0.0f64, 0.0, 0);
            for j in 0..21 {
                for i in 0..21 {
                    let (got, want) = (coverage(&p.edges, f64::from(i), f64::from(j)), capsules_truth(pts, width / 2.0, i, j));
                    if got > 0.0 || want > 0.0 {
                        worst = worst.max((got - want).abs());
                        sum += (got - want).abs();
                        n += 1;
                    }
                }
            }
            let (worst, mean) = (worst * 255.0, sum / f64::from(n) * 255.0);
            // 现在最大 0.06–0.08/255、平均 ≤0.009/255；原来 lyon 三角化再求并集是最大 0.74–1.28、平均 0.045–0.13
            assert!(worst < 0.25 && mean < 0.03, "线宽 {width}：最大 {worst:.3}/255，平均 {mean:.4}/255");
        }
    }

    #[test]
    fn miter_joins_reach_the_corner_and_fall_back_to_bevel() {
        // 直角折线，线宽 2，斜接：外角的方块是满的
        let opts = StrokeOptions::default().with_line_width(2.0).with_line_join(LineJoin::Miter);
        let mut pb = Sketch::new();
        pb.move_to(Point::new(Px(2.0), Px(5.0)));
        pb.line_to(Point::new(Px(10.0), Px(5.0)));
        pb.line_to(Point::new(Px(10.0), Px(15.0)));
        let p = pb.stroke(&opts).unwrap();
        assert!((coverage(&p.edges, 10.0, 4.0) - 1.0).abs() < 1e-6, "外角");
        assert!((coverage(&p.edges, 10.0, 3.0)).abs() < 1e-6);
        // 尖角超过 miter_limit：退成斜切，尖端那里是空的
        let opts = opts.with_miter_limit(2.0);
        let mut pb = Sketch::new();
        pb.move_to(Point::new(Px(2.0), Px(10.0)));
        pb.line_to(Point::new(Px(18.0), Px(11.0)));
        pb.line_to(Point::new(Px(2.0), Px(12.0)));
        let p = pb.stroke(&opts).unwrap();
        assert!(coverage(&p.edges, 19.0, 10.5) < 1e-6 && coverage(&p.edges, 20.0, 10.5) < 1e-6);
    }

    #[test]
    fn even_odd_fill_leaves_the_inner_square_empty() {
        let mut pb = Sketch::new();
        for (a, b) in [(2.0, 14.0), (5.0, 11.0)] {
            pb.move_to(Point::new(Px(a), Px(a)));
            pb.line_to(Point::new(Px(b), Px(a)));
            pb.line_to(Point::new(Px(b), Px(b)));
            pb.line_to(Point::new(Px(a), Px(b)));
            pb.close();
        }
        let p = pb.fill(FillRule::EvenOdd).unwrap();
        assert!(coverage(&p.edges, 7.0, 7.0) < 1e-6, "奇偶规则下中间是洞");
        assert!((coverage(&p.edges, 3.0, 3.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn svg_arcs_trace_the_circle() {
        // 两段半圆弧拼成的圆：面积 πr²（三次曲线逼近 + 拆折线，差不到千分之一）
        let mut pb = Sketch::new();
        let r = 6.0f32;
        pb.move_to(Point::new(Px(10.0 - r), Px(10.0)));
        pb.arc_to(Point::new(Px(r), Px(r)), 0.0, false, true, Point::new(Px(10.0 + r), Px(10.0)));
        pb.arc_to(Point::new(Px(r), Px(r)), 0.0, false, true, Point::new(Px(10.0 - r), Px(10.0)));
        pb.close();
        let p = pb.fill(FillRule::NonZero).unwrap();
        let area: f64 = (0..20).flat_map(|j| (0..20).map(move |i| (i, j))).map(|(i, j)| coverage(&p.edges, i as f64, j as f64)).sum();
        let want = std::f64::consts::PI * f64::from(r * r);
        assert!((area - want).abs() / want < 1e-3, "面积 {area} 应为 {want}");
        assert!((coverage(&p.edges, 9.0, 9.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn round_caps_keep_the_dot_area() {
        // 长度为 0 的圆头：一个直径为线宽的圆点，面积按面积相等的多边形放，不偏小
        let p = stroke(2.0, |pb| {
            pb.move_to(Point::new(Px(10.3), Px(9.6)));
            pb.line_to(Point::new(Px(10.3), Px(9.6)));
        });
        let area: f64 = (0..20).flat_map(|j| (0..20).map(move |i| (i, j))).map(|(i, j)| coverage(&p.edges, i as f64, j as f64)).sum();
        assert!((area - std::f64::consts::PI).abs() < 1e-5, "面积 {area}（边存成 f32）");
    }

    /// 按距离场描出来的两个分开的圆：面积对得上、圆心盖满、两圆之间与外面是空的；格子再粗也闭合（面积不会漏成负的或翻倍）
    #[test]
    fn field_outline_covers_the_shapes_it_describes() {
        let field = |x: f32, y: f32| ((x - 12.0).hypot(y - 15.0) - 8.0).min((x - 33.0).hypot(y - 15.0) - 6.0);
        let area_of = |p: &Path| -> f64 { (0..30).flat_map(|j| (0..50).map(move |i| (i, j))).map(|(i, j)| coverage(&p.edges, i as f64, j as f64)).sum() };
        let want = std::f64::consts::PI * (64.0 + 36.0);
        for cell in [0.5, 1.0, 2.0] {
            let p = Path::from_field(Rect::new(Point::new(Px(0.0), Px(0.0)), Size::new(Px(50.0), Px(30.0))), cell, field);
            let got = area_of(&p);
            assert!((got - want).abs() / want < 0.01 * cell as f64, "格子 {cell}：面积 {got} 应为 {want}");
            assert!((coverage(&p.edges, 11.5, 14.5) - 1.0).abs() < 1e-6);
            assert!(coverage(&p.edges, 22.0, 14.5) < 1e-6, "两圆之间是空的");
            assert!(coverage(&p.edges, 2.0, 2.0) < 1e-6);
        }
    }

    /// 跳过离轮廓远的块：描出来的边与逐点取样的一模一样
    #[test]
    fn far_blocks_change_no_edges() {
        let field = |x: f32, y: f32| ((x - 70.0).hypot(y - 25.0) - 9.0).min((x - 140.0).abs().max((y - 30.0).abs()) - 12.0);
        let area = Rect::new(Point::new(Px(-3.0), Px(1.5)), Size::new(Px(203.0), Px(61.0)));
        let calls = std::cell::Cell::new(0);
        let fast = Path::from_field(area, 1.0, |x, y| {
            calls.set(calls.get() + 1);
            field(x, y)
        });
        // 每块都逐点取样：块大小之内处处都“近”
        let full = Path::from_field(area, 1.0, |x, y| field(x, y) * 1e-3);
        let scaled: Vec<[f32; 4]> = full.edges.iter().copied().collect();
        assert_eq!(fast.edges.len(), scaled.len());
        for (a, b) in fast.edges.iter().zip(&scaled) {
            assert!(a.iter().zip(b).all(|(p, q)| (p - q).abs() < 1e-3), "{a:?} vs {b:?}");
        }
        assert!(calls.get() < 204 * 62 / 3, "远处的块只取一点：{}", calls.get());
    }
}
