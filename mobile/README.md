# 移动端（Android / iOS）

三端共用 `crates/silky_flat` 的平表界面和 `crates/silky_flat` 的文字系统、wgpu 渲染器。Android 和 iOS 的窗口与输入直接连接系统接口。

| | Android | iOS |
|---|---|---|
| 生命周期 / 窗口 | 自写的 Java 薄壳（`crates/silky_flat/android/java`）：Activity + SurfaceView，经 JNI 转给 Rust | `UIApplicationMain` + 场景代理，`CAMetalLayer` 背板的 UIView（全部是 Rust，objc2） |
| 主线程 / 事件循环 | 界面跑在 Android UI 线程上：`ALooper` 上挂 eventfd 执行前台任务，`AChoreographer` 驱动帧 | GCD 主队列执行前台任务，`CADisplayLink` 驱动帧 |
| 渲染 | wgpu（真机优先 Vulkan，模拟器默认 GLES） | wgpu（Metal） |
| 文字 | cosmic-text：直接 mmap `/system/fonts`，按系统语言选 CJK 回退；COLRv1 的系统 emoji 由 Java 端画 | cosmic-text：系统字体 |
| 输入法 | 自己实现 `InputConnection`：组字、提交、联想替换、删除都直接作用于界面的输入处理；单行 / 多行、回车键动作、密文按输入框的 `TextInputConfiguration` 设 | 实现 `UITextInput`（marked text、选区、候选框定位） |
| 触摸 | 原始触点交给 `silky_flat::gestures`（点按、平移 + 惯性、长按） | 同左 |
| 系统界面 | 状态栏、刘海、导航条、软键盘都以 insets 报告（键盘逐帧动画） | 同左（safe area + 键盘帧通知） |
| 朗读 | rodio / cpal → AAudio | rodio / cpal → Core Audio，音频会话设成播放类（静音开关打开时照样出声，别的应用的声音压低让路） |
| 通知 | Java 壳发系统通知（`ic_notification` 作状态栏图标）；Android 13 起要用户同意，发第一条消息或打开通知开关时问一次 | UserNotifications；同样在发第一条消息或打开通知开关时请求权限，应用在前台时也以横幅显示 |
| 选文件 | 系统文档选择框（`ACTION_OPEN_DOCUMENT`），选中的文件复制进应用缓存；文件夹整个复制一份 | `UIDocumentPickerViewController`：文件以导入模式复制进临时目录；文件夹在后台整个复制进 tmp/picked |

帧完全按需驱动：界面静止时不出帧，CPU 占用为 0。动态角色立绘、文字模糊、背景虚化在三端都是着色器画的。

## Android

依赖：Android SDK（`platforms;android-35`、`build-tools;35.0.0`）、NDK（r28 测过）、JDK 17，以及装了 Android target 的 rustup 工具链：

```bash
rustup target add aarch64-linux-android x86_64-linux-android
```

不需要 Gradle。`scripts/android.sh` 依次调用 cargo、javac、d8、aapt2、zipalign、apksigner：

```bash
scripts/android.sh run                 # 构建 x86_64 调试包，装到模拟器，启动并跟随 logcat
scripts/android.sh build --abi arm64 --release   # 真机用的 arm64 发布包
scripts/android.sh check               # 只做 cargo check
```

APK 输出在 `target/android-apk/<profile>-<abi>/silky-chat.apk`。

没装 NDK 时也能做完整的类型检查（不链接），做法与下面 iOS 的一样：`ring` 只要几个桩头文件，加 `-ffreestanding` 让 clang 用自带的 `stdint.h`：

```bash
CC_aarch64_linux_android=clang \
CFLAGS_aarch64_linux_android="--target=aarch64-linux-android29 -ffreestanding -isystem <含 assert.h、string.h 的目录>" \
cargo check -p silky-chat --target aarch64-linux-android
```

卡顿时先看帧统计：`adb shell setprop debug.silky.frame_stats 1`，重启应用，`adb logcat -s silky` 每秒一组。`pace` 一行是连续出帧时掉了几次刷新（miss）、最长的帧间隔；再对照 tree / draw / gpu 哪一项超过了刷新周期。

渲染后端可用系统属性覆盖：`adb shell setprop debug.silky.backend vulkan`（或 `gl`），重启应用后生效。模拟器默认用 GLES，因为模拟器的 Vulkan 转译层（gfxstream）容易让模拟器宿主进程崩溃，Flutter 也是同样处理。模拟器的 GLES 表面不能拷贝，抽屉的背景虚化在那里退回柔化色块。

## iOS

着色器由 wgpu 在运行时转成 MSL，不需要 `xcrun metal`。可执行文件名与 `mobile/ios/Info.plist` 的 `CFBundleExecutable` 一致（`silky-ai-chat`）：

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cargo build -p silky-chat --release --target aarch64-apple-ios
```

再把 `target/aarch64-apple-ios/release/silky-ai-chat` 与 `mobile/ios/Info.plist` 放进 `Silky Chat.app`，签名后安装（需要 macOS + Xcode 的签名工具）。

在 Linux 上可以做完整的类型检查（不链接）。`ring` 的构建脚本要编译 C 代码，给它一个只有几个桩头文件的 SDKROOT 即可：

```bash
SDKROOT=<含 usr/include/{TargetConditionals,assert,string}.h 的目录> \
CC_aarch64_apple_ios=clang CFLAGS_aarch64_apple_ios=--target=arm64-apple-ios14.0 \
cargo check -p silky-chat --target aarch64-apple-ios
```

## 平台约束

- 移动端的应用就是一个全屏窗口：弹窗、对话框都在窗口内自绘（与桌面端同一套界面），不开系统窗口。
- iOS 进后台后系统只多给约 30 秒运行时间（`beginBackgroundTask`）：这段时间里写完的回复照常发通知；写不完的随应用一起被挂起，挂得久了连接可能断开。
