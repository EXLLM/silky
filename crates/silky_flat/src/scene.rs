//! 一帧的绘制列表：按绘制顺序排好的图元，交给渲染器。
//!
//! 大部分图元（矩形、阴影、字形、彩色字形、图片、渐变、路径贴图）是同一种实例，由一个着色器画（shaders.wgsl），
//! 相邻的实例只要用到的辅助贴图相同就合成一次绘制。模糊精灵与自定义绘制打断合批，按顺序插在中间
//!
//! 为什么这里的 Instance 与平表的 FlatInst（见 flat.rs）是两种格式、没有合成一种：走这里的只剩自定义绘制（Ui::draw）、
//! 逐字入场与正在换的字、嵌套表之间的拼接，一帧十来个实例、上传一两 KB；平表一帧几百个。两种格式在顶点着色器里拼成同一种 V，
//! 片元着色器共用，重复的只是阴影、描边、圆角的编码（pane/draw.rs 与 vs_flat、两套脏区的范围）。
//! 合成一种（Pane::draw_* 直接产出 FlatInst）省下的就是这一两 KB，要连着 pane/draw.rs、renderer/draw.rs、damage.rs 一起重写，不值得。
//! 量法与数字见 app 的 root_test::frame_costs（release：滚动 13 个 / 2KB，流式输出 12 / 2KB，开抽屉 10 / 1KB）。
//! 场景路径涨到每帧几百个实例、几十 KB（比如大量常驻的自定义绘制）时再重新量

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};

use crate::flat::FlatLayer;
use crate::geometry::*;
use crate::image::Bitmap;
use crate::renderer::CustomDraw;

/// 着色器里的实例种类（与 shaders.wgsl 一致）
pub(crate) mod kind {
    pub const QUAD: f32 = 0.0;
    pub const SHADOW: f32 = 1.0;
    pub const MONO: f32 = 2.0;
    pub const COLOR: f32 = 3.0;
    pub const IMAGE: f32 = 4.0;
    pub const GRADIENT: f32 = 5.0;
    pub const PATH: f32 = 6.0;
}

/// 一个实例（全部是设备像素）
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub(crate) struct Instance {
    /// x, y, w, h
    pub bounds: [f32; 4],
    /// 裁切区 x0, y0, x1, y1（不取整，着色器按覆盖率给切口抗锯齿，见 Pane::device_clip）
    pub clip: [f32; 4],
    /// 主色（非预乘 RGBA）
    pub color: [f32; 4],
    /// 描边色 / 渐变终点色
    pub color2: [f32; 4],
    /// 圆角：左上、右上、右下、左下
    pub radii: [f32; 4],
    /// 描边宽度：上、右、下、左
    pub border: [f32; 4],
    /// 贴图坐标 u0, v0, u1, v1（像素，着色器里除以贴图尺寸）
    pub uv: [f32; 4],
    /// kind, 参数 a, b, c（阴影：σ；渐变：角度、起点、终点；图片：灰度、整张不透明）
    pub params: [f32; 4],
    /// 上下的软裁切（见 Scene::edge），由 Scene::push 填
    pub edge: [f32; 4],
    /// 属于哪一层动画（见 motion.rs；0 是不动的根），由 Scene::push 填
    pub node: u32,
}

impl Instance {
    /// 铺满 w×h 的窗口、完全不透明：底下的东西都看不见
    fn occludes(&self, [w, h]: [f32; 2]) -> bool {
        let [x, y, bw, bh] = self.bounds;
        let [cx0, cy0, cx1, cy1] = self.clip;
        let covers = x <= 0.0 && y <= 0.0 && x + bw >= w && y + bh >= h && cx0 <= 0.0 && cy0 <= 0.0 && cx1 >= w && cy1 >= h;
        let square = self.radii == [0.0; 4];
        let hard_edges = self.edge[1] <= self.edge[0] && self.edge[3] <= self.edge[2];
        let solid = self.color[3] >= 1.0
            && if self.params[0] == kind::QUAD {
                self.border == [0.0; 4]
            } else {
                self.params[0] == kind::IMAGE && (self.params[2] as u32) & 1 != 0
            };
        covers && square && hard_edges && solid
    }
}

/// 实例用到的第三张贴图（字形贴图集两张一直绑着）
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum AuxTexture {
    None,
    Image(u64),
    PathAtlas,
}

#[derive(Clone)]
pub(crate) struct PathItem {
    pub hash: u64,
    /// 区域的边界（逻辑像素，见 path.rs）：画的时候平移 origin（逻辑像素）、乘 scale 到设备像素
    pub edges: std::sync::Arc<[[f32; 4]]>,
    pub origin: [f32; 2],
    pub scale: f32,
    /// 画到路径贴图上的区域：路径的包围盒（设备像素，取整）
    pub bounds: [i32; 4],
    /// 对应实例的下标（渲染时回填它的 uv）
    pub instance: u32,
}

/// 这一帧从哪里开始画（见 Scene::occluder）
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Occluder {
    /// 第一个要画的批次
    pub batch: usize,
    /// 这个批次里第一个要画的实例
    pub instance: u32,
    /// 遮挡物是纯色：换成清屏色，它自己也不用画了（此时 instance 已经越过它）
    pub clear: Option<[f32; 3]>,
}

/// 一个模糊精灵
#[derive(Clone)]
pub(crate) struct BlurSprite {
    /// 未模糊时字形 / 图片画在哪（设备像素）
    pub sprite_bounds: Rect<f32>,
    /// 模糊可能到达的范围
    pub bounds: Rect<f32>,
    pub clip: [f32; 4],
    pub color: [f32; 4],
    pub sigma: [f32; 2],
    pub gain: f32,
    pub fade: [f32; 2],
    /// 上下的软裁切（见 Scene::edge），由 Scene::push_blurred 填
    pub edge: [f32; 4],
    /// 属于哪一层动画，由 Scene::push_blurred 填
    pub node: u32,
    pub source: BlurSource,
}

#[derive(Clone)]
pub(crate) enum BlurSource {
    /// 字形贴图集里的一块（单色 / 彩色），x, y, w, h
    Atlas { color: bool, tile: [u32; 4] },
    Image(Arc<Bitmap>),
}

#[derive(Clone)]
pub(crate) struct CustomItem {
    pub draw: Arc<dyn CustomDraw>,
    pub bounds: Rect<f32>,
    pub clip: Rect<f32>,
    pub opacity: f32,
    /// 属于哪一层动画，由 Scene::push_custom 填
    pub node: u32,
    /// 画出它的那一帧的时刻（见 PrimitiveInfo::elapsed）
    pub born: Instant,
}

/// 平表界面的一段图元（见 flat.rs）
#[derive(Clone)]
pub(crate) struct FlatUse {
    pub layer: Rc<RefCell<FlatLayer>>,
    pub aux: AuxTexture,
    pub range: Range<u32>,
}

#[derive(Clone, Debug)]
pub(crate) enum Batch {
    Instances { aux: AuxTexture, range: Range<u32> },
    Blurred { range: Range<u32> },
    Custom { index: usize },
    Flat { index: usize },
}

#[derive(Default)]
pub(crate) struct Scene {
    pub instances: Vec<Instance>,
    pub batches: Vec<Batch>,
    pub paths: Vec<PathItem>,
    pub blurred: Vec<BlurSprite>,
    pub customs: Vec<CustomItem>,
    pub flats: Vec<FlatUse>,
    /// 这一帧画到的图片（渲染器据此上传、保留贴图）
    pub images: Vec<Arc<Bitmap>>,
    /// 可能是遮挡物的实例（见 Scene::occluder）：字形不会是，一屏字有上万个，不必每帧都从头比一遍
    solid: Vec<u32>,
    /// 此刻的软裁切（设备像素的 y）：y0..y1 由透明渐显，y2..y3 渐隐成透明；区间为空的一侧不渐变。
    /// 硬裁切会把文字拦腰切开，看上去是一条分割线（见 Pane::with_soft_edges）
    pub edge: [f32; 4],
    /// 此刻画在哪一层动画里（见 Pane::in_motion）
    pub node: u32,
    /// 子表画在哪：第 i 个子表接在第 children[i] 个批次之前（见 append）
    pub children: Vec<u32>,
}

impl Scene {
    /// 下一个子表接在此刻画到的地方：之后的图元另起一批
    pub(crate) fn leave_child_slot(&mut self) {
        self.children.push(self.batches.len() as u32);
    }

    /// 最后一批还能接着往里放：后面没有留给子表的位置
    fn open(&self) -> bool {
        self.children.last() != Some(&(self.batches.len() as u32))
    }

    /// 把 from 的这几批接到后面
    pub(crate) fn append(&mut self, from: &Scene, batches: Range<usize>) {
        for batch in &from.batches[batches] {
            match batch {
                Batch::Instances { aux, range } => {
                    let at = self.instances.len() as u32;
                    let moved = |i: u32| i - range.start + at;
                    self.instances.extend_from_slice(&from.instances[range.start as usize..range.end as usize]);
                    self.paths.extend(from.paths[within(&from.paths, range, |p| p.instance)].iter().map(|p| PathItem { instance: moved(p.instance), ..p.clone() }));
                    self.solid.extend(from.solid[within(&from.solid, range, |&i| i)].iter().map(|&i| moved(i)));
                    self.add_instances(*aux, at..self.instances.len() as u32);
                }
                Batch::Blurred { range } => {
                    let at = self.blurred.len() as u32;
                    self.blurred.extend_from_slice(&from.blurred[range.start as usize..range.end as usize]);
                    self.add_blurred(at..self.blurred.len() as u32);
                }
                Batch::Custom { index } => self.add_custom(from.customs[*index].clone()),
                Batch::Flat { index } => self.push_flat(from.flats[*index].clone()),
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.instances.clear();
        self.batches.clear();
        self.paths.clear();
        self.blurred.clear();
        self.customs.clear();
        self.flats.clear();
        self.images.clear();
        self.solid.clear();
        self.children.clear();
    }

    /// 画出来的东西逐字节记进 h（离屏计量用）。自定义绘制、图片只能比是不是同一个
    pub(crate) fn fingerprint(&self, h: &mut impl std::hash::Hasher) {
        let f = |h: &mut dyn std::hash::Hasher, xs: &[f32]| xs.iter().for_each(|x| h.write_u32(x.to_bits()));
        let b = |h: &mut dyn std::hash::Hasher, r: &Rect<f32>| f(h, &[r.x, r.y, r.width, r.height]);
        h.write(bytemuck::cast_slice(&self.instances));
        for batch in &self.batches {
            match batch {
                Batch::Instances { aux, range } => {
                    h.write_u8(0);
                    match aux {
                        AuxTexture::None => h.write_u8(0),
                        AuxTexture::Image(id) => h.write_u64(*id),
                        AuxTexture::PathAtlas => h.write_u8(2),
                    }
                    h.write_u32(range.start);
                    h.write_u32(range.end);
                }
                Batch::Blurred { range } => {
                    h.write_u8(1);
                    h.write_u32(range.start);
                    h.write_u32(range.end);
                }
                Batch::Custom { index } => {
                    h.write_u8(2);
                    h.write_usize(*index);
                }
                Batch::Flat { index } => {
                    h.write_u8(3);
                    h.write_usize(*index);
                }
            }
        }
        for p in &self.paths {
            f(h, bytemuck::cast_slice(&p.edges));
            f(h, &[p.origin[0], p.origin[1], p.scale]);
            h.write(bytemuck::cast_slice(&p.bounds));
            h.write_u32(p.instance);
        }
        for s in &self.blurred {
            b(h, &s.sprite_bounds);
            b(h, &s.bounds);
            f(h, &s.clip);
            f(h, &s.color);
            f(h, &[s.sigma[0], s.sigma[1], s.gain, s.fade[0], s.fade[1]]);
            f(h, &s.edge);
            h.write_u32(s.node);
            match &s.source {
                BlurSource::Atlas { color, tile } => {
                    h.write_u8(u8::from(*color));
                    h.write(bytemuck::cast_slice(tile));
                }
                BlurSource::Image(image) => h.write_usize(Arc::as_ptr(image) as *const u8 as usize),
            }
        }
        for c in &self.customs {
            h.write_usize(Arc::as_ptr(&c.draw) as *const u8 as usize);
            b(h, &c.bounds);
            b(h, &c.clip);
            f(h, &[c.opacity]);
            h.write_u32(c.node);
        }
        for u in &self.flats {
            u.layer.borrow().fingerprint(h);
            h.write_u32(u.range.start);
            h.write_u32(u.range.end);
        }
        for image in &self.images {
            h.write_usize(Arc::as_ptr(image) as *const u8 as usize);
        }
        h.write(bytemuck::cast_slice(&self.children));
    }

    /// 这一帧最后一个铺满窗口的不透明实例：它之前的东西全被盖住，不用画。背景图盖在页面底色上时，
    /// 底色那一层窗口大小的半精度浮点混合纯属浪费；视觉小说的幕布盖住聊天页时，底下的一整页字都看不见。
    pub(crate) fn occluder(&self, viewport: [f32; 2]) -> Option<Occluder> {
        let at = *self.solid.iter().rev().find(|&&i| self.instances[i as usize].occludes(viewport))?;
        let batch = self.batches.iter().rposition(|b| matches!(b, Batch::Instances { range, .. } if range.contains(&at)))?;
        let found = &self.instances[at as usize];
        let solid = found.params[0] == kind::QUAD;
        let [r, g, b, _] = found.color;
        Some(Occluder { batch, instance: at + u32::from(solid), clear: solid.then_some([r, g, b]) })
    }

    #[inline]
    pub(crate) fn push(&mut self, inst: Instance, aux: AuxTexture) -> u32 {
        // 在动的层里的东西挪开、淡掉之后会露出底下的，不能当遮挡物
        if inst.params[0] != kind::MONO && inst.params[0] != kind::COLOR && self.node == 0 {
            self.solid.push(self.instances.len() as u32);
        }
        self.push_glyph(inst, aux)
    }

    /// 字形：比 push 少记一笔（见 solid）。内联之后实例就地写进数组，不必先拼好一份再拷过去
    #[inline]
    pub(crate) fn push_glyph(&mut self, inst: Instance, aux: AuxTexture) -> u32 {
        let i = self.instances.len() as u32;
        self.instances.push(Instance { edge: self.edge, node: self.node, ..inst });
        self.add_instances(aux, i..i + 1);
        i
    }

    #[inline]
    fn add_instances(&mut self, aux: AuxTexture, range: Range<u32>) {
        let open = self.open();
        match self.batches.last_mut() {
            Some(Batch::Instances { aux: a, range: last }) if open && *a == aux && last.end == range.start => last.end = range.end,
            _ => self.batches.push(Batch::Instances { aux, range }),
        }
    }

    pub(crate) fn push_blurred(&mut self, s: BlurSprite) {
        let i = self.blurred.len() as u32;
        self.blurred.push(BlurSprite { edge: self.edge, node: self.node, ..s });
        self.add_blurred(i..i + 1);
    }

    fn add_blurred(&mut self, range: Range<u32>) {
        let open = self.open();
        match self.batches.last_mut() {
            Some(Batch::Blurred { range: last }) if open && last.end == range.start => last.end = range.end,
            _ => self.batches.push(Batch::Blurred { range }),
        }
    }

    pub(crate) fn push_custom(&mut self, c: CustomItem) {
        self.add_custom(CustomItem { node: self.node, ..c });
    }

    fn add_custom(&mut self, c: CustomItem) {
        self.batches.push(Batch::Custom { index: self.customs.len() });
        self.customs.push(c);
    }

    pub(crate) fn push_flat(&mut self, f: FlatUse) {
        self.batches.push(Batch::Flat { index: self.flats.len() });
        self.flats.push(f);
    }
}

/// 按下标排好的 xs 里落在 range 内的那一段
fn within<T>(xs: &[T], range: &Range<u32>, at: impl Fn(&T) -> u32) -> Range<usize> {
    xs.partition_point(|x| at(x) < range.start)..xs.partition_point(|x| at(x) < range.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: [f32; 2] = [800.0, 600.0];

    fn quad(bounds: [f32; 4], alpha: f32) -> Instance {
        Instance { bounds, clip: [0.0, 0.0, 800.0, 600.0], color: [0.2, 0.3, 0.4, alpha], ..Instance::zeroed() }
    }

    fn image(opaque: bool) -> Instance {
        let mut i = quad([0.0, 0.0, 800.0, 600.0], 1.0);
        i.params = [kind::IMAGE, 0.0, if opaque { 1.0 } else { 0.0 }, 0.0];
        i
    }

    fn scene(items: &[(Instance, AuxTexture)]) -> Scene {
        let mut s = Scene::default();
        for (i, aux) in items {
            s.push(*i, *aux);
        }
        s
    }

    #[test]
    fn an_opaque_image_over_the_page_colour_hides_it() {
        let s = scene(&[(quad([0.0, 0.0, 800.0, 600.0], 1.0), AuxTexture::None), (image(true), AuxTexture::Image(1)), (quad([9.0, 9.0, 9.0, 9.0], 1.0), AuxTexture::None)]);
        assert_eq!(s.occluder(WINDOW), Some(Occluder { batch: 1, instance: 1, clear: None }), "图片要画，只跳过它底下的");
    }

    #[test]
    fn a_solid_page_colour_turns_into_the_clear_colour() {
        let s = scene(&[(quad([0.0, 0.0, 800.0, 600.0], 1.0), AuxTexture::None), (quad([9.0, 9.0, 9.0, 9.0], 0.5), AuxTexture::None)]);
        assert_eq!(s.occluder(WINDOW), Some(Occluder { batch: 0, instance: 1, clear: Some([0.2, 0.3, 0.4]) }), "同一批里接着画后面的");
    }

    #[test]
    fn nothing_is_skipped_unless_the_whole_window_is_covered_opaquely() {
        let mut clipped = quad([0.0, 0.0, 800.0, 600.0], 1.0);
        clipped.clip = [0.0, 40.0, 800.0, 600.0];
        let mut round = quad([0.0, 0.0, 800.0, 600.0], 1.0);
        round.radii = [8.0; 4];
        let mut outlined = quad([0.0, 0.0, 800.0, 600.0], 0.5);
        outlined.border = [1.0; 4];
        for (name, i) in [
            ("半透明", quad([0.0, 0.0, 800.0, 600.0], 0.99)),
            ("差一点", quad([0.0, 1.0, 800.0, 599.0], 1.0)),
            ("裁掉一截", clipped),
            ("圆角露出底下的角", round),
            ("半透明带描边", outlined),
            ("可能带透明的图", image(false)),
        ] {
            assert_eq!(scene(&[(quad([0.0, 0.0, 800.0, 600.0], 0.5), AuxTexture::None), (i, AuxTexture::None)]).occluder(WINDOW), None, "{name}");
        }
        let mut faded = Scene { edge: [0.0, 30.0, 600.0, 600.0], ..Scene::default() };
        faded.push(quad([0.0, 0.0, 800.0, 600.0], 1.0), AuxTexture::None);
        assert_eq!(faded.occluder(WINDOW), None, "上下渐隐");
    }

    #[test]
    fn children_go_into_their_slots_with_indices_moved() {
        let path = |instance| PathItem { hash: 0, edges: Arc::new([]), origin: [0.0; 2], scale: 1.0, bounds: [0; 4], instance };
        let mut parent = scene(&[(quad([1.0; 4], 0.5), AuxTexture::None)]);
        parent.leave_child_slot();
        let after = parent.push(quad([2.0; 4], 0.5), AuxTexture::PathAtlas);
        parent.paths.push(path(after));
        assert_eq!(parent.batches.len(), 2, "留了位置之后另起一批");
        let child = scene(&[(quad([3.0; 4], 0.5), AuxTexture::None)]);

        let mut out = scene(&[(quad([0.0; 4], 0.5), AuxTexture::None)]);
        let mut from = 0;
        for &at in &parent.children {
            out.append(&parent, from..at as usize);
            out.append(&child, 0..child.batches.len());
            from = at as usize;
        }
        out.append(&parent, from..parent.batches.len());

        assert_eq!(out.instances.iter().map(|i| i.bounds[0]).collect::<Vec<_>>(), [0.0, 1.0, 3.0, 2.0]);
        assert!(matches!(out.batches.as_slice(), [Batch::Instances { range: a, .. }, Batch::Instances { aux: AuxTexture::PathAtlas, range: b }] if *a == (0..3) && *b == (3..4)), "{:?}", out.batches);
        assert_eq!(out.paths.iter().map(|p| p.instance).collect::<Vec<_>>(), [3]);
        assert_eq!(out.solid, [0, 1, 2, 3]);
    }

    #[test]
    fn the_last_occluder_wins() {
        let a = (quad([0.0, 0.0, 800.0, 600.0], 1.0), AuxTexture::None);
        let b = (image(true), AuxTexture::Image(7));
        let c = (image(true), AuxTexture::Image(8));
        assert_eq!(scene(&[a, b, c]).occluder(WINDOW).map(|o| (o.batch, o.instance)), Some((2, 2)));
    }
}
