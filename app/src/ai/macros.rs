//! 提示词里的宏（对照 SillyTavern 的 macros.js）：{{user}}、{{char}}、时间日期、随机、掷骰、最近的消息、
//! 对话变量与全局变量（{{getvar}}、{{setvar}}……）。宏可以套宏（里面的先展开），名字不分大小写，不认得的原样留着。
//! 变量的改动先记在 Env 里：真发出请求时调用方写回对话与设置，预览时丢掉

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

/// 宏展开时看得到的东西
pub(crate) struct Env<'a> {
    pub(crate) user: &'a str,
    pub(crate) char_name: &'a str,
    /// 群聊的成员名字（逗号隔开）；单人对话是角色的名字
    pub(crate) group: String,
    /// 最近的一条消息、最近一条用户的、最近一条 AI 的
    pub(crate) last: [&'a str; 3],
    /// 对话里的消息数（{{lastMessageId}} 是它减一）
    pub(crate) len: usize,
    /// 离对方上一次说话过了多少秒；不知道为 None
    pub(crate) idle: Option<u64>,
    pub(crate) model: &'a str,
    /// 输入框里还没发出去的字
    pub(crate) input: &'a str,
    /// {{pick}} 的种子（对话的编号）：同一个对话里同一处挑的总是同一个
    pub(crate) seed: u64,
    pub(crate) vars: RefCell<BTreeMap<String, String>>,
    pub(crate) globals: RefCell<BTreeMap<String, String>>,
    /// 此刻（Unix 毫秒）与本地时区比 UTC 快多少秒
    pub(crate) now_ms: u64,
    pub(crate) offset: i64,
    pub(crate) picks: Cell<u32>,
}

impl<'a> Env<'a> {
    /// 只知道名字（没有对话的地方）
    pub(crate) fn basic(user: &'a str, char_name: &'a str) -> Self {
        Self {
            user,
            char_name,
            group: char_name.to_owned(),
            last: [""; 3],
            len: 0,
            idle: None,
            model: "",
            input: "",
            seed: 0,
            vars: RefCell::default(),
            globals: RefCell::default(),
            now_ms: crate::data::store::now_ms(),
            offset: local_offset(),
            picks: Cell::new(0),
        }
    }
}

/// 本地时区比 UTC 快多少秒（Windows 上取不到，按 UTC 算）
pub(crate) fn local_offset() -> i64 {
    #[cfg(unix)]
    {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
        let mut tm: libc::tm = unsafe {
            // SAFETY: libc::tm 是只有整数与指针字段的 C 结构体，全零是合法的值，下面马上由 localtime_r 填好
            std::mem::zeroed()
        };
        // SAFETY: 两个指针都指向这里活着的局部变量；localtime_r 是可重入的版本，不碰全局状态
        let ok = unsafe { !libc::localtime_r(&now, &mut tm).is_null() };
        if ok {
            return tm.tm_gmtoff as i64;
        }
    }
    0
}

/// 不靠外部库的随机数：此刻的纳秒与一个计数混在一起
fn random(modulo: u64) -> u64 {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()).hash(&mut h);
    COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed).hash(&mut h);
    h.finish() % modulo.max(1)
}

/// 自 1970-01-01 起的天数 → 公历年月日（Howard Hinnant 的 civil_from_days）
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

const WEEKDAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];

/// 本地时间（加上 extra 小时）：(年, 月, 日, 时, 分, 星期几)
fn clock(env: &Env, extra_hours: i64) -> (i64, u32, u32, i64, i64, &'static str) {
    let secs = (env.now_ms / 1000) as i64 + env.offset + extra_hours * 3600;
    let days = secs.div_euclid(86_400);
    let (y, m, d) = civil(days);
    let s = secs.rem_euclid(86_400);
    (y, m, d, s / 3600, s / 60 % 60, WEEKDAYS[days.rem_euclid(7) as usize])
}

/// 多久：几秒、几分钟、几小时、几天（同 SillyTavern 用的 moment.humanize，英文）
fn humanize(secs: u64) -> String {
    match secs {
        0..45 => "a few seconds".into(),
        45..90 => "a minute".into(),
        90..2700 => format!("{} minutes", (secs + 30) / 60),
        2700..5400 => "an hour".into(),
        5400..79_200 => format!("{} hours", (secs + 1800) / 3600),
        79_200..129_600 => "a day".into(),
        _ => format!("{} days", (secs + 43_200) / 86_400),
    }
}

/// 掷骰：2d6+1、d20、3d8-2；写错了为 None
fn roll(spec: &str) -> Option<i64> {
    let spec = spec.trim().to_lowercase();
    let spec = if spec.chars().all(|c| c.is_ascii_digit()) { format!("1d{spec}") } else { spec };
    let (count, rest) = spec.split_once('d')?;
    let count: u64 = if count.trim().is_empty() { 1 } else { count.trim().parse().ok()? };
    let (sides, bonus) = match rest.find(['+', '-']) {
        Some(i) => (&rest[..i], rest[i..].replace(' ', "").parse::<i64>().ok()?),
        None => (rest, 0),
    };
    let sides: u64 = sides.trim().parse().ok()?;
    if count == 0 || count > 1000 || sides == 0 || sides > 1_000_000 {
        return None;
    }
    Some((0..count).map(|_| random(sides) as i64 + 1).sum::<i64>() + bonus)
}

/// 宏的参数：`name::a::b`、`name:a,b`（random、pick 的旧写法）或 `name a b`
fn args<'s>(inner: &'s str, name_len: usize) -> Vec<&'s str> {
    let rest = &inner[name_len..];
    if let Some(r) = rest.strip_prefix("::") {
        r.split("::").collect()
    } else if let Some(r) = rest.strip_prefix(':') {
        if r.contains("::") { r.split("::").collect() } else { r.split(',').map(str::trim).collect() }
    } else {
        rest.split_whitespace().collect()
    }
}

/// 变量的值按数字加：都是数字时相加，不是的话接在后面（同 SillyTavern 的 addvar）
fn add_to(old: &str, v: &str) -> String {
    match (old.trim().parse::<f64>(), v.trim().parse::<f64>()) {
        (Ok(a), Ok(b)) => num(a + b),
        _ if old.is_empty() => v.to_owned(),
        _ => format!("{old}{v}"),
    }
}

fn num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 { format!("{}", x as i64) } else { x.to_string() }
}

/// 一个宏的值；不认得为 None
fn eval(inner: &str, env: &Env, trim: &mut bool) -> Option<String> {
    let t = inner.trim();
    if t.starts_with("//") {
        return Some(String::new());
    }
    let lower = t.to_lowercase();
    let word = lower.split([':', ' ']).next().unwrap_or("");
    let a = || args(t, word.len());
    let var = |globals: bool| if globals { &env.globals } else { &env.vars };
    let s = |x: &str| Some(x.to_owned());
    match word {
        "user" => s(env.user),
        "char" => s(env.char_name),
        "group" => s(&env.group),
        "charifnotgroup" => s(&env.group),
        "newline" => s("\n"),
        "noop" => s(""),
        "trim" => {
            *trim = true;
            s("")
        }
        "input" => s(env.input),
        "model" => s(env.model),
        "lastmessage" => s(env.last[0]),
        "lastusermessage" => s(env.last[1]),
        "lastcharmessage" => s(env.last[2]),
        "lastmessageid" => Some(env.len.saturating_sub(1).to_string()),
        "idle_duration" => Some(env.idle.map_or_else(|| "just now".to_owned(), humanize)),
        "time" | "isotime" => {
            let (.., h, m, _) = clock(env, 0);
            Some(format!("{h:02}:{m:02}"))
        }
        "date" | "isodate" => {
            let (y, mo, d, ..) = clock(env, 0);
            Some(format!("{y}-{mo:02}-{d:02}"))
        }
        "weekday" => Some(clock(env, 0).5.to_owned()),
        w if w.starts_with("time_utc") => {
            let shift: i64 = w["time_utc".len()..].parse().ok()?;
            let (.., h, m, _) = clock(env, shift - env.offset / 3600);
            Some(format!("{h:02}:{m:02}"))
        }
        "random" => {
            let opts = a();
            (!opts.is_empty()).then(|| opts[random(opts.len() as u64) as usize].to_owned())
        }
        "pick" => {
            let opts = a();
            if opts.is_empty() {
                return None;
            }
            let k = env.picks.get();
            env.picks.set(k + 1);
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (env.seed, t, k).hash(&mut h);
            Some(opts[(h.finish() % opts.len() as u64) as usize].to_owned())
        }
        "roll" => roll(&a().join("")).map(|n| n.to_string()),
        "reverse" => Some(a().join(":").chars().rev().collect()),
        "getvar" | "getglobalvar" => Some(var(word == "getglobalvar").borrow().get(a().first()?.trim()).cloned().unwrap_or_default()),
        "setvar" | "setglobalvar" => {
            let v = a();
            let name = v.first()?.trim().to_owned();
            var(word == "setglobalvar").borrow_mut().insert(name, v.get(1..).map(|r| r.join("::")).unwrap_or_default());
            s("")
        }
        "addvar" | "addglobalvar" => {
            let v = a();
            let name = v.first()?.trim().to_owned();
            let add = v.get(1..).map(|r| r.join("::")).unwrap_or_default();
            let mut vars = var(word == "addglobalvar").borrow_mut();
            let next = add_to(vars.get(&name).map_or("", String::as_str), &add);
            vars.insert(name, next);
            s("")
        }
        "incvar" | "decvar" | "incglobalvar" | "decglobalvar" => {
            let name = a().first()?.trim().to_owned();
            let mut vars = var(word.contains("global")).borrow_mut();
            let step = if word.starts_with("inc") { "1" } else { "-1" };
            let next = add_to(vars.get(&name).map_or("0", String::as_str), step);
            vars.insert(name, next.clone());
            Some(next)
        }
        _ => None,
    }
}

/// 从 at（指向 "{{"）起找配对的 "}}"：里面的宏套多少层都算上。找不到为 None
fn closing(text: &str, at: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = at;
    let b = text.as_bytes();
    while i + 1 < b.len() {
        if b[i] == b'{' && b[i + 1] == b'{' {
            depth += 1;
            i += 2;
        } else if b[i] == b'}' && b[i + 1] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

fn expand_into(text: &str, env: &Env, trim: &mut bool, depth: u32) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let Some(j) = closing(rest, i) else {
            out.push_str(&rest[i..]);
            return out;
        };
        let raw = &rest[i + 2..j];
        // 注释里的不展开；别的先展开里面套着的
        let inner = if raw.trim_start().starts_with("//") || depth > 8 { raw.to_owned() } else { expand_into(raw, env, trim, depth + 1) };
        match eval(&inner, env, trim) {
            Some(v) => out.push_str(&v),
            None => {
                out.push_str("{{");
                out.push_str(&inner);
                out.push_str("}}");
            }
        }
        rest = &rest[j + 2..];
    }
    out.push_str(rest);
    out
}

/// 展开一段文字里的宏，以及旧写法 <USER>、<BOT>、<CHAR>
pub(crate) fn expand(text: &str, env: &Env) -> String {
    if !text.contains("{{") && !text.contains('<') {
        return text.to_owned();
    }
    let mut trim = false;
    let out = expand_into(text, env, &mut trim, 0);
    let out = out.replace("<USER>", env.user).replace("<BOT>", env.char_name).replace("<CHAR>", env.char_name);
    if trim { out.trim().to_owned() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env<'static> {
        Env { now_ms: 1_765_200_000_000, offset: 8 * 3600, last: ["末", "问", "答"], len: 5, idle: Some(600), ..Env::basic("小明", "林") }
    }

    #[test]
    fn names_time_and_messages() {
        let e = env();
        // 2025-12-08 13:20 UTC，东八区 21:20，星期一
        assert_eq!(expand("{{User}} 和 {{char}}，{{date}} {{time}} {{weekday}}", &e), "小明 和 林，2025-12-08 21:20 Monday");
        assert_eq!(expand("{{time_UTC-5}}", &e), "08:20");
        assert_eq!(expand("{{lastMessage}}/{{lastUserMessage}}/{{lastCharMessage}}/{{lastMessageId}}", &e), "末/问/答/4");
        assert_eq!(expand("{{idle_duration}}", &e), "10 minutes");
        assert_eq!(expand("a{{// 说明 {{user}}}}b{{noop}}{{unknown}}<BOT>", &e), "ab{{unknown}}林");
        assert_eq!(expand("  x {{trim}} ", &e), "x");
        assert_eq!(expand("open {{ never", &e), "open {{ never");
    }

    #[test]
    fn random_pick_roll() {
        let e = env();
        for _ in 0..20 {
            assert!(["a", "b"].contains(&expand("{{random::a::b}}", &e).as_str()));
            assert!(["x", "y"].contains(&expand("{{random:x,y}}", &e).as_str()));
            let n: i64 = expand("{{roll:2d6+1}}", &e).parse().unwrap();
            assert!((3..=13).contains(&n));
        }
        assert_eq!(expand("{{roll 1d1}}", &e), "1");
        assert_eq!(expand("{{roll:zz}}", &e), "{{roll:zz}}");
        let a = expand("{{pick::p::q::r}}", &Env { seed: 7, ..env() });
        assert_eq!(a, expand("{{pick::p::q::r}}", &Env { seed: 7, ..env() }), "同一个对话、同一处挑的一样");
    }

    #[test]
    fn variables_nest_and_persist_in_env() {
        let e = env();
        assert_eq!(expand("{{setvar::hp::10}}{{addvar::hp::5}}{{getvar::hp}}", &e), "15");
        assert_eq!(expand("{{incvar::n}}{{incvar::n}}{{decvar::m}}", &e), "12-1", "incvar 返回加完的值");
        assert_eq!(expand("{{setvar::who::{{user}}}}{{getvar::who}}", &e), "小明", "里面套着的先展开");
        assert_eq!(expand("{{addvar::s::ab}}{{addvar::s::cd}}{{getvar::s}}", &e), "abcd");
        assert_eq!(expand("{{setglobalvar::g::1}}{{getglobalvar::g}}{{getvar::g}}", &e), "1");
        assert_eq!(e.vars.borrow().get("hp").map(String::as_str), Some("15"));
        assert_eq!(e.globals.borrow().get("g").map(String::as_str), Some("1"));
    }

    #[test]
    fn calendar() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_430), (2025, 12, 8));
        assert_eq!(civil(-1), (1969, 12, 31));
    }
}
