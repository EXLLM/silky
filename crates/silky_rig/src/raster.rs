//! 软件光栅化：把这一帧的网格画进一张 RGBA 图。
//!
//! 舞台与缩略图都走 GPU（见 gpu.rs）；这里的 CPU 画法用来在读入模型时量取景范围，也是 GPU 画法的对照。画法：
//! - 贴图预乘 alpha 并生成 mipmap，按每个网格的缩小倍数挑最接近的一级，双线性采样（与 GL 的 LINEAR_MIPMAP_NEAREST 相当），
//!   缩小显示时不起锯齿、动起来不闪；
//! - 三角形用定点数的边函数逐行求出覆盖的像素区间（区间端点逐行整数步进，见 Edge），共用的边按“左上规则”只归一个三角形：
//!   网格内部没有缝也不会重复叠色。开了背面剔除的网格（默认规范）只画屏幕上顺时针的三角形；
//! - 混合与标准 GL 渲染管线相同：普通（预乘 over）、加法、乘法；带遮罩的网格先把遮罩网格的贴图 alpha 累加成覆盖度，再乘上去
//!   （反向遮罩乘的是 1 − 覆盖度）。moc3 规范扩展的乘算色、屏幕色在取贴图时就作用上去（见 tint）。
//!   只有普通混合时由前往后画，已经不透明的像素不再取贴图（见 band）；
//! - 逐像素全用整数：像素是打包的预乘 RGBA8（与 GPU 的 8 位帧缓冲同精度），双线性插值与混合按“一次乘法算两个通道”的掩码技巧做；
//! - 画面按行切成许多细条，几个线程轮流领取（人物的脸与头发集中在几行里，均分成几大块会忙闲不均）。
//!   每条先画进线程自己的小缓冲（留在缓存里），画完当场换成界面图片要的 BGRA 写进输出，不再整帧多走一遍。
//!   小图只用当前线程；线程每帧现开、画完即退出：不用常驻的线程池，帧与帧之间没有空转的线程；
//! - 贴图往往比显示出来的人物小，放大时双线性插值把它抹软：最清晰的一级预先做一次轻微的反锐化（见 SHARPEN）

use crate::rig::{Blend, Pose, Rig};

/// 顶点坐标的亚像素精度（位）
const SUB_BITS: u32 = 4;
const SUB: i64 = 1 << SUB_BITS;
/// 贴图坐标的定点精度：16 位小数，逐像素只做整数加法
const UV_ONE: f32 = 65536.0;
/// 每多这么多像素多用一个线程，最多几个线程（也不超过机器线程数的一半，给 UI 线程等留出余地）；每条多少行
const PIXELS_PER_THREAD: usize = 160 * 1024;
const MAX_THREADS: usize = 6;
const BAND_ROWS: usize = 32;
/// 最清晰一级贴图的反锐化强度：颜色 += SHARPEN ×（颜色 − 周围 3×3 的加权平均）。
/// 放大约两倍显示时双线性插值的模糊大致被抵消，又不至于在色块边缘起明显的白边
const SHARPEN: f32 = 0.6;

const RB: u32 = 0x00ff_00ff;

/// 打包像素的两两通道按 w / 256 缩放（w 在 0..=256）
#[inline(always)]
fn scale(c: u32, w: u32) -> u32 {
    let rb = (((c & RB) * w) >> 8) & RB;
    let ag = (((c >> 8) & RB) * w) & !RB;
    rb | ag
}

/// a 与 b 之间按 f / 256 插值（f 在 0..=256）
#[inline(always)]
fn lerp(a: u32, b: u32, f: u32) -> u32 {
    let g = 256 - f;
    let rb = (((a & RB) * g + (b & RB) * f) >> 8) & RB;
    let ag = (((a >> 8) & RB) * g + ((b >> 8) & RB) * f) & !RB;
    rb | ag
}

/// 一级 mipmap：预乘 alpha 的 RGBA8，打包成 u32（r 在最低字节）。右边与下边多复制一圈边缘像素，
/// 双线性采样取右下邻居时不必判断越界
pub(crate) struct Level {
    w: usize,
    h: usize,
    stride: usize,
    /// 采样点（8 位小数）的上限
    max_x: i32,
    max_y: i32,
    px: Vec<u32>,
}

pub(crate) struct Texture {
    levels: Vec<Level>,
}

fn pack(p: [u8; 4]) -> u32 {
    u32::from_le_bytes(p)
}

fn unpack(c: u32) -> [u8; 4] {
    c.to_le_bytes()
}

/// 建一级：fill 给出第 y 行的 w 个像素，边缘多复制的一圈在这里补上
fn level(w: usize, h: usize, mut fill: impl FnMut(usize, &mut [u32])) -> Level {
    let stride = w + 1;
    let mut px = vec![0u32; stride * (h + 1)];
    for (y, row) in px.chunks_exact_mut(stride).take(h).enumerate() {
        let (pixels, pad) = row.split_at_mut(w);
        fill(y, pixels);
        pad[0] = pixels[w - 1];
    }
    let (body, below) = px.split_at_mut(stride * h);
    below.copy_from_slice(&body[stride * (h - 1)..]);
    Level { w, h, stride, max_x: ((w - 1) << 8) as i32, max_y: ((h - 1) << 8) as i32, px }
}

/// 预乘 RGBA 的反锐化（px 每行 w 个像素）：只改颜色、不动 alpha；邻居的颜色按 alpha 加权平均（透明处的颜色不参与），
/// 人物轮廓、半透明的阴影高光边上不会起亮边或暗边。权重 1-2-1 × 1-2-1 可分离：先逐行算纵向的和，再横向算。
/// 通道两两一组放进 u32 的两段 16 位里（最大 255 × 16，互不进位），一次算两个通道。
/// 贴图大半是全透明或颜色一片平的地方，那里结果就是原色，不用做除法
fn sharpened(w: usize, h: usize, px: &[u32]) -> Level {
    let (mut rb, mut ag) = (vec![0u32; w], vec![0u32; w]);
    level(w, h, |y, out| {
        let row = |y: usize| &px[y * w..][..w];
        let (above, here, below) = (row(y.saturating_sub(1)), row(y), row((y + 1).min(h - 1)));
        for x in 0..w {
            let (u, c, d) = (above[x], here[x], below[x]);
            rb[x] = (u & RB) + 2 * (c & RB) + (d & RB);
            ag[x] = ((u >> 8) & RB) + 2 * ((c >> 8) & RB) + ((d >> 8) & RB);
        }
        for (x, o) in out.iter_mut().enumerate() {
            let c = here[x];
            *o = c;
            if c >> 24 == 0 {
                continue;
            }
            let (l, r) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let sum_rb = rb[l] + 2 * rb[x] + rb[r];
            let sum_ag = ag[l] + 2 * ag[x] + ag[r];
            if sum_rb == 16 * (c & RB) && sum_ag == 16 * ((c >> 8) & RB) {
                continue;
            }
            let a = (c >> 24) as f32;
            let total = (sum_ag >> 16) as f32;
            let channel = |value: u32, sum: u32| {
                // 未预乘的颜色（0..1）：自身与周围的加权平均
                let own = (value & 0xff) as f32 / a;
                let around = (sum & 0xffff) as f32 / total;
                ((own + SHARPEN * (own - around)).clamp(0.0, 1.0) * a + 0.5) as u32
            };
            *o = channel(c, sum_rb) | (channel(c >> 8, sum_ag) << 8) | (channel(c >> 16, sum_rb >> 16) << 16) | (c & 0xff00_0000);
        }
    })
}

/// 四个打包像素的平均，四舍五入
#[inline(always)]
fn average(a: u32, b: u32, c: u32, d: u32) -> u32 {
    let lanes = |shift: u32| ((a >> shift) & RB) + ((b >> shift) & RB) + ((c >> shift) & RB) + ((d >> shift) & RB) + 0x0002_0002;
    ((lanes(0) >> 2) & RB) | (((lanes(8) >> 2) & RB) << 8)
}

/// 2×2 平均缩小一半（src 每行 stride 个像素，尺寸 cw×ch）。宽或高已经是 1 的方向上不缩
fn halved(cw: usize, ch: usize, stride: usize, src: &[u32]) -> Level {
    let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
    level(nw, nh, |y, out| {
        let (r0, r1) = (&src[(y * 2).min(ch - 1) * stride..][..cw], &src[(y * 2 + 1).min(ch - 1) * stride..][..cw]);
        if cw == 1 {
            out[0] = average(r0[0], r0[0], r1[0], r1[0]);
            return;
        }
        for (o, (t, b)) in out.iter_mut().zip(r0.as_chunks::<2>().0.iter().zip(r1.as_chunks::<2>().0)) {
            *o = average(t[0], t[1], b[0], b[1]);
        }
    })
}

impl Texture {
    /// 从（未预乘的）RGBA 像素构建：预乘后逐级 2×2 平均缩小到 1 像素。最清晰的一级用反锐化过的，
    /// 更小的几级仍由原图缩出（缩小显示本来就清楚，锐化过再缩小只会多出锯齿）
    pub(crate) fn new(w: usize, h: usize, rgba: Vec<u8>) -> Self {
        let source: Vec<u32> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                // 每段 16 位里 x = 颜色 × alpha + 127，(x + 1 + (x >> 8)) >> 8 即 x / 255（x 不到 65535 时分毫不差），一次算两个通道
                let (c, a) = (pack(*p), u32::from(p[3]));
                let over_255 = |x: u32| ((x + 0x0001_0001 + ((x >> 8) & RB)) >> 8) & RB;
                over_255((c & RB) * a + 0x007f_007f) | (over_255(((c >> 8) & 0xff) * a + 0x007f) << 8) | (a << 24)
            })
            .collect();
        // 大贴图有几十 MB：用完就放，不必等到整个函数结束
        drop(rgba);
        let mut levels = vec![sharpened(w, h, &source)];
        let (mut cw, mut ch) = (w, h);
        while cw > 1 || ch > 1 {
            // 第二级由没锐化过的原图缩出，之后每级由上一级缩出（各级都没锐化过）
            let next = match levels.as_slice() {
                [_] => halved(cw, ch, w, &source),
                [.., last] => halved(cw, ch, last.stride, &last.px),
                [] => unreachable!(),
            };
            (cw, ch) = (next.w, next.h);
            levels.push(next);
        }
        Self { levels }
    }

    pub(crate) fn size(&self) -> (usize, usize) {
        (self.levels[0].w, self.levels[0].h)
    }

    /// 各级 mipmap 的宽、高、每行的像素数（比宽多一列，见 level）与打包的预乘像素（r 在最低字节），直接上传给 GPU，见 gpu.rs
    #[cfg(feature = "gpu")]
    pub(crate) fn levels(&self) -> impl Iterator<Item = (usize, usize, usize, &[u32])> {
        self.levels.iter().map(|l| (l.w, l.h, l.stride, l.px.as_slice()))
    }
}

impl Level {
    /// 双线性采样：u、v 为该级贴图的像素坐标（16 位定点）。返回打包的预乘 RGBA；四个像素全透明时返回 0
    #[inline(always)]
    fn sample(&self, u: i32, v: i32) -> u32 {
        // 像素中心在 +0.5 处；采样点夹在贴图范围内（边缘之外取边缘像素，与 CLAMP_TO_EDGE 相同）
        let x = ((u >> 8) - 128).clamp(0, self.max_x) as usize;
        let y = ((v >> 8) - 128).clamp(0, self.max_y) as usize;
        let (x0, fx) = (x >> 8, (x & 255) as u32);
        let (y0, fy) = (y >> 8, (y & 255) as u32);
        let i = y0 * self.stride + x0;
        let (Some(&[a, b]), Some(&[c, d])) = (self.px.get(i..i + 2), self.px.get(i + self.stride..i + self.stride + 2)) else {
            return 0;
        };
        if (a | b | c | d) >> 24 == 0 {
            return 0;
        }
        lerp(lerp(a, b, fx), lerp(c, d, fx), fy)
    }
}

fn floor_div(n: i64, d: i64) -> i64 {
    n.div_euclid(d)
}

fn ceil_div(n: i64, d: i64) -> i64 {
    -(-n).div_euclid(d)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// 区间的左端（边函数沿 x 增大）
    Left,
    /// 区间的右端（边函数沿 x 减小）
    Right,
    /// 水平的边：整行要么都在内侧、要么都在外侧
    Flat,
}

/// 三角形的一条边沿着行往下走时给出的区间端点。边函数 E(x_lo + k, y_lo + 行号) = e0 + ax·k + by·行号。
/// 左端是使 E ≥ 0 的最小 k，右端是最大 k；r 为端点处的 E（左端 0 ≤ r < ax，右端 0 ≤ r < −ax，水平边为整行的 E）。
/// 下一行 E 加 by：k 加 dk 或 dk + 1，看 r 越没越过 dr（预先按 by = dk·a ± dr 拆好），像 Bresenham 画线一样只有整数加减，
/// 每行不必再做除法或浮点估算
struct Edge {
    side: Side,
    k: i64,
    r: i64,
    a: i64,
    dk: i64,
    dr: i64,
}

impl Edge {
    fn new(e0: i64, ax: i64, by: i64) -> Self {
        if ax > 0 {
            let k = ceil_div(-e0, ax);
            let dk = floor_div(-by, ax);
            Self { side: Side::Left, k, r: e0 + ax * k, a: ax, dk, dr: -by - dk * ax }
        } else if ax < 0 {
            let a = -ax;
            let k = floor_div(e0, a);
            let dk = floor_div(by, a);
            Self { side: Side::Right, k, r: e0 - a * k, a, dk, dr: by - dk * a }
        } else {
            Self { side: Side::Flat, k: 0, r: e0, a: 0, dk: 0, dr: by }
        }
    }

    #[inline(always)]
    fn next_row(&mut self) {
        match self.side {
            // E + by + ax·(k + dk) = r − dr：小于 0 就再进一格
            Side::Left if self.r < self.dr => {
                self.k += self.dk + 1;
                self.r += self.a - self.dr;
            }
            Side::Left => {
                self.k += self.dk;
                self.r -= self.dr;
            }
            // E + by − a·(k + dk) = r + dr：不小于 a 就再进一格
            Side::Right => {
                let t = self.r + self.dr;
                let carry = t >= self.a;
                self.k += self.dk + i64::from(carry);
                self.r = if carry { t - self.a } else { t };
            }
            Side::Flat => self.r += self.dr,
        }
    }
}

/// 还没选过 mipmap 级别
pub(crate) const LOD_NONE: u8 = u8::MAX;
/// 换 mipmap 级别的滞回：lod 离当前级别超过这么多才换（四舍五入的分界在 0.5）
const LOD_HOLD: f64 = 0.85;

/// 准备好的一个网格：像素坐标的顶点、所用的贴图级别等
struct Prep<'a> {
    verts: Vec<[f32; 2]>,
    fixed: Vec<[i64; 2]>,
    uvs: &'a [f32],
    indices: &'a [u16],
    level: &'a Level,
    /// 不透明度（0..=256）
    opacity: u32,
    blend: Blend,
    /// 只画正面（见 DrawData::culling）
    culling: bool,
    /// 遮罩组的序号
    mask: Option<usize>,
    /// 反向遮罩：画在遮罩之外
    inverted: bool,
    /// 乘算色、屏幕色（各 rgb，0..=256）；没有的是 None
    color: Option<[u32; 6]>,
    rows: (i64, i64),
}

impl<'a> Prep<'a> {
    fn new(rig: &'a Rig, pose: &Pose, textures: &'a [Texture], i: usize, view: View, held: &mut u8) -> Option<Self> {
        let d = &rig.drawables[i];
        let tex = textures.get(d.texture)?;
        let src = pose.draws[i].vertices();
        let verts: Vec<[f32; 2]> = src
            .as_chunks::<2>()
            .0
            .iter()
            .take(d.points)
            .map(|p| [(p[0] * view.scale + view.dx).clamp(-1e6, 1e6), (p[1] * view.scale + view.dy).clamp(-1e6, 1e6)])
            .collect();
        if verts.len() < d.points {
            return None;
        }
        let fixed: Vec<[i64; 2]> = verts.iter().map(|p| [(p[0] * SUB as f32).round() as i64, (p[1] * SUB as f32).round() as i64]).collect();
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        // 网格的缩小倍数：贴图上的面积 / 屏幕上的面积，按它挑 mipmap 级别
        let (tw, th) = tex.size();
        let (mut px_area, mut tex_area) = (0f64, 0f64);
        for t in d.indices.as_chunks::<3>().0 {
            let (a, b, c) = (usize::from(t[0]), usize::from(t[1]), usize::from(t[2]));
            let (pa, pb, pc) = (verts[a], verts[b], verts[c]);
            px_area += f64::from(((pb[0] - pa[0]) * (pc[1] - pa[1]) - (pc[0] - pa[0]) * (pb[1] - pa[1])).abs());
            let uv = |k: usize| [d.uvs[k * 2] * tw as f32, d.uvs[k * 2 + 1] * th as f32];
            let (ua, ub, uc) = (uv(a), uv(b), uv(c));
            tex_area += f64::from(((ub[0] - ua[0]) * (uc[1] - ua[1]) - (uc[0] - ua[0]) * (ub[1] - ua[1])).abs());
            for p in [pa, pb, pc] {
                lo = lo.min(p[1]);
                hi = hi.max(p[1]);
            }
        }
        if px_area <= 0.0 {
            return None;
        }
        let lod = 0.5 * (tex_area / px_area).max(1e-9).log2();
        // 网格随动作伸缩（眨眼、呼吸）时 lod 会在两级的分界处来回跨：每帧四舍五入的话这个部件在清晰 / 模糊两级之间闪。
        // 沿用上一帧的级别，直到 lod 离它超过 LOD_HOLD 才换
        let level = match *held {
            h if h != LOD_NONE && (lod - f64::from(h)).abs() < LOD_HOLD => usize::from(h),
            _ => lod.round().max(0.0) as usize,
        }
        .min(tex.levels.len() - 1);
        *held = level.min(usize::from(LOD_NONE - 1)) as u8;
        Some(Self {
            verts,
            fixed,
            uvs: &d.uvs,
            indices: &d.indices,
            level: &tex.levels[level],
            opacity: (pose.draws[i].opacity.clamp(0.0, 1.0) * 256.0).round() as u32,
            blend: d.blend,
            culling: d.culling,
            mask: None,
            inverted: d.inverted,
            color: {
                let c = pose.draws[i].color;
                (c != crate::rig::NO_COLOR).then(|| c.map(|v| (v.clamp(0.0, 1.0) * 256.0).round() as u32))
            },
            rows: (lo.floor() as i64 - 1, hi.ceil() as i64 + 1),
        })
    }

    /// 这个网格落在 [y0, y1) 行里的每个像素：shade(带内下标, 贴图坐标 u, v（16 位定点）)
    #[inline(always)]
    fn raster(&self, w: usize, y0: usize, y1: usize, mut shade: impl FnMut(usize, i32, i32)) {
        if self.rows.1 < y0 as i64 || self.rows.0 >= y1 as i64 {
            return;
        }
        let (lw, lh) = (self.level.w as f32, self.level.h as f32);
        for t in self.indices.as_chunks::<3>().0 {
            let mut k = [usize::from(t[0]), usize::from(t[1]), usize::from(t[2])];
            let (a, b, c) = (self.fixed[k[0]], self.fixed[k[1]], self.fixed[k[2]]);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            // y 轴朝下的坐标里 area > 0 是屏幕上的顺时针，即正面
            if area == 0 || (area < 0 && self.culling) {
                continue;
            }
            // 统一成边函数在内部为正的绕向
            if area < 0 {
                k.swap(1, 2);
            }
            let p = [self.fixed[k[0]], self.fixed[k[1]], self.fixed[k[2]]];
            let min_x = p[0][0].min(p[1][0]).min(p[2][0]);
            let max_x = p[0][0].max(p[1][0]).max(p[2][0]);
            let min_y = p[0][1].min(p[1][1]).min(p[2][1]);
            let max_y = p[0][1].max(p[1][1]).max(p[2][1]);
            let x_lo = floor_div(min_x, SUB).max(0);
            let x_hi = ceil_div(max_x, SUB).min(w as i64 - 1);
            let y_lo = floor_div(min_y, SUB).max(y0 as i64);
            let y_hi = ceil_div(max_y, SUB).min(y1 as i64 - 1);
            if x_lo > x_hi || y_lo > y_hi {
                continue;
            }
            // 三条边：E(x, y) 在像素 (x_lo, y_lo) 中心的值（带左上规则的偏置）、沿 x / y 走一个像素的增量
            let mut edges = [(0i64, 0i64, 0i64); 3];
            for (e, (i, j)) in edges.iter_mut().zip([(0, 1), (1, 2), (2, 0)]) {
                let (dx, dy) = (p[j][0] - p[i][0], p[j][1] - p[i][1]);
                let (cx, cy) = (x_lo * SUB + SUB / 2, y_lo * SUB + SUB / 2);
                let e0 = dx * (cy - p[i][1]) - dy * (cx - p[i][0]);
                let top_left = (dy == 0 && dx > 0) || dy < 0;
                *e = (e0 + if top_left { 0 } else { -1 }, -dy * SUB, dx * SUB);
            }
            // 贴图坐标在屏幕上的平面方程
            let v = [self.verts[k[0]], self.verts[k[1]], self.verts[k[2]]];
            let uv = |n: usize| [self.uvs[k[n] * 2] * lw, self.uvs[k[n] * 2 + 1] * lh];
            let (t0, t1, t2) = (uv(0), uv(1), uv(2));
            let det = (v[1][0] - v[0][0]) * (v[2][1] - v[0][1]) - (v[2][0] - v[0][0]) * (v[1][1] - v[0][1]);
            if det.abs() < 1e-12 {
                continue;
            }
            let plane = |c: usize| {
                let ddx = ((t1[c] - t0[c]) * (v[2][1] - v[0][1]) - (t2[c] - t0[c]) * (v[1][1] - v[0][1])) / det;
                let ddy = ((t2[c] - t0[c]) * (v[1][0] - v[0][0]) - (t1[c] - t0[c]) * (v[2][0] - v[0][0])) / det;
                (ddx, ddy, t0[c] - ddx * v[0][0] - ddy * v[0][1])
            };
            let (ux, uy, u0) = plane(0);
            let (vx, vy, v0) = plane(1);
            let (dux, dvx) = ((ux * UV_ONE) as i32, (vx * UV_ONE) as i32);
            let lim = 1e8f32;
            // 每条边逐行给出区间的一端（见 Edge），只用整数加减
            let mut steps = edges.map(|(e0, ax, by)| Edge::new(e0, ax, by));
            for y in y_lo..=y_hi {
                let (mut xs, mut xe) = (x_lo, x_hi);
                for st in &mut steps {
                    match st.side {
                        Side::Left => xs = xs.max(x_lo + st.k),
                        Side::Right => xe = xe.min(x_lo + st.k),
                        Side::Flat if st.r < 0 => xe = x_lo - 1,
                        Side::Flat => {}
                    }
                    st.next_row();
                }
                if xs > xe {
                    continue;
                }
                let (fx, fy) = (xs as f32 + 0.5, y as f32 + 0.5);
                let mut u = ((u0 + ux * fx + uy * fy) * UV_ONE).clamp(-lim, lim) as i32;
                let mut vv = ((v0 + vx * fx + vy * fy) * UV_ONE).clamp(-lim, lim) as i32;
                let row = (y as usize - y0) * w;
                for x in xs as usize..=xe as usize {
                    shade(row + x, u, vv);
                    u = u.wrapping_add(dux);
                    vv = vv.wrapping_add(dvx);
                }
            }
        }
    }
}


/// 画布坐标到像素：p · scale + (dx, dy)
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub scale: f32,
    pub dx: f32,
    pub dy: f32,
}

/// 预乘 alpha 的像素乘上乘算色、再按屏幕色提亮（与官方着色器相同：rgb·m，再 + s·a − rgb·m·s）。c 为 0..=256 的定点数
#[inline]
fn tint(t: u32, c: &[u32; 6]) -> u32 {
    let [r, g, b, a] = unpack(t);
    let ch = |x: u8, m: u32, s: u32| {
        let x = (u32::from(x) * m) >> 8;
        (x + ((u32::from(a) * s) >> 8)).saturating_sub((x * s) >> 8).min(u32::from(a)) as u8
    };
    pack([ch(r, c[0], c[3]), ch(g, c[1], c[4]), ch(b, c[2], c[5]), a])
}

/// 画一条带：out 为 [y0, y1) 行（预乘 RGBA8 打包）。
/// under 为真时（这一帧的网格都是普通混合）由前往后画：新的一层垫在已画的下面（under 运算，与由后往前叠的结果相同），
/// 已经完全不透明的像素不再取贴图。人物的头发、脸、衣服层层相叠，大半的采样就此省掉。
/// 有加法、乘法混合时它们的结果依赖底下已有的颜色，只能由后往前
#[allow(clippy::too_many_arguments)]
fn band(preps: &[Prep], mask_sets: &[Vec<usize>], mask_preps: &[Option<Prep>], w: usize, y0: usize, y1: usize, out: &mut [u32], under: bool) {
    let mut masks: Vec<Option<Vec<u8>>> = vec![None; mask_sets.len()];
    let n = preps.len();
    for i in 0..n {
        let p = &preps[if under { n - 1 - i } else { i }];
        if p.rows.1 < y0 as i64 || p.rows.0 >= y1 as i64 || p.opacity == 0 {
            continue;
        }
        let mask = match p.mask {
            Some(s) => {
                let m = masks[s].get_or_insert_with(|| {
                    let mut m = vec![0u8; out.len()];
                    for mp in mask_sets[s].iter().filter_map(|&i| mask_preps[i].as_ref()) {
                        let level = mp.level;
                        mp.raster(w, y0, y1, |at, u, v| {
                            let a = (level.sample(u, v) >> 24) as u8;
                            m[at] = m[at].saturating_add(a);
                        });
                    }
                    m
                });
                Some(&m[..])
            }
            None => None,
        };
        let (k, level, inverted, color) = (p.opacity, p.level, p.inverted, p.color);
        // 只有这样的网格才能走下面省掉乘法的快路：不透明、无遮罩、没有乘算色 / 屏幕色
        let plain = k == 256 && mask.is_none() && color.is_none();
        let src = |at: usize, u: i32, v: i32| -> u32 {
            let mut t = level.sample(u, v);
            if t == 0 {
                return 0;
            }
            if let Some(c) = color {
                t = tint(t, &c);
            }
            let k = match mask {
                Some(m) if inverted => (k * (256 - u32::from(m[at]))) >> 8,
                Some(m) => (k * (u32::from(m[at]) + 1)) >> 8,
                None => k,
            };
            scale(t, k)
        };
        match p.blend {
            // 由前往后：d 为前面各层叠出的结果，这一层只透过 d 没盖住的部分
            Blend::Normal if under && plain => p.raster(w, y0, y1, |at, u, v| {
                let d = out[at];
                if d < 0xff00_0000 {
                    let s = level.sample(u, v);
                    if s != 0 {
                        out[at] = d + scale(s, 256 - (d >> 24));
                    }
                }
            }),
            Blend::Normal if under => p.raster(w, y0, y1, |at, u, v| {
                let d = out[at];
                if d < 0xff00_0000 {
                    let s = src(at, u, v);
                    if s != 0 {
                        out[at] = d + scale(s, 256 - (d >> 24));
                    }
                }
            }),
            // 最常见的情形：不透明、无遮罩的普通混合，省掉乘不透明度；源像素不透明时直接写入
            Blend::Normal if plain => p.raster(w, y0, y1, |at, u, v| {
                let s = level.sample(u, v);
                if s >= 0xff00_0000 {
                    out[at] = s;
                } else if s != 0 {
                    let d = &mut out[at];
                    *d = s + scale(*d, 256 - (s >> 24));
                }
            }),
            Blend::Normal => p.raster(w, y0, y1, |at, u, v| {
                let s = src(at, u, v);
                if s != 0 {
                    let d = &mut out[at];
                    *d = s + scale(*d, 256 - (s >> 24));
                }
            }),
            Blend::Add => p.raster(w, y0, y1, |at, u, v| {
                let s = src(at, u, v);
                if s != 0 {
                    let (sc, dc) = (unpack(s), unpack(out[at]));
                    out[at] = pack([dc[0].saturating_add(sc[0]), dc[1].saturating_add(sc[1]), dc[2].saturating_add(sc[2]), dc[3]]);
                }
            }),
            Blend::Multiply => p.raster(w, y0, y1, |at, u, v| {
                let s = src(at, u, v);
                if s != 0 {
                    let (sc, dc) = (unpack(s), unpack(out[at]));
                    let inv = 255 - u32::from(sc[3]);
                    let ch = |i: usize| ((u32::from(sc[i]) * u32::from(dc[i]) + u32::from(dc[i]) * inv + 127) / 255).min(255) as u8;
                    out[at] = pack([ch(0), ch(1), ch(2), dc[3]]);
                }
            }),
        }
    }
}

/// 画一帧：返回 w×h 的预乘 RGBA8（打包）
/// held 为各网格上一帧所用的 mipmap 级别（LOD_NONE 为没有），长度不够时补齐
#[allow(clippy::too_many_arguments)]
pub(crate) fn render(rig: &Rig, pose: &Pose, textures: &[Texture], seq: &[usize], view: View, w: usize, h: usize, held: &mut Vec<u8>) -> Vec<u32> {
    let mut buf = vec![0u32; w * h];
    draw(rig, pose, textures, seq, view, w, h, held, &mut buf, 1, true, |src, dst| dst.copy_from_slice(src));
    buf
}

/// 总是由后往前叠（测试里与由前往后的结果对照）
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_back_to_front(rig: &Rig, pose: &Pose, textures: &[Texture], seq: &[usize], view: View, w: usize, h: usize, held: &mut Vec<u8>) -> Vec<u32> {
    let mut buf = vec![0u32; w * h];
    draw(rig, pose, textures, seq, view, w, h, held, &mut buf, 1, false, |src, dst| dst.copy_from_slice(src));
    buf
}

/// 画一帧，直接给出未预乘的 BGRA 字节（silky_flat 的图片格式）
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_bgra(rig: &Rig, pose: &Pose, textures: &[Texture], seq: &[usize], view: View, w: usize, h: usize, held: &mut Vec<u8>) -> Vec<u8> {
    let mut buf = vec![0u8; w * h * 4];
    let recip = recip_table();
    draw(rig, pose, textures, seq, view, w, h, held, &mut buf, 4, true, |src, dst| bgra_into(src, dst, &recip));
    buf
}

fn threads_available() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).max(1)))
}

/// 准备好各网格，再按行切条交给几个线程轮流领取：每条画进线程自己的缓冲（预乘 RGBA），
/// 由 finish 写进 out 里对应的那几行（out 每像素 per_px 个元素）。allow_under 为假时总是由后往前画（测试对照用）
#[allow(clippy::too_many_arguments)]
fn draw<T: Send>(
    rig: &Rig,
    pose: &Pose,
    textures: &[Texture],
    seq: &[usize],
    view: View,
    w: usize,
    h: usize,
    held: &mut Vec<u8>,
    out: &mut [T],
    per_px: usize,
    allow_under: bool,
    finish: impl Fn(&[u32], &mut [T]) + Sync,
) {
    if held.len() < rig.drawables.len() {
        held.resize(rig.drawables.len(), LOD_NONE);
    }
    if w == 0 || h == 0 {
        return;
    }
    let mask_sets = &rig.mask_sets;
    let mut preps: Vec<Prep> = Vec::with_capacity(seq.len());
    let mut mask_preps: Vec<Option<Prep>> = (0..rig.drawables.len()).map(|_| None).collect();
    let mut prepared = vec![false; rig.drawables.len()];
    for &i in seq {
        let Some(mut p) = Prep::new(rig, pose, textures, i, view, &mut held[i]) else { continue };
        p.mask = rig.drawables[i].mask_set;
        for &m in p.mask.iter().flat_map(|&s| &mask_sets[s]) {
            if !std::mem::replace(&mut prepared[m], true) && pose.draws[m].visible() {
                mask_preps[m] = Prep::new(rig, pose, textures, m, view, &mut held[m]);
            }
        }
        preps.push(p);
    }
    let threads = (w * h).div_ceil(PIXELS_PER_THREAD).clamp(1, MAX_THREADS).min(threads_available());
    let under = allow_under && preps.iter().all(|p| p.blend == Blend::Normal);
    let bands = std::sync::Mutex::new(out.chunks_mut(BAND_ROWS * w * per_px).enumerate());
    let (preps, mask_preps, finish) = (&preps, &mask_preps, &finish);
    let work = || {
        let mut px = vec![0u32; BAND_ROWS * w];
        loop {
            let Some((bi, dst)) = bands.lock().unwrap_or_else(|e| e.into_inner()).next() else { break };
            let rows = dst.len() / (w * per_px);
            let px = &mut px[..rows * w];
            px.fill(0);
            let y0 = bi * BAND_ROWS;
            band(preps, mask_sets, mask_preps, w, y0, y0 + rows, px, under);
            finish(px, dst);
        }
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            s.spawn(work);
        }
        work();
    });
}

/// 除以 alpha 换成乘以倒数（16 位定点）
fn recip_table() -> [u32; 256] {
    std::array::from_fn(|a| (255u32 << 16).checked_div(a as u32).unwrap_or(0))
}

/// 预乘的 RGBA8 转成未预乘的 BGRA 字节
fn bgra_into(src: &[u32], dst: &mut [u8], recip: &[u32; 256]) {
    for (o, &c) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src) {
        let [r, g, b, a] = unpack(c);
        if a == 0 {
            *o = [0; 4];
            continue;
        }
        let k = recip[usize::from(a)];
        let un = |v: u8| ((u32::from(v) * k + (1 << 15)) >> 16).min(255) as u8;
        *o = [un(b), un(g), un(r), a];
    }
}

/// 预乘的 RGBA8 转成未预乘的 BGRA 字节（silky_flat 的图片格式）
#[cfg(test)]
pub(crate) fn to_bgra(buf: &[u32]) -> Vec<u8> {
    let mut out = vec![0u8; buf.len() * 4];
    bgra_into(buf, &mut out, &recip_table());
    out
}

/// 预乘的 RGBA8 的 alpha（取景时找人物的范围）
pub(crate) fn alpha(c: u32) -> u8 {
    (c >> 24) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个共边的三角形（一个正方形）：每个像素恰好被画一次
    #[test]
    fn shared_edges_cover_each_pixel_once() {
        let tex = Texture::new(1, 1, vec![255, 255, 255, 255]);
        let uvs = vec![0.0f32; 8];
        let indices = vec![0u16, 1, 2, 0, 2, 3];
        for (ox, oy) in [(0.0f32, 0.0f32), (0.3, 0.7), (0.5, 0.5), (0.125, 0.9)] {
            let verts = vec![[1.0 + ox, 1.0 + oy], [9.0 + ox, 1.5 + oy], [8.5 + ox, 9.0 + oy], [1.2 + ox, 8.0 + oy]];
            let fixed = verts.iter().map(|p| [(p[0] * SUB as f32).round() as i64, (p[1] * SUB as f32).round() as i64]).collect();
            let prep = Prep {
                verts,
                fixed,
                uvs: &uvs,
                indices: &indices,
                level: &tex.levels[0],
                opacity: 256,
                blend: Blend::Normal,
                culling: false,
                mask: None,
                inverted: false,
                color: None,
                rows: (0, 12),
            };
            let mut hits = vec![0u8; 12 * 12];
            prep.raster(12, 0, 12, |at, _, _| hits[at] += 1);
            assert!(hits.iter().all(|&h| h <= 1), "共用的对角线不重复画：{hits:?}");
            assert!(hits.iter().filter(|&&h| h == 1).count() > 40);
            // 分成两条带画，结果一样
            let mut split = vec![0u8; 12 * 12];
            prep.raster(12, 0, 5, |at, _, _| split[at] += 1);
            prep.raster(12, 5, 12, |at, _, _| split[5 * 12 + at] += 1);
            assert_eq!(hits, split);
        }
    }

    /// 背面剔除：屏幕上顺时针的三角形是正面，逆时针的只有关掉剔除时才画
    #[test]
    fn culling_drops_counter_clockwise_triangles() {
        let tex = Texture::new(1, 1, vec![255, 255, 255, 255]);
        let uvs = vec![0.0f32; 6];
        let hits = |verts: Vec<[f32; 2]>, culling: bool| {
            let fixed = verts.iter().map(|p| [(p[0] * SUB as f32).round() as i64, (p[1] * SUB as f32).round() as i64]).collect();
            let indices = [0u16, 1, 2];
            let prep = Prep { verts, fixed, uvs: &uvs, indices: &indices, level: &tex.levels[0], opacity: 256, blend: Blend::Normal, culling, mask: None, inverted: false, color: None, rows: (0, 12) };
            let mut n = 0;
            prep.raster(12, 0, 12, |_, _, _| n += 1);
            n
        };
        let clockwise = vec![[1.0, 1.0], [9.0, 1.0], [1.0, 9.0]];
        let counter: Vec<[f32; 2]> = vec![[1.0, 1.0], [1.0, 9.0], [9.0, 1.0]];
        assert!(hits(clockwise.clone(), true) > 10);
        assert_eq!(hits(counter.clone(), true), 0);
        assert_eq!(hits(counter, false), hits(clockwise, false), "关掉剔除时两面都画");
    }

    /// 反锐化只动颜色、只在颜色有变化的地方动：一片平的颜色、全透明、alpha 都原样不变，色块的边缘才变锐
    #[test]
    fn sharpening_keeps_flat_areas_and_alpha() {
        // 左半红、右半蓝的 4×4，alpha 都是 128
        let mut rgba = Vec::new();
        for _ in 0..4 {
            for x in 0..4 {
                rgba.extend_from_slice(if x < 2 { &[255, 0, 0, 128] } else { &[0, 0, 255, 128] });
            }
        }
        let t = Texture::new(4, 4, rgba);
        let at = |x: usize, y: usize| unpack(t.levels[0].px[y * t.levels[0].stride + x]);
        assert_eq!(at(0, 1), [128, 0, 0, 128], "一片平的地方不变");
        let edge = at(1, 1);
        assert_eq!((edge[0], edge[1], edge[3]), (128, 0, 128), "贴着边的红更红（夹在 alpha 以内），alpha 不变");
        assert_eq!(edge[2], 0);
        // 全透明的地方仍是 0
        let clear = Texture::new(2, 1, vec![9, 9, 9, 0, 255, 255, 255, 255]);
        assert_eq!(unpack(clear.levels[0].px[0]), [0, 0, 0, 0]);
    }

    #[test]
    fn mipmaps_are_premultiplied_averages() {
        let rgba = [255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0];
        let t = Texture::new(2, 2, rgba.to_vec());
        assert_eq!(t.levels.len(), 2);
        // 透明像素预乘后是黑的，平均时不会把颜色染成半透明的蓝
        assert_eq!(unpack(t.levels[1].px[0]), [64, 0, 0, 64]);
        assert_eq!(to_bgra(&[pack([64, 0, 0, 64])]), [0, 0, 255, 64]);
    }

    #[test]
    fn packed_math_matches_per_channel_math() {
        let c = pack([10, 200, 37, 255]);
        assert_eq!(unpack(scale(c, 256)), [10, 200, 37, 255]);
        assert_eq!(unpack(scale(c, 128)), [5, 100, 18, 127]);
        assert_eq!(unpack(lerp(pack([0, 0, 0, 0]), pack([200, 100, 50, 255]), 128)), [100, 50, 25, 127]);
        // 普通混合：不透明的源完全盖住，透明的源不改变
        let d = pack([1, 2, 3, 255]);
        let s = pack([9, 8, 7, 255]);
        assert_eq!(unpack(s + scale(d, 256 - (s >> 24))), [9, 8, 7, 255]);
        // 采样：贴图中心取到原色，边缘之外取边缘像素
        let t = Texture::new(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        let l = &t.levels[0];
        assert_eq!(unpack(l.sample(0, 0)), [255, 0, 0, 255]);
        assert_eq!(unpack(l.sample(5 << 16, 1 << 15)), [0, 0, 255, 255]);
        assert_eq!(unpack(l.sample(1 << 16, 1 << 15)), [127, 0, 127, 255], "两个像素中间");
    }
}
