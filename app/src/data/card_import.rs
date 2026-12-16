//! SillyTavern 角色卡的导入，照 SillyTavern 自己的读法（src/character-card-parser.js、src/endpoints/characters.js 的
//! importFromJson / importFromPng）。认得：
//! - JSON：有 spec 的（V2 `chara_card_v2`、V3 `chara_card_v3`）字段在 `data` 里；没有 spec、有 name 的是 V1，字段在顶层；
//!   有 char_name 的是 Pygmalion（gradio）的格式；
//! - PNG：tEXt 文字块里 `ccv3`（V3）或 `chara`（V2）的 base64 JSON，关键字不分大小写，两个都有时取 ccv3。
//!   图片卡与 SillyTavern 一样只有 PNG。
//!
//! 卡里的东西放到：名字、头像（卡本身那张图）→ 角色卡；system_prompt、description、personality、scenario、mes_example、
//! post_history_instructions → 角色卡的提示词（照 SillyTavern 的默认排法拼起来）；first_mes、alternate_greetings → 开场白与备选开场白
//! （有备选的，新对话随机挑一条）；extensions.depth_prompt → 角色备注（插进对话记录的深度、口吻照卡里的）；
//! character_book → 世界树里以角色命名、只给这个角色用的一个节点，条目挂在它下面（关键词一条是一条地存，
//! /表达式/ 的正则写法也认；次要关键词、插入深度、概率、大小写、全词匹配照 SillyTavern 的 convertCharacterBook 读）。
//! extensions.regex_scripts → 只在这个角色的对话里用的正则脚本。
//! 这里只有纯函数，读文件在工作台里做

use serde_json::Value;

use crate::data::attach::unbase64;
use crate::data::regex_io;
use crate::data::store::{CharacterCard, GreetingMode, KeyLogic, PresetRole, RegexScript, Settings, WorldEntry};
use crate::i18n::tr;

/// 卡的文件大小上限：PNG 卡带着一张大图，十几 MB 的也有
pub(crate) const MAX_BYTES: u64 = 32 << 20;

const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// 读出来的一张卡
#[derive(Debug, Default)]
pub(crate) struct StCard {
    pub(crate) name: String,
    pub(crate) prompt: String,
    pub(crate) greeting: String,
    pub(crate) greetings: Vec<String>,
    /// 角色备注：(文字, 深度, 口吻)
    pub(crate) note: Option<(String, u32, PresetRole)>,
    pub(crate) book_name: String,
    /// 世界书的条目：编号、父节点、角色在 apply 里填
    pub(crate) book: Vec<WorldEntry>,
    pub(crate) regex: Vec<RegexScript>,
    /// 作者、版本、作者备注、标签、收藏、群聊里多爱说话，以及 Silky 用不上的扩展字段（导出时写回去）
    pub(crate) creator: String,
    pub(crate) version: String,
    pub(crate) creator_notes: String,
    pub(crate) tags: Vec<String>,
    pub(crate) fav: bool,
    pub(crate) talkativeness: Option<f32>,
    pub(crate) extensions: Value,
}

/// 扩展字段里 Silky 自己读了的，不再原样留着。`world`（外部世界书的名字）没读：留着，导出时照写回去
const USED_EXTENSIONS: [&str; 4] = ["depth_prompt", "regex_scripts", "talkativeness", "fav"];

/// 数字或写成字符串的数字（SillyTavern 的 talkativeness 两种都有）
fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(t) => t.trim().parse().ok(),
        _ => None,
    }
}

impl StCard {
    /// 要新建几个带编号的东西：角色卡、世界书的节点与条目、正则脚本
    pub(crate) fn items(&self) -> usize {
        1 + if self.book.is_empty() { 0 } else { 1 + self.book.len() } + self.regex.len()
    }
}

/// 是不是 PNG（按文件头认）
pub(crate) fn is_png(b: &[u8]) -> bool {
    b.starts_with(PNG_SIG)
}

/// 从文件内容里取出角色卡的 JSON：JSON 文件直接读，PNG 读文字块
pub(crate) fn card_json(b: &[u8]) -> Result<Value, String> {
    if is_png(b) {
        return png_card(b).ok_or_else(|| tr("这张 PNG 里没有角色卡").to_owned());
    }
    let text = std::str::from_utf8(b).map_err(|_| tr("读不了文件：不是 UTF-8 文字").to_owned())?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| tr("不是角色卡（JSON 格式不对）").to_owned())
}

/// 读一张卡：文件内容 → 卡
pub(crate) fn parse(b: &[u8]) -> Result<StCard, String> {
    let v = card_json(b)?;
    from_value(&v).ok_or_else(|| tr("不是 SillyTavern 角色卡").to_owned())
}

// —— PNG ——

/// PNG 的文字块里 ccv3 优先，其次 chara
fn png_card(b: &[u8]) -> Option<Value> {
    let (mut v2, mut v3) = (None, None);
    let mut at = PNG_SIG.len();
    while at + 8 <= b.len() {
        let len = u32::from_be_bytes(b[at..at + 4].try_into().ok()?) as usize;
        let kind = &b[at + 4..at + 8];
        let data = b.get(at + 8..(at + 8).checked_add(len)?)?;
        if let Some((key, text)) = png_text(kind, data) {
            let slot = match key.to_ascii_lowercase().as_str() {
                "ccv3" => &mut v3,
                "chara" => &mut v2,
                _ => &mut None,
            };
            if slot.is_none() {
                *slot = b64_json(text.trim()).filter(is_card);
            }
        }
        if kind == b"IEND" {
            break;
        }
        at += 12 + len;
    }
    v3.or(v2)
}

/// tEXt 块 → (关键字, 文字)。SillyTavern 只读 tEXt：zTXt、iTXt 它不认，这里也不认
fn png_text<'a>(kind: &[u8], data: &'a [u8]) -> Option<(&'a str, String)> {
    if kind != b"tEXt" {
        return None;
    }
    let nul = data.iter().position(|&c| c == 0)?;
    let key = std::str::from_utf8(&data[..nul]).ok()?;
    // 文字是 Latin-1，base64 都在 ASCII 里
    Some((key, data[nul + 1..].iter().map(|&c| char::from(c)).collect()))
}

fn b64_json(text: &str) -> Option<Value> {
    let bytes = unbase64(text)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}').trim()).ok()
}

// —— 卡的字段 ——

/// 字段所在的那一层：有 spec 的在 data 里（data 缺了时同 SillyTavern 退回顶层），V1 在顶层
fn fields(v: &Value) -> &Value {
    match v.get("data") {
        Some(d) if d.is_object() && (v.get("spec").is_some() || d.get("name").is_some()) => d,
        _ => v,
    }
}

/// 是不是一张卡：同 SillyTavern，有 spec、name（V1）或 char_name（Pygmalion）的都算
fn is_card(v: &Value) -> bool {
    v.is_object() && (v.get("spec").is_some() || fields(v).get("name").is_some_and(Value::is_string) || v.get("char_name").is_some_and(Value::is_string))
}

/// Pygmalion（gradio）的字段换成 V1 的名字（同 SillyTavern 的 importFromJson）
fn from_gradio(v: &Value) -> Value {
    let g = |k: &str| v.get(k).cloned().unwrap_or(Value::String(String::new()));
    serde_json::json!({
        "name": g("char_name"), "description": g("char_persona"), "first_mes": g("char_greeting"),
        "mes_example": g("example_dialogue"), "scenario": g("world_scenario"),
    })
}

fn s<'a>(d: &'a Value, k: &str) -> &'a str {
    d.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// SillyTavern 的老写法（不分大小写）：<USER> → {{user}}，<BOT>、<CHAR>、<CHARIFNOTGROUP>、<GROUP> → {{char}}（一张卡只有一个角色）；
/// {{original}}（SillyTavern 里填的是全局的那一份）这里没有，去掉
fn macros(t: &str) -> String {
    static OLD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let old = OLD.get_or_init(|| regex::Regex::new(r"(?i)<(user|bot|char|charifnotgroup|group)>|\{\{original\}\}").unwrap());
    let t = old.replace_all(t, |c: &regex::Captures| match c.get(1).map(|m| m.as_str().to_ascii_lowercase()) {
        Some(w) if w == "user" => "{{user}}",
        Some(_) => "{{char}}",
        None => "",
    });
    t.trim().to_owned()
}

/// 对话示例：同 SillyTavern 的 parseMesExamples，按 <START> 分成几段，聊天补全里每段前面是 [Example Chat]
fn examples(t: &str) -> String {
    let t = t.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("<START>") {
        return String::new();
    }
    static START: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let start = START.get_or_init(|| regex::Regex::new(r"(?i)<START>").unwrap());
    let mut blocks: Vec<&str> = start.split(t).collect();
    // 不以 <START> 开头的，SillyTavern 在前面补一个：第一段也算一段
    if blocks.first().is_some_and(|b| b.trim().is_empty()) {
        blocks.remove(0);
    }
    blocks.iter().map(|b| format!("[Example Chat]\n{}", b.trim())).collect::<Vec<_>>().join("\n")
}

/// 提示词：SillyTavern 的默认故事串（系统提示词、描述、性格、场景），接着对话示例，历史后指令放在最后
/// （发给 AI 的文字不随界面语言变，标签用 SillyTavern 自己的写法）
fn prompt_of(d: &Value) -> String {
    let field = |k: &str| macros(s(d, k));
    let parts = [
        field("system_prompt"),
        field("description"),
        Some(field("personality")).filter(|t| !t.is_empty()).map(|t| format!("{{{{char}}}}'s personality: {t}")).unwrap_or_default(),
        Some(field("scenario")).filter(|t| !t.is_empty()).map(|t| format!("Scenario: {t}")).unwrap_or_default(),
        examples(&field("mes_example")),
        field("post_history_instructions"),
    ];
    parts.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// 口吻：SillyTavern 的 0 / 1 / 2（世界书）或 "system" / "user" / "assistant"（角色备注）
fn role_of(v: Option<&Value>) -> PresetRole {
    match v {
        Some(Value::Number(n)) if n.as_u64() == Some(1) => PresetRole::User,
        Some(Value::Number(n)) if n.as_u64() == Some(2) => PresetRole::Assistant,
        Some(Value::String(t)) if t == "user" => PresetRole::User,
        Some(Value::String(t)) if t == "assistant" => PresetRole::Assistant,
        _ => PresetRole::System,
    }
}

fn depth_of(v: Option<&Value>, default: u32) -> u32 {
    v.and_then(Value::as_u64).map_or(default, |d| d.min(u64::from(u32::MAX)) as u32)
}

/// 世界书条目在 SillyTavern 里插进对话记录时默认的深度（world-info.js 的 DEFAULT_DEPTH）
const BOOK_DEPTH: u32 = 4;

/// 世界书 → 世界树的条目（同 SillyTavern 的 convertCharacterBook）
fn book_of(d: &Value) -> (String, Vec<WorldEntry>) {
    let Some(book) = d.get("character_book").filter(|b| b.is_object()) else {
        return Default::default();
    };
    let list_of = |e: &Value, k: &str| -> Vec<String> {
        e.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned).collect()).unwrap_or_default()
    };
    let mut list: Vec<(i64, WorldEntry)> = book
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let text = macros(s(e, "content"));
            let keys = list_of(e, "keys");
            if text.is_empty() {
                return None;
            }
            let x = |k: &str| e.get("extensions").and_then(|x| x.get(k)).filter(|v| !v.is_null());
            let flag = |k: &str| x(k).and_then(Value::as_bool).unwrap_or(false);
            let num = |k: &str| x(k).and_then(Value::as_u64).map(|n| n.min(u64::from(u32::MAX)) as u32);
            let name = [s(e, "comment"), s(e, "name")].into_iter().map(str::trim).find(|n| !n.is_empty()).map_or_else(|| keys.first().cloned().unwrap_or_default(), str::to_owned);
            let order = e.get("insertion_order").and_then(Value::as_i64).unwrap_or(0);
            // 次要关键词只在 selective 开着时算
            let keys2 = if e.get("selective").and_then(Value::as_bool).unwrap_or(false) { list_of(e, "secondary_keys") } else { Vec::new() };
            let logic = KeyLogic::ALL.get(x("selectiveLogic").and_then(Value::as_u64).unwrap_or(0) as usize).copied().unwrap_or_default();
            // position 4 是插进对话记录（@depth），别的位置（角色前后、作者注释、示例前后）都和世界设定放在一起
            let deep = x("position").and_then(Value::as_u64) == Some(4);
            let chance = (x("useProbability").and_then(Value::as_bool) != Some(false))
                .then(|| x("probability").and_then(Value::as_u64))
                .flatten()
                .filter(|&p| p < 100)
                .map(|p| p as u8);
            Some((order, WorldEntry {
                name,
                // 关键词一条是一条地存：带逗号、/表达式/ 正则写法的都不拆散
                keys,
                text,
                // 同 SillyTavern 的 convertCharacterBook：disable = !enabled，没写 enabled 的也是关着的
                off: e.get("enabled").and_then(Value::as_bool) != Some(true),
                constant: e.get("constant").and_then(Value::as_bool).unwrap_or(false),
                keys2,
                logic,
                depth: deep.then(|| depth_of(x("depth"), BOOK_DEPTH)),
                role: role_of(x("role")),
                chance,
                case_sensitive: flag("case_sensitive"),
                whole_word: flag("match_whole_words"),
                scan_depth: num("scan_depth"),
                no_recurse: flag("exclude_recursion"),
                stop_recurse: flag("prevent_recursion"),
                ignore_budget: flag("ignore_budget"),
                sticky: num("sticky").unwrap_or(0),
                cooldown: num("cooldown").unwrap_or(0),
                delay: num("delay").unwrap_or(0),
                group: x("group").and_then(Value::as_str).unwrap_or("").trim().to_owned(),
                group_weight: num("group_weight").filter(|&w| w != 100),
                group_override: flag("group_override"),
                ..WorldEntry::default()
            }))
        })
        .collect();
    list.sort_by_key(|(order, _)| *order);
    (s(book, "name").trim().to_owned(), list.into_iter().map(|(_, e)| e).collect())
}

/// JSON → 卡。不像卡的为 None
pub(crate) fn from_value(v: &Value) -> Option<StCard> {
    if !is_card(v) {
        return None;
    }
    let gradio = (v.get("spec").is_none() && fields(v).get("name").is_none()).then(|| from_gradio(v));
    let d = gradio.as_ref().unwrap_or_else(|| fields(v));
    let (book_name, book) = book_of(d);
    // 正则脚本：regex_io 认得 data.extensions.regex_scripts、extensions.regex_scripts
    let regex = regex_io::parse(&v.to_string()).unwrap_or_default();
    // 同 SillyTavern 的 charaFormatData：备选开场白写成了一个字符串的也认
    let greetings = match d.get("alternate_greetings") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(macros).filter(|g| !g.is_empty()).collect(),
        Some(Value::String(g)) => Some(macros(g)).filter(|g| !g.is_empty()).into_iter().collect(),
        _ => Vec::new(),
    };
    let note = d.pointer("/extensions/depth_prompt").and_then(|n| {
        let text = macros(n.get("prompt")?.as_str()?);
        (!text.is_empty()).then(|| (text, depth_of(n.get("depth"), crate::data::store::NOTE_DEPTH), role_of(n.get("role"))))
    });
    let ext = d.get("extensions");
    let extensions = match ext {
        Some(Value::Object(m)) => {
            let rest: serde_json::Map<String, Value> = m.iter().filter(|(k, _)| !USED_EXTENSIONS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
            if rest.is_empty() { Value::Null } else { Value::Object(rest) }
        }
        _ => Value::Null,
    };
    // V1 卡把这几样放在顶层
    let talkativeness = number(ext.and_then(|e| e.get("talkativeness")).or_else(|| v.get("talkativeness"))).filter(|t| t.is_finite()).map(|t| t.clamp(0.0, 1.0) as f32);
    let fav = match ext.and_then(|e| e.get("fav")).or_else(|| v.get("fav")) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(t)) => t == "true",
        _ => false,
    };
    let tags = d.get("tags").or_else(|| v.get("tags")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect()).unwrap_or_default();
    let notes = [s(d, "creator_notes"), s(v, "creatorcomment")].into_iter().find(|n| !n.trim().is_empty()).unwrap_or("").trim().to_owned();
    Some(StCard {
        name: s(d, "name").trim().to_owned(),
        prompt: prompt_of(d),
        greeting: macros(s(d, "first_mes")),
        greetings,
        note,
        book_name,
        book,
        regex,
        creator: s(d, "creator").trim().to_owned(),
        version: s(d, "character_version").trim().to_owned(),
        creator_notes: notes,
        tags,
        fav,
        talkativeness,
        extensions,
    })
}

/// 新建了什么
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Added {
    pub(crate) character: u64,
    pub(crate) book: usize,
    pub(crate) regex: usize,
}

/// 把卡加进设置：新东西的编号从 base + 1 起，要 card.items() 个编号。avatar 是复制进数据目录的头像（空串用默认的）
pub(crate) fn apply(s: &mut Settings, card: StCard, base: u64, avatar: String) -> Added {
    let mut id = base;
    let mut next = move || {
        id += 1;
        id
    };
    let name = if card.name.is_empty() { tr("导入的角色").to_owned() } else { card.name };
    let character = next();
    let greeting_mode = if card.greeting.is_empty() && card.greetings.is_empty() { GreetingMode::Ai } else { GreetingMode::Custom };
    let random_greeting = !card.greetings.is_empty();
    let (note, note_depth, note_role) = card.note.map_or((String::new(), None, PresetRole::System), |(t, d, r)| (t, Some(d), r));
    s.characters.push(CharacterCard {
        id: character,
        name: name.clone(),
        avatar,
        prompt: card.prompt,
        greeting_mode,
        greeting: card.greeting,
        greetings: card.greetings,
        random_greeting,
        note,
        note_depth,
        note_role,
        creator: card.creator,
        version: card.version,
        creator_notes: card.creator_notes,
        tags: card.tags,
        fav: card.fav,
        talkativeness: card.talkativeness,
        extensions: card.extensions,
        ..CharacterCard::default()
    });
    let book = card.book.len();
    if book > 0 {
        // 整棵世界书只给这个角色用：设在节点上，条目跟着它
        let parent = next();
        s.world.push(WorldEntry { id: parent, name: if card.book_name.is_empty() { name } else { card.book_name }, character, ..WorldEntry::default() });
        for e in card.book {
            s.world.push(WorldEntry { id: next(), parent, ..e });
        }
    }
    let regex = card.regex.len();
    for mut r in card.regex {
        r.id = next();
        r.character = character;
        s.regex.push(r);
    }
    Added { character, book, regex }
}

#[cfg(test)]
#[path = "card_import_test.rs"]
mod tests;
