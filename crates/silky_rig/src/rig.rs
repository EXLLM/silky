//! 模型的结构与每帧的形变。形变交给 Live2D Cubism Core（cubism.rs；为什么不自己算见那里的开头），
//! 这里把 Core 的结果换成画法要的样子：
//!
//! - 坐标：Core 给的是模型单位、y 向上，换成画布像素、y 向下（x = 原点 x + X × 每单位像素，y = 原点 y − Y × 每单位像素）；
//!   贴图坐标同样上下翻过来（v = 1 − v）；y 翻了三角形的绕向也跟着反了，每个三角形倒过来写回原来的绕向，背面剔除照旧；
//! - 混合：Core 的颜色混合里只认普通、加算（兼容）、乘算（兼容）三种，新版的其他混合模式与离屏绘制按普通方式画；
//! - Core 不管的：遮罩组（列出的遮罩网格相同的网格共用一份覆盖度）、一帧铺设总量的上限（MAX_OVERDRAW）
//!
//! 换算在 Mao 上核对过：顶点落在画布像素上、贴图坐标与绕向都对

use std::collections::HashMap;
use std::sync::Arc;

use crate::cubism::{self, Instance, Moc};

/// 一个网格最多用几个遮罩网格（实际的模型不过几个）：遮罩组的内容每帧都要画一遍
const MAX_MASK_MESHES: usize = 256;
/// 遮罩组数的上限：GPU 画法每四组一层遮罩纹理，每层都和画面一样大；CPU 画法每组一块覆盖度缓冲。实际的模型不过几组，
/// 超出的组不画遮罩，总比几百层纹理把显存耗尽好
const MAX_MASK_SETS: usize = 64;
/// 一帧最多铺多少层：网格（连同用到的遮罩网格）的三角形面积之和不超过取景范围的这么多倍。
/// 实际的模型不过两三层。下标数组能反复引用，很小的文件就能写出上百万个盖满画面的三角形，
/// 一帧够显卡画上几十秒（画不完就被驱动重置，桌面跟着卡死）。超出的网格不画
const MAX_OVERDRAW: f32 = 32.0;
/// 全部网格的下标总数上限：实际的模型不过几十万
const MAX_INDICES: usize = 1 << 22;

/// 模型里的字符串 ID（参数、部件、网格的名字），按字符串去重成序号
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Id(pub(crate) u32);

#[derive(Default)]
pub struct Ids {
    map: HashMap<Arc<str>, u32>,
    names: Vec<Arc<str>>,
}

impl Ids {
    pub fn get(&mut self, s: &str) -> Id {
        if let Some(&i) = self.map.get(s) {
            return Id(i);
        }
        let i = self.names.len() as u32;
        let name: Arc<str> = s.into();
        self.names.push(name.clone());
        self.map.insert(name, i);
        Id(i)
    }

    /// 已经出现过的 ID（不新增）
    pub fn find(&self, s: &str) -> Option<Id> {
        self.map.get(s).map(|&i| Id(i))
    }

    pub fn name(&self, id: Id) -> &str {
        self.names.get(id.0 as usize).map_or("", |s| s)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ParamDef {
    pub(crate) id: Id,
    pub(crate) min: f32,
    pub(crate) max: f32,
    pub(crate) default: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Blend {
    Normal,
    Add,
    Multiply,
}

/// 乘算色（rgb）与屏幕色（rgb）：默认乘 1、加 0
pub(crate) type Color = [f32; 6];
pub(crate) const NO_COLOR: Color = [1.0, 1.0, 1.0, 0.0, 0.0, 0.0];

pub(crate) struct RDrawable {
    pub(crate) id: Id,
    /// 贴图坐标（v 向下）
    pub(crate) uvs: Arc<Vec<f32>>,
    pub(crate) indices: Vec<u16>,
    pub(crate) points: usize,
    /// 贴图序号；没有贴图的是 usize::MAX
    pub(crate) texture: usize,
    pub(crate) blend: Blend,
    pub(crate) culling: bool,
    /// 所属部件；不属于任何部件的是 usize::MAX
    pub(crate) part: usize,
    /// 遮罩组（下标进 Rig::mask_sets）
    pub(crate) mask_set: Option<usize>,
    /// 反向遮罩：画在遮罩之外的地方
    pub(crate) inverted: bool,
}

pub(crate) struct RPart {
    pub(crate) id: Id,
    /// 模型里的初始不透明度
    pub(crate) opacity: f32,
    pub(crate) parent: Option<usize>,
}

/// 模型的静态结构（读入时从 Core 取一次），名字都换成了下标
pub(crate) struct Rig {
    pub(crate) ids: Ids,
    pub(crate) params: Vec<ParamDef>,
    param_index: HashMap<Id, usize>,
    part_index: HashMap<Id, usize>,
    pub(crate) parts: Vec<RPart>,
    pub(crate) drawables: Vec<RDrawable>,
    /// 遮罩组：列出的遮罩网格相同的网格算一组，覆盖度只算一次
    pub(crate) mask_sets: Vec<Vec<usize>>,
    pub(crate) canvas: (f32, f32),
    /// 每个实例从它建一份 Core 的模型；测试里手搭的骨架没有
    moc: Option<Arc<Moc>>,
    /// 模型单位换成画布像素：[每单位像素, 原点 x, 原点 y]
    to_canvas: [f32; 3],
}

#[derive(Clone, Default)]
pub(crate) struct DrawState {
    /// 在绘制顺序里排第几
    pub(crate) order: i32,
    pub(crate) opacity: f32,
    /// Core 说这一帧画不画
    shown: bool,
    /// 乘算色与屏幕色
    pub(crate) color: Color,
    /// 三角形盖住了取景范围的多少倍（看不见的是 0，见 MAX_OVERDRAW）
    cover: f32,
    /// 画布坐标的顶点
    points: Vec<f32>,
}

impl DrawState {
    /// 画布坐标的顶点
    pub(crate) fn vertices(&self) -> &[f32] {
        &self.points
    }

    pub(crate) fn visible(&self) -> bool {
        self.shown
    }
}

/// 三角形盖住了多大的范围（占 area 的多少）。一个三角形最多算整个范围：超出的部分会被裁掉，不费填充
fn coverage(d: &RDrawable, verts: &[f32], area: f32) -> f32 {
    let points = verts.as_chunks::<2>().0;
    let k = 0.5 / area;
    let tri = |t: &[u16; 3]| {
        let at = |i: u16| points.get(usize::from(i)).copied().unwrap_or([f32::NAN; 2]);
        let ([ax, ay], [bx, by], [cx, cy]) = (at(t[0]), at(t[1]), at(t[2]));
        (k * ((bx - ax) * (cy - ay) - (by - ay) * (cx - ax)).abs()).min(1.0)
    };
    // 坏顶点（NaN）当作盖满：min 遇到 NaN 取另一边
    d.indices.as_chunks::<3>().0.iter().map(tri).sum()
}

/// 形变状态：Core 的模型实例，连同每帧换算好的各网格状态
pub(crate) struct Pose {
    core: Option<Instance>,
    pub(crate) draws: Vec<DrawState>,
}

/// 遮罩组：按集合算（写的先后不同、写重复了也是同一组）
fn mask_sets(lists: Vec<Vec<usize>>) -> (Vec<Option<usize>>, Vec<Vec<usize>>) {
    let mut sets: Vec<Vec<usize>> = Vec::new();
    let mut set_of: HashMap<Vec<usize>, usize> = HashMap::new();
    let of = lists
        .into_iter()
        .map(|mut masks| {
            masks.sort_unstable();
            masks.dedup();
            masks.truncate(MAX_MASK_MESHES);
            match set_of.get(&masks) {
                _ if masks.is_empty() => None,
                Some(&s) => Some(s),
                None if sets.len() < MAX_MASK_SETS => {
                    set_of.insert(masks.clone(), sets.len());
                    sets.push(masks);
                    Some(sets.len() - 1)
                }
                None => None,
            }
        })
        .collect();
    (of, sets)
}

impl Rig {
    /// 读 .moc3（交给 Core），取出画法要的静态结构
    pub(crate) fn load(bytes: &[u8]) -> Result<Self, String> {
        let moc = Moc::new(bytes)?;
        let mut core = Instance::new(&moc)?;
        let mut ids = Ids::default();

        let (min, max, default) = core.param_ranges();
        let params: Vec<ParamDef> = core
            .param_ids()
            .iter()
            .zip(min.iter().zip(max).zip(default))
            .map(|(name, ((&min, &max), &default))| ParamDef { id: ids.get(name), min, max, default })
            .collect();

        let n_parts = core.part_count();
        let parents = core.part_parents().to_vec();
        let opacities = core.part_opacities().to_vec();
        let parts: Vec<RPart> = core
            .part_ids()
            .iter()
            .enumerate()
            .map(|(i, name)| RPart {
                id: ids.get(name),
                opacity: opacities.get(i).copied().unwrap_or(1.0),
                parent: parents.get(i).and_then(|&p| usize::try_from(p).ok()).filter(|&p| p < n_parts && p != i),
            })
            .collect();

        let n = core.drawable_count();
        let names = core.drawable_ids();
        let (flags, blends, textures, owners) = (core.constant_flags(), core.blend_modes(), core.texture_indices(), core.drawable_parts());
        let index = |v: Option<&i32>, len: usize| v.and_then(|&t| usize::try_from(t).ok()).filter(|&t| t < len);
        let mut lists = Vec::with_capacity(n);
        let mut drawables = Vec::with_capacity(n);
        let mut total = 0usize;
        for i in 0..n {
            let flag = flags.get(i).copied().unwrap_or(0);
            let blend = match blends.get(i) {
                Some(&mode) => match mode & 0xff {
                    cubism::COLOR_BLEND_ADD_COMPATIBLE => Blend::Add,
                    cubism::COLOR_BLEND_MULTIPLY_COMPATIBLE => Blend::Multiply,
                    _ => Blend::Normal,
                },
                // 旧版 Core 没有混合模式的数组：按常量标志
                None if flag & cubism::BLEND_ADDITIVE != 0 => Blend::Add,
                None if flag & cubism::BLEND_MULTIPLICATIVE != 0 => Blend::Multiply,
                None => Blend::Normal,
            };
            let uvs: Vec<f32> = core.uvs(i).iter().flat_map(|p| [p.X, 1.0 - p.Y]).collect();
            let points = uvs.len() / 2;
            let indices: Vec<u16> = core.indices(i).as_chunks::<3>().0.iter().filter(|t| t.iter().all(|&v| usize::from(v) < points)).flat_map(|t| [t[2], t[1], t[0]]).collect();
            total += indices.len();
            lists.push(core.masks(i).iter().filter_map(|&m| index(Some(&m), n)).filter(|&m| m != i).collect());
            drawables.push(RDrawable {
                id: ids.get(names.get(i).map_or("", String::as_str)),
                uvs: Arc::new(uvs),
                indices,
                points,
                texture: index(textures.get(i), usize::MAX).unwrap_or(usize::MAX),
                blend,
                culling: flag & cubism::DOUBLE_SIDED == 0,
                part: index(owners.get(i), n_parts).unwrap_or(usize::MAX),
                mask_set: None,
                inverted: flag & cubism::INVERTED_MASK != 0,
            });
        }
        if total > MAX_INDICES {
            return Err("模型的三角形太多".into());
        }
        if drawables.iter().all(|d| d.indices.is_empty()) {
            return Err("模型里没有可画的网格".into());
        }
        let (of, mask_sets) = mask_sets(lists);
        for (d, set) in drawables.iter_mut().zip(of) {
            d.mask_set = set;
            // 没有遮罩的反向遮罩就是不遮
            d.inverted &= set.is_some();
        }

        let (size, origin, ppu) = core.canvas();
        if ![size.X, size.Y, origin.X, origin.Y, ppu].iter().all(|v| v.is_finite() && v.abs() < 1e7) || ppu <= 0.0 || size.X <= 0.0 || size.Y <= 0.0 {
            return Err("模型的画布大小不对".into());
        }
        let param_index = params.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
        let part_index = parts.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
        Ok(Self { ids, params, param_index, part_index, parts, drawables, mask_sets, canvas: (size.X, size.Y), moc: Some(moc), to_canvas: [ppu, origin.X, origin.Y] })
    }

    pub(crate) fn param(&self, name: &str) -> Option<usize> {
        self.ids.find(name).and_then(|id| self.param_index.get(&id).copied())
    }

    /// 名字重复时是最后一个
    pub(crate) fn part_of(&self, id: Id) -> Option<usize> {
        self.part_index.get(&id).copied()
    }

    /// 一个实例的形变状态。Core 建不出模型（内存不够）时什么也不画
    pub(crate) fn new_pose(&self) -> Pose {
        Pose { core: self.moc.as_ref().and_then(|m| Instance::new(m).ok()), draws: vec![DrawState::default(); self.drawables.len()] }
    }

    /// 按参数值与部件不透明度算出这一帧所有网格的画布坐标、不透明度与绘制顺序。area 为取景范围的面积（见 MAX_OVERDRAW）
    pub(crate) fn update(&self, params: &[f32], part_opacity: &[f32], area: f32, pose: &mut Pose) {
        let Pose { core, draws } = pose;
        let Some(core) = core else {
            for st in draws.iter_mut() {
                st.shown = false;
                st.cover = 0.0;
            }
            return;
        };
        for (dst, &v) in core.param_values().iter_mut().zip(params) {
            *dst = v;
        }
        for (dst, &v) in core.part_opacities().iter_mut().zip(part_opacity) {
            *dst = v.clamp(0.0, 1.0);
        }
        core.update();
        let (flags, opacities, orders) = (core.dynamic_flags(), core.opacities(), core.render_orders());
        let (multiply, screen) = (core.multiply_colors(), core.screen_colors());
        let [ppu, ox, oy] = self.to_canvas;
        for (i, (d, st)) in self.drawables.iter().zip(draws.iter_mut()).enumerate() {
            st.shown = flags.get(i).is_some_and(|f| f & cubism::VISIBLE != 0);
            st.opacity = opacities.get(i).copied().unwrap_or(0.0);
            st.order = orders.get(i).copied().unwrap_or(i as i32);
            st.color = match (multiply.get(i), screen.get(i)) {
                (Some(m), Some(s)) => [m.X, m.Y, m.Z, s.X, s.Y, s.Z],
                _ => NO_COLOR,
            };
            // 藏着的网格也换算：烘焙形体要用此刻没画的网格（别的口型、别的手势）的位置
            st.points.clear();
            st.points.extend(core.positions(i).iter().flat_map(|p| [ox + p.X * ppu, oy - p.Y * ppu]));
            st.points.resize(d.points * 2, 0.0);
            st.cover = if st.shown { coverage(d, &st.points, area) } else { 0.0 };
        }
    }

    /// 全部网格按这一帧的绘制顺序排（看不见的也在内，不限总量）：烘焙形体时给此刻藏着的网格（别的口型、别的手势）也排好前后
    #[cfg(feature = "gpu")]
    pub(crate) fn sequence_all(&self, pose: &Pose, out: &mut Vec<usize>) {
        out.clear();
        out.extend(0..self.drawables.len());
        out.sort_unstable_by_key(|&i| (pose.draws[i].order, i));
    }

    /// 这一帧要画的网格，按绘制顺序（同一顺序按下标），总量不超过 MAX_OVERDRAW。放不下的跳过，后面小的还能画
    pub(crate) fn sequence(&self, pose: &Pose, out: &mut Vec<usize>) {
        out.clear();
        out.extend((0..self.drawables.len()).filter(|&i| pose.draws[i].visible() && pose.draws[i].opacity > 0.001));
        out.sort_unstable_by_key(|&i| (pose.draws[i].order, i));
        let mut left = MAX_OVERDRAW;
        let mut masked = [false; MAX_MASK_SETS];
        out.retain(|&i| {
            // 一个遮罩组的遮罩网格一帧只画一遍，算在第一个用到它的网格头上
            let set = self.drawables[i].mask_set.filter(|&s| !masked[s]);
            let masks = set.map_or(0.0, |s| self.mask_sets[s].iter().map(|&m| pose.draws[m].cover).sum());
            let cost = pose.draws[i].cover + masks;
            if cost > left {
                return false;
            }
            left -= cost;
            if let Some(s) = set {
                masked[s] = true;
            }
            true
        });
    }
}

/// 测试用的骨架：只有参数（默认 0）与部件，没有网格，也不经过 Core
#[cfg(test)]
impl Rig {
    pub(crate) fn for_test(params: &[(&str, f32, f32)], parts: &[&str]) -> Self {
        let mut ids = Ids::default();
        let params: Vec<ParamDef> = params.iter().map(|&(n, min, max)| ParamDef { id: ids.get(n), min, max, default: 0.0 }).collect();
        let parts: Vec<RPart> = parts.iter().map(|n| RPart { id: ids.get(n), opacity: 1.0, parent: None }).collect();
        let param_index = params.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
        let part_index = parts.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
        Self { ids, params, param_index, part_index, parts, drawables: Vec::new(), mask_sets: Vec::new(), canvas: (1.0, 1.0), moc: None, to_canvas: [1.0, 0.0, 0.0] }
    }

    /// 加一个网格（没有贴图坐标，顶点数按下标算）
    pub(crate) fn push_test_mesh(&mut self, name: &str, indices: Vec<u16>) {
        let id = self.ids.get(name);
        let points = indices.iter().map(|&i| usize::from(i) + 1).max().unwrap_or(0);
        self.drawables.push(RDrawable { id, uvs: Arc::default(), indices, points, texture: 0, blend: Blend::Normal, culling: true, part: usize::MAX, mask_set: None, inverted: false });
    }

    /// 各网格用作遮罩的网格
    pub(crate) fn set_test_masks(&mut self, lists: Vec<Vec<usize>>) {
        let (of, sets) = mask_sets(lists);
        self.mask_sets = sets;
        for (d, set) in self.drawables.iter_mut().zip(of) {
            d.mask_set = set;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 面积算得对：超出取景范围的三角形最多算一层，退化的不算；坏顶点（NaN）当作盖满
    #[test]
    fn coverage_counts_each_triangle_at_most_once() {
        let mut rig = Rig::for_test(&[], &[]);
        rig.push_test_mesh("M", vec![0, 1, 2, 2, 1, 0, 0, 0, 1]);
        let d = &rig.drawables[0];
        assert_eq!(coverage(d, &[0.0, 0.0, 10.0, 0.0, 0.0, 10.0], 100.0), 1.0, "两个各占一半，一个退化");
        assert_eq!(coverage(d, &[0.0, 0.0, 1e6, 0.0, 0.0, 1e6], 100.0), 2.0, "比范围大也只算一层");
        assert_eq!(coverage(d, &[f32::NAN, 0.0, 10.0, 0.0, 0.0, 10.0], 100.0), 3.0, "三个都用到了坏顶点");
    }

    /// 一帧能铺的层数有上限：放不下的跳过，排在后面的小网格照样画；遮罩网格只算一遍
    #[test]
    fn overdraw_is_limited() {
        let mut rig = Rig::for_test(&[], &[]);
        for name in ["big", "too_big", "small", "c1", "c2", "mask"] {
            rig.push_test_mesh(name, Vec::new());
        }
        rig.set_test_masks(vec![vec![], vec![], vec![], vec![5], vec![5, 5], vec![]]);
        assert_eq!((rig.drawables[3].mask_set, rig.drawables[4].mask_set), (Some(0), Some(0)), "同一组遮罩");
        let mut pose = rig.new_pose();
        let covers = [MAX_OVERDRAW - 8.0, 16.0, 1.0, 1.0, 1.0, 4.0];
        for (st, cover) in pose.draws.iter_mut().zip(covers) {
            *st = DrawState { order: 0, opacity: 1.0, shown: true, cover, ..DrawState::default() };
        }
        let mut seq = Vec::new();
        rig.sequence(&pose, &mut seq);
        // too_big 放不下，后面的 small 还放得下；mask 算在 c1 头上（1 + 4），c2 只算自己；
        // 最后 mask 本身要画的那一遍（又是 4）放不下了
        assert_eq!(seq, [0, 2, 3, 4]);
    }

    /// 官方样例 Mao（scripts/fetch_live2d_samples.sh 取来，不随源码发布；没有 Core 时也跳过）
    fn samples() -> Vec<Vec<u8>> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/live2d");
        crate::allow::ALLOWED.iter().filter_map(|b| std::fs::read(dir.join(b.name).join(format!("{}.moc3", b.name))).ok()).filter(|_| cfg!(cubism_core)).collect()
    }

    /// Core 给的结构换算对了：三角形引用的顶点都在、贴图坐标在 0..1 里、顶点落在画布上、遮罩组引用的网格都在
    #[test]
    fn samples_convert_sensibly() {
        for bytes in samples() {
            let rig = Rig::load(&bytes).unwrap();
            let mut pose = rig.new_pose();
            let params: Vec<f32> = rig.params.iter().map(|p| p.default).collect();
            let parts: Vec<f32> = rig.parts.iter().map(|p| p.opacity).collect();
            rig.update(&params, &parts, rig.canvas.0 * rig.canvas.1, &mut pose);
            let (cw, ch) = rig.canvas;
            let mut shown = 0;
            for (d, st) in rig.drawables.iter().zip(&pose.draws) {
                assert!(d.indices.iter().all(|&i| usize::from(i) < d.points));
                assert!(d.uvs.iter().all(|v| (-0.01..=1.01).contains(v)));
                assert_eq!(st.vertices().len(), d.points * 2);
                if st.visible() && st.opacity > 0.0 {
                    shown += 1;
                    assert!(st.vertices().as_chunks::<2>().0.iter().all(|&[x, y]| (-cw..2.0 * cw).contains(&x) && (-ch..2.0 * ch).contains(&y)));
                }
            }
            assert!(shown > 10, "{shown}");
            assert!(rig.mask_sets.iter().flatten().all(|&m| m < rig.drawables.len()));
            let mut seq = Vec::new();
            rig.sequence(&pose, &mut seq);
            assert_eq!(seq.len(), shown, "都放得下");
        }
    }

    /// 不是 .moc3 的、损坏的文件：报错，不崩溃
    #[test]
    fn damaged_files_are_refused() {
        if !cfg!(cubism_core) {
            assert!(Rig::load(b"MOC3").is_err());
            return;
        }
        assert!(Rig::load(b"").is_err());
        assert!(Rig::load(b"not a moc3 file at all").is_err());
        for bytes in samples() {
            assert!(Rig::load(&bytes[..bytes.len() / 2]).is_err(), "截掉一半");
            let mut broken = bytes.clone();
            for b in &mut broken[64..256] {
                *b = 0xff;
            }
            assert!(Rig::load(&broken).is_err(), "偏移表写坏");
        }
    }
}
