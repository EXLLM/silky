//! 着色器源码与热重载。
//!
//! 着色器用 `static X: Wgsl = wgsl!("src/x.wgsl");` 引入（路径相对 crate 根目录）：编进二进制一份，同时记下磁盘上的路径。
//! 热重载开着时（调试构建的桌面端默认开；环境变量 SILKY_SHADER_HOT=0 关掉，=1 在发布版也打开）：
//! - Wgsl::text 给磁盘上的最新内容；后台线程每 POLL 看一遍读过的文件，内容变了记一版、调用 on_change 登记的回调
//!   （界面借它重画一帧，好让各处的 refresh 跑起来）；
//! - 管线用 Hot::new 建，记下建的时候读了哪些源码；画之前用 Hot::refresh 问一下，读过的源码改过才重建。
//!   重建在错误范围里做：着色器或管线有错就打出来、接着用旧的（这一版不再试，等下一次存盘）。
//!   第一次建就出错（磁盘上的版本正改到一半）时改用编进去的那份；
//! - 管线以外照着色器算好的东西（查找表、光照图、预渲染）由调用方在 refresh 返回 true 时扔掉重算。
//!
//! 只换得了着色器：uniform 的布局、绑定、入口点这类 Rust 那边要跟着改的，还是要重新编译。
//! 热重载关着时 text 就是编进去的那份，refresh 只读两个整数。
//!
//! 写 WGSL 踩过的坑（naga 比规范严，应用里只报 “parsing error”，看具体原因用
//! `cargo run -p silky_fluid --example wgsl_check --release -- a.wgsl`）：
//! - 保留字不能当名字，结构体字段也不行：`smooth`、`pass`、`from`；
//! - `max(vec2, f32)` 类型不匹配（要 `max(v, vec2(x))`）；naga 不支持 `mat2x2` 除以标量；局部变量别和模块里的函数同名；
//! - 在 `@fragment` 与它的 `fn` 之间插进一个新函数，属性就挂到新函数上了：入口点变了，天空整片黑；
//! - 显卡算的除法可能略大于 1：`asin(u / corner)` 出 NaN，浮点目标贴进交换链是一块纯黑——反三角函数的参数一律 `saturate`；
//! - 片元着色器按 2×2 一组跑，块外的辅助像素也会执行：按行号查表要夹住下标，否则越界把表头当数据读，可能让显卡死循环；
//!   uniform 数组用发散的下标取很慢；
//! - 有 discard 的层层叠叠的东西（树枝、卡片）先做一遍深度预渲染，否则每一层都跑完整个着色器；
//! - 拷贝纹理到缓冲读回时每行要按 256 字节（COPY_BYTES_PER_ROW_ALIGNMENT）对齐。
//!
//! 有意不做的：
//! - Rust 代码的热重载（热补丁、动态库换函数）：silky_flat 的实体、动画层、玻璃池、水面这些长寿的状态，结构体布局一变就对不上，
//!   出了怪事分不清是代码的错还是补丁的错；调试构建本来就按 O3 编，补丁也要编译链接，省不了多少时间。
//!   要实时调的数在着色器里，或者以后单独做一个调试用的参数文件；
//! - silky_depth 的计算核：在它自己的设备上、每张背景图跑一次，结果存成 `.depth2.png` 之后直接读，没有每帧可换的地方；
//!   中途换核，新估的图和旧缓存就是两种算法算的。核要对 PyTorch 参考逐数对照（见它的测试），改了走测试，不靠眼看；
//! - 视频背景的 YUV 转换（app/src/gpu/video.rs）：着色器只有几行，颜色矩阵在 Rust 里按视频的色彩空间算好传进来，要调的都在 Rust 那边；
//! - 画的时候才按目标格式建的单条管线（玻璃的光照图、页面光影与背景打光贴回窗口那一条）：跟着它的模块所在的那一份一起换，
//!   模块在错误范围里校验过；建这条管线本身不进错误范围，只有删了入口点这类错误会落到设备的未捕获错误处理、记一条日志。
//!   为它们各自再包一层 Hot 不值。

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, SystemTime};

/// 多久看一遍文件
const POLL: Duration = Duration::from_millis(200);

/// 引入一份着色器源码，路径相对 crate 根目录（Cargo.toml 所在的目录）
#[macro_export]
macro_rules! wgsl {
    ($path:literal) => {
        $crate::Wgsl::new(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $path)), concat!(env!("CARGO_MANIFEST_DIR"), "/", $path))
    };
}

/// 一份着色器源码（见 wgsl!）
pub struct Wgsl {
    embedded: &'static str,
    path: &'static str,
    /// 第一次读的时候登记；磁盘上没有这个文件（装到别的机器上）时为 None，一直用编进去的
    file: OnceLock<Option<Arc<File>>>,
}

impl Wgsl {
    #[doc(hidden)]
    pub const fn new(embedded: &'static str, path: &'static str) -> Self {
        Self { embedded, path, file: OnceLock::new() }
    }

    /// 此刻的源码：热重载开着时是磁盘上的最新内容，关着（或第一次建出错、改用编进去的那份）时是编进去的
    pub fn text(&'static self) -> Cow<'static, str> {
        if !enabled() || EMBEDDED.with(Cell::get) {
            return Cow::Borrowed(self.embedded);
        }
        let Some(file) = self.file.get_or_init(|| watch(self.path)) else { return Cow::Borrowed(self.embedded) };
        READ.with(|read| {
            if let Some(read) = read.borrow_mut().as_mut() {
                if !read.iter().any(|f| Arc::ptr_eq(f, file)) {
                    read.push(file.clone());
                }
            }
        });
        let text = lock(&file.text).clone();
        if *text == *self.embedded {
            Cow::Borrowed(self.embedded)
        } else {
            Cow::Owned(text.to_string())
        }
    }

    /// 用此刻的源码建模块
    pub fn module(&'static self, device: &wgpu::Device, label: &str) -> wgpu::ShaderModule {
        compile(device, label, self.text(), &[(self.path, 0)])
    }
}

/// 几份源码按顺序接在一起（天空的各个通道共用 common.wgsl 这类）：报错时的位置按各自的文件算
pub struct Joined {
    text: String,
    /// 每份的路径与在 text 里从第几个字节起
    parts: Vec<(&'static str, usize)>,
}

pub fn join(parts: &[&'static Wgsl]) -> Joined {
    let mut text = String::new();
    let mut starts = Vec::with_capacity(parts.len());
    for w in parts {
        starts.push((w.path, text.len()));
        text.push_str(&w.text());
    }
    Joined { text, parts: starts }
}

impl Joined {
    pub fn module(&self, device: &wgpu::Device, label: &str) -> wgpu::ShaderModule {
        compile(device, label, Cow::Borrowed(&self.text), &self.parts)
    }
}

/// 建模块；在 Hot 里建、着色器有错时，把编译器指出的位置换算回各自的文件记下来（错误范围里的错误只说 “parsing error”）
fn compile(device: &wgpu::Device, label: &str, text: Cow<'_, str>, parts: &[(&'static str, usize)]) -> wgpu::ShaderModule {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(text.clone()) });
    if NOTES.with(|n| n.borrow().is_some()) {
        let messages = ready(module.get_compilation_info()).map(|info| info.messages).unwrap_or_default();
        for m in messages.iter().filter(|m| m.message_type == wgpu::CompilationMessageType::Error) {
            let at = m.location.map(|l| locate(&text, parts, l.offset as usize)).unwrap_or_else(|| label.to_owned());
            let note = format!("{at}: {}", m.message.trim());
            NOTES.with(|n| n.borrow_mut().as_mut().map(|n| n.push(note)));
        }
    }
    module
}

/// 字节位置 → 文件名:行:列
fn locate(text: &str, parts: &[(&'static str, usize)], offset: usize) -> String {
    let offset = offset.min(text.len());
    let (path, start) = parts.iter().rev().find(|(_, start)| *start <= offset).copied().unwrap_or(("?", 0));
    let before = text.get(start..offset).unwrap_or("");
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    format!("{}:{line}:{column}", file_name(path))
}

/// 热重载开没开（见模块说明）
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            return false;
        }
        match std::env::var("SILKY_SHADER_HOT").as_deref() {
            Ok("0") => false,
            Ok("1") => true,
            _ => cfg!(debug_assertions),
        }
    })
}

/// 源码改了时调用（在后台线程上）
pub fn on_change(f: impl Fn() + Send + 'static) {
    if enabled() {
        lock(&HOOKS).push(Box::new(f));
    }
}

/// 源码改到第几版了：变了说明有着色器可能换了
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// 照着色器源码建的东西（管线，或连着管线一起建的一整套）。用起来就是 T
pub struct Hot<T> {
    value: T,
    /// 建的时候读了哪些源码
    files: Vec<Arc<File>>,
    /// 上次看的时候是第几版
    seen: u64,
}

impl<T> Hot<T> {
    /// 建一份。第一次就出错时改用编进去的源码再建（make 会调两次）
    pub fn new(device: &wgpu::Device, make: impl Fn() -> T) -> Self {
        if !enabled() {
            return Self { value: make(), files: Vec::new(), seen: 0 };
        }
        // 先取版本号再读源码：读的同时又改了的话，下一次 refresh 会再建一遍
        let seen = GENERATION.load(Ordering::Acquire);
        let (built, files) = reading(|| scoped(device, &make));
        let value = built.unwrap_or_else(|e| {
            eprintln!("[shader] {} 有错，先用编进去的：\n{e}", names(files.iter()));
            EMBEDDED.set(true);
            let value = make();
            EMBEDDED.set(false);
            value
        });
        Self { value, files, seen }
    }

    /// 读过的源码改过就重建，建不出来接着用旧的。返回换了没有：换了的话，调用方把照旧着色器算出来的东西扔掉
    pub fn refresh(&mut self, device: &wgpu::Device, make: impl FnOnce() -> T) -> bool {
        let now = GENERATION.load(Ordering::Acquire);
        if now == self.seen {
            return false;
        }
        let seen = std::mem::replace(&mut self.seen, now);
        let changed: Vec<&Arc<File>> = self.files.iter().filter(|f| f.changed.load(Ordering::Relaxed) > seen).collect();
        if changed.is_empty() {
            return false;
        }
        let names = names(changed.into_iter());
        let (built, files) = reading(|| scoped(device, make));
        match built {
            Ok(value) => {
                self.value = value;
                self.files = files;
                eprintln!("[shader] 第 {now} 版：换上了 {names}");
                true
            }
            Err(e) => {
                eprintln!("[shader] 第 {now} 版：{names} 有错，接着用旧的：\n{e}");
                false
            }
        }
    }
}

impl<T> Deref for Hot<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Hot<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

/// 盯着的一个文件
struct File {
    path: &'static str,
    text: Mutex<Arc<str>>,
    /// 上次看到的修改时间与长度（只有后台线程改）
    stat: Mutex<Option<(SystemTime, u64)>>,
    /// 最近一次在第几版改的
    changed: AtomicU64,
}

static FILES: Mutex<Vec<Arc<File>>> = Mutex::new(Vec::new());
/// 第几版：哪个文件改了就加一。只有后台线程写：先写文件的内容与 changed，再写它
static GENERATION: AtomicU64 = AtomicU64::new(0);
static HOOKS: Mutex<Vec<Box<dyn Fn() + Send>>> = Mutex::new(Vec::new());

thread_local! {
    /// 正在建的那一份读了哪些源码（见 reading）
    static READ: RefCell<Option<Vec<Arc<File>>>> = const { RefCell::new(None) };
    /// 改用编进去的源码（见 Hot::new）
    static EMBEDDED: Cell<bool> = const { Cell::new(false) };
    /// 正在错误范围里建的时候，编译器指出的错（见 compile）
    static NOTES: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stat(path: &str) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// 登记一个文件；第一个登记的时候起后台线程
fn watch(path: &'static str) -> Option<Arc<File>> {
    let mut files = lock(&FILES);
    if let Some(f) = files.iter().find(|f| f.path == path) {
        return Some(f.clone());
    }
    // 先取修改时间再读：读完之前又改了的话，后台线程看到的时间对不上，会再读一遍
    let seen = stat(path)?;
    let text = std::fs::read_to_string(path).ok()?;
    let file = Arc::new(File { path, text: Mutex::new(text.into()), stat: Mutex::new(Some(seen)), changed: AtomicU64::new(0) });
    if files.is_empty() {
        let _ = std::thread::Builder::new().name("shader_watch".into()).spawn(poll);
    }
    files.push(file.clone());
    Some(file)
}

fn poll() {
    loop {
        std::thread::sleep(POLL);
        let files = lock(&FILES).clone();
        let mut changed = Vec::new();
        for f in &files {
            let now = stat(f.path);
            {
                let mut seen = lock(&f.stat);
                if *seen == now {
                    continue;
                }
                *seen = now;
            }
            // 编辑器存盘时文件可能有一瞬间不在（先删再写）：读不到就等下一次
            let Ok(text) = std::fs::read_to_string(f.path) else { continue };
            let mut current = lock(&f.text);
            if **current != *text {
                *current = text.into();
                changed.push(f);
            }
        }
        if changed.is_empty() {
            continue;
        }
        let generation = GENERATION.load(Ordering::Relaxed) + 1;
        for f in &changed {
            f.changed.store(generation, Ordering::Relaxed);
        }
        GENERATION.store(generation, Ordering::Release);
        for hook in lock(&HOOKS).iter() {
            hook();
        }
    }
}

/// 跑 make，记下它读了哪些源码。嵌套的时候里面读的也算外面的
fn reading<R>(make: impl FnOnce() -> R) -> (R, Vec<Arc<File>>) {
    let outer = READ.with(|read| read.borrow_mut().replace(Vec::new()));
    let value = make();
    let files = READ.with(|read| std::mem::replace(&mut *read.borrow_mut(), outer)).unwrap_or_default();
    READ.with(|read| {
        if let Some(outer) = read.borrow_mut().as_mut() {
            for f in &files {
                if !outer.iter().any(|o| Arc::ptr_eq(o, f)) {
                    outer.push(f.clone());
                }
            }
        }
    });
    (value, files)
}

/// 在错误范围里建：着色器、管线有错时返回错误（不交给设备的未捕获错误处理），建出来的那份扔掉。
/// 错误范围是按线程的，make 要在这个线程上建完
/// 有错时给编译器指出的位置（有的话），否则给 wgpu 的错误
fn scoped<T>(device: &wgpu::Device, make: impl FnOnce() -> T) -> Result<T, String> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let outer = NOTES.with(|n| n.borrow_mut().replace(Vec::new()));
    let value = make();
    let notes = NOTES.with(|n| std::mem::replace(&mut *n.borrow_mut(), outer)).unwrap_or_default();
    let internal = ready(internal.pop()).flatten();
    let validation = ready(validation.pop()).flatten();
    match internal.or(validation) {
        Some(_) if !notes.is_empty() => Err(notes.join("\n")),
        Some(e) => Err(e.to_string()),
        None => Ok(value),
    }
}

/// 原生后端的结果当场就有（返回的是已就绪的 future）；网页上要等，这里不等，返回 None
fn ready<T>(f: impl Future<Output = T>) -> Option<T> {
    match pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => Some(v),
        Poll::Pending => None,
    }
}

fn file_name(path: &str) -> &str {
    std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path)
}

fn names<'a>(files: impl Iterator<Item = &'a Arc<File>>) -> String {
    let names: Vec<&str> = files.map(|f| file_name(f.path)).collect();
    names.join("、")
}

