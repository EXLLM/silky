// 测试用（polar_gpu_tests.rs）：接在 optic_common.wgsl、polar.wgsl 后面。
// - polar_chain：每个线程把一串元件从眼睛倒着推一遍（第一条记眼睛那头光的方向），写出三个通道的 A、B、C 与对照；
// - polar_stress：在给定的点上求应力张量

struct Ev {
    // 种类（−1 开头、0 界面、1 偏振膜、2 波片、3 空），界面为反射时 y 为 1，界面的折射率比或波片的 δ
    kind: vec4<f32>,
    // 界面：光射来的方向；膜、波片：轴（三维，投到垂直于光线的平面上）；开头：眼睛那头光的方向
    v: vec4<f32>,
    // 界面：朝着光来的法线；膜：三个通道的 k1
    n: vec4<f32>,
    // 膜：三个通道的 k2
    k: vec4<f32>,
}

@group(0) @binding(1) var<storage, read> evs: array<Ev>;
@group(0) @binding(2) var<storage, read_write> result: array<vec4<f32>>;

const STEPS: u32 = 6u;

@compute @workgroup_size(1)
fn polar_chain(@builtin(global_invocation_id) id: vec3<u32>) {
    let base = id.x * (STEPS + 1u);
    var ch = chain_start(evs[base].v.xyz);
    for (var k = 1u; k <= STEPS; k += 1u) {
        let e = evs[base + k];
        if (e.kind.x == 0.0) {
            cross_face(&ch, e.v.xyz, e.n.xyz, e.kind.z, e.kind.y > 0.5);
        } else if (e.kind.x == 1.0) {
            film(&ch, e.v.xyz, e.n.xyz, e.k.xyz);
        } else if (e.kind.x == 2.0) {
            let t = e.v.xyz - dot(e.v.xyz, ch.f) * ch.f;
            retard(&ch, normalize(t), e.kind.z);
        }
    }
    result[id.x * 3u] = ch.a[0];
    result[id.x * 3u + 1u] = vec4<f32>(ch.b[0].xyz, select(-1.0, ch.gamma, ch.split));
    result[id.x * 3u + 2u] = vec4<f32>(ch.c[0].xyz, 0.0);
}

@group(0) @binding(3) var<storage, read> points: array<vec2<f32>>;

@compute @workgroup_size(1)
fn polar_stress(@builtin(global_invocation_id) id: vec3<u32>) {
    let q = points[id.x];
    result[id.x] = vec4<f32>(stress_at(q), scene(q).d);
}
