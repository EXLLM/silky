//! 离屏成本测量：统计排版、写表和重写前后的结构差异。

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub(crate) type TableTag = (&'static str, u64);

#[derive(Debug, Default)]
pub struct Writes {
    pub tables: usize,
    pub rows: usize,
    pub solves: usize,
    pub root_prepares: usize,
    pub by_table: BTreeMap<TableTag, Rewrites>,
    /// 这一帧写过、还说不准白不白写的：等帧末比过画面再记
    pending: BTreeMap<TableTag, usize>,
}

#[derive(Debug, Default)]
pub struct Rewrites {
    pub changed: usize,
    pub identical: usize,
    pub unknown: usize,
    /// 说不准的里面，这一帧画出来的跟上一帧逐字节一样的
    pub same_picture: usize,
    pub passes: [usize; 7],
    pub times: [Duration; 7],
}

#[derive(Clone, Copy)]
pub(crate) enum Pass { Prepare, Write, Solve, Place, Paint, Draw, Compose }

pub const PASSES: [&str; 7] = ["准备", "写表", "求解", "摆放", "画表", "自绘", "拼接"];

type Active = (TableTag, Pass, Instant);

thread_local! {
    static WRITES: RefCell<Option<Writes>> = const { RefCell::new(None) };
    static ACTIVE: Cell<Option<Active>> = const { Cell::new(None) };
}

pub fn measure_writes(f: impl FnOnce()) -> Writes {
    struct Restore(Option<Writes>);
    impl Drop for Restore {
        fn drop(&mut self) {
            WRITES.replace(self.0.take());
        }
    }
    let _restore = Restore(WRITES.replace(Some(Writes::default())));
    f();
    WRITES.replace(None).unwrap()
}

pub(crate) struct Timing(Option<Option<Active>>);

impl Drop for Timing {
    fn drop(&mut self) {
        if let Some(outer) = self.0 {
            let now = Instant::now();
            if let Some(active) = ACTIVE.replace(outer.map(|(tag, pass, _)| (tag, pass, now))) {
                elapsed(active, now);
            }
        }
    }
}

fn elapsed((tag, pass, start): Active, now: Instant) {
    WRITES.with_borrow_mut(|w| {
        if let Some(w) = w {
            w.by_table.entry(tag).or_default().times[pass as usize] += now - start;
        }
    });
}

pub(crate) fn span(tag: Option<TableTag>, pass: Pass) -> Timing {
    let (tag, outer) = (tag, ACTIVE.get());
    let Some(tag) = tag.or_else(|| outer.map(|x| x.0)) else { return Timing(None) };
    let enabled = WRITES.with_borrow_mut(|w| {
        if let Some(w) = w {
            w.by_table.entry(tag).or_default().passes[pass as usize] += 1;
            true
        } else {
            false
        }
    });
    if !enabled {
        return Timing(None);
    }
    let now = Instant::now();
    if let Some(outer) = ACTIVE.replace(Some((tag, pass, now))) {
        elapsed(outer, now);
    }
    Timing(Some(outer))
}

pub(crate) fn measuring() -> bool {
    WRITES.with_borrow(|w| w.is_some())
}

/// 帧末：same 是这张表画出来的跟上一帧一样
pub(crate) fn painted(table: TableTag, same: bool) {
    WRITES.with_borrow_mut(|cost| {
        let Some(cost) = cost else { return };
        let Some(n) = cost.pending.remove(&table) else { return };
        if same {
            cost.by_table.entry(table).or_default().same_picture += n;
        }
    });
}

pub(crate) fn root_prepared() {
    WRITES.with_borrow_mut(|w| {
        if let Some(w) = w {
            w.root_prepares += 1;
        }
    });
}

pub(crate) fn solved() {
    WRITES.with_borrow_mut(|w| {
        if let Some(w) = w {
            w.solves += 1;
        }
    });
}

pub(crate) fn wrote<A>(a: &crate::frame::Frame<A>, b: &crate::frame::Frame<A>) {
    WRITES.with_borrow_mut(|cost| {
        let Some(cost) = cost else { return };
        cost.tables += 1;
        cost.rows += a.rows.len();
        let Some((table, _, _)) = ACTIVE.get() else { return };
        let entry = cost.by_table.entry(table).or_default();
        if a.bytes != b.bytes || a.spans != b.spans || a.tref != b.tref || a.sref != b.sref || a.rows.len() != b.rows.len()
            || !a.rows.iter().zip(&b.rows).all(|(a, b)| {
                a.style() == b.style() && a.ty() == b.ty() && {
                    let (mut a, mut b) = (*a, *b);
                    (a.style, a.tstyle, b.style, b.tstyle) = (0, 0, 0, 0);
                    bytemuck::bytes_of(&a) == bytemuck::bytes_of(&b)
                }
            })
        {
            entry.changed += 1;
        } else if opaque(a) || opaque(b) || a.acts.len() != b.acts.len() || !a.acts.iter().zip(&b.acts).all(|(a, b)| {
            !a.captures && !b.captures && a.row == b.row && a.on == b.on && std::ptr::fn_addr_eq(a.call, b.call)
        }) {
            entry.unknown += 1;
            *cost.pending.entry(table).or_default() += 1;
        } else {
            entry.identical += 1;
        }
    });
}

fn opaque<A>(f: &crate::frame::Frame<A>) -> bool {
    !f.edits.is_empty() || !f.leads.is_empty() || f.shadows_used != 0 || !f.reads.is_empty() || !f.lists.is_empty()
        || !f.draws.is_empty() || !f.tables.is_empty() || !f.fits.is_empty() || !f.proses.is_empty() || !f.cues.is_empty()
        || !f.afters.is_empty() || !f.spots.is_empty() || !f.watches.is_empty() || !f.scrollers.is_empty() || !f.entries.is_empty()
        || !f.comes.is_empty() || !f.sweeps.is_empty() || !f.windows.is_empty() || !f.holds.is_empty() || !f.seats.is_empty()
        || f.until != 0.0 || f.again
}
