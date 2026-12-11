use crate::rise::{
    constants::{BLUR_REACH, FINISH_EPS, MIN_STAGGER},
    easing::Bezier,
};

/// 哪些字素各占一个错峰位。换行与零宽字符（ZWSP、ZWJ、方向标记……）在任何模式下都不占位、不播放动画
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // EachVisible 是留给调用方的配置项，目前各处都用 EachUnit
pub enum StaggerMode {
    /// 有墨迹的字与空格各占一个：空格也占一个错峰位（不画任何东西），打字的节奏连贯地穿过空格
    EachUnit,
    /// 只有有墨迹的字占：空白跟着前一个字，没有自己的入场
    EachVisible,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharRiseConfig {
    pub duration: f32,
    pub stagger: f32,
    pub max_total_delay: f32,
    /// 积压的字按 max_total_delay 压缩错峰间隔时的下限（秒）。加载动画要在固定时长内扫过整段长文，下限放得很低
    pub min_stagger: f32,
    /// 起始水平位移（em），对应 CSS translateX；负值表示自左侧滑入
    pub shift_em: f32,
    /// 起始竖直位移（em），对应 CSS translateY；正值表示自下方升起，负值自上方落下（倒放时就是向上飘走）
    pub rise_em: f32,
    pub scale_from: f32,
    pub opacity_stop: f32,
    /// 起始不透明度：入场的字从这个不透明度开始，0 为完全透明
    pub opacity_from: f32,
    pub blur_from: f32,
    /// 竖直方向模糊 σ 与水平方向之比。1 为各向同性（自下方升起、原地淡入的字）；
    /// 只做水平滑入的字取小值，模糊顺着运动方向拖开、不向上下扩散：
    /// 各向同性的晕上下各伸出约 2.2σ，比字还高，连续快速输入时每个字又被前一个字身后的裁切线切成一窄条，
    /// 整串新字看上去是一根根被上下拉长的竖条
    pub blur_aspect: f32,
    /// 模糊阶段的墨量增益：模糊后的覆盖度乘以 1 + gain·(1 - e)，模糊越重字越黑，清晰时回到 1。
    /// 真实高斯模糊会把墨量摊薄，细笔画模糊后只剩一层淡灰；增益让模糊中的字保持浓重
    pub blur_ink_gain: f32,
    /// 模糊 σ 的上限：不超过 blur_reach·字号·缩放·√不透明度（见 paint::motion_at）；0 为不限，σ 就是 blur_from 那条曲线
    pub blur_reach: f32,
    pub stagger_mode: StaggerMode,
    /// 从最后一个字往前扫。按行放行的加载动画由 LoadFeed 决定行的顺序
    pub reverse: bool,
    pub max_slots: usize,
    /// 关掉时入场只有位移、缩放与淡入，不模糊
    pub blur: bool,
    pub reduced_motion: bool,
    pub easing: Bezier,
    /// 入场中的字在左侧按前一个字此刻的视觉右缘裁切：自左滑入时只从前一个字的右边“钻出”，
    /// 视觉上不压到、不碰到前面的字
    pub clip_behind: bool,
    /// clip_behind 时每个字至少可见滑动的距离（em）。紧贴前一个字又不压到它时，可见滑动最多只有字自身的宽度，
    /// j、l 这类窄字母几乎看不出滑动；窄于此值的字把裁切线左移补足，多出的一段画在前一个字底下
    pub min_travel_em: f32,
    /// 删除的字倒放入场动画退场（输入框）：位置、模糊、不透明度原路倒回，滑入的字从哪里来就退回哪里去。
    /// 消息正文只会追加，不需要
    pub exit_anim: bool,
    /// 退场倒放的速度相对入场的倍数
    pub exit_speed: f32,
    /// 一次删掉多个字时相邻两个字退场的间隔（秒）
    pub exit_stagger: f32,
    /// 一次删掉多个字时退场波浪最长多久（秒），None 与入场一样按 max_total_delay
    pub exit_max_delay: Option<f32>,
    /// 新字一出发就落定、不播放入场；退场仍按这份参数倒放（只关掉打字动画、留着删除动画时）
    pub instant_enter: bool,
    /// 编辑插入的新字最多比此刻晚多少秒开始入场（输入框）。新字默认紧接前文仍在排队的字、按 stagger 错峰，
    /// 打字快过错峰间隔（约 36 字 / 秒，按住键连发时就会）会越积越多，字与光标越落越远；
    /// 设上限后积压的字一并提前，打多快都跟手。粘贴、输入法上屏的一串字之间仍按 stagger 错峰。默认不限
    pub max_backlog: f32,
    /// 新字离上一个字开始入场不到这么久（秒）时跟它同时开始，几个字作为一个整体滑入（输入框）。0 为不合并
    pub burst_gap: f32,
}

/// 单行可动画字素槽上限。消息正文上限 64KB，字素数不可能超过此值，
/// 长段落不再触发“超限即整条放弃动画、未出场字符瞬间弹出”的断崖
const MAX_SLOTS_LIMIT: usize = 65536;
const MAX_DURATION: f32 = 30.0;
const MAX_STAGGER: f32 = 5.0;
const MAX_TOTAL_DELAY: f32 = 60.0;
const MAX_RISE_EM: f32 = 16.0;
const MAX_BLUR_FROM: f32 = 64.0;
const MAX_INK_GAIN: f32 = 8.0;

/// 默认值对齐 CSS：
/// `transform: translate(-1.8em, 1em) scale(0.7); filter: blur(9px);`
/// 初始模糊取 10.5px（原稿 8px 的略大版本），消退曲线为 √(1-e)，模糊持续更久。blur_ink_gain 默认 0，即不额外加深
/// `animation: charRise 0.8s cubic-bezier(0.22, 1, 0.36, 1)`，opacity 在 40% 关键帧到 1。
/// CSS 的 animation-timing-function 作用于每个关键帧区间：opacity 区间为 0%→40%，
/// 即 opacity = ease(p / 0.4)；transform / filter 只有 0% 与 100% 两帧，即整段 ease(p)
impl Default for CharRiseConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl CharRiseConfig {
    pub const DEFAULT: Self = Self {
        duration: 0.8,
        stagger: 0.028,
        max_total_delay: 1.4,
        shift_em: -1.8,
        rise_em: 1.5,
        scale_from: 0.7,
        opacity_stop: 0.40,
        opacity_from: 0.0,
        blur_from: 10.5,
        blur_aspect: 1.0,
        blur_ink_gain: 0.0,
        blur_reach: BLUR_REACH,
        stagger_mode: StaggerMode::EachUnit,
        reverse: false,
        max_slots: MAX_SLOTS_LIMIT,
        blur: true,
        reduced_motion: false,
        easing: Bezier::CSS_RISE,
        clip_behind: false,
        min_travel_em: 0.0,
        min_stagger: MIN_STAGGER as f32,
        exit_anim: false,
        exit_speed: 1.0,
        exit_stagger: 0.028,
        exit_max_delay: None,
        instant_enter: false,
        max_backlog: f32::INFINITY,
        burst_gap: 0.0,
    };

    /// 加载文本：每个字在原位由模糊到清晰淡入、轻轻上浮，按阅读顺序快速扫过整段，长文也压缩在 max_total_delay 内扫完。
    /// 不缩放（逐帧改字号会整像素跳动）、不横移。打开对话时恢复的消息正文与刚发出的提问用它
    pub fn loading() -> Self {
        Self {
            duration: 0.6,
            stagger: 0.008,
            max_total_delay: 0.45,
            min_stagger: 0.0,
            shift_em: 0.0,
            rise_em: 0.32,
            scale_from: 1.0,
            opacity_stop: 0.55,
            blur_from: 7.0,
            blur_reach: 0.0,
            easing: Bezier { x1: 0.25, y1: 0.8, x2: 0.35, y2: 1.0 },
            ..Self::default()
        }
    }

    /// 不透明度的进度 v（0..1）对应的不透明度
    pub fn opacity_at(&self, v: f32) -> f32 {
        self.opacity_from + (1.0 - self.opacity_from) * v
    }

    pub fn normalized(&self) -> Self {
        fn cl(v: f32, lo: f32, hi: f32, fb: f32) -> f32 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fb
            }
        }
        let d = cl(self.duration, 0.0, MAX_DURATION, 0.8);
        Self {
            duration: if d < FINISH_EPS { 0.0 } else { d },
            stagger: cl(self.stagger, 0.0, MAX_STAGGER, 0.028),
            max_total_delay: cl(self.max_total_delay, 0.0, MAX_TOTAL_DELAY, 1.4),
            shift_em: cl(self.shift_em, -MAX_RISE_EM, MAX_RISE_EM, -1.8),
            rise_em: cl(self.rise_em, -MAX_RISE_EM, MAX_RISE_EM, 1.5),
            scale_from: cl(self.scale_from, 0.01, 4.0, 0.7),
            opacity_stop: cl(self.opacity_stop, 0.01, 1.0, 0.40),
            opacity_from: cl(self.opacity_from, 0.0, 1.0, 0.0),
            blur_from: cl(self.blur_from, 0.0, MAX_BLUR_FROM, 10.5),
            blur_aspect: cl(self.blur_aspect, 0.0, 1.0, 1.0),
            blur_ink_gain: cl(self.blur_ink_gain, 0.0, MAX_INK_GAIN, 0.0),
            blur_reach: cl(self.blur_reach, 0.0, MAX_RISE_EM, BLUR_REACH),
            min_travel_em: cl(self.min_travel_em, 0.0, MAX_RISE_EM, 0.0),
            min_stagger: cl(self.min_stagger, 0.0, MAX_STAGGER, MIN_STAGGER as f32),
            exit_speed: cl(self.exit_speed, 0.05, 20.0, 1.0),
            exit_stagger: cl(self.exit_stagger, 0.0, MAX_STAGGER, 0.028),
            exit_max_delay: self.exit_max_delay.map(|d| cl(d, 0.0, MAX_TOTAL_DELAY, 1.4)),
            max_slots: self.max_slots.clamp(1, MAX_SLOTS_LIMIT),
            easing: self.easing.sanitized(),
            ..*self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 加载动画的参数都在合法范围内，normalized 不会改动它；长文的错峰间隔可以压到很低
    #[test]
    fn loading_config_is_already_normalized() {
        let c = CharRiseConfig::loading();
        assert_eq!(c.normalized(), c);
        assert!(c.min_stagger < MIN_STAGGER as f32 && c.shift_em == 0.0 && c.scale_from == 1.0);
    }
}
