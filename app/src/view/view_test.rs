//! 对话页的测试：停止回复、附件等。

use std::time::Instant;

use crate::data::store::Attachment;
use crate::text::message::{Message, Role};

use super::*;
use crate::data::store::AttachKind;
use std::time::Duration;

/// 停止回复（Esc、停止按钮、发新消息打断、退出前收尾）收下已到的部分：与自然结束（end_reply 的
    /// mark_done）一样让尾部与积压未入场的字按帧淡出，而不是一步闪满全长（end_reply 注释里的“收尾爆闪”）。
    /// 停止路径都走 Message::halt（cancel_stream、send、stop_turn），不直接 finalize
    #[test]
    fn a_stopped_reply_drains_its_backlog_gradually() {
        let t0 = Instant::now();
        let mut m = Message::streaming(1, Role::Assistant);
        // 一口气到 120 字：刚入场几个字，上百个字还积压着没入场
        m.push(&"好".repeat(120), t0);
        let mut t = t0;
        for _ in 0..3 {
            t += Duration::from_millis(16);
            m.advance(0.016, t);
        }
        assert!(m.shown < 60.0, "还有积压没入场：{}", m.shown);

        m.halt(t);
        assert!(!m.finalized, "停止不当场定稿：尾部按帧淡出");

        let (mut prev, mut max_step) = (m.shown, 0.0f32);
        for _ in 0..90 {
            t += Duration::from_millis(16);
            m.advance(0.016, t);
            if !m.finalized {
                max_step = max_step.max(m.shown - prev);
            }
            prev = m.shown;
            if m.finalized {
                break;
            }
        }
        assert!(m.finalized, "退完自动定稿");
        assert!(max_step < 16.0, "每帧的入场量有界（一步闪满 120 字才是缺陷）：{max_step}");
    }

    /// 停止回复、发新消息打断（cancel_stream / send 的 prune_empty）不误删只有生成的图、没有正文的回复：
    /// 生成的图片、视频也算内容（见 usable / has_media；自然结束的 end_reply 同样保留这种消息）。
    /// 原实现只看 text.is_empty()，曾把有图无文的回复连同图一起清掉
    #[test]
    fn a_media_only_reply_is_not_an_empty_shell() {
        let mut m = Message::completed(1, Role::Assistant, "");
        m.attachments.push(Attachment {
            name: "生成的图片.png".into(),
            path: "/tmp/gen-1-1.png".into(),
            mime: "image/png".into(),
            kind: AttachKind::Image,
            gen: "一只猫".into(),
            ..Attachment::default()
        });
        assert!(m.text.is_empty() && m.has_media());
        assert!(!empty_shell(&m), "生成的图算内容：停止回复不当空消息清掉");
        assert!(empty_shell(&Message::streaming(2, Role::Assistant)), "真的空消息才清");
    }
