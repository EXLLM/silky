@group(0) @binding(0) var layer: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
struct Exposure {
    count: vec4<u32>,
    taps: array<vec4<f32>,128>,
}
@group(0) @binding(2) var<uniform> exposure: Exposure;

@vertex fn vs(@builtin(vertex_index) i:u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    return vec4<f32>(p * 2. - 1., 0., 1.);
}

// Silky 的绘制目标是预乘的 gamma 编码颜色。先转到线性空间，配对时硬件插值才正确。
@fragment fn decode(@builtin(position) p:vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(layer,vec2<i32>(p.xy),0);
    let v = max(c.rgb/max(c.a,1e-6),vec3<f32>(0.));
    let rgb = select(pow((v+0.055)/1.055,vec3<f32>(2.4)), v/12.92, v<=vec3<f32>(0.04045));
    return vec4<f32>(rgb*c.a,c.a);
}

@fragment fn blur(@builtin(position) p:vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(layer));
    var c = vec4<f32>(0.);
    for (var i=0u; i<exposure.count.x; i++) {
        let tap = exposure.taps[i];
        let q = p.xy+tap.xy;
        // 窗口外是透明色，不能把最外面一行拉伸成条纹。
        let cover = clamp(min(q+0.5,size+0.5-q),vec2<f32>(0.),vec2<f32>(1.));
        c += textureSampleLevel(layer,linear_sampler,q/size,0.)*(tap.z*cover.x*cover.y);
    }
    let v = max(c.rgb/max(c.a,1e-6),vec3<f32>(0.));
    let rgb = select(1.055*pow(v,vec3<f32>(1./2.4))-0.055,12.92*v,v<=vec3<f32>(0.0031308));
    return vec4<f32>(rgb*c.a,c.a);
}
