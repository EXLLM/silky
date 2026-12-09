//! 着色器用的三张贴图：可平铺的噪声（256²，带 mipmap）、云的三维噪声（64³）与山脊线。启动时在 CPU 上算一次：放进纹理之后取一次只要几纳秒，
//! 云、水面、极光每个像素都要取几十次

/// 噪声贴图的边长
pub(crate) const NOISE_SIZE: u32 = 256;
/// 山脊线的采样数与覆盖的方位角（-RIDGE_RANGE..RIDGE_RANGE，弧度，与 composite.wgsl 一致）：
/// 8192 是 wgpu 默认限制下贴图的最大边长，画面又看不到身后，全集中在前方，一度四十个采样，边缘才不发虚
pub(crate) const RIDGE_SIZE: u32 = 8192;
const RIDGE_RANGE: f32 = 1.75;
/// 云的三维噪声的边长
pub(crate) const VOLUME_SIZE: u32 = 64;

fn hash(x: i32, y: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^ (h >> 15)
}

fn unit(h: u32) -> f32 {
    (h >> 8) as f32 / (1u32 << 24) as f32
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 周期为 period 格的梯度噪声，约 -0.7..0.7
fn perlin(x: f32, y: f32, period: i32, seed: u32) -> f32 {
    let (xf, yf) = (x.floor(), y.floor());
    let (xi, yi) = (xf as i32, yf as i32);
    let (fx, fy) = (x - xf, y - yf);
    let grad = |ix: i32, iy: i32, dx: f32, dy: f32| {
        let a = unit(hash(ix.rem_euclid(period), iy.rem_euclid(period), seed)) * std::f32::consts::TAU;
        a.cos() * dx + a.sin() * dy
    };
    let (u, v) = (fade(fx), fade(fy));
    lerp(lerp(grad(xi, yi, fx, fy), grad(xi + 1, yi, fx - 1.0, fy), u), lerp(grad(xi, yi + 1, fx, fy - 1.0), grad(xi + 1, yi + 1, fx - 1.0, fy - 1.0), u), v)
}

/// 周期为 period 格的 Worley 噪声：到最近特征点的距离，0..约 1
fn worley(x: f32, y: f32, period: i32, seed: u32) -> f32 {
    let (xi, yi) = (x.floor() as i32, y.floor() as i32);
    let mut best = 9.0_f32;
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (cx, cy) = (xi + dx, yi + dy);
            let (wx, wy) = (cx.rem_euclid(period), cy.rem_euclid(period));
            let px = cx as f32 + unit(hash(wx, wy, seed));
            let py = cy as f32 + unit(hash(wx, wy, seed ^ 0x5bd1));
            best = best.min((px - x).powi(2) + (py - y).powi(2));
        }
    }
    best.sqrt()
}

fn fbm_perlin(x: f32, y: f32, period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut p, mut scale, mut total) = (0.0, 1.0, period, 1.0, 0.0);
    for i in 0..octaves {
        sum += perlin(x * scale, y * scale, p, seed.wrapping_add(i)) * amp;
        total += amp;
        amp *= 0.5;
        scale *= 2.0;
        p *= 2;
    }
    sum / total
}

fn fbm_worley(x: f32, y: f32, period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut p, mut scale, mut total) = (0.0, 1.0, period, 1.0, 0.0);
    for i in 0..octaves {
        sum += (1.0 - worley(x * scale, y * scale, p, seed.wrapping_add(i))) * amp;
        total += amp;
        amp *= 0.55;
        scale *= 2.0;
        p *= 2;
    }
    sum / total
}

/// 三维的梯度噪声，周期为 period 格，约 -1..1
fn perlin3(p: [f32; 3], period: i32, seed: u32) -> f32 {
    let f = p.map(f32::floor);
    let i = f.map(|v| v as i32);
    let t = [p[0] - f[0], p[1] - f[1], p[2] - f[2]];
    let corner = |dx: i32, dy: i32, dz: i32| {
        let h = hash(
            (i[0] + dx).rem_euclid(period),
            (i[1] + dy).rem_euclid(period) ^ ((i[2] + dz).rem_euclid(period) << 8),
            seed,
        );
        let (x, y, z) = (t[0] - dx as f32, t[1] - dy as f32, t[2] - dz as f32);
        // 梯度取立方体十二条棱的方向
        match h % 12 {
            0 => x + y,
            1 => x - y,
            2 => y - x,
            3 => -x - y,
            4 => x + z,
            5 => x - z,
            6 => z - x,
            7 => -x - z,
            8 => y + z,
            9 => y - z,
            10 => z - y,
            _ => -y - z,
        }
    };
    let (u, v, w) = (fade(t[0]), fade(t[1]), fade(t[2]));
    let z0 = lerp(lerp(corner(0, 0, 0), corner(1, 0, 0), u), lerp(corner(0, 1, 0), corner(1, 1, 0), u), v);
    let z1 = lerp(lerp(corner(0, 0, 1), corner(1, 0, 1), u), lerp(corner(0, 1, 1), corner(1, 1, 1), u), v);
    lerp(z0, z1, w)
}

/// 三维的 Worley 噪声：到最近特征点的距离，0..约 1
fn worley3(p: [f32; 3], period: i32, seed: u32) -> f32 {
    let i = p.map(|v| v.floor() as i32);
    let mut best = 9.0_f32;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let c = [i[0] + dx, i[1] + dy, i[2] + dz];
                let w = c.map(|v| v.rem_euclid(period));
                let cell = w[1] ^ (w[2] << 8);
                let d: f32 = (0..3).map(|k| (c[k] as f32 + unit(hash(w[0], cell, seed ^ (k as u32).wrapping_mul(0x5bd1))) - p[k]).powi(2)).sum();
                best = best.min(d);
            }
        }
    }
    best.sqrt()
}

fn fbm_worley3(p: [f32; 3], period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut k, mut total) = (0.0, 1.0, 1, 0.0);
    for i in 0..octaves {
        sum += (1.0 - worley3(p.map(|v| v * k as f32), period * k, seed.wrapping_add(i))) * amp;
        total += amp;
        amp *= 0.5;
        k *= 2;
    }
    sum / total
}

fn fbm_perlin3(p: [f32; 3], period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut k, mut total) = (0.0, 1.0, 1, 0.0);
    for i in 0..octaves {
        sum += perlin3(p.map(|v| v * k as f32), period * k, seed.wrapping_add(i)) * amp;
        total += amp;
        amp *= 0.5;
        k *= 2;
    }
    sum / total
}

/// 云的三维噪声，RGBA8，各级 mipmap 由大到小：r 云团（Perlin 和 Worley 混在一起，一团一团的），g、b 粗细两档的 Worley（咬出菜花边）
pub(crate) fn volume_mips() -> Vec<Vec<u8>> {
    let n = VOLUME_SIZE as usize;
    let f = VOLUME_SIZE as f32;
    // 按层分给几个线程：单线程要算上百毫秒
    let threads = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
    let mut px = vec![0_u8; n * n * n * 4];
    std::thread::scope(|scope| {
        for (t, chunk) in px.chunks_mut(n * n * 4 * n.div_ceil(threads)).enumerate() {
            let first = t * n.div_ceil(threads);
            scope.spawn(move || {
                for (i, out) in chunk.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let (x, y, z) = (i % n, i / n % n, first + i / (n * n));
                    let p = [x as f32 / f, y as f32 / f, z as f32 / f];
                    let at = |k: f32| p.map(|v| v * k);
                    let perlin = fbm_perlin3(at(4.0), 4, 5, 501) * 0.75 + 0.5;
                    let cells = fbm_worley3(at(4.0), 4, 3, 601);
                    let billow = ((perlin - (1.0 - cells)) / cells.max(1e-3) * 0.5 + 0.5).clamp(0.0, 1.0);
                    let mid = fbm_worley3(at(5.0), 5, 3, 701);
                    let fine = fbm_worley3(at(11.0), 11, 3, 801);
                    *out = [(billow * 255.0).round() as u8, (mid * 255.0).round() as u8, (fine * 255.0).round() as u8, 255];
                }
            });
        }
    });
    let mut mips = vec![px];
    let mut size = n;
    while size > 8 {
        let up = mips.last().expect("至少一级");
        let half = size / 2;
        let mut down = vec![0_u8; half * half * half * 4];
        for z in 0..half {
            for y in 0..half {
                for x in 0..half {
                    for c in 0..4 {
                        let mut sum = 0_u32;
                        for k in 0..8 {
                            let (dx, dy, dz) = (k & 1, (k >> 1) & 1, k >> 2);
                            sum += u32::from(up[(((z * 2 + dz) * size + y * 2 + dy) * size + x * 2 + dx) * 4 + c]);
                        }
                        down[((z * half + y) * half + x) * 4 + c] = ((sum + 4) / 8) as u8;
                    }
                }
            }
        }
        mips.push(down);
        size = half;
    }
    mips
}

/// RGBA8 的噪声：r 分形噪声（云的轮廓）、g 分形的 Worley（云的菜花边），b、a 另一份分形噪声的 x、y 斜率（水面与地面的法线，0.5 为平）。
/// 各级 mipmap 由大到小排开
pub(crate) fn noise_mips() -> Vec<Vec<u8>> {
    let n = NOISE_SIZE as usize;
    let f = NOISE_SIZE as f32;
    let period = 6;
    let mut r = vec![0.0_f32; n * n];
    let mut g = vec![0.0_f32; n * n];
    let mut h = vec![0.0_f32; n * n];
    for y in 0..n {
        for x in 0..n {
            let (u, v) = (x as f32 / f, y as f32 / f);
            let i = y * n + x;
            r[i] = fbm_perlin(u * period as f32, v * period as f32, period, 6, 11);
            g[i] = fbm_worley(u * 8.0, v * 8.0, 8, 4, 77);
            h[i] = fbm_perlin(u * 9.0, v * 9.0, 9, 5, 303);
        }
    }
    let stretch = |v: &mut [f32]| {
        let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        for x in v.iter_mut() {
            *x = (*x - lo) / (hi - lo).max(1e-6);
        }
    };
    stretch(&mut r);
    stretch(&mut g);
    let mut px = vec![0_u8; n * n * 4];
    let at = |x: i32, y: i32| h[y.rem_euclid(n as i32) as usize * n + x.rem_euclid(n as i32) as usize];
    for y in 0..n {
        for x in 0..n {
            let i = y * n + x;
            let (xi, yi) = (x as i32, y as i32);
            let sx = (at(xi + 1, yi) - at(xi - 1, yi)) * 26.0;
            let sy = (at(xi, yi + 1) - at(xi, yi - 1)) * 26.0;
            px[i * 4] = (r[i] * 255.0).round() as u8;
            px[i * 4 + 1] = (g[i] * 255.0).round() as u8;
            px[i * 4 + 2] = ((sx * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
            px[i * 4 + 3] = ((sy * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    let mut mips = vec![px];
    let mut size = n;
    while size > 1 {
        let up = mips.last().expect("至少一级");
        let half = size / 2;
        let mut down = vec![0_u8; half * half * 4];
        for y in 0..half {
            for x in 0..half {
                for c in 0..4 {
                    let s = |dx: usize, dy: usize| u32::from(up[((y * 2 + dy) * size + x * 2 + dx) * 4 + c]);
                    down[(y * half + x) * 4 + c] = ((s(0, 0) + s(1, 0) + s(0, 1) + s(1, 1) + 2) / 4) as u8;
                }
            }
        }
        mips.push(down);
        size = half;
    }
    mips
}

/// 一维分形噪声，x 任意
fn ridge_noise(x: f32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut scale, mut total) = (0.0, 1.0, 1.0, 0.0);
    for i in 0..octaves {
        let v = x * scale;
        let (xf, t) = (v.floor(), fade(v - v.floor()));
        let a = unit(hash(xf as i32, 17, seed.wrapping_add(i))) * 2.0 - 1.0;
        let b = unit(hash(xf as i32 + 1, 17, seed.wrapping_add(i))) * 2.0 - 1.0;
        // 脊状：尖的山顶
        let n = 1.0 - lerp(a, b, t).abs() * 2.0;
        sum += n * amp;
        total += amp;
        amp *= 0.52;
        scale *= 2.05;
    }
    sum / total
}

/// 一层山的轮廓参数
#[derive(Clone, Copy, Debug)]
pub struct RidgeLayer {
    /// 山脊的平均高度角（正切）
    pub base: f32,
    /// 起伏幅度（正切）
    pub amp: f32,
    /// 水平频率（每弧度几座山）
    pub freq: f32,
    /// 山的连续程度：0 连绵，越大越像一座座分开的岛
    pub gap: f32,
}

/// 四层山脊线，由远及近：每个方位角上山脊的高度角（正切），0 以下是没有山。
/// 太阳所在的方位（notch，弧度）压低一点，山谷里露出太阳
pub(crate) fn ridges(layers: &[RidgeLayer; 4], seed: u32, notch: f32, notch_depth: f32) -> Vec<f32> {
    let n = RIDGE_SIZE as usize;
    let mut out = vec![0.0_f32; n * 4];
    for i in 0..n {
        let az = ((i as f32 + 0.5) / n as f32 * 2.0 - 1.0) * RIDGE_RANGE;
        let d = (az - notch) / 0.3;
        let valley = 1.0 - notch_depth * (-d * d).exp();
        for (k, l) in layers.iter().enumerate() {
            let s = seed.wrapping_add(k as u32 * 97);
            // 大的山形乘上细的山脊
            let big = ridge_noise(az * l.freq * 0.5 + k as f32 * 3.1, 3, s);
            let fine = ridge_noise(az * l.freq * 2.1 + k as f32 * 7.7, 7, s ^ 0xA5A5);
            // gap 把山脚沉到海平面以下：低于 0 的地方就是水，岛的两侧是缓坡，不是竖直的切口
            let h = l.base + l.amp * (big * 0.72 + fine * 0.28 - l.gap);
            out[i * 4 + k] = h * valley;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_tiles_and_covers_its_range() {
        // 噪声的左右、上下两边要接得上：跨边的差不比内部相邻像素的差大太多
        let mips = noise_mips();
        assert_eq!(mips.len(), 9);
        let base = &mips[0];
        let n = NOISE_SIZE as usize;
        let px = |x: usize, y: usize| i32::from(base[(y * n + x) * 4]);
        let inner: i32 = (0..n).map(|y| (px(100, y) - px(101, y)).abs()).max().unwrap();
        let edge: i32 = (0..n).map(|y| (px(0, y) - px(n - 1, y)).abs()).max().unwrap();
        assert!(edge <= inner * 2 + 4, "边 {edge}，内部 {inner}");
        let (lo, hi) = (0..n * n).fold((255, 0), |(a, b), i| (a.min(base[i * 4]), b.max(base[i * 4])));
        assert!(lo < 10 && hi > 245, "{lo}..{hi}");
    }

    #[test]
    fn notch_lowers_the_ridge_at_the_light() {
        let layer = RidgeLayer { base: 0.04, amp: 0.02, freq: 6.0, gap: 0.0 };
        let plain = ridges(&[layer; 4], 1, 0.0, 0.0);
        let cut = ridges(&[layer; 4], 1, 0.0, 0.6);
        let mid = RIDGE_SIZE as usize / 2;
        assert!(cut[mid * 4] < plain[mid * 4] * 0.5);
        assert!((cut[0] - plain[0]).abs() < 1e-5, "远离太阳的方位不变");
    }
}
