//! 交互的小动画，建在 silky_flat 的 swap_text（文字替换）、transition（外观过渡）、appear（出现）之上：
//! - 进行中（测试、连接、获取、联网搜索……）：文字上反复扫过一道流光，状态圆点向外泛开一圈圈光晕；
//! - 结果回来：文字自左向右换成结果，圆点的颜色渐变过去；
//! - 刚出现的内容（工具标签、错误提示）淡入升起。只给刚变化的内容：抽屉打开时本来就在的内容
//!   已经跟着抽屉的条目入场，再入场一次就是两层动画叠在一起，字会抖

use std::cell::Cell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use silky_flat::*;
use silky_flat::{block, ty, Ink, Skin, Type, Ui};

use super::icons::{icon_shown, Icon};
use crate::i18n::tr;
use crate::theme::Theme;
use crate::util::alpha_linear;
use crate::view::widgets::ink::{ACCENT, DANGER, MUTED};

/// 光晕泛开一次的周期
const PULSE_PERIOD: f32 = 1.3;
thread_local! {
    /// 各处脉冲共用的时间起点：几个同时在连的状态一起泛开
    static EPOCH: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn epoch() -> Instant {
    EPOCH.with(|e| {
        e.get().unwrap_or_else(|| {
            let now = silky_flat::now();
            e.set(Some(now));
            now
        })
    })
}

/// 脉冲此刻的相位 0..1
pub(crate) fn pulse_phase(now: Instant) -> f32 {
    (now.saturating_duration_since(epoch()).as_secs_f32() / PULSE_PERIOD).fract()
}

/// 进行中（busy）的图标轻轻呼吸：透明度随脉冲在 0.62..1 之间起伏。自己逐帧画，表不用重写
pub(crate) fn breathing<A: 'static>(ui: &mut Ui<A>, skin: &'static Skin, kind: Icon, ink: Ink, color: Hsl, busy: bool) {
    if !icon_shown(kind) {
        return;
    }
    if !busy {
        return ui.icon(skin, kind as u32, ink);
    }
    ui.draw(skin, 0, move |d, w| {
        let breath = 0.62 + 0.38 * (0.5 + 0.5 * (pulse_phase(silky_flat::now()) * std::f32::consts::TAU).cos());
        w.draw_path_at(&super::icons::icon_path(kind as u32, f32::from(d.exact.width)), d.exact.at(), alpha_linear(color, color.a * breath));
        w.request_frame();
    });
}

/// 下载、保存按钮的样子：点下去后“保存中…”扫着流光，存好了换成“已保存”（强调色），没存成换成“没存成”（红），
/// 过一会儿再换回原来的字。颜色在两种状态之间渐变过去
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SaveMark {
    Idle,
    Busy,
    Saved,
    Failed,
}

/// 哪一个按钮：回复里的第几个代码块（按开头的字节位置）的下载、预览，第几个附件的保存
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum SaveSlot {
    Code(u64, usize),
    /// 代码块的预览（网页、PDF 交给浏览器，图片在应用里看）
    Preview(u64, usize),
    /// AI 生成的图片、视频（消息、第几个附件）
    Media(u64, usize),
}

/// 按钮的状态渐变用多久
const SAVE_TINT: f32 = 0.28;
/// 下载图标：变成对勾、换回箭头的时长；保存中箭头落进托盘一次的周期；没存成时摇一摇的时长
const GLYPH_TURN: f32 = 0.4;
const GLYPH_DROP: f32 = 0.8;
/// 保存中头一下：箭头从静止处按进托盘的时长
const GLYPH_FIRST: f32 = 0.24;
const GLYPH_SHAKE: f32 = 0.45;

/// 一个保存按钮的状态：此刻与上一个状态、变化的时刻，上一个状态开始的时刻（保存中的箭头从落到哪接着走）
#[derive(Clone, Copy)]
pub(crate) struct SaveState {
    mark: SaveMark,
    prev: SaveMark,
    at: Instant,
    prev_at: Instant,
}

/// 一页聊天里各保存按钮的状态（见 ChatView::saves），按按钮记，换回原样一阵之后就扔掉
#[derive(Default)]
pub(crate) struct Saves(HashMap<SaveSlot, SaveState>);

impl Saves {
    pub(crate) fn set(&mut self, slot: SaveSlot, mark: SaveMark) {
        let now = silky_flat::now();
        let (prev, prev_at) = self.0.get(&slot).map_or((SaveMark::Idle, now), |e| (e.mark, e.at));
        if prev != mark {
            self.0.insert(slot, SaveState { mark, prev, at: now, prev_at });
        }
        // 早就换回原样的不留着
        self.0.retain(|_, e| e.mark != SaveMark::Idle || now.saturating_duration_since(e.at) < Duration::from_secs(2));
    }

    pub(crate) fn mark(&self, slot: SaveSlot) -> SaveMark {
        self.0.get(&slot).map_or(SaveMark::Idle, |e| e.mark)
    }

    pub(crate) fn state(&self, slot: SaveSlot) -> SaveState {
        let now = silky_flat::now();
        self.0.get(&slot).copied().unwrap_or(SaveState { mark: SaveMark::Idle, prev: SaveMark::Idle, at: now, prev_at: now })
    }
}

/// 保存中的箭头：落下 t 秒时的 (竖直位移, 不透明度, 托盘下沉)。头一下从静止的位置直接按进托盘（不先消失再从上面出现），
/// 之后一遍遍从托盘上方加速落进去，碰到托盘时托盘往下一沉
fn drop_pose(t: f32) -> (f32, f32, f32) {
    let ease = |x: f32| silky_flat::fx::ease_in_out(x);
    if t < GLYPH_FIRST {
        let k = t / GLYPH_FIRST;
        return (3.0 * k * k, 1.0 - ease(k), 1.2 * (std::f32::consts::PI * k).sin());
    }
    let p = ((t - GLYPH_FIRST) / GLYPH_DROP).fract();
    let dy = -9.0 + 11.0 * p * p;
    let a = ease(p / 0.2) * (1.0 - ease((p - 0.78) / 0.22));
    let sink = 1.2 * (std::f32::consts::PI * ((p - 0.78) / 0.22).clamp(0.0, 1.0)).sin();
    (dy, a, sink)
}

/// 下载、保存按钮上的图标（箭头落进托盘），跟着按钮的状态动：保存中箭头一遍遍落进托盘；存好了箭头落进去、
/// 托盘淡掉，对勾一笔画出来；换回原样时对勾淡掉、箭头从上面落回托盘；没存成摇一摇
fn paint_save(pane: &mut Pane, b: Rect<Px>, st: SaveState, color: Hsl) {
    use super::icons::{paint_download, DownloadPose};
    use silky_flat::fx::ease_out;
    let t = silky_flat::now().saturating_duration_since(st.at).as_secs_f32();
    let rest = DownloadPose::REST;
    let (pose, moving) = match (st.mark, st.prev) {
        (SaveMark::Busy, _) => {
            let (arrow_dy, arrow_a, tray_dy) = drop_pose(t);
            (DownloadPose { arrow_dy, arrow_a, tray_dy, ..rest }, true)
        }
        (SaveMark::Saved, prev) => {
            // 箭头从保存中停下的地方接着落进托盘
            let (dy0, a0, _) = if prev == SaveMark::Busy { drop_pose(st.at.saturating_duration_since(st.prev_at).as_secs_f32()) } else { (0.0, 1.0, 0.0) };
            let k = ease_out(t / (GLYPH_TURN * 0.5));
            let pose = DownloadPose {
                arrow_dy: dy0 + (4.0 - dy0) * k,
                arrow_a: a0 * (1.0 - k),
                tray_dy: 0.0,
                tray_a: 1.0 - ease_out(t / GLYPH_TURN),
                check_k: ease_out((t - 0.08) / GLYPH_TURN),
                check_a: 1.0,
                dx: 0.0,
            };
            (pose, t < GLYPH_TURN + 0.1)
        }
        (SaveMark::Failed, _) => {
            let d = (1.0 - t / GLYPH_SHAKE).max(0.0);
            (DownloadPose { dx: 2.4 * (t * 40.0).sin() * d * d, ..rest }, t < GLYPH_SHAKE)
        }
        (SaveMark::Idle, SaveMark::Saved) => {
            let k = ease_out(t / GLYPH_TURN);
            let pose = DownloadPose { arrow_dy: -7.0 * (1.0 - k), arrow_a: k, tray_dy: 0.0, tray_a: k, check_k: 1.0, check_a: 1.0 - k, dx: 0.0 };
            (pose, t < GLYPH_TURN)
        }
        (SaveMark::Idle, _) => (rest, false),
    };
    if moving {
        pane.request_frame();
    }
    paint_download(pane, b, color, pose);
}

/// 预览中的箭头：t 秒时沿右上的斜线往外探了多远（网格单位）与不透明度。头一下从静止处直接探出去，
/// 之后一遍遍从框里探出去、在框外淡掉，再从框里接着探
fn dart_pose(t: f32) -> (f32, f32) {
    let ease = |x: f32| silky_flat::fx::ease_in_out(x);
    if t < GLYPH_FIRST {
        let k = t / GLYPH_FIRST;
        return (3.0 * k * k, 1.0 - ease(k));
    }
    let p = ((t - GLYPH_FIRST) / GLYPH_DROP).fract();
    let d = -2.5 + 5.5 * p * p;
    let a = ease(p / 0.2) * (1.0 - ease((p - 0.78) / 0.22));
    (d, a)
}

/// 预览按钮上的图标（一个框，箭头从框里往右上探出去），跟着按钮的状态动：打开中箭头一遍遍探出去；
/// 打开了箭头飞出去、框淡掉，对勾一笔画出来；换回原样时对勾淡掉、箭头从框里探回来；打不开摇一摇（同 paint_save）
fn paint_preview(pane: &mut Pane, b: Rect<Px>, st: SaveState, color: Hsl) {
    use super::icons::{paint_open, OpenPose};
    use silky_flat::fx::ease_out;
    let t = silky_flat::now().saturating_duration_since(st.at).as_secs_f32();
    let rest = OpenPose::REST;
    let (pose, moving) = match (st.mark, st.prev) {
        (SaveMark::Busy, _) => {
            let (arrow_d, arrow_a) = dart_pose(t);
            (OpenPose { arrow_d, arrow_a, ..rest }, true)
        }
        (SaveMark::Saved, prev) => {
            let (d0, a0) = if prev == SaveMark::Busy { dart_pose(st.at.saturating_duration_since(st.prev_at).as_secs_f32()) } else { (0.0, 1.0) };
            let k = ease_out(t / (GLYPH_TURN * 0.5));
            let pose = OpenPose {
                arrow_d: d0 + (5.0 - d0) * k,
                arrow_a: a0 * (1.0 - k),
                frame_a: 1.0 - ease_out(t / GLYPH_TURN),
                check_k: ease_out((t - 0.08) / GLYPH_TURN),
                check_a: 1.0,
                dx: 0.0,
            };
            (pose, t < GLYPH_TURN + 0.1)
        }
        (SaveMark::Failed, _) => {
            let d = (1.0 - t / GLYPH_SHAKE).max(0.0);
            (OpenPose { dx: 2.4 * (t * 40.0).sin() * d * d, ..rest }, t < GLYPH_SHAKE)
        }
        (SaveMark::Idle, SaveMark::Saved) => {
            let k = ease_out(t / GLYPH_TURN);
            let pose = OpenPose { arrow_d: -3.0 * (1.0 - k), arrow_a: k, frame_a: k, check_k: 1.0, check_a: 1.0 - k, dx: 0.0 };
            (pose, t < GLYPH_TURN)
        }
        (SaveMark::Idle, _) => (rest, false),
    };
    if moving {
        pane.request_frame();
    }
    paint_open(pane, b, color, pose);
}

/// 保存、预览按钮上的图标与字（写在当前按钮里），跟着状态走：“保存中…”扫着流光，存好了换成“已保存”（强调色），
/// 没存成换成“没存成”（红），颜色渐变过去。st 是这个按钮此刻的状态（见 Saves），base 是平时的颜色
pub(crate) fn save_button<A: 'static>(ui: &mut Ui<A>, slot: SaveSlot, st: SaveState, theme: &Theme, base: Hsl) {
    let SaveState { mark, prev, .. } = st;
    let (media, preview) = (matches!(slot, SaveSlot::Media(..)), matches!(slot, SaveSlot::Preview(..)));
    let icon = if preview { Icon::Open } else { Icon::Download };
    let shown = icon_shown(icon);
    if shown {
        if mark == SaveMark::Idle && prev == SaveMark::Idle {
            let ink = ui.ink(base);
            ui.icon(&SAVE_ICON, icon as u32, ink);
        } else {
            let (accent, danger) = (theme.accent, theme.danger);
            ui.draw(&SAVE_ICON, 1, move |d, w| {
                let SaveState { mark, prev, at, .. } = st;
                let color = |m: SaveMark| match m {
                    SaveMark::Saved => accent,
                    SaveMark::Failed => danger,
                    _ => base,
                };
                let k = silky_flat::fx::ease_out((silky_flat::now().saturating_duration_since(at).as_secs_f32() / SAVE_TINT).min(1.0));
                let c = silky_flat::fx::mix_color(color(prev), color(mark), k);
                if preview { paint_preview(w, d.bounds, st, c) } else { paint_save(w, d.bounds, st, c) }
            });
        }
    }
    // 代码块的下载只留箭头（对勾、摇一摇、颜色照样显出状态）；图标关掉时还是写字
    if shown && matches!(slot, SaveSlot::Code(..)) {
        return;
    }
    let text = match (mark, preview, media) {
        (SaveMark::Idle, true, _) => tr("预览"),
        (SaveMark::Idle, _, true) => tr("保存"),
        (SaveMark::Idle, ..) => tr("下载"),
        (SaveMark::Busy, true, _) => tr("打开中…"),
        (SaveMark::Busy, ..) => tr("保存中…"),
        (SaveMark::Saved, true, _) => tr("已打开"),
        (SaveMark::Saved, ..) => tr("已保存"),
        (SaveMark::Failed, true, _) => tr("打不开"),
        (SaveMark::Failed, ..) => tr("没存成"),
    };
    let tone = match mark {
        SaveMark::Saved => 1,
        SaveMark::Failed => 2,
        _ => 0,
    };
    // 蓝字（打开媒体）不扫流光
    let shine = mark == SaveMark::Busy && !media;
    ui.swap(&SAVE_LABEL, &SAVE_TEXT[usize::from(media)][tone], text, shine);
}

static SAVE_ICON: Skin = block().size(12.0, 12.0).fixed();
static SAVE_LABEL: Skin = block().ease(SAVE_TINT);
/// 代码块的、媒体的：平时、成了、没成
static SAVE_TEXT: [[Type; 3]; 2] = {
    const CODE: Type = ty(11.0, MUTED).line(14.0);
    const MEDIA: Type = ty(12.0, ACCENT).line(16.0);
    [[CODE, CODE.ink(ACCENT), CODE.ink(DANGER)], [MEDIA, MEDIA, MEDIA.ink(DANGER)]]
};
