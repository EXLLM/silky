//! 文字系统锁里的状态：字体库、缓存，整形、折行、栅格化的实际工作。

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use cosmic_text::skrifa::instance::{Location, Size as FontSize};
use cosmic_text::skrifa::outline::{DrawSettings, OutlinePen};
use cosmic_text::skrifa::{FontRef, MetadataProvider, Tag};
use cosmic_text::{fontdb, Attrs, AttrsList, Family, FontSystem, ShapeLine, Shaping};
use smallvec::SmallVec;

use crate::font_reserve::Reserve;
use crate::geometry::*;
use crate::glyph_raster::Outline;
use crate::font::{Typeface, Slant, Weight, RunStyle, UI_FAMILY};
use crate::Str;

use super::*;

pub(super) struct State {
    pub(super) fs: FontSystem,
    pub(super) fonts: Vec<FontInfo>,
    pub(super) by_face: HashMap<(fontdb::ID, u16), FontId>,
    pub(super) default_attrs: HashMap<Option<FontId>, AttrsList>,
    pub(super) resolved: crate::fast_hash::FastMap<Typeface, FontId>,
    pub(super) ui_family: String,
    /// 汉字用的字体族，见 State::cjk_of
    pub(super) cjk_default: Option<FontId>,
    pub(super) cjk_family: Option<String>,
    pub(super) cjk_fonts: HashMap<FontId, Option<FontId>>,
    /// 还没放进字体库的字体
    pub(super) reserve: Reserve,
    pub(super) lines: LineCache,
    pub(super) outlines: OutlineCache,
    pub(super) hinting: TextHinting,
    pub(super) hinters: HinterCache,
    pub(super) emoji_rasterizer: Option<EmojiRasterizer>,
}

impl State {
    pub(super) fn resolve(&mut self, font: &Typeface) -> FontId {
        if let Some(&id) = self.resolved.get(font) {
            return id;
        }
        let family = if font.family.as_str() == UI_FAMILY { self.ui_family.clone() } else { font.family.to_string() };
        let weight = weight_of(font.weight);
        let style = style_of(font.style);
        self.reserve.adopt(&family, &mut self.fs);
        let query = |db: &fontdb::Database, fam: Family| db.query(&fontdb::Query { families: &[fam], weight, stretch: fontdb::Stretch::Normal, style });
        let db = self.fs.db();
        let face = query(db, Family::Name(&family))
            .or_else(|| query(db, Family::Name(&self.ui_family)))
            .or_else(|| query(db, Family::SansSerif))
            .or_else(|| db.faces().next().map(|f| f.id));
        let id = match face {
            Some(face) => self.font_for_face(face, weight),
            None => FontId(usize::MAX),
        };
        if self.resolved.len() >= 1024 {
            self.resolved.clear();
        }
        self.resolved.insert(font.clone(), id);
        id
    }

    /// id 这种字体里的汉字该用哪个字体。cosmic-text 回退时只看字重完全相同的候选（Android 的回退表还是空的）：
    /// 系统里的中文字体大多只有常规体，中等、粗体的字就落到字重碰巧相同、只收了部分汉字的字体上，
    /// 同一段话甚至同一个词里字形混杂，常规体也会取到字体库里排第一的日文字面。这里直接按段指定字体，字重取它有的最接近的。
    /// 字体本身就有汉字（用户选了中文字体）时不管
    pub(super) fn cjk_of(&mut self, id: FontId) -> Option<FontId> {
        let family = self.cjk_family.clone()?;
        if let Some(&c) = self.cjk_fonts.get(&id) {
            return c;
        }
        let info = self.fonts.get(id.0)?;
        let (db_id, weight, style) = (info.db_id, info.weight, info.style);
        let covers = self.fs.get_font(db_id, weight).is_some_and(|f| skrifa_ref(self.fs.db(), &f).is_some_and(|r| r.charmap().map('的').is_some()));
        let c = (!covers).then(|| {
            self.resolve(&Typeface { family: family.into(), weight: Weight(f32::from(weight.0)), style })
        });
        self.cjk_fonts.insert(id, c);
        c
    }

    pub(super) fn font_for_face(&mut self, face: fontdb::ID, weight: fontdb::Weight) -> FontId {
        if let Some(&id) = self.by_face.get(&(face, weight.0)) {
            return id;
        }
        // 不是可变字体时字重由字面本身决定：同一个字面只登记一次
        let (fam, face_weight, style) = match self.fs.db().face(face) {
            Some(f) => (f.families.first().map_or_else(String::new, |(n, _)| n.clone()), f.weight, f.style),
            None => (String::new(), weight, fontdb::Style::Normal),
        };
        let font = self.fs.get_font(face, weight);
        let index = self.fs.db().face(face).map_or(0, |f| f.index);
        let sk = font.as_ref().and_then(|f| FontRef::from_index(f.data(), index).ok());
        let variable = sk.as_ref().is_some_and(|f| !f.axes().is_empty());
        let actual_weight = if sk.as_ref().is_some_and(|f| f.axes().get_by_tag(Tag::new(b"wght")).is_some()) { weight } else { face_weight };
        if actual_weight != weight
            && let Some(&id) = self.by_face.get(&(face, actual_weight.0))
        {
            self.by_face.insert((face, weight.0), id);
            return id;
        }
        let weight = actual_weight;
        let (ascent, descent) = font.as_ref().map_or((0.8, 0.2), |f| {
            let m = f.metrics();
            let upem = f32::from(m.units_per_em.max(1));
            (m.ascent / upem, (-m.descent).abs() / upem)
        });
        let has = |t: &[u8; 4]| sk.as_ref().is_some_and(|f| f.table_data(Tag::new(t)).is_some());
        let emoji = fam.to_ascii_lowercase().contains("emoji") || has(b"CBDT") || has(b"COLR") || has(b"sbix");
        let colr_only = emoji
            && sk.as_ref().and_then(|f| f.table_data(Tag::new(b"COLR"))).and_then(|t| t.as_bytes().get(..2).map(|v| u16::from_be_bytes([v[0], v[1]]))).is_some_and(|v| v >= 1)
            && !has(b"CBDT")
            && !has(b"sbix");
        // 与 cosmic_text::Font::new 整形时用的位置一致
        let location = sk.as_ref().map_or_else(Location::default, |f| f.axes().location([(Tag::new(b"wght"), f32::from(weight.0))]));
        let style = match style {
            fontdb::Style::Normal => Slant::Normal,
            fontdb::Style::Italic => Slant::Italic,
            fontdb::Style::Oblique => Slant::Oblique,
        };
        let id = FontId(self.fonts.len());
        self.fonts.push(FontInfo { db_id: face, weight, family: fam, style, emoji, colr_only, font, index, location, variable, ascent, descent });
        self.by_face.insert((face, weight.0), id);
        id
    }

    pub(super) fn line_shape(&mut self, s: &str, font_size: Px, runs: &[(usize, FontId)]) -> Arc<LineShape> {
        let size = font_size.0.to_bits();
        let hash = line_hash(s, size, runs);
        if let Some(hit) = self.lines.get(hash, s, size, runs) {
            return hit.1;
        }
        let (l, first) = if s.len() > SEGMENT_MIN && !has_rtl(s) {
            let (l, first) = self.shape_segmented(s, font_size, runs);
            (l, Some(first))
        } else {
            (self.shape(s, font_size, runs), None)
        };
        let shape = Arc::new(l);
        let owned = Str::new(s);
        let cost = shape.cache_cost();
        let e = Entry { text: owned, font_size: size, runs: runs.iter().copied().collect(), hash, shape: shape.clone(), used: 0, cost, first };
        self.lines.insert(e);
        shape
    }

    /// 整形 text 里 range 这一段，连同这段文字一起交出去：缓存里有的话给的是缓存存着的那份，不再分配
    pub(super) fn paragraph_shape(&mut self, text: &Str, range: Range<usize>, font_size: Px, runs: &[(usize, FontId)]) -> (Str, Arc<LineShape>) {
        let s = &text.as_str()[range.clone()];
        let size = font_size.0.to_bits();
        let hash = line_hash(s, size, runs);
        if let Some(hit) = self.lines.get(hash, s, size, runs) {
            return hit;
        }
        let (l, first) = if s.len() > SEGMENT_MIN && !has_rtl(s) {
            let (l, first) = self.shape_segmented(s, font_size, runs);
            (l, Some(first))
        } else {
            (self.shape(s, font_size, runs), None)
        };
        let shape = Arc::new(l);
        let owned: Str = if range.len() == text.len() { text.clone() } else { s.to_owned().into() };
        let cost = shape.cache_cost();
        let e = Entry { text: owned.clone(), font_size: size, runs: runs.iter().copied().collect(), hash, shape: shape.clone(), used: 0, cost, first };
        self.lines.insert(e);
        (owned, shape)
    }

    /// 长段落按可断行处切成约 SEGMENT_TARGET 字节的几段，各段单独整形，再按顺序拼起来。
    /// 流式输出时段落每帧都在变长：整段重新整形几千字要好几毫秒。同一段落上一个版本还在缓存里的话（按第一段的键找），
    /// 两边切点相同、文字与字体也相同的那些段直接搬它的字形，只整形后面的：结果与从头分段整形逐个字节相同。
    /// 断行处两侧没有连字，拼接结果与整段整形的差别只在断行处的字距调整。
    /// 另外返回第一段的键：同一段落变长后的各版本都一样（见 LineCache::lineage）
    pub(super) fn shape_segmented(&mut self, s: &str, font_size: Px, runs: &[(usize, FontId)]) -> (LineShape, u64) {
        let mut cuts: SmallVec<[usize; 32]> = SmallVec::new();
        let mut start = 0usize;
        for (i, _) in unicode_linebreak::linebreaks(s) {
            if i < s.len() && i - start >= SEGMENT_TARGET {
                cuts.push(i);
                start = i;
            }
        }
        cuts.push(s.len());
        let first = line_hash(&s[..cuts[0]], font_size.0.to_bits(), &slice_runs(runs, 0, cuts[0]));
        let mut out = LineShape { size: font_size, len: s.len(), ..Default::default() };
        let mut x = Px(0.0);
        let mut start = 0usize;
        let mut done = 0usize;
        if let Some(prev) = self.lines.version(first).filter(|p| p.shape.size == font_size) {
            let same = common_prefix(prev.text.as_str(), s).min(runs_agree(&prev.runs, runs));
            let p = &prev.shape;
            done = cuts.iter().zip(&p.cuts).take_while(|&(&c, &(pc, _))| c == pc && c <= same).count();
            if done > 0 {
                let (end, w) = p.cuts[done - 1];
                // 字形按字节位置排列：前 done 段的字形就是字节位置在 end 之前的那些
                let n = p.stamps.partition_point(|g| g.byte < end);
                out.stamps.extend_from_slice(&p.stamps[..n]);
                out.faces = p.faces.clone();
                (out.ascent, out.descent) = (p.ascent, p.descent);
                out.cuts.extend_from_slice(&p.cuts[..done]);
                (x, start) = (w, end);
            }
        }
        let mut cursor = RunCursor::default();
        for &end in &cuts[done..] {
            let seg_runs = cursor.slice(runs, start, end);
            let l = self.shape(&s[start..end], font_size, &seg_runs);
            if start == 0 {
                (out.ascent, out.descent) = (l.ascent, l.descent);
            }
            // 这一段的字体下标换成整行的
            let faces: SmallVec<[u16; 2]> = l.faces.iter().map(|&f| face_index(&mut out.faces, f)).collect();
            out.stamps.extend(l.stamps.iter().map(|g| Stamp { at: Point::new(g.at.x + x, g.at.y), byte: g.byte + start, face: faces[usize::from(g.face)], ..*g }));
            x += l.width;
            out.cuts.push((end, x));
            start = end;
        }
        out.width = x;
        (out, first)
    }

    pub(super) fn shape(&mut self, text: &str, font_size: Px, runs: &[(usize, FontId)]) -> LineShape {
        let since = crate::renderer::profile::work_start();
        #[cfg(test)]
        {
            self.lines.shaped_bytes += text.len();
        }
        let out = self.shape_uncached(text, font_size, runs);
        crate::renderer::profile::work(crate::renderer::profile::Work::Shape, since);
        out
    }

    /// 纯可打印 ASCII 单段快速路径：直接查主字体的 charmap 与 advance，跳过 cosmic-text 的 bidi/fallback/harfrust 开销
    fn shape_ascii(&self, text: &str, font_size: Px, primary: Option<FontId>, ascent: f32, descent: f32) -> Option<LineShape> {
        let id = primary?;
        let info = self.fonts.get(id.0)?;
        if info.emoji {
            return None;
        }
        let font_data = info.font.as_ref()?.data();
        let font_ref = FontRef::from_index(font_data, info.index).ok()?;
        let charmap = font_ref.charmap();
        let metrics = font_ref.glyph_metrics(FontSize::new(1.0), &info.location);
        let fs = font_size.0;
        let mut stamps = Vec::with_capacity(text.len());
        let mut x = 0.0f32;
        for (byte, b) in text.bytes().enumerate() {
            let gid = charmap.map(b as char)?;
            let adv = metrics.advance_width(gid)?;
            stamps.push(Stamp {
                glyph: GlyphId(gid.to_u32()),
                at: Point::new(Px(x), Px(0.0)),
                byte,
                face: 0,
                emoji: false,
            });
            x += adv * fs;
        }
        let mut faces = SmallVec::new();
        faces.push(id);
        Some(LineShape {
            size: font_size,
            width: Px(x),
            ascent: Px(ascent * fs),
            descent: Px(descent * fs),
            len: text.len(),
            stamps,
            faces,
            ..Default::default()
        })
    }

    pub(super) fn shape_uncached(&mut self, text: &str, font_size: Px, runs: &[(usize, FontId)]) -> LineShape {
        let fs = font_size.0;
        let primary = runs.first().map(|r| r.1).filter(|id| id.0 < self.fonts.len());
        let (ascent, descent) = primary.map_or((0.8, 0.2), |id| (self.fonts[id.0].ascent, self.fonts[id.0].descent));
        if text.is_empty() {
            return LineShape { size: font_size, ascent: Px(ascent * fs), descent: Px(descent * fs), ..Default::default() };
        }
        let is_ascii = text.is_ascii();
        let ascii_simple = is_ascii && runs.len() <= 1 && text.bytes().all(|b| (0x20..0x7f).contains(&b));
        if ascii_simple && let Some(line) = self.shape_ascii(text, font_size, primary, ascent, descent) {
            return line;
        }
        let mut cjk_spans: SmallVec<[(Range<usize>, FontId); 4]> = SmallVec::new();
        if self.cjk_family.is_some() && !is_ascii {
            let mut at = 0usize;
            for &(len, id) in runs {
                let r = at..(at + len).min(text.len());
                at += len;
                let Some(cjk_id) = self.cjk_of(id) else { continue };
                let mut open: Option<usize> = None;
                for (i, c) in text[r.clone()].char_indices() {
                    let i = r.start + i;
                    match (is_cjk(c), open) {
                        (true, None) => open = Some(i),
                        (false, Some(s)) => {
                            cjk_spans.push((s..i, cjk_id));
                            open = None;
                        }
                        _ => {}
                    }
                }
                if let Some(s) = open {
                    cjk_spans.push((s..r.end, cjk_id));
                }
            }
        }
        if !is_ascii {
            // 汉字已按段指定了字体：那个字体里有的不用查。没有的照样找一个有的放进字体库（扩展区的字中文字体大多没有，
            // iOS 的苹方没有谚文），不然字体库里谁都没有，画成缺字方框
            if self.cjk_default.is_none() && let Some(family) = self.cjk_family.clone() {
                self.cjk_default = Some(self.resolve(&Typeface { family: family.into(), weight: Weight(400.0), style: Slant::Normal }));
            }
            let font = self.cjk_default.and_then(|id| self.fonts.get(id.0));
            let map = std::cell::OnceCell::new();
            self.reserve.cover_text(text, &mut self.fs, &ScriptFallback, |c| {
                is_cjk(c) && map.get_or_init(|| {
                    let f = font?;
                    Some(FontRef::from_index(f.font.as_ref()?.data(), f.index).ok()?.charmap())
                }).as_ref().is_some_and(|m| m.map(c).is_some())
            });
        }
        fn attrs_for(fonts: &[FontInfo], id: FontId) -> Option<(&str, fontdb::Weight, fontdb::Style)> {
            let f = fonts.get(id.0)?;
            let style = match f.style {
                Slant::Normal => fontdb::Style::Normal,
                Slant::Italic => fontdb::Style::Italic,
                Slant::Oblique => fontdb::Style::Oblique,
            };
            Some((f.family.as_str(), f.weight, style))
        }
        let single_default = cjk_spans.is_empty() && (runs.is_empty() || (runs.len() == 1 && primary == Some(runs[0].1)));
        let built_list;
        let list = if single_default {
            if !self.default_attrs.contains_key(&primary) {
                let default = primary.and_then(|id| attrs_for(&self.fonts, id)).unwrap_or(("sans-serif", fontdb::Weight::NORMAL, fontdb::Style::Normal));
                let al = AttrsList::new(&Attrs::new().family(Family::Name(default.0)).weight(default.1).style(default.2));
                self.default_attrs.insert(primary, al);
            }
            self.default_attrs.get(&primary).unwrap()
        } else {
            let default = primary.and_then(|id| attrs_for(&self.fonts, id)).unwrap_or(("sans-serif", fontdb::Weight::NORMAL, fontdb::Style::Normal));
            let mut list = AttrsList::new(&Attrs::new().family(Family::Name(default.0)).weight(default.1).style(default.2));
            if runs.len() > 1 || (runs.len() == 1 && primary != Some(runs[0].1)) {
                let mut at = 0usize;
                for &(len, id) in runs {
                    let r = at..(at + len).min(text.len());
                    at += len;
                    if !r.is_empty() && let Some(a) = attrs_for(&self.fonts, id) {
                        list.add_span(r, &Attrs::new().family(Family::Name(a.0)).weight(a.1).style(a.2));
                    }
                }
            }
            for (r, cjk_id) in cjk_spans {
                if !r.is_empty() && let Some(a) = attrs_for(&self.fonts, cjk_id) {
                    list.add_span(r, &Attrs::new().family(Family::Name(a.0)).weight(a.1).style(a.2));
                }
            }
            built_list = list;
            &built_list
        };
        let line = ShapeLine::new(&mut self.fs, &single_paragraph(text), list, Shaping::Advanced, 4);
        // 按逻辑顺序排开（折行看的就是这个坐标），实际画在哪由 VisualLines 按行重排。cosmic-text 给出的顺序要到它自己排版时才对：
        // 从右到左的段落里，拉丁字母与数字在这里是逆序的，字节位置也不再单调。同一簇的字形保持原来的相对顺序（已是从左到右）
        let mut shaped: Vec<_> = line.spans.iter().flat_map(|s| &s.words).flat_map(|w| &w.glyphs).collect();
        let bidi = !is_ascii && has_rtl(text);
        if bidi {
            shaped.sort_by_key(|g| g.start);
        }
        let mut clusters: Vec<Cluster> = Vec::new();
        let mut faces: SmallVec<[FontId; 2]> = SmallVec::new();
        let mut stamps = Vec::with_capacity(shaped.len());
        let mut x = 0.0f32;
        let mut last_face: Option<(fontdb::ID, fontdb::Weight, FontId, u16, bool)> = None;
        for (k, g) in shaped.into_iter().enumerate() {
            let size = g.metrics_opt.map_or(fs, |m| m.font_size);
            // 整形的文字里段落分隔符换成了等长的空格（见 single_paragraph），它们的字节位置落在原文的多字节字符中间：
            // 取回字符的开头。字节位置要拿回原文上切片（折行、光标、选区），不是字符边界就 panic，而发布版一 panic 就退出
            let start = if is_ascii { g.start } else { text.floor_char_boundary(g.start) };
            if bidi && clusters.last().is_none_or(|c| c.index != start) {
                clusters.push(Cluster { index: start, pen: Px(x), first_glyph: k });
            }
            let (_id, face, emoji) = match last_face {
                Some((fid, fw, id, face, emoji)) if fid == g.font_id && fw == g.font_weight => (id, face, emoji),
                _ => {
                    let id = self.font_for_face(g.font_id, g.font_weight);
                    let face = face_index(&mut faces, id);
                    let emoji = self.fonts[id.0].emoji;
                    last_face = Some((g.font_id, g.font_weight, id, face, emoji));
                    (id, face, emoji)
                }
            };
            stamps.push(Stamp {
                glyph: GlyphId(u32::from(g.glyph_id)),
                at: Point::new(Px(x + g.x_offset * size), Px(-g.y_offset * size)),
                byte: start,
                face,
                emoji,
            });
            x += g.x_advance * size;
        }
        LineShape { size: font_size, width: Px(x), ascent: Px(ascent * fs), descent: Px(descent * fs), len: text.len(), stamps, faces, clusters, ..Default::default() }
    }

    /// 先找彩色的（COLR 分层、位图 emoji），再画轮廓。轮廓按 1/4 像素的亚像素位置偏移：x 往右、y 往下（见 Pane::glyph_params）
    pub(super) fn rasterize(&mut self, p: &GlyphKey) -> Option<RasterizedGlyph> {
        let since = crate::renderer::profile::work_start();
        let out = self.raster_glyph(p);
        crate::renderer::profile::work(crate::renderer::profile::Work::Raster, since);
        out
    }

    pub(super) fn raster_glyph(&mut self, p: &GlyphKey) -> Option<RasterizedGlyph> {
        self.prepare(p).finish()
    }

    /// 栅格化里要碰字体状态的那一半：彩色字形整个画完，轮廓（连同网格对齐，按字体、字形、字号缓存）取出来。
    /// 剩下按轮廓积分面积的那一半不碰状态，可以放到别的线程上并行（见 Typesetter::rasterize_many）
    pub(super) fn prepare(&mut self, p: &GlyphKey) -> Prep {
        match self.prepare_outline(p) {
            Some(Ok(prep)) => prep,
            Some(Err(g)) => Prep::Done(Some(g)),
            None => Prep::Done(None),
        }
    }

    fn prepare_outline(&mut self, p: &GlyphKey) -> Option<Result<Prep, RasterizedGlyph>> {
        let info = self.fonts.get(p.font.0)?;
        let size = f32::from_bits(p.size_bits);
        let font_arc = info.font.clone()?;
        let emoji = info.emoji;
        let colr_only = info.colr_only;
        let index = info.index;
        let location = info.location.clone();
        let variable = info.variable;
        if colr_only && self.emoji_rasterizer.is_some() {
            return Some(Ok(Prep::Color {
                font: font_arc,
                index,
                location,
                variable,
                colr_only,
                emoji_rasterizer: self.emoji_rasterizer.clone(),
                glyph: p.glyph.0,
                size,
                fallback: None,
            }));
        }
        let key = (p.font, p.glyph.0, p.size_bits);
        let outline = match self.outlines.get(key) {
            Some(o) => Some(o),
            None => {
                let mut o = Outline::default();
                if self.draw_outline(p.font, p.glyph.0, size, &mut o).is_some() {
                    let o = Arc::new(o);
                    self.outlines.insert(key, o.clone());
                    Some(o)
                } else {
                    None
                }
            }
        };
        let outline_prep = outline.map(|outline| Prep::Outline { outline, sub_x: p.sub_x, sub_y: p.sub_y, variable });
        if (colr_only && self.emoji_rasterizer.is_some()) || emoji {
            return Some(Ok(Prep::Color {
                font: font_arc,
                index,
                location,
                variable,
                colr_only,
                emoji_rasterizer: self.emoji_rasterizer.clone(),
                glyph: p.glyph.0,
                size,
                fallback: outline_prep.map(Box::new),
            }));
        }
        Some(Ok(outline_prep?))
    }

    /// 字形轮廓（设备像素字号，原点在基线上的整像素点）画给 pen：小字号按网格对齐（见 TextHinting），其余原样。
    /// 对齐后再按不对齐的轮廓把压扁了的横笔撑回来（见 Outline::keep_stems）、把本该同高的点拉回同一行（见 Outline::even_rows）。
    /// 对齐假定原点落在整像素上：静止的字正是这样（见 Pane::glyph_params），平移中的字整块挪 1/4 像素的倍数，落定时回到对齐的位置
    pub(super) fn draw_outline(&mut self, font_id: FontId, glyph_id: u32, size: f32, pen: &mut impl OutlinePen) -> Option<()> {
        let info = self.fonts.get(font_id.0)?;
        let font = FontRef::from_index(info.font.as_ref()?.data(), info.index).ok()?;
        let outlines = font.outline_glyphs();
        let glyph = outlines.get(cosmic_text::skrifa::GlyphId::new(glyph_id))?;
        let hint = self.hinting == TextHinting::Light && !info.emoji && size <= HINT_MAX_PPEM;
        match hint.then(|| self.hinters.get(font_id, &info.location, &outlines, size)).flatten() {
            Some(h) => {
                let (mut hinted, mut plain) = (Outline::default(), Outline::default());
                glyph.draw(DrawSettings::hinted(h, false), &mut hinted).ok()?;
                if glyph.draw(DrawSettings::unhinted(FontSize::new(size), &info.location), &mut plain).is_ok() {
                    hinted.keep_stems(&plain);
                    hinted.even_rows(&plain, size);
                }
                hinted.replay_to(pen);
            }
            None => {
                glyph.draw(DrawSettings::unhinted(FontSize::new(size), &info.location), pen).ok()?;
            }
        }
        Some(())
    }
}

/// 两段文字开头有多少个字节相同
pub(super) fn common_prefix(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

/// 两组各段字体从开头起到哪个字节为止还一样（之后不管）
pub(super) fn runs_agree(a: &[(usize, FontId)], b: &[(usize, FontId)]) -> usize {
    let mut at = 0usize;
    for (x, y) in a.iter().zip(b) {
        if x.1 != y.1 {
            return at;
        }
        if x.0 != y.0 {
            return at + x.0.min(y.0);
        }
        at += x.0;
    }
    at
}

/// 顺序切段时跳过已用完的字体区间。复用前缀后，第一次切段可以从段落中间开始。
#[derive(Default)]
struct RunCursor {
    first: usize,
    offset: usize,
}

impl RunCursor {
    fn slice(&mut self, runs: &[(usize, FontId)], start: usize, end: usize) -> SmallVec<[(usize, FontId); 4]> {
        debug_assert!(start >= self.offset);
        // 保留最后一项，空段仍需用它的字体。
        while self.first + 1 < runs.len() && self.offset + runs[self.first].0 <= start {
            self.offset += runs[self.first].0;
            self.first += 1;
        }
        slice_runs(&runs[self.first..], start - self.offset, end - self.offset)
    }
}

/// 按字节位置截出 [start, end) 范围内的各段字体
pub(super) fn slice_runs(runs: &[(usize, FontId)], start: usize, end: usize) -> SmallVec<[(usize, FontId); 4]> {
    let mut out = SmallVec::new();
    let mut at = 0usize;
    for &(len, id) in runs {
        let (a, b) = (at.max(start), (at + len).min(end));
        if b > a {
            out.push((b - a, id));
        }
        at += len;
        if at >= end {
            break;
        }
    }
    if out.is_empty()
        && let Some(&(_, id)) = runs.iter().rev().find(|_| true)
    {
        out.push((0, id));
    }
    out
}

pub(super) fn decorations(runs: &[RunStyle], start: usize, end: usize) -> InkRuns {
    let mut out = SmallVec::new();
    let mut at = 0usize;
    for r in runs {
        let (a, b) = (at.max(start), (at + r.len).min(end));
        if b > a {
            out.push(InkRun { len: (b - a) as u32, color: r.color, deco: r.deco });
        }
        at += r.len;
        if at >= end {
            break;
        }
    }
    out
}

/// 字体在 faces 里的下标，没有就加上。一行里通常只有一两种字体，挨个比比查表快
fn face_index(faces: &mut SmallVec<[FontId; 2]>, id: FontId) -> u16 {
    let i = faces.iter().position(|&f| f == id).unwrap_or_else(|| {
        faces.push(id);
        faces.len() - 1
    });
    i as u16
}

/// 按宽度折行：在 Unicode 允许断行的地方断，一个词比整行还宽时从中间断开。行尾的空白挂在行外。
/// 返回各行的开头（第 0 行也在里面）
pub(super) fn wrap(layout: &LineShape, text: &str, width: Px) -> SmallVec<[RowStart; 1]> {
    let mut lb = unicode_linebreak::linebreaks(text);
    let mut next_break = lb.next().map(|(p, _)| p);
    let mut out: SmallVec<[RowStart; 1]> = smallvec::smallvec![RowStart::default()];
    let flat = &layout.stamps;
    let mut line_x = Px(0.0);
    let mut line_start = 0usize;
    // 本行里最后一个可断处（字形下标）
    let mut last_break: Option<usize> = None;
    let advance = |k: usize| -> Px {
        let next = flat.get(k + 1).map_or(layout.width, |n| n.at.x);
        next - flat[k].at.x
    };
    let mut k = 0usize;
    while k < flat.len() {
        let g = &flat[k];
        while next_break.is_some_and(|b| b < g.byte) {
            next_break = lb.next().map(|(p, _)| p);
        }
        if k > line_start && next_break == Some(g.byte) {
            last_break = Some(k);
        }
        let right = g.at.x + advance(k) - line_x;
        let space = text[g.byte..].chars().next().is_some_and(char::is_whitespace);
        if right > width + Px(0.01) && !space && k > line_start {
            let mut at = last_break.filter(|&b| b > line_start).unwrap_or(k);
            // 不拆开字簇（基字与它的附加符号可能是几个字形）
            while at > line_start && flat[at - 1].byte == flat[at].byte {
                at -= 1;
            }
            if at == line_start {
                k += 1;
                continue;
            }
            out.push(RowStart { glyph: at, byte: flat[at].byte, x: flat[at].at.x });
            line_x = flat[at].at.x;
            line_start = at;
            last_break = None;
            k = at + 1;
            continue;
        }
        k += 1;
    }
    out
}

/// 栅格化做到一半（见 State::prepare）：彩色字形已经画好，单色的只剩按轮廓积分
pub(super) enum Prep {
    Done(Option<RasterizedGlyph>),
    Color {
        font: Arc<cosmic_text::Font>,
        index: u32,
        location: Location,
        variable: bool,
        colr_only: bool,
        emoji_rasterizer: Option<EmojiRasterizer>,
        glyph: u32,
        size: f32,
        fallback: Option<Box<Prep>>,
    },
    Outline { outline: Arc<Outline>, sub_x: u8, sub_y: u8, variable: bool },
}

impl Prep {
    /// 余下的那一半：只读轮廓，哪个线程上做都行。轮廓按 1/4 像素（带 FINE 时 1/FINE_STEPS）的亚像素位置偏移：x 往右、y 往下（见 Pane::glyph_params）
    pub(super) fn finish(self) -> Option<RasterizedGlyph> {
        let (outline, sub_x, sub_y, variable) = match self {
            Prep::Done(g) => return g,
            Prep::Color { font, index, location, variable, colr_only, emoji_rasterizer, glyph, size, fallback } => {
                let data = font.data();
                if colr_only
                    && let Some(r) = emoji_rasterizer
                    && let Some(g) = r(data, glyph, size)
                {
                    return Some(g);
                }
                if let Ok(font_ref) = FontRef::from_index(data, index) {
                    if let Some(g) = crate::glyph_color::colr_glyph(&font_ref, glyph, size, (&location).into(), variable) {
                        return Some(g);
                    }
                    if let Some(g) = crate::glyph_color::bitmap_glyph(&font_ref, glyph, size) {
                        return Some(g);
                    }
                }
                return fallback.and_then(|f| f.finish());
            }
            Prep::Outline { outline, sub_x, sub_y, variable } => (outline, sub_x, sub_y, variable),
        };
        if sub_y & FINE != 0 {
            let step = 1.0 / f32::from(FINE_STEPS);
            let m = outline.rasterize(f32::from(sub_x) * step, f32::from(sub_y & !FINE) * step, variable)?;
            return Some(RasterizedGlyph { left: m.left, top: m.top, width: m.width, height: m.height, data: m.data, color: false });
        }
        let step = 1.0 / f32::from(SUBPIXEL_STEPS);
        let dx = f32::from(sub_x) * step;
        if sub_y == ALL_PHASES {
            let n = SUBPIXEL_STEPS;
            let m = outline.rasterize_phases(dx, n, variable)?;
            return Some(RasterizedGlyph { left: m.left, top: m.top / i32::from(n), width: m.width, height: m.height, data: m.data, color: false });
        }
        let m = outline.rasterize(dx, f32::from(sub_y) * step, variable)?;
        Some(RasterizedGlyph { left: m.left, top: m.top, width: m.width, height: m.height, data: m.data, color: false })
    }
}

#[test]
fn run_cursor_matches_full_scan_after_reused_prefix() {
    let runs = [(0, FontId(0)), (7, FontId(1)), (0, FontId(2)), (13, FontId(3)), (4, FontId(4))];
    for start in 0..=24 {
        let mut cursor = RunCursor::default();
        for i in start..=24 {
            let end = (i + 5).min(24);
            assert_eq!(cursor.slice(&runs, i, end), slice_runs(&runs, i, end));
        }
        assert_eq!(cursor.first, runs.len() - 1);
    }
    assert!(RunCursor::default().slice(&[], 0, 0).is_empty());
}
