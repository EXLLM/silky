//! 卷云里冰晶的晕与弧：一颗颗六棱柱按几种取向随机摆好，光线一条条追过去（蒙特卡洛）。
//! 入射面按投影面积取，每碰到一个面按 Fresnel 的反射率随机反射或折射（偏振取平均），波长在 400..700nm 里随机取、按 CIE 配色函数记颜色，
//! 太阳光盘上随机取一点。出来的方向记在一张以太阳为准的图上：横轴离太阳的方位差 0..180°（两边对称，折成一半），纵轴仰角 0..90°。
//! 22° 晕、幻日、环天顶弧……按光线走过哪几个面分开记（Path::feature），设置里各自一个开关。
//! 取向与太阳的高度有关（片晶、柱晶），太阳高度变了 RESTEP 以上就在后台重算（Baker）

use std::f64::consts::PI;
use std::sync::mpsc;
use std::sync::Mutex;

use crate::drops::{cie_rgb, displayable, fresnel_sp, SUN_RADIUS};
use crate::IceTune;

/// 图的横轴（离太阳的方位差 0..180°）、纵轴（仰角 0..90°）各几格：0.25° 一格
pub(crate) const HALO_AZ: usize = 720;
pub(crate) const HALO_EL: usize = 360;
const TEXELS: usize = HALO_AZ * HALO_EL;
/// 太阳高度变了多少度就重算（之间着色器把整张跟着上下挪）
pub(crate) const RESTEP: f64 = 0.5;

/// 分开记的现象，顺序同 [`Baker::bits`] 的开关
pub(crate) const HALO22: usize = 0;
pub(crate) const HALO46: usize = 1;
/// 柱晶的上下切弧、外接晕
pub(crate) const ARCS: usize = 2;
pub(crate) const PARRY: usize = 3;
pub(crate) const SUNDOG: usize = 4;
pub(crate) const RING: usize = 5;
pub(crate) const ZENITH: usize = 6;
pub(crate) const HORIZON: usize = 7;
pub(crate) const PILLAR: usize = 8;
/// 片晶在两个柱面上反射：幻日环上离太阳 120° 的两个亮点
pub(crate) const SUNDOG120: usize = 9;
/// 柱晶的 90° 棱镜：上下侧弧
pub(crate) const LATERAL: usize = 10;
pub(crate) const FEATURES: usize = 11;

/// 冰晶怎么摆
#[derive(Clone, Copy, PartialEq, Debug)]
enum Habit {
    /// 随便转
    Random,
    /// 片晶：c 轴（六棱柱的轴）竖直，绕轴随便转
    Plate,
    /// 柱晶：c 轴水平、方位随便，绕轴随便转
    Column,
    /// 柱晶，而且上下两个柱面是水平的（帕里取向）
    Parry,
}

/// 一种冰晶：怎么摆、高与对边宽之比、c 轴偏离应有方向的标准差（度）、帕里取向绕轴转偏多少（度）、追多少条光线
struct Kind {
    habit: Habit,
    ratio: f64,
    tilt: f64,
    spin: f64,
    rays: usize,
    /// 只记这几种现象（别的光是云自己的散射，scene.wgsl 的卷云已经按相函数画了）
    keep: &'static [usize],
}

/// 预设里的五个数（Optics::ice）依次对应这五种，样子按设置（IceTune）。
/// 片晶默认取厚的（高是宽的一半）：薄片（0.2）的光从柱面进来，没走到隔一个的柱面就从底面漏出去，太阳高过 25° 就没有幻日了。
/// 光柱是另一群晃得厉害的大片晶（几度）：只记底面、顶面的反射，它们的幻日糊成一片，不记
fn kinds(t: &IceTune) -> [Kind; 5] {
    let f = |v: f32| f64::from(v).max(0.0);
    [
        Kind { habit: Habit::Random, ratio: 1.0, tilt: 0.0, spin: 0.0, rays: 6_000_000, keep: &[HALO22, HALO46] },
        Kind { habit: Habit::Plate, ratio: f(t.plate_ratio).max(0.05), tilt: f(t.plate_tilt), spin: 0.0, rays: 6_000_000, keep: &[SUNDOG, RING, ZENITH, HORIZON, PILLAR, SUNDOG120] },
        Kind { habit: Habit::Column, ratio: f(t.column_ratio).max(0.05), tilt: f(t.column_tilt), spin: 0.0, rays: 6_000_000, keep: &[ARCS, LATERAL, RING] },
        Kind { habit: Habit::Parry, ratio: f(t.column_ratio).max(0.05), tilt: f(t.column_tilt), spin: f(t.parry_spin), rays: 4_000_000, keep: &[PARRY, RING] },
        Kind { habit: Habit::Plate, ratio: 0.15, tilt: f(t.pillar_tilt), spin: 0.0, rays: 2_000_000, keep: &[PILLAR] },
    ]
}

/// 这一幕原本没有的冰晶，设置里调过 1 倍才加进来：2 倍时是随机取向的这么多分之一（光柱的大片晶一半，有取向的百分之一）
const TYPICAL: [f64; 5] = [1.0, 0.01, 0.01, 0.01, 0.5];

/// 预设的冰晶有多少（Optics::ice）乘上设置里的倍数
pub(crate) fn amounts(preset: [f32; 5], times: [f32; 5]) -> [f64; 5] {
    let base = f64::from(preset[0]);
    std::array::from_fn(|k| {
        let (p, t) = (f64::from(preset[k]), f64::from(times[k]).max(0.0));
        if p > 0.0 { p * t } else { TYPICAL[k] * base * (t - 1.0).max(0.0) }
    })
}

/// 冰（寻常光）在波长 nm 处的折射率：柯西公式过 589nm 的 1.3098 与 400nm 的 1.319
pub(crate) fn ice_index(nm: f64) -> f64 {
    1.30194 + 2730.0 / (nm * nm)
}

// ———— 小工具 ————

type V = [f64; 3];

fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn add(a: V, b: V, k: f64) -> V {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}

fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: V) -> V {
    let l = dot(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

/// xorshift64*：每个线程一个，种子分开
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        let u = self.next().max(1e-300);
        (-2.0 * u.ln()).sqrt() * (2.0 * PI * self.next()).cos()
    }
}

// ———— 六棱柱 ————

/// 柱面法线离 x 轴 0°、60°……，到中心的距离（外接圆半径取 1）；两个底面在 ±half
const APOTHEM: f64 = 0.866_025_403_784_438_6;

struct Prism {
    normals: [V; 8],
    dist: [f64; 8],
    area: [f64; 8],
    half: f64,
}

impl Prism {
    fn new(ratio: f64) -> Self {
        let half = ratio * 2.0 * APOTHEM * 0.5;
        let mut normals = [[0.0; 3]; 8];
        let mut dist = [APOTHEM; 8];
        let mut area = [2.0 * half; 8];
        for (k, n) in normals.iter_mut().enumerate().take(6) {
            let a = k as f64 * PI / 3.0;
            *n = [a.cos(), a.sin(), 0.0];
        }
        normals[6] = [0.0, 0.0, 1.0];
        normals[7] = [0.0, 0.0, -1.0];
        dist[6] = half;
        dist[7] = half;
        area[6] = 1.5 * 3f64.sqrt();
        area[7] = area[6];
        Self { normals, dist, area, half }
    }

    /// 面 f 上均匀的一点
    fn point(&self, f: usize, rng: &mut Rng) -> V {
        if f < 6 {
            let n = self.normals[f];
            let s = rng.next() - 0.5;
            return [n[0] * APOTHEM - n[1] * s, n[1] * APOTHEM + n[0] * s, (rng.next() * 2.0 - 1.0) * self.half];
        }
        loop {
            let (x, y) = ((rng.next() * 2.0 - 1.0) * APOTHEM, rng.next() * 2.0 - 1.0);
            if (0..3).all(|k| dot([x, y, 0.0], self.normals[k]).abs() <= APOTHEM) {
                return [x, y, self.dist[f] * self.normals[f][2]];
            }
        }
    }
}

/// 光线走过的面：进来、出去的面（0..6 柱面，6 顶、7 底），里面在柱面、底面上各反射了几次；outside 为在进来那个面上就反射掉了
#[derive(Clone, Copy, Debug)]
struct Path {
    entry: usize,
    exit: usize,
    side: u32,
    base: u32,
    outside: bool,
}

impl Path {
    /// 这条光算哪种现象（None 为云自己的散射：直穿过去、走了很多次反射的）
    fn feature(&self, habit: Habit) -> Option<usize> {
        let prism = |f: usize| f < 6;
        if self.outside {
            // 片晶的柱面、柱晶的底面是竖直的：照出来的光高度不变，是幻日环；片晶的底面、顶面是水平的：光柱
            return match (habit, prism(self.entry)) {
                (Habit::Plate, true) | (Habit::Column | Habit::Parry, false) => Some(RING),
                (Habit::Plate, false) => Some(PILLAR),
                _ => None,
            };
        }
        if self.side + self.base == 0 {
            // 隔一个面的两个柱面夹 60°（相邻的夹 120°，光出不来；相对的平行，直穿过去）
            let sixty = prism(self.entry) && prism(self.exit) && matches!((self.entry + 6 - self.exit) % 6, 2 | 4);
            let ninety = prism(self.entry) != prism(self.exit);
            return match habit {
                Habit::Random if sixty => Some(HALO22),
                Habit::Random if ninety => Some(HALO46),
                Habit::Plate if sixty => Some(SUNDOG),
                // 顶面进、柱面出是环天顶弧，柱面进、底面出是环地平弧
                Habit::Plate if ninety => Some(if prism(self.entry) { HORIZON } else { ZENITH }),
                Habit::Column if sixty => Some(ARCS),
                Habit::Column if ninety => Some(LATERAL),
                Habit::Parry if sixty => Some(PARRY),
                _ => None,
            };
        }
        // 里面反射过：只在竖直的面上反射、进出的面是同一类（片晶的柱面、柱晶的底面），出来的光高度不变，是幻日环；
        // 片晶在两个柱面上各反射一次，转过 120°，聚成 120° 幻日；片晶只在底面、顶面上反射，是光柱
        match habit {
            Habit::Plate if self.base == 0 && self.side == 2 && prism(self.entry) == prism(self.exit) => Some(SUNDOG120),
            Habit::Plate if self.base == 0 && prism(self.entry) == prism(self.exit) => Some(RING),
            Habit::Plate if self.side == 0 && !prism(self.entry) && !prism(self.exit) => Some(PILLAR),
            Habit::Column | Habit::Parry if self.side == 0 && prism(self.entry) == prism(self.exit) => Some(RING),
            _ => None,
        }
    }
}

/// 冰晶的三根轴在世界里的方向（x 指向 0 号柱面的法线，z 是 c 轴）
#[derive(Clone, Copy)]
struct Frame([V; 3]);

impl Frame {
    /// c 轴为 c、绕它转 spin
    fn around(c: V, spin: f64) -> Self {
        let any = if c[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let u = unit(cross(any, c));
        let w = cross(c, u);
        let (s, k) = spin.sin_cos();
        Self([add([u[0] * k, u[1] * k, u[2] * k], w, s), add([w[0] * k, w[1] * k, w[2] * k], u, -s), c])
    }

    fn inward(&self, v: V) -> V {
        [dot(v, self.0[0]), dot(v, self.0[1]), dot(v, self.0[2])]
    }

    fn outward(&self, v: V) -> V {
        let [a, b, c] = self.0;
        [a[0] * v[0] + b[0] * v[1] + c[0] * v[2], a[1] * v[0] + b[1] * v[1] + c[1] * v[2], a[2] * v[0] + b[2] * v[1] + c[2] * v[2]]
    }

    fn pick(habit: Habit, tilt: f64, spin_sd: f64, rng: &mut Rng) -> Self {
        let tilt = tilt.to_radians();
        let spin = rng.next() * 2.0 * PI;
        match habit {
            Habit::Random => {
                // 球面上均匀的 c 轴
                let z = rng.next() * 2.0 - 1.0;
                let a = rng.next() * 2.0 * PI;
                let r = (1.0 - z * z).sqrt();
                Self::around([r * a.cos(), z, r * a.sin()], spin)
            }
            Habit::Plate => Self::around(unit([rng.normal() * tilt, 1.0, rng.normal() * tilt]), spin),
            Habit::Column | Habit::Parry => {
                let az = rng.next() * 2.0 * PI;
                let t = rng.normal() * tilt;
                let c = [t.cos() * az.sin(), t.sin(), t.cos() * az.cos()];
                if habit == Habit::Column {
                    return Self::around(c, spin);
                }
                // 0 号柱面的法线朝上（垂直于 c 的平面里的竖直方向），绕轴偏 spin_sd（度）；朝上还是朝下两种一样
                let up = unit(add([0.0, 1.0, 0.0], c, -c[1]));
                let side = cross(c, up);
                let (s, k) = (rng.normal() * spin_sd.to_radians()).sin_cos();
                let x = add([up[0] * k, up[1] * k, up[2] * k], side, s);
                Self([x, cross(c, x), c])
            }
        }
    }
}

/// 一条光线：在冰晶的坐标里，方向 d（朝着走的方向）、折射率 n。出来的方向（冰晶坐标）与走过的面；在里面绕太久的不要
fn trace(prism: &Prism, d: V, n: f64, rng: &mut Rng) -> Option<(V, Path, f64)> {
    let mut lit = [0.0; 8];
    let mut total = 0.0;
    for k in 0..8 {
        lit[k] = prism.area[k] * (-dot(d, prism.normals[k])).max(0.0);
        total += lit[k];
    }
    let mut pick = rng.next() * total;
    let entry = (0..8).find(|&k| {
        pick -= lit[k];
        pick < 0.0 && lit[k] > 0.0
    })?;
    let nf = prism.normals[entry];
    let ci = -dot(d, nf);
    let (rs, rp) = fresnel_sp(ci, n);
    if rng.next() < 0.5 * (rs + rp) {
        return Some((add(d, nf, 2.0 * ci), Path { entry, exit: entry, side: 0, base: 0, outside: true }, total));
    }
    let eta = 1.0 / n;
    let ct = (1.0 - eta * eta * (1.0 - ci * ci)).sqrt();
    let mut d = add([d[0] * eta, d[1] * eta, d[2] * eta], nf, eta * ci - ct);
    let mut p = prism.point(entry, rng);
    let mut path = Path { entry, exit: entry, side: 0, base: 0, outside: false };
    for _ in 0..24 {
        let mut hit = (f64::INFINITY, 8);
        for k in 0..8 {
            let dn = dot(d, prism.normals[k]);
            if dn > 1e-12 {
                let t = (prism.dist[k] - dot(p, prism.normals[k])) / dn;
                if t < hit.0 {
                    hit = (t, k);
                }
            }
        }
        let (t, g) = hit;
        if g == 8 {
            return None;
        }
        p = add(p, d, t.max(0.0));
        let ng = prism.normals[g];
        let ci = dot(d, ng);
        let (rs, rp) = fresnel_sp(ci, eta);
        if rng.next() < 0.5 * (rs + rp) {
            d = add(d, ng, -2.0 * ci);
            if g < 6 {
                path.side += 1;
            } else {
                path.base += 1;
            }
            continue;
        }
        let ct = (1.0 - n * n * (1.0 - ci * ci)).max(0.0).sqrt();
        path.exit = g;
        return Some((add([d[0] * n, d[1] * n, d[2] * n], ng, ct - n * ci), path, total));
    }
    None
}

// ———— 图 ————

/// 每种现象一张图（线性 sRGB），每球面度散射出去的比例：各种冰晶按预设的多少加好
pub(crate) struct Maps {
    /// 按哪个太阳高度（度）算的
    pub(crate) elevation: f64,
    /// 没有冰晶记这种现象的为 None
    pub(crate) layers: Vec<Option<Vec<[f32; 3]>>>,
}

/// 第 j 行的仰角（弧度，格子中心）
fn row_elevation(j: usize) -> f64 {
    (j as f64 + 0.5) / HALO_EL as f64 * 0.5 * PI
}

/// 太阳高度 elevation（度）时，amount 为五种冰晶（kinds）各有多少、样子按 shape：追光线、按现象记。rays 为光线数的倍数（测试里用得少）
pub(crate) fn bake(elevation: f64, amount: [f64; 5], shape: &IceTune, rays: f64) -> Maps {
    let mut layers: Vec<Option<Vec<[f32; 3]>>> = (0..FEATURES).map(|_| None).collect();
    // 400..700nm 均匀取时 CIE 的平均：白光加起来为 1
    let mean = {
        let mut m = [0.0; 3];
        for i in 0..3000 {
            let c = cie_rgb(400.0 + 300.0 * (i as f64 + 0.5) / 3000.0);
            for ch in 0..3 {
                m[ch] += c[ch] / 3000.0;
            }
        }
        m
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).saturating_sub(1).max(1);
    let e = elevation.to_radians();
    let sun = [0.0, e.sin(), e.cos()];
    let (right, up) = ([1.0, 0.0, 0.0], [0.0, e.cos(), -e.sin()]);
    for (index, (kind, &amount)) in kinds(shape).iter().zip(&amount).enumerate() {
        if amount <= 0.0 {
            continue;
        }
        let prism = Prism::new(kind.ratio);
        let count = (kind.rays as f64 * rays).ceil() as usize;
        let per = count.div_ceil(threads);
        // 这种冰晶记的几种现象各一张（顺序同 keep）、挡住的光一共多少（投影面积的和）
        let shared = Mutex::new((vec![vec![[0.0f32; 3]; TEXELS]; kind.keep.len()], 0.0f64));
        std::thread::scope(|scope| {
            for t in 0..threads {
                let (prism, shared) = (&prism, &shared);
                scope.spawn(move || {
                    let mut rng = Rng::new((t as u64 + 1) * 7919 + index as u64 * 104_729 + (elevation * 1e3) as u64);
                    let mut hits: Vec<(usize, f64, f64, [f64; 3])> = Vec::with_capacity(1 << 14);
                    let mut cross = 0.0;
                    let flush = |hits: &mut Vec<(usize, f64, f64, [f64; 3])>, cross: &mut f64| {
                        let mut s = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        s.1 += *cross;
                        *cross = 0.0;
                        for (f, x, y, c) in hits.drain(..) {
                            splat(&mut s.0[f], x, y, c);
                        }
                    };
                    for _ in 0..per {
                        let frame = Frame::pick(kind.habit, kind.tilt, kind.spin, &mut rng);
                        // 光盘上均匀的一点
                        let (r, a) = (SUN_RADIUS.to_radians() * rng.next().sqrt(), rng.next() * 2.0 * PI);
                        let s = unit(add(add(sun, right, r * a.cos()), up, r * a.sin()));
                        let nm = 400.0 + 300.0 * rng.next();
                        let Some((o, path, area)) = trace(prism, frame.inward([-s[0], -s[1], -s[2]]), ice_index(nm), &mut rng) else {
                            continue;
                        };
                        // 这个取向挡住的光有多少（投影面积）：各个取向按它加权
                        cross += area;
                        let Some(f) = path.feature(kind.habit).and_then(|f| kind.keep.iter().position(|&k| k == f)) else {
                            continue;
                        };
                        // 出射的方向反过来是看过去的方向
                        let o = frame.outward(o);
                        let h = (-o[1]).clamp(-1.0, 1.0).asin();
                        if h < 0.0 {
                            continue;
                        }
                        let az = (-o[0]).atan2(-o[2]).abs();
                        let c = cie_rgb(nm);
                        hits.push((f, az / PI * HALO_AZ as f64 - 0.5, h / (0.5 * PI) * HALO_EL as f64 - 0.5, [0, 1, 2].map(|ch| c[ch] / mean[ch] * area)));
                        if hits.len() == hits.capacity() {
                            flush(&mut hits, &mut cross);
                        }
                    }
                    flush(&mut hits, &mut cross);
                });
            }
        });
        let (counts, cross) = shared.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        // 每格的立体角（两边折成一半，算两倍）
        let cell = (PI / HALO_AZ as f64) * (0.5 * PI / HALO_EL as f64) * 2.0;
        for (&f, count) in kind.keep.iter().zip(&counts) {
            let out = layers[f].get_or_insert_with(|| vec![[0.0; 3]; TEXELS]);
            for (j, (o, c)) in out.chunks_mut(HALO_AZ).zip(count.chunks(HALO_AZ)).enumerate() {
                let k = (amount / (cross.max(1e-30) * cell * row_elevation(j).cos())) as f32;
                for (i, o) in o.iter_mut().enumerate() {
                    let c = along(c, j, i);
                    for ch in 0..3 {
                        o[ch] += c[ch] * k;
                    }
                }
            }
        }
    }
    Maps { elevation, layers }
}

/// 第 j 行第 i 格横着平均：越往天顶一格的方位差对着的角越小、落进去的光线越少，平均到真实的角大约一格（0.25°）宽。
/// 方位差 0° 与 180° 两头是对称的，往外按镜像取
fn along(row: &[[f32; 3]], j: usize, i: usize) -> [f32; 3] {
    let r = ((1.0 / row_elevation(j).cos() - 1.0) * 0.5).floor().min(HALO_AZ as f64) as isize;
    if r == 0 {
        return row[i];
    }
    let mut s = [0.0f32; 3];
    for k in i as isize - r..=i as isize + r {
        let m = 2 * HALO_AZ as isize;
        let k = k.rem_euclid(m);
        let c = row[(if k < HALO_AZ as isize { k } else { m - 1 - k }) as usize];
        for ch in 0..3 {
            s[ch] += c[ch];
        }
    }
    s.map(|v| v / (2 * r + 1) as f32)
}

/// 双线性地摊到四格（x、y 为格子坐标，格子中心在整数上）
fn splat(layer: &mut [[f32; 3]], x: f64, y: f64, c: [f64; 3]) {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    for (dx, wx) in [(0, 1.0 - fx), (1, fx)] {
        for (dy, wy) in [(0, 1.0 - fy), (1, fy)] {
            let i = (x0 as isize + dx).clamp(0, HALO_AZ as isize - 1) as usize;
            let j = (y0 as isize + dy).clamp(0, HALO_EL as isize - 1) as usize;
            let w = wx * wy;
            let t = &mut layer[j * HALO_AZ + i];
            for ch in 0..3 {
                t[ch] += (c[ch] * w) as f32;
            }
        }
    }
}

impl Maps {
    /// 开着的那几种现象加起来，按 Rgba16Float 的位（行优先，宽 HALO_AZ）
    pub(crate) fn bits(&self, on: [bool; FEATURES]) -> Vec<u16> {
        (0..TEXELS)
            .flat_map(|t| {
                let mut c = [0.0f64; 3];
                for layer in self.layers.iter().zip(on).filter_map(|(l, on)| l.as_ref().filter(|_| on)) {
                    for ch in 0..3 {
                        c[ch] += f64::from(layer[t][ch]);
                    }
                }
                displayable(c).map(|v| half::f16::from_f32(v).to_bits())
            })
            .collect()
    }
}

/// 后台算图：要的（冰晶的多少与样子、太阳高度）变了就开一个线程，算好了交回来。同时只算一份
#[derive(Default)]
pub(crate) struct Baker {
    /// 手上的图与它的冰晶多少、样子
    have: Option<([f64; 5], IceTune, Maps)>,
    job: Option<([f64; 5], IceTune, mpsc::Receiver<Maps>)>,
    /// 上一次交出去的图用的开关
    shown: Option<[bool; FEATURES]>,
}

/// 样子相同就是同一种冰晶：倍数已经乘进多少里了
fn shape_of(t: IceTune) -> IceTune {
    IceTune { amount: [1.0; 5], ..t }
}

impl Baker {
    /// 每帧调一次。返回要不要换显卡上的那张图（新的位），以及现在那张图是按哪个太阳高度（度）算的（没有图、图不是这些冰晶的为 None）
    pub(crate) fn step(&mut self, amount: [f64; 5], shape: IceTune, elevation: f64, on: [bool; FEATURES]) -> (Option<Vec<u16>>, Option<f64>) {
        if amount.iter().all(|&a| a <= 0.0) {
            return (None, None);
        }
        let shape = shape_of(shape);
        let mut fresh = false;
        if let Some((.., rx)) = &self.job {
            match rx.try_recv() {
                Ok(maps) => {
                    let (a, s, _) = self.job.take().expect("有");
                    self.have = Some((a, s, maps));
                    fresh = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.job = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if !self.ready(amount, shape, elevation) && self.job.is_none() {
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("silky-halos".into())
                .spawn(move || {
                    let _ = tx.send(bake(elevation, amount, &shape, 1.0));
                })
                .expect("开线程");
            self.job = Some((amount, shape, rx));
        }
        let Some((a, s, maps)) = &self.have else {
            return (None, None);
        };
        let same = *a == amount && *s == shape;
        let upload = (fresh || self.shown != Some(on)).then(|| {
            self.shown = Some(on);
            maps.bits(on)
        });
        (upload, same.then_some(maps.elevation))
    }

    /// 要的图算好了（没有冰晶也算）
    pub(crate) fn ready(&self, amount: [f64; 5], shape: IceTune, elevation: f64) -> bool {
        let shape = shape_of(shape);
        amount.iter().all(|&a| a <= 0.0) || self.have.as_ref().is_some_and(|(a, s, m)| *a == amount && *s == shape && (m.elevation - elevation).abs() <= RESTEP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 离太阳 theta（度）、方位差 az（度）、仰角 h（度）那一格的绿通道
    fn at(layer: &[[f32; 3]], az: f64, h: f64) -> f64 {
        let i = ((az / 180.0 * HALO_AZ as f64) as usize).min(HALO_AZ - 1);
        let j = ((h / 90.0 * HALO_EL as f64) as usize).min(HALO_EL - 1);
        f64::from(layer[j * HALO_AZ + i][1])
    }

    /// 天上一个方向的方位差、仰角（度）：离太阳 theta、在太阳正上方开始顺着转 phi
    fn around(e: f64, theta: f64, phi: f64) -> (f64, f64) {
        let (e, t, p) = (e.to_radians(), theta.to_radians(), phi.to_radians());
        let s = [0.0, e.sin(), e.cos()];
        let up = [0.0, e.cos(), -e.sin()];
        let v = add(add([s[0] * t.cos(), s[1] * t.cos(), s[2] * t.cos()], up, t.sin() * p.cos()), [1.0, 0.0, 0.0], t.sin() * p.sin());
        (v[0].atan2(v[2]).abs().to_degrees(), v[1].asin().to_degrees())
    }

    fn min_deviation(n: f64, apex: f64) -> f64 {
        (2.0 * (n * (apex.to_radians() * 0.5).sin()).asin()).to_degrees() - apex
    }

    #[test]
    fn halo_22_starts_at_min_deviation() {
        let e = 30.0;
        let m = bake(e, [1.0, 0.0, 0.0, 0.0, 0.0], &IceTune::default(), 0.5);
        // 绕太阳一圈平均的径向分布
        let ring = |theta: f64| (0..36).map(|k| { let (az, h) = around(e, theta, k as f64 * 10.0); at(m.layers[HALO22].as_ref().unwrap(), az, h) }).sum::<f64>() / 36.0;
        let profile: Vec<(f64, f64)> = (0..120).map(|i| { let t = 18.0 + i as f64 * 0.1; (t, ring(t)) }).collect();
        let peak = profile.iter().copied().fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        let edge = min_deviation(ice_index(550.0), 60.0);
        eprintln!("22° 晕：峰在 {:.2}°（{:.3}），最小偏向角 {edge:.2}°，20° 处 {:.4}", peak.0, peak.1, ring(20.0));
        assert!((peak.0 - edge).abs() < 0.6, "峰 {:.2} 最小偏向角 {edge:.2}", peak.0);
        assert!(ring(20.0) < 0.03 * peak.1, "晕里面该是暗的");
        assert!(ring(30.0) < 0.5 * peak.1 && ring(30.0) > 0.0, "外面慢慢淡下去");
    }

    #[test]
    fn sundogs_and_zenith_arc_sit_where_geometry_says() {
        let e = 20.0;
        let m = bake(e, [0.0, 1.0, 0.0, 0.0, 0.0], &IceTune::default(), 0.5);
        let n = ice_index(550.0);
        // Bravais：斜着穿过的光按 n' 在水平面里偏折
        let (se, ce) = e.to_radians().sin_cos();
        let bravais = ((n * n - se * se) / (ce * ce)).sqrt();
        let dog = min_deviation(bravais, 60.0);
        let (peak, _) = (0..400).map(|i| { let az = 15.0 + i as f64 * 0.05; (az, at(m.layers[SUNDOG].as_ref().unwrap(), az, e)) }).fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        eprintln!("幻日：峰在方位差 {peak:.2}°，按 Bravais {dog:.2}°");
        assert!((peak - dog).abs() < 0.6);
        // 环天顶弧：出射光的竖直分量 √(n² − cos²e)
        let cza = (n * n - ce * ce).sqrt().asin().to_degrees();
        let (top, _) = (0..200).map(|i| { let h = 55.0 + i as f64 * 0.1; (h, at(m.layers[ZENITH].as_ref().unwrap(), 0.0, h)) }).fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        eprintln!("环天顶弧：峰在仰角 {top:.2}°，几何 {cza:.2}°");
        assert!((top - cza).abs() < 0.8);
        // 幻日环在太阳的高度上
        let ring_layer = m.layers[RING].as_ref().unwrap();
        let ring: Vec<f64> = (0..HALO_EL).map(|j| ring_layer[j * HALO_AZ..(j + 1) * HALO_AZ].iter().map(|c| f64::from(c[1])).sum::<f64>() * row_elevation(j).cos()).collect();
        let total: f64 = ring.iter().sum();
        let near: f64 = ring.iter().enumerate().filter(|(j, _)| (row_elevation(*j).to_degrees() - e).abs() < 2.0).map(|(_, v)| v).sum();
        eprintln!("幻日环：{:.1}% 在太阳高度 ±2° 以内", near / total * 100.0);
        assert!(near > 0.9 * total);
        // 太阳 20° 时没有环地平弧（要高过 58°）
        assert!(m.layers[HORIZON].as_ref().unwrap().iter().all(|c| c[1] == 0.0));
    }

    #[test]
    fn parhelia_120_and_lateral_arcs_have_their_own_layers() {
        let e = 20.0;
        let m = bake(e, [0.0, 1.0, 1.0, 0.0, 0.0], &IceTune::default(), 0.3);
        let far = m.layers[SUNDOG120].as_ref().unwrap();
        let (i, _) = far.iter().enumerate().fold((0, 0.0), |a, (i, c)| if c[1] > a.1 { (i, c[1]) } else { a });
        let (az, h) = ((i % HALO_AZ) as f64 * 0.25, (i / HALO_AZ) as f64 * 0.25);
        eprintln!("120° 幻日：峰在方位差 {az:.2}° 仰角 {h:.2}°");
        assert!((az - 120.0).abs() < 1.0 && (h - e).abs() < 1.0);
        assert!(m.layers[LATERAL].as_ref().unwrap().iter().any(|c| c[1] > 0.0));
    }

    #[test]
    fn missing_crystals_come_in_above_one() {
        let a = amounts([2.0, 0.0, 0.5, 0.0, 0.0], [1.0, 1.0, 2.0, 2.0, 0.5]);
        assert_eq!(a, [2.0, 0.0, 1.0, 0.02, 0.0]);
    }

    #[test]
    fn upper_tangent_arc_touches_the_22_halo() {
        let e = 20.0;
        let m = bake(e, [0.0, 0.0, 1.0, 0.0, 0.0], &IceTune::default(), 0.5);
        let (top, _) = (0..100).map(|i| { let h = e + 17.0 + i as f64 * 0.1; (h, at(m.layers[ARCS].as_ref().unwrap(), 0.0, h)) }).fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        let edge = e + min_deviation(ice_index(550.0), 60.0);
        eprintln!("上切弧：太阳正上方峰在 {top:.2}°，22° 晕顶 {edge:.2}°");
        assert!((top - edge).abs() < 0.6);
    }

    #[test]
    fn energy_stays_below_what_came_in() {
        let m = bake(25.0, [1.0, 1.0, 1.0, 1.0, 1.0], &IceTune::default(), 0.1);
        let cell = (PI / HALO_AZ as f64) * (0.5 * PI / HALO_EL as f64) * 2.0;
        for (f, layer) in m.layers.iter().enumerate().filter_map(|(f, l)| Some((f, l.as_ref()?))) {
            let sum: f64 = layer.chunks(HALO_AZ).enumerate().map(|(j, r)| r.iter().map(|c| f64::from(c[1])).sum::<f64>() * cell * row_elevation(j).cos()).sum();
            eprintln!("现象 {f}：{:.4}", sum);
            assert!(sum.is_finite() && (0.0..1.0).contains(&sum));
        }
    }

    /// cargo test -p silky_sky --release print_halo_peaks -- --ignored --nocapture：每种冰晶单独、各现象的峰值（定预设、HALO_GAIN 用）与用时
    #[test]
    #[ignore]
    fn print_halo_peaks() {
        for e in [1.5, 24.0, 42.0] {
            for kind in 0..5 {
                let mut amount = [0.0; 5];
                amount[kind] = 1.0;
                let t = std::time::Instant::now();
                let m = bake(e, amount, &IceTune::default(), 1.0);
                eprintln!("太阳 {e}°，第 {kind} 种：{:?}", t.elapsed());
                for (f, layer) in m.layers.iter().enumerate().filter_map(|(f, l)| Some((f, l.as_ref()?))) {
                    let (i, peak) = layer.iter().enumerate().fold((0, 0.0), |a, (i, c)| if c[1] > a.1 { (i, c[1]) } else { a });
                    eprintln!("  现象 {f}：峰 {peak:.3}，在方位差 {:.2}° 仰角 {:.2}°", (i % HALO_AZ) as f64 * 0.25, (i / HALO_AZ) as f64 * 0.25);
                }
            }
        }
    }
}
