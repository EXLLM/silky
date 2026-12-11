//! 对话预设与技能怎样变成发给 AI 的内容，都是纯函数。
//!
//! 预设（兼容 SillyTavern）：条目按列表的先后排，关着的不发。占位条目换成程序里对应的内容：
//! charDescription 是角色卡，personaDescription 是用户信息，worldInfoBefore 是世界树，chatHistory 是对话记录的位置；
//! 程序里没有的（性格、场景、对话示例、worldInfoAfter）是空的。预设里根本没有的占位条目，对应的内容照常发，
//! 和全局提示词、记忆、项目、总结、工具说明这些预设管不到的放在一起，排在对话记录前面；预设里有但关掉了的，就不发。
//! 条目可以是 system、user、assistant 的口吻；“对话中”的条目插进对话记录，后面还有 depth 条消息（0 是最末尾）。
//!
//! 技能：平时只把名字和用途列给 AI；对方写 /技能名、提到关键词时（常驻的一直）把全文放进提示词。
//! 从目录导入的技能，本地 agent 开着时还告诉 AI 文件在哪，它可以自己去读说明和附带的脚本

use crate::ai::prompt::{split_keys, Block, Slot};
use crate::data::store::{ChatPreset, PresetPlace, PresetRole, Skill};

/// 技能全文一次最多放多少字节（多个技能同时触发时，靠后的不再放）
const MAX_SKILL_BYTES: usize = 32 * 1024;
/// 技能列表里一项的用途最多多少个字
const MAX_SKILL_DESC: usize = 300;

/// 预设排出来的一条消息
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PromptMsg {
    pub(crate) role: PresetRole,
    /// 来自哪个条目（工作台里显示）
    pub(crate) title: String,
    pub(crate) text: String,
}

/// 预设排好的提示词：对话记录前面的、后面的、插进对话记录的
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Layout {
    pub(crate) head: Vec<PromptMsg>,
    pub(crate) tail: Vec<PromptMsg>,
    /// (后面还有几条消息, 同一位置的先后, 消息)
    pub(crate) inject: Vec<(u32, i32, PromptMsg)>,
}

impl Layout {
    pub(crate) fn is_empty(&self) -> bool {
        self.head.is_empty() && self.tail.is_empty() && self.inject.is_empty()
    }
}

/// 占位条目对应程序里的哪一块
fn marker_slot(identifier: &str) -> Option<Slot> {
    match identifier {
        "charDescription" => Some(Slot::Character),
        "personaDescription" => Some(Slot::UserInfo),
        "worldInfoBefore" => Some(Slot::World),
        _ => None,
    }
}

/// 只知道名字时展开宏（见 ai/macros.rs）
#[cfg(test)]
pub(crate) fn macros(text: &str, user: &str, char_name: &str) -> String {
    crate::ai::macros::expand(text, &crate::ai::macros::Env::basic(user, char_name))
}

/// 按预设把程序拼好的提示词（见 prompt::assemble）排成消息
pub(crate) fn layout(p: &ChatPreset, blocks: Vec<Block>, env: &crate::ai::macros::Env) -> Layout {
    let (deep, blocks) = split_deep(blocks);
    let mut out = Layout { inject: deep, ..Layout::default() };
    // 预设里提到了的占位条目：它对应的内容归它管（关着的就不发）
    let claimed: Vec<Slot> = p.entries.iter().filter(|e| e.marker).filter_map(|e| marker_slot(&e.identifier)).collect();
    let (mut owned, extras): (Vec<Block>, Vec<Block>) = blocks.into_iter().partition(|b| claimed.contains(&b.slot));
    let mut extras: Vec<PromptMsg> = extras.into_iter().map(|b| PromptMsg { role: PresetRole::System, title: b.title, text: b.text }).collect();
    let mut past = false;
    for e in p.entries.iter().filter(|e| e.on) {
        if e.identifier == "chatHistory" {
            if !past {
                out.head.append(&mut extras);
                past = true;
            }
            continue;
        }
        let msgs: Vec<PromptMsg> = if e.marker {
            let Some(slot) = marker_slot(&e.identifier) else { continue;
            };
            let (mine, rest): (Vec<Block>, Vec<Block>) = owned.into_iter().partition(|b| b.slot == slot);
            owned = rest;
            mine.into_iter().map(|b| PromptMsg { role: e.role, title: format!("{} · {}", e.name, b.title), text: b.text }).collect()
        } else {
            let text = crate::ai::macros::expand(&e.content, env);
            if text.trim().is_empty() {
                continue;
            }
            vec![PromptMsg { role: e.role, title: e.name.clone(), text }]
        };
        for m in msgs {
            match (e.place, past) {
                (PresetPlace::InChat, _) => out.inject.push((e.depth, e.order, m)),
                (PresetPlace::Relative, false) => out.head.push(m),
                (PresetPlace::Relative, true) => out.tail.push(m),
            }
        }
    }
    // 没有开着的 chatHistory：对话记录排在所有条目后面
    out.head.append(&mut extras);
    out
}

/// 要插进对话记录的块（角色备注、指定了深度的世界树节点）分出来，排在同一位置的预设条目后面
fn split_deep(blocks: Vec<Block>) -> (Vec<(u32, i32, PromptMsg)>, Vec<Block>) {
    let (deep, rest): (Vec<Block>, Vec<Block>) = blocks.into_iter().partition(|b| b.inject.is_some());
    let deep = deep
        .into_iter()
        .filter_map(|b| {
            let (depth, role) = b.inject?;
            Some((depth, i32::MAX, PromptMsg { role, title: b.title, text: b.text }))
        })
        .collect();
    (deep, rest)
}

/// 这次请求的提示词：没用预设时是一串 system 消息，layout 里只有插进对话记录的；用了预设时全在 layout 里
pub(crate) fn arrange(i: &crate::ai::prompt::Inputs) -> (Vec<String>, Layout) {
    let blocks = crate::ai::prompt::assemble(i);
    match i.settings.preset().filter(|_| i.settings.prompts_on) {
        Some(p) => {
            let (user, char_name) = crate::ai::prompt::names(i.settings, i.character);
            let basic = crate::ai::macros::Env::basic(user, char_name);
            (Vec::new(), layout(p, blocks, i.env.unwrap_or(&basic)))
        }
        None => {
            let (inject, blocks) = split_deep(blocks);
            (blocks.into_iter().map(|b| b.text).collect(), Layout { inject, ..Layout::default() })
        }
    }
}

/// 用着的预设带的采样参数，盖过设置里的（只改这次请求的那份设置）
pub(crate) fn apply_params(s: &mut crate::data::store::Settings) {
    let Some(p) = s.preset().filter(|p| p.use_params) else { return;
    };
    let values: Vec<(String, String)> = p.params.values.iter().filter(|(_, v)| !v.trim().is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect();
    s.params.values.extend(values);
}

/// 这次要放进提示词的技能
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Skills {
    /// 没触发的技能：名字与用途
    pub(crate) list: Option<String>,
    /// 触发了的技能：(名字, 全文)
    pub(crate) active: Vec<(String, String)>,
}

/// 技能是不是这次触发了：常驻的，对方写了 /名字，或者提到了关键词
fn triggered(s: &Skill, scan: &str) -> bool {
    if s.always {
        return true;
    }
    let name = s.name.trim().to_lowercase();
    (!name.is_empty() && scan.contains(&format!("/{name}"))) || split_keys(&s.keys).any(|k| scan.contains(&k.to_lowercase()))
}

/// scan：最近的消息；agent：本地 agent 开着（AI 能读文件）
pub(crate) fn skills(all: &[Skill], scan: &str, agent: bool) -> Skills {
    let scan = scan.to_lowercase();
    let mut out = Skills::default();
    let mut lines = Vec::new();
    let mut left = MAX_SKILL_BYTES;
    for s in all.iter().filter(|s| !s.off && !s.name.trim().is_empty()) {
        let name = s.name.trim();
        let dir = s.dir.trim();
        if triggered(s, &scan) {
            let mut text = format!("【技能：{name}】\n");
            if !s.description.trim().is_empty() {
                text.push_str(s.description.trim());
                text.push_str("\n\n");
            }
            text.push_str(s.body.trim());
            if agent && !dir.is_empty() {
                text.push_str(&format!("\n\n（这项技能的文件在 {dir}：里面提到的脚本、参考文件用本地工具读取、运行，相对路径按这个目录算）"));
            }
            if text.len() <= left {
                left -= text.len();
                out.active.push((name.to_owned(), text));
                continue;
            }
        }
        let desc = crate::ai::agent::one_line(s.description.trim(), MAX_SKILL_DESC);
        let mut line = if desc.is_empty() { format!("- /{name}") } else { format!("- /{name}：{desc}") };
        if agent && !dir.is_empty() {
            line.push_str(&format!("（说明文件：{}）", std::path::Path::new(dir).join("SKILL.md").display()));
        }
        lines.push(line);
    }
    if !lines.is_empty() {
        let mut head = "【可用技能】\n下面这些技能平时只列出名字和用途。对方在消息里写 /技能名 或提到相关内容时，这项技能的完整说明会出现在提示词里，照着做；\
            用得上却还没打开时，可以请对方发 /技能名。"
            .to_owned();
        if agent && lines.iter().any(|l| l.contains("SKILL.md")) {
            head.push_str("带说明文件的技能，需要时直接用 read 读它的 SKILL.md，照里面的说明做。");
        }
        out.list = Some(format!("{head}\n{}", lines.join("\n")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::prompt::{Source, Tier};
    use crate::data::store::PresetEntry;

    fn block(slot: Slot, text: &str) -> Block {
        Block { tier: Tier::Local, slot, source: Source::Fixed, title: format!("{slot:?}"), text: text.into(), inject: None }
    }

    fn entry(identifier: &str, content: &str) -> PresetEntry {
        let marker = crate::data::preset_io::ST_BUILTIN.iter().any(|b| b.0 == identifier && b.2);
        PresetEntry { identifier: identifier.into(), name: identifier.into(), content: content.into(), marker, on: true, ..PresetEntry::default() }
    }

    fn texts(m: &[PromptMsg]) -> Vec<&str> {
        m.iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn markers_take_their_blocks_and_history_splits_head_from_tail() {
        let mut p = ChatPreset::default();
        p.entries = vec![
            entry("main", "You are {{char}}, talking to {{user}}.{{// hidden}}"),
            entry("worldInfoBefore", ""),
            entry("charDescription", ""),
            entry("personaDescription", ""),
            entry("chatHistory", ""),
            PresetEntry { role: PresetRole::User, ..entry("jailbreak", "Continue.") },
            PresetEntry { place: PresetPlace::InChat, depth: 2, ..entry("note", "Remember the rules") },
        ];
        p.entries[3].on = false;
        let blocks = vec![block(Slot::Global, "global"), block(Slot::UserInfo, "me"), block(Slot::Character, "card"), block(Slot::World, "lore"), block(Slot::Tools, "tools")];
        let l = layout(&p, blocks, &crate::ai::macros::Env::basic("U", "C"));
        assert_eq!(texts(&l.head), ["You are C, talking to U.", "lore", "card", "global", "tools"], "关掉的用户信息不发，预设管不到的排在对话记录前");
        assert_eq!(texts(&l.tail), ["Continue."]);
        assert_eq!(l.tail[0].role, PresetRole::User);
        assert_eq!(l.inject.len(), 1);
        assert_eq!(l.inject[0].0, 2);
    }

    #[test]
    fn a_marker_missing_from_the_preset_keeps_its_block() {
        let mut p = ChatPreset::default();
        p.entries = vec![entry("main", "m")];
        let l = layout(&p, vec![block(Slot::Character, "card")], &crate::ai::macros::Env::basic("U", "C"));
        assert_eq!(texts(&l.head), ["m", "card"]);
    }

    #[test]
    fn macros_cover_the_common_ones() {
        assert_eq!(macros("{{User}} & {{char}}{{newline}}<BOT>{{unknown}}", "a", "b"), "a & b\nb{{unknown}}");
        assert_eq!(macros("  x {{trim}} ", "a", "b"), "x");
        assert_eq!(macros("open {{ never closed", "a", "b"), "open {{ never closed");
    }

    #[test]
    fn skills_list_until_triggered() {
        let all = vec![
            Skill { name: "weekly".into(), description: "写周报".into(), keys: "周报".into(), body: "按模板写".into(), ..Skill::default() },
            Skill { name: "style".into(), body: "简洁".into(), always: true, ..Skill::default() },
            Skill { name: "gone".into(), body: "x".into(), off: true, ..Skill::default() },
            Skill { name: "pdf".into(), description: "PDF".into(), body: "b".into(), dir: "/s/pdf".into(), ..Skill::default() },
        ];
        let quiet = skills(&all, "你好", false);
        assert_eq!(quiet.active.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["style"]);
        let list = quiet.list.unwrap();
        assert!(list.contains("/weekly：写周报") && list.contains("/pdf") && !list.contains("gone") && !list.contains("SKILL.md"));
        let hit = skills(&all, "帮我写本周的周报，再 /PDF 一下", true);
        assert_eq!(hit.active.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["weekly", "style", "pdf"]);
        assert!(hit.active[2].1.contains("/s/pdf"));
        assert!(hit.list.is_none());
        let agent = skills(&all, "", true);
        assert!(agent.list.unwrap().contains("SKILL.md"));
    }
}
