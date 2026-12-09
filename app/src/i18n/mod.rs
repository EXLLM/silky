//! 界面语言。界面上的文字在源码里直接写中文，显示前过一遍 `tr`：中文原样返回，别的语言按原文查表
//! （gettext 的做法：原文就是键，读代码时看到的就是界面上的字，不用再对照一份键名表）。
//! 表里没有的条目退回中文，不会显示成空白或键名；`tests` 扫一遍源码，保证每个 `tr("…")` 在每张表里都有。
//!
//! 只翻译界面：发给 AI 的提示词、存进文件的数据（对话标题、角色名……）不随语言变——
//! 换语言不改 AI 的行为，也不让同一份数据在两种语言下存成两样。
//!
//! 当前语言是一个全局量：绘制时随处要用，层层传参不划算；它只在启动时与设置里切换语言时写入，
//! 写入后所有窗口整树重画（silky_flat 每帧整树重建，没有按视图缓存的旧文字）。

mod en;

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::atomic::AtomicU8;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// 实际显示的语言
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lang {
    Zh,
    En,
}

/// 设置里选的语言：跟随系统，或固定一种
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Language {
    #[serde(rename = "zh")]
    Zh,
    #[serde(rename = "en")]
    En,
    /// 无法识别的值同样回落到它（serde 要求 other 写在最后一个变体上）
    #[default]
    #[serde(rename = "system", other)]
    System,
}

impl Language {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Zh, Self::En];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::System => 0,
            Self::Zh => 1,
            Self::En => 2,
        }
    }

    /// 选项上的名字：各语言的名字用它自己的文字写（不懂当前语言的人也认得出自己的那一项），
    /// 副标题是当前界面语言里的叫法
    pub(crate) fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::System => (tr("跟随系统"), system_name()),
            Self::Zh => ("简体中文", tr("中文")),
            Self::En => ("English", tr("英语")),
        }
    }
}

const ZH: u8 = 0;
const EN: u8 = 1;

/// 当前语言；启动前（以及单元测试里）是中文，与源码里写的一致
static CURRENT: AtomicU8 = AtomicU8::new(ZH);
/// 系统语言（启动时按 silky_flat 报的 locale 记下）
static SYSTEM: AtomicU8 = AtomicU8::new(ZH);

// 单元测试并行跑在多个线程上：切语言的测试不能让同时在比对中文界面文字的测试看到英文，测试里各线程各管各的
#[cfg(test)]
thread_local! {
    static TEST_CURRENT: std::cell::Cell<u8> = const { std::cell::Cell::new(ZH) };
    static TEST_SYSTEM: std::cell::Cell<u8> = const { std::cell::Cell::new(ZH) };
}

fn load(slot: &'static AtomicU8) -> u8 {
    #[cfg(test)]
    return if std::ptr::eq(slot, &CURRENT) { TEST_CURRENT.get() } else { TEST_SYSTEM.get() };
    #[cfg(not(test))]
    slot.load(std::sync::atomic::Ordering::Relaxed)
}

fn store(slot: &'static AtomicU8, v: u8) -> u8 {
    #[cfg(test)]
    return if std::ptr::eq(slot, &CURRENT) { TEST_CURRENT.replace(v) } else { TEST_SYSTEM.replace(v) };
    #[cfg(not(test))]
    slot.swap(v, std::sync::atomic::Ordering::Relaxed)
}

fn decode(v: u8) -> Lang {
    if v == EN {
        Lang::En
    } else {
        Lang::Zh
    }
}

fn encode(l: Lang) -> u8 {
    match l {
        Lang::Zh => ZH,
        Lang::En => EN,
    }
}

/// 启动时记下系统语言（BCP 47 标签，如 `zh-CN`、`en-US`）：中文的各种写法都算中文，其余一律英文
pub(crate) fn set_system_locale(tag: &str) {
    let zh = tag.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("zh"));
    store(&SYSTEM, encode(if zh { Lang::Zh } else { Lang::En }));
}

/// 按设置定下当前语言；返回是否变了（变了要整树重画）
pub(crate) fn apply(pref: Language) -> bool {
    let lang = match pref {
        Language::System => decode(load(&SYSTEM)),
        Language::Zh => Lang::Zh,
        Language::En => Lang::En,
    };
    store(&CURRENT, encode(lang)) != encode(lang)
}

pub(crate) fn lang() -> Lang {
    decode(load(&CURRENT))
}

/// “跟随系统”的副标题：系统此刻是哪种语言
fn system_name() -> &'static str {
    match decode(load(&SYSTEM)) {
        Lang::Zh => tr("中文"),
        Lang::En => tr("英语"),
    }
}

fn english() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| en::EN.iter().copied().collect())
}

/// 界面文字：当前语言下的写法。返回 `&'static str`，可以直接放进元素、常量表的对应位置
pub(crate) fn tr(zh: &'static str) -> &'static str {
    match lang() {
        Lang::Zh => zh,
        Lang::En => english().get(zh).copied().unwrap_or(zh),
    }
}

/// 同一句中文在不同地方要译成不同的词时（gettext 的 `pgettext`）：ctx 只用来查表，中文界面照样显示原文。
/// 例如开关一类选项里的“关闭”是 Off，窗口、面板上的“关闭”是 Close
pub(crate) fn trc(ctx: &'static str, zh: &'static str) -> &'static str {
    static TABLE: OnceLock<HashMap<(&'static str, &'static str), &'static str>> = OnceLock::new();
    match lang() {
        Lang::Zh => zh,
        Lang::En => TABLE.get_or_init(|| en::EN_CTX.iter().map(|&(c, z, e)| ((c, z), e)).collect()).get(&(ctx, zh)).copied().unwrap_or_else(|| tr(zh)),
    }
}

/// 静态表里的界面文字（gettext 的 `N_`）：编译期原样返回，只是标出来让测试检查英文表；显示时再过 `tr`。
/// 表是 `static` / `const`，里面调不了 `tr`
pub(crate) const fn t(zh: &'static str) -> &'static str {
    zh
}

/// 带参数的界面文字：先 `tr` 再把 `{}` 依次换成参数（各语言的语序不同，参数的位置写在译文里）。
/// 译文里的 `{s}` 是英文的复数词尾：前一个参数是 1 时为空，否则为 s（“1 conversation”“2 conversations”）
pub(crate) fn trf(zh: &'static str, args: &[&dyn Display]) -> String {
    let tpl = tr(zh);
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut args = args.iter();
    let mut last = String::new();
    let mut rest = tpl;
    loop {
        let (at, plural) = match (rest.find("{}"), rest.find("{s}")) {
            (Some(a), Some(p)) if p < a => (p, true),
            (Some(a), _) => (a, false),
            (None, Some(p)) => (p, true),
            (None, None) => break,
        };
        out.push_str(&rest[..at]);
        if plural {
            if last != "1" {
                out.push('s');
            }
            rest = &rest[at + 3..];
            continue;
        }
        match args.next() {
            Some(a) => {
                last = a.to_string();
                out.push_str(&last);
            }
            None => out.push_str("{}"),
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_source_text() {
        apply(Language::En);
        assert_eq!(tr("这一句不在表里"), "这一句不在表里");
        assert_eq!(tr("跟随系统"), "System");
        assert_eq!(trc("开关", "关闭"), "Off");
        assert_eq!(tr("关闭"), "Close");
        apply(Language::Zh);
        assert_eq!(tr("跟随系统"), "跟随系统");
        assert_eq!(trc("开关", "关闭"), "关闭");
    }

    #[test]
    fn fills_arguments_in_translation_order() {
        assert_eq!(trf("{} 与 {}", &[&1, &"b"]), "1 与 b");
        assert_eq!(trf("少了参数 {} {}", &[&1]), "少了参数 1 {}");
        apply(Language::En);
        assert_eq!(trf("共 {} 个对话，自动保存在本机", &[&1]), "1 conversation, saved automatically on this device");
        assert_eq!(trf("共 {} 个对话，自动保存在本机", &[&3]), "3 conversations, saved automatically on this device");
        assert_eq!(trf("{} · {} 条消息", &[&"Today", &1]), "Today · 1 message");
        apply(Language::Zh);
    }

    #[test]
    fn system_locale_picks_chinese_only_for_zh() {
        for (tag, want) in [("zh-CN", Lang::Zh), ("zh_TW", Lang::Zh), ("ZH", Lang::Zh), ("en-US", Lang::En), ("ja-JP", Lang::En), ("", Lang::En)] {
            set_system_locale(tag);
            apply(Language::System);
            assert_eq!(lang(), want, "{tag}");
        }
        set_system_locale("zh-CN");
        apply(Language::Zh);
    }

    /// 源码里每个 `tr("…")` / `trf("…", …)` / `t("…")` 在英文表里都要有；表里也不留源码里已经没有的条目
    #[test]
    fn every_source_string_is_translated() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut used = std::collections::BTreeSet::new();
        let mut used_ctx = std::collections::BTreeSet::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("i18n/en.rs") {
                    let src = std::fs::read_to_string(&p).unwrap();
                    // 跳过文件末尾的内联测试，外置测试模块的声明后面还有产品代码。
                    let marker = "\n#[cfg(test)]\nmod ";
                    let tests = src.match_indices(marker).find(|(at, _)| src[at + marker.len()..].lines().next().is_some_and(|line| line.trim_end().ends_with('{')));
                    let src = tests.map_or(src.as_str(), |(at, _)| &src[..at]);
                    for call in ["tr(\"", "trf(\"", "t(\""] {
                        let mut rest = src;
                        while let Some(at) = rest.find(call) {
                            // 前一个字符是标识符的一部分时不是这两个函数（如 attr("…")）
                            let before = rest[..at].chars().next_back();
                            rest = &rest[at + call.len()..];
                            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                                continue;
                            }
                            let end = rest.find('"').unwrap();
                            // 与编译器读出来的字符串一致：表里的键是转义过的
                            used.insert(rest[..end].replace("\\n", "\n"));
                        }
                    }
                    // trc("语境", "原文")
                    let mut rest = src;
                    while let Some(at) = rest.find("trc(\"") {
                        let before = rest[..at].chars().next_back();
                        rest = &rest[at + 5..];
                        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                            continue;
                        }
                        let ctx_end = rest.find('"').unwrap();
                        let ctx = rest[..ctx_end].to_owned();
                        let zh = rest[ctx_end..].split('"').nth(2).unwrap().to_owned();
                        used_ctx.insert((ctx, zh));
                    }
                }
            }
        }
        let table = english();
        let missing: Vec<_> = used.iter().filter(|s| !table.contains_key(s.as_str())).collect();
        assert!(missing.is_empty(), "英文表缺这些条目：{missing:#?}");
        let stale: Vec<_> = en::EN.iter().map(|(k, _)| *k).filter(|k| !used.contains(*k)).collect();
        assert!(stale.is_empty(), "英文表里这些条目源码已经不用了：{stale:#?}");
        let mut seen = std::collections::HashSet::new();
        let dup: Vec<_> = en::EN.iter().map(|(k, _)| *k).filter(|k| !seen.insert(*k)).collect();
        assert!(dup.is_empty(), "英文表里重复的条目：{dup:#?}");
        for (zh, en) in en::EN {
            assert_eq!(zh.matches("{}").count(), en.matches("{}").count(), "参数个数对不上：{zh} → {en}");
        }
        let table_ctx: std::collections::BTreeSet<_> = en::EN_CTX.iter().map(|&(c, z, _)| (c.to_owned(), z.to_owned())).collect();
        assert_eq!(table_ctx.len(), en::EN_CTX.len(), "带语境的英文表里有重复的条目");
        let missing: Vec<_> = used_ctx.difference(&table_ctx).collect();
        assert!(missing.is_empty(), "带语境的英文表缺这些条目：{missing:#?}");
        let stale: Vec<_> = table_ctx.difference(&used_ctx).collect();
        assert!(stale.is_empty(), "带语境的英文表里这些条目源码已经不用了：{stale:#?}");
    }
}
