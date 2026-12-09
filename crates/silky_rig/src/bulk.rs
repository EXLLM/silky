//! 每个网格自己的形体，给受光用（silky_sky 的 actor.rs）：人物按轮廓整个充气的话，裙子和两边的头发、袖子连成一块，
//! 充出来又高又实，腿整条被它挡住；手臂、发丝也都糊在一团里。这里在贴图空间里给每个网格单独充气（解泊松方程，剖面是圆的），
//! 再按静止姿势里的前后关系给每个顶点一个中面的深度：后画的网格搭在它身后那些网格的表面上。
//! 显卡画的时候（gpu.rs 的 fs_shape）照同一套网格、同一个形变取这张图，形体跟着动作走，不用每帧重新解方程。
//!
//! 每张贴图一页，页的长边不超过 PAGE_MAX：存 f 和它的梯度（h = √(2f)，轮廓附近 f 是线性的，插值准），
//! 与 actor_shape.wgsl 的形体图同一个约定

use crate::material::Material;
use crate::raster::{self, Texture};
use crate::rig::{Blend, Rig};
use std::collections::HashMap;

/// 形体页的长边上限（格）：贴图最大 4096，取它往下的第二级
const PAGE_MAX: usize = 1024;
/// 解方程：网格比这小的直接迭代，大的先在一半的分辨率上解、放大了当初值（越往细越接近，迭代几十次就够）
const COARSEST: usize = 24;
const COARSE_SWEEPS: usize = 160;
const FINE_SWEEPS: usize = 24;
/// 静止姿势里量前后关系用的深度图，长边多少格
const LIFT_GRID: f32 = 320.0;
/// 一个网格与身后的东西重叠不到它自己的这么多时，当作没有靠在什么上面（中面在 0）
const MIN_OVERLAP: f32 = 0.1;
/// 顶点处身后的表面按这么大的方块（深度图的格，半径）平均：搭上去的面是顺的，不跟着身后每一缕发丝起伏
const DRAPE_RADIUS: isize = 3;
/// 画在别的网格上的花纹（眼睛、眉毛、嘴、腮红、扣子）：至少这么多落在同一个网格上、面积不到它的这么多（同一个部件里的，
/// 或者被遮罩剪在别的网格里的，或者是画在皮肤上的皮肤、光滑的东西：嘴、腮红、眼睛常常各在自己的部件里，按名字认材质才认得出）。它们只是皮肤、衣服表面的颜色，不自己鼓起来：自己充气的话眼睛是脸上两个包，
/// 一圈陡的法线和一圈假的空隙（形体图只记最前面一层，眼睛那一薄层下面当成空的，自阴影从那里漏出去又撞上旁边的脸），一圈黑眼圈
const DECAL_INSIDE: f32 = 0.85;
const DECAL_AREA: f32 = 0.1;
/// 宽的部件压扁成椭圆（与 gpu.wgsl 的 fs_shape 一致）：半宽为 R 的部件半厚压成 R/√(1 + (R/c)²)，c 是人物高度的这么多倍。
/// 充气出来的半厚等于半宽，长发那一大片、裙子会厚得像一团；身子前后十来厘米，按一米六的人是 0.06 上下
pub const CAP: f32 = 0.06;
/// 网格里四周围住的透明小洞（脸上挖掉、另画嘴角、鼻子的那几块）比整块小这么多的，充气时当实心：不填的话泊松方程在洞边落回 0，
/// 脸上嘴边几个坑，天光的遮蔽在坑里一团灰
const HOLE_MAX: f32 = 0.05;
/// 合上几格宽以内的细缝（见 close_gaps）
const GAP: usize = 2;

pub(crate) struct Bulk {
    pub(crate) pages: Vec<Page>,
    /// 各网格各顶点的中面离画布多远（画布单位，朝着相机）
    pub(crate) lifts: Vec<Vec<f32>>,
    /// 画在别的网格上的花纹（见 DECAL_INSIDE）：形体图里不画，那里是底下那一层的表面
    pub(crate) decal: Vec<bool>,
}

pub(crate) struct Page {
    pub(crate) w: usize,
    pub(crate) h: usize,
    /// 每格 f、∂f/∂x、∂f/∂y（页的格为单位）、覆盖（0 或 1），半精度
    pub(crate) texels: Vec<[u16; 4]>,
}

impl Page {
    /// 双线性取 f 换成高度 h 与局部的半宽 R（页的格，见 gpu.wgsl 的 fs_shape）；没盖住的地方为 None
    fn height(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let mut f = 0.0;
        let mut g = [0.0; 2];
        let mut cover = 0.0;
        for (dx, dy, w) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            let (px, py) = (x0 as i64 + dx, y0 as i64 + dy);
            if px < 0 || py < 0 || px >= self.w as i64 || py >= self.h as i64 {
                continue;
            }
            let t = self.texels[py as usize * self.w + px as usize];
            f += half_to_f32(t[0]) * w;
            g[0] += half_to_f32(t[1]) * w;
            g[1] += half_to_f32(t[2]) * w;
            cover += half_to_f32(t[3]) * w;
        }
        let f = f.max(0.0);
        (cover >= 0.5).then(|| ((2.0 * f).sqrt(), (2.0 * f + g[0] * g[0] + g[1] * g[1]).sqrt()))
    }
}

/// 解 −∇²f = 1（mask 里），mask 外 f = 0
/// 合上细缝（先往外扩 GAP 格再往里收回来，只在网格的三角形里）：头发、衣褶里半透明的笔触（alpha 不到一半）把一块切成好几条，
/// 每条各自充气、在缝上落回 0，缝的两头坡度尖得像针，法线翻过去，受光时一个个黑点
fn close_gaps(mask: &mut [bool], inside: &[bool], w: usize, h: usize) {
    let pass = |src: &[bool], grow: bool| -> Vec<bool> {
        // 横着、竖着各取一遍 2·GAP+1 宽的最大（扩）或最小（收）；外框以外不算（收的时候当实的）
        let mut tmp = vec![false; w * h];
        let mut out = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (x.saturating_sub(GAP), (x + GAP).min(w - 1));
                let row = &src[y * w + a..=y * w + b];
                tmp[y * w + x] = if grow { row.iter().any(|&m| m) } else { row.iter().all(|&m| m) };
            }
        }
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (y.saturating_sub(GAP), (y + GAP).min(h - 1));
                let mut col = (a..=b).map(|yy| tmp[yy * w + x]);
                out[y * w + x] = if grow { col.any(|m| m) } else { col.all(|m| m) };
            }
        }
        out
    };
    let grown: Vec<bool> = pass(mask, true).iter().zip(inside).map(|(&g, &i)| g && i).collect();
    // 收的时候三角形外面当实的：不然网格的外沿也被收进去 GAP 格
    let solid: Vec<bool> = grown.iter().zip(inside).map(|(&g, &i)| g || !i).collect();
    let closed = pass(&solid, false);
    for (k, m) in mask.iter_mut().enumerate() {
        *m = *m || (closed[k] && inside[k]);
    }
}

/// 填上四周围住的小洞（见 HOLE_MAX）：从外框往里漫，漫不到的空格是洞，按连通块量大小
fn fill_holes(mask: &mut [bool], w: usize, h: usize) {
    let area = mask.iter().filter(|&&m| m).count();
    let mut seen = vec![false; w * h];
    let mut stack: Vec<usize> = Vec::new();
    for x in 0..w {
        stack.extend([x, (h - 1) * w + x]);
    }
    for y in 0..h {
        stack.extend([y * w, y * w + w - 1]);
    }
    let flood = |stack: &mut Vec<usize>, seen: &mut [bool], mask: &[bool], out: &mut Vec<usize>| {
        while let Some(i) = stack.pop() {
            if seen[i] || mask[i] {
                continue;
            }
            seen[i] = true;
            out.push(i);
            let (x, y) = (i % w, i / w);
            if x > 0 { stack.push(i - 1); }
            if x + 1 < w { stack.push(i + 1); }
            if y > 0 { stack.push(i - w); }
            if y + 1 < h { stack.push(i + w); }
        }
    };
    let mut outside = Vec::new();
    flood(&mut stack, &mut seen, mask, &mut outside);
    let mut hole = Vec::new();
    for i in 0..w * h {
        if seen[i] || mask[i] {
            continue;
        }
        hole.clear();
        stack.push(i);
        flood(&mut stack, &mut seen, mask, &mut hole);
        if hole.len() as f32 <= area as f32 * HOLE_MAX {
            for &k in &hole {
                mask[k] = true;
            }
        }
    }
}

fn solve(mask: &[bool], w: usize, h: usize) -> Vec<f32> {
    let mut f = vec![0.0_f32; w * h];
    if w.max(h) <= COARSEST {
        sweep(&mut f, mask, w, h, COARSE_SWEEPS);
        return f;
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut coarse = vec![false; cw * ch];
    for y in 0..ch {
        for x in 0..cw {
            // 四格里有两格在里面就算：细的发丝缩一半还留得住
            let n = [(0, 0), (1, 0), (0, 1), (1, 1)].iter().filter(|(dx, dy)| {
                let (px, py) = (x * 2 + dx, y * 2 + dy);
                px < w && py < h && mask[py * w + px]
            });
            coarse[y * cw + x] = n.count() >= 2;
        }
    }
    let fc = solve(&coarse, cw, ch);
    // 格子细一倍，同一个形状的解大四倍
    for y in 0..h {
        for x in 0..w {
            if mask[y * w + x] {
                let (cx, cy) = (((x as f32 + 0.5) * 0.5 - 0.5).max(0.0), ((y as f32 + 0.5) * 0.5 - 0.5).max(0.0));
                let (x0, y0) = (cx as usize, cy as usize);
                let (x1, y1) = ((x0 + 1).min(cw - 1), (y0 + 1).min(ch - 1));
                let (tx, ty) = (cx - x0 as f32, cy - y0 as f32);
                let v = (fc[y0 * cw + x0] * (1.0 - tx) + fc[y0 * cw + x1] * tx) * (1.0 - ty) + (fc[y1 * cw + x0] * (1.0 - tx) + fc[y1 * cw + x1] * tx) * ty;
                f[y * w + x] = v * 4.0;
            }
        }
    }
    sweep(&mut f, mask, w, h, FINE_SWEEPS);
    f
}

/// 红黑超松弛
fn sweep(f: &mut [f32], mask: &[bool], w: usize, h: usize, n: usize) {
    let omega = 2.0 / (1.0 + (std::f32::consts::PI / w.max(h) as f32).sin());
    let at = |f: &[f32], x: isize, y: isize| if x < 0 || y < 0 || x >= w as isize || y >= h as isize { 0.0 } else { f[y as usize * w + x as usize] };
    for _ in 0..n {
        for color in 0..2 {
            for y in 0..h {
                for x in ((y + color) % 2..w).step_by(2) {
                    let i = y * w + x;
                    if !mask[i] {
                        continue;
                    }
                    let (xi, yi) = (x as isize, y as isize);
                    let s = at(f, xi - 1, yi) + at(f, xi + 1, yi) + at(f, xi, yi - 1) + at(f, xi, yi + 1);
                    f[i] += omega * ((s + 1.0) * 0.25 - f[i]);
                }
            }
        }
    }
}

/// 三角形里的格子中心：(x, y, 三个重心坐标)
fn raster_triangle(p: [[f32; 2]; 3], w: usize, h: usize, mut each: impl FnMut(usize, usize, [f32; 3])) {
    let area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
    if area.abs() < 1e-9 {
        return;
    }
    let x0 = p.iter().map(|q| q[0]).fold(f32::MAX, f32::min).floor().max(0.0) as usize;
    let y0 = p.iter().map(|q| q[1]).fold(f32::MAX, f32::min).floor().max(0.0) as usize;
    let x1 = (p.iter().map(|q| q[0]).fold(f32::MIN, f32::max).ceil().max(0.0) as usize).min(w);
    let y1 = (p.iter().map(|q| q[1]).fold(f32::MIN, f32::max).ceil().max(0.0) as usize).min(h);
    for y in y0..y1 {
        for x in x0..x1 {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let e = |a: [f32; 2], b: [f32; 2]| ((b[0] - a[0]) * (cy - a[1]) - (cx - a[0]) * (b[1] - a[1])) / area;
            let l = [e(p[1], p[2]), e(p[2], p[0]), e(p[0], p[1])];
            if l.iter().all(|&v| v >= -1e-4) {
                each(x, y, l);
            }
        }
    }
}

/// 贴图的哪一级当作形体页
fn page_level(t: &Texture) -> (usize, usize, usize, &[u32]) {
    let mut levels = t.levels();
    let first = levels.next().expect("贴图至少一级");
    std::iter::once(first).chain(levels).find(|l| l.0.max(l.1) <= PAGE_MAX).unwrap_or(first)
}

impl Bulk {
    /// 烘焙：贴图要在内存里。rest 为静止姿势下各网格的顶点（画布坐标）与不透明度，seq 为绘制顺序，height 为人物的高度（画布单位）
    pub(crate) fn bake(rig: &Rig, textures: &[Texture], rest: &[(&[f32], f32)], seq: &[usize], bounds: [f32; 4], materials: &[Material]) -> Self {
        let mut pages: Vec<Page> = textures
            .iter()
            .map(|t| {
                let (w, h, _, _) = page_level(t);
                Page { w, h, texels: vec![[0; 4]; w * h] }
            })
            .collect();
        for d in &rig.drawables {
            if d.blend != Blend::Normal || d.texture >= textures.len() || d.points == 0 {
                continue;
            }
            let (pw, ph, stride, px) = page_level(&textures[d.texture]);
            let uv = |k: u16| -> [f32; 2] {
                let k = usize::from(k);
                [d.uvs.get(k * 2).copied().unwrap_or(0.0) * pw as f32, d.uvs.get(k * 2 + 1).copied().unwrap_or(0.0) * ph as f32]
            };
            let tris: Vec<[[f32; 2]; 3]> = d.indices.as_chunks::<3>().0.iter().filter(|t| t.iter().all(|&k| usize::from(k) < d.points)).map(|t| t.map(uv)).collect();
            if tris.is_empty() {
                continue;
            }
            // 外框多留一格（解方程的边界）
            let lo = |c: usize| tris.iter().flatten().map(|q| q[c]).fold(f32::MAX, f32::min).floor() as isize - 1;
            let hi = |c: usize| tris.iter().flatten().map(|q| q[c]).fold(f32::MIN, f32::max).ceil() as isize + 1;
            let (bx0, by0) = (lo(0).max(0) as usize, lo(1).max(0) as usize);
            let (bx1, by1) = ((hi(0).max(0) as usize).min(pw), (hi(1).max(0) as usize).min(ph));
            if bx1 <= bx0 || by1 <= by0 {
                continue;
            }
            let (bw, bh) = (bx1 - bx0, by1 - by0);
            let mut mask = vec![false; bw * bh];
            let mut inside = vec![false; bw * bh];
            for t in &tris {
                let local = t.map(|q| [q[0] - bx0 as f32, q[1] - by0 as f32]);
                raster_triangle(local, bw, bh, |x, y, _| {
                    inside[y * bw + x] = true;
                    if raster::alpha(px[(y + by0) * stride + x + bx0]) >= 128 {
                        mask[y * bw + x] = true;
                    }
                });
            }
            close_gaps(&mut mask, &inside, bw, bh);
            fill_holes(&mut mask, bw, bh);
            let f = solve(&mask, bw, bh);
            let page = &mut pages[d.texture];
            let at = |x: isize, y: isize| if x < 0 || y < 0 || x >= bw as isize || y >= bh as isize { 0.0 } else { f[y as usize * bw + x as usize] };
            for y in 0..bh {
                for x in 0..bw {
                    if !mask[y * bw + x] {
                        continue;
                    }
                    let (xi, yi) = (x as isize, y as isize);
                    let gx = (at(xi + 1, yi) - at(xi - 1, yi)) * 0.5;
                    let gy = (at(xi, yi + 1) - at(xi, yi - 1)) * 0.5;
                    page.texels[(y + by0) * pw + x + bx0] = [f32_to_half(f[y * bw + x]), f32_to_half(gx), f32_to_half(gy), f32_to_half(1.0)];
                }
            }
        }
        let (lifts, decal) = lift(rig, &pages, rest, seq, bounds, materials);
        Self { pages, lifts, decal }
    }
}

/// 深度图上 p 处身后的表面（DRAPE_RADIUS 的方块平均）：搭上去的面是顺的
fn drape(depth: &[f32], gw: usize, gh: usize, [x, y]: [f32; 2]) -> f32 {
    let (cx, cy) = (x.floor() as isize, y.floor() as isize);
    let (mut sum, mut n) = (0.0, 0.0);
    for yy in (cy - DRAPE_RADIUS).max(0)..(cy + DRAPE_RADIUS + 1).min(gh as isize) {
        for xx in (cx - DRAPE_RADIUS).max(0)..(cx + DRAPE_RADIUS + 1).min(gw as isize) {
            sum += depth[yy as usize * gw + xx as usize];
            n += 1.0;
        }
    }
    if n > 0.0 { sum / n } else { 0.0 }
}

/// 静止姿势里各顶点的中面深度：按绘制顺序一块块往一张深度图上放，每块搭在它身后已经放下的东西的表面上，深度图记下这一块的前表面。
/// 一块一个深度（重叠处的中位数）的话，充气的剖面到轮廓上落回这个深度：脸的下沿落到脖子后面去了，下巴被脖子挡光、遮蔽，
/// 一片黑。这里每个顶点取它身后（平均过的）表面与中位数里高的那个：下巴搭在脖子前面，悬空的发梢不会落回画布上
fn lift(rig: &Rig, pages: &[Page], rest: &[(&[f32], f32)], seq: &[usize], bounds: [f32; 4], materials: &[Material]) -> (Vec<Vec<f32>>, Vec<bool>) {
    // 材质（material.rs）：皮肤；画在皮肤上的花纹（皮肤、眼睛里的东西、光滑的）
    let skin = |i: usize| materials.get(i) == Some(&Material::Skin);
    let flat = |i: usize| materials.get(i).is_some_and(|m| m.flat_on_skin());
    let [x0, y0, x1, y1] = bounds;
    let s = LIFT_GRID / (x1 - x0).max(y1 - y0).max(1.0);
    let (gw, gh) = (((x1 - x0) * s).ceil().max(1.0) as usize, ((y1 - y0) * s).ceil().max(1.0) as usize);
    let cap = CAP * (y1 - y0).max(1.0);
    let mut depth = vec![0.0_f32; gw * gh];
    // 每格最前面的是哪个网格，与各网格盖了几格：找花纹画在谁身上
    let mut owner = vec![usize::MAX; gw * gh];
    let mut cells = vec![0_usize; rig.drawables.len()];
    let mut lifts: Vec<Vec<f32>> = rig.drawables.iter().map(|d| vec![0.0; d.points]).collect();
    let mut decal = vec![false; rig.drawables.len()];
    let mut under = Vec::new();
    // (格, 自己的半厚, 三角形, 重心坐标)
    let mut front: Vec<(usize, f32, usize, [f32; 3])> = Vec::new();
    let mut hosts: HashMap<usize, usize> = HashMap::new();
    for &i in seq {
        let d = &rig.drawables[i];
        let Some(&(verts, opacity)) = rest.get(i) else { continue };
        if d.blend != Blend::Normal || d.texture >= pages.len() || verts.len() < d.points * 2 {
            continue;
        }
        let page = &pages[d.texture];
        let (pw, ph) = (page.w as f32, page.h as f32);
        let grid = |k: usize| [(verts[k * 2] - x0) * s, (verts[k * 2 + 1] - y0) * s];
        let tris: Vec<[usize; 3]> = d.indices.as_chunks::<3>().0.iter().filter(|t| t.iter().all(|&k| usize::from(k) < d.points)).map(|t| t.map(usize::from)).collect();
        under.clear();
        front.clear();
        for (n, t) in tris.iter().enumerate() {
            let p = t.map(grid);
            let q = t.map(|k| [d.uvs.get(k * 2).copied().unwrap_or(0.0) * pw, d.uvs.get(k * 2 + 1).copied().unwrap_or(0.0) * ph]);
            // 页的一格在画布上多大（这个三角形里按面积比）
            let area = |a: [[f32; 2]; 3]| ((a[1][0] - a[0][0]) * (a[2][1] - a[0][1]) - (a[2][0] - a[0][0]) * (a[1][1] - a[0][1])).abs();
            let scale = (area(p) / area(q).max(1e-9)).sqrt() / s;
            raster_triangle(p, gw, gh, |x, y, l| {
                let u = q[0][0] * l[0] + q[1][0] * l[1] + q[2][0] * l[2];
                let v = q[0][1] * l[0] + q[1][1] * l[1] + q[2][1] * l[2];
                if let Some((h, r)) = page.height(u, v) {
                    let r = r * scale;
                    let h = h * scale / (1.0 + r * r / (cap * cap)).sqrt();
                    let at = y * gw + x;
                    under.push(depth[at]);
                    front.push((at, h, n, l));
                }
            });
        }
        if under.is_empty() {
            // 静止姿势里缩成一条线、一个点的网格（闭着的嘴里张嘴才出现的那几块）：一格都没落下。中面照样搭在身后的表面上，
            // 不然张嘴时它在画布上（中面 0），在脸上凹下去一个坑，嘴角一团灰；皮肤、光滑的（嘴、眼睛里的东西）当花纹
            for (k, out) in lifts[i].iter_mut().enumerate() {
                *out = drape(&depth, gw, gh, grid(k));
            }
            decal[i] = flat(i);
            continue;
        }
        let mut median = 0.0;
        let mut over: Vec<f32> = under.iter().copied().filter(|&z| z > 0.0).collect();
        if over.len() as f32 >= under.len() as f32 * MIN_OVERLAP {
            over.sort_by(f32::total_cmp);
            median = over[over.len() / 2];
        }
        for (k, out) in lifts[i].iter_mut().enumerate() {
            *out = median.max(drape(&depth, gw, gh, grid(k)));
        }

        // 花纹：大部分落在同一个网格上、比它小得多，与它同一个部件或者被遮罩剪着
        hosts.clear();
        for &(at, ..) in &front {
            *hosts.entry(owner[at]).or_insert(0) += 1;
        }
        let (host, n) = hosts.iter().max_by_key(|e| *e.1).map_or((usize::MAX, 0), |(&h, &n)| (h, n));
        if host != usize::MAX
            && n as f32 >= front.len() as f32 * DECAL_INSIDE
            && front.len() as f32 <= cells[host] as f32 * DECAL_AREA
            && (rig.drawables[host].part == d.part || d.mask_set.is_some() || (skin(host) && flat(i)))
        {
            decal[i] = true;
            continue;
        }
        cells[i] = front.len();
        // 看不见的网格（别的表情、别的手势）也给一个深度，但不挡后面的
        if opacity > 0.5 {
            let l = &lifts[i];
            for &(at, h, n, b) in &front {
                let t = tris[n];
                depth[at] = depth[at].max(l[t[0]] * b[0] + l[t[1]] * b[1] + l[t[2]] * b[2] + h);
                owner[at] = i;
            }
        }
    }
    (lifts, decal)
}

pub(crate) fn f32_to_half(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let man = bits & 0x7f_ffff;
    if exp <= 0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7bff;
    }
    // 舍入到最近
    let h = (sign as u32) | ((exp as u32) << 10) | (man >> 13);
    (h + ((man >> 12) & 1)) as u16
}

fn half_to_f32(b: u16) -> f32 {
    let (s, e, m) = ((b >> 15) & 1, (b >> 10) & 31, b & 1023);
    let v = if e == 0 { f32::from(m) / 1024.0 * 2f32.powi(-14) } else { (1.0 + f32::from(m) / 1024.0) * 2f32.powi(i32::from(e) - 15) };
    if s == 1 { -v } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_profile_is_round() {
        // 宽 40 格的长条：f = x(w − x)/2，h = √(2f) 在中间是半宽
        let (w, h) = (60, 200);
        let mask: Vec<bool> = (0..h).flat_map(|_| (0..w).map(|x| (10..50).contains(&x))).collect();
        let f = solve(&mask, w, h);
        // 离散的解：第 9、50 格是边界，f(x) = (x − 9)(50 − x)/2
        let mid = f[100 * w + 30];
        assert!((mid - 210.0).abs() < 3.0, "长条中间 f = {mid}，应为 210");
        let edge = f[100 * w + 12];
        assert!((edge - 57.0).abs() < 2.0, "离边三格 f = {edge}，应为 57");
    }

    #[test]
    fn thin_translucent_strokes_and_small_holes_close() {
        // 40×40 的一块：中间一条竖的 1 格宽缝（半透明的笔触）从上通到下，右上一个 3×3 的洞，左下角三角形外面的一角不算网格
        let (w, h) = (40, 40);
        let inside: Vec<bool> = (0..w * h).map(|i| !(i % w < 8 && i / w > 32)).collect();
        let mut mask: Vec<bool> = (0..w * h).map(|i| inside[i] && i % w != 20 && !((28..31).contains(&(i % w)) && (8..11).contains(&(i / w)))).collect();
        close_gaps(&mut mask, &inside, w, h);
        fill_holes(&mut mask, w, h);
        // 缝合上了，洞填上了，网格外面的那一角还是空的，外沿没被收进去
        assert!((0..h).all(|y| mask[y * w + 20]), "缝没合上");
        assert!(mask[9 * w + 29], "洞没填上");
        assert!(!mask[36 * w + 3], "网格外面被填了");
        assert!(mask[0] && mask[w - 1] && mask[(h - 1) * w + w - 1], "外沿被收进去了");
    }

    #[test]
    fn big_holes_stay_open() {
        // 一个环：中间的洞比整块的 HOLE_MAX 大，是真的空（两只胳膊和身子围出来的那种）
        let (w, h) = (40, 40);
        let mut mask: Vec<bool> = (0..w * h).map(|i| !((10..30).contains(&(i % w)) && (10..30).contains(&(i / w)))).collect();
        fill_holes(&mut mask, w, h);
        assert!(!mask[20 * w + 20]);
    }

    #[test]
    fn half_round_trip() {
        for v in [0.0, 0.5, 1.0, 3.25, 200.0, 4096.0, -12.5] {
            assert!((half_to_f32(f32_to_half(v)) - v).abs() <= v.abs() * 1e-3, "{v}");
        }
    }
}

