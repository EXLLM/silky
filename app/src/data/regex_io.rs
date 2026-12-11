//! SillyTavern 正则脚本的导入导出。认得：单个脚本、脚本数组、`{ "regex_scripts": [...] }`，
//! 以及角色卡里的 `data.extensions.regex_scripts`。placement 里 1 是用户输入、2 是 AI 输出，别的（斜杠命令、世界书、思考）这里没有对应的，不导入那一部分

use serde_json::{json, Value};

use super::store::RegexScript;
use crate::i18n::{tr, trf};

/// 文件大小上限（同预设）
pub(crate) const MAX_BYTES: u64 = super::preset_io::MAX_BYTES;

fn one(v: &Value) -> Option<RegexScript> {
    let o = v.as_object()?;
    let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let find = s("findRegex");
    if find.trim().is_empty() {
        return None;
    }
    let places: Vec<u64> = o.get("placement").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
    let depth = |k: &str| o.get(k).and_then(Value::as_u64).map(|d| d.min(u64::from(u32::MAX)) as u32);
    Some(RegexScript {
        id: 0,
        name: s("scriptName"),
        find,
        replace: s("replaceString"),
        trim: o.get("trimStrings").and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        user: places.contains(&1),
        ai: places.contains(&2),
        display_only: o.get("markdownOnly").and_then(Value::as_bool).unwrap_or(false),
        prompt_only: o.get("promptOnly").and_then(Value::as_bool).unwrap_or(false),
        off: o.get("disabled").and_then(Value::as_bool).unwrap_or(false),
        min_depth: depth("minDepth"),
        max_depth: depth("maxDepth"),
        character: 0,
    })
}

/// 读一个文件里的所有脚本
pub(crate) fn parse(text: &str) -> Result<Vec<RegexScript>, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| trf("不是有效的 JSON：{}", &[&e]))?;
    let list = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) if o.contains_key("findRegex") => vec![v.clone()],
        _ => v
            .get("regex_scripts")
            .or_else(|| v.pointer("/data/extensions/regex_scripts"))
            .or_else(|| v.pointer("/extensions/regex_scripts"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    };
    let out: Vec<RegexScript> = list.iter().filter_map(one).collect();
    if out.is_empty() {
        return Err(tr("文件里没有找到正则脚本").into());
    }
    Ok(out)
}

/// 写成 SillyTavern 认得的一个脚本
pub(crate) fn export_one(r: &RegexScript) -> Value {
    let mut placement = Vec::new();
    if r.user {
        placement.push(1);
    }
    if r.ai {
        placement.push(2);
    }
    json!({
        "id": format!("silky-{:x}", r.id),
        "scriptName": r.name,
        "findRegex": r.find,
        "replaceString": r.replace,
        "trimStrings": r.trim,
        "placement": placement,
        "disabled": r.off,
        "markdownOnly": r.display_only,
        "promptOnly": r.prompt_only,
        "runOnEdit": true,
        "substituteRegex": 0,
        "minDepth": r.min_depth,
        "maxDepth": r.max_depth,
    })
}

/// 一条导出成单个脚本（SillyTavern 一次导入一个文件），几条导出成数组
pub(crate) fn export(list: &[&RegexScript]) -> String {
    let v = match list {
        [one] => export_one(one),
        _ => Value::Array(list.iter().map(|r| export_one(r)).collect()),
    };
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_single_array_and_card_and_round_trips() {
        let st = r#"{"id":"u","scriptName":"隐藏状态栏","findRegex":"/<status>[\\s\\S]*?<\/status>/g","replaceString":"","trimStrings":["x"],"placement":[2],"disabled":false,"markdownOnly":true,"promptOnly":false,"runOnEdit":true,"substituteRegex":0,"minDepth":null,"maxDepth":3}"#;
        let one = parse(st).unwrap();
        assert_eq!(one.len(), 1);
        let r = &one[0];
        assert!(r.ai && !r.user && r.display_only && !r.prompt_only && r.max_depth == Some(3) && r.min_depth.is_none());
        assert_eq!((r.name.as_str(), r.trim.as_slice()), ("隐藏状态栏", &["x".to_owned()][..]));
        assert_eq!(parse(&format!("[{st},{st}]")).unwrap().len(), 2);
        let card = format!(r#"{{"spec":"chara_card_v2","data":{{"name":"a","extensions":{{"regex_scripts":[{st}]}}}}}}"#);
        assert_eq!(parse(&card).unwrap().len(), 1);
        assert_eq!(parse(&export(&[r])).unwrap()[0], *r);
        assert!(parse("{}").is_err());
    }
}
