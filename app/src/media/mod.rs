//! 图片、音频、视频素材：导入时解码校验、按显示尺寸画好贴图、播放。
//! 显卡上怎么画见 gpu/，界面上怎么摆见 view/。
//!
//! - `avatar`：头像
//! - `backdrop`：视觉小说的背景图
//! - `video`：视频背景（导入、封面、播放）
//! - `audio`：朗读的音频输出（常驻音频线程）

pub(crate) mod audio;
pub(crate) mod avatar;
pub(crate) mod backdrop;
pub(crate) mod video;
