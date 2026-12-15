//! 单行输入框：框、聚焦的辉光、密文的虚化与星形开关。字怎么显示、怎么编辑在引擎里（silky_flat 的 field.rs、typing.rs）。
//! 聚焦时边框只淡淡染上强调色，外面围一圈柔和的辉光，随聚焦渐入渐出。
//! 密文隐藏时不换成圆点，而是把整段文字柔和地虚化（见 BlurPaint）；停着的时候开关就是两个图标，转的时候才逐帧画

use std::cell::RefCell;
use std::rc::Rc;

use silky_flat::ease::secs;
use silky_flat::rise::easing::Bezier;
use silky_flat::rise::{takes_ordinal, unit_of, RiseCache, Unit};
use silky_flat::*;
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation;

use super::ink::*;
use super::kit::{star, Kit};
use crate::gpu::paint_glass_fill;
use crate::theme::{caret_color, current_theme, look};
use crate::util::{alpha_linear, mix, smootherstep};
use crate::view::chat::input_view::input_rise_config;
use crate::view::widgets::blur::text_sigma;
use crate::view::widgets::icons::paint_star;

pub(crate) const FIELD_H: f32 = 38.0;
pub(crate) const FIELD_TEXT: f32 = 13.5;
pub(crate) const FIELD_LINE: f32 = 18.0;
pub(crate) const FIELD_PAD_X: f32 = 12.0;

/// 显示 / 隐藏开关的边长，与它左右的间距
pub(crate) const REVEAL_W: f32 = 30.0;
pub(crate) const REVEAL_PAD_R: f32 = 4.0;
pub(crate) const REVEAL_GAP: f32 = 4.0;

/// 虚化：每个字换成两层同心的高斯晕（σ 单位 px，Shade 的 blur 即 σ）。内层保留字的大致位置与疏密，
/// 淡而宽的外层把相邻的字晕开、连成一片，整体柔和、看不出字形；外层主体（约 2σ）大致在 38px 高的输入框之内。
/// 两层都比字形宽得多：雾散得开、颜色淡，单独一个 k 仍是一团看得出的浅灰影
const BLUR_CORE_SIGMA: f32 = 4.2;
const BLUR_HALO_SIGMA: f32 = 8.5;
/// 两层各自的浓度：明显淡于清晰文字，雾团看得出有内容，又不抢眼
const BLUR_CORE_INK: f32 = 0.40;
const BLUR_HALO_INK: f32 = 0.19;
/// 雾的颜色：正文色往次要文字的灰蓝靠一些，比墨黑的字淡
const BLUR_TINT: f32 = 0.35;
/// 雾团相对字形墨迹的大小：以墨迹中心为准缩小，整段虚化比原字更小巧
const BLUR_SCALE: f32 = 0.78;
/// 每个字的墨量至少这么多（按 ink_extent 的浓淡在其上浮动）：笔画少的字（i、l、k）也不至于淡得看不见
const BLUR_INK_FLOOR: f32 = 0.42;
/// 显示 / 隐藏的渐变：慢一些的 ease-in-out，起步柔和、收尾拉长，虚化像雾一样慢慢散开 / 聚拢
pub(crate) const BLUR_DUR: f32 = 0.85;
pub(crate) const BLUR_EASE: Bezier = Bezier { x1: 0.45, y1: 0.0, x2: 0.25, y2: 1.0 };
/// 滚出文字可视区的字，虚化色块在这段距离（px）内淡出：长 Key 的晕延伸进输入框留白，边缘柔和而不是一刀切
const BLUR_EDGE_FADE: f32 = 18.0;
/// 星形开关切到明文时转一整圈（切回时反向转回），比虚化渐变稍长；平滑起步、长减速，不过冲
pub(crate) const STAR_DUR: f32 = 1.05;
pub(crate) const STAR_EASE: Bezier = Bezier { x1: 0.45, y1: 0.0, x2: 0.2, y2: 1.0 };
/// 雾里的光标：清晰的细线随虚化淡出，雾层在同一位置画一团跟着它闪烁的蓝色晕（内层、外层的 (σ, 浓度增益)）。
/// 细线只有 2px 宽，按原浓度模糊后几乎看不见，所以浓度放大一些
const VEIL_CARET_CORE: (f32, f32) = (2.4, 1.5);
const VEIL_CARET_HALO: (f32, f32) = (6.0, 0.9);
/// 雾里的选区：同一块区域按 σ 柔化，左右边缘不再落在字与字的分界上
const VEIL_SELECTION_SIGMA: f32 = 5.0;
/// 聚焦：边框向强调色靠拢的比例（旧版是 75% 的纯强调色，偏硬）；辉光为两层同心高斯阴影，内层贴边、外层柔和发散
pub(crate) const FOCUS_BORDER_TINT: f32 = 0.5;
pub(crate) const FOCUS_GLOW_CORE: (f32, f32) = (2.0, 0.16);
pub(crate) const FOCUS_GLOW_HALO: (f32, f32) = (7.0, 0.20);

const RADIUS: f32 = 8.0;
const STAR_SIZE: f32 = 15.0;

impl Kit {
    /// 一个输入框。get 从页面状态里把 e 取出来改；on 里登记 on_change、on_submit、on_blur
    #[track_caller]
    pub(in crate::view) fn field<A: 'static, F>(&self, ui: &mut Ui<A>, key: u64, e: &Edit, hint: &str, get: F, on: impl FnOnce(&mut Ui<A>))
    where
        F: for<'x> Fn(&'x mut A) -> Option<&'x mut Edit> + Copy + 'static,
    {
        let glass = self.field_glass();
        let page = look();
        let focused = ui.editing(e);
        let filled = !page.hollow && glass.is_none();
        let t = current_theme();
        let spec = EditLook {
            hint: MUTED,
            selected: SELECTED,
            line: ACCENT,
            caret: |glow, fade| caret_color(&current_theme(), glow, fade),
            blink: page.caret.then_some(page.caret_blink),
            rise: input_rise_config(),
            blur: text_sigma(),
            veil: (BLUR_DUR, curve(BLUR_EASE)),
            spin: (STAR_DUR, curve(STAR_EASE)),
            ..EditLook::new(&WORDS, &VIEW, &LINE_BOX)
        };
        let skin = &BOX[usize::from(e.is_secret()) | usize::from(filled) << 1 | self.lines() << 2 | usize::from(focused) << 3];
        ui.node(skin, key, |ui| {
            if let Some(g) = glass {
                ui.draw(&COVER, 0, move |d, w| paint_glass_fill(w, g, d.bounds, RADIUS));
            }
            if page.input_glow {
                ui.leaf(&RING[usize::from(focused || page.input_glow_always)], 1);
            }
            let show = ui.edit(&AREA, 2, e, hint, &spec, get, on);
            if !e.is_secret() {
                return;
            }
            let now = secs(silky_flat::now());
            let (fogged, turning) = {
                let s = show.borrow();
                (s.fogged(now), s.clearing(now))
            };
            // 铺满整个框（边框以内），画在文字、选区与光标之上：雾把它们一起盖住
            if fogged {
                let show = show.clone();
                ui.draw(&COVER, 3, move |d, w| fog(&show, d.bounds, w));
            }
            ui.node(&REVEAL, 4, |ui| {
                ui.on_press(move |a: &mut A, _| {
                    if let Some(e) = get(a) {
                        e.toggle_reveal();
                    }
                });
                ui.keeps_focus();
                // 星形开关：黑色 = 虚化，转一圈变蓝 = 明文；颜色随虚化渐变同步过渡
                if turning {
                    ui.draw(&STAR_BOX, 0, move |d, w| {
                        let now = secs(silky_flat::now());
                        let s = show.borrow();
                        paint_star(w, d.bounds.at(), STAR_SIZE, mix(t.text, t.accent, s.clarity(now)), s.turns(now));
                    });
                } else {
                    ui.node(&STAR_BOX, 1, |ui| star(ui, &STAR_PART, if e.revealed() { ACCENT } else { TEXT }));
                }
            });
        });
    }

}

const fn curve(b: silky_flat::rise::easing::Bezier) -> Curve {
    Curve::new(b.x1, b.y1, b.x2, b.y2)
}

fn fog(show: &Rc<RefCell<Show>>, b: Rect<Px>, pane: &mut Pane) {
    let now = secs(silky_flat::now());
    let t = current_theme();
    let mut s = show.borrow_mut();
    let lh = Px(FIELD_LINE);
    let top = b.top() + (b.height - lh) * 0.5;
    let ts = pane.typesetter().clone();
    let sources = s.fog_lines(&ts).into_iter().map(|(text, line, hint)| {
        // 提示不跟着滚
        let left = b.left() + Px(FIELD_PAD_X - if hint { 0.0 } else { s.scrolled() });
        VeilSource {
            text,
            at: Box::new(move |i| line.point_at(i, lh).map(|p| Point::new(left + p.x, top + p.y))),
            color: if hint { t.muted } else { t.text },
            tint: t.muted,
            rise: (!hint).then(|| s.rise().clone()),
        }
    });
    let paint = BlurPaint {
        sources: sources.collect(),
        font: s.font().clone(),
        selection_color: t.selection,
        amount: 1.0 - s.clarity(now),
        pad_left: FIELD_PAD_X,
        pad_right: REVEAL_PAD_R + REVEAL_W + REVEAL_GAP,
        now,
    };
    paint.paint(b, s.marks(), pane);
}

static WORDS: Type = ty(FIELD_TEXT, TEXT).line(FIELD_LINE).single();
static COVER: Skin = cover();
/// 下标：密文、铺底色、描边、聚焦
static BOX: [Skin; 16] = {
    let mut a = [row(); 16];
    let mut i = 0;
    while i < 16 {
        let on = i & 8 != 0;
        let mut s = row().center().gap(REVEAL_GAP).w_full().h(FIELD_H).round(RADIUS).pad_r(if i & 1 != 0 { REVEAL_PAD_R } else { FIELD_PAD_X }).ease_on(FOCUS_SEC, FOCUS_EASE);
        if i & 2 != 0 {
            s = s.fill(FIELD_BG);
        }
        if i & 4 != 0 {
            s = s.border(1.0, if on { FIELD_EDGE_ON } else { FIELD_EDGE });
        }
        a[i] = s;
        i += 1;
    }
    a
};
static GLOW: [Shadow; 2] = [
    Shadow { ink: FIELD_GLOW_HALO, dx: 0.0, dy: 0.0, blur: FOCUS_GLOW_HALO.0, spread: 0.0, outer: true },
    Shadow { ink: FIELD_GLOW_CORE, dx: 0.0, dy: 0.0, blur: FOCUS_GLOW_CORE.0, spread: 0.0, outer: true },
];
const RING_BASE: Skin = cover().round(RADIUS).shadows(&GLOW).ease_on(FOCUS_SEC, FOCUS_EASE);
static RING: [Skin; 2] = [RING_BASE.opacity(0.0), RING_BASE];
// 裁切区占满框的整个高度：入场中的字带着模糊，只裁到一行高会把晕切掉一截。左边放宽到边框内缘，留白由里面的框给
static AREA: Skin = row().center().grow().min_w(0.0).h_full().hidden().cursor(CursorKind::Text);
static VIEW: [Skin; 2] = {
    const V: Skin = row().center().grow().min_w(0.0).h_full().margin_l(FIELD_PAD_X);
    [V, V.hidden()]
};
static LINE_BOX: Skin = block().grow().min_w(0.0).h(FIELD_LINE);
static REVEAL: Skin = row().center().middle().fixed().size(REVEAL_W, REVEAL_W).round(6.0).pointer();
static STAR_BOX: Skin = block().size(STAR_SIZE, STAR_SIZE).fixed();
static STAR_PART: Skin = block().size(STAR_SIZE, STAR_SIZE);

pub(in crate::view) fn glow_layer(color: Hsl, (sigma, alpha): (f32, f32), k: f32) -> Shade {
    Shade {
        color: alpha_linear(color, alpha * k), dx: Px(0.0), dy: Px(0.0), blur: Px(sigma), spread: Px(0.0) }
}

/// 一个字素的墨迹范围（相对基线，单位 em，向上为正）与墨量浓度，用来摆放虚化色块。
/// 模糊之后字形已经看不出来，只剩高矮与浓淡的分布：小写字母矮、带升部 / 降部的字母高，
/// 色块随之起伏，看上去才像一行被虚化的字，而不是一条均匀的灰带
fn ink_extent(c: char) -> (f32, f32, f32) {
    match c {
        'a' | 'c' | 'e' | 'm' | 'n' | 'o' | 'r' | 's' | 'u' | 'v' | 'w' | 'x' | 'z' => (0.53, 0.0, 0.45),
        'g' | 'p' | 'q' | 'y' => (0.53, -0.22, 0.38),
        'j' => (0.74, -0.22, 0.30),
        'i' => (0.74, 0.0, 0.26),
        'b' | 'd' | 'f' | 'h' | 'k' | 'l' | 't' => (0.74, 0.0, 0.38),
        'A'..='Z' | '0'..='9' => (0.72, 0.0, 0.42),
        '-' | '–' | '—' => (0.34, 0.22, 0.55),
        '_' => (0.0, -0.10, 0.55),
        '.' | ',' | ':' | ';' => (0.14, 0.0, 0.45),
        _ if c.is_ascii_punctuation() => (0.72, 0.0, 0.30),
        // 汉字等：整个字面
        _ => (0.80, -0.10, 0.45),
    }
}

/// 虚化的一段文字：输入的内容（跟着逐字入场、退场一起动），或空框时的占位提示（静止）
pub(crate) struct VeilSource {
    pub(crate) text: Str,
    /// 字节位置在窗口里的哪
    pub(crate) at: Box<dyn Fn(usize) -> Option<Point<Px>>>,
    pub(crate) color: Hsl,
    /// 雾往这个颜色靠（BLUR_TINT），比清晰的字淡
    pub(crate) tint: Hsl,
    pub(crate) rise: Option<RiseCache>,
}

/// 虚化层：每个字换成一块同位置、按 σ 柔化的色块（高斯阴影，由着色器解析计算，平滑无颗粒），
/// 画在整个输入框的范围内。正在入场的字，色块随它一起滑入、淡入；退场的字，色块随它滑回、淡出。
/// 雾层画在文字、选区与光标之上，选区在这里补画柔化的一份、光标补一圈光晕（位置由它们本帧的 canvas 写进 marks）
pub(crate) struct BlurPaint {
    pub(crate) sources: SmallVec<[VeilSource; 2]>,
    pub(crate) font: Typeface,
    pub(crate) selection_color: Hsl,
    /// 虚化程度（0 = 清晰，1 = 完全虚化）
    pub(crate) amount: f32,
    /// 文字可视区距输入框内缘的左右距离
    pub(crate) pad_left: f32,
    pub(crate) pad_right: f32,
    pub(crate) now: f64,
}

impl BlurPaint {
    pub(crate) fn paint(&self, b: Rect<Px>, marks: Marks, pane: &mut Pane) {
        if self.amount <= 0.004 {
            return;
        }
        let fs = FIELD_TEXT;
        let ts = pane.typesetter();
        let fid = ts.match_font(&self.font);
        // 字体度量里的 descent 按平台不同可能是负数（Linux 上就是），文字行排版用的是它的绝对值。
        // 直接相加会把基线算低一个 descent（13.5px 时约 3px），虚化的晕整体偏到字的下方
        let (asc, desc) = (f32::from(ts.ascent(fid, Px(fs))), f32::from(ts.descent(fid, Px(fs))).abs());
        let left = f32::from(b.x) + self.pad_left;
        let right = f32::from(b.right()) - self.pad_right;
        let edge_fade = |cx: f32| smootherstep((cx - left) / BLUR_EDGE_FADE + 1.0) * smootherstep((right - cx) / BLUR_EDGE_FADE + 1.0);
        pane.with_clip(b, |pane| {
            for src in &self.sources {
                let Some(p0) = (src.at)(0) else { continue };
                // 与绘制文字行（TextLine::paint）时的基线一致：行高减去字高后上下均分
                let baseline = f32::from(p0.y) + (FIELD_LINE - (asc + desc)) * 0.5 + asc;
                let blob = |pane: &mut Pane, x0: f32, x1: f32, ch: char, op: f32| {
                    let w = x1 - x0;
                    if w <= 0.5 {
                        return;
                    }
                    let (top, bottom, ink) = ink_extent(ch);
                    let cx = (x0 + x1) * 0.5;
                    let ink = BLUR_INK_FLOOR + (1.0 - BLUR_INK_FLOOR) * ink;
                    let alpha = ink * self.amount * op * edge_fade(cx) * src.color.a;
                    let color = mix(src.color, src.tint, BLUR_TINT);
                    if alpha * BLUR_CORE_INK <= 0.004 {
                        return;
                    }
                    let inset = w * (1.0 - BLUR_SCALE * 0.8) * 0.5;
                    let (mid, half) = ((top + bottom) * 0.5, (top - bottom) * 0.5 * BLUR_SCALE);
                    let rect = Rect::spanning(
                        Point::new(Px(x0 + inset), Px(baseline - (mid + half) * fs)),
                        Point::new(Px(x1 - inset), Px(baseline - (mid - half) * fs)),
                    );
                    let layer = |k: f32, sigma: f32| Shade {
                        color: alpha_linear(color, (alpha * k).min(1.0)),
                        dx: Px(0.0),
                        dy: Px(0.0),
                        blur: Px(sigma),
                        spread: Px(0.0),
                    };
                    pane.draw_shades(
                        rect,
                        Radii::all(Px(1.5)),
                        &[layer(BLUR_HALO_INK, BLUR_HALO_SIGMA), layer(BLUR_CORE_INK, BLUR_CORE_SIGMA)],
                    );
                };
                let entrance = src.rise.as_ref().and_then(|r| r.entrance(self.now, Px(fs)));
                let mode = input_rise_config().stagger_mode;
                let mut ord = 0usize;
                for (i, g) in src.text.grapheme_indices(true) {
                    // 与入场调度表同一口径数序号（空格也占一个），但空格、零宽字符没有墨迹，不画雾团
                    if !takes_ordinal(g, mode) {
                        continue;
                    }
                    let (dx, op) = entrance.as_ref().and_then(|v| v.get(ord).copied()).unwrap_or((0.0, 1.0));
                    ord += 1;
                    if unit_of(g) != Unit::Ink {
                        continue;
                    }
                    let (Some(a), Some(z)) = ((src.at)(i), (src.at)(i + g.len())) else {
                        continue;
                    };
                    let ch = g.chars().next().unwrap_or(' ');
                    blob(pane, f32::from(a.x.min(z.x)) + dx, f32::from(a.x.max(z.x)) + dx, ch, op);
                }
                // 删除的字：色块跟着退场的字一起滑回去、淡掉
                if let Some(rise) = src.rise.as_ref() {
                    let x0 = f32::from(p0.x);
                    for m in rise.exit_marks(self.now, Px(fs)) {
                        blob(pane, x0 + m.x, x0 + m.x + m.w, m.ch, m.opacity);
                    }
                }
            }

            if let Some(r) = marks.selection {
                let c = self.selection_color;
                pane.draw_shades(
                    r, Radii::all(Px(2.0)),
                    &[glow_layer(c, (VEIL_SELECTION_SIGMA, c.a), self.amount)],
                );
            }
            if let Some((r, c)) = marks.caret {
                // 清晰的细线已随虚化淡出（画在下面的 canvas 里），雾里在同一位置画它模糊后的样子，跟着闪烁一起明灭
                let k = self.amount * edge_fade(f32::from(r.center().x));
                let (core, halo) = (VEIL_CARET_CORE, VEIL_CARET_HALO);
                pane.draw_shades(
                    r,
                    Radii::all(r.width * 0.5),
                    &[glow_layer(c, (halo.0, c.a * halo.1), k), glow_layer(c, (core.0, c.a * core.1), k)],
                );
            }
        });
    }
}

/// 静止与聚焦时的单行输入框逐像素比基准
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use silky_flat::platform::headless::Headless;
    use silky_flat::*;


    use crate::theme::current_theme;
    use crate::view::widgets::{kit::Kit, page::setup};

    use super::ink_extent;

    #[test]
    fn ink_extent_follows_letter_shape() {
        let (x_top, _, _) = ink_extent('a');
        let (asc_top, _, _) = ink_extent('k');
        let (_, desc_bottom, _) = ink_extent('y');
        assert!(asc_top > x_top, "带升部的字母更高");
        assert!(desc_bottom < 0.0, "带降部的字母伸到基线以下");
    }

    const HINT: &str = "留空则使用上面的 API 地址";
    const FAMILY: &str = UI_FAMILY;
    static PAGE: Skin = col().w_full().pad(16.0).gap(10.0);

    /// (文字, 密文)
    const CASES: [(&str, bool); 5] = [("", false), ("https://api.deepseek.com 中文", false), ("sk-abc123XYZ", true), ("", true), ("一段很长很长的文字 that does not fit into the field, 一直写到框外面去", false)];

    struct Root {
        edits: Vec<Edit>,
    }

    fn page(r: &Root, ui: &mut Ui<Root>) {
        let kit = Kit::now();
        ui.node(&PAGE, 0, |ui| {
            for (i, e) in r.edits.iter().enumerate() {
                kit.field(ui, i as u64, e, HINT, move |r: &mut Root| r.edits.get_mut(i), |_| {});
            }
        });
    }

    fn launch(scale: f32) -> Headless {
        let h = Headless::launch(Size::new(Px(330.0), Px(280.0)), scale, Duration::from_millis(8), move |rt| {
            rt.open(PaneOptions { background: Srgba::from(current_theme().panel), ..PaneOptions::default() }, |fx| {
                let flat = FlatView::new(fx.typesetter(), setup, page);
                {
                    let mut engine = flat.engine().borrow_mut();
                    engine.set_fonts(&[FAMILY.into()]);
                    engine.set_icons(crate::view::widgets::icons::icon_path);
                }
                let root = Root { edits: CASES.iter().map(|(s, secret)| if *secret { Edit::secret(s) } else { Edit::line(s) }).collect() };
                (root, Screen::new(flat))
            })
            .expect("开离屏窗口");
        });
        h.run_for(Duration::from_millis(900));
        h
    }

    /// 停稳的，再逐个聚焦（光标正亮着）的画面
    fn shots(scale: f32) -> Option<Vec<(u32, Vec<u8>)>> {
        let h = launch(scale);
        let shot = || h.screenshot().ok().map(|(w, _, d)| (w, d));
        let mut out = vec![shot()?];
        for i in 0..CASES.len() {
            h.click(60.0, 16.0 + 19.0 + i as f32 * 48.0);
            h.run_for(Duration::from_millis(500));
            let key = Chord { mods: Mods::default(), key: "end".into(), text: None };
            h.input(RawInput::KeyDown(KeyDown { chord: key }));
            h.run_for(Duration::from_millis(350));
            out.push(shot()?);
        }
        Some(out)
    }

    #[test]
    fn field_pictures() {
        use crate::view::gold_test as gold;
        if !gold::enabled() { return; }
        for scale in [1.0, 1.25, 1.5] {
            let pictures = shots(scale).expect("单行输入框离屏画面");
            for (k, shot) in pictures.iter().enumerate() {
                gold::picture(&format!("field-{scale}-{k}"), shot);
            }
        }
    }
}
