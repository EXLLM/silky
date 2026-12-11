# silky-gpui：flat 和 gpui 差在哪、gpui 的做法哪里不行

silky 最早跑在 gpui 上，后来换成 silky_ui（gpui 的形状），后来又整个重写成 `crates/silky_flat`。
因为flat是以重构silky_ui时的silky的方式出现的
所以代码里可能会有类似gpui的代码/当时为silky_ui gpui做的但现在又不值得，不该这么做的代码。
不是gpui的做法值得silky学习，恰恰相反silky在尽量摆脱gpui的做法，只不过是没摆脱干净。
这份记的是现在 flat 的做法和 gpui 的差别，以及 gpui 那套为什么不适合 silky。
对照的 gpui 源码是 zed 仓库里的 `crates/gpui`、`crates/gpui_wgpu`。

先说清楚范围：gpui 是给代码编辑器做的。很多选择放在编辑器里是对的，到了 silky 就成了负担。
silky 是聊天加视觉小说，渲染和特效重，主要跑在手机上，只有一个窗口。下面每一条都分成“对通用框架合理、对 silky 多余”和“本身就不行”两种，不混着说。

本机 zed 目录里的 `gpui_custom_shader` 不是 gpui 自带的。那是 silky 当时 fork gpui 想换特效时加的，后来没做下去，直接换成了自研框架。

---

## 一、状态和更新

**gpui**
- 状态放在 `App` 的实体表里（`Entity<T>`），改完要手动 `cx.notify()`。
- 视图之间靠 `observe`、`subscribe`、`emit`（`EventEmitter`）通信，订阅要握着 `Subscription`，丢掉就断开。
- 更新时把实体从表里“借出”，同一个实体再被更新就会 panic。

**flat**
- 整个应用只有一个普通结构体 `World`（`ChatRoot`），处理函数拿到的是 `(&mut World, &mut Fx<World>)`。
- 不需要 notify，也不做读取追踪：任何处理函数跑过，就把一个线程本地的 epoch 加一，Screen 再把挂着的每张表重写一遍。
  新表和旧表逐行比较，没变的行不往下走（`FlatView::rewrite`，每张表有自己的 stale 标记）。
- 面板要根做的事，排一个闭包：`fx.later(|w, fx| w.close_drawers(fx))`。
  这个闭包在这一段结束后、渲染前跑，拿到的是整个世界。

**gpui 的不足**
- **notify 全靠手写。** 漏一次画面就是旧的，多一次就白干一次。旧 silky_ui 量过：90–95% 的根表重写画出来的东西没变。
  原因之一是根 prepare 把整个 ChatView 当成一份状态在读，聊天每 notify 一次就把根拉起来一次（phase 6 的探针，见 silky-handoff-6.md）。
  flat 不再猜依赖，改为比较输出，对错不取决于有没有人记得调 notify。
- **借出模型和异步打架。** 存储有 6 个持有者，异步任务有 54 处要回到状态里；实体借出期间谁再碰它就 panic，只能处处绕开。
  flat 的世界只有一个所有者，任务通过 `post.send` / `post.ask` 排队回来。
- **(已删) 事件枚举加订阅是一层多余的间接。** 设置、对话抽屉、玻璃页、工作台、聊天、选取复制这 6 个面板，各有一个 `XxxEvent` 枚举，根视图各有一个 `xxx_event` 分发函数。
  这一套照搬 gpui 的 `EventEmitter`，经由 silky_ui 的 `listen_in` 留了下来。
  - 每加一个动作要改三处：枚举的分支、发出的地方、分发函数里的分支。
  - 读代码时，从“点了按钮”到“做了什么”要跳一次 match。
  - 现在面板直接排闭包调根的方法（`open_glass`、`studio_open`、`history_rename`、`edit_message`……）。执行顺序和原来相同（都在这一段结束后），`panels.txt` 事件轨迹原样通过。
  - 在 gpui 里，订阅者只拿到自己那一个实体，碰不到全局，枚举是不得不做的封装；flat 的闭包本来就拿到整个世界，这层封装就没用了。
- **`Fx::stop` 和 `prevent_default` 是两回事。** gpui 里两者分开，silky_ui 早期把它们混成了一个；phase 5 拆开了。
  现在只剩 `fx.stop()`（停止传播）和 `hold_focus()`（不让按下改变焦点），名字各说各的事。

## 二、元素、布局、每帧做什么

**gpui**
- 每一帧都重新构建元素树：`request_layout` → `prepaint` → `paint`，布局用 taffy。
- 命中区（`insert_hitbox`）、鼠标监听闭包（`on_mouse_event`）、按键派发树，每帧重新登记一遍。
- 两份帧（`rendered_frame` / `next_frame`）：没变的视图从上一帧按下标区间整段拷贝（`reuse_prepaint` / `reuse_paint`）。

**flat**
- 页面写的是扁平的行表（`Ui<World>`），只在世界变了时重写；滚动、动画、悬停只改节点表，不重跑页面。
- 每张表留着自己的 `Surface`，父表画到子表的位置时把子表拼进来（`Scene.children`，每帧约 1µs）。重放按准备、摆放、绘制三段分开存，哪一段变了就只清那一段及之后。
- 事件由 Screen 按自己存的表派发，不必每帧登记闭包。
- 布局用自己的 flex 求解器，约 700 行，对 taffy 做过模糊比较。

**gpui 的不足**
- **每帧重建，代价跟着树的大小走，而不是跟着变化走。**
  - 换成 flat 后，在同一个引擎上量过（release、普通外观、主线程每帧 ms），设置抽屉主页：悬停 0.134 → 0.099，点击 0.69 → 0.19，滚动 0.31 → 0.14。
  - 页面定制：悬停 2.1 → 0.15，滚动 2.3 → 0.18，折叠 2.3 → 0.50。
  - 帧成本只跟着在动的东西走，有模糊测试 `only_what_moved_is_recomputed` 守着。
- **按下标区间复用的前提是整棵树每帧都重走一遍。** 只要有一个视图不重画，下标就对不上，只能整段拷贝再平移。
  flat 改成每张表保留自己的结果再拼接，SceneMark 这种区间标记已经删了。
- **(已删) taffy 的完整 CSS 面对 silky 是负担。** 这些项 silky 从来没用过，留着只是让求解器每一步多判断几个分支：
  - 百分比内边距（`Dim`）、`Display::None`、`Overflow::Scroll`；
  - `align_self`、`align_content`、`Baseline`；
  - `SpaceAround`、`SpaceEvenly`。
  这一轮全删了，solve.rs 少了 73 行。`Paint.radius` 也从四个角改成了一个数。
  这一条属于“对通用框架合理”：编辑器要接很多不同的布局，silky 只要自己用到的那些。
- **(已删) 两份帧加帧末钩子的思路渗到了别处。** 比如文字缓存按帧淘汰（见第三节），又比如 `refresh` 在帧末才读，晚了一帧。现在改成在帧开始时读。

## 三、文字

**gpui**
- `LineLayoutCache` 有两份：`previous_frame` 和 `current_frame`。一行字这一帧没被用到，帧末交换时就扔掉。
- 字形图集用 etagere 的 `BucketedAtlasAllocator`。只有图片走 `drop_image` 移除，字形从不回收。
- `paint_glyph` 和 `paint_emoji` 分成两个函数，返回值是 `Result<()>`。

**flat**
- 缓存是一张哈希表：还有节点拿着的不丢（看 `Arc` 的引用数）；没人拿着的超过预算后，按最近使用的时刻从旧到新丢到 3/4。没有帧钩子。
- 长段落没查到时，沿着第一段的键找上一个版本，切点和字体都相同的段直接搬字形，结果和从头整形逐位相同。
- 图集是自写的按行分配器 `Shelves`，按需回收；行高大约按 1/8 分档。
- 统一成一个 `draw_glyph(at, Glyph{.., ink: Option<Hsl>})`：`ink` 为 None 就是彩色字形。返回 `()`。

**gpui 的不足**
- **两帧缓存默认每帧都要画到所有文字。** flat 的表不变就不重画，而按帧的缓存会把还在屏幕上的字当成没用过扔掉，下次再整形一遍。
  滚出屏幕再滚回来也一样。这一条是 gpui 每帧重建这个前提带出来的，换成保留模式之后就成了毛病。
- **字形不回收，分配器又只能整桶回收。** 实测在手机倍率（2.5–3.5）下，按 4px 分档的行把 4096 的一页竖着占满了，只装下约 1600 个字。
  结果是每帧整页清空、重新栅格化：移动端掉到 20Hz 以下，字缺一块。
  改成行高按约 1/8 分档、开不了新行时塞进更高的行后，3.5 倍下设置抽屉只用掉 48%，不再清空。
  桌面编辑器的倍率是 1–2、字号也少，碰不到这个问题；手机才会。
- **(已删) 绘制函数返回 `Result`，但没有一个调用者会处理失败。** 应用里到处是 `let _ = pane.draw_xxx(..)`。
  图集装不下时 flat 自己会清页重来，没有需要往上抛的错误，现在都返回 `()`。

## 四、渲染

**gpui**
- 图元种类是固定的：quad、shadow、underline、sprite、path、surface。上游不能加自定义着色器。
- 阴影用 erf 沿 x 方向闭式求积，y 方向只取 4 个点；四个角各一个半径，用 `pick_corner_radius` 按象限选。
- 图片一律 BGRA：`assets.rs` 里的注释是 “A cached and processed image, in BGRA format”，还有 `swap_rgba_pa_to_bgra`。
- `window.refresh()` 就是整窗重画。

**flat**
- `CustomDraw` 分四步：
  - `prepare`：画进自己的离屏目标；
  - `filter_backdrop`：拿到底下已经画好的画面，比如做模糊；
  - `draw`：画进窗口；
  - `pairs` 和 `unchanged`：供局部重画判断。
  玻璃光学、偏振、水墨、天空、视频、深度、立绘受光都走这条路（`app/src/gpu/`）。
- 局部重画（damage.rs）：自己和底下都没变的图元这一帧不画。窗口目标在桌面上是半精度浮点，呈现时再抖动。
- 阴影按行积分，每一行的左右两角各用各的半径，圆角带分段积分。
- 位图一律 RGBA，上传成 `Rgba8Unorm`。

**gpui 的不足**
- **没有自定义着色器，这是 silky 离开 gpui 的导火索。** silky 的卖点就是渲染和特效，固定的图元表做不出来。
  fork 里试过的 `gpui_custom_shader` 只是“一个图元一个片元着色器，加一张只读的背景层级”。
  它没有自己的离屏目标，没有多遍渲染，帧与帧之间也不能留 GPU 状态，玻璃的多遍光学和流体都放不进去
  没有自定义着色器只是导火索，让作者换自研框架的根本原因是作者研究gpui自定义着色器时顺着搜到gpui明确拒绝自定义着色器的消息，作者不希望一个对光学研究极深的项目用的是一个明确拒绝自定义着色器的框架，作者很介意这种行为，看到这个消息后，就算gpui加自定义着色器好用，作者也不会再使用gpui来做silky，这是内心上的介意的，所以无论是客观上还是作者主观上，gpui和silky都不是一路的，所以没再做了，换自研框架了。
  gpui拒绝自定义着色器的消息来源，https://github.com/zed-industries/zed/pull/42905
- **阴影不准。** gpui 的 y 方向只取 4 个点，一个点用一个角的半径，左右两个角不一样时，中间那段的过渡是错的。
  挖空阴影的洞也挖错了位置：没把偏移挪回来。
  flat 的新阴影对 f64 精确卷积在 9 个场景下比过，最坏误差 0.196/255；在 RTX 2060 上耗时是旧算法的 0.84–1.16 倍。
- **BGRA 是 Metal 和 CoreGraphics 的习惯，对 silky 是纯开销。** silky 的图都是 RGBA 进来的：image crate 解码、视频帧、深度估计。
  原来每张图都要先换成 BGRA；立绘去光、深度、受光这些处理又要换回 RGBA 算，算完再换回去。
  这些来回交换（头像、背景、立绘、视频帧、天空、模糊背景）全删了，mip 生成本来就按格式缓存。
- **释放图片要应用自己掐时机。** gpui 的 `drop_image` 一调就从图集里删掉；如果这一帧还要画这张图，就会画出空的。
  silky_ui 时期为此在外面再套一层 `fx.later`，其实推迟不了渲染。
  现在渲染器自己判断：这一帧画到过的贴图先留着，没人画了才放。所以立绘和缩略图都改成了直接 `free_image`。
- **整窗重画对手机不友好。** 聊天页大部分时间只有一小块在动（光标、流式输出、忙碌图标），整窗重画就是白耗电。

## 五、输入

**gpui**
- `KeyDown.is_held`、`KeyUp` 都有；`MouseDown.first_mouse`（窗口没聚焦时的第一次点击）；`MouseExitEvent` 带着按下的键和修饰键。
- 捕获阶段会把每个监听都走一遍。

**flat**
- 捕获阶段只走 `InputFrame.outside`（按下时）和 `Screen.held`（移动和抬起时，即按住时登记过的表）。
  冒泡阶段跳过既没命中、也不在 `pointer_in` 里的表。
- 删掉的：`KeyUp`、`KeyDown.repeat`、`PointerDown.activates`（就是 first_mouse）、`PointerLeave` 的 held 和 mods，以及 `WheelDelta::precise`。
- 触摸手势有自己的 `TouchReader`；手势参数在 Android 上读系统的 `ViewConfiguration`（`TouchTuning`）。

**gpui 的不足**
- **桌面键鼠优先，触摸是后补的。** first_mouse、按住重复、按键抬起，这些是编辑器要的（快捷键、vim 模式）。silky 一处都没用到，留着就得在三个平台各维护一份。
- **捕获阶段走全部监听，代价跟监听数量成正比。** flat 只走真的按住了或者登记过“外面点击”的表，事件轨迹测试 `held.txt` 证明结果一样。

## 六、窗口、平台、异步

**gpui**
- 支持多窗口：`WindowId`、`AnyWindowHandle`、`update_window(id, |window, cx| ..)`，平台层用 HashMap 管窗口，还有 `Window::close`。
- 更新时把窗口借出（lease）。
- `set_window_appearance(Option<WindowAppearance>)`。
- 两种执行器 `ForegroundExecutor` / `BackgroundExecutor`；`cx.spawn(async move |cx| ..)` 里的 `AsyncApp` 随时可能因为应用已经关掉而失败。还有 `Task::ready`。

**flat**
- 一个应用一辈子只有一个窗口（pane）。`PaneId`、窗口 HashMap、`Pane::close` 都删了。
- `set_color_scheme(ColorScheme::{System, Light, Dark})`。
- `fx.spawn` 接一个普通的 future，要改世界就先 `let post = fx.post();`。`Task` 是包在 `async_task::Task` 外面的一层，形状和 smol 一样。
  `on_quit` 是同步的 `FnOnce(&mut W, &mut Fx<W>)`。

**gpui 的不足**
- **多窗口是编辑器的需求。** 手机上只有一个窗口，桌面版也只开一个。窗口 id、窗口表、按 id 去更新，这一整层抽象没有用处，只增加出错的地方。
- **(修过的 bug) 借出模型吞掉了退出钩子。** `fx.quit()` 在窗口借出期间调 `rt.quit()`，`with_pane` 拿不到窗口，就静默地失败了，`on_quit` 钩子一个都没跑。
  这是借出模型典型的坑：借出期间能调用的东西都得想一遍。现在改为 `Rt::quit_in(pane)`。
- **`Option<WindowAppearance>` 用 None 表示“跟随系统”，读的人得猜。** 三个值的枚举直接说清楚。
- **`Task::ready` 和“异步闭包带 cx”的写法**，让每个任务都得处理“应用没了”这种情况。flat 的任务通过 post 排队，应用没了，post 就丢掉。

## 七、几何和颜色

**gpui**
- 泛型的 `Bounds<T>`，加上 `Pixels` / `ScaledPixels` / `DevicePixels` 三种单位。
- `Pixels` 的 `PartialEq` 是自动派生的（按 f32 比，−0 == +0），但 `Ord` 用的是 `total_cmp`，`Hash` 用的是 `to_bits`。

**flat**
- `Rect` 是扁平的 `{x, y, width, height}`。缩放后的单位直接用 f32 / i32。
- `Px` 和 `Weight` 的 `Ord`、`Hash` 都把 ±0 当成同一个值。

**gpui 的不足**
- **(已修) ±0 在相等、排序、哈希三处说法不一。** `-0.0 == 0.0` 为真，但排序说 −0 更小，哈希也不同。
  拿它当 HashMap 的键时（字形键、字重），同一个值可能查成两条。在布局里，宽度相减很容易算出 −0。
- **三种像素单位加泛型的 Bounds**，类型标注比几何本身还长。flat 只在入口换算一次，后面都是普通的数。
