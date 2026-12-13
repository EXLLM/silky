//! 路径的局部坐标到窗口逻辑坐标。按列存储，平移单独走快速路径。
//! 对透视矩阵保留 w 的符号，避免把相机后的点翻到前面。

use super::*;
use anyhow::{ensure, Result};
use curves::finite;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathTransform {
    x: [f64; 3],
    y: [f64; 3],
    o: [f64; 3],
}

impl Default for PathTransform {
    fn default() -> Self { Self::IDENTITY }
}

impl PathTransform {
    pub const IDENTITY: Self = Self::translation([0.0, 0.0]);

    pub const fn translation([x,y]: P) -> Self {
        Self::affine([1.0,0.0], [0.0,1.0], [x,y])
    }

    /// 文档和视口原点均为 f64。先消去大坐标，再叠加局部内容。
    pub fn relative(origin: P, viewport: P) -> Self {
        Self::translation(sub(origin,viewport))
    }

    pub const fn scale(x: f64, y: f64) -> Self {
        Self::affine([x,0.0],[0.0,y],[0.0,0.0])
    }

    pub fn rotation(radians: f64) -> Self {
        let (s,c) = radians.sin_cos();
        Self::affine([c,s],[-s,c],[0.0,0.0])
    }

    /// 两个基向量和局部原点在父空间的位置。
    pub const fn affine(x: P, y: P, origin: P) -> Self {
        Self { x: [x[0],x[1],0.0], y: [y[0],y[1],0.0], o: [origin[0],origin[1],1.0] }
    }

    /// (x,y) 映到 (x,y)/(1 + gx*x + gy*y)。
    pub const fn perspective(gx: f64, gy: f64) -> Self {
        Self { x: [1.0,0.0,gx], y: [0.0,1.0,gy], o: [0.0,0.0,1.0] }
    }

    /// 以局部原点为轴心绕 Y 轴旋转，正角度时右侧远离观察者。
    pub fn turn_y(angle: f64, distance: f64) -> Option<Self> {
        if !distance.is_finite() || distance <= 0.0 || !angle.is_finite() { return None; }
        let (s,c) = angle.sin_cos();
        let slope = s/distance;
        if !slope.is_finite() || c.abs() <= 32.0*f64::EPSILON { return None; }
        Some(Self { x: [c,0.0,slope], ..Self::IDENTITY })
    }

    pub fn around(self, center: P) -> Self {
        Self::translation(center.map(|v| -v)).then(self).then(Self::translation(center))
    }

    pub(super) fn offset(self) -> Option<P> {
        (self.x == Self::IDENTITY.x && self.y == Self::IDENTITY.y && self.o[2]==1.0)
            .then_some([self.o[0],self.o[1]])
    }

    fn product(self, [x,y,w]: [f64;3]) -> [f64;3] {
        std::array::from_fn(|i| self.x[i]*x + self.y[i]*y + self.o[i]*w)
    }

    /// 先应用 self，再应用 parent。
    #[must_use]
    pub fn then(self, parent: Self) -> Self {
        if parent == Self::IDENTITY { return self; }
        if self == Self::IDENTITY { return parent; }
        if let (Some(a),Some(b)) = (self.offset(),parent.offset()) {
            return Self::translation(add(a,b,1.0));
        }
        Self { x: parent.product(self.x), y: parent.product(self.y), o: parent.product(self.o) }
    }

    fn homogeneous(self, [x,y]: P) -> [f64;3] {
        self.product([x,y,1.0])
    }

    pub fn map(self, p: P) -> Option<P> {
        let [x,y,w] = self.homogeneous(p);
        if !w.is_finite() || w <= 0.0 { return None; }
        let q = [x/w,y/w];
        finite(q).then_some(q)
    }

    pub fn inverse(self) -> Option<Self> {
        if let Some(d) = self.offset() {
            return finite(d).then(|| Self::translation(d.map(|v| -v)));
        }
        // 伴随的三行是三对基向量的叉积。平移很大时不能用整矩阵范数判退化。
        let perp = |a:[f64;3],b:[f64;3]| [
            a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]
        ];
        let a = perp(self.y,self.o);
        let b = perp(self.o,self.x);
        let c = perp(self.x,self.y);
        let det = self.x[0]*a[0] + self.x[1]*a[1] + self.x[2]*a[2];
        let mag = |p:[f64;3]| p[0].abs().max(p[1].abs()).max(p[2].abs());
        let scale = mag(self.x)*mag(self.y)*self.o[2].abs()
            + self.x[2].abs()*mag(self.y)*mag(self.o) + self.y[2].abs()*mag(self.x)*mag(self.o);
        if !det.is_finite() || det.abs() <= scale * 32.0*f64::EPSILON { return None; }
        let column = |i:usize| [a[i]/det,b[i]/det,c[i]/det];
        let inv = Self { x: column(0), y: column(1), o: column(2) };
        inv.x.into_iter().chain(inv.y).chain(inv.o).all(f64::is_finite).then_some(inv)
    }

    /// 局部导数的两列，供速度和切向量使用。有限位移请用 displacement。
    pub fn jacobian(self, p: P) -> Option<[P;2]> {
        let q = self.map(p)?;
        let w = self.homogeneous(p)[2];
        let col = |a:[f64;3]| [(a[0]-q[0]*a[2])/w,(a[1]-q[1]*a[2])/w];
        let j = [col(self.x),col(self.y)];
        (finite(j[0]) && finite(j[1])).then_some(j)
    }

    pub fn displacement(self, p: P, delta: P) -> Option<P> {
        let q = self.map(p)?;
        let w = self.homogeneous(add(p,delta,1.0))[2];
        if !w.is_finite() || w <= 0.0 { return None; }
        let [u,v,k] = self.product([delta[0],delta[1],0.0]);
        let result = [(u-q[0]*k)/w,(v-q[1]*k)/w];
        finite(result).then_some(result)
    }

    /// 区域内距离放大率的保守上界。透视分母过零时没有有限保证。
    pub fn magnification(self, bounds: [f64;4]) -> Option<f64> {
        if !bounds.into_iter().all(f64::is_finite) || bounds[0]>bounds[2] || bounds[1]>bounds[3] { return None; }
        let value = if self.x[2]==0.0 && self.y[2]==0.0 {
            if self.o[2]<=0.0 { return None; }
            // 二维线性矩阵的最大奇异值。
            let [a,b,_] = self.x;
            let [c,d,_] = self.y;
            ((a+d).hypot(b-c) + (a-d).hypot(b+c)) / (2.0*self.o[2])
        } else {
            // Jacobian 的分子矩阵是仿射函数，Frobenius 范数的最大值可由四角界定。
            let mut min_w = f64::INFINITY;
            let mut largest = 0.0_f64;
            for x in [bounds[0],bounds[2]] {
                for y in [bounds[1],bounds[3]] {
                    let [u,v,w] = self.homogeneous([x,y]);
                    if w<=0.0 || !w.is_finite() { return None; }
                    min_w = min_w.min(w);
                    let col = |a:[f64;3]| (a[0]*w-u*a[2]).hypot(a[1]*w-v*a[2]);
                    largest = largest.max(col(self.x).hypot(col(self.y)));
                }
            }
            largest / min_w.powi(2)
        };
        value.is_finite().then_some(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PathSpace {
    pub(super) world: PathTransform,
    // 每个裁剪框的四个半平面，都已拉回当前局部空间。在投影除法前裁切。
    planes: Vec<[f64;3]>,
}

impl PathSpace {
    pub fn new(world: PathTransform) -> Self {
        Self { world, planes: Vec::new() }
    }

    pub fn transform(&self) -> PathTransform { self.world }

    /// 进入子空间，父级裁剪仍保持在原来的位置。子空间须在当前相机前方。
    #[must_use]
    pub fn child(&self, local: PathTransform) -> Self {
        let mut planes = Vec::with_capacity(self.planes.len()+1);
        for &[a,b,c] in &self.planes {
            let f = |p:[f64;3]| a*p[0]+b*p[1]+c*p[2];
            planes.push([f(local.x),f(local.y),f(local.o)]);
        }
        if local.x[2]!=0.0 || local.y[2]!=0.0 || local.o[2]!=1.0 {
            planes.push([local.x[2],local.y[2],local.o[2]]);
        }
        Self { world: local.then(self.world), planes }
    }

    /// 闭合的局部裁剪框 [左, 上, 右, 下]。空框裁掉全部内容。
    #[must_use]
    pub fn clipped(mut self, [l,t,r,b]: [f64;4]) -> Self {
        if l>=r || t>=b || ![l,t,r,b].into_iter().all(f64::is_finite) {
            self.planes.push([0.0,0.0,-1.0]);
        } else {
            self.planes.extend([[1.,0.,-l],[-1.,0.,r],[0.,1.,-t],[0.,-1.,b]]);
        }
        self
    }

    pub fn local_point(&self, window: P) -> Option<P> {
        let p = self.world.inverse()?.map(window)?;
        self.planes.iter().all(|&h| distance(h,p)>=0.0).then_some(p)
    }

    pub(super) fn unclipped(&self) -> bool { self.planes.is_empty() }

    // 对局部包围框取每个半平面线性式的上下界。部分相交时保留原裁剪顺序。
    pub(super) fn reduced(&self, [l,t,r,b]: [f64;4]) -> Result<Option<Self>> {
        let mut key = Self::new(self.world);
        for &[a, d, c] in &self.planes {
            let (x0, x1) = (a*l, a*r);
            let (y0, y1) = (d*t, d*b);
            let lo = x0.min(x1) + y0.min(y1) + c;
            let hi = x0.max(x1) + y0.max(y1) + c;
            ensure!(lo.is_finite() && hi.is_finite(), "裁剪平面无效");
            if hi < 0.0 { return Ok(None); }
            if lo < 0.0 { key.planes.push([a,d,c]); }
        }
        Ok(Some(key))
    }

    // prepare 已排除奇异矩阵和跨相机平面的包围框。投影保持线段和集合运算，
    // 但缓存端点量化成 f32 后可能更靠近相机，需在扩大的区域再检查一次。
    pub(super) fn can_map_edges(&self, bounds: [f64;4], tol: f64, zoom: f64) -> bool {
        if !self.planes.is_empty() { return false; }
        let error = bounds.into_iter().map(f64::abs).fold(0.0,f64::max) * f64::from(f32::EPSILON);
        if error > tol/8.0 { return false; }
        let m = self.world;
        if m.x[2] == 0.0 && m.y[2] == 0.0 { return true; }
        let [l,t,r,b] = bounds;
        let padded = [l-error, t-error, r+error, b+error];
        let Some(max_scale) = m.magnification(padded) else { return false };
        // 靠近极点时，量化后的导数可能远大于原误差预算所用的上界。
        max_scale * error <= zoom * tol/8.0
    }

    pub(super) fn map_edges(&self, path: &Path) -> Result<Path> {
        let m = self.world;
        // 在遍历之前选择核，普通旋转的每个端点不必判断透视分母。
        fn transform(path: &Path, map: impl Fn(f32, f32) -> [f32; 2]) -> Arc<[[f32; 4]]> {
            path.edges.iter().map(|&[x,y,u,v]| {
                let [x,y] = map(x,y);
                let [u,v] = map(u,v);
                [x,y,u,v]
            }).collect()
        }
        let edges = if m.x[2] == 0.0 && m.y[2] == 0.0 && m.o[2] == 1.0 {
            transform(path, |x,y| {
                let (a,b) = (f64::from(x), f64::from(y));
                [(m.x[0]*a+m.y[0]*b+m.o[0]) as f32, (m.x[1]*a+m.y[1]*b+m.o[1]) as f32]
            })
        } else {
            transform(path, |x,y| {
                let [u,v,w] = m.homogeneous([f64::from(x),f64::from(y)]);
                if w <= 0.0 || !w.is_finite() { return [f32::NAN; 2]; }
                [(u/w) as f32,(v/w) as f32]
            })
        };
        ensure!(edges.iter().flatten().all(|x| x.abs()<=f32::MAX/4.0), "变换后的路径超出范围");
        Ok(Path::from_edges(edges))
    }

    pub(super) fn project(&self, polys: &[Vec<P>]) -> Result<Vec<Vec<P>>> {
        let mut result = Vec::with_capacity(polys.len());
        let mut scratch = Vec::new();
        for src in polys {
            let mut poly = src.clone();
            for &plane in &self.planes {
                let Some(&last) = poly.last() else { break };
                let mut prev = last;
                let mut a = distance(plane,prev);
                scratch.clear();
                for &p in &poly {
                    let b = distance(plane,p);
                    ensure!(a.is_finite() && b.is_finite(), "裁剪平面无效");
                    if (a<0.0)!=(b<0.0) {
                        scratch.push(add(prev,sub(p,prev),a/(a-b)));
                    }
                    if b>=0.0 { scratch.push(p); }
                    (prev,a) = (p,b);
                }
                std::mem::swap(&mut scratch,&mut poly);
            }
            if poly.len()<3 { continue; }
            for p in &mut poly {
                *p = self.world.map(*p).ok_or_else(|| anyhow::anyhow!("路径超出投影范围"))?;
            }
            result.push(poly);
        }
        Ok(result)
    }
}

fn distance([a,b,c]:[f64;3], [x,y]:P) -> f64 { a*x+b*y+c }
