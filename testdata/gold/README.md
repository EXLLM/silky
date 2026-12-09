# 第 4 阶段离屏基准

> **注意**：平常的 `cargo test` 不比这些图，只有设了 `SILKY_GOLD` 才比。基准是在一台机器上用 Mesa 的 lavapipe
> 软件渲染存的，换显卡、驱动或 Mesa 版本，抗锯齿和舍入都可能差几个像素，所以在你的机器上不一致不一定是你的改动造成的。
> 先在改动前的代码上跑一遍，看哪些本来就不一致，再比较改动后多出来的。

162 张 PNG 由迁移前的平表窗口宿主生成，那个宿主已经不在了，所以这些图不能重新生成，只能保存：它们就是基准。应用对照 156 张，引擎控件页对照 6 张，每个 RGBA 通道都要一致。界面有意改动时，用 `SILKY_GOLD_SAVE` 按新的输出重存对应的图，并在改动说明里写明原因。

在项目根目录使用 Vulkan 软件渲染运行像素测试。保持测试命令中未设置 `SILKY_GOLD_SAVE`。

```bash
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json \
WGPU_BACKEND=vulkan LP_NUM_THREADS=4 SILKY_GOLD="$PWD/testdata/gold" \
cargo test -p silky-chat --lib -- --nocapture --test-threads=1 \
  root_pictures root_vn_picture looks_like_the_saved_pictures expanded_message_geometry input_pictures dialogue_pictures \
  history_pictures field_pictures opens_selects_scrolls_closes_and_settles
```

展开消息默认在 1.25 倍、8 和 11 ms 两种刷新周期下比较几何、同刻完整重绘和冻结图。设 `SILKY_MESSAGE_GEOMETRY=1` 会补测 1 倍、1.5 倍和 16 ms 刷新周期。

引擎自身的控件页也使用同一目录，包含六种尺寸与缩放组合。

```bash
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json \
WGPU_BACKEND=vulkan LP_NUM_THREADS=4 SILKY_GOLD="$PWD/testdata/gold" \
cargo test -p silky_flat --lib flat_page_pictures -- --nocapture
```

成本测量用同一个 Vulkan 后端，独立运行一项测试。每个场景从独立的离屏窗口起步，用固定输入、定时器和刷新时刻驱动。只在窗口要帧时运行帧回调。树处理耗时同时报累计值、更新帧的中位数和最大值。`[cost]` 行给出帧数、绘制次数与图元累计值。

```bash
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json \
WGPU_BACKEND=vulkan LP_NUM_THREADS=4 SILKY_FRAME_STATS=1 \
cargo test -p silky-chat --lib frame_costs -- --nocapture --test-threads=1
```

另跑同一命令并设置 `SILKY_FRAME_COUNTS=1` 可以计数写表、行数、求解和根准备，同时按表统计写入前后的结构差异。该模式的逐表耗时用来定位成本。比较前后总耗时时用上面的命令独立运行三遍，取中位数并记录范围。
