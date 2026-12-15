//! 外观表：样式里的外观解出颜色、换成设备像素，一种一条。会过渡的节点各有自己的几条，过渡途中只改表、不动图元

use crate::flat::{FlatLayer, FlatPaint};
use crate::*;

use crate::motion::Look;
use crate::style::*;
use crate::FastMap;

/// 一条是从哪来的：换主题、换缩放时照着重算
#[derive(Clone, Copy, PartialEq, Debug)]
enum Src {
    None,
    Box(Paint),
    Shadow(Shadow, f32),
    Ink(Ink),
    Faded(Ink, u8),
    /// 某个节点自己的（由它自己写）
    Own,
}

pub(crate) struct Paints {
    src: Vec<Src>,
    boxes: FastMap<[u32; 8], u32>,
    shadows: FastMap<[u32; 6], u32>,
    inks: FastMap<u16, u32>,
    faded: FastMap<(u16, u8), u32>,
    free: FastMap<u32, Vec<u32>>,
}

/// 彩色字形用的一条：不透明的白
pub(crate) const WHITE: u32 = 1;

pub(crate) fn rgba(c: Hsl) -> [f32; 4] {
    Srgba::from(c).to_array()
}

pub(crate) fn color(palette: &[Hsl], ink: Ink) -> Hsl {
    palette.get(usize::from(ink.0)).copied().unwrap_or_default()
}

/// 外观解出颜色
pub(crate) fn look(palette: &[Hsl], p: &Paint, ink: Ink) -> Look {
    let c = |i| color(palette, i);
    Look { fill: c(p.fill), fill2: c(p.fill2), stroke: c(p.stroke), opacity: p.opacity, ink: c(ink) }
}

pub(crate) fn box_entry(p: &Paint, l: &Look, scale: f32) -> FlatPaint {
    FlatPaint {
        fill: rgba(l.fill),
        fill2: rgba(l.fill2),
        stroke: rgba(l.stroke),
        border: p.border.map(|v| v * scale),
        radii: [p.radius * scale; 4],
        gradient: [p.angle, 0.0, 1.0, 0.0],
    }
}

pub(crate) fn shadow_entry(s: &Shadow, radius: f32, c: Hsl, scale: f32) -> FlatPaint {
    FlatPaint {
        fill: rgba(c),
        fill2: [s.dx * scale, s.dy * scale, s.blur.max(0.0) * scale, s.spread * scale],
        stroke: [0.0; 4],
        border: [f32::from(u8::from(s.outer)), 0.0, 0.0, 0.0],
        radii: [(radius + s.spread).max(0.0) * scale; 4],
        gradient: [0.0; 4],
    }
}

pub(crate) fn ink_entry(c: Hsl) -> FlatPaint {
    FlatPaint { fill: rgba(c), ..bytemuck::Zeroable::zeroed() }
}

impl Paints {
    pub fn new(table: &mut Vec<FlatPaint>) -> Self {
        table.clear();
        table.push(bytemuck::Zeroable::zeroed());
        table.push(FlatPaint { fill: [1.0; 4], ..bytemuck::Zeroable::zeroed() });
        Self { src: vec![Src::None, Src::None], boxes: FastMap::default(), shadows: FastMap::default(), inks: FastMap::default(), faded: FastMap::default(), free: FastMap::default() }
    }

    fn push(&mut self, layer: &mut FlatLayer, src: Src, p: FlatPaint) -> u32 {
        // 让出来的单条（各节点自己的至少两条，不会混）。就地换的要记下来，渲染器才会重传
        if let Some(i) = self.free.get_mut(&1).and_then(Vec::pop) {
            layer.set_paint(i, p);
            self.src[i as usize] = src;
            return i;
        }
        let table = &mut layer.paints;
        table.push(p);
        self.src.push(src);
        table.len() as u32 - 1
    }

    pub fn of_box(&mut self, layer: &mut FlatLayer, palette: &[Hsl], p: &Paint, scale: f32) -> u32 {
        let mut key = [0u32; 8];
        key[0] = u32::from(p.fill.0) | u32::from(p.fill2.0) << 16;
        key[1] = u32::from(p.stroke.0);
        key[2] = p.angle.to_bits();
        for (k, v) in p.border.iter().enumerate() {
            key[3 + k] = v.to_bits();
        }
        key[7] = p.radius.to_bits();
        if let Some(&i) = self.boxes.get(&key) {
            return i;
        }
        let i = self.push(layer, Src::Box(*p), box_entry(p, &look(palette, p, Ink::NONE), scale));
        self.boxes.insert(key, i);
        i
    }

    pub fn of_shadow(&mut self, layer: &mut FlatLayer, palette: &[Hsl], s: &Shadow, radius: f32, scale: f32) -> u32 {
        let key = [
            u32::from(s.ink.0) | (u32::from(s.outer) << 16),
            s.dx.to_bits(),
            s.dy.to_bits(),
            s.blur.to_bits(),
            s.spread.to_bits(),
            radius.to_bits(),
        ];
        if let Some(&i) = self.shadows.get(&key) {
            return i;
        }
        let i = self.push(layer, Src::Shadow(*s, radius), shadow_entry(s, radius, color(palette, s.ink), scale));
        self.shadows.insert(key, i);
        i
    }

    pub fn of_ink(&mut self, layer: &mut FlatLayer, palette: &[Hsl], ink: Ink) -> u32 {
        if let Some(&i) = self.inks.get(&ink.0) {
            return i;
        }
        let i = self.push(layer, Src::Ink(ink), ink_entry(color(palette, ink)));
        self.inks.insert(ink.0, i);
        i
    }

    pub fn of_faded(&mut self, layer: &mut FlatLayer, palette: &[Hsl], ink: Ink, alpha: u8) -> u32 {
        let q = alpha >> 3;
        if let Some(&i) = self.faded.get(&(ink.0, q)) {
            return i;
        }
        let c = if ink.0 == 0 { Hsl { l: 1.0, ..Hsl::BLACK } } else { color(palette, ink) };
        let scale = f32::from(q * 8 + (q >> 2)) / 255.0;
        let i = self.push(layer, Src::Faded(ink, q), ink_entry(Hsl { a: c.a * scale, ..c }));
        self.faded.insert((ink.0, q), i);
        i
    }

    /// 连着的 n 条，给一个节点自己用
    pub fn own(&mut self, table: &mut Vec<FlatPaint>, n: u32) -> u32 {
        if let Some(i) = self.free.get_mut(&n).and_then(Vec::pop) {
            return i;
        }
        let i = table.len() as u32;
        table.resize(table.len() + n as usize, bytemuck::Zeroable::zeroed());
        self.src.resize(table.len(), Src::Own);
        i
    }

    pub fn release(&mut self, (at, n): (u32, u32)) {
        if n > 0 {
            self.free.entry(n).or_default().push(at);
        }
    }

    /// 颜色的编号从头来了：之后的外观都另起，原来的让出来
    pub fn forget(&mut self) {
        for (i, s) in self.src.iter_mut().enumerate().skip(WHITE as usize + 1) {
            if !matches!(s, Src::None | Src::Own) {
                *s = Src::None;
                self.free.entry(1).or_default().push(i as u32);
            }
        }
        self.boxes.clear();
        self.shadows.clear();
        self.inks.clear();
        self.faded.clear();
    }

    /// 换了主题、换了缩放：除了各节点自己的，全部重算
    pub fn recompute(&mut self, table: &mut [FlatPaint], palette: &[Hsl], scale: f32) {
        for (src, e) in self.src.iter().zip(table) {
            match src {
                Src::None | Src::Own => {}
                Src::Box(p) => *e = box_entry(p, &look(palette, p, Ink::NONE), scale),
                Src::Shadow(s, r) => *e = shadow_entry(s, *r, color(palette, s.ink), scale),
                Src::Ink(i) => *e = ink_entry(color(palette, *i)),
                Src::Faded(i, q) => {
                    let c = if i.0 == 0 { Hsl { l: 1.0, ..Hsl::BLACK } } else { color(palette, *i) };
                    let s = f32::from(q * 8 + (q >> 2)) / 255.0;
                    *e = ink_entry(Hsl { a: c.a * s, ..c });
                }
            }
        }
    }
}
