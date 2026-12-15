//! 测试的舞台：假的字体测量、gpu 锁、舞台与两棵树的逐位对照。

use std::sync::Arc;

use crate::flat::*;
use crate::*;

use crate::layout_types::*;
use crate::engine::Engine;
use crate::text::Glyphs;
use crate::ui::Ui;
use crate::FastMap;

/// 不栅格化：块的大小由字形编号定
#[derive(Default)]
pub(super) struct Fake {
    pub(super) seen: FastMap<GlyphKey, u32>,
    pub(super) generation: u64,
}

impl Glyphs for Fake {
    fn tile(&mut self, p: &GlyphKey) -> Option<GlyphTile> {
        let n = self.seen.len() as u32;
        let k = *self.seen.entry(*p).or_insert(n);
        let (w, h) = (4 + p.glyph.0 % 9, 6 + p.glyph.0 % 7);
        Some(GlyphTile { x: k % 512 * 16, y: k / 512 * 16, w, h, color: false, left: 0, top: h as i32 })
    }
    fn generation(&self) -> u64 {
        self.generation
    }
}

pub(super) fn typesetter() -> Arc<Typesetter> {
    thread_local! {
        static TS: Arc<Typesetter> = {
            let names = ["Noto Sans", "Inter", "DejaVu Sans", "Cantarell", "Noto Sans CJK SC"];
            Arc::new(Typesetter::new(FontSources { ui_candidates: names.iter().map(|s| (*s).to_owned()).collect(), ..Default::default() }))
        };
    }
    TS.with(Clone::clone)
}

/// 用显卡的测试一个一个来：Vulkan 的加载器在两个线程同时建、放实例时会崩
pub fn gpu() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) struct Stage {
    pub(super) e: Engine<()>,
    pub(super) g: Fake,
    pub(super) vp: [f32; 2],
}

pub(super) const PALETTE: [u32; 4] = [0x202020, 0x888888, 0x2563eb, 0x111111];

impl Stage {
    pub(super) fn new(ts: Arc<Typesetter>, scale: f32, vp: [f32; 2]) -> Self {
        let mut e = Engine::new(ts);
        e.set_palette(&PALETTE.map(|c| hex_rgb(c).into()));
        e.set_scale(scale, false);
        Self { e, g: Fake::default(), vp }
    }

    pub(super) fn show(&mut self, now: f64, instant: bool, mut view: impl FnMut(&mut Ui<()>)) -> u32 {
        self.e.tick(now);
        let mut passes = 0;
        for _ in 0..3 {
            passes += 1;
            self.e.write(now, instant, &mut view);
            self.e.solve(Size::new(Room::Exact(Px(self.vp[0])), Room::Exact(Px(self.vp[1]))));
            if !self.e.settle(Point::default(), Point::default(), instant) {
                break;
            }
        }
        self.e.paint(&mut self.g);
        self.e.nodes();
        passes
    }

    /// 只是时间过去了
    pub(super) fn step(&mut self, now: f64) -> bool {
        let t = self.e.tick(now);
        if t.solve {
            self.e.solve(Size::new(Room::Exact(Px(self.vp[0])), Room::Exact(Px(self.vp[1]))));
            self.e.settle(Point::default(), Point::default(), false);
        }
        self.e.paint(&mut self.g);
        self.e.nodes();
        t.more
    }
}

/// 两份引擎看上去一样吗
pub(super) fn differ(a: &Engine<()>, b: &Engine<()>) -> Option<String> {
    if a.rows().len() != b.rows().len() {
        return Some("行数".into());
    }
    let (la, lb) = (a.layer.borrow(), b.layer.borrow());
    let bits = |r: [f32; 4]| r.map(f32::to_bits);
    for i in 0..a.rows().len() {
        let (x, y) = (a.out(i), b.out(i));
        if bits([x.x, x.y, x.width, x.height]) != bits([y.x, y.y, y.width, y.height]) {
            return Some(format!("第 {i} 行的矩形 {x:?} / {y:?}"));
        }
        let (p, q) = (&la.nodes[a.slot_of(i) as usize], &lb.nodes[b.slot_of(i) as usize]);
        if p.rect != q.rect || la.shift(p) != lb.shift(q) || la.opacity(p) != lb.opacity(q) || la.resolved_clip(p.clip as usize) != lb.resolved_clip(q.clip as usize) {
            return Some(format!("第 {i} 行的节点 {p:?} / {q:?}，裁 {:?} / {:?}，挪 {:?} / {:?}，透 {} / {}", la.resolved_clip(p.clip as usize).rect, lb.resolved_clip(q.clip as usize).rect, la.shift(p), lb.shift(q), la.opacity(p), lb.opacity(q)));
        }
    }
    let row = |e: &Engine<()>| {
        let mut m: FastMap<u32, usize> = FastMap::default();
        for i in 0..e.rows().len() {
            m.insert(e.slot_of(i), i);
        }
        m
    };
    let (ra, rb) = (row(a), row(b));
    if la.insts.len() != lb.insts.len() {
        return Some(format!("图元 {} / {}", la.insts.len(), lb.insts.len()));
    }
    for (k, (p, q)) in la.insts.iter().zip(&lb.insts).enumerate() {
        let same = ra.get(&p.node) == rb.get(&q.node) && ra.contains_key(&p.node) && p.rect == q.rect && p.uv == q.uv && p.style >> 16 == q.style >> 16 && la.paints[p.paint() as usize] == lb.paints[q.paint() as usize];
        if !same {
            return Some(format!("第 {k} 个图元 {p:?} / {q:?}"));
        }
    }
    None
}
