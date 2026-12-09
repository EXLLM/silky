//! 工作台的样式与小部件：标题与说明、多行输入框、标签排、按钮的按下状态。都是写几行表的函数，没有自己的状态

use std::rc::Rc;

use silky_flat::rise::easing::Bezier;
use silky_flat::{block, col, row, ty, Area, Edit, EditLook, EditScroll, Fx, Skin, Type, Ui, FOCUS_EASE, FOCUS_SEC};
use silky_flat::{CursorKind, Curve, Paint};

use super::Studio;
use crate::i18n::tr;
use crate::theme::{caret_color, current_theme, look};
use crate::view::chat::input_view::{flash, input_rise_config};
use crate::view::widgets::field::{BLUR_DUR, BLUR_EASE, STAR_DUR, STAR_EASE};
use crate::view::widgets::ink::*;
use crate::view::widgets::kit::{Act, Kit, LABEL, PLAIN, STACK};
use crate::view::widgets::blur::text_sigma;
use crate::view::World;

/// 多行输入框的内边距、行高、字号，与设置里的一样
const PAD: f32 = 10.0;
const AREA_LINE: f32 = 20.0;
const AREA_TEXT: f32 = 13.5;
const RADIUS: f32 = 8.0;
/// 短的、高的多行框的一行高（可以再长到三倍，之后在框里滚动）
pub(super) const AREA_SHORT: f32 = 96.0;
pub(super) const AREA_TALL: f32 = 180.0;
const AREA_GROW: f32 = 3.0;

/// 整页的底、可滚动的一栏、居中的一列、页头
pub(super) static ROOT: Skin = block().full().fill(BG);
pub(super) static MAIN: Skin = block().full().scrolls();
pub(super) static CENTER: Skin = col().w_full().center();
/// 返回按钮：光标碰到时铺一层悬停底色
static BACK_HOVER: Paint = Paint { fill: CHIP, ..Paint::NONE };
pub(super) static BACK: Skin = row().h(32.0).fixed().pad_r(10.0).gap(4.0).round(8.0).center().pointer().hover(&BACK_HOVER).ease(silky_flat::fx::TRANSITION);
pub(super) static BACK_ICON: Skin = block().size(18.0, 18.0).fixed();
pub(super) static BACK_TEXT: Type = ty(15.0, TEXT).semibold();

/// 标签排：自动换行，选中的底色与光标的亮条都会滑（见 Kit::chips）
pub(super) static CHIPS: Skin = row().wrap().gap(6.0);
/// 一排按钮里的一个：排里的位置变了（旁边的按钮出现、消失、换了字）就滑过去
static PILL_SLOT: Skin = block().glide(1.0);
/// 一栏列表（世界树、记忆、聊天记录）的行：不留间隔
pub(super) static LIST: Skin = col();
pub(super) static ROW_BOX: Skin = row().center().gap(10.0).min_h(30.0).pad_xy(10.0, 0.0).round(6.0).pointer();

/// 文字
pub(super) static TITLE: Type = ty(14.0, TEXT).semibold();
pub(super) static HINT_TEXT: Type = ty(12.0, MUTED).line(18.0);
pub(super) static LIVE_TEXT: [Type; 2] = [ty(12.0, MUTED).line(18.0), ty(12.0, DANGER).line(18.0)];
pub(super) static ACCENT_TEXT: Type = ty(12.0, ACCENT).line(18.0);
pub(super) static ROW_TEXT: Type = ty(13.0, TEXT).line(19.0);

/// 多行输入框：框、聚焦的边（引擎在聚焦时淡淡染上强调色），框内留白，字
const fn boxed(min: f32, max: f32) -> [Skin; 2] {
    let b = block().w_full().min_h(min).max_h(max).round(RADIUS).fill(FIELD_BG).scrolls().cursor(CursorKind::Text).ease_on(FOCUS_SEC, FOCUS_EASE);
    [b.border(1.0, FIELD_EDGE), b.border(1.0, FIELD_EDGE_ON)]
}
static BOX_SHORT: [Skin; 2] = boxed(AREA_SHORT, AREA_SHORT * AREA_GROW);
static BOX_TALL: [Skin; 2] = boxed(AREA_TALL, AREA_TALL * AREA_GROW);
static VIEW_AREA: [Skin; 2] = [block().pad(PAD), block().pad(PAD)];
static WORDS_AREA: Type = ty(AREA_TEXT, TEXT).line(AREA_LINE);

const fn curve(b: Bezier) -> Curve {
    Curve::new(b.x1, b.y1, b.x2, b.y2)
}

/// 多行输入框的外观：与单行输入框同一套（光标、选区、入场、虚化），复制的字与对话输入框一样逐字变色
fn area_look() -> EditLook {
    let page = look();
    EditLook {
        hint: MUTED,
        selected: SELECTED,
        line: ACCENT,
        caret: |glow, fade| caret_color(&current_theme(), glow, fade),
        blink: page.caret.then_some(page.caret_blink),
        rise: input_rise_config(),
        blur: text_sigma(),
        veil: (BLUR_DUR, curve(BLUR_EASE)),
        spin: (STAR_DUR, curve(STAR_EASE)),
        flash: Some(flash),
        ..EditLook::new(&WORDS_AREA, &VIEW_AREA, &PLAIN)
    }
}

/// 改了输入框的内容：写回。单行与多行用同一个
pub(super) fn commit_on(ui: &mut Ui<World>) {
    ui.on_change(|w, fx| w.studio.commit(&mut w.store, fx));
}

/// 提示词编辑框改了：写回正在改的那一段
pub(super) fn slot_on(ui: &mut Ui<World>) {
    ui.on_change(|w, _| w.studio.commit_slot(&mut w.store));
}

/// 多行的输入框。tall 为真用高的（我的信息、角色提示词）
#[track_caller]
pub(super) fn area<F>(ui: &mut Ui<World>, e: &Edit, hint: &str, tall: bool, get: F, scroll: &Rc<EditScroll>, on: fn(&mut Ui<World>))
where
    F: for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static,
{
    let focused = usize::from(ui.editing(e));
    let (skin, h) = if tall { (&BOX_TALL[focused], AREA_TALL) } else { (&BOX_SHORT[focused], AREA_SHORT) };
    let room = h * AREA_GROW - 2.0 * PAD;
    let spec = area_look();
    ui.edit_lines(skin, 0, e, hint, &spec, Area { scroll: scroll.clone(), room, caret: None, picked: None }, get, on);
}

/// 标签排：at 是选中的标签排第几（见 Kit::chips），能选好几个的（chip_lit）给 None
#[track_caller]
pub(super) fn chip_row(kit: &Kit, ui: &mut Ui<World>, at: Option<usize>, f: impl FnOnce(&mut Ui<World>)) {
    kit.chips(ui, &CHIPS, 0, at, f);
}

/// 选一项的回调：(世界, 项的编号, 运行时)
pub(super) type Pick = fn(&mut World, u64, &mut Fx<World>);

/// 上面一排标签选一项，最后一个是“新建”按钮
#[track_caller]
pub(super) fn item_chips(kit: &Kit, ui: &mut Ui<World>, items: &[(u64, String)], selected: u64, pick: Pick, add: &str, on_add: fn(&mut World, &mut Fx<World>)) {
    let at = items.iter().position(|(id, _)| *id == selected);
    chip_row(kit, ui, at, |ui| {
        for (id, name) in items {
            let label = if name.trim().is_empty() { tr("未命名") } else { name.as_str() };
            let id = *id;
            kit.chip(ui, id, label, id == selected, move |w, fx| pick(w, id, fx));
        }
        pill(kit, ui, u64::MAX, add, Act::Idle, move |w, fx| on_add(w, fx));
    });
}

/// 小号按钮。key 要在同一排里互不相同（同一处写出的几个按钮）
#[track_caller]
pub(super) fn pill<F>(kit: &Kit, ui: &mut Ui<World>, key: u64, label: &str, act: Act, f: F)
where
    F: Fn(&mut World, &mut Fx<'_, World>) + Copy + 'static,
{
    ui.node(&PILL_SLOT, key, |ui| kit.pill(ui, label, act, f));
}

/// 带按下动画的按钮：键 key 的按钮进行中显示 busy，做完显示 done（见 state.rs 的 act）
#[track_caller]
pub(super) fn act_pill<F>(kit: &Kit, ui: &mut Ui<World>, s: &Studio, key: &str, idle: &str, busy: &str, done: &str, f: F)
where
    F: Fn(&mut World, &mut Fx<'_, World>) + Copy + 'static,
{
    let phase = s.phase(key);
    let label = match phase {
        Some(Act::Busy) => busy,
        Some(Act::Done) => done,
        _ => idle,
    };
    pill(kit, ui, silky_flat::hash(key), label, phase.unwrap_or(Act::Idle), f);
}

/// 一个标签名（标签、字段名）加上它下面的内容
#[track_caller]
pub(super) fn labeled(ui: &mut Ui<World>, label: &str, f: impl FnOnce(&mut Ui<World>)) {
    ui.node(&STACK, 0, |ui| {
        ui.text(&PLAIN, &LABEL, label);
        f(ui);
    });
}

/// 标题：带着数的（“记着的事 · 3 条”）变了时旧字飘走、新字升起
#[track_caller]
pub(super) fn title(ui: &mut Ui<World>, text: &str) {
    ui.swap(&PLAIN, &TITLE, text, false);
}

/// 说明：换了字（跟着上面选的变）时旧字飘走、新字升起
#[track_caller]
pub(super) fn hint(ui: &mut Ui<World>, text: &str) {
    ui.swap(&PLAIN, &HINT_TEXT, text, false);
}

/// 跟着上面的选择变的字：tie（选中的是哪个）变了，字没变也飘走升起，与上面换了的字一起动
#[track_caller]
pub(super) fn tied(ui: &mut Ui<World>, st: &'static Type, text: &str, tie: u64) {
    ui.swap_tied(&PLAIN, st, text, tie);
}

/// 会变的一行说明（结果、提示、错误）：换字时旧字飘走新字升起，头一次出现时也升起
#[track_caller]
pub(super) fn live(ui: &mut Ui<World>, text: &str, danger: bool) {
    ui.swap_in(&PLAIN, &LIVE_TEXT[usize::from(danger)], text, false);
}

/// 一张卡片：滚进视口时整张入场（见 Kit::page_card）
#[track_caller]
pub(super) fn card(kit: &Kit, ui: &mut Ui<World>, key: u64, f: impl FnOnce(&mut Ui<World>)) {
    kit.page_card(ui, key, &crate::view::widgets::kit::PAGE_CARD_14, f);
}
