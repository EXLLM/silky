//! 滚动的参数与模式：各种时间常数、滚动模式、惯性与拖动的状态（Coast、Glide）。

use crate::consts::*;
use crate::motion::spring::Spring;

/// 折返最后两个屏幕像素内接上有限时间落地。
pub(super) const BOUNCE_LAND: f32 = 2.0;

/// 界内滑行与贴底在最后几个像素内接上五次落地曲线（见 Spring::landing）。
pub(super) const SETTLE_LAND: f32 = 8.0;

/// 连着转滚轮时 Glide 弹簧的角频率。弹簧收得比两格滚轮的间隔还快时，每一格都是一次“冲出去、慢下来”，
/// 连续滚动的速度随格子一鼓一鼓地脉动（60ms 一格时 ±15%，125ms 一格时 ±37%），文字看上去在抖。
/// 放慢后两格之间的动作连成一条，只转一格时仍用跟手的 GLIDE_OMEGA
pub(super) const WHEEL_RUN_OMEGA: f32 = 12.0;
/// 两格滚轮的间隔（秒）短于前者算连着转，长于后者算单独的一格，中间线性过渡
pub(super) const WHEEL_RUN_GAP: (f32, f32) = (0.12, 0.30);

#[inline]
pub(super) fn wheel_omega(gap: f32) -> f32 {
    let k = ((gap - WHEEL_RUN_GAP.0) / (WHEEL_RUN_GAP.1 - WHEEL_RUN_GAP.0)).clamp(0.0, 1.0);
    WHEEL_RUN_OMEGA + (GLIDE_OMEGA - WHEEL_RUN_OMEGA) * k
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum ScrollMode { Follow, Glide, Drag, Fling }

/// 抬手后在此间隔内到达的 Moved 视为系统惯性；更长间隔说明是新手势（Wayland 等平台不发 Started）
pub(super) const COAST_GAP: f32 = 0.08;

/// 断流判定抬手。有的平台与设备不报告抬手（触控板只发 Moved、没有 Ended），这时抬手只能靠“事件断流”推断：
/// 超时取手势内平均事件间隔的 RELEASE_GAPS 倍，夹在 [RELEASE_MIN, RELEASE_MAX]。
/// 旧实现固定 150ms 且按整段等待衰减速度，抬手后先僵停 150ms、再以不到一成的速度滑行
pub(super) const RELEASE_GAPS: f32 = 3.5;
pub(super) const RELEASE_MIN: f32 = 0.04;
pub(super) const RELEASE_MAX: f32 = 0.15;
/// 停手到抬手之间每秒的速度衰减率：手指在板上停留越久，越可能是“按住停下”而不是甩出
pub(super) const RELEASE_DAMP: f32 = 12.0;

/// 抬手后的系统惯性阶段（macOS 惯性事件以无 Started 的 Moved 形式到达）
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Coast {
    /// 手指在板上，或当前没有手势
    Off,
    /// 已抬手：后续 Moved 是系统惯性，接管时保留速度
    Live,
    /// 惯性已撞边或超时：忽略剩余惯性事件，由回弹 / Fling 物理接管
    Cut,
}

#[derive(Clone, Copy)]
pub(super) struct Glide {
    pub(super) spring: Spring,
    pub(super) omega: f32,
    pub(super) overscroll: bool,
    pub(super) edge: Option<f32>,
    pub(super) handoff: f64,
}
