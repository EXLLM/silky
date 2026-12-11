//! 群聊：几张角色卡各是一个 AI，各自带着自己的提示词、从自己的视角看对话，自己决定这次说不说话（见 view/chat/group.rs）。
//! - 提示词：每个成员在自己的角色提示词后面多一段群聊说明（谁在群里、怎么沉默），群聊与多人物模式各一段，可以在工作台里改；
//! - 上下文：别人的话以 `【名字】` 开头，作为对方说的话发过去；自己说过的话照旧是 assistant；
//! - 谁先：被点到名的先问，其余的打乱。只问有新消息可回的人（自己说完以后又有别人说了话）

use crate::data::store::{GroupCard, GroupMode, GroupSight};

/// 群聊说明里的占位：发请求时换成这个群、这个成员的
const VARS: [&str; 6] = ["{{group}}", "{{char}}", "{{others}}", "{{user}}", "{{scene}}", "{{silent}}"];

/// 群聊模式的默认说明
pub(crate) const CHAT_PROMPT: &str = "【群聊】你在群聊「{{group}}」里，你是「{{char}}」。群里还有：{{others}}，以及 {{user}}。\n\
- 只以「{{char}}」的身份发言：不替别人说话，不写别人的反应，开头不要写自己的名字；\n\
- 不必每条都回。像真人在群里一样：被点名、和你有关、有话想说、感兴趣时才开口；话题和你无关、别人已经说过了、插不上嘴时，只写 {{silent}} 保持沉默；\n\
- 消息要短，像聊天软件里的消息，可以一次分几条发；\n\
- 上下文里别人的消息以【名字】开头，没有名字的是你自己说过的。";

/// 多人物模式的默认说明
pub(crate) const SCENE_PROMPT: &str = "【多人角色扮演】场景：{{scene}}\n\
在场的人物：{{others}}，以及 {{user}} 扮演的「{{user}}」。你只扮演「{{char}}」。\n\
- 只写「{{char}}」自己的言行、神态与心理，不替其他人物说话、行动或决定反应；\n\
- 此刻「{{char}}」不会有反应（没轮到、没注意到、选择不作声）时，只写 {{silent}}；\n\
- 上下文里别人的话以【名字】开头。";

/// 裁判开着时接在说明后面：成员只知道自己感知到的
pub(crate) const PERCEIVE_NOTE: &str = "\n- 你知道的只有上下文里的内容：那是「{{char}}」亲眼看到、亲耳听到的；标着“只感知到一部分”的，你只知道那一部分。没看到、没听到的事你不知道，不要表现得像知道。";

/// 没写场景说明时
const NO_SCENE: &str = "（没有特别说明，按对话里的情形来）";

/// 填好占位的群聊说明。template：改过的说明，或这个模式的默认说明
pub(crate) fn fill(template: &str, g: &GroupCard, me: &str, others: &[&str], user: &str, silent: &str) -> String {
    let group = match g.name.trim() {
        "" => "群聊",
        n => n,
    };
    let scene = match g.scene.trim() {
        "" => NO_SCENE,
        s => s,
    };
    let others = if others.is_empty() { "（没有别人）".to_owned() } else { others.iter().map(|n| format!("「{n}」")).collect::<Vec<_>>().join("、") };
    let mut text = template.to_owned();
    if g.sight == GroupSight::Judge {
        text.push_str(PERCEIVE_NOTE);
    }
    for (k, v) in VARS.iter().zip([group, me, others.as_str(), user, scene, silent]) {
        text = text.replace(k, v);
    }
    text
}

/// 这个模式的默认说明
pub(crate) fn default_prompt(mode: GroupMode) -> &'static str {
    match mode {
        GroupMode::Chat => CHAT_PROMPT,
        GroupMode::Scene => SCENE_PROMPT,
    }
}

/// 别人的话交给这个成员时的样子
pub(crate) fn quoted(name: &str, text: &str) -> String {
    format!("【{name}】{}", text.trim())
}

/// 只感知到一部分的话交给这个成员时的样子（见 ai/judge.rs）
pub(crate) fn partly(name: &str, part: &str) -> String {
    format!("【{name}】（你只感知到一部分）{}", part.trim())
}

/// 这段话点到这个名字了没有：`@名字`，或名字原样出现在话里
pub(crate) fn mentions(text: &str, name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && text.to_lowercase().contains(&name.to_lowercase())
}

/// 这一轮按什么顺序问：被点到名的先（按名单的顺序），其余的打乱。members：(角色卡 id, 名字)
pub(crate) fn order(members: &[(u64, String)], trigger: &str, seed: u64) -> Vec<u64> {
    let (mut named, mut rest): (Vec<_>, Vec<_>) = members.iter().partition(|(_, n)| mentions(trigger, n));
    shuffle(&mut rest, seed);
    named.append(&mut rest);
    named.into_iter().map(|(id, _)| *id).collect()
}

/// xorshift 打乱：只为了每轮先开口的人不总是同一个，不需要好的随机数
fn shuffle<T>(v: &mut [T], seed: u64) {
    let mut x = seed | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

/// 这个成员有没有新消息可回：自己最近一次说话之后，有别人（用户或其他成员）说过话。
/// speakers：对话里各条消息的说话人，从旧到新，0 为用户
pub(crate) fn has_news(speakers: impl Iterator<Item = u64>, me: u64) -> bool {
    speakers.last().is_some_and(|s| s != me)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(sight: GroupSight) -> GroupCard {
        GroupCard { id: 1, name: "茶会".into(), members: vec![1, 2, 3], sight, ..GroupCard::default() }
    }

    #[test]
    fn prompt_names_the_member_and_the_others() {
        let p = fill(CHAT_PROMPT, &group(GroupSight::All), "甲", &["乙", "丙"], "我", "<no_action>");
        assert!(p.contains("群聊「茶会」里，你是「甲」") && p.contains("「乙」、「丙」，以及 我") && p.contains("只写 <no_action>"), "{p}");
        assert!(!p.contains("{{") && !p.contains("亲耳听到"), "{p}");
        let p = fill(SCENE_PROMPT, &group(GroupSight::Judge), "甲", &["乙"], "我", "<no_action>");
        assert!(p.contains(NO_SCENE) && p.contains("「甲」亲眼看到、亲耳听到"), "裁判开着时成员知道自己只知道感知到的：{p}");
    }

    #[test]
    fn named_members_go_first_and_the_rest_are_shuffled() {
        let members: Vec<(u64, String)> = [(1, "甲"), (2, "乙"), (3, "丙"), (4, "丁")].into_iter().map(|(i, n)| (i, n.to_owned())).collect();
        let o = order(&members, "@丙 你怎么看？丁也说说", 42);
        assert_eq!(&o[..2], &[3, 4]);
        let mut sorted = o.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, [1, 2, 3, 4]);
        let firsts: std::collections::HashSet<u64> = (0..32).map(|s| order(&members, "大家好", s)[0]).collect();
        assert!(firsts.len() > 1, "没点名时谁先开口不固定");
    }

    #[test]
    fn only_members_with_something_new_are_asked() {
        assert!(has_news([0].into_iter(), 1), "用户刚说了话");
        assert!(!has_news([0, 1].into_iter(), 1), "自己刚说完，没有新的");
        assert!(has_news([0, 1, 2].into_iter(), 1), "自己说完以后乙又说了");
        assert!(!has_news(std::iter::empty(), 1));
    }
}
