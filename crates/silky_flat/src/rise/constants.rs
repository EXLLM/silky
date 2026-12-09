pub const PAINT_ALPHA_EPS: f32 = 1.0 / 510.0;
pub const FINISH_EPS: f32 = 1e-4;
pub const LUT_N: usize = 1024;
pub const SETTLE_DEVICE_PX: f32 = 0.15;
pub const WRAP_EPS: f32 = 0.5;
pub const SIGMA_MIN: f32 = 0.18;
pub const MIN_STAGGER: f64 = 0.0008;

/// 模糊消退指数：σ = blur_from·(1-e)^BLUR_DECAY_EXP。1 为线性，越小模糊保留越久；0.85 左右
pub const BLUR_DECAY_EXP: f32 = 0.85;
/// 入场模糊的实际 σ 相对名义曲线（blur_from 那条）的比例、以及随字号与不透明度变化的上限（CharRiseConfig::blur_reach）。
/// 这两个数对应的是这套入场动画最初定型时（逐字叠上百个副本的版本）的等效 σ：起步时字还很淡、晕只有 1 个多像素，
/// 随不透明度走到约 3.8px（15px 字号），再随名义曲线消退。真高斯按名义 σ（起步 7px）画的话，字一出来就散成一大团看不清的雾
pub const BLUR_BODY: f32 = 0.84;
pub const BLUR_REACH: f32 = 0.35;
/// 行内代码底色块的起始模糊 σ 相对字的 blur_from 的比例（见 paint::paint_backgrounds）
pub const CODE_BG_BLUR: f32 = 0.5;
/// 羽化裁切（clip_behind）：裁切线两侧共这么宽（em）的过渡带，不透明度自左向右加深。
/// 一刀切齐的硬边落在模糊的字上，就是新字与前一个字之间一道清清楚楚的竖线。
/// 字身已基本露出时过渡带右半边随之收拢，见 paint::feather_span
pub const FEATHER_EM: f32 = 0.42;
