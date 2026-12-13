//! 槽：跨帧留着的每个节点的东西（排好的位置、量过的尺寸、整形好的字、动画）。一行换了位置、换了内容，槽不换

use std::rc::Rc;

use crate::*;
use smallvec::SmallVec;

use crate::motion::Live;
use crate::rise::{Gauge, Layout};
use crate::solve::{CacheKey, Inputs, Plan};
use crate::text::{GlyphRun, Laid, Shaped};

/// 累计的样子：挪开多少（逻辑像素）、多不透明、多糊
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Acc {
    pub d: [f32; 2],
    pub opacity: f32,
    pub blur: f32,
}

impl Acc {
    pub const STILL: Self = Self { d: [0.0; 2], opacity: 1.0, blur: 0.0 };

    /// 里面的 b 接在外面的后面
    pub fn then(&self, b: &Self) -> Self {
        Self { d: [self.d[0] + b.d[0], self.d[1] + b.d[1]], opacity: self.opacity * b.opacity, blur: self.blur.max(b.blur) }
    }
}

/// 一个节点在裁切表里占着的记录（0 没有）：带着里面一起动的组、滚动的内容那一组、裁切区、染色
#[derive(Clone, Copy, Default)]
pub(crate) struct Recs {
    pub group: u32,
    pub inner: u32,
    pub cut: u32,
    pub tint: u32,
}

/// 一段逐字入场的字跨帧留着的
#[derive(Default)]
pub(crate) struct ProseMem {
    /// 量的、排的是哪些字
    pub hash: u64,
    pub gauge: Gauge,
    /// 都落定了：当普通的字画
    pub rest: Option<Rested>,
    /// 上次排的宽度，以及查询可见性时的滚动版本和实际上下缘
    pub width: f32,
    pub moves: Option<u64>,
    pub edges: (Px, Px),
}

pub(crate) struct Rested {
    pub layout: Rc<Layout>,
    pub laid: Rc<Laid>,
}

#[derive(Default)]
pub(crate) struct Slots {
    /// 相对父节点的位置与大小，其中相对定位的平移
    pub rel: Vec<Rect<f32>>,
    pub shift: Vec<Point<f32>>,
    /// 静止位置（对齐到像素之前），祖先与自己累计的相对定位平移
    pub rest: Vec<Point<f64>>,
    pub moved: Vec<Point<f64>>,
    /// 摆好的位置与大小（对齐到像素，不含相对定位的平移）
    pub out: Vec<Rect<f32>>,
    /// 排过、还没摆
    pub touched: Vec<bool>,
    pub placed: Vec<bool>,
    pub plan: Vec<Plan>,
    pub perf: Vec<Option<(Inputs, Size<f32>)>>,
    pub cache: Vec<SmallVec<[(CacheKey, Size<f32>); 6]>>,
    /// 伸缩途中定下的高度（NaN 没有）
    pub height: Vec<f32>,
    /// 图元在哪一段
    pub span: Vec<(u32, u32)>,
    /// 图元要重发
    pub stale: Vec<bool>,
    pub text_clipped: Vec<bool>,
    pub shaped: Vec<Option<(u64, Rc<Shaped>)>>,
    pub run: Vec<Option<Rc<GlyphRun>>>,
    pub prose: Vec<Option<Box<ProseMem>>>,
    /// 自己的外观占着外观表里的哪几条
    pub own: Vec<(u32, u32)>,
    pub scroll: Vec<[f32; 2]>,
    pub live: Vec<Option<Box<Live>>>,
    pub recs: Vec<Recs>,
    /// 节点指着的组、裁切区（见 Engine::tie）
    pub tied: Vec<[u32; 2]>,
    /// 外面的组、裁切区
    pub over: Vec<[u32; 2]>,
    /// 自己的动（外面的不算）
    pub mine: Vec<Acc>,
    /// 这一帧要重算节点
    pub due: Vec<bool>,
    /// 是否已在 Engine::live 中。释放后槽号可能仍在队列里，复用时保留标记。
    pub queued: Vec<bool>,
    pub local_cut: Vec<bool>,
    pub id: Vec<u64>,
    pub free: Vec<u32>,
}

impl Slots {
    pub fn len(&self) -> usize {
        self.rel.len()
    }

    pub fn alloc(&mut self, id: u64) -> u32 {
        // 第 0 个不用：节点表的第 0 个是整层的表头
        if self.rel.is_empty() {
            self.grow();
        }
        let i = self.free.pop().unwrap_or_else(|| self.grow()) as usize;
        self.rel[i] = Rect::default();
        self.shift[i] = Point::default();
        self.rest[i] = Point::default();
        self.moved[i] = Point::default();
        self.out[i] = Rect::default();
        self.touched[i] = true;
        self.placed[i] = false;
        self.plan[i] = Plan::default();
        self.perf[i] = None;
        self.cache[i].clear();
        self.height[i] = f32::NAN;
        self.span[i] = (0, 0);
        self.stale[i] = true;
        self.text_clipped[i] = false;
        self.shaped[i] = None;
        self.run[i] = None;
        self.prose[i] = None;
        self.scroll[i] = [0.0; 2];
        self.live[i] = None;
        self.recs[i] = Recs::default();
        self.tied[i] = [u32::MAX; 2];
        self.over[i] = [u32::MAX; 2];
        self.mine[i] = Acc::STILL;
        self.id[i] = id;
        i as u32
    }

    fn grow(&mut self) -> u32 {
        self.rel.push(Rect::default());
        self.shift.push(Point::default());
        self.rest.push(Point::default());
        self.moved.push(Point::default());
        self.out.push(Rect::default());
        self.touched.push(true);
        self.placed.push(false);
        self.plan.push(Plan::default());
        self.perf.push(None);
        self.cache.push(SmallVec::new());
        self.height.push(f32::NAN);
        self.span.push((0, 0));
        self.stale.push(true);
        self.text_clipped.push(false);
        self.shaped.push(None);
        self.run.push(None);
        self.prose.push(None);
        self.own.push((0, 0));
        self.scroll.push([0.0; 2]);
        self.live.push(None);
        self.recs.push(Recs::default());
        self.tied.push([u32::MAX; 2]);
        self.over.push([u32::MAX; 2]);
        self.mine.push(Acc::STILL);
        self.due.push(false);
        self.queued.push(false);
        self.local_cut.push(false);
        self.id.push(0);
        self.rel.len() as u32 - 1
    }

    /// 排版要从头来：这个节点量过的都不作数
    pub fn forget_layout(&mut self, i: usize) {
        self.perf[i] = None;
        self.cache[i].clear();
        self.shift[i] = Point::default();
    }
}
