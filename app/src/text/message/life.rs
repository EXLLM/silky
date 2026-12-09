//! 消息的构造与附加信息：各种 base / streaming / completed / restored，来源、调用记录、耗时、隐藏消息的存取。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use silky_flat::Str;

use crate::ai::stage::StageTag;
use crate::ai::tools;
use crate::consts::*;
use crate::data::store::{HiddenMsg, StoredRole};
use crate::i18n::trf;
use crate::text::markdown;
use crate::util::{grapheme_prefix, precut, sanitize_text};
use silky_flat::rise::RiseCache;

use super::*;

impl Message {
    /// 入场从此刻开始：从下方 32px、侧边 ±24px 处落位、淡入（落位的速度另驱动气泡的动态阴影，见 render.rs）
    pub(super) fn base(id: u64, role: Role, max_bytes: usize) -> Self {
        let side = if role == Role::User { ENTRY_SIDE } else { -ENTRY_SIDE };
        Self {
            id, role, text: String::new(), max_bytes: max_bytes.max(TRUNC_MARK.len() + 1), off: Vec::new(),
            done: false, finalized: false, shown: 0.0, speed: 0.0,
            rate: None, last_arrival: None, solid: 0,
            entry: Entry::start(side, crate::motion::spring::now()),
            stepped: f64::NEG_INFINITY,
            measured: Rc::new(Cell::new((0, 0.0))),
            rise: RiseCache::default(),
            error: false,
            restored: false,
            surface_enters: false,
            collapse: None,
            toolbar_at: Rc::new(Cell::new(f64::NEG_INFINITY)),
            bar_spot: Rc::default(),
            md: None,
            note: None,
            note_last: None,
            sources: Rc::from([]),
            calls: Rc::from([]),
            live: Vec::new(),
            strip: crate::view::CallStrip::default(),
            sources_card: crate::view::SourcesCard::default(),
            began: None,
            reply_ms: None,
            think_secs: Vec::new(),
            stage: None,
            hidden: Vec::new(),
            hidden_tags: Vec::new(),
            timers: Vec::new(),
            attachments: Vec::new(),
            gens: Vec::new(),
            nameless: false,
            ghost: false,
            speaker: 0,
            heard: None,
            stage_name: None,
            perceived: Rc::from([]),
            head: Head::default(),
            attach_in: None,
            flash: None,
            flash_think: false,
            box_anim: None,
            box_natural: Rc::default(),
            box_origin: Rc::default(),
            box_reveal: Rc::default(),
            last_cr: false,
            cache: None,
        }
    }

    /// 测试用：不带字数上限的便捷构造（正式构建走 _with_limit 版，见 message_limit）
    #[cfg(test)]
    pub(crate) fn streaming(id: u64, role: Role) -> Self {
        Self::streaming_with_limit(id, role, DEFAULT_MESSAGE_BYTES)
    }

    pub(crate) fn streaming_with_limit(id: u64, role: Role, max_bytes: usize) -> Self {
        let mut m = Self::base(id, role, max_bytes);
        if role == Role::Assistant {
            m.stage = Some(Box::default());
            m.box_anim = Some(BoxAnim::new(0.0, 0.0, true));
            m.began = Some(Instant::now());
        }
        m.text.reserve(1024);
        m.off.reserve(1024);
        m.off.push(0);
        m
    }

    /// 测试用：不带字数上限的便捷构造
    #[cfg(test)]
    pub(crate) fn completed(id: u64, role: Role, text: impl Into<String>) -> Self {
        Self::completed_with_limit(id, role, text, DEFAULT_MESSAGE_BYTES)
    }

    pub(crate) fn completed_with_limit(id: u64, role: Role, text: impl Into<String>, max_bytes: usize) -> Self {
        let mut m = Self::base(id, role, max_bytes);
        m.done = true;
        m.finalized = true;
        let mut raw = text.into();
        // 回复里的标记：正文去掉，原文留着
        if role == Role::Assistant {
            let mut parsed = tools::parse_reply(&raw);
            let tooled = parsed.tooled;
            if !parsed.tags.is_empty() || tooled {
                trim_tags(&mut parsed.tags);
                m.nameless = parsed.nameless;
                let original = std::mem::replace(&mut raw, if tooled { parsed.shown.trim_start().to_owned() } else { parsed.shown });
                m.stage = Some(Box::new(StageText { raw: original, tags: parsed.tags, tooled, ..StageText::default() }));
            }
        }
        let (raw_cut, _) = precut(&raw, m.max_bytes);
        let norm = sanitize_text(raw_cut, true);
        let slice = grapheme_prefix(&norm, m.max_bytes);
        m.text = slice.to_owned();
        m.shown = m.text.len() as f32;
        m
    }

    /// 从对话记录恢复：弹簧直接落位
    #[cfg(test)]
    pub(crate) fn restored(id: u64, role: Role, text: impl Into<String>) -> Self {
        Self::restored_with_limit(id, role, text, DEFAULT_MESSAGE_BYTES)
    }

    pub(crate) fn restored_with_limit(id: u64, role: Role, text: impl Into<String>, max_bytes: usize) -> Self {
        let mut m = Self::completed_with_limit(id, role, text, max_bytes);
        m.entry = Entry::DONE;
        m.restored = true;
        m.surface_enters = true;
        m
    }

    /// 编辑后原位换了内容：对话框从改之前的尺寸拉伸 / 收缩到新的尺寸
    pub(crate) fn resize_box_from(&mut self, (w, h): (f32, f32)) {
        if h > 0.0 {
            self.box_anim = Some(BoxAnim::new(w, h, false));
            self.box_natural.set((w, h));
        }
    }

    /// 助手回复按 Markdown 显示（错误提示、用户的提问按原文）。流式输出途中先按 markdown::stabilize 补齐半截标记
    pub(crate) fn markdown(&mut self) -> Option<&MdView> {
        if self.role != Role::Assistant || self.error || self.text.is_empty() {
            return None;
        }
        // 正则脚本改了：显示的那份重新解析
        let key = (self.text.len(), self.done, crate::text::regex_script::generation());
        if self.md.as_ref().is_none_or(|m| m.src != key) {
            let done = self.done;
            let text = crate::text::regex_script::for_display(&self.text);
            let md = self.md.get_or_insert_with(|| MdView { doc: Rc::default(), src: key, caches: Vec::new(), sizes: Rc::default(), thinks: Vec::new(), sides: RefCell::default(), live: markdown::LiveCache::default() });
            let doc = if done {
                md.live = markdown::LiveCache::default();
                markdown::parse(&text)
            } else {
                // 正则可能改写前文；流式解析会核对各缓存依赖的文本再复用
                markdown::parse_live_with(&text, &mut md.live)
            };
            let n = doc.leaf_count();
            let thinks = doc.think_count();
            md.doc = Rc::new(doc);
            md.src = key;
            if md.caches.len() < n {
                md.caches.resize_with(n, RiseCache::default);
            }
            // 输出途中又想了一段：这一张展开着弹出来，和第一段一样边想边显示
            while md.thinks.len() < thinks {
                let card = ThinkCard::new(!done);
                if let Some(&secs) = self.think_secs.get(md.thinks.len()) {
                    card.st.borrow_mut().secs = Some(secs);
                }
                md.thinks.push(card);
            }
        }
        self.md.as_ref()
    }

    /// 从对话记录恢复联网搜索找到的网页与本地工具的调用：说明那一行也补上（说明本身不保存）
    pub(crate) fn set_sources(&mut self, sources: Vec<crate::data::store::WebSource>, calls: Vec<crate::data::store::CallLog>) {
        self.strip.mark_loaded(calls.len());
        self.sources = sources.into();
        self.calls = calls.into();
        if let Some(note) = self.fold_note() {
            self.note = Some(note);
        }
    }

    /// 记下一次本地工具调用，说明那一行跟着改（正在联网搜索时先不动它，搜完了 set_reply_sources 再写）
    pub(crate) fn push_call(&mut self, call: crate::data::store::CallLog) {
        let mut calls = self.calls.to_vec();
        calls.push(call);
        self.calls = calls.into();
        let busy = self.note.as_ref().is_some_and(|n| n.starts_with("正在") || n.ends_with('…'));
        if !busy {
            self.note = self.fold_note();
        }
    }

    /// 能点开的那行说明：几条参考（本地工具的调用另外一行一行列在回复底下，见 view/chat/calls.rs）
    pub(crate) fn fold_note(&self) -> Option<Str> {
        (!self.sources.is_empty()).then(|| trf("已联网搜索 · {} 条参考", &[&self.sources.len()]).into())
    }

    /// 从对话记录恢复用时：回复的，各段思考的
    pub(crate) fn set_took(&mut self, took: &crate::data::store::Took) {
        self.reply_ms = (took.reply_ms > 0).then_some(took.reply_ms);
        self.think_secs = took.think_ms.iter().map(|&ms| ms as f32 / 1000.0).collect();
    }

    /// 存进对话记录的用时
    pub(crate) fn took(&self) -> crate::data::store::Took {
        let think_ms = match &self.md {
            Some(md) => md.thinks.iter().map_while(|t| t.st.borrow().secs).map(|s| (s * 1000.0).round() as u64).collect(),
            None => self.think_secs.iter().map(|s| (s * 1000.0).round() as u64).collect(),
        };
        crate::data::store::Took { reply_ms: self.reply_ms.unwrap_or(0), think_ms }
    }

    /// 已解析的 Markdown（先调用过 markdown()）
    pub(crate) fn md_view(&self) -> Option<&MdView> {
        self.md.as_ref()
    }

    /// 视觉小说标记，按出现顺序
    pub(crate) fn stage_tags(&self) -> &[StageTag] {
        self.stage.as_ref().map_or(&[], |s| &s.tags)
    }

    /// 保存与作为上下文发出时用的文字：有标记时是含标记的原文
    pub(crate) fn history_text(&self) -> &str {
        match &self.stage {
            Some(s) if (!s.tags.is_empty() || s.tooled) && !s.overflow => &s.raw,
            _ => &self.text,
        }
    }

    /// 追加一条不显示的上下文
    #[cfg(test)]
    pub(crate) fn push_hidden(&mut self, role: Role, text: String) {
        self.push_hidden_entry(Hidden { role, text: text.into(), call: None, native: None, by: 0 });
    }

    pub(crate) fn push_hidden_entry(&mut self, h: Hidden) {
        if h.role == Role::Assistant {
            self.hidden_tags.extend(tools::parse_reply(&h.text).tags);
            trim_tags(&mut self.hidden_tags);
        }
        self.hidden.push(h);
    }

    pub(crate) fn clear_hidden(&mut self) {
        self.hidden.clear();
        self.hidden_tags.clear();
        self.timers.clear();
    }

    /// 写入记录的形式
    pub(crate) fn stored_hidden(&self) -> Vec<HiddenMsg> {
        let of = |r: Role| {
            if r == Role::User { StoredRole::User } else { StoredRole::Assistant
            }
        };
        self.hidden
            .iter()
            .map(|h| HiddenMsg { role: of(h.role), text: h.text.clone(), call: h.call.clone(), native: h.native.clone(), by: h.by })
            .collect()
    }

    /// 从记录恢复
    pub(crate) fn restore_hidden(&mut self, hidden: Vec<HiddenMsg>) {
        for h in hidden {
            let role = if h.role == StoredRole::User { Role::User } else { Role::Assistant };
            self.push_hidden_entry(Hidden { role, text: h.text, call: h.call, native: h.native, by: h.by });
        }
    }
}
