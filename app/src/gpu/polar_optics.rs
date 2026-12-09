//! 偏振玻璃（gpu/polar.wgsl）的 CPU 部分：光谱、干涉色的傅里叶查找表、偏振膜，以及一份琼斯矢量（电场的复振幅）写的参照。
//!
//! 干涉色是精确积分出来的，不是取几个波长再加起来。一段双折射（应力玻璃）只给两个偏振之间加一个相位差 δ = 2πΓ/λ（Γ 为光程差），
//! 一条光路上无论前后串着什么偏振元件，透过去的强度对 δ 都只是 A + B·cos δ + C·sin δ（A、B、C 随波长变得很慢，按通道算）。
//! 所以对光谱的积分有闭式解：画面颜色 c 的光谱 S(λ) = Σ_j c_j·s_j(λ)，眼睛（换到线性 sRGB 的配色函数 w_k）看到的是
//!
//!   I_k = Σ_j c_j·(A_k·δ_kj + B_k·Re F_kj(Γ) + C_k·Im F_kj(Γ))，F_kj(Γ) = ∫ s_j(λ)·w_k(λ)·e^{i2πΓ/λ} dλ
//!
//! F 就是配色函数乘基光谱的傅里叶变换，CPU 上积一次存成表（Fourier），显卡上查一次。高阶时颜色褪成白（白光的相干长度有限）、
//! 一级紫红出现在 530nm 上下，都是这个积分自然给出来的，没有任何一处按颜色手调。
//!
//! 基光谱 s_j = D65·r_j：r_j 是三块平滑的光谱（加起来处处是 1），按“先变成光谱、再按配色函数积回来正好是原来的颜色”解出来。
//! 于是 Γ = 0 时 F 是单位阵（玻璃什么都不做时颜色逐位不变），白色的光谱正好是 D65（白光的干涉色就是米歇尔-列维色谱）

use super::glass_optics::cmf_rgb;

/// CIE D65 标准光源的相对光谱功率（380–780nm，每 10nm 一个，CIE 15 的表）
const D65: [f64; 41] = [
    49.9755, 54.6482, 82.7549, 91.486, 93.4318, 86.6823, 104.865, 117.008, 117.812, 114.861, 115.923, 108.811, 109.354, 107.802, 104.790, 107.689, 104.405, 104.046, 100.000, 96.3342, 95.788, 88.6856, 90.0062, 89.5991, 87.6987, 83.2886, 83.6992, 80.0268, 80.2146, 82.2778, 78.2842, 69.7213, 71.6091, 74.349, 61.604, 69.8856, 75.087, 63.5927, 46.4182, 66.8054, 63.3828,
];

fn d65(nm: f64) -> f64 {
    let x = ((nm - 380.0) / 10.0).clamp(0.0, 40.0);
    let i = (x.floor() as usize).min(39);
    let f = x - i as f64;
    D65[i] * (1.0 - f) + D65[i + 1] * f
}

/// 光谱积分的范围与步长（nm）
const NM_LO: f64 = 380.0;
const NM_HI: f64 = 780.0;
const NM_STEP: f64 = 0.5;

/// 三块基光谱的分界（nm）与过渡的宽度：蓝 | 绿 | 红，逻辑斯蒂曲线过渡，加起来处处是 1
const BASIS_EDGES: [f64; 2] = [490.0, 590.0];
const BASIS_WIDTH: f64 = 12.0;

fn basis_bumps(nm: f64) -> [f64; 3] {
    let s = |edge: f64| 1.0 / (1.0 + (-(nm - edge) / BASIS_WIDTH).exp());
    let (a, b) = (s(BASIS_EDGES[0]), s(BASIS_EDGES[1]));
    // 按 r、g、b 通道的顺序：红在长波那头
    [b, a - b, 1.0 - a]
}

fn solve3(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let c = |r: usize, k: usize| {
        let (r0, r1) = ((r + 1) % 3, (r + 2) % 3);
        let (k0, k1) = ((k + 1) % 3, (k + 2) % 3);
        m[r0][k0] * m[r1][k1] - m[r0][k1] * m[r1][k0]
    };
    std::array::from_fn(|i| std::array::from_fn(|j| c(j, i) / det))
}

/// 光谱：每个积分点的波长与“配色函数 × D65 × 步长”（按通道归一：D65 积出来正好是 (1, 1, 1)），以及基光谱的系数
pub(crate) struct Spectrum {
    nm: Vec<f64>,
    /// 每个积分点：w_k·D65·dλ（k 为线性 sRGB 的通道）
    eye: Vec<[f64; 3]>,
    /// r_j(λ) = Σ_m mix[m][j]·bump_m(λ)
    mix: [[f64; 3]; 3],
}

impl Spectrum {
    pub(crate) fn new() -> Self {
        let n = ((NM_HI - NM_LO) / NM_STEP).round() as usize;
        let nm: Vec<f64> = (0..n).map(|i| NM_LO + (i as f64 + 0.5) * NM_STEP).collect();
        let raw: Vec<[f64; 3]> = nm.iter().map(|&l| cmf_rgb(l).map(|w| w * d65(l) * NM_STEP)).collect();
        let total = raw.iter().fold([0.0; 3], |a, w| [a[0] + w[0], a[1] + w[1], a[2] + w[2]]);
        let eye: Vec<[f64; 3]> = raw.iter().map(|w| [w[0] / total[0], w[1] / total[1], w[2] / total[2]]).collect();
        // a[k][m] = ∫ D65·bump_m·ŵ_k，mix = a⁻¹：r_j 积回来是 δ_kj
        let mut a = [[0.0; 3]; 3];
        for (l, w) in nm.iter().zip(&eye) {
            let b = basis_bumps(*l);
            for k in 0..3 {
                for m in 0..3 {
                    a[k][m] += w[k] * b[m];
                }
            }
        }
        Self { nm, eye, mix: solve3(a) }
    }

    /// 基光谱 j 在 nm 处的反射率（乘 D65 才是光谱）
    pub(crate) fn basis(&self, j: usize, nm: f64) -> f64 {
        let b = basis_bumps(nm);
        (0..3).map(|m| self.mix[m][j] * b[m]).sum()
    }

    /// F_kj(Γ)（Γ 以 nm 计）：通道 k 看基光谱 j 加上相位 2πΓ/λ 之后的复数权重，[k][j] = (实部, 虚部)
    pub(crate) fn fourier(&self, gamma: f64) -> [[(f64, f64); 3]; 3] {
        self.transform(|l| std::f64::consts::TAU * gamma / l)
    }

    /// 石英的旋光（589nm 处转过 ρ 弧度）：两个圆偏振之间的相位差是 2ρ·rotary(λ)，同样积成 F_kj
    pub(crate) fn rotation(&self, rho: f64) -> [[(f64, f64); 3]; 3] {
        self.transform(|l| 2.0 * rho * rotary(l))
    }

    /// 通道 k 看基光谱 j 加上相位 phase(λ) 之后的复数权重
    fn transform(&self, phase: impl Fn(f64) -> f64) -> [[(f64, f64); 3]; 3] {
        let mut f = [[(0.0, 0.0); 3]; 3];
        for (l, w) in self.nm.iter().zip(&self.eye) {
            let (s, c) = phase(*l).sin_cos();
            let r: [f64; 3] = std::array::from_fn(|j| self.basis(j, *l));
            for k in 0..3 {
                for j in 0..3 {
                    let v = w[k] * r[j];
                    f[k][j].0 += v * c;
                    f[k][j].1 += v * s;
                }
            }
        }
        f
    }

    /// 平滑的光谱量 g(λ)（偏振膜的透过率）在通道 k 上按 D65 的加权平均
    pub(crate) fn average(&self, k: usize, g: impl Fn(f64) -> f64) -> f64 {
        self.nm.iter().zip(&self.eye).map(|(l, w)| w[k] * g(*l)).sum()
    }
}

/// 石英的旋光色散（Drude 式，λ 以 µm 计）：ρ(λ) = 7.1083/(λ² − 0.0127) °/mm（589nm 处 21.3°/mm），按 589nm 归一。
/// 400nm 转得是 589nm 的 2.4 倍、700nm 只有 0.7 倍：两张膜之间看到的颜色就是这个色散
pub(crate) fn rotary(nm: f64) -> f64 {
    let g = |um: f64| 1.0 / (um * um - 0.0127);
    g(nm / 1000.0) / g(0.589)
}

/// 一张按相位积分的查找表：F(x) 带着一个载波 e^{i·x·κ₀} 振荡得很快，表里存去掉载波之后的包络 G(x) = F(x)·e^{−i·x·κ₀}，
/// 它在 x 上变得慢（光谱的宽度决定），一格线性插值的误差在 1e-4 以内；着色器查 G 再乘回载波。超过表的范围时按 0。
/// 每个样本 5 个纹素（18 个数：F_kj 的实部、虚部，k 为主序，末尾两个 0）：样本 i 在 (i % TABLE_WIDTH, (i / TABLE_WIDTH)·5 + 行)
pub(crate) struct Table {
    pub(crate) texels: Vec<[f32; 4]>,
    pub(crate) height: u32,
    // 查法（lookup）只有测试用得到；着色器从 pol_lut、pol_rot 拿这几个数
    #[cfg_attr(not(test), allow(dead_code))]
    step: f64,
    #[cfg_attr(not(test), allow(dead_code))]
    count: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    carrier: f64,
}

/// 表一行多宽（两张表一样宽，上下拼在一张纹理里）
pub(crate) const TABLE_WIDTH: usize = 512;
const TABLE_ROWS: usize = 5;

impl Table {
    fn build(count: usize, step: f64, carrier: f64, f: impl Fn(f64) -> [[(f64, f64); 3]; 3]) -> Self {
        let blocks = count.div_ceil(TABLE_WIDTH);
        let mut texels = vec![[0.0f32; 4]; TABLE_WIDTH * blocks * TABLE_ROWS];
        for i in 0..count {
            let x = i as f64 * step;
            let (s, c) = (-x * carrier).sin_cos();
            let g = f(x).map(|row| row.map(|(re, im)| (re * c - im * s, re * s + im * c)));
            let mut v = [0.0f32; 20];
            for k in 0..3 {
                for j in 0..3 {
                    v[2 * (3 * k + j)] = g[k][j].0 as f32;
                    v[2 * (3 * k + j) + 1] = g[k][j].1 as f32;
                }
            }
            let (x, y0) = (i % TABLE_WIDTH, (i / TABLE_WIDTH) * TABLE_ROWS);
            for r in 0..TABLE_ROWS {
                texels[(y0 + r) * TABLE_WIDTH + x] = [v[4 * r], v[4 * r + 1], v[4 * r + 2], v[4 * r + 3]];
            }
        }
        Self { texels, height: (blocks * TABLE_ROWS) as u32, step, count, carrier }
    }

    /// 着色器的查法（线性插值包络、乘回载波），给测试对照
    #[cfg(test)]
    pub(crate) fn lookup(&self, x: f64) -> [[(f64, f64); 3]; 3] {
        let at = x / self.step;
        if at >= (self.count - 1) as f64 {
            return [[(0.0, 0.0); 3]; 3];
        }
        let i = at.floor() as usize;
        let t = at - i as f64;
        let texel = |i: usize, n: usize| {
            let (r, c) = (n / 4, n % 4);
            let (x, y) = (i % TABLE_WIDTH, (i / TABLE_WIDTH) * TABLE_ROWS + r);
            self.texels[y * TABLE_WIDTH + x][c] as f64
        };
        let (s, c) = (x * self.carrier).sin_cos();
        std::array::from_fn(|k| {
            std::array::from_fn(|j| {
                let n = 2 * (3 * k + j);
                let re = texel(i, n) * (1.0 - t) + texel(i + 1, n) * t;
                let im = texel(i, n + 1) * (1.0 - t) + texel(i + 1, n + 1) * t;
                (re * c - im * s, re * s + im * c)
            })
        })
    }
}

/// 干涉色的傅里叶表：x 为光程差 Γ（nm），F(Γ) = ∫ s_j·w_k·e^{i2πΓ/λ}，载波 κ₀ = 2π/555nm
pub(crate) struct Fourier;

impl Fourier {
    /// Γ 一格多少 nm、多少格、载波的波数（1/nm）
    pub(crate) const STEP: f64 = 4.0;
    pub(crate) const COUNT: usize = 6144;
    pub(crate) const CARRIER: f64 = 1.0 / 555.0;

    pub(crate) fn build(spec: &Spectrum) -> Table {
        Table::build(Self::COUNT, Self::STEP, std::f64::consts::TAU * Self::CARRIER, |g| spec.fourier(g))
    }
}

/// 旋光的表：x 为 589nm 处转过的角 ρ（弧度），F(ρ) = ∫ s_j·w_k·e^{i2ρ·rotary(λ)}，载波 κ₀ = 2·rotary(555nm)。
/// 包络比干涉色的变得快（旋光色散比 1/λ 陡），一格取 0.25°；到 900° 为止。旋光褪色比干涉色慢得多（900° 时 F 还有一成），
/// 但设置最多 720°，一条光路转得不会比竖直穿过最厚处多（polar.wgsl 的 medium），查不到表尽头
pub(crate) struct Rotation;

impl Rotation {
    pub(crate) const STEP: f64 = 0.25 * std::f64::consts::PI / 180.0;
    pub(crate) const COUNT: usize = 3600;

    pub(crate) fn carrier() -> f64 {
        2.0 * rotary(555.0)
    }

    pub(crate) fn build(spec: &Spectrum) -> Table {
        Table::build(Self::COUNT, Self::STEP, Self::carrier(), |r| spec.rotation(r))
    }
}

/// 二向色偏振膜（碘系 PVA，HN38 一类：自然光透过约 38%）：沿透光轴的透过率 k1、垂直于它的漏光 k2 随波长的形状。
/// 照的是这类膜公开的曲线的样子（蓝端、深红端漏光，中间消光比上万），不是某一张厂家的逐点数据
pub(crate) fn film_k1(nm: f64) -> f64 {
    0.77 - 0.15 * (-((nm - 400.0) / 55.0).powi(2)).exp()
}

pub(crate) fn film_k2(nm: f64) -> f64 {
    10f64.powf(-4.2 + 2.6 * (-((nm - 400.0) / 40.0).powi(2)).exp() + 2.0 / (1.0 + (-(nm - 700.0) / 25.0).exp()))
}

/// 一张膜在线性 sRGB 三个通道上的等效 k1、k2：两张同样的膜串起来时（平行 (k1² + k2²)/2、正交 k1·k2）按光谱积出来的值正好对上：
/// k1 = √⟨k1²⟩、k2 = ⟨k1·k2⟩/k1。逐通道先平均再相乘的话，正交时的漏光（全在光谱两头）会被中间的消光冲掉。
/// 绿通道的配色函数在两头是负的，漏光又正好在两头：⟨k1·k2⟩ 积出来是负的（暗蓝紫在 sRGB 色域外），夹到 0
pub(crate) struct Film {
    pub(crate) k1: [f64; 3],
    pub(crate) k2: [f64; 3],
}

impl Film {
    pub(crate) fn new(spec: &Spectrum) -> Self {
        let k1: [f64; 3] = std::array::from_fn(|k| spec.average(k, |l| film_k1(l) * film_k1(l)).sqrt());
        let k2 = std::array::from_fn(|k| spec.average(k, |l| film_k1(l) * film_k2(l)).max(0.0) / k1[k]);
        Self { k1, k2 }
    }
}

/// 一次算好、一直用的光谱数据（查找表与膜的等效值都不随设置变）
pub(crate) struct PolarTables {
    pub(crate) fourier: Table,
    pub(crate) rotation: Table,
    pub(crate) film: Film,
}

pub(crate) fn tables() -> &'static PolarTables {
    static TABLES: std::sync::OnceLock<PolarTables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let spec = Spectrum::new();
        PolarTables { fourier: Fourier::build(&spec), rotation: Rotation::build(&spec), film: Film::new(&spec) }
    })
}

/// 琼斯矢量的参照（测试用）：电场在垂直于光线的两根轴上的复振幅，元件是 2×2 复矩阵。与 polar.wgsl 的穆勒矩阵、协向量的写法完全无关
#[cfg(test)]
pub(crate) mod jones {
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) struct C(pub(crate) f64, pub(crate) f64);

    impl C {
        pub(crate) fn mul(self, o: C) -> C {
            C(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
        }
        pub(crate) fn add(self, o: C) -> C {
            C(self.0 + o.0, self.1 + o.1)
        }
        pub(crate) fn conj(self) -> C {
            C(self.0, -self.1)
        }
        pub(crate) fn norm2(self) -> f64 {
            self.0 * self.0 + self.1 * self.1
        }
        pub(crate) fn expi(a: f64) -> C {
            C(a.cos(), a.sin())
        }
        pub(crate) fn re(a: f64) -> C {
            C(a, 0.0)
        }
    }

    /// 2×2 复矩阵 [[a, b], [c, d]]
    pub(crate) type M = [[C; 2]; 2];

    pub(crate) fn apply(m: &M, e: [C; 2]) -> [C; 2] {
        [m[0][0].mul(e[0]).add(m[0][1].mul(e[1])), m[1][0].mul(e[0]).add(m[1][1].mul(e[1]))]
    }

    /// 参考系转过 φ（新的 x 轴 = cos φ·x + sin φ·y）
    pub(crate) fn rotate(phi: f64) -> M {
        let (s, c) = phi.sin_cos();
        [[C::re(c), C::re(s)], [C::re(-s), C::re(c)]]
    }

    /// 在 x 轴为 axis 的参考系里是 diag(a, b) 的元件，换回原来的参考系
    pub(crate) fn along(axis: f64, a: C, b: C) -> M {
        let (r, back) = (rotate(axis), rotate(-axis));
        let d: M = [[a, C::re(0.0)], [C::re(0.0), b]];
        let mul = |x: &M, y: &M| -> M { std::array::from_fn(|i| std::array::from_fn(|j| x[i][0].mul(y[0][j]).add(x[i][1].mul(y[1][j])))) };
        mul(&back, &mul(&d, &r))
    }

    /// 快轴在 axis、相位差 delta 的波片（慢轴那个分量落后 e^{iδ}）
    pub(crate) fn retarder(axis: f64, delta: f64) -> M {
        along(axis, C::re(1.0), C::expi(delta))
    }

    /// 透光轴在 axis 的偏振膜（强度透过率 k1、k2）
    pub(crate) fn polarizer(axis: f64, k1: f64, k2: f64) -> M {
        along(axis, C::re(k1.sqrt()), C::re(k2.sqrt()))
    }

    /// Stokes 向量 (I, Q, U, V)：Q = |Ex|² − |Ey|²，U + iV = 2·conj(Ex)·Ey
    pub(crate) fn stokes(e: [C; 2]) -> [f64; 4] {
        let z = e[0].conj().mul(e[1]);
        [e[0].norm2() + e[1].norm2(), e[0].norm2() - e[1].norm2(), 2.0 * z.0, 2.0 * z.1]
    }

    /// 自然光穿过一串元件的强度：两个正交线偏振的强度平均
    pub(crate) fn unpolarized_through(chain: &[M]) -> f64 {
        [[C::re(1.0), C::re(0.0)], [C::re(0.0), C::re(1.0)]]
            .iter()
            .map(|&e0| {
                let e = chain.iter().fold(e0, |e, m| apply(m, e));
                e[0].norm2() + e[1].norm2()
            })
            .sum::<f64>()
            * 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::jones::{self, C};
    use super::*;
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

    /// D65 按配色函数积出来是白（线性 sRGB 三个通道相等）：光源的表与配色函数的拟合互相对得上
    #[test]
    fn d65_is_white_in_srgb() {
        let mut s = [0.0; 3];
        let mut l = NM_LO;
        while l < NM_HI {
            let w = cmf_rgb(l);
            for k in 0..3 {
                s[k] += w[k] * d65(l);
            }
            l += 0.5;
        }
        let mean = (s[0] + s[1] + s[2]) / 3.0;
        for v in s {
            assert!((v / mean - 1.0).abs() < 0.03, "{s:?}");
        }
    }

    /// 颜色 → 光谱 → 颜色是恒等的；白的光谱处处是 D65（反射率 1）
    #[test]
    fn basis_round_trips_and_white_is_flat() {
        let spec = Spectrum::new();
        let f = spec.fourier(0.0);
        for (k, row) in f.iter().enumerate() {
            for (j, z) in row.iter().enumerate() {
                let want = if k == j { 1.0 } else { 0.0 };
                assert!((z.0 - want).abs() < 1e-9 && z.1.abs() < 1e-12, "{k}{j}: {z:?}");
            }
        }
        for nm in [380.5, 450.0, 500.0, 555.0, 620.0, 779.5] {
            let sum: f64 = (0..3).map(|j| spec.basis(j, nm)).sum();
            assert!((sum - 1.0).abs() < 1e-9, "{nm}: {sum}");
        }
    }

    /// 查找表（包络线性插值、乘回载波）对一份独立的暴力积分（1000 个波长等分，直接求和）：0 到 24000nm 上处处差不到 2e-4
    #[test]
    fn fourier_table_matches_brute_force() {
        let spec = Spectrum::new();
        let lut = Fourier::build(&spec);
        let brute = |gamma: f64| -> [[(f64, f64); 3]; 3] {
            let mut f = [[(0.0, 0.0); 3]; 3];
            let n = 1000;
            let h = (NM_HI - NM_LO) / n as f64;
            let norm: [f64; 3] = std::array::from_fn(|k| (0..n).map(|i| cmf_rgb(NM_LO + (i as f64 + 0.5) * h)[k] * d65(NM_LO + (i as f64 + 0.5) * h)).sum());
            for i in 0..n {
                let l = NM_LO + (i as f64 + 0.5) * h;
                let w = cmf_rgb(l);
                let (s, c) = (std::f64::consts::TAU * gamma / l).sin_cos();
                for (k, row) in f.iter_mut().enumerate() {
                    for (j, z) in row.iter_mut().enumerate() {
                        let v = w[k] * d65(l) / norm[k] * spec.basis(j, l);
                        z.0 += v * c;
                        z.1 += v * s;
                    }
                }
            }
            f
        };
        let mut worst = 0.0f64;
        for i in 0..240 {
            let gamma = i as f64 * 102.3 + 0.7;
            let (a, b) = (lut.lookup(gamma), brute(gamma));
            for k in 0..3 {
                for j in 0..3 {
                    worst = worst.max((a[k][j].0 - b[k][j].0).abs()).max((a[k][j].1 - b[k][j].1).abs());
                }
            }
        }
        assert!(worst < 2e-4, "worst {worst}");
        // 表的尽头已经是相干长度之外：截成 0 不会跳出看得见的一下
        let end = lut.lookup((Fourier::COUNT - 2) as f64 * Fourier::STEP);
        let tail = end.iter().flatten().map(|z| (z.0 * z.0 + z.1 * z.1).sqrt()).fold(0.0, f64::max);
        assert!(tail < 2e-3, "tail {tail}");
    }

    /// 旋光的表同样对一份暴力积分（1000 个波长）：0 到 900° 上处处差不到 2e-4；设置的范围都在表里
    #[test]
    fn rotation_table_matches_brute_force() {
        let spec = Spectrum::new();
        let lut = Rotation::build(&spec);
        let brute = |rho: f64| -> [[(f64, f64); 3]; 3] {
            let mut f = [[(0.0, 0.0); 3]; 3];
            let n = 1000;
            let h = (NM_HI - NM_LO) / n as f64;
            let norm: [f64; 3] = std::array::from_fn(|k| (0..n).map(|i| cmf_rgb(NM_LO + (i as f64 + 0.5) * h)[k] * d65(NM_LO + (i as f64 + 0.5) * h)).sum());
            for i in 0..n {
                let l = NM_LO + (i as f64 + 0.5) * h;
                let w = cmf_rgb(l);
                let (s, c) = (2.0 * rho * rotary(l)).sin_cos();
                for (k, row) in f.iter_mut().enumerate() {
                    for (j, z) in row.iter_mut().enumerate() {
                        let v = w[k] * d65(l) / norm[k] * spec.basis(j, l);
                        z.0 += v * c;
                        z.1 += v * s;
                    }
                }
            }
            f
        };
        let mut worst = 0.0f64;
        for i in 0..180 {
            let rho = (i as f64 * 4.97 + 0.3).to_radians();
            let (a, b) = (lut.lookup(rho), brute(rho));
            for k in 0..3 {
                for j in 0..3 {
                    worst = worst.max((a[k][j].0 - b[k][j].0).abs()).max((a[k][j].1 - b[k][j].1).abs());
                }
            }
        }
        assert!(worst < 2e-4, "worst {worst}");
        // 设置里最多转的角查得到
        let max = f64::from(crate::data::store::GlassSettings::ROTATION.1).to_radians();
        assert!(((Rotation::COUNT - 2) as f64 * Rotation::STEP) > max * 1.2);
    }

    /// 石英的旋光色散：589nm 归一为 1，400nm 约 2.4 倍、700nm 约 0.7 倍（21.7°/mm 的教科书值落在 Drude 式 ±3% 内）
    #[test]
    fn quartz_rotary_dispersion() {
        assert!((rotary(589.0) - 1.0).abs() < 1e-12);
        assert!((rotary(400.0) - 2.25).abs() < 0.15, "{}", rotary(400.0));
        assert!((rotary(700.0) - 0.70).abs() < 0.03, "{}", rotary(700.0));
    }

    /// 正交的理想偏振片之间、45° 放一片光程差 Γ 的波片，白光（D65）透过的颜色 = (F(0) − Re F(Γ))·白 / 4：
    /// 米歇尔-列维色谱上 530nm 附近是一级紫红（红、蓝都比绿亮得多），250nm 是一级的白（三个通道都接近最亮的 1/2），光程差很大时褪成白（各通道 1/4）
    #[test]
    fn michel_levy_colors_emerge() {
        let spec = Spectrum::new();
        let color = |gamma: f64| -> [f64; 3] {
            let f = spec.fourier(gamma);
            std::array::from_fn(|k| (0..3).map(|j| (if k == j { 1.0 } else { 0.0 } - f[k][j].0) / 4.0).sum())
        };
        let tint = color(530.0);
        assert!(tint[1] < 0.5 * tint[0].min(tint[2]), "530nm: {tint:?}");
        let grey = color(250.0);
        assert!(grey.iter().all(|&v| v > 0.4 && v < 0.5), "250nm: {grey:?}");
        let white = color(11000.0);
        assert!(white.iter().all(|v| (v - 0.25).abs() < 0.01), "11000nm: {white:?}");
    }

    /// 偏振膜：自然光透过一张约 38%（亮度），两张平行约 30%，正交时几乎全黑，漏出来的是暗蓝紫（蓝最亮，绿最暗）
    #[test]
    fn film_is_hn38_like() {
        let spec = Spectrum::new();
        let film = Film::new(&spec);
        let lum = |c: [f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let single = lum(std::array::from_fn(|k| 0.5 * (film.k1[k] + film.k2[k])));
        assert!((0.34..0.42).contains(&single), "single {single}");
        let parallel = lum(std::array::from_fn(|k| 0.5 * (film.k1[k].powi(2) + film.k2[k].powi(2))));
        assert!((0.26..0.34).contains(&parallel), "parallel {parallel}");
        let crossed: [f64; 3] = std::array::from_fn(|k| film.k1[k] * film.k2[k]);
        assert!(lum(crossed) < 2e-3, "crossed {crossed:?}");
        assert!(crossed[2] > crossed[0] && crossed[0] > crossed[1] && crossed[1] >= 0.0, "crossed {crossed:?}");
        // 等效值与光谱积分对得上：正交的漏光按通道积是 ⟨k1·k2⟩（绿积出来为负，夹到 0）
        for (k, got) in crossed.iter().enumerate() {
            let want = spec.average(k, |l| film_k1(l) * film_k2(l)).max(0.0);
            assert!((got - want).abs() < 1e-12);
        }
    }

    /// 马吕斯定律：两张理想偏振片夹角 θ，透过 cos²θ / 2
    #[test]
    fn malus_law() {
        for deg in [0.0f64, 20.0, 45.0, 70.0, 90.0] {
            let t = deg.to_radians();
            let got = jones::unpolarized_through(&[jones::polarizer(0.0, 1.0, 0.0), jones::polarizer(t, 1.0, 0.0)]);
            assert!((got - 0.5 * t.cos().powi(2)).abs() < 1e-12, "{deg}: {got}");
        }
    }

    /// 1/4 波片（快轴 45°）把水平线偏振变成圆偏振：V = ±1，Q = U = 0
    #[test]
    fn quarter_wave_makes_circular_light() {
        let e = jones::apply(&jones::retarder(FRAC_PI_4, FRAC_PI_2), [C::re(1.0), C::re(0.0)]);
        let s = jones::stokes(e);
        assert!(s[1].abs() < 1e-12 && s[2].abs() < 1e-12 && (s[3].abs() - 1.0).abs() < 1e-12, "{s:?}");
    }

    /// 菲涅尔菱体：n = 1.51 的玻璃里以 54.6° 全反射两次，每次 s、p 之间差 45°，45° 线偏振出来是圆偏振
    #[test]
    fn fresnel_rhomb_makes_circular_light() {
        let (n, theta) = (1.51f64, 54.6f64.to_radians());
        let c = theta.cos();
        // 从玻璃射向空气：折射率比 eta = 1/n，全反射时 rs、rp 的相位（与 optic_common.wgsl 的 pol_at 同一个式子）
        let eta = 1.0 / n;
        let k = ((1.0 - c * c) / (eta * eta) - 1.0).sqrt();
        // 复数形式的菲涅尔公式：cos θt = i·k（全反射时是纯虚数）
        let ct = C(0.0, k);
        let div = |a: C, b: C| {
            let d = b.norm2();
            let z = a.mul(b.conj());
            C(z.0 / d, z.1 / d)
        };
        let r_s = div(C(c, 0.0).add(C(-eta * ct.0, -eta * ct.1)), C(c, 0.0).add(C(eta * ct.0, eta * ct.1)));
        let r_p = div(C(eta * c, 0.0).add(C(-ct.0, -ct.1)), C(eta * c, 0.0).add(ct));
        assert!((r_s.norm2() - 1.0).abs() < 1e-12 && (r_p.norm2() - 1.0).abs() < 1e-12);
        let tir: jones::M = [[r_s, C::re(0.0)], [C::re(0.0), r_p]];
        let s45 = std::f64::consts::FRAC_1_SQRT_2;
        let e = jones::apply(&tir, jones::apply(&tir, [C::re(s45), C::re(s45)]));
        let s = jones::stokes(e);
        assert!((s[3].abs() - 1.0).abs() < 2e-3, "{s:?}");
        // 每次的相位差正好 45°（菱体就是按这个角切的）
        let phase = r_p.mul(r_s.conj());
        assert!((phase.1.atan2(phase.0).abs() - PI / 4.0).abs() < 2e-3, "{phase:?}");
    }
}
