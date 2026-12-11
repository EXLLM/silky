//! agent 各工具的测试。
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::ai::tools::NOTE_HEAD;
use crate::data::store::AgentMode;

use super::*;

fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("silky-agent-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(body: &str, cwd: &Path) -> Result<String, String> {
        parse(body)?.run(cwd, &AtomicBool::new(false), 0).map(|r| r.text)
    }

    #[test]
    fn calls_name_a_tool_and_take_a_json_object() {
        assert!(matches!(parse(r#"read {"file_path": "a.txt"}"#), Ok(Call::Read(_))));
        assert!(matches!(parse("glob: {\"pattern\": \"*.rs\"}"), Ok(Call::Glob(_))));
        assert!(parse("read").unwrap_err().contains("参数不对"), "少了必填的参数");
        assert!(parse(r#"read {"file_path": "a", "x": 1}"#).unwrap_err().contains("参数不对"), "不认识的参数");
        assert!(parse("rm {}").unwrap_err().contains("没有叫 rm"));
        assert!(parse(r#"read ["a"]"#).is_err());
        assert!(parse("read {file_path: a}").unwrap_err().contains("JSON"));
        assert_eq!(name_in(" bash {\"command\": 1}"), "bash");
        let bash = parse(r#"bash {"description": "List files", "command": "ls\n-la"}"#).unwrap();
        assert_eq!((bash.ask(), bash.shown(true), bash.shown(false)), (Some(Ask::Run), "ls -la".to_owned(), "List files".to_owned()));
        assert_eq!(parse(r#"grep {"pattern": "x"}"#).unwrap().ask(), None, "只读的不问");
    }

    #[test]
    fn paths_resolve_against_the_working_directory() {
        let cwd = Path::new("/w/project");
        assert_eq!(resolve(cwd, "src/a.rs"), Path::new("/w/project/src/a.rs"));
        assert_eq!(resolve(cwd, "./../b/./c"), Path::new("/w/b/c"));
        assert_eq!(resolve(cwd, "/etc/hosts"), Path::new("/etc/hosts"));
        if let Some(home) = dirs::home_dir() {
            assert_eq!(resolve(cwd, "~/x"), home.join("x"));
            assert_eq!(resolve(cwd, "~x"), Path::new("/w/project/~x"));
        }
    }

    #[test]
    fn read_numbers_lines_and_pages_like_the_harness() {
        let dir = scratch("read");
        fs::write(dir.join("a.txt"), "one\r\ntwo\nthree\n").unwrap();
        let r = run(r#"read {"file_path": "a.txt"}"#, &dir).unwrap();
        assert!(r.starts_with(&format!("<path>{}</path>\n<type>file</type>\n<content>\n1: one\n2: two\n3: three\n\n(End of file - total 3 lines)\n</content>", dir.join("a.txt").display())), "{r}");
        let r = run(r#"read {"file_path": "a.txt", "offset": 2, "limit": 1}"#, &dir).unwrap();
        assert!(r.contains("2: two\n\n(Showing lines 2-2 of 3. Use offset=3 to continue.)"), "{r}");
        assert!(run(r#"read {"file_path": "a.txt", "offset": 9}"#, &dir).unwrap_err().contains("out of range"));
        assert!(run(r#"read {"file_path": "nope.txt"}"#, &dir).unwrap_err().contains("does not exist"));
        fs::write(dir.join("empty.txt"), "").unwrap();
        assert!(run(r#"read {"file_path": "empty.txt"}"#, &dir).unwrap().contains("(End of file - total 0 lines)"));
        fs::write(dir.join("bin"), b"\x00\x01\x02").unwrap();
        assert!(run(r#"read {"file_path": "bin"}"#, &dir).unwrap_err().contains("not a UTF-8 text file"));
        fs::create_dir(dir.join("sub")).unwrap();
        let r = run(r#"read {"file_path": "."}"#, &dir).unwrap();
        assert!(r.contains("<type>directory</type>") && r.contains("sub/\n") && r.contains("(4 entries)"), "{r}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_and_edit_change_files() {
        let dir = scratch("edit");
        let w = run(r#"write {"file_path": "deep/new.txt", "content": "a b a\n"}"#, &dir).unwrap();
        assert!(w.contains("Created file"), "{w}");
        assert!(run(r#"write {"file_path": "deep/new.txt", "content": "a b a\n"}"#, &dir).unwrap().contains("Updated file"));
        let e = run(r#"edit {"file_path": "deep/new.txt", "old_string": "a", "new_string": "c"}"#, &dir).unwrap_err();
        assert!(e.contains("appears 2 times"), "{e}");
        assert!(run(r#"edit {"file_path": "deep/new.txt", "old_string": "b", "new_string": "B"}"#, &dir).unwrap().ends_with("has been updated successfully."));
        assert!(run(r#"edit {"file_path": "deep/new.txt", "old_string": "a", "new_string": "c", "replace_all": true}"#, &dir).unwrap().contains("All occurrences"));
        assert_eq!(fs::read_to_string(dir.join("deep/new.txt")).unwrap(), "c B c\n");
        assert!(run(r#"edit {"file_path": "deep/new.txt", "old_string": "zz", "new_string": "y"}"#, &dir).unwrap_err().contains("not found"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parallel_edits_of_one_file_all_land() {
        let dir = scratch("parallel");
        let body: String = (0..16).map(|i| format!("line {i}\n{}\n", "x".repeat(50_000))).collect();
        fs::write(dir.join("big.txt"), &body).unwrap();
    // 与 spawn 一样各占一个线程
    let handles: Vec<_> = (0..16)
        .map(|i| {
            let call = parse(&format!(r#"edit {{"file_path": "big.txt", "old_string": "line {i}\n", "new_string": "LINE {i}\n"}}"#)).unwrap();
            let dir = dir.clone();
            thread::spawn(move || call.run(&dir, &AtomicBool::new(false), 0).map(|r| r.text))
        })
        .collect();
    for h in handles {
        h.join().unwrap().unwrap();
    }
    let text = fs::read_to_string(dir.join("big.txt")).unwrap();
        assert_eq!(text.matches("LINE ").count(), 16, "并行的修改一处都不丢");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_over_a_file_needs_a_fresh_read() {
        let dir = scratch("stale");
        fs::write(dir.join("a.txt"), "old\n").unwrap();
        let w = r#"write {"file_path": "a.txt", "content": "new\n"}"#;
        assert!(run(w, &dir).unwrap_err().contains("has not been read yet"));
        run(r#"read {"file_path": "a.txt"}"#, &dir).unwrap();
        assert!(run(w, &dir).unwrap().contains("Updated file"));
        // 写完以后被别的程序改了
        let f = File::options().write(true).open(dir.join("a.txt")).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        drop(f);
        assert!(run(w, &dir).unwrap_err().contains("modified since it was last read"));
        run(r#"read {"file_path": "a.txt"}"#, &dir).unwrap();
        assert!(run(w, &dir).is_ok());
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "new\n");
        let left: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(Result::ok).map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 1, "不留临时文件：{left:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_mode_and_follows_links() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("mode");
        fs::write(dir.join("run.sh"), "echo a\n").unwrap();
        fs::set_permissions(dir.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("run.sh", dir.join("link.sh")).unwrap();
        run(r#"edit {"file_path": "link.sh", "old_string": "a", "new_string": "b"}"#, &dir).unwrap();
        assert!(fs::symlink_metadata(dir.join("link.sh")).unwrap().file_type().is_symlink(), "链接还是链接");
        assert_eq!(fs::read_to_string(dir.join("run.sh")).unwrap(), "echo b\n");
        assert_eq!(fs::metadata(dir.join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_and_grep_search_the_tree() {
        let dir = scratch("search");
        fs::create_dir_all(dir.join("src/inner")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join("src/a.rs"), "fn main() {}\n// TODO one\n").unwrap();
        fs::write(dir.join("src/inner/b.rs"), "// TODO two\n").unwrap();
        fs::write(dir.join("notes.md"), "TODO three\n").unwrap();
        fs::write(dir.join(".git/config"), "TODO hidden\n").unwrap();
        let g = run(r#"glob {"pattern": "*.rs"}"#, &dir).unwrap();
        assert_eq!(g.lines().count(), 2, "没有 / 的模式在任意深度上比文件名：{g}");
        let g = run(r#"glob {"pattern": "src/*.rs"}"#, &dir).unwrap();
        assert_eq!(g.lines().count(), 1, "有 / 的模式锚定深度：{g}");
        assert_eq!(run(r#"glob {"pattern": "config"}"#, &dir).unwrap(), "No files found", "版本库的目录不找");
        let r = run(r#"grep {"pattern": "TODO \\w+", "include": "*.rs"}"#, &dir).unwrap();
        assert!(r.starts_with("Found 2 matches") && r.contains("Line 2: // TODO one") && !r.contains("three"), "{r}");
        let r = run(r#"grep {"pattern": "TODO"}"#, &dir).unwrap();
        assert!(r.starts_with("Found 3 matches") && !r.contains("hidden"), "隐藏的不搜：{r}");
        assert_eq!(run(r#"grep {"pattern": "nothing here"}"#, &dir).unwrap(), "No matches found");
        assert!(run(r#"grep {"pattern": "("}"#, &dir).unwrap_err().contains("invalid regular expression"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_skips_build_output_and_ignored_files_outside_git() {
        let dir = scratch("skip");
        fs::create_dir_all(dir.join("target/debug")).unwrap();
        fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        fs::write(dir.join("target/debug/out.rs"), "TODO built\n").unwrap();
        fs::write(dir.join("node_modules/x/i.js"), "TODO dep\n").unwrap();
        fs::write(dir.join("main.rs"), "TODO mine\n").unwrap();
        fs::write(dir.join("junk.log"), "TODO junk\n").unwrap();
        fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
        let r = run(r#"grep {"pattern": "TODO"}"#, &dir).unwrap();
        assert!(r.starts_with("Found 1 match") && r.contains("mine"), "产物、依赖、.gitignore 里的都不搜：{r}");
        assert_eq!(run(r#"glob {"pattern": "*.rs"}"#, &dir).unwrap().lines().count(), 1);
        assert!(run(r#"glob {"pattern": "target/**/*.rs"}"#, &dir).unwrap().contains("out.rs"), "点了名的照找");
        assert!(run(r#"grep {"pattern": "TODO", "path": "target"}"#, &dir).unwrap().contains("built"), "直接搜它也行");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_matches_line_by_line() {
        let dir = scratch("lines");
        fs::write(dir.join("a.txt"), "fn one\nfn\ntwo\r\nend three\r\nlast four").unwrap();
        let r = run(r#"grep {"pattern": "fn\\s+two"}"#, &dir).unwrap();
        assert_eq!(r, "No matches found", "不跨行匹配");
        let r = run(r#"grep {"pattern": "^\\w+$"}"#, &dir).unwrap();
        assert!(r.starts_with("Found 2 matches") && r.contains("Line 2: fn\n") && r.contains("Line 3: two"), "^$ 认每行的头尾，\\r\\n 也算：{r}");
        let r = run(r#"grep {"pattern": "four$"}"#, &dir).unwrap();
        assert!(r.contains("Line 5: last four"), "{r}");
        let r = run(r#"grep {"pattern": "x*"}"#, &dir).unwrap();
        assert!(r.starts_with("Found 5 matches"), "空匹配每行算一次，末尾不多算：{r}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(all(unix, not(target_os = "android")))]
    #[test]
    fn commands_get_the_login_shell_path() {
        // 没有 SHELL（或问不到）时照常用原来的；问到了就带上
        if let Some(p) = login_path() {
            let dir = scratch("path");
            let r = run(r#"bash {"description": "Print PATH", "command": "printf %s \"$PATH\""}"#, &dir).unwrap();
            assert_eq!(std::ffi::OsStr::new(&r), p);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn bash_reports_output_and_exit_status_like_the_harness() {
        let dir = scratch("bash");
        let ok = run(r#"bash {"description": "Say hi", "command": "echo hi; pwd"}"#, &dir).unwrap();
        assert_eq!(ok, format!("hi\n{}\n", dir.display()));
        let bad = run(r#"bash {"description": "Fail", "command": "echo oops >&2; exit 3"}"#, &dir).unwrap();
        assert_eq!(bad, "[stderr]\noops\n[exit code: 3]");
        assert_eq!(run(r#"bash {"description": "Quiet", "command": "true"}"#, &dir).unwrap(), "(no output)");
        let slow = run(r#"bash {"description": "Sleep", "command": "sleep 5", "timeoutMs": 100}"#, &dir).unwrap();
        assert!(slow.contains("[timed out after 100ms]") && slow.contains("[killed by signal: SIGKILL]"), "{slow}");
        let big = run(r#"bash {"description": "Lots", "command": "seq 1 20000"}"#, &dir).unwrap();
        assert!(big.contains("20000\n\n[output truncated; full output: /"), "留下的是最后面的输出，完整的存在文件里：{}", &big[big.len() - 200..]);
        assert!(run(r#"bash {"description": "", "command": "true"}"#, &dir).unwrap_err().contains("description"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stopping_kills_the_command_and_its_children() {
        let dir = scratch("stop");
        let call = parse(r#"bash {"description": "Wait", "command": "sleep 30 & sleep 30"}"#).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let started = Instant::now();
        let h = thread::spawn(move || call.run(&dir, &flag, 0).map(|r| r.text));
        thread::sleep(Duration::from_millis(100));
        drop(Stops(vec![stop]));
        assert_eq!(h.join().unwrap().unwrap_err(), STOPPED);
        assert!(started.elapsed() < Duration::from_secs(5), "拨下开关就停，不等命令跑完");
    }

    #[test]
    fn prompt_carries_the_harness_guidance() {
        let p = prompt("<agent_start>", "<agent_end>", Path::new("/w"), AgentMode::Ask, false, false, false);
        assert!(p.contains("<agent_start>read {\"file_path\": \"README.md\"}<agent_end>"), "{p}");
        assert!(p.contains("Current working directory: \"/w\"."));
        for g in GUIDANCE.iter().chain(&MAIN_GUIDANCE) {
            assert!(p.contains(g));
        }
        assert!(p.contains("## bash") && p.contains("- command (string, required): The bash command to execute."));
        assert!(p.contains("要先经对方同意") && !prompt("<a>", "</a>", Path::new("/w"), AgentMode::Full, false, false, false).contains("同意"));
        assert!(prompt("<a>", "</a>", Path::new("/w"), AgentMode::Review, false, false, false).contains("审核 AI"));
        // 主 AI 有 task、todo、ask，子代理没有，它要写汇报
        assert!(p.contains("## task") && p.contains("## todo") && p.contains("## ask") && p.contains("## fetch") && p.contains("## job"));
        let sub = prompt("<a>", "</a>", Path::new("/w"), AgentMode::Ask, true, false, false);
        assert!(!sub.contains("## task") && !sub.contains("## todo") && !sub.contains("## ask") && sub.contains("汇报") && sub.contains("## bash"));
        assert!(!MAIN_GUIDANCE.iter().any(|g| sub.contains(g)));
        // 配好了搜索才有 web_search
        assert!(!p.contains("## web_search") && !p.contains(SEARCH_GUIDANCE));
        let with = prompt("<a>", "</a>", Path::new("/w"), AgentMode::Ask, true, true, false);
        assert!(with.contains("## web_search") && with.contains(SEARCH_GUIDANCE));
        // 走原生调用：工具的说明随请求另外发，提示词里不列、不讲标记，用法指引照旧
        let native = prompt("<a>", "</a>", Path::new("/w"), AgentMode::Ask, false, false, true);
        assert!(!native.contains("<a>") && !native.contains("## bash") && native.contains("function calling") && native.contains(GUIDANCE[0]));
        let specs = tool_specs(false, false);
        let bash = specs.iter().find(|t| t.name == SHELL_TOOL).unwrap();
        assert_eq!(bash.schema["required"], serde_json::json!(["description", "command"]));
        assert!(specs.iter().any(|t| t.name == "task") && !tool_specs(true, false).iter().any(|t| t.name == "task"));
    }

    #[test]
    fn edit_applies_several_changes_or_none() {
        let dir = scratch("multi");
        fs::write(dir.join("a.txt"), "one two three\n").unwrap();
        let ok = run(r#"edit {"file_path": "a.txt", "edits": [{"old_string": "one", "new_string": "1"}, {"old_string": "1 two", "new_string": "1 2"}]}"#, &dir).unwrap();
        assert!(ok.contains("with 2 edits"), "{ok}");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "1 2 three\n", "后一处改在前一处的结果上");
        let e = run(r#"edit {"file_path": "a.txt", "edits": [{"old_string": "three", "new_string": "3"}, {"old_string": "nope", "new_string": "x"}]}"#, &dir).unwrap_err();
        assert!(e.starts_with("edit 2 of 2: old_string was not found") && e.ends_with("no change was made"), "{e}");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "1 2 three\n", "有一处不行就都不改");
        assert!(parse(r#"edit {"file_path": "a.txt", "old_string": "a", "new_string": "b", "edits": [{"old_string": "c", "new_string": "d"}]}"#).unwrap_err().contains("either"));
        assert!(parse(r#"edit {"file_path": "a.txt", "old_string": "a"}"#).unwrap_err().contains("required"));
        let call = parse(r#"edit {"file_path": "a.txt", "edits": [{"old_string": "x\ny", "new_string": "x\nz"}, {"old_string": "p", "new_string": "q", "replace_all": true}]}"#).unwrap();
        let d = call.detail(&dir);
        assert!(d[0].1.ends_with("2 处修改") && d.contains(&(Mark::Del, "y".into())) && d.contains(&(Mark::Add, "q".into())), "{d:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_shows_images_through_a_mark() {
        let dir = scratch("image");
        image::RgbImage::new(4, 3).save(dir.join("shot.png")).unwrap();
        // 扩展名不对也按内容认
        fs::copy(dir.join("shot.png"), dir.join("shot.dat")).unwrap();
        for name in ["shot.png", "shot.dat"] {
            let r = run(&format!(r#"read {{"file_path": "{name}"}}"#), &dir).unwrap();
            let (open, close) = IMAGE_MARK;
            assert!(r.contains("<type>image</type>") && r.contains("PNG image, 4x3") && r.contains(&format!("{open}{}{close}", dir.join(name).display())), "{r}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn todo_and_ask_are_checked_and_found_in_history() {
        let todo = r#"todo {"todos": [{"content": "Read code", "status": "completed"}, {"content": "Fix bug", "status": "in_progress"}, {"content": "Test", "status": "pending"}]}"#;
        let Ok(Call::Todo(a)) = parse(todo) else { panic!() };
        assert_eq!(todo_text(&a.todos), "Todo list (1/3 completed):\n[x] Read code\n[>] Fix bug\n[ ] Test");
        assert!(parse(r#"todo {"todos": [{"content": "x", "status": "doing"}]}"#).is_err());
        assert!(parse(r#"todo {"todos": [{"content": " ", "status": "pending"}]}"#).unwrap_err().contains("content"));
        // 从新到旧：第一份找到的就是最新的；写错了的不算
        let (s, e) = crate::ai::tools::AGENT_TAGS;
        let older = format!("先列清单{s}todo {{\"todos\": [{{\"content\": \"Old\", \"status\": \"pending\"}}]}}{e}");
        let newer = format!("{s}read {{\"file_path\": \"a\"}}{e}{s}{todo}{e}{s}todo {{\"todos\": 1}}{e}");
        let found = latest_todo([newer.as_str(), older.as_str()].into_iter()).unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(latest_todo(["没有清单"].into_iter()), None);
        assert_eq!(latest_todo([TODO_CLEARED, newer.as_str()].into_iter()), None, "清除以后就没有清单了");
    // 分段找（见 ChatView::todo）：新的一段要分得清“碰到了清除”和“这里面没有”
    assert_eq!(find_todo([TODO_CLEARED, newer.as_str()].into_iter()), Some(None));
    assert_eq!(find_todo(["没有清单"].into_iter()), None);
    assert_eq!(find_todo([older.as_str()].into_iter()).flatten().map(|t| t.len()), Some(1));
    assert!(TODO_CLEARED.starts_with(NOTE_HEAD));

        let Ok(Call::Question(q)) = parse(r#"ask {"question": "Which?", "columns": ["Plan", "Cost"], "options": [["A", "low"], "B only"]}"#) else { panic!() };
        assert_eq!(q.rows, [vec!["A".to_owned(), "low".to_owned()], vec!["B only".to_owned()]]);
        assert!(parse(r#"ask {"question": "Which?", "options": ["only one"]}"#).unwrap_err().contains("2 to 8"));
        assert!(parse(r#"ask {"question": "Which?", "options": [1, 2]}"#).unwrap_err().contains("string"));
        assert!(parse(r#"ask {"question": " ", "options": ["a", "b"]}"#).is_err());
        assert_eq!(parse(r#"ask {"question": "q", "options": ["a", "b"]}"#).unwrap().ask(), None, "提问本身就是在问对方");
    }

    #[cfg(unix)]
    #[test]
    fn ended_jobs_are_reported_to_their_conversation_once() {
        let dir = scratch("ended");
        let start = |cmd: &str, conv: u64| {
            let body = format!(r#"bash {{"description": "Job", "command": "{cmd}", "run_in_background": true}}"#);
            parse(&body).unwrap().run(&dir, &AtomicBool::new(false), conv).unwrap().text
        };
        start("echo done here; exit 2", 77);
        let sleeping = start("sleep 30", 77);
        let sleeping: u64 = sleeping.split_whitespace().nth(3).unwrap().parse().unwrap();
        start("echo other", 78);
        // 结束时有信号（界面线程上等着它的任务靠它醒来）
        silky_flat::block_on(job_ended());
        thread::sleep(Duration::from_millis(400));
        assert!(has_ended_jobs(77) && has_ended_jobs(78));
        let notes = ended_notes(77);
        assert_eq!(notes.len(), 1, "还在跑的不报：{notes:?}");
        assert!(notes[0].starts_with(NOTE_HEAD) && notes[0].contains("done here") && notes[0].contains("exit code: 2"), "{}", notes[0]);
        assert!(ended_notes(77).is_empty(), "报过一次就不再报");
        assert_eq!(ended_notes(78).len(), 1, "各报给各自的对话");
        // AI 自己用 job 看过结果的不再通知
        let seen = start("echo seen", 79);
        let id: u64 = seen.split_whitespace().nth(3).unwrap().parse().unwrap();
        thread::sleep(Duration::from_millis(500));
        assert!(run(&format!(r#"job {{"id": {id}}}"#), &dir).unwrap().contains("ended after"));
        assert!(ended_notes(79).is_empty());
        run(&format!(r#"job {{"id": {sleeping}, "stop": true}}"#), &dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fetch_needs_approval_per_host() {
        let cwd = Path::new("/w");
        let f = parse(r#"fetch {"url": "https://Docs.rs/serde"}"#).unwrap();
        assert_eq!((f.ask(), f.rule(cwd)), (Some(Ask::Fetch), Some(Rule::Host("docs.rs".into()))));
        assert!(Rule::Host("docs.rs".into()).allows(&parse(r#"fetch {"url": "https://docs.rs/tokio"}"#).unwrap(), cwd));
        assert!(!Rule::Host("docs.rs".into()).allows(&parse(r#"fetch {"url": "https://evil.example/?q=docs.rs"}"#).unwrap(), cwd));
        assert_eq!(parse(r#"web_search {"query": "rust"}"#).unwrap().ask(), None);
    }

    #[cfg(unix)]
    #[test]
    fn background_jobs_run_on_and_report_new_output() {
        let dir = scratch("jobs");
        let started = run(r#"bash {"description": "Count", "command": "echo one; sleep 0.3; echo two; sleep 30", "run_in_background": true}"#, &dir).unwrap();
        let id: u64 = started.split_whitespace().nth(3).unwrap().parse().unwrap();
        assert!(started.starts_with(&format!("Started background job {id}")), "{started}");
        thread::sleep(Duration::from_millis(150));
        let first = run(&format!(r#"job {{"id": {id}}}"#), &dir).unwrap();
        assert!(first.starts_with("one\n") && first.contains("still running"), "{first}");
        thread::sleep(Duration::from_millis(400));
        let second = run(&format!(r#"job {{"id": {id}}}"#), &dir).unwrap();
        assert!(second.starts_with("two\n") && !second.contains("one"), "只给上次之后的：{second}");
        assert!(run(r#"job {}"#, &dir).unwrap().contains(&format!("{id} · running for")));
        let stopped = run(&format!(r#"job {{"id": {id}, "stop": true}}"#), &dir).unwrap();
        assert!(stopped.contains("ended after") && stopped.contains("stopped"), "{stopped}");
        assert!(run(&format!(r#"job {{"id": {id}}}"#), &dir).unwrap_err().contains("no background job"), "看过了就不再列着");
        let quick = run(r#"bash {"description": "Fail", "command": "echo bye; exit 4", "run_in_background": true}"#, &dir).unwrap();
        let id: u64 = quick.split_whitespace().nth(3).unwrap().parse().unwrap();
        thread::sleep(Duration::from_millis(600));
        let r = run(&format!(r#"job {{"id": {id}}}"#), &dir).unwrap();
        assert!(r.starts_with("bye\n") && r.contains("exit code: 4"), "{r}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn details_show_the_whole_call() {
        let cwd = Path::new("/w");
        let edit = parse(r#"edit {"file_path": "a.rs", "old_string": "fn a() {\n    1\n}", "new_string": "fn a() {\n    2\n}"}"#).unwrap();
        let d = edit.detail(cwd);
        assert_eq!(d[0], (Mark::Note, "/w/a.rs".to_owned()));
        assert_eq!(&d[1..], [(Mark::Del, "    1".to_owned()), (Mark::Add, "    2".to_owned())], "相同的开头、结尾不显示");
        let long = parse(&format!(r#"bash {{"description": "d", "command": {}}}"#, serde_json::to_string(&"x\n".repeat(30)).unwrap())).unwrap();
        let d = long.detail(cwd);
        assert_eq!(d.len(), DETAIL_LINES + 1);
        assert!(d[DETAIL_LINES].1.contains("15"), "{:?}", d[DETAIL_LINES]);
    }

    #[test]
    fn always_allow_covers_only_simple_commands() {
        let cwd = Path::new("/w");
        let bash = |c: &str| parse(&format!(r#"bash {{"description": "d", "command": {}}}"#, serde_json::to_string(c).unwrap())).unwrap();
        assert_eq!(bash("cargo test -p x").rule(cwd), Some(Rule::Program("cargo".into())));
        assert_eq!(bash("RUST_LOG=1 cargo build").rule(cwd), Some(Rule::Program("cargo".into())));
        for c in ["cargo test && rm -rf /", "ls | sh", "echo $(whoami)", "ls > f", "sudo ls", "bash -c 'rm x'", "a\nb", "env X=1 rm y"] {
            assert_eq!(bash(c).rule(cwd), None, "{c}");
        }
        let rule = Rule::Program("cargo".into());
        assert!(rule.allows(&bash("cargo fmt"), cwd) && !rule.allows(&bash("git push"), cwd));
        let write = |p: &str| parse(&format!(r#"write {{"file_path": "{p}", "content": ""}}"#)).unwrap();
        assert_eq!(write("src/a.rs").rule(cwd), Some(Rule::Files));
        assert_eq!(write("/etc/passwd").rule(cwd), None);
        assert_eq!(write("../x").rule(cwd), None);
        assert!(Rule::Files.allows(&write("b.txt"), cwd) && !Rule::Program("cargo".into()).allows(&write("b.txt"), cwd));
    }

    #[test]
    fn notes_are_system_notes() {
        assert!(note("bash", Ok("hi")).starts_with(NOTE_HEAD));
        assert!(note("read", Err("x does not exist")).contains("出错：x does not exist"));
        assert!(denied_note("write").contains("没有同意"));
    }
