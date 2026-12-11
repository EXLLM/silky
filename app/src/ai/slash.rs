//! 斜杠命令（SillyTavern 的 STscript 里常用的那部分）：只管拆，执行在 view/chat/slash.rs。
//! 写法：`/命令 名字=值 其余的参数`，几条用 `|` 连起来，前一条的结果是后一条的 {{pipe}}（后一条没写参数时也直接当参数）。
//! 值可以加引号（"带 空格"）；`\|` 是字面上的竖线

/// 一条命令
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cmd {
    /// 命令名，小写，不带斜杠
    pub(crate) name: String,
    /// 名字=值 的参数
    pub(crate) named: Vec<(String, String)>,
    /// 其余的参数，原样（去掉两头空白）
    pub(crate) rest: String,
}

impl Cmd {
    pub(crate) fn arg(&self, key: &str) -> Option<&str> {
        self.named.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
    }
}

/// 这段输入是不是命令：以斜杠开头、斜杠后面紧跟着字母（“/ 不是命令”“//注释”都不算）
pub(crate) fn is_script(text: &str) -> bool {
    let t = text.trim_start();
    t.strip_prefix('/').and_then(|r| r.chars().next()).is_some_and(|c| c.is_alphabetic())
}

/// 按不在引号里、没被转义的 `|` 拆开
fn split_pipes(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            '|' if !quoted => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    parts
}

/// 去掉一层引号
fn unquote(v: &str) -> String {
    v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(v).to_owned()
}

/// 一条命令：名字，前面的 名字=值，其余的
fn parse_one(text: &str) -> Option<Cmd> {
    let t = text.trim().strip_prefix('/')?;
    let end = t.find(char::is_whitespace).unwrap_or(t.len());
    let name = t[..end].to_lowercase();
    if name.is_empty() {
        return None;
    }
    let mut rest = t[end..].trim_start();
    let mut named = Vec::new();
    // 开头的 名字=值 一个个取下来：名字是字母、数字、横线、下划线
    loop {
        let Some(eq) = rest.find('=') else { break };
        let key = &rest[..eq];
        if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
            break;
        }
        let after = &rest[eq + 1..];
        let (value, next) = if let Some(q) = after.strip_prefix('"') {
            match q.find('"') {
                Some(i) => (&after[..i + 2], &after[i + 2..]),
                None => (after, ""),
            }
        } else {
            let i = after.find(char::is_whitespace).unwrap_or(after.len());
            (&after[..i], &after[i..])
        };
        named.push((key.to_lowercase(), unquote(value)));
        rest = next.trim_start();
    }
    Some(Cmd { name, named, rest: unquote(rest.trim()) })
}

/// 拆开一段命令；有一段不是命令（没以斜杠开头）的为 Err，带着那一段
pub(crate) fn parse(text: &str) -> Result<Vec<Cmd>, String> {
    split_pipes(text).iter().filter(|p| !p.trim().is_empty()).map(|p| parse_one(p).ok_or_else(|| p.trim().to_owned())).collect()
}

/// 认得的命令与说明（/help 列出来）
pub(crate) const HELP: &[(&str, &str)] = &[
    ("/impersonate 或 /代写", crate::i18n::t("AI 以你的口吻写一句，放进输入框")),
    ("/regenerate", crate::i18n::t("重新生成最后一条回复")),
    ("/trigger", crate::i18n::t("让 AI 回一句（不用你先说话）")),
    ("/send 文字", crate::i18n::t("发一条消息，不让 AI 回")),
    ("/hide 3 或 /hide 2-5", crate::i18n::t("隐藏这几条消息（从 0 数），不发给 AI")),
    ("/unhide 3", crate::i18n::t("取消隐藏")),
    ("/cut 3 或 /cut 2-5", crate::i18n::t("删掉这几条消息")),
    ("/note 文字", crate::i18n::t("设当前对话的作者注释")),
    ("/note-depth 4、/note-frequency 1、/note-role user", crate::i18n::t("作者注释插的深度、频率、口吻")),
    ("/persona 名字", crate::i18n::t("换成这个用户身份")),
    ("/setvar key=名字 值、/getvar 名字", crate::i18n::t("对话变量；/addvar、/incvar、/decvar、/flushvar 同理")),
    ("/setglobalvar、/getglobalvar", crate::i18n::t("全局变量，所有对话共用")),
    ("/gen 要求", crate::i18n::t("让 AI 按要求写一段（不进对话），结果交给下一条命令")),
    ("/setinput 文字", crate::i18n::t("放进输入框")),
    ("/echo 文字", crate::i18n::t("在输入框上方显示一行字")),
    ("/pass 文字", crate::i18n::t("原样交给下一条命令")),
    ("/help", crate::i18n::t("列出这些命令")),
];

/// 打出斜杠时输入框上方弹出的菜单里的一项
pub(crate) struct Entry {
    /// 命令名，不带斜杠
    pub(crate) name: &'static str,
    /// 也认得的写法（菜单里按它们也找得到）
    pub(crate) alias: &'static [&'static str],
    /// 要写的参数的样子；空的是不用写参数、选了就执行
    pub(crate) args: &'static str,
    pub(crate) desc: &'static str,
}

const fn e(name: &'static str, alias: &'static [&'static str], args: &'static str, desc: &'static str) -> Entry {
    Entry { name, alias, args, desc }
}

/// 菜单里的命令，常用的在前
pub(crate) const MENU: &[Entry] = &[
    e("impersonate", &["imp", "代写"], "", crate::i18n::t("AI 以你的口吻写一句，放进输入框")),
    e("regenerate", &["regen"], "", crate::i18n::t("重新生成最后一条回复")),
    e("trigger", &[], "", crate::i18n::t("让 AI 回一句（不用你先说话）")),
    e("send", &[], crate::i18n::t("文字"), crate::i18n::t("发一条消息，不让 AI 回")),
    e("hide", &[], "2-5", crate::i18n::t("隐藏这几条消息（从 0 数），不发给 AI")),
    e("unhide", &[], "2-5", crate::i18n::t("取消隐藏")),
    e("cut", &["del"], "2-5", crate::i18n::t("删掉这几条消息")),
    e("note", &[], crate::i18n::t("文字"), crate::i18n::t("设当前对话的作者注释")),
    e("note-depth", &["depth"], "4", crate::i18n::t("作者注释插在倒数第几条")),
    e("note-frequency", &["freq", "note-freq"], "1", crate::i18n::t("作者注释每几条插一次")),
    e("note-role", &[], "system", crate::i18n::t("作者注释的口吻：system、user 或 assistant")),
    e("persona", &[], crate::i18n::t("名字"), crate::i18n::t("换成这个用户身份")),
    e("setvar", &[], crate::i18n::t("key=名字 值"), crate::i18n::t("设一个对话变量")),
    e("getvar", &[], crate::i18n::t("名字"), crate::i18n::t("读一个对话变量")),
    e("setglobalvar", &[], crate::i18n::t("key=名字 值"), crate::i18n::t("设一个全局变量，所有对话共用")),
    e("getglobalvar", &[], crate::i18n::t("名字"), crate::i18n::t("读一个全局变量")),
    e("gen", &[], crate::i18n::t("要求"), crate::i18n::t("让 AI 按要求写一段（不进对话），结果交给下一条命令")),
    e("setinput", &[], crate::i18n::t("文字"), crate::i18n::t("放进输入框")),
    e("echo", &[], crate::i18n::t("文字"), crate::i18n::t("在输入框上方显示一行字")),
    e("help", &["?"], "", crate::i18n::t("列出这些命令")),
];

/// 输入框里正在打命令名（斜杠开头、还没打空格）时菜单里列哪些：命令名或别名以打了的开头。不是在打命令名时为空
pub(crate) fn menu(text: &str) -> Vec<&'static Entry> {
    let Some(typed) = text.trim_start().strip_prefix('/') else { return Vec::new() };
    if typed.contains(char::is_whitespace) || typed.starts_with('/') {
        return Vec::new();
    }
    let typed = typed.to_lowercase();
    MENU.iter().filter(|e| e.name.starts_with(&typed) || e.alias.iter().any(|a| a.starts_with(&typed))).collect()
}

/// 消息的范围：`3`、`2-5`、`5-2`（闭区间）。写错了为 None
pub(crate) fn range(text: &str) -> Option<(usize, usize)> {
    let t = text.trim();
    let (a, b) = t.split_once('-').map_or((t, t), |(a, b)| (a.trim(), b.trim()));
    let (a, b): (usize, usize) = (a.parse().ok()?, b.parse().ok()?);
    Some((a.min(b), a.max(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pipes_named_args_and_quotes() {
        let c = parse(r#"/setvar key=hp 10 | /getvar hp|/echo "a | b" \| c"#).unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!((c[0].name.as_str(), c[0].arg("KEY"), c[0].rest.as_str()), ("setvar", Some("hp"), "10"));
        assert_eq!((c[1].name.as_str(), c[1].rest.as_str()), ("getvar", "hp"));
        assert_eq!(c[2].rest, r#""a | b" | c"#, "引号里的竖线不拆，转义的竖线是字面的");
        let q = parse(r#"/gen lock=on name="多 个 字" 写一首诗"#).unwrap();
        assert_eq!(q[0].named, [("lock".to_owned(), "on".to_owned()), ("name".to_owned(), "多 个 字".to_owned())]);
        assert_eq!(q[0].rest, "写一首诗");
        assert_eq!(parse("/echo a=b=c").unwrap()[0].named, [("a".to_owned(), "b=c".to_owned())]);
        assert_eq!(parse("/echo 一=二").unwrap()[0].arg("一"), Some("二"));
        assert_eq!(parse("/echo x | 不是命令"), Err("不是命令".to_owned()));
    }

    #[test]
    fn script_detection_and_ranges() {
        assert!(is_script("/impersonate") && is_script("  /hide 3") && is_script("/代写"));
        assert!(!is_script("/ 空格") && !is_script("//注释") && !is_script("普通的话") && !is_script("/"));
        assert_eq!(range("3"), Some((3, 3)));
        assert_eq!(range("5-2"), Some((2, 5)));
        assert_eq!(range("x"), None);
    }

    #[test]
    fn menu_lists_commands_being_typed() {
        let names = |t: &str| menu(t).iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names("/").len(), MENU.len());
        assert_eq!(names("/re"), ["regenerate"]);
        assert_eq!(names("/代"), ["impersonate"], "别名也找得到");
        assert_eq!(names("/note-"), ["note-depth", "note-frequency", "note-role"]);
        assert!(names("/note 文字").is_empty() && names("你好").is_empty() && names("//").is_empty());
    }
}
