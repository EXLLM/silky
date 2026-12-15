//! markdown.rs 的测试。

fn para_text(src: &str) -> Vec<String> {
    parse(src).blocks.iter().filter_map(|b| if let Block::Para(l) = b { Some(l.text.to_string()) } else { None }).collect()
}

#[test]
fn math_becomes_unicode_and_money_stays_text() {
    assert_eq!(para_text(r"解 $y'' + \omega^2 y = 0$ 即可"), ["解 y′′ + ω² y = 0 即可"]);
    assert_eq!(para_text("价格从 $5 到 $10 不等"), ["价格从 $5 到 $10 不等"]);
    assert_eq!(para_text("前文\n$$\\frac{a}{b}$$\n后文"), ["前文\na/b\n后文"]);
    assert_eq!(para_text(r"用 \(x_0\) 表示"), ["用 x₀ 表示"]);
    let d = parse(r"这是 $x^2$");
    let Block::Para(l) = &d.blocks[0] else { panic!() };
    assert!(l.spans.iter().any(|s| s.style & style::MATH != 0), "公式有自己的样式");
}

use super::*;

/// 流式输出时增量解析（LiveCache）与每次整段重新解析逐块相同：各种块拼成的回复按随机步长一点点长出来，每一步都比
#[test]
fn live_cache_matches_full_parse_while_streaming() {
    let snippets = [
        "普通的一段话，带**加粗**、*斜体*、`代码`和[链接](https://a.b)。\n\n",
        "# 标题\n\n",
        "第一行\n第二行紧接着\n\n",
        "- 项一\n- 项二\n\n- 隔着空行的项三\n\n",
        "1. 有序\n2. 第二\n   续行\n\n",
        "- 外层\n  - 内层\n\n    内层的第二段\n\n",
        "```rust\nfn a() {}\n\nfn b() {}\n```\n\n",
        "~~~\n波浪线围栏\n~~~\n\n",
        "```\n没有收尾的代码块\n\n",
        "    缩进代码\n\n    还是缩进代码\n\n",
        "> 引用\n继续的懒惰行\n\n> 另一段引用\n\n",
        "| 甲 | 乙 |\n|---|---|\n| 1 | 2 |\n\n",
        "| 没成形的表 |\n\n",
        "<div>\nHTML 块\n\n还在里面吗\n</div>\n\n",
        "<!-- 注释\n\n跨空行 -->\n\n",
        "---\n\n",
        "设置标题\n===\n\n",
        "公式 $x^2$ 与 $$\\frac{a}{b}$$ 在行内。\n\n",
        "\\[\na + b\n\\]\n\n",
        "开个 \\( 不关的定界符\n\n",
        "关上 \\) 它\n\n",
        "[引用式链接][r] 和 [r]\n\n",
        "[r]: https://example.com\n\n",
        "<think>\n先想一下\n\n- 思考里的列表\n</think>\n\n",
        "<think>没收尾的思考\n\n",
        "**跨\n\n段落的加粗**\n\n",
        "  \n\n",
        "结尾没有空行",
        "* 星号列表\n\n* 第二项\n\n",
        "\t制表符缩进\n\n",
        "段落\n\n  缩进两格的段落\n\n",
        "- 列表\n\n  列表项里的第二段\n\n",
        "- 项\n  ```\n  列表里的代码\n\n  还在代码里\n  ```\n\n",
        "> - 引用里的列表\n>\n> 继续\n\n",
        "文字\n| 不是表 |\n\n",
        "  ```\n缩进的围栏\n  ```\n\n",
        "1) 括号有序\n\n2) 第二\n\n",
        "+ 加号列表\n\n",
        "<details>\n\n内容\n\n</details>\n\n",
        "行尾两个空格  \n硬换行\n\n",
        "\\[ 不关的块公式\n\n",
        "$$\n多行\n\n公式\n$$\n\n",
        "- [ ] 任务\n- [x] 完成\n\n",
        "~~删除线~~ 与 ***粗斜***\n\n",
        "| 表 | 头 |\n|:-|-:|\n| 行 | 内 |\n后面紧接的字\n\n",
        "答案在后面<thinking>\n句末的思考标记\n</thinking>\n\n",
        "```\n<think>代码里的标签不算</think>\n```\n\n",
        "<thinking>同一行里想完</thinking>接着写正文\n\n",
        "提到 <think> 标签的句子\n\n",
        "<think>\n```\n思考里的代码\n```\n</think>",
        "</think>落单的结束标记\n\n",
        "<THINK>\n大写\n</THINK>\n\n",
    ];
    // SILKY_FUZZ_SEED 换一组随机数
    let (_, mut rnd) = crate::tests::fuzz_rng("", 0);
    let mut cached = 0;
    for round in 0..4000 {
        let mut src = String::new();
        for _ in 0..(3 + rnd(14)) {
            src.push_str(snippets[rnd(snippets.len())]);
        }
        let mut cache = LiveCache::default();
        let mut at = 0;
        let mut used = false;
        while at < src.len() {
            at = (at + 1 + rnd(24)).min(src.len());
            while !src.is_char_boundary(at) {
                at += 1;
            }
            let prefix = &src[..at];
            assert_eq!(parse_live_with(prefix, &mut cache), parse_live(prefix), "round {round} at {at}: {prefix:?}");
            used |= !cache.head.is_empty();
        }
        cached += usize::from(used);
    }
    assert!(cached > 1000, "缓存真的用上了：{cached}");
}

/// 长回复流式输出到最后，定型的那截覆盖了几乎整条回复：每帧只解析末尾一小截
#[test]
fn live_cache_keeps_almost_everything_of_a_long_reply() {
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!("## 第 {i} 节\n\n一段说明文字，带**加粗**与 $x^{i}$。\n\n- 一项\n- 两项\n\n```python\nprint({i})\n```\n\n| a | b |\n|---|---|\n| {i} | 2 |\n\n"));
    }
    let mut cache = LiveCache::default();
    let mut at = 0;
    while at < src.len() {
        at = (at + 37).min(src.len());
        while !src.is_char_boundary(at) {
            at += 1;
        }
        parse_live_with(&src[..at], &mut cache);
    }
    assert_eq!(parse_live_with(&src, &mut cache), parse_live(&src));
    assert!(cache.head.len() + 200 > src.len(), "{} / {}", cache.head.len(), src.len());
}


/// 一条回复拆不出太多块：超出的部分原样并成一段，一个字都不丢。块之外的内容不受影响
#[test]
fn pieces_are_limited_without_losing_text() {
    let count = |d: &Doc| {
        let mut n = 0;
        d.for_each_leaf(|_| n += 1);
        n
    };
    for (flood, mark) in [("甲\n\n", '甲'), ("# 甲\n", '甲'), ("- 甲\n", '甲'), ("|甲|甲|\n", '甲'), ("---\n\n", '-'), ("> 甲\n\n", '甲')] {
        let text = if flood.starts_with('|') { format!("|头|头|\n|-|-|\n{}", flood.repeat(MAX_PIECES)) } else { flood.repeat(MAX_PIECES * 2) };
        for doc in [parse(&text), parse_live(&text)] {
            let n = count(&doc);
            assert!(n <= MAX_PIECES + 1, "{flood:?} 拆成了 {n} 块");
            if mark == '甲' {
                let (want, got) = (text.matches(mark).count(), doc.plain_text().matches(mark).count());
                assert!(got >= want * 9 / 10 && got <= want, "{flood:?} 留下了 {got} / {want} 个字");
            }
        }
    }
    // 一条思维链、一段正文分着用同一份额度
    let think = format!("<think>{}</think>\n{}", "甲\n\n".repeat(MAX_PIECES), "乙\n\n".repeat(MAX_PIECES));
    let doc = parse(&think);
    assert!(count(&doc) <= MAX_PIECES + 2);
    assert_eq!(doc.plain_text().matches('乙').count(), MAX_PIECES, "思维链之外的正文一个不少");
    // 到不了上限的回复与原来一样：没有多出来的段落
    let normal = "# 标题\n\n正文\n\n- 一\n- 二\n\n|a|b|\n|-|-|\n|1|2|\n".repeat(50);
    let doc = parse(&normal);
    assert!(!doc.plain_text().contains('#') && !doc.plain_text().contains('|'));
}

/// 第一段思维链的文字与是否还开着
fn think_of(d: &Doc) -> (String, bool) {
    match d.blocks.iter().find(|b| matches!(b, Block::Think { .. })) {
        Some(Block::Think { blocks, open }) => {
            let mut s = String::new();
            for_each_leaf_in(blocks, |l| s.push_str(&l.text));
            (s, *open)
        }
        b => panic!("没有思维链：{b:?}"),
    }
}

#[test]
fn think_tags_become_a_block_with_markdown_inside() {
    for src in ["<think>先想 **一下**</think>\n\n答案", "<thinking>先想 **一下**</thinking>答案", "<THINK>\n先想 **一下**\n</THINK>\n答案"] {
        let d = parse(src);
        assert_eq!(think_of(&d), ("先想 一下".to_owned(), false), "{src}");
        assert_eq!(d.blocks.len(), 2, "{src}");
        assert_eq!(d.plain_text(), "答案", "{src}：朗读不读思维链");
        assert_eq!(strip_think(src), "答案", "{src}：上下文不带思维链");
    }
}

#[test]
fn think_stays_where_it_was_written() {
    let d = parse("正文\n\n<think>想</think>\n\n后文");
    assert_eq!(d.think_count(), 1);
    assert!(matches!(d.blocks[1], Block::Think { .. }), "思维链留在原位置：{:?}", d.blocks);
    assert_eq!(d.blocks.len(), 3);
    assert_eq!(d.think_leaves(0), Some(1..2));
    assert_eq!(d.plain_text(), "正文\n后文");
    assert_eq!(d.think_text(), "想", "选取、复制思考过程");
    assert_eq!(d.select_text(), "正文\n\n想\n\n后文");
    assert_eq!(d.leaf_bytes(), ("想".len(), "正文后文".len()), "与绘制时叶子的字节偏移一致");
    assert_eq!(parse("<think>只想不说</think>").plain_text(), "");
    assert_eq!(parse("<think>只想不说</think>").think_text(), "只想不说");
    assert!(parse_live("<think>想").thinking());
    assert!(!parse("<think>想").thinking());
}

#[test]
fn several_thinks_each_keep_their_place() {
    let src = "<thinking>\n先想\n</thinking>\n第一段\n\n<thinking>\n再想 **一下**\n</thinking>\n第二段";
    let d = parse(src);
    assert_eq!(d.think_count(), 2);
    let kinds: Vec<bool> = d.blocks.iter().map(|b| matches!(b, Block::Think { .. })).collect();
    assert_eq!(kinds, [true, false, true, false]);
    assert_eq!(d.think_leaves(1), Some(2..3));
    assert_eq!(d.think_text(), "先想\n\n再想 一下", "第二段思考也能复制");
    assert_eq!(d.select_text(), "先想\n\n第一段\n\n再想 一下\n\n第二段", "第二段思考也能选取");
    assert_eq!(d.plain_text(), "第一段\n第二段");
    // 第二段还在想：只有它开着
    let live = parse_live("<thinking>\n先想\n</thinking>\n第一段\n\n<thinking>\n再");
    let open: Vec<bool> = live.blocks.iter().filter_map(|b| match b { Block::Think { open, .. } => Some(*open), _ => None }).collect();
    assert_eq!(open, [false, true]);
    // 只有思考的回复：几段都在
    assert_eq!(parse("<think>一</think>\n<think>二</think>").think_text(), "一\n\n二");
}

#[test]
fn think_tags_in_code_or_mid_sentence_are_plain_text() {
    for src in ["```\n<think>\n```\n后文", "这里提到 <think> 标签", "    <think>缩进代码"] {
        assert!(!parse(src).blocks.iter().any(|b| matches!(b, Block::Think { .. })), "{src}");
        assert_eq!(strip_think(src), src);
    }
    // 另一种标签的结束标记不算结束
    assert_eq!(think_of(&parse("<think>a</thinking>b</think>")).0, "a</thinking>b");
}

#[test]
fn think_streams_without_showing_half_tags() {
    // 开始标记写到一半：什么都不显示
    for src in ["<", "<thi", "<think", "<thinkin", "<thinking"] {
        assert_eq!(parse_live(src).leaf_count(), 0, "{src}");
    }
    assert_eq!(think_of(&parse_live("<think>")), (String::new(), true));
    assert_eq!(think_of(&parse_live("<think>想")), ("想".to_owned(), true));
    // 结束标记写到一半：扣下
    for src in ["<think>想<", "<think>想</", "<think>想</thi", "<think>想</think"] {
        assert_eq!(think_of(&parse_live(src)), ("想".to_owned(), true), "{src}");
    }
    let d = parse_live("<think>想</think>答");
    assert_eq!(think_of(&d), ("想".to_owned(), false));
    assert_eq!(d.plain_text(), "答");
    // 普通的尖括号不受影响
    assert_eq!(parse_live("a < b").plain_text(), "a < b");
    assert_eq!(parse_live("<tab").plain_text(), "<tab");
}

/// 同一行越写越长时，BodyScan 记着看过的部分（open_tag_from 的 `<`、fence_of 的围栏）：
/// 每一步的结论与对整个前缀从头算一样
#[test]
fn incremental_line_checks_match_a_fresh_look() {
    const T: &[&str] = &["<think>", "<thinking>", "<THINK>", "<thi", "nk>", "<", ">", "`", "```", "~~~", " ", "   ", "\t", "\r", "a", "答案", "é"];
    let (_, mut below) = crate::tests::fuzz_rng("", 0);
    for _ in 0..20_000 {
        let line: String = (0..1 + below(60)).map(|_| T[below(T.len())]).collect();
        let (mut from, mut scan) = (0, BodyScan::default());
        for len in (1..=line.len()).filter(|&n| line.is_char_boundary(n)) {
            let prefix = line[..len].trim_end_matches(['\n', '\r']);
            let (found, next) = open_tag_from(prefix, from);
            assert_eq!(found, open_tag(prefix), "{prefix:?}");
            assert_eq!(scan.fence_of(prefix), fence(prefix), "{prefix:?}");
            // 找到了开始标记，BodyScan 就换到标记后面去了，这一行不再接着看
            if found.is_some() {
                break;
            }
            from = next;
        }
    }
}

#[test]
fn same_name_open_tag_closes_the_thought() {
    // 模型把结束标记写成了开始标记：结尾的 <thinking> 不显示，思考在这里结束
    let d = parse("<thinking>\n想\n<thinking>");
    assert_eq!(think_of(&d), ("想".to_owned(), false));
    assert_eq!(d.plain_text(), "");
    assert_eq!(think_of(&parse("<thinking>想<thinking>后文")), ("想".to_owned(), false));
    assert_eq!(parse("<thinking>想<thinking>后文").plain_text(), "后文");
    let d = parse_live("<thinking>\n想\n<thin");
    assert_eq!(think_of(&d), ("想".to_owned(), true));
}

#[test]
fn think_tag_after_text_starts_thinking_at_once() {
    let d = parse("答案<thinking>想</thinking>后文");
    assert_eq!(think_of(&d), ("想".to_owned(), false));
    assert_eq!(d.plain_text(), "答案\n后文");
    assert_eq!(think_of(&parse_live("答案<thinking>想")), ("想".to_owned(), true));
    assert_eq!(parse_live("答案<thinking>想").plain_text(), "答案");
    // 标签后面是空白的是在提到它，不算
    assert_eq!(parse("用 <think> 标签").think_count(), 0);
}

#[test]
fn think_tag_at_line_end_starts_thinking_after_the_text() {
    // 正文接着写的开始标记：结尾不再露出 <thinking>，思考从下一行开始
    let d = parse("答案<thinking>");
    assert_eq!(d.plain_text(), "答案");
    assert_eq!(think_of(&d), (String::new(), false));
    let d = parse("答案<thinking>\n想\n</thinking>");
    assert_eq!(think_of(&d), ("想".to_owned(), false));
    assert_eq!(d.plain_text(), "答案");
    let d = parse_live("答案<thinking>\n想");
    assert_eq!(think_of(&d), ("想".to_owned(), true));
    assert_eq!(d.plain_text(), "答案");
    // 流式时半截的标签不显示
    assert_eq!(parse_live("答案<thi").plain_text(), "答案");
    assert_eq!(parse_live("答案<").plain_text(), "答案");
}

#[test]
fn unterminated_think_is_closed_once_done() {
    assert_eq!(think_of(&parse("<think>截断了")), ("截断了".to_owned(), false));
    assert_eq!(strip_think("<think>截断了"), "");
}

fn leaf(text: &str) -> Leaf {
    Leaf { text: text.to_owned().into(), spans: Vec::new() }
}

#[test]
fn blocks_and_inline_styles() {
    let d = parse("# 标题\n\n一段 **粗体** 与 `code`，[链接](http://x)。\n\n- a\n- b\n  1. c\n\n> 引用\n\n```rust\nfn main() {}\n```\n\n---\n");
    assert_eq!(d.blocks[0], Block::Heading(1, leaf("标题")));
    let Block::Para(p) = &d.blocks[1] else { panic!() };
    assert_eq!(p.text.as_ref(), "一段 粗体 与 code，链接。");
    let st: Vec<u8> = p.spans.iter().map(|s| s.style).collect();
    assert_eq!(st, [style::BOLD, style::CODE, style::LINK]);
    assert_eq!(&p.text[p.spans[0].start as usize..p.spans[0].end as usize], "粗体");
    let Block::List { start: None, items } = &d.blocks[2] else { panic!("{:?}", d.blocks[2]) };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].blocks, [Block::Para(leaf("a"))]);
    assert!(matches!(&items[1].blocks[1], Block::List { start: Some(1), .. }), "紧凑列表里的嵌套列表");
    assert_eq!(d.blocks[3], Block::Quote(vec![Block::Para(leaf("引用"))]));
    assert_eq!(d.blocks[4], Block::Code { lang: "rust".into(), leaf: leaf("fn main() {}") });
    assert_eq!(d.blocks[5], Block::Rule);
    assert_eq!(d.leaf_count(), 7);
    assert!(d.plain_text().starts_with("标题\n一段 粗体"));
}

#[test]
fn tables_and_tasks() {
    let d = parse("| a | b |\n|:--|--:|\n| 1 | **2** |\n\n- [x] 完成\n- [ ] 待办\n");
    let Block::Table { aligns, rows } = &d.blocks[0] else { panic!("{:?}", d.blocks) };
    assert_eq!(aligns, &[Align::Left, Align::Right]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1][1].text.as_ref(), "2");
    assert_eq!(rows[1][1].spans[0].style, style::BOLD);
    let Block::List { items, .. } = &d.blocks[1] else { panic!() };
    assert_eq!(items.iter().map(|i| i.task).collect::<Vec<_>>(), [Some(true), Some(false)]);
}

#[test]
fn soft_breaks_become_newlines() {
    let d = parse("第一行\n第二行");
    assert_eq!(d.blocks, [Block::Para(leaf("第一行\n第二行"))]);
}

#[test]
fn streaming_closes_inline_markers() {
    assert_eq!(stabilize("说 **重点"), "说 **重点**");
    assert_eq!(stabilize("说 **重点 "), "说 **重点** ");
    assert_eq!(stabilize("说 **"), "说 ");
    assert_eq!(stabilize("a `x"), "a `x`");
    assert_eq!(stabilize("见 [文档](http://ex"), "见 [文档](http://ex)");
    assert_eq!(stabilize("***两者"), "***两者***");
    assert_eq!(stabilize("2 * 3 = 6"), "2 * 3 = 6", "两边有空格的星号不是强调");
    assert_eq!(stabilize("* 列表项"), "* 列表项");
    assert_eq!(stabilize("**完整** 文本"), "**完整** 文本");
    assert_eq!(stabilize("~~删"), "~~删~~");
    // 补齐后与最终结果一致：已显示的文字不会再变
    let shown = parse(&stabilize("前文 **粗"));
    let done = parse("前文 **粗**");
    assert_eq!(shown, done);
}

#[test]
fn streaming_holds_partial_block_lines() {
    assert_eq!(stabilize("段落\n##"), "段落\n");
    assert_eq!(stabilize("段落\n1."), "段落\n");
    assert_eq!(stabilize("段落\n``"), "段落\n");
    assert_eq!(stabilize("段落\n--"), "段落\n");
    assert_eq!(stabilize("段落\n## 标"), "段落\n## 标");
    // 围栏代码块里不做行内补齐，收尾围栏输入到一半时先不显示
    assert_eq!(stabilize("```\nlet a = `b"), "```\nlet a = `b");
    assert_eq!(stabilize("```\ncode\n``"), "```\ncode\n");
}

/// 收尾标记、转义只打出一半：先扣下，不补成一串对不上开头的标记（那样整段会变回带标记的原文，下一个字又变回去）
#[test]
fn streaming_holds_half_typed_closers() {
    assert_eq!(stabilize("~~删除~"), "~~删除~~");
    assert_eq!(stabilize("a ``x`"), "a ``x``");
    assert_eq!(stabilize("a ```x y`"), "a ```x y```");
    assert_eq!(stabilize("a ```x y``"), "a ```x y```");
    assert_eq!(stabilize("转义 \\"), "转义 ");
    assert_eq!(stabilize("转义 \\*星\\"), "转义 \\*星");
    assert_eq!(stabilize("约 ~"), "约 ");
    assert_eq!(stabilize("约 ~5 分"), "约 ~5 分", "后面有字的单个 ~ 照常显示");
    assert_eq!(stabilize("段落\n12"), "段落\n", "行首的数字可能是列表编号");
    assert_eq!(stabilize("段落\n12 个"), "段落\n12 个");
    assert_eq!(stabilize("- [ ]"), "");
    assert_eq!(stabilize("- [x] 完成"), "- [x] 完成");
    assert_eq!(stabilize("| a | b |\n|---|---|\n| "), "| a | b |\n|---|---|\n");
}

/// 逐字流式输出：已经显示出来的字只会在后面接着长，不会被换掉（被换掉的字要重播入场动画）
#[test]
fn streaming_never_rewrites_shown_text() {
    let leaves = |d: &Doc| {
        let mut v = Vec::new();
        d.for_each_leaf(|l| v.push(l.text.to_string()));
        v
    };
    for src in [
        "删除线 ~~旧的~~ 新的",
        "行内 ``双反引号`` 与 ```三个 反引号``` 代码",
        "转义 \\*不是斜体\\* 完",
        "1. 第一\n2. 第二\n",
        "- [ ] 待办\n- [x] 完成",
        "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |",
        "你好，**世界**！这是*测试*。",
    ] {
        let mut cache = LiveCache::default();
        let mut prev: Vec<String> = Vec::new();
        for end in src.char_indices().map(|(i, _)| i).skip(1).chain([src.len()]) {
            let cur = leaves(&parse_live_with(&src[..end], &mut cache));
            for (o, n) in prev.iter().zip(&cur) {
                assert!(n.starts_with(o.as_str()) || o.starts_with(n.as_str()), "{src:?} 到 {:?}：{o:?} 变成了 {n:?}", &src[..end]);
            }
            assert!(cur.len() >= prev.len(), "{src:?} 到 {:?}：叶子从 {} 片变成 {} 片", &src[..end], prev.len(), cur.len());
            prev = cur;
        }
        assert_eq!(prev, leaves(&parse(src)), "{src:?}：收完时与定稿一致");
    }
}

#[test]
fn streaming_holds_unformed_tables() {
    assert_eq!(stabilize("前\n| a | b |\n"), "前\n");
    assert_eq!(stabilize("前\n| a | b |\n|--"), "前\n");
    let formed = "| a | b |\n|---|---|\n| 1 | 2";
    assert_eq!(stabilize(formed), formed, "成形后逐格显示");
    assert!(matches!(parse(&stabilize(formed)).blocks[0], Block::Table { .. }));
}

#[test]
fn hostile_nesting_is_flattened_instead_of_overflowing_the_stack() {
    // 10 万层的引用 / 列表：嵌套深度封顶，最里面的文字仍在，遍历与释放都不会爆栈
    for src in [format!("{}深处", ">".repeat(100_000)), format!("{}深处", "- ".repeat(100_000)), "> ".repeat(50_000) + "\n\n> 尾"] {
        let d = parse(&src);
        fn depth(blocks: &[Block]) -> usize {
            blocks
                .iter()
                .map(|b| match b {
                    Block::Quote(v) => 1 + depth(v),
                    Block::List { items, .. } => 1 + items.iter().map(|it| 1 + depth(&it.blocks)).max().unwrap_or(0),
                    _ => 0,
                })
                .max()
                .unwrap_or(0)
        }
        assert!(depth(&d.blocks) <= MAX_NEST + 1, "{}", depth(&d.blocks));
        assert!(d.plain_text().contains("深处") || d.plain_text().contains("尾"));
    }
    // 封顶以内的嵌套照常保留
    let d = parse("> a\n> > b\n");
    let Block::Quote(v) = &d.blocks[0] else { panic!("{:?}", d.blocks) };
    assert!(matches!(v.last(), Some(Block::Quote(_))));
}

#[test]
fn closing_inline_marks_stays_linear_on_hostile_input() {
    // 一整行成串的星号与没收尾的标记：不能退化成平方级（流式输出时每到一段都要跑一次）
    let line = "*a **b ~~c [d](e ".repeat(20_000);
    let t = std::time::Instant::now();
    let out = stabilize(&line);
    assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(out.len() >= line.trim_end().len().saturating_sub(64));
    let stars = "* x\n".repeat(30_000) + "**粗";
    assert!(stabilize(&stars).ends_with("**粗**"));
    // 成串的反斜杠：每步只跳过两个字节，不能每步都把余下的整串再数一遍。
    // 线性时不到 1ms；平方级时约 1s，上限收紧到能把它拦下来
    let slashes = format!("前文 **粗 {}", "\\".repeat(60_000));
    let t = std::time::Instant::now();
    let out = stabilize(&slashes);
    assert!(t.elapsed() < std::time::Duration::from_millis(300), "{:?}", t.elapsed());
    assert_eq!(out, format!("{slashes}**"), "偶数个反斜杠两两转义，后面补上的收尾不被转义");
    // 代码片段里的反斜杠照样原样跳过
    assert_eq!(stabilize(&format!("a `{}", "\\".repeat(9))), format!("a `{}`", "\\".repeat(9)));
}

#[test]
fn leaf_signature_tracks_styles() {
    let a = parse("**a**b");
    let b = parse("*a*b");
    let (Block::Para(x), Block::Para(y)) = (&a.blocks[0], &b.blocks[0]) else { panic!() };
    assert_eq!(x.text, y.text);
    assert_ne!(x.sig(), y.sig());
    assert_eq!(leaf("z").sig(), Leaf::default().sig());
}

#[test]
fn code_at_finds_the_code_leaf_in_nested_blocks() {
    // 顶层代码、引用里的代码、列表项里的代码，中间夹着段落与表格：叶子序号按文档顺序数
    let d = parse("前言\n\n```rust\nfn a() {}\n```\n\n> 引用\n>\n> ```py\n> print(1)\n> ```\n\n- 项\n\n  ```sh\n  ls\n  ```\n\n| 列 |\n|---|\n| 格 |\n\n结尾");
    let mut texts = Vec::new();
    d.for_each_leaf(|l| texts.push(l.text.to_string()));
    assert_eq!(texts, ["前言", "fn a() {}", "引用", "print(1)", "项", "ls", "列", "格", "结尾"]);
    let got: Vec<Option<(String, String)>> = (0..=texts.len()).map(|i| d.code_at(i).map(|(lang, code)| (lang.to_string(), code.to_string()))).collect();
    assert_eq!(
        got,
        [
            None,
            Some(("rust".into(), "fn a() {}".into())),
            None,
            Some(("py".into(), "print(1)".into())),
            None,
            Some(("sh".into(), "ls".into())),
            None,
            None,
            None,
            None,
        ]
    );
}

#[test]
fn live_cache_reuses_closed_parts_and_handles_rewrites() {
    let mut cache = LiveCache::default();
    let src = "<think>先想 **一下**</think>\n\n答案";
    assert_eq!(parse_live_with(src, &mut cache), parse_live(src));
    let first = cache.parts[0].0.as_ptr();
    let longer = format!("{src}继续");
    assert_eq!(parse_live_with(&longer, &mut cache), parse_live(&longer));
    assert_eq!(cache.parts[0].0.as_ptr(), first);
    for text in ["<think>另一段</think>\n\n新答案", "普通正文", src, "<think>半截"] {
        assert_eq!(parse_live_with(text, &mut cache), parse_live(text));
    }
    assert!(cache.parts.is_empty());
}
