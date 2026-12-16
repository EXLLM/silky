use super::*;
use crate::data::attach::base64;

const V2: &str = r#"{"spec":"chara_card_v2","spec_version":"2.0","data":{
    "name":"艾琳","description":"<BOT> 是图书管理员。","personality":"安静","scenario":"深夜的图书馆","mes_example":"<START>\n{{user}}: 你好\n{{char}}: 嘘。",
    "first_mes":"欢迎，<USER>。","alternate_greetings":["又见面了。",""],"system_prompt":"{{original}}","post_history_instructions":"",
    "character_book":{"name":"图书馆","entries":[
        {"keys":["禁书区"," "],"content":"禁书区在地下。","enabled":true,"insertion_order":20,"comment":"禁书"},
        {"keys":["馆长"],"content":"馆长姓周。","enabled":false,"constant":true,"insertion_order":10},
        {"keys":["空"],"content":"  "}]},
    "extensions":{"regex_scripts":[{"scriptName":"去星号","findRegex":"/\\*/g","replaceString":"","placement":[2]}]}}}"#;

fn image(format: image::ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2).write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// 在 PNG 的 IEND 前插一个文字块（CRC 读的时候不看，填 0）
fn png_with(chunks: &[(&[u8], Vec<u8>)]) -> Vec<u8> {
    let png = image(image::ImageFormat::Png);
    let iend = png.len() - 12;
    let mut out = png[..iend].to_vec();
    for (kind, data) in chunks {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(*kind);
        out.extend(data);
        out.extend([0; 4]);
    }
    out.extend(&png[iend..]);
    out
}

fn text_chunk(key: &str, text: &str) -> Vec<u8> {
    [key.as_bytes(), b"\0", text.as_bytes()].concat()
}

#[test]
fn v2_json_fills_card_book_and_regex() {
    let card = parse(V2.as_bytes()).unwrap();
    assert_eq!(card.name, "艾琳");
    assert!(card.prompt.starts_with("{{char}} 是图书管理员。"), "<BOT> 换成 {{{{char}}}}，{{{{original}}}} 去掉后空的系统提示词不占位：{}", card.prompt);
    assert!(card.prompt.contains("{{char}}'s personality: 安静") && card.prompt.contains("Scenario: 深夜的图书馆"));
    assert!(card.prompt.ends_with("{{char}}: 嘘。"));
    assert_eq!(card.greeting, "欢迎，{{user}}。");
    assert_eq!(card.greetings, ["又见面了。"], "空的备选开场白不要");
    assert_eq!(card.book_name, "图书馆");
    // 按 insertion_order 排，没有内容的不要，名字没写时用第一个关键词
    let names: Vec<&str> = card.book.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["馆长", "禁书"]);
    assert!(card.book[0].off && card.book[0].constant);
    assert_eq!(card.book[1].keys, ["禁书区"]);
    assert_eq!(card.regex.len(), 1);
    assert_eq!(card.items(), 1 + 3 + 1);

    let mut s = Settings::default();
    let added = apply(&mut s, card, 100, "a.png".into());
    assert_eq!(added, Added { character: 101, book: 2, regex: 1 });
    let c = &s.characters[0];
    assert_eq!((c.avatar.as_str(), c.greeting_mode), ("a.png", GreetingMode::Custom));
    assert!(c.random_greeting, "有备选开场白时新对话随机挑一条");
    assert_eq!(s.world.iter().map(|e| (e.id, e.parent)).collect::<Vec<_>>(), [(102, 0), (103, 102), (104, 102)]);
    assert_eq!(s.world.iter().map(|e| e.character).collect::<Vec<_>>(), [101, 0, 0], "世界书的节点只给这个角色用，条目跟着节点");
    assert_eq!((s.regex[0].id, s.regex[0].character), (105, 101), "正则只在这个角色的对话里用");
}

#[test]
fn v1_and_v3_json_read_too() {
    let v1 = parse(r#"{"name":"老周","description":"馆长","first_mes":""}"#.as_bytes()).unwrap();
    assert_eq!((v1.name.as_str(), v1.prompt.as_str()), ("老周", "馆长"));
    let mut s = Settings::default();
    apply(&mut s, v1, 0, String::new());
    assert_eq!(s.characters[0].greeting_mode, GreetingMode::Ai, "没有开场白时让 AI 自己说");
    let v3 = parse(r#"{"spec":"chara_card_v3","data":{"name":"小林","description":"学生"}}"#.as_bytes()).unwrap();
    assert_eq!(v3.name, "小林");
    assert_eq!(parse(r#"{"name":"只有名字"}"#.as_bytes()).unwrap().name, "只有名字", "同 SillyTavern：有 name 就是 V1 卡");
}

#[test]
fn gradio_json_maps_to_v1_fields() {
    let c = parse(r#"{"char_name":"阿青","char_persona":"剑客","char_greeting":"来者何人","world_scenario":"江湖","example_dialogue":"<user>: 你好"}"#.as_bytes()).unwrap();
    assert_eq!((c.name.as_str(), c.greeting.as_str()), ("阿青", "来者何人"));
    assert_eq!(c.prompt, "剑客\n\nScenario: 江湖\n\n[Example Chat]\n{{user}}: 你好");
}

#[test]
fn macros_examples_and_depth_prompt_follow_sillytavern() {
    assert_eq!(macros(" <User> 和 <CHAR>、<Bot>，{{original}} "), "{{user}} 和 {{char}}、{{char}}，");
    assert_eq!(examples("<START>\na\n<start>\nb"), "[Example Chat]\na\n[Example Chat]\nb");
    assert_eq!(examples("a"), "[Example Chat]\na", "不以 <START> 开头的也算一段");
    assert_eq!(examples("<START>"), "");
    let c = parse(r#"{"spec":"chara_card_v2","data":{"name":"a","description":"d","extensions":{"depth_prompt":{"prompt":"记得 <USER>","depth":2,"role":"user"}},"post_history_instructions":"最后"}}"#.as_bytes()).unwrap();
    assert_eq!(c.prompt, "d\n\n最后", "角色备注不进提示词");
    assert_eq!(c.note, Some(("记得 {{user}}".into(), 2, PresetRole::User)));
    let mut s = Settings::default();
    apply(&mut s, c, 0, String::new());
    assert_eq!((s.characters[0].note.as_str(), s.characters[0].note_depth(), s.characters[0].note_role), ("记得 {{user}}", 2, PresetRole::User));
}

#[test]
fn book_entry_options_follow_convert_character_book() {
    let c = parse(
        r#"{"spec":"chara_card_v2","data":{"name":"a","alternate_greetings":"只有一条","character_book":{"entries":[
        {"keys":["k"],"content":"c","enabled":true,"selective":true,"secondary_keys":["s1","s2"],
         "extensions":{"selectiveLogic":2,"position":4,"depth":3,"role":1,"probability":40,"useProbability":true,"case_sensitive":true,"match_whole_words":null}},
        {"keys":["k"],"content":"c","enabled":true,"selective":false,"secondary_keys":["s"],"extensions":{"position":1,"probability":40,"useProbability":false}}]}}}"#
            .as_bytes(),
    )
    .unwrap();
    assert_eq!(c.greetings, ["只有一条"], "写成字符串的备选开场白也认");
    let (a, b) = (&c.book[0], &c.book[1]);
    assert_eq!((a.keys2.as_slice(), a.logic, a.depth, a.role, a.chance), (&["s1".to_owned(), "s2".to_owned()][..], KeyLogic::NotAny, Some(3), PresetRole::User, Some(40)));
    assert!(a.case_sensitive && !a.whole_word, "null 用 SillyTavern 的全局默认：关");
    assert_eq!((b.keys2.as_slice(), b.depth, b.chance), (&[][..], None, None), "selective 关着不看次要关键词；不用概率时总是触发");
}

#[test]
fn book_entry_recursion_groups_and_timed_effects() {
    let c = parse(
        r#"{"spec":"chara_card_v2","data":{"name":"a","character_book":{"entries":[
        {"keys":["k"],"content":"c","enabled":true,"extensions":{"scan_depth":3,"exclude_recursion":true,"prevent_recursion":true,"ignore_budget":true,
         "sticky":2,"cooldown":4,"delay":5,"group":" 天气 ","group_weight":30,"group_override":true}},
        {"keys":["k"],"content":"c","enabled":true,"extensions":{"sticky":null,"group_weight":100}}]}}}"#
            .as_bytes(),
    )
    .unwrap();
    let (a, b) = (&c.book[0], &c.book[1]);
    assert_eq!((a.scan_depth, a.sticky, a.cooldown, a.delay, a.group.as_str(), a.group_weight), (Some(3), 2, 4, 5, "天气", Some(30)));
    assert!(a.no_recurse && a.stop_recurse && a.ignore_budget && a.group_override);
    assert_eq!((b.scan_depth, b.sticky, b.group_weight), (None, 0, None), "null 与默认权重 100 都不记");
}

#[test]
fn book_entries_without_enabled_are_off() {
    let c = parse(r#"{"spec":"chara_card_v2","data":{"name":"a","character_book":{"entries":[{"keys":["k"],"content":"c"}]}}}"#.as_bytes()).unwrap();
    assert!(c.book[0].off, "同 SillyTavern：disable = !enabled");
}

/// 世界书的关键词是数组，一条是一条：带逗号、正则写法的照原样，不拆散
#[test]
fn keys_stay_one_per_piece() {
    let c = parse(
        r#"{"spec":"chara_card_v2","data":{"name":"a","character_book":{"entries":[
            {"keys":["Smith, J.","/gr(a|e)y/i"," "],"content":"c","enabled":true}]}}}"#
            .as_bytes(),
    )
    .unwrap();
    assert_eq!(c.book[0].keys, ["Smith, J.", "/gr(a|e)y/i"], "带逗号的、正则的都原样，空白的不算");
}

#[test]
fn other_json_is_not_a_card() {
    assert!(parse(br#"{"format":"silky-prompts"}"#).is_err());
    assert!(parse(b"[1, 2]").is_err());
    assert!(parse(b"not json").is_err());
}

#[test]
fn png_cards_prefer_ccv3() {
    let v3 = r#"{"spec":"chara_card_v3","data":{"name":"V3","description":"新"}}"#;
    let png = png_with(&[(b"tEXt", text_chunk("chara", &base64(V2.as_bytes()))), (b"tEXt", text_chunk("ccv3", &base64(v3.as_bytes())))]);
    assert!(is_png(&png));
    assert_eq!(parse(&png).unwrap().name, "V3");
    assert_eq!(parse(&png_with(&[(b"tEXt", text_chunk("chara", &base64(V2.as_bytes())))])).unwrap().name, "艾琳");
}

#[test]
fn png_reads_only_text_chunks_with_any_case_keyword() {
    assert_eq!(parse(&png_with(&[(b"tEXt", text_chunk("Chara", &base64(V2.as_bytes())))])).unwrap().name, "艾琳", "关键字不分大小写");
    let z = [b"chara\0\0".as_slice(), base64(V2.as_bytes()).as_bytes()].concat();
    assert!(parse(&png_with(&[(b"zTXt", z)])).is_err(), "SillyTavern 只读 tEXt");
}

#[test]
fn png_without_card_is_refused() {
    assert!(parse(&image(image::ImageFormat::Png)).is_err());
    assert!(parse(&image(image::ImageFormat::Jpeg)).is_err(), "JPG 不认：SillyTavern 也只有 PNG 卡");
}
