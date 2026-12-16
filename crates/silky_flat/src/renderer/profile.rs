//! 帧耗时统计：设置环境变量 SILKY_FRAME_STATS 后，每秒向 stderr 打印一行这一秒里各帧的耗时与场景规模。
//!
//! - tree：窗口根更新场景的 CPU 时间（写表、布局、摆放与绘制）；重放帧沿用场景；
//! - draw：渲染器的 CPU 时间（上传、录制命令、提交、呈现）；
//! - gpu：这一帧的命令在显卡上执行的时间（要设备支持编码器里的时间戳查询；不支持时不打印）；
//! - cpu µs：各阶段平均每帧的墙钟时间（acquire 和 submit 可包含等待）（见 Phase）；gpu µs：显卡上各段的平均时间（见 GPU_SEGMENTS）；
//! - inst / glyph / flat / blur / custom / batch：场景里的实例数（其中字形多少）、平表图元数、模糊精灵数、自定义绘制数、绘制批次数；
//! - up：普通实例上传量，flat_up：平表图元与节点、裁切、外观贴图实际写入的字节数；painted：重画了窗口的百分之几（见 damage.rs）；
//! - paths：本次统计内路径图集查询次数、新画块数（按行 / 直接积分 / 分块）和准备命令的 CPU 总时间，属于 upload；
//! - pace：连续出帧（动画、拖动）时相邻两帧开始的间隔：赶上了几次刷新、掉了几次（间隔超过刷新周期的 1.5 倍）、最长的间隔，
//!   以及刷新周期。卡顿看这一项：miss 不是 0 时再看是 tree、draw 还是 gpu 超了周期；
//! - text：文字系统的冷路径，这一秒里栅格化了几个字形、整形了几段（及其 CPU 时间）。界面只在第一次见到某个字形 / 某段文字时
//!   做这些，平时应是 0；一直不是 0 说明有东西每帧都在换字号或文字（缓存没用上）；
//! - spans µs：`SILKY_FRAME_STATS=spans` 时才有：显卡上各个具名片段的平均耗时（每个自定义绘制的 prepare / 背景拷贝与滤镜 /
//!   主渲染里的 draw、模糊精灵、实例批次，以及自定义绘制自己用 timed 标出的），按耗时从大到小，只列前几个。
//!   要设备支持渲染通道里的时间戳查询（TIMESTAMP_QUERY_INSIDE_PASSES），不支持时只有编码器里的那些。
//!   每个片段都往命令里多写两个时间戳，量 CPU 的 finish 时不要开它
//!
//! 安卓的应用进程拿不到环境变量：改设系统属性（`adb shell setprop debug.silky.frame_stats 1`，或 `spans`；
//! 重启应用生效，`setprop debug.silky.frame_stats ""` 关掉），统计打到 logcat（标签 silky）。
//!
//! 平时完全不开：不申请时间戳查询的特性，每帧只多一次原子读。测量别的东西（性能回归、优化前后对比）都从这里读，
//! 不必每次临时往渲染器里塞计时代码

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// 多久打印一次
const REPORT_EVERY: Duration = Duration::from_secs(1);
/// 读回时间戳的缓冲留几个：映射要等显卡把那一帧画完，其间下一帧接着用别的
const READERS: usize = 4;
/// 显卡上分几段计时：路径与模糊精灵的预处理、自定义绘制的准备（天空、动态角色的离屏）、主渲染（含背景拷贝与滤镜）、呈现
pub(crate) const GPU_SEGMENTS: [&str; 4] = ["prep", "custom", "main", "present"];
/// 分段的时间戳个数：每段的两头
const STAMPS: u32 = GPU_SEGMENTS.len() as u32 + 1;
/// 具名片段（见 GpuTimer::span）最多占几个时间戳：一帧几十个自定义绘制、每个三段，再加实例批次
const SPAN_STAMPS: u32 = 1024;
const ALL_STAMPS: u32 = STAMPS + SPAN_STAMPS;
const STAMP_BYTES: u64 = ALL_STAMPS as u64 * 8;
/// 具名片段打印前几个
const TOP_SPANS: usize = 12;

/// CPU 上分段计时的各阶段（见 Lap）
#[derive(Clone, Copy)]
pub enum Phase {
    /// 准备并写表
    Build,
    /// 测量内表、求解与摆放
    Layout,
    Paint,
    /// 渲染器：贴图集与图片上传、路径
    Upload,
    /// 模糊精灵的排布与两遍卷积的录制
    Blur,
    /// 自定义绘制的 prepare
    Custom,
    Acquire,
    Plan,
    /// 主渲染的录制（含背景拷贝、滤镜）
    Record,
    /// wgpu 在 finish 时才把各个通道真正编码成驱动的命令（屏障、资源状态的追踪都在这里）
    Finish,
    Submit,
    Present,
}

const PHASES: [&str; 12] = ["build", "layout", "paint", "upload", "blur", "custom", "acquire", "plan", "record", "finish", "submit", "present"];

/// 文字系统的冷路径（见模块说明的 text）
#[derive(Clone, Copy)]
pub(crate) enum Work {
    /// 栅格化一个字形（含取轮廓）
    Raster,
    /// 整形一段文字（缓存没命中的）
    Shape,
}

const WORKS: [&str; 2] = ["raster", "shape"];

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| setting().is_some())
}

/// SILKY_FRAME_STATS 的值；安卓上是系统属性 debug.silky.frame_stats（见模块说明）
fn setting() -> Option<String> {
    #[cfg(target_os = "android")]
    return crate::platform::android::ndk::system_property(c"debug.silky.frame_stats");
    #[cfg(not(target_os = "android"))]
    std::env::var_os("SILKY_FRAME_STATS").map(|v| v.to_string_lossy().into_owned())
}

/// 也统计具名片段（见模块说明）
fn spans_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| setting().is_some_and(|v| v == "spans"))
}

/// 开着统计、设备又支持时，建设备要多申请的特性
pub(crate) fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
    let want = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if enabled() && adapter.features().contains(want) {
        want | (adapter.features() & wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES)
    } else {
        wgpu::Features::empty()
    }
}

// 每次写入只累加本线程的字节数，避免逐次锁住全局统计。
thread_local! {
    static FLAT_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(super) fn flat_upload(bytes: usize) {
    if enabled() {
        FLAT_BYTES.with(|v| v.set(v.get() + bytes as u64));
    }
}

pub(super) fn take_flat_bytes() -> u64 {
    FLAT_BYTES.replace(0)
}

/// 一帧的场景规模（渲染器填）
#[derive(Clone, Copy, Default)]
pub(crate) struct SceneStats {
    pub instances: u32,
    pub glyphs: u32,
    pub flat: u32,
    pub blurred: u32,
    pub customs: u32,
    pub batches: u32,
    pub upload_bytes: u64,
    pub flat_bytes: u64,
    /// 重画了窗口的百分之几（见 damage.rs）
    pub painted: f32,
}

#[derive(Default)]
struct Totals {
    since: Option<Instant>,
    frames: u32,
    replays: u32,
    tree: Vec<f32>,
    draw: Vec<f32>,
    gpu: Vec<f32>,
    scene: SceneStats,
    scene_frames: u32,
    paths: (u64, u64, u64, u64, Duration),
    phases: [Duration; PHASES.len()],
    gpu_segments: [f32; GPU_SEGMENTS.len()],
    gpu_frames: u32,
    /// 具名片段：名字、累计毫秒
    spans: Vec<(&'static str, f32)>,
    /// 文字系统冷路径的次数与累计时间
    work: [(u32, Duration); WORKS.len()],
    /// 连续出帧的帧数、其中掉了刷新的帧数、最长的帧间隔（毫秒）、刷新周期（毫秒）
    pace: (u32, u32, f32, f32),
}

static TOTALS: Mutex<Totals> = Mutex::new(Totals {
    since: None,
    frames: 0,
    replays: 0,
    tree: Vec::new(),
    draw: Vec::new(),
    gpu: Vec::new(),
    scene: SceneStats { instances: 0, glyphs: 0, flat: 0, blurred: 0, customs: 0, batches: 0, upload_bytes: 0, flat_bytes: 0, painted: 0.0 },
    scene_frames: 0,
    paths: (0, 0, 0, 0, Duration::ZERO),
    phases: [Duration::ZERO; PHASES.len()],
    gpu_segments: [0.0; GPU_SEGMENTS.len()],
    gpu_frames: 0,
    spans: Vec::new(),
    work: [(0, Duration::ZERO); WORKS.len()],
    pace: (0, 0, 0.0, 0.0),
});

fn totals() -> std::sync::MutexGuard<'static, Totals> {
    TOTALS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 中位数与最大值，取完清空
fn med_max(v: &mut Vec<f32>) -> Option<(f32, f32)> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable_by(f32::total_cmp);
    let out = (v[v.len() / 2], v[v.len() - 1]);
    v.clear();
    Some(out)
}

fn fmt(name: &str, v: &mut Vec<f32>) -> String {
    med_max(v).map_or_else(|| format!("{name} -"), |(m, x)| format!("{name} {m:.2}/{x:.2}ms"))
}

/// 分段计时：start 之后每过一个阶段调一次 lap，把这一段的时间记到那个阶段上。没开统计时什么也不做
pub struct Lap(Option<Instant>);

impl Lap {
    pub fn start() -> Self {
        Self(enabled().then(Instant::now))
    }

    pub fn lap(&mut self, phase: Phase) {
        if let Some(t) = &mut self.0 {
            let now = Instant::now();
            totals().phases[phase as usize] += now - *t;
            *t = now;
        }
    }
}

/// 文字系统做了一次冷路径的活：since 是开始的时刻（没开统计时为 None，什么也不记）
pub(crate) fn work(kind: Work, since: Option<Instant>) {
    if let Some(t0) = since {
        let d = t0.elapsed();
        let w = &mut totals().work[kind as usize];
        w.0 += 1;
        w.1 += d;
    }
}

pub(crate) fn paths(queries: u64, rows: usize, direct: usize, bins: usize, elapsed: Duration) {
    let mut t = totals();
    let p = &mut t.paths;
    p.0 += queries;
    p.1 += rows as u64;
    p.2 += direct as u64;
    p.3 += bins as u64;
    p.4 += elapsed;
}

/// 冷路径计时的起点：没开统计时为 None
#[inline]
pub(crate) fn work_start() -> Option<Instant> {
    enabled().then(Instant::now)
}

/// 渲染器画完一帧时记下场景规模
pub(crate) fn scene(stats: SceneStats) {
    let mut t = totals();
    let s = &mut t.scene;
    s.instances += stats.instances;
    s.glyphs += stats.glyphs;
    s.flat += stats.flat;
    s.blurred += stats.blurred;
    s.customs += stats.customs;
    s.batches += stats.batches;
    s.upload_bytes += stats.upload_bytes;
    s.flat_bytes += stats.flat_bytes;
    s.painted += stats.painted;
    t.scene_frames += 1;
}

/// 连续出帧时这一帧与上一帧开始的间隔（见模块说明的 pace）。period 为刷新周期，不知道时不算掉没掉
pub(crate) fn pace(gap: Duration, period: Option<Duration>) {
    let mut t = totals();
    let gap = gap.as_secs_f32() * 1e3;
    let p = &mut t.pace;
    p.0 += 1;
    p.2 = p.2.max(gap);
    if let Some(period) = period {
        let period = period.as_secs_f32() * 1e3;
        p.1 += u32::from(gap > period * 1.5);
        p.3 = period;
    }
}

/// 记录窗口一帧的耗时。tree 是更新界面和场景的耗时，重放帧为 None。draw 是渲染器耗时。满一秒就打印。
pub(crate) fn frame(tree: Option<Duration>, draw: Duration) {
    let now = Instant::now();
    let mut t = totals();
    t.frames += 1;
    match tree {
        Some(d) => t.tree.push(d.as_secs_f32() * 1e3),
        None => t.replays += 1,
    }
    t.draw.push(draw.as_secs_f32() * 1e3);
    let since = *t.since.get_or_insert(now);
    if HOLD.load(Ordering::Relaxed) || now.duration_since(since) < REPORT_EVERY {
        return;
    }
    #[cfg(target_os = "android")]
    log::info!("{}", report(&mut t));
    #[cfg(not(target_os = "android"))]
    eprintln!("{}", report(&mut t));
    t.since = Some(now);
}

/// 不自己打印，攒着等 take 来取（离屏测量用，见 platform/headless.rs）
static HOLD: AtomicBool = AtomicBool::new(false);

/// 取走攒着的统计（没开统计时为空）。第一次调用之后不再每秒自己打印
#[cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
pub(crate) fn take() -> String {
    HOLD.store(true, Ordering::Relaxed);
    if !enabled() {
        return String::new();
    }
    let mut t = totals();
    let scene = t.scene;
    let tree: f32 = t.tree.iter().sum();
    let draw: f32 = t.draw.iter().sum();
    let summary = format!("[cost] frames {} scenes {} instances {} flat {} blur {} custom {} tree_ms {tree:.3} draw_ms {draw:.3}",
        t.frames, t.scene_frames, scene.instances, scene.flat, scene.blurred, scene.customs);
    format!("{summary}\n{}", report(&mut t))
}

/// 排成文字，清零
fn report(t: &mut Totals) -> String {
    let n = t.scene_frames.max(1) as f32;
    let s = std::mem::take(&mut t.scene);
    let frames_f = t.frames.max(1) as f32;
    let cpu: Vec<String> = PHASES.iter().zip(std::mem::take(&mut t.phases)).map(|(name, d)| format!("{name} {:.0}", d.as_secs_f32() * 1e6 / frames_f)).collect();
    let gpu_n = std::mem::take(&mut t.gpu_frames).max(1) as f32;
    let gpu_parts: Vec<String> = GPU_SEGMENTS.iter().zip(std::mem::take(&mut t.gpu_segments)).map(|(name, ms)| format!("{name} {:.0}", ms * 1e3 / gpu_n)).collect();
    let mut spans = std::mem::take(&mut t.spans);
    spans.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
    let spans: Vec<String> = spans.iter().take(TOP_SPANS).map(|(name, ms)| format!("{name} {:.0}", ms * 1e3 / gpu_n)).collect();
    let text: Vec<String> = WORKS.iter().zip(std::mem::take(&mut t.work)).map(|(name, (n, d))| format!("{name} {n}/{:.0}µs", d.as_secs_f32() * 1e6)).collect();
    let (paced, missed, worst, period) = std::mem::take(&mut t.pace);
    let Totals { frames, replays, tree, draw, gpu, paths, .. } = &mut *t;
    let mut out = format!("[frame/s]   cpu µs: {} · gpu µs: {} · text: {}\n", cpu.join(" "), gpu_parts.join(" "), text.join(" "));
    let (queries, rows, direct, bins, elapsed) = std::mem::take(paths);
    out.push_str(&format!("[paths] queries {queries} rows {rows} direct {direct} bins {bins} cpu_us {}\n", elapsed.as_micros()));
    if paced > 0 {
        out.push_str(&format!("[frame/s]   pace: {paced} chained · miss {missed} · worst gap {worst:.1}ms · refresh {period:.2}ms\n"));
    }
    if !spans.is_empty() {
        out.push_str(&format!("[frame/s]   spans µs: {}\n", spans.join(" · ")));
    }
    out.push_str(&format!(
        "[frame/s] frames {frames} (replay {replays}) · {} · {} · {} · inst {:.0} (glyph {:.0}) · flat {:.0} · blur {:.0} · custom {:.0} · batch {:.0} · up {:.0}KB · flat_up {:.0}B · painted {:.0}%",
        fmt("tree", tree),
        fmt("draw", draw),
        fmt("gpu", gpu),
        s.instances as f32 / n,
        s.glyphs as f32 / n,
        s.flat as f32 / n,
        s.blurred as f32 / n,
        s.customs as f32 / n,
        s.batches as f32 / n,
        s.upload_bytes as f32 / n / 1024.0,
        s.flat_bytes as f32 / n,
        s.painted / n,
    ));
    t.frames = 0;
    t.replays = 0;
    t.scene_frames = 0;
    out
}

struct Reader {
    buffer: wgpu::Buffer,
    busy: Arc<AtomicBool>,
}

/// 一帧的命令在显卡上执行多久：编码器开头、各段之间、结尾各写一个时间戳，提交后读回来相减
pub(crate) struct GpuTimer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readers: Vec<Reader>,
    /// 一个时间戳刻度是多少纳秒
    period: f32,
    /// 这一帧的时间戳拷进了哪个读回缓冲（提交之后映射）
    pending: Option<usize>,
    /// 能在渲染通道里写时间戳
    in_passes: bool,
    /// 这一帧的具名片段：名字与两头的时间戳下标
    spans: Vec<(&'static str, u32, u32)>,
    /// 下一个空着的时间戳
    next: u32,
}

/// 一个开了头、还没结束的具名片段（见 GpuTimer::span_begin）
#[derive(Clone, Copy)]
pub(crate) struct Span {
    name: &'static str,
    begin: u32,
}

impl GpuTimer {
    /// 没开统计、或设备不支持时为 None
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        let want = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        if !enabled() || !device.features().contains(want) {
            return None;
        }
        let set = device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("frame_timer"), ty: wgpu::QueryType::Timestamp, count: ALL_STAMPS });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame_timer_resolve"),
            size: STAMP_BYTES,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readers = (0..READERS)
            .map(|_| Reader {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("frame_timer_read"),
                    size: STAMP_BYTES,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                busy: Arc::new(AtomicBool::new(false)),
            })
            .collect();
        let in_passes = device.features().contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
        Some(Self { set, resolve, readers, period: queue.get_timestamp_period(), pending: None, in_passes, spans: Vec::new(), next: STAMPS })
    }

    fn take_stamp(&mut self) -> Option<u32> {
        (spans_enabled() && self.next < ALL_STAMPS).then(|| {
            self.next += 1;
            self.next - 1
        })
    }

    /// 在编码器里开一个具名片段（两次渲染通道之间）。时间戳用完时为 None
    pub(crate) fn span_begin(&mut self, encoder: &mut wgpu::CommandEncoder, name: &'static str) -> Option<Span> {
        let begin = self.take_stamp()?;
        encoder.write_timestamp(&self.set, begin);
        Some(Span { name, begin })
    }

    pub(crate) fn span_end(&mut self, encoder: &mut wgpu::CommandEncoder, span: Option<Span>) {
        let Some(span) = span else { return };
        if let Some(end) = self.take_stamp() {
            encoder.write_timestamp(&self.set, end);
            self.spans.push((span.name, span.begin, end));
        }
    }

    /// 在渲染通道里开一个具名片段。设备不支持通道里的时间戳时为 None
    pub(crate) fn pass_begin(&mut self, pass: &mut wgpu::RenderPass<'_>, name: &'static str) -> Option<Span> {
        if !self.in_passes {
            return None;
        }
        let begin = self.take_stamp()?;
        pass.write_timestamp(&self.set, begin);
        Some(Span { name, begin })
    }

    pub(crate) fn pass_end(&mut self, pass: &mut wgpu::RenderPass<'_>, span: Option<Span>) {
        let Some(span) = span else { return };
        if let Some(end) = self.take_stamp() {
            pass.write_timestamp(&self.set, end);
            self.spans.push((span.name, span.begin, end));
        }
    }

    /// 第 i 个时间戳：0 在这一帧的命令录制之前，之后每录完 GPU_SEGMENTS 的一段写一个
    pub(crate) fn stamp(&mut self, encoder: &mut wgpu::CommandEncoder, i: u32) {
        encoder.write_timestamp(&self.set, i.min(STAMPS - 1));
    }

    /// 这一帧的命令录完之后（finish 之前）
    pub(crate) fn end(&mut self, encoder: &mut wgpu::CommandEncoder) {
        encoder.resolve_query_set(&self.set, 0..self.next, &self.resolve, 0);
        // 读回缓冲都还映射着（显卡落后好几帧）：这一帧不读
        self.pending = self.readers.iter().position(|r| !r.busy.load(Ordering::Acquire));
        if let Some(i) = self.pending {
            encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readers[i].buffer, 0, STAMP_BYTES);
        }
    }

    /// 提交之后：等显卡画完这一帧把时间戳读回来
    pub(crate) fn submitted(&mut self) {
        let spans = std::mem::take(&mut self.spans);
        self.next = STAMPS;
        let Some(i) = self.pending.take() else { return };
        let Reader { buffer, busy } = &self.readers[i];
        busy.store(true, Ordering::Release);
        let (buffer, busy, period) = (buffer.clone(), busy.clone(), self.period);
        let slice_of = buffer.clone();
        slice_of.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            if result.is_ok() {
                if let Ok(data) = buffer.slice(..).get_mapped_range() {
                    let stamp = |i: usize| u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap_or([0; 8]));
                    let ms = |a: usize, b: usize| stamp(b).saturating_sub(stamp(a)) as f32 * period * 1e-6;
                    let mut t = totals();
                    t.gpu.push(ms(0, GPU_SEGMENTS.len()));
                    for i in 0..GPU_SEGMENTS.len() {
                        t.gpu_segments[i] += ms(i, i + 1);
                    }
                    for (name, a, b) in spans {
                        let d = ms(a as usize, b as usize);
                        match t.spans.iter_mut().find(|(n, _)| *n == name) {
                            Some((_, total)) => *total += d,
                            None => t.spans.push((name, d)),
                        }
                    }
                    t.gpu_frames += 1;
                }
                buffer.unmap();
            }
            busy.store(false, Ordering::Release);
        });
    }
}
