//! 链接 Live2D Cubism Core（官方的模型形变库，见 src/core.rs）。
//!
//! Core 是 Live2D 的专有软件，不随源码发布（Live2D Proprietary Software License Agreement），要自己从
//! <https://www.live2d.com/sdk/download/native/> 下载 Cubism SDK for Native、接受许可后解压。按顺序找：
//! 1. 环境变量 LIVE2D_CUBISM_CORE_DIR：SDK 里的 Core 文件夹（底下有 include/、lib/）；
//! 2. 与本仓库同级、名字以 CubismSdkForNative 开头的文件夹，往下两层以内的 Core 文件夹。
//!
//! 找不到时照样能编译，只是读不了 Live2D 模型（读的时候报“没有 Live2D Cubism Core”）

use std::path::{Path, PathBuf};

/// dir 是不是 SDK 的 Core 文件夹
fn is_core(dir: &Path) -> bool {
    dir.join("include/Live2DCubismCore.h").is_file()
}

/// 与仓库同级的 SDK 文件夹里找 Core
fn sibling_core(workspace: &Path) -> Option<PathBuf> {
    let parent = workspace.parent()?;
    let mut sdks: Vec<PathBuf> = std::fs::read_dir(parent).ok()?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("CubismSdkForNative"))).collect();
    // 有几个版本时用名字最大的（一般是最新的）
    sdks.sort();
    for sdk in sdks.iter().rev() {
        if is_core(&sdk.join("Core")) {
            return Some(sdk.join("Core"));
        }
        let Ok(rd) = std::fs::read_dir(sdk) else { continue };
        let mut inner: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path().join("Core"))).filter(|p| is_core(p)).collect();
        inner.sort();
        if let Some(core) = inner.pop() {
            return Some(core);
        }
    }
    None
}

/// 这个目标平台用 Core 的哪个静态库：(所在文件夹, 库名)
fn static_lib(core: &Path) -> Option<(PathBuf, &'static str)> {
    let os = std::env::var("CARGO_CFG_TARGET_OS").ok()?;
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").ok()?;
    let lib = core.join("lib");
    let unix = |dir: PathBuf| Some((dir, "Live2DCubismCore"));
    match (os.as_str(), arch.as_str()) {
        ("linux", "x86_64") => unix(lib.join("linux/x86_64")),
        ("linux", "aarch64") => unix(lib.join("experimental/linux/arm64")),
        ("android", "aarch64") => unix(lib.join("android/arm64-v8a")),
        ("android", "x86_64") => unix(lib.join("android/x86_64")),
        ("android", "x86") => unix(lib.join("android/x86")),
        ("macos", "x86_64") => unix(lib.join("macos/x86_64")),
        ("macos", "aarch64") => unix(lib.join("macos/arm64")),
        // Core 只有 MSVC 的库，windows-gnu 链不上
        ("windows", _) if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e != "msvc") => None,
        ("windows", "x86_64" | "x86") => {
            // 与 Rust 用的 C 运行库一致：默认动态（MD），开了 crt-static 用静态（MT）。VS 2022 的那一份
            let crt_static = std::env::var("CARGO_CFG_TARGET_FEATURE").is_ok_and(|f| f.split(',').any(|f| f == "crt-static"));
            let arch = if arch == "x86" { "x86" } else { "x86_64" };
            Some((lib.join(format!("windows/{arch}/143")), if crt_static { "Live2DCubismCore_MT" } else { "Live2DCubismCore_MD" }))
        }
        _ => None,
    }
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(cubism_core)");
    println!("cargo:rerun-if-env-changed=LIVE2D_CUBISM_CORE_DIR");
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let core = match std::env::var_os("LIVE2D_CUBISM_CORE_DIR") {
        Some(dir) => Some(PathBuf::from(dir)).filter(|d| is_core(d)),
        None => workspace.canonicalize().ok().and_then(|w| sibling_core(&w)),
    };
    let Some(core) = core else {
        println!("cargo:warning=没有找到 Live2D Cubism Core（见 crates/silky_rig/build.rs）：Live2D 模型读不了");
        return;
    };
    let Some((dir, name)) = static_lib(&core) else {
        println!("cargo:warning=Live2D Cubism Core 没有这个平台的库：Live2D 模型读不了");
        return;
    };
    let file = if name.starts_with("Live2DCubismCore_") { dir.join(format!("{name}.lib")) } else { dir.join(format!("lib{name}.a")) };
    if !file.is_file() {
        println!("cargo:warning=找不到 {}：Live2D 模型读不了", file.display());
        return;
    }
    println!("cargo:rerun-if-changed={}", file.display());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static={name}");
    println!("cargo:rustc-cfg=cubism_core");
}
