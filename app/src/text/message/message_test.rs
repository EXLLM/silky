//! message.rs 的测试。

use super::*;

/// 一帧帧走到 to；字都已开始入场、每帧照常画着（底边在 bottom）
fn settle(card: &ThinkCard, from: f64, to: f64) -> ThinkFrame {
    let mut t = from;
    card.reveal.note(400.0, 400.0);
    let mut f = card.frame(false, 12.0, t);
    while t < to {
        t += 1.0 / 60.0;
        card.reveal.note(400.0, 400.0);
        f = card.frame(false, 12.0, t);
    }
    f
}

/// 收着的展开要从头重放；收到一半又展开的原路回去；字还在入场时收起，露出的高度不跳
#[test]
fn toggling_is_continuous() {
    let card = ThinkCard::new(false);
    card.content.set((100.0, 300.0));
    let f = card.frame(false, 12.0, 0.0);
    assert!(!f.rows && f.body == 0.0, "收着的不排版");
    assert!(card.toggle(1.0), "收着的展开：字从头入场");
    let f = card.frame(false, 12.0, 1.0);
    assert!(f.waving && f.rows && f.body == 0.0 && f.fold == 0.0);
    // 字一直在入场（上一帧有字、还有字没开始）：露出的高度跟着字走
    let mut t = 1.0;
    let mut body = 0.0;
    for i in 0..20 {
        card.reveal.mark_pending();
        card.reveal.note(400.0, 100.0 + 10.0 * i as f32);
        t += 1.0 / 60.0;
        let f = card.frame(false, 12.0, t);
        assert!(f.body >= body - 1e-3, "往下长，不回缩");
        body = f.body;
    }
    assert!(body > 0.0 && body < 300.0);
    // 这时收起：从此刻露出的高度收下去
    assert!(!card.toggle(t));
    let f = card.frame(false, 12.0, t);
    assert!((f.body - body).abs() < 1.0, "收起那一刻不跳：{} vs {body}", f.body);
    assert!(!f.waving);
    let f = settle(&card, t, t + 1.0);
    assert!(f.body < 0.5 && !f.rows && (f.fold - 1.0).abs() < 1e-3);

    // 展开到底，再收到一半又展开：原路回去，不重放
    let t = t + 1.0;
    assert!(card.toggle(t));
    let f = settle(&card, t, t + 2.0);
    assert!(!f.waving && (f.body - 300.0).abs() < 0.5, "展开到全高：{}", f.body);
    assert!(f.unfolded, "波停了字还按展开的配置算，放完的不再虚一次");
    let t = t + 2.0;
    assert!(!card.toggle(t));
    let mid = card.frame(false, 12.0, t + 0.08);
    assert!(mid.fold > 0.0 && mid.fold < 1.0 - REOPEN_K);
    assert!(!card.toggle(t + 0.08), "收到一半又展开不重放");
    let f = settle(&card, t + 0.08, t + 1.5);
    assert!((f.body - 300.0).abs() < 0.5 && f.fold == 0.0);
}

/// 思考过程收起让出的高度累计起来交给回复框
#[test]
fn folding_gives_height_back() {
    let card = ThinkCard::new(true);
    card.note_height(200.0);
    card.note_height(150.0);
    card.note_height(160.0);
    card.note_height(40.0);
    assert!((card.take_shrunk() - 170.0).abs() < 1e-4);
    assert_eq!(card.take_shrunk(), 0.0);
    let mut b = BoxAnim::new(300.0, 400.0, false);
    b.give_back(1000.0);
    assert_eq!(b.reach, 0.0);
}
