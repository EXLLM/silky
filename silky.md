# Silky 管理建议

给fork项目的人的建议

## 一、规模上限

只量**非测试代码**：顶格的 `#[cfg(test)] mod x { ... }` 块算测试；只带 `#[cfg(test)]` 的辅助函数、`impl`、`use` 照常算代码。

| 对象 | 软上限 | 硬上限 |
|---|---|---|
| 单个文件 | 850 行 | 1400 行 |
| 单个 `impl` 块 | 600 行 | 1100 行 |
| 单个函数 | 120 行 | 250 行 |
| 文件里内联的测试 | 300 行 | 360 行 |
| 单独的测试文件（`*_test.rs`、`tests.rs`、`tests/`） | 1200 行 | 2000 行 |
| 单个目录 | 12 个文件 / 8000 行 | 超了就再分一层子模块 |

- **软上限**：写到这里就该想怎么拆了，新文件不要越过它。
- **硬上限**：超了要么当场拆，要么写进白名单并说明原因。
- 检查：`python3 scripts/size.py`（`--soft` 连软上限一起列，`--top 20` 看最长的文件）。目录规模脚本不查，拆的时候自己看。
- 白名单 `scripts/size-allow.txt`：每行写「键 上限 原因」。**上限只许往下调**：拆完一部分就跑 `python3 scripts/size.py --tighten`。新加一项要有说得过去的理由，比如纯数据表（`i18n/en.rs`）或者着色器参数表；"来不及拆"不算理由。
- 每次跑完全量测试后顺手跑一遍 `size.py`。

## 二、模块怎么分

1. **`mod.rs` 只放入口**：开头用 `//!` 说明这个目录里每个子模块管什么，然后是 `mod` 声明和 `pub use`，不写实现。
2. **每个文件第一行写 `//!`**，一两句说清楚它管什么、不管什么。说不清楚通常就是该拆了。
3. **大类型按阶段拆 `impl`**：结构体定义和构造放在 `foo/mod.rs`，各阶段（求解、绘制、输入、动效……）的方法放进 `foo/solve.rs`、`foo/paint.rs` 等文件，各写一个 `impl Foo`。对外 API 不变，只是代码换了位置。字段用 `pub(super)` 给兄弟文件看，不要为了拆分放宽到 `pub(crate)`。
4. **按职责分，不按种类分**：不要建 `types.rs`、`utils.rs`、`helpers.rs` 这种杂物筐。小工具函数放在用它的地方；三处以上都在用，再提到它们共同的父模块里。
5. **依赖方向只朝一边**：`data`、`text`、`media`、`ai` 不 `use crate::view`。界面要的东西由界面把数据传进去，或者在底层定义 trait 让界面去实现。这是以后把它们拆成独立 crate 的前提。
6. **crate 边界**：界面相关的放 `crates/silky_flat`，应用本体放 `app/`，独立的渲染效果（天空、流体、景深、Rig）各自一个 crate。新功能如果不依赖 `app` 的状态，就优先做成 crate。

## 三、测试放哪儿

- 内联测试不超过 300 行时，留在文件末尾的 `#[cfg(test)] mod tests { use super::*; ... }`。
- 超过 300 行就移到同目录的 `foo_test.rs`，源文件里只留下面这三行：

  ```rust
  #[cfg(test)]
  #[path = "foo_test.rs"]
  mod tests;
  ```

  它仍然是 `foo` 的子模块，能看到 `foo` 的私有项，模块名保持原样（`mod think_tests;` 也行）。一个文件里有几个测试模块时，第二个起用 `foo_<模块名>_test.rs`。如果名字跟已有文件冲突（比如 `view/root_test.rs` 是另一个模块），就用 `foo_unit_test.rs`。`foo` 是 `mod.rs` 时用目录名，比如 `agent/agent_test.rs`。
- 搬出去的测试原来靠 `foo` 的 `use` 拿到的类型，要在测试文件里自己 `use`。
- 测试文件里有跨行的字符串字面量时，整体去缩进会改掉字符串内容，那就保留原来的缩进。
- 跨模块的集成测试放 `app/src/tests.rs` 或 crate 的 `tests/` 目录；超过 2000 行就按主题拆。

### 拆分清单

超标的文件和超长的函数都拆完了。白名单里只剩两张数据表：`i18n/en.rs`（英文翻译）和 `silky_sky` 的 `preset`（天空预设参数）。

已经拆完的：`data/store.rs` → `data/settings/` + `data/store/`，`silky_flat/engine.rs` → `engine/`，`ai/agent.rs` → `ai/agent/`，`view/mod.rs` → `view/world.rs`（ChatRoot）+ `view/chat_view/`（ChatView），`silky_flat/pane.rs` → `pane/`，`silky_flat/typeset.rs` → `typeset/`，`view/chat/` 的 `turn.rs`、`render.rs`、`md_render.rs` → 各自的目录，`rise/text.rs` → `rise/text/`，`silky_sky/forest.rs` → `forest/`；`ai/backend.rs`、`motion/scroll.rs`、`text/markdown.rs`、`text/message.rs`、`studio/pages.rs`、`view/vn/mod.rs`、`silky_flat/check.rs`、`renderer/mod.rs`、`silky_sky/sky.rs`、`silky-ai-hd/src/net.rs` → 各自的目录（这一批由 gemini 按步骤拆、逐项验收）。

长函数（`renderer::draw`、`solve::flex`、`moc3::parse`、`gpu::new`、`Forest::new`、`Woods::new`）只用「提取函数」拆：连续的一段原样搬进有名字的小函数，用到的变量变参数、算出来的变返回值。每个都做了拆前拆后的等价检查：确定输出的函数把输出逐字节比（`Woods::new` 的几何、`moc3::parse` 对 13 个真模型和 2600 个变异输入的解析结果、`flex` 对 120 个随机布局的结果），画界面的拿 `SILKY_GOLD` 的截图逐像素比；只建显卡资源的（`gpu::new`、`Forest::new`）只能靠测试和看画面。

搬到更深一层的私有项，可见性要保持原样：原来在 `view/mod.rs` 里私有的，搬到 `view/chat_view/x.rs` 后写 `pub(in crate::view)`，不要放宽成 `pub(crate)`。

文件变成目录后，原来的 `use super::x` 和代码里的 `super::x::` 要改成绝对路径（`crate::view::chat::x`），因为 `super` 往上多了一层。原来在一个文件里、本地定义的名字会遮住 glob 导入进来的同名项（比如 `Seat` 和 `silky_flat::Seat`）；拆开以后两边都是 glob 导入，就会冲突，要给本地的那个单独写一行 `use`。文件里的 `include_bytes!`、`include_str!` 按文件所在的位置找文件，搬进子目录后要多一层 `../`；`wgsl!` 按 crate 根找，不用改。目录的 `mod.rs` 转出各文件时，转出的可见性取文件里最高的那一级（`pub(crate)`、`pub(in crate::view)` 或只写 `use`），否则编译器会警告转出的东西一个也没有。

删没用的 `use` 时只看本机构建会误删：只在 Android、iOS、Windows 上编译的代码用到的导入，在 Linux 上会报「没用到」。拆完至少跑一遍 `bash scripts/android.sh check --abi arm64`，再用 `cargo check --target aarch64-apple-ios -p silky_flat` 和 `--target x86_64-pc-windows-gnu -p silky_flat` 查界面库；应用本体在这两个平台上本机查不了（`ring` 要交叉编译器），要逐个看带 `#[cfg(windows)]`、`#[cfg(target_os = "ios")]` 的代码用到的名字。

## 五、命名和注释

- 跟着周围的代码走：注释说清楚"为什么"，不要复述代码。
- 文件名、模块名用短的英文名词（`solve`、`paint`、`disk`），不要 `xxx_manager`、`xxx_handler`。
- 调参数的地方写明这个值是怎么来的（测出来的、试出来的）。
