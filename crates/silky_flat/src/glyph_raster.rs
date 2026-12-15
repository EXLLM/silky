//! 字形轮廓 → 覆盖率位图（每个像素被轮廓围住的面积），自己算，不经过 swash / zeno。
//!
//! 基本做法是环绕数的“面积累加”：一条边对它所在的格子贡献“格子里在它右边、它竖着走过的那部分面积”，
//! 对右边的格子贡献它竖着走过的整段高度；每行从左往右累加，就是每个像素里环绕数的平均值。
//! 直线、二次、三次 Bézier 都不拆成折线：先在 x、y 的极值处切成单调段，再在穿过整数格线的地方切开，
//! 每一小段落在一个格子里，它的 ∫x dy 按多项式的原函数精确算（二次曲线是 4 次、三次曲线是 6 次多项式）。
//! 所以结果就是面积本身，误差只有浮点舍入（远小于 1/255）。swash（zeno）把曲线拆成粗折线，
//! 对独立真值最大差 24–48/255（见 tests）。
//!
//! 环绕数只取 0 和 ±1 时，累加值的绝对值就是 nonzero 填充的面积。几个轮廓互相重叠、或一个轮廓自交时
//! （可变字体常见：笔画各是一个轮廓、或一笔画成交叉的“x”），重叠处环绕数是 2，压在边缘的像素被算成两倍，
//! 交叉处外缘发黑——FreeType 不开 OVERLAP 超采样时、swash 都是这样（Adwaita Sans 的“4”差到 88/255）。
//! 这种字形走 union_coverage：每一行在单调段的端点和段与段的交点处切成横条，条里各段互不相交、
//! 左右次序固定，只累加环绕数在 0 与非 0 之间切换的那些段——等于先求并集再算面积，仍然不拆折线。

use smallvec::SmallVec;

/// 坐标：设备像素，y 朝下
type P = [f64; 2];

#[derive(Clone, Copy, Debug)]
enum Seg {
    Line(P, P),
    Quad(P, P, P),
    Cubic(P, P, P, P),
}

impl Seg {
    fn shifted(&self, d: P) -> Seg {
        let s = |p: P| [p[0] - d[0], p[1] - d[1]];
        match *self {
            Seg::Line(a, b) => Seg::Line(s(a), s(b)),
            Seg::Quad(a, b, c) => Seg::Quad(s(a), s(b), s(c)),
            Seg::Cubic(a, b, c, e) => Seg::Cubic(s(a), s(b), s(c), s(e)),
        }
    }

    /// 幂基：x(t) = Σ x[k] tᵏ（直线、二次的高次项为 0）
    fn power(&self) -> ([f64; 4], [f64; 4]) {
        let axis = |k: usize| -> [f64; 4] {
            match *self {
                Seg::Line(a, b) => [a[k], b[k] - a[k], 0.0, 0.0],
                Seg::Quad(a, b, c) => [a[k], 2.0 * (b[k] - a[k]), a[k] - 2.0 * b[k] + c[k], 0.0],
                Seg::Cubic(a, b, c, d) => {
                    [a[k], 3.0 * (b[k] - a[k]), 3.0 * (a[k] - 2.0 * b[k] + c[k]), d[k] - a[k] + 3.0 * (b[k] - c[k])]
                }
            }
        };
        (axis(0), axis(1))
    }
}

/// 一条曲线的幂基系数与 G(t) = ∫₀ᵗ x(s) y′(s) ds 的系数
struct Poly {
    x: [f64; 4],
    y: [f64; 4],
    g: [f64; 7],
}

impl Poly {
    fn new(seg: &Seg) -> Self {
        let (a, b) = seg.power();
        if matches!(seg, Seg::Line(..)) {
            return Self { x: a, y: b, g: [0.0, a[0] * b[1], a[1] * b[1] * 0.5, 0.0, 0.0, 0.0, 0.0] };
        }
        // x(t)·y′(t) 的各次项（y′ = b1 + 2b2 t + 3b3 t²），积分后第 k 次项除以 k + 1
        let p = [
            a[0] * b[1],
            a[1] * b[1] + 2.0 * a[0] * b[2],
            a[2] * b[1] + 2.0 * a[1] * b[2] + 3.0 * a[0] * b[3],
            a[3] * b[1] + 2.0 * a[2] * b[2] + 3.0 * a[1] * b[3],
            2.0 * a[3] * b[2] + 3.0 * a[2] * b[3],
            3.0 * a[3] * b[3],
        ];
        let g = [0.0, p[0], p[1] * 0.5, p[2] * (1.0 / 3.0), p[3] * 0.25, p[4] * 0.2, p[5] * (1.0 / 6.0)];
        Self { x: a, y: b, g }
    }

    #[inline]
    fn at(c: &[f64; 4], t: f64) -> f64 {
        ((c[3] * t + c[2]) * t + c[1]) * t + c[0]
    }

    #[inline]
    fn slope(c: &[f64; 4], t: f64) -> f64 {
        (3.0 * c[3] * t + 2.0 * c[2]) * t + c[1]
    }

    #[inline]
    fn g_at(&self, t: f64) -> f64 {
        let g = &self.g;
        (((((g[6] * t + g[5]) * t + g[4]) * t + g[3]) * t + g[2]) * t + g[1]) * t
    }

    /// x′(t) 或 y′(t) 在 (0, 1) 里的根
    fn turns(c: &[f64; 4]) -> SmallVec<[f64; 2]> {
        let (a, b, cc) = (3.0 * c[3], 2.0 * c[2], c[1]);
        let mut out = SmallVec::new();
        let scale = a.abs().max(b.abs()).max(cc.abs());
        if scale == 0.0 {
            return out;
        }
        let mut push = |t: f64| {
            if t > 1e-12 && t < 1.0 - 1e-12 {
                out.push(t);
            }
        };
        if a.abs() <= 1e-12 * scale {
            if b != 0.0 {
                push(-cc / b);
            }
        } else {
            let disc = b * b - 4.0 * a * cc;
            if disc >= 0.0 {
                // 不做大数相减的写法
                let q = -0.5 * (b + b.signum() * disc.sqrt());
                if q != 0.0 {
                    push(q / a);
                    push(cc / q);
                }
            }
        }
        out
    }

    /// 在单调区间 [lo, hi] 上解 c(t) = v（c(lo) 与 c(hi) 夹住 v，up：c 递增）。直线直接除，二次曲线用不做大数相减的求根公式；
    /// 三次曲线用带二分保护的牛顿法，从 from 出发：一步步穿格线时下一根就在当前点附近，两三步就收敛
    fn solve(c: &[f64; 4], v: f64, lo: f64, hi: f64, from: f64, up: bool) -> f64 {
        let (lo, hi) = (lo.min(hi), lo.max(hi));
        if c[3] == 0.0 {
            if c[2] == 0.0 {
                return if c[1] == 0.0 { lo } else { ((v - c[0]) / c[1]).clamp(lo, hi) };
            }
            let (a, b, cc) = (c[2], c[1], c[0] - v);
            let disc = b * b - 4.0 * a * cc;
            if disc >= 0.0 {
                let q = -0.5 * (b + b.signum() * disc.sqrt());
                let pick = |t: f64| t >= lo - 1e-9 && t <= hi + 1e-9;
                let r0 = q / a;
                if pick(r0) {
                    return r0.clamp(lo, hi);
                }
                if q != 0.0 && pick(cc / q) {
                    return (cc / q).clamp(lo, hi);
                }
            }
        }
        Self::newton(c, v, lo, hi, from, up)
    }

    fn newton(c: &[f64; 4], v: f64, mut lo: f64, mut hi: f64, from: f64, up: bool) -> f64 {
        let mut t = from.clamp(lo, hi);
        for _ in 0..48 {
            let f = Self::at(c, t) - v;
            if f.abs() <= 1e-11 {
                return t;
            }
            if (f > 0.0) == up {
                hi = t;
            } else {
                lo = t;
            }
            let mut n = t - f / Self::slope(c, t);
            if !(n > lo && n < hi) {
                n = 0.5 * (lo + hi);
            }
            if hi - lo <= 1e-15 {
                return n;
            }
            t = n;
        }
        t
    }
}

/// 按增减方向取 v 所在的格子：正好在格线上时取前进方向那一格
#[inline]
fn cell(v: f64, dir: i32) -> i32 {
    if dir < 0 { v.ceil() as i32 - 1 } else { v.floor() as i32 }
}

/// 每行 w + 1 格的累加缓冲（最后一格接住右边界上的边）
struct Acc<'a> {
    a: &'a mut [f32],
    w: i32,
    h: i32,
}

impl Acc<'_> {
    /// 格子 (i, j) 里一小段：竖着走 d，∫(x − i) dy = m
    #[inline]
    fn add(&mut self, i: i32, j: i32, d: f64, m: f64) {
        if j < 0 || j >= self.h || i >= self.w {
            return;
        }
        let row = (j * (self.w + 1)) as usize;
        if i < 0 {
            self.a[row] += d as f32;
        } else {
            let k = row + i as usize;
            self.a[k] += (d - m) as f32;
            self.a[k + 1] += m as f32;
        }
    }

    /// 直线：按参数 t 逐格前进（Amanatides–Woo），到下一条竖、横格线的 t 增量固定，循环里不做除法
    fn line(&mut self, a: P, b: P) {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        if dy == 0.0 {
            return;
        }
        let sx = if dx > 0.0 { 1 } else if dx < 0.0 { -1 } else { 0 };
        let sy = if dy > 0.0 { 1 } else { -1 };
        let (mut i, mut j) = (cell(a[0], sx), cell(a[1], sy));
        let (rx, ry) = (1.0 / dx, 1.0 / dy);
        let (step_x, step_y) = (rx.abs(), ry.abs());
        let mut tx = if sx != 0 { (f64::from(if sx > 0 { i + 1 } else { i }) - a[0]) * rx } else { f64::INFINITY };
        let mut ty = (f64::from(if sy > 0 { j + 1 } else { j }) - a[1]) * ry;
        let (mut x, mut y) = (a[0], a[1]);
        loop {
            let tn = tx.min(ty);
            let last = tn >= 1.0;
            let (xn, yn) = if last { (b[0], b[1]) } else { (a[0] + dx * tn, a[1] + dy * tn) };
            let d = yn - y;
            self.add(i, j, d, d * (0.5 * (x + xn) - f64::from(i)));
            if last {
                return;
            }
            let (cx, cy) = (tx <= ty, ty <= tx);
            if cx {
                i += sx;
                tx += step_x;
            }
            if cy {
                j += sy;
                ty += step_y;
            }
            (x, y) = (xn, yn);
        }
    }

    /// 曲线在 [ta, tb] 上的一段（x、y 都单调），贡献乘 wt（±1）
    fn piece(&mut self, p: &Poly, ta: f64, tb: f64, wt: f64) {
        let (xa, ya) = (Poly::at(&p.x, ta), Poly::at(&p.y, ta));
        let (xb, yb) = (Poly::at(&p.x, tb), Poly::at(&p.y, tb));
        if ya == yb {
            return;
        }
        let sx = if xb > xa { 1 } else if xb < xa { -1 } else { 0 };
        let sy = if yb > ya { 1 } else { -1 };
        let (mut i, mut j) = (cell(xa, sx), cell(ya, sy));
        let (mut t, mut y, mut g) = (ta, ya, p.g_at(ta));
        // 两条格线的交点只用掉一个，另一个留到下一步
        let (mut tx, mut ty) = (f64::NAN, f64::NAN);
        loop {
            if tx.is_nan() {
                let nx = f64::from(if sx > 0 { i + 1 } else { i });
                tx = if sx != 0 && (nx - xb) * f64::from(sx) < 0.0 { Poly::solve(&p.x, nx, t, tb, t, sx > 0) } else { f64::INFINITY };
            }
            if ty.is_nan() {
                let ny = f64::from(if sy > 0 { j + 1 } else { j });
                ty = if (ny - yb) * f64::from(sy) < 0.0 { Poly::solve(&p.y, ny, t, tb, t, sy > 0) } else { f64::INFINITY };
            }
            let tn = tx.min(ty);
            let (yn, gn, last) = if tn >= tb {
                (yb, p.g_at(tb), true)
            } else {
                (if ty <= tx { f64::from(if sy > 0 { j + 1 } else { j }) } else { Poly::at(&p.y, tn) }, p.g_at(tn), false)
            };
            let d = yn - y;
            self.add(i, j, d * wt, ((gn - g) - f64::from(i) * d) * wt);
            if last {
                return;
            }
            let (cx, cy) = (tx <= ty, ty <= tx);
            if cx {
                i += sx;
                tx = f64::NAN;
            }
            if cy {
                j += sy;
                ty = f64::NAN;
            }
            (t, y, g) = (tn, yn, gn);
        }
    }
}

/// 曲线在 x、y 的极值处切开后的一段：两个方向都单调
struct Piece {
    poly: usize,
    ta: f64,
    tb: f64,
    /// y 的范围（y0 < y1）与走向（t 增大时 y 增大为 +1）
    y0: f64,
    y1: f64,
    dir: i32,
}

impl Piece {
    /// 高度 y 处的参数（y 夹在 [y0, y1] 里）
    fn t_at(&self, polys: &[Poly], y: f64) -> f64 {
        let (lo, hi) = if self.dir > 0 { (self.ta, self.tb) } else { (self.tb, self.ta) };
        if y <= self.y0 {
            lo
        } else if y >= self.y1 {
            hi
        } else {
            let (y0, y1) = if self.dir > 0 { (self.y0, self.y1) } else { (self.y1, self.y0) };
            Poly::solve(&polys[self.poly].y, y, self.ta, self.tb, self.ta + (self.tb - self.ta) * ((y - y0) / (y1 - y0)), self.dir > 0)
        }
    }

    fn x_at(&self, polys: &[Poly], y: f64) -> f64 {
        Poly::at(&polys[self.poly].x, self.t_at(polys, y))
    }
}

/// 横条里的一段：条的上下沿处的参数与 x，以及中间高度的 x（每切一刀重算）
#[derive(Clone, Copy)]
struct Strand {
    k: usize,
    t0: f64,
    x0: f64,
    t1: f64,
    x1: f64,
    xm: f64,
}

/// 两段在 (ya, yb) 里交点的高度：fa、fb 是两端处 x 之差（异号）。Illinois 法
fn crossing(pieces: &[Piece], polys: &[Poly], p: &Strand, q: &Strand, (mut ya, mut fa): (f64, f64), (mut yb, mut fb): (f64, f64)) -> f64 {
    let (pp, pq) = (&pieces[p.k], &pieces[q.k]);
    let diff = |y: f64| pp.x_at(polys, y) - pq.x_at(polys, y);
    let mut side = 0;
    for _ in 0..64 {
        if yb - ya <= 1e-12 || fb == fa {
            break;
        }
        let y = (ya * fb - yb * fa) / (fb - fa);
        let f = diff(y);
        if f == 0.0 {
            return y;
        }
        if (f < 0.0) == (fa < 0.0) {
            (ya, fa) = (y, f);
            if side == -1 {
                fb *= 0.5;
            }
            side = -1;
        } else {
            (yb, fb) = (y, f);
            if side == 1 {
                fa *= 0.5;
            }
            side = 1;
        }
    }
    0.5 * (ya + yb)
}

/// 两段在条的上沿（或下沿）相差不过这么多（像素）就算碰在一起：共用的端点各自按自己的多项式求值，差在舍入的量级
const TOUCH: f64 = 1e-9;

/// 并集那条路每行要排序、找交点，工作量按（行内段数）² 涨。超过这个预算（正常字形差几个数量级）就不走并集，
/// 坏字体一个字形塞几千段在同一行也卡不住界面线程
const UNION_BUDGET: usize = 1 << 22;

/// 按行估的并集工作量
fn union_work(pieces: &[Piece], h: usize) -> usize {
    let mut per_row = vec![0usize; h];
    for pc in pieces {
        let (r0, r1) = ((pc.y0.floor().max(0.0)) as usize, (pc.y1.ceil().max(0.0) as usize).min(h));
        for c in &mut per_row[r0.min(r1)..r1] {
            *c += 1;
        }
    }
    per_row.iter().map(|&n| n * n).sum()
}

/// nonzero 填充的精确面积，轮廓可以任意重叠、自交。
/// 每行按各段的端点切成横条；条里按上沿的 x 排好次序，下沿的次序若不同（相邻两段逆序）就有交点，
/// 在第一个交点处再切一刀。次序固定的条里从左往右数环绕数，只累加 0 与非 0 之间切换的段
fn union_coverage(polys: &[Poly], pieces: &[Piece], acc: &mut Acc) {
    let h = acc.h as usize;
    let mut rows: Vec<SmallVec<[u32; 8]>> = vec![SmallVec::new(); h];
    for (k, pc) in pieces.iter().enumerate() {
        let r0 = (pc.y0.floor().max(0.0)) as usize;
        let r1 = (pc.y1.ceil() as usize).min(h);
        for row in &mut rows[r0.min(r1)..r1] {
            row.push(k as u32);
        }
    }
    let mut events: Vec<f64> = Vec::new();
    // 每段在每个事件高度处的 (t, x)：行内的段数 × 事件数
    let mut at: Vec<(f64, f64)> = Vec::new();
    let mut span: Vec<Strand> = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        let (top, bottom) = (r as f64, r as f64 + 1.0);
        events.clear();
        events.extend([top, bottom]);
        for &k in row {
            let pc = &pieces[k as usize];
            events.extend([pc.y0.max(top), pc.y1.min(bottom)]);
        }
        events.sort_by(f64::total_cmp);
        events.dedup_by(|b, a| *b - *a <= 1e-12);
        let ne = events.len();
        at.clear();
        at.resize(row.len() * ne, (f64::NAN, f64::NAN));
        for (li, &k) in row.iter().enumerate() {
            let pc = &pieces[k as usize];
            for (e, &y) in events.iter().enumerate() {
                if y >= pc.y0 - 1e-12 && y <= pc.y1 + 1e-12 {
                    let t = pc.t_at(polys, y);
                    at[li * ne + e] = (t, Poly::at(&polys[pc.poly].x, t));
                }
            }
        }
        for e in 0..ne - 1 {
            let (mut lo, hi) = (events[e], events[e + 1]);
            span.clear();
            for (li, &k) in row.iter().enumerate() {
                let pc = &pieces[k as usize];
                if pc.y0 <= lo + 1e-12 && pc.y1 >= hi - 1e-12 {
                    let ((t0, x0), (t1, x1)) = (at[li * ne + e], at[li * ne + e + 1]);
                    span.push(Strand { k: k as usize, t0, x0, t1, x1, xm: f64::NAN });
                }
            }
            for _ in 0..64 {
                span.sort_by(|a, b| a.x0.total_cmp(&b.x0).then(a.x1.total_cmp(&b.x1)));
                // 上沿碰在一起的几段（共用的端点、上一刀切在它们的交点上、重合的轮廓）：先后看紧挨着上沿下面的左右，取条的中间高度。
                // 按下沿排的话，在条里又交一次的（碰着出发、中途换边）查不出交点；上下沿都碰着的（一段曲线和连着它两端的直线，
                // 矮于一像素时整个落在一条里）只剩舍入误差定先后，夹着的月牙一半的时候环绕数取反，同一像素里别处的覆盖被它抵掉。
                // 先按精确值排、再把差 ≤ TOUCH 的相邻一段另排，而不是把容差写进比较函数：“差 ≤ ε 算相等”不满足全序，
                // Rust 1.81 起标准库的排序遇到这种比较可能直接 panic
                let mid = 0.5 * (lo + hi);
                for s in &mut span {
                    s.xm = pieces[s.k].x_at(polys, mid);
                }
                let mut i = 0;
                while i + 1 < span.len() {
                    let mut j = i + 1;
                    while j < span.len() && span[j].x0 - span[j - 1].x0 <= TOUCH {
                        j += 1;
                    }
                    if j - i > 1 {
                        span[i..j].sort_by(|a, b| a.xm.total_cmp(&b.xm));
                    }
                    i = j;
                }
                let mut cut = hi;
                // 相邻两段在中间或下沿换了边就有交点，找换边的那一半（只看两端的话，中途交叉、到下沿又碰在一起的查不出来）。
                // 交点就在下沿（对称的字形两对边常在同一高度相交，上一刀切在其中一个上）：直接换过来，冒泡到没有为止。
                // 差不过 TOUCH 的不算换边：共用端点的两段在那里本来就碰着，先后只是舍入误差
                for _ in 0..span.len() {
                    let mut swapped = false;
                    for i in 0..span.len().saturating_sub(1) {
                        let (p, q) = (&span[i], &span[i + 1]);
                        let (top, middle, bottom) = ((lo, p.x0 - q.x0), (mid, p.xm - q.xm), (hi, p.x1 - q.x1));
                        // 上沿碰着的按中间排过，只可能在下半截换边
                        let tied = top.1 >= -TOUCH;
                        let bracket = if !tied && middle.1 > TOUCH {
                            Some((top, middle))
                        } else if bottom.1 > TOUCH {
                            Some((if middle.1 <= 0.0 { middle } else { top }, bottom))
                        } else {
                            None
                        };
                        if let Some((from, to)) = bracket {
                            let y = crossing(pieces, polys, p, q, from, to);
                            if y <= lo + 1e-12 {
                                span.swap(i, i + 1);
                                swapped = true;
                            } else if y < cut {
                                cut = y;
                            }
                        }
                    }
                    if !swapped {
                        break;
                    }
                    cut = hi;
                }
                let last = cut >= hi - 1e-12;
                let mut w = 0;
                for s in &mut span {
                    let pc = &pieces[s.k];
                    let (t_end, x_end) = if last {
                        (s.t1, s.x1)
                    } else {
                        let t = pc.t_at(polys, cut);
                        (t, Poly::at(&polys[pc.poly].x, t))
                    };
                    let before = w;
                    w += pc.dir;
                    if (before == 0) != (w == 0) {
                        // 进入填充区：右边多 1；离开：右边少 1。一段原本的贡献是 dir × 高度
                        let wt = if before == 0 { f64::from(pc.dir) } else { -f64::from(pc.dir) };
                        acc.piece(&polys[pc.poly], s.t0.min(t_end), s.t0.max(t_end), wt);
                    }
                    (s.t0, s.x0) = (t_end, x_end);
                }
                if last {
                    break;
                }
                lo = cut;
            }
        }
    }
}

/// 收集轮廓的笔（实现 skrifa 的 OutlinePen）：字体给的是 y 朝上的像素坐标，这里翻成 y 朝下并加上亚像素偏移
pub(crate) struct OutlineBuilder {
    segs: Vec<Seg>,
    offset: P,
    /// 竖直方向放大几倍（见 Outline::rasterize_phases）
    tall: f64,
    first: P,
    cur: P,
    open: bool,
    finite: bool,
}

/// 位图边长与面积的上限
const MAX_SIDE: i32 = 4096;
const MAX_PIXELS: i64 = 1 << 22;

/// 累加值的绝对值超过它就是有重叠（环绕数到了 2）
const OVERLAP_SUM: f32 = 1.0 + 1.0 / 512.0;

impl OutlineBuilder {
    pub(crate) fn new(dx: f32, dy: f32) -> Self {
        Self { segs: Vec::new(), offset: [f64::from(dx), f64::from(dy)], tall: 1.0, first: [0.0; 2], cur: [0.0; 2], open: false, finite: true }
    }

    #[inline]
    fn pt(&mut self, x: f32, y: f32) -> P {
        self.finite &= x.is_finite() && y.is_finite();
        [f64::from(x) + self.offset[0], self.offset[1] - f64::from(y) * self.tall]
    }

    fn finish_contour(&mut self) {
        if self.open && self.cur != self.first {
            self.segs.push(Seg::Line(self.cur, self.first));
        }
        self.open = false;
    }

    /// 栅格化成覆盖率位图；没有墨迹时为 None。overlaps：字体可能有重叠的轮廓（可变字体），直接按并集算。
    /// 不是的话先累加，累加值超过 1（环绕数到了 2，静态字体里少见的重叠）再按并集重算
    ///
    /// 试过没做：可变字体先精确判定“轮廓互不相交、环绕数只有 0 和同一个符号”，判定通过的走累加（14 px 拉丁字母约 2 µs，
    /// 并集约 7 µs）。判定要两两检查单调段：包围盒相交的每一对都得在公共的 y 段两端各解一次 x（牛顿），两段同向弯的还要再二分
    /// 防两次相交；不相交的轮廓还要逐个查包含关系（反向的轮廓并排时累加也不对）。光判定就要几微秒，与省下的差不多。
    /// 只比包围盒又太粗：o、e、a 这类圆的字，内外轮廓的四分之一弧包围盒互相套着，几乎全被判成“可能相交”，还是走并集。
    /// 再说栅格化只在第一次见到某个字形时做，平时命中贴图集
    pub(crate) fn rasterize(self, overlaps: bool) -> Option<Mask> {
        self.rasterize_as(if overlaps { Some(true) } else { None })
    }

    /// union：Some(true) 只走并集，Some(false) 只累加（对照用），None 先累加、发现重叠再走并集
    pub(crate) fn rasterize_as(mut self, union: Option<bool>) -> Option<Mask> {
        self.finish_contour();
        if !self.finite || self.segs.is_empty() {
            return None;
        }
        // 单调段与紧包围盒（先只要幂基，不算 G）
        let mut pieces = Vec::with_capacity(self.segs.len() * 2);
        let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for (k, seg) in self.segs.iter().enumerate() {
            let (px, py) = seg.power();
            let mut cuts: SmallVec<[f64; 6]> = SmallVec::new();
            cuts.push(0.0);
            if !matches!(seg, Seg::Line(..)) {
                cuts.extend(Poly::turns(&px));
                cuts.extend(Poly::turns(&py));
                cuts.sort_by(f64::total_cmp);
            }
            cuts.push(1.0);
            let mut prev = (Poly::at(&px, 0.0), Poly::at(&py, 0.0));
            b = [b[0].min(prev.0), b[1].min(prev.1), b[2].max(prev.0), b[3].max(prev.1)];
            for w in cuts.windows(2) {
                let (x, y) = (Poly::at(&px, w[1]), Poly::at(&py, w[1]));
                b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
                if w[1] > w[0] && prev.1 != y {
                    pieces.push(Piece { poly: k, ta: w[0], tb: w[1], y0: prev.1.min(y), y1: prev.1.max(y), dir: if y > prev.1 { 1 } else { -1 } });
                }
                prev = (x, y);
            }
        }
        if !(b[2] > b[0] && b[3] > b[1]) || pieces.is_empty() {
            return None;
        }
        // 浮点误差让正好落在整数上的边多出一列：先吸附到 1/65536 像素
        let snap = |v: f64| (v * 65536.0).round() / 65536.0;
        let (left, top) = (snap(b[0]).floor(), snap(b[1]).floor());
        let (w, h) = ((snap(b[2]).ceil() - left) as i32, (snap(b[3]).ceil() - top) as i32);
        // 贴图集一页最大 4096，放不下的不画；面积再封顶（2048² 像素，累加缓冲 16 MB），坏字体给出天文数字的坐标也不会撑爆内存
        if w <= 0 || h <= 0 || w >= MAX_SIDE || h >= MAX_SIDE || i64::from(w) * i64::from(h) > MAX_PIXELS {
            return None;
        }
        // 平移到位图坐标（幂基只有常数项变）
        let polys: Vec<Poly> = self.segs.iter().map(|s| Poly::new(&s.shifted([left, top]))).collect();
        for pc in &mut pieces {
            pc.y0 -= top;
            pc.y1 -= top;
        }
        let stride = w as usize + 1;
        let mut buf = vec![0f32; stride * h as usize];
        let mut union_path = union == Some(true) && union_work(&pieces, h as usize) <= UNION_BUDGET;
        if !union_path {
            let mut acc = Acc { a: &mut buf, w, h };
            for pc in &pieces {
                match self.segs[pc.poly] {
                    Seg::Line(..) => {
                        let p = &polys[pc.poly];
                        acc.line([Poly::at(&p.x, pc.ta), Poly::at(&p.y, pc.ta)], [Poly::at(&p.x, pc.tb), Poly::at(&p.y, pc.tb)]);
                    }
                    _ => acc.piece(&polys[pc.poly], pc.ta, pc.tb, 1.0),
                }
            }
            if union.is_none() && overlapping(&buf, stride, w as usize) && union_work(&pieces, h as usize) <= UNION_BUDGET {
                buf.fill(0.0);
                union_path = true;
            }
        }
        if union_path {
            union_coverage(&polys, &pieces, &mut Acc { a: &mut buf, w, h });
        }
        let mut data = Vec::with_capacity((w * h) as usize);
        for row in buf.chunks_exact(stride) {
            let mut sum = 0f32;
            for &v in &row[..w as usize] {
                sum += v;
                data.push((sum.abs().min(1.0) * 255.0 + 0.5) as u8);
            }
        }
        // 先取负再转：坏字体的坐标远到 i32 装不下时 as 截到 i32::MIN，再取负就溢出了（调试构建直接 panic）
        Some(Mask { left: left as i32, top: (-top) as i32, width: w as u32, height: h as u32, data, union: union_path })
    }
}

/// 累加结果里有没有环绕数到 2 的像素
fn overlapping(buf: &[f32], stride: usize, w: usize) -> bool {
    buf.chunks_exact(stride).any(|row| {
        let mut sum = 0f32;
        row[..w].iter().any(|&v| {
            sum += v;
            sum.abs() > OVERLAP_SUM
        })
    })
}

impl cosmic_text::skrifa::outline::OutlinePen for OutlineBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.finish_contour();
        let p = self.pt(x, y);
        (self.first, self.cur, self.open) = (p, p, true);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        self.segs.push(Seg::Line(self.cur, p));
        self.cur = p;
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (c, p) = (self.pt(cx0, cy0), self.pt(x, y));
        self.segs.push(Seg::Quad(self.cur, c, p));
        self.cur = p;
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (c0, c1, p) = (self.pt(cx0, cy0), self.pt(cx1, cy1), self.pt(x, y));
        self.segs.push(Seg::Cubic(self.cur, c0, c1, p));
        self.cur = p;
    }

    fn close(&mut self) {
        self.finish_contour();
    }
}

/// Outline::even_rows：对齐前高度差不到这么多 em（1000 单位的字体里 5 个单位）的点算同高。
/// 字体里故意做出来的高度差（圆字的上下冲约 10–15 个单位）都比它大
const EVEN_EM: f32 = 0.005;

/// 字体给出的一个字形轮廓，笔的命令原样记下（字体坐标，y 朝上）。同一个字要按几个亚像素位置栅格化时只向字体取一次：
/// CFF 字体（思源黑体等）每取一次都要把字符串程序解释一遍，和栅格化本身差不多贵。
/// 重放进 OutlineBuilder 走的是同一段代码，结果与直接从字体取逐位相同
#[derive(Default)]
pub(crate) struct Outline {
    verbs: Vec<Verb>,
    pts: Vec<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Move,
    Line,
    Quad,
    Curve,
    Close,
}

impl Outline {
    /// 按亚像素偏移 (dx, dy) 栅格化（见 OutlineBuilder::new 与 rasterize）
    pub(crate) fn rasterize(&self, dx: f32, dy: f32, overlaps: bool) -> Option<Mask> {
        self.replay(OutlineBuilder::new(dx, dy)).rasterize(overlaps)
    }

    /// 水平偏移 dx，竖直方向按 1/n 像素一行栅格化，往下挪 0/n、1/n…… 像素的样子都在里面：挪 p 行时，
    /// 像素行 j 的覆盖率就是细行 nj − p 起那 n 行的平均（每行都是精确的面积，平均也是）。
    /// top、height 按细行计，上缘补齐到整像素行：第 0 行就是像素行 −top/n 的头一行
    pub(crate) fn rasterize_phases(&self, dx: f32, n: u8, overlaps: bool) -> Option<Mask> {
        let mut b = OutlineBuilder::new(dx, 0.0);
        b.tall = f64::from(n);
        let m = self.replay(b).rasterize(overlaps)?;
        let n = i32::from(n);
        let pad = (-m.top).rem_euclid(n);
        if pad == 0 {
            return Some(m);
        }
        let mut data = m.data;
        let old_len = data.len();
        let extra = pad as usize * m.width as usize;
        data.resize(old_len + extra, 0);
        data.copy_within(0..old_len, extra);
        data[..extra].fill(0);
        Some(Mask { top: m.top + pad, height: m.height + pad as u32, data, ..m })
    }

    /// plain 的各点 y，与 self 的点一一对应。skrifa 省掉长度为零的直线：对齐前后哪边的两点重合了，那边就少一条直线
    /// （最常见的是对齐把一圈轮廓的最后一点挪到起点上，收尾那条直线就没了）。所以按命令与终点的 x 配对
    /// （网格对齐只动竖直方向，x 不变），多出来的直线跳过；self 多出的点取 plain 上一点的 y。别的对不上就不认
    pub(crate) fn matched_ys(&self, plain: &Outline) -> Option<Vec<f32>> {
        let width = |v: Verb| match v {
            Verb::Move | Verb::Line => 2,
            Verb::Quad => 4,
            Verb::Curve => 6,
            Verb::Close => 0,
        };
        // 两边各自第 k 条命令（从 at 起的点）能否配对
        let same = |a: usize, at_a: usize, b: usize, at_b: usize| match (self.verbs.get(a), plain.verbs.get(b)) {
            (Some(&Verb::Close), Some(&Verb::Close)) => true,
            (Some(&v), Some(&w)) if v == w => {
                let k = width(v) - 2;
                (self.pts[at_a + k] - plain.pts[at_b + k]).abs() < 0.1
            }
            _ => false,
        };
        let mut out = Vec::with_capacity(self.pts.len() / 2);
        let (mut a, mut at_a, mut b, mut at_b) = (0, 0, 0, 0);
        let mut last = 0.0;
        while a < self.verbs.len() {
            if same(a, at_a, b, at_b) {
                let w = width(self.verbs[a]);
                out.extend(plain.pts[at_b..at_b + w].iter().skip(1).step_by(2));
                last = out.last().copied().unwrap_or(last);
                (a, at_a, b, at_b) = (a + 1, at_a + w, b + 1, at_b + w);
            } else if plain.verbs.get(b) == Some(&Verb::Line) && same(a, at_a, b + 1, at_b + 2) {
                last = plain.pts[at_b + 1];
                (b, at_b) = (b + 1, at_b + 2);
            } else if self.verbs[a] == Verb::Line && same(a + 1, at_a + 2, b, at_b) {
                out.push(last);
                (a, at_a) = (a + 1, at_a + 2);
            } else {
                return None;
            }
        }
        (b == plain.verbs.len() && out.len() == self.pts.len() / 2).then_some(out)
    }

    /// 各点的 y（测试用）
    #[cfg(test)]
    pub(crate) fn ys(&self) -> Vec<f32> {
        self.pts.iter().skip(1).step_by(2).copied().collect()
    }

    /// 网格对齐把横笔压扁了的，按对齐前的粗细撑回来。思源黑体 Medium 的“项”在 12px 上下：工 的顶横（对齐前 7.66–8.72 像素）
    /// 上缘被提示挪了 0.44 像素、下缘挪了 1.27，剩 0.23 像素粗，看着像缺了一笔（页 的顶横离它不到一像素，两组 stem hint 叠在一起）。
    /// 同一圈轮廓里横向有重叠、对齐前隔着 0.5–3 像素的两条水平边，对齐后的间距不到原来的一半：挪得多的那条
    /// （连同这圈里同高、挪得一样多的点）放到离另一条整数个像素的地方（对齐前的间距取整，至少一像素）。plain 同 even_rows
    pub(crate) fn keep_stems(&mut self, plain: &Outline) {
        let Some(plain) = self.matched_ys(plain) else { return };
        let n = self.pts.len() / 2;
        let x = |i: usize| self.pts[2 * i];
        let flat = |a: usize, b: usize| (plain[a] - plain[b]).abs() < 1.0 / 64.0 && (x(a) - x(b)).abs() >= 0.5;
        // 水平边：（这圈的起点，两端的点）；每一点所在那圈的起点
        let mut edges: Vec<(usize, usize, usize)> = Vec::new();
        let mut contour = vec![0usize; n];
        let (mut start, mut prev, mut at) = (0, None, 0);
        for v in &self.verbs {
            let w = match v {
                Verb::Move => {
                    start = at;
                    1
                }
                Verb::Line => 1,
                Verb::Quad => 2,
                Verb::Curve => 3,
                Verb::Close => {
                    if let Some(p) = prev.take()
                        && p != start
                        && flat(p, start)
                    {
                        edges.push((start, p, start));
                    }
                    continue;
                }
            };
            if *v == Verb::Line
                && let Some(p) = prev
                && flat(p, at)
            {
                edges.push((start, p, at));
            }
            contour[at..at + w].fill(start);
            prev = Some(at + w - 1);
            at += w;
        }
        if edges.len() < 2 {
            return;
        }
        let mut ys: Vec<f32> = (0..n).map(|i| self.pts[2 * i + 1]).collect();
        let y = |e: (usize, usize, usize), ys: &[f32]| (ys[e.1] + ys[e.2]) * 0.5;
        let span = |e: (usize, usize, usize)| (x(e.1).min(x(e.2)), x(e.1).max(x(e.2)));
        let mut changed = false;
        for (k, &e) in edges.iter().enumerate() {
            for &f in &edges[k + 1..] {
                if f.0 != e.0 {
                    break;
                }
                let (s, t) = (span(e), span(f));
                let g = y(f, &plain) - y(e, &plain);
                if s.1.min(t.1) - s.0.max(t.0) < 0.25 || !(0.5..=3.0).contains(&g.abs()) || (y(f, &ys) - y(e, &ys)) * g.signum() >= 0.5 * g.abs() {
                    continue;
                }
                let moved = |e: (usize, usize, usize), ys: &[f32]| y(e, ys) - y(e, &plain);
                let (bad, good) = if moved(f, &ys).abs() > moved(e, &ys).abs() { (f, e) } else { (e, f) };
                let to = y(good, &ys) + (y(bad, &plain) - y(good, &plain)).signum() * g.abs().round().max(1.0);
                let (shift, from, by) = (to - y(bad, &ys), plain[bad.1], moved(bad, &ys));
                for i in (bad.0..n).take_while(|&i| contour[i] == bad.0) {
                    if (plain[i] - from).abs() < 1.0 / 64.0 && (ys[i] - plain[i] - by).abs() < 0.1 {
                        ys[i] += shift;
                    }
                }
                changed = true;
            }
        }
        if changed {
            for (i, y) in ys.into_iter().enumerate() {
                self.pts[2 * i + 1] = y;
            }
        }
    }

    /// 网格对齐后的轮廓（self）里，对齐前几乎同高（差不到 EVEN_EM 个 em）的点被分到了不同的行上，就拉回同一行。
    /// 字体自带的提示每条横笔各自取整：思源黑体“限”的阝与艮的顶横是两条只差 3 个单位的横笔（730–796、731–799），
    /// 12.5px 时阝的一条进了一行、艮的留在原行，阝就比艮高出一个像素。plain 是同一字形不对齐的轮廓（点见 matched_ys）。
    /// 两点被对齐挪动的量差出大半行，挪得多的那个整行挪回去（挪整数行，对齐到网格上的边还在网格上）；
    /// 不到大半行但差出 1/4 像素、一个在网格线上一个不在的，不在的挪到那条线上（24.5px 时艮的顶横对齐了，阝的高出 0.65 像素没对齐）。
    /// 两个都不在网格线上的不管。被对齐一起挪动的一片（沿轮廓前后相连、当初挪得一样多的点，
    /// 如阝顶横两条边与右端的钩）跟着挪同样多，不然钩尖留在上一行。挪完要是有别的点上下颠倒了，就整个不改
    pub(crate) fn even_rows(&mut self, plain: &Outline, size: f32) {
        let Some(plain) = self.matched_ys(plain) else { return };
        let n = self.pts.len() / 2;
        let u = |i: usize| plain[i];
        let old: Vec<f32> = (0..n).map(|i| self.pts[2 * i + 1]).collect();
        let d = |i: usize| old[i] - u(i);
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| u(a).total_cmp(&u(b)));
        let eps = EVEN_EM * size;
        // 每一点挪多少，看同高的点（对齐前差不到 EVEN_EM）：
        // 有被对齐挪得比它少、两者差出大半行的，挑挪得最少的那个看齐，整行挪；有挪得比它多、差出大半行的，它自己就是被看齐的，不动；
        // 都没有时，自己不在网格线上、有在网格线上又差出 1/4 像素以上的，挪到那条线上
        let snapped = |i: usize| (old[i] - old[i].round()).abs() < 1.0 / 64.0;
        let row_apart = |a: usize, b: usize| (d(a) - d(b)).abs() > 0.75;
        let mut shift = vec![0.0f32; n];
        let (mut lo, mut hi) = (0, 0);
        for k in 0..n {
            let j = order[k];
            while u(j) - u(order[lo]) >= eps {
                lo += 1;
            }
            while hi < n && u(order[hi]) - u(j) < eps {
                hi += 1;
            }
            let near = &order[lo..hi];
            let least = |it: &mut dyn Iterator<Item = usize>| it.min_by(|&a, &b| d(a).abs().total_cmp(&d(b).abs()));
            if let Some(m) = least(&mut near.iter().copied().filter(|&m| row_apart(m, j) && d(m).abs() < d(j).abs())) {
                shift[j] = (d(m) - d(j)).round();
            } else if !snapped(j) && !near.iter().any(|&m| row_apart(m, j)) {
                if let Some(m) = least(&mut near.iter().copied().filter(|&m| snapped(m) && (old[m] - old[j]).abs() > 0.25)) {
                    shift[j] = old[m] - old[j];
                }
            }
        }
        if shift.iter().all(|&s| s == 0.0) {
            return;
        }
        // 沿轮廓扩到一起被挪的那一片：每一圈轮廓的点在 contour 里是连续的一段
        let mut contour = vec![0usize; n];
        let mut contour_end = vec![0usize; n];
        let mut on = vec![false; n];
        let (mut c, mut at) = (0, 0);
        for v in &self.verbs {
            let w = match v {
                Verb::Move => {
                    if at > c {
                        contour_end[c] = at;
                    }
                    c = at;
                    1
                }
                Verb::Line => 1,
                Verb::Quad => 2,
                Verb::Curve => 3,
                Verb::Close => 0,
            };
            contour[at..at + w].fill(c);
            if w > 0 {
                on[at + w - 1] = true;
            }
            at += w;
        }
        if at > c {
            contour_end[c] = at;
        }
        let ring = |i: usize| {
            let start = contour[i];
            (start, contour_end[start])
        };
        // 挪了的点沿轮廓前后走，当初和它挪得一样多（差不到 0.1 像素）的点跟着挪同样多，碰到挪得不一样的就停。
        // 挪的不是整行时只带对齐前一个像素以内、不在网格线上的点：被对齐整片挪过的地方可能很大，
        // 跟着挪远了会把别处对齐好的边挪离网格
        let seed: Vec<bool> = shift.iter().map(|&s| s != 0.0).collect();
        for i in (0..n).filter(|&i| seed[i]) {
            let (start, end) = ring(i);
            let len = end - start;
            let whole = shift[i] == shift[i].round();
            for step in [1, len - 1] {
                let mut k = i;
                for _ in 1..len {
                    k = start + (k - start + step) % len;
                    if shift[k] != 0.0 || (d(k) - d(i)).abs() > 0.1 || !whole && (snapped(k) || (u(k) - u(i)).abs() > 1.0) {
                        break;
                    }
                    shift[k] = shift[i];
                }
            }
        }
        // 跟着挪的点要是和旁边同高的点（差不到 EVEN_EM）新差出了 1/4 像素以上，就不跟了
        let mut new: Vec<f32> = (0..n).map(|i| old[i] + shift[i]).collect();
        let mut lo = 0;
        for k in 0..n {
            let j = order[k];
            while u(j) - u(order[lo]) >= eps {
                lo += 1;
            }
            let split = |a: usize, b: usize, ys: &[f32]| (ys[a] - ys[b]).abs() > 0.25;
            let near = order[lo..].iter().copied().take_while(|&m| u(m) - u(j) < eps);
            if !seed[j] && shift[j] != 0.0 && near.clone().any(|m| split(j, m, &new) && !split(j, m, &old)) {
                new[j] = old[j];
            }
        }
        // 轮廓上的点（控制点不算）按对齐前的高度排好，每一点与比它高出至少 EVEN_EM 的头一个点比：
        // 对齐后倒过来超过 1/4 像素的不能比原来多（差不到 EVEN_EM 的本来就算同高）
        let ends: Vec<usize> = order.iter().copied().filter(|&i| on[i]).collect();
        let flips = |ys: &[f32]| {
            let mut above = 0;
            (0..ends.len())
                .filter(|&k| {
                    above = above.max(k + 1);
                    while above < ends.len() && u(ends[above]) - u(ends[k]) < eps {
                        above += 1;
                    }
                    above < ends.len() && ys[ends[above]] < ys[ends[k]] - 0.25
                })
                .count()
        };
        if flips(&new) > flips(&old) {
            return;
        }
        for (i, y) in new.into_iter().enumerate() {
            self.pts[2 * i + 1] = y;
        }
    }

    /// 记下的命令重放给 b
    fn replay(&self, mut b: OutlineBuilder) -> OutlineBuilder {
        self.replay_to(&mut b);
        b
    }

    /// 记下的命令重放给任意一支笔
    pub(crate) fn replay_to(&self, b: &mut impl cosmic_text::skrifa::outline::OutlinePen) {
        let p = &self.pts;
        let mut i = 0;
        for v in &self.verbs {
            match v {
                Verb::Move => b.move_to(p[i], p[i + 1]),
                Verb::Line => b.line_to(p[i], p[i + 1]),
                Verb::Quad => b.quad_to(p[i], p[i + 1], p[i + 2], p[i + 3]),
                Verb::Curve => b.curve_to(p[i], p[i + 1], p[i + 2], p[i + 3], p[i + 4], p[i + 5]),
                Verb::Close => b.close(),
            }
            i += match v {
                Verb::Move | Verb::Line => 2,
                Verb::Quad => 4,
                Verb::Curve => 6,
                Verb::Close => 0,
            };
        }
    }
}

impl cosmic_text::skrifa::outline::OutlinePen for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.verbs.push(Verb::Move);
        self.pts.extend([x, y]);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.verbs.push(Verb::Line);
        self.pts.extend([x, y]);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.verbs.push(Verb::Quad);
        self.pts.extend([cx0, cy0, x, y]);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.verbs.push(Verb::Curve);
        self.pts.extend([cx0, cy0, cx1, cy1, x, y]);
    }

    fn close(&mut self) {
        self.verbs.push(Verb::Close);
    }
}

/// 覆盖率位图：left 为位图左缘离字形原点（取整后）的列数，top 为位图上缘在基线以上的行数
pub(crate) struct Mask {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// 走了并集那条路（测试与统计用）
    #[allow(dead_code)]
    pub union: bool,
}

#[cfg(test)]
#[path = "glyph_raster_test.rs"]
mod tests;

