//! 森林的测试：投影、镜头平移、Mipmap。

use super::*;

#[test]
fn inverse_undoes_the_projection() {
    let v = view_matrix(
        [1.0, 0.0, 0.0],
        [0.0, 0.99, -0.12],
        [0.0, 0.12, 0.99],
        [0.3, 1.65, -0.2],
    );
    let m = mul(&projection(0.8, 0.49, 0.21, [0.001, -0.002]), &v);
    let i = inverse(&m);
    let id = mul(&i, &m);
    for (c, col) in id.iter().enumerate() {
        for (r, x) in col.iter().enumerate() {
            assert!((x - if c == r { 1.0 } else { 0.0 }).abs() < 1e-4, "{id:?}");
        }
    }
}

#[test]
fn shifted_lens_keeps_verticals_and_lowers_the_horizon() {
    // 平视、镜头上移：正前方与眼睛一样高的点落在 -shift/tan_v，竖直的一条线（同一个 x、z，不同高度）在画面上 x 不变
    let eye = [0.0, 1.65, 0.0];
    let m = mul(
        &projection(0.73, 0.4877, 0.2126, [0.0; 2]),
        &view_matrix([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], eye),
    );
    let ndc = |p: [f32; 3]| {
        let c: [f32; 4] =
            std::array::from_fn(|r| (0..3).map(|k| m[k][r] * p[k]).sum::<f32>() + m[3][r]);
        [c[0] / c[3], c[1] / c[3]]
    };
    assert!((ndc([0.0, 1.65, 40.0])[1] + 0.2126 / 0.4877).abs() < 1e-4);
    let (a, b) = (ndc([-9.0, 0.0, 20.0]), ndc([-9.0, 30.0, 20.0]));
    assert!((a[0] - b[0]).abs() < 1e-5 && b[1] > a[1]);
}

#[test]
fn mips_keep_the_coverage_of_thin_cards() {
    let levels = decode(DEAD, true, true);
    let cov = |l: &Level| {
        l.data.chunks_exact(4).filter(|p| p[3] >= 128).count() as f32 / (l.w * l.h) as f32
    };
    let c0 = cov(&levels[0]);
    for l in levels.iter().take(6).skip(1) {
        assert!((cov(l) - c0).abs() < c0 * 0.25 + 0.002, "{} {}", cov(l), c0);
    }
}
