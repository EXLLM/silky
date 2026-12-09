//! 本地 Agent 的 Linux 环境（Android）：对方在设置里点一下下载的 Linux 系统——默认 Alpine（约 4MB），
//! 要 glibc 兼容的选 Ubuntu（约 30MB）——再按需装 Python、Node.js、Git 这些（发行版自己的包管理器装）。
//! 装好以后本地 Agent 的命令都在里面用 bash（没有时 sh）运行，手机存储挂在 /sdcard、/storage 下。
//!
//! Android 10 起应用不能执行自己写进数据目录的程序：随 APK 带的 proot 与 loader（libproot.so、
//! libproot-loader.so，见 scripts/proot.sh）在 nativeLibraryDir 里，系统里的每个程序都经 proot 的 loader
//! 映射进来运行。硬链接在应用目录里建不了：解压时换成复制，运行时由 proot 的 link2symlink 代办。
//!
//! 版本不写死：发行版目录里的说明（Alpine 的 latest-releases.yaml、Ubuntu 的 SHA256SUMS）给出最新的文件名
//! 与 sha256，下载完核对。下载源可以换成清华、中科大的镜像，系统包与之后装的软件包都从那儿下。

// 只有 Android 用得上；桌面上照样编译，好跑测试
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::i18n::t;

/// 下载哪一种 Linux
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Distro {
    /// musl、apk：小，装东西快
    #[default]
    Alpine,
    /// glibc、apt：大一些，网上的预编译程序、pip 的 manylinux 包都能用
    Ubuntu,
}

impl Distro {
    pub(crate) const ALL: [Distro; 2] = [Distro::Alpine, Distro::Ubuntu];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Distro::Alpine => "Alpine",
            Distro::Ubuntu => "Ubuntu",
        }
    }
}

/// 从哪儿下：系统包和之后装的软件包都走它
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Mirror {
    #[default]
    Official,
    Tuna,
    Ustc,
}

impl Mirror {
    pub(crate) const ALL: [Mirror; 3] = [Mirror::Official, Mirror::Tuna, Mirror::Ustc];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Mirror::Official => t("官方"),
            Mirror::Tuna => t("清华"),
            Mirror::Ustc => t("中科大"),
        }
    }

    fn host(self) -> &'static str {
        match self {
            Mirror::Official => "",
            Mirror::Tuna => "mirrors.tuna.tsinghua.edu.cn",
            Mirror::Ustc => "mirrors.ustc.edu.cn",
        }
    }
}

/// 这台机器的 CPU 在两个发行版里的叫法
fn arch() -> (&'static str, &'static str) {
    if cfg!(target_arch = "x86_64") { ("x86_64", "amd64") } else { ("aarch64", "arm64") }
}

/// Ubuntu 的版本（LTS）
const UBUNTU_SERIES: &str = "24.04";
const UBUNTU_CODENAME: &str = "noble";

/// 发行版目录里列着最新系统包（文件名、sha256）的那个文件
pub(crate) fn index_url(d: Distro, m: Mirror) -> String {
    let (alpine, _) = arch();
    match (d, m) {
        (Distro::Alpine, Mirror::Official) => format!("https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/{alpine}/latest-releases.yaml"),
        (Distro::Alpine, m) => format!("https://{}/alpine/latest-stable/releases/{alpine}/latest-releases.yaml", m.host()),
        (Distro::Ubuntu, Mirror::Official) => format!("https://cdimage.ubuntu.com/ubuntu-base/releases/{UBUNTU_SERIES}/release/SHA256SUMS"),
        (Distro::Ubuntu, m) => format!("https://{}/ubuntu-cdimage/ubuntu-base/releases/{UBUNTU_SERIES}/release/SHA256SUMS", m.host()),
    }
}

/// 要下载的系统包
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Release {
    pub(crate) url: String,
    /// 小写十六进制
    pub(crate) sha256: String,
    /// 目录里写了大小时有（Alpine）
    pub(crate) size: Option<u64>,
    /// 如 3.24.4、24.04.5
    pub(crate) version: String,
}

/// 从目录文件里认出最新的系统包。index：这个文件的地址（系统包与它在同一个目录）
pub(crate) fn parse_index(d: Distro, index: &str, body: &str) -> Option<Release> {
    let dir = &index[..index.rfind('/')? + 1];
    match d {
        Distro::Alpine => {
            // 一个个以 "-" 开头的条目，找 flavor 是 alpine-minirootfs 的
            body.split("\n-").find_map(|entry| {
                let field = |key: &str| entry.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':').map(str::trim));
                (field("flavor")? == "alpine-minirootfs").then_some(())?;
                let file = field("file")?;
                Some(Release {
                    url: format!("{dir}{file}"),
                    sha256: field("sha256")?.to_ascii_lowercase(),
                    size: field("size").and_then(|s| s.parse().ok()),
                    version: field("version")?.to_owned(),
                })
            })
        }
        Distro::Ubuntu => {
            let (_, ubuntu) = arch();
            let suffix = format!("-base-{ubuntu}.tar.gz");
            body.lines()
                .filter_map(|l| {
                    let (sha, file) = l.split_once(' ')?;
                    let file = file.trim().trim_start_matches('*');
                    let version = file.strip_prefix("ubuntu-base-")?.strip_suffix(&suffix)?;
                    (sha.len() == 64).then(|| (version_key(version), sha, file, version))
                })
                .max_by(|a, b| a.0.cmp(&b.0))
                .map(|(_, sha, file, version)| Release { url: format!("{dir}{file}"), sha256: sha.to_ascii_lowercase(), size: None, version: version.to_owned() })
        }
    }
}

/// 按数字比较版本号：24.04.10 比 24.04.9 新
fn version_key(v: &str) -> Vec<u32> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// 一件长活（下载、解压、装工具）的进展：后台线程写，界面读
#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) done: AtomicU64,
    /// 0 为不知道总数
    pub(crate) total: AtomicU64,
    /// 包管理器最近输出的一行
    pub(crate) line: std::sync::Mutex<String>,
    pub(crate) stop: std::sync::atomic::AtomicBool,
}

// —— 装在哪儿 ——

/// 装好的系统：根目录下的这个文件记着是哪个发行版、哪个版本，解压、配置都做完了才写
const MARK: &str = ".silky-linux.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Installed {
    pub(crate) distro: Distro,
    pub(crate) version: String,
}

/// Linux 环境的目录（应用自己的目录里）：rootfs 是系统本身，tmp 给 proot 用
#[derive(Clone, Debug)]
pub(crate) struct Home {
    pub(crate) dir: PathBuf,
}

impl Home {
    pub(crate) fn rootfs(&self) -> PathBuf {
        self.dir.join("rootfs")
    }

    pub(crate) fn tmp(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    pub(crate) fn download(&self) -> PathBuf {
        self.dir.join("download.tar.gz")
    }

    pub(crate) fn installed(&self) -> Option<Installed> {
        serde_json::from_slice(&fs::read(self.rootfs().join(MARK)).ok()?).ok()
    }

    /// 整个删掉（换发行版、对方点了删除）
    pub(crate) fn remove(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// 占了多少字节（符号链接不跟）
    pub(crate) fn size(&self) -> u64 {
        fn walk(p: &Path) -> u64 {
            let Ok(m) = fs::symlink_metadata(p) else { return 0;
            };
            if !m.is_dir() {
                return m.len();
            }
            fs::read_dir(p).map(|d| d.filter_map(Result::ok).map(|e| walk(&e.path())).sum()).unwrap_or(0)
        }
        walk(&self.dir)
    }
}

/// 这台手机上的 Linux 环境目录（Android 才有）
pub(crate) fn home() -> Option<Home> {
    #[cfg(target_os = "android")]
    {
        silky_flat::platform::android::files_dir().map(|d| Home { dir: d.join("linux") })
    }
    #[cfg(not(target_os = "android"))]
    None
}

// —— 解压 ——

/// 读 gzip：只认一个成员（系统包都是），跳过文件头里的可选字段，正文交给 miniz_oxide 流式解开
pub(crate) struct Gunzip<R> {
    inner: R,
    state: Box<miniz_oxide::inflate::stream::InflateState>,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    done: bool,
}

impl<R: Read> Gunzip<R> {
    pub(crate) fn new(mut inner: R) -> io::Result<Self> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a gzip file");
        let mut head = [0u8; 10];
        inner.read_exact(&mut head)?;
        if head[0..3] != [0x1f, 0x8b, 8] {
            return Err(bad());
        }
        let flags = head[3];
        let skip_string = |inner: &mut R| -> io::Result<()> {
            let mut b = [0u8; 1];
            loop {
                inner.read_exact(&mut b)?;
                if b[0] == 0 {
                    return Ok(());
                }
            }
        };
        if flags & 4 != 0 {
            let mut n = [0u8; 2];
            inner.read_exact(&mut n)?;
            io::copy(&mut (&mut inner).take(u16::from_le_bytes(n) as u64), &mut io::sink())?;
        }
        if flags & 8 != 0 {
            skip_string(&mut inner)?;
        }
        if flags & 16 != 0 {
            skip_string(&mut inner)?;
        }
        if flags & 2 != 0 {
            inner.read_exact(&mut [0u8; 2])?;
        }
        let state = miniz_oxide::inflate::stream::InflateState::new_boxed(miniz_oxide::DataFormat::Raw);
        Ok(Self { inner, state, buf: vec![0; 64 * 1024], pos: 0, len: 0, done: false })
    }
}

impl<R: Read> Read for Gunzip<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use miniz_oxide::{MZFlush, MZStatus};
        while !self.done && !out.is_empty() {
            if self.pos == self.len {
                self.len = self.inner.read(&mut self.buf)?;
                self.pos = 0;
            }
            let eof = self.len == 0;
            let flush = if eof { MZFlush::Finish } else { MZFlush::None };
            let r = miniz_oxide::inflate::stream::inflate(&mut self.state, &self.buf[self.pos..self.len], out, flush);
            self.pos += r.bytes_consumed;
            match r.status {
                Ok(MZStatus::StreamEnd) => self.done = true,
                Ok(_) => {}
                Err(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "corrupt gzip data")),
            }
            if r.bytes_written > 0 {
                return Ok(r.bytes_written);
            }
            if eof && !self.done {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(0)
    }
}

/// tar 里一项的路径：去掉开头的 `/`、`./`，有 `..` 的不要（不能写到 dest 外面）
fn entry_path(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(name).components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn octal(field: &[u8]) -> u64 {
    // 大文件的 GNU 二进制写法：首字节 0x80
    if field.first().is_some_and(|b| b & 0x80 != 0) {
        return field[1..].iter().fold(0u64, |n, &b| (n << 8) | b as u64);
    }
    let s = field.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect::<String>();
    u64::from_str_radix(s.trim(), 8).unwrap_or(0)
}

fn cstr(field: &[u8]) -> String {
    String::from_utf8_lossy(&field[..field.iter().position(|&b| b == 0).unwrap_or(field.len())]).into_owned()
}

/// pax 扩展头里的一项（path、linkpath）：一条条“长度 键=值\n”，长度连自己算在内
fn pax(data: &[u8], key: &str) -> Option<String> {
    let mut i = 0;
    while i < data.len() {
        let sp = i + data[i..].iter().position(|&b| b == b' ')?;
        let len: usize = std::str::from_utf8(&data[i..sp]).ok()?.parse().ok()?;
        let rec = data.get(sp + 1..i + len)?;
        let rec = String::from_utf8_lossy(rec.strip_suffix(b"\n").unwrap_or(rec)).into_owned();
        if let Some(v) = rec.strip_prefix(key).and_then(|v| v.strip_prefix('=')) {
            return Some(v.to_owned());
        }
        i += len.max(1);
    }
    None
}

/// 把 tar 流解到 dest：普通文件、目录、符号链接；硬链接换成复制（应用目录里建不了硬链接）；设备文件之类的跳过。
/// read：解出来的字节数，给进度用
pub(crate) fn untar(mut r: impl Read, dest: &Path, read: &AtomicU64) -> io::Result<()> {
    let mut header = [0u8; 512];
    let (mut long_name, mut long_link): (Option<String>, Option<String>) = (None, None);
    let mut dirs: Vec<(PathBuf, u32)> = Vec::new();
    loop {
        if let Err(e) = r.read_exact(&mut header) {
            // 有的包末尾少了两个全零块
            if e.kind() == io::ErrorKind::UnexpectedEof {
                break;
            }
            return Err(e);
        }
        read.fetch_add(512, Ordering::Relaxed);
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let size = octal(&header[124..136]);
        let padded = size.div_ceil(512) * 512;
        let kind = header[156];
        let take_data = |r: &mut dyn Read| -> io::Result<Vec<u8>> {
            let mut data = vec![0u8; padded as usize];
            r.read_exact(&mut data)?;
            read.fetch_add(padded, Ordering::Relaxed);
            data.truncate(size as usize);
            Ok(data)
        };
        match kind {
            // GNU 长名字、长链接目标；pax 扩展头
            b'L' => {
                long_name = Some(cstr(&take_data(&mut r)?));
                continue;
            }
            b'K' => {
                long_link = Some(cstr(&take_data(&mut r)?));
                continue;
            }
            b'x' => {
                let data = take_data(&mut r)?;
                long_name = pax(&data, "path").or(long_name);
                long_link = pax(&data, "linkpath").or(long_link);
                continue;
            }
            b'g' => {
                take_data(&mut r)?;
                continue;
            }
            _ => {}
        }
        let name = long_name.take().unwrap_or_else(|| {
            let (name, prefix) = (cstr(&header[0..100]), cstr(&header[345..500]));
            if prefix.is_empty() { name } else { format!("{prefix}/{name}") }
        });
        let link = long_link.take().unwrap_or_else(|| cstr(&header[157..257]));
        let mode = (octal(&header[100..108]) & 0o7777) as u32;
        let Some(rel) = entry_path(&name) else {
            io::copy(&mut (&mut r).take(padded), &mut io::sink())?;
            read.fetch_add(padded, Ordering::Relaxed);
            continue;
        };
        let path = dest.join(&rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        match kind {
            b'5' => {
                fs::create_dir_all(&path)?;
                dirs.push((path, mode));
            }
            b'2' => {
                let _ = fs::remove_file(&path);
                symlink(&link, &path)?;
            }
            b'1' => {
                // 硬链接：指向的文件已经解出来了，复制一份
                let _ = fs::remove_file(&path);
                if let Some(target) = entry_path(&link) {
                    fs::copy(dest.join(target), &path)?;
                }
            }
            b'0' | 0 | b'7' => {
                let _ = fs::remove_file(&path);
                let mut f = File::create(&path)?;
                io::copy(&mut (&mut r).take(size), &mut f)?;
                io::copy(&mut (&mut r).take(padded - size), &mut io::sink())?;
                read.fetch_add(padded, Ordering::Relaxed);
                drop(f);
                set_mode(&path, mode)?;
                continue;
            }
            _ => {}
        }
        if padded > 0 && !matches!(kind, b'0' | 0 | b'7') {
            io::copy(&mut (&mut r).take(padded), &mut io::sink())?;
            read.fetch_add(padded, Ordering::Relaxed);
        }
    }
    // 目录的权限最后设：先设成只读的话里面的文件就写不进去了
    for (dir, mode) in dirs.into_iter().rev() {
        set_mode(&dir, mode | 0o700)?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(target: &str, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(not(unix))]
fn symlink(_: &str, _: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // 自己总要能读写：解压、之后的包管理器都要改它们
    fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o600))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> io::Result<()> {
    Ok(())
}

// —— 配置 ——

/// Android 不让应用读这几个 /proc 文件，有的程序（ps、top、包管理器的脚本）离不开：放一份假的，运行时挂上
const FAKE_PROC: [(&str, &str); 5] = [
    ("loadavg", "0.12 0.07 0.02 2/165 765\n"),
    ("stat", "cpu  1957 0 2877 93280 262 342 254 87 0 0\ncpu0 31 0 226 12027 82 10 4 9 0 0\nintr 63361 0 0 0\nctxt 38014093\nbtime 1694292441\nprocesses 26442\nprocs_running 1\nprocs_blocked 0\n"),
    ("uptime", "124.08 932.80\n"),
    ("version", "Linux version 6.1.0 (silky@localhost) #1 SMP PREEMPT\n"),
    ("vmstat", "nr_free_pages 136832\nnr_zone_inactive_anon 196743\nnr_zone_active_anon 2\nnr_zone_inactive_file 72745\nnr_zone_active_file 247437\n"),
];

/// 解压完的系统：DNS、软件源、假的 /proc 文件，最后写上标记
pub(crate) fn configure(rootfs: &Path, d: Distro, m: Mirror, version: &str) -> io::Result<()> {
    let etc = rootfs.join("etc");
    fs::create_dir_all(&etc)?;
    // Ubuntu 的 resolv.conf 是指向 systemd 的符号链接：先删掉，不然写到链接那头去了
    let _ = fs::remove_file(etc.join("resolv.conf"));
    // 手机上读不到系统的 DNS 设置：国内镜像配国内的公共 DNS
    let dns = if m == Mirror::Official { "nameserver 8.8.8.8\nnameserver 1.1.1.1\n" } else { "nameserver 223.5.5.5\nnameserver 119.29.29.29\n" };
    fs::write(etc.join("resolv.conf"), dns)?;
    fs::write(etc.join("hosts"), "127.0.0.1 localhost\n::1 localhost\n")?;
    match d {
        Distro::Alpine => {
            let base = match m {
                Mirror::Official => "https://dl-cdn.alpinelinux.org/alpine".to_owned(),
                m => format!("https://{}/alpine", m.host()),
            };
            let branch = version.split('.').take(2).collect::<Vec<_>>().join(".");
            fs::create_dir_all(etc.join("apk"))?;
            fs::write(etc.join("apk/repositories"), format!("{base}/v{branch}/main\n{base}/v{branch}/community\n"))?;
        }
        Distro::Ubuntu => {
            // ubuntu-base 里没有 CA 证书：软件源走 http（apt 自己核对签名）
            let (_, a) = arch();
            let (official, dir) = if a == "amd64" { ("archive.ubuntu.com", "ubuntu") } else { ("ports.ubuntu.com", "ubuntu-ports") };
            let host = if m == Mirror::Official { official } else { m.host() };
            let sources = format!(
                "Types: deb\nURIs: http://{host}/{dir}\nSuites: {c} {c}-updates {c}-security\nComponents: main universe\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n",
                c = UBUNTU_CODENAME
            );
            fs::create_dir_all(etc.join("apt/sources.list.d"))?;
            let _ = fs::remove_file(etc.join("apt/sources.list"));
            fs::write(etc.join("apt/sources.list.d/ubuntu.sources"), sources)?;
            // proot 里没有 _apt 这个用户能切过去
            fs::create_dir_all(etc.join("apt/apt.conf.d"))?;
            fs::write(etc.join("apt/apt.conf.d/99silky"), "APT::Sandbox::User \"root\";\nAcquire::Retries \"3\";\n")?;
        }
    }
    let proc = rootfs.join(".silky/proc");
    fs::create_dir_all(&proc)?;
    for (name, text) in FAKE_PROC {
        fs::write(proc.join(name), text)?;
    }
    fs::create_dir_all(rootfs.join("tmp"))?;
    set_mode(&rootfs.join("tmp"), 0o1777)?;
    fs::create_dir_all(rootfs.join("root"))?;
    let mark = serde_json::to_vec(&Installed { distro: d, version: version.to_owned() }).map_err(io::Error::other)?;
    fs::write(rootfs.join(MARK), mark)
}

// —— 运行 ——

/// 在 Linux 环境里运行命令：proot 把 rootfs 当根目录，以 root 的身份
#[derive(Clone, Debug)]
pub(crate) struct Runner {
    pub(crate) proot: PathBuf,
    pub(crate) loader: PathBuf,
    pub(crate) home: Home,
    /// 原样挂进去的目录（手机存储、应用自己的目录）
    pub(crate) binds: Vec<PathBuf>,
}

impl Runner {
    /// 用 bash（没装时 sh）-c 运行 script 的进程，工作目录是 cwd
    pub(crate) fn command(&self, cwd: &Path, script: &str) -> Command {
        let rootfs = self.home.rootfs();
        let tmp = self.home.tmp();
        let _ = fs::create_dir_all(&tmp);
        let mut cmd = Command::new(&self.proot);
        cmd.env("PROOT_LOADER", &self.loader).env("PROOT_TMP_DIR", &tmp);
        // 有的手机内核上 proot 的 seccomp 加速会出错：慢一点，稳
        cmd.env("PROOT_NO_SECCOMP", "1");
        cmd.args(["--kill-on-exit", "--link2symlink", "-0", "-r"]).arg(&rootfs);
        for dir in ["/dev", "/proc", "/sys"] {
            cmd.arg("-b").arg(dir);
        }
        for (name, _) in FAKE_PROC {
            cmd.arg("-b").arg(format!("{}:/proc/{name}", rootfs.join(".silky/proc").join(name).display()));
        }
        for dir in &self.binds {
            cmd.arg("-b").arg(dir);
        }
        cmd.arg("-w").arg(cwd);
        let shell = if rootfs.join("bin/bash").exists() { "/bin/bash" } else { "/bin/sh" };
        cmd.args([
            "/usr/bin/env",
            "-i",
            "HOME=/root",
            "LANG=C.UTF-8",
            "TERM=dumb",
            "TMPDIR=/tmp",
            "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            shell,
            "-c",
            script,
        ]);
        cmd
    }
}

/// 装好了 Linux 环境时，在里面运行命令的办法；没装（或者不是 Android）时为 None
pub(crate) fn runner() -> Option<Runner> {
    #[cfg(target_os = "android")]
    {
        use silky_flat::platform::android as droid;
        let home = home()?;
        home.installed()?;
        let lib = droid::native_lib_dir()?;
        let mut binds = vec![PathBuf::from("/storage")];
        if let Some(shared) = droid::shared_storage() {
            binds.push(PathBuf::from(format!("{}:/sdcard", shared.display())));
        }
        if let Some(files) = droid::files_dir() {
            binds.push(files.to_path_buf());
        }
        Some(Runner { proot: lib.join("libproot.so"), loader: lib.join("libproot-loader.so"), home, binds })
    }
    #[cfg(not(target_os = "android"))]
    None
}

// —— 工具 ——

/// 一样可以点一下装上的东西：按钮上的名字、装没装看哪个文件、两个发行版各自的包
pub(crate) struct Tool {
    pub(crate) name: &'static str,
    probe: &'static str,
    alpine: &'static [&'static str],
    ubuntu: &'static [&'static str],
}

pub(crate) const TOOLS: [Tool; 5] = [
    Tool {
        name: t("常用工具"),
        probe: "usr/bin/jq",
        alpine: &["bash", "coreutils", "findutils", "grep", "sed", "gawk", "diffutils", "file", "jq", "curl", "tar", "xz", "unzip", "less"],
        ubuntu: &["file", "jq", "curl", "xz-utils", "unzip", "less", "ca-certificates"],
    },
    Tool { name: "Python", probe: "usr/bin/python3", alpine: &["python3", "py3-pip"], ubuntu: &["python3", "python3-pip", "python3-venv"] },
    Tool { name: "Node.js", probe: "usr/bin/node", alpine: &["nodejs", "npm"], ubuntu: &["nodejs", "npm"] },
    Tool { name: "Git", probe: "usr/bin/git", alpine: &["git", "openssh-client"], ubuntu: &["git", "openssh-client", "ca-certificates"] },
    Tool { name: t("编译工具"), probe: "usr/bin/gcc", alpine: &["build-base"], ubuntu: &["build-essential"] },
];

impl Tool {
    pub(crate) fn installed(&self, rootfs: &Path) -> bool {
        rootfs.join(self.probe).exists()
    }

    fn packages(&self, d: Distro) -> String {
        match d {
            Distro::Alpine => self.alpine,
            Distro::Ubuntu => self.ubuntu,
        }
        .join(" ")
    }

    /// 装上它的命令（在 Linux 环境里运行）
    pub(crate) fn install_script(&self, d: Distro) -> String {
        match d {
            Distro::Alpine => format!("apk update && apk add {}", self.packages(d)),
            Distro::Ubuntu => format!("export DEBIAN_FRONTEND=noninteractive; apt-get update && apt-get install -y --no-install-recommends {}", self.packages(d)),
        }
    }

    pub(crate) fn remove_script(&self, d: Distro) -> String {
        match d {
            Distro::Alpine => format!("apk del {}", self.packages(d)),
            Distro::Ubuntu => format!("export DEBIAN_FRONTEND=noninteractive; apt-get remove -y {} && apt-get autoremove -y", self.packages(d)),
        }
    }
}

/// 在 Linux 环境里跑一段脚本直到结束（装、卸工具）：输出的最新一行随时写进 progress.line；
/// 退出码不是 0 时把最后几行当作错误交回。progress.stop 置上就连同子进程一起杀掉
pub(crate) fn run_script(r: &Runner, script: &str, progress: &Progress) -> Result<(), String> {
    use std::io::BufRead;
    use std::process::Stdio;
    use std::sync::{Arc, Mutex};
    let mut cmd = r.command(Path::new("/"), script);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", r.proot.display()))?;
    // 装包可能要几分钟：切到后台时不被系统杀掉
    let _awake = crate::ai::agent::awake();
    let tail: Arc<Mutex<Vec<String>>> = Arc::default();
    let readers: Vec<_> = [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
        .map(|pipe| {
            let tail = tail.clone();
            std::thread::spawn(move || {
                for line in io::BufReader::new(pipe).lines().map_while(Result::ok) {
                    let line = line.trim().to_owned();
                    if line.is_empty() {
                        continue;
                    }
                    let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                    t.push(line);
                    if t.len() > 12 {
                        t.remove(0);
                    }
                }
            })
        })
        .collect();
    let status = loop {
        if let Some(last) = tail.lock().unwrap_or_else(|e| e.into_inner()).last() {
            *progress.line.lock().unwrap_or_else(|e| e.into_inner()) = last.clone();
        }
        if progress.stop.load(Ordering::Relaxed) {
            crate::ai::agent::kill_tree(&mut child);
            let _ = child.wait();
            return Err(crate::i18n::tr("已取消").to_owned());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    };
    for t in readers {
        let _ = t.join();
    }
    if status.success() {
        Ok(())
    } else {
        Err(tail.lock().unwrap_or_else(|e| e.into_inner()).join("\n"))
    }
}

/// 给 AI 的一句：命令在哪个系统里运行、怎么装东西
pub(crate) fn os_line(i: &Installed) -> String {
    let install = match i.distro {
        Distro::Alpine => "install packages with `apk add <name>` (musl libc)",
        Distro::Ubuntu => "install packages with `apt-get install -y <name>` (run `apt-get update` first if needed)",
    };
    format!(
        "Operating system: Android, with a {} {} Linux userland running under proot (you are root inside it; no systemd, services or kernel modules). \
         Commands run in bash when installed, otherwise sh; {install}. Shared storage is mounted at /sdcard and /storage/emulated/0. \
         If paths there fail with permission denied, the user has not granted \"All files access\": ask them to turn it on in Silky's settings under Local agent.",
        i.distro.name(),
        i.version
    )
}

/// 读到的字节数写成给人看的大小
pub(crate) fn human(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

/// 文件的 sha256（小写十六进制）：下载时边下边算（见 Backend::download），这里给测试核对真的系统包
#[cfg(test)]
fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(ctx.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// 解压下载好的系统包并配置：先解到 rootfs.part，都成了再换上去，中途失败不会留下半个系统
pub(crate) fn unpack(home: &Home, d: Distro, m: Mirror, version: &str, read: &AtomicU64) -> io::Result<()> {
    let part = home.dir.join("rootfs.part");
    let _ = fs::remove_dir_all(&part);
    fs::create_dir_all(&part)?;
    let gz = Gunzip::new(io::BufReader::new(File::open(home.download())?))?;
    untar(gz, &part, read)?;
    configure(&part, d, m, version)?;
    let _ = fs::remove_dir_all(home.rootfs());
    fs::rename(&part, home.rootfs())?;
    let _ = fs::remove_file(home.download());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("silky-linux-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn finds_the_newest_root_filesystem() {
        let yaml = "---\n-\n  title: \"Netboot\"\n  flavor: alpine-netboot\n  file: alpine-netboot-3.24.4-aarch64.tar.gz\n  sha256: aa\n-\n  title: \"Mini root filesystem\"\n  flavor: alpine-minirootfs\n  version: 3.24.4\n  file: alpine-minirootfs-3.24.4-aarch64.tar.gz\n  size: 4029843\n  sha256: 4B14C18F7E90A063B61462EA1462A5732C154BF6ADAD594974FE6487CD98A8DE\n";
        let idx = "https://m/alpine/latest-stable/releases/aarch64/latest-releases.yaml";
        let r = parse_index(Distro::Alpine, idx, yaml).unwrap();
        assert_eq!(r.url, "https://m/alpine/latest-stable/releases/aarch64/alpine-minirootfs-3.24.4-aarch64.tar.gz");
        assert_eq!((r.size, r.version.as_str()), (Some(4029843), "3.24.4"));
        assert!(r.sha256.starts_with("4b14c18f"));
        let sums = format!(
            "{a} *ubuntu-base-24.04.9-base-{arch}.tar.gz\n{b} *ubuntu-base-24.04.10-base-{arch}.tar.gz\n{a} *ubuntu-base-24.04.11-base-riscv64.tar.gz\n",
            a = "1".repeat(64),
            b = "2".repeat(64),
            arch = arch().1
        );
        let r = parse_index(Distro::Ubuntu, "https://c/ubuntu-base/releases/24.04/release/SHA256SUMS", &sums).unwrap();
        assert_eq!(r.version, "24.04.10", "按数字比版本，别的架构不算");
        assert_eq!(r.sha256, "2".repeat(64));
        assert!(r.url.ends_with(&format!("/release/ubuntu-base-24.04.10-base-{}.tar.gz", arch().1)));
        assert!(index_url(Distro::Ubuntu, Mirror::Tuna).starts_with("https://mirrors.tuna.tsinghua.edu.cn/ubuntu-cdimage/"));
    }

    /// 用系统的 tar 打一个带长名字、符号链接、硬链接、可执行位的包，解出来对一对
    #[cfg(unix)]
    #[test]
    fn unpacks_a_root_filesystem() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("untar");
        let src = dir.join("src");
        let long = "d".repeat(120);
        fs::create_dir_all(src.join("bin").join(&long)).unwrap();
        fs::write(src.join("bin/busybox"), "#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(src.join("bin/busybox"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("busybox", src.join("bin/sh")).unwrap();
        fs::hard_link(src.join("bin/busybox"), src.join("bin/hard")).unwrap();
        fs::write(src.join("bin").join(&long).join("f.txt"), "deep").unwrap();
        let tgz = dir.join("a.tar.gz");
        let ok = Command::new("tar").arg("czf").arg(&tgz).arg("-C").arg(&src).arg(".").status();
        if !ok.is_ok_and(|s| s.success()) {
            return;
        }
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let read = AtomicU64::new(0);
        untar(Gunzip::new(File::open(&tgz).unwrap()).unwrap(), &out, &read).unwrap();
        assert_eq!(fs::read_link(out.join("bin/sh")).unwrap(), Path::new("busybox"));
        assert_eq!(fs::read_to_string(out.join("bin/hard")).unwrap(), "#!/bin/sh\necho hi\n");
        assert!(!fs::symlink_metadata(out.join("bin/hard")).unwrap().file_type().is_symlink(), "硬链接换成复制");
        assert_eq!(fs::metadata(out.join("bin/busybox")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::read_to_string(out.join("bin").join(&long).join("f.txt")).unwrap(), "deep", "长名字");
        assert!(read.load(Ordering::Relaxed) > 0);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 拿真的系统包试：SILKY_ROOTFS=下载好的 .tar.gz，SILKY_ROOTFS_SHA256=目录里写的校验值
    #[test]
    #[ignore]
    fn unpacks_a_real_root_filesystem() {
        let Ok(tgz) = std::env::var("SILKY_ROOTFS") else { return;
        };
        if let Ok(want) = std::env::var("SILKY_ROOTFS_SHA256") {
            assert_eq!(sha256_file(Path::new(&tgz)).unwrap(), want.to_ascii_lowercase());
        }
        let out = scratch("real");
        let read = AtomicU64::new(0);
        let t = std::time::Instant::now();
        untar(Gunzip::new(io::BufReader::new(File::open(&tgz).unwrap())).unwrap(), &out, &read).unwrap();
        eprintln!("解出 {} 用了 {:?}", human(read.load(Ordering::Relaxed)), t.elapsed());
        for p in ["bin/sh", "etc/os-release", "usr/bin/env"] {
            assert!(fs::symlink_metadata(out.join(p)).is_ok(), "{p}");
        }
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn pax_records_name_long_paths() {
        let data = b"13 mtime=1.5\n12 path=a/b\n";
        assert_eq!(pax(data, "path").as_deref(), Some("a/b"));
        assert_eq!(pax(data, "linkpath"), None);
    }

    #[test]
    fn paths_cannot_leave_the_root() {
        assert_eq!(entry_path("./usr/bin/x"), Some(PathBuf::from("usr/bin/x")));
        assert_eq!(entry_path("/etc/passwd"), Some(PathBuf::from("etc/passwd")));
        assert_eq!(entry_path("../../evil"), None);
        assert_eq!(entry_path("a/../../evil"), None);
        assert_eq!(entry_path("./"), None);
    }

    #[test]
    fn configures_dns_sources_and_mark() {
        let dir = scratch("conf");
        let home = Home { dir: dir.clone() };
        let root = home.rootfs();
        fs::create_dir_all(root.join("etc")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../run/systemd/resolve/stub-resolv.conf", root.join("etc/resolv.conf")).unwrap();
        configure(&root, Distro::Ubuntu, Mirror::Tuna, "24.04.5").unwrap();
        assert!(fs::read_to_string(root.join("etc/resolv.conf")).unwrap().contains("223.5.5.5"), "链接换成了文件");
        let src = fs::read_to_string(root.join("etc/apt/sources.list.d/ubuntu.sources")).unwrap();
        assert!(src.contains("URIs: http://mirrors.tuna.tsinghua.edu.cn/ubuntu") && src.contains("noble-security"), "{src}");
        assert_eq!(home.installed(), Some(Installed { distro: Distro::Ubuntu, version: "24.04.5".into() }));
        configure(&root, Distro::Alpine, Mirror::Official, "3.24.4").unwrap();
        assert_eq!(fs::read_to_string(root.join("etc/apk/repositories")).unwrap(), "https://dl-cdn.alpinelinux.org/alpine/v3.24/main\nhttps://dl-cdn.alpinelinux.org/alpine/v3.24/community\n");
        assert!(home.size() > 0);
        home.remove().unwrap();
        assert!(home.installed().is_none());
    }

    #[test]
    fn runner_maps_storage_and_uses_bash_when_present() {
        let dir = scratch("runner");
        let home = Home { dir: dir.clone() };
        fs::create_dir_all(home.rootfs().join("bin")).unwrap();
        let r = Runner { proot: "/lib/libproot.so".into(), loader: "/lib/libproot-loader.so".into(), home: home.clone(), binds: vec!["/storage".into(), "/storage/emulated/0:/sdcard".into()] };
        let args = |c: &Command| c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let c = r.command(Path::new("/sdcard/proj"), "ls");
        let a = args(&c);
        assert!(a.windows(2).any(|w| w == ["-b", "/storage/emulated/0:/sdcard"]));
        assert!(a.windows(2).any(|w| w == ["-w", "/sdcard/proj"]));
        assert_eq!(a[a.len() - 3..], ["/bin/sh", "-c", "ls"]);
        assert!(c.get_envs().any(|(k, v)| k == "PROOT_LOADER" && v == Some(std::ffi::OsStr::new("/lib/libproot-loader.so"))));
        fs::write(home.rootfs().join("bin/bash"), "").unwrap();
        assert_eq!(args(&r.command(Path::new("/"), "ls")).iter().rev().nth(2).unwrap(), "/bin/bash");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tools_install_with_each_package_manager() {
        let py = &TOOLS[1];
        assert_eq!(py.install_script(Distro::Alpine), "apk update && apk add python3 py3-pip");
        assert!(py.install_script(Distro::Ubuntu).contains("apt-get install -y --no-install-recommends python3 python3-pip python3-venv"));
        assert!(py.remove_script(Distro::Alpine).starts_with("apk del python3"));
        assert_eq!(human(4029843), "3.8 MB");
    }
}
