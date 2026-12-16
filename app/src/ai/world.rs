//! 世界树这次注入哪些节点（对照 SillyTavern 的 world-info.js）：关键词与次要关键词、扫描深度、概率、
//! 递归（注入的内容接着触发别的节点）、分组（一组里只注入一个）、定时效果（粘滞、冷却、延迟）、预算。
//! 只算不改：哪些节点这次是新触发的交给调用方，真发出请求时才记进对话（见 view/chat_view/prompt.rs）

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use crate::ai::prompt::{split_keys, world_rows, MAX_WORLD_DEPTH};
use crate::data::store::{KeyLogic, WorldEntry, WorldOptions};

/// 递归最多几轮（设置里写 0 或者更大时）
pub(crate) const MAX_RECURSION: u32 = 10;
/// 世界树最多往回看几条消息
pub(crate) const MAX_SCAN_MSGS: usize = 100;

/// 这次在哪里找、按什么算
pub(crate) struct Scan<'a> {
    /// 最近的消息，新的在前；空的话整段 fallback 当作一条
    pub(crate) recent: &'a [&'a str],
    pub(crate) fallback: &'a str,
    /// 这个对话的角色卡；0 为没有
    pub(crate) character: u64,
    /// 对话里已经有几条消息（定时效果、延迟按它算）
    pub(crate) len: usize,
    /// 有定时效果的节点上次触发时对话有几条消息
    pub(crate) timed: &'a BTreeMap<u64, u32>,
    pub(crate) opts: &'a WorldOptions,
}

/// 算出来的结果
pub(crate) struct Hits<'a> {
    /// 要注入的节点（连同祖先），按树的顺序
    pub(crate) entries: Vec<&'a WorldEntry>,
    /// 这次靠关键词（或常驻）新触发、带定时效果的节点：发出请求时记下（不含靠粘滞留下来的）
    pub(crate) fired: Vec<u64>,
}

/// 关键词在文字里出现了没有。scan 已经按需要转成小写；全词匹配时关键词两头是字母、数字的，前后不能紧挨着字母、数字
fn mentions(scan: &str, key: &str, case_sensitive: bool, whole_word: bool) -> bool {
    let key = if case_sensitive { key.to_owned() } else { key.to_lowercase() };
    if !whole_word {
        return scan.contains(&key);
    }
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let (head, tail) = (key.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()), key.chars().last().is_some_and(|c| c.is_ascii_alphanumeric()));
    scan.match_indices(&key).any(|(at, k)| !(head && word(scan[..at].chars().last())) && !(tail && word(scan[at + k.len()..].chars().next())))
}

/// 由文字与几个数定下的“随机”数：同样的上下文结果一样，提示词页显示的就是会发出去的
fn roll(text: &str, salt: impl Hash, modulo: u64) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (text, salt).hash(&mut h);
    h.finish() % modulo.max(1)
}

/// 关键词提到了、次要关键词按 logic 满足（常驻的不看）；再按概率掷一次
fn triggered(e: &WorldEntry, scan: &str, lower: &str) -> bool {
    let text = if e.case_sensitive { scan } else { lower };
    let hit = |k: &str| mentions(text, k, e.case_sensitive, e.whole_word);
    let on = e.constant || {
        let keys2: Vec<&str> = split_keys(&e.keys2).collect();
        split_keys(&e.keys).any(hit)
            && (keys2.is_empty()
                || match e.logic {
                    KeyLogic::AndAny => keys2.iter().any(|k| hit(k)),
                    KeyLogic::NotAll => !keys2.iter().all(|k| hit(k)),
                    KeyLogic::NotAny => !keys2.iter().any(|k| hit(k)),
                    KeyLogic::AndAll => keys2.iter().all(|k| hit(k)),
                })
    };
    on && match e.chance.unwrap_or(100) {
        c if c >= 100 => true,
        c => roll(scan, e.id, 100) < u64::from(c),
    }
}

/// 一个节点此刻的定时状态
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Timed {
    /// 照常按关键词
    Free,
    /// 粘滞：上次触发后还没过 sticky 条，不用提到也注入
    Stuck,
    /// 冷却中、或者对话还不够 delay 条：不触发
    Blocked,
}

fn timed(e: &WorldEntry, scan: &Scan) -> Timed {
    let n = scan.len;
    if n < e.delay as usize {
        return Timed::Blocked;
    }
    // 记下的是这一条（重新生成同一个位置）时不算“上次”
    let Some(a) = scan.timed.get(&e.id).map(|&a| a as usize).filter(|&a| a < n) else { return Timed::Free;
    };
    let stuck_until = a + e.sticky as usize;
    if n < stuck_until {
        Timed::Stuck
    } else if n < stuck_until + e.cooldown as usize {
        Timed::Blocked
    } else {
        Timed::Free
    }
}

/// 这次要注入的节点，按树的顺序：触发了的，以及它们的祖先。
/// 关掉的节点连同子树都不算；只给某个角色用的节点，别的对话里连同子树都不算
pub(crate) fn activate<'a>(entries: &'a [WorldEntry], scan: &Scan) -> Hits<'a> {
    if entries.is_empty() {
        return Hits { entries: Vec::new(), fired: Vec::new() };
    }
    let by_id: HashMap<u64, &WorldEntry> = entries.iter().map(|e| (e.id, e)).collect();
    let chain = |e: &'a WorldEntry| {
        let mut path = vec![e];
        let mut at = e;
        while let Some(p) = by_id.get(&at.parent).copied().filter(|p| p.id != at.id) {
            if path.len() > MAX_WORLD_DEPTH {
                break;
            }
            path.push(p);
            at = p;
        }
        path
    };
    let order: HashMap<u64, usize> = world_rows(entries).into_iter().enumerate().map(|(i, (_, e))| (e.id, i)).collect();
    // 能参加的节点，按树的顺序
    let mut live: Vec<(&WorldEntry, Vec<&WorldEntry>, Timed)> = entries
        .iter()
        .filter(|e| order.contains_key(&e.id))
        .map(|e| (e, chain(e)))
        .filter(|(_, path)| !path.iter().any(|p| p.off || (p.character != 0 && p.character != scan.character)))
        .map(|(e, path)| (e, path, timed(e, scan)))
        .filter(|(_, _, t)| *t != Timed::Blocked)
        .collect();
    live.sort_by_key(|(e, _, _)| order[&e.id]);
    // 各个扫描深度的文字（与小写），用到才拼
    let mut texts: HashMap<usize, (String, String)> = HashMap::new();
    let default_depth = scan.opts.scan_depth.max(1) as usize;
    let mut text_at = |depth: usize| -> (String, String) {
        texts
            .entry(depth)
            .or_insert_with(|| {
                let t = if scan.recent.is_empty() { scan.fallback.to_owned() } else { scan.recent.iter().take(depth.min(MAX_SCAN_MSGS)).copied().collect::<Vec<_>>().join("\n") };
                let lower = t.to_lowercase();
                (t, lower)
            })
            .clone()
    };
    let mut on: Vec<&WorldEntry> = Vec::new();
    let mut fired: Vec<u64> = Vec::new();
    let mut groups: HashSet<String> = HashSet::new();
    // 第一轮：粘滞的、对话里提到的
    let mut fresh: Vec<&WorldEntry> = Vec::new();
    for (e, _, t) in &live {
        if *t == Timed::Stuck {
            fresh.push(e);
            continue;
        }
        let (text, lower) = text_at(e.scan_depth.map_or(default_depth, |d| d.max(1) as usize));
        if triggered(e, &text, &lower) {
            fresh.push(e);
        }
    }
    let seed = text_at(default_depth).0;
    let mut pass = pick_groups(fresh, &mut groups, &seed, &live);
    let steps = match scan.opts.max_recursion {
        0 => MAX_RECURSION,
        n => n.min(MAX_RECURSION),
    };
    let mut step = 0;
    loop {
        for e in &pass {
            if !matches!(live.iter().find(|(x, _, _)| x.id == e.id), Some((_, _, Timed::Stuck))) && (e.sticky > 0 || e.cooldown > 0) {
                fired.push(e.id);
            }
        }
        on.extend(pass.iter().copied());
        if !scan.opts.recursive || step >= steps {
            break;
        }
        step += 1;
        // 递归：这一轮注入的内容（不阻止递归的）里提到的关键词
        let buffer: String = pass.iter().filter(|e| !e.stop_recurse).map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n");
        if buffer.trim().is_empty() {
            break;
        }
        let lower = buffer.to_lowercase();
        let next: Vec<&WorldEntry> = live
            .iter()
            .map(|(e, _, _)| *e)
            .filter(|e| !e.no_recurse && !e.constant && !on.iter().any(|x| x.id == e.id))
            .filter(|e| triggered(e, &buffer, &lower))
            .collect();
        if next.is_empty() {
            break;
        }
        pass = pick_groups(next, &mut groups, &seed, &live);
        if pass.is_empty() {
            break;
        }
    }
    // 预算：按树的顺序，放不下的（连同后面的）不注入；不占预算的照样注入
    on.sort_by_key(|e| order[&e.id]);
    if scan.opts.budget > 0 {
        let mut left = scan.opts.budget as usize;
        let mut full = false;
        on.retain(|e| {
            if e.ignore_budget {
                return true;
            }
            let n = e.text.trim().chars().count();
            if full || n > left {
                full = true;
                return false;
            }
            left -= n;
            true
        });
        fired.retain(|id| on.iter().any(|e| e.id == *id));
    }
    let mut picked: HashSet<u64> = HashSet::new();
    for e in &on {
        if let Some((_, path, _)) = live.iter().find(|(x, _, _)| x.id == e.id) {
            picked.extend(path.iter().map(|p| p.id));
        }
    }
    let entries = world_rows(entries).into_iter().map(|(_, e)| e).filter(|e| picked.contains(&e.id)).collect();
    Hits { entries, fired }
}

/// 同一组里只留一个：前几轮已经有了的组不再要；粘滞的优先，其次 group_override 的（按树的顺序第一个），否则按权重掷
fn pick_groups<'a>(fresh: Vec<&'a WorldEntry>, taken: &mut HashSet<String>, seed: &str, live: &[(&'a WorldEntry, Vec<&'a WorldEntry>, Timed)]) -> Vec<&'a WorldEntry> {
    let mut by_group: BTreeMap<String, Vec<&WorldEntry>> = BTreeMap::new();
    let mut out: Vec<&WorldEntry> = Vec::new();
    for e in fresh {
        match e.group.trim() {
            "" => out.push(e),
            g => by_group.entry(g.to_owned()).or_default().push(e),
        }
    }
    for (g, members) in by_group {
        if taken.contains(&g) {
            continue;
        }
        let stuck = |e: &&&WorldEntry| matches!(live.iter().find(|(x, _, _)| x.id == e.id), Some((_, _, Timed::Stuck)));
        let winner = members.iter().find(stuck).or_else(|| members.iter().find(|e| e.group_override)).copied().or_else(|| {
            let weight = |e: &WorldEntry| u64::from(e.group_weight.unwrap_or(100));
            let total: u64 = members.iter().map(|e| weight(e)).sum();
            if total == 0 {
                return members.first().copied();
            }
            let mut r = roll(seed, &g, total);
            members.iter().copied().find(|e| {
                let w = weight(e);
                if r < w {
                    true
                } else {
                    r -= w;
                    false
                }
            })
        });
        if let Some(w) = winner {
            taken.insert(g);
            out.push(w);
        }
    }
    out
}

/// 只按一段文字算（没有定时效果、按默认设置）：测试用
#[cfg(test)]
pub(crate) fn world_hits<'a>(entries: &'a [WorldEntry], scan: &str, character: u64) -> Vec<&'a WorldEntry> {
    let (timed, opts) = (BTreeMap::new(), WorldOptions::default());
    activate(entries, &Scan { recent: &[], fallback: scan, character, len: 0, timed: &timed, opts: &opts }).entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, keys: &str, text: &str) -> WorldEntry {
        WorldEntry { id, keys: keys.into(), text: text.into(), name: format!("e{id}"), ..WorldEntry::default() }
    }

    fn run(w: &[WorldEntry], recent: &[&str], len: usize, timed: &BTreeMap<u64, u32>, opts: &WorldOptions) -> (Vec<u64>, Vec<u64>) {
        let h = activate(w, &Scan { recent, fallback: "", character: 0, len, timed, opts });
        (h.entries.iter().map(|e| e.id).collect(), h.fired)
    }

    #[test]
    fn recursion_follows_injected_text() {
        let w = [entry(1, "龙", "龙住在火山里"), entry(2, "火山", "火山在北方"), entry(3, "北方", "北方很冷")];
        let (none, opts) = (BTreeMap::new(), WorldOptions::default());
        assert_eq!(run(&w, &["来了一条龙"], 1, &none, &opts).0, [1, 2, 3], "一层层接着触发");
        assert_eq!(run(&w, &["来了一条龙"], 1, &none, &WorldOptions { max_recursion: 1, ..opts.clone() }).0, [1, 2], "只递归一轮");
        assert_eq!(run(&w, &["来了一条龙"], 1, &none, &WorldOptions { recursive: false, ..opts.clone() }).0, [1]);
        let mut w2 = w.clone();
        w2[1].no_recurse = true;
        assert_eq!(run(&w2, &["来了一条龙"], 1, &none, &opts).0, [1], "别的节点的内容触发不了它");
        let mut w3 = w.clone();
        w3[0].stop_recurse = true;
        assert_eq!(run(&w3, &["来了一条龙"], 1, &none, &opts).0, [1], "它的内容不去触发别的");
    }

    #[test]
    fn scan_depth_and_budget() {
        let none = BTreeMap::new();
        let opts = WorldOptions { scan_depth: 1, recursive: false, ..WorldOptions::default() };
        let w = [entry(1, "龙", "x"), WorldEntry { scan_depth: Some(2), ..entry(2, "龙", "y") }];
        assert_eq!(run(&w, &["新的一句", "以前说过龙"], 2, &none, &opts).0, [2], "默认只看最近一条，节点自己可以看得更远");
        let w = [entry(1, "龙", "一二三四五六七八九十"), entry(2, "龙", "一二三四五六七八九十"), entry(3, "龙", "短")];
        let tight = WorldOptions { budget: 15, ..opts.clone() };
        assert_eq!(run(&w, &["龙"], 1, &none, &tight).0, [1], "放不下的连同后面的都不注入");
        let mut w2 = w.clone();
        w2[1].ignore_budget = true;
        assert_eq!(run(&w2, &["龙"], 1, &none, &tight).0, [1, 2, 3], "不占预算的照样注入，剩下的预算还够第三个");
    }

    #[test]
    fn groups_keep_one() {
        let none = BTreeMap::new();
        let opts = WorldOptions { recursive: false, ..WorldOptions::default() };
        let g = |id, weight: Option<u32>| WorldEntry { group: "天气".into(), group_weight: weight, ..entry(id, "天", "x") };
        let w = [g(1, None), g(2, None), entry(3, "天", "y")];
        let (ids, _) = run(&w, &["天气不错"], 1, &none, &opts);
        assert_eq!(ids.len(), 2, "一组里只留一个，不在组里的照常：{ids:?}");
        assert!(ids.contains(&3));
        let mut w2 = w.clone();
        w2[1].group_override = true;
        assert_eq!(run(&w2, &["天气不错"], 1, &none, &opts).0, [2, 3], "group_override 的优先");
        let w3 = [g(1, Some(0)), g(2, Some(10))];
        assert_eq!(run(&w3, &["天气不错"], 1, &none, &opts).0, [2], "权重 0 的挑不到");
    }

    #[test]
    fn sticky_cooldown_delay() {
        let opts = WorldOptions { recursive: false, ..WorldOptions::default() };
        let none = BTreeMap::new();
        let sticky = [WorldEntry { sticky: 2, ..entry(1, "龙", "x") }];
        assert_eq!(run(&sticky, &["龙"], 5, &none, &opts), (vec![1], vec![1]), "带定时效果的新触发要记下");
        let at5: BTreeMap<u64, u32> = [(1, 5)].into();
        assert_eq!(run(&sticky, &["别的"], 6, &at5, &opts), (vec![1], vec![]), "粘滞：不提也注入，不重新记");
        assert!(run(&sticky, &["别的"], 7, &at5, &opts).0.is_empty(), "粘滞两条后结束");
        assert_eq!(run(&sticky, &["别的"], 5, &at5, &opts).0, Vec::<u64>::new(), "重新生成同一个位置：不算上次");
        let cool = [WorldEntry { cooldown: 3, ..entry(1, "龙", "x") }];
        assert!(run(&cool, &["龙"], 6, &at5, &opts).0.is_empty(), "冷却中");
        assert_eq!(run(&cool, &["龙"], 8, &at5, &opts).0, [1]);
        let both = [WorldEntry { sticky: 1, cooldown: 2, ..entry(1, "龙", "x") }];
        assert!(run(&both, &["龙"], 7, &at5, &opts).0.is_empty(), "冷却从粘滞结束后数");
        assert_eq!(run(&both, &["龙"], 8, &at5, &opts).0, [1]);
        let late = [WorldEntry { delay: 4, ..entry(1, "龙", "x") }];
        assert!(run(&late, &["龙"], 3, &none, &opts).0.is_empty() && run(&late, &["龙"], 4, &none, &opts).0 == [1]);
        assert!(run(&[entry(2, "龙", "x")], &["龙"], 1, &none, &opts).1.is_empty(), "没有定时效果的不用记");
    }
}
