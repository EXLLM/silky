//! 调用：工具标记的解析、各工具的参数、执行的入口，以及结果交回给 AI 时的通知格式。

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::ai::diff::FileDiff;
use crate::ai::tools::NOTE_HEAD;
use crate::data::store::{CallLog, CallOutcome};
use crate::i18n::{tr, trf};

use super::*;

/// 结果交给 AI 时最多多少个字：每个工具自己有上限，这里只兜底
pub(super) const MAX_NOTE: usize = 64 * 1024;
/// 输入框上方那一条最多显示多少个字
pub(super) const MAX_CHIP: usize = 200;
/// 确认条展开后最多显示几行、每行最多多少个字
pub(super) const DETAIL_LINES: usize = 16;
pub(super) const DETAIL_LINE_CHARS: usize = 240;
/// 调用记录里结果的开头留几行
pub(super) const LOG_LINES: usize = 3;
/// 调用记录里留下的结果（那一行点开后列出来）：开头、结尾各几行，每行最多多少个字，合计最多多少字节
pub(super) const OUT_HEAD: usize = 40;
pub(super) const OUT_TAIL: usize = 30;
pub(super) const OUT_LINE_CHARS: usize = 400;
pub(super) const OUT_MAX_BYTES: usize = 12 * 1024;
/// 调用记录里留下的完整命令最多多少字节
pub(super) const CMD_MAX_BYTES: usize = 4 * 1024;

/// 任务清单最多几项
pub(super) const TODO_MAX: usize = 30;
/// 请对方选的表格：最少、最多几个方案，最多几列，一格最多多少个字
pub(super) const ASK_MIN_ROWS: usize = 2;
pub(super) const ASK_MAX_ROWS: usize = 8;
pub(super) const ASK_MAX_COLS: usize = 6;
pub(super) const ASK_MAX_CELL: usize = 400;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BashArgs {
    pub(super) description: String,
    pub(super) command: String,
    #[serde(default, rename = "timeoutMs")]
    pub(super) timeout_ms: Option<f64>,
    #[serde(default)]
    pub(super) workdir: Option<String>,
    #[serde(default)]
    run_in_background: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadArgs {
    pub(super) file_path: String,
    #[serde(default)]
    pub(super) offset: Option<f64>,
    #[serde(default)]
    pub(super) limit: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteArgs {
    pub(super) file_path: String,
    pub(super) content: String,
}

/// edit：一处修改（old_string、new_string），或者几处（edits），二选一
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditArgs {
    pub(super) file_path: String,
    #[serde(default)]
    old_string: Option<String>,
    #[serde(default)]
    new_string: Option<String>,
    #[serde(default)]
    replace_all: bool,
    #[serde(default)]
    pub(super) edits: Vec<Change>,
}

/// 一处修改
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    pub(super) old_string: String,
    pub(super) new_string: String,
    #[serde(default)]
    pub(super) replace_all: bool,
}

impl EditArgs {
    /// 两种写法统一成几处修改（写法不对的在解析时就报出来，不等对方点了允许）
    fn normalize(mut self) -> Result<Self, String> {
        match (self.old_string.take(), self.new_string.take(), self.edits.is_empty()) {
            (Some(old_string), Some(new_string), true) => self.edits.push(Change { old_string, new_string, replace_all: self.replace_all }),
            (None, None, false) => {}
            (_, _, false) => return Err("give either edits or old_string/new_string, not both".to_owned()),
            _ => return Err("old_string and new_string are required (or pass edits)".to_owned()),
        }
        Ok(self)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FetchArgs {
    pub(crate) url: String,
    /// 先在浏览器里跑一遍脚本（见 web.rs）
    #[serde(default)]
    pub(crate) render: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchArgs {
    pub(crate) query: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobArgs {
    #[serde(default)]
    pub(super) id: Option<f64>,
    #[serde(default)]
    pub(super) stop: bool,
}

/// 任务清单的一项
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TodoItem {
    pub(crate) content: String,
    pub(crate) status: TodoStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TodoArgs {
    pub(crate) todos: Vec<TodoItem>,
}

/// 请对方选的表格。options 的一行可以是几格，也可以只是一句话（一列的表格）
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AskArgs {
    pub(crate) question: String,
    #[serde(default)]
    pub(crate) columns: Vec<String>,
    options: Vec<Value>,
    /// 整理好的各行（解析时由 options 得来）
    #[serde(skip)]
    pub(crate) rows: Vec<Vec<String>>,
}

impl AskArgs {
    fn normalize(mut self) -> Result<Self, String> {
        let clean = |s: &str| one_line(s, ASK_MAX_CELL);
        if self.question.trim().is_empty() {
            return Err("question must not be empty".to_owned());
        }
        if !(ASK_MIN_ROWS..=ASK_MAX_ROWS).contains(&self.options.len()) {
            return Err(format!("give {ASK_MIN_ROWS} to {ASK_MAX_ROWS} options, got {}", self.options.len()));
        }
        if self.columns.len() > ASK_MAX_COLS {
            return Err(format!("at most {ASK_MAX_COLS} columns"));
        }
        for o in std::mem::take(&mut self.options) {
            let row: Vec<String> = match o {
                Value::String(s) => vec![clean(&s)],
                Value::Array(cells) => cells.iter().map(|c| c.as_str().map(clean).unwrap_or_else(|| clean(&c.to_string()))).collect(),
                _ => return Err("each option must be a string or an array of strings".to_owned()),
            };
            if row.is_empty() || row[0].is_empty() {
                return Err("each option needs a name in its first cell".to_owned());
            }
            self.rows.push(row.into_iter().take(ASK_MAX_COLS).collect());
        }
        self.columns = self.columns.iter().map(|c| clean(c)).collect();
        Ok(self)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GlobArgs {
    pub(super) pattern: String,
    #[serde(default)]
    pub(super) path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskArgs {
    pub(crate) description: String,
    pub(crate) prompt: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrepArgs {
    pub(super) pattern: String,
    #[serde(default)]
    pub(super) path: Option<String>,
    #[serde(default)]
    pub(super) include: Option<String>,
}

/// 一次本地工具调用
#[derive(Debug)]
pub(crate) enum Call {
    Bash(BashArgs),
    Read(ReadArgs),
    Write(WriteArgs),
    Edit(EditArgs),
    Glob(GlobArgs),
    Grep(GrepArgs),
    Job(JobArgs),
    /// 下面几个要用到网络、界面，不在这里执行（见 view/chat/turn.rs 的 start_agent、run_agent）
    Fetch(FetchArgs),
    Search(SearchArgs),
    /// 交给子代理（见 start_task）
    Task(TaskArgs),
    Todo(TodoArgs),
    /// 请对方选：等对方在输入框上方的表格里选好（见 turn.rs 的 answer_question）
    Question(AskArgs),
}

/// 要对方确认的是哪一种（界面上的说法见 view/chat/input_view.rs）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Run,
    Write,
    Edit,
    /// 访问网页：地址里可以带上读到的任何东西，发到哪台主机都行
    Fetch,
}

/// 把标记夹着的内容解析成一次调用：工具名后面跟着 JSON 参数。解析不了的返回给 AI 看的原因
pub(crate) fn parse(body: &str) -> Result<Call, String> {
    let body = body.trim();
    let (name, json) = match body.find('{') {
        Some(i) => (body[..i].trim(), body[i..].trim()),
        None => (body, ""),
    };
    let name = name.trim_end_matches(':').trim();
    let args = if json.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_str::<Value>(json) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => return Err("参数要写成一个 JSON 对象".to_owned()),
            Err(e) => return Err(format!("参数不是合法的 JSON：{e}")),
        }
    };
    fn args_of<T: DeserializeOwned>(v: Value) -> Result<T, String> {
        serde_json::from_value(v).map_err(|e| format!("参数不对：{e}"))
    }
    let call = match name {
        "bash" | "powershell" | "shell" => Call::Bash(args_of(args)?),
        "read" => Call::Read(args_of(args)?),
        "write" => Call::Write(args_of(args)?),
        "edit" => Call::Edit(args_of::<EditArgs>(args)?.normalize()?),
        "glob" => Call::Glob(args_of(args)?),
        "grep" => Call::Grep(args_of(args)?),
        "job" => Call::Job(args_of(args)?),
        "fetch" => Call::Fetch(args_of(args)?),
        "web_search" => Call::Search(args_of(args)?),
        "task" => Call::Task(args_of(args)?),
        "todo" => Call::Todo(check_todo(args_of(args)?)?),
        "ask" => Call::Question(args_of::<AskArgs>(args)?.normalize()?),
        "" => return Err("没有写工具名".to_owned()),
        other => return Err(format!("没有叫 {other} 的本地工具（可以用的有 {SHELL_TOOL}、read、write、edit、glob、grep、fetch、web_search、job、task、todo、ask）")),
    };
    Ok(call)
}

pub(super) fn check_todo(a: TodoArgs) -> Result<TodoArgs, String> {
    if a.todos.len() > TODO_MAX {
        return Err(format!("at most {TODO_MAX} items"));
    }
    if a.todos.iter().any(|t| t.content.trim().is_empty()) {
        return Err("every item needs content".to_owned());
    }
    Ok(a)
}

/// 任务清单交给 AI 的样子（每次请求都带着，见 view/mod.rs 的 request_reply），也是 todo 的结果
pub(crate) fn todo_text(items: &[TodoItem]) -> String {
    let done = items.iter().filter(|t| t.status == TodoStatus::Completed).count();
    let mut out = format!("Todo list ({done}/{} completed):", items.len());
    for t in items {
        let mark = match t.status {
            TodoStatus::Completed => "[x]",
            TodoStatus::InProgress => "[>]",
            TodoStatus::Pending => "[ ]",
        };
        out.push_str(&format!("\n{mark} {}", one_line(&t.content, 300)));
    }
    out
}

/// 对方在输入框上方点了“清除”：记进上下文的通知。找清单时碰到它就是没有清单（见 latest_todo）
pub(crate) const TODO_CLEARED: &str = "[系统通知] 对方把任务清单清掉了：之前那份不用再管；接下来有需要再用 todo 写一份新的。";

/// 对话里最近一次写下的任务清单：从后往前找本地工具调用里的 todo，先碰到对方清除清单的通知就是没有。texts 从新到旧
pub(crate) fn latest_todo<'a>(texts: impl Iterator<Item = &'a str>) -> Option<Vec<TodoItem>> {
    find_todo(texts).flatten()
}

/// 同 latest_todo，但分得清有没有定论：Some(Some) 找到了清单，Some(None) 先碰到了清除的通知，None 这些里面都没有
/// （更早的内容接着找，见 ChatView::todo）
pub(crate) fn find_todo<'a>(texts: impl Iterator<Item = &'a str>) -> Option<Option<Vec<TodoItem>>> {
    let (start, end) = (crate::ai::tools::AGENT_TAGS.0, crate::ai::tools::AGENT_TAGS.1);
    for text in texts {
        if text == TODO_CLEARED {
            return Some(None);
        }
        if !text.contains(start) {
            continue;
        }
        let (_, calls) = crate::ai::subagent::split(text, start, end);
        if let Some(Call::Todo(a)) = calls.iter().rev().filter(|b| name_in(b) == "todo").find_map(|b| parse(b).ok()) {
            return Some(Some(a.todos));
        }
    }
    None
}

/// 通知里、界面上怎么称呼没解析出来的调用：标记里写的工具名
pub(crate) fn name_in(body: &str) -> &str {
    body.trim().split(['{', ' ', '\n', ':']).next().unwrap_or_default()
}

/// 一行、最多 max 个字
pub(crate) fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &flat[..i]),
        None => flat,
    }
}

impl Call {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Call::Bash(_) => SHELL_TOOL,
            Call::Read(_) => "read",
            Call::Write(_) => "write",
            Call::Edit(_) => "edit",
            Call::Glob(_) => "glob",
            Call::Grep(_) => "grep",
            Call::Job(_) => "job",
            Call::Fetch(_) => "fetch",
            Call::Search(_) => "web_search",
            Call::Task(_) => "task",
            Call::Todo(_) => "todo",
            Call::Question(_) => "ask",
        }
    }

    /// 执行前要不要先问对方（设置里要求确认时）：会改动东西的、会把东西发出去的才问。
    /// 搜索只发给对方自己配的搜索服务；ask 本来就是在问对方
    pub(crate) fn ask(&self) -> Option<Ask> {
        match self {
            Call::Bash(_) => Some(Ask::Run),
            Call::Write(_) => Some(Ask::Write),
            Call::Edit(_) => Some(Ask::Edit),
            Call::Fetch(_) => Some(Ask::Fetch),
            Call::Read(_) | Call::Glob(_) | Call::Grep(_) | Call::Job(_) | Call::Search(_) | Call::Task(_) | Call::Todo(_) | Call::Question(_) => None,
        }
    }

    /// 输入框上方那一条显示的内容：确认时是命令或路径，执行中是在做什么（bash 用 AI 写的 description）
    pub(crate) fn shown(&self, asking: bool) -> String {
        let text = match self {
            Call::Bash(a) if asking => a.command.clone(),
            Call::Bash(a) => a.description.clone(),
            Call::Write(a) if asking => a.file_path.clone(),
            Call::Edit(a) if asking => a.file_path.clone(),
            Call::Fetch(a) if asking => a.url.clone(),
            Call::Read(a) => format!("Read {}", a.file_path),
            Call::Write(a) => format!("Write {}", a.file_path),
            Call::Edit(a) => format!("Edit {}", a.file_path),
            Call::Glob(a) => format!("Glob {}", a.pattern),
            Call::Grep(a) => format!("Grep {}", a.pattern),
            Call::Fetch(a) => format!("Fetch {}", a.url),
            Call::Search(a) => format!("Search {}", a.query),
            Call::Task(a) => a.description.clone(),
            Call::Job(_) | Call::Todo(_) | Call::Question(_) => self.what(),
        };
        one_line(&text, MAX_CHIP)
    }

    /// 调用记录里“做了什么”那一句
    pub(crate) fn what(&self) -> String {
        let text = match self {
            Call::Bash(a) => &a.command,
            Call::Read(a) => &a.file_path,
            Call::Write(a) => &a.file_path,
            Call::Edit(a) => &a.file_path,
            Call::Glob(a) => &a.pattern,
            Call::Grep(a) => &a.pattern,
            Call::Fetch(a) => &a.url,
            Call::Search(a) => &a.query,
            Call::Task(a) => &a.description,
            Call::Question(a) => &a.question,
            Call::Job(a) => {
                return match (a.id, a.stop) {
                    (None, _) => "list".to_owned(),
                    (Some(id), false) => format!("#{id}"),
                    (Some(id), true) => format!("stop #{id}"),
                };
            }
            Call::Todo(a) => {
                let doing = a.todos.iter().find(|t| t.status == TodoStatus::InProgress).map_or("", |t| t.content.as_str());
                let done = a.todos.iter().filter(|t| t.status == TodoStatus::Completed).count();
                return one_line(&format!("{done}/{} {doing}", a.todos.len()), MAX_CHIP);
            }
        };
        one_line(text, MAX_CHIP)
    }

    /// 确认条展开后显示的内容：完整的命令；写入的是哪个文件、开头几行；修改的前后对照
    pub(crate) fn detail(&self, cwd: &Path) -> Vec<(Mark, String)> {
        let (mut out, mut cut) = (Vec::new(), 0usize);
        let mut push = |mark: Mark, text: &str| {
            for line in text.lines() {
                if out.len() >= DETAIL_LINES {
                    cut += 1;
                    continue;
                }
                out.push((mark, one_line_keep(line, DETAIL_LINE_CHARS)));
            }
        };
        match self {
            Call::Bash(a) => {
                push(Mark::Plain, &a.command);
                let dir = resolve(cwd, a.workdir.as_deref().unwrap_or("."));
                push(Mark::Note, &format!("@ {}", dir.display()));
                if a.run_in_background {
                    push(Mark::Note, tr("在后台运行，不等它结束"));
                }
            }
            Call::Write(a) => {
                let path = resolve(cwd, &a.file_path);
                let (path_exists, lines) = (path.exists(), a.content.lines().count());
                let (path, lines) = (path.display().to_string(), lines.to_string());
                let head = if path_exists { trf("覆盖 {} · {} 行", &[&path, &lines]) } else { trf("新建 {} · {} 行", &[&path, &lines]) };
                push(Mark::Note, &head);
                push(Mark::Add, &a.content);
            }
            Call::Edit(a) => {
                let path = resolve(cwd, &a.file_path);
                let path = path.display().to_string();
                push(Mark::Note, &if a.edits.len() > 1 { trf("{} · {} 处修改", &[&path, &a.edits.len()]) } else { path });
                for c in &a.edits {
                    if c.replace_all {
                        push(Mark::Note, tr("全部替换"));
                    }
                    let (old, new) = trim_common(&c.old_string, &c.new_string);
                    push(Mark::Del, &old);
                    push(Mark::Add, &new);
                }
            }
            Call::Fetch(a) => push(Mark::Plain, &a.url),
            _ => push(Mark::Plain, &self.what()),
        }
        if cut > 0 {
            out.push((Mark::Note, trf("…（后面还有 {} 行）", &[&cut])));
        }
        out
    }

    /// 交给审核 AI 看的完整描述（太长的截掉）
    pub(crate) fn review_text(&self, cwd: &Path) -> String {
        let cut = |t: &str| cut_bytes(t, 6000).to_owned();
        match self {
            Call::Bash(a) => {
                let dir = resolve(cwd, a.workdir.as_deref().unwrap_or("."));
                let bg = if a.run_in_background { "（在后台运行，不等它结束）" } else { "" };
                format!("工具：{SHELL_TOOL}（运行命令）{bg}\n工作目录：{}\n说明：{}\n命令：\n{}", dir.display(), a.description, cut(&a.command))
            }
            Call::Write(a) => {
                let path = resolve(cwd, &a.file_path);
                let head = if path.exists() { "覆盖已有文件" } else { "新建文件" };
                format!("工具：write（{head}）\n路径：{}\n内容：\n{}", path.display(), cut(&a.content))
            }
            Call::Edit(a) => {
                let path = resolve(cwd, &a.file_path);
                let mut out = format!("工具：edit（修改文件）\n路径：{}", path.display());
                let per = 6000 / a.edits.len().max(1);
                for c in &a.edits {
                    out.push_str(&format!("\n原文：\n{}\n改成：\n{}", cut_bytes(&c.old_string, per), cut_bytes(&c.new_string, per)));
                }
                out
            }
            Call::Fetch(a) => format!("工具：fetch（访问网页：地址会发给那台主机）\n地址：{}", cut(&a.url)),
            _ => format!("工具：{}\n{}", self.name(), self.what()),
        }
    }

    /// “总是允许”按钮放行的范围：同一个程序的简单命令，工作目录里的写入、修改，或者同一台主机上的网页。
    /// 带着串联、管道、重定向、命令替换的命令不给：前半截是 ls、后半截可以是什么都行
    pub(crate) fn rule(&self, cwd: &Path) -> Option<Rule> {
        match self {
            Call::Bash(a) => program_of(&a.command).map(Rule::Program),
            Call::Write(WriteArgs { file_path, .. }) | Call::Edit(EditArgs { file_path, .. }) => {
                resolve(cwd, file_path).starts_with(cwd).then_some(Rule::Files)
            }
            Call::Fetch(a) => crate::ai::web::host_of(&a.url).map(Rule::Host),
            _ => None,
        }
    }

    /// 这次调用的记录（结果、出错的原因或拒绝的理由由调用方给）。命令不止一行、或者长得一行放不下时连完整的一起记下
    pub(crate) fn log(&self, outcome: CallOutcome, detail: &str, by: &str) -> CallLog {
        let what = self.what();
        let cmd = match self {
            Call::Bash(a) if a.command.trim() != what => cut_bytes(a.command.trim(), CMD_MAX_BYTES).to_owned(),
            _ => String::new(),
        };
        CallLog { tool: self.name().to_owned(), what, outcome, detail: head_lines(detail, LOG_LINES), by: by.to_owned(), cmd, ..CallLog::default() }
    }

    /// 在这个线程上执行（会阻塞）。cwd：工作目录；stop 拨下时尽快停下；conv：哪个对话里调用的（后台命令结束时通知它）
    pub(super) fn run(self, cwd: &Path, stop: &AtomicBool, conv: u64) -> Result<Ran, String> {
        match self {
            Call::Bash(a) if a.run_in_background => start_job(a, cwd, conv).map(Ran::from),
            Call::Bash(a) => bash(a, cwd, stop).map(Ran::from),
            Call::Read(a) => read(a, cwd).map(Ran::from),
            Call::Write(a) => write(a, cwd),
            Call::Edit(a) => edit(a, cwd),
            Call::Glob(a) => glob(a, cwd, stop).map(Ran::from),
            Call::Grep(a) => grep(a, cwd, stop).map(Ran::from),
            Call::Job(a) => job(a).map(Ran::from),
            Call::Fetch(_) | Call::Search(_) | Call::Task(_) | Call::Todo(_) | Call::Question(_) => Err(format!("{} 不在这里执行", self.name())),
        }
    }
}

/// 一次调用的结果：交给 AI 的文字，写文件、改文件时还有前后两版的对照
pub(crate) struct Ran {
    pub(crate) text: String,
    pub(crate) diff: Option<FileDiff>,
}

impl From<String> for Ran {
    fn from(text: String) -> Self {
        Self { text, diff: None }
    }
}

/// 在单独的线程上执行。返回停止开关（交给 Stops）与结果
pub(crate) fn spawn(call: Call, cwd: PathBuf, conv: u64) -> (Arc<AtomicBool>, impl Future<Output = Result<Ran, String>> + 'static) {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let flag = stop.clone();
    let started = thread::Builder::new().name("silky-agent".into()).spawn(move || {
        let _ = tx.send(call.run(&cwd, &flag, conv));
    });
    let result = async move {
        match started {
            Ok(_) => rx.await.unwrap_or_else(|_| Err("执行线程意外退出".to_owned())),
            Err(e) => Err(format!("无法启动执行线程：{e}")),
        }
    };
    (stop, result)
}

/// 确认条展开后一行的样子
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Plain,
    /// 路径、工作目录一类的说明
    Note,
    /// 删掉的行
    Del,
    /// 加上的行
    Add,
}

/// “总是允许”记下的一条（只在这个对话里、程序开着时有效）
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Rule {
    /// 以这个程序开头的简单命令
    Program(String),
    /// 工作目录里的写入、修改
    Files,
    /// 这台主机上的网页
    Host(String),
}

impl Rule {
    pub(crate) fn allows(&self, call: &Call, cwd: &Path) -> bool {
        call.rule(cwd).as_ref() == Some(self)
    }

    /// 按钮旁边那句：放行的是哪些
    pub(crate) fn shown(&self) -> String {
        match self {
            Rule::Program(p) | Rule::Host(p) => p.clone(),
            Rule::Files => String::new(),
        }
    }
}

/// 简单命令的程序名：前面的 `VAR=值` 跳过。有串联、管道、重定向、替换、换行的返回 None
pub(super) fn program_of(command: &str) -> Option<String> {
    let c = command.trim();
    if c.is_empty() || c.contains(['\n', ';', '&', '|', '>', '<', '`']) || c.contains("$(") {
        return None;
    }
    let word = c.split_whitespace().find(|w| !(w.contains('=') && !w.starts_with(['=', '-'])))?;
    // 解释器、提权、eval 一类后面跟的是另一段命令：放行它等于放行一切
    const OPEN: [&str; 16] = ["sudo", "su", "doas", "env", "eval", "exec", "sh", "bash", "zsh", "fish", "powershell", "pwsh", "cmd", "xargs", "nohup", "time"];
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    (!OPEN.contains(&name.to_ascii_lowercase().trim_end_matches(".exe"))).then(|| word.to_owned())
}

/// 前后两段去掉相同的开头几行、结尾几行，只留真正改了的
pub(super) fn trim_common(old: &str, new: &str) -> (String, String) {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    (a[head..a.len() - tail].join("\n"), b[head..b.len() - tail].join("\n"))
}

/// 一行，保留缩进，最多 max 个字
pub(super) fn one_line_keep(line: &str, max: usize) -> String {
    let line = line.trim_end().replace('\t', "    ");
    match line.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line,
    }
}

/// 调用有了结果：成败、谁放行的、结果（或出错原因）的开头几行，用了多久；写文件、改文件记下对照，别的记下结果的开头与结尾
pub(crate) fn finish_log(mut log: CallLog, ok: bool, via: Option<&str>, text: &str, diff: Option<FileDiff>, ms: u64) -> CallLog {
    if !ok {
        log.outcome = CallOutcome::Failed;
    }
    let head = head_lines(text, LOG_LINES);
    log.detail = match via {
        Some(v) if head.is_empty() => v.to_owned(),
        Some(v) => format!("{v}\n{head}"),
        None => head,
    };
    log.ms = ms;
    match diff {
        Some(d) => (log.added, log.removed, log.diff) = (d.added, d.removed, d.text),
        None => log.out = clip_out(text),
    }
    log
}

/// 留在调用记录里的结果：开头 OUT_HEAD 行与结尾 OUT_TAIL 行，中间省掉的说一声；每行、合计都有上限
pub(super) fn clip_out(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let line = |l: &str| one_line_keep(l, OUT_LINE_CHARS);
    let mut out: Vec<String> = if lines.len() <= OUT_HEAD + OUT_TAIL {
        lines.iter().map(|l| line(l)).collect()
    } else {
        let skipped = lines.len() - OUT_HEAD - OUT_TAIL;
        let head = lines[..OUT_HEAD].iter().map(|l| line(l));
        let tail = lines[lines.len() - OUT_TAIL..].iter().map(|l| line(l));
        head.chain(std::iter::once(trf("…（省略 {} 行）…", &[&skipped]))).chain(tail).collect()
    };
    while out.len() > 1 && out.iter().map(|l| l.len() + 1).sum::<usize>() > OUT_MAX_BYTES {
        out.remove(out.len() / 2);
    }
    out.join("\n")
}

/// 开头 n 行（空行跳过），每行最多 MAX_CHIP 个字
pub(super) fn head_lines(text: &str, n: usize) -> String {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).take(n).map(|l| one_line(l, MAX_CHIP)).collect::<Vec<_>>().join("\n")
}

/// 一批调用的停止开关：丢掉时全部拨下（这一批作废了，正在跑的命令连同子进程一起杀掉）
#[derive(Default)]
pub(crate) struct Stops(pub(super) Vec<Arc<AtomicBool>>);

impl Stops {
    pub(crate) fn push(&mut self, stop: Arc<AtomicBool>) {
        // 跑完的调用已经放开了自己那一份
        self.0.retain(|s| Arc::strong_count(s) > 1);
        self.0.push(stop);
    }
}

impl Drop for Stops {
    fn drop(&mut self) {
        for s in &self.0 {
            s.store(true, Ordering::Relaxed);
        }
    }
}

pub(super) fn clip(text: &str) -> String {
    let t = text.trim_end();
    match t.char_indices().nth(MAX_NOTE) {
        Some((i, _)) => format!("{}\n……（结果太长，后面的 {} 个字没有给你）", &t[..i], t[i..].chars().count()),
        None => t.to_owned(),
    }
}

/// 通知：一次调用的结果（或出错的原因）
pub(crate) fn note(name: &str, result: Result<&str, &str>) -> String {
    match result {
        Ok(text) => format!("{NOTE_HEAD} 本地工具 {name} 的结果：\n{}\n\n现在轮到你接着做。", clip(text)),
        Err(e) => format!("{NOTE_HEAD} 本地工具 {name} 出错：{}\n可以改正后再调用，或者直接回答。", clip(e)),
    }
}

/// 通知：对方没有同意这次调用（harness 对待拒绝的说法：这是对方的决定，不要换个办法再试）
pub(crate) fn denied_note(name: &str) -> String {
    format!("{NOTE_HEAD} 对方没有同意本地工具 {name} 的这次调用，它没有执行。不要换一种方式绕过去；需要的话问问对方，或者直接回答。")
}

/// 通知：审核 AI 没有放行这次调用，附上它的理由
pub(crate) fn reviewed_note(name: &str, reason: &str) -> String {
    format!("{NOTE_HEAD} 审核 AI 没有放行本地工具 {name} 的这次调用，它没有执行。理由：{}\n不要换一种方式绕过去；可以按理由调整做法，或者问问对方。", one_line(reason, 400))
}

/// 通知：子代理做完了，交回它的汇报
pub(crate) fn task_note(description: &str, result: Result<&str, &str>) -> String {
    match result {
        Ok(report) => format!("{NOTE_HEAD} 子代理「{description}」做完了，它的汇报：\n{}\n\n现在轮到你接着做。", clip(report)),
        Err(e) => format!("{NOTE_HEAD} 子代理「{description}」没有做完：{}\n可以自己接着做，或者换个说法再派一次。", clip(e)),
    }
}
