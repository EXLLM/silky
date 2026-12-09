# Silky

**简体中文** | [English](README_EN.md)

> **最丝滑，特效最繁华的前端，AI 对话客户端**  

如果喜欢silky，请给silky点个star，谢谢！

---

## 效果展示（动图直出 + 2K 视频）

> 表格内为轻量动图预览（GitHub 页面可直接播放），点击下方链接可查看/下载 [`film-out/`](film-out/) 中的 2K MP4。

### 人物受光对比（开启受光 vs 关闭受光）

开启受光后，系统会根据物理天光、森林丁达尔树影光斑、屏幕空间自阴影、背面 HG 透射与双轨白平衡对人物进行实时重打光，并与背景大气环境自然融合。

| 场景 | 开启受光 (Lit) | 关闭受光 (Unlit) |
| :--- | :--- | :--- |
| **晴空 (Clear)** | ![晴空-开启受光](film-out/preview/mao-clear-lit-4k.webp)<br>[▶ 2K 视频 (mao-clear-lit-2k.mp4)](film-out/mao-clear-lit-2k.mp4) | ![晴空-关闭受光](film-out/preview/mao-clear-unlit-4k.webp)<br>[▶ 2K 视频 (mao-clear-unlit-2k.mp4)](film-out/mao-clear-unlit-2k.mp4) |
| **森林 (Forest)** | ![森林-开启受光](film-out/preview/mao-forest-lit-4k.webp)<br>[▶ 2K 视频 (mao-forest-lit-2k.mp4)](film-out/mao-forest-lit-2k.mp4) | ![森林-关闭受光](film-out/preview/mao-forest-unlit-4k.webp)<br>[▶ 2K 视频 (mao-forest-unlit-2k.mp4)](film-out/mao-forest-unlit-2k.mp4) |
| **日落 (Sunset)** | ![日落-开启受光](film-out/preview/mao-sunset-lit-4k.webp)<br>[▶ 2K 视频 (mao-sunset-lit-2k.mp4)](film-out/mao-sunset-lit-2k.mp4) | ![日落-关闭受光](film-out/preview/mao-sunset-unlit-4k.webp)<br>[▶ 2K 视频 (mao-sunset-unlit-2k.mp4)](film-out/mao-sunset-unlit-2k.mp4) |

### 光学玻璃与物理交互演示

| 液态玻璃光照 | 方解石双折射玻璃光照 | 视觉小说晴空方解石玻璃 |
| :--- | :--- | :--- |
| ![液态玻璃光照](film-out/preview/glass-material-light-liquid-4k.webp)<br>[▶ 2K 视频](film-out/glass-material-light-liquid-2k.mp4) | ![方解石双折射玻璃光照](film-out/preview/glass-material-light-calcite-4k.webp)<br>[▶ 2K 视频](film-out/glass-material-light-calcite-2k.mp4) | ![视觉小说晴空方解石玻璃](film-out/preview/glass-vn-clear-calcite-4k.webp)<br>[▶ 2K 视频](film-out/glass-vn-clear-calcite-2k.mp4) |

- **流式回复**：[▶ stream-reply-2k.mp4](film-out/stream-reply-2k.mp4)
- **气泡工具栏水滴分裂与收拢**：[▶ toolbar-drop-pull-collapse-2k.mp4](film-out/toolbar-drop-pull-collapse-2k.mp4)
- **上拉 / 下拉弹射搜索**：[▶ new-chat-pull-search-2k.mp4](film-out/new-chat-pull-search-2k.mp4)
- **抽屉开关**：[▶ drawer-open-close-2k.mp4](film-out/drawer-open-close-2k.mp4)
- **悬停与顶栏交互**：[▶ hover-drawer-bars-2k.mp4](film-out/hover-drawer-bars-2k.mp4)
- **滑块与开关物理**：[▶ choice-toggle-slider-2k.mp4](film-out/choice-toggle-slider-2k.mp4)
- **输入框换行与光标**：[▶ input-newline-2k.mp4](film-out/input-newline-2k.mp4)
- **暗色静止（零帧休眠）**：[▶ idle-dark-2k.mp4](film-out/idle-dark-2k.mp4)

---

## Linux Windows Mac 安装构建与运行

需要较新的 stable Rust（开发时用的是 1.99）。

> 本地构建（linux windows mac freebsd）
（优点：根据自己的硬件做的优化，可以看缺点：构建产物较大，编译需要一段时间）
i5-12600kf实测--release编译耗时3分钟
```bash
git clone https://github.com/EXLLM/silky
cargo run --release
```
> 预编译（优点：无须等待编译，无构建产物生成，缺点：根据作者电脑的电脑硬件做的优化）


根目录的 `cargo build` / `cargo run` 只作用于桌面应用（`app/`）；其他成员要用 `-p` 指定。

- Linux：编译要有 C 编译器、`pkg-config` 和 ALSA 的开发包（朗读的音频输出）。视频背景要系统里有 `ffmpeg` / `ffprobe`；深色模式跟随系统靠 xdg-desktop-portal
- Android / iOS：见 [mobile/README.md](mobile/README.md)

设置在配置目录下的 `silky-ai-chat-3.1/settings.json`，对话记录在数据目录下的 `silky/conversations/`（Linux 上分别是 `~/.config` 与 `~/.local/share`）。API Key 只存在本机的设置文件里。

```bash
cargo test -p silky-chat       # 应用本身
cargo test --workspace         # 所有成员（Android 那一个要 NDK，可以 --exclude silky-ai-chat-android）
```

### Android 版下载

- **预编译 APK（`arm64-v8a`，Android 10 / API 29+）**：前往 [GitHub Releases](https://github.com/EXLLM/silky/releases) 下载 `silky-chat.apk`（`arm64-v8a`）。
- **本地打包**：需安装 Android SDK（`platforms;android-35`、`build-tools;35.0.0`）、NDK 与 JDK 17，执行：
  ```bash
  scripts/android.sh build --abi arm64 --release
  ```
  产物输出在 `target/android-apk/release-arm64-v8a/silky-chat.apk`（支持 16 KB 页对齐，内置 `proot` 用于本地 Agent Linux 环境；发布签名可设置 `ANDROID_KEYSTORE`）。

### iOS 版下载

- **预编译 IPA（`arm64`，iOS 15.0+）**：前往 [GitHub Releases](https://github.com/EXLLM/silky/releases) 下载 `SilkyChat.ipa`（未签名 / Ad-hoc 签名包，可使用 AltStore、SideStore、Sideloadly 等工具自签侧载安装）。
- **本地打包**：需在搭载 Xcode 的 **macOS** 上执行：
  ```bash
  scripts/ios.sh ipa --release
  ```
  产物输出在 `target/ios-app/SilkyChat.ipa`（真机签名可设置 `IOS_SIGN_IDENTITY` 与 `IOS_PROVISIONING_PROFILE`）。

---

## 技术栈

| 领域 | 核心实现 | 技术亮点 |
| :--- | :--- | :--- |
| **前端运行时** | `silky_flat` (自研平表 UI 框架，Rust + wgpu) | **单一世界与统一平表架构**：整个应用是一个普通 Rust 根结构 `World`（`ChatRoot`），无信号树与订阅表；事件/投递箱直接拿 `&mut World` 改字段，副作用走 `Fx`，改动即递增 `EPOCH` 代数；窗口/输入/排版/渲染器全量并入 `silky_flat`；每行 **64 字节**先序节点 `Row`、视图是只读纯函数、`Copy` 事件闭包按字节存表零装箱；变动仅重写受影响平表并逐字节比对（约 `0.15 µs/行`），跨帧 `Slots` 与 Fenwick 树状数组 `ListMem` 留存排版/字形/动画；`write → solve → settle → paint → nodes` 8 子模块增量引擎 + 纯动画 `tick`；**32 字节图元 `FlatInst` + 三张 `Rgba32Float` 数据贴图 + 组变换 `FlatClip::pose`**（滚动/滑页仅改组表 1 条记录，零重发图元）+ `Table::patch` 增量上传与**像素级伤害重绘**；winit / Android JNI / iOS / Headless 全平台后端 |
| **渲染管线** | wgpu + WGSL | Rgba16Float HDR、**双三角形锐化下采样**、**圆角矩形闭式覆盖率积分 (`atan2`)**、**全裁切区抗锯齿去重**、**防像素抖动体系**（`round_edge` 跨零点统一下舍入、`sample_phased` 四相连续插值、`sample_moving` 4×4 Catmull-Rom 重采样） |
| **自定义绘制** | `CustomDraw` 三阶段管线 | `prepare` / `backdrop` / `draw`、**10 相位 CPU 剖析 + 4 段 GPU 编码器剖析 + 1024 具名片段通道内时间戳（零 Pipeline Stall）**、**设备预热线程、零分配帧调度** |
| **着色器运行时** | `silky_shader` | `wgsl!()` 宏、**Hot<T> 热重载**、依赖图自动捕获、双错误域捕获 |
| **字形光栅化** | 自研多项式求积 (`glyph_raster.rs`) | **格林公式环绕数求积**、**解析原函数积分 (不拆折线)**、**`union_coverage` 轮廓重叠/自交精确布尔并集**、**Illinois 超线性求交**、**亚像素吸附 1/65536px**、**无级缩放 `1/64 px` 每帧精确栅格化 (`fine_glyph`)** |
| **长列表虚拟化** | `HeightIndex` + `Seg` 三态流 | **为什么用 $O(\log n)$ 视口二分而非 $O(1)$**：AI 对话为**动态变高列表**（流式长高/代码块折行/卡片折叠），区间检索信息论下界即 $O(\log n)$；若用分桶/空间网格强行换取读端 $O(1)$，任一消息高度变化都会触发后续所有桶 $O(n)$ 级联重建（写放大）；单调 `f64` 精度前缀和 `top` 配合 `dirty_from` 尾写重排，实测 499 条复杂消息二分检索仅 `0.13 µs`、末尾流式追加均摊 $O(1)$；**字符密度折行预估**（防首帧风暴）+ `MEASURE_BASE` 字节预算分摊、**施密特双层迟滞**（消除 Churning）、**`rescale` 与消息内比例锚点零漂移补偿**、**`absorb` 双阈值/负占位 `Seg::Skip` 折叠**、**$O(1)$ 轮询 GC** |
| **弹簧动力学 (三阶/二阶 常微分方程解析解 + 贝塞尔接续)** | `silky_flat::spring` / `segment.rs` / `ease.rs` / `sway.rs` | **二阶三相空间封闭解**：$x(t)=x_t+d·C(t)+(v+ζωd)·S(t)$、`exp_m1(-2st)` 防大数相消、三分支 $C^∞$ 连续<br>**三阶临界阻尼常微分方程闭式解 (`Damping::Smooth`, 默认部分启用)**：$(D+ω)^3x=0$、$x=(A+Bt+Ct^2)e^{-ωt}$、`SMOOTH_RATIO=1.245` 对齐停稳时间，消除连续换目标/流式长高时的加速度跳变顿挫（120Hz 顿感 0.67→0.24px 压入帧抖动噪声）；跟手拖拽/贴底/入场仍用二阶防起步迟滞；不升四/五阶（收益落入噪声且滞后剧增）<br>**四次贝塞尔中途改目标 (部分启用)**：正常起步仍为标准三次 Bézier；仅中途改目标 (`Track::carried`) 时将 $y(u)$ 升为四次以接上一半加速度（`ACCEL_CARRY=0.5`），消除"推一下"顿感；不升五次防过冲距离继续拉长<br>**单调五次贝塞尔落地 (`Spring::landing`)**：临界/过阻尼/三阶弹簧收尾接续位置、速度、加速度（$C^2$ 连续），有限时间内干净归零<br>**统一时间轴按时间求值 (`ease::secs`)**：支持任意时刻 $O(1)$ 跳转、位精度幂等、52+ 解耦弹簧、相空间分段接力与 `stall` 自适应停滞防御 |
| **液态玻璃与光学玻璃 (光学/物理)** | 连续高度场 + 实体光追烘焙 (`glass.rs`, `optic.rs`, `glass_optics.rs`) | **液态玻璃**：高度场微分几何 ($C^2$ 光滑并集/解析 Hessian)、各向异性折射足迹、柯西 65 波段连续光谱色散、一维通量折叠焦散 (能量守恒 <0.5%)、Lekner-Dorf 湿润基底、相变显现 `presence` 防双影、`clarity` 10 点泊松压光<br>**光学玻璃**：真三维实体（竖直侧壁+倒角帽+1px 空气层）、s/p 偏振菲涅尔与全反射折回；三源统一布光（24°/4° 主光源 + 66°/15° 柔光箱 + 4 环穹顶）；计算着色器 EWA 核定点数烘焙细/粗光照图（LRU 24 条目）；底面漫反射 $1/(1-ρR)$ 满足**白炉测试**；线性光 `Rgba16Float` 亮度场 Mip 金字塔 + 硬件 `dpdxFine` 协方差各向异性足迹（16×）；CPU 闭式对拍（Stokes 平板/棱镜偏向角） |
| **偏振光** | 协向量穆勒矩阵 + 光谱傅里叶 LUT + 艾里应力场 + Berry 中性点 (`polar.wgsl`, `polar_optics.rs`, `optic_common.wgsl`, `atmosphere.wgsl`, `luts.wgsl`) | **协向量逆向穆勒矩阵**：`Chain` 无动态下标防局部内存溢写；免反三角全反射相移（复数平方比 $r_s^2, r_p^2$ 求 $\cos\delta,\sin\delta$）与倍角公式免三角 `reframe`；类 HN38 二向色膜光谱等效 $k_1/k_2$（含绿通道色域外负值夹断保正交蓝紫漏光）与长光程去相干 `scramble`<br>**连续光谱积分与载波剥离 LUT**：CIE D65 + 逻辑斯蒂三基光谱矩阵求逆恒等重建（误差 $<10^{-9}$）；`Fourier`（6144 格）/ `Rotation`（3600 格）剥离高频载波 $e^{-ix\kappa_0}$ 存储慢变包络（误差 $<2\times 10^{-4}$），自然涌现米歇尔-列维干涉色<br>**三种物理介质 (`Crystal`)**：**应力玻璃**（自由边界艾里应力函数解析 Hessian $\mathbf{H}_\varphi$ 导出边缘压应力层与 $C^2$ 钢化网格、斜射次主应力差投影、按压 $\ln(r^2+a^2)$ 同心干涉圈与黑十字）、**方解石**（$n_o=1.6584, n_e=1.4864, V_d=48.7$、$e$ 光波法线 2 次迭代与坡印亭矢量 `walk_off` 走离、双像叠加）、**石英**（$n_o=1.5443, V_d=69.8$、Drude 旋光色散与旋光张量斜射衰减）<br>**大气与水体偏振**：`skyview_t.a` 剥离角度因子单积瑞利偏振份额，Berry 四中性点球极平面复多项式共形映射求解偏振方向；水面精确 $r_s/r_p$ 穆勒矩阵反射、闪光 $s$ 偏振与 HDR 色调映射割线斜率 `slope` 补偿；CPU 琼斯矢量参照与 GPU 400 组随机光路对拍 |
| **双流体求解 (流体力学)** | `silky_fluid` (Surface + Ink) | **Surface (色散性浅水 SWE)**：各向同性九点拉普拉斯、$\kappa=\frac{1-c^2\Delta t^2}{12}$ 同时抵消空间 $k^4/12$ 与时间 $c^2\Delta t^2/12$ 截断误差、色散关系精确匹配至 $k^4$ 阶、空间误差 2.6%/各向异性 0.2%<br>**双层嵌套域**：底层穿透/顶层捕获反射 (`trap` 阻抗比)、动态水体搬运避免撕裂<br>**自适应衰减与稳定性**：$E(t)$ 解析指数衰减追踪、`REST_SLOPE=0.002` 零空载、辛欧拉 $\omega\Delta t\le2$ 限制子步 ≤6<br>**狭长槽立方反比阻尼**：$\Delta\gamma\propto r^{-3}$、44px 行 40ms 平复驻波<br>**黎曼不变量透射/捕获边界**：$J_{\text{out}}=\frac{c·h+u_n}{2}$、底层穿透/顶层反射回弹、多层边界连续<br>**活动矩形裁剪**：仅模拟受扰区域、GPU 巨额节省<br>**Ink (不可压缩 Navier-Stokes)**：MAC 交错网格天然避免棋盘格压强振荡<br>**半拉格朗日 RK2 对流**：中点回溯二阶精度、非线性自对流<br>**Chebyshev 加速 Jacobi 压力投影**：24 迭代强制偶数、最优多项式残差衰减 2.5-4×、源项均值减零保 Neumann 可解<br>**MacCormack + 单调三次 Hermite**：预测-校正、无过冲、比双线性更锐利<br>**开放边界狄利克雷零压强**：两端 $p=0$、封闭环→定向溢流、墨水顺畅漫延<br>**源增益解耦**：注入质量与射流初速度独立控制<br>**三次 B 样条上采样**：张量积、预计算 4×4 权重表、单采样 4 次取样完成双三次重构<br> |
| **大气光学、体积光与人物光学** | `silky_sky` (`sky.rs`, `ice.rs`, `drops.rs`, `corona.rs`, `refraction.rs`, `optics.wgsl`, `actor.rs`, `delight.rs`) | **物理大气与体积光**：Hillaire 2020 + Bruneton 三表 LUT、双瓣 HG Mie 散射、森林三级级联阴影 + 48 层半影体积丁达尔效应、$64^3$ 5 八度 FBM 风平流重投影体积云、极光真实发射光谱 (557.7/630.0/391.4nm)、24×12 全天球探针、AgX 色调映射<br>**真实冰晶蒙特卡洛 + 统一光学查找表**：5 种六棱柱冰晶群组后台 **2400 万光线**蒙特卡洛追踪至 `720×360×11` 图层（22°/46° 晕、上下切弧/外接晕、帕里弧、幻日/幻日环、**120° 幻日**、**柱晶上下侧弧**、环天顶/环地平弧、光柱）；`2304×34` 统一光学查找表 `drops_t` 合并彩虹（Airy + 几何光学）、华/云上虹彩（Fraunhofer Airy 斑 + 几何光学，均以 **Lorenz–Mie 严格解**对拍）与球壳大气折射（Edlén 色散，**地平线绿闪**、落日压扁、**下蜃景**与 `shimmer` 热空气闪烁）；曙暮光线/反曙暮晖、地影与金星带、82km 夜光云；**Berry 四中性点天空偏振**与水体/彩虹偏振<br>**人物光学**：立绘轮廓 `R32Float` 多重网格 V(1,1) 泊松充气（$\kappa=32$ 抗锯齿边界）/ 2D Rig 网格独立烘焙分层叠加；赛璐璐去光剥离画师预绘阴影；皮肤 HSV 材质识别；物理天光/森林光斑/屏幕空间自阴影与背面 HG 透射、电介质 GGX+sheen+light wrap、平面正交测光与双轨白平衡 |
| **本地 Agent（双轨工具调用与安全审核）** | `app/src/ai/agent/` + `native.rs` + `subagent.rs` + `review.rs` | **13 个本地工具**：`bash`/`powershell`、`read`（支持读图转 `IMAGE_MARK`）、`write`、`edit`、`glob`、`grep`、`fetch`、`web_search`、`job`（后台命令，≤8 个/256MB 上限/结束主动唤醒）、`task`（子代理 ≤40 步/每步 ≤8 调用/自动收尾汇报）、`todo`（≤30 项）、`ask`（2~8 方案交互式表格）<br>**双轨调用**：原生 Function Calling（OpenAI/Claude/Gemini/DeepSeek/Kimi/智谱/通义/Mistral/OpenRouter，透传思考签名）与纯文本标记 `<agent_start>…<agent_end>` 无缝互转，跨模型切换仍可衔接<br>**安全与隔离**：每次调用独立线程，Esc/切对话/新消息即连子进程树强杀；三层放行（逐次询问 / **AI 安全审核**仅看用户原话裁决 allow/deny/ask 拦截网页/文件诱导 / 直接执行） |
| **无级缩放** | `PageZoom` + `GlyphZoom` + `Snap::handoff` (`zoom.rs`, `geometry.rs`, `atlas.rs`) | **`0.5x~3.0x` 全局逻辑重排缩放**：缩放并入设备像素比，在对数空间以临界阻尼弹簧（`OMEGA=26.0`）或双指跟手捏合缩放；**CPU 图集梯子/精确双模式**（`Balanced` 4 档、`Aggressive` 24 档多线程栅格化，均 `0.5 ms/帧` 落定零跳变；`Exact`/`Fine` `1/64 px` 实时栅格化锐度 `1.000`，连续 2 帧超 `1.5×` 预算自动降级）；**`Snap::handoff` 网格交接**（摆放按 $p$、长度按 $q=pt/s$ 线性交接 + `ahead` 预测，零抖动不裂边）；**最窄宽度预折行防跳行**与 `600ms` 焦点锚定 |
| **交互与物理动画** | `msg_actions.rs`, `render/goo.rs`, `pull.rs`, `bar_drag.rs`, `knob.rs`, `kit.rs`, `swipe.rs` | **水滴分裂气泡工具栏**：下拉消息气泡鼓胀 `swell`、底边水滴三次多项式光滑并集分裂（`Goo::new`）、断颈后横向流开（`spread`）与**三阶临界阻尼颜色过渡**（`TINT_OMEGA`）、逆序吸回气泡脉冲（`SWALLOW`）及点击按钮卷尺收拢扫光（`PRESS_HOLD`）；**上拉/下拉弹射搜索**：长按蓄力下陷弹起、直接上拉撞顶压扁（`SQUASH`）展开搜索框，以及下拉橡皮筋（`DOWN_REACH=60px`）弹弓发射；**顶栏抛掷**：正交速度解耦 + 三次侧向制动 + GPU 墨水融合；**滑块与开关物理**：越界橡皮筋、高速撞头冲量注入、非对称 `Rebound` 撞墙回弹与贴边压扁（`KNOB_SQUASH`） |
| **网络传输** | `silky-ai-hd` (HTTP/1.1/2/3 & UDS) | **打字预热 `prewarm` + `MuxPool` 连接池（H3 120s / H2·H1 50s 保活，零握手等待）+ `cached_tls_config` 1-RTT 票据恢复（显式禁用 0-RTT 防 `POST` 重放）**、**Unix 域套接字 UDS (`unix:` / `http+unix://` 本地直连 HTTP/1.1)**、**无锁 SPSC + Dekker 跨线程**、**零拷贝 SSE (Cow 借用)** |

---

## 支持平台

| 平台 | 状态 |
| :--- | :--- |
| Linux | 支持 |
| Windows | 支持 |
| macOS | 支持 |
| Android | 支持 |
| iOS | 支持 |

## 作者联系方式
作者的电子邮箱：yuehanexllm@gmail.com

## 群聊
discord：
https://discord.gg/NUrHZzNwd
<br>
<br>
qq:
聊天群1090128832
技术群786389943
---

## 说明：本项目不接受 PR

## 核心技术选型与问题解答 (Architecture FAQ)
- [1. 为什么用闭式弹簧而不是 RK4？](#1-为什么用闭式弹簧而不是-rk4)
- [2. 为什么长列表虚拟化用 $O(\log n)$ 视口二分而不是 $O(1)$？](#2-为什么长列表虚拟化用-olog-n-视口二分而不是-o1)
- [3. 为什么不在 GPU 顶点着色器里直接算弹簧？](#3-为什么不在-gpu-顶点着色器里直接算弹簧)
- [4. 为什么长会话首帧贴底（`pin_bottom`）要绕过弹簧？](#4-为什么长会话首帧贴底pin_bottom要绕过弹簧)
- [5. 为什么列表越界采用“强过阻尼外冲 + 临界阻尼折返”的分段接力？](#5-为什么列表越界采用强过阻尼外冲--临界阻尼折返的分段接力)
- [6. 为什么顶栏抛掷在法向侧向采用三次多项式而不是弹簧？](#6-为什么顶栏抛掷在法向侧向采用三次多项式而不是弹簧)
- [7. 为什么加入三阶弹簧与四次（及部分五次）贝塞尔曲线？为什么只部分使用，不加更高阶？](#7-为什么加入三阶弹簧与四次及部分五次贝塞尔曲线为什么只部分使用不加更高阶)
- [8. 为什么采用 CPU 字形图集与梯子/精确缩放，而非 GPU 矢量轮廓？](#8-为什么采用-cpu-字形图集与梯子精确缩放而非-gpu-矢量轮廓)

---

### 1. 为什么用闭式弹簧而不是 RK4？

- **稳定性更好，无额外性能代价**：闭式解单次求值耗时仅 3.2~9.8 ns，与 RK4（3.3 ns）处于同一量级。但在 UI 交互常见参数下，卡顿一帧步长（$\Delta t_{\max} = 1/15\text{s} \approx 66.7\text{ms}$）或高频刚性参数（光标 $\omega = 38$、回弹上限 $\omega = 90$）会导致半隐式欧拉与 RK4 剧烈失稳甚至彻底发散（RK4 误差可达 25~334 px 甚至 $\infty$ 发散崩溃）；而闭式解析解在数学上无条件稳定，误差恒在 $10^{-5}\text{px}$ 量级。
- **不可替代的关键事件时刻解析切开**：撞边、回弹峰值时刻（`peak_time`）、五次落地切入点（`Spring::landing`）均可在帧内通过闭式方程直接解析解出并在时间轴上精确切开，外冲幅度具有严格解析上界；数值积分法只能每帧采样检测或做步内插值。
- **精确落定时刻（零帧 CPU 休眠）**：切段时即通过解析极值与安全化牛顿法算出精确落定时间 `Spring::settle`；动效静止后立即终止渲染循环，进入零帧 CPU 休眠。
所有交互弹簧统一在 [`silky_flat::segment`](crates/silky_flat/src/segment.rs) 中按进程统一时间轴 `ease::secs` 求值，动态目标走 `Spring::track`（切段 + 步内匀速目标），既支持任意时刻 $O(1)$ 跳转，也消除了动态目标的帧间滞后。
- *(详细对比数据与 7 组实测基准请参阅：[为什么用闭式弹簧而不是 RK4？实测对比、成立理由](ARCHITECTURE.md#为什么用闭式弹簧而不是-RK4实测对比成立理由))*

---

### 2. 为什么长列表虚拟化用 $O(\log n)$ 视口二分而不是 $O(1)$？

- **变高列表的信息论理论下界**：固定高度列表可以通过简单的标量除法 $\lfloor y / h_{\text{item}} \rfloor$ 达成 $O(1)$ 寻址。但 AI 聊天界面的消息是**完全动态不可预测的变高列表**（Markdown 多级标题、折行长文本、围栏代码块、思考链面板、动态加载等）。数学上，高度可变且支持动态插入与修改的序列，区间查找的理论复杂度下界即为 $O(\log n)$。
- **避免分桶/网格索引的剧烈写放大**：若为追求读端 $O(1)$ 构建空间哈希网格或固定高度桶（Bucket Index / Spatial Hash），一旦某条历史消息高度发生改变（例如流式吐字、代码块展开收起、图片异步载入），所有后续分桶或全局网格均需级联重建，产生高达 $O(n)$ 的重排开销与频繁的内存重分配。
- **读写权衡的最佳工程解**：Silky 采用**严格单调递增的前缀和物化数组**（`top[i]` 数组）：
  - **读端**：给定当前视口连续垂直区间 $[y_{\text{lo}}, y_{\text{hi}}]$，两端二分查找确定渲染切片区间 $[a, b)$，耗时严格收敛于 $O(\log n)$。在 499 条真实复杂 Markdown 消息实测中，二分检索生成调度流仅耗时 **0.13 µs**（$1.3 \times 10^{-4}\text{ms}$），在微秒级内即告完成；
  - **写端**：`HeightIndex` 配合 `dirty_from` 增量尾写重排，仅重新计算受影响的后缀 $[d, n)$，大模型末尾追加与流式更新均摊开销仅为 $O(1)$，内存零分配；
  - **查端**：消息索引到纵向绝对坐标的转换则是直查物化数组，天然为 $O(1)$。
- *(详细设计机制请参阅：[超长对话虚拟化与 $O(\log n)$ 检索排版体系](ARCHITECTURE.md#超长对话虚拟化与-olog-n-检索排版体系-long-conversation-virtualization-olog-n-indexing--memory-reclamation))*

---

### 3. 为什么不在 GPU 顶点着色器里直接算弹簧？

- **避免计算冗余（几十层 vs 上万顶点）**：一页复杂文本或 UI 面板往往包含数万个顶点。若在顶点着色器里逐顶点解弹簧，每个顶点每帧都要跑一遍复杂的超越函数（$\exp, \sin, \cos$）；Silky 将同动内容划分为层，每层每帧在 CPU 上只做一次标量求值（几十层仅耗费数微秒），变换矩阵写入 Uniform 传给显卡，顶点着色器仅执行廉价加法。
- **保证绝对精确的命中测试（Hit Testing）**：用户点击判定与文字框选必须在 CPU 侧执行。若在 GPU 计算弹簧，CPU 无法感知当前瞬态位置，回读显存会导致致命的管线停滞（Pipeline Stall）；CPU 统一求值保证“点击判定位置 严格等于 视觉渲染位置”。
- **嵌套软裁切与亚像素字形渲染**：多层动画嵌套下的软裁切带需分清层内随动裁切与外层固定裁切；字形光栅化要求严格的 1/4 亚像素对齐，直接移动顶点会破坏栅格锐度并造成字形轮廓边缘抖动。
- **曲线形态通用性**：分层 `Motion` 接受任意 `Fn(f64) -> Pose` 闭式，二阶弹簧、三次贝塞尔、错峰延迟制动、流光扫描无缝复用同一管线。
- *(详细权衡表请参阅：[4. 为何不在 GPU 顶点着色器算弹簧？五大权衡](ARCHITECTURE.md#为何不在-gpu-顶点着色器算弹簧))*

---

### 4. 为什么长会话首帧贴底（`pin_bottom`）要绕过弹簧？

- 打开长会话时，离屏未显示消息采用按需测量与多项式折行启发式预估，真实高度在进入视口前处于测量与修正阶段。
- 若此时使用弹簧动态滚向底部，随着离屏历史消息的高度修正，滚动上限会发生轻微伸缩变化，弹簧会不断“追逐移动目标”，导致视口产生不自然的二次晃动并触发无意义的连续排版重绘。
- `pin_bottom` 直接将当前位置与弹簧内部状态瞬间对齐（`pos = max_raw; max_s.snap(max_raw)`），并将弹性 margin 强制压缩为 0，跳过外部多余整形，集中算力直通首屏呈现。

---

### 5. 为什么列表越界采用“强过阻尼外冲 + 临界阻尼折返”的分段接力？

- **单一阻尼无法兼顾吸能与归位**：用户高速甩动（速度达数千 px/s）撞边时，若用临界阻尼会产生明显的硬性“撞墙顿挫”；若用欠阻尼则会在边界产生眩晕的反复振荡。
- **外冲段冲入泥沼**：外冲采用强过阻尼（$\omega = 4.941, \zeta = 2.830$），特征根为 $-0.90$ 与 $-27.1$，速度按 $\tau \approx 37\text{ms}$ 纯黏性指数衰减，像冲入泥沼般平滑吸收高速动能，峰值时刻 $t^* \approx 0.13\text{s}$ 且与初速度解耦。
- **折返段屏幕空间平滑回拉**：在峰值点无缝切换为临界阻尼（$\omega = 11.0, \zeta = 1.0$）。关键在于**改在屏幕视觉坐标系而非逻辑坐标系求解**：由于深越界橡胶映射具有极高压缩率，在逻辑空间求解会导致回弹初期在屏幕上微动不到半个像素，产生“极值点卡死数十毫秒”的停滞感；在屏幕空间求解则呈现恒定舒适的自然回弹。

---

### 6. 为什么顶栏抛掷在法向侧向采用三次多项式而不是弹簧？

- 顶栏控件长按浮起并松手抛掷时，脱手瞬态速度被分解为沿目标方向的纵向速度 $v_\parallel$ 与法向侧向速度 $\mathbf{v}_\perp$。
- 若用弹簧吸收侧向速度，弹簧恢复力会将控件拉向目标连线，但惯性会导致控件在连线两侧反复横向振荡，产生难看的“蛇形走位”与无限指数拖尾。
- Silky 引入封闭三次多项式侧向衰减方程：$l(t) = v_\perp \cdot t (1 - t/T)^2$（$T \le 0.3\text{s}$），保证在有限时间 $T$ 内使侧向位移与侧向速度干净、同时归零（$C^1$ 速度连续），既保留脱手瞬间顺滑甩出的物理手感，又确保精准定位目标。

---

### 7. 为什么加入三阶弹簧与四次（及部分五次）贝塞尔曲线？为什么只部分使用，不加更高阶？

- **三阶 ODE 弹簧（仅用于“走到一半就会换目标、又不是手直接拖着的”部分场景）**：
  - **为什么加三阶**：二阶弹簧在目标跳变时，加速度会瞬间跳变 $\omega^2 \cdot \Delta$，导致连续转滚轮或流式吐字框一行行长高时出现“一顿一顿”的顿挫感。Silky 新增三阶临界阻尼 ODE $(D + \omega)^3 x = 0$ 的闭式解析解 `respond3`（$x = (A + Bt + Ct^2)e^{-\omega t}$），以 `SMOOTH_RATIO = 1.245` 对齐二阶停稳时间，使换目标时位移、速度、加速度均连续（仅加加速度 jerk 跳变）。在流式长高模拟（每 60~120ms 长 24px，停稳 253ms）中，逐帧位移三阶差分峰值在 60Hz 下从 `2.23px` 降至 `1.21px`，120Hz 下从 `0.67px` 降至 `0.24px`，已降到 $\pm 0.5\text{ms}$ 帧时刻抖动（约 `0.25px`）的噪声水平内。
  - **为什么只部分使用**：三阶从静止起步时加速度从 0 长起，开始动比二阶慢 7~19ms（到 5% 从 `13.6ms` 变为 `24.8ms`），追匀速目标的滞后也从 $2v/\omega$ 增至 $3v/\omega$。因此**仅**用于回弹折返、滚动途中再滚一格、消息框/思考过程/来源卡片/输入框长高、光标滑动、编辑框跟随光标滚动；而**手直接拖着的跟手交互（swipe、拖动）、贴底、入场、折叠、淡入淡出仍保留二阶**，避免跟手时出现看得出来的迟滞。
  - **为什么不加四阶、五阶弹簧**：同一模拟下，四阶起步到 5% 需 `34.6ms`、五阶需 `43.2ms`（每升一阶又慢约 10ms，追匀速滞后也多约 10ms）；而换来的顿感在 120Hz 下仅从 `0.24px` 降到 `0.14px`（已在约 `0.2px` 的帧抖动噪声以下，人眼不可辨），60Hz 下也仅从 `1.21px` 降到 `0.89px`（少 26%）。二阶换三阶是顿感减半且压入噪声，再往上只剩迟滞代价。
- **四次贝塞尔曲线（仅用于“中途改目标”的部分过渡场景）**：
  - **为什么加四次、且只部分使用**：正常从静止起步或不被打断的过渡，依然是标准的 CSS **三次贝塞尔曲线**（与原过渡逐位相同）；手势松手抛掷（`Track::launch`）因为只知道速度、手上的加速度是噪声，也仍用三次。**只有走到一半中途改目标（`Track::carried` / `retarget` / `redirect`）时**，才将 $y(u)$ 升成**四次贝塞尔**（$x(u)$ 仍保持三次，共用同一个 `param` 求根）。如果改目标只接速度不接加速度，抽屉开到一半点关闭时加速度会瞬间从约 `-23` 跳到 `-370` 满程/s²，产生“推一下”的顿挫；四次曲线多出的控制点用于接上一半的当前加速度（`ACCEL_CARRY = 0.5`），跳变减半且整段峰值加速度更低。
  - **为什么不升成五次中途改目标过渡**：多一个控制点虽能让起步加加速度（jerk）也连续，但会继续拉长顺着惯性往外多走的距离——接一半加速度已使多走距离增加约四成，再接 jerk 是在已经多出来的那一截上继续叠加；且在 120Hz 下，接上加速度后剩余顿感已落入 $\pm 0.5\text{ms}$ 帧时刻抖动噪声，再压没有视觉收益。
- **五次贝塞尔曲线（仅用于弹簧收尾落地 `Spring::landing`）**：
  - 在 [`segment.rs`](crates/silky_flat/src/segment.rs) 中，临界/过阻尼/三阶弹簧进入收尾落地距离（`land`）时，会接上后三个控制点全为 0 的**单调五次贝塞尔落地曲线**（$p_0 = d, p_1 = d + \frac{Tv}{5}, p_2 = d + \frac{2Tv}{5} + \frac{T^2 a}{20}, p_3 = p_4 = p_5 = 0$）。整个区间导数始终朝向目标不越界，同时保证**位置、速度、加速度 $C^2$ 连续**，在有限时间 $T \le 4/\omega$ 内干净停到 `(目标, 0, 0)`，消除临界/过阻尼的指数长拖尾。

---

### 8. 为什么采用 CPU 字形图集与梯子/精确缩放，而非 GPU 矢量轮廓？

在无级缩放和高倍率场景下，[`atlas.rs`](crates/silky_flat/src/atlas.rs) 使用 CPU 预栅格化字形图集配合 [`GlyphZoom::Ladder`](crates/silky_flat/src/text.rs#L46) / [`GlyphZoom::Fine`](crates/silky_flat/src/text.rs#L50)，而不改为在着色器里按矢量轮廓逐像素求覆盖率，核心权衡如下：

- **算力摆在不同的地方（避免逐帧千百万次曲线求值烧穿移动端）**：
  - CPU 图集里一个字只栅格化一次（桌面端 release 在 `56` 设备像素下含四个竖直相位仅 `28–65 µs/字`），之后每帧每个像素只需一次贴图采样；
  - 若走 GPU 矢量轮廓，每帧每个像素都必须把穿过该横条的曲线求一遍（汉字几十到上百段，CFF 三次曲线还需先拆成二次）。手机一屏约 `400` 个 `56` 设备像素字、一百多万像素、每像素二三十段曲线，就是**每帧几千万次求值**，且滚动时整屏每帧重画，`damage.rs` 局部重绘无法分担，直接消耗移动端填充率与电量。参考实现实测（RTX 2060）：整屏文字静止 `0.39 ms`，按轮廓缩放升至 `1.26 ms`（8.6k 英文字）；2 倍屏中日韩文字 `0.29 ms → 1.35 ms`。
- **落定零跳变与画质精度**：
  - 静止字形采用 `glyph_raster.rs` 的 `f64` 六次多项式格林公式精确面积积分（误差远小于 `1/255`），并先对重叠笔画做布尔并集（`union_coverage`），叠加 `skrifa` 微调（hinting）与汉字 `even_rows` 规整；`f32` 着色器无法做到同等精度与微调。
  - 若运动中改用着色器里另一套覆盖率公式，停下切回图集时字形与粗细会跳变；而梯子模式（`Ladder`）以终点 `target` 为基准取档（`target × 2^(k/steps)`），**走到终点那一帧画的就是静止时那张位图，无需淡入淡出遮掩**。
- **高倍率图集拥挤已解决，且 Emoji 不适合轮廓着色**：
  - `56` 设备像素汉字带 4 个竖直相位约 `1.1 万`纹素，4096 页可装约 `1500` 块（4 个横向相位全用上也足够一屏几百字），挤满时通过 `end_frame` 回收未绘制字形即可避免整页清空；
  - 彩色字形（Emoji）仅一个相位，且位图 Emoji（CBDT/sbix）本无轮廓、COLR 需在着色器里逐层轮廓求覆盖率并合成，比单色字更昂贵。
- **实测开销与精确档（`GlyphZoom::Fine`）兜底**：
  - 在 `root_test::zoom_costs`（`900×640` 中英混排放大 `1.33×`）实测中：**平衡梯子**（4 档/倍频）总光栅化 `12 ms`、平均 `0.5 ms/帧`；**激进梯子**（24 档/倍频，多线程 `rasterize_many`）总耗时 `18 ms`（滚轮场景 `7.8 ms`）、平均 `0.5 ms/帧`，`typeset_test::zoom_sharpness` 运动锐度 `0.81–0.87`（损失主要来自小数位置三次插值，与档距无关）；纯汉字 `82 ms → 13 / 19 ms`，纯英文 `55 ms → 9 / 15 ms`。
  - 对画质不计代价的**精确模式（`Fine`）**每帧按当前真实字号与 `1/64 px` 亚像素位置实时栅格化并原样采样，运动锐度 **`1.000`**（滚轮 `1.33×` 缩放总耗时 `149 ms`，最慢一帧 `7.3 ms`），且当连续 2 帧超过帧预算 `1.5×` 时自动降级激进档保流畅。
- **专利规避**：按档栅格化配合缩放取样属于传统 Mipmap 思路，完全避开 Slug / Loop–Blinn 等矢量轮廓求覆盖率相关专利（部分有效期至 2033 年前后）。

---
## 第三方资源

- 森林的贴图来自 [Poly Haven](https://polyhaven.com)（CC0），见 `crates/silky_sky/assets/forest/README.md`
- 森林的参考图来自 [pixa bay](https://pixabay.com/photos/sunbeams-sun-fog-heaven-sunrise-1555249)
- 仓库里不带任何动态角色模型或人物立绘：视觉小说的人物由用户自己导入，版权归各自的原作者

## 免责声明与知识产权说明

- 本项目与任何第三方专有 SDK 或商标权利方（包括但不限于 Live2D Inc.）无任何关联
- 详情请查阅 **[DISCLAIMER.md](DISCLAIMER.md)**（法律免责声明与商标通知）。
- 仓库内不包含任何受版权保护的第三方模型、立绘与动作资产。

## 许可证 (License)

[Apache License, Version 2.0](LICENSE) 开源许可证。

## 详细技术实现

很长，所以和README.md分开了，在 **[ARCHITECTURE.md](ARCHITECTURE.md)**。
