//! 整形结果的缓存：按（文本，字号，各段字体）一张表。有人拿着的不丢，没人拿着的按占用从最久没用的丢起；长段落分段整形，流式输出时接着上一个版本排。

use std::borrow::Cow;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};

use smallvec::SmallVec;

use crate::Str;

use super::*;

/// 文本内容的哈希：种子每个进程随机，模型的回复构造不出专门碰撞的文本
pub(super) fn line_hash(text: &str, font_size: u32, runs: &[(usize, FontId)]) -> u64 {
    static STATE: OnceLock<foldhash::fast::RandomState> = OnceLock::new();
    let mut h = STATE.get_or_init(Default::default).build_hasher();
    text.hash(&mut h);
    font_size.hash(&mut h);
    runs.hash(&mut h);
    h.finish()
}

/// 比这长（字节）的段落分段整形，见 State::shape_segmented
pub(super) const SEGMENT_MIN: usize = 256;
/// 分段整形时每段的大致长度（字节）
pub(super) const SEGMENT_TARGET: usize = 96;

/// 含从右到左的文字（或强制从右到左的控制符）：双向重排要看整段，不能分段整形
pub(super) fn has_rtl(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c, '\u{0590}'..='\u{08FF}' | '\u{200F}' | '\u{202B}' | '\u{202E}' | '\u{2067}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}' | '\u{10800}'..='\u{10FFF}' | '\u{1E800}'..='\u{1EFFF}')
    })
}

/// 段落分隔符（双向算法的 B 类）换成等长的空格，保持字节位置不变：一段文字在这里就是一个段落。
/// cosmic-text 遇到方向不同的几个段落会断言失败（发布版直接退出），而模型的回复里什么字符都可能有。
/// 等长替换的代价：U+0085、U+2029 是多字节字符，换成几个单字节空格后字形的下标会落在原文一个字符的中间，
/// 拿字形下标切原文之前要先 floor_char_boundary
pub(super) fn single_paragraph(s: &str) -> Cow<'_, str> {
    let sep = |c: char| matches!(c, '\n' | '\r' | '\u{1C}'..='\u{1E}' | '\u{85}' | '\u{2029}');
    if !s.contains(sep) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if sep(c) {
            out.extend(std::iter::repeat_n(' ', c.len_utf8()));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// 一行整形结果和它的键
pub(super) struct Entry {
    pub(super) text: Str,
    pub(super) font_size: u32,
    pub(super) runs: SmallVec<[(usize, FontId); 4]>,
    pub(super) hash: u64,
    pub(super) shape: Arc<LineShape>,
    /// 最近一次用到时的钟点（见 LineCache::clock）
    pub(super) used: u64,
    /// LineShape::cache_cost，放进来时算好
    pub(super) cost: usize,
    /// 分段整形的整段：第一段的键（见 LineCache::lineage）
    pub(super) first: Option<u64>,
}

impl Entry {
    fn is(&self, hash: u64, text: &str, font_size: u32, runs: &[(usize, FontId)]) -> bool {
        self.hash == hash && self.font_size == font_size && *self.runs == *runs && self.text.as_str() == text
    }

    /// 缓存外面还有人拿着（排好的字、节点里的折行结果）：丢了也省不下内存，下次用时还得重新整形
    pub(super) fn held(&self) -> bool {
        Arc::strong_count(&self.shape) > 1
    }
}

/// 整形缓存。还有人拿着的行不丢；没人拿着的占用超过 LINE_KEEP_COST 时，从最久没用到的丢起。
/// 不按帧算：表各自重画、几个窗口共用一个 Typesetter，帧都对不上“还用不用”，引用计数才是准的
#[derive(Default)]
pub(super) struct LineCache {
    pub(super) table: hashbrown::HashTable<Entry>,
    /// 各条的占用之和
    pub(super) cost: usize,
    /// 总占用到这么多时扫一遍（见 LineCache::sweep）
    pub(super) next_sweep: usize,
    /// 每查到或放进一条走一下：最近用到的先后
    pub(super) clock: u64,
    /// 分段整形的整段按第一段的键记最新那个版本的哈希：流式输出时段落每来一段就多一个版本，切点只看前文、第一段不变
    pub(super) lineage: crate::fast_hash::FastMap<u64, u64>,
    /// 一共整形过多少字节（测试看接着上一个版本排时整形了多少）
    #[cfg(test)]
    pub(super) shaped_bytes: usize,
}

impl LineCache {
    /// 查到了连同存着的那份文字一起交出去：调用方不必为这段文字另外分配
    pub(super) fn get(&mut self, hash: u64, text: &str, font_size: u32, runs: &[(usize, FontId)]) -> Option<(Str, Arc<LineShape>)> {
        self.clock += 1;
        let e = self.table.find_mut(hash, |e| e.is(hash, text, font_size, runs))?;
        e.used = self.clock;
        Some((e.text.clone(), e.shape.clone()))
    }

    /// 同一段落最新的那个版本（分段整形时接着它排，见 State::shape_segmented）
    pub(super) fn version(&self, first: u64) -> Option<&Entry> {
        let &hash = self.lineage.get(&first)?;
        self.table.find(hash, |e| e.hash == hash && e.first == Some(first))
    }

    /// 放进一条（调用方已经查过没有）。分段整形的整段：同一段落先前的版本是它的前缀的话已经过时了，拿掉。
    /// 不拿掉的话旧版本要等节点放手才算没人拿着，那时它们比抽屉里的行用得近，一条长回复就能把抽屉的行挤掉。
    /// 前缀才算：开头碰巧相同、同时在画的两段不会互相挤
    pub(super) fn insert(&mut self, e: Entry) {
        if let Some(first) = e.first
            && let Some(old) = self.lineage.insert(first, e.hash)
            && let Ok(o) = self.table.find_entry(old, |o| o.hash == old && o.first == Some(first))
            && e.text.as_str().starts_with(o.get().text.as_str())
        {
            let (o, _) = o.remove();
            self.cost -= o.cost;
        }
        self.clock += 1;
        self.cost += e.cost;
        let e = Entry { used: self.clock, ..e };
        self.table.insert_unique(e.hash, e, |e| e.hash);
        if self.cost > self.next_sweep {
            self.sweep();
        }
    }

    /// 没人拿着的占用超过 LINE_KEEP_COST 时，从最久没用到的丢起，丢到上限的四分之三。
    /// 下次要等再放进至少四分之一个上限才扫：只看引用计数没法知道哪条刚没人拿，只能扫，扫的次数按放进来的量摊
    pub(super) fn sweep(&mut self) {
        let mut held = 0usize;
        let mut idle: Vec<(u64, usize)> = Vec::new();
        for e in &self.table {
            if e.held() {
                held += e.cost;
            } else {
                idle.push((e.used, e.cost));
            }
        }
        let idle_cost: usize = idle.iter().map(|x| x.1).sum();
        if idle_cost > LINE_KEEP_COST {
            idle.sort_unstable_by_key(|x| std::cmp::Reverse(x.0));
            let mut kept = 0usize;
            // 钟点各不相同：比 cutoff 早的（含）都丢
            let cutoff = idle.iter().find(|x| {
                kept += x.1;
                kept > LINE_KEEP_COST / 4 * 3
            });
            if let Some(&(cutoff, _)) = cutoff {
                self.table.retain(|e| e.held() || e.used > cutoff);
                self.cost = self.table.iter().map(|e| e.cost).sum();
                let table = &self.table;
                self.lineage.retain(|_, &mut h| table.find(h, |e| e.hash == h).is_some());
            }
        }
        self.next_sweep = (held + LINE_KEEP_COST).max(self.cost + LINE_KEEP_COST / 4);
    }
}

/// 没人拿着的行的占用上限（约 12 MB，够放几十万字）
pub(super) const LINE_KEEP_COST: usize = 1 << 19;
