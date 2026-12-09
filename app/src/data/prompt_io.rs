//! 提示词的导入导出。一个 JSON 文件装一套提示词：对话的（全局提示词，加上这个对话的项目与角色），或者单个角色卡。
//! 导入只新建，不覆盖：全局提示词加到列表末尾，项目与角色各建一个。头像不导出，导入的角色用默认头像。
//! 这里只有纯函数，读写文件在工作台里做

use serde::{Deserialize, Serialize};

use crate::data::store::{CharacterCard, GlobalPrompt, GreetingMode, PresetRole, Project, Settings};
use crate::i18n::tr;

/// 文件里的 format 字段，用来认出是不是提示词文件
const FORMAT: &str = "silky-prompts";
/// 比这还大的文件不读：提示词不会有这么多
pub(crate) const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub(crate) struct GlobalText {
    pub(crate) name: String,
    pub(crate) text: String,
    pub(crate) off: bool,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub(crate) struct ProjectText {
    pub(crate) name: String,
    pub(crate) prompt: String,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub(crate) struct CharacterText {
    pub(crate) name: String,
    pub(crate) prompt: String,
    pub(crate) greeting_mode: GreetingMode,
    pub(crate) greeting: String,
    pub(crate) greetings: Vec<String>,
    pub(crate) random_greeting: bool,
    pub(crate) note: String,
    pub(crate) note_depth: Option<u32>,
    pub(crate) note_role: PresetRole,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub(crate) struct PromptFile {
    pub(crate) format: String,
    /// "conversation" 对话的提示词，"character" 单个角色卡
    pub(crate) kind: String,
    pub(crate) global: Vec<GlobalText>,
    pub(crate) project: Option<ProjectText>,
    pub(crate) character: Option<CharacterText>,
}

impl PromptFile {
    /// 文件里一共有几条要新建的东西
    pub(crate) fn items(&self) -> usize {
        self.global.len() + usize::from(self.project.is_some()) + usize::from(self.character.is_some())
    }
}

/// 对话的提示词：全部全局提示词（带开关状态），以及这个对话所属的项目与角色
pub(crate) fn conversation(s: &Settings, project: Option<&Project>, character: Option<&CharacterCard>) -> String {
    let file = PromptFile {
        format: FORMAT.into(),
        kind: "conversation".into(),
        global: s.prompts.iter().map(|p| GlobalText { name: p.name.clone(), text: p.text.clone(), off: p.off }).collect(),
        project: project.map(|p| ProjectText { name: p.name.clone(), prompt: p.prompt.clone() }),
        character: character.map(character_text),
    };
    to_json(&file)
}

/// 单个角色卡
pub(crate) fn character(c: &CharacterCard) -> String {
    let file = PromptFile { format: FORMAT.into(), kind: "character".into(), character: Some(character_text(c)), ..PromptFile::default() };
    to_json(&file)
}

fn character_text(c: &CharacterCard) -> CharacterText {
    CharacterText {
        name: c.name.clone(),
        prompt: c.prompt.clone(),
        greeting_mode: c.greeting_mode,
        greeting: c.greeting.clone(),
        greetings: c.greetings.clone(),
        random_greeting: c.random_greeting,
        note: c.note.clone(),
        note_depth: c.note_depth,
        note_role: c.note_role,
    }
}

fn to_json(file: &PromptFile) -> String {
    serde_json::to_string_pretty(file).unwrap_or_default()
}

/// 读文件内容。认不出的、一条都没有的都报错
pub(crate) fn parse(text: &str) -> Result<PromptFile, String> {
    let file: PromptFile = serde_json::from_str(text).map_err(|_| "不是提示词文件（JSON 格式不对）".to_owned())?;
    if file.format != FORMAT {
        return Err(tr("不是提示词文件").into());
    }
    if file.items() == 0 {
        return Err(tr("文件里没有提示词").into());
    }
    Ok(file)
}

/// 新建了多少条
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Added {
    pub(crate) global: usize,
    pub(crate) project: bool,
    pub(crate) character: bool,
}

/// 把文件里的东西加进设置。新东西的编号从 base 起，要 file.items() 个编号
pub(crate) fn apply(s: &mut Settings, file: PromptFile, base: u64) -> Added {
    let mut id = base;
    let mut next = move || {
        id += 1;
        id
    };
    let mut added = Added::default();
    for g in file.global {
        if g.text.trim().is_empty() && g.name.trim().is_empty() {
            continue;
        }
        s.prompts.push(GlobalPrompt { id: next(), name: g.name.trim().to_owned(), text: g.text, off: g.off });
        added.global += 1;
    }
    if let Some(p) = file.project {
        let name = if p.name.trim().is_empty() { tr("导入的项目").to_owned() } else { p.name.trim().to_owned() };
        s.projects.push(Project { id: next(), name, prompt: p.prompt, ..Project::default() });
        added.project = true;
    }
    if let Some(c) = file.character {
        let name = if c.name.trim().is_empty() { tr("导入的角色").to_owned() } else { c.name.trim().to_owned() };
        s.characters.push(CharacterCard {
            id: next(),
            name,
            prompt: c.prompt,
            greeting_mode: c.greeting_mode,
            greeting: c.greeting,
            greetings: c.greetings,
            random_greeting: c.random_greeting,
            note: c.note,
            note_depth: c.note_depth,
            note_role: c.note_role,
            ..CharacterCard::default()
        });
        added.character = true;
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::store::Settings;

    #[test]
    fn conversation_round_trips_into_new_items() {
        let mut from = Settings::default();
        from.prompts.push(GlobalPrompt { id: 1, name: "风格".into(), text: "简洁".into(), off: true });
        let p = Project { id: 2, name: "论文".into(), prompt: "写论文".into(), ..Project::default() };
        let c = CharacterCard { id: 3, name: "林".into(), prompt: "冷淡".into(), greeting: "你好".into(), greeting_mode: GreetingMode::Custom, ..CharacterCard::default() };
        let text = conversation(&from, Some(&p), Some(&c));

        let mut to = Settings::default();
        let file = parse(&text).unwrap();
        assert_eq!(file.items(), 3);
        let added = apply(&mut to, file, 100);
        assert_eq!(added, Added { global: 1, project: true, character: true });
        assert_eq!(to.prompts[0].name, "风格");
        assert!(to.prompts[0].off, "开关状态也带过去");
        assert_eq!(to.projects[0].prompt, "写论文");
        assert_eq!(to.characters[0].greeting_mode, GreetingMode::Custom);
        // 编号互不相同，并且就是 base 起的
        let ids = [to.prompts[0].id, to.projects[0].id, to.characters[0].id];
        assert_eq!(ids, [101, 102, 103]);
    }

    #[test]
    fn character_export_has_only_the_card() {
        let c = CharacterCard { name: "林".into(), prompt: "冷淡".into(), ..CharacterCard::default() };
        let text = character(&c);
        let file = parse(&text).unwrap();
        assert_eq!(file.kind, "character");
        assert!(file.global.is_empty() && file.project.is_none());
        assert_eq!(file.character.unwrap().name, "林");
    }

    #[test]
    fn rejects_other_json_and_empty_files() {
        assert!(parse("{}").is_err(), "没有 format 字段");
        assert!(parse("not json").is_err());
        assert!(parse(r#"{"format":"silky-prompts","kind":"conversation"}"#).is_err(), "一条提示词都没有");
    }
}
