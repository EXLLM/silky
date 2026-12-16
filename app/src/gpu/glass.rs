//! 玻璃（glass.wgsl）：画到它时，渲染器把此前画在它底下的那一块拷出来（背景拷贝），着色器把它当作玻璃后面的景物。
//! - 液态玻璃：纯透明，不着色，只按玻璃的形状、折射率、色散、厚度、倒角折射出来，再加上反射（高光）、投影与光路（焦散）。
//!   磨砂（frost）大于 0 时先把拷贝模糊一遍（gauss.rs）；焦散大于 0 时先把主光源穿过玻璃的照度算进一张小的光照图（见 LightMaps），
//!   形状与参数不变就一直用它；淡入淡出时不与背景叠两层，而是厚度、高光、投影一起按不透明度长出来（glass.wgsl 的“显现”）；
//! - 毛玻璃：拷贝模糊之后透出来，提饱和度、盖一层着色，倒角与高光同液态玻璃，没有折射、没有色散（阿贝数、厚度不起作用）。
//!
//! 一次绘制里可以有几块玻璃（最多 MAX_SHAPES），按光滑并集融在一起，挨近时像水滴一样连起来。
//! 绘制范围要比玻璃本身大一圈（投影与倒角处的折射要用到玻璃外面的画面），见 [`GLASS_MARGIN`]

use std::sync::{Arc, Mutex, PoisonError};

use silky_flat::renderer::{on_idle_trim, same_kind, BackdropContext, BindCache, CustomDraw, DrawContext, PrepareContext};
use silky_flat::{wgpu, Px, Rect};
use silky_shader::{join, wgsl, Hot, Wgsl};

use super::{fluid, gauss};
use crate::data::store::{Crystal, GlassSettings, GlassTune, Material};

/// 一次绘制最多几块玻璃（与 glass.wgsl 的数组长度一致）
pub(crate) const MAX_SHAPES: usize = 8;
/// 绘制范围比玻璃大出的一圈（逻辑像素）：投影伸出约 30px，倒角处的折射要用到玻璃外面的画面（再远的在 glass.wgsl 里镜像折回）
pub(crate) const GLASS_MARGIN: f32 = 40.0;

/// 一块玻璃（逻辑像素，窗口坐标）
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GlassShape {
    pub(crate) bounds: Rect<Px>,
    pub(crate) radius: f32,
    /// 倒角宽度的倍数
    pub(crate) bevel: f32,
    /// 承载文字，0..1：毛玻璃按透出的明暗加深着色，液态玻璃按字的颜色在看不清的地方局部压光（见 GlassDraw::ink）
    pub(crate) legible: f32,
    /// 0 为实心的块；大于 0 时只剩沿轮廓一圈，宽度（逻辑像素）即此值（输入框的边框）
    pub(crate) ring: f32,
}

impl GlassShape {
    pub(crate) fn new(bounds: Rect<Px>, radius: f32) -> Self {
        Self { bounds, radius, bevel: 1.0, legible: 0.0, ring: 0.0 }
    }

    pub(crate) fn bevel(self, k: f32) -> Self {
        Self { bevel: k, ..self }
    }

    pub(crate) fn legible(self, k: f32) -> Self {
        Self { legible: k, ..self }
    }

    pub(crate) fn ring(self, width: f32) -> Self {
        Self { ring: width, ..self }
    }
}

/// 一块玻璃的一条横切片（逻辑像素，窗口坐标）：只画 top..bottom 这一段，整块形状平移 dx 再乘不透明度 alpha。
/// 相邻的切片拼起来就是那一块玻璃，切开的地方没有边
#[derive(Clone, Copy)]
pub(crate) struct GlassSlice {
    pub(crate) top: f32,
    pub(crate) bottom: f32,
    pub(crate) dx: f32,
    pub(crate) alpha: f32,
}

/// 一块玻璃此刻的切片：参数为画出这一帧之后过了多久（秒，见 PrimitiveInfo::elapsed）
pub(crate) type Slices = Arc<dyn Fn(f64) -> Vec<GlassSlice> + Send + Sync>;

/// 与 glass.wgsl 的 Glass 一致
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    area: [f32; 4],
    viewport: [f32; 2],
    scale: f32,
    count: f32,
    region: [f32; 4],
    uv: [f32; 4],
    optics: [f32; 4],
    look: [f32; 4],
    mode: [f32; 4],
    tint: [f32; 4],
    frost: [f32; 4],
    unveil: [f32; 4],
    fluid: [f32; 4],
    fluid_look: [f32; 4],
    ink: [f32; 4],
    light: [f32; 4],
    lmap: [f32; 4],
    pol_map: [f32; 4],
    pol_sky: [f32; 4],
    rects: [[f32; 4]; MAX_SHAPES],
    shapes: [[f32; 4]; MAX_SHAPES],
}

/// 水面的涟漪折射：斜率乘上它是法线偏开多少（液态玻璃；毛玻璃按 FROST_RIPPLE 打折）
const RIPPLE_TILT: f32 = 3.2;
const FROST_RIPPLE: f32 = 0.45;
/// 焦散：曲率（格 / 格²）每 1 让亮度变多少
const CAUSTIC: f32 = 0.55;
/// 液态玻璃上的字：易读性拉满时要保证的对比度比 1 多出多少（1 + 3.5 = 4.5:1，WCAG 正文的 AA）
const CLARITY_CONTRAST: f32 = 3.5;

/// 色散的光谱表有几格（glass.wgsl 的 Spectrum）：折射率位置 0..1 按 1/64 一格，连两头
const SPECTRUM_LEN: usize = 65;

/// 光照图一个纹素多少逻辑像素：照度被半影（约 3 个逻辑像素）抹平，两个像素一格双线性插值回去看不出来
const LIGHT_TEXEL: f32 = 2.0;
/// 光照图一边最多几个纹素（再大的玻璃就把纹素放大）
const LIGHT_MAX: f32 = 1024.0;
/// 留几张光照图：一屏的对话框、输入框、抽屉各一张，淡入淡出的那几帧每帧一张新的
const LIGHT_MAPS: usize = 24;
/// 多少帧没用到的光照图放掉
const LIGHT_STALE: u64 = 600;

/// 色散按光谱积分（glass.wgsl 的 refracted）：400–700nm 上 CIE 1931 配色函数换到线性 sRGB，按折射率在两端之间的位置
/// f（柯西公式 n = A + B/λ² 下 f 与 1/λ² 成线性：0 为 700nm，1 为 400nm）从红端累积，每 1/64 一格记一次，三个通道各自归一到 1。
/// 着色器拿两头之差得到光谱上任意一段的权重：平的光谱加起来正好是白，背景不分色的地方原样透出来。
/// 负的权重（青绿一带的红、紫一带的绿）留着：它们正是单色光超出 sRGB 色域的那部分，与正的抵消。
/// 配色函数见 glass_optics::cmf_rgb。
/// 权重是配色函数在等能光谱上的积分，不乘普朗克谱：拆开的是已经是 RGB 的背景像素，不是光源，各通道归一之后
/// 不论什么颜色（橙色也一样）没被色散错开的地方都原样还原，只在错开的边上分色；项目里没有手写的“几个波长的 RGB 权重”
/// （天空的瑞利系数是三个通道各一个值，见 silky_sky 的 sky.rs，不涉及波长表）
fn spectrum_table() -> [[f32; 4]; SPECTRUM_LEN] {
    let rgb = super::glass_optics::cmf_rgb;
    // f 处的波长（nm）
    let (red, blue) = (1.0 / 0.49, 1.0 / 0.16);
    let nm_at = |f: f64| 1e3 / (red + f * (blue - red)).sqrt();
    // 从 700nm 往短波按 0.1nm 一步累积，到每个格点的 f 处记下
    let mut out = [[0.0; 4]; SPECTRUM_LEN];
    let mut acc = [0.0f64; 3];
    let mut nm = 700.0;
    let step = 0.1;
    let mut cum = vec![[0.0f64; 3]; SPECTRUM_LEN];
    for (i, slot) in cum.iter_mut().enumerate().skip(1) {
        let until = nm_at(i as f64 / (SPECTRUM_LEN - 1) as f64);
        while nm - step >= until - 1e-9 {
            let c = rgb(nm - 0.5 * step);
            acc = [acc[0] + c[0], acc[1] + c[1], acc[2] + c[2]];
            nm -= step;
        }
        *slot = acc;
    }
    let total = cum[SPECTRUM_LEN - 1];
    for (o, c) in out.iter_mut().zip(&cum) {
        *o = [(c[0] / total[0]) as f32, (c[1] / total[1]) as f32, (c[2] / total[2]) as f32, 0.0];
    }
    out
}

/// sRGB（gamma 编码）颜色的相对亮度（线性光，WCAG 的定义）
fn relative_luminance(c: [f32; 3]) -> f32 {
    let lin = |v: f32| {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// 这一帧要画的几片：参数都在一个缓冲里，按片取偏移。历史列表合并的玻璃一帧十几二十片，不用片片都建缓冲和绑定
struct Bound {
    group: wgpu::BindGroup,
    /// 第一片参数在这一帧 uniform 里的偏移，相邻两片的距离（字节）
    offset: u32,
    stride: u32,
    count: u32,
    /// 液态、毛玻璃用 glass.wgsl，光学玻璃用 optic.wgsl（偏振玻璃再接 polar.wgsl）
    pipeline: wgpu::RenderPipeline,
}

pub(crate) struct GlassDraw {
    settings: GlassSettings,
    /// 这一块自己的透明度、着色、投影
    tune: GlassTune,
    /// 毛玻璃（否则液态玻璃）
    frosted: bool,
    /// 光学玻璃（见 optic.rs）
    optic: bool,
    /// 偏振玻璃：光学玻璃换成带应力的玻璃、贴偏振膜（见 polar.wgsl），optic 也为 true
    polar: bool,
    /// 着色的颜色与浓度倍数（对话框按自己的颜色着色）；None 按深浅取白或黑
    tint: Option<([f32; 3], f32)>,
    /// 玻璃上的字的颜色（gamma 编码）：液态玻璃按它保证对比度（见 glass.wgsl 的 clarity），None 不管
    ink: Option<[f32; 3]>,
    /// 玻璃所在的底色有多深（0..1）：深色（视觉小说页面）着色偏黑、投影更重、按“压暗亮处”保证白字可读；
    /// 浅色着色偏白、按“提亮暗处”保证黑字可读。输入框进出视觉小说页面时连续过渡
    dark: f32,
    shapes: Vec<GlassShape>,
    scale: f32,
    /// 投影强度的倍数
    shadow: f32,
    /// 整块玻璃的不透明度（倍数），光标闪烁淡入淡出时用
    alpha: f32,
    /// 玻璃和页面之间盖着的遮罩（预乘 rgb，a 为底下的画面还剩几成）。玻璃是拿遮罩之后的画面当景物的，
    /// 不揭掉的话一块透明的玻璃看到的就是一片压暗的灰
    unveil: [f32; 4],
    /// 遮罩随抽屉进度变：按画出来之后过了多久求 unveil（见 GlassLook::unveil_with）
    unveil_by: Option<crate::view::widgets::depth::DrawerCurve>,
    /// 只画这些切片（共用一份背景），按画出来之后过了多久求（切片跟着各行的入场淡入、平移，见 PrimitiveInfo::elapsed）；
    /// None 或求出来是空的时候画整块
    slices: Option<Slices>,
    /// 不起涟漪（见 fluid::register）：水面不画上来
    still: bool,
    /// 这一帧要画的绑定，每片一个
    bound: Mutex<Option<Bound>>,
    /// 窗口里现在的这块玻璃是怎么画出来的（见 CustomDraw::unchanged）
    shown: Mutex<Shown>,
}

/// 除了各项参数，玻璃的样子还随这几样变：画的时候水面动没动，遮罩揭到了哪，偏振玻璃按在哪、多用力（见 polar_touch）
#[derive(Clone, Copy, PartialEq, Default)]
struct Shown {
    wet: bool,
    unveil: [f32; 4],
    press: Option<([f32; 2], f32)>,
}

impl GlassDraw {
    pub(crate) fn new(settings: GlassSettings, tune: GlassTune, dark: f32, shapes: Vec<GlassShape>, scale: f32) -> Self {
        Self { settings: settings.normalized(), tune: tune.normalized(), frosted: false, optic: false,
            polar: false,
            tint: None, ink: None, dark: dark.clamp(0.0, 1.0), shapes, scale, shadow: 1.0, alpha: 1.0, unveil: [0.0, 0.0, 0.0, 1.0], unveil_by: None, slices: None, still: false, bound: Mutex::new(None), shown: Mutex::default() }
    }

    /// 遮罩此刻揭到了哪（见 GlassDraw::unveil）
    fn unveil_at(&self, elapsed: f64) -> [f32; 4] {
        self.unveil_by.map_or(self.unveil, |c| c.depth(elapsed).unveil())
    }

    /// 偏振玻璃（应力玻璃、开着按压）此刻被按在哪、多用力
    fn press(&self) -> Option<([f32; 2], f32)> {
        (self.polar && self.settings.press && self.settings.crystal == Crystal::Stressed).then(super::polar_touch::force).flatten()
    }

    pub(crate) fn still(self, on: bool) -> Self {
        Self { still: on, ..self }
    }

    pub(crate) fn material(self, m: Material) -> Self {
        Self { settings: self.settings.seen_as(m), frosted: m == Material::Frost, optic: matches!(m, Material::Optic | Material::Polar), polar: m.polarized(), ..self }
    }

    pub(crate) fn tint(self, tint: Option<([f32; 3], f32)>) -> Self {
        Self { tint, ..self }
    }

    pub(crate) fn ink(self, ink: Option<[f32; 3]>) -> Self {
        Self { ink, ..self }
    }

    pub(crate) fn shadow(self, k: f32) -> Self {
        Self { shadow: k, ..self }
    }

    pub(crate) fn unveil_by(self, curve: Option<crate::view::widgets::depth::DrawerCurve>) -> Self {
        Self { unveil_by: curve, ..self }
    }

    /// 所在的动画层此刻把它挪开了多少（逻辑像素，见 PrimitiveInfo::shift）：各块形状、切片存的是画的时候的窗口坐标
    fn shift(&self, info: &silky_flat::renderer::PrimitiveInfo) -> [f32; 2] {
        let s = self.scale.max(0.01);
        [info.shift[0] / s, info.shift[1] / s]
    }

    pub(crate) fn alpha(self, k: f32) -> Self {
        Self { alpha: k, ..self }
    }

    pub(crate) fn slices(self, slices: Slices) -> Self {
        Self { slices: Some(slices), ..self }
    }
}

/// 同一设备按需缓存两种几何管线。编译时选定分支，避免常用的小批次承担 8 块的数组开销。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldMode {
    Small,
    Many,
}

impl FieldMode {
    fn for_count(count: usize) -> Self {
        if count <= 3 { Self::Small } else { Self::Many }
    }

    fn options(self) -> wgpu::PipelineCompilationOptions<'static> {
        let constants: &'static [(&str, f64)] = match self {
            Self::Small => &[],
            Self::Many => &[("MANY", 1.0)],
        };
        wgpu::PipelineCompilationOptions { constants, ..Default::default() }
    }
}

struct Pipeline {
    mode: FieldMode,
    device: Arc<wgpu::Device>,
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    /// 天空算着偏振时（frost.w，见 glass.wgsl 的 over_backdrop）：着色器自己盖到背景拷贝上，不靠硬件混合，alpha 另算
    polar_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    groups: Mutex<BindCache>,
    /// 水面平着的时候绑的一格（着色器看到强度为 0 不读它）
    flat: wgpu::TextureView,
    /// 色散的光谱表（见 spectrum_table）：建管线时没有队列，第一次画的时候写进去
    spectrum: wgpu::Texture,
    spectrum_view: wgpu::TextureView,
    spectrum_written: std::sync::Once,
    /// 光照图那一遍（glass.wgsl 的 vs_light、fs_light）：只绑参数，按光照图的格式各建一条管线
    light_layout: wgpu::BindGroupLayout,
    light_pipeline_layout: wgpu::PipelineLayout,
    light_module: wgpu::ShaderModule,
    light_pipelines: Mutex<Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>>,
    light_groups: Mutex<BindCache>,
    maps: Mutex<LightMaps>,
    /// 偏振液态的管线（glass_polar.rs），头一回画偏振液态时才建
    polar_pipes: std::sync::OnceLock<glass_polar::PolarPipes>,
}

/// 算好的光照图：主光源穿过玻璃的照度只与形状（相对绘制范围的位置）和参数有关，与背后的画面无关，按这些的指纹留着。
/// 滚动、抽屉滑动时形状跟着绘制范围一起挪，照样命中；淡入淡出也命中（图按显现完的厚度算，淡入时只是光路的份额在长）。
/// 只有形状变了、参数变了才重算
#[derive(Default)]
struct LightMaps {
    maps: Vec<LightMap>,
}

struct LightMap {
    key: u64,
    view: wgpu::TextureView,
    /// 上次用到是哪一帧
    used: u64,
}

impl LightMaps {
    fn find(&mut self, key: u64, frame: u64) -> Option<wgpu::TextureView> {
        let m = self.maps.iter_mut().find(|m| m.key == key)?;
        m.used = frame;
        Some(m.view.clone())
    }

    fn insert(&mut self, key: u64, view: wgpu::TextureView, frame: u64) {
        self.maps.retain(|m| frame.saturating_sub(m.used) < LIGHT_STALE);
        if self.maps.len() >= LIGHT_MAPS {
            if let Some(i) = self.maps.iter().enumerate().min_by_key(|(_, m)| m.used).map(|(i, _)| i) {
                self.maps.swap_remove(i);
            }
        }
        self.maps.push(LightMap { key, view, used: frame });
    }
}

/// 光照图的指纹：参数里与照度有关的那些，形状按相对绘制范围的位置（取到 1/64 像素）
fn light_key(u: &Uniform, size: [u32; 2], format: wgpu::TextureFormat) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    let q = |v: f32| (v * 64.0).round() as i64;
    size.hash(&mut h);
    format.hash(&mut h);
    let [ax, ay] = [u.area[0] / u.scale, u.area[1] / u.scale];
    for v in [u.scale, u.count, u.optics[0], u.optics[1], u.optics[2], u.optics[3], u.look[2], u.look[3], u.lmap[0]] {
        q(v).hash(&mut h);
    }
    for (r, sh) in u.rects.iter().zip(&u.shapes).take(u.count as usize) {
        for v in [r[0] - ax, r[1] - ay, r[2], r[3], sh[0], sh[1], sh[3]] {
            q(v).hash(&mut h);
        }
    }
    h.finish()
}

static GLASS_FIELD: Wgsl = wgsl!("src/gpu/glass_field.wgsl");
static SHADER: Wgsl = wgsl!("src/gpu/glass.wgsl");
/// 透射那一支：普通液态原样（偏振液态接 glass_polar.wgsl，见 glass_polar.rs）
static GLASS_PLAIN: Wgsl = wgsl!("src/gpu/glass_plain.wgsl");

static CACHE: Mutex<Vec<Hot<Arc<Pipeline>>>> = Mutex::new(Vec::new());

/// 窗口空闲了：绑定组放掉，它们抓着背景拷贝与模糊的中间结果；光照图也放掉，用的时候再算
fn trim_groups() {
    for p in CACHE.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        p.groups.lock().unwrap_or_else(PoisonError::into_inner).clear();
        p.light_groups.lock().unwrap_or_else(PoisonError::into_inner).clear();
        if let Some(pp) = p.polar_pipes.get() {
            pp.trim();
        }
        p.maps.lock().unwrap_or_else(PoisonError::into_inner).maps.clear();
    }
}

/// 各设备、各目标格式和几何模式各建一份；设备换了（显卡重置）的旧条目随之丢掉。glass.wgsl 改了（热重载）整份重建，光照图跟着重算
fn pipeline(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat, mode: FieldMode) -> Arc<Pipeline> {
    on_idle_trim(trim_groups);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|p| Arc::ptr_eq(&p.device, device));
    if let Some(p) = cache.iter_mut().find(|p| p.format == format && p.mode == mode) {
        p.refresh(device, || Arc::new(Pipeline::new(device, format, mode)));
        return Arc::clone(p);
    }
    let p = Hot::new(device, || Arc::new(Pipeline::new(device, format, mode)));
    let shared = Arc::clone(&p);
    cache.push(p);
    shared
}

pub(super) fn warm_up(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat) {
    pipeline(device, format, FieldMode::Small);
}

/// 液态玻璃那一遍的绑定：参数、背景拷贝、采样器、水面、光谱表、光照图（偏振液态在后面再接三张，见 glass_polar.rs）
fn glass_entries() -> [wgpu::BindGroupLayoutEntry; 6] {
    [
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(size_of::<Uniform>() as u64),
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
}

/// 液态玻璃那一遍的一条管线（blend 为 None 时着色器自己盖到拷贝上，见 glass.wgsl 的 over_backdrop）
fn glass_pipeline(device: &wgpu::Device, label: &str, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>, mode: FieldMode) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs"),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: mode.options(),
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl Pipeline {
    fn new(device: &Arc<wgpu::Device>, format: wgpu::TextureFormat, mode: FieldMode) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("glass_layout"), entries: &glass_entries() });
        let light_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass_light_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(size_of::<Uniform>() as u64),
                },
                count: None,
            }],
        });
        let spectrum = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glass_spectrum"),
            size: wgpu::Extent3d { width: SPECTRUM_LEN as u32, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let spectrum_view = spectrum.create_view(&Default::default());
        let flat = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("glass_flat_water"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let module = join(&[&SHADER, &GLASS_FIELD, &GLASS_PLAIN]).module(device, "glass_shader");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glass_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let light_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glass_light_pipeline_layout"),
            bind_group_layouts: &[Some(&light_layout)],
            immediate_size: 0,
        });
        let make = |label: &str, blend| glass_pipeline(device, label, &pipeline_layout, &module, format, blend, mode);
        let pipeline = make("glass", Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let polar_pipeline = make("glass_sky_polar", None);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glass_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            mode,
            device: device.clone(),
            format,
            layout,
            pipeline,
            polar_pipeline,
            sampler,
            groups: Mutex::default(),
            flat,
            spectrum,
            spectrum_view,
            spectrum_written: std::sync::Once::new(),
            light_layout,
            light_pipeline_layout,
            light_module: module,
            light_pipelines: Mutex::default(),
            light_groups: Mutex::default(),
            maps: Mutex::default(),
            polar_pipes: std::sync::OnceLock::new(),
        }
    }

    fn polar_pipes(&self) -> &glass_polar::PolarPipes {
        self.polar_pipes.get_or_init(|| glass_polar::PolarPipes::new(&self.device, self.format, self.mode))
    }

    /// 液态玻璃那一遍的六个绑定（views 为画面、水面、光照图）
    fn entries<'a>(&'a self, buffer: &'a wgpu::Buffer, views: [&'a wgpu::TextureView; 3]) -> [wgpu::BindGroupEntry<'a>; 6] {
        let [view, field, lit] = views;
        [
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: wgpu::BufferSize::new(size_of::<Uniform>() as u64) }) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(field) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&self.spectrum_view) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(lit) },
        ]
    }

    /// 光照图那一遍的管线（按光照图的格式）。不单独包 Hot：glass.wgsl 改了整个 Pipeline 连同这里的缓存一起重建
    fn light_pipeline(&self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        let mut all = self.light_pipelines.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, p)) = all.iter().find(|(f, _)| *f == format) {
            return p.clone();
        }
        let p = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glass_light"),
            layout: Some(&self.light_pipeline_layout),
            vertex: wgpu::VertexState { module: &self.light_module, entry_point: Some("vs_light"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &self.light_module,
                entry_point: Some("fs_light"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: self.mode.options(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        all.push((format, p.clone()));
        p
    }

    /// 这块玻璃的光照图（u 的 lmap 要先填好纹素大小）：指纹相同的接着用，否则按绘制范围建一张、把 fs_light 那一遍录进去
    fn light_map(&self, cx: &mut BackdropContext<'_>, u: &Uniform, size: [u32; 2]) -> wgpu::TextureView {
        let key = light_key(u, size, cx.scratch_format);
        let mut maps = self.maps.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(view) = maps.find(key, cx.frame) {
            return view;
        }
        let texture = cx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glass_light_map"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: cx.scratch_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let (offset, _) = cx.uniforms.push(std::slice::from_ref(u));
        let buffer = cx.uniforms.buffer();
        let group = self.light_groups.lock().unwrap_or_else(PoisonError::into_inner).get_views(buffer, &[], || {
            cx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("glass_light_group"),
                layout: &self.light_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: wgpu::BufferSize::new(size_of::<Uniform>() as u64) }),
                }],
            })
        });
        let pipeline = self.light_pipeline(cx.scratch_format);
        cx.timed("glass.light", |encoder| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("glass_light"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[offset]);
            pass.draw(0..4, 0..1);
        });
        maps.insert(key, view.clone(), cx.frame);
        view
    }

    fn write_spectrum(&self, queue: &wgpu::Queue) {
        self.spectrum_written.call_once(|| {
            let texels: Vec<u16> = spectrum_table().iter().flatten().map(|&v| half::f16::from_f32(v).to_bits()).collect();
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &self.spectrum, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                bytemuck::cast_slice(&texels),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SPECTRUM_LEN as u32 * 8), rows_per_image: None },
                wgpu::Extent3d { width: SPECTRUM_LEN as u32, height: 1, depth_or_array_layers: 1 },
            );
        });
    }
}

impl CustomDraw for GlassDraw {
    fn label(&self) -> [&'static str; 3] {
        ["glass.prep", "glass.backdrop", "glass.draw"]
    }

    /// 把自己登记成这一帧的一池水（见 fluid.rs）。只有一圈的边框、透明到看不见的不算
    fn prepare(&self, cx: &mut PrepareContext<'_>) {
        // 偏振玻璃报一下这一帧画在哪（在玻璃上转膜的手势要当场知道指针下面有没有它，见 polar_touch）
        if self.polar && self.alpha > 0.01 {
            super::polar_touch::seen(cx.frame, &self.shapes, self.shift(&cx.info));
        }
        // 光学玻璃还没有水面
        if self.alpha <= 0.01 || self.optic {
            return;
        }
        let [sx, sy] = self.shift(&cx.info);
        let shapes = self.shapes.iter().take(MAX_SHAPES).filter(|g| g.ring <= 0.0).map(|g| {
            let b = g.bounds;
            ([f32::from(b.x) + sx, f32::from(b.y) + sy, f32::from(b.width), f32::from(b.height)], g.radius)
        });
        fluid::register(cx, &self.settings, self.scale, self.still, shapes);
    }

    fn motion_layer(&self) -> bool {
        // 普通玻璃在拷贝背景后绘制预乘色。偏振及光学模式有专用合成路径。
        !self.polar && !self.optic
    }

    fn backdrop(&self) -> bool {
        true
    }

    fn filter_backdrop(&self, cx: &mut BackdropContext<'_>) {
        if self.optic {
            *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = Shown { wet: false, unveil: self.unveil_at(cx.info.elapsed), press: self.press() };
            return self.filter_optic(cx);
        }
        // 第一块玻璃要推进水面，静的玻璃也照样推，只是不读
        let water = fluid::step(cx).filter(|_| !self.still);
        *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = Shown { wet: water.is_some(), unveil: self.unveil_at(cx.info.elapsed), press: self.press() };
        let [rx, ry, rw, rh] = cx.region;
        let s = &self.settings;
        let tex = cx.texture.texture();
        // 磨砂、毛玻璃：先模糊拷贝出来的画面（σ 按设备像素）
        let sigma = if self.frosted { s.blur } else { s.frost };
        let blurred = (sigma > 0.05).then(|| {
            gauss::blur(cx.device, cx.encoder, cx.uniforms, cx.texture, [rw, rh], [tex.width(), tex.height()], sigma * self.scale, cx.scratch_format)
        });
        let uv = match &blurred {
            // 液态玻璃的折射本来就把画面拉扯开，双线性够了；毛玻璃是一整片平缓的渐变，看得出方格
            Some(b) => [b.uv_max[0], b.uv_max[1], if self.frosted && b.upscaled { 1.0 } else { 0.0 }, 1.0],
            None => [rw as f32 / tex.width() as f32, rh as f32 / tex.height() as f32, 0.0, 0.0],
        };
        // 没有对话框自己的颜色时，用设置里的着色颜色（只有毛玻璃用得到）
        let t = &self.tune;
        let tint = self.tint.or_else(|| {
            t.tint.map(|t| {
                let c = silky_flat::Srgba::from(t.color());
                ([c.r, c.g, c.b], 1.0)
            })
        });
        let b = cx.info.bounds;
        // 淡入淡出（元素的不透明度、自己的 alpha）：液态玻璃按它显现（厚度、遮罩、着色、高光、投影一起长出来，见 glass.wgsl），
        // 不与背景叠两层；毛玻璃照旧按不透明度叠。各块界面自己的透明度（GlassTune::opacity）一直是叠
        let fade = cx.info.opacity * self.alpha;
        let (presence, opacity) = if self.frosted { (1.0, fade * t.opacity) } else { (fade, t.opacity) };
        // 焦散只有液态玻璃有（毛玻璃不折射）；切片各自平移、淡入，不算光照图。它是投影的一部分，跟着投影开关
        // （边框、光标本来就不投影：框里会压暗）。小玻璃整个都是倒角（按钮）：光被聚成一个亮点、整块投下深影，像一颗玻璃珠，
        // 在界面上只是几块灰斑，一维的光路在两条边都很近的地方也不准——长的那一半不到倒角两倍时渐渐退回原来的投影
        let shadow = if self.frosted { self.shadow * t.shadow_strength() } else { self.shadow * f32::from(u8::from(t.shadow_on)) };
        let bead = self.shapes.iter().take(MAX_SHAPES).map(|g| {
            let half = f32::from(g.bounds.width).max(f32::from(g.bounds.height)) * 0.5;
            let x = ((half / (s.bevel * g.bevel).max(1.0) - 1.2) / 0.8).clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        });
        let caustics = if self.frosted || self.slices.is_some() || shadow <= 0.0 { 0.0 } else { s.caustics * bead.fold(1.0, f32::min) };
        let mut u = Uniform {
            area: [b.x, b.y, b.width, b.height],
            viewport: cx.info.viewport.map(|v| v as f32),
            scale: self.scale,
            count: self.shapes.len().min(MAX_SHAPES) as f32,
            region: [rx as f32, ry as f32, rw as f32, rh as f32],
            uv,
            optics: [s.ior, s.abbe, s.thickness, s.bevel],
            look: [
                if s.highlight { s.specular } else { 0.0 },
                // 毛玻璃一直盖着颜色；液态玻璃只有着色时才盖（纯透明的默认不变）
                if self.frosted || tint.is_some() { (t.veil * tint.map_or(1.0, |c| c.1)).min(1.0) } else { 0.0 },
                s.merge,
                s.light.to_radians(),
            ],
            // 投影开关：毛玻璃乘上它的强度，液态玻璃只看开关
            mode: [self.dark, 1.0, opacity, shadow],
            tint: match tint {
                Some(([r, g, b], _)) => [r, g, b, 1.0],
                None => {
                    let (light, dark) = ([0.97, 0.98, 0.99], [0.05, 0.07, 0.08]);
                    let c = |i: usize| light[i] + (dark[i] - light[i]) * self.dark;
                    [c(0), c(1), c(2), 1.0]
                }
            },
            frost: [if self.frosted { 1.0 } else { 0.0 }, s.saturate, s.grain, 0.0],
            unveil: self.unveil_at(cx.info.elapsed),
            fluid: match &water {
                Some(w) => {
                    [w.strength * RIPPLE_TILT * if self.frosted { FROST_RIPPLE } else { 1.0 }, w.cell, w.size[0] as f32, w.size[1] as f32]
                }
                None => [0.0; 4],
            },
            fluid_look: [water.as_ref().map_or(0.0, |w| w.strength * CAUSTIC), 0.0, 0.0, 0.0],
            ink: match self.ink {
                Some(c) if !self.frosted && s.clarity > 0.0 => [relative_luminance(c), 1.0 + CLARITY_CONTRAST * s.clarity, 0.0, 0.0],
                _ => [0.0; 4],
            },
            light: [presence, caustics, 0.0, 1.0],
            lmap: [0.0; 4],
            pol_map: [0.0; 4],
            pol_sky: [0.0; 4],
            rects: [[0.0; 4]; MAX_SHAPES],
            shapes: [[0.0; 4]; MAX_SHAPES],
        };
        let [sx, sy] = self.shift(&cx.info);
        for (i, g) in self.shapes.iter().take(MAX_SHAPES).enumerate() {
            let (w, h) = (f32::from(g.bounds.width) * 0.5, f32::from(g.bounds.height) * 0.5);
            u.rects[i] = [f32::from(g.bounds.x) + w + sx, f32::from(g.bounds.y) + h + sy, w, h];
            u.shapes[i] = [g.radius, g.bevel, g.legible, g.ring];
        }
        // 天空算着偏振、拷贝没模糊过、不是毛玻璃：自己盖到拷贝上，写出去的 alpha 接着记盖住天空的比例（透过来的天空还是天空）
        let sky = crate::gpu::sky::sky_polar(cx.frame, cx.info.viewport);
        let sky_polar = !self.frosted && blurred.is_none() && sky.is_some();
        u.frost[3] = if sky_polar { 1.0 } else { 0.0 };
        // 偏振液态：同样的形状按光学玻璃的实体算一张偏振图（没贴膜、又不是方解石时没有，照普通液态画）
        let liquid = if self.polar { self.liquid_map(cx, presence) } else { None };
        if let Some(m) = &liquid {
            u.pol_map = m.place;
            u.pol_sky = if sky_polar { optic::sky_place(sky.as_ref()) } else { [0.0; 4] };
        }
        let p = pipeline(cx.device, cx.info.target_format, FieldMode::for_count(self.shapes.len()));
        p.write_spectrum(cx.queue);
        // 光照图：盖住整个绘制范围，两个逻辑像素一格（太大的玻璃放大纹素）
        let light = (caustics > 0.001 && s.thickness > 0.0).then(|| {
            let (w, h) = (b.width.max(1.0), b.height.max(1.0));
            let texel = (LIGHT_TEXEL * self.scale).max(w.max(h) / LIGHT_MAX);
            let size = [(w / texel).ceil() as u32, (h / texel).ceil() as u32];
            u.lmap = [texel, 1.0, 1.0, 1.0];
            p.light_map(cx, &u, size)
        });
        let view = blurred.as_ref().map_or(cx.texture, |b| &b.view);
        let field = water.as_ref().map_or(&p.flat, |w| &w.view);
        let lit = light.as_ref().unwrap_or(&p.flat);
        let parts: Vec<Uniform> = match &self.slices {
            None => vec![u],
            Some(slices) => slices(cx.info.elapsed)
                .iter()
                .map(|s| {
                    // 切片的上下缘取整到设备像素，相邻两片共用同一条边，光栅化时既不重叠也不漏缝
                    let (top, bottom) = (((s.top + sy) * self.scale).round(), ((s.bottom + sy) * self.scale).round());
                    let mut u = Uniform { area: [u.area[0], top, u.area[2], bottom - top], ..u };
                    if self.frosted {
                        u.mode[2] *= s.alpha;
                    } else {
                        u.light[0] *= s.alpha;
                        // 偏振图按整块的显现算好，切片还没入场、在渐隐里时膜与应力也跟着淡（不然没入场的行先暗下去，底边渐隐处一道黑边）
                        u.light[3] = s.alpha;
                    }
                    for r in &mut u.rects {
                        r[0] += s.dx;
                    }
                    // 光照图、偏振图按整块的绘制范围摆放，切片换了 area 的上缘，读图时按 light.z 退回整块的上缘；
                    // 以前偏振图跟着切片的上缘挪，越往下的行读得越偏，底下几行读到图外，是黑的
                    u.light[2] = top - b.y;
                    u.pol_map[0] += s.dx;
                    u
                })
                .collect(),
        };
        // 切片此刻全都看不见（各行还没入场）
        if parts.is_empty() {
            return;
        }
        let (offset, stride) = cx.uniforms.push(&parts);
        let buffer = cx.uniforms.buffer();
        let (group, pipeline) = match &liquid {
            // 偏振液态：多绑偏振图与天空
            Some(m) => p.polar_pipes().bind(cx.device, &p, buffer, [view, field, lit], m, sky.as_ref().map(|s| [&s.view, &s.color]), sky_polar),
            None => {
                let group = p.groups.lock().unwrap_or_else(PoisonError::into_inner).get_views(buffer, &[view, field, lit], || {
                    cx.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("glass_group"), layout: &p.layout, entries: &p.entries(buffer, [view, field, lit]) })
                });
                (group, if sky_polar { p.polar_pipeline.clone() } else { p.pipeline.clone() })
            }
        };
        *self.bound.lock().unwrap_or_else(PoisonError::into_inner) = Some(Bound { group, offset, stride, count: parts.len() as u32, pipeline });
    }

    fn draw(&self, cx: &mut DrawContext<'_, '_>) {
        let Some(bound) = self.bound.lock().unwrap_or_else(PoisonError::into_inner).take() else { return;
        };
        cx.pass.set_pipeline(&bound.pipeline);
        for i in 0..bound.count {
            cx.pass.set_bind_group(0, &bound.group, &[bound.offset + i * bound.stride]);
            cx.pass.draw(0..4, 0..1);
        }
    }

    /// 水面在动、按切片入场的总在变；刚平下来的那一帧还要画一遍平的
    fn unchanged(&self, last: &dyn CustomDraw, elapsed: f64) -> bool {
        let Some(l) = same_kind::<Self>(last) else { return false;
        };
        let shown = *l.shown.lock().unwrap_or_else(PoisonError::into_inner);
        let params = |g: &Self| (g.settings, g.tune, g.frosted, g.optic, g.polar, g.tint, g.ink, g.dark, g.scale, g.shadow, g.alpha, g.still);
        let same = self.slices.is_none()
            && l.slices.is_none()
            && (self.still || !fluid::wet())
            && shown == Shown { wet: false, unveil: self.unveil_at(elapsed), press: self.press() }
            && self.shapes == l.shapes
            && params(self) == params(l);
        if same {
            // 这一帧不画，窗口里的还是上一个画的
            *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = shown;
        }
        same
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 累积权重从 0 走到 1（平的光谱透出来是原样）；红端先涨红、蓝端最后涨蓝；光谱均分三段时近似红绿蓝各占一段
    #[test]
    fn spectrum_cdf_runs_red_to_blue_and_ends_white() {
        let t = spectrum_table();
        assert_eq!(t[0][..3], [0.0; 3]);
        assert!(t[SPECTRUM_LEN - 1][..3].iter().all(|v| (v - 1.0).abs() < 1e-6));
        let at = |f: f32| {
            let x = f * (SPECTRUM_LEN - 1) as f32;
            let i = (x as usize).min(SPECTRUM_LEN - 2);
            std::array::from_fn::<f32, 3, _>(|c| t[i][c] + (t[i + 1][c] - t[i][c]) * (x - i as f32))
        };
        // 波长三等分（650、550、450nm 一带）在折射率位置上的分界
        let f_of = |nm: f32| (1e6 / (nm * nm) - 1.0 / 0.49) / (1.0 / 0.16 - 1.0 / 0.49);
        let (a, b) = (at(f_of(600.0)), at(f_of(500.0)));
        let bins = [a, std::array::from_fn(|c| b[c] - a[c]), std::array::from_fn(|c| 1.0 - b[c])];
        assert!(bins[0][0] > 0.7 && bins[1][1] > 0.8 && bins[2][2] > 0.85, "{bins:?}");
    }

    /// 光照图的指纹只看形状相对绘制范围的位置与参数：整块平移（滚动、抽屉滑动）、淡入淡出都照样命中，形状、参数变了就重算
    #[test]
    fn light_key_follows_relative_geometry_not_position_or_fade() {
        let mut u: Uniform = bytemuck::Zeroable::zeroed();
        u.scale = 1.5;
        u.count = 1.0;
        u.area = [30.0, 60.0, 400.0, 200.0];
        u.optics = [1.33, 56.0, 44.0, 24.0];
        u.lmap = [3.0, 1.0, 1.0, 1.0];
        u.light = [1.0, 0.6, 0.0, 0.0];
        u.rects[0] = [100.0, 80.0, 50.0, 20.0];
        u.shapes[0] = [12.0, 1.0, 0.0, 0.0];
        let f = wgpu::TextureFormat::Rgba16Float;
        let key = light_key(&u, [134, 67], f);
        // 绘制范围按设备像素挪 (15, −7.5)，形状按逻辑像素挪同样的 (10, −5)
        let mut moved = u;
        moved.area[0] += 15.0;
        moved.area[1] -= 7.5;
        moved.rects[0][0] += 10.0;
        moved.rects[0][1] -= 5.0;
        assert_eq!(light_key(&moved, [134, 67], f), key);
        let mut faded = u;
        faded.light[0] = 0.3;
        assert_eq!(light_key(&faded, [134, 67], f), key);
        let mut taller = u;
        taller.rects[0][3] += 1.0;
        assert_ne!(light_key(&taller, [134, 67], f), key);
        let mut turned = u;
        turned.look[3] += 0.1;
        assert_ne!(light_key(&turned, [134, 67], f), key);
        let mut slid = u;
        slid.rects[0][0] += 0.5;
        assert_ne!(light_key(&slid, [134, 67], f), key, "形状在绘制范围里挪了");
    }
}

#[path = "optic.rs"]
mod optic;

#[path = "glass_polar.rs"]
mod glass_polar;
pub(crate) use optic::reach as optic_reach;

#[cfg(test)]
#[path = "glass_gpu_tests.rs"]
mod gpu_tests;
