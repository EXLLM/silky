//! 附件的样子：输入框上方要发的、提问消息上带着的。
//! - 缩略图那一块（tile）：图片是图本身，视频是首帧、叠一个播放的圆钮（见 thumbs.rs，解码在后台），解好了由虚到实地显出来；
//!   还在解时是一块浅底，解不了的（坏图、手机上的视频）与别的文件一样画种类的方块；
//! - 别的文件：按种类着色的方块，文件图标下面写扩展名（PDF、TXT……）；
//! - 卡片（write）：左边一块缩略图，右边文件名（太长时截掉）与“种类 · 大小”。输入框上方的都是卡片，
//!   消息里的图片、视频画成大一点的缩略图，别的文件画成卡片

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use silky_flat::ease::secs;
use silky_flat::*;
use silky_flat::{block, col, row, ty, Skin, Type, Ui};

use crate::data::store::Surface;
use crate::data::store::{AttachKind, Attachment};
use crate::gpu::paint_glass_fill;
use crate::i18n::tr;
use crate::theme::{look, Theme};
use crate::util::{alpha_linear, mix};
use crate::view::widgets::ink::TEXT;
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::widgets::thumbs::{self, Thumb};

/// 卡片的高度、缩略图的边长与圆角、最宽多少
pub(in crate::view) const CARD_H: f32 = 48.0;
const CARD_TILE: f32 = 36.0;
const CARD_TILE_R: f32 = 9.0;
pub(in crate::view) const CARD_MAX_W: f32 = 240.0;

/// 大小写成给人看的样子：“12 KB”“3.4 MB”
pub(in crate::view) fn size_label(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if b < K {
        format!("{bytes} B")
    } else if b < K * K {
        format!("{:.0} KB", (b / K).max(1.0))
    } else if b < K * K * K {
        format!("{:.1} MB", b / K / K)
    } else {
        format!("{:.1} GB", b / K / K / K)
    }
}

/// 方块上写的扩展名（最多 4 个字母，大写）；没有扩展名时为空
pub(super) fn ext_badge(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric()) => {
            ext.chars().take(4).collect::<String>().to_ascii_uppercase()
        }
        _ => String::new(),
    }
}

/// 方块的颜色：按种类（文档类再按扩展名）分开，一眼看得出是什么。都从强调色、警示色这些主题色里调，深浅色外观下都贴合
pub(super) fn kind_tint(theme: &Theme, kind: AttachKind, ext: &str) -> Hsl {
    let hue = |h: f32| hsl(h / 360.0, theme.accent.s.max(0.55), if theme.dark { 0.62 } else { 0.5 }, 1.0);
    match (kind, ext) {
        (AttachKind::Image, _) => hue(200.0),
        (AttachKind::Video, _) => hue(270.0),
        (AttachKind::Audio, _) => hue(28.0),
        (_, "PDF") => theme.danger,
        (_, "ZIP" | "RAR" | "7Z" | "TAR" | "GZ") => hue(45.0),
        (AttachKind::Text, "MD" | "TXT" | "LOG") => hue(160.0),
        (AttachKind::Text, _) => hue(215.0),
        _ => theme.muted,
    }
}

/// 卡片（写在当前节点里）：左边缩略图，右边文件名与“种类 · 大小”；tail 为真时右端留给 end。
/// time 是缩略图显出来用的时钟（见 tile）
pub(in crate::view) fn write<A: 'static>(ui: &mut Ui<A>, theme: &Theme, a: &Attachment, thumb: Thumb, tail: bool, time: Option<&Rc<Cell<f64>>>, end: impl FnOnce(&mut Ui<A>)) {
    let meta = if a.size > 0 { format!("{} · {}", tr(a.kind.label()), size_label(a.size)) } else { tr(a.kind.label()).to_owned() };
    // 底色是页面自定义里附件卡片的颜色与透明度；玻璃设置里“附件卡片”换成玻璃时它们给玻璃着色（页面自定义的模糊也算）
    let bg = alpha_linear(theme.attach, theme.attach.a * look().attach_alpha);
    let glass = crate::view::widgets::blur::glass_of(&crate::theme::glass(), Surface::Attach).map(|g| g.tint(bg).ink(theme.text).shadow(0.5));
    let mut skin = CARD.pad_r(if tail { 4.0 } else { 12.0 });
    if glass.is_none() {
        let fill = ui.ink(bg);
        skin = lined(ui, skin.fill(fill), alpha_linear(theme.line, theme.line.a.max(0.4)));
    }
    let skin = ui.styled(skin);
    let (text, muted) = (ui.ink(theme.text), ui.ink(theme.muted));
    ui.node(skin, 0, |ui| {
        if let Some(g) = glass {
            ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, CARD_R));
        }
        tile(ui, theme, a, thumb, (CARD_TILE, CARD_TILE, CARD_TILE_R), time);
        ui.node(&LINES, 1, |ui| {
            ui.text_ink(&ONE, &NAME, &a.name, text);
            ui.text_ink(&ONE, &META, &meta, muted);
        });
        end(ui);
    });
}

/// 描边
pub(super) fn lined<A: 'static>(ui: &mut Ui<A>, skin: Skin, color: Hsl) -> Skin {
    if look().lines { skin.border(1.0, ui.ink(color)) } else { skin }
}

/// 缩略图那一块：宽、高、圆角。解好了由虚到实地显出来，从 Thumb::Ready 记的时刻起，时钟是 time（没给的是引擎的）
pub(in crate::view) fn tile<A: 'static>(ui: &mut Ui<A>, theme: &Theme, a: &Attachment, thumb: Thumb, (w, h, r): (f32, f32, f32), time: Option<&Rc<Cell<f64>>>) {
    let media = matches!(a.kind, AttachKind::Image | AttachKind::Video);
    let base = block().size(w, h).fixed().round(r);
    match thumb {
        Thumb::Ready(img, at) if media => {
            let skin = ui.styled(base);
            ui.node(skin, 2, |ui| {
                picture(ui, img, at, r, time);
                if a.kind == AttachKind::Video {
                    play_over(ui, (w.min(h) * 0.42).clamp(16.0, 46.0));
                }
            });
        }
        // 还在解：浅浅的一块，等图显出来
        Thumb::Loading if media => {
            let fill = ui.ink(alpha_linear(theme.hover, theme.hover.a.max(0.5)));
            let skin = lined(ui, base.fill(fill), theme.line);
            let skin = ui.styled(skin);
            ui.leaf(skin, 2);
        }
        // 别的文件：浅浅一层种类的颜色，中间文件图标，下面扩展名
        _ => {
            let ext = ext_badge(&a.name);
            let tint = kind_tint(theme, a.kind, &ext);
            let (fill, ink) = (ui.ink(mix(theme.panel, tint, if theme.dark { 0.22 } else { 0.14 })), ui.ink(tint));
            let glyph = (w.min(h) * 0.46).clamp(12.0, 34.0);
            let small = w.min(h) < 48.0;
            let glyph = if small && !ext.is_empty() { glyph * 0.72 } else { glyph };
            let face = col().size(w, h).fixed().round(r).center().middle().gap(if small { 0.0 } else { 4.0 }).fill(fill);
            let face = lined(ui, face, alpha_linear(tint, 0.28));
            let (face, glyph) = (ui.styled(face), ui.styled(block().size(glyph, glyph).fixed()));
            ui.node(face, 2, |ui| {
                ui.icon(glyph, Icon::File as u32, ink);
                if !ext.is_empty() {
                    ui.text_ink(&BADGE_BOX, if small { &BADGE } else { &BADGE_LARGE }, &ext, ink);
                }
            });
        }
    }
}

/// 铺满当前节点的图，由虚到实地显出来
pub(super) fn picture<A: 'static>(ui: &mut Ui<A>, img: Arc<Bitmap>, at: f64, r: f32, time: Option<&Rc<Cell<f64>>>) {
    let time = time.cloned();
    ui.draw(&COVER, 0, move |d, w| {
        let k = thumbs::reveal_k(at, time.as_ref().map_or_else(|| secs(silky_flat::now()), |t| t.get()));
        if k < 1.0 {
            w.request_frame();
        }
        thumbs::paint_reveal(w, d.bounds, &img, r, k);
    });
}

/// 视频的首帧上叠一个播放的图标（size 为圆钮的直径，图标按它定大小，不再画圆底）
pub(super) fn play_over<A: 'static>(ui: &mut Ui<A>, size: f32) {
    let ink = ui.ink(hsl(0.0, 0.0, 1.0, 0.95));
    let play = ui.styled(block().size(size * 0.48, size * 0.48).fixed());
    ui.node(&MIDDLE, 1, |ui| {
        if icon_shown(Icon::Play) {
            ui.icon(play, Icon::Play as u32, ink);
        }
    });
}

const CARD_R: f32 = CARD_TILE_R + (CARD_H - CARD_TILE) * 0.5;
const CARD: Skin = row().h(CARD_H).max_w(CARD_MAX_W).min_w(0.0).pad_l((CARD_H - CARD_TILE) * 0.5).round(CARD_R).center().gap(9.0);
static COVER: Skin = silky_flat::cover();
static BADGE_BOX: Skin = block();
static BADGE: Type = ty(8.5, TEXT).line(10.0).bold().single();
static BADGE_LARGE: Type = ty(11.0, TEXT).line(13.0).bold().single();
static MIDDLE: Skin = row().abs(0.0, 0.0).full().center().middle();
static LINES: Skin = col().grow().min_w(0.0).gap(1.0);
static ONE: Skin = block().min_w(0.0);
static NAME: Type = ty(12.5, TEXT).line(16.0).ellipsis();
static META: Type = ty(11.0, TEXT).line(14.0).ellipsis();

/// 消息里图片、视频缩略图的尺寸：按图的比例，长边不超过 edge，太细长的按比例夹住。还不知道比例时是方的
pub(in crate::view) fn media_size(thumb: &Thumb, edge: f32) -> (f32, f32) {
    let aspect = match thumb {
        Thumb::Ready(img, _) => {
            let s = img.size();
            (s.width.max(1) as f32 / s.height.max(1) as f32).clamp(0.5, 2.0)
        }
        _ => 1.0,
    };
    if aspect >= 1.0 { (edge, (edge / aspect).round()) } else { ((edge * aspect).round(), edge) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(size_label(0), "0 B");
        assert_eq!(size_label(900), "900 B");
        assert_eq!(size_label(1536), "2 KB");
        assert_eq!(size_label(3 << 20), "3.0 MB");
        assert_eq!(size_label(5 << 30), "5.0 GB");
    }

    #[test]
    fn badges_come_from_the_extension() {
        assert_eq!(ext_badge("报告.pdf"), "PDF");
        assert_eq!(ext_badge("a.markdown"), "MARK");
        assert_eq!(ext_badge("Makefile"), "");
        assert_eq!(ext_badge(".bashrc"), "");
        assert_eq!(ext_badge("x.tar.gz"), "GZ");
    }
}
