//! 给角色卡导入聊天记录：认得三种写法
//! - 本程序自己的对话文件（`{"messages": [{"role", "text"}]}`，对话目录里的那种）
//! - 一列消息（`[{"role": "user", "content": "…"}]`，OpenAI 的写法；text 也认）
//! - SillyTavern 导出的 .jsonl：一行一条，`{"name", "is_user", "mes"}`，第一行是元数据（没有 mes），跳过
//!
//! 文件来自外面，不可信：限制大小与条数，角色只认用户与助手，空消息丢掉

use serde_json::Value;

use crate::data::store::{StoredMsg, StoredRole};
use crate::i18n::tr;

/// 文件最大多少字节
pub(crate) const MAX_BYTES: u64 = 32 << 20;
/// 最多导入多少条消息（多出来的是最早的那些，丢掉）
const MAX_MESSAGES: usize = 20_000;

/// 一条消息的角色与文字
fn message_of(v: &Value) -> Option<StoredMsg> {
    let o = v.as_object()?;
    let text = ["text", "content", "mes"].iter().find_map(|k| match o.get(*k)? {
        Value::String(s) => Some(s.clone()),
        // OpenAI 的多段内容：只取文字段
        Value::Array(parts) => Some(parts.iter().filter_map(|p| p.get("text")?.as_str()).collect::<Vec<_>>().join("\n")),
        _ => None,
    })?;
    let role = match o.get("role").and_then(Value::as_str) {
        Some("user") => StoredRole::User,
        Some("assistant" | "model" | "bot" | "char") => StoredRole::Assistant,
        Some(_) => return None,
        None => match o.get("is_user").and_then(Value::as_bool) {
            Some(true) => StoredRole::User,
            Some(false) => StoredRole::Assistant,
            None => return None,
        },
    };
    let text: std::sync::Arc<str> = crate::util::sanitize_text(text.trim(), false).into();
    (!text.is_empty()).then(|| StoredMsg { role, text,
        speaker: 0,
        heard: None, hidden: Vec::new(), timers: Vec::new(), attachments: Vec::new(), sources: Vec::new(), calls: Vec::new(), took: Default::default(), ghost: false })
}

fn capped(mut v: Vec<StoredMsg>) -> Result<Vec<StoredMsg>, String> {
    if v.is_empty() {
        return Err(tr("文件里没有找到聊天消息").into());
    }
    if v.len() > MAX_MESSAGES {
        v.drain(..v.len() - MAX_MESSAGES);
    }
    Ok(v)
}

/// 读出文件里的消息
pub(crate) fn parse(text: &str) -> Result<Vec<StoredMsg>, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        let list = match &v {
            Value::Array(a) => a,
            Value::Object(o) => match o.get("messages").or_else(|| o.get("chat")) {
                Some(Value::Array(a)) => a,
                _ => return Err(tr("认不出这个文件：没有 messages").into()),
            },
            _ => return Err(tr("认不出这个文件").into()),
        };
        return capped(list.iter().filter_map(message_of).collect());
    }
    // 一行一条（.jsonl）：读不了的行跳过，一行都读不了才算错
    let mut out = Vec::new();
    let mut parsed = 0usize;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            parsed += 1;
            out.extend(message_of(&v));
        }
    }
    if parsed == 0 {
        return Err(tr("认不出这个文件：不是 JSON，也不是一行一条的 JSONL").into());
    }
    capped(out)
}

/// 读文件：太大、读不了、不是普通文件都报错。大小以实际读到的为准（管道、/proc 底下的文件报告的大小是 0，读起来却没完没了）
pub(crate) fn read(path: &std::path::Path) -> Result<Vec<StoredMsg>, String> {
    let bytes = silky_rig::read_limited(path, MAX_BYTES, tr("聊天记录"))?;
    parse(&String::from_utf8_lossy(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(v: &[StoredMsg]) -> Vec<(StoredRole, &str)> {
        v.iter().map(|m| (m.role, &*m.text)).collect()
    }

    #[test]
    fn reads_the_three_formats() {
        let own = r#"{"id":1,"title":"t","messages":[{"role":"user","text":"你好"},{"role":"assistant","text":"嗨"}]}"#;
        assert_eq!(roles(&parse(own).unwrap()), [(StoredRole::User, "你好"), (StoredRole::Assistant, "嗨")]);
        let openai = r#"[{"role":"system","content":"x"},{"role":"user","content":[{"type":"text","text":"图"}]},{"role":"assistant","content":"好"}]"#;
        assert_eq!(roles(&parse(openai).unwrap()), [(StoredRole::User, "图"), (StoredRole::Assistant, "好")]);
        let tavern = "{\"user_name\":\"我\",\"character_name\":\"她\"}\n{\"name\":\"我\",\"is_user\":true,\"mes\":\"早\"}\n坏掉的一行\n{\"name\":\"她\",\"is_user\":false,\"mes\":\"早呀\"}\n";
        assert_eq!(roles(&parse(tavern).unwrap()), [(StoredRole::User, "早"), (StoredRole::Assistant, "早呀")]);
    }

    /// 管道一类报告大小为 0 的文件不会被读到内存耗尽
    #[cfg(unix)]
    #[test]
    fn special_files_are_refused() {
        assert!(read(std::path::Path::new("/dev/zero")).is_err());
    }

    #[test]
    fn rejects_what_is_not_a_chat() {
        assert!(parse("随便写的字").is_err());
        assert!(parse("{\"a\":1}").is_err());
        assert!(parse("[]").is_err());
        assert!(parse(r#"[{"role":"user","content":"   "}]"#).is_err());
    }
}
