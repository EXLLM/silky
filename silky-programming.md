# silky 用了哪些语言，各管什么

这份文件说明项目里五种语言各负责什么：Rust、WGSL、Java、Python、Shell。

先说明一下，作者有rust洁癖，很倾向rust，不会乱加其他语言，请放心

| 语言 | 文件数 | 位置 | 管什么 |
|---|---|---|---|
| Rust | 505 个 `.rs` | 所有 crate、`app/`、`mobile/android` | 整个程序：界面、逻辑、AI 后端、渲染调度、文字、音频、三端的平台接口 |
| WGSL | 53 个 `.wgsl` | `app/src/gpu`、`crates/silky_sky`、`silky_flat`、`silky_fluid`、`silky_depth`、`silky_rig` | 画在显卡上的着色器：模糊、玻璃折射、光学、天空、流体、深度 |
| Java | 5 个 `.java` | `crates/silky_flat/android/java/dev/silky/mobile/` | Android 的薄壳：Activity、SurfaceView、输入法、通知、表情绘制 |
| Python | 5 个 `.py` | `scripts/`（3 个）、`crates/silky_sky/assets/forest/`（2 个） | 开发工具和离线生成素材，不进程序 |
| Shell | 4 个 `.sh` | `scripts/` | 构建、打包、取样例资源，代替 Gradle 和 Xcode 工程 |

下面按语言说明。Java、Python、Shell 三节写了每样东西 用在哪 和 不用在哪。

---

## Rust

**负责：** 程序的全部逻辑。

- `app/`：应用本体，桌面端默认入口（`default-members = ["app"]`）。
- `crates/silky_flat`：界面。平表排版、绘制、窗口、输入、文字、wgpu 渲染器都在这里。
- `crates/silky_rig`：2D 人物（Live2D 之类）的软件光栅化。
- `crates/silky_sky`、`silky_fluid`、`silky_depth`、`silky_shader`：天空、流体、深度、着色器的 CPU 侧准备工作。
- `mobile/android`：Android 的 cdylib，JNI 入口在这里。iOS 窗口也全部用 Rust（objc2）写，没有 Swift 或 Objective-C 文件。
- `silky-ai-hd/`：AI 后端库（独立 workspace，以 path 依赖引入）。

---

## WGSL

**负责：** 在 GPU 上跑的像素和顶点计算。

- 模糊：`app/src/gpu/gauss.wgsl`（可分离高斯，先水平后竖直）、`backdrop.rs` 相关的背景虚化。
- 玻璃与光学：`glass.wgsl`、`glass_polar.wgsl`、`glass_plain.wgsl`、`optic_*.wgsl`。
- 贴图合成：`blit.wgsl`。
- 天空、流体、深度、2D 人物的着色器各在自己的 crate 里。

着色器用 `wgsl!` 宏在编译时按 crate 根找到，Rust 那边的 `wgpu` 在运行时编译它们。

---

## Java（只在 Android）

**负责：** Android 系统要求必须用 Java 调用的那部分，其他一概交给 Rust。

- `SilkyActivity.java`：Activity 的生命周期、权限、焦点、配置变化（横竖屏、深浅色、刷新率）。
- `SilkyView.java`：SurfaceView，把 Surface 交给 Rust，并报告 insets（状态栏、刘海、导航条、软键盘）。
- `SilkyInputConnection.java`：Android 的 `InputConnection`。输入法的组字、提交、联想替换、删除只能用 Java 接口接，然后转给 Rust。
- `SilkyService.java`、`SilkyActivity.java` 里的通知：Android 13 以后要用 `NotificationManager` 发系统通知，也只有 Java 接口。
- `SilkyNative.java`：Rust 的 JNI 入口表（`native` 方法的声明），在 `JNI_OnLoad` 里注册。
- 表情符号（COLRv1 的系统 emoji）由 Java 端画，见 `mobile/README.md`。

**用在这里的理由：** Android 的 Activity、输入法、通知这些接口本身是 Java 的。能用 Rust 直接调，但要自己手写 JNI 的大量样板；这里 5 个文件共 2000 行左右，其中 `SilkyActivity.java` 占了一半多。用 Java 直接调系统接口，比在 Rust 里手写 JNI 的样板更短、更稳。

**不用在哪：**
- 界面、布局、绘制、事件处理、帧调度、文字、音频：全部在 Rust。Java 壳不碰这些，只转发。
- 不用 Gradle，不用 Kotlin。`scripts/android.sh` 直接用 `javac` 和 `d8` 编译这 5 个文件，依赖 JDK 17。
- 不写业务逻辑。`SilkyNative` 的每个方法都只是把参数递给 Rust，Java 里没有状态机、没有缓存。新增功能时先想能不能放进 Rust；只有系统 API 必须 Java 时才加到壳里。
- iOS 没有 Java，也不需要 Swift：iOS 端窗口和生命周期全是 Rust。

---

## Python（三个开发工具，两个素材生成器）

**负责：** 不在程序运行时执行，只在开发和离线生成素材时用。

- `scripts/size.py`：文件规模检查，对照 `silky.md` 的「规模上限」和 `scripts/size-allow.txt`。
- `scripts/state_rec.py`：把 `sprites.csv` 的形象切换时间表叠成视频（需要 Pillow 和 ffmpeg）。开发时看立绘切换效果用。
- `scripts/search_server.py`：本地搜索接口服务。文件头写的是：把 DuckDuckGo 的结果包成 SearXNG、Tavily、Brave、Serper 的格式。它是独立进程，不编译进程序。
- `crates/silky_sky/assets/forest/branches.py`：程序画云杉枝条贴图（numpy + Pillow），用法 `python3 -I branches.py <输出目录>`，产物是 PNG。
- `crates/silky_sky/assets/forest/plants.py`：用 Poly Haven（CC0）的草和蕨拼林下植物贴图，同样是离线跑一次。

**用在这里的理由：** 这些事情要处理图片、表格和统计，Python 的 Pillow 和 numpy 比 Rust 的图像库写起来短得多。它们只在开发机上跑一次，速度不影响程序。

**不用在哪：**

- 程序本体（`app/`、各 crate）不依赖 Python，运行时也不调用 Python。
- python不用来写任何运行时逻辑：界面、渲染、文字都不碰。
- 不用来写后端。
- python很慢 开支太大 作者认为 拿 python 写 silky 的 运行时逻辑 和 后端 是糟糕的行为
- 不用来替代 Rust 测试。检查类的工作（如 `size.py`）是给人看的提示，真正的规矩仍然由 Rust 侧的测试和编译器保证。
- 不把 Python 当"快速版"：它慢，依赖 numpy、Pillow、ffmpeg，换机器要装一堆东西。能用 Rust 写出的小工具就该改用 Rust（`size.py` 完全可以改写成 `cargo xtask`）。
- 注意：用户在 AI 设置里接入的 MCP 服务器可以是 Python 写的，那是用户自己的程序，silky 不带它。`silky-ai-hd/src/mcp.rs` 只负责按命令启动它。

---

## Shell（四个构建脚本）

**负责：** 把 Rust 编译产物打包成各平台能装的东西，并取一次性的样例资源。

- `scripts/android.sh`：`check`、`build`、`install`、`run`。调用 cargo 交叉编译 `.so`，再用 javac、d8、aapt2、zipalign、apksigner 打 APK。不依赖 Gradle。
- `scripts/ios.sh`：在 macOS 上用 cargo 编可执行文件，再手工组装 `.app` 和 `.ipa`，签名。不依赖 Xcode 工程。
- `scripts/proot.sh`：编译 proot 和它的 loader，以 `libproot.so` 的名字放进 APK（Android 10 以后只有 `lib*.so` 能执行）。用于本地 Linux Agent 环境。
- `scripts/fetch_live2d_samples.sh`：取 Live2D 官方样例模型 Mao，放进 `assets/live2d/`，给开发和测试用。

**用在这里的理由：** 这些步骤就是一连串命令行调用，shell 写起来最直接。`android.sh` 不用 Gradle，就是这个原因。

**不用在哪：**

- 不写逻辑。判断、循环、解析、数据结构都在 Rust 里做。脚本里出现复杂的 `if` 和 `awk` 时，应当改用 Rust 小工具（`xtask`）。
- 不跨平台。脚本是 bash，iOS 脚本只能在 macOS 上跑，Windows 要用 WSL 或 Git Bash。
- 不在程序运行时调用。silky 的 Linux Agent（`app/src/ai/linux.rs`）会在用户的 Linux 环境里跑 shell 命令，那是产品功能，不是项目的构建代码。
- 不用来改程序的状态或配置文件。脚本只读取、编译、打包，出错就停下来。

---

## 一句话总结

- **Rust** 写一切运行的东西。
- **WGSL** 写显卡上的像素。
- **Java** 只在 Android 的系统入口处，约 5 个文件。
- **Python** 只在开发机上做检查和离线生成素材，不进程序。
- **Shell** 只负责构建和打包，不写逻辑。
