//! 去光：立绘上画好的明暗去掉，留下反照率（actor.wgsl 按它打天空的光，与原画按“保留几成”混合）。
//!
//! 原画直接当反照率的话，画上去的阴影再被天空的光照一遍：阴影上叠阴影；画师的光从左边来、太阳在右边时两边都暗。
//! 赛璐璐的画是一块块平涂的颜色，阴影是同一块颜色暗一两档（常常还偏一点色相：皮肤的阴影偏粉、白衣服的阴影偏蓝紫）。所以：
//!
//! 1. 切成格（长边最多 GRID_MAX），每格取亮度在 CELL_RANK 处的那个颜色当这一格的颜色：线稿（细、暗）落在暗的那一头，不算进来；
//! 2. 每格往四周 RADIUS 以内找色度相近的格（色度按 log(r/g)、log(b/g) 比，暗的颜色加 CHROMA_EPS 压住噪声），取亮度在 LIT_RANK
//!    处的那个当“照亮时的颜色”。一块材质里亮面总占一部分；比半径还宽一倍的大片阴影取不到亮面，就不动；
//!    比自己亮 LIT_RATIO 倍以上的不算（线稿、黑头发不会被当成皮肤的阴影）；有颜色的格，色相方向上的色度剩不到 HUE_KEEP 的不算
//!    （浅粉的头发、裙子挨着白衬衫：粉与白的色度差在容差以内，白不是粉照亮了的样子）；
//! 3. 两者逐通道的比就是这一格要乘回去的倍数（只往亮里提，最多 GAIN_MAX 倍）：亮度提回去，阴影偏的色相也一起纠回来；
//!    差得不多的（GAIN_START 以下）当作本来就是亮面，不动；
//! 4. 放大回原图：每个像素取周围几格里颜色和它像的那几格的倍数（引导滤波的意思），阴影的边是利落的；线稿和哪格都不像，取周围的平均，
//!    黑线乘了还是黑的。
//!
//! 判断不了的（灰的裙子挨着白的衬衫：是灰布还是白布的阴影？）往“不动”那边错：大片的灰在自己中间取到的还是灰。
//! 厚涂的画没有平涂的色块，第 2 步取到的多半就是自己，去得很少

/// 网格长边最多几格
const GRID_MAX: usize = 512;
/// 一格的颜色取亮度排在这一处的那个像素（0 最暗，1 最亮）
const CELL_RANK: f32 = 0.75;
/// 找“照亮时的颜色”的范围（网格长边的比例）：比一大片阴影（脸的半边）的一半宽；半径上取这么多个点
const RADIUS: f32 = 0.1;
const SAMPLES: f32 = 12.0;
/// 色度相近的格里取亮度排在这一处的：亮面占到四分之一就取得到，高光那几格（很少、色度也不太一样）取不到
const LIT_RANK: f32 = 0.75;
/// 色度差多少以内算同一种颜色（log 色度的欧氏距离；皮肤的阴影偏粉，与亮面差 0.44 上下）；暗的颜色色度不可靠，加这么多再取 log
const CHROMA_TOL: f32 = 0.5;
/// 色度（log 色度的长度）到 HUE_FROM 以上算有颜色：照亮时的颜色在它的色相方向上至少还留着这么几成色度。
/// 皮肤的阴影照亮回去色度剩一半多；中性的白、灰是 0。更淡的（白衣服偏蓝紫的阴影）方向不可靠，不查
const HUE_FROM: f32 = 0.2;
const HUE_KEEP: f32 = 0.25;
const CHROMA_EPS: f32 = 0.03;
/// 比这一格亮这么多倍以上的不算它照亮时的样子：暗的颜色几乎没有色度，不限的话黑线、黑头发和皮肤“色度相近”，被当成皮肤的阴影提亮；
/// 中灰挨着白（4.4 倍）也分开了。画上的阴影多半暗一档到一档半；更深的就不去了
const LIT_RATIO: f32 = 3.0;
/// 倍数的上限；亮度差不到 GAIN_START 倍的不动，到 GAIN_FULL 倍全按算出来的
const GAIN_MAX: f32 = 4.0;
const GAIN_START: f32 = 1.05;
const GAIN_FULL: f32 = 1.3;
/// 逐通道的比在分母上加这么多（线性）：很暗的通道一点噪声不至于除出几十倍
const CHANNEL_EPS: f32 = 0.02;
/// 放大时颜色多像才取那一格的倍数（sRGB 0..1 上的高斯宽度）
const GUIDE_SIGMA: f32 = 0.1;

fn lin(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn srgb(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn chroma(c: [f32; 3]) -> [f32; 2] {
    let g = (c[1] + CHROMA_EPS).ln();
    [(c[0] + CHROMA_EPS).ln() - g, (c[2] + CHROMA_EPS).ln() - g]
}

/// 一格：这一格的颜色（线性）、色度，没有不透明像素的为 None
#[derive(Clone, Copy)]
struct Cell {
    color: [f32; 3],
    chroma: [f32; 2],
}

/// 原画（直的、没预乘的 sRGB RGBA，w×h）去光之后的样子：同样的格式，alpha 不变
pub fn delight(rgba: &[[u8; 4]], w: u32, h: u32) -> Vec<[u8; 4]> {
    let (w, h) = (w as usize, h as usize);
    let f = w.max(h).div_ceil(GRID_MAX).max(1);
    let (gw, gh) = (w.div_ceil(f), h.div_ceil(f));
    let lin_px: Vec<[f32; 3]> = rgba.iter().map(|p| [lin(p[0]), lin(p[1]), lin(p[2])]).collect();

    // 1. 每格的颜色
    let mut cells: Vec<Option<Cell>> = vec![None; gw * gh];
    let mut pick: Vec<(f32, usize)> = Vec::with_capacity(f * f);
    for gy in 0..gh {
        for gx in 0..gw {
            pick.clear();
            for y in gy * f..((gy + 1) * f).min(h) {
                for x in gx * f..((gx + 1) * f).min(w) {
                    let i = y * w + x;
                    if rgba[i][3] >= 128 {
                        pick.push((luma(lin_px[i]), i));
                    }
                }
            }
            if pick.len() * 2 < f * f || pick.is_empty() {
                continue;
            }
            let k = ((pick.len() - 1) as f32 * CELL_RANK).round() as usize;
            pick.select_nth_unstable_by(k, |a, b| a.0.total_cmp(&b.0));
            let color = lin_px[pick[k].1];
            cells[gy * gw + gx] = Some(Cell { color, chroma: chroma(color) });
        }
    }

    // 2、3. 每格的倍数
    let reach = RADIUS * gw.max(gh) as f32;
    let stride = ((reach / SAMPLES).round() as isize).max(1);
    let r = (reach as isize / stride).max(1);
    let mut gains = vec![[1.0_f32; 3]; gw * gh];
    let mut near: Vec<(f32, [f32; 3])> = Vec::new();
    for gy in 0..gh as isize {
        for gx in 0..gw as isize {
            let Some(me) = cells[gy as usize * gw + gx as usize] else { continue };
            let bright = LIT_RATIO * luma(me.color);
            let hue = me.chroma[0].hypot(me.chroma[1]);
            let hue_min = if hue >= HUE_FROM { HUE_KEEP * hue * hue } else { f32::NEG_INFINITY };
            near.clear();
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dy * dy > r * r {
                        continue;
                    }
                    let (x, y) = (gx + dx * stride, gy + dy * stride);
                    if x < 0 || y < 0 || x >= gw as isize || y >= gh as isize {
                        continue;
                    }
                    let Some(c) = cells[y as usize * gw + x as usize] else { continue };
                    let d = (c.chroma[0] - me.chroma[0]).hypot(c.chroma[1] - me.chroma[1]);
                    let l = luma(c.color);
                    let along = c.chroma[0] * me.chroma[0] + c.chroma[1] * me.chroma[1];
                    if d < CHROMA_TOL && l <= bright && along >= hue_min {
                        near.push((l, c.color));
                    }
                }
            }
            let k = ((near.len() - 1) as f32 * LIT_RANK).round() as usize;
            near.select_nth_unstable_by(k, |a, b| a.0.total_cmp(&b.0));
            let lit = near[k].1;
            let gain = luma(lit) / luma(me.color).max(1e-4);
            let w = smoothstep(GAIN_START, GAIN_FULL, gain);
            if w <= 0.0 {
                continue;
            }
            gains[gy as usize * gw + gx as usize] = std::array::from_fn(|c| 1.0 + w * (((lit[c] + CHANNEL_EPS) / (me.color[c] + CHANNEL_EPS)).clamp(1.0, GAIN_MAX) - 1.0));
        }
    }

    // 4. 放大回原图：周围 3×3 格，按距离（帐篷形）× 颜色多像加权；和哪格都不像（线稿）时只剩距离
    let sigma2 = 2.0 * GUIDE_SIGMA * GUIDE_SIGMA;
    let shown: Vec<Option<[f32; 3]>> = cells.iter().map(|c| c.map(|c| c.color.map(|v| f32::from(srgb(v)) / 255.0))).collect();
    let mut out = rgba.to_vec();
    for y in 0..h {
        let fy = (y as f32 + 0.5) / f as f32 - 0.5;
        for x in 0..w {
            let i = y * w + x;
            if rgba[i][3] == 0 {
                continue;
            }
            let fx = (x as f32 + 0.5) / f as f32 - 0.5;
            let me = [rgba[i][0], rgba[i][1], rgba[i][2]].map(|v| f32::from(v) / 255.0);
            let (cx, cy) = (fx.round() as isize, fy.round() as isize);
            let (mut sum, mut total, mut plain, mut plain_total) = ([0.0_f32; 3], 0.0_f32, [0.0_f32; 3], 0.0_f32);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (qx, qy) = (cx + dx, cy + dy);
                    if qx < 0 || qy < 0 || qx >= gw as isize || qy >= gh as isize {
                        continue;
                    }
                    let q = qy as usize * gw + qx as usize;
                    let Some(c) = shown[q] else { continue };
                    let near = (1.0 - (qx as f32 - fx).abs() / 1.5).max(0.0) * (1.0 - (qy as f32 - fy).abs() / 1.5).max(0.0);
                    let d2 = (0..3).map(|k| (c[k] - me[k]).powi(2)).sum::<f32>();
                    let wgt = near * (-d2 / sigma2).exp();
                    for k in 0..3 {
                        sum[k] += wgt * gains[q][k];
                        plain[k] += near * gains[q][k];
                    }
                    total += wgt;
                    plain_total += near;
                }
            }
            if plain_total <= 0.0 {
                continue;
            }
            // 像的那几格占得少（线稿）时往只按距离的平均过渡
            let trust = (total / plain_total * 4.0).min(1.0);
            let g: [f32; 3] = std::array::from_fn(|k| {
                let guided = if total > 1e-6 { sum[k] / total } else { 1.0 };
                guided * trust + plain[k] / plain_total * (1.0 - trust)
            });
            for k in 0..3 {
                out[i][k] = srgb(lin_px[i][k] * g[k]);
            }
        }
    }
    out
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<[u8; 4]> {
        (0..w * h).map(|i| f(i % w, i / w)).collect()
    }

    fn diff(a: [u8; 4], b: [u8; 4]) -> i32 {
        (0..3).map(|k| (i32::from(a[k]) - i32::from(b[k])).abs()).max().unwrap_or(0)
    }

    const SKIN: [u8; 4] = [236, 196, 172, 255];
    /// 皮肤的阴影：暗一档、偏粉
    const SKIN_SHADOW: [u8; 4] = [214, 150, 150, 255];
    const LINE: [u8; 4] = [40, 26, 24, 255];

    #[test]
    fn painted_shadow_is_lifted_and_lines_stay() {
        // 一大块皮肤，中间一条横的阴影，一条竖的线稿穿过亮面和阴影
        let (w, h) = (240, 360);
        let img = paint(w, h, |x, y| if (118..121).contains(&x) { LINE } else if (160..200).contains(&y) { SKIN_SHADOW } else { SKIN });
        let out = delight(&img, w, h);
        let at = |x: u32, y: u32| out[(y * w + x) as usize];
        // 亮面不动
        assert!(diff(at(40, 60), SKIN) <= 1, "亮面变了 {:?}", at(40, 60));
        // 阴影提回皮肤的颜色（色相也纠回来）
        for (x, y) in [(40, 180), (200, 162), (60, 198)] {
            assert!(diff(at(x, y), SKIN) <= 12, "阴影 ({x}, {y}) = {:?}", at(x, y));
        }
        // 线稿不动：亮面、阴影里都是
        for y in [60, 180] {
            assert!(diff(at(119, y), LINE) <= 2, "线稿 (119, {y}) = {:?}", at(119, y));
        }
    }

    #[test]
    fn different_flat_colors_are_left_alone() {
        // 红、蓝、黑三块挨着，各自都是平的：没有阴影可去
        let (w, h) = (300, 200);
        let colors = [[200, 40, 40, 255], [40, 60, 180, 255], [20, 20, 24, 255]];
        let img = paint(w, h, |x, _| colors[(x / 100) as usize]);
        let out = delight(&img, w, h);
        for (i, (a, b)) in img.iter().zip(&out).enumerate() {
            assert!(diff(*a, *b) <= 1, "({}, {}) {a:?} → {b:?}", i as u32 % w, i as u32 / w);
        }
    }

    #[test]
    fn black_hair_next_to_shadowed_skin_stays_black() {
        // 上半黑头发，下半皮肤，皮肤靠头发那一截是画上的阴影：头发不被当成皮肤的阴影提亮，阴影照样提回去
        let (w, h) = (200, 300);
        let hair = [28, 26, 34, 255];
        let img = paint(w, h, |_, y| if y < 150 { hair } else if y < 180 { SKIN_SHADOW } else { SKIN });
        let out = delight(&img, w, h);
        for y in [20, 100, 145, 149] {
            assert!(diff(out[(y * w + 100) as usize], hair) <= 2, "头发 (100, {y}) = {:?}", out[(y * w + 100) as usize]);
        }
        assert!(diff(out[(165 * w + 100) as usize], SKIN) <= 12, "皮肤的阴影 {:?}", out[(165 * w + 100) as usize]);
    }

    #[test]
    fn mid_gray_next_to_white_stays_gray() {
        // 灰的裙子挨着白的衬衫：白比灰亮四倍多（LIT_RATIO 以上），灰不当成白布的阴影，挨着白的那一截也不动
        let (w, h) = (300, 600);
        let gray = [128, 128, 132, 255];
        let img = paint(w, h, |_, y| if y < 300 { [248, 248, 250, 255] } else { gray });
        let out = delight(&img, w, h);
        for y in 300..600 {
            assert!(diff(out[(y * w + 150) as usize], gray) <= 1, "灰的里面 (150, {y}) 变了：{:?}", out[(y * w + 150) as usize]);
        }
    }

    #[test]
    fn pink_cloth_next_to_white_stays_pink() {
        // 粉裙子挨着白衬衫：粉与白的色度差在容差以内、亮度差不到 LIT_RATIO，但白不是粉照亮了的样子，粉不被提成白
        let (w, h) = (300, 600);
        let pink = [248, 205, 215, 255];
        let img = paint(w, h, |_, y| if y < 300 { [250, 250, 252, 255] } else { pink });
        let out = delight(&img, w, h);
        for y in [302, 400, 590] {
            assert!(diff(out[(y * w + 150) as usize], pink) <= 2, "粉的 (150, {y}) 变了：{:?}", out[(y * w + 150) as usize]);
        }
    }

    #[test]
    fn alpha_is_kept_and_transparent_untouched() {
        let (w, h) = (64, 64);
        let img = paint(w, h, |x, y| if x < 32 { [0, 0, 0, 0] } else if y < 32 { SKIN } else { [SKIN_SHADOW[0], SKIN_SHADOW[1], SKIN_SHADOW[2], 200] });
        let out = delight(&img, w, h);
        assert!(img.iter().zip(&out).all(|(a, b)| a[3] == b[3]));
        assert!(out.iter().take(32).all(|p| *p == [0, 0, 0, 0]));
    }
}
