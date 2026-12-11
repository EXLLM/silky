//! 背景图的光影：给页面背景图估出深度，交给 gpu::RelightDraw 按设置里的那盏灯打光（着色器见 silky_sky 的 relight.rs）。
//!
//! - 模型：Depth Anything V2 Small（silky_depth，自己写的 WGSL 在显卡上推理）。应用不下载任何东西：用户自己下好权重（depth_anything_v2_vits.safetensors，约 100 MB），在设置里导入（见 pick_model），核对过再复制到数据目录的 models 下；
//! - 深度：每张图估一次（后台线程，读权重、建设备加推理约半秒），存成图旁边的 16 位灰度 PNG（`<图>.depth2.png`），之后直接读。
//!   换掉、移除背景图时一并删掉。以前 candle 在 CPU 上估的（`<图>.depth.png`：图拉成正方形、最近邻放大，有块状网格）读到时删掉重估；
//! - 视觉小说的立绘也用它分层（silky_sky 的 sprite.rs，见 vn_cast.rs）：只在本机已经有模型时估，不为它去下载；
//!   存成立绘旁边的 `<图>.cast-depth.png`（估的是去掉透明边、铺在中灰上的那一块，与背景图的分开存）；
//! - 同一时刻只估一张（背景图、立绘共用一把锁）。模型用完就放掉（显卡上的权重与中间结果要占两百来 MB 显存，再估时重读只要几百毫秒）；
//! - 显卡不支持计算着色器（老的 GLES 3.0 手机）时报出来

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use silky_flat::{Fx, Pick, Str, Task};

use crate::data::store::model_dir;
use crate::i18n::{tr, trf};
use crate::view::World;

/// 导入后的文件名：jeroenvlek/depth-anything-v2-safetensors 里的 depth_anything_v2_vits.safetensors（原版命名，编码器是深度任务微调过的，Apache-2.0）
const MODEL_FILE: &str = "depth_anything_v2_vits.safetensors";
/// 导入的文件的大小上限（ViT-S 的权重约 100 MB）：再大的不是这个模型，不读
const MODEL_MAX_BYTES: u64 = 200 << 20;
/// 深度图的长边（模型输入的短边就是这么大，再大也没有更多细节）
const DEPTH_EDGE: f32 = 518.0;
/// 同时记着几张图的深度
const KEEP: usize = 6;
/// 同一时刻只估一张：显卡上的权重与中间结果要占两百来 MB 显存
static ESTIMATING: Mutex<()> = Mutex::new(());

/// 一张图的深度
#[derive(Clone, Debug)]
pub(crate) struct DepthMap {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// 0 最远、1 最近，按行
    pub(crate) values: Vec<f32>,
    /// 光影要的深度纹理：磨深度要做一遍模糊，在读入、估出深度的后台线程上一并做好，画的时候只管上传
    pub(crate) relight: silky_sky::RelightDepth,
}

impl DepthMap {
    fn new(width: u32, height: u32, values: Vec<f32>) -> Self {
        let relight = silky_sky::RelightDepth::new(width, height, &values);
        Self { width, height, values, relight }
    }
}

enum DepthState {
    Working,
    /// 本机还没有模型，等用户导入（见 pick_model）
    NeedModel,
    /// 估好的深度与估好（读好）的时刻：光影从这时淡入
    Ready(Arc<DepthMap>, Instant),
    Failed(Str),
}

/// 导入模型的进展（选文件、核对、复制）
enum Import {
    Idle,
    Running,
    Failed(Str),
}

/// 设置里显示的进展
pub(crate) struct LightStatus {
    pub(crate) text: Str,
    pub(crate) error: bool,
    /// 给“导入模型”按钮：本机没有模型，或者上一次导入没成
    pub(crate) import: bool,
    /// 导入正在进行：按钮显示“导入中…”
    pub(crate) busy: bool,
}

pub(crate) struct BgLight {
    import: Import,
    depths: Vec<(String, DepthState)>,
    busy: bool,
    _pick: Option<Task<()>>,
    _import: Option<Task<()>>,
    _job: Option<Task<()>>,
}

fn model_path() -> Option<PathBuf> {
    model_dir().map(|d| d.join(MODEL_FILE))
}

/// 深度图存在原图旁边
pub(crate) fn depth_cache(image: &Path) -> PathBuf {
    let mut name = image.as_os_str().to_owned();
    name.push(".depth2.png");
    PathBuf::from(name)
}

/// 以前 candle 估的深度图（见模块说明）
fn stale_cache(image: &Path) -> PathBuf {
    let mut name = image.as_os_str().to_owned();
    name.push(".depth.png");
    PathBuf::from(name)
}

/// 删掉这张图的深度图（换掉、移除背景图时）
pub(crate) fn remove_depth(image: &Path) {
    let _ = std::fs::remove_file(depth_cache(image));
    let _ = std::fs::remove_file(stale_cache(image));
}

fn read_cache(path: &Path) -> Option<DepthMap> {
    let img = image::open(path).ok()?.to_luma16();
    let (width, height) = img.dimensions();
    (width > 1 && height > 1).then(|| DepthMap::new(width, height, img.as_raw().iter().map(|&v| f32::from(v) / 65535.0).collect()))
}

fn write_cache(path: &Path, d: &DepthMap) -> Result<(), String> {
    let px: Vec<u16> = d.values.iter().map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16).collect();
    let img = image::ImageBuffer::<image::Luma<u16>, _>::from_raw(d.width, d.height, px).ok_or(tr("深度图的尺寸不对"))?;
    // 先写到临时文件再改名：写到一半退出不会留下坏的缓存
    let tmp = path.with_extension("tmp.png");
    img.save(&tmp).map_err(|e| trf("存不下深度图：{}", &[&e]))?;
    std::fs::rename(&tmp, path).map_err(|e| trf("存不下深度图：{}", &[&e]))
}

/// 后台线程里：读缓存，没有就用模型估一次再存起来。本机还没有模型时为 Ok(None)
fn depth_for(image: &Path) -> Result<Option<DepthMap>, String> {
    let cache = depth_cache(image);
    if let Some(d) = read_cache(&cache) {
        return Ok(Some(d));
    }
    let _ = std::fs::remove_file(stale_cache(image));
    estimate(image, &cache)
}

fn estimate(image: &Path, cache: &Path) -> Result<Option<DepthMap>, String> {
    let Some(model) = model_path().filter(|p| p.is_file()) else { return Ok(None);
    };
    let src = crate::media::backdrop::load(image)?;
    run_model(&model, src, cache).map(Some)
}

/// 后台线程里：立绘（不透明的那一块，w×h 的 RGB）的深度。读缓存（宽高比对不上的不要），没有就估一次再存起来；
/// 本机还没有模型时为 Ok(None)，不去下载
pub(crate) fn sprite_depth(image: &Path, w: u32, h: u32, rgb: Vec<u8>) -> Result<Option<DepthMap>, String> {
    let cache = crate::data::cast_import::sprite_depth_cache(image);
    let aspect = w as f32 / h.max(1) as f32;
    if let Some(d) = read_cache(&cache).filter(|d| (d.width as f32 / d.height as f32 - aspect).abs() < 0.02 * aspect) {
        return Ok(Some(d));
    }
    let Some(model) = model_path().filter(|p| p.is_file()) else { return Ok(None);
    };
    let src = image::RgbImage::from_raw(w, h, rgb).ok_or(tr("立绘的尺寸不对"))?;
    run_model(&model, Box::new(image::DynamicImage::ImageRgb8(src)), &cache).map(Some)
}

/// 按原版的做法保持宽高比缩放（短边 518、双三次），估出来的拉成长边 DEPTH_EDGE
fn run_model(model: &Path, src: impl std::ops::Deref<Target = image::DynamicImage>, cache: &Path) -> Result<DepthMap, String> {
    let _one = ESTIMATING.lock().unwrap_or_else(PoisonError::into_inner);
    let (w, h) = (src.width().max(1) as f32, src.height().max(1) as f32);
    let k = DEPTH_EDGE / w.max(h);
    let out = [((w * k).round() as u32).max(2), ((h * k).round() as u32).max(2)];
    let size = silky_depth::input_size(src.width(), src.height());
    let rgb = src.resize_exact(size.0, size.1, image::imageops::FilterType::CatmullRom).to_rgb8();
    drop(src);
    let net = silky_depth::Model::load(model).map_err(|e| trf("读不了深度模型：{}", &[&e]))?;
    let d = net.estimate(rgb.as_raw(), size, out)?;
    let d = DepthMap::new(d.width, d.height, d.values);
    write_cache(cache, &d)?;
    Ok(d)
}

/// 后台线程里：核对用户选的文件是不是这个模型的权重，是的话复制进数据目录的 models（先写临时文件再改名）。
/// 权重是纯数据（不执行任何代码），所以校验就是解析一遍：头、张量的形状、推理要用的张量都对得上才收
fn install_model(src: &Path) -> Result<(), String> {
    let len = std::fs::metadata(src).map_err(|e| trf("读不了这个文件：{}", &[&e]))?.len();
    if len > MODEL_MAX_BYTES {
        return Err(trf("文件太大（{} MB）：Depth Anything V2 Small 的权重约 100 MB", &[&(len >> 20)]));
    }
    let bytes = std::fs::read(src).map_err(|e| trf("读不了这个文件：{}", &[&e]))?;
    silky_depth::check(&bytes).map_err(|e| trf("不是 Depth Anything V2 Small 的权重：{}", &[&e]))?;
    let path = model_path().ok_or(tr("这台设备上没有可写的数据目录"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| trf("建不了模型目录：{}", &[&e]))?;
    }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, &bytes).map_err(|e| trf("存不下模型：{}", &[&e]))?;
    std::fs::rename(&tmp, &path).map_err(|e| trf("存不下模型：{}", &[&e]))
}

impl BgLight {
    pub(crate) fn new() -> Self {
        Self { import: Import::Idle, depths: Vec::new(), busy: false, _pick: None, _import: None, _job: None }
    }

    #[cfg(test)]
    pub(in crate::view) fn fixture_depth(&mut self, path: &str, ready: bool) {
        let state = if ready {
            let values = (0..64).map(|n| (n % 8) as f32 / 7.0).collect();
            DepthState::Ready(Arc::new(DepthMap::new(8, 8, values)), silky_flat::now())
        } else {
            DepthState::Working
        };
        self.depths.retain(|(key, _)| key != path);
        self.depths.push((path.to_owned(), state));
    }

    /// path 这张图的深度与它好了的时刻。还没有时在后台开始估；本机没有模型时等用户导入（见 pick_model）
    pub(crate) fn depth(&mut self, path: &str, fx: &mut Fx<World>) -> Option<(Arc<DepthMap>, Instant)> {
        if path.is_empty() {
            return None;
        }
        match self.depths.iter().find(|(p, _)| p == path).map(|(_, s)| s) {
            Some(DepthState::Ready(d, at)) => return Some((d.clone(), *at)),
            Some(_) => {}
            None if !self.busy => self.start_job(path, fx),
            None => {}
        }
        None
    }

    fn start_job(&mut self, path: &str, fx: &mut Fx<World>) {
        self.busy = true;
        if self.depths.len() >= KEEP {
            if let Some(i) = self.depths.iter().position(|(_, s)| !matches!(s, DepthState::Working)) {
                self.depths.remove(i);
            }
        }
        self.depths.push((path.to_owned(), DepthState::Working));
        let key = path.to_owned();
        let p = PathBuf::from(path);
        let job = fx.bg(async move { depth_for(&p) });
        let post = fx.post();
        self._job = Some(fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, _| {
                let me = &mut w.bg_light;
                me.busy = false;
                let state = match r {
                    Ok(Some(d)) => DepthState::Ready(Arc::new(d), silky_flat::now()),
                    Ok(None) => DepthState::NeedModel,
                    Err(e) => DepthState::Failed(e.into()),
                };
                if let Some(slot) = me.depths.iter_mut().find(|(p, _)| *p == key) {
                    slot.1 = state;
                }
            });
        }));
    }

    /// 设置里的“导入模型”：弹出系统的文件选择框（取消就什么也不做），选中后在后台核对、复制进数据目录
    pub(crate) fn pick_model(&mut self, fx: &mut Fx<World>) {
        if matches!(self.import, Import::Running) {
            return;
        }
        self.import = Import::Running;
        let picked = fx.pick(Pick::File, tr("导入深度模型"));
        let post = fx.post();
        self._pick = Some(fx.spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                Err(e) => {
                    let msg = trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]);
                    post.send(move |w: &mut World, _| w.bg_light.import = Import::Failed(msg.into()));
                    return;
                }
                // 取消了选择
                _ => None,
            };
            post.send(move |w: &mut World, fx| match path {
                Some(path) => w.bg_light.install(path, fx),
                None => w.bg_light.import = Import::Idle,
            });
        }));
    }

    /// 后台核对、复制选中的文件（见 install_model）；成功后等着的几张图从头再估
    fn install(&mut self, src: PathBuf, fx: &mut Fx<World>) {
        self.import = Import::Running;
        let job = fx.bg(async move { install_model(&src) });
        let post = fx.post();
        self._import = Some(fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, _| {
                let me = &mut w.bg_light;
                match r {
                    Ok(()) => {
                        me.import = Import::Idle;
                        me.depths.retain(|(_, s)| !matches!(s, DepthState::NeedModel));
                    }
                    Err(e) => me.import = Import::Failed(e.into()),
                }
            });
        }));
    }

    /// 估深度失败的从头再来（设置里的“重试”）
    pub(crate) fn retry(&mut self) {
        self.depths.retain(|(_, s)| !matches!(s, DepthState::Failed(_)));
    }

    /// 这几张图（空串为没有图）此刻的进展，都好了时为 None
    pub(crate) fn status(&self, paths: &[&str]) -> Option<LightStatus> {
        let paths: Vec<&str> = paths.iter().copied().filter(|p| !p.is_empty()).collect();
        if paths.is_empty() {
            return Some(LightStatus { text: tr("页面还没有背景图：在“背景图片”里导入一张").into(), error: false, import: false, busy: false });
        }
        let state = |p: &str| self.depths.iter().find(|(q, _)| q == p).map(|(_, s)| s);
        match &self.import {
            Import::Running => return Some(LightStatus { text: tr("正在导入深度模型…").into(), error: false, import: true, busy: true }),
            Import::Failed(e) => return Some(LightStatus { text: e.clone(), error: true, import: true, busy: false }),
            Import::Idle => {}
        }
        if paths.iter().any(|p| matches!(state(p), Some(DepthState::NeedModel))) {
            let text = tr("还没有深度模型：请自己到 Hugging Face 的 jeroenvlek/depth-anything-v2-safetensors 下载 Depth Anything V2 Small 的权重 depth_anything_v2_vits.safetensors（Apache-2.0），再用“导入模型”选进来。Base、Large 版是 CC-BY-NC（不可商用），这里不支持");
            return Some(LightStatus { text: text.into(), error: false, import: true, busy: false });
        }
        if let Some(DepthState::Failed(e)) = paths.iter().filter_map(|p| state(p)).find(|s| matches!(s, DepthState::Failed(_))) {
            return Some(LightStatus { text: trf("估算深度失败：{}", &[&e]).into(), error: true, import: false, busy: false });
        }
        if paths.iter().any(|p| !matches!(state(p), Some(DepthState::Ready(..)))) {
            return Some(LightStatus { text: tr("正在估算背景图的深度…").into(), error: false, import: false, busy: false });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_sits_next_to_the_image() {
        assert_eq!(depth_cache(Path::new("/d/bg-chat-1.webp")), PathBuf::from("/d/bg-chat-1.webp.depth2.png"));
        assert_eq!(stale_cache(Path::new("/d/bg-chat-1.webp")), PathBuf::from("/d/bg-chat-1.webp.depth.png"));
    }

    #[test]
    fn cache_round_trips() {
        let dir = std::env::temp_dir().join(format!("silky-depth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.depth.png");
        let d = DepthMap::new(3, 2, vec![0.0, 0.25, 0.5, 0.75, 1.0, 0.1]);
        write_cache(&path, &d).unwrap();
        let back = read_cache(&path).unwrap();
        assert_eq!((back.width, back.height), (3, 2));
        assert!(back.values.iter().zip(&d.values).all(|(a, b)| (a - b).abs() < 1e-4));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 导入时不是这个模型的（乱写的、不存在的）一律不收，数据目录里不会多出东西
    #[test]
    fn import_rejects_what_is_not_the_model() {
        let dir = std::env::temp_dir().join(format!("silky-depth-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let junk = dir.join("junk.safetensors");
        std::fs::write(&junk, b"not a model at all").unwrap();
        assert!(install_model(&junk).is_err());
        assert!(install_model(&dir.join("missing.safetensors")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
