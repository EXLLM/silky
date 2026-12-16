//! 平表界面（crates/silky_flat）交给渲染器的画面：一层图元，加上它们指着的几张表。
//!
//! 图元（32 字节）只有相对节点的位置与外观编号：方块取节点自己的矩形，字形是相对节点左上角的偏移。节点此刻在哪、挪开多少、
//! 多透明、裁在哪、什么颜色都在节点表里，表放在数据贴图上由顶点着色器查（shaders.wgsl 的 vs_flat）。
//! 滚动、动画、悬停、排版挪动因此只改表，图元不动；着色器往下与别的图元走同一条路，画出来的逐像素一致。
//!
//! 会带着里面的一起动的（滚动区域、滑动的页、入场的卡片）各是一「组」：一组一条记录（FlatClip::pose），里面的节点只指着它，
//! 组动的时候里面一个节点都不用改。改过哪几条记在 Dirt 里，渲染器只看、只传这几条，一帧的花费跟着在动的东西走，与整层多大无关。
//!
//! 各张表都是设备像素、窗口坐标（外面动画层里的，是那一层静止时的窗口坐标）

use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

/// 图元的种类（FlatInst::style 的第 16..20 位，与 shaders.wgsl 的 vs_flat 一致）
pub mod flat_kind {
    /// 纯色的底与描边，铺满节点的矩形
    pub const BOX: u32 = 0;
    /// 渐变的底
    pub const GRADIENT: u32 = 1;
    /// 只有描边（渐变的底上另画一圈）
    pub const BORDER: u32 = 2;
    /// 阴影，外观表里是它的偏移、σ、外扩
    pub const SHADOW: u32 = 3;
    /// 单色字形、彩色字形
    pub const MONO: u32 = 4;
    pub const COLOR: u32 = 5;
    /// 路径（图标）
    pub const PATH: u32 = 7;
}

/// 颜色跟着节点的外观走（节点换外观时不必重发字形）
pub const NODE_PAINT: u32 = 0xffff;
/// 四个竖直相位合在一张里的字形，相位在第 21..23 位
pub const PHASED: u32 = 1 << 20;
/// 按别的字号栅格化、缩放着画的字形（缩放途中，见 GlyphZoom::Ladder）：着色器按矩形与块的大小之比重新取样
pub const SCALED: u32 = 1 << 23;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub struct FlatInst {
    /// 字形、路径、节点里的一块底色：相对节点左上角的矩形。0 是铺满节点
    pub rect: [f32; 4],
    /// 贴图里的一块（纹素；图片是归一化到 65535 的）
    pub uv: [u16; 4],
    pub node: u32,
    /// 外观编号（低 16 位）、种类、相位
    pub style: u32,
}

/// 一个节点此刻的样子
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub struct FlatNode {
    /// 静止时的矩形（对齐到像素）
    pub rect: [f32; 4],
    /// 此刻挪开多少
    pub shift: [f32; 2],
    pub opacity: f32,
    /// 外观编号
    pub paint: f32,
    /// 裁切表里的编号：裁在哪，染成什么颜色（0 不染，见 FlatClip::ink），属于哪一组（0 没有，见 FlatClip::pose）
    pub clip: f32,
    pub ink: f32,
    pub group: f32,
    pub pad: f32,
}

/// 一个裁切区：硬裁切（x0, y0, x1, y1）与上下的软裁切（见 Scene::edge）
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub struct FlatClip {
    pub rect: [f32; 4],
    pub edge: [f32; 4],
}

impl FlatClip {
    // 与 vs_flat 一致。局部硬裁切没有渐隐，复用 edge 存标记、组编号和自身偏移。
    // rect 存 x/y/宽/高，平移之后再算右下角并对齐，避免先取整时吞掉小数。
    pub(crate) fn local(rect: [f32; 4], group: u32, offset: [f32; 2]) -> Self {
        Self { rect, edge: [-1e30, group as f32, offset[0], offset[1]] }
    }

    pub(crate) fn resolved(self, clips: &[Self]) -> Self {
        if self.edge[0] != -1e30 {
            return self;
        }
        let Some(g) = clips.get(self.edge[1] as usize).map(|c| c.rect) else { return self };
        let [left, top, w, h] = self.rect;
        let x = left + (g[0] + self.edge[2]);
        let y = top + (g[1] + self.edge[3]);
        let rect = [x, y, x + w, y + h].map(|v| if (v - v.round()).abs() < 1e-3 { v.round() } else { v });
        Self { rect, edge: [0.0; 4] }
    }

    /// 染色也放在这张表里：颜色，染的程度（流光，见 motion.rs 的 sweep），带的中心 x 与半宽（设备像素，半宽为 0 时整个节点一起染）
    pub fn ink(color: [f32; 4], k: f32, center: f32, half: f32) -> Self {
        Self { rect: color, edge: [k, center, half, 0.0] }
    }

    /// 一组此刻的样子也放在这张表里：挪开多少、多透明（外面各层的都算上了）
    pub fn pose([x, y]: [f32; 2], opacity: f32) -> Self {
        Self { rect: [x, y, opacity, 0.0], edge: [0.0; 4] }
    }
}

/// 一种外观。颜色是 gamma 编码、不预乘的
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub struct FlatPaint {
    /// 底色（渐变的起点色，阴影、字的颜色）
    pub fill: [f32; 4],
    /// 渐变的终点色；阴影是偏移 x、y，σ，外扩
    pub fill2: [f32; 4],
    pub stroke: [f32; 4],
    /// 描边宽度：上、右、下、左；阴影的第一个数是挖空元素内部的程度（0..1）
    pub border: [f32; 4],
    /// 圆角：左上、右上、右下、左下
    pub radii: [f32; 4],
    /// 渐变：角度、两个色标的位置
    pub gradient: [f32; 4],
}

/// 一条路径：渲染器在路径贴图里给它找（或画）一块，回填图元的 uv
#[derive(Clone)]
pub struct FlatPath {
    pub edges: Arc<[[f32; 4]]>,
    /// edges 的哈希（见 edges_hash）
    pub hash: u64,
    /// 画在哪（逻辑像素，静止时的窗口坐标）
    pub origin: [f32; 2],
    pub scale: f32,
    /// 画到路径贴图上的区域（设备像素，取整）
    pub bounds: [i32; 4],
    pub inst: u32,
}

/// 路径的边的哈希
pub fn edges_hash(edges: &[[f32; 4]]) -> u64 {
    let mut h = foldhash::fast::FixedState::default().build_hasher();
    h.write(bytemuck::cast_slice(edges));
    h.finish()
}

/// 上次传给显卡之后改过什么
#[derive(Default)]
pub struct Dirt {
    /// 图元重排过、整张表重算过：整个比一遍
    pub(crate) all: bool,
    /// 动过的节点，它的图元在哪一段
    pub(crate) nodes: Vec<(u32, [u32; 2])>,
    /// 整片跟着动的图元，它们裁在哪
    pub(crate) runs: Vec<([u32; 2], u32)>,
    /// 动过的裁切、外观、图元
    pub(crate) clips: Vec<u32>,
    pub(crate) unscoped_clip: bool,
    pub(crate) paints: Vec<[u32; 2]>,
    pub(crate) insts: Vec<[u32; 2]>,
}

impl Dirt {
    pub(crate) fn clear(&mut self) {
        self.all = false;
        self.nodes.clear();
        self.runs.clear();
        self.clips.clear();
        self.unscoped_clip = false;
        self.paints.clear();
        self.insts.clear();
    }
}

/// 第 0 个节点是整层的表头：外面的动画层编号、整层的不透明度放在 rect 的头两个数里
pub const HEAD: usize = 0;

/// 一层画面
pub struct FlatLayer {
    pub(crate) id: u64,
    pub insts: Vec<FlatInst>,
    /// 第 0 个是表头（见 HEAD）
    pub nodes: Vec<FlatNode>,
    /// 第 0 个是整层外面的裁切区，由 Pane::draw_flat 填
    pub clips: Vec<FlatClip>,
    pub paints: Vec<FlatPaint>,
    pub paths: Vec<FlatPath>,
    pub(crate) dirt: Dirt,
}

impl Default for FlatLayer {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            insts: Vec::new(),
            nodes: vec![FlatNode::zeroed()],
            clips: vec![FlatClip::zeroed()],
            paints: vec![FlatPaint::zeroed()],
            paths: Vec::new(),
            dirt: Dirt { all: true, ..Dirt::default() },
        }
    }
}

impl FlatLayer {
    /// 图元、节点、裁切、外观和路径逐字节记进 h（离屏计量用）
    pub(crate) fn fingerprint(&self, h: &mut impl Hasher) {
        h.write(bytemuck::cast_slice(&self.insts));
        h.write(bytemuck::cast_slice(&self.nodes));
        h.write(bytemuck::cast_slice(&self.clips));
        h.write(bytemuck::cast_slice(&self.paints));
        for p in &self.paths {
            h.write_u64(p.hash);
            h.write(bytemuck::cast_slice(&[p.origin[0], p.origin[1], p.scale]));
            h.write(bytemuck::cast_slice(&p.bounds));
            h.write_u32(p.inst);
        }
    }

    /// 整个都可能变了
    pub fn redo(&mut self) {
        self.dirt.clear();
        self.dirt.all = true;
    }

    /// 改一个节点（span 为它的图元），返回变没变
    pub fn set_node(&mut self, i: u32, n: FlatNode, span: (u32, u32)) -> bool {
        let was = &mut self.nodes[i as usize];
        if *was == n {
            return false;
        }
        *was = n;
        self.touch(i, span);
        true
    }

    /// 一个节点的样子变了（它的外观、染色、图元）
    pub fn touch(&mut self, node: u32, (a, n): (u32, u32)) {
        if !self.dirt.all {
            self.dirt.nodes.push((node, [a, a + n]));
            // 久不画的层不一直攒着
            self.dirt.all = self.dirt.nodes.len() > 4096 + 4 * self.nodes.len();
        }
    }

    /// 改裁切表里的一条，返回变没变
    pub fn set_clip(&mut self, i: u32, c: FlatClip) -> bool {
        let changed = self.set_group_clip(i, c);
        self.dirt.unscoped_clip |= changed;
        changed
    }

    /// 组变换和随动裁切。调用方用 shifted 标记自身或祖先覆盖的图元区间。
    pub(crate) fn set_group_clip(&mut self, i: u32, c: FlatClip) -> bool {
        let was = &mut self.clips[i as usize];
        if *was == c {
            return false;
        }
        *was = c;
        if !self.dirt.all {
            self.dirt.clips.push(i);
        }
        true
    }

    /// 这一段图元整片跟着动（所在的组、裁切区变了）；它们都裁在 clip 里
    pub fn shifted(&mut self, (a, b): (u32, u32), clip: u32) {
        if !self.dirt.all && b > a {
            self.dirt.runs.push(([a, b], clip));
        }
    }

    /// 改外观表里的一条，返回变没变
    pub fn set_paint(&mut self, i: u32, p: FlatPaint) -> bool {
        let was = &mut self.paints[i as usize];
        if *was == p {
            return false;
        }
        *was = p;
        if !self.dirt.all {
            self.dirt.paints.push([i, i + 1]);
        }
        true
    }

    /// 这一段图元就地换过
    pub fn patched(&mut self, a: u32, b: u32) {
        if !self.dirt.all && b > a {
            self.dirt.insts.push([a, b]);
        }
    }

    /// 路径在路径贴图里的那一块
    pub(crate) fn set_uv(&mut self, inst: u32, uv: [u16; 4]) {
        if let Some(i) = self.insts.get_mut(inst as usize).filter(|i| i.uv != uv) {
            i.uv = uv;
            let span = (inst, 1);
            let node = i.node;
            self.patched(inst, inst + 1);
            self.touch(node, span);
        }
    }

    /// 将局部硬裁切还原到窗口设备坐标。
    pub(crate) fn resolved_clip(&self, clip: usize) -> FlatClip {
        self.clips[clip].resolved(&self.clips)
    }

    /// 一个节点此刻挪开多少（连同所在的组）
    pub fn shift(&self, n: &FlatNode) -> [f32; 2] {
        match n.group as usize {
            0 => n.shift,
            g => {
                let p = self.clips[g].rect;
                [n.shift[0] + p[0], n.shift[1] + p[1]]
            }
        }
    }

    /// 一个节点此刻多不透明（连同所在的组）
    pub fn opacity(&self, n: &FlatNode) -> f32 {
        match n.group as usize {
            0 => n.opacity,
            g => n.opacity * self.clips[g].rect[2],
        }
    }

    /// 外面的动画层与整层的不透明度
    pub(crate) fn set_head(&mut self, outer: u32, opacity: f32, clip: FlatClip) {
        self.nodes[HEAD].rect = [outer as f32, opacity, 0.0, 0.0];
        self.clips[0] = clip;
    }

    pub(crate) fn outer(&self) -> u32 {
        self.nodes[HEAD].rect[0] as u32
    }
}

impl FlatInst {
    pub fn kind(&self) -> u32 {
        self.style >> 16 & 15
    }

    pub fn paint(&self) -> u32 {
        self.style & 0xffff
    }

    /// 铺满节点矩形的图元
    pub fn cover(node: u32, kind: u32, paint: u32) -> Self {
        Self { rect: [0.0; 4], uv: [0; 4], node, style: paint | kind << 16 }
    }
}

/// 字形在贴图集里的一块（见 Pane::glyph_tile）
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GlyphTile {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub color: bool,
    /// 位图相对字形原点（取整后）的位置
    pub left: i32,
    pub top: i32,
}
