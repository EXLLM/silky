//! 雨滴的光学：彩虹（主虹、副虹、附属虹、亚历山大暗带、虹里面被照亮的雨幕）在 CPU 上算成一张表，交给显卡（optics.wgsl 的 rainbow）。
//!
//! 一滴水把光分成几支，每支按几何光学摊开：
//! - p = 0：在外面反射一次。一个镜面的球把光各向同性地反射出去，亮度 R/4π，雨幕的底色、亚历山大暗带里剩下的那点亮都是它；
//! - 进去在里面反射一次再出来是主虹（k = 1），两次是副虹（k = 2）。入射的环带按面积进来、按偏折角对入射角的导数摊到立体角上，
//!   s、p 两个偏振各按自己的菲涅尔系数串起来（透进去、反射 k 次、透出来）再平均，不是先平均再串（见 glass_optics 的平板测试）；
//! - 最小偏向角那里几何光学是无穷大。按 Airy 的理论，出射波前在那里是三次曲线，亮度是 Airy 函数的平方：亮的一侧一道道附属虹，
//!   暗的一侧指数地暗下去，离开虹远了它的平均正好是几何光学的亮度，两者按这个接起来（见 Bow::at）；
//! - 雨滴大小不一（对数上的正态分布，宽 SPREAD）：附属虹在大雨滴里挤得很密、被抹平，小雨滴的虹宽、发白（雾虹那样）；
//! - 太阳有半度大，按光盘卷积；颜色按 CIE 1931 配色函数在线性 sRGB 里加权，平的光谱加起来是白。
//!
//! 表里的单位：每单位几何截面、每球面度散射出去的比例（不含衍射：所有支在整个球面上积分加起来是 1）。
//! 横轴是离对日点的角，纵轴是雨滴的半径（对数等分）。Airy 理论对小雨滴不准，测试拿 Lorenz–Mie 的严格解对它

use std::f64::consts::PI;

/// 横轴：离对日点 0..BOW_ANGLE_MAX 度，BOW_ANGLES 格（格心）
pub(crate) const BOW_ANGLES: usize = 2304;
pub(crate) const BOW_ANGLE_MAX: f64 = 72.0;
/// 纵轴：雨滴半径（毫米）从 BOW_R_MIN 到 BOW_R_MAX，对数等分 BOW_ROWS 行（行心）
pub(crate) const BOW_ROWS: usize = 8;
pub(crate) const BOW_R_MIN: f64 = 0.03;
pub(crate) const BOW_R_MAX: f64 = 0.8;
/// 雨滴半径在对数上的标准差
const SPREAD: f64 = 0.12;
/// 一行里按大小取几个（±2.5 个标准差）
const SUBS: usize = 15;
/// 光谱：400..700nm 取几个
pub(crate) const WAVES: usize = 16;
/// 太阳的角半径（度）
pub(crate) const SUN_RADIUS: f64 = 0.2665;

/// 水在波长 nm 处的折射率（柯西公式，拟合 20°C 的 C、d、F、G' 线到 4e-4 以内）
pub(crate) fn water_index(nm: f64) -> f64 {
    1.3238 + 3073.0 / (nm * nm)
}

/// 入射角余弦 ci、折射率比 eta（对面 / 这边）：s、p 的反射率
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

/// CIE 1931 配色函数（Wyman、Sloan、Shirley 2013 的多瓣高斯拟合）换到线性 sRGB
pub(crate) fn cie_rgb(nm: f64) -> [f64; 3] {
    let g = |mu: f64, s1: f64, s2: f64| {
        let t = (nm - mu) / if nm < mu { s1 } else { s2 };
        (-0.5 * t * t).exp()
    };
    let x = 1.056 * g(599.8, 37.9, 31.0) + 0.362 * g(442.0, 16.0, 26.7) - 0.065 * g(501.1, 20.4, 26.2);
    let y = 0.821 * g(568.8, 46.9, 40.5) + 0.286 * g(530.9, 16.3, 31.1);
    let z = 1.217 * g(437.0, 11.8, 36.0) + 0.681 * g(459.0, 26.0, 13.8);
    [3.2406 * x - 1.5372 * y - 0.4986 * z, -0.9689 * x + 1.8758 * y + 0.0415 * z, 0.0557 * x - 0.2040 * y + 1.0570 * z]
}

// ———— Airy 函数 ————

/// Ai(z) 的平方的表（z 在 ±AI_SPAN 之间，步长 AI_STEP）与它的累积和（取一段的平均用）
struct Ai2 {
    v: Vec<f64>,
    sum: Vec<f64>,
}

const AI_SPAN: f64 = 8.0;
const AI_STEP: f64 = 1e-3;

/// Ai(z)：麦克劳林级数（|z| ≤ 8 时项最大到 400 来倍，f64 里还剩 1e-6 的相对精度）
fn airy_series(z: f64) -> f64 {
    const C1: f64 = 0.355_028_053_887_817_2;
    const C2: f64 = 0.258_819_403_792_806_8;
    let z3 = z * z * z;
    let (mut f, mut t) = (1.0, 1.0);
    let (mut g, mut s) = (z, z);
    for k in 1..200 {
        let k = k as f64;
        t *= z3 / ((3.0 * k - 1.0) * (3.0 * k));
        s *= z3 / ((3.0 * k) * (3.0 * k + 1.0));
        f += t;
        g += s;
        if t.abs() < 1e-18 * f.abs().max(1e-300) && s.abs() < 1e-18 * g.abs().max(1e-300) {
            break;
        }
    }
    C1 * f - C2 * g
}

impl Ai2 {
    fn new() -> Self {
        let n = (2.0 * AI_SPAN / AI_STEP).round() as usize + 1;
        let v: Vec<f64> = (0..n).map(|i| airy_series(-AI_SPAN + i as f64 * AI_STEP).powi(2)).collect();
        let mut sum = Vec::with_capacity(n);
        let mut acc = 0.0;
        for x in &v {
            sum.push(acc);
            acc += x * AI_STEP;
        }
        Self { v, sum }
    }

    /// 表里 z 处的累积和（线性插值）
    fn cumulative(&self, z: f64) -> f64 {
        let f = ((z + AI_SPAN) / AI_STEP).clamp(0.0, (self.v.len() - 1) as f64);
        let i = (f as usize).min(self.v.len() - 2);
        let t = f - i as f64;
        self.sum[i] + t * self.v[i] * AI_STEP + 0.5 * t * t * (self.v[i + 1] - self.v[i]) * AI_STEP
    }

    /// Ai² 在 z 处、对数半径上宽 bin 的一格里的平均：z ∝ r^(2/3)，一格在 z 上宽 |z|·2/3·bin。
    /// 远处（z < −8）用渐近式：Ai(−y)² ≈ (1 + sin 2φ)/(2π√y)，φ = ζ − 5/72ζ（展开的第一项修正），ζ = ⅔·y^{3/2} 正比于 r，
    /// 一格里 sin 2φ 的平均是 sin 2φ·sinc(ζ·bin)
    fn mean(&self, z: f64, bin: f64) -> f64 {
        if z > AI_SPAN {
            return 0.0;
        }
        if z >= -AI_SPAN {
            let w = z.abs() * (2.0 / 3.0) * bin;
            if w < 2.0 * AI_STEP {
                let f = (z + AI_SPAN) / AI_STEP;
                let i = (f as usize).min(self.v.len() - 2);
                let t = f - i as f64;
                return self.v[i] * (1.0 - t) + self.v[i + 1] * t;
            }
            return (self.cumulative(z + 0.5 * w) - self.cumulative(z - 0.5 * w)) / w;
        }
        let y = -z;
        let zeta = (2.0 / 3.0) * y * y.sqrt();
        let half = zeta * bin;
        let sinc = if half < 1e-6 { 1.0 } else { half.sin() / half };
        (1.0 + (2.0 * (zeta - 5.0 / (72.0 * zeta))).sin() * sinc) / (2.0 * PI * y.sqrt())
    }
}

// ———— 一道虹 ————

/// 在水滴里反射 k 次的那一支（k = 1 主虹、2 副虹），折射率 n
struct Bow {
    k: u32,
    n: f64,
    /// 最小偏向角处的入射角、离对日点的角
    ic: f64,
    rho_c: f64,
    /// 偏折角对入射角的二阶导数（取正）
    dii: f64,
    /// 虹那里 G(x)·√x 的极限（G 为几何光学的亮度，x 为往亮的一侧离开虹多远）
    g0: f64,
}

impl Bow {
    fn new(k: u32, n: f64) -> Self {
        let kk = f64::from(k);
        let ic = ((n * n - 1.0) / (kk * (kk + 2.0))).sqrt().acos();
        let mut b = Self { k, n, ic, rho_c: 0.0, dii: 0.0, g0: 0.0 };
        b.rho_c = b.rho(ic);
        let h = 1e-4;
        b.dii = ((b.rho(ic + h) - 2.0 * b.rho_c + b.rho(ic - h)) / (h * h)).abs();
        b.g0 = 2.0 * ic.sin() * ic.cos() * b.carry(ic) / (PI * b.rho_c.sin() * (2.0 * b.dii).sqrt());
        b
    }

    /// 入射角 i 的光出来时离对日点的角
    fn rho(&self, i: f64) -> f64 {
        let r = (i.sin() / self.n).asin();
        if self.k == 1 {
            4.0 * r - 2.0 * i
        } else {
            PI + 2.0 * i - 6.0 * r
        }
    }

    fn rho_slope(&self, i: f64) -> f64 {
        let r = (i.sin() / self.n).asin();
        let dr = i.cos() / (self.n * r.cos());
        if self.k == 1 {
            4.0 * dr - 2.0
        } else {
            2.0 - 6.0 * dr
        }
    }

    /// 透进去、反射 k 次、透出来剩下的比例（s、p 各算各的再平均）
    fn carry(&self, i: f64) -> f64 {
        let (s, p) = fresnel_sp(i.cos(), self.n);
        0.5 * ((1.0 - s) * (1.0 - s) * s.powi(self.k as i32) + (1.0 - p) * (1.0 - p) * p.powi(self.k as i32))
    }

    /// 往亮的一侧离开虹多远（弧度，暗的一侧为负）
    fn bright(&self, rho: f64) -> f64 {
        if self.k == 1 {
            self.rho_c - rho
        } else {
            rho - self.rho_c
        }
    }

    /// 几何光学：离对日点 rho 处每球面度的比例（两支入射角各自摊开，加起来）
    fn geometric(&self, rho: f64) -> f64 {
        let mut sum = 0.0;
        for (lo, hi) in [(0.0, self.ic), (self.ic, 0.5 * PI)] {
            let (a, b) = (self.rho(lo), self.rho(hi));
            if (rho - a) * (rho - b) > 0.0 {
                continue;
            }
            // 这一段上 rho(i) 单调：二分
            let (mut l, mut h) = (lo, hi);
            for _ in 0..60 {
                let m = 0.5 * (l + h);
                if (self.rho(m) - rho) * (a - rho) > 0.0 {
                    l = m;
                } else {
                    h = m;
                }
            }
            let i = 0.5 * (l + h);
            sum += i.sin() * i.cos() * self.carry(i) / (PI * rho.sin().max(1e-9) * self.rho_slope(i).abs().max(1e-9));
        }
        sum
    }

    /// G(x)·√x：几何光学的亮度乘离开虹的距离的平方根（虹那里有限，暗的一侧取虹上的值）
    fn smooth(&self, rho: f64) -> f64 {
        let x = self.bright(rho);
        if x < 1e-5 {
            self.g0
        } else {
            self.geometric(rho) * x.sqrt()
        }
    }

    /// Airy 的尺度：z = −K·x。K = k^(2/3)·(2a²cos²i_c / D'')^(1/3)，k = 2π/λ，a 为半径（与 λ 同单位）
    fn scale(&self, radius_over_wave: f64) -> f64 {
        let k = 2.0 * PI * radius_over_wave;
        (k * k * 2.0 * self.ic.cos().powi(2) / self.dii).cbrt()
    }

    /// 半径 / 波长为 a 的雨滴在 rho 处的亮度：几何光学 × Airy 的条纹（按平均为 1 归一）；smooth 为这一处的 G·√x（预先算好），
    /// bin 为这一个大小代表的对数半径的宽度
    fn at(&self, ai: &Ai2, rho: f64, smooth: f64, a: f64, bin: f64) -> f64 {
        let k = self.scale(a);
        smooth * 2.0 * PI * k.sqrt() * ai.mean(-k * self.bright(rho), bin)
    }
}

/// 离对日点 rho 处在外面反射一次的那一支
pub(crate) fn outer(n: f64, rho: f64) -> f64 {
    let (s, p) = fresnel_sp((0.5 * rho).cos(), n);
    0.5 * (s + p) / (4.0 * PI)
}

/// 单色、单一半径（毫米）的雨滴在一串角（离对日点，弧度）上的亮度（不含衍射，没有太阳光盘），测试与 Mie 对比用
#[cfg(test)]
fn mono(nm: f64, radius_mm: f64, angles: &[f64]) -> Vec<f64> {
    let ai = Ai2::new();
    let n = water_index(nm);
    let a = radius_mm * 1e6 / nm;
    let bows = [Bow::new(1, n), Bow::new(2, n)];
    angles.iter().map(|&rho| outer(n, rho) + bows.iter().map(|b| b.at(&ai, rho, b.smooth(rho), a, 0.0)).sum::<f64>()).collect()
}

/// 光谱色出了 sRGB 的色域：往同亮度的灰收到最小的通道正好为 0（a 为 1）
pub(crate) fn displayable(mut c: [f64; 3]) -> [f32; 4] {
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let lo = c[0].min(c[1]).min(c[2]);
    if lo < 0.0 && y > 0.0 {
        let k = y / (y - lo);
        c = c.map(|v| y + (v - y) * k);
    }
    [c[0].max(0.0) as f32, c[1].max(0.0) as f32, c[2].max(0.0) as f32, 1.0]
}

/// 整张表一共几行：彩虹的 BOW_ROWS 行，下面接着华的 CORONA_ROWS 行（corona.rs），再下面两行大气折射（refraction.rs，从 REFRACT_ROW0 起，换场景时重写）
pub(crate) const TABLE_ROWS: usize = BOW_ROWS + crate::corona::CORONA_ROWS + 2;
pub(crate) const REFRACT_ROW0: usize = BOW_ROWS + crate::corona::CORONA_ROWS;

/// 整张表按 Rgba16Float 的位（行优先），交给显卡，宽都是 BOW_ANGLES。大气折射先放没有大气的两行
pub(crate) fn rainbow_bits() -> Vec<u16> {
    let mut bits: Vec<u16> = rainbow_table().iter().chain(crate::corona::corona_table().iter()).flat_map(|c| c.map(|v| half::f16::from_f32(v).to_bits())).collect();
    bits.extend(crate::refraction::Bending::identity().bits());
    bits
}

/// 第 row 行的雨滴半径（毫米）
pub(crate) fn row_radius(row: usize) -> f64 {
    BOW_R_MIN * (BOW_R_MAX / BOW_R_MIN).powf(row as f64 / (BOW_ROWS - 1) as f64)
}

/// 整张表：BOW_ROWS 行 × BOW_ANGLES 列，线性 sRGB（a 为 1），行优先
pub(crate) fn rainbow_table() -> Vec<[f32; 4]> {
    let ai = Ai2::new();
    let step = BOW_ANGLE_MAX.to_radians() / BOW_ANGLES as f64;
    let angles: Vec<f64> = (0..BOW_ANGLES).map(|j| (j as f64 + 0.5) * step).collect();
    let waves: Vec<(f64, [f64; 3])> = (0..WAVES).map(|w| {
        let nm = 400.0 + 300.0 * (w as f64 + 0.5) / WAVES as f64;
        (nm, cie_rgb(nm))
    }).collect();
    let mut norm = [0.0; 3];
    for (_, c) in &waves {
        for ch in 0..3 {
            norm[ch] += c[ch];
        }
    }
    // 一行里的各个大小：对数上等距，权重 = 正态分布 × 截面（r²）
    let bin = 5.0 * SPREAD / (SUBS - 1) as f64;
    let subs: Vec<(f64, f64)> = (0..SUBS).map(|s| {
        let t = -2.5 + 5.0 * s as f64 / (SUBS - 1) as f64;
        let ln = t * SPREAD;
        (ln.exp(), (-0.5 * t * t).exp() * (2.0 * ln).exp())
    }).collect();
    let total: f64 = subs.iter().map(|s| s.1).sum();
    // 每个波长的几何光学部分与半径无关，先算好
    let per_wave: Vec<(f64, [Bow; 2], Vec<[f64; 2]>)> = waves.iter().map(|&(nm, _)| {
        let n = water_index(nm);
        let bows = [Bow::new(1, n), Bow::new(2, n)];
        let smooth = angles.iter().map(|&rho| [bows[0].smooth(rho), bows[1].smooth(rho)]).collect();
        (n, bows, smooth)
    }).collect();
    let mut table = vec![[0.0f32; 4]; BOW_ROWS * BOW_ANGLES];
    for row in 0..BOW_ROWS {
        let radius = row_radius(row);
        let mut rgb = vec![[0.0f64; 3]; BOW_ANGLES];
        for (&(nm, c), (n, bows, smooth)) in waves.iter().zip(&per_wave) {
            let n = *n;
            for (j, &rho) in angles.iter().enumerate() {
                let mut v = outer(n, rho);
                for &(k, w) in &subs {
                    let a = radius * k * 1e6 / nm;
                    v += w / total * (bows[0].at(&ai, rho, smooth[j][0], a, bin) + bows[1].at(&ai, rho, smooth[j][1], a, bin));
                }
                for ch in 0..3 {
                    rgb[j][ch] += v * c[ch] / norm[ch];
                }
            }
        }
        // 太阳光盘：均匀圆盘投到一维上是半圆
        let reach = (SUN_RADIUS.to_radians() / step).ceil() as isize;
        let kernel: Vec<f64> = (-reach..=reach).map(|t| (1.0 - (t as f64 * step / SUN_RADIUS.to_radians()).powi(2)).max(0.0).sqrt()).collect();
        let ksum: f64 = kernel.iter().sum();
        for j in 0..BOW_ANGLES {
            let mut c = [0.0; 3];
            for (t, w) in kernel.iter().enumerate() {
                let at = (j as isize + t as isize - reach).clamp(0, BOW_ANGLES as isize - 1) as usize;
                for ch in 0..3 {
                    c[ch] += rgb[at][ch] * w / ksum;
                }
            }
            table[row * BOW_ANGLES + j] = displayable(c);
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mie::mie;

    /// 极大值（在前后 reach 个点里最大）的位置与值，从大角往小角排
    fn maxima(v: &[f64], angles: &[f64], reach: usize) -> Vec<(f64, f64)> {
        let mut m: Vec<(f64, f64)> = (reach..v.len() - reach).filter(|&i| v[i - reach..=i + reach].iter().all(|&x| x <= v[i])).map(|i| (angles[i], v[i])).collect();
        m.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        m
    }

    /// 几个半径（±5%）的平均：抹掉 Mie 里外面反射与虹之间干涉的细纹（相位正比于半径，跨过上百个周期）。两边按同样的半径平均
    const AROUND: [f64; 21] = [-0.05, -0.045, -0.04, -0.035, -0.03, -0.025, -0.02, -0.015, -0.01, -0.005, 0.0, 0.005, 0.01, 0.015, 0.02, 0.025, 0.03, 0.035, 0.04, 0.045, 0.05];

    fn mie_mean(nm: f64, radius_mm: f64, angles: &[f64]) -> Vec<f64> {
        let m = water_index(nm);
        let mut out = vec![0.0; angles.len()];
        for k in AROUND {
            let x = 2.0 * PI * radius_mm * (1.0 + k) * 1e6 / nm;
            for (o, v) in out.iter_mut().zip(mie(x, m, angles)) {
                *o += v / AROUND.len() as f64;
            }
        }
        out
    }

    fn airy_mean(nm: f64, radius_mm: f64, angles: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0; angles.len()];
        for k in AROUND {
            for (o, v) in out.iter_mut().zip(mono(nm, radius_mm * (1.0 + k), angles)) {
                *o += v / AROUND.len() as f64;
            }
        }
        out
    }

    #[test]
    fn airy_matches_tabulated_values() {
        // Abramowitz & Stegun 表 10.11
        for (z, v) in [(0.0, 0.355_028_053_9), (1.0, 0.135_292_416_3), (-1.0, 0.535_560_883_3), (-5.0, 0.350_761_009_0), (5.0, 1.083_444_281e-4), (-8.0, -0.052_705_050_4)] {
            assert!((airy_series(z) - v).abs() < 2e-8, "Ai({z}) = {}，表上 {v}", airy_series(z));
        }
        // 渐近式在 −8 外面接得上级数（差不到包络的千分之一）
        let ai = Ai2::new();
        for k in 0..50 {
            let z = -8.0 - 0.01 * f64::from(k);
            let envelope = 1.0 / (PI * (-z).sqrt());
            assert!((ai.mean(z - 1e-9, 0.0) - airy_series(z).powi(2)).abs() < 1e-3 * envelope, "z = {z}：{} vs {}", ai.mean(z - 1e-9, 0.0), airy_series(z).powi(2));
        }
    }

    /// 主虹、副虹的角与教科书一致（水 n = 1.333：42.08°、50.89°）；离虹远处几何光学的亮度加起来是 1（球面上积分）
    #[test]
    fn bow_angles_and_geometric_energy() {
        let n = 1.333;
        let (b1, b2) = (Bow::new(1, n), Bow::new(2, n));
        assert!((b1.rho_c.to_degrees() - 42.08).abs() < 0.02, "{}", b1.rho_c.to_degrees());
        assert!((b2.rho_c.to_degrees() - 50.89).abs() < 0.02, "{}", b2.rho_c.to_degrees());
        // 主虹那一支透出来的总能量：直接对入射角积分 2·sin i·cos i·carry(i)，与按角摊开再在球面上积分一样
        let direct: f64 = (0..20000).map(|j| {
            let i = (j as f64 + 0.5) / 20000.0 * 0.5 * PI;
            2.0 * i.sin() * i.cos() * b1.carry(i) * 0.5 * PI / 20000.0
        }).sum();
        let spread: f64 = (0..200000).map(|j| {
            let rho = (j as f64 + 0.5) / 200000.0 * b1.rho_c;
            b1.geometric(rho) * 2.0 * PI * rho.sin() * b1.rho_c / 200000.0
        }).sum();
        assert!((spread - direct).abs() < 2e-3 * direct, "摊开后 {spread}，直接 {direct}");
        // 外面反射的那一支：R/4π 在整个球面上积分是平均反射率
        let outer_total: f64 = (0..20000).map(|j| {
            let rho = (j as f64 + 0.5) / 20000.0 * PI;
            outer(n, rho) * 2.0 * PI * rho.sin() * PI / 20000.0
        }).sum();
        let mean_r: f64 = (0..20000).map(|j| {
            let i = (j as f64 + 0.5) / 20000.0 * 0.5 * PI;
            let (s, p) = fresnel_sp(i.cos(), n);
            2.0 * i.sin() * i.cos() * 0.5 * (s + p) * 0.5 * PI / 20000.0
        }).sum();
        assert!((outer_total - mean_r).abs() < 1e-4, "{outer_total} vs {mean_r}");
    }

    /// Airy 理论对 Lorenz–Mie 的严格解：主虹与往里头两道附属虹的位置、主虹的峰值。
    /// 半径 0.2mm 几乎一样；0.05mm（尺度参数 570）差得多一些，是 Airy 理论已知的局限（小雨滴的虹比它说的偏外、偏暗）。
    /// 表的最小一行 0.03mm 更差，雾虹那样的小水滴要准的话得换成 Mie
    #[test]
    fn airy_bow_matches_mie() {
        // 量出来的差：0.2mm 位置 0.05°、0.06°、0.02°，峰值 0.7%；0.05mm 位置 0.03°、0.08°、0.15°，峰值 6%
        const PLACE_02: f64 = 0.08;
        const PEAK_02: f64 = 0.03;
        const PLACE_005: f64 = 0.2;
        const PEAK_005: f64 = 0.08;
        let nm = 550.0;
        for (radius, place, peak) in [(0.2, PLACE_02, PEAK_02), (0.05, PLACE_005, PEAK_005)] {
            let angles: Vec<f64> = (0..1600).map(|j| (34.0 + 9.0 * j as f64 / 1600.0).to_radians()).collect();
            // 再按细纹的一个周期（λ/2a）滑动平均，两边一样
            let width = ((nm * 1e-6 / (2.0 * radius)) / 9f64.to_radians() * 1600.0).round() as usize;
            let smooth = |v: Vec<f64>| -> Vec<f64> { (0..v.len()).map(|i| { let (a, b) = (i.saturating_sub(width / 2), (i + width / 2).min(v.len() - 1)); v[a..=b].iter().sum::<f64>() / (b - a + 1) as f64 }).collect() };
            let (exact, airy) = (smooth(mie_mean(nm, radius, &angles)), smooth(airy_mean(nm, radius, &angles)));
            let pick = |v: &[f64]| {
                let top = v.iter().cloned().fold(0.0, f64::max);
                let m = maxima(v, &angles, 20);
                let first = m.iter().position(|p| p.1 == top).unwrap();
                m[first..].iter().take(3).copied().collect::<Vec<_>>()
            };
            let (e, a) = (pick(&exact), pick(&airy));
            eprintln!("半径 {radius}mm：Mie {:?}", e.iter().map(|p| (p.0.to_degrees(), p.1)).collect::<Vec<_>>());
            eprintln!("            Airy {:?}", a.iter().map(|p| (p.0.to_degrees(), p.1)).collect::<Vec<_>>());
            assert_eq!(e.len(), 3);
            for (pe, pa) in e.iter().zip(&a) {
                assert!((pe.0 - pa.0).to_degrees().abs() < place, "半径 {radius}mm：极大在 {}° 与 {}°", pe.0.to_degrees(), pa.0.to_degrees());
            }
            assert!((e[0].1 - a[0].1).abs() < peak * e[0].1, "半径 {radius}mm：主虹峰值 {} 与 {}", e[0].1, a[0].1);
        }
    }

    /// 副虹（在水滴里反射两次）也对 Mie：峰的位置、亮度
    #[test]
    fn secondary_bow_matches_mie() {
        let nm = 550.0;
        let radius = 0.2;
        let angles: Vec<f64> = (0..1200).map(|j| (50.0 + 6.0 * j as f64 / 1200.0).to_radians()).collect();
        let (exact, airy) = (mie_mean(nm, radius, &angles), airy_mean(nm, radius, &angles));
        let top = |v: &[f64]| v.iter().enumerate().fold((0, 0.0), |b, (i, &x)| if x > b.1 { (i, x) } else { b });
        let (e, a) = (top(&exact), top(&airy));
        eprintln!("副虹：Mie {:.3}° {:.5}，Airy {:.3}° {:.5}", angles[e.0].to_degrees(), e.1, angles[a.0].to_degrees(), a.1);
        assert!((angles[e.0] - angles[a.0]).to_degrees().abs() < SECOND_PLACE, "位置");
        assert!((e.1 - a.1).abs() < SECOND_PEAK * e.1, "亮度");
    }

    // 量出来的差：位置 0.11°，亮度 1.3%
    const SECOND_PLACE: f64 = 0.15;
    const SECOND_PEAK: f64 = 0.04;

    /// 表：主虹的红边在外、蓝边在里；虹里面比亚历山大暗带亮；大雨滴的虹比小雨滴的窄而亮
    #[test]
    fn table_has_colors_in_order() {
        let t = rainbow_table();
        let deg = |d: f64| ((d / BOW_ANGLE_MAX) * BOW_ANGLES as f64) as usize;
        let row = 5;
        let at = |j: usize| t[row * BOW_ANGLES + j];
        let peak = |ch: usize| (deg(38.0)..deg(43.0)).max_by(|&a, &b| at(a)[ch].partial_cmp(&at(b)[ch]).unwrap()).unwrap();
        assert!(peak(0) > peak(2), "红 {} 蓝 {}", peak(0), peak(2));
        let lum = |j: usize| 0.2126 * at(j)[0] + 0.7152 * at(j)[1] + 0.0722 * at(j)[2];
        assert!(lum(deg(36.0)) > 2.0 * lum(deg(46.0)), "虹里 {}，暗带 {}", lum(deg(36.0)), lum(deg(46.0)));
        let width = |row: usize| {
            let l = |j: usize| { let c = t[row * BOW_ANGLES + j]; 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2] };
            let top = (deg(36.0)..deg(44.0)).map(l).fold(0.0f32, f32::max);
            (deg(36.0)..deg(44.0)).filter(|&j| l(j) > 0.5 * top).count()
        };
        assert!(width(0) > width(BOW_ROWS - 1), "小雨滴 {}，大雨滴 {}", width(0), width(BOW_ROWS - 1));
    }
}

#[cfg(test)]
mod probe {
    /// 调试用：表里几行在几个角上的值
    #[test]
    #[ignore]
    fn print_table() {
        let t = super::rainbow_table();
        for row in [0, 3, 4, 5, 7] {
            let line: Vec<String> = [0.0, 20.0, 36.0, 40.0, 41.0, 42.0, 44.0, 46.0, 50.0, 52.0, 60.0, 71.0].iter().map(|&d| {
                let j = ((d / super::BOW_ANGLE_MAX) * super::BOW_ANGLES as f64) as usize;
                let c = t[row * super::BOW_ANGLES + j.min(super::BOW_ANGLES - 1)];
                format!("{d}°:{:.4}", 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2])
            }).collect();
            eprintln!("{:.3}mm {}", super::row_radius(row), line.join(" "));
        }
    }
}
