// 极光图覆盖的范围（km）：图的中心在相机前方 AURORA_AHEAD 处。地面 xz → 图上坐标
const AURORA_SPAN: f32 = 1800.0;
const AURORA_AHEAD: f32 = 300.0;

fn aurora_uv(xz: vec2<f32>) -> vec2<f32> {
    return (xz - vec2<f32>(0.0, AURORA_AHEAD)) / AURORA_SPAN + 0.5;
}
