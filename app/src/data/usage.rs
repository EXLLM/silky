//! 用量账本：每个对话、每个模型、每天用了多少 token。接口报了用量的照记，没报的按字数估（记作估算）。
//! 账本是进程里的一份（界面线程、后台任务都会记），写进数据目录下的 `usage.json`，由自己的写盘线程落盘。
//! 价格（每百万 token 多少钱）在设置里，花了多少钱是显示时按账本现算的，改了价格以前的也跟着变

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{mpsc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use stream_pipe::dialect::Tokens;

use super::store::{now_ms, write_atomic, ModelPrice};

/// 一个对话、一个模型、一天的用量
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct UsageRow {
    /// 对话 id；0 为不属于哪个对话的后台请求（总结、识别附件、裁判、子代理……）
    pub(crate) conv: u64,
    pub(crate) model: String,
    /// 自 1970-01-01 起的第几天（UTC）
    pub(crate) day: u32,
    pub(crate) requests: u32,
    /// 输入（含命中缓存的）、输出（含思考）、输入里命中缓存的
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) cached: u64,
    /// 其中接口没报用量、按字数估的请求数
    pub(crate) guessed: u32,
}

impl UsageRow {
    /// 按价格算花了多少钱；没设这个模型的价格时为 None
    pub(crate) fn cost(&self, prices: &[ModelPrice]) -> Option<f64> {
        let p = price_of(prices, &self.model)?;
        let fresh = self.input.saturating_sub(self.cached) as f64;
        let cached_price = if p.cached > 0.0 { p.cached } else { p.input };
        Some((fresh * p.input + self.cached as f64 * cached_price + self.output as f64 * p.output) / 1e6)
    }

    fn add(&mut self, o: &UsageRow) {
        self.requests += o.requests;
        self.input += o.input;
        self.output += o.output;
        self.cached += o.cached;
        self.guessed += o.guessed;
    }
}

/// 这个模型的价格：先找名字完全一样的，再找名字以它开头的（填 deepseek 管所有 deepseek-…）
pub(crate) fn price_of<'a>(prices: &'a [ModelPrice], model: &str) -> Option<&'a ModelPrice> {
    let m = model.trim();
    prices.iter().find(|p| p.model.trim().eq_ignore_ascii_case(m)).or_else(|| {
        prices.iter().filter(|p| !p.model.trim().is_empty() && m.to_ascii_lowercase().starts_with(&p.model.trim().to_ascii_lowercase())).max_by_key(|p| p.model.trim().len())
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Book {
    pub(crate) rows: Vec<UsageRow>,
}

/// 合计的一行：按什么分（对话 id 或模型名）与合起来的用量
pub(crate) struct Sum<K> {
    pub(crate) key: K,
    pub(crate) total: UsageRow,
    /// 有没设价格的模型时，花的钱只算了设了价格的那部分
    pub(crate) cost: f64,
    pub(crate) priced_all: bool,
}

impl Book {
    fn record(&mut self, row: UsageRow) {
        match self.rows.iter_mut().find(|r| r.conv == row.conv && r.model == row.model && r.day == row.day) {
            Some(r) => r.add(&row),
            None => self.rows.push(row),
        }
    }

    /// 从 since 那天起（含）按 key 合计，用量多的在前
    pub(crate) fn sums<K: Eq + std::hash::Hash + Clone>(&self, since: u32, prices: &[ModelPrice], key: impl Fn(&UsageRow) -> K) -> Vec<Sum<K>> {
        let mut by: HashMap<K, Sum<K>> = HashMap::new();
        for r in self.rows.iter().filter(|r| r.day >= since) {
            let k = key(r);
            let s = by.entry(k.clone()).or_insert_with(|| Sum { key: k, total: UsageRow::default(), cost: 0.0, priced_all: true });
            s.total.add(r);
            match r.cost(prices) {
                Some(c) => s.cost += c,
                None => s.priced_all = false,
            }
        }
        let mut v: Vec<Sum<K>> = by.into_values().collect();
        v.sort_by(|a, b| (b.total.input + b.total.output).cmp(&(a.total.input + a.total.output)));
        v
    }

    /// 从 since 那天起的总计
    pub(crate) fn total(&self, since: u32, prices: &[ModelPrice]) -> Sum<()> {
        self.sums(since, prices, |_| ()).pop().unwrap_or(Sum { key: (), total: UsageRow::default(), cost: 0.0, priced_all: true })
    }
}

/// 今天是自 1970-01-01 起的第几天（UTC）
pub(crate) fn today() -> u32 {
    (now_ms() / 86_400_000) as u32
}

/// 按字数估 token：汉字、假名等宽字符大约一字一个，其余（英文、数字、空白、标点）大约四个字符一个
pub(crate) fn guess_tokens(text: &str) -> u64 {
    let (mut wide, mut narrow) = (0u64, 0u64);
    for c in text.chars() {
        if (c as u32) >= 0x2E80 { wide += 1 } else { narrow += 1 }
    }
    wide + narrow.div_ceil(4)
}

enum LedgerJob {
    Save(Book),
    Flush(mpsc::Sender<bool>),
}

struct Ledger {
    book: Book,
    tx: Option<mpsc::Sender<LedgerJob>>,
}

/// 测试不碰真实的数据目录
fn ledger_path() -> Option<PathBuf> {
    if cfg!(test) { None } else { super::store::usage_path() }
}

static LEDGER: LazyLock<Mutex<Ledger>> = LazyLock::new(|| {
    let path = ledger_path();
    let book = path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    // 写盘线程：排队中的旧快照直接跳过，只写最新的一份
    let tx = path.clone().and_then(|p| {
        let (tx, rx) = mpsc::channel::<LedgerJob>();
        std::thread::Builder::new()
            .name("silky_usage".into())
            .spawn(move || {
                let mut queue = std::collections::VecDeque::new();
                let mut saved = true;
                while let Ok(first) = rx.recv() {
                    queue.push_back(first);
                    while let Some(job) = queue.pop_front() {
                        queue.extend(rx.try_iter());
                        match job {
                            LedgerJob::Save(mut book) => {
                                while matches!(queue.front(), Some(LedgerJob::Save(_))) {
                                    if let Some(LedgerJob::Save(next)) = queue.pop_front() {
                                        book = next;
                    }
                                }
                                match serde_json::to_vec(&book).map_err(std::io::Error::other).and_then(|bytes| write_atomic(&p, &bytes)) {
                                    Ok(()) => saved = true,
                                    Err(e) => {
                                        saved = false;
                                        eprintln!("[usage] {}: {e}", p.display());
                                    }
                                }
                            }
                            LedgerJob::Flush(done) => {
                                let _ = done.send(saved);
                            }
                        }
                    }
                }
            })
            .ok()?;
        Some(tx)
    });
    Mutex::new(Ledger { book, tx })
});

fn with<R>(f: impl FnOnce(&mut Ledger) -> R) -> R {
    let mut l = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut l)
}

fn persist(l: &Ledger) {
    if let Some(tx) = &l.tx {
        let _ = tx.send(LedgerJob::Save(l.book.clone()));
    }
}

/// 等待之前排队的账本写盘，供备份与还原使用。
pub(crate) fn flush(timeout: std::time::Duration) -> bool {
    with(|l| {
        let Some(tx) = &l.tx else {
            return ledger_path().is_none();
        };
        let (done, rx) = mpsc::channel();
        tx.send(LedgerJob::Flush(done)).is_ok() && rx.recv_timeout(timeout).unwrap_or(false)
    })
}

/// 记一次请求。tokens 为 None 时按 guess（输入、输出的字数估出来的 token）记，算作估算
pub(crate) fn record(conv: u64, model: &str, tokens: Option<Tokens>, guess: (u64, u64)) {
    let model = model.trim();
    if model.is_empty() {
        return;
    }
    let (t, guessed) = match tokens {
        Some(t) => (t, 0),
        None => (Tokens { input: guess.0, output: guess.1, cached: 0 }, 1),
    };
    let row = UsageRow { conv, model: model.to_owned(), day: today(), requests: 1, input: t.input, output: t.output, cached: t.cached.min(t.input), guessed };
    with(|l| {
        l.book.record(row);
        persist(l);
    });
}

/// 账本此刻的样子
pub(crate) fn snapshot() -> Book {
    with(|l| l.book.clone())
}

/// 清空账本
pub(crate) fn clear() {
    with(|l| {
        l.book = Book::default();
        persist(l);
    });
}

/// 换成另一本（从备份还原）
pub(crate) fn replace(book: Book) {
    with(|l| {
        l.book = book;
        persist(l);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price(model: &str, input: f64, output: f64, cached: f64) -> ModelPrice {
        ModelPrice { model: model.into(), input, output, cached }
    }

    #[test]
    fn rows_merge_by_conversation_model_and_day_and_cost_follows_prices() {
        let mut b = Book::default();
        let row = |conv, model: &str, day, input, output, cached| UsageRow { conv, model: model.into(), day, requests: 1, input, output, cached, guessed: 0 };
        b.record(row(1, "deepseek-chat", 10, 1_000_000, 500_000, 400_000));
        b.record(row(1, "deepseek-chat", 10, 1_000_000, 500_000, 0));
        b.record(row(2, "gpt-x", 11, 2_000, 1_000, 0));
        assert_eq!(b.rows.len(), 2);
        let prices = [price("deepseek", 2.0, 8.0, 0.5)];
        // 输入 2M 里 0.4M 命中缓存：1.6×2 + 0.4×0.5 + 1×8
        let ds = &b.sums(0, &prices, |r| r.model.clone())[0];
        assert_eq!(ds.key, "deepseek-chat");
        assert!((ds.cost - 11.4).abs() < 1e-9 && ds.priced_all);
        let all = b.total(0, &prices);
        assert_eq!(all.total.requests, 3);
        assert!(!all.priced_all, "gpt-x 没设价格");
        assert_eq!(b.total(11, &prices).total.requests, 1, "从第 11 天起只有一次");
        // 名字完全一样的优先，其次是最长的前缀
        let ps = [price("gpt", 1.0, 1.0, 0.0), price("gpt-x", 3.0, 3.0, 0.0), price("gpt-x-mini", 9.0, 9.0, 0.0)];
        assert_eq!(price_of(&ps, "gpt-x").map(|p| p.input), Some(3.0));
        assert_eq!(price_of(&ps, "GPT-X-2").map(|p| p.input), Some(3.0));
        assert_eq!(price_of(&ps, "claude"), None);
    }

    #[test]
    fn guesses_count_wide_characters_one_each() {
        assert_eq!(guess_tokens("你好世界"), 4);
        assert_eq!(guess_tokens("hello world!"), 3);
        assert_eq!(guess_tokens(""), 0);
    }
}
