//! 玻璃的光学（CPU 上的一份）：菲涅尔（s、p 分开）、斯涅尔、柯西色散（真实的阿贝数）、光谱分段与画面反射率的分段。
//! glass.wgsl 里的同名函数照这里写，按这里算好的表、矩阵交给显卡。
//!
//! 测试拿教科书上的闭式解对它（平板的 Stokes 级数与横移、棱镜的偏向角与最小偏向角）：白炉测试只查能量守恒、
//! 互易性只查两条代码路径一致，一条守恒但写错了的定律（错的斯涅尔、s/p 先平均再串联）两样都查不出来。
//!
//! 光谱只分一次段（BANDS 段，见 EDGES_NM），两种分辨率各管一件事：
//!
//! - 材料与光照（画面的反射率、照度、吸收、菲涅尔）在光谱上是平缓的，每段一个数；
//! - 色散的位移随波长变得快，每段再切成 SUBS 个子窗口（按折射率等分，位移也就等分），每个子窗口自己的颜色。
//!
//! 平的光谱加起来正好是白：段与子窗口的颜色按通道归一，没被照出颜色、没被色散错开的地方逐位还原

// 新的光照模型接进 glass.rs 之前，这里大半只有测试在用
#![cfg_attr(not(test), allow(dead_code))]

pub(crate) type V3 = [f64; 3];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn axpy(k: f64, a: V3, b: V3) -> V3 {
    [k * a[0] + b[0], k * a[1] + b[1], k * a[2] + b[2]]
}

fn scale(k: f64, a: V3) -> V3 {
    [k * a[0], k * a[1], k * a[2]]
}

/// 射到界面上，入射角的余弦 ci，折射率比 eta（对面 / 这边）：s、p 两个偏振各自的反射率（能量）。超过临界角时都是 1
pub(crate) fn fresnel_sp(ci: f64, eta: f64) -> (f64, f64) {
    let c = ci.clamp(0.0, 1.0);
    let st2 = (1.0 - c * c) / (eta * eta);
    if st2 >= 1.0 {
        return (1.0, 1.0);
    }
    let ct = (1.0 - st2).sqrt();
    let rs = (c - eta * ct) / (c + eta * ct);
    let rp = (eta * c - ct) / (eta * c + ct);
    (rs * rs, rp * rp)
}

/// 非偏振光的反射率：只对单个界面成立。几个界面串起来时 s、p 要各走各的（见 slab_transmittance）
pub(crate) fn fresnel(ci: f64, eta: f64) -> f64 {
    let (s, p) = fresnel_sp(ci, eta);
    0.5 * (s + p)
}

/// 单位方向 d 射到单位法线 n（朝着 d 来的那一侧）的界面，折射率比 eta：折射后的单位方向；全反射时 None
pub(crate) fn refract(d: V3, n: V3, eta: f64) -> Option<V3> {
    let c = -dot(d, n);
    let k = 1.0 / eta;
    let st2 = k * k * (1.0 - c * c);
    if st2 > 1.0 {
        return None;
    }
    Some(axpy(k * c - (1.0 - st2).sqrt(), n, scale(k, d)))
}

/// 单位方向 d 在法线 n 上的镜面反射
pub(crate) fn reflect(d: V3, n: V3) -> V3 {
    axpy(-2.0 * dot(d, n), n, d)
}

/// 一块无吸收的平板（折射率 n，两面平行），光从空气以入射角 theta 射进去：在两个面之间来回反射的光非相干地全部加起来，
/// 每个偏振 T = (1 − R)²/(1 − R²) = (1 − R)/(1 + R)（Stokes），再对两个偏振平均。
/// 先平均出一个 R 再代进去是错的：斜射时 s、p 的 R 差得远，(1 − R)/(1 + R) 又不是线性的
pub(crate) fn slab_transmittance(theta: f64, n: f64) -> f64 {
    let (rs, rp) = fresnel_sp(theta.cos(), n);
    0.5 * ((1.0 - rs) / (1.0 + rs) + (1.0 - rp) / (1.0 + rp))
}

/// 光以入射角 theta 穿过厚 t 的平板，出来时与原来的光线平行，侧向错开的距离（垂直于光线量）
pub(crate) fn lateral_shift(theta: f64, n: f64, t: f64) -> f64 {
    let s = theta.sin();
    t * s * (1.0 - theta.cos() / (n * n - s * s).sqrt())
}

/// 顶角 apex 的棱镜，光以入射角 theta1 从第一个面射进去：从第二个面出来时总共偏了多少（弧度）；第二个面上全反射时 None
pub(crate) fn prism_deviation(apex: f64, n: f64, theta1: f64) -> Option<f64> {
    let t2 = (theta1.sin() / n).asin();
    let t3 = apex - t2;
    let s4 = n * t3.sin();
    (s4.abs() <= 1.0).then(|| theta1 + s4.asin() - apex)
}

/// 柯西色散 n(λ) = a + b/λ²（λ 以微米计）：过 d 线（587.6nm）的折射率 n_d，n_F − n_C = (n_d − 1)/阿贝数（真实的阿贝数，不放大）
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cauchy {
    pub(crate) a: f64,
    pub(crate) b: f64,
}

pub(crate) const LAMBDA_D: f64 = 0.5876;
pub(crate) const LAMBDA_F: f64 = 0.4861;
pub(crate) const LAMBDA_C: f64 = 0.6563;
/// 光谱的两端（微米）
pub(crate) const LAMBDA_RED: f64 = 0.7;
pub(crate) const LAMBDA_BLUE: f64 = 0.4;

impl Cauchy {
    pub(crate) fn new(n_d: f64, abbe: f64) -> Self {
        let b = (n_d - 1.0) / abbe.max(1.0) / (1.0 / (LAMBDA_F * LAMBDA_F) - 1.0 / (LAMBDA_C * LAMBDA_C));
        Self { a: n_d - b / (LAMBDA_D * LAMBDA_D), b }
    }

    pub(crate) fn at(self, lambda: f64) -> f64 {
        self.a + self.b / (lambda * lambda)
    }

    /// 光谱位置 f（0 为 700nm，1 为 400nm；与 1/λ² 成线性，所以折射率对 f 也是线性的）处的折射率
    pub(crate) fn at_f(self, f: f64) -> f64 {
        self.at(lambda_at(f))
    }
}

/// 光谱位置 f 处的波长（微米）
pub(crate) fn lambda_at(f: f64) -> f64 {
    let (red, blue) = (1.0 / (LAMBDA_RED * LAMBDA_RED), 1.0 / (LAMBDA_BLUE * LAMBDA_BLUE));
    1.0 / (red + f * (blue - red)).sqrt()
}

/// CIE 1931 配色函数（Wyman、Sloan、Shirley 2013 的分段高斯拟合，与 CIE 的表差 1% 以内）在 nm 处换到线性 sRGB（D65）。
/// 负的分量留着：那正是单色光超出 sRGB 色域的部分，积分时与正的抵消
pub(crate) fn cmf_rgb(nm: f64) -> V3 {
    // (振幅, 中心 nm, 左半边的 σ, 右半边的 σ)
    type Lobe = (f64, f64, f64, f64);
    const X: [Lobe; 3] = [(1.056, 599.8, 37.9, 31.0), (0.362, 442.0, 16.0, 26.7), (-0.065, 501.1, 20.4, 26.2)];
    const Y: [Lobe; 2] = [(0.821, 568.8, 46.9, 40.5), (0.286, 530.9, 16.3, 31.1)];
    const Z: [Lobe; 2] = [(1.217, 437.0, 11.8, 36.0), (0.681, 459.0, 26.0, 13.8)];
    let lobes = |ls: &[Lobe]| -> f64 { ls.iter().map(|&(a, mu, lo, hi)| a * (-0.5 * ((nm - mu) / if nm < mu { lo } else { hi }).powi(2)).exp()).sum() };
    let (x, y, z) = (lobes(&X), lobes(&Y), lobes(&Z));
    [3.2406 * x - 1.5372 * y - 0.4986 * z, -0.9689 * x + 1.8758 * y + 0.0415 * z, 0.0557 * x - 0.2040 * y + 1.0570 * z]
}

/// 配色函数（线性 sRGB）在光谱位置 [f0, f1] 上对波长的积分（等能光谱），0.1nm 一步
fn cmf_between(f0: f64, f1: f64) -> V3 {
    let (hi, lo) = (lambda_at(f0) * 1e3, lambda_at(f1) * 1e3);
    let steps = ((hi - lo) / 0.1).ceil().max(1.0) as usize;
    let h = (hi - lo) / steps as f64;
    (0..steps).fold([0.0; 3], |acc, i| axpy(h, cmf_rgb(hi - (i as f64 + 0.5) * h), acc))
}

/// 光谱分几段（材料、光照每段一个数：正好是一张 Rgba16Float 的四个通道）
pub(crate) const BANDS: usize = 4;
/// 每段切成几个子窗口（色散的位移）
pub(crate) const SUBS: usize = 3;
/// 段与段的分界（nm，从红端数起依次是 590、565、490）：红 590–700、黄 565–590、绿 490–565、蓝 400–490。
/// 是在 440–680nm 上每 5nm 一格搜出来的：整个 sRGB 立方体（连同纯的原色）都能分成每段在 [0, 1] 里的反射率，
/// 满足这一条的分法里颜色矩阵的最小奇异值最大（0.82，分得最开、对舍入最不敏感）。
/// 按亮度四等分不行：三段挤在绿里，橙、紫这类中等饱和的颜色就分出负的反射率
const EDGES_NM: [f64; BANDS - 1] = [590.0, 565.0, 490.0];

/// 光谱的分段：各段的边界（光谱位置 f）、各段与各子窗口的颜色（线性 sRGB，按通道归一：全部加起来每个通道正好是 1）
#[derive(Clone, Debug)]
pub(crate) struct Bands {
    pub(crate) edges: [f64; BANDS + 1],
    /// colors[b][c]：第 b 段在通道 c 上占的份额
    pub(crate) colors: [V3; BANDS],
    /// subs[b·SUBS + k]：第 b 段第 k 个子窗口（从红端数起）的颜色
    pub(crate) subs: [V3; BANDS * SUBS],
}

impl Bands {
    pub(crate) fn new() -> Self {
        let f_of = |nm: f64| {
            let (red, blue) = (1.0 / (LAMBDA_RED * LAMBDA_RED), 1.0 / (LAMBDA_BLUE * LAMBDA_BLUE));
            (1e6 / (nm * nm) - red) / (blue - red)
        };
        let mut edges = [0.0; BANDS + 1];
        for (e, &nm) in edges[1..BANDS].iter_mut().zip(&EDGES_NM) {
            *e = f_of(nm);
        }
        edges[BANDS] = 1.0;
        // 子窗口各积一次，段是它的子窗口之和、总量是全部之和：加起来按位精确等于 1，不受积分步长的舍入影响
        let raw: [V3; BANDS * SUBS] = std::array::from_fn(|i| {
            let (b, k) = (i / SUBS, i % SUBS);
            let w = (edges[b + 1] - edges[b]) / SUBS as f64;
            cmf_between(edges[b] + k as f64 * w, edges[b] + (k + 1) as f64 * w)
        });
        let total = raw.iter().fold([0.0; 3], |acc, &c| axpy(1.0, c, acc));
        let subs = raw.map(|c| [c[0] / total[0], c[1] / total[1], c[2] / total[2]]);
        let colors = std::array::from_fn(|b| (0..SUBS).fold([0.0; 3], |acc, k| axpy(1.0, subs[b * SUBS + k], acc)));
        Self { edges, colors, subs }
    }

    /// 线性 RGB 的反射率 ρ 分到各段：Σ_b ρ_b·colors[b] = ρ 精确成立（白光下逐位还原）。
    /// 满足它的解是一条直线 p + t·k（k 张成 3×4 颜色矩阵的零空间），p 取光谱上最平滑的那个（相邻两段之差的平方和最小）；
    /// 再在直线上把 t 挪进让每段都在 [0, 1] 里的区间（区间是空的——太饱和的原色——就取两头违反得一样多的中点，仍精确还原）。
    /// 零空间只有一维，夹的只是一个数，显卡上每个纹素几条指令，不要三维查找表
    pub(crate) fn split(&self, rho: V3) -> [f64; BANDS] {
        let p = self.smooth(rho);
        let k = self.null();
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        for b in 0..BANDS {
            if k[b].abs() < 1e-12 {
                continue;
            }
            let (a, z) = ((0.0 - p[b]) / k[b], (1.0 - p[b]) / k[b]);
            lo = lo.max(a.min(z));
            hi = hi.min(a.max(z));
        }
        let t = if lo <= hi { 0.0f64.clamp(lo, hi) } else { 0.5 * (lo + hi) };
        std::array::from_fn(|b| p[b] + t * k[b])
    }

    /// 最平滑的那个解 p = M·ρ（M 是 4×3 的常数矩阵，见 smooth_matrix）
    fn smooth(&self, rho: V3) -> [f64; BANDS] {
        let m = self.smooth_matrix();
        std::array::from_fn(|b| dot(m[b], rho))
    }

    /// 解 min ‖Dx‖² s.t. Cx = ρ（D 为相邻两段之差）的拉格朗日方程组 [DᵀD Cᵀ; C 0]，对 ρ 取三个单位向量得 M 的三列
    pub(crate) fn smooth_matrix(&self) -> [V3; BANDS] {
        const N: usize = BANDS + 3;
        let mut a = [[0.0f64; N]; N];
        for i in 0..BANDS - 1 {
            // (x_{i+1} − x_i)² 的黑塞
            a[i][i] += 1.0;
            a[i + 1][i + 1] += 1.0;
            a[i][i + 1] -= 1.0;
            a[i + 1][i] -= 1.0;
        }
        for (b, color) in self.colors.iter().enumerate() {
            for (c, &v) in color.iter().enumerate() {
                a[BANDS + c][b] = v;
                a[b][BANDS + c] = v;
            }
        }
        let mut m = [[0.0; 3]; BANDS];
        for c in 0..3 {
            let mut rhs = [0.0; N];
            rhs[BANDS + c] = 1.0;
            let x = solve(a, rhs);
            for (row, &v) in m.iter_mut().zip(&x) {
                row[c] = v;
            }
        }
        m
    }

    /// 3×4 颜色矩阵的零空间（单位长）：去掉第 i 列剩下的 3×3 行列式按符号交替排起来（四维的“叉积”）
    pub(crate) fn null(&self) -> [f64; BANDS] {
        let col = |b: usize| self.colors[b];
        let det3 = |a: V3, b: V3, c: V3| {
            a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0])
        };
        let k = [det3(col(1), col(2), col(3)), -det3(col(0), col(2), col(3)), det3(col(0), col(1), col(3)), -det3(col(0), col(1), col(2))];
        let l = k.iter().map(|v| v * v).sum::<f64>().sqrt();
        k.map(|v| v / l)
    }
}

/// 高斯消元（列主元）
fn solve<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> [f64; N] {
    for i in 0..N {
        let pivot = (i..N).max_by(|&x, &y| a[x][i].abs().total_cmp(&a[y][i].abs())).unwrap_or(i);
        a.swap(i, pivot);
        b.swap(i, pivot);
        let (head, tail) = a.split_at_mut(i + 1);
        let top = head[i];
        for (k, row) in tail.iter_mut().enumerate() {
            let f = row[i] / top[i];
            for (x, &t) in row[i..].iter_mut().zip(&top[i..]) {
                *x -= f * t;
            }
            b[i + 1 + k] -= f * b[i];
        }
    }
    let mut x = [0.0; N];
    for i in (0..N).rev() {
        let s: f64 = (i + 1..N).map(|c| a[i][c] * x[c]).sum();
        x[i] = (b[i] - s) / a[i][i];
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    /// 正入射 R = ((n − 1)/(n + 1))²；布儒斯特角 tanθ = n 处 p 偏振不反射；
    /// 从里面以折射角射到同一个面上反射率不变（Stokes 关系，s、p 各自成立）
    #[test]
    fn fresnel_matches_normal_incidence_brewster_and_stokes() {
        for n in [1.33f64, 1.5, 1.8, 2.4] {
            let r0 = ((n - 1.0) / (n + 1.0)).powi(2);
            assert!(close(fresnel(1.0, n), r0, 1e-12));
            let (_, rp) = fresnel_sp(n.atan().cos(), n);
            assert!(rp < 1e-20, "布儒斯特角 n = {n}: {rp}");
            for deg in [10.0f64, 35.0, 60.0, 80.0] {
                let t1 = deg.to_radians();
                let t2 = (t1.sin() / n).asin();
                let (s1, p1) = fresnel_sp(t1.cos(), n);
                let (s2, p2) = fresnel_sp(t2.cos(), 1.0 / n);
                assert!(close(s1, s2, 1e-12) && close(p1, p2, 1e-12), "n = {n}, {deg}°");
            }
        }
    }

    /// 斯涅尔 n₁sinθ₁ = n₂sinθ₂；从玻璃里超过临界角（asin(1/n)）时全反射
    #[test]
    fn refraction_obeys_snell_and_total_internal_reflection() {
        let n = [0.0, 0.0, 1.0];
        for eta in [1.33, 1.5, 2.4] {
            for deg in [0.0f64, 20.0, 50.0, 85.0] {
                let t = deg.to_radians();
                let d = [t.sin(), 0.0, -t.cos()];
                let r = refract(d, n, eta).expect("从光疏到光密不会全反射");
                assert!(close(r[0], t.sin() / eta, 1e-12) && close(dot(r, r), 1.0, 1e-12));
            }
            let crit = (1.0 / eta).asin();
            let inside = |a: f64| [a.sin(), 0.0, -a.cos()];
            assert!(refract(inside(crit - 1e-6), n, 1.0 / eta).is_some());
            assert!(refract(inside(crit + 1e-6), n, 1.0 / eta).is_none());
            assert!(fresnel(crit.cos() - 1e-9, 1.0 / eta) == 1.0);
        }
    }

    /// 平板：沿光路把每一次反射、透射的能量（两个面各按自己那一侧的菲涅尔，s、p 分开）逐项加起来，与 Stokes 的闭式解一致；
    /// 先把 s、p 平均成一个 R 再代进闭式解，斜射时差出可见的量
    #[test]
    fn slab_series_matches_stokes_and_averaging_first_is_wrong() {
        for n in [1.33, 1.5, 2.4] {
            for deg in [0.0f64, 30.0, 60.0, 75.0, 85.0] {
                let t1 = deg.to_radians();
                let t2 = (t1.sin() / n).asin();
                let series = |pick: fn((f64, f64)) -> f64| {
                    let (top, bottom) = (pick(fresnel_sp(t1.cos(), n)), pick(fresnel_sp(t2.cos(), 1.0 / n)));
                    let (mut inside, mut out) = (1.0 - top, 0.0);
                    for _ in 0..200 {
                        out += inside * (1.0 - bottom);
                        inside *= bottom * top;
                    }
                    out
                };
                let exact = 0.5 * (series(|r| r.0) + series(|r| r.1));
                assert!(close(slab_transmittance(t1, n), exact, 1e-12), "n = {n}, {deg}°");
                if deg >= 75.0 {
                    let r = fresnel(t1.cos(), n);
                    let averaged = (1.0 - r) / (1.0 + r);
                    assert!((averaged - exact).abs() > 4e-3, "n = {n}, {deg}°：{averaged} vs {exact}");
                }
            }
        }
    }

    /// 横移的闭式解与真的折射两次、量出射光线到入射光线的距离一致；出射方向与入射平行
    #[test]
    fn lateral_shift_matches_traced_slab() {
        let up = [0.0, 0.0, 1.0];
        for n in [1.33, 1.5, 2.4] {
            for deg in [5.0f64, 30.0, 60.0, 80.0] {
                let t1 = deg.to_radians();
                let t = 68.0;
                let d = [t1.sin(), 0.0, -t1.cos()];
                let inside = refract(d, up, n).unwrap();
                // 从顶面（z = 0）走到底面（z = −t）
                let hit = scale(t / -inside[2], inside);
                let out = refract(inside, up, 1.0 / n).unwrap();
                assert!(close(out[0], d[0], 1e-12) && close(out[2], d[2], 1e-12));
                // 底面上的点到原光线（过原点、方向 d）的距离
                let along = dot(hit, d);
                let off = axpy(-along, d, hit);
                assert!(close(dot(off, off).sqrt(), lateral_shift(t1, n, t), 1e-9), "n = {n}, {deg}°");
            }
        }
    }

    /// 棱镜：闭式的偏向角与沿两个面真的折射一致；偏向角的最小值满足 n = sin((A + δ_min)/2)/sin(A/2)
    #[test]
    fn prism_deviation_matches_trace_and_minimum_deviation() {
        let apex = 40f64.to_radians();
        // 第一个面的法线朝 −x 偏开 apex/2，第二个面朝 +x：光沿 +x 走
        let face = |s: f64| [s * -(0.5 * apex).cos(), (0.5 * apex).sin(), 0.0];
        for n in [1.5, 1.8] {
            let mut best = f64::MAX;
            for i in 0..=8000 {
                let t1 = (i as f64 / 8000.0) * 89f64.to_radians();
                let Some(dev) = prism_deviation(apex, n, t1) else { continue;
                };
                best = best.min(dev);
                if i % 1000 == 0 && i > 0 {
                    // 入射光与第一个面的法线（朝外，−face(1)）成 t1
                    let n1 = face(1.0);
                    let rot = |v: V3, a: f64| [v[0] * a.cos() - v[1] * a.sin(), v[0] * a.sin() + v[1] * a.cos(), 0.0];
                    let d = rot(scale(-1.0, n1), -t1);
                    let inside = refract(d, n1, n).unwrap();
                    let n2 = scale(-1.0, face(-1.0));
                    if let Some(out) = refract(inside, scale(-1.0, n2), 1.0 / n) {
                        let traced = dot(d, out).clamp(-1.0, 1.0).acos();
                        assert!(close(traced, dev, 1e-9), "n = {n}, θ₁ = {t1}: {traced} vs {dev}");
                    }
                }
            }
            let n_back = ((apex + best) / 2.0).sin() / (apex / 2.0).sin();
            assert!(close(n_back, n, 1e-6), "{n_back} vs {n}");
        }
    }

    /// 柯西：d 线上正好是 n_d，n_F − n_C = (n_d − 1)/阿贝数；光谱位置 f 与 1/λ² 成线性
    #[test]
    fn cauchy_reproduces_index_and_abbe_number() {
        for (n, v) in [(1.33, 56.0), (1.5168, 64.17), (2.4, 20.0)] {
            let c = Cauchy::new(n, v);
            assert!(close(c.at(LAMBDA_D), n, 1e-12));
            assert!(close(c.at(LAMBDA_F) - c.at(LAMBDA_C), (n - 1.0) / v, 1e-12));
            let mid = c.at_f(0.5);
            assert!(close(mid, 0.5 * (c.at_f(0.0) + c.at_f(1.0)), 1e-12));
        }
        assert!(close(lambda_at(0.0), LAMBDA_RED, 1e-12) && close(lambda_at(1.0), LAMBDA_BLUE, 1e-12));
    }

    /// 分段：边界从红到蓝单调；各段、各子窗口加起来每个通道正好是 1（平的光谱是白）；红端那段红多、蓝端那段蓝多
    #[test]
    fn bands_sum_to_white() {
        let b = Bands::new();
        assert!(b.edges.windows(2).all(|w| w[0] < w[1]) && b.edges[0] == 0.0 && b.edges[BANDS] == 1.0);
        for c in 0..3 {
            let s: f64 = b.colors.iter().map(|v| v[c]).sum();
            assert!(close(s, 1.0, 1e-12));
            for i in 0..BANDS {
                let s: f64 = (0..SUBS).map(|k| b.subs[i * SUBS + k][c]).sum();
                assert!(close(s, b.colors[i][c], 1e-12), "第 {i} 段的子窗口");
            }
        }
        assert!(b.colors[0][0] > b.colors[0][2] && b.colors[BANDS - 1][2] > b.colors[BANDS - 1][0]);
    }

    /// 反射率分段：任何颜色都精确还原；白、灰各段都一样（白光下逐位不变）；整个 sRGB 立方体（连同八个角）都分成 [0, 1] 里的反射率
    #[test]
    fn reflectance_split_reproduces_rgb_and_stays_physical() {
        let b = Bands::new();
        let back = |r: [f64; BANDS]| -> V3 { (0..BANDS).fold([0.0; 3], |acc, i| axpy(r[i], b.colors[i], acc)) };
        for g in [0.0, 0.18, 0.5, 1.0] {
            let r = b.split([g; 3]);
            assert!(r.iter().all(|&v| close(v, g, 1e-10)), "灰 {g}: {r:?}");
        }
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let corners = (0..8).map(|i| [(i & 1) as f64, ((i >> 1) & 1) as f64, ((i >> 2) & 1) as f64]);
        let mut worst = 0.0f64;
        for rho in corners.chain(std::iter::repeat_with(|| [rnd(), rnd(), rnd()]).take(20000)) {
            let r = b.split(rho);
            let c = back(r);
            for k in 0..3 {
                assert!(close(c[k], rho[k], 1e-12), "{rho:?} → {r:?} → {c:?}");
            }
            worst = worst.max(r.iter().map(|&v| (-v).max(v - 1.0)).fold(0.0, f64::max));
        }
        assert!(worst < 1e-9, "出了 [0, 1]：{worst}");
    }
}
