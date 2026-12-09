//! tools.rs 的测试。

use super::*;

fn servers() -> Vec<(String, Vec<McpTool>)> {
        let tool = |name: &str| McpTool { name: name.into(), description: String::new(), schema: serde_json::json!({ "type": "object" }) };
        vec![("fs".into(), vec![tool("read_file"), tool("list")]), ("my/web".into(), vec![tool("fetch"), tool("list")])]
    }

    /// MCP 标记：“服务器/工具名”加 JSON 参数；服务器名里可以有斜杠；只写工具名时要恰好一台服务器有它
    #[test]
    fn mcp_calls_name_a_server_and_a_tool() {
        let s = servers();
        let call = parse_mcp(r#"fs/read_file {"path": "a.txt"}"#, &s).unwrap();
        assert_eq!((call.server.as_str(), call.tool.as_str(), call.args["path"].as_str()), ("fs", "read_file", Some("a.txt")));
        let call = parse_mcp("my/web/fetch", &s).unwrap();
        assert_eq!((call.server.as_str(), call.tool.as_str()), ("my/web", "fetch"));
        assert_eq!(call.args, serde_json::json!({}));
        assert_eq!(parse_mcp("read_file", &s).unwrap().server, "fs");
        assert!(parse_mcp("list", &s).unwrap_err().contains("服务器/工具名"), "两台都有的工具要写服务器");
        assert!(parse_mcp("fs/fetch", &s).unwrap_err().contains("没有工具"));
        assert!(parse_mcp("fs/read_file {path: 1}", &s).unwrap_err().contains("JSON"));
        assert!(parse_mcp("fs/read_file [1]", &s).is_err(), "参数要是对象");
    }

    #[test]
    fn mcp_tags_come_out_of_the_stream_whole() {
        let pieces = feed_all(&["查一下<mcp_st", "art>fs/read_file {\"path\":", " \"a.txt\"}<mcp_e", "nd>好的"]);
        assert_eq!(pieces, [Piece::Text("查一下".into()), Piece::Tool(Tool::Mcp(r#"fs/read_file {"path": "a.txt"}"#.into())), Piece::Text("好的".into())]);
        assert_eq!(Tool::Mcp("fs/list".into()).raw(), "<mcp_start>fs/list<mcp_end>");
    }

    #[test]
    fn mcp_results_are_notes_and_long_ones_are_cut() {
        let ok = mcp_note("fs/read_file", Ok("内容"));
        assert!(is_note(&ok) && ok.contains("fs/read_file") && ok.contains("内容"));
        assert!(mcp_note("fs/x", Err("没有这个文件")).contains("调用失败"));
        let long = "字".repeat(MAX_MCP_RESULT + 10);
        let n = mcp_note("fs/x", Ok(&long));
        assert!(n.chars().count() < MAX_MCP_RESULT + 200 && n.contains("后面的 10 个字"));
    }

    #[test]
    fn mcp_prompt_lists_tools_with_their_arguments() {
        let mut s = servers();
        s[0].1[0].description = "读文件\n第二段".into();
        s[0].1[0].schema = serde_json::json!({ "properties": { "path": {}, "max": {} }, "required": ["path"] });
        let p = Syntax::default().mcp_prompt(&s, false).unwrap();
        assert!(p.contains("- fs/read_file(max, path*)：读文件 第二段"), "{p}");
        assert!(p.contains("- my/web/fetch"));
        assert!(Syntax::default().mcp_prompt(&[], false).is_none());
    }

    fn feed_all(parts: &[&str]) -> Vec<Piece> {
        feed_with(Syntax::default(), parts)
    }

    fn feed_with(syntax: Syntax, parts: &[&str]) -> Vec<Piece> {
        let mut f = ToolFilter::new(syntax);
        let mut out = Vec::new();
        for p in parts {
            out.extend(f.feed(p));
        }
        out.extend(f.finish());
        // 相邻的文字并成一段：切法不同，结果应该一样
        let mut merged: Vec<Piece> = Vec::new();
        for p in out {
            match (merged.last_mut(), p) {
                (Some(Piece::Text(a)), Piece::Text(b)) => a.push_str(&b),
                (_, p) => merged.push(p),
            }
        }
        merged
    }

    fn text(s: &str) -> Piece {
        Piece::Text(s.to_owned())
    }

    fn tool(t: Tool) -> Piece {
        Piece::Tool(t)
    }

    fn wait(ms: u64) -> Piece {
        tool(Tool::Wait(ms, true))
    }

    fn silent() -> Piece {
        tool(Tool::NoAction)
    }

    fn strip(s: &str) -> Option<String> {
        let p = parse_reply(s);
        p.tooled.then_some(p.shown)
    }

    #[test]
    fn correct_formats_run() {
        assert_eq!(feed_all(&["<waiting_time_start>5000<waiting_time_end>"]), [wait(5000)]);
        assert_eq!(feed_all(&["<no_action>"]), [silent()]);
        assert_eq!(feed_all(&["嗯……<waiting_time_start>800<waiting_time_end>\n你说什么？"]), [text("嗯……"), wait(800), text("\n你说什么？")]);
        // 空白、自闭合与大小写
        assert_eq!(feed_all(&["<waiting_time_start> 5 <waiting_time_end>好"]), [wait(5), text("好")]);
        assert_eq!(feed_all(&["<no_action/>"]), [silent()]);
        assert_eq!(feed_all(&["<no_action></no_action>"]), [silent()]);
        assert_eq!(feed_all(&["<WAITING_TIME_START>7<Waiting_Time_End>"]), [wait(7)]);
        // 一次回复里可以调用很多次
        assert_eq!(
            feed_all(&["a<waiting_time_start>1<waiting_time_end>b<waiting_time_start>2<waiting_time_end>c"]),
            [text("a"), wait(1), text("b"), wait(2), text("c")]
        );
    }

    #[test]
    fn old_waiting_time_still_counts() {
        assert_eq!(feed_all(&["<waiting_time>5000"]), [wait(5000)]);
        assert_eq!(feed_all(&["<waiting_time>5</waiting_time>好"]), [wait(5), text("好")]);
        assert_eq!(feed_all(&["a<waiting_time>1b<waiting_time>2"]), [text("a<waiting_time>1b"), wait(2)], "数字后紧跟字母的不算");
    }

    #[test]
    fn wrapped_content_runs_after_the_wait() {
        assert_eq!(
            feed_all(&["<waiting_time_start>2000好吧<waiting_time_end>然后"]),
            [tool(Tool::Wait(2000, false)), text("好吧"), tool(Tool::WaitEnd), text("然后")]
        );
        assert_eq!(
            feed_all(&["<waiting_time_start>3000<switch_state_silently_start>A=怒<switch_state_silently_end><waiting_time_end>"]),
            [tool(Tool::Wait(3000, false)), tool(Tool::Silent("A=怒".into())), tool(Tool::WaitEnd)]
        );
    }

    #[test]
    fn a_wrapped_reminder_is_a_timer() {
        let timer = "<waiting_time_start>7200000<Remind_yourself_start>提醒喝水<Remind_yourself_end><waiting_time_end>";
        assert_eq!(feed_all(&[timer]), [tool(Tool::Timer(7_200_000, "提醒喝水".into()))]);
        assert_eq!(Tool::Timer(7_200_000, "提醒喝水".into()).raw(), timer, "超过等待上限的定时不被砍短");
        // 后面还有别的内容：是普通的顺序执行
        assert_eq!(
            feed_all(&["<waiting_time_start>10<Remind_yourself_start>x<Remind_yourself_end>还有<waiting_time_end>"]),
            [tool(Tool::Wait(10, false)), tool(Tool::Remind("x".into())), text("还有"), tool(Tool::WaitEnd)]
        );
        // 不包等待的提醒
        assert_eq!(feed_all(&["<Remind_yourself_start>x<Remind_yourself_end>"]), [tool(Tool::Remind("x".into()))]);
    }

    #[test]
    fn send_splits_and_stage_tools_carry_their_body() {
        assert_eq!(
            feed_all(&["<send_start>你好<send_end><send_start>很高兴见到你<send_end>"]),
            [tool(Tool::SendStart), text("你好"), tool(Tool::SendEnd), tool(Tool::SendStart), text("很高兴见到你"), tool(Tool::SendEnd)]
        );
        assert_eq!(feed_all(&["<enter_stage_start> A <enter_stage_end>"]), [tool(Tool::Enter("A".into()))]);
        assert_eq!(feed_all(&["<exit_stage_start>A<exit_stage_end>"]), [tool(Tool::Exit("A".into()))]);
        assert_eq!(feed_all(&["<no_name><speak_offstage_start>??<speak_offstage_end>喂！"]), [tool(Tool::NoName), tool(Tool::Offstage("??".into())), text("喂！")]);
    }

    #[test]
    fn wrong_formats_stay_text() {
        for s in [
            "<waiting_time_start>",
            "<waiting_time_start>abc",
            "<waiting_time_start>5000ms",
            "<waiting_time_start>1.5",
            "<waiting_time>",
            "<waiting_time> 5000",
            "<waiting_time>abc",
            "<waiting_time>5000ms",
            "<waiting_time>1.5",
            "<waiting_time>-1",
            "<no_action",
            "<no_action x>",
            "<no_name x>",
            "<waiting",
            "<enter_stage_start>没有结尾",
            "3 < 5 <b>",
        ] {
            assert_eq!(feed_all(&[s]), [text(s)], "{s}");
        }
        // 开头写错了不执行，落单的结尾照样滤掉
        assert_eq!(feed_all(&["<waiting_time_start>abc<waiting_time_end>"]), [text("<waiting_time_start>abc"), tool(Tool::WaitEnd)]);
    }

    #[test]
    fn huge_numbers_are_capped_and_long_runs_are_not_tags() {
        assert_eq!(feed_all(&["<waiting_time_start>99999999999999999999999<waiting_time_end>"]), [wait(MAX_WAIT_MS)]);
        let long = format!("<waiting_time_start>{}", "9".repeat(MAX_DIGITS + 1));
        assert_eq!(feed_all(&[&long]), [text(&long)]);
        // 落单的开头不会把很长的后文一直扣住
        let long = format!("<enter_stage_start>{}", "x".repeat(MAX_BODY + 10));
        let mut f = ToolFilter::default();
        assert_eq!(f.feed(&long), [text(&long)]);
    }

    #[test]
    fn split_at_any_point_gives_the_same_result() {
        let whole = "<think>想想</think>\n开头<waiting_time_start>1200<waiting_time_end>\n接着 3<5 说<send_start>一<send_end>\
                     <waiting_time_start>9<Remind_yourself_start>话<Remind_yourself_end><waiting_time_end><enter_stage_start>A<enter_stage_end><no_name><no_action>后面";
        let want = feed_all(&[whole]);
        assert_eq!(want[1], wait(1200));
        assert_eq!(want[3], tool(Tool::SendStart));
        assert_eq!(want[6], tool(Tool::Timer(9, "话".into())));
        assert_eq!(want[9], silent());
        for (i, _) in whole.char_indices().skip(1) {
            assert_eq!(feed_all(&[&whole[..i], &whole[i..]]), want, "切在 {i}");
        }
        let chars: Vec<String> = whole.chars().map(String::from).collect();
        let parts: Vec<&str> = chars.iter().map(String::as_str).collect();
        assert_eq!(feed_all(&parts), want);
    }

    #[test]
    fn closing_half_of_a_one_shot_tool_may_arrive_later() {
        for whole in ["<no_name></no_name>好", "<no_action/></no_action>", "a<NO_NAME ></no_name>b"] {
            let want = feed_all(&[whole]);
            assert!(want.iter().all(|p| !matches!(p, Piece::Text(s) if s.contains('<'))), "{whole}: {want:?}");
            for (i, _) in whole.char_indices().skip(1) {
                assert_eq!(feed_all(&[&whole[..i], &whole[i..]]), want, "{whole} 切在 {i}");
            }
        }
        // 后面跟的不是结尾：不多等
        let mut f = ToolFilter::default();
        assert_eq!(f.feed("<no_name>好"), [tool(Tool::NoName), text("好")]);
    }

    #[test]
    fn digits_are_held_until_they_end() {
        let mut f = ToolFilter::default();
        assert_eq!(f.feed("好<waiting_time_start>50"), [text("好")]);
        assert_eq!(f.feed("00"), []);
        assert_eq!(f.feed("<waiting_time_end>。"), [wait(5000), text("。")]);
    }

    #[test]
    fn a_think_tag_after_text_is_still_a_think() {
        // 句中的开始标记（行尾或紧跟内容）也算思维链：里面的标记是普通文字
        assert!(feed_all(&["答案<think>要不要 <no_action> 呢</think>"]).iter().all(|p| matches!(p, Piece::Text(_))));
        assert_eq!(feed_all(&["答案<think>想</think><no_action>"]).last(), Some(&silent()));
    }

    #[test]
    fn think_and_code_are_plain_text() {
        for s in [
            "<think>要不要 <no_action> 呢</think>\n答案",
            "<thinking>\n等 <waiting_time_start>5000<waiting_time_end> 吧\n</thinking>答案",
            "<think>没写完 <no_action>",
            "答案<think>要不要 <no_action> 呢</think>",
            "答案<thinking>\n等 <waiting_time_start>5000<waiting_time_end> 吧\n</thinking>",
            "```\n<no_action>\n<send_start>\n```\n答案",
            "写法是 `<waiting_time_start>5000<waiting_time_end>` 这样",
        ] {
            assert!(feed_all(&[s]).iter().all(|p| matches!(p, Piece::Text(_))), "{s}");
            assert_eq!(strip(s), None, "{s}");
        }
        // 思维链结束之后的标记照常执行
        assert_eq!(feed_all(&["<think>想</think><no_action>"]).last(), Some(&silent()));
        assert_eq!(feed_all(&["`a` <no_action>"]).last(), Some(&silent()));
        assert_eq!(feed_all(&["```\ncode\n```\n<no_action>"]).last(), Some(&silent()));
    }

    #[test]
    fn parse_reply_keeps_text_and_stage_order() {
        assert_eq!(strip("你好").as_deref(), None);
        assert_eq!(strip("<b>没有标记</b>").as_deref(), None);
        assert_eq!(strip("你好。<waiting_time_start>5000<waiting_time_end>").as_deref(), Some("你好。"));
        assert_eq!(strip("<no_action>").as_deref(), Some(""));
        let p = parse_reply("<state char=\"A\" show=\"笑\"/><no_name>喂<switch_state_silently_start>A=怒<switch_state_silently_end><exit_stage_start>A<exit_stage_end>");
        assert_eq!(p.shown, "喂");
        assert!(p.nameless);
        let kinds: Vec<TagKind> = p.tags.iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [TagKind::State, TagKind::Quiet, TagKind::Exit]);
        assert_eq!((p.tags[1].char.as_str(), p.tags[1].show.as_str()), ("A", "怒"));
    }

    #[test]
    fn many_tags_scan_in_linear_time() {
        for tag in ["<no_action>", "<waiting_time_start>1<waiting_time_end>", "<enter_stage_start>", "<send_start>"] {
            let inside = format!("<think>{}", tag.repeat(20_000));
            assert!(strip(&inside).is_none());
            let mut f = ToolFilter::default();
            let n = f.feed(&format!("`{}", tag.repeat(20_000))).len();
            assert!(n >= 1 || tag.starts_with("<enter"));
        }
    }

    #[test]
    fn custom_formats_apply_and_history_is_translated() {
        let mut custom = BTreeMap::new();
        custom.insert("send".to_owned(), ToolTags { off: false, start: "[[发]]".into(), end: "[[/发]]".into() });
        custom.insert("no_action".to_owned(), ToolTags { off: true, ..ToolTags::default() });
        custom.insert("no_name".to_owned(), ToolTags { off: false, start: "  ".into(), end: String::new() });
        let syntax = || Syntax::new(&custom);
        // 换了写法，默认写法就是普通文字；关掉的工具不执行；留空的回到默认
        assert_eq!(feed_with(syntax(), &["[[发]]你好[[/发]]"]), [tool(Tool::SendStart), text("你好"), tool(Tool::SendEnd)]);
        assert_eq!(feed_with(syntax(), &["<send_start>"]), [text("<send_start>")]);
        assert_eq!(feed_with(syntax(), &["<no_action>"]), [text("<no_action>")]);
        assert_eq!(feed_with(syntax(), &["<no_name>"]), [tool(Tool::NoName)]);
        // 切开到达也一样，半截的中文标记不会拆坏字符
        assert_eq!(feed_with(syntax(), &["[", "[发", "]]", "好[[/", "发]]"]), [tool(Tool::SendStart), text("好"), tool(Tool::SendEnd)]);
        // 记录里是默认写法，发给 AI 时换成设置里的
        assert_eq!(syntax().localize("<send_start>好<send_end><waiting_time_start>1<waiting_time_end>"), "[[发]]好[[/发]]<waiting_time_start>1<waiting_time_end>");
        assert!(matches!(Syntax::default().localize("<send_start>"), Cow::Borrowed(_)));
        let prompt = syntax().prompt(None, false).unwrap();
        assert!(prompt.contains("[[发]]一条消息[[/发]]") && !prompt.contains("<no_action>"), "{prompt}");
    }

    /// 标记的写法与 `<think>` 撞上：落在开始标记上的不是正文，也不能把进程搞崩（曾经倒着切字符串，直接中止）。
    /// 切法不同结果也一样
    #[test]
    fn a_custom_tag_overlapping_the_think_tag_does_not_crash() {
        let syntax = |start: &str| {
            let mut custom = BTreeMap::new();
            custom.insert("send".to_owned(), ToolTags { off: false, start: start.into(), end: "[[/]]".into() });
            Syntax::new(&custom)
        };
        let whole = "<think>想</think>好";
        assert_eq!(feed_with(syntax("<think>"), &[whole]), [text(whole)]);
        for start in ["<think>", "hink", "<", ">", "想"] {
            let want = feed_with(syntax(start), &[whole]);
            for (i, _) in whole.char_indices().skip(1) {
                assert_eq!(feed_with(syntax(start), &[&whole[..i], &whole[i..]]), want, "{start} 切在 {i}");
            }
        }
    }

    /// 改过的写法互为前缀（发送的开头 `<s`，它自己或等待的结尾 `<s>`）：半截先到时不能抢先认成短的那个
    #[test]
    fn custom_tags_that_prefix_each_other_do_not_depend_on_the_split() {
        let syntax = |own_end: bool| {
            let mut custom = BTreeMap::new();
            custom.insert("send".to_owned(), ToolTags { off: false, start: "<s".into(), end: if own_end { "<s>".into() } else { "[[/]]".into() } });
            if !own_end {
                custom.insert("waiting_time".to_owned(), ToolTags { off: false, start: "[[w]]".into(), end: "<S>".into() });
            }
            Syntax::new(&custom)
        };
        for own_end in [true, false] {
            let whole = "a<S>b<sx";
            let want = feed_with(syntax(own_end), &[whole]);
            assert_eq!(want[1], tool(if own_end { Tool::SendEnd } else { Tool::WaitEnd }));
            for (i, _) in whole.char_indices().skip(1) {
                assert_eq!(feed_with(syntax(own_end), &[&whole[..i], &whole[i..]]), want, "切在 {i}");
            }
        }
    }

    /// 行首的 ``` 后面又有反引号就不是围栏：切法不同（半行先到）时判断要一样
    #[test]
    fn fence_detection_does_not_depend_on_how_the_line_arrives() {
        for whole in ["```x``` <no_name>好", "```x <no_name> ```好", "~~~x <no_name>\n~~~\n<no_name>"] {
            let want = feed_all(&[whole]);
            for (i, _) in whole.char_indices().skip(1) {
                assert_eq!(feed_all(&[&whole[..i], &whole[i..]]), want, "{whole} 切在 {i}");
            }
        }
    }

    #[test]
    fn prompt_mentions_stage_tools_only_on_the_stage() {
        let s = Syntax::default();
        assert!(!s.prompt(None, false).unwrap().contains("enter_stage"));
        let chars = [
            VnCharacter { id: 1, name: "A".into(), on_stage: true, forms: Vec::new() },
            VnCharacter { id: 2, name: "B".into(), on_stage: false, forms: Vec::new() },
        ];
        let p = s.prompt(Some(&chars), true).unwrap();
        assert!(p.contains("enter_stage") && p.contains("此刻在画面上的人物：A；不在画面上的人物：B"), "{p}");
        assert!(p.contains("focus_start") && !s.prompt(Some(&chars), false).unwrap().contains("focus_start"), "焦点工具只在 AI 决定焦点时才说");
        let mut all_off = BTreeMap::new();
        for spec in &SPECS {
            all_off.insert(spec.key.to_owned(), ToolTags { off: true, ..ToolTags::default() });
        }
        assert!(Syntax::new(&all_off).prompt(None, false).is_none());
    }

    #[test]
    fn media_tools_follow_their_own_switches() {
        assert_eq!(
            feed_all(&["看：<image_start>窗边的橘猫<image_end>好看吗"]),
            [text("看："), tool(Tool::Image("窗边的橘猫".into())), text("好看吗")]
        );
        assert_eq!(feed_all(&["<video_", "start>海浪<video_end>"]), [tool(Tool::Video("海浪".into()))], "切开到达也认");
        assert_eq!(Tool::Image("猫".into()).raw(), "<image_start>猫<image_end>");
        let mut s = crate::data::store::Settings::default();
        // 行动工具关着、生成图片开着：只认生成图片
        (s.tool_calls, s.media_gen.image.enabled, s.media_gen.video.enabled) = (false, true, false);
        let only_image = Syntax::for_reply(&s);
        assert!(only_image.any());
        assert_eq!(feed_with(Syntax::for_reply(&s), &["<no_action><image_start>a<image_end>"]), [text("<no_action>"), tool(Tool::Image("a".into()))]);
        assert_eq!(feed_with(Syntax::for_reply(&s), &["<video_start>a<video_end>"]), [text("<video_start>a<video_end>")]);
        let p = only_image.gen_prompt(&s.media_gen).unwrap();
        assert!(p.contains("<image_start>") && !p.contains("<video_start>") && p.contains("需要时才用"), "{p}");
        s.media_gen.image.ai_decides = false;
        assert!(Syntax::for_reply(&s).gen_prompt(&s.media_gen).unwrap().contains("每一条回复都必须写一次"));
        // 都关着：回复不过工具过滤
        (s.media_gen.image.enabled, s.media_gen.video.enabled) = (false, false);
        assert!(!Syntax::for_reply(&s).any());
        assert!(Syntax::for_reply(&s).gen_prompt(&s.media_gen).is_none());
    }

    #[test]
    fn agent_tags_carry_whole_files_and_follow_their_switch() {
        let body = format!(r#"write {{"file_path": "a.txt", "content": "{}"}}"#, "x".repeat(MAX_BODY * 4));
        let raw = Tool::Agent(body.clone()).raw();
        let (a, b) = raw.split_at(raw.len() / 2);
        assert_eq!(feed_all(&[a, b]), [tool(Tool::Agent(body))], "比别的工具长得多也整个认出来");
        let mut s = crate::data::store::Settings::default();
        assert!(Syntax::for_reply(&s).agent_prompt(&s, false).is_none(), "默认关");
        assert_eq!(feed_with(Syntax::for_reply(&s), &["<agent_start>read {}<agent_end>"]), [text("<agent_start>read {}<agent_end>")]);
        s.agent.enabled = true;
        assert!(Syntax::for_reply(&s).agent_prompt(&s, false).unwrap().contains("<agent_start>"));
        assert_eq!(feed_with(Syntax::for_reply(&s), &["<agent_start>read {}<agent_end>"]), [tool(Tool::Agent("read {}".into()))]);
    }

    #[test]
    fn notes_tell_what_happened() {
        assert!(is_note(&finished_note(5000)) && finished_note(5000).contains("<waiting_time_start>5000<waiting_time_end>"));
        let n = interrupted_note(5000, 2100, " 还没说的话 ", true);
        assert!(is_note(&n) && n.contains("等了 2100 毫秒") && n.contains("还差 2900 毫秒") && n.contains("「还没说的话」"), "{n}");
        assert!(!interrupted_note(5000, 2100, "  ", true).contains("「"));
        assert!(interrupted_note(1000, 5000, "", false).contains("还差 0 毫秒"), "计时超过一点点不会下溢");
        assert!(is_note(&reminder_note("喝水")) && reminder_note("喝水").contains("喝水"));
        assert!(!is_note("你好"));
    }
