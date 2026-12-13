//! 动画的物理：弹簧与滚动都按时刻求值，只看这一帧的时刻、不按帧数步进。
//! 时间一律用 silky_flat::now()（按刷新锁相的帧时刻），不要用 Instant::elapsed()：
//! 真实时间里每帧的间隔一大一小，人物登场的步子曾经是 86/89/34/34/20/23 像素地走。
//!
//! - `clock`：显示器的刷新间隔（停过一阵后的头一步走多久）
//! - `spring`：按时间求值的弹簧（在 silky_flat），显卡上逐步解的模拟用的 Ticker
//! - `scroll`：消息列表与各抽屉共用的滚动物理（惯性、橡皮筋、回弹）

pub(crate) mod clock;
pub(crate) mod contact;
pub(crate) mod impact;
#[cfg(feature = "elastic-lift")]
pub(crate) mod deform;
pub(crate) mod scroll;
pub(crate) mod spring;
