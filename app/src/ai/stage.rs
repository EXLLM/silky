//! 视觉小说里人物的外在表现：
//! - 提示词：告诉 AI 画面上有哪些人物、各有哪几种形象（状态），以及怎样用标记选择。人物的内心可以与外在表现不同
//!   （表面温柔、心里生气；想忍住却终究流露出来），由 AI 结合性格与情绪强弱自己权衡。只有一个形象的人物不必选，不写进提示词；
//! - 标记：`<state char="人物" inner="内心" show="状态"/>`，可以出现在回复开头，也可以在表现发生变化的地方插入。
//!   流式输出时从正文里滤掉（TagFilter：被切成几段到达的半截标记先扣住，等凑齐再判断），原文连同标记另存一份，
//!   作为上下文原样发回去：AI 记得自己写过的内心状态；
//! - 画面：每个登场人物显示最近一个属于它、且状态名对得上的标记选中的形象（resolve）；
//! - 焦点：焦点之外的人物变暗（见 Focus）。可以跟着说话的人，也可以由 AI 用工具选（设置里的 VnFocus）

use crate::data::store::VnCharacter;

/// 标记是哪一种：`<state>` 写的，还是舞台上的工具留下的（见 tools.rs）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum TagKind {
    #[default]
    State,
    /// 换形象，不要动画
    Quiet,
    Enter,
    Exit,
    /// 这个名字在画面外说话，char 是名字
    Offstage,
    /// AI 选的焦点，char 是工具夹着的原文（见 parse_focus）
    Focus,
}

/// 一个标记
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct StageTag {
    pub(crate) char: String,
    pub(crate) show: String,
    pub(crate) inner: String,
    pub(crate) kind: TagKind,
}

const OPEN: &[u8] = b"<state";
const CLOSE: &[u8] = b"</state";
/// 一个标记最长多少字节：超过的不当作标记（防止一个落单的 `<state` 把后文全部扣住）
const MAX_TAG: usize = 1024;
/// 属性值的长度上限（字符）
const MAX_VALUE: usize = 200;

/// 流式过滤：feed 返回可以显示的部分，凑齐的标记放进 tags
#[derive(Default, Clone, Debug)]
pub(crate) struct TagFilter {
    /// 可能是标记开头、还没到齐的一段
    pending: String,
    /// 已经滤掉过标记：之后的 `</state>` 也一并去掉
    seen: bool,
}

enum Class {
    /// 还看不出来，等后文
    Need,
    /// 标记（长度、内容）
    Tag(usize, StageTag),
    /// 闭合标记（长度）
    Close(usize),
    Literal,
}

fn starts_ci(s: &[u8], prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// 对一段以 `<` 开头的文字下判断
fn classify(rest: &str, seen: bool) -> Class {
    let b = rest.as_bytes();
    // 只到了开头几个字符：可能是标记
    if (b.len() < OPEN.len() && OPEN[..b.len()].eq_ignore_ascii_case(b))
        || (b.len() < CLOSE.len() && CLOSE[..b.len()].eq_ignore_ascii_case(b))
    {
        return Class::Need;
    }
    // 只看 MAX_TAG 以内：一段 `<state <state <state …` 每一处都往后找 `>` 的话，整段文字（strip）是平方复杂度，
    // 几百 KB 就能让界面卡上十几秒
    let close = |at: usize| match b[..b.len().min(MAX_TAG)].iter().position(|&c| c == b'>') {
        Some(g) => Some(g),
        None if rest.len() < MAX_TAG && rest.len() >= at => None,
        _ => Some(usize::MAX),
    };
    if starts_ci(b, CLOSE) {
        match b.get(CLOSE.len()) {
            None => return Class::Need,
            Some(c) if *c == b'>' || c.is_ascii_whitespace() => {}
            Some(_) => return Class::Literal,
        }
        return match close(CLOSE.len()) {
            None => Class::Need,
            Some(usize::MAX) => Class::Literal,
            Some(g) if seen => Class::Close(g + 1),
            Some(_) => Class::Literal,
        };
    }
    if starts_ci(b, OPEN) {
        match b.get(OPEN.len()) {
            None => return Class::Need,
            Some(c) if *c == b'>' || *c == b'/' || c.is_ascii_whitespace() => {}
            Some(_) => return Class::Literal,
        }
        return match close(OPEN.len()) {
            None => Class::Need,
            Some(usize::MAX) => Class::Literal,
            Some(g) => match parse_attrs(&rest[OPEN.len()..g]) {
                Some(tag) => Class::Tag(g + 1, tag),
                None => Class::Literal,
            },
        };
    }
    Class::Literal
}

/// 标记里的属性：键名有几种常见写法，值可以用各种引号或不加引号。没有 char / show 的不算标记
fn parse_attrs(s: &str) -> Option<StageTag> {
    let mut tag = StageTag::default();
    let mut found = false;
    let mut chars = s.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace() || *c == '/') {
            chars.next();
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c.is_whitespace() || c == '/' {
                break;
            }
            key.push(c);
            chars.next();
        }
        if key.is_empty() {
            if chars.next().is_none() {
                break;
            }
            continue;
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let mut value = String::new();
        if chars.peek() == Some(&'=') {
            chars.next();
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            let close = match chars.peek() {
                Some('"') => Some('"'),
                Some('\'') => Some('\''),
                Some('“') => Some('”'),
                Some('「') => Some('」'),
                Some('『') => Some('』'),
                _ => None,
            };
            match close {
                Some(q) => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == q || (q == '”' && c == '"') {
                            break;
                        }
                        value.push(c);
                    }
                }
                None => {
                    while let Some(&c) = chars.peek() {
                        if c.is_whitespace() || c == '/' {
                            break;
                        }
                        value.push(c);
                        chars.next();
                    }
                }
            }
        }
        let value: String = value.trim().chars().take(MAX_VALUE).collect();
        match key.to_lowercase().as_str() {
            "char" | "character" | "name" | "role" | "who" | "人物" | "角色" => {
                tag.char = value;
                found = true;
            }
            "show" | "state" | "face" | "expression" | "outer" | "表现" | "外在" | "状态" => {
                tag.show = value;
                found = true;
            }
            "inner" | "heart" | "内心" => tag.inner = value,
            _ => {}
        }
    }
    found.then_some(tag)
}

impl TagFilter {
    /// 新到的一段：返回可以显示的文字，凑齐的标记追加进 tags
    pub(crate) fn feed(&mut self, chunk: &str, tags: &mut Vec<StageTag>) -> String {
        if self.pending.is_empty() && !chunk.contains('<') {
            return chunk.to_owned();
        }
        let mut s = std::mem::take(&mut self.pending);
        s.push_str(chunk);
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        while let Some(off) = s[i..].find('<') {
            let at = i + off;
            out.push_str(&s[i..at]);
            match classify(&s[at..], self.seen) {
                Class::Need => {
                    s[at..].clone_into(&mut self.pending);
                    return out;
                }
                Class::Tag(len, tag) => {
                    tags.push(tag);
                    self.seen = true;
                    i = at + len;
                }
                Class::Close(len) => i = at + len,
                Class::Literal => {
                    out.push('<');
                    i = at + 1;
                }
            }
        }
        out.push_str(&s[i..]);
        out
    }

    /// 输出结束：扣着的半截标记丢掉，其余（只是像标记开头的文字）原样放出来
    pub(crate) fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        let b = rest.as_bytes();
        let open_tag = starts_ci(b, OPEN)
            && b.get(OPEN.len())
                .is_some_and(|c| c.is_ascii_whitespace() || *c == b'/');
        if open_tag {
            String::new()
        } else {
            rest
        }
    }
}

/// 整段文字（从记录里恢复的回复）去掉标记
pub(crate) fn strip(text: &str) -> (String, Vec<StageTag>) {
    let mut f = TagFilter::default();
    let mut tags = Vec::new();
    let mut out = f.feed(text, &mut tags);
    out.push_str(&f.finish());
    (out, tags)
}

/// 工具夹着的“人物=状态”，也可以就是一个 `<state/>` 标记。只写了一项时，name_first：它是人物名（否则是状态名）
pub(crate) fn parse_pick(body: &str, name_first: bool) -> (String, String) {
    if let Some(t) = strip(body).1.into_iter().next() {
        return (t.char, t.show);
    }
    let cut = |v: &str| v.trim().chars().take(MAX_VALUE).collect::<String>();
    match body.split_once(['=', '＝', ':', '：', '|', '｜']) {
        Some((name, state)) => (cut(name), cut(state)),
        None if name_first => (cut(body), String::new()),
        None => (String::new(), cut(body)),
    }
}

/// 舞台上的焦点
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Focus {
    /// 设置里关掉了焦点：谁也不变暗
    Off,
    /// 焦点在这些人物上，画面上不在其中的人物变暗。空的就是无焦点，全部变暗；
    /// 用户、没有出场的人物也是无焦点，名字对不上画面上的任何人，不用单独处理
    Names(Vec<String>),
}

/// 焦点工具里“没有焦点”的写法
const NO_FOCUS: [&str; 4] = ["无", "没有", "空", "none"];

/// 焦点工具夹着的内容：几个名字
pub(crate) fn parse_focus(body: &str) -> Focus {
    let some = |n: &&str| !n.is_empty() && !NO_FOCUS.iter().any(|x| n.eq_ignore_ascii_case(x));
    Focus::Names(
        body.split(['、', ',', '，', ';', '；', '|', '｜'])
            .map(str::trim)
            .filter(some)
            .map(str::to_owned)
            .collect(),
    )
}

/// 最新的焦点工具（tags 从新到旧）。AI 没选过时无焦点
pub(crate) fn focus_of<'a>(tags: impl IntoIterator<Item = &'a StageTag>) -> Focus {
    tags.into_iter()
        .find(|t| t.kind == TagKind::Focus)
        .map_or(Focus::Names(Vec::new()), |t| parse_focus(&t.char))
}

/// 这个人物此刻要不要变暗
pub(crate) fn dimmed(focus: &Focus, c: &VnCharacter) -> bool {
    match focus {
        Focus::Off => false,
        Focus::Names(names) => !names.iter().any(|n| same(n, display_name(c))),
    }
}

/// 对话里的入场、退场工具决定谁在画面上（tags 从新到旧，每个人物看最新的一次）；没写过的人物按设置里的登场开关
pub(crate) fn apply_presence<'a>(
    chars: &mut [VnCharacter],
    tags: impl IntoIterator<Item = &'a StageTag>,
) {
    let mut seen = vec![false; chars.len()];
    let mut left = chars.len();
    for t in tags {
        if left == 0 {
            break;
        }
        if !matches!(t.kind, TagKind::Enter | TagKind::Exit) {
            continue;
        }
        if let Some(i) = chars
            .iter()
            .position(|c| same(&t.char, display_name(c)))
            .filter(|&i| !seen[i])
        {
            seen[i] = true;
            left -= 1;
            chars[i].on_stage = t.kind == TagKind::Enter;
        }
    }
}

/// 人物的状态名（去重、去空）
fn states(c: &VnCharacter) -> Vec<&str> {
    let mut v: Vec<&str> = Vec::new();
    for f in &c.forms {
        let s = f.state.trim();
        if !s.is_empty() && !v.iter().any(|x| x.eq_ignore_ascii_case(s)) {
            v.push(s);
        }
    }
    v
}

/// 人物在提示词与标记里用的名字
pub(crate) fn display_name(c: &VnCharacter) -> &str {
    let n = c.name.trim();
    if n.is_empty() {
        "人物"
    } else {
        n
    }
}

/// 需要 AI 选择表现的人物：登场、且有两种以上状态
fn choosers(chars: &[VnCharacter]) -> impl Iterator<Item = &VnCharacter> {
    chars.iter().filter(|c| c.on_stage && states(c).len() >= 2)
}

/// 视觉小说页面打开时附在对话最前面的系统提示。没有需要选择表现的人物时为 None
pub(crate) fn prompt(chars: &[VnCharacter]) -> Option<String> {
    let list: Vec<String> = choosers(chars)
        .map(|c| format!("- 「{}」：{}", display_name(c), states(c).join("、")))
        .collect();
    if list.is_empty() {
        return None;
    }
    let example = choosers(chars)
        .next()
        .map(|c| (display_name(c).to_owned(), states(c)[0].to_owned()))
        .unwrap_or_default();
    Some(format!(
        "【视觉小说·人物形象】\n\
         这段对话以视觉小说的形式呈现，画面上站着下面这些人物，每个人物有几种可以切换的外在表现（静态立绘或动态形象）：\n\
         {list}\n\
         \n\
         形象展示的是人物此刻流露在外、别人看得见的样子，不一定等于内心。人物可以心口不一：表面温柔、心里却在生气；\
         也可能想装作若无其事，情绪太强时终究压不住，流露到脸上。每次先想清楚人物内心的真实状态，\
         再结合性格、处境与情绪的强弱，权衡此刻表现在外的是哪一种。\n\
         \n\
         用这个标记告诉画面显示哪种表现（标记不会显示给用户）：\n\
         <state char=\"人物名\" inner=\"内心的真实状态\" show=\"表现\"/>\n\
         - 回复开头，先为每个出场的人物各写一个标记，例如 <state char=\"{name}\" inner=\"……\" show=\"{state}\"/>；\n\
         - 说话途中外在表现变了（比如终于压不住怒气），在变化发生的位置再插入一个标记；\n\
         - show 只能从该人物的表现里原样选一个；inner 用几个字简短描述，可以与 show 不同；\n\
         - 正文里不要提起标记本身。",
        list = list.join("\n"),
        name = example.0,
        state = example.1,
    ))
}

/// 对白框名牌上说话的人物：标记里写的人物名对得上某个登场人物时用它，否则唯一登场的人物
pub(crate) fn speaker<'a>(chars: &'a [VnCharacter], tag: Option<&str>) -> Option<&'a str> {
    let mut on = chars.iter().filter(|c| c.on_stage && !c.forms.is_empty());
    if let Some(c) = tag.and_then(|t| {
        chars
            .iter()
            .filter(|c| c.on_stage)
            .find(|c| same(t, display_name(c)))
    }) {
        return Some(display_name(c));
    }
    match (on.next(), on.next()) {
        (Some(c), None) => Some(display_name(c)),
        _ => None,
    }
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    let trim = |s: &str| {
        s.trim()
            .trim_matches(|c: char| c.is_ascii_punctuation() || "「」『』“”‘’《》【】".contains(c))
            .to_lowercase()
    };
    let (a, b) = (trim(a), trim(b));
    !a.is_empty() && a == b
}

/// 每个登场人物此刻该显示的形象 (人物 id, 形象 id, 是否悄悄换的)：tags 从新到旧，取第一个属于它、且状态名对得上的标记；
/// 没有就显示第一个形象。标记里的人物名对不上任何人物、而需要选择表现的人物只有一个时，算作它的
pub(crate) fn resolve<'a>(
    chars: &[VnCharacter],
    tags: impl IntoIterator<Item = &'a StageTag>,
) -> Vec<(u64, u64, bool)> {
    let on: Vec<&VnCharacter> = chars
        .iter()
        .filter(|c| c.on_stage && !c.forms.is_empty())
        .collect();
    let mut out: Vec<(u64, Option<(u64, bool)>)> = on.iter().map(|c| (c.id, None)).collect();
    let sole = {
        let mut it = choosers(chars);
        match (it.next(), it.next()) {
            (Some(c), None) => Some(c.id),
            _ => None,
        }
    };
    let mut left = out.len();
    for t in tags {
        if left == 0 {
            break;
        }
        if t.kind == TagKind::Focus {
            continue;
        }
        let owner = on
            .iter()
            .position(|c| same(&t.char, display_name(c)))
            .or_else(|| sole.and_then(|id| on.iter().position(|c| c.id == id)));
        let Some(k) = owner else { continue };
        if out[k].1.is_some() {
            continue;
        }
        if let Some(f) = on[k].forms.iter().find(|f| same(&f.state, &t.show)) {
            out[k].1 = Some((f.id, t.kind == TagKind::Quiet));
            left -= 1;
        }
    }
    out.into_iter()
        .zip(on)
        .map(|((id, f), c)| {
            let (form, quiet) = f.unwrap_or((c.forms[0].id, false));
            (id, form, quiet)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::store::{FormKind, VnForm};

    #[test]
    fn no_focus_dims_everyone_and_off_dims_nobody() {
        let a = ch(1, "A", &["笑"]);
        let b = ch(2, "「B」", &["笑"]);
        let focus = parse_focus("a， B");
        assert_eq!(focus, Focus::Names(vec!["a".into(), "B".into()]));
        assert!(
            !dimmed(&focus, &a) && !dimmed(&focus, &b),
            "几个人同时是焦点"
        );
        for nobody in ["", " 无 ", "None", "没有", "用户", "画面外的人"] {
            let f = parse_focus(nobody);
            assert!(
                dimmed(&f, &a) && dimmed(&f, &b),
                "无焦点、用户、没有出场的人物：全部变暗 {nobody:?}"
            );
        }
        assert_eq!(parse_focus("无"), Focus::Names(Vec::new()));
        assert!(!dimmed(&Focus::Off, &a), "只有关掉焦点时才不变暗");
    }

    #[test]
    fn newest_focus_tool_wins() {
        let tag = |body: &str| StageTag {
            char: body.into(),
            kind: TagKind::Focus,
            ..StageTag::default()
        };
        let other = StageTag {
            char: "A".into(),
            kind: TagKind::State,
            ..StageTag::default()
        };
        assert_eq!(
            focus_of(&[other.clone(), tag("B"), tag("A")]),
            Focus::Names(vec!["B".into()])
        );
        assert_eq!(focus_of(&[tag("无"), tag("A")]), Focus::Names(Vec::new()));
        assert_eq!(
            focus_of(&[other]),
            Focus::Names(Vec::new()),
            "没选过：无焦点"
        );
    }

    fn feed_all(parts: &[&str]) -> (String, Vec<StageTag>) {
        let mut f = TagFilter::default();
        let mut tags = Vec::new();
        let mut out = String::new();
        for p in parts {
            out.push_str(&f.feed(p, &mut tags));
        }
        out.push_str(&f.finish());
        (out, tags)
    }

    #[test]
    fn tags_are_removed_even_when_split_across_chunks() {
        let whole = "<state char=\"HK416\" inner=\"生气，强压着\" show=\"love\"/>指挥官，你回来了。<state char=\"HK416\" show='fear'/>……别靠这么近。";
        let (text, tags) = strip(whole);
        assert_eq!(text, "指挥官，你回来了。……别靠这么近。");
        assert_eq!(tags.len(), 2);
        assert_eq!(
            tags[0],
            StageTag {
                char: "HK416".into(),
                show: "love".into(),
                inner: "生气，强压着".into(),
                kind: TagKind::State
            }
        );
        assert_eq!(tags[1].show, "fear");
        // 逐字节切开（在合法的字符边界上）到达，结果一样
        let mut parts = Vec::new();
        let mut last = 0;
        for (i, _) in whole.char_indices().skip(1) {
            parts.push(&whole[last..i]);
            last = i;
        }
        parts.push(&whole[last..]);
        assert_eq!(feed_all(&parts), (text, tags));
    }

    #[test]
    fn ordinary_angle_brackets_pass_through() {
        assert_eq!(
            strip("3 < 5 且 a<b，<stately> 与 <s 都不是标记").0,
            "3 < 5 且 a<b，<stately> 与 <s 都不是标记"
        );
        assert_eq!(
            strip("<state>没有属性的不算</state>").0,
            "<state>没有属性的不算</state>"
        );
        // 结尾落单的 `<st` 原样放出，没写完的标记丢掉
        assert_eq!(feed_all(&["结尾 <st"]).0, "结尾 <st");
        assert_eq!(feed_all(&["结尾 <state char=\"A"]).0, "结尾 ");
        // 过长的“标记”不扣住后文
        let long = format!("<state {}", "x".repeat(MAX_TAG + 10));
        assert_eq!(strip(&long).0, long);
    }

    #[test]
    fn many_unclosed_tags_scan_in_linear_time() {
        let text = "<state ".repeat(200_000);
        let (out, tags) = strip(&text);
        assert!(tags.is_empty());
        // 结尾放不满 MAX_TAG 的那一段像没写完的标记：丢掉，其余原样
        assert!(text.starts_with(out.as_str()) && text.len() - out.len() < MAX_TAG);
    }

    #[test]
    fn closing_tags_and_loose_syntax() {
        let (t, tags) = strip("<STATE Char=「416」 show=“生气”></state>哼。");
        assert_eq!(t, "哼。");
        assert_eq!(
            (tags[0].char.as_str(), tags[0].show.as_str()),
            ("416", "生气")
        );
        let (_, tags) = strip("<state show=happy inner=\"开心\" />");
        assert_eq!(tags[0].show, "happy");
    }

    fn ch(id: u64, name: &str, states: &[&str]) -> VnCharacter {
        VnCharacter {
            id,
            name: name.into(),
            on_stage: true,
            forms: states
                .iter()
                .enumerate()
                .map(|(i, s)| VnForm {
                    id: id * 10 + i as u64,
                    state: (*s).into(),
                    kind: FormKind::Image,
                    path: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn prompt_lists_only_characters_with_choices() {
        let chars = [
            ch(1, "HK416", &["normal", "fear", "love"]),
            ch(2, "路人", &["站着"]),
        ];
        let p = prompt(&chars).unwrap();
        assert!(p.contains("「HK416」：normal、fear、love"));
        assert!(!p.contains("路人"), "只有一个形象的人物不写进提示词");
        assert!(prompt(&[ch(2, "路人", &["站着"])]).is_none());
        let mut off = ch(1, "HK416", &["a", "b"]);
        off.on_stage = false;
        assert!(prompt(&[off]).is_none());
    }

    #[test]
    fn resolve_picks_latest_matching_tag_per_character() {
        let chars = [
            ch(1, "HK416", &["normal", "fear", "love"]),
            ch(2, "UMP45", &["笑", "冷"]),
        ];
        let t = |c: &str, s: &str| StageTag {
            char: c.into(),
            show: s.into(),
            ..StageTag::default()
        };
        // 从新到旧
        let tags = [
            t("ump45", "冷"),
            t("HK416", "不存在的状态"),
            t("HK416", "fear"),
            t("HK416", "love"),
        ];
        assert_eq!(resolve(&chars, &tags), [(1, 11, false), (2, 21, false)]);
        assert_eq!(
            resolve(&chars, &[]),
            [(1, 10, false), (2, 20, false)],
            "没有标记时显示第一个形象"
        );
        // 只有一个人物需要选择时，名字对不上的标记也算它的
        let one = [ch(1, "HK416", &["normal", "fear"])];
        assert_eq!(resolve(&one, &[t("416", "fear")]), [(1, 11, false)]);
        // 悄悄换的：最新的那个标记说了算
        let quiet = StageTag {
            kind: TagKind::Quiet,
            ..t("HK416", "fear")
        };
        assert_eq!(resolve(&one, std::slice::from_ref(&quiet)), [(1, 11, true)]);
        assert_eq!(
            resolve(&one, &[t("HK416", "normal"), quiet]),
            [(1, 10, false)]
        );
    }

    #[test]
    fn enter_and_exit_tools_decide_who_is_on_stage() {
        let tag = |c: &str, kind| StageTag {
            char: c.into(),
            kind,
            ..StageTag::default()
        };
        let mut chars = [ch(1, "A", &["x"]), ch(2, "B", &["x"])];
        chars[1].on_stage = false;
        // 从新到旧：A 最后一次是退场，B 走进来
        apply_presence(
            &mut chars,
            &[
                tag("a", TagKind::Exit),
                tag("B", TagKind::Enter),
                tag("A", TagKind::Enter),
                tag("C", TagKind::Exit),
            ],
        );
        assert!(!chars[0].on_stage && chars[1].on_stage);
        // 没写过的人物不动，别的标记不算
        let mut chars = [ch(1, "A", &["x"])];
        apply_presence(
            &mut chars,
            &[tag("A", TagKind::Offstage), tag("A", TagKind::State)],
        );
        assert!(chars[0].on_stage);
    }

    #[test]
    fn tool_bodies_name_a_character_and_a_state() {
        assert_eq!(parse_pick("A=怒", false), ("A".to_owned(), "怒".to_owned()));
        assert_eq!(
            parse_pick(" A ： 怒 ", true),
            ("A".to_owned(), "怒".to_owned())
        );
        assert_eq!(parse_pick("怒", false), (String::new(), "怒".to_owned()));
        assert_eq!(parse_pick("A", true), ("A".to_owned(), String::new()));
        assert_eq!(
            parse_pick("<state char=\"A\" show=\"怒\"/>", false),
            ("A".to_owned(), "怒".to_owned())
        );
    }
}
