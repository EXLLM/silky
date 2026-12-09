//! 接入后端的测试：上下文的裁剪、折叠与合并。

use std::borrow::Cow;

use serde_json::{json, Value};
use stream_pipe::client::Wire;
use stream_pipe::dialect::Dialect;

use crate::ai::native::{self, Vendor};
use crate::ai::preset::{Layout, PromptMsg};
use crate::data::store::{ApiKind, AttachKind, Attachment, NativeMedia, PresetRole, Protocol, Settings, ToolMode};
use crate::text::message::Role;

use super::*;

#[test]
    fn context_trim_keeps_tail_and_starts_with_user() {
        let big = "x".repeat((256 * 1024) / 2 + 1);
        let h = vec![
            CtxMsg::new(Role::User, big.clone()),
            CtxMsg::new(Role::Assistant, big.clone()),
            CtxMsg::new(Role::User, "q".to_string()),
        ];
        let (task, t) = trim_context(&h, 256 * 1024);
        assert!(task.is_none(), "留下的里面就有对方的话");
        assert_eq!(t.len(), 1, "超限时丢掉旧消息，且不以 assistant 开头");
        assert_eq!(t[0].text, "q");
        let small = vec![CtxMsg::new(Role::User, "a".to_string()), CtxMsg::new(Role::Assistant, "b".to_string()), CtxMsg::new(Role::User, "c".to_string())];
        assert_eq!(trim_context(&small, 256 * 1024).1.len(), 3);
        assert_eq!(trim_context(&small, 1).1.len(), 1, "预算再小也留最后一条");
        assert_eq!(trim_context(&small, 2).1.len(), 1, "预算只够一条时仍从用户消息开始");
        assert_eq!(trim_context(&small, 3).1.len(), 3, "非默认预算生效");
    }

    #[test]
    fn old_tool_results_fold_and_the_task_stays() {
        let note = |i: usize| CtxMsg::new(Role::User, format!("[系统通知] 本地工具 read 的结果：\n{i}{}", "x".repeat(30 * 1024)));
        let call = || CtxMsg::new(Role::Assistant, "<a>read {}</a>".to_owned());
        let mut h = vec![CtxMsg::new(Role::User, "把 README 改短".to_owned())];
        let max = 256 * 1024;
        let mut prefixes = Vec::new();
        for i in 0..40 {
            h.push(call());
            h.push(note(i));
            let f = fold_context(&h, max);
            let (task, t) = trim_context(&f, max);
            let sent: Vec<&CtxMsg> = task.into_iter().chain(t).collect();
            assert!(sent.iter().map(|m| m.text.len()).sum::<usize>() <= max + 1024, "第 {i} 次装得下");
            assert_eq!(sent[0].text, "把 README 改短", "对方交代的事一直在");
            assert!(sent.last().unwrap().text.len() > 30 * 1024, "最新的结果不折");
            prefixes.push(sent.iter().take(4).map(|m| m.text.clone()).collect::<Vec<_>>());
        }
        // 开头那几条只在跨过一档时才变：40 次请求里变的次数远少于 40
        let changes = prefixes.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(changes <= 10, "开头变了 {changes} 次");
        let folded_one = fold_context(&h, max);
        assert!(folded_one[2].text.starts_with("[系统通知] 本地工具 read 的结果：") && folded_one[2].text.contains("已省略"), "{}", folded_one[2].text);
        let small = vec![CtxMsg::new(Role::User, "a".into()), note(0)];
        assert!(matches!(fold_context(&small, max), Cow::Borrowed(_)), "装得下时原样发");
    }

    #[test]
    fn sub_agent_context_folds_too() {
        let mut msgs = vec![json!({"role": "system", "content": "提示词"}), json!({"role": "user", "content": "[系统通知] 任务本身也不折"})];
        for _ in 0..20 {
            msgs.push(json!({"role": "assistant", "content": "<a>read {}</a>"}));
            msgs.push(json!({"role": "user", "content": format!("[系统通知] 结果\n{}", "x".repeat(20_000))}));
        }
        let (out, full) = fold_values(&msgs, 100_000);
        assert!(!full);
        assert_eq!(out[1], msgs[1]);
        assert_eq!(out.last(), msgs.last());
        assert!(out.iter().map(|m| m["content"].as_str().unwrap().len()).sum::<usize>() <= 100_000);
        let (_, full) = fold_values(&msgs[..4], 10);
        assert!(full, "折完还装不下要说出来");
    }

    #[test]
    fn sub_agent_tool_results_fold_and_keep_their_call_id() {
        let result = |s: &str| format!("[系统通知] 本地工具 read 的结果：\n{s}{}", "x".repeat(20_000));
        let call = |id: &str| json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": id, "type": "function", "function": { "name": "read", "arguments": "{}" } }] });
        let msgs = vec![
            json!({ "role": "system", "content": "提示词" }),
            json!({ "role": "user", "content": "任务" }),
            call("c1"),
            json!({ "role": "tool", "tool_call_id": "c1", "name": "read", "content": result("a") }),
            call("c2"),
            json!({ "role": "tool", "tool_call_id": "c2", "name": "read", "content": result("b") }),
            json!({ "role": "user", "content": "[系统通知] 最近的一条" }),
        ];
        let (out, full) = fold_values(&msgs, 30_000);
        assert!(!full);
        // 较早的 tool 结果折成一行，角色、调用 id、函数名都留着
        assert_eq!((out[3]["role"].as_str(), out[3]["tool_call_id"].as_str(), out[3]["name"].as_str()), (Some("tool"), Some("c1"), Some("read")));
        assert!(out[3]["content"].as_str().unwrap().contains("已省略"), "{}", out[3]["content"]);
        // 最近两条不折；调用本身原样
        assert_eq!(out[5], msgs[5]);
        assert_eq!(out[2], msgs[2]);
    }

    #[test]
    fn endpoint_native_follows_tool_mode() {
        let ep = |url: &str, tool_mode| Endpoint { url: url.into(), key: String::new(), model: "m".into(), protocol: Protocol::H1, kind: ApiKind::Auto, tool_mode };
        assert!(ep("https://api.deepseek.com", ToolMode::Auto).native(), "认得的服务商自动用原生");
        assert!(!ep("http://127.0.0.1:11434/v1", ToolMode::Auto).native(), "本机模型自动用标记");
        assert!(ep("http://127.0.0.1:11434/v1", ToolMode::Native).native(), "指定原生就用原生");
        assert!(ep("https://example.com/v1", ToolMode::Native).native());
        assert!(!ep("https://api.deepseek.com", ToolMode::Markup).native(), "指定标记就用标记");
    }

    #[test]
    fn runs_of_one_role_become_one_message() {
        let h = |v: &[(Role, &str)]| v.iter().map(|(r, t)| CtxMsg::new(*r, t.to_string())).collect::<Vec<_>>();
        let msgs = h(&[(Role::User, "问"), (Role::Assistant, "一"), (Role::Assistant, "二"), (Role::User, "[系统通知] 等满了"), (Role::User, "又问")]);
        let got = merge_runs((None, &msgs));
        let got: Vec<(Role, &str)> = got.iter().map(|m| (m.role, m.text.as_str())).collect();
        assert_eq!(got, [(Role::User, "问"), (Role::Assistant, "一\n二"), (Role::User, "[系统通知] 等满了\n又问")]);
        assert!(merge_runs((None, &[])).is_empty());
    }

    #[test]
    fn preset_layout_wraps_and_injects_into_history() {
        let m = |role: PresetRole, text: &str| PromptMsg { role, title: String::new(), text: text.into() };
        let layout = Layout {
            head: vec![m(PresetRole::System, "main"), m(PresetRole::User, "intro")],
            tail: vec![m(PresetRole::System, "after")],
            inject: vec![(1, 0, m(PresetRole::User, "note")), (0, 0, m(PresetRole::Assistant, "prefill"))],
        };
        let mut values = vec![
            json!({ "role": "system", "content": "search" }),
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "assistant", "content": "", "tool_calls": [] }),
            json!({ "role": "tool", "content": "result" }),
            json!({ "role": "assistant", "content": "done" }),
        ];
        place_layout(&mut values, 1, &layout);
        let got: Vec<(String, String)> = values.iter().map(|v| (v["role"].as_str().unwrap().to_owned(), v["content"].as_str().unwrap().to_owned())).collect();
        let want = [
            ("system", "search"),
            ("system", "main"),
            ("user", "intro\n\nhi"),
            ("assistant", ""),
            ("tool", "result"),
            ("user", "note"),
            ("assistant", "done\n\nprefill"),
            ("system", "after"),
        ];
        assert_eq!(got, want.map(|(a, b)| (a.to_owned(), b.to_owned())), "深度 1 越过工具结果，不插在调用与结果之间");
    }

    #[test]
    fn body_carries_params_system_and_media_parts() {
        let dir = std::env::temp_dir().join(format!("silky-body-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        std::fs::write(&path, b"\x89PNG").unwrap();
        let att = |kind, mime: &str| Attachment { name: "a".into(), path: path.to_string_lossy().into_owned(), mime: mime.into(), kind, ..Attachment::default() };
        let mut settings = Settings { model: "m".into(), ..Settings::default() };
        settings.params.values.insert("temperature".into(), "0.3".into());
        settings.params.values.insert("top_k".into(), "不是数字".into());
        settings.params.extra = r#"{"messages": [], "logit_bias": {}}"#.into();
        settings.media.native.detail = "low".into();
        let mut user = CtxMsg::new(Role::User, "看图".into());
        user.media = vec![att(AttachKind::Image, "image/png"), att(AttachKind::Audio, "audio/wav"), att(AttachKind::Video, "video/mp4")];
        user.media.push(Attachment { path: "/不存在".into(), name: "丢了.png".into(), kind: AttachKind::Image, ..Attachment::default() });
        let req = ReplyRequest { settings, history: vec![user], system: vec!["提示词".into()], layout: Layout::default(), recognize: Vec::new(), tools: Vec::new(), call_tags: Vec::new(), same_prefix: false };
        let chat = Chat { dialect: Dialect::Chat, vendor: Vendor::Other, by: String::new() };
        let v: Value = serde_json::from_slice(&reply_body(&req, Some("搜索结果"), &chat)).unwrap();
        assert_eq!(v["temperature"], 0.3);
        assert!(v.get("top_k").is_none(), "填错的参数不发");
        assert!(v.get("logit_bias").is_some(), "额外参数并入顶层");
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!((msgs[0]["content"].as_str(), msgs[1]["content"].as_str()), (Some("提示词"), Some("搜索结果")), "额外参数改不了消息");
        let parts = msgs[2]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 4);
        assert!(parts[0]["text"].as_str().unwrap().contains("附件没有发送：丢了.png"), "读不了的文件不影响发送");
        assert_eq!(parts[1]["image_url"]["detail"], "low");
        assert!(parts[1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
        assert_eq!(parts[2]["input_audio"]["format"], "wav");
        assert_eq!(parts[3]["type"], "video_url");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn note(text: &str, call: Option<&str>) -> Cow<'static, CtxMsg> {
        Cow::Owned(CtxMsg { call: call.map(str::to_owned), ..CtxMsg::new(Role::User, text.into()) })
    }

    fn record(by: &str, calls: &[(&str, &str)]) -> Cow<'static, CtxMsg> {
        let list: Vec<Value> = calls.iter().map(|(id, name)| json!({ "id": id, "type": "function", "function": { "name": name, "arguments": "{}" } })).collect();
        let rec = native::wrap_record(Dialect::Chat, by, json!({ "reasoning_content": "想", "tool_calls": list }));
        Cow::Owned(CtxMsg { native: Some(std::sync::Arc::new(rec)), ..CtxMsg::new(Role::Assistant, String::new()) })
    }

    #[test]
    fn native_history_pairs_results_with_calls() {
        let tags = vec![("<agent_start>".to_owned(), "<agent_end>".to_owned())];
        let msgs = vec![
            note("看看 a 和 b", None),
            Cow::Owned(CtxMsg::new(Role::Assistant, "先读。<agent_start>read {}<agent_end><agent_start>read {}<agent_end>".into())),
            record("chat|h|m", &[("c1", "read"), ("c2", "read")]),
            // 结果按完成的先后到来，中间夹着别的通知；c2 没有结果
            note("[系统通知] 提醒", None),
            note("[系统通知] read 的结果：A", Some("c1")),
            note("[系统通知] 别人的结果", Some("zz")),
        ];
        let out = native_history(&msgs, &tags, "chat|h|m", &NativeMedia::default());
        let roles: Vec<&str> = out.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "tool", "tool", "user"]);
        assert_eq!(out[1]["content"], "先读。", "原生调用换成的标记从正文里去掉");
        assert_eq!(out[1]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(out[1]["_reasoning"], "想");
        assert!(out[1].get("_native").is_some(), "同一个指纹原样传回");
        assert_eq!((out[2]["tool_call_id"].as_str(), out[2]["content"].as_str()), (Some("c1"), Some("[系统通知] read 的结果：A")));
        assert_eq!(out[3]["tool_call_id"], "c2");
        assert!(out[3]["content"].as_str().unwrap().contains("no result"), "没有结果的调用补一句");
        assert_eq!(out[4]["content"], "[系统通知] 提醒\n[系统通知] 别人的结果", "对不上的结果当普通通知");
        // 换了模型：不原样传回，调用照样按 id 配对
        let out = native_history(&msgs, &tags, "chat|h|other", &NativeMedia::default());
        assert!(out[1].get("_native").is_none());
        assert_eq!(out[2]["tool_call_id"], "c1");
    }

    #[test]
    fn markup_history_drops_empty_record_entries() {
        let msgs = [CtxMsg::new(Role::User, "q".into()), CtxMsg::new(Role::Assistant, "a".into()), record("x", &[]).into_owned()];
        let merged = merge_runs((None, &msgs));
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].text, "a");
    }

    #[test]
    fn target_accepts_common_urls() {
        let (t, w) = target_for("https://api.openai.com/v1", Protocol::H2).unwrap();
        assert_eq!((t.chat_path().as_str(), w), ("/v1/chat/completions", Wire::H2));
        assert_eq!(target_for("api.deepseek.com", Protocol::H1).unwrap().0.models_path(), "/v1/models");
        assert!(target_for("ftp://x", Protocol::H1).is_err());
        assert!(key_for("  ").is_err());
    }

    #[test]
    fn cleartext_falls_back_to_h1_and_h3_skips_proxy() {
        for p in Protocol::ALL {
            assert_eq!(target_for("http://127.0.0.1:11434", p).unwrap().1, Wire::H1);
        }
        assert!(is_cleartext("http://127.0.0.1:11434") && !is_cleartext("api.deepseek.com"));
        assert!(!exposes_key("http://127.0.0.1:11434") && !exposes_key("http://localhost:1234/v1"));
        assert!(!exposes_key("http://[::1]:8080") && !exposes_key("https://api.deepseek.com"));
        assert!(exposes_key("http://api.example.com") && exposes_key("http://192.168.1.5:11434"));
        assert_eq!(wire_for(Protocol::H3, true), Wire::H3);
        assert!(!Wire::H3.supports_proxy() && Wire::H2.supports_proxy());
        // HTTP/3 不读代理变量：conn_key 里不带代理，换代理设置也不会拆散同一会话
        assert!(target_for("https://example.com", Protocol::H3).unwrap().0.proxy.is_none());
    }
