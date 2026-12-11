pub(crate) const LINE_HEIGHT: f32 = 24.0;
/// 顶栏高度：消息区顶部的 HUD 行，两端叠放根视图的按钮
pub(crate) const TOP_BAR_H: f32 = 44.0;
pub(crate) const INPUT_TEXT_SIZE: f32 = 14.0;
pub(crate) const INPUT_LINE_HEIGHT: f32 = 18.0;
pub(crate) const INPUT_PAD_X: f32 = 16.0;
pub(crate) const INPUT_PAD_Y: f32 = 10.0;
pub(crate) const GAP_PX: f32 = 20.0;
pub(crate) const PAD_PX: f32 = 24.0;
/// 输入框外框上方的留白（InputView 的 p_5）：对话区可以往下伸进这一段
pub(crate) const CHAT_BLEED: f32 = 20.0;
pub(crate) const EST_MSG_H: f32 = LINE_HEIGHT * 2.0 + 24.0;

pub(crate) use silky_flat::CARET_W;
pub(crate) const CARET_BLINK_MS: u64 = 540;

pub(crate) const EDGE_WINDOW: usize = 9;
pub(crate) const EDGE_WINDOW_F32: f32 = EDGE_WINDOW as f32;

pub(crate) const BUFFER_SEC: f32 = 0.12;
pub(crate) const CATCHUP_TAU: f32 = 0.30;
pub(crate) const SPEED_TAU: f32 = 0.12;
pub(crate) const RATE_TAU: f32 = 0.35;
pub(crate) const DRAIN_TAU: f32 = 0.18;
pub(crate) const REVEAL_MIN: f32 = 18.0;
pub(crate) const REVEAL_FLOOR: f32 = 8.0;
pub(crate) const REVEAL_MAX: f32 = 450.0;

/// 通用文本控件与未传入设置的消息使用的默认上限；聊天页实际读取设置里的 KB 参数
pub(crate) const DEFAULT_MESSAGE_BYTES: usize = 64 * 1024;
pub(crate) use silky_flat::DEFAULT_INPUT_BYTES;
pub(crate) const TRUNC_MARK: &str = "…[truncated]";

/// 底部吸附门限：由 32.0 降至 6.0，避免在距离底部尚远时提前打断 Glide 越界动量
pub(crate) const STICK_SLOP: f32 = 6.0;
pub(crate) const GLIDE_OMEGA: f32 = 24.0;
/// 贴底跟着流式输出往下走的弹簧。一直是二阶：它追的 max_s 已经被一个二阶（MAX_OMEGA）平滑过，两级串起来加速度本来就连续，
/// 再升三阶只多出起步的延迟与追匀速目标的滞后（见 silky_flat::spring::smooth_or_critical）
pub(crate) const FOLLOW_OMEGA: f32 = 16.0;
/// 跟手的弹簧（横划对话、拽出消息工具栏、拖着设置按钮）：目标每帧按帧的时刻在手指的轨迹上取
/// （见 silky_flat 的 VelocityTracker::resample），事件与帧不同频的颗粒感已经没了，弹簧只再压一层噪声。
/// 匀速拖动时落后手指 2/ω ≈ 22ms、停手后几毫秒就停住（以前各处 32～36，落后 55～62ms、停手后还漂 0.1s）
/// 一直是二阶：三阶追匀速目标落后 3/ω，比二阶多落后一半，跟手时看得出；重采样之后目标本来就是连续的，三阶也没什么可平滑的
pub(crate) const HAND_OMEGA: f32 = 90.0;
pub(crate) const FOLLOW_LEAD: f32 = 0.050;
pub(crate) const MAX_OMEGA: f32 = 22.0;
pub(crate) const FLING_FRICTION: f32 = 5.2;

/// 越界回弹·外冲段：近乎纯黏性阻力的过阻尼系统（特征根 −0.90 / −27.1），
/// 速度按 τ≈37ms 指数衰减，位移呈“前快后慢”的 ease-out；到达峰值的时间
/// t* = ln(r2/r1)/(r1−r2) ≈ 0.13s，与甩动速度无关，只有冲出的远近随速度变化。
/// 单位入射速度外冲量 g ≈ 0.033s：1000 / 2000 / 4000 / 9000 px/s → 屏幕上约 23 / 36 / 50 / 63px
pub(crate) const BOUNCE_OUT_OMEGA: f32 = 4.941;
pub(crate) const BOUNCE_OUT_ZETA: f32 = 2.830;
/// 越界回弹·折返段：在屏幕坐标里用临界阻尼从静止收回，x(t) = x0·(1+ωt)·e^{−ωt}。
/// 起步速度为 0、缓缓离开峰值（黏），中段加速，末段 ease-out 干净落定、不过冲；
/// ω=11：约 0.35s 回到 10%，从 50px 起约 0.6s 收到 0.5px 内
pub(crate) const BOUNCE_OMEGA: f32 = 11.0;
pub(crate) const BOUNCE_ZETA: f32 = 1.0;
/// 取消编辑时消息越界后回到原位的弹簧：比手势的回弹慢得多，约 1s 黏黏地收回去
pub(crate) const SOFT_BOUNCE_OMEGA: f32 = 5.0;
/// 越界已经很深时仍带外向速度（拖拽松手 / 惯性接管）：为守住 BOUNCE_REACH 临时启用的临界阻尼上限
pub(crate) const BOUNCE_CATCH_OMEGA_MAX: f32 = 90.0;
/// 逻辑越界安全上限。外冲段允许较深的逻辑越界（屏幕上由 rubber 压缩，最大不超过 RUBBER_CAP），
/// 才能让高速甩动也保有完整的 ease-out 曲线，而不是被硬接住
pub(crate) const OVER_MAX: f32 = 480.0;
/// 外冲段逻辑峰值上限：严格小于 OVER_MAX，惯性再大也碰不到硬墙
pub(crate) const BOUNCE_REACH: f32 = OVER_MAX * 0.75;
/// 输入侧越界阻力：D 为二次阻力深度，GAIN 为边界处初始跟手比
pub(crate) const RUBBER_DEPTH: f32 = 120.0;
pub(crate) const RUBBER_GAIN: f32 = 0.55;
/// 视觉侧越界渐近上限（px）：rubber(150) ≈ 52px，rubber(200) ≈ 57px，与旧版视觉幅度一致
pub(crate) const RUBBER_CAP: f32 = 80.0;
pub(crate) const GLIDE_OVER: f32 = 70.0;
pub(crate) const MAX_FLING_VEL: f32 = 9000.0;

/// 滚轮越界 Glide 模式提前切回弹阈值（px/s）：越界且外向速度低于此值时提前交接，
/// 回弹弹簧继承剩余外向动量自然折返，消除逼近死区时的停滞感
pub(crate) const GLIDE_HANDOFF_VEL: f32 = 240.0;

/// 输入框辉光弹簧
pub(crate) const GLOW_OMEGA: f32 = 10.0;
pub(crate) const GLOW_ZETA: f32 = 0.88;
pub(crate) const GLOW_KICK_SEND: f32 = 8.0;
pub(crate) const GLOW_KICK_TYPE: f32 = 1.6;

pub(crate) const DT_MIN: f32 = 1.0 / 2000.0;

pub(crate) const GLOW_ALPHA: f32 = 0.18;
/// 光标透明度相对辉光增益：0.18 × 2.4 ≈ 0.432，合成白底为 #a1bcf6，保证 2px 细线具有高可读性且保持透蓝
pub(crate) const CARET_TINT_BOOST: f32 = 2.4;
pub(crate) const CARET_GLOW_FLOOR: f32 = 0.65;
pub(crate) const CARET_GLOW_CEIL: f32 = 1.3;

const _: () = {
    assert!(LINE_HEIGHT > 0.0 && INPUT_LINE_HEIGHT > 0.0 && INPUT_TEXT_SIZE > 0.0);
    assert!(INPUT_PAD_X >= 0.0 && INPUT_PAD_Y >= 0.0);
    // 消息列表的上内边距是 PAD_PX − GAP_PX，每条消息自带 GAP_PX 的上边距（见 render.rs）
    assert!(GAP_PX >= 0.0 && PAD_PX >= GAP_PX);
    assert!(EST_MSG_H > LINE_HEIGHT && EST_MSG_H < LINE_HEIGHT * 10.0);

    assert!(CARET_W > 0.0 && CARET_BLINK_MS > 0);
    assert!(GLOW_ALPHA >= 0.0 && GLOW_ALPHA <= 1.0);
    assert!(CARET_TINT_BOOST >= 0.0);
    assert!(CARET_GLOW_FLOOR > 0.0 && CARET_GLOW_FLOOR <= 1.0 && CARET_GLOW_CEIL >= 1.0);
    assert!(GLOW_ALPHA * CARET_TINT_BOOST * CARET_GLOW_CEIL <= 0.75);

    assert!(EDGE_WINDOW > 0);
    assert!(EDGE_WINDOW_F32 as usize == EDGE_WINDOW);
    assert!(BUFFER_SEC >= 0.0 && BUFFER_SEC < 1.0);
    assert!(CATCHUP_TAU > 0.0 && SPEED_TAU > 0.0 && RATE_TAU > 0.0 && DRAIN_TAU > 0.0);
    assert!(REVEAL_FLOOR > 0.0 && REVEAL_FLOOR <= REVEAL_MIN && REVEAL_MIN <= REVEAL_MAX);

    assert!(DEFAULT_INPUT_BYTES <= DEFAULT_MESSAGE_BYTES);
    assert!(TRUNC_MARK.len() < DEFAULT_MESSAGE_BYTES);

    assert!(DT_MIN > 0.0);
    assert!(STICK_SLOP > 0.0 && RUBBER_DEPTH > 0.0);
    assert!(STICK_SLOP < OVER_MAX && RUBBER_DEPTH <= OVER_MAX);
    assert!(OVER_MAX > 0.0 && GLIDE_OVER >= 0.0 && GLIDE_OVER <= OVER_MAX);
    assert!(FLING_FRICTION > 0.0);
    assert!(GLIDE_OMEGA > 0.0 && FOLLOW_OMEGA > 0.0 && BOUNCE_OMEGA > 0.0 && MAX_OMEGA > 0.0);
    assert!(BOUNCE_OUT_ZETA > 1.0 && BOUNCE_ZETA >= 1.0);
    assert!(BOUNCE_CATCH_OMEGA_MAX > BOUNCE_OUT_OMEGA);
    assert!(BOUNCE_REACH > 0.0 && BOUNCE_REACH < OVER_MAX);
    assert!(RUBBER_GAIN > 0.0 && RUBBER_GAIN <= 1.0 && RUBBER_CAP > 0.0);
    assert!(GLIDE_HANDOFF_VEL > 0.0);
    assert!(FOLLOW_LEAD >= 0.0 && FOLLOW_LEAD * FOLLOW_OMEGA < 1.0);
    assert!(MAX_FLING_VEL > 0.0);

    assert!(GLOW_OMEGA > 0.0 && GLOW_ZETA > 0.0);
    assert!(GLOW_KICK_SEND > 0.0 && GLOW_KICK_TYPE >= 0.0);
};
