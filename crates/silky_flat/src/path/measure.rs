//! 沿解析轨迹按弧长取样。长度表按需建立，与渲染倍率和折线密度无关。

use super::*;
use anyhow::{ensure, Result};

#[derive(Clone, Copy, Debug)]
pub struct PathSample {
    pub position: P,
    /// 单位切线。尖点优先取前进方向，终点取进入方向。
    pub tangent: P,
    pub contour: usize,
}

#[derive(Clone, Copy, Debug)]
struct Span {
    contour: usize,
    start: P,
    seg: Seg,
    from: f64,
    to: f64,
    closing: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PathMeasure {
    spans: Vec<Span>,
    length: f64,
}

fn speed(s: Seg, a: P, t: f64) -> f64 {
    let [x,y] = s.derivative(a,t);
    x.hypot(y)
}

// 五点 Gauss-Legendre，比较整段与两个半段的积分，尖点附近继续二分。
fn gauss(s: Seg, a: P, l: f64, r: f64) -> f64 {
    let m = (l+r)*0.5;
    let h = (r-l)*0.5;
    let pair = |x: f64| speed(s,a,m-h*x) + speed(s,a,m+h*x);
    h*(0.5688888888888889*speed(s,a,m)
        + 0.4786286704993665*pair(0.5384693101056831)
        + 0.2369268850561891*pair(0.906179845938664))
}

fn integral(s: Seg, a: P, l: f64, r: f64, whole: f64, depth: u8) -> f64 {
    let m = (l+r)*0.5;
    let left = gauss(s,a,l,m);
    let right = gauss(s,a,m,r);
    let sum = left + right;
    if depth==0 || (sum-whole).abs()<=1e-10*(1.0+sum) { return sum; }
    integral(s,a,l,m,left,depth-1) + integral(s,a,m,r,right,depth-1)
}

fn length(s: Seg, a: P, t: f64) -> f64 {
    if let Seg::Line(p)=s {
        let [x,y] = sub(p,a);
        return t*x.hypot(y);
    }
    integral(s,a,0.0,t,gauss(s,a,0.0,t),16)
}

impl Span {
    fn parameter(self, distance: f64) -> f64 {
        if distance<=self.from { return 0.0; }
        if distance>=self.to { return 1.0; }
        let wanted = distance-self.from;
        let mut t = wanted/(self.to-self.from);
        if matches!(self.seg,Seg::Line(_)) { return t; }
        let (mut l,mut r) = (0.0,1.0);
        for _ in 0..32 {
            let err = length(self.seg,self.start,t)-wanted;
            if err.abs()<=1e-9*(1.0+wanted) { break; }
            if err>0.0 { r=t; } else { l=t; }
            let trial = t-err/speed(self.seg,self.start,t);
            t = if trial>l && trial<r { trial } else { (l+r)*0.5 };
        }
        t
    }

    fn portion(self, l: f64, r: f64) -> Seg {
        let end = self.seg.point(self.start,r);
        match self.seg {
            Seg::Line(_) => Seg::Line(end),
            Seg::Cubic(..) => {
                let k = (r-l)/3.0;
                let b = add(self.seg.point(self.start,l),self.seg.derivative(self.start,l),k);
                let c = add(end,self.seg.derivative(self.start,r),-k);
                Seg::Cubic(b,c,end)
            }
            Seg::Ellipse(e) => Seg::Ellipse(curves::Ellipse {
                start: e.start+e.sweep*l, sweep: e.sweep*(r-l), end, ..e
            }),
        }
    }
}

impl Sketch {
    /// 多个子路径依次计长，move_to 的跳跃不计入，闭合边计入。
    pub fn measure(&self) -> Result<PathMeasure> {
        let mut result = PathMeasure::default();
        for (i,c) in self.contours.iter().enumerate() {
            let mut a = c.start;
            ensure!(curves::finite(a), "轨迹起点无效");
            let first = result.spans.len();
            let closing = c.closed.then_some(Seg::Line(c.start));
            for seg in c.segs.iter().copied().chain(closing) {
                ensure!(seg.valid(), "轨迹控制点无效");
                let from = result.length;
                let to = from+length(seg,a,1.0);
                ensure!(to.is_finite(), "轨迹长度无效");
                if to>from {
                    result.spans.push(Span { contour:i, start:a, seg, from, to, closing:false });
                    result.length = to;
                }
                a = seg.end();
            }
            if c.closed && result.spans.len()>first {
                result.spans.last_mut().unwrap().closing = true;
            }
        }
        Ok(result)
    }
}

impl PathMeasure {
    pub fn length(&self) -> f64 { self.length }

    /// 距离以逻辑像素计，超界时钳到端点。公共端点取后一段的切线。
    pub fn sample(&self, distance: f64) -> Option<PathSample> {
        if self.spans.is_empty() || !distance.is_finite() { return None; }
        let i = self.spans.partition_point(|s| s.to<=distance).min(self.spans.len()-1);
        let s = self.spans[i];
        let t = s.parameter(distance);
        let position = s.seg.point(s.start,t);
        let mut d = s.seg.derivative(s.start,t);
        if d == [0.0;2] {
            let dt = if t<1.0 { 1e-6 } else { -1e-6 };
            d = s.seg.derivative(s.start,(t+dt).clamp(0.0,1.0));
        }
        let n = d[0].hypot(d[1]);
        if n==0.0 { return None; }
        Some(PathSample { position, tangent: d.map(|x|x/n), contour:s.contour })
    }

    /// 保留给定弧长区间内的解析段，便于沿轨迹描线。完整闭环保留接头，部分闭环露出线头。
    pub fn trim(&self, from: f64, to: f64) -> Sketch {
        let mut out = Sketch::new();
        if !from.is_finite() || !to.is_finite() || from>=to { return out; }
        let start = self.spans.partition_point(|s| s.to<=from);
        let mut contour = None;
        let mut whole = false;
        for (i,s) in self.spans.iter().enumerate().skip(start) {
            if s.from>=to { break; }
            let (l,r) = (s.parameter(from),s.parameter(to));
            if contour!=Some(s.contour) {
                contour = Some(s.contour);
                whole = l==0.0 && (i==0 || self.spans[i-1].contour!=s.contour);
                out.pos = s.seg.point(s.start,l);
                out.open = false;
            }
            let seg = s.portion(l,r);
            out.seg(seg,seg.end());
            if whole && s.closing && r==1.0 { out.close(); }
        }
        out
    }
}
