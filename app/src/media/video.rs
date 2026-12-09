//! 视频背景：导入、封面、播放。
//!
//! - 解码交给系统里的 FFmpeg（另起 ffprobe / ffmpeg 进程）：容器、编码五花八门，自己解不现实。没装时导入、播放都直接报出来；
//! - 导入：ffprobe 校验是视频、有画面，原样复制进数据目录（`bg-….mp4`），首帧另存一张封面（`<视频>.poster.jpg`）。
//!   封面走背景图的那一套（预览、换图的抽屉式过渡、视觉小说帘幕的淡入、背景虚化），播放时视频盖在封面上：
//!   第一帧与封面一模一样，接上看不出来；
//! - 播放：ffmpeg 按显示框此刻的设备像素尺寸裁剪缩放好（cover，不放大，像素数封顶），裸 YUV 4:2:0（limited range）从管道读回，
//!   后台线程按帧率交出最新一帧，显卡那边（gpu/video.rs）每次画的时候换进三张平面贴图、按色彩矩阵转成 RGB。
//!   不让 ffmpeg 转 RGBA：管道与上传每像素 1.5 字节而不是 4，ffmpeg 少一遍逐像素的色彩转换，缩放也只在四分之一大的色度上做；
//!   矩阵按 ffprobe 报的 color_space 选（报不出来按分辨率猜：高清 BT.709、标清 BT.601，与常见播放器一致；
//!   原来让 ffmpeg 转 RGBA 时没标的一律按 BT.601，高清视频偏色）。循环播放、没有声音；
//! - 没人要画面（窗口最小化、背景被盖住）一会儿之后停在当前帧不读：ffmpeg 写不进管道也就跟着停，不占 CPU；
//!   停得久了整个进程退掉，再要时从停下的地方接着播（见 Player::stopped）；
//! - 只认本地文件与几种常见的容器：内容其实是播放列表之类的文件不会让 ffmpeg 去读别的文件、连网

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use image::codecs::jpeg::JpegEncoder;
use image::DynamicImage;

use crate::i18n::{tr, trf};
use crate::media::backdrop::{self, Imported};

/// 按扩展名认作视频的文件（GIF 照旧按图片导入，只取第一帧）
pub(crate) const EXTENSIONS: [&str; 7] = ["mp4", "m4v", "mov", "webm", "mkv", "avi", "ogv"];
/// 待导入文件的大小上限
const MAX_FILE_BYTES: u64 = 2 << 30;
/// 解码出的画面最多这么多像素：4K 屏铺满的话，管道里一秒要过 1 GB，再一帧帧传给显卡
const MAX_PIXELS: f64 = 2560.0 * 1440.0;
/// 帧率上限：再高背景上也看不出来，只是白占 CPU
const MAX_FPS: f64 = 60.0;
/// ffprobe 报不出帧率时按这个放
const FALLBACK_FPS: f64 = 30.0;
/// 这么久没人要画面就停在当前帧（见模块说明）
const PAUSE_AFTER: Duration = Duration::from_millis(600);
/// 停了这么久就把 ffmpeg 退掉
const QUIT_AFTER: Duration = Duration::from_secs(20);
/// 落后这么多就不追了，从当前帧重新计时（刚从暂停里出来、机器卡了一下）
const MAX_LAG: Duration = Duration::from_millis(250);
/// 封面的 JPEG 质量
const POSTER_QUALITY: u8 = 92;
/// 允许的容器（ffmpeg 的 demuxer 名）
const FORMATS: &str = "mov,matroska,webm,avi,ogg";
/// 错误信息最多留这么长
const MAX_ERROR: usize = 300;

pub(crate) fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// 视频旁边存着的封面（首帧）
pub(crate) fn poster_path(video: &Path) -> PathBuf {
    let mut name = video.file_name().unwrap_or_default().to_os_string();
    name.push(".poster.jpg");
    video.with_file_name(name)
}

fn tool(name: &str) -> Command {
    let mut c = Command::new(name);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：不弹出控制台窗口
        c.creation_flags(0x0800_0000);
    }
    c
}

/// 只读本地文件、只认 FORMATS 里的容器（见模块说明）
fn source_args(c: &mut Command) -> &mut Command {
    c.args(["-v", "error", "-protocol_whitelist", "file", "-format_whitelist", FORMATS])
}

/// 交给 ffmpeg 的输入：明确走 file 协议，文件名里的冒号、开头的减号都不会被当成别的
fn input(path: &Path) -> OsString {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut s = OsString::from("file:");
    s.push(path);
    s
}

fn spawn_error(name: &str, e: &std::io::Error) -> String {
    // 手机上装不了命令行的 FFmpeg（iOS 也不许起子进程）：不叫用户去装
    if cfg!(any(target_os = "android", target_os = "ios")) {
        tr("这个平台不支持视频背景，请选图片").to_owned()
    } else if e.kind() == std::io::ErrorKind::NotFound {
        trf("没有找到 {}：视频背景要用 FFmpeg 解码，请先安装（能在命令行里直接运行 {}）", &[&name, &name])
    } else {
        trf("无法运行 {}：{}", &[&name, &e])
    }
}

/// 输出里最后一行非空的（ffmpeg 的错误信息）
fn last_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.chars().take(MAX_ERROR).collect()
}

/// 视频的帧率与时长（秒，报不出来时为 0），以及画面的 YUV 怎么换成 RGB
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Info {
    pub(crate) fps: f64,
    pub(crate) duration: f64,
    pub(crate) colors: Colors,
}

/// YUV → RGB 的矩阵系数（Kr、Kb）。取值范围总是 limited（16..235、16..240）：解码时让 ffmpeg 换好
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Colors {
    kr: f32,
    kb: f32,
}

impl Colors {
    pub(crate) const BT601: Self = Self { kr: 0.299, kb: 0.114 };
    pub(crate) const BT709: Self = Self { kr: 0.2126, kb: 0.0722 };
    pub(crate) const BT2020: Self = Self { kr: 0.2627, kb: 0.0593 };

    /// ffprobe 报的 color_space；没标（unknown、空）的按画面高度猜
    fn from_probe(space: &str, height: u32) -> Self {
        match space {
            "bt709" => Self::BT709,
            "bt2020nc" | "bt2020c" => Self::BT2020,
            "smpte170m" | "bt470bg" | "fcc" | "smpte240m" => Self::BT601,
            _ if height >= 720 => Self::BT709,
            _ => Self::BT601,
        }
    }

    /// 贴图读出的 (Y, U, V, 1)（各 0..1）乘这三行得 R、G、B（含 limited range 的展开）
    pub(crate) fn matrix(&self) -> [[f32; 4]; 3] {
        let (kr, kb) = (self.kr, self.kb);
        let kg = 1.0 - kr - kb;
        let ys = 255.0 / 219.0;
        let cs = 255.0 / 224.0;
        let (y0, c0) = (16.0 / 255.0, 128.0 / 255.0);
        // R = Y' + 2(1−Kr)·Cr，G = Y' − 2Kb(1−Kb)/Kg·Cb − 2Kr(1−Kr)/Kg·Cr，B = Y' + 2(1−Kb)·Cb
        let row = |cb: f32, cr: f32| [ys, cb * cs, cr * cs, -y0 * ys - (cb + cr) * cs * c0];
        [row(0.0, 2.0 * (1.0 - kr)), row(-2.0 * kb * (1.0 - kb) / kg, -2.0 * kr * (1.0 - kr) / kg), row(2.0 * (1.0 - kb), 0.0)]
    }
}

pub(crate) fn probe(path: &Path) -> Result<Info, String> {
    let out = source_args(&mut tool("ffprobe"))
        .args(["-select_streams", "v:0", "-show_entries", "stream=avg_frame_rate,r_frame_rate,height,color_space:format=duration", "-of", "default=noprint_wrappers=1"])
        .arg(input(path))
        .output()
        .map_err(|e| spawn_error("ffprobe", &e))?;
    if !out.status.success() {
        return Err(trf("不是可识别的视频：{}", &[&(last_line(&out.stderr))]));
    }
    parse_probe(&String::from_utf8_lossy(&out.stdout))
}

/// “30000/1001” 这样的帧率
fn rate(s: &str) -> Option<f64> {
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let v = n.trim().parse::<f64>().ok()? / d.trim().parse::<f64>().ok()?;
    (v.is_finite() && v > 0.0).then_some(v)
}

fn parse_probe(text: &str) -> Result<Info, String> {
    let (mut avg, mut r, mut duration, mut stream) = (None, None, None, false);
    let (mut height, mut space) = (0, "");
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue;
        };
        match k.trim() {
            "avg_frame_rate" => (stream, avg) = (true, rate(v)),
            "r_frame_rate" => (stream, r) = (true, rate(v)),
            "height" => height = v.trim().parse().unwrap_or(0),
            "color_space" => space = v.trim(),
            "duration" => duration = v.trim().parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0),
            _ => {}
        }
    }
    if !stream {
        return Err(tr("文件里没有视频画面").into());
    }
    let fps = avg.or(r).unwrap_or(FALLBACK_FPS).clamp(1.0, MAX_FPS);
    Ok(Info { fps, duration: duration.unwrap_or(0.0), colors: Colors::from_probe(space, height) })
}

/// 用 ffmpeg 取出首帧（已按旋转信息转正），长边按背景图的上限缩小。附件的视频封面也用它（不另存文件）
pub(crate) fn grab_poster(video: &Path) -> Result<DynamicImage, String> {
    let out = source_args(&mut tool("ffmpeg"))
        .arg("-nostdin")
        .arg("-i")
        .arg(input(video))
        .args(["-an", "-sn", "-dn", "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])
        .output()
        .map_err(|e| spawn_error("ffmpeg", &e))?;
    if !out.status.success() || out.stdout.is_empty() {
        let why = last_line(&out.stderr);
        return Err(if why.is_empty() { tr("视频无法解码").into() } else { trf("视频无法解码：{}", &[&why]) });
    }
    let (image, _) = backdrop::decode(&out.stdout)?;
    Ok(backdrop::limit(image).0)
}

fn save_poster(video: &Path, image: &DynamicImage) -> Result<(), String> {
    let mut data = Vec::new();
    DynamicImage::ImageRgb8(image.to_rgb8())
        .write_with_encoder(JpegEncoder::new_with_quality(&mut data, POSTER_QUALITY))
        .map_err(|e| trf("封面编码失败：{}", &[&e]))?;
    crate::data::store::write_atomic(&poster_path(video), &data).map_err(|e| trf("保存失败：{}", &[&e]))
}

/// 视频的封面。封面文件没了（手动改过设置、被删了）就重新取一张存下
pub(crate) fn load_poster(video: &Path) -> Result<DynamicImage, String> {
    let poster = poster_path(video);
    if poster.is_file() {
        if let Ok(image) = backdrop::decode_file(&poster) {
            return Ok(image);
        }
    }
    if !video.is_file() {
        return Err(tr("视频文件不见了").into());
    }
    let image = grab_poster(video)?;
    let _ = save_poster(video, &image);
    Ok(image)
}

/// 复制到 to：先写临时文件再改名，复制到一半失败不留半截文件；复制品只有自己能读
fn copy_atomic(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        crate::data::store::create_private_dir(dir)?;
    }
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = to.with_file_name(name);
    let _ = std::fs::remove_file(&tmp);
    let r = std::fs::copy(from, &tmp).and_then(|_| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, to)
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// 导入一段视频：校验后原样复制成 dir 里的 `<stem>.<扩展名>`，旁边存上封面。返回的图是封面
pub(crate) fn import_as(src: &Path, dir: &Path, stem: &str) -> Result<Imported, String> {
    let meta = std::fs::metadata(src).map_err(|e| trf("读取失败：{}", &[&e]))?;
    // 只认普通文件：命名管道、设备文件交给 ffprobe 会一直等下去
    if !meta.is_file() {
        return Err(tr("不是视频文件").into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(trf("视频太大（超过 {} GB）", &[&(MAX_FILE_BYTES >> 30)]));
    }
    probe(src)?;
    let image = grab_poster(src)?;
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_ascii_lowercase();
    let path = dir.join(format!("{stem}.{ext}"));
    copy_atomic(src, &path).map_err(|e| trf("保存失败：{}", &[&e]))?;
    if let Err(e) = save_poster(&path, &image) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(Imported { path, image: Arc::new(image) })
}

/// 显示框 want（设备像素）该让 ffmpeg 解出多大的画面：与显示框同宽高比，不比视频里对应的那块大（放大交给显卡），
/// 像素数不超过 MAX_PIXELS。两边都取偶数（4:2:0 的色度是一半大）。src 为视频画面（转正后）的尺寸
pub(crate) fn decode_size(src: (u32, u32), want: (u32, u32)) -> (u32, u32) {
    let (w, h) = (want.0.max(1), want.1.max(1));
    let (_, _, cw, _) = backdrop::cover_crop(src.0.max(1), src.1.max(1), w, h);
    let (wf, hf) = (f64::from(w), f64::from(h));
    let k = (f64::from(cw) / wf).min((MAX_PIXELS / (wf * hf)).sqrt()).min(1.0);
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(wf * k), even(hf * k))
}

/// 解码好的一帧：YUV 4:2:0 三个平面依次紧排（Y 是 width×height，U、V 各 width/2 × height/2）
pub(crate) struct Frame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) yuv: Vec<u8>,
    pub(crate) colors: Colors,
    /// 第几帧（从 1 起）：显卡那边据此知道换没换
    pub(crate) seq: u64,
}

/// 一帧 YUV 4:2:0 的字节数（宽高都是偶数）
fn frame_bytes(w: u32, h: u32) -> usize {
    w as usize * h as usize * 3 / 2
}

impl Frame {
    /// Y、U、V 三个平面
    pub(crate) fn planes(&self) -> [&[u8]; 3] {
        let (luma, chroma) = (self.width as usize * self.height as usize, (self.width / 2) as usize * (self.height / 2) as usize);
        let (y, uv) = self.yuv.split_at(luma);
        let (u, v) = uv.split_at(chroma);
        [y, u, v]
    }

    /// 在 CPU 上转成 RGBA（换背景时拍下这一帧用，平时由显卡转）：与 gpu/video.rs 的着色器同一套取法——
    /// 色度横向与偶数列的亮度对齐（MPEG-2 / H.264 的默认）、纵向在两行之间，双线性，出界夹在边上
    pub(crate) fn to_rgba(&self) -> Vec<u8> {
        let [y, u, v] = self.planes();
        let (w, h) = (self.width as usize, self.height as usize);
        let (cw, ch) = (w / 2, h / 2);
        let m = self.colors.matrix();
        let chroma = |plane: &[u8], fx: f32, fy: f32| {
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = (fx - x0, fy - y0);
            let at =
                |x: f32, y: f32| f32::from(plane[(y.clamp(0.0, ch as f32 - 1.0) as usize) * cw + x.clamp(0.0, cw as f32 - 1.0) as usize]);
            let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1.0, y0) * tx;
            let bottom = at(x0, y0 + 1.0) * (1.0 - tx) + at(x0 + 1.0, y0 + 1.0) * tx;
            (top * (1.0 - ty) + bottom * ty) / 255.0
        };
        let mut out = Vec::with_capacity(w * h * 4);
        for py in 0..h {
            // 亮度第 py 行的中心在色度坐标里的位置（色度第 j 行的中心在亮度 2j + 1 处）
            let fy = (py as f32 + 0.5) / 2.0 - 0.5;
            for px in 0..w {
                // 色度第 i 列与亮度第 2i 列对齐
                let fx = px as f32 / 2.0;
                let yuv = [f32::from(y[py * w + px]) / 255.0, chroma(u, fx, fy), chroma(v, fx, fy), 1.0];
                for row in &m {
                    let c: f32 = row.iter().zip(&yuv).map(|(a, b)| a * b).sum();
                    out.push((c.clamp(0.0, 1.0) * 255.0).round() as u8);
                }
                out.push(255);
            }
        }
        out
    }
}

#[derive(Default)]
struct Shared {
    frame: Mutex<Option<Frame>>,
    /// 正在跑的 ffmpeg：Player 放掉时直接杀掉，读管道的线程随之读到结尾
    child: Mutex<Option<Child>>,
    stop: AtomicBool,
    /// 最近一次有人要画面的时刻（Player 创建以来的毫秒）
    wanted: AtomicU64,
    /// 播放线程退出了（出错、停得太久）
    ended: AtomicBool,
    /// 帧率（f64 的位）、播到的位置（秒，f64 的位）
    fps: AtomicU64,
    position: AtomicU64,
    error: Mutex<Option<String>>,
}

/// 一路正在播放的视频，画面固定 size 大小。放掉就停
pub(crate) struct Player {
    id: u64,
    size: (u32, u32),
    born: Instant,
    shared: Arc<Shared>,
}

impl Player {
    /// 从 seek 秒处开始，按 size（见 decode_size）解码 path
    pub(crate) fn start(path: PathBuf, size: (u32, u32), seek: f64) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let shared = Arc::new(Shared::default());
        shared.fps.store(FALLBACK_FPS.to_bits(), Ordering::Relaxed);
        shared.position.store(seek.to_bits(), Ordering::Relaxed);
        let born = Instant::now();
        let sh = shared.clone();
        let spawned = std::thread::Builder::new().name("silky-video".into()).spawn(move || {
            if let Err(e) = play(&sh, &path, size, seek, born) {
                *sh.error.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
            }
            sh.ended.store(true, Ordering::Release);
        });
        if let Err(e) = spawned {
            *shared.error.lock().unwrap_or_else(PoisonError::into_inner) = Some(trf("无法播放：{}", &[&e]));
            shared.ended.store(true, Ordering::Release);
        }
        Arc::new(Self { id: NEXT.fetch_add(1, Ordering::Relaxed), size, born, shared })
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    /// 有人要画面（每次画的时候调用）：停着的接着播
    pub(crate) fn touch(&self) {
        self.shared.wanted.store(self.born.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// 最新的一帧（还没有时为 None）。拿着锁的时候播放线程交不出下一帧，用完就放
    pub(crate) fn frame(&self) -> std::sync::MutexGuard<'_, Option<Frame>> {
        self.shared.frame.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 两帧之间隔多久
    pub(crate) fn interval(&self) -> Duration {
        Duration::from_secs_f64(1.0 / f64::from_bits(self.shared.fps.load(Ordering::Relaxed)))
    }

    /// 播到哪了（秒）：按新尺寸重开、停久了再播时从这里接着
    pub(crate) fn position(&self) -> f64 {
        f64::from_bits(self.shared.position.load(Ordering::Relaxed))
    }

    /// 播放线程退出了：出了错（见 error），或停得太久退掉了
    pub(crate) fn stopped(&self) -> bool {
        self.shared.ended.load(Ordering::Acquire)
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// 停下、退掉 ffmpeg。上一帧画面里的绘制可能还拿着它（见 gpu/video.rs），等不到放掉：换掉的时候直接停。
    /// 已经交出的最后一帧留着
    pub(crate) fn stop(&self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(mut child) = self.shared.child.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = child.kill();
            // 收尸放到后台：wait 要等进程真的退出
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// 多久没人要画面了
    fn unwanted(&self, born: Instant) -> Duration {
        born.elapsed().saturating_sub(Duration::from_millis(self.wanted.load(Ordering::Relaxed)))
    }

    /// 没人要画面时停在这里，等有人要了返回 true；要停下（Player 放掉了、停得太久）时返回 false
    fn wait_wanted(&self, born: Instant) -> bool {
        loop {
            if self.stopping() {
                return false;
            }
            let idle = self.unwanted(born);
            if idle < PAUSE_AFTER {
                return true;
            }
            if idle > QUIT_AFTER {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn take_child(&self) -> Option<Child> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// 第 n 帧在 now 播出时，第 0 帧的时刻
fn since(now: Instant, n: u32, step: f64) -> Instant {
    now.checked_sub(Duration::from_secs_f64(f64::from(n) * step)).unwrap_or(now)
}

/// 读满 buf；读到结尾（一个字节也没读到）时返回 false
fn read_frame(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut at = 0;
    while at < buf.len() {
        match r.read(&mut buf[at..]) {
            Ok(0) if at == 0 => return Ok(false),
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => at += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// 播放线程：起 ffmpeg，按帧率一帧帧交出去。ffmpeg 自己循环（-stream_loop），意外结束（文件被换掉之类）时从头再起一次
fn play(sh: &Shared, path: &Path, (w, h): (u32, u32), seek: f64, born: Instant) -> Result<(), String> {
    sh.wanted.store(born.elapsed().as_millis() as u64, Ordering::Relaxed);
    let info = probe(path)?;
    sh.fps.store(info.fps.to_bits(), Ordering::Relaxed);
    let step = 1.0 / info.fps;
    let mut seek = if info.duration > 0.0 { seek.rem_euclid(info.duration) } else { 0.0 };
    let mut buf = vec![0u8; frame_bytes(w, h)];
    let mut seq = 0u64;
    loop {
        // 画面裁成显示框的宽高比（居中），再缩放成 w×h、换成 limited range 的 4:2:0（矩阵不动，显卡那边按 info.colors 转）；
        // 帧率定死，交帧的节奏才对得上
        let filter = format!("fps={fps},crop='min(iw,ih*{w}/{h})':'min(ih,iw*{h}/{w})',scale={w}:{h}:flags=bicubic:out_range=tv,format=yuv420p", fps = info.fps);
        let mut cmd = tool("ffmpeg");
        // 线程数压低：默认按核数开，十几个核的机器上一路背景就是六七十个线程、多占几十 MB，解得也不见得更快
        source_args(&mut cmd).args(["-nostdin", "-filter_threads", "1", "-threads", "4", "-stream_loop", "-1"]);
        if seek > 0.0 {
            cmd.arg("-ss").arg(format!("{seek:.3}"));
        }
        cmd.arg("-i").arg(input(path)).args(["-an", "-sn", "-dn", "-vf", &filter, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"]);
        let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| spawn_error("ffmpeg", &e))?;
        let mut out = child.stdout.take().ok_or(tr("无法读取 ffmpeg 的输出"))?;
        // 错误输出另起一个线程读掉、只留最后一行：管道写满了 ffmpeg 会卡住
        let last_err = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = child.stderr.take() {
            let last = last_err.clone();
            let _ = std::thread::Builder::new().name("silky-video-err".into()).spawn(move || {
                let mut bytes = Vec::new();
                let _ = err.read_to_end(&mut bytes);
                *last.lock().unwrap_or_else(PoisonError::into_inner) = last_line(&bytes);
            });
        }
        *sh.child.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
        if sh.stopping() {
            return Ok(());
        }
        let mut clock = Instant::now();
        let mut n = 0u32;
        let ended = loop {
            match read_frame(&mut out, &mut buf) {
                Ok(true) => {}
                Ok(false) => break None,
                Err(e) => break Some(e.to_string()),
            }
            if sh.unwanted(born) >= PAUSE_AFTER {
                if !sh.wait_wanted(born) {
                    // 停得太久：退掉 ffmpeg，再要时从这里接着播（见 Player::stopped）
                    if let Some(mut c) = sh.take_child() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    return Ok(());
                }
                clock = since(Instant::now(), n, step);
            }
            let due = clock + Duration::from_secs_f64(f64::from(n) * step);
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            } else if now - due > MAX_LAG {
                clock = since(now, n, step);
            }
            if sh.stopping() {
                return Ok(());
            }
            seq += 1;
            {
                let mut slot = sh.frame.lock().unwrap_or_else(PoisonError::into_inner);
                match slot.as_mut() {
                    // 两块缓冲来回换着用，不每帧分配
                    Some(f) if (f.width, f.height) == (w, h) => {
                        std::mem::swap(&mut f.yuv, &mut buf);
                        f.seq = seq;
                    }
                    _ => {
                        *slot = Some(Frame { width: w, height: h, yuv: std::mem::replace(&mut buf, vec![0u8; frame_bytes(w, h)]), colors: info.colors, seq })
                    }
                }
            }
            n += 1;
            let at = seek + f64::from(n) * step;
            sh.position.store((if info.duration > 0.0 { at % info.duration } else { 0.0 }).to_bits(), Ordering::Relaxed);
        };
        if sh.stopping() {
            return Ok(());
        }
        let status = sh.take_child().and_then(|mut c| c.wait().ok());
        if n == 0 {
            // 一帧都没出来：这段视频放不了
            std::thread::sleep(Duration::from_millis(50));
            let why = std::mem::take(&mut *last_err.lock().unwrap_or_else(PoisonError::into_inner));
            let why = if why.is_empty() { ended.or(status.map(|s| s.to_string())).unwrap_or_default() } else { why };
            return Err(if why.is_empty() { tr("视频无法播放").into() } else { trf("视频无法播放：{}", &[&why]) });
        }
        seek = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_video_extensions() {
        assert!(is_video(Path::new("/a/b.MP4")));
        assert!(is_video(Path::new("x.webm")));
        assert!(!is_video(Path::new("x.gif")), "GIF 按图片导入");
        assert!(!is_video(Path::new("mp4")));
        assert_eq!(poster_path(Path::new("/d/bg-chat-1.mp4")), PathBuf::from("/d/bg-chat-1.mp4.poster.jpg"));
    }

    #[test]
    fn probe_output_is_parsed() {
        let i = parse_probe("r_frame_rate=30000/1001\navg_frame_rate=24/1\nheight=1080\ncolor_space=bt470bg\nduration=12.5\n").unwrap();
        assert_eq!(i, Info { fps: 24.0, duration: 12.5, colors: Colors::BT601 }, "标了矩阵的按标的");
        let i = parse_probe("r_frame_rate=25/1\navg_frame_rate=0/0\nheight=1080\ncolor_space=unknown\nduration=N/A\n").unwrap();
        assert_eq!(i, Info { fps: 25.0, duration: 0.0, colors: Colors::BT709 }, "平均帧率报不出来时用标称帧率；没标矩阵的高清按 BT.709");
        assert_eq!(parse_probe("r_frame_rate=25/1\nheight=480\n").unwrap().colors, Colors::BT601, "没标矩阵的标清按 BT.601");
        assert_eq!(parse_probe("r_frame_rate=240/1\navg_frame_rate=240/1\n").unwrap().fps, MAX_FPS);
        assert!(parse_probe("duration=3.0\n").is_err(), "没有视频流");
    }

    /// 一个像素的 (Y, U, V) 按 colors 换成 RGB（8 位）
    fn rgb(colors: Colors, yuv: [u8; 3]) -> [u8; 3] {
        let f = Frame { width: 2, height: 2, yuv: vec![yuv[0], yuv[0], yuv[0], yuv[0], yuv[1], yuv[2]], colors, seq: 1 };
        let px = f.to_rgba();
        [px[0], px[1], px[2]]
    }

    #[test]
    fn limited_range_yuv_turns_into_the_right_rgb() {
        for c in [Colors::BT601, Colors::BT709, Colors::BT2020] {
            assert_eq!(rgb(c, [235, 128, 128]), [255, 255, 255], "白");
            assert_eq!(rgb(c, [16, 128, 128]), [0, 0, 0], "黑");
            assert_eq!(rgb(c, [126, 128, 128]), [128, 128, 128], "灰");
        }
        // 各标准里纯红的 YCbCr（limited，四舍五入到 8 位）
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2);
        assert!(near(rgb(Colors::BT601, [81, 90, 240]), [255, 0, 0]), "{:?}", rgb(Colors::BT601, [81, 90, 240]));
        assert!(near(rgb(Colors::BT709, [63, 102, 240]), [255, 0, 0]), "{:?}", rgb(Colors::BT709, [63, 102, 240]));
        assert!(near(rgb(Colors::BT709, [173, 42, 26]), [0, 255, 0]), "BT.709 纯绿 {:?}", rgb(Colors::BT709, [173, 42, 26]));
        assert!(!near(rgb(Colors::BT601, [63, 102, 240]), [255, 0, 0]), "矩阵用错了看得出来");
    }

    #[test]
    fn decode_size_follows_the_box_without_upscaling() {
        assert_eq!(decode_size((1920, 1080), (1600, 900)), (1600, 900), "比视频小：按显示框");
        assert_eq!(decode_size((640, 360), (1280, 720)), (640, 360), "比视频大：不放大");
        let (w, h) = decode_size((7680, 4320), (3840, 2160));
        assert!(f64::from(w) * f64::from(h) <= MAX_PIXELS + 4096.0 && (f64::from(w) / f64::from(h) - 16.0 / 9.0).abs() < 0.01, "像素数封顶、宽高比不变");
        // 竖的视频铺横的框：只用得上中间一截，按那一截的宽度封顶
        assert_eq!(decode_size((1080, 1920), (1920, 1080)), (1080, 608));
        assert_eq!(decode_size((10, 10), (0, 0)), (2, 2));
        assert_eq!(decode_size((1920, 1080), (1001, 563)), (1000, 562), "两边都取偶数");
    }

    fn have_ffmpeg() -> bool {
        tool("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
            && tool("ffprobe").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("silky-video-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 本机装了 FFmpeg 时：导入、封面、播放、尺寸与循环都走一遍真的
    #[test]
    fn import_and_play_with_ffmpeg() {
        if !have_ffmpeg() {
            eprintln!("没有 ffmpeg，跳过");
            return;
        }
        let dir = temp_dir("play");
        let src = dir.join("in.mp4");
        let made = tool("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=96x54:rate=20:duration=1", "-pix_fmt", "yuv420p"])
            .arg(&src)
            .status()
            .unwrap();
        if !made.success() {
            eprintln!("这台机器的 ffmpeg 编不出测试视频，跳过");
            return;
        }
        let out = dir.join("bg");
        let imp = import_as(&src, &out, "bg-chat-1").unwrap();
        assert_eq!(imp.path, out.join("bg-chat-1.mp4"));
        assert_eq!((imp.image.width(), imp.image.height()), (96, 54), "封面是首帧");
        assert!(poster_path(&imp.path).is_file());
        assert_eq!(load_poster(&imp.path).unwrap().width(), 96);
        assert!(backdrop::owned(&imp.path, &out));

        let player = Player::start(imp.path.clone(), (40, 30), 0.0);
        let t = Instant::now();
        let mut seen = 0;
        while t.elapsed() < Duration::from_secs(5) {
            player.touch();
            if let Some(f) = player.frame().as_ref() {
                assert_eq!((f.width, f.height, f.yuv.len()), (40, 30, 40 * 30 * 3 / 2));
                seen = f.seq;
            }
            // 一秒的视频播过两轮：循环接得上
            if seen > 30 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(seen > 30, "只播了 {seen} 帧：{:?}", player.error());
        assert_eq!(player.interval(), Duration::from_millis(50));
        {
            // testsrc2 左上角是一块纯色：转出来是饱和的颜色，矩阵与范围对得上
            let frame = player.frame();
            let f = frame.as_ref().unwrap();
            assert_eq!(f.colors, Colors::BT601, "没标矩阵的标清按 BT.601");
            let px = f.to_rgba();
            assert!(px.chunks(4).all(|p| p[3] == 255));
        }
        assert!(!player.stopped());
        // 没人要画面了：停在当前帧；再要时接着播
        std::thread::sleep(PAUSE_AFTER + Duration::from_millis(300));
        let paused = player.frame().as_ref().unwrap().seq;
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(player.frame().as_ref().unwrap().seq, paused, "停下了");
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(2) && player.frame().as_ref().unwrap().seq < paused + 5 {
            player.touch();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(player.frame().as_ref().unwrap().seq >= paused + 5, "接着播");
        player.stop();
        std::thread::sleep(Duration::from_millis(200));
        assert!(player.stopped(), "停掉之后播放线程退出");
        drop(player);

        let bad = dir.join("fake.mp4");
        std::fs::write(&bad, b"#EXTM3U\n#EXTINF:1,\nhttp://127.0.0.1:9/x.ts\n").unwrap();
        assert!(import_as(&bad, &out, "bg-chat-2").is_err(), "播放列表冒充的视频不认");
        assert!(!out.join("bg-chat-2.mp4").exists());
        assert!(import_as(&dir, &out, "bg-chat-3").is_err(), "目录不是视频");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
