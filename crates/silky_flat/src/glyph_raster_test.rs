//! glyph_raster.rs 的测试。

use super::*;
use cosmic_text::skrifa::outline::OutlinePen;

/// 多边形（y 朝上的字体坐标，与 skrifa 给笔的一样）
fn poly(b: &mut OutlineBuilder, pts: &[(f32, f32)]) {
    b.move_to(pts[0].0, pts[0].1);
    for &(x, y) in &pts[1..] {
        b.line_to(x, y);
    }
    b.close();
}

fn rect(b: &mut OutlineBuilder, x0: f32, y0: f32, x1: f32, y1: f32, ccw: bool) {
    if ccw {
        poly(b, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1)]);
    } else {
        poly(b, &[(x0, y0), (x0, y1), (x1, y1), (x1, y0)]);
    }
}

/// 位图上 (列, 行) 在字体坐标里的像素格 [x, x+1] × [y−1, y]（y 朝上）的覆盖率
fn at(m: &Mask, x: i32, y: i32) -> f64 {
    let (c, r) = (x - m.left, m.top - y);
    if c < 0 || r < 0 || c >= m.width as i32 || r >= m.height as i32 {
        return 0.0;
    }
    f64::from(m.data[(r as u32 * m.width + c as u32) as usize]) / 255.0
}

/// 轴对齐矩形并集在像素格里的精确面积：横竖切成小格逐格判断
fn rects_area(rs: &[(f64, f64, f64, f64)], x: i32, y: i32) -> f64 {
    let mut xs = vec![f64::from(x), f64::from(x + 1)];
    let mut ys = vec![f64::from(y - 1), f64::from(y)];
    for r in rs {
        xs.extend([r.0, r.2]);
        ys.extend([r.1, r.3]);
    }
    let clamp = |v: &mut Vec<f64>, lo: f64, hi: f64| {
        v.iter_mut().for_each(|t| *t = t.clamp(lo, hi));
        v.sort_by(f64::total_cmp);
        v.dedup();
    };
    clamp(&mut xs, f64::from(x), f64::from(x + 1));
    clamp(&mut ys, f64::from(y - 1), f64::from(y));
    let mut a = 0.0;
    for wx in xs.windows(2) {
        for wy in ys.windows(2) {
            let (cx, cy) = (0.5 * (wx[0] + wx[1]), 0.5 * (wy[0] + wy[1]));
            if rs.iter().any(|r| cx > r.0 && cx < r.2 && cy > r.1 && cy < r.3) {
                a += (wx[1] - wx[0]) * (wy[1] - wy[0]);
            }
        }
    }
    a
}

fn check_rects(m: &Mask, rs: &[(f64, f64, f64, f64)]) -> f64 {
    let mut worst: f64 = 0.0;
    for y in -20..20 {
        for x in -20..20 {
            worst = worst.max((at(m, x, y) - rects_area(rs, x, y)).abs());
        }
    }
    worst * 255.0
}

#[test]
fn fractional_rectangle_is_exact() {
    let mut b = OutlineBuilder::new(0.0, 0.0);
    rect(&mut b, 0.3, -2.7, 5.55, 3.2, false);
    let m = b.rasterize(false).unwrap();
    assert!(check_rects(&m, &[(0.3, -2.7, 5.55, 3.2)]) <= 0.51);
    assert_eq!((m.left, m.top, m.width, m.height), (0, 4, 6, 7));
}

#[test]
fn overlapping_contours_are_unioned() {
    // 交叉的两笔（同向）：环绕数 2 的部分只算一次。只累加的话交叉处外缘的像素被算两遍
    let rs = [(0.25, 0.4, 6.6, 2.7), (2.3, -3.6, 4.15, 5.35)];
    for (overlaps, path) in [(true, true), (false, true)] {
        let mut b = OutlineBuilder::new(0.0, 0.0);
        for r in &rs {
            rect(&mut b, r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, true);
        }
        let m = b.rasterize(overlaps).unwrap();
        assert_eq!(m.union, path, "累加发现环绕数 2 时也要改走并集");
        assert!(check_rects(&m, &rs) <= 0.51, "误差 {}", check_rects(&m, &rs));
    }
    let mut b = OutlineBuilder::new(0.0, 0.0);
    for r in &rs {
        rect(&mut b, r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, true);
    }
    assert!(check_rects(&b.rasterize_as(Some(false)).unwrap(), &rs) > 20.0, "这个用例应该能暴露只累加的毛病");
}

#[test]
fn opposite_windings_side_by_side_do_not_cancel() {
    // 方向相反、挨在同一个像素里的两块：累加会一正一负抵消掉
    let rs = [(0.0, 0.0, 2.4, 3.0), (2.6, 0.0, 5.0, 3.0)];
    let mut b = OutlineBuilder::new(0.0, 0.0);
    rect(&mut b, 0.0, 0.0, 2.4, 3.0, true);
    rect(&mut b, 2.6, 0.0, 5.0, 3.0, false);
    let m = b.rasterize(true).unwrap();
    assert!(check_rects(&m, &rs) <= 0.51);
}

#[test]
fn abutting_contours_leave_no_seam() {
    // 共用一条边的两块（同向，共边走向相反）：接缝处是满的
    let rs = [(0.0, 0.0, 2.5, 3.0), (2.5, 0.0, 5.0, 3.0)];
    for overlaps in [false, true] {
        let mut b = OutlineBuilder::new(0.0, 0.0);
        rect(&mut b, 0.0, 0.0, 2.5, 3.0, true);
        rect(&mut b, 2.5, 0.0, 5.0, 3.0, true);
        assert!(check_rects(&b.rasterize(overlaps).unwrap(), &rs) <= 0.51);
    }
}

#[test]
fn self_intersecting_contour_fills_by_nonzero() {
    // 一笔画成的“十”字（像 Adwaita Sans 的 x）：中间环绕数 2
    let mut b = OutlineBuilder::new(0.0, 0.0);
    poly(
        &mut b,
        &[(0.2, 1.3), (5.7, 1.3), (5.7, 2.6), (3.6, 2.6), (3.6, 4.9), (2.1, 4.9), (2.1, -2.1), (3.6, -2.1), (3.6, 2.6), (0.2, 2.6)],
    );
    let m = b.rasterize(true).unwrap();
    let rs = [(0.2, 1.3, 5.7, 2.6), (2.1, -2.1, 3.6, 4.9)];
    assert!(check_rects(&m, &rs) <= 0.51, "误差 {}", check_rects(&m, &rs));
}

/// 曲线围出的面积（格林公式，按高密度折线）
fn green(segs: &[Seg]) -> f64 {
    let mut a = 0.0;
    for s in segs {
        let p = Poly::new(s);
        let n = 4096;
        for k in 0..n {
            let (t0, t1) = (k as f64 / n as f64, (k + 1) as f64 / n as f64);
            let (x0, y0, x1, y1) = (Poly::at(&p.x, t0), Poly::at(&p.y, t0), Poly::at(&p.x, t1), Poly::at(&p.y, t1));
            a += 0.5 * (x0 * y1 - x1 * y0);
        }
    }
    a.abs()
}

#[test]
fn curve_coverage_sums_to_the_enclosed_area() {
    // 圆（四段三次）与带二次曲线的水滴，任意亚像素位置：覆盖率之和 = 面积（量化误差 ≤ 像素数 × 0.5/255）
    for (dx, dy) in [(0.0, 0.0), (0.37, 0.81), (0.5, 0.25)] {
        for overlaps in [false, true] {
            let mut b = OutlineBuilder::new(dx, dy);
            let (cx, cy, r, k) = (6.3f32, 2.2f32, 5.1f32, 0.552_284_8f32);
            b.move_to(cx + r, cy);
            b.curve_to(cx + r, cy + k * r, cx + k * r, cy + r, cx, cy + r);
            b.curve_to(cx - k * r, cy + r, cx - r, cy + k * r, cx - r, cy);
            b.curve_to(cx - r, cy - k * r, cx - k * r, cy - r, cx, cy - r);
            b.curve_to(cx + k * r, cy - r, cx + r, cy - k * r, cx + r, cy);
            b.close();
            b.move_to(14.0, -3.0);
            b.quad_to(19.0, -3.0, 16.0, 4.0);
            b.quad_to(13.5, 1.0, 14.0, -3.0);
            b.close();
            let area = green(&b.segs);
            let m = b.rasterize(overlaps).unwrap();
            let sum: f64 = m.data.iter().map(|&v| f64::from(v) / 255.0).sum();
            assert!((sum - area).abs() <= m.data.len() as f64 * 0.5 / 255.0, "和 {sum} 面积 {area}");
        }
    }
}

#[test]
fn degenerate_outlines_are_rejected() {
    assert!(OutlineBuilder::new(0.0, 0.0).rasterize(false).is_none());
    let mut b = OutlineBuilder::new(0.0, 0.0);
    poly(&mut b, &[(0.0, 1.0), (5.0, 1.0)]);
    assert!(b.rasterize(true).is_none(), "没有面积");
    let mut b = OutlineBuilder::new(0.0, 0.0);
    poly(&mut b, &[(0.0, 0.0), (f32::NAN, 1.0), (2.0, 3.0)]);
    assert!(b.rasterize(false).is_none());
    let mut b = OutlineBuilder::new(0.0, 0.0);
    rect(&mut b, 0.0, 0.0, 1e5, 1e5, true);
    assert!(b.rasterize(false).is_none(), "大到放不进贴图集的不画");
    let mut b = OutlineBuilder::new(0.0, 0.0);
    rect(&mut b, 0.0, 0.0, 4000.0, 2.0, true);
    assert!(b.rasterize(false).is_some(), "又宽又矮的（长横线）照画");
}

#[test]
fn huge_overlapping_outlines_fall_back_to_accumulation() {
    // 三千个叠在一起的细长条：并集要排三千条段的序、行行如此，超预算就只累加（仍然画得出来）
    let mut b = OutlineBuilder::new(0.0, 0.0);
    for k in 0..3000 {
        let x = (k % 50) as f32 * 0.1;
        rect(&mut b, x, 0.0, x + 3.0, 2.0, true);
    }
    let t = std::time::Instant::now();
    let m = b.rasterize(true).unwrap();
    assert!(!m.union);
    assert!(t.elapsed().as_millis() < 500, "{:?}", t.elapsed());
}

/// 随机的轮廓（直线、二次、三次混着，可以自相交、可以反向）：按非零规则，同一组轮廓画两遍与画一遍覆盖的地方一样，
/// 并集的结果逐像素相同（只差量化的一级）；什么坐标都不能 panic。SILKY_FUZZ_ROUNDS 加大轮数、SILKY_FUZZ_SEED 换一组
#[test]
fn random_outlines_union_like_nonzero_fill() {
    let rounds: u64 = std::env::var("SILKY_FUZZ_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
    let mut st = std::env::var("SILKY_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x7a5e_u64) | 1;
    let mut next = move || {
        st ^= st << 13;
        st ^= st >> 7;
        st ^= st << 17;
        st
    };
    let mut f = |span: f32| (next() % 100_000) as f32 / 100_000.0 * span;
    for round in 0..rounds {
        let span = [3.0, 12.0, 40.0][round as usize % 3];
        let contours: Vec<Vec<(u8, [f32; 6])>> = (0..1 + (f(3.0) as usize))
            .map(|_| (0..2 + (f(6.0) as usize)).map(|_| ((f(3.0) as u8).min(2), std::array::from_fn(|_| f(span) - span / 4.0))).collect())
            .collect();
        let (dx, dy) = (f(1.0), f(1.0));
        let draw = |times: usize, overlaps: bool| {
            let mut b = OutlineBuilder::new(dx, dy);
            for _ in 0..times {
                for c in &contours {
                    b.move_to(c[0].1[4], c[0].1[5]);
                    for (kind, p) in &c[1..] {
                        match kind {
                            0 => b.line_to(p[4], p[5]),
                            1 => b.quad_to(p[0], p[1], p[4], p[5]),
                            _ => b.curve_to(p[0], p[1], p[2], p[3], p[4], p[5]),
                        }
                    }
                    b.close();
                }
            }
            b.rasterize(overlaps)
        };
        // 只比并集那条路：先累加的那条（静态字体用）假定轮廓不自相交，正反两圈在同一个像素里会抵消，本来就不对随机轮廓负责
        let once = draw(1, true);
        {
            let twice = draw(2, true);
            match (&once, &twice) {
                (None, None) => {}
                (Some(a), Some(b)) => {
                    assert_eq!((a.left, a.top, a.width, a.height), (b.left, b.top, b.width, b.height), "第 {round} 轮");
                    let worst = a.data.iter().zip(&b.data).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
                    assert!(worst <= 1, "第 {round} 轮：画两遍差了 {worst}/255：({dx}, {dy}) {contours:?}");
                }
                _ => panic!("第 {round} 轮：一个有墨迹一个没有：{contours:?}"),
            }
        }
    }
}

/// 一次栅格化里的各个竖直相位，与逐个相位各栅格化一遍的一样（细行各自取整到 8 位，平均后差不过一阶）
#[test]
fn one_tall_bitmap_holds_every_vertical_phase() {
    use cosmic_text::skrifa::outline::OutlinePen;
    let mut o = Outline::default();
    o.move_to(1.3, -2.2);
    o.curve_to(9.1, -3.7, 12.4, 6.8, 5.6, 9.3);
    o.quad_to(0.2, 8.9, 2.6, 4.4);
    o.line_to(3.1, 0.7);
    o.close();
    let tall = o.rasterize_phases(0.25, 4, false).unwrap();
    assert_eq!(tall.top.rem_euclid(4), 0, "上缘落在整像素行上");
    let sub = |x: i32, r: i32| {
        let (c, r) = (x - tall.left, r + tall.top);
        if c < 0 || c >= tall.width as i32 || r < 0 || r >= tall.height as i32 { 0.0 } else { f64::from(tall.data[(r * tall.width as i32 + c) as usize]) }
    };
    for p in 0..4 {
        let one = o.rasterize(0.25, p as f32 * 0.25, false).unwrap();
        for y in -16..8 {
            for x in -2..16 {
                let (c, r) = (x - one.left, y + one.top);
                let want = if c < 0 || c >= one.width as i32 || r < 0 || r >= one.height as i32 { 0.0 } else { f64::from(one.data[(r * one.width as i32 + c) as usize]) };
                let got = (0..4).map(|k| sub(x, 4 * y - p + k)).sum::<f64>() / 4.0;
                assert!((got - want).abs() <= 1.0, "相位 {p} ({x}, {y})：{got} 该是 {want}");
            }
        }
    }
}

#[test]
fn fractional_phase_keeps_the_bottom_of_the_glyph() {
    // 最后一条有墨的子行在 3 到 4 之间同时贡献给两个相位，后一个相位正好下移一整像素。
    for rows in 1..=32 {
        let height = crate::typeset::phased_height(rows);
        for phase in 0..=4 {
            assert!((rows - 1 + phase) / 4 < height);
        }
    }
}

#[test]
fn subpixel_offsets_move_the_ink() {
    // x 往右、y 往下各 1/4 像素：覆盖率整体平移，位图原点不变
    let draw = |dx: f32, dy: f32| {
        let mut b = OutlineBuilder::new(dx, dy);
        rect(&mut b, 1.0, -1.0, 3.0, 2.0, true);
        b.rasterize(false).unwrap()
    };
    let m = draw(0.25, 0.25);
    assert!((at(&m, 1, 2) - 0.75 * 0.75).abs() < 0.5 / 255.0);
    assert!((at(&m, 3, -1) - 0.25 * 0.25).abs() < 0.5 / 255.0);
    assert_eq!((m.left, m.top), (1, 2));
}
