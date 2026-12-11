//! 大气折射：视线穿过越往上越稀的空气，一路往下弯。在 CPU 上沿一条条视线追过去，算成一张一维的表（接在彩虹、华的表下面，
//! 见 drops.rs 的 rainbow_bits），交给显卡（composite.wgsl 的 bent）：看向仰角 e 的那个像素，光其实是从哪个方向来的。
//!
//! - 空气一层层同心的球壳（贴海面几厘米一层，往上越来越厚，到 80 km），每层里折射率不变、光走直线，层与层之间按 Snell 折一下：
//!   球面分层里 n·r·cos ε 沿光线不变（Bouguer），每一步都是精确的，转不过去（cos 大于 1）就是全反射，视线掉头；
//! - 折射率按 Edlén 的色散公式，随气压、温度（理想气体）变；红、绿、蓝（610、550、465 nm）各追一遍，太阳上缘绿、下缘红，
//!   贴着地平线时各色差出半角分来（绿闪要再靠蜃景放大）；
//! - 温度：标准大气（地面 15 °C，每千米降 6.5 K，11 km 以上不变），加一层贴着海面、比上面暖的空气（下蜃景）：
//!   暖层里折射率反而往下变小，往地平线下一点看的视线擦着它被往上弯回去，看到的是天——蜃景线下面一条倒过来的天，
//!   岛的脚被藏起来，底下挂着倒像，落日的下缘碰到蜃景线时和倒像连成 Ω；
//! - 地平线附近太阳被压扁：下缘比上缘多抬起四分之一个太阳那么多。
//!
//! 表：横轴是看过去的仰角 REFRACT_LO..REFRACT_HI，两行：
//! - 第一行：出了大气以后的方向（相机坐标里的仰角）减 e，绿的在 g，红、蓝减去绿的放在 r、b（小量单独放，半精度存得下）；a 为这条视线看到的是天（1）还是海（0）；
//! - 第二行：打到海面的视线换成画面里平的海面上同一个落点的方向（相机高 h、落在 d 远：−atan(h/d)），减 e，在 r。
//!   着色器里的海面是平的（没有地球的弧度），表把它对上真的落点；g 为景物（天光、云、山）该按哪个方向画，减 e（见 Bending::scene）。
//!
//! REFRACT_HI 以上折射按 cot e 往下掉（着色器里接着按这个外推），REFRACT_LO 以下的海面视线弯得可以不计

use crate::drops::BOW_ANGLES;

/// 横轴：看过去的仰角 REFRACT_LO..REFRACT_HI 度，与彩虹的表同宽（格心）
pub(crate) const REFRACT_ANGLES: usize = BOW_ANGLES;
pub(crate) const REFRACT_LO: f64 = -3.0;
pub(crate) const REFRACT_HI: f64 = 12.0;
/// 地球半径（米）
const EARTH: f64 = 6_371_000.0;
/// 大气的顶（米）：再往上折射率与 1 差不到 1e-8
const TOP: f64 = 80_000.0;
/// 球壳：第 k 层的底在 SHELL_C·(SHELL_G^k − 1) 米
const SHELL_C: f64 = 0.05;
const SHELL_G: f64 = 1.04;
/// 一条视线最多走多少步（困在逆温层里来回弹的视线当作贴着地平线出去）
const MAX_STEPS: usize = 20_000;
/// 红、绿、蓝取的波长（nm）
const WAVES: [f64; 3] = [610.0, 550.0, 465.0];

/// 这一幕的空气
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Air {
    /// 相机离海面多高（米）
    pub camera_m: f64,
    /// 海面上的气温（K）与气压（hPa）
    pub ground_k: f64,
    pub pressure_hpa: f64,
    /// 贴着海面的暖层：比标准大气暖多少（K，海面上），按 exp(−z / surface_m) 往上淡掉
    pub surface_k: f64,
    pub surface_m: f64,
}

impl Air {
    /// 标准大气，相机在 camera_m 高
    pub(crate) fn standard(camera_m: f64) -> Self {
        Self { camera_m, ground_k: 288.15, pressure_hpa: 1013.25, surface_k: 0.0, surface_m: 1.0 }
    }

    fn temperature(&self, z: f64) -> f64 {
        self.ground_k - 0.0065 * z.min(11_000.0) + self.surface_k * (-z / self.surface_m.max(1e-3)).exp()
    }

    /// 气压（hPa）：标准大气的静力平衡（暖层很薄，对气压的影响不计）
    fn pressure(&self, z: f64) -> f64 {
        let t11 = self.ground_k - 0.0065 * 11_000.0;
        let p11 = self.pressure_hpa * (t11 / self.ground_k).powf(5.2559);
        if z < 11_000.0 {
            self.pressure_hpa * (1.0 - 0.0065 * z / self.ground_k).powf(5.2559)
        } else {
            p11 * (-(z - 11_000.0) * 9.80665 / (287.053 * t11)).exp()
        }
    }

    /// z 米高处波长 nm 的折射率减 1：Edlén（1953）的标准空气（15 °C、1013.25 hPa），按密度（P/T）缩放
    fn refractivity(&self, z: f64, nm: f64) -> f64 {
        let s2 = (1000.0 / nm).powi(2);
        let standard = 1e-8 * (6432.8 + 2_949_810.0 / (146.0 - s2) + 25_540.0 / (41.0 - s2));
        standard * (self.pressure(z) / 1013.25) * (288.15 / self.temperature(z))
    }
}

/// 一条视线的去处
#[derive(Clone, Copy, Debug)]
enum Fate {
    /// 出了大气：方向在相机坐标里的仰角（弧度）
    Sky(f64),
    /// 打到海面：沿海面离相机多远（米）
    Sea(f64),
}

/// 一个波长的球壳：r[k] 为第 k 层的底（半径），n[k] 为这一层的折射率
struct Shells {
    r: Vec<f64>,
    n: Vec<f64>,
}

impl Shells {
    fn new(air: &Air, nm: f64) -> Self {
        let mut z = vec![0.0];
        while *z.last().unwrap() < TOP {
            z.push(SHELL_C * (SHELL_G.powi(z.len() as i32) - 1.0));
        }
        let r = z.iter().map(|z| EARTH + z).collect();
        let n = z.windows(2).map(|w| 1.0 + air.refractivity(0.5 * (w[0] + w[1]), nm)).collect();
        Self { r, n }
    }

    /// 从相机（离海面 camera_m）往仰角 e 看：一层层走直线、在层的边上折，直到出了大气或打到海面。
    /// 直线上 r·cos ε 不变；直线在相机坐标里方向不变，所以绕地心转过的角 φ 等于 ε 的变化，出了大气的方向是 ε − φ
    fn trace(&self, camera_m: f64, e: f64) -> Fate {
        let top = self.n.len();
        let mut r = EARTH + camera_m;
        let mut i = self.r.partition_point(|&x| x <= r).saturating_sub(1).min(top - 1);
        let (mut eps, mut phi) = (e, 0.0);
        for _ in 0..MAX_STEPS {
            let l = r * eps.cos();
            if eps < 0.0 && l < self.r[i] {
                // 往下打到这一层的底
                let next = -(l / self.r[i]).min(1.0).acos();
                phi += next - eps;
                r = self.r[i];
                if i == 0 {
                    return Fate::Sea(EARTH * phi);
                }
                let c = self.n[i] * next.cos() / self.n[i - 1];
                if c > 1.0 {
                    eps = -next;
                } else {
                    eps = -c.acos();
                    i -= 1;
                }
            } else {
                // 往上（或过了最低点以后）走到这一层的顶
                let next = (l / self.r[i + 1]).min(1.0).acos();
                phi += next - eps;
                r = self.r[i + 1];
                let to = if i + 1 == top { 1.0 } else { self.n[i + 1] };
                let c = self.n[i] * next.cos() / to;
                if c > 1.0 {
                    eps = -next;
                } else if i + 1 == top {
                    return Fate::Sky(c.acos() - phi);
                } else {
                    eps = c.acos();
                    i += 1;
                }
            }
        }
        Fate::Sky(0.0)
    }
}

/// 这一幕的表，CPU 上也留一份（反算太阳看上去在哪）
pub(crate) struct Bending {
    /// 每格：出了大气的方向减 e（红、绿、蓝，弧度），看到的是天（1）还是海（0）
    sky: Vec<[f64; 4]>,
    /// 每格：打到海面的视线在平海面上的等效方向减 e
    sea: Vec<f64>,
    /// 每格：景物（天光、云、山）该按哪个方向画，减 e。着色器里的天空、云层、山本来就是按看上去的方向画的
    /// （天空视图的查找表是直线算的，地平线在几何的位置），标准大气下它们不用动，只有太阳、星星这些无穷远的按出了大气的方向放；
    /// 暖层把视线多弯的那一部分才要挪：出了大气的方向在标准大气里看上去在哪（Bending::apparent），蜃景里的倒像就是这样翻上去的
    scene: Vec<f64>,
}

/// 第 j 格看过去的仰角（弧度）
fn cell(j: usize) -> f64 {
    (REFRACT_LO + (REFRACT_HI - REFRACT_LO) * (j as f64 + 0.5) / REFRACT_ANGLES as f64).to_radians()
}

impl Bending {
    pub(crate) fn new(air: &Air) -> Self {
        let shells: Vec<Shells> = WAVES.iter().map(|&nm| Shells::new(air, nm)).collect();
        let mut sky = vec![[0.0f64; 4]; REFRACT_ANGLES];
        let mut sea = vec![f64::NAN; REFRACT_ANGLES];
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let per = REFRACT_ANGLES.div_ceil(threads);
        std::thread::scope(|scope| {
            for (t, (sky, sea)) in sky.chunks_mut(per).zip(sea.chunks_mut(per)).enumerate() {
                let shells = &shells;
                scope.spawn(move || {
                    for (k, (s, w)) in sky.iter_mut().zip(sea.iter_mut()).enumerate() {
                        let e = cell(t * per + k);
                        let fates = [0, 1, 2].map(|ch| shells[ch].trace(air.camera_m, e));
                        match fates[1] {
                            Fate::Sky(g) => {
                                let d = g - e;
                                let other = |f: Fate| if let Fate::Sky(x) = f { x - e - d } else { 0.0 };
                                *s = [other(fates[0]), d, other(fates[2]), 1.0];
                            }
                            Fate::Sea(dist) => {
                                *s = [f64::NAN, f64::NAN, f64::NAN, 0.0];
                                *w = -(air.camera_m / dist.max(1e-6)).atan() - e;
                            }
                        }
                    }
                });
            }
        });
        // 天的一行在海的格子里、海的一行在天的格子里取最近的有效值：显卡在两格之间线性插值，交界处不插进没有意义的数
        let mut scene = vec![0.0; REFRACT_ANGLES];
        if air.surface_k != 0.0 {
            let plain = Self::new(&Air { surface_k: 0.0, ..*air });
            // 标准大气里海平线以上出去的方向随 e 单调增：二分
            let start = plain.sky.iter().rposition(|c| c[3] < 0.5).map_or(0, |j| j + 1);
            let out: Vec<f64> = (start..REFRACT_ANGLES).map(|j| cell(j) + plain.sky[j][1]).collect();
            let back = |t: f64| -> f64 {
                if t <= out[0] {
                    return cell(start);
                }
                if t >= out[out.len() - 1] {
                    return plain.apparent(t);
                }
                let k = out.partition_point(|&x| x < t);
                let f = (t - out[k - 1]) / (out[k] - out[k - 1]);
                cell(start + k - 1) + (cell(start + k) - cell(start + k - 1)) * f
            };
            for (j, (c, v)) in sky.iter().zip(scene.iter_mut()).enumerate() {
                let e = cell(j);
                *v = if c[3] > 0.5 { back(e + c[1]) - e } else { f64::NAN };
            }
            fill_nearest(&mut scene, |v| v.is_finite(), |_, from| *from);
        }
        fill_nearest(&mut sky, |c| c[1].is_finite(), |c, from| [from[0], from[1], from[2], c[3]]);
        fill_nearest(&mut sea, |v| v.is_finite(), |_, from| *from);
        Self { sky, sea, scene }
    }

    /// 没有大气：直着看过去，地平线以下是海（相机贴着海面）。表还没算好时先放这个
    pub(crate) fn identity() -> Self {
        let sky = (0..REFRACT_ANGLES).map(|j| [0.0, 0.0, 0.0, if cell(j) >= 0.0 { 1.0 } else { 0.0 }]).collect();
        Self { sky, sea: vec![0.0; REFRACT_ANGLES], scene: vec![0.0; REFRACT_ANGLES] }
    }

    /// 两行，按 Rgba16Float 的位（行优先）：第二行 r 为海面、g 为景物
    pub(crate) fn bits(&self) -> Vec<u16> {
        let f = |v: f64| half::f16::from_f32(v as f32).to_bits();
        self.sky.iter().flat_map(|c| c.map(f)).chain(self.sea.iter().zip(&self.scene).flat_map(|(&v, &w)| [f(v), f(w), 0, f(1.0)])).collect()
    }

    /// 看过去仰角 e 的那条视线出了大气的方向（绿光，弧度）。REFRACT_HI 以上按 cot e 外推，同着色器
    fn seen(&self, e: f64) -> f64 {
        let hi = REFRACT_HI.to_radians();
        if e > hi {
            return e + self.sky[REFRACT_ANGLES - 1][1] * hi.tan() / e.tan();
        }
        let f = ((e.to_degrees() - REFRACT_LO) / (REFRACT_HI - REFRACT_LO) * REFRACT_ANGLES as f64 - 0.5).clamp(0.0, (REFRACT_ANGLES - 1) as f64);
        let j = (f as usize).min(REFRACT_ANGLES - 2);
        let t = f - j as f64;
        e + self.sky[j][1] * (1.0 - t) + self.sky[j + 1][1] * t
    }

    /// 天上真正在仰角 truth（弧度）的东西（太阳）看上去在哪：从高处往下找第一个对上的（蜃景下面倒过来的像不算）。
    /// 比看得到的最低处还低时取那里
    pub(crate) fn apparent(&self, truth: f64) -> f64 {
        let hi = REFRACT_HI.to_radians();
        if truth > self.seen(hi) {
            let mut e = truth;
            for _ in 0..4 {
                e = truth - (self.seen(e) - e);
            }
            return e;
        }
        let mut was = (hi, self.seen(hi));
        for j in (0..REFRACT_ANGLES).rev() {
            if self.sky[j][3] < 0.5 {
                break;
            }
            let e = cell(j);
            let s = self.seen(e);
            if s <= truth {
                let t = (truth - s) / (was.1 - s).max(1e-12);
                return e + (was.0 - e) * t;
            }
            if s > was.1 {
                // 过了蜃景线（再往下是倒像）
                break;
            }
            was = (e, s);
        }
        was.0
    }

    /// 地平线一带的范围（看过去的仰角，弧度）：从海与天的交界（最上面的那个）到蜃景线（往下看时出去的方向开始往回走的地方）。
    /// 热空气抖动只在这一带
    pub(crate) fn horizon_band(&self) -> (f64, f64) {
        let mut sea_top = None;
        for j in (0..REFRACT_ANGLES).rev() {
            if self.sky[j][3] < 0.5 {
                sea_top = Some(j);
                break;
            }
        }
        let low = sea_top.map_or(REFRACT_LO.to_radians(), |j| cell(j + 1));
        let start = sea_top.map_or(0, |j| j + 1);
        // 蜃景线：天的这一段里出去的方向最低的地方
        let fold = (start..REFRACT_ANGLES).min_by(|&a, &b| self.seen(cell(a)).partial_cmp(&self.seen(cell(b))).unwrap()).map_or(low, cell);
        (low, fold.max(low))
    }
}

/// 把无效的格子换成最近的有效格子的值（keep 决定留下自己的哪些分量）
fn fill_nearest<T: Copy>(v: &mut [T], valid: impl Fn(&T) -> bool, keep: impl Fn(&T, &T) -> T) {
    let ok: Vec<bool> = v.iter().map(&valid).collect();
    if !ok.iter().any(|&x| x) {
        return;
    }
    let src = v.to_vec();
    for j in 0..v.len() {
        if ok[j] {
            continue;
        }
        let near = (1..v.len()).find_map(|d| [j.checked_sub(d), Some(j + d).filter(|&k| k < v.len())].into_iter().flatten().find(|&k| ok[k])).unwrap();
        v[j] = keep(&src[j], &src[near]);
    }
}

/// 太阳贴着地平线时竖直方向被压扁成多少（看上去的高 ÷ 宽）：下缘在看过去的仰角 lower（弧度），角半径 radius
#[cfg(test)]
fn squash(b: &Bending, lower: f64, radius: f64) -> f64 {
    let truth = b.seen(lower) + radius;
    let top = b.apparent(truth + radius);
    (top - lower) / (2.0 * radius)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bennett（1982）的天文折射，看过去的高度 h（度），10 °C、1010 hPa：R = cot(h + 7.31/(h + 4.4)) 角分，到 0.07′
    fn bennett(h: f64) -> f64 {
        1.0 / (h + 7.31 / (h + 4.4)).to_radians().tan()
    }

    /// 标准大气、相机贴着海面：
    /// - 高处的折射是 (n₀ − 1)·cot h（差不到千分之五）；
    /// - 各个高度与 Bennett 的经验公式差不到 3.5%（量出来地平线上 33.9′ 对 34.5′，45° 处 0.966′ 对 0.995′：
    ///   Bennett 的公式比 Edlén 的折射率按 10 °C、1010 hPa 算出来的 (n₀ − 1) 大 3%，形状一样）；
    /// - 蓝的比红的弯得多，按 (n−1) 的比例
    #[test]
    fn matches_astronomical_refraction() {
        let air = Air { camera_m: 0.0, ground_k: 283.15, pressure_hpa: 1010.0, surface_k: 0.0, surface_m: 1.0 };
        let shells = Shells::new(&air, 550.0);
        for h in [0.0, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 45.0] {
            let Fate::Sky(seen) = shells.trace(0.0, f64::to_radians(h)) else { panic!("{h}° 打到了海面") };
            let r = (h.to_radians() - seen).to_degrees() * 60.0;
            eprintln!("{h}°：{r:.3}′，Bennett {:.3}′", bennett(h));
            assert!((r / bennett(h) - 1.0).abs() < 0.035, "{h}°：{r}′ vs {}′", bennett(h));
            if h == 45.0 {
                let k = (r / 60.0).to_radians() / air.refractivity(0.0, 550.0);
                assert!((k - 1.0).abs() < 5e-3, "45° 处折射 / (n₀ − 1) = {k}");
            }
        }
        let at = |nm: f64| { let Fate::Sky(s) = Shells::new(&air, nm).trace(0.0, 5f64.to_radians()) else { panic!() }; 5f64.to_radians() - s };
        let ratio = at(465.0) / at(610.0);
        let expect = air.refractivity(0.0, 465.0) / air.refractivity(0.0, 610.0);
        assert!((ratio - expect).abs() < 1e-3, "{ratio} vs {expect}");
    }

    /// 球壳再分细一倍，折射变不到 2e-5 弧度（4″，量出来地平线上 2.7″）：分层的误差
    #[test]
    fn shells_are_fine_enough() {
        let air = Air::standard(2.0);
        let coarse = Shells::new(&air, 550.0);
        // 每层劈成两半
        let mut fine = Shells { r: vec![], n: vec![] };
        for k in 0..coarse.n.len() {
            let mid = 0.5 * (coarse.r[k] + coarse.r[k + 1]);
            fine.r.extend([coarse.r[k], mid]);
            fine.n.extend([1.0 + air.refractivity(0.5 * (coarse.r[k] + mid) - EARTH, 550.0), 1.0 + air.refractivity(0.5 * (mid + coarse.r[k + 1]) - EARTH, 550.0)]);
        }
        fine.r.push(*coarse.r.last().unwrap());
        for h in [0.0, 0.3, 2.0] {
            let (Fate::Sky(a), Fate::Sky(b)) = (coarse.trace(2.0, f64::to_radians(h)), fine.trace(2.0, f64::to_radians(h))) else { panic!() };
            assert!((a - b).abs() < 2e-5, "{h}°：{a} vs {b}");
        }
    }

    /// 太阳下缘贴着地平线时被压扁到 0.8 多一点（教科书上 32′ 的太阳竖着只剩 26′ 上下）
    #[test]
    fn setting_sun_is_flattened() {
        let b = Bending::new(&Air::standard(2.0));
        let radius = 0.2665f64.to_radians();
        let k = squash(&b, 0.0, radius);
        eprintln!("压扁到 {k:.3}");
        assert!(k > 0.78 && k < 0.88, "{k}");
        // 高处几乎不压扁（10° 处 0.992）
        assert!(squash(&b, 10f64.to_radians(), radius) > 0.985);
    }

    /// 暖的海面：蜃景线下面有一段看出去的方向倒着走（倒像），再往下才是海；没有暖层时没有倒像
    #[test]
    fn warm_sea_makes_an_inferior_mirage() {
        let warm = Bending::new(&Air { surface_k: 6.0, surface_m: 4.0, ..Air::standard(30.0) });
        let (low, fold) = warm.horizon_band();
        eprintln!("海天交界 {:.4}°，蜃景线 {:.4}°；蜃景线处看出去 {:.4}°，交界处 {:.4}°", low.to_degrees(), fold.to_degrees(), warm.seen(fold).to_degrees(), warm.seen(low).to_degrees());
        assert!(fold - low > 0.05f64.to_radians(), "倒像只有 {}°", (fold - low).to_degrees());
        // 倒像：往下看，出去的方向反而往上
        assert!(warm.seen(low + 0.2 * (fold - low)) > warm.seen(fold));
        let plain = Bending::new(&Air::standard(30.0));
        let (low, fold) = plain.horizon_band();
        assert!(fold - low < 0.01f64.to_radians(), "没有暖层也有 {}° 的倒像", (fold - low).to_degrees());
        // 30 米高看出去，海平线比水平低（地球的弧度），折射让它浅一点：几何的 0.176°，折射后 0.16° 上下
        eprintln!("海平线 {:.4}°", low.to_degrees());
        assert!(low < -0.12f64.to_radians() && low > -0.176f64.to_radians());
    }

    /// 打到海面的视线在平的海面上落在同一个距离；表的两行没有 NaN
    #[test]
    fn sea_row_lands_where_the_ray_hits() {
        let air = Air::standard(30.0);
        let b = Bending::new(&air);
        assert!(b.sky.iter().all(|c| c.iter().all(|v| v.is_finite())) && b.sea.iter().all(|v| v.is_finite()));
        let e = -1f64.to_radians();
        let Fate::Sea(d) = Shells::new(&air, 550.0).trace(30.0, e) else { panic!() };
        let j = ((e.to_degrees() - REFRACT_LO) / (REFRACT_HI - REFRACT_LO) * REFRACT_ANGLES as f64) as usize;
        let flat = cell(j) + b.sea[j];
        assert!((30.0 / (-flat).tan() - d).abs() < 0.01 * d, "平海面上 {}，真的 {d}", 30.0 / (-flat).tan());
    }

    /// 景物：标准大气下不挪；暖海面上蜃景线以上几乎不挪，倒像那一段翻到海平线以上的天（往下看，景物的方向反而往上）
    #[test]
    fn scenery_flips_in_the_mirage() {
        let plain = Bending::new(&Air::standard(30.0));
        assert!(plain.scene.iter().all(|&v| v == 0.0));
        let warm = Bending::new(&Air { surface_k: 6.0, surface_m: 4.0, ..Air::standard(30.0) });
        let (low, fold) = warm.horizon_band();
        let at = |e: f64| { let j = ((e.to_degrees() - REFRACT_LO) / (REFRACT_HI - REFRACT_LO) * REFRACT_ANGLES as f64) as usize; cell(j) + warm.scene[j] };
        assert!((at(1f64.to_radians()) - 1f64.to_radians()).abs() < 1e-4, "{}", at(1f64.to_radians()).to_degrees());
        let (top, bottom) = (at(fold - 0.1 * (fold - low)), at(low + 0.1 * (fold - low)));
        eprintln!("倒像：蜃景线下 {:.4}°，海天交界上 {:.4}°", top.to_degrees(), bottom.to_degrees());
        assert!(bottom > top, "倒像没有翻过来：{bottom} vs {top}");
        // 倒像里的景物都在标准大气的海平线以上（是天、是岛的上半截）
        assert!(top > plain.horizon_band().0);
    }

    /// 太阳看上去比真的高：地平线上半度多
    #[test]
    fn sun_is_lifted() {
        let b = Bending::new(&Air::standard(2.0));
        let lift = (b.apparent(0.0) - 0.0).to_degrees();
        eprintln!("真高度 0° 的太阳看上去在 {lift:.3}°");
        assert!(lift > 0.45 && lift < 0.65, "{lift}");
    }
}

#[cfg(test)]
mod probe {
    use super::*;

    /// 调试用：几种暖层下地平线一带的范围、蜃景线处出去的方向、算表的时间
    #[test]
    #[ignore]
    fn print_band() {
        for (k, m) in [(0.0, 1.0), (4.0, 3.0), (8.0, 3.0), (8.0, 1.5), (12.0, 3.0)] {
            let t0 = std::time::Instant::now();
            let b = Bending::new(&Air { surface_k: k, surface_m: m, ..Air::standard(30.0) });
            let dt = t0.elapsed();
            let (low, fold) = b.horizon_band();
            eprintln!("{k} K / {m} m：交界 {:.3}° 蜃景线 {:.3}°（宽 {:.3}°），蜃景线处出去 {:.3}°，太阳真高 0° 看上去 {:.3}°，算表 {dt:?}",
                low.to_degrees(), fold.to_degrees(), (fold - low).to_degrees(), b.seen(fold).to_degrees(), b.apparent(0.0).to_degrees());
        }
    }
}
