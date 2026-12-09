//! 森林（Scene::Forest）：三维云杉林，丁达尔效应阳光穿过雾、从树干和枝叶透出来一道道光柱。
//!
//! 贴图来自 Poly Haven（CC0）：落叶 winter_leaves、土 forest_ground_04、碎石 gravel_floor_02、山坡的地面 forrest_ground_01、冷杉 fir_tree_01 的树皮、
//! 林下的草丛和蕨（grass_medium_01、fern_02，assets/forest/plants.py 拼成一张）；
//! 云杉的枝条是 assets/forest/branches.py 程序画的（颜色 + 每簇针叶的朝向），见 assets/forest/README.md。几何由 woods.rs 按种子生成。
//!
//! 相机平视、镜头往上平移（移轴，Preset::shift）：地平线在画面四分之三高，树干还是竖直的
//!
//! 每次更新（Sky::update 里，画进同一张输出）：
//! 1. 影子图：从太阳看过去的深度，近中远三级。太阳或窗口比例变了才重画，接着烘雾的受光体积（每一级按光线方向 × 高度一摞，
//!    存周围一片里有多少光线没被挡住：半影烘好了，雾里每一步只取两次，见 forest_post.wgsl 的 fs_bake）；
//! 2. 几何：先只画树的深度（按 alpha 镂空），再按深度相等着色（每个像素只着色一次，见 forest_geo.wgsl 的 fs_tree_depth），最后是地形。
//!    表面受的光（线性 HDR）和深度。投影每帧抖动亚像素，时间上累积成抗锯齿。
//!    地面的影子按遮挡物的远近变软（forest_common.wgsl 的 sun_visibility_pcss）；
//!    扇形边上只投影子的树相机这一遍不画（woods::in_view_of）；
//! 3. 太阳露出多少：在太阳周围数天空的像素，眩光和人物的逆光按它减弱（1×1）；
//! 4. 雾：半分辨率（每个像素棋盘格地轮流按 2×2 里最远、最近的那点算），沿视线步进、每一步查受光体积——光柱就是这样来的。与重投影的上一帧累积。
//! 5. 合成：天空、表面、雾、眩光合起来，与上一帧的历史混合（方差裁剪），色调映射成显示颜色。
//!
//! 相机在林道上慢慢漂（一两分钟一个来回），近处的树干与远处的雾一层层错开，看得出是立体的。
//! 贴图解码、网格生成、管线编译都要时间：桌面上放到后台线程（见 Sky::update），好了之前输出一张深色
//!
//! - `build`：本体与构造
//! - `math`：矩阵与相机
//! - `pipes`：管线
//! - `render`：每帧的绘制
//! - `textures`：贴图与缓冲

mod build;
mod math;
mod pipes;
mod render;
mod textures;

pub(crate) use build::*;
use math::*;
use pipes::*;
pub(crate) use textures::*;

#[cfg(test)]
#[path = "forest_test.rs"]
mod tests;
