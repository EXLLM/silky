//! 设置：右侧抽屉（SettingsPanel）和从抽屉里点进去的整页（页面自定义、液态玻璃、AI 工作台）。
//! 抽屉的状态都在 SettingsPanel 上，各张卡片分文件写成 `impl SettingsPanel`，改动即时写入 Store。
//!
//! 所有选项共用同一套交互：滑动亮条标示光标所在 / 当前选中（widgets::slide_bar），点选回弹，
//! 条目滚进视口才入场（widgets::scroll_reveal），会变高变矮的条目平滑伸缩。新加的选项照抄传输协议 / 语言那两段即可。

pub(super) mod bg_light;
pub(super) mod bg_settings;
pub(super) mod box_settings;
pub(super) mod gen_settings;
pub(super) mod glass_settings;
pub(super) mod page_settings;
pub(super) mod profile_settings;
pub(super) mod reset_act;
pub(super) mod scope_settings;
pub(super) mod services_panel;
pub(super) mod settings_panel;
pub(super) mod studio;
pub(super) mod tool_settings;
pub(super) mod trash_settings;
pub(super) mod vn_settings;
