//! 群聊的感知裁判：场上每出现一条新的发言或动作，另一个模型推理在场的每个成员实际感知到了多少——全部、一部分、或者没有。
//! 成员只能根据自己感知到的内容行动（见 view/mod.rs 的 reply_context）：耳语只有凑近的人听得到，隔壁的人只听到争吵声。
//! - 提示词要它先按步骤推理（现场、消息的性质、意图、逐人、复查合理性），最后输出一个 JSON；
//! - 解析取回复里最后一个带 perceive 的 JSON 对象（推理里可能也有花括号），名字按 stage 的规则比较；
//! - 漏判的成员、请求失败时，算作全部感知到：宁可多知道，也不让对话卡住

use serde_json::{json, Value};

use crate::data::store::{Heard, Perception, Sense};

/// 裁判的 system 提示词（可以在工作台里改，见 prompt.rs 的 BuiltinKey::Judge）
pub(crate) const SYSTEM: &str = "【感知裁判】
你是一场多人角色扮演的感知裁判，不扮演任何人物。场上每出现一条新的发言或动作，你判断在场的每个人物实际感知到了其中多少：全部、一部分、或者完全没有。人物只能根据自己感知到的内容行动，所以你的判断决定了每个人知道什么。必须合理，不偏向戏剧效果。

按下面的步骤推理：
1. 现场。根据场景说明与上一次的现场记录，确定每个人物此刻在哪、在做什么、注意力在哪，与说话人隔着多远、中间有没有阻隔（墙、门、人群、噪音、距离）。新消息里有人移动了（走开、进门、凑近），先更新现场。
2. 拆开这条消息。分开看其中每一部分的性质：
   - 说出口的话：音量是耳语、正常还是喊叫；
   - 做出的动作：谁的视线里看得见；
   - 写下、递出或比划的东西；
   - 内心想法：别人感知不到，除非流露在外（表情、动作、语气）。
3. 意图。说话人是不是刻意只让某些人知道（耳语、私聊、传纸条、压低声音、背着人）？刻意保密不保证成功：离得近、正好在注意这边、感官敏锐的人仍可能察觉一部分。反过来，当众大声说的话，在场的人基本都能听到。
4. 逐人判断。综合距离、阻隔、音量、注意力、感官状态（睡着、醉了、戴着耳机、看不见）、听不听得懂这种语言，给出感知程度。只感知到一部分时，写出 TA 实际得到的东西，常见几种：
   - 零碎的词句：「……明天……别告诉她……」；
   - 只看到动作、没听到内容：「看到甲凑到乙耳边说了什么」；
   - 只听到声音或语气：「隔壁传来争吵声，听不清内容」。
   部分内容只能取自原消息，可以删减、模糊，不能添加原消息里没有的信息。
5. 复查合理性。不要让人物恰好听到推动剧情的关键句，也不要让近在咫尺、正在注意的人毫无察觉。拿不准时，选最符合常理的那种。

规则：
- 说话人自己不用判断。用户扮演的人物也不用判断：用户能看到全部。
- 纯旁白（描写环境、天气、远处发生的事）按在场的人能不能看到、听到来判断。
- 你的推理只写在 JSON 之前，人物看不到。

先简短推理，每个人一两句；最后只输出一个 JSON 对象，之后不要再写别的：
{\"scene\": \"更新后的现场记录，每个人物一两句：在哪、在做什么、注意力在哪\",
 \"perceive\": [{\"name\": \"人物名\", \"get\": \"all 或 part 或 none\", \"part\": \"get 为 part 时 TA 感知到的内容\", \"why\": \"一句话理由\"}]}
perceive 列出说话人以外的每一个成员，名字与名单完全一致。";

/// 成员简介最多多少个字
const BRIEF_CHARS: usize = 300;
/// 交给裁判的最近几条消息
pub(crate) const RECENT: usize = 12;
/// 每条旧消息最多多少个字：裁判主要看新消息，旧的只是让它知道现场
const RECENT_CHARS: usize = 600;

/// 交给裁判的一条消息
pub(crate) struct Line {
    /// 说话人的名字
    pub(crate) by: String,
    /// 看得见的正文（内心的标记已去掉）
    pub(crate) text: String,
    /// 当时谁感知到了多少（新消息为空）
    pub(crate) heard: String,
}

/// 名单上的一个成员：(角色卡 id, 名字, 角色提示词)
pub(crate) type Member = (u64, String, String);

fn cut(s: &str, n: usize) -> String {
    let s = s.trim();
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}……", &s[..i]),
        None => s.to_owned(),
    }
}

/// 旧消息当时的感知，写成一句（名单里没有判过的不写）
pub(crate) fn heard_line(p: Option<&Perception>, roster: &[Member]) -> String {
    let Some(p) = p else { return String::new() };
    let name = |id: u64| roster.iter().find(|m| m.0 == id).map_or("？", |m| m.1.as_str());
    let pick = |s: Sense| p.heard.iter().filter(|h| h.get == s).map(|h| name(h.who)).collect::<Vec<_>>().join("、");
    let (part, none) = (pick(Sense::Part), pick(Sense::None));
    let mut out = Vec::new();
    if !part.is_empty() {
        out.push(format!("只感知到一部分：{part}"));
    }
    if !none.is_empty() {
        out.push(format!("没有感知到：{none}"));
    }
    if out.is_empty() { "在场的人都感知到了".to_owned() } else { out.join("；") }
}

/// 发给裁判的请求：system 是裁判提示词，user 是这次要判的
pub(crate) fn request(system: &str, scene: &str, roster: &[Member], last_scene: &str, recent: &[Line], new: &Line) -> Vec<Value> {
    let mut u = String::new();
    u.push_str(&format!("【场景说明】\n{}\n\n", if scene.trim().is_empty() { "（没有说明，按对话里的情形判断）" } else { scene.trim() }));
    u.push_str("【成员】\n");
    for (_, name, brief) in roster {
        let brief = cut(brief, BRIEF_CHARS);
        u.push_str(&if brief.is_empty() { format!("- {name}\n") } else { format!("- {name}：{brief}\n") });
    }
    u.push_str(&format!("\n【上一次的现场记录】\n{}\n", if last_scene.trim().is_empty() { "（还没有）" } else { last_scene.trim() }));
    if !recent.is_empty() {
        u.push_str("\n【最近的对话】（你看得到全部；括号里是当时谁感知到了多少）\n");
        for l in recent {
            let heard = if l.heard.is_empty() { String::new() } else { format!("（{}）", l.heard) };
            u.push_str(&format!("{}：{}{heard}\n", l.by, cut(&l.text, RECENT_CHARS)));
        }
    }
    u.push_str(&format!("\n【新消息】（说话人：{}）\n{}\n", new.by, new.text.trim()));
    vec![json!({ "role": "system", "content": system }), json!({ "role": "user", "content": u })]
}

/// 回复里最后一个带 perceive 的 JSON 对象。推理里可能也有花括号，代码围栏也认
fn last_object(reply: &str) -> Option<Value> {
    let starts: Vec<usize> = reply.match_indices('{').map(|(i, _)| i).collect();
    starts.into_iter().rev().find_map(|i| {
        let v = serde_json::Deserializer::from_str(&reply[i..]).into_iter::<Value>().next()?.ok()?;
        v.get("perceive").is_some().then_some(v)
    })
}

/// 解析裁判的回复。speaker：说话人（不判）；0 为用户
pub(crate) fn parse(reply: &str, roster: &[Member], speaker: u64) -> Result<Perception, String> {
    let v = last_object(reply).ok_or_else(|| "回复里没有判定结果".to_owned())?;
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let mut heard: Vec<Heard> = Vec::new();
    for e in v.get("perceive").and_then(Value::as_array).into_iter().flatten() {
        let name = text(e, "name");
        let Some(m) = roster.iter().find(|m| m.0 != speaker && crate::ai::stage::same(&m.1, &name)) else { continue;
        };
        if heard.iter().any(|h| h.who == m.0) {
            continue;
        }
        let part = text(e, "part");
        let get = match text(e, "get").to_lowercase().as_str() {
            "none" | "no" | "无" | "没有" => Sense::None,
            // 说是一部分、却没写感知到什么：当作没感知到（不能凭空给 TA 内容）
            "part" | "partial" | "部分" if part.is_empty() => Sense::None,
            "part" | "partial" | "部分" => Sense::Part,
            _ => Sense::All,
        };
        heard.push(Heard { who: m.0, part: if get == Sense::Part { part } else { String::new() }, get, why: text(e, "why") });
    }
    Ok(Perception { heard, scene: text(&v, "scene") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roster() -> Vec<Member> {
        vec![(1, "甲".into(), "爱说话".into()), (2, "乙".into(), String::new()), (3, "丙".into(), String::new())]
    }

    #[test]
    fn the_last_verdict_wins_over_braces_in_the_reasoning() {
        let reply = "现场：甲{在门口}，乙在窗边。\n```json\n{\"scene\": \"甲凑到乙耳边\", \"perceive\": [\
            {\"name\": \"「乙」\", \"get\": \"all\", \"why\": \"就在耳边\"},\
            {\"name\": \"丙\", \"get\": \"part\", \"part\": \"……明天……\", \"why\": \"隔着桌子\"},\
            {\"name\": \"甲\", \"get\": \"none\"},\
            {\"name\": \"丁\", \"get\": \"none\"}]}\n```";
        let p = parse(reply, &roster(), 1).unwrap();
        assert_eq!(p.scene, "甲凑到乙耳边");
        assert_eq!(p.heard.len(), 2, "说话人自己、名单外的名字不算：{:?}", p.heard);
        assert!(p.of(2).is_none(), "全部感知到的不受限");
        let c = p.of(3).unwrap();
        assert_eq!((c.get, c.part.as_str()), (Sense::Part, "……明天……"));
    }

    #[test]
    fn unusable_replies_fail_and_vague_parts_count_as_nothing() {
        assert!(parse("我觉得大家都听到了", &roster(), 0).is_err());
        let p = parse(r#"{"perceive": [{"name": "甲", "get": "part"}, {"name": "乙", "get": "whatever"}]}"#, &roster(), 0).unwrap();
        assert_eq!(p.of(1).map(|h| h.get), Some(Sense::None), "部分却没写内容：当作没感知到");
        assert!(p.of(2).is_none() && p.of(3).is_none(), "看不懂的、漏判的算全部感知到");
    }

    #[test]
    fn request_carries_the_roster_history_and_the_new_message() {
        let recent = [Line { by: "我".into(), text: "大家好".into(), heard: "在场的人都感知到了".into() }];
        let new = Line { by: "甲".into(), text: "（小声对乙）别告诉丙".into(), heard: String::new() };
        let msgs = request(SYSTEM, "", &roster(), "", &recent, &new);
        let u = msgs[1]["content"].as_str().unwrap();
        assert!(u.contains("- 甲：爱说话\n- 乙\n") && u.contains("我：大家好（在场的人都感知到了）") && u.contains("（说话人：甲）\n（小声对乙）别告诉丙"), "{u}");
        let p = Perception { heard: vec![Heard { who: 3, get: Sense::None, ..Heard::default() }, Heard { who: 2, get: Sense::Part, part: "x".into(), ..Heard::default() }], scene: String::new() };
        assert_eq!(heard_line(Some(&p), &roster()), "只感知到一部分：乙；没有感知到：丙");
    }
}
