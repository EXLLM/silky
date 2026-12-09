//! 打出斜杠时输入框上方的命令菜单：框从下往上展开（行数变了框的高度跟着伸缩），离输入框近的那行先到；收起时折回去。
//! 亮条跟着光标滑，光标离开回到上下键挑中的那一行；选中一项同 API 设置里选模型：灰条滑过去、字换色、勾一笔画出来，停一下再执行。
//! 上下键挑、Tab 补全、回车选（不用写参数的直接执行，要写参数的补成“/命令 ”接着写）、Esc 收起，点一行同回车（命令表见 ai/slash.rs 的 MENU）

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use silky_flat::*;

use crate::ai::slash::{self, Entry};
use crate::i18n::tr;
use crate::theme::look;
use crate::util::alpha_linear;
use crate::view::chat::input_view::InputView;
use crate::view::widgets::icons::paint_check;
use crate::view::widgets::ink::{BRIGHT, CHOSEN, CHOSEN_HEAD, HEAD, MUTED, TEXT};
use crate::view::widgets::kit::{Kit, FILL, PLAIN, SELECT};
use crate::view::widgets::slide_bar::MarkFade;
use crate::view::World;

/// 菜单此刻挑中第几项、选中了哪项，上次画的是哪几项（收起途中还画它们）、Esc 收起时输入框里是什么（改了才再弹出来）
pub(crate) struct SlashMenu {
    pick: Cell<usize>,
    /// 选中的那项（回车、点了）：勾画在它上面，下次弹出来才清掉
    chosen: Cell<Option<usize>>,
    /// 选中后停着、还没执行
    pending: Cell<bool>,
    /// 选中的那项的勾一笔画出来、换走的淡掉
    mark: Rc<MarkFade>,
    /// 上次画时输入框里的字：变了挑中的回到第一项
    seen: RefCell<String>,
    last: RefCell<Vec<&'static Entry>>,
    shut: Option<String>,
}

impl Default for SlashMenu {
    fn default() -> Self {
        Self { pick: Cell::new(0), chosen: Cell::new(None), pending: Cell::new(false), mark: Rc::new(MarkFade::new()), seen: RefCell::default(), last: RefCell::default(), shut: None }
    }
}

impl SlashMenu {
    /// 此刻列哪几项（Esc 收起了的为空）
    pub(super) fn items(&self, text: &str) -> Vec<&'static Entry> {
        if self.shut.as_deref() == Some(text) {
            return Vec::new();
        }
        slash::menu(text)
    }
}

/// 一屏最多几行：再多的随挑中的那项滚动
const MAX_ROWS: usize = 7;
/// 选中后停多久再执行：灰条滑过去、勾画完
const PICK_HOLD: f32 = 0.32;

/// 挑中的那项前后各露出几行的窗口
fn window(n: usize, pick: usize) -> std::ops::Range<usize> {
    let start = pick.saturating_sub(MAX_ROWS - 1).min(n.saturating_sub(MAX_ROWS));
    start..n.min(start + MAX_ROWS)
}

/// 菜单
pub(super) fn write(v: &InputView, text: &str, ui: &mut Ui<World>) {
    let m = &v.slash;
    let items = if v.editing.is_some() { Vec::new() } else { m.items(text) };
    if *m.seen.borrow() != text {
        *m.seen.borrow_mut() = text.to_owned();
        m.pick.set(0);
        // 重新弹出来：上次选中的不再算
        if !items.is_empty() {
            m.chosen.set(None);
        }
    }
    let open = !items.is_empty();
    if open {
        *m.last.borrow_mut() = items;
    }
    let last = m.last.borrow();
    let pick = m.pick.get().min(last.len().saturating_sub(1));
    let shown = window(last.len(), pick);
    let chosen = m.chosen.get().filter(|j| shown.contains(j)).map(|j| j - shown.start);
    let now = silky_flat::now();
    m.mark.sync(chosen, now);
    if m.mark.animating(now) {
        ui.until(silky_flat::ease::secs(now) + 0.5);
    }
    let [_, (old, _)] = m.mark.marks(now);
    let kit = Kit::now();
    // 亮条关掉了：挑中的那行铺一层底色
    let plain_pick = !look().bright_bar;
    let rows = shown.len();
    ui.fold(&FOLD, 7, open, |ui| {
        ui.node(&SLOT, 0, |ui| {
            ui.opacity(1.0 - v.blur);
            kit.framed(ui, &SELECT, |ui| {
                // 框的高度追着行数；行铺满框，框伸缩途中亮条照样滑
                ui.node(&BOX, 1, |ui| {
                    let tall = ui.styled(block().h(ROW_H * rows as f32));
                    ui.leaf(tall, 0);
                    ui.node(&ROWS, 1, |ui| {
                        kit.list_mark(ui, Rest { at: chosen, pitch: ROW_H, ..Rest::default() });
                        kit.list_bar(ui, Rest { at: Some(pick - shown.start), pitch: ROW_H, home: true, ..Rest::default() });
                        for (k, j) in shown.clone().enumerate() {
                            let e = last[j];
                            let on = chosen == Some(k);
                            let key = slash::MENU.iter().position(|x| std::ptr::eq(x, e)).unwrap_or(j) as u64;
                            ui.node(&ROW[usize::from(plain_pick && j == pick)], key, |ui| {
                                // 从下面滑上来、淡入：离输入框近的（下面的）先到
                                ui.come(0.0, RISE, 0.0, (rows - 1 - k) as f32 * STAGGER);
                                ui.cell(RADIUS);
                                ui.keeps_focus();
                                ui.on_press(move |w, fx| w.pick_slash(j, fx));
                                ui.swap_recolor(&PLAIN, &NAME[usize::from(on)], &format!("/{}", e.name), on);
                                if !e.args.is_empty() {
                                    ui.text(&PLAIN, &ARGS, tr(e.args));
                                }
                                ui.node(&FILL, 0, |ui| ui.text(&PLAIN, &DESC, tr(e.desc)));
                                // 选中：勾一笔画出来；换走的那项的勾同时淡掉
                                if on || old == Some(k) {
                                    let marks = m.mark.clone();
                                    ui.draw(&CHECK_BOX[usize::from(on)], 1, move |d, w| {
                                        let [(cur, c), (old, a)] = marks.marks(silky_flat::now());
                                        let (c, a) = if cur == Some(k) {
                                            (c, 1.0)
                                        } else if old == Some(k) {
                                            (1.0, a)
                                        } else {
                                            (0.0, 0.0)
                                        };
                                        paint_check(w, d.bounds.at(), CHECK, alpha_linear(d.fill, d.fill.a * a), c);
                                    });
                                }
                            });
                        }
                    });
                });
            });
        });
    });
}

impl World {
    /// 选了菜单里的第 j 项：勾画完再执行。不用写参数的直接执行，要写参数的补成“/命令 ”接着写
    pub(crate) fn pick_slash(&mut self, j: usize, fx: &mut Fx<Self>) {
        let m = &self.input.slash;
        if m.pending.get() || m.items(self.input.draft()).get(j).is_none() {
            return;
        }
        m.chosen.set(Some(j));
        m.pending.set(true);
        let text = self.input.draft().to_owned();
        let post = fx.post();
        fx.spawn(async move {
            silky_flat::Timer::after(std::time::Duration::from_secs_f32(PICK_HOLD)).await;
            post.send(move |w: &mut World, fx| {
                w.input.slash.pending.set(false);
                // 停着的时候改了输入框：不执行
                if w.input.draft() != text {
                    return;
                }
                let Some(e) = w.input.slash.items(&text).get(j).copied() else { return };
                if e.args.is_empty() {
                    w.input.clear_draft();
                    w.input.set_note(None);
                    w.run_script(&format!("/{}", e.name), fx);
                } else {
                    w.input.fill_draft(&format!("/{} ", e.name));
                }
            });
        })
        .detach();
    }
}

/// 菜单开着时的按键；不归菜单管的返回 None
pub(super) fn key(w: &mut World, key: &str, shift: bool, fx: &mut Fx<World>) -> Option<bool> {
    let items = w.input.slash.items(w.input.draft());
    let n = items.len();
    if n == 0 || w.input.editing.is_some() {
        return None;
    }
    // 选中后停着的时候：挑、选都不算
    if w.input.slash.pending.get() && matches!(key, "up" | "down" | "tab" | "enter") {
        return Some(true);
    }
    let pick = w.input.slash.pick.get().min(n - 1);
    match key {
        "up" => w.input.slash.pick.set((pick + n - 1) % n),
        "down" => w.input.slash.pick.set((pick + 1) % n),
        "tab" => w.input.fill_draft(&format!("/{} ", items[pick].name)),
        "enter" if !shift => w.pick_slash(pick, fx),
        "escape" => w.input.slash.shut = Some(w.input.draft().to_owned()),
        _ => return None,
    }
    Some(true)
}

const ROW_H: f32 = 32.0;
const RADIUS: f32 = 6.0;
const RISE: f32 = 10.0;
const STAGGER: f32 = 0.025;
const CHECK: f32 = 15.0;
const DUR: f32 = super::input_view::EDIT_BAR_DUR;
const EASE: Curve = Curve::new(super::input_view::EDIT_BAR_EASE.x1, super::input_view::EDIT_BAR_EASE.y1, super::input_view::EDIT_BAR_EASE.x2, super::input_view::EDIT_BAR_EASE.y2);
static FOLD: Skin = block().hidden().smooth_on(DUR, EASE).snapped().clear();
static SLOT: Skin = block().w_full().pad_b(8.0);
/// 同 API 设置里的模型列表框（见 settings_panel.rs 的 MODEL_BOX）
static BOX: Skin = block().smooth_on(0.38, Curve::new(0.25, 0.8, 0.25, 1.0));
static ROWS: Skin = cover().hidden();
static ROW: [Skin; 2] = {
    const R: Skin = row().w_full().h(ROW_H).fixed().pad_xy(10.0, 0.0).gap(8.0).center().round(RADIUS).pointer().slide(DUR, EASE);
    [R, R.fill(BRIGHT)]
};
static NAME: [Type; 2] = [ty(13.0, TEXT).line(18.0).medium(), ty(13.0, CHOSEN).line(18.0).medium()];
static ARGS: Type = ty(12.5, MUTED).line(18.0);
static DESC: Type = ty(12.5, MUTED).line(18.0).ellipsis();
static CHECK_BOX: [Skin; 2] = [block().size(CHECK, CHECK).fixed().fill(HEAD), block().size(CHECK, CHECK).fixed().fill(CHOSEN_HEAD)];
