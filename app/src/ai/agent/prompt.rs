//! 提示词：各工具的说明与用法指引，按 harness 的顺序拼成系统提示词。

use std::path::Path;

use crate::ai::tools::NOTE_HEAD;
use crate::data::store::AgentMode;

use super::*;

/// 运行命令的工具叫什么：Windows 上是 PowerShell
#[cfg(windows)]
pub(crate) const SHELL_TOOL: &str = "powershell";
#[cfg(target_os = "android")]
pub(crate) const SHELL_TOOL: &str = "shell";
#[cfg(not(any(windows, target_os = "android")))]
pub(crate) const SHELL_TOOL: &str = "bash";

/// 各工具的用法指引：harness 里每个工具注册的 system-prompt section，按 SECTION_ORDERS 排
/// （TOOL_BASH、TOOL_READ、TOOL_WRITE、TOOL_EDIT、TOOL_GLOB、TOOL_GREP）
pub(super) const GUIDANCE: [&str; 7] = [
    "Check the [exit code: N] marker on every bash result; investigate failures before moving on. Start servers, watchers and other long-running commands with run_in_background, then check them with job.",
    "Use the read tool — not shell commands like cat, sed, head, or tail — to inspect text files. Use offset and limit to read a line range or continue a large file. read also shows you image files (screenshots, photos, charts).",
    "Read an existing file before overwriting it with write and prefer edit for targeted changes.",
    "Read a file before editing it unless you just created or edited it in this session. To change several places in one file, pass them all in one edit call with edits.",
    "Use the glob tool — not shell find — to discover files by path pattern.",
    "Use the grep tool — not shell grep or rg — to search file contents. Use read on a matched file when you need surrounding context.",
    "Use fetch — not curl or wget — to read a web page; it returns the page as plain text.",
];

/// 设置里配好了联网搜索才有 web_search
pub(super) const SEARCH_GUIDANCE: &str = "Use web_search to look things up on the web, then fetch the most relevant results.";

/// 只给主 AI 的用法指引（子代理没有 todo、ask）
pub(super) const MAIN_GUIDANCE: [&str; 2] = [
    "For work with three or more steps, keep a todo list with the todo tool: write it before you start, keep exactly one item in_progress, and mark items completed as soon as they are done. The current list is shown to you in every request.",
    "When there are several reasonable approaches and the choice belongs to the user (it changes what gets built, costs or risks something), present them with ask instead of guessing. Do not ask about things you can decide or find out yourself.",
];

/// 一个参数：名字、类型、必填、说明
type Param = (&'static str, &'static str, bool, String);

/// 工具的说明与参数（harness 的工具定义）
pub(super) fn tool_docs() -> Vec<(&'static str, String, Vec<Param>)> {
    let s = |t: &str| t.to_owned();
    #[cfg(target_os = "android")]
    let run = if crate::ai::linux::runner().is_some() {
        "Execute a command in the Linux environment (`bash -c` when bash is installed, otherwise `sh -c`)"
    } else {
        "Execute a command with the Android system shell (`/system/bin/sh -c`, mksh)"
    };
    #[cfg(not(any(windows, target_os = "android")))]
    let run = "Execute a bash command (`bash -c`)";
    #[cfg(not(windows))]
    let shell = format!("{run} and return its stdout/stderr. \
               Each call runs in a fresh shell; pass `workdir` instead of using `cd`. \
               Long output is truncated to its tail; the full output is saved to a file whose path is reported when available. \
               Provide `description` before `command` in the arguments. \
               Before any delete or move, verify that the resolved absolute target path is the intended one; never run it against a computed path you have not checked. \
               An unset variable expands to an empty string, so guard variables in such paths with `${{VAR:?}}`.");
    #[cfg(windows)]
    let shell = s("Execute a Windows PowerShell command and return its stdout/stderr. \
               Each call runs in a fresh PowerShell session; pass `workdir` instead of using `cd`/`Set-Location`. \
               Long output is truncated to its tail; the full output is saved to a file whose path is reported when available. \
               Provide `description` before `command` in the arguments. Use PowerShell syntax and cmdlets, not bash. \
               Before any delete or move, verify that the resolved absolute target path is the intended one; never run it against a computed path you have not checked. \
               An unset variable expands to `$null`, so check variables used in such paths before running Remove-Item.");
    vec![
        (
            SHELL_TOOL,
            shell,
            vec![
                ("description", "string", true, s("Clear, concise description of what this command does in active voice, 5-10 words (shown in the UI). Examples: \"ls\" → \"List files in current directory\"; \"git status\" → \"Show working tree status\"; \"npm install\" → \"Install package dependencies\".")),
                ("command", "string", true, format!("The {SHELL_TOOL} command to execute.")),
                ("timeoutMs", "number", false, format!("Timeout in milliseconds. The executor applies its configured default ({BASH_DEFAULT_TIMEOUT_MS}) and cap ({BASH_MAX_TIMEOUT_MS}), and kills the command on expiry. Ignored with run_in_background.")),
                ("workdir", "string", false, s("Working directory for this command. Defaults to the session workspace; a relative path is resolved against it.")),
                ("run_in_background", "boolean", false, format!("Start the command and return at once with a job id instead of waiting for it; it keeps running (no timeout) until it exits or you stop it with job. When it ends you are told, with its last output, unless you already read that with job. Use it for servers, watchers and long builds. At most {MAX_JOBS} running at a time.")),
            ],
        ),
        (
            "read",
            s("Read a UTF-8 text file and return line-numbered content. An image file (PNG, JPEG, GIF, WebP, BMP) is shown to you as the image itself, when the model accepts images."),
            vec![
                ("file_path", "string", true, s("Path to read, resolved by the filesystem backend.")),
                ("offset", "number", false, s("1-based first line to return. Defaults to 1.")),
                ("limit", "number", false, format!("Maximum number of lines to return. Defaults to {READ_LIMIT}.")),
            ],
        ),
        (
            "write",
            s("Create or fully replace a UTF-8 text file."),
            vec![
                ("file_path", "string", true, s("Path to write, resolved by the filesystem backend. Provide `file_path` before `content` in the arguments.")),
                ("content", "string", true, s("Full UTF-8 text content to write.")),
            ],
        ),
        (
            "edit",
            s("Edit an existing UTF-8 text file by replacing literal text. Give either old_string/new_string for one change, or edits for several changes to the same file."),
            vec![
                ("file_path", "string", true, s("Path to edit, resolved by the filesystem backend. Provide `file_path` before `old_string` and `new_string` in the arguments.")),
                ("old_string", "string", false, s("Literal text to replace.")),
                ("new_string", "string", false, s("Literal replacement text. Use an empty string to delete the match.")),
                ("replace_all", "boolean", false, s("Replace all matches. Defaults to false; when false, old_string must appear exactly once.")),
                ("edits", "array", false, s("Several changes as [{\"old_string\": ..., \"new_string\": ..., \"replace_all\": false}, ...], applied in order, each to the result of the previous one. Either all of them are applied or none (the file is left unchanged when any one fails).")),
            ],
        ),
        (
            "glob",
            format!(
                "Find files, not directories, whose paths match a glob pattern, including hidden and ignored files. \
                 Returns up to {GLOB_MAX_RESULTS} paths in modification-time order; a larger result is cut to the newest {GLOB_MAX_RESULTS} and reports the total."
            ),
            vec![
                ("pattern", "string", true, s("Glob pattern to match file paths against (e.g. \"**/*.ts\", \"src/**/*.test.js\"). A pattern with no \"/\" matches the basename at any depth, so \"*\" and \"*.ts\" both search the whole tree; include a separator to anchor the depth.")),
                ("path", "string", false, s("Directory to search in. Defaults to the session workspace; a relative path resolves against it.")),
            ],
        ),
        (
            "grep",
            format!(
                "Search file contents with a ripgrep regular expression. Returns matching lines with line numbers, grouped by file. \
                 Returns up to {GREP_MAX_MATCHES} matches; a larger result reports the total."
            ),
            vec![
                ("pattern", "string", true, s("Regular expression to search for (ripgrep syntax).")),
                ("path", "string", false, s("File or directory to search. Defaults to the session workspace; a relative path resolves against it.")),
                ("include", "string", false, s("One glob filter for which files to search (e.g. \"*.ts\", \"*.{js,jsx}\"). Not a list; negation is not supported.")),
            ],
        ),
        (
            "fetch",
            format!(
                "Fetch a web page over HTTP(S) and return its text: HTML is converted to plain text with links kept as [text](url), JSON and other text come back as they are, \
                 and an image is shown to you. Up to {} KB of text is returned; a longer page is saved to a file whose path is reported, read it with offset to continue.",
                crate::ai::web::FETCH_MAX_TEXT / 1024
            ),
            vec![
                ("url", "string", true, s("Absolute http:// or https:// URL.")),
                ("render", "boolean", false, s("Run the page's JavaScript in a headless browser first. Pages that come back almost empty but full of scripts are rendered automatically; set this when the text you got is clearly missing content that the browser would show.")),
            ],
        ),
        (
            "job",
            s("Check on commands started with run_in_background. With no id, lists the jobs. With id, returns the job's output since the last check and whether it is still running; with stop, kills it and its child processes."),
            vec![
                ("id", "number", false, s("Job id returned when the command was started.")),
                ("stop", "boolean", false, s("Stop the job. Defaults to false.")),
            ],
        ),
    ]
}

/// 联网搜索（设置里配好了搜索服务才有）
pub(super) fn search_doc() -> (&'static str, String, Vec<Param>) {
    (
        "web_search",
        "Search the web with the search service the user configured and return the top results (title, URL, snippet).".to_owned(),
        vec![("query", "string", true, "What to search for, written as you would type it into a search engine.".to_owned())],
    )
}

/// todo、ask：只给主 AI（子代理做完就交汇报，不跟对方说话）
pub(super) fn main_docs() -> [(&'static str, String, Vec<Param>); 2] {
    let s = |t: &str| t.to_owned();
    [
        (
            "todo",
            format!(
                "Write the task list for the current work, replacing the previous one. The user sees it above the input box, and it is shown to you in every request, \
                 so it survives a long context. At most {TODO_MAX} items."
            ),
            vec![("todos", "array", true, s("The whole list in order: [{\"content\": \"Run the tests\", \"status\": \"pending\"}, ...]; status is pending, in_progress or completed."))],
        ),
        (
            "ask",
            format!(
                "Ask the user to choose between approaches. The options are shown as a table above the input box; the user taps one, or types a different approach of their own in the last row. \
                 The answer comes back as the result. {ASK_MIN_ROWS}-{ASK_MAX_ROWS} options, at most {ASK_MAX_COLS} columns."
            ),
            vec![
                ("question", "string", true, s("The decision to make, in one sentence.")),
                ("columns", "array", false, s("Column headings, e.g. [\"Approach\", \"How\", \"Cost\"]. The first column names the option.")),
                ("options", "array", true, s("One row per option: an array of cells matching columns, or a plain string for a one-column table. Put your recommendation first and say so in its cells.")),
            ],
        ),
    ]
}

/// task 工具（只给主 AI，子代理不能再派子代理）
pub(super) fn task_doc() -> (&'static str, String, Vec<Param>) {
    let s = |t: &str| t.to_owned();
    (
        "task",
        s("Delegate a self-contained piece of work to a sub-agent. It has the same local tools as you (except task) and a fresh, empty context: \
           it cannot see this conversation, so the prompt must contain everything it needs. It works on its own until done and returns one final report; \
           you see only that report, not its steps. Use it for broad searches, investigations, or independent changes that would otherwise fill your context. \
           Several task calls in one reply run in parallel. Its commands and file changes need approval the same way yours do."),
        vec![
            ("description", "string", true, s("Short (3-6 words) summary of the task, shown in the UI.")),
            ("prompt", "string", true, s("The full task: goal, relevant paths, constraints, and exactly what to report back.")),
        ],
    )
}

/// 这台电脑是什么系统（提示词里的一句）：命令的写法因系统而异
pub(super) fn os_line() -> std::borrow::Cow<'static, str> {
    // 手机上装了 Linux 环境时命令在它里面运行
    if let Some(i) = crate::ai::linux::home().and_then(|h| h.installed()) {
        return crate::ai::linux::os_line(&i).into();
    }
    os_line_builtin().into()
}

pub(super) fn os_line_builtin() -> &'static str {
    if cfg!(windows) {
        "Operating system: Windows. Commands run in PowerShell; paths use backslashes (forward slashes also work in the file tools)."
    } else if cfg!(target_os = "android") {
        "Operating system: Android. Commands run in /system/bin/sh (mksh) with the toybox userland: there is no bash, python, git or package manager, \
         and options may differ from GNU (run `toybox` to list the commands). Shared storage is /storage/emulated/0 (also /sdcard): it is mounted noexec, \
         so run scripts as `sh script.sh`; chmod and symlinks do not work there, and Android/data and Android/obb cannot be accessed. \
         If paths there fail with permission denied, the user has not granted \"All files access\": ask them to turn it on in Silky's settings under Local agent."
    } else if cfg!(target_os = "macos") {
        "Operating system: macOS. Commands run in bash with the BSD userland (e.g. `sed -i ''`, `stat -f`, no GNU-only long options)."
    } else {
        "Operating system: Linux. Commands run in bash with the GNU userland."
    }
}

/// 这次能用的工具：(名字, 说明, 参数)
pub(super) fn docs(sub: bool, search: bool) -> impl Iterator<Item = (&'static str, String, Vec<Param>)> {
    let main = if sub { Vec::new() } else { std::iter::once(task_doc()).chain(main_docs()).collect() };
    tool_docs().into_iter().chain(search.then(search_doc)).chain(main)
}

/// 走接口原生调用时随请求发出的工具说明（参数写成 JSON Schema）
pub(crate) fn tool_specs(sub: bool, search: bool) -> Vec<crate::ai::native::ToolSpec> {
    docs(sub, search)
        .map(|(name, description, params)| crate::ai::native::ToolSpec { name: name.to_owned(), description, schema: crate::ai::native::schema_of(&params) })
        .collect()
}

/// 发给 AI 的说明。start、end：设置里的标记写法；cwd：工作目录；mode：运行命令、写文件怎么放行；
/// sub：这是给子代理的（没有 task、todo、ask，做完了交一份汇报）；search：设置里配好了联网搜索；
/// native：工具走接口原生的函数调用（工具的说明随请求另外发，这里不列，也不讲标记的写法）
pub(crate) fn prompt(start: &str, end: &str, cwd: &Path, mode: AgentMode, sub: bool, search: bool, native: bool) -> String {
    let mut p = if native {
        format!(
            "【本地 Agent 工具】\n\
             你可以在对方的电脑上使用本地工具：它们以函数调用（function calling）的形式提供给你，参数按各工具的说明填写。\n\
             - 程序执行后把结果交给你，你看了结果再接着做，直到把事情做完；\n\
             - 一次可以调用几个工具，它们同时执行；后一步要用前一步的结果时，等结果回来再调用；\n\
             - 不要在正文里用文字写工具调用，也不要复述调用的参数。\n{}",
            if sub {
                "- 你是主 AI 派出来的子代理：看不到主 AI 和对方的对话，也不能向对方提问；做完时写一份汇报（做了什么、发现了什么、改了哪些文件、还有什么没做完），不再调用工具。\n"
            } else {
                "- 需要读很多文件、在大范围里找东西，或者有几件互不相干的事时，可以用 task 交给子代理去做，你只看它的汇报。\n"
            }
        )
    } else if sub {
        format!(
            "【子代理】\n\
             你是主 AI 派出来的子代理，在对方的电脑上用下面这些本地工具独立完成交给你的一项任务。你看不到主 AI 和对方的对话，也不能向对方提问。\n\
             写法：{start}工具名 {{JSON 参数}}{end}，例如 {start}read {{\"file_path\": \"README.md\"}}{end}。\n\
             - 程序执行后，结果会以 {NOTE_HEAD} 的形式交给你，你看了结果再接着做；\n\
             - 一次回复里可以调用几个工具，它们同时执行；后一步要用前一步的结果时，等结果回来再调用；\n\
             - 参数写成一个 JSON 对象，字符串里的换行、引号、反斜杠要转义；\n\
             - 做完时写一份不带工具标记的汇报：做了什么、发现了什么、改了哪些文件、还有什么没做完。这份汇报就是你的最后一条回复。\n"
        )
    } else {
        format!(
            "【本地 Agent 工具】\n\
             你可以在对方的电脑上使用下面这些本地工具。写法：{start}工具名 {{JSON 参数}}{end}，例如 {start}read {{\"file_path\": \"README.md\"}}{end}。\n\
             - 程序执行后，结果会以 {NOTE_HEAD} 的形式交给你，你看了结果再接着做，直到把事情做完；\n\
             - 一次回复里可以调用几个工具，它们同时执行；后一步要用前一步的结果时，等结果回来再调用；\n\
             - 标记本身对方看不到，不要在正文里复述标记；参数写成一个 JSON 对象，字符串里的换行、引号、反斜杠要转义；\n\
             - 需要读很多文件、在大范围里找东西，或者有几件互不相干的事时，可以用 task 交给子代理去做，你只看它的汇报。\n"
        )
    };
    match mode {
        AgentMode::Ask => p.push_str("- 运行命令、写入和修改文件、访问网页要先经对方同意；对方拒绝时结果会告诉你。\n"),
        AgentMode::Review => p.push_str("- 运行命令、写入和修改文件、访问网页要先经一个审核 AI（必要时是对方本人）同意；被拒绝时结果里有理由。\n"),
        AgentMode::Full => {}
    }
    p.push('\n');
    let guidance = GUIDANCE.iter().chain(search.then_some(&SEARCH_GUIDANCE)).chain(if sub { &[][..] } else { &MAIN_GUIDANCE[..] });
    for g in guidance {
        p.push_str(g);
        p.push_str("\n\n");
    }
    // session/working-directory 的 runtime context：路径按 JSON 字符串写
    let dir = serde_json::to_string(&cwd.display().to_string()).unwrap_or_default();
    p.push_str(&format!("Current runtime context. This snapshot supersedes earlier runtime-context snapshots.\n\n{}\n\nCurrent working directory: {dir}.\n", os_line()));
    if native {
        return p;
    }
    p.push_str("\nTools:\n");
    for (name, desc, params) in docs(sub, search) {
        p.push_str(&format!("\n## {name}\n{desc}\nParameters:\n"));
        for (pn, ty, required, pd) in params {
            p.push_str(&format!("- {pn} ({ty}{}): {pd}\n", if required { ", required" } else { "" }));
        }
    }
    p
}
