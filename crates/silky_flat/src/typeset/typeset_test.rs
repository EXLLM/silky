//! 文字系统的测试。

use std::sync::Arc;

use smallvec::SmallVec;

use crate::font::{Typeface, Weight};
use crate::geometry::*;
use crate::{Hsl, Str};

use super::*;

/// 系统报来的各种写法都规整成 cosmic-text 挑汉字字形时认得的
#[test]
fn han_locales_are_normalized() {
    for (from, to) in [
        ("ja-JP", "ja"),
        ("ja", "ja"),
        ("ko-KR", "ko"),
        ("zh-Hant-TW", "zh-TW"),
        ("zh-Hant", "zh-TW"),
        ("zh-TW", "zh-TW"),
        ("zh-Hant-HK", "zh-HK"),
        ("zh_HK", "zh-HK"),
        ("zh-MO", "zh-HK"),
        ("zh-Hans-CN", "zh-Hans-CN"),
        ("zh-CN", "zh-CN"),
        ("en-US", "en-US"),
        ("", ""),
    ] {
        assert_eq!(han_locale(from), to, "{from}");
    }
}

/// 模型回复里什么字符都可能有，发布版又是 panic = abort：随便什么文字，整形、折行、查位置都不能 panic。
/// SILKY_FUZZ_ROUNDS 改轮数，SILKY_FUZZ_SEED 复现某一轮
#[test]
fn any_text_shapes_without_panicking() {
    let rounds: u64 = std::env::var("SILKY_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    let seed0: u64 = std::env::var("SILKY_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x5eed);
    const PIECES: &[&str] = &[
        "a",
        "word ",
        " ",
        "  ",
        "\t",
        "\n",
        "\r\n",
        "-",
        ".",
        "汉字",
        "，",
        "の",
        "한",
        "😀",
        "👨‍👩‍👧‍👦",
        "🇨🇳",
        "❤️",
        "a\u{301}",
        "\u{301}",
        "\u{200d}",
        "\u{fe0f}",
        "\u{200b}",
        "\u{feff}",
        "\u{202e}",
        "\u{202c}",
        "\u{2066}",
        "\u{2069}",
        "\u{200f}",
        "\u{200e}",
        "\u{2029}",
        "\u{85}",
        "\u{1c}",
        "שלום",
        "مرحبا",
        "١٢٣",
        "123",
        "ไทย",
        "देवनागरी",
        "ᄀ",
        "\u{e000}",
        "\u{10ffff}",
        "\0",
        "\u{1}",
    ];
    let ts = Typesetter::new(FontSources::default());
    let next = |state: &mut u64| {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    };
    let base = crate::font::Typeface::ui();
    let fonts = [
        base.clone(),
        Typeface {
            weight: Weight::BOLD,
            ..base.clone()
        },
        crate::font::typeface("no such font"),
        crate::font::typeface("monospace"),
    ];
    for round in 0..rounds {
        let mut st = seed0
            .wrapping_add(round)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            | 1;
        let n = next(&mut st) % 80;
        let mut text = String::new();
        for _ in 0..n {
            let p = PIECES[(next(&mut st) % PIECES.len() as u64) as usize];
            for _ in 0..(1 + next(&mut st) % 4) {
                text.push_str(p);
            }
        }
        // 若干段样式，长度落在字符边界上
        let mut runs = Vec::new();
        let mut at = 0;
        while at < text.len() {
            let mut e = (at + 1 + (next(&mut st) % 40) as usize).min(text.len());
            while !text.is_char_boundary(e) {
                e += 1;
            }
            let font = fonts[(next(&mut st) % fonts.len() as u64) as usize].clone();
            runs.push(crate::font::RunStyle::new(e - at, font, Hsl::default()));
            at = e;
        }
        if runs.is_empty() {
            runs.push(crate::font::RunStyle::new(0, base.clone(), Hsl::default()));
        }
        let wrap =
            [None, Some(1.0), Some(30.0), Some(97.5), Some(400.0)][(next(&mut st) % 5) as usize];
        let lines = ts.paragraphs(
            text.clone().into(),
            Px(14.0),
            &runs,
            Fold::width(wrap.map(Px)),
        );
        for line in lines {
            let mut line = line;
            line.set_block_width(Px(500.0));
            let _ = line.size(Px(20.0));
            let len = line.len();
            for i in 0..=len + 1 {
                let _ = line.point_at(i, Px(20.0));
                let _ = line.is_rtl_at(i);
            }
            for _ in 0..12 {
                let (x, y) = (
                    (next(&mut st) % 1200) as f32 - 100.0,
                    (next(&mut st) % 1200) as f32 - 100.0,
                );
                let idx = line.hit(Point::new(Px(x), Px(y)), Px(20.0)).byte;
                assert!(idx <= len, "第 {round} 轮：{idx} 超出 {len}（{text:?}）");
                let (a, b) = (
                    (next(&mut st) as usize) % (len + 2),
                    (next(&mut st) as usize) % (len + 2),
                );
                let _ = line.range_rects(a.min(b), a.max(b));
            }
        }
    }
}

/// 段落分隔符整形时换成了等长的空格，字形的字节位置不能因此落在原文的多字节字符中间：
/// 折行、光标都要拿它回原文上切片（曾经一段带 U+2029 的长文字折行就 panic，发布版直接退出）
#[test]
fn separators_keep_glyph_indices_on_char_boundaries() {
    let ts = Typesetter::new(FontSources::default());
    for sep in ['\u{2029}', '\u{85}', '\u{1c}'] {
        for repeat in [8, 200] {
            let text = format!("{}{sep}{}", "word ".repeat(repeat), "more ".repeat(repeat));
            let run =
                crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
            let lines = ts.paragraphs(
                text.clone().into(),
                Px(14.0),
                &[run],
                Fold::width(Some(Px(90.0))),
            );
            assert_eq!(lines.len(), 1, "这些分隔符不算换行");
            let line = &lines[0];
            assert!(line.rows.len() > 1);
            for g in &line.shape.stamps {
                assert!(text.is_char_boundary(g.byte), "{sep:?} 第 {} 字节", g.byte);
            }
            let i = line.hit(Point::new(Px(30.0), Px(20.0)), Px(20.0)).byte;
            assert!(text.is_char_boundary(i));
        }
    }
}

/// 最小内容宽度是最长的那个词：英文按词，中文每个字都能断，空格不算
#[test]
fn min_content_is_the_widest_unbreakable_piece() {
    let ts = Typesetter::new(FontSources::default());
    let shape = |text: &str| {
        let run =
            crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
        ts.paragraphs(
            text.to_owned().into(),
            Px(14.0),
            std::slice::from_ref(&run),
            Fold::NONE,
        )
        .remove(0)
    };
    let word = shape("matrix").shape.width;
    let line = shape("wgpu matrix  ");
    assert!(
        (line.min_content_width() - word).abs() < Px(0.5),
        "{:?} vs {word:?}",
        line.min_content_width()
    );
    let cjk = shape("极优现代默认");
    assert!(cjk.min_content_width() < cjk.shape.width / 4.0);
    assert_eq!(shape("").min_content_width(), Px(0.0));
}

/// 折行结果跟着整形结果留着，换宽度不会拿错
#[test]
fn wrap_memo_tracks_the_width() {
    let ts = Typesetter::new(FontSources::default());
    let text = "word ".repeat(60);
    let run = crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
    let rows = |w: Option<f32>| {
        ts.paragraphs(
            text.clone().into(),
            Px(14.0),
            std::slice::from_ref(&run),
            Fold::width(w.map(Px)),
        )[0]
        .rows
        .len()
            - 1
    };
    let (narrow, wide, none) = (rows(Some(60.0)), rows(Some(300.0)), rows(None));
    assert!(narrow > wide && wide > 0 && none == 0);
    for _ in 0..3 {
        assert_eq!(
            (
                rows(Some(60.0)),
                rows(Some(300.0)),
                rows(None),
                rows(Some(150.0))
            )
                .0,
            narrow
        );
        assert_eq!(rows(Some(300.0)), wide);
        assert_eq!(rows(None), 0);
    }
}

/// 样式碎的长段落流式输出时，每个版本的样式切点都不同：没人拿着的那些总占用不超过上限（扫之前最多再多四分之一），记账与实际一致
#[test]
fn idle_lines_stay_under_the_cost_cap() {
    let ts = Typesetter::new(FontSources::default());
    let font = crate::font::Typeface::ui();
    let base = "word ".repeat(400);
    for version in 0..400usize {
        let cut = 1 + version % 200;
        let run = |len: usize| crate::font::RunStyle::new(len, font.clone(), Hsl::default());
        let _ = ts.paragraphs(
            base.clone().into(),
            Px(14.0),
            &[run(cut), run(base.len() - cut)],
            Fold::width(Some(Px(300.0))),
        );
        let st = ts.state.lock();
        let real: usize = st.lines.table.iter().map(|e| e.cost).sum();
        assert_eq!(real, st.lines.cost, "记账与实际一致");
        let idle: usize = st
            .lines
            .table
            .iter()
            .filter(|e| !e.held())
            .map(|e| e.cost)
            .sum();
        assert!(idle <= LINE_KEEP_COST + LINE_KEEP_COST / 4 + 4096, "{idle}");
    }
}

/// 二分的查找与从头扫一遍结果相同：字形、折行位置是单调的（双向文字另走 clusters）
#[test]
fn index_lookups_match_a_linear_scan() {
    let ts = Typesetter::new(FontSources::default());
    let font = crate::font::Typeface::ui();
    let texts = [
        "the quick brown fox jumps over the lazy dog ".repeat(40),
        "汉字与 Latin 混排，换行之后还要接得上。".repeat(30),
        "a\u{301}e\u{301} 👨‍👩‍👧‍👦 emoji ☕ zwj ".repeat(30),
        "`".repeat(300) + &"x ".repeat(200),
        String::new(),
        " ".repeat(500),
        "w".repeat(2000),
        "مرحبا world 123 שלום ".repeat(30),
    ];
    for text in texts {
        for wrap in [None, Some(40.0), Some(173.5), Some(600.0)] {
            let run = crate::font::RunStyle::new(text.len(), font.clone(), Hsl::default());
            let lines = ts.paragraphs(
                text.clone().into(),
                Px(14.0),
                &[run],
                Fold::width(wrap.map(Px)),
            );
            for line in &lines {
                let l = &line.shape;
                let rows = line.spans();
                for index in 0..=line.len() + 2 {
                    if line.visual.is_none() {
                        let scan = l
                            .stamps
                            .iter()
                            .find(|g| g.byte >= index)
                            .map_or(l.width, |g| g.at.x);
                        assert_eq!(l.x_at(index), scan, "x_at({index})");
                    }
                    let expect = (index <= line.len()).then(|| {
                        rows.iter().enumerate().find_map(|(i, &(sx, _, si, ei))| {
                            let last = i + 1 == rows.len();
                            (index < ei || (last && index <= ei) || (index == ei && si == ei))
                                .then_some((i, sx))
                        })
                    });
                    let got = line.point_at(index, Px(20.0));
                    match expect {
                        None => assert!(got.is_none()),
                        Some(None) => panic!("{index} 落不到任何一行"),
                        Some(Some((i, sx))) => {
                            let p = got.expect("落在段落之内");
                            assert_eq!(p.y, Px(20.0) * i as f32, "第 {index} 字节在第 {i} 行");
                            if line.visual.is_none() {
                                assert_eq!(p.x, l.x_at(index) - sx, "第 {index} 字节的 x");
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 手机上的情形：中文字体只有常规体。中等字重的界面文字里，汉字也要落在选定的字面上，拉丁字母不受影响
#[test]
fn han_uses_the_chosen_face_at_any_weight() {
    let read = |p: &str| {
        std::fs::read(p)
            .ok()
            .map(|d| Arc::new(d) as Arc<dyn AsRef<[u8]> + Send + Sync>)
    };
    let (Some(cjk), Some(latin)) = (
        read("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
        read("/usr/share/fonts/liberation/LiberationSans-Regular.ttf"),
    ) else {
        return;
    };
    let ts = Typesetter::new(FontSources {
        data: vec![latin, cjk],
        cjk_candidates: vec!["Noto Sans CJK SC".into()],
        ui_candidates: vec!["Liberation Sans".into()],
        ..Default::default()
    });
    let families = |text: &str, weight: Weight| -> Vec<(String, usize)> {
        let run = crate::font::RunStyle {
            len: text.len(),
            font: Typeface {
                weight,
                ..crate::font::Typeface::ui()
            },
            color: Hsl::default(),
            deco: Default::default(),
        };
        let l = ts.line_shape(text, Px(14.0), &[run]);
        face_runs(&l)
            .iter()
            .map(|(font, glyphs)| (ts.font_of(*font).unwrap().family.to_string(), glyphs.len()))
            .collect()
    };
    for w in [Weight::NORMAL, Weight::MEDIUM, Weight::BOLD] {
        let got = families("恢复默认，abc 视觉小说", w);
        let cjk: usize = got
            .iter()
            .filter(|(f, _)| f == "Noto Sans CJK SC")
            .map(|(_, n)| *n)
            .sum();
        let other: usize = got
            .iter()
            .filter(|(f, _)| f != "Noto Sans CJK SC")
            .map(|(_, n)| *n)
            .sum();
        assert_eq!(cjk, 9, "{w:?} {got:?}");
        assert_eq!(other, 4, "拉丁字母与空格留在界面字体：{w:?} {got:?}");
    }
}

/// 回退表之外的字：只放进真有这个字的字体，谁都没有的字不扫一遍所有字体
#[test]
fn rare_chars_load_only_the_font_that_has_them() {
    let ts = Typesetter::new(FontSources::default());
    let shape = |text: &str| {
        let run =
            crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
        ts.line_shape(text, Px(14.0), &[run]);
    };
    let faces = || ts.state.lock().fs.db().len();
    let before = faces();
    shape("\u{FFFFD}\u{3FFFD}\u{E0FFF}\u{10FFFD}");
    assert_eq!(faces(), before, "未分配的码位不放字体进来");
    assert!(
        ts.families().len() >= before.min(1),
        "字体列表里还是全部字体"
    );
}

/// 竖直亚像素：位图对着同一条基线，墨迹的重心每档往下 1/4 像素
#[test]
fn vertical_subpixel_moves_ink_down_a_quarter_per_step() {
    let ts = Typesetter::new(FontSources::default());
    let run = crate::font::RunStyle::new(1, crate::font::Typeface::ui(), Hsl::default());
    let line = ts.line_shape("H", Px(15.0), &[run]);
    let g = &line.stamps[0];
    let font_id = line.font_of(g);
    let centroid = |n: u8| {
        let p = GlyphKey {
            font: font_id,
            glyph: g.glyph,
            size_bits: 15.0f32.to_bits(),
            sub_x: 0,
            sub_y: n,
        };
        let r = ts.rasterize(&p).unwrap();
        let (mut m, mut sum) = (0.0f64, 0.0f64);
        for (k, &a) in r.data.iter().enumerate() {
            let y = (k as u32 / r.width) as f64 + 0.5 - f64::from(r.top);
            m += f64::from(a) * y;
            sum += f64::from(a);
        }
        m / sum
    };
    let c: Vec<f64> = (0..4).map(centroid).collect();
    for n in 1..4 {
        let step = c[n] - c[n - 1];
        // 覆盖率本身是精确的，重心的偏差只来自 8 位取整（这个字号上界约 ±0.02 像素，两档之差翻倍）
        assert!((step - 0.25).abs() < 0.04, "第 {n} 档往下 {step}：{c:?}");
    }
}

/// 缓存的轮廓（各亚像素位置共用）栅格化出来与直接从字体取轮廓逐字节相同：拉丁字母（界面字体，常是可变字体）与汉字（常是 CFF）
#[test]
fn cached_outlines_rasterize_exactly_like_fresh_ones() {
    let ts = Typesetter::new(FontSources::default());
    let run = crate::font::RunStyle::new(0, crate::font::Typeface::ui(), Hsl::default());
    let text = "Rag4ex@ 汉字的一是";
    let line = ts.line_shape(
        text,
        Px(15.0),
        &[crate::font::RunStyle {
            len: text.len(),
            ..run
        }],
    );
    let mut checked = 0;
    for (font, glyphs) in &face_runs(&line) {
        // 彩色字形（emoji 字体）不走轮廓
        if ts.state.lock().fonts[font.0].emoji {
            continue;
        }
        for g in glyphs {
            for size in [11.0f32, 15.0, 23.5] {
                let fresh = |x: u8, y: u8| {
                    let mut st = ts.state.lock();
                    let step = 1.0 / f32::from(SUBPIXEL_STEPS);
                    let mut pen = crate::glyph_raster::OutlineBuilder::new(
                        f32::from(x) * step,
                        f32::from(y) * step,
                    );
                    st.draw_outline(*font, g.glyph.0, size, &mut pen)?;
                    let m = pen.rasterize(st.fonts[font.0].variable)?;
                    Some((m.left, m.top, m.width, m.height, m.data))
                };
                for x in 0..SUBPIXEL_STEPS {
                    for y in 0..SUBPIXEL_STEPS {
                        let p = GlyphKey {
                            font: *font,
                            glyph: g.glyph,
                            size_bits: size.to_bits(),
                            sub_x: x,
                            sub_y: y,
                        };
                        let cached = ts
                            .rasterize(&p)
                            .map(|m| (m.left, m.top, m.width, m.height, m.data));
                        assert!(
                            cached == fresh(x, y),
                            "字形 {} 字号 {size} 亚像素 ({x}, {y})",
                            g.glyph.0
                        );
                        checked += 1;
                    }
                }
            }
        }
    }
    assert!(checked > 100, "{checked}");
}

/// 行结构要小：每行一份，每次排版都要搬一遍
#[test]
fn a_wrapped_line_stays_small() {
    assert!(
        size_of::<TextBlock>() <= 512,
        "{} 字节",
        size_of::<TextBlock>()
    );
}

fn colored_run(len: usize, tag: f32) -> crate::font::RunStyle {
    crate::font::RunStyle {
        len,
        font: crate::font::Typeface::ui(),
        color: Hsl {
            h: tag,
            s: 0.0,
            l: 0.0,
            a: 1.0,
        },
        deco: Default::default(),
    }
}

/// 样式跨行时按行切开：每行拿到的正好是自己那一段，空行没有
#[test]
fn runs_are_split_at_line_breaks() {
    let ts = Typesetter::new(FontSources::default());
    // a | b\nc | d\n | \nef
    let runs = [
        colored_run(1, 0.1),
        colored_run(3, 0.2),
        colored_run(2, 0.3),
        colored_run(3, 0.4),
    ];
    let lines = ts.paragraphs("ab\ncd\n\nef".into(), Px(14.0), &runs, Fold::NONE);
    let got: Vec<Vec<(u32, f32)>> = lines
        .iter()
        .map(|l| l.inks.iter().map(|d| (d.len, d.color.h)).collect())
        .collect();
    assert_eq!(
        got,
        [
            vec![(1, 0.1), (1, 0.2)],
            vec![(1, 0.2), (1, 0.3)],
            vec![],
            vec![(2, 0.4)]
        ]
    );
}

/// 一段文字每行都带样式：行数 × 样式数不能是平方复杂度
#[test]
fn many_styled_lines_shape_in_linear_time() {
    let ts = Typesetter::new(FontSources::default());
    let lines = 50_000usize;
    let runs: Vec<_> = (0..lines)
        .flat_map(|_| [colored_run(1, 0.1), colored_run(2, 0.2)])
        .collect();
    let text: Str = "ab\n".repeat(lines).into();
    let t = std::time::Instant::now();
    let shaped = ts.paragraphs(text, Px(14.0), &runs, Fold::NONE);
    assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    assert_eq!(shaped.len(), lines + 1);
    assert_eq!(shaped[lines - 1].inks.len(), 2);
}

#[test]
fn cjk_range_covers_han_kana_hangul_and_fullwidth_only() {
    for c in ['恢', '，', '。', 'か', '한', '𠀀'] {
        assert!(is_cjk(c), "{c}");
    }
    for c in ['a', '1', ' ', '—', '😀', '㊗'] {
        assert!(!is_cjk(c), "{c}");
    }
}

/// 从右到左的文字折行后，字节位置不随字形顺序单调：点击、悬停时查位置不能崩
#[test]
fn hit_testing_wrapped_rtl_text_does_not_panic() {
    let ts = Typesetter::new(FontSources::default());
    let text: Str = format!(
        "שלום {} עולם 123 זה טקסט world ארוך בעברית 45 ",
        "a".repeat(120)
    )
    .repeat(2)
    .into();
    let run = crate::font::RunStyle {
        len: text.len(),
        font: crate::font::Typeface::ui(),
        color: Hsl::default(),
        deco: Default::default(),
    };
    let lines = ts.paragraphs(text.clone(), Px(14.0), &[run], Fold::width(Some(Px(120.0))));
    let line = &lines[0];
    assert!(line.rows.len() > 1, "要折成几行才测得到");
    for row in 0..=line.rows.len() {
        for x in [-10.0, 0.0, 30.0, 60.0, 119.0, 500.0] {
            let i = line
                .hit(Point::new(Px(x), Px(20.0) * row as f32), Px(20.0))
                .byte;
            assert!(text.is_char_boundary(i.min(text.len())), "{i}");
        }
    }
    let indices: Vec<usize> = line.shape.stamps.iter().map(|g| g.byte).collect();
    assert!(indices.windows(2).all(|w| w[0] <= w[1]), "字节位置单调");
}

fn shaped(ts: &Typesetter, text: &str, wrap: Option<f32>) -> TextBlock {
    let text: Str = text.to_owned().into();
    let run = crate::font::RunStyle {
        len: text.len(),
        font: crate::font::Typeface::ui(),
        color: Hsl::default(),
        deco: Default::default(),
    };
    ts.paragraphs(text, Px(14.0), &[run], Fold::width(wrap.map(Px)))
        .remove(0)
}

fn x_at(line: &TextBlock, index: usize) -> f32 {
    line.point_at(index, Px(20.0)).unwrap().x.0
}

fn visual_glyphs(line: &TextBlock) -> Vec<(usize, f32)> {
    let glyphs = line.shape.stamps.iter();
    glyphs
        .enumerate()
        .map(|(k, g)| (g.byte, line.visual_x(k).unwrap().0))
        .collect()
}

/// 纯从左到右的段落走原来的路，不做任何重排
#[test]
fn plain_ltr_text_has_no_visual_layout() {
    let ts = Typesetter::new(FontSources::default());
    let line = shaped(&ts, "hello 世界 123", None);
    assert!(!line.is_bidi());
    assert!(line.shape.clusters.is_empty());
}

/// 从右到左的段落：第一个字在最右，光标前缘随字节位置往左走，段落末尾在最左
#[test]
fn rtl_paragraph_runs_right_to_left() {
    let ts = Typesetter::new(FontSources::default());
    let line = shaped(&ts, "שלום", None);
    let width = line.shape.width.0;
    let xs: Vec<f32> = line
        .text
        .char_indices()
        .map(|(i, _)| x_at(&line, i))
        .collect();
    assert!(
        (xs[0] - width).abs() < 0.01,
        "第一个字的前缘在最右：{xs:?}，宽 {width}"
    );
    assert!(xs.windows(2).all(|w| w[0] > w[1]), "{xs:?}");
    assert!(x_at(&line, line.len()).abs() < 0.01, "段落末尾在最左");
    let g = visual_glyphs(&line);
    assert!(
        g.windows(2).all(|w| w[0].1 > w[1].1),
        "字形从右往左排：{g:?}"
    );
    assert!(line.is_rtl_at(0) && line.is_rtl_at(line.len()));
}

/// 从左到右的段落夹一段希伯来语：拉丁字母原地不动，希伯来语这一段内部反过来
#[test]
fn rtl_run_inside_ltr_paragraph_is_reversed_in_place() {
    let ts = Typesetter::new(FontSources::default());
    let text = "abc שלום def";
    let line = shaped(&ts, text, None);
    let (he, he_end) = (text.find('ש').unwrap(), text.find(" def").unwrap());
    assert!(x_at(&line, 0).abs() < 0.01);
    assert!(x_at(&line, 1) < x_at(&line, 2));
    let hes: Vec<f32> = text[he..he_end]
        .char_indices()
        .map(|(i, _)| x_at(&line, he + i))
        .collect();
    assert!(hes.windows(2).all(|w| w[0] > w[1]), "{hes:?}");
    assert!(x_at(&line, 2) < hes[hes.len() - 1], "abc 在希伯来语左边");
    assert!(hes[0] <= x_at(&line, he_end) + 0.01, "def 在希伯来语右边");
    assert!(!line.is_rtl_at(0) && line.is_rtl_at(he) && !line.is_rtl_at(he_end + 1));
}

/// 从右到左的段落里的数字与拉丁单词：各自从左到右，整段词序从右到左
#[test]
fn numbers_keep_their_order_in_rtl_paragraph() {
    let ts = Typesetter::new(FontSources::default());
    let text = "שלום 123 hello עולם";
    let line = shaped(&ts, text, None);
    let at = |needle: &str| text.find(needle).unwrap();
    assert!(
        x_at(&line, at("1")) < x_at(&line, at("2")) && x_at(&line, at("2")) < x_at(&line, at("3"))
    );
    assert!(x_at(&line, at("h")) < x_at(&line, at("e")));
    assert!(
        x_at(&line, at("ש")) > x_at(&line, at("3")),
        "שלום 在数字右边"
    );
    assert!(
        x_at(&line, at("1")) > x_at(&line, at("o ")),
        "数字在 hello 右边"
    );
    assert!(x_at(&line, at("ע")) < x_at(&line, at("h")), "עולם 在最左");
}

/// 命中测试与光标定位互逆：每个字的前缘点回到这个字
#[test]
fn hit_testing_round_trips_through_visual_positions() {
    let ts = Typesetter::new(FontSources::default());
    let text = "abc שלום 123 עולם def סוף";
    let line = shaped(&ts, text, Some(90.0));
    assert!(line.rows.len() > 1);
    for (i, _) in text.char_indices() {
        let p = line.point_at(i, Px(20.0)).unwrap();
        let hit = line.hit(Point::new(p.x, p.y + Px(10.0)), Px(20.0)).byte;
        let back = line.point_at(hit, Px(20.0)).unwrap();
        assert!(
            (back.x - p.x).abs() < Px(0.5) && back.y == p.y,
            "字节 {i} 在 {p:?}，点回 {hit} 在 {back:?}"
        );
    }
}

/// 折行后每行各自重排：不超宽、整段靠右、行尾的空白挂在行外（不把字顶离右缘）
#[test]
fn wrapped_rtl_rows_are_flush_right() {
    let ts = Typesetter::new(FontSources::default());
    let line = shaped(&ts, &"שלום עולם ".repeat(12), Some(150.0));
    assert!(line.rows.len() >= 3);
    let w = line.size(Px(20.0)).width.0;
    assert!(w <= 150.5, "{w}");
    let rows = line.spans();
    for (i, r) in rows.iter().enumerate() {
        let (left, right) = line.row_extent(i).unwrap();
        assert!(
            (right.0 - w).abs() < 0.01,
            "第 {i} 行右缘 {right:?}，段宽 {w}"
        );
        let first = line.point_at(r.2, Px(20.0)).unwrap();
        assert!(
            (first.x.0 - w).abs() < 0.01 && first.y.0 == 20.0 * i as f32,
            "第 {i} 行第一个字在右缘"
        );
        assert!(left.0 >= -0.01);
    }
    let g = visual_glyphs(&line);
    assert!(g.iter().all(|&(_, x)| x <= w + 0.01), "字形不越过右缘");
}

/// 段落在更宽的块里靠右，坐标跟着走；从左到右的段落不动
#[test]
fn block_width_shifts_only_rtl_paragraphs() {
    let ts = Typesetter::new(FontSources::default());
    let mut he = shaped(&ts, "שלום", None);
    let w = he.size(Px(20.0)).width;
    he.set_block_width(w + Px(100.0));
    assert!((x_at(&he, 0) - (w.0 + 100.0)).abs() < 0.01);
    assert!(
        !he.hit(Point::new(Px(50.0), Px(10.0)), Px(20.0)).on_text,
        "左边的空白不算落在文字上"
    );
    let mut mixed = shaped(&ts, "abc שלום", None);
    mixed.set_block_width(Px(1000.0));
    assert!(x_at(&mixed, 0).abs() < 0.01);
}

/// 跨方向的区间分成不连续的几块，同方向的并成一块
#[test]
fn range_rects_split_across_direction_changes() {
    let ts = Typesetter::new(FontSources::default());
    let text = "abc שלום def";
    let line = shaped(&ts, text, None);
    let he = text.find('ש').unwrap();
    let rects = line.range_rects(1, he + "של".len());
    assert_eq!(rects.len(), 2, "{rects:?}");
    assert!(rects[0].2 <= rects[1].1, "{rects:?}");
    assert_eq!(line.range_rects(0, 2).len(), 1);
}

/// 基字与附加符号（niqqud）是一个字簇：折行不拆开，符号跟着基字走
#[test]
fn combining_marks_stay_with_their_base() {
    let ts = Typesetter::new(FontSources::default());
    let line = shaped(&ts, &"שָׁלוֹם עוֹלָם ".repeat(10), Some(100.0));
    let l = &line.shape;
    for r in &line.rows[1..] {
        let k = r.glyph;
        assert!(
            k == 0 || l.stamps[k - 1].byte != l.stamps[k].byte,
            "折行拆开了字簇"
        );
    }
}

/// 一段里方向不同的几个“段落”（\r、U+2029 分开）：cosmic-text 里有断言，不能让它走到那里
#[test]
fn paragraph_separators_with_mixed_direction_do_not_panic() {
    let ts = Typesetter::new(FontSources::default());
    for text in [
        "abc\u{2029}שלום",
        "שלום\rabc",
        "\u{200F}abc\u{85}def",
        "שלום\u{1c}abc",
    ] {
        let text: Str = text.into();
        let run = crate::font::RunStyle {
            len: text.len(),
            font: crate::font::Typeface::ui(),
            color: Hsl::default(),
            deco: Default::default(),
        };
        let lines = ts.paragraphs(text.clone(), Px(14.0), &[run], Fold::NONE);
        assert_eq!(lines[0].len(), text.len());
    }
}

/// 这段文字还在整形缓存里
fn line_cached(st: &State, text: &str) -> bool {
    st.lines.table.iter().any(|e| e.text.as_str() == text)
}

/// 没人拿着的行超出上限时从最久没用到的丢起；有人拿着的再老也不丢（丢了省不下内存，下次还得重新整形）
#[test]
fn idle_lines_go_oldest_first_and_held_lines_stay() {
    let ts = Typesetter::new(FontSources::default());
    let font = ts.match_font(&crate::font::Typeface::ui());
    let mut st = ts.state.lock();
    let first: Str = "line 0 first".into();
    let _ = st.line_shape(&first, Px(14.0), &[(first.len(), font)]);
    let held_text: Str = "节点一直拿着的一行".into();
    let held = st.line_shape(&held_text, Px(14.0), &[(held_text.len(), font)]);
    let mut i = 0usize;
    while st.lines.cost < 3 * LINE_KEEP_COST {
        let text: Str = format!("line {i} {}", "x".repeat(40)).into();
        let _ = st.line_shape(&text, Px(14.0), &[(text.len(), font)]);
        i += 1;
        if i > 200_000 {
            break;
        }
    }
    assert!(line_cached(&st, &held_text), "有人拿着的行被丢了");
    assert!(
        !line_cached(&st, "line 0 first"),
        "最老的没人拿着的行该丢了"
    );
    let newest = format!("line {} {}", i - 1, "x".repeat(40));
    assert!(line_cached(&st, &newest), "刚放进去的行就丢了");
    let idle: usize = st
        .lines
        .table
        .iter()
        .filter(|e| !e.held())
        .map(|e| e.cost)
        .sum();
    assert!(idle <= LINE_KEEP_COST + LINE_KEEP_COST / 4 + 4096, "{idle}");
    drop(held);
}

/// 查到时交出缓存存着的那份文字：同一段文字不再另外分配
#[test]
fn hits_hand_back_the_cached_text() {
    let ts = Typesetter::new(FontSources::default());
    let font = ts.match_font(&crate::font::Typeface::ui());
    let mut st = ts.state.lock();
    let text: Str = "第一段\n第二段".into();
    let (a, _) = st.paragraph_shape(&text, 0..9, Px(14.0), &[(9, font)]);
    let again: Str = "第一段\n第二段".into();
    let (b, _) = st.paragraph_shape(&again, 0..9, Px(14.0), &[(9, font)]);
    assert_eq!(a.as_str(), "第一段");
    assert!(
        std::ptr::eq(a.as_str(), b.as_str()),
        "查到了还是另外分配了一份"
    );
}

/// 流式输出时长段落每来一段就多一个版本：旧版本从缓存里拿掉，不跟抽屉的行抢地方
#[test]
fn streaming_versions_do_not_crowd_out_idle_lines() {
    let ts = Typesetter::new(FontSources::default());
    let font = ts.match_font(&crate::font::Typeface::ui());
    let drawer: Str = "抽屉里的一行".into();
    let _ = ts
        .state
        .lock()
        .line_shape(&drawer, Px(14.0), &[(drawer.len(), font)]);
    // 各版本合起来远超上限：不拿掉旧版本的话抽屉的行早被挤掉了
    let full = "word ".repeat(700);
    let mut total = 0usize;
    for end in (SEGMENT_MIN + 5..full.len()).step_by(5) {
        let text: Str = full[..end].to_owned().into();
        let l = ts
            .state
            .lock()
            .line_shape(&text, Px(14.0), &[(text.len(), font)]);
        total += l.cache_cost();
        let st = ts.state.lock();
        let versions = st
            .lines
            .table
            .iter()
            .filter(|e| e.text.len() > SEGMENT_MIN)
            .count();
        assert!(versions <= 1, "缓存里留着 {versions} 个版本");
    }
    assert!(
        total > 2 * LINE_KEEP_COST,
        "各版本合起来只有 {total}，测不出挤占"
    );
    assert!(
        line_cached(&ts.state.lock(), &drawer),
        "抽屉的行被流式输出的旧版本挤掉了"
    );
}

/// 分段整形与整段整形逐个字形对得上：同样的字形、同样的字节位置，位置只差断行处的字距调整
#[test]
fn segmented_shaping_matches_whole_paragraph() {
    let ts = Typesetter::new(FontSources::default());
    let text: Str =
        "这是一段用于测试分段整形的较长段落，包含中文、English words, numbers 12345 与标点。"
            .repeat(6)
            .into();
    assert!(text.len() > SEGMENT_MIN);
    let font = ts.match_font(&crate::font::Typeface::ui());
    let runs = [(text.len(), font)];
    let mut st = ts.state.lock();
    let whole = st.shape(&text, Px(14.0), &runs);
    let (seg, first) = st.shape_segmented(&text, Px(14.0), &runs);
    let (a, b) = (flat(&whole), flat(&seg));
    assert!(a.len() > 100, "没整形出字形：{}", a.len());
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!((x.0, x.1), (y.0, y.1));
        assert!((x.2 - y.2).abs() < 1.0, "{x:?} vs {y:?}");
    }
    assert!((whole.width.0 - seg.width.0).abs() < 1.0);
    let longer: Str = format!("{text}再加几个字").into();
    let (_, again) = st.shape_segmented(&longer, Px(14.0), &[(longer.len(), font)]);
    assert_eq!(
        first, again,
        "变长后第一段的键不变（流式输出的各版本据此认作同一段落）"
    );
}

fn flat(l: &LineShape) -> Vec<(u32, usize, f32)> {
    l.stamps
        .iter()
        .map(|g| (g.glyph.0, g.byte, g.at.x.0))
        .collect()
}

/// 每个字形的全部字段，比的是逐位相同
fn exact(l: &LineShape) -> Vec<(FontId, u32, usize, u32, u32)> {
    l.stamps
        .iter()
        .map(|g| {
            (
                l.font_of(g),
                g.glyph.0,
                g.byte,
                g.at.x.0.to_bits(),
                g.at.y.0.to_bits(),
            )
        })
        .collect()
}

/// 按随机位置一截一截地流式输入（流到一半出现一段粗体），每个版本接着上一个版本排的结果与从头分段整形逐位相同，
/// 而且只整形了后面一两段
#[test]
fn streamed_versions_match_fresh_segmented_shaping() {
    let ts = Typesetter::new(FontSources::default());
    let font = ts.match_font(&crate::font::Typeface::ui());
    let bold = ts.match_font(&Typeface {
        weight: Weight(700.0),
        ..crate::font::Typeface::ui()
    });
    let full = "流式输出的一段长回复，Streaming text with English words, 数字 12345 和标点；还有更多的字接着来。".repeat(12);
    let boundary = |mut i: usize| {
        while !full.is_char_boundary(i) {
            i += 1;
        }
        i
    };
    // 粗体在 [b0, b1)：流到 b1 之后才出现，之前的版本那里还是常规体
    let (b0, b1) = (boundary(400), boundary(440));
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let (mut end, mut versions, mut tail_only) = (0usize, 0usize, 0usize);
    while end < full.len() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let prev_end = end;
        end = boundary((end + 1 + (seed % 40) as usize).min(full.len()));
        let text: Str = full[..end].to_owned().into();
        let runs: SmallVec<[(usize, FontId); 4]> = if end > b1 {
            smallvec::smallvec![(b0, font), (b1 - b0, bold), (end - b1, font)]
        } else {
            smallvec::smallvec![(end, font)]
        };
        let mut st = ts.state.lock();
        let before = st.lines.shaped_bytes;
        let streamed = st.line_shape(&text, Px(14.0), &runs);
        let shaped = st.lines.shaped_bytes - before;
        if text.len() <= SEGMENT_MIN {
            continue;
        }
        versions += 1;
        // 从头分段整形：缓存先拿开，没有上一个版本可接
        let saved = std::mem::take(&mut st.lines);
        let (whole, _) = st.shape_segmented(&text, Px(14.0), &runs);
        st.lines = saved;
        assert_eq!(
            exact(&streamed),
            exact(&whole),
            "第 {versions} 个版本（{end} 字节）与从头分段整形不同"
        );
        assert_eq!(streamed.width.0.to_bits(), whole.width.0.to_bits());
        assert_eq!(streamed.cuts, whole.cuts);
        // 上一个版本也分了段、样式没在中间变：只整形新来的字和末尾那一两段
        if prev_end > SEGMENT_MIN && !(prev_end <= b1 && end > b1) {
            assert!(
                shaped <= end - prev_end + 3 * SEGMENT_TARGET,
                "第 {versions} 个版本整形了 {shaped} 字节（新来 {} 字节）",
                end - prev_end
            );
            tail_only += 1;
        }
    }
    assert!(
        versions > 20 && tail_only > 20,
        "只测了 {versions} 个版本（{tail_only} 个只排末尾）"
    );
}

/// 网格对齐（light）：汉字的横笔落在整像素行上——“三”的三横一样实，13px 起每一横都有一行是满的。
/// 不对齐时它们常压在两行之间、各一半灰，三横深浅不一（13px 时 167、143、227）。12px 的横笔不到一个像素粗，对齐后是一行九成的灰
#[test]
fn light_hinting_puts_horizontal_strokes_on_whole_rows() {
    let read = |p: &str| {
        std::fs::read(p)
            .ok()
            .map(|d| Arc::new(d) as Arc<dyn AsRef<[u8]> + Send + Sync>)
    };
    let Some(cjk) = read("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc") else {
        return;
    };
    let ts = Typesetter::new(FontSources {
        data: vec![cjk],
        ui_candidates: vec!["Noto Sans CJK SC".into()],
        ..Default::default()
    });
    let run = crate::font::RunStyle::new(3, crate::font::Typeface::ui(), Hsl::default());
    let line = ts.line_shape("三", Px(14.0), &[run]);
    let (font_id, glyph_id) = (line.font_of(&line.stamps[0]), line.stamps[0].glyph);
    // 每一行的最大覆盖率，连续有墨的行并成一笔，返回每一笔里最实的那一行
    let strokes = |hinting: TextHinting, size: f32| -> Vec<u8> {
        let mut st = ts.state.lock();
        st.hinting = hinting;
        st.outlines = OutlineCache::default();
        drop(st);
        let p = GlyphKey {
            font: font_id,
            glyph: glyph_id,
            size_bits: size.to_bits(),
            sub_x: 0,
            sub_y: 0,
        };
        let m = ts.rasterize(&p).unwrap();
        let rows: Vec<u8> = m
            .data
            .chunks(m.width as usize)
            .map(|r| r.iter().copied().max().unwrap_or(0))
            .collect();
        let mut out = Vec::new();
        let mut cur: Option<u8> = None;
        for v in rows {
            match (v > 8, cur) {
                (true, c) => cur = Some(c.unwrap_or(0).max(v)),
                (false, Some(c)) => {
                    out.push(c);
                    cur = None;
                }
                _ => {}
            }
        }
        out.extend(cur);
        out
    };
    let mut unhinted_soft = 0;
    for size in [12.0f32, 13.0, 14.0, 15.0, 16.0] {
        let h = strokes(TextHinting::Light, size);
        assert_eq!(h.len(), 3, "{size}px：三横分开 {h:?}");
        let (lo, hi) = (
            h.iter().copied().min().unwrap_or(0),
            h.iter().copied().max().unwrap_or(0),
        );
        assert!(hi - lo <= 8, "{size}px：三横一样实 {h:?}");
        assert!(
            size < 13.0 || lo >= 245,
            "{size}px：每一横都有满的一行 {h:?}"
        );
        unhinted_soft += strokes(TextHinting::None, size)
            .iter()
            .filter(|&&v| v < 240)
            .count();
    }
    assert!(
        unhinted_soft > 0,
        "不对齐时总有横笔落在两行之间（不然这个测试量不出对齐的作用）"
    );
}

/// 网格对齐只动竖直方向：字形的横向位置、宽度与不对齐时一样（字距、横向 1/4 像素的定位都照旧）
#[test]
fn light_hinting_leaves_horizontal_metrics_alone() {
    let ts = Typesetter::new(FontSources::default());
    let text = "Hmoxg@ 汉字永";
    let run = crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
    let line = ts.line_shape(text, Px(13.0), &[run]);
    let mut checked = 0;
    for (font, glyphs) in &face_runs(&line) {
        if ts.state.lock().fonts[font.0].emoji {
            continue;
        }
        for g in glyphs {
            for variant in 0..SUBPIXEL_STEPS {
                let ink = |hinting: TextHinting| {
                    let mut st = ts.state.lock();
                    st.hinting = hinting;
                    st.outlines = OutlineCache::default();
                    drop(st);
                    let p = GlyphKey {
                        font: *font,
                        glyph: g.glyph,
                        size_bits: 13.0f32.to_bits(),
                        sub_x: variant,
                        sub_y: 0,
                    };
                    let m = ts.rasterize(&p)?;
                    let w = m.width as usize;
                    let (mut sum, mut moment) = (0.0f64, 0.0f64);
                    for (k, &a) in m.data.iter().enumerate() {
                        sum += f64::from(a);
                        moment += f64::from(a) * ((k % w) as f64 + 0.5 + f64::from(m.left));
                    }
                    Some((m.left, m.width, moment / sum.max(1.0)))
                };
                let (Some(a), Some(b)) = (ink(TextHinting::None), ink(TextHinting::Light)) else {
                    continue;
                };
                assert_eq!(
                    (a.0, a.1),
                    (b.0, b.1),
                    "字形 {} 亚像素 {variant}：墨迹的左右边界不变",
                    g.glyph.0
                );
                assert!(
                    (a.2 - b.2).abs() < 0.15,
                    "字形 {} 亚像素 {variant}：横向重心 {} → {}",
                    g.glyph.0,
                    a.2,
                    b.2
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 20, "{checked}");
}

/// 按字体分开的连续字形（测试里逐段看）
fn face_runs(l: &LineShape) -> Vec<(FontId, Vec<Stamp>)> {
    let mut out: Vec<(FontId, Vec<Stamp>)> = Vec::new();
    for g in &l.stamps {
        let f = l.font_of(g);
        match out.last_mut() {
            Some(r) if r.0 == f => r.1.push(*g),
            _ => out.push((f, vec![*g])),
        }
    }
    out
}

/// 思源黑体“限”：阝与艮的顶横在字体里是两条只差 3 个单位的横笔，字体自带的提示各自取整，
/// 12–12.5px 时阝的顶横比艮高一行。Outline::even_rows 把它们拉回同一行
#[test]
fn hinting_keeps_left_and_right_tops_of_xian_on_one_row() {
    let read = |p: &str| {
        std::fs::read(p)
            .ok()
            .map(|d| Arc::new(d) as Arc<dyn AsRef<[u8]> + Send + Sync>)
    };
    let Some(cjk) = read("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc") else {
        return;
    };
    let ts = Typesetter::new(FontSources {
        data: vec![cjk],
        ui_candidates: vec!["Noto Sans CJK SC".into()],
        ..Default::default()
    });
    let run = crate::font::RunStyle::new(3, crate::font::Typeface::ui(), Hsl::default());
    let line = ts.line_shape("限", Px(14.0), &[run]);
    let (font_id, glyph_id) = (line.font_of(&line.stamps[0]), line.stamps[0].glyph);
    let mut bad = Vec::new();
    for q in 36..=99 {
        let size = q as f32 * 0.25;
        let p = GlyphKey {
            font: font_id,
            glyph: glyph_id,
            size_bits: size.to_bits(),
            sub_x: 0,
            sub_y: 0,
        };
        let m = ts.rasterize(&p).unwrap();
        let w = m.width as usize;
        // 左边五分之二（阝）与其余（艮）的上缘：最上面有墨的行，减去那一行的覆盖率
        let top = |a: usize, b: usize| {
            let rows: Vec<u8> = m
                .data
                .chunks(w)
                .map(|r| r[a..b].iter().copied().max().unwrap_or(0))
                .collect();
            let k = rows.iter().position(|&v| v > 8).unwrap();
            k as f32 + 1.0 - f32::from(rows[k]) / 255.0
        };
        if (top(0, w * 2 / 5) - top(w * 2 / 5, w)).abs() > 0.25 {
            bad.push(size);
        }
    }
    assert!(bad.is_empty(), "阝与艮的顶横不在同一行：{bad:?}");
}

/// 对齐前几乎同高的点，对齐后错开的（整行，或一个在网格线上、差出 1/4 像素以上）大都拉回来了（常用字、10–24px）
#[test]
fn hinting_keeps_equal_heights_equal() {
    use cosmic_text::skrifa::instance::Size as FontSize;
    use cosmic_text::skrifa::outline::DrawSettings;
    use cosmic_text::skrifa::{FontRef, MetadataProvider};
    let read = |p: &str| {
        std::fs::read(p)
            .ok()
            .map(|d| Arc::new(d) as Arc<dyn AsRef<[u8]> + Send + Sync>)
    };
    let Some(cjk) = read("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc") else {
        return;
    };
    let ts = Typesetter::new(FontSources {
        data: vec![cjk],
        ui_candidates: vec!["Noto Sans CJK SC".into()],
        ..Default::default()
    });
    let text = "限阴阳院除陈都部那邮的一是不了人我在有他这中大来上个国到说们为子和你地出道也时年得就那要下以生会自着去之过家学对可她里后小么心多天而能好都然没日于起还发成事只作当想看文无开手十用主行方又如前所本见经头面公同三已老从动两长知民样现分将外但身些与高意进把法此实回二理美点月明其种声全工己话儿者向情部正名定女问力机给等几很业最间新什打便位因重被走电四第门相次东政海口使教西再平真听世气信北少关并内加化由却代军产入先山五太水万市眼体别处总才场师书比住员九笑性通目华报立马命张活难神数件安表原车白应路期叫死常提感金何更反合放做系计或司利受光王果亲界及今京务制解各任至清物台象记边共风战干接它许八特觉望直服毛林题建南度统色字请交爱让认算论百吃义科怎元社术结六功指思非流每青管夫连远资队跟带花快条院变联言权往展该领传近留红治决周保达办运武半候七必城父强步完革深区即求品士转量空甚众技轻程告江语英基派满式李息写呢识极令黄德收脸钱党倒未持取设始版双历越史商千片容研像找友孩站广改议形委早房音火际则首单据导影失拿网香似斯专石若兵弟谁校读志飞观争究包组造落视济喜离虽坏兴切米母装需排设限制帧率";
    let run = crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
    let line = ts.line_shape(text, Px(14.0), &[run]);
    let (mut fixed, mut unmatched, mut total) = (0, 0, 0);
    let (mut before, mut after) = ((0, 0), (0, 0));
    for s in &line.stamps {
        let font = line.font_of(s);
        for q in 20..=48 {
            let size = q as f32 * 0.5;
            let mut st = ts.state.lock();
            let (data, index, location) = {
                let info = &st.fonts[font.0];
                (
                    info.font.clone().unwrap(),
                    info.index,
                    info.location.clone(),
                )
            };
            let face = FontRef::from_index(data.data(), index).unwrap();
            let outlines = face.outline_glyphs();
            let glyph = outlines
                .get(cosmic_text::skrifa::GlyphId::new(s.glyph.0))
                .unwrap();
            let mut plain = crate::glyph_raster::Outline::default();
            glyph
                .draw(
                    DrawSettings::unhinted(FontSize::new(size), &location),
                    &mut plain,
                )
                .unwrap();
            let raw = {
                let h = st.hinters.get(font, &location, &outlines, size).unwrap();
                let mut o = crate::glyph_raster::Outline::default();
                glyph.draw(DrawSettings::hinted(h, false), &mut o).unwrap();
                o.ys()
            };
            let mut hinted = crate::glyph_raster::Outline::default();
            st.draw_outline(font, s.glyph.0, size, &mut hinted).unwrap();
            drop(st);
            let (Some(u), h) = (hinted.matched_ys(&plain), hinted.ys()) else {
                unmatched += 1;
                continue;
            };
            total += 1;
            fixed += usize::from(h != raw);
            let eps = 0.005 * size;
            let on_grid = |y: f32| (y - y.round()).abs() < 1.0 / 64.0;
            // 对齐前差不到半个 EVEN_EM 的两点，对齐后差出大半行（整行），或差出 1/4 像素而其中一个在网格线上（半行）
            let count = |h: &[f32]| {
                let (mut full, mut half) = (0, 0);
                for i in 0..u.len() {
                    for j in i + 1..u.len() {
                        let apart = (h[i] - h[j]).abs();
                        if (u[i] - u[j]).abs() < eps * 0.5 {
                            full += usize::from(apart > 0.75);
                            half += usize::from(
                                apart > 0.25 && apart <= 0.75 && (on_grid(h[i]) || on_grid(h[j])),
                            );
                        }
                    }
                }
                (full, half)
            };
            let (b, a) = (count(&raw), count(&h));
            before.0 += usize::from(b.0 > 0);
            before.1 += usize::from(b.1 > 0);
            after.0 += usize::from(a.0 > 0);
            after.1 += usize::from(a.1 > 0);
        }
    }
    let report = format!(
        "{total} 个（字形, 字号），拉回 {fixed} 个；有整行错开的 {} → {}，有半行错开的 {} → {}",
        before.0, after.0, before.1, after.1
    );
    assert!(unmatched == 0, "对齐前后的点对不上：{unmatched} 个");
    // 量的：整行 45 → 15、半行 516 → 56。剩下的是拉回会让别的点上下颠倒、整个不改的
    assert!(
        before.0 > 0 && before.1 > 0,
        "字体自带的提示没有错开的（这个测试量不出 even_rows 的作用）：{report}"
    );
    assert!(
        after.0 * 2 <= before.0 && after.1 * 5 <= before.1,
        "{report}"
    );
}

/// 量：页面缩放途中的字比“此刻字号下的理想字”差多少（只在设了 SILKY_ZOOM_SHARPNESS 时跑）。理想字是按此刻字号取轮廓、
/// 放在此刻不取整的位置上精确栅格化。对照三种：梯子（GlyphZoom::Ladder：档上的位图按 sample_moving 的三次插值缩放着取样），
/// 档距 ∞ 同字号、只按小数位置三次插值：滚动时平移的那一种，静止轮廓放大。
/// 逐像素精确覆盖率，这里用自己的栅格化器模拟），精确档（GlyphZoom::Fine），GPU 轮廓的上限（微调照此刻字号做、只是不求并集：着色器里带符号的面积直接相加）。误差是平均绝对差（0–255，只算有墨的像素），锐度是梯度平方和与理想字之比（< 1 发虚）
#[test]
fn zoom_sharpness() {
    use cosmic_text::skrifa::outline::OutlinePen;
    if std::env::var_os("SILKY_ZOOM_SHARPNESS").is_none() {
        return;
    }
    struct Scaled<'a>(&'a mut crate::glyph_raster::OutlineBuilder, f32);
    impl OutlinePen for Scaled<'_> {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.move_to(x * self.1, y * self.1)
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.line_to(x * self.1, y * self.1)
        }
        fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
            self.0
                .quad_to(a * self.1, b * self.1, x * self.1, y * self.1)
        }
        fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
            self.0.curve_to(
                a * self.1,
                b * self.1,
                c * self.1,
                d * self.1,
                x * self.1,
                y * self.1,
            )
        }
        fn close(&mut self) {
            self.0.close()
        }
    }
    let ts = Typesetter::new(FontSources::default());
    // 字形 (字体, 字形号)
    let glyphs_of = |text: &str| -> Vec<(FontId, u32)> {
        let run =
            crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
        let line = ts.line_shape(text, Px(16.0), &[run]);
        let mut v: Vec<(FontId, u32)> = line
            .stamps
            .iter()
            .map(|g| (line.font_of(g), g.glyph.0))
            .filter(|(f, _)| !ts.state.lock().fonts[f.0].emoji)
            .collect();
        v.sort_by_key(|(f, g)| (f.0, *g));
        v.dedup();
        v
    };
    // 轮廓（字号 size，按 k 放大）放在 (dx, dy) 精确栅格化
    let raster_as = |f: FontId,
                     g: u32,
                     size: f32,
                     k: f32,
                     dx: f32,
                     dy: f32,
                     union: Option<bool>|
     -> Option<crate::glyph_raster::Mask> {
        let mut st = ts.state.lock();
        let mut b = crate::glyph_raster::OutlineBuilder::new(dx, dy);
        st.draw_outline(f, g, size, &mut Scaled(&mut b, k))?;
        b.rasterize_as(union.or(st.fonts[f.0].variable.then_some(true)))
    };
    let raster = |f: FontId, g: u32, size: f32, k: f32, dx: f32, dy: f32| {
        raster_as(f, g, size, k, dx, dy, None)
    };
    // 屏幕上的 y 朝下的像素 (x, y) 的覆盖率
    let at = |m: &crate::glyph_raster::Mask, x: i32, y: i32| -> f32 {
        let (c, r) = (x - m.left, y + m.top);
        if c < 0 || r < 0 || c >= m.width as i32 || r >= m.height as i32 {
            0.0
        } else {
            f32::from(m.data[(r as u32 * m.width + c as u32) as usize])
        }
    };
    let cr = |f: f32| {
        let (f2, f3) = (f * f, f * f * f);
        [
            0.5 * (-f3 + 2.0 * f2 - f),
            0.5 * (3.0 * f3 - 5.0 * f2 + 2.0),
            0.5 * (-3.0 * f3 + 4.0 * f2 + f),
            0.5 * (f3 - f2),
        ]
    };
    // 档上的位图（原点在 0，纹素 = 设备像素 / k）放到原点 (dx, dy)，按 sample_moving 取样屏幕像素 (x, y)
    let sample = |m: &crate::glyph_raster::Mask, k: f32, dx: f32, dy: f32, x: i32, y: i32| -> f32 {
        let qx = (x as f32 + 0.5 - dx) / k - m.left as f32 - 0.5;
        let qy = (y as f32 + 0.5 - dy) / k + m.top as f32 - 0.5;
        let (ix, iy) = (qx.floor(), qy.floor());
        let (wx, wy) = (cr(qx - ix), cr(qy - iy));
        let texel = |c: i32, r: i32| {
            if c < 0 || r < 0 || c >= m.width as i32 || r >= m.height as i32 {
                0.0
            } else {
                f32::from(m.data[(r as u32 * m.width + c as u32) as usize])
            }
        };
        let mut sum = 0.0;
        for j in 0..4 {
            for i in 0..4 {
                sum += wy[j] * wx[i] * texel(ix as i32 + i as i32 - 1, iy as i32 + j as i32 - 1);
            }
        }
        sum.clamp(0.0, 255.0)
    };
    // 累计 (误差和, 像素数, 候选梯度², 理想梯度²)
    let compare =
        |ideal: &crate::glyph_raster::Mask, got: &dyn Fn(i32, i32) -> f32, acc: &mut [f64; 4]| {
            let (x0, y0) = (ideal.left - 3, -ideal.top - 3);
            let (x1, y1) = (
                ideal.left + ideal.width as i32 + 3,
                -ideal.top + ideal.height as i32 + 3,
            );
            for y in y0..y1 {
                for x in x0..x1 {
                    let (e, c) = (at(ideal, x, y), got(x, y));
                    if e > 0.0 || c > 0.0 {
                        acc[0] += f64::from((e - c).abs());
                        acc[1] += 1.0;
                    }
                    let (ex, ey) = (at(ideal, x + 1, y) - e, at(ideal, x, y + 1) - e);
                    let (cx, cy) = (got(x + 1, y) - c, got(x, y + 1) - c);
                    acc[2] += f64::from(cx * cx + cy * cy);
                    acc[3] += f64::from(ex * ex + ey * ey);
                }
            }
        };
    let report = |acc: &[f64; 4]| {
        format!(
            "误差 {:5.2}  锐度 {:.3}",
            acc[0] / acc[1].max(1.0),
            acc[2] / acc[3].max(1.0)
        )
    };
    let frac = |n: u32| ((n.wrapping_mul(2654435761) >> 8) % 1000) as f32 / 1000.0;
    for (label, text) in [
        (
            "拉丁",
            "The borrow checker enforces these rules at compile time, so no garbage collector is needed. Rag4ex@",
        ),
        (
            "汉字",
            "所有权规定每个值只有一个拥有者，离开作用域时被释放；借用让别处暂时用它而不拿走。三限编辑器鬱",
        ),
    ] {
        let glyphs = glyphs_of(text);
        for (s0, sizes) in [
            (16.0f32, [17.0f32, 20.0, 24.0, 32.0]),
            (44.0, [47.0, 55.0, 66.0, 88.0]),
        ] {
            for s in sizes {
                let mut acc: [[f64; 4]; 6] = [[0.0; 4]; 6];
                // GPU 上限与精确不同的字形数、最大的像素差
                let (mut off, mut worst, mut total) = (0usize, 0.0f32, 0usize);
                for (n, &(f, g)) in glyphs.iter().enumerate() {
                    for t in 0..8u32 {
                        let (dx, dy) = (
                            frac(n as u32 * 31 + t * 7 + 1),
                            frac(n as u32 * 17 + t * 13 + 5),
                        );
                        let Some(ideal) = raster(f, g, s, 1.0, dx, dy) else {
                            continue;
                        };
                        // 梯子：档在此刻之上 −1/4 … 3/4 档里均匀取（同 GlyphZoom::rung）
                        for (slot, steps) in [(0usize, 24.0f32), (1, 4.0)] {
                            let u = -0.25 + (t as f32 + 0.5) / 8.0;
                            let sr = s * (u / steps).exp2();
                            let Some(m) = raster(f, g, sr, 1.0, 0.0, 0.0) else {
                                continue;
                            };
                            compare(
                                &ideal,
                                &|x, y| sample(&m, s / sr, dx, dy, x, y),
                                &mut acc[slot],
                            );
                        }
                        if let Some(m) = raster(f, g, s, 1.0, 0.0, 0.0) {
                            compare(&ideal, &|x, y| sample(&m, 1.0, dx, dy, x, y), &mut acc[2]);
                        }
                        if let Some(m) = raster(f, g, s0, s / s0, dx, dy) {
                            compare(&ideal, &|x, y| at(&m, x, y), &mut acc[3]);
                        }
                        // 精确档（GlyphZoom::Fine）：键按 1/FINE_STEPS 取整位置，块原样摆在取整后的原点
                        let (key, fx, fy) = fine_glyph(f, GlyphId(g), s.to_bits(), dx, dy);
                        if let Some(m) = ts.rasterize(&key) {
                            let (ix, iy) = (fx as i32, fy as i32);
                            let px = |x: i32, y: i32| {
                                let (c, r) = (x - ix - m.left, y - iy + m.top);
                                if c < 0 || r < 0 || c >= m.width as i32 || r >= m.height as i32 {
                                    0.0
                                } else {
                                    f32::from(m.data[(r as u32 * m.width + c as u32) as usize])
                                }
                            };
                            compare(&ideal, &px, &mut acc[5]);
                        }
                        if let Some(m) = raster_as(f, g, s, 1.0, dx, dy, Some(false)) {
                            compare(&ideal, &|x, y| at(&m, x, y), &mut acc[4]);
                            let d = (ideal.left - 3..ideal.left + ideal.width as i32 + 3)
                                .flat_map(|x| {
                                    (-ideal.top - 3..-ideal.top + ideal.height as i32 + 3)
                                        .map(move |y| (x, y))
                                })
                                .map(|(x, y)| (at(&ideal, x, y) - at(&m, x, y)).abs())
                                .fold(0.0f32, f32::max);
                            off += usize::from(d > 0.0);
                            worst = worst.max(d);
                            total += 1;
                        }
                    }
                }
                println!(
                    "{label} 起手 {s0} → 此刻 {s}：激进 {} | 平衡 {} | 只平移 {} | 静止轮廓放大 {} | GPU 上限 {}（{off}/{total} 个不同，最大差 {worst}）| 精确档 {}",
                    report(&acc[0]),
                    report(&acc[1]),
                    report(&acc[2]),
                    report(&acc[3]),
                    report(&acc[4]),
                    report(&acc[5])
                );
            }
        }
    }
}

/// 精确档的键（fine_glyph）：取整后的原点加上键里的零头就是原来的位置（差不到 1/128 像素），
/// 栅格化出来与把轮廓直接挪到那个零头上栅格化逐字节相同
#[test]
fn fine_keys_rasterize_at_their_offset() {
    let ts = Typesetter::new(FontSources::default());
    let text = "Rag4ex@ 汉字的一是";
    let run = crate::font::RunStyle::new(text.len(), crate::font::Typeface::ui(), Hsl::default());
    let line = ts.line_shape(text, Px(15.0), &[run]);
    let mut checked = 0;
    for (font, glyphs) in &face_runs(&line) {
        if ts.state.lock().fonts[font.0].emoji {
            continue;
        }
        for g in glyphs {
            for (k, size) in [13.7f32, 21.25, 52.9].into_iter().enumerate() {
                let (x, y) = (
                    37.0 + 0.173 * (k as f32 + 1.0) + g.glyph.0 as f32 * 0.011,
                    12.0 + 0.61 * k as f32 + g.glyph.0 as f32 * 0.007,
                );
                let (p, fx, fy) = fine_glyph(*font, g.glyph, size.to_bits(), x, y);
                let step = 1.0 / f32::from(FINE_STEPS);
                let (dx, dy) = (f32::from(p.sub_x) * step, f32::from(p.sub_y & !FINE) * step);
                assert!(
                    p.sub_y & FINE != 0 && fx.fract() == 0.0 && fy.fract() == 0.0,
                    "{p:?} {fx} {fy}"
                );
                assert!(
                    (fx + dx - x).abs() <= 0.5 * step + 1e-4
                        && (fy + dy - y).abs() <= 0.5 * step + 1e-4,
                    "{x} {y} → {fx}+{dx} {fy}+{dy}"
                );
                let fresh = {
                    let mut st = ts.state.lock();
                    let mut pen = crate::glyph_raster::OutlineBuilder::new(dx, dy);
                    st.draw_outline(*font, g.glyph.0, size, &mut pen)
                        .and_then(|_| pen.rasterize(st.fonts[font.0].variable))
                        .map(|m| (m.left, m.top, m.width, m.height, m.data))
                };
                let got = ts
                    .rasterize(&p)
                    .map(|m| (m.left, m.top, m.width, m.height, m.data));
                assert!(
                    got == fresh,
                    "字形 {} 字号 {size} 零头 ({dx}, {dy})",
                    g.glyph.0
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 20, "{checked}");
}

/// 思源黑体 Medium“项”，12–13px：工 的顶横被字体的提示压到 0.23 像素粗，看着像缺了一笔。Outline::keep_stems 按对齐前的粗细撑回来
#[test]
fn hinting_keeps_the_top_stroke_of_xiang() {
    let read = |p: &str| {
        std::fs::read(p)
            .ok()
            .map(|d| Arc::new(d) as Arc<dyn AsRef<[u8]> + Send + Sync>)
    };
    let Some(cjk) = read("/usr/share/fonts/noto-cjk/NotoSansCJK-Medium.ttc") else {
        return;
    };
    let ts = Typesetter::new(FontSources {
        data: vec![cjk],
        ui_candidates: vec!["Noto Sans CJK SC".into()],
        ..Default::default()
    });
    let run = crate::font::RunStyle::new(3, crate::font::Typeface::ui(), Hsl::default());
    let line = ts.line_shape("项", Px(14.0), &[run]);
    let (font_id, glyph_id) = (line.font_of(&line.stamps[0]), line.stamps[0].glyph);
    let mut bad = Vec::new();
    for q in 47..=53 {
        let size = q as f32 * 0.25;
        for sub_y in 0..SUBPIXEL_STEPS {
            let p = GlyphKey {
                font: font_id,
                glyph: glyph_id,
                size_bits: size.to_bits(),
                sub_x: 0,
                sub_y,
            };
            let m = ts.rasterize(&p).unwrap();
            let w = m.width as usize;
            // 左边五分之二（工）上面三分之一里，竖着加起来有 0.7 像素以上墨的列至少三列（只有竖笔那一列的话顶横就是压扁了）。
            // 按列加：竖直相位把一条不在网格线上的横笔分到两行，各行都不实
            let left = w * 2 / 5;
            let rows = &m.data[..m.height as usize / 3 * w];
            let strong = (0..left)
                .filter(|&x| rows.chunks(w).map(|r| u32::from(r[x])).sum::<u32>() >= 255 * 7 / 10)
                .count()
                >= 3;
            if !strong {
                bad.push((size, sub_y));
            }
        }
    }
    assert!(bad.is_empty(), "工 的顶横压扁了：{bad:?}");
}
