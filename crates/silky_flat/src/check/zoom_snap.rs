//! 页面缩放途中怎么对齐到设备像素（见 Snap）：同一棵树一份不对齐（精确）、一份按某种办法对齐，逐帧量画出来的边差了精确的多少、
//! 这个差每帧变多少（抖）、有没有倒着走、落定时跳多少、停下后还挪不挪、贴着的边裂不裂缝

use std::cell::Cell;

use crate::style::*;
use crate::ui::Ui;
use crate::*;

use super::stage::{typesetter, Stage};

/// 窗口（设备像素）；缩放的焦点在竖直正中、水平左缘（同聊天页：内容靠左排，宽度随比例变）
const DEV: [f32; 2] = [800.0, 600.0];
const FY: f64 = 300.0;
/// 离焦点最远的点有多远（设备像素）
const REACH: f32 = 800.0;
const DT: f64 = 1.0 / 60.0;

static PAGE: Skin = col().w_full().gap(9.0).pad(13.3);
static SAID: Skin = col().w_full().pad(11.7).fill(Ink(1)).whole().springs(26.0);
static LINE: Skin = row().w_full().h(19.6).fill(Ink(3));
static ASK_ROW: Skin = row().w_full().end();
static ASK: Skin = row().size(173.4, 37.3).fill(Ink(2));

fn page(ui: &mut Ui<()>, grown: Option<u64>) {
    ui.node(&PAGE, 0, |ui| {
        for k in 0..16u64 {
            if k % 2 == 0 {
                ui.node(&ASK_ROW, k, |ui| ui.leaf(&ASK, 0));
            } else {
                let n = 2 + (k * 7) % 3 + u64::from(grown == Some(k));
                ui.node(&SAID, k, |ui| (0..n).for_each(|j| ui.leaf(&LINE, j)));
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Scheme {
    /// 每帧对齐到此刻的比例
    Now,
    /// 现在的做法：缩放途中不对齐，落定那一帧整个对齐
    Off,
    /// 终点的网格，最后一像素里渐入（缩放刚开始那一帧整个放掉）
    LastPx,
    /// 动起来的头一像素里放掉起点的，停下后 0.1 秒渐入终点的
    Settle,
    /// 起点、终点两张网格按缩放走了几成交接；换终点时从此刻的样子接着交接
    Handoff,
    /// LastPx，按边在终点时的位置取整（Snap::ahead）
    LastPxAhead,
    /// Handoff，按边在起点、终点时的位置取整（Snap::ahead）
    HandoffAhead,
    /// HandoffAhead，长度（整块凑整）按 q = p·T/s 交接：各边的设备像素位置随比例成直线，推得准
    HandoffLens,
}

/// 缩放的状态：对数比例上的弹簧
struct Zoom {
    x: f64,
    v: f64,
    goal: f64,
    /// 这一段交接的起点（比例）与那时的对齐
    from: (f32, Snap),
    landed: Option<f64>,
    moving: bool,
}

impl Zoom {
    fn new(s: f32) -> Self {
        Zoom { x: f64::from(s).ln(), v: 0.0, goal: f64::from(s).ln(), from: (s, Snap::grid(s)), landed: Some(f64::NEG_INFINITY), moving: false }
    }

    fn s(&self) -> f32 {
        self.x.exp() as f32
    }

    fn target(&self) -> f32 {
        self.goal.exp() as f32
    }

    fn aim(&mut self, s: f32, drawn: Snap) {
        self.from = (self.s(), drawn);
        self.goal = f64::from(s).ln();
        (self.moving, self.landed) = (true, None);
    }

    /// 走一帧（临界阻尼）
    fn step(&mut self, now: f64) {
        if !self.moving {
            return;
        }
        let w = 18.0;
        for _ in 0..8 {
            let h = DT / 8.0;
            self.v += (-w * w * (self.x - self.goal) - 2.0 * w * self.v) * h;
            self.x += self.v * h;
        }
        if (self.x - self.goal).abs() < 1e-5 && self.v.abs() < 1e-3 {
            (self.x, self.v, self.moving, self.landed) = (self.goal, 0.0, false, Some(now));
        }
    }

    fn plan(&self, k: Scheme, now: f64) -> Snap {
        let (s, t) = (self.s(), self.target());
        let smooth = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        if !self.moving && self.landed.is_some_and(|l| now - l > 0.2) {
            return Snap::grid(s);
        }
        match k {
            Scheme::Now => Snap::grid(s),
            Scheme::Off => if self.moving { Snap::FREE } else { Snap::grid(s) },
            Scheme::LastPx => Snap::mix(&[(smooth(1.0 - (t - s).abs() / s * REACH), t)]),
            Scheme::Settle => match self.landed {
                Some(l) => Snap::mix(&[(smooth(((now - l) / 0.1) as f32), t)]),
                None => {
                    let (s0, from) = self.from;
                    let gone = smooth(1.0 - (s / s0 - 1.0).abs() * REACH);
                    Snap::mix(&from.terms().map(|(w, g)| (w * gone, g)).collect::<Vec<_>>())
                }
            },
            Scheme::LastPxAhead => Zoom::plan(self, Scheme::LastPx, now).ahead(),
            Scheme::HandoffAhead => Zoom::plan(self, Scheme::Handoff, now).ahead(),
            Scheme::HandoffLens => Snap::handoff(self.from.0, self.from.1, s, t),
            Scheme::Handoff => {
                let (s0, from) = self.from;
                let p = if (t - s0).abs() < 1e-6 { 1.0 } else { ((s - s0) / (t - s0)).clamp(0.0, 1.0) };
                let mut terms: Vec<(f32, f32)> = from.terms().map(|(w, g)| (w * (1.0 - p), g)).collect();
                terms.push((p, t));
                Snap::mix(&terms)
            }
        }
    }
}

/// 一次缩放：起点比例、各帧换的终点、多少帧、哪一帧起哪条消息多一行（重新分行的样子）
pub(super) struct Case {
    pub(super) name: &'static str,
    pub(super) from: f32,
    pub(super) aims: &'static [(usize, f32)],
    pub(super) grow: Option<(usize, u64)>,
}

/// 一帧画出来的边：每行 (编号, 设备像素的矩形)
type Shot = Vec<(u64, [f32; 4])>;

fn shoot(st: &mut Stage, now: f64, s: f32, snap: Snap, (rigid, pace): (f64, f64), grown: Option<u64>) -> Shot {
    st.e.set_scale(s, false);
    st.e.set_snap(Some(snap));
    let vp = [DEV[0] / s, DEV[1] / s];
    st.e.tick(now);
    for _ in 0..3 {
        st.e.write(now, false, |ui| page(ui, grown));
        st.e.solve(Size::new(Room::Exact(Px(vp[0])), Room::Exact(Px(vp[1]))));
        // 平移（滚动、钉住焦点）照这张网格整体对齐（同 Scroll::align）
        let moved = snap.edge_at(rigid / f64::from(s), s, pace);
        if !st.e.settle(Point::default(), Point::new(0.0, moved), false) {
            break;
        }
    }
    st.e.paint(&mut st.g);
    st.e.nodes();
    let ids: Vec<u64> = st.e.rows().iter().map(|r| r.id).collect();
    ids.into_iter().filter_map(|id| st.e.seen(id).map(|r| (id, r))).collect()
}

/// 跑一次：(精确的各帧, 按 k 对齐的各帧, 落定在第几帧)
fn film(case: &Case, k: Scheme) -> (Vec<Shot>, Vec<Shot>, usize) {
    let mut exact = Stage::new(typesetter(), case.from, DEV);
    let mut snapped = Stage::new(typesetter(), case.from, DEV);
    let mut z = Zoom::new(case.from);
    // 焦点底下的内容位置（逻辑像素）：起点时平移正好是整设备像素
    let vf = (FY + 137.0) / f64::from(case.from);
    let grown = Cell::new(None);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let mut landed = 0;
    let mut drawn = Snap::grid(case.from);
    // 先静止着跑几帧：头一次量到的高度要再排一遍（见 Engine::settle）
    for f in 0..20 {
        let now = f as f64 * DT;
        let rigid = (FY - vf * f64::from(case.from), -vf);
        shoot(&mut exact, now, case.from, Snap::FREE, rigid, None);
        shoot(&mut snapped, now, case.from, drawn, rigid, None);
    }
    for f in 0..90usize {
        let now = 1.0 + f as f64 * DT;
        for &(at, s) in case.aims {
            if at == f {
                z.aim(s, drawn);
            }
        }
        if let Some((at, k)) = case.grow
            && at == f
        {
            grown.set(Some(k));
        }
        z.step(now);
        if z.landed == Some(now) {
            landed = f;
        }
        let s = z.s();
        drawn = z.plan(k, now);
        let rigid = (FY - vf * f64::from(s), -vf);
        a.push(shoot(&mut exact, now, s, Snap::FREE, rigid, grown.get()));
        b.push(shoot(&mut snapped, now, s, drawn, rigid, grown.get()));
    }
    (a, b, landed)
}

#[derive(Default, Debug)]
pub(super) struct Score {
    /// 与精确的差每帧变多少：最大、99 分位（设备像素）
    pub(super) wobble: f32,
    pub(super) wobble99: f32,
    /// 只看慢的边（精确这一帧挪不到 2 像素）：与精确的差每帧变得最多的。快的边一帧挪十几像素，差一像素看不出来
    pub(super) slow: f32,
    /// 倒着走、精确不动它却动了（超过 0.05 像素）的次数
    pub(super) bad: usize,
    /// 落定起与精确的差每帧变得最多的
    pub(super) land: f32,
    /// 落定后精确已经不动了，它还在挪的最后一帧（相对落定那帧）
    pub(super) tail: i32,
    /// 最后一帧不在整像素上的边
    pub(super) off_grid: usize,
    /// 精确里贴着的两条边画出来裂开的（帧 × 对）
    pub(super) seams: usize,
    /// 相邻两条消息之间的空隙：与精确相比每帧多变了多少（最大）
    pub(super) breath: f32,
}

fn edges(r: [f32; 4]) -> [f32; 4] {
    [r[0], r[1], r[0] + r[2], r[1] + r[3]]
}

pub(super) fn score(case: &Case, k: Scheme) -> Score {
    let (a, b, landed) = film(case, k);
    let mut sc = Score { tail: -1, ..Score::default() };
    let mut steps = Vec::new();
    let find = |shot: &Shot, id: u64| shot.iter().find(|x| x.0 == id).map(|x| edges(x.1));
    for f in 1..a.len() {
        for &(id, r) in &b[f] {
            let (Some(x1), Some(x0), Some(d0)) = (find(&a[f], id), find(&a[f - 1], id), find(&b[f - 1], id)) else { continue };
            let d1 = edges(r);
            for e in 0..4 {
                let (dx, dd) = (x1[e] - x0[e], d1[e] - d0[e]);
                let de = (dd - dx).abs();
                steps.push(de);
                if dx.abs() < 2.0 {
                    sc.slow = sc.slow.max(de);
                }
                if f >= landed {
                    sc.land = sc.land.max(de);
                }
                let back = dx.abs() > 1e-3 && dd * dx < 0.0 && dd.abs() > 0.05;
                let twitch = dx.abs() <= 1e-3 && dd.abs() > 0.05;
                sc.bad += usize::from(back || twitch);
                if f >= landed && dx.abs() <= 1e-3 && dd.abs() > 1e-3 {
                    sc.tail = sc.tail.max((f - landed) as i32);
                }
            }
        }
        // 贴着的边：一行的下缘与另一行的上缘在精确里重合
        let ex: Vec<(u64, [f32; 4])> = a[f].iter().map(|x| (x.0, edges(x.1))).collect();
        for &(i, p) in &ex {
            for &(j, q) in &ex {
                if i != j && (p[3] - q[1]).abs() < 1e-3
                    && let (Some(dp), Some(dq)) = (find(&b[f], i), find(&b[f], j))
                    && (dp[3] - dq[1]).abs() > 1e-3
                {
                    sc.seams += 1;
                }
            }
        }
    }
    steps.sort_by(f32::total_cmp);
    sc.wobble = steps.last().copied().unwrap_or(0.0);
    sc.wobble99 = steps.get(steps.len() * 99 / 100).copied().unwrap_or(0.0);
    // 相邻消息（页面的直接子行，按精确的上缘排）之间的空隙
    let tops = |shot: &Shot, ids: &[u64]| ids.iter().filter_map(|&id| shot.iter().find(|x| x.0 == id).map(|x| edges(x.1))).collect::<Vec<_>>();
    let kids: Vec<u64> = {
        let mut v: Vec<(u64, f32)> = a[0].iter().filter(|x| (x.1[0] - 13.3 * case.from).abs() < 0.5 && x.1[2] > DEV[0] * 0.5).map(|x| (x.0, x.1[1])).collect();
        v.sort_by(|p, q| p.1.total_cmp(&q.1));
        v.into_iter().map(|x| x.0).collect()
    };
    for f in 1..a.len() {
        let (xa, xb, da, db) = (tops(&a[f - 1], &kids), tops(&a[f], &kids), tops(&b[f - 1], &kids), tops(&b[f], &kids));
        if xa.len() != kids.len() || xb.len() != kids.len() || da.len() != kids.len() || db.len() != kids.len() {
            continue;
        }
        for n in 1..kids.len() {
            let gx = (xb[n][1] - xb[n - 1][3]) - (xa[n][1] - xa[n - 1][3]);
            let gd = (db[n][1] - db[n - 1][3]) - (da[n][1] - da[n - 1][3]);
            sc.breath = sc.breath.max((gd - gx).abs());
        }
    }
    let last = &b[b.len() - 1];
    sc.off_grid = last.iter().map(|x| edges(x.1).iter().filter(|v| (*v - v.round()).abs() > 1e-3).count()).sum();
    sc
}

pub(super) const CASES: &[Case] = &[
    Case { name: "放大 1→1.33", from: 1.0, aims: &[(2, 1.33)], grow: None },
    Case { name: "缩小 1.33→1", from: 1.33, aims: &[(2, 1.0)], grow: None },
    Case { name: "1.25 放大到 1.66", from: 1.25, aims: &[(2, 1.6625)], grow: None },
    Case { name: "中途换终点 1→1.2→1.6", from: 1.0, aims: &[(2, 1.2), (9, 1.6)], grow: None },
    Case { name: "放大且有一条多一行", from: 1.0, aims: &[(2, 1.33)], grow: Some((2, 5)) },
];

pub(super) const SCHEMES: [Scheme; 8] = [Scheme::Now, Scheme::Off, Scheme::LastPx, Scheme::Settle, Scheme::Handoff, Scheme::LastPxAhead, Scheme::HandoffAhead, Scheme::HandoffLens];

/// 打出各办法在各种缩放里的分数：cargo test -p silky_flat compare_zoom_snaps -- --ignored --nocapture（ZS_ONLY=办法名 只打一种）
#[test]
#[ignore]
fn compare_zoom_snaps() {
    for case in CASES {
        println!("\n{}", case.name);
        println!("{:<13} {:>6} {:>6} {:>6} {:>5} {:>6} {:>4} {:>4} {:>4} {:>6}", "办法", "抖max", "抖p99", "慢边", "坏步", "落定", "拖尾", "离格", "裂缝", "空隙");
        for k in SCHEMES.into_iter().filter(|k| std::env::var("ZS_ONLY").map_or(true, |o| format!("{k:?}") == o)) {
            let s = score(case, k);
            println!("{:<13} {:>6.3} {:>6.3} {:>6.3} {:>5} {:>6.3} {:>4} {:>4} {:>4} {:>6.3}", format!("{k:?}"), s.wobble, s.wobble99, s.slow, s.bad, s.land, s.tail, s.off_grid, s.seams, s.breath);
        }
    }
}

/// 交接（HandoffLens）：不倒着走、精确不动时不动，落定不跳、落定后不挪，最后在整像素上，贴着的边不裂，
/// 消息之间的空隙与精确的相比每帧变不到 0.7 像素，慢的边每帧变不到 0.75 像素（不对齐的落定那一跳 1～2.4 像素）
#[test]
fn handoff_zooms_without_jumps() {
    for case in CASES.iter().filter(|c| c.grow.is_none()) {
        let s = score(case, Scheme::HandoffLens);
        let n = case.name;
        assert_eq!(s.bad, 0, "{n}：倒着走或该停着时动了 {s:?}");
        assert!(s.land < 0.01 && s.tail <= 0, "{n}：落定时跳了或之后还在挪 {s:?}");
        assert_eq!((s.off_grid, s.seams), (0, 0), "{n}：最后不在整像素上或裂了缝 {s:?}");
        assert!(s.breath < 0.7 && s.slow < 0.75, "{n}：{s:?}");
    }
    let off = score(&CASES[0], Scheme::Off);
    assert!(off.land > 0.9, "现在的做法落定时整个对齐，这个测试测得到那一跳：{off:?}");
}
