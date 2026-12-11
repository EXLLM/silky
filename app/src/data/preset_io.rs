//! 对话预设与技能的导入导出，都是纯函数，读写文件在工作台里做。
//! 预设是 SillyTavern 的 Chat Completion 预设（JSON）：prompts 是条目，prompt_order 定先后与开关，顶层还有采样参数。
//! 认不得的字段原样留着，导出时写回去，拿回 SillyTavern 里还是同一套。
//! 技能是 Claude 的 SKILL.md：开头 `---` 之间是 name、description 等字段，后面是正文

use serde_json::{json, Map, Value};

use crate::data::store::{ChatPreset, ModelParams, PresetEntry, PresetPlace, PresetRole, Skill};
use crate::i18n::tr;

/// 比这还大的文件不读
pub(crate) const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// SillyTavern 给 Chat Completion 用的那个“角色”：prompt_order 里一般就是它
const ST_ORDER_ID: i64 = 100001;

/// 采样参数：(SillyTavern 里的字段, 程序里的参数键)
const ST_PARAMS: [(&str, &str); 7] = [
    ("temperature", "temperature"),
    ("top_p", "top_p"),
    ("top_k", "top_k"),
    ("frequency_penalty", "frequency_penalty"),
    ("presence_penalty", "presence_penalty"),
    ("openai_max_tokens", "max_tokens"),
    ("seed", "seed"),
];

/// SillyTavern 自带的条目：(identifier, 名称, 是不是占位条目)
pub(crate) const ST_BUILTIN: [(&str, &str, bool); 12] = [
    ("main", "Main Prompt", false),
    ("worldInfoBefore", "World Info (before)", true),
    ("personaDescription", "Persona Description", true),
    ("charDescription", "Char Description", true),
    ("charPersonality", "Char Personality", true),
    ("scenario", "Scenario", true),
    ("enhanceDefinitions", "Enhance Definitions", false),
    ("nsfw", "Auxiliary Prompt", false),
    ("worldInfoAfter", "World Info (after)", true),
    ("dialogueExamples", "Chat Examples", true),
    ("chatHistory", "Chat History", true),
    ("jailbreak", "Post-History Instructions", false),
];

/// 新建预设时的条目：SillyTavern 默认预设的排法（只取条目与顺序），主提示词是自己写的一句
pub(crate) fn default_entries() -> Vec<PresetEntry> {
    ST_BUILTIN
        .iter()
        .map(|&(identifier, name, marker)| PresetEntry {
            identifier: identifier.to_owned(),
            name: name.to_owned(),
            marker,
            system_prompt: true,
            on: !matches!(identifier, "enhanceDefinitions" | "nsfw" | "jailbreak"),
            content: if identifier == "main" {
                "You are {{char}}. Continue the story with {{user}}, replying in character.".to_owned()
            } else {
                String::new()
            },
            ..PresetEntry::default()
        })
        .collect()
}

fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// 读 SillyTavern 的预设。条目、参数之外的字段都留在 extra 里；编号由调用的人填
pub(crate) fn parse_preset(text: &str, file_name: &str) -> Result<ChatPreset, String> {
    let Ok(Value::Object(mut top)) = serde_json::from_str::<Value>(text) else {
        return Err(tr("不是 SillyTavern 预设（JSON 格式不对）").into());
    };
    let prompts = match top.remove("prompts") {
        Some(Value::Array(a)) => a,
        _ => return Err(tr("不是 SillyTavern 的对话预设：没有 prompts").into()),
    };
    let order = top.remove("prompt_order");
    // 先后与开关：取 100001 那一份，没有就取第一份
    let lists: Vec<&Map<String, Value>> = order.as_ref().and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default();
    let list = lists.iter().find(|o| o.get("character_id").and_then(Value::as_i64) == Some(ST_ORDER_ID)).or(lists.first());
    let ordered: Vec<(String, bool)> = list
        .and_then(|o| o.get("order"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter().filter_map(|x| {
                    Some((x.get("identifier")?.as_str()?.to_owned(), x.get("enabled").and_then(Value::as_bool).unwrap_or(true)))
                }).collect()
        })
        .unwrap_or_default();

    let mut entries: Vec<PresetEntry> = Vec::new();
    for p in prompts {
        let Value::Object(mut m) = p else { continue };
        let mut take = |k: &str| m.remove(k).unwrap_or(Value::Null);
        let identifier = str_of(&take("identifier"));
        if identifier.is_empty() {
            continue;
        }
        let builtin = ST_BUILTIN.iter().find(|b| b.0 == identifier);
        let name = match str_of(&take("name")) {
            n if n.trim().is_empty() => builtin.map_or_else(|| identifier.clone(), |b| b.1.to_owned()),
            n => n,
        };
        let role = match take("role").as_str() {
            Some("user") => PresetRole::User,
            Some("assistant") => PresetRole::Assistant,
            _ => PresetRole::System,
        };
        let content = str_of(&take("content"));
        let marker = take("marker").as_bool().unwrap_or(builtin.is_some_and(|b| b.2));
        let system_prompt = take("system_prompt").as_bool().unwrap_or(false);
        let place = if take("injection_position").as_i64() == Some(1) { PresetPlace::InChat } else { PresetPlace::Relative };
        let depth = take("injection_depth").as_u64().unwrap_or(4).min(10_000) as u32;
        let order = take("injection_order").as_i64().unwrap_or(100).clamp(-100_000, 100_000) as i32;
        let forbid_overrides = take("forbid_overrides").as_bool().unwrap_or(false);
        let enabled = take("enabled").as_bool();
        if entries.iter().any(|e| e.identifier == identifier) {
            continue;
        }
        entries.push(PresetEntry {
            id: 0,
            on: enabled.unwrap_or(true),
            identifier,
            name,
            role,
            content,
            marker,
            system_prompt,
            place,
            depth,
            order,
            forbid_overrides,
            extra: m,
        });
    }
    if entries.is_empty() {
        return Err(tr("预设里没有条目").into());
    }
    // 按 prompt_order 排：排进去的按它的开关；没排进去的在 SillyTavern 里不发，放到后面并关掉
    if !ordered.is_empty() {
        let mut sorted = Vec::with_capacity(entries.len());
        for (identifier, on) in &ordered {
            if let Some(i) = entries.iter().position(|e| &e.identifier == identifier) {
                let mut e = entries.remove(i);
                e.on = *on;
                sorted.push(e);
            }
        }
        for mut e in entries {
            e.on = false;
            sorted.push(e);
        }
        entries = sorted;
    }

    let mut params = ModelParams::default();
    for (st, key) in ST_PARAMS {
        let Some(v) = top.get(st) else { continue };
        let text = match v {
            Value::Number(n) if key == "seed" && n.as_i64().is_some_and(|s| s < 0) => continue,
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        params.values.insert(key.to_owned(), text);
    }
    if let Some(r) = top.get("reasoning_effort").and_then(Value::as_str).filter(|r| matches!(*r, "low" | "medium" | "high")) {
        params.values.insert("reasoning_effort".to_owned(), r.to_owned());
    }
    let name = top.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned).unwrap_or_else(|| {
        let stem = std::path::Path::new(file_name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if stem.trim().is_empty() { tr("导入的预设").to_owned() } else { stem }
    });
    Ok(ChatPreset { id: 0, name, entries, use_params: !params.values.is_empty(), params, extra: top })
}

/// 写成 SillyTavern 认得的预设：条目进 prompts，先后与开关进 prompt_order（100001），参数写回顶层
pub(crate) fn export_preset(p: &ChatPreset) -> String {
    let mut top = p.extra.clone();
    for (st, key) in ST_PARAMS {
        let Some(v) = p.params.values.get(key).map(|v| v.trim()).filter(|v| !v.is_empty()) else { continue;
        };
        if let Ok(n) = v.parse::<i64>() {
            top.insert(st.to_owned(), json!(n));
        } else if let Some(n) = v.parse::<f64>().ok().filter(|f| f.is_finite()) {
            top.insert(st.to_owned(), json!(n));
        }
    }
    if let Some(r) = p.params.values.get("reasoning_effort").filter(|r| !r.trim().is_empty()) {
        top.insert("reasoning_effort".to_owned(), json!(r.trim()));
    }
    let prompts: Vec<Value> = p
        .entries
        .iter()
        .map(|e| {
            let mut m = e.extra.clone();
            m.insert("identifier".into(), json!(e.identifier));
            m.insert("name".into(), json!(e.name));
            m.insert("system_prompt".into(), json!(e.system_prompt));
            m.insert("marker".into(), json!(e.marker));
            if !e.marker {
                let role = match e.role {
                    PresetRole::System => "system",
                    PresetRole::User => "user",
                    PresetRole::Assistant => "assistant",
                };
                m.insert("role".into(), json!(role));
                m.insert("content".into(), json!(e.content));
            }
            m.insert("injection_position".into(), json!(if e.place == PresetPlace::InChat { 1 } else { 0 }));
            m.insert("injection_depth".into(), json!(e.depth));
            m.insert("injection_order".into(), json!(e.order));
            m.insert("forbid_overrides".into(), json!(e.forbid_overrides));
            Value::Object(m)
        })
        .collect();
    let order: Vec<Value> = p.entries.iter().map(|e| json!({ "identifier": e.identifier, "enabled": e.on })).collect();
    top.insert("prompts".into(), Value::Array(prompts));
    top.insert("prompt_order".into(), json!([{ "character_id": ST_ORDER_ID, "order": order }]));
    serde_json::to_string_pretty(&Value::Object(top)).unwrap_or_default()
}

// —— 技能 ——

/// 读 SKILL.md。dir 是文件所在的目录（技能附带的文件在那里），stem 是没有 name 字段时用的名字
pub(crate) fn parse_skill(text: &str, dir: &str, stem: &str) -> Result<Skill, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut body = text;
    let mut lines = text.split_inclusive('\n');
    if lines.next().is_some_and(|l| l.trim_end() == "---") {
        let mut used = text.split_inclusive('\n').next().map_or(0, str::len);
        let mut head: Vec<&str> = Vec::new();
        let mut closed = false;
        for l in lines {
            used += l.len();
            if l.trim_end() == "---" {
                closed = true;
                break;
            }
            head.push(l.trim_end_matches(['\r', '\n']));
        }
        if closed {
            fields = front_matter(&head);
            body = &text[used..];
        }
    }
    let get = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v.trim().to_owned()).unwrap_or_default();
    let mut name = get("name");
    if name.is_empty() {
        name = body.lines().find_map(|l| l.trim().strip_prefix("# ")).map(str::trim).unwrap_or(stem).to_owned();
    }
    let body = body.trim().to_owned();
    if name.trim().is_empty() && body.is_empty() {
        return Err(tr("文件里没有技能").into());
    }
    let keys = get("keywords");
    let keys = keys.trim_start_matches('[').trim_end_matches(']');
    let keys = keys.split(',').map(|k| k.trim().trim_matches(['"', '\'']).to_owned()).filter(|k| !k.is_empty()).collect::<Vec<_>>().join(", ");
    Ok(Skill {
        id: 0,
        name: name.trim().to_owned(),
        description: get("description"),
        keys,
        body,
        off: false,
        always: get("always") == "true",
        dir: dir.to_owned(),
    })
}

/// 开头那段的字段：`键: 值`。值可以带引号，也可以是 `>`、`|` 开头的多行文字（下面缩进的几行）
fn front_matter(lines: &[&str]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        i += 1;
        if l.starts_with([' ', '\t']) || l.trim_start().starts_with('#') {
            continue;
        }
        let Some((k, v)) = l.split_once(':') else { continue;
        };
        let v = v.trim();
        let value = if v.starts_with('>') || v.starts_with('|') {
            let mut parts = Vec::new();
            while i < lines.len() && (lines[i].starts_with([' ', '\t']) || lines[i].trim().is_empty()) {
                parts.push(lines[i].trim());
                i += 1;
            }
            let sep = if v.starts_with('>') { " " } else { "\n" };
            parts.join(sep).trim().to_owned()
        } else if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
            let inner = &v[1..v.len() - 1];
            if v.starts_with('"') { inner.replace("\\\"", "\"").replace("\\n", "\n") } else { inner.replace("''", "'") }
        } else {
            v.to_owned()
        };
        out.push((k.trim().to_owned(), value));
    }
    out
}

/// 写成 SKILL.md
pub(crate) fn export_skill(s: &Skill) -> String {
    let q = |t: &str| serde_json::to_string(&t.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let mut out = format!("---\nname: {}\ndescription: {}\n", q(s.name.trim()), q(s.description.trim()));
    let keys: Vec<String> = crate::ai::prompt::split_keys(&s.keys).map(|k| serde_json::to_string(k).unwrap_or_default()).collect();
    if !keys.is_empty() {
        out.push_str(&format!("keywords: [{}]\n", keys.join(", ")));
    }
    if s.always {
        out.push_str("always: true\n");
    }
    out.push_str("---\n\n");
    out.push_str(s.body.trim());
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: &str = r#"{
        "temperature": 1.1, "top_p": 0.9, "openai_max_tokens": 600, "seed": -1, "squash_system_messages": true,
        "prompts": [
            {"identifier": "main", "name": "Main Prompt", "system_prompt": true, "role": "system", "content": "Be {{char}}.", "marker": false},
            {"identifier": "chatHistory", "name": "Chat History", "system_prompt": true, "marker": true},
            {"identifier": "abc-1", "name": "Note", "role": "user", "content": "Stay in character", "injection_position": 1, "injection_depth": 2, "custom_field": 7},
            {"identifier": "jailbreak", "name": "", "role": "system", "content": "Go on.", "system_prompt": true},
            {"identifier": "orphan", "name": "Unused", "content": "x"}
        ],
        "prompt_order": [
            {"character_id": 100000, "order": [{"identifier": "main", "enabled": false}]},
            {"character_id": 100001, "order": [
                {"identifier": "main", "enabled": true},
                {"identifier": "abc-1", "enabled": true},
                {"identifier": "chatHistory", "enabled": true},
                {"identifier": "jailbreak", "enabled": false}
            ]}
        ]
    }"#;

    #[test]
    fn reads_sillytavern_order_toggles_and_params() {
        let p = parse_preset(ST, "My Preset.json").unwrap();
        assert_eq!(p.name, "My Preset");
        let ids: Vec<(&str, bool)> = p.entries.iter().map(|e| (e.identifier.as_str(), e.on)).collect();
        assert_eq!(ids, [("main", true), ("abc-1", true), ("chatHistory", true), ("jailbreak", false), ("orphan", false)]);
        let note = &p.entries[1];
        assert_eq!((note.role, note.place, note.depth), (PresetRole::User, PresetPlace::InChat, 2));
        assert_eq!(p.entries[3].name, "Post-History Instructions", "空名字用 SillyTavern 的默认名");
        assert!(p.entries[2].marker);
        assert_eq!(p.params.values.get("temperature").map(String::as_str), Some("1.1"));
        assert_eq!(p.params.values.get("max_tokens").map(String::as_str), Some("600"));
        assert!(!p.params.values.contains_key("seed"), "seed -1 是不固定");
        assert!(p.use_params);
    }

    #[test]
    fn export_round_trips_and_keeps_unknown_fields() {
        let mut p = parse_preset(ST, "x.json").unwrap();
        p.entries[0].content = "Changed".into();
        p.entries.swap(1, 2);
        let text = export_preset(&p);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["squash_system_messages"], true);
        assert_eq!(v["prompts"][2]["custom_field"], 7);
        let back = parse_preset(&text, "x.json").unwrap();
        assert_eq!(back.entries.iter().map(|e| e.identifier.as_str()).collect::<Vec<_>>(), ["main", "chatHistory", "abc-1", "jailbreak", "orphan"]);
        assert_eq!(back.entries[0].content, "Changed");
        assert_eq!(back.params, p.params);
        assert_eq!(back.entries[4].on, false);
    }

    #[test]
    fn rejects_files_that_are_not_presets() {
        assert!(parse_preset("{\"format\": \"silky-prompts\"}", "a.json").is_err());
        assert!(parse_preset("not json", "a.json").is_err());
        assert!(parse_preset("{\"prompts\": []}", "a.json").is_err());
    }

    #[test]
    fn default_preset_has_the_sillytavern_layout() {
        let e = default_entries();
        assert_eq!(e.len(), 12);
        assert!(e.iter().any(|e| e.identifier == "chatHistory" && e.marker && e.on));
    }

    #[test]
    fn reads_skill_md() {
        let md = "---\nname: pdf-tools\ndescription: >\n  Work with PDF files.\n  Use when asked about PDFs.\nkeywords: [pdf, \"表单\"]\n---\n\n# PDF\n\nUse pypdf.\n";
        let s = parse_skill(md, "/skills/pdf", "SKILL").unwrap();
        assert_eq!(s.name, "pdf-tools");
        assert_eq!(s.description, "Work with PDF files. Use when asked about PDFs.");
        assert_eq!(s.keys, "pdf, 表单");
        assert_eq!(s.body, "# PDF\n\nUse pypdf.");
        assert_eq!(s.dir, "/skills/pdf");
        let back = parse_skill(&export_skill(&s), "/skills/pdf", "SKILL").unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn skill_without_front_matter_takes_the_heading() {
        let s = parse_skill("# 写周报\n按模板写。", "", "weekly").unwrap();
        assert_eq!((s.name.as_str(), s.body.as_str()), ("写周报", "# 写周报\n按模板写。"));
        assert!(parse_skill("   ", "", "").is_err());
    }
}
