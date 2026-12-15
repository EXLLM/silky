//! 字形贴图集（CPU 侧）：矩形分配与待上传的像素。单色字形与彩色字形（emoji）各一页，
//! 放不下时页面加倍（渲染器重建贴图并拷贝旧内容）。到了上限又挤了，就整帧重画一次、记下这一帧画到的字形，
//! 没画到的还回去（见 end_frame）；真放不下了才整页清空、下一帧重新栅格化
//!
//! 字不改成在着色器里按轮廓逐像素求覆盖率（GPU 矢量轮廓、不要贴图集）。专门看过“高倍率下的大字和 emoji
//! 改走 GPU 轮廓值不值”，结论是不值，理由按分量排：
//! - 代价摆在不同的地方。贴图集里一个字只栅格化一次，之后每帧每个像素取一次贴图；按轮廓画是每帧每个像素都把穿过它那一横条的
//!   曲线求一遍（汉字几十到上百段，CFF 的三次曲线还得先拆成二次）。估一下手机一屏：约 400 个 56 设备像素的字、一百多万像素，
//!   每像素二三十段曲线，就是每帧几千万次求值，而滚动时整屏每帧都重画（damage.rs 的局部重画帮不上）。手机上吃的是填充率和电量，
//!   换来的只是省掉新字头一回的栅格化：一个字 28–65µs（台式机 release，16px × 3.5 = 56 设备像素、四个竖直相位一起），
//!   流式输出开头一秒几百次（见 lookup）也只是一秒几十毫秒、摊在各帧里；
//! - 画质会退。覆盖率现在是精确面积（glyph_raster 用 f64 积分到 6 次多项式，对真值的差远小于 1/255），
//!   f32 的着色器做不到一样准；微调（hinting）也只在 CPU 上有；
//! - 当初想换它的理由（高倍率下贴图集挤）已经不成立。56 设备像素的汉字带四个竖直相位一块约 1.1 万纹素，4096 的页装约 1500 块；
//!   字号是整设备像素时汉字的步进是整数、通常只占一个横向相位，最坏四个横向相位全用上也有约 380 个不同的字，一屏几百个字够用，
//!   挤了按 end_frame 还回没在画的，改了行高分档以后不再整页清空。112 设备像素的大字一块约 4.3 万纹素（页装约 390 块），
//!   但这么大的字一屏没几个；
//! - emoji 更不划算：彩色字形本来就只有一个相位，一个字一块；位图 emoji（CBDT / sbix）没有轮廓可画，
//!   COLR 是一层层轮廓叠起来的（见 glyph_color），在着色器里得逐层求覆盖率再合成，比单色字更费；
//! - 真挤回来先减高倍率下的亚像素档数（56 设备像素时取整到整像素只差 0.14 逻辑像素），比换掉贴图集便宜得多。
//!
//! 连续改缩放比（页面无极缩放，字号逐帧变）也不改，做的是梯子（见 text.rs 的 GlyphZoom）：缩放途中字号取
//! target × 2^(k/steps) 上的档，缩放着画；target 是缩放的终点，走到终点那一帧画的就是静止时那张位图。不用 GPU 轮廓的理由：
//! - 落定会跳。静止的字是上面说的精确面积，重叠的笔画先并起来再算（glyph_raster 的 union_coverage），再加 skrifa 的微调和
//!   汉字的 even_rows；运动中改用着色器里的另一套覆盖率，停下换回贴图集时字形、粗细都会变一下，只能靠淡入淡出遮。
//!   要一致就得把求并集、微调、even_rows 都搬进着色器，代价比收益大得多。梯子以终点为准，停下时是同一张位图，不用遮；
//! - 代价放错了地方。按轮廓画是缩放的每一帧、每个有字的像素都求一遍曲线（汉字的 CFF 三次曲线还得先拆成二次）。
//!   参考实现在本机 RTX 2060 上量过：整屏文字静止 0.39ms，按轮廓缩放 1.26ms（8.6k 个英文字）；2 倍屏的中日韩 0.29 → 1.35ms。
//!   手机的显卡慢一个数量级，填充率和电量都吃不消，也没人在手机上量过。梯子只在换档时把一屏的字栅格化一遍（字多时分给几个线程，
//!   见 Typesetter::rasterize_many），其余帧只是取贴图。app 的 root_test::zoom_costs 量的：900×640、中英混排放大到 1.33 倍，
//!   逐帧精确栅格化共 64ms、缩放途中每帧排版加绘制平均 3.1ms；梯子平衡（4 档一倍）共 12ms、激进（24 档）18ms，每帧平均 0.5ms。
//!   纯汉字 82ms → 13 / 19ms，纯英文 55ms → 9 / 15ms；
//! - 画质只在运动中差一点。平衡档缩小不到 2^(1/4) 倍，激进不到 3%，都是三次插值取样（shaders.wgsl 的 sample_moving）；
//!   停下来是精确的。捏合着停住 0.1 秒也换成此刻的字号（梯子以此刻为准，见 app 的 view/zoom.rs）。
//!   不计代价时还有精确档（GlyphZoom::Fine，同日加的）：每帧按此刻的字号、此刻不取整的位置（1/64 像素，见 typeset 的 fine_glyph）
//!   栅格化、原样取，每一帧都是停在那个比例上的字。typeset_test::zoom_sharpness 量的：梯子的锐度 0.81–0.87（掉的几乎全在按小数位置
//!   三次插值上，档距无关），精确档 1.000；GPU 轮廓的上限（微调也按此刻字号做）与精确档只在汉字交叉的笔画上不同（不求并集）。
//!   代价：上面的 1.33 倍滚轮缩放，栅格化共 149ms（激进 7.8ms），最慢一帧 7.3ms；
//! - 也绕开了专利。按档栅格化再缩放取样是老做法（同 mipmap）；按轮廓求覆盖率的那几种做法有专利（Slug、Loop–Blinn 已经放开，
//!   还有几项到 2033 年前后），这条路一项都不碰

use crate::fast_hash::FastMap;
use crate::typeset::{GlyphKey, Typesetter};

pub(crate) const MONO_INITIAL: u32 = 1024;
/// 彩色页每像素 4 字节，又只有 emoji 才用：先开小一点（按需加倍）
pub(crate) const COLOR_INITIAL: u32 = 256;
const MAX: u32 = 4096;
/// 块与块之间留的空隙，双线性采样不会取到邻居
const GAP: u32 = 1;
/// 一段字里没见过的字形有这么多才一批栅格化（见 prefetch）：少了开线程不划算
const PREFETCH_MIN: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tile {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub color: bool,
    /// 位图相对字形原点（取整后）的位置
    pub left: i32,
    pub top: i32,
}

pub(crate) struct Upload {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

/// 按行装块：每行一种高度（向上取到 ROW_STEP 的倍数），行里记着空着的段。
/// 还回来的块当场并进左右的空段，不像按桶装的要等整桶空了才能再用
struct Shelves {
    width: u32,
    height: u32,
    /// 按 y 排
    rows: Vec<Row>,
    /// 占着的面积
    used: u32,
}

struct Row {
    y: u32,
    h: u32,
    /// 空着的段 x0..x1，按 x 排、互不相接
    free: Vec<(u32, u32)>,
}

const ROW_STEP: u32 = 4;

/// 行高的档：矮的按 ROW_STEP，高的按自身的约 1/8 往上取（浪费不到一成多）。
/// 一律按 4 像素分档的话，高分屏（字大，四个相位叠成一块又高四倍）上有五六十档，每档至少一整行，加起来比页面还高
fn row_height(h: u32) -> u32 {
    h.next_multiple_of((h.next_power_of_two() / 8).max(ROW_STEP))
}

impl Shelves {
    fn new(size: u32) -> Self {
        Self { width: size, height: size, rows: Vec::new(), used: 0 }
    }

    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let rh = row_height(h);
        // 同高的行优先；整行都空着的行谁都能用
        let fits = |r: &Row| r.free.iter().position(|&(x0, x1)| x1 - x0 >= w);
        let empty = |r: &Row, width| r.free == [(0, width)];
        let at = self.rows.iter().position(|r| r.h == rh && fits(r).is_some()).or_else(|| {
            self.rows.iter().enumerate().filter(|(_, r)| r.h >= rh && empty(r, self.width)).min_by_key(|(_, r)| r.h).map(|(i, _)| i)
        });
        let i = match at {
            Some(i) => i,
            None => {
                let y = self.rows.last().map_or(0, |r| r.y + r.h);
                if y + rh <= self.height && w <= self.width {
                    self.rows.push(Row { y, h: rh, free: vec![(0, self.width)] });
                    self.rows.len() - 1
                } else {
                    // 开不了新行：塞进高一点、还有空的行里（浪费些高度），不算装满。
                    // 高分屏上字高的档数多，每档一行就能把页面竖着占满，那时页面其实还空着一大半
                    self.rows.iter().enumerate().filter(|(_, r)| r.h >= rh && fits(r).is_some()).min_by_key(|(_, r)| r.h).map(|(i, _)| i)?
                }
            }
        };
        // 整行空着、比要的高出一档以上：切下要的那么高，剩下的另作一行空着（页面缩放途中字高一直在变，不切的话矮字占着高行）
        if empty(&self.rows[i], self.width) && self.rows[i].h >= rh + ROW_STEP {
            let r = &mut self.rows[i];
            let rest = Row { y: r.y + rh, h: r.h - rh, free: vec![(0, self.width)] };
            r.h = rh;
            self.rows.insert(i + 1, rest);
        }
        let row = &mut self.rows[i];
        let k = fits(row)?;
        let x = row.free[k].0;
        row.free[k].0 += w;
        if row.free[k].0 == row.free[k].1 {
            row.free.remove(k);
        }
        self.used += w * h;
        Some((x, row.y))
    }

    fn deallocate(&mut self, x: u32, y: u32, w: u32, h: u32) {
        let i = self.rows.partition_point(|r| r.y < y);
        let row = &mut self.rows[i];
        let k = row.free.partition_point(|&(x0, _)| x0 < x);
        let joins_left = k > 0 && row.free[k - 1].1 == x;
        let joins_right = row.free.get(k).is_some_and(|&(x0, _)| x0 == x + w);
        match (joins_left, joins_right) {
            (true, true) => row.free[k - 1].1 = row.free.remove(k).1,
            (true, false) => row.free[k - 1].1 = x + w,
            (false, true) => row.free[k].0 = x,
            (false, false) => row.free.insert(k, (x, x + w)),
        }
        self.used -= w * h;
        // 整行空了就与上下空着的行并成一行：别的高度的字也能用（页面缩放途中一档档字号换过去，旧字号的行整行整行地空出来）
        if row.free == [(0, self.width)] {
            let empty = |r: &Row| r.free.len() == 1 && r.free[0] == (0, self.width);
            if self.rows.get(i + 1).is_some_and(empty) {
                self.rows[i].h += self.rows.remove(i + 1).h;
            }
            if i > 0 && empty(&self.rows[i - 1]) {
                let h = self.rows.remove(i).h;
                self.rows[i - 1].h += h;
            }
        }
        // 底下空出来的行收掉，新行就能按别的高度开
        while self.rows.last().is_some_and(|r| r.free == [(0, self.width)]) {
            self.rows.pop();
        }
    }

    /// 页面加倍：每行往右多出一截，底下多出新行的地方
    fn grow(&mut self, size: u32) {
        for row in &mut self.rows {
            match row.free.last_mut() {
                Some(last) if last.1 == self.width => last.1 = size,
                _ => row.free.push((self.width, size)),
            }
        }
        self.width = size;
        self.height = size;
    }

    fn clear(&mut self) {
        self.rows.clear();
        self.used = 0;
    }

    /// 不是整行空着的行加起来多高
    fn rows_used(&self) -> u32 {
        self.rows.iter().filter(|r| r.free != [(0, self.width)]).map(|r| r.h).sum()
    }
}

pub(crate) struct Page {
    alloc: Shelves,
    pub size: u32,
    pub pending: Vec<Upload>,
    /// 这一帧有字形放不下（帧结束时整页清空；贴图不必清：旧像素不会再被采样）
    full: bool,
    /// 页面最大边长（MAX 与显卡贴图尺寸上限的较小者）
    limit: u32,
    /// 上次还块之后还占着的面积：挤不挤从这里往上算
    kept: u32,
    /// 这一帧新占的面积、上一帧新占的（见 crowded）
    fresh: u32,
    last_fresh: u32,
}

impl Page {
    fn new(initial: u32) -> Self {
        Self { alloc: Shelves::new(initial), size: initial, pending: Vec::new(), full: false, limit: MAX, kept: 0, fresh: 0, last_fresh: 0 }
    }

    /// 整页都放不下的字形
    fn oversized(&self, w: u32, h: u32) -> bool {
        w + GAP > self.limit || h + GAP > self.limit
    }

    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        loop {
            if let Some(at) = self.alloc.allocate(w + GAP, h + GAP) {
                self.fresh = self.fresh.saturating_add((w + GAP) * (h + GAP));
                return Some(at);
            }
            if self.size >= self.limit {
                self.full = true;
                return None;
            }
            self.size = (self.size * 2).min(self.limit);
            self.alloc.grow(self.size);
        }
    }

    fn free(&mut self, t: &Tile) {
        self.alloc.deallocate(t.x, t.y, t.w + GAP, t.h + GAP);
    }

    /// 到了上限，上次还块之后剩的地方又用掉了一半：该看看哪些块没人用了。
    /// 或者照上一帧新占的再来两帧就没有空行了：页面缩放途中每帧都是新字号（精确档每帧一整屏），等用掉一半再记，
    /// 记的那一帧还要再装一整屏，会在半帧里装满、那一帧缺字。按行算（行里的空段不一定装得下），宁可早记
    /// 刚标记过且只新增了零星字形时，不因各行都留有字形而重复标记。
    fn crowded(&self) -> bool {
        let area = self.size * self.size;
        let rows = self.alloc.rows_used() * self.size;
        let pressure = self.alloc.used > self.kept + area / 64 || self.last_fresh > area / 64;
        self.size >= self.limit && (2 * self.alloc.used > self.kept + area
            || self.last_fresh > 0 && pressure && rows.saturating_add(2 * self.last_fresh) > area)
    }

    fn clear(&mut self) {
        self.alloc.clear();
        self.pending.clear();
        self.kept = 0;
        self.fresh = 0;
    }
}

/// 表里的一个字形
struct Slot {
    tile: Option<Tile>,
    /// 最后一次查到它是第几帧
    seen: u64,
}

pub(crate) struct GlyphAtlas {
    pub mono: Page,
    pub color: Page,
    map: FastMap<GlyphKey, Slot>,
    misses: std::collections::VecDeque<GlyphKey>,
    /// map 前面的一层直接映射：一屏字一帧要查上万次，几乎都是上一帧查过的，整张表又大到放不进一级缓存
    recent: Box<[Option<RecentGlyph>]>,
    /// 清空过或要重新记用到哪些字形的次数：之后先前拿到的块都要重新查
    pub generation: u64,
    /// 第几帧（见 end_frame）
    frame: u64,
    /// 这一帧起查到的字形算用着，帧结束时还掉别的（见 end_frame）
    marking: Option<u64>,
}

type RecentGlyph = (GlyphKey, Option<Tile>);

/// recent 的项数（2 的幂），几十 KB，不超过二级缓存的零头
const RECENT: usize = 1 << 10;

/// 这个字形在 recent 里的位置
#[inline]
fn recent_slot(p: &GlyphKey) -> usize {
    let mix = p.glyph.0 ^ (p.size_bits >> 16) ^ ((p.font.0 as u32) << 11) ^ (u32::from(p.sub_x) << 14) ^ (u32::from(p.sub_y) << 17);
    (mix.wrapping_mul(0x9E37_79B1) >> (32 - RECENT.trailing_zeros())) as usize
}

impl GlyphAtlas {
    pub(crate) fn new() -> Self {
        Self { mono: Page::new(MONO_INITIAL), color: Page::new(COLOR_INITIAL), map: FastMap::default(), misses: Default::default(), recent: vec![None; RECENT].into_boxed_slice(), generation: 0, frame: 0, marking: None }
    }

    /// 贴图随渲染器重建，留在排版缓存里的旧坐标也要作废。
    pub(crate) fn reset(&mut self) {
        *self = Self { generation: self.generation + 1, ..Self::new() };
    }

    /// 显卡的贴图尺寸上限（渲染器每帧告诉它）：页面不加倍到超过它
    pub(crate) fn set_limit(&mut self, limit: u32) {
        self.mono.limit = MAX.min(limit);
        self.color.limit = MAX.min(limit);
    }

    /// 字形所在的块；没有墨迹（空格）或放不下时为 None
    pub(crate) fn glyph(&mut self, p: &GlyphKey, ts: &Typesetter) -> Option<Tile> {
        let slot = recent_slot(p);
        if let Some((k, t)) = &self.recent[slot]
            && k == p
        {
            return *t;
        }
        let t = self.lookup(p, ts);
        self.recent[slot] = Some((*p, t));
        t
    }

    /// 没见过的字形当场栅格化。流式输出开头几秒每秒要栅格化五六百次（不同的字只有一百来个，其余是平滑滚动时竖直 1/4 像素的变体），
    /// 低频的 CPU 上一秒累计几十毫秒。
    ///
    /// 试过没做：按帧给栅格化定预算，超了的先用贴图集里同一个字别的亚像素位置顶一两帧、排到后面的帧再画。
    /// 顶替的那一两帧字会偏最多 3/4 像素，而且偏得各不相同——正好是 1/4 像素变体要消掉的滚动抖动，运动中最显眼。
    /// 改为让同一个字的各个变体共用一次取到的轮廓（见 Typesetter 的 outlines），省掉 CFF 字体解释字符串的那一半，画面不变
    fn lookup(&mut self, p: &GlyphKey, ts: &Typesetter) -> Option<Tile> {
        if let Some(s) = self.map.get_mut(p) {
            s.seen = self.frame;
            return s.tile;
        }
        self.insert(p, ts)
    }

    /// 一段字要用的字形先一起看一遍：没见过的够多（缩放换了档，整段都是新字号）就一批栅格化，分给几个线程（见 Typesetter::rasterize_many），
    /// 之后 glyph 逐个来取时都已经在了。不多的照旧在取的时候一个个画
    pub(crate) fn prefetch(&mut self, keys: &[GlyphKey], ts: &Typesetter) {
        if self.mono.full && self.color.full {
            return;
        }
        let mut fresh = smallvec::SmallVec::<[GlyphKey; 24]>::new();
        let mut seen = FastMap::default();
        for p in keys {
            if self.map.contains_key(p) { continue; }
            if fresh.len() < fresh.inline_size() {
                if fresh.contains(p) { continue; }
            } else {
                if seen.is_empty() {
                    seen.extend(fresh.iter().map(|&key| (key, ())));
                }
                if seen.insert(*p, ()).is_some() { continue; }
            }
            fresh.push(*p);
        }
        if fresh.len() < PREFETCH_MIN {
            return;
        }
        for (p, g) in fresh.iter().zip(ts.rasterize_many(&fresh)) {
            self.store(p, g);
        }
    }

    fn insert(&mut self, p: &GlyphKey, ts: &Typesetter) -> Option<Tile> {
        if self.mono.full && self.color.full {
            return None;
        }
        let g = ts.rasterize(p);
        self.store(p, g)
    }

    // 空字形没有可回收的贴图块，单独限制历史字号和相位的数量。
    fn remember_miss(&mut self, key: GlyphKey) {
        if self.misses.len() == 4096 && let Some(old) = self.misses.pop_front() {
            self.map.remove(&old);
        }
        self.misses.push_back(key);
        self.map.insert(key, Slot { tile: None, seen: self.frame });
    }

    /// 栅格化好的字形装进页里，记下块（画不出、太大的也记下，不再栅格化）
    fn store(&mut self, p: &GlyphKey, g: Option<crate::typeset::RasterizedGlyph>) -> Option<Tile> {
        let Some(g) = g else {
            self.remember_miss(*p);
            return None;
        };
        let page = if g.color { &mut self.color } else { &mut self.mono };
        // 不画，也记下来不再栅格化。算作“装满”的话，整页每帧清空一次，别的字形全跟着重新栅格化
        if page.oversized(g.width, g.height) {
            self.remember_miss(*p);
            return None;
        }
        let (x, y) = page.allocate(g.width, g.height)?;
        page.pending.push(Upload { x, y, w: g.width, h: g.height, data: g.data });
        let tile = Tile { x, y, w: g.width, h: g.height, color: g.color, left: g.left, top: g.top };
        self.map.insert(*p, Slot { tile: Some(tile), seen: self.frame });
        Some(tile)
    }

    /// 帧结束，返回要不要整帧重画（之前拿到的块作废了）：
    /// - 装满了的页清空，下一帧按需重新栅格化。装满之后这一帧再要的字形都没画出来，要补画一帧
    /// - 上一帧开始记了：没查到的字形还掉块。整帧重画时画到的都查过，还掉的都是眼下没在画的
    /// - 挤了：开始记，下一帧整帧重画（缓存着的字都重新查一遍块）
    pub(crate) fn end_frame(&mut self) -> bool {
        // 只看这一帧装满的页：另一页的块还在用，从表里删掉的话会重新栅格化、在没清空的页里再占一块
        let [mono, color] = [&mut self.mono, &mut self.color].map(|page| {
            page.last_fresh = std::mem::take(&mut page.fresh);
            let full = std::mem::take(&mut page.full);
            if full {
                page.clear();
            }
            full
        });
        let cleared = mono || color;
        if cleared {
            self.marking = None;
            self.map.retain(|_, s| match s.tile {
                Some(t) if t.color => !color,
                Some(_) => !mono,
                None => true,
            });
        } else if let Some(since) = self.marking.take() {
            let (mono, color) = (&mut self.mono, &mut self.color);
            self.map.retain(|_, s| match &s.tile {
                Some(t) if s.seen < since => {
                    if t.color { &mut *color } else { &mut *mono }.free(t);
                    false
                }
                _ => true,
            });
            for page in [mono, color] {
                page.kept = page.alloc.used;
            }
            self.recent.fill(None);
        }
        self.frame += 1;
        let mark = !cleared && [&self.mono, &self.color].into_iter().any(Page::crowded);
        if mark {
            self.marking = Some(self.frame);
        }
        if cleared || mark {
            // recent 里的查到了不记帧
            self.recent.fill(None);
            self.generation += 1;
        }
        cleared || mark
    }
}

#[cfg(test)]
impl GlyphAtlas {
    /// 不栅格化，直接在单色页占一块
    fn put(&mut self, p: &GlyphKey, w: u32, h: u32) -> Tile {
        let (x, y) = self.mono.allocate(w, h).expect("放得下");
        let tile = Tile { x, y, w, h, color: false, left: 0, top: 0 };
        self.map.insert(*p, Slot { tile: Some(tile), seen: self.frame });
        tile
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typeset::{FontId, GlyphId};
    use crate::FontSources;

    #[test]
    fn freed_blocks_merge_back_into_their_row() {
        let mut s = Shelves::new(64);
        let at: Vec<_> = (0..3).map(|_| s.allocate(10, 8).unwrap()).collect();
        assert_eq!(at, [(0, 0), (10, 0), (20, 0)]);
        s.deallocate(10, 0, 10, 8);
        s.deallocate(0, 0, 10, 8);
        assert_eq!(s.allocate(20, 7), Some((0, 0)), "左边两块并成一段，高度同一档");
        assert_eq!(s.allocate(9, 13), Some((0, 8)), "别的高度另开一行");
        s.grow(128);
        assert_eq!(s.allocate(90, 8), Some((30, 0)), "加倍之后每行往右接长");
        s.deallocate(0, 8, 9, 13);
        assert_eq!(s.rows.len(), 1, "最底下一行空了就收掉");
        assert_eq!(s.used, 20 * 7 + 10 * 8 + 90 * 8);
    }

    /// 页面缩放途中一档档字号换过去：旧字号的行整行空了并起来、切给新字号，不在只用了一小半时装满
    #[test]
    fn emptied_rows_merge_and_split_for_other_heights() {
        let mut s = Shelves::new(64);
        let a: Vec<_> = (0..6).map(|_| s.allocate(64, 8).unwrap()).collect();
        assert_eq!(s.allocate(64, 20), None, "竖着满了");
        for &(x, y) in &a[1..4] {
            s.deallocate(x, y, 64, 8);
        }
        assert_eq!(s.allocate(64, 20), Some((0, 8)), "空出来的三行并成 24 高，切下 20");
        assert_eq!(s.allocate(64, 4), Some((0, 28)), "剩下的 4 另作一行");
        assert_eq!(s.used, 64 * 8 * 3 + 64 * 20 + 64 * 4);
    }

    #[test]
    fn many_glyph_heights_do_not_fill_the_page() {
        // 高分屏上的字高从几像素到两三百像素（四个相位叠成一块）：按 4 像素一档的话每档一行，行高加起来超过 4096
        let mut s = Shelves::new(4096);
        for h in 4..=300 {
            assert!(s.allocate(40, h).is_some(), "高 {h} 的块放不下，页面只用了 {}", s.used);
        }
        assert!(s.used < 4096 * 4096 / 8);
    }

    #[test]
    fn a_block_goes_into_a_taller_row_when_no_new_row_fits() {
        let mut s = Shelves::new(64);
        assert_eq!(s.allocate(10, 40), Some((0, 0)));
        assert_eq!(s.allocate(10, 20), Some((0, 40)));
        assert_eq!(s.allocate(10, 8), Some((10, 40)), "开不了新行：放进最矮的、放得下的行");
        assert_eq!(s.allocate(60, 8), None, "哪一行都放不下才算满");
    }

    #[test]
    fn fragmented_page_does_not_mark_again_for_one_small_glyph() {
        let mut page = Page::new(1024);
        page.limit = page.size;
        for _ in 0..16 {
            assert!(page.alloc.allocate(1024, 64).is_some());
        }
        for y in (0..1024).step_by(64) {
            page.alloc.deallocate(64, y, 960, 64);
        }
        page.kept = page.alloc.used;
        assert!(page.alloc.allocate(8, 8).is_some());
        page.last_fresh = 64;
        assert!(!page.crowded());
        page.last_fresh = 1024 * 64;
        assert!(page.crowded());
    }

    #[test]
    fn empty_glyph_cache_is_bounded() {
        let mut a = GlyphAtlas::new();
        for g in 0..8192 {
            a.store(&GlyphKey { font: FontId(0), glyph: GlyphId(g), size_bits: 0, sub_x: 0, sub_y: 0 }, None);
        }
        assert_eq!(a.map.len(), 4096);
        assert!(a.map.keys().all(|k| k.glyph.0 >= 4096));
    }

    #[test]
    fn glyphs_not_drawn_in_the_marked_frame_give_their_blocks_back() {
        let ts = Typesetter::new(FontSources::default());
        let mut a = GlyphAtlas::new();
        a.mono.limit = MONO_INITIAL;
        let key = |g| GlyphKey { font: FontId(0), glyph: GlyphId(g), size_bits: 0, sub_x: 0, sub_y: 0 };
        // 63 + GAP = 64：一页 16×16 块，过半就挤
        let tiles: Vec<_> = (0..140).map(|g| a.put(&key(g), 63, 63)).collect();
        let generation = a.generation;
        assert!(a.end_frame(), "挤了：整帧重画，记下用到的字形");
        assert_eq!(a.generation, generation + 1, "缓存着的字要重新查块");
        for g in 0..10 {
            assert_eq!(a.glyph(&key(g), &ts), Some(tiles[g as usize]), "用着的块原地不动");
        }
        assert!(!a.end_frame(), "还块不作废留下的块");
        assert_eq!(a.map.len(), 10);
        assert_eq!(a.mono.alloc.used, 10 * 64 * 64);
        assert_eq!(a.generation, generation + 1);
        assert!(!a.end_frame(), "宽裕了不再记");
    }
}
