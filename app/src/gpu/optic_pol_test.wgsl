// 测试用（optic_gpu_tests.rs 的 stokes_matches_jones_vectors）：接在 optic_common.wgsl 后面。
// 每个线程把一串界面（STEPS 个）依次作用在自然光上，写出最后的强度

struct Event {
    // 光线方向、折射率比（对面 / 这边）
    d: vec4<f32>,
    // 朝着光线来的法线、1 为反射那一支（0 为透射）
    n: vec4<f32>,
}

@group(0) @binding(1) var<storage, read> events: array<Event>;
@group(0) @binding(2) var<storage, read_write> result: array<f32>;

const STEPS: u32 = 4u;

@compute @workgroup_size(1)
fn pol_chain(@builtin(global_invocation_id) id: vec3<u32>) {
    var p = unpolarized(events[id.x * STEPS].d.xyz, 1.0);
    for (var k = 0u; k < STEPS; k += 1u) {
        let e = events[id.x * STEPS + k];
        p = pol_at(p, e.d.xyz, e.n.xyz, e.d.w, e.n.w > 0.5);
    }
    result[id.x] = p.s.x;
}
