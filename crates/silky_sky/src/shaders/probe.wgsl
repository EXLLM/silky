// 光照探针：一张很小的经纬度图，每个纹素是朝这个方向的表面收到的天光（余弦加权的半球积分）。
// 人物、地面、页面都用它当环境光，天空什么颜色它们就什么颜色：朝霞的粉、极光的绿，闪动时一起闪。
//
// 原来只按大气算（sky_view），没有云：阴雨天人物照的是一片没有云的浑浊的天，还带着看不见的太阳那个方向的亮斑，
// 不是阴天那种上亮下暗的灰穹顶；夕阳里被烧红的云投下来的暖光也没有。现在先把整片天连云一起画进一张小全景图
// （scene.wgsl 的 fs_capture），这里对它做余弦卷积；地面朝上反光，按整片天照到地面的辐照度乘地面的反照率。
// 结果按真实时间往上一份平滑（clock.z），云飘过时环境光慢慢变

// 整片天（含云）的辐亮度，经纬度图，地平线以下为 0
@group(0) @binding(8) var capture_t: texture_2d<f32>;
// 上一份探针
@group(0) @binding(9) var probe_old_t: texture_2d<f32>;

// 卷积时把全景图当作这么多个方向（每个取全景图 2×2 格的平均）
const CONV_W: i32 = 32;
const CONV_H: i32 = 16;

fn equirect_dir(uv: vec2<f32>) -> vec3<f32> {
    let lon = (uv.x - 0.5) * 2.0 * PI;
    let lat = (0.5 - uv.y) * PI;
    return vec3<f32>(cos(lat) * sin(lon), sin(lat), cos(lat) * cos(lon));
}

@fragment
fn fs_probe(v: V) -> @location(0) vec4<f32> {
    let n = equirect_dir(v.uv);
    var sky = vec3<f32>(0.0);
    // 整片天照到朝上的地面的辐照度、地面那半边对这个方向的余弦权重
    var up_e = vec3<f32>(0.0);
    var ground_w = 0.0;
    let d_lon = 2.0 * PI / f32(CONV_W);
    let d_lat = PI / f32(CONV_H);
    for (var j = 0; j < CONV_H; j += 1) {
        for (var i = 0; i < CONV_W; i += 1) {
            let uv = (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(f32(CONV_W), f32(CONV_H));
            let d = equirect_dir(uv);
            let solid = d_lon * d_lat * cos((0.5 - uv.y) * PI);
            let w = max(dot(n, d), 0.0) * solid;
            if (d.y > 0.0) {
                let l = textureSampleLevel(capture_t, clamped, uv, 0.0).rgb;
                sky += l * w;
                up_e += l * d.y * solid;
            } else {
                ground_w += w;
            }
        }
    }
    let e = sky + u.ground.rgb * up_e / PI * ground_w;
    let old = textureLoad(probe_old_t, vec2<i32>(v.pos.xy), 0).rgb;
    let k = select(u.clock.z, 1.0, u.clock.y > 0.5);
    return vec4<f32>(mix(old, e, k), 1.0);
}
