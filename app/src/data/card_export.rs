//! 角色卡导出成 SillyTavern 的卡：JSON（chara_card_v2）或 PNG（头像里塞 tEXt 文字块 `chara` 与 `ccv3`，同 SillyTavern 的 write）。
//! 写进去的：名字、提示词（整段放进 description）、开场白与备选开场白、角色备注（depth_prompt）、只给这个角色用的世界树节点
//! （连同子树，变成 character_book）、只给这个角色用的正则脚本、作者、版本、作者备注、标签、收藏、群聊里多爱说话，
//! 以及导入时留着的扩展字段。读回来用 card_import

use serde_json::{json, Map, Value};

use crate::ai::prompt::character_world;
use crate::data::attach::base64;
use crate::data::regex_io;
use crate::data::store::{CharacterCard, GreetingMode, KeyLogic, PresetRole, Settings, WorldEntry};

fn role_num(r: PresetRole) -> u64 {
    match r {
        PresetRole::System => 0,
        PresetRole::User => 1,
        PresetRole::Assistant => 2,
    }
}

fn role_name(r: PresetRole) -> &'static str {
    match r {
        PresetRole::System => "system",
        PresetRole::User => "user",
        PresetRole::Assistant => "assistant",
    }
}

/// 一个世界树节点 → 世界书条目（同 SillyTavern 的 convertWorldInfoToCharacterBook）
fn book_entry(e: &WorldEntry, i: usize) -> Value {
    let keys: Vec<&str> = e.keys.iter().map(String::as_str).collect();
    let keys2: Vec<&str> = e.keys2.iter().map(String::as_str).collect();
    let logic = KeyLogic::ALL.iter().position(|l| *l == e.logic).unwrap_or(0);
    // SillyTavern 的正则关键词是 /表达式/ 的写法（见 ai/world.rs 的 compile_key）。它的 use_regex 是整条一起算的：
    // 只有全部都是正则写法时才开（混着字面关键词时开了会把字面的也当正则）
    let is_regex = crate::ai::world::is_regex_key;
    let regex_keys = !keys.is_empty() && keys.iter().all(|k| is_regex(k)) && keys2.iter().all(|k| is_regex(k));
    json!({
        "id": i,
        "keys": keys,
        "secondary_keys": keys2,
        "comment": e.name,
        "content": e.text,
        "constant": e.constant,
        "selective": !keys2.is_empty(),
        "insertion_order": 100,
        "enabled": !e.off,
        "position": "after_char",
        "use_regex": regex_keys,
        "extensions": {
            // 4 是插进对话记录（@depth），1 是角色设定后面
            "position": if e.depth.is_some() { 4 } else { 1 },
            "depth": e.depth.unwrap_or(4),
            "role": role_num(e.role),
            "probability": e.chance.map_or(100, u32::from),
            "useProbability": true,
            "selectiveLogic": logic,
            "case_sensitive": e.case_sensitive,
            "match_whole_words": e.whole_word,
            "scan_depth": e.scan_depth,
            "exclude_recursion": e.no_recurse,
            "prevent_recursion": e.stop_recurse,
            "ignore_budget": e.ignore_budget,
            "sticky": if e.sticky > 0 { Some(e.sticky) } else { None },
            "cooldown": if e.cooldown > 0 { Some(e.cooldown) } else { None },
            "delay": if e.delay > 0 { Some(e.delay) } else { None },
            "group": e.group,
            "group_weight": e.group_weight.unwrap_or(100),
            "group_override": e.group_override,
            "display_index": i,
        },
    })
}

/// 角色卡 → SillyTavern 的卡（V2，顶层也写上 V1 的几个字段，同 SillyTavern 导出的样子）
pub(crate) fn card_value(s: &Settings, c: &CharacterCard) -> Value {
    let first = if c.greeting_mode == GreetingMode::Custom { c.greeting.trim().to_owned() } else { String::new() };
    let greetings: Vec<&str> = if c.greeting_mode == GreetingMode::Custom { c.greetings.iter().map(|g| g.trim()).filter(|g| !g.is_empty()).collect() } else { Vec::new() };
    let mut ext: Map<String, Value> = match &c.extensions {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };
    ext.insert("talkativeness".into(), json!(c.talkativeness.unwrap_or(0.5).to_string()));
    ext.insert("fav".into(), json!(c.fav));
    // 导入时留着的外部世界书名字照写回去；没有的写空（SillyTavern 自己导出的样子）
    ext.entry(String::from("world")).or_insert(json!(""));
    if !c.note.trim().is_empty() {
        ext.insert("depth_prompt".into(), json!({ "prompt": c.note, "depth": c.note_depth(), "role": role_name(c.note_role) }));
    }
    let regex: Vec<Value> = s.regex.iter().filter(|r| r.character == c.id).map(regex_io::export_one).collect();
    if !regex.is_empty() {
        ext.insert("regex_scripts".into(), Value::Array(regex));
    }
    let entries = character_world(&s.world, c.id);
    let book = (!entries.is_empty()).then(|| {
        // 最上面那个节点的名字当世界书的名字；只有名字、没写内容的节点（目录）不写进去
        let name = entries.first().map_or(String::new(), |e| e.name.clone());
        let list: Vec<Value> = entries.iter().filter(|e| !e.text.trim().is_empty()).enumerate().map(|(i, e)| book_entry(e, i)).collect();
        json!({ "name": name, "entries": list, "extensions": {} })
    });
    let mut data = json!({
        "name": c.name,
        "description": c.prompt,
        "personality": "",
        "scenario": "",
        "first_mes": first,
        "mes_example": "",
        "creator_notes": c.creator_notes,
        "system_prompt": "",
        "post_history_instructions": "",
        "alternate_greetings": greetings,
        "tags": c.tags,
        "creator": c.creator,
        "character_version": c.version,
        "extensions": Value::Object(ext),
    });
    if let Some(b) = book {
        data["character_book"] = b;
    }
    json!({
        "name": c.name,
        "description": c.prompt,
        "personality": "",
        "scenario": "",
        "first_mes": first,
        "mes_example": "",
        "creatorcomment": c.creator_notes,
        "avatar": "none",
        "talkativeness": c.talkativeness.unwrap_or(0.5).to_string(),
        "fav": c.fav,
        "tags": c.tags,
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "data": data,
    })
}

/// 同一张卡写成 V3（ccv3 文字块用）
fn v3_of(card: &Value) -> Value {
    let mut v = card.clone();
    v["spec"] = json!("chara_card_v3");
    v["spec_version"] = json!("3.0");
    if let Some(d) = v.get_mut("data") {
        d["group_only_greetings"] = json!([]);
    }
    v
}

/// PNG 的一个块：长度、类型、内容、CRC
fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(kind);
    out.extend(data);
    out.extend(crc32(&[kind.as_slice(), data].concat()).to_be_bytes());
    out
}

fn crc32(b: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &x in b {
        c ^= u32::from(x);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// 一张 PNG 里去掉原来的 chara、ccv3 文字块，在 IEND 前写进这张卡（V2 写进 chara，V3 写进 ccv3）。不是 PNG 的为 None
pub(crate) fn png_with_card(png: &[u8], card: &Value) -> Option<Vec<u8>> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !png.starts_with(SIG) {
        return None;
    }
    let mut out = SIG.to_vec();
    let mut at = SIG.len();
    while at + 12 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().ok()?) as usize;
        let end = at.checked_add(12 + len).filter(|&e| e <= png.len())?;
        let kind = &png[at + 4..at + 8];
        let data = &png[at + 8..at + 8 + len];
        if kind == b"IEND" {
            for (key, v) in [("chara", card.clone()), ("ccv3", v3_of(card))] {
                let text = base64(v.to_string().as_bytes());
                out.extend(chunk(b"tEXt", &[key.as_bytes(), b"\0", text.as_bytes()].concat()));
            }
            out.extend(&png[at..end]);
            return Some(out);
        }
        let ours = kind == b"tEXt" && data.split(|&b| b == 0).next().is_some_and(|k| k.eq_ignore_ascii_case(b"chara") || k.eq_ignore_ascii_case(b"ccv3"));
        if !ours {
            out.extend(&png[at..end]);
        }
        at = end;
    }
    None
}

/// 头像换成 PNG（卡总要有一张图：没有头像时用一张灰色的方图）
pub(crate) fn avatar_png(avatar: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let img = match avatar.map(image::load_from_memory) {
        Some(Ok(img)) => img,
        Some(Err(e)) => return Err(e.to_string()),
        None => image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(400, 600, image::Rgb([96, 96, 104]))),
    };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::card_import;
    use crate::data::store::RegexScript;

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.characters.push(CharacterCard {
            id: 1,
            name: "艾琳".into(),
            prompt: "{{char}} 是图书管理员".into(),
            greeting_mode: GreetingMode::Custom,
            greeting: "欢迎".into(),
            greetings: vec!["又见面了".into()],
            note: "记得 {{user}}".into(),
            note_depth: Some(2),
            note_role: PresetRole::User,
            creator: "某人".into(),
            version: "1.2".into(),
            creator_notes: "说明".into(),
            tags: vec!["奇幻".into()],
            fav: true,
            talkativeness: Some(0.8),
            extensions: json!({ "custom": 1 }),
            ..CharacterCard::default()
        });
        s.world.push(WorldEntry { id: 10, name: "图书馆".into(), character: 1, ..WorldEntry::default() });
        s.world.push(WorldEntry { id: 11, parent: 10, name: "禁书".into(), keys: vec!["禁书区".into()], text: "在地下".into(), depth: Some(3), sticky: 2, group: "g".into(), ..WorldEntry::default() });
        s.world.push(WorldEntry { id: 12, name: "别人的".into(), keys: vec!["x".into()], text: "y".into(), ..WorldEntry::default() });
        s.regex.push(RegexScript { id: 20, name: "去星号".into(), find: "/\\*/g".into(), character: 1, ..RegexScript::default() });
        s
    }

    #[test]
    fn json_round_trips_through_import() {
        let s = settings();
        let v = card_value(&s, &s.characters[0]);
        let back = card_import::from_value(&v).unwrap();
        assert_eq!((back.name.as_str(), back.prompt.as_str(), back.greeting.as_str()), ("艾琳", "{{char}} 是图书管理员", "欢迎"));
        assert_eq!(back.greetings, ["又见面了"]);
        assert_eq!(back.note, Some(("记得 {{user}}".into(), 2, PresetRole::User)));
        assert_eq!((back.creator.as_str(), back.version.as_str(), back.creator_notes.as_str(), back.tags.clone(), back.fav), ("某人", "1.2", "说明", vec!["奇幻".to_owned()], true));
        assert_eq!(back.talkativeness, Some(0.8));
        assert_eq!(back.extensions, json!({ "custom": 1 }), "导入时留着的扩展字段原样写回");
        assert_eq!(back.book_name, "图书馆");
        assert_eq!(back.book.len(), 1, "只给这个角色用的子树；目录节点没有内容不写");
        let e = &back.book[0];
        assert_eq!((e.name.as_str(), e.keys.as_slice(), e.depth, e.sticky, e.group.as_str(), e.off), ("禁书", &["禁书区".to_owned()][..], Some(3), 2, "g", false));
        assert_eq!(back.regex.len(), 1);
    }

    /// 带逗号的关键词、正则写法的关键词、外部世界书的名字：导出再读回来都不走样
    #[test]
    fn tricky_keys_and_world_name_survive_the_round_trip() {
        let mut s = settings();
        s.world[1].keys = vec!["Smith, J.".into(), "/gr(a|e)y/i".into()];
        s.characters[0].extensions = json!({ "world": "共享世界书" });
        let v = card_value(&s, &s.characters[0]);
        assert_eq!(v.pointer("/data/extensions/world"), Some(&json!("共享世界书")), "外部世界书的名字原样写回");
        let (keys, use_regex) = (v.pointer("/data/character_book/entries/0/keys"), v.pointer("/data/character_book/entries/0/use_regex"));
        assert_eq!(keys, Some(&json!(["Smith, J.", "/gr(a|e)y/i"])), "带逗号的不再被拆散");
        assert_eq!(use_regex, Some(&json!(false)), "混着字面关键词的不开整条的正则");
        let back = card_import::from_value(&v).unwrap();
        assert_eq!(back.book[0].keys, ["Smith, J.", "/gr(a|e)y/i"]);
        assert_eq!(back.extensions, json!({ "world": "共享世界书" }));
        // 全是正则写法的：导出开 use_regex，读回来照常
        let mut s2 = settings();
        s2.world[1].keys = vec!["/^龙$/".into()];
        let v2 = card_value(&s2, &s2.characters[0]);
        assert_eq!(v2.pointer("/data/character_book/entries/0/use_regex"), Some(&json!(true)));
        assert_eq!(card_import::from_value(&v2).unwrap().book[0].keys, ["/^龙$/"]);
    }

    #[test]
    fn png_carries_both_chunks_and_replaces_old_ones() {
        let s = settings();
        let v = card_value(&s, &s.characters[0]);
        let png = avatar_png(None).unwrap();
        let once = png_with_card(&png, &v).unwrap();
        let twice = png_with_card(&once, &v).unwrap();
        assert_eq!(once.len(), twice.len(), "原来的 chara、ccv3 去掉了再写");
        let back = card_import::parse(&twice).unwrap();
        assert_eq!(back.name, "艾琳");
        assert!(image::load_from_memory(&twice).is_ok(), "CRC 对，图还能读");
        assert!(png_with_card(b"not png", &v).is_none());
        assert_eq!(crc32(b"IEND"), 0xae42_6082);
    }
}
