//! 森林的几何（forest.rs 画它）：几种云杉的原型网格、它们在林子里的摆放、地形。都按固定的种子在 CPU 上生成一次。
//!
//! 坐标是米：相机的家在原点上方 1.65 m，z 朝前、x 朝右、y 朝上。林道是碎石路，从脚下往左前方笔直地去，九十米外（已经在雾里）才往左拐。
//! 整片山从左往右低下去，林道是山腰上开出来的平台、路面（碎石）是平的：左边是切出来的陡坎，右边碎石铺到一道长着草和落叶的土坎脚下，
//! 最近那排树站在坎顶上，再往外是下坡，右边的林子长在坡上；坎上、坡脚、左坡上是一丛丛草、蕨和小灌木，树干之间有小树；
//! 林子很密（树冠很高，下面是树干、枯枝和零星几簇活枝），老树粗、小树细，高矮不一。左边是长草的陡坡，坡上的云杉树冠从半腰开始。
//!
//! 一棵树 = 一根有锥度的树干 + 树冠里一轮一轮的活枝 + 树冠以下的枯枝。枝条是贴图卡片（assets/forest/branches.py 程序画的云杉枝条）：
//! 一张略微下垂的平卡（俯视的枝条），加一张挂在枝条下面的竖卡（侧看：上面一层翘起的短枝、下面一簇簇垂枝，comb.png），从哪个角度看都有体积。

use bytemuck::{Pod, Zeroable};

/// 树的原型网格（实例按它缩放、绕竖轴转）
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Vertex {
    pub(crate) pos: [f32; 3],
    pub(crate) uv: [f32; 2],
    /// 法线（snorm8）
    pub(crate) normal: [i8; 4],
    /// unorm8：x 种类（0 树干、1 活枝、2 枯枝、3 活枝下面挂的垂枝、4 林下植物）/5，y 环境光遮蔽，z 离树干多远（0..1，风吹时梢上晃得多），w 树冠里的高度（0..1）
    pub(crate) extra: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Ground {
    pub(crate) pos: [f32; 3],
    pub(crate) normal: [i8; 4],
    /// unorm8：林道、草、林下土的权重，w 环境光（遮蔽 × 头顶天空露出多少）
    pub(crate) weights: [u8; 4],
    /// 草的贴图坐标在 xz 上再挪多少（米）：贴图是从上往下投的，左边的陡坡（底下六十度）上一张图被顺着坡拉长一倍，
    /// 草叶、斑块全是一道道顺坡的斜条。按坡面的弧长比水平距离多出来的那段，往坡上的方向挪
    pub(crate) slide: [f32; 2],
}

/// 一棵树：位置与朝向（xyz、绕竖轴的弧度），w 方向的四个数是水平缩放、竖直缩放、颜色偏差、敞亮（0..1，见 Woods::new）
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Instance {
    pub(crate) at: [f32; 4],
    pub(crate) scale: [f32; 4],
    /// x：枝条的水平缩放（树干按 scale.x）。只有树干不歪的原型（Form::Bank，见 spruce 的 flat）才和 scale.x 不一样，y 没用
    pub(crate) crown: [f32; 2],
}

pub(crate) struct Mesh {
    pub(crate) vertices: Vec<Vertex>,
    pub(crate) indices: Vec<u32>,
}

pub(crate) struct Woods {
    /// 原型：先是跟前的细模（枯枝最密），再是同样顺序的近处细模、远处粗模、更远处的更粗的
    pub(crate) protos: Vec<Mesh>,
    /// 每个原型的实例（按原型分好组）。相机看得见的排在前面（各自由近及远），后面的只投影子
    pub(crate) instances: Vec<Vec<Instance>>,
    /// 每个原型前多少个实例相机看得见（见 in_view）
    pub(crate) in_view: Vec<usize>,
    /// 每个原型投不投影子：林下植物不投（一丛草的影子落在草自己脚下，看不出来，白白多画一遍影子图）
    pub(crate) casts: Vec<bool>,
    pub(crate) ground: Vec<Ground>,
    pub(crate) ground_indices: Vec<u32>,
}

/// 原型树的高（米）
const REF_HEIGHT: f32 = 30.0;
/// 林道的半宽（米）
pub(crate) const ROAD_HALF: f32 = 3.6;
/// 比这近的树挂满长长的下垂枯枝（米）：再远一根细枝不到一个像素，只是白白叠层
const CLOSE_LOD: f32 = 25.0;
/// 比这远的树用粗模、更粗的模（米）。一百多米外的树在雾里只有几个像素宽，可远处的树占了实例的大半
const FAR_LOD: f32 = 58.0;
const DISTANT_LOD: f32 = 130.0;

/// 树冠从多高开始（树高的比例）：林子里的六种、左边坡上的三种（坡上见光多，树冠从半腰往上）、林缘的三种。
/// 照片里是成材的云杉林：右边树冠只在画面上面三分之一，下面是一根根光秃秃的树干，光柱从树干之间斜插下来；
/// 左边坡上的树冠也只到画面四成高，下面是雾里的树干（右边是下坡，树根比路低好几米，树冠起点低了整个画面中间都是树冠）
const INTERIOR_CROWN: [f32; 6] = [0.66, 0.72, 0.78, 0.7, 0.75, 0.8];
const SLOPE_CROWN: [f32; 3] = [0.42, 0.48, 0.55];
/// 朝太阳那一条的树（见 sun_lane）：树冠稀，一轮只两三根枝，阳光从缝里漏成一束束
const SPARSE_CROWN: [f32; 3] = [0.74, 0.79, 0.84];
const EDGE_CROWN: [f32; 3] = [0.03, 0.08, 0.14];
/// 左边坡上撒的那一片（Form::Bank）：照片里是一排排茂密的锥形云杉，树冠从画面四成高一直到顶、宽而密，下面雾里是一根根细树干。
/// 坡上见光多，枝条长（原型的枝条长 3.1 m、树干细到四分之三：树干细、树冠宽，两样不跟着一起缩放）。
/// 树冠从树高的四成多起（原来三成到四成）：低了二三十米外的树冠一直垂进坡顶那条亮雾里，雾里是一团团发白的枝叶，看不见树干
const BANK_CROWN: [f32; 3] = [0.42, 0.48, 0.54];
/// 林下的小树：十到十八米高（长在土坎外的下坡上，树根比路低好几米），树冠从三成高就开始、稀稀拉拉。
/// 照片里大树的树干之间、四到十五米高的地方一簇簇被光柱照亮的黄绿枝叶（还有大树下半截零星的活枝，见 spruce）
const UNDER_CROWN: [f32; 3] = [0.25, 0.32, 0.4];

#[derive(Clone, Copy, PartialEq)]
enum Form {
    /// 林子里：树冠高，下面是光秃秃的树干和枯枝
    Interior,
    /// 左边坡上：树冠从半腰开始
    Slope,
    /// 林缘：枝叶垂到地上
    Edge,
    /// 稀树冠（朝太阳那一条）
    Sparse,
    /// 左边坡上撒的树：树冠宽、从半腰往下就开始，树干细（见 BANK_CROWN）
    Bank,
}

/// 照着照片摆的几棵：位置（x、z，米）、树高（米）、粗细（倍数）、样子。按照片里树干的位置、粗细、树根的高度，
/// 从相机漂到中间附近（场景时间 40 秒）时的位置反算出来的（相机在林道右半边）：
/// 右前方三棵粗的老树挡在太阳前面（照片里最黑的三根树干），夹着两根细的；最粗那棵的右边沿正好压着太阳（照片里光从树干边上溢出来，
/// 相机漂着走时太阳在它边上时隐时现；露在外面的话眩光和雾把近处的树干都罩成灰的）；路尽头右边平台边上一棵树冠低的大树（照片里画面 0.35 处那根粗树干），
/// 树冠一直挡到画面左上那条天的右边；再远一棵站在拐弯的路边（0.3 处）。左边山坡上一根细高的树干，树冠在画面上面。
/// 画面右边缘一棵近的林缘树，下垂的枝梢从右上角一直挂到半腰（照片右边那一片黑的枝叶），它的影子正好落在右下角的路面上（照片里那一块是暗的）。
/// 再近、再粗右边就是一整块黑
const HEROES: [(f32, f32, f32, f32, Form); 10] = [
    (5.81, 11.26, 37.0, 1.0, Form::Interior),
    (5.07, 13.64, 34.0, 0.9, Form::Interior),
    (4.51, 14.31, 30.0, 0.5, Form::Interior),
    (8.17, 15.2, 27.0, 0.36, Form::Interior),
    (8.2, 19.6, 28.0, 0.34, Form::Interior),
    (-6.1, 30.0, 36.0, 1.3, Form::Slope),
    (-16.0, 60.0, 34.0, 0.9, Form::Interior),
    (-17.1, 23.7, 30.0, 0.45, Form::Slope),
    (8.3, 10.5, 26.0, 0.75, Form::Edge),
    (12.9, 14.6, 32.0, 0.7, Form::Slope),
];

/// 正好挡在太阳前面的那棵（离相机多远，米）：太阳从它树冠的枝叶缝里透出来（照片里那团光）。没有它太阳整个露出来，右边三分之一都是白的
const SUN_TREE: f32 = 32.0;

/// 沿着林道摆的几棵：在林道哪儿（z，米）、离中线多远（米，右正）、树高、粗细、样子。
/// 照片里画面左上那条天很窄：右边路边的高树树冠低、伸到路上空，左边坡上的树又高又密，两边的树冠夹出一条缝。
/// 不能太高：照片里左边那一组云杉的尖在画面上半截露出来（一个个锥形的尖），高了只是一堵出画的绿墙
const ROADSIDE: [(f32, f32, f32, f32, Form); 3] = [
    (30.0, -7.0, 28.0, 0.9, Form::Bank),
    (38.0, -8.5, 31.0, 0.95, Form::Bank),
    (47.0, -7.5, 26.0, 0.85, Form::Bank),
];

/// 太阳的方位（度，右正）：preset 直接用它（不随窗口宽窄变），1.5 的窗口上太阳在画面右上角、照片里那个位置（0.845，最粗那根树干的右边沿）。
/// 相机改成平视移轴后（Preset::shift），同样的方位在画面上往右跑了 0.03：28.5 → 26.7
pub(crate) const SUN_AZIMUTH: f32 = 26.7;

/// 从路上朝太阳看过去、树冠挡光的那一段（离脚下三十到七十米、靠林道那边十三米、另一边四米以内）：这里的林子稀，
/// 阳光才能斜着照到路上，路面上一亮一暗是近处树干的影子（照片里那一道道斜影）。从相机看过去，太阳就在这片稀林后面透出来。
/// 只管脚下十来米的路面就够了（照片里远一些的路面多半在影子里）：再往林道那边宽，从相机看过去画面中间到右边全是稀树冠，
/// 光柱后面透出一大片天（照片里那里是一层层密密的树冠，光柱衬在暗处才亮）
fn sun_lane(x: f32, z: f32) -> bool {
    let (s, c) = SUN_AZIMUTH.to_radians().sin_cos();
    let along = x * s + z * c;
    // 负的在这条线靠林道的一边：脚下左边那几米路面（照片里亮的那一片）的阳光从那边来，往那边多让一些
    let across = x * c - z * s;
    // 往右再宽，从相机看过去太阳右边就是一大片白（照片里那边是黑的树冠）
    let wiggle = 2.5 * fbm(x * 0.2, z * 0.2);
    (28.0..=70.0).contains(&along) && (-13.0 - wiggle..4.0 + wiggle).contains(&across)
}

/// 固定种子的随机数。摆放与枝条都按取用的先后决定，改的时候守住取用顺序：
/// 枯枝、垂枝、不画的近处枝条即使用不上也照样取（见 tree 里那几处“随机数照样取”），新加的东西用单独的 Rng 接在最后。
/// 中间多取或少取一个，后面的排布全变，32 m 处那棵挡太阳的树冠就挪开了，太阳整个露出来（测试 a_crown_stands_in_front_of_the_sun 守着）
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }

    fn next(&mut self) -> u32 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 32) as u32
    }

    fn f(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }

    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash2(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8DA6_B343) ^ (y as u32).wrapping_mul(0xD816_3841);
    h = (h ^ (h >> 13)).wrapping_mul(0xCB1A_B31F);
    h ^= h >> 16;
    h as f32 / u32::MAX as f32 * 2.0 - 1.0
}

/// 值噪声，-1..1
fn value_noise(x: f32, y: f32) -> f32 {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let a = hash2(ix, iy) + (hash2(ix + 1, iy) - hash2(ix, iy)) * sx;
    let b = hash2(ix, iy + 1) + (hash2(ix + 1, iy + 1) - hash2(ix, iy + 1)) * sx;
    a + (b - a) * sy
}

fn fbm(x: f32, y: f32) -> f32 {
    value_noise(x, y) * 0.55 + value_noise(x * 2.03 + 5.2, y * 2.03 + 1.3) * 0.3 + value_noise(x * 4.1 + 9.7, y * 4.1 + 3.1) * 0.15
}

/// 林道在 z 处的走向（弧度，负的往左）：脚下斜着往左去，一直是直的，九十米外才往左拐（那里已经在雾里）。
/// 照片里路的左边沿从画面左边四分之三高的地方几乎平着伸到路尽头：路宽、相机站在右半边，路是斜着往左去的。
/// 照片里左坡的坡底线、右边平台的边线收到 (0.27, 0.72) 一点，正好是这个走向的直路的灭点（地平线 0.718）：左坡的坡顶线也一路斜着收到那里。
/// 原来四五十米就拐，路顺着视线往左弯，左坡挡不到路尽头，坡顶线在画面 0.17 处就落到路面上（照片里一直到 0.22）
fn road_heading(z: f32) -> f32 {
    -0.3 - 0.45 * smoothstep(90.0, 130.0, z)
}

/// 林道中线在 z = -60 处的 x：脚下这一段已经斜着往左去了，相机站在路的右半边（路中线在相机左边两米半，右边沿在相机右边一米）
const ROAD_START_X: f32 = 15.96;

/// 右边平台的边（离林道中线多远，米）：碎石一直铺到这儿，再往外就是往下的山坡。脚下这一段是个岔口，碎石铺得很宽（照片下半截整片都是碎石），
/// 平台的边从画面右边四分之三高的地方斜着收到路尽头那棵大树的树根（照片里右边那道“地平线”，树根全藏在它后面）
fn verge(z: f32) -> f32 {
    ROAD_HALF + 1.3 + 5.6 * (1.0 - smoothstep(16.0, 28.0, z))
}

/// 右边平台的边比路面高多少（米），z 处。照片里右边那排树站在一道长着草和落叶的土坎上：画面中间（0.35 处那根粗树干，三十米外）坎高，
/// 树根在 0.75 高；右边跟前那几根（十一米外）的树根在 0.83 高、底下紧挨着就是碎石，坎只有三四十厘米。反算出来近处 0.35 m、二十多米外 0.75 m。
/// 原来是整片碎石平台从路边一路斜着升到边上：看上去是路在往上坡去（用户说照片里的路没有上坡）；
/// 现在碎石一直是平的，到边前一两米才是一道陡一些的土坎（bank_width），坎上是草和蕨（见 Woods::new 的林下植物）
fn crest(z: f32) -> f32 {
    0.35 + 0.4 * smoothstep(12.0, 26.0, z)
}

/// 土坎多宽（米）：碎石铺到坎脚为止。跟前窄（照片里右下角碎石一直铺到树根前面），远处的坎高、宽
fn bank_width(z: f32) -> f32 {
    1.2 + 1.0 * smoothstep(12.0, 26.0, z)
}
/// 坎顶外面先有一溜几乎平的（米），再往下是坡：边上那几棵树的树根就站在坎顶上，露出来、周围一圈草（照片里那排树的树根是看得见的）
const SHELF: f32 = 1.5;

/// 右边土坎的坎脚（离林道中线多远，米）：路尽头那一段平台窄，坎就从路边稍外一点起，陡一些
fn bank_foot(z: f32) -> f32 {
    (verge(z) - bank_width(z)).max(ROAD_HALF + 0.3)
}

fn softplus(x: f32) -> f32 {
    if x > 12.0 { x } else { x.exp().ln_1p() }
}

/// 整片山往前低下去多少（米，负的）：脚下是平的，往前按 3.5% 的坡度往下走
pub(crate) fn fall(z: f32) -> f32 {
    let x = (z - 6.0) / 4.0;
    // softplus：平地和坡之间是圆滑的
    -0.035 * 4.0 * if x > 12.0 { x } else { x.exp().ln_1p() }
}

/// 林道：z 处中线的 x 与走向（弧度，负的是往左拐）。从脚下开始慢慢往左拐，远处拐了二十多度后变直
pub(crate) fn road(z: f32) -> (f32, f32) {
    const START: f32 = -60.0;
    const STEP: f32 = 0.5;
    let heading = road_heading;
    // tan(heading) 的积分（梯形），每次从头积：只在生成时调用，几十万次也就几毫秒
    let n = ((z - START) / STEP).max(0.0) as usize;
    let mut x = ROAD_START_X;
    let mut at = START;
    for _ in 0..n {
        x += (heading(at).tan() + heading(at + STEP).tan()) * 0.5 * STEP;
        at += STEP;
    }
    x += heading(at).tan() * (z - at);
    (x, heading(z))
}

/// 林道一张表：生成地形、摆树时查，免得每次都积分
struct RoadTable {
    xs: Vec<(f32, f32)>,
}

impl RoadTable {
    const START: f32 = -60.0;
    const STEP: f32 = 0.5;

    fn new() -> Self {
        let n = ((520.0 - Self::START) / Self::STEP) as usize;
        let mut xs = Vec::with_capacity(n + 1);
        let (mut x, _) = road(Self::START);
        let heading = road_heading;
        for i in 0..=n {
            let z = Self::START + i as f32 * Self::STEP;
            xs.push((x, heading(z)));
            x += (heading(z).tan() + heading(z + Self::STEP).tan()) * 0.5 * Self::STEP;
        }
        Self { xs }
    }

    fn at(&self, z: f32) -> (f32, f32) {
        let f = ((z - Self::START) / Self::STEP).clamp(0.0, (self.xs.len() - 2) as f32);
        let i = f as usize;
        let t = f - i as f32;
        let (a, b) = (self.xs[i], self.xs[i + 1]);
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
    }

    /// 到林道中线的横向距离（右正左负）
    fn lateral(&self, x: f32, z: f32) -> f32 {
        let (xc, h) = self.at(z);
        (x - xc) * h.cos()
    }
}

/// 地面高度。d 是到林道中线的横向距离。
/// 整片山从左往右低下去，林道是在山腰上开出来的一条平台：路面是平的，左边是开路时切出来的陡坎，右边路肩外就是往下的山坡，
/// 右边的林子长在坡上，树根比路面低好几米，从路上看过去树干一根根从路肩后面冒出来（照片里看不见右边任何一棵树的树根）
fn height_at(d: f32, x: f32, z: f32) -> f32 {
    let n = fbm(x * 0.045, z * 0.045);
    // 路面中间微微拱起，只拱几厘米：树干的长影子横穿路面时跟着一起一伏
    let road = -0.004 * d * d;
    // 右边：平的碎石到坎脚，一道土坎升到 crest，坎顶外一溜平的（SHELF），再往外才是下坡：先陡（开路时推下去的土），再是山坡本身（三成多），
    // 几十米外缓下来
    let top = verge(z);
    let rise = crest(z) * smoothstep(bank_foot(z), top, d);
    let e = 0.4 * softplus((d - top) / 0.4);
    let g = 0.5 * softplus((e - SHELF) / 0.5);
    let right = rise - (0.08 * e + 0.3 * g + 1.1 * (1.0 - (-g / 2.5).exp())) + 0.2 * softplus((e - 35.0) / 6.0) * 6.0 + n * 0.7 * smoothstep(3.0, 14.0, e);
    // 左边：一道浅沟，紧接着是陡坡（照片里路边就是长草的坡，坡上的树根比路高出好几米），坡顶慢慢变平。
    // 高 12 m、按 7 m 变缓：照片里坡顶线在画面左边缘 0.55、0.1 处 0.60、0.15 处 0.64、0.2 处 0.68，这么高逐点差不到 0.01（原来低了半成）
    let e = (-d - ROAD_HALF - 0.9).max(0.0);
    let left = -0.18 * (-(d + ROAD_HALF + 0.4).powi(2) / 0.3).exp() + 12.0 * (1.0 - (-e / 7.0).exp()) + n * 0.6 * smoothstep(5.0, 16.0, -d) + fbm(x * 0.3 + 2.7, z * 0.3) * 0.45 * smoothstep(0.5, 4.0, e);
    let side = if d >= 0.0 { right } else { left };
    let k = if d >= 0.0 { smoothstep(ROAD_HALF - 0.6, ROAD_HALF + 0.6, d) } else { smoothstep(ROAD_HALF - 0.4, ROAD_HALF + 0.3, -d) };
    // 山往前也慢慢低下去，可路是平的：只有两边离路远的地方跟着低
    let away = smoothstep(0.0, 20.0, d.abs() - ROAD_HALF);
    road + (side - road) * k + fbm(x * 0.6, z * 0.6) * mix_f(0.012, 0.03, k) + fbm(x * 2.3 + 4.1, z * 2.3) * 0.012 + fall(z) * away
}

fn mix_f(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn snorm(n: [f32; 3]) -> [i8; 4] {
    let n = normalize(n);
    [(n[0] * 127.0).round() as i8, (n[1] * 127.0).round() as i8, (n[2] * 127.0).round() as i8, 0]
}

fn unorm(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[derive(Clone, Copy, PartialEq)]
enum Lod {
    Close,
    Near,
    Far,
    Distant,
}

struct Builder {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl Builder {
    #[allow(clippy::too_many_arguments)]
    fn vertex(&mut self, pos: [f32; 3], uv: [f32; 2], n: [f32; 3], kind: u8, ao: f32, reach: f32, crown: f32) -> u32 {
        self.vertices.push(Vertex { pos, uv, normal: snorm(n), extra: [kind * 51, unorm(ao), unorm(reach), unorm(crown)] });
        (self.vertices.len() - 1) as u32
    }

    fn quad(&mut self, a: u32, b: u32, c: u32, d: u32) {
        self.indices.extend_from_slice(&[a, b, c, a, c, d]);
    }

    /// 树干：一圈圈往上，半径按锥度收、根部外张。sides 边形，lean 是整棵树歪的方向（米/米）
    fn trunk(&mut self, height: f32, r0: f32, sides: u32, lean: [f32; 2], bend: f32) {
        let mut rings = vec![0.0, 0.25, 0.6, 1.2, 2.2];
        let mut h = 3.5;
        while h < height - 0.6 {
            rings.push(h);
            h += if sides > 6 { 1.6 } else { 4.0 };
        }
        rings.push(height);
        let circ = std::f32::consts::TAU * r0;
        let mut prev: Option<u32> = None;
        for &h in &rings {
            let t = h / height;
            let r = (r0 * (1.0 - t).powf(0.85) + r0 * 0.55 * (-h / 0.5).exp()).max(0.012);
            // 往一边歪，越往上弯得越多
            let off = [lean[0] * h + bend * t * t * lean[1].signum(), lean[1] * h];
            let first = self.vertices.len() as u32;
            for s in 0..=sides {
                let a = s as f32 / sides as f32 * std::f32::consts::TAU;
                let (sa, ca) = a.sin_cos();
                let pos = [off[0] + ca * r, h, off[1] + sa * r];
                let ao = 0.55 + 0.45 * smoothstep(0.0, 5.0, h);
                self.vertex(pos, [s as f32 / sides as f32 * 2.0, h / (circ * 0.5)], [ca, 0.18 * (1.0 - t), sa], 0, ao, 0.0, t);
            }
            if let Some(p) = prev {
                for s in 0..sides {
                    self.quad(p + s, first + s, first + s + 1, p + s + 1);
                }
            }
            prev = Some(first);
        }
    }

    /// 一张枝条卡片：从 base 沿 dir 长 length，宽 width；roll 是卡片绕枝条转的角度，droop 是梢往下垂多少（长度的比例）。
    /// v 从 v0 到 v1（整张图是 0..1，主轴在 0.5）。hang 为真时卡片竖着挂在枝条下面
    #[allow(clippy::too_many_arguments)]
    fn card(&mut self, base: [f32; 3], dir: [f32; 3], length: f32, width: f32, roll: f32, droop: f32, kind: u8, segments: u32, hang: bool, crown: f32, trunk_axis: [f32; 3]) {
        let d = normalize(dir);
        let flat = normalize([d[0], 0.0, d[2]]);
        // 卡片的横向：水平、垂直于枝条，再绕枝条转 roll
        let side0 = normalize(cross([0.0, 1.0, 0.0], flat));
        let up0 = cross(d, side0);
        let (sr, cr) = roll.sin_cos();
        let side = add(scale(side0, cr), scale(up0, sr));
        let up = cross(d, side);
        let first = self.vertices.len() as u32;
        for k in 0..=segments {
            let f = k as f32 / segments as f32;
            let center = add(add(base, scale(d, length * f)), [0.0, -droop * length * f * f, 0.0]);
            // 树冠的“体积法线”：从树干指出来，偏上一点。卡片自身的法线混进去一半
            let radial = normalize(add([center[0] - trunk_axis[0], 0.0, center[2] - trunk_axis[2]], [0.0, 0.35, 0.0]));
            let n = normalize(add(scale(up, 0.45), scale(radial, 0.75)));
            let ao = 0.45 + 0.55 * f.sqrt();
            // 活枝的竖卡（comb.png）主枝上面还有一层往上翘的小枝：卡片从主枝往上多伸出五分之一（贴图的 v 从 0.3 起）
            let above = if kind == 3 { 0.2 } else { 0.0 };
            let (a, b) = if hang {
                // 竖卡：主轴在上边，往下挂、稍微往外撇
                (add(center, [0.0, width * above, 0.0]), add(add(center, scale([0.0, -1.0, 0.0], width * 0.5)), scale(flat, width * 0.12)))
            } else {
                (add(center, scale(side, -width * 0.5)), add(center, scale(side, width * 0.5)))
            };
            let (v0, v1) = if hang { (0.5 - above, 1.0) } else { (0.0, 1.0) };
            self.vertex(a, [f, v0], n, kind, ao, f, crown);
            self.vertex(b, [f, v1], n, kind, ao, f, crown);
        }
        for k in 0..segments {
            let i = first + k * 2;
            self.quad(i, i + 1, i + 3, i + 2);
        }
    }
}

/// 一种云杉的原型：高 REF_HEIGHT，crown 是树冠起点（树高的比例），reach 是最下面一轮枝条多长（米），edge 为林缘的树（枝条垂到地上），
/// sparse 为稀树冠（轮距加倍、一轮三四根枝、不挂竖卡），flat 为平伸的枝条（0..1，见 Form::Bank）
#[allow(clippy::too_many_arguments)]
fn spruce(seed: u64, crown: f32, reach_max: f32, trunk_k: f32, edge: bool, sparse: bool, flat: f32, lod: Lod) -> Mesh {
    let mut rng = Rng::new(seed);
    let mut b = Builder { vertices: Vec::new(), indices: Vec::new() };
    let h = REF_HEIGHT;
    let r0 = rng.range(0.3, 0.38) * trunk_k;
    // 平伸枝条的那种（左边坡上）树干笔直：它的树冠和树干按不同的比例缩放（Instance::crown），树干一歪枝条就离开树干了。随机数照样取
    let lean = [rng.range(-0.012, 0.012) * (1.0 - flat), rng.range(-0.012, 0.012) * (1.0 - flat)];
    let bend = rng.range(-0.3, 0.3) * (1.0 - flat);
    let near = matches!(lod, Lod::Close | Lod::Near);
    b.trunk(h, r0, if near { 10 } else { 6 }, lean, bend);
    let axis_at = |y: f32| [lean[0] * y + bend * (y / h) * (y / h) * lean[1].signum(), y, lean[1] * y];

    // 枯枝：树冠以下、离地两米以上，又细又长、差不多平伸出去再往下垂成弧，越往上越长，底下挂着一串串细枝（dead.png，竖着挂的卡片）。
    // 密林里的云杉下半截全是这种半枯的枝条，逆光看过去一根根往下弯的长枝和垂下来的细枝织成一张网（照片右边三分之一，光柱是从这张网后面透出来的）
    let base = crown * h;
    if !edge && lod != Lod::Distant {
        let mut y = 2.0;
        let close = lod == Lod::Close;
        let step = if near { 0.22 } else { 0.7 };
        let segs = if close { 3 } else if near { 2 } else { 1 };
        while y < base {
            for i in 0..(if near { 3 } else { 1 }) {
                let az = rng.range(0.0, std::f32::consts::TAU);
                // 差不多平伸（照片里的长枝先往外伸、过了一半才弯下去）；跟前的树枝条长
                let el = rng.range(-0.45, 0.05) * 0.45 + 0.04;
                let len = rng.range(1.2, 3.4) * (0.55 + 0.45 * smoothstep(2.0, base, y)) * if close { 1.35 } else { 1.0 };
                let dir = [az.cos() * el.cos(), el.sin(), az.sin() * el.cos()];
                let start = add(axis_at(y), scale([az.cos(), 0.0, az.sin()], r0 * 0.6));
                let droop = 0.15 + 1.3 * rng.range(0.12, 0.4);
                rng.range(-1.2, 1.2);
                // 跟前以外的近处树只留三分之一（随机数照样取：后面活枝的排布不跟着变，挡太阳的那棵树冠还是原样）。
                // 卡片宽是枝长的四分之三（垂下来的细枝有枝长的三分之一多长）：枯枝的粗细跟着卡片宽，再窄十几米外的枯枝不到一个像素粗，糊进后面的亮雾里看不见
                if close || !near || i == 0 {
                    b.card(start, dir, len, len * 0.75, 0.0, droop, 2, segs, true, 0.0, axis_at(y));
                }
            }
            y += step * rng.range(0.7, 1.3);
        }
    }

    // 活枝：一轮一轮，轮距半米不到；下面的枝长、往下垂，上面的短、往上翘。照片里的树冠很密，逆光看过去只在空当里漏出一点天。
    // 远处的粗模也要密（原来轮距 0.95、1.6 m，一轮四根、三根）：路尽头雾里那几棵大树只剩一根细杆挂几片叶子，像枯死的树；
    // 照片里路尽头两边是一棵棵完整的锥形树影。多 0.3 ms
    let crown_len = h - base;
    let mut y = base;
    let whorl = match lod {
        Lod::Close | Lod::Near => 0.47,
        Lod::Far => 0.75,
        Lod::Distant => 1.25,
    } * if sparse { 1.5 } else { 1.0 };
    while y < h - 0.4 {
        let rel = (y - base) / crown_len;
        let n = match (lod, sparse) {
            (Lod::Close | Lod::Near, false) => rng.range(5.0, 7.0) as u32,
            (Lod::Far, false) => 5,
            (Lod::Distant, false) => 4,
            (_, true) => rng.range(3.0, 4.6) as u32,
        };
        let spin = rng.range(0.0, std::f32::consts::TAU);
        for i in 0..n {
            let az = spin + i as f32 / n as f32 * std::f32::consts::TAU + rng.range(-0.35, 0.35);
            // 一轮里的枝条上下错开大半个轮距（云杉轮与轮之间还长着细枝）：整整齐齐长在一个高度上的话，侧看一层层水平的盘子，像南洋杉。
            // 错开多少按位置算、不取随机数：取了后面的排布全变（挡太阳那棵的树冠也跟着变）
            let yb = (y + whorl * 0.45 * hash2((y * 53.0) as i32, i as i32 * 7 + seed as i32)).clamp(base, h - 0.5);
            let rel = (yb - base) / crown_len;
            // 树冠的轮廓：底下最宽，往上收成尖，林缘的树底部一直到地面都很宽
            let shape = (1.0 - rel).powf(0.85);
            let len = (reach_max * shape * rng.range(0.8, 1.15) + 0.35) * match lod {
                Lod::Close | Lod::Near => 1.0,
                Lod::Far => 1.15,
                Lod::Distant => 1.3,
            };
            // 平伸的（左边坡上那片）：下面的枝条不往下斜那么多。照片里左边的云杉是一层层平伸的枝条、底下挂着一帘帘细枝；
            // 往下斜二十几度再垂下去的话，挂在下面的那帘细枝跟着斜，侧看树冠是一道道往下扫的长条，像湿了的羽毛
            let el = (mix_f(-0.42, -0.16, flat) + mix_f(0.75, 0.5, flat) * rel + rng.range(-0.12, 0.12)).clamp(-0.7, 0.55);
            let dir = [az.cos() * el.cos(), el.sin(), az.sin() * el.cos()];
            let start = add(axis_at(yb), scale([az.cos(), 0.0, az.sin()], 0.05));
            let droop = (0.32 * (1.0 - rel) + 0.04) * rng.range(0.7, 1.3) * (1.0 - 0.45 * flat);
            let segs = if near { 3 } else { 1 };
            let roll = rng.range(-0.45, 0.45);
            b.card(start, dir, len, len * 0.55, roll, droop, 1, segs, false, rel, axis_at(yb));
            // 稀树冠只有平卡
            if sparse {
                continue;
            }
            // 枝条下面挂一排垂枝（comb.png，侧看）：从侧面看过去树冠是一道道参差的垂帘、细碎透光（照片里左边坡上的云杉就是这样），
            // 不挂的话只剩一片片平卡，侧看是一张张光滑的柳叶形刀片。林子里的树下面那几轮光照不足，只剩稀稀拉拉的枝条，不挂
            // （隔一根挂一张省不了多少，树冠反而透亮了）。林缘的树不挂：画面右边缘那棵近树枝叶从上垂到半腰，
            // 挂上就是一整团黑（照片里那里是一张稀疏的垂枝网，后面透着亮雾）。
            // 远处的粗模每根都挂、垂得长：平卡侧看只是一条线，六七十米外的树只剩细杆上几片叶子（照片里路尽头两边是一棵棵完整的锥形树影）
            if near && !edge && rel > 0.12 {
                b.card(add(start, [0.0, -0.05, 0.0]), dir, len * 0.92, len * 0.5, 0.0, droop, 3, segs, true, rel, axis_at(yb));
            } else if lod == Lod::Far {
                // 原来按这个随机数挂一半：照样取，后面的排布不变
                rng.f();
                b.card(add(start, [0.0, -0.05, 0.0]), dir, len, len * 0.8, 0.0, droop, 3, 1, true, rel, axis_at(yb));
            }
        }
        y += whorl * rng.range(0.8, 1.2) * (1.0 - 0.3 * rel);
    }

    // 树冠以下零零星星几根还活着的枝条（见光的林子里，下半截树干上总留着几簇绿的）：照片里大树的树干之间、四到十五米高处
    // 一簇簇被光柱照亮的黄绿枝叶。只有枯枝的话树冠以下全是灰的，像一片死林。
    // 单独一串随机数、加在最后：前面枝条的排布不变（挡太阳那棵的树冠也不变）
    if !edge && lod != Lod::Distant {
        let mut green = Rng::new(seed.wrapping_mul(0x2545_F491) ^ 0x5eed);
        let segs = if near { 3 } else { 1 };
        let mut y = base * 0.3;
        while y < base - 0.5 {
            if green.f() < 0.3 {
                let az = green.range(0.0, std::f32::consts::TAU);
                let el: f32 = green.range(-0.3, 0.1);
                let len = green.range(1.2, 2.6);
                let dir = [az.cos() * el.cos(), el.sin(), az.sin() * el.cos()];
                let start = add(axis_at(y), scale([az.cos(), 0.0, az.sin()], r0 * 0.5));
                let droop = green.range(0.15, 0.35);
                b.card(start, dir, len, len * 0.55, green.range(-0.4, 0.4), droop, 1, segs, false, 0.0, axis_at(y));
                if near {
                    b.card(add(start, [0.0, -0.05, 0.0]), dir, len * 0.92, len * 0.5, 0.0, droop, 3, segs, true, 0.0, axis_at(y));
                }
            }
            y += green.range(0.8, 1.6);
        }
    }
    Mesh { vertices: b.vertices, indices: b.indices }
}

/// 林下植物有几种（under.png 的四格：绿草、蕨、枯草、半黄半绿的草；assets/forest/plants.py 拿 Poly Haven 的真草丛、蕨叶拼的）
const PLANTS: usize = 4;

/// 一丛林下植物的原型：三张交叉的竖卡（宽 1 m、高 1 m，根在原点），贴 under.png 的第 cell 格。实例按宽、高缩放（草丛在贴图里是横着压扁的，宽按它原来的宽高比放）
fn plant(cell: usize) -> Mesh {
    let mut b = Builder { vertices: Vec::new(), indices: Vec::new() };
    let (u0, v0) = ((cell % 2) as f32 * 0.5, (cell / 2) as f32 * 0.5);
    for k in 0..3 {
        let a = k as f32 / 3.0 * std::f32::consts::PI + 0.3;
        let (s, c) = a.sin_cos();
        let first = b.vertices.len() as u32;
        // 卡片的法线是水平的；着色时往上偏（一丛草朝着天的多）
        let n = [-s, 0.0, c];
        for (x, y, u, v) in [(-0.5, 0.0, 0.0, 1.0), (0.5, 0.0, 1.0, 1.0), (0.5, 1.0, 1.0, 0.0), (-0.5, 1.0, 0.0, 0.0)] {
            // 遮蔽：根部暗、梢上亮；w 记高度（梢上透光多）
            b.vertex([c * x, y, s * x], [u0 + u * 0.5, v0 + v * 0.5], n, 4, 0.5 + 0.5 * y, 0.0, y);
        }
        b.quad(first, first + 1, first + 2, first + 3);
    }
    Mesh { vertices: b.vertices, indices: b.indices }
}

/// 林子里一块一块没有树的空当：树冠在这里断开，阳光从缺口里成束地斜插下来（光柱最亮的就是这些）。
/// 靠路的那一带空当稍多一些；多了从路上抬头看全是天（照片里头顶的树冠几乎是连着的）
fn canopy_gap(x: f32, z: f32, d: f32) -> bool {
    let near_road = 0.05 * (1.0 - smoothstep(8.0, 30.0, d));
    fbm(x * 0.055 + 3.1, z * 0.055 + 1.7) < -0.3 + near_road || fbm(x * 0.16 + 7.3, z * 0.16 + 2.9) < -0.5 + near_road
}

/// 相机看不看得见这棵树：方位在最宽的窗口（32:9 左右，水平半视角 60°）之内，加上树冠的宽度与相机漂的距离。
/// 扇形边上的树只为了把影子投进画面里，相机那一遍不用画
fn in_view_of(i: &Instance) -> bool {
    let (x, z) = (i.at[0], i.at[2] + 0.5);
    let r = (x * x + z * z).sqrt();
    x.atan2(z).abs().to_degrees() <= 62.0 + (5.0 / (r - 2.5).max(1.0)).atan().to_degrees()
}

/// 每棵树自己的一串随机数（按位置）：撒点时多丢、少丢几棵，别的树长什么样不跟着变
fn tree_rng(p: [f32; 2]) -> Rng {
    Rng::new(((p[0] * 64.0).round() as i64 as u64).wrapping_mul(0x9E37_79B9) ^ ((p[1] * 64.0).round() as i64 as u64).wrapping_mul(0x85EB_CA77) ^ 0x5bd1)
}

/// 一个抖动网格上撒点，太近的丢掉
#[allow(clippy::too_many_arguments)]
fn scatter(rng: &mut Rng, x0: f32, x1: f32, z0: f32, z1: f32, cell: f32, min_dist: f32, mut keep: impl FnMut(f32, f32) -> bool) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    let cols = ((x1 - x0) / cell).ceil() as i32;
    let rows = ((z1 - z0) / cell).ceil() as i32;
    let mut grid: Vec<Vec<usize>> = vec![Vec::new(); (cols * rows) as usize];
    for j in 0..rows {
        for i in 0..cols {
            let x = x0 + (i as f32 + 0.5 + rng.range(-0.45, 0.45)) * cell;
            let z = z0 + (j as f32 + 0.5 + rng.range(-0.45, 0.45)) * cell;
            if !keep(x, z) {
                continue;
            }
            let near = (-1..=1).flat_map(|dj| (-1..=1).map(move |di| (i + di, j + dj))).filter(|&(a, c)| a >= 0 && c >= 0 && a < cols && c < rows).any(|(a, c)| {
                grid[(c * cols + a) as usize].iter().any(|&k| {
                    let p = out[k];
                    (p[0] - x).powi(2) + (p[1] - z).powi(2) < min_dist * min_dist
                })
            });
            if near {
                continue;
            }
            grid[(j * cols + i) as usize].push(out.len());
            out.push([x, z]);
        }
    }
    out
}

impl Woods {
    pub(crate) fn new(light: bool) -> Self {
        let table = RoadTable::new();
        let interior = INTERIOR_CROWN.len();
        let slope = SLOPE_CROWN.len();
        let edges = EDGE_CROWN.len();
        let kinds = interior + slope + edges + SPARSE_CROWN.len() + BANK_CROWN.len() + UNDER_CROWN.len();
        let mut protos = crown_protos(kinds);
        let mut instances: Vec<Vec<Instance>> = vec![Vec::new(); kinds * 4];
        let mut rng = Rng::new(7);
        // 看得见的扇形（加上太阳那一侧能把影子投进来的树）：右边多留一些
        let visible = |x: f32, z: f32| {
            let az = x.atan2(z).to_degrees();
            let r = (x * x + z * z).sqrt();
            (-68.0..=84.0).contains(&az) && (7.0..=300.0).contains(&r)
        };
        // 手机上树少一半：间距放大
        let spread = if light { 1.45 } else { 1.0 };
        let mut trunks: Vec<[f32; 3]> = Vec::new();
        // girth：横向（树干粗细与枝条长短）相对树高的倍数
        // backlit：挡在太阳前面的那棵，敞亮记成负数（头顶的天光不加成：逆光的剪影是黑的）
        let mut put = |rng: &mut Rng, p: [f32; 2], form: Form, height: f32, girth: f32, backlit: bool| {
            let d = table.lateral(p[0], p[1]);
            let y = height_at(d, p[0], p[1]) - 0.15;
            let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
            let lod = if r < CLOSE_LOD { 0 } else { 1 + usize::from(r > FAR_LOD) + usize::from(r > DISTANT_LOD) };
            let kind = match form {
                Form::Interior => rng.next() as usize % interior,
                Form::Slope => interior + rng.next() as usize % slope,
                Form::Edge => interior + slope + rng.next() as usize % edges,
                Form::Sparse => interior + slope + edges + rng.next() as usize % SPARSE_CROWN.len(),
                Form::Bank => interior + slope + edges + SPARSE_CROWN.len() + rng.next() as usize % BANK_CROWN.len(),
            };
            let s = height / REF_HEIGHT;
            // 头顶和身边敞不敞亮：挨着林道（左边坡上的树还朝着路这条豁口）的看得见一大片天，林子深处的只剩头顶一小块
            let open = if backlit { -1.0 } else { (1.0 - smoothstep(1.5, 16.0, d.abs() - ROAD_HALF)) * if d < 0.0 { 1.0 } else { 0.7 } };
            let (spin, tint) = (rng.range(0.0, std::f32::consts::TAU), rng.range(-1.0, 1.0));
            // 原来这里取过一个种子：照着照片调好的林子是这串随机数排出来的，不取后面的树全变了
            rng.f();
            // 左边坡上那片（Form::Bank）的树冠不跟着树干一起细：细树干的树冠按粗细一起压窄的话，下垂的枝条横着窄了、竖着没变，
            // 侧看全是往下扫的长条（照片里左边那些细高的云杉，树冠还是一层层宽宽地平伸出去）
            let crown = if form == Form::Bank { s * (0.62 + 0.45 * girth) } else { s * girth };
            instances[lod * kinds + kind].push(Instance { at: [p[0], y, p[1], spin], scale: [s * girth, s, tint, open], crown: [crown, 0.0] });
            trunks.push([p[0], p[1], 0.28 * s * girth]);
        };
        // 粗细高矮不一：老树高大粗壮，中等的居多，夹着细高的小树（照片里树干从一拃到一抱粗都有）
        let size = |rng: &mut Rng| {
            let k = rng.f();
            if k < 0.3 {
                (rng.range(31.0, 38.0), rng.range(1.05, 1.3))
            } else if k < 0.72 {
                (rng.range(25.0, 32.0), rng.range(0.8, 1.0))
            } else {
                (rng.range(16.0, 25.0), rng.range(0.42, 0.62))
            }
        };
        let heroes = place_heroes(&table, &mut put);
        let clear_of_heroes = |x: f32, z: f32| heroes.iter().all(|h| (h[0] - x).powi(2) + (h[1] - z).powi(2) > 2.6 * 2.6);
        // 远处的林子稀一点：看不清，影子图之外也不挡光，省下的都给近处。朝太阳那一条留四成左右，都是稀树冠：
        // 整条砍光的话从路上看过去太阳周围是一大片天（照片里是透光的树冠）；留多了脚下的路面被远处树冠的软影盖满，看不出树干的斜影
        let thin_out = |x: f32, z: f32| {
            let h = hash2((x * 7.0) as i32, (z * 7.0) as i32);
            (x * x + z * z < 95.0 * 95.0 || h > -0.2) && (!sun_lane(x, z) || fbm(x * 0.3 + 11.0, z * 0.3 + 5.0) > -0.2)
        };
        // 从相机看向太阳的那条线附近不长别的树：只留挡太阳的那一棵（太阳从它的枝叶缝里透出来），不然前面几棵小树的树冠把太阳整个盖住
        let (ss, sc) = SUN_AZIMUTH.to_radians().sin_cos();
        let sun_window = |x: f32, z: f32| {
            let (rx, rz) = (x, z + 0.5);
            let along = rx * ss + rz * sc;
            (12.0..30.0).contains(&along) && (rx * sc - rz * ss).abs() < 1.3
        };
        scatter_right_forest(&mut rng, &table, spread, &visible, &clear_of_heroes, &thin_out, &sun_window, &size, &mut put);
        scatter_left_bank(&table, spread, &visible, &thin_out, &size, &mut put);
        scatter_under_trees(&table, spread, &sun_window, &mut instances, &mut trunks, interior, slope, edges, kinds);
        scatter_young_trees(&table, spread, &visible, &mut instances, &trunks, interior, slope, edges, kinds);
        let flora = scatter_undergrowth(&table, spread);
        let mut casts = vec![true; protos.len()];
        for (cell, list) in flora.into_iter().enumerate() {
            protos.push(plant(cell));
            instances.push(list);
            casts.push(false);
        }

        // 相机看得见的排前面，各自由近及远地画：前面的树先写进深度，后面被挡住的片元在着色之前就被丢掉
        let mut in_view = Vec::with_capacity(instances.len());
        for list in &mut instances {
            list.sort_by(|a, b| in_view_of(b).cmp(&in_view_of(a)).then((a.at[0] * a.at[0] + a.at[2] * a.at[2]).total_cmp(&(b.at[0] * b.at[0] + b.at[2] * b.at[2]))));
            in_view.push(list.iter().filter(|i| in_view_of(i)).count());
        }
        let (ground, ground_indices) = terrain(&table, &trunks);
        Self { protos, instances, in_view, casts, ground, ground_indices }
    }
}

/// 把每一种树冠、每一级细节的原型网格建出来（按 lod 外层、树冠种类内层的顺序）
fn crown_protos(kinds: usize) -> Vec<Mesh> {
    let mut protos = Vec::with_capacity(kinds * 4);
    for lod in [Lod::Close, Lod::Near, Lod::Far, Lod::Distant] {
        for (i, &c) in INTERIOR_CROWN.iter().enumerate() {
            protos.push(spruce(100 + i as u64, c, 3.5, 1.0, false, false, 0.0, lod));
        }
        for (i, &c) in SLOPE_CROWN.iter().enumerate() {
            protos.push(spruce(300 + i as u64, c, 2.7, 1.0, false, false, 0.0, lod));
        }
        for (i, &c) in EDGE_CROWN.iter().enumerate() {
            protos.push(spruce(200 + i as u64, c, 3.1, 1.0, true, false, 0.0, lod));
        }
        for (i, &c) in SPARSE_CROWN.iter().enumerate() {
            protos.push(spruce(400 + i as u64, c, 2.7, 1.0, false, true, 0.0, lod));
        }
        for (i, &c) in BANK_CROWN.iter().enumerate() {
            protos.push(spruce(500 + i as u64, c, 3.1, 0.75, false, false, 1.0, lod));
        }
        for (i, &c) in UNDER_CROWN.iter().enumerate() {
            protos.push(spruce(600 + i as u64, c, 2.6, 0.7, false, true, 0.0, lod));
        }
    }
    protos
}

/// 照着照片摆的几棵、路边的几棵和挡太阳的那棵：太靠路的往外挪到坡顶外面，返回它们的位置
fn place_heroes(table: &RoadTable, put: &mut impl FnMut(&mut Rng, [f32; 2], Form, f32, f32, bool)) -> Vec<[f32; 2]> {
    // 照着照片摆的几棵：太靠路的往外挪到坡顶外面
    let mut heroes: Vec<[f32; 2]> = Vec::new();
    let roadside = ROADSIDE.iter().map(|&(z, lat, h, girth, form)| {
        let (xc, heading) = table.at(z);
        ([xc + lat / heading.cos(), z], h, girth, form)
    });
    let (sa, ca) = SUN_AZIMUTH.to_radians().sin_cos();
    let sun_tree = ([SUN_TREE * sa, SUN_TREE * ca], 33.0, 0.95, Form::Slope);
    let photo = HEROES.iter().map(|&(x, z, h, girth, form)| ([x, z], h, girth, form));
    // 摆好的这几棵用自己的一串随机数：加一棵、减一棵，后面撒的林子不跟着全变
    let mut hero_rng = Rng::new(11);
    for (mut p, h, girth, form) in photo.chain(roadside) {
        // 落在路上、路肩上的挪到近的那一边
        let lat = table.lateral(p[0], p[1]);
        let (right, left) = (verge(p[1]) + 0.5, -(ROAD_HALF + 2.5));
        if lat < right && lat > left {
            let to = if lat > (right + left) * 0.5 { right } else { left };
            p[0] += (to - lat) / table.at(p[1]).1.cos();
        }
        put(&mut hero_rng, p, form, h, girth, false);
        heroes.push(p);
    }
    // 路和太阳之间一排疏疏的树干（垂直于阳光排开，前后错开）：阳光斜着穿过来，路上是一道道平行的斜影（照片里路面最显眼的就是这些）
    let (ss, sc) = SUN_AZIMUTH.to_radians().sin_cos();
    for k in -5..=3 {
        let step = k as f32 * 3.4 + hero_rng.range(-0.8, 0.8);
        let back = hero_rng.range(-3.0, 3.0);
        let p = [6.0 + sc * step + ss * back, 22.0 - ss * step + sc * back];
        let lat = table.lateral(p[0], p[1]);
        if lat < verge(p[1]) + 0.5 || heroes.iter().any(|h| (h[0] - p[0]).powi(2) + (h[1] - p[1]).powi(2) < 2.4 * 2.4) {
            continue;
        }
        let h = hero_rng.range(25.0, 34.0);
        let girth = hero_rng.range(0.4, 0.85);
        put(&mut hero_rng, p, Form::Interior, h, girth, false);
        heroes.push(p);
    }
    // 挡太阳的那棵：太阳从枝叶缝里透出来
    let (p, h, girth, form) = sun_tree;
    put(&mut hero_rng, p, form, h, girth, true);
    heroes.push(p);
    heroes
}

/// 右边的密林：坡顶外面开始，撒点，挑每棵树的形状和大小，放进去
#[allow(clippy::too_many_arguments)]
fn scatter_right_forest(
    rng: &mut Rng,
    table: &RoadTable,
    spread: f32,
    visible: &impl Fn(f32, f32) -> bool,
    clear_of_heroes: &impl Fn(f32, f32) -> bool,
    thin_out: &impl Fn(f32, f32) -> bool,
    sun_window: &impl Fn(f32, f32) -> bool,
    size: &impl Fn(&mut Rng) -> (f32, f32),
    put: &mut impl FnMut(&mut Rng, [f32; 2], Form, f32, f32, bool),
) {
    // 右边的密林：坡顶外面开始。林道往左去，远处路右边的林子在 x 很负的地方，撒点的范围要把它们都包进来（不然路尽头右边空出一大片天）
    for p in scatter(rng, -150.0, 260.0, -12.0, 300.0, 3.5 * spread, 2.4 * spread, |x, z| {
        let d = table.lateral(x, z);
        visible(x, z) && d > verge(z) + 0.8 && !canopy_gap(x, z, d) && clear_of_heroes(x, z) && thin_out(x, z) && !sun_window(x, z)
    }) {
        let lane = sun_lane(p[0], p[1]);
        let mut rng = tree_rng(p);
        let (h, girth) = size(&mut rng);
        // 路边的树树冠都高：下面一段只有树干，光才能从树干之间斜穿过林道
        let edge = table.lateral(p[0], p[1]) > 30.0 && rng.f() < 0.06;
        // 朝太阳那一条只有一半是稀树冠：右边的林子在下坡上、树冠又高，阳光本来就容易钻到路上；全是稀树冠的话脚下整片路面都是亮的，
        // 只有几道细细的树干影子（照片里路面大半在影子里，亮的是几道斜带）。挑哪一半按位置算，不取随机数
        let lane = lane && hash2((p[0] * 3.0) as i32, (p[1] * 3.0) as i32) > 0.0;
        // 路尽头贴着路边的那几排：顺着林道看过去它们在雾里是一棵棵完整的锥形树影（照片里路尽头右边那一片），树冠高的话只是一根根细杆顶着一小撮
        let end = table.lateral(p[0], p[1]) < verge(p[1]) + 10.0 && p[0] * p[0] + p[1] * p[1] > 50.0 * 50.0;
        let form = if lane { Form::Sparse } else if edge { Form::Edge } else if end { Form::Slope } else { Form::Interior };
        put(&mut rng, p, form, if edge { h * 0.85 } else { h }, girth, false);
    }
}

/// 左边：坡上一片密林，树冠从半腰开始（下半截的树干在雾里一根根看得见），零星几棵林缘的枝叶垂到地上
#[allow(clippy::too_many_arguments)]
fn scatter_left_bank(
    table: &RoadTable,
    spread: f32,
    visible: &impl Fn(f32, f32) -> bool,
    thin_out: &impl Fn(f32, f32) -> bool,
    size: &impl Fn(&mut Rng) -> (f32, f32),
    put: &mut impl FnMut(&mut Rng, [f32; 2], Form, f32, f32, bool),
) {
    // 左边：坡上一片密林，树冠从半腰开始（下半截的树干在雾里一根根看得见），零星几棵林缘的枝叶垂到地上。
    // 撒点 2.7 m（原来 3.8、3.2 m）：照片里坡顶那条亮雾里站着十几二十根细树干，一根比一根淡，疏了只有五六根，雾是空的一团、像一股烟
    let mut rng = Rng::new(8);
    for p in scatter(&mut rng, -260.0, 10.0, -12.0, 300.0, 2.7 * spread, 2.1 * spread, |x, z| {
        let d = table.lateral(x, z);
        // 左边离相机太近的不要：一棵大树会把整个左上角盖住，林缘那一排要从远一点开始、往里退
        visible(x, z) && d < -(ROAD_HALF + 2.5) && x * x + z * z > 20.0 * 20.0 && thin_out(x, z)
    }) {
        let d = -table.lateral(p[0], p[1]);
        let mut rng = tree_rng(p);
        let (h, girth) = size(&mut rng);
        // 坡上的树干细：照片里左边是一根根细高的树干，后面透出亮的雾，不是几根粗树干挡成一堵墙
        let girth = girth * 0.96;
        let edge = d < ROAD_HALF + 10.0 && rng.f() < 0.04;
        // 路尽头左边贴着路的那几棵是林缘的样子：枝叶一直垂到坡上（照片里路尽头左边那棵被太阳照亮的锥形云杉）。
        // 只挑三成（按位置）：一整排都是的话路尽头左边是一堵垂到地的树墙，雾罩上去是一团翻滚的烟，看不见后面一根根树干
        let end = d < ROAD_HALF + 12.0 && p[0] * p[0] + p[1] * p[1] > 45.0 * 45.0 && hash2((p[0] * 5.0) as i32, (p[1] * 5.0) as i32) > 0.4;
        let form = if edge || end { Form::Edge } else { Form::Bank };
        // 路尽头那几棵是成材的大树（照片里是一棵完整的锥形云杉），撒到细小树那一档的话只是一根细杆
        let girth = if end { girth.max(0.85) } else { girth };
        put(&mut rng, p, form, if edge { h * 0.8 } else if end { h * 0.9 } else { h }, girth, false);
    }
}

/// 林下的小树：右边土坎外面、画面中间到右边二十到六十米远，大树的树干之间，长在下坡上，不挡太阳
#[allow(clippy::too_many_arguments)]
fn scatter_under_trees(
    table: &RoadTable,
    spread: f32,
    sun_window: &impl Fn(f32, f32) -> bool,
    instances: &mut Vec<Vec<Instance>>,
    trunks: &mut Vec<[f32; 3]>,
    interior: usize,
    slope: usize,
    edges: usize,
    kinds: usize,
) {
    // 林下的小树：右边土坎外面、画面中间到右边（相机前方偏左十几度到偏右三十度）二十到六十米远，大树的树干之间。
    // 照片里树干之间四到十五米高处有一簇簇被光柱照亮的枝叶；长在下坡上，树梢都低于太阳的仰角，挡不着太阳
    let mut under = Rng::new(41);
    for p in scatter(&mut under, -40.0, 50.0, 10.0, 70.0, 4.0 * spread, 3.0 * spread, |x, z| {
        let r = (x * x + z * z).sqrt();
        let d = table.lateral(x, z);
        (-18.0..=32.0).contains(&x.atan2(z).to_degrees()) && (18.0..62.0).contains(&r) && d > verge(z) + 1.2 && !sun_window(x, z)
    }) {
        if under.f() >= 0.85 || trunks.iter().any(|t| (t[0] - p[0]).powi(2) + (t[1] - p[1]).powi(2) < (t[2] + 1.2).powi(2)) {
            continue;
        }
        // 照着 put 摆（put 借着 trunks，这里还要查它）
        let mut rng = tree_rng(p);
        let h = rng.range(10.0, 18.0);
        let girth = rng.range(0.9, 1.2);
        let d = table.lateral(p[0], p[1]);
        let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
        let lod = if r < CLOSE_LOD { 0 } else { 1 + usize::from(r > FAR_LOD) + usize::from(r > DISTANT_LOD) };
        let kind = interior + slope + edges + SPARSE_CROWN.len() + BANK_CROWN.len() + rng.next() as usize % UNDER_CROWN.len();
        let s = h / REF_HEIGHT;
        let open = (1.0 - smoothstep(1.5, 16.0, d - ROAD_HALF)) * 0.7;
        instances[lod * kinds + kind].push(Instance { at: [p[0], height_at(d, p[0], p[1]) - 0.15, p[1], rng.range(0.0, std::f32::consts::TAU)], scale: [s * girth, s, rng.range(-1.0, 1.0), open], crown: [s * girth, 0.0] });
        trunks.push([p[0], p[1], 0.28 * s * girth]);
    }
}

/// 小云杉：右边平台的边上、边外的坡上、左边坡上，一两米到四米高，枝叶一直垂到地上
#[allow(clippy::too_many_arguments)]
fn scatter_young_trees(
    table: &RoadTable,
    spread: f32,
    visible: &impl Fn(f32, f32) -> bool,
    instances: &mut Vec<Vec<Instance>>,
    trunks: &[[f32; 3]],
    interior: usize,
    slope: usize,
    edges: usize,
    kinds: usize,
) {
    // 小云杉：右边平台的边上、边外的坡上、左边坡上，一两米到四米高，枝叶一直垂到地上（照片里那排大树脚下、树干之间有一棵棵小云杉，
    // 光柱照到的地方是一团亮的绿）。用远处的粗模：这么小的树细模一棵几千个三角形，看不出差别
    let mut young = Rng::new(23);
    let edge_kinds = interior + slope;
    for p in scatter(&mut young, -140.0, 40.0, 0.0, 90.0, 4.2 * spread, 2.6 * spread, |x, z| visible(x, z) && x * x + z * z < 85.0 * 85.0) {
        let d = table.lateral(p[0], p[1]);
        let edge = d - verge(p[1]);
        let keep = if d > 0.0 {
            if (0.3..3.5).contains(&edge) { 0.5 } else if (3.5..16.0).contains(&edge) { 0.3 } else { 0.0 }
        } else if (1.5..20.0).contains(&(-d - ROAD_HALF)) {
            0.16
        } else {
            0.0
        };
        if young.f() >= keep || trunks.iter().any(|t| (t[0] - p[0]).powi(2) + (t[1] - p[1]).powi(2) < (t[2] + 1.2).powi(2)) {
            continue;
        }
        let h = young.range(1.3, 4.4);
        let s = h / REF_HEIGHT;
        let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
        let lod = if r > DISTANT_LOD { 3 } else { 2 };
        let kind = edge_kinds + young.next() as usize % edges;
        let y = height_at(d, p[0], p[1]) - 0.1;
        let open = if d < 0.0 { 0.9 } else { 0.4 };
        let wide = s * young.range(2.0, 2.7);
        instances[lod * kinds + kind].push(Instance { at: [p[0], y, p[1], young.range(0.0, std::f32::consts::TAU)], scale: [wide, s, young.range(-1.0, 1.0), open], crown: [wide, 0.0] });
    }
}

/// 林下植物：右边平台的边上一溜草、蕨，左边坡脚的沟里一排草，坡上一丛挨一丛，返回每一种植物的实例
fn scatter_undergrowth(table: &RoadTable, spread: f32) -> Vec<Vec<Instance>> {
    // 林下植物：右边平台的边上一溜草、蕨（边外的坡上也零零星星长一些），左边坡脚的沟里一排草，坡上一丛挨一丛。
    // 照片里右边那排树脚下是一丛丛草和小灌木，逆光时透出亮的黄绿；左边整面坡都是一丛丛的草（绿的、枯黄的夹着），
    // 被光斑照到的那几块是亮的黄绿和橙黄，坡面是一个个草丛鼓起来的，不是一张平的草皮
    let mut flora: Vec<Vec<Instance>> = vec![Vec::new(); PLANTS];
    let mut grow = Rng::new(31);
    // 绿草、蕨、枯草、半黄半绿的草：高（米）的范围、宽是高的几倍（草丛按贴图原来的宽高比，见 plants.py）
    const SIZE: [(f32, f32, f32); PLANTS] = [(0.3, 0.58, 2.04), (0.45, 0.85, 1.0), (0.28, 0.55, 2.04), (0.4, 0.75, 1.44)];
    for p in scatter(&mut grow, -140.0, 40.0, -2.0, 80.0, 0.55 * spread, 0.3 * spread, |x, z| {
        let r2 = x * x + z * z;
        (-68.0..=70.0).contains(&x.atan2(z).to_degrees()) && r2 > 9.0 && r2 < 78.0 * 78.0
    }) {
        let (x, z) = (p[0], p[1]);
        let d = table.lateral(x, z);
        let edge = d - verge(z);
        let e = -d - ROAD_HALF;
        // 长在哪儿、各种的比例（绿草、蕨、枯草、半黄半绿的草）
        let foot = bank_foot(z);
        let (keep, mix, open) = if d > 0.0 {
            if d > foot - 0.3 && edge < 3.0 {
                (smoothstep(foot - 0.3, foot + 0.5, d) * (1.0 - smoothstep(1.8, 3.0, edge)), [0.4, 0.3, 0.2, 0.1], 0.5)
            } else if (3.0..14.0).contains(&edge) {
                (0.3, [0.1, 0.5, 0.4, 0.0], 0.3)
            } else {
                (0.0, [0.0; PLANTS], 0.0)
            }
        } else if (0.4..2.8).contains(&e) {
            (0.75, [0.45, 0.1, 0.2, 0.25], 0.9)
        } else if (2.8..22.0).contains(&e) {
            // 坡上一丛挨一丛（原来三成多、一丛一尺宽，坡面还是一张平的草皮；照片里整面坡是草丛鼓起来的）
            (0.85 * (1.0 - smoothstep(15.0, 22.0, e)), [0.38, 0.06, 0.32, 0.24], 0.9)
        } else {
            (0.0, [0.0; PLANTS], 0.0)
        };
        // 一片一片地长：有的地方密、有的地方是空的
        let patch = (0.55 + 0.9 * fbm(x * 0.35 + 4.0, z * 0.35 + 9.0)).clamp(0.0, 1.0);
        // 右边跟前（岔口那一段）坎矮，树脚下多半是光秃的土，草稀
        let near = if d > 0.0 { 0.35 + 0.65 * smoothstep(10.0, 18.0, z) } else { 1.0 };
        if grow.f() >= keep * patch * near {
            continue;
        }
        let pick = grow.f();
        let mut acc = 0.0;
        let mut cell = PLANTS - 1;
        for (k, &w) in mix.iter().enumerate() {
            acc += w;
            if pick < acc {
                cell = k;
                break;
            }
        }
        let (lo, hi, aspect) = SIZE[cell];
        // 右边边外坡上的长得高一些（光照得到的林缘），从边上露出个头；左边朝阳的坡上草也高
        let height = grow.range(lo, hi) * if d > 0.0 { 1.0 + 0.5 * smoothstep(-1.0, 3.0, edge) } else { 1.2 };
        let width = height * aspect;
        // 坡上：卡片两头有一头悬空，按四周最低的地面放
        let r = width * 0.35;
        let y = [(r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r), (0.0, 0.0)].iter().map(|&(ox, oz)| height_at(table.lateral(x + ox, z + oz), x + ox, z + oz)).fold(f32::MAX, f32::min);
        flora[cell].push(Instance { at: [x, y - 0.03, z, grow.range(0.0, std::f32::consts::TAU)], scale: [width, height, grow.range(-1.0, 1.0), open], crown: [width, 0.0] });
    }
    flora
}

/// 左边的坡（height_at 里 12·(1 − e^(−e/7)) 那一项）从坡脚往上走 e 米（水平），坡面上的弧长比 e 多多少（米）
fn bank_stretch(e: f32) -> f32 {
    const STEP: f32 = 0.05;
    let (mut s, mut x) = (0.0, 0.0);
    while x < e {
        let h = STEP.min(e - x);
        let slope = 12.0 / 7.0 * (-(x + h * 0.5) / 7.0).exp();
        s += h * ((1.0 + slope * slope).sqrt() - 1.0);
        x += h;
    }
    s
}

/// 地形：疏密不等的网格，脚下密、远处疏
fn terrain(table: &RoadTable, trunks: &[[f32; 3]]) -> (Vec<Ground>, Vec<u32>) {
    const N: usize = 320;
    let xs: Vec<f32> = (0..=N).map(|i| {
        let v = i as f32 / N as f32 * 2.0 - 1.0;
        175.0 * v.signum() * v.abs().powf(1.8)
    }).collect();
    let zs: Vec<f32> = (0..=N).map(|j| -30.0 + 360.0 * (j as f32 / N as f32).powf(2.2)).collect();
    // 树干附近的遮蔽：按格子找近处的树
    const CELL: f32 = 6.0;
    let mut grid: std::collections::HashMap<(i32, i32), Vec<[f32; 3]>> = std::collections::HashMap::new();
    for t in trunks {
        grid.entry(((t[0] / CELL).floor() as i32, (t[1] / CELL).floor() as i32)).or_default().push(*t);
    }
    let occlusion = |x: f32, z: f32| {
        let (cx, cz) = ((x / CELL).floor() as i32, (z / CELL).floor() as i32);
        let mut k = 1.0_f32;
        for dz in -1..=1 {
            for dx in -1..=1 {
                if let Some(list) = grid.get(&(cx + dx, cz + dz)) {
                    for t in list {
                        let d2 = ((t[0] - x).powi(2) + (t[1] - z).powi(2)).sqrt() - t[2];
                        k *= 1.0 - 0.55 * (-(d2.max(0.0) / 1.1).powi(2)).exp();
                    }
                }
            }
        }
        k
    };
    let h = |x: f32, z: f32| height_at(table.lateral(x, z), x, z);
    let mut vertices = Vec::with_capacity((N + 1) * (N + 1));
    for &z in &zs {
        for &x in &xs {
            let d = table.lateral(x, z);
            let y = height_at(d, x, z);
            let e = 0.15;
            let n = normalize([h(x - e, z) - h(x + e, z), 2.0 * e, h(x, z - e) - h(x, z + e)]);
            let edge_noise = fbm(x * 0.35, z * 0.35) * 0.45;
            // 右边的平台跟路面一样铺着碎石，到土坎脚下为止：坎上是草、落叶和林下的土（照片里那排树脚下是暗的草和落叶，
            // 碎石铺到树根的话那一片是亮的，看上去整片碎石往上坡去）
            let reach = if d > 0.0 { bank_foot(z) } else { ROAD_HALF };
            let road = 1.0 - smoothstep(reach - 0.5, reach + 0.35, d.abs() + edge_noise);
            let grass = if d < 0.0 {
                smoothstep(ROAD_HALF, ROAD_HALF + 1.8, -d) * (1.0 - smoothstep(16.0, 26.0, -d))
            } else {
                let edge = d - verge(z);
                smoothstep(bank_foot(z) - 0.4, bank_foot(z) + 0.4, d + edge_noise) * (1.0 - smoothstep(2.5, 6.0, edge)) * 0.85
            };
            let grass = grass * (1.0 - road) * (0.75 + 0.25 * fbm(x * 0.2, z * 0.2));
            let floor = (1.0 - road - grass).max(0.0);
            // 林道两边是高高的树，头顶只露出一条天：影子里的路面很暗（照片里树干的斜影几乎是黑的）；左边朝阳的山坡敞亮一些
            // 右边那溜草在大树底下：没有左边朝阳的坡敞亮
            let open = 0.2 + 0.2 * road + if d < 0.0 { 0.65 } else { 0.2 } * grass;
            let ao = occlusion(x, z) * open;
            // 往坡上（离开林道、朝左）的水平方向
            let heading = table.at(z).1;
            let stretch = bank_stretch((-d - ROAD_HALF - 0.9).max(0.0));
            let slide = [-heading.cos() * stretch, heading.sin() * stretch];
            vertices.push(Ground { pos: [x, y, z], normal: snorm(n), weights: [unorm(road), unorm(grass), unorm(floor), unorm(ao)], slide });
        }
    }
    let mut indices = Vec::with_capacity(N * N * 6);
    let row = (N + 1) as u32;
    for j in 0..N as u32 {
        for i in 0..N as u32 {
            let a = j * row + i;
            indices.extend_from_slice(&[a, a + row, a + row + 1, a, a + row + 1, a + 1]);
        }
    }
    (vertices, indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn road_table_matches_the_integral() {
        let t = RoadTable::new();
        for z in [-20.0, 0.0, 13.3, 60.0, 140.0] {
            let (a, ha) = road(z);
            let (b, hb) = t.at(z);
            assert!((a - b).abs() < 0.02 && (ha - hb).abs() < 1e-3, "{z}: {a} {b}");
        }
    }

    #[test]
    fn a_crown_stands_in_front_of_the_sun() {
        // 太阳从这棵树的枝叶缝里透出来：没有它太阳整个露出来，画面右边三分之一都是白的
        let w = Woods::new(false);
        let (s, c) = SUN_AZIMUTH.to_radians().sin_cos();
        let on_line = w.instances.iter().flatten().any(|i| (i.at[0] * c - i.at[2] * s).abs() < 0.5 && (25.0..40.0).contains(&(i.at[0] * s + i.at[2] * c)));
        assert!(on_line);
    }

    #[test]
    fn woods_have_trees_on_both_sides_and_none_on_the_road() {
        let w = Woods::new(false);
        let table = RoadTable::new();
        // 树离路边至少一米；林下植物（不投影子的）只要不长在路上
        let all: Vec<Instance> = w.instances.iter().zip(&w.casts).filter(|(_, &c)| c).flat_map(|(l, _)| l.iter().copied()).collect();
        assert!(all.len() > 500, "{}", all.len());
        assert!(all.iter().all(|i| table.lateral(i.at[0], i.at[2]).abs() > ROAD_HALF + 1.0));
        let plants: Vec<Instance> = w.instances.iter().zip(&w.casts).filter(|(_, &c)| !c).flat_map(|(l, _)| l.iter().copied()).collect();
        assert!(plants.len() > 300, "{}", plants.len());
        assert!(plants.iter().all(|i| table.lateral(i.at[0], i.at[2]).abs() > ROAD_HALF));
        assert!(all.iter().any(|i| table.lateral(i.at[0], i.at[2]) > 0.0));
        assert!(all.iter().any(|i| table.lateral(i.at[0], i.at[2]) < 0.0));
        for m in &w.protos {
            assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()));
        }
        // 相机看得见的排在前面
        for (list, &seen) in w.instances.iter().zip(&w.in_view) {
            assert!(list[..seen].iter().all(in_view_of) && !list[seen..].iter().any(in_view_of));
        }
    }
}

#[cfg(test)]
mod dump {
    use super::*;

    /// 调试用：把树的位置打出来，对照片摆树时用（cargo test -p silky_sky dump_trees -- --ignored --nocapture）
    #[test]
    #[ignore]
    fn dump_trees() {
        let w = Woods::new(false);
        let n = INTERIOR_CROWN.len() + SLOPE_CROWN.len() + EDGE_CROWN.len() + SPARSE_CROWN.len() + BANK_CROWN.len() + UNDER_CROWN.len();
        for (k, list) in w.instances.iter().enumerate() {
            let kind = k % n;
            for i in list {
                println!("T {:.2} {:.2} {:.2} {:.3} {:.3} {}", i.at[0], i.at[1], i.at[2], i.scale[0], i.scale[1], kind);
            }
        }
    }
}
