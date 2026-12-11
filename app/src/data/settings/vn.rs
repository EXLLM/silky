//! 视觉小说的设置：人物形象、对焦、天空场景。

use serde::{Deserialize, Serialize};

use super::*;

/// 人物形象的种类
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum FormKind {
    #[serde(rename = "image")]
    Image,
    #[serde(rename = "rig", alias = "live2d")]
    Rig,
}

/// 人物的一个形象：一张立绘或一个 2D Rig 模型，代表人物的一种外在表现（状态）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct VnForm {
    pub(crate) id: u64,
    /// 状态名：提示词里告诉 AI 的就是它（如 开心、生气）
    pub(crate) state: String,
    pub(crate) kind: FormKind,
    /// 复制进数据目录后的路径：图片文件，或模型描述文件（见 cast_import.rs）
    pub(crate) path: String,
}

/// 视觉小说里的一个人物：可以有多个形象，对话中由 AI 按情绪选择显示哪一个（见 stage.rs）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct VnCharacter {
    pub(crate) id: u64,
    pub(crate) name: String,
    /// 登场：显示在画面上（形象多于一个时也写进提示词）
    #[serde(default = "enabled_by_default")]
    pub(crate) on_stage: bool,
    #[serde(default)]
    pub(crate) forms: Vec<VnForm>,
}

/// 舞台上的焦点由谁定（见 stage.rs 的 Focus）：焦点之外的人物变暗
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum VnFocus {
    /// 跟着此刻说话的人
    #[default]
    #[serde(rename = "speaker")]
    Speaker,
    /// AI 用工具选
    #[serde(rename = "ai")]
    Ai,
    /// 关掉焦点，人物都不变暗。无法识别的值同样回落到这里
    #[serde(rename = "off", other)]
    Off,
}

/// 天空背景（见 gpu/sky.rs）
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub(crate) enum SkyScene {
    /// 晴天。以前单独的冰晕两幕（halo、high_halo）并进了这一幕：卷云里的晕、幻日
    #[serde(rename = "clear", alias = "halo", alias = "high_halo")]
    Clear,
    #[serde(rename = "rain")]
    Rain,
    /// 日落。以前的光柱（pillar）在这一幕：幻日、22° 晕、光柱、云上虹彩、曙暮光线
    #[serde(rename = "sunset", alias = "pillar")]
    Sunset,
    /// 星空。以前的月晕（moon）、月虹（moonbow）、夜光云（noctilucent）并进了这一幕：夜光云与地平线上的余晖
    #[serde(rename = "stars", alias = "moon", alias = "moonbow", alias = "noctilucent")]
    Stars,
    #[serde(rename = "aurora")]
    Aurora,
    /// 晨雾里的云杉林（三维，阳光穿过雾成一道道光柱）
    #[serde(rename = "forest")]
    Forest,
    /// 雨后的海：对面的阵雨里有彩虹，背着太阳的天上有反曙暮晖。以前的虹（rainbow）、雾虹（fogbow）落到这一幕
    #[serde(rename = "after_rain", alias = "rainbow", alias = "fogbow")]
    AfterRain,
    /// 太阳刚落下，背着它看海：地影、金星带、反曙暮晖。以前的暮光（twilight）落到这一幕
    #[serde(rename = "dusk", alias = "twilight")]
    Dusk,
    /// 关掉，用背景图。无法识别的值同样回落到这里
    #[default]
    #[serde(rename = "off", other)]
    Off,
}

/// 视觉小说页面
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct VnSettings {
    /// 导入后复制到数据目录里的背景图（见 backdrop.rs）；空串为纯黑背景
    pub(crate) background: String,
    /// 人物形象
    pub(crate) characters: Vec<VnCharacter>,
    pub(crate) focus: VnFocus,
    /// 换形象的动画（下沉、换图、一跳，见 vn_cast.rs 的 switch_dy）。关掉时直接换图（默认打开）
    pub(crate) switch_motion: bool,
}

impl Default for VnSettings {
    fn default() -> Self {
        Self { background: String::new(), characters: Vec::new(), focus: VnFocus::Ai, switch_motion: true }
    }
}

#[cfg(test)]
mod tests {
    use super::VnSettings;

    /// 以前存的设置里没有 switch_motion：读出来是打开的，新装的也是
    #[test]
    fn switch_motion_defaults_on() {
        let old: VnSettings = serde_json::from_str(r#"{"background":"","characters":[],"focus":"speaker"}"#).unwrap();
        assert!(old.switch_motion);
        assert!(VnSettings::default().switch_motion);
        let off: VnSettings = serde_json::from_str(r#"{"switch_motion":false}"#).unwrap();
        assert!(!off.switch_motion);
    }
}
