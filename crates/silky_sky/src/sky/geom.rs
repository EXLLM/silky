//! 方向与向量：归一化、叉积、点积、绕轴旋转，星空的朝向。

pub(super) fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / l, v[1] / l, v[2] / l]
}

pub(super) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(super) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// 绕单位轴旋转（Rodrigues）
pub(super) fn rotate(v: [f32; 3], axis: [f32; 3], angle: f32) -> [f32; 3] {
    let (s, c) = angle.sin_cos();
    let w = cross(axis, v);
    let k = dot(axis, v) * (1.0 - c);
    std::array::from_fn(|i| v[i] * c + w[i] * s + axis[i] * k)
}

/// 恒星天球的朝向：世界 → 恒星坐标的三行（x 银道面上、y 银极、z 银心）。
/// 银河摆成从左下斜跨到右上，银心在画面里。天球绕天极按真实的速度转；转出画面就没有银河了，所以在两个小时里来回摆，看上去一样是在转
pub(super) fn star_frame(t: f32) -> [[f32; 3]; 3] {
    let center = normalize([0.1, 0.46, 0.88]);
    let tilted_up = [0.62_f32.sin(), 0.62_f32.cos(), 0.0];
    let k = dot(tilted_up, center);
    let pole = normalize(std::array::from_fn(|i| tilted_up[i] - center[i] * k));
    let east = cross(pole, center);
    let axis = normalize([0.0, 0.77, 0.64]);
    let spin = 0.26 * (t * std::f32::consts::TAU / 7200.0).sin();
    [east, pole, center].map(|row| rotate(row, axis, -spin))
}
