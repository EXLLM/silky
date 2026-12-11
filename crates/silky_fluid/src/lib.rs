//! 在显卡上解的流体（裸 wgpu + WGSL，片元着色器里来回倒两张贴图，GL ES 3 上也能跑）。
//!
//! - [`Surface`]：液态玻璃的水面。线性化的浅水方程，交错网格，带表面张力（色散）、阻尼与黏度，玻璃的边是池壁。
//!   指针划过玻璃推出一道尾迹，按下去落下一个坑、一圈圈涟漪散开、碰到边再弹回来。玻璃的着色器读水面的高度：
//!   斜率让透过去的画面跟着折射、高光跟着晃，曲率聚出焦散；
//! - [`Ink`]：墨水。Stable Fluids（半拉格朗日平流、涡量约束、压力投影），墨顺着流场卷开、化淡。
//!
//! 两者都按真实时间推进（固定子步、帧率无关），停下来的时候不占显卡：什么时候停由 CPU 按衰减率推算，不必从显卡读回

mod ink;
mod surface;
mod target;

pub use ink::{Ink, InkParams, InkSplat};
pub use surface::{dispersion_kappa, Mover, Readout, Shape, Splat, Surface, SurfaceParams, MAX_MOVERS, MAX_SPLATS};
