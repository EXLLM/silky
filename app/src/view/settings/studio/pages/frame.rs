//! 整页的框架：样式常量与各种 Skin、整页的入口 view、返回按钮、标签、详情的展开。

use silky_flat::{block, col, row, ty, Skin, Type, Ui};

use crate::util::snap_px;

use crate::i18n::tr;
use crate::theme::look;
use crate::view::widgets::ink::*;
use crate::view::widgets::kit::{entry, Kit, FOLDED_14, FOLD_14, PLAIN};
use crate::view::settings::studio::parts::*;
use crate::view::settings::studio::{Studio, Tab};
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::World;

use super::*;

pub(super) const PAGE_MAX_W: f32 = 760.0;
pub(super) const PAGE_PAD: f32 = 24.0;
/// 入场：条目滚进视口时依次出现，相邻错开 1 倍，滚动途中最多等这么久
pub(super) const LIST_LAG: f32 = 0.15;
/// 世界树每一层缩进多少
pub(super) const TREE_INDENT: f32 = 18.0;
/// 角色的聊天记录最多列出多少个
pub(super) const MAX_LOG_ROWS: usize = 30;
/// 一排并列的按钮、开关的间隔
pub(super) const GAP: f32 = 8.0;

/// 一个页签下的几张卡片，间隔与整页一样
pub(super) static TAB_PAGE: Skin = col().w_full().gap(14.0);
pub(super) static FIELD_W: Skin = col().w(200.0).gap(8.0);
pub(super) static ROW_FILL: Skin = block().grow().min_w(0.0);
pub(super) static ROW_END: Skin = row().center().gap(GAP).between();
pub(super) static DETAIL_FOLD: Skin = block().margin_t(-14.0).smooth();
pub(super) static ROW_SPACE: Skin = col().w_full();
/// 一行（世界树、记忆、预设的条目）：刚加的那一行从上往下展开；按编号认行，挪了位置（上移、下移、前面加了删了）就滑过去
pub(super) static ROW_FOLD: Skin = block().w_full().smooth().glide(1.0);
pub(super) static BUTTON_ROW: Skin = row().wrap().gap(8.0);
pub(super) static TOGGLE_ROW: Skin = row().center().gap(8.0);
pub(super) static TEXT_BLOCK: Skin = col().gap(4.0);
pub(super) static TEXT_BLOCK_HEAD: Skin = row().center().gap(8.0);
pub(super) static WIDE_TITLE: Type = ty(12.5, HEAD).medium();
pub(super) static BADGE: Type = ty(11.0, MUTED);
pub(super) static BADGE_ON: Type = ty(11.0, ACCENT);
pub(super) static NOTE_TEXT: Type = ty(12.0, MUTED).line(18.0);
pub(super) static LOG_TITLE: Type = ty(13.0, TEXT).ellipsis();
pub(super) static LOG_META: Type = ty(11.5, MUTED);
pub(super) static TREE_LABEL: Type = ty(13.0, TEXT);
pub(super) static TREE_TAG: Type = ty(11.5, MUTED).single().ellipsis();
pub(super) static SPEC: Skin = row().wrap().gap(12.0);
pub(super) static PARAM_BOX: Skin = col().w(320.0).gap(8.0);
/// 取回来的模型参数：几行一起淡入升起，行距与卡片里一样
pub(super) static FRESH: Skin = col().w_full().gap(14.0).appear();
pub(super) static ERROR_TEXT: Type = ty(12.0, DANGER).line(18.0);

/// 整页：标题、页签，下面这一页的卡片。滚动在这里；滑入滑出由根视图按曲线交给显卡（见 Studio::slide），这张表不跟着逐帧重写
pub(in crate::view::settings::studio) fn view(w: &World, ui: &mut Ui<World>) {
    let s = &w.studio;
    let kit = &Kit::now();
    let (width, _, sf) = s.room;
    // 两边留白对齐到像素：居中的一列落在半像素上时字发虚，滑动、伸缩时一闪一闪
    let margin = snap_px((width - (width - 2.0 * PAGE_PAD).clamp(0.0, PAGE_MAX_W)) * 0.5, sf);
    let content = (width - 2.0 * margin).max(0.0);
    let page = ui.styled(col().w(content).pad_t(snap_px(PAGE_PAD + s.top, sf)).pad_b(PAGE_PAD).gap(14.0));
    ui.node(&crate::view::settings::studio::parts::ROOT, 0, |ui| {
        ui.block();
        ui.scroller(&crate::view::settings::studio::parts::MAIN, 0, s.scroll.driver(), |ui| {
            // 换了页签：下面的卡片像刚打开时一样从上往下依次入场（与设置、对话管理一样）
            ui.entrance_round(s.drawer.is_open(), entry(look().option_entry, 1.0, LIST_LAG), s.tab as u64);
            ui.node(&crate::view::settings::studio::parts::CENTER, 0, |ui| {
                ui.node(page, 0, |ui| {
                    back(ui);
                    tabs(s, kit, ui);
                    // 按页签分开建：换页签时下面的卡片都是新的行，照样错峰入场
                    ui.node(&TAB_PAGE, s.tab as u64, |ui| match s.tab {
                        Tab::Projects => projects(w, kit, ui),
                        Tab::Characters => characters(w, kit, ui),
                        Tab::Groups => groups(w, kit, ui),
                        Tab::Prompts => prompts(w, kit, ui),
                        Tab::Presets => presets(w, kit, ui),
                        Tab::Skills => skills(w, kit, ui),
                        Tab::World => world(w, kit, ui),
                        Tab::Memory => memory(w, kit, ui),
                        Tab::Summary => summary(w, kit, ui),
                        Tab::Me => me(w, kit, ui),
                        Tab::Model => model(w, kit, ui),
                        Tab::Media => media(w, kit, ui),
                        Tab::Output => output(w, kit, ui),
                        Tab::Regex => crate::view::settings::studio::extra::regex(w, kit, ui),
                        Tab::Quick => quick(w, kit, ui),
                        Tab::Usage => crate::view::settings::studio::extra::usage_page(w, kit, ui),
                        Tab::Backup => crate::view::settings::studio::extra::backup_page(w, kit, ui),
                    });
                });
            });
        });
    });
}

pub(super) fn back(ui: &mut Ui<World>) {
    ui.node(&crate::view::settings::studio::parts::BACK, 0, |ui| {
        ui.on_press(|_, fx| fx.later(|w, fx| w.close_studio(fx)));
        if icon_shown(Icon::ChevronLeft) {
            ui.icon(&crate::view::settings::studio::parts::BACK_ICON, Icon::ChevronLeft as u32, HEAD);
        }
        ui.text(&PLAIN, &crate::view::settings::studio::parts::BACK_TEXT, tr("AI 工作台"));
    });
}

/// 页签：一排标签，选中的那个底下的底色滑过去
pub(super) fn tabs(s: &Studio, kit: &Kit, ui: &mut Ui<World>) {
    chip_row(kit, ui, Tab::ALL.iter().position(|&t| t == s.tab), |ui| {
        for (i, t) in Tab::ALL.into_iter().enumerate() {
            kit.chip(ui, i as u64, t.label(), t == s.tab, move |w, fx| w.studio.set_tab(t, &w.store, fx));
        }
    });
}

/// 刚新建的那一项：头一帧按收着画，下一帧展开（从上往下长出来）
pub(super) fn born_open(s: &Studio, ui: &mut Ui<World>, id: u64) -> bool {
    if s.born != Some(id) {
        return true;
    }
    if s.born_seen.replace(true) {
        return true;
    }
    ui.again();
    false
}

/// 下面这一项的卡片：收着的（新建的）先收着，再展开
pub(super) fn detail(s: &Studio, ui: &mut Ui<World>, key: u64, id: u64, f: impl FnOnce(&mut Ui<World>)) {
    let open = born_open(s, ui, id);
    ui.fold(&FOLD_14, key, open, |ui| ui.node(&FOLDED_14, 0, f));
}

/// 没有的、数据里不认的：不显示
pub(super) fn name_or(s: &str, none: &'static str) -> String {
    if s.trim().is_empty() { none.to_owned() } else { s.to_owned() }
}
