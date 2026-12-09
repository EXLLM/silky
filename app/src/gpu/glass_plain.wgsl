// 普通液态的透射（接在 glass.wgsl 后面）：没有膜，原样返回（偏振液态接 glass_polar.wgsl）

fn polarize(p: vec2<f32>, landing: vec2<f32>, c: vec3<f32>, landing_e: vec2<f32>, c_e: vec3<f32>) -> vec3<f32> {
    return c;
}

// 只有一个像
fn image_shift(p: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(0.0);
}

// 透过来的天空还是天空（见 glass.wgsl 的 over_backdrop）
fn passes_sky() -> f32 {
    return 1.0;
}
