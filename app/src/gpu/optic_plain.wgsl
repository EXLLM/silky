// 光学玻璃的透射那一支（接在 optic.wgsl 后面）：没有膜，原样返回（偏振玻璃接 polar_view.wgsl）

fn transmitted(p: vec2<f32>, landing: vec2<f32>, through: vec3<f32>, landing_e: vec2<f32>, through_e: vec3<f32>) -> vec3<f32> {
    return through;
}

// 只有一个像
fn image_shift(p: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(0.0);
}

// 透过来的天空还是天空（偏振没变）：天空算着偏振时窗口的 alpha 照落点那里接着记（见 optic.wgsl 的 fs）
fn passes_sky() -> f32 {
    return 1.0;
}
