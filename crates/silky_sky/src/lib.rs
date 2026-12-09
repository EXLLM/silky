//! 真实的天空：晴天、阴雨、日落、星空、极光，全部在显卡上算（裸 wgpu + WGSL），以及它们投到人物、页面上的光影。
//! 另有一幕三维的云杉林（forest.rs）：阳光穿过晨雾，从树干透出一道道光柱（丁达尔效应）。
//!
//! 一帧分几步，都画在离屏纹理里，主渲染之前做完（[`Sky::update`]）：
//! 1. 大气查找表（透射率、多重散射）：换场景才重算；天空视图：太阳动了才重算；
//! 2. 极光图、光照探针：几十毫秒更新一次；
//! 3. 低分辨率的 HDR 天空层：云、极光、银河，抖动着算、与历史累积；
//! 4. 全分辨率合成：星星、光盘、山、水面，色调映射后留在 [`Sky::view`] 里。
//!
//! 窗口里只是把合成结果贴出来，天空一秒更新几十次，窗口照常按屏幕刷新率走，一帧的代价只有一次贴图。
//! 照到人物上的光见 actor.rs（立绘按深度分层的形体见 sprite.rs，去掉画上的明暗见 delight.rs），照到页面上的光见 light.rs，背景图按深度打的光见 relight.rs（灯底下的人物见 lamp.rs）

mod actor;
mod corona;
mod delight;
mod drops;
mod forest;
mod ice;
mod lamp;
mod materials;
#[cfg(test)]
mod mie;
mod light;
mod noise;
mod preset;
mod refraction;
mod relight;
mod sky;
mod sprite;
mod woods;

pub use actor::{eyes, shape_cell, ActorLight, ActorPaint, Lighting, EYES};
pub use delight::delight;
pub use lamp::Lamp;
pub use materials::sprite_materials;
pub use light::{PageInput, PageLight};
pub use preset::Scene;
pub use relight::{cover_uv, Relight, RelightDepth, RelightLook, RelightPaint};
pub use sky::{IceTune, Light, OpticsMask, Sky, SkyInput, SkyNoise};
pub use sprite::{sprite_shape, SpriteShape};

/// 两个离屏用例同时编译 Vulkan 管线时，软件驱动可能崩溃。
#[cfg(test)]
static GPU_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
