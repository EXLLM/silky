//! 光学玻璃（材质“光学”）：与液态玻璃同一块形状，换成一块真的实体与一套统一的布光（optic_common.wgsl、optic.wgsl、optic_bake.wgsl）：
//! - 实体：竖直的侧壁、倒角帽、底面与画面之间一层空气；视线与光线在同一块实体里按精确的菲涅尔走，侧壁、底面上全反射时折回来；
//! - 布光：一盏小的主光源（约 4°，焦散锐利）、一块低而大的柔光箱、一个均匀的穹顶，各占画面照度的一份（加起来为 1）。
//!   每一盏都既出现在反射里，也照亮画面（焦散、投影都是它们穿过玻璃算出来的，没有单独的投影模型）；
//! - 光照图：几何、参数不变就一直用（按形状相对绘制范围的位置缓存）。在计算着色器里按方向发出平行光线，落点按 EWA 核用定点数累加，
//!   主光源四段光谱一张细图，柔光箱与穹顶一张粗图；
//! - 画面在线性光里按四段反射率被照亮，加上玻璃底面挡回去的那份漫反射（1/(1 − ρ·R)，R 由穹顶的透过率给出：
//!   均匀的白光穹顶下白纸透过玻璃看还是 1，玻璃整个消失——白炉测试）；
//! - 亮度场：每帧先把背景拷贝那一块被照亮的画面算成一张四段的辐亮度，建线性的 mip 金字塔（见 lit）。
//!   视线读画面都读它，读多大一块按足迹的协方差交给硬件的各向异性过滤。
//!
//! 还没有的（之后几步）：磨砂、水面、文字的压光；影响范围按布光算（现在是绘制范围，光照图在边上渐渐退回 1）

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use silky_flat::renderer::{on_idle_trim, BackdropContext, BindCache};
use silky_flat::wgpu;
use silky_shader::{join, wgsl, Hot, Wgsl};

use crate::gpu::sky::{sky_polar, SkyPolar};
use super::{spectrum_table, Bound, FieldMode, GlassDraw, GlassShape, GLASS_MARGIN, MAX_SHAPES, SPECTRUM_LEN};
use crate::data::store::{Crystal, GlassSettings};
use crate::gpu::glass_optics::{Bands, BANDS};
use crate::gpu::polar_optics::{self, Fourier, Rotation, TABLE_WIDTH};
use crate::gpu::polar_touch;

static COMMON: Wgsl = wgsl!("src/gpu/optic_common.wgsl");
static VIEW: Wgsl = wgsl!("src/gpu/optic.wgsl");
static BAKE: Wgsl = wgsl!("src/gpu/optic_bake.wgsl");
static MIP: Wgsl = wgsl!("src/gpu/optic_mip.wgsl");
/// 透射那一支的颜色变换：光学玻璃原样，偏振玻璃按膜与应力算（optic.wgsl 的 transmitted）
static PLAIN: Wgsl = wgsl!("src/gpu/optic_plain.wgsl");
static POLAR: Wgsl = wgsl!("src/gpu/polar.wgsl");
static POLAR_VIEW: Wgsl = wgsl!("src/gpu/polar_view.wgsl");
/// 偏振玻璃视线那一遍的两种：一个像（应力玻璃、石英），两个像（方解石，多读一次亮度场）。分成两条管线，一个像的那条没有第二次读的代码
pub(super) static POLAR_ONE: Wgsl = wgsl!("src/gpu/polar_one.wgsl");
pub(super) static POLAR_TWIN: Wgsl = wgsl!("src/gpu/polar_twin.wgsl");

/// 底面离画面多高（逻辑像素）：一层空气，从空气进来的光在玻璃里都比临界角陡，到顶面都出得去
const GAP: f32 = 1.0;
/// 主光源：离天顶 24°、角半径 4°（台灯、窗户那么大，焦散穿过真实的深度依然锐利）
const KEY_ZENITH: f32 = 0.42;
const KEY_RADIUS: f32 = 0.07;
/// 柔光箱：低而大（离天顶 66°、角半径 15°），倒角靠外缘那一圈的宽亮弧，长而软的影子
const SOFT_ZENITH: f32 = 1.15;
const SOFT_RADIUS: f32 = 0.26;
/// 实体总高（侧壁加倒角）最多是形状短边一半的几倍：分段控件、按钮这些小东西整块压矮，
/// 不然一个 30 像素高的胶囊是一根 68 像素高的玻璃柱，侧壁把斜着进来的光全反射回里面（里面亮一倍，背光那边一道黑带）
const DEPTH_RATIO: f32 = 0.8;
/// 光照图一格多少逻辑像素：细图（主光源）、粗图（柔光箱、穹顶，影子都很软）
const FINE_TEXEL: f32 = 1.5;
const COARSE_TEXEL: f32 = 8.0;
/// 光照图一边最多几格
const MAP_MAX: f32 = 1024.0;
/// 绘制范围边上渐渐退回 1 的宽度（逻辑像素）。范围按布光算（见 reach），到了边上光照图本来就只差不到 1/255，渐退只是让最外面一圈逐位不变
const EDGE_FADE: f32 = 16.0;
/// 影响范围最多伸出多远（逻辑像素）：低的柔光箱拖出的影子理论上更长，再远的部分淡得看不出来
const MAX_REACH: f32 = 260.0;
/// 一个方向的光在多暗以下算看不出来（影子的高斯尾巴截到这里）
const UNSEEN: f32 = 1.0 / 255.0;
/// 发射网格的间距（逻辑像素）：主光源（再大的玻璃按光线总数放宽）、柔光箱、穹顶的下限。
/// 实际按半影放宽到 SPACING_PER_BLUR 倍（见 directions）：核的宽度主要是半影，网格比它密不添细节，
/// 只是多出成倍的光线与溅射（穹顶、柔光箱的半影宽到三十几个像素，按 6 像素一格发要多几十倍）
const KEY_SPACING: f32 = 1.5;
const SOFT_SPACING: f32 = 6.0;
const DOME_SPACING: f32 = 10.0;
/// 间距最多是半影的几倍：核里网格那一项 σ_g·h 比半影小，规则网格上高斯加起来仍然与 1 差不到万分之五
const SPACING_PER_BLUR: f32 = 0.8;
/// 间距再宽也不超过这么多（逻辑像素）：被玻璃折开、全反射导出去的那一小束光，核按相邻光线落点之差撑开，
/// 光线隔得太远时它被抹到很远的地方（柔光箱隔 29 像素一条时，迎光那边 150 像素外还亮 2%）
const SPACING_MAX: f32 = 12.0;
/// 一个方向最多几条光线
const MAX_RAYS: f32 = 400_000.0;
/// 穹顶按离天顶的角分环（度）与每环几个方向
const DOME_RINGS: [(f32, f32, u32); 4] = [(0.0, 20.0, 1), (20.0, 45.0, 6), (45.0, 70.0, 10), (70.0, 88.0, 12)];
/// 半影最多多宽（逻辑像素，σ）：粗图的核伸不了更远
const MAX_BLUR: f32 = 36.0;
/// 留几张光照图、多少帧没用到的放掉。设置页一屏的卡片、开关、滑块、分段控件各不一样大，二十几张不够，
/// 滚动时互相顶掉、每帧都重烘
const MAPS: usize = 64;
/// 一帧最多烘几张（一张卡片两毫秒上下）：多出来的先借几何相近的旧图，没有就这一帧不照，下一帧接着烘
const BAKES_PER_FRAME: u32 = 2;
/// “几何相近”：尺寸、位置按这么多逻辑像素取整之后一样
const NEAR_GRAIN: f32 = 8.0;
const STALE: u64 = 600;
/// 亮度场的贴图多少帧没用到放掉
const LIT_STALE: u64 = 120;
/// 亮度场最多几级 mip：足迹最长截到 64 个设备像素（optic.wgsl 的 fs），各向异性过滤再把短轴缩到 1/16，
/// 第 5 级（32 像素一格）以上读不到；每多一级就多一次渲染，小玻璃上这比算像素本身还贵
const LIT_LEVELS: u32 = 6;
/// 读亮度场的各向异性过滤最多几倍（外缘一个像素挤进几十个像素的画面）
const ANISOTROPY: u16 = 16;

/// 与 optic_common.wgsl 的 Optic 一致
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct OpticUniform {
    pub(super) area: [f32; 4],
    pub(super) viewport: [f32; 2],
    pub(super) scale: f32,
    pub(super) count: f32,
    pub(super) region: [f32; 4],
    pub(super) uv: [f32; 4],
    pub(super) optics: [f32; 4],
    pub(super) look: [f32; 4],
    pub(super) rig: [f32; 4],
    pub(super) rig_dir: [f32; 4],
    pub(super) lmap: [f32; 4],
    pub(super) lmap_uv: [f32; 4],
    pub(super) lit: [f32; 4],
    pub(super) tint: [f32; 4],
    pub(super) post: [f32; 4],
    pub(super) unveil: [f32; 4],
    pub(super) split: [[f32; 4]; 4],
    pub(super) band: [[f32; 4]; 4],
    pub(super) rects: [[f32; 4]; MAX_SHAPES],
    pub(super) shapes: [[f32; 4]; MAX_SHAPES],
    pub(super) depth: [[f32; 4]; 2],
    /// 偏振玻璃：pol_film、pol_stress、pol_k1、pol_k2、pol_lut、pol_map，天空算着偏振时两种都有的 pol_sky（见 sky_row），
    /// 再是 pol_crystal、pol_press、pol_rot、pol_grid（见 polar.wgsl；光学玻璃全为 0）
    pub(super) polar: [[f32; 4]; 11],
}

/// 偏振玻璃：应力随离边的深度变化的范围（逻辑像素，边缘压应力层是它的 1/4），形状小、圆角小时按 edge_reach 收窄
const EDGE_REACH: f32 = 42.0;
const EDGE_REACH_MIN: f32 = 6.0;
/// 按压（polar_touch.rs）：用力按到底时按的那一圈的光程差（nm）与那一圈的半径（逻辑像素）。
/// 一级紫红的那圈离按的地方 √(4·峰值·r²/530) ≈ 35 个像素，越往里级数越高
const PRESS_PEAK: f32 = 2500.0;
const PRESS_CORE: f32 = 8.0;
/// 方解石的光轴与板面的法线成 44.6°（天然的解理菱体）
const CALCITE_TILT: f32 = 44.6;
/// 偏振图：最多留几张、多少帧没用到就扔，一边最多多少格。手机上少留几张、一格两个设备像素（显存与重算都是四分之一：
/// 偏振随位置变得比画面平缓，视线那一遍双线性读，看不出格子）
const POLAR_MAPS: usize = if crate::MOBILE { 4 } else { 8 };
const POLAR_RES: f32 = if crate::MOBILE { 0.5 } else { 1.0 };
const POLAR_STALE: u64 = 120;
const POLAR_MAX: f32 = 8192.0;

/// 应力变化的范围：不超过任何一块的圆角半径（圆角圆心那里等值线的曲率无穷大，见 polar.wgsl）与短边一半的九成，环（边框）不超过环宽的一半
fn edge_reach(u: &OpticUniform) -> f32 {
    (0..u.count as usize)
        .map(|i| {
            let [_, _, hw, hh] = u.rects[i];
            let [radius, _, _, ring] = u.shapes[i];
            let half = hw.min(hh);
            if ring > 0.0 {
                0.45 * ring
            } else if radius > 0.0 {
                radius.min(0.9 * half)
            } else {
                0.9 * half
            }
        })
        .fold(EDGE_REACH, f32::min)
        .max(EDGE_REACH_MIN)
}

/// 偏振玻璃那几行参数（optic_common.wgsl 的 pol_film … pol_map）：底面膜的透光轴在 film_base，顶面膜再转过 film_angle。
/// pol_map 等形状填好之后由 place_polar 填
fn polar_rows(s: &GlassSettings) -> [[f32; 4]; 11] {
    let tables = polar_optics::tables();
    let film = &tables.film;
    let on = |b: bool| if b { 1.0 } else { 0.0 };
    let k = |v: [f64; 3]| [v[0] as f32, v[1] as f32, v[2] as f32, 0.0];
    [
        [on(s.film_bottom), on(s.film_top), s.film_base.to_radians(), (s.film_base + s.film_angle).to_radians()],
        [s.stress, 0.0, EDGE_REACH, 0.0],
        k(film.k1),
        k(film.k2),
        [Fourier::STEP as f32, Fourier::COUNT as f32, Fourier::CARRIER as f32, TABLE_WIDTH as f32],
        [0.0; 4],
        [0.0; 4],
        [crystal_kind(s.crystal), s.rotation.to_radians(), s.axis.to_radians(), CALCITE_TILT.to_radians()],
        [0.0; 4],
        [Rotation::STEP as f32, Rotation::COUNT as f32, Rotation::carrier() as f32, tables.fourier.height as f32],
        [0.0; 4],
    ]
}

/// pol_crystal 的种类（polar.wgsl 的 STRESSED、CALCITE、QUARTZ）
fn crystal_kind(c: Crystal) -> f32 {
    match c {
        Crystal::Stressed => 0.0,
        Crystal::Calcite => 1.0,
        Crystal::Quartz => 2.0,
    }
}

/// 方解石：两个像各一张偏振图（视线那一遍按两个落点读），图的层数翻倍，视线那一遍换成读两个像的那条管线
fn twin(u: &OpticUniform) -> bool {
    u.polar[7][0] == 1.0
}

/// pol_press：按在这几块玻璃里的哪（逻辑像素，窗口坐标）、此刻按的那一圈的光程差、那一圈的半径；没按在上面时全为 0。
/// 只按圆角矩形（各块的外接矩形与圆角）判断按没按在里面，融合鼓出来的那点不算
fn press_row(u: &OpticUniform) -> [f32; 4] {
    let Some(([x, y], force)) = polar_touch::force() else { return [0.0; 4] };
    let inside = (0..u.count as usize).any(|i| {
        let [cx, cy, hw, hh] = u.rects[i];
        let r = u.shapes[i][0].min(hw.min(hh));
        let (qx, qy) = ((x - cx).abs() - hw + r, (y - cy).abs() - hh + r);
        qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r < 0.0
    });
    // 手机上力按条纹圈的大小（∝ √力）分 24 档：力涨上去的两秒里偏振图重算二十几次，而不是每帧
    let force = if crate::MOBILE { ((force.sqrt() * 24.0).round() / 24.0).powi(2) } else { force };
    if inside && force > 0.0 { [x, y, PRESS_PEAK * force, PRESS_CORE] } else { [0.0; 4] }
}

/// 偏振液态（glass_polar.rs）用的偏振图：同样的形状、参数按光学玻璃的实体算（中间平的地方两种实体一样）。
/// place 为它盖住的那块（pol_map，相对液态玻璃同一个绘制范围的左上角），twin 为方解石的两个像
pub(super) struct LiquidMap {
    pub(super) map: wgpu::TextureView,
    pub(super) place: [f32; 4],
    pub(super) twin: bool,
}

/// 天空算着偏振时它贴在窗口的哪个矩形里（偏振液态的 pol_sky，见 sky_row）
pub(super) fn sky_place(sky: Option<&SkyPolar>) -> [f32; 4] {
    sky_row(sky)
}

/// pol_sky：天空算着偏振时它贴在窗口的哪个矩形里（设备像素：x、y、宽和高的倒数），没有时全为 0
fn sky_row(sky: Option<&SkyPolar>) -> [f32; 4] {
    sky.map_or([0.0; 4], |s| [s.rect[0], s.rect[1], 1.0 / s.rect[2].max(1.0), 1.0 / s.rect[3].max(1.0)])
}

/// 偏振图盖住的那块（pol_map）：各块形状的外接矩形（相对绘制范围的左上角）伸出融合的鼓包（至多 k/6）与一格，
/// 按格往外取整。一格是一个设备像素（与视线的像素一格对一格），手机上是两个（POLAR_RES，pol_grid）。返回它有几格
fn place_polar(u: &mut OpticUniform) -> [u32; 2] {
    place_polar_at(u, POLAR_RES)
}

/// 同 place_polar，一格 1/res 个设备像素
fn place_polar_at(u: &mut OpticUniform, res: f32) -> [u32; 2] {
    let n = u.count as usize;
    let [ax, ay] = [u.area[0] / u.scale, u.area[1] / u.scale];
    let s = u.scale * res;
    u.polar[10] = [s, 0.0, 0.0, 0.0];
    let pad = u.look[1] * 0.25;
    let lo = (0..n).fold([f32::MAX; 2], |m, i| [m[0].min(u.rects[i][0] - u.rects[i][2] - ax), m[1].min(u.rects[i][1] - u.rects[i][3] - ay)]);
    let hi = (0..n).fold([f32::MIN; 2], |m, i| [m[0].max(u.rects[i][0] + u.rects[i][2] - ax), m[1].max(u.rects[i][1] + u.rects[i][3] - ay)]);
    // 只盖绘制范围：画不到外面去。对话管理里整列合成的一块玻璃有几百行高，按形状算的话超过 POLAR_MAX 被截断，
    // 下面几行读到图外（全 0 的颜色变换）就是黑的
    let (lo, hi) = if u.area[2] > 0.0 && u.area[3] > 0.0 {
        let room = [u.area[2] / u.scale, u.area[3] / u.scale];
        ([0, 1].map(|k| lo[k].max(-pad)), [0, 1].map(|k| hi[k].min(room[k] + pad)))
    } else {
        (lo, hi)
    };
    let lo = lo.map(|v| ((v - pad) * s).floor() - 1.0);
    let size = [0, 1].map(|k| (((hi[k] + pad) * s).ceil() + 1.0 - lo[k]).clamp(1.0, POLAR_MAX));
    u.polar[5] = [lo[0] / s, lo[1] / s, s / size[0], s / size[1]];
    size.map(|v| v as u32)
}

/// 偏振图的指纹：与几何、膜、应力有关的参数（不含布光），形状按相对绘制范围的位置，都按 1/1024 取整
fn polar_key(u: &OpticUniform) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    let q = |v: f32| (v * 1024.0).round() as i64;
    let [ax, ay] = [u.area[0] / u.scale, u.area[1] / u.scale];
    for v in [u.scale, u.count, u.optics[0], u.optics[1], u.optics[2], u.optics[3], u.look[0], u.look[1], u.look[3]] {
        q(v).hash(&mut h);
    }
    for (i, (r, sh)) in u.rects.iter().zip(&u.shapes).take(u.count as usize).enumerate() {
        for v in [r[0] - ax, r[1] - ay, r[2], r[3], sh[0], sh[1], sh[2], sh[3], u.depth[i / 4][i % 4]] {
            q(v).hash(&mut h);
        }
    }
    // pol_sky 不算：偏振图与天空无关
    for v in u.polar[..6].iter().chain(&u.polar[7..]).flatten() {
        q(*v).hash(&mut h);
    }
    h.finish()
}

/// 与 optic_bake.wgsl 的 BakeDir 一致
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BakeDir {
    dir: [f32; 4],
    grid: [f32; 4],
    dims: [u32; 4],
    blur: [f32; 4],
    maps: [u32; 4],
    origin: [f32; 4],
    base: [u32; 4],
}

/// 与 optic_bake.wgsl 的 BakeRange 一致
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BakeRange {
    first: u32,
    count: u32,
    most: u32,
    unused: u32,
}

/// 一条光线的记录（optic_bake.wgsl 的 RayOut）有多少字节
const RAY_BYTES: u64 = 48;
/// 调度范围在缓冲里的间距（动态偏移要按 256 对齐）
const RANGE_STRIDE: u64 = 256;

/// 四行，每行四个数
type Rows = [[f32; 4]; 4];

/// 光谱分段交给着色器的那几个数（见 optic_common.wgsl 的 split、band）
fn band_rows() -> &'static (Rows, Rows) {
    static ROWS: OnceLock<(Rows, Rows)> = OnceLock::new();
    ROWS.get_or_init(|| {
        let b = Bands::new();
        let m = b.smooth_matrix();
        let k = b.null();
        let split = std::array::from_fn(|i| [m[i][0] as f32, m[i][1] as f32, m[i][2] as f32, k[i] as f32]);
        let band = std::array::from_fn(|i| {
            let c = b.colors[i];
            [c[0] as f32, c[1] as f32, c[2] as f32, b.edges[i + 1] as f32]
        });
        (split, band)
    })
}

impl OpticUniform {
    /// 光谱分段填好、其余为 0 的一份
    pub(super) fn blank() -> Self {
        let mut u: Self = bytemuck::Zeroable::zeroed();
        let (split, band) = band_rows();
        u.split = *split;
        u.band = *band;
        u.unveil = [0.0, 0.0, 0.0, 1.0];
        u.look[3] = GAP;
        u.rig_dir = [KEY_ZENITH, KEY_RADIUS, SOFT_ZENITH, SOFT_RADIUS];
        // 没经过 set_shape 的形状按完整的高度
        u.depth = [[1.0; 4]; 2];
        u
    }

    /// 布光：主光源、柔光箱、穹顶各占几成（焦散强度 0.6 时主光源 0.3；高光关着时没有柔光箱，也不反射）。
    /// 主光源不再多：它是唯一投出锐利焦散的光，厚的面板迎光那条倒角把它聚成一道亮线，倒角底下就只剩别的光，
    /// 主光源占 0.45 时那一带暗三成，透过倒角看是一条灰带
    pub(super) fn set_rig(&mut self, caustics: f32, highlight: bool, specular: f32) {
        let key = (0.5 * caustics).clamp(0.0, 0.5);
        let soft = if highlight { (0.3 * specular).clamp(0.0, 0.3) } else { 0.0 };
        self.rig = [key, soft, (1.0 - key - soft).max(0.0), if highlight { 1.0 } else { 0.0 }];
    }

    /// 第 i 块形状（半宽 hw、半高 hh）：填好位置、圆角这些与高度倍数
    pub(super) fn set_shape(&mut self, i: usize, center: [f32; 2], hw: f32, hh: f32, g: &GlassShape) {
        self.rects[i] = [center[0], center[1], hw, hh];
        self.shapes[i] = [g.radius, g.bevel, g.legible, g.ring];
        let minor = if g.ring > 0.0 { 0.5 * g.ring } else { hw.min(hh) };
        let full = self.optics[2] + self.optics[3] * g.bevel;
        self.depth[i / 4][i % 4] = if full > 0.0 { (DEPTH_RATIO * minor / full).min(1.0) } else { 1.0 };
    }

    /// 顶面最高处离画面多高（逻辑像素）
    fn top(&self) -> f32 {
        let n = self.count as usize;
        let most = (0..n).map(|i| self.depth[i / 4][i % 4] * (self.optics[2] + self.optics[3] * self.shapes[i][1])).fold(0.0f32, f32::max);
        GAP + most
    }
}

/// 一对光照图（细：主光源四段；粗：r 柔光箱、g 穹顶），用到的那块在纹理里的 u、v 上限，两张图各一格多少逻辑像素
#[derive(Clone)]
pub(super) struct Maps {
    pub(super) fine: wgpu::TextureView,
    pub(super) coarse: wgpu::TextureView,
    pub(super) uv: [f32; 4],
    pub(super) texel: [f32; 2],
}

impl Maps {
    /// 着色器里光照图那两项（optic_common.wgsl 的 lmap、lmap_uv）
    pub(super) fn fill(&self, u: &mut OpticUniform) {
        u.lmap = [self.texel[0], self.texel[1], 1.0, EDGE_FADE];
        u.lmap_uv = self.uv;
    }
}

struct Cached {
    key: u64,
    /// 几何按 NEAR_GRAIN 取整之后的指纹：形状在动、这一帧烘不过来时借用相近的
    near: u64,
    maps: Maps,
    used: u64,
    /// 粗烘的（形状正在动时），停下来之后重烘一遍
    rough: bool,
    made: u64,
}

#[derive(Default)]
struct Cache {
    maps: Vec<Cached>,
    /// 上次烘焙是哪一帧（连着几帧都要烘，说明形状在动：先粗烘）
    last_bake: u64,
    /// 这一帧（frame）已经烘了几张
    frame: u64,
    baked: u32,
}

struct Bake {
    layout: wgpu::BindGroupLayout,
    trace: wgpu::ComputePipeline,
    splat: wgpu::ComputePipeline,
    resolve: wgpu::ComputePipeline,
}

/// 亮度场的一张贴图，连同各级的视图与逐级平均的绑定（第 k 个读第 k 级、写第 k + 1 级），换帧接着用，绑定组也就不必重建
#[derive(Clone)]
struct LitTexture {
    texture: wgpu::Texture,
    full: wgpu::TextureView,
    levels: Vec<wgpu::TextureView>,
    mips: Vec<wgpu::BindGroup>,
}

/// 亮度场的贴图：同一帧里每块玻璃各用一张，按大小留着下一帧接着用
#[derive(Default)]
struct LitPool {
    textures: Vec<(LitTexture, u64)>,
}

impl LitPool {
    fn take(&mut self, device: &wgpu::Device, mip_layout: &wgpu::BindGroupLayout, size: [u32; 2], frame: u64) -> LitTexture {
        if let Some(e) = self.textures.iter_mut().find(|(t, used)| *used != frame && t.texture.width() == size[0] && t.texture.height() == size[1]) {
            e.1 = frame;
            return e.0.clone();
        }
        self.textures.retain(|(_, used)| frame.saturating_sub(*used) < LIT_STALE);
        let count = (32 - size[0].max(size[1]).max(1).leading_zeros()).min(LIT_LEVELS);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("optic_lit"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            // COPY_SRC：测试里读回来
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let levels: Vec<wgpu::TextureView> = (0..count).map(|k| {
                texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: k, mip_level_count: Some(1), ..Default::default() })
            }).collect();
        let mips = levels[..levels.len() - 1]
            .iter()
            .map(|src| {
                device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("optic_mip_group"), layout: mip_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) }] })
            })
            .collect();
        let t = LitTexture { full: texture.create_view(&Default::default()), texture, levels, mips };
        self.textures.push((t.clone(), frame));
        t
    }
}

pub(super) struct OpticPipeline {
    mode: FieldMode,
    device: Arc<wgpu::Device>,
    format: wgpu::TextureFormat,
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) sampler: wgpu::Sampler,
    /// 亮度场那一遍（fs_lit，绑定同视线那一遍、只是不绑亮度场自己）与逐级平均（optic_mip.wgsl）
    lit_layout: wgpu::BindGroupLayout,
    lit_pipeline: wgpu::RenderPipeline,
    mip_layout: wgpu::BindGroupLayout,
    mip_pipeline: wgpu::RenderPipeline,
    lit_sampler: wgpu::Sampler,
    pool: Mutex<LitPool>,
    lit_groups: Mutex<BindCache>,
    /// 计算着色器用不了的设备（部分 GL）为 None：没有光照图，画面按没有玻璃挡着照
    bake: Option<Bake>,
    pub(super) spectrum_view: wgpu::TextureView,
    spectrum: wgpu::Texture,
    spectrum_written: std::sync::Once,
    /// 没有光照图时绑的一格
    pub(super) flat: wgpu::TextureView,
    groups: Mutex<BindCache>,
    cache: Mutex<Cache>,
    /// 视线那一遍的绑定（0..7），偏振玻璃在它后面多一张偏振图
    all: Vec<wgpu::BindGroupLayoutEntry>,
    polar: OnceLock<PolarView>,
}

/// 偏振玻璃（Material::Polar）：
/// - 偏振图那一遍（polar.wgsl 的 fs_map）：按玻璃的外接矩形每个设备像素算一个 3×3 的颜色变换，三列各一层（Rgba16Float）；
///   方解石再一遍 fs_map_e 算第二个像（e 光）的四层；binding 8 是傅里叶表与旋光表；
/// - 视线那一遍：同一个 optic.wgsl，透射那一支接 polar_view.wgsl 读偏振图；binding 8 是偏振图
pub(super) struct PolarView {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    twin_pipeline: wgpu::RenderPipeline,
    map_layout: wgpu::BindGroupLayout,
    map_pipeline: wgpu::RenderPipeline,
    twin_map_pipeline: wgpu::RenderPipeline,
    pub(super) lut: wgpu::TextureView,
    groups: Mutex<BindCache>,
    map_groups: Mutex<BindCache>,
    maps: Mutex<Vec<PolarMap>>,
}

/// 一张偏振图，连同它的各层（渲染目标，见 polar.wgsl 的 Columns）
struct PolarMap {
    key: u64,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    layers: Vec<wgpu::TextureView>,
    used: u64,
}

/// 偏振图一个像的层数：颜色变换的三列（a 里是对 Q 的响应）、对 U 的响应（方解石两个像，翻倍）
const POLAR_LAYERS: u32 = 4;

/// 视线那一遍偏振玻璃多绑的：偏振图，天空的偏振与颜色（没算偏振时绑 flat）
pub(super) struct PolarBind<'a> {
    pub(super) view: &'a PolarView,
    pub(super) map: &'a wgpu::TextureView,
    pub(super) sky: Option<&'a SkyPolar>,
}

impl PolarView {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, all: &[wgpu::BindGroupLayoutEntry], format: wgpu::TextureFormat, mode: FieldMode) -> Self {
        use wgpu::util::DeviceExt;
        let mut entries = all.to_vec();
        entries.push(entry(
            8,
            wgpu::ShaderStages::FRAGMENT,
            wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
        ));
        entries.push(texture_entry(9));
        entries.push(texture_entry(10));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("polar_layout"), entries: &entries });
        let module = join(&[&COMMON, &super::GLASS_FIELD, &VIEW, &POLAR_VIEW, &POLAR_ONE]).module(device, "polar_shader");
        let pipeline = render_pipeline(device, "polar", &layout, &module, "vs", "fs", &[format], mode);
        let module = join(&[&COMMON, &super::GLASS_FIELD, &VIEW, &POLAR_VIEW, &POLAR_TWIN]).module(device, "polar_twin_shader");
        let twin_pipeline = render_pipeline(device, "polar_twin", &layout, &module, "vs", "fs", &[format], mode);
        let map_entries = [
            all[0],
            entry(
                8,
                wgpu::ShaderStages::FRAGMENT,
                wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            ),
        ];
        let map_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("polar_map_layout"), entries: &map_entries });
        let map_module = join(&[&COMMON, &super::GLASS_FIELD, &POLAR]).module(device, "polar_map");
        let map_pipeline = render_pipeline(device, "polar_map", &map_layout, &map_module, "vs_map", "fs_map", &[wgpu::TextureFormat::Rgba16Float; POLAR_LAYERS as usize], mode);
        let twin_map_pipeline = render_pipeline(device, "polar_map_e", &map_layout, &map_module, "vs_map", "fs_map_e", &[wgpu::TextureFormat::Rgba16Float; POLAR_LAYERS as usize], mode);
        // 傅里叶表在上、旋光表接在下面（polar.wgsl 的 lut_texel）
        let t = polar_optics::tables();
        let texels: Vec<[f32; 4]> = t.fourier.texels.iter().chain(&t.rotation.texels).copied().collect();
        let lut = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("polar_fourier"),
                size: wgpu::Extent3d { width: TABLE_WIDTH as u32, height: t.fourier.height + t.rotation.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(&texels),
        );
        Self { layout, pipeline, twin_pipeline, map_layout, map_pipeline, twin_map_pipeline, lut: lut.create_view(&Default::default()), groups: Mutex::default(), map_groups: Mutex::default(), maps: Mutex::default() }
    }

    /// 这块玻璃的偏振图（参数在 buffer 的 offset 处，pol_map 已由 place_polar 填好，size 是它返回的尺寸）：
    /// 几何、参数相同的接着用；不同的（形状在动、显现到一半）重算一遍，同样大小、这一帧没用到的那张拿来重写
    #[allow(clippy::too_many_arguments)]
    fn map(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, buffer: &wgpu::Buffer, offset: u32, u: &OpticUniform, size: [u32; 2], frame: u64) -> wgpu::TextureView {
        let key = polar_key(u);
        let mut maps = self.maps.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(m) = maps.iter_mut().find(|m| m.key == key) {
            m.used = frame;
            return m.view.clone();
        }
        maps.retain(|m| frame.saturating_sub(m.used) < POLAR_STALE);
        let images = if twin(u) { 2 } else { 1 };
        let count = POLAR_LAYERS * images;
        let free = maps.iter().position(|m| m.used != frame && m.texture.width() == size[0] && m.texture.height() == size[1] && m.texture.depth_or_array_layers() == count);
        let i = match free {
            Some(i) => i,
            None => {
                if maps.len() >= POLAR_MAPS {
                    if let Some(i) = maps.iter().enumerate().filter(|(_, m)| m.used != frame).min_by_key(|(_, m)| m.used).map(|(i, _)| i) {
                        maps.swap_remove(i);
                    }
                }
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("polar_map"),
                    size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: count },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let layer = |k: u32| {
                    texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2), base_array_layer: k, array_layer_count: Some(1), ..Default::default() })
                };
                let layers = (0..count).map(layer).collect();
                let view = texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
                maps.push(PolarMap { key, texture, view, layers, used: frame });
                maps.len() - 1
            }
        };
        let m = &mut maps[i];
        m.key = key;
        m.used = frame;
        let group = self.map_groups.lock().unwrap_or_else(PoisonError::into_inner).get_views(buffer, &[&self.lut], || {
            let entries = [
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: wgpu::BufferSize::new(size_of::<OpticUniform>() as u64) }) },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&self.lut) },
            ];
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("polar_map_group"), layout: &self.map_layout, entries: &entries })
        });
        let target = |view| Some(wgpu::RenderPassColorAttachment { view, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store }, depth_slice: None });
        // 第一个像（o 光，或唯一的那个）写前四层，方解石的第二个像（e 光）写后四层
        for (k, pipeline) in [&self.map_pipeline, &self.twin_map_pipeline].into_iter().take(images as usize).enumerate() {
            let layers = &m.layers[k * POLAR_LAYERS as usize..(k + 1) * POLAR_LAYERS as usize];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("polar_map"),
                color_attachments: &layers.iter().map(target).collect::<Vec<_>>(),
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[offset]);
            pass.draw(0..3, 0..1);
        }
        m.view.clone()
    }

    /// 视线那一遍的管线：方解石读两个像
    pub(super) fn pipeline(&self, u: &OpticUniform) -> &wgpu::RenderPipeline {
        if twin(u) { &self.twin_pipeline } else { &self.pipeline }
    }

    /// 测试里量重算一张偏振图的开销
    #[cfg(test)]
    pub(super) fn forget(&self) {
        self.maps.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// 不透明地输出的一条渲染管线（外缘的覆盖率、投影都在线性光里算好了）
#[allow(clippy::too_many_arguments)]
fn render_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    module: &wgpu::ShaderModule,
    vs: &str,
    fs: &str,
    formats: &[wgpu::TextureFormat],
    mode: FieldMode,
) -> wgpu::RenderPipeline {
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pl),
        vertex: wgpu::VertexState { module, entry_point: Some(vs), buffers: &[], compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            targets: &formats.iter().map(|&format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })).collect::<Vec<_>>(),
            compilation_options: mode.options(),
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

static CACHE: Mutex<Vec<Hot<Arc<OpticPipeline>>>> = Mutex::new(Vec::new());

fn trim() {
    for p in CACHE.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        p.groups.lock().unwrap_or_else(PoisonError::into_inner).clear();
        p.cache.lock().unwrap_or_else(PoisonError::into_inner).maps.clear();
        p.lit_groups.lock().unwrap_or_else(PoisonError::into_inner).clear();
        p.pool.lock().unwrap_or_else(PoisonError::into_inner).textures.clear();
        if let Some(pv) = p.polar.get() {
            pv.groups.lock().unwrap_or_else(PoisonError::into_inner).clear();
            pv.map_groups.lock().unwrap_or_else(PoisonError::into_inner).clear();
            pv.maps.lock().unwrap_or_else(PoisonError::into_inner).clear();
        }
    }
}

pub(super) fn pipeline(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat, mode: FieldMode) -> Arc<OpticPipeline> {
    on_idle_trim(trim);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|p| Arc::ptr_eq(&p.device, device));
    if let Some(p) = cache.iter_mut().find(|p| p.format == format && p.mode == mode) {
        p.refresh(device, || Arc::new(OpticPipeline::with_mode(device, format, mode)));
        return Arc::clone(p);
    }
    let p = Hot::new(device, || Arc::new(OpticPipeline::with_mode(device, format, mode)));
    let shared = Arc::clone(&p);
    cache.push(p);
    shared
}

/// 计算着色器那几样都够用
fn can_bake(device: &wgpu::Device) -> bool {
    let l = device.limits();
    l.max_compute_workgroup_size_x >= 64 && l.max_compute_invocations_per_workgroup >= 64 && l.max_storage_buffers_per_shader_stage >= 4 && l.max_storage_textures_per_shader_stage >= 2
}

fn entry(binding: u32, visibility: wgpu::ShaderStages, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    entry(binding, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false })
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages, dynamic: bool, size: usize) -> wgpu::BindGroupLayoutEntry {
    entry(binding, visibility, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: dynamic, min_binding_size: wgpu::BufferSize::new(size as u64) })
}

fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    entry(binding, wgpu::ShaderStages::COMPUTE, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None })
}

fn image_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    entry(binding, wgpu::ShaderStages::COMPUTE, wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: wgpu::TextureFormat::Rgba16Float, view_dimension: wgpu::TextureViewDimension::D2 })
}

fn small_texture(device: &wgpu::Device, label: &str, width: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height: 1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage,
        view_formats: &[],
    })
}

impl OpticPipeline {
    #[cfg(test)]
    fn new(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) -> Self {
        Self::with_mode(device, format, FieldMode::Small)
    }

    fn with_mode(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat, mode: FieldMode) -> Self {
        let base = [
            uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, true, size_of::<OpticUniform>()),
            texture_entry(1),
            entry(2, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            texture_entry(3),
            texture_entry(4),
            texture_entry(5),
        ];
        let lit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("optic_lit_layout"), entries: &base });
        let mut all = base.to_vec();
        all.push(texture_entry(6));
        all.push(entry(7, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("optic_layout"), entries: &all });
        let module = join(&[&COMMON, &super::GLASS_FIELD, &VIEW, &PLAIN]).module(device, "optic_shader");
        let pipeline = render_pipeline(device, "optic", &layout, &module, "vs", "fs", &[format], mode);
        let lit_pipeline = render_pipeline(device, "optic_lit", &lit_layout, &module, "vs_full", "fs_lit", &[wgpu::TextureFormat::Rgba16Float], mode);
        let mip_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("optic_mip_layout"),
            entries: &[entry(0, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false })],
        });
        let mip_pipeline = render_pipeline(device, "optic_mip", &mip_layout, &MIP.module(device, "optic_mip"), "vs_full", "fs_mip", &[wgpu::TextureFormat::Rgba16Float], FieldMode::Small);
        let lit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("optic_lit_sampler"),
            address_mode_u: wgpu::AddressMode::MirrorRepeat,
            address_mode_v: wgpu::AddressMode::MirrorRepeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: ANISOTROPY,
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("optic_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let spectrum = small_texture(device, "optic_spectrum", SPECTRUM_LEN as u32, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        let flat = small_texture(device, "optic_flat_map", 1, wgpu::TextureUsages::TEXTURE_BINDING).create_view(&Default::default());
        let bake = can_bake(device).then(|| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("optic_bake_layout"),
                entries: &[
                    uniform_entry(0, wgpu::ShaderStages::COMPUTE, false, size_of::<OpticUniform>()),
                    entry(1, wgpu::ShaderStages::COMPUTE, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }),
                    storage_entry(2),
                    storage_entry(3),
                    storage_entry(4),
                    image_entry(5),
                    image_entry(6),
                    uniform_entry(7, wgpu::ShaderStages::COMPUTE, true, size_of::<BakeRange>()),
                ],
            });
            let module = join(&[&COMMON, &super::GLASS_FIELD, &BAKE]).module(device, "optic_bake");
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("optic_bake_layout"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            let make = |name: &str| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(name), layout: Some(&pl), module: &module, entry_point: Some(name), compilation_options: mode.options(), cache: None })
            };
            Bake { trace: make("bake_trace"), splat: make("bake_splat"), resolve: make("bake_resolve"), layout }
        });
        Self {
            mode,
            device: device.clone(),
            format,
            layout,
            pipeline,
            sampler,
            lit_layout,
            lit_pipeline,
            mip_layout,
            mip_pipeline,
            lit_sampler,
            pool: Mutex::default(),
            lit_groups: Mutex::default(),
            bake,
            spectrum_view: spectrum.create_view(&Default::default()),
            spectrum,
            spectrum_written: std::sync::Once::new(),
            flat,
            groups: Mutex::default(),
            cache: Mutex::default(),
            all,
            polar: OnceLock::new(),
        }
    }

    /// 偏振玻璃的两遍：第一次用到时才建（傅里叶表要在 CPU 上积一次）
    pub(super) fn polar(&self, queue: &wgpu::Queue) -> &PolarView {
        self.polar.get_or_init(|| PolarView::new(&self.device, queue, &self.all, self.format, self.mode))
    }

    /// 偏振玻璃这一帧的偏振图（见 PolarView::map）。两面都没贴膜时没有：应力看不见，按光学玻璃画（逐位一样）
    #[allow(clippy::too_many_arguments)]
    pub(super) fn polar_map(&self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, buffer: &wgpu::Buffer, offset: u32, u: &OpticUniform, size: [u32; 2], frame: u64) -> Option<(&PolarView, wgpu::TextureView)> {
        // 没贴膜时看不出偏振（方解石除外：两个像不用膜也在）
        if u.polar[0][0] < 0.5 && u.polar[0][1] < 0.5 && !twin(u) {
            return None;
        }
        let pv = self.polar(queue);
        Some((pv, pv.map(device, encoder, buffer, offset, u, size, frame)))
    }

    pub(super) fn write_spectrum(&self, queue: &wgpu::Queue) {
        self.spectrum_written.call_once(|| {
            let texels: Vec<u16> = spectrum_table().iter().flatten().map(|&v| half::f16::from_f32(v).to_bits()).collect();
            queue.write_texture(
                self.spectrum.as_image_copy(),
                bytemuck::cast_slice(&texels),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SPECTRUM_LEN as u32 * 8), rows_per_image: None },
                wgpu::Extent3d { width: SPECTRUM_LEN as u32, height: 1, depth_or_array_layers: 1 },
            );
        });
    }

    /// 这块玻璃的光照图：几何、参数相同的接着用；形状正在动（连着几帧都要烘）时先粗烘，停下来之后重烘
    pub(super) fn maps(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, u: &OpticUniform, frame: u64) -> Option<Maps> {
        let bake = self.bake.as_ref()?;
        let key = map_key(u, 1.0 / 64.0);
        let near = map_key(u, NEAR_GRAIN);
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.frame != frame {
            cache.frame = frame;
            cache.baked = 0;
        }
        let moving = frame.saturating_sub(cache.last_bake) <= 2 && cache.last_bake > 0;
        let busy = cache.baked >= BAKES_PER_FRAME;
        if let Some(c) = cache.maps.iter_mut().find(|c| c.key == key) {
            c.used = frame;
            let stale = c.rough && !moving && frame.saturating_sub(c.made) >= 3;
            if !stale || busy {
                return Some(c.maps.clone());
            }
        } else if moving || busy {
            // 形状在动、或这一帧已经烘够了：先借几何相近的那张（光落得偏一点点），停下来再按准的烘
            if let Some(c) = cache.maps.iter_mut().find(|c| c.near == near) {
                c.used = frame;
                return Some(c.maps.clone());
            }
        }
        if busy {
            return None;
        }
        let rough = moving;
        let maps = bake_maps(device, encoder, bake, u, rough);
        cache.last_bake = frame;
        cache.baked += 1;
        cache.maps.retain(|c| c.key != key && frame.saturating_sub(c.used) < STALE);
        if cache.maps.len() >= MAPS {
            if let Some(i) = cache.maps.iter().enumerate().min_by_key(|(_, c)| c.used).map(|(i, _)| i) {
                cache.maps.swap_remove(i);
            }
        }
        cache.maps.push(Cached { key, near, maps: maps.clone(), used: frame, rough, made: frame });
        Some(maps)
    }

    /// 视线那一遍的绑定组：polar 为偏振玻璃时多绑偏振图（它的管线见 PolarView）
    #[allow(clippy::too_many_arguments)]
    pub(super) fn group(&self, device: &wgpu::Device, buffer: &wgpu::Buffer, backdrop: &wgpu::TextureView, maps: Option<&Maps>, lit: &wgpu::TextureView, polar: Option<&PolarBind<'_>>) -> wgpu::BindGroup {
        let (fine, coarse) = maps.map_or((&self.flat, &self.flat), |m| (&m.fine, &m.coarse));
        let (groups, layout) = match polar {
            Some(pb) => (&pb.view.groups, &pb.view.layout),
            None => (&self.groups, &self.layout),
        };
        let sky = polar.map(|pb| pb.sky.map_or([&self.flat, &self.flat], |s| [&s.view, &s.color]));
        let mut views = vec![backdrop, fine, coarse, lit];
        if let (Some(pb), Some(sky)) = (polar, sky) {
            views.extend([pb.map, sky[0], sky[1]]);
        }
        groups.lock().unwrap_or_else(PoisonError::into_inner).get_views(buffer, &views, || {
            let mut entries = base_entries(buffer, backdrop, &self.sampler, &self.spectrum_view, fine, coarse).to_vec();
            entries.push(wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(lit) });
            entries.push(wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(&self.lit_sampler) });
            if let (Some(pb), Some([sky_pol, sky_color])) = (polar, sky) {
                entries.push(wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(pb.map) });
                entries.push(wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(sky_pol) });
                entries.push(wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(sky_color) });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("optic_group"), layout, entries: &entries })
        })
    }

    /// 亮度场：背景拷贝左上角 size 那一块被照亮的画面（参数在 buffer 的 offset 处），连同它的 mip 金字塔，命令录进 encoder
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lit(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, buffer: &wgpu::Buffer, offset: u32, backdrop: &wgpu::TextureView, maps: Option<&Maps>, size: [u32; 2], frame: u64) -> wgpu::TextureView {
        let lit = self.pool.lock().unwrap_or_else(PoisonError::into_inner).take(device, &self.mip_layout, size, frame);
        let (fine, coarse) = maps.map_or((&self.flat, &self.flat), |m| (&m.fine, &m.coarse));
        let group = self.lit_groups.lock().unwrap_or_else(PoisonError::into_inner).get_views(buffer, &[backdrop, fine, coarse], || {
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("optic_lit_group"), layout: &self.lit_layout, entries: &base_entries(buffer, backdrop, &self.sampler, &self.spectrum_view, fine, coarse) })
        });
        let pass = |encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, pipeline: &wgpu::RenderPipeline, group: &wgpu::BindGroup, offsets: &[u32]| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("optic_lit"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store }, depth_slice: None })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, offsets);
            pass.draw(0..3, 0..1);
        };
        pass(encoder, &lit.levels[0], &self.lit_pipeline, &group, &[offset]);
        for (k, group) in lit.mips.iter().enumerate() {
            pass(encoder, &lit.levels[k + 1], &self.mip_pipeline, group, &[]);
        }
        lit.full
    }
}

/// 视线、亮度场两遍共有的那几个绑定（0..5）
fn base_entries<'a>(buffer: &'a wgpu::Buffer, backdrop: &'a wgpu::TextureView, sampler: &'a wgpu::Sampler, spectrum: &'a wgpu::TextureView, fine: &'a wgpu::TextureView, coarse: &'a wgpu::TextureView) -> [wgpu::BindGroupEntry<'a>; 6] {
    [
        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: wgpu::BufferSize::new(size_of::<OpticUniform>() as u64) }) },
        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(backdrop) },
        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(spectrum) },
        wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(fine) },
        wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(coarse) },
    ]
}

/// 光照图的指纹：与照度有关的参数，形状按相对绘制范围的位置；长度（绘制范围的大小、形状的位置与大小）按 grain 逻辑像素取整
fn map_key(u: &OpticUniform, grain: f32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    let q = |v: f32| (v * 64.0).round() as i64;
    let g = |v: f32| (v / grain).round() as i64;
    let [ax, ay] = [u.area[0] / u.scale, u.area[1] / u.scale];
    for v in [u.area[2] / u.scale, u.area[3] / u.scale] {
        g(v).hash(&mut h);
    }
    for v in [u.scale, u.count, u.optics[0], u.optics[1], u.optics[2], u.optics[3], u.look[1], u.look[2], u.look[3]] {
        q(v).hash(&mut h);
    }
    for v in u.rig.iter().chain(&u.rig_dir) {
        q(*v).hash(&mut h);
    }
    for (i, (r, sh)) in u.rects.iter().zip(&u.shapes).take(u.count as usize).enumerate() {
        for v in [r[0] - ax, r[1] - ay, r[2], r[3]] {
            g(v).hash(&mut h);
        }
        for v in [sh[0], sh[1], sh[3], u.depth[i / 4][i % 4]] {
            q(v).hash(&mut h);
        }
    }
    h.finish()
}

/// 亮度场要盖住的那块（窗口设备像素 x、y、宽、高），在背景拷贝的有效区域 region 里面：各块形状的外接矩形再伸出一圈。
/// 视线读得到的地方都在玻璃附近（透射的落点、倒角里映出的旁边的画面、侧壁透出去的那一支），伸出两倍顶面高度、至少 GLASS_MARGIN；
/// 玻璃外面的像素直接按光照图照亮，不读亮度场。按整个绘制范围算的话，一张卡片四周还有一百多个像素的影子范围，亮度场大一倍多
pub(super) fn lit_rect(u: &OpticUniform, region: [u32; 4]) -> [u32; 4] {
    let n = u.count as usize;
    if n == 0 {
        return region;
    }
    let margin = GLASS_MARGIN.max(2.0 * u.top());
    let lo = (0..n).fold([f32::MAX; 2], |m, i| [m[0].min(u.rects[i][0] - u.rects[i][2]), m[1].min(u.rects[i][1] - u.rects[i][3])]);
    let hi = (0..n).fold([f32::MIN; 2], |m, i| [m[0].max(u.rects[i][0] + u.rects[i][2]), m[1].max(u.rects[i][1] + u.rects[i][3])]);
    let [rx, ry, rw, rh] = region.map(|v| v as f32);
    let x0 = ((lo[0] - margin) * u.scale).floor().clamp(rx, rx + rw - 1.0);
    let y0 = ((lo[1] - margin) * u.scale).floor().clamp(ry, ry + rh - 1.0);
    let x1 = ((hi[0] + margin) * u.scale).ceil().clamp(x0 + 1.0, rx + rw);
    let y1 = ((hi[1] + margin) * u.scale).ceil().clamp(y0 + 1.0, ry + rh);
    [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32]
}

/// 往下走的单位方向：从方位 azimuth（0 朝右、逆时针，屏幕的 y 朝下）、离天顶 zenith 的光源照过来
fn travel(azimuth: f32, zenith: f32) -> [f32; 3] {
    let (s, c) = zenith.sin_cos();
    [-azimuth.cos() * s, azimuth.sin() * s, -c]
}

/// 一个方向的发射网格：光线落在 [lo, hi]（逻辑像素，再往外留 margin）上，往回推到发射平面（高 z）
fn launch(dir: [f32; 3], lo: [f32; 2], hi: [f32; 2], margin: f32, z: f32, spacing: f32) -> ([f32; 4], [u32; 2]) {
    let k = z / -dir[2];
    let shift = [dir[0] * k, dir[1] * k];
    let (w, h) = (hi[0] - lo[0] + 2.0 * margin, hi[1] - lo[1] + 2.0 * margin);
    let spacing = spacing.max((w * h / MAX_RAYS).sqrt());
    let n = [(w / spacing).ceil().max(1.0) as u32, (h / spacing).ceil().max(1.0) as u32];
    ([lo[0] - margin - shift[0], lo[1] - margin - shift[1], spacing, z], n)
}

/// 布光里的每一个方向：(方向, 份额, 半影 σ, 写到哪, 几段, 间距)
fn directions(u: &OpticUniform, rough: bool) -> Vec<([f32; 3], f32, f32, u32, u32, f32)> {
    let z = u.top() + 0.5;
    let n = u.optics[0].max(1.0);
    let az = u.look[2];
    let coarse = if rough { 1.5 } else { 1.0 };
    // 光源的角宽 σ_θ 在画面上铺开的宽度：发射平面的高度 × σ_θ / cos²θ（玻璃里按折射率收窄）
    let blur = |sigma: f32, zenith: f32| (z * sigma / (zenith.cos().powi(2) * n)).min(MAX_BLUR);
    let spacing = |least: f32, blur: f32| least.max(SPACING_PER_BLUR * blur).min(SPACING_MAX);
    let mut out = Vec::new();
    if u.rig[0] > 0.0 {
        let b = blur(0.5 * KEY_RADIUS, KEY_ZENITH);
        out.push((travel(az, KEY_ZENITH), 1.0, b, 0, BANDS as u32, spacing(KEY_SPACING, b) * if rough { 2.0 } else { 1.0 }));
    }
    if u.rig[1] > 0.0 {
        let b = blur(0.5 * SOFT_RADIUS, SOFT_ZENITH);
        out.push((travel(az, SOFT_ZENITH), 1.0, b, 1, 1, spacing(SOFT_SPACING, b) * coarse));
    }
    // 穹顶总是烘：它的透过率就是玻璃挡回漫反射的份额（1 − R）
    let total = DOME_RINGS.last().map_or(1.0, |r| r.1.to_radians().sin().powi(2));
    for (ring, &(a, b, count)) in DOME_RINGS.iter().enumerate() {
        let (a, b) = (a.to_radians(), b.to_radians());
        let (sa, sb) = (a.sin().powi(2), b.sin().powi(2));
        let zenith = (0.5 * (sa + sb)).sqrt().asin();
        let share = (sb - sa) / total / count as f32;
        let width = ((b - a) * 0.5).max(zenith.sin() * std::f32::consts::PI / count as f32) / 3f32.sqrt();
        for i in 0..count {
            let phase = if ring % 2 == 1 { 0.5 } else { 0.0 };
            let azimuth = az + std::f32::consts::TAU * (i as f32 + phase) / count as f32;
            let b = blur(width, zenith);
            out.push((travel(azimuth, zenith), share, b, 2, 1, spacing(DOME_SPACING, b) * coarse));
        }
    }
    out
}

fn storage_texture(device: &wgpu::Device, label: &str, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        // COPY_SRC：测试里读回来对 CPU 上的光学
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn storage_buffer(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: size.max(16), usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
}

fn buffer_entry(buffer: &wgpu::Buffer, binding: u32, size: Option<u64>) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: size.and_then(wgpu::BufferSize::new) }) }
}

/// 烘一对光照图，命令录进 encoder。u 是这块玻璃的参数（显现按 1 算：图按显现完的样子烘，淡入淡出时只是它的份额在长）
fn bake_maps(device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, bake: &Bake, u: &OpticUniform, rough: bool) -> Maps {
    let mut u = *u;
    u.look[0] = 1.0;
    let (w, h) = (u.area[2] / u.scale, u.area[3] / u.scale);
    let lo = [u.area[0] / u.scale, u.area[1] / u.scale];
    let hi = [lo[0] + w, lo[1] + h];
    let fine_texel = FINE_TEXEL.max(w.max(h) / MAP_MAX);
    let coarse_texel = COARSE_TEXEL.max(w.max(h) / MAP_MAX);
    let fine = [(w / fine_texel).ceil().max(1.0) as u32, (h / fine_texel).ceil().max(1.0) as u32];
    let coarse = [(w / coarse_texel).ceil().max(1.0) as u32, (h / coarse_texel).ceil().max(1.0) as u32];
    // 主光源（光线最多，四段）排在最前、单独一次调度；其余方向光线差不多多，合成一次。光线在 rays 里按方向依次排开
    let mut base = 0u32;
    let dirs: Vec<BakeDir> = directions(&u, rough)
        .into_iter()
        .map(|(dir, share, blur, target, bands, spacing)| {
            let (grid, n) = launch(dir, lo, hi, 3.0 * blur + 2.0 * spacing, u.top() + 0.5, spacing);
            let d = BakeDir {
                dir: [dir[0], dir[1], dir[2], share],
                grid,
                dims: [n[0], n[1], target, bands],
                blur: [blur, fine_texel, coarse_texel, 0.0],
                maps: [fine[0], fine[1], coarse[0], coarse[1]],
                origin: [lo[0], lo[1], lo[0], lo[1]],
                base: [base, 0, 0, 0],
            };
            base += n[0] * n[1];
            d
        })
        .collect();
    let rays = |d: &BakeDir| d.dims[0] * d.dims[1];
    let keyed = usize::from(dirs.first().is_some_and(|d| d.dims[2] == 0));
    let range = |from: usize, to: usize| BakeRange { first: from as u32, count: (to - from) as u32, most: dirs[from..to].iter().map(rays).max().unwrap_or(0), unused: 0 };
    let ranges = [range(0, keyed), range(keyed, dirs.len())];
    let mapped = |label: &str, usage: wgpu::BufferUsages, bytes: &[(usize, &[u8])], size: u64| {
        let buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: size.max(16), usage, mapped_at_creation: true });
        // 建的时候就映射着，映射不了只会是设备丢了（那这一帧本来也画不出来）
        if let Ok(mut view) = buf.slice(..).get_mapped_range_mut() {
            for &(at, b) in bytes {
                view.slice(at..at + b.len()).copy_from_slice(b);
            }
        }
        buf.unmap();
        buf
    };
    let params = mapped("optic_bake_params", wgpu::BufferUsages::UNIFORM, &[(0, bytemuck::bytes_of(&u))], size_of::<OpticUniform>() as u64);
    let dir_buf = mapped("optic_bake_dirs", wgpu::BufferUsages::STORAGE, &[(0, bytemuck::cast_slice(&dirs))], (size_of::<BakeDir>() * dirs.len()) as u64);
    let range_buf = mapped(
        "optic_bake_ranges",
        wgpu::BufferUsages::UNIFORM,
        &[(0, bytemuck::bytes_of(&ranges[0])), (RANGE_STRIDE as usize, bytemuck::bytes_of(&ranges[1]))],
        RANGE_STRIDE * 2,
    );
    let ray_buf = storage_buffer(device, "optic_rays", u64::from(base.max(1)) * RAY_BYTES);
    let acc_fine = storage_buffer(device, "optic_acc_fine", u64::from(fine[0] * fine[1]) * 16);
    let acc_coarse = storage_buffer(device, "optic_acc_coarse", u64::from(coarse[0] * coarse[1]) * 8);
    let fine_tex = storage_texture(device, "optic_fine_map", fine);
    let coarse_tex = storage_texture(device, "optic_coarse_map", coarse);
    let fine_view = fine_tex.create_view(&Default::default());
    let coarse_view = coarse_tex.create_view(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("optic_bake_group"),
        layout: &bake.layout,
        entries: &[
            buffer_entry(&params, 0, Some(size_of::<OpticUniform>() as u64)),
            buffer_entry(&dir_buf, 1, None),
            buffer_entry(&ray_buf, 2, None),
            buffer_entry(&acc_fine, 3, None),
            buffer_entry(&acc_coarse, 4, None),
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&fine_view) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&coarse_view) },
            buffer_entry(&range_buf, 7, Some(size_of::<BakeRange>() as u64)),
        ],
    });
    encoder.clear_buffer(&acc_fine, 0, None);
    encoder.clear_buffer(&acc_coarse, 0, None);
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("optic_bake"), timestamp_writes: None });
        for pipeline in [&bake.trace, &bake.splat] {
            pass.set_pipeline(pipeline);
            for (i, r) in ranges.iter().enumerate() {
                if r.count == 0 || r.most == 0 {
                    continue;
                }
                pass.set_bind_group(0, &group, &[(RANGE_STRIDE * i as u64) as u32]);
                pass.dispatch_workgroups(r.most.div_ceil(64), r.count, 1);
            }
        }
        pass.set_bind_group(0, &group, &[0]);
        pass.set_pipeline(&bake.resolve);
        pass.dispatch_workgroups(fine[0].max(coarse[0]).div_ceil(8), fine[1].max(coarse[1]).div_ceil(8), 1);
    }
    Maps { fine: fine_view, coarse: coarse_view, uv: [1.0, 1.0, 1.0, 1.0], texel: [fine_texel, coarse_texel] }
}

/// 光学玻璃的影响范围：形状的外接矩形往左、上、右、下各伸出多远（逻辑像素，至少 GLASS_MARGIN，至多 MAX_REACH）。
/// 布光里每个方向的影子整体偏开 顶面高度 × tanθ（顺着光走的方向），再加上半影的高斯尾巴：
/// 这个方向占画面照度的份额 s，尾巴截到 s·exp(−x²/2σ²) 不到 UNSEEN，x = σ·√(2·ln(s/UNSEEN))。
/// 份额本来就不到 UNSEEN 的方向（贴着地平线的那一环穹顶，每个方向只占千分之三）不算。
/// 低的柔光箱（离天顶 66°）往背光那边拖得最远，二百多个像素；主光源（24°）只伸出三十几个像素。
/// 再加上四面一样的一圈：穹顶（与柔光箱）从四面八方斜着照，玻璃挡住、折开的那部分在四周留下一圈很淡、很宽的暗，
/// 还有全反射之后从侧壁斜着出来的光。烘焙实测（折射率 1.33 与 1.8、高度 15–69、方的与长条的形状），
/// 淡到 1/255 的距离几乎只随顶面高度 z 变：15 → 61、25 → 89、37 → 137、52 → 181、69 → 241，取上包络 3.8·z + 10（留一点余量）。
/// 装不下的：折射率 1.5 以上时，主光源有一小部分贴着侧壁以很低的角度出来，在三四百个像素外落成细的亮线
/// （阳光下玻璃砖在桌上投出很远的焦散线就是它），到 MAX_REACH 为止，在绘制范围边上渐渐退掉；
/// 折射率 2 以上、穹顶又占得多（高光关着时 0.55）时，穹顶的那一圈衰减得更慢，在 MAX_REACH 处还差不到 2/255
pub(crate) fn reach(settings: &GlassSettings, shapes: &[GlassShape]) -> [f32; 4] {
    let s = &settings.normalized();
    let mut u = OpticUniform::blank();
    u.count = shapes.len().min(MAX_SHAPES) as f32;
    u.optics = [s.ior, s.abbe, s.thickness, s.bevel];
    for (i, g) in shapes.iter().take(MAX_SHAPES).enumerate() {
        let (hw, hh) = (f32::from(g.bounds.width) * 0.5, f32::from(g.bounds.height) * 0.5);
        u.set_shape(i, [0.0, 0.0], hw, hh, g);
    }
    u.look[2] = s.light.to_radians();
    u.set_rig(s.caustics, s.highlight, s.specular);
    let z = u.top() + 0.5;
    let around = if s.thickness > 0.0 { 3.8 * z + 10.0 } else { 0.0 };
    let mut out = [GLASS_MARGIN.max(around); 4];
    for (dir, share, blur, target, _, _) in directions(&u, false) {
        let light = u.rig[(target as usize).min(2)] * share;
        if light <= UNSEEN {
            continue;
        }
        let tail = blur * (2.0 * (light / UNSEEN).ln()).sqrt() + 2.0;
        let k = z / -dir[2];
        let (dx, dy) = (dir[0] * k, dir[1] * k);
        out[0] = out[0].max(tail - dx);
        out[1] = out[1].max(tail - dy);
        out[2] = out[2].max(tail + dx);
        out[3] = out[3].max(tail + dy);
    }
    out.map(|v| v.min(MAX_REACH))
}

impl GlassDraw {
    /// 偏振液态的这一帧要的偏振图（presence 为液态玻璃此刻显现的程度）：没贴膜又不是方解石时没有（照普通液态画）
    pub(super) fn liquid_map(&self, cx: &mut BackdropContext<'_>, presence: f32) -> Option<LiquidMap> {
        let b = cx.info.bounds;
        let area = [b.x, b.y, b.width, b.height];
        let (u, size) = self.liquid_uniform(area, cx.info.viewport.map(|v| v as f32), presence, self.shift(&cx.info));
        let p = pipeline(cx.device, cx.info.target_format, FieldMode::for_count(self.shapes.len()));
        let (offset, _) = cx.uniforms.push(std::slice::from_ref(&u));
        let buffer = cx.uniforms.buffer().clone();
        let (device, queue, frame) = (cx.device.clone(), cx.queue.clone(), cx.frame);
        let map = cx.timed("glass.polar", |encoder| p.polar_map(&device, &queue, encoder, &buffer, offset, &u, size, frame).map(|(_, m)| m))?;
        Some(LiquidMap { map, place: u.polar[5], twin: twin(&u) })
    }

    /// 偏振液态的偏振图那一遍的参数（光学玻璃的实体，绘制范围 area 与液态玻璃的一样）与图的尺寸
    fn liquid_uniform(&self, area: [f32; 4], viewport: [f32; 2], presence: f32, [sx, sy]: [f32; 2]) -> (OpticUniform, [u32; 2]) {
        let s = &self.settings;
        let mut u = OpticUniform::blank();
        u.area = area;
        u.viewport = viewport;
        u.scale = self.scale;
        u.count = self.shapes.len().min(MAX_SHAPES) as f32;
        u.optics = [s.ior, s.abbe, s.thickness, s.bevel];
        u.look = [presence, s.merge, s.light.to_radians(), GAP];
        u.polar = polar_rows(s);
        for (i, g) in self.shapes.iter().take(MAX_SHAPES).enumerate() {
            let (w, h) = (f32::from(g.bounds.width) * 0.5, f32::from(g.bounds.height) * 0.5);
            u.set_shape(i, [f32::from(g.bounds.x) + w + sx, f32::from(g.bounds.y) + h + sy], w, h, g);
        }
        u.polar[1][2] = edge_reach(&u);
        if s.press && s.crystal == Crystal::Stressed {
            u.polar[8] = press_row(&u);
        }
        let size = place_polar(&mut u);
        (u, size)
    }

    /// 光学玻璃的这一帧：参数、光照图、绑定（见 CustomDraw::filter_backdrop）
    pub(super) fn filter_optic(&self, cx: &mut BackdropContext<'_>) {
        let p = pipeline(cx.device, cx.info.target_format, FieldMode::for_count(self.shapes.len()));
        p.write_spectrum(cx.queue);
        let [rx, ry, rw, rh] = cx.region;
        let tex = cx.texture.texture();
        let s = &self.settings;
        let t = &self.tune;
        let b = cx.info.bounds;
        let tint = self.tint.or_else(|| {
            t.tint.map(|t| {
                let c = silky_flat::Srgba::from(t.color());
                ([c.r, c.g, c.b], 1.0)
            })
        });
        let mut u = OpticUniform::blank();
        u.area = [b.x, b.y, b.width, b.height];
        u.viewport = cx.info.viewport.map(|v| v as f32);
        u.scale = self.scale;
        u.count = self.shapes.len().min(MAX_SHAPES) as f32;
        u.region = [rx as f32, ry as f32, rw as f32, rh as f32];
        u.uv = [rw as f32 / tex.width() as f32, rh as f32 / tex.height() as f32, 0.0, 0.0];
        u.optics = [s.ior, s.abbe, s.thickness, s.bevel];
        u.look = [cx.info.opacity * self.alpha, s.merge, s.light.to_radians(), GAP];
        u.set_rig(s.caustics, s.highlight, s.specular);
        u.tint = match tint {
            Some(([r, g, b], _)) => [r, g, b, 1.0],
            None => [1.0; 4],
        };
        u.post = [tint.map_or(0.0, |c| (t.veil * c.1).min(1.0)), self.shadow * f32::from(u8::from(t.shadow_on)), 0.0, 0.0];
        u.unveil = self.unveil_at(cx.info.elapsed);
        if self.polar {
            u.polar = polar_rows(s);
        }
        let [sx, sy] = self.shift(&cx.info);
        for (i, g) in self.shapes.iter().take(MAX_SHAPES).enumerate() {
            let (w, h) = (f32::from(g.bounds.width) * 0.5, f32::from(g.bounds.height) * 0.5);
            u.set_shape(i, [f32::from(g.bounds.x) + w + sx, f32::from(g.bounds.y) + h + sy], w, h, g);
        }
        // 天空算着偏振：两种玻璃写出去的 alpha 都接着记盖住天空的比例，偏振玻璃还读天空的偏振
        let sky = sky_polar(cx.frame, cx.info.viewport);
        u.polar[6] = sky_row(sky.as_ref());
        let polar_size = self.polar.then(|| {
            u.polar[1][2] = edge_reach(&u);
            if s.press && s.crystal == Crystal::Stressed {
                u.polar[8] = press_row(&u);
            }
            place_polar(&mut u)
        });
        // 切片各自平移、淡入，不烘光照图（同液态玻璃的焦散）
        let device = cx.device.clone();
        let frame = cx.frame;
        let maps = if self.slices.is_none() && s.thickness > 0.0 { cx.timed("optic.bake", |encoder| p.maps(&device, encoder, &u, frame)) } else { None };
        if let Some(m) = &maps {
            m.fill(&mut u);
        }
        let parts: Vec<OpticUniform> = match &self.slices {
            None => vec![u],
            Some(slices) => slices(cx.info.elapsed)
                .iter()
                .map(|s| {
                    let (top, bottom) = (((s.top + sy) * self.scale).round(), ((s.bottom + sy) * self.scale).round());
                    let mut u = OpticUniform { area: [u.area[0], top, u.area[2], bottom - top], ..u };
                    u.look[0] *= s.alpha;
                    for r in &mut u.rects {
                        r[0] += s.dx;
                    }
                    u.polar[5][0] += s.dx;
                    u
                })
                .collect(),
        };
        if parts.is_empty() || rw == 0 || rh == 0 {
            return;
        }
        // 亮度场按整块的参数算（切片只是各自平移、淡入，切片时盖住整个有效区域）
        let lr = if self.slices.is_none() { lit_rect(&u, cx.region) } else { cx.region };
        u.lit = lr.map(|v| v as f32);
        let parts: Vec<OpticUniform> = parts.into_iter().map(|p| OpticUniform { lit: u.lit, ..p }).collect();
        let (lit_offset, _) = cx.uniforms.push(std::slice::from_ref(&u));
        let buffer = cx.uniforms.buffer().clone();
        let backdrop = cx.texture.clone();
        let lit = cx.timed("optic.lit", |encoder| p.lit(&device, encoder, &buffer, lit_offset, &backdrop, maps.as_ref(), [lr[2], lr[3]], frame));
        let queue = cx.queue.clone();
        let polar = polar_size.and_then(|size| cx.timed("optic.polar", |encoder| p.polar_map(&device, &queue, encoder, &buffer, lit_offset, &u, size, frame)));
        let (offset, stride) = cx.uniforms.push(&parts);
        let bind = polar.as_ref().map(|(view, map)| PolarBind { view, map, sky: sky.as_ref() });
        let group = p.group(cx.device, cx.uniforms.buffer(), cx.texture, maps.as_ref(), &lit, bind.as_ref());
        let pipeline = polar.as_ref().map_or(&p.pipeline, |(pv, _)| pv.pipeline(&u)).clone();
        *self.bound.lock().unwrap_or_else(PoisonError::into_inner) = Some(Bound { group, offset, stride, count: parts.len() as u32, pipeline });
    }
}

#[cfg(test)]
#[path = "optic_gpu_tests.rs"]
mod gpu_tests;

#[cfg(test)]
mod place_tests {
    use super::*;

    /// 偏振图只盖绘制范围：对话管理里整列合成的一块玻璃比视口高得多，按形状算会超过 POLAR_MAX 被截断，下面几行读到图外是黑的
    #[test]
    fn polar_map_covers_only_the_drawn_area() {
        let mut u = OpticUniform::blank();
        u.scale = 2.0;
        u.count = 1.0;
        u.area = [0.0, 0.0, 600.0, 1600.0];
        // 一列 300 行、每行 60：形状从视口上面 2000 一直伸到下面很远
        u.rects[0] = [150.0, 9000.0 - 2000.0, 140.0, 9000.0];
        let size = place_polar_at(&mut u, 1.0);
        assert!(size[1] as f32 <= 1600.0 + 8.0, "只盖绘制范围的高：{size:?}");
        let [lo_y, scale_y] = [u.polar[5][1], u.polar[5][3]];
        // 视口的上下缘都在图里
        for y in [0.0_f32, 800.0] {
            let v = (y - lo_y) * scale_y;
            assert!((0.0..=1.0).contains(&v), "y = {y} 落在图里：{v}");
        }
    }
}
