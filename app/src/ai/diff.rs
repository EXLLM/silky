//! 文件改动的逐行对照：本地 agent 写文件、改文件时把前后两版比一遍，记下加了几行、删了几行，
//! 以及改动附近的几段（每段前后带几行没改的）。回复里那一行显示 +加 −删，点开后在右边逐行对照着看（见 view/chat/diff_view.rs）。
//!
//! 记成一段文字随调用记录保存（CallLog::diff），一行一条：
//! - `@ 旧行号 新行号`：一段的开头，后面各行从这两个行号往下数
//! - ` 文字`、`-文字`、`+文字`：没改的、删掉的、加上的一行
//! - `~ N`：后面还有 N 行没记（太长的改动只记前面一截）
//!
//! 逐行比对用 Myers 的贪心算法，先去掉相同的开头、结尾。两版差得太多（编辑距离超过 MAX_D）时不再细比，
//! 中间那一截当成整段删掉、整段加上

use std::ops::Range;

/// 每段改动前后带几行没改的
const CONTEXT: usize = 3;
/// 最多记多少行、多少字节：调用记录随对话保存
const MAX_LINES: usize = 1500;
const MAX_BYTES: usize = 160 * 1024;
/// 一行最多记多少字节：压缩过的单行文件不能一行就把上限占满
const MAX_LINE: usize = 2000;
/// 逐行比对最多走多少步（编辑距离）：要记下每一步的前沿，内存按它的平方长
const MAX_D: usize = 1200;
/// 一对删掉、加上的行，相同的开头与结尾加起来至少占短的那行这么多，才只标出中间改了的那一截；
/// 差得更多的整行都算改了，不再标
const PAIR_KEEP: f32 = 0.3;

/// 一次改动：加了几行、删了几行（全部，不受记录上限影响），与记下来的对照
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FileDiff {
    pub(crate) added: u32,
    pub(crate) removed: u32,
    pub(crate) text: String,
}

/// 对照里的一行是什么
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Same,
    Del,
    Add,
    /// 两段之间跳过的没改的行
    Gap,
    /// 后面还有这么多行没记（text 是行数）
    More,
}

/// 对照里的一行。行号从 1 起，没有的为 0（删掉的行没有新行号，加上的没有旧行号）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Line<'a> {
    pub(crate) kind: Kind,
    pub(crate) old: u32,
    pub(crate) new: u32,
    pub(crate) text: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    /// 两版里各是第几行
    Same(usize, usize),
    Del(usize),
    Add(usize),
}

/// 按行切开：结尾的换行不算多出一个空行，行尾的 \r 去掉
fn split_lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// 两版之间的改动
pub(crate) fn diff(old: &str, new: &str) -> FileDiff {
    let (a, b) = (split_lines(old), split_lines(new));
    let ops = line_ops(&a, &b);
    let added = ops.iter().filter(|o| matches!(o, Op::Add(_))).count() as u32;
    let removed = ops.iter().filter(|o| matches!(o, Op::Del(_))).count() as u32;
    FileDiff { added, removed, text: encode(&ops, &a, &b) }
}

/// 逐行的改动：相同的开头、结尾直接对上，中间交给 Myers
fn line_ops(a: &[&str], b: &[&str]) -> Vec<Op> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (ma, mb) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut ops: Vec<Op> = (0..head).map(|i| Op::Same(i, i)).collect();
    match myers(ma, mb) {
        Some(mid) => ops.extend(mid.into_iter().map(|o| match o {
            Op::Same(i, j) => Op::Same(i + head, j + head),
            Op::Del(i) => Op::Del(i + head),
            Op::Add(j) => Op::Add(j + head),
        })),
        None => {
            ops.extend((0..ma.len()).map(|i| Op::Del(i + head)));
            ops.extend((0..mb.len()).map(|j| Op::Add(j + head)));
        }
    }
    let (ta, tb) = (a.len() - tail, b.len() - tail);
    ops.extend((0..tail).map(|k| Op::Same(ta + k, tb + k)));
    ops
}

/// Myers 的贪心算法：最短的编辑脚本。编辑距离超过 MAX_D 时返回 None
fn myers(a: &[&str], b: &[&str]) -> Option<Vec<Op>> {
    let (n, m) = (a.len() as i32, b.len() as i32);
    if n == 0 || m == 0 {
        return Some((0..a.len()).map(Op::Del).chain((0..b.len()).map(Op::Add)).collect());
    }
    let dmax = ((n + m) as usize).min(MAX_D) as i32;
    let off = dmax + 1;
    let mut v = vec![0i32; (2 * off + 1) as usize];
    // 每一步走完后前沿上 k = -d..=d 的那一截：回溯用
    let mut trace: Vec<Vec<i32>> = Vec::new();
    for d in 0..=dmax {
        for k in (-d..=d).step_by(2) {
            let at = |k: i32| (k + off) as usize;
            let mut x = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) { v[at(k + 1)] } else { v[at(k - 1)] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
                return Some(backtrack(&trace, n, m));
            }
        }
        trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
    }
    None
}

fn backtrack(trace: &[Vec<i32>], n: i32, m: i32) -> Vec<Op> {
    let (mut x, mut y) = (n, m);
    let mut out = Vec::new();
    for d in (1..trace.len() as i32).rev() {
        let prev = &trace[(d - 1) as usize];
        let get = |k: i32| prev[(k + d - 1) as usize];
        let k = x - y;
        let down = k == -d || (k != d && get(k - 1) < get(k + 1));
        let pk = if down { k + 1 } else { k - 1 };
        let px = get(pk);
        let py = px - pk;
        while x > px && y > py {
            x -= 1;
            y -= 1;
            out.push(Op::Same(x as usize, y as usize));
        }
        if down {
            y -= 1;
            out.push(Op::Add(y as usize));
        } else {
            x -= 1;
            out.push(Op::Del(x as usize));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        out.push(Op::Same(x as usize, y as usize));
    }
    out.reverse();
    out
}

/// 改动附近的几段写成文字（格式见开头）
fn encode(ops: &[Op], a: &[&str], b: &[&str]) -> String {
    // 要记的：改了的行，与它前后 CONTEXT 行以内没改的
    let mut keep = vec![false; ops.len()];
    for (i, o) in ops.iter().enumerate() {
        if !matches!(o, Op::Same(..)) {
            let (lo, hi) = (i.saturating_sub(CONTEXT), (i + CONTEXT + 1).min(ops.len()));
            keep[lo..hi].iter_mut().for_each(|k| *k = true);
        }
    }
    let total = keep.iter().filter(|k| **k).count();
    let (mut out, mut lines) = (String::new(), 0usize);
    let (mut ia, mut ib, mut open) = (0usize, 0usize, false);
    for (i, o) in ops.iter().enumerate() {
        if !keep[i] {
            open = false;
        } else {
            if lines >= MAX_LINES || out.len() >= MAX_BYTES {
                out.push_str(&format!("~ {}\n", total - lines));
                break;
            }
            if !open {
                out.push_str(&format!("@ {} {}\n", ia + 1, ib + 1));
                open = true;
            }
            let (mark, text) = match *o {
                Op::Same(i, _) => (' ', a[i]),
                Op::Del(i) => ('-', a[i]),
                Op::Add(j) => ('+', b[j]),
            };
            out.push(mark);
            out.push_str(cut(text, MAX_LINE));
            out.push('\n');
            lines += 1;
        }
        match o {
            Op::Same(..) => (ia, ib) = (ia + 1, ib + 1),
            Op::Del(_) => ia += 1,
            Op::Add(_) => ib += 1,
        }
    }
    out
}

/// 最多 max 字节，截在字符边界上
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 读出记下的对照
pub(crate) fn lines(text: &str) -> Vec<Line<'_>> {
    let (mut out, mut old, mut new) = (Vec::new(), 1u32, 1u32);
    for raw in text.lines() {
        let Some(mark) = raw.chars().next() else { continue;
        };
        let rest = &raw[mark.len_utf8()..];
        match mark {
            '@' => {
                let mut nums = rest.split_whitespace().map(|n| n.parse::<u32>().unwrap_or(1));
                (old, new) = (nums.next().unwrap_or(1), nums.next().unwrap_or(1));
                // 第一段从文件开头起的话前面没有跳过什么
                if !out.is_empty() || old > 1 || new > 1 {
                    out.push(Line { kind: Kind::Gap, old: 0, new: 0, text: "" });
                }
            }
            ' ' => {
                out.push(Line { kind: Kind::Same, old, new, text: rest });
                (old, new) = (old + 1, new + 1);
            }
            '-' => {
                out.push(Line { kind: Kind::Del, old, new: 0, text: rest });
                old += 1;
            }
            '+' => {
                out.push(Line { kind: Kind::Add, old: 0, new, text: rest });
                new += 1;
            }
            '~' => out.push(Line { kind: Kind::More, old: 0, new: 0, text: rest.trim() }),
            _ => {}
        }
    }
    out
}

/// 各行里真正改了的那一截（字节范围）：紧挨着的一串删掉的行与随后一串加上的行一对一配起来，
/// 去掉相同的开头、结尾，剩下的就是改了的。整行都不一样（或差得太多）的不标
pub(crate) fn changed_spans(lines: &[Line]) -> Vec<Option<Range<usize>>> {
    let mut out = vec![None; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind != Kind::Del {
            i += 1;
            continue;
        }
        let dels = i..lines[i..].iter().position(|l| l.kind != Kind::Del).map_or(lines.len(), |n| i + n);
        let adds = dels.end..lines[dels.end..].iter().position(|l| l.kind != Kind::Add).map_or(lines.len(), |n| dels.end + n);
        for (d, a) in dels.clone().zip(adds.clone()) {
            if let Some((x, y)) = changed(lines[d].text, lines[a].text) {
                (out[d], out[a]) = (Some(x), Some(y));
            }
        }
        i = adds.end.max(dels.end);
    }
    out
}

/// 一对行里改了的那一截：(旧行里的, 新行里的)，都落在字符边界上。相同的部分太少时为 None
fn changed(a: &str, b: &str) -> Option<(Range<usize>, Range<usize>)> {
    if a == b {
        return None;
    }
    let head = a.char_indices().zip(b.chars()).take_while(|((_, x), y)| x == y).last().map_or(0, |((i, c), _)| i + c.len_utf8());
    let (ra, rb) = (&a[head..], &b[head..]);
    let tail = ra.chars().rev().zip(rb.chars().rev()).take_while(|(x, y)| x == y).map(|(c, _)| c.len_utf8()).sum::<usize>();
    let (x, y) = (head..a.len() - tail, head..b.len() - tail);
    let short = a.chars().count().min(b.chars().count()).max(1);
    let same = a[..head].chars().count() + a[a.len() - tail..].chars().count();
    (same as f32 / short as f32 >= PAIR_KEEP && a.trim().len() + b.trim().len() > 0).then_some((x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(d: &FileDiff) -> Vec<String> {
        lines(&d.text).iter().map(|l| format!("{:?} {} {} {}", l.kind, l.old, l.new, l.text)).collect()
    }

    #[test]
    fn counts_and_context() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\n";
        let new = "a\nb\nc\nd\nE\nf\ng\nh\ni\nj\n";
        let d = diff(old, new);
        assert_eq!((d.added, d.removed), (2, 1));
        assert_eq!(
            shown(&d),
            ["Gap 0 0 ", "Same 2 2 b", "Same 3 3 c", "Same 4 4 d", "Del 5 0 e", "Add 0 5 E", "Same 6 6 f", "Same 7 7 g", "Same 8 8 h", "Same 9 9 i", "Add 0 10 j"]
        );
    }

    #[test]
    fn new_file_is_all_added() {
        let d = diff("", "x\ny\n");
        assert_eq!((d.added, d.removed), (2, 0));
        assert_eq!(shown(&d), ["Add 0 1 x", "Add 0 2 y"]);
    }

    #[test]
    fn separate_hunks_get_a_gap() {
        let old: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 3\n", "three\n").replace("line 27\n", "twenty-seven\n");
        let l = lines(&diff(&old, &new).text).iter().filter(|l| l.kind == Kind::Gap).count();
        assert_eq!(l, 1, "中间没改的一大段跳过");
    }

    #[test]
    fn myers_finds_the_short_script() {
        let (a, b) = (["a", "b", "c", "a", "b", "b", "a"], ["c", "b", "a", "b", "a", "c"]);
        let ops = myers(&a, &b).unwrap();
        let edits = ops.iter().filter(|o| !matches!(o, Op::Same(..))).count();
        assert_eq!(edits, 5, "经典例子的编辑距离是 5");
        // 按脚本重放能从 a 得到 b
        let rebuilt: Vec<&str> = ops.iter().filter_map(|o| match *o {
            Op::Same(i, _) => Some(a[i]),
            Op::Add(j) => Some(b[j]),
            Op::Del(_) => None,
        }).collect();
        assert_eq!(rebuilt, b);
    }

    #[test]
    fn long_output_is_cut_with_a_count() {
        let new: String = (0..MAX_LINES + 40).map(|i| format!("line {i}\n")).collect();
        let d = diff("", &new);
        assert_eq!(d.added as usize, MAX_LINES + 40);
        let l = lines(&d.text);
        assert_eq!(l.last().map(|l| (l.kind, l.text)), Some((Kind::More, "40")));
    }

    #[test]
    fn changed_part_of_a_pair() {
        let l = lines("@ 1 1\n-let x = 1;\n+let x = 42;\n-完全不同\n+zzzz\n");
        let s = changed_spans(&l);
        assert_eq!(&l[0].text[s[0].clone().unwrap()], "1");
        assert_eq!(&l[1].text[s[1].clone().unwrap()], "42");
        assert_eq!((s[2].clone(), s[3].clone()), (None, None), "整行都不一样的不标");
    }

    #[test]
    fn crlf_and_trailing_newline() {
        let d = diff("a\r\nb\r\n", "a\nb\n");
        assert_eq!((d.added, d.removed), (0, 0));
    }
}
