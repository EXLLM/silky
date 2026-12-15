//! 字形栅格化要的：字形键、栅格化的结果、轮廓缓存、微调（hinting）与它的缓存。

use std::hash::Hash;
use std::sync::Arc;

use cosmic_text::skrifa::instance::{Location, Size as FontSize};
use cosmic_text::skrifa::outline::{Engine, GlyphStyles, HintingInstance, HintingOptions, OutlineGlyphCollection, OutlineGlyphFormat, SmoothMode, Target};

use crate::glyph_raster::Outline;

use super::*;

/// 栅格化一个字形的参数
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GlyphKey {
    pub font: FontId,
    pub glyph: GlyphId,
    /// 设备像素字号（f32 的位）
    pub size_bits: u32,
    /// 水平亚像素位置：0..SUBPIXEL_STEPS
    pub sub_x: u8,
    /// 竖直亚像素位置（往下 n/4 像素）：0..SUBPIXEL_STEPS。平时都是 0（字按整像素行绘制），
    /// 只有 Pane::with_glyph_shift 里平移着的字才用到。ALL_PHASES 为四个位置都在一张里（见 Outline::rasterize_phases）。
    /// 带 FINE 时 sub_x、sub_y 都按 1/FINE_STEPS 像素计（见 fine_glyph）
    pub sub_y: u8,
}

/// GlyphKey::sub_y 带上它：亚像素位置按 1/FINE_STEPS 像素计，x、y 都是。页面缩放的“精确”档（GlyphZoom::Fine）用：
/// 字每帧按此刻的字号、此刻不取整的位置栅格化，块按整像素原样取，不重新取样
pub(crate) const FINE: u8 = 0x80;

/// FINE 时一个像素分几档：位置的误差不到 1/128 像素
pub(crate) const FINE_STEPS: u8 = 64;

/// 按此刻不取整的位置（设备像素）取字形：(键, 取整后的原点)。亚像素的零头由栅格化把轮廓往右、往下挪
pub(crate) fn fine_glyph(font: FontId, glyph: GlyphId, size_bits: u32, x: f32, y: f32) -> (GlyphKey, f32, f32) {
    let n = f32::from(FINE_STEPS);
    let split = |v: f32| {
        let q = (v * n).round() / n;
        let floor = q.floor();
        (floor, (((q - floor) * n) as u8).min(FINE_STEPS - 1))
    };
    let ((fx, sx), (fy, sy)) = (split(x), split(y));
    (GlyphKey { font, glyph, size_bits, sub_x: sx, sub_y: FINE | sy }, fx, fy)
}

/// GlyphKey::subpixel_y：竖直的各个亚像素位置合成一张高 SUBPIXEL_STEPS 倍的位图
pub(crate) const ALL_PHASES: u8 = SUBPIXEL_STEPS;

/// 相位在最后 1/4 像素内还要插到下一整行，给移入的底边留足一行。
pub(crate) fn phased_height(rows: u32) -> u32 {
    rows.div_ceil(u32::from(ALL_PHASES)) + 1
}

/// 水平亚像素的档数（1/4 像素）
pub const SUBPIXEL_STEPS: u8 = 4;

/// 栅格化结果：位图相对字形原点（基线、取整后的 x）的位置与像素
pub struct RasterizedGlyph {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// 单色为 1 字节 alpha，彩色为非预乘的 RGBA
    pub data: Vec<u8>,
    pub color: bool,
}

/// 最近取过的字形轮廓（见 glyph_raster::Outline），按（字体、字形、字号）。平滑滚动时同一个字的几个竖直 1/4 像素位置
/// 在相邻几帧里先后要到：流式输出的头几秒，每个字平均要栅格化五次。只留最近的：两代轮换，每代 OUTLINE_KEEP 个
#[derive(Default)]
pub(super) struct OutlineCache {
    pub(super) curr: crate::fast_hash::FastMap<OutlineKey, Arc<Outline>>,
    pub(super) prev: crate::fast_hash::FastMap<OutlineKey, Arc<Outline>>,
}

pub(super) type OutlineKey = (FontId, u32, u32);

/// 每代留几个轮廓（汉字一个约 4 KB，两代封顶约 1 MB）
pub(super) const OUTLINE_KEEP: usize = 128;

impl OutlineCache {
    pub(super) fn get(&mut self, key: OutlineKey) -> Option<Arc<Outline>> {
        if let Some(o) = self.curr.get(&key) {
            return Some(o.clone());
        }
        let o = self.prev.remove(&key)?;
        self.insert(key, o.clone());
        Some(o)
    }

    pub(super) fn insert(&mut self, key: OutlineKey, o: Arc<Outline>) {
        if self.curr.len() >= OUTLINE_KEEP {
            self.prev = std::mem::take(&mut self.curr);
        }
        self.curr.insert(key, o);
    }
}

/// 字形轮廓要不要按像素网格微调（hinting）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TextHinting {
    /// 轮廓原样
    None,
    /// 只在竖直方向对齐（FreeType 的 light，即 fontconfig 的 hintslight；DirectWrite 的 natural 也只调竖直方向）：
    /// 横笔、x 高度、大写高度、基线落到整像素行上，横向一点不动——字宽、字距、横向 1/4 像素的定位都不受影响。
    /// 不对齐时一条 1.3 像素粗的横笔常常压在两行上，各涂一半灰；汉字横笔多，小字号上糊成一片
    Light,
}

impl TextHinting {
    /// 默认对齐；SILKY_TEXT_HINTING=none 关掉（对照用）
    pub(super) fn from_env() -> Self {
        match std::env::var("SILKY_TEXT_HINTING").as_deref() {
            Ok("none" | "off" | "0") => Self::None,
            _ => Self::Light,
        }
    }
}

/// 超过这个字号（设备像素）不再对齐：半个像素的取整不到大写高度的 1.5%，看不出更清楚，
/// 大字（标题、高密度屏上的正文）保留字体原本的比例
pub(super) const HINT_MAX_PPEM: f32 = 48.0;

/// 每个字体选哪套对齐
#[derive(Clone)]
pub(super) enum HintEngine {
    /// TrueType 轮廓：自动对齐（autohinter）。按字形实测横笔与蓝区（基线、x 高度、大写高度），拉丁、汉字各有一套；
    /// 字号不取整、只动竖直方向，所有 TrueType 字体效果一致（不像字节码那样各字体各有脾气，按整数字号缩放还会让字宽与排版对不上）
    Auto(GlyphStyles),
    /// PostScript（CFF / CFF2，思源黑体 / Noto Sans CJK 就是）：字体自带的提示（横竖笔的 stem hint、蓝区），本来就只调竖直方向
    Interpreter,
    /// 少数老字体的字形要靠字节码拼出来（FreeType 的 tricky 字体），不跑就是乱的：照 skrifa 的要求按单色目标跑
    Tricky,
}

impl HintEngine {
    pub(super) fn of(outlines: &OutlineGlyphCollection) -> Self {
        match outlines.format() {
            Some(OutlineGlyphFormat::Glyf) if outlines.require_interpreter() => Self::Tricky,
            Some(OutlineGlyphFormat::Glyf) => Self::Auto(GlyphStyles::new(outlines)),
            _ => Self::Interpreter,
        }
    }
}

/// 网格对齐的实例，按（字体、设备像素字号）。建一个要跑一遍字体的控制程序或量一遍蓝区（几十微秒到一两毫秒），
/// 同一字号的字都用它
#[derive(Default)]
pub(super) struct HinterCache {
    order: std::collections::VecDeque<(FontId, u32)>,
    pub(super) instances: crate::fast_hash::FastMap<(FontId, u32), Option<HintingInstance>>,
    /// 每个字体一份：选哪套对齐、自动对齐要的字形分类（哪个字形属于哪种文字，扫一遍字符表）
    pub(super) engines: crate::fast_hash::FastMap<FontId, HintEngine>,
}

/// 实例最多留这么多（字体 × 字号）：界面上同时在用的远少于此，满了逐个替换
pub(super) const HINTER_KEEP: usize = 64;

impl HinterCache {
    pub(super) fn get(&mut self, id: FontId, location: &Location, outlines: &OutlineGlyphCollection, size: f32) -> Option<&HintingInstance> {
        let key = (id, size.to_bits());
        if self.instances.contains_key(&key) {
            if self.order.back() != Some(&key) {
                if let Some(pos) = self.order.iter().position(|&k| k == key) {
                    self.order.remove(pos);
                }
                self.order.push_back(key);
            }
        } else {
            if self.instances.len() >= HINTER_KEEP && let Some(old) = self.order.pop_front() {
                self.instances.remove(&old);
            }
            self.order.push_back(key);
            let light = Target::Smooth { mode: SmoothMode::Light, symmetric_rendering: true, preserve_linear_metrics: true };
            let options = match self.engines.entry(id).or_insert_with(|| HintEngine::of(outlines)) {
                HintEngine::Auto(styles) => HintingOptions { engine: Engine::Auto(Some(styles.clone())), target: light },
                HintEngine::Interpreter => HintingOptions { engine: Engine::Interpreter, target: light },
                HintEngine::Tricky => HintingOptions { engine: Engine::Interpreter, target: Target::Mono },
            };
            let instance = HintingInstance::new(outlines, FontSize::new(size), location, options).ok();
            self.instances.insert(key, instance);
        }
        self.instances.get(&key)?.as_ref()
    }
}
