//! Typesetter：字体库与字体解析、按书写系统回退、选字重字形；对外的整形与栅格化接口。

use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::skrifa::{FontRef, MetadataProvider};
use cosmic_text::{fontdb, Fallback, FontSystem, PlatformFallback};
use parking_lot::Mutex;
use smallvec::SmallVec;
use unicode_script::Script;

use crate::font_reserve::Reserve;
use crate::geometry::*;
use crate::font::{Typeface, Slant, Weight, RunStyle};
use crate::Str;

use super::*;

/// paragraphs 怎样折行：宽度（None 不折行），最多排几行（排够了后面的段落就不排了）
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fold {
    pub width: Option<Px>,
    pub rows: Option<usize>,
}

impl Fold {
    pub const NONE: Fold = Fold { width: None, rows: None };
    pub fn width(width: Option<Px>) -> Self {
        Fold { width, rows: None }
    }
}

/// rasterize_many 最多分给几个线程、每个线程至少分到几个字
const PARALLEL_THREADS: usize = 6;
const PARALLEL_EACH: usize = 12;

pub struct Typesetter {
    pub(super) state: Mutex<State>,
}

/// 系统自带的回退表，只补一处：桌面 Linux 上没装 Noto 时，带阿拉伯字母的常常只有 GNU FreeFont，
/// 按字体库的顺序会先碰到等宽的 FreeMono，连写的字母被拉成一格一格的，几乎读不了
pub(super) struct ScriptFallback;

impl Fallback for ScriptFallback {
    fn common_fallback(&self) -> &[&'static str] {
        PlatformFallback.common_fallback()
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        PlatformFallback.forbidden_fallback()
    }

    fn script_fallback(&self, script: Script, locale: &str) -> &[&'static str] {
        if cfg!(target_os = "linux") && script == Script::Arabic {
            return &["Noto Sans Arabic", "Noto Naskh Arabic", "DejaVu Sans", "FreeSerif"];
        }
        PlatformFallback.script_fallback(script, han_locale(locale))
    }
}

/// cosmic-text 按区域挑汉字字形时只认 `ja`、`ko`、`zh-TW`、`zh-HK` 这几个整串，别的都按简体中文。
/// 系统报来的是 `ja-JP`、`zh-Hant-TW`（macOS）、`zh-HK`、`ko-KR` 这样的：先规整成它认得的，
/// 不然日文、韩文、繁体中文的系统上汉字也是简体的字形
pub(super) fn han_locale(locale: &str) -> &str {
    let mut parts = locale.split(['-', '_']);
    let lang = parts.next().unwrap_or_default();
    if lang.eq_ignore_ascii_case("ja") {
        return "ja";
    }
    if lang.eq_ignore_ascii_case("ko") {
        return "ko";
    }
    if !lang.eq_ignore_ascii_case("zh") {
        return locale;
    }
    let mut hant = false;
    for p in parts {
        if p.eq_ignore_ascii_case("HK") || p.eq_ignore_ascii_case("MO") {
            return "zh-HK";
        }
        hant |= p.eq_ignore_ascii_case("Hant") || p.eq_ignore_ascii_case("TW");
    }
    if hant { "zh-TW" } else { locale }
}

/// 这些字走 FontSources::cjk_candidates 选出的字体。圈号、波浪线等几个带 emoji 样式的除外
pub(super) fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
        && !matches!(c, '\u{3030}' | '\u{303D}' | '\u{3297}' | '\u{3299}')
}

/// 没有一个候选字体装了时（厂商换掉了系统字体）：找第一个常用字齐全的无衬线常规字体
pub(super) fn covering_family(fs: &mut FontSystem) -> Option<String> {
    const PROBE: &str = "的一是这幕恢复默认输话";
    let faces: Vec<(fontdb::ID, String)> = fs
        .db()
        .faces()
        .filter(|f| f.style == fontdb::Style::Normal && f.weight == fontdb::Weight::NORMAL && !f.monospaced)
        .filter_map(|f| f.families.first().map(|(n, _)| (f.id, n.clone())))
        .filter(|(_, n)| !n.contains("Serif"))
        .collect();
    faces.into_iter().find_map(|(id, name)| {
        let font = fs.get_font(id, fontdb::Weight::NORMAL)?;
        let map = skrifa_ref(fs.db(), &font)?.charmap();
        PROBE.chars().all(|c| map.map(c).is_some()).then_some(name)
    })
}

/// cosmic-text 的字体对应的 skrifa 字体（同一份数据，按字面序号）
pub(super) fn skrifa_ref<'a>(db: &fontdb::Database, font: &'a cosmic_text::Font) -> Option<FontRef<'a>> {
    FontRef::from_index(font.data(), db.face(font.id())?.index).ok()
}

pub(super) fn weight_of(w: Weight) -> fontdb::Weight {
    fontdb::Weight(w.0.round().clamp(1.0, 1000.0) as u16)
}

pub(super) fn style_of(s: Slant) -> fontdb::Style {
    match s {
        Slant::Normal => fontdb::Style::Normal,
        Slant::Italic => fontdb::Style::Italic,
        Slant::Oblique => fontdb::Style::Oblique,
    }
}

impl Typesetter {
    pub fn new(sources: FontSources) -> Self {
        let mut db = fontdb::Database::new();
        if sources.dirs.is_empty() && sources.data.is_empty() {
            db.load_system_fonts();
        } else {
            for d in &sources.dirs {
                db.load_fonts_dir(d);
            }
        }
        for data in sources.data {
            db.load_font_source(fontdb::Source::Binary(data));
        }
        let locale = sources.locale.unwrap_or_else(|| sys_locale().unwrap_or_else(|| "en-US".into()));
        let mut fs = FontSystem::new_with_locale_and_db_and_fallback(locale, db, ScriptFallback);
        let cjk_family = (!sources.cjk_candidates.is_empty())
            .then(|| {
                let db = fs.db();
                sources.cjk_candidates.iter().find(|c| db.faces().any(|f| f.families.iter().any(|(n, _)| n == *c))).cloned()
            })
            .flatten()
            .or_else(|| if sources.cjk_candidates.is_empty() { None } else { covering_family(&mut fs) });
        let ui_family = {
            let db = fs.db();
            let has = |name: &str| db.faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)));
            sources
                .ui_candidates
                .iter()
                .find(|c| has(c))
                .cloned()
                .or_else(|| sources.ui_fallback.and_then(|f| f().into_iter().find(|c| has(c))))
                .or_else(|| db.faces().next().and_then(|f| f.families.first().map(|(n, _)| n.clone())))
                .unwrap_or_else(|| "sans-serif".into())
        };
        let keep: Vec<String> = [ui_family.as_str()]
            .into_iter()
            .chain(cjk_family.as_deref())
            .chain(ScriptFallback.common_fallback().iter().copied())
            .map(str::to_owned)
            .collect();
        let reserve = Reserve::split(fs.db_mut(), &keep);
        Self {
            state: Mutex::new(State {
                fs,
                fonts: Vec::new(),
                by_face: HashMap::new(),
                default_attrs: HashMap::new(),
                resolved: Default::default(),
                ui_family,
                cjk_default: None,
                cjk_family,
                cjk_fonts: HashMap::new(),
                reserve,
                lines: LineCache::default(),
                outlines: OutlineCache::default(),
                hinting: TextHinting::from_env(),
                hinters: HinterCache::default(),
                emoji_rasterizer: sources.emoji_rasterizer,
            }),
        }
    }

    /// 界面字体实际的族名
    pub fn ui_family(&self) -> String {
        self.state.lock().ui_family.clone()
    }

    /// 系统语言（BCP 47，如 `zh-CN`、`en-US`）：桌面端取 LC_ALL / LC_CTYPE / LANG，移动端由平台层传入。
    /// 应用的“跟随系统”语言也按它选
    pub fn locale(&self) -> String {
        self.state.lock().fs.locale().to_owned()
    }

    pub fn families(&self) -> Vec<String> {
        self.state.lock().reserve.names()
    }

    pub fn match_font(&self, font: &Typeface) -> FontId {
        let mut st = self.state.lock();
        st.resolve(font)
    }

    pub fn font_of(&self, id: FontId) -> Option<Typeface> {
        let st = self.state.lock();
        let info = st.fonts.get(id.0)?;
        Some(Typeface {
            family: info.family.clone().into(),
            weight: Weight(info.weight.0 as f32),
            style: info.style,
        })
    }

    pub fn ascent(&self, id: FontId, font_size: Px) -> Px {
        let st = self.state.lock();
        st.fonts.get(id.0).map_or(font_size * 0.8, |f| font_size * f.ascent)
    }

    /// 正值（基线以下的深度）
    pub fn descent(&self, id: FontId, font_size: Px) -> Px {
        let st = self.state.lock();
        st.fonts.get(id.0).map_or(font_size * 0.2, |f| font_size * f.descent)
    }

    /// 整形一行（不折行）
    pub fn line_shape(&self, text: &str, font_size: Px, runs: &[RunStyle]) -> Arc<LineShape> {
        let mut st = self.state.lock();
        let fruns: SmallVec<[(usize, FontId); 4]> = runs.iter().map(|r| (r.len, st.resolve(&r.font))).collect();
        st.line_shape(text, font_size, &fruns)
    }

    /// 排成一行（换行符当空格）有多宽
    pub fn width_of(&self, text: &str, font_size: Px, run: RunStyle) -> Px {
        if text.contains('\n') {
            self.line_shape(&text.replace('\n', " "), font_size, std::slice::from_ref(&run)).width
        } else {
            self.line_shape(text, font_size, std::slice::from_ref(&run)).width
        }
    }

    /// 按换行符分段整形，再按 fold 折行
    pub fn paragraphs(&self, text: Str, font_size: Px, runs: &[RunStyle], fold: Fold) -> Vec<TextBlock> {
        let mut st = self.state.lock();
        let fonts: SmallVec<[(usize, FontId); 4]> = runs.iter().map(|r| (r.len, st.resolve(&r.font))).collect();
        let mut out = Vec::new();
        let mut start = 0usize;
        let full = text.as_str();
        let mut total_rows = 0usize;
        // first 之前的 run 都在 first_at 之前结束，前面的段落已经用完了：每段都从头找的话，一段每行都带样式的文字是平方复杂度
        let (mut first, mut first_at) = (0usize, 0usize);
        loop {
            let end = full[start..].find('\n').map_or(full.len(), |i| start + i);
            while first + 1 < runs.len() && first_at + runs[first].len <= start {
                first_at += runs[first].len;
                first += 1;
            }
            let (from, to) = (start - first_at, end - first_at);
            let fruns = slice_runs(&fonts[first..], from, to);
            let (para, layout) = st.paragraph_shape(&text, start..end, font_size, &fruns);
            let line = TextBlock::wrapped(layout, fold.width, para, decorations(&runs[first..], from, to));
            total_rows += line.rows.len();
            out.push(line);
            if fold.rows.is_some_and(|n| total_rows >= n) || end >= full.len() {
                break;
            }
            start = end + 1;
        }
        out
    }

    pub(crate) fn rasterize(&self, p: &GlyphKey) -> Option<RasterizedGlyph> {
        self.state.lock().rasterize(p)
    }

    /// 一批字形一起栅格化（缩放换了档，一屏的字都要按新字号重画）：取轮廓在锁里一个个来（字体状态只有一份），
    /// 积分面积（大头）分给几个线程并行。字少时开线程不划算，在当前线程上做
    pub(crate) fn rasterize_many(&self, keys: &[GlyphKey]) -> Vec<Option<RasterizedGlyph>> {
        let since = crate::renderer::profile::work_start();
        let preps: Vec<super::state::Prep> = {
            let mut s = self.state.lock();
            keys.iter().map(|p| s.prepare(p)).collect()
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(PARALLEL_THREADS).min(keys.len() / PARALLEL_EACH);
        let out = if threads <= 1 {
            preps.into_iter().map(super::state::Prep::finish).collect()
        } else {
            let mut slots: Vec<Option<super::state::Prep>> = preps.into_iter().map(Some).collect();
            let mut out: Vec<Option<RasterizedGlyph>> = (0..keys.len()).map(|_| None).collect();
            let chunk = slots.len().div_ceil(threads);
            std::thread::scope(|scope| {
                for (ins, outs) in slots.chunks_mut(chunk).zip(out.chunks_mut(chunk)) {
                    scope.spawn(move || {
                        for (i, o) in ins.iter_mut().zip(outs) {
                            *o = i.take().and_then(super::state::Prep::finish);
                        }
                    });
                }
            });
            out
        };
        crate::renderer::profile::work(crate::renderer::profile::Work::Raster, since);
        out
    }
}
