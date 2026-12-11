//! 云里小水滴的光学：华（月亮、太阳外面一圈圈的彩环）与云上虹彩，在 CPU 上算成一张表，接在彩虹的表下面（drops.rs 的 rainbow_bits），
//! 交给显卡（optics.wgsl 的 corona、iridescence）。
//!
//! 几微米的水滴把光分成三支，离太阳三十度以内按各自的理论摊开，加起来：
//! - 衍射：水滴挡住的那一截波前按 Fraunhofer 衍射成 Airy 斑 [2J₁(u)/u]²，u = x·sin θ，x = 2πa/λ。这就是华：
//!   亮的中心（晕光）、外面一圈圈彩环，环的角度正比于 λ/a，所以红的在外、蓝的在里，水滴越小环越大；
//! - 穿过水滴（进去、出来）的那一支几何光学，与在外面反射的那一支（drops.rs 的 outer）：几乎不随角度变的一层白光，冲淡了外圈的环；
//! - 三支不相干地加起来：按大小、波长平均以后它们之间的干涉抹平了（测试拿 Lorenz–Mie 的严格解对它）。
//!
//! 水滴大小对数正态分布（宽 SPREAD），太阳（月亮）光盘按二维卷积，颜色按 CIE 1931 配色函数积到线性 sRGB，与彩虹的表一样。
//! 表里的单位也一样：每单位几何截面、每球面度散射出去的比例（衍射在整个球面上积分是 1，另外两支加起来也是 1）。
//! 横轴离太阳 0..CORONA_ANGLE_MAX 度，纵轴水滴半径 CORONA_R_MIN..CORONA_R_MAX 微米（对数等分）

use std::f64::consts::PI;

use crate::drops::{cie_rgb, displayable, fresnel_sp, outer, water_index, BOW_ANGLES, SUN_RADIUS, WAVES};

/// 横轴：离太阳 0..CORONA_ANGLE_MAX 度，与彩虹的表同宽（格心）
pub(crate) const CORONA_ANGLES: usize = BOW_ANGLES;
pub(crate) const CORONA_ANGLE_MAX: f64 = 32.0;
/// 纵轴：水滴半径（微米）从 CORONA_R_MIN 到 CORONA_R_MAX，对数等分 CORONA_ROWS 行（行心）。
/// 行与行之间按线性插值，环的角度反比于半径，两行差得比 SPREAD 多了插出来是两套环：行距（对数）要比 SPREAD 小
pub(crate) const CORONA_ROWS: usize = 24;
pub(crate) const CORONA_R_MIN: f64 = 1.5;
pub(crate) const CORONA_R_MAX: f64 = 20.0;
/// 水滴半径在对数上的标准差：能看到两三圈环的华，水滴大小差不到一成多
const SPREAD: f64 = 0.1;
/// 一行里按大小取几个（±2.5 个标准差），每个代表对数半径上的一格，格里按 Airy 斑在 u 上的平均取（见 Disk::mean）
const SUBS: usize = 11;
/// 先在粗一些的格子上算（表的 COARSE 格一个），卷上光盘以后再线性插到表的宽度
const COARSE: usize = 2;

/// 第 row 行的水滴半径（微米）
pub(crate) fn row_radius(row: usize) -> f64 {
    CORONA_R_MIN * (CORONA_R_MAX / CORONA_R_MIN).powf(row as f64 / (CORONA_ROWS - 1) as f64)
}

/// 一阶贝塞尔函数 J₁（Numerical Recipes 的有理逼近，误差 1e-8 上下）
fn bessel_j1(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 8.0 {
        let y = x * x;
        let a = x * (72362614232.0 + y * (-7895059235.0 + y * (242396853.1 + y * (-2972611.439 + y * (15704.48260 + y * (-30.16036606))))));
        let b = 144725228442.0 + y * (2300535178.0 + y * (18583304.74 + y * (99447.43394 + y * (376.9991397 + y))));
        return a / b;
    }
    let z = 8.0 / ax;
    let y = z * z;
    let xx = ax - 2.356194491;
    let a = 1.0 + y * (0.183105e-2 + y * (-0.3516396496e-4 + y * (0.2457520174e-5 + y * (-0.240337019e-6))));
    let b = 0.04687499995 + y * (-0.2002690873e-3 + y * (0.8449199096e-5 + y * (-0.88228987e-6 + y * 0.105787412e-6)));
    x.signum() * (0.636619772 / ax).sqrt() * (xx.cos() * a - z * xx.sin() * b)
}

/// Airy 斑 [2J₁(u)/u]²
fn airy_disk(u: f64) -> f64 {
    if u < 1e-4 {
        return 1.0;
    }
    let j = 2.0 * bessel_j1(u) / u;
    j * j
}

/// Airy 斑在 u 上的累积和（0..U_MAX，步长 U_STEP）：取一段 u 上的平均用
struct Disk {
    sum: Vec<f64>,
}

const U_MAX: f64 = 300.0;
const U_STEP: f64 = 2e-3;

impl Disk {
    fn new() -> Self {
        let n = (U_MAX / U_STEP).round() as usize + 1;
        let mut sum = Vec::with_capacity(n);
        let mut acc = 0.0;
        let mut last = airy_disk(0.0);
        sum.push(0.0);
        for i in 1..n {
            let v = airy_disk(i as f64 * U_STEP);
            acc += 0.5 * (last + v) * U_STEP;
            last = v;
            sum.push(acc);
        }
        Self { sum }
    }

    fn cumulative(&self, u: f64) -> f64 {
        let f = u / U_STEP;
        let i = (f as usize).min(self.sum.len() - 2);
        let t = f - i as f64;
        self.sum[i] + (self.sum[i + 1] - self.sum[i]) * t
    }

    /// lo..hi 上的平均。U_MAX 外面用包络的平均 4/(πu³)（J₁² 的平均是 1/(πu)）
    fn mean(&self, lo: f64, hi: f64) -> f64 {
        if hi - lo < 4.0 * U_STEP {
            return airy_disk(0.5 * (lo + hi));
        }
        if lo >= U_MAX {
            return 2.0 / PI * (1.0 / (lo * lo) - 1.0 / (hi * hi)) / (hi - lo);
        }
        let top = hi.min(U_MAX);
        let mut s = self.cumulative(top) - self.cumulative(lo);
        if hi > U_MAX {
            s += 2.0 / PI * (1.0 / (U_MAX * U_MAX) - 1.0 / (hi * hi));
        }
        s / (hi - lo)
    }
}

/// 衍射（Fraunhofer）：尺度参数 x 的水滴在离太阳 theta 处，每单位截面、每球面度。
/// 这个大小代表对数半径上宽 bin 的一格：u 跟着 x 在 u·e^{±bin/2} 之间取平均。斜着出去的光按倾斜因子 ((1 + cos θ)/2)² 弱一些
fn diffraction(disk: &Disk, x: f64, theta: f64, bin: f64) -> f64 {
    let u = x * theta.sin();
    let h = 0.5 * bin;
    let tilt = 0.5 * (1.0 + theta.cos());
    x * x / (4.0 * PI) * disk.mean(u * (-h).exp(), u * h.exp()) * tilt * tilt
}

/// 穿过水滴（进去、出来，在里面不反射）的那一支，离太阳 theta 处每球面度的比例：入射角 i 的光偏折 2(i − r)，
/// 入射的环带按面积进来、按偏折对入射角的导数摊到立体角上，s、p 各按自己的透过率串起来再平均（同 drops.rs 的 Bow::carry）
fn through(n: f64, theta: f64) -> f64 {
    let bend = |i: f64| 2.0 * (i - (i.sin() / n).asin());
    if theta >= bend(0.5 * PI) {
        return 0.0;
    }
    // 偏折对入射角单调增：从小角的近似出发按牛顿法
    let mut i = (theta / (2.0 * (1.0 - 1.0 / n))).min(0.5 * PI - 1e-6);
    let mut slope = 0.0;
    for _ in 0..8 {
        let r = (i.sin() / n).asin();
        slope = 2.0 * (1.0 - i.cos() / (n * r.cos()));
        i = (i - (bend(i) - theta) / slope).clamp(1e-9, 0.5 * PI - 1e-9);
    }
    let (s, p) = fresnel_sp(i.cos(), n);
    let carry = 0.5 * ((1.0 - s) * (1.0 - s) + (1.0 - p) * (1.0 - p));
    i.sin() * i.cos() * carry / (PI * theta.sin().max(1e-9) * slope)
}

/// 一行里的各个大小：对数上等距（相对 1），权重 = 正态分布 × 截面（r²），加起来为 1；以及每个代表的对数半径的宽
fn sizes() -> (Vec<(f64, f64)>, f64) {
    let bin = 5.0 * SPREAD / (SUBS - 1) as f64;
    let subs: Vec<(f64, f64)> = (0..SUBS).map(|s| {
        let t = -2.5 + 5.0 * s as f64 / (SUBS - 1) as f64;
        let ln = t * SPREAD;
        (ln.exp(), (-0.5 * t * t).exp() * (2.0 * ln).exp())
    }).collect();
    let total: f64 = subs.iter().map(|s| s.1).sum();
    (subs.into_iter().map(|(k, w)| (k, w / total)).collect(), bin)
}

/// 单色、平均半径 radius_um（微米）的一团水滴在一串离太阳的角上的亮度（没有光盘）。geometric 为这一波长两支几何光学的和（与大小无关，预先算好）
fn mono_with(disk: &Disk, nm: f64, radius_um: f64, angles: &[f64], geometric: &[f64]) -> Vec<f64> {
    let (subs, bin) = sizes();
    let mut out = geometric.to_vec();
    for &(k, w) in &subs {
        let x = 2.0 * PI * radius_um * k * 1e3 / nm;
        for (o, &theta) in out.iter_mut().zip(angles) {
            *o += w * diffraction(disk, x, theta, bin);
        }
    }
    out
}

/// 两支几何光学（外面反射、穿过）在一串离太阳的角上
fn geometric(nm: f64, angles: &[f64]) -> Vec<f64> {
    let n = water_index(nm);
    angles.iter().map(|&theta| outer(n, PI - theta) + through(n, theta)).collect()
}

/// 光盘（角半径 radius，弧度）上的取样点：等面积的环，每环 RING_STEPS 个，(到盘心的角, 方位角的余弦)
fn disc_samples(radius: f64) -> Vec<(f64, f64)> {
    const RINGS: usize = 6;
    const RING_STEPS: usize = 24;
    let mut out = Vec::with_capacity(RINGS * RING_STEPS);
    for k in 0..RINGS {
        let s = radius * ((k as f64 + 0.5) / RINGS as f64).sqrt();
        for m in 0..RING_STEPS {
            let phi = (m as f64 + 0.5 + 0.5 * k as f64) / RING_STEPS as f64 * 2.0 * PI;
            out.push((s, phi.cos()));
        }
    }
    out
}

/// 整张表：CORONA_ROWS 行 × CORONA_ANGLES 列，线性 sRGB（a 为 1），行优先
pub(crate) fn corona_table() -> Vec<[f32; 4]> {
    let disk = Disk::new();
    let coarse = CORONA_ANGLES / COARSE;
    let step = CORONA_ANGLE_MAX.to_radians() / coarse as f64;
    let angles: Vec<f64> = (0..coarse).map(|j| (j as f64 + 0.5) * step).collect();
    let waves: Vec<(f64, [f64; 3], Vec<f64>)> = (0..WAVES).map(|w| {
        let nm = 400.0 + 300.0 * (w as f64 + 0.5) / WAVES as f64;
        (nm, cie_rgb(nm), geometric(nm, &angles))
    }).collect();
    let mut norm = [0.0; 3];
    for (_, c, _) in &waves {
        for ch in 0..3 {
            norm[ch] += c[ch];
        }
    }
    let disc = disc_samples(SUN_RADIUS.to_radians());
    let fine = CORONA_ANGLE_MAX.to_radians() / CORONA_ANGLES as f64;
    let mut table = vec![[0.0f32; 4]; CORONA_ROWS * CORONA_ANGLES];
    // 各行互不相干，分给几个线程
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(CORONA_ROWS);
    std::thread::scope(|scope| {
        let (disk, waves, angles, disc) = (&disk, &waves, &angles, &disc);
        for (t, chunk) in table.chunks_mut(CORONA_ANGLES * CORONA_ROWS.div_ceil(threads)).enumerate() {
            scope.spawn(move || {
                for (k, out) in chunk.chunks_mut(CORONA_ANGLES).enumerate() {
                    let row = t * CORONA_ROWS.div_ceil(threads) + k;
                    let mut rgb = vec![[0.0f64; 3]; coarse];
                    for (nm, c, geo) in waves {
                        for (j, v) in mono_with(disk, *nm, row_radius(row), angles, geo).into_iter().enumerate() {
                            for ch in 0..3 {
                                rgb[j][ch] += v * c[ch] / norm[ch];
                            }
                        }
                    }
                    // 光盘：在盘上取点，按到这一点的角在粗格子上插值（贴着太阳那一格取格心的值）
                    let at = |d: f64, ch: usize| -> f64 {
                        let f = (d / step - 0.5).max(0.0);
                        let i = (f as usize).min(coarse - 2);
                        let t = (f - i as f64).min(1.0);
                        rgb[i][ch] * (1.0 - t) + rgb[i + 1][ch] * t
                    };
                    let lit: Vec<[f64; 3]> = angles.iter().map(|&theta| {
                        let mut c = [0.0; 3];
                        for &(s, cos) in disc {
                            let d = (theta * theta + s * s - 2.0 * theta * s * cos).max(0.0).sqrt();
                            for ch in 0..3 {
                                c[ch] += at(d, ch);
                            }
                        }
                        c.map(|v| v / disc.len() as f64)
                    }).collect();
                    for (j, o) in out.iter_mut().enumerate() {
                        let f = ((j as f64 + 0.5) * fine / step - 0.5).max(0.0);
                        let i = (f as usize).min(coarse - 2);
                        let t = (f - i as f64).min(1.0);
                        *o = displayable([0, 1, 2].map(|ch| lit[i][ch] * (1.0 - t) + lit[i + 1][ch] * t));
                    }
                }
            });
        }
    });
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mie::mie;

    /// Airy 斑的累积和与直接算的一致；衍射在整个球面上积分是 1（倾斜因子让它略小一点）
    #[test]
    fn diffraction_carries_one_cross_section() {
        let disk = Disk::new();
        for (lo, hi) in [(0.5, 0.9), (3.0, 4.5), (20.0, 26.0), (250.0, 320.0)] {
            let direct: f64 = (0..20000).map(|k| airy_disk(lo + (hi - lo) * (k as f64 + 0.5) / 20000.0)).sum::<f64>() / 20000.0;
            assert!((disk.mean(lo, hi) - direct).abs() < 2e-3 * direct + 1e-9, "{lo}..{hi}：{} vs {direct}", disk.mean(lo, hi));
        }
        let x = 300.0;
        let total: f64 = (0..200000).map(|k| {
            let theta = (k as f64 + 0.5) / 200000.0 * PI;
            diffraction(&disk, x, theta, 0.0) * 2.0 * PI * theta.sin() * PI / 200000.0
        }).sum();
        assert!((total - 1.0).abs() < 0.01, "{total}");
    }

    /// 穿过水滴那一支摊开后在球面上的积分，等于直接对入射角积分的透过率
    #[test]
    fn through_keeps_energy() {
        let n = 1.333;
        let direct: f64 = (0..20000).map(|k| {
            let i = (k as f64 + 0.5) / 20000.0 * 0.5 * PI;
            let (s, p) = fresnel_sp(i.cos(), n);
            2.0 * i.sin() * i.cos() * 0.5 * ((1.0 - s).powi(2) + (1.0 - p).powi(2)) * 0.5 * PI / 20000.0
        }).sum();
        let spread: f64 = (0..200000).map(|k| {
            let theta = (k as f64 + 0.5) / 200000.0 * PI;
            through(n, theta) * 2.0 * PI * theta.sin() * PI / 200000.0
        }).sum();
        assert!((spread - direct).abs() < 2e-3 * direct, "摊开 {spread}，直接 {direct}");
    }

    /// Mie 按同样的大小分布平均（大小取得密，抹掉 Mie 里的细纹）
    fn mie_mean(nm: f64, radius_um: f64, angles: &[f64]) -> Vec<f64> {
        const N: usize = 81;
        let m = water_index(nm);
        let rho: Vec<f64> = angles.iter().map(|&t| PI - t).collect();
        let mut out = vec![0.0; angles.len()];
        let mut total = 0.0;
        for s in 0..N {
            let t = -2.5 + 5.0 * s as f64 / (N - 1) as f64;
            let r = radius_um * (t * SPREAD).exp();
            let w = (-0.5 * t * t).exp() * r * r;
            total += w;
            for (o, v) in out.iter_mut().zip(mie(2.0 * PI * r * 1e3 / nm, m, &rho)) {
                *o += w * v;
            }
        }
        out.iter().map(|v| v / total).collect()
    }

    /// 极小值（前后 reach 个点里最小）的角，从小角往大角
    fn minima(v: &[f64], angles: &[f64], reach: usize) -> Vec<f64> {
        (reach..v.len() - reach).filter(|&i| v[i - reach..=i + reach].iter().all(|&x| x >= v[i])).map(|i| angles[i]).collect()
    }

    /// 对 Lorenz–Mie：前几道暗环的位置、几段角度上的平均亮度。
    /// 量出来的差（550nm，大小分布同表）：
    /// - 暗环：近似的都偏外 1–3.5%（3µm 0.22°，6µm 0.10°、0.18°，12µm 0.02°、0.08°）；
    /// - 3µm 的第二道暗环（Mie 在 11.2°）近似里没有：穿过水滴的光与衍射其实还有些相干，不相干地加起来把它填平了；
    /// - 亮度：晕光（0.2..2°）偏暗 16%、7%、4%，其余几段都在 7% 以内（3µm 的 2..8° 为 −6.8%）。
    /// 再准得换 Mie，桌面上要多算几百毫秒，云上虹彩只取颜色、华只在月亮边上，这点差看不出来
    #[test]
    fn corona_matches_mie() {
        let disk = Disk::new();
        let nm = 550.0;
        let angles: Vec<f64> = (0..1500).map(|j| (0.2 + 29.8 * j as f64 / 1500.0).to_radians()).collect();
        let geo = geometric(nm, &angles);
        for (radius, rings, place, glow, level) in [(3.0, 1, 0.3, 0.2, 0.1), (6.0, 2, 0.25, 0.1, 0.03), (12.0, 2, 0.15, 0.06, 0.05)] {
            let exact = mie_mean(nm, radius, &angles);
            let near = mono_with(&disk, nm, radius, &angles, &geo);
            let (e, a) = (minima(&exact, &angles, 15), minima(&near, &angles, 15));
            eprintln!("半径 {radius}µm 暗环：Mie {:?}", e.iter().take(3).map(|t| t.to_degrees()).collect::<Vec<_>>());
            eprintln!("              近似 {:?}", a.iter().take(3).map(|t| t.to_degrees()).collect::<Vec<_>>());
            assert!(e.len() >= rings && a.len() >= rings);
            for (te, ta) in e.iter().zip(&a).take(rings) {
                assert!((te - ta).to_degrees().abs() < place, "半径 {radius}µm：暗环 {}° 与 {}°", te.to_degrees(), ta.to_degrees());
            }
            // 几段角上的平均：0.2..2°（晕光）、2..8°、8..16°、16..30°
            for (lo, hi) in [(0.2, 2.0), (2.0, 8.0), (8.0, 16.0), (16.0, 30.0)] {
                let band = |v: &[f64]| {
                    let idx: Vec<usize> = (0..angles.len()).filter(|&i| angles[i].to_degrees() >= lo && angles[i].to_degrees() < hi).collect();
                    idx.iter().map(|&i| v[i] * angles[i].sin()).sum::<f64>() / idx.iter().map(|&i| angles[i].sin()).sum::<f64>()
                };
                let (be, ba) = (band(&exact), band(&near));
                eprintln!("    {lo}..{hi}°：Mie {be:.4}，近似 {ba:.4}（{:+.1}%）", (ba / be - 1.0) * 100.0);
                let allowed = if lo < 1.0 { glow } else { level };
                assert!((ba / be - 1.0).abs() < allowed, "半径 {radius}µm {lo}..{hi}°：{ba} vs {be}");
            }
        }
    }

    /// 表：华的第一圈彩环红的在外、蓝的在里；水滴越小环越大
    #[test]
    fn table_rings_in_order() {
        let t = corona_table();
        let fine = CORONA_ANGLE_MAX / CORONA_ANGLES as f64;
        // 第一道暗环以外的第一个亮环：在 1.2..2.4 倍 0.61λ/a 之间（Airy 第一个亮环在 u ≈ 5.1）找最亮的
        let ring = |row: usize, ch: usize| {
            let a = row_radius(row);
            let first = (0.61 * 0.55 / a).to_degrees();
            let (lo, hi) = ((1.2 * first / fine) as usize, ((2.4 * first / fine) as usize).min(CORONA_ANGLES - 1));
            (lo..hi).max_by(|&i, &j| t[row * CORONA_ANGLES + i][ch].partial_cmp(&t[row * CORONA_ANGLES + j][ch]).unwrap()).unwrap()
        };
        let row = 12;
        assert!(ring(row, 0) > ring(row, 2), "红 {} 蓝 {}", ring(row, 0), ring(row, 2));
        assert!(ring(6, 1) > ring(18, 1), "小水滴 {}，大水滴 {}", ring(6, 1), ring(18, 1));
    }
}

#[cfg(test)]
mod probe {
    use super::*;

    /// 调试用：算表要多久；5.5µm（原来手画的华用的 11µm 直径）一行在几个角上的亮度，与原来 optics.wgsl 的 corona 比
    #[test]
    #[ignore]
    fn print_corona() {
        let t0 = std::time::Instant::now();
        let t = corona_table();
        eprintln!("算表 {:?}", t0.elapsed());
        let f = (5.5f64 / CORONA_R_MIN).ln() / (CORONA_R_MAX / CORONA_R_MIN).ln() * (CORONA_ROWS - 1) as f64;
        let (r0, k) = (f as usize, f - f.floor());
        let lum = |c: [f32; 4]| 0.2126 * c[0] as f64 + 0.7152 * c[1] as f64 + 0.0722 * c[2] as f64;
        let old = |deg: f64| {
            let th = deg.to_radians();
            let airy = |d: f64| [0.65, 0.55, 0.45].map(|w: f64| airy_disk(PI * d * th.sin() / w));
            let (a, b, c) = (airy(11.0 * 0.92), airy(11.0), airy(11.0 * 1.08));
            let i: Vec<f64> = (0..3).map(|ch| (a[ch] * 0.3 + b[ch] * 0.4 + c[ch] * 0.3).powf(0.55) * 1.6).collect();
            let fade = 1.0 - { let x = ((deg - 9.0) / 5.0).clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) };
            (0.2126 * i[0] + 0.7152 * i[1] + 0.0722 * i[2]) * fade
        };
        for deg in [0.3, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 14.0, 20.0, 30.0] {
            let j = ((deg / CORONA_ANGLE_MAX) * CORONA_ANGLES as f64) as usize;
            let v = lum(t[r0 * CORONA_ANGLES + j]) * (1.0 - k) + lum(t[(r0 + 1) * CORONA_ANGLES + j]) * k;
            let c = t[r0 * CORONA_ANGLES + j];
            eprintln!("{deg:5}°：新 {v:10.4}（{:.3} {:.3} {:.3}）  旧 {:.4}", c[0], c[1], c[2], old(deg));
        }
    }
}
