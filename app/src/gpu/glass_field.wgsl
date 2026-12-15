// 按绘制批次的图元数量建两套管线，常见的 1–3 块不用给多项式递推留空间。
// 多图元管线只处理 4–8 块。与 glass.rs 的 FieldMode 对应。
override MANY: bool = false;

// 距离 d、梯度 g（朝外；融合处长度不到 1）、黑塞矩阵 h（对称）；m 为过这一点的梯度线从边缘往里走到中轴（两边的边一样近的地方）有多深，
// 窄的玻璃（胶囊、细条）两侧的倒角在那里碰头，对面倒角折过来的光也要算（见 irradiance）
struct Field {
    d: f32,
    g: vec2<f32>,
    h: mat2x2<f32>,
    m: f32,
}

// a·bᵀ
fn outer2(a: vec2<f32>, b: vec2<f32>) -> mat2x2<f32> {
    return mat2x2<f32>(a * b.x, a * b.y);
}

fn neg(f: Field) -> Field {
    return Field(-f.d, -f.g, f.h * -1.0, f.m);
}

// 圆角矩形。圆角那一角（四条边都退进 r 之后剩下的那一块之外）是到圆心的距离：梯度沿半径、黑塞 (I − nnᵀ)/l；
// 四条边外与里面是分段线性的，黑塞为 0。圆心上 l → 0（那里本来就没有方向），曲率封顶在半个逻辑像素。
// 中轴：圆角的梯度线都汇到圆心，圆心就在中轴上（深 r）；边上的梯度线垂直往里，碰到从圆心出发的 45° 斜线（深 b⊥ − |p∥|）
// 或中间那一段（深 b）为止
fn box_field(p: vec2<f32>, b: vec2<f32>, r0: f32) -> Field {
    let r = min(r0, min(b.x, b.y));
    let a = abs(p);
    let w = a - b + r;
    let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    if (all(w > vec2<f32>(0.0))) {
        let l = length(w);
        let n = s * w / l;
        return Field(l - r, n, (mat2x2<f32>(1.0, 0.0, 0.0, 1.0) - outer2(n, n)) * (1.0 / max(l, 0.5)), r);
    }
    let along_x = w.x > w.y;
    let g = select(vec2<f32>(0.0, s.y), vec2<f32>(s.x, 0.0), along_x);
    let m = select(min(b.x - a.x, b.y), min(b.y - a.y, b.x), along_x);
    return Field(max(w.x, w.y) - r, g, mat2x2<f32>(0.0, 0.0, 0.0, 0.0), max(m, 0.0));
}

// 第 i 块形状；有边框宽度时只要外框减去内框剩下的一圈（输入框的边框）
fn shape_field(p: vec2<f32>, i: i32) -> Field {
    let c = p - u.rects[i].xy;
    let r = u.shapes[i].x;
    var f = box_field(c, u.rects[i].zw, r);
    let ring = u.shapes[i].w;
    if (ring > 0.0) {
        let inner = neg(box_field(c, max(u.rects[i].zw - ring, vec2<f32>(0.0)), max(r - ring, 0.0)));
        if (inner.d > f.d) {
            f = inner;
        }
        f.m = min(f.m, ring * 0.5);
    }
    return f;
}

// 三块时取 E[min(d_i + X_i)]，X_i 独立均匀分布在 [-k/2,k/2]。
// 对排序后的距离 a≤b≤c，把生存概率的乘积分段积分即得下式（没有随机采样）。
// w 是对输入距离的一阶偏导，q.x 是 yz 的混合二阶偏导乘 k，另两项轮换。
// c-a≥k 时 v=0，恰好退化为原来的两块融合。CPU 轮廓见 goo.rs。
struct Blend3 {
    d: f32,
    w: vec3<f32>,
    q: vec3<f32>,
}

fn blend3(d: vec3<f32>, k: f32) -> Blend3 {
    let xy = d.x > d.y;
    let t = select(d, d.yxz, xy);
    let yz = t.y > t.z;
    let r = select(t, t.xzy, yz);
    let last = r.x > r.y;
    let abc = select(r, r.yxz, last);
    let uv = max(vec2<f32>(k) - (abc.yz - abc.xx), vec2<f32>(0.0)) / k;
    let u0 = uv.x;
    let v = uv.y;
    let v2 = v * v;
    let dist = abc.x - k * (2.0 * u0 * u0 * u0 + v2 * v * (2.0 * (1.0 - u0) + v)) / 12.0;
    let wb = 0.5 * u0 * u0 - v2 * v / 6.0;
    let wc = v2 * (0.5 * (1.0 - u0) + v / 3.0);
    var w = vec3<f32>(1.0 - wb - wc, wb, wc);
    var q = vec3<f32>(0.5 * v2, (1.0 - u0) * v + 0.5 * v2, u0 - 0.5 * v2);
    // 按相反顺序交换，权重回到原来的图元顺序。
    w = select(w, w.yxz, last);
    q = select(q, q.yxz, last);
    w = select(w, w.xzy, yz);
    q = select(q, q.xzy, yz);
    return Blend3(dist, select(w, w.yxz, xy), select(q, q.yxz, xy));
}

fn field3(a: Field, b: Field, c: Field, k: f32) -> Field {
    let f = blend3(vec3<f32>(a.d, b.d, c.d), k);
    let w = f.w;
    let q = f.q / k;
    let ab = a.g - b.g;
    let ac = a.g - c.g;
    let bc = b.g - c.g;
    let fold = outer2(ab, ab) * q.z + outer2(ac, ac) * q.y + outer2(bc, bc) * q.x;
    return Field(f.d, a.g * w.x + b.g * w.y + c.g * w.z,
        a.h * w.x + b.h * w.y + c.h * w.z - fold, dot(vec3<f32>(a.m, b.m, c.m), w));
}

// 4–8 块仍算同一个均匀期望最小值。对距离排序，令 b_i=(d_i-d_0)/k、t=1-b_i。
// 第 i 块使距离减少 k∫₀ᵗ(t-x)P(x)dx，P=x∏_{0<j<i}(x+b_j)。
// x^r 的积分为 t^(r+2)/((r+1)(r+2))。只保留非负幂系数，避免相近距离相减求根。
// 同步对多项式求导：v 为值，g 为位置导数，a 为沿三个材质参数和 m 的方向导数
// （即按距离偏导混合的参数），dx/dy 为 (g,a.xy) 的位置导数。
struct SampleField {
    v: f32,
    g: vec2<f32>,
    a: vec4<f32>,
    dx: vec4<f32>,
    dy: vec4<f32>,
}

fn sample_shape(p: vec2<f32>, i: i32) -> SampleField {
    let f = shape_field(p, i);
    return SampleField(f.d, f.g, vec4<f32>(shape_params(i), f.m),
        vec4<f32>(f.h[0], 0.0, 0.0), vec4<f32>(f.h[1], 0.0, 0.0));
}

fn plus(x: SampleField, y: SampleField) -> SampleField {
    return SampleField(x.v+y.v, x.g+y.g, x.a+y.a, x.dx+y.dx, x.dy+y.dy);
}

fn times(x: SampleField, s: f32) -> SampleField {
    return SampleField(x.v*s, x.g*s, x.a*s, x.dx*s, x.dy*s);
}

fn product(x: SampleField, y: SampleField) -> SampleField {
    var z = SampleField(x.v*y.v, x.g*y.v + y.g*x.v, x.a*y.v + y.a*x.v,
        x.dx*y.v + y.dx*x.v, x.dy*y.v + y.dy*x.v);
    let gx = vec4<f32>(x.g, x.a.xy);
    let gy = vec4<f32>(y.g, y.a.xy);
    z.dx += gx*y.g.x + gy*x.g.x;
    z.dy += gx*y.g.y + gy*x.g.y;
    return z;
}

// 只移动距离和图元编号。只有落入融合范围的图元才需要取完整微分和材质。
fn ordered_shapes(p: vec2<f32>, n: i32) -> array<vec2<f32>, 8> {
    var ordered: array<vec2<f32>, 8>;
    for (var i = 0; i < n; i++) {
        let x = vec2<f32>(shape_field(p, i).d, f32(i));
        var j = i;
        while (j > 0 && ordered[j - 1].x > x.x) {
            ordered[j] = ordered[j - 1];
            j--;
        }
        ordered[j] = x;
    }
    return ordered;
}

fn many(p: vec2<f32>, n: i32, k: f32) -> SampleField {
    let ordered = ordered_shapes(p, n);
    let first = sample_shape(p, i32(ordered[0].y));
    var one: SampleField;
    one.v = 1.0;
    // P 的 x¹…x⁷ 系数。固定槽位避免每次在私有数组中动态寻址。
    var c0 = one;
    var c1: SampleField;
    var c2: SampleField;
    var c3: SampleField;
    var c4: SampleField;
    var c5: SampleField;
    var c6: SampleField;
    var result = first;
    for (var i = 1; i < n; i++) {
        if (ordered[i].x - first.v >= k) { break; }
        let b = times(plus(sample_shape(p, i32(ordered[i].y)), times(first, -1.0)), 1.0 / k);
        let t = plus(one, times(b, -1.0));
        var integral = times(c6, 1.0 / 72.0);
        integral = plus(product(integral, t), times(c5, (1.0 / 56.0)));
        integral = plus(product(integral, t), times(c4, (1.0 / 42.0)));
        integral = plus(product(integral, t), times(c3, (1.0 / 30.0)));
        integral = plus(product(integral, t), times(c2, (1.0 / 20.0)));
        integral = plus(product(integral, t), times(c1, (1.0 / 12.0)));
        integral = plus(product(integral, t), times(c0, (1.0 / 6.0)));
        result = plus(result, times(product(product(t, t), product(t, integral)), -k));
        if (i + 1 >= n) { break; }
        // P ← (x+b)P，倒序更新以免覆盖前一项。
        c6 = plus(c5, product(b, c6));
        c5 = plus(c4, product(b, c5));
        c4 = plus(c3, product(b, c4));
        c3 = plus(c2, product(b, c3));
        c2 = plus(c1, product(b, c2));
        c1 = plus(c0, product(b, c1));
        c0 = product(b, c0);
    }
    return result;
}

// 两块按三次多项式光滑并集融在一起：差 δ = |a − b| 在 k 之内时 d = min(a, b) − k·s³/6，s = 1 − δ/k。
// 两边的梯度按 s²/2 混合（大的那边分得 s²/2），黑塞多一项 −(s/k)·ΔgΔgᵀ，在融合的边界上连续地降到 0：
// 二次的光滑并集在那里黑塞是跳的，折射过去的直线在接缝上弯出一道折痕。
// 融合半径按 1.5 倍放大：正对着的两条边在相距融合半径的一半时连起来，与旧的二次并集一样
fn scene(p: vec2<f32>) -> Field {
    var f = Field(1e5, vec2<f32>(0.0), mat2x2<f32>(0.0, 0.0, 0.0, 0.0), 0.0);
    let k = max(merge_radius(), 1e-3) * 1.5;
    let n = i32(u.count);
    if (MANY) {
        let r = many(p, n, k);
        return Field(r.v, r.g, mat2x2<f32>(r.dx.xy, r.dy.xy), r.a.w);
    }
    if (n == 3) {
        return field3(shape_field(p, 0), shape_field(p, 1), shape_field(p, 2), k);
    }
    if (n == 0) { return f; }
    f = shape_field(p, 0);
    if (n == 2) {
        let fi = shape_field(p, 1);
        let s = max(k - abs(fi.d - f.d), 0.0) / k;
        let w = 0.5 * s * s;
        let dg = fi.g - f.g;
        let fold = outer2(dg, dg) * (s / k);
        if (fi.d < f.d) {
            f = Field(fi.d - k * s * s * s / 6.0, mix(fi.g, f.g, w), fi.h * (1.0 - w) + f.h * w - fold, mix(fi.m, f.m, w));
        } else {
            f = Field(f.d - k * s * s * s / 6.0, mix(f.g, fi.g, w), f.h * (1.0 - w) + fi.h * w - fold, mix(f.m, fi.m, w));
        }
    }
    return f;
}

// 光线求交时要反复取高度。只传播 (距离, 三个参数方向导数)，
// 不在动态索引的数组里保存梯度与黑塞。递推与 many 相同。
fn lite_product(x: vec4<f32>, y: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(x.x*y.x, x.yzw*y.x + y.yzw*x.x);
}

fn many_lite(p: vec2<f32>, n: i32, k: f32) -> vec4<f32> {
    let ordered = ordered_shapes(p, n);
    let first = vec4<f32>(ordered[0].x, shape_params(i32(ordered[0].y)));
    let one = vec4<f32>(1.0, 0.0, 0.0, 0.0);
    // P 的 x¹…x⁷ 系数。固定槽位避免每次在私有数组中动态寻址。
    var c0 = one;
    var c1: vec4<f32>;
    var c2: vec4<f32>;
    var c3: vec4<f32>;
    var c4: vec4<f32>;
    var c5: vec4<f32>;
    var c6: vec4<f32>;
    var result = first;
    for (var i = 1; i < n; i++) {
        if (ordered[i].x - first.x >= k) { break; }
        let b = (vec4<f32>(ordered[i].x, shape_params(i32(ordered[i].y))) - first) * (1.0 / k);
        let t = one - b;
        var integral = c6 * (1.0 / 72.0);
        integral = lite_product(integral, t) + c5 * (1.0 / 56.0);
        integral = lite_product(integral, t) + c4 * (1.0 / 42.0);
        integral = lite_product(integral, t) + c3 * (1.0 / 30.0);
        integral = lite_product(integral, t) + c2 * (1.0 / 20.0);
        integral = lite_product(integral, t) + c1 * (1.0 / 12.0);
        integral = lite_product(integral, t) + c0 * (1.0 / 6.0);
        result -= k * lite_product(lite_product(t, t), lite_product(t, integral));
        if (i + 1 >= n) { break; }
        c6 = c5 + lite_product(b, c6);
        c5 = c4 + lite_product(b, c5);
        c4 = c3 + lite_product(b, c4);
        c3 = c2 + lite_product(b, c3);
        c2 = c1 + lite_product(b, c2);
        c1 = c0 + lite_product(b, c1);
        c0 = lite_product(b, c0);
    }
    return result;
}

// 只要距离与混合后的参数（x 为距离，yzw 为shape_params 返回的参数，融合处按权重混合）。大部分像素只用得到这些：外面只有投影，倒角以里是平的，
// 梯度、黑塞只在倒角那一圈里求
fn scene_lite(p: vec2<f32>) -> vec4<f32> {
    var d = 1e5;
    var at = vec3<f32>(0.0);
    let k = max(merge_radius(), 1e-3) * 1.5;
    let n = i32(u.count);
    if (MANY) {
        return many_lite(p, n, k);
    }
    if (n == 3) {
        let f = blend3(vec3<f32>(shape_field(p, 0).d, shape_field(p, 1).d, shape_field(p, 2).d), k);
        return vec4<f32>(f.d, shape_params(0) * f.w.x + shape_params(1) * f.w.y + shape_params(2) * f.w.z);
    }
    if (n == 0) { return vec4<f32>(d, at); }
    d = shape_field(p, 0).d;
    at = shape_params(0);
    if (n == 2) {
        let di = shape_field(p, 1).d;
        let ai = shape_params(1);
        let s = max(k - abs(di - d), 0.0) / k;
        let w = 0.5 * s * s;
        at = select(mix(at, ai, w), mix(ai, at, w), di < d);
        d = min(d, di) - k * s * s * s / 6.0;
    }
    return vec4<f32>(d, at);
}
