//! wgpu 渲染器：把一帧的场景（scene.rs）画进窗口。
//!
//! 每帧的顺序：上传新字形与图片 → 没见过的路径画进路径贴图（见 paths.rs）→ 模糊精灵的卷积 → 自定义绘制的准备 →
//! 定下这一帧重画哪一块（见 damage.rs）→ 主渲染（按场景的批次依次画，遇到要背景的自定义绘制时结束渲染、拷贝、再接着画）→ 呈现。
//!
//! 桌面上主渲染画在半精度浮点目标里，呈现时抖动一次再量化成 8 位（present.wgsl）。直接画在 8 位目标上时，
//! 又淡又宽的半透明（字形模糊的晕、背景虚化上的遮罩、阴影）每混合一次就舍入一次：几十个字的晕叠在一起，舍入误差攒成一块块色斑。
//! 手机上省下这张贴图与多出的一遍全屏绘制（耗电）
//!
//! - `context`：显卡的连接：窗口句柄、GpuContext、适配器与表面的选择；
//! - `globals`：着色器的全局量与贴图的小工具；
//! - `state`：Renderer 的状态、构造与尺寸变化；
//! - `upload`：字形图集与图片的上传；
//! - `plan`：每帧的计划（自定义绘制的信息、重画范围、背景贴图）；
//! - `surface`：表面的配置、取帧、呈现与离屏读回；
//! - `present`：呈现器（抖动量化后画到窗口）；
//! - `pipeline`：主渲染的管线；
//! - `draw`：主渲染一帧的绘制。

mod blur;
#[cfg(test)]
mod tests;
pub mod custom;
mod context;
mod damage;
mod draw;
mod exposure;
mod flat;
mod globals;
mod mips;
mod paths;
mod pipeline;
mod plan;
mod present;
pub mod profile;
mod state;
mod surface;
mod upload;

pub use context::{GpuContext, WindowTarget};
pub use globals::both;
pub use mips::{generate_mips, mip_levels};
pub use custom::{backdrop_supported, current_gpu, float_targets_supported, on_device_ready, on_idle_trim, same_kind, textures_replaced, BackdropContext, BindCache, CustomDraw, DrawContext, FrameUniforms, PrepareContext, PrimitiveInfo, ScratchTextures};
pub(crate) use draw::DrawOutcome;
pub(crate) use state::Renderer;

use context::*;
use globals::*;
use pipeline::*;
use present::*;
use state::*;

#[cfg(test)]
pub(crate) mod present_bench;
