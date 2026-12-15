// 中心及四个邻点。CPU 从读回的距离、梯度和高度独立差分。
@group(0) @binding(1) var<storage, read_write> samples: array<vec4<f32>>;

@compute @workgroup_size(1)
fn probe_field(@builtin(global_invocation_id) id: vec3<u32>) {
    let steps = array(vec2f(0,0), vec2f(1,0), vec2f(-1,0), vec2f(0,1), vec2f(0,-1));
    let p = vec2f(73.25, 49.75) + steps[id.x]*0.03125;
    let f = scene(p);
    let i = id.x*3u;
    samples[i] = vec4f(f.d, f.g, top_z(p));
    samples[i+1u] = vec4f(f.h[0], f.h[1]);
    samples[i+2u] = vec4f(top_normal(p), scene_lite(p).x);
}
