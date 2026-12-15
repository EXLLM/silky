//! 字体分两批：字体库（cosmic-text 的回退只在这里面转）只放常用的字面，其余的先留在这里，有字用到才放进去。
//!
//! cosmic-text 碰到系统回退表里没有的字，会把字重相同的字面一个个加载、整形一遍（解析、展开字符表），两百个字面要一秒多，
//! 这一步在界面线程上，又拦不住。这里在后台读出各字体族的字符覆盖表（只读 cmap，几毫秒），整形之前查表，
//! 只把真有这个字的那一个族放进字体库。谁都没有的字（未分配的码位）不必扫一遍所有字体，照常画缺字方框

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, OnceLock};

use cosmic_text::skrifa::{FontRef, MetadataProvider};
use cosmic_text::{fontdb, Fallback, FontSystem};

/// 一个字体族的字符覆盖：有序、不相交的码位区间
struct Cover {
    group: usize,
    mono: bool,
    ranges: Vec<(u32, u32)>,
}

impl Cover {
    fn has(&self, c: u32) -> bool {
        let i = self.ranges.partition_point(|r| r.1 < c);
        self.ranges.get(i).is_some_and(|r| r.0 <= c)
    }
}

pub(crate) struct Reserve {
    /// 按字体族分组的字面。放进字体库之后为 None
    groups: Vec<Option<Vec<fontdb::FaceInfo>>>,
    /// 小写的族名（一个族可能有几个名字）→ 组
    by_name: HashMap<String, usize>,
    names: Vec<String>,
    covers: Arc<OnceLock<Vec<Cover>>>,
    /// 查过的字：每个字只查一次（有界队列淘汰，避免整表清空）
    seen: HashSet<char>,
    seen_order: VecDeque<char>,
}

/// 不占版面、自己没有字形也不算缺字的字符：不值得为它们放一个字体进来
fn invisible(c: char) -> bool {
    matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF | 0xE0000..=0xE0FFF)
}

/// 同一族里最能代表它的字面：常规样式、字重最接近 400
fn representative(faces: &[fontdb::FaceInfo]) -> Option<&fontdb::FaceInfo> {
    faces.iter().min_by_key(|f| (f.style != fontdb::Style::Normal, f.weight.0.abs_diff(400)))
}

fn cover_of(db: &fontdb::Database, group: usize, face: &fontdb::FaceInfo) -> Option<Cover> {
    let ranges = db.with_face_data(face.id, |data, index| {
        let font = FontRef::from_index(data, index).ok()?;
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for (c, glyph) in font.charmap().mappings() {
            if glyph.to_u32() == 0 {
                continue;
            }
            match ranges.last_mut() {
                Some(r) if c <= r.1 + 1 && c >= r.0 => r.1 = r.1.max(c),
                _ => ranges.push((c, c)),
            }
        }
        ranges.sort_unstable();
        ranges.dedup_by(|b, a| {
            let touches = b.0 <= a.1.saturating_add(1);
            if touches {
                a.1 = a.1.max(b.1);
            }
            touches
        });
        Some(ranges)
    })??;
    Some(Cover { group, mono: face.monospaced, ranges })
}

impl Reserve {
    /// 字体库里只留 keep 这些族（不分大小写），其余的挪到这里。覆盖表在后台线程上读
    pub(crate) fn split(db: &mut fontdb::Database, keep: &[String]) -> Self {
        let mut groups: Vec<Option<Vec<fontdb::FaceInfo>>> = Vec::new();
        let mut by_name: HashMap<String, usize> = HashMap::new();
        let mut primary: HashMap<String, usize> = HashMap::new();
        let mut names: Vec<String> = Vec::new();
        for face in db.faces() {
            let Some((first, _)) = face.families.first() else { continue };
            names.push(first.clone());
            let group = *primary.entry(first.to_lowercase()).or_insert_with(|| {
                groups.push(Some(Vec::new()));
                groups.len() - 1
            });
            for (name, _) in &face.families {
                by_name.entry(name.to_lowercase()).or_insert(group);
            }
            if let Some(g) = &mut groups[group] {
                g.push(face.clone());
            }
        }
        names.sort();
        names.dedup();

        // 字面的编号要在挪走之前记下：读覆盖表用的是这份完整的字体库
        let snapshot = db.clone();
        let reps: Vec<(usize, fontdb::FaceInfo)> =
            groups.iter().enumerate().filter_map(|(i, g)| Some((i, representative(g.as_ref()?)?.clone()))).collect();
        let covers: Arc<OnceLock<Vec<Cover>>> = Arc::default();
        let slot = covers.clone();
        let spawned = std::thread::Builder::new().name("silky_fonts".into()).spawn(move || {
            // 读字体出了问题也要交差：界面线程在等这张表
            let table = std::panic::catch_unwind(AssertUnwindSafe(|| reps.iter().filter_map(|(g, f)| cover_of(&snapshot, *g, f)).collect())).unwrap_or_default();
            let _ = slot.set(table);
        });
        if spawned.is_err() {
            let _ = covers.set(Vec::new());
        }

        let kept: HashSet<usize> = keep.iter().filter_map(|k| by_name.get(&k.to_lowercase()).copied()).collect();
        for (i, g) in groups.iter_mut().enumerate() {
            if kept.contains(&i) {
                *g = None;
            } else {
                for f in g.iter().flatten() {
                    db.remove_face(f.id);
                }
            }
        }
        Self { groups, by_name, names, covers, seen: HashSet::new(), seen_order: VecDeque::new() }
    }

    /// 所有字体族的名字，包括还没放进字体库的
    pub(crate) fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    fn adopt_group(&mut self, group: usize, fs: &mut FontSystem) {
        let Some(faces) = self.groups[group].take() else { return };
        let db = fs.db_mut();
        for f in faces {
            db.push_face_info(f);
        }
    }

    /// 按名字要一个族（界面用到了它）
    pub(crate) fn adopt(&mut self, family: &str, fs: &mut FontSystem) {
        if let Some(&group) = self.by_name.get(&family.to_lowercase()) {
            self.adopt_group(group, fs);
        }
    }

    /// 整形之前调用：text 里字体库现有的字体都没有的字，把有它的族放进来。handled 为不必查的字（已经指定了字体）
    pub(crate) fn cover_text(&mut self, text: &str, fs: &mut FontSystem, fallback: &dyn Fallback, handled: impl Fn(char) -> bool) {
        const SEEN_CAP: usize = 4096;
        for c in text.chars() {
            if !c.is_ascii() && !invisible(c) && self.seen.insert(c) {
                if self.seen_order.len() >= SEEN_CAP
                    && let Some(old) = self.seen_order.pop_front()
                {
                    self.seen.remove(&old);
                }
                self.seen_order.push_back(c);
                if !handled(c) {
                    self.cover_char(c, fs, fallback);
                }
            }
        }
    }

    fn cover_char(&mut self, c: char, fs: &mut FontSystem, fallback: &dyn Fallback) {
        let code = c as u32;
        let covers = self.covers.clone();
        let covers = covers.wait();
        let owners = covers.iter().filter(|e| e.has(code));
        if owners.clone().any(|e| self.groups[e.group].is_none()) {
            return;
        }
        // 这种文字的回退表里有的优先，其次不是等宽的（等宽字体把连写的文字拉成一格一格的）
        let script = unicode_script::UnicodeScript::script(&c);
        let preferred = {
            let locale = fs.locale();
            fallback.script_fallback(script, locale).iter().find_map(|name| {
                let group = *self.by_name.get(&name.to_lowercase())?;
                covers.iter().any(|e| e.group == group && e.has(code)).then_some(group)
            })
        };
        let pick = preferred.or_else(|| owners.clone().find(|e| !e.mono).map(|e| e.group)).or_else(|| owners.clone().next().map(|e| e.group));
        if let Some(group) = pick {
            self.adopt_group(group, fs);
        }
    }
}
