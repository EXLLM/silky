//! Store 的功能测试：项目、搜索、删除等。
use super::*;

fn store() -> Store {
        Store::blank(Vec::new())
    }

    fn msg(text: &str) -> StoredMsg {
        StoredMsg { role: StoredRole::User, text: text.into(), speaker: 0, heard: None, hidden: Vec::new(), timers: Vec::new(), attachments: Vec::new(), sources: Vec::new(), calls: Vec::new(), took: Default::default(), ghost: false }
    }

    fn in_project(project: u64) -> ConvMeta {
        ConvMeta { project, ..ConvMeta::default() }
    }

    #[test]
    fn search_and_delete() {
        let mut s = store();
        for (id, text) in [(1, "天气怎么样"), (2, "Rust 的生命周期"), (3, "晚饭吃什么")] {
            s.save(id, vec![msg(text)], "", ConvMeta::default());
        }
        s.save(2, vec![msg("Rust 的生命周期"), msg("再问一句")], "", ConvMeta::default());
        // 搜索：标题与内容，不分大小写
        s.set_filter("rust");
        assert_eq!(s.len(), 1);
        s.set_filter("再问");
        assert_eq!(s.len(), 1);
        assert_eq!(s.snippet(s.nth(0).unwrap()).as_deref(), Some("再问一句"));
        s.set_filter("");
        assert_eq!(s.len(), 3);
        // 删除：直接没了，不能恢复
        s.delete(3);
        assert!(s.get(3).is_none() && s.len() == 2 && s.any_title(3).is_none());
    }

    #[test]
    fn old_files_still_load() {
        let c: Conversation = serde_json::from_str(r#"{"id":1,"title":"t","created":1,"updated":2,"messages":[{"role":"user","text":"x"}]}"#).unwrap();
        assert_eq!(c.meta, ConvMeta::default());
        assert!(c.messages[0].attachments.is_empty());
        let s: Settings = serde_json::from_str(r#"{"api_key":"k"}"#).unwrap();
        assert!(s.memory.enabled && !s.summary.enabled && s.notify.enabled && s.media.native.enabled);
        assert_eq!((s.message_limit.get(), s.message_limit.max_messages), (None, 400), "旧配置：条数上限默认关着，打开后是 400");
        assert_eq!(s.message_limit.message_bytes(), 64 * 1024, "旧配置沿用默认的单条消息上限");
        assert_eq!((s.message_limit.input_bytes(), s.message_limit.context_bytes()), (16 * 1024, 256 * 1024));
        let c = Conversation { meta: ConvMeta { project: 3, character: 4, group: 0, views: Vec::new(), summary: Some(ConvSummary { text: "s".into(), covered: 2, at: 1 }), ..ConvMeta::default() }, ..c };
        let back: Conversation = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn message_limit_is_configurable_and_optional() {
        let mut limit = MessageLimitSettings::default();
        assert_eq!(limit.get(), None, "默认不限条数");
        limit.enabled = true;
        assert_eq!(limit.get(), Some(400));
        limit.max_messages = 1;
        assert_eq!(limit.get(), Some(2), "提问与回复至少各留一条");
        limit.max_messages = 42;
        assert_eq!(limit.get(), Some(42));
        limit.enabled = false;
        assert_eq!(limit.get(), None);

        let s: Settings = serde_json::from_str(r#"{"message_limit":{"enabled":false,"max_messages":17,"max_message_kb":8,"max_input_kb":2,"max_context_kb":32}}"#).unwrap();
        assert_eq!((s.message_limit.enabled, s.message_limit.max_messages), (false, 17));
        assert_eq!(s.message_limit.get(), None);
        assert_eq!((s.message_limit.message_bytes(), s.message_limit.input_bytes(), s.message_limit.context_bytes()), (8 * 1024, 2 * 1024, 32 * 1024));
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.message_limit, s.message_limit);
        // 大小参数至少 1KB:填 0 也不会让消息、输入框彻底用不了
        let mut floor = MessageLimitSettings::default();
        floor.max_message_kb = 0;
        floor.max_input_kb = 0;
        floor.max_context_kb = 0;
        assert_eq!((floor.message_bytes(), floor.input_bytes(), floor.context_bytes()), (1024, 1024, 1024));
    }

    /// 删掉消息、对话时只删没人再用的附件，而且只删附件目录里的。写盘请求截在测试的通道里，不碰真实文件
    #[test]
    fn released_attachments_spare_shared_and_outside_files() {
        let Some(dir) = attach_dir() else { return };
        let (tx, rx) = mpsc::channel();
        let mut s = store();
        s.disk = Disk { tx: Some(tx) };
        let att = |p: PathBuf| Attachment { path: p.to_string_lossy().into_owned(), ..Attachment::default() };
        let (shared, own, outside, escaping) = (att(dir.join("a.png")), att(dir.join("b.png")), att(PathBuf::from("/tmp/c.png")), att(dir.join("../d.png")));
        let mut kept = msg("还在用");
        kept.attachments.push(shared.clone());
        s.save(1, vec![kept], "", ConvMeta::default());
        s.release_attachments(&[shared, own.clone(), outside, escaping, Attachment::default()]);
        let removed: Vec<PathBuf> = rx.try_iter().filter_map(|j| {
            if let DiskJob::Remove(p) = j { Some(p) } else { None
            }
        }).collect();
        assert_eq!(removed, [PathBuf::from(&own.path)]);
    }

    #[test]
    fn unknown_enum_values_fall_back() {
        let c: CharacterCard = serde_json::from_str(r#"{"greeting_mode":"以后的新写法"}"#).unwrap();
        assert_eq!(c.greeting_mode, GreetingMode::Ai);
        let r: Recognizer = serde_json::from_str(r#"{"api":"x"}"#).unwrap();
        assert_eq!(r.api, RecognizeApi::Chat);
    }

    #[test]
    fn scope_filters_the_list_and_keeps_rows_consistent() {
        let mut s = store();
        s.save(1, vec![msg("a")], "m", in_project(7));
        s.save(2, vec![msg("b")], "m", ConvMeta::default());
        s.save(3, vec![msg("c")], "m", in_project(7));
        assert_eq!(s.len(), 3);
        s.set_scope(7);
        assert_eq!((s.len(), s.position(2)), (2, None));
        s.save(4, vec![msg("d")], "m", ConvMeta::default());
        assert_eq!(s.len(), 2, "项目外的新对话不进这个列表");
        s.save(5, vec![msg("e")], "m", in_project(7));
        assert_eq!(s.nth(0).map(|c| c.id), Some(5));
        s.delete(2);
        s.delete(5);
        assert_eq!(s.len(), 2);
        s.set_scope(0);
        assert_eq!(s.len(), 3);
        assert_eq!(s.project_len(7), 2);
    }

    #[test]
    fn project_summaries_are_shared_with_the_others() {
        let mut s = store();
        let with = |text: &str| ConvMeta { project: 7, character: 0, group: 0, views: Vec::new(), summary: Some(ConvSummary { text: text.into(), covered: 1, at: 0 }), ..ConvMeta::default() };
        s.save(1, vec![msg("甲")], "m", with("甲的总结"));
        s.save(2, vec![msg("乙")], "m", with("乙的总结"));
        s.save(3, vec![msg("丙")], "m", in_project(7));
        let got: Vec<String> = s.project_briefs(7, Some(1)).into_iter().map(|b| b.1).collect();
        assert_eq!(got, ["乙的总结"], "不含自己，没有总结的不算");
        assert_eq!(s.project_briefs(7, None).len(), 2);
        assert!(s.project_briefs(0, None).is_empty(), "不在项目里的对话不共享");
        s.set_scope(7);
        s.drop_project(7);
        assert_eq!((s.scope(), s.len(), s.project_len(7)), (0, 3, 0), "删项目不删对话");
    }

    #[test]
    fn active_profile_follows_edits() {
        let mut s = store();
        s.update_settings(|st| {
            st.api_profiles.push(ApiProfile { id: 1, name: "a".into(), url: "u1".into(), key: "k1".into(), ..ApiProfile::default() });
            st.api_profiles.push(ApiProfile { id: 2, name: "b".into(), url: "u2".into(), key: "k2".into(), model: "m2".into(), ..ApiProfile::default() });
            st.use_profile(1);
        });
        assert_eq!((s.settings.api_url.as_str(), s.settings.active_api), ("u1", 1));
        s.update_settings(|st| st.api_key = "新".into());
        assert_eq!(s.settings.api_profiles[0].key, "新", "正在用的配置随改随存");
        s.update_settings(|st| st.use_profile(2));
        assert_eq!((s.settings.api_key.as_str(), s.settings.model.as_str()), ("k2", "m2"));
        assert_eq!((s.settings.api_profiles[0].key.as_str(), s.settings.api_profiles[1].key.as_str()), ("新", "k2"), "换配置不串台");
        assert!(!format!("{:?}", s.settings.api_profiles[0]).contains("新"), "Key 不进日志");
    }

    #[test]
    fn params_skip_blanks_and_bad_values() {
        let mut p = ModelParams::default();
        p.values.insert("temperature".into(), " 0.5 ".into());
        p.values.insert("max_tokens".into(), "1.5".into());
        p.values.insert("seed".into(), "".into());
        p.values.insert("reasoning_effort".into(), "high".into());
        p.extra = r#"{"top_k": 3}"#.into();
        let m = p.to_map();
        assert_eq!(m.get("temperature"), Some(&serde_json::json!(0.5)));
        assert_eq!(m.get("reasoning_effort"), Some(&serde_json::json!("high")));
        assert_eq!(m.get("top_k"), Some(&serde_json::json!(3)));
        assert!(!m.contains_key("max_tokens") && !m.contains_key("seed"));
        assert!(p.extra_error().is_none());
        p.extra = "[1]".into();
        assert!(p.extra_error().is_some() && !p.to_map().contains_key("top_k"));
    }
