//! 重新分行时字滑到新的位置（见 Laid::glide_from）

use crate::text::{Face, Laid};
use crate::*;

use super::stage::{typesetter, Fake};

fn laid(text: &str, width: f32) -> Laid {
    let run = RunStyle { len: text.len(), font: Typeface::ui(), color: Hsl::default(), deco: Default::default() };
    let lines = typesetter().paragraphs(text.to_owned().into(), Px(14.0), &[run], Fold::width(Some(Px(width))));
    let h = lines.iter().map(|l| l.rows.len().max(1)).sum::<usize>() as f32 * 20.0;
    Laid::of(&lines, Size::new(width, h))
}

/// (位置, 不透明度)：按图元的顺序
fn drawn(l: &Laid, g: &mut Fake, now: Option<f64>, width: f32) -> Vec<([f32; 2], u8)> {
    if let Some(now) = now {
        l.glide_at(now);
    }
    let face = Face { size: 14.0, lh: 20.0, align: TextAlign::Left };
    let run = l.run(g, 1.0, false, GlyphZoom::Exact, face, &[], width);
    run.insts.iter().enumerate().map(|(n, k)| ([k.rect[0], k.rect[1]], run.fades.get(n).copied().unwrap_or(u8::MAX))).collect()
}

/// 换了宽度：开始那一刻画得与旧的折法一模一样（换了行的只画原来那一份），滑完与新的折法一模一样；
/// 途中换了行的字两份都在、各自半透明，没换行的照常不透明
#[test]
fn rewrapped_glyphs_glide_from_their_old_lines() {
    let text = "The borrow checker enforces these rules at compile time, and the words after it follow along.";
    let (w0, w1) = (180.0, 260.0);
    let (old, new) = (laid(text, w0), laid(text, w1));
    assert_ne!(old.lines[0].rows.len(), new.lines[0].rows.len(), "两个宽度要折成不同的行数");
    let mut g = Fake::default();
    let (was, will) = (drawn(&old, &mut g, None, w0), drawn(&new, &mut g, None, w1));
    let face = Face { size: 14.0, lh: 20.0, align: TextAlign::Left };
    let t0 = 10.0;
    new.glide_from(&old, face, (w0, w1), t0);
    assert!(new.gliding(), "折法变了要滑");
    assert_eq!(drawn(&new, &mut g, Some(t0), w1), was, "开始那一刻就是旧的样子");
    let mid = drawn(&new, &mut g, Some(t0 + f64::from(fx::GLIDE) * 0.3), w1);
    assert!(mid.len() > will.len() && mid.iter().any(|(_, a)| *a < u8::MAX), "途中换了行的字画两份、淡入淡出：{} 份", mid.len());
    assert_eq!(drawn(&new, &mut g, Some(t0 + f64::from(fx::GLIDE)), w1), will, "滑完就是新的样子");
    assert!(!new.gliding(), "滑完就停");
}

/// 宽度只差一点零头、折法没变：正在滑的接着滑，不从头再来
#[test]
fn same_wrap_keeps_the_running_glide() {
    let text = "The borrow checker enforces these rules at compile time, and the words after it follow along.";
    let face = Face { size: 14.0, lh: 20.0, align: TextAlign::Left };
    let (a, b, c) = (laid(text, 180.0), laid(text, 260.0), laid(text, 260.004));
    b.glide_from(&a, face, (180.0, 260.0), 10.0);
    let mut g = Fake::default();
    let t = 10.0 + f64::from(fx::GLIDE) * 0.5;
    let before = drawn(&b, &mut g, Some(t), 260.0);
    c.glide_from(&b, face, (260.0, 260.004), t);
    assert_eq!(drawn(&c, &mut g, Some(t), 260.004), before, "接着滑：画出来与换之前一样");
}
