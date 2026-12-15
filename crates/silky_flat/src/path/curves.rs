//! 只在这里把解析段离散化。所有误差都按当前局部空间计，投影放大率由调用方处理。

use super::*;
use anyhow::{ensure, Result};
use std::f64::consts::{PI, TAU};

#[derive(Clone, Copy, Debug)]
pub(super) struct Ellipse {
    pub center: P,
    pub u: P,
    pub v: P,
    pub start: f64,
    pub sweep: f64,
    pub end: P,
}

impl Ellipse {
    fn at(self, angle: f64) -> P {
        let (s, c) = angle.sin_cos();
        add(add(self.center, self.u, c), self.v, s)
    }

    fn contains(self, a: f64) -> bool {
        ((a - self.start) * self.sweep.signum()).rem_euclid(TAU) <= self.sweep.abs()
    }
}

fn mix(a: P, b: P, t: f64) -> P {
    add(a, sub(b, a), t)
}

pub(super) fn finite(p: P) -> bool {
    p[0].is_finite() && p[1].is_finite()
}

impl Seg {
    pub(super) fn end(self) -> P {
        match self {
            Self::Line(p) | Self::Cubic(_, _, p) => p,
            Self::Ellipse(e) => e.end,
        }
    }

    pub(super) fn point(self, start: P, t: f64) -> P {
        if t == 0.0 { return start; }
        if t == 1.0 { return self.end(); }
        match self {
            Self::Line(p) => mix(start, p, t),
            Self::Cubic(b, c, d) => {
                let bc = mix(b, c, t);
                mix(mix(mix(start, b, t), bc, t), mix(bc, mix(c, d, t), t), t)
            }
            Self::Ellipse(e) => e.at(e.start + t * e.sweep),
        }
    }

    pub(super) fn derivative(self, start: P, t: f64) -> P {
        match self {
            Self::Line(p) => sub(p, start),
            Self::Cubic(b, c, d) => {
                let mid = sub(c, b);
                mix(mix(sub(b, start), mid, t), mix(mid, sub(d, c), t), t).map(|x| 3.0 * x)
            }
            Self::Ellipse(e) => {
                let (s, c) = (e.start + t * e.sweep).sin_cos();
                sub(e.v.map(|x| x*c), e.u.map(|x| x*s)).map(|x| x * e.sweep)
            }
        }
    }

    pub(super) fn valid(self) -> bool {
        match self {
            Self::Line(p) => finite(p),
            Self::Cubic(b, c, d) => finite(b) && finite(c) && finite(d),
            Self::Ellipse(e) => finite(e.center) && finite(e.u) && finite(e.v) && finite(e.end)
                && e.start.is_finite() && e.sweep.is_finite(),
        }
    }

    // 求导数为零的参数。二次方程先求绝对值较大的根，另一根由根的乘积得到。
    fn extrema(self, a: P, mut visit: impl FnMut(P)) {
        for k in 0..2 {
            match self {
                Self::Line(_) => {}
                Self::Cubic(b, c, d) => {
                    let (u, v, w) = (b[k]-a[k], c[k]-b[k], d[k]-c[k]);
                    let (aa, bb, cc) = (u - 2.0*v + w, v-u, u);
                    let mut root = |t: f64| {
                        if t > 0.0 && t < 1.0 { visit(self.point(a, t)); }
                    };
                    if aa == 0.0 {
                        if bb != 0.0 { root(-cc / (2.0*bb)); }
                    } else {
                        let disc = bb.mul_add(bb, -aa*cc);
                        if disc >= 0.0 {
                            let q = -bb - disc.sqrt().copysign(bb);
                            root(q/aa);
                            if q != 0.0 { root(cc/q); }
                        }
                    }
                }
                Self::Ellipse(e) => {
                    let t = e.v[k].atan2(e.u[k]);
                    for angle in [t, t + PI] {
                        if e.contains(angle) { visit(e.at(angle)); }
                    }
                }
            }
        }
    }
}

impl Sketch {
    /// 二次段精确升阶，保留和三次段相同的下游表示。
    pub fn quad_to(&mut self, control: Point<Px>, end: Point<Px>) {
        let (c, d) = (pp(control), pp(end));
        self.seg(Seg::Cubic(mix(self.pos, c, 2.0/3.0), mix(d, c, 2.0/3.0), d), d);
    }

    /// 轨迹的解析范围 [左, 上, 右, 下]，不包括描边的宽度、斜接和线头。
    pub fn curve_bounds(&self) -> Option<[f64; 4]> {
        let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        let mut take = |[x,y]: P| {
            b[0] = b[0].min(x);
            b[1] = b[1].min(y);
            b[2] = b[2].max(x);
            b[3] = b[3].max(y);
        };
        for c in &self.contours {
            let mut a = c.start;
            if !finite(a) { return None; }
            take(a);
            for &s in &c.segs {
                if !s.valid() { return None; }
                s.extrema(a, &mut take);
                a = s.end();
                take(a);
            }
        }
        b[0].is_finite().then_some(b)
    }
}

fn push(out: &mut Vec<P>, p: P) {
    if out.last().is_none_or(|&q| (q[0]-p[0]).abs() + (q[1]-p[1]).abs() > 1e-9) {
        out.push(p);
    }
}

// 对每段候选弦，两个内部控制点都投影在弦上且不折返时，曲线到弦的法向偏差
// 不超过控制点最大偏差的 3/4（两个内部 Bernstein 基函数之和）。仅用于填充。
fn fits(s: Seg, a: P, lo: f64, hi: f64, tol: f64) -> bool {
    let chord = sub(s.point(a, hi), s.point(a, lo));
    let l2 = dot(chord, chord);
    if l2 == 0.0 { return false; }
    let h = (hi-lo)/3.0;
    let (v, w) = (s.derivative(a, lo), s.derivative(a, hi));
    let (x, y) = (dot(v,chord)*h, dot(w,chord)*h);
    let r = cross(v,chord).abs().max(cross(w,chord).abs()) * h;
    x >= 0.0 && y >= 0.0 && x+y <= l2 && r*r <= (16.0/9.0)*tol*tol*l2
}

// 不静默截断精度。拒绝异常尺度，调用方可先裁小模型或放宽误差。
fn count(n: f64) -> Result<usize> {
    ensure!(n.is_finite() && n <= 65536.0, "路径单段细分超出预算");
    Ok(n.ceil().max(1.0) as usize)
}

fn cubic(s: Seg, a: P, tol: f64, compact: bool, out: &mut Vec<P>) -> Result<()> {
    let Seg::Cubic(b,c,d) = s else { unreachable!() };
    let mid = sub(c,b);
    let u = sub(mid, sub(b,a));
    let v = sub(sub(d,c), mid);
    let norm2 = |p| dot(p,p);
    let max2 = norm2(u).max(norm2(v));
    // 短曲线一次求值，长曲线分区。二阶导数是线性的，范数最大值必在区间端点。
    let parts = if max2 > (16.0*16.0*tol/0.75).powi(2) { 4 } else { 1 };
    let width = 1.0 / parts as f64;
    let mut prev = norm2(u);
    // 以 a 为局部原点，预计算幂基系数。最后一个端点直接用原值，避免闭环裂缝。
    let linear = sub(b,a).map(|x| 3.0*x);
    let quadratic = u.map(|x| 3.0*x);
    let third = sub(v,u);
    let at = |t: f64| add(a, add(linear, add(quadratic, third, t), t), t);
    for i in 0..parts {
        let next = if i+1 == parts { norm2(v) } else { norm2(mix(u,v,(i+1) as f64*width)) };
        let n = count(width * (0.75 * prev.max(next).sqrt()/tol).sqrt())?;
        let step = width / n as f64;
        let begin = i as f64 * width;
        let param = |j: usize| begin + j as f64 * step;
        out.reserve(n);
        if compact {
            let mut j = 0;
            while j < n {
                let lo = j;
                j += 1;
                while j < n && fits(s,a,param(lo),param(j+1),tol) { j += 1; }
                if j < n { push(out, at(param(j))); }
            }
        } else {
            for j in 1..n { push(out, at(param(j))); }
        }
        push(out, if i+1 == parts { d } else { at(begin+width) });
        prev = next;
    }
    Ok(())
}

pub(super) fn flatten(c: &Contour, tol: f64, compact: bool) -> Result<Vec<P>> {
    ensure!(finite(c.start), "路径起点无效");
    let mut out = vec![c.start];
    let mut a = c.start;
    for &s in &c.segs {
        ensure!(s.valid(), "路径含非有限坐标");
        match s {
            Seg::Line(p) => push(&mut out, p),
            Seg::Cubic(..) => cubic(s,a,tol,compact,&mut out)?,
            Seg::Ellipse(e) => {
                // 圆的弦高 2r sin²(Δθ/4)，椭圆是单位圆的线性像，放大率取长半轴。
                let r = dot(e.u,e.u).max(dot(e.v,e.v)).sqrt();
                // 同时控制扇形面积损失 1-sin(h)/h <= h²/6，尤其是很小的圆。
                let step = (4.0*(0.5*tol/r).sqrt().min(1.0).asin()).min(0.075);
                let n = count(e.sweep.abs()/step)?;
                for j in 1..=n { push(&mut out,s.point(a,j as f64/n as f64)); }
            }
        }
        a = s.end();
    }
    if c.closed && out.len()>1 && out.first()==out.last() { out.pop(); }
    Ok(out)
}

/// 仅用于单条三次曲线与闭合弦围成的填充。先验证控制多边形沿弦单调且位于同侧，
/// 再试少量等参弦。即便整条曲线满足单弦距离预算，也不能把有面积的轮廓压成零。
pub(super) fn shallow(c: &Contour, tol: f64) -> Option<Vec<P>> {
    let &[s @ Seg::Cubic(b, d, end)] = c.segs.as_slice() else { return None };
    let a = c.start;
    if !s.valid() || !finite(a) { return None; }
    let (u, v, w) = (sub(b,a), sub(d,a), sub(end,a));
    let l2 = dot(w,w);
    let (h0,h1) = (cross(w,u), cross(w,v));
    if h0*h1 <= 0.0 || h0.abs().max(h1.abs()).powi(2) > (128.0*tol).powi(2)*l2 {
        return None;
    }
    if dot(w,u) <= 0.0 || dot(w,sub(v,u)) <= 0.0 || dot(w,sub(w,v)) <= 0.0 {
        return None;
    }
    // B(t)-a = L t + Q t² + R t³，积分 B×B' 得到两倍有向面积。
    let linear = u.map(|x| 3.0*x);
    let quadratic = add(v,u,-2.0).map(|x| 3.0*x);
    let third = add(w,sub(u,v),3.0);
    let exact = cross(linear,quadratic)/3.0 + cross(linear,third)/2.0 + cross(quadratic,third)/5.0;
    if !exact.is_finite() || exact == 0.0 { return None; }
    let mut points = Vec::with_capacity(17);
    for n in [4,8,16] {
        points.clear();
        points.push(a);
        let mut area = 0.0;
        for i in 0..n {
            let l = f64::from(i)/f64::from(n);
            let r = f64::from(i+1)/f64::from(n);
            if !fits(s,a,l,r,tol) { break; }
            let q = s.point(a,r);
            area += cross(sub(*points.last()?,a),sub(q,a));
            points.push(q);
        }
        if points.len() == n as usize + 1 && (area-exact).abs() <= 0.01*exact.abs() {
            return Some(points);
        }
    }
    None
}
