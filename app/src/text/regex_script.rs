//! 正则脚本的套用（兼容 SillyTavern 的 regex 扩展，数据见 data/store.rs 的 RegexScript）。
//! 不改存下的原文：AI 的回复显示前套一遍“显示”的脚本，发给 AI 的上下文套一遍“发送”的脚本。
//! 只改显示的（markdownOnly）只进前者，只改发送的（promptOnly）只进后者，都没勾的两边都进。
//!
//! 设置一改就整套重新编译，放在全局（同 i18n 的当前语言）：显示时随处要用，消息自己不认得设置。
//! 编号 generation 跟着变，消息据此知道显示的那份要重新解析（见 text/message.rs 的 markdown）

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use fancy_regex::{Captures, Regex, RegexBuilder};

use crate::data::store::{RegexScript, Settings};
use crate::i18n::{tr, trf};

/// 单个正则回溯的上限：写坏的正则不至于卡住界面
const BACKTRACK_LIMIT: usize = 200_000;

struct Rule {
    re: Regex,
    global: bool,
    replace: String,
    trim: Vec<String>,
    user: bool,
    ai: bool,
    display: bool,
    prompt: bool,
    min_depth: Option<u32>,
    max_depth: Option<u32>,
    character: u64,
}

#[derive(Default)]
struct Rules {
    list: Vec<Rule>,
    /// 显示时按这个角色筛（设置里当前的角色）
    character: u64,
}

static RULES: RwLock<Option<Arc<Rules>>> = RwLock::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// 规则换过几次：显示的那份按它判断要不要重新解析
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn rules() -> Option<Arc<Rules>> {
    RULES.read().ok().and_then(|r| r.clone())
}

/// `/pattern/flags` → 正则与有没有 g。不是这种写法的整个当正则、不带标志（同 SillyTavern 的 regexFromString）
pub(crate) fn compile(find: &str) -> Result<(Regex, bool), String> {
    let f = find.trim();
    let (pattern, flags) = match f.strip_prefix('/').and_then(|rest| rest.rfind('/').map(|i| (&rest[..i], &rest[i + 1..]))) {
        Some((p, fl)) if fl.chars().all(|c| c.is_ascii_alphabetic()) => (p, fl),
        _ => (f, ""),
    };
    if pattern.is_empty() {
        return Err(tr("还没有写要找的正则").into());
    }
    let mut b = RegexBuilder::new(pattern);
    b.case_insensitive(flags.contains('i')).multi_line(flags.contains('m')).dot_matches_new_line(flags.contains('s')).backtrack_limit(BACKTRACK_LIMIT);
    let re = b.build().map_err(|e| trf("正则写得不对：{}", &[&e]))?;
    Ok((re, flags.contains('g')))
}

/// 设置改了：整套重新编译。写错的那条跳过（编辑页上会提示）
pub(crate) fn apply(s: &Settings) {
    let next = Arc::new(build(s));
    if let Ok(mut w) = RULES.write() {
        *w = Some(next);
    }
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

fn build(s: &Settings) -> Rules {
    let (user, char_name) = crate::ai::prompt::names(s, s.character(s.current_character));
    let list = s
        .regex
        .iter()
        .filter(|r| !r.off && (r.user || r.ai))
        .filter_map(|r| {
            let (re, global) = compile(&r.find).ok()?;
            Some(Rule {
                re,
                global,
                replace: r.replace.replace("{{user}}", user).replace("{{char}}", char_name),
                trim: r.trim.iter().filter(|t| !t.is_empty()).cloned().collect(),
                user: r.user,
                ai: r.ai,
                display: !r.prompt_only,
                prompt: !r.display_only,
                min_depth: r.min_depth,
                max_depth: r.max_depth,
                character: r.character,
            })
        })
        .collect();
    Rules { list, character: s.current_character }
}

/// 一处匹配换成什么：{{match}} 与 $& 是整段（先去掉 trim 里的字），$1…$99 是分组，$<名字> 是具名分组，$$ 是 $
fn expand(c: &Captures<'_, str>, replace: &str, trim: &[String]) -> String {
    let whole = || {
        let mut m = c.get(0).map_or("", |m| m.as_str()).to_owned();
        for t in trim {
            m = m.replace(t.as_str(), "");
        }
        m
    };
    let replace = if replace.contains("{{match}}") { Cow::Owned(replace.replace("{{match}}", &whole())) } else { Cow::Borrowed(replace) };
    let b = replace.as_bytes();
    let mut out = String::with_capacity(replace.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'$' || i + 1 >= b.len() {
            let ch = replace[i..].chars().next().unwrap_or_default();
            out.push(ch);
            i += ch.len_utf8().max(1);
            continue;
        }
        match b[i + 1] {
            b'$' => {
                out.push('$');
                i += 2;
            }
            b'&' => {
                out.push_str(&whole());
                i += 2;
            }
            b'<' => match replace[i + 2..].find('>') {
                Some(end) => {
                    out.push_str(c.name(&replace[i + 2..i + 2 + end]).map_or("", |m| m.as_str()));
                    i += 3 + end;
                }
                None => {
                    out.push('$');
                    i += 1;
                }
            },
            d if d.is_ascii_digit() => {
                // 两位数的分组存在就取两位，否则取一位（同 JavaScript）
                let two = b.get(i + 2).filter(|x| x.is_ascii_digit()).map(|x| usize::from(d - b'0') * 10 + usize::from(x - b'0'));
                let (n, len) = match two {
                    Some(n) if n < c.len() => (n, 3),
                    _ => (usize::from(d - b'0'), 2),
                };
                out.push_str(c.get(n).map_or("", |m| m.as_str()));
                i += len;
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

/// 一条规则套在 text 上；正则在这段文字上出错（回溯太多）时原样不动
fn run<'t>(re: &Regex, global: bool, replace: &str, trim: &[String], text: &'t str) -> Cow<'t, str> {
    let mut out = String::new();
    let mut last = 0;
    let mut any = false;
    for c in re.captures_iter(text) {
        let Ok(c) = c else { return Cow::Borrowed(text) };
        let Some(m) = c.get(0) else { continue };
        out.push_str(&text[last..m.start()]);
        out.push_str(&expand(&c, replace, trim));
        last = m.end();
        any = true;
        if !global {
            break;
        }
    }
    if !any {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[last..]);
    Cow::Owned(out)
}

fn chain<'t, 'r>(text: &'t str, rules: impl Iterator<Item = &'r Rule>) -> Cow<'t, str> {
    let mut cur = Cow::Borrowed(text);
    for r in rules {
        if let Cow::Owned(s) = run(&r.re, r.global, &r.replace, &r.trim, &cur) {
            cur = Cow::Owned(s);
        }
    }
    cur
}

/// AI 回复显示前（只看 AI 回复的、不只改发送的脚本；深度不管）
pub(crate) fn for_display(text: &str) -> Cow<'_, str> {
    match rules() {
        Some(rs) => display_with(&rs, text),
        None => Cow::Borrowed(text) }
}

fn display_with<'t>(rs: &Rules, text: &'t str) -> Cow<'t, str> {
    let picked = rs.list.iter().filter(|r| r.ai && r.display && (r.character == 0 || r.character == rs.character));
    chain(text, picked)
}

/// 发给 AI 的一条消息。user 为用户说的；depth 为它后面还有几条消息（0 是最后一条）；character 为这个对话的角色
pub(crate) fn for_prompt(text: &str, user: bool, depth: usize, character: u64) -> Cow<'_, str> {
    match rules() {
        Some(rs) => prompt_with(&rs, text, user, depth, character),
        None => Cow::Borrowed(text) }
}

fn prompt_with<'t>(rs: &Rules, text: &'t str, user: bool, depth: usize, character: u64) -> Cow<'t, str> {
    let d = depth as u32;
    let picked = rs
        .list
        .iter()
        .filter(|r| r.prompt && if user { r.user } else { r.ai })
        .filter(|r| r.character == 0 || r.character == character)
        .filter(|r| r.min_depth.is_none_or(|m| d >= m) && r.max_depth.is_none_or(|m| d <= m));
    chain(text, picked)
}

/// 编辑页上试一试：这一条脚本套在 sample 上的结果，或者正则哪里写错了
pub(crate) fn try_on(s: &RegexScript, sample: &str) -> Result<String, String> {
    let (re, global) = compile(&s.find)?;
    let trim: Vec<String> = s.trim.iter().filter(|t| !t.is_empty()).cloned().collect();
    Ok(run(&re, global, &s.replace, &trim, sample).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(find: &str, replace: &str) -> RegexScript {
        RegexScript { find: find.into(), replace: replace.into(), ai: true, ..RegexScript::default() }
    }

    #[test]
    fn slash_form_flags_and_replacement_syntax() {
        assert_eq!(try_on(&script("/a(b)/g", "[$1]"), "abab").unwrap(), "[b][b]");
        assert_eq!(try_on(&script("/a(b)/", "[$1]"), "abab").unwrap(), "[b]ab", "没有 g 只换第一处");
        assert_eq!(try_on(&script("/AB/gi", "{{match}}!"), "ab Ab").unwrap(), "ab! Ab!");
        assert_eq!(try_on(&script("/(?<n>\\d+)/g", "<$<n>>$$"), "x12").unwrap(), "x<12>$");
        // 前后查找与反向引用：regex 不支持、SillyTavern 的脚本里常见
        assert_eq!(try_on(&script("/(?<=<)(\\w)\\1/g", "Z"), "<aa> aa").unwrap(), "<Z> aa");
        let mut t = script("/<status>[\\s\\S]*?<\\/status>/g", "[{{match}}]");
        t.trim = vec!["<status>".into(), "</status>".into()];
        assert_eq!(try_on(&t, "a<status>HP 9</status>b").unwrap(), "a[HP 9]b");
        assert!(try_on(&script("/(/g", ""), "x").is_err());
        assert!(try_on(&script("", ""), "x").is_err());
    }

    #[test]
    fn display_and_prompt_pick_their_scripts_and_depth() {
        let mut s = Settings::default();
        let mut hide = script("/<thk>[\\s\\S]*?<\\/thk>/g", "");
        hide.prompt_only = true;
        hide.min_depth = Some(2);
        let mut pretty = script("/⟦|⟧/g", "");
        pretty.display_only = true;
        let mut user = script("/嗯/g", "好");
        (user.user, user.ai) = (true, false);
        s.regex = vec![hide, pretty, user];
        // 不动全局的那一套：并行的测试在显示消息
        let rs = build(&s);
        assert_eq!(display_with(&rs, "⟦粗⟧<thk>x</thk>"), "粗<thk>x</thk>");
        assert_eq!(prompt_with(&rs, "⟦粗⟧<thk>x</thk>", false, 3, 0), "⟦粗⟧");
        assert_eq!(prompt_with(&rs, "<thk>x</thk>", false, 1, 0), "<thk>x</thk>", "深度不到 2 的不动");
        assert_eq!(prompt_with(&rs, "嗯嗯嗯", true, 0, 0), "好好好");
        assert_eq!(prompt_with(&rs, "嗯嗯嗯", false, 0, 0), "嗯嗯嗯");
        // 只在和某个角色的对话里用的
        s.regex[2].character = 9;
        let rs = build(&s);
        assert_eq!(prompt_with(&rs, "嗯", true, 0, 1), "嗯");
        assert_eq!(prompt_with(&rs, "嗯", true, 0, 9), "好");
    }

    #[test]
    fn live_markdown_survives_regex_rewriting_a_prefix() {
        use crate::text::markdown::{parse_live_with, Block, LiveCache};

        let settings = Settings { regex: vec![script("(?s)^草稿(?=.*确认)", "定稿"), script("^草稿", "暂定")], ..Settings::default() };
        let rules = build(&settings);
        let mut cache = LiveCache::default();
        let mut raw = "草稿\n\n开头\n\n".to_owned();
        for (delta, plain, think, open) in [
            ("**正文", "暂定\n开头\n正文", "", false),
            ("**\n\n<thi", "暂定\n开头\n正文", "", false),
            ("nk>还在想", "暂定\n开头\n正文", "还在想", true),
            ("，等确认</thi", "定稿\n开头\n正文", "还在想，等确认", true),
            ("nk>\n\n答案", "定稿\n开头\n正文\n答案", "还在想，等确认", false),
        ] {
            raw.push_str(delta);
                let shown = display_with(&rules, &raw);
    let doc = parse_live_with(&shown, &mut cache);
        assert_eq!(doc.plain_text(), plain);
        assert_eq!(doc.think_text(), think);
        assert_eq!(doc.blocks.iter().any(|b| matches!(b, Block::Think { open: true, .. })), open);
    }
}
}
