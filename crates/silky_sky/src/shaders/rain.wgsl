// 雨：一层层往下落的细线。一层是一排排竖着的格子，每一列有自己的速度，每一格里最多一滴。
// 远的层在天空的合成里（挡在人物后面），近的层在页面的光影里（落在人物和气泡前面）。
//
// 一滴雨像一个小小的鱼眼镜头：看进去是压缩过的整个环境，大半是头顶的天、小半是脚下的地（drop_radiance）。
// 所以雨线在暗的山、水、人物前面是亮的，在亮的天上几乎看不见、甚至略暗——真实的雨就是这样。原来在色调映射之后
// 一律往固定的浅灰色叠，亮处暗处一样显眼，像一层贴图。远的层在 HDR 里按辐亮度混进去（composite.wgsl），
// 近的层落在人物、气泡前面，在显示颜色上混（page.wgsl），颜色按同一台相机把雨滴的辐亮度映射出来。
// 离镜头近的雨落在焦点（人物，两三米外）前面，是虚的：线宽按虚焦的弥散圈加宽、亮度按宽度摊薄（rain_layer 的 blur）

fn rain_hash(p: vec2<f32>) -> vec2<f32> {
    var q = fract(vec3<f32>(p.x, p.y, p.x) * vec3<f32>(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    return fract((q.xx + q.yz) * q.zy);
}

// 阵风：雨的倾斜随时间、随横向位置慢慢变（一阵一阵吹过去），在 weather.z 的基础上加减
fn gust(s: vec2<f32>) -> f32 {
    let t = u.time.x;
    return 0.05 * sin(t * 0.41 + s.x * 0.9) + 0.03 * sin(t * 1.13 - s.x * 2.3 + 1.7);
}

// 一层雨。s 为按屏幕高度量的坐标（y 朝下），width 为线宽，size 为（列宽，一滴占的长度），len 为线长占格子的比例，
// blur 为虚焦的弥散圈（同 width 的单位，0 为在焦点上）
fn rain_layer(s: vec2<f32>, seed: f32, size: vec2<f32>, speed: f32, len: f32, width: f32, density: f32, blur: f32) -> f32 {
    let t = u.time.x;
    let x = s.x + s.y * (u.weather.z + gust(s));
    let col = floor(x / size.x);
    let h = rain_hash(vec2<f32>(col, seed));
    let y = (s.y - t * speed * (0.75 + 0.5 * h.x)) / size.y + h.y * 37.0;
    let row = floor(y);
    let r = rain_hash(vec2<f32>(col * 1.7 + seed, row));
    if (r.x > density) {
        return 0.0;
    }
    // 虚焦：线宽按弥散圈加宽，亮度（一滴雨的光）按宽度摊薄
    let w = sqrt(width * width + blur * blur);
    let dx = abs(fract(x / size.x) - (0.2 + 0.6 * r.y)) * size.x;
    let line = (1.0 - smoothstep(w * 0.3, w, dx)) * width / w;
    let f = fract(y) / len;
    if (f >= 1.0) {
        return 0.0;
    }
    // 头（下端）亮，尾巴淡出去；虚了的头尾也是软的
    let soft = 0.08 + blur / max(size.y * len, 1e-4);
    return line * smoothstep(0.0, 0.7, f) * smoothstep(1.0, 1.0 - soft, f) * (0.45 + 0.55 * r.y);
}

// 雨幕：风把一片片密一点的雨吹过去，雨才有纵深，不是一张均匀的贴图
fn rain_veil(s: vec2<f32>) -> f32 {
    let q = vec2<f32>(s.x * 0.5 - u.time.x * 0.09, s.y * 0.14 - u.time.x * 0.02);
    return 0.55 + 0.9 * textureSampleLevel(noise_t, wrapped, q, 3.0).r;
}

// 一滴雨看进去的辐亮度：整片天的平均（头顶的辐照度 / π）占大半，脚下的地占小半；水滴的边缘还把亮的天全反射过来，
// 整体比环境的平均亮一些
fn drop_radiance() -> vec3<f32> {
    return (probe(vec3<f32>(0.0, 1.0, 0.0)) * 0.75 + probe(vec3<f32>(0.0, -1.0, 0.0)) * 0.25) / PI * 1.15;
}

// 雨线混进背景的比例：比背景亮的照 k 混；比背景暗的（亮的天前面）淡得多——水滴的边缘把身后亮的天也折射过来，
// 一滴雨又只占线宽的一小截，亮天前面的雨只是隐约的一道道。drop、back 为同一个空间里的颜色
fn rain_mix(drop: vec3<f32>, back: vec3<f32>, k: f32) -> f32 {
    return saturate(k) * select(0.4, 1.0, luminance(drop) > luminance(back));
}
