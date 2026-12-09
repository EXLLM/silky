//! Live2D 模型（Cubism 3 及以后：model3.json + .moc3 + .motion3.json + physics3.json / pose3.json / .exp3.json，连同贴图）：
//! 读取、按参数形变、播放动作、表情与物理，再画出来。
//!
//! 形变用 Live2D 官方的 Cubism Core（cubism.rs，链接方式见 build.rs）；动作、表情、物理、部件切换与画法
//! （受光、材质、遮罩、形体）是本程序自己的。Cubism 2 的模型（model.json + .moc）不再支持。
//! 不推荐自己解析 .moc3、自己算形变，理由见 cubism.rs 的开头。
//!
//! - [`Model`]：只读的模型数据（形变结构、mipmap 贴图、动作、物理与部件切换的定义），可在线程间共享；
//! - [`Puppet`]：一个正在“表演”的实例：参数、动作播放、眨眼、呼吸、视线、物理的状态，每帧 [`Puppet::update`]；
//! - [`render`]：把实例此刻的样子画成指定大小的 BGRA 图（不预乘 alpha），人物按 [`Model::bounds`] 铺满、底边对齐；
//! - [`GpuRenderer`]（gpu 特性）：同样的画法交给显卡（wgpu），画进离屏纹理再由调用方合成。
//!
//! 模型结构与每帧的形变见 rig.rs，CPU 画法见 raster.rs，GPU 画法见 gpu.rs。
//! 新版规范中新加的离屏绘制与新混合模式不支持（那些部件按普通方式画）
//!
//! 能读哪些模型受 allow.rs 限制：Live2D 批准拓展性应用的许可之前，只认官方样例 Mao（原因见那里）
//!
//! This application contains Live2D Cubism SDK, which is licensed by Live2D Inc.

pub mod allow;
#[cfg(feature = "gpu")]
mod bulk;
mod cubism;
mod expression;
#[cfg(feature = "gpu")]
mod gpu;
mod material;
mod motion;
mod physics3;
mod raster;
mod rig;
mod switch;

#[cfg(feature = "gpu")]
pub use gpu::{GpuFrame, GpuRenderer, Rendered, MAX_EYES, SHAPE_DOWN};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use expression::{Expression, Expressions};
use motion::{Blink, Motion, Output, Player};
use physics3::Physics3;
use raster::{Texture, View};
use rig::{Id, Rig};
use switch::PartSwitch;

/// 这个版本带没带 Live2D Cubism Core（见 build.rs）：没带时读不了任何 Live2D 模型
pub fn has_core() -> bool {
    cfg!(cubism_core)
}

/// 各类文件的大小上限
const MAX_JSON_BYTES: u64 = 4 << 20;
const MAX_MOC_BYTES: u64 = 64 << 20;
const MAX_TEXTURE_BYTES: u64 = 64 << 20;
/// 贴图长边上限：更大的缩小后再用（贴图坐标是归一化的，不受影响）
const MAX_TEXTURE_EDGE: u32 = 4096;
const MAX_TEXTURES: usize = 32;
const MAX_MOTIONS: usize = 512;
const MAX_EXPRESSIONS: usize = 256;
/// 全部动作文件的总大小、全部贴图缩小后的总像素数的上限：单个文件的上限乘上个数是几十 GB，读到一半把内存耗尽。
/// 像素的上限够 8 张 4096×4096
const MAX_MOTIONS_BYTES: u64 = 256 << 20;
const MAX_TEXTURE_PIXELS: usize = 8 * (MAX_TEXTURE_EDGE as usize).pow(2);

/// 贴图的像素（各级 mipmap）。显卡画法上传之后就放掉（见 Model::release_pixels）：一张 4096² 连 mipmap 三十来 MB，
/// 内存、显存各留一份没有用。换了设备、要用 CPU 画的时候再从文件解码
struct Pixels {
    files: Vec<PathBuf>,
    loaded: Mutex<Option<Arc<Vec<Texture>>>>,
}

pub struct Model {
    rig: Rig,
    textures: Pixels,
    motions: Vec<Motion>,
    groups: Vec<(String, Vec<usize>)>,
    idle: Vec<usize>,
    physics: Option<Physics3>,
    pose: Option<PartSwitch>,
    /// 表情：(名字, 表情)
    expressions: Vec<(String, Expression)>,
    /// 眨眼的参数、说话时张嘴的参数
    eyes: Vec<usize>,
    mouth: Vec<usize>,
    /// 人物在画布上的范围 (x0, y0, x1, y1)：画面按它取景
    bounds: [f32; 4],
    /// 每个网格的材质（material.rs）：画进材质图，受光时按它分皮肤、头发、光滑的、布料；瞳孔的网格量出眼睛的圆（GPU 画法才用）
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    materials: Vec<material::Material>,
}

/// 读整个文件，超过 max 字节就报错。what 是错误信息里对它的称呼
pub fn read_limited(path: &Path, max: u64, what: &str) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("无法读取{what}（{}）：{e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{what}不是文件：{}", path.display()));
    }
    if meta.len() > max {
        return Err(format!("{what}太大（超过 {} MB）", max >> 20));
    }
    // 大小以实际读到的为准：/proc 底下的文件报告大小为 0，读起来却可以没完没了
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path).and_then(|f| f.take(max + 1).read_to_end(&mut bytes)).map_err(|e| format!("无法读取{what}：{e}"))?;
    if bytes.len() as u64 > max {
        return Err(format!("{what}太大（超过 {} MB）", max >> 20));
    }
    Ok(bytes)
}

/// 模型描述文件里写的相对路径：统一分隔符、去掉 `./`（压缩包里按名字找文件）；绝对路径、带 `..` 的一律拒绝（导入时按它把文件复制进数据目录）
fn safe_rel(p: &str) -> Option<PathBuf> {
    let p = p.trim().replace('\\', "/");
    if p.is_empty() {
        return None;
    }
    let path = Path::new(&p);
    let clean: PathBuf = path.components().filter(|c| matches!(c, Component::Normal(_))).collect();
    (path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) && !clean.as_os_str().is_empty()).then_some(clean)
}

/// 解析 JSON。Windows 上保存的文件开头常带 BOM（样例模型 haru 的 pose.json 就是），严格的解析器不认，
/// 也可以先跳过它再解析
pub fn parse_json(bytes: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}

fn json_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

/// 是不是 model3.json：文件引用都在 FileReferences 里（Cubism 2 的 model.json 没有）
fn is_model3(v: &Value) -> bool {
    v.get("FileReferences").is_some_and(Value::is_object)
}

/// 模型描述文件（model3.json）引用的模型文件（.moc3）
pub fn manifest_moc(v: &Value) -> Option<&str> {
    v.get("FileReferences").and_then(|f| json_str(f, "Moc"))
}

/// 读模型描述文件（model3.json）
pub fn read_manifest(path: &Path) -> Result<Value, String> {
    let bytes = read_limited(path, MAX_JSON_BYTES, "模型描述文件")?;
    let v = parse_json(&bytes).map_err(|e| format!("模型描述文件不是有效的 JSON：{e}"))?;
    if !is_model3(&v) {
        return Err(CUBISM2.into());
    }
    if manifest_moc(&v).is_none() {
        return Err("模型描述文件里没有 Moc（.moc3 文件）".into());
    }
    Ok(v)
}

/// Cubism 2 的模型（model.json + .moc）的提示（app 的 i18n 按这句原文翻译）
pub const CUBISM2: &str = "只支持 Cubism 3 及以后的 Live2D 模型（model3.json + .moc3），不支持 Cubism 2 的 model.json + .moc";

/// 一个动作文件，连同模型描述文件里给它写的淡入淡出（秒）
struct MotionRef {
    file: String,
    fade_in: Option<f32>,
    fade_out: Option<f32>,
}

/// 模型描述文件里用得到的内容
struct Spec {
    moc: String,
    textures: Vec<String>,
    physics: Option<String>,
    pose: Option<String>,
    /// cdi3.json：参数、部件的显示名。材质按部件的名字认（material.rs）
    display: Option<String>,
    motions: Vec<(String, Vec<MotionRef>)>,
    /// (名字, 文件)
    expressions: Vec<(String, String)>,
    /// Groups：眨眼、口型各控制哪些参数
    eye_blink: Vec<String>,
    lip_sync: Vec<String>,
}

impl Spec {
    fn of(v: &Value) -> Result<Self, String> {
        let strings = |list: Option<&Value>| list.and_then(Value::as_array).into_iter().flatten().map(|t| t.as_str().map(str::to_owned).ok_or("贴图路径不是字符串")).collect::<Result<Vec<String>, _>>();
        let secs = |m: &Value, key: &str| m.get(key).and_then(Value::as_f64).map(|s| (s as f32).clamp(0.0, 60.0)).filter(|s| s.is_finite());
        if !is_model3(v) {
            return Err(CUBISM2.into());
        }
        let refs = &v["FileReferences"];
        let motions = refs
            .get("Motions")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, list)| {
                let refs = list.as_array().into_iter().flatten().filter_map(|m| Some(MotionRef { file: json_str(m, "File")?.to_owned(), fade_in: secs(m, "FadeInTime"), fade_out: secs(m, "FadeOutTime") })).collect();
                (name.clone(), refs)
            })
            .collect();
        let group = |name: &str| -> Vec<String> {
            let g = v.get("Groups").and_then(Value::as_array).into_iter().flatten().find(|g| json_str(g, "Name") == Some(name) && json_str(g, "Target").is_none_or(|t| t == "Parameter"));
            g.and_then(|g| g.get("Ids")).and_then(Value::as_array).into_iter().flatten().filter_map(|i| i.as_str().map(str::to_owned)).collect()
        };
        Ok(Self {
            moc: manifest_moc(v).ok_or("模型描述文件里没有 Moc（.moc3 文件）")?.to_owned(),
            textures: strings(refs.get("Textures"))?,
            physics: json_str(refs, "Physics").map(str::to_owned),
            pose: json_str(refs, "Pose").map(str::to_owned),
            display: json_str(refs, "DisplayInfo").map(str::to_owned),
            motions,
            expressions: refs.get("Expressions").and_then(Value::as_array).into_iter().flatten().filter_map(|e| Some((json_str(e, "Name")?.to_owned(), json_str(e, "File")?.to_owned()))).collect(),
            eye_blink: group("EyeBlink"),
            lip_sync: group("LipSync"),
        })
    }
}

/// 模型描述文件引用到的全部文件（相对它所在目录），导入时据此复制。路径不安全的直接报错
pub fn referenced_files(manifest: &Value) -> Result<Vec<PathBuf>, String> {
    let spec = Spec::of(manifest)?;
    let mut out = Vec::new();
    // 去重用集合：几 MB 的 model.json 能列出十几万个文件，逐个比较是平方复杂度
    let mut seen = HashSet::new();
    let mut add = |p: &str| -> Result<(), String> {
        let rel = safe_rel(p).ok_or_else(|| format!("模型引用了不安全的路径：{p}"))?;
        if seen.insert(rel.clone()) {
            out.push(rel);
        }
        Ok(())
    };
    add(&spec.moc)?;
    for t in &spec.textures {
        add(t)?;
    }
    for p in spec.physics.iter().chain(&spec.pose).chain(&spec.display) {
        add(p)?;
    }
    for (_, list) in &spec.motions {
        for m in list {
            add(&m.file)?;
        }
    }
    for (_, f) in &spec.expressions {
        add(f)?;
    }
    Ok(out)
}

fn decode_texture(bytes: &[u8]) -> Result<Texture, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(1 << 30);
    reader.limits(limits);
    let mut img = reader.decode().map_err(|e| format!("贴图无法解码：{e}"))?;
    if img.width().max(img.height()) > MAX_TEXTURE_EDGE {
        img = img.resize(MAX_TEXTURE_EDGE, MAX_TEXTURE_EDGE, image::imageops::FilterType::Triangle);
    }
    let rgba = img.into_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    if w == 0 || h == 0 {
        return Err("贴图是空的".into());
    }
    Ok(Texture::new(w, h, rgba.into_raw()))
}

impl Model {
    /// 读入模型描述文件（model3.json）及它引用的文件
    pub fn load(json: &Path) -> Result<Self, String> {
        let manifest = read_manifest(json)?;
        let spec = Spec::of(&manifest)?;
        let dir = json.parent().unwrap_or(Path::new("."));
        let file = |p: &str| -> Result<PathBuf, String> { Ok(dir.join(safe_rel(p).ok_or_else(|| format!("模型引用了不安全的路径：{p}"))?)) };

        let moc_bytes = read_limited(&file(&spec.moc)?, MAX_MOC_BYTES, "模型文件（.moc3）")?;
        allow::check(&moc_bytes)?;
        let mut rig = Rig::load(&moc_bytes)?;
        drop(moc_bytes);

        // 网格按序号找贴图：不是字符串的项不能跳过，否则后面的贴图全错一位（Spec::of 已经报了错）
        let tex_list = &spec.textures;
        if tex_list.is_empty() {
            return Err("模型没有列出贴图".into());
        }
        if tex_list.len() > MAX_TEXTURES {
            return Err("模型的贴图太多".into());
        }
        let mut textures = Vec::with_capacity(tex_list.len());
        let mut files = Vec::with_capacity(tex_list.len());
        let mut pixels = 0usize;
        for t in tex_list {
            let path = file(t)?;
            let tex = decode_texture(&read_limited(&path, MAX_TEXTURE_BYTES, "贴图")?)?;
            files.push(path);
            let (w, h) = tex.size();
            pixels += w * h;
            if pixels > MAX_TEXTURE_PIXELS {
                return Err("模型的贴图太大".into());
            }
            textures.push(tex);
        }

        let mut motions = Vec::new();
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        let mut motion_bytes = 0u64;
        for (name, list) in &spec.motions {
            let mut members = Vec::new();
            for m in list {
                // 读之前查：model.json 能列出十几万组，每组都引用同一个大文件，读过了才查的话过了上限还要一遍遍地读
                if motions.len() >= MAX_MOTIONS || motion_bytes >= MAX_MOTIONS_BYTES {
                    break;
                }
                // 个别动作文件缺失或损坏不影响整个模型
                let Ok(bytes) = file(&m.file).and_then(|p| read_limited(&p, motion::MAX_MOTION_BYTES as u64, "动作文件")) else { continue };
                motion_bytes += bytes.len() as u64;
                let Ok(v) = parse_json(&bytes) else { continue };
                let mut mo = Motion::parse3(&v, &mut rig);
                if let Some(s) = m.fade_in {
                    mo.fade_in = s;
                }
                if let Some(s) = m.fade_out {
                    mo.fade_out = s;
                }
                members.push(motions.len());
                motions.push(mo);
            }
            if !members.is_empty() {
                groups.push((name.clone(), members));
            }
        }
        // 官方的约定是 idle 这个组。也有模型分成 idle01、idle02 几个组，没有 idle 时用它们，不然人物就一直定在那里
        let idle = match groups.iter().find(|(n, _)| n.eq_ignore_ascii_case("idle")) {
            Some((_, m)) => m.clone(),
            None => groups.iter().filter(|(n, _)| n.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("idle"))).flat_map(|(_, m)| m.iter().copied()).collect(),
        };

        let side_json = |name: &Option<String>| -> Option<Value> {
            let p = file(name.as_deref()?).ok()?;
            parse_json(&read_limited(&p, MAX_JSON_BYTES, "模型配置").ok()?).ok()
        };
        let physics = side_json(&spec.physics).map(|v| Physics3::parse(&v, &rig));
        let pose = side_json(&spec.pose).map(|v| PartSwitch::parse(&v, &mut rig));
        let materials = material::of_drawables(&rig, &side_json(&spec.display).map(|v| material::display_names(&v)).unwrap_or_default());
        let mut expressions = Vec::new();
        for (name, f) in spec.expressions.iter().take(MAX_EXPRESSIONS) {
            if let Some(v) = side_json(&Some(f.clone())) {
                expressions.push((name.clone(), Expression::parse(&v, &rig)));
            }
        }

        // 眨眼、口型的参数：model3.json 的 Groups 写了就按它，没写按标准的参数名
        let named = |list: &[String], standard: &[&str]| -> Vec<usize> {
            let from_list: Vec<usize> = list.iter().filter_map(|id| rig.param(id)).collect();
            if !from_list.is_empty() || !list.is_empty() {
                return from_list;
            }
            standard.iter().filter_map(|id| rig.param(id)).collect()
        };
        let eyes = named(&spec.eye_blink, &["ParamEyeLOpen", "ParamEyeROpen"]);
        let mouth = named(&spec.lip_sync, &["ParamMouthOpenY"]);

        let (cw, ch) = rig.canvas;
        let textures = Pixels { files, loaded: Mutex::new(Some(Arc::new(textures))) };
        let mut model = Self {
            rig,
            textures,
            motions,
            groups,
            idle,
            physics,
            pose,
            expressions,
            eyes,
            mouth,
            bounds: [0.0, 0.0, cw.max(1.0), ch.max(1.0)],
            materials,
        };
        model.bounds = model.measure_bounds();
        Ok(model)
    }

    /// 第 i 个网格的材质（material.rs）
    #[cfg(feature = "gpu")]
    fn material(&self, i: usize) -> [f32; 4] {
        material::weights(self.materials.get(i).copied().unwrap_or(material::Material::Cloth))
    }

    fn texture_count(&self) -> usize {
        self.textures.files.len()
    }

    /// 贴图的像素：放掉过就重新解码，文件没了（或损坏）为 None
    fn pixels(&self) -> Option<Arc<Vec<Texture>>> {
        let mut loaded = self.textures.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        if loaded.is_none() {
            let decode = |f: &PathBuf| decode_texture(&read_limited(f, MAX_TEXTURE_BYTES, "贴图")?);
            *loaded = Some(Arc::new(self.textures.files.iter().map(decode).collect::<Result<_, _>>().ok()?));
        }
        loaded.clone()
    }

    /// 贴图都在显存里了：放掉内存里的这一份
    #[cfg(feature = "gpu")]
    fn release_pixels(&self) {
        *self.textures.loaded.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// 人物实际占的范围：静止姿势下整张画布画一张小图，取不透明像素的外框，四周留出动作的余量
    fn measure_bounds(&self) -> [f32; 4] {
        let [_, _, cw, ch] = self.bounds;
        let s = 320.0 / cw.max(ch);
        let (w, h) = ((cw * s).ceil().max(1.0) as usize, (ch * s).ceil().max(1.0) as usize);
        let mut p = Puppet::new(self);
        p.update(self, 0.0);
        let Some(textures) = self.pixels() else { return self.bounds };
        let buf = raster::render(&self.rig, &p.pose, &textures, &p.seq, View { scale: s, dx: 0.0, dy: 0.0 }, w, h, &mut Vec::new());
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..h {
            for x in 0..w {
                if raster::alpha(buf[y * w + x]) > 10 {
                    x0 = x0.min(x);
                    x1 = x1.max(x + 1);
                    y0 = y0.min(y);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x0 >= x1 || y0 >= y1 {
            return self.bounds;
        }
        let (bx0, by0, bx1, by1) = (x0 as f32 / s, y0 as f32 / s, x1 as f32 / s, y1 as f32 / s);
        let (pad_x, pad_y) = ((bx1 - bx0) * 0.06, (by1 - by0) * 0.04);
        [(bx0 - pad_x).max(0.0), (by0 - pad_y).max(0.0), (bx1 + pad_x).min(cw), (by1 + pad_y * 0.5).min(ch)]
    }

    /// 取景范围的面积（画布坐标）
    fn framed_area(&self) -> f32 {
        let [x0, y0, x1, y1] = self.bounds;
        (x1 - x0).max(1.0) * (y1 - y0).max(1.0)
    }

    /// 取景范围的宽高比
    pub fn aspect(&self) -> f32 {
        let [x0, y0, x1, y1] = self.bounds;
        (x1 - x0).max(1.0) / (y1 - y0).max(1.0)
    }

    pub fn bounds(&self) -> [f32; 4] {
        self.bounds
    }

    /// 动作组的名字与动作个数
    pub fn motion_groups(&self) -> impl Iterator<Item = (&str, usize)> {
        self.groups.iter().map(|(n, m)| (n.as_str(), m.len()))
    }

    /// 表情的名字
    pub fn expressions(&self) -> impl Iterator<Item = &str> {
        self.expressions.iter().map(|(n, _)| n.as_str())
    }

    pub fn drawable_count(&self) -> usize {
        self.rig.drawables.len()
    }
}

/// 一个正在表演的模型实例
pub struct Puppet {
    params: Vec<f32>,
    saved: Vec<f32>,
    min: Vec<f32>,
    max: Vec<f32>,
    part_opacity: Vec<f32>,
    visible: HashMap<Id, f32>,
    visible_buf: Vec<(Id, f32)>,
    player: Player,
    blink: Blink,
    physics: Option<Physics3>,
    expression: Expressions,
    pose: rig::Pose,
    seq: Vec<usize>,
    /// 演了多久（秒）：f64，f32 连续演上一天多，一帧的时间就加不上去了，呼吸与晃动随之停住
    time: f64,
    look: [f32; 2],
    look_target: [f32; 2],
    /// 各网格上一帧所用的 mipmap 级别（见 raster 的 LOD_HOLD）
    lods: Mutex<Vec<u8>>,
    mouth: f32,
    seed: u32,
    named: Named,
}

/// 框架用到的几个标准参数
struct Named {
    angle: [Option<usize>; 3],
    body_x: Option<usize>,
    eye_ball: [Option<usize>; 2],
    breath: Option<usize>,
    mouth: Vec<usize>,
}

impl Puppet {
    pub fn new(model: &Model) -> Self {
        let rig = &model.rig;
        let min: Vec<f32> = rig.params.iter().map(|p| p.min.min(p.max)).collect();
        let max: Vec<f32> = rig.params.iter().map(|p| p.max.max(p.min)).collect();
        let params: Vec<f32> = rig.params.iter().map(|p| p.default).collect();
        let mut part_opacity: Vec<f32> = rig.parts.iter().map(|p| p.opacity).collect();
        // 部件切换在后面：同一组的部件以它为准（与官方框架的先后相同）
        if let Some(pose) = &model.pose {
            pose.init(&mut part_opacity);
        }
        // 每个实例的眨眼错开
        static SEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x9e37_79b9);
        let seed = SEED.fetch_add(0x6d2b_79f5, std::sync::atomic::Ordering::Relaxed);
        Self {
            saved: params.clone(),
            min,
            max,
            params,
            part_opacity,
            visible: HashMap::new(),
            visible_buf: Vec::new(),
            player: Player::default(),
            blink: Blink::new(model.eyes.clone(), seed),
            physics: model.physics.clone(),
            expression: Expressions::default(),
            pose: rig.new_pose(),
            seq: Vec::new(),
            time: 0.0,
            look: [0.0; 2],
            look_target: [0.0; 2],
            lods: Default::default(),
            mouth: 0.0,
            // xorshift 的状态不能是 0
            seed: seed.max(1),
            named: {
                let p = |name: &str| rig.param(name);
                Named {
                    angle: [p("ParamAngleX"), p("ParamAngleY"), p("ParamAngleZ")],
                    body_x: p("ParamBodyAngleX"),
                    eye_ball: [p("ParamEyeBallX"), p("ParamEyeBallY")],
                    breath: p("ParamBreath"),
                    mouth: model.mouth.clone(),
                }
            },
        }
    }

    fn rand(&mut self) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed
    }

    /// 播放某个动作组里随机的一个（组名不区分大小写）；返回是否有这个组
    pub fn play(&mut self, model: &Model, group: &str) -> bool {
        let Some((_, members)) = model.groups.iter().find(|(n, _)| n.eq_ignore_ascii_case(group)) else { return false };
        let m = members[self.rand() as usize % members.len()];
        self.player.start(m, &model.motions[m]);
        true
    }

    /// 换表情（名字不区分大小写），None 为不要表情；旧表情淡出、新的淡入。返回是否有这个表情
    pub fn set_expression(&mut self, model: &Model, name: Option<&str>) -> bool {
        let found = name.map(|n| model.expressions.iter().position(|(e, _)| e.eq_ignore_ascii_case(n)));
        match found {
            Some(None) => false,
            Some(Some(i)) => {
                self.expression.start(Some(i), &model.expressions);
                true
            }
            None => {
                self.expression.start(None, &model.expressions);
                true
            }
        }
    }

    /// 视线朝向：x 向右、y 向上，各在 -1..1
    pub fn look_at(&mut self, x: f32, y: f32) {
        if x.is_finite() && y.is_finite() {
            self.look_target = [x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0)];
        }
    }

    /// 嘴张开的程度（0..1），说话时由外部驱动
    pub fn set_mouth(&mut self, open: f32) {
        self.mouth = open.clamp(0.0, 1.0);
    }

    fn add(&mut self, p: Option<usize>, v: f32) {
        if let Some(p) = p {
            self.params[p] = (self.params[p] + v).clamp(self.min[p], self.max[p]);
        }
    }

    /// 推进 dt 秒：动作、眨眼、视线、呼吸、物理、部件切换，再算出这一帧的形变
    pub fn update(&mut self, model: &Model, dt: f32) {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        self.advance(model, dt, dt);
    }

    /// 舞台按实际播放时间走；卡顿后限制摆链的补算量。
    pub fn update_stage(&mut self, model: &Model, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.advance(model, dt, dt.min(0.1));
    }

    fn advance(&mut self, model: &Model, dt: f32, physics_dt: f32) {
        self.time += f64::from(dt);
        // 动作在上一帧动作结果的基础上写（淡入从那里过渡）；眨眼、呼吸等叠加量每帧重新加，不累积
        self.params.copy_from_slice(&self.saved);
        if !model.idle.is_empty() && self.player.wants_next(&model.motions) {
            let m = model.idle[self.rand() as usize % model.idle.len()];
            if !self.player.repeat(m, &model.motions) {
                self.player.start(m, &model.motions[m]);
            }
        }
        self.visible_buf.clear();
        let mut out = Output { params: &mut self.params, min: &self.min, max: &self.max, visible: &mut self.visible_buf };
        self.player.update(&model.motions, dt, &mut out);
        for &(id, v) in &self.visible_buf {
            self.visible.insert(id, v);
        }
        self.saved.copy_from_slice(&self.params);
        // 表情叠在动作之上（不存回 saved：动作下一帧从没有表情的样子接着写）
        self.expression.update(&model.expressions, dt, &mut self.params, &self.min, &self.max);
        self.blink.update(dt, &mut self.params, &self.min);

        let k = 1.0 - (-dt * 5.0).exp();
        for i in 0..2 {
            self.look[i] += (self.look_target[i] - self.look[i]) * k;
        }
        let [lx, ly] = self.look;
        let n = &self.named;
        let (ax, ay, az, body, ex, ey, breath) = (n.angle[0], n.angle[1], n.angle[2], n.body_x, n.eye_ball[0], n.eye_ball[1], n.breath);
        self.add(ax, lx * 30.0);
        self.add(ay, ly * 30.0);
        self.add(az, lx * ly * -30.0);
        self.add(body, lx * 10.0);
        self.add(ex, lx);
        self.add(ey, ly);
        // 呼吸与微微的晃动（与官方示例相同的周期与幅度）
        let t = self.time * std::f64::consts::TAU;
        let wave = |period: f64| (t / period).sin() as f32;
        self.add(ax, 15.0 * wave(6.5345) * 0.5);
        self.add(ay, 8.0 * wave(3.5345) * 0.5);
        self.add(az, 10.0 * wave(5.5345) * 0.5);
        self.add(body, 4.0 * wave(15.5345) * 0.5);
        if let Some(p) = breath {
            self.params[p] = (0.5 + 0.5 * wave(3.2345)).clamp(self.min[p], self.max[p]);
        }
        if self.mouth > 0.0 {
            for &p in &self.named.mouth {
                self.params[p] = self.params[p].max(self.mouth * self.max[p]).clamp(self.min[p], self.max[p]);
            }
        }
        if let Some(ph) = &mut self.physics {
            ph.update(&mut self.params, &self.min, &self.max, physics_dt);
        }
        if let Some(pose) = &model.pose {
            pose.update(&self.visible, &mut self.part_opacity, dt);
        }
        model.rig.update(&self.params, &self.part_opacity, model.framed_area(), &mut self.pose);
        model.rig.sequence(&self.pose, &mut self.seq);
    }
}

/// 取景范围在 w×h 的画面里铺满、居中、底边对齐
fn framing(model: &Model, w: usize, h: usize) -> View {
    framing_in(model, [0.0, 0.0, w as f32, h as f32])
}

/// 取景范围在画面里的 (x, y, w, h) 这个框（可以落在小数像素上）里铺满、居中、底边对齐
fn framing_in(model: &Model, [x, y, w, h]: [f32; 4]) -> View {
    let [x0, y0, x1, y1] = model.bounds;
    let (bw, bh) = ((x1 - x0).max(1.0), (y1 - y0).max(1.0));
    let scale = (w / bw).min(h / bh);
    View { scale, dx: x + (w - bw * scale) * 0.5 - x0 * scale, dy: y + h - bh * scale - y0 * scale }
}

/// 把实例此刻的样子画成 w×h 的 BGRA 图（不预乘 alpha）：取景范围铺满、居中、底边对齐。贴图读不回来时全透明
pub fn render(model: &Model, puppet: &Puppet, w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w.max(1) as usize, h.max(1) as usize);
    let Some(textures) = model.pixels() else { return vec![0; w * h * 4] };
    let view = framing(model, w, h);
    let mut held = puppet.lods.lock().unwrap_or_else(PoisonError::into_inner);
    raster::render_bgra(&model.rig, &puppet.pose, &textures, &puppet.seq, view, w, h, &mut held)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_paths_are_rejected() {
        assert_eq!(safe_rel("motions\\a.motion3.json"), Some(PathBuf::from("motions/a.motion3.json")));
        assert_eq!(safe_rel("./m.moc3"), Some(PathBuf::from("m.moc3")));
        assert_eq!(safe_rel("a/./b//c.png"), Some(PathBuf::from("a/b/c.png")));
        assert!(safe_rel("./").is_none());
        assert!(safe_rel("../x.moc3").is_none());
        assert!(safe_rel("/etc/passwd").is_none());
        assert!(safe_rel("a/../../b").is_none());
        assert!(safe_rel("").is_none());
        let m: Value = serde_json::from_str(r#"{"FileReferences":{"Moc":"m.moc3","Textures":["t/0.png"],"Motions":{"Idle":[{"File":"../evil.motion3.json"}]}}}"#).unwrap();
        assert!(referenced_files(&m).is_err());
        let m: Value = serde_json::from_str(r#"{"FileReferences":{"Moc":"m.moc3","Textures":["t/0.png","t/0.png"],"Physics":"p.json"}}"#).unwrap();
        assert_eq!(referenced_files(&m).unwrap().len(), 3);
    }

    /// BOM 不影响解析；要有 FileReferences 与 Moc。Cubism 2 的 model.json 说明不支持
    #[test]
    fn manifests_are_read_leniently() {
        assert_eq!(parse_json(b"\xef\xbb\xbf{\"a\":1}").unwrap()["a"], 1);
        assert!(parse_json(b"\xef\xbb").is_err());
        let dir = std::env::temp_dir().join(format!("silky-l2d-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = |text: &[u8]| {
            let p = dir.join("model3.json");
            std::fs::write(&p, text).unwrap();
            read_manifest(&p)
        };
        assert!(read(b"\xef\xbb\xbf{\"FileReferences\":{\"Moc\":\"m.moc3\"}}").is_ok());
        assert!(read(br#"{"Version":3,"FileReferences":{"Moc":"m.moc3"}}"#).is_ok_and(|v| manifest_moc(&v) == Some("m.moc3")));
        assert!(read(br#"{"Version":3,"FileReferences":{}}"#).is_err_and(|e| e.contains("没有 Moc")));
        assert!(read(br#"{"model":"m.moc"}"#).is_err_and(|e| e == CUBISM2));
        assert!(read(br#"{}"#).is_err_and(|e| e == CUBISM2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 贴图列表里不是字符串的项不能被跳过：后面的贴图会全错一位
    #[test]
    fn a_broken_texture_entry_is_an_error() {
        let Some((json, dir)) = sample_with_manifest("textures", r#"{"Moc":"m.moc3","Textures":[1,"t.png"]}"#) else { return };
        let e = Model::load(&json).err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(e.is_some_and(|e| e.contains("不是字符串")));
    }

    /// 带 BOM 的 pose3.json：部件切换照样生效（Windows 上保存的常带 BOM，曾经被整个丢掉，动作换手臂时两套手臂的显示都不变）
    #[test]
    fn side_files_with_a_bom_are_used() {
        let Some((json, dir)) = sample_with_manifest("bom", r#"{"Moc":"m.moc3","Textures":["t.png"],"Pose":"pose3.json"}"#) else { return };
        std::fs::write(dir.join("pose3.json"), b"\xef\xbb\xbf{\"Type\":\"Live2D Pose\",\"Groups\":[]}").unwrap();
        let model = Model::load(&json).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(model.pose.is_some());
    }

    /// 没有 Idle 这个组时，idle01、Idle_2 这样的组都算待机动作；有 idle 时只用它
    #[test]
    fn idle_groups_fall_back_to_the_prefix() {
        let motion = |dir: &Path| std::fs::write(dir.join("a.json"), r#"{"Version":3,"Meta":{"Duration":1},"Curves":[]}"#).unwrap();
        let list = r#"[{"File":"a.json"}]"#;
        let refs = format!(r#"{{"Moc":"m.moc3","Textures":["t.png"],"Motions":{{"idle01":{list},"Idle_2":{list},"tap":{list}}}}}"#);
        let Some((json, dir)) = sample_with_manifest("idle", &refs) else { return };
        motion(&dir);
        let model = Model::load(&json).unwrap();
        assert_eq!(model.idle.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
        let refs = format!(r#"{{"Moc":"m.moc3","Textures":["t.png"],"Motions":{{"idle01":{list},"IDLE":{list}}}}}"#);
        let (json, dir) = sample_with_manifest("idle2", &refs).unwrap();
        motion(&dir);
        let model = Model::load(&json).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(model.idle.len(), 1);
    }

    /// 大小声称 0、读起来没完的文件（/proc 底下有这样的）：以实际读到的为准
    #[cfg(target_os = "linux")]
    #[test]
    fn file_limit_holds_for_files_that_report_no_size() {
        let p = Path::new("/proc/self/pagemap");
        if std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == 0) {
            let _ = read_limited(p, 4096, "测试").map(|b| assert!(b.len() <= 4096));
        }
    }

    /// 一个模型目录：样例 Mao 的 .moc3（m.moc3）与一张贴图（t.png），外加调用方写的 FileReferences。
    /// 返回 model3.json 的路径；没有样例（或没有 Core）时为 None
    fn sample_with_manifest(name: &str, refs: &str) -> Option<(PathBuf, PathBuf)> {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d/Mao");
        if !sample.exists() || !cfg!(cubism_core) {
            return None;
        }
        let dir = std::env::temp_dir().join(format!("silky-rig-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(sample.join("Mao.moc3"), dir.join("m.moc3")).unwrap();
        std::fs::copy(sample.join("Mao.2048/texture_00.png"), dir.join("t.png")).unwrap();
        std::fs::write(dir.join("model3.json"), format!(r#"{{"Version":3,"FileReferences":{refs}}}"#)).unwrap();
        Some((dir.join("model3.json"), dir))
    }

    /// 动作的总量到了上限之后不再读：一万组都引用同一个大文件，读入不至于一遍遍地读它
    #[test]
    fn motion_budget_stops_reading() {
        let groups: Vec<String> = (0..10_000).map(|i| format!(r#""g{i}":[{{"File":"big.json"}}]"#)).collect();
        let refs = format!(r#"{{"Moc":"m.moc3","Textures":["t.png"],"Motions":{{{}}}}}"#, groups.join(","));
        let Some((json, dir)) = sample_with_manifest("motions", &refs) else { return };
        std::fs::write(dir.join("big.json"), format!(r#"{{"Curves":[],"Pad":"{}"}}"#, "x".repeat(motion::MAX_MOTION_BYTES - 64))).unwrap();
        let model = Model::load(&json);
        let _ = std::fs::remove_dir_all(&dir);
        let groups = model.unwrap().motion_groups().count() as u64;
        assert!(groups * (motion::MAX_MOTION_BYTES as u64) <= MAX_MOTIONS_BYTES + motion::MAX_MOTION_BYTES as u64, "读了 {groups} 组");
    }

    /// 官方样例 Mao（scripts/fetch_live2d_samples.sh 取来，不随源码发布）；没有 Core 时读不了，跳过
    fn sample_path() -> Option<PathBuf> {
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d/Mao/Mao.model3.json")).filter(|p| p.exists() && cfg!(cubism_core))
    }

    /// 连续演很久（144 帧，一个星期）：呼吸还在动。f32 的时钟到这里一帧的时间已经加不上去了
    #[test]
    fn long_running_clock_keeps_moving() {
        let Some(path) = sample_path() else { return };
        let model = Model::load(&path).unwrap();
        let mut p = Puppet::new(&model);
        let breath = p.named.breath.expect("样例模型有呼吸参数");
        let week = 7.0 * 86400.0;
        assert_eq!(week as f32 + 1.0 / 144.0, week as f32);
        p.time = week;
        let mut seen = Vec::new();
        for _ in 0..144 {
            p.update(&model, 1.0 / 144.0);
            seen.push(p.params[breath]);
        }
        assert!(seen.windows(2).all(|w| w[0] != w[1]), "每一帧都在动");
    }

    /// 测试模型（见 sample_path）：能读、能动、能画出人来
    #[test]
    fn sample_model_loads_and_renders() {
        let Some(path) = sample_path() else { return };
        let model = Model::load(&path).unwrap();
        assert!(model.drawable_count() > 10);
        let mut p = Puppet::new(&model);
        for _ in 0..30 {
            p.update(&model, 1.0 / 30.0);
        }
        let (w, h) = (200, (200.0 / model.aspect()) as u32);
        let img = render(&model, &p, w, h);
        let opaque = img.as_chunks::<4>().0.iter().filter(|px| px[3] > 128).count();
        assert!(opaque > (w * h) as usize / 10, "人物应该占画面相当一部分：{opaque}");
    }

    /// 由前往后画（只有普通混合时）与由后往前叠的结果一样，只差整数舍入；分成几个线程画也一样
    #[test]
    fn front_to_back_matches_back_to_front() {
        let Some(path) = sample_path() else { return };
        let model = Model::load(&path).unwrap();
        let mut p = Puppet::new(&model);
        for _ in 0..30 {
            p.update(&model, 1.0 / 30.0);
        }
        // 足够大，会分到几个线程上
        let (w, h) = (400, (400.0 / model.aspect()) as usize);
        let view = framing(&model, w, h);
        let textures = model.pixels().unwrap();
        let a = raster::render(&model.rig, &p.pose, &textures, &p.seq, view, w, h, &mut Vec::new());
        let b = raster::render_back_to_front(&model.rig, &p.pose, &textures, &p.seq, view, w, h, &mut Vec::new());
        let worst = a.iter().zip(&b).flat_map(|(x, y)| (0..4).map(move |i| (x.to_le_bytes()[i]).abs_diff(y.to_le_bytes()[i]))).max().unwrap();
        assert!(worst <= 3, "相差 {worst} 级");
    }
}

#[cfg(test)]
#[path = "idle_probe_test.rs"]
mod idle_probe_test;
