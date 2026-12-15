//! 可长期持有的解析路径。缓存由几何对象自己持有，不注册全局 id。
//! 同一份局部多边形可反复换坐标系；纯平移不重新求并。颜色和 DPI 不进入形状键。

use super::*;
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug)]
pub(super) enum Paint {
    Fill(FillRule),
    Stroke(StrokeOptions),
}

impl Paint {
    fn rule(self) -> FillRule {
        match self { Self::Fill(r) => r, Self::Stroke(_) => FillRule::NonZero }
    }

    fn margin(self) -> Result<f64> {
        let Self::Stroke(opts) = self else { return Ok(0.0) };
        ensure!(opts.line_width.is_finite() && opts.miter_limit.is_finite(), "描边参数无效");
        let r = f64::from(opts.line_width.max(0.0))*0.5;
        // 包括方头对角、等面积圆弧和 miter clip 的切线延伸。
        let reach = match opts.line_join {
            LineJoin::Miter | LineJoin::MiterClip => f64::from(opts.miter_limit.max(1.0))+1.0,
            _ => 2.0,
        };
        Ok(r*reach)
    }
}

fn polygons(sketch: &Sketch, paint: Paint, tol: f64, compact: bool) -> Result<Vec<Vec<P>>> {
    paint.margin()?;
    let mut polys = Vec::with_capacity(sketch.contours.len());
    for c in &sketch.contours {
        let compress = compact && matches!(paint, Paint::Fill(_));
        let pts = if compress && sketch.contours.len() == 1 && let Some(pts) = curves::shallow(c, tol) {
            pts
        } else {
            curves::flatten(c, tol, compress)?
        };
        match paint {
            Paint::Fill(_) if pts.len()>=3 => polys.push(pts),
            Paint::Fill(_) => {}
            Paint::Stroke(opts) => stroke(&pts,c.closed,&opts,&mut polys,tol),
        }
    }
    Ok(polys)
}

// 单轮廓的充分条件：开链在闭合弦上的投影严格递增，内部顶点都在弦的同一侧。
// 同时验证实际提交的 f32 端点，避免量化后折返。孔洞、多轮廓和不确定情况仍走扫描线。
pub(super) fn simple_boundary(poly: &[P]) -> Option<Path> {
    if poly.len() < 3 { return None; }
    let rounded = |p: P| p.map(|x| f64::from(x as f32));
    let a = poly[0];
    let b = poly[poly.len()-1];
    let axis = sub(b, a);
    let ra = rounded(a);
    let rd = sub(rounded(b), ra);
    let sign = cross(axis, sub(poly[1], a)).signum();
    let mut last = [0.0; 2];
    for &p in &poly[1..poly.len()-1] {
        let local = sub(p, a);
        let q = sub(rounded(p), ra);
        let t = [dot(axis, local), dot(rd, q)];
        if t[0] <= last[0] || t[1] <= last[1] || sign*cross(axis, local) <= 0.0 || sign*cross(rd, q) <= 0.0 {
            return None;
        }
        last = t;
    }
    if last[0] >= dot(axis, axis) || last[1] >= dot(rd, rd) { return None; }
    let mut prev = b;
    let edges = poly.iter().map(|&p| {
        let (u, v) = if sign > 0.0 { (prev, p) } else { (p, prev) };
        prev = p;
        [u[0] as f32, u[1] as f32, v[0] as f32, v[1] as f32]
    }).collect();
    Some(Path::from_edges(edges))
}

fn compile(polys: &[Vec<P>], rule: FillRule) -> Result<Path> {
    ensure!(polys.iter().flatten().all(|p| p.iter().all(|x| x.abs()<=f64::from(f32::MAX)/4.0)), "路径超出绘制坐标范围");
    if let [poly] = polys && let Some(path) = simple_boundary(poly) { return Ok(path); }
    Ok(Path::from_edges(union_edges(polys,rule).into()))
}

pub(super) fn direct(sketch: &Sketch, paint: Paint) -> Result<Path> {
    compile(&polygons(sketch,paint,CURVE_TOLERANCE,false)?,paint.rule())
}

/// 细分预算针对曲线到弦的距离，不包含 GPU f32 量化、描边偏移和像素滤波。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathQuality {
    /// 设备像素。另保留 0.005 逻辑像素上限。
    pub pixel_error: f64,
    /// 填充时尝试合并冗余弦。对频繁改变形状的内容默认关闭。
    pub compact: bool,
}

impl Default for PathQuality {
    fn default() -> Self { Self { pixel_error: 0.125, compact: false } }
}

struct Level {
    tol: f64,
    polys: Vec<Vec<P>>,
    local: Option<Path>,
    last: Option<(PathSpace,Path)>,
}

/// 保留原始曲线和最近一个细分精度。一个对象只对应一种填充或描边样式。
///
/// 建立一次后跨帧保留。绘制时调用 [`crate::Pane::draw_geometry`]，
/// 或显式调用 [`Self::prepare`]。将返回的快照和对应帧一起保存以处理点击。
///
/// ```
/// use silky_flat::{FillRule, PathSpace, PathTransform, Point, Px, Sketch};
/// # fn main() -> anyhow::Result<()> {
/// let mut outline = Sketch::new();
/// outline.move_to(Point::new(Px(0.), Px(0.)));
/// outline.line_to(Point::new(Px(20.), Px(0.)));
/// outline.line_to(Point::new(Px(0.), Px(20.)));
/// outline.close();
/// let mut geometry = outline.retained_fill(FillRule::NonZero)?;
/// let parent = PathSpace::new(PathTransform::translation([100., 20.]));
/// let local = parent.clipped([0., 0., 30., 30.]).child(PathTransform::scale(2., 2.));
/// let frame = geometry.prepare(&local, 1.5)?;
/// assert_eq!(frame.hit([110., 30.]), Some([5., 5.]));
/// assert!(frame.hit([132., 21.]).is_none());
/// # Ok(())
/// # }
/// ```
pub struct PathGeometry {
    sketch: Sketch,
    paint: Paint,
    quality: PathQuality,
    bounds: [f64;4],
    level: Option<Level>,
}

impl Sketch {
    pub fn retained_fill(self, rule: FillRule) -> Result<PathGeometry> {
        PathGeometry::new(self, Paint::Fill(rule))
    }

    pub fn retained_stroke(self, opts: StrokeOptions) -> Result<PathGeometry> {
        PathGeometry::new(self, Paint::Stroke(opts))
    }
}

impl Level {
    fn fits(&self, limit: f64) -> bool {
        self.tol <= limit && self.tol*4.0 > limit
    }
}

fn translation(d: P) -> Result<Point<Px>> {
    let pair = d.map(|v| v as f32);
    ensure!(pair.into_iter().all(f32::is_finite), "路径平移超出范围");
    Ok(Point::new(Px(pair[0]), Px(pair[1])))
}

impl PathGeometry {
    fn new(sketch: Sketch, paint: Paint) -> Result<Self> {
        let margin = paint.margin()?;
        let [x,y,r,b] = if sketch.contours.is_empty() { [0.0;4] } else {
            sketch.curve_bounds().ok_or_else(|| anyhow::anyhow!("解析路径无效"))?
        };
        let bounds = [x-margin, y-margin, r+margin, b+margin];
        Ok(Self { sketch, paint, bounds, quality: PathQuality::default(), level: None })
    }

    pub fn sketch(&self) -> &Sketch { &self.sketch }

    pub fn set_quality(&mut self, quality: PathQuality) -> Result<()> {
        ensure!(quality.pixel_error.is_finite() && quality.pixel_error>0.0, "设备像素容差应为有限正数");
        if self.quality.compact != quality.compact { self.clear_cache(); }
        self.quality = quality;
        Ok(())
    }

    pub fn clear_cache(&mut self) { self.level = None; }

    /// 当前缓存的局部细分误差预算。
    pub fn tolerance(&self) -> Option<f64> { self.level.as_ref().map(|l| l.tol) }

    /// 产生不可变的绘制与命中快照。scale 是每逻辑像素对应的设备像素数。
    pub fn prepare(&mut self, space: &PathSpace, scale: f64) -> Result<PlacedPath> {
        ensure!(scale.is_finite() && scale>0.0, "设备倍率无效");
        let world = space.world;
        // 高频平移只检查当前精度档和偏移；不构建裁剪键，不重复求放大率。
        if space.unclipped() && let Some(d) = world.offset()
            && let Some(level) = &self.level
            && level.fits((self.quality.pixel_error / scale).min(CURVE_TOLERANCE))
            && let Some(path) = &level.local
        {
            return Ok(PlacedPath {
                path: path.clone(), offset: translation(d)?,
                inverse: PathTransform::translation(d.map(|v| -v)),
            });
        }
        let inverse = world.inverse().ok_or_else(|| anyhow::anyhow!("路径变换不可逆"))?;
        // 空间先做半平面排除。无效矩阵仍报错，完全不可见的图形不创建细分缓存。
        let Some(mut key) = space.reduced(self.bounds)? else {
            return Ok(PlacedPath { path: Path::from_edges(Arc::from([])), offset: Point::default(), inverse });
        };
        let zoom = world.magnification(self.bounds).ok_or_else(|| anyhow::anyhow!("路径包围框跨越相机平面"))?;
        let limit = (self.quality.pixel_error/(scale*zoom)).min(CURVE_TOLERANCE);
        ensure!(limit.is_finite() && limit>0.0, "几何精度超出范围");
        // 倍率越界立即升级，缩小时跨过两个倍频程才释放细节，避免边界反复重建。
        let rebuild = self.level.as_ref().is_none_or(|l| !l.fits(limit));
        if rebuild {
            let tol = CURVE_TOLERANCE * (limit/CURVE_TOLERANCE).log2().floor().exp2();
            ensure!(tol>0.0, "几何精度超出范围");
            let polys = polygons(&self.sketch,self.paint,tol,self.quality.compact)?;
            self.level = Some(Level { tol, polys, local: None, last: None });
        }
        let level = self.level.as_mut().expect("已初始化细分缓存");
        let offset = if let Some(d) = world.offset() {
            key.world = PathTransform::IDENTITY;
            translation(d)?
        } else {
            Point::new(Px(0.0),Px(0.0))
        };
        let path = if let Some((prev,p)) = &level.last && *prev==key {
            p.clone()
        } else {
            let path = if key == PathSpace::default() || key.can_map_edges(self.bounds,level.tol,zoom) {
                if level.local.is_none() {
                    level.local = Some(compile(&level.polys,self.paint.rule())?);
                }
                let local = level.local.as_ref().unwrap();
                if key.world == PathTransform::IDENTITY { local.clone() } else { key.map_edges(local)? }
            } else {
                compile(&key.project(&level.polys)?,self.paint.rule())?
            };
            level.last = Some((key,path.clone()));
            path
        };
        Ok(PlacedPath { path, offset, inverse })
    }
}

/// 这份快照可以跨帧保存。命中使用画面实际提交的边，不重新按动画时钟求值。
#[derive(Clone,Debug)]
pub struct PlacedPath {
    path: Path,
    offset: Point<Px>,
    inverse: PathTransform,
}

impl PlacedPath {
    pub fn path(&self) -> &Path { &self.path }
    pub fn offset(&self) -> Point<Px> { self.offset }
    pub fn bounds(&self) -> Rect<Px> { self.path.bounds.offset(self.offset) }

    /// 窗口逻辑坐标命中后，给出对应的原始局部坐标。包含路径自己的裁剪和孔洞。
    pub fn hit(&self, window: P) -> Option<P> {
        if !self.path.contains_point(sub(window,pp(self.offset))) { return None; }
        self.inverse.map(window)
    }
}

impl Path {
    /// 在已求并的边上计数。半开区间保证穿过顶点的射线不会算两次。
    pub fn contains_point(&self, [x,y]: P) -> bool {
        if !x.is_finite() || !y.is_finite() { return false; }
        let mut inside = false;
        for edge in self.edges.iter() {
            let [a,b,c,d] = edge.map(f64::from);
            if (b>y)!=(d>y) && x < a+(y-b)*(c-a)/(d-b) { inside = !inside; }
        }
        inside
    }
}
