//! 只改位移与不透明度的动画交给显卡：场景只画一次，之后每帧只按时间求出各层的位置与不透明度，把上一帧的场景再画一遍。
//!
//! 抽屉滑进来、条目错峰入场、主界面让开、遮罩淡入，这些动画里排版、字形、颜色都不变，变的只是整块内容的平移与淡入淡出，
//! 这类动画用按时间求值的闭式（[`Motion`]）推进，
//! 在 [`Sway`] 里绘制：内容按静止位置排版、绘制，实例记下自己属于哪一层；显卡画的时候按层的位移与不透明度摆放。
//! 动画期间沿用没变的绘制产物，每帧只在 CPU 上把各层求一次值（几十层，微秒级），传几百字节给显卡（见 Pane::draw）。
//!
//! 与只在 GPU 上求值的弹簧（顶点着色器里每个顶点按时间求三条弹簧）相比：
//! - 每层每帧只求一次值，不是每个顶点各求一遍，曲线也不限于弹簧：任何按时间的闭式都行（缓动、弹簧、延迟错峰）；
//! - 命中测试与显卡用的是同一份求值结果，不必让 CPU 与着色器的 exp、sin 逐位一致；
//! - 层可以嵌套（抽屉里的条目各自入场），裁切区与上下的软裁切分清是层里的（跟着动）还是层外的（不动）；
//! - 自定义绘制（玻璃、背景虚化）、模糊精灵也跟着层走；字形按亚像素位移时三次插值取样，不按整像素一格格地跳；
//! - 不用另建渲染器、预先登记实例与层的对应：绘制时记录图元所在的层，动画落定后通知所属表再画一次。
//!
//! 值不是时间的闭式、而是外面逐帧推进的（滚动：手指、滚轮随时改目标，新内容随时顶上来），用 [`Motion::live`]：
//! 层的位移每帧从那个值里读，物理由 [`Pane::replay_frames`] 的回调推进，回调发现再往前就要换内容了便返回 false，
//! 当帧重画。滚动因此不必预先写成一整段曲线，拖动、弹簧跟随、惯性、越界回弹都走同一条路
//!
//! 层还带一个染色的通道（[`Motion::ink`]、[`Motion::sweep`]）：层里的字与图标往一种颜色染，程度按时间求，
//! 也可以只染一条随时间扫过去的带（“正在搜索……”上反复扫过的流光）。常见的循环轨道往往只有透明度与旋转、
//! 每帧仍由渲染线程推进；这里循环的动画（[`Motion::looping`]）与别的层一样按时间求值，等待的那几秒、几十秒里窗口只重放

use std::rc::Rc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use smallvec::SmallVec;

use crate::color::{Hsl, Srgba};
use crate::geometry::*;
use crate::Pane;

/// 动画此刻的样子：相对静止位置的平移（逻辑像素）、不透明度，层里的字与图标往 Motion 的颜色染了多少（见 Motion::ink）
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pose {
    pub offset: Point<Px>,
    pub opacity: f32,
    /// 染色的程度（0..1）
    pub ink: f32,
    /// 染色带此刻的中心（逻辑像素，静止时的窗口坐标 x）：只在 Motion::sweep 时用
    pub band: f32,
}

impl Pose {
    pub const REST: Pose = Pose { offset: Point { x: Px(0.0), y: Px(0.0) }, opacity: 1.0, ink: 0.0, band: 0.0 };

    pub fn new(dx: f32, dy: f32, opacity: f32) -> Self {
        Self { offset: Point::new(Px(dx), Px(dy)), opacity, ink: 0.0, band: 0.0 }
    }

    /// 染色的程度 k（0..1）与染色带的中心 band（见 Motion::sweep；整层一起染时不用管它）
    pub fn inked(self, k: f32, band: f32) -> Self {
        Self { ink: k, band, ..self }
    }
}

/// 层里的字与图标往哪种颜色染（见 Motion::ink）。half 为染色带的半宽（逻辑像素），0 为整层一起染
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Ink {
    pub color: Hsl,
    pub half: f32,
}

/// 按时间求值的位移、不透明度与染色。pose 的参数是从登记动画层的那一帧算起的秒数；settle 秒之后不再变（循环的为无穷）
#[derive(Clone)]
pub struct Motion {
    pose: Rc<dyn Fn(f64) -> Pose>,
    settle: f64,
    /// 一个周期（循环的动画）：平移能走到的范围只看一个周期
    period: Option<f64>,
    ink: Option<Ink>,
    /// 值由外面推进的（见 live）：平移能走到的范围
    reach: Option<[f32; 4]>,
}

impl Motion {
    pub fn new(settle: f64, pose: impl Fn(f64) -> Pose + 'static) -> Self {
        Self { pose: Rc::new(pose), settle: settle.max(0.0), period: None, ink: None, reach: None }
    }

    /// 跟着外面的值走的层（滚动的内容）：offset 每帧问一次此刻的平移。moving 为 false 时不占层，按此刻的值在 CPU 上画。
    /// 平移不超出 reach（逻辑像素：最小 x、最小 y、最大 x、最大 y），层里这个范围内露得出来的都画好；
    /// 要超出时由推进它的回调（见 Pane::replay_frames）返回 false 重画，换一个起点。
    /// 层里的字取四个竖直相位合在一张里的块（见 Pane::with_text_phases），动静都与整个重画的逐像素一致
    pub fn live(moving: bool, reach: [f32; 4], offset: impl Fn() -> Point<Px> + 'static) -> Self {
        let settle = if moving { f64::INFINITY } else { 0.0 };
        Self { reach: Some(reach), ..Self::new(settle, move |_| Pose { offset: offset(), ..Pose::REST }) }
    }

    /// 一直循环下去的动画（等待时图标的呼吸、文字上反复扫过的流光），pose 以 period 秒为周期。
    /// 只有它在动时窗口一直重放，直到下一次整帧重画换掉它
    pub fn looping(period: f64, pose: impl Fn(f64) -> Pose + 'static) -> Self {
        Self { period: Some(period.max(1e-3)), ..Self::new(f64::INFINITY, pose) }
    }

    /// 层里的字与图标（单色的字形、路径，含模糊的字）按 Pose::ink 往 color 染，与 Pane::with_ink_band 同一种混合
    pub fn ink(self, color: Hsl) -> Self {
        Self { ink: Some(Ink { color, half: 0.0 }), ..self }
    }

    /// 同 ink，但只染一条带：中心在 Pose::band，半宽 half（逻辑像素），往两边平滑地减到 0。每个字按它的左缘算一个程度
    pub fn sweep(self, color: Hsl, half: f32) -> Self {
        Self { ink: Some(Ink { color, half: half.max(1e-3) }), ..self }
    }

    /// t 秒时的样子：settle 之后就是落定的值
    pub fn pose(&self, t: f64) -> Pose {
        let p = (self.pose)(t.clamp(0.0, self.settle));
        Pose { opacity: p.opacity.clamp(0.0, 1.0), ink: if self.ink.is_some() { p.ink.clamp(0.0, 1.0) } else { 0.0 }, ..p }
    }

    pub fn settle(&self) -> f64 {
        self.settle
    }

    /// 已经走了 age 秒的
    #[must_use]
    pub fn after(&self, age: f64) -> Self {
        if age <= 0.0 {
            return self.clone();
        }
        let pose = self.pose.clone();
        Self { pose: Rc::new(move |t| pose(t + age)), settle: (self.settle - age).max(0.0), ..self.clone() }
    }

    pub(crate) fn ink_of(&self) -> Option<Ink> {
        self.ink
    }

    /// 整段动画里平移能走到的范围（逻辑像素）：最小 x、最小 y、最大 x、最大 y。按 32 个时刻取样，弹簧的过冲夹在两个取样之间时
    /// 差不了多少，再多留一个像素
    pub(crate) fn reach(&self) -> [f32; 4] {
        const SAMPLES: u32 = 32;
        if let Some(r) = self.reach {
            return [r[0] - 1.0, r[1] - 1.0, r[2] + 1.0, r[3] + 1.0];
        }
        let span = self.period.unwrap_or(self.settle);
        let mut r = [0.0_f32, 0.0, 0.0, 0.0];
        for k in 0..=SAMPLES {
            let o = self.pose(span * f64::from(k) / f64::from(SAMPLES)).offset;
            r = [r[0].min(o.x.0), r[1].min(o.y.0), r[2].max(o.x.0), r[3].max(o.y.0)];
        }
        [r[0] - 1.0, r[1] - 1.0, r[2] + 1.0, r[3] + 1.0]
    }
}

/// 在绘制范围内应用的一层位移与不透明度。
pub struct Sway {
    motion: Motion,
    /// 这一层的编号；None 时退回 CPU
    layer: Option<u32>,
}

impl Sway {
    pub fn open(motion: Motion, pane: &mut Pane) -> Self {
        let layer = if motion.settle() > 0.0 { pane.push_motion(motion.clone()) } else { None };
        if layer.is_none() && motion.settle() > 0.0 {
            pane.request_frame();
        }
        Self { motion, layer }
    }

    /// 在 CPU 上挪开了多少（交给显卡的没有）
    pub fn offset(&self) -> Point<Px> {
        if self.layer.is_some() { Point::default() } else { self.motion.pose(0.0).offset }
    }

    pub fn place_in<R>(&self, pane: &mut Pane, f: impl FnOnce(&mut Pane) -> R) -> R {
        let phases = self.motion.reach.is_some();
        match self.layer {
            Some(id) => pane.with_text_phases(phases, |pane| pane.in_motion(id, false, f)),
            None => {
                let p = self.motion.pose(0.0);
                pane.with_text_phases(phases, |pane| pane.with_glyph_shift(p.offset.y, |pane| pane.with_motion_x(p.offset.x, f)))
            }
        }
    }

    pub fn draw_in<R>(&self, pane: &mut Pane, f: impl FnOnce(&mut Pane) -> R) -> R {
        let phases = self.motion.reach.is_some();
        match self.layer {
            Some(id) => pane.with_text_phases(phases, |pane| pane.in_motion(id, true, f)),
            None => {
                let p = self.motion.pose(0.0);
                let ink = self.motion.ink_of();
                pane.with_opacity(p.opacity, |pane| {
                    pane.with_ink_band(ink.map(|i| i.color), p.ink, ink.filter(|i| i.half > 0.0).map(|i| (p.band, i.half)), |pane| {
                        pane.with_text_phases(phases, |pane| pane.with_glyph_shift(p.offset.y, |pane| pane.with_motion_x(p.offset.x, f)))
                    })
                })
            }
        }
    }
}

/// 一帧最多几层（显卡上是一个 uniform 数组，80 字节一层，在 16 KB 的下限以内）。第 0 层是不动的根。
/// 改了要同时改 shaders.wgsl、blur_draw.wgsl 里 Nodes 数组的长度
pub const MAX_NODES: usize = 200;

/// 不裁切时的裁切区（设备像素）
const OPEN: [f32; 4] = [-1e7, -1e7, 1e7, 1e7];

/// 一层此刻的值，原样传给着色器（shaders.wgsl、blur_draw.wgsl 的 Node）：都是设备像素、窗口坐标，已经与外面各层合成
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub(crate) struct NodeGpu {
    /// 平移 x、y，不透明度，染色的程度
    pub pose: [f32; 4],
    /// 进这一层时外面的裁切区：x0, y0, x1, y1
    pub clip: [f32; 4],
    /// 进这一层时外面的软裁切（Scene::edge）
    pub edge: [f32; 4],
    /// 染成的颜色（gamma 编码，不预乘）与它的 alpha
    pub ink: [f32; 4],
    /// 染色带的中心 x、半宽（静止时的窗口坐标）；半宽为 0 时整层一起染
    pub band: [f32; 4],
}

impl NodeGpu {
    pub const ROOT: NodeGpu = NodeGpu { pose: [0.0, 0.0, 1.0, 0.0], clip: OPEN, edge: [0.0; 4], ink: [0.0; 4], band: [0.0; 4] };

    pub fn offset(&self) -> [f32; 2] {
        [self.pose[0], self.pose[1]]
    }

    pub fn opacity(&self) -> f32 {
        self.pose[2]
    }

    /// 层里一块东西（静止时的裁切区、软裁切，都是设备像素）此刻的裁切区与软裁切
    pub fn place(&self, clip: [f32; 4], edge: [f32; 4]) -> ([f32; 4], [f32; 4]) {
        let [dx, dy] = self.offset();
        let moved = [clip[0] + dx, clip[1] + dy, clip[2] + dx, clip[3] + dy];
        (intersect(moved, self.clip), merge_edges(self.edge, shift_edge(edge, dy)))
    }
}

struct Node {
    parent: u32,
    /// 外面套着几层：先求外层的值
    depth: u32,
    motion: Motion,
    /// 从哪一刻算起（画出它的那一帧）
    born: Instant,
    /// 整段动画里平移能走到的范围（见 Motion::reach）
    reach: [f32; 4],
    /// 进这一层时外面的裁切区、软裁切（设备像素，外面那一层的静止坐标）
    clip: [f32; 4],
    edge: [f32; 4],
    /// 哪个片段画的
    owner: u64,
}

impl Node {
    fn age(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.born).as_secs_f64()
    }
}

/// 窗口里的各层（见 Pane::push_motion）。编号在它的片段重画之前不变：留着的实例、命中区域都按编号认它
#[derive(Default)]
pub(crate) struct Nodes {
    /// 下标就是编号；第 0 个是不动的根，不用
    slots: Vec<Option<Node>>,
    /// 各层此刻的值（第 0 层是根），evaluate 时更新
    pub values: Vec<NodeGpu>,
    /// 由外到里的求值顺序
    order: Vec<u32>,
    order_dirty: bool,
    /// 上一次是按哪个时刻、哪个缩放求的值。同一帧里 advance 与 update_scene 各求一次，
    /// 时刻、缩放都没变、也没有新层时结果必然相同：第二遍直接省掉（弹簧多时是每帧实打实的开销）
    last: Option<(Instant, u32)>,
}

impl Nodes {
    fn ensure_root(&mut self) {
        if self.slots.is_empty() {
            self.slots.push(None);
            self.values.push(NodeGpu::ROOT);
        }
    }

    /// 新的一层，编号从 1 起；满了时为 None。prefer 空着就用它（片段重画时同一层沿用原来的编号）。
    /// 先按 0 秒求一次值：画这一帧时就要用（命中测试问悬停）
    #[allow(clippy::too_many_arguments)]
    pub fn push(&mut self, parent: u32, motion: Motion, reach: [f32; 4], clip: [f32; 4], edge: [f32; 4], scale: f32, born: Instant, owner: u64, prefer: Option<u32>) -> Option<u32> {
        self.ensure_root();
        let free = |s: &Self, i: usize| i > 0 && s.slots.get(i).is_some_and(Option::is_none);
        let i = match prefer.map(|p| p as usize).filter(|&p| free(self, p)).or_else(|| (1..self.slots.len()).find(|&i| free(self, i))) {
            Some(i) => i,
            None if self.slots.len() < MAX_NODES => {
                self.slots.push(None);
                self.values.push(NodeGpu::ROOT);
                self.slots.len() - 1
            }
            None => return None,
        };
        let depth = self.slots.get(parent as usize).and_then(Option::as_ref).map_or(1, |p| p.depth + 1);
        let n = Node { parent, depth, motion, born, reach, clip, edge, owner };
        self.values[i] = self.eval(&n, 0.0, scale);
        self.slots[i] = Some(n);
        self.order_dirty = true;
        Some(i as u32)
    }

    pub fn free(&mut self, id: u32) {
        if let Some(s) = self.slots.get_mut(id as usize) {
            *s = None;
            self.values[id as usize] = NodeGpu::ROOT;
            self.order_dirty = true;
        }
    }

    /// 绘制时进这一层：按此刻外面的裁切区、软裁切更新（摆放时还没有软裁切，以绘制时为准）
    pub fn set_entry(&mut self, id: u32, clip: [f32; 4], edge: [f32; 4], scale: f32, now: Instant) {
        let Some(n) = self.slots.get_mut(id as usize).and_then(Option::as_mut) else { return };
        n.clip = clip;
        n.edge = edge;
        let age = n.age(now);
        let v = self.slots[id as usize].as_ref().map(|n| self.eval(n, age, scale));
        self.values[id as usize] = v.unwrap_or(NodeGpu::ROOT);
    }

    /// 还有没落定的层
    pub fn moving(&self, now: Instant) -> bool {
        self.slots.iter().flatten().any(|n| n.age(now) < n.motion.settle())
    }

    /// 还有没落定的、按时间求值的层（跟着外面的值走的不算：整个重画也还在那个位置）
    pub fn timed(&self, now: Instant) -> bool {
        self.slots.iter().flatten().any(|n| n.motion.reach.is_none() && n.age(now) < n.motion.settle())
    }

    /// 跟着外面的值走的层里，比画的时候挪开了一个像素以上的属于哪些片段
    pub fn displaced(&self, scale: f32) -> SmallVec<[u64; 4]> {
        let mut out = SmallVec::new();
        for n in self.slots.iter().flatten().filter(|n| n.motion.reach.is_some()) {
            let o = n.motion.pose(0.0).offset;
            if (o.x.0.abs().max(o.y.0.abs()) * scale >= 1.0) && !out.contains(&n.owner) {
                out.push(n.owner);
            }
        }
        out
    }

    /// 落定了的层属于哪些片段：它们重画一遍，层就不用了。套在还在滚的层里的先不管（落定的姿态与静止的一样），
    /// 等滚动停下或者别的原因重画时一起换掉：一行行入场的列表滚动时，每一行落定都重画一遍的话，大半的帧又都是重画了
    pub fn settled(&self, now: Instant) -> SmallVec<[u64; 4]> {
        let mut out = SmallVec::new();
        for n in self.slots.iter().flatten().filter(|n| n.age(now) >= n.motion.settle() && !self.carried(n)) {
            if !out.contains(&n.owner) {
                out.push(n.owner);
            }
        }
        out
    }

    /// 外面有跟着外面的值走的层（见 Motion::live）
    fn carried(&self, n: &Node) -> bool {
        let mut at = n.parent;
        while let Some(p) = self.slots.get(at as usize).and_then(Option::as_ref) {
            if p.motion.reach.is_some() {
                return true;
            }
            at = p.parent;
        }
        false
    }

    /// 求出各层此刻的值（设备像素），由外到里
    pub fn evaluate(&mut self, now: Instant, scale: f32) {
        self.ensure_root();
        // 同一帧里求两遍（advance 一次、update_scene 一次）：时刻与缩放都没变时，
        // 各层的值是按时刻解出来的，结果必然相同，跳过第二遍
        let stamp = (now, scale.to_bits());
        if !self.order_dirty && self.last == Some(stamp) {
            return;
        }
        self.last = Some(stamp);
        if std::mem::take(&mut self.order_dirty) {
            self.order.clear();
            self.order.extend((1..self.slots.len() as u32).filter(|&i| self.slots[i as usize].is_some()));
            let slots = &self.slots;
            self.order.sort_by_key(|&i| slots[i as usize].as_ref().map_or(0, |n| n.depth));
        }
        for k in 0..self.order.len() {
            let i = self.order[k] as usize;
            if let Some(n) = &self.slots[i] {
                self.values[i] = self.eval(n, n.age(now), scale);
            }
        }
    }

    fn eval(&self, n: &Node, t: f64, scale: f32) -> NodeGpu {
        let outer = self.value(n.parent);
        let p = n.motion.pose(t);
        let [ox, oy] = outer.offset();
        let (clip, edge) = outer.place(n.clip, n.edge);
        // 染色：这一层在染就用这一层的，不然沿用外面的（里外都在染时里面的盖住外面的）
        let (k, ink, band) = match n.motion.ink_of() {
            Some(i) if p.ink > 0.0 => {
                let c: Srgba = i.color.into();
                (p.ink, [c.r, c.g, c.b, c.a], if i.half > 0.0 { [p.band * scale, i.half * scale, 0.0, 0.0] } else { [0.0; 4] })
            }
            _ => (outer.pose[3], outer.ink, outer.band),
        };
        NodeGpu { pose: [ox + p.offset.x.0 * scale, oy + p.offset.y.0 * scale, outer.opacity() * p.opacity, k], clip, edge, ink, band }
    }

    pub fn reach(&self, id: u32) -> [f32; 4] {
        self.slots.get(id as usize).and_then(Option::as_ref).map_or([0.0; 4], |n| n.reach)
    }

    pub fn value(&self, id: u32) -> NodeGpu {
        self.values.get(id as usize).copied().unwrap_or(NodeGpu::ROOT)
    }
}

/// 染色带（中心 c、半宽 half）在 x 处的程度：中心为 1，往两边平滑地减到 0（与 shaders.wgsl 的 inked 一致）
pub(crate) fn band_weight(x: f32, c: f32, half: f32) -> f32 {
    let u = 1.0 - ((x - c).abs() / half.max(1e-3)).min(1.0);
    u * u * (3.0 - 2.0 * u)
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// 软裁切整体上下平移（空着的一侧仍是空的）
fn shift_edge(e: [f32; 4], dy: f32) -> [f32; 4] {
    if dy == 0.0 {
        return e;
    }
    let top = if e[1] > e[0] { [e[0] + dy, e[1] + dy] } else { [e[0], e[1]] };
    let bottom = if e[3] > e[2] { [e[2] + dy, e[3] + dy] } else { [e[2], e[3]] };
    [top[0], top[1], bottom[0], bottom[1]]
}

/// 嵌套的软裁切（[渐显起, 渐显止, 渐隐起, 渐隐止]，区间为空的一侧不渐变）：每一侧取更靠里的那条渐变。
/// 只有一层渐变的一侧照搬；两层都有时两端各取更靠里的位置，任何一层透明的地方仍然透明、两层都不透明的地方仍然不透明
pub fn merge_edges(outer: [f32; 4], inner: [f32; 4]) -> [f32; 4] {
    let (o_top, i_top) = (outer[1] > outer[0], inner[1] > inner[0]);
    let (o_bot, i_bot) = (outer[3] > outer[2], inner[3] > inner[2]);
    let (t0, t1) = match (o_top, i_top) {
        (true, true) => (outer[0].max(inner[0]), outer[1].max(inner[1])),
        (true, false) => (outer[0], outer[1]),
        _ => (inner[0], inner[1]),
    };
    let (b0, b1) = match (o_bot, i_bot) {
        (true, true) => (outer[2].min(inner[2]), outer[3].min(inner[3])),
        (true, false) => (outer[2], outer[3]),
        _ => (inner[2], inner[3]),
    };
    [t0, t1, b0, b1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn slide(dx: f32, dur: f64) -> Motion {
        Motion::new(dur, move |t| Pose::new(dx * (1.0 - (t / dur) as f32), 0.0, (t / dur) as f32))
    }

    #[test]
    fn nested_layers_add_offsets_and_multiply_opacity() {
        let mut n = Nodes::default();
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let a = n.push(0, slide(100.0, 1.0), [0.0; 4], OPEN, [0.0; 4], 2.0, t0, 1, None).unwrap();
        let b = n.push(a, Motion::new(0.0, |_| Pose::new(0.0, 10.0, 0.5)), [0.0; 4], [0.0, 0.0, 50.0, 50.0], [0.0; 4], 2.0, t0, 1, None).unwrap();
        n.evaluate(at(0.5), 2.0);
        let (va, vb) = (n.value(a), n.value(b));
        assert_eq!(va.offset(), [100.0, 0.0], "逻辑像素按缩放换成设备像素");
        assert_eq!(vb.offset(), [100.0, 20.0]);
        assert!((vb.opacity() - 0.25).abs() < 1e-6);
        // 里层进来时外面的裁切区（外层里的静止坐标）跟着外层走
        assert_eq!(vb.clip, [100.0, 0.0, 150.0, 50.0]);
        assert!(n.moving(at(0.99)) && !n.moving(at(1.0)));
    }

    #[test]
    fn a_clip_inside_the_layer_moves_and_the_one_outside_stays() {
        let v = NodeGpu { pose: [30.0, 5.0, 1.0, 0.0], clip: [0.0, 0.0, 100.0, 100.0], edge: [0.0, 20.0, 0.0, 0.0], ..NodeGpu::ROOT };
        let (clip, edge) = v.place([0.0, 0.0, 90.0, 90.0], [0.0, 0.0, 70.0, 80.0]);
        assert_eq!(clip, [30.0, 5.0, 100.0, 95.0], "层里的裁切跟着平移，再被外面的裁掉");
        assert_eq!(edge, [0.0, 20.0, 75.0, 85.0], "外面的上缘渐隐不动，层里的下缘渐隐跟着往下");
    }

    #[test]
    fn poses_stop_at_settle_and_opacity_is_clamped() {
        let m = Motion::new(0.5, |t| Pose::new(t as f32, 0.0, 2.0 - t as f32 * 10.0));
        assert_eq!(m.pose(3.0).offset.x, Px(0.5));
        assert_eq!(m.pose(0.0).opacity, 1.0);
        assert_eq!(m.pose(-1.0).offset.x, Px(0.0));
    }

    #[test]
    fn ink_is_inherited_and_an_inner_ink_wins() {
        let red = Hsl { h: 0.0, s: 1.0, l: 0.5, a: 1.0 };
        let blue = Hsl { h: 0.66, s: 1.0, l: 0.5, a: 1.0 };
        let mut n = Nodes::default();
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let a = n.push(0, Motion::new(1.0, |t| Pose::REST.inked(t as f32, 0.0)).ink(red), [0.0; 4], OPEN, [0.0; 4], 2.0, t0, 1, None).unwrap();
        let b = n.push(a, slide(4.0, 1.0), [0.0; 4], OPEN, [0.0; 4], 2.0, t0, 1, None).unwrap();
        let c = n.push(a, Motion::looping(2.0, |t| Pose::REST.inked(1.0, 10.0 + t as f32)).sweep(blue, 5.0), [0.0; 4], OPEN, [0.0; 4], 2.0, t0, 1, None).unwrap();
        n.evaluate(at(0.5), 2.0);
        assert_eq!(n.value(a).pose[3], 0.5);
        assert_eq!((n.value(b).pose[3], n.value(b).ink), (0.5, n.value(a).ink), "不染色的里层沿用外面的染色");
        let vc = n.value(c);
        assert_eq!(vc.pose[3], 1.0);
        assert_eq!(vc.band, [21.0, 10.0, 0.0, 0.0], "染色带按缩放换成设备像素");
        assert!(vc.ink[2] > 0.9 && vc.ink[0] < 0.1, "里层的颜色盖住外面的");
        assert!(n.moving(at(1e6)), "循环的一直在动");
    }

    #[test]
    fn a_loop_reaches_only_as_far_as_one_period_goes() {
        let m = Motion::looping(1.0, |t| Pose::new((t * std::f64::consts::TAU).sin() as f32 * 3.0, 0.0, 1.0));
        let r = m.reach();
        assert!(r[0] < -3.0 && r[0] > -4.1 && r[2] > 3.0 && r[2] < 4.1, "{r:?}");
        assert_eq!(m.pose(0.25).ink, 0.0, "没有颜色的层不染");
    }

    /// 跟着外面的值走的层：每帧读一次，走不完；静止的不占层
    #[test]
    fn a_live_layer_follows_the_value_it_reads() {
        let y = Rc::new(std::cell::Cell::new(-3.0_f32));
        let read = y.clone();
        let m = Motion::live(true, [0.0, -300.0, 0.0, 40.0], move || Point::new(Px(0.0), Px(read.get())));
        assert_eq!(m.reach(), [-1.0, -301.0, 1.0, 41.0]);
        let mut n = Nodes::default();
        let t0 = Instant::now();
        let a = n.push(0, m, [0.0; 4], OPEN, [0.0; 4], 2.0, t0, 1, None).unwrap();
        assert_eq!(n.value(a).offset(), [0.0, -6.0]);
        y.set(-11.25);
        n.evaluate(t0 + Duration::from_millis(1), 2.0);
        assert_eq!(n.value(a).offset(), [0.0, -22.5], "每帧读此刻的值");
        assert!(n.moving(t0 + Duration::from_secs(3600)));
        let b = n.push(a, slide(4.0, 0.5), [0.0; 4], OPEN, [0.0; 4], 2.0, t0, 2, None).unwrap();
        let c = n.push(0, slide(4.0, 0.5), [0.0; 4], OPEN, [0.0; 4], 2.0, t0, 3, None).unwrap();
        assert_eq!(n.settled(t0 + Duration::from_secs(1))[..], [3], "滚动的层里落定的先不重画");
        n.free(b);
        n.free(c);
        assert_eq!(Motion::live(false, [0.0; 4], Point::default).settle(), 0.0);
    }

    #[test]
    fn layers_beyond_the_uniform_array_are_refused() {
        let mut n = Nodes::default();
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        for _ in 1..MAX_NODES {
            assert!(n.push(0, slide(1.0, 1.0), [0.0; 4], OPEN, [0.0; 4], 1.0, t0, 1, None).is_some());
        }
        assert!(n.push(0, slide(1.0, 1.0), [0.0; 4], OPEN, [0.0; 4], 1.0, t0, 1, None).is_none());
        assert_eq!(n.values.len(), MAX_NODES);
        assert!(!n.moving(at(1.0)));
    }

    /// 片段重画：它的层沿用原来的编号，别的片段记着的编号不受影响；落定时知道是谁的
    #[test]
    fn slots_are_stable_and_know_their_owner() {
        let mut n = Nodes::default();
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let a = n.push(0, slide(1.0, 1.0), [0.0; 4], OPEN, [0.0; 4], 1.0, t0, 7, None).unwrap();
        let b = n.push(a, slide(1.0, 2.0), [0.0; 4], OPEN, [0.0; 4], 1.0, t0, 8, None).unwrap();
        n.free(a);
        assert_eq!(n.push(0, slide(5.0, 1.0), [0.0; 4], OPEN, [0.0; 4], 1.0, at(0.5), 7, Some(a)), Some(a));
        n.evaluate(at(0.5), 1.0);
        assert_eq!(n.value(a).offset(), [5.0, 0.0], "从重画那一刻重新算起");
        assert_eq!(n.value(b).offset(), [5.75, 0.0], "里层跟着外层");
        assert_eq!(n.settled(at(1.6))[..], [7]);
        assert_eq!(n.settled(at(2.0))[..], [7, 8]);
    }
}
