//! 找文件、搜内容：glob 与 grep 两个工具。

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use globset::{GlobBuilder, GlobMatcher};
use ignore::{WalkBuilder, WalkState};

use super::*;

pub(super) const GLOB_MAX_RESULTS: usize = 100;
/// glob 连隐藏、忽略的文件都找，只跳过版本库自己的目录
pub(super) const GLOB_VCS_EXCLUDES: [&str; 6] = [".git", ".svn", ".hg", ".bzr", ".jj", ".sl"];
/// 依赖、产物、缓存的目录：不在版本库里（没人替它们写 .gitignore）时也不进去，除非模式里点了名。
/// 不跳过时在一个 Rust 项目里 grep 一次要把 target 下 2.4GB 读一遍
pub(super) const BUILD_DIRS: [&str; 5] = ["target", "node_modules", ".venv", "__pycache__", ".gradle"];
pub(super) const GREP_MAX_MATCHES: usize = 250;
pub(super) const GREP_MAX_LINE_BYTES: usize = 2000;
/// grep 跳过比这大的文件
pub(super) const GREP_MAX_FILE: u64 = 16 << 20;
/// glob、grep 最多走多少个目录项：在主目录下找 `**/*` 也得有个头
pub(super) const MAX_WALK: usize = 200_000;

/// 一个 glob 模式：没有 `/` 的按文件名在任意深度上比，有的按相对 root 的路径比，绝对路径按完整路径比
pub(super) struct Pattern {
    matcher: GlobMatcher,
    base_only: bool,
    absolute: bool,
}

impl Pattern {
    fn new(pattern: &str) -> Result<Self, String> {
        let pattern = pattern.trim();
        let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
        if pattern.is_empty() {
            return Err("pattern must not be empty".to_owned());
        }
        let matcher = GlobBuilder::new(pattern).literal_separator(true).build().map_err(|e| format!("invalid glob pattern: {e}"))?.compile_matcher();
        let absolute = Path::new(pattern).is_absolute();
        Ok(Self { matcher, base_only: !absolute && !pattern.contains('/'), absolute })
    }

    fn matches(&self, path: &Path, root: &Path) -> bool {
        if self.absolute {
            self.matcher.is_match(path)
        } else if self.base_only {
            path.file_name().is_some_and(|n| self.matcher.is_match(n))
        } else {
            self.matcher.is_match(path.strip_prefix(root).unwrap_or(path))
        }
    }
}

pub(super) const STOPPED: &str = "stopped";

pub(super) fn glob(a: GlobArgs, cwd: &Path, stop: &AtomicBool) -> Result<String, String> {
    let root = resolve(cwd, a.path.as_deref().unwrap_or("."));
    if !root.is_dir() {
        return Err(format!("{} is not a directory", root.display()));
    }
    let pattern = Pattern::new(&a.pattern)?;
    let skip = skipped_dirs(&a.pattern);
    let walk = WalkBuilder::new(&root)
        .standard_filters(false)
        .filter_entry(move |e| {
            !(e.depth() > 0 && e.file_type().is_some_and(|t| t.is_dir()) && e.file_name().to_str().is_some_and(|n| GLOB_VCS_EXCLUDES.contains(&n) || skip.contains(&n)))
        })
        .build();
    let (mut hits, mut walked) = (Vec::new(), 0usize);
    for e in walk {
        if stop.load(Ordering::Relaxed) {
            return Err(STOPPED.to_owned());
        }
        walked += 1;
        if walked > MAX_WALK {
            break;
        }
        let Ok(e) = e else { continue };
        if e.file_type().is_some_and(|t| t.is_file()) && pattern.matches(e.path(), &root) {
            let modified = e.metadata().ok().and_then(|m| m.modified().ok());
            hits.push((modified, e.into_path()));
        }
    }
    // 新改过的在前
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let walk_note = if walked > MAX_WALK { format!("\n\n(Stopped after walking {MAX_WALK} entries; narrow path to search the rest.)") } else { String::new() };
    if hits.is_empty() {
        return Ok(format!("No files found{walk_note}"));
    }
    let n = hits.len();
    let list: Vec<String> = hits.iter().take(GLOB_MAX_RESULTS).map(|(_, p)| p.display().to_string()).collect();
    let mut out = list.join("\n");
    if n > GLOB_MAX_RESULTS {
        out.push_str(&format!("\n\n(Showing {GLOB_MAX_RESULTS} of {n} paths. The complete result could not be saved; narrow pattern or path to see more.)"));
    }
    out.push_str(&walk_note);
    Ok(out)
}

/// 模式里没点名的 BUILD_DIRS
pub(super) fn skipped_dirs(named: &str) -> Vec<&'static str> {
    BUILD_DIRS.into_iter().filter(|d| !named.contains(d)).collect()
}

/// 在一个文件里逐行找：每个匹配的行交给 hit（行号、去掉换行的行），返回匹配了几行。
/// 二进制文件（开头 8KB 里有 0）不搜，也不往下读。整块用 find_at 跳到下一处可能匹配的地方，
/// 跨行的匹配再按单独一行确认一次，结果与逐行 is_match 一样，但不用每行都跑一遍正则
pub(super) fn scan(path: &Path, re: &regex::bytes::Regex, mut hit: impl FnMut(usize, &[u8])) -> usize {
    let Ok(f) = File::open(path) else { return 0 };
    let mut f = f.take(GREP_MAX_FILE);
    let mut buf = Vec::new();
    if (&mut f).take(8192).read_to_end(&mut buf).is_err() || buf.contains(&0) || f.read_to_end(&mut buf).is_err() {
        return 0;
    }
    let (mut n, mut pos, mut line_no, mut counted) = (0, 0, 1, 0);
    while pos < buf.len() {
        let Some(m) = re.find_at(&buf, pos) else { break;
        };
        let start = buf[..m.start()].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        let end = buf[m.start()..].iter().position(|&c| c == b'\n').map_or(buf.len(), |i| m.start() + i);
        line_no += buf[counted..start].iter().filter(|&&c| c == b'\n').count();
        counted = start;
        let line = &buf[start..end];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if m.end() <= end || re.is_match(line) {
            n += 1;
            hit(line_no, line);
        }
        pos = end + 1;
    }
    n
}

pub(super) fn grep(a: GrepArgs, cwd: &Path, stop: &AtomicBool) -> Result<String, String> {
    // 按行匹配：^、$ 认每一行的头尾（也认 \r\n）
    let re = regex::bytes::RegexBuilder::new(&a.pattern).multi_line(true).crlf(true).build().map_err(|e| format!("invalid regular expression: {e}"))?;
    let root = resolve(cwd, a.path.as_deref().unwrap_or("."));
    if !root.exists() {
        return Err(format!("{} does not exist", root.display()));
    }
    let include = a.include.as_deref().map(str::trim).filter(|g| !g.is_empty()).map(Pattern::new).transpose()?;
    let skip = skipped_dirs(a.include.as_deref().unwrap_or_default());
    // 与 ripgrep 默认的一样：跳过隐藏文件和 .gitignore 里的（不在 git 仓库里也认）。几个线程一起遍历、一起搜，
    // 先只数每个文件匹配了几行
    let walked = AtomicUsize::new(0);
    let found: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());
    WalkBuilder::new(&root)
        .require_git(false)
        .filter_entry(move |e| {
            !(e.depth() > 0 && e.file_type().is_some_and(|t| t.is_dir()) && e.file_name().to_str().is_some_and(|n| skip.contains(&n)))
        })
        .build_parallel()
        .run(|| {
            let (walked, found, re, include, root) = (&walked, &found, &re, &include, &root);
            Box::new(move |e| {
                if stop.load(Ordering::Relaxed) || walked.fetch_add(1, Ordering::Relaxed) >= MAX_WALK {
                    return WalkState::Quit;
                }
                let Ok(e) = e else { return WalkState::Continue };
                if !e.file_type().is_some_and(|t| t.is_file()) || include.as_ref().is_some_and(|g| !g.matches(e.path(), root)) {
                    return WalkState::Continue;
                }
                if !e.metadata().is_ok_and(|m| m.len() <= GREP_MAX_FILE) {
                    return WalkState::Continue;
                }
                let n = scan(e.path(), re, |_, _| {});
                if n > 0 {
                    lock(found).push((e.into_path(), n));
                }
                WalkState::Continue
            })
        });
    if stop.load(Ordering::Relaxed) {
        return Err(STOPPED.to_owned());
    }
    let mut found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    found.sort();
    let seen: usize = found.iter().map(|f| f.1).sum();
    let walk_note = if walked.into_inner() > MAX_WALK { format!("\n\n(Stopped after walking {MAX_WALK} entries; narrow path to search the rest.)") } else { String::new() };
    if seen == 0 {
        return Ok(format!("No matches found{walk_note}"));
    }
    // 按路径排好以后，前面几个文件再搜一遍取出匹配的行（只有它们要显示）
    let mut groups: Vec<String> = Vec::new();
    let mut kept = 0;
    for (path, _) in &found {
        if kept >= GREP_MAX_MATCHES {
            break;
        }
        let mut group = path.display().to_string();
        scan(path, &re, |n, line| {
            if kept < GREP_MAX_MATCHES {
                kept += 1;
                group.push_str(&format!("\nLine {n}: {}", cut_bytes(&String::from_utf8_lossy(line), GREP_MAX_LINE_BYTES)));
            }
        });
        groups.push(group);
    }
    let header = if seen > kept {
        format!("Found {kept} of {seen} matches")
    } else {
        format!("Found {seen} {}", if seen == 1 { "match" } else { "matches" })
    };
    let mut out = format!("{header}\n\n{}", groups.join("\n\n"));
    if seen > kept {
        out.push_str("\n\n(The complete result could not be saved; narrow pattern, path, or include to see more.)");
    }
    out.push_str(&walk_note);
    Ok(out)
}
