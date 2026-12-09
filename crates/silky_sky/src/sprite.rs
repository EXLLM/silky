//! 立绘按深度分层的形体（给 [`crate::ActorLight::update_layered`]，同 2D Rig 的 bulk.rs 一个思路）。
//!
//! 整个轮廓一起充气（actor_shape.wgsl）时，挡在身前的胳膊、垂在脸前的头发和身子是同一个高度场：胳膊和身子连成一块，
//! 投不出影子到身上，身子在胳膊两边也被拉成一道沟。这里拿 Depth Anything 估出的相对深度（silky_depth）只认“谁在前、谁在后”：
//!
//! 1. 深度跳变的地方切开，轮廓里分成几块；太小的、跟邻居几乎一样深的并回去；
//! 2. 从后往前，每块单独解泊松方程充气（与 actor_shape.wgsl 同一个方程、同一个压扁）。一块的范围往前面挡着它的那几块里伸一段
//!    （R_REACH）：身子在胳膊后面是接着的，只有自己露在外面的边才是轮廓（法线垂直视线）；
//! 3. 每块的中面搭在身后那几块的表面上（重叠处的平均高度，整块一个值：法线只来自它自己的充气，不带进身后的起伏）。
//!
//! 深度只用来排前后、切块，高度一律来自充气：模型给的深度在立绘上不准，量级更不可信。
//! 结果每格 r 前表面的高度、gb 坡度、a 这一层的厚度（来源像素），与 silky_rig 的 gpu.wgsl fs_shape 同一个约定

use std::collections::VecDeque;

/// 网格长边最多几格（与 actor.rs 的 SHAPE_MAX 一致）
const GRID_MAX: u32 = 256;
/// 部分覆盖的格被钉住的力度、宽的部件压扁（与 actor_shape.wgsl 的 KAPPA、SQUASH 一致）
const KAPPA: f32 = 32.0;
const SQUASH: f32 = 0.06;
/// 轮廓里的格：覆盖度过半
const SOLID: f32 = 0.5;
/// 深度跳变：隔四格（前后各两格）的深度差超过人物身上深度范围的这么多就切开
const EDGE: f32 = 0.12;
/// 两块交界两边（各 BAND 格以内）的平均深度差不到 EDGE 的这么多倍：本来就是一块，并回去
const MERGE: f32 = 0.5;
const BAND: usize = 3;
/// 比整个人物的这么多还小的块并给邻居
const MIN_AREA: f32 = 0.005;
/// 一块往挡着它的那几块里伸多远（网格高度的比例）：胳膊、发束的宽度上下
const R_REACH: f32 = 0.04;
/// 一块与身后重叠不到它自己的这么多时，当作没有搭在什么上面（中面在 0），与 bulk.rs 的 MIN_OVERLAP 一致
const MIN_OVERLAP: f32 = 0.1;
/// 坡度上限（与 actor.wgsl 的 MAX_SLOPE 一致）
const MAX_SLOPE: f32 = 40.0;
/// 最粗一层每边不超过这么多格，直接迭代
const COARSEST: usize = 16;
const COARSE_SWEEPS: usize = 400;
const FINE_SWEEPS: usize = 60;
/// 超松弛
const SOR: f32 = 1.8;

/// 分好层的形体
pub struct SpriteShape {
    pub width: u32,
    pub height: u32,
    /// 按行：r 前表面的高度、gb 坡度（高度沿 x、y 朝下）、a 这一层的厚度（来源像素）；人物外为 0
    pub texels: Vec<[f32; 4]>,
    /// 分出了几块（1 为没有分层：按原来的整体充气就好）
    pub layers: usize,
}

/// 立绘（不透明的那一块）的覆盖度 alpha（aw×ah，0..1）与同一块的深度 depth（dw×dh，0 最远、1 最近）
pub fn sprite_shape(alpha: &[f32], aw: u32, ah: u32, depth: &[f32], dw: u32, dh: u32) -> SpriteShape {
    let k = (GRID_MAX as f32 / aw.max(ah).max(1) as f32).min(1.0);
    let (w, h) = (((aw as f32 * k).round() as usize).max(8), ((ah as f32 * k).round() as usize).max(8));
    let g = Grid { w, h };
    let cover = g.close(&g.box_down(alpha, aw as usize, ah as usize));
    let d = g.bilinear(depth, dw as usize, dh as usize);
    let labels = g.segment(&cover, &d);
    let layers = labels.iter().filter_map(|l| *l).max().map_or(0, |m| m + 1);
    let cell = aw as f32 / w as f32;
    let texels = g.inflate(&cover, &labels, layers).into_iter().map(|[a, b, c, t]| [a * cell, b, c, t * cell]).collect();
    SpriteShape { width: w as u32, height: h as u32, texels, layers }
}

#[derive(Clone, Copy)]
struct Grid {
    w: usize,
    h: usize,
}

impl Grid {
    fn len(self) -> usize {
        self.w * self.h
    }

    /// 四邻（不出界的）
    fn around(self, i: usize) -> impl Iterator<Item = usize> {
        let (x, y) = (i % self.w, i / self.w);
        [(x > 0).then(|| i - 1), (x + 1 < self.w).then_some(i + 1), (y > 0).then(|| i - self.w), (y + 1 < self.h).then_some(i + self.w)].into_iter().flatten()
    }

    /// 来源按格做方块平均
    fn box_down(self, src: &[f32], sw: usize, sh: usize) -> Vec<f32> {
        let mut out = vec![0.0; self.len()];
        for y in 0..self.h {
            let (y0, y1) = (y * sh / self.h, ((y + 1) * sh / self.h).max(y * sh / self.h + 1).min(sh));
            for x in 0..self.w {
                let (x0, x1) = (x * sw / self.w, ((x + 1) * sw / self.w).max(x * sw / self.w + 1).min(sw));
                let mut sum = 0.0;
                for yy in y0..y1 {
                    sum += src[yy * sw + x0..yy * sw + x1].iter().sum::<f32>();
                }
                out[y * self.w + x] = sum / ((y1 - y0) * (x1 - x0)).max(1) as f32;
            }
        }
        out
    }

    /// 来源在每格中心的双线性取样
    fn bilinear(self, src: &[f32], sw: usize, sh: usize) -> Vec<f32> {
        let at = |x: usize, y: usize| src[y.min(sh - 1) * sw + x.min(sw - 1)];
        let mut out = vec![0.0; self.len()];
        for y in 0..self.h {
            let fy = ((y as f32 + 0.5) * sh as f32 / self.h as f32 - 0.5).max(0.0);
            for x in 0..self.w {
                let fx = ((x as f32 + 0.5) * sw as f32 / self.w as f32 - 0.5).max(0.0);
                let (x0, y0) = (fx as usize, fy as usize);
                let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
                let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
                let bottom = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
                out[y * self.w + x] = top * (1.0 - ty) + bottom * ty;
            }
        }
        out
    }

    /// 覆盖度的闭运算（同 actor_shape.wgsl 的 fs_dilate、fs_erode：半径两格的圆）：两格以内的透明细缝填上
    fn close(self, c: &[f32]) -> Vec<f32> {
        let disc = |c: &[f32], grow: bool| {
            let mut out = vec![0.0; self.len()];
            for y in 0..self.h as isize {
                for x in 0..self.w as isize {
                    let mut v: f32 = if grow { 0.0 } else { 1.0 };
                    for dy in -2..=2_isize {
                        for dx in -2..=2_isize {
                            if dx * dx + dy * dy > 5 {
                                continue;
                            }
                            let (xx, yy) = (x + dx, y + dy);
                            let s = if xx < 0 || yy < 0 || xx >= self.w as isize || yy >= self.h as isize { 0.0 } else { c[yy as usize * self.w + xx as usize] };
                            v = if grow { v.max(s) } else { v.min(s) };
                        }
                    }
                    out[y as usize * self.w + x as usize] = v;
                }
            }
            out
        };
        disc(&disc(c, true), false)
    }

    /// 切块：每格属于第几块（远的在前），人物外为 None
    fn segment(self, cover: &[f32], d: &[f32]) -> Vec<Option<usize>> {
        let n = self.len();
        let solid: Vec<bool> = cover.iter().map(|&c| c > SOLID).collect();
        let area = solid.iter().filter(|&&s| s).count();
        let mut labels: Vec<Option<usize>> = vec![None; n];
        if area == 0 {
            return labels;
        }
        let mut inside: Vec<f32> = (0..n).filter(|&i| solid[i]).map(|i| d[i]).collect();
        inside.sort_by(f32::total_cmp);
        let spread = inside[area * 95 / 100] - inside[area * 5 / 100];
        let all = |labels: &mut Vec<Option<usize>>| {
            for i in 0..n {
                labels[i] = (cover[i] > 0.0).then_some(0);
            }
        };
        if spread < 1e-3 {
            all(&mut labels);
            return labels;
        }
        // 深度跳变的格：前后各两格（都在轮廓里）的深度差
        let step = |i: usize, dx: isize, dy: isize| -> Option<usize> {
            let (x, y) = ((i % self.w) as isize + dx, (i / self.w) as isize + dy);
            (x >= 0 && y >= 0 && x < self.w as isize && y < self.h as isize).then(|| y as usize * self.w + x as usize).filter(|&j| solid[j])
        };
        let edge: Vec<bool> = (0..n)
            .map(|i| {
                solid[i]
                    && [(1, 0), (0, 1)].iter().any(|&(dx, dy)| match (step(i, -2 * dx, -2 * dy), step(i, 2 * dx, 2 * dy)) {
                        (Some(a), Some(b)) => (d[a] - d[b]).abs() > EDGE * spread,
                        _ => false,
                    })
            })
            .collect();
        // 不跨过跳变的连通块
        let mut count = 0;
        for start in 0..n {
            if !solid[start] || edge[start] || labels[start].is_some() {
                continue;
            }
            labels[start] = Some(count);
            let mut queue = VecDeque::from([start]);
            while let Some(i) = queue.pop_front() {
                for j in self.around(i) {
                    if solid[j] && !edge[j] && labels[j].is_none() {
                        labels[j] = Some(count);
                        queue.push_back(j);
                    }
                }
            }
            count += 1;
        }
        if count == 0 {
            all(&mut labels);
            return labels;
        }
        // 跳变上的格、轮廓外缘部分覆盖的格归给深度最接近的邻块（一圈圈往外长）
        self.grow(&mut labels, d, |i| cover[i] > 0.0);
        // 太小的并给交界最长的邻居：一轮里所有小块一起并（模型给的深度有噪声时碎块可能上百个），直到没有
        loop {
            count = compact(&mut labels, count);
            let stats = self.stats(&labels, d, count);
            let border = self.borders(&labels, count);
            let mut parent: Vec<usize> = (0..count).collect();
            let mut merged = false;
            for k in 0..count {
                if (stats[k].0 as f32) < MIN_AREA * area as f32 {
                    // 不挨着谁的小块（零散的一点）留着
                    if let Some(to) = (0..count).filter(|&b| border[k][b] > 0).max_by_key(|&b| border[k][b]) {
                        union(&mut parent, k, to);
                        merged = true;
                    }
                }
            }
            if !merged {
                break;
            }
            for l in labels.iter_mut().flatten() {
                *l = find(&mut parent, *l);
            }
        }
        // 交界两边深度差不多的并掉，一次并差得最少的那一对（剩下的块不多了）
        loop {
            count = compact(&mut labels, count);
            let border = self.borders(&labels, count);
            let near = self.band_depths(&labels, d, count);
            let mut best: Option<(f32, usize, usize)> = None;
            for a in 0..count {
                for b in a + 1..count {
                    let jump = (near[a][b] - near[b][a]).abs();
                    if border[a][b] > 0 && jump < MERGE * EDGE * spread && best.is_none_or(|(j, ..)| jump < j) {
                        best = Some((jump, b, a));
                    }
                }
            }
            let Some((_, from, to)) = best else { break };
            for l in labels.iter_mut().flatten() {
                if *l == from {
                    *l = to;
                }
            }
        }
        // 按平均深度从远到近重新编号
        let stats = self.stats(&labels, d, count);
        let mut order: Vec<usize> = (0..count).filter(|&k| stats[k].0 > 0).collect();
        order.sort_by(|&a, &b| stats[a].1.total_cmp(&stats[b].1));
        let mut rank = vec![0; count];
        for (r, &k) in order.iter().enumerate() {
            rank[k] = r;
        }
        for l in labels.iter_mut().flatten() {
            *l = rank[*l];
        }
        labels
    }

    /// 没有块的格（keep 为真的）归给相邻的块：一圈圈往外长，几块同时够到时取深度最接近的
    fn grow(self, labels: &mut [Option<usize>], d: &[f32], keep: impl Fn(usize) -> bool) {
        let mut front: Vec<usize> = (0..self.len()).filter(|&i| labels[i].is_none() && keep(i)).collect();
        while !front.is_empty() {
            let mut set = Vec::new();
            for &i in &front {
                let best = self.around(i).filter_map(|j| labels[j].map(|l| (l, (d[j] - d[i]).abs()))).min_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((l, _)) = best {
                    set.push((i, l));
                }
            }
            if set.is_empty() {
                break;
            }
            for &(i, l) in &set {
                labels[i] = Some(l);
            }
            front.retain(|&i| labels[i].is_none());
        }
    }

    /// 每块的格数与平均深度
    fn stats(self, labels: &[Option<usize>], d: &[f32], count: usize) -> Vec<(usize, f32)> {
        let mut s = vec![(0, 0.0); count];
        for (i, l) in labels.iter().enumerate() {
            if let Some(l) = l {
                s[*l].0 += 1;
                s[*l].1 += d[i];
            }
        }
        s.into_iter().map(|(n, sum)| (n, if n > 0 { sum / n as f32 } else { 0.0 })).collect()
    }

    /// border[a][b]：a、b 两块挨着的格对数
    fn borders(self, labels: &[Option<usize>], count: usize) -> Vec<Vec<usize>> {
        let mut border = vec![vec![0usize; count]; count];
        for i in 0..self.len() {
            let Some(a) = labels[i] else { continue };
            for j in self.around(i) {
                if let Some(b) = labels[j].filter(|&b| b != a) {
                    border[a][b] += 1;
                }
            }
        }
        border
    }

    /// near[a][b]：a 里离 b 不到 BAND 格的那些格的平均深度
    fn band_depths(self, labels: &[Option<usize>], d: &[f32], count: usize) -> Vec<Vec<f32>> {
        let mut sum = vec![vec![(0.0_f32, 0usize); count]; count];
        let mut seen = Vec::new();
        for i in 0..self.len() {
            let Some(a) = labels[i] else { continue };
            let (x, y) = ((i % self.w) as isize, (i / self.w) as isize);
            let r = BAND as isize;
            seen.clear();
            for dy in -r..=r {
                for dx in -r..=r {
                    let (xx, yy) = (x + dx, y + dy);
                    if xx < 0 || yy < 0 || xx >= self.w as isize || yy >= self.h as isize {
                        continue;
                    }
                    if let Some(b) = labels[yy as usize * self.w + xx as usize].filter(|&b| b != a && !seen.contains(&b)) {
                        seen.push(b);
                        sum[a][b].0 += d[i];
                        sum[a][b].1 += 1;
                    }
                }
            }
        }
        sum.into_iter().map(|row| row.into_iter().map(|(s, n)| if n > 0 { s / n as f32 } else { 0.0 }).collect()).collect()
    }

    /// 从后往前一块块充气、搭在身后的表面上。结果为网格的格：前表面高度、坡度、这一层的厚度
    fn inflate(self, cover: &[f32], labels: &[Option<usize>], layers: usize) -> Vec<[f32; 4]> {
        let n = self.len();
        let mut out = vec![[0.0; 4]; n];
        // 身后已经有的前表面（含被挡住的部分）
        let mut behind = vec![0.0_f32; n];
        let reach = (R_REACH * self.h as f32).ceil() as usize;
        let squash = SQUASH * self.h as f32;
        for k in 0..layers {
            // 这一块，连同往前面几块里伸进去 reach 格以内的部分
            let mut dist = vec![usize::MAX; n];
            let mut queue = VecDeque::new();
            for i in 0..n {
                if labels[i] == Some(k) {
                    dist[i] = 0;
                    queue.push_back(i);
                }
            }
            while let Some(i) = queue.pop_front() {
                if dist[i] >= reach {
                    continue;
                }
                for j in self.around(i) {
                    if dist[j] == usize::MAX && labels[j].is_some_and(|l| l > k) {
                        dist[j] = dist[i] + 1;
                        queue.push_back(j);
                    }
                }
            }
            let c: Vec<f32> = (0..n).map(|i| if dist[i] != usize::MAX { cover[i] } else { 0.0 }).collect();
            let f = solve(&c, self.w, self.h);
            // 压扁（同 actor_shape.wgsl 的 fs_finish）、高度
            let fx = |i: usize, dx: isize, dy: isize| {
                let (x, y) = ((i % self.w) as isize + dx, (i / self.w) as isize + dy);
                if x < 0 || y < 0 || x >= self.w as isize || y >= self.h as isize { 0.0 } else { f[y as usize * self.w + x as usize].max(0.0) }
            };
            let mut hk = vec![0.0_f32; n];
            let mut grad = vec![[0.0_f32; 2]; n];
            for i in 0..n {
                if c[i] <= 0.0 {
                    continue;
                }
                let g = [(fx(i, 1, 0) - fx(i, -1, 0)) * 0.5, (fx(i, 0, 1) - fx(i, 0, -1)) * 0.5];
                let fi = f[i].max(0.0);
                let s = 1.0 / (1.0 + (2.0 * fi + g[0] * g[0] + g[1] * g[1]) / (squash * squash));
                hk[i] = (2.0 * s * fi).sqrt();
                grad[i] = [s * g[0], s * g[1]];
            }
            // 中面：与身后重叠处的平均高度
            let (mut sum, mut over, mut cells) = (0.0, 0usize, 0usize);
            for i in 0..n {
                if c[i] > 0.0 {
                    cells += 1;
                    if behind[i] > 0.0 {
                        sum += behind[i];
                        over += 1;
                    }
                }
            }
            let lift = if over as f32 >= MIN_OVERLAP * cells as f32 && over > 0 { sum / over as f32 } else { 0.0 };
            for i in 0..n {
                if c[i] <= 0.0 {
                    continue;
                }
                let top = lift + hk[i];
                if labels[i] == Some(k) {
                    // 高度 h = √(2f')，坡度 ∇h = ∇f' / h：轮廓上法线垂直视线
                    let mut g = if hk[i] > 1e-4 { [grad[i][0] / hk[i], grad[i][1] / hk[i]] } else { [0.0; 2] };
                    let m = (g[0] * g[0] + g[1] * g[1]).sqrt();
                    if m > MAX_SLOPE {
                        g = [g[0] * MAX_SLOPE / m, g[1] * MAX_SLOPE / m];
                    }
                    out[i] = [top, g[0], g[1], 2.0 * hk[i]];
                }
                behind[i] = behind[i].max(top);
            }
        }
        out
    }
}

/// 把用到的块号挤成 0..m，返回 m
fn compact(labels: &mut [Option<usize>], count: usize) -> usize {
    let mut map = vec![usize::MAX; count];
    let mut m = 0;
    for l in labels.iter_mut().flatten() {
        if map[*l] == usize::MAX {
            map[*l] = m;
            m += 1;
        }
        *l = map[*l];
    }
    m
}

fn find(parent: &mut [usize], k: usize) -> usize {
    let mut r = k;
    while parent[r] != r {
        r = parent[r];
    }
    let mut k = k;
    while parent[k] != r {
        (parent[k], k) = (r, parent[k]);
    }
    r
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    if ra != rb {
        parent[ra] = rb;
    }
}

/// 覆盖度 c 里解 c·(−Δf − 1) + (1 − c)·κ·f = 0（同 actor_shape.wgsl），轮廓外 f = 0。粗一层（覆盖度四格平均再开方）的解放大了当初值，
/// 每层超松弛的 Gauss-Seidel
fn solve(c: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut f = vec![0.0; w * h];
    let sweeps = if w.max(h) <= COARSEST {
        COARSE_SWEEPS
    } else {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let at = |x: usize, y: usize| if x < w && y < h { c[y * w + x] } else { 0.0 };
        let coarse: Vec<f32> = (0..cw * ch).map(|i| ((at(i % cw * 2, i / cw * 2) + at(i % cw * 2 + 1, i / cw * 2) + at(i % cw * 2, i / cw * 2 + 1) + at(i % cw * 2 + 1, i / cw * 2 + 1)) * 0.25).sqrt()).collect();
        let fc = solve(&coarse, cw, ch);
        // 格心对格心的双线性放大；一格的边长减半，f 是长度的平方，乘 4
        for y in 0..h {
            let sy = ((y as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (ch - 1) as f32);
            for x in 0..w {
                if c[y * w + x] <= 0.0 {
                    continue;
                }
                let sx = ((x as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (cw - 1) as f32);
                let (x0, y0) = (sx as usize, sy as usize);
                let (x1, y1) = ((x0 + 1).min(cw - 1), (y0 + 1).min(ch - 1));
                let (tx, ty) = (sx - x0 as f32, sy - y0 as f32);
                let v = (fc[y0 * cw + x0] * (1.0 - tx) + fc[y0 * cw + x1] * tx) * (1.0 - ty) + (fc[y1 * cw + x0] * (1.0 - tx) + fc[y1 * cw + x1] * tx) * ty;
                f[y * w + x] = 4.0 * v;
            }
        }
        FINE_SWEEPS
    };
    for _ in 0..sweeps {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let ci = c[i];
                if ci <= 0.0 {
                    continue;
                }
                let mut s = 0.0;
                if x > 0 {
                    s += f[i - 1];
                }
                if x + 1 < w {
                    s += f[i + 1];
                }
                if y > 0 {
                    s += f[i - w];
                }
                if y + 1 < h {
                    s += f[i + w];
                }
                let next = (ci + ci * s) / (4.0 * ci + (1.0 - ci) * KAPPA);
                f[i] += SOR * (next - f[i]);
            }
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    /// w×h 的图，inside 里 alpha 为 1，深度按 depth 给
    fn image(w: u32, h: u32, inside: impl Fn(u32, u32) -> bool, depth: impl Fn(u32, u32) -> f32) -> (Vec<f32>, Vec<f32>) {
        let alpha = (0..w * h).map(|i| if inside(i % w, i / w) { 1.0 } else { 0.0 }).collect();
        let d = (0..w * h).map(|i| depth(i % w, i / w)).collect();
        (alpha, d)
    }

    #[test]
    fn poisson_strip_is_a_parabola() {
        // 宽 41 格的长条：离散的解 f_i = i·(42 − i)/2（i = 1..41，两边轮廓外的格为 0），中间 21·21/2 = 220.5
        let (w, h) = (60, 200);
        let c: Vec<f32> = (0..w * h).map(|i| if (10..51).contains(&(i % w)) && (5..195).contains(&(i / w)) { 1.0 } else { 0.0 }).collect();
        let f = solve(&c, w, h);
        let mid = f[100 * w + 30];
        assert!((mid - 220.5).abs() < 0.01 * 220.5, "长条中间 {mid}");
        assert!(f.iter().zip(&c).all(|(v, c)| *c > 0.0 || *v == 0.0), "轮廓外不为 0");
    }

    #[test]
    fn smooth_depth_stays_one_layer() {
        let (w, h) = (120, 200);
        let (alpha, d) = image(w, h, |x, y| (x as f32 - 60.0).powi(2) / 45.0_f32.powi(2) + (y as f32 - 100.0).powi(2) / 90.0_f32.powi(2) < 1.0, |x, y| {
            1.0 - ((x as f32 - 60.0) / 60.0).powi(2) * 0.2 - (y as f32 / 200.0) * 0.4
        });
        let s = sprite_shape(&alpha, w, h, &d, w, h);
        assert_eq!(s.layers, 1);
    }

    #[test]
    fn arm_in_front_is_its_own_layer() {
        // 身子：一个方块；胳膊：身子中间一条竖的，近得多
        let (w, h) = (160, 240);
        let body = |x: u32, y: u32| (20..140).contains(&x) && (20..220).contains(&y);
        let arm = |x: u32, y: u32| (70..90).contains(&x) && (40..200).contains(&y);
        let (alpha, flat) = image(w, h, body, |_, _| 0.5);
        let (_, d) = image(w, h, body, |x, y| if arm(x, y) { 0.9 } else { 0.5 });
        let one = sprite_shape(&alpha, w, h, &flat, w, h);
        let two = sprite_shape(&alpha, w, h, &d, w, h);
        assert_eq!(one.layers, 1);
        assert_eq!(two.layers, 2);
        let at = |s: &SpriteShape, x: usize, y: usize| s.texels[y * s.width as usize + x];
        // 胳膊比旁边的身子高、比身子薄
        let (arm_mid, beside) = (at(&two, 80, 120), at(&two, 60, 120));
        assert!(arm_mid[0] > beside[0] + 5.0, "胳膊 {arm_mid:?} 身子 {beside:?}");
        assert!(arm_mid[3] < beside[3], "胳膊该比身子薄：{arm_mid:?} {beside:?}");
        // 身子在胳膊后面是接着的：紧挨着胳膊的身子和不分层时差不多高（不被胳膊的边钉成一道沟）
        for x in [66, 93] {
            let (a, b) = (at(&two, x, 120)[0], at(&one, x, 120)[0]);
            assert!((a - b).abs() < 0.1 * b, "x = {x}：分层 {a}，整体 {b}");
        }
        // 胳膊自己的边是轮廓：坡度朝外、很陡
        assert!(at(&two, 70, 120)[1] > 1.0, "胳膊左边 {:?}", at(&two, 70, 120));
        assert!(at(&two, 89, 120)[1] < -1.0, "胳膊右边 {:?}", at(&two, 89, 120));
        assert!(two.texels.iter().enumerate().all(|(i, t)| body((i % w as usize) as u32, (i / w as usize) as u32) || t[3] == 0.0), "人物外有形体");
    }

    #[test]
    fn heights_are_in_source_pixels() {
        // 来源比网格大一倍：高度、厚度按来源像素
        let (w, h) = (240, 512);
        let body = |x: u32, y: u32| (40..200).contains(&x) && (40..470).contains(&y);
        let (alpha, d) = image(w, h, body, |_, _| 0.5);
        let s = sprite_shape(&alpha, w, h, &d, w, h);
        assert_eq!((s.width, s.height), (120, 256));
        let small = sprite_shape(&s_alpha_half(&alpha, w, h), w / 2, h / 2, &d, w, h);
        let (a, b) = (s.texels[128 * 120 + 60][0], small.texels[128 * 120 + 60][0]);
        assert!((a - 2.0 * b).abs() < 0.02 * a, "{a} 应为 {b} 的两倍");
    }

    fn s_alpha_half(alpha: &[f32], w: u32, h: u32) -> Vec<f32> {
        (0..(w / 2) * (h / 2)).map(|i| alpha[((i / (w / 2)) * 2 * w + (i % (w / 2)) * 2) as usize]).collect()
    }
}
